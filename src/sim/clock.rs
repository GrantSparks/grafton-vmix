//! The simulator's clock: the queue of pending effects, and the task that
//! runs it in real time.

use std::{sync::Arc, time::Duration};

use super::{
    operator::Schedule,
    records::EffectOrigin,
    server::Inner,
    switcher::{Action, State},
    timing::{REMOVE_INPUT_DELAY, REMOVE_INPUT_SPACING},
};

/// How the simulator's clock advances.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum ClockMode {
    /// Time follows the wall clock from
    /// [`SimServer::epoch`](super::SimServer::epoch), and queued effects
    /// apply as it passes. The default.
    #[default]
    RealTime,
    /// Time starts at zero and moves only through
    /// [`SimServer::advance`](super::SimServer::advance).
    Manual,
}

/// An effect waiting for the clock.
pub(super) struct PendingEffect {
    /// When it applies.
    at: Duration,
    /// What it does.
    pub(super) action: Action,
    /// What caused it.
    origin: EffectOrigin,
    /// Schedule of the operator action it belongs to, if any.
    schedule: Option<Schedule>,
}

/// An action and how long after now it applies.
pub(super) type Step = (Duration, Action);

impl State {
    /// Queue `action` to apply at `at`, after everything already queued for
    /// the same instant. The queue stays in due order.
    ///
    /// Queueing does not wake a real-time clock, which sleeps until the
    /// earliest deadline it last read: whatever queues work then notifies
    /// [`Signals::clock`](super::switcher::Signals::clock), on every way out,
    /// or the clock sleeps through the new deadline.
    fn queue(
        &mut self,
        at: Duration,
        action: Action,
        origin: EffectOrigin,
        schedule: Option<Schedule>,
    ) {
        let index = self.pending.partition_point(|effect| effect.at <= at);
        let effect = PendingEffect {
            at,
            action,
            origin,
            schedule,
        };
        self.pending.insert(index, effect);
    }

    /// Queue each step's action its delay after the current time, in order.
    /// Each queued effect records its own copy of `origin`.
    pub(super) fn queue_steps(
        &mut self,
        steps: Vec<Step>,
        origin: &EffectOrigin,
        schedule: Option<Schedule>,
    ) {
        for (delay, action) in steps {
            let at = self.time.saturating_add(delay);
            self.queue(at, action, origin.clone(), schedule);
        }
    }

    /// How long after its reply a `RemoveInput` asked for now takes effect:
    /// [`REMOVE_INPUT_DELAY`], and no sooner than [`REMOVE_INPUT_SPACING`]
    /// after the last removal, one still to come or one that has taken
    /// effect, since vMix performs removals one at a time.
    pub(super) fn removal_delay(&self) -> Duration {
        // A removal still to come is later than any that has taken effect.
        let queued = self
            .pending
            .iter()
            .filter(|effect| matches!(effect.action, Action::Remove { .. }))
            .map(|effect| effect.at)
            .max();
        queued
            .or(self.removed_at)
            .map_or(REMOVE_INPUT_DELAY, |previous| {
                previous
                    .saturating_add(REMOVE_INPUT_SPACING)
                    .saturating_sub(self.time)
                    .max(REMOVE_INPUT_DELAY)
            })
    }

    /// Apply everything due by the current time, in order of due time, then
    /// release the observations that are due. At one instant, queued effects
    /// apply before scheduled operator actions.
    pub(super) fn apply_due(&mut self) {
        loop {
            let now = self.time;
            let queued = self
                .pending
                .front()
                .map(|effect| effect.at)
                .filter(|at| *at <= now);
            let operator = self
                .scheduled
                .first()
                .map(|entry| entry.schedule.offset)
                .filter(|at| *at <= now);
            match (queued, operator) {
                (None, None) => break,
                (Some(queued), Some(operator)) if operator < queued => self.perform_scheduled(),
                (Some(_), _) => {
                    if let Some(effect) = self.pending.pop_front() {
                        self.apply(effect.action, effect.origin, effect.schedule);
                    }
                }
                (None, Some(_)) => self.perform_scheduled(),
            }
        }
        self.release_observations();
    }

