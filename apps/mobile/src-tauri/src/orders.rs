//! What a guest's mouse and keyboard mean on a phone (ADR 0212).
//!
//! A phone has neither, so each event becomes an order for the accessibility
//! service: a finger, a system button, a key or some text. One order is one
//! line of words, read by `Orders.kt`.

use lumepeer_core::protocol::{
    InputDetail, InputEventPayload, MODIFIER_ALT, MODIFIER_CTRL, MODIFIER_META, MODIFIER_SHIFT,
    POINTER_BUTTON_LOGICAL_BASE,
};

const LEFT: u32 = POINTER_BUTTON_LOGICAL_BASE;
const MIDDLE: u32 = POINTER_BUTTON_LOGICAL_BASE + 1;
const RIGHT: u32 = POINTER_BUTTON_LOGICAL_BASE + 2;

// `NAMED_KEYS` of `view-window.ts`.
const ESCAPE: u32 = 0x1b;
const SHIFT: u32 = 0xe010;
const META: u32 = 0xe013;
const CONTEXT_MENU: u32 = 0xe015;
/// Everything from here to the end of the private use area is a name.
const NAMED_FIRST: u32 = 0xe000;
const NAMED_LAST: u32 = 0xf8ff;

/// `KeyEvent.META_*_ON`, with the left key of each pair.
const ANDROID_SHIFT: u32 = 0x1 | 0x40;
const ANDROID_ALT: u32 = 0x2 | 0x10;
const ANDROID_CTRL: u32 = 0x1000 | 0x2000;

/// `KeyEvent.KEYCODE_*` for the keys that go by name.
const NAMED: [(u32, u32); 12] = [
    (0x08, 67),
    (0x09, 61),
    (0x0d, 66),
    (0x7f, 112),
    (0xe000, 21),
    (0xe001, 19),
    (0xe002, 22),
    (0xe003, 20),
    (0xe004, 122),
    (0xe005, 123),
    (0xe006, 92),
    (0xe007, 93),
];

/// The evdev codes of the letter keys, in the order of the alphabet, which is
/// the order of Android's own codes.
const LETTERS: [u32; 26] = [
    30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45,
    21, 44,
];
/// `KEYCODE_A`.
const ANDROID_A: u32 = 29;

/// Turns a guest's events into orders.
#[derive(Debug, Default)]
pub(crate) struct Orders {
    /// Where the guest's pointer is, in 0..=65535 of the screen each way.
    at: (u16, u16),
    /// Whether the left button is down: the finger is on the screen.
    touching: bool,
    /// Whether the Windows or Command key went down and nothing else since.
    meta_alone: bool,
}

impl Orders {
    /// The order `event` is, or `None` if a phone has nothing like it.
    pub(crate) fn of(&mut self, event: &InputEventPayload) -> Option<String> {
        match event.detail {
            InputDetail::PointerMove { x, y } => {
                self.at = (x, y);
                self.touching.then(|| format!("move {x} {y}"))
            }
            // Two fingers apart or together: a guest's Ctrl and wheel zoom
            // its own window and never get here.
            InputDetail::Wheel { dy, .. } if event.modifiers & MODIFIER_ALT != 0 => {
                let (x, y) = self.at;
                (!self.touching && dy != 0).then(|| format!("pinch {x} {y} {dy}"))
            }
            InputDetail::Wheel { dx, dy } => {
                let (x, y) = self.at;
                (!self.touching).then(|| format!("scroll {x} {y} {dx} {dy}"))
            }
            InputDetail::Press => self.pressed(event),
            InputDetail::Release => self.released(event),
        }
    }

    fn pressed(&mut self, event: &InputEventPayload) -> Option<String> {
        self.meta_alone = event.logical == META;
        let (x, y) = self.at;
        match event.logical {
            LEFT => {
                self.touching = true;
                Some(format!("down {x} {y}"))
            }
            RIGHT | ESCAPE => Some("back".to_owned()),
            MIDDLE => Some("home".to_owned()),
            CONTEXT_MENU => Some("recents".to_owned()),
            // As on a computer, Alt and Tab go to another application.
            0x09 if event.modifiers & MODIFIER_ALT != 0 => Some("recents".to_owned()),
            SHIFT..=META => None,
            _ => key(event),
        }
    }

