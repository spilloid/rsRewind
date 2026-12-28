//! Metadata shown in Settings. Reading this panel never invokes a recorder or OCR worker.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use chrono::{Local, TimeZone};
use iced::futures::channel::oneshot;
use iced::widget::{column, text};
use iced::{Element, Task};
use rsrewind_core::{DataDir, Timestamp};
use rsrewind_query::diagnostics::{self, BoundedAmount, Diagnostics, DisplayReport, Engine};

#[derive(Debug, Clone, Copy)]
enum BridgeState {
    Unknown,
    Running,
    Idle,
    Unavailable,
}

#[derive(Debug, Clone)]
struct Bridge {
    opted_in: bool,
    liveness: BridgeState,
    reported_state: Option<&'static str>,
    reported_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct State {
    location: Option<PathBuf>,
    report: Option<Diagnostics>,
    bridge: Option<Bridge>,
    displays: Vec<DisplayReport>,
    pub(crate) launch_at_login: Option<bool>,
}

impl State {
    pub(crate) fn load(data: &DataDir, check_login: bool) -> Task<Self> {
        let data = data.clone();
        let (send, recv) = oneshot::channel();
        let _ = std::thread::Builder::new()
            .name("settings-diagnostics".into())
            .spawn(move || {
                let report = diagnostics::read(&data).ok();
                let bridge = read_bridge(&data);
                let displays = diagnostics::read_displays(&data);
                let _ = send.send(Self {
                    location: Some(data.root().to_path_buf()),
                    report,
                    bridge,
                    displays,
                    launch_at_login: if check_login { login_status() } else { None },
                });
            });
        Task::perform(recv, |result| result.unwrap_or_default())
    }

    pub(crate) fn display(&self, source: &str, device: &str) -> Option<&DisplayReport> {
        self.displays
            .iter()
            .find(|report| report.source == source && report.device == device)
    }

    pub(crate) fn displays(&self) -> &[DisplayReport] {
        &self.displays
    }

    pub(crate) fn display_activity(report: &DisplayReport) -> Option<String> {
        report.last_activity.and_then(time)
    }

    pub(crate) fn ocr<M: 'static>(&self) -> Element<'_, M> {
        let mut lines = column![].spacing(4);
        if let Some(report) = &self.report {
            lines = lines.push(
                text(format!(
                    "{} queued · {} failed",
                    amount(report.pending),
                    amount(report.failed),
                ))
                .size(13),
            );
            if report.engines.is_empty() {
                lines =
                    lines.push(text("No engine identity recorded in the recent sample.").size(12));
            }
            for (engine, sample) in &report.engines {
                let mut label = format!(
                    "{} · {} recent results",
                    engine_label(*engine),
                    sample.completed
                );
                if let Some(delay) = sample.average_latency_ms {
                    label.push_str(&format!(
                        " · {delay} ms average across {} timings",
                        sample.timed
                    ));
                }
                if let Some(at) = sample.latest_capture.and_then(time) {
                    label.push_str(&format!(" · last frame {at}"));
                }
                lines = lines.push(text(label).size(12));
            }
        } else {
            lines = lines.push(text("OCR history diagnostics unavailable.").size(12));
        }
        if let Some(bridge) = &self.bridge {
            let enrollment = if bridge.opted_in { "Opted in" } else { "Off" };
            let live = match bridge.liveness {
                BridgeState::Unknown => "process state unavailable",
                BridgeState::Running => "process running",
                BridgeState::Idle => "job loaded, process stopped",
                BridgeState::Unavailable => "job unavailable",
            };
            lines =
                lines.push(text(format!("Mac offload bridge · {enrollment} · {live}")).size(13));
            if let Some(reported) = bridge.reported_state {
                let when = bridge
                    .reported_at
                    .and_then(time)
                    .unwrap_or_else(|| "time unavailable".into());
                lines = lines
                    .push(text(format!("Last bridge transition · {reported} · {when}")).size(12));
            }
        }
        lines.into()
    }

