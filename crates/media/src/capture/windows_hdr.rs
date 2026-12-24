//! A desktop in HDR, brought back to the eight bits everything after the
//! capture works in (ADR 0205).
//!
//! `DuplicateOutput` gives eight bits on such a desktop too, but takes 80 nits
//! for white whatever the brightness slider says. Ordinary white is at 80 only
//! with the slider at its lowest, so everything brighter than that — half the
//! greys of an ordinary window — comes out as white. `DuplicateOutput1` gives
//! the desktop as it is composed, in linear light where 1.0 is 80 nits, and
//! [`ToSdr`] divides it by the white the display really has.

use std::time::{Duration, Instant};

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_SDR_WHITE_LEVEL, DisplayConfigGetDeviceInfo,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BUFFER_DESC, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Buffer, ID3D11Device,
    ID3D11DeviceContext, ID3D11PixelShader, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIOutput, IDXGIOutput5, IDXGIOutput6, IDXGIOutputDuplication,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::core::{Interface as _, s};

use super::windows::dxgi::{SCALE_SHADER, compile, draw_over};
use super::windows_virtual::active_target;
use crate::error::{MediaError, Result};

/// How often the brightness slider is looked at while a session runs.
const WHITE_EVERY: Duration = Duration::from_secs(1);

/// The brightness 1.0 stands for in the composed desktop, in nits.
const UNIT_NITS: f32 = 80.0;

/// Ordinary colours come out exactly as they were drawn. What is brighter than
/// ordinary white is brought down to it as a whole, so a bright red stays red
/// instead of losing itself in white; how much brighter it was is lost.
const SDR_SHADER: &str = r"
Texture2D<float4> desktop : register(t0);
cbuffer Level : register(b0) { float scale; float3 unused; };

float4 ordinary(float4 position : SV_Position) : SV_Target {
    float3 light = max(desktop.Load(int3(position.xy, 0)).rgb * scale, 0.0);
    light /= max(1.0, max(light.r, max(light.g, light.b)));
    float3 low = light * 12.92;
    float3 high = 1.055 * pow(light, 1.0 / 2.4) - 0.055;
    return float4(light <= 0.0031308 ? low : high, 1.0);
}
";

/// Duplicates `output` as it is composed, if it is in HDR and this device can
/// bring that back to SDR. `None` leaves the monitor to `DuplicateOutput`.
pub(super) fn duplicate(
    output: &IDXGIOutput,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
) -> Option<(IDXGIOutputDuplication, ToSdr)> {
    // SAFETY: GetDesc1 returns the output's description by value.
    let desc = unsafe { output.cast::<IDXGIOutput6>().ok()?.GetDesc1() }.ok()?;
    if desc.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
        return None;
    }
    let opened = ToSdr::new(device, context, White::of(&desc.DeviceName)).and_then(|to_sdr| {
        let output = output
            .cast::<IDXGIOutput5>()
            .map_err(|e| refused("IDXGIOutput5", &e))?;
        // SAFETY: the call borrows the device and the formats and returns an
        // owned duplication. It is refused to a thread that is not aware of
        // the monitor's DPI, which is a setting of the thread and put back.
        let duplication = unsafe {
            let was = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let duplication = output.DuplicateOutput1(
                device,
                0,
                &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM],
            );
            SetThreadDpiAwarenessContext(was);
            duplication
        }
        .map_err(|e| refused("DuplicateOutput1", &e))?;
        Ok((duplication, to_sdr))
    });
    match opened {
        Ok(opened) => {
            tracing::info!(
                white_nits = opened.1.white.nits,
                "this display is in HDR; its picture is brought back to SDR"
            );
            Some(opened)
        }
        Err(error) => {
            tracing::info!(%error, "this display is in HDR and will look too bright");
            None
        }
    }
}

fn refused(what: &str, error: &windows::core::Error) -> MediaError {
    MediaError::CaptureUnavailable(format!("{what} failed: {error}"))
}

