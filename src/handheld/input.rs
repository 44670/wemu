// SPDX-License-Identifier: Apache-2.0
//! Relative trackpad and Circle Pad. Hardware buttons, taps and drags
//! feed the same mouse so overlapping input cannot release a held button.
use crate::backend::BackendEvent as Event;
use alloc::vec::Vec;
use three_dos::{Input, TOUCH};

const A: u32 = 1;
const B: u32 = 2;
const SELECT: u32 = 4;
const START: u32 = 8;
const R: u32 = 1 << 8;
const L: u32 = 1 << 9;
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

    fn axis(value: i32, elapsed: u32) -> i32 {
        let level = (value.abs() - 160).clamp(0, 1100);
        // Q10 pixels. A shallow deflection gives fine control, full tilt
        // crosses a 640-pixel desktop in about three quarters of a second.
        let speed = (level * (level + 180)) >> 10;
        value.signum() * (speed * elapsed as i32 / 1_500)
    }

    pub fn update(&mut self, sample: Input, now: u32, out: &mut Vec<Event>) {
        let elapsed = now.wrapping_sub(self.previous).min(50_000);
        self.previous = now;
        let before = self.position();
        self.x += Self::axis(sample.circle_x as i32, elapsed);
        self.y -= Self::axis(sample.circle_y as i32, elapsed);
        let mut buttons =
            u8::from(sample.held & (A | L) != 0) | (u8::from(sample.held & (B | R) != 0) << 1);
        let mut click = false;
        if sample.held & TOUCH != 0 {
            let (x, y) = (sample.x, sample.y);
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
            buttons |= point.button | u8::from(point.dragging);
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
                && buttons == 0
            {
                click = true;
                self.last_tap = Some(now);
            }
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
        if sample.held & (START | SELECT) == START | SELECT {
            out.push(Event::Quit);
            return;
        }
        if sample.pressed & (1 << 11) != 0 {
            self.zoom = !self.zoom;
        }
        for (key, vk) in [
            (START, 13),
            (SELECT, 27),
            (16, 39),
            (32, 37),
            (64, 38),
            (128, 40),
            (1 << 10, 32),
        ] {
            if sample.pressed & key != 0 {
                out.push(Event::KeyDown { vk });
            }
            if sample.released & key != 0 {
                out.push(Event::KeyUp { vk });
            }
        }
    }
}
