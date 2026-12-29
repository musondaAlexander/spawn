//! Pictures to H.264, by the encoder every Windows has (except the N
//! editions). It runs on the processor: about 5 ms a picture in the trial of
//! 2026-12-29, faster there than two graphics cards' own encoders and the
//! same on every computer.

use std::mem::ManuallyDrop;

use windows::{
    Win32::{
        Media::MediaFoundation::{
            CLSID_MSH264EncoderMFT, CODECAPI_AVEncCommonMeanBitRate,
            CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVGOPSize,
            CODECAPI_AVLowLatencyMode, ICodecAPI, IMFMediaType, IMFSample, IMFTransform,
            MF_E_TRANSFORM_NEED_MORE_INPUT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
            MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO,
            MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX, MF_VERSION,
            MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video,
            MFNominalRange_16_235, MFSTARTUP_LITE, MFStartup, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
            MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFVideoFormat_H264,
            MFVideoFormat_NV12, MFVideoInterlace_Progressive, MFVideoTransferMatrix_BT709,
            eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_Base,
        },
        System::{
            Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
            Variant::VARIANT,
        },
    },
    core::{GUID, Interface, Result},
};

/// Prepares the calling thread and Windows' media functions.
pub(super) fn prepare() -> Result<()> {
    // SAFETY: called once on the thread that encodes, before anything else.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_LITE)
    }
}

/// One stream of pictures of one size. Its first is a whole one, all others
/// hold only what changed: the connection loses nothing, so no more whole
/// ones are needed.
pub(super) struct Encoder {
    transform: IMFTransform,
    settings: ICodecAPI,
    detail: u32,
    room: u32,
}

fn media_type(format: &GUID, width: u32, height: u32) -> Result<IMFMediaType> {
    let pair = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
    // SAFETY: sets plain values on an object made here.
    unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, format)?;
        kind.SetUINT32(
            &MF_MT_INTERLACE_MODE,
            MFVideoInterlace_Progressive.0.cast_unsigned(),
        )?;
        kind.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))?;
        kind.SetUINT64(&MF_MT_FRAME_RATE, pair(30, 1))?;
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        kind.SetUINT32(
            &MF_MT_YUV_MATRIX,
            MFVideoTransferMatrix_BT709.0.cast_unsigned(),
        )?;
        kind.SetUINT32(
            &MF_MT_VIDEO_NOMINAL_RANGE,
            MFNominalRange_16_235.0.cast_unsigned(),
        )?;
        Ok(kind)
    }
}

fn sample(size: u32, bytes: &[u8]) -> Result<IMFSample> {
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

impl Encoder {
    pub(super) fn new(width: u32, height: u32, detail: u32) -> Result<Self> {
        // SAFETY: COM calls on objects made here, with values that outlive
        // them.
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER)?;
            let settings: ICodecAPI = transform.cast()?;
            settings.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true))?;
            // Wishes: an encoder that does not know them still works.
            let steady = eAVEncCommonRateControlMode_CBR.0.cast_unsigned();
            let _ = settings.SetValue(&CODECAPI_AVEncCommonRateControlMode, &VARIANT::from(steady));
            let _ = settings.SetValue(&CODECAPI_AVEncMPVGOPSize, &VARIANT::from(1_000_000_u32));

            let output = media_type(&MFVideoFormat_H264, width, height)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, detail)?;
            // The simplest profile: a decoder never waits for a later
            // picture before it shows this one.
            output.SetUINT32(
                &MF_MT_MPEG2_PROFILE,
                eAVEncH264VProfile_Base.0.cast_unsigned(),
            )?;
            transform.SetOutputType(0, &output, 0)?;
            transform.SetInputType(0, &media_type(&MFVideoFormat_NV12, width, height)?, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let room = transform.GetOutputStreamInfo(0)?.cbSize;
            Ok(Self {
                transform,
                settings,
                detail,
                room: room.max(width * height * 3 / 2),
            })
        }
    }

    /// Bits per second from the next picture on.
    pub(super) fn set_detail(&mut self, detail: u32) {
        // Small steps are not worth it.
        if detail.abs_diff(self.detail) < self.detail / 20 {
            return;
        }
        // SAFETY: the value outlives the call.
        let set = unsafe {
            self.settings
                .SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(detail))
        };
        if set.is_ok() {
            self.detail = detail;
        }
    }

    /// Encodes a picture taken `at` (in 100 ns since the start).
    pub(super) fn encode(&mut self, nv12: &[u8], at: i64) -> Result<Vec<u8>> {
        let size = u32::try_from(nv12.len()).unwrap_or(0);
        let mut encoded = Vec::new();
        // SAFETY: the samples live until the calls that use them are over;
        // what the encoder put into `output` is dropped once each time. The
        // slice ends before its buffer is unlocked.
        unsafe {
            let input = sample(size, nv12)?;
            input.SetSampleTime(at)?;
            input.SetSampleDuration(333_333)?;
            self.transform.ProcessInput(0, &input, 0)?;
            loop {
                let mut output = [MFT_OUTPUT_DATA_BUFFER {
                    pSample: ManuallyDrop::new(Some(sample(self.room, &[])?)),
                    ..Default::default()
                }];
                let mut status = 0;
                let done = self
                    .transform
                    .ProcessOutput(0, &mut output, &raw mut status);
                let taken = ManuallyDrop::take(&mut output[0].pSample);
                drop(ManuallyDrop::take(&mut output[0].pEvents));
                match done {
                    Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                        return Ok(encoded);
                    }
                    result => result?,
                }
                if let Some(taken) = taken {
                    let buffer = taken.ConvertToContiguousBuffer()?;
                    let (mut data, mut length) = (std::ptr::null_mut(), 0);
                    buffer.Lock(&raw mut data, None, Some(&raw mut length))?;
                    encoded.extend_from_slice(std::slice::from_raw_parts(data, length as usize));
                    buffer.Unlock()?;
                }
            }
        }
    }
}

/// Whether an encoded picture can be shown without the ones before: it has
/// a slice of an IDR picture (type 5).
pub(super) fn is_whole(encoded: &[u8]) -> bool {
    encoded
        .windows(4)
        .any(|four| four[..3] == [0, 0, 1] && four[3] & 0x1f == 5)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The encoder every Windows brings gives a picture for each picture at
    /// once, and only the first one is whole.
    #[test]
    fn every_picture_comes_out_at_once() {
        prepare().unwrap();
        let (width, height) = (640_u32, 360_u32);
        let mut encoder = Encoder::new(width, height, 2_000_000).unwrap();
        for number in 0..40_u8 {
            let light = (width * height) as usize;
            let mut nv12 = vec![128; light * 3 / 2];
            nv12[..light].fill(16 + number * 3);
            encoder.set_detail(2_000_000 - u32::from(number) * 40_000);
            let encoded = encoder.encode(&nv12, i64::from(number) * 333_333).unwrap();
            assert!(!encoded.is_empty(), "picture {number} was kept back");
            assert_eq!(is_whole(&encoded), number == 0, "picture {number}");
        }
    }
}
