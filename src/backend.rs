#[cfg(target_os = "none")]
use crate::handheld::prelude::*;
#[cfg(feature = "sdl2")]
use std::collections::{HashMap, HashSet};
#[cfg(feature = "sdl2")]
use std::io::{Read, Write};
#[cfg(feature = "sdl2")]
use std::net::{TcpListener, TcpStream};
use std::path::Path;
#[cfg(all(feature = "sdl2", unix))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "sdl2")]
use std::sync::mpsc::{self, Receiver, Sender};
#[cfg(all(feature = "sdl2", unix))]
use std::sync::Once;
#[cfg(feature = "sdl2")]
use std::thread;
#[cfg(feature = "sdl2")]
use std::time::Duration;

use crate::hle::{PresentationSnapshot, RectI};
#[cfg(feature = "sdl2")]
use crate::hle::{SurfaceSnapshot, WindowSnapshot};
#[cfg(feature = "sdl2")]
use crate::png;
use crate::Error;
use crate::Result;

#[cfg(all(feature = "sdl2", unix))]
const SIGUSR1: i32 = 10;
#[cfg(feature = "sdl2")]
const SDL_SIGNAL_SCREENSHOT: &str = "/tmp/wemu.png";

#[cfg(all(feature = "sdl2", unix))]
static SDL_SIGNAL_SCREENSHOT_REQUESTED: AtomicBool = AtomicBool::new(false);
#[cfg(all(feature = "sdl2", unix))]
static SDL_SIGNAL_HANDLER_ONCE: Once = Once::new();

#[cfg(all(feature = "sdl2", unix))]
extern "C" fn request_sdl_signal_screenshot(_: i32) {
    SDL_SIGNAL_SCREENSHOT_REQUESTED.store(true, Ordering::SeqCst);
}

#[cfg(all(feature = "sdl2", unix))]
unsafe extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
}

#[cfg(all(feature = "sdl2", unix))]
fn install_sdl_signal_screenshot_handler() {
    SDL_SIGNAL_HANDLER_ONCE.call_once(|| unsafe {
        signal(SIGUSR1, request_sdl_signal_screenshot);
    });
}

#[cfg(all(feature = "sdl2", not(unix)))]
fn install_sdl_signal_screenshot_handler() {}

#[cfg(all(feature = "sdl2", unix))]
fn take_sdl_signal_screenshot_request() -> bool {
    SDL_SIGNAL_SCREENSHOT_REQUESTED.swap(false, Ordering::SeqCst)
}

