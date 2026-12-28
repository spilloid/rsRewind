use super::*;
use iced::widget::column;
use rsrewind_core::viewer_config::DisplayOverride;

fn source_key(source: Option<SourceId>) -> String {
    source.map_or_else(|| "this".into(), |id| id.to_string())
}

impl App {
    pub(super) fn order_displays(&mut self) {
        if let Ok(prefs) = &self.preferences {
            self.lanes.sort_by_key(|(source, device)| {
                let order = prefs
                    .displays()
                    .iter()
                    .find(|d| d.source == source_key(*source) && Some(&d.device) == device.as_ref())
                    .and_then(|d| d.order)
                    .unwrap_or(i32::MAX);
                let physical = self
                    .layout
                    .iter()
                    .position(|(id, name)| id == source && Some(name) == device.as_ref())
                    .unwrap_or(usize::MAX);
                (*source, order, physical)
            });
        }
    }

    pub(super) fn display_override(
        &self,
        source: Option<SourceId>,
        device: &str,
    ) -> Option<&DisplayOverride> {
        self.preferences
            .as_ref()
            .ok()?
            .displays()
            .iter()
            .find(|d| d.device == device && d.source == source_key(source))
    }

    pub(super) fn preferences(&mut self, open: bool) -> Task<Message> {
        if open && !self.settings_open {
            self.hold();
            self.actions_open = false;
            self.context_open = false;
            self.preferences = settings::Settings::load(self.data_root.join("config.toml"));
            if let Ok(prefs) = &mut self.preferences {
                prefs.set_displays(
                    self.layout
                        .iter()
                        .map(|(source, device)| (source_key(*source), device.clone()))
                        .collect(),
                );
            }
        }
        self.settings_open = open;
        if open {
            self.preferences.as_ref().map_or_else(
                |_| Task::none(),
                |prefs| prefs.inspect().map(Message::Setting),
            )
        } else {
            self.preferences = settings::Settings::load(self.data_root.join("config.toml"));
            self.poll_history(true)
        }
    }

    pub(super) fn setting(&mut self, message: settings::Message) -> Task<Message> {
        if let settings::Message::LaunchAtLogin(enabled) = message {
            if !self
                .preferences
                .as_ref()
                .is_ok_and(settings::Settings::allows_login_change)
            {
                return Task::none();
            }
            return self.recorder_action(if enabled { "login-on" } else { "login-off" });
        }
        match &mut self.preferences {
            Ok(prefs) => prefs.update(message).map(Message::Setting),
            Err(_) => Task::none(),
        }
    }

    pub(super) fn settings_panel(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let dirty = self
            .preferences
            .as_ref()
            .is_ok_and(settings::Settings::is_dirty);
        let close = button(text(if dirty { "Discard & close" } else { "Done" }))
            .on_press(Message::Preferences(false));
        let pane = match &self.preferences {
            Ok(prefs) => prefs.view().map(Message::Setting),
            Err(error) => text(format!("Could not load Settings. {error}")).into(),
        };
        let mut body = column![
            row![text("Settings").size(24), space::horizontal(), close].align_y(Alignment::Center)
        ]
        .spacing(14);
        if let Some(note) = &self.front_note {
            body = body.push(text(note).size(13));
        }
        container(body.push(pane).max_width(940))
            .padding(24)
            .center_x(Fill)
            .height(Fill)
            .style(move |_| t.bar())
            .into()
    }

    pub(super) fn navigation(&mut self) -> Task<Message> {
        let ready = !self.settings_open && self.viewer.is_none();
        let target = navigation::receive(&self.data_root).or_else(|| {
            if ready {
                self.pending_navigation.take().map(navigation::Target::At)
            } else {
                None
            }
        });
        let Some(target) = target else {
            return Task::none();
        };
        let navigate = match target {
            navigation::Target::Settings => self.preferences(true),
            navigation::Target::At(ms) if ready => {
                self.pending_navigation = None;
                self.seek_evidence(ms)
            }
            navigation::Target::At(ms) => {
                self.pending_navigation = Some(ms);
                Task::none()
            }
            _ => Task::none(),
        };
        let focus = window::oldest()
            .and_then(|id| window::minimize(id, false).chain(window::gain_focus(id)));
        Task::batch([navigate, focus])
    }

