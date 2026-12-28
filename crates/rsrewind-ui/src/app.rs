//! The rsRewind window: search bar, source filter, results, the rewind room, and the detail pane.
//!
//! Search is navigation into time (`docs/design/brief.md`): picking a result cues the room to the
//! moment the text was on screen, in its display's lane, and opens that moment in the detail pane.
//! Every query runs on the history worker; the update loop only sends questions and applies
//! answers, so the window stays responsive whatever SQLite is doing.

mod controls;
mod crop;
mod live;
use crate::{conversation, navigation, settings};
mod viewer;

use live::Position;

use crate::export::{self, ClipFormat, Progress};
use crate::gaps;
use crate::nav::{self, JumpTarget, Motion, Shortcut};
use crate::pick::Picks;
use crate::recorder::{self, Control, Recorder};
use crate::style::{MONO, Tokens, UI_FONT};
use crate::thumb::Bgra;
use crate::timeline::cache::ByteLru;
use crate::timeline::model::{self, Camera, Filament};
use crate::timeline::{self, FrameKey, Moment, Room, Strip};
use crate::worker::{Answer, Ask, FrameAnswer, FramePool, HistoryWorker};
use iced::widget::{
    button, column, container, image, mouse_area, pin, responsive, rich_text, row, scrollable,
    shader, space, span, stack, text, text_input,
};
use iced::{
    Alignment, Color, ContentFit, Element, Fill, FillPortion, Font, Length, Subscription, Task,
    alignment, keyboard, theme, window,
};
use rsrewind_core::{
    DataDir, Gap, SearchHit, SearchQuery, SourceId, TimelineEntry, Timestamp, VisualDetail,
};
use rsrewind_query::{Keyframe, Mark, SourceFilter, SourceInfo, SourceKind, SourceProblem};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

/// Decoded card thumbnails kept in memory (the GPU keeps its own, also bounded).
const THUMB_BUDGET_BYTES: usize = 96 * 1024 * 1024;
/// Card thumbnails are reduced to fit this box.
const THUMB_W: u32 = 480;
const THUMB_H: u32 = 300;
/// The detail picture is reduced to fit this box.
const DETAIL_W: u32 = 2560;
const DETAIL_H: u32 = 1600;
/// Moments loaded around the cursor.
const WINDOW_LIMIT: u32 = 200;
/// Layout size used to decide which pictures to load before the real size is known.
const NOMINAL: (f32, f32) = (1280.0, 640.0);
const SEARCH_LIMIT: u32 = 100;
/// How far back gaps are looked up (from now). Older gaps are not shown yet.
const GAP_HORIZON_MS: i64 = 30 * 86_400_000;
/// The search box, for focusing it from the keyboard (Ctrl+F or `/`).
const SEARCH_ID: &str = "search";
/// The navigator panel's "Go to" and mark-label fields (`g`, Shift+M).
const GOTO_ID: &str = "goto";
const LABEL_ID: &str = "mark-label";
const EDIT_LABEL_ID: &str = "edit-label";
/// Mark labels drawn in the room at once (the nearest).
const ROOM_MARK_LABELS: usize = 6;

pub fn run(data: DataDir, appearance: crate::Appearance) -> iced::Result {
    iced::application(
        move || App::boot(data.clone(), appearance),
        App::update,
        App::view,
    )
    .title(App::title)
    .theme(App::theme)
    .subscription(App::subscription)
    .default_font(UI_FONT)
    .window(window::Settings {
        size: iced::Size::new(1280.0, 800.0),
        min_size: Some(iced::Size::new(960.0, 600.0)),
        maximized: true,
        position: window::Position::Centered,
        ..window::Settings::default()
    })
    .run()
}

#[derive(Debug, Clone)]
pub enum Message {
    Appearance(theme::Mode),
    Preferences(bool),
    Setting(settings::Message),
    Conversation(conversation::Message),
    Actions,
    Control(&'static str),
    Controlled(&'static str, Result<(), String>),
    ShowContext,
    ExportStage(ExportKind),
    BeginCrop,
    ToggleCrop,
    ExportRegion(ExportKind),
    Note,
    CopyNote(String),
    CancelNote,
    Sources(Answer),
    Refreshed(u64, Answer),
    Query(String),
    Searched(u64, Answer),
    Filter(SourceFilter),
    Window(u64, Answer),
    Gaps(u64, Answer),
    /// The recorder's state from `rsrewind status --json`.
    Recorder(Recorder),
    StartRecording,
    StartAtLogin,
    /// A front-door command finished: which one, and how.
    FrontDoor(&'static str, Result<(), String>),
    Thumb(FrameKey, FrameAnswer),
    Timeline(timeline::Event),
    Cue(usize),
    Detail(u64, Answer),
    DetailPicture(u64, FrameKey, FrameAnswer),
    Step(bool),
    Latest,
    Oldest,
    /// The user's marks, re-read after every change.
    Marks(u64, Answer),
    /// Keyframes of the loaded window (for drawing).
    Keyframes(u64, Answer),
    /// The answer to a keyframe step; `true` extends the selection to it.
    SteppedKeyframe(u64, bool, Answer),
    /// The moments of a selection range.
    Ranged(u64, Answer),
    /// Whether an input field had focus when the Mac Control+C shortcut was handled.
    ControlCopy(u64, bool),
    /// Previous/next keyframe or mark; `true` second: extend the selection to it.
    GoKeyframe(bool, bool),
    GoMark(bool, bool),
    JumpMark(i64),
    /// Mark the moment on stage with the label in the panel (empty: none).
    MarkNow,
    MarkLabel(String),
    /// A `rsrewind mark ...` command finished.
    MarkDone(&'static str, Result<(), String>),
    TogglePanel,
    GotoText(String),
    GotoSubmit,
    EditMark(Option<i64>),
    EditText(String),
    SaveEdit,
    AskDelete(Option<i64>),
    DeleteMark(i64),
    ClearPicks,
    /// Ask before an export (`Some`), or drop the question (`None`).
    AskExport(Option<ExportKind>),
    RunExport(ExportKind),
    ExportDone(u64, Result<Exported, String>),
    CancelExport,
    ClipSize(u32),
    /// About ten times a second while an export or a mark command runs (progress, "working").
    Tick,
    Zoom(f64),
    Frame(Instant),
    Key(keyboard::Event),
    /// Double-click on the detail pane's picture.
    OpenSelected,
    Viewer(crate::viewer::Event),
    ViewerPicture(u64, FrameAnswer),
    ViewerDetail(u64, Answer),
    ViewerStepped(u64, bool, Answer),
    CloseViewer,
    ScaleFactor(f32),
}

/// What an export makes. Every kind leaves rsRewind's history (a file, or the clipboard).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    CopyImage,
    CopyGif,
    Png,
    Clip(ClipFormat),
}

impl ExportKind {
    fn label(self) -> &'static str {
        match self {
            Self::CopyImage => "Copying the picture",
            Self::CopyGif => "Copying an animated GIF",
            Self::Png => "Saving a PNG",
            Self::Clip(ClipFormat::Gif) => "Encoding a GIF",
            Self::Clip(ClipFormat::Webm) => "Encoding a WebM (ffmpeg)",
        }
    }
}

/// A finished export.
#[derive(Clone)]
pub enum Exported {
    Saved(std::path::PathBuf),
    /// Full-size RGBA for the clipboard.
    Image(Arc<(u32, u32, Vec<u8>)>),
    Gif(Arc<Vec<u8>>),
}

impl std::fmt::Debug for Exported {
    // Never the pixels: they are screen content.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Saved(path) => f.debug_tuple("Saved").field(path).finish(),
            Self::Gif(bytes) => write!(f, "Gif({} bytes)", bytes.len()),
            Self::Image(image) => write!(f, "Image({}x{})", image.0, image.1),
        }
    }
}

/// An export in progress.
struct Running {
    kind: ExportKind,
    seq: u64,
    progress: Arc<Progress>,
    copy: Option<ClipboardCopy>,
}

#[derive(Clone, Copy)]
struct ClipboardCopy {
    #[cfg(target_os = "macos")]
    revision: isize,
}

impl ClipboardCopy {
    fn begin() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            revision: crate::gif_pasteboard::revision(),
        }
    }
}

struct RangeRequest {
    from: Timestamp,
    to: Timestamp,
    filter: SourceFilter,
    copy: Option<ClipboardCopy>,
}

#[derive(Debug, Clone, PartialEq)]
struct Selection {
    frame: FrameKey,
    at: Timestamp,
}

pub struct App {
    tokens: Tokens,
    appearance: crate::Appearance,
    worker: Option<HistoryWorker>,
    frames: Option<FramePool>,
    fatal: Option<String>,

    preferences: Result<settings::Settings, String>,
    settings_open: bool,
    conversation: conversation::State,
    pending_navigation: Option<i64>,
    gaps_checked: Instant,
    evidence_at: Option<Timestamp>,
    actions_open: bool,
    context_open: bool,
    confirm_forget: Option<(&'static str, Instant)>,
    note_preview: Option<String>,
    position: Position,
    poll_seq: u64,
    refresh_pending: bool,
    refresh_error: bool,
    layout: Vec<(Option<SourceId>, String)>,
    preferred_lane: Option<(Option<SourceId>, Option<String>)>,
    sources: Vec<SourceInfo>,
    problems: Vec<SourceProblem>,
    sources_loaded: bool,
    /// Each recorded display belongs to exactly one source, even if names repeat.
    lanes: Vec<(Option<SourceId>, Option<String>)>,
    /// Accent of each source, by its place in the full list (stable across filters).
    accents: HashMap<Option<SourceId>, usize>,
    filter: SourceFilter,

    query: String,
    search_seq: u64,
    hits: Vec<SearchHit>,
    matched: HashSet<FrameKey>,
    search_error: Option<String>,
    selected_hit: Option<usize>,

    camera: Camera,
    first: f64,
    last: f64,
    /// The camera moving to a target (glide or cue; see `nav::Motion`).
    cue: Option<Motion>,
    window_seq: u64,
    window_center: Option<f64>,
    moments: Vec<Moment>,
    hovered: Option<usize>,
    /// Gaps over the recent history (see `load_gaps`), oldest first.
    gaps: Vec<Gap>,
    gaps_seq: u64,
    /// What the last step jumped over, and where it landed (shown while the camera stays there).
    skipped: Option<(Vec<Gap>, f64)>,
    /// Runs `rsrewind` subcommands for the front-door buttons and the status chip.
    control: Control,
    recorder: Recorder,
    /// A front-door command is running.
    starting: bool,
    /// Whether this window has already made sure the tray icon is up (once per window).
    tray_ensured: bool,
    /// One line about the last front-door command (an error, or "starts at login").
    front_note: Option<String>,

    thumbs: ByteLru<FrameKey, Arc<Bgra>>,
    pending: HashSet<FrameKey>,
    broken: HashSet<FrameKey>,

    selection: Option<Selection>,
    detail_seq: u64,
    detail: Option<VisualDetail>,
    detail_picture: Option<(FrameKey, image::Handle)>,

    /// The user's marks, oldest first, and the panel that lists them.
    marks: Vec<Mark>,
    /// Their moments (Unix ms), for the room.
    mark_times: Vec<f64>,
    marks_seq: u64,
    panel_open: bool,
    mark_label: String,
    goto_text: String,
    editing: Option<(i64, String)>,
    confirm_delete: Option<i64>,
    /// When the running `rsrewind mark` command started, if one is running.
    marking: Option<Instant>,
    /// This folder's own store is older than this build: the next mark command migrates it.
    store_behind: bool,
    /// The Tick chain is running.
    ticking: bool,
    /// Keyframes of the loaded window, and their pictures (for the cards' tabs).
    keyframes: Vec<Keyframe>,
    keyed: HashSet<FrameKey>,
    keyframes_seq: u64,
    step_seq: u64,
    /// One line about the last navigation or mark action.
    nav_note: Option<String>,
    /// The multi-frame selection, and its pictures (for drawing).
    picks: Picks,
    picked: HashSet<FrameKey>,
    range_seq: u64,
    range_ask: Option<RangeRequest>,
    range_error: Option<String>,
    /// The data folder (exports go to its `exports/`).
    data_root: std::path::PathBuf,
    /// An `ffmpeg` executable on PATH, for WebM (looked up once, at start).
    ffmpeg: Option<std::path::PathBuf>,
    clip_size: u32,
    confirm_export: Option<ExportKind>,
    exporting: Option<Running>,
    export_seq: u64,
    export_note: Option<String>,
    /// Created on first copy and kept: on X11 the copied picture lives as long as its owner.
    clipboard: Option<arboard::Clipboard>,

    /// The full-window image viewer, when open.
    viewer: Option<viewer::ViewerState>,
    viewer_seq: u64,
    /// The window's scale factor (physical / logical pixels), for the viewer's 100 %.
    scale_factor: f32,
}

impl App {
    fn boot(data: DataDir, appearance: crate::Appearance) -> (Self, Task<Message>) {
        let preferences = settings::Settings::load(data.config_file());
        let control = Control::new(data.root().to_path_buf());
        let data_root = data.root().to_path_buf();
        // What an export that died with a previous window left (scratch frames, part files).
        {
            let exports = export::exports_dir(&data_root);
            let _ = std::thread::Builder::new()
                .name("rsrewind-ui-sweep".into())
                .spawn(move || export::sweep(&exports));
        }
        let (worker, frames, fatal) = match HistoryWorker::start(data) {
            Ok((worker, frames)) => (Some(worker), Some(frames), None),
            Err(error) => (None, None, Some(format!("could not start: {error}"))),
        };
        let now = Timestamp::now().0 as f64;
        let app = Self {
            tokens: match appearance {
                crate::Appearance::Light => Tokens::LIGHT,
                crate::Appearance::Dark | crate::Appearance::System => Tokens::DARK,
            },
            appearance,
            worker,
            frames,
            fatal,
            preferences,
            settings_open: false,
            conversation: conversation::State::new(data_root.join(".synthetic-demo").is_file()),
            pending_navigation: None,
            gaps_checked: Instant::now(),
            evidence_at: None,
            actions_open: false,
            context_open: false,
            confirm_forget: None,
            note_preview: None,
            position: Position::Live,
            poll_seq: 0,
            refresh_pending: false,
            refresh_error: false,
            layout: Vec::new(),
            preferred_lane: data_root
                .join(".synthetic-demo")
                .is_file()
                .then(|| (None, Some("BB-right-full-device-id".into()))),
            sources: Vec::new(),
            problems: Vec::new(),
            sources_loaded: false,
            lanes: Vec::new(),
            accents: HashMap::new(),
            filter: SourceFilter::All,
            query: String::new(),
            search_seq: 0,
            hits: Vec::new(),
            matched: HashSet::new(),
            search_error: None,
            selected_hit: None,
            camera: Camera::new(now, 3_600_000.0),
            first: now,
            last: now,
            cue: None,
            window_seq: 0,
            window_center: None,
            moments: Vec::new(),
            hovered: None,
            gaps: Vec::new(),
            gaps_seq: 0,
            skipped: None,
            control,
            recorder: Recorder::Unknown,
            starting: false,
            tray_ensured: false,
            front_note: None,
            thumbs: ByteLru::new(),
            pending: HashSet::new(),
            broken: HashSet::new(),
            selection: None,
            detail_seq: 0,
            detail: None,
            detail_picture: None,
            marks: Vec::new(),
            mark_times: Vec::new(),
            marks_seq: 0,
            panel_open: false,
            mark_label: String::new(),
            goto_text: String::new(),
            editing: None,
            confirm_delete: None,
            marking: None,
            store_behind: false,
            ticking: false,
            keyframes: Vec::new(),
            keyed: HashSet::new(),
            keyframes_seq: 0,
            step_seq: 0,
            nav_note: None,
            picks: Picks::default(),
            picked: HashSet::new(),
            range_seq: 0,
            range_ask: None,
            range_error: None,
            data_root,
            ffmpeg: export::find_ffmpeg(),
            clip_size: export::DEFAULT_CLIP_SIZE,
            confirm_export: None,
            exporting: None,
            export_seq: 0,
            export_note: None,
            clipboard: None,
            viewer: None,
            viewer_seq: 0,
            scale_factor: 1.0,
        };
        let sources = app.ask(Ask::Sources, Message::Sources);
        let sources = Task::batch([
            sources,
            app.ask(Ask::Marks, |a| Message::Marks(0, a)),
            Task::perform(
                app.control.status(std::time::Duration::ZERO),
                Message::Recorder,
            ),
        ]);
        let theme = if appearance == crate::Appearance::System {
            iced::system::theme().map(Message::Appearance)
        } else {
            Task::none()
        };
        #[cfg(target_os = "macos")]
        let sources = Task::batch([
            sources,
            crate::macos_menu::install().map_or_else(Task::none, |rx| {
                Task::run(rx, |()| Message::Preferences(true))
            }),
        ]);
        (app, Task::batch([sources, theme]))
    }

