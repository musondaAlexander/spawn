//! Pictures of another computer's screen, decoded by the H.264 decoder that
//! every Windows has (except the N editions).
#![allow(
    unsafe_code,
    reason = "Windows' media functions have no safe API (DECISIONS.md, 2027-01-01)"
)]

use std::mem::ManuallyDrop;

use windows::{
    Win32::{
        Media::MediaFoundation::{
            CLSID_MSH264DecoderMFT, IMFMediaType, IMFSample, IMFTransform,
            MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY,
            MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_VERSION,
            MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video,
            MFSTARTUP_LITE, MFStartup, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
            MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
            MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFVideoFormat_H264, MFVideoFormat_NV12,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        },
    },
    core::Result,
};

/// One picture, four bytes for each pixel: blue, green, red, and 255.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub bytes: Vec<u8>,
}

/// How the decoder lays out its pictures.
#[derive(Clone, Copy, Default)]
struct Layout {
    stride: usize,
    /// Rows it stores; they may be more than the picture has.
    rows: usize,
}

pub struct Decoder {
    transform: IMFTransform,
    layout: Layout,
    at: i64,
}

/// Prepares the calling thread and Windows' media functions.
pub fn prepare() -> Result<()> {
    // SAFETY: called once on the thread that decodes, before anything else.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_LITE)
    }
}

fn sample(size: usize, bytes: &[u8]) -> Result<IMFSample> {
    let size = u32::try_from(size).unwrap_or(u32::MAX);
    // SAFETY: the buffer has room for `size` bytes, at least as many as are
    // copied into it while it is locked.
    unsafe {
        let buffer = MFCreateMemoryBuffer(size)?;
        if !bytes.is_empty() {
            let mut to = std::ptr::null_mut();
            buffer.Lock(&raw mut to, None, None)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(size)?;
        }
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        Ok(sample)
    }
}

impl Decoder {
    pub fn new() -> Result<Self> {
        // SAFETY: COM calls on objects made here, with values that outlive
        // them.
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            // Gives each picture at once, and waits for no later one.
            transform.GetAttributes()?.SetUINT32(&MF_LOW_LATENCY, 1)?;
            let input: IMFMediaType = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            transform.SetInputType(0, &input, 0)?;
            let mut decoder = Self {
                transform,
                layout: Layout::default(),
                at: 0,
            };
            decoder.choose_output()?;
            decoder
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            decoder
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(decoder)
        }
    }

    /// Takes the decoder's pictures as NV12, in the size they have now.
    fn choose_output(&mut self) -> Result<()> {
        // SAFETY: as in `new`.
        unsafe {
            for at in 0.. {
                let kind = self.transform.GetOutputAvailableType(0, at)?;
                if kind.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_NV12 {
                    continue;
                }
                self.transform.SetOutputType(0, &kind, 0)?;
                let size = kind.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                let (width, rows) = ((size >> 32) as usize, (size & 0xffff_ffff) as usize);
                let stride = kind
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .map_or(width, |stride| stride as usize);
                self.layout = Layout { stride, rows };
                break;
            }
        }
        Ok(())
    }

    /// Decodes one picture that is `width` by `height`. `None` if the decoder
    /// wants more first.
    pub fn decode(&mut self, h264: &[u8], width: usize, height: usize) -> Result<Option<Picture>> {
        let mut shown = None;
        // SAFETY: the samples live until the calls that use them are over;
        // what the decoder put into `output` is dropped once each time. The
        // slice ends before its buffer is unlocked.
        unsafe {
            let input = sample(h264.len(), h264)?;
            self.at += 333_333;
            input.SetSampleTime(self.at)?;
            self.transform.ProcessInput(0, &input, 0)?;
            loop {
                let about = self.transform.GetOutputStreamInfo(0)?;
                let brings = about.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0.cast_unsigned();
                let own = if brings == 0 {
                    Some(sample(about.cbSize.max(1) as usize, &[])?)
                } else {
                    None
                };
                let mut output = [MFT_OUTPUT_DATA_BUFFER {
                    pSample: ManuallyDrop::new(own),
                    ..Default::default()
                }];
                let mut status = 0;
                let done = self
                    .transform
                    .ProcessOutput(0, &mut output, &raw mut status);
                let taken = ManuallyDrop::take(&mut output[0].pSample);
                drop(ManuallyDrop::take(&mut output[0].pEvents));
                match done {
                    Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(shown),
                    Err(err) if err.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.choose_output()?;
                        continue;
                    }
                    result => result?,
                }
                let Some(taken) = taken else { continue };
                let buffer = taken.ConvertToContiguousBuffer()?;
                let (mut data, mut length) = (std::ptr::null_mut(), 0);
                buffer.Lock(&raw mut data, None, Some(&raw mut length))?;
                let nv12 = std::slice::from_raw_parts(data, length as usize);
                shown = to_pixels(nv12, self.layout, width, height);
                buffer.Unlock()?;
            }
        }
    }
}

