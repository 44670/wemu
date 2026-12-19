// SPDX-License-Identifier: Apache-2.0
//! Preserve the guest aspect ratio on a panel whose wide-mode columns
//! have half the physical pitch of its rows.
use super::input::{Mouse, BUTTON_Y};
use super::{
    panel::{Keyboard, Menu, Mode, Panel, ITEMS},
    pointer,
};
use crate::{hle, Emulator, Error, Result};
use alloc::vec::Vec;
use core::ffi::{c_char, CStr};
use three_dos::{
    pixel_font,
    video::{self, TopMode},
};

extern "C" {
    fn d3_text(screen: u32, x: i32, y: i32, scale: u32, color: u16, text: *const c_char);
    fn d3_fill_rect(screen: u32, x: i32, y: i32, w: i32, h: i32, color: u16);
    fn d3_fill_circle(screen: u32, x: i32, y: i32, radius: i32, color: u16);
}

const INK: u16 = 0x0883;
const PAD: u16 = 0x1126;
const GRID: u16 = 0x2209;
const MUTED: u16 = 0x84d5;
const WHITE: u16 = 0xefdf;
const MINT: u16 = 0x56f6;
const GOLD: u16 = 0xfe6d;

fn box_at(x: i32, y: i32, w: i32, h: i32, c: u16) {
    unsafe { d3_fill_rect(1, x, y, w, h, c) }
}
fn dot(x: i32, y: i32, radius: i32, c: u16) {
    unsafe { d3_fill_circle(1, x, y, radius, c) }
}
fn label(x: i32, y: i32, scale: u32, c: u16, s: &CStr) {
    unsafe { d3_text(1, x, y, scale, c, s.as_ptr()) }
}

fn touchpad(mouse: &Mouse) {
    box_at(0, 0, 320, 240, INK);
    label(14, 10, 2, WHITE, c"wemu");
    dot(76, 16, 3, MINT);
    label(
        90,
        13,
        1,
        MUTED,
        if mouse.zoom {
            c"Y  FULL VIEW"
        } else {
            c"Y  ZOOM"
        },
    );
    label(223, 13, 1, MINT, c"START  MENU");
    box_at(8, 34, 304, 155, GRID);
    box_at(9, 35, 302, 153, PAD);
    for y in (46..184).step_by(12) {
        for x in (16..306).step_by(12) {
            box_at(x, y, 2, 2, GRID);
        }
    }
    box_at(50, 80, 220, 64, PAD);
    label(82, 94, 2, MINT, c"SLIDE TO MOVE");
    label(79, 117, 1, WHITE, c"TAP CLICK  /  TAP+HOLD DRAG");
    label(107, 151, 1, MUTED, c"SELECT  KEYBOARD");
    if let Some((x, y)) = mouse.touch() {
        dot(x.into(), y.into(), 9, MINT);
        dot(x.into(), y.into(), 6, INK);
    }
    let y = BUTTON_Y as i32;
    for (left, pressed, color, text) in [
        (8, mouse.buttons & 1 != 0, MINT, c"L   LEFT"),
        (162, mouse.buttons & 2 != 0, GOLD, c"R   RIGHT"),
    ] {
        box_at(left, y, 150, 37, if pressed { color } else { PAD });
        box_at(left, y, 150, 2, color);
        label(
            left + 21,
            y + 12,
            2,
            if pressed { INK } else { WHITE },
            text,
        );
    }
}

fn pause_menu(panel: Panel, selected: Menu) {
    box_at(0, 0, 320, 240, INK);
    label(15, 12, 2, WHITE, c"wemu");
    dot(76, 18, 3, GOLD);
    label(88, 15, 1, GOLD, c"PAUSED");
    label(231, 15, 1, MUTED, c"START  BACK");
    for (i, &item) in ITEMS.iter().enumerate() {
        let y = Panel::row_y(i);
        let current = i == selected.row();
        let color = if item == Menu::Exit { GOLD } else { MINT };
        let bg = if current { color } else { PAD };
        box_at(12, y, 296, 30, bg);
        let active = matches!(
            (item, panel.mode),
            (Menu::Touchpad, Mode::Touchpad)
                | (Menu::Keyboard, Mode::Keyboard)
                | (Menu::Direct, Mode::Direct)
        );
        if active {
            dot(292, y + 15, 4, if current { INK } else { MINT });
        }
        let title = if current {
            selected.label()
        } else {
            item.label()
        };
        pixel_font::draw(
            1,
            23,
            y + 3,
            2,
            if current {
                INK
            } else if item == Menu::Exit {
                GOLD
            } else {
                WHITE
            },
            title,
        );
    }
    if selected == Menu::ConfirmExit {
        label(
            17,
            221,
            1,
            GOLD,
            c"A  Exit and lose unsaved progress   B  Cancel",
        );
    } else {
        label(
            17,
            221,
            1,
            MUTED,
            c"D-pad  Move     A  Choose     B  Resume",
        );
    }
}

