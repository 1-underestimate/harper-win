<div id="header" align="center">
    <img src="logo.svg" width="400px" />
    <h1>Harper for Windows</h1>
</div>

A Windows port of [Harper Desktop](https://github.com/Automattic/harper) — the private, offline
English grammar checker. Harper runs entirely on your machine: no accounts, no telemetry, nothing
leaves your PC.

Upstream ships macOS and Linux builds of the desktop app. On Windows the app compiled but the
system-wide checker did nothing, because the OS integration layer only had a macOS implementation.
This fork adds the Windows one.

## What you get

- **A tray app.** Harper sits in the notification area with a status stripe showing whether the
  checker is running. Right-click for the editor, settings, or to toggle the service.
- **Grammar checking inside other apps.** Type in Notepad, Edge, Chrome, Slack, or Discord and
  Harper underlines problems in place. Click an underline for the suggestion card; accept it and
  the text is fixed where you're writing, with the app's own undo history intact.
- **Check everywhere, or per app.** Brave, Firefox, Edge, Chrome, Slack, Discord, Word, Outlook,
  VS Code and Notepad are on by default; a "Check every application" toggle covers the rest, with
  per-app opt-out.
- **A settings window.** Pick which applications Harper watches, manage your dictionary, choose a
  dialect, and turn individual rules on or off.
- **A Markdown editor** with Harper built in.
- **A problems panel.** `Ctrl+Shift+H` docks a sidebar listing every issue in the app you're
  writing in -- Grammarly-style -- with one-click fixes; clicking a row jumps to that spot.
- **Well-behaved when you're not writing.** Checking pauses automatically during full-screen games,
  videos, and presentations, and `Ctrl+Shift+P` toggles it from anywhere. The tray icon follows
  your taskbar theme.
- **No permission prompt.** macOS makes you grant Accessibility access; Windows UI Automation needs
  nothing, so the checker starts working immediately.

## Install

Grab the installer from [Releases](../../releases) and run it. Windows 10/11 x64.

Windows SmartScreen will warn about an unrecognized publisher — the build isn't code-signed.
Choose "More info" → "Run anyway".

## Building from source

Prerequisites:

- Visual Studio Build Tools 2022 with the **Desktop development with C++** workload (MSVC + Windows SDK)
- Rust (the repo's `rust-toolchain.toml` picks the channel)
- Node + [pnpm](https://pnpm.io/), [`just`](https://github.com/casey/just), [`wasm-pack`](https://rustwasm.github.io/wasm-pack/)
- WebView2 runtime (preinstalled on Windows 11)

```bash
just dev-desktop              # development app with live reload
just build-desktop-windows    # NSIS + MSI installers into target/release/bundle/
```

A debug `harper-desktop.exe` launched directly expects the Vite dev server from `just dev-desktop`;
without it the settings window stays blank. Release builds embed the frontend.

## How the port works

See **[harper-desktop/WINDOWS.md](./harper-desktop/WINDOWS.md)** for the details. The short version:

| Concern | macOS | Windows (this fork) |
|---|---|---|
| Reading other apps' text | Accessibility API | UI Automation (`windows_broker/`) |
| App identity | bundle ID (`com.apple.TextEdit`) | executable name (`notepad.exe`) |
| Transparent overlay | wgpu surface from the window | wgpu surface from a DirectComposition visual (`highlighter/dcomp.rs`) |
| Applying a suggestion | `AXUIElement::set_value` | `TextRange::Select` + `SendInput`, `ValuePattern` fallback |
| Permission | user must grant Accessibility | none required |

Two findings worth calling out, both measured rather than assumed:

- A wgpu surface created from a plain `HWND` reports **`alpha_modes=[Opaque]` on every backend**
  (Vulkan, DX12, GL). Forcing a different backend does not give you a transparent overlay;
  DirectComposition does.
- UI Automation's `TextUnit_Character` doesn't agree with Rust's `char` indices, and providers
  disagree with each other about `\r\n`. The broker computes candidate offsets and verifies each by
  reading the range's text back, so a mismatch drops the highlight instead of underlining the wrong
  word.

## Relationship to upstream

This is a fork of [Automattic/harper](https://github.com/Automattic/harper) (Apache 2.0). All the
grammar engine, rules, and dictionary work is theirs — see [README-upstream.md](./README-upstream.md)
for the original project's documentation, and the upstream repository for issues and contributions
to Harper itself.

Changes here are confined to `harper-desktop/`, plus build recipes and CI. Nothing in the macOS or
Linux paths was modified; every Windows-specific line is behind a `#[cfg]`.

## Known limitations

- Applications running elevated (as administrator) can't be read without a signed `uiAccess` manifest.
- Store/MSIX apps without an execution alias don't appear in the app picker; typing the executable
  name manually still works.
- A lint that wraps across lines is underlined on its first line only.
- Multi-monitor setups assume the primary monitor's origin for overlay coordinates (matching current
  macOS behavior).
- The installer is unsigned.

## License

Apache 2.0, inherited from upstream. See [LICENSE](./LICENSE).
