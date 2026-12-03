//! Host crate for the integration tests of design doc §17.1.
//!
//! Everything under test lives in `tests/`, in the `/tests/integration` path
//! the repository layout of §6 prescribes. The library only holds what more
//! than one of those test binaries needs: finding another package's binary
//! and refusing one that this tree did not build.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test support: a failed assumption must fail the calling test"
)]

use std::path::{Path, PathBuf};

/// Path of the workspace binary `name`, built into the same target directory
/// as the calling test, with the platform's suffix.
///
/// Nothing in `cargo test -p lumepeer-integration-tests` builds a binary of
/// another package: only `cargo build -p <package>` (or `--workspace`) does,
/// so whatever an older tree left there is what would run. A test that then
/// returns early because the binary is missing, or quietly drives an old one,
/// reports `ok` and proves nothing — every broker test did exactly that on
/// Windows until the suffix was added. So a missing or stale binary panics
/// here, naming the command that fixes it.
///
/// # Panics
/// When the binary is missing, or older than a source file it was built from.
#[must_use]
pub fn built_binary(name: &str, package: &str) -> PathBuf {
    // The test binary lives in target/<profile>/deps/, the others one level up.
    let mut path = std::env::current_exe().expect("the test binary has a path");
    path.pop();
    path.pop();
    path.push(name);
    if let Err(why) = binary_is_current(&path) {
        panic!("{why} — rebuild it: cargo build -p {package}");
    }
    path.with_extension(std::env::consts::EXE_EXTENSION)
}

/// Whether the binary at `path` (no extension) was built from the sources it
/// would be built from now.
///
/// Cargo writes the list of local files a binary was built from next to it,
/// as `<name>.d`. The binary is current when it exists and none of those
/// files is missing or newer than it — the same mtime rule cargo applies when
/// it decides whether to rebuild, so a binary this calls stale is one `cargo
/// build` would rebuild, and never one it would leave alone.
///
/// # Errors
/// Why the binary cannot be trusted to be this tree's.
pub fn binary_is_current(path: &Path) -> Result<(), String> {
    let binary = path.with_extension(std::env::consts::EXE_EXTENSION);
    let built = std::fs::metadata(&binary)
        .and_then(|meta| meta.modified())
        .map_err(|e| format!("no binary at {} ({e})", binary.display()))?;
    let dep_info = path.with_extension("d");
    let listing = std::fs::read_to_string(&dep_info).map_err(|e| {
        format!(
            "cannot tell what the binary at {} was built from: {} ({e})",
            binary.display(),
            dep_info.display()
        )
    })?;
    for source in dep_info_sources(&listing) {
        let changed = std::fs::metadata(&source)
            .and_then(|meta| meta.modified())
            .map_err(|_| {
                format!(
                    "the binary at {} was built from {}, which no longer exists",
                    binary.display(),
                    source.display()
                )
            })?;
        if changed > built {
            return Err(format!(
                "the binary at {} is older than {}, so it is not this tree's",
                binary.display(),
                source.display()
            ));
        }
    }
    Ok(())
}

/// The prerequisites of a Makefile-style dep-info file: everything after the
/// first `": "` (the colon of a Windows drive letter is followed by `\`, not a
/// space), split on whitespace, with `\ ` standing for a space in a path.
#[must_use]
pub fn dep_info_sources(listing: &str) -> Vec<PathBuf> {
    let Some((_, prerequisites)) = listing.split_once(": ") else {
        return Vec::new();
    };
    let mut sources = Vec::new();
    let mut current = String::new();
    let mut chars = prerequisites.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&' ') => {
                current.push(' ');
                chars.next();
            }
            c if c.is_whitespace() => {
                if !current.is_empty() {
                    sources.push(PathBuf::from(std::mem::take(&mut current)));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        sources.push(PathBuf::from(current));
    }
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dep_info_keeps_escaped_spaces_and_windows_drive_letters() {
        let listing = "C:\\t\\debug\\x.exe: C:\\src\\a.rs C:\\my\\ dir\\b.rs\n\n/u/c.rs";
        assert_eq!(
            dep_info_sources(listing),
            vec![
                PathBuf::from("C:\\src\\a.rs"),
                PathBuf::from("C:\\my dir\\b.rs"),
                PathBuf::from("/u/c.rs"),
            ]
        );
    }

    #[test]
    fn dep_info_without_a_rule_lists_nothing() {
        assert!(dep_info_sources("").is_empty());
        assert!(dep_info_sources("just-a-target").is_empty());
    }

    #[test]
    fn a_missing_binary_is_not_current() {
        let dir = std::env::temp_dir().join(format!("lp-it-missing-{}", std::process::id()));
        let why = binary_is_current(&dir.join("nothing-here")).unwrap_err();
        assert!(why.starts_with("no binary at"), "{why}");
    }
}
