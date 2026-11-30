//! WHATWG HTML §8.1.7 Event Loop, Task Queues, Microtasks, Timers (§8.6), and
//! Animation Frames.
//!
//! Generic over payload `T` so `crates/runtime` or tests can schedule opaque
//! callback handles or typed engine actions without coupling this crate to JS.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::num::NonZeroU32;

/// Default hard cap on microtasks executed in a single checkpoint to prevent
/// runaway `queueMicrotask` loops from hanging the event loop.
pub const DEFAULT_MAX_MICROTASKS_PER_CHECKPOINT: usize = 10_000;

/// HTML §8.6 nesting level strictly above which timers with delay < 4 ms are
/// clamped to [`TIMER_MIN_CLAMPED_DELAY_MS`].
pub const TIMER_NESTING_CLAMP_THRESHOLD: u32 = 5;

/// HTML §8.6 minimum delay (in milliseconds) applied when nested timer depth
/// exceeds [`TIMER_NESTING_CLAMP_THRESHOLD`].
pub const TIMER_MIN_CLAMPED_DELAY_MS: u64 = 4;

/// Task queue classification (WHATWG HTML §8.1.7.1).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum TaskSource {
    DomManipulation = 0,
    UserInteraction = 1,
    Networking = 2,
    Timer = 3,
    Generic = 4,
}

impl TaskSource {
    const COUNT: usize = 5;

    #[inline]
    const fn index(self) -> usize {
        self as usize
    }

    #[inline]
    const fn from_index(idx: usize) -> Self {
        match idx {
            0 => TaskSource::DomManipulation,
            1 => TaskSource::UserInteraction,
            2 => TaskSource::Networking,
            3 => TaskSource::Timer,
            _ => TaskSource::Generic,
        }
    }
}

/// Unique identifier for a macrotask posted via [`EventLoop::post_task`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct TaskId(pub u64);

impl TaskId {
    #[inline]
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    #[inline]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Non-zero positive 32-bit timer handle matching JS `setTimeout` /
/// `setInterval` return IDs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct TimerId(NonZeroU32);

impl TimerId {
    /// Creates a `TimerId` from a raw `u32`, returning `None` if `raw == 0`.
    #[inline]
    pub const fn new(raw: u32) -> Option<Self> {
        match NonZeroU32::new(raw) {
            Some(nz) => Some(Self(nz)),
            None => None,
        }
    }

    #[inline]
    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

/// Non-zero positive 32-bit animation-frame callback handle matching
/// `requestAnimationFrame` return IDs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct RafId(NonZeroU32);

impl RafId {
    /// Creates a `RafId` from a raw `u32`, returning `None` if `raw == 0`.
    #[inline]
    pub const fn new(raw: u32) -> Option<Self> {
        match NonZeroU32::new(raw) {
            Some(nz) => Some(Self(nz)),
            None => None,
        }
    }

