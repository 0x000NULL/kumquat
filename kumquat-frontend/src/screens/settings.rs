//! Screen 04, Settings: an open instruction manual, two paper pages per spread
//! (Strawberry's `docs/gui/SCREENS.md`, mockup `04-settings.png`).
//!
//! Spread 0 holds Controls (left: the handheld, `assets/drawings/controller-controls.svg`, with a
//! keycap per button for the keyboard and one for the gamepad layout every pad shares; the
//! analog nub is the gamepad's left stick) and Screen & sound (right: picture size, Integer /
//! Fill, volume), spread 1 System (library folders, the memory stick, sound and timing), spread
//! 2 Saves (where things go, rewind, resume). The screen edits the
//! [`Settings`] it is given (and the live keyboard, pad and hotkey maps) and reports
//! [`SettingsOutcome::Changed`] after every edit so the app can persist and re-apply them.
//!
//! The app builds a [`SettingsCtx`] for every `update` and `render` call. While
//! `ctx.rebinding` is true after `update` (waiting for a key, or typing a path) the app must not
//! treat key presses as hotkeys.

use crate::debug_ui::{Hotkey, HotkeyMap};
use crate::input::bit;
use crate::settings::{AudioMode, FfLimit, Pacing, PictureSize, ResumeMode, ScreenFit, Settings};
use crate::ui::canvas::{Canvas, Clip, round_rect_path, segs_to_path};
use crate::ui::drawings::{self, Drawing, Geometry};
use crate::ui::input::{Action, KeyMap, PadMap, UiInput, bindable, key_name, pad_button_name};
use crate::ui::text::Style;
use crate::ui::tokens::{PAPER, Palette, component as c, font as f, layout as l};
use crate::ui::widgets::{self, mix};
use gilrs::Button;
use minifb::Key;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tiny_skia::Transform;

/// What the screen needs from the app for one `update` / `render` call.
pub struct SettingsCtx<'a> {
    pub settings: &'a mut Settings,
    /// The keyboard.
    pub keymap: &'a mut KeyMap,
    pub padmap: &'a mut PadMap,
    pub hotkeys: &'a mut HotkeyMap,
    /// Output device names for the System spread (the app lists them with cpal).
    pub audio_devices: &'a [String],
    /// The memory stick's folder (`ms0:`), for the Saves spread.
    pub stick: &'a Path,
    /// Out: true while the screen waits for a key (rebinding) or a typed path, so the app does
    /// not treat key presses as hotkeys.
    pub rebinding: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsOutcome {
    None,
    /// Something changed: the app persists the settings and re-applies them.
    Changed,
    Back,
    /// Show this folder in the file manager (`explorer`).
    OpenFolder(PathBuf),
}

const SPREADS: usize = 3;
const TABS: [&str; SPREADS] = ["Controls · Screen & sound", "System", "Saves"];
/// How long a swapped keycap flashes.
const FLASH: Duration = Duration::from_millis(250);

/// What a keycap rebinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    /// The keyboard key of a button (`input::PSP_BUTTONS` bit).
    Button(u16),
    /// The gamepad button of a button (one layout for every pad).
    Pad(u16),
    Hot(Hotkey),
    FastForward,
}

/// A focusable thing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Key(Target),
    Picture,
    Fit,
    FfLimit,
    Volume,
    Folder(usize),
    AddFolder,
    Device,
    Audio,
    Pacing,
    OpenFolder,
    Rewind,
    Resume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitKind {
    /// Keycap, button or text field.
    Activate,
    Option(usize),
    Ruler,
    Remove,
}

#[derive(Clone, Copy, Debug, Default)]
struct R {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl R {
    fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }
}

#[derive(Clone, Copy, Debug)]
struct Hit {
    r: R,
    item: Item,
    kind: HitKind,
    page: usize,
}

struct TextEdit {
    item: Item,
    buf: String,
}

/// Hotkeys shown under "Emulator keys", in focus order (left column, then right).
const HOT_LEFT: [(Hotkey, &str); 5] = [
    (Hotkey::Pause, "Pause"),
    (Hotkey::FrameStep, "Advance one frame"),
    (Hotkey::Screenshot, "Screenshot"),
    (Hotkey::SaveStates, "Save states"),
    (Hotkey::Rewind, "Rewind (hold)"),
];
const HOT_RIGHT: [(Hotkey, &str); 4] =
    [(Hotkey::SaveState, "Save state"), (Hotkey::LoadState, "Load state"), (Hotkey::Reset, "Reset"), (Hotkey::FullScreen, "Full screen")];

/// The handheld's buttons in focus order: the left-hand callout L, the right-hand R, TRIANGLE,
/// CIRCLE, CROSS, SQUARE, the D-pad, then START and SELECT. (The analog nub is the gamepad's
/// left stick; it has no binding.)
fn button_order() -> [u16; 12] {
    ["L", "R", "TRIANGLE", "CIRCLE", "CROSS", "SQUARE", "UP", "DOWN", "LEFT", "RIGHT", "START", "SELECT"].map(bit)
}

pub struct SettingsScreen {
    spread: usize,
    focus: [usize; SPREADS],
    waiting: Option<Target>,
    flash: Vec<(Target, Instant)>,
    text: Option<TextEdit>,
    /// Folder of the game being played, for "Open folder".
    game_dir: Option<PathBuf>,
    figure: Drawing,
    // layout of the last render (hit testing, scrolling)
    hits: Vec<Hit>,
    tab_rects: [R; SPREADS],
    page_rects: [R; 2],
    scroll: [f32; 2],
    content_h: [f32; 2],
    cur_focus: Option<Item>,
    focus_rect: Option<(usize, R)>,
    ensure_visible: bool,
    last_mouse: (f32, f32),
}

impl Default for SettingsScreen {
    fn default() -> Self {
        Self::new()
    }
}

fn hot_key(hk: &HotkeyMap, h: Hotkey) -> Option<Key> {
    // Esc also pauses; the keycap shows the rebindable key
    hk.keys.iter().find(|(k, x)| *x == h && *k != Key::Escape).map(|(k, _)| *k).or_else(|| hk.key_for(h))
}

/// What the keycap of `t` prints.
fn target_label(t: Target, ctx: &SettingsCtx) -> String {
    match t {
        Target::Button(bit) => key_name(ctx.keymap.key_for(bit)),
        Target::Pad(bit) => pad_button_name(ctx.padmap.button_for(bit)).to_string(),
        Target::Hot(h) => hot_key(ctx.hotkeys, h).map(key_name).unwrap_or_else(|| "?".into()),
        Target::FastForward => key_name(ctx.hotkeys.fast_forward),
    }
}

/// Bind a hotkey; a key used by another hotkey (or fast-forward) is swapped. Returns whether
/// anything changed and the partner of a swap.
fn bind_hot(hk: &mut HotkeyMap, h: Hotkey, key: Key) -> (bool, Option<Target>) {
    let Some(i) = hk.keys.iter().position(|(k, x)| *x == h && *k != Key::Escape) else {
        hk.keys.push((key, h));
        return (true, None);
    };
    let old = hk.keys[i].0;
    if old == key {
        return (false, None);
    }
    let mut partner = None;
    if let Some(j) = hk.keys.iter().position(|(k, x)| *k == key && *x != h) {
        partner = Some(Target::Hot(hk.keys[j].1));
        hk.keys[j].0 = old;
    } else if hk.fast_forward == key {
        partner = Some(Target::FastForward);
        hk.fast_forward = old;
    }
    hk.keys[i].0 = key;
    (true, partner)
}

fn bind_fast_forward(hk: &mut HotkeyMap, key: Key) -> (bool, Option<Target>) {
    let old = hk.fast_forward;
    if old == key {
        return (false, None);
    }
    let mut partner = None;
    if let Some(j) = hk.keys.iter().position(|(k, _)| *k == key) {
        partner = Some(Target::Hot(hk.keys[j].1));
        hk.keys[j].0 = old;
    }
    hk.fast_forward = key;
    (true, partner)
}

fn option_labels(item: Item, ctx: &SettingsCtx) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    match item {
        Item::Picture => s(&["1×", "2×", "3×", "4×", "5×", "6×", "Largest that fits"]),
        Item::Fit => s(&["Integer", "Fill"]),
        Item::FfLimit => s(&["2×", "4×", "No limit"]),
        Item::Audio => s(&["On", "Muted", "Off"]),
        Item::Pacing => s(&["Audio-clocked", "Wall clock"]),
        Item::Rewind => s(&["Off", "5 s", "10 s"]),
        Item::Resume => s(&["Ask", "Always", "Off"]),
        Item::Device => {
            let mut v = vec!["Default".to_string()];
            v.extend(ctx.audio_devices.iter().cloned());
            if let Some(d) = &ctx.settings.audio_device
                && !ctx.audio_devices.contains(d)
            {
                v.push(format!("{d} (not found)"));
            }
            v
        }
        _ => Vec::new(),
    }
}

fn option_selected(item: Item, ctx: &SettingsCtx) -> Option<usize> {
    let st = &*ctx.settings;
    match item {
        Item::Picture => match st.picture {
            PictureSize::Fixed(n) if (1..=6).contains(&n) => Some(n as usize - 1),
            PictureSize::Fixed(_) => None,
            PictureSize::Largest => Some(6),
        },
        Item::Fit => Some(st.screen as usize),
        Item::FfLimit => Some(st.ff_limit as usize),
        Item::Audio => Some(st.audio as usize),
        Item::Pacing => Some(st.pacing as usize),
        Item::Rewind => [0, 5, 10].iter().position(|&n| n == st.rewind_seconds),
        Item::Resume => Some(st.resume as usize),
        Item::Device => match &st.audio_device {
            None => Some(0),
            Some(d) => Some(ctx.audio_devices.iter().position(|x| x == d).unwrap_or(ctx.audio_devices.len()) + 1),
        },
        _ => None,
    }
}

