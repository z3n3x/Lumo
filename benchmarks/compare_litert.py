"""Compare LiteRT-LM on CPU and GPU while the same Servo tab scrolls."""

import argparse
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import threading
from urllib.parse import urlsplit

from compare_engines import FixtureServer, Handler, MEASURE


TRACE = """
window.addEventListener("load", () => {
    let rows = [];
    let first;
    let previous;
    const report = (route, data) => fetch(route, {
        method: "POST", headers: {"Content-Type": "application/json"},
        body: JSON.stringify(data)
    }).catch(() => {});
    report("/ready", {
        viewport: [innerWidth, innerHeight, devicePixelRatio],
        images: [...document.images].filter(image => image.naturalWidth > 0).length,
        visibility: document.visibilityState
    });
    const step = (stamp) => {
        if (first === undefined) first = stamp;
        if (previous !== undefined) rows.push([Date.now(), stamp - previous, document.visibilityState]);
        previous = stamp;
        const distance = (stamp - first) * 1.2 % 10800;
        window.scrollTo(0, Math.round(Math.min(distance, 10800 - distance)));
        requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
    setInterval(() => {
        if (rows.length === 0) return;
        const batch = rows;
        rows = [];
        report("/frames", batch);
    }, 500);
}, {once: true});
"""


class BenchHandler(Handler):
    def do_POST(self):
        route = urlsplit(self.path).path
        length = self.headers.get("Content-Length", "")
        if route not in {"/ready", "/frames"} or not length.isdecimal() or not 0 < int(length) <= 128 * 1024:
            self.send_error(400)
            return
        try:
            payload = json.loads(self.rfile.read(int(length)))
        except ValueError:
            self.send_error(400)
            return
        with self.server.lock:
            if route == "/ready":
                self.server.ready = payload
            else:
                self.server.frames.extend(payload)
        self.send_response(204)
        self.send_header("Content-Length", "0")
        self.end_headers()


def percentile95(values):
    values = sorted(values)
    return values[math.ceil(0.95 * len(values)) - 1] if values else None


def scroll_window(frames, begin, end):
    selected = [row for row in frames if begin <= row[0] - row[1] and row[0] <= end and row[1] > 0]
    if len(selected) < 10 or any(row[2] != "visible" for row in selected):
        return None
    return {
        "p95_ms": percentile95([row[1] for row in selected]),
        "late_percent": 100 * sum(row[1] > 33.4 for row in selected) / len(selected),
        "frames": len(selected),
    }


def check(exe, dll, model, output, backend, index):
    name = f"{backend}-{index}"
    with FixtureServer() as server, tempfile.TemporaryDirectory(
        prefix="lumo-litert-", ignore_cleanup_errors=True
    ) as profile:
        server.RequestHandlerClass = BenchHandler
        server.ready, server.frames = None, []
        kind, payload = server.payloads["/feed"]
        server.payloads["/feed"] = kind, payload.replace(MEASURE.encode(), TRACE.encode())
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            mode = Path(profile, "FastBrowser/assistant-mode.txt")
            mode.parent.mkdir()
            mode.write_text("off\n")
            env = dict(os.environ, LOCALAPPDATA=profile, APPDATA=profile, LUMO_NO_STARTUP_DIALOG="1")
            for key in list(env):
                if key.startswith(("LUMO_CHECK_", "GPU_BROWSER_")) or key in {
                    "LUMO_WEBVIEW2", "LUMO_SERVO_ONLY", "LUMO_NATIVE_TCP", "LUMO_DIAG_NO_JIT"
                }:
                    env.pop(key)
            env.update(LUMO_CHECK_LITERT_BACKEND=backend, LUMO_CHECK_LITERT_DLL=str(dll),
                       LUMO_CHECK_LITERT_MODEL=str(model))
            log_path = output / f"{name}.stderr.log"
            with log_path.open("wb") as error_log:
                with subprocess.Popen(
                    [exe, "--check-browser", f"http://127.0.0.1:{server.server_port}/feed"],
                    env=env, stdout=subprocess.DEVNULL, stderr=error_log,
                    creationflags=subprocess.CREATE_NO_WINDOW,
                ) as process:
                    try:
                        exit_code = process.wait(timeout=240)
                        timeout = False
                    except subprocess.TimeoutExpired:
                        process.kill()
                        exit_code = process.wait(timeout=10)
                        timeout = True
            with server.lock:
                ready, frames = server.ready, server.frames.copy()
        finally:
            server.shutdown()

    log = log_path.read_text(encoding="utf-8", errors="replace")
    events = {event["phase"]: event for line in log.splitlines() if line.startswith("litert ")
              for event in [json.loads(line.removeprefix("litert "))]}
    samples = [json.loads(line.removeprefix("litert_resource ")) for line in log.splitlines()
               if line.startswith("litert_resource ")]
    load = events.get("load_start")
    reply = events.get("generation_end")
    start = events.get("generation_start")
    idle = scroll_window(frames, load["time_ms"] - 3000, load["time_ms"]) if load else None
    active = scroll_window(frames, start["time_ms"], reply["time_ms"]) if start and reply else None
    loaded_and_running = [
        sample for sample in samples if load and reply and not sample["incomplete"]
        and load["time_ms"] <= sample["time_ms"] <= reply["time_ms"]
    ]
    peak = {}
    for metric in ("ram_bytes", "vram_bytes"):
        values = [sample[metric] for sample in loaded_and_running if sample[metric] is not None]
        peak[metric] = max(values) / 2**20 if values else None
    valid = (exit_code == 0 and not timeout and ready is not None and ready["images"] == 132
             and bool(samples) and all(sample["servo"] and not sample["crashed"] for sample in samples)
             and reply is not None and reply["backend"] == backend and reply["tokens"] > 0
             and active is not None and idle is not None and all(value is not None for value in peak.values()))
    return dict(name=name, backend=backend, exit_code=exit_code, timeout=timeout, valid=valid, ready=ready,
                events=events, samples=samples, frames=frames, idle=idle, active=active, peak=peak)


