# rsRewind

**Find anything you saw.** rsRewind records what changes on your screen, reads the words on it, and lets you search and rewind your own history. Recording, text recognition and search run on your computer by default. No account or server is required.

**Current release: v0.3.0** · **Intel Mac preview only** · [Replay guide](docs/replay.md) · [Preview notes](CHANGELOG.md#030---2026-12-28)

**Stable release v0.2.4** · [Stable downloads](https://github.com/spilloid/rsRewind/releases/latest) · [First few minutes](https://spilloid.github.io/rsRewind/guide.html) · [Website](https://spilloid.github.io/rsRewind/)

The Intel Mac preview tag is `intel-preview-0.3.0-20261228`. For local conversation replay, pair it with tuldMi `intel-preview-0.9.0-20261228` on macOS 15.4 or later and grant local access in tuldMi. The standard download links still point to the stable release. Use a separate test account and harmless history for the preview.

![The Intel Mac preview selects a support-call sentence and shows the print error on the right display.](site/img/replay/replay-dark.png)

*Synthetic preview · One computer, three recorded displays. The large picture follows the selected display.*

## Why rsRewind

- **Local-first, by construction.** The recorder runs offline. A separate [optional Mac OCR bridge](tools/homelab-ocr/README.md) can send pending and future screenshots to a private Kubernetes worker. Your history is a SQLite database and WebP screenshots in a folder you own.
- **Private by design.** Exclusion rules are checked *before* anything is written, and a whole monitor is skipped while any excluded window is visible on it. Where a platform cannot provide that information, rsRewind does not record. The recorder's state is always visible (`rsrewind status`, the icon next to the clock); there is no hidden mode.
- **Records change, not time.** About once a second per monitor it checks whether the screen changed meaningfully; an unchanged screen extends the current moment instead of storing another identical screenshot.
- **Display controls.** rsRewind includes all active displays by default. The timeline shows each recorded display in its own lane, grouped by computer. Run `rsrewind doctor` for display IDs and [exclude specific displays in `config.toml`](docs/cli.md#choose-which-displays-to-record).
- **Search on your computer.** Local text recognition uses Windows.Media.Ocr, Apple Vision or Tesseract. The [optional Intel GPU worker](deploy/intel-ocr/README.md) uses OpenVINO and returns results to the same local index. The worker and Mac bridge are available separately as source.
- **You decide what to keep.** Defaults keep 90 days with a 50 GB soft limit. Pause, resume, forget the last ten minutes or hour in two clicks, set retention and exclusions in one `config.toml`.
- **One Rust executable.** `rsrewind` runs the recorder, the window, the tray or menu-bar icon, the command line and an optional MCP server. No browser runtime. MIT licensed.

## Choose your stable package

| Platform | What you get |
|---|---|
| **Windows 11 · x64** | [Signed per-user installer or portable ZIP](https://spilloid.github.io/rsRewind/install.html#windows). Capture with Windows.Graphics.Capture, OCR with Windows.Media.Ocr, a notification-area icon, start-at-login from the installer. Windows 10 is unverified. |
| **macOS 14+ · Apple Silicon and Intel** | [Choose a native Mac disk image](https://spilloid.github.io/rsRewind/install.html#macos). ScreenCaptureKit recording, Core Image frame conversion with Metal and a CPU fallback, Apple Vision text recognition, a menu-bar item and login startup through a per-user LaunchAgent. Ad-hoc signed. Gatekeeper may ask for approval. [Mac reference](docs/macos.md). |
| **Linux · x86-64** | [AppImage or tarball](https://spilloid.github.io/rsRewind/install.html#linux). Recording requires KDE Plasma 6 on Wayland (KWin provides screenshots and the window list); install Tesseract for text search. Other desktops can run the window and import history. |

The stable release includes six downloads and `SHA256SUMS.txt`. The Windows EXE and MSI are Authenticode-signed.

## Your first few minutes

1. Install for your platform and open **rsRewind** from your search or application menu; it starts the icon next to the clock and recording, then opens the window.
2. Use a harmless test session. Choose **Start recording**, then open a text document with a distinctive phrase such as “violet bicycle.”
3. Give text recognition a little time, then search for that phrase in rsRewind. Pick a result to return to its screenshot.
4. Use the tray or menu-bar controls to pause, resume or stop recording. Closing the window does **not** stop the background recorder; **Quit** on the icon does.

[The everyday guide](https://spilloid.github.io/rsRewind/guide.html) covers navigation, startup, storage and troubleshooting.

> **Early release: use a session you are comfortable recording.** History is unencrypted at rest, and [known privacy gaps](https://github.com/spilloid/rsRewind/issues/12) remain open. Exclusions and pause controls are not a guarantee that sensitive content can never be stored. Read [privacy and data handling](PRIVACY.md) before recording your normal desktop.

## What you can do

- **Find a moment:** search recognized screen text, inspect the full screenshot with zoom and pan, and step backward or forward through nearby moments. Gaps show when nothing was recorded and why (off, paused, idle, locked).
- **Find your way back:** mark moments with a label (M), hop between marks and automatic keyframes (app switches, resumed recording, a new screen), and jump to a time (`14:30`, `yesterday 9:00`, `15m`).
- **Take clips out.** Shift-drag the timeline strip to select a range, or Shift-click between cards. Copy a picture, save a PNG or silent GIF, or save a WebM with `ffmpeg` installed. On macOS, press Command+C or Control+C with two or more moments selected to copy an animated GIF. Copied and saved clips are outside rsRewind's history.
- **Keep control:** visible recorder state, pause and stop controls, configurable exclusions and retention, two-step forget.
- **Bring another computer:** [export and import history](https://spilloid.github.io/rsRewind/probes.html) into one view with a lane per recorded display. Transfers are file-based and manual; integrity checks do not authenticate the sender.
- **Script it:** every command has `--json` output with stable, typed records (`rsrewind search`, `recent`, `gaps`, `status`, `doctor`, ...). [CLI and storage reference](docs/cli.md).
- **Ask an assistant:** [optional MCP server](docs/mcp.md) over stdio for Claude Desktop, Claude Code and other MCP clients. Off by default, text-only unless you opt in to screenshots, no network port; returned history can reach the assistant provider.
- **Go deeper:** [architecture](ARCHITECTURE.md), [build instructions](docs/development.md), [roadmap](ROADMAP.md).

Screenshots and recognized text stay in your local store unless you export them or enable an integration that shares them. rsRewind captures screen pixels and available window metadata; it does not record keystrokes or audio. Platform support and privacy enforcement have limits described in the linked guides.

## Support replay in the Intel Mac preview

Open Settings with `rsrewind ui --settings`. To cue the viewer at a known Unix millisecond without starting capture, use `rsrewind ui --at-ms 1796126410125`. These options require the preview.

- **Follow or browse:** Latest refreshes the history and follows the newest observation. Scrubbing and selecting evidence keep your place while history updates. Use **Back to live** to resume following. Display lanes use the latest recorded physical layout and can be renamed or reordered in Settings.
- **Connect tuldMi:** Enable local replay in tuldMi under **Settings → Privacy & data**, then choose **Connect tuldMi** in the rsRewind Conversation inspector. A compatible installation supplies nearby speaker turns. Select one to inspect recorded screens at that instant, or open its audio in tuldMi. Older releases without the local replay helper can still run independently.
- **Share selected evidence:** Open a picture, use **Crop** to select original-image pixels, and copy the region. **Copy note context** provides references you can review before pasting. For an assistant, use the independent MCP permissions in each product. rsRewind's batch lookup reports strict observation coverage and its screenshot tool supports explicit crops. [MCP guide](docs/mcp.md)
- **Manage updates:** Settings shows the current version and can open the official release notes in your browser. Background checks and installation depend on a trusted signed feed. [Update design](docs/design/desktop-updates.md)

## Help and development

[Documentation](docs/README.md) · [Release notes](CHANGELOG.md) · [Known issues](https://github.com/spilloid/rsRewind/issues) · [Roadmap](ROADMAP.md) · [Contributing](CONTRIBUTING.md)

MIT licensed. Releases include third-party notices; see [licensing](docs/licensing.md).
