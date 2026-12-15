//! The donation pages (ADR 0186).
//!
//! Lumepeer is free; the About section offers two places to support it. The
//! pages open in the person's own browser, never in a window of this app,
//! and which address each one is belongs to this file alone.

use std::process::{Command, Stdio};

/// A donation page the UI can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DonatePage {
    /// GitHub Sponsors.
    GithubSponsors,
    /// Buy Me a Coffee.
    BuyMeACoffee,
}

impl DonatePage {
    /// The page's address. No query string: `explorer.exe` would not take one.
    const fn url(self) -> &'static str {
        match self {
            Self::GithubSponsors => "https://github.com/sponsors/insigmo",
            Self::BuyMeACoffee => "https://buymeacoffee.com/insigmo",
        }
    }
}

/// Opens `page` in the default browser.
///
/// # Errors
/// When the desktop's own way of opening an address could not be started.
pub fn open(page: DonatePage) -> std::io::Result<()> {
    let mut child = opener()
        .arg(page.url())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Reaped off this thread, so no zombie is left behind on Unix.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Explorer hands the address to the running shell, so the browser starts as
/// the signed-in person even from an elevated client.
#[cfg(target_os = "windows")]
fn opener() -> Command {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Command::new(std::path::Path::new(&windows).join("explorer.exe"))
}

#[cfg(target_os = "macos")]
fn opener() -> Command {
    Command::new("/usr/bin/open")
}

#[cfg(target_os = "linux")]
fn opener() -> Command {
    Command::new("xdg-open")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// The names the UI sends are the ones this decodes, and nothing else is
    /// a page: an address from the webview is refused.
    #[test]
    fn only_the_two_pages_decode() {
        let page = |name: &str| serde_json::from_value::<DonatePage>(name.into());
        assert_eq!(
            page("github_sponsors").unwrap().url(),
            "https://github.com/sponsors/insigmo"
        );
        assert_eq!(
            page("buy_me_a_coffee").unwrap().url(),
            "https://buymeacoffee.com/insigmo"
        );
        assert!(page("https://example.invalid").is_err());
    }
}
