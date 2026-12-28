//! The rewind viewport: a custom wgpu widget showing recorded moments as screenshot cards in a
//! 2.5D room (time runs into depth, one lane per source and display), and the filament strip beneath it.
//!
//! - [`model`]: layout, camera, culling and hit testing as plain, unit-tested math.
//! - [`cache`]: the byte-bounded LRU used for thumbnails (CPU) and textures (GPU).
//! - [`gpu`]: the wgpu pipeline and its texture cache.
//! - this file: the iced `shader::Program`s that turn pointer input into [`Event`]s and app state
//!   into draw lists.

pub mod cache;
pub mod gpu;
pub mod model;

use crate::style::Tokens;
use crate::thumb::Bgra;
use cache::ByteLru;
use gpu::{Cards, Quad, TexKey};
use iced::event::Event as UiEvent;
use iced::mouse;
use iced::widget::shader::{self, Action};
use iced::{Color, Point, Rectangle};
use model::{Camera, Card, Filament, Placed};
use rsrewind_core::{SourceId, TimelineEntry, VisualStateId};
use std::collections::HashSet;
use std::sync::Arc;

/// A stored picture: which source, which visual state. Thumbnails and textures are cached by it.
pub type FrameKey = (Option<SourceId>, VisualStateId);

const ROOM_SLOT: u64 = 1;
const FILAMENT_SLOT: u64 = 2;

/// One recorded moment in the room.
#[derive(Debug, Clone)]
pub struct Moment {
    pub entry: TimelineEntry,
    /// Position among the lanes on screen (only the selected sources have one).
    pub lane: usize,
    /// The source's accent, stable whatever is filtered.
    pub accent: usize,
}

/// The moment on screen at `cursor` (Unix ms): the latest one that started at or before it, across all
/// loaded lanes. `moments` are in timeline order (`TimelineEntry::cursor`). `None` before the first.
pub fn moment_at(moments: &[Moment], cursor: f64) -> Option<usize> {
    moments
        .iter()
        .enumerate()
        .filter(|(_, m)| m.entry.started_at.0 as f64 <= cursor)
        .max_by_key(|(_, m)| m.entry.cursor())
        .map(|(i, _)| i)
}

impl Moment {
    pub fn frame(&self) -> FrameKey {
        (self.entry.source, self.entry.visual_state_id)
    }

    pub fn card(&self) -> Card {
        Card {
            lane: self.lane,
            started_at: self.entry.started_at.0,
            ended_at: self.entry.ended_at.0,
        }
    }
}

/// What the viewport asks the application to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    Context(usize),
    /// Move the cursor to this moment (Unix ms).
    Scrub(f64),
    /// Select moments starting between the two endpoints of a Shift-drag on the strip.
    Range(f64, f64),
    /// The pointer is over this moment (index into the moments), or none.
    Hover(Option<usize>),
    /// This moment was clicked: alone, with Shift (`extend`: select the range from the anchor), or
    /// with Ctrl/Cmd (`toggle`: add or remove it from the selection).
    Select {
        index: usize,
        extend: bool,
        toggle: bool,
    },
    /// This picture was double-clicked: open it in the viewer. A frame, not an index, because the
    /// loaded moments may change between the two clicks.
    Open(FrameKey),
}

/// Two clicks closer than this in time and distance are a double-click.
pub const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(450);
pub const DOUBLE_CLICK_SLOP: f32 = 6.0;

/// Whether a click at `at`, `now`, completes a double-click begun by `previous`.
pub fn is_double_click(
    previous: Option<(std::time::Instant, Point)>,
    now: std::time::Instant,
    at: Point,
) -> bool {
    previous.is_some_and(|(then, from)| {
        now.saturating_duration_since(then) <= DOUBLE_CLICK
            && (at.x - from.x).abs() <= DOUBLE_CLICK_SLOP
            && (at.y - from.y).abs() <= DOUBLE_CLICK_SLOP
    })
}

