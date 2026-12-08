//! Rolling vertical-carousel state machine for bottom status bar toast notifications.
//!
//! Transitions:
//! - `Idle` -> `Entering` (slide up from bottom + fade in)
//! - `Entering` -> `Holding` (rest centered; hover pauses countdown)
//! - `Holding` -> `Rolling` (when queue non-empty: outgoing slides up & fades out
//!   simultaneously as incoming slides up from bottom & fades in)
//! - `Holding` -> `Exiting` (when queue empty: outgoing slides up & fades out)
//! - `Exiting` -> `Rolling` (if a new toast arrives mid-exit) or `Idle`

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::notifications::{MessageLevel, NotificationEntry, ToastLevelSetting};

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

/// Maximum number of queued toast items waiting to roll into view.
pub const MAX_TOAST_QUEUE: usize = 32;

/// Duration of the slide-up + fade-in entrance transition.
pub const ENTER_DURATION: Duration = Duration::from_millis(220);

/// Duration of the simultaneous outgoing-up + incoming-up rolling transition.
pub const ROLL_DURATION: Duration = Duration::from_millis(260);

/// Duration of the slide-up + fade-out exit transition.
pub const EXIT_DURATION: Duration = Duration::from_millis(220);

/// Hold duration for an active toast before rolling or exiting.
pub fn hold_duration(level: MessageLevel, has_queued: bool) -> Duration {
    if has_queued {
        Duration::from_millis(1_800)
    } else {
        match level {
            MessageLevel::Info => Duration::from_millis(2_800),
            MessageLevel::Warn => Duration::from_millis(3_800),
            MessageLevel::Error => Duration::from_millis(4_800),
        }
    }
}

/// Scheduling hint returned after advancing [`ToastTickerState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickSchedule {
    /// No animation or timer needed (either idle or paused by hover).
    Idle,
    /// Active slide/fade transition: request a VSync repaint on the next frame.
    AnimateNextFrame,
    /// Holding steady: wake up after `Duration` to start rolling or exiting.
    WaitTimer(Duration),
}

/// One visible toast row positioned within the clipped vertical viewport.
#[derive(Clone, Debug)]
pub struct ToastRenderSlot {
    pub entry: NotificationEntry,
    /// Vertical offset as a fraction of viewport height (`+1.0` = below bottom edge,
    /// `0.0` = centered, `-1.0` = above top edge).
    pub y_fraction: f32,
    pub opacity: f32,
}

/// Snapshot of what the toast container should render at a given instant.
#[derive(Clone, Debug)]
pub struct ToastRenderFrame {
    pub slots: Vec<ToastRenderSlot>,
    pub queued_count: usize,
}

impl ToastRenderFrame {
    #[inline]
    pub fn is_idle(&self) -> bool {
        self.slots.is_empty()
    }
}

#[derive(Clone, Debug)]
enum ToastPhase {
    Idle,
    Entering {
        item: NotificationEntry,
        started_at: Instant,
    },
    Holding {
        item: NotificationEntry,
        remaining: Duration,
        resumed_at: Option<Instant>,
    },
    Rolling {
        outgoing: NotificationEntry,
        incoming: NotificationEntry,
        started_at: Instant,
    },
    Exiting {
        outgoing: NotificationEntry,
        started_at: Instant,
    },
}

/// Pure, time-driven state machine for a single window's rolling toast slot.
pub struct ToastTickerState {
    phase: ToastPhase,
    queue: VecDeque<NotificationEntry>,
    hovered: bool,
}

impl Default for ToastTickerState {
    fn default() -> Self {
        Self::new()
    }
}

impl ToastTickerState {
    pub fn new() -> Self {
        Self {
            phase: ToastPhase::Idle,
            queue: VecDeque::new(),
            hovered: false,
        }
    }

    /// Enqueues a newly emitted notification if permitted by `setting`.
    ///
    /// Returns `true` when state changed and the view should schedule an update.
    pub fn enqueue(
        &mut self,
        entry: NotificationEntry,
        setting: ToastLevelSetting,
        now: Instant,
    ) -> bool {
        if !setting.allows(entry.level) {
            return false;
        }

        match &mut self.phase {
            ToastPhase::Idle => {
                self.phase = ToastPhase::Entering {
                    item: entry,
                    started_at: now,
                };
            }
            ToastPhase::Exiting { outgoing, .. } => {
                let outgoing = outgoing.clone();
                self.phase = ToastPhase::Rolling {
                    outgoing,
                    incoming: entry,
                    started_at: now,
                };
            }
            ToastPhase::Holding {
                item,
                remaining,
                resumed_at,
            } => {
                let was_empty = self.queue.is_empty();
                push_bounded(&mut self.queue, entry);
                if was_empty {
                    // Shorten remaining dwell time when another toast is waiting behind this one.
                    let queued_cap = hold_duration(item.level, true);
                    let current_remaining = match *resumed_at {
                        Some(start) => {
                            remaining.saturating_sub(now.saturating_duration_since(start))
                        }
                        None => *remaining,
                    };
                    *remaining = current_remaining.min(queued_cap);
                    if resumed_at.is_some() {
                        *resumed_at = Some(now);
                    }
                }
            }
            ToastPhase::Entering { .. } | ToastPhase::Rolling { .. } => {
                push_bounded(&mut self.queue, entry);
            }
        }
        true
    }

