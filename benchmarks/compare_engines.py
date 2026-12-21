"""Compare Lumo's Windows engines on offline fixtures and save the raw results."""

import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import platform
import re
import statistics
import struct
import subprocess
import tempfile
import threading
import time
from urllib.parse import parse_qs, urlsplit
import zlib


ENGINES = {"Servo": "--check-browser", "WebView2 (Chromium)": "--check-compat"}
PAGES = ("article", "feed")

MEASURE = """
const token = new URLSearchParams(location.search).get("run");
function report(phase, metrics) {
    fetch("/report?run=" + token + "&phase=" + phase, {
        method: "POST",
        headers: {"Content-Type": "application/json"},
        body: JSON.stringify(metrics)
    }).catch(() => {});
}
window.addEventListener("load", () => {
    const navigation = performance.getEntriesByType("navigation")[0];
    report("load", {
        loadMs: performance.now(),
        responseEndMs: navigation ? navigation.responseEnd : null,
        viewport: [innerWidth, innerHeight, devicePixelRatio],
        images: [...document.images].filter(image => image.naturalWidth > 0).length,
        visibility: document.visibilityState
    });
    setTimeout(() => {
        const frames = [];
        let first;
        let previous;
        let completed = false;
        const visibility = new Set([document.visibilityState]);
        const visibilityChange = () => visibility.add(document.visibilityState);
        document.addEventListener("visibilitychange", visibilityChange);
        const finish = (timedOut) => {
            if (completed) return;
            completed = true;
            clearTimeout(watchdog);
            document.removeEventListener("visibilitychange", visibilityChange);
            visibilityChange();
            report("scroll", {
                frames, distance: scrollY, timedOut, visibility: [...visibility],
                elapsedMs: first === undefined ? 0 : previous - first,
                paints: Object.fromEntries(performance.getEntriesByType("paint")
                    .map(p => [p.name, p.startTime]))
            });
        };
        const watchdog = setTimeout(() => finish(true), 12000);
        const step = (stamp) => {
            if (completed) return;
            if (first === undefined) first = stamp;
            if (previous !== undefined) frames.push(stamp - previous);
            previous = stamp;
            const elapsed = Math.min(stamp - first, 4500);
            window.scrollTo(0, Math.round(elapsed * 1.2));
            if (elapsed < 4500) requestAnimationFrame(step);
            else requestAnimationFrame(() => finish(false));
        };
        requestAnimationFrame(step);
    }, 1900);
}, {once: true});
"""

CSS = """
body { margin: 0; font: 16px/1.6 system-ui, sans-serif; background: #e8ede8; color: #17231d; }
header { padding: 18px 32px; color: white; background: #203d30; }
article { max-width: 720px; margin: auto; padding: 24px; background: #fff; }
section { margin-bottom: 20px; }
.feed { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 18px;
        padding: 24px; max-width: 1120px; margin: auto; }
.card { background: white; border-radius: 12px; overflow: hidden;
        box-shadow: 0 3px 14px #1830262a; }
.card img { width: 100%; aspect-ratio: 16 / 7; display: block; object-fit: cover; }
.card h2, .card p { margin: 10px 14px; }
"""

PARAGRAPH = (
    "This local fixture uses the same content for both engines. "
    "Each section contains ordinary text, headings and inline links so that "
    "the browser has to shape text, calculate layout and redraw the viewport during scrolling."
)


def fixture(name):
    head = f'<!doctype html><meta charset="utf-8"><title>{name}</title><style>{CSS}</style><script>{MEASURE}</script>'
    if name == "article":
        sections = "".join(
            f'<section><h2 id="s{i}">Section {i + 1}</h2><p>{PARAGRAPH}</p>'
            f'<p>{PARAGRAPH} <a href="#s{i}">Section link</a></p></section>'
            for i in range(90)
        )
        return (head + f"<header>Article fixture</header><article>{sections}</article>").encode()
    cards = "".join(
        f'<section class="card"><img width="320" height="140" src="/image/{i % 24}.png">'
        f"<h2>Card {i + 1}</h2><p>{PARAGRAPH}</p></section>"
        for i in range(132)
    )
    return (head + f'<header>Image feed fixture</header><main class="feed">{cards}</main>').encode()


def png(index):
    width, height = 320, 140
    rows = bytearray()
    for y in range(height):
        rows.append(0)
        for x in range(width):
            rows.extend(((x + 29 * index) % 256, (y * 2 + 11 * index) % 256, (x ^ y ^ index) % 256))

    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))

    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


