//! What a page cannot do on a phone by itself: keep a key where the system
//! keeps keys, put a file among the downloads, hold the screen lit and take
//! all of it. On Android each is a call into `Device.kt`.

use std::io;
use std::path::{Path, PathBuf};

use lumepeer_guest::Pending;
use lumepeer_guest::files::FileSink;
use lumepeer_guest::identity::{IdentityStore, load_or_create};
use lumepeer_net::NetError;
use serde::Serialize;
use tauri::plugin::{Builder, TauriPlugin};
use tauri::{AppHandle, Manager as _, State};
use tokio::fs;
use tokio::io::AsyncWriteExt as _;

/// The directory in the cache a file is received into.
const INCOMING_DIR: &str = "incoming";

/// What the two keys of this device are kept under: the one it is known by as
/// a guest, and as a host. With one key for both, the two endpoints of this
/// application would push each other off the relay.
#[cfg(any(target_os = "android", test))]
const GUEST_KEY: &str = "";
#[cfg(any(target_os = "android", test))]
const HOST_KEY: &str = "-host";

/// The device, as far as this application reaches into it.
#[derive(Debug)]
pub(crate) struct Device {
    #[cfg(target_os = "android")]
    kotlin: tauri::plugin::PluginHandle<tauri::Wry>,
    #[cfg(target_os = "ios")]
    app: AppHandle,
}

/// Registers [`Device`].
pub(crate) fn init() -> TauriPlugin<tauri::Wry> {
    Builder::new("device")
        .setup(|app, api| {
            #[cfg(not(target_os = "android"))]
            let _ = api;
            app.manage(Device {
                #[cfg(target_os = "android")]
                kotlin: api.register_android_plugin("io.insigmo.lumepeer", "Device")?,
                #[cfg(target_os = "ios")]
                app: app.clone(),
            });
            Ok(())
        })
        .build()
}

#[derive(Serialize)]
struct Switch {
    on: bool,
}

/// Holds the screen lit while somebody watches another one through it.
#[tauri::command]
pub(crate) async fn keep_awake(device: State<'_, Device>, on: bool) -> Result<(), String> {
    device.switch("keepAwake", Switch { on }).await
}

/// Takes the whole screen for the picture, or gives the system's bars back.
#[tauri::command]
pub(crate) async fn fullscreen(device: State<'_, Device>, on: bool) -> Result<(), String> {
    device.switch("fullscreen", Switch { on }).await
}

/// Stops showing this phone's screen.
#[cfg(target_os = "android")]
#[tauri::command]
pub(crate) async fn share_stop(device: State<'_, Device>) -> Result<(), String> {
    device.tell("stopSharing", ()).await
}

/// Opens the system's list of accessibility services, or with `restricted`
/// this application's own page, where Android keeps the permission to use one.
#[cfg(target_os = "android")]
#[tauri::command]
pub(crate) async fn touch_settings(
    device: State<'_, Device>,
    restricted: bool,
) -> Result<(), String> {
    device
        .tell(
            if restricted {
                "openAppSettings"
            } else {
                "openTouchSettings"
            },
            (),
        )
        .await
}

/// Hands a link to an application the person picks.
#[cfg(target_os = "android")]
#[tauri::command]
pub(crate) async fn send_link(device: State<'_, Device>, link: String) -> Result<(), String> {
    device
        .tell("sendLink", serde_json::json!({ "link": link }))
        .await
}