    /// Applies an updated [`ToastLevelSetting`] immediately.
    ///
    /// Returns `true` if active playback or queued items were modified.
    pub fn apply_setting(&mut self, setting: ToastLevelSetting) -> bool {
        let before_queue = self.queue.len();
        self.queue.retain(|entry| setting.allows(entry.level));
        let mut changed = self.queue.len() != before_queue;

        if setting == ToastLevelSetting::Disabled && !matches!(self.phase, ToastPhase::Idle) {
            self.phase = ToastPhase::Idle;
            self.hovered = false;
            changed = true;
        }
        changed
    }

    /// Updates pointer hover state; hovering pauses the dwell timer while in `Holding`.
    pub fn set_hovered(&mut self, hovered: bool, now: Instant) -> bool {
        if self.hovered == hovered {
            return false;
        }
        self.hovered = hovered;
        if let ToastPhase::Holding {
            remaining,
            resumed_at,
            ..
        } = &mut self.phase
        {
            if hovered {
                if let Some(start) = resumed_at.take() {
                    *remaining = remaining.saturating_sub(now.saturating_duration_since(start));
                }
            } else if resumed_at.is_none() {
                *resumed_at = Some(now);
            }
            return true;
        }
        false
    }

    /// Advances completed transitions as of `now` and returns the next scheduling action.
    pub fn tick(&mut self, now: Instant) -> TickSchedule {
        loop {
            match &self.phase {
                ToastPhase::Idle => return TickSchedule::Idle,
                ToastPhase::Entering { item, started_at } => {
                    if now.saturating_duration_since(*started_at) >= ENTER_DURATION {
                        let item = item.clone();
                        let remaining = hold_duration(item.level, !self.queue.is_empty());
                        let resumed_at = (!self.hovered).then_some(now);
                        self.phase = ToastPhase::Holding {
                            item,
                            remaining,
                            resumed_at,
                        };
                        continue;
                    }
                    return TickSchedule::AnimateNextFrame;
                }
                ToastPhase::Holding {
                    item,
                    remaining,
                    resumed_at,
                } => {
                    let Some(start) = *resumed_at else {
                        return TickSchedule::Idle;
                    };
                    let elapsed = now.saturating_duration_since(start);
                    if elapsed >= *remaining {
                        let outgoing = item.clone();
                        if let Some(incoming) = self.queue.pop_front() {
                            self.phase = ToastPhase::Rolling {
                                outgoing,
                                incoming,
                                started_at: now,
                            };
                        } else {
                            self.phase = ToastPhase::Exiting {
                                outgoing,
                                started_at: now,
                            };
                        }
                        continue;
                    }
                    return TickSchedule::WaitTimer(remaining.saturating_sub(elapsed));
                }
                ToastPhase::Rolling {
                    incoming,
                    started_at,
                    ..
                } => {
                    if now.saturating_duration_since(*started_at) >= ROLL_DURATION {
                        let item = incoming.clone();
                        let remaining = hold_duration(item.level, !self.queue.is_empty());
                        let resumed_at = (!self.hovered).then_some(now);
                        self.phase = ToastPhase::Holding {
                            item,
                            remaining,
                            resumed_at,
                        };
                        continue;
                    }
                    return TickSchedule::AnimateNextFrame;
                }
                ToastPhase::Exiting { started_at, .. } => {
                    if now.saturating_duration_since(*started_at) >= EXIT_DURATION {
                        if let Some(next) = self.queue.pop_front() {
                            self.phase = ToastPhase::Entering {
                                item: next,
                                started_at: now,
                            };
                            continue;
                        }
                        self.phase = ToastPhase::Idle;
                        self.hovered = false;
                        return TickSchedule::Idle;
                    }
                    return TickSchedule::AnimateNextFrame;
                }
            }
        }
    }