    /// When the clock must next stop: the earliest queued effect, scheduled
    /// operator action or release of a held observation.
    fn next_due(&self) -> Option<Duration> {
        let queued = self.pending.front().map(|effect| effect.at);
        let scheduled = self.scheduled.first().map(|entry| entry.schedule.offset);
        queued
            .into_iter()
            .chain(scheduled)
            .chain(self.next_release())
            .min()
    }

    /// Advance the clock to `target`, stopping at every due time on the way
    /// so that each piece of work applies, and records, exactly when it is
    /// due.
    pub(super) fn step_to(&mut self, target: Duration) {
        while let Some(at) = self.next_due().filter(|at| *at <= target) {
            self.time = self.time.max(at);
            self.apply_due();
        }
        self.time = self.time.max(target);
        self.apply_due();
    }
}

/// Run a real-time clock until the server aborts it: sleep until the next
/// queued effect, scheduled action or release falls due, then apply it.
///
/// Anything that changes those deadlines wakes the task through
/// [`Signals::clock`](super::switcher::Signals::clock).
pub(super) async fn run_realtime(inner: Arc<Inner>) {
    loop {
        let woken = inner.signals.clock.notified();
        let next = inner.synchronized().await.next_due();
        match next.and_then(|at| inner.epoch.checked_add(at)) {
            Some(at) => {
                let deadline = tokio::time::Instant::from_std(at);
                tokio::select! {
                    () = tokio::time::sleep_until(deadline) => {}
                    () = woken => {}
                }
            }
            None => woken.await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{OperatorAction, xml::served};

    const XML: &str = "<vmix><inputs>\
        <input key=\"a\" number=\"1\" type=\"Colour\" title=\"A\" />\
        <input key=\"b\" number=\"2\" type=\"Colour\" title=\"B\" />\
        <input key=\"c\" number=\"3\" type=\"Colour\" title=\"C\" />\
        <input key=\"d\" number=\"4\" type=\"Colour\" title=\"D\" />\
        <input key=\"e\" number=\"5\" type=\"Colour\" title=\"E\" />\
        </inputs><overlays /><preview>2</preview><active>1</active></vmix>\r\n";

    fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    fn preview(input: u32) -> Action {
        Action::Preview { input }
    }

    #[test]
    fn the_queue_keeps_due_order_and_every_effect_is_a_stop() {
        let mut state = State::new(served(XML));
        for (at, input) in [(30, 1), (10, 2), (30, 3), (5, 4), (10, 5)] {
            state.queue(ms(at), preview(input), EffectOrigin::Console, None);
        }
        let order: Vec<_> = state
            .pending
            .iter()
            .map(|effect| match effect.action {
                Action::Preview { input } => (effect.at, input),
                _ => unreachable!("only previews are queued"),
            })
            .collect();
        assert_eq!(
            order,
            [
                (ms(5), 4),
                (ms(10), 2),
                (ms(10), 5),
                (ms(30), 1),
                (ms(30), 3)
            ]
        );
        assert_eq!(state.next_due(), Some(ms(5)));

        // One step across every due time applies each at its own.
        state.step_to(ms(100));
        let applied: Vec<_> = state
            .applied
            .iter()
            .map(|effect| (effect.elapsed, effect.preview))
            .collect();
        assert_eq!(
            applied,
            [
                (ms(5), Some(4)),
                (ms(10), Some(2)),
                (ms(10), Some(5)),
                (ms(30), Some(1)),
                (ms(30), Some(3))
            ]
        );
        assert_eq!(state.time, ms(100));
    }

    #[test]
    fn a_queued_effect_applies_before_an_operator_action_due_at_the_same_instant() {
        let mut state = State::new(served(XML));
        state.queue(ms(10), preview(1), EffectOrigin::Console, None);
        state.schedule(ms(10), OperatorAction::Preview { input: 2 });
        state.step_to(ms(10));
        let previews: Vec<_> = state.applied.iter().map(|effect| effect.preview).collect();
        assert_eq!(previews, [Some(1), Some(2)]);
        assert_eq!(
            state.applied[1].schedule.map(|schedule| schedule.offset),
            Some(ms(10))
        );
    }
}
