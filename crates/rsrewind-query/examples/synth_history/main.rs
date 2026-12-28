//! Builds a throwaway data folder full of synthetic history for trying the UI and for the
//! website's screenshots: this machine plus two probes (exported and imported exactly as
//! `rsrewind export` / `import` do). Every screen is drawn here, procedurally, as an entirely
//! fictional desktop (see `scenes.rs`), and its "recognized text" is exactly the text drawn, at the
//! rectangles it was drawn in. Nothing here is real recorded history.
//!
//! ```text
//! cargo run -p rsrewind-query --example synth_history -- <empty folder> [moments per source] [end, Unix ms]
//! cargo run -p rsrewind-query --example synth_history -- --replay <empty folder>
//! rsrewind --data-dir <folder> ui --foreground
//! ```
//!
//! The same arguments give the same pictures (seeded); without an end time the history ends now.
//! Fonts come from the operating system (Segoe UI and Cascadia Mono / Consolas on Windows; Noto or
//! DejaVu elsewhere; `SYNTH_FONT_DIR` to point elsewhere); none are bundled.
//!
//! Lives in `rsrewind-query` because it is the only crate that may use the writer
//! (`rsrewind-storage`) as a dev-dependency without the UI depending on it. It is an example,
//! never shipped code.

mod draw;
mod scenes;

use draw::{Fallible, Fonts};
use rsrewind_core::paths::media_relative_path;
use rsrewind_core::{
    ApplicationContext, DataDir, EventKind, MonitorId, MonitorInfo, Timestamp, VisualStateId,
    WindowContext,
};
use rsrewind_segment::Segment;
use rsrewind_storage::media::{encode_webp, write_webp_exclusive};
use rsrewind_storage::{
    ExportOptions, MIN_SETTLE_MS, NewVisualState, Observation, Store, import_into_root,
};
use scenes::{H, Persona, Rng, W};
use std::path::PathBuf;

/// One machine to fabricate.
struct Machine<'a> {
    host: &'a str,
    persona: Persona,
    seed: u64,
    monitors: usize,
}

/// Records `count` moments of `machine` ending near `end`.
fn record(
    data: &DataDir,
    fonts: &Fonts,
    machine: &Machine<'_>,
    count: usize,
    end: i64,
) -> Fallible<Store> {
    let store = Store::open(data)?;
    let mut rng = Rng(machine.seed);
    let session =
        store.begin_session(Timestamp(end - 7 * 86_400_000), machine.host, "synthetic")?;
    let mut ids = Vec::new();
    for m in 0..machine.monitors {
        ids.push(store.upsert_monitor(
            &MonitorInfo {
                device_name: format!(r"\\.\DISPLAY{}", m + 1),
                left: m as i32 * W as i32,
                top: 0,
                width: W,
                height: H,
                dpi: 96,
                primary: m == 0,
            },
            Timestamp(end),
        )?);
    }
    // Bursty: mostly seconds to minutes apart, sometimes an idle gap of an hour or more.
    let mut at = end;
    let mut moments = Vec::new();
    for _ in 0..count {
        let gap = match rng.below(20) {
            0 => 3_600_000 + rng.below(10_800_000) as i64,
            1..=4 => 120_000 + rng.below(900_000) as i64,
            _ => 4_000 + rng.below(50_000) as i64,
        };
        at -= gap;
        moments.push(at);
    }
    moments.reverse();
    for (i, at) in moments.iter().copied().enumerate() {
        let monitor = ids[rng.below(ids.len() as u64) as usize];
        let scene = scenes::draw(fonts, &mut rng, machine.persona, at);
        let (frame, blocks) = scene.canvas.into_frame();
        let bytes = encode_webp(&frame, 82)?;
        let relative = media_relative_path(Timestamp(at), monitor);
        write_webp_exclusive(data, &relative, &bytes)?;
        let state = store.insert_visual_state(&NewVisualState {
            monitor,
            captured_at: Timestamp(at),
            media_path: relative.clone(),
            width: W,
            height: H,
            byte_size: bytes.len() as u64,
            fingerprint: None,
            ocr_enabled: true,
        })?;
        store.save_ocr(state, &relative, &blocks, "synthetic", 1)?;
        let application = store.upsert_application(
            &ApplicationContext {
                process_name: scene.process.into(),
                exe_path: None,
            },
            Timestamp(at),
        )?;
        let window = store.upsert_window(
            application,
            &WindowContext {
                title: scene.title,
                class_name: None,
            },
            Timestamp(at),
        )?;
        let hold = 2_000 + rng.below(20_000) as i64;
        let next = moments.get(i + 1).copied().unwrap_or(end);
        for t in [at, (at + hold).min(next - 1).max(at)] {
            store.record_observation(&Observation {
                session,
                monitor,
                visual_state: state,
                application: Some(application),
                window: Some(window),
                at: Timestamp(t),
                max_gap_ms: 60_000,
            })?;
        }
    }
    Ok(store)
}

