//! Puts the install directory on this machine's `PATH`, so `lumepeer-cli` can
//! be called by its name, and takes it off again (ADR 0194).
//!
//! Here rather than in the installer's script: NSIS cuts a string at a fixed
//! length, and a `PATH` it read, cut and wrote back is a broken machine. This
//! binary already runs elevated at both of those moments.

#![allow(
    unsafe_code,
    reason = "telling running programs that the environment changed has no \
              safe binding; same justification standard as install.rs"
)]

use std::path::Path;

use winreg::RegKey;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ};
use winreg::types::{FromRegValue as _, ToRegValue as _};

/// Where Windows keeps the environment of every account.
const ENVIRONMENT: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

/// How long one window may take over the news, in milliseconds.
const BROADCAST_TIMEOUT_MS: u32 = 1_000;

/// Puts the directory of this program on the machine's `PATH`.
///
/// Only when that is inside Program Files, where nobody but an administrator
/// can write: any other directory there would let whoever can write to it
/// plant programs for every account. A build run out of its own tree is left
/// alone by the same rule.
///
/// # Errors
/// A description of what could not be read or written.
pub(crate) fn add() -> Result<(), String> {
    let Some(directory) = own_directory() else {
        return Ok(());
    };
    let protected = ["ProgramFiles", "ProgramW6432"]
        .iter()
        .filter_map(|name| machine_program_files(name))
        .any(|root| is_inside(&directory, &root));
    if !protected {
        return Ok(());
    }
    change(&RegKey::predef(HKEY_LOCAL_MACHINE), ENVIRONMENT, |path| {
        with(path, &directory)
    })
}

/// Takes the directory of this program off the machine's `PATH`.
///
/// # Errors
/// A description of what could not be read or written.
pub(crate) fn remove() -> Result<(), String> {
    let Some(directory) = own_directory() else {
        return Ok(());
    };
    change(&RegKey::predef(HKEY_LOCAL_MACHINE), ENVIRONMENT, |path| {
        without(path, &directory)
    })
}

fn own_directory() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let directory = exe.parent().and_then(Path::to_str)?;
    // A separator in it would make two entries of one.
    (!directory.contains(';')).then(|| directory.to_owned())
}

/// Program Files as the machine has it, not as this process's environment
/// says: whoever started it chose that.
fn machine_program_files(name: &str) -> Option<String> {
    let value = match name {
        "ProgramFiles" => "ProgramFilesDir",
        _ => "ProgramW6432Dir",
    };
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows\CurrentVersion")
        .and_then(|key| key.get_value(value))
        .ok()
}

fn is_inside(directory: &str, root: &str) -> bool {
    let (directory, root) = (directory.to_lowercase(), root.to_lowercase());
    let root = root.trim_end_matches('\\');
    !root.is_empty()
        && directory
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('\\') && rest.len() > 1)
}

fn is_entry(entry: &str, directory: &str) -> bool {
    entry
        .trim_matches('"')
        .trim_end_matches('\\')
        .eq_ignore_ascii_case(directory.trim_end_matches('\\'))
}

/// `path` with `directory` at its end, or `None` when it is there already. At
/// the end, so that it can shadow no program of the system.
fn with(path: &str, directory: &str) -> Option<String> {
    if path.split(';').any(|entry| is_entry(entry, directory)) {
        return None;
    }
    let separator = if path.is_empty() || path.ends_with(';') {
        ""
    } else {
        ";"
    };
    Some(format!("{path}{separator}{directory}"))
}

/// `path` without `directory`, or `None` when it is not there. Every other
/// entry stays as it was written.
fn without(path: &str, directory: &str) -> Option<String> {
    let kept: Vec<_> = path
        .split(';')
        .filter(|entry| !is_entry(entry, directory))
        .collect();
    (kept.len() != path.split(';').count()).then(|| kept.join(";"))
}

