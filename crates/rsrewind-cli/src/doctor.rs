//! `rsrewind doctor`: every check reports ok / warn / fail with one plain sentence.

use anyhow::Result;
use rsrewind_core::{Config, DataDir, MonitorInfo, Timestamp};
use rsrewind_storage::{MIGRATIONS, SCHEMA_VERSION, StorageError, Store};
use serde::Serialize;
use std::process::ExitCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub level: Level,
    pub detail: String,
}

fn check(name: &'static str, level: Level, detail: impl Into<String>) -> Check {
    Check {
        name,
        level,
        detail: detail.into(),
    }
}

fn display_check(
    info: &MonitorInfo,
    config: Option<&Config>,
    probe: impl FnOnce() -> (Level, String),
) -> Check {
    let (level, state, detail) = match config {
        None => (
            Level::Warn,
            "unknown",
            "config unavailable; probe skipped".into(),
        ),
        Some(config) if !config.capture.includes_display(&info.device_name) => {
            (Level::Ok, "excluded", "probe skipped".into())
        }
        Some(_) => {
            let (level, detail) = probe();
            (level, "included", detail)
        }
    };
    check(
        "display",
        level,
        format!(
            "{} ({}x{}): {state}, {detail}",
            info.device_name, info.width, info.height
        ),
    )
}

pub fn run(data: &DataDir, json: bool) -> Result<ExitCode> {
    let checks = collect(data);
    let worst = checks
        .iter()
        .map(|c| c.level)
        .max_by_key(|l| match l {
            Level::Ok => 0,
            Level::Warn => 1,
            Level::Fail => 2,
        })
        .unwrap_or(Level::Ok);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "result": worst, "checks": checks })
            )?
        );
    } else {
        for c in &checks {
            let tag = match c.level {
                Level::Ok => "[ ok ]",
                Level::Warn => "[warn]",
                Level::Fail => "[FAIL]",
            };
            println!("{tag} {:<14} {}", c.name, c.detail);
        }
    }
    Ok(match worst {
        Level::Fail => ExitCode::FAILURE,
        _ => ExitCode::SUCCESS,
    })
}

