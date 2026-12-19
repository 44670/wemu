// SPDX-License-Identifier: Apache-2.0
//! Bottom-screen modes, pause menu and the touch keyboard.
use crate::backend::BackendEvent as Event;
use alloc::{string::ToString, vec::Vec};
use three_dos::button::*;

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    #[default]
    Touchpad,
    Keyboard,
    Direct,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Menu {
    Resume,
    Touchpad,
    Keyboard,
    Direct,
    Exit,
    ConfirmExit,
}

pub const ITEMS: [Menu; 5] = [
    Menu::Resume,
    Menu::Touchpad,
    Menu::Keyboard,
    Menu::Direct,
    Menu::Exit,
];

impl Menu {
    pub fn label(self) -> &'static str {
        match self {
            Self::Resume => "Resume",
            Self::Touchpad => "Touchpad",
            Self::Keyboard => "Keyboard",
            Self::Direct => "Game on lower screen",
            Self::Exit => "Exit game",
            Self::ConfirmExit => "Confirm exit",
        }
    }

    pub fn row(self) -> usize {
        ITEMS.iter().position(|&item| item == self).unwrap_or(4)
    }
}

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
pub struct Panel {
    pub mode: Mode,
    pub menu: Option<Menu>,
    pub keyboard: Keyboard,
    previous: Mode,
}

impl Panel {
    pub fn shortcut(&mut self) {
        self.mode = if self.mode == Mode::Keyboard {
            self.previous
        } else {
            self.previous = self.mode;
            Mode::Keyboard
        };
    }

    /// The geometry is shared by touch hit testing and the renderer.
    pub fn row_y(row: usize) -> i32 {
        41 + row as i32 * 34
    }

    pub fn navigate(&mut self, keys: u64, tap: Option<(u16, u16)>) -> bool {
        let Some(current) = self.menu else {
            return false;
        };
        if keys & (B | START) != 0 {
            self.menu = if current == Menu::ConfirmExit {
                Some(Menu::Exit)
            } else {
                None
            };
            return false;
        }
        let row = current.row();
        let selection = if let Some((x, y)) = tap {
            let Some(index) = (0..ITEMS.len()).find(|&i| {
                (12..308).contains(&x) && (0..30).contains(&(i32::from(y) - Self::row_y(i)))
            }) else {
                return false;
            };
            ITEMS[index]
        } else if keys & (DPAD_UP | DPAD_DOWN) != 0 {
            let step = if keys & DPAD_UP != 0 {
                ITEMS.len() - 1
            } else {
                1
            };
            self.menu = Some(ITEMS[(row + step) % ITEMS.len()]);
            return false;
        } else if keys & A != 0 {
            current
        } else {
            return false;
        };
        self.menu = None;
        match selection {
            Menu::Resume => (),
            Menu::Touchpad => self.mode = Mode::Touchpad,
            Menu::Keyboard => {
                if self.mode != Mode::Keyboard {
                    self.shortcut();
                }
            }
            Menu::Direct => self.mode = Mode::Direct,
            Menu::Exit if current != Menu::ConfirmExit => self.menu = Some(Menu::ConfirmExit),
            Menu::Exit | Menu::ConfirmExit => return true,
        }
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub label: &'static str,
    pub vk: u8,
    pub span: u8,
    text: Option<u8>,
}

impl Key {
    const fn new(label: &'static str, vk: u8, span: u8) -> Self {
        Self {
            label,
            vk,
            span,
            text: None,
        }
    }
    fn printable(ascii: u8, vk: u8, span: u8) -> Self {
        Self {
            text: Some(ascii),
            ..Self::new("", vk, span)
        }
    }
    pub fn legend(&self) -> &str {
        match &self.text {
            Some(c @ 33..=126) => core::str::from_utf8(core::slice::from_ref(c)).unwrap(),
            _ => self.label,
        }
    }
}

const MODS: [u8; 3] = [0x10, 0x11, 0x12];
pub const PAD_KEYS: [(u64, u8); 7] = [
    (A, 13),
    (B, 27),
    (X, 32),
    (DPAD_RIGHT, 39),
    (DPAD_LEFT, 37),
    (DPAD_UP, 38),
    (DPAD_DOWN, 40),
];

fn pad_holds(buttons: u64, vk: u8) -> bool {
    PAD_KEYS
        .iter()
        .any(|&(key, code)| code == vk && buttons & key != 0)
}

const PAGE: u8 = 0;
const FN: [&str; 12] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
];

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keyboard {
    pub function: bool,
    mods: u8,
    pub active: Option<u8>,
}

