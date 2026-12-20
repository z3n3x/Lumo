<p align="center">
  <img src="assets/lumo.svg" width="96" alt="Lumo logo">
</p>
<h1 align="center">Lumo</h1>
<p align="center">Browse the web. Ask locally.</p>

Lumo is an experimental desktop browser built with Servo and GPUI. Search from the address bar with DuckDuckGo, or open the assistant on the right to ask about a page or selected text. The assistant connects to a local OpenAI-compatible server, such as LM Studio.

**Preview:** Windows x64 is the release target. The standard renderer needs Windows graphics support for Direct3D 11 and WGL interop. Lumo does not yet provide a full browser sandbox. Use it only with sites you trust.

### Browser controls

Open **•••** beside the assistant to switch between Русский, English and Español. Lumo remembers the language across restarts. **Clear logs** shows the combined size of `lumo.log` and `lumo.previous.log` and clears both. On Windows they are in `%LOCALAPPDATA%\Lumo\logs`. New activity can start filling the log immediately.

Select text on a page and right-click inside the selection to copy it, ask the local assistant or search DuckDuckGo. Right-click outside the selection for the standard menu. The assistant uses a separate question field for the selected passage. Press **Esc** to dismiss the popup.

On Windows, the WGL build declines WebGL context creation when it detects NVIDIA OpenGL driver `32.0.16.1714`. The built-in demo reproduces a native driver crash on this version. Sites that require WebGL may have limited functionality.

### Build on Windows

Install the Servo's Windows build prerequisites and open an x64 Developer PowerShell:

```powershell
cargo build --locked --release --target x86_64-pc-windows-msvc
```

The build produces `target\x86_64-pc-windows-msvc\release\gpu-browser.exe`. Prebuilt previews, when available, are published as `Lumo.exe` on the [Releases page](https://github.com/z3n3x/Lumo/releases).

Based on GPU Browser. Lumo's source is licensed under [MPL 2.0](LICENSE). [Arimo](assets/arimo/OFL.txt) and vendored components retain their own licenses.
