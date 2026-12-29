//! The Media Foundation objects: activator, media source and its single video stream.
use std::ffi::c_void;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Media::KernelStreaming::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows_core::{
    BOOL, ComObject, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement, w,
};

use crate::{FEED_PORT, RATES, SIZES, black};

/// What IKsControl answers: we have no kernel-streaming property.
const NOT_FOUND: HRESULT = HRESULT(0x80070492u32 as i32);
const NV12: u32 = u32::from_le_bytes(*b"NV12");

#[derive(Clone, Copy, PartialEq)]
struct Format {
    width: usize,
    height: usize,
    fps: u32,
}

impl Format {
    const DEFAULT: Format = Format { width: SIZES[0].0, height: SIZES[0].1, fps: RATES[0] };

    fn size(self) -> usize {
        self.width * self.height * 3 / 2
    }

    /// The one the reader picked, if it is one of ours.
    fn chosen(descriptor: &IMFPresentationDescriptor) -> Result<Format> {
        unsafe {
            let (mut selected, mut stream) = (BOOL(0), None);
            descriptor.GetStreamDescriptorByIndex(0, &mut selected, &mut stream)?;
            let kind = stream.ok_or(E_POINTER)?.GetMediaTypeHandler()?.GetCurrentMediaType()?;
            let size = kind.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let rate = kind.GetUINT64(&MF_MT_FRAME_RATE)?;
            let format = Format {
                width: (size >> 32) as usize,
                height: (size & 0xffff_ffff) as usize,
                fps: ((rate >> 32) / (rate & 0xffff_ffff).max(1)) as u32,
            };
            if SIZES.contains(&(format.width, format.height)) && RATES.contains(&format.fps) {
                Ok(format)
            } else {
                Err(MF_E_INVALIDMEDIATYPE.into())
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere must not take down Windows' camera service.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The latest picture received from the app, kept by a background thread.
struct Feed {
    format: Format,
    frame: Arc<Mutex<Vec<u8>>>,
    stop: Arc<AtomicBool>,
}

impl Feed {
    fn start(format: Format) -> Feed {
        let Format { width, height, .. } = format;
        let feed = Feed {
            format,
            frame: Arc::new(Mutex::new(black(width, height))),
            stop: Default::default(),
        };
        let (frame, stop) = (feed.frame.clone(), feed.stop.clone());
        thread::spawn(move || {
            let address = SocketAddr::from(([127, 0, 0, 1], FEED_PORT));
            let mut incoming = vec![0; format.size()];
            while !stop.load(Ordering::Relaxed) {
                if let Ok(mut app) =
                    TcpStream::connect_timeout(&address, Duration::from_millis(500))
                {
                    let _ = app.set_read_timeout(Some(Duration::from_secs(2)));
                    // Says which size to send.
                    let _ = app.write_all(&(width as u32).to_le_bytes());
                    let _ = app.write_all(&(height as u32).to_le_bytes());
                    while !stop.load(Ordering::Relaxed) && app.read_exact(&mut incoming).is_ok() {
                        std::mem::swap(&mut *lock(&frame), &mut incoming);
                    }
                    *lock(&frame) = black(width, height);
                }
                thread::sleep(Duration::from_millis(500));
            }
        });
        feed
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn media_type(format: Format) -> Result<IMFMediaType> {
    let Format { width, height, fps } = format;
    unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        kind.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        kind.SetUINT64(&MF_MT_FRAME_SIZE, (width as u64) << 32 | height as u64)?;
        kind.SetUINT64(&MF_MT_FRAME_RATE, (fps as u64) << 32 | 1)?;
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
        kind.SetUINT32(&MF_MT_DEFAULT_STRIDE, width as u32)?;
        let bitrate = (format.size() as u64 * 8 * fps as u64).min(u32::MAX as u64);
        kind.SetUINT32(&MF_MT_AVG_BITRATE, bitrate as u32)?;
        Ok(kind)
    }
}

fn attributes() -> Result<IMFAttributes> {
    let mut attributes = None;
    unsafe { MFCreateAttributes(&mut attributes, 8)? };
    attributes.ok_or_else(|| E_POINTER.into())
}

fn queue_time(
    queue: &IMFMediaEventQueue,
    event: MF_EVENT_TYPE,
    value: *const PROPVARIANT,
) -> Result<()> {
    let empty = PROPVARIANT::default();
    let value = if value.is_null() {
        &empty as *const _
    } else {
        value
    };
    unsafe { queue.QueueEventParamVar(event.0 as u32, &GUID::zeroed(), HRESULT(0), value) }
}

/// The four IMFMediaEventGenerator methods, all forwarded to the object's queue.
macro_rules! event_generator {
    ($name:ident) => {
        impl IMFMediaEventGenerator_Impl for $name {
            fn GetEvent(
                &self,
                flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS,
            ) -> Result<IMFMediaEvent> {
                unsafe { self.queue.GetEvent(flags.0) }
            }
            fn BeginGetEvent(
                &self,
                callback: Ref<IMFAsyncCallback>,
                state: Ref<IUnknown>,
            ) -> Result<()> {
                unsafe { self.queue.BeginGetEvent(callback.as_ref(), state.as_ref()) }
            }
            fn EndGetEvent(&self, result: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
                unsafe { self.queue.EndGetEvent(result.as_ref()) }
            }
            fn QueueEvent(
                &self,
                event: u32,
                kind: *const GUID,
                status: HRESULT,
                value: *const PROPVARIANT,
            ) -> Result<()> {
                unsafe { self.queue.QueueEventParamVar(event, kind, status, value) }
            }
        }
    };
}

macro_rules! no_kernel_streaming {
    ($name:ident) => {
        impl IKsControl_Impl for $name {
            fn KsProperty(
                &self,
                _: *const KSIDENTIFIER,
                _: u32,
                _: *mut c_void,
                _: u32,
                _: *mut u32,
            ) -> Result<()> {
                Err(NOT_FOUND.into())
            }
            fn KsMethod(
                &self,
                _: *const KSIDENTIFIER,
                _: u32,
                _: *mut c_void,
                _: u32,
                _: *mut u32,
            ) -> Result<()> {
                Err(NOT_FOUND.into())
            }
            fn KsEvent(
                &self,
                _: *const KSIDENTIFIER,
                _: u32,
                _: *mut c_void,
                _: u32,
                _: *mut u32,
            ) -> Result<()> {
                Err(NOT_FOUND.into())
            }
        }
    };
}

// SAFETY: these objects only hold Media Foundation objects, which are free-threaded
// (usable from any thread), and our own data behind mutexes.
unsafe impl Send for Stream {}
unsafe impl Sync for Stream {}
unsafe impl Send for Source {}
unsafe impl Sync for Source {}
unsafe impl Send for Activator {}
unsafe impl Sync for Activator {}

struct Playing {
    feed: Feed,
    due: Instant,
}

#[implement(IMFMediaStream2, IKsControl)]
struct Stream {
    queue: IMFMediaEventQueue,
    descriptor: IMFStreamDescriptor,
    attributes: IMFAttributes,
    /// Set while the source lives; cleared by Shutdown to break the reference cycle.
    source: Mutex<Option<IMFMediaSource>>,
    playing: Mutex<Option<Playing>>,
    format: Mutex<Format>,
}

event_generator!(Stream_Impl);
no_kernel_streaming!(Stream_Impl);

impl Stream {
    fn set_playing(&self, on: bool) {
        let mut playing = lock(&self.playing);
        match (on, playing.is_some()) {
            (true, false) => {
                *playing = Some(Playing {
                    feed: Feed::start(*lock(&self.format)),
                    due: Instant::now(),
                })
            }
            (false, _) => *playing = None,
            _ => {}
        }
    }
}

impl IMFMediaStream_Impl for Stream_Impl {
    fn GetMediaSource(&self) -> Result<IMFMediaSource> {
        lock(&self.source)
            .clone()
            .ok_or_else(|| MF_E_SHUTDOWN.into())
    }

    fn GetStreamDescriptor(&self) -> Result<IMFStreamDescriptor> {
        Ok(self.descriptor.clone())
    }

    fn RequestSample(&self, token: Ref<IUnknown>) -> Result<()> {
        // Hand out pictures at the camera's rate, without holding the lock while waiting.
        let (frame, due, format) = {
            let mut playing = lock(&self.playing);
            let playing = playing.as_mut().ok_or(MF_E_MEDIA_SOURCE_WRONGSTATE)?;
            let due = playing.due.max(Instant::now());
            playing.due = due + Duration::from_secs(1) / playing.feed.format.fps;
            (playing.feed.frame.clone(), due, playing.feed.format)
        };
        thread::sleep(due.saturating_duration_since(Instant::now()));
        unsafe {
            let buffer = MFCreate2DMediaBuffer(format.width as u32, format.height as u32, NV12, false)?;
            buffer
                .cast::<IMF2DBuffer>()?
                .ContiguousCopyFrom(&lock(&frame))?;
            buffer.SetCurrentLength(format.size() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(MFGetSystemTime())?;
            sample.SetSampleDuration(10_000_000 / format.fps as i64)?;
            if let Some(token) = token.as_ref() {
                sample.SetUnknown(&MFSampleExtension_Token, token)?;
            }
            self.queue.QueueEventParamUnk(
                MEMediaSample.0 as u32,
                &GUID::zeroed(),
                HRESULT(0),
                &sample,
            )
        }
    }
}

impl IMFMediaStream2_Impl for Stream_Impl {
    fn SetStreamState(&self, state: MF_STREAM_STATE) -> Result<()> {
        self.set_playing(state == MF_STREAM_STATE_RUNNING);
        Ok(())
    }

    fn GetStreamState(&self) -> Result<MF_STREAM_STATE> {
        Ok(if lock(&self.playing).is_some() {
            MF_STREAM_STATE_RUNNING
        } else {
            MF_STREAM_STATE_STOPPED
        })
    }
}

#[implement(IMFMediaSourceEx, IMFGetService, IKsControl)]
struct Source {
    queue: IMFMediaEventQueue,
    attributes: IMFAttributes,
    presentation: IMFPresentationDescriptor,
    stream: ComObject<Stream>,
    /// (announced to the reader, shut down)
    state: Mutex<(bool, bool)>,
}

event_generator!(Source_Impl);
no_kernel_streaming!(Source_Impl);

impl Source_Impl {
    fn alive(&self) -> Result<()> {
        if lock(&self.state).1 {
            Err(MF_E_SHUTDOWN.into())
        } else {
            Ok(())
        }
    }
}

impl IMFMediaSource_Impl for Source_Impl {
    fn GetCharacteristics(&self) -> Result<u32> {
        self.alive()?;
        Ok(MFMEDIASOURCE_IS_LIVE.0 as u32)
    }

    fn CreatePresentationDescriptor(&self) -> Result<IMFPresentationDescriptor> {
        self.alive()?;
        unsafe { self.presentation.Clone() }
    }

    fn Start(
        &self,
        descriptor: Ref<IMFPresentationDescriptor>,
        format: *const GUID,
        position: *const PROPVARIANT,
    ) -> Result<()> {
        self.alive()?;
        // SAFETY: a null format means the default one.
        if !format.is_null() && unsafe { *format } != GUID::zeroed() {
            return Err(MF_E_UNSUPPORTED_TIME_FORMAT.into());
        }
        let chosen = descriptor
            .as_ref()
            .and_then(|d| Format::chosen(d).ok())
            .unwrap_or(Format::DEFAULT);
        if std::mem::replace(&mut *lock(&self.stream.format), chosen) != chosen {
            self.stream.set_playing(false);
        }
        let stream: IMFMediaStream2 = self.stream.to_interface();
        let announced = std::mem::replace(&mut lock(&self.state).0, true);
        let event = if announced {
            MEUpdatedStream
        } else {
            MENewStream
        };
        unsafe {
            self.queue
                .QueueEventParamUnk(event.0 as u32, &GUID::zeroed(), HRESULT(0), &stream)?
        };
        queue_time(&self.queue, MESourceStarted, position)?;
        self.stream.set_playing(true);
        queue_time(&self.stream.queue, MEStreamStarted, position)
    }

    fn Stop(&self) -> Result<()> {
        self.alive()?;
        self.stream.set_playing(false);
        queue_time(&self.stream.queue, MEStreamStopped, std::ptr::null())?;
        queue_time(&self.queue, MESourceStopped, std::ptr::null())
    }

    fn Pause(&self) -> Result<()> {
        // A live camera cannot pause.
        Err(MF_E_INVALID_STATE_TRANSITION.into())
    }

    fn Shutdown(&self) -> Result<()> {
        lock(&self.state).1 = true;
        self.stream.set_playing(false);
        *lock(&self.stream.source) = None;
        unsafe {
            let _ = self.stream.queue.Shutdown();
            self.queue.Shutdown()
        }
    }
}

impl IMFMediaSourceEx_Impl for Source_Impl {
    fn GetSourceAttributes(&self) -> Result<IMFAttributes> {
        self.alive()?;
        Ok(self.attributes.clone())
    }

    fn GetStreamAttributes(&self, stream: u32) -> Result<IMFAttributes> {
        self.alive()?;
        if stream != 0 {
            return Err(MF_E_INVALIDSTREAMNUMBER.into());
        }
        Ok(self.stream.attributes.clone())
    }

    fn SetD3DManager(&self, _manager: Ref<IUnknown>) -> Result<()> {
        // Pictures stay in system memory.
        Ok(())
    }
}

impl IMFGetService_Impl for Source_Impl {
    fn GetService(
        &self,
        _service: *const GUID,
        _iid: *const GUID,
        _object: *mut *mut c_void,
    ) -> Result<()> {
        Err(MF_E_UNSUPPORTED_SERVICE.into())
    }
}

fn source() -> Result<IMFMediaSourceEx> {
    unsafe {
        let mut kinds = Vec::new();
        for (width, height) in SIZES {
            for fps in RATES {
                // Nothing here sends 4K at 120.
                if width <= SIZES[0].0 || fps <= 60 {
                    kinds.push(Some(media_type(Format { width, height, fps })?));
                }
            }
        }
        let descriptor = MFCreateStreamDescriptor(0, &kinds)?;
        let kind = kinds[0].clone().ok_or(E_POINTER)?;
        descriptor
            .GetMediaTypeHandler()?
            .SetCurrentMediaType(&kind)?;

        let stream_attributes = attributes()?;
        for target in [&stream_attributes, &descriptor.cast::<IMFAttributes>()?] {
            target.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
            target.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, 0)?;
            target.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
            target.SetUINT32(
                &MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
                MFFrameSourceTypes_Color.0 as u32,
            )?;
        }

        // Windows wants at least the legacy sensor profile from a camera.
        let source_attributes = attributes()?;
        let profiles = MFCreateSensorProfileCollection()?;
        let profile = MFCreateSensorProfile(&KSCAMERAPROFILE_Legacy, 0, PCWSTR::null())?;
        profile.AddProfileFilter(0, w!("((RES==;FRT<=120,1;SUT==))"))?;
        profiles.AddProfile(&profile)?;
        source_attributes.SetUnknown(&MF_DEVICEMFT_SENSORPROFILE_COLLECTION, &profiles)?;

        let presentation = MFCreatePresentationDescriptor(Some(&[Some(descriptor.clone())]))?;
        presentation.SelectStream(0)?;

        let stream = ComObject::new(Stream {
            queue: MFCreateEventQueue()?,
            descriptor,
            attributes: stream_attributes,
            source: Mutex::new(None),
            playing: Mutex::new(None),
            format: Mutex::new(Format::DEFAULT),
        });
        let source: IMFMediaSourceEx = Source {
            queue: MFCreateEventQueue()?,
            attributes: source_attributes,
            presentation,
            stream: stream.clone(),
            state: Mutex::new((false, false)),
        }
        .into();
        *lock(&stream.source) = Some(source.cast()?);
        Ok(source)
    }
}

/// Windows asks for an IMFActivate: a bag of attributes that can create the source.
#[implement(IMFActivate)]
struct Activator {
    attributes: IMFAttributes,
    source: Mutex<Option<IMFMediaSourceEx>>,
}

pub fn activator() -> Result<IMFActivate> {
    Ok(Activator {
        attributes: attributes()?,
        source: Mutex::new(None),
    }
    .into())
}

impl IMFActivate_Impl for Activator_Impl {
    fn ActivateObject(&self, iid: *const GUID, object: *mut *mut c_void) -> Result<()> {
        let mut slot = lock(&self.source);
        if slot.is_none() {
            *slot = Some(source()?);
        }
        let created = slot.as_ref().ok_or(E_POINTER)?;
        // SAFETY: the caller gives a valid IID and out pointer.
        unsafe { created.query(iid, object).ok() }
    }

    fn ShutdownObject(&self) -> Result<()> {
        if let Some(source) = lock(&self.source).take() {
            unsafe { source.Shutdown()? };
        }
        Ok(())
    }

    fn DetachObject(&self) -> Result<()> {
        lock(&self.source).take();
        Ok(())
    }
}

// Plain forwarding to a standard attribute store.
impl IMFAttributes_Impl for Activator_Impl {
    fn GetItem(&self, key: *const GUID, value: *mut PROPVARIANT) -> Result<()> {
        unsafe { self.attributes.GetItem(key, Some(value)) }
    }
    fn GetItemType(&self, key: *const GUID) -> Result<MF_ATTRIBUTE_TYPE> {
        unsafe { self.attributes.GetItemType(key) }
    }
    fn CompareItem(&self, key: *const GUID, value: *const PROPVARIANT) -> Result<BOOL> {
        unsafe { self.attributes.CompareItem(key, value) }
    }
    fn Compare(&self, theirs: Ref<IMFAttributes>, how: MF_ATTRIBUTES_MATCH_TYPE) -> Result<BOOL> {
        unsafe { self.attributes.Compare(theirs.as_ref(), how) }
    }
    fn GetUINT32(&self, key: *const GUID) -> Result<u32> {
        unsafe { self.attributes.GetUINT32(key) }
    }
    fn GetUINT64(&self, key: *const GUID) -> Result<u64> {
        unsafe { self.attributes.GetUINT64(key) }
    }
    fn GetDouble(&self, key: *const GUID) -> Result<f64> {
        unsafe { self.attributes.GetDouble(key) }
    }
    fn GetGUID(&self, key: *const GUID) -> Result<GUID> {
        unsafe { self.attributes.GetGUID(key) }
    }
    fn GetStringLength(&self, key: *const GUID) -> Result<u32> {
        unsafe { self.attributes.GetStringLength(key) }
    }
    fn GetString(&self, key: *const GUID, value: PWSTR, size: u32, length: *mut u32) -> Result<()> {
        if value.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            let buffer = std::slice::from_raw_parts_mut(value.0, size as usize);
            self.attributes.GetString(key, buffer, Some(length))
        }
    }
    fn GetAllocatedString(
        &self,
        key: *const GUID,
        value: *mut PWSTR,
        length: *mut u32,
    ) -> Result<()> {
        unsafe { self.attributes.GetAllocatedString(key, value, length) }
    }
    fn GetBlobSize(&self, key: *const GUID) -> Result<u32> {
        unsafe { self.attributes.GetBlobSize(key) }
    }
    fn GetBlob(
        &self,
        key: *const GUID,
        buffer: *mut u8,
        size: u32,
        length: *mut u32,
    ) -> Result<()> {
        if buffer.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            let buffer = std::slice::from_raw_parts_mut(buffer, size as usize);
            self.attributes.GetBlob(key, buffer, Some(length))
        }
    }
    fn GetAllocatedBlob(
        &self,
        key: *const GUID,
        buffer: *mut *mut u8,
        size: *mut u32,
    ) -> Result<()> {
        unsafe { self.attributes.GetAllocatedBlob(key, buffer, size) }
    }
    fn GetUnknown(
        &self,
        key: *const GUID,
        iid: *const GUID,
        object: *mut *mut c_void,
    ) -> Result<()> {
        unsafe {
            let store = &self.attributes;
            (Interface::vtable(store).GetUnknown)(Interface::as_raw(store), key, iid, object).ok()
        }
    }
    fn SetItem(&self, key: *const GUID, value: *const PROPVARIANT) -> Result<()> {
        unsafe { self.attributes.SetItem(key, value) }
    }
    fn DeleteItem(&self, key: *const GUID) -> Result<()> {
        unsafe { self.attributes.DeleteItem(key) }
    }
    fn DeleteAllItems(&self) -> Result<()> {
        unsafe { self.attributes.DeleteAllItems() }
    }
    fn SetUINT32(&self, key: *const GUID, value: u32) -> Result<()> {
        unsafe { self.attributes.SetUINT32(key, value) }
    }
    fn SetUINT64(&self, key: *const GUID, value: u64) -> Result<()> {
        unsafe { self.attributes.SetUINT64(key, value) }
    }
    fn SetDouble(&self, key: *const GUID, value: f64) -> Result<()> {
        unsafe { self.attributes.SetDouble(key, value) }
    }
    fn SetGUID(&self, key: *const GUID, value: *const GUID) -> Result<()> {
        unsafe { self.attributes.SetGUID(key, value) }
    }
    fn SetString(&self, key: *const GUID, value: &PCWSTR) -> Result<()> {
        unsafe { self.attributes.SetString(key, *value) }
    }
    fn SetBlob(&self, key: *const GUID, buffer: *const u8, size: u32) -> Result<()> {
        if buffer.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            self.attributes
                .SetBlob(key, std::slice::from_raw_parts(buffer, size as usize))
        }
    }
    fn SetUnknown(&self, key: *const GUID, value: Ref<IUnknown>) -> Result<()> {
        unsafe { self.attributes.SetUnknown(key, value.as_ref()) }
    }
    fn LockStore(&self) -> Result<()> {
        unsafe { self.attributes.LockStore() }
    }
    fn UnlockStore(&self) -> Result<()> {
        unsafe { self.attributes.UnlockStore() }
    }
    fn GetCount(&self) -> Result<u32> {
        unsafe { self.attributes.GetCount() }
    }
    fn GetItemByIndex(&self, index: u32, key: *mut GUID, value: *mut PROPVARIANT) -> Result<()> {
        unsafe { self.attributes.GetItemByIndex(index, key, Some(value)) }
    }
    fn CopyAllItems(&self, destination: Ref<IMFAttributes>) -> Result<()> {
        unsafe { self.attributes.CopyAllItems(destination.as_ref()) }
    }
}
