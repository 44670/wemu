// SPDX-License-Identifier: Apache-2.0
//! A standalone 3DOX frontend. App DB and VFS own drive selection.
use super::{
    display::{self, Lcd},
    input::Mouse,
    memory,
    path::PathBuf,
};
use crate::{
    backend::{BackendEvent as Event, HeadlessBackend},
    Emulator, Error, Result, RunConfig, RunOutcome,
};
use alloc::{
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};
use core::ffi::{c_char, CStr};
use three_dos::{debug_readline, fs, process_events_and_scan_input, time_us, TOUCH};

extern "C" {
    fn d3_status() -> u32;
    fn d3_debug_active() -> bool;
    fn d3_return_to_menu(argc: i32, argv: *const *const c_char) -> i32;
}

fn hardware_status() {
    let flags = unsafe { d3_status() };
    eprintln!(
        "CPU {} MHz L2={} status={flags:02x}",
        if flags & 8 != 0 { 804 } else { 268 },
        flags & 16 != 0
    );
}

fn is_exe(path: &str) -> bool {
    path.starts_with('/')
        && path
            .as_bytes()
            .last_chunk::<4>()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(b".exe"))
}

// A direct launch never searches the card. A USB developer can still
// supply one specific absolute path after the prompt appears.
fn prompt_for_exe(from_menu: bool) -> Option<String> {
    let usb = !from_menu && unsafe { d3_debug_active() };
    eprintln!("Select an EXE in the 3DOS menu.");
    if usb {
        eprintln!("USB command: run /path/to/game.exe");
    }
    let mut line = [0; 65];
    loop {
        display::select_exe(from_menu, usb);
        let input = process_events_and_scan_input();
        if input.pressed & (2 | TOUCH) != 0 || input.held & 12 == 12 {
            return None;
        }
        match debug_readline(&mut line) {
            Some("quit") => return None,
            Some(cmd) if usb => {
                if let Some(path) = cmd.strip_prefix("run ").filter(|p| is_exe(p)) {
                    return Some(path.to_string());
                }
                eprintln!("Use run /path/to/game.exe or quit");
            }
            _ => (),
        }
    }
}

fn confirm_interpreter(path: &str, reason: &str) -> Option<u32> {
    let mut line = [0; 65];
    eprintln!("Interpreter mode. Press A or send continue to play.");
    loop {
        display::interpreter(path, reason);
        let input = process_events_and_scan_input();
        let cmd = debug_readline(&mut line);
        if input.pressed & 2 != 0 || cmd == Some("quit") {
            return None;
        }
        if input.pressed & (1 | TOUCH) != 0 || cmd == Some("continue") {
            // Suppress the confirmation gesture through its release.
            return Some(input.held & (1 | TOUCH));
        }
    }
}

fn client_event(event: &Event, hwnd: u32) -> Event {
    match *event {
        Event::MouseMove { x, y } => Event::MouseMoveHwnd { hwnd, x, y },
        Event::MouseButtonDown { x, y } => Event::MouseButtonDownHwnd { hwnd, x, y },
        Event::MouseButtonUp { x, y } => Event::MouseButtonUpHwnd { hwnd, x, y },
        Event::MouseRightButtonDown { x, y } => Event::MouseRightButtonDownHwnd { hwnd, x, y },
        Event::MouseRightButtonUp { x, y } => Event::MouseRightButtonUpHwnd { hwnd, x, y },
        _ => event.clone(),
    }
}

fn status(emu: &Emulator, lcd: &Lcd, pad: &Mouse) {
    let (heap, guest) = memory::usage();
    let (x, y) = pad.position();
    eprintln!(
        "ins={} eip={:08x} host={}K guest={}K mouse={}x{} buttons={}",
        emu.insns,
        emu.cpu.eip,
        heap / 1024,
        guest / 1024,
        x,
        y,
        pad.buttons
    );
    hardware_status();
    lcd.status();
    super::fs::report();
    #[cfg(feature = "aot")]
    if let Some(native) = &emu.aot {
        native.report();
    }
}

