//! The "Lucarne" camera other apps see: creates it, and feeds `lucarne_vcam.dll` over loopback.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use lucarne_vcam::{CLSID_TEXT, FEED_PORT, HEIGHT, SIZES, WIDTH, black};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::{HSTRING, w};

use crate::decoder::Picture;

/// The latest picture, numbered, handed to whoever reads the camera. None means black.
#[derive(Default)]
struct Shared {
    latest: Mutex<(u64, Option<Arc<Picture>>)>,
    changed: Condvar,
}

#[derive(Clone, Default)]
pub struct Feed(Arc<Shared>);

/// The size this reader wants; (0, 0) for the pictures as they are, each preceded by its size
/// (the OBS plugin). A camera library from before sizes existed says nothing.
fn wanted_size(stream: &mut TcpStream) -> (usize, usize) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let mut hello = [0; 8];
    if stream.read_exact(&mut hello).is_err() {
        return (WIDTH, HEIGHT);
    }
    let [a, b, c, d, e, f, g, h] = hello;
    let size = (
        u32::from_le_bytes([a, b, c, d]) as usize,
        u32::from_le_bytes([e, f, g, h]) as usize,
    );
    // Any program on this PC can connect: only the sizes we offer.
    if size == (0, 0) || SIZES.contains(&size) { size } else { (WIDTH, HEIGHT) }
}

impl Feed {
    pub fn serve(&self, listener: TcpListener) {
        let feed = self.0.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let feed = feed.clone();
                thread::spawn(move || {
                    let mut stream = stream;
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_nodelay(true);
                    let (width, height) = wanted_size(&mut stream);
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
                        // Scaled here, so that a slow reader never holds back the decoder.
                        let bytes = match &picture {
                            _ if width == 0 => native(picture.as_deref()),
                            Some(picture) => fit(picture, width, height),
                            None => black(width, height),
                        };
                        if stream.write_all(&bytes).is_err() {
                            break;
                        }
                    }
                });
            }
        });
    }

    fn publish(&self, picture: Option<Arc<Picture>>) {
        let mut latest = self.0.latest.lock().unwrap();
        *latest = (latest.0 + 1, picture);
        self.0.changed.notify_all();
    }

    pub fn push(&self, picture: Arc<Picture>) {
        self.publish(Some(picture));
    }

    /// The iPhone left: do not freeze on its last picture.
    pub fn clear(&self) {
        self.publish(None);
    }
}

/// Width, height, then the picture without the decoder's padding; zeroes without an iPhone.
fn native(picture: Option<&Picture>) -> Vec<u8> {
    let Some(picture) = picture else {
        return vec![0; 8];
    };
    let (width, height) = (picture.width & !1, picture.height & !1);
    let mut out = Vec::with_capacity(8 + width * height * 3 / 2);
    out.extend((width as u32).to_le_bytes());
    out.extend((height as u32).to_le_bytes());
    out.extend(fit(picture, width, height));
    out
}

/// Fits the picture into a `width` x `height` NV12 frame, with black bars if needed.
fn fit(source: &Picture, width: usize, height: usize) -> Vec<u8> {
    let mut out = black(width, height);
    // Even sizes and positions: colour is stored once for each 2x2 block.
    let scale = (width as f64 / source.width as f64).min(height as f64 / source.height as f64);
    let size = |from: usize, max: usize| ((from as f64 * scale).round() as usize).min(max) & !1;
    let (to_width, to_height) = (size(source.width, width), size(source.height, height));
    let (left, top) = (((width - to_width) / 2) & !1, ((height - to_height) / 2) & !1);

    let (from_luma, from_chroma) = source.data.split_at(source.stride * source.rows);
    let (luma, chroma) = out.split_at_mut(width * height);
    let same_width = to_width == source.width;
    // shortcut: nearest-neighbour scaling; filter it if the reduced sizes look too blocky.
    let columns: Vec<usize> = (0..to_width).map(|x| x * source.width / to_width).collect();
    for row in 0..to_height {
        let from = &from_luma[row * source.height / to_height * source.stride..];
        let line = &mut luma[(top + row) * width + left..][..to_width];
        if same_width {
            line.copy_from_slice(&from[..to_width]);
        } else {
            for (pixel, &column) in line.iter_mut().zip(&columns) {
                *pixel = from[column];
            }
        }
    }
    for row in 0..to_height / 2 {
        let from_row = row * (source.height / 2) / (to_height / 2);
        let from = &from_chroma[from_row * source.stride..];
        let line = &mut chroma[(top / 2 + row) * width + left..][..to_width];
        if same_width {
            line.copy_from_slice(&from[..to_width]);
        } else {
            for (x, pair) in line.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let column = x * (source.width / 2) / (to_width / 2) * 2;
                pair.copy_from_slice(&from[column..column + 2]);
            }
        }
    }
    out
}

/// Adds "Lucarne" to other apps' camera list. It stays there when the app closes: an app
/// whose camera disappears (OBS) stays frozen even after it comes back.
fn create() -> windows::core::Result<IMFVirtualCamera> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let camera = MFCreateVirtualCamera(
            MFVirtualCameraType_SoftwareCameraSource,
            MFVirtualCameraLifetime_System,
            MFVirtualCameraAccess_CurrentUser,
            w!("Lucarne"),
            &HSTRING::from(CLSID_TEXT),
            None,
        )?;
        camera.Start(None)?;
        Ok(camera)
    }
}

/// Takes "Lucarne" out of the camera list, when uninstalling.
pub fn remove() -> windows::core::Result<()> {
    unsafe { create()?.Remove() }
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

    fn grey(width: usize, height: usize, rows: usize) -> Picture {
        let data = vec![100; width * rows * 3 / 2];
        Picture { width, height, stride: width, rows, data }
    }

    #[test]
    fn the_obs_plugin_gets_pictures_at_their_own_size() {
        let feed = Feed::default();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        feed.serve(listener);
        let mut plugin = TcpStream::connect(address).unwrap();
        plugin.write_all(&[0; 8]).unwrap();
        // 8 padding lines, as the decoder gives for 1080p.
        feed.push(Arc::new(grey(1280, 720, 728)));
        loop {
            let mut head = [0; 8];
            plugin.read_exact(&mut head).unwrap();
            if head == [0; 8] {
                continue; // sent before the picture arrived
            }
            assert_eq!(head[..4], 1280u32.to_le_bytes());
            assert_eq!(head[4..], 720u32.to_le_bytes());
            let mut picture = vec![0; 1280 * 720 * 3 / 2];
            plugin.read_exact(&mut picture).unwrap();
            assert!(picture.iter().all(|&byte| byte == 100));
            break;
        }
    }

    #[test]
    fn small_large_and_portrait_pictures_fit_in_the_camera() {
        // 16:9, smaller, larger or with the decoder's padding lines: fills the whole frame.
        for source in [grey(1280, 720, 720), grey(1920, 1080, 1088), grey(3840, 2160, 2160)] {
            let out = fit(&source, WIDTH, HEIGHT);
            assert_eq!(out.len(), WIDTH * HEIGHT * 3 / 2);
            assert!(out.iter().all(|&byte| byte == 100));
        }
        // Portrait: black bars left and right, picture in the middle.
        let out = fit(&grey(720, 1280, 1280), WIDTH, HEIGHT);
        let middle_row = &out[HEIGHT / 2 * WIDTH..][..WIDTH];
        assert_eq!(
            (middle_row[0], middle_row[WIDTH / 2], middle_row[WIDTH - 1]),
            (16, 100, 16)
        );
    }
}