impl SettingsScreen {
    pub fn new() -> Self {
        SettingsScreen {
            spread: 0,
            focus: [0; SPREADS],
            waiting: None,
            flash: Vec::new(),
            text: None,
            game_dir: None,
            figure: drawings::parse(crate::brand::CONTROLLER_CONTROLS),
            hits: Vec::new(),
            tab_rects: [R::default(); SPREADS],
            page_rects: [R::default(); 2],
            scroll: [0.0; 2],
            content_h: [0.0; 2],
            cur_focus: None,
            focus_rect: None,
            ensure_visible: false,
            last_mouse: (-1.0, -1.0),
        }
    }

    /// Folder of the game being played (target of "Open folder"); `None` without a game.
    pub fn set_game_dir(&mut self, dir: Option<PathBuf>) {
        self.game_dir = dir;
    }

    /// Current spread (0 = Controls and Screen & sound, 1 = System, 2 = Saves).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn spread(&self) -> usize {
        self.spread
    }

    /// Forget any half-finished rebinding or typing (the app leaves the screen).
    pub fn reset(&mut self) {
        self.waiting = None;
        self.text = None;
        self.flash.clear();
    }

    // --- focus ---------------------------------------------------------------------------------

    fn items(&self, ctx: &SettingsCtx) -> Vec<Item> {
        let st = &*ctx.settings;
        match self.spread {
            0 => {
                // each button: its keyboard keycap, then its pad keycap
                let mut v: Vec<Item> =
                    button_order().iter().flat_map(|b| [Item::Key(Target::Button(*b)), Item::Key(Target::Pad(*b))]).collect();
                v.push(Item::Key(Target::FastForward));
                v.extend(HOT_LEFT.iter().map(|(h, _)| Item::Key(Target::Hot(*h))));
                v.extend(HOT_RIGHT.iter().map(|(h, _)| Item::Key(Target::Hot(*h))));
                v.extend([Item::Picture, Item::Fit, Item::Volume]);
                v
            }
            1 => {
                let mut v: Vec<Item> = (0..st.library_folders.len()).map(Item::Folder).collect();
                v.extend([Item::AddFolder, Item::Device, Item::Audio, Item::Pacing, Item::FfLimit]);
                v
            }
            _ => vec![Item::OpenFolder, Item::Rewind, Item::Resume],
        }
    }

    fn current_item(&self, ctx: &SettingsCtx) -> Option<Item> {
        let items = self.items(ctx);
        items.get(self.focus[self.spread].min(items.len().saturating_sub(1))).copied()
    }

    fn focus_on(&mut self, ctx: &SettingsCtx, item: Item) {
        if let Some(i) = self.items(ctx).iter().position(|x| *x == item)
            && self.focus[self.spread] != i
        {
            self.focus[self.spread] = i;
            self.ensure_visible = true;
        }
    }

    /// Open on spread `n` (0 Controls, 1 System, 2 Saves).
    pub fn show_spread(&mut self, n: usize) {
        self.set_spread(n);
    }

    fn set_spread(&mut self, n: usize) {
        let n = n.min(SPREADS - 1);
        if n != self.spread {
            self.spread = n;
            self.waiting = None;
            self.text = None;
            self.scroll = [0.0; 2];
            self.hits.clear();
        }
    }

    // --- editing -------------------------------------------------------------------------------

    fn flash_targets(&mut self, a: Target, b: Option<Target>) {
        let now = Instant::now();
        self.flash.push((a, now));
        if let Some(b) = b {
            self.flash.push((b, now));
        }
    }

    /// Bind `key` to `t`. Returns whether anything changed.
    fn bind(&mut self, t: Target, key: Key, ctx: &mut SettingsCtx) -> bool {
        match t {
            Target::Button(bit) => {
                let km = &mut *ctx.keymap;
                if km.key_for(bit) == key {
                    return false;
                }
                let swapped = km.rebind(bit, key);
                if let Some(other) = swapped {
                    self.flash_targets(t, Some(Target::Button(other)));
                }
                ctx.settings.from_keymap(ctx.keymap);
                true
            }
            Target::Pad(_) => false,
            Target::Hot(h) => {
                let (changed, partner) = bind_hot(ctx.hotkeys, h, key);
                if partner.is_some() {
                    self.flash_targets(t, partner);
                }
                if changed {
                    ctx.settings.from_hotkeys(ctx.hotkeys);
                }
                changed
            }
            Target::FastForward => {
                let (changed, partner) = bind_fast_forward(ctx.hotkeys, key);
                if partner.is_some() {
                    self.flash_targets(t, partner);
                }
                if changed {
                    ctx.settings.from_hotkeys(ctx.hotkeys);
                }
                changed
            }
        }
    }

    /// Bind pad `button` to the button of `t` (a `Target::Pad`). Returns whether anything
    /// changed.
    fn bind_pad(&mut self, t: Target, button: Button, ctx: &mut SettingsCtx) -> bool {
        let Target::Pad(bit) = t else { return false };
        if ctx.padmap.button_for(bit) == button {
            return false;
        }
        if let Some(other) = ctx.padmap.rebind(bit, button) {
            self.flash_targets(t, Some(Target::Pad(other)));
        }
        ctx.settings.from_padmap(ctx.padmap);
        true
    }

    /// Select option `i` of an option row. Returns whether the setting changed.
    fn set_option(&mut self, item: Item, i: usize, ctx: &mut SettingsCtx) -> bool {
        let before = ctx.settings.clone();
        let st = &mut *ctx.settings;
        match item {
            Item::Picture => st.picture = if i < 6 { PictureSize::Fixed(i as u32 + 1) } else { PictureSize::Largest },
            Item::Fit => st.screen = [ScreenFit::Integer, ScreenFit::Fill][i.min(1)],
            Item::FfLimit => st.ff_limit = [FfLimit::X2, FfLimit::X4, FfLimit::Unlimited][i.min(2)],
            Item::Audio => st.audio = [AudioMode::On, AudioMode::Muted, AudioMode::Off][i.min(2)],
            Item::Pacing => st.pacing = [Pacing::AudioClocked, Pacing::WallClock][i.min(1)],
            Item::Rewind => st.rewind_seconds = [0, 5, 10][i.min(2)],
            Item::Resume => st.resume = [ResumeMode::Ask, ResumeMode::Always, ResumeMode::Off][i.min(2)],
            Item::Device => {
                if i == 0 {
                    st.audio_device = None;
                } else if let Some(d) = ctx.audio_devices.get(i - 1) {
                    st.audio_device = Some(d.clone());
                }
            }
            _ => {}
        }
        *ctx.settings != before
    }

    /// Left/Right on an option row (`dir` = -1 / +1, clamped) or Confirm (`cycle`, wraps).
    fn step_option(&mut self, item: Item, dir: i32, cycle: bool, ctx: &mut SettingsCtx) -> bool {
        let n = option_labels(item, ctx).len();
        if n == 0 {
            return false;
        }
        let next = match option_selected(item, ctx) {
            Some(cur) if cycle => (cur + 1) % n,
            Some(cur) => (cur as i32 + dir).clamp(0, n as i32 - 1) as usize,
            None => {
                if dir < 0 {
                    n - 1
                } else {
                    0
                }
            }
        };
        self.set_option(item, next, ctx)
    }

    fn set_volume(&mut self, v: i32, ctx: &mut SettingsCtx) -> bool {
        let v = v.clamp(0, 10) as u8;
        let changed = ctx.settings.volume != v;
        ctx.settings.volume = v;
        changed
    }

    fn remove_folder(&mut self, i: usize, ctx: &mut SettingsCtx) -> bool {
        if i >= ctx.settings.library_folders.len() {
            return false;
        }
        ctx.settings.library_folders.remove(i);
        let n = self.items(ctx).len();
        self.focus[self.spread] = self.focus[self.spread].min(n.saturating_sub(1));
        true
    }

    fn start_text(&mut self, item: Item) {
        self.text = Some(TextEdit { item, buf: String::new() });
    }

    /// Finish typing. Returns whether a setting changed.
    fn commit_text(&mut self, ctx: &mut SettingsCtx) -> bool {
        let Some(te) = self.text.take() else { return false };
        let path = te.buf.trim().trim_matches('"').trim().to_string();
        match te.item {
            Item::AddFolder => {
                if path.is_empty() {
                    return false;
                }
                let p = PathBuf::from(path);
                if ctx.settings.library_folders.contains(&p) {
                    return false;
                }
                ctx.settings.library_folders.push(p);
                // stay on the field, which moved down one row
                if let Some(i) = self.items(ctx).iter().position(|x| *x == Item::AddFolder) {
                    self.focus[self.spread] = i;
                }
                true
            }
            _ => false,
        }
    }

    fn open_folder_target(&self, ctx: &SettingsCtx) -> Option<PathBuf> {
        self.game_dir.clone().or_else(|| ctx.settings.library_folders.first().cloned())
    }

    /// Do what Confirm (or a click) does on `item`.
    fn activate(&mut self, item: Item, ctx: &mut SettingsCtx) -> SettingsOutcome {
        match item {
            Item::Key(t) => {
                self.waiting = Some(t);
                SettingsOutcome::None
            }
            Item::AddFolder => {
                self.start_text(item);
                SettingsOutcome::None
            }
            Item::OpenFolder => match self.open_folder_target(ctx) {
                Some(p) => SettingsOutcome::OpenFolder(p),
                None => SettingsOutcome::None,
            },
            Item::Volume | Item::Folder(_) => SettingsOutcome::None,
            _ => changed(self.step_option(item, 1, true, ctx)),
        }
    }

    // --- input ---------------------------------------------------------------------------------

    /// React to this frame's input.
    pub fn update(&mut self, input: &UiInput, ctx: &mut SettingsCtx) -> SettingsOutcome {
        let now = Instant::now();
        self.flash.retain(|(_, at)| now.duration_since(*at) < FLASH);
        let out = self.update_inner(input, ctx);
        ctx.rebinding = self.waiting.is_some() || self.text.is_some();
        out
    }

    fn update_inner(&mut self, input: &UiInput, ctx: &mut SettingsCtx) -> SettingsOutcome {
        // waiting for the new key
        if let Some(t) = self.waiting {
            if input.clicked {
                self.waiting = None; // the click is handled below like any other
            } else {
                if input.pressed.contains(&Key::Escape) {
                    self.waiting = None;
                    return SettingsOutcome::None;
                }
                if let Target::Pad(_) = t {
                    // a pad keycap takes the next pad button; keyboard keys are not candidates
                    if let Some(&b) = input.pad_buttons.first() {
                        self.waiting = None;
                        return changed(self.bind_pad(t, b, ctx));
                    }
                } else if let Some(&k) = input.pressed.iter().find(|k| bindable(**k)) {
                    self.waiting = None;
                    return changed(self.bind(t, k, ctx));
                }
                return SettingsOutcome::None;
            }
        }
        // typing a path
        if self.text.is_some() {
            if input.clicked {
                let c = self.commit_text(ctx);
                let o = self.handle_click(input, ctx);
                return if o == SettingsOutcome::None { changed(c) } else { o };
            }
            if input.pressed(Key::Escape) {
                self.text = None;
                return SettingsOutcome::None;
            }
            if input.pressed(Key::Enter) || input.pressed(Key::NumPadEnter) {
                return changed(self.commit_text(ctx));
            }
            if let Some(te) = &mut self.text {
                if input.repeated(Key::Backspace) {
                    te.buf.pop();
                }
                te.buf.extend(input.chars.iter().filter(|c| !c.is_control()));
            }
            return SettingsOutcome::None;
        }

        // pointer: hover moves the focus, the wheel scrolls the page under it
        if input.mouse != self.last_mouse {
            self.last_mouse = input.mouse;
            let hovered =
                self.hits.iter().rev().find(|h| h.r.contains(input.mouse) && self.page_rects[h.page].contains(input.mouse)).map(|h| h.item);
            if let Some(item) = hovered {
                self.focus_on(ctx, item);
            }
        }
        if input.wheel != 0.0
            && let Some(p) = (0..2).find(|&p| self.page_rects[p].contains(input.mouse))
        {
            let max = (self.content_h[p] - (self.page_rects[p].h - 34.0)).max(0.0);
            self.scroll[p] = (self.scroll[p] - input.wheel * 30.0).clamp(0.0, max);
        }

        if input.clicked {
            let o = self.handle_click(input, ctx);
            if o != SettingsOutcome::None {
                return o;
            }
        }
        if input.pressed(Key::Escape) {
            return SettingsOutcome::Back;
        }

        let mut did_change = false;
        for a in &input.actions {
            let item = self.current_item(ctx);
            match a {
                Action::Back => return SettingsOutcome::Back,
                Action::NextPage => self.set_spread(self.spread + 1),
                Action::PrevPage => self.set_spread(self.spread.saturating_sub(1)),
                Action::Up | Action::Down => {
                    let n = self.items(ctx).len();
                    let f = &mut self.focus[self.spread];
                    let before = *f;
                    *f = if *a == Action::Up { f.saturating_sub(1) } else { (*f + 1).min(n.saturating_sub(1)) };
                    self.ensure_visible |= *f != before;
                }
                Action::Left | Action::Right => {
                    let dir = if *a == Action::Left { -1 } else { 1 };
                    match item {
                        Some(Item::Volume) => did_change |= self.set_volume(ctx.settings.volume as i32 + dir, ctx),
                        Some(it) if !option_labels(it, ctx).is_empty() => did_change |= self.step_option(it, dir, false, ctx),
                        _ => {}
                    }
                }
                Action::Confirm => {
                    if let Some(it) = item {
                        match self.activate(it, ctx) {
                            SettingsOutcome::None => {}
                            SettingsOutcome::Changed => did_change = true,
                            o => return o,
                        }
                        if self.waiting.is_some() || self.text.is_some() {
                            return changed(did_change);
                        }
                    }
                }
                Action::Start => {}
            }
        }
        if input.pressed(Key::Delete)
            && let Some(Item::Folder(i)) = self.current_item(ctx)
        {
            did_change |= self.remove_folder(i, ctx);
        }
        changed(did_change)
    }

    fn handle_click(&mut self, input: &UiInput, ctx: &mut SettingsCtx) -> SettingsOutcome {
        let m = input.mouse;
        if let Some(i) = self.tab_rects.iter().position(|r| r.contains(m)) {
            self.set_spread(i);
            return SettingsOutcome::None;
        }
        let Some(hit) = self.hits.iter().rev().find(|h| h.r.contains(m) && self.page_rects[h.page].contains(m)).copied() else {
            return SettingsOutcome::None;
        };
        self.focus_on(ctx, hit.item);
        match hit.kind {
            HitKind::Activate => self.activate(hit.item, ctx),
            HitKind::Option(i) => changed(self.set_option(hit.item, i, ctx)),
            HitKind::Ruler => {
                let v = ((m.0 - hit.r.x) / hit.r.w * 10.0).round() as i32;
                changed(self.set_volume(v, ctx))
            }
            HitKind::Remove => match hit.item {
                Item::Folder(i) => changed(self.remove_folder(i, ctx)),
                _ => SettingsOutcome::None,
            },
        }
    }
}