    /// Computes interpolated slot offsets and opacities at `now`.
    pub fn render_frame(&self, now: Instant) -> ToastRenderFrame {
        let queued_count = self.queue.len();
        match &self.phase {
            ToastPhase::Idle => ToastRenderFrame {
                slots: Vec::new(),
                queued_count: 0,
            },
            ToastPhase::Entering { item, started_at } => {
                let raw = progress(started_at, ENTER_DURATION, now);
                let eased = ease_out_cubic(raw);
                ToastRenderFrame {
                    slots: vec![ToastRenderSlot {
                        entry: item.clone(),
                        y_fraction: 1.0 - eased,
                        opacity: eased,
                    }],
                    queued_count,
                }
            }
            ToastPhase::Holding { item, .. } => ToastRenderFrame {
                slots: vec![ToastRenderSlot {
                    entry: item.clone(),
                    y_fraction: 0.0,
                    opacity: 1.0,
                }],
                queued_count,
            },
            ToastPhase::Rolling {
                outgoing,
                incoming,
                started_at,
            } => {
                let raw = progress(started_at, ROLL_DURATION, now);
                let eased = ease_out_cubic(raw);
                ToastRenderFrame {
                    slots: vec![
                        ToastRenderSlot {
                            entry: outgoing.clone(),
                            y_fraction: -eased,
                            opacity: 1.0 - eased,
                        },
                        ToastRenderSlot {
                            entry: incoming.clone(),
                            y_fraction: 1.0 - eased,
                            opacity: eased,
                        },
                    ],
                    queued_count,
                }
            }
            ToastPhase::Exiting {
                outgoing,
                started_at,
            } => {
                let raw = progress(started_at, EXIT_DURATION, now);
                let eased = ease_out_cubic(raw);
                ToastRenderFrame {
                    slots: vec![ToastRenderSlot {
                        entry: outgoing.clone(),
                        y_fraction: -eased,
                        opacity: 1.0 - eased,
                    }],
                    queued_count,
                }
            }
        }
    }
}

fn push_bounded(queue: &mut VecDeque<NotificationEntry>, entry: NotificationEntry) {
    if queue.len() >= MAX_TOAST_QUEUE {
        // Prefer evicting the oldest lower-severity entry so errors are not starved by info bursts.
        if let Some(evict_idx) = queue.iter().position(|queued| queued.level < entry.level) {
            queue.remove(evict_idx);
        } else {
            queue.pop_front();
        }
    }
    queue.push_back(entry);
}

