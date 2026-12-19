// SPDX-License-Identifier: Apache-2.0
//! Replay the primary pad and touch surface without an ARM SDK installation.
extern crate alloc;
extern crate self as three_dos;
use backend::BackendEvent as Event;
pub use wemu::backend;

pub mod button {
    pub const DPAD_UP: u64 = 1;
    pub const DPAD_DOWN: u64 = 2;
    pub const DPAD_LEFT: u64 = 4;
    pub const DPAD_RIGHT: u64 = 8;
    pub const START: u64 = 16;
    pub const BACK: u64 = 32;
    pub const LB: u64 = 256;
    pub const RB: u64 = 512;
    pub const A: u64 = 4096;
    pub const B: u64 = 8192;
    pub const X: u64 = 16384;
    pub const Y: u64 = 32768;
}
pub fn button_edges(old: u64, new: u64) -> (u64, u64) {
    (new & !old, old & !new)
}

#[derive(Default, Clone, Copy)]
pub struct Finger {
    id: u32,
    x: u16,
    y: u16,
}
#[derive(Default)]
pub struct Gamepad {
    buttons: u64,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
}

#[path = "../src/handheld/input.rs"]
mod input;
#[path = "../src/handheld/panel.rs"]
mod panel;
use button::*;
use input::{Controls, Mouse};
use panel::{Menu, Mode};

struct Rig {
    mouse: Mouse,
    keys: Controls,
    events: Vec<Event>,
    time: u32,
}
impl Rig {
    fn new(now: u32) -> Self {
        Self {
            mouse: Mouse::new(now),
            keys: Controls::default(),
            events: vec![],
            time: now,
        }
    }
    fn step(&mut self, buttons: u64, pos: Option<(u16, u16)>) {
        self.pad(
            Gamepad {
                buttons,
                ..Gamepad::default()
            },
            pos,
        );
    }
    fn pad(&mut self, pad: Gamepad, pos: Option<(u16, u16)>) {
        self.keys
            .sample(&pad, pos.map(|(x, y)| Finger { x, y, id: 1 }));
        self.time = self.time.wrapping_add(25_000);
        self.mouse
            .update(&mut self.keys, self.time, &mut self.events);
    }
    fn press(&mut self, buttons: u64) {
        self.step(buttons, None);
        self.step(0, None);
    }
    fn tap(&mut self, x: u16, y: u16) {
        self.step(0, Some((x, y)));
        self.step(0, None);
    }
}

#[test]
fn relative_pointer_lifts_without_clicking_and_taps_at_cursor() {
    let mut h = Rig::new(0);
    h.step(0, Some((160, 60)));
    assert!(h.events.is_empty());
    assert_eq!(h.mouse.touch(), Some((160, 60)));
    h.step(0, Some((91, 136)));
    h.step(0, None);
    assert_eq!(h.mouse.touch(), None);
    assert_eq!(h.events, [Event::MouseMove { x: 182, y: 392 }]);
    h.events.clear();
    h.tap(95, 103);
    assert_eq!(
        h.events,
        [
            Event::MouseButtonDown { x: 182, y: 392 },
            Event::MouseButtonUp { x: 182, y: 392 }
        ]
    );
}

#[test]
fn double_tap_drag_survives_clock_wrap_and_hardware_overlap() {
    let mut h = Rig::new(u32::MAX - 70_000);
    h.tap(8, 65);
    h.events.clear();
    h.step(0, Some((90, 54)));
    h.step(0, Some((110, 60)));
    h.step(LB, None);
    assert_eq!(h.mouse.buttons, 1);
    h.step(0, None);
    assert_eq!(
        h.events,
        [
            Event::MouseButtonDown { x: 320, y: 240 },
            Event::MouseMove { x: 360, y: 252 },
            Event::MouseButtonUp { x: 360, y: 252 }
        ]
    );
}

#[test]
fn right_strip_keeps_its_button_and_circle_pad_clamps_after_resize() {
    let mut h = Rig::new(0);
    h.step(0, Some((290, 219)));
    h.step(0, Some((12, 50)));
    h.step(0, None);
    assert_eq!(
        h.events,
        [
            Event::MouseRightButtonDown { x: 320, y: 240 },
            Event::MouseRightButtonUp { x: 320, y: 240 }
        ]
    );
    h.mouse.resize(320, 240);
    assert_eq!(h.mouse.position(), (160, 120));
    h.events.clear();
    h.pad(
        Gamepad {
            lx: -4096,
            ly: 4096,
            ..Default::default()
        },
        None,
    );
    assert!(h.events.is_empty());
    for _ in 0..10 {
        h.pad(
            Gamepad {
                lx: i16::MAX,
                ly: i16::MAX,
                ..Default::default()
            },
            None,
        );
    }
    assert_eq!(h.mouse.position(), (319, 0));
    h.mouse.warp(u32::MAX, u32::MAX, &mut h.events);
    assert_eq!(h.mouse.position(), (319, 239));
    h.press(START | BACK);
    assert_eq!(h.events.last(), Some(&Event::Quit));
}