fn collect(data: &DataDir) -> Vec<Check> {
    let mut checks = Vec::new();

    // Data folder
    let probe = data.root().join(".rsrewind-doctor-probe");
    match data
        .ensure()
        .map_err(|e| e.to_string())
        .and_then(|()| std::fs::write(&probe, b"ok").map_err(|e| e.to_string()))
    {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            checks.push(check(
                "data folder",
                Level::Ok,
                data.root().display().to_string(),
            ));
        }
        Err(error) => checks.push(check(
            "data folder",
            Level::Fail,
            format!("{} is not writable: {error}", data.root().display()),
        )),
    }

    // Configuration
    let config = match Config::load_or_default(&data.config_file()) {
        Ok(config) => {
            checks.push(check(
                "config",
                Level::Ok,
                if data.config_file().exists() {
                    data.config_file().display().to_string()
                } else {
                    "no config.toml yet; defaults apply".into()
                },
            ));
            Some(config)
        }
        Err(error) => {
            checks.push(check("config", Level::Fail, error.to_string()));
            None
        }
    };

    // Database
    let store = match Store::open_existing(data) {
        Ok(store) => Some(store),
        Err(StorageError::DatabaseMissing(_)) => {
            checks.push(check(
                "database",
                Level::Warn,
                "no database yet; it is created when recording starts",
            ));
            None
        }
        Err(StorageError::SchemaTooNew { found, supported }) => {
            checks.push(check(
                "database",
                Level::Fail,
                format!("made by a newer rsRewind (schema {found}, this build knows {supported}); upgrade rsRewind"),
            ));
            None
        }
        Err(error) => {
            checks.push(check("database", Level::Fail, error.to_string()));
            None
        }
    };
    if let Some(store) = &store {
        checks.push(replication_check(data, store, config.as_ref()));
        // Only ever a warning line: where the rules are enforced, doctor's output is unchanged.
        if let Some(why) = crate::privacy_unenforced(store) {
            checks.push(check(
                "privacy",
                Level::Warn,
                format!(
                    "privacy rules NOT enforced in the latest recording session: {why}; it ran \
                     because privacy.unenforced_ok = true"
                ),
            ));
        }
    }
    if let Some(store) = &store {
        match store.integrity_check() {
            Ok(problems) if problems.is_empty() => checks.push(check(
                "database",
                Level::Ok,
                format!(
                    "integrity ok, schema v{} of {} known migration(s)",
                    store.schema_version().unwrap_or(0),
                    MIGRATIONS.len()
                ),
            )),
            Ok(problems) => checks.push(check(
                "database",
                Level::Fail,
                format!("integrity check reported: {}", problems.join("; ")),
            )),
            Err(error) => checks.push(check("database", Level::Fail, error.to_string())),
        }
        debug_assert!(SCHEMA_VERSION as usize >= MIGRATIONS.len());

        match store.find_orphans(20) {
            Ok(report) => {
                let missing = report.rows_missing_file.len() + report.rows_invalid_path.len();
                let stray = report.files_without_row.len();
                let level = if missing > 0 { Level::Warn } else { Level::Ok };
                checks.push(check(
                    "media",
                    level,
                    match (missing, stray) {
                        (0, 0) => "every stored screen has its image, and no stray files".to_string(),
                        _ => format!("{missing} stored screen(s) missing an image, {stray} stray file(s) (first 20 checked)"),
                    },
                ));
            }
            Err(error) => checks.push(check("media", Level::Warn, error.to_string())),
        }
        if let Some(config) = &config {
            checks.push(storage_check(store, config));
        }
    }

    // Disk space (every platform: a full disk stops saving, see the "saving" check)
    match free_bytes(data.root()) {
        Some(free) => {
            let level = if free < 2 << 30 {
                Level::Fail
            } else if free < 10 << 30 {
                Level::Warn
            } else {
                Level::Ok
            };
            checks.push(check(
                "disk space",
                level,
                format!("{} free on the data drive", crate::human_bytes(free)),
            ));
        }
        None => checks.push(check(
            "disk space",
            Level::Warn,
            "could not read free space",
        )),
    }

    // Capture
    #[cfg(windows)]
    {
        let _ = rsrewind_capture::enable_dpi_awareness();
        match rsrewind_capture::monitors() {
            Ok(monitors) if monitors.is_empty() => {
                checks.push(check("capture", Level::Fail, "Windows reports no displays"))
            }
            Ok(monitors) => checks.extend(monitors.into_iter().map(|(handle, info)| {
                display_check(&info, config.as_ref(), || {
                    // Starting the session checks the WGC path without reading or storing a frame.
                    match rsrewind_capture::MonitorCapturer::new(handle, &info.device_name) {
                        Ok(_) => (Level::Ok, "Windows.Graphics.Capture session started".into()),
                        Err(error) => (
                            Level::Fail,
                            format!("Windows.Graphics.Capture failed: {error}"),
                        ),
                    }
                })
            })),
            Err(error) => checks.push(check("capture", Level::Fail, error.to_string())),
        }
    }

    #[cfg(target_os = "macos")]
    checks.extend(macos_checks(config.as_ref()));

    #[cfg(target_os = "linux")]
    checks.extend(linux_display_checks(config.as_ref()));

    // OCR
    #[cfg(windows)]
    if let Some(config) = &config {
        if !config.ocr.enabled {
            checks.push(check(
                "ocr",
                Level::Warn,
                "OCR is turned off in config.toml; search will find nothing new",
            ));
        } else {
            let language = Some(config.ocr.language.as_str()).filter(|l| !l.trim().is_empty());
            match rsrewind_ocr::OcrEngine::new(language) {
                Ok(_) => checks.push(check(
                    "ocr",
                    Level::Ok,
                    format!(
                        "Windows OCR ready; languages installed: {}",
                        rsrewind_ocr::OcrEngine::available_languages().join(", ")
                    ),
                )),
                Err(error) => checks.push(check("ocr", Level::Fail, error.to_string())),
            }
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(config) = &config {
        if !config.ocr.enabled {
            checks.push(check(
                "ocr",
                Level::Warn,
                "OCR is turned off; search will find nothing new",
            ));
        } else {
            let language = Some(config.ocr.language.as_str()).filter(|l| !l.trim().is_empty());
            match rsrewind_ocr::VisionEngine::new(language) {
                Ok(_) => checks.push(check(
                    "ocr",
                    Level::Ok,
                    "Apple Vision OCR is available on device",
                )),
                Err(_) => checks.push(check(
                    "ocr",
                    Level::Fail,
                    "Apple Vision OCR initialization failed",
                )),
            }
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(config) = &config {
        let language = Some(config.ocr.language.as_str()).filter(|l| !l.trim().is_empty());
        match rsrewind_ocr::TesseractEngine::new(language) {
            Ok(engine) => checks.push(check(
                "ocr",
                Level::Ok,
                format!("Tesseract ready (language {})", engine.language()),
            )),
            Err(message) => checks.push(check(
                "ocr",
                Level::Warn,
                format!("no text recognition yet: {message}; recorded moments wait until then"),
            )),
        }
    }

    // Privacy
    if let Some(config) = &config {
        let rules =
            config.privacy.excluded_processes.len() + config.privacy.excluded_title_patterns.len();
        checks.push(check(
            "privacy",
            if rules == 0 { Level::Warn } else { Level::Ok },
            if rules == 0 {
                "no exclusion rules: every window, including password managers, can be recorded"
                    .to_string()
            } else {
                format!(
                    "{} application and {} window-title exclusion(s)",
                    config.privacy.excluded_processes.len(),
                    config.privacy.excluded_title_patterns.len()
                )
            },
        ));
    }

    // Recorder and backlog
    if let Some(store) = &store {
        let now = Timestamp::now();
        match store.read_status() {
            Ok(Some(status)) => {
                let age = now.as_millis() - status.heartbeat_at.as_millis();
                let running = age < 20_000 && status.state != rsrewind_core::CaptureState::Stopped;
                checks.push(check(
                    "recorder",
                    if running { Level::Ok } else { Level::Warn },
                    if running {
                        format!(
                            "running (pid {}), last heartbeat {}s ago",
                            status.pid,
                            age / 1000
                        )
                    } else {
                        format!("not running; last seen {}", status.heartbeat_at)
                    },
                ));
                if running {
                    checks.extend(saving_check(&status.counters));
                    if let Some(ticks) = status
                        .counters
                        .get("untitled_app_window_ticks")
                        .filter(|t| **t > 0)
                    {
                        checks.push(check(
                            "title rules",
                            Level::Warn,
                            format!(
                                "on {ticks} recorded tick(s) application windows reported no \
                                 title, so window-title exclusion rules could not match them \
                                 (application rules still did). Exported history still claims \
                                 window titles. An open decision: see docs/macos.md"
                            ),
                        ));
                    }
                }
            }
            Ok(None) => checks.push(check("recorder", Level::Warn, "has never run")),
            Err(error) => checks.push(check("recorder", Level::Warn, error.to_string())),
        }
        if let Ok(stats) = store.stats() {
            checks.push(check(
                "ocr backlog",
                if stats.pending_ocr > 500 {
                    Level::Warn
                } else {
                    Level::Ok
                },
                format!("{} waiting, {} failed", stats.pending_ocr, stats.failed_ocr),
            ));
        }
    }

    checks
}

/// Screen Recording, per-display probes, window context and session state. Test frames are dropped
/// immediately and never printed or stored.
#[cfg(target_os = "macos")]
fn macos_checks(config: Option<&Config>) -> Vec<Check> {
    use rsrewind_capture::macos;
    use rsrewind_capture::macos_facts::{RuleNeeds, SessionUnknown, classify_session};
    const TERMINAL_HINT: &str = "If you ran doctor from Terminal, macOS judged Terminal's permission, \
        not rsRewind.app's; the recorder started by the app or at login is judged separately.";
    let mut checks = Vec::new();
    // Without a readable config, judge as if both kinds of rule exist (the stricter answer).
    let needs = config.map_or(
        RuleNeeds {
            process_rules: true,
            title_rules: true,
        },
        |c| RuleNeeds::of(&c.privacy),
    );

    let permission = macos::screen_recording_permission(false);
    if !permission {
        checks.push(check(
            "capture",
            Level::Fail,
            format!(
                "Screen Recording is not granted to this process: grant rsRewind Screen & System \
                 Audio Recording in System Settings → Privacy & Security, then restart the app. \
                 {TERMINAL_HINT}"
            ),
        ));
    }
    match macos::monitors() {
        Ok(displays) if displays.is_empty() => {
            checks.push(check("capture", Level::Fail, "macOS reports no displays"));
        }
        Ok(displays) => checks.extend(displays.into_iter().map(|display| {
            display_check(&display.info, config, || {
                if !permission {
                    return (Level::Warn, "probe skipped without Screen Recording permission".into());
                }
                // A grant can belong to another code identity. Taking a frame exercises capture.
                match macos::capture(display.id, &display.info.device_name) {
                    Ok(_) => (
                        Level::Ok,
                        "Screen Recording granted; test frame captured and discarded".into(),
                    ),
                    Err(error) => (
                        Level::Fail,
                        format!(
                            "Screen Recording reported granted, but the test frame failed: {error}. \
                             If permission looks granted, macOS may \
                             tie it to a different build of the ad-hoc-signed app: remove rsRewind \
                             from the Screen Recording list, add it again and restart it. \
                             {TERMINAL_HINT}"
                        ),
                    ),
                }
            })
        })),
        Err(error) => checks.push(check("capture", Level::Fail, error)),
    }
    if permission {
        match macos::window_list(needs) {
            Ok(list) => {
                let s = list.stats;
                let mut detail = format!(
                    "{} on-screen window(s) of {} listed: {} untitled, {} named by their owner \
                     (process not resolvable), {} with no owner, {} without a layer, {} of zero \
                     size skipped",
                    s.on_screen,
                    s.listed,
                    s.untitled,
                    s.owner_fallback,
                    s.owner_unknown,
                    s.layer_unknown,
                    s.zero_area
                );
                let level = if needs.title_rules && s.untitled_regular > 0 {
                    detail.push_str(&format!(
                        "; {} application window(s) report no title, so window-title exclusion \
                         rules cannot match them (application rules still do; an open decision, \
                         see docs/macos.md)",
                        s.untitled_regular
                    ));
                    Level::Warn
                } else {
                    Level::Ok
                };
                checks.push(check("window context", level, detail));
            }
            Err(error) => checks.push(check(
                "window context",
                Level::Fail,
                format!("{error}; nothing is recorded while this lasts"),
            )),
        }
    }

    match macos::session_facts().map(|facts| {
        let idle = classify_session(&facts);
        (facts, idle)
    }) {
        Ok((facts, Ok(ms))) => checks.push(check(
            "idle/session",
            Level::Ok,
            format!(
                "session active on the console; last input {}s ago; {} window owner(s) not \
                 resolvable (tolerated)",
                ms / 1000,
                facts.unresolved_owners
            ),
        )),
        Ok((facts, Err(why))) => {
            let shapes = if matches!(why, SessionUnknown::LoginWindowVisible { .. }) {
                let list: Vec<String> = facts
                    .loginwindow
                    .iter()
                    .map(|w| {
                        format!(
                            "layer {} alpha {} {}x{}",
                            w.layer.map_or("?".into(), |l| l.to_string()),
                            w.alpha.map_or("?".into(), |a| format!("{a:.2}")),
                            w.width.map_or(0.0, |v| v.round()),
                            w.height.map_or(0.0, |v| v.round()),
                        )
                    })
                    .collect();
                format!(" [loginwindow windows: {}]", list.join("; "))
            } else {
                String::new()
            };
            checks.push(check(
                "idle/session",
                Level::Warn,
                format!("{why}{shapes}; nothing is recorded while this lasts"),
            ));
        }
        Err(why) => checks.push(check(
            "idle/session",
            Level::Fail,
            format!("{why}; nothing is recorded while this lasts"),
        )),
    }
    checks
}

#[cfg(target_os = "linux")]
fn linux_display_checks(config: Option<&Config>) -> Vec<Check> {
    use rsrewind_capture::kwin::Kwin;
    use std::path::PathBuf;

    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
        .join("rsrewind");
    // The KWin snapshot reports metadata; ScreenShot2 is a separate, privileged call.
    match Kwin::connect(&runtime).and_then(|mut kwin| kwin.snapshot()) {
        Ok(snapshot) if snapshot.screens.is_empty() => {
            vec![check("capture", Level::Warn, "KWin reports no displays")]
        }
        Ok(snapshot) => snapshot
            .monitors()
            .iter()
            .map(|info| {
                display_check(info, config, || {
                    (Level::Ok, "KWin display detected; no frame taken".into())
                })
            })
            .collect(),
        Err(error) => vec![check(
            "capture",
            Level::Warn,
            format!("could not list KDE Plasma displays: {}", error.message),
        )],
    }
}

/// What the size limit counts, against the limit. Retention runs hourly, so being up to an hour of
/// capture over it is expected; well over it means retention is not keeping up or cannot delete.
fn storage_check(store: &Store, config: &Config) -> Check {
    const NAME: &str = "storage";
    let used = match store.disk_bytes() {
        Ok(used) => used,
        Err(error) => return check(NAME, Level::Warn, error.to_string()),
    };
    let cap_gb = config.storage.max_size_gb;
    let days = match config.storage.retention_days {
        0 => "kept forever".to_string(),
        n => format!("kept {n} days"),
    };
    let counted =
        "recall.db, its WAL and media/; backups, exports, outbox, sources and logs are not counted";
    if cap_gb <= 0.0 {
        return check(
            NAME,
            Level::Ok,
            format!(
                "{} on disk, no size limit, {days} ({counted})",
                crate::human_bytes(used)
            ),
        );
    }
    let cap = (f64::from(cap_gb) * 1024.0 * 1024.0 * 1024.0) as u64;
    let level = if used > cap.saturating_add(cap / 10) {
        Level::Warn
    } else {
        Level::Ok
    };
    check(
        NAME,
        level,
        format!(
            "{} on disk of a {} limit, {days} ({counted})",
            crate::human_bytes(used),
            crate::human_bytes(cap)
        ),
    )
}

/// Whether the running recorder is saving anything (issue #33), from its heartbeat. `None` from a
/// recorder that predates the signal.
fn saving_check(counters: &std::collections::BTreeMap<String, u64>) -> Option<Check> {
    use rsrewind_daemon::health::{self, Health};
    let (state, since) = health::from_counters(counters)?;
    let count = |key: &str| counters.get(key).copied().unwrap_or(0);
    let tally = format!(
        "{} tick(s) with the window list unknown, {} with idle/session unknown, {} capture error(s), {} failed write(s) so far",
        count("window_list_unknown_ticks"),
        count("idle_unknown_ticks"),
        count("capture_errors"),
        count("persist_errors")
    );
    let since = since
        .map(|t| format!(" since {}", t.to_local().format("%Y-%m-%d %H:%M:%S")))
        .unwrap_or_default();
    Some(match state {
        Health::Saving => check(
            "saving",
            Level::Ok,
            format!("the recorder is saving; {tally}"),
        ),
        s if s.is_fault() => check(
            "saving",
            Level::Warn,
            format!(
                "recording, but NOTHING has been saved{since}: {} ({}); {tally}. The checks above say why on this machine.",
                s.phrase(),
                s.name()
            ),
        ),
        s => check(
            "saving",
            Level::Ok,
            format!("not saving right now{since}: {}; {tally}", s.phrase()),
        ),
    })
}

#[cfg(windows)]
fn free_bytes(path: &std::path::Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::HSTRING;
    let path = HSTRING::from(path.as_os_str());
    let mut free = 0u64;
    // SAFETY: `path` is a valid NUL-terminated wide string for the duration of the call and
    // `free` is a valid out-pointer.
    unsafe { GetDiskFreeSpaceExW(&path, Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Free space on Linux and macOS, from POSIX `df -Pk` (no unsafe `statvfs` binding needed for one
/// diagnostic line). `None` when `df` is missing or its output is not the POSIX format.
#[cfg(unix)]
fn free_bytes(path: &std::path::Path) -> Option<u64> {
    let out = df_command(path).output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_df_available(&String::from_utf8_lossy(&out.stdout))
}

/// `df -Pk <path>` in the POSIX locale: GNU `df` translates its header (German: "Verfügbar"), and
/// the parser below finds the column by its English name.
#[cfg_attr(not(unix), allow(dead_code))]
fn df_command(path: &std::path::Path) -> std::process::Command {
    let mut command = std::process::Command::new("df");
    command
        .arg("-Pk")
        .arg(path)
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command
}

/// The "Available" column (1024-byte blocks) of `df -P`'s one data line, in bytes.
#[cfg_attr(not(unix), allow(dead_code))]
fn parse_df_available(output: &str) -> Option<u64> {
    let mut lines = output.lines();
    let header = lines.next()?;
    if !header.contains("Avail") {
        return None;
    }
    // Filesystem, 1024-blocks, Used, Available, Capacity, Mounted on. A long device name never
    // wraps with -P, but a mount point may contain spaces, so count from the left.
    let line = lines.find(|l| !l.trim().is_empty())?;
    let available: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    available.checked_mul(1024)
}

/// Sealed-segment backlog and whether history could be deleted before it is exported.
fn replication_check(data: &DataDir, store: &Store, config: Option<&Config>) -> Check {
    const NAME: &str = "replication";
    let (status, scan) = match (
        store.export_status(),
        rsrewind_storage::scan_outbox(&data.outbox()),
    ) {
        (Ok(status), Ok(scan)) => (status, scan),
        (Err(e), _) => return check(NAME, Level::Warn, e.to_string()),
        (_, Err(e)) => return check(NAME, Level::Warn, e.to_string()),
    };
    if status.cut_ms == 0 && scan.segments.is_empty() && scan.unreadable.is_empty() {
        return check(
            NAME,
            Level::Ok,
            "not exporting (run `rsrewind export` to seal history for another machine)",
        );
    }
    if !scan.unreadable.is_empty() {
        return check(
            NAME,
            Level::Warn,
            format!(
                "{} outbox file(s) do not verify and will not import",
                scan.unreadable.len()
            ),
        );
    }
    let bytes: u64 = scan.segments.iter().map(|s| s.bytes).sum();
    let lag_days = (Timestamp::now().0 - status.cut_ms).max(0) / 86_400_000;
    if let Some(config) = config {
        let keep = i64::from(config.storage.retention_days);
        if keep > 0 && lag_days * 2 >= keep && status.cut_ms > 0 {
            return check(
                NAME,
                Level::Warn,
                format!(
                    "last export covered history up to {lag_days} day(s) ago and retention keeps {keep}; run `rsrewind export` before retention deletes unexported history"
                ),
            );
        }
    }
    check(
        NAME,
        Level::Ok,
        format!(
            "{} sealed segment(s) in the outbox ({}); exported through {lag_days} day(s) ago",
            scan.segments.len(),
            super::human_bytes(bytes)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::{Config, Level, MonitorInfo, display_check, parse_df_available};

    #[test]
    fn only_included_displays_are_probed() -> Result<(), Box<dyn std::error::Error>> {
        let info = MonitorInfo {
            device_name: "display-2".into(),
            left: 1920,
            top: 0,
            width: 1920,
            height: 1080,
            dpi: 96,
            primary: false,
        };
        let config = Config::parse("[capture]\nexcluded_displays = ['display-2']")?;
        let excluded = display_check(&info, Some(&config), || {
            panic!("probed an excluded display")
        });
        assert_eq!(excluded.level, Level::Ok);
        assert_eq!(
            excluded.detail,
            "display-2 (1920x1080): excluded, probe skipped"
        );

        let unknown = display_check(&info, None, || panic!("probed without a config"));
        assert_eq!(unknown.level, Level::Warn);
        assert!(unknown.detail.contains("config unavailable; probe skipped"));

        let included = display_check(&info, Some(&Config::default()), || {
            (Level::Fail, "test probe failed".into())
        });
        assert_eq!(included.level, Level::Fail);
        assert_eq!(
            included.detail,
            "display-2 (1920x1080): included, test probe failed"
        );
        Ok(())
    }

    #[test]
    fn df_output_gives_available_bytes() {
        // GNU coreutils (Linux) and BSD (macOS) `df -Pk`.
        let linux = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n\
                     /dev/nvme0n1p3   486853376 201234567 260000000      44% /home\n";
        assert_eq!(parse_df_available(linux), Some(260_000_000 * 1024));
        let macos = "Filesystem     1024-blocks      Used Available Capacity  Mounted on\n\
                     /dev/disk3s5     971350180 512345678 400000000    57%    /System/Volumes/Data\n";
        assert_eq!(parse_df_available(macos), Some(400_000_000 * 1024));
        // A mount point with spaces does not move the column.
        let spaced = "Filesystem 1024-blocks Used Available Capacity Mounted on\n\
                      /dev/sdb1 1000 10 990 1% /media/My Disk\n";
        assert_eq!(parse_df_available(spaced), Some(990 * 1024));
        assert_eq!(parse_df_available(""), None);
        assert_eq!(parse_df_available("garbage\n1 2 3 x\n"), None);
        assert_eq!(parse_df_available("Filesystem Avail\n"), None);
    }

    /// astra review, 2026-10-19, finding 5: GNU `df` translates its header, which the parser
    /// rejects, so `doctor` lost the free-space line on localized systems. `df` now runs in the
    /// POSIX locale.
    #[test]
    fn df_runs_in_the_posix_locale() {
        let german = "Dateisystem    1024-Blöcke  Benutzt Verfügbar Kapazität Eingehängt auf\n\
                      /dev/sda1        100000    40000     60000       40% /\n";
        assert_eq!(parse_df_available(german), None, "a translated header");
        let command = super::df_command(std::path::Path::new("/data"));
        let lc_all = command
            .get_envs()
            .find(|(key, _)| *key == "LC_ALL")
            .and_then(|(_, value)| value);
        assert_eq!(lc_all, Some(std::ffi::OsStr::new("C")));
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["-Pk", "/data"]);
    }
}
