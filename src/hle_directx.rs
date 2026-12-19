const DDSCAPS_PRIMARYSURFACE: u32 = 0x0000_0200;
const DDSCAPS_BACKBUFFER: u32 = 0x0000_0004;
const DDBLT_COLORFILL: u32 = 0x0000_0400;
const DDBLT_KEYSRC: u32 = 0x0000_8000;
const DDBLT_KEYSRCOVERRIDE: u32 = 0x0001_0000;
const DDBLTFAST_SRCCOLORKEY: u32 = 0x0000_0001;
const DDBLTFX_FILL_COLOR_OFFSET: u32 = 80;
const DDBLTFX_SRC_COLOR_KEY_OFFSET: u32 = 92;
const DDSD_CAPS: u32 = 0x0000_0001;
const DDSD_HEIGHT: u32 = 0x0000_0002;
const DDSD_WIDTH: u32 = 0x0000_0004;
const DDSD_PITCH: u32 = 0x0000_0008;
const DDSD_LPSURFACE: u32 = 0x0000_0800;
const DDSD_PIXELFORMAT: u32 = 0x0000_1000;
const DDPF_PALETTEINDEXED8: u32 = 0x0000_0020;
const DDPF_RGB: u32 = 0x0000_0040;
const SURFACE_GUARD_SIZE: u32 = PAGE_SIZE;



#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RectI {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}

impl RectI {
    fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    fn is_empty(self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    fn area(self) -> i64 {
        if self.is_empty() {
            0
        } else {
            self.width() as i64 * self.height() as i64
        }
    }

    fn clipped_to_surface(self, width: u32, height: u32) -> Option<Self> {
        let clipped = RectI {
            left: self.left.max(0).min(width as i32),
            top: self.top.max(0).min(height as i32),
            right: self.right.max(0).min(width as i32),
            bottom: self.bottom.max(0).min(height as i32),
        };
        (!clipped.is_empty()).then_some(clipped)
    }

    fn contains(self, other: Self) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }

