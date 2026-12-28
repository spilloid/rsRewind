//! Background work, so the UI thread never waits on SQLite or image decoding.
//!
//! - One thread owns the [`History`] facade (SQLite connections are not `Sync`) and answers
//!   [`Ask`]s in order. When questions of the same kind pile up (typing a search, scrubbing), only
//!   the newest is answered; the rest get [`Answer::Superseded`].
//! - Two threads decode pictures through the facade's [`MediaReader`] (no database), newest
//!   request first, with a bounded queue: while scrubbing, what is on screen now matters more than
//!   what was a second ago.
//!
//! Replies travel back as futures (`oneshot` channels) that iced awaits in a `Task`. Nothing here
//! logs what was on screen: only counts and timings, at debug level.

use crate::thumb::{self, Bgra};
use crate::timeline::FrameKey;
use iced::futures::channel::oneshot;
use rsrewind_core::{
    DataDir, Gap, SearchHit, SearchQuery, SourceId, TimelineCursor, TimelineEntry, Timestamp,
    VisualDetail, VisualStateId,
};
use rsrewind_query::{
    History, Keyframe, Mark, MediaReader, SourceFilter, SourceInfo, SourceProblem, SourceRefresh,
};
use std::collections::VecDeque;
use std::future::Future;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

/// Most moments one selection (a range between two moments) may hold.
pub const MAX_RANGE: usize = 2_000;

/// Decoded pictures waiting at most; older requests are dropped first.
const MAX_QUEUED_FRAMES: usize = 192;
const DECODERS: usize = 2;

/// A question for the history thread.
#[derive(Debug, Clone)]
pub enum Ask {
    Sources,
    /// Poll for changed observations and OCR. None follows the current end of the filter.
    Refresh {
        filter: SourceFilter,
        at: Option<Timestamp>,
        limit: u32,
        detail: Option<(Option<SourceId>, VisualStateId)>,
        force: bool,
        allow_unchanged: bool,
    },
    /// A page around the camera, including long spans on quiet displays.
    Window {
        filter: SourceFilter,
        at: Timestamp,
        limit: u32,
    },
    Search {
        query: SearchQuery,
        filter: SourceFilter,
    },
    Detail {
        source: Option<SourceId>,
        id: VisualStateId,
    },
    /// The moments next to `from` in one direction: oldest first after it (`forward`), newest
    /// first before it.
    Step {
        filter: SourceFilter,
        from: TimelineCursor,
        forward: bool,
        limit: u32,
    },
    /// Stretches of `[from, to)` with nothing recorded, and why.
    Gaps {
        filter: SourceFilter,
        from: Timestamp,
        to: Timestamp,
    },
    /// The user's marks (this data folder's own).
    Marks,
    /// Keyframes whose moment starts in `[from, to]`.
    Keyframes {
        filter: SourceFilter,
        from: Timestamp,
        to: Timestamp,
    },
    /// The nearest keyframe strictly after (`forward`) or before `from`.
    StepKeyframe {
        filter: SourceFilter,
        from: Timestamp,
        forward: bool,
    },
    /// Every moment starting in `[from, to]`, oldest first, at most [`MAX_RANGE`].
    Between {
        filter: SourceFilter,
        from: Timestamp,
        to: Timestamp,
    },
}