fn keyboard(keys: Keyboard) {
    box_at(0, 0, 320, 240, INK);
    label(9, 10, 2, WHITE, c"Keyboard");
    label(124, 14, 1, MUTED, c"SELECT  BACK");
    label(237, 14, 1, MINT, c"START  MENU");
    keys.keys(|x, y, w, key| {
        let text = key.legend();
        let scale = if text.len() as i32 * 12 <= w { 2 } else { 1 };
        let active = keys.active == Some(key.vk) || keys.latched(key.vk);
        let action = matches!(key.vk, 0 | 8 | 13 | 27 | 46);
        let bg = if active {
            MINT
        } else if action {
            GRID
        } else {
            PAD
        };
        let ink = if active {
            INK
        } else if key.vk == 13 {
            MINT
        } else if action {
            GOLD
        } else {
            WHITE
        };
        box_at(x, y, w, 30, bg);
        box_at(x + 2, y + 28, w - 4, 2, if active { WHITE } else { GRID });
        pixel_font::draw(
            1,
            x + (w - text.len() as i32 * 6 * scale) / 2,
            y + (28 - 12 * scale) / 2,
            scale as u32,
            ink,
            text,
        );
    });
}

fn direct_legend() {
    pixel_font::draw(0, 32, 34, 2, MINT, "wemu  /  Direct touch");
    for (row, text) in [
        "Touch the lower screen to click or drag.",
        "L / R    Left / right mouse button",
        "A / B    Enter / Escape     X    Space",
        "Y        Zoom               D-pad    Arrows",
        "SELECT   Keyboard           START    Menu",
    ]
    .iter()
    .enumerate()
    {
        pixel_font::draw(
            0,
            32,
            86 + row as i32 * 23,
            1,
            if row == 0 { WHITE } else { MUTED },
            text,
        );
    }
}

pub fn message(text: &CStr, failure: bool) {
    let color = if failure { GOLD } else { MINT };
    video::with_framebuffers(|fb| {
        fb.top.fill(INK);
        fb.bottom.fill(INK);
    });
    label(20, 68, 3, WHITE, c"wemu");
    box_at(20, 102, 280, 2, color);
    label(20, 124, 1, color, text);
    video::present();
}

// Keep prompts in 400-column mode. Wide scanout starts with the guest.
fn prompt(title: &str) {
    video::with_framebuffers(|fb| {
        fb.top.fill(INK);
        fb.bottom.fill(INK);
    });
    pixel_font::draw(0, 22, 18, 1, MINT, "wemu  /  WINDOWS");
    pixel_font::draw(0, 22, 48, 2, WHITE, title);
    box_at(20, 166, 280, 46, PAD);
}

pub fn select_exe(from_menu: bool, usb: bool) {
    prompt("Select an EXE");
    pixel_font::draw(
        0,
        22,
        94,
        1,
        WHITE,
        "Open the 3DOS menu and choose your game's .exe file.",
    );
    pixel_font::draw(0, 22, 114, 1, WHITE, "The menu starts wemu for you.");
    pixel_font::draw(0, 22, 158, 1, MUTED, "Suggested game folder");
    pixel_font::draw(0, 22, 179, 2, MINT, "/3dos/games/windows");
    label(20, 26, 2, MINT, c"wemu");
    label(20, 72, 2, WHITE, c"No game selected");
    label(
        20,
        107,
        1,
        MUTED,
        if usb {
            c"USB console: run /path/to/game.exe"
        } else {
            c"Choose a Windows EXE in the 3DOS menu."
        },
    );
    label(
        52,
        182,
        2,
        MINT,
        if from_menu {
            c"B / Tap for menu"
        } else {
            c"B / Tap to exit"
        },
    );
    video::present();
}

pub fn interpreter(path: &str, reason: &str) {
    prompt("This EXE can run faster");
    pixel_font::draw(
        0,
        22,
        86,
        1,
        WHITE,
        "Without a usable AOT file, wemu runs this EXE",
    );
    pixel_font::draw(0, 22, 102, 1, WHITE, "with the slower x86 interpreter.");
    pixel_font::draw(0, 22, 133, 1, MUTED, "On your computer, clone");
    pixel_font::draw(0, 22, 151, 2, MINT, "github.com/44670/wemu");
    pixel_font::draw(
        0,
        22,
        187,
        1,
        WHITE,
        "Ask an AI agent to build a 3DS AOT file for this EXE.",
    );
    pixel_font::draw(
        0,
        22,
        203,
        1,
        WHITE,
        "Copy the .wemu.aot file next to the EXE on your SD card.",
    );
    let name = path.rsplit('/').next().unwrap_or(path);
    label(20, 24, 2, GOLD, c"Interpreter mode");
    pixel_font::draw(1, 20, 60, 1, WHITE, name);
    let status = match reason {
        "no readable sidecar" => "No readable AOT file",
        "AOT disabled in this build" => reason,
        _ => "AOT file rejected",
    };
    pixel_font::draw(1, 20, 86, 1, GOLD, status);
    if status == "AOT file rejected" {
        pixel_font::draw(1, 20, 103, 1, MUTED, reason);
    }
    label(20, 140, 1, MUTED, c"B  Back");
    label(46, 182, 2, MINT, c"A / Tap to continue");
    video::present();
}