    #[inline]
    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

/// Outcome of a microtask checkpoint ([`EventLoop::drain_microtasks`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct MicrotaskDrainReport {
    /// Number of microtasks invoked during this checkpoint.
    pub executed: usize,
    /// `true` if `max_steps` was reached while more microtasks remained queued.
    pub hit_cap: bool,
    /// Number of microtasks still queued when draining stopped.
    pub remaining: usize,
}

/// Outcome of a single event-loop turn ([`EventLoop::step_turn`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TurnReport {
    /// `true` if a macrotask (queued task or due timer) ran during this turn.
    pub ran_task: bool,
    /// The [`TaskSource`] of the macrotask that ran, if any.
    pub task_source: Option<TaskSource>,
    /// Microtask checkpoint summary executed after the task (or standalone if
    /// no macrotask was runnable).
    pub microtasks: MicrotaskDrainReport,
}

/// Outcome of running animation frame callbacks
/// ([`EventLoop::run_animation_frames`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct RafReport {
    /// Number of animation frame callbacks invoked for this frame.
    pub executed: usize,
    /// Total microtasks executed across per-callback microtask checkpoints.
    pub microtasks_executed: usize,
    /// `true` if any per-callback microtask checkpoint hit the safety cap.
    pub microtask_cap_hit: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct HeapTimer {
    due_ms: u64,
    seq: u64,
    id: TimerId,
}

impl Ord for HeapTimer {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap order: earliest due_ms first, then earliest sequence number.
        other
            .due_ms
            .cmp(&self.due_ms)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for HeapTimer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

enum TimerKind<T> {
    Timeout(T),
    Interval {
        payload: T,
        interval_ms: u64,
        clone_fn: fn(&T) -> T,
    },
}

struct ActiveTimer<T> {
    due_ms: u64,
    seq: u64,
    generation: u64,
    nesting_level: u32,
    kind: TimerKind<T>,
}

struct IntervalReschedule {
    id: TimerId,
    generation: u64,
    interval_ms: u64,
    nesting_level: u32,
}

enum NextWork<T> {
    Task {
        source: TaskSource,
        payload: T,
    },
    Timer {
        payload: T,
        nesting_level: u32,
        interval_reschedule: Option<IntervalReschedule>,
    },
}

struct EventLoopInner<T> {
    queues: [VecDeque<T>; TaskSource::COUNT],
    round_robin_cursor: usize,
    microtasks: VecDeque<T>,
    performing_microtask_checkpoint: bool,
    max_microtasks_per_checkpoint: usize,

    active_timers: HashMap<TimerId, ActiveTimer<T>>,
    timer_heap: BinaryHeap<HeapTimer>,
    next_task_id: u64,
    next_timer_id: u32,
    next_timer_seq: u64,
    next_timer_generation: u64,
    current_timer_nesting_level: u32,

    raf_queue: Vec<(RafId, T)>,
    raf_active: HashSet<RafId>,
    next_raf_id: u32,
}

impl<T> Default for EventLoopInner<T> {
    fn default() -> Self {
        Self {
            queues: std::array::from_fn(|_| VecDeque::new()),
            round_robin_cursor: 0,
            microtasks: VecDeque::new(),
            performing_microtask_checkpoint: false,
            max_microtasks_per_checkpoint: DEFAULT_MAX_MICROTASKS_PER_CHECKPOINT,
            active_timers: HashMap::new(),
            timer_heap: BinaryHeap::new(),
            next_task_id: 1,
            next_timer_id: 1,
            next_timer_seq: 1,
            next_timer_generation: 1,
            current_timer_nesting_level: 0,
            raf_queue: Vec::new(),
            raf_active: HashSet::new(),
            next_raf_id: 1,
        }
    }
}

impl<T> EventLoopInner<T> {
    fn alloc_task_id(&mut self) -> TaskId {
        let id = self.next_task_id;
        self.next_task_id = self.next_task_id.wrapping_add(1).max(1);
        TaskId(id)
    }

    fn alloc_timer_id(&mut self) -> TimerId {
        // Scan starting at `next_timer_id` (wrapping u32::MAX -> 1) so IDs are
        // always non-zero and never collide with an active timer.
        let max_probes = self.active_timers.len().saturating_add(2);
        for _ in 0..max_probes {
            let raw = self.next_timer_id;
            self.next_timer_id = if raw == u32::MAX { 1 } else { raw + 1 };
            if let Some(id) = TimerId::new(raw)
                && !self.active_timers.contains_key(&id)
            {
                return id;
            }
        }
        TimerId(NonZeroU32::MIN)
    }

    fn alloc_raf_id(&mut self) -> RafId {
        let max_probes = self.raf_active.len().saturating_add(2);
        for _ in 0..max_probes {
            let raw = self.next_raf_id;
            self.next_raf_id = if raw == u32::MAX { 1 } else { raw + 1 };
            if let Some(id) = RafId::new(raw)
                && !self.raf_active.contains(&id)
            {
                return id;
            }
        }
        RafId(NonZeroU32::MIN)
    }