/// Video's colours (NV12, BT.709, 16 to 235) to pixels. `None` if the
/// decoder gave less than such a picture needs.
fn to_pixels(nv12: &[u8], layout: Layout, width: usize, height: usize) -> Option<Picture> {
    let Layout { stride, rows } = layout;
    if width == 0
        || height == 0
        || stride < width
        || rows < height
        || nv12.len() < stride * rows + stride * height.div_ceil(2)
    {
        return None;
    }
    let (light, colours) = nv12.split_at(stride * rows);
    let mut bytes = vec![255_u8; width * height * 4];
    let clamp = |value: i32| u8::try_from((value >> 8).clamp(0, 255)).unwrap_or(0);
    let row = |y: usize, to: &mut [u8]| {
        let light = &light[y * stride..][..width];
        let colours = &colours[y / 2 * stride..][..width.next_multiple_of(2).min(stride)];
        let pairs = colours.as_chunks::<2>().0;
        for ((to, light), [u, v]) in to
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip(light.as_chunks::<2>().0)
            .zip(pairs)
        {
            let (u, v) = (i32::from(*u) - 128, i32::from(*v) - 128);
            let (blue, green, red) = (541 * u, -55 * u - 136 * v, 459 * v);
            for (at, light) in light.iter().enumerate() {
                let light = 298 * (i32::from(*light) - 16) + 128;
                to[at * 4] = clamp(light + blue);
                to[at * 4 + 1] = clamp(light + green);
                to[at * 4 + 2] = clamp(light + red);
            }
        }
    };
    // A few rows for each of some threads: a whole screen is a lot of pixels.
    let parts = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let many = height.div_ceil(parts).next_multiple_of(2);
    std::thread::scope(|scope| {
        for (part, chunk) in bytes.chunks_mut(many * width * 4).enumerate() {
            scope.spawn(move || {
                for (y, to) in chunk.chunks_exact_mut(width * 4).enumerate() {
                    row(part * many + y, to);
                }
            });
        }
    });
    Some(Picture {
        width,
        height,
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use windows::Win32::Media::MediaFoundation::{
        CLSID_MSH264EncoderMFT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_INTERLACE_MODE,
        MF_MT_MPEG2_PROFILE, MFVideoInterlace_Progressive, eAVEncH264VProfile_Base,
    };

    use super::*;

    /// A stream as the other computer makes it (`spawn-tray`
    /// `screen/encode.rs`), of pictures in one colour each.
    fn encode(width: u32, height: u32, colours: &[[u8; 3]]) -> Vec<Vec<u8>> {
        let pair = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
        // SAFETY: as in the decoder.
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER).unwrap();
            let kind = |format| {
                let kind = MFCreateMediaType().unwrap();
                kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
                kind.SetGUID(&MF_MT_SUBTYPE, format).unwrap();
                kind.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))
                    .unwrap();
                kind.SetUINT64(&MF_MT_FRAME_RATE, pair(30, 1)).unwrap();
                kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    .unwrap();
                kind
            };
            let output = kind(&MFVideoFormat_H264);
            output.SetUINT32(&MF_MT_AVG_BITRATE, 8_000_000).unwrap();
            output
                .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)
                .unwrap();
            transform
                .GetAttributes()
                .unwrap()
                .SetUINT32(&MF_LOW_LATENCY, 1)
                .unwrap();
            transform.SetOutputType(0, &output, 0).unwrap();
            transform
                .SetInputType(0, &kind(&MFVideoFormat_NV12), 0)
                .unwrap();
            let light = (width * height) as usize;
            let mut stream = Vec::new();
            for (number, [y, u, v]) in (0_i64..).zip(colours) {
                let mut nv12 = vec![*y; light];
                nv12.extend([*u, *v].repeat(light / 4));
                let input = sample(nv12.len(), &nv12).unwrap();
                input.SetSampleTime(number * 333_333).unwrap();
                input.SetSampleDuration(333_333).unwrap();
                transform.ProcessInput(0, &input, 0).unwrap();
                let mut picture = Vec::new();
                loop {
                    let mut output = [MFT_OUTPUT_DATA_BUFFER {
                        pSample: ManuallyDrop::new(Some(sample(light * 2, &[]).unwrap())),
                        ..Default::default()
                    }];
                    let mut status = 0;
                    let done = transform.ProcessOutput(0, &mut output, &raw mut status);
                    let taken = ManuallyDrop::take(&mut output[0].pSample);
                    drop(ManuallyDrop::take(&mut output[0].pEvents));
                    if done.is_err() {
                        break;
                    }
                    let buffer = taken.unwrap().ConvertToContiguousBuffer().unwrap();
                    let (mut data, mut length) = (std::ptr::null_mut(), 0);
                    buffer
                        .Lock(&raw mut data, None, Some(&raw mut length))
                        .unwrap();
                    picture.extend(std::slice::from_raw_parts(data, length as usize));
                    buffer.Unlock().unwrap();
                }
                stream.push(picture);
            }
            stream
        }
    }

    /// The whole way of a picture, in a size that the decoder stores with
    /// more rows (1080 is no multiple of 16).
    #[test]
    fn pictures_come_out_at_once_in_their_colours() {
        prepare().unwrap();
        let (width, height) = (1920, 1080);
        // White, red and blue as the other side turns them into video.
        let colours = [[235, 128, 128], [63, 102, 240], [32, 240, 118]];
        let wanted = [[255, 255, 255], [0, 0, 255], [255, 0, 0]];
        let stream = encode(width, height, &colours);
        let mut decoder = Decoder::new().unwrap();
        for (number, (h264, wanted)) in stream.iter().zip(wanted).enumerate() {
            assert!(!h264.is_empty(), "the encoder kept picture {number}");
            let picture = decoder
                .decode(h264, width as usize, height as usize)
                .unwrap()
                .unwrap_or_else(|| panic!("picture {number} was kept back"));
            assert_eq!((picture.width, picture.height), (1920, 1080));
            for at in [0, 1920 * 540 + 960, 1920 * 1080 - 1] {
                let pixel = &picture.bytes[at * 4..][..4];
                for (got, want) in pixel.iter().zip(wanted) {
                    assert!(got.abs_diff(want) < 12, "picture {number}: {pixel:?}");
                }
                assert_eq!(pixel[3], 255);
            }
        }
    }

    #[test]
    fn a_picture_that_is_too_small_is_not_read() {
        let layout = Layout {
            stride: 16,
            rows: 16,
        };
        assert!(to_pixels(&[0; 16 * 16], layout, 16, 16).is_none());
        assert!(to_pixels(&[0; 16 * 24], layout, 32, 16).is_none());
        assert!(to_pixels(&[0; 16 * 24], layout, 16, 16).is_some());
    }
}