    fn released(&mut self, event: &InputEventPayload) -> Option<String> {
        let (x, y) = self.at;
        match event.logical {
            LEFT if std::mem::take(&mut self.touching) => Some(format!("up {x} {y}")),
            // Only now: held down, it is the beginning of a chord.
            META if std::mem::take(&mut self.meta_alone) => Some("home".to_owned()),
            _ => None,
        }
    }

    /// Lifts the finger of a guest that left with it on the screen.
    pub(crate) fn let_go(&mut self) -> Option<String> {
        let (x, y) = self.at;
        std::mem::take(&mut self.touching).then(|| format!("up {x} {y}"))
    }
}

/// A key or some text.
fn key(event: &InputEventPayload) -> Option<String> {
    let held = event.modifiers;
    let meta = [
        (MODIFIER_SHIFT, ANDROID_SHIFT),
        (MODIFIER_ALT, ANDROID_ALT),
        // A Mac's own shortcuts are made with Command.
        (MODIFIER_CTRL | MODIFIER_META, ANDROID_CTRL),
    ]
    .into_iter()
    .filter(|(theirs, _)| held & theirs != 0)
    .fold(0, |bits, (_, ours)| bits | ours);
    if let Some((_, code)) = NAMED.iter().find(|(name, _)| *name == event.logical) {
        return Some(format!("key {code} {meta}"));
    }
    if held & (MODIFIER_CTRL | MODIFIER_META) != 0 {
        // By the key and not by what a layout has on it (ADR 0065).
        let letter = LETTERS.iter().position(|code| *code == event.scancode)?;
        let code = ANDROID_A + u32::try_from(letter).ok()?;
        return Some(format!("key {code} {meta}"));
    }
    if (NAMED_FIRST..=NAMED_LAST).contains(&event.logical) {
        return None;
    }
    let character = char::from_u32(event.logical).filter(|typed| !typed.is_control())?;
    Some(format!("text {character}"))
}

