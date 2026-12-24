//! Files the page holds, on their way to the host.
//!
//! The system's file picker hands what a person chose to the page, so the
//! page reads it: this side asks for one part at a time and waits for it.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use data_encoding::BASE64;
use lumepeer_guest::Pending;
use lumepeer_guest::files::FileSource;
use serde::Serialize;
use tauri::ipc::Channel;
use tokio::sync::oneshot;

/// A part of a file the page is asked for.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Wanted {
    /// What `file_part` answers this with.
    ticket: u64,
    offset: u64,
    max: usize,
}

/// The parts asked for and not handed over yet.
#[derive(Debug, Clone, Default)]
pub(crate) struct Parts(Arc<Mutex<Waiting>>);

#[derive(Debug, Default)]
struct Waiting {
    last_ticket: u64,
    askers: HashMap<u64, oneshot::Sender<Option<Vec<u8>>>>,
}

impl Parts {
    fn ask(&self) -> (u64, oneshot::Receiver<Option<Vec<u8>>>) {
        let (asker, part) = oneshot::channel();
        let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.last_ticket += 1;
        let ticket = waiting.last_ticket;
        // An asker that is gone, its file cancelled, is not waited for.
        waiting.askers.retain(|_, asker| !asker.is_closed());
        waiting.askers.insert(ticket, asker);
        (ticket, part)
    }

    /// Gives `part`, in base64, to whoever asked with `ticket`.
    pub(crate) fn hand_over(&self, ticket: u64, part: Option<String>) {
        let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(asker) = waiting.askers.remove(&ticket) {
            let bytes = part.and_then(|part| BASE64.decode(part.as_bytes()).ok());
            let _ = asker.send(bytes);
        }
    }
}

/// A file somebody picked on the page.
pub(crate) struct PageFile {
    page: Channel<Wanted>,
    parts: Parts,
}

impl PageFile {
    pub(crate) const fn new(page: Channel<Wanted>, parts: Parts) -> Self {
        Self { page, parts }
    }
}

impl FileSource for PageFile {
    fn read(&mut self, offset: u64, max: usize) -> Pending<'_, io::Result<Vec<u8>>> {
        Box::pin(async move {
            let (ticket, part) = self.parts.ask();
            self.page
                .send(Wanted {
                    ticket,
                    offset,
                    max,
                })
                .map_err(io::Error::other)?;
            part.await
                .ok()
                .flatten()
                .ok_or_else(|| io::Error::other("the page cannot read the file"))
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[tokio::test]
    async fn a_part_reaches_the_one_who_asked_for_it() {
        let parts = Parts::default();
        let (first, one) = parts.ask();
        let (second, two) = parts.ask();
        parts.hand_over(second, Some(BASE64.encode(b"two")));
        parts.hand_over(first, Some(BASE64.encode(b"one")));
        assert_eq!(one.await.unwrap().unwrap(), b"one");
        assert_eq!(two.await.unwrap().unwrap(), b"two");
    }

    /// A page that cannot read the file says so, and so does one that answers
    /// with something else than base64: neither is an empty, that is finished,
    /// file.
    #[tokio::test]
    async fn an_unreadable_part_is_not_an_empty_one() {
        let parts = Parts::default();
        for answer in [None, Some("*".to_owned())] {
            let (ticket, part) = parts.ask();
            parts.hand_over(ticket, answer);
            assert_eq!(part.await.unwrap(), None);
        }
    }
}