impl Keyboard {
    pub fn latched(&self, vk: u8) -> bool {
        MODS.iter()
            .position(|&m| m == vk)
            .is_some_and(|i| self.mods & (1 << i) != 0)
    }

    pub fn keys(&self, mut visit: impl FnMut(i32, i32, i32, Key)) {
        for row in 0..6 {
            let mut col = 0;
            while col < 10 {
                let key = self.key(row, col);
                visit(
                    6 + col as i32 * 31,
                    34 + row as i32 * 33,
                    i32::from(key.span) * 31 - 2,
                    key,
                );
                col += key.span as usize;
            }
        }
    }

    fn key(&self, row: usize, col: usize) -> Key {
        let shift = self.latched(0x10);
        let byte = |lo: u8, hi: u8, vk| Key::printable(if shift { hi } else { lo }, vk, 1);
        match (row, col) {
            (4, 0) => Key::new("Shift", 0x10, 2),
            (4, 2) => Key::new("Ctrl", 0x11, 2),
            (4, 4) => Key::new("Alt", 0x12, 2),
            (4, 6) => Key::new("Tab", 9, 2),
            (4, _) => Key::new("Del", 46, 2),
            (5, 0) => Key::new(if self.function { "ABC" } else { "Fn" }, PAGE, 2),
            (5, 2) => Key::new("Esc", 27, 2),
            (5, 4) => Key {
                text: Some(b' '),
                ..Key::new("Space", 32, 3)
            },
            (5, _) => Key::new("Enter", 13, 3),
            (0, _) if self.function => Key::new(FN[col], 112 + col as u8, 1),
            (1, 0..=1) if self.function => Key::new(FN[10 + col], 122 + col as u8, 1),
            (1, _) if self.function => {
                let (s, v) = [
                    ("Ins", 45),
                    ("Home", 36),
                    ("End", 35),
                    ("PgU", 33),
                    ("PgD", 34),
                    ("Up", 38),
                    ("Dn", 40),
                    ("Bk", 8),
                ][col - 2];
                Key::new(s, v, 1)
            }
            (2, _) if self.function => byte(
                b"-=[]\\;'`,."[col],
                b"_+{}|:\"~<>"[col],
                [189, 187, 219, 221, 220, 186, 222, 192, 188, 190][col],
            ),
            (3, _) if self.function => {
                let (s, v) = [
                    ("Left", 37),
                    ("Up", 38),
                    ("Down", 40),
                    ("Right", 39),
                    ("Bksp", 8),
                ][col / 2];
                Key::new(s, v, 2)
            }
            (0, _) => byte(b"1234567890"[col], b"!@#$%^&*()"[col], b"1234567890"[col]),
            (2, 9) => Key::new("Bk", 8, 1),
            (3, 7..=9) => byte(b",./"[col - 7], b"<>?"[col - 7], [188, 190, 191][col - 7]),
            _ => {
                let c = [b"qwertyuiop".as_slice(), b"asdfghjkl", b"zxcvbnm"][row - 1][col];
                byte(c, c.to_ascii_uppercase(), c.to_ascii_uppercase())
            }
        }
    }

    pub fn release(&mut self, held: u64, out: &mut Vec<Event>) {
        if let Some(vk) = self.active.take() {
            if !pad_holds(held, vk) {
                out.push(Event::KeyUp { vk: vk.into() });
            }
            for vk in MODS.into_iter().rev().filter(|v| self.latched(*v)) {
                out.push(Event::KeyUp { vk: vk.into() });
            }
            self.mods = 0;
        }
    }

    pub fn tap(&mut self, x: u16, y: u16, held: u64, out: &mut Vec<Event>) {
        self.release(held, out);
        let mut hit = None;
        self.keys(|left, top, w, key| {
            if (left..left + w).contains(&i32::from(x)) && (top..top + 30).contains(&i32::from(y)) {
                hit = Some(key);
            }
        });
        let Some(key) = hit else { return };
        if key.vk == PAGE {
            self.function = !self.function;
            return;
        }
        if let Some(i) = MODS.iter().position(|&m| m == key.vk) {
            self.mods ^= 1 << i;
            return;
        }
        for vk in MODS.into_iter().filter(|v| self.latched(*v)) {
            out.push(Event::KeyDown { vk: vk.into() });
        }
        self.active = Some(key.vk);
        if !pad_holds(held, key.vk) {
            out.push(Event::KeyDown { vk: key.vk.into() });
        }
        if !self.latched(0x11) && !self.latched(0x12) {
            if let Some(c) = key.text {
                out.push(Event::TextInput {
                    text: char::from(c).to_string(),
                });
            }
        }
    }
}
