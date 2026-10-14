//! Keyboard (minifb) and gamepad (gilrs) -> the PSP's button mask; the gamepads themselves are
//! `basket_app::pads` (one port, every pad shared).
//!
//! [`PSP_BUTTONS`] describes the twelve buttons to the generic input code in sceCtrl's own bits
//! (pspctrl.h `PspCtrlButtons`, `kumquat_test::button_bit`): SELECT 0x1, START 0x8, UP 0x10,
//! RIGHT 0x20, DOWN 0x40, LEFT 0x80, L 0x100, R 0x200, TRIANGLE 0x1000, CIRCLE 0x2000, CROSS
//! 0x4000, SQUARE 0x8000, so the mask goes to `Kernel::buttons` unchanged. The live layouts are
//! `ui::input::KeyMap` and `ui::input::PadMap`; the tables here are their defaults. The PSP has
//! one shoulder button a side and no stick clicks; its analog nub is the gamepad's left stick
//! ([`nub`]).

use crate::ui::input::{ButtonSet, KeyMap, MenuRoles, PadMap};
use basket_app::pads::{STICK_DEADZONE, stick_to_dpad};
use gilrs::Button;
use minifb::Key;

pub const SELECT: u16 = 0x0001;
pub const START: u16 = 0x0008;
pub const UP: u16 = 0x0010;
pub const RIGHT: u16 = 0x0020;
pub const DOWN: u16 = 0x0040;
pub const LEFT: u16 = 0x0080;
pub const L: u16 = 0x0100;
pub const R: u16 = 0x0200;
pub const TRIANGLE: u16 = 0x1000;
pub const CIRCLE: u16 = 0x2000;
pub const CROSS: u16 = 0x4000;
pub const SQUARE: u16 = 0x8000;

/// Every button bit.
pub const ALL: u16 = SELECT | START | UP | RIGHT | DOWN | LEFT | L | R | TRIANGLE | CIRCLE | CROSS | SQUARE;

/// The names kumquat-test's input scripts use (`kumquat_test::button_bit`), in bit order.
pub const NAMES: [&str; 12] = ["SELECT", "START", "UP", "RIGHT", "DOWN", "LEFT", "L", "R", "TRIANGLE", "CIRCLE", "CROSS", "SQUARE"];

/// The console's buttons, ordered as the mask's bits, and the ones the menus use: CROSS confirms
/// (the American convention), CIRCLE backs out, L and R turn pages, START starts.
pub const PSP_BUTTONS: ButtonSet = ButtonSet {
    names: &NAMES,
    bits: &[SELECT, START, UP, RIGHT, DOWN, LEFT, L, R, TRIANGLE, CIRCLE, CROSS, SQUARE],
    roles: MenuRoles {
        up: UP,
        down: DOWN,
        left: LEFT,
        right: RIGHT,
        confirm: CROSS,
        back: CIRCLE,
        prev_page: L,
        next_page: R,
        start: START,
    },
};

/// The button bit of a button name, as the generic code wants it.
pub fn bit(name: &str) -> u16 {
    NAMES.iter().position(|n| n.eq_ignore_ascii_case(name)).map(|i| PSP_BUTTONS.bits[i]).unwrap_or(0)
}

pub fn default_keymap() -> KeyMap {
    KeyMap::new(PSP_BUTTONS, KEYBOARD_MAP)
}

pub fn default_padmap() -> PadMap {
    PadMap::new(PSP_BUTTONS, GAMEPAD_MAP)
}

/// Default keyboard layout, the face buttons by position as on the other fruits: X = CROSS
/// (confirm, where the Fruit Basket's A sits), Z = CIRCLE (back), S = TRIANGLE, A = SQUARE;
/// Q / W = L / R; Right Shift = SELECT, Enter = START; arrows.
pub const KEYBOARD_MAP: &[(Key, u16)] = &[
    (Key::RightShift, SELECT),
    (Key::Enter, START),
    (Key::Up, UP),
    (Key::Right, RIGHT),
    (Key::Down, DOWN),
    (Key::Left, LEFT),
    (Key::Q, L),
    (Key::W, R),
    (Key::S, TRIANGLE),
    (Key::Z, CIRCLE),
    (Key::X, CROSS),
    (Key::A, SQUARE),
];

/// Default gamepad layout by face position (the PlayStation's own: CROSS at the bottom, CIRCLE
/// on the right, TRIANGLE at the top, SQUARE on the left), L and R on the bumpers.
pub const GAMEPAD_MAP: &[(Button, u16)] = &[
    (Button::Select, SELECT),
    (Button::Start, START),
    (Button::DPadUp, UP),
    (Button::DPadRight, RIGHT),
    (Button::DPadDown, DOWN),
    (Button::DPadLeft, LEFT),
    (Button::LeftTrigger, L),
    (Button::RightTrigger, R),
    (Button::North, TRIANGLE),
    (Button::East, CIRCLE),
    (Button::South, CROSS),
    (Button::West, SQUARE),
];

