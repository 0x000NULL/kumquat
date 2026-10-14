//! The Kumquat mark, name and icons (`docs/branding/`), and the PSP-shaped line drawings
//! (`kumquat-frontend/assets/drawings/`: the handheld of the Library, the handheld of Settings ›
//! Controls, the grease-pencil ring sized for the frontend's 240x136 picture). The mark is a
//! `ui::mark` sprite drawn from the `-small` mark (`assets/kumquat-sprite-16.svg`: it is only
//! ever shown at 16 px a cell); the icons are embedded for the window (`icon::install`) and the
//! exe (`build.rs`).
//!
//! `docs/branding/README.txt`: red is only ever the seeds (points, never a fill); below 32 px the
//! `-small` mark; the mark shows only where no game is (the app icon, the empty library), never
//! over a game picture.

#![allow(dead_code)]

pub use crate::ui::mark::{SPRITE, Sprite, parse_mark};
use std::sync::OnceLock;

pub const NAME: &str = "Kumquat";
pub const WORDMARK: &str = "KUMQUAT";
pub const SERIES: &str = "Fruit Basket · No. 14";
/// The number in the pause panel's head (Silkscreen there).
pub const NUMBER: &str = "No.14";

pub const MARK_SVG: &str = include_str!("../assets/kumquat-sprite-16.svg");
pub const MARK_NIGHT_SVG: &str = include_str!("../assets/kumquat-sprite-16-night.svg");
/// `kumquat.ico`: 16 to 256 px entries.
pub const ICO: &[u8] = include_bytes!("../../docs/branding/icons/kumquat.ico");
pub const ICON_48_PNG: &[u8] = include_bytes!("../../docs/branding/icons/png/kumquat-icon-48.png");
pub const ICON_128_PNG: &[u8] = include_bytes!("../../docs/branding/icons/png/kumquat-icon-128.png");

/// The window icon (`icon::install`).
pub const ICON: crate::icon::Icon =
    crate::icon::Icon { ico: ICO, ico_name: "kumquat.ico", pngs: &[ICON_48_PNG, ICON_128_PNG], sprite: mark };

/// The handheld for the Settings Controls page, and the Library's handheld.
pub const CONTROLLER_CONTROLS: &str = include_str!("../assets/drawings/controller-controls.svg");
pub const TV_LIBRARY: &str = include_str!("../assets/drawings/handheld-library.svg");
/// The Save states selection ring for a 240x136 frame, and its centre.
pub const PENCIL_RING: &str = include_str!("../assets/drawings/pencil-ring.svg");
pub const PENCIL_RING_CENTRE: (f32, f32) = (150.0, 100.0);

/// Where the Library's handheld shows the picture and where the game's UMD case stands.
pub const TV_PICTURE: (f32, f32) = (98.0, 88.0);
pub const TV_CASE: (f32, f32) = (143.0, 0.0);
/// Where the Library's handheld puts the Play and the Eject keycaps (under its face buttons).
pub const TV_KEYS: [(f32, f32); 2] = [(387.0, 166.0), (387.0, 196.0)];