/// The size the screen is drawn at for a guest: no side over `longest`, both
/// even, as an encoder needs them, and otherwise in the shape of the screen.
/// Any other shape has black bars, and the guest's finger lands beside.
pub(crate) fn drawn_size(width: u32, height: u32, longest: u32) -> (u32, u32) {
    let long = width.max(height).max(1);
    let side = |pixels: u32| {
        let pixels = if long > longest {
            u64::from(pixels) * u64::from(longest) / u64::from(long)
        } else {
            u64::from(pixels)
        };
        (u32::try_from(pixels).unwrap_or(longest) / 2 * 2).max(2)
    };
    (side(width), side(height))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn event(
        logical: u32,
        scancode: u32,
        modifiers: u32,
        detail: InputDetail,
    ) -> InputEventPayload {
        InputEventPayload {
            logical,
            scancode,
            modifiers,
            detail,
        }
    }

    /// The orders a run of events makes, one line each.
    fn orders(events: impl IntoIterator<Item = InputEventPayload>) -> String {
        let mut orders = Orders::default();
        let lines: Vec<String> = events
            .into_iter()
            .filter_map(|event| orders.of(&event))
            .collect();
        lines.join("\n")
    }

    fn typed(character: char, scancode: u32, modifiers: u32) -> String {
        orders([event(
            u32::from(character),
            scancode,
            modifiers,
            InputDetail::Press,
        )])
    }

    #[test]
    fn a_mouse_is_a_finger_while_its_button_is_down() {
        let to = |x, y| event(0, 0, 0, InputDetail::PointerMove { x, y });
        assert_eq!(
            orders([
                to(1, 2),
                event(LEFT, 0, 0, InputDetail::Press),
                to(3, 4),
                event(0, 0, 0, InputDetail::Wheel { dx: 0, dy: 100 }),
                event(LEFT, 0, 0, InputDetail::Release),
                to(5, 6),
                event(0, 0, 0, InputDetail::Wheel { dx: 0, dy: -100 }),
            ]),
            "down 1 2\nmove 3 4\nup 3 4\nscroll 5 6 0 -100"
        );
    }

    #[test]
    fn the_wheel_with_alt_is_two_fingers() {
        assert_eq!(
            orders([
                event(0, 0, 0, InputDetail::PointerMove { x: 7, y: 8 }),
                event(0, 0, MODIFIER_ALT, InputDetail::Wheel { dx: 0, dy: 100 }),
                // Sideways there is nothing to do with two fingers.
                event(0, 0, MODIFIER_ALT, InputDetail::Wheel { dx: 100, dy: 0 }),
            ]),
            "pinch 7 8 100"
        );
    }

    #[test]
    fn a_guest_that_leaves_lifts_its_finger_once() {
        let mut orders = Orders::default();
        orders.of(&event(LEFT, 0, 0, InputDetail::Press));
        assert_eq!(orders.let_go().unwrap(), "up 0 0");
        assert_eq!(orders.let_go(), None);
    }

    #[test]
    fn the_buttons_a_phone_has_are_on_the_mouse_and_the_keyboard() {
        for (logical, modifiers, order) in [
            (RIGHT, 0, "back"),
            (ESCAPE, 0, "back"),
            (MIDDLE, 0, "home"),
            (CONTEXT_MENU, 0, "recents"),
            (0x09, MODIFIER_ALT, "recents"),
        ] {
            assert_eq!(
                orders([
                    event(logical, 0, modifiers, InputDetail::Press),
                    event(logical, 0, modifiers, InputDetail::Release),
                ]),
                order
            );
        }
    }

    #[test]
    fn the_windows_key_goes_home_unless_it_was_part_of_a_chord() {
        let meta = |detail| event(META, 125, 0, detail);
        assert_eq!(
            orders([meta(InputDetail::Press), meta(InputDetail::Release)]),
            "home"
        );
        assert_eq!(
            orders([
                meta(InputDetail::Press),
                event(u32::from('c'), 46, MODIFIER_META, InputDetail::Press),
                meta(InputDetail::Release),
            ]),
            "key 31 12288"
        );
    }

    #[test]
    fn text_goes_as_text_and_a_shortcut_as_a_key() {
        assert_eq!(typed('a', 30, 0), "text a");
        assert_eq!(typed('Ж', 39, MODIFIER_SHIFT), "text Ж");
        assert_eq!(typed(' ', 57, 0), "text  ");
        assert_eq!(typed('👍', 0, 0), "text 👍");
        // Ctrl+C of a Russian layout.
        assert_eq!(typed('с', 46, MODIFIER_CTRL), "key 31 12288");
        assert_eq!(typed('z', 44, MODIFIER_CTRL), "key 54 12288");
        // A shortcut whose key is not known is not typed as a letter.
        assert_eq!(typed('с', 0, MODIFIER_CTRL), "");
    }

    #[test]
    fn keys_without_a_letter_go_by_their_android_codes() {
        let press = |logical, modifiers| orders([event(logical, 0, modifiers, InputDetail::Press)]);
        assert_eq!(press(0x08, 0), "key 67 0");
        assert_eq!(press(0x0d, 0), "key 66 0");
        assert_eq!(press(0xe000, MODIFIER_SHIFT), "key 21 65");
        // A modifier by itself, and a key a phone does not have.
        assert_eq!(press(SHIFT, 0), "");
        assert_eq!(press(0xe016, 0), "");
    }

    #[test]
    fn the_screen_is_drawn_no_larger_than_asked_and_keeps_its_shape() {
        assert_eq!(drawn_size(1344, 2992, 1920), (862, 1920));
        assert_eq!(drawn_size(2992, 1344, 1920), (1920, 862));
        assert_eq!(drawn_size(1080, 1920, 1920), (1080, 1920));
        assert_eq!(drawn_size(720, 1280, 1920), (720, 1280));
        assert_eq!(drawn_size(0, 0, 1920), (2, 2));
    }
}
