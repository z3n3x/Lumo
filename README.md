<p align="center">
  <img src="assets/lumo.svg" width="96" alt="Lumo logo">
</p>
<h1 align="center">Lumo</h1>
<p align="center">Browse the web. Ask locally.</p>

Lumo is an experimental desktop browser built with GPUI, WebView2 and Servo. Search from the address bar with DuckDuckGo, or open the assistant to ask Gemma 4 E2B about a page or selected text.

**Preview:** Windows x64 is the release target. The standard renderer needs Windows graphics support for Direct3D 11 and WGL interop. Lumo does not yet provide a full browser sandbox. Use it only with sites you trust.

### Browser controls

Open **•••** beside the assistant to switch between Русский, English and Español. Lumo remembers the language across restarts. **Clear logs** shows the combined size of `lumo.log` and `lumo.previous.log` and clears both. On Windows they are in `%LOCALAPPDATA%\Lumo\logs`. New activity can start filling the log immediately.

Select text on a page and right-click inside the selection to copy it, ask the local assistant or search DuckDuckGo. Right-click outside the selection for the standard menu. The assistant uses a separate question field for the selected passage. Press **Esc** to dismiss the popup.

On Windows, Servo declines WebGL context creation on NVIDIA WGL driver versions `32.0.16.1062` and `32.0.16.1714`. The earlier version crashed Lumo on a public portal, and the later version reproduced the crash in Lumo's demo. Use WebView2 for sites that require WebGL on those drivers.

### Build on Windows

Install the Servo's Windows build prerequisites and open an x64 Developer PowerShell:

```powershell
cargo build --locked --release --target x86_64-pc-windows-msvc
```

