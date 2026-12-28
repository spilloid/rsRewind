# CLAUDE.md

Guidance for AI agents (Claude subagents, Codex/Astra, or anyone else) working in this
repository.

## Mission

rsRewind is a local-first screen-history recorder for Windows, macOS (Apple Silicon and Intel) and KDE Plasma (Wayland),
written in Rust, with no cloud component. It watches the screen, keeps a searchable visual/text record of what changed,
and gives the user that history back through a CLI and a native desktop UI — entirely on their
own machine. See `README.md` for the product pitch, `ARCHITECTURE.md` for how it's built, and
`docs/mvp-contract.md` for the contract the first vertical slice is implemented against.

## Hard rules

These are architectural invariants, not style preferences. A change that violates one of these is
out of scope for an ordinary PR and needs a design discussion first, not a code review comment.

**The "No" list** — none of the following belong in this repository, ever:
- No Tauri, Electron, or any browser runtime.
- No Python, no Docker.
- No required network service, no cloud dependency.
- Replication between installations is **file-based** (`rsrewind export` / `import` of `.rsseg`
  segments; see `docs/design/distributed.md`). Moving the files is the operator's job. A built-in
  transport would need an explicit, narrowly worded amendment of this list; do not add one
  incidentally.
- No listening socket, no local HTTP server (control/status go through SQLite tables — see
  `ARCHITECTURE.md`'s process model — never a pipe or socket).
- No telemetry, no "phone home," no network client code anywhere in the recording path.

**Privacy rules:**
- A privacy decision (`PrivacyPolicy::evaluate`) is checked **before** anything is persisted —
  never capture first and filter afterward.
- A monitor is skipped entirely when *any* visible window on it matches an exclusion rule, not
  just the foreground window.
- Where a platform cannot enforce that (its `Capabilities` lack the window list, or a field a rule
  needs), the recorder refuses to start unless the user sets `privacy.unenforced_ok = true`, and
  `status`/`doctor` then say "privacy rules NOT enforced". Unknown information (a failed window
  enumeration, unknown idle time) means do not record. Never fake a capability.
- The recorder's capture state is always discoverable (`rsrewind status`); there is no hidden or
  stealth mode, under any flag, ever.
- Uninstalling never silently deletes recording history. Deleting history is always a separate,
  explicit, documented action (see `docs/installer.md`).
- See `PRIVACY.md` for the full policy this code implements.

**Logging rule:** never log OCR text, window titles, or any other captured screen content at
`info` level or above. Log ids, counts, durations, and privacy *rule names* (not what a rule
matched against). See `PRIVACY.md`'s logging section.

**No SQL outside storage/query:** `rsrewind-storage` owns all writes and the schema;
`rsrewind-query` owns all reads, through a read-only connection. No other crate opens its own
connection to `recall.db` or constructs SQL — not the CLI, not the UI, not the daemon directly.

**UI never owns capture, storage, or OCR:** `rsrewind-ui` depends only on `rsrewind-core` and
`rsrewind-query`, runs as its own OS process, and must never depend on `rsrewind-capture`,
`rsrewind-storage`, `rsrewind-ocr`, or `rsrewind-daemon`, even transitively. This is what makes
"the UI crashing cannot stop recording" true by construction rather than by convention.

**Single exe:** one executable, `rsrewind.exe`, with subcommands (`daemon`, `start`, `stop`,
`status`, `pause`, `resume`, `search`, `recent`, `gaps`, `mark`, `forget`, `export`, `import`, `sources`,
`doctor`, `ui`, `tray`, `mcp`, `data-dir`) — not separate
binaries per concern. See `ARCHITECTURE.md`'s process model for why.

**No `unwrap()`/`expect()` in runtime code.** Tests may use `?` with `Box<dyn Error>`. A justified
`expect()` on a true invariant needs a `// SAFETY:`-style comment explaining why it cannot fail.
`unsafe` is permitted only inside Windows API wrapper functions, each block with its own
`// SAFETY:` comment (and, when another platform gets backends, only inside that platform's
equivalent OS API wrappers behind the platform seam).

## Build commands

```powershell
cargo build --workspace
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
```

**On this machine**, `cargo`/`rustc` are installed via `rustup` but are not on the default shell
`PATH` for every tool invocation. Prefix commands with the toolchain's `bin` directory:

- PowerShell: `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"` then run cargo normally, or
  call the binaries directly via their full path.
- Git Bash / the Bash tool: `PATH="/c/Users/$USER/.cargo/bin:$PATH" cargo <command>` (confirmed
  working as `PATH="/c/Users/kubert/.cargo/bin:$PATH" cargo check --workspace` on this machine;
  the equivalent Windows path is `C:\Users\kubert\.cargo\bin`).

Verify `cargo --version` / `rustc --version` report 1.95+ before assuming the toolchain isn't
installed — it usually is, just not exported.

## Where things live

```
crates/rsrewind-core/      shared domain types, config, paths, privacy rules — implemented
crates/rsrewind-segment/   sealed history segment file format (replication unit) — implemented
crates/rsrewind-storage/   SQLite schema, migrations, media I/O, segment export/import — implemented
crates/rsrewind-query/     read-only search/timeline queries + cross-source history facade — implemented
crates/rsrewind-capture/   Windows capture backends; KDE Plasma backends (kwin.rs, wayland_idle.rs); macOS backend
                           (macos.rs + macos.swift: ScreenCaptureKit, CoreGraphics window list, idle); change detection
                           and window shapes (portable)
crates/rsrewind-ocr/       Windows.Media.Ocr wrapper (Windows); Apple Vision via Swift bridge (macOS); Tesseract run as a
                           child process (Linux)
crates/rsrewind-daemon/    recorder loop, persist/OCR threads, platform seam (platform.rs) — portable, tested on
                           fakes (src/tests/); Windows backends in windows_platform.rs, Plasma in linux_platform.rs,
                           macOS in macos_platform.rs; Unit B partly open
crates/rsrewind-cli/       rsrewind.exe, clap subcommands — implemented (recorder commands on Windows, macOS and Plasma;
                           macos_login.rs writes the LaunchAgent)
crates/rsrewind-mcp/       MCP server (stdio): reads through query only, acts through the CLI (boundary-tested)
crates/rsrewind-tray/      notification-area icon (Windows), StatusNotifierItem (Linux), AppKit menu bar (macOS,
                           native/Tray.swift); acts only through the CLI, depends on core alone (boundary-tested)
crates/rsrewind-ui/        desktop UI: Iced chrome + custom wgpu rewind viewport — implemented; Windows-verified on synthetic history only
docs/mvp-contract.md       the orchestrator's pre-implementation contract for the first slice
docs/design/distributed.md probe / central-instance architecture, options, threat model, stages
docs/design/probe-visualizer.md  the plan to a full-featured probe/visualizer split (milestones V1-V6, gaps, tray)
docs/dev-process.md        STD-001 log: routing decisions and outcomes for this repo
docs/standards.md          company standards (STD-001..008) adoption status for this repo
docs/installer.md          MSI installer design and status
installer/                 WiX v5 source (rsrewind.wxs); installer/macos/Info.plist for the app bundle
scripts/                   package-macos.sh / package-macos-dmg.sh (app bundle, ad-hoc signed, disk image),
                           package-appimage.sh, check-docs.sh, check-site.py
.github/workflows/ci.yml       fmt/clippy/test/build on every PR and push to main (Windows)
.github/workflows/macos.yml    the same lints and tests on an Apple Silicon runner, plus the app bundle artifact
.github/workflows/release.yml  tag-triggered release: build, sign (fail-closed), MSI, Linux tarball/AppImage,
                               macOS disk image, checksums, publish
```

Before editing `rsrewind-core`, read `docs/mvp-contract.md`'s ground rules: shared types are
frozen for the current slice. If a change there is actually needed, say so in your report instead
of editing it unilaterally — the orchestrator adjudicates.

## STD-001 routing (this repo's implementers and reviewers)

This repo follows the company's STD-001 adversarial-review pattern
(`corporate-strategy/standards/STD-001`; see `docs/dev-process.md` for the live log). The
orchestrator writes the contract/spec (and ideally tests) first, routes implementation work by
risk, and adjudicates every review finding itself rather than trusting a dispatcher's summary.

Routing table for this repo:

- **Haiku** — mechanical, tightly-specified work: an established pattern to mirror, a type or
  test shaped exactly like an existing one, boilerplate that doesn't require a design decision.
  Never shipped unreviewed.
- **Sonnet** — default implementer, and default adversarial reviewer of anything Haiku or the
  orchestrator wrote.
- **Opus** — escalation, required (regardless of how small the diff looks) for:
  - security-sensitive code (privacy-rule evaluation, anything touching what gets
    captured/persisted/logged)
  - concurrency (the capture/persist/OCR thread pipeline, channel backpressure, shared `Store`
    access)
  - SQLite migrations and schema changes
  - any `unsafe` block (Windows API wrappers)
- **Astra** (`gpt-6-astra` via the Codex CLI, reasoning effort `ultra`) — reserved for
  **adversarial review**, not implementation, because of its usage limits. Not on `PATH`; invoke
  via the full path to `codex.exe` (see the maintainer's own notes for the exact invocation —
  this is a scarce, rate-limited resource, so it should be spent on the highest-leverage review
  passes, not routine implementation or mechanical review).

## Standing review rules (from STD-001)

- A review finding can be right about the problem and wrong about the fix — adjudicate the
  problem, choose the fix yourself.
- Re-read diffs after a fix round; regressions enter there as often as anywhere else.
- When a reviewer indicts the spec/contract rather than the code, believe it.
- Review reads diffs, so it finds defects that live in diffs. Bugs in thread lifetime,
  startup/shutdown ordering, or cross-run state (exactly the kind of thing this daemon's design
  is full of) need live verification against the running recorder, not just a diff read.
- Verify before trusting, in both directions: reproduce a finding before accepting it as real,
  reproduce a fix before calling it closed.
- A green test suite is evidence about the tests, not the code — ask reviewers to grade the tests
  explicitly, especially for anything mocking SQLite or Windows API calls.
- A dispatcher's own report is a claim, not proof the underlying tool call happened as described.
- Cost/quality data (tokens, time, defects found vs. real) is a deliverable of a review round, not
  overhead to skip when busy.

## Things to re-verify before trusting them

Claims that cannot be checked mechanically live here with a date (STD-003 rule 4). A claim without a
date is not allowed; re-verify it or delete it.

- **2026-10-07:** Windows 10 support is unverified. Only Windows 11 (build 26200) has been run.
- **2026-12-28:** The synthetic viewer ran on an Intel Mac across three physical screens at 1×
  and 2×. The error, pause and retest rendered in a single test window. No capture or display
  exclusions were exercised against the real desktop. The recording checklist in `docs/macos.md`
  remains open, as do paired app consent, Keychain continuity and actual upgrade recovery.
  Timeline GIF copy passed synthetic encoding and private pasteboard readback on 2026-12-05.
  Pasting into a destination app still needs verification.
- **2026-10-07:** `rsrewind doctor` reports capture as failed when run from a non-interactive session
  (SSH: `GraphicsCaptureSession::IsSupported ... 0x80070424`) and passes in an interactive one. The
  installed v0.0.2 was last confirmed capturing from a scheduled task bound to the console session.
- **2026-10-08:** The rewind UI has been run on real recorded history once (Linux, Plasma, one source,
  ~900 moments): it renders, gap bands and notes show. On the first opening thumbnails stayed blank for
  20 s+ twice, later openings were quick; not explained (not the `/home` symlink: A/B tested). On
  Windows it has seen synthetic history only. Multiple monitors, light mode and scaling other than
  125 % are unverified.
- **2026-10-07:** The segment import path (`rsrewind import`) has had unit tests, mutation checks and
  one real Windows record-export-import run, and no independent security review.
- **2026-10-07:** The 8-hour acceptance run for v0.1.0 (ROADMAP) has not been run.
- **2026-10-07:** Installer upgrade and uninstall behavior in `docs/installer.md` has not been
  re-tested since v0.0.2; only a fresh per-user install was confirmed.
- **2026-10-08:** The Plasma recorder has run only on one machine (Plasma 6.7.5, one 2496x1664 screen
  at 135 %, Bazzite). Multiple screens, other scales, KWin restarts mid-run, and other compositors are
  untested. On excluded ticks KWin still takes the frame and the recorder drops it from memory.
- **2026-10-11:** The owner stated that macOS (Apple Silicon, macOS 14+) is now as stable as Windows
  and Plasma, and the docs and site were changed that day to present it as a fully supported platform.
  This is an **owner attestation**, not something verified in that session: no real Mac was available,
  hosted CI cannot exercise the screen-recording grant or a desktop, and the real-Mac checklist in
  `docs/macos.md` (deny/grant permission, exclusions per display, lock/sleep/display changes, login
  startup, light/dark and Retina scaling) has no dated run recorded in this repository. The bundle is
  ad-hoc signed and not notarized; the backend attributes no foreground application to Mac moments.
- **2026-10-15:** The issue #33 fix (macOS recorded nothing while showing "Recording"; branch
  `fix/macos-silent-no-record`) is **unverified on a real Mac**. It was written and tested on Windows
  only; `macos.swift` and all `cfg(target_os = "macos")` code it touches were not even compiled in
  that session. The relaxed window-list rules (untitled windows kept, owner-name fallback) and their
  safeguard are an open owner decision (`docs/macos.md`, "Window list rules and what they relax").