#[cfg(all(feature = "sdl2", not(unix)))]
fn take_sdl_signal_screenshot_request() -> bool {
    false
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendEvent {
    Quit,
    MouseMove { x: u32, y: u32 },
    MouseButtonDown { x: u32, y: u32 },
    MouseButtonUp { x: u32, y: u32 },
    MouseRightButtonDown { x: u32, y: u32 },
    MouseRightButtonUp { x: u32, y: u32 },
    MouseMoveHwnd { hwnd: u32, x: u32, y: u32 },
    MouseButtonDownHwnd { hwnd: u32, x: u32, y: u32 },
    MouseButtonUpHwnd { hwnd: u32, x: u32, y: u32 },
    MouseRightButtonDownHwnd { hwnd: u32, x: u32, y: u32 },
    MouseRightButtonUpHwnd { hwnd: u32, x: u32, y: u32 },
    MenuCommand { hwnd: u32, command: u32 },
    KeyDown { vk: u32 },
    KeyUp { vk: u32 },
    TextInput { text: String },
    Text { text: String },
}

#[allow(dead_code)]
pub struct SurfaceUpdate {
    pub(crate) surface: u32,
    pub(crate) rect: RectI,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
}

pub trait Backend {
    fn width(&self) -> u32;
    fn height(&self) -> u32;
    fn uses_snapshot_presentation(&self) -> bool {
        false
    }
    fn present_snapshot(
        &mut self,
        _snapshot: &PresentationSnapshot,
        _updates: &[SurfaceUpdate],
    ) -> Result<()> {
        Ok(())
    }
    fn wants_event_poll(&self) -> bool {
        false
    }
    fn uses_wall_clock(&self) -> bool {
        self.wants_event_poll()
    }
    fn poll_events(&mut self) -> Result<Vec<BackendEvent>> {
        Ok(Vec::new())
    }
    fn write_png(&self, path: &Path) -> Result<()>;
}

pub struct HeadlessBackend {
    width: u32,
    height: u32,
    wall_clock: bool,
}

impl HeadlessBackend {
    pub fn new(width: u32, height: u32) -> Self {
        Self::with_clock(width, height, false)
    }

    pub fn new_live(width: u32, height: u32) -> Self {
        Self::with_clock(width, height, true)
    }

    fn with_clock(width: u32, height: u32, wall_clock: bool) -> Self {
        Self {
            width: width.max(1),
            height: height.max(1),
            wall_clock,
        }
    }
}

impl Backend for HeadlessBackend {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn uses_wall_clock(&self) -> bool {
        self.wall_clock
    }

    fn write_png(&self, _path: &Path) -> Result<()> {
        Err(Error::Hle(
            "headless backend has no raw framebuffer; use presentation surfaces".to_string(),
        ))
    }
}

#[cfg(feature = "sdl2")]
fn black_rgba_buffer(width: u32, height: u32) -> Result<Vec<u8>> {
    let len = rgba_buffer_len(width.max(1), height.max(1))?;
    let mut rgba = vec![0; len];
    for px in rgba.chunks_mut(4) {
        px.copy_from_slice(&[0, 0, 0, 255]);
    }
    Ok(rgba)
}

#[cfg(feature = "sdl2")]
fn rgba_buffer_len(width: u32, height: u32) -> Result<usize> {
    width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .map(|bytes| bytes as usize)
        .ok_or_else(|| Error::Hle(format!("RGBA buffer size overflow {width}x{height}")))
}

#[cfg(feature = "sdl2")]
struct SdlWindowState {
    surface: u32,
    window_id: u32,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    // SDL textures are renderer-owned; keep texture before canvas so it drops
    // before the renderer it belongs to.
    texture: sdl2::render::Texture<'static>,
    canvas: sdl2::render::Canvas<sdl2::video::Window>,
}

#[cfg(feature = "sdl2")]
pub struct SdlBackend {
    width: u32,
    height: u32,
    _sdl: sdl2::Sdl,
    video: sdl2::VideoSubsystem,
    event_pump: sdl2::EventPump,
    snapshot_windows: HashMap<u32, SdlWindowState>,
    sdl_window_to_hwnd: HashMap<u32, u32>,
    snapshot_screenshot_hwnd: u32,
    ws: Option<SdlWsControl>,
}

#[cfg(feature = "sdl2")]
impl SdlBackend {
    pub fn new(width: u32, height: u32, ws_addr: Option<&str>) -> Result<Self> {
        install_sdl_signal_screenshot_handler();
        let ws_addr = ws_addr
            .map(str::to_string)
            .or_else(|| std::env::var("WEMU_SDL_WS").ok());
        let sdl = sdl2::init().map_err(sdl_error)?;
        let video = sdl.video().map_err(sdl_error)?;
        let event_pump = sdl.event_pump().map_err(sdl_error)?;
        Ok(Self {
            width: width.max(1),
            height: height.max(1),
            _sdl: sdl,
            video,
            event_pump,
            snapshot_windows: HashMap::new(),
            sdl_window_to_hwnd: HashMap::new(),
            snapshot_screenshot_hwnd: 0,
            ws: ws_addr.as_deref().map(start_sdl_ws_control).transpose()?,
        })
    }

    fn sdl_xy(width: u32, height: u32, x: i32, y: i32) -> (u32, u32) {
        let max_x = width.saturating_sub(1) as i32;
        let max_y = height.saturating_sub(1) as i32;
        (x.clamp(0, max_x) as u32, y.clamp(0, max_y) as u32)
    }

    fn maybe_write_signal_screenshot(&self) {
        if take_sdl_signal_screenshot_request() {
            let path = Path::new(SDL_SIGNAL_SCREENSHOT);
            match self.write_png(path) {
                Ok(()) => eprintln!("wemu: wrote {SDL_SIGNAL_SCREENSHOT} after SIGUSR1"),
                Err(err) => eprintln!("wemu: failed to write {SDL_SIGNAL_SCREENSHOT}: {err}"),
            }
        }
    }

    fn service_ws_commands(&mut self, events: &mut Vec<BackendEvent>) {
        let Some(ws) = &self.ws else {
            return;
        };
        while let Ok(cmd) = ws.rx.try_recv() {
            match cmd {
                SdlWsCommand::Event(event) => events.push(event),
                SdlWsCommand::Screenshot { reply } => {
                    let result = self.screenshot_png();
                    let _ = reply.send(result);
                }
            }
        }
    }

    fn create_snapshot_window(
        video: &sdl2::VideoSubsystem,
        window: &WindowSnapshot,
        surface: &SurfaceSnapshot,
    ) -> Result<SdlWindowState> {
        let width = surface.width.max(1);
        let height = surface.height.max(1);
        let title = sdl_window_title(window);
        let sdl_window = video
            .window(&title, width, height)
            .position(window.rect.left, window.rect.top)
            .build()
            .map_err(sdl_error)?;
        let mut canvas = sdl_window
            .into_canvas()
            .software()
            .build()
            .map_err(sdl_error)?;
        canvas.set_logical_size(width, height).map_err(sdl_error)?;
        let rgba = black_rgba_buffer(width, height)?;
        let mut texture = Self::create_texture(&canvas, width, height)?;
        texture
            .update(None, &rgba, width as usize * 4)
            .map_err(sdl_error)?;
        let window_id = canvas.window().id();
        Ok(SdlWindowState {
            surface: surface.handle,
            window_id,
            width,
            height,
            rgba,
            texture,
            canvas,
        })
    }

    fn create_texture(
        canvas: &sdl2::render::Canvas<sdl2::video::Window>,
        width: u32,
        height: u32,
    ) -> Result<sdl2::render::Texture<'static>> {
        let texture_creator = canvas.texture_creator();
        let texture = texture_creator
            .create_texture_streaming(sdl2::pixels::PixelFormatEnum::ABGR8888, width, height)
            .map_err(sdl_error)?;
        // The texture is renderer-owned after creation. The containing structs
        // drop texture fields before their canvases.
        Ok(unsafe {
            std::mem::transmute::<sdl2::render::Texture<'_>, sdl2::render::Texture<'static>>(
                texture,
            )
        })
    }

    fn resize_snapshot_window(state: &mut SdlWindowState, surface: &SurfaceSnapshot) -> Result<()> {
        let width = surface.width.max(1);
        let height = surface.height.max(1);
        state.surface = surface.handle;
        if state.width == width && state.height == height {
            return Ok(());
        }
        state
            .canvas
            .window_mut()
            .set_size(width, height)
            .map_err(sdl_error)?;
        state
            .canvas
            .set_logical_size(width, height)
            .map_err(sdl_error)?;
        state.texture = Self::create_texture(&state.canvas, width, height)?;
        state.rgba = black_rgba_buffer(width, height)?;
        state
            .texture
            .update(None, &state.rgba, width as usize * 4)
            .map_err(sdl_error)?;
        state.width = width;
        state.height = height;
        Ok(())
    }

    fn hwnd_mouse_target(&self, window_id: u32, x: i32, y: i32) -> Option<(u32, u32, u32)> {
        let hwnd = *self.sdl_window_to_hwnd.get(&window_id)?;
        let state = self.snapshot_windows.get(&hwnd)?;
        let (x, y) = Self::sdl_xy(state.width, state.height, x, y);
        Some((hwnd, x, y))
    }

    fn screenshot_png(&self) -> Result<Vec<u8>> {
        if let Some(state) = self
            .snapshot_windows
            .get(&self.snapshot_screenshot_hwnd)
            .or_else(|| self.snapshot_windows.values().next())
        {
            return png::encode_rgba_png(state.width, state.height, &state.rgba);
        }
        Err(Error::Hle(
            "SDL snapshot screenshot requested before any snapshot window exists".to_string(),
        ))
    }
}