    fn alloc_timer_seq(&mut self) -> u64 {
        let seq = self.next_timer_seq;
        self.next_timer_seq = self.next_timer_seq.wrapping_add(1);
        seq
    }

    fn alloc_timer_generation(&mut self) -> u64 {
        let gen_id = self.next_timer_generation;
        self.next_timer_generation = self.next_timer_generation.wrapping_add(1);
        gen_id
    }

    fn discard_stale_heap_top(&mut self) {
        while let Some(&top) = self.timer_heap.peek() {
            let is_live = self
                .active_timers
                .get(&top.id)
                .is_some_and(|active| active.seq == top.seq);
            if is_live {
                break;
            }
            self.timer_heap.pop();
        }
    }

    fn maybe_compact_timer_heap(&mut self) {
        let live = self.active_timers.len();
        if self.timer_heap.len() > live.saturating_mul(4).max(64) {
            let active = &self.active_timers;
            self.timer_heap.retain(|entry| {
                active
                    .get(&entry.id)
                    .is_some_and(|timer| timer.seq == entry.seq)
            });
        }
    }

    fn pop_due_timer(&mut self, now_ms: u64) -> Option<NextWork<T>> {
        self.discard_stale_heap_top();
        let top = *self.timer_heap.peek()?;
        if top.due_ms > now_ms {
            return None;
        }
        self.timer_heap.pop();

        // Determine whether this is a one-shot timeout or repeating interval.
        let is_timeout = matches!(
            self.active_timers.get(&top.id).map(|t| &t.kind),
            Some(TimerKind::Timeout(_))
        );
        if is_timeout {
            let timer = self.active_timers.remove(&top.id)?;
            let TimerKind::Timeout(payload) = timer.kind else {
                return None;
            };
            Some(NextWork::Timer {
                payload,
                nesting_level: timer.nesting_level,
                interval_reschedule: None,
            })
        } else {
            let timer = self.active_timers.get(&top.id)?;
            let TimerKind::Interval {
                payload,
                interval_ms,
                clone_fn,
            } = &timer.kind
            else {
                return None;
            };
            let cloned = clone_fn(payload);
            Some(NextWork::Timer {
                payload: cloned,
                nesting_level: timer.nesting_level,
                interval_reschedule: Some(IntervalReschedule {
                    id: top.id,
                    generation: timer.generation,
                    interval_ms: *interval_ms,
                    nesting_level: timer.nesting_level,
                }),
            })
        }
    }

    fn pop_next_work(&mut self, now_ms: u64) -> Option<NextWork<T>> {
        let start = self.round_robin_cursor;
        for offset in 0..TaskSource::COUNT {
            let idx = (start + offset) % TaskSource::COUNT;
            let source = TaskSource::from_index(idx);
            if let Some(payload) = self.queues[idx].pop_front() {
                self.round_robin_cursor = (idx + 1) % TaskSource::COUNT;
                return Some(NextWork::Task { source, payload });
            }
            if source == TaskSource::Timer
                && let Some(timer_work) = self.pop_due_timer(now_ms)
            {
                self.round_robin_cursor = (idx + 1) % TaskSource::COUNT;
                return Some(timer_work);
            }
        }
        None
    }
}

struct NestingGuard<'a, T> {
    inner: &'a RefCell<EventLoopInner<T>>,
    prev: u32,
}

impl<T> Drop for NestingGuard<'_, T> {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.current_timer_nesting_level = self.prev;
        }
    }
}

struct CheckpointGuard<'a, T> {
    inner: &'a RefCell<EventLoopInner<T>>,
}

impl<T> Drop for CheckpointGuard<'_, T> {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.performing_microtask_checkpoint = false;
        }
    }
}