#[test]
fn mouse_uses_full_signed_travel_after_calibration() {
    let distance = |x: i16| {
        let mut h = Rig::new(0);
        for _ in 0..6 {
            h.pad(
                Gamepad {
                    lx: x,
                    ..Default::default()
                },
                None,
            );
        }
        h.mouse.position().0 as i32 - 320
    };
    assert_eq!(distance(1), 0);
    assert!(distance(25_000) > distance(20_000));
    assert!(distance(i16::MAX) > distance(25_000));
    assert!((distance(i16::MAX) + distance(i16::MIN)).abs() <= 1);
}

#[test]
fn old_model_keys_and_secondary_precision_stick() {
    let mut h = Rig::new(0);
    for (bits, vk) in [
        (A, 13),
        (B, 27),
        (X, 32),
        (DPAD_UP, 38),
        (DPAD_LEFT, 37),
        (DPAD_RIGHT, 39),
        (DPAD_DOWN, 40),
    ] {
        h.press(bits);
        assert_eq!(h.events, [Event::KeyDown { vk }, Event::KeyUp { vk }]);
        h.events.clear();
    }
    h.press(Y);
    assert!(h.mouse.zoom);
    h.press(RB);
    assert_eq!(h.events[0], Event::MouseRightButtonDown { x: 320, y: 240 });
    h.pad(
        Gamepad {
            rx: 30000,
            ry: -30000,
            ..Default::default()
        },
        None,
    );
    let (x, y) = h.mouse.position();
    assert!(x > 320 && y > 240);
    h.pad(
        Gamepad {
            lx: 30000,
            ly: -30000,
            ..Default::default()
        },
        None,
    );
    assert!(h.mouse.position().0 - x > x - 320);
}

#[test]
fn pause_cancels_drag_and_swallows_menu_controls() {
    let mut h = Rig::new(0);
    h.step(A | LB, None);
    h.step(A | LB | START, None);
    assert_eq!(h.mouse.panel.menu, Some(Menu::Resume));
    assert_eq!(h.mouse.buttons, 0);
    assert!(h.events.contains(&Event::KeyUp { vk: 13 }));
    h.events.clear();
    h.step(0, None);
    h.press(DPAD_UP);
    assert_eq!(h.mouse.panel.menu, Some(Menu::Exit));
    h.press(A);
    assert_eq!(h.mouse.panel.menu, Some(Menu::ConfirmExit));
    h.press(B);
    h.press(B);
    assert!(h.mouse.panel.menu.is_none() && h.events.is_empty());
    h.press(START);
    h.tap(20, 183);
    h.press(A);
    assert_eq!(h.events, [Event::Quit]);
}

#[test]
fn keyboard_modifiers_and_key_lifetime() {
    let mut h = Rig::new(0);
    h.press(BACK);
    assert_eq!(h.mouse.panel.mode, Mode::Keyboard);
    h.tap(23, 176);
    h.step(0, Some((20, 78)));
    h.step(0, Some((30, 88)));
    h.step(0, None);
    assert_eq!(
        h.events,
        [
            Event::KeyDown { vk: 16 },
            Event::KeyDown { vk: 81 },
            Event::TextInput { text: "Q".into() },
            Event::KeyUp { vk: 81 },
            Event::KeyUp { vk: 16 }
        ]
    );
    h.events.clear();
    h.tap(85, 176);
    h.tap(20, 78);
    assert_eq!(
        h.events,
        [
            Event::KeyDown { vk: 17 },
            Event::KeyDown { vk: 81 },
            Event::KeyUp { vk: 81 },
            Event::KeyUp { vk: 17 }
        ]
    );
    h.events.clear();
    h.tap(21, 213);
    assert!(h.mouse.panel.keyboard.function);
    h.step(0, Some((22, 44)));
    h.step(START, Some((22, 44)));
    assert_eq!(
        h.events,
        [Event::KeyDown { vk: 112 }, Event::KeyUp { vk: 112 }]
    );
}

#[test]
fn physical_and_touch_enter_share_one_key() {
    let enter = Some((248, 216));
    for first_touch in [false, true] {
        let mut h = Rig::new(0);
        h.press(BACK);
        if first_touch {
            h.step(0, enter);
        } else {
            h.step(A, None);
        }
        h.step(A, enter);
        if first_touch {
            h.step(A, None);
        } else {
            h.step(0, enter);
        }
        assert_eq!(h.events, [Event::KeyDown { vk: 13 }]);
        h.step(0, None);
        assert_eq!(
            h.events,
            [Event::KeyDown { vk: 13 }, Event::KeyUp { vk: 13 }]
        );
    }
}