impl Device {
    #[cfg(target_os = "android")]
    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        command: &str,
        with: impl Serialize,
    ) -> io::Result<T> {
        self.kotlin
            .run_mobile_plugin_async(command, with)
            .await
            .map_err(io::Error::other)
    }

    #[cfg(target_os = "android")]
    async fn tell(&self, command: &str, with: impl Serialize) -> Result<(), String> {
        self.call::<serde_json::Value>(command, with)
            .await
            .map(drop)
            .map_err(|error| error.to_string())
    }

    #[cfg(target_os = "android")]
    async fn switch(&self, command: &str, to: Switch) -> Result<(), String> {
        self.tell(command, to).await
    }

    /// Has the system ask the person whether computers on this network may be
    /// reached. A no still leaves the way over the internet.
    #[cfg(target_os = "android")]
    pub(crate) async fn local_network(&self) {
        match self.allowed("localNetwork", ()).await {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!("not allowed on the local network: a computer there may not answer");
            }
            Err(error) => tracing::warn!(%error, "could not ask about the local network"),
        }
    }

    /// A question with yes or no for an answer.
    #[cfg(target_os = "android")]
    async fn allowed(&self, command: &str, with: impl Serialize) -> io::Result<bool> {
        #[derive(serde::Deserialize)]
        struct Answer {
            allowed: bool,
        }
        self.call::<Answer>(command, with)
            .await
            .map(|answer| answer.allowed)
    }

    /// Has the system ask the person for the screen, and shows it if they say
    /// yes. `texts` is for the notification.
    #[cfg(target_os = "android")]
    pub(crate) async fn share(&self, texts: serde_json::Value) -> io::Result<bool> {
        self.allowed("share", serde_json::json!({ "texts": texts }))
            .await
    }

    /// An iPhone keeps its status bar: the page takes what is under it.
    #[cfg(target_os = "ios")]
    #[allow(clippy::unused_async, reason = "Android waits for its answer")]
    async fn switch(&self, command: &str, to: Switch) -> Result<(), String> {
        if command != "keepAwake" {
            return Ok(());
        }
        self.app
            .run_on_main_thread(move || {
                if let Some(main) = objc2::MainThreadMarker::new() {
                    objc2_ui_kit::UIApplication::sharedApplication(main)
                        .setIdleTimerDisabled(to.on);
                }
            })
            .map_err(|error| error.to_string())
    }

    /// A computer keeps its bars and its idle timer.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[allow(clippy::unused_async, reason = "Android waits for its answer")]
    async fn switch(&self, command: &str, to: Switch) -> Result<(), String> {
        tracing::debug!(command, on = to.on, "nothing to switch here");
        Ok(())
    }
}

/// The key hosts know this device by, made on the first run.
///
/// # Errors
/// [`NetError::Keystore`] if the system does not keep keys.
pub(crate) async fn identity(app: &AppHandle) -> Result<iroh::SecretKey, NetError> {
    #[cfg(target_os = "android")]
    let mut store = AndroidKeystore(app.clone(), GUEST_KEY);
    #[cfg(target_os = "ios")]
    let mut store = lumepeer_net::keystore::open()?;
    // In a window on a computer: nobody's device.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let mut store: Box<dyn lumepeer_net::keystore::Keystore> =
        Box::new(lumepeer_net::keystore::MemoryKeystore::new());
    let _ = app;
    load_or_create(&mut store as &mut dyn IdentityStore).await
}

/// The key this phone is known by as a host, made the first time it is one.
///
/// # Errors
/// [`NetError::Keystore`] if the system does not keep keys.
#[cfg(target_os = "android")]
pub(crate) async fn host_identity(app: &AppHandle) -> Result<iroh::SecretKey, NetError> {
    let mut store = AndroidKeystore(app.clone(), HOST_KEY);
    load_or_create(&mut store as &mut dyn IdentityStore).await
}

/// What the password of `host` is kept under.
fn password_name(host: &str) -> String {
    format!("-password-{host}")
}

/// The password kept for `host`, if there is one.
///
/// # Errors
/// What the system says of a keystore that does not open.
#[cfg(target_os = "android")]
pub(crate) async fn kept_password(app: &AppHandle, host: &str) -> io::Result<Option<String>> {
    let which = Identity {
        name: password_name(host),
        key: None,
    };
    let kept: Identity = app.state::<Device>().call("loadIdentity", which).await?;
    let Some(password) = kept.key else {
        return Ok(None);
    };
    data_encoding::BASE64
        .decode(password.as_bytes())
        .ok()
        .and_then(|password| String::from_utf8(password).ok())
        .map(Some)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
}

