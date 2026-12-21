"""Exercise the Windows assistant toggle and measure memory on a local Servo page."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import threading


CACHE = "FastBrowser/models/gemma-4-e2b-litert-1.1.0"
REQUIRED_PHASES = (
    "baseline", "first_question", "streaming", "disabled",
    "stopped", "reenabled", "retry", "passed",
)
METRICS = ("ram_bytes", "vram_bytes")
HOUSEHOLD_OBJECTS = (
    "chair, table, sofa, lamp, rug, curtain, cushion, blanket, pillow, mattress, sheet, "
    "quilt, clock, mirror, shelf, cabinet, basket, hanger, broom, mop, bucket, brush, "
    "dustpan, sponge, towel, washcloth, soap dish, toothbrush, comb, hairdryer, kettle, "
    "toaster, saucepan, frying pan, colander, spatula, ladle, whisk, peeler, grater, "
    "cutting board, measuring cup, rolling pin, tea strainer, sieve, bowl, plate, mug, "
    "saucer, glass, jug, jar, bottle, fork, knife, spoon, napkin, coaster, placemat, "
    "tablecloth, thermos, lunchbox, apron, oven mitt, tray, cookie tin, ice cube tray, "
    "tongs, chopsticks, cheese slicer, corkscrew, can opener, bottle opener, salt shaker, "
    "pepper mill, bread bin, tea towel, garbage bin, clothes peg, laundry bag, iron, "
    "ironing board, sewing kit, scissors, tape measure, ruler, stapler, notebook, "
    "pencil, pen, envelope, calendar, paperclip, flashlight, battery, extension cord, "
    "doorstop, keyring, umbrella, doormat, shoehorn, picture frame, flowerpot, watering can, "
    "vase, candle, remote control, radio, alarm clock, bookend, step stool, toolbox, "
    "hammer, screwdriver, pliers, wrench, hook, storage box, coaster set, hot water bottle"
)


class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        html = (
            "<!doctype html><title>Lumo assistant test</title>"
            "<p>The capital of France is Paris.</p>"
            f"<p>Household inventory: {HOUSEHOLD_OBJECTS}.</p>"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(html)))
        self.end_headers()
        self.wfile.write(html)

    def log_message(self, *_):
        pass


def profile_env(profile, source_cache, backend):
    settings = profile / "FastBrowser"
    cache = profile / CACHE
    cache.mkdir(parents=True)
    (settings / "assistant-mode.txt").write_bytes(b"off\n")
    (settings / "assistant.json").write_text(json.dumps({"source": backend}), encoding="utf-8")
    files = ("gemma-4-E2B-it.litertlm", "litert-lm.dll")
    if backend == "gpu":
        files += ("dxil.dll", "dxcompiler.dll")
    for name in files:
        os.link(source_cache / name, cache / name)
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("LUMO_CHECK_", "GPU_BROWSER_"))
           and key not in {"LUMO_WEBVIEW2", "LUMO_SERVO_ONLY", "LUMO_NATIVE_TCP", "LUMO_DIAG_NO_JIT"}}
    return dict(env, LOCALAPPDATA=str(profile), APPDATA=str(profile),
                LUMO_CHECK_ASSISTANT_CYCLE="1", LUMO_NO_STARTUP_DIALOG="1")


def collect(log, returncode, backend, name):
    lines = log.read_text(encoding="utf-8", errors="replace").splitlines()
    phases = [json.loads(line.split(" ", 1)[1]) for line in lines if line.startswith("assistant_cycle ")]
    samples = [json.loads(line.split(" ", 1)[1]) for line in lines if line.startswith("assistant_memory ")]
    adapter = next((line.split("Selected adapter: ", 1)[1] for line in lines
                    if "Selected adapter: " in line and "Direct3D 12" in line), None)
    run = dict(name=name, backend=backend, valid=False, exit_code=returncode,
               phases=phases, samples=samples, adapter=adapter)
    if returncode != 0 or tuple(item["phase"] for item in phases) != REQUIRED_PHASES:
        return run | {"error": "Assistant lifecycle check did not pass"}
    if backend == "gpu" and adapter is None:
        return run | {"error": "No Direct3D 12 adapter was recorded"}
    stamp = {item["phase"]: item["time_ms"] for item in phases}
    windows = {
        "baseline": (stamp["first_question"] - 4000, stamp["first_question"]),
        "streaming": (stamp["streaming"], stamp["disabled"]),
        "disabled": (stamp["stopped"] + 5000, stamp["reenabled"]),
    }
    medians = {}
    counts = {}
    for label, (start, end) in windows.items():
        window = [sample for sample in samples if start <= sample["time_ms"] < end
                  and not sample["incomplete"] and all(sample[key] is not None for key in METRICS)]
        counts[label] = len(window)
        if len(window) < 3:
            return run | {"error": f"Too few complete samples in {label}", "sample_counts": counts}
        medians[label] = {key: statistics.median(sample[key] for sample in window) / 2**20
                          for key in METRICS}
    released = {key: medians["streaming"][key] - medians["disabled"][key] for key in METRICS}
    # Require large enough drops to distinguish releasing the model from ordinary page fluctuations.
    valid = released["ram_bytes"] >= 512 and (backend != "gpu" or released["vram_bytes"] >= 256)
    return run | dict(valid=valid, memory=medians, released=released,
                      stopped_ms=stamp["stopped"] - stamp["disabled"], sample_counts=counts)


def measure(exe, cache, output, url, backend, index):
    name = f"{backend}-{index}"
    with tempfile.TemporaryDirectory(dir=output, prefix=f"{name}-", ignore_cleanup_errors=True) as tmp:
        env = profile_env(Path(tmp), cache, backend)
        log = output / f"{name}.log"
        with log.open("wb") as stream:
            try:
                result = subprocess.run([exe, "--check-browser", url], env=env, stdout=stream,
                                        stderr=subprocess.STDOUT, timeout=220,
                                        creationflags=subprocess.CREATE_NO_WINDOW)
                code = result.returncode
            except subprocess.TimeoutExpired:
                code = -1
    return collect(log, code, backend, name)


def summary(runs, repetitions):
    rows = [
        "| Режим | Успешные прогоны | RAM до / ответ / после, МиБ | RAM освобождено, МиБ | VRAM до / ответ / после, МиБ | VRAM освобождено, МиБ | Остановка, мс |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for backend in ("cpu", "gpu"):
        group = [run for run in runs if run["backend"] == backend and run["valid"]]
        cells = [f"{len(group)}/{repetitions}"]
        if group:
            for metric in METRICS:
                cells.append(" / ".join(
                    f"{statistics.median(run['memory'][phase][metric] for run in group):.1f}"
                    for phase in ("baseline", "streaming", "disabled")))
                cells.append(f"{statistics.median(run['released'][metric] for run in group):+.1f}")
            cells.append(f"{statistics.median(run['stopped_ms'] for run in group):.0f}")
        else:
            cells.extend(["—"] * 5)
        rows.append("| " + " | ".join([backend.upper(), *cells]) + " |")
    return "\n".join(rows) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("exe", "cache", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--repeats", type=int, default=3)
    args = parser.parse_args()
    if args.repeats < 1:
        parser.error("--repeats must be at least one")
    exe = args.exe.resolve(strict=True)
    cache = args.cache.resolve(strict=True)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    runs = []
    with ThreadingHTTPServer(("127.0.0.1", 0), Page) as server:
        server_thread = threading.Thread(target=server.serve_forever, daemon=True)
        server_thread.start()
        url = f"http://127.0.0.1:{server.server_port}/"
        try:
            with (output / "runs.jsonl").open("w", encoding="utf-8") as results:
                for index in range(1, args.repeats + 1):
                    for backend in (("cpu", "gpu") if index % 2 else ("gpu", "cpu")):
                        print(f"START {backend} {index}/{args.repeats}", flush=True)
                        run = measure(exe, cache, output, url, backend, index)
                        runs.append(run)
                        results.write(json.dumps(run) + "\n")
                        results.flush()
                        print(f"DONE {run['name']} valid={run['valid']}", flush=True)
        finally:
            server.shutdown()
    (output / "summary.md").write_text(summary(runs, args.repeats), encoding="utf-8")
    if not all(run["valid"] for run in runs):
        raise SystemExit("Some assistant cycles failed. See runs.jsonl and the individual logs.")


if __name__ == "__main__":
    main()