    pub(crate) fn storage<M: 'static>(&self) -> Element<'_, M> {
        let mut lines = column![].spacing(4);
        if let Some(location) = &self.location {
            lines = lines.push(text(location.display().to_string()).size(12));
        }
        if let Some(report) = &self.report {
            let media = bytes(report.tracked_media.value);
            let lower = if report.tracked_media.lower_bound {
                "At least "
            } else {
                ""
            };
            lines = lines.push(
                text(format!(
                    "{lower}{media} of indexed media · {} database and journal",
                    bytes(report.database_bytes),
                ))
                .size(13),
            );
            if let Some(at) = report.last_capture.and_then(time) {
                lines = lines.push(text(format!("Latest saved frame · {at}")).size(12));
            }
        } else {
            lines = lines.push(text("Local storage usage unavailable.").size(12));
        }
        lines.into()
    }
}

fn amount(count: BoundedAmount) -> String {
    format!(
        "{}{}",
        count.value,
        if count.lower_bound { "+" } else { "" }
    )
}

fn bytes(value: u64) -> String {
    const MIB: f64 = 1_048_576.0;
    format!("{:.1} MiB", value as f64 / MIB)
}

fn time(at: Timestamp) -> Option<String> {
    Local
        .timestamp_millis_opt(at.0)
        .single()
        .map(|value| value.format("%Y-%m-%d %H:%M:%S %:z").to_string())
}

fn engine_label(engine: Engine) -> &'static str {
    match engine {
        Engine::AppleVision => "Apple Vision · OS-managed model and device",
        Engine::WindowsOcr => "Windows OCR · OS-managed model and device",
        Engine::Tesseract => "Tesseract · CPU",
        Engine::HomelabTesseract => "HomeLab Tesseract · English · CPU",
        Engine::HomelabPpocrIntel => "HomeLab PP-OCRv4 · English and Chinese · Intel GPU",
        Engine::Unknown => "Unrecognized engine identifier",
    }
}

#[cfg(target_os = "macos")]
fn login_status() -> Option<bool> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    home.join("Library/LaunchAgents/us.spillerstech.rsrewind.plist")
        .try_exists()
        .ok()
}

#[cfg(target_os = "linux")]
fn login_status() -> Option<bool> {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    dir.join("autostart/rsrewind-tray.desktop")
        .try_exists()
        .ok()
}

#[cfg(windows)]
fn login_status() -> Option<bool> {
    use std::os::windows::process::CommandExt;
    let system = PathBuf::from(std::env::var_os("SystemRoot")?);
    let result = Command::new(system.join(r"System32\reg.exe"))
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v",
            "rsRewind",
        ])
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    match result.code()? {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

fn read_local(path: &Path, limit: u64) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut value = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_string(&mut value)
        .ok()?;
    (value.len() as u64 <= limit).then_some(value)
}

fn read_bridge(data: &DataDir) -> Option<Bridge> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let support = PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support");
    if data.root() != support.join("rsRewind") {
        return None;
    }
    let root = support.join("rsRewind-Offload");
    let opted_in = read_local(&root.join("enabled"), 64)
        .is_some_and(|text| text.trim() == "pending-and-future");
    let snapshot = read_local(&root.join("state.json"), 4096)
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    let reported_state = snapshot
        .as_ref()
        .and_then(|doc| doc["state"].as_str())
        .and_then(|state| match state {
            "idle" => Some("Idle"),
            "processing" => Some("Processing"),
            "disabled" => Some("Disabled"),
            "unsupported SQLite" => Some("Unsupported SQLite"),
            "unsupported schema" => Some("Unsupported recorder schema"),
            state if state.starts_with("retry ") => Some("Retrying"),
            _ => None,
        });
    let reported_at = snapshot
        .as_ref()
        .and_then(|doc| doc["time"].as_i64())
        .and_then(|epoch_seconds| epoch_seconds.checked_mul(1_000))
        .map(Timestamp);
    let liveness = bridge_job();
    Some(Bridge {
        opted_in,
        liveness,
        reported_state,
        reported_at,
    })
}

fn bridge_job() -> BridgeState {
    let result = Command::new("/bin/launchctl")
        .args(["list", "us.spillerstech.rsrewind-ocr"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(result) = result else {
        return BridgeState::Unknown;
    };
    if !result.status.success() {
        return BridgeState::Unavailable;
    }
    let Ok(info) = std::str::from_utf8(&result.stdout) else {
        return BridgeState::Unknown;
    };
    let pid = info.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        if key.trim().trim_matches('"') != "PID" {
            return None;
        }
        value.trim().trim_end_matches(';').parse::<u32>().ok()
    });
    if pid.is_some_and(|pid| pid > 0) {
        BridgeState::Running
    } else {
        BridgeState::Idle
    }
}