/// Keeps the password of `host`, in place of the one before it.
///
/// # Errors
/// As [`kept_password`].
#[cfg(target_os = "android")]
pub(crate) async fn keep_password(app: &AppHandle, host: &str, password: &str) -> io::Result<()> {
    let kept = Identity {
        name: password_name(host),
        key: Some(data_encoding::BASE64.encode(password.as_bytes())),
    };
    app.state::<Device>()
        .call::<serde_json::Value>("storeIdentity", kept)
        .await
        .map(drop)
}

/// Forgets the password of `host`.
///
/// # Errors
/// As [`kept_password`].
#[cfg(target_os = "android")]
pub(crate) async fn forget_password(app: &AppHandle, host: &str) -> io::Result<()> {
    let which = Identity {
        name: password_name(host),
        key: None,
    };
    app.state::<Device>()
        .call::<serde_json::Value>("forgetIdentity", which)
        .await
        .map(drop)
}

/// Where passwords are kept off Android: the keychain of an iPhone, and in a
/// window on a computer only as long as it is open.
#[cfg(not(target_os = "android"))]
fn with_passwords<T>(
    act: impl FnOnce(&dyn lumepeer_net::keystore::Keystore) -> lumepeer_net::transport_error::Result<T>,
) -> io::Result<T> {
    #[cfg(target_os = "ios")]
    let store = lumepeer_net::keystore::open().map_err(io::Error::other)?;
    #[cfg(not(target_os = "ios"))]
    static STORE: std::sync::LazyLock<std::sync::Mutex<Box<dyn lumepeer_net::keystore::Keystore>>> =
        std::sync::LazyLock::new(|| {
            std::sync::Mutex::new(Box::new(lumepeer_net::keystore::MemoryKeystore::new()))
        });
    #[cfg(not(target_os = "ios"))]
    let store = STORE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    act(store.as_ref()).map_err(io::Error::other)
}

#[cfg(not(target_os = "android"))]
#[allow(clippy::unused_async, reason = "Android waits for its answer")]
pub(crate) async fn kept_password(_: &AppHandle, host: &str) -> io::Result<Option<String>> {
    with_passwords(|store| store.load_secret(&password_name(host)))?
        .map(String::from_utf8)
        .transpose()
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
}

#[cfg(not(target_os = "android"))]
#[allow(clippy::unused_async, reason = "Android waits for its answer")]
pub(crate) async fn keep_password(_: &AppHandle, host: &str, password: &str) -> io::Result<()> {
    with_passwords(|store| store.store_secret(&password_name(host), password.as_bytes()))
}

#[cfg(not(target_os = "android"))]
#[allow(clippy::unused_async, reason = "Android waits for its answer")]
pub(crate) async fn forget_password(_: &AppHandle, host: &str) -> io::Result<()> {
    with_passwords(|store| store.delete_secret(&password_name(host)))
}

/// The key of this name, sealed by one that never leaves Android's keystore.
#[cfg(target_os = "android")]
struct AndroidKeystore(AppHandle, &'static str);

#[cfg(target_os = "android")]
#[derive(Default, Serialize, serde::Deserialize)]
struct Identity {
    #[serde(default)]
    name: String,
    #[serde(default)]
    key: Option<String>,
}

#[cfg(target_os = "android")]
impl IdentityStore for AndroidKeystore {
    fn load(&mut self) -> Pending<'_, io::Result<Option<[u8; 32]>>> {
        Box::pin(async move {
            let which = Identity {
                name: self.1.to_owned(),
                key: None,
            };
            let kept: Identity = self.0.state::<Device>().call("loadIdentity", which).await?;
            kept.key
                .map(|key| {
                    data_encoding::BASE64
                        .decode(key.as_bytes())
                        .ok()
                        .and_then(|key| key.try_into().ok())
                        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
                })
                .transpose()
        })
    }

    fn store(&mut self, key: [u8; 32]) -> Pending<'_, io::Result<()>> {
        Box::pin(async move {
            let key = Some(data_encoding::BASE64.encode(&key));
            let name = self.1.to_owned();
            self.0
                .state::<Device>()
                .call::<serde_json::Value>("storeIdentity", Identity { name, key })
                .await
                .map(drop)
        })
    }
}