/// The brightness of ordinary white on one display.
struct White {
    /// What the display configuration knows the display by, or `None` when it
    /// does not know it: white is then what Windows starts out with.
    header: Option<DISPLAYCONFIG_DEVICE_INFO_HEADER>,
    nits: f32,
    read: Instant,
}

impl White {
    fn of(device_name: &[u16; 32]) -> Self {
        let header =
            active_target(device_name).map(|(adapter, id)| DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size: u32::try_from(size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>()).unwrap_or(0),
                adapterId: adapter,
                id,
            });
        let mut white = Self {
            header,
            nits: 240.0,
            read: Instant::now(),
        };
        white.look();
        white
    }

    /// Reads the slider, and keeps what it said last when it says nothing.
    #[allow(
        clippy::cast_precision_loss,
        reason = "a few thousand at most, far inside f32's exact integers"
    )]
    fn look(&mut self) {
        self.read = Instant::now();
        let Some(header) = self.header else { return };
        let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL {
            header,
            ..Default::default()
        };
        // SAFETY: the header is the first field of a packet of the type and
        // size it names.
        let read = unsafe { DisplayConfigGetDeviceInfo(&raw mut level.header) };
        if read == 0 && level.SDRWhiteLevel > 0 {
            // In thousandths of 80 nits.
            self.nits = level.SDRWhiteLevel as f32 / 1000.0 * UNIT_NITS;
        }
    }
}

/// Turns the composed desktop into the BGRA8 picture an SDR one would give.
pub(super) struct ToSdr {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    level: ID3D11Buffer,
    white: White,
    /// The picture, written again for every frame: whoever wants to keep it
    /// copies it before the next one.
    output: Option<(ID3D11Texture2D, u32, u32)>,
}

impl ToSdr {
    fn new(device: &ID3D11Device, context: &ID3D11DeviceContext, white: White) -> Result<Self> {
        let vertex_code = compile(SCALE_SHADER, s!("cover"), s!("vs_4_0"))?;
        let pixel_code = compile(SDR_SHADER, s!("ordinary"), s!("ps_4_0"))?;
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0.cast_unsigned(),
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let (mut vertex, mut pixel, mut level) = (None, None, None);
        // SAFETY: the bytecode and the descriptor are locals the calls only
        // read; every out-parameter receives an owned interface pointer.
        unsafe {
            device
                .CreateVertexShader(&vertex_code, None, Some(&raw mut vertex))
                .and_then(|()| device.CreatePixelShader(&pixel_code, None, Some(&raw mut pixel)))
                .and_then(|()| device.CreateBuffer(&raw const desc, None, Some(&raw mut level)))
        }
        .map_err(|e| refused("building the HDR pass", &e))?;
        let (Some(vertex), Some(pixel), Some(level)) = (vertex, pixel, level) else {
            return Err(MediaError::CaptureUnavailable(
                "Direct3D reported success with no HDR pass".to_owned(),
            ));
        };
        let this = Self {
            device: device.clone(),
            context: context.clone(),
            vertex,
            pixel,
            level,
            white,
            output: None,
        };
        this.set_level();
        Ok(this)
    }

    /// Tells the shader the white there is now.
    fn set_level(&self) {
        let level = [UNIT_NITS / self.white.nits, 0.0, 0.0, 0.0];
        // SAFETY: with no box the whole buffer is written, which is the 16
        // bytes `level` holds.
        unsafe {
            self.context
                .UpdateSubresource(&self.level, 0, None, level.as_ptr().cast(), 0, 0);
        }
    }

    /// The SDR picture of `desktop`, which is `width`x`height`. Good until the
    /// next call.
    ///
    /// # Errors
    /// [`MediaError::CaptureInterrupted`] when the device will not draw it.
    pub(super) fn picture(
        &mut self,
        desktop: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) -> Result<ID3D11Texture2D> {
        if self.white.read.elapsed() >= WHITE_EVERY {
            let was = self.white.nits;
            self.white.look();
            if self.white.nits.to_bits() != was.to_bits() {
                self.set_level();
            }
        }
        let output = match &self.output {
            Some((output, w, h)) if (*w, *h) == (width, height) => output.clone(),
            _ => {
                let output = target(&self.device, width, height)?;
                self.output = Some((output.clone(), width, height));
                output
            }
        };
        draw_over(
            &self.device,
            &self.context,
            (&self.vertex, &self.pixel),
            &self.level,
            desktop,
            (&output, width, height),
        )
        .map_err(|e| MediaError::CaptureInterrupted(e.to_string()))?;
        Ok(output)
    }
}

