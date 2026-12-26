//! Who may be at this phone and for how long they may wait (ADR 0212).
//!
//! The host asks about every guest and this decides what it is told: one guest
//! at a time, nobody without a yes said during this showing, a no for whoever
//! nobody answers, and input only while something here performs it.

use std::time::{Duration, Instant};

use lumepeer_core::constants::CONSENT_DIALOG_TIMEOUT_SECS;
use serde::Deserialize;

/// How long a guest waits for the person before the answer is no.
const PATIENCE: Duration = Duration::from_secs(CONSENT_DIALOG_TIMEOUT_SECS);

/// Does `what` before the application ends, but for no longer than `limit`.
/// `None` if that was not enough. The thread of the window calls it, which is not
/// one of the runtime's.
pub(crate) fn before_the_end<T>(limit: Duration, what: impl Future<Output = T>) -> Option<T> {
    // The clock of a timeout has to be made inside: outside of the runtime there
    // is none, and that ended the process before a guest was told anything.
    tauri::async_runtime::block_on(async { tokio::time::timeout(limit, what).await.ok() })
}

/// What a person says to a guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Answer {
    /// See the screen and use the phone.
    Control,
    /// See the screen.
    View,
    /// Neither. Ends a session that is on.
    No,
}

/// A session of the host, as far as the door is concerned.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Visitor<'a> {
    pub label: &'a str,
    /// Whether nobody has answered it yet.
    pub waiting: bool,
    /// Whether it came for the screen, and not for a terminal.
    pub screen: bool,
    /// Whether its input is let through.
    pub input: bool,
}

/// What a look at the sessions comes to.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Look {
    /// Which of them is the guest of this phone.
    pub guest: Option<usize>,
    /// What to tell the host, by label.
    pub say: Vec<(String, Answer)>,
}

/// What the person has said so far.
#[derive(Debug)]
pub(crate) struct Door {
    /// The guest waiting for an answer, and since when.
    asked: Option<(String, Instant)>,
    /// The guest let in, and with which answer.
    allowed: Option<(String, Answer)>,
}

impl Door {
    /// Before anybody came.
    pub(crate) const fn new() -> Self {
        Self {
            asked: None,
            allowed: None,
        }
    }

    /// The person answered. Returns what the host is told: with nothing here
    /// to perform a guest's input, it only gets the picture for now.
    pub(crate) fn answer(&mut self, label: &str, answer: Answer, touch: bool) -> Answer {
        self.allowed = (answer != Answer::No).then(|| (label.to_owned(), answer));
        if answer == Answer::Control && !touch {
            Answer::View
        } else {
            answer
        }
    }

    /// Whose session has to end for this answer: with one guest at a time, that
    /// of a guest let in before, whose link is down and who could come back.
    pub(crate) fn replaced(&self, label: &str, answer: Answer) -> Option<String> {
        self.allowed
            .as_ref()
            .filter(|(allowed, _)| answer != Answer::No && allowed != label)
            .map(|(allowed, _)| allowed.clone())
    }

    /// Whether the person let this guest in, during this showing.
    fn let_in(&self, label: &str) -> bool {
        self.allowed
            .as_ref()
            .is_some_and(|(allowed, _)| allowed == label)
    }

    /// Whether the person let this guest use the phone.
    pub(crate) fn control(&self, label: &str) -> bool {
        self.allowed
            .as_ref()
            .is_some_and(|(allowed, answer)| allowed == label && *answer == Answer::Control)
    }