    fn title(&self) -> String {
        if self.conversation.is_synthetic() {
            "rsRewind — Synthetic demo".into()
        } else if self.conversation.protect_window() {
            "rsRewind — Private conversation".into()
        } else {
            "rsRewind".into()
        }
    }

    fn theme(&self) -> iced::Theme {
        self.tokens.theme()
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![keyboard::listen().map(Message::Key)];
        if self.appearance == crate::Appearance::System {
            subs.push(iced::system::theme_changes().map(Message::Appearance));
        }
        // Frames drive the camera's motion (an export's progress redraws on the slower Tick).
        if self.cue.is_some() {
            subs.push(window::frames().map(Message::Frame));
        }
        Subscription::batch(subs)
    }

    fn ask(&self, ask: Ask, done: impl Fn(Answer) -> Message + Send + 'static) -> Task<Message> {
        match &self.worker {
            Some(worker) => Task::perform(worker.ask(ask), done),
            None => Task::none(),
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        if matches!(
            message,
            Message::RunExport(_) | Message::MarkNow | Message::TogglePanel
        ) {
            self.context_open = false;
        }
        self.hold_for_input(&message);
        match message {
            Message::Preferences(open) => self.preferences(open),
            Message::Setting(message) => self.setting(message),
            Message::Conversation(message) => self.conversation_message(message),
            Message::Actions => {
                self.confirm_forget = None;
                self.actions_open = !self.actions_open;
                self.context_open = false;
                Task::none()
            }
            Message::Control(action) => self.recorder_action(action),
            Message::Controlled(action, result) => self.controlled(action, result),
            Message::ToggleCrop => {
                if let Some(v) = self.viewer.as_mut() {
                    v.cropping = !v.cropping;
                    v.region = None;
                }
                Task::none()
            }
            Message::BeginCrop => {
                self.context_open = false;
                self.hold();
                let open = self.open_selected();
                if let Some(viewer) = self.viewer.as_mut() {
                    viewer.cropping = true;
                }
                open
            }
            Message::ExportRegion(kind) => self.export_region(kind),
            Message::ExportStage(kind) => {
                self.context_open = false;
                self.export_scoped(
                    kind,
                    (kind == ExportKind::CopyImage).then(ClipboardCopy::begin),
                    None,
                    true,
                )
            }
            Message::ShowContext => {
                self.hold();
                self.context_open = !self.context_open;
                self.actions_open = false;
                Task::none()
            }
            Message::Note => {
                self.note_preview = Some(self.note_context());
                self.context_open = false;
                Task::none()
            }
            Message::CancelNote => {
                self.note_preview = None;
                Task::none()
            }
            Message::CopyNote(note) => {
                let current = self.note_preview.take();
                if current.as_ref() == Some(&note) && self.note_context() == note {
                    iced::clipboard::write(note)
                } else {
                    Task::none()
                }
            }
            Message::Refreshed(seq, answer) => self.apply_refresh(seq, answer),
            Message::Appearance(mode) => {
                if self.appearance == crate::Appearance::System {
                    self.tokens = Tokens::for_mode(mode);
                }
                Task::none()
            }
            Message::Sources(Answer::Sources {
                sources,
                problems,
                own_schema,
            }) => {
                self.replace_sources(sources, problems, own_schema);
                self.camera.cursor = self.last;
                let navigation = self.navigation();
                let refresh = if self.evidence_at.is_some() {
                    Task::none()
                } else {
                    self.poll_history(true)
                };
                Task::batch([refresh, self.load_gaps(), navigation])
            }
            Message::Sources(Answer::Failed(error)) => {
                self.fatal = Some(error);
                Task::none()
            }
            Message::Sources(_) => Task::none(),
            Message::Query(query) => {
                self.query = query;
                Task::batch([
                    self.search(),
                    self.conversation
                        .search(&self.query)
                        .map(Message::Conversation),
                ])
            }
            Message::Searched(seq, answer) => {
                if seq != self.search_seq {
                    return Task::none();
                }
                match answer {
                    Answer::Search(hits) => {
                        self.matched = hits.iter().map(|h| (h.source, h.visual_state_id)).collect();
                        self.selected_hit = self
                            .selected_hit
                            .and_then(|idx| self.hits.get(idx))
                            .and_then(|old| {
                                hits.iter().position(|h| {
                                    (h.source, h.visual_state_id)
                                        == (old.source, old.visual_state_id)
                                })
                            });
                        self.hits = hits;
                        self.search_error = None;
                    }
                    Answer::Failed(error) => self.search_error = Some(error),
                    _ => {}
                }
                Task::none()
            }
            Message::Filter(filter) => {
                if self.filter != filter {
                    self.clear_picks();
                    self.moments.clear();
                    self.lanes.clear();
                    self.hovered = None;
                }
                self.poll_seq += 1;
                self.window_seq += 1;
                self.filter = filter;
                self.preferred_lane = None;
                self.fit_bounds();
                self.camera.cursor = self.camera.cursor.clamp(self.first, self.last);
                if self
                    .selection
                    .as_ref()
                    .is_some_and(|s| !filter.admits(s.frame.0))
                {
                    self.selection = None;
                    self.detail = None;
                    self.detail_picture = None;
                }
                Task::batch([self.poll_history(true), self.search(), self.load_gaps()])
            }
            Message::Window(seq, answer) => {
                if seq != self.window_seq {
                    return Task::none();
                }
                let mut keyframes = Task::none();
                if let Answer::Window(entries) = answer {
                    self.set_moments(entries);
                    keyframes = self.load_keyframes();
                }
                // The first load (or a new filter) puts the moment at the cursor on the stage.
                let follow = if self.evidence_at.is_some() {
                    self.show_evidence()
                } else if self.selection.is_none() {
                    self.follow_cursor()
                } else {
                    Task::none()
                };
                Task::batch([self.load_thumbs(), follow, keyframes])
            }
            Message::Gaps(seq, answer) => {
                if seq == self.gaps_seq
                    && let Answer::Gaps(gaps) = answer
                {
                    self.gaps = gaps;
                }
                Task::none()
            }
            Message::Recorder(state) => {
                let state_changed = self.recorder != state;
                self.recorder = state;
                // Marks may change from elsewhere (the command line, another window): re-read them
                // as often as the recorder's state.
                let mut next = Task::batch([
                    Task::perform(self.control.status(recorder::POLL), Message::Recorder),
                    self.load_marks(),
                ]);
                // A recorder that is running without its tray icon (started from the command line, or
                // at login before the icon was part of that) gets one when the window opens. `rsrewind
                // tray` exits at once if an icon is already up, so this is safe to ask once.
                if !self.conversation.is_synthetic()
                    && !self.tray_ensured
                    && (state.is_recording() || state == Recorder::Paused)
                {
                    self.tray_ensured = true;
                    next = Task::batch([
                        next,
                        Task::perform(self.control.run(&["tray"]), |r| {
                            Message::FrontDoor("tray", r)
                        }),
                    ]);
                }
                if self.sources_loaded {
                    if state_changed || self.gaps_checked.elapsed().as_secs() >= 300 {
                        next = Task::batch([next, self.load_gaps()]);
                    }
                    next = Task::batch([
                        next,
                        self.poll_history(false),
                        self.navigation(),
                        self.poll_conversation(),
                    ]);
                }
                next
            }
            Message::StartRecording => {
                if self.conversation.is_synthetic() {
                    return Task::none();
                }
                if self.starting {
                    return Task::none();
                }
                self.starting = true;
                self.front_note = None;
                Task::perform(self.control.run(&["start"]), |r| {
                    Message::FrontDoor("start", r)
                })
            }
            Message::StartAtLogin => {
                if !self
                    .preferences
                    .as_ref()
                    .is_ok_and(settings::Settings::allows_login_change)
                {
                    return Task::none();
                }
                self.front_note = None;
                Task::perform(self.control.run(&["tray", "--autostart", "on"]), |r| {
                    Message::FrontDoor("login", r)
                })
            }
            Message::FrontDoor(what, result) => {
                if what == "start" {
                    self.starting = false;
                }
                match (what, result) {
                    // Recording: also bring up the tray icon (it exits at once if one is running).
                    ("start", Ok(())) => {
                        self.recorder = Recorder::Recording;
                        return Task::batch([
                            Task::perform(self.control.run(&["tray"]), |r| {
                                Message::FrontDoor("tray", r)
                            }),
                            self.ask(Ask::Sources, Message::Sources),
                        ]);
                    }
                    ("start", Err(e)) => {
                        self.front_note = Some(format!("Could not start recording: {e}"))
                    }
                    ("login", Ok(())) => {
                        self.front_note = Some("rsRewind will start when you log in.".into());
                    }
                    ("login", Err(e)) => {
                        self.front_note = Some(format!("Could not set that up: {e}"))
                    }
                    // The tray is a convenience; a failure there is not worth a message.
                    _ => {}
                }
                Task::none()
            }
            Message::Thumb(key, answer) => {
                self.pending.remove(&key);
                match answer {
                    FrameAnswer::Ready(picture) => {
                        let bytes = picture.bytes();
                        self.thumbs.insert(key, picture, bytes);
                        let visible = self.visible_frames();
                        let evicted = self
                            .thumbs
                            .evict_to(THUMB_BUDGET_BYTES, |k| visible.contains(k));
                        tracing::debug!(
                            evicted = evicted.len(),
                            cached_bytes = self.thumbs.bytes(),
                            "thumbnail cached"
                        );
                    }
                    FrameAnswer::Failed(reason) => {
                        // The reason names a file and an error, never screen content.
                        tracing::debug!(%reason, "picture unavailable");
                        self.broken.insert(key);
                    }
                    // Pushed out of the bounded queue by newer requests: ask again if it is
                    // still on screen.
                    FrameAnswer::Dropped if self.visible_frames().contains(&key) => {
                        return self.load_thumbs();
                    }
                    FrameAnswer::Dropped => {}
                }
                Task::none()
            }
            Message::Timeline(timeline::Event::Context(index)) => {
                let select = self.update(Message::Timeline(timeline::Event::Select {
                    index,
                    extend: false,
                    toggle: false,
                }));
                self.context_open = true;
                select
            }
            Message::Timeline(timeline::Event::Scrub(cursor)) => {
                self.cue = None;
                self.evidence_at = None;
                self.camera.cursor = cursor;
                Task::batch([
                    self.poll_conversation(),
                    self.refresh_window(false),
                    self.load_thumbs(),
                    self.follow_cursor(),
                ])
            }
            Message::Timeline(timeline::Event::Range(from, to)) => {
                self.picks.clear();
                self.picked.clear();
                self.request_range(Timestamp(from.round() as i64), Timestamp(to.round() as i64))
            }
            Message::Timeline(timeline::Event::Hover(index)) => {
                self.hovered = index;
                Task::none()
            }
            Message::Timeline(timeline::Event::Open(frame)) => self.open_from_room(frame),
            Message::OpenSelected => self.open_selected(),
            Message::Viewer(event) => self.viewer_event(event),
            Message::ViewerPicture(seq, answer) => self.viewer_picture(seq, answer),
            Message::ViewerDetail(seq, answer) => self.viewer_detail(seq, answer),
            Message::ViewerStepped(seq, forward, answer) => {
                self.viewer_stepped(seq, forward, answer)
            }
            Message::CloseViewer => self.close_viewer(),
            Message::ScaleFactor(factor) => {
                self.scale_factor = factor;
                Task::none()
            }
            Message::Timeline(timeline::Event::Select {
                index,
                extend,
                toggle,
            }) => {
                let Some(moment) = self.moments.get(index) else {
                    return Task::none();
                };
                let entry = moment.entry.clone();
                self.preferred_lane = Some((entry.source, entry.monitor.clone()));
                // Shift with nothing to extend from (no anchor, nothing on stage) is a plain click.
                if extend && !toggle && (self.picks.has_anchor() || self.selection.is_some()) {
                    return self.extend_to(entry.started_at);
                }
                self.selection_changed();
                if toggle {
                    self.picks.toggle(&entry);
                    self.picked = self.picks.frames();
                    return Task::none();
                }
                if let Some(at) = self.evidence_at
                    && entry.started_at <= at
                    && entry.ended_at >= at
                {
                    let frame = (entry.source, entry.visual_state_id);
                    self.selection = Some(Selection {
                        frame,
                        at: entry.started_at,
                    });
                    self.picks.single(&entry);
                    self.picked = self.picks.frames();
                    return self.open_detail(frame, entry.media_path);
                }
                self.evidence_at = None;
                self.picks.single(&entry);
                self.picked = self.picks.frames();
                self.selected_hit = None;
                self.select(&entry)
            }
            Message::Cue(index) => {
                let Some(hit) = self.hits.get(index).cloned() else {
                    return Task::none();
                };
                self.selected_hit = Some(index);
                self.preferred_lane = Some((hit.source, hit.monitor.clone()));
                // Cue to the moment the text was on screen (the earliest matching observation),
                // not to when the picture was first captured.
                let frame = (hit.source, hit.visual_state_id);
                self.selection = Some(Selection {
                    frame,
                    at: hit.timestamp,
                });
                self.cue_to(hit.timestamp.0 as f64);
                Task::batch([
                    self.open_detail(frame, hit.media_path.clone()),
                    self.refresh_window(true),
                ])
            }
            Message::Detail(seq, answer) => {
                if seq == self.detail_seq
                    && let Answer::Detail(detail) = answer
                {
                    self.detail = detail;
                }
                Task::none()
            }
            Message::DetailPicture(seq, key, answer) => {
                if seq == self.detail_seq
                    && let FrameAnswer::Ready(picture) = answer
                {
                    let handle =
                        image::Handle::from_rgba(picture.width, picture.height, picture.to_rgba());
                    self.detail_picture = Some((key, handle));
                }
                Task::none()
            }
            Message::Step(forward) => self.step(forward, false),
            Message::Oldest => {
                self.cue_to(self.first);
                self.refresh_window(true)
            }
            Message::Marks(seq, answer) => {
                if seq == self.marks_seq {
                    match answer {
                        Answer::Marks(marks) => {
                            self.mark_times = marks.iter().map(|m| m.at.0 as f64).collect();
                            self.marks = marks;
                        }
                        Answer::Failed(error) => self.nav_note = Some(error),
                        _ => {}
                    }
                }
                Task::none()
            }
            Message::Keyframes(seq, answer) => {
                if seq == self.keyframes_seq
                    && let Answer::Keyframes(keyframes) = answer
                {
                    self.keyed = keyframes
                        .iter()
                        .map(|k| (k.source, k.visual_state_id))
                        .collect();
                    self.keyframes = keyframes;
                }
                Task::none()
            }
            Message::GoKeyframe(forward, extend) => {
                self.step_seq += 1;
                let seq = self.step_seq;
                let from = Timestamp(self.target_cursor().round() as i64);
                self.ask(
                    Ask::StepKeyframe {
                        filter: self.filter,
                        from,
                        forward,
                    },
                    move |a| Message::SteppedKeyframe(seq, extend, a),
                )
            }
            Message::SteppedKeyframe(seq, extend, answer) => {
                if seq != self.step_seq {
                    return Task::none();
                }
                match answer {
                    Answer::StepKeyframe(Some(k)) => {
                        self.nav_note = Some(format!(
                            "Keyframe · {} · {}",
                            k.kind.describe(),
                            format_time(k.at.0)
                        ));
                        self.jump(k.at.0 as f64, extend)
                    }
                    Answer::StepKeyframe(None) => {
                        self.nav_note = Some("No more keyframes that way.".into());
                        Task::none()
                    }
                    Answer::Failed(error) => {
                        self.nav_note = Some(error);
                        Task::none()
                    }
                    _ => Task::none(),
                }
            }
            Message::GoMark(forward, extend) => {
                let times = self.marks.iter().map(|m| m.at.0);
                match nav::neighbour(times, self.target_cursor(), forward) {
                    Some(at) => {
                        self.nav_note = self.marks.iter().find(|m| m.at.0 == at).map(mark_title);
                        self.jump(at as f64, extend)
                    }
                    None => {
                        self.nav_note = Some(if self.marks.is_empty() {
                            "No marks yet: press M to mark the moment on stage.".into()
                        } else {
                            "No more marks that way.".into()
                        });
                        Task::none()
                    }
                }
            }
            Message::JumpMark(id) => {
                let Some(mark) = self.marks.iter().find(|m| m.id == id) else {
                    return Task::none();
                };
                let at = mark.at.0 as f64;
                self.nav_note = Some(mark_title(mark));
                // In case it changed elsewhere since the list was read.
                Task::batch([self.jump(at, false), self.load_marks()])
            }
            Message::MarkNow => self.mark_now(),
            Message::MarkLabel(label) => {
                self.mark_label = label;
                Task::none()
            }
            Message::MarkDone(what, result) => {
                self.marking = None;
                match result {
                    Ok(()) => {
                        if what == "add" {
                            self.mark_label.clear();
                        }
                        self.editing = None;
                        self.confirm_delete = None;
                    }
                    Err(error) if nav::mark_gone(&error) => {
                        self.editing = None;
                        self.confirm_delete = None;
                        self.nav_note = Some(
                            "That mark was changed or removed elsewhere; the list is reloaded."
                                .into(),
                        );
                    }
                    Err(error) => {
                        self.nav_note = Some(format!("Could not {what} the mark: {error}"))
                    }
                }
                if what == "add" {
                    // The command migrated the store if it was behind.
                    self.store_behind = false;
                }
                self.load_marks()
            }
            Message::TogglePanel => {
                self.panel_open = !self.panel_open;
                self.editing = None;
                self.confirm_delete = None;
                Task::none()
            }
            Message::GotoText(text) => {
                self.goto_text = text;
                Task::none()
            }
            Message::GotoSubmit => match nav::parse_jump(&self.goto_text, chrono::Local::now()) {
                Ok(JumpTarget::Latest) => self.update(Message::Latest),
                Ok(JumpTarget::Oldest) => self.update(Message::Oldest),
                Ok(JumpTarget::At(ms)) => {
                    let target = ms as f64;
                    self.nav_note = Some(if target < self.first || target > self.last {
                        format!(
                            "{} is outside the history shown; went to the nearest end.",
                            format_time(ms)
                        )
                    } else {
                        format!("Went to {}", format_time(ms))
                    });
                    self.jump(target, false)
                }
                Err(error) => {
                    self.nav_note = Some(error);
                    Task::none()
                }
            },
            Message::EditMark(id) => {
                self.confirm_delete = None;
                self.editing = id.and_then(|id| {
                    self.marks
                        .iter()
                        .find(|m| m.id == id)
                        .map(|m| (id, m.label.clone()))
                });
                Task::none()
            }
            Message::EditText(text) => {
                if let Some((_, label)) = self.editing.as_mut() {
                    *label = text;
                }
                Task::none()
            }
            Message::SaveEdit => {
                let Some((id, label)) = self.editing.clone() else {
                    return Task::none();
                };
                self.run_mark(
                    "rename",
                    vec![
                        "mark".into(),
                        "rename".into(),
                        id.to_string(),
                        "--label-stdin".into(),
                    ],
                    Some(label),
                )
            }
            Message::AskDelete(id) => {
                self.editing = None;
                self.confirm_delete = id;
                Task::none()
            }
            Message::DeleteMark(id) => self.run_mark(
                "remove",
                vec!["mark".into(), "remove".into(), id.to_string()],
                None,
            ),
            Message::Ranged(seq, answer) => {
                if seq != self.range_seq {
                    return Task::none();
                }
                let Some(request) = self.range_ask.take() else {
                    return Task::none();
                };
                match answer {
                    Answer::Between { entries, truncated } => {
                        self.picks.apply_range(
                            entries,
                            truncated,
                            (request.from, request.to),
                            |s| request.filter.admits(s),
                        );
                        self.picked = self.picks.frames();
                        if self.picks.is_empty() {
                            self.range_error =
                                Some("No recorded moments start in that range.".into());
                        }
                        if let Some(copy) = request.copy
                            && !self.picks.is_empty()
                        {
                            return self.copy_selection(copy);
                        }
                    }
                    answer => {
                        self.picks.clear();
                        self.picked.clear();
                        self.range_error = Some(match answer {
                            Answer::Failed(error) => error,
                            _ => {
                                "Could not load the selected range. Try selecting it again.".into()
                            }
                        });
                    }
                }
                Task::none()
            }
            Message::ControlCopy(seq, focused) => {
                if !focused
                    && seq == self.range_seq
                    && (self.range_ask.is_some() || !self.picks.is_empty())
                {
                    return self.copy_selection(ClipboardCopy::begin());
                }
                Task::none()
            }
            Message::ClearPicks => {
                self.clear_picks();
                Task::none()
            }
            Message::AskExport(kind) => {
                self.confirm_export = kind;
                if kind.is_some() {
                    self.panel_open = true;
                }
                Task::none()
            }
            Message::RunExport(kind) => {
                let copy = matches!(kind, ExportKind::CopyImage | ExportKind::CopyGif)
                    .then(ClipboardCopy::begin);
                self.run_export(kind, copy)
            }
            Message::ExportDone(seq, result) => {
                let Some(running) = self.exporting.as_ref().filter(|r| r.seq == seq) else {
                    return Task::none();
                };
                let cancelled = running.progress.cancelled();
                let copy = running.copy;
                self.exporting = None;
                self.export_note = Some(match result {
                    Ok(Exported::Saved(path)) => format!("Saved {}", path.display()),
                    Ok(Exported::Image(_) | Exported::Gif(_)) if cancelled => {
                        "Export cancelled.".into()
                    }
                    #[cfg(target_os = "macos")]
                    Ok(Exported::Image(_))
                        if copy.is_some_and(|copy| {
                            copy.revision != crate::gif_pasteboard::revision()
                        }) =>
                    {
                        crate::gif_pasteboard::CHANGED.into()
                    }
                    Ok(Exported::Image(image)) => self.put_on_clipboard(&image),
                    Ok(Exported::Gif(bytes)) => {
                        #[cfg(target_os = "macos")]
                        {
                            copy.ok_or("Could not confirm clipboard ownership.")
                                .and_then(|copy| crate::gif_pasteboard::copy(&bytes, copy.revision))
                                .map_or_else(str::to_owned, |()| {
                                    "Copied an animated GIF. Paste into an app that accepts GIFs."
                                        .into()
                                })
                        }
                        #[cfg(not(target_os = "macos"))]
                        {
                            let _ = (bytes, copy);
                            "Use Save GIF in the export panel.".into()
                        }
                    }
                    Err(error) if error == export::CANCELLED => "Export cancelled.".into(),
                    Err(error) => format!("Export failed: {error}"),
                });
                Task::none()
            }
            Message::CancelExport => {
                if let Some(running) = &self.exporting {
                    running.progress.cancel();
                }
                Task::none()
            }
            Message::Tick => {
                if self.exporting.is_some() || self.marking.is_some() {
                    tick()
                } else {
                    self.ticking = false;
                    Task::none()
                }
            }
            Message::ClipSize(size) => {
                self.clip_size = size;
                Task::none()
            }
            Message::Latest => {
                self.evidence_at = None;
                self.position = Position::Live;
                self.cue = None;
                self.poll_history(true)
            }
            Message::Zoom(factor) => {
                self.camera = self.camera.zoomed(factor);
                Task::batch([self.refresh_window(true), self.load_thumbs()])
            }
            Message::Frame(now) => {
                if let Some(motion) = self.cue {
                    let (cursor, done) = motion.at(now);
                    self.camera.cursor = cursor;
                    if done {
                        self.cue = None;
                        return Task::batch([self.load_thumbs(), self.follow_cursor()]);
                    }
                }
                Task::none()
            }
            Message::Key(keyboard::Event::KeyPressed { key, modifiers, .. })
                if modifiers.command() && key.as_ref() == keyboard::Key::Character(",") =>
            {
                self.preferences(true)
            }
            Message::Key(keyboard::Event::KeyPressed { key, .. }) if self.settings_open => {
                if key.as_ref() == keyboard::Key::Named(keyboard::key::Named::Escape) {
                    return self.preferences(false);
                }
                Task::none()
            }
            Message::Key(keyboard::Event::KeyPressed { key, .. }) if self.viewer.is_some() => {
                self.viewer_key(key.as_ref()).unwrap_or_else(Task::none)
            }
            Message::Key(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(key),
                modifiers,
                ..
            }) if modifiers.alt()
                && self.conversation.visible()
                && matches!(
                    key,
                    keyboard::key::Named::ArrowDown | keyboard::key::Named::ArrowUp
                ) =>
            {
                self.conversation_message(conversation::Message::Step(
                    key == keyboard::key::Named::ArrowDown,
                ))
            }
            // Ctrl+F or `/` jumps to the search box (a `/` typed into the box is the box's own).
            Message::Key(keyboard::Event::KeyPressed { key, modifiers, .. })
                if is_find_key(key.as_ref(), modifiers) =>
            {
                iced::widget::operation::focus(SEARCH_ID)
            }
            Message::Key(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                match nav::shortcut(key.as_ref(), modifiers) {
                    Some(shortcut) => self.shortcut(shortcut),
                    None => Task::none(),
                }
            }
            Message::Key(_) => Task::none(),
        }
    }

