<p align="center">
  <img src="assets/lumo.svg" width="96" alt="Lumo logo">
</p>
<h1 align="center">Lumo</h1>
<p align="center">Browse the web. Ask locally.</p>

Lumo is an experimental desktop browser built with GPUI, WebView2 on Windows and Servo. Search from the address bar with DuckDuckGo, or open the assistant on the right to ask about a page or selected text. The assistant connects to a local OpenAI-compatible server, such as LM Studio.

**Preview:** Windows x64 is the release target. The standard renderer needs Windows graphics support for Direct3D 11 and WGL interop. Lumo does not yet provide a full browser sandbox. Use it only with sites you trust.

### Browser controls

Open **•••** beside the assistant to switch between Русский, English and Español. Lumo remembers the language across restarts. **Clear logs** shows the combined size of `lumo.log` and `lumo.previous.log` and clears both. On Windows they are in `%LOCALAPPDATA%\Lumo\logs`. New activity can start filling the log immediately.

Select text on a page and right-click inside the selection to copy it, ask the local assistant or search DuckDuckGo. Right-click outside the selection for the standard menu. The assistant uses a separate question field for the selected passage. Press **Esc** to dismiss the popup.

On Windows, the Servo WGL renderer declines WebGL context creation when it detects NVIDIA OpenGL driver `32.0.16.1714`. The built-in demo reproduces a native driver crash on this version. Sites that require WebGL may have limited functionality.

### Build on Windows

Install the Servo's Windows build prerequisites and open an x64 Developer PowerShell:

```powershell
cargo build --locked --release --target x86_64-pc-windows-msvc
```

The build produces `target\x86_64-pc-windows-msvc\release\gpu-browser.exe`. Prebuilt previews, when available, are published as `Lumo.exe` on the [Releases page](https://github.com/z3n3x/Lumo/releases).

Based on GPU Browser. Lumo's source is licensed under [MPL 2.0](LICENSE). [Arimo](assets/arimo/OFL.txt) and vendored components retain their own licenses.

## Windows web tabs

Servo opens HTTP and HTTPS pages by default and renders the built-in pages. On a site that has trouble in Servo, choose **Open in WebView2** from the **•••** menu to reopen the current address in the compatibility engine. WebView2 uses a separate history and cookie store. Each WebView2 tab has its own controller and shares the profile at `%LOCALAPPDATA%\Lumo\WebView2`. New windows requested from WebView2 become tabs. This preview does not support file downloads in WebView2.

When Servo fails to initialize, Lumo opens a WebView2 fallback window with an address bar, tabs and navigation controls. Set `LUMO_WEBVIEW2=1` before launch to prefer WebView2 for web tabs, or `LUMO_SERVO_ONLY=1` to disable WebView2 for that run. Servo's TCP connector uses pingora-core and keeps Servo's proxy routing, TLS checks and HTTP pooling. Set `LUMO_NATIVE_TCP=1` for the original Servo connector. WebView2 manages its own connections.

### Windows diagnostics

The `debug` workflow builds an optimized executable with `--features diagnostic`. Set `LUMO_DEBUG_EXE` to its absolute path, or to a Cargo debug build, and run `py -m unittest discover -s tests -p test_load.py` on a Windows desktop with graphics support and the WebView2 Runtime. Each test uses a fresh profile and a loopback server.

`--check-load URL` exercises Servo directly. `--check-browser URL` and `--check-compat URL` navigate through the main window with Servo and WebView2 respectively. They report the active engine, rendering or layout state, page statistics and process-tree memory to stderr. `--check-fallback URL` simulates a Servo startup error and verifies navigation in the WebView2 fallback window. Dedicated GPU memory comes from Windows performance counters and may be unavailable. The `window_ready` log entry records time from process entry to window creation. Set `LUMO_CHECK_LONG=1` to extend main-window observation to 150 seconds.
