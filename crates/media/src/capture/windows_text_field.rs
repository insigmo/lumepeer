//! Whether the keyboard focus is in a field that takes text, from UI Automation
//! (ADR 0211).

use lumepeer_core::constants::TEXT_FIELD_ANSWER_MS;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::VT_BOOL;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationValuePattern, UIA_EditControlTypeId, UIA_IsReadOnlyAttributeId, UIA_TextPatternId,
    UIA_ValuePatternId,
};
use windows::core::Interface;

/// The COM apartment of the thread asking: left again when it is dropped.
struct Apartment;

impl Apartment {
    fn enter() -> Option<Self> {
        // SAFETY: a plain call for the current thread. Balanced by `drop`, and
        // only when it succeeded.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .is_ok()
            .then_some(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances the one successful `CoInitializeEx` of `enter`.
        unsafe { CoUninitialize() };
    }
}

/// `None` when nothing has the focus, or whatever has it does not answer.
pub(super) fn focused() -> Option<bool> {
    let _apartment = Apartment::enter()?;
    match ask() {
        Ok(focused) => Some(focused),
        Err(error) => {
            tracing::debug!(%error, "nothing says what has the focus");
            None
        }
    }
}

fn ask() -> windows::core::Result<bool> {
    // SAFETY: an in-process class of the system, asked for by its own
    // interface, on a thread inside an apartment.
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }?;
    let bounded: IUIAutomation2 = automation.cast()?;
    // SAFETY: plain setters on an interface held here. An application that
    // hangs must not hold this thread for the default 20 seconds.
    unsafe {
        bounded.SetConnectionTimeout(TEXT_FIELD_ANSWER_MS)?;
        bounded.SetTransactionTimeout(TEXT_FIELD_ANSWER_MS)?;
    }
    // SAFETY: returns an element of its own, or an error.
    let element = unsafe { automation.GetFocusedElement() }?;
    takes_text(&element)
}

/// Whether typing into `element` would put text there.
///
/// By what it can do and not by what it is called: a search box is a combo box,
/// a terminal a document, and a page that only shows text is a document too.
fn takes_text(element: &IUIAutomationElement) -> windows::core::Result<bool> {
    // SAFETY: plain queries of an element held here; each returns a value or an
    // interface of its own, or an error.
    unsafe {
        if !element.CurrentIsEnabled()?.as_bool() {
            return Ok(false);
        }
        let text: Option<IUIAutomationTextPattern> =
            element.GetCurrentPatternAs(UIA_TextPatternId).ok();
        if text.is_none() && element.CurrentControlType()? != UIA_EditControlTypeId {
            return Ok(false);
        }
        if let Ok(value) =
            element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        {
            return Ok(!value.CurrentIsReadOnly()?.as_bool());
        }
        let Some(text) = text else {
            return Ok(true);
        };
        // An editor with no value of its own, such as a word processor's page:
        // its text says whether it may be changed.
        let read_only = text
            .DocumentRange()?
            .GetAttributeValue(UIA_IsReadOnlyAttributeId)?;
        Ok(read_only.vt() == VT_BOOL && !bool::try_from(&read_only)?)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    /// Says what it sees for `LUMEPEER_WATCH_SECS` seconds while somebody, or
    /// a script, moves the focus about.
    #[test]
    #[ignore = "watches the focus of the real desktop"]
    fn watches_the_focus() {
        let secs = std::env::var("LUMEPEER_WATCH_SECS")
            .ok()
            .and_then(|secs| secs.parse().ok())
            .unwrap_or(20);
        let start = Instant::now();
        let mut last = None;
        while start.elapsed() < Duration::from_secs(secs) {
            let asked = Instant::now();
            let seen = super::focused();
            if last != Some(seen) {
                println!(
                    "{:>6} ms: {seen:?} after {} ms",
                    start.elapsed().as_millis(),
                    asked.elapsed().as_millis()
                );
                last = Some(seen);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