    fn accent(&self, source: Option<SourceId>) -> usize {
        self.accents.get(&source).copied().unwrap_or(0)
    }

    /// Scrub bounds for the sources the filter admits.
    fn fit_bounds(&mut self) {
        let admitted = self.sources.iter().filter(|s| self.filter.admits(s.source));
        let first = admitted.clone().filter_map(|s| s.first).min();
        let last = admitted.filter_map(|s| s.last).max();
        if let (Some(first), Some(last)) = (first, last) {
            self.first = first.0 as f64;
            self.last = last.0 as f64;
        }
    }

    /// Gaps over the most recent [`GAP_HORIZON_MS`] of the admitted history, up to now (an imported
    /// machine's gaps stop at the last thing it sent). Reloaded with the source list or filter.
    fn load_gaps(&mut self) -> Task<Message> {
        if !self.sources_loaded {
            return Task::none();
        }
        self.gaps_checked = Instant::now();
        self.gaps_seq += 1;
        let seq = self.gaps_seq;
        let to = Timestamp::now();
        let from = Timestamp((self.first as i64).max(to.0 - GAP_HORIZON_MS));
        self.ask(
            Ask::Gaps {
                filter: self.filter,
                from,
                to,
            },
            move |a| Message::Gaps(seq, a),
        )
    }

