//! Takes the virtual display's driver off this computer when Lumepeer is
//! uninstalled (ADR 0198).
//!
//! The host installs it by itself the first time somebody asks for a virtual
//! display (`crates/media/src/capture/windows_virtual.rs`), so most computers
//! have none and this does nothing there.

#![allow(
    unsafe_code,
    reason = "the driver store has no safe bindings; same justification \
              standard as install.rs"
)]

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DiUninstallDevice, HDEVINFO, SP_DEVINFO_DATA, SetupDiCreateDeviceInfoList,
    SetupDiDestroyDeviceInfoList, SetupDiGetDevicePropertyW, SetupDiOpenDeviceInfoW,
    SetupUninstallOEMInfW,
};
use windows::Win32::Devices::Properties::{DEVPKEY_Device_DriverInfPath, DEVPROPTYPE};
use windows::Win32::Foundation::{ERROR_INF_IN_USE_BY_DEVICES, HWND};
use windows::core::{Error, HRESULT, PCWSTR, w};

/// The device the host makes. `windows_virtual.rs` gives it this name.
const DEVICE: PCWSTR = w!(r"SWD\LUMEPEER\VIRTUALDISPLAY");

/// Removes what is left of the device, and the driver package unless another
/// program's device runs on it: the driver is not ours alone.
///
/// # Errors
/// A description of what Windows refused.
pub(crate) fn remove() -> Result<(), String> {
    // SAFETY: no class and no window; the list is destroyed below.
    let list = unsafe { SetupDiCreateDeviceInfoList(None, None) }
        .map_err(|error| format!("cannot look at the devices: {error}"))?;
    let removed = remove_from(list);
    // SAFETY: destroying a list this function made, once.
    let _ = unsafe { SetupDiDestroyDeviceInfoList(list) };
    removed
}

fn remove_from(list: HDEVINFO) -> Result<(), String> {
    let mut device = SP_DEVINFO_DATA {
        cbSize: u32::try_from(std::mem::size_of::<SP_DEVINFO_DATA>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: `device` is initialised with its size and owned by this frame.
    let opened = unsafe { SetupDiOpenDeviceInfoW(list, DEVICE, None, 0, Some(&raw mut device)) };
    if opened.is_err() {
        // There never was a virtual display here.
        return Ok(());
    }
    let package = driver_package(list, &device);
    // SAFETY: `device` is an element of the live list.
    unsafe { DiUninstallDevice(HWND::default(), list, &raw const device, 0, None) }
        .map_err(|error| format!("cannot remove the virtual display: {error}"))?;
    let Some(package) = package else {
        return Ok(());
    };
    // Without `SUOI_FORCEDELETE`, which is what spares a package in use.
    // SAFETY: `package` is a null-terminated wide string that outlives the
    // call.
    if unsafe { SetupUninstallOEMInfW(PCWSTR(package.as_ptr()), 0, None) }.as_bool() {
        return Ok(());
    }
    let error = Error::from_thread();
    if error.code() == HRESULT::from_win32(ERROR_INF_IN_USE_BY_DEVICES.0) {
        return Ok(());
    }
    Err(format!(
        "cannot remove the virtual display's driver: {error}"
    ))
}

/// The name Windows gave the driver's INF when it took it in (`oem12.inf`),
/// null-terminated.
fn driver_package(list: HDEVINFO, device: &SP_DEVINFO_DATA) -> Option<Vec<u16>> {
    let mut kind = DEVPROPTYPE::default();
    let mut bytes = [0_u8; 520];
    // SAFETY: `device` is an element of the live list; the buffer and the type
    // are owned by this frame.
    unsafe {
        SetupDiGetDevicePropertyW(
            list,
            device,
            &DEVPKEY_Device_DriverInfPath,
            &raw mut kind,
            Some(&mut bytes),
            None,
            0,
        )
    }
    .ok()?;
    let name: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    (!name.is_empty()).then(|| name.into_iter().chain(Some(0)).collect())
}
