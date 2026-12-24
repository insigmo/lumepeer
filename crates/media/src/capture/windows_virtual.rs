//! A virtual display on Windows (ADR 0198).
//!
//! Windows shows a monitor that exists only in software when an indirect
//! display driver says there is one. This one is Amyuni's `usbmmidd_v2`,
//! signed by Microsoft and carried inside this binary unchanged
//! (`drivers/usbmmidd_v2`); nothing of its own user-mode tools is used.
//!
//! The device it drives is made with `SwDeviceCreate` and is there for as long
//! as this process holds it. So a host that is killed takes its monitor with
//! it, and a restarted computer does not come up with one.
//!
//! Everything here takes seconds the first time, so it runs on a thread of its
//! own and the capturer asks how it stands.

use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_DRP_SECURITY_SDS, CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
    CM_Get_Device_Interface_ListW, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW,
    CM_Set_DevNode_Registry_PropertyW, CR_SUCCESS, DIINSTALLDRIVER_FLAGS, DiInstallDriverW,
};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ALL_PATHS, QueryDisplayConfig,
    SDC_APPLY, SDC_TOPOLOGY_EXTEND, SetDisplayConfig,
};
use windows::Win32::Devices::Enumeration::Pnp::{
    HSWDEVICE, SW_DEVICE_CREATE_INFO, SWDeviceCapabilitiesDriverRequired,
    SWDeviceCapabilitiesNoDisplayInUI, SWDeviceCapabilitiesSilentInstall, SwDeviceClose,
    SwDeviceCreate,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, LUID, WIN32_ERROR,
};
use windows::Win32::Graphics::Gdi::{
    CDS_NORESET, CDS_TYPE, CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW,
    DISP_CHANGE_SUCCESSFUL, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICEW, DM_PELSHEIGHT,
    DM_PELSWIDTH, DM_POSITION, ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplaySettingsW,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, REG_SZ, RegSetKeyValueW};
use windows::Win32::System::SystemInformation::{
    IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_UNKNOWN,
};
use windows::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2, OpenProcessToken};
use windows::core::{GUID, HRESULT, PCWSTR, w};

use super::virtual_display::VirtualDisplaySpec;

/// The driver package, file for file as Microsoft signed it: its catalogue
/// covers the other two, and Windows refuses the lot if one byte differs.
const PACKAGE: [(&str, &[u8]); 3] = [
    (
        INF,
        include_bytes!("../../drivers/usbmmidd_v2/usbmmIdd.inf"),
    ),
    (
        "usbmmidd.cat",
        include_bytes!("../../drivers/usbmmidd_v2/usbmmidd.cat"),
    ),
    (
        r"x64\usbmmIdd.dll",
        include_bytes!("../../drivers/usbmmidd_v2/x64/usbmmIdd.dll"),
    ),
];
const INF: &str = "usbmmIdd.inf";

/// Where the package lies while Windows copies it into its driver store: next
/// to this executable, where an installed Lumepeer lets administrators write
/// and nobody else.
const PACKAGE_DIRECTORY: &str = "virtual-display-driver";

/// The device: `SWD\LUMEPEER\VIRTUALDISPLAY`. The helper service looks for it
/// by this name when Lumepeer is uninstalled
/// (`crates/service/src/virtual_display_driver.rs`).
const ENUMERATOR: PCWSTR = w!("Lumepeer");
const INSTANCE: PCWSTR = w!("VirtualDisplay");
/// How the device's interface paths begin, in lower case.
const ADAPTER_PATH_PART: &str = "swd#lumepeer#virtualdisplay#";
/// What the package's INF installs on, as the two-times-terminated list
/// `SwDeviceCreate` takes.
const HARDWARE_IDS: PCWSTR = w!("usbmmIdd\0");
const DESCRIPTION: PCWSTR = w!("Lumepeer virtual display");

/// The driver's control interface.
const CONTROL: GUID = GUID::from_u128(0xb5ff_d75f_da40_4353_8ff8_b6da_f6f1_d8ca);
/// Its one request: four bytes in, [`PLUG`] or [`UNPLUG`].
const SET_MONITOR: u32 = 0x0023_340c;
const PLUG: u32 = 0x10;
const UNPLUG: u32 = 0;

/// The sizes the driver offers, read each time a monitor is plugged in: ten
/// numbered values and the default, which is the one it comes up with.
const MODES_KEY: PCWSTR =
    w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\WUDF\Services\usbmmIdd\Parameters\Monitors");

/// How long Windows may take to put the driver on the device. The first time
/// it does so after `SwDeviceCreate` has long returned.
const DRIVER_TIMEOUT: Duration = Duration::from_mins(1);
/// How long a monitor may take to appear once it is plugged in.
const MONITOR_TIMEOUT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(100);
/// How long whoever takes the display away waits for it to be gone.
const GONE_TIMEOUT: Duration = Duration::from_secs(5);