    /// Lines explaining the gaps the camera is in, or the ones the last step jumped over.
    fn gap_notes(&self) -> Vec<(String, bool)> {
        let cursor = self.cue.map_or(self.camera.cursor, |c| c.to);
        let jumped = self
            .skipped
            .as_ref()
            .filter(|(_, landed)| (landed - cursor).abs() < 1.0)
            .map(|(gaps, _)| gaps.iter().collect::<Vec<_>>());
        let (gaps, verb) = match jumped {
            Some(gaps) => (gaps, "Skipped: "),
            None => (gaps::at(&self.gaps, self.filter, cursor as i64), ""),
        };
        gaps.into_iter()
            .map(|g| {
                let who = if self.filter == SourceFilter::All && self.sources.len() > 1 {
                    format!("{} · ", self.source_label(g.source))
                } else {
                    String::new()
                };
                (
                    format!(
                        "{who}{verb}{} ({} to {})",
                        gaps::sentence(g),
                        format_time(g.from.0),
                        format_time(g.to.0)
                    ),
                    gaps::is_warning(g.reason),
                )
            })
            .collect()
    }

    /// Moves the camera to `target`: a glide from where it is when the target is within the
    /// room's depth, otherwise a cue that starts a little after the moment and settles onto it,
    /// instead of flying through everything in between (`nav::Motion::plan`).
    fn cue_to(&mut self, target: f64) {
        self.evidence_at = None;
        let target = target.clamp(self.first, self.last);
        let motion = Motion::plan(
            self.camera.cursor,
            target,
            self.camera.depth_ms,
            self.camera.knee_ms,
            self.last,
            Instant::now(),
        );
        self.camera.cursor = motion.from;
        self.cue = Some(motion);
    }

    /// Where the camera is going (or is): repeated steps chain from the target, not the
    /// animation's current frame.
    fn target_cursor(&self) -> f64 {
        self.cue.map_or(self.camera.cursor, |c| c.to)
    }

    /// One moment back or forward; `extend` grows the selection to it.
    fn step(&mut self, forward: bool, extend: bool) -> Task<Message> {
        self.hold();
        let starts: Vec<i64> = self.moments.iter().map(|m| m.entry.started_at.0).collect();
        let Some(target) = model::step(&starts, self.target_cursor(), forward) else {
            return Task::none();
        };
        let entry = self
            .moments
            .iter()
            .filter(|m| m.entry.started_at.0 == target)
            .max_by_key(|m| m.entry.cursor())
            .map(|m| m.entry.clone());
        let jumped: Vec<Gap> =
            gaps::crossed(&self.gaps, self.filter, self.target_cursor() as i64, target)
                .into_iter()
                .cloned()
                .collect();
        self.skipped = (!jumped.is_empty()).then_some((jumped, target as f64));
        self.cue_to(target as f64);
        let moved = match entry {
            Some(entry) => Task::batch([self.select(&entry), self.refresh_window(false)]),
            None => self.refresh_window(false),
        };
        if extend {
            return Task::batch([moved, self.extend_to(Timestamp(target))]);
        }
        moved
    }

    /// Goes to a time (a mark, a keyframe, "Go to"); `extend` grows the selection to it.
    fn jump(&mut self, target: f64, extend: bool) -> Task<Message> {
        self.hold();
        self.skipped = None;
        self.cue_to(target);
        let moved = self.refresh_window(false);
        if extend {
            return Task::batch([moved, self.extend_to(Timestamp(target as i64))]);
        }
        moved
    }

    /// Selects every moment from the anchor (or the moment on stage) to `target`.
    fn extend_to(&mut self, target: Timestamp) -> Task<Message> {
        if let Some(stage) = self.stage_entry() {
            self.picks.anchor_at(&stage);
        }
        let fallback = self.selection.as_ref().map(|s| s.at);
        let Some((from, to)) = self.picks.range_to(target, fallback) else {
            return Task::none();
        };
        self.request_range(from, to)
    }

    fn selection_changed(&mut self) {
        self.range_seq += 1;
        self.range_ask = None;
        self.range_error = None;
        self.export_note = None;
        self.confirm_export = None;
    }

    fn clear_picks(&mut self) {
        self.selection_changed();
        self.picks.clear();
        self.picked.clear();
    }

    fn request_range(&mut self, from: Timestamp, to: Timestamp) -> Task<Message> {
        self.selection_changed();
        if self.worker.is_none() {
            self.range_error = Some("History is not open yet.".into());
            return Task::none();
        }
        self.range_ask = Some(RangeRequest {
            from,
            to,
            filter: self.filter,
            copy: None,
        });
        let seq = self.range_seq;
        self.ask(
            Ask::Between {
                filter: self.filter,
                from,
                to,
            },
            move |a| Message::Ranged(seq, a),
        )
    }

    /// The loaded moment the stage shows, if it is loaded.
    fn stage_entry(&self) -> Option<TimelineEntry> {
        let selection = self.selection.as_ref()?;
        self.moments
            .iter()
            .find(|m| m.frame() == selection.frame && m.entry.started_at == selection.at)
            .map(|m| m.entry.clone())
    }

    fn shortcut(&mut self, shortcut: Shortcut) -> Task<Message> {
        if !matches!(shortcut, Shortcut::Latest | Shortcut::Escape) {
            self.hold();
        }
        match shortcut {
            Shortcut::Moment { forward, extend } => self.step(forward, extend),
            Shortcut::Keyframe { forward, extend } => {
                self.update(Message::GoKeyframe(forward, extend))
            }
            Shortcut::Mark { forward, extend } => self.update(Message::GoMark(forward, extend)),
            Shortcut::Oldest => self.update(Message::Oldest),
            Shortcut::Latest => self.update(Message::Latest),
            Shortcut::MarkNow => {
                self.mark_label.clear();
                self.mark_now()
            }
            Shortcut::MarkWithLabel => {
                self.panel_open = true;
                iced::widget::operation::focus(LABEL_ID)
            }
            Shortcut::GoTo => {
                self.panel_open = true;
                iced::widget::operation::focus(GOTO_ID)
            }
            Shortcut::Escape => {
                if self.actions_open || self.context_open || self.note_preview.is_some() {
                    self.actions_open = false;
                    self.context_open = false;
                    self.note_preview = None;
                    self.confirm_forget = None;
                } else if self.panel_open {
                    self.panel_open = false;
                    self.confirm_export = None;
                } else {
                    self.clear_picks();
                }
                Task::none()
            }
            Shortcut::SelectAll => {
                let entries: Vec<TimelineEntry> =
                    self.moments.iter().map(|m| m.entry.clone()).collect();
                self.selection_changed();
                self.picks.all(&entries);
                self.picked = self.picks.frames();
                Task::none()
            }
            Shortcut::CopySelection => self.copy_selection(ClipboardCopy::begin()),
            Shortcut::CopySelectionWithControl => {
                if self.range_ask.is_none() && self.picks.is_empty() {
                    return Task::none();
                }
                let seq = self.range_seq;
                Task::batch(
                    [SEARCH_ID, GOTO_ID, LABEL_ID, EDIT_LABEL_ID]
                        .map(iced::widget::operation::is_focused),
                )
                .collect()
                .map(move |focused| Message::ControlCopy(seq, focused.contains(&true)))
            }
        }
    }

    fn copy_selection(&mut self, copy: ClipboardCopy) -> Task<Message> {
        if let Some(request) = self.range_ask.as_mut() {
            request.copy = Some(copy);
            return Task::none();
        }
        if self.range_error.is_some() {
            return Task::none();
        }
        let kind = if cfg!(target_os = "macos") && self.picks.len() > 1 {
            ExportKind::CopyGif
        } else {
            ExportKind::CopyImage
        };
        self.run_export(kind, Some(copy))
    }

    /// The one picture single-frame actions use: the only picked moment, else the one on stage.
    fn single_frame(&self, stage_only: bool) -> Option<export::Frame> {
        if !stage_only
            && self.picks.len() == 1
            && let Some(entry) = self.picks.entries().next()
        {
            return Some(export::Frame {
                source: entry.source,
                media_path: entry.media_path.clone(),
                at: entry.started_at,
            });
        }
        let selection = self.selection.as_ref()?;
        if let Some(entry) = self.stage_entry() {
            return Some(export::Frame {
                source: entry.source,
                media_path: entry.media_path,
                at: selection.at,
            });
        }
        let detail = self
            .detail
            .as_ref()
            .filter(|d| (d.source, d.visual_state_id) == selection.frame)?;
        Some(export::Frame {
            source: detail.source,
            media_path: detail.media_path.clone(),
            at: selection.at,
        })
    }

    /// Starts an export on its own thread (never the UI thread; the recorder is another process).
    fn run_export(&mut self, kind: ExportKind, copy: Option<ClipboardCopy>) -> Task<Message> {
        self.export_scoped(kind, copy, None, false)
    }

    fn export_scoped(
        &mut self,
        kind: ExportKind,
        copy: Option<ClipboardCopy>,
        crop: Option<crop::Scope>,
        stage_only: bool,
    ) -> Task<Message> {
        self.confirm_export = None;
        if self.range_ask.is_some() {
            return Task::none();
        }
        if kind == ExportKind::CopyGif && !cfg!(target_os = "macos") {
            self.export_note = Some("Use Save GIF in the export panel.".into());
            return Task::none();
        }
        if self.exporting.is_some() {
            self.export_note = Some("An export is already running.".into());
            return Task::none();
        }
        let Some(media) = self.frames.as_ref().and_then(|f| f.media()) else {
            self.export_note = Some("History is not open yet.".into());
            return Task::none();
        };
        let single = crop
            .as_ref()
            .map(|scope| scope.frame.clone())
            .or_else(|| self.single_frame(stage_only));
        let media = crop::ScopedPictures {
            media,
            crop: crop.clone(),
        };
        let dir = export::exports_dir(&self.data_root);
        let progress = Arc::new(Progress::default());
        let job_progress = progress.clone();
        let work: Box<dyn FnOnce() -> Result<Exported, String> + Send> = match kind {
            ExportKind::CopyImage | ExportKind::Png => {
                let Some(frame) = single else {
                    self.export_note = Some("Put a moment on stage or pick one first.".into());
                    return Task::none();
                };
                if kind == ExportKind::Png {
                    Box::new(move || export::save_png(&media, &frame, &dir).map(Exported::Saved))
                } else {
                    Box::new(move || {
                        export::picture_rgba(&media, &frame)
                            .map(|image| Exported::Image(Arc::new(image)))
                    })
                }
            }
            ExportKind::CopyGif | ExportKind::Clip(_) => {
                if let Some(scope) = &crop
                    && self
                        .picks
                        .entries()
                        .any(|e| !scope.admits(e.source, e.monitor.as_deref()))
                {
                    self.export_note =
                        Some("Region clips require one display. Adjust the selection.".into());
                    return Task::none();
                }
                let frames: Vec<export::Frame> = self
                    .picks
                    .entries()
                    .map(|e| export::Frame {
                        source: e.source,
                        media_path: e.media_path.clone(),
                        at: e.started_at,
                    })
                    .collect();
                let ffmpeg = self.ffmpeg.clone();
                let size = self.clip_size;
                Box::new(move || {
                    let ExportKind::Clip(format) = kind else {
                        return export::clipboard_gif(&media, &frames, size, &job_progress)
                            .map(|bytes| Exported::Gif(Arc::new(bytes)));
                    };
                    export::clip(
                        &media,
                        &frames,
                        format,
                        size,
                        &dir,
                        ffmpeg.as_deref(),
                        &job_progress,
                    )
                    .map(Exported::Saved)
                })
            }
        };
        self.export_seq += 1;
        let seq = self.export_seq;
        self.export_note = None;
        self.exporting = Some(Running {
            kind,
            seq,
            progress,
            copy,
        });
        Task::batch([
            Task::perform(
                recorder::off_thread(Err("the export could not start".to_string()), work),
                move |r| Message::ExportDone(seq, r),
            ),
            self.start_ticking(),
        ])
    }

