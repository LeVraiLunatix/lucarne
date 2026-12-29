//! OBS source "Lucarne (iPhone)": shows what the Lucarne app receives, at the iPhone's own
//! size and rate, without going through the virtual camera. It reconnects by itself.
use std::ffi::{c_char, c_void};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Same as `lucarne_vcam::FEED_PORT`.
const PORT: u16 = 47802;
const NV12: i32 = 2;
const PARTIAL_RANGE: i32 = 1;
const BT709: i32 = 2;

/// The start of libobs' `obs_source_info`; OBS fills the rest with zeroes.
#[repr(C)]
struct SourceInfo {
    id: *const c_char,
    kind: i32,
    output_flags: u32,
    get_name: extern "C" fn(*mut c_void) -> *const c_char,
    create: extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void,
    destroy: extern "C" fn(*mut c_void),
}

/// libobs' `obs_source_frame2`.
#[repr(C)]
struct Frame {
    data: [*const u8; 8],
    linesize: [u32; 8],
    width: u32,
    height: u32,
    timestamp: u64,
    format: i32,
    range: i32,
    color_matrix: [f32; 16],
    color_range_min: [f32; 3],
    color_range_max: [f32; 3],
    flip: bool,
    flags: u8,
    trc: u8,
}

#[link(name = "obs", kind = "raw-dylib")]
unsafe extern "C" {
    fn obs_register_source_s(info: *const SourceInfo, size: usize);
    fn obs_source_set_async_unbuffered(source: *mut c_void, unbuffered: bool);
    fn obs_source_output_video2(source: *mut c_void, frame: *const Frame);
    fn video_format_get_parameters_for_format(
        space: i32,
        range: i32,
        format: i32,
        matrix: *mut f32,
        min: *mut f32,
        max: *mut f32,
    ) -> bool;
    fn os_gettime_ns() -> u64;
}

#[unsafe(no_mangle)]
pub extern "C" fn obs_module_set_pointer(_module: *mut c_void) {}

/// Built for OBS 32 and later.
#[unsafe(no_mangle)]
pub extern "C" fn obs_module_ver() -> u32 {
    32 << 24
}

#[unsafe(no_mangle)]
pub extern "C" fn obs_module_load() -> bool {
    let info = SourceInfo {
        id: c"lucarne_source".as_ptr(),
        kind: 0, // an input
        output_flags: 1 | 4 | 128, // video, asynchronous, not duplicated
        get_name,
        create,
        destroy,
    };
    // SAFETY: OBS copies these bytes during the call.
    unsafe { obs_register_source_s(&info, size_of::<SourceInfo>()) };
    true
}

extern "C" fn get_name(_: *mut c_void) -> *const c_char {
    c"Lucarne (iPhone)".as_ptr()
}

struct Source {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

extern "C" fn create(_settings: *mut c_void, source: *mut c_void) -> *mut c_void {
    let stop = Arc::new(AtomicBool::new(false));
    // SAFETY: the source OBS is creating.
    unsafe { obs_source_set_async_unbuffered(source, true) };
    let (handle, stopped) = (source as usize, stop.clone());
    // The source outlives the thread: destroy waits for it.
    let thread = Some(thread::spawn(move || run(handle as *mut c_void, &stopped)));
    Box::into_raw(Box::new(Source { stop, thread })).cast()
}

extern "C" fn destroy(data: *mut c_void) {
    // SAFETY: what create returned, given back once.
    let mut source = unsafe { Box::from_raw(data.cast::<Source>()) };
    source.stop.store(true, Ordering::Relaxed);
    if let Some(thread) = source.thread.take() {
        let _ = thread.join();
    }
}

/// One message from the app: width, height (4 bytes each), then an NV12 picture.
/// A size of zero means the iPhone is gone.
fn read_picture(from: &mut impl Read, data: &mut Vec<u8>) -> io::Result<(u32, u32)> {
    let mut head = [0; 8];
    from.read_exact(&mut head)?;
    let [a, b, c, d, e, f, g, h] = head;
    let (width, height) = (u32::from_le_bytes([a, b, c, d]), u32::from_le_bytes([e, f, g, h]));
    if width > 4096 || height > 4096 || width % 2 != 0 || height % 2 != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    data.resize(width as usize * height as usize * 3 / 2, 0);
    from.read_exact(data)?;
    Ok((width, height))
}

fn run(source: *mut c_void, stop: &AtomicBool) {
    let address = SocketAddr::from(([127, 0, 0, 1], PORT));
    let mut data = Vec::new();
    let (mut matrix, mut min, mut max) = ([0.0; 16], [0.0; 3], [0.0; 3]);
    // SAFETY: arrays of the sizes libobs writes.
    unsafe {
        video_format_get_parameters_for_format(
            BT709,
            PARTIAL_RANGE,
            NV12,
            matrix.as_mut_ptr(),
            min.as_mut_ptr(),
            max.as_mut_ptr(),
        )
    };
    while !stop.load(Ordering::Relaxed) {
        if let Ok(mut app) = TcpStream::connect_timeout(&address, Duration::from_millis(500)) {
            let _ = app.set_read_timeout(Some(Duration::from_secs(2)));
            // A size of zero asks for the pictures as they are.
            if app.write_all(&[0; 8]).is_ok() {
                while !stop.load(Ordering::Relaxed)
                    && let Ok((width, height)) = read_picture(&mut app, &mut data)
                {
                    if width == 0 {
                        // SAFETY: a null frame empties the source.
                        unsafe { obs_source_output_video2(source, std::ptr::null()) };
                        continue;
                    }
                    let mut planes = [std::ptr::null(); 8];
                    let mut linesize = [0; 8];
                    planes[0] = data.as_ptr();
                    planes[1] = data[(width * height) as usize..].as_ptr();
                    (linesize[0], linesize[1]) = (width, width);
                    let frame = Frame {
                        data: planes,
                        linesize,
                        width,
                        height,
                        // SAFETY: no arguments.
                        timestamp: unsafe { os_gettime_ns() },
                        format: NV12,
                        range: PARTIAL_RANGE,
                        color_matrix: matrix,
                        color_range_min: min,
                        color_range_max: max,
                        flip: false,
                        flags: 0,
                        trc: 0,
                    };
                    // SAFETY: OBS copies the planes before returning.
                    unsafe { obs_source_output_video2(source, &frame) };
                }
            }
            // The app closed: do not leave its last picture on screen.
            // SAFETY: as above.
            unsafe { obs_source_output_video2(source, std::ptr::null()) };
        }
        thread::sleep(Duration::from_millis(500));
    }
}
