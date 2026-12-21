"""Probe login, media decoding and WebGL in both Windows engines on loopback."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import threading

from compare_engines import ENGINES


LOGIN = b"""<!doctype html><meta charset=utf-8><title>Login fixture</title>
<form action="/login" method="post">
<input name="user" value="fixture"><input name="pass" type="password" value="fixture">
<button>Sign in</button></form>
<script>document.forms[0].requestSubmit();</script>"""

PROBE = br"""<!doctype html><meta charset=utf-8><title>Compatibility fixture</title>
<h1>Signed-in fixture</h1><pre id="result">Probing</pre>
<script>
async function media(tag, path, type) {
    const el = document.createElement(tag);
    el.muted = true;
    el.preload = "auto";
    el.src = path;
    document.body.append(el);
    const verdict = { advertised: el.canPlayType(type), played: false, error: null };
    try {
        await new Promise((resolve, reject) => {
            const timeout = setTimeout(() => reject("timeout"), 4000);
            const finish = (callback, value) => {
                clearTimeout(timeout);
                callback(value);
            };
            el.addEventListener("error", () => finish(reject, "media-error-" + el.error?.code));
            el.addEventListener("timeupdate", () => {
                if (el.currentTime >= 0.1) finish(resolve);
            });
            el.play().catch(error => finish(reject, error.name));
        });
        verdict.played = tag === "audio" || el.videoWidth > 0;
    } catch (error) {
        verdict.error = String(error);
    } finally {
        el.pause();
        el.remove();
    }
    return verdict;
}