#[cfg(feature = "sdl2")]
impl Backend for SdlBackend {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn uses_snapshot_presentation(&self) -> bool {
        true
    }

    fn present_snapshot(
        &mut self,
        snapshot: &PresentationSnapshot,
        updates: &[SurfaceUpdate],
    ) -> Result<()> {
        use sdl2::video::WindowPos;

        let surfaces = snapshot
            .surfaces
            .iter()
            .map(|surface| (surface.handle, surface))
            .collect::<HashMap<_, _>>();
        let mut live = HashSet::new();
        for window in snapshot
            .windows
            .iter()
            .filter(|window| window.parent == 0 && window.visible && window.client_surface != 0)
        {
            let Some(surface) = surfaces.get(&window.client_surface).copied() else {
                continue;
            };
            live.insert(window.hwnd);
            if !self.snapshot_windows.contains_key(&window.hwnd) {
                let state = Self::create_snapshot_window(&self.video, window, surface)?;
                self.sdl_window_to_hwnd.insert(state.window_id, window.hwnd);
                self.snapshot_windows.insert(window.hwnd, state);
            }
            let state = self.snapshot_windows.get_mut(&window.hwnd).unwrap();
            state
                .canvas
                .window_mut()
                .set_title(&sdl_window_title(window))
                .map_err(sdl_error)?;
            state.canvas.window_mut().set_position(
                WindowPos::Positioned(window.rect.left),
                WindowPos::Positioned(window.rect.top),
            );
            Self::resize_snapshot_window(state, surface)?;
        }

        let stale = self
            .snapshot_windows
            .keys()
            .copied()
            .filter(|hwnd| !live.contains(hwnd))
            .collect::<Vec<_>>();
        for hwnd in stale {
            if let Some(state) = self.snapshot_windows.remove(&hwnd) {
                self.sdl_window_to_hwnd.remove(&state.window_id);
            }
        }
        self.snapshot_screenshot_hwnd = choose_snapshot_screenshot_hwnd(snapshot, &surfaces);

        for update in updates {
            for state in self.snapshot_windows.values_mut() {
                if state.surface != update.surface {
                    continue;
                }
                copy_surface_update_to_rgba(&mut state.rgba, state.width, state.height, update);
                let rect = sdl2::rect::Rect::new(
                    update.rect.left,
                    update.rect.top,
                    update.width,
                    update.height,
                );
                state
                    .texture
                    .update(Some(rect), &update.rgba, update.width as usize * 4)
                    .map_err(sdl_error)?;
            }
        }

        for state in self.snapshot_windows.values_mut() {
            state
                .canvas
                .copy(&state.texture, None, None)
                .map_err(sdl_error)?;
            state.canvas.present();
        }
        self.maybe_write_signal_screenshot();
        Ok(())
    }

    fn wants_event_poll(&self) -> bool {
        true
    }

    fn uses_wall_clock(&self) -> bool {
        true
    }