impl Ask {
    /// Asks of one kind replace each other while queued; `Sources` never is replaced.
    fn kind(&self) -> u8 {
        match self {
            Self::Sources => 0,
            Self::Refresh { .. } => 10,
            Self::Window { .. } => 1,
            Self::Search { .. } => 2,
            Self::Detail { .. } => 3,
            Self::Step { .. } => 4,
            Self::Gaps { .. } => 5,
            Self::Marks => 6,
            Self::Keyframes { .. } => 7,
            Self::StepKeyframe { .. } => 8,
            Self::Between { .. } => 9,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Answer {
    Sources {
        sources: Vec<SourceInfo>,
        problems: Vec<SourceProblem>,
        /// Schema version of the folder's own store (see `History::own_schema`).
        own_schema: Option<u32>,
    },
    Refresh {
        sources: Vec<SourceInfo>,
        problems: Vec<SourceProblem>,
        own_schema: Option<u32>,
        layout: Vec<(Option<SourceId>, String)>,
        window: Vec<TimelineEntry>,
        detail: Option<VisualDetail>,
    },
    Unchanged,
    Window(Vec<TimelineEntry>),
    Search(Vec<SearchHit>),
    Detail(Option<VisualDetail>),
    Step(Vec<TimelineEntry>),
    Gaps(Vec<Gap>),
    Marks(Vec<Mark>),
    Keyframes(Vec<Keyframe>),
    StepKeyframe(Option<Keyframe>),
    /// Moments of a range, and whether it held more than [`MAX_RANGE`].
    Between {
        entries: Vec<TimelineEntry>,
        truncated: bool,
    },
    /// A newer question of the same kind arrived first.
    Superseded,
    /// The query failed; the message is for display (no screen content in it).
    Failed(String),
    /// The worker is gone (only at shutdown).
    Gone,
}

struct Job {
    ask: Ask,
    reply: oneshot::Sender<Answer>,
}

/// Handle to the history thread. Cheap to clone.
#[derive(Clone)]
pub struct HistoryWorker {
    jobs: mpsc::Sender<Job>,
}

impl std::fmt::Debug for HistoryWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HistoryWorker")
    }
}

impl HistoryWorker {
    /// Starts the history thread (which opens the data folder) and the decoders it feeds.
    pub fn start(data: DataDir) -> std::io::Result<(Self, FramePool)> {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let pool = FramePool::new();
        let decoders = pool.clone();
        std::thread::Builder::new()
            .name("rsrewind-ui-history".into())
            .spawn(move || {
                let started = Instant::now();
                let history = History::open(&data);
                tracing::debug!(
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "history ready"
                );
                decoders.set_media(history.media());
                decoders.spawn_decoders();
                serve(history, &inbox, &decoders);
            })?;
        Ok((Self { jobs }, pool))
    }

    /// Sends a question; the future resolves with the answer.
    pub fn ask(&self, ask: Ask) -> impl Future<Output = Answer> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        let sent = self.jobs.send(Job { ask, reply }).is_ok();
        async move {
            if !sent {
                return Answer::Gone;
            }
            answer.await.unwrap_or(Answer::Gone)
        }
    }
}

/// The folder stamps catch first recording and additions/removals of replica folders
/// without reopening every database on every poll.
fn store_stamps(data: &DataDir) -> (bool, Option<SystemTime>) {
    (
        data.database().is_file(),
        std::fs::metadata(data.sources_root())
            .and_then(|m| m.modified())
            .ok(),
    )
}

type RefreshKey = (
    SourceFilter,
    Option<Timestamp>,
    u32,
    Option<(Option<SourceId>, VisualStateId)>,
);

#[derive(Default)]
struct RefreshCache {
    revisions: Vec<i64>,
    request: Option<RefreshKey>,
    source_cache: SourceRefresh,
    counted: Option<Instant>,
    sources: Vec<SourceInfo>,
}

impl RefreshCache {
    fn query(
        &mut self,
        history: &History,
        key: RefreshKey,
        force: bool,
        allow_unchanged: bool,
    ) -> rsrewind_query::Result<Answer> {
        let revisions = history.revisions()?;
        let changed = self.revisions != revisions;
        if allow_unchanged && !force && !changed && self.request == Some(key) {
            return Ok(Answer::Unchanged);
        }
        // Heartbeats also advance SQLite revisions. Reconcile periodically only after
        // observing a change in history itself, with explicit Latest always exact.
        let mut sources = history.refresh_sources(&mut self.source_cache, force)?;
        let recount = !force
            && sources != self.sources
            && self
                .counted
                .is_some_and(|at| at.elapsed() >= Duration::from_secs(60));
        if recount {
            sources = history.refresh_sources(&mut self.source_cache, true)?;
        }
        if force || recount || self.counted.is_none() {
            self.counted = Some(Instant::now());
        }
        let (filter, at, limit, selection) = key;
        let last = sources
            .iter()
            .filter(|s| filter.admits(s.source))
            .filter_map(|s| s.last)
            .max();
        let window = at
            .or(last)
            .map_or_else(|| Ok(Vec::new()), |at| history.window(filter, at, limit))?;
        let detail = selection
            .filter(|(source, _)| filter.admits(*source))
            .map_or(Ok(None), |(source, id)| {
                match history.visual_detail(source, id) {
                    Err(rsrewind_query::QueryError::UnknownSource(_)) => Ok(None),
                    result => result,
                }
            })?;
        let layout = history.display_layout()?;
        self.revisions = revisions;
        self.sources.clone_from(&sources);
        self.request = Some(key);
        Ok(Answer::Refresh {
            sources,
            problems: history.problems().to_vec(),
            own_schema: history.own_schema(),
            layout,
            window,
            detail,
        })
    }
}