class FixtureServer(ThreadingHTTPServer):
    request_queue_size = 128

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.payloads = {f"/{name}": ("text/html; charset=utf-8", fixture(name)) for name in PAGES}
        self.payloads.update({f"/image/{i}.png": ("image/png", png(i)) for i in range(24)})
        self.reports = {}
        self.lock = threading.Lock()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        endpoint = urlsplit(self.path).path
        if endpoint not in self.server.payloads:
            self.send_error(404)
            return
        content_type, payload = self.server.payloads[endpoint]
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Cache-Control", "public, max-age=3600")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        endpoint = urlsplit(self.path)
        params = parse_qs(endpoint.query)
        run = params.get("run", [""])[0]
        phase = params.get("phase", [""])[0]
        length = self.headers.get("Content-Length", "")
        if (endpoint.path != "/report" or phase not in {"load", "scroll"} or
                not length.isdecimal() or not 0 < int(length) <= 128 * 1024):
            self.send_error(400)
            return
        try:
            payload = json.loads(self.rfile.read(int(length)))
        except ValueError:
            self.send_error(400)
            return
        with self.server.lock:
            if run in self.server.reports:
                self.server.reports[run][phase] = payload
        self.send_response(204)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, *_):
        pass


def one_run(server, executable, output, engine, page, repetition):
    name = f"{page}-{engine.split()[0].lower()}-{repetition}"
    with server.lock:
        server.reports[name] = {}
    with tempfile.TemporaryDirectory(prefix="lumo-benchmark-", ignore_cleanup_errors=True) as tmp:
        profile = Path(tmp)
        (profile / "FastBrowser").mkdir()
        (profile / "FastBrowser/assistant-mode.txt").write_text("off\n")
        env = dict(os.environ, LOCALAPPDATA=tmp, APPDATA=tmp, LUMO_NO_STARTUP_DIALOG="1")
        for key in list(env):
            if key.startswith(("LUMO_CHECK_", "GPU_BROWSER_")) or key in {
                "LUMO_WEBVIEW2", "LUMO_SERVO_ONLY", "LUMO_NATIVE_TCP", "LUMO_DIAG_NO_JIT"
            }:
                env.pop(key)
        url = f"http://127.0.0.1:{server.server_port}/{page}?run={name}"
        begin = time.monotonic()
        with (output / f"{name}.stderr.log").open("wb") as error_log:
            with subprocess.Popen(
                [executable, ENGINES[engine], url], env=env, stdout=subprocess.DEVNULL,
                stderr=error_log, creationflags=subprocess.CREATE_NO_WINDOW,
            ) as process:
                try:
                    exit_code = process.wait(timeout=55)
                    timeout = False
                except subprocess.TimeoutExpired:
                    process.kill()
                    exit_code = process.wait(timeout=10)
                    timeout = True
        log_path = profile / "Lumo/logs/lumo.log"
        log = log_path.read_text(encoding="utf-8", errors="replace") if log_path.exists() else ""
        (output / f"{name}.lumo.log").write_text(log, encoding="utf-8")
    stderr = (output / f"{name}.stderr.log").read_text(encoding="utf-8", errors="replace")
    samples = [json.loads(line.removeprefix("browser ")) for line in stderr.splitlines()
               if line.startswith("browser ")]
    with server.lock:
        reports = server.reports.pop(name)
    startup = re.search(r"\bwindow_ready\b.*\bstartup_ms=(\d+)", log)
    software_engine = "servo" if engine == "Servo" else "webview2"
    ok = (not timeout and exit_code == 0 and startup is not None and len(samples) == 4 and
          all(sample["engine"] == software_engine and not sample["crashed"] for sample in samples) and
          (engine != "Servo" or any(sample["servoFrame"] for sample in samples)) and
          (engine == "Servo" or "layout tab=0 shown=true match=true intact=true" in stderr) and
          "load" in reports and (page != "feed" or reports["load"]["images"] == 132))
    return dict(name=name, engine=engine, page=page, repetition=repetition, exit_code=exit_code,
                timeout=timeout, valid=ok, startup_ms=int(startup[1]) if startup else None,
                samples=samples, reports=reports, duration_s=round(time.monotonic() - begin, 2))


def metric(samples, key):
    values = [sample[key] for sample in samples if sample[key] is not None and not sample["incomplete"]]
    return max(values) / 2**20 if values else None


def scroll_metrics(run):
    scroll = run["reports"].get("scroll", {})
    frames = sorted(value for value in scroll.get("frames", []) if value > 0)
    if (scroll.get("timedOut") or scroll.get("distance", 0) < 5300
            or scroll.get("elapsedMs", 0) < 4450 or len(frames) < 2
            or len(scroll.get("visibility", [])) != 1):
        return None
    return (
        frames[math.ceil(0.95 * len(frames)) - 1],
        100 * sum(frame > 33.4 for frame in frames) / len(frames),
        ",".join(sorted(scroll["visibility"])),
    )


def median(values, places=1):
    values = [value for value in values if value is not None]
    return f"{statistics.median(values):.{places}f}" if values else "—"