    fn poll_events(&mut self) -> Result<Vec<BackendEvent>> {
        use sdl2::event::Event;
        use sdl2::mouse::MouseButton;

        self.maybe_write_signal_screenshot();
        let mut events = Vec::new();
        let width = self.width;
        let height = self.height;
        let sdl_events = self.event_pump.poll_iter().collect::<Vec<_>>();
        for event in sdl_events {
            match event {
                Event::Quit { .. } => events.push(BackendEvent::Quit),
                Event::MouseMotion {
                    window_id, x, y, ..
                } => {
                    if let Some((hwnd, x, y)) = self.hwnd_mouse_target(window_id, x, y) {
                        events.push(BackendEvent::MouseMoveHwnd { hwnd, x, y });
                    } else {
                        let (x, y) = Self::sdl_xy(width, height, x, y);
                        events.push(BackendEvent::MouseMove { x, y });
                    }
                }
                Event::MouseButtonDown {
                    mouse_btn: MouseButton::Left,
                    window_id,
                    x,
                    y,
                    ..
                } => {
                    if let Some((hwnd, x, y)) = self.hwnd_mouse_target(window_id, x, y) {
                        events.push(BackendEvent::MouseButtonDownHwnd { hwnd, x, y });
                    } else {
                        let (x, y) = Self::sdl_xy(width, height, x, y);
                        events.push(BackendEvent::MouseButtonDown { x, y });
                    }
                }
                Event::MouseButtonUp {
                    mouse_btn: MouseButton::Left,
                    window_id,
                    x,
                    y,
                    ..
                } => {
                    if let Some((hwnd, x, y)) = self.hwnd_mouse_target(window_id, x, y) {
                        events.push(BackendEvent::MouseButtonUpHwnd { hwnd, x, y });
                    } else {
                        let (x, y) = Self::sdl_xy(width, height, x, y);
                        events.push(BackendEvent::MouseButtonUp { x, y });
                    }
                }
                Event::MouseButtonDown {
                    mouse_btn: MouseButton::Right,
                    window_id,
                    x,
                    y,
                    ..
                } => {
                    if let Some((hwnd, x, y)) = self.hwnd_mouse_target(window_id, x, y) {
                        events.push(BackendEvent::MouseRightButtonDownHwnd { hwnd, x, y });
                    } else {
                        let (x, y) = Self::sdl_xy(width, height, x, y);
                        events.push(BackendEvent::MouseRightButtonDown { x, y });
                    }
                }
                Event::MouseButtonUp {
                    mouse_btn: MouseButton::Right,
                    window_id,
                    x,
                    y,
                    ..
                } => {
                    if let Some((hwnd, x, y)) = self.hwnd_mouse_target(window_id, x, y) {
                        events.push(BackendEvent::MouseRightButtonUpHwnd { hwnd, x, y });
                    } else {
                        let (x, y) = Self::sdl_xy(width, height, x, y);
                        events.push(BackendEvent::MouseRightButtonUp { x, y });
                    }
                }
                Event::KeyDown {
                    keycode: Some(keycode),
                    repeat: false,
                    ..
                } => {
                    if let Some(vk) = sdl_keycode_to_vk(keycode) {
                        events.push(BackendEvent::KeyDown { vk });
                    }
                }
                Event::KeyUp {
                    keycode: Some(keycode),
                    ..
                } => {
                    if let Some(vk) = sdl_keycode_to_vk(keycode) {
                        events.push(BackendEvent::KeyUp { vk });
                    }
                }
                Event::TextInput { text, .. } => {
                    events.push(BackendEvent::TextInput { text });
                }
                _ => {}
            }
        }
        self.service_ws_commands(&mut events);
        Ok(events)
    }

    fn write_png(&self, path: &Path) -> Result<()> {
        let png = self.screenshot_png()?;
        std::fs::write(path, png).map_err(Error::Io)
    }
}

#[cfg(feature = "sdl2")]
fn choose_snapshot_screenshot_hwnd(
    snapshot: &PresentationSnapshot,
    surfaces: &HashMap<u32, &SurfaceSnapshot>,
) -> u32 {
    let candidates = snapshot
        .windows
        .iter()
        .filter(|window| window.parent == 0 && window.visible && window.client_surface != 0)
        .filter(|window| surfaces.contains_key(&window.client_surface))
        .collect::<Vec<_>>();
    candidates
        .iter()
        .copied()
        .filter(|window| window.ddraw_owned)
        .max_by_key(|window| {
            (
                u32::from(window.hwnd == snapshot.active_hwnd),
                window.z,
                window.hwnd,
            )
        })
        .or_else(|| {
            (snapshot.focus_hwnd != 0).then(|| {
                candidates
                    .iter()
                    .copied()
                    .find(|window| window.hwnd == snapshot.active_hwnd)
            })?
        })
        .or_else(|| {
            candidates.iter().copied().max_by_key(|window| {
                let surface = surfaces.get(&window.client_surface).unwrap();
                (
                    surface.width.saturating_mul(surface.height),
                    window.z,
                    window.hwnd,
                )
            })
        })
        .map(|window| window.hwnd)
        .unwrap_or(0)
}