fn serve(mut history: History, inbox: &mpsc::Receiver<Job>, media: &FramePool) {
    let mut stamps = store_stamps(history.data_dir());
    let mut refresh = RefreshCache::default();
    while let Ok(first) = inbox.recv() {
        let mut batch = vec![first];
        batch.extend(inbox.try_iter());
        for job in coalesce(batch) {
            let started = Instant::now();
            let kind = job.ask.kind();
            let answer = match job.ask {
                Ask::Refresh {
                    filter,
                    at,
                    limit,
                    detail,
                    force,
                    allow_unchanged,
                } => {
                    let current = store_stamps(history.data_dir());
                    if stamps != current || (force && !history.problems().is_empty()) {
                        stamps = current;
                        history = History::open(history.data_dir());
                        media.set_media(history.media());
                        refresh = RefreshCache::default();
                    }
                    refresh
                        .query(
                            &history,
                            (filter, at, limit, detail),
                            force,
                            allow_unchanged,
                        )
                        .unwrap_or_else(|error| Answer::Failed(error.to_string()))
                }
                ask => answer(&history, ask),
            };
            tracing::debug!(
                kind,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "answered"
            );
            // The asker may have stopped waiting; that is fine.
            let _ = job.reply.send(answer);
        }
    }
}

/// Keeps the newest job of each replaceable kind, in arrival order; tells the others they were
/// superseded.
fn coalesce(batch: Vec<Job>) -> Vec<Job> {
    let force_refresh = batch
        .iter()
        .any(|job| matches!(job.ask, Ask::Refresh { force: true, .. }));
    let newest: Vec<usize> = (0..batch.len())
        .filter(|&i| {
            let kind = batch[i].ask.kind();
            kind == 0 || !batch[i + 1..].iter().any(|j| j.ask.kind() == kind)
        })
        .collect();
    let mut keep = Vec::new();
    for (i, mut job) in batch.into_iter().enumerate() {
        if newest.contains(&i) {
            if let Ask::Refresh { force, .. } = &mut job.ask {
                *force |= force_refresh;
            }
            keep.push(job);
        } else {
            let _ = job.reply.send(Answer::Superseded);
        }
    }
    keep
}

fn answer(history: &History, ask: Ask) -> Answer {
    let failed = |e: rsrewind_query::QueryError| Answer::Failed(e.to_string());
    match ask {
        Ask::Refresh { .. } => Answer::Superseded,
        Ask::Sources => match history.sources() {
            Ok(sources) => Answer::Sources {
                sources,
                problems: history.problems().to_vec(),
                own_schema: history.own_schema(),
            },
            Err(e) => failed(e),
        },
        Ask::Window { filter, at, limit } => history
            .window(filter, at, limit)
            .map_or_else(failed, Answer::Window),
        Ask::Search { query, filter } => history
            .search(&query, filter)
            .map_or_else(failed, Answer::Search),
        Ask::Step {
            filter,
            from,
            forward,
            limit,
        } => if forward {
            history.later(filter, limit, from)
        } else {
            history.recent(filter, limit, Some(from))
        }
        .map_or_else(failed, Answer::Step),
        Ask::Gaps { filter, from, to } => history
            .gaps(filter, from, to, crate::gaps::MIN_GAP_MS)
            .map_or_else(failed, Answer::Gaps),
        Ask::Detail { source, id } => history
            .visual_detail(source, id)
            .map_or_else(failed, Answer::Detail),
        Ask::Marks => history.marks().map_or_else(failed, Answer::Marks),
        Ask::Keyframes { filter, from, to } => history
            .keyframes(filter, from, to)
            .map_or_else(failed, Answer::Keyframes),
        Ask::StepKeyframe {
            filter,
            from,
            forward,
        } => history
            .step_keyframe(filter, from, forward)
            .map_or_else(failed, Answer::StepKeyframe),
        Ask::Between { filter, from, to } => {
            between(history, filter, from, to).map_or_else(failed, |(entries, truncated)| {
                Answer::Between { entries, truncated }
            })
        }
    }
}