fn main() -> Fallible<()> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--replay") {
        let root = PathBuf::from(
            args.next()
                .ok_or("usage: synth_history --replay <empty folder>")?,
        );
        if root.exists() && std::fs::read_dir(&root)?.next().is_some() {
            return Err("the replay fixture requires an empty folder; choose a new folder so nothing is overwritten".into());
        }
        let fonts = Fonts::load()?;
        record_support_replay(&root, &fonts)?;
        return Ok(());
    }
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(
        args.next()
            .ok_or("usage: synth_history <empty folder> [moments per source] [end, Unix ms]")?,
    );
    let count: usize = args.next().map(|n| n.parse()).transpose()?.unwrap_or(120);
    let end: i64 = args
        .next()
        .map(|n| n.parse())
        .transpose()?
        .unwrap_or_else(|| Timestamp::now().0);
    if root.join("recall.db").exists() {
        return Err("that folder already holds history; give an empty or new folder".into());
    }
    let fonts = Fonts::load()?;
    let central = DataDir::new(&root);
    let ops = Machine {
        host: "central",
        persona: Persona::Ops,
        seed: 0x9E37_79B9_7F4A_7C15,
        monitors: 2,
    };
    record(&central, &fonts, &ops, count, end)?;
    println!("this machine: {count} moments");

    let scratch = root.join("probe-scratch");
    for probe in [
        Machine {
            host: "FRONT-DESK-PC",
            persona: Persona::FrontDesk,
            seed: 0xD1B5_4A32_D192_ED03,
            monitors: 1,
        },
        Machine {
            host: "kitchen-kiosk",
            persona: Persona::Kiosk,
            seed: 0x2545_F491_4F6C_DD1D,
            monitors: 1,
        },
    ] {
        let label = probe.host;
        let store = record(
            &DataDir::new(scratch.join(label)),
            &fonts,
            &probe,
            count,
            end - 30_000,
        )?;
        let outbox = scratch.join(format!("{label}-outbox"));
        let mut segments = 0;
        while let Some(report) = store.export_segment(
            &outbox,
            &ExportOptions {
                label,
                platform: "synthetic",
                app_version: env!("CARGO_PKG_VERSION"),
                capabilities: &["ocr", "window_titles", "process_names"],
                now: Timestamp(end + 3_600_000),
                settle_ms: MIN_SETTLE_MS,
                max_events: 500,
            },
        )? {
            import_into_root(&central, &Segment::open(&report.path)?)?;
            segments += 1;
        }
        println!("{label}: {count} moments in {segments} segment(s)");
    }
    std::fs::remove_dir_all(&scratch)?;
    println!("done: rsrewind --data-dir {} ui", root.display());
    Ok(())
}

