//! A focused editor for the user's existing `config.toml` values.

use iced::Task;
use iced::widget::{button, checkbox, column, container, row, scrollable, text, text_input};
use iced::{Element, Fill};
use rsrewind_core::config::Config;
use rsrewind_core::config_edit::{edit_config, read_config};
use rsrewind_core::viewer_config::{self, DisplayOverride, ViewerConfig};
use std::path::PathBuf;

#[path = "settings_mcp.rs"]
mod mcp_check;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Section {
    #[default]
    General,
    Displays,
    Privacy,
    StorageOcr,
    Integrations,
    Updates,
}

#[derive(Debug, Clone)]
pub(crate) enum Message {
    Section(Section),
    Interval(String),
    Sensitivity(String),
    Quality(String),
    Idle(String),
    RecordOnLaunch(bool),
    ExcludedDisplays(String),
    DisplayIncluded(usize, bool),
    IdentifyDisplays,
    DisplayLabel(usize, String),
    DisplayOrder(usize, String),
    ExcludedProcesses(String),
    ExcludedTitles(String),
    Retention(String),
    MaxSize(String),
    OcrEnabled(bool),
    OcrLanguage(String),
    McpEnabled(bool),
    McpScreenshots(bool),
    McpMaxAge(String),
    McpSources(String),
    ConfirmAllSources(bool),
    LaunchAtLogin(bool),
    Save,
    Diagnostics(Box<crate::diagnostics::State>),
    CopySetup,
    CheckAccess,
    AccessChecked(bool),
    Saved(Box<Result<SaveResult, String>>),
    Updates(crate::updates::Message),
}

#[derive(Debug, Clone)]
pub(crate) struct SaveResult {
    pub restart_required: bool,
    pub changed: bool,
    config_text: String,
    viewer_text: String,
    config: Config,
    viewer: ViewerConfig,
}

#[derive(Debug, Clone)]
struct DisplayRow {
    source: String,
    device: String,
    label: Option<String>,
    order: Option<i32>,
    order_text: String,
}

pub(crate) struct Settings {
    path: PathBuf,
    original_text: String,
    viewer_path: PathBuf,
    original_viewer_text: String,
    original_viewer: ViewerConfig,
    viewer: ViewerConfig,
    original: Config,
    config: Config,
    section: Section,
    interval: String,
    sensitivity: String,
    quality: String,
    idle: String,
    excluded_displays: String,
    display_rows: Vec<DisplayRow>,
    identify_displays: bool,
    excluded_processes: String,
    excluded_titles: String,
    retention: String,
    max_size: String,
    ocr_language: String,
    mcp_max_age: String,
    mcp_sources: String,
    confirm_all_sources: bool,
    launch_at_login: Option<bool>,
    error: Option<String>,
    note: Option<String>,
    saving: bool,
    checking_access: bool,
    diagnostics: crate::diagnostics::State,
    confirm_retention: bool,
    updates: crate::updates::Updates,
}

