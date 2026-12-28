//! Bounded metadata-only diagnostics for the local writer's store.

use std::collections::BTreeMap;

use rsrewind_core::{DataDir, Timestamp};

use crate::{QueryDb, Result};

const STATUS_LIMIT: i64 = 10_000;
const OCR_SAMPLE: i64 = 128;
const MEDIA_LIMIT: i64 = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Engine {
    AppleVision,
    WindowsOcr,
    Tesseract,
    HomelabTesseract,
    HomelabPpocrIntel,
    Unknown,
}

impl Engine {
    fn stored(name: &str) -> Self {
        match name {
            "apple-vision" => Self::AppleVision,
            "windows-ocr" | "winrt-ocr" => Self::WindowsOcr,
            "tesseract" => Self::Tesseract,
            "homelab-tesseract-eng-v1" => Self::HomelabTesseract,
            "homelab-ppocrv4-intel-gpu-v1" => Self::HomelabPpocrIntel,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct EngineReport {
    pub latest_capture: Option<Timestamp>,
    pub completed: u32,
    pub timed: u32,
    pub average_latency_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
pub struct BoundedAmount {
    pub value: u64,
    pub lower_bound: bool,
}

#[derive(Debug, Clone)]
pub struct Diagnostics {
    pub pending: BoundedAmount,
    pub failed: BoundedAmount,
    pub last_capture: Option<Timestamp>,
    pub engines: BTreeMap<Engine, EngineReport>,
    pub database_bytes: u64,
    pub tracked_media: BoundedAmount,
}

pub fn read(data: &DataDir) -> Result<Diagnostics> {
    let db = QueryDb::open(data)?;
    let count = |status: &str| -> Result<BoundedAmount> {
        let count: i64 = db.conn.query_row(
            "SELECT COUNT(*) FROM (
                 SELECT 1 FROM visual_states WHERE ocr_status = ?1 LIMIT ?2
             )",
            (status, STATUS_LIMIT + 1),
            |row| row.get(0),
        )?;
        Ok(BoundedAmount {
            value: u64::try_from(count.min(STATUS_LIMIT)).unwrap_or_default(),
            lower_bound: count > STATUS_LIMIT,
        })
    };
    let pending = count("pending")?;
    let failed = count("failed")?;
    let last_capture = db
        .conn
        .query_row("SELECT MAX(captured_at) FROM visual_states", [], |row| {
            row.get::<_, Option<i64>>(0)
        })?
        .map(Timestamp);

    let mut statement = db.conn.prepare(
        "SELECT captured_at, substr(ocr_engine, 1, 80), ocr_status, ocr_ms
         FROM visual_states ORDER BY captured_at DESC LIMIT ?1",
    )?;
    let mut rows = statement.query([OCR_SAMPLE])?;
    let mut engines = BTreeMap::<Engine, EngineReport>::new();
    let mut latency_totals = BTreeMap::<Engine, u64>::new();
    while let Some(row) = rows.next()? {
        let engine = row.get::<_, Option<String>>(1)?;
        let done = row.get::<_, String>(2)? == "done";
        if let Some(engine) = engine.filter(|_| done) {
            let engine = Engine::stored(&engine);
            let report = engines.entry(engine).or_default();
            if report.latest_capture.is_none() {
                report.latest_capture = Some(Timestamp(row.get(0)?));
            }
            report.completed += 1;
            if let Some(elapsed) = row
                .get::<_, Option<i64>>(3)?
                .and_then(|value| u64::try_from(value).ok())
            {
                let total = latency_totals.entry(engine).or_default();
                *total = total.saturating_add(elapsed);
                report.timed += 1;
            }
        }
    }
    for (engine, total) in latency_totals {
        if let Some(report) = engines.get_mut(&engine) {
            report.average_latency_ms = total.checked_div(u64::from(report.timed));
        }
    }

    let (media_count, bytes) = db.conn.query_row(
        "SELECT COUNT(*), COALESCE(TOTAL(MAX(0, byte_size)), 0)
         FROM (SELECT byte_size FROM visual_states ORDER BY id DESC LIMIT ?1)",
        [MEDIA_LIMIT + 1],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?)),
    )?;
    let database = data.database();
    let wal = database.with_file_name("recall.db-wal");
    let bytes_if_file = |path| std::fs::metadata(path).map_or(0, |meta| meta.len());
    Ok(Diagnostics {
        pending,
        failed,
        last_capture,
        engines,
        database_bytes: bytes_if_file(database).saturating_add(bytes_if_file(wal)),
        tracked_media: BoundedAmount {
            value: bytes as u64,
            lower_bound: media_count > MEDIA_LIMIT,
        },
    })
}

/// A recorded display's geometry and most recent saved observation.
#[derive(Debug, Clone)]
pub struct DisplayReport {
    pub source: String,
    pub device: String,
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    pub last_activity: Option<Timestamp>,
}

pub fn read_displays(data: &DataDir) -> Vec<DisplayReport> {
    let mut displays = Vec::new();
    let mut stores = vec![("this".to_owned(), data.clone())];
    if let Ok(entries) = std::fs::read_dir(data.sources_root()) {
        for entry in entries.take(32).flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(dir) = data.source_dir(&name) {
                stores.push((name, dir));
            }
        }
    }
    for (source, dir) in stores {
        if let Ok(db) = QueryDb::open(&dir)
            && let Ok(rows) = display_rows(&db, &source)
        {
            displays.extend(rows);
        }
    }
    displays
}

fn display_rows(db: &QueryDb, source: &str) -> Result<Vec<DisplayReport>> {
    let mut statement = db.conn.prepare(
        r#"SELECT m.device_name, m."left", m."top", m.width, m.height, m.primary_monitor,
                  (SELECT e.ended_at FROM events e
                   WHERE e.monitor_id = m.id AND e.visual_state_id IS NOT NULL
                         AND e.kind = 'observation'
                   ORDER BY e.id DESC LIMIT 1)
           FROM monitors m ORDER BY m.last_seen_at DESC LIMIT 64"#,
    )?;
    let values = statement.query_map([], |row| {
        Ok(DisplayReport {
            source: source.to_owned(),
            device: row.get(0)?,
            left: row.get(1)?,
            top: row.get(2)?,
            width: row.get(3)?,
            height: row.get(4)?,
            primary: row.get(5)?,
            last_activity: row.get::<_, Option<i64>>(6)?.map(Timestamp),
        })
    })?;
    Ok(values.collect::<rusqlite::Result<_>>()?)
}