/// The acceptance workflow's one-machine, three-display story. Timestamps match the MCP stdio
/// fixture so screenshots, query examples and segment checks can share the same synthetic times.
fn record_support_replay(root: &std::path::Path, fonts: &Fonts) -> Fallible<()> {
    const BASE: i64 = 1_796_126_400_000;
    let data = DataDir::new(root);
    let store = Store::open(&data)?;
    let session = store.begin_session(Timestamp(BASE), "SUPPORT-REPLAY-SYNTHETIC", "synthetic")?;
    let left = store.upsert_monitor(
        &MonitorInfo {
            device_name: "AA-left-full-device-id".into(),
            left: -1280,
            top: 90,
            width: 1280,
            height: 720,
            dpi: 96,
            primary: false,
        },
        Timestamp(BASE),
    )?;
    let laptop = store.upsert_monitor(
        &MonitorInfo {
            device_name: "ZZ-laptop-full-device-id".into(),
            left: 0,
            top: 0,
            width: 1440,
            height: 900,
            dpi: 96,
            primary: true,
        },
        Timestamp(BASE),
    )?;
    let right = store.upsert_monitor(
        &MonitorInfo {
            device_name: "BB-right-full-device-id".into(),
            left: 1440,
            top: 0,
            width: 1920,
            height: 1080,
            dpi: 96,
            primary: false,
        },
        Timestamp(BASE),
    )?;

    write_scene(
        &data,
        &store,
        session,
        left,
        BASE,
        BASE + 1_999,
        scenes::support_companion(fonts, BASE, true, 0, false),
    )?;
    write_scene(
        &data,
        &store,
        session,
        laptop,
        BASE,
        BASE + 19_000,
        scenes::support_companion(fonts, BASE, false, 0, false),
    )?;
    let error = write_scene(
        &data,
        &store,
        session,
        right,
        BASE,
        BASE + 19_000,
        scenes::support_replay(fonts, BASE, false),
    )?;

    // Keep this interactive fixture small. The stdio stress test supplies 220 changes.
    for tick in 0..9usize {
        let at = BASE + (tick as i64 + 1) * 2_000;
        write_scene(
            &data,
            &store,
            session,
            left,
            at,
            (at + 1_999).min(BASE + 19_000),
            scenes::support_companion(fonts, at, true, tick + 1, false),
        )?;
    }
    store.record_marker(session, EventKind::Paused, Timestamp(BASE + 20_000), None)?;
    store.record_marker(session, EventKind::Resumed, Timestamp(BASE + 30_000), None)?;

    let retest_at = BASE + 35_001;
    let retest = write_scene(
        &data,
        &store,
        session,
        right,
        retest_at,
        BASE + 42_000,
        scenes::support_replay(fonts, retest_at, true),
    )?;
    write_scene(
        &data,
        &store,
        session,
        laptop,
        retest_at,
        BASE + 42_000,
        scenes::support_companion(fonts, retest_at, false, 1, true),
    )?;
    write_scene(
        &data,
        &store,
        session,
        left,
        retest_at,
        BASE + 42_000,
        scenes::support_companion(fonts, retest_at, true, 10, true),
    )?;

    // Viewer-only lane names/order: physical left, built-in laptop, right. Device IDs are
    // intentionally scrambled so a UI cannot get the arrangement right by sorting the IDs.
    std::fs::write(
        root.join("viewer.toml"),
        "# Synthetic support-replay fixture. All labels and history are invented.\n\
         [[displays]]\nsource = \"this\"\ndevice = \"AA-left-full-device-id\"\nlabel = \"Left external\"\norder = 0\n\n\
         [[displays]]\nsource = \"this\"\ndevice = \"ZZ-laptop-full-device-id\"\nlabel = \"Built-in display\"\norder = 1\n\n\
         [[displays]]\nsource = \"this\"\ndevice = \"BB-right-full-device-id\"\nlabel = \"Right external\"\norder = 2\n",
    )?;
    rsrewind_core::Config::write_default_if_missing(&root.join("config.toml"))?;
    std::fs::write(
        root.join(".synthetic-demo"),
        "Synthetic support replay only\n",
    )?;
    println!("synthetic support replay ready");
    println!(
        "first error: this:{}, camera time {}",
        error.0,
        Timestamp(BASE + 10_125).to_utc().to_rfc3339()
    );
    println!(
        "retest: this:{} at {}",
        retest.0,
        Timestamp(retest_at).to_utc().to_rfc3339()
    );
    println!(
        "three displays: left external, built-in display, right external (physical layout saved)"
    );
    println!("empty evidence window: 2026-12-01T12:00:20Z through 12:00:30Z");
    println!(
        "open: rsrewind --data-dir {} ui --foreground",
        root.display()
    );
    Ok(())
}

fn write_scene(
    data: &DataDir,
    store: &Store,
    session: rsrewind_core::SessionId,
    monitor: MonitorId,
    start: i64,
    end: i64,
    scene: scenes::Scene,
) -> Fallible<VisualStateId> {
    let (frame, blocks) = scene.canvas.into_frame();
    let width = frame.width;
    let height = frame.height;
    let bytes = encode_webp(&frame, 82)?;
    let relative = media_relative_path(Timestamp(start), monitor);
    write_webp_exclusive(data, &relative, &bytes)?;
    let visual = store.insert_visual_state(&NewVisualState {
        monitor,
        captured_at: Timestamp(start),
        media_path: relative.clone(),
        width,
        height,
        byte_size: bytes.len() as u64,
        fingerprint: None,
        ocr_enabled: true,
    })?;
    store.save_ocr(visual, &relative, &blocks, "synthetic", 1)?;
    let application = store.upsert_application(
        &ApplicationContext {
            process_name: scene.process.into(),
            exe_path: None,
        },
        Timestamp(start),
    )?;
    let window = store.upsert_window(
        application,
        &WindowContext {
            title: scene.title,
            class_name: None,
        },
        Timestamp(start),
    )?;
    for at in [start, end] {
        store.record_observation(&Observation {
            session,
            monitor,
            visual_state: visual,
            application: Some(application),
            window: Some(window),
            at: Timestamp(at),
            max_gap_ms: 60_000,
        })?;
    }
    Ok(visual)
}