- **2026-10-16:** Review round 2 on the same fix (bounds-unknown fails closed, rsRewind's own windows
  excluded from title evidence, unidentified display-covering windows block the session, sanitized
  KWin parse errors) is likewise unverified: the macOS code and the Linux-only `kwin.rs` change were
  not compiled; only the portable logic and Windows build/tests ran. Mac sessions record title rules
  as enforced although they cannot match untitled windows (owner decision). (Corrected 2026-10-16:
  this line used to say Mac exports carry the `window_titles` tag; `rsrewind export` claims no tags
  at all outside Windows, `crates/rsrewind-cli/src/replicate.rs`.)
- **2026-10-16:** Road-to-1.0 audit (branch `hardening/road-to-1.0`, `docs/dev-process.md`), all on
  this Windows 11 box with the GNU toolchain; nothing ran on Linux or a Mac, and the installed
  recorder was not touched. Fixed and tested on fakes only, never against a real full disk or a real
  `forget` on a live recorder: persist keeps saving after `forget` deletes the app in front
  (`ContextMissing`), a failing disk shows as `storage_failing`, a fenced frame's file is removed.
  The Windows `stop` scope fix was not run red on purpose (that would have stopped the installed
  recorder); its test cannot tell old from new on a machine with no other recorder. The Windows idle
  fail-closed change has no test that makes `GetLastInputInfo` fail. `doctor`'s Unix free-space
  check (`df -Pk`) was not compiled: only its parser ran. GIF export is covered by encoder-level
  tests (orientation, colours, letterboxing, sizes, limits; two mutants killed) but no person has
  exported a GIF from real history on Windows or macOS. Suspected, unverified: macOS captures at
  `CGDisplayPixelsWide` resolution, which is points (half the pixels) on Retina displays.
