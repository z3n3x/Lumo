"""Compare Servo and WebView2 on a public page from fresh Windows profiles."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile
from urllib.parse import urlparse

from compare_engines import ENGINES


def run(exe, url, output, engine, flag, index):
    name = f"{flag.removeprefix('--check-')}-{index}"
    with tempfile.TemporaryDirectory(prefix="lumo-site-quality-", ignore_cleanup_errors=True) as temp:
        profile = Path(temp)
        settings = profile / "FastBrowser"
        settings.mkdir()
        (settings / "assistant-mode.txt").write_bytes(b"off\n")
        env = {key: value for key, value in os.environ.items()
               if not key.startswith(("LUMO_CHECK_", "GPU_BROWSER_"))
               and key not in {"LUMO_SERVO_ONLY", "LUMO_WEBVIEW2", "LUMO_NATIVE_TCP", "LUMO_DIAG_NO_JIT"}}
        env.update(LOCALAPPDATA=temp, APPDATA=temp, LUMO_NO_STARTUP_DIALOG="1", LUMO_CHECK_SITE_QUALITY="1")
        log = output / f"{name}.stderr.log"
        with log.open("wb") as stream:
            try:
                result = subprocess.run([exe, flag, url], env=env, stdout=stream, stderr=subprocess.STDOUT,
                                        timeout=55, creationflags=subprocess.CREATE_NO_WINDOW)
                code = result.returncode
            except subprocess.TimeoutExpired:
                code = None
        diagnostics = profile / "Lumo/logs/lumo.log"
        log_text = diagnostics.read_text(encoding="utf-8", errors="replace") if diagnostics.exists() else ""
    lines = log.read_text(encoding="utf-8", errors="replace").splitlines()
    browser = [json.loads(line.split(" ", 1)[1]) for line in lines if line.startswith("browser ")]
    probes = [json.loads(line.split(" ", 1)[1]) for line in lines if line.startswith("site_quality ")]
    errors = Counter(re.findall(r"navigation_resource_error .*?type=(\S+) category=(\S+)", log_text))
    expected = "servo" if engine == "Servo" else "webview2"
    healthy = (code == 0 and [sample["t"] for sample in browser] == [3, 8, 15, 23]
               and all(sample["engine"] == expected and not sample["crashed"] for sample in browser)
               and [probe["phase"] for probe in probes] == [3, 8, 15, 23]
               and probes[-1]["ready"] in {"interactive", "complete"})
    return dict(name=name, engine=engine, exit=code, healthy=healthy, browser=browser, probes=probes,
                errors={f"{kind}/{category}": count for (kind, category), count in errors.items()})


def summary(runs, repetitions):
    rows = [
        "| Engine | Stable runs | Load complete by 23 s | All images loaded / failed / pending | Visible images loaded / failed | Visible SVG with geometry / total | Visible controls with CSS images | Sign-in control / search field / scrolled |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for engine in ENGINES:
        group = [run for run in runs if run["engine"] == engine and run["healthy"]]
        above_fold = [run["probes"][1] for run in group]
        final = [run["probes"][-1] for run in group]

        def metric(values):
            return f"{statistics.median(values):g}" if values else "—"

        def pair(samples, label, keys):
            return " / ".join(metric([sample[label][key] for sample in samples]) for key in keys)

        checks = (
            sum(sample["signIn"] for sample in above_fold),
            sum(sample["searchInputWorks"] for sample in above_fold),
            sum(sample["y"] > 0 for sample in final),
        )
        rows.append("| " + " | ".join([
            engine, f"{len(group)}/{repetitions}",
            f"{sum(sample['ready'] == 'complete' for sample in final)}/{len(group)}" if group else "—",
            pair(final, "images", ("loaded", "failed", "pending")),
            pair(above_fold, "visibleImages", ("loaded", "failed")),
            " / ".join(metric([sample[key] for sample in above_fold])
                       for key in ("svgWithGeometry", "visibleSvg")),
            metric([sample["cssImageControls"] for sample in above_fold]),
            " / ".join(f"{count}/{len(group)}" for count in checks) if group else "—",
        ]) + " |")
    rows += [
        "",
        "Image counts describe <img> elements. Above-fold counts use the 8-second probe "
        "before scrolling, and all-image counts use the 23-second probe after two scrolls. "
        "SVG geometry measures the getBBox API. A missing API also yields zero. CSS image references measure page structure. "
        "The live site can serve different content per run. "
        "The benchmark locates a public sign-in control, types and removes test text in the search field, "
        "and checks that the page scrolled. The benchmark does not submit credentials or a search.",
    ]
    return "\n".join(rows) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--url", required=True)
    parser.add_argument("--repeats", type=int, default=3)
    args = parser.parse_args()
    url = urlparse(args.url)
    if args.repeats < 1 or url.scheme not in {"http", "https"} or not url.hostname or url.username:
        parser.error("Use a public HTTP(S) URL and at least one repeat")
    exe = args.exe.resolve(strict=True)
    args.output.mkdir(parents=True, exist_ok=False)
    runs = []
    with (args.output / "runs.jsonl").open("w", encoding="utf-8") as results:
        for index in range(1, args.repeats + 1):
            engines = list(ENGINES.items())
            for engine, flag in engines if index % 2 else reversed(engines):
                print(f"START {engine} {index}/{args.repeats}", flush=True)
                result = run(exe, args.url, args.output, engine, flag, index)
                runs.append(result)
                results.write(json.dumps(result) + "\n")
                results.flush()
                (args.output / "summary.md").write_text(summary(runs, args.repeats), encoding="utf-8")
                print(f"DONE {result['name']} healthy={result['healthy']}", flush=True)
    if not all(run["healthy"] for run in runs):
        raise SystemExit("Some site-quality runs failed. See runs.jsonl.")


if __name__ == "__main__":
    main()