fn console(line: &str, emu: &Emulator, lcd: &Lcd, pad: &mut Mouse, events: &mut Vec<Event>) {
    let mut args = line.split_ascii_whitespace();
    match args.next() {
        Some("state") => status(emu, lcd, pad),
        Some("quit") => events.push(Event::Quit),
        Some("zoom") => {
            pad.zoom = !pad.zoom;
            eprintln!("zoom={}", pad.zoom);
        }
        Some(cmd @ ("move" | "click" | "right")) => {
            if let (Some(x), Some(y)) = (
                args.next().and_then(|a| a.parse().ok()),
                args.next().and_then(|a| a.parse().ok()),
            ) {
                pad.warp(x, y, events);
                let (x, y) = pad.position();
                match cmd {
                    "click" => events.extend([
                        Event::MouseButtonDown { x, y },
                        Event::MouseButtonUp { x, y },
                    ]),
                    "right" => events.extend([
                        Event::MouseRightButtonDown { x, y },
                        Event::MouseRightButtonUp { x, y },
                    ]),
                    _ => (),
                }
                eprintln!("{cmd} {x} {y}");
            }
        }
        Some("key") => {
            if let Some(vk) = args.next().and_then(|s| s.parse().ok()) {
                events.extend([Event::KeyDown { vk }, Event::KeyUp { vk }]);
            }
        }
        _ => eprintln!("state | move X Y | click X Y | right X Y | key VK | zoom | quit"),
    }
}

// Test builds use the regular deterministic scheduler with a supplied journal.
// The final frame still passes through the real LCD conversion and present.
#[cfg(feature = "replay")]
fn replay(emu: &mut Emulator) -> Result<()> {
    use crate::cpu::Reg::*;
    let start = time_us();
    let stop = emu.run()?;
    let elapsed = time_us().wrapping_sub(start);
    let mut lcd = Lcd::new();
    let mut mouse = Mouse::new(time_us());
    lcd.update(emu, &mut mouse)?;
    let regs = [Eax, Ecx, Edx, Ebx, Esp, Ebp, Esi, Edi].map(|reg| emu.cpu.reg(reg));
    eprintln!(
        "replay {stop:?} run_us={elapsed} flags={:08x} regs={regs:08x?}",
        emu.cpu.eflags()
    );
    status(emu, &lcd, &mouse);
    Ok(())
}