    pub(super) fn poll_conversation(&mut self) -> Task<Message> {
        self.conversation
            .poll(self.target_cursor().round() as i64)
            .map(Message::Conversation)
    }

    pub(super) fn conversation_message(&mut self, message: conversation::Message) -> Task<Message> {
        use conversation::Message as C;
        if !matches!(message, C::Loaded(..) | C::Expire(_) | C::Opened(_)) {
            self.hold();
        }
        let was_screen = self.conversation.wants_screen();
        let (task, target) = self.conversation.update(message);
        if self
            .note_preview
            .as_ref()
            .is_some_and(|v| v != &self.note_context())
        {
            self.note_preview = None;
        }
        let mut tasks = vec![task.map(Message::Conversation)];
        if let Some(ms) = target {
            tasks.push(self.seek_evidence(ms));
        }
        if was_screen != self.conversation.wants_screen() {
            tasks.push(self.search());
        }
        Task::batch(tasks)
    }

    fn seek_evidence(&mut self, ms: i64) -> Task<Message> {
        self.hold();
        self.clear_stage();
        self.cue = None;
        self.camera.cursor = ms as f64;
        self.evidence_at = Some(Timestamp(ms));
        Task::batch([self.poll_history(true), self.poll_conversation()])
    }

    pub(super) fn show_evidence(&mut self) -> Task<Message> {
        let Some(at) = self.evidence_at else {
            return Task::none();
        };
        let candidate = self
            .moments
            .iter()
            .filter(|m| m.entry.started_at <= at && m.entry.ended_at >= at)
            .max_by_key(|m| {
                (
                    self.preferred_lane
                        .as_ref()
                        .is_some_and(|lane| self.lanes.get(m.lane) == Some(lane)),
                    m.entry.cursor(),
                )
            });
        let Some(m) = candidate else {
            self.clear_stage();
            return Task::none();
        };
        let frame = m.frame();
        if self.selection.as_ref().is_some_and(|s| s.frame == frame) {
            return Task::none();
        }
        self.selection = Some(Selection {
            frame,
            at: m.entry.started_at,
        });
        self.open_detail(frame, m.entry.media_path.clone())
    }

