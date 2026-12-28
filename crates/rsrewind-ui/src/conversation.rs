//! An optional local text source. Transcript rows live only in this panel's short-lived state.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{Local, TimeZone};
use iced::futures::channel::oneshot;
use iced::widget::{Button, button, column, container, row, scrollable, text, text_input};
use iced::{Element, Fill, Task};
use serde::{Deserialize, Serialize};

use crate::style::{MONO, Tokens};

const PROTOCOL_MARKER: &[u8] = b"tuldMi local-replay-v1\n";
const MAX_RESPONSE: u64 = 512 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);
const REFRESH: Duration = Duration::from_secs(4);
const LEASE: Duration = Duration::from_secs(8);
const BUCKET_MS: i64 = 30_000;
const RADIUS_MS: i64 = 120_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    All,
    Screen,
    Conversations,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    #[default]
    Disconnected,
    Ready,
    Disabled,
    Locked,
    MissingHistory,
    IncompatibleHistory,
    BadRequest,
    Unavailable,
}

#[derive(Clone, Deserialize)]
struct Turn {
    event_id: String,
    segment_id: String,
    start_ms: i64,
    end_ms: i64,
    speaker: String,
    text: String,
    phone: Option<bool>,
    audio: Option<bool>,
}

#[derive(Deserialize)]
struct Response {
    version: u32,
    status: Status,
    turns: Vec<Turn>,
    truncated: bool,
}