pub fn notice(title: &CStr, detail: &CStr) {
    video::with_framebuffers(|fb| {
        fb.top.fill(INK);
        fb.bottom.fill(INK);
    });
    label(20, 24, 2, MINT, c"wemu");
    label(20, 76, 2, WHITE, title);
    label(20, 108, 1, MUTED, detail);
    box_at(20, 166, 280, 46, PAD);
    label(52, 182, 2, MINT, c"B / Tap for menu");
    video::present();
}

fn blend(a: u16, b: u16) -> u16 {
    (a & b) + (((a ^ b) & 0xf7de) >> 1)
}

fn draw_640(output: &mut [u16], bytes: &[u8], pitch: usize) {
    for (pair, dst) in bytes
        .chunks_exact(pitch * 2)
        .zip(output.chunks_exact_mut(800))
    {
        let (top, bottom) = pair.split_at(pitch);
        for ((a, b), pixel) in top
            .chunks_exact(2)
            .zip(bottom.chunks_exact(2))
            .zip(&mut dst[80..720])
        {
            *pixel = blend(
                u16::from_le_bytes([a[0], a[1]]),
                u16::from_le_bytes([b[0], b[1]]),
            );
        }
    }
}

fn resample(
    out: &mut [u16],
    cols: usize,
    width: usize,
    height: usize,
    focus: Option<(u32, u32)>,
    pixel: impl Fn(usize, usize) -> u16,
) {
    let xscale = pointer::scale(cols);
    // A wide panel has two columns per square pixel. In reading mode
    // preserve every guest row, keeping the pointer inside the crop.
    if let Some(pos) = focus {
        let (left, top, w, h) = pointer::crop(cols, width, height, pos);
        for row in 0..h {
            let start = (row + (240 - h) / 2) * cols + (cols - w * xscale) / 2;
            for (col, dst) in out[start..start + w * xscale]
                .chunks_exact_mut(xscale)
                .enumerate()
            {
                dst.fill(pixel(left + col, top + row));
            }
        }
        return;
    }
    let (w, h) = pointer::fit(cols, width, height);
    for y in 0..h {
        let start = (y + (240 - h) / 2) * cols + (cols - w) / 2;
        let y0 = y * height / h;
        let y1 = ((y + 1) * height / h).saturating_sub(1).max(y0);
        let mut sx = 0;
        let step = (width << 16) / w;
        for p in &mut out[start..start + w] {
            *p = blend(pixel(sx >> 16, y0), pixel(sx >> 16, y1));
            sx += step;
        }
    }
}