fn changed(b: bool) -> SettingsOutcome {
    if b { SettingsOutcome::Changed } else { SettingsOutcome::None }
}

// --- drawing -----------------------------------------------------------------------------------

/// The pad's line art, scaled by `s` about (x, y). At 1x this is `Canvas::drawing`.
fn draw_figure(cv: &mut Canvas, d: &Drawing, x: f32, y: f32, s: f32) {
    if (s - 1.0).abs() < 1e-3 {
        cv.drawing(d, x, y);
        return;
    }
    let t = Transform::from_row(s, 0.0, 0.0, s, x, y);
    for sh in &d.shapes {
        let path = match &sh.geom {
            Geometry::Rect { x, y, w, h, rx } => round_rect_path(*x, *y, *w, *h, [*rx; 4]),
            Geometry::Circle { cx, cy, r } => tiny_skia::PathBuilder::from_circle(*cx, *cy, *r),
            Geometry::Path(segs) => segs_to_path(segs),
        };
        let Some(path) = path else { continue };
        if let Some(fill) = sh.fill {
            cv.fill_path(&path, fill, t);
        }
        if let Some(st) = sh.stroke {
            cv.stroke_path(&path, sh.stroke_width, st, sh.round_cap, t);
        }
    }
}

/// `widgets::ruler` with whole-pixel ticks. The shared one puts 1 px ticks on half-pixel
/// positions, which trips a tiny-skia hairline assertion under a clip mask (the pages clip).
fn ruler(cv: &mut Canvas, x: f32, y: f32, w: f32, value: u8, pal: &Palette) -> f32 {
    cv.hrule(x, x + w, y + 8.0, 1.5, pal.fg);
    let st = Style::data(f::DATA_SMALL - 2.0).color(pal.fg2);
    for i in 0..=10 {
        let tx = x + w * i as f32 / 10.0;
        let th = if i % 5 == 0 { 8.0 } else { 5.0 };
        cv.vrule(tx.round(), y + 8.0 - th, y + 8.0, 1.0, pal.fg);
        if i % 5 == 0 {
            cv.text_center(tx, y + 12.0, &i.to_string(), &st);
        }
    }
    let mx = x + w * value.min(10) as f32 / 10.0;
    let mut pb = tiny_skia::PathBuilder::new();
    pb.move_to(mx - 5.0, y - 3.0);
    pb.line_to(mx + 5.0, y - 3.0);
    pb.line_to(mx, y + 6.0);
    pb.close();
    if let Some(p) = pb.finish() {
        cv.fill_path(&p, pal.spot, Transform::identity());
    }
    26.0
}

/// Page title in Display. Returns the height it takes including the gap below.
fn page_title(cv: &mut Canvas, x: f32, y: f32, text: &str) -> f32 {
    cv.text(x, y, text, &Style::display(f::DISPLAY_SCREEN).color(PAPER.fg));
    46.0
}

/// Text vertically centred on a keycap row of height 22 starting at `y`. Returns the width.
fn centred_text(cv: &mut Canvas, x: f32, y: f32, text: &str, st: &Style) -> f32 {
    let (asc, desc, _) = cv.fonts.line_metrics(st.face, st.size);
    cv.text_baseline(x, y + (c::KEY_H + asc - desc) / 2.0, text, st)
}

fn shade(pal: &Palette, a: f32) -> [u8; 3] {
    mix(pal.bg, [0, 0, 0], a)
}

/// The NOTE box about the memory stick versus save states. Returns its height.
fn note_box(cv: &mut Canvas, x: f32, y: f32, w: f32) -> f32 {
    let pal = &PAPER;
    let st = Style::reading(f::READING_BODY).color(pal.fg);
    let label_w = 60.0;
    let (ix, iw) = (x + label_w + 14.0, w - label_w - 28.0);
    let text = "A game's own saves go on the memory stick as it saves; nothing to write by hand. Save states belong to this emulator only.";
    let lines = cv.fonts.wrap(&st, text, iw, 4);
    let lh = f::READING_BODY * f::READING_LINE_HEIGHT;
    let h = (lines.len() as f32 * lh + 26.0).max(58.0);
    cv.fill_rect(x, y, label_w, h, pal.fg);
    let ls = Style::label().color(pal.bg);
    let lw = cv.measure("Note", &ls);
    cv.text(x + (label_w - lw) / 2.0, y + (h - ls.size * 1.2) / 2.0, "Note", &ls);
    cv.fill_rect(x + label_w, y, w - label_w, 1.5, pal.fg);
    cv.fill_rect(x + label_w, y + h - 1.5, w - label_w, 1.5, pal.fg);
    cv.fill_rect(x + w - 1.5, y, 1.5, h, pal.fg);
    for (i, l) in lines.iter().enumerate() {
        cv.text(ix, y + 13.0 + i as f32 * lh, l, &st);
    }
    h
}