    fn overlaps(self, other: Self) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    fn union(self, other: Self) -> Self {
        RectI {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

#[derive(Clone, Copy)]
struct SurfaceInfo {
    obj: u32,
    width: u32,
    height: u32,
    bpp: u32,
    pitch: u32,
    caps: u32,
    palette: u32,
    buffer: u32,
    color_key_low: u32,
    color_key_high: u32,
    has_color_key: bool,
}

impl SurfaceInfo {
    fn bytes_per_pixel(self) -> u32 {
        match self.bpp {
            0..=8 => 1,
            9..=16 => 2,
            17..=24 => 3,
            _ => 4,
        }
    }

    fn full_rect(self) -> RectI {
        RectI {
            left: 0,
            top: 0,
            right: self.width as i32,
            bottom: self.height as i32,
        }
    }
}

const DIRTY_SET_CAPACITY: usize = 32;

#[derive(Clone)]
struct DirtySet {
    rects: [RectI; DIRTY_SET_CAPACITY],
    len: usize,
    full: bool,
}

impl DirtySet {
    fn new() -> Self {
        Self {
            rects: [RectI {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            }; DIRTY_SET_CAPACITY],
            len: 0,
            full: false,
        }
    }

    fn mark(&mut self, width: u32, height: u32, rect: RectI) -> bool {
        let Some(mut pending) = rect.clipped_to_surface(width, height) else {
            return false;
        };
        if self.full {
            return true;
        }

        loop {
            let mut merged = false;
            let mut index = 0;
            while index < self.len {
                let existing = self.rects[index];
                if existing.contains(pending) {
                    return true;
                }
                if pending.contains(existing) {
                    self.remove(index);
                    continue;
                }
                if pending.overlaps(existing) {
                    let joined = pending.union(existing);
                    if joined.area() < pending.area().saturating_add(existing.area()) {
                        pending = joined;
                        self.remove(index);
                        merged = true;
                        continue;
                    }
                }
                index += 1;
            }
            if !merged {
                break;
            }
        }

        if self.len == DIRTY_SET_CAPACITY {
            self.mark_full();
        } else {
            self.rects[self.len] = pending;
            self.len += 1;
        }
        true
    }

    fn mark_full(&mut self) {
        self.len = 0;
        self.full = true;
    }

    #[allow(dead_code)]
    fn clear(&mut self) {
        self.len = 0;
        self.full = false;
    }

    #[allow(dead_code)]
    fn rects(&self, width: u32, height: u32) -> Vec<RectI> {
        if self.full {
            return RectI {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            }
            .clipped_to_surface(width, height)
            .into_iter()
            .collect();
        }
        self.rects[..self.len].to_vec()
    }

    fn remove(&mut self, index: usize) {
        debug_assert!(index < self.len);
        self.len -= 1;
        self.rects[index] = self.rects[self.len];
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
enum SurfaceRole {
    Bitmap,
    WindowClient { hwnd: u32 },
    DirectDrawPrimary { hwnd: u32 },
    DirectDrawBackBuffer { owner: u32 },
    DirectDrawOffscreen,
}

fn surface_role_for_caps(caps: u32) -> SurfaceRole {
    if (caps & DDSCAPS_PRIMARYSURFACE) != 0 {
        SurfaceRole::DirectDrawPrimary { hwnd: 0 }
    } else if (caps & DDSCAPS_BACKBUFFER) != 0 {
        SurfaceRole::DirectDrawBackBuffer { owner: 0 }
    } else {
        SurfaceRole::DirectDrawOffscreen
    }
}

#[derive(Clone)]
#[allow(dead_code)]
struct GuestSurface {
    handle: u32,
    width: u32,
    height: u32,
    bpp: u32,
    pitch: u32,
    buffer: u32,
    palette: u32,
    role: SurfaceRole,
    generation: u64,
    dirty: DirtySet,
}

impl GuestSurface {
    fn from_info(info: SurfaceInfo, role: SurfaceRole) -> Self {
        Self {
            handle: info.obj,
            width: info.width,
            height: info.height,
            bpp: info.bpp,
            pitch: info.pitch,
            buffer: info.buffer,
            palette: info.palette,
            role,
            generation: 0,
            dirty: DirtySet::new(),
        }
    }

    fn refresh(&mut self, info: SurfaceInfo) {
        let geometry_changed = self.width != info.width
            || self.height != info.height
            || self.bpp != info.bpp
            || self.pitch != info.pitch
            || self.buffer != info.buffer;
        self.width = info.width;
        self.height = info.height;
        self.bpp = info.bpp;
        self.pitch = info.pitch;
        self.buffer = info.buffer;
        self.palette = info.palette;
        if geometry_changed {
            self.dirty.clear();
        }
    }

    fn mark_dirty(&mut self, rect: RectI) -> bool {
        if self.dirty.mark(self.width, self.height, rect) {
            self.generation = self.generation.saturating_add(1);
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct PresentationSnapshot {
    pub(crate) windows: Vec<WindowSnapshot>,
    pub(crate) surfaces: Vec<SurfaceSnapshot>,
    pub(crate) active_hwnd: u32,
    pub(crate) focus_hwnd: u32,
    pub(crate) capture_hwnd: u32,
    pub(crate) generation: u64,
    pub(crate) popup_menu: Option<PopupMenuSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct WindowSnapshot {
    pub(crate) hwnd: u32,
    pub(crate) parent: u32,
    pub(crate) z: u32,
    pub(crate) title: String,
    pub(crate) class_name: String,
    pub(crate) rect: WindowRect,
    pub(crate) client_rect: WindowRect,
    pub(crate) visible: bool,
    pub(crate) enabled: bool,
    pub(crate) ddraw_owned: bool,
    pub(crate) client_surface: u32,
    pub(crate) style: u32,
    pub(crate) ex_style: u32,
    pub(crate) menu: Vec<MenuItemSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct MenuItemSnapshot {
    pub(crate) id: u32,
    pub(crate) text: String,
    pub(crate) separator: bool,
    pub(crate) enabled: bool,
    pub(crate) checked: bool,
    pub(crate) items: Vec<MenuItemSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct PopupMenuSnapshot {
    pub(crate) owner: u32,
    pub(crate) rect: WindowRect,
    pub(crate) items: Vec<MenuItemSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct SurfaceSnapshot {
    pub(crate) handle: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bpp: u32,
    pub(crate) pitch: u32,
    pub(crate) generation: u64,
    pub(crate) dirty_rects: Vec<RectI>,
}

#[allow(dead_code)]
pub(crate) fn presentation_snapshot(emu: &Emulator) -> PresentationSnapshot {
    let mut windows = emu.hle.windows.values().collect::<Vec<_>>();
    windows.sort_by_key(|window| snapshot_window_z_key(emu, window));

    let windows = windows
        .into_iter()
        .enumerate()
        .map(|(z, window)| {
            let (client_left, client_top, client_right, client_bottom) =
                window_client_rect(emu, window.hwnd);
            WindowSnapshot {
                hwnd: window.hwnd,
                parent: window.parent,
                z: z.min(u32::MAX as usize) as u32,
                title: window.text.clone(),
                class_name: window.class_name.clone(),
                rect: window.rect,
                client_rect: WindowRect {
                    left: client_left,
                    top: client_top,
                    right: client_right,
                    bottom: client_bottom,
                },
                visible: window.visible,
                enabled: window.enabled,
                ddraw_owned: window.ddraw_owned,
                client_surface: snapshot_client_surface(&emu.hle, window),
                style: window.style,
                ex_style: window.ex_style,
                menu: emu
                    .hle
                    .window_menu_handle(window)
                    .map(|menu| snapshot_menu_items(&emu.hle, menu, &mut Vec::new()))
                    .unwrap_or_default(),
            }
        })
        .collect();

    let mut surfaces = emu.hle.guest_surfaces.values().collect::<Vec<_>>();
    surfaces.sort_by_key(|surface| surface.handle);
    let surfaces = surfaces
        .into_iter()
        .map(|surface| SurfaceSnapshot {
            handle: surface.handle,
            width: surface.width,
            height: surface.height,
            bpp: surface.bpp,
            pitch: surface.pitch,
            generation: surface.generation,
            dirty_rects: surface.dirty.rects(surface.width, surface.height),
        })
        .collect();

    let popup_menu = emu.hle.active_popup_menu.as_ref().map(|popup| {
        let left = popup.items.iter().map(|item| item.rect.left).min().unwrap_or(0);
        let top = popup.items.iter().map(|item| item.rect.top).min().unwrap_or(0);
        let right = popup.items.iter().map(|item| item.rect.right).max().unwrap_or(left);
        let bottom = popup.items.iter().map(|item| item.rect.bottom).max().unwrap_or(top);
        PopupMenuSnapshot {
            owner: popup.owner,
            rect: WindowRect { left, top, right, bottom },
            items: snapshot_menu_items(&emu.hle, popup.menu, &mut Vec::new()),
        }
    });

    PresentationSnapshot {
        windows,
        surfaces,
        active_hwnd: snapshot_active_hwnd(emu),
        focus_hwnd: emu.hle.focus_window,
        capture_hwnd: emu.hle.capture_window,
        generation: emu.hle.presentation_generation,
        popup_menu,
    }
}

pub fn presentation_generation(emu: &Emulator) -> u64 {
    emu.hle.presentation_generation
}

pub fn presentation_snapshot_json(emu: &Emulator) -> Vec<u8> {
    let snapshot = presentation_snapshot(emu);
    let mut out = String::new();
    out.push('{');
    out.push_str("\"windows\":[");
    for (index, window) in snapshot.windows.iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        out.push('{');
        push_json_u32(&mut out, "hwnd", window.hwnd, false);
        push_json_u32(&mut out, "parent", window.parent, true);
        push_json_u32(&mut out, "z", window.z, true);
        out.push_str(",\"title\":");
        crate::push_json_string(&mut out, &window.title);
        out.push_str(",\"class_name\":");
        crate::push_json_string(&mut out, &window.class_name);
        out.push_str(",\"rect\":");
        push_window_rect_json(&mut out, window.rect);
        out.push_str(",\"client_rect\":");
        push_window_rect_json(&mut out, window.client_rect);
        push_json_bool(&mut out, "visible", window.visible);
        push_json_bool(&mut out, "enabled", window.enabled);
        push_json_bool(&mut out, "ddraw_owned", window.ddraw_owned);
        push_json_u32(&mut out, "client_surface", window.client_surface, true);
        push_json_u32(&mut out, "style", window.style, true);
        push_json_u32(&mut out, "ex_style", window.ex_style, true);
        out.push_str(",\"menu\":");
        push_menu_items_json(&mut out, &window.menu);
        out.push('}');
    }
    out.push_str("],\"surfaces\":[");
    for (index, surface) in snapshot.surfaces.iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        out.push('{');
        push_json_u32(&mut out, "handle", surface.handle, false);
        push_json_u32(&mut out, "width", surface.width, true);
        push_json_u32(&mut out, "height", surface.height, true);
        push_json_u32(&mut out, "bpp", surface.bpp, true);
        push_json_u32(&mut out, "pitch", surface.pitch, true);
        push_json_u64(&mut out, "generation", surface.generation, true);
        out.push_str(",\"dirty_rects\":[");
        for (rect_index, rect) in surface.dirty_rects.iter().enumerate() {
            if rect_index != 0 {
                out.push(',');
            }
            push_rect_i_json(&mut out, *rect);
        }
        out.push_str("]}");
    }
    out.push(']');
    push_json_u32(&mut out, "active_hwnd", snapshot.active_hwnd, true);
    push_json_u32(&mut out, "focus_hwnd", snapshot.focus_hwnd, true);
    push_json_u32(&mut out, "capture_hwnd", snapshot.capture_hwnd, true);
    push_json_u64(&mut out, "generation", snapshot.generation, true);
    out.push_str(",\"popup_menu\":");
    if let Some(popup) = &snapshot.popup_menu {
        out.push('{');
        push_json_u32(&mut out, "owner", popup.owner, false);
        out.push_str(",\"rect\":");
        push_window_rect_json(&mut out, popup.rect);
        out.push_str(",\"items\":");
        push_menu_items_json(&mut out, &popup.items);
        out.push('}');
    } else {
        out.push_str("null");
    }
    out.push('}');
    out.into_bytes()
}

fn snapshot_menu_items(hle: &Hle, menu: u32, ancestors: &mut Vec<u32>) -> Vec<MenuItemSnapshot> {
    const MAX_MENU_DEPTH: usize = 16;
    if ancestors.len() >= MAX_MENU_DEPTH || ancestors.contains(&menu) {
        return Vec::new();
    }
    let Some(menu_state) = hle.menu(menu) else {
        return Vec::new();
    };
    ancestors.push(menu);
    let items = menu_state
        .items
        .iter()
        .map(|item| MenuItemSnapshot {
            id: item.id,
            text: item.text.clone(),
            separator: item.separator,
            enabled: item.enabled,
            checked: item.checked,
            items: (item.submenu != 0)
                .then(|| snapshot_menu_items(hle, item.submenu, ancestors))
                .unwrap_or_default(),
        })
        .collect();
    ancestors.pop();
    items
}

fn push_menu_items_json(out: &mut String, items: &[MenuItemSnapshot]) {
    out.push('[');
    for (index, item) in items.iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        out.push('{');
        push_json_u32(out, "id", item.id, false);
        out.push_str(",\"text\":");
        crate::push_json_string(out, &item.text);
        push_json_bool(out, "separator", item.separator);
        push_json_bool(out, "enabled", item.enabled);
        push_json_bool(out, "checked", item.checked);
        out.push_str(",\"items\":");
        push_menu_items_json(out, &item.items);
        out.push('}');
    }
    out.push(']');
}

pub fn surface_rgba_rect(
    emu: &Emulator,
    surf: u32,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    out: &mut Vec<u8>,
) -> Result<()> {
    let surface = read_surface_info(emu, surf)?;
    let Some(rect) = (RectI {
        left,
        top,
        right,
        bottom,
    })
    .clipped_to_surface(surface.width, surface.height) else {
        out.clear();
        return Ok(());
    };
    let width = rect.width() as u32;
    let height = rect.height() as u32;
    let len = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| Error::Hle(format!("surface RGBA readback overflow {width}x{height}")))?;
    out.clear();
    out.resize(len as usize, 0);

    let bytes_per_pixel = surface.bytes_per_pixel() as usize;
    let palette = (surface.bpp <= 8).then(|| read_palette_rgba(emu, surface.palette));
    for row in 0..height as usize {
        let src = surface
            .buffer
            .checked_add((rect.top as u32 + row as u32).saturating_mul(surface.pitch))
            .and_then(|addr| {
                addr.checked_add((rect.left as u32).saturating_mul(bytes_per_pixel as u32))
            })
            .ok_or_else(|| Error::Hle(format!("surface RGBA readback address overflow {surf:08x}")))?;
        let row_bytes = width as usize * bytes_per_pixel;
        let bytes = emu.memory.read_slice(src, row_bytes)?;
        let dst_row = &mut out[row * width as usize * 4..(row + 1) * width as usize * 4];
        match surface.bpp {
            0..=8 => {
                let palette = palette.as_ref().unwrap();
                for (x, index) in bytes.iter().take(width as usize).enumerate() {
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&palette[*index as usize]);
                }
            }
            9..=15 => {
                for x in 0..width as usize {
                    let value = u16::from_le_bytes([bytes[x * 2], bytes[x * 2 + 1]]);
                    let r = ((value >> 10) & 0x1f) as u8;
                    let g = ((value >> 5) & 0x1f) as u8;
                    let b = (value & 0x1f) as u8;
                    write_rgba(dst_row, x, expand5(r), expand5(g), expand5(b));
                }
            }
            16 => {
                for x in 0..width as usize {
                    let value = u16::from_le_bytes([bytes[x * 2], bytes[x * 2 + 1]]);
                    let r = ((value >> 11) & 0x1f) as u8;
                    let g = ((value >> 5) & 0x3f) as u8;
                    let b = (value & 0x1f) as u8;
                    write_rgba(dst_row, x, expand5(r), expand6(g), expand5(b));
                }
            }
            17..=24 => {
                for x in 0..width as usize {
                    write_rgba(dst_row, x, bytes[x * 3 + 2], bytes[x * 3 + 1], bytes[x * 3]);
                }
            }
            _ => {
                for x in 0..width as usize {
                    write_rgba(dst_row, x, bytes[x * 4 + 2], bytes[x * 4 + 1], bytes[x * 4]);
                }
            }
        }
    }
    Ok(())
}

pub fn ack_present(emu: &mut Emulator, generation: u64) -> bool {
    if emu.hle.presentation_generation != generation {
        return false;
    }
    for surface in emu.hle.guest_surfaces.values_mut() {
        surface.dirty.clear();
    }
    emu.hle.hle_windows_dirty = false;
    true
}

fn push_json_u32(out: &mut String, name: &str, value: u32, comma: bool) {
    if comma {
        out.push(',');
    }
    out.push('"');
    out.push_str(name);
    out.push_str("\":");
    out.push_str(&value.to_string());
}

fn push_json_u64(out: &mut String, name: &str, value: u64, comma: bool) {
    if comma {
        out.push(',');
    }
    out.push('"');
    out.push_str(name);
    out.push_str("\":");
    out.push_str(&value.to_string());
}

fn push_json_bool(out: &mut String, name: &str, value: bool) {
    out.push(',');
    out.push('"');
    out.push_str(name);
    out.push_str("\":");
    out.push_str(if value { "true" } else { "false" });
}

fn push_window_rect_json(out: &mut String, rect: WindowRect) {
    out.push('{');
    push_json_i32(out, "left", rect.left, false);
    push_json_i32(out, "top", rect.top, true);
    push_json_i32(out, "right", rect.right, true);
    push_json_i32(out, "bottom", rect.bottom, true);
    out.push('}');
}

fn push_rect_i_json(out: &mut String, rect: RectI) {
    out.push('{');
    push_json_i32(out, "left", rect.left, false);
    push_json_i32(out, "top", rect.top, true);
    push_json_i32(out, "right", rect.right, true);
    push_json_i32(out, "bottom", rect.bottom, true);
    out.push('}');
}

fn push_json_i32(out: &mut String, name: &str, value: i32, comma: bool) {
    if comma {
        out.push(',');
    }
    out.push('"');
    out.push_str(name);
    out.push_str("\":");
    out.push_str(&value.to_string());
}

fn expand5(value: u8) -> u8 {
    (value << 3) | (value >> 2)
}

fn expand6(value: u8) -> u8 {
    (value << 2) | (value >> 4)
}

fn write_rgba(dst: &mut [u8], x: usize, r: u8, g: u8, b: u8) {
    let off = x * 4;
    dst[off] = r;
    dst[off + 1] = g;
    dst[off + 2] = b;
    dst[off + 3] = 255;
}

#[allow(dead_code)]
fn snapshot_window_z_key(emu: &Emulator, window: &HleWindow) -> (u64, u32, u32) {
    let top = top_level_hwnd_for(emu, window.hwnd).unwrap_or(window.hwnd);
    let top_rank = top_level_z_rank(emu, top);
    let child_band = u32::from(window.parent != 0);
    (top_rank, child_band, window.hwnd)
}

#[allow(dead_code)]
fn snapshot_client_surface(hle: &Hle, window: &HleWindow) -> u32 {
    if window.client_surface != 0 {
        return window.client_surface;
    }
    hle.guest_surfaces
        .values()
        .find_map(|surface| match surface.role {
            SurfaceRole::WindowClient { hwnd: owner } if owner == window.hwnd => {
                Some(surface.handle)
            }
            SurfaceRole::DirectDrawPrimary { hwnd: owner } if owner == window.hwnd => {
                Some(surface.handle)
            }
            _ => None,
        })
        .unwrap_or(0)
}

#[allow(dead_code)]
fn snapshot_active_hwnd(emu: &Emulator) -> u32 {
    if let Some(window) = top_level_window_for_hwnd(emu, emu.hle.focus_window) {
        if window.visible {
            return window.hwnd;
        }
    }
    emu.hle
        .windows
        .values()
        .filter(|window| window.parent == 0 && window.visible)
        .max_by_key(|window| top_level_z_rank(emu, window.hwnd))
        .map(|window| window.hwnd)
        .unwrap_or(0)
}



























#[cfg(test)]
mod directx_tests {
    use super::{
        create_ddraw_object, create_surface, create_surface_with_format,
        ensure_window_client_surface, fill_surface_lock_desc, hle_begin_paint,
        hle_clipper_set_hwnd, hle_ddraw_create_clipper, hle_ddraw_create_surface, hle_end_paint,
        hle_ddraw_set_cooperative_level, hle_ddraw_set_display_mode, hle_get_dc_org_ex,
        hle_pat_blt, hle_surface_blt_fast, hle_surface_set_clipper, mark_surface_dirty_rect,
        presentation_generation, presentation_snapshot, presentation_snapshot_json, read_surface_info,
        read_surface_pixel_colorref, surface_rgba_rect, window_client_rect, ack_present,
        DirtySet, HleCallback, HleControlKind, HleEntry, HleMenu, HleMenuItem, HleWindow, RectI, SurfaceRole,
        WindowRect, DIALOG_BORDER, DIALOG_TITLE_HEIGHT, WS_CAPTION,
    };
    use crate::cpu::Reg;
    use crate::memory::PagePerm;
    use crate::Emulator;
    use std::collections::HashMap;

    const TEST_STACK: u32 = 0x0001_0000;
    const TEST_DATA: u32 = 0x0001_1000;

    fn test_window(
        hwnd: u32,
        parent: u32,
        text: &str,
        rect: WindowRect,
        style: u32,
        visible: bool,
    ) -> HleWindow {
        HleWindow {
            thread: 0,
            hwnd,
            parent,
            id: hwnd,
            class_name: "TestWindow".to_string(),
            text: text.to_string(),
            rect,
            style,
            ex_style: 0,
            proc: 0,
            user_data: 0,
            extra: HashMap::new(),
            enabled: true,
            visible,
            control_kind: HleControlKind::Window,
            background_brush: 0,
            invalid_rect: None,
            erase_pending: false,
            last_generated_paint_frame: 0,
            client_surface: 0,
            ddraw_owned: false,
        }
    }

    fn prepare_hle_stack(emu: &mut Emulator) {
        if !emu.memory.is_mapped(TEST_STACK, PagePerm::READ) {
            emu.memory
                .map(TEST_STACK, 0x3000, PagePerm::READ | PagePerm::WRITE)
                .unwrap();
        }
        emu.cpu.set_reg(Reg::Esp, TEST_STACK);
        emu.memory.write_u32(TEST_STACK, 0x0040_0000).unwrap();
    }

    fn write_arg(emu: &mut Emulator, index: u32, value: u32) {
        emu.memory
            .write_u32(TEST_STACK + 4 + index * 4, value)
            .unwrap();
    }

    fn test_entry(callback: HleCallback) -> HleEntry {
        HleEntry {
            addr: 0,
            dll: "test.dll",
            name: "test",
            callback,
        }
    }

    #[test]
    fn window_client_surface_allocates_and_resizes() {
        let mut emu = Emulator::new();
        let hwnd = 0x0002_1001;
        emu.hle.windows.insert(
            hwnd,
            test_window(
                hwnd,
                0,
                "Client",
                WindowRect {
                    left: 10,
                    top: 20,
                    right: 210,
                    bottom: 120,
                },
                WS_CAPTION,
                true,
            ),
        );

        let surf = ensure_window_client_surface(&mut emu, hwnd);
        let surface = read_surface_info(&emu, surf).unwrap();

        assert_eq!((surface.width, surface.height), (192, 72));
        assert_eq!(emu.hle.window(hwnd).unwrap().client_surface, surf);
        assert_eq!(
            emu.hle.guest_surfaces.get(&surf).unwrap().role,
            SurfaceRole::WindowClient { hwnd }
        );

        {
            let window = emu.hle.window_mut(hwnd).unwrap();
            window.rect.right = 310;
            window.rect.bottom = 200;
        }
        let resized = ensure_window_client_surface(&mut emu, hwnd);
        let surface = read_surface_info(&emu, resized).unwrap();

        assert_eq!((surface.width, surface.height), (292, 152));
        assert_eq!(emu.hle.window(hwnd).unwrap().client_surface, resized);
        assert_eq!(
            emu.hle.guest_surfaces.get(&resized).unwrap().role,
            SurfaceRole::WindowClient { hwnd }
        );
    }

    #[test]
    fn begin_paint_dc_draws_to_client_surface_and_reports_screen_origin() {
        let mut emu = Emulator::new();
        let hwnd = 0x0002_1001;
        let mut window = test_window(
            hwnd,
            0,
            "Paint",
            WindowRect {
                left: 10,
                top: 20,
                right: 110,
                bottom: 100,
            },
            WS_CAPTION,
            true,
        );
        window.invalid_rect = Some(WindowRect {
            left: 2,
            top: 3,
            right: 12,
            bottom: 13,
        });
        emu.hle.windows.insert(hwnd, window);

        prepare_hle_stack(&mut emu);
        write_arg(&mut emu, 0, hwnd);
        write_arg(&mut emu, 1, TEST_DATA);
        hle_begin_paint(
            &mut emu,
            &HleEntry {
                addr: 0,
                dll: "user32",
                name: "BeginPaint",
                callback: hle_begin_paint,
            },
        );

        let hdc = emu.cpu.reg(Reg::Eax);
        let surf = emu.hle.window(hwnd).unwrap().client_surface;
        let dc = emu.hle.gdi_dcs.get(&hdc).copied().unwrap();

        assert_ne!(surf, 0);
        assert_eq!(emu.memory.read_u32(TEST_DATA).unwrap(), hdc);
        assert_eq!(dc.surface, surf);
        assert_eq!((dc.origin_x, dc.origin_y), (0, 0));
        assert_eq!((dc.screen_origin_x, dc.screen_origin_y), (14, 44));
        assert_eq!(
            (
                emu.memory.read_u32(TEST_DATA + 8).unwrap(),
                emu.memory.read_u32(TEST_DATA + 12).unwrap(),
                emu.memory.read_u32(TEST_DATA + 16).unwrap(),
                emu.memory.read_u32(TEST_DATA + 20).unwrap(),
            ),
            (2, 3, 12, 13)
        );

        write_arg(&mut emu, 0, hdc);
        write_arg(&mut emu, 1, TEST_DATA + 0x40);
        hle_get_dc_org_ex(
            &mut emu,
            &HleEntry {
                addr: 0,
                dll: "gdi32",
                name: "GetDCOrgEx",
                callback: hle_get_dc_org_ex,
            },
        );
        assert_eq!(emu.cpu.reg(Reg::Eax), 1);
        assert_eq!(emu.memory.read_u32(TEST_DATA + 0x40).unwrap(), 14);
        assert_eq!(emu.memory.read_u32(TEST_DATA + 0x44).unwrap(), 44);

        emu.hle
            .guest_surfaces
            .get_mut(&surf)
            .unwrap()
            .dirty
            .clear();
        const WHITENESS: u32 = 0x00ff_0062;
        write_arg(&mut emu, 0, hdc);
        write_arg(&mut emu, 1, 2);
        write_arg(&mut emu, 2, 3);
        write_arg(&mut emu, 3, 4);
        write_arg(&mut emu, 4, 5);
        write_arg(&mut emu, 5, WHITENESS);
        hle_pat_blt(
            &mut emu,
            &HleEntry {
                addr: 0,
                dll: "gdi32",
                name: "PatBlt",
                callback: hle_pat_blt,
            },
        );

        assert_eq!(
            emu.hle.guest_surface_dirty_rects(surf),
            vec![RectI {
                left: 2,
                top: 3,
                right: 6,
                bottom: 8,
            }]
        );

        let present_before = emu.present_generation;
        write_arg(&mut emu, 0, hwnd);
        write_arg(&mut emu, 1, TEST_DATA);
        hle_end_paint(
            &mut emu,
            &HleEntry {
                addr: 0,
                dll: "user32",
                name: "EndPaint",
                callback: hle_end_paint,
            },
        );
        assert_eq!(emu.present_generation, present_before.wrapping_add(1));
        assert!(!emu.hle.gdi_dcs.contains_key(&hdc));
    }

    #[test]
    fn child_window_gdi_dc_draws_into_top_level_client_surface() {
        let mut emu = Emulator::new();
        let parent = 0x0002_1001;
        let child = 0x0002_1005;
        emu.hle.windows.insert(
            parent,
            test_window(
                parent,
                0,
                "Parent",
                WindowRect {
                    left: 0,
                    top: 0,
                    right: 200,
                    bottom: 120,
                },
                0,
                true,
            ),
        );
        let mut child_window = test_window(
            child,
            parent,
            "Child",
            WindowRect {
                left: 10,
                top: 20,
                right: 80,
                bottom: 70,
            },
            0,
            true,
        );
        child_window.invalid_rect = Some(WindowRect {
            left: 0,
            top: 0,
            right: 70,
            bottom: 50,
        });
        emu.hle.windows.insert(child, child_window);

        prepare_hle_stack(&mut emu);
        write_arg(&mut emu, 0, child);
        write_arg(&mut emu, 1, TEST_DATA);
        hle_begin_paint(&mut emu, &test_entry(hle_begin_paint));

        let hdc = emu.cpu.reg(Reg::Eax);
        let parent_surf = emu.hle.window(parent).unwrap().client_surface;
        let child_surf = emu.hle.window(child).unwrap().client_surface;
        let dc = emu.hle.gdi_dcs.get(&hdc).copied().unwrap();

        assert_ne!(parent_surf, 0);
        assert_eq!(child_surf, 0);
        assert_eq!(dc.surface, parent_surf);
        assert_eq!((dc.origin_x, dc.origin_y), (10, 20));
        assert_eq!((dc.screen_origin_x, dc.screen_origin_y), (10, 20));

        emu.hle
            .guest_surfaces
            .get_mut(&parent_surf)
            .unwrap()
            .dirty
            .clear();
        const WHITENESS: u32 = 0x00ff_0062;
        write_arg(&mut emu, 0, hdc);
        write_arg(&mut emu, 1, 2);
        write_arg(&mut emu, 2, 3);
        write_arg(&mut emu, 3, 4);
        write_arg(&mut emu, 4, 5);
        write_arg(&mut emu, 5, WHITENESS);
        hle_pat_blt(&mut emu, &test_entry(hle_pat_blt));

        assert_eq!(
            emu.hle.guest_surface_dirty_rects(parent_surf),
            vec![RectI {
                left: 12,
                top: 23,
                right: 16,
                bottom: 28,
            }]
        );
        let surface = read_surface_info(&emu, parent_surf).unwrap();
        assert_eq!(
            read_surface_pixel_colorref(&emu, surface, 12, 23),
            Some(0x00f8_fc_f8)
        );
    }

    #[test]
    fn ddraw_primary_surface_becomes_window_client_surface() {
        let mut emu = Emulator::new();
        let hwnd = 0x0002_1001;
        emu.hle.windows.insert(
            hwnd,
            test_window(
                hwnd,
                0,
                "DirectDraw",
                WindowRect {
                    left: 0,
                    top: 0,
                    right: 320,
                    bottom: 240,
                },
                0,
                true,
            ),
        );
        let gdi_client = ensure_window_client_surface(&mut emu, hwnd);
        let ddraw = create_ddraw_object(&mut emu).unwrap();

        prepare_hle_stack(&mut emu);
        write_arg(&mut emu, 0, ddraw);
        write_arg(&mut emu, 1, hwnd);
        write_arg(&mut emu, 2, 0);
        hle_ddraw_set_cooperative_level(&mut emu, &test_entry(hle_ddraw_set_cooperative_level));

        write_arg(&mut emu, 0, ddraw);
        write_arg(&mut emu, 1, 0);
        write_arg(&mut emu, 2, TEST_DATA);
        write_arg(&mut emu, 3, 0);
        hle_ddraw_create_surface(&mut emu, &test_entry(hle_ddraw_create_surface));
        let primary = emu.memory.read_u32(TEST_DATA).unwrap();

        assert_ne!(primary, 0);
        assert_eq!(emu.hle.window(hwnd).unwrap().client_surface, primary);
        assert!(emu.hle.window(hwnd).unwrap().ddraw_owned);
        assert!(!matches!(
            emu.hle.guest_surfaces.get(&gdi_client).map(|surface| surface.role),
            Some(SurfaceRole::WindowClient { .. })
        ));
        assert_eq!(
            emu.hle.guest_surfaces.get(&primary).unwrap().role,
            SurfaceRole::DirectDrawPrimary { hwnd }
        );

        let snapshot = presentation_snapshot(&emu);
        assert_eq!(snapshot.windows[0].client_surface, primary);
    }

    #[test]
    fn ddraw_set_display_mode_resizes_owner_primary_without_backend_resize() {
        let mut emu = Emulator::new();
        let hwnd = 0x0002_1001;
        emu.hle.windows.insert(
            hwnd,
            test_window(
                hwnd,
                0,
                "Mode",
                WindowRect {
                    left: 0,
                    top: 0,
                    right: 640,
                    bottom: 480,
                },
                0,
                true,
            ),
        );
        let ddraw = create_ddraw_object(&mut emu).unwrap();
        let backend_size = (emu.backend.width(), emu.backend.height());

        prepare_hle_stack(&mut emu);
        write_arg(&mut emu, 0, ddraw);
        write_arg(&mut emu, 1, hwnd);
        write_arg(&mut emu, 2, 0);
        hle_ddraw_set_cooperative_level(&mut emu, &test_entry(hle_ddraw_set_cooperative_level));

        write_arg(&mut emu, 0, ddraw);
        write_arg(&mut emu, 1, 0);
        write_arg(&mut emu, 2, TEST_DATA);
        write_arg(&mut emu, 3, 0);
        hle_ddraw_create_surface(&mut emu, &test_entry(hle_ddraw_create_surface));
        let primary = emu.memory.read_u32(TEST_DATA).unwrap();

        write_arg(&mut emu, 0, ddraw);
        write_arg(&mut emu, 1, 320);
        write_arg(&mut emu, 2, 200);
        write_arg(&mut emu, 3, 8);
        hle_ddraw_set_display_mode(&mut emu, &test_entry(hle_ddraw_set_display_mode));

        let surface = read_surface_info(&emu, primary).unwrap();
        assert_eq!((emu.backend.width(), emu.backend.height()), backend_size);
        assert_eq!((emu.hle.ddraw_width, emu.hle.ddraw_height, emu.hle.ddraw_bpp), (320, 200, 8));
        assert_eq!(
            (
                emu.memory.read_u32(ddraw + 8).unwrap(),
                emu.memory.read_u32(ddraw + 12).unwrap(),
                emu.memory.read_u32(ddraw + 16).unwrap(),
            ),
            (320, 200, 8)
        );
        assert_eq!((surface.width, surface.height, surface.bpp, surface.pitch), (320, 200, 8, 320));
        assert_eq!(
            emu.hle.guest_surfaces.get(&primary).unwrap().role,
            SurfaceRole::DirectDrawPrimary { hwnd }
        );
        assert_eq!(
            presentation_snapshot(&emu).surfaces[0].dirty_rects,
            vec![RectI {
                left: 0,
                top: 0,
                right: 320,
                bottom: 200,
            }]
        );
        assert_eq!(window_client_rect(&emu, hwnd), (0, 0, 320, 200));
    }

    #[test]
    fn ddraw_primary_attach_after_mode_change_resizes_owner_client() {
        let mut emu = Emulator::new();
        let hwnd = 0x0002_1001;
        emu.hle.windows.insert(
            hwnd,
            test_window(
                hwnd,
                0,
                "Mode",
                WindowRect {
                    left: 0,
                    top: 0,
                    right: 640,
                    bottom: 480,
                },
                0,
                true,
            ),
        );
        let ddraw = create_ddraw_object(&mut emu).unwrap();

        prepare_hle_stack(&mut emu);
        write_arg(&mut emu, 0, ddraw);
        write_arg(&mut emu, 1, hwnd);
        write_arg(&mut emu, 2, 0);
        hle_ddraw_set_cooperative_level(&mut emu, &test_entry(hle_ddraw_set_cooperative_level));

        write_arg(&mut emu, 0, ddraw);
        write_arg(&mut emu, 1, 800);
        write_arg(&mut emu, 2, 600);
        write_arg(&mut emu, 3, 16);
        hle_ddraw_set_display_mode(&mut emu, &test_entry(hle_ddraw_set_display_mode));

        write_arg(&mut emu, 0, ddraw);
        write_arg(&mut emu, 1, 0);
        write_arg(&mut emu, 2, TEST_DATA);
        write_arg(&mut emu, 3, 0);
        hle_ddraw_create_surface(&mut emu, &test_entry(hle_ddraw_create_surface));
        let primary = emu.memory.read_u32(TEST_DATA).unwrap();
        let surface = read_surface_info(&emu, primary).unwrap();

        assert_eq!((surface.width, surface.height), (800, 600));
        assert_eq!(window_client_rect(&emu, hwnd), (0, 0, 800, 600));
        let snapshot = presentation_snapshot(&emu);
        assert_eq!(snapshot.windows[0].rect.right, 800);
        assert_eq!(snapshot.windows[0].rect.bottom, 600);
        assert_eq!(snapshot.windows[0].client_rect.right, 800);
        assert_eq!(snapshot.windows[0].client_rect.bottom, 600);

        emu.hle.post_mouse_move(799, 599);
        let message = emu.hle.input_messages.last().copied().unwrap();
        assert_eq!(message.hwnd, hwnd);
        assert_eq!(message.msg, 0x0200);
        assert_eq!(message.lparam, 799 | (599 << 16));
    }

    #[test]
    fn ddraw_clipper_hwnd_can_claim_existing_primary_surface() {
        let mut emu = Emulator::new();
        let hwnd = 0x0002_1001;
        emu.hle.windows.insert(
            hwnd,
            test_window(
                hwnd,
                0,
                "Clipper",
                WindowRect {
                    left: 0,
                    top: 0,
                    right: 320,
                    bottom: 240,
                },
                0,
                true,
            ),
        );
        let ddraw = create_ddraw_object(&mut emu).unwrap();
        let primary = create_surface(&mut emu, 0).unwrap();

        prepare_hle_stack(&mut emu);
        write_arg(&mut emu, 0, ddraw);
        write_arg(&mut emu, 1, 0);
        write_arg(&mut emu, 2, TEST_DATA);
        write_arg(&mut emu, 3, 0);
        hle_ddraw_create_clipper(&mut emu, &test_entry(hle_ddraw_create_clipper));
        let clipper = emu.memory.read_u32(TEST_DATA).unwrap();

        write_arg(&mut emu, 0, clipper);
        write_arg(&mut emu, 1, 0);
        write_arg(&mut emu, 2, hwnd);
        hle_clipper_set_hwnd(&mut emu, &test_entry(hle_clipper_set_hwnd));

        write_arg(&mut emu, 0, primary);
        write_arg(&mut emu, 1, clipper);
        hle_surface_set_clipper(&mut emu, &test_entry(hle_surface_set_clipper));

        assert_eq!(emu.hle.window(hwnd).unwrap().client_surface, primary);
        assert!(emu.hle.window(hwnd).unwrap().ddraw_owned);
        assert_eq!(
            emu.hle.guest_surfaces.get(&primary).unwrap().role,
            SurfaceRole::DirectDrawPrimary { hwnd }
        );
    }

    #[test]
    fn presentation_snapshot_json_exports_frontend_contract() {
        let mut emu = Emulator::new();
        let hwnd = 0x0002_1001;
        emu.hle.windows.insert(
            hwnd,
            test_window(
                hwnd,
                0,
                "Q\"A",
                WindowRect {
                    left: 4,
                    top: 5,
                    right: 84,
                    bottom: 65,
                },
                0,
                true,
            ),
        );
        let surf = create_surface_with_format(&mut emu, 8, 6, 16, 0).unwrap();
        let surface = read_surface_info(&emu, surf).unwrap();
        emu.hle
            .set_guest_surface_role(surf, SurfaceRole::WindowClient { hwnd });
        emu.hle.window_mut(hwnd).unwrap().client_surface = surf;
        let submenu = emu.hle.alloc_menu_handle(HleMenu {
            items: vec![HleMenuItem {
                id: 0x1234,
                text: "&Open\tCtrl+O".to_string(),
                submenu: 0,
                separator: false,
                enabled: true,
                checked: true,
            }],
        });
        let menu = emu.hle.alloc_menu_handle(HleMenu {
            items: vec![HleMenuItem {
                id: 0,
                text: "&File".to_string(),
                submenu,
                separator: false,
                enabled: true,
                checked: false,
            }],
        });
        emu.hle.window_mut(hwnd).unwrap().id = menu;
        mark_surface_dirty_rect(
            &mut emu,
            surface,
            RectI {
                left: 1,
                top: 2,
                right: 4,
                bottom: 5,
            },
        );

        let json = String::from_utf8(presentation_snapshot_json(&emu)).unwrap();

        assert!(json.contains("\"windows\":["));
        assert!(json.contains("\"title\":\"Q\\\"A\""));
        assert!(json.contains("\"client_surface\":"));
        assert!(json.contains("\"menu\":[{\"id\":0,\"text\":\"&File\""));
        assert!(json.contains("\"text\":\"&Open\\tCtrl+O\""));
        assert!(json.contains("\"checked\":true"));
        assert!(json.contains(&surf.to_string()));
        assert!(json.contains("\"surfaces\":["));
        assert!(json.contains("\"dirty_rects\":[{\"left\":1,\"top\":2,\"right\":4,\"bottom\":5}]"));
        assert!(json.contains(&format!(
            "\"generation\":{}",
            presentation_generation(&emu)
        )));
    }

    #[test]
    fn surface_rgba_rect_converts_palette_and_ack_clears_dirty_generation() {
        let mut emu = Emulator::new();
        let surf = create_surface_with_format(&mut emu, 2, 1, 8, 0).unwrap();
        let entries = emu
            .hle
            .alloc_private(&mut emu.memory, 256 * 4, PagePerm::READ | PagePerm::WRITE)
            .unwrap();
        let pal = emu
            .hle
            .alloc_private(&mut emu.memory, 20, PagePerm::READ | PagePerm::WRITE)
            .unwrap();
        emu.memory.write_u32(pal + 16, entries).unwrap();
        emu.memory
            .write_bytes(entries + 7 * 4, &[11, 22, 33, 0])
            .unwrap();
        emu.memory.write_u32(surf + 32, pal).unwrap();
        let surface = read_surface_info(&emu, surf).unwrap();
        emu.memory.write_bytes(surface.buffer, &[7, 0]).unwrap();
        mark_surface_dirty_rect(&mut emu, surface, surface.full_rect());

        let mut rgba = Vec::new();
        surface_rgba_rect(&emu, surf, 0, 0, 2, 1, &mut rgba).unwrap();

        assert_eq!(rgba, vec![11, 22, 33, 255, 0, 0, 0, 255]);
        let generation = presentation_generation(&emu);
        assert!(ack_present(&mut emu, generation));
        assert!(presentation_snapshot(&emu).surfaces[0].dirty_rects.is_empty());
        emu.hle.mark_hle_windows_dirty();
        assert!(presentation_generation(&emu) > generation);

        let surface = read_surface_info(&emu, surf).unwrap();
        mark_surface_dirty_rect(&mut emu, surface, surface.full_rect());
        assert!(!ack_present(&mut emu, generation));
        assert!(!presentation_snapshot(&emu).surfaces[0].dirty_rects.is_empty());
    }

    #[test]
    fn directdraw_surfaces_have_unmapped_guards() {
        let mut emu = Emulator::new();
        let surf = create_surface(&mut emu, 0).unwrap();
        let surface = read_surface_info(&emu, surf).unwrap();

        assert!(!emu
            .memory
            .is_mapped(surface.buffer - 1, PagePerm::READ));

        let end = surface.buffer + surface.pitch * surface.height;
        assert!(emu.memory.is_mapped(end - 1, PagePerm::READ));
        assert!(!emu.memory.is_mapped(end, PagePerm::READ));
    }

    #[test]
    fn directdraw_lock_rect_offsets_surface_pointer_but_keeps_pitch() {
        let mut emu = Emulator::new();
        emu.memory
            .map(0x0002_0000, 0x1000, PagePerm::READ | PagePerm::WRITE)
            .unwrap();

        let surf = create_surface_with_format(&mut emu, 320, 200, 16, 0).unwrap();
        let surface = read_surface_info(&emu, surf).unwrap();
        let desc = 0x0002_0000;
        let rect = RectI {
            left: 7,
            top: 11,
            right: 17,
            bottom: 21,
        };

        fill_surface_lock_desc(&mut emu, surf, desc, Some(rect)).unwrap();

        assert_eq!(emu.memory.read_u32(desc + 16).unwrap(), surface.pitch);
        assert_eq!(emu.memory.read_u32(desc + 12).unwrap(), surface.width);
        assert_eq!(
            emu.memory.read_u32(desc + 36).unwrap(),
            surface.buffer + 11 * surface.pitch + 7 * surface.bytes_per_pixel()
        );
    }

    #[test]
    fn blt_fast_empty_source_rect_copies_full_source_surface() {
        let mut emu = Emulator::new();
        emu.memory
            .map(0x0002_0000, 0x1000, PagePerm::READ | PagePerm::WRITE)
            .unwrap();
        let dst = create_surface_with_format(&mut emu, 4, 3, 16, 0).unwrap();
        let src = create_surface_with_format(&mut emu, 4, 3, 16, 0).unwrap();
        let src_info = read_surface_info(&emu, src).unwrap();
        let dst_info = read_surface_info(&emu, dst).unwrap();
        emu.memory.write_u16(src_info.buffer, 0xffff).unwrap();
        let rect = 0x0002_0000;
        for offset in [0, 4, 8, 12] {
            emu.memory.write_u32(rect + offset, 0).unwrap();
        }

        prepare_hle_stack(&mut emu);
        write_arg(&mut emu, 0, dst);
        write_arg(&mut emu, 1, 0);
        write_arg(&mut emu, 2, 0);
        write_arg(&mut emu, 3, src);
        write_arg(&mut emu, 4, rect);
        write_arg(&mut emu, 5, 0);
        hle_surface_blt_fast(&mut emu, &test_entry(hle_surface_blt_fast));

        assert_eq!(emu.memory.read_u16(dst_info.buffer).unwrap(), 0xffff);
        assert_eq!(
            emu.hle.guest_surface_dirty_rects(dst),
            vec![RectI {
                left: 0,
                top: 0,
                right: 4,
                bottom: 3,
            }]
        );
    }

    #[test]
    fn dirty_set_clips_contains_and_replaces_rects() {
        let mut dirty = DirtySet::new();

        assert!(!dirty.mark(
            20,
            10,
            RectI {
                left: -5,
                top: -5,
                right: -1,
                bottom: 3,
            },
        ));
        assert!(dirty.mark(
            20,
            10,
            RectI {
                left: -5,
                top: 2,
                right: 6,
                bottom: 12,
            },
        ));
        assert_eq!(
            dirty.rects(20, 10),
            vec![RectI {
                left: 0,
                top: 2,
                right: 6,
                bottom: 10,
            }]
        );

        assert!(dirty.mark(
            20,
            10,
            RectI {
                left: 1,
                top: 3,
                right: 4,
                bottom: 5,
            },
        ));
        assert_eq!(dirty.rects(20, 10).len(), 1);

        assert!(dirty.mark(
            20,
            10,
            RectI {
                left: 0,
                top: 0,
                right: 10,
                bottom: 10,
            },
        ));
        assert_eq!(
            dirty.rects(20, 10),
            vec![RectI {
                left: 0,
                top: 0,
                right: 10,
                bottom: 10,
            }]
        );
    }

    #[test]
    fn dirty_set_joins_only_when_joined_area_is_smaller() {
        let mut dirty = DirtySet::new();
        assert!(dirty.mark(
            20,
            20,
            RectI {
                left: 0,
                top: 0,
                right: 10,
                bottom: 10,
            },
        ));
        assert!(dirty.mark(
            20,
            20,
            RectI {
                left: 5,
                top: 0,
                right: 15,
                bottom: 10,
            },
        ));
        assert_eq!(
            dirty.rects(20, 20),
            vec![RectI {
                left: 0,
                top: 0,
                right: 15,
                bottom: 10,
            }]
        );

        let mut sparse = DirtySet::new();
        assert!(sparse.mark(
            20,
            20,
            RectI {
                left: 0,
                top: 0,
                right: 10,
                bottom: 2,
            },
        ));
        assert!(sparse.mark(
            20,
            20,
            RectI {
                left: 8,
                top: 1,
                right: 18,
                bottom: 3,
            },
        ));
        assert_eq!(sparse.rects(20, 20).len(), 2);
    }

    #[test]
    fn dirty_set_overflows_to_full_surface() {
        let mut dirty = DirtySet::new();

        for index in 0..32 {
            assert!(dirty.mark(
                128,
                1,
                RectI {
                    left: index * 4,
                    top: 0,
                    right: index * 4 + 1,
                    bottom: 1,
                },
            ));
        }
        assert_eq!(dirty.rects(128, 1).len(), 32);

        assert!(dirty.mark(
            128,
            1,
            RectI {
                left: 127,
                top: 0,
                right: 128,
                bottom: 1,
            },
        ));
        assert_eq!(
            dirty.rects(128, 1),
            vec![RectI {
                left: 0,
                top: 0,
                right: 128,
                bottom: 1,
            }]
        );
    }

    #[test]
    fn guest_surface_dirty_generation_advances_for_present_writes() {
        let mut emu = Emulator::new();
        let surf = create_surface_with_format(&mut emu, 40, 30, 16, 0).unwrap();
        let surface = read_surface_info(&emu, surf).unwrap();

        mark_surface_dirty_rect(
            &mut emu,
            surface,
            RectI {
                left: 35,
                top: 20,
                right: 50,
                bottom: 40,
            },
        );

        assert_eq!(
            emu.hle.guest_surface_dirty_rects(surf),
            vec![RectI {
                left: 35,
                top: 20,
                right: 40,
                bottom: 30,
            }]
        );
        let first_generation = emu.hle.guest_surface_generation(surf);
        assert_eq!(first_generation, 1);

        mark_surface_dirty_rect(
            &mut emu,
            surface,
            RectI {
                left: 36,
                top: 21,
                right: 37,
                bottom: 22,
            },
        );

        assert_eq!(emu.hle.guest_surface_generation(surf), first_generation + 1);
        assert_eq!(emu.hle.guest_surface_dirty_rects(surf).len(), 1);
    }

    #[test]
    fn presentation_snapshot_orders_windows_and_reports_client_rects() {
        let mut emu = Emulator::new();
        let parent = 0x0002_0001;
        let front = 0x0002_0009;
        let child = 0x0002_000d;

        emu.hle.windows.insert(
            parent,
            test_window(
                parent,
                0,
                "Parent",
                WindowRect {
                    left: 10,
                    top: 20,
                    right: 210,
                    bottom: 160,
                },
                WS_CAPTION,
                true,
            ),
        );
        emu.hle.windows.insert(
            front,
            test_window(
                front,
                0,
                "Front",
                WindowRect {
                    left: 0,
                    top: 0,
                    right: 50,
                    bottom: 50,
                },
                0,
                true,
            ),
        );
        emu.hle.windows.insert(
            child,
            test_window(
                child,
                parent,
                "Child",
                WindowRect {
                    left: 30,
                    top: 50,
                    right: 80,
                    bottom: 75,
                },
                0,
                true,
            ),
        );
        emu.hle.focus_window = child;
        emu.hle.capture_window = front;

        let snapshot = presentation_snapshot(&emu);

        assert_eq!(snapshot.active_hwnd, parent);
        assert_eq!(snapshot.focus_hwnd, child);
        assert_eq!(snapshot.capture_hwnd, front);
        assert_eq!(snapshot.windows.len(), 3);
        assert_eq!(snapshot.windows[0].hwnd, front);
        assert_eq!(snapshot.windows[1].hwnd, parent);
        assert_eq!(snapshot.windows[2].hwnd, child);
        assert_eq!(
            snapshot.windows[1].client_rect,
            WindowRect {
                left: 0,
                top: 0,
                right: 200 - DIALOG_BORDER * 2,
                bottom: 140 - DIALOG_TITLE_HEIGHT - DIALOG_BORDER,
            }
        );
    }

    #[test]
    fn presentation_snapshot_exports_surface_metadata_and_window_client_surface() {
        let mut emu = Emulator::new();
        let hwnd = 0x0002_0001;
        emu.hle.windows.insert(
            hwnd,
            test_window(
                hwnd,
                0,
                "Pixels",
                WindowRect {
                    left: 0,
                    top: 0,
                    right: 64,
                    bottom: 48,
                },
                0,
                true,
            ),
        );

        let surf = create_surface_with_format(&mut emu, 64, 48, 16, 0).unwrap();
        let surface = read_surface_info(&emu, surf).unwrap();
        emu.hle
            .set_guest_surface_role(surf, SurfaceRole::WindowClient { hwnd });
        emu.hle.window_mut(hwnd).unwrap().client_surface = surf;
        mark_surface_dirty_rect(
            &mut emu,
            surface,
            RectI {
                left: 4,
                top: 5,
                right: 12,
                bottom: 18,
            },
        );

        let snapshot = presentation_snapshot(&emu);

        assert_eq!(snapshot.windows[0].client_surface, surf);
        assert_eq!(snapshot.surfaces.len(), 1);
        assert_eq!(snapshot.surfaces[0].handle, surf);
        assert_eq!(snapshot.surfaces[0].width, 64);
        assert_eq!(snapshot.surfaces[0].height, 48);
        assert_eq!(snapshot.surfaces[0].bpp, 16);
        assert_eq!(snapshot.surfaces[0].pitch, 128);
        assert_eq!(
            snapshot.surfaces[0].dirty_rects,
            vec![RectI {
                left: 4,
                top: 5,
                right: 12,
                bottom: 18,
            }]
        );
        assert_eq!(snapshot.generation, emu.hle.presentation_generation);
    }

    fn attach_test_client_surface(emu: &mut Emulator, hwnd: u32, width: u32, height: u32) -> u32 {
        let surf = create_surface_with_format(emu, width, height, 16, 0).unwrap();
        emu.hle
            .set_guest_surface_role(surf, SurfaceRole::WindowClient { hwnd });
        emu.hle.window_mut(hwnd).unwrap().client_surface = surf;
        surf
    }

    #[test]
    fn presentation_screenshot_prefers_directdraw_owned_surface() {
        let mut emu = Emulator::new();
        let normal = 0x0002_0001;
        let ddraw = 0x0002_0005;
        emu.hle.windows.insert(
            normal,
            test_window(
                normal,
                0,
                "Normal",
                WindowRect {
                    left: 0,
                    top: 0,
                    right: 128,
                    bottom: 96,
                },
                0,
                true,
            ),
        );
        let mut ddraw_window = test_window(
            ddraw,
            0,
            "DirectDraw",
            WindowRect {
                left: 0,
                top: 0,
                right: 64,
                bottom: 48,
            },
            0,
            true,
        );
        ddraw_window.ddraw_owned = true;
        emu.hle.windows.insert(ddraw, ddraw_window);
        attach_test_client_surface(&mut emu, normal, 128, 96);
        let ddraw_surface = attach_test_client_surface(&mut emu, ddraw, 64, 48);
        emu.hle.focus_window = normal;

        assert_eq!(
            emu.presentation_screenshot_surface(),
            Some((ddraw_surface, 64, 48))
        );
    }

    #[test]
    fn presentation_screenshot_prefers_focused_then_largest_client_surface() {
        let mut emu = Emulator::new();
        let large = 0x0002_0001;
        let focused = 0x0002_0005;
        emu.hle.windows.insert(
            large,
            test_window(
                large,
                0,
                "Large",
                WindowRect {
                    left: 0,
                    top: 0,
                    right: 128,
                    bottom: 96,
                },
                0,
                true,
            ),
        );
        emu.hle.windows.insert(
            focused,
            test_window(
                focused,
                0,
                "Focused",
                WindowRect {
                    left: 0,
                    top: 0,
                    right: 64,
                    bottom: 48,
                },
                0,
                true,
            ),
        );
        let large_surface = attach_test_client_surface(&mut emu, large, 128, 96);
        let focused_surface = attach_test_client_surface(&mut emu, focused, 64, 48);

        emu.hle.focus_window = focused;
        assert_eq!(
            emu.presentation_screenshot_surface(),
            Some((focused_surface, 64, 48))
        );

        emu.hle.focus_window = 0;
        assert_eq!(
            emu.presentation_screenshot_surface(),
            Some((large_surface, 128, 96))
        );
    }
}