    /// Hands a decoded picture to the system clipboard; the sentence says how it went.
    fn put_on_clipboard(&mut self, image: &(u32, u32, Vec<u8>)) -> String {
        if self.clipboard.is_none() {
            match arboard::Clipboard::new() {
                Ok(clipboard) => self.clipboard = Some(clipboard),
                Err(error) => return format!("Could not reach the clipboard: {error}"),
            }
        }
        let Some(clipboard) = self.clipboard.as_mut() else {
            return "Could not reach the clipboard.".into();
        };
        let data = arboard::ImageData {
            width: image.0 as usize,
            height: image.1 as usize,
            bytes: std::borrow::Cow::Borrowed(&image.2),
        };
        match clipboard.set_image(data) {
            Ok(()) => format!(
                "Copied a {}x{} picture. It is now outside rsRewind's history.",
                image.0, image.1
            ),
            Err(error) => format!("Could not copy the picture: {error}"),
        }
    }

    fn load_marks(&mut self) -> Task<Message> {
        self.marks_seq += 1;
        let seq = self.marks_seq;
        self.ask(Ask::Marks, move |a| Message::Marks(seq, a))
    }

    /// Keyframes over the loaded moments, for the strip and the cards' tabs.
    fn load_keyframes(&mut self) -> Task<Message> {
        let (Some(first), Some(last)) = (self.moments.first(), self.moments.last()) else {
            self.keyframes.clear();
            self.keyed.clear();
            return Task::none();
        };
        self.keyframes_seq += 1;
        let seq = self.keyframes_seq;
        self.ask(
            Ask::Keyframes {
                filter: self.filter,
                from: first.entry.started_at,
                to: last.entry.started_at,
            },
            move |a| Message::Keyframes(seq, a),
        )
    }

    /// Marks the moment on stage (or, with nothing on stage, the cursor) with the panel's label,
    /// through `rsrewind mark add` (the window may not write history itself).
    fn mark_now(&mut self) -> Task<Message> {
        if self.marking.is_some() {
            return Task::none();
        }
        let at = self
            .selection
            .as_ref()
            .map_or(self.target_cursor().round() as i64, |s| s.at.0);
        self.nav_note = Some(format!("Marked {}", format_time(at)));
        let label = self.mark_label.trim().to_owned();
        self.run_mark(
            "add",
            vec![
                "mark".into(),
                "add".into(),
                "--at-ms".into(),
                at.to_string(),
                "--label-stdin".into(),
            ],
            Some(label),
        )
    }

    /// Runs `rsrewind mark ...`; a label travels on stdin, never in the (visible) arguments.
    fn run_mark(
        &mut self,
        what: &'static str,
        args: Vec<String>,
        label: Option<String>,
    ) -> Task<Message> {
        self.marking = Some(Instant::now());
        Task::batch([
            Task::perform(self.control.run_args(args, label), move |r| {
                Message::MarkDone(what, r)
            }),
            self.start_ticking(),
        ])
    }

    /// Starts the ~10 Hz Tick chain unless it runs already; it stops when nothing needs it.
    fn start_ticking(&mut self) -> Task<Message> {
        if self.ticking {
            return Task::none();
        }
        self.ticking = true;
        tick()
    }

    /// What a slow mark command is doing, after a second without an answer.
    fn marking_note(&self) -> Option<&'static str> {
        let started = self.marking?;
        (started.elapsed() >= std::time::Duration::from_secs(1)).then_some(if self.store_behind {
            "Updating the history format (first change after an upgrade)…"
        } else {
            "Working…"
        })
    }

    fn search(&mut self) -> Task<Message> {
        self.search_seq += 1;
        let seq = self.search_seq;
        if self.query.trim().is_empty() || !self.conversation.wants_screen() {
            self.hits.clear();
            self.matched.clear();
            self.search_error = None;
            self.selected_hit = None;
            return Task::none();
        }
        self.ask(
            Ask::Search {
                query: SearchQuery {
                    text: self.query.clone(),
                    limit: SEARCH_LIMIT,
                    ..SearchQuery::default()
                },
                filter: self.filter,
            },
            move |a| Message::Searched(seq, a),
        )
    }

    /// Loads the moments around the cursor when it has moved far enough from the last load.
    fn refresh_window(&mut self, force: bool) -> Task<Message> {
        if !self.sources_loaded {
            return Task::none();
        }
        let target = self.cue.map_or(self.camera.cursor, |c| c.to);
        let near = self
            .window_center
            .is_some_and(|c| (c - target).abs() < self.camera.age_at(0.08).max(1_000.0));
        if near && !force {
            return Task::none();
        }
        self.poll_seq += 1;
        self.window_center = Some(target);
        self.window_seq += 1;
        let seq = self.window_seq;
        Task::batch([
            self.ask(
                Ask::Window {
                    filter: self.filter,
                    at: Timestamp(target.round() as i64),
                    limit: WINDOW_LIMIT,
                },
                move |a| Message::Window(seq, a),
            ),
            self.load_marks(),
        ])
    }

    fn set_moments(&mut self, mut entries: Vec<TimelineEntry>) {
        entries.retain(|e| self.filter.admits(e.source) && self.accents.contains_key(&e.source));
        entries.sort_by_key(TimelineEntry::cursor);
        // Order by source then device, independent of which monitor updated first this tick.
        self.lanes = entries
            .iter()
            .map(|e| (e.source, e.monitor.clone()))
            .collect();
        self.lanes.sort();
        self.lanes.dedup();
        self.order_displays();
        self.moments = entries
            .into_iter()
            .filter_map(|entry| {
                let lane = self.lanes.iter().position(|(source, monitor)| {
                    *source == entry.source && *monitor == entry.monitor
                })?;
                let accent = self.accent(entry.source);
                Some(Moment {
                    entry,
                    lane,
                    accent,
                })
            })
            .collect();
        self.hovered = None;
    }

    fn visible_frames(&self) -> HashSet<FrameKey> {
        let camera = self.cue.map_or(self.camera, |c| Camera {
            cursor: c.to,
            ..self.camera
        });
        timeline::place(
            &self.moments,
            self.lanes.len(),
            &camera,
            NOMINAL.0,
            NOMINAL.1,
        )
        .iter()
        .filter_map(|p| self.moments.get(p.index).map(Moment::frame))
        .collect()
    }

    /// Requests thumbnails for visible moments that are neither cached, pending nor broken.
    fn load_thumbs(&mut self) -> Task<Message> {
        let Some(frames) = self.frames.clone() else {
            return Task::none();
        };
        let camera = self.cue.map_or(self.camera, |c| Camera {
            cursor: c.to,
            ..self.camera
        });
        let mut placed = timeline::place(
            &self.moments,
            self.lanes.len(),
            &camera,
            NOMINAL.0,
            NOMINAL.1,
        );
        // Nearest first, so the front of the room fills in first.
        placed.sort_by(|a, b| a.z.abs().total_cmp(&b.z.abs()));
        let mut tasks = Vec::new();
        for p in placed {
            let Some(moment) = self.moments.get(p.index) else {
                continue;
            };
            let key = moment.frame();
            if self.thumbs.contains(&key)
                || self.pending.contains(&key)
                || self.broken.contains(&key)
            {
                continue;
            }
            self.pending.insert(key);
            let request = frames.request(key, moment.entry.media_path.clone(), THUMB_W, THUMB_H);
            tasks.push(Task::perform(request, move |a| Message::Thumb(key, a)));
        }
        Task::batch(tasks)
    }

    /// The stage shows the moment at the cursor: when that moment changes (scrubbing, a cue settling,
    /// new moments loading), it becomes the selection and its picture is loaded. Nothing happens while
    /// the moment stays the same, so a continuous scrub does not queue a decode per pixel.
    fn follow_cursor(&mut self) -> Task<Message> {
        let cursor = self.cue.map_or(self.camera.cursor, |c| c.to);
        // A card click or search already chose a display. Settling the camera must not
        // switch to another display that happened to be written later on the same tick.
        if self
            .selection
            .as_ref()
            .is_some_and(|s| s.at.0 as f64 == cursor)
        {
            return Task::none();
        }
        let Some(index) = timeline::moment_at(&self.moments, cursor) else {
            return Task::none();
        };
        let entry = self.moments[index].entry.clone();
        let frame = (entry.source, entry.visual_state_id);
        if self.selection.as_ref().is_some_and(|s| s.frame == frame) {
            return Task::none();
        }
        self.selection = Some(Selection {
            frame,
            at: entry.started_at,
        });
        self.open_detail(frame, entry.media_path)
    }

    fn select(&mut self, entry: &TimelineEntry) -> Task<Message> {
        let frame = (entry.source, entry.visual_state_id);
        self.selection = Some(Selection {
            frame,
            at: entry.started_at,
        });
        if self
            .cue
            .is_none_or(|cue| cue.to != entry.started_at.0 as f64)
        {
            self.cue_to(entry.started_at.0 as f64);
        }
        self.open_detail(frame, entry.media_path.clone())
    }

    fn open_detail(&mut self, frame: FrameKey, media_path: String) -> Task<Message> {
        self.detail_seq += 1;
        let seq = self.detail_seq;
        if self
            .detail
            .as_ref()
            .is_some_and(|d| (d.source, d.visual_state_id) != frame)
        {
            self.detail = None;
        }
        if self
            .detail_picture
            .as_ref()
            .is_some_and(|(k, _)| *k != frame)
        {
            self.detail_picture = None;
        }
        let detail = self.ask(
            Ask::Detail {
                source: frame.0,
                id: frame.1,
            },
            move |a| Message::Detail(seq, a),
        );
        let picture = match &self.frames {
            Some(frames) => Task::perform(
                frames.request(frame, media_path, DETAIL_W, DETAIL_H),
                move |a| Message::DetailPicture(seq, frame, a),
            ),
            None => Task::none(),
        };
        Task::batch([detail, picture])
    }

    fn source_label(&self, source: Option<SourceId>) -> String {
        self.sources
            .iter()
            .find(|s| s.source == source)
            .map_or_else(|| "unknown source".into(), source_name)
    }

