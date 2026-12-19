// SPDX-License-Identifier: Apache-2.0
//! Handheld controls for the Windows guest. Hardware buttons, taps and drags
//! feed the same mouse so overlapping input cannot release a held button.
use super::{
    panel::{Menu, Mode, Panel, PAD_KEYS},
    pointer,
};
use crate::backend::BackendEvent as Event;
use alloc::vec::Vec;
use three_dos::{button::*, button_edges, Finger};

/// Only the player decides when a held button becomes a new action.
#[derive(Default)]
pub struct Controls {
    pub held: u64,
    pub pressed: u64,
    pub tapped: bool,
    touch_changed: bool,
    finger: Option<Finger>,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
    blocked: u64,
    blocked_finger: Option<u32>,
}

impl Controls {
    #[cfg(target_os = "none")]
    pub fn scan(&mut self) {
        let input = three_dos::process_events_and_scan_input();
        let pad = &input.pad[0];
        let touch = &input.touch[0];
        self.sample(pad, touch.down.then_some(touch.fingers[0]));
    }

    pub fn sample(&mut self, pad: &three_dos::Gamepad, finger: Option<Finger>) {
        self.blocked &= pad.buttons;
        let held = pad.buttons & !self.blocked;
        self.pressed = held & !self.held;
        self.held = held;
        (self.lx, self.ly) = (pad.lx, pad.ly);
        (self.rx, self.ry) = (pad.rx, pad.ry);
        if finger.map(|f| f.id) != self.blocked_finger {
            self.blocked_finger = None;
        }
        let current = finger.filter(|f| Some(f.id) != self.blocked_finger);
        self.tapped = current.is_some_and(|f| Some(f.id) != self.finger.map(|p| p.id));
        self.touch_changed =
            self.tapped || current.map(|p| (p.x, p.y)) != self.finger.map(|p| (p.x, p.y));
        self.finger = current;
    }

    /// Keep a browser selection or confirmation out of the guest.
    pub fn consume_confirm(&mut self) {
        self.blocked |= self.held;
        self.held = 0;
        self.pressed = 0;
        self.tapped = false;
        self.touch_changed = false;
        if let Some(finger) = self.finger.take() {
            self.blocked_finger = Some(finger.id);
        }
    }
}

pub const BUTTON_Y: u16 = 196;
const UNIT: i32 = 1024;

struct Contact {
    x: u16,
    y: u16,
    start: u32,
    distance: u32,
    button: u8,
    dragging: bool,
}

pub struct Mouse {
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    previous: u32,
    contact: Option<Contact>,
    last_tap: Option<u32>,
    pub buttons: u8,
    pub zoom: bool,
    pub panel: Panel,
    guest_keys: u64,
    direct: Option<(u32, u32)>,
}

impl Mouse {
    pub fn new(now: u32) -> Self {
        Self {
            width: 640,
            height: 480,
            x: 320 * UNIT,
            y: 240 * UNIT,
            previous: now,
            contact: None,
            last_tap: None,
            buttons: 0,
            zoom: false,
            panel: Panel::default(),
            guest_keys: 0,
            direct: None,
        }
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if (w, h) != (self.width, self.height) {
            self.x = (self.x as i64 * w as i64 / self.width as i64) as i32;
            self.y = (self.y as i64 * h as i64 / self.height as i64) as i32;
            self.width = w;
            self.height = h;
            self.clamp();
        }
    }

    fn clamp(&mut self) {
        self.x = self.x.clamp(0, self.width as i32 * UNIT - 1);
        self.y = self.y.clamp(0, self.height as i32 * UNIT - 1);
    }
    pub fn position(&self) -> (u32, u32) {
        ((self.x / UNIT) as u32, (self.y / UNIT) as u32)
    }

    pub fn warp(&mut self, x: u32, y: u32, events: &mut Vec<Event>) {
        self.x = x.min(self.width - 1) as i32 * UNIT;
        self.y = y.min(self.height - 1) as i32 * UNIT;
        let (x, y) = self.position();
        events.push(Event::MouseMove { x, y });
    }

    pub fn touch(&self) -> Option<(u16, u16)> {
        self.contact
            .as_ref()
            .filter(|p| p.button == 0)
            .map(|p| (p.x, p.y))
    }

    fn set_buttons(&mut self, now: u8, out: &mut Vec<Event>) {
        let (x, y) = self.position();
        if (self.buttons ^ now) & 1 != 0 {
            out.push(if now & 1 != 0 {
                Event::MouseButtonDown { x, y }
            } else {
                Event::MouseButtonUp { x, y }
            });
        }
        if (self.buttons ^ now) & 2 != 0 {
            out.push(if now & 2 != 0 {
                Event::MouseRightButtonDown { x, y }
            } else {
                Event::MouseRightButtonUp { x, y }
            });
        }
        self.buttons = now;
    }

    fn axis(axis: i16, elapsed: u32) -> i32 {
        // Ignore small drift in the player. Use the entire calibrated throw.
        const DEAD_ZONE: i32 = 4096;
        let value = i32::from(axis);
        let magnitude = value.abs().min(32767);
        if magnitude <= DEAD_ZONE {
            return 0;
        }
        let level = (magnitude - DEAD_ZONE) * 1100 / (32767 - DEAD_ZONE);
        // Q10 pixels. A shallow deflection gives fine control, full tilt
        // crosses a 640-pixel desktop in about three quarters of a second.
        let speed = (level * (level + 180)) >> 10;
        value.signum() * (speed * elapsed as i32 / 1_500)
    }

    /// SetCursorPos is already reflected in Windows. Move the relative origin
    /// without sending a second mouse message or disturbing a held button.
    pub fn follow_guest(&mut self, x: i32, y: i32) {
        self.x = x.clamp(0, self.width as i32 - 1) * UNIT;
        self.y = y.clamp(0, self.height as i32 - 1) * UNIT;
    }

