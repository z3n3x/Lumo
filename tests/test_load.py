"""Exercise a normal page followed by an HTTP 200 rate-limit page, offline.

Set LUMO_DEBUG_EXE to a Windows debug or diagnostic build before running this test.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import mmap
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import unittest


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path in ("/", "/observer"):
            html = b"""<!doctype html><body><a href="/">Home</a><button>OK</button>
                <script>const first=!document.cookie.includes("probe=yes");document.cookie = 'probe=yes; SameSite=Lax';
                if(first) setTimeout(() => location.href = '/limit', 5500)</script>"""
            if self.path == "/observer":
                html += b"""<script>
                    const target = document.querySelector("button");
                    const observer = new IntersectionObserver(entries => {
                        if (entries.some(entry => entry.target === target &&
                                                  entry.isIntersecting && entry.intersectionRatio > 0)) {
                            observer.disconnect();
                            fetch("/observer-visible");
                        }
                    });
                    observer.observe(target);
                    </script>"""
        elif self.path == "/observer-visible":
            self.server.observer_visible.set()
            html = b"OK"
        elif self.path == "/limit":
            self.server.cookie_ok = "probe=yes" in self.headers.get("Cookie", "")
            html = b"<!doctype html><body>You're requesting a lot!</body>"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(html)))
        self.end_headers()
        self.wfile.write(html)

    def log_message(self, *args):
        pass


@unittest.skipUnless(os.name == "nt" and os.getenv("LUMO_DEBUG_EXE"), "needs a Windows diagnostic build")
class LoadTest(unittest.TestCase):
    def check_engine(self, flag, native=False, tabs=False, history=False, observer=False,
                     switch=False, tab_memory=False):
        exe = Path(os.environ["LUMO_DEBUG_EXE"])
        with exe.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as binary:
            self.assertGreaterEqual(binary.find(flag.encode()), 0, "diagnostic flag is missing")
        server = self.enterContext(ThreadingHTTPServer(("127.0.0.1", 0), Handler))
        server.cookie_ok = False
        server.observer_visible = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
            env = dict(os.environ, LOCALAPPDATA=tmp, APPDATA=tmp, LUMO_NO_STARTUP_DIALOG="1")
            for key in ("LUMO_NATIVE_TCP", "LUMO_SERVO_ONLY", "LUMO_WEBVIEW2", "LUMO_CHECK_LONG",
                        "LUMO_CHECK_TABS", "LUMO_CHECK_HISTORY", "LUMO_CHECK_SWITCH_ENGINE",
                        "LUMO_CHECK_TAB_MEMORY", "GPU_BROWSER_UI"):
                env.pop(key, None)
            if history:
                env["LUMO_CHECK_HISTORY"]="1"
            if tabs:
                env["LUMO_CHECK_TABS"]="1"
            if native:
                env["LUMO_NATIVE_TCP"] = "1"
            if switch:
                env["LUMO_CHECK_SWITCH_ENGINE"] = "1"
            if tab_memory:
                env["LUMO_CHECK_TAB_MEMORY"] = "1"
            url = f"http://127.0.0.1:{server.server_port}/"
            initial = url + "observer" if observer else url
            result = subprocess.run([exe, flag, initial] + ([url + "limit"] if tabs else []), capture_output=True, env=env,
                                    timeout=50, creationflags=subprocess.CREATE_NO_WINDOW)
            self.assertEqual(result.returncode, 0, result.stderr[-500:])
            if flag == "--check-fallback":
                self.assertEqual(result.stderr.count(b"layout tab=0 shown=true match=true intact=true"),
                                 4, result.stderr)
            elif flag != "--check-load":
                browser = [json.loads(line.split(b" ", 1)[1]) for line in result.stderr.splitlines()
                           if line.startswith(b"browser ")]
                self.assertEqual([sample["t"] for sample in browser], [3, 8, 15, 23], result.stderr)
                expected = "webview2" if flag == "--check-compat" else "servo"
                engines = [expected] * 4 if not switch else ["servo"] + ["webview2"] * 3
                self.assertEqual([sample["engine"] for sample in browser], engines, result.stderr)
                self.assertFalse(any(sample["crashed"] for sample in browser), result.stderr)
                if expected == "servo":
                    self.assertTrue(any(sample["servoFrame"] for sample in browser), result.stderr)
                if tab_memory:
                    prefix = f"tab_ram engine={expected} bytes=".encode()
                    samples = [int(line.removeprefix(prefix)) for line in result.stderr.splitlines()
                               if line.startswith(prefix)]
                    self.assertTrue(any(value > 0 for value in samples), result.stderr)
            samples = [json.loads(line.split(b" ", 1)[1]) for line in result.stderr.splitlines()
                       if line.startswith(b"t=") and b" {" in line]
            self.assertTrue(samples)
            if tabs:
                frames = result.stderr.decode(errors="replace").split("main tabs=")[1:]
                self.assertEqual(len(frames),4)
                for frame, active in zip(frames, [0, 1, 1, 0]):
                    self.assertEqual(frame.count("shown=true"),1)
                    self.assertIn(f"layout tab={active} shown=true match=true intact=true",frame)
                self.assertIn("clip=Some",frames[2])
                self.assertNotIn("clip=Some",frames[3])
                self.assertTrue(frames[3].startswith("1 active=0"))
                return
            if history:
                self.assertIn(b"history t=8 back=true",result.stderr)
                self.assertIn(b"history t=15 back=false forward=true",result.stderr)
                self.assertEqual([s["challenge"] for s in samples],[False,True,False,True])
            self.assertEqual(samples[0]["buttons"], 1, result.stderr)
            self.assertFalse(samples[0]["challenge"])
            self.assertTrue(samples[-1]["challenge"])
            self.assertTrue(server.cookie_ok)
            if observer:
                self.assertTrue(server.observer_visible.is_set(), "missing visible IntersectionObserver callback")
            log = (Path(tmp) / "Lumo/logs/lumo.log").read_text()
            self.assertGreaterEqual(log.count("status=200"), 2)
            if flag == "--check-fallback":
                self.assertIn("servo_startup_failed", log)
                self.assertIn("window_ready main=true engine=webview2 fallback=true", log)
                self.assertNotIn("renderer_ready", log)
                self.assertNotIn(" content process_start ", log)
            for private in ("probe=yes", "127.0.0.1", "requesting a lot", "/limit"):
                self.assertNotIn(private, log)

    def test_servo(self):
        self.check_engine("--check-load")

    def test_native(self):
        self.check_engine("--check-load", native=True)

    def test_servo_intersection_observer(self):
        self.check_engine("--check-load", observer=True)

    def test_compat(self):
        self.check_engine("--check-compat", tab_memory=True)

    def test_servo_in_browser(self):
        self.check_engine("--check-browser", tab_memory=True)

    def test_open_servo_page_in_webview2(self):
        self.check_engine("--check-browser", switch=True)

    def test_webview2_when_servo_startup_fails(self):
        self.check_engine("--check-fallback")

    def test_switch_menu_and_close(self):
        self.check_engine("--check-compat", tabs=True)

    def test_tab_history(self):
        self.check_engine("--check-compat", history=True)