impl Settings {
    pub(crate) fn load(path: impl Into<PathBuf>) -> Result<Self, String> {
        let path = path.into();
        let (original_text, config) = read_config(&path).map_err(|error| error.to_string())?;
        let viewer_path = path.with_file_name("viewer.toml");
        let (original_viewer_text, original_viewer) =
            viewer_config::read(&viewer_path).map_err(|error| error.to_string())?;
        let rows = original_viewer
            .displays
            .iter()
            .map(|item| DisplayRow {
                source: item.source.clone(),
                device: item.device.clone(),
                label: item.label.clone(),
                order: item.order,
                order_text: item
                    .order
                    .map(|value| value.to_string())
                    .unwrap_or_default(),
            })
            .collect();
        Ok(Self {
            path,
            viewer_path,
            original_viewer_text,
            original_viewer: original_viewer.clone(),
            viewer: original_viewer,
            interval: format!("{:.3}", 1.0 / config.capture.fps_candidate),
            sensitivity: format!("{:.1}", config.capture.change_threshold * 100.0),
            quality: config.capture.image_quality.to_string(),
            idle: config.capture.idle_after_secs.to_string(),
            excluded_displays: rule_text(&config.capture.excluded_displays),
            identify_displays: false,
            display_rows: rows,
            excluded_processes: rule_text(&config.privacy.excluded_processes),
            excluded_titles: rule_text(&config.privacy.excluded_title_patterns),
            retention: config.storage.retention_days.to_string(),
            max_size: config.storage.max_size_gb.to_string(),
            ocr_language: config.ocr.language.clone(),
            mcp_max_age: config.mcp.max_age_days.to_string(),
            mcp_sources: config.mcp.sources.join(", "),
            confirm_all_sources: false,
            launch_at_login: None,
            section: Section::General,
            original_text,
            original: config.clone(),
            config,
            error: None,
            note: None,
            saving: false,
            checking_access: false,
            diagnostics: crate::diagnostics::State::default(),
            confirm_retention: false,
            updates: crate::updates::Updates::default(),
        })
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.config != self.original
            || self.interval != format!("{:.3}", 1.0 / self.original.capture.fps_candidate)
            || self.sensitivity != format!("{:.1}", self.original.capture.change_threshold * 100.0)
            || self.quality != self.original.capture.image_quality.to_string()
            || self.idle != self.original.capture.idle_after_secs.to_string()
            || self.excluded_displays != rule_text(&self.original.capture.excluded_displays)
            || self.excluded_processes != rule_text(&self.original.privacy.excluded_processes)
            || self.excluded_titles != rule_text(&self.original.privacy.excluded_title_patterns)
            || self.retention != self.original.storage.retention_days.to_string()
            || self.max_size != self.original.storage.max_size_gb.to_string()
            || self.ocr_language != self.original.ocr.language
            || self.mcp_max_age != self.original.mcp.max_age_days.to_string()
            || self.mcp_sources != self.original.mcp.sources.join(", ")
            || self.viewer != self.original_viewer
    }

    /// Reconciles the live identity list without losing saved labels/order or exclusions.
    pub(crate) fn set_displays(&mut self, identities: Vec<(String, String)>) {
        let previous = std::mem::take(&mut self.display_rows);
        let mut rows = Vec::with_capacity(identities.len() + previous.len());
        for (source, device) in identities {
            let previous_row = previous
                .iter()
                .find(|row| row.source == source && row.device == device);
            rows.push(DisplayRow {
                source,
                device,
                label: previous_row.and_then(|row| row.label.clone()),
                order: previous_row.and_then(|row| row.order),
                order_text: previous_row
                    .map(|row| row.order_text.clone())
                    .unwrap_or_default(),
            });
        }
        let missing: Vec<DisplayRow> = previous
            .into_iter()
            .filter(|row| {
                !rows
                    .iter()
                    .any(|known| known.source == row.source && known.device == row.device)
            })
            .collect();
        rows.extend(missing);
        self.display_rows = rows;
        self.sync_display_overrides();
    }

    pub(crate) fn displays(&self) -> &[DisplayOverride] {
        &self.viewer.displays
    }

    pub(crate) fn inspect(&self) -> Task<Message> {
        let data = rsrewind_core::DataDir::new(
            self.path
                .parent()
                .unwrap_or_else(|| std::path::Path::new(".")),
        );
        crate::diagnostics::State::load(&data, self.allows_login_change())
            .map(|s| Message::Diagnostics(Box::new(s)))
    }

    fn synthetic_demo(&self) -> bool {
        self.path
            .parent()
            .is_some_and(|root| root.join(".synthetic-demo").is_file())
    }

    pub(crate) fn allows_login_change(&self) -> bool {
        !self.synthetic_demo()
            && std::env::var_os("RSREWIND_DATA_DIR").is_none_or(|value| value.is_empty())
            && rsrewind_core::DataDir::resolve()
                .ok()
                .is_some_and(|default| {
                    self.path.parent().is_some_and(|root| {
                        match (root.canonicalize(), default.root().canonicalize()) {
                            (Ok(root), Ok(default)) => root == default,
                            _ => root == default.root(),
                        }
                    })
                })
    }