#[cfg(feature = "sdl2")]
fn sdl_window_title(window: &WindowSnapshot) -> String {
    let title = if !window.title.is_empty() {
        window.title.clone()
    } else if !window.class_name.is_empty() {
        window.class_name.clone()
    } else {
        format!("HWND {:08x}", window.hwnd)
    };
    title.replace('\0', " ")
}

#[cfg(feature = "sdl2")]
fn copy_surface_update_to_rgba(
    rgba: &mut [u8],
    surface_width: u32,
    surface_height: u32,
    update: &SurfaceUpdate,
) {
    if update.width == 0 || update.height == 0 {
        return;
    }
    let left = update.rect.left.max(0) as u32;
    let top = update.rect.top.max(0) as u32;
    if left >= surface_width || top >= surface_height {
        return;
    }
    let copy_w = update.width.min(surface_width - left) as usize;
    let copy_h = update.height.min(surface_height - top) as usize;
    let src_stride = update.width as usize * 4;
    let dst_stride = surface_width as usize * 4;
    for row in 0..copy_h {
        let src = row * src_stride;
        let dst = (top as usize + row) * dst_stride + left as usize * 4;
        rgba[dst..dst + copy_w * 4].copy_from_slice(&update.rgba[src..src + copy_w * 4]);
    }
}

#[cfg(feature = "sdl2")]
fn sdl_error(err: impl std::fmt::Display) -> crate::Error {
    crate::Error::Hle(format!("sdl2: {err}"))
}

#[cfg(feature = "sdl2")]
struct SdlWsControl {
    rx: Receiver<SdlWsCommand>,
}

#[cfg(feature = "sdl2")]
enum SdlWsCommand {
    Event(BackendEvent),
    Screenshot { reply: Sender<Result<Vec<u8>>> },
}

#[cfg(feature = "sdl2")]
fn start_sdl_ws_control(addr: &str) -> Result<SdlWsControl> {
    let listener = TcpListener::bind(addr).map_err(Error::Io)?;
    let local_addr = listener.local_addr().map_err(Error::Io)?;
    let (tx, rx) = mpsc::channel();
    eprintln!("wemu: SDL websocket control listening on ws://{local_addr}");
    thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let tx = tx.clone();
                    thread::spawn(move || {
                        if let Err(err) = handle_sdl_ws_client(stream, tx) {
                            eprintln!("wemu: SDL websocket client error: {err}");
                        }
                    });
                }
                Err(err) => {
                    eprintln!("wemu: SDL websocket accept error: {err}");
                    break;
                }
            }
        }
    });
    Ok(SdlWsControl { rx })
}

#[cfg(feature = "sdl2")]
fn handle_sdl_ws_client(mut stream: TcpStream, tx: Sender<SdlWsCommand>) -> std::io::Result<()> {
    let key = read_ws_handshake_key(&mut stream)?;
    let accept = ws_accept_key(&key);
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    )?;

    loop {
        let Some((opcode, payload)) = read_ws_frame(&mut stream)? else {
            return Ok(());
        };
        match opcode {
            0x1 => {
                let text = String::from_utf8_lossy(&payload);
                handle_ws_text_command(&mut stream, &tx, text.trim())?;
            }
            0x8 => return Ok(()),
            0x9 => write_ws_frame(&mut stream, 0xA, &payload)?,
            _ => write_ws_frame(&mut stream, 0x1, b"err unsupported opcode\n")?,
        }
    }
}