def summary(path, runs, repetitions):
    lines = [
        "# Gemma 4 E2B на CPU и RTX 3050 в Lumo",
        "",
        "Медианы валидных замеров. На каждую попытку запускается новый процесс Lumo с чистым профилем.",
        "Инференс идёт в рабочем потоке внутри Lumo, пока вкладка Servo прокручивает одинаковую ленту.",
        "RAM и VRAM — медианы пиков рабочего набора и выделенной GPU-памяти дерева процессов Lumo.",
        "p95 прокрутки — интервал requestAnimationFrame на странице в простое и во время генерации.",
        "",
        "| Режим | Валидные | Загрузка модели, мс | Первый токен, с | Ответ, мс | Токенов | Токенов/с | RAM, МиБ | VRAM, МиБ | p95 простой, мс | p95 ответ, мс |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for backend in ("cpu", "gpu"):
        group = [run for run in runs if run["backend"] == backend and run["valid"]]
        values = [
            [run["events"]["loaded"]["load_ms"] for run in group],
            *( [run["events"]["generation_end"][key] for run in group]
               for key in ("ttft_s", "response_ms", "tokens", "decode_tokens_per_sec") ),
            *( [run["peak"][key] for run in group] for key in ("ram_bytes", "vram_bytes") ),
            *( [run[key]["p95_ms"] for run in group] for key in ("idle", "active") ),
        ]
        cells = [f"{statistics.median(column):.2f}" if column else "—" for column in values]
        lines.append("| " + " | ".join([backend.upper(), f"{len(group)}/{repetitions}", *cells]) + " |")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("exe", "dll", "model", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--repeats", type=int, default=3)
    args = parser.parse_args()
    exe, dll, model = (path.resolve(strict=True) for path in (args.exe, args.dll, args.model))
    args.output.mkdir(parents=True, exist_ok=False)
    runs = []
    with (args.output / "runs.jsonl").open("w", encoding="utf-8") as results:
        for index in range(1, args.repeats + 1):
            for backend in (("cpu", "gpu") if index % 2 else ("gpu", "cpu")):
                print(f"START {backend} {index}/{args.repeats}", flush=True)
                run = check(exe, dll, model, args.output, backend, index)
                runs.append(run)
                results.write(json.dumps(run, ensure_ascii=False) + "\n")
                results.flush()
                summary(args.output / "summary.md", runs, args.repeats)
                print(f"DONE {run['name']} valid={run['valid']} exit={run['exit_code']}", flush=True)
    if not all(run["valid"] for run in runs):
        raise SystemExit("Some runs were invalid; see the individual logs")


if __name__ == "__main__":
    main()