fn launch(exe: String, mut carried: u32) -> Result<()> {
    eprintln!("wemu: {exe}");
    let cfg = RunConfig {
        exe: PathBuf::from(exe),
        screenshot: None,
        #[cfg(feature = "replay")]
        max_insns: env!("WEMU_LIMIT")
            .parse()
            .map_err(|_| Error::Cli("invalid WEMU_LIMIT".into()))?,
        #[cfg(feature = "replay")]
        journal: Some(crate::JournalInput::Inline(env!("WEMU_REPLAY").into())),
        ..RunConfig::default()
    };
    super::fs::select_game(&cfg.exe)?;
    let mut emu = Emulator::new();
    emu.configure(&cfg)?;
    let path = emu.resolve_load_exe(&cfg)?;
    #[cfg(feature = "aot")]
    let fallback = {
        let bytes = super::fs::read(&path)?;
        emu.load_exe_bytes(&path, &bytes)?;
        match super::aot::load(&path, &bytes) {
            Ok(native) => {
                emu.aot = Some(native);
                None
            }
            Err(reason) => Some(reason),
        }
    };
    #[cfg(not(feature = "aot"))]
    let fallback = {
        emu.load_exe(&path)?;
        Some("AOT disabled in this build")
    };
    if let Some(reason) = fallback {
        eprintln!("AOT fallback: {reason}");
        // Journal replays are unattended and do not consume live input.
        if !cfg!(feature = "replay") {
            let Some(held) = confirm_interpreter(path.as_str(), reason) else {
                return Ok(());
            };
            carried = held;
        }
    }
    display::initialize();
    #[cfg(feature = "replay")]
    if cfg.journal.is_some() {
        return replay(&mut emu);
    }
    emu.backend = Box::new(HeadlessBackend::new_live(640, 480));
    emu.set_frontend_timing(60, 0);
    let mut lcd = Lcd::new();
    let mut pad = Mouse::new(time_us());
    let mut events = Vec::with_capacity(12);
    let mut line = [0; 65];
    let mut last_input = time_us().wrapping_sub(8000);
    eprintln!("PE loaded, entry={:08x} big5={}", emu.cpu.eip, emu.gdi_big5);
    super::fs::report();
    let mut input_hwnd = 0;
    loop {
        let now = time_us();
        if now.wrapping_sub(last_input) >= 6500 {
            events.clear();
            if lcd.hwnd != input_hwnd {
                let (x, y) = pad.position();
                events.push(Event::MouseMove { x, y });
                input_hwnd = lcd.hwnd;
            }
            let mut input = process_events_and_scan_input();
            // A tap on an EXE in the browser must not click inside the game.
            carried &= input.held;
            input.held &= !carried;
            pad.update(input, now, &mut events);
            if let Some(cmd) = debug_readline(&mut line) {
                console(cmd, &emu, &lcd, &mut pad, &mut events);
            }
            if lcd.hwnd != 0 {
                for event in &mut events {
                    *event = client_event(event, lcd.hwnd);
                }
            }
            if !events.is_empty() && emu.apply_frontend_events(&events)?.is_some() {
                break;
            }
            last_input = now;
        }
        let outcome = emu.run_until_yield(6);
        lcd.update(&mut emu, &mut pad)?;
        match outcome {
            Ok(RunOutcome::Stopped(stop)) => {
                eprintln!("Stopped {stop:?}");
                break;
            }
            Ok(RunOutcome::AsyncIo) => {
                return Err(Error::Hle("unexpected asynchronous SD request".into()))
            }
            Ok(RunOutcome::Waiting { next_wake_ms }) => {
                let until = next_wake_ms.unwrap_or(6).min(6) * 1000;
                let start = time_us();
                while time_us().wrapping_sub(start) < until
                    && time_us().wrapping_sub(last_input) < 6500
                {
                    core::hint::spin_loop();
                }
            }
            Ok(RunOutcome::Timeout) => {}
            Err(e) => {
                status(&emu, &lcd, &pad);
                return Err(e);
            }
        }
    }
    status(&emu, &lcd, &pad);
    Ok(())
}

fn wait_for_back(title: &CStr, detail: &CStr) {
    let mut line = [0; 65];
    loop {
        display::notice(title, detail);
        let input = process_events_and_scan_input();
        if input.pressed & (2 | three_dos::TOUCH) != 0 || debug_readline(&mut line) == Some("quit")
        {
            return;
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn main(argc: i32, argv: *const *const c_char) -> i32 {
    let from_menu = argc > 0 && !argv.is_null();
    let carried = if from_menu {
        process_events_and_scan_input().held & (1 | three_dos::TOUCH)
    } else {
        0
    };
    eprintln!("wemu / 3DOS");
    hardware_status();
    let selected = if from_menu && argc > 1 {
        CStr::from_ptr(*argv.add(1))
            .to_str()
            .ok()
            .filter(|path| is_exe(path))
    } else {
        None
    };
    let exe = selected
        .map(str::to_string)
        .or_else(|| prompt_for_exe(from_menu));
    if let Some(exe) = exe {
        display::message(c"Loading Windows EXE...", false);
        match fs::with_mount(|| Ok(launch(exe, carried))) {
            Ok(Ok(())) => eprintln!("wemu finished"),
            error => {
                eprintln!("Launch failed {error:?}");
                if !from_menu {
                    display::message(c"Stopped. Check the USB log.", true);
                    return 1;
                }
                wait_for_back(c"Game stopped", c"Check the EXE and its game files.");
            }
        }
    }
    // A direct USB launch must never load an SD menu on its own.
    if !from_menu {
        return 0;
    }
    // The SDK copies the path before replacing the shared argument block.
    let focus = if selected.is_some() {
        argv.add(1)
    } else {
        argv
    };
    loop {
        let result = d3_return_to_menu(1, focus);
        eprintln!("Menu return failed {result}");
        wait_for_back(c"Menu unavailable", c"Check /3dos/menu.3dox and retry.");
    }
}