    fn display_label(&self, source: Option<SourceId>, monitor: Option<&str>) -> String {
        let name = self.source_label(source);
        let Some(device) = monitor else { return name };
        let label = self
            .display_override(source, device)
            .and_then(|d| d.label.as_deref())
            .unwrap_or(&name);
        let device = device.strip_prefix(r"\\.\").unwrap_or(device);
        let id = device
            .strip_prefix("macos-")
            .and_then(|uuid| uuid.get(..8))
            .unwrap_or(device);
        let id: String = id.chars().take(12).collect();
        format!("{label} · {id}")
    }

    // ----- view -------------------------------------------------------------------------------

    pub fn view(&self) -> Element<'_, Message> {
        let t = self.tokens;
        if self.settings_open {
            return self.settings_panel();
        }
        // The viewer takes the whole window: nothing behind it is laid out, drawn, or focused.
        if let Some(v) = &self.viewer {
            return container(self.viewer_view(v))
                .style(move |_| t.bar())
                .width(Fill)
                .height(Fill)
                .into();
        }
        let body: Element<'_, Message> = if let Some(error) = &self.fatal {
            empty_state(t, "Could not open history.", error)
        } else if self.sources_loaded && self.sources.is_empty() {
            self.front_door()
        } else {
            row![
                self.sidebar(),
                column![
                    self.stage(),
                    container(self.room()).height(FillPortion(2)),
                    self.filament(),
                    self.transport()
                ]
                .spacing(8)
                .width(FillPortion(7)),
                self.inspector()
                    .spacing(10)
                    .width(FillPortion(3))
                    .max_width(460),
            ]
            .spacing(12)
            .padding([0, 14])
            .height(Fill)
            .into()
        };
        let body: Element<'_, Message> = if self.panel_open {
            stack![
                body,
                container(self.panel())
                    .align_right(Fill)
                    .padding([0, 18])
                    .height(Fill)
            ]
            .into()
        } else {
            body
        };
        let body = self.overlay_controls(body);
        container(column![self.top_bar(), body].spacing(10).padding([10, 0]))
            .style(move |_| t.bar())
            .width(Fill)
            .height(Fill)
            .into()
    }

    fn top_bar(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let mark = row![
            text("rs").size(22).color(t.text_3),
            text("Rewind").size(22).color(t.text),
        ];
        let search = text_input("Search anything you remember…", &self.query)
            .id(SEARCH_ID)
            .on_input(Message::Query)
            .padding([9, 16])
            .size(15)
            .style(move |_, status| t.search(status))
            .width(Fill);
        let chip = button(text(self.recorder.label()).size(12).color(
            if self.recorder == Recorder::Recording {
                t.rose
            } else {
                t.text_2
            },
        ))
        .on_press(Message::Actions)
        .style(move |_, status| t.transport(status));
        let mut bar = row![
            mark,
            search,
            chip,
            button(text("Settings…").size(13))
                .on_press(Message::Preferences(true))
                .style(move |_, status| t.transport(status)),
            button(text("Marks & export").size(13))
                .on_press(Message::TogglePanel)
                .style(move |_, status| t.transport(status))
        ];
        if !self.picks.is_empty() {
            bar = bar.push(
                button(text(format!("{} picked ×", self.picks.len())).size(12))
                    .on_press(Message::ClearPicks)
                    .style(move |_, status| t.transport(status)),
            );
        }
        bar.spacing(10)
            .padding([0, 18])
            .align_y(Alignment::Center)
            .into()
    }

    /// The top-right navigator: keyframe and mark stepping around the marks list, "+ Mark", and the
    /// selection's size when there is one.
    fn navigator(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let ready = self.sources_loaded && !self.sources.is_empty();
        let nav = |label: String, message: Message| {
            let b = button(
                text(label)
                    .size(12)
                    .font(MONO)
                    .wrapping(text::Wrapping::None),
            )
            .padding([4, 8])
            .style(move |_, status| t.transport(status));
            if ready { b.on_press(message) } else { b }
        };
        let marks = button(
            text(format!(
                "Marks · {}{}",
                self.marks.len(),
                if self.panel_open { " ▴" } else { "" }
            ))
            .size(12)
            .font(MONO)
            .wrapping(text::Wrapping::None),
        )
        .padding([4, 10])
        .style(move |_, status| t.row(self.panel_open, status, t.gold))
        .on_press(Message::TogglePanel);
        let mut group = row![
            nav("« key".into(), Message::GoKeyframe(false, false)),
            nav("‹ mark".into(), Message::GoMark(false, false)),
            marks,
            nav("mark ›".into(), Message::GoMark(true, false)),
            nav("key »".into(), Message::GoKeyframe(true, false)),
            nav(
                if self.marking.is_some() {
                    "…".into()
                } else {
                    "+ Mark".into()
                },
                Message::MarkNow
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        if self.range_ask.is_some() || self.range_error.is_some() {
            group = group.push(nav("✕".into(), Message::ClearPicks));
        } else if let Some((from, to)) = self.picks.span() {
            group = group
                .push(
                    button(
                        text(format!(
                            "{} picked · {}",
                            self.picks.len(),
                            gaps::duration(to.0 - from.0)
                        ))
                        .size(12)
                        .font(MONO)
                        .wrapping(text::Wrapping::None),
                    )
                    .padding([4, 10])
                    .style(move |_, status| t.row(true, status, t.mint))
                    .on_press(Message::TogglePanel),
                )
                .push(nav("✕".into(), Message::ClearPicks));
        }
        if let Some(note) = self.marking_note() {
            group = group.push(
                text(note)
                    .size(12)
                    .font(MONO)
                    .color(t.text_2)
                    .wrapping(text::Wrapping::None),
            );
        }
        if let Some(running) = &self.exporting {
            let (done, total) = running.progress.get();
            group = group.push(
                text(format!("{} {done}/{total}", running.kind.label()))
                    .size(12)
                    .font(MONO)
                    .color(t.text_2)
                    .wrapping(text::Wrapping::None),
            );
        }
        container(group)
            .padding([2, 4])
            .style(move |_| t.pill(t.gold))
            .into()
    }

    /// The marks panel: what history holds, "Go to", a labelled mark, and every mark (jump, rename,
    /// delete). Opened from the navigator, `g` or Shift+M; Esc closes it.
    fn panel(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let moments: u64 = self.sources.iter().map(|s| s.observations).sum();
        let small = |label: &'static str, message: Message| {
            button(text(label).size(12))
                .padding([3, 8])
                .style(move |_, status| t.transport(status))
                .on_press(message)
        };
        let mut col = column![
            row![
                text(format!(
                    "{} source{} · {} moments",
                    self.sources.len(),
                    if self.sources.len() == 1 { "" } else { "s" },
                    moments
                ))
                .size(12)
                .font(MONO)
                .color(t.text_3),
                space::horizontal(),
                small("Close", Message::TogglePanel),
            ]
            .align_y(Alignment::Center),
            self.navigator(),
            small("Copy note context…", Message::Note),
            heading(t, "Go to"),
            row![
                text_input(
                    "14:30, yesterday 9:00, 2026-10-08 14:00, 15m…",
                    &self.goto_text
                )
                .id(GOTO_ID)
                .on_input(Message::GotoText)
                .on_submit(Message::GotoSubmit)
                .padding([6, 10])
                .size(13)
                .style(move |_, status| t.search(status)),
                small("Go", Message::GotoSubmit),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            heading(t, "Mark the moment on stage"),
            row![
                text_input("Label (optional)", &self.mark_label)
                    .id(LABEL_ID)
                    .on_input(Message::MarkLabel)
                    .on_submit(Message::MarkNow)
                    .padding([6, 10])
                    .size(13)
                    .style(move |_, status| t.search(status)),
                small("Mark", Message::MarkNow),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        ]
        .spacing(8);
        if let Some(note) = &self.nav_note {
            col = col.push(text(note.clone()).size(12).color(t.text_2));
        }
        col = col.push(self.export_section());
        col = col.push(heading(t, &format!("Marks · {}", self.marks.len())));
        let mut list = column![].spacing(2);
        if self.marks.is_empty() {
            list = list.push(
                text("No marks yet. Press M to mark the moment on stage; [ and ] step between marks.")
                    .size(12)
                    .color(t.text_3),
            );
        }
        // Newest first: the marks made today are the ones looked for.
        for mark in self.marks.iter().rev() {
            let id = mark.id;
            let line: Element<'_, Message> = match (&self.editing, self.confirm_delete) {
                (Some((editing, label)), _) if *editing == id => row![
                    text_input("Label", label)
                        .id(EDIT_LABEL_ID)
                        .on_input(Message::EditText)
                        .on_submit(Message::SaveEdit)
                        .padding([4, 8])
                        .size(12)
                        .style(move |_, status| t.search(status)),
                    small("Save", Message::SaveEdit),
                    small("Cancel", Message::EditMark(None)),
                ]
                .spacing(4)
                .align_y(Alignment::Center)
                .into(),
                (_, Some(confirm)) if confirm == id => row![
                    text("Delete this mark?").size(12).color(t.rose),
                    space::horizontal(),
                    small("Delete", Message::DeleteMark(id)),
                    small("Keep", Message::AskDelete(None)),
                ]
                .spacing(4)
                .align_y(Alignment::Center)
                .into(),
                _ => row![
                    button(
                        column![
                            text(format_time(mark.at.0))
                                .size(11)
                                .font(MONO)
                                .color(t.text_2),
                            text(if mark.label.is_empty() {
                                "(no label)".to_owned()
                            } else {
                                mark.label.clone()
                            })
                            .size(13)
                            .color(if mark.label.is_empty() {
                                t.text_3
                            } else {
                                t.text
                            }),
                        ]
                        .spacing(1),
                    )
                    .width(Fill)
                    .padding([5, 8])
                    .style(move |_, status| t.row(false, status, t.gold))
                    .on_press(Message::JumpMark(id)),
                    small("Rename", Message::EditMark(Some(id))),
                    small("Delete", Message::AskDelete(Some(id))),
                ]
                .spacing(4)
                .align_y(Alignment::Center)
                .into(),
            };
            list = list.push(line);
        }
        col = col.push(scrollable(list).height(Fill)).push(
            text(
                "M mark · [ ] marks · , . keyframes · ← → moments
Shift+any of these extends the selection · G go to · Esc close",
            )
            .size(11)
            .color(t.text_3),
        );
        container(col)
            .padding(12)
            .width(Length::Fixed(380.0))
            .max_height(560.0)
            .style(move |_| t.panel())
            .into()
    }

    /// Exports: the single picture (copy, PNG) and, with two or more picked, a silent clip.
    fn export_section(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let idle = self.exporting.is_none() && self.range_ask.is_none();
        let action = |label: &'static str, message: Option<Message>| {
            let b = button(text(label).size(12))
                .padding([3, 8])
                .style(move |_, status| t.transport(status));
            match message {
                Some(m) if idle => b.on_press(m),
                _ => b,
            }
        };
        let single = self.single_frame(false).is_some();
        let clip = self.picks.len() >= 2;
        let title = match self.picks.span() {
            Some((from, to)) if self.picks.len() > 1 => format!(
                "Export · {} picked · {} to {}",
                self.picks.len(),
                format_clock(from.0),
                format_clock(to.0)
            ),
            _ => "Export · the moment on stage".to_owned(),
        };
        let webm = action(
            "WebM",
            (clip && self.ffmpeg.is_some())
                .then_some(Message::AskExport(Some(ExportKind::Clip(ClipFormat::Webm)))),
        );
        let webm: Element<'_, Message> = if self.ffmpeg.is_some() {
            webm.into()
        } else {
            iced::widget::tooltip(
                webm,
                container(
                    text("WebM needs ffmpeg on PATH; rsRewind does not bundle a video encoder.")
                        .size(12),
                )
                .padding(6)
                .style(move |_| t.panel()),
                iced::widget::tooltip::Position::Bottom,
            )
            .into()
        };
        let mut sizes = row![text("Clip size").size(11).color(t.text_3)]
            .spacing(4)
            .align_y(Alignment::Center);
        for size in export::CLIP_SIZES {
            let selected = self.clip_size == size;
            sizes = sizes.push(
                button(text(size.to_string()).size(11).font(MONO))
                    .padding([2, 6])
                    .style(move |_, status| t.row(selected, status, t.mint))
                    .on_press(Message::ClipSize(size)),
            );
        }
        let mut col = column![
            heading(t, &title),
            row![
                action(
                    "Copy image",
                    single.then_some(Message::RunExport(ExportKind::CopyImage))
                ),
                action(
                    "Save PNG",
                    single.then_some(Message::AskExport(Some(ExportKind::Png)))
                ),
                action(
                    "Save GIF",
                    clip.then_some(Message::AskExport(Some(ExportKind::Clip(ClipFormat::Gif))))
                ),
                webm,
            ]
            .spacing(4)
            .align_y(Alignment::Center),
            sizes,
        ]
        .spacing(6);
        if cfg!(target_os = "macos") && clip {
            col = col.push(action(
                "Copy GIF",
                Some(Message::RunExport(ExportKind::CopyGif)),
            ));
        }
        if self.picks.len() > 1 && single {
            col = col.push(
                text("Copy image and Save PNG use the moment on stage.")
                    .size(11)
                    .color(t.text_3),
            );
        }
        if !clip {
            col = col.push(
                text("Shift-drag the timeline strip, or hold Shift and click another card to select a clip.")
                    .size(11)
                    .color(t.text_3),
            );
        }
        if let Some(kind) = self.confirm_export {
            col = col.push(
                column![
                    text(format!(
                        "This writes a new file to {}. Exported files are copies outside \
                         rsRewind's history: forget and retention will not delete them. Clips are \
                         silent (rsRewind records no audio).",
                        export::exports_dir(&self.data_root).display()
                    ))
                    .size(12)
                    .color(t.gold),
                    row![
                        action("Export", Some(Message::RunExport(kind))),
                        action("Cancel", Some(Message::AskExport(None))),
                    ]
                    .spacing(4),
                ]
                .spacing(4),
            );
        }
        if let Some(running) = &self.exporting {
            let (done, total) = running.progress.get();
            col = col.push(
                row![
                    text(format!("{} · {done} of {total}", running.kind.label()))
                        .size(12)
                        .color(t.text_2),
                    space::horizontal(),
                    button(text("Cancel").size(12))
                        .padding([3, 8])
                        .style(move |_, status| t.transport(status))
                        .on_press(Message::CancelExport),
                ]
                .align_y(Alignment::Center),
            );
        }
        if let Some(note) = &self.export_note {
            col = col.push(text(note.clone()).size(12).color(t.text_2));
        }
        col.into()
    }

    /// The empty window: what is happening, and the buttons that get recording going.
    fn front_door(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let (title, body) = match self.recorder {
            Recorder::Recording => (
                "Recording.",
                "Your first moments appear here within a minute. Everything stays on this computer.",
            ),
            Recorder::NotSaving(why) if why.is_fault() => {
                ("Recording, but nothing is being saved.", why.explain())
            }
            Recorder::NotSaving(why) => ("Recording.", why.explain()),
            Recorder::Paused => (
                "Recording is paused.",
                "Resume from the tray icon, and your history starts here.",
            ),
            Recorder::NotRunning | Recorder::Error => (
                "Nothing on tape yet.",
                "Start recording and rsRewind keeps a private, searchable history of this screen. Nothing leaves this computer, and you can pause or forget at any time from the tray icon.",
            ),
            Recorder::Unknown => (
                "Nothing on tape yet.",
                "Checking whether rsRewind is recording…",
            ),
        };
        let mut col = column![
            text(title).size(22).color(t.text),
            text(body)
                .size(14)
                .color(t.text_2)
                .width(Length::Fixed(520.0))
                .align_x(Alignment::Center),
        ]
        .spacing(10)
        .align_x(Alignment::Center);
        if !self.conversation.is_synthetic() && self.recorder.can_start() {
            let start = button(
                text(if self.starting {
                    "Starting…"
                } else {
                    "Start recording"
                })
                .size(15),
            )
            .padding([10, 22])
            .style(move |_, status| t.transport(status));
            let start = if self.starting {
                start
            } else {
                start.on_press(Message::StartRecording)
            };
            let login = button(text("Start rsRewind when I log in").size(13))
                .padding([6, 14])
                .style(move |_, status| t.transport(status))
                .on_press(Message::StartAtLogin);
            col = col.push(space().height(6)).push(start);
            if self
                .preferences
                .as_ref()
                .is_ok_and(settings::Settings::allows_login_change)
            {
                col = col.push(login);
            }
        }
        if let Some(note) = &self.front_note {
            col = col.push(text(note.clone()).size(13).color(t.text_3));
        }
        container(col).center(Fill).into()
    }

    fn sidebar(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let mut list = column![
            self.observation_status(),
            space::vertical().height(8),
            heading(t, "Sources")
        ]
        .spacing(4);
        let chip = |label: String, filter: SourceFilter, accent: Color, detail: String| {
            let selected = self.filter == filter;
            button(
                row![
                    container(space().width(8).height(8)).style(move |_| container::Style {
                        background: Some(accent.into()),
                        border: iced::Border {
                            radius: 4.0.into(),
                            ..iced::Border::default()
                        },
                        ..container::Style::default()
                    }),
                    column![
                        text(label).size(14).color(t.text),
                        text(detail).size(11).color(t.text_3).font(MONO),
                    ]
                    .spacing(1),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .width(Fill)
            .padding([7, 10])
            .style(move |_, status| t.row(selected, status, t.rewind))
            .on_press(Message::Filter(filter))
        };
        let total: u64 = self.sources.iter().map(|s| s.observations).sum();
        list = list.push(chip(
            "All sources".into(),
            SourceFilter::All,
            t.rewind,
            format!("{total} moments"),
        ));
        for (lane, source) in self.sources.iter().enumerate() {
            let kind = match source.kind {
                SourceKind::Local => "recorded here".to_owned(),
                SourceKind::Replica => source
                    .source
                    .map_or_else(String::new, |id| format!("probe {}", id.short())),
            };
            list = list.push(chip(
                source_name(source),
                SourceFilter::only(source.source),
                t.lane(lane),
                format!("{} · {}", kind, source.observations),
            ));
        }
        if !self.problems.is_empty() {
            list = list.push(space().height(10)).push(heading(t, "Skipped"));
            for problem in &self.problems {
                list = list.push(
                    text(format!(
                        "{}: {}",
                        problem
                            .data_dir
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        problem.reason
                    ))
                    .size(11)
                    .color(t.rose),
                );
            }
        }
        container(scrollable(list.padding(10)))
            .style(move |_| t.panel())
            .width(Length::Fixed(220.0))
            .height(Fill)
            .into()
    }

    fn room(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let lanes = self.lanes.len().max(1);
        let camera = self.camera;
        let room = responsive(move |size| {
            let viewport = shader(Room {
                moments: &self.moments,
                lanes,
                camera,
                first: self.first,
                last: self.last,
                thumbs: &self.thumbs,
                selected: self.selection.as_ref().map(|s| s.frame),
                matched: &self.matched,
                picked: &self.picked,
                keyframes: &self.keyed,
                marks: &self.mark_times,
                tokens: t,
                on_event: Message::Timeline,
            })
            .width(Fill)
            .height(Fill);

            let mut layers = stack![viewport].width(Fill).height(Fill);
            // Lane names under the front row.
            let label_y =
                (camera.floor_y(lanes, size.width, size.height, 0.0) + 5.0).min(size.height - 18.0);
            for (lane, (source, monitor)) in self.lanes.iter().enumerate() {
                let x = camera.lane_x(lane, lanes, size.width, size.height);
                let name = monitor
                    .as_deref()
                    .and_then(|device| self.display_override(*source, device))
                    .and_then(|d| d.label.clone())
                    .unwrap_or_else(|| self.display_label(*source, monitor.as_deref()));
                // As wide as the gap to the next lane, so neighbouring names never overlap.
                let pitch = if lanes > 1 {
                    camera.lane_x(1, lanes, size.width, size.height)
                        - camera.lane_x(0, lanes, size.width, size.height)
                } else {
                    size.width
                };
                let w = (pitch - 8.0).clamp(40.0, 220.0);
                layers = layers.push(
                    pin(text(name)
                        .size(12)
                        .font(MONO)
                        .color(t.lane(self.accent(*source)))
                        .width(w)
                        .align_x(alignment::Horizontal::Center))
                    .x(x - w / 2.0)
                    .y(label_y),
                );
            }
            // How far back each depth is.
            for z in [0.25f32, 0.5, 0.75, 1.0] {
                let y = camera.floor_y(lanes, size.width, size.height, z) - 16.0;
                layers = layers.push(
                    pin(text(format!("−{}", age_label(camera.age_at(f64::from(z)))))
                        .size(11)
                        .font(MONO)
                        .color(t.text_3))
                    .x(14.0)
                    .y(y),
                );
            }
            layers = layers.push(
                pin(column![
                    text(format_time(camera.cursor as i64))
                        .size(15)
                        .font(MONO)
                        .color(t.text),
                    text("now ← deeper is earlier").size(11).color(t.text_3),
                ]
                .spacing(2))
                .x(16.0)
                .y(12.0),
            );
            // The nearest marks' labels, at the right end of their floor line.
            let mut labelled: Vec<(f32, &Mark)> = self
                .marks
                .iter()
                .filter_map(|m| {
                    let z = camera.depth(m.at.0, m.at.0).filter(|z| *z >= 0.0)?;
                    Some((z, m))
                })
                .collect();
            labelled.sort_by(|a, b| a.0.total_cmp(&b.0));
            // Nearest first; a label that would overlap one already placed is left out.
            let mut taken: Vec<f32> = Vec::new();
            for (z, mark) in labelled {
                if taken.len() >= ROOM_MARK_LABELS {
                    break;
                }
                let y = camera.floor_y(lanes, size.width, size.height, z) - 17.0;
                if taken.iter().any(|t| (t - y).abs() < 14.0) {
                    continue;
                }
                taken.push(y);
                let label = if mark.label.is_empty() {
                    format!("◆ {}", format_clock(mark.at.0))
                } else {
                    format!("◆ {}", mark.label)
                };
                layers = layers.push(
                    pin(text(label)
                        .size(11)
                        .color(t.gold)
                        .width(220.0)
                        .wrapping(text::Wrapping::None)
                        .align_x(alignment::Horizontal::Right))
                    .x((size.width - 236.0).max(0.0))
                    .y(y),
                );
            }
            let notes = self.gap_notes();
            if !notes.is_empty() {
                let lines = notes.into_iter().map(|(line, warning)| {
                    text(line)
                        .size(12)
                        .color(if warning { t.rose } else { t.text_2 })
                        .into()
                });
                layers = layers.push(
                    pin(container(column(lines).spacing(2))
                        .padding([6, 10])
                        .style(move |_| t.panel()))
                    .x(16.0)
                    .y(56.0),
                );
            }
            if let Some(index) = self.hovered
                && let Some(moment) = self.moments.get(index)
            {
                layers = layers.push(
                    pin(container(
                        column![
                            text(format!(
                                "{} · {}",
                                self.display_label(
                                    moment.entry.source,
                                    moment.entry.monitor.as_deref()
                                ),
                                format_time(moment.entry.started_at.0)
                            ))
                            .size(12)
                            .font(MONO)
                            .color(t.text_2),
                            text(app_and_window(
                                moment.entry.application.as_deref(),
                                moment.entry.window_title.as_deref()
                            ))
                            .size(13)
                            .color(t.text),
                        ]
                        .spacing(2),
                    )
                    .padding([6, 10])
                    .style(move |_| t.panel()))
                    .x((size.width - 420.0).max(16.0))
                    .y(12.0),
                );
            }
            if self.moments.is_empty() && self.sources_loaded {
                layers = layers.push(
                    container(text("Nothing recorded around this moment.").color(t.text_3))
                        .center(Fill),
                );
            }
            layers.into()
        });
        container(room)
            .style(move |_| t.panel())
            .width(Fill)
            .height(Fill)
            .padding(1)
            .into()
    }

    fn filament(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let filament = Filament::new(self.first as i64, self.last as i64);
        let marks: Vec<(f64, Color)> = self
            .moments
            .iter()
            .map(|m| (m.entry.started_at.0 as f64, t.lane(m.accent)))
            .collect();
        let gaps = self
            .gaps
            .iter()
            .filter(|g| self.filter.admits(g.source))
            .map(|g| {
                let color = if gaps::is_warning(g.reason) {
                    t.rose
                } else {
                    t.text_3
                };
                (g.from.0 as f64, g.to.0 as f64, color)
            })
            .collect();
        let strip = shader(Strip {
            filament,
            gaps,
            marks,
            stops: self.keyframes.iter().map(|k| k.at.0 as f64).collect(),
            flags: self.marks.iter().map(|m| m.at.0 as f64).collect(),
            picked: self
                .range_ask
                .as_ref()
                .map(|r| (r.from, r.to))
                .or_else(|| self.picks.span())
                .map(|(a, b)| (a.0 as f64, b.0 as f64)),
            cursor: self.camera.cursor,
            tokens: t,
            on_event: Message::Timeline,
        })
        .width(Fill)
        .height(Length::Fixed(30.0));
        let mut strip = column![container(strip).style(move |_| t.panel()).width(Fill),].spacing(2);
        let truncated = self.range_ask.is_none() && self.picks.truncated;
        if let Some(note) = &self.range_error {
            strip = strip.push(text(note).size(12).color(t.text_2));
        } else if truncated {
            strip = strip.push(
                text(format!(
                    "Selected the first {} moments of that range.",
                    crate::worker::MAX_RANGE
                ))
                .size(12)
                .color(t.text_2),
            );
        }
        let status = if let Some(request) = &self.range_ask {
            Some(if request.copy.is_some() {
                "Loading the selected range to copy…"
            } else {
                "Loading the selected range…"
            })
        } else if !self.panel_open {
            self.export_note.as_deref()
        } else {
            None
        };
        if let Some(status) = status {
            strip = strip.push(text(status).size(12).color(t.text_2));
        } else if self.range_error.is_none() && !truncated {
            let hint = if cfg!(target_os = "macos") {
                "Shift-drag to select a range · ⌘C to copy"
            } else {
                "Shift-drag to select a range"
            };
            strip = strip.push(text(hint).size(12).color(t.text_2));
        }
        strip.into()
    }

    fn transport(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let control = |label: &'static str, message: Message| {
            button(text(label).size(13))
                .padding([5, 14])
                .style(move |_, status| t.transport(status))
                .on_press(message)
        };
        row![
            // Plain arrows: Windows' font fallback draws the triangles as emoji tiles.
            control("←  Earlier", Message::Step(false)),
            control("Later  →", Message::Step(true)),
            control(
                if self.position == Position::Live {
                    "Latest"
                } else {
                    "Back to live"
                },
                Message::Latest
            ),
            space::horizontal(),
            text(format!("depth {}", age_label(self.camera.depth_ms)))
                .wrapping(text::Wrapping::None)
                .size(12)
                .font(MONO)
                .color(t.text_3),
            control("−", Message::Zoom(0.5)),
            control("+", Message::Zoom(2.0)),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    }

    fn results(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let mut list = column![].spacing(4);
        if let Some(error) = &self.search_error {
            list = list.push(text(error.clone()).size(12).color(t.rose));
        } else if self.query.trim().is_empty() {
            list = list.push(
                text("Search recognized text. Pick a result to cue the room to that moment.")
                    .size(13)
                    .color(t.text_3),
            );
        } else if self.hits.is_empty() {
            list = list.push(
                column![
                    text("No moment found.").size(15).color(t.text),
                    text("Try another phrase, application, or time range.")
                        .size(12)
                        .color(t.text_3),
                ]
                .spacing(4),
            );
        }
        for (index, hit) in self.hits.iter().enumerate() {
            let lane = self.accent(hit.source);
            let selected = self.selected_hit == Some(index);
            let header = row![
                text(format_time(hit.timestamp.0))
                    .size(11)
                    .font(MONO)
                    .color(t.text_2),
                space::horizontal(),
                text(self.display_label(hit.source, hit.monitor.as_deref()))
                    .size(11)
                    .font(MONO)
                    .color(t.lane(lane)),
            ];
            let entry = column![
                header,
                text(app_and_window(
                    hit.application.as_deref(),
                    hit.window_title.as_deref()
                ))
                .size(13)
                .color(t.text),
                snippet(t, &hit.snippet),
            ]
            .spacing(3);
            list = list.push(
                button(entry)
                    .width(Fill)
                    .padding([8, 10])
                    .style(move |_, status| t.row(selected, status, t.rewind))
                    .on_press(Message::Cue(index)),
            );
        }
        let title = if self.hits.is_empty() {
            "Indexed moments".to_owned()
        } else {
            format!("Indexed moments · {}", self.hits.len())
        };
        container(column![heading(t, &title), scrollable(list).height(Fill)].spacing(6))
            .padding(10)
            .style(move |_| t.panel())
            .width(Fill)
            .height(FillPortion(2))
            .into()
    }

    /// The current moment's picture, as large as the window allows: what the room is pointing at.
    /// Double-click opens it full window.
    fn stage(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let body: Element<'_, Message> = match (&self.selection, &self.detail_picture) {
            (Some(selection), Some((key, handle))) if *key == selection.frame => mouse_area(
                image(handle.clone())
                    .content_fit(ContentFit::Contain)
                    .width(Fill)
                    .height(Fill),
            )
            .on_right_press(Message::ShowContext)
            .on_double_click(Message::OpenSelected)
            .interaction(iced::mouse::Interaction::ZoomIn)
            .into(),
            (Some(_), _) => container(text("Loading picture…").size(13).color(t.text_3))
                .center(Fill)
                .into(),
            (None, _) => container(
                text(if self.evidence_at.is_some() {
                    "No recorded display covers this time."
                } else {
                    "Scrub the strip or step with ← → to put a moment here."
                })
                .size(13)
                .color(t.text_3),
            )
            .center(Fill)
            .into(),
        };
        container(body)
            .padding(6)
            .style(move |_| t.panel())
            .width(Fill)
            .height(FillPortion(5))
            .into()
    }

    fn detail_pane(&self) -> Element<'_, Message> {
        let t = self.tokens;
        let Some(selection) = &self.selection else {
            return container(
                text("Scrub, step or search: the moment on screen is described here.")
                    .size(13)
                    .color(t.text_3),
            )
            .padding(14)
            .style(move |_| t.panel())
            .width(Fill)
            .height(FillPortion(3))
            .into();
        };
        let mut info = column![
            text(format_time(selection.at.0))
                .size(14)
                .font(MONO)
                .color(t.text),
            text(self.display_label(
                selection.frame.0,
                self.detail.as_ref().and_then(|d| d.monitor.as_deref())
            ))
            .size(12)
            .color(t.lane(self.accent(selection.frame.0))),
        ]
        .spacing(4);
        if let Some(detail) = &self.detail {
            info = info.push(
                text(app_and_window(
                    detail.application.as_deref(),
                    detail.window_title.as_deref(),
                ))
                .size(13)
                .color(t.text),
            );
            let ocr: Element<'_, Message> = if detail.ocr_text.is_empty() {
                text(match detail.ocr_status.as_str() {
                    "pending" => "Text not recognized yet.",
                    "failed" => "Text recognition failed for this moment.",
                    "skipped" => "Text recognition was skipped for this moment.",
                    _ => "No text on this screen.",
                })
                .size(12)
                .color(t.text_3)
                .into()
            } else {
                text(detail.ocr_text.clone())
                    .size(12)
                    .color(t.text_2)
                    .width(Fill)
                    .into()
            };
            info = info
                .push(heading(t, "Recognized text"))
                .push(scrollable(ocr).height(Fill));
        }
        container(info.height(Fill))
            .padding(12)
            .style(move |_| t.panel())
            .width(Fill)
            .height(FillPortion(3))
            .into()
    }
}

