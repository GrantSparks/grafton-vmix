//! The person at the console: operator actions, performed at once or at a
//! scheduled time.

use std::{fmt, time::Duration};

use super::{
    records::EffectOrigin,
    switcher::{Action, AudioEvent, State, Target},
};

/// An action a person at the vMix console takes. It changes the switcher and
/// pushes events to subscribed clients without any TCP command, and its
/// effects carry [`EffectOrigin::Console`].
///
/// [`SimServer::operate`](super::SimServer::operate) performs one now and
/// [`SimServer::schedule`](super::SimServer::schedule) at a time on the
/// simulator's clock. An action that names an input or an overlay channel the
/// document does not list changes nothing, records no effect, pushes nothing,
/// and is listed by
/// [`SimServer::uncharacterised`](super::SimServer::uncharacterised), so no
/// bus or overlay ever names an unlisted input. So is an action whose element
/// or attribute the document lacks, and a preview, cut or transition onto a
/// bus that holds no input, which no captured document has.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(
    feature = "serde",
    serde(rename_all = "camelCase", rename_all_fields = "camelCase")
)]
#[non_exhaustive]
pub enum OperatorAction {
    /// Select this input on Preview. For the input already there, subscribers
    /// receive a TALLY push and nothing else, as for `FUNCTION PreviewInput`.
    Preview {
        /// The input number.
        input: u32,
    },
    /// Cut this input to Program. A cut supersedes any pending take or
    /// transition. Of the input already on Program it does nothing, as
    /// `FUNCTION CutDirect` does.
    Cut {
        /// The input number.
        input: u32,
    },
    /// Transition `input` to Program. It stages `input` on Preview, and when
    /// `duration` has passed on the simulator's clock swaps Program and
    /// Preview. No capture shows a transition to the input on Program, or
    /// one while Program or Preview holds no input: that changes nothing and
    /// is listed by
    /// [`SimServer::uncharacterised`](super::SimServer::uncharacterised).
    Transition {
        /// Input to take to Program.
        input: u32,
        /// How long the transition runs.
        #[cfg_attr(feature = "serde", serde(with = "super::millis"))]
        #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
        #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
        duration: Duration,
    },
    /// Add a Colour input. As vMix does, it takes the number of the first
    /// Blank input, which it replaces, or else the number after the highest;
    /// [`EffectKind::AddColour`](super::EffectKind::AddColour) records the
    /// number. No capture shows a Blank input replaced while an output
    /// shows it: that changes nothing and is listed by
    /// [`SimServer::uncharacterised`](super::SimServer::uncharacterised).
    AddColour,
    /// Remove this input. Later inputs are renumbered, and Blank
    /// placeholders keep at least two inputs listed. Subscribers receive
    /// `ACTS OK InputPlaying <input> 0` at once and a TALLY push 85 ms later
    /// on the simulator's clock, as after `FUNCTION RemoveInput` has taken
    /// its input away. A `FUNCTION RemoveInput` takes effect no sooner than
    /// 200 ms after it, as after a removal of its own.
    Remove {
        /// The input number.
        input: u32,
    },
    /// Put `input` on overlay `channel`, or clear the channel with `None`.
    /// Subscribers receive the overlay's ACTS event, then a TALLY push.
    Overlay {
        /// The overlay channel, from 1.
        channel: u32,
        /// The input to show; `None` clears the channel.
        input: Option<u32>,
    },
    /// Set `input`'s fader to `level`, 0 to 100. The document records the
    /// gain vMix derives from it, the fourth power of the level: a level of
    /// 50 is a gain of 6.25.
    Volume {
        /// The input.
        input: u32,
        /// The fader level, 0 to 100.
        level: f64,
    },
    /// Mute or unmute `input`.
    Mute {
        /// The input.
        input: u32,
        /// Whether its mute is to be on: `true` mutes it, `false` unmutes
        /// it.
        on: bool,
    },
}

/// The identity of a scheduled operator action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct ScheduleId(u64);

impl ScheduleId {
    /// The identity as a number.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ScheduleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// An operator action waiting for the simulator's clock, as
/// [`SimServer::scheduled`](super::SimServer::scheduled) lists it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct ScheduledOperatorAction {
    /// Its identity and the offset after
    /// [`SimServer::epoch`](super::SimServer::epoch) at which it is
    /// performed, which each effect it produces records.
    pub schedule: Schedule,
    /// What the operator does.
    pub action: OperatorAction,
}

/// The identity and offset of a scheduled operator action:
/// [`ScheduledOperatorAction::schedule`] while it waits, and
/// [`AppliedEffect::schedule`](super::AppliedEffect::schedule) on each
/// effect it produces.
///
/// The effect's [`elapsed`](super::AppliedEffect::elapsed) minus `offset` is
/// its lateness: zero for an action scheduled ahead of its offset, the
/// transition duration for a transition's completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Schedule {
    /// The identity [`SimServer::schedule`](super::SimServer::schedule)
    /// returned.
    pub id: ScheduleId,
    /// The scheduled offset since
    /// [`SimServer::epoch`](super::SimServer::epoch).
    #[cfg_attr(feature = "serde", serde(with = "super::millis"))]
    #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
    pub offset: Duration,
}