#[test]
fn stationary_direct_touch_does_not_undo_a_guest_warp() {
    let mut h = Rig::new(0);
    h.mouse.panel.mode = Mode::Direct;
    h.step(0, Some((20, 30)));
    h.events.clear();
    h.mouse.follow_guest(303, 219);
    h.step(0, Some((20, 30)));
    assert!(h.events.is_empty());
    h.step(0, None);
    assert_eq!(h.events, [Event::MouseButtonUp { x: 303, y: 219 }]);
}

#[test]
fn lower_view_ignores_borders_and_freezes_zoom_while_dragging() {
    let mut h = Rig::new(0);
    h.mouse.resize(154, 182);
    h.press(START);
    h.step(0, Some((100, 152)));
    h.step(0, Some((101, 153)));
    h.step(0, None);
    assert_eq!(h.mouse.panel.mode, Mode::Direct);
    h.tap(8, 90);
    assert!(h.events.is_empty());
    h.step(0, Some((58, 0)));
    assert_eq!(h.mouse.position(), (0, 0));
    h.step(0, Some((260, 239)));
    assert_eq!(h.mouse.position(), (153, 181));
    assert_eq!(h.mouse.buttons, 1);
    h.step(0, None);
    assert_eq!(h.mouse.buttons, 0);
    h.press(BACK);
    h.press(BACK);
    assert_eq!(h.mouse.panel.mode, Mode::Direct);
    h.mouse.resize(640, 480);
    h.mouse.follow_guest(320, 240);
    h.press(Y);
    h.step(0, Some((45, 50)));
    let first = h.mouse.position();
    assert_eq!(first, (205, 170));
    h.step(0, Some((45, 50)));
    assert_eq!(h.mouse.position(), first);
    h.step(0, None);
    assert_eq!(h.mouse.focus(), Some(first));
}

#[test]
fn game_warp_rebases_relative_movement() {
    let mut h = Rig::new(0);
    h.step(0, Some((134, 110)));
    h.mouse.follow_guest(500, 280);
    assert!(h.events.is_empty());
    h.step(0, Some((135, 111)));
    assert_eq!(h.events, [Event::MouseMove { x: 501, y: 281 }]);
    h.mouse.follow_guest(-42, 9000);
    assert_eq!(h.mouse.position(), (0, 479));
}

#[path = "../src/handheld/pointer.rs"]
mod pointer;

#[test]
fn pointer_tracks_the_client_on_wide_and_mono_lcds() {
    use pointer::project;
    assert_eq!(project(320, 640, 480, (320, 240), None), (160, 120));
    assert_eq!(project(800, 640, 480, (320, 240), None), (400, 120));
    assert_eq!(project(800, 640, 480, (639, 479), None), (719, 239));
    assert_eq!(project(400, 640, 480, (0, 0), None), (40, 0));
    assert_eq!(project(400, 640, 480, (639, 479), None), (359, 239));
    assert_eq!(project(800, 640, 480, (0, 0), Some((0, 0))), (0, 0));
    assert_eq!(
        project(800, 640, 480, (639, 479), Some((639, 479))),
        (798, 239)
    );
    assert_eq!(
        project(400, 640, 480, (320, 240), Some((320, 240))),
        (200, 120)
    );
    assert_eq!(project(800, 154, 182, (0, 0), Some((0, 0))), (246, 29));
    assert_eq!(project(800, 154, 182, (77, 91), None), (401, 120));
    assert_eq!(project(800, 800, 200, (400, 100), None), (400, 120));
}

#[test]
fn arrow_uses_square_pixels_and_clips_at_the_lcd_edge() {
    for cols in [320, 400, 800] {
        let mut page = vec![0x1234; cols * 240];
        pointer::draw(&mut page, (cols - 1, 239));
        let tip = (cols - 1) * 240;
        assert_eq!(page[tip], 0);
        assert_eq!(page.iter().filter(|&&p| p != 0x1234).count(), 1);
        pointer::draw(&mut page, (40, 22));
        for x in 0..pointer::scale(cols) {
            assert_eq!(page[(40 + x) * 240 + 217], 0);
            assert_eq!(page[(40 + pointer::scale(cols) + x) * 240 + 215], 0xffff);
        }
        assert_eq!(page[(40 + pointer::scale(cols)) * 240 + 217], 0x1234);
    }
}

#[test]
fn menu_and_keyboard_labels_fit_the_lower_lcd() {
    for (i, item) in panel::ITEMS.iter().enumerate() {
        assert!(item.label().len() * 12 <= 260);
        assert!(panel::Panel::row_y(i) + 30 <= 240);
    }
    for function in [false, true] {
        let mut keys = panel::Keyboard::default();
        keys.function = function;
        for _ in 0..2 {
            let mut previous = (0, 0);
            keys.keys(|x, y, w, key| {
                assert!(x >= 0 && y >= 0 && x + w <= 320 && y + 30 <= 240);
                assert!(previous.0 != y || previous.1 < x);
                assert!(!key.legend().is_empty() && key.legend().len() as i32 * 6 <= w);
                previous = (y, x + w);
            });
            keys.tap(14, 179, 0, &mut vec![]);
        }
    }
}
