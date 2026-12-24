//! The composed desktop, read back through either duplication call.

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIFactory1,
    IDXGIOutput1, IDXGIOutput5, IDXGIOutput6, IDXGIOutputDuplication, IDXGIResource,
};
use windows::core::Interface;

use crate::Res;

#[derive(Clone, Copy, Debug)]
pub enum Way {
    /// `DuplicateOutput`, what the product calls.
    Old,
    /// `DuplicateOutput1`, asking for FP16 first.
    New,
}

/// One averaged spot of the desktop.
#[derive(Clone, Copy, Debug)]
pub enum Spot {
    Sdr([f32; 3]),
    ScRgb([f32; 3]),
}

impl Spot {
    pub fn describe(self) -> String {
        match self {
            Self::Sdr([r, g, b]) => format!("bgra8 r={r:.0} g={g:.0} b={b:.0}"),
            Self::ScRgb([r, g, b]) => format!(
                "scRGB r={r:.3} g={g:.3} b={b:.3} = {:.0} nits",
                self.level().max(r.max(g).max(b)) * 80.0
            ),
        }
    }

    pub const fn rgb(self) -> [f32; 3] {
        match self {
            Self::Sdr(rgb) | Self::ScRgb(rgb) => rgb,
        }
    }

    /// The green value, which is as good as any for a grey field.
    pub const fn level(self) -> f32 {
        match self {
            Self::Sdr([_, g, _]) | Self::ScRgb([_, g, _]) => g,
        }
    }
}

pub struct Grab {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    peak: f32,
}

impl Grab {
    pub fn open(way: Way) -> Res<Self> {
        // SAFETY: every pointer is a local or an interface owned here, and
        // lives past the call it is lent to.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut found = None;
            for i in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(i) else {
                    break;
                };
                if let Ok(output) = adapter.EnumOutputs(0) {
                    found = Some((adapter, output));
                    break;
                }
            }
            let (adapter, output) = found.ok_or("no display")?;
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )?;
            let device = device.ok_or("no device")?;
            let duplication = match way {
                Way::Old => output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?,
                Way::New => output.cast::<IDXGIOutput5>()?.DuplicateOutput1(
                    &device,
                    0,
                    &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM],
                )?,
            };
            let peak = output.cast::<IDXGIOutput6>()?.GetDesc1()?.MaxLuminance;
            Ok(Self {
                device,
                context: context.ok_or("no context")?,
                duplication,
                peak,
            })
        }
    }

    pub fn describe(&self) -> String {
        // SAFETY: returns a value.
        let mode = unsafe { self.duplication.GetDesc() }.ModeDesc;
        format!(
            "{}x{} {}, the display peaks at {:.0} nits",
            mode.Width,
            mode.Height,
            name(mode.Format),
            self.peak
        )
    }

    /// The next frame with a picture in it, or `None` after `ms` without one.
    /// Gives the time Windows presented it, in performance counts.
    pub fn next(&mut self, ms: u32, points: &[(i32, i32)]) -> Res<Option<(i64, Vec<Spot>)>> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        // SAFETY: both out-parameters are locals; the frame is released below
        // whatever reading it came to.
        unsafe {
            match self
                .duplication
                .AcquireNextFrame(ms, &raw mut info, &raw mut resource)
            {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                other => other?,
            }
            let read = resource
                .ok_or_else(|| "no resource".into())
                .and_then(|r| self.spots(&r.cast::<ID3D11Texture2D>()?, points));
            self.duplication.ReleaseFrame()?;
            Ok(Some((info.LastPresentTime, read?)))
        }
    }

    pub fn read(&mut self, points: &[(i32, i32)]) -> Res<Vec<Spot>> {
        // The first frame can be the empty one from before the first update.
        let mut last = None;
        for _ in 0..6 {
            if let Some((_, spots)) = self.next(150, points)? {
                last = Some(spots);
            }
        }
        last.ok_or_else(|| "no frame came".into())
    }

    fn spots(&self, texture: &ID3D11Texture2D, points: &[(i32, i32)]) -> Res<Vec<Spot>> {
        const SIDE: usize = 8;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `desc` is a local; the staging texture is mapped for reading
        // and every read below stays inside its `Height` rows of `RowPitch`.
        unsafe {
            texture.GetDesc(&raw mut desc);
            let (w, h, format) = (desc.Width as usize, desc.Height as usize, desc.Format);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = u32::try_from(D3D11_CPU_ACCESS_READ.0)?;
            desc.MiscFlags = 0;
            let mut staging = None;
            self.device
                .CreateTexture2D(&raw const desc, None, Some(&raw mut staging))?;
            let staging = staging.ok_or("no staging texture")?;
            self.context.CopyResource(&staging, texture);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&raw mut map))?;
            let row = map.RowPitch as usize;
            let bytes = std::slice::from_raw_parts(map.pData.cast::<u8>(), row * h);
            let spots = points
                .iter()
                .map(|&(x, y)| {
                    let (x, y) = (usize::try_from(x)?, usize::try_from(y)?);
                    if x + SIDE > w || y + SIDE > h {
                        return Err("a point outside the display".into());
                    }
                    let mut sum = [0f32; 3];
                    for (dx, dy) in (0..SIDE).flat_map(|a| (0..SIDE).map(move |b| (a, b))) {
                        let one = if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                            let at = (y + dy) * row + (x + dx) * 8;
                            [0, 2, 4].map(|c| {
                                half(u16::from_le_bytes([bytes[at + c], bytes[at + c + 1]]))
                            })
                        } else {
                            let at = (y + dy) * row + (x + dx) * 4;
                            [2, 1, 0].map(|c| f32::from(bytes[at + c]))
                        };
                        for (s, v) in sum.iter_mut().zip(one) {
                            *s += v / 64.0;
                        }
                    }
                    Ok(if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                        Spot::ScRgb(sum)
                    } else {
                        Spot::Sdr(sum)
                    })
                })
                .collect();
            self.context.Unmap(&staging, 0);
            spots
        }
    }
}

fn name(format: DXGI_FORMAT) -> String {
    match format {
        DXGI_FORMAT_R16G16B16A16_FLOAT => "FP16".into(),
        DXGI_FORMAT_B8G8R8A8_UNORM => "BGRA8".into(),
        other => format!("DXGI format {}", other.0),
    }
}

fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 == 0 { 1.0 } else { -1.0 };
    let exponent = i32::from((bits >> 10) & 0x1f);
    let fraction = f32::from(bits & 0x3ff);
    sign * match exponent {
        0 => fraction * 2f32.powi(-24),
        31 => f32::INFINITY,
        e => (1.0 + fraction / 1024.0) * 2f32.powi(e - 15),
    }
}
