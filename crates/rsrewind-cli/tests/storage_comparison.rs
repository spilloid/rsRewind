//! Repeatable media-size comparison with identical eligible frames on both paths.

#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use rsrewind_capture::{ChangeDetection, ChangeDetector, Fingerprint};
use rsrewind_core::{BgraFrame, CaptureState, DataDir, MonitorInfo, PrivacyDecision, Timestamp};
use rsrewind_daemon::plan::{MonitorAction, MonitorTick, plan_monitor};
use rsrewind_storage::{NewVisualState, Observation, StorageStats, Store, media};

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const SAMPLES: usize = 12;
const DISPLAYS: usize = 3;
const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;
const INTERVAL: i64 = 10_000;
const QUALITY: u8 = 80;

fn frame(display: usize, phase: usize) -> BgraFrame {
    let shade = if phase.is_multiple_of(2) { 40 } else { 190 };
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let tile = ((x / 8 + y / 8 + display as u32) % 8) as u8;
            let luma = shade + 5 * tile;
            pixels.extend_from_slice(&[luma, luma, luma, 255]);
        }
    }
    BgraFrame {
        width: WIDTH,
        height: HEIGHT,
        stride: WIDTH * 4,
        pixels,
    }
}

fn measure(dynamic_displays: usize, save_every_sample: bool) -> Fallible<StorageStats> {
    let tmp = tempfile::tempdir()?;
    let data = DataDir::new(tmp.path());
    let store = Store::open(&data)?;
    let base = Timestamp(1_796_126_400_000);
    let session = store.begin_session(base, "fixture", "test")?;
    let detector = ChangeDetector::default();
    for display in 0..DISPLAYS {
        let monitor = store.upsert_monitor(
            &MonitorInfo {
                device_name: format!("synthetic-{display}"),
                left: display as i32 * WIDTH as i32,
                top: 0,
                width: WIDTH,
                height: HEIGHT,
                dpi: 96,
                primary: display == 0,
            },
            base,
        )?;
        let mut state = None;
        let mut previous = None;
        for sample in 0..SAMPLES {
            let at = base.saturating_add_millis(sample as i64 * INTERVAL);
            let phase = if display < dynamic_displays {
                sample
            } else {
                0
            };
            let frame = frame(display, phase);
            let next = Fingerprint::from_frame(&frame)?;
            let changed = previous
                .as_ref()
                .is_none_or(|prev| detector.is_meaningful(prev, &next));
            let action = plan_monitor(
                CaptureState::Recording,
                at,
                false,
                &MonitorTick {
                    has_new_frame: true,
                    changed,
                    has_current_state: state.is_some(),
                    privacy: PrivacyDecision::Allow,
                },
            );
            if save_every_sample || action == MonitorAction::Persist {
                let relative = rsrewind_core::paths::media_relative_path(at, monitor);
                let bytes = media::encode_webp(&frame, QUALITY)?;
                media::write_webp_exclusive(&data, &relative, &bytes)?;
                state = Some(store.insert_visual_state(&NewVisualState {
                    monitor,
                    captured_at: at,
                    media_path: relative,
                    width: WIDTH,
                    height: HEIGHT,
                    byte_size: bytes.len() as u64,
                    fingerprint: Some(next.dhash()),
                    ocr_enabled: false,
                })?);
                previous = Some(next);
            }
            let visual_state = state.ok_or("the first eligible sample must be persisted")?;
            store.record_observation(&Observation {
                session,
                monitor,
                visual_state,
                application: None,
                window: None,
                at,
                max_gap_ms: INTERVAL + 1,
            })?;
        }
    }
    Ok(store.stats()?)
}

#[test]
fn compare_detector_with_saving_each_eligible_sample() -> Fallible<()> {
    for (name, dynamic) in [("static", 0), ("mixed", 1), ("busy", 3)] {
        let baseline = measure(dynamic, true)?;
        let detected = measure(dynamic, false)?;
        assert_eq!(baseline.visual_states, (SAMPLES * DISPLAYS) as u64);
        assert_eq!(
            detected.visual_states,
            (SAMPLES * dynamic + DISPLAYS - dynamic) as u64
        );
        assert!(detected.media_bytes <= baseline.media_bytes);
        println!(
            "{name}: baseline {} images, {} media bytes, {} DB+WAL bytes; change detection {} images, {} media bytes, {} DB+WAL bytes",
            baseline.visual_states,
            baseline.media_bytes,
            baseline.db_bytes,
            detected.visual_states,
            detected.media_bytes,
            detected.db_bytes
        );
    }
    Ok(())
}
