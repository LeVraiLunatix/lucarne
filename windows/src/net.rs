//! Link with the iPhone. See PROTOCOL.md.
use std::error::Error;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Cursor, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::camera::Feed;
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use serde_json::{Value, json};

pub const PC_PORT: u16 = 47800;
pub const PHONE_PORT: u16 = 47801;
pub const VIDEO: u8 = 1;
pub const JSON: u8 = 2;
const MAX_MESSAGE: usize = 8 << 20;
const MAX_HELLO: usize = 1024;

pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// The one connected iPhone, if any.
#[derive(Default)]
pub struct Session {
    pub via: Option<&'static str>,
    pub frame: Option<Frame>,
    pub state: Value,
    out: Option<TcpStream>,
}

#[derive(Clone)]
pub struct Link {
    pub session: Arc<Mutex<Session>>,
    /// Pictures for the virtual camera.
    pub camera: Feed,
    wake: Arc<dyn Fn() + Send + Sync>,
}

pub fn write_msg(to: &mut impl Write, kind: u8, data: &[u8]) -> io::Result<()> {
    let mut message = Vec::with_capacity(5 + data.len());
    message.push(kind);
    message.extend((data.len() as u32).to_be_bytes());
    message.extend(data);
    to.write_all(&message)
}

pub fn read_msg(from: &mut impl Read, max: usize) -> io::Result<(u8, Vec<u8>)> {
    let mut head = [0; 5];
    from.read_exact(&mut head)?;
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message trop grand",
        ));
    }
    let mut data = vec![0; len];
    from.read_exact(&mut data)?;
    Ok((head[0], data))
}

pub fn new_code() -> String {
    // RandomState is seeded by the operating system.
    format!("{:06}", RandomState::new().hash_one(0u8) % 1_000_000)
}

/// Address of this PC on the local network. No packet is sent.
pub fn local_ip() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

fn read_hello(mut stream: &TcpStream) -> io::Result<Value> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    stream.set_nodelay(true)?;
    let (kind, data) = read_msg(&mut stream, MAX_HELLO)?;
    let hello: Value = serde_json::from_slice(&data)?;
    if kind != JSON || hello["t"] != "hello" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(hello)
}

fn reply(mut stream: &TcpStream, message: Value) {
    let _ = write_msg(&mut stream, JSON, message.to_string().as_bytes());
}

impl Link {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Link {
            session: Default::default(),
            camera: Default::default(),
            wake: Arc::new(wake),
        }
    }

    /// Wi-Fi: the iPhone connects to us and must give the code shown on screen.
    pub fn listen(&self, listener: TcpListener, code: Arc<Mutex<String>>) {
        let link = self.clone();
        thread::spawn(move || {
            let mut failures = 0u32;
            // Handshakes are handled one at a time, which also slows down code guessing.
            for stream in listener.incoming().flatten() {
                let Ok(hello) = read_hello(&stream) else {
                    continue;
                };
                if hello["code"].as_str() != Some(code.lock().unwrap().as_str()) {
                    reply(&stream, json!({"t": "error", "message": "Code incorrect"}));
                    failures += 1;
                    if failures.is_multiple_of(5) {
                        *code.lock().unwrap() = new_code();
                        (link.wake)();
                    }
                    thread::sleep(Duration::from_secs(2));
                    continue;
                }
                let link = link.clone();
                thread::spawn(move || link.run(stream, "Wi-Fi"));
            }
        });
    }

    /// USB: we connect to the iPhone through Apple's usbmux service.
    pub fn dial_usb(&self) {
        let link = self.clone();
        thread::spawn(move || {
            loop {
                if link.session.lock().unwrap().via.is_none() {
                    for device in usb_devices().unwrap_or_default() {
                        let Ok(stream) = usb_connect(device, PHONE_PORT) else {
                            continue;
                        };
                        if read_hello(&stream).is_ok() {
                            link.run(stream, "USB");
                            break;
                        }
                    }
                }
                thread::sleep(Duration::from_secs(2));
            }
        });
    }

    pub fn send(&self, message: &Value) {
        if let Some(out) = self.session.lock().unwrap().out.as_mut()
            && write_msg(out, JSON, message.to_string().as_bytes()).is_err()
        {
            let _ = out.shutdown(Shutdown::Both);
        }
    }

    fn run(&self, stream: TcpStream, via: &'static str) {
        let Ok(out) = stream.try_clone() else { return };
        {
            let mut session = self.session.lock().unwrap();
            if session.via.is_some() {
                reply(
                    &stream,
                    json!({"t": "error", "message": "Un iPhone est déjà connecté"}),
                );
                return;
            }
            *session = Session {
                via: Some(via),
                out: Some(out),
                ..Default::default()
            };
        }
        self.send(&json!({"t": "ok"}));
        let _ = self.receive(stream);
        *self.session.lock().unwrap() = Session::default();
        self.camera.clear();
        (self.wake)();
    }

    fn receive(&self, mut stream: TcpStream) -> Result<(), Box<dyn Error>> {
        // shortcut: software decoding, enough up to 1080p; use Media Foundation for 4K.
        let mut decoder = Decoder::new()?;
        loop {
            let (kind, data) = read_msg(&mut stream, MAX_MESSAGE)?;
            match kind {
                VIDEO => match decoder.decode(&data) {
                    Ok(Some(picture)) => {
                        let (width, height) = picture.dimensions();
                        let mut rgba = vec![0; width * height * 4];
                        picture.write_rgba8(&mut rgba);
                        self.camera.push(&picture);
                        self.session.lock().unwrap().frame = Some(Frame {
                            width,
                            height,
                            rgba,
                        });
                    }
                    Ok(None) => {}
                    Err(_) => self.send(&json!({"t": "keyframe"})),
                },
                JSON => {
                    let message: Value = serde_json::from_slice(&data)?;
                    if message["t"] == "state" {
                        self.session.lock().unwrap().state = message;
                    }
                }
                _ => {}
            }
            (self.wake)();
        }
    }
}