/// The paper mark, parsed once.
pub fn mark() -> &'static Sprite {
    static MARK: OnceLock<Sprite> = OnceLock::new();
    MARK.get_or_init(|| parse_mark(MARK_SVG))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::drawings::{self, Geometry};
    use crate::ui::mark::Px;
    use crate::ui::tokens::{PAPER, hex};

    #[test]
    fn the_sprite_is_the_small_mark_with_two_seeds() {
        let m = mark();
        assert!(m.count(Px::Ink) > 40, "the skin and the leaves");
        assert!(m.count(Px::Cream) > 40, "the cut face");
        // two seeds, two cells each: red only as points
        assert_eq!(m.count(Px::Red), 4);
        for i in 0..SPRITE * SPRITE {
            if m.px[i] == Px::Red {
                let (x, y) = (i % SPRITE, i / SPRITE);
                let beside =
                    [(x.wrapping_sub(1), y), (x + 1, y)].iter().filter(|&&(ax, ay)| ax < SPRITE && m.at(ax, ay) == Px::Red).count();
                assert_eq!(beside, 0, "a seed is never wider than a cell ({x}, {y})");
                assert!(m.at(x, y.saturating_sub(1)) == Px::Red || m.at(x, (y + 1).min(SPRITE - 1)) == Px::Red, "two cells tall");
            }
        }
    }

    #[test]
    fn night_mark_keeps_the_seeds() {
        let day = mark();
        let night = parse_mark(MARK_NIGHT_SVG);
        for i in 0..SPRITE * SPRITE {
            if day.px[i] == Px::Red {
                assert_eq!(night.px[i], Px::Red, "cell {i}");
            }
            if day.px[i] == Px::Ink {
                assert_eq!(night.px[i], Px::Ink, "the skin, cream on ink");
            }
        }
        assert_eq!(night.count(Px::Cream), 0, "the night body is clear");
        let tex = crate::pixels::mark_night(day);
        assert_eq!(tex.iter().filter(|t| **t == crate::pixels::RED).count(), day.count(Px::Red));
    }

    #[test]
    fn icon_bytes_are_an_ico_of_pngs() {
        assert_eq!(&ICO[0..4], &[0, 0, 1, 0]);
        let n = u16::from_le_bytes([ICO[4], ICO[5]]) as usize;
        assert!(n >= 4, "{n} entries");
        assert_eq!(&ICON_48_PNG[..4], b"\x89PNG");
        assert_eq!(&ICON_128_PNG[..4], b"\x89PNG");
        let buf = crate::icon::net_wm_icon(&ICON);
        assert_eq!((buf[0], buf[1]), (48, 48));
        let next = 2 + 48 * 48;
        assert_eq!((buf[next], buf[next + 1]), (128, 128));
    }

    #[test]
    fn controller_drawing_parses() {
        let d = drawings::parse(CONTROLLER_CONTROLS);
        assert_eq!((d.width, d.height), (504.0, 264.0));
        let dots: Vec<_> = d.shapes.iter().filter(|s| s.fill == Some(hex(0xC8322A))).collect();
        assert_eq!(dots.len(), 9, "one callout per button or group (L, D-pad, R, four faces, START, SELECT)");
        assert!(dots.iter().all(|s| s.stroke.is_none()));
        assert_eq!(d.shapes.iter().filter(|s| s.stroke_width == 1.0).count(), 9, "nine leaders");
        let body = d.shapes.iter().find(|s| matches!(s.geom, Geometry::Rect { .. }) && s.fill == Some(PAPER.bg)).expect("the body");
        let Geometry::Rect { w, h, .. } = body.geom else { unreachable!() };
        assert!(w / h > 2.0, "a handheld, wider than tall");
    }

    #[test]
    fn handheld_drawing_parses_and_holds_the_picture() {
        let d = drawings::parse(TV_LIBRARY);
        assert_eq!((d.width, d.height), (436.0, 264.0));
        let ring = d.shapes.iter().find(|s| s.stroke == Some(hex(0xC8322A))).expect("the selection ring");
        assert_eq!(ring.stroke_width, 3.0);
        // the bezel surrounds the 240x136 picture, the body hides the case below y=56
        let Geometry::Rect { x, y, w, h, .. } = d.shapes[3].geom else { panic!("bezel") };
        let (px, py) = TV_PICTURE;
        let (pw, ph) = (crate::glue::PIC_W as f32, crate::glue::PIC_H as f32);
        assert!(x < px && y < py && x + w > px + pw && y + h > py + ph);
        let Geometry::Rect { x: bx, y: by, w: bw, .. } = d.shapes[2].geom else { panic!("the body") };
        let (cx, _) = TV_CASE;
        assert!(by == 56.0 && bx < cx && bx + bw > cx + 150.0);
        let r = drawings::parse(PENCIL_RING);
        assert_eq!(r.shapes.len(), 1);
        assert_eq!(r.shapes[0].stroke_width, 3.5);
    }

    #[test]
    fn drawings_render() {
        use crate::ui::{Canvas, Fonts};
        let mut c = Canvas::new(520, 380, Fonts::new());
        c.clear(PAPER.bg);
        for svg in [CONTROLLER_CONTROLS, TV_LIBRARY, PENCIL_RING] {
            c.drawing(&drawings::parse(svg), 0.0, 0.0);
        }
        let ink = (0..520).flat_map(|x| (0..380).map(move |y| (x, y))).filter(|&(x, y)| c.pixel(x, y) != PAPER.bg).count();
        assert!(ink > 1000);
    }
}