    pub(crate) fn set_launch_at_login(&mut self, enabled: bool) {
        self.launch_at_login = Some(enabled);
    }

    pub(crate) fn update(&mut self, message: Message) -> Task<Message> {
        self.error = None;
        self.note = None;
        if matches!(
            &message,
            Message::McpEnabled(_)
                | Message::McpScreenshots(_)
                | Message::McpMaxAge(_)
                | Message::McpSources(_)
        ) {
            self.confirm_all_sources = false;
        }
        if self.synthetic_demo()
            && matches!(
                &message,
                Message::McpEnabled(_)
                    | Message::McpScreenshots(_)
                    | Message::McpMaxAge(_)
                    | Message::McpSources(_)
                    | Message::ConfirmAllSources(_)
                    | Message::CopySetup
                    | Message::CheckAccess
            )
        {
            return Task::none();
        }
        match message {
            Message::Diagnostics(state) => {
                if self.launch_at_login.is_none() {
                    self.launch_at_login = state.launch_at_login;
                }
                self.diagnostics = *state;
                let mut identities: Vec<_> = self
                    .display_rows
                    .iter()
                    .map(|row| (row.source.clone(), row.device.clone()))
                    .collect();
                for display in self.diagnostics.displays() {
                    let id = (display.source.clone(), display.device.clone());
                    if !identities.contains(&id) {
                        identities.push(id);
                    }
                }
                self.set_displays(identities);
            }
            Message::CopySetup => {
                if let Ok(exe) = std::env::current_exe() {
                    let setup = serde_json::json!({"mcpServers":{"rsRewind":{"command":exe,"args":["--data-dir", self.path.parent(), "mcp"]}}});
                    self.note = Some("Copied MCP client configuration.".into());
                    return iced::clipboard::write(setup.to_string());
                }
            }
            Message::CheckAccess => {
                if !self.checking_access
                    && let Some(root) = self.path.parent()
                {
                    self.checking_access = true;
                    return mcp_check::run(root.to_path_buf()).map(Message::AccessChecked);
                }
            }
            Message::AccessChecked(ok) => {
                self.checking_access = false;
                self.note = Some(if ok {
                    "MCP handshake succeeded using the saved configuration. No history was requested."
                } else {
                    "MCP handshake failed or timed out. Check the saved configuration and executable."
                }.into());
            }
            Message::Section(section) => self.section = section,
            Message::Interval(value) => self.interval = value,
            Message::Sensitivity(value) => self.sensitivity = value,
            Message::Quality(value) => self.quality = value,
            Message::Idle(value) => self.idle = value,
            Message::RecordOnLaunch(value) => self.config.capture.record_on_launch = value,
            Message::ExcludedDisplays(value) => {
                if let Ok(parsed) = parse_display_exclusions(&value) {
                    self.config.capture.excluded_displays = parsed;
                }
                self.excluded_displays = value;
            }
            Message::IdentifyDisplays => {
                self.identify_displays = !self.identify_displays;
                if self.identify_displays {
                    return self.inspect();
                }
            }
            Message::DisplayIncluded(index, included) => {
                if parse_display_exclusions(&self.excluded_displays).is_err() {
                    self.error = Some(
                        "Correct the excluded displays list before changing capture inclusion."
                            .into(),
                    );
                    return Task::none();
                }
                if let Some(display) = self
                    .display_rows
                    .get(index)
                    .filter(|row| row.source == "this")
                {
                    let device = display.device.clone();
                    let excluded = &mut self.config.capture.excluded_displays;
                    excluded.retain(|name| name != &device);
                    if !included {
                        excluded.push(device);
                    }
                    self.excluded_displays = rule_text(excluded);
                }
            }
            Message::DisplayLabel(index, value) => {
                if let Some(display) = self.display_rows.get_mut(index) {
                    display.label = nonblank(value);
                    self.sync_display_overrides();
                }
            }
            Message::DisplayOrder(index, value) => {
                if let Some(display) = self.display_rows.get_mut(index) {
                    display.order_text = value.clone();
                    display.order = if value.trim().is_empty() {
                        None
                    } else {
                        value.parse().ok()
                    };
                    self.sync_display_overrides();
                }
            }
            Message::ExcludedProcesses(value) => self.excluded_processes = value,
            Message::ExcludedTitles(value) => self.excluded_titles = value,
            Message::Retention(value) => {
                self.retention = value;
                self.confirm_retention = false;
            }
            Message::MaxSize(value) => {
                self.max_size = value;
                self.confirm_retention = false;
            }
            Message::OcrEnabled(value) => self.config.ocr.enabled = value,
            Message::OcrLanguage(value) => self.ocr_language = value,
            Message::McpEnabled(value) => self.config.mcp.enabled = value,
            Message::McpScreenshots(value) => self.config.mcp.allow_screenshots = value,
            Message::McpMaxAge(value) => self.mcp_max_age = value,
            Message::McpSources(value) => self.mcp_sources = value,
            Message::ConfirmAllSources(value) => self.confirm_all_sources = value,
            Message::LaunchAtLogin(value) => {
                if self.allows_login_change() {
                    self.launch_at_login = Some(value);
                }
            }
            Message::Save => return self.save_task(),
            Message::Saved(result) => {
                self.saving = false;
                match *result {
                    Ok(saved) => {
                        self.confirm_all_sources = false;
                        self.original_text = saved.config_text;
                        self.original = saved.config;
                        self.config = self.original.clone();
                        self.original_viewer_text = saved.viewer_text;
                        self.original_viewer = saved.viewer.clone();
                        self.viewer = saved.viewer;
                        self.note = Some(if saved.changed {
                            if saved.restart_required {
                                "Settings saved. Capture and retention changes take effect after the recorder restarts.".into()
                            } else {
                                "Settings saved.".into()
                            }
                        } else {
                            "No settings changed.".into()
                        });
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Message::Updates(message) => return self.updates.update(message).map(Message::Updates),
        }
        Task::none()
    }

    fn save_task(&mut self) -> Task<Message> {
        if self.saving {
            return Task::none();
        }
        let mut config = self.config.clone();
        let parsed = (|| {
            if self.interval != format!("{:.3}", 1.0 / self.original.capture.fps_candidate) {
                config.capture.fps_candidate =
                    1.0 / parse_f32(&self.interval, "candidate interval", 0.1, f32::MAX)?;
            }
            if self.sensitivity != format!("{:.1}", self.original.capture.change_threshold * 100.0)
            {
                config.capture.change_threshold =
                    parse_f32(&self.sensitivity, "sensitivity", 0.0, 100.0)? / 100.0;
            }
            config.capture.image_quality = parse_u8(&self.quality, "image quality", 0, 100)?;
            config.capture.idle_after_secs = parse_u32(&self.idle, "idle delay", 0, u32::MAX)?;

            config.capture.excluded_displays = parse_display_exclusions(&self.excluded_displays)?;
            config.privacy.excluded_processes = parse_rules(&self.excluded_processes)?;
            config.privacy.excluded_title_patterns = parse_rules(&self.excluded_titles)?;
            config.storage.retention_days =
                parse_u32(&self.retention, "retention days", 0, u32::MAX)?;
            config.storage.max_size_gb =
                parse_f32(&self.max_size, "storage limit", 0.0, 1_000_000.0)?;
            config.ocr.language.clone_from(&self.ocr_language);
            config.mcp.max_age_days = parse_u32(&self.mcp_max_age, "MCP history age", 0, u32::MAX)?;
            config.mcp.sources = list_items(&self.mcp_sources);
            if self
                .display_rows
                .iter()
                .any(|d| !d.order_text.trim().is_empty() && d.order.is_none())
            {
                return Err("Lane order must be a whole number.".into());
            }
            self.viewer.validate()?;
            config.validate()?;
            if config.mcp.enabled
                && config.mcp.sources.is_empty()
                && (!self.original.mcp.enabled || config.mcp.sources != self.original.mcp.sources)
                && !self.confirm_all_sources
            {
                return Err("MCP source list is empty, which shares history from every machine. Check ‘Allow every machine’ to confirm, or list one or more source IDs.".into());
            }
            Ok::<Config, String>(config)
        })();
        let config = match parsed {
            Ok(config) => config,
            Err(error) => {
                self.error = Some(error);
                return Task::none();
            }
        };
        let old = &self.original.storage;
        let days = config.storage.retention_days;
        let limit = config.storage.max_size_gb;
        if !self.confirm_retention
            && ((days > 0 && (old.retention_days == 0 || days < old.retention_days))
                || (limit > 0.0 && (old.max_size_gb == 0.0 || limit < old.max_size_gb)))
        {
            self.confirm_retention = true;
            self.error = Some("This lower limit can permanently delete older history on cleanup. Save again to confirm.".into());
            return Task::none();
        }
        self.confirm_retention = false;
        self.saving = true;
        let path = self.path.clone();
        let expected = self.original_text.clone();
        let viewer_path = self.viewer_path.clone();
        let expected_viewer = self.original_viewer_text.clone();
        let original = self.original.clone();
        let original_viewer = self.original_viewer.clone();
        let viewer = self.viewer.clone();
        let restart_required = config.capture != self.original.capture
            || config.storage != self.original.storage
            || config.ocr != self.original.ocr
            || config.privacy != self.original.privacy;
        Task::perform(
            async move {
                let before = expected.clone();
                let before_viewer = expected_viewer.clone();
                let result = std::thread::spawn(move || {
                    let config_text = if config == original {
                        expected.clone()
                    } else {
                        edit_config(&path, &expected, &config).map_err(|error| error.to_string())?
                    };
                    let viewer_text = if viewer == original_viewer {
                        expected_viewer.clone()
                    } else {
                        viewer_config::edit(&viewer_path, &expected_viewer, &viewer).map_err(
                            |error| format!("{error}. Other settings may already have been saved."),
                        )?
                    };
                    Ok::<(String, String, Config, ViewerConfig), String>((
                        config_text,
                        viewer_text,
                        config,
                        viewer,
                    ))
                })
                .join()
                .map_err(|_| "settings writer stopped unexpectedly".to_owned())?;
                match result {
                    Ok((new_text, new_viewer_text, config, viewer)) => Ok(SaveResult {
                        restart_required,
                        changed: new_text != before || new_viewer_text != before_viewer,
                        config_text: new_text,
                        viewer_text: new_viewer_text,
                        config,
                        viewer,
                    }),
                    Err(error) => Err(error),
                }
            },
            |result| Message::Saved(Box::new(result)),
        )
    }

    fn sync_display_overrides(&mut self) {
        self.viewer.displays = self
            .display_rows
            .iter()
            .filter(|row| row.label.is_some() || row.order.is_some())
            .map(|row| DisplayOverride {
                source: row.source.clone(),
                device: row.device.clone(),
                label: row.label.clone(),
                order: row.order,
            })
            .collect();
    }

    pub(crate) fn view(&self) -> Element<'_, Message> {
        let tabs = [
            (Section::General, "General"),
            (Section::Displays, "Displays"),
            (Section::Privacy, "Privacy"),
            (Section::StorageOcr, "Storage & text"),
            (Section::Integrations, "Integrations"),
            (Section::Updates, "Updates"),
        ];
        let tab_bar = tabs
            .into_iter()
            .fold(row![].spacing(6), |bar, (section, name)| {
                bar.push(
                    button(name)
                        .style(if self.section == section {
                            button::primary
                        } else {
                            button::secondary
                        })
                        .on_press(Message::Section(section)),
                )
            });
        let body = match self.section {
            Section::General => self.general(),
            Section::Displays => self.display_section(),
            Section::Privacy => self.privacy(),
            Section::StorageOcr => self.storage_ocr(),
            Section::Integrations => self.integrations(),
            Section::Updates => self.updates.view().map(Message::Updates),
        };
        let mut footer = row![].spacing(12);
        if let Some(error) = &self.error {
            footer = footer.push(text(error.clone()));
        }
        if let Some(note) = &self.note {
            footer = footer.push(text(note.clone()));
        }
        let save = button(if self.saving {
            "Saving…"
        } else {
            "Save settings"
        });
        let save = if self.saving {
            save
        } else {
            save.on_press(Message::Save)
        };
        container(
            column![tab_bar.wrap(), scrollable(body).height(Fill), footer, save]
                .spacing(12)
                .padding(18),
        )
        .width(Fill)
        .height(Fill)
        .into()
    }

    fn general(&self) -> Element<'_, Message> {
        column![
            text("General & capture").size(20),
            text("Changes to capture cadence, filters and retention apply when the recorder next reads its configuration."),
            field("Candidate interval (seconds)", &self.interval, Message::Interval),
            text("The recorder checks for changes at the configured interval. An unchanged display can extend its previous observation."),
            field("Sensitivity (percent of fingerprint that must change)", &self.sensitivity, Message::Sensitivity),
            field("Image quality (0–100)", &self.quality, Message::Quality),
            field("Idle delay (seconds; 0 disables idle pause)", &self.idle, Message::Idle),
            checkbox(self.config.capture.record_on_launch).label("Record when rsRewind launches").on_toggle(Message::RecordOnLaunch),
            checkbox(self.launch_at_login.unwrap_or(false)).label("Open the rsRewind tray at login").on_toggle_maybe((self.allows_login_change() && self.launch_at_login.is_some()).then_some(Message::LaunchAtLogin)),
            text(if self.allows_login_change() && self.launch_at_login.is_none() {
                "Login status is unavailable until the system check completes."
            } else if self.allows_login_change() {
                "Launch at login opens the tray. Record on launch separately controls whether the recorder starts."
            } else {
                "Launch at login is managed from the default data folder."
            }),
        ].spacing(10).into()
    }

    fn display_section(&self) -> Element<'_, Message> {
        let mut body = column![
            text("Displays").size(20),
            text("Capture exclusions affect what the recorder saves. Labels and order affect how known lanes are presented."),
            field("Excluded full device names (JSON list)", &self.excluded_displays, Message::ExcludedDisplays),
            button(if self.identify_displays { "Hide layout" } else { "Identify displays" })
                .on_press(Message::IdentifyDisplays),

        ].spacing(10);
        let exclusions_valid = parse_display_exclusions(&self.excluded_displays).is_ok();
        if !exclusions_valid {
            body = body.push(
                text("Enter quoted device names in brackets before editing capture inclusion.")
                    .size(13),
            );
        }
        if self.identify_displays {
            body = body.push(text("Layout and capture status come from saved metadata. Some recorders use capture coordinates that differ from the desktop arrangement.").size(13));
        }
        if self.display_rows.is_empty() {
            body = body.push(text("No display history in this view yet."));
        }
        for (index, display) in self.display_rows.iter().enumerate() {
            let is_included = !self
                .config
                .capture
                .excluded_displays
                .iter()
                .any(|name| name == &display.device);
            let mut row =
                column![text(format!("{} · {}", display.source, display.device))].spacing(6);
            let metadata = self.diagnostics.display(&display.source, &display.device);
            let last_active = metadata
                .and_then(crate::diagnostics::State::display_activity)
                .map_or_else(
                    || "No saved observation available".into(),
                    |at| format!("Last recorded {at}"),
                );
            row = row.push(text(last_active).size(13));
            if self.identify_displays {
                if let Some(report) = metadata {
                    let primary = if report.primary { " · primary" } else { "" };
                    row = row.push(
                        text(format!(
                            "{} × {} px · position ({}, {}){primary}",
                            report.width, report.height, report.left, report.top
                        ))
                        .size(13),
                    );
                }
                let status = match (display.source.as_str(), is_included) {
                    ("this", true) => "Included in local capture settings",
                    ("this", false) => "Excluded in local capture settings",
                    _ => "Imported history",
                };
                row = row.push(text(status).size(13));
            }
            if display.source == "this" {
                row = row.push(
                    checkbox(is_included)
                        .label("Include in capture")
                        .on_toggle_maybe(
                            exclusions_valid
                                .then_some(move |value| Message::DisplayIncluded(index, value)),
                        ),
                );
            }
            row = row
                .push(field(
                    "Friendly label (blank uses device name)",
                    display.label.as_deref().unwrap_or(""),
                    move |value| Message::DisplayLabel(index, value),
                ))
                .push(field(
                    "Lane order (optional integer)",
                    &display.order_text,
                    move |value| Message::DisplayOrder(index, value),
                ));
            body = body.push(container(row).padding(10));
        }
        body.into()
    }