/// Lays out moments the same way for drawing, hit testing and deciding which pictures to load.
pub fn place(
    moments: &[Moment],
    lanes: usize,
    camera: &Camera,
    width: f32,
    height: f32,
) -> Vec<Placed> {
    let cards: Vec<Card> = moments.iter().map(Moment::card).collect();
    camera.place(&cards, lanes, width, height)
}

/// The room: everything it needs to draw one frame, borrowed from the application.
pub struct Room<'a, F> {
    pub moments: &'a [Moment],
    pub lanes: usize,
    pub camera: Camera,
    /// Oldest and newest moments in history, bounds for scrubbing.
    pub first: f64,
    pub last: f64,
    /// Decoded thumbnails; cards without one are drawn as placeholders until it arrives.
    pub thumbs: &'a ByteLru<FrameKey, Arc<Bgra>>,
    pub selected: Option<FrameKey>,
    /// Pictures that match the current search.
    pub matched: &'a HashSet<FrameKey>,
    /// Pictures in the multi-frame selection.
    pub picked: &'a HashSet<FrameKey>,
    /// Pictures that are keyframes (automatic stops): drawn with a small tab.
    pub keyframes: &'a HashSet<FrameKey>,
    /// The user's marks (Unix ms): drawn as a line across the floor at their depth.
    pub marks: &'a [f64],
    pub tokens: Tokens,
    pub on_event: F,
}

#[derive(Debug, Default)]
pub struct RoomState {
    /// Shift / Ctrl held, for selection clicks.
    modifiers: iced::keyboard::Modifiers,
    drag: Option<Drag>,
    hovered: Option<usize>,
    /// The last click on a card: when, where, which card (for double-click).
    last_click: Option<(std::time::Instant, Point, FrameKey)>,
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    from: Point,
    camera: Camera,
    moved: bool,
}