#[derive(Clone)]
pub struct Reply {
    status: Status,
    turns: Vec<Turn>,
    matches: Vec<Turn>,
    truncated: bool,
}

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reply")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl Reply {
    fn status(status: Status) -> Self {
        Self {
            status,
            turns: Vec::new(),
            matches: Vec::new(),
            truncated: false,
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request<'a> {
    Window { from_ms: i64, to_ms: i64 },
    Search { query: &'a str },
}

#[derive(Debug, Clone)]
pub enum Message {
    Connect,
    Disconnect,
    Toggle,
    ToggleAlignment,
    Scope(Scope),
    Select(bool, usize),
    Step(bool),
    Offset(String),
    ApplyOffset,
    ResetOffset,
    Open,
    Opened(bool),
    Loaded(u64, Reply),
    Expire(u64),
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Key {
    center: i64,
    query: String,
}

#[derive(Default)]
pub struct State {
    scope: Scope,
    synthetic: bool,
    linked: bool,
    visible: bool,
    exe: Option<PathBuf>,
    installation_seen: bool,
    last_discovery: Option<Instant>,
    status: Status,
    cursor_ms: i64,
    offset_ms: i64,
    offset_text: String,
    offset_invalid: bool,
    alignment_open: bool,
    query: String,
    loaded: Option<(Key, Instant)>,
    active: Option<(Key, Arc<AtomicBool>)>,
    sequence: u64,
    lease: Option<Instant>,
    lease_sequence: u64,
    turns: Vec<Turn>,
    matches: Vec<Turn>,
    selected: Option<String>,
    truncated: bool,
    launch_failed: bool,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some((_, cancel)) = self.active.take() {
            cancel.store(true, Ordering::Release);
        }
    }
}

impl State {
    pub fn new(synthetic: bool) -> Self {
        let mut state = Self::default();
        if synthetic {
            state.synthetic = true;
            state.visible = true;
            state.linked = true;
            state.status = Status::Ready;
            state.turns = demo_turns();
        }
        state
    }

    pub fn is_synthetic(&self) -> bool {
        self.synthetic
    }

    pub fn connected(&self) -> bool {
        self.synthetic
            || (self.status == Status::Ready
                && self.lease.is_some_and(|until| Instant::now() < until))
    }

    pub fn protect_window(&self) -> bool {
        self.linked || self.visible
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn wants_screen(&self) -> bool {
        !self.connected() || self.scope != Scope::Conversations
    }

    pub fn selected_event_id(&self) -> Option<&str> {
        self.connected()
            .then(|| self.selected_turn().map(|turn| turn.event_id.as_str()))
            .flatten()
    }

    // A nearby turn is a visual hint. Link an event only at its actual aligned cue.
    pub fn event_at_cue(&self, ms: i64) -> Option<&str> {
        let turn = self.selected_turn()?;
        (turn.start_ms.checked_add(self.offset_ms) == Some(ms))
            .then(|| self.selected_event_id())
            .flatten()
    }

    fn sync_selection(&mut self) {
        if self.event_at_cue(self.cursor_ms).is_some() {
            return;
        }
        let mut exact = self
            .turns
            .iter()
            .filter(|turn| turn.start_ms.checked_add(self.offset_ms) == Some(self.cursor_ms));
        self.selected = match (exact.next(), exact.next()) {
            (Some(turn), None) => Some(turn.segment_id.clone()),
            _ => None,
        };
    }

    pub fn poll(&mut self, cursor_ms: i64) -> Task<Message> {
        let previous_center = self.center();
        self.cursor_ms = cursor_ms;
        self.sync_selection();
        if self.synthetic {
            return Task::none();
        }
        if self.linked {
            if self.center() != previous_center {
                self.turns.clear();
            }
            self.request()
        } else {
            if self
                .last_discovery
                .is_none_or(|last| last.elapsed() >= REFRESH)
            {
                let (exe, seen) = installed();
                self.exe = exe;
                self.installation_seen = seen;
                self.last_discovery = Some(Instant::now());
            }
            Task::none()
        }
    }

    pub fn search(&mut self, text: &str) -> Task<Message> {
        let query: String = text.trim().chars().take(256).collect();
        if self.query != query {
            self.query = query;
            self.matches.clear();
        }
        self.request()
    }

    fn center(&self) -> i64 {
        self.cursor_ms
            .saturating_sub(self.offset_ms)
            .div_euclid(BUCKET_MS)
            .saturating_mul(BUCKET_MS)
    }

    fn key(&self) -> Key {
        Key {
            center: self.center(),
            query: if self.scope == Scope::Screen {
                String::new()
            } else {
                self.query.clone()
            },
        }
    }

    fn request(&mut self) -> Task<Message> {
        if self.synthetic {
            if self.turns.is_empty() {
                self.turns = demo_turns();
            }
            self.matches = if self.query.is_empty() || self.scope == Scope::Screen {
                Vec::new()
            } else {
                let query = self.query.to_lowercase();
                self.turns
                    .iter()
                    .filter(|turn| {
                        let text = turn.text.to_lowercase();
                        let speaker = turn.speaker.to_lowercase();
                        query
                            .split_whitespace()
                            .all(|word| text.contains(word) || speaker.contains(word))
                    })
                    .cloned()
                    .collect()
            };
            return Task::none();
        }
        if !self.linked || self.active.is_some() {
            return Task::none();
        }
        let key = self.key();
        if self
            .loaded
            .as_ref()
            .is_some_and(|(loaded, at)| *loaded == key && at.elapsed() < REFRESH)
        {
            return Task::none();
        }
        let (cancel, worker_cancel) = {
            let cancel = Arc::new(AtomicBool::new(false));
            let worker_cancel = Arc::clone(&cancel);
            (cancel, worker_cancel)
        };
        self.active = Some((key.clone(), cancel));
        self.sequence = self.sequence.wrapping_add(1);
        let sequence = self.sequence;
        background(
            move || {
                let (exe, _) = installed();
                Message::Loaded(
                    sequence,
                    exe.map_or_else(
                        || Reply::status(Status::Unavailable),
                        |exe| retrieve(&exe, &key, &worker_cancel),
                    ),
                )
            },
            Message::Loaded(sequence, Reply::status(Status::Unavailable)),
        )
    }

    fn selected_turn(&self) -> Option<&Turn> {
        let selected = self.selected.as_ref()?;
        self.turns
            .iter()
            .chain(&self.matches)
            .find(|turn| &turn.segment_id == selected)
    }

    fn choose(&mut self, matches: bool, index: usize) -> Option<i64> {
        if !self.connected() {
            return None;
        }
        let turn = if matches { &self.matches } else { &self.turns }.get(index)?;
        self.selected = Some(turn.segment_id.clone());
        turn.start_ms.checked_add(self.offset_ms)
    }

    fn clear(&mut self) {
        self.turns.clear();
        self.matches.clear();
        self.selected = None;
        self.lease = None;
        self.truncated = false;
    }

    pub fn update(&mut self, message: Message) -> (Task<Message>, Option<i64>) {
        let task = match message {
            Message::Connect
            | Message::Disconnect
            | Message::Open
            | Message::Opened(_)
            | Message::Loaded(..)
            | Message::Expire(_)
                if self.synthetic =>
            {
                Task::none()
            }
            Message::Connect => {
                self.visible = true;
                self.linked = self.exe.is_some();
                self.loaded = None;
                self.request()
            }
            Message::Disconnect => {
                self.linked = false;
                self.status = Status::Disconnected;
                self.scope = Scope::All;
                self.loaded = None;
                self.sequence = self.sequence.wrapping_add(1);
                if let Some((_, cancel)) = self.active.take() {
                    cancel.store(true, Ordering::Release);
                }
                self.clear();
                self.offset_ms = 0;
                self.offset_text.clear();
                self.offset_invalid = false;
                Task::none()
            }
            Message::Toggle => {
                self.visible = !self.visible;
                Task::none()
            }
            Message::ToggleAlignment => {
                self.alignment_open = !self.alignment_open;
                Task::none()
            }
            Message::Scope(scope) => {
                self.scope = scope;
                if scope != Scope::Screen {
                    self.visible = true;
                } else {
                    self.matches.clear();
                }
                self.request()
            }
            Message::Select(matches, index) => return (Task::none(), self.choose(matches, index)),
            Message::Step(next) => {
                let current = self
                    .selected
                    .as_ref()
                    .and_then(|id| self.turns.iter().position(|turn| &turn.segment_id == id));
                let index = match (next, current) {
                    (true, Some(i)) => (i + 1).min(self.turns.len().saturating_sub(1)),
                    (false, Some(i)) => i.saturating_sub(1),
                    _ => 0,
                };
                return (Task::none(), self.choose(false, index));
            }
            Message::Offset(value) => {
                self.offset_text = value.chars().take(16).collect();
                self.offset_invalid = false;
                Task::none()
            }
            Message::ApplyOffset => {
                let offset = self
                    .offset_text
                    .trim()
                    .parse::<i64>()
                    .ok()
                    .filter(|ms| (-86_400_000..=86_400_000).contains(ms));
                self.offset_invalid = offset.is_none();
                if let Some(ms) = offset {
                    self.offset_ms = ms;
                    self.turns.clear();
                    self.loaded = None;
                }
                self.request()
            }
            Message::ResetOffset => {
                self.offset_ms = 0;
                self.offset_text.clear();
                self.offset_invalid = false;
                self.turns.clear();
                self.loaded = None;
                self.request()
            }
            Message::Open => {
                self.launch_failed = false;
                let Some(event) = self
                    .selected_event_id()
                    .filter(|event| valid_event_id(event))
                    .map(str::to_owned)
                else {
                    return (Task::none(), None);
                };
                background(
                    move || Message::Opened(launch(&event)),
                    Message::Opened(false),
                )
            }
            Message::Opened(success) => {
                self.launch_failed = !success;
                Task::none()
            }
            Message::Loaded(sequence, reply) if sequence == self.sequence && self.linked => {
                self.accept(reply)
            }
            Message::Expire(sequence) if sequence == self.lease_sequence => {
                self.clear();
                self.status = Status::Unavailable;
                Task::none()
            }
            Message::Loaded(..) | Message::Expire(_) => Task::none(),
        };
        (task, None)
    }

    fn accept(&mut self, reply: Reply) -> Task<Message> {
        let Some((key, _)) = self.active.take() else {
            return Task::none();
        };
        self.loaded = Some((key.clone(), Instant::now()));
        self.status = reply.status;
        if reply.status != Status::Ready {
            self.lease_sequence = self.lease_sequence.wrapping_add(1);
            self.clear();
            return Task::none();
        }
        let desired = self.key();
        if key.query == desired.query {
            self.matches = reply.matches;
        }
        if key.center == desired.center {
            self.turns = reply.turns;
        }
        self.sync_selection();
        self.truncated = reply.truncated;
        self.lease = Some(Instant::now() + LEASE);
        self.lease_sequence = self.lease_sequence.wrapping_add(1);
        let lease = self.lease_sequence;
        let expiry = background(
            move || {
                thread::sleep(LEASE);
                Message::Expire(lease)
            },
            Message::Expire(lease),
        );
        if key == desired {
            expiry
        } else {
            Task::batch([expiry, self.request()])
        }
    }

    pub fn search_controls(&self) -> Element<'_, Message> {
        if !self.connected() {
            return row![].into();
        }
        row![
            scope_button("All", Scope::All, self.scope),
            scope_button("Screen text", Scope::Screen, self.scope),
            scope_button("Conversations", Scope::Conversations, self.scope),
        ]
        .spacing(6)
        .into()
    }

    pub fn view(&self, cursor_ms: i64, t: Tokens) -> Element<'_, Message> {
        let title = if self.visible {
            "Conversation  ▾"
        } else {
            "Conversation  ▸"
        };
        let header = button(text(title).size(13))
            .padding([6, 10])
            .style(move |_, status| t.transport(status))
            .on_press(Message::Toggle);
        if !self.visible {
            return container(header).width(Fill).into();
        }
        let mut panel = column![header].spacing(8);
        if self.synthetic {
            panel = panel.push(
                container(text("SYNTHETIC SUPPORT CALL").size(10).font(MONO))
                    .padding([3, 7])
                    .style(move |_| t.pill(t.gold)),
            );
        }
        if !self.linked {
            if self.exe.is_some() {
                panel = panel
                    .push(text("Visible conversations can be saved by screen recorders. Pause capture before viewing sensitive turns.").size(12).color(t.text_2))
                    .push(action_button("Connect tuldMi", Message::Connect, t));
            } else {
                let status = if !cfg!(target_os = "macos") {
                    "Local replay is available in the macOS candidate."
                } else if self.installation_seen {
                    "The installed tuldMi does not support local replay."
                } else {
                    "Install a compatible tuldMi in Applications to connect."
                };
                panel = panel.push(text(status).size(12).color(t.text_2));
            }
            return container(panel)
                .width(Fill)
                .padding(10)
                .style(move |_| t.panel())
                .into();
        }

        if !self.synthetic {
            panel = panel.push(action_button("Disconnect tuldMi", Message::Disconnect, t));
        }
        if !self.connected() {
            let status = match self.status {
                Status::Disabled => {
                    "Enable local replay in tuldMi under Settings → Privacy & data."
                }
                Status::Locked => "The local tuldMi history is locked or could not be unlocked.",
                Status::MissingHistory => "No local history is available in tuldMi.",
                Status::IncompatibleHistory => {
                    "The tuldMi installation and history use different formats."
                }
                Status::Disconnected => "Checking tuldMi access…",
                _ => "The tuldMi connection is temporarily unavailable.",
            };
            return container(panel.push(text(status).size(12).color(t.text_2)))
                .width(Fill)
                .padding(10)
                .style(move |_| t.panel())
                .into();
        }

        let selected = self.selected_turn();
        let can_open = selected.is_some_and(|turn| valid_event_id(&turn.event_id));
        let mut transport = row![
            action_button("‹ Previous", Message::Step(false), t)
                .on_press_maybe((!self.turns.is_empty()).then_some(Message::Step(false))),
            action_button("Next ›", Message::Step(true), t)
                .on_press_maybe((!self.turns.is_empty()).then_some(Message::Step(true))),
        ]
        .spacing(6);
        if !self.synthetic {
            transport = transport.push(
                action_button("Open in tuldMi", Message::Open, t)
                    .on_press_maybe(can_open.then_some(Message::Open)),
            );
        }
        panel = panel.push(transport.wrap());
        let alignment_title = format!(
            "Alignment offset  {:+} ms  {}",
            self.offset_ms,
            if self.alignment_open { "▾" } else { "▸" }
        );
        panel = panel.push(
            button(text(alignment_title).size(11))
                .padding([4, 7])
                .style(move |_, status| t.row(self.alignment_open, status, t.rewind))
                .on_press(Message::ToggleAlignment),
        );
        if self.alignment_open {
            panel = panel.push(
                row![
                    text_input("Offset (ms)", &self.offset_text)
                        .on_input(Message::Offset)
                        .on_submit(Message::ApplyOffset)
                        .style(move |_, status| t.search(status)),
                    action_button("Apply", Message::ApplyOffset, t),
                    action_button("Reset", Message::ResetOffset, t),
                ]
                .spacing(6)
                .wrap(),
            );
        }
        if self.offset_invalid {
            panel = panel.push(
                text("Enter a whole number of milliseconds within 24 hours.")
                    .size(11)
                    .color(t.rose),
            );
        }
        if self.launch_failed {
            panel = panel.push(
                text("Could not open this event in tuldMi.")
                    .size(11)
                    .color(t.rose),
            );
        }
        if !self.synthetic && selected.is_some_and(|turn| turn.audio == Some(false)) {
            panel = panel.push(
                text("This turn has no retained audio.")
                    .size(11)
                    .color(t.text_3),
            );
        }
        if self.truncated {
            panel = panel.push(
                text("Results are limited. Narrow the query or move the cursor.")
                    .size(11)
                    .color(t.gold),
            );
        }

        if let Some(turn) = selected {
            let note = column![
                text("SELECTED TURN").size(10).font(MONO).color(t.text_3),
                row![
                    text("Timestamp").size(11).color(t.text_3),
                    text(timestamp(turn.start_ms))
                        .size(11)
                        .font(MONO)
                        .color(t.rewind_bright),
                ]
                .spacing(8)
                .wrap(),
                text(format!("{} · Transcript", turn.speaker))
                    .size(11)
                    .color(t.text_2),
                text(&turn.text).size(13),
            ]
            .spacing(4);
            panel = panel.push(
                container(note)
                    .width(Fill)
                    .padding(9)
                    .style(move |_| t.panel()),
            );
        }

        let mut list = column![].spacing(5);
        if !self.query.is_empty() && self.scope != Scope::Screen {
            list = list.push(text("Search results").size(11).color(t.text_2));
            if self.matches.is_empty() {
                list = list.push(text("No matching turns.").size(11).color(t.text_3));
            }
            for (index, turn) in self.matches.iter().enumerate() {
                list = list.push(self.turn(turn, Message::Select(true, index), false, t));
            }
        }
        list = list.push(text("Nearby turns").size(11).color(t.text_2));
        if self.turns.is_empty() {
            list = list.push(
                text("No transcript turns in this window.")
                    .size(11)
                    .color(t.text_3),
            );
        }
        let actual_cursor = cursor_ms.saturating_sub(self.offset_ms);
        let nearby = self
            .turns
            .iter()
            .filter_map(|turn| {
                let distance = if actual_cursor >= turn.start_ms && actual_cursor <= turn.end_ms {
                    0
                } else {
                    actual_cursor
                        .abs_diff(turn.start_ms)
                        .min(actual_cursor.abs_diff(turn.end_ms))
                };
                (distance <= 5_000).then_some((distance, turn.segment_id.as_str()))
            })
            .min()
            .map(|(_, id)| id);
        for (index, turn) in self.turns.iter().enumerate() {
            list = list.push(self.turn(
                turn,
                Message::Select(false, index),
                nearby == Some(turn.segment_id.as_str()),
                t,
            ));
        }
        container(
            panel.push(
                container(scrollable(list).height(Fill))
                    .width(Fill)
                    .padding([6, 3])
                    .style(move |_| t.panel()),
            ),
        )
        .width(Fill)
        .padding(10)
        .style(move |_| t.panel())
        .into()
    }

    fn turn<'a>(
        &'a self,
        turn: &'a Turn,
        message: Message,
        nearby: bool,
        t: Tokens,
    ) -> Element<'a, Message> {
        let source = match turn.phone {
            Some(true) => " · Phone import (origin unverified)",
            None if !self.synthetic => " · Origin unverified",
            _ => "",
        };
        let selected = self.selected.as_ref() == Some(&turn.segment_id);
        button(
            column![
                text(format!(
                    "{} · {}{source}",
                    timestamp(turn.start_ms),
                    turn.speaker
                ))
                .size(10)
                .font(MONO)
                .color(t.text_3),
                text(&turn.text).size(12),
            ]
            .spacing(4),
        )
        .width(Fill)
        .padding([7, 8])
        .style(move |_, status| {
            t.row(
                selected || nearby,
                status,
                if selected { t.rewind } else { t.text_3 },
            )
        })
        .on_press(message)
        .into()
    }
}