    fn privacy(&self) -> Element<'_, Message> {
        column![
            text("Privacy").size(20),
            text(r#"Enter a JSON list, for example ["private", "payroll"]. Use [] to clear a rule list. Changes apply after restart."#),
            field("Excluded process names (quoted list)", &self.excluded_processes, Message::ExcludedProcesses),
            field("Excluded window title patterns (quoted list)", &self.excluded_titles, Message::ExcludedTitles),
            text("Tightening retention can remove old history at the next recorder cleanup. Review your current backup and retention policy before reducing it."),
        ].spacing(10).into()
    }

    fn storage_ocr(&self) -> Element<'_, Message> {
        column![
            text("Storage & text recognition").size(20),
            field(
                "Retain history for days (0 keeps forever)",
                &self.retention,
                Message::Retention
            ),
            field(
                "Soft storage limit in GB (0 disables)",
                &self.max_size,
                Message::MaxSize
            ),
            text(format!(
                "Data folder: {}",
                self.path
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "(unknown)".into())
            )),
            checkbox(self.config.ocr.enabled)
                .label("Use native text recognition")
                .on_toggle(Message::OcrEnabled),
            field(
                "OCR language (BCP-47; blank uses profile languages)",
                &self.ocr_language,
                Message::OcrLanguage
            ),
            self.diagnostics.ocr(),
            self.diagnostics.storage(),
        ]
        .spacing(10)
        .into()
    }

    fn integrations(&self) -> Element<'_, Message> {
        if self.synthetic_demo() {
            return column![
                text("Integrations & access").size(20),
                text("Assistant controls are unavailable in the synthetic demo."),
            ]
            .spacing(10)
            .into();
        }
        let mut body = column![
            text("Integrations & access").size(20),
            text("Local viewing of another product and AI assistant access are separate permissions. This config controls the rsRewind MCP server only."),
            checkbox(self.config.mcp.enabled).label("Enable rsRewind MCP access").on_toggle(Message::McpEnabled),
            checkbox(self.config.mcp.allow_screenshots).label("Allow assistants to receive screenshots").on_toggle(Message::McpScreenshots),
            field("Maximum history age in days (0 disables age limit)", &self.mcp_max_age, Message::McpMaxAge),
            field("Allowed source IDs (comma separated; ‘this’ is this computer)", &self.mcp_sources, Message::McpSources),
            text("An empty source list means every machine in this data folder. MCP tools return local history to the assistant client; that provider may send it to its service. Screenshot permission is independent and off by default."),
            row![button("Copy setup").on_press(Message::CopySetup),button(if self.checking_access { "Testing…" } else { "Test connection" })
                .on_press_maybe((!self.checking_access).then_some(Message::CheckAccess))].spacing(10),
        ].spacing(10);
        let sources = list_items(&self.mcp_sources);
        if self.config.mcp.enabled
            && sources.is_empty()
            && (!self.original.mcp.enabled || sources != self.original.mcp.sources)
        {
            body = body.push(
                checkbox(self.confirm_all_sources)
                    .label("Allow every machine in this data folder")
                    .on_toggle(Message::ConfirmAllSources),
            );
        }
        body.into()
    }
}

