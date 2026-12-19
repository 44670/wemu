#!/usr/bin/env python3
"""Interact with the cooperative PE UI through Chromium ZIP storage or SDL2/X11."""
import argparse
from functools import partial
import hashlib
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import subprocess
import threading
import time
import zipfile

from vfs_browser_regression import QuietHandler

REPO = Path(__file__).resolve().parents[1]


def observations(output):
    summary = re.search(r"THREAD_RESULT checks=(\d+) failures=(\d+)", output)
    assert summary and int(summary[1]) == 20 and summary[2] == "0", output
    return re.findall(r"^THREAD .+$", output, re.M)


def browser_run(mount, out):
    from playwright.sync_api import sync_playwright
    archive = out / "threads-ui.zip"
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as target:
        for source in mount.iterdir():
            target.writestr(source.name, source.read_bytes())
    server = ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietHandler, directory=str(REPO / "web")))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(executable_path="/usr/bin/chromium", headless=True,
                args=["--no-sandbox", "--disable-dev-shm-usage"])
            context = browser.new_context(service_workers="block", viewport={"width": 1100, "height": 760})
            page = context.new_page()
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            page.goto(f"http://127.0.0.1:{server.server_port}/player/")
            page.evaluate("""async () => {
                const {LayeredVfs} = await import('/vfs-storage.mjs');
                const read = LayeredVfs.prototype.read;
                let delayed = false, active = 0;
                window.threadIo = {peak: 0, completions: []};
                LayeredVfs.prototype.read = async function(path, offset, len) {
                    const tracked = /input-[ab]\\.bin$/i.test(path);
                    if (tracked) threadIo.peak = Math.max(threadIo.peak, ++active);
                    try {
                        if (!delayed && /input-a\\.bin$/i.test(path)) {
                            delayed = true;
                            await new Promise(resolve => setTimeout(resolve, 150));
                        }
                        const bytes = await read.call(this, path, offset, len);
                        if (tracked) threadIo.completions.push({path, offset, length: bytes?.length});
                        return bytes;
                    } finally { if (tracked) --active; }
                };
            }""")
            page.locator("#zipFile").set_input_files(str(archive))
            page.get_by_text("Cooperative workers - READY", exact=True).wait_for(timeout=30000)
            canvas = page.locator("canvas.window-client-canvas").first
            canvas.click(position={"x": 100, "y": 100})
            page.get_by_text("Cooperative workers - PASS", exact=True).wait_for(timeout=30000)
            page.screenshot(path=str(out / "browser-ui.png"), full_page=True)
            canvas.screenshot(path=str(out / "browser-client.png"))
            io = page.evaluate("threadIo")
            assert io["peak"] >= 2 and io["completions"][0]["path"].endswith("input-b.bin"), io
            canvas.click(position={"x": 100, "y": 100})
            page.wait_for_function("document.getElementById('errDispJson')?.textContent.includes('THREAD_RESULT')", timeout=30000)
            report = json.loads(page.locator("#errDispJson").inner_text())
            (out / "browser-stop.json").write_text(json.dumps(report, indent=2) + "\n")
            output = report.get("runtime", {}).get("guestOutput", "")
            assert report.get("stop", {}).get("exitCode") == 0 and not errors, (report, errors)
            assert "VFS_COMPLETION_ORDER first=1 second=0" in output, output
            rows = observations(output)
            browser.close()
            return {"observations": rows, "io": io, "page_errors": errors,
                    "wasm_sha256": hashlib.sha256((REPO / "web/wemu.wasm").read_bytes()).hexdigest()}
    finally:
        server.shutdown()
        server.server_close()


def sdl_run(mount, out, binary):
    xvfb = subprocess.Popen(["Xvfb", "-displayfd", "1", "-screen", "0", "1024x768x24"], stdout=subprocess.PIPE,
                            stderr=(out / "xvfb.log").open("w"), text=True)
    process = None
    try:
        display = ":" + xvfb.stdout.readline().strip()
        env = dict(os.environ, DISPLAY=display, SDL_VIDEODRIVER="x11")
        command = [str(binary.resolve()), "--frontend", "sdl2", "--mount", f"C:={mount}",
                   "--cmdline", "C:\\threads-ui.exe", "--max-insns", "100000000", "--screenshot", str(out / "sdl-client.png")]
        with (out / "sdl.log").open("w") as log:
            process = subprocess.Popen(command, cwd=REPO, env=env, stdout=log, stderr=subprocess.STDOUT)
            def window(title):
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline:
                    found = subprocess.run(["xdotool", "search", "--name", title], env=env, text=True,
                                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
                    if found.returncode == 0:
                        return found.stdout.splitlines()[0]
                    if process.poll() is not None: break
                    time.sleep(0.05)
                raise AssertionError(f"SDL did not reach {title!r}; see {out / 'sdl.log'}\n" + (out / "sdl.log").read_text()[-2000:])
            def click(hwnd):
                subprocess.run(["xdotool", "windowfocus", "--sync", hwnd], env=env, check=True)
                subprocess.run(["xdotool", "mousemove", "--sync", "--window", hwnd, "100", "100"], env=env, check=True)
                # Let SDL consume X11 focus/enter events before the button
                # transition; its initial focus click is otherwise discarded.
                time.sleep(0.2)
                subprocess.run(["xdotool", "mousedown", "1"], env=env, check=True)
                time.sleep(0.05)
                subprocess.run(["xdotool", "mouseup", "1"], env=env, check=True)
            click(window("Cooperative workers - READY"))
            hwnd = window("Cooperative workers - PASS")
            click(hwnd)
            assert process.wait(timeout=30) == 0
        return {"command": command, "observations": observations((out / "sdl.log").read_text()),
                "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest()}
    finally:
        if process and process.poll() is None: process.terminate(); process.wait(timeout=5)
        xvfb.terminate()
        xvfb.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend", choices=["browser", "sdl2"], required=True)
    parser.add_argument("--binary", type=Path, default=REPO / "target/sdl2-runtime/release/wemu")
    parser.add_argument("--out-dir", type=Path, required=True)
    args = parser.parse_args()
    out = args.out_dir.resolve()
    out.mkdir(parents=True, exist_ok=True)
    mount = out / "mount"
    mount.mkdir(exist_ok=True)
    source = REPO / "tests/fixtures/runtime/threads.c"
    exe = mount / "threads-ui.exe"
    command = ["i686-w64-mingw32-gcc", "-Os", "-fno-builtin", "-nostdlib", "-Wl,--entry=_entry@0",
               "-Wl,--no-insert-timestamp", "-Wl,--subsystem,console", "-o", str(exe), str(source),
               "-lkernel32", "-luser32", "-lgdi32", "-lmsvcrt"]
    subprocess.run(command, check=True)
    for name, multiplier, addend in [("a", 3, 1), ("b", 7, 11)]:
        (mount / f"input-{name}.bin").write_bytes(bytes((i * multiplier + addend) & 255 for i in range(4093)))
    result = browser_run(mount, out) if args.backend == "browser" else sdl_run(mount, out, args.binary)
    result.update(compile=command, fixture_sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
                  source_sha256=hashlib.sha256(source.read_bytes()).hexdigest())
    (out / "report.json").write_text(json.dumps(result, indent=2) + "\n")
    print(f"{args.backend}: PASS ({len(result['observations'])} observations)")


if __name__ == "__main__":
    main()