#[cfg(feature = "sdl2")]
fn handle_ws_text_command(
    stream: &mut TcpStream,
    tx: &Sender<SdlWsCommand>,
    line: &str,
) -> std::io::Result<()> {
    let mut parts = line.split_whitespace();
    let Some(cmd) = parts.next() else {
        write_ws_frame(stream, 0x1, b"err empty command\n")?;
        return Ok(());
    };
    match cmd {
        "ping" => write_ws_frame(stream, 0x1, b"pong\n")?,
        "text" => {
            let text = parts.collect::<Vec<_>>().join(" ");
            if text.is_empty() {
                write_ws_frame(stream, 0x1, b"err expected text\n")?;
                return Ok(());
            }
            send_ws_event(tx, BackendEvent::Text { text }, stream)?;
        }
        "keydown" | "keyup" => {
            let Some(key) = parts.next() else {
                write_ws_frame(stream, 0x1, b"err expected key\n")?;
                return Ok(());
            };
            let Some(vk) = parse_ws_key(key) else {
                write_ws_frame(stream, 0x1, b"err unknown key\n")?;
                return Ok(());
            };
            let event = if cmd == "keydown" {
                BackendEvent::KeyDown { vk }
            } else {
                BackendEvent::KeyUp { vk }
            };
            send_ws_event(tx, event, stream)?;
        }
        "key" => {
            let Some(key) = parts.next() else {
                write_ws_frame(stream, 0x1, b"err expected key\n")?;
                return Ok(());
            };
            let Some(vk) = parse_ws_key(key) else {
                write_ws_frame(stream, 0x1, b"err unknown key\n")?;
                return Ok(());
            };
            let mut ok = tx
                .send(SdlWsCommand::Event(BackendEvent::KeyDown { vk }))
                .is_ok();
            if let Some(text) = ws_text_for_key(key, vk) {
                ok = ok
                    && tx
                        .send(SdlWsCommand::Event(BackendEvent::Text { text }))
                        .is_ok();
            }
            ok = ok
                && tx
                    .send(SdlWsCommand::Event(BackendEvent::KeyUp { vk }))
                    .is_ok();
            if !ok {
                write_ws_frame(stream, 0x1, b"err emulator channel closed\n")?;
            } else {
                write_ws_frame(stream, 0x1, b"ok\n")?;
            }
        }
        "move" | "down" | "up" | "rightdown" | "rightup" => {
            let Some(target) = parse_ws_mouse_target(parts.next(), parts.next(), parts.next())
            else {
                write_ws_frame(stream, 0x1, b"err expected [hwnd] x y\n")?;
                return Ok(());
            };
            let event = ws_mouse_event(cmd, target);
            send_ws_event(tx, event, stream)?;
        }
        "click" => {
            let Some(target) = parse_ws_mouse_target(parts.next(), parts.next(), parts.next())
            else {
                write_ws_frame(stream, 0x1, b"err expected [hwnd] x y\n")?;
                return Ok(());
            };
            if tx
                .send(SdlWsCommand::Event(ws_mouse_event("down", target)))
                .is_err()
                || tx
                    .send(SdlWsCommand::Event(ws_mouse_event("up", target)))
                    .is_err()
            {
                write_ws_frame(stream, 0x1, b"err emulator channel closed\n")?;
            } else {
                write_ws_frame(stream, 0x1, b"ok\n")?;
            }
        }
        "rightclick" => {
            let Some(target) = parse_ws_mouse_target(parts.next(), parts.next(), parts.next())
            else {
                write_ws_frame(stream, 0x1, b"err expected [hwnd] x y\n")?;
                return Ok(());
            };
            if tx
                .send(SdlWsCommand::Event(ws_mouse_event("rightdown", target)))
                .is_err()
                || tx
                    .send(SdlWsCommand::Event(ws_mouse_event("rightup", target)))
                    .is_err()
            {
                write_ws_frame(stream, 0x1, b"err emulator channel closed\n")?;
            } else {
                write_ws_frame(stream, 0x1, b"ok\n")?;
            }
        }
        "screenshot" => {
            let (reply_tx, reply_rx) = mpsc::channel();
            if tx
                .send(SdlWsCommand::Screenshot { reply: reply_tx })
                .is_err()
            {
                write_ws_frame(stream, 0x1, b"err emulator channel closed\n")?;
                return Ok(());
            }
            match reply_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(png)) => write_ws_frame(stream, 0x2, &png)?,
                Ok(Err(err)) => {
                    write_ws_frame(stream, 0x1, format!("err {err}\n").as_bytes())?;
                }
                Err(_) => write_ws_frame(stream, 0x1, b"err screenshot timeout\n")?,
            }
        }
        _ => write_ws_frame(stream, 0x1, b"err unknown command\n")?,
    }
    Ok(())
}

#[cfg(feature = "sdl2")]
fn send_ws_event(
    tx: &Sender<SdlWsCommand>,
    event: BackendEvent,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    if tx.send(SdlWsCommand::Event(event)).is_err() {
        write_ws_frame(stream, 0x1, b"err emulator channel closed\n")
    } else {
        write_ws_frame(stream, 0x1, b"ok\n")
    }
}

#[cfg(feature = "sdl2")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WsMouseTarget {
    Legacy { x: u32, y: u32 },
    Hwnd { hwnd: u32, x: u32, y: u32 },
}

#[cfg(feature = "sdl2")]
fn ws_mouse_event(cmd: &str, target: WsMouseTarget) -> BackendEvent {
    match (cmd, target) {
        ("move", WsMouseTarget::Legacy { x, y }) => BackendEvent::MouseMove { x, y },
        ("down", WsMouseTarget::Legacy { x, y }) => BackendEvent::MouseButtonDown { x, y },
        ("up", WsMouseTarget::Legacy { x, y }) => BackendEvent::MouseButtonUp { x, y },
        ("rightdown", WsMouseTarget::Legacy { x, y }) => {
            BackendEvent::MouseRightButtonDown { x, y }
        }
        ("rightup", WsMouseTarget::Legacy { x, y }) => BackendEvent::MouseRightButtonUp { x, y },
        ("move", WsMouseTarget::Hwnd { hwnd, x, y }) => BackendEvent::MouseMoveHwnd { hwnd, x, y },
        ("down", WsMouseTarget::Hwnd { hwnd, x, y }) => {
            BackendEvent::MouseButtonDownHwnd { hwnd, x, y }
        }
        ("up", WsMouseTarget::Hwnd { hwnd, x, y }) => {
            BackendEvent::MouseButtonUpHwnd { hwnd, x, y }
        }
        ("rightdown", WsMouseTarget::Hwnd { hwnd, x, y }) => {
            BackendEvent::MouseRightButtonDownHwnd { hwnd, x, y }
        }
        ("rightup", WsMouseTarget::Hwnd { hwnd, x, y }) => {
            BackendEvent::MouseRightButtonUpHwnd { hwnd, x, y }
        }
        _ => unreachable!("unknown websocket mouse command {cmd}"),
    }
}

