//! Media source of the "Lucarne" camera. Windows' Frame Server loads this DLL and asks it
//! for pictures; it gets them from the running app over loopback.
//!
//! Pictures are NV12, in the sizes and rates of `SIZES` and `RATES`.
#![allow(non_snake_case)]

mod source;

use std::ffi::c_void;

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, HMODULE, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, REG_SZ, RegDeleteTreeW, RegSetKeyValueW,
};
use windows_core::{BOOL, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, Ref, implement, w};

pub const CLSID: GUID = GUID::from_u128(0x7b1c5a0e_3f24_4d8b_9a61_2e0c9d4f7a13);
pub const CLSID_TEXT: &str = "{7B1C5A0E-3F24-4D8B-9A61-2E0C9D4F7A13}";
/// The app serves raw pictures here, on loopback only.
pub const FEED_PORT: u16 = if cfg!(test) { 47812 } else { 47802 };
pub const WIDTH: usize = 1920;
pub const HEIGHT: usize = 1080;
/// What apps may ask of the camera. The first size and rate are the default.
pub const SIZES: [(usize, usize); 3] = [(WIDTH, HEIGHT), (3840, 2160), (1280, 720)];
pub const RATES: [u32; 3] = [30, 60, 120];

/// A black NV12 picture.
pub fn black(width: usize, height: usize) -> Vec<u8> {
    let mut frame = vec![128; width * height * 3 / 2];
    frame[..width * height].fill(16);
    frame
}

/// The object Windows creates first; also the entry point of the tests.
pub fn activator() -> windows_core::Result<windows::Win32::Media::MediaFoundation::IMFActivate> {
    source::activator()
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        object: *mut *mut c_void,
    ) -> windows_core::Result<()> {
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        // SAFETY: COM gives us a valid IID and out pointer.
        unsafe { source::activator()?.query(iid, object).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> windows_core::Result<()> {
        Ok(())
    }
}

/// # Safety
/// Called by COM with valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    iid: *const GUID,
    object: *mut *mut c_void,
) -> HRESULT {
    unsafe {
        if *clsid != CLSID {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = Factory.into();
        factory.query(iid, object)
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

fn key() -> String {
    format!("SOFTWARE\\Classes\\CLSID\\{CLSID_TEXT}")
}

fn register() -> windows_core::Result<()> {
    let mut path = [0u16; 520];
    let length = unsafe {
        let mut module = HMODULE::default();
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(register as *const () as *const u16),
            &mut module,
        )?;
        GetModuleFileNameW(Some(module), &mut path) as usize
    };
    if length == 0 || length >= path.len() {
        return Err(E_FAIL.into());
    }
    let inproc = HSTRING::from(format!("{}\\InprocServer32", key()));
    let set = |name: PCWSTR, value: &[u16]| unsafe {
        RegSetKeyValueW(
            HKEY_LOCAL_MACHINE,
            &inproc,
            name,
            REG_SZ.0,
            Some(value.as_ptr().cast()),
            (value.len() * 2) as u32,
        )
        .ok()
    };
    set(PCWSTR::null(), &path[..=length])?;
    let both: Vec<u16> = "Both\0".encode_utf16().collect();
    set(w!("ThreadingModel"), &both)
}

/// Run by `regsvr32`, as administrator.
#[unsafe(no_mangle)]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    register().map_or_else(|error| error.code(), |()| S_OK)
}

#[unsafe(no_mangle)]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(key())).to_hresult() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::{Duration, Instant};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

    /// Reads the camera as an application would, without registering anything in Windows.
    #[test]
    fn pictures_from_the_app_reach_a_reader() {
        // Stands in for the app: serves a recognisable picture.
        let listener =
            TcpListener::bind(("127.0.0.1", FEED_PORT)).expect("test port busy");
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                thread::spawn(move || {
                    let mut hello = [0; 8];
                    stream.read_exact(&mut hello).unwrap();
                    let width = u32::from_le_bytes(hello[..4].try_into().unwrap()) as usize;
                    let height = u32::from_le_bytes(hello[4..].try_into().unwrap()) as usize;
                    let picture = vec![77u8; width * height * 3 / 2];
                    while stream.write_all(&picture).is_ok() {
                        thread::sleep(Duration::from_millis(16));
                    }
                });
            }
        });

        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
            let activate = activator().unwrap();
            let source: IMFMediaSource = activate.ActivateObject().unwrap();
            let reader = MFCreateSourceReaderFromMediaSource(&source, None).unwrap();
            let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

            let start = Instant::now();
            let mut pictures = 0;
            loop {
                let (mut flags, mut sample) = (0, None);
                reader
                    .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                    .unwrap();
                let Some(sample) = sample else { continue };
                pictures += 1;
                let buffer = sample.ConvertToContiguousBuffer().unwrap();
                let (mut data, mut length) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut data, None, Some(&mut length)).unwrap();
                assert_eq!(length as usize, WIDTH * HEIGHT * 3 / 2);
                let first = *data;
                buffer.Unlock().unwrap();
                if first == 77 {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "only black pictures"
                );
            }

            // Delivery follows the camera rate instead of spinning.
            let start = Instant::now();
            for _ in 0..30 {
                let mut sample = None;
                // Windows requires the flags pointer here.
                let mut flags = 0;
                reader
                    .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                    .unwrap();
                pictures += 1;
            }
            let second = start.elapsed();
            assert!(
                second > Duration::from_millis(800) && second < Duration::from_millis(1600),
                "{second:?}"
            );
            println!("{pictures} pictures, 30 in {second:?}");
            activate.ShutdownObject().unwrap();

            // An app that asks for 4K at 60 gets it.
            let activate = activator().unwrap();
            let source: IMFMediaSource = activate.ActivateObject().unwrap();
            let reader = MFCreateSourceReaderFromMediaSource(&source, None).unwrap();
            let wanted = (0..)
                .map_while(|i| reader.GetNativeMediaType(stream, i).ok())
                .find(|kind| {
                    kind.GetUINT64(&MF_MT_FRAME_SIZE).unwrap() == 3840 << 32 | 2160
                        && kind.GetUINT64(&MF_MT_FRAME_RATE).unwrap() == 60 << 32 | 1
                })
                .expect("4K60 not offered");
            reader.SetCurrentMediaType(stream, None, &wanted).unwrap();
            let start = Instant::now();
            loop {
                let (mut flags, mut sample) = (0, None);
                reader
                    .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                    .unwrap();
                let Some(sample) = sample else { continue };
                let buffer = sample.ConvertToContiguousBuffer().unwrap();
                let (mut data, mut length) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut data, None, Some(&mut length)).unwrap();
                assert_eq!(length as usize, 3840 * 2160 * 3 / 2);
                let first = *data;
                buffer.Unlock().unwrap();
                if first == 77 {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(5), "only black pictures");
            }
            activate.ShutdownObject().unwrap();
        }
    }
}