    pub fn focus(&self) -> Option<(u32, u32)> {
        self.zoom
            .then(|| self.direct.unwrap_or_else(|| self.position()))
    }

    fn keys(&mut self, held: u64, out: &mut Vec<Event>) {
        let (pressed, released) = button_edges(self.guest_keys, held);
        for (key, vk) in PAD_KEYS {
            if self.panel.keyboard.active == Some(vk) {
                continue;
            }
            if pressed & key != 0 {
                out.push(Event::KeyDown { vk: vk.into() });
            }
            if released & key != 0 {
                out.push(Event::KeyUp { vk: vk.into() });
            }
        }
        self.guest_keys = held;
    }

    fn cancel_input(&mut self, sample: &mut Controls, out: &mut Vec<Event>) {
        self.set_buttons(0, out);
        self.keys(0, out);
        self.panel.keyboard.release(0, out);
        self.panel.keyboard = Default::default();
        self.contact = None;
        self.last_tap = None;
        self.direct = None;
        sample.consume_confirm();
    }

    fn trackpad(&mut self, sample: &Controls, now: u32, buttons: &mut u8) -> bool {
        let mut click = false;
        if let Some(finger) = sample.finger {
            let (x, y) = (finger.x, finger.y);
            let point = self.contact.get_or_insert_with(|| {
                let button = if y < BUTTON_Y {
                    0
                } else if x < 160 {
                    1
                } else {
                    2
                };
                let dragging = button == 0
                    && self
                        .last_tap
                        .take()
                        .is_some_and(|t| now.wrapping_sub(t) < 300_000);
                Contact {
                    x,
                    y,
                    start: now,
                    distance: 0,
                    button,
                    dragging,
                }
            });
            *buttons |= point.button | u8::from(point.dragging);
            if point.button == 0 {
                let dx = x as i32 - point.x as i32;
                let dy = y as i32 - point.y as i32;
                point.distance = point
                    .distance
                    .saturating_add(dx.unsigned_abs() + dy.unsigned_abs());
                let scale = if dx.abs() + dy.abs() <= 2 {
                    UNIT
                } else {
                    UNIT * 2
                };
                self.x += dx * scale;
                self.y += dy * scale;
                point.x = x;
                point.y = y;
            }
        } else if let Some(p) = self.contact.take() {
            if p.button == 0
                && !p.dragging
                && p.distance <= 7
                && now.wrapping_sub(p.start) <= 230_000
                && *buttons == 0
            {
                click = true;
                self.last_tap = Some(now);
            }
        }
        click
    }

    fn direct_touch(&mut self, sample: &Controls, buttons: &mut u8) {
        let Some(p) = sample.finger else {
            self.direct = None;
            return;
        };
        // A gesture that starts outside the picture remains inactive.
        if !sample.tapped && self.direct.is_none() {
            return;
        }
        // A stationary stylus must not undo a SetCursorPos from the game.
        if sample.touch_changed {
            let anchor = self.direct.unwrap_or_else(|| self.position());
            if let Some((x, y)) = pointer::from_touch(
                self.width as usize,
                self.height as usize,
                self.zoom.then_some(anchor),
                p.x,
                p.y,
            ) {
                self.direct = Some(anchor);
                self.x = x as i32 * UNIT;
                self.y = y as i32 * UNIT;
            }
        }
        if self.direct.is_some() && *buttons & 2 == 0 {
            *buttons |= 1;
        }
    }

    pub fn update(&mut self, sample: &mut Controls, now: u32, out: &mut Vec<Event>) {
        let elapsed = now.wrapping_sub(self.previous).min(50_000);
        self.previous = now;
        if sample.held & (START | BACK) == START | BACK {
            out.push(Event::Quit);
            return;
        }
        if self.panel.menu.is_some() {
            let tap = sample.finger.filter(|_| sample.tapped).map(|p| (p.x, p.y));
            if self.panel.navigate(sample.pressed, tap) {
                out.push(Event::Quit);
            }
            if self.panel.menu.is_none() {
                sample.consume_confirm();
            }
            return;
        }
        if sample.pressed & START != 0 {
            self.cancel_input(sample, out);
            self.panel.menu = Some(Menu::Resume);
            return;
        }
        if sample.pressed & BACK != 0 {
            self.cancel_input(sample, out);
            self.panel.shortcut();
            return;
        }
        if sample.pressed & Y != 0 {
            self.zoom = !self.zoom;
        }
        let before = self.position();
        // The C-stick is for precision. Guest coordinates increase downward.
        self.x += Self::axis(sample.lx, elapsed) + Self::axis(sample.rx, elapsed) / 4;
        self.y -= Self::axis(sample.ly, elapsed) + Self::axis(sample.ry, elapsed) / 4;
        self.clamp();
        let mut buttons = u8::from(sample.held & LB != 0) | (u8::from(sample.held & RB != 0) << 1);
        let mut click = false;
        match self.panel.mode {
            Mode::Touchpad => click = self.trackpad(sample, now, &mut buttons),
            Mode::Direct => self.direct_touch(sample, &mut buttons),
            Mode::Keyboard => match sample.finger {
                Some(p) if sample.tapped => self.panel.keyboard.tap(p.x, p.y, self.guest_keys, out),
                None => self.panel.keyboard.release(self.guest_keys, out),
                _ => {}
            },
        }
        self.clamp();
        let (x, y) = self.position();
        if before != (x, y) {
            out.push(Event::MouseMove { x, y });
        }
        if click {
            self.set_buttons(1, out);
        }
        self.set_buttons(buttons, out);
        self.keys(sample.held, out);
    }
}
