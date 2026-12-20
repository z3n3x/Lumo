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

HTTP and HTTPS pages open directly in Lumo tabs using the installed WebView2 Runtime. Each tab has its own controller. The shared profile is in %LOCALAPPDATA%\Lumo\WebView2, the same location as in the compatibility preview. Other browser profiles and Servo cookies are separate. Clearing Lumo logs does not erase this profile. New windows requested by a user action become tabs. This preview does not support file downloads in WebView2.

Servo renders built-in pages and serves as the fallback when WebView2 cannot start. Set LUMO_SERVO_ONLY=1 before launch to compare with Servo. Its TCP connector uses pingora-core and keeps Servo’s proxy routing, TLS checks and HTTP pooling. Set LUMO_NATIVE_TCP=1 for the original Servo connector. WebView2 manages its own connections.

For isolated Windows regression checks, set LUMO_DEBUG_EXE to the absolute path of a Cargo debug build and run **py -m unittest discover -s tests -p test_load.py**. Each check uses a fresh profile and a loopback server. The debug flag **--check-load URL** tests Servo. **--check-compat URL** runs the main Lumo window hidden and submits the address through the normal navigation path. It reports layout, load state and page statistics to stderr. Challenge detection is heuristic. Set LUMO_CHECK_LONG=1 to extend observation to 150 seconds.