impl SettingsScreen {
    /// Draw the whole screen (head, tabs, manual, foot) onto `cv` at its current size.
    pub fn render(&mut self, cv: &mut Canvas, ctx: &SettingsCtx) {
        let pal = &PAPER;
        let now = Instant::now();
        let (w, h) = (cv.width(), cv.height());
        cv.clear(pal.bg);
        self.hits.clear();
        self.focus_rect = None;
        self.cur_focus = self.current_item(ctx);

        // the desk
        let by0 = l::HEAD_H;
        let bh = h - l::FOOT_H - by0;
        cv.fill_rect(0.0, by0, w, bh, pal.bg2);
        let top = by0 + 18.0;
        let ph = if bh - 98.0 >= 560.0 { (bh - 98.0).min(720.0) } else { (bh - 34.0).max(200.0) };
        let (outer, gutter) = (60.0, 20.0);
        let pw = ((w - 2.0 * outer - gutter) / 2.0).floor().max(200.0);
        let rects = [R { x: outer, y: top, w: pw, h: ph }, R { x: outer + pw + gutter, y: top, w: pw, h: ph }];
        self.page_rects = rects;

        // shadows, pages, the spine
        for r in rects {
            for i in (1..=14).rev() {
                let a = 0.11 * (1.0 - i as f32 / 15.0).powi(2);
                let e = i as f32;
                cv.fill_rect(r.x - e, r.y - e + 5.0, r.w + 2.0 * e, r.h + 2.0 * e, mix(pal.bg2, [0, 0, 0], a));
            }
        }
        cv.fill_rect(rects[0].x + pw, top, gutter, ph, mix(pal.bg2, [0, 0, 0], 0.07));
        for r in rects {
            cv.fill_rect(r.x, r.y, r.w, r.h, pal.bg);
        }
        for d in 0..18 {
            let a = 0.10 * (1.0 - d as f32 / 18.0).powi(2);
            cv.fill_rect(rects[0].x + pw - 1.0 - d as f32, top, 1.0, ph, shade(pal, a));
            cv.fill_rect(rects[1].x + d as f32, top, 1.0, ph, shade(pal, a));
        }

        // pages
        for (p, r) in rects.into_iter().enumerate() {
            let view_h = r.h - 30.0;
            cv.set_clip(Some(Clip { x: r.x as i32, y: r.y as i32, w: r.w as i32, h: view_h as i32 }));
            let end = match (self.spread, p) {
                (0, 0) => self.page_controls(cv, ctx, r, now),
                (0, _) => self.page_screen_sound(cv, ctx, r),
                (1, 0) => self.page_library(cv, ctx, r),
                (1, _) => self.page_sound_timing(cv, ctx, r),
                (_, 0) => self.page_saves(cv, ctx, r),
                _ => self.page_rewind(cv, ctx, r),
            };
            cv.set_clip(None);
            self.content_h[p] = end + self.scroll[p] - r.y;
            let max = (self.content_h[p] - view_h).max(0.0);
            self.scroll[p] = self.scroll[p].clamp(0.0, max);
            if max > 0.0 {
                let th = (view_h * view_h / self.content_h[p]).max(24.0);
                let ty = r.y + 6.0 + (view_h - 12.0 - th) * self.scroll[p] / max;
                cv.fill_rect(r.x + r.w - 8.0, ty, 3.0, th, pal.line);
            }
            let num = format!("— {} —", self.spread * 2 + 4 + p);
            cv.text_center(r.x + r.w / 2.0, r.y + r.h - 28.0, &num, &Style::data(f::DATA_SMALL + 0.5).color(pal.fg2));
        }
        // keep the focused item on its page
        if self.ensure_visible {
            if let Some((p, fr)) = self.focus_rect {
                let r = rects[p];
                let max = (self.content_h[p] - (r.h - 30.0)).max(0.0);
                if fr.y < r.y + 8.0 {
                    self.scroll[p] = (self.scroll[p] - (r.y + 8.0 - fr.y)).clamp(0.0, max);
                } else if fr.y + fr.h > r.y + r.h - 40.0 {
                    self.scroll[p] = (self.scroll[p] + (fr.y + fr.h - (r.y + r.h - 40.0))).clamp(0.0, max);
                }
            }
            self.ensure_visible = false;
        }

        // head and tabs
        widgets::head(cv, "04", "Settings", None, None, pal);
        widgets::tabs(cv, &TABS, self.spread, pal);
        let st = Style::interface_bold(f::INTERFACE_BODY);
        let widths: Vec<f32> = TABS.iter().map(|t| cv.measure(t, &st)).collect();
        let mut tx = w - l::MARGIN - widths.iter().sum::<f32>() - 24.0 * (TABS.len() - 1) as f32;
        for (i, tw) in widths.iter().enumerate() {
            self.tab_rects[i] = R { x: tx - 6.0, y: 0.0, w: tw + 12.0, h: l::HEAD_H };
            tx += tw + 24.0;
        }

        // foot
        let kn = |name: &str| key_name(ctx.keymap.key_for(bit(name)));
        let (up, down, a, lk, rk, b) = (kn("UP"), kn("DOWN"), kn("CROSS"), kn("L"), kn("R"), kn("CIRCLE"));
        if self.waiting.is_some() || self.text.is_some() {
            widgets::foot(cv, &[], None, pal);
            let msg = match self.waiting {
                Some(Target::Pad(_)) => "Press a pad button · Esc cancels",
                Some(_) => "Press the new key · Esc cancels",
                None => "Type the path · Enter confirms · Esc cancels",
            };
            let st = Style::interface(f::INTERFACE_BODY).color(pal.fg);
            cv.text(l::MARGIN, h - l::FOOT_H + (l::FOOT_H - st.size * 1.2) / 2.0 + 1.0, msg, &st);
        } else {
            let (ud, pg) = ([up.as_str(), down.as_str()], [lk.as_str(), rk.as_str()]);
            let ak = [a.as_str()];
            widgets::foot(cv, &[(&ud[..], "Choose"), (&ak[..], "Change"), (&pg[..], "Turn the page")], Some((b.as_str(), "Back")), pal);
        }
    }

    // --- building blocks -----------------------------------------------------------------------

    fn is_focus(&self, item: Item) -> bool {
        self.cur_focus == Some(item)
    }

    /// The keycap text of `t` ("…" while it waits for its new binding).
    fn cap_label(&self, t: Target, ctx: &SettingsCtx) -> String {
        if self.waiting == Some(t) { "…".to_string() } else { target_label(t, ctx) }
    }

    /// Width of the keycap pair of button `bit` (see [`Self::pair`]).
    fn pair_width(&self, cv: &mut Canvas, ctx: &SettingsCtx, bit: u16, stacked: bool) -> f32 {
        let wk = widgets::keycap_width(cv, &self.cap_label(Target::Button(bit), ctx));
        let wp = widgets::keycap_width(cv, &self.cap_label(Target::Pad(bit), ctx));
        if stacked { wk.max(wp) } else { wk + 4.0 + wp }
    }

    /// The keyboard keycap and the pad keycap of button `bit`: side by side 4 px apart, or
    /// with the pad keycap 26 px under the keyboard one when `stacked`. `x` is the pair's left
    /// edge, or its right edge with `right`. Returns the pair's width.
    #[allow(clippy::too_many_arguments)]
    fn pair(
        &mut self,
        cv: &mut Canvas,
        ctx: &SettingsCtx,
        bit: u16,
        x: f32,
        y: f32,
        right: bool,
        stacked: bool,
        page: usize,
        now: Instant,
    ) -> f32 {
        let (kb, pad) = (Target::Button(bit), Target::Pad(bit));
        let wk = widgets::keycap_width(cv, &self.cap_label(kb, ctx));
        let wp = widgets::keycap_width(cv, &self.cap_label(pad, ctx));
        let w = self.pair_width(cv, ctx, bit, stacked);
        let x = if right { x - w } else { x };
        if stacked {
            // right-aligned caps end together, left-aligned ones start together
            let (xk, xp) = if right { (x + w - wk, x + w - wp) } else { (x, x) };
            self.cap(cv, ctx, kb, xk, y, false, page, now);
            self.cap(cv, ctx, pad, xp, y + 26.0, false, page, now);
        } else {
            self.cap(cv, ctx, kb, x, y, false, page, now);
            self.cap(cv, ctx, pad, x + wk + 4.0, y, false, page, now);
        }
        w
    }

    /// A keycap that rebinds `t`; `x` is its left edge, or its right edge with `right`.
    #[allow(clippy::too_many_arguments)]
    fn cap(&mut self, cv: &mut Canvas, ctx: &SettingsCtx, t: Target, x: f32, y: f32, right: bool, page: usize, now: Instant) -> f32 {
        let pal = &PAPER;
        let waiting = self.waiting == Some(t);
        let label = self.cap_label(t, ctx);
        let w = widgets::keycap_width(cv, &label);
        let x = if right { x - w } else { x };
        if self.flash.iter().any(|(ft, at)| *ft == t && now.duration_since(*at) < FLASH) {
            cv.round_rect(x - 3.0, y - 3.0, w + 6.0, c::KEY_H + 6.0, [6.0; 4], mix(pal.bg, pal.spot, 0.45));
        }
        let focused = self.is_focus(Item::Key(t));
        widgets::keycap(cv, x, y, &label, pal, waiting || focused);
        let r = R { x, y, w, h: c::KEY_H };
        self.hits.push(Hit { r, item: Item::Key(t), kind: HitKind::Activate, page });
        if focused {
            self.focus_rect = Some((page, r));
        }
        w
    }