/// How long SELECT+START must be held to open the pause menu from a pad.
pub const PAD_PAUSE_HOLD: std::time::Duration = std::time::Duration::from_secs(1);

/// The controller route to the pause menu (the Fruit Basket couch convention): the Guide button,
/// or SELECT+START held for [`PAD_PAUSE_HOLD`]. The hold fires once; both buttons must be
/// released before it can fire again. The game still sees them.
#[derive(Debug, Default)]
pub struct PadPause {
    held_since: Option<std::time::Instant>,
    fired: bool,
}

impl PadPause {
    /// `pad_pressed`: pad buttons that went down this frame; `mask`: the buttons held now. True
    /// when the pause menu should toggle.
    pub fn update(&mut self, pad_pressed: &[Button], mask: u16, now: std::time::Instant) -> bool {
        let combo = SELECT | START;
        let mut toggle = pad_pressed.contains(&Button::Mode);
        if mask & combo == combo {
            let since = *self.held_since.get_or_insert(now);
            if !self.fired && now.duration_since(since) >= PAD_PAUSE_HOLD {
                self.fired = true;
                toggle = true;
            }
        } else {
            self.held_since = None;
            self.fired = false;
        }
        toggle
    }
}

/// The game's mask: basket-app folds the left stick into the D-pad bits (the menus want that),
/// but on the PSP the stick is the analog nub, its own input, so the arrows it would press are
/// taken out. An arrow held on the D-pad in the same direction as the stick goes with them.
pub fn game_mask(mask: u16, axes: [i16; 4]) -> u16 {
    // back to gilrs's convention (+y up) for the fold
    let (x, y) = (axes[0] as f32 / 32767.0, -(axes[1] as f32) / 32767.0);
    mask & !stick_to_dpad(x, y, STICK_DEADZONE, &PSP_BUTTONS.roles)
}

/// A stick axis (-32768..32767, 0 = centre, basket-app's `Gamepads::axes`) as the nub's byte
/// (0..255, 128 = centre), as sceCtrl reports it.
pub fn axis_byte(v: i16) -> u8 {
    ((v >> 8) + 128) as u8
}

/// The analog nub from the left stick (`axes`: left X, left Y, right X, right Y, Y positive
/// down): (x, y), 0 = left / up, 255 = right / down.
pub fn nub(axes: [i16; 4]) -> (u8, u8) {
    (axis_byte(axes[0]), axis_byte(axes[1]))
}

/// The nub's keys (fixed, not rebindable): I up, J left, K down, L right, each a full push.
/// None is a button key or a hotkey.
pub const NUB_KEYS: [(Key, usize, i16); 4] = [(Key::I, 1, -32768), (Key::J, 0, -32768), (Key::K, 1, 32767), (Key::L, 0, 32767)];

/// The nub's axes (left X, left Y, Y positive down) from the keys held and the left stick: on
/// an axis where a nub key is held the keys win (opposite keys cancel to the centre), elsewhere
/// the stick's value stays.
pub fn nub_axes(down: &[Key], axes: [i16; 4]) -> [i16; 4] {
    let mut out = axes;
    for axis in 0..2 {
        let held: Vec<i16> = NUB_KEYS.iter().filter(|(k, a, _)| *a == axis && down.contains(k)).map(|(_, _, v)| *v).collect();
        match held.as_slice() {
            [] => {}
            [v] => out[axis] = *v,
            _ => out[axis] = 0,
        }
    }
    out
}

