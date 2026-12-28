//! Lumepeer for a phone or a tablet: the guest (ADR 0202), and on Android the
//! phone itself for a guest at a computer (ADR 0212).
//!
//! What a guest does is in `lumepeer_guest::session`; what a person sees is
//! the page of the browser viewer (`apps/desktop/src/web`, ADR 0203). This is
//! the layer between the two, with the names `crates/webguest` has for a
//! browser, and `device` is what a page cannot do on a phone by itself.

#![warn(missing_docs)]

mod device;
#[cfg(any(target_os = "android", test))]
mod door;
mod files;
mod guest;
#[cfg(target_os = "android")]
#[allow(
    unsafe_code,
    reason = "the functions `Phone.kt` calls are C functions. See ADR 0212."
)]
mod host;
#[cfg(any(target_os = "android", test))]
mod orders;
mod passwords;

/// Runs the application until it is closed.
///
/// # Panics
/// If the system gives the application no window, there is nothing to run.
#[cfg_attr(
    mobile,
    allow(unsafe_code, reason = "the entry point a phone calls is a C function")
)]
#[cfg_attr(mobile, tauri::mobile_entry_point)]
#[allow(
    clippy::expect_used,
    reason = "without a window there is nobody to tell and nothing to go on with"
)]
pub fn run() {
    // Android and iOS keep what a program prints in the system's log.
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .init();
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(device::init())
        .manage(guest::Guests::default());
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    #[cfg(target_os = "android")]
    let builder = builder.manage(host::Host::default());
    let application = builder
        .invoke_handler(tauri::generate_handler![
            guest::connect,
            guest::next_event,
            guest::next_pictures,
            guest::next_sound,
            guest::send,
            guest::chat,
            guest::clipboard,
            guest::password,
            guest::forget_password,
            guest::offer_file,
            guest::file_part,
            guest::answer_file,
            guest::cancel_file,
            guest::leave,
            guest::network_changed,
            device::keep_awake,
            device::fullscreen,
            #[cfg(target_os = "android")]
            device::share_stop,
            #[cfg(target_os = "android")]
            device::touch_settings,
            #[cfg(target_os = "android")]
            device::send_link,
            #[cfg(target_os = "android")]
            host::share,
            #[cfg(target_os = "android")]
            host::share_state,
            #[cfg(target_os = "android")]
            host::share_answer,
            #[cfg(target_os = "android")]
            host::share_qr,
            #[cfg(target_os = "android")]
            host::share_renew,
        ])
        .build(tauri::generate_context!())
        .expect("the application window");
    #[cfg(target_os = "android")]
    application.run(|app, event| {
        if let tauri::RunEvent::Exit = event {
            host::goodbye(app);
        }
    });
    #[cfg(not(target_os = "android"))]
    application.run(|_, _| {});
}