    /// Start of a numbered item: rule, red numeral, title, description. Returns (top, y below).
    #[allow(clippy::too_many_arguments)]
    fn item_begin(&mut self, cv: &mut Canvas, x: f32, y: f32, w: f32, n: usize, title: &str, desc: &str) -> (f32, f32) {
        let pal = &PAPER;
        cv.hrule(x, x + w, y, 1.0, pal.line);
        // as `widgets::numbered_item`, with the mockup's tighter 1.34 line height
        cv.text(x, y + 8.0, &n.to_string(), &Style::interface_bold(f::INTERFACE_EMPHASIS).color(pal.spot));
        cv.text(x + 34.0, y + 9.0, title, &Style::interface_bold(f::INTERFACE_BODY).color(pal.fg).upper().tracking(0.4));
        let y1 = if desc.is_empty() {
            y + 8.0 + 22.0
        } else {
            let ds = Style::reading(f::READING_BODY).color(pal.fg2);
            let used = cv.paragraph(x + 34.0, y + 8.0 + 19.0, w - 34.0, desc, &ds, 1.34, 2);
            y + 8.0 + 19.0 + used + 5.0
        };
        (y, y1)
    }

    /// End of an item that `item` focuses: the red bar in the margin. Returns `end`.
    #[allow(clippy::too_many_arguments)]
    fn item_end(&mut self, cv: &mut Canvas, item: Item, x: f32, w: f32, top: f32, end: f32, page: usize) -> f32 {
        if self.is_focus(item) {
            cv.fill_rect(x - 14.0, top + 10.0, 3.0, end - top - 16.0, PAPER.spot);
            self.focus_rect = Some((page, R { x, y: top, w, h: end - top }));
        }
        end
    }

    /// Tick boxes for the options of `item`, wrapping at `w`. Returns the height used.
    #[allow(clippy::too_many_arguments)]
    fn options_row(&mut self, cv: &mut Canvas, ctx: &SettingsCtx, item: Item, x: f32, y: f32, w: f32, page: usize) -> f32 {
        let pal = &PAPER;
        let labels = option_labels(item, ctx);
        let sel = option_selected(item, ctx);
        let focused = self.is_focus(item);
        let st = Style::interface(f::INTERFACE_BODY);
        let (mut cx, mut cy) = (x, y);
        for (i, lab) in labels.iter().enumerate() {
            let need = c::TICK_SIZE + 8.0 + cv.measure(lab, &st);
            if cx > x && cx + need > x + w {
                cx = x;
                cy += 22.0;
            }
            let used = widgets::tick_option(cv, cx, cy, lab, sel == Some(i), pal, focused && sel == Some(i));
            self.hits.push(Hit { r: R { x: cx, y: cy, w: used, h: 18.0 }, item, kind: HitKind::Option(i), page });
            cx += used + 22.0;
        }
        cy + 18.0 - y
    }

    /// A numbered item whose body is a row of tick boxes.
    #[allow(clippy::too_many_arguments)]
    fn option_item(
        &mut self,
        cv: &mut Canvas,
        ctx: &SettingsCtx,
        item: Item,
        n: usize,
        title: &str,
        desc: &str,
        r: R,
        y: f32,
        page: usize,
    ) -> f32 {
        let (x, w) = Self::column(r, page);
        let (top, y1) = self.item_begin(cv, x, y, w, n, title, desc);
        let hh = self.options_row(cv, ctx, item, x + 34.0, y1, w - 34.0, page);
        self.item_end(cv, item, x, w, top, y1 + hh + 8.0, page)
    }

    /// Left edge and width of the content column of page `p`.
    fn column(r: R, page: usize) -> (f32, f32) {
        if page == 0 { (r.x + 38.0, r.w - 66.0) } else { (r.x + 28.0, r.w - 66.0) }
    }

    // --- spread 0 ------------------------------------------------------------------------------

    fn page_controls(&mut self, cv: &mut Canvas, ctx: &SettingsCtx, r: R, now: Instant) -> f32 {
        let pal = &PAPER;
        let (x0, cw) = Self::column(r, 0);
        let mut y = r.y + 24.0 - self.scroll[0];
        y += page_title(cv, x0, y, "Controls");
        let reading = Style::reading(f::READING_BODY).color(pal.fg2);
        y += cv.paragraph(
            x0,
            y,
            cw.min(440.0),
            "Click a keycap, then press the new key or pad button. The first keycap is the keyboard's, the second every gamepad's. The analog nub is the gamepad's left stick.",
            &reading,
            f::READING_LINE_HEIGHT,
            3,
        ) + 4.0;
        y += 26.0;

        // the handheld with its callouts; the line art shrinks until the right-hand callouts
        // (keycap pair, label) fit the column, and narrow pages stack each pad keycap under its
        // keyboard keycap
        let right: [(u16, &str); 7] = [
            (bit("R"), "R"),
            (bit("TRIANGLE"), "TRIANGLE"),
            (bit("CIRCLE"), "CIRCLE"),
            (bit("CROSS"), "CROSS"),
            (bit("SQUARE"), "SQUARE"),
            (bit("START"), "START"),
            (bit("SELECT"), "SELECT"),
        ];
        let label = Style::interface_bold(f::INTERFACE_BODY).color(pal.fg);
        let budget = right.iter().map(|(b, name)| self.pair_width(cv, ctx, *b, false) + 8.0 + cv.measure(name, &label)).fold(0.0, f32::max);
        let s = ((cw - budget) / 378.0).clamp(0.5, 1.0);
        let stacked = s < 0.75;
        let dy = y - 30.0 + if stacked { 20.0 } else { 0.0 };
        draw_figure(cv, &self.figure, x0, dy, s);
        let ry = |v: f32| dy + v * s;
        let pitch = if stacked { 50.0 } else { 24.0 };
        let mut right_y = [20.0, 56.0, 92.0, 128.0, 164.0, 200.0, 236.0].map(ry);
        right_y[0] = right_y[0].max(y);
        for i in 1..right_y.len() {
            right_y[i] = right_y[i].max(right_y[i - 1] + pitch);
        }
        let lx = x0 + 126.0 * s;
        let rx = x0 + 378.0 * s;
        // L: the keycap pair ending at the leader, the label before it
        let l_y = ry(20.0).max(y);
        let lw = self.pair(cv, ctx, bit("L"), lx, l_y, true, stacked, 0, now);
        let tw = cv.measure("L", &label);
        centred_text(cv, (lx - lw - 8.0 - tw).max(x0 - 30.0), l_y, "L", &label);
        let l_bottom = l_y + if stacked { 26.0 + c::KEY_H } else { c::KEY_H };
        // the D-pad: label above, the four keyboard arrows in a row ending at the leader, the
        // pad's four directions in a second row under them (two keycaps per row when stacked)
        let ky = ry(146.0).max(y + 24.0).max(l_bottom + 30.0);
        let arrows = ["UP", "DOWN", "LEFT", "RIGHT"].map(bit);
        let per_row = if stacked { 2 } else { 4 };
        let mut row_y = ky;
        for pad in [false, true] {
            for chunk in arrows.chunks(per_row) {
                let targets: Vec<Target> = chunk.iter().map(|b| if pad { Target::Pad(*b) } else { Target::Button(*b) }).collect();
                let widths: Vec<f32> = targets.iter().map(|t| widgets::keycap_width(cv, &self.cap_label(*t, ctx))).collect();
                let mut ax = lx - widths.iter().sum::<f32>() - 4.0 * (widths.len() - 1) as f32;
                for (t, wd) in targets.iter().zip(&widths) {
                    self.cap(cv, ctx, *t, ax, row_y, false, 0, now);
                    ax += wd + 4.0;
                }
                row_y += 26.0;
            }
        }
        let arrows_bottom = row_y - 26.0 + c::KEY_H;
        let tw = cv.measure("D-pad", &label);
        centred_text(cv, lx - tw, ky - 24.0, "D-pad", &label);
        // right: the keycap pair then the label
        for (i, (b, name)) in right.into_iter().enumerate() {
            let cwid = self.pair(cv, ctx, b, rx, right_y[i], false, stacked, 0, now);
            centred_text(cv, rx + cwid + 8.0, right_y[i], name, &label);
        }
        let pair_h = if stacked { 26.0 + c::KEY_H } else { c::KEY_H };
        y = (right_y[right_y.len() - 1] + pair_h).max(arrows_bottom) + 18.0;

        // emulator keys
        widgets::label(cv, x0, y, "Emulator keys", pal);
        y += 24.0;
        let col_w = ((cw - 32.0) / 2.0).floor();
        let left: Vec<(Target, &str)> = std::iter::once((Target::FastForward, "Fast forward (on/off)"))
            .chain(HOT_LEFT.iter().map(|(h, n)| (Target::Hot(*h), *n)))
            .collect();
        let right: Vec<(Target, &str)> = HOT_RIGHT.iter().map(|(h, n)| (Target::Hot(*h), *n)).collect();
        for (col, rows) in [left, right].iter().enumerate() {
            let cx = x0 + col as f32 * (col_w + 32.0);
            for (i, (t, name)) in rows.iter().enumerate() {
                let row_y = y + i as f32 * 26.0;
                let kw = self.cap(cv, ctx, *t, cx + col_w, row_y, true, 0, now);
                let tw = centred_text(cv, cx, row_y, name, &Style::reading(f::READING_BODY).color(pal.fg));
                cv.dotted_line(cx + tw + 8.0, cx + col_w - kw - 8.0, row_y + 15.0, pal.fg2);
            }
        }
        y += HOT_RIGHT.len().max(HOT_LEFT.len() + 1) as f32 * 26.0 + 4.0;
        y + 6.0
    }

