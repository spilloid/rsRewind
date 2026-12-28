//! Strict, per-display observation lookups.

use crate::{QueryDb, Result};
use rsrewind_core::{EventId, SourceId, Timestamp, VisualStateId};
use rusqlite::{OptionalExtension, params};

pub const MAX_COVERAGE_TIMES: usize = 16;
pub const MAX_COVERAGE_DISPLAYS: usize = 32;

/// One display's winning observation. Newer start wins; the larger event ID breaks ties.
#[derive(Debug, Clone)]
pub struct ObservedDisplay {
    pub source: Option<SourceId>,
    pub device: String,
    pub primary: bool,
    pub event_id: EventId,
    pub visual_state_id: VisualStateId,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
    pub captured_at: Timestamp,
    pub ocr_status: String,
    pub excerpt: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Coverage {
    pub at: Timestamp,
    pub displays: Vec<ObservedDisplay>,
    pub truncated: bool,
}

impl QueryDb {
    pub(crate) fn covering_displays(
        &self,
        at: Timestamp,
        oldest: Option<Timestamp>,
        include_excerpt: bool,
        limit: usize,
    ) -> Result<Vec<ObservedDisplay>> {
        // Select one matching event before applying the limit. Limiting a shared event
        // page first can lose a quiet screen when other monitors have overlapping frames.
        // Canonical observations have events.monitor_id. Imported legacy rows can fall
        // back to visual_states.monitor_id, just as they do on the timeline.
        let mut stmt = self.conn.prepare_cached(
            "SELECT m.device_name, m.primary_monitor, e.id, v.id,
                    e.started_at, e.ended_at, v.captured_at, v.ocr_status,
                    CASE WHEN ?3 THEN
                        (SELECT substr(text, 1, 160) FROM ocr_fts WHERE rowid = v.id)
                    END
             FROM monitors m
             JOIN events e ON e.id = (
                 SELECT x.id
                 FROM events x
                 JOIN visual_states y ON y.id = x.visual_state_id
                 WHERE x.kind = 'observation'
                   AND (x.monitor_id = m.id OR (x.monitor_id IS NULL AND y.monitor_id = m.id))
                   AND x.started_at BETWEEN ?2 AND ?1 AND x.ended_at >= ?1
                   AND y.captured_at >= ?2
                 ORDER BY x.started_at DESC, x.id DESC LIMIT 1
             )
             JOIN visual_states v ON v.id = e.visual_state_id
             ORDER BY m.id LIMIT ?4",
        )?;
        let rows = stmt.query_map(
            params![
                at.0,
                oldest.map_or(i64::MIN, |ts| ts.0),
                include_excerpt,
                limit as i64
            ],
            |row| {
                Ok(ObservedDisplay {
                    source: self.source,
                    device: row.get(0)?,
                    primary: row.get(1)?,
                    event_id: EventId(row.get(2)?),
                    visual_state_id: VisualStateId(row.get(3)?),
                    started_at: Timestamp(row.get(4)?),
                    ended_at: Timestamp(row.get(5)?),
                    captured_at: Timestamp(row.get(6)?),
                    ocr_status: row.get(7)?,
                    excerpt: row.get(8)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn observation(&self, id: EventId) -> Result<Option<rsrewind_core::TimelineEntry>> {
        let sql = format!(
            "{} WHERE e.id = ?1 AND e.kind = 'observation'",
            crate::TIMELINE_SELECT
        );
        Ok(self
            .conn
            .prepare_cached(&sql)?
            .query_row([id.0], |row| self.timeline_entry(row))
            .optional()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{History, SourceRefresh};
    use rsrewind_core::DataDir;
    use rsrewind_storage::Store;
    use rusqlite::Connection;

    #[test]
    fn overlap_gaps_ties_and_old_schema_keep_the_same_rules()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let data = DataDir::new(temp.path());
        drop(Store::open(&data)?);
        let connection = Connection::open(data.database())?;
        connection.execute_batch(
            "INSERT INTO sessions VALUES (1,0,NULL,'fixture','test');
             INSERT INTO monitors VALUES (1,'long-quiet-left',16,16,-16,0,96,0,0);
             INSERT INTO monitors VALUES (2,'long-busy-right',16,16,16,0,96,1,0);
             INSERT INTO visual_states (id, monitor_id, captured_at, media_path, width, height, byte_size)
                 VALUES (1,1,1000,'media/a.webp',16,16,0),
                        (2,2,1200,'media/b.webp',16,16,0),
                        (3,2,1600,'media/c.webp',16,16,0),
                        (4,2,1700,'media/d.webp',16,16,0),
                        (5,1,900,'media/e.webp',16,16,0);
             INSERT INTO events (id, session_id, kind, started_at, ended_at, monitor_id, visual_state_id)
                 VALUES (1,1,'observation',1000,1700,NULL,1),
                        (2,1,'observation',1200,1650,2,2),
                        (3,1,'observation',1600,1700,2,3),
                        (4,1,'observation',1600,1800,2,4),
                        (5,1,'observation',1800,1800,1,5);
             DELETE FROM schema_migrations WHERE version > 1;",
        )?;
        drop(connection);
        let history = History::open(&data);
        assert_eq!(history.own_schema(), Some(1));
        let instants = [
            Timestamp(1500),
            Timestamp(1600),
            Timestamp(1701),
            Timestamp(1801),
        ];
        let rows = history.moments_at_times(&instants, |_| true, None, false, 10)?;
        let ids = |row: &Coverage| {
            row.displays
                .iter()
                .map(|d| d.event_id.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&rows[0]), [1, 2]);
        assert_eq!(ids(&rows[1]), [1, 4]);
        assert_eq!(ids(&rows[2]), [4]);
        assert!(rows[3].displays.is_empty());
        assert_eq!(rows[0].displays[0].device, "long-quiet-left");
        let cutoff = history.moments_at_times(
            &[Timestamp(1800)],
            |_| true,
            Some(Timestamp(1400)),
            false,
            10,
        )?;
        assert_eq!(
            ids(&cutoff[0]),
            [4],
            "old captures stay private even on a newer observation"
        );

        let mut cache = SourceRefresh::default();
        let original = history.refresh_sources(&mut cache, false)?;
        assert_eq!(original[0].observations, 5);
        assert_eq!(original[0].last, Some(Timestamp(1800)));
        let writer = Connection::open(data.database())?;
        writer.execute("UPDATE events SET ended_at = 1900 WHERE id = 5", [])?;
        let extended = history.refresh_sources(&mut cache, false)?;
        assert_eq!(extended[0].observations, 5);
        assert_eq!(extended[0].last, Some(Timestamp(1900)));

        writer.execute(
            "INSERT INTO events (id,session_id,kind,started_at,ended_at,monitor_id,visual_state_id)
             VALUES (6,1,'observation',2000,2000,2,4)",
            [],
        )?;
        let appended = history.refresh_sources(&mut cache, false)?;
        assert_eq!(appended[0].observations, 6);
        assert_eq!(appended[0].last, Some(Timestamp(2000)));
        writer.execute_batch(
            "BEGIN;
             INSERT INTO deletion_fences (since, until, created_at) VALUES (1199,1201,2001);
             DELETE FROM events WHERE id = 2;
             COMMIT;",
        )?;
        let forgotten = history.refresh_sources(&mut cache, false)?;
        assert_eq!(forgotten[0].observations, 5);
        assert_eq!(forgotten[0].first, original[0].first);
        assert_eq!(forgotten[0].last, appended[0].last);
        writer.execute(
            "INSERT INTO recorder_status VALUES (1,1,0,2000,'recording',NULL,'{}')",
            [],
        )?;
        let start = std::time::Instant::now();
        for beat in 1..=4 {
            let revisions = history.revisions()?;
            writer.execute(
                "UPDATE recorder_status SET heartbeat_at = ?1",
                [2000 + beat * 5_000],
            )?;
            assert_ne!(history.revisions()?, revisions);
            assert_eq!(history.refresh_sources(&mut cache, false)?, forgotten);
        }
        let idle = start.elapsed();
        let start = std::time::Instant::now();
        for beat in 1..=4 {
            let end = 2000 + beat * 5_000;
            writer.execute("UPDATE recorder_status SET heartbeat_at = ?1", [end])?;
            writer.execute("UPDATE events SET ended_at = ?1 WHERE id = 6", [end])?;
            let updated = history.refresh_sources(&mut cache, false)?;
            assert_eq!(updated[0].observations, 5);
            assert_eq!(updated[0].last, Some(Timestamp(end)));
        }
        eprintln!(
            "source refresh trial: 4 heartbeat-only intervals {idle:?}; 4 heartbeat + extension intervals {:?}",
            start.elapsed()
        );
        // An out-of-order write can change a prior observation past the latest event.
        // A user-requested recount must recover this edge even if the normal tail seek cannot.
        writer.execute("UPDATE events SET ended_at = 40000 WHERE id = 4", [])?;
        assert_eq!(
            history.refresh_sources(&mut cache, true)?[0].last,
            Some(Timestamp(40_000))
        );
        Ok(())
    }
}
