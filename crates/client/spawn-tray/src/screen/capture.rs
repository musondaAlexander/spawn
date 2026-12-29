//! The screen as pictures, by Windows' desktop duplication: it hands over
//! the finished picture on the graphics card, and only when something
//! changed. The graphics card also shrinks it and turns it into the colours
//! video uses (NV12), where it can.

use std::mem::ManuallyDrop;

use windows::{
    Win32::{
        Foundation::{HMODULE, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
                D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
                D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
                D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_ROTATION,
                D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11CreateDevice,
                ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, ID3D11VideoContext,
                ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorInputView,
                ID3D11VideoProcessorOutputView,
            },
            Dxgi::{
                Common::{
                    DXGI_FORMAT_NV12, DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_ROTATE270,
                    DXGI_RATIONAL, DXGI_SAMPLE_DESC,
                },
                CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_WAIT_TIMEOUT,
                DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTPUT_DESC, IDXGIAdapter1, IDXGIFactory1,
                IDXGIOutput1, IDXGIOutputDuplication,
            },
        },
    },
    core::{Interface, Result},
};

use super::colour;

/// The largest picture, on its long and its short side. Larger screens are
/// shrunk to it: more would cost speed on every connection.
const LONG: u32 = 1920;
const SHORT: u32 = 1200;

/// A monitor that is part of the desktop.
struct Monitor {
    adapter: IDXGIAdapter1,
    output: IDXGIOutput1,
    desc: DXGI_OUTPUT_DESC,
}

/// All monitors, the main one first, then from left to right.
fn monitors() -> Result<Vec<Monitor>> {
    let mut all = Vec::new();
    // SAFETY: plain COM calls on interfaces this function holds.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else {
                break;
            };
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else {
                    break;
                };
                let desc = output.GetDesc()?;
                if desc.AttachedToDesktop.as_bool() {
                    all.push(Monitor {
                        adapter: adapter.clone(),
                        output: output.cast()?,
                        desc,
                    });
                }
            }
        }
    }
    all.sort_by_key(|monitor| {
        let at = monitor.desc.DesktopCoordinates;
        ((at.left, at.top) != (0, 0), at.left, at.top)
    });
    Ok(all)
}

/// The size of the pictures for a screen of this size: even, as video needs.
pub(super) fn fit(width: u32, height: u32) -> (u32, u32) {
    let (long, short) = (width.max(height).max(2), width.min(height).max(2));
    // The one that has to shrink more decides.
    let (up, down) = if long * SHORT > short * LONG {
        (LONG.min(long), long)
    } else {
        (SHORT.min(short), short)
    };
    let scaled = |side: u32| (side * up / down).max(2) & !1;
    (scaled(width), scaled(height))
}

/// What happened on the screen.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Change {
    /// The picture is another one.
    pub picture: bool,
    /// The pointer: across, down (0 to 65535), visible here.
    pub pointer: Option<(u16, u16, bool)>,
}

/// One monitor being captured.
pub(super) struct Screen {
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    /// The latest picture.
    latest: ID3D11Texture2D,
    /// Turns `latest` into NV12 on the graphics card; without it the
    /// processor does.
    card: Option<Card>,
    /// What the processor can read.
    readable: ID3D11Texture2D,
    /// Size of the pictures.
    pub width: u32,
    pub height: u32,
    /// Where the monitor is on the desktop.
    pub place: RECT,
    /// Monitors there are, and which one this is.
    pub count: u8,
    pub shown: u8,
}

struct Card {
    context: ID3D11VideoContext,
    processor: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    output: ID3D11VideoProcessorOutputView,
    nv12: ID3D11Texture2D,
}

fn texture(device: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut texture = None;
    // SAFETY: `desc` and `texture` outlive the call.
    unsafe { device.CreateTexture2D(desc, None, Some(&raw mut texture))? };
    texture.ok_or_else(|| DXGI_ERROR_NOT_FOUND.into())
}

fn readable(device: &ID3D11Device, like: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    texture(
        device,
        &D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0.cast_unsigned(),
            MiscFlags: 0,
            ..*like
        },
    )
}