fn field<'a>(
    label: &'static str,
    value: &'a str,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    column![
        text(label),
        text_input("", value).on_input(on_input).padding(8)
    ]
    .spacing(4)
    .into()
}

fn parse_f32(value: &str, label: &str, min: f32, max: f32) -> Result<f32, String> {
    let parsed: f32 = value
        .trim()
        .parse()
        .map_err(|_| format!("{label} must be a number"))?;
    if !parsed.is_finite() || parsed < min || parsed > max {
        return Err(format!("{label} must be between {min} and {max}"));
    }
    Ok(parsed)
}

fn parse_u32(value: &str, label: &str, min: u32, max: u32) -> Result<u32, String> {
    let parsed: u32 = value
        .trim()
        .parse()
        .map_err(|_| format!("{label} must be a whole number"))?;
    if parsed < min || parsed > max {
        return Err(format!("{label} must be between {min} and {max}"));
    }
    Ok(parsed)
}

fn parse_u8(value: &str, label: &str, min: u8, max: u8) -> Result<u8, String> {
    let parsed: u8 = value
        .trim()
        .parse()
        .map_err(|_| format!("{label} must be a whole number"))?;
    if parsed < min || parsed > max {
        return Err(format!("{label} must be between {min} and {max}"));
    }
    Ok(parsed)
}