fn demo_turns() -> Vec<Turn> {
    const BASE: i64 = 1_796_126_400_000;
    [
        (10_125, "There's the error again."),
        (
            22_375,
            "I paused screen capture before switching to the private dashboard.",
        ),
        (40_625, "The retest passed after the cache reset."),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (offset, text))| Turn {
        event_id: format!("synthetic-event-{}", index + 1),
        segment_id: format!("synthetic-turn-{}", index + 1),
        start_ms: BASE + offset,
        end_ms: BASE + offset + 2_000,
        speaker: "Jordan".into(),
        text: text.into(),
        phone: Some(false),
        audio: Some(false),
    })
    .collect()
}

fn scope_button(label: &'static str, value: Scope, selected: Scope) -> Element<'static, Message> {
    button(text(label).size(12))
        .style(move |theme, status| {
            if value == selected {
                button::primary(theme, status)
            } else {
                button::secondary(theme, status)
            }
        })
        .on_press(Message::Scope(value))
        .into()
}

fn action_button<'a>(label: &'a str, message: Message, t: Tokens) -> Button<'a, Message> {
    button(text(label).size(11))
        .padding([5, 9])
        .style(move |_, status| t.transport(status))
        .on_press(message)
}

fn timestamp(at_ms: i64) -> String {
    Local
        .timestamp_millis_opt(at_ms)
        .single()
        .map(|at| at.format("%b %d, %Y · %H:%M:%S%.3f %:z").to_string())
        .unwrap_or_else(|| "Time unavailable".into())
}