function graphics(version) {
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 16;
    document.body.append(canvas);
    const gl = canvas.getContext(version, { preserveDrawingBuffer: true });
    if (!gl) return { context: false, pixel: null, passed: false };
    gl.clearColor(1, 0, 0, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    const pixel = new Uint8Array(4);
    gl.readPixels(8, 8, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
    return { context: true, pixel: [...pixel],
             passed: gl.getError() === gl.NO_ERROR && pixel.join(",") === "255,0,0,255" };
}

async function decodeWav() {
    let timeout;
    try {
        const context = new OfflineAudioContext(1, 44100, 44100);
        const response = await fetch("/tone.wav");
        const data = await response.arrayBuffer();
        const buffer = await Promise.race([
            context.decodeAudioData(data),
            new Promise((_, reject) => {
                timeout = setTimeout(() => reject(new Error("decode timed out")), 3000);
            })
        ]);
        return { decoded: buffer.length > 0, sampleRate: buffer.sampleRate };
    } catch (error) {
        return { decoded: false, error: String(error) };
    } finally {
        clearTimeout(timeout);
    }
}

(async () => {
    const result = {
        webgl: graphics("webgl"),
        webgl2: graphics("webgl2"),
        wav: await decodeWav(),
        vp8: await media("video", "/clip.webm", 'video/webm; codecs="vp8"'),
        h264: await media("video", "/clip.mp4", 'video/mp4; codecs="avc1.42E01E"')
    };
    document.getElementById("result").textContent = JSON.stringify(result);
    await fetch("/result", { method: "POST", body: JSON.stringify(result) });
    await fetch("/logout", { method: "POST" });
    await fetch("/protected");
})().catch(error => { document.getElementById("result").textContent = String(error); });
</script>"""


class Fixture(ThreadingHTTPServer):
    def __init__(self, media, webgl):
        super().__init__(("127.0.0.1", 0), Handler)
        self.media = media
        self.probe = PROBE if webgl else PROBE.replace(
            b'webgl: graphics("webgl"),', b"webgl: null,"
        ).replace(b'webgl2: graphics("webgl2"),', b"webgl2: null,")
        self.result = None
        self.login = False
        self.redirect_cookie = False
        self.reload_cookie = False
        self.logout = False
        self.denied_after_logout = False


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def send(self, status, data=b"", kind="text/html; charset=utf-8", headers=()):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        for key, value in headers:
            self.send_header(key, value)
        self.end_headers()
        if data:
            self.wfile.write(data)

    def has_session(self):
        return "session=fixture" in self.headers.get("Cookie", "").split("; ")

    def do_GET(self):
        app = self.server
        if self.path == "/":
            self.send(200, LOGIN)
        elif self.path == "/protected" and self.has_session():
            app.redirect_cookie = True
            self.send(200, b'<meta http-equiv="refresh" content="0;url=/protected?reload=1">')
        elif self.path == "/protected?reload=1" and self.has_session():
            app.reload_cookie = True
            self.send(200, app.probe)
        elif self.path.startswith("/protected"):
            app.denied_after_logout = app.logout
            self.send(401)
        elif self.path in app.media:
            kind, data = app.media[self.path]
            request = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
            if request and int(request[1]) < len(data):
                start = int(request[1])
                stop = min(int(request[2]) if request[2] else len(data) - 1, len(data) - 1)
                self.send(206, data[start:stop + 1], kind,
                          (("Content-Range", f"bytes {start}-{stop}/{len(data)}"),))
            else:
                self.send(200, data, kind, (("Accept-Ranges", "bytes"),))
        else:
            self.send(404)

    def do_POST(self):
        app = self.server
        length = self.headers.get("Content-Length", "0")
        if not length.isdecimal() or int(length) > 8192:
            self.send(400)
            return
        body = self.rfile.read(int(length))
        if self.path == "/login" and body == b"user=fixture&pass=fixture":
            app.login = True
            self.send(303, headers=(("Location", "/protected"),
                                    ("Set-Cookie", "session=fixture; Path=/; HttpOnly; SameSite=Lax")))
        elif self.path == "/result" and self.has_session():
            app.result = json.loads(body)
            self.send(200)
        elif self.path == "/logout" and self.has_session():
            app.logout = True
            self.send(200, headers=(("Set-Cookie", "session=; Path=/; Max-Age=0; HttpOnly"),))
        else:
            self.send(403)

    def log_message(self, *_):
        pass


def clips(directory):
    definitions = {
        "tone.wav": ("audio/wav", ["-i", "sine=frequency=440:sample_rate=44100", "-c:a", "pcm_s16le"]),
        "clip.webm": ("video/webm", ["-i", "color=c=red:s=64x64:r=10", "-c:v", "libvpx"]),
        "clip.mp4": ("video/mp4", ["-i", "color=c=red:s=64x64:r=10", "-c:v", "libx264",
                                   "-profile:v", "baseline", "-pix_fmt", "yuv420p", "-movflags", "+faststart"]),
    }
    payloads = {}
    for name, (kind, flags) in definitions.items():
        path = directory / name
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", *flags,
                        "-t", "1.5", str(path)], check=True)
        payloads[f"/{name}"] = kind, path.read_bytes()
    return payloads


def check(exe, output, engine, flag, payloads, webgl):
    with Fixture(payloads, webgl) as server, tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            env = dict(os.environ, LOCALAPPDATA=tmp, APPDATA=tmp, LUMO_NO_STARTUP_DIALOG="1")
            for key in list(env):
                if key.startswith(("LUMO_CHECK_", "GPU_BROWSER_")) or key in {
                    "LUMO_SERVO_ONLY", "LUMO_WEBVIEW2", "LUMO_NATIVE_TCP", "LUMO_DIAG_NO_JIT"
                }:
                    env.pop(key)
            mode = Path(tmp, "FastBrowser/assistant-mode.txt")
            mode.parent.mkdir()
            mode.write_text("off\n")
            result = subprocess.run([exe, flag, f"http://127.0.0.1:{server.server_port}/"],
                                    env=env, capture_output=True, timeout=50,
                                    creationflags=subprocess.CREATE_NO_WINDOW)
            key = engine.split()[0].lower()
            (output / f"{key}.stderr.log").write_bytes(result.stderr)
            expected = "servo" if flag == "--check-browser" else "webview2"
            samples = [json.loads(line[8:]) for line in result.stderr.splitlines() if line.startswith(b"browser ")]
            return {
                "engine": engine,
                "exit": result.returncode,
                "engine_confirmed": len(samples) == 4 and all(s["engine"] == expected for s in samples),
                "tab_crashed": any(s["crashed"] for s in samples),
                "login": server.login,
                "redirect_cookie": server.redirect_cookie,
                "reload_cookie": server.reload_cookie,
                "logout": server.logout and server.denied_after_logout,
                "page": server.result,
            }
        finally:
            server.shutdown()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--no-webgl", action="store_true")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    results = []
    with tempfile.TemporaryDirectory() as work:
        payloads = clips(Path(work))
        for engine, flag in ENGINES.items():
            print(f"START {engine}", flush=True)
            results.append(check(args.exe.resolve(strict=True), args.output, engine, flag, payloads,
                                 webgl=not args.no_webgl))
            (args.output / "compatibility.json").write_text(json.dumps(results, indent=2), encoding="utf-8")
            print(json.dumps(results[-1]), flush=True)
