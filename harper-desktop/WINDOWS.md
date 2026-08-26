# Harper Desktop on Windows

Harper Desktop runs natively on Windows: the tray app, the settings window, the editor, and the
system-wide highlighter that underlines grammar issues in other applications.

## How it works

The highlighter needs two OS capabilities: reading the text (and text geometry) of whatever
application the user is writing in, and drawing a transparent click-through overlay above it.
Both work completely differently from macOS, so the Windows implementation lives in two dedicated
modules behind the same `OsBroker` abstraction the macOS code uses.

### Reading text — UI Automation (`src-tauri/src/windows_broker/`)

Where macOS uses the Accessibility API, Windows uses [UI Automation]. The broker asks UIA for the
focused element, reads its `TextPattern` document text, runs Harper over it, and maps each lint's
character span back to an on-screen rectangle via `MoveEndpointByUnit` + `GetBoundingRectangles`.

Details worth knowing:

- **App identity.** macOS identifies apps by bundle ID (`com.apple.TextEdit`). Windows has no
  equivalent, so the same `bundle_id` field holds the lowercase executable name (`notepad.exe`).
  Config files, the highlighter IPC protocol, and the settings UI are identical across platforms.
- **Span mapping is verified, not assumed.** Harper spans count Unicode scalars; UIA's
  `TextUnit_Character` counts whatever the provider decides (usually UTF-16 code units, sometimes
  collapsing `\r\n` to one unit). The broker computes candidate offsets, builds the range, reads its
  text back, and only trusts a candidate whose text matches the lint. A lint that can't be verified
  is simply not drawn.
- **Applying suggestions.** UIA's `TextPattern` is read-only and `ValuePattern` is missing from
  Chromium/Electron apps (Slack, Discord, browsers), so the primary path selects the range and types
  the replacement with `SendInput` — which also preserves the target app's undo history. Plain
  Win32 edit controls that don't support selection fall back to `ValuePattern::SetValue`.
- **Cost control.** Every UIA call is a cross-process COM round-trip, so the broker reads at most
  10×/second and serves cached geometry in between, instead of walking an accessibility tree every
  frame the way the macOS broker can afford to.
- **No permission prompt.** UI Automation is available to any desktop process, so the Accessibility
  onboarding step auto-completes on Windows. (Elevated/admin processes are the exception — reading
  them would require a signed `uiAccess` manifest.)

### Drawing the overlay — DirectComposition (`src-tauri/src/highlighter/dcomp.rs`)

The overlay is a borderless, always-on-top, click-through window per monitor, rendered with
egui + wgpu. On Windows, a wgpu surface created from a plain `HWND` only ever negotiates
`CompositeAlphaMode::Opaque` — on Vulkan, DX12, and GL alike — so the overlay would render as an
opaque rectangle covering the screen.

The fix: create the surface from a [DirectComposition] visual
(`IDCompositionDevice` → `CreateTargetForHwnd` → `CreateVisual`), which negotiates `PreMultiplied`
alpha. Since `egui_wgpu`'s `Painter` has no hook for a composition-visual surface, `dcomp.rs` drives
the lower-level `egui_wgpu::Renderer` directly, mirroring `Painter`'s adapter/device selection,
resize, and lost-surface handling. The overlay window also sets `WS_EX_NOREDIRECTIONBITMAP` (so the
window's unused redirection surface can't show through) and skips the taskbar.

### Everything else

- **Check everywhere.** Settings -> Integrations has a "Check every application" toggle
  (Grammarly's model); an explicitly disabled app row still wins, so individual apps can be opted
  out. Stored as a `*` row in the ordinary integrations list, so config and IPC needed no changes.
- **App catalog.** The integrations picker enumerates Start Menu shortcuts (`.lnk` → `IShellLinkW`)
  and merges in a curated list so Store-delivered apps with execution aliases (Windows 11 Notepad)
  are still offered. Icons come from `ExtractIconExW` → GDI → PNG.
- **Tray.** The icon follows the taskbar theme: the template glyph on a light taskbar, the colored
  logo on a dark one, with the same running/stopped status stripe. Theme changes apply live.
- **Full-screen awareness.** When Windows reports the foreground session as a full-screen game,
  video, or presentation (`SHQueryUserNotificationState`), the highlighter stops polling and drawing
  entirely, so Harper never costs frames or draws over full-screen content.
- **Global shortcuts.** `Ctrl+Shift+P` pauses or resumes system-wide checking from anywhere; the
  tray stripe reflects the state. `Ctrl+Shift+H` toggles the problems panel. While the panel is
  open, `Alt+Up` / `Alt+Down` walk the problem list and `Alt+Enter` applies the selected
  suggestion -- registered only while the panel is visible, so the chords cannot shadow other
  applications' shortcuts the rest of the time.
- **Problems panel.** A dockable dark sidebar (right edge of whichever monitor you are writing on)
  listing every current lint in document order, with one-click fixes, Ignore, and Add-to-dictionary
  -- the same action path the suggestion card uses. Clicking a row opens that lint's card in place.
- **Config writes are atomic** (write to a sibling file, rename into place), because concurrent
  saves interleaving plain writes can leave a torn `config.json` that fails to parse on every later
  launch.

[UI Automation]: https://learn.microsoft.com/en-us/windows/win32/winauto/entry-uiauto-win32
[DirectComposition]: https://learn.microsoft.com/en-us/windows/win32/directcomp/directcomposition-portal

## Building

Prerequisites:

- Visual Studio Build Tools 2022 with the **Desktop development with C++** workload (MSVC + Windows SDK)
- Rust (the repo's `rust-toolchain.toml` picks the channel), Node + pnpm, [`just`](https://github.com/casey/just), `wasm-pack`
- WebView2 runtime (preinstalled on Windows 11)

```bash
just dev-desktop              # development app with live reload
just build-desktop-windows    # NSIS + MSI installers
just build-desktop-windows-unsigned   # same, without updater artifacts (no signing key needed)
```

Installers land in `target/release/bundle/{nsis,msi}/`.

> Note: a debug `harper-desktop.exe` launched directly expects the Vite dev server from
> `just dev-desktop`; without it the settings window stays blank. Release builds embed the frontend.

## Debugging

The highlighter writes a diagnostic log to `%APPDATA%\harper-desktop\highlighter.log`
(tray -> **Open Debug Log**). It records every pipeline decision as it changes: which app is
focused, whether it is an enabled integration, whether its focused element carries usable text
(and its control type when not), how many characters were read, how many lints were produced, and
why checking is paused. "Why is nothing underlined in this app?" is usually answered by the last
few lines. The file is recreated on every highlighter start.

## Current limitations

- Windows running elevated (as administrator) can't be read without a signed `uiAccess` manifest.
- Store/MSIX apps without an execution alias don't appear in the app picker; typing the executable
  name manually still works.
- A lint wrapped across lines is underlined on its first line only.
- Multi-monitor setups assume the primary monitor's origin for overlay coordinates (matching the
  current macOS behavior).
- If a machine's GPU driver exposes no usable adapter, the overlay cannot render; the tray app,
  editor, and settings are unaffected.