fn progress(started_at: &Instant, duration: Duration, now: Instant) -> f32 {
    let total = duration.as_secs_f32();
    if total <= f32::EPSILON {
        return 1.0;
    }
    (now.saturating_duration_since(*started_at).as_secs_f32() / total).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::LocalHms;

    fn sample_entry(id: u64, level: MessageLevel, msg: &str) -> NotificationEntry {
        NotificationEntry {
            id,
            level,
            source: "test",
            message: msg.to_string().into(),
            timestamp_epoch_secs: 1000 + id,
            local_hms: LocalHms {
                hour: 12,
                minute: 0,
                second: (id % 60) as u8,
            },
            repeat_count: 1,
        }
    }

    #[test]
    fn test_single_toast_enter_hold_exit_lifecycle() {
        let mut ticker = ToastTickerState::new();
        let t0 = Instant::now();

        assert!(ticker.render_frame(t0).is_idle());
        assert!(ticker.enqueue(
            sample_entry(1, MessageLevel::Warn, "First warning"),
            ToastLevelSetting::Warn,
            t0
        ));

        // Mid-enter: moving from bottom (+1.0) toward center (0.0) and fading in.
        let t_enter = t0 + Duration::from_millis(110);
        assert_eq!(ticker.tick(t_enter), TickSchedule::AnimateNextFrame);
        let frame = ticker.render_frame(t_enter);
        assert_eq!(frame.slots.len(), 1);
        assert!(frame.slots[0].y_fraction > 0.0 && frame.slots[0].y_fraction < 1.0);
        assert!(frame.slots[0].opacity > 0.0 && frame.slots[0].opacity < 1.0);

        // After enter completes: holding at center with opacity 1.0.
        let t_hold = t0 + ENTER_DURATION;
        assert!(matches!(ticker.tick(t_hold), TickSchedule::WaitTimer(_)));
        let frame = ticker.render_frame(t_hold);
        assert_eq!(frame.slots[0].y_fraction, 0.0);
        assert_eq!(frame.slots[0].opacity, 1.0);

        // After hold completes: exiting upward (-1.0) and fading out.
        let t_exit_start = t_hold + hold_duration(MessageLevel::Warn, false);
        assert_eq!(ticker.tick(t_exit_start), TickSchedule::AnimateNextFrame);
        let t_exit_mid = t_exit_start + Duration::from_millis(110);
        let frame = ticker.render_frame(t_exit_mid);
        assert!(frame.slots[0].y_fraction < 0.0 && frame.slots[0].y_fraction > -1.0);
        assert!(frame.slots[0].opacity > 0.0 && frame.slots[0].opacity < 1.0);

        // After exit completes: back to idle.
        let t_done = t_exit_start + EXIT_DURATION;
        assert_eq!(ticker.tick(t_done), TickSchedule::Idle);
        assert!(ticker.render_frame(t_done).is_idle());
    }

    #[test]
    fn test_queued_toasts_roll_simultaneously_upward() {
        let mut ticker = ToastTickerState::new();
        let t0 = Instant::now();

        assert!(ticker.enqueue(
            sample_entry(1, MessageLevel::Warn, "First"),
            ToastLevelSetting::Info,
            t0
        ));
        assert!(ticker.enqueue(
            sample_entry(2, MessageLevel::Error, "Second"),
            ToastLevelSetting::Info,
            t0 + Duration::from_millis(50)
        ));

        let t_hold = t0 + ENTER_DURATION;
        assert!(matches!(ticker.tick(t_hold), TickSchedule::WaitTimer(_)));

        // When hold ends with a queued item, enter Rolling phase with both slots visible.
        let t_roll_start = t_hold + hold_duration(MessageLevel::Warn, true);
        assert_eq!(ticker.tick(t_roll_start), TickSchedule::AnimateNextFrame);
        let t_roll_mid = t_roll_start + Duration::from_millis(130);
        let frame = ticker.render_frame(t_roll_mid);
        assert_eq!(frame.slots.len(), 2);
        assert_eq!(frame.slots[0].entry.id, 1);
        assert_eq!(frame.slots[1].entry.id, 2);
        assert!(frame.slots[0].y_fraction < 0.0);
        assert!(frame.slots[1].y_fraction > 0.0);

        // After roll finishes, second item holds at center.
        let t_second_hold = t_roll_start + ROLL_DURATION;
        assert!(matches!(
            ticker.tick(t_second_hold),
            TickSchedule::WaitTimer(_)
        ));
        let frame = ticker.render_frame(t_second_hold);
        assert_eq!(frame.slots.len(), 1);
        assert_eq!(frame.slots[0].entry.id, 2);
        assert_eq!(frame.slots[0].y_fraction, 0.0);
    }

    #[test]
    fn test_hover_pauses_and_resumes_hold_timer() {
        let mut ticker = ToastTickerState::new();
        let t0 = Instant::now();

        ticker.enqueue(
            sample_entry(1, MessageLevel::Info, "Hover me"),
            ToastLevelSetting::Info,
            t0,
        );
        let t_hold = t0 + ENTER_DURATION;
        assert!(matches!(ticker.tick(t_hold), TickSchedule::WaitTimer(_)));

        // Hover after 1s of holding.
        let t_hover = t_hold + Duration::from_secs(1);
        assert!(ticker.set_hovered(true, t_hover));
        assert_eq!(
            ticker.tick(t_hover + Duration::from_secs(60)),
            TickSchedule::Idle
        );
        assert!(
            !ticker
                .render_frame(t_hover + Duration::from_secs(60))
                .is_idle()
        );

        // Unhover resumes remaining ~1.8s.
        let t_leave = t_hover + Duration::from_secs(60);
        assert!(ticker.set_hovered(false, t_leave));
        match ticker.tick(t_leave) {
            TickSchedule::WaitTimer(rem) => {
                assert_eq!(rem, Duration::from_millis(1_800));
            }
            other => panic!("expected WaitTimer, got {other:?}"),
        }
    }

    #[test]
    fn test_bounded_queue_prefers_higher_severity() {
        let mut ticker = ToastTickerState::new();
        let t0 = Instant::now();

        // Active item
        ticker.enqueue(
            sample_entry(1, MessageLevel::Info, "active"),
            ToastLevelSetting::Info,
            t0,
        );
        // Fill queue with MAX_TOAST_QUEUE Info entries
        for i in 2..=(MAX_TOAST_QUEUE as u64 + 1) {
            ticker.enqueue(
                sample_entry(i, MessageLevel::Info, "info"),
                ToastLevelSetting::Info,
                t0,
            );
        }
        assert_eq!(ticker.queue.len(), MAX_TOAST_QUEUE);

        // Enqueue an Error: queue stays bounded and keeps the Error.
        ticker.enqueue(
            sample_entry(999, MessageLevel::Error, "critical"),
            ToastLevelSetting::Info,
            t0,
        );
        assert_eq!(ticker.queue.len(), MAX_TOAST_QUEUE);
        assert!(ticker.queue.iter().any(|e| e.id == 999));
    }

    #[test]
    fn test_apply_setting_disabled_clears_immediately() {
        let mut ticker = ToastTickerState::new();
        let t0 = Instant::now();
        ticker.enqueue(
            sample_entry(1, MessageLevel::Error, "err"),
            ToastLevelSetting::Warn,
            t0,
        );
        assert!(ticker.apply_setting(ToastLevelSetting::Disabled));
        assert!(ticker.render_frame(t0).is_idle());
    }
}