/// Held by the thread whose device exists: the device has one name, so the
/// next one waits until the last is gone.
static ONE_DEVICE: Mutex<()> = Mutex::new(());

/// The name GDI and DXGI both know a monitor's output by.
pub(super) type OutputName = [u16; 32];

/// Where the display stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Progress {
    Starting,
    /// It is a part of the desktop, on this output.
    Ready(OutputName),
    Failed(String),
}

type Step<T> = std::result::Result<T, String>;

/// Whether this process can make a virtual display: the driver is for x64
/// Windows alone, and installing it takes an administrator. An installed host
/// runs as `LocalSystem` (ADR 0169); one run by hand usually is neither.
pub(super) fn supported() -> bool {
    runs_on_x64() && is_elevated()
}

fn runs_on_x64() -> bool {
    let mut process = IMAGE_FILE_MACHINE_UNKNOWN;
    let mut native: IMAGE_FILE_MACHINE = IMAGE_FILE_MACHINE_UNKNOWN;
    // SAFETY: both out-pointers are owned by this frame, and the handle is
    // the pseudo handle of this process.
    unsafe { IsWow64Process2(GetCurrentProcess(), &raw mut process, Some(&raw mut native)) }.is_ok()
        && native == IMAGE_FILE_MACHINE_AMD64
}

fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: `token` is owned by this frame and closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) }.is_err() {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut written = 0;
    // SAFETY: the buffer is a `TOKEN_ELEVATION`, which is what this class
    // writes, and its exact size is passed with it.
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of_u32::<TOKEN_ELEVATION>(),
            &raw mut written,
        )
    };
    // SAFETY: closing a handle this function opened, once.
    let _ = unsafe { CloseHandle(token) };
    read.is_ok() && elevation.TokenIsElevated != 0
}

/// The size of a Win32 struct as Win32 wants it said.
const fn size_of_u32<T>() -> u32 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Win32 structs of this file, a kilobyte at most"
    )]
    let size = std::mem::size_of::<T>() as u32;
    size
}

/// This process's virtual display, there until it is dropped.
#[derive(Debug)]
pub(super) struct WindowsVirtualDisplay {
    /// Requests, each with its number. `None` once the thread is to end.
    requests: Option<Sender<(u64, VirtualDisplaySpec)>>,
    /// The number of the newest request and how it stands.
    progress: Arc<Mutex<(u64, Progress)>>,
    /// Closes when the thread has ended, and the display with it.
    gone: Receiver<()>,
}

impl WindowsVirtualDisplay {
    /// Begins making a display of `spec`'s size.
    pub(super) fn new(spec: VirtualDisplaySpec) -> std::io::Result<Self> {
        let (requests, queue) = channel();
        let (ended, gone) = sync_channel::<()>(0);
        let progress = Arc::new(Mutex::new((0, Progress::Starting)));
        let shared = Arc::clone(&progress);
        std::thread::Builder::new()
            .name("virtual-display".to_owned())
            .spawn(move || {
                let _ended = ended;
                serve(&queue, &shared);
            })?;
        let display = Self {
            requests: Some(requests),
            progress,
            gone,
        };
        display.resize(spec);
        Ok(display)
    }

    /// Asks for another size. Windows takes the monitor away and brings it
    /// back for that.
    pub(super) fn resize(&self, spec: VirtualDisplaySpec) {
        let number = {
            let mut progress = lock(&self.progress);
            *progress = (progress.0 + 1, Progress::Starting);
            progress.0
        };
        if let Some(requests) = &self.requests
            && requests.send((number, spec)).is_err()
        {
            lock(&self.progress).1 =
                Progress::Failed("the thread that keeps the display has ended".to_owned());
        }
    }

    /// How the newest request stands.
    pub(super) fn progress(&self) -> Progress {
        lock(&self.progress).1.clone()
    }
}

