//! What the simulator records: the transcript and the effects applied.

use std::{fmt, time::Duration};

use super::{operator::Schedule, switcher::State};

/// The identity of one client connection: 1 for the first connection the
/// simulator accepts, 2 for the next, and so on.
///
/// [`SimServer::connections`](super::SimServer::connections) lists the open
/// ones, and every [`Exchange`] and TCP [`EffectOrigin`] carries one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct SimConnectionId(u64);

impl SimConnectionId {
    /// The identity of the first accepted connection.
    pub(super) const FIRST: Self = Self(1);

    /// The identity of the connection accepted after this one.
    pub(super) fn next(self) -> Self {
        Self(self.0 + 1)
    }

    /// The connection's position in accept order, counting from 1.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for SimConnectionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A position in the one sequence that orders every [`Exchange`] and every
/// [`AppliedEffect`] of a simulator: a later record has a greater sequence.
///
/// Matching sequences tie an effect to the command that caused it: see
/// [`EffectOrigin::Tcp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Sequence(u64);

impl Sequence {
    /// The position before the first record.
    pub(super) const START: Self = Self(0);

    /// The position after this one.
    fn next(self) -> Self {
        Self(self.0 + 1)
    }

    /// The position, counting records from 1.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for Sequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One row of the [transcript](super::SimServer::transcript): a command line
/// the simulator received, or one write it sent.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Exchange {
    /// Position in the sequence shared with [`AppliedEffect::sequence`].
    pub sequence: Sequence,
    /// The connection the bytes went over.
    pub connection: SimConnectionId,
    /// Time since [`SimServer::epoch`](super::SimServer::epoch), on the
    /// simulator's clock.
    #[cfg_attr(feature = "serde", serde(with = "super::millis"))]
    #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
    pub elapsed: Duration,
    /// Whether the simulator sent the bytes or received them.
    pub direction: Direction,
    /// The exact bytes, including line endings.
    pub bytes: Vec<u8>,
}

/// Which way an [`Exchange`] went, from the simulator's point of view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum Direction {
    /// The simulator wrote the bytes to the client: a banner, a reply or a
    /// push.
    Sent,
    /// The simulator read the bytes from the client: one command line.
    Received,
}

/// What caused an [`AppliedEffect`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(
    feature = "serde",
    serde(rename_all = "camelCase", rename_all_fields = "camelCase")
)]
#[non_exhaustive]
pub enum EffectOrigin {
    /// A FUNCTION received over TCP.
    Tcp {
        /// The connection that sent it.
        connection: SimConnectionId,
        /// [`Exchange::sequence`] of the received command line.
        sequence: Sequence,
        /// The received command line without its line ending, exactly as
        /// [`SimServer::commands`](super::SimServer::commands) lists it,
        /// such as `FUNCTION Fade Input=3&Duration=500`.
        command: String,
    },
    /// An [operator action](super::OperatorAction) at the console, immediate
    /// or scheduled.
    Console,
}

/// One change to the simulated switcher, recorded when it applied.
///
/// A FUNCTION or console action may apply several effects: a transition
/// stages its input, starts, and completes when its duration has passed.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct AppliedEffect {
    /// Position in the sequence shared with [`Exchange::sequence`].
    pub sequence: Sequence,
    /// Time since [`SimServer::epoch`](super::SimServer::epoch) at which it
    /// applied.
    #[cfg_attr(feature = "serde", serde(with = "super::millis"))]
    #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
    pub elapsed: Duration,
    /// What caused it.
    pub origin: EffectOrigin,
    /// What changed.
    pub kind: EffectKind,
    /// The input on Program before the effect; `None` when the document
    /// names none.
    pub before_program: Option<u32>,
    /// The input on Preview before the effect; `None` when the document
    /// names none.
    pub before_preview: Option<u32>,
    /// The input on Program after the effect.
    pub program: Option<u32>,
    /// The input on Preview after the effect.
    pub preview: Option<u32>,
    /// Schedule of the operator action that produced this effect; `None`
    /// for anything else.
    pub schedule: Option<Schedule>,
}