/// Pages forward from `from` until past `to` or [`MAX_RANGE`] moments.
fn between(
    history: &History,
    filter: SourceFilter,
    from: Timestamp,
    to: Timestamp,
) -> rsrewind_query::Result<(Vec<TimelineEntry>, bool)> {
    let page = rsrewind_query::MAX_LIMIT;
    between_pages(
        |after| history.later(filter, page, after),
        from,
        to,
        page as usize,
        MAX_RANGE,
    )
}

/// The paging loop of [`between`] over any source of oldest-first pages that start strictly after
/// a cursor and hold at most `page` entries: every moment starting in `[from, to]`, at most `cap`,
/// and whether more were left out.
fn between_pages<E>(
    mut later: impl FnMut(TimelineCursor) -> Result<Vec<TimelineEntry>, E>,
    from: Timestamp,
    to: Timestamp,
    page: usize,
    cap: usize,
) -> Result<(Vec<TimelineEntry>, bool), E> {
    let mut out: Vec<TimelineEntry> = Vec::new();
    let mut after = TimelineCursor::at_or_before(Timestamp(from.0.saturating_sub(1)));
    loop {
        let entries = later(after)?;
        let Some(last) = entries.last() else {
            return Ok((out, false));
        };
        after = last.cursor();
        let full = entries.len() >= page;
        for entry in entries {
            if entry.started_at > to {
                return Ok((out, false));
            }
            if out.len() >= cap {
                return Ok((out, true));
            }
            out.push(entry);
        }
        if !full {
            return Ok((out, false));
        }
    }
}

/// A picture to decode and shrink to fit `max_w` x `max_h`.
pub struct FrameJob {
    pub key: FrameKey,
    pub media_path: String,
    pub max_w: u32,
    pub max_h: u32,
    reply: oneshot::Sender<FrameAnswer>,
}

#[derive(Debug, Clone)]
pub enum FrameAnswer {
    Ready(Arc<Bgra>),
    Failed(String),
    /// Dropped from the queue (too many newer requests) or the pool is gone; ask again if needed.
    Dropped,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<FrameJob>,
}

/// The decoder threads' shared queue. Cheap to clone.
#[derive(Clone)]
pub struct FramePool {
    shared: Arc<(Mutex<Queue>, Condvar)>,
    /// The picture reader, once the history thread has opened the data folder (for exports).
    media: Arc<Mutex<Option<MediaReader>>>,
}

impl std::fmt::Debug for FramePool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FramePool")
    }
}

