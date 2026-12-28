# Dev process log

Records every round where implementation or adversarial review work is routed per STD-001 (see
`corporate-strategy/standards/STD-001`, and `CLAUDE.md`'s routing table for this repo's specific
tiers: Haiku / Sonnet / Opus / Astra). The pattern itself — an orchestrator writing the contract
first, routing implementers by risk, and adjudicating review findings itself rather than trusting
a dispatcher's summary — is adapted from the same precedent already in use on other repositories
in this portfolio. This file starts here and accrues real entries going forward; it is not a
retroactive account of work that predates it.

## Routing (current)

See `CLAUDE.md` for the authoritative, up-to-date version of this table — duplicated here briefly
for log context:

- **Haiku** — mechanical, tightly-specified work, an established pattern to mirror.
- **Sonnet** — default implementer and default adversarial reviewer.
- **Opus** — security-sensitive code, concurrency, SQLite migrations, any `unsafe` block —
  regardless of diff size.
- **Astra** (`gpt-6-astra`, Codex CLI, `ultra` effort) — adversarial review only, reserved for
  the highest-leverage passes because of its usage limits.

These are starting priors, not fixed law — revise whichever rule the log below stops supporting,
the same discipline STD-001 asks of every adopting repo.

## Log

### 2026-09-30 — MVP bootstrap

*To be completed by the orchestrator once the parallel implementation workstreams for this
vertical slice (capture, storage, OCR, query, daemon, CLI, documentation) land and are
reconciled. This entry's header is in place now so the log format is established before the
first real row is written; filling in the table below is the orchestrator's job, not this
documentation pass's.*

Context: `docs/mvp-contract.md` was written as the pre-implementation contract for the first
vertical slice, and implementation of the crates it specifies was dispatched to multiple parallel
agents/worktrees, with this documentation-and-scaffolding work (README, ARCHITECTURE, ROADMAP,
PRIVACY, CONTRIBUTING, CHANGELOG, CLAUDE.md, CI/release workflows, installer design) as one of
those parallel units.

| Unit | Scope | Tier routed | Model | Outcome | Notes |
|---|---|---|---|---|---|
| TODO | `rsrewind-core` (domain types, config, privacy, paths) | TODO | TODO | TODO | orchestrator to fill in from the actual implementer's worktree/report |
| TODO | `rsrewind-capture` | TODO | TODO | TODO | |
| TODO | `rsrewind-storage` + `rsrewind-query` | TODO | TODO | TODO | per `docs/mvp-contract.md`, same owner for both |
| TODO | `rsrewind-ocr` | TODO | TODO | TODO | |
| TODO | `rsrewind-daemon` | TODO | TODO | TODO | |
| TODO | `rsrewind-cli` | TODO | TODO | TODO | |
| TODO | `rsrewind-ui` | TODO | TODO | TODO | |
| — | Docs/CI/release/installer scaffolding (this unit) | n/a — documentation task, not a code-risk tier | Sonnet (this agent) | self-reported complete; **not yet adversarially reviewed** | Built from `docs/mvp-contract.md` and `crates/rsrewind-core/src/*`; every claim about unimplemented crates is marked explicitly rather than assumed. Needs a reviewer pass once the orchestrator reconciles this against the real crate implementations, per STD-001's "a dispatcher's own report is a claim, not proof" rule. |
| TODO | Adversarial review of the above, once implementation units land | Astra (adversarial review tier) or Opus | TODO | TODO | reserve Astra for this pass per its usage-limit guidance in `CLAUDE.md`, not for routine implementation review |

**Status after bootstrap:** unfilled — see `ROADMAP.md`'s "Status after bootstrap" section, which
carries the same TODO placeholders for the orchestrator to reconcile once all parallel units are
in.


### 2026-10-01 — Astra remediation, Unit A (storage/query), session hand-over