    fn page_screen_sound(&mut self, cv: &mut Canvas, ctx: &SettingsCtx, r: R) -> f32 {
        let pal = &PAPER;
        let (x, w) = Self::column(r, 1);
        let mut y = r.y + 24.0 - self.scroll[1];
        y += page_title(cv, x, y, "Screen & sound") - 4.0;
        y = self.option_item(
            cv,
            ctx,
            Item::Picture,
            1,
            "Picture size",
            "The PSP's screen is 480 × 272. Whole-number sizes multiply it: at 1280 × 800 the picture fits 2×.",
            r,
            y,
            1,
        );
        y = self.option_item(
            cv,
            ctx,
            Item::Fit,
            2,
            "Screen",
            "Integer keeps the size above. Fill makes the picture as large as the window allows, in the screen's shape.",
            r,
            y,
            1,
        );

        // volume: a ruler
        let (top, y1) = self.item_begin(cv, x, y, w, 3, "Volume", "");
        let rw = (w - 34.0 - 12.0).min(360.0);
        let rh = ruler(cv, x + 34.0, y1 + 4.0, rw, ctx.settings.volume, pal);
        self.hits.push(Hit {
            r: R { x: x + 34.0 - 6.0, y: y1, w: rw + 12.0, h: rh + 8.0 },
            item: Item::Volume,
            kind: HitKind::Ruler,
            page: 1,
        });
        y = self.item_end(cv, Item::Volume, x, w, top, y1 + 4.0 + rh + 12.0, 1);
        cv.hrule(x, x + w, y, 1.0, pal.line);
        y += 14.0;
        y + note_box(cv, x, y, w) + 12.0
    }

    // --- spread 1 ------------------------------------------------------------------------------

    fn page_library(&mut self, cv: &mut Canvas, ctx: &SettingsCtx, r: R) -> f32 {
        let pal = &PAPER;
        let (x, w) = Self::column(r, 0);
        let mut y = r.y + 24.0 - self.scroll[0];
        y += page_title(cv, x, y, "Library") - 4.0;
        let (_, mut y1) = self.item_begin(
            cv,
            x,
            y,
            w,
            1,
            "Library folders",
            "Games in these folders appear in the library. The folder of a game opened from the command line is always included.",
        );
        let fx = x + 34.0;
        let fw = w - 34.0;
        if ctx.settings.library_folders.is_empty() {
            cv.text(fx, y1, "No folders added yet.", &Style::reading(f::READING_BODY).color(pal.fg2));
            y1 += 26.0;
        }
        for (i, p) in ctx.settings.library_folders.iter().enumerate() {
            let focused = self.is_focus(Item::Folder(i));
            let st = Style::data(f::DATA_BODY).color(if focused { pal.spot } else { pal.fg });
            let cap_w = widgets::keycap_width(cv, "Del");
            let shown = cv.fonts.ellipsize_middle(&st, &p.to_string_lossy(), fw - cap_w - 16.0);
            centred_text(cv, fx, y1, &shown, &st);
            widgets::keycap(cv, fx + fw - cap_w, y1, "Del", pal, focused);
            self.hits.push(Hit {
                r: R { x: fx, y: y1, w: fw - cap_w - 8.0, h: c::KEY_H },
                item: Item::Folder(i),
                kind: HitKind::Activate,
                page: 0,
            });
            self.hits.push(Hit {
                r: R { x: fx + fw - cap_w, y: y1, w: cap_w, h: c::KEY_H },
                item: Item::Folder(i),
                kind: HitKind::Remove,
                page: 0,
            });
            if focused {
                self.focus_rect = Some((0, R { x: fx, y: y1, w: fw, h: c::KEY_H }));
            }
            cv.hrule(fx, fx + fw, y1 + c::KEY_H + 3.0, 1.0, pal.line);
            y1 += 30.0;
        }
        y1 += 6.0;
        let editing = self.text.as_ref().filter(|t| t.item == Item::AddFolder);
        let value = editing.map(|t| t.buf.as_str()).unwrap_or("");
        widgets::underline_field(
            cv,
            fx,
            y1,
            fw,
            "Add folder",
            value,
            "C:\\Games",
            editing.is_some() || self.is_focus(Item::AddFolder),
            pal,
        );
        self.hits.push(Hit { r: R { x: fx, y: y1 - 2.0, w: fw, h: 26.0 }, item: Item::AddFolder, kind: HitKind::Activate, page: 0 });
        if self.is_focus(Item::AddFolder) {
            self.focus_rect = Some((0, R { x: fx, y: y1 - 2.0, w: fw, h: 26.0 }));
        }
        let mut y = y1 + 46.0;
        y += page_title(cv, x, y, "Memory stick") - 4.0;
        let (_, y2) = self.item_begin(
            cv,
            x,
            y,
            w,
            2,
            "One stick for every game",
            "The games' own saves go on Kumquat's memory stick, a folder of yours: ms0:/PSP/SAVEDATA is in it. There is no firmware and nothing to set up.",
        );
        let st = Style::data(f::DATA_BODY).color(pal.fg);
        let shown = cv.fonts.ellipsize_middle(&st, &ctx.stick.to_string_lossy(), w - 34.0);
        cv.text(x + 34.0, y2, &shown, &st);
        y2 + 26.0 + 12.0
    }

    fn page_sound_timing(&mut self, cv: &mut Canvas, ctx: &SettingsCtx, r: R) -> f32 {
        let (x, _) = Self::column(r, 1);
        let mut y = r.y + 24.0 - self.scroll[1];
        y += page_title(cv, x, y, "Sound & timing") - 4.0;
        y = self.option_item(
            cv,
            ctx,
            Item::Device,
            3,
            "Audio device",
            "Where the sound goes. Default follows the system's choice.",
            r,
            y,
            1,
        );
        y = self.option_item(
            cv,
            ctx,
            Item::Audio,
            4,
            "Audio",
            "On plays sound. Muted keeps the device open but plays silence. Off opens no device.",
            r,
            y,
            1,
        );
        y = self.option_item(
            cv,
            ctx,
            Item::Pacing,
            5,
            "Pacing",
            "Audio-clocked keeps sound and picture in step; wall clock ignores the sound buffer.",
            r,
            y,
            1,
        );
        let ff_desc = format!(
            "Normally the sound sets the pace. {} switches fast forward on and off; it runs up to this speed.",
            key_name(ctx.hotkeys.fast_forward)
        );
        y = self.option_item(cv, ctx, Item::FfLimit, 6, "Fast-forward limit", &ff_desc, r, y, 1);
        y + 12.0
    }

    // --- spread 2 ------------------------------------------------------------------------------

    fn page_saves(&mut self, cv: &mut Canvas, ctx: &SettingsCtx, r: R) -> f32 {
        let pal = &PAPER;
        let (x, w) = Self::column(r, 0);
        let mut y = r.y + 24.0 - self.scroll[0];
        y += page_title(cv, x, y, "Saves") - 4.0;
        let (_, y1) = self.item_begin(cv, x, y, w, 1, "Where things go", "The memory stick is a folder of its own, one for every game. Save states (.s1.state … .s8.state) and the resume point (.s9.state) are written beside the game.");
        let st = Style::data(f::DATA_BODY).color(pal.fg);
        let cards = ctx.stick.to_string_lossy().into_owned();
        widgets::label(cv, x + 34.0, y1 + 3.0, "Stick", pal);
        let shown = cv.fonts.ellipsize_middle(&st, &cards, w - 34.0 - 100.0);
        cv.text(x + 34.0 + 100.0, y1, &shown, &st);
        let here = match (&self.game_dir, ctx.settings.library_folders.first()) {
            (Some(d), _) => d.to_string_lossy().into_owned(),
            (None, Some(d)) => d.to_string_lossy().into_owned(),
            (None, None) => "Beside each game".to_string(),
        };
        widgets::label(cv, x + 34.0, y1 + 29.0, if self.game_dir.is_some() { "States" } else { "Library" }, pal);
        let shown = cv.fonts.ellipsize_middle(&st, &here, w - 34.0 - 100.0);
        cv.text(x + 34.0 + 100.0, y1 + 26.0, &shown, &st);
        let y = y1 + 62.0;
        let (_, y2) = self.item_begin(cv, x, y, w, 2, "Saves and states", "A game saves to the memory stick when it says so. Loading a save state never takes the stick back in time: the saves on it stay as they are.");
        y2 + 12.0
    }

    fn page_rewind(&mut self, cv: &mut Canvas, ctx: &SettingsCtx, r: R) -> f32 {
        let pal = &PAPER;
        let (x, w) = Self::column(r, 1);
        let mut y = r.y + 24.0 - self.scroll[1];
        y += page_title(cv, x, y, "Rewind & resume") - 4.0;
        let (top, y1) =
            self.item_begin(cv, x, y, w, 3, "Look at the files", "Show the folder of the current game, or the first library folder.");
        let bw = widgets::button_width(cv, "Open folder", None).max(140.0);
        widgets::button_secondary(cv, x + 34.0, y1 + 2.0, bw, "Open folder", pal);
        self.hits.push(Hit {
            r: R { x: x + 34.0, y: y1 + 2.0, w: bw, h: c::BUTTON_H },
            item: Item::OpenFolder,
            kind: HitKind::Activate,
            page: 1,
        });
        let end = y1 + c::BUTTON_H + 14.0;
        let y = self.item_end(cv, Item::OpenFolder, x, w, top, end, 1);
        let back = ctx.hotkeys.key_for(Hotkey::Rewind).map(key_name).unwrap_or_else(|| "the rewind key".into());
        let desc = format!(
            "Hold {back} to play the last seconds backwards, a quarter second a step. A PSP's state is large: each second kept costs memory, and taking them costs a little speed."
        );
        let y = self.option_item(cv, ctx, Item::Rewind, 4, "Rewind", &desc, r, y, 1);
        self.option_item(
            cv,
            ctx,
            Item::Resume,
            5,
            "Resume",
            "Quitting mid-game keeps your place. Next time: ask whether to resume, resume straight away, or always start fresh.",
            r,
            y,
            1,
        ) + 12.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::text::Fonts;

    struct Fix {
        s: Settings,
        km: KeyMap,
        pm: PadMap,
        hk: HotkeyMap,
        devices: Vec<String>,
        stick: PathBuf,
    }

    impl Fix {
        fn new() -> Self {
            Fix {
                s: Settings::default(),
                km: crate::input::default_keymap(),
                pm: crate::input::default_padmap(),
                hk: HotkeyMap::default(),
                devices: vec!["Speakers".into(), "Headphones".into()],
                stick: PathBuf::from("C:\\Users\\ethan\\AppData\\Roaming\\kumquat\\ms0"),
            }
        }
        fn ctx(&mut self) -> SettingsCtx<'_> {
            SettingsCtx {
                settings: &mut self.s,
                keymap: &mut self.km,
                padmap: &mut self.pm,
                hotkeys: &mut self.hk,
                audio_devices: &self.devices,
                stick: &self.stick,
                rebinding: false,
            }
        }
    }