/// A file from the host. It is received into the cache and only a whole one
/// is put where a person looks for it.
pub(crate) struct Download {
    app: AppHandle,
    name: String,
    file: fs::File,
    path: PathBuf,
}

/// Starts a file called `name`.
///
/// # Errors
/// What the system says of a file that cannot be made.
pub(crate) async fn download(app: &AppHandle, name: String) -> io::Result<Download> {
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(io::Error::other)?
        .join(INCOMING_DIR);
    fs::create_dir_all(&dir).await?;
    // Random, for two files of one name may be on their way at a time.
    let path = dir.join(format!("{:032x}", rand::random::<u128>()));
    Ok(Download {
        app: app.clone(),
        name,
        file: fs::File::create_new(&path).await?,
        path,
    })
}

impl FileSink for Download {
    fn write(&mut self, bytes: Vec<u8>) -> Pending<'_, io::Result<()>> {
        Box::pin(async move { self.file.write_all(&bytes).await })
    }

    fn finish(mut self: Box<Self>) -> Pending<'static, io::Result<()>> {
        Box::pin(async move {
            self.file.flush().await?;
            keep(&self.app, &self.path, &self.name).await
        })
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        // Moved away already if it arrived whole.
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(target_os = "android")]
async fn keep(app: &AppHandle, path: &Path, name: &str) -> io::Result<()> {
    #[derive(Serialize)]
    struct Keep<'a> {
        path: &'a Path,
        name: &'a str,
    }
    app.state::<Device>()
        .call::<serde_json::Value>("keepFile", Keep { path, name })
        .await
        .map(drop)
}

/// Into the application's documents, which iOS shows in its Files.
#[cfg(not(target_os = "android"))]
async fn keep(app: &AppHandle, path: &Path, name: &str) -> io::Result<()> {
    let dir = app.path().document_dir().map_err(io::Error::other)?;
    fs::create_dir_all(&dir).await?;
    put(path, &dir, name).await
}

/// Copies `path` to `name` in `dir`, or to the next free `name (2)`. A copy,
/// for the cache may be on another volume.
#[cfg(not(target_os = "android"))]
async fn put(path: &Path, dir: &Path, name: &str) -> io::Result<()> {
    let plain = Path::new(name);
    let stem = plain.file_stem().unwrap_or_default().to_string_lossy();
    let extension = plain
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    let mut number = 1u32;
    let mut target = dir.join(name);
    loop {
        match fs::File::create_new(&target).await {
            Ok(mut kept) => {
                tokio::io::copy(&mut fs::File::open(path).await?, &mut kept).await?;
                return kept.flush().await;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                number += 1;
                target = dir.join(format!("{stem} ({number}){extension}"));
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_host_is_not_kept_under_the_guests_name() {
        assert_ne!(HOST_KEY, GUEST_KEY);
        // A phone that was a guest before it could be a host keeps its key.
        assert_eq!(GUEST_KEY, "");
    }

    #[tokio::test]
    async fn a_second_file_of_one_name_does_not_replace_the_first() {
        let dir = std::env::temp_dir().join(format!("lumepeer-{:x}", rand::random::<u64>()));
        fs::create_dir_all(&dir).await.unwrap();
        let received = dir.join("received");
        for content in ["first", "second"] {
            fs::write(&received, content).await.unwrap();
            put(&received, &dir, "note.txt").await.unwrap();
        }
        let kept = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!(kept("note.txt"), "first");
        assert_eq!(kept("note (2).txt"), "second");
        fs::remove_dir_all(&dir).await.unwrap();
    }
}