impl Screen {
    /// Starts capturing monitor `wanted`, or the main one if there is no
    /// such monitor.
    pub(super) fn open(wanted: u8) -> Result<Self> {
        let monitors = monitors()?;
        let count = u8::try_from(monitors.len()).unwrap_or(u8::MAX);
        let shown = if wanted < count { wanted } else { 0 };
        let monitor = monitors
            .into_iter()
            .nth(shown.into())
            .ok_or(DXGI_ERROR_NOT_FOUND)?;
        let place = monitor.desc.DesktopCoordinates;
        let (mut device, mut context) = (None, None);
        // SAFETY: both receive interfaces, and outlive the call. The device
        // is made on the card the monitor hangs on, as duplication needs.
        unsafe {
            D3D11CreateDevice(
                &monitor.adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )?;
        }
        let device: ID3D11Device = device.ok_or(DXGI_ERROR_NOT_FOUND)?;
        let context: ID3D11DeviceContext = context.ok_or(DXGI_ERROR_NOT_FOUND)?;
        // SAFETY: a COM call on interfaces held here.
        let (duplication, desc) = unsafe {
            let duplication = monitor.output.DuplicateOutput(&device)?;
            let desc = duplication.GetDesc();
            (duplication, desc)
        };
        let raw = D3D11_TEXTURE2D_DESC {
            Width: desc.ModeDesc.Width,
            Height: desc.ModeDesc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: desc.ModeDesc.Format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0).cast_unsigned(),
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        // Duplication always gives the picture as the monitor has it, also
        // when Windows shows it turned.
        let upright = matches!(
            desc.Rotation,
            DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270
        );
        let latest = texture(&device, &raw)?;
        let turned = desc.Rotation.0.clamp(1, 4) - 1;
        let (width, height) = if upright {
            fit(raw.Height, raw.Width)
        } else {
            fit(raw.Width, raw.Height)
        };
        let card = Card::new(&device, &context, &latest, &raw, turned, (width, height)).ok();
        let (readable, width, height) = if let Some(card) = &card {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: `desc` outlives the call.
            unsafe { card.nv12.GetDesc(&raw mut desc) };
            (readable(&device, &desc)?, width, height)
        } else {
            (readable(&device, &raw)?, raw.Width & !1, raw.Height & !1)
        };
        Ok(Self {
            context,
            duplication,
            latest,
            card,
            readable,
            width,
            height,
            place,
            count,
            shown,
        })
    }

    /// Waits up to `wait_ms` for something to change. An error means that
    /// this monitor or desktop is not the one in use any more: open again.
    pub(super) fn next(&mut self, wait_ms: u32) -> Result<Change> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: both outlive the call. The picture is copied before it is
        // given back, and not touched after.
        unsafe {
            match self
                .duplication
                .AcquireNextFrame(wait_ms, &raw mut info, &raw mut resource)
            {
                Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(Change::default()),
                result => result?,
            }
            let picture = info.LastPresentTime != 0;
            if picture && let Some(resource) = resource {
                let frame: ID3D11Texture2D = resource.cast()?;
                self.context.CopyResource(&self.latest, &frame);
            }
            self.duplication.ReleaseFrame()?;
            Ok(Change {
                picture,
                pointer: (info.LastMouseUpdateTime != 0).then(|| {
                    let at = info.PointerPosition.Position;
                    (
                        part(at.x, self.place.right - self.place.left),
                        part(at.y, self.place.bottom - self.place.top),
                        info.PointerPosition.Visible.as_bool(),
                    )
                }),
            })
        }
    }

    /// The latest picture as NV12, into `nv12`.
    pub(super) fn read(&self, nv12: &mut Vec<u8>) -> Result<()> {
        let source = match &self.card {
            Some(card) => {
                card.convert()?;
                &card.nv12
            }
            None => &self.latest,
        };
        let (width, height) = (self.width as usize, self.height as usize);
        nv12.resize(width * height * 3 / 2, 0);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: while it is mapped, `pData` points to all rows of the
        // texture, `RowPitch` bytes each: with NV12 the rows of light and
        // then half as many of colour, else four bytes a pixel. The slice
        // ends before it is unmapped.
        unsafe {
            self.context.CopyResource(&self.readable, source);
            self.context
                .Map(&self.readable, 0, D3D11_MAP_READ, 0, Some(&raw mut map))?;
            let pitch = map.RowPitch as usize;
            let rows = if self.card.is_some() {
                height * 3 / 2
            } else {
                height
            };
            let data = std::slice::from_raw_parts(map.pData.cast::<u8>(), pitch * rows);
            if self.card.is_some() {
                for (from, to) in data.chunks_exact(pitch).zip(nv12.chunks_exact_mut(width)) {
                    to.copy_from_slice(&from[..width]);
                }
            } else {
                colour::to_nv12(data, pitch, width, nv12);
            }
            self.context.Unmap(&self.readable, 0);
        }
        Ok(())
    }
}