impl Drop for WindowsVirtualDisplay {
    /// Takes the display away, and waits for that so that whoever goes back to
    /// another monitor finds the desktop settled.
    fn drop(&mut self) {
        self.requests = None;
        if self.gone.recv_timeout(GONE_TIMEOUT) == Err(RecvTimeoutError::Timeout) {
            tracing::warn!("the virtual display is still going away");
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The thread: makes the device at the first request, changes the size of its
/// monitor at each further one, and ends when nobody can ask any more.
fn serve(queue: &Receiver<(u64, VirtualDisplaySpec)>, progress: &Mutex<(u64, Progress)>) {
    let _one = lock(&ONE_DEVICE);
    let mut device = None;
    while let Ok(request) = queue.recv() {
        let (number, spec) = queue.try_iter().last().unwrap_or(request);
        let outcome = match show(&mut device, spec) {
            Ok(output) => Progress::Ready(output),
            Err(reason) => {
                device = None;
                Progress::Failed(reason)
            }
        };
        let mut progress = lock(progress);
        // An answer to a request that has been overtaken is nobody's.
        if progress.0 == number {
            progress.1 = outcome;
        }
    }
}

/// Makes the monitor, or makes it anew in another size, and returns the output
/// it is on.
fn show(device: &mut Option<Device>, spec: VirtualDisplaySpec) -> Step<OutputName> {
    let device = match device {
        Some(device) => device,
        None => device.insert(Device::new()?),
    };
    device.unplug();
    offer_size(spec)?;
    device.plug()?;

    let output = wait_for(MONITOR_TIMEOUT, || find_output().transpose())
        .ok_or("Windows does not show the monitor the driver reported")??;
    // Windows brings a monitor back the way it last had it: off, or a copy of
    // another one, if that is how the person at the screen left it.
    if !output.active || !stands_alone(&output.name) {
        // SAFETY: no arrays, which is what this flag asks for.
        let extended = unsafe { SetDisplayConfig(None, None, SDC_APPLY | SDC_TOPOLOGY_EXTEND) };
        tracing::info!(extended, "the virtual display was not on the desktop");
    }
    wait_for(MONITOR_TIMEOUT, || {
        let output = find_output().ok()??;
        if output.active && set_size(&output.name, spec) {
            Some(output.name)
        } else {
            None
        }
    })
    .ok_or_else(|| {
        format!(
            "Windows does not give the monitor {}x{}",
            spec.width, spec.height
        )
    })
}

/// Asks `look` until it answers or `limit` has passed.
fn wait_for<T>(limit: Duration, mut look: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(found) = look() {
            return Some(found);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(POLL);
    }
}

/// The device and the driver's control interface.
#[derive(Debug)]
struct Device {
    /// The device exists for as long as this handle.
    handle: HSWDEVICE,
    control: HANDLE,
    plugged: bool,
}

impl Device {
    fn new() -> Step<Self> {
        install_driver()?;
        let (handle, instance) = create_device()?;
        let mut made = Self {
            handle,
            control: HANDLE::default(),
            plugged: false,
        };
        made.control = wait_for(DRIVER_TIMEOUT, || open_control(&instance))
            .ok_or("Windows did not start the display driver")?;
        keep_to_administrators(&instance)?;
        Ok(made)
    }

    fn set_monitor(&self, request: u32) -> Step<()> {
        let request = request.to_le_bytes();
        let mut returned = 0;
        // SAFETY: the control handle is live, the input is four bytes owned by
        // this frame, and there is no output.
        unsafe {
            DeviceIoControl(
                self.control,
                SET_MONITOR,
                Some(request.as_ptr().cast()),
                4,
                None,
                0,
                Some(&raw mut returned),
                None,
            )
        }
        .map_err(|error| format!("the display driver refused: {error}"))
    }

    fn plug(&mut self) -> Step<()> {
        self.set_monitor(PLUG)?;
        self.plugged = true;
        Ok(())
    }

    fn unplug(&mut self) {
        if !std::mem::take(&mut self.plugged) {
            return;
        }
        if let Err(error) = self.set_monitor(UNPLUG) {
            tracing::warn!(error, "the monitor was not taken out");
        }
        // The next one has the same name: finding the old one still there
        // would be taken for it.
        if wait_for(MONITOR_TIMEOUT, || {
            find_output().ok().filter(Option::is_none)
        })
        .is_none()
        {
            tracing::warn!("Windows still shows a monitor that was taken out");
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.unplug();
        // SAFETY: both handles were opened by `Device::new` and are closed
        // once. The device goes with the second.
        unsafe {
            if !self.control.is_invalid() {
                let _ = CloseHandle(self.control);
            }
            SwDeviceClose(self.handle);
        }
    }
}

/// Puts the driver package into Windows' driver store, once per process. It is
/// a matter of a moment when it is there already.
fn install_driver() -> Step<()> {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    if INSTALLED.get().is_some() {
        return Ok(());
    }
    let executable =
        std::env::current_exe().map_err(|error| format!("cannot locate myself: {error}"))?;
    let directory = executable
        .parent()
        .ok_or("this executable is in no directory")?
        .join(PACKAGE_DIRECTORY);
    let installed = unpack(&directory)
        .map_err(|error| format!("cannot unpack the display driver: {error}"))
        .and_then(|()| install_package(&directory.join(INF)));
    // The driver store has its own copy.
    if let Err(error) = std::fs::remove_dir_all(&directory) {
        tracing::debug!(%error, "the unpacked display driver stays");
    }
    installed?;
    let _ = INSTALLED.set(());
    Ok(())
}

fn unpack(directory: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(directory.join("x64"))?;
    for (name, content) in PACKAGE {
        std::fs::write(directory.join(name), content)?;
    }
    Ok(())
}

fn install_package(inf: &Path) -> Step<()> {
    let path = wide(&inf.to_string_lossy());
    // SAFETY: `path` is a null-terminated wide string that outlives the call.
    let installed =
        unsafe { DiInstallDriverW(None, PCWSTR(path.as_ptr()), DIINSTALLDRIVER_FLAGS(0), None) };
    match installed {
        Ok(()) => Ok(()),
        // What is on the device already is no worse.
        Err(error) if error.code() == HRESULT::from_win32(ERROR_NO_MORE_ITEMS.0) => Ok(()),
        Err(error) => Err(format!("Windows did not take the display driver: {error}")),
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// What `SwDeviceCreate` calls back with: the device's instance id.
type Created = std::sync::mpsc::SyncSender<Step<Vec<u16>>>;

unsafe extern "system" fn created(
    _device: HSWDEVICE,
    result: HRESULT,
    context: *const core::ffi::c_void,
    instance: PCWSTR,
) {
    // SAFETY: `context` is the sender `create_device` leaked for this one
    // call.
    let answer = unsafe { Box::from_raw(context.cast_mut().cast::<Created>()) };
    let _ = answer.send(if result.is_ok() && !instance.is_null() {
        // SAFETY: Windows hands over a null-terminated string that lives for
        // the length of this call.
        let id = unsafe { instance.as_wide() };
        Ok(id.iter().copied().chain(Some(0)).collect())
    } else {
        Err(format!("Windows did not make the device: {result}"))
    });
}

fn create_device() -> Step<(HSWDEVICE, Vec<u16>)> {
    let capabilities = SWDeviceCapabilitiesSilentInstall.0
        | SWDeviceCapabilitiesNoDisplayInUI.0
        | SWDeviceCapabilitiesDriverRequired.0;
    let info = SW_DEVICE_CREATE_INFO {
        cbSize: size_of_u32::<SW_DEVICE_CREATE_INFO>(),
        pszInstanceId: INSTANCE,
        pszzHardwareIds: HARDWARE_IDS,
        CapabilityFlags: capabilities.cast_unsigned(),
        pszDeviceDescription: DESCRIPTION,
        ..Default::default()
    };
    let (answer, answered) = sync_channel(1);
    let context: *mut Created = Box::into_raw(Box::new(answer));
    // SAFETY: `info` and the strings it names outlive the call. The context
    // belongs to the callback, which runs exactly once when this succeeds and
    // never when it does not.
    let device = unsafe {
        SwDeviceCreate(
            ENUMERATOR,
            w!(r"HTREE\ROOT\0"),
            &raw const info,
            None,
            Some(created),
            Some(context.cast_const().cast()),
        )
    };
    let device = match device {
        Ok(device) => device,
        Err(error) => {
            // SAFETY: the callback does not run after a failure, so the box is
            // still this function's.
            drop(unsafe { Box::from_raw(context) });
            return Err(format!("Windows refused to make the device: {error}"));
        }
    };
    let instance = answered
        .recv_timeout(DRIVER_TIMEOUT)
        .map_err(|_| "Windows did not say whether it made the device".to_owned())
        .and_then(|answer| answer);
    match instance {
        Ok(instance) => Ok((device, instance)),
        Err(reason) => {
            // SAFETY: the handle is this function's and is closed once.
            unsafe { SwDeviceClose(device) };
            Err(reason)
        }
    }
}

/// Opens the control interface of the device called `instance`, once its
/// driver has put it up. Another program's device of the same driver has one
/// too, so the class alone would not do.
fn open_control(instance: &[u16]) -> Option<HANDLE> {
    let instance = PCWSTR(instance.as_ptr());
    let mut length = 0;
    // SAFETY: `length` is owned by this frame; the id is null-terminated.
    let sized = unsafe {
        CM_Get_Device_Interface_List_SizeW(
            &raw mut length,
            &CONTROL,
            instance,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
    };
    if sized != CR_SUCCESS || length < 2 {
        return None;
    }
    let mut paths = vec![0_u16; length as usize];
    // SAFETY: as above, with a buffer of the length just asked for.
    let listed = unsafe {
        CM_Get_Device_Interface_ListW(
            &CONTROL,
            instance,
            &mut paths,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
    };
    if listed != CR_SUCCESS || paths[0] == 0 {
        return None;
    }
    // SAFETY: the first path of the list, null-terminated inside the buffer.
    unsafe {
        CreateFileW(
            PCWSTR(paths.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .ok()
}

/// Closes the control interface to everybody but the system and its
/// administrators. The package opens it to every account of the computer; what
/// is behind it is this process's to ask for, on behalf of a guest it has
/// checked.
fn keep_to_administrators(instance: &[u16]) -> Step<()> {
    let mut node = 0;
    let access: Vec<u16> = wide("D:P(A;;GA;;;SY)(A;;GA;;;BA)");
    // SAFETY: the id and the descriptor are null-terminated and outlive both
    // calls, and the length is the descriptor's own.
    let answer = unsafe {
        let located = CM_Locate_DevNodeW(
            &raw mut node,
            PCWSTR(instance.as_ptr()),
            CM_LOCATE_DEVNODE_NORMAL,
        );
        if located == CR_SUCCESS {
            CM_Set_DevNode_Registry_PropertyW(
                node,
                CM_DRP_SECURITY_SDS,
                Some(access.as_ptr().cast()),
                u32::try_from(access.len() * 2).unwrap_or(0),
                0,
            )
        } else {
            located
        }
    };
    if answer == CR_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "cannot close the display driver to others: {answer:?}"
        ))
    }
}

/// Has the driver offer `spec`'s size and come up with it.
fn offer_size(spec: VirtualDisplaySpec) -> Step<()> {
    let size = wide(&format!("{},{}", spec.width, spec.height));
    let bytes = u32::try_from(size.len() * 2).unwrap_or(0);
    for value in [PCWSTR::null(), w!("0")] {
        // SAFETY: the data is `bytes` long and outlives the call, and the
        // names are null-terminated.
        let written = unsafe {
            RegSetKeyValueW(
                HKEY_LOCAL_MACHINE,
                MODES_KEY,
                value,
                REG_SZ.0,
                Some(size.as_ptr().cast()),
                bytes,
            )
        };
        if written != ERROR_SUCCESS {
            return Err(format!(
                "cannot tell the display driver the size: {written:?}"
            ));
        }
    }
    Ok(())
}

/// The output Windows has our monitor on.
#[derive(Debug)]
struct Output {
    name: OutputName,
    /// Whether the desktop reaches it.
    active: bool,
}

/// Finds the monitor by the adapter it hangs on, which is our device: no name
/// and no number of a monitor says whose it is.
fn find_output() -> Step<Option<Output>> {
    let mut found: Option<Output> = None;
    for path in display_paths()? {
        let target = &path.targetInfo;
        if !target.targetAvailable.as_bool() || !is_ours(target.adapterId) {
            continue;
        }
        let active = path.flags & PATH_ACTIVE != 0;
        if !active && found.is_some() {
            continue;
        }
        if let Some(name) = source_name(path.sourceInfo.adapterId, path.sourceInfo.id) {
            found = Some(Output { name, active });
        }
        if active {
            break;
        }
    }
    Ok(found)
}

/// `DISPLAYCONFIG_PATH_ACTIVE`.
const PATH_ACTIVE: u32 = 1;

fn display_paths() -> Step<Vec<DISPLAYCONFIG_PATH_INFO>> {
    let failed = |error: WIN32_ERROR| format!("cannot read how the displays are set up: {error:?}");
    let (mut path_count, mut mode_count) = (0, 0);
    // SAFETY: both counts are owned by this frame.
    let sized = unsafe {
        GetDisplayConfigBufferSizes(QDC_ALL_PATHS, &raw mut path_count, &raw mut mode_count)
    };
    if sized != ERROR_SUCCESS {
        return Err(failed(sized));
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
    // SAFETY: both buffers hold as many elements as their counts say.
    let read = unsafe {
        QueryDisplayConfig(
            QDC_ALL_PATHS,
            &raw mut path_count,
            paths.as_mut_ptr(),
            &raw mut mode_count,
            modes.as_mut_ptr(),
            None,
        )
    };
    if read != ERROR_SUCCESS {
        return Err(failed(read));
    }
    paths.truncate(path_count as usize);
    Ok(paths)
}

/// What the display configuration knows the monitor behind the GDI name
/// `output` by, while it is on the desktop.
#[cfg(feature = "encode-mf-zero-copy")]
pub(super) fn active_target(output: &OutputName) -> Option<(LUID, u32)> {
    display_paths()
        .ok()?
        .into_iter()
        .filter(|path| path.flags & PATH_ACTIVE != 0)
        .find(|path| {
            source_name(path.sourceInfo.adapterId, path.sourceInfo.id)
                .is_some_and(|name| text(&name) == text(output))
        })
        .map(|path| (path.targetInfo.adapterId, path.targetInfo.id))
}

fn is_ours(adapter: LUID) -> bool {
    let mut name = DISPLAYCONFIG_ADAPTER_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
            size: size_of_u32::<DISPLAYCONFIG_ADAPTER_NAME>(),
            adapterId: adapter,
            id: 0,
        },
        ..Default::default()
    };
    // SAFETY: the header is the first field of a packet of the type and size
    // it names.
    let read = unsafe { DisplayConfigGetDeviceInfo(&raw mut name.header) };
    read == 0
        && text(&name.adapterDevicePath)
            .to_ascii_lowercase()
            .contains(ADAPTER_PATH_PART)
}

fn source_name(adapter: LUID, id: u32) -> Option<OutputName> {
    let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            size: size_of_u32::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(),
            adapterId: adapter,
            id,
        },
        ..Default::default()
    };
    // SAFETY: as in `is_ours`.
    let read = unsafe { DisplayConfigGetDeviceInfo(&raw mut name.header) };
    (read == 0).then_some(name.viewGdiDeviceName)
}

/// A null-terminated wide buffer as text.
fn text(buffer: &[u16]) -> String {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// The mode `output` is in.
fn current_mode(output: &OutputName) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW {
        dmSize: u16::try_from(std::mem::size_of::<DEVMODEW>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: `mode` is initialised with its size and owned by this frame, and
    // the name is null-terminated.
    let read = unsafe {
        EnumDisplaySettingsW(
            PCWSTR(output.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &raw mut mode,
        )
    };
    read.as_bool().then_some(mode)
}

/// Where a mode puts its monitor on the desktop.
fn position(mode: &DEVMODEW) -> (i32, i32) {
    // SAFETY: a display's mode always carries the display half of the union.
    let position = unsafe { mode.Anonymous1.Anonymous2.dmPosition };
    (position.x, position.y)
}

/// The modes of every other output that is a part of the desktop.
fn other_modes(output: &OutputName) -> Vec<DEVMODEW> {
    let mut modes = Vec::new();
    for index in 0.. {
        let mut device = DISPLAY_DEVICEW {
            cb: size_of_u32::<DISPLAY_DEVICEW>(),
            ..Default::default()
        };
        // SAFETY: `device` is initialised with its size and owned by this
        // frame; no name asks for the outputs themselves.
        if !unsafe { EnumDisplayDevicesW(None, index, &raw mut device, 0) }.as_bool() {
            break;
        }
        if device.StateFlags.0 & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP.0 != 0
            && device.DeviceName != *output
        {
            modes.extend(current_mode(&device.DeviceName));
        }
    }
    modes
}

/// Whether `output` shows a part of the desktop no other monitor does.
fn stands_alone(output: &OutputName) -> bool {
    current_mode(output).is_some_and(|mine| {
        other_modes(output)
            .iter()
            .all(|other| position(other) != position(&mine))
    })
}

/// Gives `output` the size asked for, to the right of the other monitors if it
/// has to move at all. Whether it now has it.
fn set_size(output: &OutputName, spec: VirtualDisplaySpec) -> bool {
    let Some(now) = current_mode(output) else {
        return false;
    };
    let alone = stands_alone(output);
    if alone && (now.dmPelsWidth, now.dmPelsHeight) == (spec.width, spec.height) {
        return true;
    }
    let mut mode = DEVMODEW {
        dmFields: DM_PELSWIDTH | DM_PELSHEIGHT,
        dmPelsWidth: spec.width,
        dmPelsHeight: spec.height,
        ..now
    };
    if !alone {
        let right = other_modes(output)
            .iter()
            .map(|other| position(other).0 + other.dmPelsWidth.cast_signed())
            .max()
            .unwrap_or(0);
        mode.dmFields |= DM_POSITION;
        mode.Anonymous1.Anonymous2.dmPosition.x = right;
        mode.Anonymous1.Anonymous2.dmPosition.y = 0;
    }
    // SAFETY: `mode` and the name are owned by this frame and only read. The
    // second call applies what the first one wrote down.
    let changed = unsafe {
        let noted = ChangeDisplaySettingsExW(
            PCWSTR(output.as_ptr()),
            Some(&raw const mode),
            None,
            CDS_UPDATEREGISTRY | CDS_NORESET,
            None,
        );
        if noted == DISP_CHANGE_SUCCESSFUL {
            ChangeDisplaySettingsExW(None, None, None, CDS_TYPE(0), None)
        } else {
            noted
        }
    };
    if changed != DISP_CHANGE_SUCCESSFUL {
        tracing::debug!(
            ?changed,
            ?spec,
            "the virtual display does not take the size yet"
        );
    }
    false
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// The package is what its publisher and Microsoft signed: Windows would
    /// refuse a changed one, but only on the computer it is installed on.
    #[test]
    fn the_driver_package_is_the_one_microsoft_signed() {
        let hashes = PACKAGE.map(|(_, content)| blake3::hash(content).to_string());
        assert_eq!(hashes, PACKAGE_HASHES);
    }

    const PACKAGE_HASHES: [&str; 3] = [
        "38a935cc93c2ea8977f8949f5a86ef7202477664972fe62b475be5ce219a514d",
        "bf1e6293c41835aa00a0e9834efdd6cad4e33dfe38600b03afefb5d30a77c6cc",
        "80e65fe3a43bd4d566f0dd3ecbbfc9195a9ef1515e124b86637ca7725c24e365",
    ];

    /// A viewer of the primary monitor is shown the virtual one, sees it
    /// change its size, and is back where it was once it is gone.
    #[test]
    #[ignore = "installs a display driver and changes the desktop"]
    fn a_viewer_is_moved_to_the_display_and_back() {
        use crate::capture::windows::WindowsCapturer;
        use crate::capture::{CaptureController, CaptureTarget, VirtualDisplayState};
        use crate::error::MediaError;

        let mut capture = CaptureController::new(
            Box::new(WindowsCapturer::new()),
            CaptureTarget::PrimaryDisplay,
        );
        capture
            .add_viewer(iroh_base::SecretKey::from_bytes(&[7; 32]).public())
            .unwrap();
        // Frames keep being asked for all along, as an encode loop does: no
        // answer but a picture, a wait or the secure desktop may end it.
        let poll = |capture: &mut CaptureController| match capture.next_frame() {
            Ok(frame) => frame.map(|frame| (frame.width, frame.height)),
            Err(MediaError::SecureDesktopActive(_)) => None,
            Err(error) => panic!("capture ended: {error}"),
        };
        let picture = |capture: &mut CaptureController, size: Option<(u32, u32)>| {
            wait_for(Duration::from_secs(20), || {
                poll(capture).filter(|got| size.is_none_or(|size| size == *got))
            })
        };
        let before = picture(&mut capture, None).unwrap();
        for (width, height) in [(1_280, 800), (1_600, 1_000)] {
            capture
                .add_virtual_display(VirtualDisplaySpec {
                    width,
                    height,
                    scale_percent: 100,
                    refresh_hz: 60,
                })
                .unwrap();
            let monitor = wait_for(Duration::from_mins(2), || {
                poll(&mut capture);
                match capture.virtual_display() {
                    VirtualDisplayState::Starting => None,
                    VirtualDisplayState::Ready(monitor) => Some(monitor),
                    other => panic!("{other:?}"),
                }
            })
            .unwrap();
            assert_eq!((monitor.width, monitor.height), (width, height));
            assert!(!monitor.primary, "{monitor:?}");
            assert_eq!(capture.target(), CaptureTarget::Display(monitor.id));
            let size = Some((width, height));
            assert_eq!(picture(&mut capture, size), size);
        }
        capture.remove_virtual_display();
        assert_eq!(capture.target(), CaptureTarget::PrimaryDisplay);
        assert_eq!(picture(&mut capture, Some(before)), Some(before));
    }

    const SPEC: VirtualDisplaySpec = VirtualDisplaySpec {
        width: 1_368,
        height: 912,
        scale_percent: 100,
        refresh_hz: 60,
    };

    fn ready(display: &WindowsVirtualDisplay) -> OutputName {
        wait_for(Duration::from_mins(2), || match display.progress() {
            Progress::Starting => None,
            Progress::Ready(output) => Some(output),
            Progress::Failed(reason) => panic!("{reason}"),
        })
        .unwrap()
    }

    fn size(output: &OutputName) -> (u32, u32) {
        let mode = current_mode(output).unwrap();
        (mode.dmPelsWidth, mode.dmPelsHeight)
    }

    /// Windows remembers that a monitor was switched off. The next guest gets
    /// it back switched on.
    #[test]
    #[ignore = "installs a display driver and changes the desktop"]
    fn a_display_left_off_comes_back_on() {
        let display = WindowsVirtualDisplay::new(SPEC).unwrap();
        let output = ready(&display);
        let off = DEVMODEW {
            dmFields: DM_PELSWIDTH | DM_PELSHEIGHT | DM_POSITION,
            dmPelsWidth: 0,
            dmPelsHeight: 0,
            ..current_mode(&output).unwrap()
        };
        // SAFETY: as in `set_size`.
        let left = unsafe {
            ChangeDisplaySettingsExW(
                PCWSTR(output.as_ptr()),
                Some(&raw const off),
                None,
                CDS_UPDATEREGISTRY | CDS_NORESET,
                None,
            );
            ChangeDisplaySettingsExW(None, None, None, CDS_TYPE(0), None)
        };
        assert_eq!(left, DISP_CHANGE_SUCCESSFUL);
        assert!(!find_output().unwrap().unwrap().active);
        drop(display);

        let display = WindowsVirtualDisplay::new(SPEC).unwrap();
        let output = ready(&display);
        assert_eq!(size(&output), (SPEC.width, SPEC.height));
        assert!(stands_alone(&output));
    }

    /// The driver belongs to this process: an account that is no administrator
    /// cannot talk to it.
    #[test]
    #[ignore = "installs a display driver and changes the desktop"]
    fn only_an_administrator_reaches_the_driver() {
        use windows::Win32::Security::{
            CREATE_RESTRICTED_TOKEN_FLAGS, CreateRestrictedToken, CreateWellKnownSid,
            ImpersonateLoggedOnUser, PSID, RevertToSelf, SID_AND_ATTRIBUTES, TOKEN_ALL_ACCESS,
            WinBuiltinAdministratorsSid, WinLocalSystemSid,
        };

        let display = WindowsVirtualDisplay::new(SPEC).unwrap();
        ready(&display);
        let instance = wide(r"SWD\LUMEPEER\VIRTUALDISPLAY");
        let ours = open_control(&instance).unwrap();
        // Both, so that this holds for a test that runs as the system too.
        let mut sids = [[0_u8; 68]; 2];
        // SAFETY: a test's own token, its restricted copy and SID buffers of
        // the largest size there is; the thread is itself again afterwards.
        let theirs = unsafe {
            CloseHandle(ours).unwrap();
            let mut without = [SID_AND_ATTRIBUTES::default(); 2];
            for ((kind, sid), entry) in [WinBuiltinAdministratorsSid, WinLocalSystemSid]
                .into_iter()
                .zip(&mut sids)
                .zip(&mut without)
            {
                entry.Sid = PSID(sid.as_mut_ptr().cast());
                let mut length = 68;
                CreateWellKnownSid(kind, None, Some(entry.Sid), &raw mut length).unwrap();
            }
            let (mut token, mut person) = (HANDLE::default(), HANDLE::default());
            OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &raw mut token).unwrap();
            CreateRestrictedToken(
                token,
                CREATE_RESTRICTED_TOKEN_FLAGS(1),
                Some(&without),
                None,
                None,
                &raw mut person,
            )
            .unwrap();
            ImpersonateLoggedOnUser(person).unwrap();
            let theirs = open_control(&instance);
            let error = windows::core::Error::from_thread();
            RevertToSelf().unwrap();
            eprintln!("without administrators: {theirs:?} {error}");
            theirs
        };
        assert!(theirs.is_none(), "every account reaches the driver");
    }

    /// A host that is killed takes its monitor with it.
    #[test]
    #[ignore = "installs a display driver and changes the desktop"]
    fn a_killed_process_leaves_no_monitor() {
        const HOLDS: &str = "LUMEPEER_TEST_HOLDS_A_DISPLAY";
        if std::env::var_os(HOLDS).is_some() {
            let display = WindowsVirtualDisplay::new(SPEC).unwrap();
            ready(&display);
            std::thread::sleep(Duration::from_mins(1));
            return;
        }
        let name = std::thread::current().name().unwrap().to_owned();
        let mut holder = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--test-threads=1", &name])
            .env(HOLDS, "1")
            .spawn()
            .unwrap();
        let there = wait_for(Duration::from_secs(30), || {
            find_output().unwrap().filter(|output| output.active)
        });
        holder.kill().unwrap();
        holder.wait().unwrap();
        assert!(there.is_some(), "there was no monitor to leave behind");
        let gone = wait_for(Duration::from_secs(10), || {
            find_output().unwrap().is_none().then_some(())
        });
        assert!(gone.is_some(), "the monitor stayed");
    }

    /// The whole life of a display. Installs a display driver, so only on a
    /// machine that is thrown away: `.github/workflows/virtual-display.yml`.
    #[test]
    #[ignore = "installs a display driver and changes the desktop"]
    fn a_display_is_made_resized_and_taken_away() {
        assert!(supported(), "needs an elevated process on x64 Windows");
        let spec = |width, height| VirtualDisplaySpec {
            width,
            height,
            ..SPEC
        };
        for round in 0..2 {
            let began = Instant::now();
            let display = WindowsVirtualDisplay::new(spec(1_368, 912)).unwrap();
            for (width, height) in [(1_368, 912), (1_920, 1_080), (2_560, 1_600), (640, 480)] {
                if (width, height) != (1_368, 912) {
                    display.resize(spec(width, height));
                }
                let output = ready(&display);
                eprintln!(
                    "round {round}: {width}x{height} on {} at {:?}",
                    text(&output),
                    began.elapsed()
                );
                assert_eq!(size(&output), (width, height));
                assert!(stands_alone(&output));
            }
            drop(display);
            eprintln!("round {round}: gone at {:?}", began.elapsed());
            assert!(find_output().unwrap().is_none(), "the monitor stayed");
        }
    }
}