/// What an [`AppliedEffect`] changed. Inputs are numbers as the document
/// listed them when the effect applied, but for the input of
/// [`EffectKind::Output`], which is the number in the output's row.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(
    feature = "serde",
    serde(rename_all = "camelCase", rename_all_fields = "camelCase")
)]
#[non_exhaustive]
pub enum EffectKind {
    /// `input` was selected on Preview.
    Preview {
        /// The input now on Preview.
        input: u32,
    },
    /// `input` was cut to Program.
    Cut {
        /// The input now on Program.
        input: u32,
    },
    /// `input` was selected on the preview of mix `mix`, one the document
    /// lists besides the main mix.
    MixPreview {
        /// The mix's number in the document, from 2.
        mix: u32,
        /// The input now on its preview.
        input: u32,
    },
    /// `input` was put on mix `mix`, one the document lists besides the main
    /// mix: it is what the mix shows.
    MixProgram {
        /// The mix's number in the document, from 2.
        mix: u32,
        /// The input the mix now shows.
        input: u32,
    },
    /// A transition of `input` to Program started: it joins the Program
    /// tally while the outgoing input stays on Program.
    TransitionStarted {
        /// The incoming input.
        input: u32,
    },
    /// A transition completed: `input` is on Program and the outgoing input
    /// on Preview.
    TransitionCompleted {
        /// The input now on Program.
        input: u32,
    },
    /// Overlay `channel` now shows `input`, or nothing.
    Overlay {
        /// The overlay channel, from 1.
        channel: u32,
        /// The input on the channel; `None` when it was cleared.
        input: Option<u32>,
    },
    /// Every overlay channel was cleared.
    ClearOverlays,
    /// `input`'s fader moved to `level`, 0 to 100.
    Volume {
        /// The input.
        input: u32,
        /// The fader level, 0 to 100.
        level: f64,
    },
    /// `input` was muted or unmuted.
    Mute {
        /// The input.
        input: u32,
        /// Whether its mute is on now: `true` muted, `false` unmuted.
        on: bool,
    },
    /// `input` was soloed, or stopped being soloed.
    Solo {
        /// The input.
        input: u32,
        /// Whether it is soloed now.
        on: bool,
    },
    /// `input`'s solo PFL turned on or off.
    SoloPfl {
        /// The input.
        input: u32,
        /// Whether it is on now.
        on: bool,
    },
    /// The master bus was muted or unmuted.
    MasterMute {
        /// Whether its mute is on now: `true` muted, `false` unmuted.
        on: bool,
    },
    /// The master fader moved to `level`, 0 to 100.
    MasterVolume {
        /// The fader level, 0 to 100.
        level: f64,
    },
    /// The headphones fader moved to `level`, 0 to 100.
    HeadphonesVolume {
        /// The fader level, 0 to 100.
        level: f64,
    },
    /// Fade to Black turned on or off.
    FadeToBlack {
        /// Whether it is on now.
        on: bool,
    },
    /// `input` was named, or its own name was taken away. A Virtual input
    /// made from it that has no name of its own is retitled with it. A
    /// request that leaves the input's name and every title as they were
    /// changes nothing and is not recorded.
    Rename {
        /// The input.
        input: u32,
        /// Its new title.
        title: String,
    },
    /// Text field `name` of `input` was set.
    Text {
        /// The input.
        input: u32,
        /// The field, such as `Headline.Text`.
        name: String,
        /// Its new text.
        value: String,
    },
    /// GT input `input` became the source of stinger `slot`.
    StingerGtInput {
        /// The stinger slot.
        slot: u32,
        /// The GT input.
        input: u32,
    },
    /// A configured GT stinger whose source is `source` reached `phase`.
    GtStinger {
        /// The GT input the stinger plays.
        source: u32,
        /// The phase it reached.
        phase: GtStingerPhase,
    },
    /// `input` was removed and the inputs after it renumbered.
    Remove {
        /// The number the input had.
        input: u32,
    },
    /// A Colour input was added as `input`.
    AddColour {
        /// Its number.
        input: u32,
    },
    /// A Virtual input was made from input `source` and added as `input`.
    AddVirtual {
        /// Its number.
        input: u32,
        /// The input it was made from.
        source: u32,
    },
    /// The document was saved as preset `path`.
    SavePreset {
        /// The preset path, as the command gave it.
        path: String,
    },
    /// Preset `path` was reopened, replacing the document.
    OpenPreset {
        /// The preset path, as the command gave it.
        path: String,
    },
    /// An output changed what it shows. The fields are its row in the
    /// document's `<outputs>` after the change, as vMix writes it.
    Output {
        /// The row's `type`: `fullscreen` or `output`.
        output_type: String,
        /// The row's `number`, among the outputs of its type.
        number: u32,
        /// The row's `source`, as vMix spells it: `Output`, `Preview`,
        /// `MultiView`, `Replay`, `Input` or `Mix`, or the number vMix
        /// writes there for a negative `Mix`.
        source: String,
        /// The row's `inputNumber`, the input a source of `Input` shows;
        /// `None` for any other source. vMix writes the number whether or
        /// not the document lists an input with it: `SetOutput2` with
        /// `Value=Mix&Mix=1000` left `inputNumber="941"` in a document of
        /// 22 inputs (`output2-mix-sweep` in `output-parameters-20261208`).
        input: Option<u32>,
        /// The row's `mix`, the mix a source of `Mix` shows; `None` for any
        /// other source.
        mix: Option<u32>,
    },
    /// Streaming reported that it stopped.
    StreamingStopped,
}

/// A phase of a configured GT stinger, as [`EffectKind::GtStinger`] records
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum GtStingerPhase {
    /// The source went on its overlay channel.
    Started,
    /// The source reported that it plays.
    Playing,
    /// The source's state became `Running`.
    Running,
    /// The source joined the Program tally.
    OnAir,
    /// The source stopped and left its overlay channel.
    Stopped,
}

impl State {
    /// The next number in the sequence transcript rows and effects share.
    pub(super) fn next_sequence(&mut self) -> Sequence {
        self.sequence = self.sequence.next();
        self.sequence
    }

    /// Record `bytes`, which went `direction` over `connection` at
    /// `elapsed`: hand the row to the exchange hook, keep it in the
    /// transcript when recording, and return its sequence.
    pub(super) fn record(
        &mut self,
        connection: SimConnectionId,
        elapsed: Duration,
        direction: Direction,
        bytes: &[u8],
    ) -> Sequence {
        let sequence = self.next_sequence();
        if self.record_transcript || self.on_exchange.is_some() {
            let exchange = Exchange {
                sequence,
                connection,
                elapsed,
                direction,
                bytes: bytes.to_vec(),
            };
            if let Some(hook) = &self.on_exchange {
                hook(&exchange);
            }
            if self.record_transcript {
                self.transcript.push(exchange);
            }
        }
        self.signals.changed.notify_waiters();
        sequence
    }
}