fn background(work: impl FnOnce() -> Message + Send + 'static, failed: Message) -> Task<Message> {
    let (tx, rx) = oneshot::channel();
    let _ = thread::Builder::new()
        .name("local-replay".into())
        .spawn(move || {
            let _ = tx.send(work());
        });
    Task::perform(rx, move |message| message.unwrap_or(failed))
}

fn compatible(bundle: &Path) -> Option<PathBuf> {
    let marker = bundle.join("Contents/Resources/replay-v1.marker");
    let metadata = marker.symlink_metadata().ok()?;
    if !metadata.is_file()
        || metadata.len() != PROTOCOL_MARKER.len() as u64
        || marker.canonicalize().ok()? != marker
        || std::fs::read(&marker).ok().as_deref() != Some(PROTOCOL_MARKER)
    {
        return None;
    }

    ["tuldmi", "tuldMi"]
        .into_iter()
        .map(|name| bundle.join("Contents/MacOS").join(name))
        .find(|exe| {
            exe.symlink_metadata().is_ok_and(|meta| meta.is_file())
                && exe.canonicalize().is_ok_and(|path| path == *exe)
        })
}

fn installed() -> (Option<PathBuf>, bool) {
    if !cfg!(target_os = "macos") {
        return (None, false);
    }
    let mut roots = vec![PathBuf::from("/Applications")];
    if let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        roots.push(home.join("Applications"));
    }
    let mut seen = false;
    for root in roots {
        let bundle = root.join("tuldMi.app");
        seen |= bundle.is_dir();
        if let Some(path) = compatible(&bundle) {
            return (Some(path), true);
        }
    }
    (None, seen)
}