def write_summary(output, runs, machine):
    lines = [
        "# Servo и WebView2 на одном Windows-хосте",
        "",
        f"Сборка {machine['build']}, коммит {machine['commit']}. SHA-256 {machine['sha256']}.",
        "",
        f"{machine['host_description']}. Ассистент отключён. Каждый запуск получает чистый профиль.",
        "Порядок движков чередуется, системный файловый кэш остаётся прогретым после первых запусков.",
        "",
        "Запуск измеряется до создания окна Lumo. Загрузка измеряется от начала навигации "
        "до события load. Плавность — интервалы JavaScript requestAnimationFrame "
        "во время одинаковой прокрутки на 5400 CSS-пикселей за 4,5 с. "
        "Это частота кадров на стороне страницы, без измерения фактического показа кадров монитором.",
        "",
        "RAM — рабочий набор дерева процессов. VRAM — выделенная GPU-память процессов "
        "по счётчикам Windows. Для каждого запуска берётся максимум из доступных полных проб "
        "на 3, 8, 15 и 23 секундах, затем медиана.",
        "",
        "| Страница | Движок | Успешные | Запуск, мс | Загрузка, мс | p95 кадра, мс "
        "| Кадры >33,4 мс, % | Прокрутка, валидные | Visibility | RAM, МиБ | VRAM, МиБ |",
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |",
    ]
    for page in PAGES:
        groups = {engine: [run for run in runs if run["page"] == page and run["engine"] == engine]
                  for engine in ENGINES}
        valid_scroll = {engine: [result for run in group if run["valid"]
                                 if (result := scroll_metrics(run)) is not None]
                        for engine, group in groups.items()}
        visibility = {item[2] for group in valid_scroll.values() for item in group}
        viewports = {tuple(run["reports"]["load"]["viewport"])
                     for group in groups.values() for run in group if run["valid"]}
        comparable_scroll = len(visibility) == len(viewports) == 1 and all(valid_scroll.values())
        for engine, group in groups.items():
            good = [run for run in group if run["valid"]]
            scroll = valid_scroll[engine]
            cells = [
                page, engine, f"{len(good)}/{len(group)}",
                median(run["startup_ms"] for run in good),
                median(run["reports"]["load"]["loadMs"] for run in good),
                median(item[0] for item in scroll) if comparable_scroll else "—",
                median(item[1] for item in scroll) if comparable_scroll else "—",
                str(len(scroll)), ", ".join(sorted({item[2] for item in scroll})) or "—",
                median(metric(run["samples"], "workingSetBytes") for run in good),
                median(metric(run["samples"], "dedicatedGpuBytes") for run in good),
            ]
            lines.append("| " + " | ".join(cells) + " |")
    lines.extend(["", "При разной видимости, разных размерах области просмотра "
                        "или отсутствии валидного сценария у одного "
                        "из движков сравнение прокрутки пропускается. Исходные данные находятся "
                        "в runs.jsonl и журналах отдельных запусков."])
    (output / "summary.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--build", required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--host-description", default=platform.platform())
    parser.add_argument("--repeats", type=int, default=5)
    args = parser.parse_args()
    if os.name != "nt" or args.repeats < 1:
        parser.error("this benchmark requires Windows and at least one repetition")
    executable = args.exe.resolve(strict=True)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    with executable.open("rb") as binary:
        digest = hashlib.file_digest(binary, "sha256").hexdigest()
    machine = dict(build=args.build, commit=args.commit, sha256=digest, repeats=args.repeats,
                   host_description=args.host_description)
    (output / "machine.json").write_text(json.dumps(machine, indent=2, ensure_ascii=False), encoding="utf-8")
    runs = []
    with FixtureServer() as server, (output / "runs.jsonl").open("w", encoding="utf-8") as raw:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for repetition in range(1, args.repeats + 1):
                pages = PAGES if repetition % 2 else tuple(reversed(PAGES))
                for page in pages:
                    engines = tuple(ENGINES)
                    if (repetition + PAGES.index(page)) % 2 == 0:
                        engines = tuple(reversed(engines))
                    for engine in engines:
                        print(f"START {page} / {engine} ({repetition}/{args.repeats})", flush=True)
                        run = one_run(server, executable, output, engine, page, repetition)
                        runs.append(run)
                        raw.write(json.dumps(run, ensure_ascii=False) + "\n")
                        raw.flush()
                        write_summary(output, runs, machine)
                        print(f"DONE {run['name']} valid={run['valid']} "
                              f"scroll={scroll_metrics(run) is not None}", flush=True)
                        time.sleep(2)
        finally:
            server.shutdown()
    if not all(run["valid"] for run in runs):
        raise SystemExit("Some runs were invalid. See the run logs and summary.")


if __name__ == "__main__":
    main()