/// `at` of `length` pixels, as a number from 0 to 65535.
fn part(at: i32, length: i32) -> u16 {
    let part = i64::from(at.max(0)) * 65535 / i64::from(length.max(2) - 1);
    u16::try_from(part).unwrap_or(u16::MAX)
}

impl Card {
    fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        latest: &ID3D11Texture2D,
        raw: &D3D11_TEXTURE2D_DESC,
        turned: i32,
        (width, height): (u32, u32),
    ) -> Result<Self> {
        let video: ID3D11VideoDevice = device.cast()?;
        let context: ID3D11VideoContext = context.cast()?;
        let rate = DXGI_RATIONAL {
            Numerator: 30,
            Denominator: 1,
        };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: raw.Width,
            InputHeight: raw.Height,
            OutputFrameRate: rate,
            OutputWidth: width,
            OutputHeight: height,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let nv12 = texture(
            device,
            &D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_NV12,
                BindFlags: D3D11_BIND_RENDER_TARGET.0.cast_unsigned(),
                ..*raw
            },
        )?;
        let (mut input, mut output) = (None, None);
        // SAFETY: descriptions and results outlive the calls; everything
        // else is COM on interfaces held here. The colour space is a bit
        // field: BT.709 (bit 2) with video's range (bit 4); the input's 0 is
        // full-range RGB.
        let processor = unsafe {
            let kinds = video.CreateVideoProcessorEnumerator(&raw const content)?;
            let processor = video.CreateVideoProcessor(&kinds, 0)?;
            video.CreateVideoProcessorInputView(
                latest,
                &kinds,
                &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                },
                Some(&raw mut input),
            )?;
            video.CreateVideoProcessorOutputView(
                &nv12,
                &kinds,
                &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                },
                Some(&raw mut output),
            )?;
            let rgb = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            let bt709 = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0x14 };
            context.VideoProcessorSetStreamColorSpace(&processor, 0, &raw const rgb);
            context.VideoProcessorSetOutputColorSpace(&processor, &raw const bt709);
            // No "improvements" by the driver.
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            if turned != 0 {
                context.VideoProcessorSetStreamRotation(
                    &processor,
                    0,
                    true,
                    D3D11_VIDEO_PROCESSOR_ROTATION(turned),
                );
            }
            processor
        };
        Ok(Self {
            context,
            processor,
            input: input.ok_or(DXGI_ERROR_NOT_FOUND)?,
            output: output.ok_or(DXGI_ERROR_NOT_FOUND)?,
            nv12,
        })
    }

    fn convert(&self) -> Result<()> {
        let mut stream = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(self.input.clone())),
            ..Default::default()
        }];
        // SAFETY: `stream` outlives the call; its one reference is dropped
        // after it, once.
        unsafe {
            let done = self
                .context
                .VideoProcessorBlt(&self.processor, &self.output, 0, &stream);
            ManuallyDrop::drop(&mut stream[0].pInputSurface);
            done
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_fit_and_keep_their_shape() {
        for (screen, picture) in [
            ((1920, 1080), (1920, 1080)),
            ((1920, 1200), (1920, 1200)),
            ((1366, 768), (1366, 768)),
            ((3840, 2160), (1920, 1080)),
            ((2560, 1600), (1920, 1200)),
            ((3440, 1440), (1920, 802)),
            ((1080, 1920), (1080, 1920)),
            ((2160, 3840), (1080, 1920)),
            ((1280, 1024), (1280, 1024)),
            ((1365, 767), (1364, 766)),
        ] {
            assert_eq!(fit(screen.0, screen.1), picture, "{screen:?}");
        }
    }

    #[test]
    fn the_pointer_is_a_part_of_the_screen() {
        assert_eq!(part(0, 1920), 0);
        assert_eq!(part(1919, 1920), 65535);
        assert_eq!(part(-5, 1920), 0);
        assert_eq!(part(9999, 1920), 65535);
    }
}
