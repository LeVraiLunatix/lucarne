//! H.264 decoding by Windows' own decoder (Media Foundation), in low latency mode, on the
//! graphics card when it can.
use windows::Win32::Foundation::{E_FAIL, HMODULE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::core::{GUID, Interface, Result};

/// CLSID_CMSH264DecoderMFT.
const H264_DECODER: GUID = GUID::from_u128(0x62ce7e72_4c71_4d20_b15d_452831a87d9d);

/// A decoded picture: a brightness plane of `stride` x `rows`, then the colour plane.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub rows: usize,
    pub data: Vec<u8>,
}

pub struct Decoder {
    transform: IMFTransform,
    /// Visible size, line length and bytes of an output picture.
    layout: (usize, usize, usize, usize),
    /// On the graphics card the decoder hands out its own samples.
    provides_samples: bool,
    time: i64,
}

/// What lets the decoder use the graphics card.
fn graphics_card() -> Result<IMFDXGIDeviceManager> {
    unsafe {
        let mut device = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
        let device = device.ok_or(E_FAIL)?;
        let _ = device.cast::<ID3D10Multithread>()?.SetMultithreadProtected(true);
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.ok_or(E_FAIL)?;
        manager.ResetDevice(&device, token)?;
        Ok(manager)
    }
}

impl Decoder {
    pub fn new() -> Result<Decoder> {
        Self::with(true).or_else(|_| Self::with(false))
    }

    fn with(on_graphics_card: bool) -> Result<Decoder> {
        unsafe {
            // Already initialised on this thread is fine.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let transform: IMFTransform = CoCreateInstance(&H264_DECODER, None, CLSCTX_INPROC_SERVER)?;
            // Give each picture back at once instead of buffering some.
            transform.GetAttributes()?.SetUINT32(&MF_LOW_LATENCY, 1)?;
            if on_graphics_card {
                let manager = graphics_card()?;
                transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            }
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            transform.SetInputType(0, &input, 0)?;
            let mut decoder = Decoder { transform, layout: (0, 0, 0, 0), provides_samples: false, time: 0 };
            decoder.choose_output()?;
            decoder.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            decoder.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(decoder)
        }
    }

    /// Asks for NV12 and notes where the picture sits in the output buffer.
    fn choose_output(&mut self) -> Result<()> {
        unsafe {
            for index in 0.. {
                let kind = self.transform.GetOutputAvailableType(0, index)?;
                if kind.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_NV12 {
                    continue;
                }
                self.transform.SetOutputType(0, &kind, 0)?;
                let size = kind.GetUINT64(&MF_MT_FRAME_SIZE)?;
                let (coded_width, rows) = ((size >> 32) as usize, (size & 0xffff_ffff) as usize);
                let stride = kind.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(coded_width, |s| s as usize);
                // 1080p is coded as 1088 lines: only the aperture is meant to be seen.
                let mut area = MFVideoArea::default();
                let bytes = std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size_of::<MFVideoArea>());
                let (width, height) = match kind.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None) {
                    Ok(()) => (area.Area.cx as usize, area.Area.cy as usize),
                    Err(_) => (coded_width, rows),
                };
                let info = self.transform.GetOutputStreamInfo(0)?;
                self.provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
                self.layout = (width.min(stride), height.min(rows), stride, info.cbSize as usize);
                break;
            }
            Ok(())
        }
    }

    /// Feeds one access unit; returns the newest picture it completed, if any.
    pub fn decode(&mut self, unit: &[u8]) -> Result<Option<Picture>> {
        unsafe {
            let buffer = MFCreateMemoryBuffer(unit.len() as u32)?;
            let mut to = std::ptr::null_mut();
            buffer.Lock(&mut to, None, None)?;
            std::ptr::copy_nonoverlapping(unit.as_ptr(), to, unit.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(unit.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(self.time)?;
            self.time += 1;
            self.transform.ProcessInput(0, &sample, 0)?;
            self.drain()
        }
    }

    unsafe fn drain(&mut self) -> Result<Option<Picture>> {
        let mut newest = None;
        loop {
            unsafe {
                let (width, height, stride, length) = self.layout;
                let ours = if self.provides_samples {
                    None
                } else {
                    let sample = MFCreateSample()?;
                    sample.AddBuffer(&MFCreateMemoryBuffer(length as u32)?)?;
                    Some(sample)
                };
                let mut out = [MFT_OUTPUT_DATA_BUFFER {
                    pSample: std::mem::ManuallyDrop::new(ours),
                    ..Default::default()
                }];
                let mut status = 0;
                let result = self.transform.ProcessOutput(0, &mut out, &mut status);
                let [mut out] = out;
                let sample = std::mem::ManuallyDrop::take(&mut out.pSample);
                std::mem::ManuallyDrop::drop(&mut out.pEvents);
                match result {
                    Ok(()) => {
                        let buffer = sample.ok_or(E_FAIL)?.ConvertToContiguousBuffer()?;
                        let (mut from, mut used) = (std::ptr::null_mut(), 0);
                        buffer.Lock(&mut from, None, Some(&mut used))?;
                        let data = std::slice::from_raw_parts(from, used as usize).to_vec();
                        buffer.Unlock()?;
                        // Brightness, then half as much colour: the stored height follows.
                        let rows = data.len() / 3 * 2 / stride;
                        if rows >= height {
                            newest = Some(Picture { width, height, stride, rows, data });
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(newest),
                    // Sent once the first picture tells the real size, and on every change.
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.choose_output()?,
                    Err(e) => return Err(e),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::encoder::Encoder;
    use openh264::formats::YUVBuffer;

    /// The graphics card and the processor must give the same picture, laid out the same way.
    #[test]
    fn both_decoders_read_the_same_picture() {
        let (width, height) = (1920, 1080);
        let mut yuv = vec![128u8; width * height * 3 / 2];
        for (i, pixel) in yuv[..width * height].iter_mut().enumerate() {
            *pixel = 40 + ((i % width) / 16 + i / width / 16) as u8;
        }
        yuv[width * height..width * height * 5 / 4].fill(90);
        let unit = Encoder::new().unwrap().encode(&YUVBuffer::from_vec(yuv, width, height)).unwrap().to_vec();
        let mut read = Vec::new();
        for on_graphics_card in [false, true] {
            let Ok(mut decoder) = Decoder::with(on_graphics_card) else {
                println!("no graphics card decoder here");
                continue;
            };
            let picture = decoder.decode(&unit).unwrap().expect("no picture at once");
            assert_eq!((picture.width, picture.height), (width, height));
            let luma = [(0, 0), (1000, 500), (width - 1, height - 1)].map(|(x, y)| picture.data[y * picture.stride + x]);
            let colour = picture.stride * picture.rows + 500 * picture.stride + 1000;
            read.push((luma, picture.data[colour], picture.data[colour + 1]));
        }
        assert!(read[0].1.abs_diff(90) < 8 && read[0].2.abs_diff(128) < 8, "{read:?}");
        assert!(read.windows(2).all(|w| w[0] == w[1]), "{read:?}");
    }
}