/// Applies WHATWG HTML §8.6 5-level nested timer 4ms minimum clamping.
#[inline]
const fn clamp_timer_delay(delay_ms: u64, nesting_level: u32) -> u64 {
    if nesting_level > TIMER_NESTING_CLAMP_THRESHOLD && delay_ms < TIMER_MIN_CLAMPED_DELAY_MS {
        TIMER_MIN_CLAMPED_DELAY_MS
    } else {
        delay_ms
    }
}

/// WHATWG HTML event loop managing fair round-robin task queues, microtask
/// checkpoints, nested-clamped timers, and snapshot-based animation frames.
///
/// Internal borrowing is always released before invoking user callbacks, so
/// task, timer, microtask, and animation-frame callbacks may freely schedule or
/// cancel work on the same `EventLoop`.
pub struct EventLoop<T> {
    inner: RefCell<EventLoopInner<T>>,
}

impl<T> Default for EventLoop<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> EventLoop<T> {
    /// Creates an empty event loop with default limits.
    pub fn new() -> Self {
        Self {
            inner: RefCell::new(EventLoopInner::default()),
        }
    }

    /// Returns the maximum microtasks drained per automatic checkpoint.
    pub fn max_microtasks_per_checkpoint(&self) -> usize {
        self.inner
            .try_borrow()
            .map_or(DEFAULT_MAX_MICROTASKS_PER_CHECKPOINT, |i| {
                i.max_microtasks_per_checkpoint
            })
    }