/// Drop simultaneous opposite directions (possible when keyboard and pad disagree); the
/// console cannot report them and some games misbehave.
pub fn sanitize(mask: u16) -> u16 {
    let mut m = mask & ALL;
    if m & (LEFT | RIGHT) == (LEFT | RIGHT) {
        m &= !(LEFT | RIGHT);
    }
    if m & (UP | DOWN) == (UP | DOWN) {
        m &= !(UP | DOWN);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROLES: &MenuRoles = &PSP_BUTTONS.roles;

    #[test]
    fn pad_pause_is_guide_or_a_one_second_select_start_hold() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let combo = SELECT | START;
        let mut p = PadPause::default();
        assert!(p.update(&[Button::Mode], 0, at(0)), "Guide toggles at once");
        assert!(!p.update(&[], 0, at(16)));
        assert!(!p.update(&[], combo, at(100)));
        assert!(!p.update(&[], combo | CROSS, at(1099)));
        assert!(p.update(&[], combo, at(1100)), "a 1 s hold fires");
        assert!(!p.update(&[], combo, at(3000)), "once per hold");
        assert!(!p.update(&[], START, at(3016)));
        assert!(!p.update(&[], combo, at(3600)));
        assert!(p.update(&[], combo, at(4600)), "release, then hold again");
    }

    #[test]
    fn the_set_is_scectrls_bits() {
        assert_eq!(PSP_BUTTONS.names.len(), PSP_BUTTONS.bits.len());
        for (n, b) in PSP_BUTTONS.names.iter().zip(PSP_BUTTONS.bits) {
            assert_eq!(bit(n), *b, "{n}");
            assert_eq!(kumquat_test::button_bit(n), Some(*b as u32), "{n}: as kumquat-test's input scripts name it");
        }
        assert!(PSP_BUTTONS.bits.windows(2).all(|w| w[0] < w[1]), "the mask's bit order");
        assert_eq!(PSP_BUTTONS.bits.iter().fold(0, |m, b| m | b), ALL);
        assert_eq!(ALL, 0xF3F9);
        assert_eq!(bit("nonsense"), 0);
    }

    #[test]
    fn default_maps_match_the_tables_and_never_take_a_hotkey() {
        let m = default_keymap();
        for (k, b) in [
            (Key::X, CROSS),
            (Key::Z, CIRCLE),
            (Key::S, TRIANGLE),
            (Key::A, SQUARE),
            (Key::Q, L),
            (Key::W, R),
            (Key::RightShift, SELECT),
            (Key::Enter, START),
        ] {
            assert_eq!(m.key_for(b), k);
        }
        assert_eq!(m.mask(|k| matches!(k, Key::X | Key::Left)), CROSS | LEFT);
        for k in &m.keys {
            assert!(!crate::debug_ui::HOTKEYS.iter().any(|(h, _)| h == k), "{k:?} is a hotkey");
        }
        let p = default_padmap();
        assert_eq!(
            (p.button_for(CROSS), p.button_for(CIRCLE), p.button_for(TRIANGLE), p.button_for(SQUARE)),
            (Button::South, Button::East, Button::North, Button::West)
        );
        assert_eq!((p.button_for(L), p.button_for(R)), (Button::LeftTrigger, Button::RightTrigger), "the bumpers");
        assert_eq!(p.mask(|b| matches!(b, Button::South | Button::DPadLeft)), CROSS | LEFT);
        // the menus: CROSS confirms, CIRCLE backs out, L/R page, START starts
        let acts = crate::ui::input::actions(&m, &[Key::X, Key::Z, Key::Q, Key::W, Key::Enter], &[Key::Up], 0, 0);
        use crate::ui::input::Action::*;
        assert_eq!(acts, vec![Up, Confirm, Back, PrevPage, NextPage, Start]);
    }

    #[test]
    fn stick_mapping() {
        assert_eq!(stick_to_dpad(0.0, 0.0, 0.5, ROLES), 0);
        assert_eq!(stick_to_dpad(1.0, 0.0, 0.5, ROLES), RIGHT);
        assert_eq!(stick_to_dpad(-0.6, 0.9, 0.5, ROLES), LEFT | UP);
        assert_eq!(stick_to_dpad(0.0, -1.0, 0.5, ROLES), DOWN);
    }

    #[test]
    fn the_stick_is_the_nub_not_the_d_pad() {
        let held = LEFT | CROSS;
        assert_eq!(game_mask(held, [-30000, 0, 0, 0]), CROSS, "the stick's LEFT goes");
        assert_eq!(game_mask(UP | CROSS, [0, -30000, 0, 0]), CROSS, "stick up (Y negative) was UP");
        assert_eq!(game_mask(held, [0, 0, -30000, 0]), held, "the right stick never folds");
        assert_eq!(game_mask(held, [-1000, 0, 0, 0]), held, "inside the deadzone the arrow is the D-pad's");
        assert_eq!(nub([0; 4]), (128, 128), "centred");
        assert_eq!(nub([-32768, 32767, 0, 0]), (0, 255), "full left, full down");
        assert_eq!(nub([32767, -32768, 0, 0]), (255, 0), "full right, full up");
    }

    #[test]
    fn nub_keys() {
        let stick = [1000, -2000, 5, 6];
        assert_eq!(nub_axes(&[], stick), stick, "no key: the stick");
        assert_eq!(nub(nub_axes(&[Key::J], stick)), (0, axis_byte(-2000)), "J: full left, Y stays the stick's");
        assert_eq!(nub(nub_axes(&[Key::I, Key::L], [0; 4])), (255, 0), "up and right");
        assert_eq!(nub(nub_axes(&[Key::K], [0; 4])), (128, 255), "down");
        assert_eq!(nub_axes(&[Key::J, Key::L], stick)[0], 0, "opposites cancel");
        let m = default_keymap();
        for (k, _, _) in NUB_KEYS {
            assert!(!m.keys.contains(&k), "{k:?} is a button key");
            assert!(!crate::debug_ui::HOTKEYS.iter().any(|(h, _)| *h == k), "{k:?} is a hotkey");
        }
    }

    #[test]
    fn sanitize_opposites() {
        assert_eq!(sanitize(LEFT | RIGHT | CROSS), CROSS);
        assert_eq!(sanitize(UP | DOWN | LEFT), LEFT);
        assert_eq!(sanitize(0xFFFF), ALL & !(LEFT | RIGHT | UP | DOWN));
    }
}