impl State {
    /// Perform `action` as a person at the console. Effects it queues for
    /// later, such as a transition's completion, wait for the clock.
    pub(super) fn operate(&mut self, action: OperatorAction, schedule: Option<Schedule>) {
        // No capture shows vMix put an input it does not list on a bus or an
        // overlay, or act on one.
        if let Some(request) = self.unlisted(&action) {
            self.uncharacterised(request);
            return;
        }
        match action {
            // No capture shows a fader moved while a `SetVolumeFade` runs on
            // it.
            OperatorAction::Volume { input, .. } if self.fading(input) => {
                self.uncharacterised("an operator's volume change during a SetVolumeFade");
                return;
            }
            // Only a removal the captures cover is modelled.
            OperatorAction::Remove { input } => {
                if let Some(gap) = self.removal_gap(input) {
                    self.uncharacterised(format!("an operator's removal of {gap}"));
                    return;
                }
            }
            // No capture shows an input added in place of a Blank input an
            // output shows.
            OperatorAction::AddColour => {
                if let Some(gap) = self.addition_gap() {
                    self.uncharacterised(format!("an operator's added input {gap}"));
                    return;
                }
            }
            // A take that leaves a bus where it is pushes what the
            // function path pushes for the same request: a TALLY push for
            // `PreviewInput` of the input on Preview, as `FUNCTION
            // PreviewInput` sends, and nothing for a cut of the input on
            // Program, as `CutDirect` does.
            OperatorAction::Preview { input } if self.document().preview() == Some(input) => {
                self.apply(Action::Tally, EffectOrigin::Console, schedule);
                return;
            }
            OperatorAction::Cut { input } if self.document().program() == Some(input) => return,
            // No capture shows a transition to the input on Program.
            OperatorAction::Transition { input, .. }
                if self.document().program() == Some(input) =>
            {
                self.uncharacterised("an operator's transition of the input on Program");
                return;
            }
            _ => {}
        }
        let action = match action {
            OperatorAction::Preview { input } => Action::Preview { input },
            OperatorAction::Cut { input } => Action::Cut {
                input,
                generation: self.next_cut_generation(),
            },
            OperatorAction::Transition { input, duration } => {
                // Every captured document has an input on Program and one
                // on Preview.
                let Some(swap) = self.swap() else {
                    self.uncharacterised("an operator's transition without Program and Preview");
                    return;
                };
                let steps = self.transition(input, swap, duration);
                self.queue_steps(steps, &EffectOrigin::Console, schedule);
                return;
            }
            OperatorAction::AddColour => Action::AddColour,
            OperatorAction::Remove { input } => Action::Remove { input },
            OperatorAction::Overlay { channel, input } => {
                if let Some(gap) =
                    self.queued_change(Target::Overlay(channel), "an operator's overlay")
                {
                    self.uncharacterised(gap);
                    return;
                }
                Action::Overlay {
                    channel,
                    input,
                    tally_pushes: 0,
                }
            }
            OperatorAction::Volume { input, level } => Action::Volume {
                input,
                level,
                event: AudioEvent::Uncaptured,
            },
            OperatorAction::Mute { input, on } => Action::Mute {
                input,
                muted: on,
                event: AudioEvent::Uncaptured,
            },
        };
        self.apply(action, EffectOrigin::Console, schedule);
    }

    /// The request to record when `action` names an input the document does
    /// not list, or an overlay channel it does not list.
    fn unlisted(&self, action: &OperatorAction) -> Option<String> {
        let (input, channel, what) = match *action {
            OperatorAction::AddColour => return None,
            OperatorAction::Preview { input } => (Some(input), None, "preview"),
            OperatorAction::Cut { input } => (Some(input), None, "cut"),
            OperatorAction::Transition { input, .. } => (Some(input), None, "transition"),
            OperatorAction::Remove { input } => (Some(input), None, "removal"),
            OperatorAction::Overlay { channel, input } => (input, Some(channel), "overlay"),
            OperatorAction::Volume { input, .. } => (Some(input), None, "volume change"),
            OperatorAction::Mute { input, .. } => (Some(input), None, "mute"),
        };
        if channel.is_some_and(|channel| !self.document().has_overlay(channel)) {
            return Some("an overlay change that the document cannot record".to_owned());
        }
        if input.is_some_and(|input| self.document().input(input).is_none()) {
            return Some(format!(
                "an operator's {what} of an input the document does not list"
            ));
        }
        None
    }

    /// Schedule `action` at `offset`. The caller applies due work, so an
    /// offset that has passed is performed at once.
    pub(super) fn schedule(&mut self, offset: Duration, action: OperatorAction) -> ScheduleId {
        self.next_schedule += 1;
        let id = ScheduleId(self.next_schedule);
        let index = self
            .scheduled
            .partition_point(|entry| entry.schedule.offset <= offset);
        let entry = ScheduledOperatorAction {
            schedule: Schedule { id, offset },
            action,
        };
        self.scheduled.insert(index, entry);
        id
    }

    /// Withdraw the scheduled action `id`; report whether it was pending.
    pub(super) fn cancel(&mut self, id: ScheduleId) -> bool {
        let Some(index) = self
            .scheduled
            .iter()
            .position(|entry| entry.schedule.id == id)
        else {
            return false;
        };
        self.scheduled.remove(index);
        true
    }

    /// Perform the scheduled operator action due first, as
    /// [`State::operate`] would.
    pub(super) fn perform_scheduled(&mut self) {
        if self.scheduled.is_empty() {
            return;
        }
        let entry = self.scheduled.remove(0);
        self.operate(entry.action, Some(entry.schedule));
    }
}