pub struct Lcd {
    generation: u64,
    surface: (u32, u32, u32),
    image: Vec<u16>,
    panel: Panel,
    legend_pages: u8,
    rgba: Vec<u8>,
    pad: (u8, Option<(u16, u16)>),
    focus: Option<(u32, u32)>,
    cursor: Option<(u32, u32)>,
    pub frames: u32,
    pub hwnd: u32,
    cols: usize,
    last: u32,
    present_us: u64,
}
impl Lcd {
    pub fn new() -> Self {
        let cols = video::top_mode().width();
        Self {
            generation: 0,
            surface: (0, 0, 0),
            image: vec![0; cols * 240],
            panel: Panel::default(),
            legend_pages: 0,
            rgba: Vec::new(),
            pad: (255, None),
            focus: None,
            cursor: None,
            frames: 0,
            hwnd: 0,
            cols,
            last: 0,
            present_us: 0,
        }
    }
    pub fn update(&mut self, emu: &mut Emulator, mouse: &mut Mouse) -> Result<()> {
        let generation = hle::presentation_generation(emu);
        let pad = (mouse.buttons, mouse.touch());
        let visible = emu.hle.cursor_visible();
        let mut focus = mouse.focus();
        let panel_changed = self.panel != mouse.panel;
        let direct = mouse.panel.mode == Mode::Direct;
        let switch = direct != (self.cols == 320);
        let redraw = generation != self.generation || focus != self.focus || switch;
        let cursor = (visible && self.surface.0 != 0).then(|| mouse.position());
        if !redraw && !panel_changed && pad == self.pad && cursor == self.cursor {
            return Ok(());
        }
        let start = three_dos::time_us();
        if !panel_changed && start.wrapping_sub(self.last) < 12_000 {
            return Ok(());
        }
        if switch {
            video::set_top_mode(if direct { TopMode::Mono } else { TopMode::Wide });
            self.cols = if direct {
                320
            } else {
                video::top_mode().width()
            };
            self.image.resize(self.cols * 240, 0);
            self.image.fill(0);
            self.legend_pages = if direct { 2 } else { 0 };
        }
        let mut changed = panel_changed || pad != self.pad || cursor != self.cursor;
        if redraw {
            if self.focus.is_some() != focus.is_some() {
                self.image.fill(0);
            }
            if let Some((handle, w, h)) = emu.presentation_screenshot_surface() {
                if w == 0 || h == 0 || w > 4096 || h > 4096 {
                    return Err(Error::Hle(
                        "guest client exceeds LCD conversion bounds".into(),
                    ));
                }
                if self.surface != (handle, w, h) {
                    let snapshot = hle::presentation_snapshot(emu);
                    self.hwnd = snapshot
                        .windows
                        .iter()
                        .rev()
                        .find(|window| window.client_surface == handle && window.visible)
                        .map_or(0, |window| window.hwnd);
                    self.surface = (handle, w, h);
                    mouse.resize(w, h);
                    focus = mouse.focus();
                    self.image.fill(0);
                    eprintln!(
                        "LCD {}x{} -> {}x240 hwnd={:08x}",
                        w, h, self.cols, self.hwnd
                    );
                }
                let (width, height) = (w as usize, h as usize);
                if let Some((source, pitch)) = hle::rgb565_source(emu, handle)? {
                    if focus.is_none() && (w, h, self.cols) == (640, 480, 800) {
                        draw_640(&mut self.image, source, pitch);
                    } else {
                        resample(&mut self.image, self.cols, width, height, focus, |x, y| {
                            let i = y * pitch + x * 2;
                            u16::from_le_bytes([source[i], source[i + 1]])
                        });
                    }
                } else {
                    hle::surface_rgba_rect(emu, handle, 0, 0, w as i32, h as i32, &mut self.rgba)?;
                    resample(&mut self.image, self.cols, width, height, focus, |x, y| {
                        let i = 4 * (y * width + x);
                        let px = &self.rgba[i..i + 3];
                        ((px[0] as u16 >> 3) << 11)
                            | ((px[1] as u16 >> 2) << 5)
                            | (px[2] as u16 >> 3)
                    });
                }
                changed = true;
            }
            self.focus = focus;
            hle::ack_present(emu, generation);
            self.generation = generation;
        }
        if changed {
            // Mouse movement can be the only change on an idle GDI window.
            // Reuse the converted image and overlay the arrow after rotation.
            let (handle, width, height) = self.surface;
            self.cursor = (visible && handle != 0).then(|| mouse.position());
            video::with_framebuffers(|fb| {
                if direct && self.legend_pages > 0 {
                    fb.top.fill(INK);
                }
                let dst = if direct { fb.bottom } else { fb.top };
                video::copy_rgb565(dst, &self.image);
                if let Some(pos) = self.cursor {
                    let point =
                        pointer::project(self.cols, width as usize, height as usize, pos, focus);
                    pointer::draw(dst, point);
                }
            });
            if direct && self.legend_pages > 0 {
                direct_legend();
                self.legend_pages -= 1;
            }
            match (mouse.panel.menu, mouse.panel.mode) {
                (Some(menu), _) => pause_menu(mouse.panel, menu),
                (_, Mode::Keyboard) => keyboard(mouse.panel.keyboard),
                (_, Mode::Touchpad) => touchpad(mouse),
                (_, Mode::Direct) => (),
            }
            self.panel = mouse.panel;
            video::present();
            self.last = three_dos::time_us();
            self.present_us += self.last.wrapping_sub(start) as u64;
            self.frames += 1;
            self.pad = pad;
        }
        Ok(())
    }
    pub fn status(&self) {
        eprintln!(
            "mode={:?} menu={:?} columns={}",
            self.panel.mode, self.panel.menu, self.cols
        );
        let hash = three_dos::crc32(0, unsafe {
            core::slice::from_raw_parts(self.image.as_ptr().cast(), self.image.len() * 2)
        });
        eprintln!(
            "frames={} surface={}x{} crc={:08x} present_us={} time_us={} cursor={}",
            self.frames,
            self.surface.1,
            self.surface.2,
            hash,
            self.present_us,
            three_dos::time_us(),
            self.cursor.is_some()
        );
    }
}
pub fn initialize() {
    if !video::set_top_mode(TopMode::Wide) {
        eprintln!("Wide mode unavailable, using 400 columns");
    }
    message(c"Starting Win32 application...", false);
}