fn request(exe: &Path, request: &Request<'_>, cancel: &AtomicBool) -> Option<Response> {
    // The user can upgrade, remove or replace a bundle during a viewer session.
    if installed().0.as_deref() != Some(exe) {
        return None;
    }
    let input = serde_json::to_vec(request).ok()?;
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let mut child = Command::new(exe)
        .arg("local-replay-v1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let deadline = Instant::now() + TIMEOUT;
    let output = thread::Builder::new()
        .name("local-replay-output".into())
        .spawn(move || {
            stdin?.write_all(&input).ok()?;
            let mut output = Vec::new();
            stdout?
                .take(MAX_RESPONSE + 1)
                .read_to_end(&mut output)
                .ok()?;
            (output.len() as u64 <= MAX_RESPONSE).then_some(output)
        });
    let mut success = false;
    while output.is_ok() && !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => {
                success = status.success();
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(_) => break,
        }
    }
    if !success {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let bytes = output.ok()?.join().ok()??;
    let response: Response = serde_json::from_slice(&bytes).ok()?;
    (response.version == 1 && response.turns.len() <= 80).then_some(response)
}

fn retrieve(exe: &Path, key: &Key, cancel: &AtomicBool) -> Reply {
    let window = Request::Window {
        from_ms: key.center.saturating_sub(RADIUS_MS),
        to_ms: key.center.saturating_add(RADIUS_MS + BUCKET_MS),
    };
    let Some(window) = request(exe, &window, cancel) else {
        return Reply::status(Status::Unavailable);
    };
    if window.status != Status::Ready {
        return Reply::status(window.status);
    }
    if key.query.is_empty() {
        return Reply {
            status: Status::Ready,
            turns: window.turns,
            matches: Vec::new(),
            truncated: window.truncated,
        };
    }
    let Some(search) = request(exe, &Request::Search { query: &key.query }, cancel) else {
        return Reply::status(Status::Unavailable);
    };
    if search.status != Status::Ready {
        return Reply::status(search.status);
    }
    Reply {
        status: Status::Ready,
        turns: window.turns,
        matches: search.turns,
        truncated: window.truncated || search.truncated,
    }
}

fn valid_event_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn launch(event: &str) -> bool {
    let (Some(exe), _) = installed() else {
        return false;
    };
    // The desktop's replay-only launch checks consent and suppresses unattended capture.
    let Ok(mut child) = Command::new(exe)
        .args(["--replay-event", event])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(_) => return false,
        }
    }
    // A clean desktop launch survives beyond this handoff. Reap it once it eventually exits.
    let _ = thread::Builder::new()
        .name("tuldmi-player".into())
        .spawn(move || {
            let _ = child.wait();
        });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_conversation_supports_search_alignment_and_stepping_without_discovery() {
        let mut state = State::new(true);
        assert!(state.is_synthetic() && state.connected() && state.visible());
        assert_eq!(state.selected_event_id(), None);
        let _ = state.poll(1_796_126_410_125);
        assert_eq!(state.selected_event_id(), Some("synthetic-event-1"));
        let _ = state.update(Message::Disconnect);
        let _ = state.poll(1_796_126_410_125);
        assert!(state.connected());
        assert!(state.exe.is_none() && state.last_discovery.is_none());
        let _ = state.search("RETEST passed");
        assert_eq!(state.matches.len(), 1);
        assert_eq!(
            state.update(Message::Select(true, 0)).1,
            Some(1_796_126_440_625)
        );
        let _ = state.update(Message::Offset("250".into()));
        let _ = state.update(Message::ApplyOffset);
        assert_eq!(
            state.update(Message::Step(false)).1,
            Some(1_796_126_422_625)
        );
        let _ = state.update(Message::ResetOffset);
        assert_eq!(
            state.update(Message::Step(false)).1,
            Some(1_796_126_410_125)
        );
    }

    #[test]
    fn note_references_never_follow_a_stale_or_ambiguous_transcript_selection() {
        let mut state = State::new(true);
        let error = state.turns[0].start_ms;
        let retest = state.turns[2].start_ms;
        let _ = state.poll(error);
        assert_eq!(state.event_at_cue(error), Some("synthetic-event-1"));
        assert_eq!(state.event_at_cue(retest), None);
        let _ = state.poll(retest);
        assert_eq!(state.event_at_cue(retest), Some("synthetic-event-3"));
        let _ = state.poll(retest + 1);
        assert_eq!(state.selected_event_id(), None);
        state.turns[1].start_ms = retest;
        let _ = state.poll(retest);
        assert_eq!(state.selected_event_id(), None);
        let _ = state.update(Message::Select(false, 1));
        assert_eq!(state.event_at_cue(retest), Some("synthetic-event-2"));
        state.offset_ms = 10;
        assert_eq!(state.event_at_cue(retest), None);
    }

    #[test]
    fn older_install_is_never_treated_as_a_helper() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let bundle = dir.path().canonicalize()?.join("tuldMi.app");
        let exe = bundle.join("Contents/MacOS/tuldmi");
        let marker = bundle.join("Contents/Resources/replay-v1.marker");
        std::fs::create_dir_all(bundle.join("Contents/MacOS"))?;
        std::fs::create_dir_all(bundle.join("Contents/Resources"))?;
        std::fs::write(&exe, b"old")?;
        assert_eq!(compatible(&bundle), None);
        std::fs::write(&marker, b"tuldMi local-replay-v2\n")?;
        assert_eq!(compatible(&bundle), None);
        std::fs::write(&marker, PROTOCOL_MARKER)?;
        assert_eq!(compatible(&bundle), Some(exe));
        Ok(())
    }

    #[test]
    fn expired_or_disconnected_content_is_cleared() {
        let turn = Turn {
            event_id: "018e2ec6-bfc0-75d7-9ff2-d3082ee8e785".into(),
            segment_id: "synthetic-segment".into(),
            start_ms: 150,
            end_ms: 200,
            speaker: "Remote".into(),
            text: "Test turn".into(),
            phone: Some(false),
            audio: Some(false),
        };
        let mut state = State::default();
        state.linked = true;
        state.status = Status::Ready;
        state.lease = Some(Instant::now() + LEASE);
        state.lease_sequence = 1;
        state.turns.push(turn.clone());
        state.matches.push(turn);
        assert_eq!(state.choose(false, 0), Some(150));
        assert!(state.selected_event_id().is_some());
        let _ = state.update(Message::Expire(0));
        assert!(
            state.selected_event_id().is_some(),
            "a superseded lease cannot clear live turns"
        );
        let _ = state.update(Message::Expire(1));
        assert!(state.turns.is_empty() && state.matches.is_empty());
        assert_eq!(state.selected_event_id(), None);
        let _ = state.update(Message::Disconnect);
        let _ = state.update(Message::Loaded(0, Reply::status(Status::Ready)));
        assert!(!state.connected());
    }

    #[test]
    fn only_canonical_ids_can_reach_navigation() {
        assert!(valid_event_id("018e2ec6-bfc0-75d7-9ff2-d3082ee8e785"));
        assert!(!valid_event_id("--bad"));
        assert!(!valid_event_id("018e2ec6-bfc0-75d7-9ff2-d3082ee8e78/"));
    }
}