/// Writes the `Path` of `environment` back as `edit` made it, or leaves it
/// alone when `edit` has nothing to change.
fn change(
    root: &RegKey,
    environment: &str,
    edit: impl Fn(&str) -> Option<String>,
) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("cannot change the PATH of this machine: {error}");
    let key = root
        .open_subkey_with_flags(environment, KEY_READ | KEY_SET_VALUE)
        .map_err(failed)?;
    let raw = key.get_raw_value("Path").map_err(failed)?;
    if raw.vtype != REG_EXPAND_SZ && raw.vtype != REG_SZ {
        return Err("the PATH of this machine is not text; left alone".to_owned());
    }
    let path = String::from_reg_value(&raw).map_err(failed)?;
    let Some(changed) = edit(&path) else {
        return Ok(());
    };
    let mut value = changed.to_reg_value();
    // An expandable one holds `%SystemRoot%`, which plain text would not
    // expand any more.
    value.vtype = raw.vtype;
    key.set_raw_value("Path", &value).map_err(failed)?;
    announce();
    Ok(())
}

/// Tells Explorer, so that a terminal opened from now on has the new `PATH`.
fn announce() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };

    let what = lumepeer_service::wide("Environment");
    // SAFETY: `what` is a null-terminated wide string that outlives the call,
    // which waits for every window at most the time given.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(what.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            BROADCAST_TIMEOUT_MS,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: &str = r"C:\Program Files\Lumepeer";
    const SYSTEM: &str = r"%SystemRoot%\system32;%SystemRoot%;C:\Tools\";

    #[test]
    fn the_entry_goes_to_the_end_once_and_comes_off_again() {
        let added = with(SYSTEM, OURS).unwrap_or_default();
        assert_eq!(added, format!("{SYSTEM};{OURS}"));
        assert_eq!(with(&added, OURS), None, "an update adds no second one");
        assert_eq!(without(&added, OURS).as_deref(), Some(SYSTEM));
        assert_eq!(without(SYSTEM, OURS), None);
        assert_eq!(with("", OURS).as_deref(), Some(OURS));
        assert_eq!(with("a;", OURS), Some(format!("a;{OURS}")));
    }

    /// In the registry, on a key of the test's own: the kind of the value and
    /// its `%SystemRoot%` have to survive, or every program on the machine
    /// loses its `PATH`.
    #[test]
    fn an_expandable_path_stays_one() -> Result<(), String> {
        let text = |error: std::io::Error| error.to_string();
        let root = RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        let name = format!(r"Software\lumepeer-path-test-{}", std::process::id());
        let (key, _) = root.create_subkey(&name).map_err(text)?;
        let mut value = SYSTEM.to_reg_value();
        value.vtype = REG_EXPAND_SZ;
        key.set_raw_value("Path", &value).map_err(text)?;

        let added = change(&root, &name, |path| with(path, OURS));
        let after_add = key.get_raw_value("Path");
        let removed = change(&root, &name, |path| without(path, OURS));
        let after_remove = key.get_raw_value("Path");
        root.delete_subkey_all(&name).map_err(text)?;

        added?;
        removed?;
        let after_add = after_add.map_err(text)?;
        assert_eq!(after_add.vtype, REG_EXPAND_SZ);
        assert_eq!(
            String::from_reg_value(&after_add).map_err(text)?,
            format!("{SYSTEM};{OURS}")
        );
        let after_remove = after_remove.map_err(text)?;
        assert_eq!(after_remove.vtype, REG_EXPAND_SZ);
        assert_eq!(after_remove.bytes, value.bytes, "byte for byte");
        Ok(())
    }

    #[test]
    fn the_entry_is_known_however_it_was_written() {
        for written in [
            r"c:\program files\lumepeer",
            r"C:\Program Files\Lumepeer\",
            r#""C:\Program Files\Lumepeer""#,
        ] {
            let path = format!("{written};C:\\Tools");
            assert_eq!(with(&path, OURS), None, "{written}");
            assert_eq!(without(&path, OURS).as_deref(), Some(r"C:\Tools"));
        }
        let other = r"C:\Program Files\Lumepeer Tools";
        assert_eq!(without(other, OURS), None);
    }

    #[test]
    fn only_a_directory_inside_program_files_counts() {
        let root = r"C:\Program Files";
        assert!(is_inside(OURS, root));
        assert!(is_inside(r"c:\PROGRAM FILES\x", r"C:\Program Files\"));
        for outside in [
            root,
            r"C:\Program Files\",
            r"C:\Program Files Mine\x",
            r"C:\Users\me\lumepeer\target\debug",
        ] {
            assert!(!is_inside(outside, root), "{outside}");
        }
        assert!(!is_inside(OURS, ""));
    }
}
