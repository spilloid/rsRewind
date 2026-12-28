//! Live advances the camera. Browsing only refreshes the facts under it.
use super::*;
use iced::widget::column;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Position {
    Live,
    Browsing,
}

impl App {
    pub(super) fn hold(&mut self) {
        self.position = Position::Browsing;
        self.poll_seq += 1;
    }

    pub(super) fn hold_for_input(&mut self, message: &Message) {
        match message {
            Message::Timeline(timeline::Event::Hover(_)) => {}
            Message::Timeline(_)
            | Message::Cue(_)
            | Message::OpenSelected
            | Message::Oldest
            | Message::MarkNow
            | Message::MarkLabel(_)
            | Message::EditMark(_)
            | Message::TogglePanel
            | Message::GoKeyframe(..)
            | Message::GoMark(..)
            | Message::JumpMark(_)
            | Message::AskExport(Some(_))
            | Message::RunExport(_) => self.hold(),
            _ => {}
        }
    }

    pub(super) fn replace_sources(
        &mut self,
        sources: Vec<SourceInfo>,
        problems: Vec<SourceProblem>,
        own_schema: Option<u32>,
    ) {
        self.store_behind = own_schema.is_some_and(|v| v < rsrewind_core::SCHEMA_VERSION);
        self.sources = sources;
        self.problems = problems;
        self.sources_loaded = true;
        self.accents = self
            .sources
            .iter()
            .enumerate()
            .map(|(i, s)| (s.source, i))
            .collect();
        self.fit_bounds();
    }

    pub(super) fn poll_history(&mut self, force: bool) -> Task<Message> {
        self.poll_seq += 1;
        let seq = self.poll_seq;
        // A superseded worker response may already have advanced its cache. Only accept
        // "unchanged" when the previous answer actually reached the viewer.
        let allow_unchanged = !self.refresh_pending;
        self.refresh_pending = true;
        let at = (self.position == Position::Browsing)
            .then(|| Timestamp(self.target_cursor().round() as i64));
        self.ask(
            Ask::Refresh {
                filter: self.filter,
                at,
                limit: WINDOW_LIMIT,
                allow_unchanged,
                detail: self.selection.as_ref().map(|s| s.frame),
                force,
            },
            move |answer| Message::Refreshed(seq, answer),
        )
    }

    pub(super) fn clear_stage(&mut self) {
        self.detail_seq += 1;
        self.selection = None;
        self.detail = None;
        self.detail_picture = None;
    }

    pub(super) fn apply_refresh(&mut self, seq: u64, answer: Answer) -> Task<Message> {
        if seq != self.poll_seq {
            return Task::none();
        }
        if matches!(answer, Answer::Unchanged | Answer::Refresh { .. }) {
            self.refresh_pending = false;
        }
        let Answer::Refresh {
            sources,
            problems,
            own_schema,
            window,
            detail,
            layout,
        } = answer
        else {
            if matches!(answer, Answer::Failed(_)) {
                self.refresh_error = true;
            }
            return Task::none();
        };
        self.refresh_error = false;
        self.window_seq += 1;
        self.replace_sources(sources, problems, own_schema);
        let live = self.position == Position::Live;
        if live {
            self.cue = None;
            self.camera.cursor = self.last;
        }
        self.window_center = Some(self.target_cursor());
        self.layout = layout;
        self.set_moments(window);
        if self.selection.is_some() && detail.is_none() {
            self.clear_stage();
        } else if detail.is_some() {
            self.detail = detail;
        }
        let follow = if self.evidence_at.is_some() {
            self.show_evidence()
        } else if live {
            self.follow_latest()
        } else if self.selection.is_none() {
            self.follow_cursor()
        } else {
            Task::none()
        };
        Task::batch([
            follow,
            self.load_thumbs(),
            self.load_keyframes(),
            if self.query.trim().is_empty() {
                Task::none()
            } else {
                self.search()
            },
        ])
    }

    fn follow_latest(&mut self) -> Task<Message> {
        // A static display's observation can end much later than its original capture.
        let best = self
            .moments
            .iter()
            .filter(|m| {
                self.preferred_lane.as_ref().is_none_or(|(source, device)| {
                    *source == m.entry.source && *device == m.entry.monitor
                })
            })
            .max_by_key(|m| (m.entry.ended_at, m.entry.cursor()));
        let Some(moment) = best else {
            self.clear_stage();
            return Task::none();
        };
        let frame = moment.frame();
        let same = self.selection.as_ref().is_some_and(|s| s.frame == frame);
        self.selection = Some(Selection {
            frame,
            at: moment.entry.started_at,
        });
        if same && self.detail_picture.is_some() {
            return Task::none();
        }
        self.open_detail(frame, moment.entry.media_path.clone())
    }