    /// Looks at the sessions there are. `shown` is whether the screen is, and
    /// `touch` whether the accessibility service is on.
    pub(crate) fn look(
        &mut self,
        visitors: &[Visitor<'_>],
        shown: bool,
        touch: bool,
        now: Instant,
    ) -> Look {
        if !shown {
            *self = Self::new();
        }
        let guest = visitors
            .iter()
            .enumerate()
            .filter(|(_, visitor)| {
                shown && visitor.screen && (visitor.waiting || self.let_in(visitor.label))
            })
            // Whoever is in already, then whoever asked first.
            .min_by_key(|(_, visitor)| visitor.waiting)
            .filter(|(_, visitor)| {
                if !visitor.waiting {
                    self.asked = None;
                    return true;
                }
                let since = match self.asked.take() {
                    Some((label, since)) if label == visitor.label => since,
                    _ => now,
                };
                let patient = now.duration_since(since) < PATIENCE;
                self.asked = patient.then(|| (visitor.label.to_owned(), since));
                patient
            })
            .map(|(at, _)| at);
        if guest.is_none() {
            self.asked = None;
        }
        let say = visitors
            .iter()
            .enumerate()
            .filter_map(|(at, visitor)| {
                let answer = if Some(at) != guest {
                    Answer::No
                } else if visitor.waiting {
                    return None;
                } else {
                    match (visitor.input, touch && self.control(visitor.label)) {
                        (false, true) => Answer::Control,
                        (true, false) => Answer::View,
                        _ => return None,
                    }
                };
                Some((visitor.label.to_owned(), answer))
            })
            .collect();
        Look { guest, say }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASKS: Visitor<'_> = Visitor {
        label: "a",
        waiting: true,
        screen: true,
        input: false,
    };
    const WATCHES: Visitor<'_> = Visitor {
        waiting: false,
        ..ASKS
    };
    const USES: Visitor<'_> = Visitor {
        input: true,
        ..WATCHES
    };

    fn told(label: &str, answer: Answer) -> Vec<(String, Answer)> {
        vec![(label.to_owned(), answer)]
    }

    #[test]
    fn a_guest_is_told_goodbye_from_the_thread_of_the_window() {
        let said = before_the_end(Duration::from_secs(5), async {
            tokio::time::sleep(Duration::from_millis(1)).await;
            true
        });
        assert_eq!(said, Some(true));
    }

    #[test]
    fn the_end_does_not_wait_for_a_guest_for_ever() {
        let said = before_the_end(Duration::from_millis(1), std::future::pending::<()>());
        assert_eq!(said, None);
    }

    #[test]
    fn whoever_nobody_answers_for_a_minute_is_refused() {
        let mut door = Door::new();
        let start = Instant::now();
        let first = door.look(&[ASKS], true, true, start);
        assert_eq!((first.guest, first.say.len()), (Some(0), 0));
        let late = door.look(&[ASKS], true, true, start + PATIENCE);
        assert_eq!((late.guest, late.say), (None, told("a", Answer::No)));
        // The one after it has a minute of its own.
        let next = Visitor { label: "b", ..ASKS };
        let look = door.look(&[next], true, true, start + PATIENCE);
        assert_eq!((look.guest, look.say.len()), (Some(0), 0));
    }

    #[test]
    fn the_minute_begins_again_for_a_guest_that_went_and_came_back() {
        let mut door = Door::new();
        let start = Instant::now();
        door.look(&[ASKS], true, true, start);
        door.look(&[], true, true, start + PATIENCE / 2);
        let look = door.look(&[ASKS], true, true, start + PATIENCE);
        assert_eq!(look.guest, Some(0));
    }

    #[test]
    fn one_guest_at_a_time_and_whoever_is_in_comes_first() {
        let mut door = Door::new();
        door.answer("a", Answer::Control, true);
        let other = Visitor { label: "b", ..ASKS };
        let look = door.look(&[other, USES], true, true, Instant::now());
        assert_eq!((look.guest, look.say), (Some(1), told("b", Answer::No)));
    }

    #[test]
    fn a_terminal_is_never_let_in() {
        let shell = Visitor {
            screen: false,
            ..ASKS
        };
        let look = Door::new().look(&[shell], true, true, Instant::now());
        assert_eq!((look.guest, look.say), (None, told("a", Answer::No)));
    }

    #[test]
    fn nobody_stays_once_the_screen_is_not_shown() {
        let mut door = Door::new();
        door.answer("a", Answer::Control, true);
        let look = door.look(&[USES], false, true, Instant::now());
        assert_eq!((look.guest, look.say), (None, told("a", Answer::No)));
    }

    #[test]
    fn a_yes_does_not_outlive_the_showing_it_was_said_in() {
        let mut door = Door::new();
        door.answer("a", Answer::Control, true);
        // Its link was down when the showing ended, so there was nobody to
        // send away. It comes back to its session in the next one.
        door.look(&[], false, true, Instant::now());
        let look = door.look(&[USES], true, true, Instant::now());
        assert_eq!((look.guest, look.say), (None, told("a", Answer::No)));
    }

    #[test]
    fn a_guest_whose_link_dropped_comes_back_without_a_question() {
        let mut door = Door::new();
        door.answer("a", Answer::Control, true);
        door.look(&[], true, true, Instant::now());
        let look = door.look(&[USES], true, true, Instant::now());
        assert_eq!((look.guest, look.say.len()), (Some(0), 0));
    }

    #[test]
    fn letting_another_in_ends_the_session_of_one_whose_link_is_down() {
        let mut door = Door::new();
        door.answer("a", Answer::Control, true);
        assert_eq!(door.replaced("a", Answer::View), None);
        assert_eq!(door.replaced("b", Answer::No), None);
        assert_eq!(door.replaced("b", Answer::Control), Some("a".to_owned()));
        assert_eq!(door.replaced("b", Answer::View), Some("a".to_owned()));
        assert_eq!(Door::new().replaced("b", Answer::View), None);
    }

    #[test]
    fn input_follows_the_accessibility_service_and_the_answer() {
        let mut door = Door::new();
        assert_eq!(door.answer("a", Answer::Control, false), Answer::View);
        assert!(door.control("a"));
        let now = Instant::now();
        assert_eq!(door.look(&[WATCHES], true, false, now).say, vec![]);
        // Switched on in the middle of the session, and off again.
        let on = door.look(&[WATCHES], true, true, now);
        assert_eq!((on.guest, on.say), (Some(0), told("a", Answer::Control)));
        let off = door.look(&[USES], true, false, now);
        assert_eq!((off.guest, off.say), (Some(0), told("a", Answer::View)));
        // Somebody let in to look stays with that.
        assert_eq!(door.answer("a", Answer::View, true), Answer::View);
        assert_eq!(door.look(&[WATCHES], true, true, now).say, vec![]);
    }
}
