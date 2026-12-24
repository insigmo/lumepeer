//! Whether the first display is in HDR, and the switch for it.

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE, DISPLAYCONFIG_DEVICE_INFO_TYPE,
    DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE,
    DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};

use crate::Res;

fn header<T>(kind: DISPLAYCONFIG_DEVICE_INFO_TYPE) -> Res<DISPLAYCONFIG_DEVICE_INFO_HEADER> {
    let (mut paths, mut modes) = (0, 0);
    // SAFETY: the counts and the arrays are locals that outlive both calls,
    // and the arrays are as long as the counts say.
    let first = unsafe {
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &raw mut paths, &raw mut modes).ok()?;
        let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &raw mut paths,
            path.as_mut_ptr(),
            &raw mut modes,
            mode.as_mut_ptr(),
            None,
        )
        .ok()?;
        *path.first().ok_or("no active display")?
    };
    Ok(DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: u32::try_from(size_of::<T>())?,
        adapterId: first.targetInfo.adapterId,
        id: first.targetInfo.id,
    })
}

fn checked(code: i32) -> Res<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(format!("DisplayConfig error {code}").into())
    }
}

/// The brightness of SDR white on this display, in nits.
pub fn sdr_white() -> Res<f32> {
    let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
        header: header::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(
            DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
        )?,
        ..Default::default()
    };
    // SAFETY: the header names the size of the structure it opens.
    checked(unsafe { DisplayConfigGetDeviceInfo(&raw mut white.header) })?;
    #[allow(clippy::cast_precision_loss)]
    Ok(white.SDRWhiteLevel as f32 / 1000.0 * 80.0)
}

pub fn print_state() -> Res<()> {
    let mut info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
        header: header::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
        )?,
        ..Default::default()
    };
    // SAFETY: as in `sdr_white`; every bit pattern of the union is a `u32`.
    let bits = unsafe {
        checked(DisplayConfigGetDeviceInfo(&raw mut info.header))?;
        info.Anonymous.value
    };
    println!(
        "hdr supported={} on={} bits={} sdr-white={} nits",
        bits & 1,
        (bits >> 1) & 1,
        info.bitsPerColorChannel,
        sdr_white()?
    );
    Ok(())
}

/// What the brightness slider in Settings does. The request is in no header;
/// it is the counterpart of `GET_SDR_WHITE_LEVEL` that the slider itself sends.
pub fn set_white(nits: f32) -> Res<()> {
    #[repr(C)]
    struct SetWhite {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        level: u32,
        last: u8,
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let request = SetWhite {
        header: header::<SetWhite>(DISPLAYCONFIG_DEVICE_INFO_TYPE(-18))?,
        level: (nits / 80.0 * 1000.0) as u32,
        last: 1,
    };
    // SAFETY: the header names the size of the structure it opens.
    checked(unsafe { DisplayConfigSetDeviceInfo(&raw const request.header) })?;
    std::thread::sleep(std::time::Duration::from_millis(700));
    print_state()
}

pub fn set_hdr(on: bool) -> Res<()> {
    let mut state = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE {
        header: header::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>(
            DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
        )?,
        ..Default::default()
    };
    state.Anonymous.value = u32::from(on);
    // SAFETY: the header names the size of the structure it opens.
    checked(unsafe { DisplayConfigSetDeviceInfo(&raw const state.header) })?;
    // The desktop is rebuilt; what is read before that is the old mode.
    std::thread::sleep(std::time::Duration::from_secs(3));
    print_state()
}