impl<Message, F> shader::Program<Message> for Room<'_, F>
where
    F: Fn(Event) -> Message,
{
    type State = RoomState;
    type Primitive = Cards;

    fn update(
        &self,
        state: &mut RoomState,
        event: &UiEvent,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        if let UiEvent::Keyboard(iced::keyboard::Event::ModifiersChanged(modifiers)) = event {
            state.modifiers = *modifiers;
            return None;
        }
        let UiEvent::Mouse(event) = event else {
            return None;
        };
        match event {
            mouse::Event::ButtonPressed(mouse::Button::Right) => {
                let at = cursor.position_in(bounds)?;
                let placed = place(
                    self.moments,
                    self.lanes,
                    &self.camera,
                    bounds.width,
                    bounds.height,
                );
                let hit = model::hit_test(&placed, at.x, at.y)?;
                Some(Action::publish((self.on_event)(Event::Context(hit.index))).and_capture())
            }
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let at = cursor.position_in(bounds)?;
                state.drag = Some(Drag {
                    from: at,
                    camera: self.camera,
                    moved: false,
                });
                Some(Action::capture())
            }
            mouse::Event::CursorMoved { .. } => {
                if let Some(drag) = state.drag.as_mut() {
                    let at = cursor.position_from(bounds.position())?;
                    let (dx, dy) = (at.x - drag.from.x, at.y - drag.from.y);
                    if dx.abs() + dy.abs() > 4.0 {
                        drag.moved = true;
                    }
                    if !drag.moved {
                        return None;
                    }
                    // Down or right pulls older moments toward the camera.
                    let fraction = f64::from((dy + dx) / bounds.height.max(1.0));
                    let moved = drag.camera.scrubbed(fraction, self.first, self.last);
                    return Some(Action::publish((self.on_event)(Event::Scrub(moved.cursor))));
                }
                let hovered = cursor.position_in(bounds).and_then(|at| {
                    let placed = place(
                        self.moments,
                        self.lanes,
                        &self.camera,
                        bounds.width,
                        bounds.height,
                    );
                    model::hit_test(&placed, at.x, at.y).map(|p| p.index)
                });
                if hovered == state.hovered {
                    return None;
                }
                state.hovered = hovered;
                Some(Action::publish((self.on_event)(Event::Hover(hovered))))
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                let drag = state.drag.take()?;
                if drag.moved {
                    return Some(Action::capture());
                }
                let at = cursor.position_in(bounds)?;
                let now = std::time::Instant::now();
                // The first click cues the room, so the card may have moved under the pointer:
                // a double-click opens the card the first click hit.
                if !state.modifiers.shift()
                    && !state.modifiers.command()
                    && let Some((then, from, frame)) = state.last_click
                    && is_double_click(Some((then, from)), now, at)
                {
                    state.last_click = None;
                    return Some(
                        Action::publish((self.on_event)(Event::Open(frame))).and_capture(),
                    );
                }
                let placed = place(
                    self.moments,
                    self.lanes,
                    &self.camera,
                    bounds.width,
                    bounds.height,
                );
                let Some(hit) = model::hit_test(&placed, at.x, at.y) else {
                    state.last_click = None;
                    return None;
                };
                let (extend, toggle) = (state.modifiers.shift(), state.modifiers.command());
                // A selection click is not the first half of a double-click.
                state.last_click = (!extend && !toggle)
                    .then(|| self.moments.get(hit.index).map(|m| (now, at, m.frame())))
                    .flatten();
                Some(
                    Action::publish((self.on_event)(Event::Select {
                        index: hit.index,
                        extend,
                        toggle,
                    }))
                    .and_capture(),
                )
            }
            mouse::Event::WheelScrolled { delta } => {
                cursor.position_in(bounds)?;
                let fraction = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => f64::from(-y) * 0.05,
                    mouse::ScrollDelta::Pixels { y, .. } => {
                        f64::from(-y / bounds.height.max(1.0)) * 0.5
                    }
                };
                let moved = self.camera.scrubbed(fraction, self.first, self.last);
                Some(Action::publish((self.on_event)(Event::Scrub(moved.cursor))).and_capture())
            }
            mouse::Event::CursorLeft => {
                state.hovered.take()?;
                Some(Action::publish((self.on_event)(Event::Hover(None))))
            }
            _ => None,
        }
    }

    fn draw(&self, state: &RoomState, _cursor: mouse::Cursor, bounds: Rectangle) -> Cards {
        let t = &self.tokens;
        let (w, h) = (bounds.width, bounds.height);
        let mut quads = Vec::new();
        let mut pictures = Vec::new();

        // The floor: a few receding lines, brightest at the camera.
        for i in 0..=8 {
            let z = i as f32 / 8.0;
            let y = self.camera.floor_y(self.lanes, w, h, z);
            let span = w * (0.98 - 0.5 * z);
            quads.push(Quad::solid(
                [(w - span) / 2.0, y, span, 1.0],
                t.line,
                0.0,
                0.9 - 0.75 * z,
            ));
        }

        // Marks: a gold line across the floor at their depth (labels are drawn by the app).
        for &mark in self.marks {
            let at = mark as i64;
            let Some(z) = self.camera.depth(at, at).filter(|z| *z >= 0.0) else {
                continue;
            };
            let y = self.camera.floor_y(self.lanes, w, h, z);
            let span = w * (0.98 - 0.5 * z);
            quads.push(Quad::solid(
                [(w - span) / 2.0, y - 1.0, span, 2.0],
                t.gold,
                1.0,
                0.95 - 0.6 * z,
            ));
        }

        for placed in place(self.moments, self.lanes, &self.camera, w, h) {
            let Some(moment) = self.moments.get(placed.index) else {
                continue;
            };
            let key = moment.frame();
            let rect = placed.rect;
            let picture = self.thumbs.peek(&key).cloned();
            let image = picture.as_ref().map(|p| {
                let inset = (3.0 * rect.w / 240.0).clamp(1.0, 4.0);
                let inner = model::Rect {
                    x: rect.x + inset,
                    y: rect.y + inset,
                    w: rect.w - 2.0 * inset,
                    h: rect.h - 2.0 * inset,
                };
                let fit = inner.fit(p.width as f32 / p.height.max(1) as f32);
                [fit.x, fit.y, fit.w, fit.h]
            });
            let lane = t.lane(moment.accent);
            let selected = self.selected == Some(key);
            let hovered = state.hovered == Some(placed.index);
            let matched = self.matched.contains(&key);
            let picked = self.picked.contains(&key);
            let (border, border_width, glow) = if selected {
                (t.rewind_bright, 2.5, 14.0)
            } else if picked {
                (t.mint, 2.5, 6.0)
            } else if matched {
                (t.gold, 2.0, 0.0)
            } else if hovered {
                (lane, 2.0, 0.0)
            } else {
                (lane.scale_alpha(0.65), 1.2, 0.0)
            };
            quads.push(Quad {
                rect: [rect.x, rect.y, rect.w, rect.h],
                image,
                fill: if picture.is_some() {
                    Color::BLACK
                } else {
                    t.raised
                },
                border,
                radius: (8.0 * rect.w / 240.0).clamp(2.0, 10.0),
                border_width,
                opacity: placed.alpha,
                glow,
                texture: picture.as_ref().map(|_| TexKey::thumb(key)),
            });
            if self.keyframes.contains(&key) {
                // A small tab on the card's top edge: an automatic stop.
                let tab_w = (rect.w * 0.18).clamp(6.0, 36.0);
                let tab_h = (rect.h * 0.035).clamp(2.0, 5.0);
                quads.push(Quad::solid(
                    [rect.x + rect.w * 0.06, rect.y - tab_h, tab_w, tab_h],
                    t.rewind_bright,
                    tab_h / 2.0,
                    placed.alpha,
                ));
            }
            if let Some(picture) = picture {
                pictures.push((TexKey::thumb(key), picture));
            }
        }
        Cards {
            slot: ROOM_SLOT,
            quads,
            pictures,
        }
    }

    fn mouse_interaction(
        &self,
        state: &RoomState,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.drag.is_some_and(|d| d.moved) {
            mouse::Interaction::Grabbing
        } else if state.hovered.is_some() {
            mouse::Interaction::Pointer
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

/// The filament: all of history on one line, a mark per loaded moment, the cursor as a lit bead.
pub struct Strip<F> {
    pub filament: Filament,
    /// `(from, to, colour)` of each gap: drawn as a faint band under the line.
    pub gaps: Vec<(f64, f64, Color)>,
    /// `(time, lane colour)` per loaded moment, oldest first.
    pub marks: Vec<(f64, Color)>,
    /// Keyframes in the loaded window (Unix ms).
    pub stops: Vec<f64>,
    /// The user's marks (Unix ms), over all history.
    pub flags: Vec<f64>,
    /// The multi-frame selection's span, if any.
    pub picked: Option<(f64, f64)>,
    pub cursor: f64,
    pub tokens: Tokens,
    pub on_event: F,
}

#[derive(Debug, Default)]
pub struct StripState {
    dragging: bool,
    modifiers: iced::keyboard::Modifiers,
    /// Time at press and the latest pointer time. Ordinary drags still scrub.
    range: Option<(f64, f64)>,
}

impl<Message, F> shader::Program<Message> for Strip<F>
where
    F: Fn(Event) -> Message,
{
    type State = StripState;
    type Primitive = Cards;

    fn update(
        &self,
        state: &mut StripState,
        event: &UiEvent,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        match event {
            UiEvent::Keyboard(iced::keyboard::Event::ModifiersChanged(modifiers)) => {
                state.modifiers = *modifiers;
                return None;
            }
            UiEvent::Window(iced::window::Event::Unfocused) => {
                *state = StripState::default();
                return Some(Action::request_redraw());
            }
            _ => {}
        }
        let UiEvent::Mouse(event) = event else {
            return None;
        };
        let time = |x| self.filament.t_of(x, bounds.width);
        let publish = |event| Action::publish((self.on_event)(event)).and_capture();
        match event {
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let t = time(cursor.position_in(bounds)?.x);
                state.dragging = true;
                if state.modifiers.shift() {
                    state.range = Some((t, t));
                    Some(Action::request_redraw().and_capture())
                } else {
                    state.range = None;
                    Some(publish(Event::Scrub(t)))
                }
            }
            mouse::Event::CursorMoved { .. } if state.dragging => {
                let t = time(cursor.position_from(bounds.position())?.x);
                if let Some((_, end)) = &mut state.range {
                    *end = t;
                    Some(Action::request_redraw().and_capture())
                } else {
                    Some(publish(Event::Scrub(t)))
                }
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) if state.dragging => {
                state.dragging = false;
                if let Some((start, last)) = state.range.take() {
                    let end = cursor
                        .position_from(bounds.position())
                        .map_or(last, |p| time(p.x));
                    Some(publish(Event::Range(start.min(end), start.max(end))))
                } else {
                    Some(Action::capture())
                }
            }
            _ => None,
        }
    }

    fn draw(&self, state: &StripState, _cursor: mouse::Cursor, bounds: Rectangle) -> Cards {
        let t = &self.tokens;
        let (w, h) = (bounds.width, bounds.height);
        let mid = h / 2.0;
        let inset = Filament::INSET;
        let mut quads = vec![Quad::solid(
            [inset, mid - 0.75, (w - 2.0 * inset).max(0.0), 1.5],
            t.line,
            0.75,
            1.0,
        )];
        // Gaps: faint bands, at least a pixel wide so a short one on a long day is still visible.
        for (from, to, color) in &self.gaps {
            let (a, b) = (self.filament.x_of(*from, w), self.filament.x_of(*to, w));
            quads.push(Quad::solid(
                [a, mid - 9.0, (b - a).max(1.0), 18.0],
                *color,
                2.0,
                0.22,
            ));
        }
        // Marks: thin ticks, merged when closer than a pixel so a dense day stays cheap.
        let mut last_x = f32::NEG_INFINITY;
        for (time, color) in &self.marks {
            let x = self.filament.x_of(*time, w);
            if x - last_x < 1.0 {
                continue;
            }
            last_x = x;
            quads.push(Quad::solid(
                [x - 0.75, mid - 6.0, 1.5, 12.0],
                *color,
                0.75,
                0.85,
            ));
        }
        if let Some((from, to)) = state
            .range
            .map(|(a, b)| (a.min(b), a.max(b)))
            .or(self.picked)
        {
            let (a, b) = (self.filament.x_of(from, w), self.filament.x_of(to, w));
            quads.push(Quad::solid(
                [a - 1.0, mid - 11.0, (b - a).max(0.0) + 2.0, 22.0],
                t.mint,
                3.0,
                0.25,
            ));
        }
        // Keyframes: short ticks rising from the line.
        let mut last_x = f32::NEG_INFINITY;
        for time in &self.stops {
            let x = self.filament.x_of(*time, w);
            if x - last_x < 2.0 {
                continue;
            }
            last_x = x;
            quads.push(Quad::solid(
                [x - 1.0, mid - 11.0, 2.0, 6.0],
                t.rewind_bright,
                1.0,
                0.9,
            ));
        }
        // Marks: gold flags across the whole strip height.
        for time in &self.flags {
            let x = self.filament.x_of(*time, w);
            quads.push(Quad::solid([x - 1.0, 2.0, 2.0, h - 4.0], t.gold, 1.0, 1.0));
            quads.push(Quad::solid([x, 2.0, 6.0, 5.0], t.gold, 1.0, 1.0));
        }
        let x = self.filament.x_of(self.cursor, w);
        quads.push(Quad {
            rect: [x - 5.0, mid - 5.0, 10.0, 10.0],
            image: None,
            fill: t.rewind_bright,
            border: t.rewind,
            radius: 5.0,
            border_width: 0.0,
            opacity: 1.0,
            glow: 9.0,
            texture: None,
        });
        Cards {
            slot: FILAMENT_SLOT,
            quads,
            pictures: Vec::new(),
        }
    }

    fn mouse_interaction(
        &self,
        _state: &StripState,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsrewind_core::{EventId, Timestamp};
    use std::time::{Duration, Instant};

    fn moment(at: i64, event: i64, source: Option<SourceId>) -> Moment {
        Moment {
            entry: TimelineEntry {
                event_id: EventId(event),
                visual_state_id: VisualStateId(event),
                started_at: Timestamp(at),
                ended_at: Timestamp(at + 500),
                application: None,
                window_title: None,
                monitor: None,
                media_path: String::new(),
                ocr_status: "done".into(),
                source,
            },
            lane: 0,
            accent: 0,
        }
    }

    #[test]
    fn the_stage_shows_the_latest_moment_started_at_or_before_the_cursor() {
        let other = Some(SourceId::from_bytes([9; 16]));
        let moments = vec![
            moment(1_000, 1, None),
            moment(2_000, 2, None),
            moment(2_000, 1, other),
            moment(5_000, 3, None),
        ];
        assert_eq!(moment_at(&moments, 500.0), None, "before the first moment");
        assert_eq!(
            moment_at(&moments, 1_000.0),
            Some(0),
            "exactly at its start"
        );
        assert_eq!(
            moment_at(&moments, 4_999.0),
            Some(2),
            "ties at 2 s: the later in timeline order"
        );
        assert_eq!(moment_at(&moments, 9_000.0), Some(3), "after the last");
        assert_eq!(moment_at(&[], 1.0), None);
    }

    #[test]
    fn double_clicks_must_be_quick_and_close() {
        let t0 = Instant::now();
        let p = Point::new(100.0, 100.0);
        assert!(!is_double_click(None, t0, p));
        assert!(is_double_click(
            Some((t0, p)),
            t0 + Duration::from_millis(200),
            Point::new(104.0, 97.0)
        ));
        assert!(
            !is_double_click(Some((t0, p)), t0 + Duration::from_millis(600), p),
            "too slow"
        );
        assert!(
            !is_double_click(Some((t0, p)), t0, Point::new(120.0, 100.0)),
            "moved away"
        );
        // A clock that goes backwards is not a double-click forever after.
        assert!(is_double_click(
            Some((t0 + Duration::from_millis(5), p)),
            t0,
            p
        ));
    }

    #[test]
    fn shift_drag_previews_and_selects_a_range_in_either_direction() {
        use iced::keyboard::{Event as KeyEvent, Modifiers};
        use iced::widget::shader::Program;
        use mouse::{Button, Cursor, Event as MouseEvent};

        let strip = Strip {
            filament: Filament::new(100, 500),
            gaps: Vec::new(),
            marks: Vec::new(),
            stops: Vec::new(),
            flags: Vec::new(),
            picked: None,
            cursor: 100.0,
            tokens: Tokens::DARK,
            on_event: std::convert::identity,
        };
        let bounds = Rectangle {
            x: 0.0,
            y: 0.0,
            width: 128.0,
            height: 30.0,
        };
        let first = Point::new(Filament::INSET, 15.0);
        let last = Point::new(bounds.width - Filament::INSET, 15.0);
        let mut state = StripState::default();
        let mut on_event = |event, at| {
            strip
                .update(&mut state, &event, bounds, Cursor::Available(at))
                .and_then(|action| action.into_inner().0)
        };
        let press = UiEvent::Mouse(MouseEvent::ButtonPressed(Button::Left));
        let release = UiEvent::Mouse(MouseEvent::ButtonReleased(Button::Left));
        assert!(matches!(
            on_event(press.clone(), first),
            Some(Event::Scrub(100.0))
        ));
        assert!(matches!(
            on_event(
                UiEvent::Mouse(MouseEvent::CursorMoved { position: last }),
                last
            ),
            Some(Event::Scrub(500.0))
        ));
        assert!(on_event(release.clone(), last).is_none());

        for (start, end) in [(first, last), (last, first)] {
            on_event(
                UiEvent::Keyboard(KeyEvent::ModifiersChanged(Modifiers::SHIFT)),
                start,
            );
            assert!(on_event(press.clone(), start).is_none());
            assert!(
                on_event(
                    UiEvent::Mouse(MouseEvent::CursorMoved { position: end }),
                    end
                )
                .is_none()
            );
            on_event(
                UiEvent::Keyboard(KeyEvent::ModifiersChanged(Modifiers::NONE)),
                end,
            );
            assert!(matches!(
                on_event(release.clone(), end),
                Some(Event::Range(100.0, 500.0))
            ));
        }
    }
}
