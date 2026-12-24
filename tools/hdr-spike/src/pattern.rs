//! Two windows to capture: fields of known brightness in scRGB, and ordinary
//! ones of white and grey as any program draws them.

use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11DeviceContext1,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory2, IDXGISwapChain3,
};
use windows::Win32::Graphics::Gdi::CreateSolidBrush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassW, SW_SHOWNOACTIVATE, ShowWindow, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOPMOST,
    WS_POPUP,
};
use windows::core::{Interface, PCWSTR, w};

use crate::Res;

/// Each field is a square of this many pixels, in a row.
const SIDE: i32 = 200;
const NITS: [u16; 6] = [80, 100, 200, 400, 600, 1000];
const GREYS: [u8; 3] = [255, 188, 128];

extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: the arguments are the ones Windows called this with.
    unsafe { DefWindowProcW(window, message, w, l) }
}

fn window(class: PCWSTR, grey: Option<u8>, x: i32, y: i32, width: i32) -> Res<HWND> {
    // SAFETY: the class name is a static string and the class is registered
    // before the window that uses it; the brush lives as long as the process.
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let g = u32::from(grey.unwrap_or(0));
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class,
            hbrBackground: CreateSolidBrush(COLORREF(g << 16 | g << 8 | g)),
            ..Default::default()
        });
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class,
            w!("hdr-spike"),
            WS_POPUP,
            x,
            y,
            width,
            SIDE,
            None,
            None,
            Some(instance),
            None,
        )?;
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        Ok(window)
    }
}

/// Shows them for as long as the process lives. Names every field and the
/// middle of it on the desktop.
pub fn show() -> Res<Vec<(String, (i32, i32))>> {
    let (ready, shown) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Err(e) = draw(&ready) {
            let _ = ready.send(Err(e.to_string()));
        }
    });
    shown.recv()?.map_err(Into::into)
}

type Shown = Result<Vec<(String, (i32, i32))>, String>;

fn draw(ready: &std::sync::mpsc::Sender<Shown>) -> Res<()> {
    let (left, top, half) = (300, 300, SIDE / 2);
    let mut fields = Vec::new();
    let count = i32::try_from(NITS.len())?;
    let bright = window(w!("hdr-spike-bright"), None, left, top, SIDE * count)?;
    for (i, nits) in (0..).zip(NITS) {
        fields.push((format!("{nits} nits"), (left + i * SIDE + half, top + half)));
    }
    let classes = [w!("hdr-spike-a"), w!("hdr-spike-b"), w!("hdr-spike-c")];
    for ((i, grey), class) in (0..).zip(GREYS).zip(classes) {
        window(class, Some(grey), left + i * SIDE, top + SIDE, SIDE)?;
        fields.push((
            format!("ordinary {grey}"),
            (left + i * SIDE + half, top + SIDE + half),
        ));
    }

    // SAFETY: every pointer is a local or an interface owned here, and the
    // rectangles stay inside the swap chain's size.
    unsafe {
        let (mut device, mut context) = (None, None);
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&raw mut device),
            None,
            Some(&raw mut context),
        )?;
        let device = device.ok_or("no device")?;
        let context: ID3D11DeviceContext1 = context.ok_or("no context")?.cast()?;
        let factory: IDXGIFactory2 = CreateDXGIFactory1()?;
        let chain: IDXGISwapChain3 = factory
            .CreateSwapChainForHwnd(
                &device,
                bright,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: u32::try_from(SIDE * count)?,
                    Height: u32::try_from(SIDE)?,
                    Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    ..Default::default()
                },
                None,
                None,
            )?
            .cast()?;
        chain.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)?;
        let mut told = false;
        loop {
            let back: ID3D11Texture2D = chain.GetBuffer(0)?;
            let mut view = None;
            device.CreateRenderTargetView(&back, None, Some(&raw mut view))?;
            let view = view.ok_or("no view")?;
            for (i, nits) in (0..).zip(NITS) {
                let v = f32::from(nits) / 80.0;
                let area = RECT {
                    left: i * SIDE,
                    top: 0,
                    right: (i + 1) * SIDE,
                    bottom: SIDE,
                };
                context.ClearView(&view, &[v, v, v, 1.0], Some(&[area]));
            }
            chain.Present(1, DXGI_PRESENT(0)).ok()?;
            if !told {
                let _ = ready.send(Ok(std::mem::take(&mut fields)));
                told = true;
            }
            let mut message = MSG::default();
            while PeekMessageW(&raw mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&raw const message);
            }
        }
    }
}