type UsbResult<T> = Result<T, Box<dyn Error>>;

fn usbmux(kind: &str, extra: &[(&str, u64)]) -> UsbResult<(TcpStream, plist::Dictionary)> {
    let mut request = plist::Dictionary::new();
    request.insert("MessageType".into(), kind.into());
    request.insert("ClientVersionString".into(), "lucarne".into());
    request.insert("ProgName".into(), "lucarne".into());
    for (key, value) in extra {
        request.insert((*key).into(), (*value).into());
    }
    let mut body = Vec::new();
    plist::Value::Dictionary(request).to_writer_xml(&mut body)?;

    let address: SocketAddr = "127.0.0.1:27015".parse()?;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(500))?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    // Header: total length, protocol version 1, message type 8 (plist), tag.
    for word in [body.len() as u32 + 16, 1, 8, 1] {
        stream.write_all(&word.to_le_bytes())?;
    }
    stream.write_all(&body)?;

    let mut head = [0; 16];
    stream.read_exact(&mut head)?;
    let len = (u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize)
        .checked_sub(16)
        .filter(|len| *len <= MAX_MESSAGE)
        .ok_or("réponse usbmux invalide")?;
    let mut answer = vec![0; len];
    stream.read_exact(&mut answer)?;
    let answer = plist::Value::from_reader(Cursor::new(answer))?
        .into_dictionary()
        .ok_or("réponse usbmux invalide")?;
    Ok((stream, answer))
}

fn usb_devices() -> UsbResult<Vec<u64>> {
    let (_, answer) = usbmux("ListDevices", &[])?;
    let list = answer
        .get("DeviceList")
        .and_then(|v| v.as_array())
        .ok_or("pas de liste")?;
    Ok(list
        .iter()
        .filter_map(|v| v.as_dictionary())
        .filter(|d| {
            let properties = d.get("Properties").and_then(|v| v.as_dictionary());
            properties
                .and_then(|p| p.get("ConnectionType"))
                .and_then(|v| v.as_string())
                == Some("USB")
        })
        .filter_map(|d| d.get("DeviceID")?.as_unsigned_integer())
        .collect())
}

fn usb_connect(device: u64, port: u16) -> UsbResult<TcpStream> {
    // usbmux expects the port in network byte order.
    let (stream, answer) = usbmux(
        "Connect",
        &[
            ("DeviceID", device),
            ("PortNumber", port.swap_bytes() as u64),
        ],
    )?;
    match answer.get("Number").and_then(|v| v.as_unsigned_integer()) {
        Some(0) => Ok(stream),
        _ => Err("connexion refusée".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::encoder::Encoder;
    use openh264::formats::YUVBuffer;
    use std::time::Instant;

    fn connect(address: SocketAddr, code: &str) -> (TcpStream, Value) {
        let mut phone = TcpStream::connect(address).unwrap();
        let hello = json!({"t": "hello", "code": code}).to_string();
        write_msg(&mut phone, JSON, hello.as_bytes()).unwrap();
        let (_, data) = read_msg(&mut phone, MAX_HELLO).unwrap();
        (phone, serde_json::from_slice(&data).unwrap())
    }

    #[test]
    fn fake_iphone_over_wifi() {
        let link = Link::new(|| {});
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        link.listen(listener, Arc::new(Mutex::new("123456".into())));

        assert_eq!(connect(address, "000000").1["t"], "error");
        let (mut phone, answer) = connect(address, "123456");
        assert_eq!(answer["t"], "ok");

        let state = json!({"t": "state", "settings": {"zoom": 2.0}}).to_string();
        write_msg(&mut phone, JSON, state.as_bytes()).unwrap();
        let picture = Encoder::new()
            .unwrap()
            .encode(&YUVBuffer::new(1920, 1080))
            .unwrap()
            .to_vec();
        write_msg(&mut phone, VIDEO, &picture).unwrap();

        let start = Instant::now();
        while link.session.lock().unwrap().frame.is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "no picture decoded"
            );
            thread::sleep(Duration::from_millis(2));
        }
        {
            let session = link.session.lock().unwrap();
            let frame = session.frame.as_ref().unwrap();
            assert_eq!((frame.width, frame.height), (1920, 1080));
            assert_eq!(session.state["settings"]["zoom"], 2.0);
        }

        link.send(&json!({"t": "set", "key": "zoom", "value": 3.0}));
        let (_, data) = read_msg(&mut phone, MAX_HELLO).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&data).unwrap()["value"],
            3.0
        );
    }

    #[test]
    fn oversized_message_is_refused() {
        let message = [JSON, 0xff, 0xff, 0xff, 0xff];
        assert!(read_msg(&mut &message[..], MAX_MESSAGE).is_err());
    }
}