    pub(super) fn observation_status(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let label = if self.refresh_error {
            "Refresh failed"
        } else if self.position == Position::Browsing {
            "Browsing"
        } else if self.recorder == Recorder::Recording
            && self.stage_entry().is_some_and(|e| {
                e.ended_at.0 as f64 >= self.last
                    && (0..=30_000).contains(&Timestamp::now().0.saturating_sub(e.ended_at.0))
            })
        {
            "Live"
        } else {
            "Latest saved"
        };
        let last_seen = self
            .selection
            .as_ref()
            .and_then(|s| {
                self.moments
                    .iter()
                    .find(|m| m.frame() == s.frame && m.entry.started_at == s.at)
            })
            .map_or_else(
                || "No observation here".into(),
                |m| {
                    format!(
                        "Observed {}",
                        m.entry.ended_at.to_local().format("%H:%M:%S %:z")
                    )
                },
            );
        column![
            text(label)
                .size(14)
                .color(if label == "Live" { t.mint } else { t.text_2 }),
            text(last_seen).size(12).color(t.text_3)
        ]
        .spacing(4)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observe(id: i64, monitor: &str, start: i64, end: i64) -> TimelineEntry {
        TimelineEntry {
            event_id: rsrewind_core::EventId(id),
            visual_state_id: rsrewind_core::VisualStateId(id),
            started_at: Timestamp(start),
            ended_at: Timestamp(end),
            application: None,
            window_title: None,
            monitor: Some(monitor.into()),
            media_path: String::new(),
            ocr_status: "pending".into(),
            source: None,
        }
    }

    fn detail(entry: &TimelineEntry) -> VisualDetail {
        VisualDetail {
            visual_state_id: entry.visual_state_id,
            captured_at: entry.started_at,
            width: 1280,
            height: 800,
            media_path: String::new(),
            application: None,
            window_title: None,
            monitor: entry.monitor.clone(),
            ocr_status: "done".into(),
            ocr_text: "Synthetic retest passed".into(),
            blocks: Vec::new(),
            source: None,
        }
    }

    fn refresh(
        root: &std::path::Path,
        window: Vec<TimelineEntry>,
        detail: Option<VisualDetail>,
    ) -> Answer {
        Answer::Refresh {
            sources: vec![SourceInfo {
                source: None,
                kind: SourceKind::Local,
                label: None,
                data_dir: root.into(),
                observations: window.len() as u64,
                first: window.iter().map(|entry| entry.started_at).min(),
                last: window.iter().map(|entry| entry.ended_at).max(),
            }],
            problems: Vec::new(),
            own_schema: Some(rsrewind_core::SCHEMA_VERSION),
            window,
            detail,
            layout: vec![(None, "Left".into()), (None, "Right".into())],
        }
    }

    #[test]
    fn live_tracks_same_count_extension_without_changing_monitor() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (mut app, _) = App::boot(DataDir::new(tmp.path()), crate::Appearance::Dark);
        app.worker = None;
        app.frames = None;
        app.preferred_lane = Some((None, Some("Left".into())));
        let left = observe(1, "Left", 100, 200);
        let right = observe(2, "Right", 150, 250);
        let _ = app.update(Message::Latest);
        let _ = app.update(Message::Refreshed(
            app.poll_seq,
            refresh(tmp.path(), vec![left.clone(), right.clone()], None),
        ));
        assert!(app.position == Position::Live);
        assert_eq!(app.camera.cursor, 250.0);

        let mut left_extended = left.clone();
        left_extended.ended_at = Timestamp(400);
        let mut right_extended = right;
        right_extended.ended_at = Timestamp(450);
        let _ = app.poll_history(false);
        let _ = app.update(Message::Refreshed(
            app.poll_seq,
            refresh(
                tmp.path(),
                vec![left_extended.clone(), right_extended],
                Some(detail(&left)),
            ),
        ));
        assert_eq!(app.sources[0].observations, 2);
        assert_eq!(app.camera.cursor, 450.0);
        assert_eq!(app.last, 450.0);
        let selected = app.stage_entry();
        assert_eq!(
            selected.as_ref().and_then(|entry| entry.monitor.as_deref()),
            Some("Left")
        );
        assert_eq!(
            selected.map(|entry| entry.ended_at),
            Some(left_extended.ended_at)
        );
        Ok(())
    }

    #[test]
    fn browsing_retains_selection_accepts_ocr_and_rejects_older_poll() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (mut app, _) = App::boot(DataDir::new(tmp.path()), crate::Appearance::Dark);
        app.worker = None;
        app.frames = None;
        let left = observe(1, "Left", 100, 200);
        let right = observe(2, "Right", 150, 250);
        let _ = app.update(Message::Latest);
        let _ = app.update(Message::Refreshed(
            app.poll_seq,
            refresh(tmp.path(), vec![left.clone(), right.clone()], None),
        ));
        let _ = app.poll_history(false);
        let stale = app.poll_seq;

        let _ = app.update(Message::Timeline(timeline::Event::Select {
            index: 0,
            extend: false,
            toggle: false,
        }));
        assert!(app.position == Position::Browsing);
        let selected = app.selection.as_ref().map(|selection| selection.frame);
        assert_eq!(selected, Some(app.moments[0].frame()));
        let cursor = app.target_cursor();
        let stale_window = vec![observe(3, "Right", 500, 600)];
        let _ = app.update(Message::Refreshed(
            stale,
            refresh(tmp.path(), stale_window, None),
        ));
        assert_eq!(app.last, 250.0);
        assert_eq!(
            app.selection.as_ref().map(|selection| selection.frame),
            selected
        );

        let mut right_extended = right;
        right_extended.ended_at = Timestamp(450);
        let _ = app.poll_history(false);
        let _ = app.update(Message::Refreshed(
            app.poll_seq,
            refresh(
                tmp.path(),
                vec![left.clone(), right_extended],
                Some(detail(&left)),
            ),
        ));
        assert_eq!(app.last, 450.0);
        assert_eq!(app.target_cursor(), cursor);
        assert_eq!(
            app.selection.as_ref().map(|selection| selection.frame),
            selected
        );
        assert_eq!(
            app.detail.as_ref().map(|detail| detail.ocr_text.as_str()),
            Some("Synthetic retest passed")
        );
        Ok(())
    }
}