#[cfg(feature = "sdl2")]
fn parse_ws_mouse_target(
    first: Option<&str>,
    second: Option<&str>,
    third: Option<&str>,
) -> Option<WsMouseTarget> {
    match (first, second, third) {
        (Some(x), Some(y), None) => {
            parse_ws_xy(Some(x), Some(y)).map(|(x, y)| WsMouseTarget::Legacy { x, y })
        }
        (Some(hwnd), Some(x), Some(y)) => Some(WsMouseTarget::Hwnd {
            hwnd: parse_ws_u32(hwnd)?,
            x: parse_ws_u32(x)?,
            y: parse_ws_u32(y)?,
        }),
        _ => None,
    }
}

#[cfg(feature = "sdl2")]
fn parse_ws_xy(x: Option<&str>, y: Option<&str>) -> Option<(u32, u32)> {
    Some((parse_ws_u32(x?)?, parse_ws_u32(y?)?))
}

#[cfg(feature = "sdl2")]
fn parse_ws_u32(value: &str) -> Option<u32> {
    value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .map_or_else(
            || value.parse().ok(),
            |hex| u32::from_str_radix(hex, 16).ok(),
        )
}

#[cfg(feature = "sdl2")]
fn parse_ws_key(key: &str) -> Option<u32> {
    crate::journal::parse_key_value(key)
}

#[cfg(feature = "sdl2")]
fn ws_text_for_key(key: &str, vk: u32) -> Option<String> {
    if key.chars().count() == 1 {
        let ch = key.chars().next()?;
        if ch.is_ascii_alphanumeric() {
            return Some(ch.to_string());
        }
    }
    match vk {
        0x20 => Some(" ".to_string()),
        0x0d => Some("\r".to_string()),
        _ => None,
    }
}

#[cfg(feature = "sdl2")]
fn sdl_keycode_to_vk(keycode: sdl2::keyboard::Keycode) -> Option<u32> {
    use sdl2::keyboard::Keycode;
    match keycode {
        Keycode::A => Some(0x41),
        Keycode::B => Some(0x42),
        Keycode::C => Some(0x43),
        Keycode::D => Some(0x44),
        Keycode::E => Some(0x45),
        Keycode::F => Some(0x46),
        Keycode::G => Some(0x47),
        Keycode::H => Some(0x48),
        Keycode::I => Some(0x49),
        Keycode::J => Some(0x4a),
        Keycode::K => Some(0x4b),
        Keycode::L => Some(0x4c),
        Keycode::M => Some(0x4d),
        Keycode::N => Some(0x4e),
        Keycode::O => Some(0x4f),
        Keycode::P => Some(0x50),
        Keycode::Q => Some(0x51),
        Keycode::R => Some(0x52),
        Keycode::S => Some(0x53),
        Keycode::T => Some(0x54),
        Keycode::U => Some(0x55),
        Keycode::V => Some(0x56),
        Keycode::W => Some(0x57),
        Keycode::X => Some(0x58),
        Keycode::Y => Some(0x59),
        Keycode::Z => Some(0x5a),
        Keycode::Num0 | Keycode::Kp0 => Some(0x30),
        Keycode::Num1 | Keycode::Kp1 => Some(0x31),
        Keycode::Num2 | Keycode::Kp2 => Some(0x32),
        Keycode::Num3 | Keycode::Kp3 => Some(0x33),
        Keycode::Num4 | Keycode::Kp4 => Some(0x34),
        Keycode::Num5 | Keycode::Kp5 => Some(0x35),
        Keycode::Num6 | Keycode::Kp6 => Some(0x36),
        Keycode::Num7 | Keycode::Kp7 => Some(0x37),
        Keycode::Num8 | Keycode::Kp8 => Some(0x38),
        Keycode::Num9 | Keycode::Kp9 => Some(0x39),
        Keycode::Semicolon => Some(0xba),
        Keycode::Equals => Some(0xbb),
        Keycode::Comma => Some(0xbc),
        Keycode::Minus => Some(0xbd),
        Keycode::Period => Some(0xbe),
        Keycode::Slash => Some(0xbf),
        Keycode::Backquote => Some(0xc0),
        Keycode::LeftBracket => Some(0xdb),
        Keycode::Backslash => Some(0xdc),
        Keycode::RightBracket => Some(0xdd),
        Keycode::Quote => Some(0xde),
        Keycode::Space => Some(0x20),
        Keycode::Return | Keycode::KpEnter => Some(0x0d),
        Keycode::KpDivide => Some(0x6f),
        Keycode::Backspace => Some(0x08),
        Keycode::Tab => Some(0x09),
        Keycode::Escape => Some(0x1b),
        Keycode::LShift | Keycode::RShift => Some(0x10),
        Keycode::LCtrl | Keycode::RCtrl => Some(0x11),
        Keycode::LAlt | Keycode::RAlt => Some(0x12),
        Keycode::Left => Some(0x25),
        Keycode::Up => Some(0x26),
        Keycode::Right => Some(0x27),
        Keycode::Down => Some(0x28),
        Keycode::Delete => Some(0x2e),
        Keycode::Home => Some(0x24),
        Keycode::End => Some(0x23),
        Keycode::F1 => Some(0x70),
        Keycode::F2 => Some(0x71),
        Keycode::F3 => Some(0x72),
        Keycode::F4 => Some(0x73),
        Keycode::F5 => Some(0x74),
        Keycode::F6 => Some(0x75),
        Keycode::F7 => Some(0x76),
        Keycode::F8 => Some(0x77),
        Keycode::F9 => Some(0x78),
        Keycode::F10 => Some(0x79),
        Keycode::F11 => Some(0x7a),
        Keycode::F12 => Some(0x7b),
        _ => None,
    }
}