fn target(device: &ID3D11Device, width: u32, height: u32) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0).cast_unsigned(),
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture = None;
    // SAFETY: `desc` is a local the call only reads; the out-parameter
    // receives an owned interface pointer.
    unsafe { device.CreateTexture2D(&raw const desc, None, Some(&raw mut texture)) }
        .map_err(|e| refused("allocating the SDR picture", &e))?;
    texture.ok_or_else(|| {
        MediaError::CaptureUnavailable("Direct3D reported success with no texture".to_owned())
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11CreateDevice,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32B32A32_FLOAT;

    use super::*;
    use crate::capture::windows::dxgi::read_picture;

    /// What the pass makes of one row of composed colours, as RGB, with
    /// ordinary white at `nits`. `None` without a Direct3D 11 device.
    fn seen(nits: f32, desktop: &[[f32; 3]]) -> Option<Vec<[u8; 3]>> {
        let (mut device, mut context) = (None, None);
        // SAFETY: the default hardware device, into two locals.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )
        }
        .ok()?;
        let (device, context) = (device?, context?);
        let width = u32::try_from(desktop.len()).expect("a row");
        let texels: Vec<[f32; 4]> = desktop.iter().map(|&[r, g, b]| [r, g, b, 1.0]).collect();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0.cast_unsigned(),
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: texels.as_ptr().cast(),
            SysMemPitch: width * 16,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        // SAFETY: `data` addresses the one row the descriptor names.
        unsafe {
            device.CreateTexture2D(
                &raw const desc,
                Some(&raw const data),
                Some(&raw mut texture),
            )
        }
        .expect("a texture of floats");
        let white = White {
            header: None,
            nits,
            read: Instant::now(),
        };
        let mut pass = ToSdr::new(&device, &context, white).expect("the pass builds");
        let picture = pass
            .picture(&texture.expect("a texture"), width, 1)
            .expect("the pass draws");
        let bytes = read_picture(&device, &context, &picture, width, 1).expect("read back");
        Some(bytes.chunks_exact(4).map(|p| [p[2], p[1], p[0]]).collect())
    }

    /// Linear light of an sRGB byte.
    fn linear(byte: u8) -> f32 {
        let v = f32::from(byte) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    /// What `DuplicateOutput` gets wrong: with white at 200 nits it gives 194
    /// for a grey of 128 and white for one of 188.
    #[test]
    fn ordinary_colours_come_out_as_they_were_drawn() {
        for nits in [80.0, 200.0, 480.0] {
            let greys: Vec<_> = (0..=255)
                .map(|byte| [linear(byte) * nits / UNIT_NITS; 3])
                .collect();
            let Some(seen) = seen(nits, &greys) else {
                eprintln!("skipping: no Direct3D 11 hardware device on this machine");
                return;
            };
            for (byte, seen) in (0..=255u8).zip(seen) {
                assert_eq!(seen, [byte; 3], "white at {nits} nits");
            }
        }
    }

    #[test]
    fn what_is_brighter_than_white_keeps_its_colour() {
        // 1000 nits of white, a red four times as bright as white can be, and
        // a colour outside the SDR gamut.
        let Some(seen) = seen(200.0, &[[12.5; 3], [10.0, 1.0, 1.0], [2.5, -0.4, 0.0]]) else {
            eprintln!("skipping: no Direct3D 11 hardware device on this machine");
            return;
        };
        assert_eq!(seen[0], [255; 3]);
        // A tenth of the light in the other two, as in the original.
        assert_eq!(seen[1], [255, 89, 89]);
        assert_eq!(seen[2], [255, 0, 0]);
    }
}
