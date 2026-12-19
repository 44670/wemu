#!/usr/bin/env python3
"""Exercise the real ZIP player and persistent VFS using local Chromium/Playwright."""
import argparse
import json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import re
import threading
import zipfile

from playwright.sync_api import sync_playwright

REPO = Path(__file__).resolve().parents[1]


class QuietHandler(SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def run_archive(page, url, archive, label, out):
    page.goto(url + "/player/")
    page.locator("#zipFile").set_input_files(str(archive))
    page.wait_for_function("document.getElementById('errDispJson')?.textContent.includes('guestOutput')", timeout=60000)
    report = json.loads(page.locator("#errDispJson").inner_text())
    (out / (label + ".json")).write_text(json.dumps(report, indent=2) + "\n")
    page.screenshot(path=str(out / (label + ".png")), full_page=True)
    output = report.get("runtime", {}).get("guestOutput", "")
    summary = re.search(r"VFS_RESULT checks=(\d+) failures=(\d+)", output)
    assert report.get("stop", {}).get("exitCode") == 0 and summary and summary[2] == "0", report
    return {"label": label, "checks": int(summary[1]), "output": output}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--chromium", default="/usr/bin/chromium")
    args = parser.parse_args()
    out = args.out_dir.resolve()
    out.mkdir(parents=True, exist_ok=True)
    archives = []
    for label, method in [("stored", zipfile.ZIP_STORED), ("compressed", zipfile.ZIP_DEFLATED)]:
        archive = out / (label + ".zip")
        with zipfile.ZipFile(archive, "w", compression=method) as z:
            z.writestr("vfs-lifecycle.exe", args.exe.read_bytes())
            z.writestr("Data/Mixed.DAT", b"contents")
            z.writestr("Data/Caf\u00e9.bin", b"caf")
            z.writestr("Data/\u96ea.bin", b"snow")
            z.writestr("MountedEmpty.bin", b"")
            z.writestr("ZipEmpty/", b"")
        archives.append((label, archive))
    server = ThreadingHTTPServer(("127.0.0.1", 0), partial(QuietHandler, directory=str(REPO / "web")))
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    url = f"http://127.0.0.1:{server.server_port}"
    results = []
    try:
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(executable_path=args.chromium, headless=True,
                                                args=["--no-sandbox", "--disable-dev-shm-usage"])
            context = browser.new_context(service_workers="block")
            page = context.new_page()
            page.goto(url + "/player/")
            storage_checks = page.evaluate((REPO / "tests/vfs_storage_browser.js").read_text())
            results.append({"label": "storage-migration-abort", "checks": storage_checks})
            results.append(run_archive(page, url, archives[0][1], "legacy-save-mount", out))
            context.close()
            for label, archive in archives:
                context = browser.new_context(service_workers="block", viewport={"width": 1200, "height": 900})
                page = context.new_page()
                errors = []
                page.on("pageerror", lambda error: errors.append(str(error)))
                first = run_archive(page, url, archive, label + "-first", out)
                second = run_archive(page, url, archive, label + "-remount", out)
                assert "VFS remount.overlay.bytes" in second["output"] and "VFS life.create" not in second["output"]
                assert not errors, errors
                results.extend([first, second])
                context.close()
            # Force the existing fallback at the storage boundary, then run the
            # same PE against MemoryOverlayVfs. It is intentionally session scoped.
            context = browser.new_context(service_workers="block")
            context.add_init_script("Object.defineProperty(window, 'indexedDB', {value: undefined})")
            page = context.new_page()
            results.append(run_archive(page, url, archives[0][1], "memory-fallback", out))
            context.close()
            browser.close()
    finally:
        server.shutdown()
        server.server_close()
    (out / "report.json").write_text(json.dumps(results, indent=2) + "\n")
    print("Browser VFS: stored/compressed ZIP lifecycle, remount, and memory fallback passed")


if __name__ == "__main__":
    main()