fn heading<'a>(t: Tokens, label: &str) -> Element<'a, Message> {
    text(label.to_uppercase())
        .size(11)
        .color(t.text_3)
        .font(MONO)
        .into()
}

fn empty_state<'a>(t: Tokens, title: &str, body: &str) -> Element<'a, Message> {
    container(
        column![
            text(title.to_owned()).size(22).color(t.text),
            text(body.to_owned()).size(14).color(t.text_2),
        ]
        .spacing(8)
        .align_x(Alignment::Center),
    )
    .center(Fill)
    .into()
}

/// The snippet with its `[match]` markers rendered as emphasis.
fn snippet<'a>(t: Tokens, raw: &str) -> Element<'a, Message> {
    let spans: Vec<text::Span<'a, (), Font>> = split_matches(raw)
        .into_iter()
        .map(|(part, hit)| {
            let s = span(part).size(12.0);
            if hit {
                s.color(t.gold)
            } else {
                s.color(t.text_2)
            }
        })
        .collect();
    rich_text(spans).into()
}

/// Ctrl+F (Cmd+F on macOS) or a bare `/`.
fn is_find_key(key: keyboard::Key<&str>, modifiers: keyboard::Modifiers) -> bool {
    match key {
        keyboard::Key::Character("f" | "F") => modifiers.command(),
        keyboard::Key::Character("/") => !modifiers.command() && !modifiers.alt(),
        _ => false,
    }
}

