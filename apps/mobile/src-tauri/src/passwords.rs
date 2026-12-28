//! The device passwords of hosts, where the person asked to have one kept
//! (ADR 0217): the phone's half of what ADR 0044 is for the desktop.
//!
//! A kept password never reaches the page again. When its host asks, it is
//! answered here, and the page hears of the question only if there is nothing
//! to answer it with.

use std::fmt;

use lumepeer_core::protocol::UnattendedRejection;
use lumepeer_guest::session::Event;

/// Which password the host was given last, until it has answered.
#[derive(Default)]
pub(crate) enum Given {
    /// None, or one nobody asked to have kept.
    #[default]
    Nothing,
    /// The one kept here.
    Kept,
    /// One just typed, to be kept if it is right.
    Typed(String),
}

impl fmt::Debug for Given {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Nothing => "Nothing",
            Self::Kept => "Kept",
            Self::Typed(_) => "Typed(..)",
        })
    }
}

/// What an event asks of the kept passwords.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Then {
    /// Answer the host with the kept password, if there is one.
    Answer,
    /// Keep this one: the host took it.
    Keep(String),
    /// Forget the kept one: the host no longer takes it.
    Forget,
    /// Nothing.
    Pass,
}

/// What to do about `event`, `given` being what the host has to judge.
pub(crate) fn after(event: &Event, given: &mut Given) -> Then {
    match event {
        // A code cannot be kept, so the person is asked for both.
        Event::PasswordAsked {
            code_required: false,
        } => Then::Answer,
        Event::Granted(_) => match std::mem::take(given) {
            Given::Typed(password) => Then::Keep(password),
            Given::Kept | Given::Nothing => Then::Pass,
        },
        Event::PasswordRefused(reason) => {
            let was = std::mem::take(given);
            // Any other refusal says nothing about the password.
            if matches!(
                (was, reason),
                (Given::Kept, UnattendedRejection::BadPassword)
            ) {
                Then::Forget
            } else {
                Then::Pass
            }
        }
        Event::PasswordWithheld => {
            *given = Given::Nothing;
            Then::Pass
        }
        _ => Then::Pass,
    }
}

#[cfg(test)]
mod tests {
    use lumepeer_core::consent::Role;

    use super::*;

    const REFUSED: Event = Event::PasswordRefused(UnattendedRejection::BadPassword);
    const GRANTED: Event = Event::Granted(Role::FullControl);

    fn typed() -> Given {
        Given::Typed("correct horse".to_owned())
    }

    #[test]
    fn a_typed_password_is_kept_once_the_host_has_taken_it() {
        let mut given = typed();
        assert_eq!(
            after(&GRANTED, &mut given),
            Then::Keep("correct horse".to_owned())
        );
        // A session that resumed is granted again, and there is nothing new.
        assert_eq!(after(&GRANTED, &mut given), Then::Pass);
    }

    #[test]
    fn a_wrong_password_is_not_kept() {
        let mut given = typed();
        assert_eq!(after(&REFUSED, &mut given), Then::Pass);
        assert_eq!(after(&GRANTED, &mut given), Then::Pass);
    }

    #[test]
    fn a_kept_password_goes_only_when_it_is_wrong() {
        assert_eq!(after(&REFUSED, &mut Given::Kept), Then::Forget);
        let locked = Event::PasswordRefused(UnattendedRejection::LockedOut { remaining_secs: 9 });
        assert_eq!(after(&locked, &mut Given::Kept), Then::Pass);
    }

    #[test]
    fn a_host_that_wants_a_code_too_is_answered_by_the_person() {
        let asked = |code_required| Event::PasswordAsked { code_required };
        assert_eq!(after(&asked(false), &mut Given::Nothing), Then::Answer);
        assert_eq!(after(&asked(true), &mut Given::Nothing), Then::Pass);
    }

    #[test]
    fn a_password_does_not_reach_the_log() {
        assert!(!format!("{:?}", typed()).contains("horse"));
    }
}