    /// Configures the maximum microtasks drained per automatic checkpoint
    /// during [`step_turn`](Self::step_turn) and
    /// [`run_animation_frames`](Self::run_animation_frames).
    pub fn set_max_microtasks_per_checkpoint(&self, max_steps: usize) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.max_microtasks_per_checkpoint = max_steps;
        }
    }

    /// Returns the currently executing timer's nesting level (`0` outside timer
    /// callbacks).
    pub fn current_timer_nesting_level(&self) -> u32 {
        self.inner
            .try_borrow()
            .map_or(0, |i| i.current_timer_nesting_level)
    }

    /// Enqueues a macrotask into the queue for `source` in FIFO order.
    pub fn post_task(&self, source: TaskSource, payload: T) -> TaskId {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return TaskId(0);
        };
        let id = inner.alloc_task_id();
        let queue = &mut inner.queues[source.index()];
        if queue.try_reserve(1).is_ok() {
            queue.push_back(payload);
        }
        id
    }

    /// Enqueues a microtask to run at the next microtask checkpoint.
    pub fn queue_microtask(&self, payload: T) {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return;
        };
        if inner.microtasks.try_reserve(1).is_ok() {
            inner.microtasks.push_back(payload);
        }
    }

    /// Schedules a one-shot timer (`setTimeout`) due at `now_ms + delay_ms`,
    /// applying HTML §8.6 4ms clamping when nested deeper than 5 levels.
    pub fn set_timeout(&self, now_ms: u64, delay_ms: u64, payload: T) -> TimerId {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return TimerId(NonZeroU32::MIN);
        };
        let nesting_level = inner.current_timer_nesting_level.saturating_add(1);
        let effective_delay = clamp_timer_delay(delay_ms, nesting_level);
        let due_ms = now_ms.saturating_add(effective_delay);
        let id = inner.alloc_timer_id();
        let seq = inner.alloc_timer_seq();
        let generation = inner.alloc_timer_generation();
        if inner.active_timers.try_reserve(1).is_ok() && inner.timer_heap.try_reserve(1).is_ok() {
            inner.active_timers.insert(
                id,
                ActiveTimer {
                    due_ms,
                    seq,
                    generation,
                    nesting_level,
                    kind: TimerKind::Timeout(payload),
                },
            );
            inner.timer_heap.push(HeapTimer { due_ms, seq, id });
        }
        id
    }

    /// Schedules a repeating timer (`setInterval`) firing every `interval_ms`,
    /// applying HTML §8.6 4ms clamping once nesting exceeds 5 levels.
    pub fn set_interval(&self, now_ms: u64, interval_ms: u64, payload: T) -> TimerId
    where
        T: Clone,
    {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return TimerId(NonZeroU32::MIN);
        };
        let nesting_level = inner.current_timer_nesting_level.saturating_add(1);
        let effective_delay = clamp_timer_delay(interval_ms, nesting_level);
        let due_ms = now_ms.saturating_add(effective_delay);
        let id = inner.alloc_timer_id();
        let seq = inner.alloc_timer_seq();
        let generation = inner.alloc_timer_generation();
        if inner.active_timers.try_reserve(1).is_ok() && inner.timer_heap.try_reserve(1).is_ok() {
            inner.active_timers.insert(
                id,
                ActiveTimer {
                    due_ms,
                    seq,
                    generation,
                    nesting_level,
                    kind: TimerKind::Interval {
                        payload,
                        interval_ms,
                        clone_fn: T::clone,
                    },
                },
            );
            inner.timer_heap.push(HeapTimer { due_ms, seq, id });
        }
        id
    }

    /// Cancels an active timeout or interval (`clearTimeout` / `clearInterval`).
    ///
    /// Safe no-op if `id` is unknown or already fired; safely cancels an
    /// active interval even when called from inside its own callback.
    pub fn clear_timer(&self, id: TimerId) -> bool {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return false;
        };
        let removed = inner.active_timers.remove(&id).is_some();
        if removed {
            inner.maybe_compact_timer_heap();
        }
        removed
    }

    /// Queues an animation frame callback (`requestAnimationFrame`).
    pub fn request_animation_frame(&self, payload: T) -> RafId {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return RafId(NonZeroU32::MIN);
        };
        let id = inner.alloc_raf_id();
        if inner.raf_active.try_reserve(1).is_ok() && inner.raf_queue.try_reserve(1).is_ok() {
            inner.raf_active.insert(id);
            inner.raf_queue.push((id, payload));
        }
        id
    }

    /// Cancels a pending animation frame callback (`cancelAnimationFrame`).
    ///
    /// Also suppresses an already-snapshotted callback in the current frame if
    /// it has not yet run.
    pub fn cancel_animation_frame(&self, id: RafId) -> bool {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return false;
        };
        let removed = inner.raf_active.remove(&id);
        if removed && let Some(pos) = inner.raf_queue.iter().position(|(rid, _)| *rid == id) {
            inner.raf_queue.remove(pos);
        }
        removed
    }

    /// Returns the earliest `due_ms` timestamp among all currently active
    /// timers, or `None` if no timers are pending.
    pub fn next_due_ms(&self) -> Option<u64> {
        let mut inner = self.inner.try_borrow_mut().ok()?;
        inner.discard_stale_heap_top();
        inner.timer_heap.peek().map(|entry| entry.due_ms)
    }

    /// Executes at most one runnable macrotask (queued task or due timer at
    /// `now_ms`) followed by a microtask checkpoint.
    ///
    /// If no macrotask is runnable at `now_ms` but microtasks are queued,
    /// drains the pending microtasks.
    ///
    /// See [`step_turn_with`](Self::step_turn_with) if both closures need
    /// mutable access to a shared context without interior mutability.
    pub fn step_turn(
        &self,
        now_ms: u64,
        mut run_task: impl FnMut(T),
        mut run_microtask: impl FnMut(T),
    ) -> TurnReport {
        self.step_turn_with(
            now_ms,
            &mut (),
            |(), task| run_task(task),
            |(), micro| run_microtask(micro),
        )
    }

    /// Context-passing variant of [`step_turn`](Self::step_turn) allowing both
    /// `run_task` and `run_microtask` to borrow `&mut C` without `RefCell`.
    pub fn step_turn_with<C>(
        &self,
        now_ms: u64,
        ctx: &mut C,
        mut run_task: impl FnMut(&mut C, T),
        mut run_microtask: impl FnMut(&mut C, T),
    ) -> TurnReport {
        let (work, max_microtasks) = {
            let Ok(mut inner) = self.inner.try_borrow_mut() else {
                return TurnReport::default();
            };
            let cap = inner.max_microtasks_per_checkpoint;
            (inner.pop_next_work(now_ms), cap)
        };

        let task_source = match work {
            Some(NextWork::Task { source, payload }) => {
                run_task(ctx, payload);
                Some(source)
            }
            Some(NextWork::Timer {
                payload,
                nesting_level,
                interval_reschedule,
            }) => {
                let prev = {
                    let Ok(mut inner) = self.inner.try_borrow_mut() else {
                        return TurnReport::default();
                    };
                    let prev = inner.current_timer_nesting_level;
                    inner.current_timer_nesting_level = nesting_level;
                    prev
                };
                {
                    let _nesting_guard = NestingGuard {
                        inner: &self.inner,
                        prev,
                    };
                    run_task(ctx, payload);
                }
                if let Some(resched) = interval_reschedule {
                    self.reschedule_interval(now_ms, resched);
                }
                Some(TaskSource::Timer)
            }
            None => None,
        };

        let microtasks =
            self.drain_microtasks(max_microtasks, |micro| run_microtask(ctx, micro));

        TurnReport {
            ran_task: task_source.is_some(),
            task_source,
            microtasks,
        }
    }

    fn reschedule_interval(&self, now_ms: u64, resched: IntervalReschedule) {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return;
        };
        let is_still_active = inner
            .active_timers
            .get(&resched.id)
            .is_some_and(|t| t.generation == resched.generation);
        if !is_still_active {
            return;
        }
        let next_nesting = resched.nesting_level.saturating_add(1);
        let delay = clamp_timer_delay(resched.interval_ms, next_nesting);
        let next_due = now_ms.saturating_add(delay);
        let seq = inner.alloc_timer_seq();
        if inner.timer_heap.try_reserve(1).is_err() {
            return;
        }
        if let Some(timer) = inner.active_timers.get_mut(&resched.id) {
            timer.due_ms = next_due;
            timer.seq = seq;
            timer.nesting_level = next_nesting;
            inner.timer_heap.push(HeapTimer {
                due_ms: next_due,
                seq,
                id: resched.id,
            });
        }
    }

    /// Drains queued microtasks — including microtasks queued while draining —
    /// up to `max_steps` invocations.
    ///
    /// Re-entrant calls while a checkpoint is already active return
    /// immediately per WHATWG HTML §8.1.7.3.
    pub fn drain_microtasks(
        &self,
        max_steps: usize,
        mut run_microtask: impl FnMut(T),
    ) -> MicrotaskDrainReport {
        {
            let Ok(mut inner) = self.inner.try_borrow_mut() else {
                return MicrotaskDrainReport::default();
            };
            if inner.performing_microtask_checkpoint {
                return MicrotaskDrainReport {
                    executed: 0,
                    hit_cap: false,
                    remaining: inner.microtasks.len(),
                };
            }
            if inner.microtasks.is_empty() {
                return MicrotaskDrainReport::default();
            }
            inner.performing_microtask_checkpoint = true;
        }

        let _guard = CheckpointGuard { inner: &self.inner };
        let mut executed = 0usize;

        while executed < max_steps {
            let next = {
                let Ok(mut inner) = self.inner.try_borrow_mut() else {
                    break;
                };
                inner.microtasks.pop_front()
            };
            let Some(payload) = next else {
                break;
            };
            run_microtask(payload);
            executed += 1;
        }

        let remaining = self.inner.try_borrow().map_or(0, |i| i.microtasks.len());
        MicrotaskDrainReport {
            executed,
            hit_cap: remaining > 0,
            remaining,
        }
    }

    /// Runs the currently queued animation frame callbacks for `now_ms`.
    ///
    /// Snapshots the pending rAF queue up front so callbacks registered via
    /// [`request_animation_frame`](Self::request_animation_frame) during a rAF
    /// callback are deferred to the next frame, while cancellations via
    /// [`cancel_animation_frame`](Self::cancel_animation_frame) suppress
    /// not-yet-invoked callbacks in the current frame. Drains microtasks after
    /// each invoked callback.
    ///
    /// See [`run_animation_frames_with`](Self::run_animation_frames_with) if
    /// both closures need mutable access to a shared context without interior
    /// mutability.
    pub fn run_animation_frames(
        &self,
        now_ms: u64,
        mut run_raf: impl FnMut(u64, T),
        mut run_microtask: impl FnMut(T),
    ) -> RafReport {
        self.run_animation_frames_with(
            now_ms,
            &mut (),
            |(), ts, payload| run_raf(ts, payload),
            |(), micro| run_microtask(micro),
        )
    }

    /// Context-passing variant of
    /// [`run_animation_frames`](Self::run_animation_frames) allowing both
    /// `run_raf` and `run_microtask` to borrow `&mut C` without `RefCell`.
    pub fn run_animation_frames_with<C>(
        &self,
        now_ms: u64,
        ctx: &mut C,
        mut run_raf: impl FnMut(&mut C, u64, T),
        mut run_microtask: impl FnMut(&mut C, T),
    ) -> RafReport {
        let (snapshot, max_microtasks) = {
            let Ok(mut inner) = self.inner.try_borrow_mut() else {
                return RafReport::default();
            };
            let snap = std::mem::take(&mut inner.raf_queue);
            let cap = inner.max_microtasks_per_checkpoint;
            (snap, cap)
        };

        let mut report = RafReport::default();
        for (id, payload) in snapshot {
            let still_active = {
                let Ok(mut inner) = self.inner.try_borrow_mut() else {
                    break;
                };
                inner.raf_active.remove(&id)
            };
            if !still_active {
                continue;
            }
            run_raf(ctx, now_ms, payload);
            report.executed += 1;
            let micro =
                self.drain_microtasks(max_microtasks, |micro| run_microtask(ctx, micro));
            report.microtasks_executed = report.microtasks_executed.saturating_add(micro.executed);
            report.microtask_cap_hit |= micro.hit_cap;
        }
        report
    }

    /// Number of explicitly queued macrotasks across all [`TaskSource`] queues
    /// (excluding pending timers).
    pub fn pending_task_count(&self) -> usize {
        self.inner
            .try_borrow()
            .map_or(0, |i| i.queues.iter().map(VecDeque::len).sum())
    }

    /// Number of queued microtasks.
    pub fn pending_microtask_count(&self) -> usize {
        self.inner.try_borrow().map_or(0, |i| i.microtasks.len())
    }

    /// Number of active timeouts and intervals.
    pub fn active_timer_count(&self) -> usize {
        self.inner.try_borrow().map_or(0, |i| i.active_timers.len())
    }

    /// Number of animation frame callbacks queued for the next frame.
    pub fn pending_raf_count(&self) -> usize {
        self.inner.try_borrow().map_or(0, |i| i.raf_queue.len())
    }

    /// Returns `true` if any task, microtask, active timer, or animation frame
    /// callback is pending.
    pub fn has_pending_work(&self) -> bool {
        let Ok(inner) = self.inner.try_borrow() else {
            return false;
        };
        inner.queues.iter().any(|q| !q.is_empty())
            || !inner.microtasks.is_empty()
            || !inner.active_timers.is_empty()
            || !inner.raf_queue.is_empty()
    }

    /// Returns `true` if work can execute immediately at `now_ms` without
    /// waiting for a future timer.
    pub fn has_immediate_work(&self, now_ms: u64) -> bool {
        let has_queued = self.inner.try_borrow().is_ok_and(|i| {
            i.queues.iter().any(|q| !q.is_empty()) || !i.microtasks.is_empty()
        });
        has_queued || self.next_due_ms().is_some_and(|due| due <= now_ms)
    }
}