    fn act(a: Action) -> UiInput {
        UiInput { actions: vec![a], ..UiInput::default() }
    }

    fn press(k: Key) -> UiInput {
        UiInput { pressed: vec![k], repeated: vec![k], ..UiInput::default() }
    }

    fn pad(b: Button) -> UiInput {
        UiInput { pad_buttons: vec![b], ..UiInput::default() }
    }

    fn typed(s: &str) -> UiInput {
        UiInput { chars: s.chars().collect(), ..UiInput::default() }
    }

    fn goto(scr: &mut SettingsScreen, fx: &mut Fix, item: Item) {
        let ctx = fx.ctx();
        let i = scr.items(&ctx).iter().position(|x| *x == item).expect("item on this spread");
        scr.focus[scr.spread] = i;
    }

    #[test]
    fn focus_order_and_page_turning() {
        let mut fx = Fix::new();
        let mut scr = SettingsScreen::new();
        let mut ctx = fx.ctx();
        assert_eq!(scr.current_item(&ctx), Some(Item::Key(Target::Button(bit("L")))), "the top callout");
        scr.update(&act(Action::Down), &mut ctx);
        assert_eq!(scr.current_item(&ctx), Some(Item::Key(Target::Pad(bit("L")))), "the pad keycap follows the keyboard one");
        scr.update(&act(Action::Down), &mut ctx);
        assert_eq!(scr.current_item(&ctx), Some(Item::Key(Target::Button(bit("R")))));
        for _ in 0..5 {
            scr.update(&act(Action::Up), &mut ctx);
        }
        assert_eq!(scr.focus[0], 0, "clamped at the top");
        // left page first (12 buttons x keyboard + pad, fast-forward, 9 emulator keys), then the
        // right page
        let items = scr.items(&ctx);
        assert_eq!(items.len(), 24 + 1 + 9 + 3);
        assert_eq!(items[34], Item::Picture);
        assert_eq!(&items[35..], &[Item::Fit, Item::Volume]);
        for _ in 0..34 {
            scr.update(&act(Action::Down), &mut ctx);
        }
        assert_eq!(scr.current_item(&ctx), Some(Item::Picture));
        scr.update(&act(Action::Down), &mut ctx);
        assert_eq!(scr.current_item(&ctx), Some(Item::Fit));

        assert_eq!(scr.spread(), 0);
        scr.update(&act(Action::NextPage), &mut ctx);
        assert_eq!(scr.spread(), 1);
        assert_eq!(scr.current_item(&ctx), Some(Item::AddFolder), "no folders yet");
        assert_eq!(scr.items(&ctx), vec![Item::AddFolder, Item::Device, Item::Audio, Item::Pacing, Item::FfLimit]);
        scr.update(&act(Action::NextPage), &mut ctx);
        assert_eq!(scr.spread(), 2);
        scr.update(&act(Action::NextPage), &mut ctx);
        assert_eq!(scr.spread(), 2, "the last spread stays");
        assert_eq!(scr.items(&ctx), vec![Item::OpenFolder, Item::Rewind, Item::Resume]);
        scr.update(&act(Action::PrevPage), &mut ctx);
        scr.update(&act(Action::PrevPage), &mut ctx);
        assert_eq!(scr.spread(), 0);
        assert_eq!(scr.current_item(&ctx), Some(Item::Fit), "each spread keeps its focus");
        assert_eq!(scr.update(&act(Action::Back), &mut ctx), SettingsOutcome::Back);
        assert_eq!(scr.update(&press(Key::Escape), &mut ctx), SettingsOutcome::Back);
    }