Orchestration notes: the previous session ended before any remediation commit was pushed
(`origin/feat/mvp-bootstrap` was still `906ce21`); nothing from Units A/B/C survived, so A was
redone here. This session ran on Linux, so only the portable crates (core/storage/query) could be
built and tested; Units B and C were deliberately not started and are briefed in
`docs/remediation-status.md`.

| Unit | Scope | Tier routed | Model | Outcome | Notes |
|---|---|---|---|---|---|
| A | storage + query + core paths (F1, F5s, F6–F8, F10, F16–F20, F22) | Opus-tier work (migrations, deletion/erasure, schema) done by the orchestrator session itself | Sonnet 5.5 | 7 + 6 regression tests written first and confirmed red on `906ce21`; all green; clippy clean on the three crates | **Not yet adversarially reviewed.** Mutation-checked two tests (FTS secure-delete, read transaction); one first mutation was invalid (same connection shares the transaction) and was redone. |
| B | capture/recorder (F2–F4, F9, F11–F15, F21) | Opus (concurrency, unsafe, security) | — | **not started** | needs Windows to build and verify |
| C | WinUI viewer | Sonnet | — | **not started** | needs Windows |

Defects noted along the way: the CLI's `forget` padded the fence `until` by 60 s into the future,
which with a real fence would have dropped a minute of legitimate frames (fixed); a
`resolve_media_path` test compared `/` against `\` separators and failed on non-Windows (made
portable).


### 2026-10-06 — Probe / central-instance foundation (stage 1)

Orchestration notes: architecture analysis and the smallest foundation for "a probe seals history,
a central instance imports it", done in one Sonnet 5.5 session on Linux (only the portable crates
build here). Design: `docs/design/distributed.md`.

| Unit | Scope | Tier routed | Model | Outcome | Notes |
|---|---|---|---|---|---|
| D1 | `rsrewind-segment` format + 11 tests | Sonnet | Sonnet 5.5 | green, clippy clean | truncation at every boundary, bit-flips, hostile lengths and ids |
| D2 | storage export/import + 21 replication tests; small refactors of `insert_visual_state`, `save_ocr`, `upsert_window` into shared helpers | **Opus-tier** (security-sensitive input, schema-adjacent) done by the orchestrator session | Sonnet 5.5 | existing 38 storage tests unchanged and green, 21 new | mutation-checked: disabling the idempotency guard and weakening the sealing selection each fail tests |
| D3 | CLI `export`/`import`/`sources` + real-binary test; query end-to-end test | Sonnet | Sonnet 5.5 | green | |

Follow-up D4 (stage 1b): `forget` + outbox cleanup, `doctor` replication check, 3 tests, same tier and outcome.

Windows verification (2026-10-06, kubert, Windows 11, rustc 1.98.1): `cargo fmt --check`, `cargo build
--workspace`, `cargo test --workspace` and `cargo clippy --workspace --all-targets --all-features -- -D
warnings` all pass, including the capture/OCR/daemon crates. Real end to end with the actual recorder
(WGC capture, Windows OCR, `idle_after_secs` raised so an unattended box still records): 6 screens
recorded, sealed, imported into a second data folder, a repeat import was a no-op, and `search zebra`
on the replica returned OCR snippets. Finding: with default settings an unattended box records
only `recorder_start`/`idle_start`/`recorder_stop` after 5 minutes of no input, as designed.

**Not yet adversarially reviewed** — owed an Opus or Astra pass before release, aimed at: import of
hostile segments (path/identity handling, resource limits), the sealing selection under clock
changes, crash windows between publish and watermark, and the refactored shared insert helpers.
Not run on Windows. Pre-existing and untouched: `cargo check --workspace` fails on Linux (17
errors from Windows-only dependencies) and `rsrewind-cli` has two dead-code warnings on non-Windows.

### 2026-10-06 — History facade and the Iced + wgpu UI

- **Routing:** single implementing agent, decision by the maintainer: Rust only, Iced chrome, custom
  wgpu viewport (supersedes the WinUI 3 plan; ARCHITECTURE.md "Why Iced + wgpu").
- **Facade first, test-driven.** `rsrewind-query` lost its `rsrewind-storage` dependency
  (`SCHEMA_VERSION`, media path resolution moved to core); `ui_boundary.rs` enforces the UI graph via
  `cargo metadata`. `History` merges local + replica stores with a total cross-source cursor
  `(started_at, source, event_id)`; 10 facade tests over fixtures built only with the real
  record/export/import path, with deliberately colliding timestamps and row ids. Mutation-checked:
  five mutants (cursor projection x2, per-source detail lookup, replica identity check, core cursor
  order) each killed; one mutant made the paging test spin forever, so the test gained a guard.
- **UI.** Pure, unit-tested modules (`timeline::model` layout/camera/culling/hit-testing,
  `timeline::cache` byte-bounded LRU, `thumb` box-filter downscale, worker coalescing/queue) are
  testable on Linux with plain `rustc --test`; the iced/wgpu crate itself is built, clippy'd
  (`-D warnings`) and tested (22 tests) on kubert.
- **Visual verification** on kubert with synthetic history (3 sources x 150 moments), driven by a
  no-password scheduled task in the logged-on session; screenshots captured only the rsRewind
  window's client rectangle (PrintWindow returns black for wgpu's flip-model swapchain, so
  CopyFromScreen with the window in front). Search, cue, wheel and drag scrubbing, keyboard step and
  source filter all exercised; the process stayed alive throughout (~175 MB working set).
  `rsrewind ui` returns in ~350 ms leaving one separate window process. Fixed from screenshots:
  clipped transport row, overlapping lane labels, unused space under the floor; dropped thumbnail
  requests are now retried. Not verified: real recorded history, multi-monitor, light mode, DPI
  other than 125 %.

### 2026-10-08 — Platform seam (Linux port, step 1)

- **Routing:** Opus implementer (privacy-sensitive capture path and thread pipeline, STD-001), on
  branch `feat/platform-seam`; board motion `rsrewind-linux-wayland-port` provisional answers
  honoured (fail closed without `privacy.unenforced_ok`, persistent "NOT enforced" badge in
  `status`/`doctor`, no `window_titles` claim, no network code, control in SQLite). No Linux
  capture/OCR yet.
- **What changed:** `rsrewind-daemon/src/platform.rs` traits (frame source, capture backend,
  screen context with `Capabilities`, idle clock, clock, lifecycle/single instance, OCR backend);
  recorder/persist/OCR loops un-gated; Windows adapters in `windows_platform.rs`;
  `Capabilities`/`SessionCapabilities` and `privacy.unenforced_ok` in core; per-session
  capabilities in `settings` and export narrowing in storage; CLI badge. No schema change.
- **Tests:** 11 tick-level + 3 end-to-end recorder tests on deterministic fakes (plus one ignored
  test pinning F9), 2 storage tests, 1 CLI test. Mutation-checked: 11 recorder mutants killed, 2
  survived and documented (`docs/remediation-status.md`), 1 storage mutant killed. Building the
  end-to-end test found that on the fake clock the capture loop outruns the real persist thread
  and drops jobs on the 4-deep queue (correct behaviour, but it made the run
  scheduling-dependent); that test uses a deeper queue via `run_with_queue`.
- **Windows verification (kubert, rustc 1.98.1):** `cargo fmt --check`, `build --workspace`,
  `test --workspace` (daemon 21 passed + 1 ignored, storage 63, cli 12+1+3, ui 22, ...) and
  `clippy --workspace --all-targets --all-features -D warnings` all green. Real recorder smoke on a
  throwaway data dir with `idle_after_secs = 86400`: 4 screens, 63 OCR lines, `recent`/`search
  platypus` find the Notepad text, `export --settle-minutes 1` sealed 6 events / 4 states, import
  into a second root, `search platypus` on the replica finds it. `status`/`doctor` output carried
  no new lines (rules enforced). All data, logs and tasks deleted afterwards.
- **Harness finding:** piping `rsrewind start` through `cmd /c ... | Out-File` hangs until the
  daemon exits, because the detached daemon inherits the pipe handle; redirect `start` to a file.
- **Linux:** core, segment, storage, query, capture (portable part), daemon and cli build, test
  and clippy clean; the OCR and UI crates are not built there (Windows-only dependencies / not
  needed).

### 2026-10-15 — macOS records nothing while showing "Recording" (issue #33)

- **Routing:** Opus implementer (privacy decision path, FFI), branch `fix/macos-silent-no-record`.
  No Mac available: Windows dev box only. Next: adversarial review of the diff, then macOS CI and a
  real-Mac trial by the owner.
- **Diagnosis (by reading):** `rs_capture_windows` returned nil for the whole list if any on-screen
  window lacked `kCGWindowName`, a resolvable `NSRunningApplication`/executable or an integer layer;
  the recorder then excluded every monitor (`unknown:window-list`) every tick, visible only at debug
  level. `rs_capture_idle` went unknown for any unresolvable window owner (or a loginwindow window),
  and `rs_capture_frame` required it before and after each capture. SCK errors were dropped.
- **What changed:** the Swift bridge emits raw facts (JSON) and failure codes; the policy moved to
  portable Rust (`rsrewind-capture/src/macos_facts.rs`): odd windows kept, owner-name fallback and
  dual-name rule matching, fail closed on withheld titles (title rules + no titled regular-app
  window) and on ownerless windows (application rules); session gating moved to Rust. A debounced
  saving-health signal (`rsrewind-daemon/src/health.rs`) is published through the heartbeat's
  counter map (no migration) and shown by `status`, `status --json` (`not_saving`), `doctor`, the
  window chip and the tray. macOS doctor names each failing condition and takes one real test frame.
- **Privacy decision flagged for the owner:** title rules cannot match an untitled Mac window; the
  chosen safeguard and the rejected stricter alternative are in `docs/macos.md`.
- **Verification:** Windows only, with a GNU toolchain (rustc 1.99.1 `x86_64-pc-windows-gnu`,
  WinLibs gcc 16.2) installed for the session because the box had none: `cargo fmt --check`,
  `clippy --workspace --all-targets --all-features -D warnings` and `test --workspace` green. New
  tests: 16 classifier, 5 health, 4 tick-level, 1 end-to-end heartbeat, 1 CLI, 1 UI, 1 tray. Not
  compiled: `macos.swift`, `macos.rs`, `macos_platform.rs`, doctor's macOS block, tray `macos.rs`.
  No mutation testing this round.

### 2026-10-16 — Issue #33, review round 2

- **Routing:** Sonnet adversarial review of the round-1 diff; findings adjudicated by the
  orchestrator; Opus implementer for the fixes. Worked in a separate worktree on
  `fix/macos-silent-no-record-r2` (stacked on `d2e9604`) because the session's directory moved to
  another branch's worktree; the round-1 branch needs a fast-forward to it.
- **Accepted and fixed:** (1, high) windows with missing/unparseable/non-finite bounds were skipped,
  i.e. fail-open: now `bounds-unknown` makes the list unknown, only valid zero-area windows are
  skipped. (2) the titles-unavailable evidence accepted the separate `rsrewind ui` process: every
  process running the rsRewind executable is now excluded, as are unresolved owners. (3) the health
  warning logged the window fault text, and KWin builds it from serde_json errors that quote values
  (titles): logs now carry only the condition name and counts; KWin uses a sanitized summary.
  Reproduced first: the new log-capture test showed `"Bank - Account 12345"` at warn before the fix.
  (4) the `window_titles` capability is kept (owner decision) but the gap is visible:
  `untitled_app_window_ticks`, a `status` line, a doctor warning; docs no longer overstate
  enforcement and list the export tag. (5) an unidentified window covering >= 90 % of a display (or
  with unreadable bounds) makes the session unknown; reliance on `CGSSessionScreenIsLocked`
  documented. (6) Swift frame reasons are named constants checked against Rust by a test that reads
  `macos.swift` (mutation-checked: changing a constant and reintroducing a bare literal both failed
  it); every Swift `"error"` code is checked to be known to Rust; `rs_capture_monitors` returns
  `bad-display-geometry` instead of trapping on a zero-width display.
- **Declined (orchestrator):** redesigning the 15 s ScreenCaptureKit wait (doctor now says
  "ScreenCaptureKit timed out"; docs ask the owner to watch for it); per-owner title evidence
  (documented follow-up).
- **Verification:** Windows, GNU toolchain as in round 1: `cargo fmt --check`, `clippy --workspace
  --all-targets --all-features -D warnings`, `cargo test --workspace` (408 passed, 0 failed, 2
  ignored). Still not compiled: `macos.swift`, `capture/src/macos.rs`, `daemon/src/macos_platform.rs`,
  doctor's macOS block, tray `macos.rs`; `kwin.rs` and its new test (Linux-only) also not compiled
  here.

### 2026-10-16 — Road to 1.0: reliability, privacy honesty, GIF export, platform parity

- **Routing:** one Opus session as orchestrator and implementer (persist thread and health are
  concurrency and privacy-adjacent: Opus tier per the table), branch `hardening/road-to-1.0`, on the
  maintainer's Windows 11 box with the GNU toolchain. The installed, running v0.1.2 recorder and its
  data folder were only inspected read-only (size, layout, ACL, `config.toml`). **No independent
  adversarial review** of this round yet; it is owed one (Sonnet or Astra), aimed at the persist
  streak/retry logic and the doc corrections.
- **Baseline first:** `cargo fmt --check` and `cargo test --workspace` on `main` (e098329): 408
  passed, 0 failed, 2 ignored.
- **Found and fixed (reproduced first):** (1, high) after `forget` (or retention) deleted the
  application/window rows of the app still in front, the persist thread kept its cached ids and
  every later moment of that app failed with `ContextMissing` until restart, leaving invisible
  files and rows. New end-to-end test red on `main` (`persist_errors` = 2, expected 0), green after.
  (2, high) a failing disk read as "Recording": the capture loop counted a queued frame as saved,
  and an unchanged screen was never offered again. Now a `persist_failing` gauge feeds a
  `storage_failing` health, screens are re-offered while it lasts, and the warning is logged once
  per streak. The end-to-end test replaces `media/` with a file mid-run; with the retry removed
  (mutant) it shows exactly the old behaviour (`persist_failing` 1, health "saving"). (3) Windows
  idle failure reported "active" (F4, open since 2026-10-01): now unknown, i.e. do not record.
  (4) Windows `rsrewind --data-dir X stop` set the session-wide stop event and so stopped the real
  recorder: now it requires a live heartbeat in X. **Not run red on purpose** (it would have
  stopped the installed recorder); the new test only discriminates where another recorder runs.
  (5) `doctor` free-space check was Windows-only: added `df -Pk` for Unix (parser unit-tested; the
  call was not compiled here) and a storage-footprint line against `max_size_gb`.
- **Docs that said something untrue, corrected:** PRIVACY.md said MCP logs the request id (it logs a
  server call number); PRIVACY.md, `docs/macos.md` and `CLAUDE.md` said Mac exports carry the
  `window_titles` tag (exports off Windows carry no tags, `replicate.rs`); a `backups\recall` path in
  PRIVACY.md had been mangled into a line break. Added what was true but unsaid (soft cap and what
  it does not count, custom Windows data folders keep their parent's ACL, Time Machine copies the
  history, assistants with file access bypass MCP limits, no password/OTP detection).
- **Tests added and graded:** GIF export (orientation/colour, letterboxing across monitor shapes,
  odd and extreme sizes, empty/one/300/301 selections, size limits by monitor shape) and a shared
  storage-encode/query-decode orientation test. Mutation-checked: flipping rows and swapping R/B in
  `letterbox` each killed by the new GIF tests and by none of the old ones; reversing rows in
  `encode_webp` killed by the orientation test and by none of storage's 69 tests. Both persist
  fixes mutation-checked as above. Graded weak: the Windows idle change (no test can make
  `GetLastInputInfo` fail) and the `stop` test (see above).
- **Flaky tests (fixed 2026-10-19, after the session resumed):** `a_window_fault_message_never_reaches_a_log_line`
  failed about 1 run in 6 under parallel runs (its scoped `tracing` subscriber missed lines while
  other threads logged from the same callsites; a rebuild of the interest cache and a warm-up did
  not help) and now uses one global subscriber writing to a per-thread buffer. This round's disk-full
  test was also flaky (a fixed 50 ms wait, and a possible duplicate re-offer): it now waits for the
  recovered picture and allows one duplicate. 0 failures in 40 consecutive daemon runs.
- **Deliverables:** the 1.0 bar and pilot checklist (`ROADMAP.md`), `docs/platform-parity.md`.
- **Verification after:** on Windows, `cargo fmt --check` clean, `cargo clippy --workspace
  --all-targets --all-features -D warnings` clean, `cargo test --workspace` 418 passed, 0 failed, 2
  ignored (2026-10-16; re-run on the final commit 2026-10-19). `scripts/check-docs.sh` could not
  finish here: its XML check needs Python, which this box lacks. Not compiled: every `cfg(target_os = "macos")` and
  `cfg(target_os = "linux")` path, including the new Unix `free_bytes`.

### 2026-10-19 — Road to 1.0: astra review round

- **Routing:** the review owed by the round above. Astra (Codex `gpt-6-astra`, high effort) did a
  static adversarial review of the branch diff (no commands or tests run); verdict "ship after
  fixes", test quality graded B−. Findings adjudicated per STD-001 ("a finding can be right about
  the problem and wrong about the fix") by an Opus session that reproduced each one before
  choosing and making the fix, on the maintainer's Windows box (GNU toolchain). Cost: Astra's
  tokens and cost were not reported to this session (unknown); the Opus session's were not
  measured either. The installed, running 0.1.2 recorder and its data folder were not touched:
  every new test uses temp folders and stop-event names no real process can have.
- **(1, high) Real.** The re-offer of unsaved screens hung on one global "failed since anything was
  last written" streak, so monitor A's successful extension after monitor B's failed picture reset
  it before the capture loop looked, and B's unchanged screen was never offered again. Reproduced
  with a tick-level test that feeds the jobs to a real persist loop in a forced order (red:
  `["extend DISPLAY1", "extend DISPLAY2"]`, expected B's picture re-offered). Fix (ours, close to
  astra's): the persist thread marks the *monitor* (failed or fenced picture, extension whose
  picture is missing or was deleted) in a set shared with the capture loop; only the capture loop
  taking it, or that monitor's own saved picture, clears it. The streak now only drives health.
  Side effect, intended: a static screen after `forget` or retention is offered again (closes
  remediation F5's open item); PRIVACY.md now says recording goes on after `forget`.
- **(2, high) Real.** A fenced picture's failed `remove_file` was ignored and the job treated as an
  expected drop. Reproduced with an injected refused delete (red: `persist_errors` 0, file left).
  Fix: a failed delete counts as a persist error, is logged, and is retried before every later job
  and at shutdown; doctor's orphan listing remains the backstop. CHANGELOG/PRIVACY say exactly that.
- **(3, medium) Real, fixed narrower than astra's proposal.** Windows `stop` checked the folder's
  heartbeat and then set a per-session event; a recorder started in between, for any folder, got
  the signal. Not run red against the old code: the old event name is the one the installed
  recorder listens on. Fix: the event is named for the recorder's pid (`Local\rsRewind.Stop.<pid>`)
  and `stop` signals the pid from the heartbeat, so an exited recorder's stop reaches no one. Unit
  test with impossible pids; mutation-checked (one shared name instead of per-pid: red). A 0.1.2
  recorder is still reached through the old per-session event, only while the heartbeat's pid runs.
  What remains (in CHANGELOG): pid reuse in that instant, or after a crash within 20 s while a 0.1.2
  recorder runs; an old `rsrewind stop` cannot stop a new recorder.
- **(4, medium) Real.** `wait_for_states` synchronised on the row insert, before the observation,
  the app/window rows and the gauge. Shown with a 300 ms pause injected after the insert: the old
  disk-full test failed, and the old forget test passed even with the `ContextMissing` fix removed
  (it no longer exercised it). Fix: hooks wait until the persist thread has handled every queued
  job (queued/handled counts); the disk-full test now asserts the exact outcome (no duplicate
  allowed) and the forget test that the observation existed before the forget. Both pass under the
  same injected pause; the forget test then fails if the fix is removed.
- **(5, low) Real.** `df` output was parsed by its English header under the user's locale. Fix:
  `LC_ALL=C` on the subprocess; a test checks the command's environment (red without it). Not
  observed live: this box's `df` has no translations. The Unix call itself is still not compiled
  here.
- **Rejected:** none. The review's remark that the media-as-file trick tests media failure, not
  real volume exhaustion, stands (documented in the test); a real full-disk drill is on the 1.0 bar.
- **Verification:** `cargo fmt --check` and `cargo clippy --workspace --all-targets --all-features
  -D warnings` clean; `cargo test --workspace` 424 passed, 0 failed, 2 ignored; the daemon tests 30
  consecutive runs and 60 runs four at a time with no failure.

### 2026-10-19 — Road to 1.0: astra re-review of the fixes

- **Routing:** Astra re-reviewed the five fix commits (static). Findings 1, 2, 4 and 5 resolved;
  one remained, adjudicated and fixed by the same Opus session.
- **(Medium) Real.** The automatic fallback to the 0.1.2 per-session stop event kept the original
  check-then-signal race without any pid reuse (0.1.2 recorder A passes both checks, exits, 0.1.2
  recorder B starts for another folder and gets the stop), and the CHANGELOG named pid reuse as the
  only residue. Also real: a crashed run's fresh heartbeat plus a reused pid named the wrong process.
  Reproduced on the CLI path: the decision was extracted into `stop_target::stop_recorder` over a
  `StopPort` (behaviour unchanged), and a fake session that swaps recorders between the last check
  and the signal failed ("stop for folder A stopped the recorder for folder B"). Not run against
  the real per-session event: the installed 0.1.2 recorder listens on it.
- **Fix:** each run picks a random 64-bit stop token, publishes it in the heartbeat (`stop_token`)
  and creates `Local\rsRewind.Stop.<token>` (refusing a name that already exists); `stop` signals
  exactly that event, so an exited or crashed run reaches no one, whatever pids do. The automatic
  legacy fallback is gone: for a heartbeat without a token, `stop` sends nothing and names the
  opt-in `stop --legacy-session`, documented as reaching whichever 0.1.2 recorder runs in the
  session. Checked first: the installer has no stop step (MSI MajorUpgrade only) and the tray's
  Stop/Quit run this version's `stop`; CHANGELOG says they do not stop a 0.1.2 recorder left
  running across an upgrade. Tests: five `stop_target` cases (own recorder, legacy replaced, current
  replaced, stale heartbeat with a reused pid, legacy with the flag), `win.rs` token test, an
  end-to-end `stop_scope` test (gone run and legacy heartbeat signal nothing), and the fake run's
  heartbeat carries its token. CHANGELOG, ARCHITECTURE, platform-parity and `docs/cli.md` state the
  new guarantee.
- **Verification:** see the commit; fmt, clippy `-D warnings` and `cargo test --workspace` green,
  daemon and CLI stop tests looped.

### 2026-12-05 — Display opt-out and Intel Mac preview

All active displays are included by default. A recorder restart applies exact OS display IDs from
`capture.excluded_displays`. The recorder skips opted-out displays before opening a capture source.
Doctor reports the selection and probes only included displays. Sol implemented the doctor checks.
Astra independently reviewed capture and diagnostic boundaries and updated the UI health label. The
review found two issues that changed the patch: a recycled capture handle could target another
display, and focused-window attribution could borrow a title from an excluded display. Native
identity checks and a focused-window regression cover those cases.

The Intel bundle uses the normal ad-hoc signing and disk-image scripts with a filename derived
from the built executable's architecture. Third-party notices were generated with cargo-about
0.8.4 for `x86_64-apple-darwin`. Physical multi-display capture still requires a signed-in test
with the macOS Screen Recording grant.

### 2026-12-05 — Timeline ranges and animated GIF copy

Sol implemented Shift-drag range selection, queued copy while the history worker loads the range,
and native macOS GIF clipboard output. Windows and Linux retain still-image copy and GIF file
export. Astra independently reviewed the diff and found that a delayed encode could overwrite text
copied in the meantime. Each macOS copy now records the pasteboard change count when the request
is accepted, including a request queued for a range. The GIF writer checks the count immediately
before claiming the pasteboard. AppKit exposes the check and claim as separate calls.

Regression coverage includes forward and reverse selection, ordinary scrubbing, queued copy and
clear, the text-focus guard, GIF timing and size limits, native GIF bytes read from a private
pasteboard, and preservation of newer text on that private pasteboard.

Intel Mac verification passed 73 UI tests in the workspace sandbox, including a WebM encode with
the installed FFmpeg's x265 library path supplied for the test. The sandbox blocks AppKit pasteboard
access. Both native tests passed when the same test binary ran with desktop access and only the
private-pasteboard tests selected. Formatting, diff whitespace and the docs and site checks passed.

## 2026-12-27–28 · Local support replay candidate

Astra coordinated against 2150e985. The shared contract fixed inclusive observation coverage, full display identities per source, independent consent and synthetic-only verification before integration. These roles follow the owner's requested team. Per-agent billing and exact token totals were unavailable.

| Work | Owner | Outcome |
| --- | --- | --- |
| Coverage, worker, MCP and offline feed proof | Sol (gpt-6.2-sol) | Tested exact boundaries, static spans with a busy second display, crops, direct denial and interrupted simulated upgrades. |
| Config editor, Settings, three-display fixture and site | Luna (gpt-6-luna) | Checked stale edits, image scope, desktop and phone pages. |
| Conversation protocol, adapter and Mac window protection | Additional Sol | Separate opt-in, read-only helper, expiring responses, consent checks and synthetic fixture. |
| Viewer integration, navigation, crops, persistence gaps and validation | Astra | Corrected stale results and capture failures. Fixed the fixture to print visual state IDs after pause markers. |
| Independent boundary and release review | Separate Astra reviewers (gpt-6.3-astra and a fresh review session) | Challenged revocation, permissions, startup state and publisher trust. Rechecked login detection and the stale display map fix after an identical-monitor swap was identified. |

Linux workspace build, formatting and strict Clippy passed. Tests passed 464 with two ignored, including an existing dropped-candidate limitation and a separate Tesseract fixture. The populated viewer test caught a stale synthetic speech selection after Live advanced. Note context now requires an exact aligned cue and handles overlapping turns without guessing. The synthetic viewer ran on an Intel Mac across two 1× displays and a 2× panel. Real privacy transitions, mixed-version upgrades, trusted distribution and paired bundle navigation still require dedicated validation. A cross-family reviewer was unavailable. This entry records a candidate review only.