/// `"a [b] c"` -> `[("a ", false), ("b", true), (" c", false)]`.
pub(crate) fn split_matches(raw: &str) -> Vec<(String, bool)> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut inside = false;
    for ch in raw.chars() {
        match (ch, inside) {
            ('[', false) | (']', true) => {
                if !current.is_empty() {
                    parts.push((std::mem::take(&mut current), inside));
                }
                inside = !inside;
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        parts.push((current, inside));
    }
    parts
}

fn source_name(source: &SourceInfo) -> String {
    match (&source.kind, &source.label) {
        (SourceKind::Local, _) => "This machine".into(),
        (SourceKind::Replica, Some(label)) => label.clone(),
        (SourceKind::Replica, None) => source.source.map_or_else(
            || "unnamed probe".into(),
            |id| format!("probe {}", id.short()),
        ),
    }
}

fn app_and_window(app: Option<&str>, window: Option<&str>) -> String {
    let app = app.map(|a| {
        a.strip_suffix(".exe")
            .or_else(|| a.strip_suffix(".EXE"))
            .unwrap_or(a)
    });
    // Most window titles already end with the application's name ("Inbox — Mail"); say it once.
    if let (Some(a), Some(w)) = (app, window)
        && !a.is_empty()
        && w.to_lowercase().contains(&a.to_lowercase())
    {
        return w.to_owned();
    }
    match (app, window) {
        (Some(a), Some(w)) if !w.is_empty() => format!("{a} — {w}"),
        (Some(a), _) => a.to_owned(),
        (None, Some(w)) => w.to_owned(),
        (None, None) => "Unknown application".into(),
    }
}

/// One Tick, a tenth of a second from now (iced's thread-pool executor has no timer of its own).
fn tick() -> Task<Message> {
    Task::perform(
        recorder::off_thread((), || {
            std::thread::sleep(std::time::Duration::from_millis(100))
        }),
        |()| Message::Tick,
    )
}

fn format_clock(ms: i64) -> String {
    Timestamp(ms).to_local().format("%H:%M:%S").to_string()
}

/// "Mark · standup · Sat Oct 11 · 09:30:00".
fn mark_title(mark: &Mark) -> String {
    if mark.label.is_empty() {
        format!("Mark · {}", format_time(mark.at.0))
    } else {
        format!("Mark · {} · {}", mark.label, format_time(mark.at.0))
    }
}

fn format_time(ms: i64) -> String {
    Timestamp(ms)
        .to_local()
        .format("%a %b %-d · %H:%M:%S")
        .to_string()
}

/// `90_000.0` -> `"1.5 min"`.
pub(crate) fn age_label(ms: f64) -> String {
    let s = ms / 1000.0;
    let (value, unit) = if s < 90.0 {
        (s, "s")
    } else if s < 90.0 * 60.0 {
        (s / 60.0, "min")
    } else if s < 36.0 * 3600.0 {
        (s / 3600.0, "h")
    } else {
        (s / 86_400.0, "d")
    };
    if value < 10.0 && unit != "s" {
        format!("{value:.1} {unit}")
    } else {
        format!("{value:.0} {unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_split_on_match_markers() {
        assert_eq!(
            split_matches("order 8812 [konica] toner"),
            vec![
                ("order 8812 ".to_owned(), false),
                ("konica".to_owned(), true),
                (" toner".to_owned(), false)
            ]
        );
        assert_eq!(
            split_matches("[a][b]"),
            vec![("a".to_owned(), true), ("b".to_owned(), true)]
        );
        assert!(split_matches("").is_empty());
    }

    #[test]
    fn the_application_is_named_once() {
        assert_eq!(
            app_and_window(Some("Huddle.exe"), Some("#facilities — Huddle")),
            "#facilities — Huddle"
        );
        assert_eq!(
            app_and_window(Some("EXCEL.EXE"), Some("Budget.xlsx")),
            "EXCEL — Budget.xlsx"
        );
        assert_eq!(app_and_window(Some("pwsh.exe"), None), "pwsh");
        assert_eq!(app_and_window(None, None), "Unknown application");
    }

    #[test]
    fn find_shortcuts() {
        use keyboard::{Key, Modifiers};
        assert!(is_find_key(Key::Character("f"), Modifiers::COMMAND));
        assert!(!is_find_key(Key::Character("f"), Modifiers::empty()));
        assert!(is_find_key(Key::Character("/"), Modifiers::empty()));
        assert!(!is_find_key(Key::Character("/"), Modifiers::COMMAND));
        assert!(!is_find_key(Key::Character("g"), Modifiers::COMMAND));
    }

    #[test]
    fn simultaneous_displays_are_individually_clickable_and_keep_selection() -> std::io::Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let (mut app, _) = App::boot(DataDir::new(tmp.path()), crate::Appearance::Dark);
        app.frames = None;
        app.worker = None;
        app.first = 0.0;
        app.last = 200.0;
        let other = Some(SourceId::from_bytes([9; 16]));
        app.accents = HashMap::from([(None, 0), (other, 1)]);
        let entry = |source, monitor: &str, id| TimelineEntry {
            event_id: rsrewind_core::EventId(id),
            visual_state_id: rsrewind_core::VisualStateId(id),
            started_at: Timestamp(100),
            ended_at: Timestamp(150),
            application: None,
            window_title: None,
            monitor: Some(monitor.into()),
            media_path: String::new(),
            ocr_status: "done".into(),
            source,
        };
        let entries = vec![
            entry(other, "A", 1),
            entry(None, "A", 2),
            entry(None, "B", 1),
        ];
        app.set_moments(entries.clone());
        assert_eq!(app.lanes.len(), 3);
        assert_eq!(
            app.moments.iter().map(|m| m.lane).collect::<Vec<_>>(),
            [1, 0, 2]
        );
        let cards = timeline::place(
            &app.moments,
            app.lanes.len(),
            &Camera::new(100.0, 60000.0),
            1200.0,
            640.0,
        );
        assert_eq!(cards.len(), 3);
        for card in &cards {
            let r = card.rect;
            let hit = model::hit_test(&cards, r.x + r.w / 2.0, r.y + r.h / 2.0);
            assert_eq!(hit.map(|p| p.index), Some(card.index));
            let _ = app.update(Message::Timeline(timeline::Event::Select {
                index: card.index,
                extend: false,
                toggle: false,
            }));
            let _ = app.follow_cursor();
            assert_eq!(
                app.selection.as_ref().map(|s| s.frame),
                Some(app.moments[card.index].frame())
            );
        }
        app.filter = SourceFilter::Local;
        app.set_moments(entries);
        assert_eq!(app.lanes.len(), 2);
        assert!(app.moments.iter().all(|m| m.entry.source.is_none()));
        Ok(())
    }

    #[test]
    fn a_queued_copy_waits_for_its_range_and_clearing_discards_it() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let (mut app, _) = App::boot(DataDir::new(tmp.path()), crate::Appearance::Dark);
        app.frames = None;
        let moment = TimelineEntry {
            event_id: rsrewind_core::EventId(1),
            visual_state_id: rsrewind_core::VisualStateId(1),
            started_at: Timestamp(125),
            ended_at: Timestamp(150),
            application: None,
            window_title: None,
            monitor: None,
            media_path: String::new(),
            ocr_status: "done".into(),
            source: None,
        };
        let range = || Message::Timeline(timeline::Event::Range(100.0, 200.0));
        let answer = || Answer::Between {
            entries: vec![moment.clone()],
            truncated: false,
        };
        let copy = ClipboardCopy {
            #[cfg(target_os = "macos")]
            revision: 7,
        };

        let _ = app.update(range());
        let seq = app.range_seq;
        let _ = app.update(Message::ControlCopy(seq, true));
        assert!(app.range_ask.as_ref().is_some_and(|r| r.copy.is_none()));
        let _ = app.copy_selection(copy);
        let pending = app.range_ask.as_ref().and_then(|r| r.copy);
        assert!(pending.is_some());
        #[cfg(target_os = "macos")]
        assert_eq!(pending.map(|p| p.revision), Some(copy.revision));
        assert!(app.export_note.is_none());
        let _ = app.update(Message::Ranged(seq, answer()));
        assert_eq!(app.picks.len(), 1);
        assert_eq!(app.export_note.as_deref(), Some("History is not open yet."));

        let _ = app.update(range());
        let seq = app.range_seq;
        let _ = app.copy_selection(copy);
        let _ = app.update(Message::ClearPicks);
        let _ = app.update(Message::Ranged(seq, answer()));
        assert!(app.picks.is_empty());
        assert!(app.export_note.is_none());

        let _ = app.update(range());
        let _ = app.copy_selection(copy);
        let _ = app.update(Message::Ranged(
            app.range_seq,
            Answer::Between {
                entries: Vec::new(),
                truncated: false,
            },
        ));
        let _ = app.copy_selection(copy);
        assert!(app.range_error.is_some());
        assert!(app.export_note.is_none());
        Ok(())
    }

    #[test]
    fn ages_read_naturally() {
        assert_eq!(age_label(12_000.0), "12 s");
        assert_eq!(age_label(300_000.0), "5.0 min");
        assert_eq!(age_label(3_600_000.0 * 5.0), "5.0 h");
        assert_eq!(age_label(86_400_000.0 * 30.0), "30 d");
    }
}