- **2026-10-19:** Two daemon tests were flaky under parallel runs and were fixed: the log-capture
  test (`a_window_fault_message_never_reaches_a_log_line`, about 1 run in 6 with a scoped `tracing`
  subscriber; now a global per-thread capture) and this round's own disk-full test (a fixed 50 ms
  wait; now waits for the recovered picture and tolerates one duplicate re-offer). 0 failures in 40
  consecutive `cargo test -p rsrewind-daemon --lib` runs afterwards, on this Windows box only.
- **2026-10-11:** Marks, keyframes, the navigator, multi-select and clip export (branch
  `claude/nifty-einstein-dd0bhh`, `docs/design/marks-keyframes.md`) are covered by unit and
  integration tests on Linux only. A read-only adversarial review by a different model ran on
  2026-10-11; its findings were fixed the same day (export leftovers after a crash and their sweep,
  marks refresh, keyframe reads past the row cap, Shift-click without an anchor, the anchor joining a
  filtered range, labels kept out of argv, a timer instead of per-frame redraws during exports, docs on
  migration by `mark add`), and it graded tests that were then added. The window was never looked at
  with these features on real recorded history. It was run once on synthetic history (360 moments,
  three sources) under Xvfb with Mesa lavapipe (X11, 1280x800, dark): navigator, marks panel,
  mark/keyframe stepping, labelled mark (written through `rsrewind mark`), delete confirmation,
  Shift-click range, GIF and WebM export and Copy image (X11 clipboard, read back with `xclip`) all
  worked as screenshots showed; keys work only once the window has focus (no window manager there).
  Not seen: Wayland, a real GPU, light mode, scaling, multiple monitors, long histories.
  Keyframe thresholds (60 s gap, 24 dHash bits, 15 s spacing) are untuned guesses. Copy image
  (arboard), the WebM path and every Windows/macOS behaviour (clipboard, ffmpeg lookup, child
  process without a console) are unverified; the WebM encode ran only under `cargo test` on Linux
  with ffmpeg 6.1.1 (Ubuntu) and its libvpx-vp9. Schema v2 migration was tested on fixtures, not on a real
  installed v0.0.10 database.
- **2026-10-07:** The recorder-side privacy findings in `docs/remediation-status.md` (Unit B) are
  open; every statement about privacy guarantees applies to the design, not to a reviewed build.