#[cfg(feature = "sdl2")]
fn read_ws_handshake_key(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut header = Vec::new();
    let mut byte = [0u8; 1];
    while !header.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        header.push(byte[0]);
        if header.len() > 8192 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "websocket header too large",
            ));
        }
    }
    let text = String::from_utf8_lossy(&header);
    for line in text.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("Sec-WebSocket-Key") {
            return Ok(value.trim().to_string());
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "missing Sec-WebSocket-Key",
    ))
}

#[cfg(feature = "sdl2")]
fn read_ws_frame(stream: &mut TcpStream) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 2];
    match stream.read_exact(&mut head) {
        Ok(()) => {}
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
            ) =>
        {
            return Ok(None);
        }
        Err(err) => return Err(err),
    }
    let opcode = head[0] & 0x0f;
    let masked = (head[1] & 0x80) != 0;
    let mut len = (head[1] & 0x7f) as u64;
    if len == 126 {
        let mut bytes = [0u8; 2];
        stream.read_exact(&mut bytes)?;
        len = u16::from_be_bytes(bytes) as u64;
    } else if len == 127 {
        let mut bytes = [0u8; 8];
        stream.read_exact(&mut bytes)?;
        len = u64::from_be_bytes(bytes);
    }
    if len > 16 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "websocket frame too large",
        ));
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask)?;
    }
    let mut payload = vec![0u8; len as usize];
    stream.read_exact(&mut payload)?;
    if masked {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[i & 3];
        }
    }
    Ok(Some((opcode, payload)))
}

#[cfg(feature = "sdl2")]
fn write_ws_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(10);
    header.push(0x80 | (opcode & 0x0f));
    if payload.len() < 126 {
        header.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        header.push(126);
        header.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    stream.write_all(&header)?;
    stream.write_all(payload)?;
    Ok(())
}

#[cfg(feature = "sdl2")]
fn ws_accept_key(key: &str) -> String {
    let mut bytes = key.as_bytes().to_vec();
    bytes.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64_encode(&sha1_digest(&bytes))
}

#[cfg(feature = "sdl2")]
fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b2 & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(feature = "sdl2")]
fn sha1_digest(bytes: &[u8]) -> [u8; 20] {
    let mut h0 = 0x6745_2301u32;
    let mut h1 = 0xefcd_ab89u32;
    let mut h2 = 0x98ba_dcfeu32;
    let mut h3 = 0x1032_5476u32;
    let mut h4 = 0xc3d2_e1f0u32;
    let bit_len = (bytes.len() as u64) * 8;
    let mut msg = bytes.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let mut a = h0;
        let mut b = h1;
        let mut c = h2;
        let mut d = h3;
        let mut e = h4;
        for i in 0..80 {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in [h0, h1, h2, h3, h4].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Backend, HeadlessBackend};

    #[test]
    fn headless_backend_only_reports_logical_dimensions() {
        let backend = HeadlessBackend::new(3, 2);

        assert_eq!(backend.width(), 3);
        assert_eq!(backend.height(), 2);
    }

    #[cfg(feature = "sdl2")]
    #[test]
    fn parse_ws_mouse_target_supports_legacy_and_hwnd_forms() {
        assert_eq!(
            super::parse_ws_mouse_target(Some("12"), Some("34"), None),
            Some(super::WsMouseTarget::Legacy { x: 12, y: 34 })
        );
        assert_eq!(
            super::parse_ws_mouse_target(Some("0x20001"), Some("12"), Some("34")),
            Some(super::WsMouseTarget::Hwnd {
                hwnd: 0x0002_0001,
                x: 12,
                y: 34,
            })
        );
    }

    #[cfg(feature = "sdl2")]
    #[test]
    fn ws_mouse_event_maps_hwnd_targets_to_hwnd_backend_events() {
        assert_eq!(
            super::ws_mouse_event(
                "down",
                super::WsMouseTarget::Hwnd {
                    hwnd: 0x0002_0001,
                    x: 12,
                    y: 34,
                },
            ),
            super::BackendEvent::MouseButtonDownHwnd {
                hwnd: 0x0002_0001,
                x: 12,
                y: 34,
            }
        );
    }
}