The build produces `target\x86_64-pc-windows-msvc\release\gpu-browser.exe`. Prebuilt previews, when available, are published as `Lumo.exe` on the [Releases page](https://github.com/z3n3x/Lumo/releases).

Based on GPU Browser. Lumo's source is licensed under [MPL 2.0](LICENSE). [Arimo](assets/arimo/OFL.txt) and vendored components retain their own licenses.

## Windows web tabs

WebView2 (**Chromium**) opens HTTP and HTTPS pages by default. Choose **Open in Servo** from the **•••** menu to switch the current tab to Servo. Further links in that tab stay in Servo until you choose **Open in WebView2**. Servo renders the built-in pages. WebView2 uses a separate history and cookie store, with a shared profile at `%LOCALAPPDATA%\Lumo\WebView2`. New windows requested from WebView2 become tabs. File downloads in WebView2 are unavailable in this preview.

When Servo fails to initialize, Lumo opens a WebView2 fallback window with an address bar, tabs and navigation controls. Set `LUMO_SERVO_ONLY=1` to disable WebView2 for that run. Servo's TCP connector uses pingora-core and keeps Servo's proxy routing, TLS checks and HTTP pooling. Set `LUMO_NATIVE_TCP=1` for the original Servo connector. WebView2 manages its own connections.

## Servo and WebView2 performance

Servo opened Lumo 18–20% sooner and loaded both test pages faster. It also used 37–40% less RAM. WebView2 (**Chromium**) had shorter scroll frame intervals and used less dedicated GPU memory.

| Page | Engine | Window ready (ms) | Page load (ms) | Scroll p95 (ms) | RAM (MiB) | VRAM (MiB) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Article | Servo | 1026 | 26.8 | 20.1 | 296.4 | 101.9 |
| Article | WebView2 (Chromium) | 1281 | 218.5 | 16.9 | 495.8 | 69.9 |
| Feed | Servo | 1051 | 84.6 | 20.8 | 318.5 | 128.0 |
| Feed | WebView2 (Chromium) | 1281 | 269.0 | 16.9 | 507.6 | 76.5 |

Medians of five runs per engine and page on Windows 11 (build 26100), Core i5-10600K, RTX 3050, 60 Hz. The assistant was off. Both engines loaded all 132 feed images in every run. Page load ends at the `load` event. Scroll p95 is the 95th-percentile interval between page `requestAnimationFrame` callbacks. Memory reports peak working set and dedicated GPU memory across the Lumo process tree. [Engine benchmark script](benchmarks/compare_engines.py)

## Local assistant

On Windows x64, new profiles default to **Gemma 4 E2B · CPU**. Open the assistant settings to select **Gemma 4 E2B · GPU** or **OpenAI-compatible provider** for a loopback server such as LM Studio. Existing server settings are preserved.

The first question downloads the 2.48 GB model and LiteRT-LM components, shows progress, and offers cancellation. Lumo verifies the files and caches them under `%LOCALAPPDATA%\FastBrowser\models`. After installation, the model runs offline in Lumo's process. The selected engine stays loaded for subsequent questions. Turning off the assistant or changing its settings releases the engine when the current request stops.

Each question about a page reads the current document when you send it and prioritizes text in view. On Windows, the answer preview slides in at the top right with a notification sound. Click it to open the full answer. It closes automatically after six seconds.

### Gemma 4 E2B on CPU and GPU

| Device | Model load (ms) | First token (s) | Full answer (s) | Decode (tokens/s) | RAM (MiB) | VRAM (MiB) | Scroll p95 idle / generating (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Core i5-10600K | 304 | 0.69 | 7.182 | 14.63 | 2768.12 | 2032.56 | 20.67 / 18.27 |
| GeForce RTX 3050 | 2333 | 2.54 | 4.602 | 47.74 | 2210.62 | 3360.32 | 21.84 / 18.07 |

Medians of three runs per device on the same host, with LiteRT-LM C API 1.1.0, an identical 96-token workload, a cached model, and a scrolling Servo tab. First-token and full-answer times start after model initialization. RAM and VRAM cover the Lumo process tree, including the browser. The CPU produced the first token sooner. The GPU decoded 3.26× faster and finished the answer 36% sooner. [Inference benchmark script](benchmarks/compare_litert.py)

### Turning off the assistant during an answer

| Device | Successful runs | RAM released (MiB) | VRAM change (MiB) | Time to unload (ms) |
| --- | ---: | ---: | ---: | ---: |
| Core i5-10600K | 3/3 | 1,266.3 | +2.0 | 327 |
| GeForce RTX 3050 | 3/3 | 751.4 | −1,321.1 | 277 |

Each run turned the assistant off after it began generating text, then turned it back on and verified a fresh answer. The table shows medians across three runs per device on the same Windows 11 host. RAM measures the Lumo process tree's working set. VRAM measures dedicated GPU memory across that tree. Memory changes compare active generation with the 5–10 seconds after the model worker stopped. [Shutdown benchmark script](benchmarks/check_assistant_cycle.py)

### Windows diagnostics

The `debug` workflow builds an optimized executable with `--features diagnostic`. Set `LUMO_DEBUG_EXE` to its absolute path, or to a Cargo debug build, and run `py -m unittest discover -s tests -p test_load.py` on a Windows desktop with graphics support and the WebView2 Runtime. Each test uses a fresh profile and a loopback server.

`--check-load URL` exercises Servo directly. `--check-browser URL` and `--check-compat URL` navigate through the main window with Servo and WebView2 respectively. They report the active engine, rendering or layout state, page statistics and process-tree memory to stderr. `--check-fallback URL` simulates a Servo startup error and verifies navigation in the WebView2 fallback window. Dedicated GPU memory comes from Windows performance counters and may be unavailable. The `window_ready` log entry records time from process entry to window creation. Set `LUMO_CHECK_LONG=1` to extend main-window observation to 150 seconds.

`--check-embedded-model cpu` and `--check-embedded-model gpu` exercise the installed Gemma 4 E2B package and verify an answer, cancellation, and retry. They use the normal package cache for the active Windows profile.