fn rule_text(values: &[String]) -> String {
    serde_json::to_string(values).unwrap_or_default()
}

fn parse_rules(text: &str) -> Result<Vec<String>, String> {
    serde_json::from_str(text)
        .map_err(|_| "Enter each privacy rule as a quoted string inside the list.".into())
}

fn parse_display_exclusions(text: &str) -> Result<Vec<String>, String> {
    serde_json::from_str(text)
        .map_err(|_| "Enter excluded display names as a JSON list of quoted strings.".into())
}

fn list_items(value: &str) -> Vec<String> {
    value
        .split([',', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn nonblank(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_exclusions_keep_commas_and_refuse_edits_to_invalid_lists()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let mut settings = Settings::load(root.path().join("config.toml"))?;
        settings.set_displays(vec![("this".into(), "Studio, Left".into())]);
        let _ = settings.update(Message::ExcludedDisplays(r#"["Studio, Left"]"#.into()));
        assert_eq!(settings.config.capture.excluded_displays, ["Studio, Left"]);

        let malformed = r#"["Studio, Left""#;
        let _ = settings.update(Message::ExcludedDisplays(malformed.into()));
        let _ = settings.update(Message::DisplayIncluded(0, true));
        assert_eq!(settings.excluded_displays, malformed);
        assert_eq!(settings.config.capture.excluded_displays, ["Studio, Left"]);

        let _ = settings.update(Message::ExcludedDisplays(r#"["Studio, Left"]"#.into()));
        let _ = settings.update(Message::DisplayIncluded(0, true));
        assert_eq!(settings.excluded_displays, "[]");
        assert!(settings.config.capture.excluded_displays.is_empty());
        Ok(())
    }

    #[test]
    fn changing_mcp_fields_clears_confirmation() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let mut settings = Settings::load(root.path().join("config.toml"))?;
        let edits = [
            Message::McpEnabled(true),
            Message::McpSources("this".into()),
            Message::McpScreenshots(true),
            Message::McpMaxAge("14".into()),
        ];
        for edit in edits {
            let _ = settings.update(Message::ConfirmAllSources(true));
            assert!(settings.confirm_all_sources);
            let _ = settings.update(edit);
            assert!(!settings.confirm_all_sources);
        }
        assert!(!settings.allows_login_change());
        Ok(())
    }

    #[test]
    fn synthetic_demo_ignores_mcp_and_login_changes() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        std::fs::write(root.path().join(".synthetic-demo"), "")?;
        let mut settings = Settings::load(root.path().join("config.toml"))?;
        for edit in [
            Message::McpEnabled(true),
            Message::McpScreenshots(true),
            Message::McpSources("this".into()),
            Message::ConfirmAllSources(true),
            Message::CheckAccess,
            Message::LaunchAtLogin(true),
        ] {
            let _ = settings.update(edit);
        }
        assert!(!settings.is_dirty());
        assert_eq!(settings.launch_at_login, None);
        assert!(!settings.checking_access);
        assert!(!settings.confirm_all_sources);
        Ok(())
    }
}
