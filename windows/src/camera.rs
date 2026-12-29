//! The "Lucarne" camera other apps see: creates it, and feeds `lucarne_vcam.dll` over loopback.
use std::io::Write;
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use lucarne_vcam::{CLSID_TEXT, FEED_PORT, HEIGHT, WIDTH, black};
use openh264::formats::YUVSource;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::{HSTRING, w};

/// The latest picture, numbered, handed to whoever reads the camera.
#[derive(Default)]
struct Shared {
    latest: Mutex<(u64, Arc<Vec<u8>>)>,
    changed: Condvar,
    readers: AtomicUsize,
}

#[derive(Clone, Default)]
pub struct Feed(Arc<Shared>);

impl Feed {
    pub fn serve(&self, listener: TcpListener) {
        let feed = self.0.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let feed = feed.clone();
                thread::spawn(move || {
                    let mut stream = stream;
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    feed.readers.fetch_add(1, Ordering::SeqCst);
                    let mut seen = 0;
                    loop {
                        let picture = {
                            let latest = feed.latest.lock().unwrap();
                            // Repeats the last picture when nothing new arrives, to keep the link alive.
                            let (latest, _) = feed
                                .changed
                                .wait_timeout_while(latest, Duration::from_millis(500), |l| {
                                    l.0 == seen
                                })
                                .unwrap();
                            seen = latest.0;
                            latest.1.clone()
                        };
                        let picture = if picture.is_empty() {
                            Arc::new(black())
                        } else {
                            picture
                        };
                        if stream.write_all(&picture).is_err() {
                            break;
                        }
                    }
                    feed.readers.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
    }

    fn publish(&self, picture: Vec<u8>) {
        let mut latest = self.0.latest.lock().unwrap();
        *latest = (latest.0 + 1, Arc::new(picture));
        self.0.changed.notify_all();
    }

    /// Costs nothing while no app is reading the camera.
    pub fn push(&self, picture: &impl YUVSource) {
        if self.0.readers.load(Ordering::SeqCst) > 0 {
            self.publish(to_nv12(picture));
        }
    }

    /// The iPhone left: do not freeze on its last picture.
    pub fn clear(&self) {
        self.publish(black());
    }
}

/// Fits the picture into the camera's fixed 1920x1080 NV12, with black bars if needed.
fn to_nv12(source: &impl YUVSource) -> Vec<u8> {
    let (width, height) = source.dimensions();
    let (y_stride, u_stride, v_stride) = source.strides();
    let (y, u, v) = (source.y(), source.u(), source.v());
    let mut out = black();

    // Even sizes and positions: colour is stored once for each 2x2 block.
    let scale = (WIDTH as f64 / width as f64).min(HEIGHT as f64 / height as f64);
    let fit = |size: usize, max: usize| ((size as f64 * scale).round() as usize).min(max) & !1;
    let (to_width, to_height) = (fit(width, WIDTH), fit(height, HEIGHT));
    let (left, top) = (
        ((WIDTH - to_width) / 2) & !1,
        ((HEIGHT - to_height) / 2) & !1,
    );

    // shortcut: nearest-neighbour scaling; filter it if 720p looks too blocky.
    let columns: Vec<usize> = (0..to_width).map(|x| x * width / to_width).collect();
    let (luma, chroma) = out.split_at_mut(WIDTH * HEIGHT);
    for row in 0..to_height {
        let from = &y[row * height / to_height * y_stride..];
        let line = &mut luma[(top + row) * WIDTH + left..][..to_width];
        for (pixel, &column) in line.iter_mut().zip(&columns) {
            *pixel = from[column];
        }
    }
    for row in 0..to_height / 2 {
        let from_row = row * (height / 2) / (to_height / 2);
        let (from_u, from_v) = (&u[from_row * u_stride..], &v[from_row * v_stride..]);
        let line = &mut chroma[(top / 2 + row) * WIDTH + left..][..to_width];
        for (x, pair) in line.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let column = x * (width / 2) / (to_width / 2);
            pair[0] = from_u[column];
            pair[1] = from_v[column];
        }
    }
    out
}

/// Shows "Lucarne" in other apps' camera list for as long as the returned object lives.
fn create() -> windows::core::Result<IMFVirtualCamera> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let camera = MFCreateVirtualCamera(
            MFVirtualCameraType_SoftwareCameraSource,
            MFVirtualCameraLifetime_Session,
            MFVirtualCameraAccess_CurrentUser,
            w!("Lucarne"),
            &HSTRING::from(CLSID_TEXT),
            None,
        )?;
        camera.Start(None)?;
        Ok(camera)
    }
}

/// Starts the feed now and the camera in the background: Windows can take seconds, and the
/// window must not wait. `report` gets the outcome, the error being a sentence for the user.
pub fn start(feed: &Feed, report: impl FnOnce(Result<(), String>) + Send + 'static) {
    match TcpListener::bind(("127.0.0.1", FEED_PORT)) {
        Ok(listener) => feed.serve(listener),
        Err(e) => return report(Err(format!("Caméra indisponible (port {FEED_PORT}) : {e}"))),
    }
    // The camera belongs to this thread, which waits for as long as the program runs.
    thread::spawn(move || match create() {
        Ok(_camera) => {
            report(Ok(()));
            loop {
                thread::park();
            }
        }
        Err(error) => report(Err(format!(
            "Caméra virtuelle non installée ({})",
            error.code()
        ))),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::formats::YUVBuffer;

    #[test]
    fn small_and_portrait_pictures_fit_in_the_camera() {
        // Uniform grey, 16:9 and smaller: fills the whole frame.
        let size = 1280 * 720 * 3 / 2;
        let out = to_nv12(&YUVBuffer::from_vec(vec![100; size], 1280, 720));
        assert_eq!(out.len(), WIDTH * HEIGHT * 3 / 2);
        assert!(out.iter().all(|&byte| byte == 100));

        // Portrait: black bars left and right, picture in the middle.
        let out = to_nv12(&YUVBuffer::from_vec(vec![100; size], 720, 1280));
        let middle_row = &out[HEIGHT / 2 * WIDTH..][..WIDTH];
        assert_eq!(
            (middle_row[0], middle_row[WIDTH / 2], middle_row[WIDTH - 1]),
            (16, 100, 16)
        );
    }
}
