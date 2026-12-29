//! Stands in for the iPhone to try the PC app: cargo run --example fake_iphone -- 123456
use std::net::TcpStream;
use std::thread;
use std::time::{Duration, Instant};

use lucarne::net::{JSON, PC_PORT, VIDEO, read_msg, write_msg};
use openh264::encoder::Encoder;
use openh264::formats::YUVBuffer;
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let code = std::env::args().nth(1).ok_or("code manquant")?;
    let mut pc = TcpStream::connect(("127.0.0.1", PC_PORT))?;
    write_msg(
        &mut pc,
        JSON,
        json!({"t": "hello", "code": code}).to_string().as_bytes(),
    )?;
    let state = json!({"t": "state", "battery": 80,
        "caps": {"lenses": ["ultra", "wide", "front"], "zoomMax": 10, "torch": true},
        "settings": {"lens": "wide", "zoom": 1.0, "resolution": "1080p", "fps": 30, "quality": "high",
            "stabilization": "standard", "rotation": 0, "focusMode": "auto", "focus": 0.5,
            "exposureLocked": false, "exposureBias": 0.0, "wbMode": "auto", "temperature": 5000,
            "torch": 0.0, "mirror": false, "grid": true, "blackScreen": false, "remoteAllowed": true}});
    write_msg(&mut pc, JSON, state.to_string().as_bytes())?;

    let mut incoming = pc.try_clone()?;
    thread::spawn(move || {
        while let Ok((_, data)) = read_msg(&mut incoming, 1024) {
            println!("PC -> {}", String::from_utf8_lossy(&data));
        }
        std::process::exit(0);
    });

    let (width, height) = (1280usize, 720usize);
    let mut encoder = Encoder::new()?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(120) {
        let shift = start.elapsed().as_millis() as usize / 10;
        // Moving grey bars: brightness plane, then two neutral colour planes.
        let mut yuv = vec![128u8; width * height * 3 / 2];
        for (i, pixel) in yuv[..width * height].iter_mut().enumerate() {
            *pixel = 60 + (((i % width + shift) / 80 % 2) * 90) as u8;
        }
        let picture = encoder
            .encode(&YUVBuffer::from_vec(yuv, width, height))?
            .to_vec();
        write_msg(&mut pc, VIDEO, &picture)?;
        thread::sleep(Duration::from_millis(33));
    }
    Ok(())
}