    pub(super) fn inspector(&self) -> iced::widget::Column<'_, Message> {
        let mut col = column![];
        if self.conversation.connected() {
            col = col.push(
                self.conversation
                    .search_controls()
                    .map(Message::Conversation),
            );
        }
        if self.conversation.wants_screen()
            && (!self.conversation.visible() || !self.query.trim().is_empty())
        {
            col = col.push(self.results());
        }
        let col = col.push(
            self.conversation
                .view(self.target_cursor().round() as i64, self.tokens)
                .map(Message::Conversation),
        );
        if self.conversation.visible() && self.conversation.connected() {
            col
        } else {
            col.push(self.detail_pane())
        }
    }

    pub(super) fn recorder_action(&mut self, action: &'static str) -> Task<Message> {
        if self.starting || self.conversation.is_synthetic() {
            return Task::none();
        }
        let args: &'static [&'static str] = match action {
            "start" => return self.update(Message::StartRecording),
            "stop" => &["stop"],
            "pause" => &["pause"],
            "15m" => &["pause", "--minutes", "15"],
            "resume" => &["resume"],
            "login-on" => &["tray", "--autostart", "on"],
            "login-off" => &["tray", "--autostart", "off"],
            "10m" | "60m" => {
                if !self
                    .confirm_forget
                    .take()
                    .is_some_and(|(key, at)| key == action && at.elapsed().as_secs() < 10)
                {
                    self.confirm_forget = Some((action, Instant::now()));
                    return Task::none();
                }
                if action == "10m" {
                    &["forget", "10m", "--yes"]
                } else {
                    &["forget", "60m", "--yes"]
                }
            }
            _ => return Task::none(),
        };
        self.starting = true;
        self.confirm_forget = None;
        self.front_note = None;
        Task::perform(self.control.run(args), move |result| {
            Message::Controlled(action, result)
        })
    }

    pub(super) fn controlled(
        &mut self,
        action: &'static str,
        result: Result<(), String>,
    ) -> Task<Message> {
        self.starting = false;
        if let Err(reason) = result {
            self.front_note = Some(reason);
            return Task::none();
        }
        if action.starts_with("login-")
            && let Ok(settings) = &mut self.preferences
        {
            settings.set_launch_at_login(action == "login-on");
            self.front_note = Some("Updated launch at login.".into());
        }
        self.actions_open = false;
        if matches!(action, "10m" | "60m") {
            self.clear_stage();
            self.clear_picks();
            return Task::batch([self.poll_history(true), self.search()]);
        }
        Task::none()
    }

    pub(super) fn note_context(&self) -> String {
        let mut lines = Vec::new();
        let stage = self.stage_entry();
        let selected: Vec<_> = if self.picks.is_empty() {
            stage.iter().collect()
        } else {
            self.picks.entries().collect()
        };
        for row in selected {
            let source = source_key(row.source);
            let device = row.monitor.as_deref().unwrap_or("unknown");
            lines.push(format!(
                "{} · {source}:{} · display {device}",
                row.started_at.to_local().to_rfc3339(),
                row.visual_state_id
            ));
        }
        if let Some(at) = self.evidence_at
            && let Some(event) = self.conversation.event_at_cue(at.0)
        {
            lines.push(format!(
                "tuldMi event {event} · screen cue {}",
                at.to_local().to_rfc3339()
            ));
        }
        lines.join("\n")
    }

    pub(super) fn overlay_controls<'a>(
        &'a self,
        body: Element<'a, Message>,
    ) -> Element<'a, Message> {
        let t = self.tokens;
        let choice = |label: String, message| {
            button(text(label).size(14))
                .style(move |_, status| t.transport(status))
                .on_press(message)
        };
        let mut panel = column![].spacing(8).width(335);
        if let Some(note) = &self.note_preview {
            panel = panel
                .push(text("Note context").size(18))
                .push(scrollable(text(note).size(12)).height(220))
                .push(choice(
                    "Copy references".into(),
                    Message::CopyNote(note.clone()),
                ))
                .push(choice("Cancel".into(), Message::CancelNote));
        } else if self.actions_open && self.conversation.is_synthetic() {
            panel = panel
                .push(text("Synthetic history · recording controls are off."))
                .push(choice("Close".into(), Message::Actions));
        } else if self.actions_open {
            if self.recorder.can_start() {
                panel = panel.push(choice("Start recording".into(), Message::Control("start")));
            } else if self.recorder == Recorder::Paused {
                panel = panel.push(choice(
                    "Resume recording".into(),
                    Message::Control("resume"),
                ));
            } else {
                panel = panel
                    .push(choice(
                        "Pause for 15 minutes".into(),
                        Message::Control("15m"),
                    ))
                    .push(choice(
                        "Pause until resumed".into(),
                        Message::Control("pause"),
                    ));
            }
            if !self.recorder.can_start() {
                panel = panel.push(choice("Stop recording".into(), Message::Control("stop")));
            }
            for (duration, label) in [
                ("10m", "Forget last 10 minutes"),
                ("60m", "Forget last hour"),
            ] {
                let armed = self
                    .confirm_forget
                    .is_some_and(|(key, at)| key == duration && at.elapsed().as_secs() < 10);
                panel = panel.push(choice(
                    if armed {
                        format!("Confirm · {label}")
                    } else {
                        label.into()
                    },
                    Message::Control(duration),
                ));
            }
            panel = panel
                .push(text("Copies, exports and backups survive Forget.").size(12))
                .push(choice("Close".into(), Message::Actions));
            if let Some(note) = &self.front_note {
                panel = panel.push(text(note).size(12));
            }
        } else if self.context_open {
            panel = panel
                .push(choice(
                    "Copy frame".into(),
                    Message::ExportStage(ExportKind::CopyImage),
                ))
                .push(choice("Copy region…".into(), Message::BeginCrop))
                .push(choice(
                    "Save PNG".into(),
                    Message::ExportStage(ExportKind::Png),
                ))
                .push(choice("Mark".into(), Message::MarkNow))
                .push(choice("Make GIF…".into(), Message::TogglePanel))
                .push(choice("Copy note context…".into(), Message::Note))
                .push(choice("Close".into(), Message::ShowContext));
        } else {
            return body;
        }
        stack![
            body,
            container(container(panel).style(move |_| t.panel()).padding(16))
                .align_right(Fill)
                .padding([0, 18])
        ]
        .into()
    }
}