fn lock(mutex: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    // A decoder that panicked mid-push cannot leave the queue half-updated in a way that matters
    // (VecDeque operations are not interrupted), so keep going with the data as it is.
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl FramePool {
    fn new() -> Self {
        Self {
            shared: Arc::new((Mutex::new(Queue::default()), Condvar::new())),
            media: Arc::new(Mutex::new(None)),
        }
    }

    /// The reader the decoders use, once history is open.
    pub fn media(&self) -> Option<MediaReader> {
        self.media
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set_media(&self, media: MediaReader) {
        *self
            .media
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(media);
    }

    fn spawn_decoders(&self) {
        for n in 0..DECODERS {
            let pool = self.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("rsrewind-ui-decode-{n}"))
                .spawn(move || pool.decode_forever());
            if let Err(error) = spawned {
                tracing::warn!(%error, "could not start a frame decoder");
            }
        }
    }

    /// Queues a picture; the future resolves when it is decoded, fails, or is dropped.
    pub fn request(
        &self,
        key: FrameKey,
        media_path: String,
        max_w: u32,
        max_h: u32,
    ) -> impl Future<Output = FrameAnswer> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        {
            let (queue, ready) = &*self.shared;
            let mut queue = lock(queue);
            queue.jobs.push_back(FrameJob {
                key,
                media_path,
                max_w,
                max_h,
                reply,
            });
            while queue.jobs.len() > MAX_QUEUED_FRAMES {
                if let Some(old) = queue.jobs.pop_front() {
                    let _ = old.reply.send(FrameAnswer::Dropped);
                }
            }
            ready.notify_one();
        }
        async move { answer.await.unwrap_or(FrameAnswer::Dropped) }
    }

    fn next(&self) -> FrameJob {
        let (queue, ready) = &*self.shared;
        let mut queue = lock(queue);
        loop {
            // Newest first: what the user is looking at now.
            if let Some(job) = queue.jobs.pop_back() {
                return job;
            }
            queue = ready
                .wait(queue)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn decode_forever(&self) {
        loop {
            let job = self.next();
            if job.reply.is_canceled() {
                continue;
            }
            let Some(media) = self.media() else {
                let _ = job.reply.send(FrameAnswer::Dropped);
                continue;
            };
            let answer = match media.frame(job.key.0, &job.media_path) {
                Ok(frame) => match thumb::downscale(
                    &frame.pixels,
                    frame.width,
                    frame.height,
                    frame.stride,
                    job.max_w,
                    job.max_h,
                ) {
                    Some(small) => FrameAnswer::Ready(Arc::new(small)),
                    None => FrameAnswer::Failed("the stored picture is malformed".into()),
                },
                Err(error) => FrameAnswer::Failed(error.to_string()),
            };
            let _ = job.reply.send(answer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(ask: Ask) -> (Job, oneshot::Receiver<Answer>) {
        let (reply, rx) = oneshot::channel();
        (Job { ask, reply }, rx)
    }

    fn search(text: &str) -> Ask {
        Ask::Search {
            query: SearchQuery {
                text: text.into(),
                ..SearchQuery::default()
            },
            filter: SourceFilter::All,
        }
    }

    #[test]
    fn only_the_newest_question_of_each_kind_is_answered() {
        let (a, mut ra) = job(search("k"));
        let (b, _rb) = job(Ask::Sources);
        let (c, mut rc) = job(search("ko"));
        let (d, _rd) = job(Ask::Sources);
        let (e, _re) = job(search("kon"));
        let kept = coalesce(vec![a, b, c, d, e]);
        let kinds: Vec<u8> = kept.iter().map(|j| j.ask.kind()).collect();
        assert_eq!(
            kinds,
            [0, 0, 2],
            "sources are never dropped; one search survives"
        );
        assert!(matches!(&kept[2].ask, Ask::Search { query, .. } if query.text == "kon"));
        assert!(matches!(ra.try_recv(), Ok(Some(Answer::Superseded))));
        assert!(matches!(rc.try_recv(), Ok(Some(Answer::Superseded))));
    }

    #[test]
    fn unacknowledged_refresh_is_replayed_even_if_sqlite_is_unchanged() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let history = History::open(&DataDir::new(dir.path()));
        let mut cache = RefreshCache::default();
        let key = (SourceFilter::All, Some(Timestamp(100)), 20, None);
        assert!(matches!(
            cache.query(&history, key, true, false),
            Ok(Answer::Refresh { .. })
        ));
        assert!(matches!(
            cache.query(&history, key, false, false),
            Ok(Answer::Refresh { .. })
        ));
        assert!(matches!(
            cache.query(&history, key, false, true),
            Ok(Answer::Unchanged)
        ));
        Ok(())
    }

    #[test]
    fn a_queued_poll_keeps_the_requested_recount() {
        let refresh = |force| Ask::Refresh {
            filter: SourceFilter::All,
            at: None,
            limit: 20,
            allow_unchanged: true,
            detail: None,
            force,
        };
        let (forced, mut reply) = job(refresh(true));
        let (poll, _answer) = job(refresh(false));
        let kept = coalesce(vec![forced, poll]);
        assert_eq!(kept.len(), 1);
        assert!(matches!(kept[0].ask, Ask::Refresh { force: true, .. }));
        assert!(matches!(reply.try_recv(), Ok(Some(Answer::Superseded))));
    }

    #[test]
    fn the_frame_queue_is_bounded_and_newest_first() {
        let pool = FramePool::new();
        let mut answers = Vec::new();
        for i in 0..(MAX_QUEUED_FRAMES + 5) {
            answers.push(pool.request((None, VisualStateId(i as i64)), String::new(), 1, 1));
        }
        let (queue, _) = &*pool.shared;
        assert_eq!(lock(queue).jobs.len(), MAX_QUEUED_FRAMES);
        let newest = pool.next();
        assert_eq!(newest.key.1, VisualStateId((MAX_QUEUED_FRAMES + 4) as i64));
        drop(answers);
    }

    /// Pages of `n` moments one second apart from 1 s, oldest first after the cursor, `page` at a
    /// time (what `History::later` returns), and how many pages were asked for.
    type Counter = std::rc::Rc<std::cell::Cell<usize>>;

    fn pages(
        n: i64,
        page: usize,
    ) -> (
        impl FnMut(TimelineCursor) -> Result<Vec<TimelineEntry>, ()>,
        Counter,
    ) {
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = asked.clone();
        let all: Vec<TimelineEntry> = (1..=n)
            .map(|i| TimelineEntry {
                event_id: rsrewind_core::EventId(i),
                visual_state_id: VisualStateId(i),
                started_at: Timestamp(i * 1_000),
                ended_at: Timestamp(i * 1_000 + 500),
                application: None,
                window_title: None,
                monitor: None,
                media_path: String::new(),
                ocr_status: "done".into(),
                source: None,
            })
            .collect();
        let fetch = move |after: TimelineCursor| {
            count.set(count.get() + 1);
            Ok(all
                .iter()
                .filter(|e| e.cursor() > after)
                .take(page)
                .cloned()
                .collect())
        };
        (fetch, asked)
    }

    #[test]
    fn a_range_is_paged_to_its_end_inclusive() -> Result<(), ()> {
        let (fetch, asked) = pages(50, 7);
        let (got, truncated) =
            between_pages(fetch, Timestamp(3_000), Timestamp(40_000), 7, MAX_RANGE)?;
        let starts: Vec<i64> = got.iter().map(|e| e.started_at.0 / 1_000).collect();
        assert_eq!(starts, (3..=40).collect::<Vec<_>>(), "both ends included");
        assert!(!truncated);
        assert!(asked.get() >= 6, "{} pages", asked.get());
        // A range that ends exactly with the last page and history.
        let (fetch, _) = pages(14, 7);
        let (got, truncated) = between_pages(fetch, Timestamp(0), Timestamp(99_000), 7, MAX_RANGE)?;
        assert_eq!((got.len(), truncated), (14, false));
        Ok(())
    }

    #[test]
    fn a_range_over_the_cap_stops_there_and_says_so() -> Result<(), ()> {
        let (fetch, _) = pages(2_500, 200);
        let (got, truncated) =
            between_pages(fetch, Timestamp(0), Timestamp(10_000_000), 200, MAX_RANGE)?;
        assert_eq!(got.len(), MAX_RANGE);
        assert!(truncated);
        assert_eq!(
            got.last().map(|e| e.started_at.0),
            Some(2_000_000),
            "the oldest 2,000"
        );
        // Exactly the cap is not truncated.
        let (fetch, _) = pages(2_000, 200);
        let (got, truncated) =
            between_pages(fetch, Timestamp(0), Timestamp(10_000_000), 200, MAX_RANGE)?;
        assert_eq!((got.len(), truncated), (MAX_RANGE, false));
        Ok(())
    }
}