    #[test]
    fn rebinding_flow_with_swap() {
        let mut fx = Fix::new();
        let mut scr = SettingsScreen::new();
        goto(&mut scr, &mut fx, Item::Key(Target::Button(bit("SELECT"))));
        let mut ctx = fx.ctx();
        assert_eq!(scr.update(&act(Action::Confirm), &mut ctx), SettingsOutcome::None);
        assert!(ctx.rebinding, "the app must not treat keys as hotkeys now");
        assert_eq!(scr.waiting, Some(Target::Button(bit("SELECT"))));
        assert_eq!(scr.update(&press(Key::K), &mut ctx), SettingsOutcome::Changed);
        assert!(!ctx.rebinding);
        assert_eq!(ctx.keymap.key_for(bit("SELECT")), Key::K);
        assert_eq!(ctx.settings.keymap.0["SELECT"], "K", "the settings follow the live map");
        assert!(scr.flash.is_empty(), "no swap, no flash");
        scr.update(&act(Action::Confirm), &mut ctx);
        assert_eq!(scr.update(&press(Key::Escape), &mut ctx), SettingsOutcome::None, "Escape cancels and is not Back");
        assert!(!ctx.rebinding);
        // CROSS: Z is CIRCLE's key, so they swap and both keycaps flash
        let i = scr.items(&ctx).iter().position(|x| *x == Item::Key(Target::Button(bit("CROSS")))).unwrap();
        scr.focus[0] = i;
        scr.update(&act(Action::Confirm), &mut ctx);
        assert_eq!(scr.update(&press(Key::Z), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(ctx.keymap.key_for(bit("CROSS")), Key::Z);
        assert_eq!(ctx.keymap.key_for(bit("CIRCLE")), Key::X);
        assert_eq!((ctx.settings.keymap.0["CROSS"].as_str(), ctx.settings.keymap.0["CIRCLE"].as_str()), ("Z", "X"));
        let flashed: Vec<Target> = scr.flash.iter().map(|(t, _)| *t).collect();
        assert!(flashed.contains(&Target::Button(bit("CROSS"))) && flashed.contains(&Target::Button(bit("CIRCLE"))));
    }

    #[test]
    fn pad_rebinding_flow_with_swap() {
        let mut fx = Fix::new();
        let mut scr = SettingsScreen::new();
        goto(&mut scr, &mut fx, Item::Key(Target::Pad(bit("SELECT"))));
        let mut ctx = fx.ctx();
        scr.update(&act(Action::Confirm), &mut ctx);
        assert_eq!(scr.update(&press(Key::Q), &mut ctx), SettingsOutcome::None, "keyboard keys are not pad buttons");
        assert!(ctx.rebinding, "still waiting");
        assert_eq!(scr.update(&pad(Button::C), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(ctx.padmap.button_for(bit("SELECT")), Button::C);
        scr.update(&act(Action::Confirm), &mut ctx);
        assert_eq!(scr.update(&pad(Button::East), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(ctx.padmap.button_for(bit("SELECT")), Button::East);
        assert_eq!(ctx.padmap.button_for(bit("CIRCLE")), Button::C, "swapped with CIRCLE, East's old owner");
    }

    #[test]
    fn hotkey_rebinding_and_swap() {
        let mut fx = Fix::new();
        let mut scr = SettingsScreen::new();
        let mut ctx = fx.ctx();
        let i = scr.items(&ctx).iter().position(|x| *x == Item::Key(Target::FastForward)).unwrap();
        scr.focus[0] = i;
        scr.update(&act(Action::Confirm), &mut ctx);
        assert_eq!(scr.update(&press(Key::Q), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(ctx.hotkeys.fast_forward, Key::Q);
        assert_eq!(ctx.settings.hotkeys.fast_forward, "Q");

        let i = scr.items(&ctx).iter().position(|x| *x == Item::Key(Target::Hot(Hotkey::FullScreen))).unwrap();
        scr.focus[0] = i;
        scr.update(&act(Action::Confirm), &mut ctx);
        assert_eq!(scr.update(&press(Key::Q), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(ctx.hotkeys.fast_forward, Key::F11, "fast forward takes full screen's old key");
        assert_eq!(hot_key(ctx.hotkeys, Hotkey::FullScreen), Some(Key::Q));

        let i = scr.items(&ctx).iter().position(|x| *x == Item::Key(Target::Hot(Hotkey::Reset))).unwrap();
        scr.focus[0] = i;
        scr.update(&act(Action::Confirm), &mut ctx);
        assert_eq!(scr.update(&press(Key::F12), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(hot_key(ctx.hotkeys, Hotkey::Reset), Some(Key::F12));
        assert_eq!(hot_key(ctx.hotkeys, Hotkey::Screenshot), Some(Key::F4), "screenshot takes reset's old key");
        assert_eq!(ctx.settings.hotkeys.keys["reset"], "F12");
        assert!(ctx.hotkeys.keys.contains(&(Key::Escape, Hotkey::Pause)), "Esc still pauses");
    }

    #[test]
    fn option_cycling_writes_into_settings() {
        let mut fx = Fix::new();
        let mut scr = SettingsScreen::new();
        goto(&mut scr, &mut fx, Item::Picture);
        let mut ctx = fx.ctx();
        assert_eq!(scr.update(&act(Action::Confirm), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(ctx.settings.picture, PictureSize::Fixed(1));
        assert_eq!(scr.update(&act(Action::Right), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(ctx.settings.picture, PictureSize::Fixed(2));
        scr.update(&act(Action::Left), &mut ctx);
        assert_eq!(scr.update(&act(Action::Left), &mut ctx), SettingsOutcome::None, "clamped at the first option");
        for _ in 0..9 {
            scr.update(&act(Action::Right), &mut ctx);
        }
        assert_eq!(ctx.settings.picture, PictureSize::Largest);

        scr.update(&act(Action::Down), &mut ctx);
        scr.update(&act(Action::Right), &mut ctx);
        assert_eq!(ctx.settings.screen, ScreenFit::Fill);
        scr.update(&act(Action::Confirm), &mut ctx);
        assert_eq!(ctx.settings.screen, ScreenFit::Integer, "Confirm wraps");
        scr.update(&act(Action::Down), &mut ctx);
        assert_eq!(scr.current_item(&ctx), Some(Item::Volume));

        scr.update(&act(Action::NextPage), &mut ctx);
        let i = scr.items(&ctx).iter().position(|x| *x == Item::FfLimit).unwrap();
        scr.focus[1] = i;
        scr.update(&act(Action::Right), &mut ctx);
        assert_eq!(ctx.settings.ff_limit, FfLimit::X4);
        let i = scr.items(&ctx).iter().position(|x| *x == Item::Device).unwrap();
        scr.focus[1] = i;
        scr.update(&act(Action::Right), &mut ctx);
        assert_eq!(ctx.settings.audio_device.as_deref(), Some("Speakers"));
        let i = scr.items(&ctx).iter().position(|x| *x == Item::Audio).unwrap();
        scr.focus[1] = i;
        scr.update(&act(Action::Right), &mut ctx);
        assert_eq!(ctx.settings.audio, AudioMode::Muted);
        let i = scr.items(&ctx).iter().position(|x| *x == Item::Pacing).unwrap();
        scr.focus[1] = i;
        scr.update(&act(Action::Confirm), &mut ctx);
        assert_eq!(ctx.settings.pacing, Pacing::WallClock);

        scr.update(&act(Action::NextPage), &mut ctx);
        assert_eq!(scr.current_item(&ctx), Some(Item::OpenFolder));
        scr.update(&act(Action::Down), &mut ctx);
        assert_eq!(scr.current_item(&ctx), Some(Item::Rewind));
        scr.update(&act(Action::Right), &mut ctx);
        assert_eq!(ctx.settings.rewind_seconds, 5, "off by default (a PSP state is 36 MB)");
        scr.update(&act(Action::Right), &mut ctx);
        scr.update(&act(Action::Right), &mut ctx);
        assert_eq!(ctx.settings.rewind_seconds, 10, "ten seconds at most");
        scr.update(&act(Action::Down), &mut ctx);
        scr.update(&act(Action::Right), &mut ctx);
        assert_eq!(ctx.settings.resume, ResumeMode::Always);
    }

    #[test]
    fn missing_audio_device_stays_visible() {
        let mut fx = Fix::new();
        fx.s.audio_device = Some("Unplugged".into());
        let ctx = fx.ctx();
        assert_eq!(option_labels(Item::Device, &ctx), vec!["Default", "Speakers", "Headphones", "Unplugged (not found)"]);
        assert_eq!(option_selected(Item::Device, &ctx), Some(3));
    }

    #[test]
    fn volume_ruler_bounds() {
        let mut fx = Fix::new();
        let mut scr = SettingsScreen::new();
        goto(&mut scr, &mut fx, Item::Volume);
        let mut ctx = fx.ctx();
        assert_eq!(scr.update(&act(Action::Right), &mut ctx), SettingsOutcome::None, "already at the top");
        assert_eq!(scr.update(&act(Action::Left), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(ctx.settings.volume, 9);
        for _ in 0..12 {
            scr.update(&act(Action::Left), &mut ctx);
        }
        assert_eq!(ctx.settings.volume, 0);
    }

    #[test]
    fn library_folders_add_and_remove() {
        let mut fx = Fix::new();
        let mut scr = SettingsScreen::new();
        let mut ctx = fx.ctx();
        scr.update(&act(Action::NextPage), &mut ctx);
        assert_eq!(scr.update(&act(Action::Confirm), &mut ctx), SettingsOutcome::None);
        assert!(ctx.rebinding, "typing also keeps the app's hotkeys quiet");
        scr.update(&typed("\"C:\\Games\""), &mut ctx);
        assert_eq!(scr.update(&press(Key::Enter), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(ctx.settings.library_folders, vec![PathBuf::from("C:\\Games")], "quotes from Copy as path are stripped");
        scr.update(&act(Action::Up), &mut ctx);
        assert_eq!(scr.current_item(&ctx), Some(Item::Folder(0)));
        assert_eq!(scr.update(&press(Key::Delete), &mut ctx), SettingsOutcome::Changed);
        assert!(ctx.settings.library_folders.is_empty());
    }

    #[test]
    fn open_folder_outcome() {
        let mut fx = Fix::new();
        let mut scr = SettingsScreen::new();
        let mut ctx = fx.ctx();
        scr.update(&act(Action::NextPage), &mut ctx);
        scr.update(&act(Action::NextPage), &mut ctx);
        assert_eq!(scr.current_item(&ctx), Some(Item::OpenFolder));
        assert_eq!(scr.update(&act(Action::Confirm), &mut ctx), SettingsOutcome::None, "nothing to open yet");
        ctx.settings.library_folders.push(PathBuf::from("C:\\Games"));
        assert_eq!(scr.update(&act(Action::Confirm), &mut ctx), SettingsOutcome::OpenFolder(PathBuf::from("C:\\Games")));
        scr.set_game_dir(Some(PathBuf::from("D:\\Roms\\PSP")));
        assert_eq!(
            scr.update(&act(Action::Confirm), &mut ctx),
            SettingsOutcome::OpenFolder(PathBuf::from("D:\\Roms\\PSP")),
            "the current game wins"
        );
    }

    #[test]
    fn mouse_clicks_after_a_render() {
        let mut fx = Fix::new();
        let mut scr = SettingsScreen::new();
        let mut cv = Canvas::new(1280, 800, Fonts::new());
        scr.render(&mut cv, &fx.ctx());
        let click = |x: f32, y: f32| UiInput { mouse: (x, y), clicked: true, mouse_down: true, ..UiInput::default() };
        let hit = scr.hits.iter().find(|h| h.item == Item::Key(Target::Button(bit("CROSS")))).copied().unwrap();
        let mut ctx = fx.ctx();
        scr.update(&click(hit.r.x + 3.0, hit.r.y + 3.0), &mut ctx);
        assert_eq!(scr.waiting, Some(Target::Button(bit("CROSS"))));
        scr.update(&press(Key::Escape), &mut ctx);
        let hit = scr.hits.iter().find(|h| h.item == Item::Picture && h.kind == HitKind::Option(2)).copied().unwrap();
        assert_eq!(scr.update(&click(hit.r.x + 3.0, hit.r.y + 3.0), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(ctx.settings.picture, PictureSize::Fixed(3));
        let hit = scr.hits.iter().find(|h| h.item == Item::Fit && h.kind == HitKind::Option(1)).copied().unwrap();
        assert_eq!(scr.update(&click(hit.r.x + 3.0, hit.r.y + 3.0), &mut ctx), SettingsOutcome::Changed);
        assert_eq!(ctx.settings.screen, ScreenFit::Fill);
        let t = scr.tab_rects[2];
        scr.update(&click(t.x + 3.0, t.y + 3.0), &mut ctx);
        assert_eq!(scr.spread(), 2);
    }

    #[test]
    fn every_button_has_a_keycap_pair_on_the_controls_page() {
        let mut fx = Fix::new();
        let mut scr = SettingsScreen::new();
        let mut cv = Canvas::new(1280, 800, Fonts::new());
        scr.render(&mut cv, &fx.ctx());
        for b in crate::input::PSP_BUTTONS.bits {
            for t in [Target::Button(*b), Target::Pad(*b)] {
                assert!(scr.hits.iter().any(|h| h.item == Item::Key(t)), "{t:?}");
            }
        }
    }

    fn sample(fx: &mut Fix) {
        fx.s.picture = PictureSize::Fixed(2);
        fx.s.volume = 8;
        fx.s.library_folders = vec![PathBuf::from("C:\\Users\\ethan\\roms\\psp"), PathBuf::from("D:\\Emulation\\PSP")];
        fx.s.audio_device = Some("Speakers (Realtek Audio)".into());
        fx.devices = vec!["Speakers (Realtek Audio)".into(), "Headphones (USB)".into(), "Monitor (HDMI)".into()];
    }

    /// Review renders: (name, width, height, spread, rebinding).
    const SHOTS: [(&str, u32, u32, usize, bool); 6] = [
        ("04-settings-controls", 1280, 800, 0, false),
        ("04-settings-system", 1280, 800, 1, false),
        ("04-settings-saves", 1280, 800, 2, false),
        ("04-settings-960-controls", 960, 640, 0, false),
        ("04-settings-960-system", 960, 640, 1, false),
        ("04-settings-rebind", 1280, 800, 0, true),
    ];

    #[test]
    fn settings_renders() {
        let mut fx = Fix::new();
        sample(&mut fx);
        for (name, w, h, spread, rebinding) in SHOTS {
            let mut scr = SettingsScreen::new();
            let mut cv = Canvas::new(w, h, Fonts::new());
            scr.set_spread(spread);
            let items = scr.items(&fx.ctx());
            if rebinding {
                scr.focus[0] = items.iter().position(|i| *i == Item::Key(Target::Pad(bit("CROSS")))).unwrap();
                scr.waiting = Some(Target::Pad(bit("CROSS")));
            } else if spread == 0 {
                scr.focus[0] = items.iter().position(|i| *i == Item::Fit).unwrap();
            }
            scr.set_game_dir(Some(PathBuf::from("C:\\Users\\ethan\\roms\\psp")));
            scr.render(&mut cv, &fx.ctx());
            scr.render(&mut cv, &fx.ctx());
            assert!(!scr.hits.is_empty(), "{name} registers hit targets");
            assert_eq!(cv.pixel(20, 100), PAPER.bg2, "desk");
            crate::render_tests::save_and_check(name, &cv);
        }
    }
}
