//! The simulated switcher: its state, the actions that change it, the pushes
//! they produce and the tally it reports.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use tokio::sync::{Notify, broadcast, oneshot};

use super::{
    clock::{PendingEffect, Step},
    fade::VolumeFade,
    faults::FaultTable,
    observation::{Observation, ObservationDelay, Push, Snapshot},
    operator::{Schedule, ScheduledOperatorAction},
    records::{
        AppliedEffect, EffectKind, EffectOrigin, Exchange, GtStingerPhase, History, Peers,
        Sequence, SimConnectionId,
    },
    timing::{REMOVE_INPUT_TALLY_DELAY, Variants},
    xml::{self, Bus, OVERLAY_CHANNELS, OutputRow, Served, Shown, Titles},
};

/// How many pushes a connection may fall behind before it misses some.
const PUSH_CAPACITY: usize = 1024;

/// The overlay channel a configured GT stinger plays its source on: channel 9
/// in `media-title-stinger-20261123`, `media-title-stinger-repeat-20261123`
/// and `media-stinger-target-20261123`.
const GT_STINGER_OVERLAY: u32 = 9;

/// The fewest inputs vMix lists: removing an input from a project with two
/// adds a Blank placeholder, as `capture-gap.json` in
/// `disposable-catalog-20261123` records.
pub(super) const MINIMUM_INPUTS: u32 = 2;

/// TALLY pushes before the ACTS events of `OverlayInputAllOff`: sixteen in
/// `events-20261123`, as many as there are overlay channels.
const ALL_OVERLAYS_OFF_TALLY_PUSHES: usize = 16;

/// Receives every transcript row as it is recorded.
pub(super) type ExchangeHook = Arc<dyn Fn(&Exchange) + Send + Sync>;

/// The handles through which the switcher reaches tasks outside its lock.
#[derive(Clone)]
pub(super) struct Signals {
    /// Unsolicited lines for subscribed connections.
    pub(super) pushes: broadcast::Sender<Push>,
    /// Wakes the real-time clock task after a change to its deadlines.
    pub(super) clock: Arc<Notify>,
    /// Wakes the `wait_for_*` helpers after a change they may wait for.
    pub(super) changed: Arc<Notify>,
}

/// Everything the simulator knows, behind the server's lock.
pub(super) struct State {
    // The switcher.
    /// The state document, edited in place.
    document: Served,
    /// Documents saved with `SavePreset`, by path.
    presets: BTreeMap<String, Served>,
    /// The last number used in a generated input key.
    next_input_id: u64,
    /// The Virtual inputs `CreateVirtualInput` made in the document served,
    /// by key. The document does not say which input a Virtual input was
    /// made from, or whether it has a name of its own.
    virtual_inputs: BTreeMap<String, MadeVirtual>,
    /// GT sources configured with `SetStingerGTInput<slot>`, by slot.
    pub(super) stinger_gt_inputs: BTreeMap<u32, u32>,
    /// The configured GT stinger that is running.
    pub(super) gt_stinger: Option<GtStinger>,
    /// The `SetVolumeFade`s moving a fader, by input.
    pub(super) volume_fades: BTreeMap<u32, VolumeFade>,
    /// The volume fades begun so far, which numbers them.
    pub(super) volume_fade_count: u64,
    /// Counts Program takes; a queued take of an older generation is
    /// superseded and does nothing.
    cut_generation: u64,
    /// The input a running transition is taking to Program.
    transitioning: Option<u32>,
    /// The capture variants in force.
    pub(super) variants: Variants,

    // The clock.
    /// Time since the epoch on the simulator's clock.
    pub(super) time: Duration,
    /// Effects waiting for the clock, in due order.
    pub(super) pending: VecDeque<PendingEffect>,
    /// When the last removal took effect, whoever removed the input.
    pub(super) removed_at: Option<Duration>,
    /// Operator actions not yet performed, in offset then scheduling order.
    pub(super) scheduled: Vec<ScheduledOperatorAction>,
    /// The last number used in a [`ScheduleId`](super::ScheduleId).
    pub(super) next_schedule: u64,

    // Observation.
    /// When clients observe applied effects.
    pub(super) observation_delay: ObservationDelay,
    /// Held effects, oldest first.
    pub(super) held: VecDeque<Observation>,
    /// The switcher as clients observe it while effects are held.
    pub(super) observed: Option<Snapshot>,
    /// Receipt sequence of the latest acknowledged FUNCTION command.
    pub(super) acknowledged_function: Option<Sequence>,

    // Records.
    /// The last number in the sequence transcript rows and effects share.
    pub(super) sequence: Sequence,
    /// Every applied effect, in order, with the full history.
    pub(super) applied: Vec<AppliedEffect>,
    /// Every received command line, without its line ending, with the full
    /// history.
    pub(super) commands: Vec<String>,
    /// Every byte received and sent, with the full history.
    pub(super) transcript: Vec<Exchange>,
    /// How much of the three records above is kept.
    pub(super) history: History,
    /// Receives every transcript row, kept or not.
    pub(super) on_exchange: Option<ExchangeHook>,
    /// Connections that are open, in accept order.
    pub(super) connections: BTreeSet<SimConnectionId>,
    /// Latest connection accepted from each peer, including recently closed
    /// connections.
    pub(super) peers: Peers,
    /// Open connections subscribed to `TALLY` or `ACTS` pushes, which can
    /// observe the pushes of a change.
    pub(super) subscribed: BTreeSet<SimConnectionId>,
    /// Requested behaviour the captures do not characterise.
    pub(super) uncharacterised_requests: BTreeSet<String>,

    // Test controls.
    /// The faults in force.
    pub(super) faults: FaultTable,
    /// Withholds the next FUNCTION, its effects and its reply, until it
    /// resolves.
    pub(super) function_hold: Option<oneshot::Receiver<()>>,
    /// Withholds only the reply to the next FUNCTION until it resolves.
    pub(super) function_reply_hold: Option<oneshot::Receiver<()>>,
    /// Withholds the next `XML` reply until it resolves.
    pub(super) xml_hold: Option<oneshot::Receiver<()>>,

    /// Handles to the tasks outside the lock.
    pub(super) signals: Signals,
}

/// What the simulator knows of a Virtual input it made.
struct MadeVirtual {
    /// The key of the input it was made from.
    source: String,
    /// Whether `SetInputName` gave it a name of its own. Without one it is
    /// named after its source.
    named: bool,
}

/// Takes to Program and state that requests must read before changing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Program,
    Overlay(u32),
    AnyOverlay,
    Solo(u32),
    AnySolo,
    FadeToBlack,
    Streaming,
}

/// A change to the switcher, applied when the clock reaches it.
pub(super) enum Action {
    /// Select `input` on Preview.
    Preview { input: u32 },
    /// Stage `input` on Preview with a TALLY push that already shows the take starting.
    TransitionPreview { input: u32 },
    /// Cut `input` to Program, unless a later take superseded `generation`.
    Cut { input: u32, generation: u64 },
    /// Put `input` on `bus` of the mix the document numbers `mix`, which is
    /// not the main mix.
    MixInput { mix: u32, bus: Bus, input: u32 },
    /// Mark `input` as transitioning to Program.
    TransitionStarted { input: u32 },
    /// Complete a transition: `input` to Program and `original` to Preview,
    /// unless a later take superseded `generation`.
    Transition {
        input: u32,
        original: u32,
        generation: u64,
    },
    /// Put `input` on overlay `channel`, or clear it with `None`, after
    /// `tally_pushes` TALLY pushes.
    Overlay {
        channel: u32,
        input: Option<u32>,
        tally_pushes: u8,
    },
    /// Set `input`'s fader to `level`, 0 to 100.
    Volume {
        input: u32,
        level: f64,
        event: AudioEvent,
    },
    /// Mute or unmute `input`.
    Mute {
        input: u32,
        muted: bool,
        event: AudioEvent,
    },
    /// Solo `input`, or stop soloing it.
    Solo {
        input: u32,
        on: bool,
        event: AudioEvent,
    },
    /// Turn `input`'s solo PFL on or off, whichever it is not.
    SoloPfl { input: u32 },
    /// Set one of the master bus's levels.
    MasterLevel { which: MasterLevel, level: f64 },
    /// Mute or unmute the master bus.
    MasterMute { muted: bool },
    /// Send the ACTS event `event`, without its line ending, and change
    /// nothing.
    Event(String),
    /// Send a TALLY push, and change nothing.
    Tally,
    /// Publish the fader level of `input` that volume fade `fade` has
    /// reached, and queue the next publish until the fade ends.
    VolumeFadePublish { input: u32, fade: u64 },
    /// Turn Fade to Black on or off.
    ToggleBlack,
    /// Give `input` the name `name` as its own, or take its own name away
    /// with `None`.
    Name { input: u32, name: Option<String> },
    /// Set the text field `name` of `input`.
    Text {
        input: u32,
        name: String,
        value: String,
    },
    /// Configure `input` as the GT source of stinger `slot`.
    StingerGtInput { slot: u32, input: u32 },
    /// One phase of a configured GT stinger whose source is `source`, after
    /// `tally_pushes` TALLY pushes.
    GtStinger {
        source: u32,
        phase: GtStingerPhase,
        tally_pushes: u8,
    },
    /// Remove `input`.
    Remove { input: u32 },
    /// Add a Colour input.
    AddColour,
    /// Add a Virtual input made from input `source`.
    AddVirtual { source: u32 },
    /// Save the document as preset `path`.
    SavePreset { path: String },
    /// Reopen preset `path`.
    OpenPreset { path: String },
    /// Clear every overlay channel.
    ClearOverlays,
    /// Make output `number` of type `kind`, `fullscreen` or `output`, show
    /// `shown`.
    Output {
        kind: &'static str,
        number: u32,
        shown: Shown,
    },
    /// Streaming reports that it stopped.
    StreamingStopped,
}

impl Action {
    /// Whether this action can change a guarded target.
    fn writes(&self, target: Target) -> bool {
        match self {
            Self::Cut { .. } | Self::TransitionStarted { .. } | Self::Transition { .. } => {
                target == Target::Program
            }
            Self::Overlay { channel, .. } => {
                target == Target::Overlay(*channel) || target == Target::AnyOverlay
            }
            Self::ClearOverlays => matches!(target, Target::Overlay(_) | Target::AnyOverlay),
            Self::GtStinger { .. } => {
                matches!(target, Target::Program | Target::AnyOverlay)
                    || target == Target::Overlay(GT_STINGER_OVERLAY)
            }
            Self::Solo { input, .. } => target == Target::Solo(*input) || target == Target::AnySolo,
            Self::ToggleBlack => target == Target::FadeToBlack,
            Self::StreamingStopped => target == Target::Streaming,
            // TransitionPreview only stages Preview. Removal preserves
            // selections by renumbering both the document and queued actions.
            // Opening a preset replaces the document and discards queued work.
            Self::Preview { .. }
            | Self::TransitionPreview { .. }
            | Self::MixInput { .. }
            | Self::Volume { .. }
            | Self::Mute { .. }
            | Self::SoloPfl { .. }
            | Self::MasterLevel { .. }
            | Self::MasterMute { .. }
            | Self::Event(_)
            | Self::Tally
            | Self::VolumeFadePublish { .. }
            | Self::Name { .. }
            | Self::Text { .. }
            | Self::StingerGtInput { .. }
            | Self::Remove { .. }
            | Self::AddColour
            | Self::AddVirtual { .. }
            | Self::SavePreset { .. }
            | Self::OpenPreset { .. }
            | Self::Output { .. } => false,
        }
    }

    /// The input numbers the action holds.
    fn inputs(&self) -> Vec<u32> {
        match self {
            Self::Preview { input }
            | Self::TransitionPreview { input }
            | Self::Cut { input, .. }
            | Self::TransitionStarted { input }
            | Self::Volume { input, .. }
            | Self::Mute { input, .. }
            | Self::Solo { input, .. }
            | Self::SoloPfl { input }
            | Self::VolumeFadePublish { input, .. }
            | Self::MixInput { input, .. }
            | Self::Name { input, .. }
            | Self::Text { input, .. }
            | Self::StingerGtInput { input, .. }
            | Self::Remove { input }
            | Self::AddVirtual { source: input } => vec![*input],
            Self::GtStinger { source, .. } => vec![*source],
            Self::Transition {
                input, original, ..
            } => vec![*input, *original],
            Self::Overlay { input, .. } => input.iter().copied().collect(),
            Self::Output {
                shown: Shown::Input(input),
                ..
            } => vec![*input],
            Self::MasterLevel { .. }
            | Self::MasterMute { .. }
            | Self::Event(_)
            | Self::Tally
            | Self::ToggleBlack
            | Self::AddColour
            | Self::SavePreset { .. }
            | Self::OpenPreset { .. }
            | Self::ClearOverlays
            | Self::Output { .. }
            | Self::StreamingStopped => Vec::new(),
        }
    }

    /// Renumber the inputs the action holds as `numbers` says, by their
    /// number now, leaving any it does not list.
    fn renumber(&mut self, numbers: &BTreeMap<u32, u32>) {
        let follow = |input: &mut u32| *input = numbers.get(input).copied().unwrap_or(*input);
        match self {
            Self::Preview { input }
            | Self::TransitionPreview { input }
            | Self::Cut { input, .. }
            | Self::TransitionStarted { input }
            | Self::Volume { input, .. }
            | Self::Mute { input, .. }
            | Self::Solo { input, .. }
            | Self::SoloPfl { input }
            | Self::VolumeFadePublish { input, .. }
            | Self::MixInput { input, .. }
            | Self::Name { input, .. }
            | Self::Text { input, .. }
            | Self::StingerGtInput { input, .. }
            | Self::Remove { input }
            | Self::AddVirtual { source: input } => follow(input),
            Self::GtStinger { source, .. } => follow(source),
            Self::Transition {
                input, original, ..
            } => {
                follow(input);
                follow(original);
            }
            Self::Overlay { input, .. } => input.iter_mut().for_each(follow),
            Self::Output {
                shown: Shown::Input(input),
                ..
            } => follow(input),
            Self::MasterLevel { .. }
            | Self::MasterMute { .. }
            | Self::Event(_)
            | Self::Tally
            | Self::ToggleBlack
            | Self::AddColour
            | Self::SavePreset { .. }
            | Self::OpenPreset { .. }
            | Self::ClearOverlays
            | Self::Output { .. }
            | Self::StreamingStopped => {}
        }
    }
}

/// A level of the master audio bus.
#[derive(Clone, Copy)]
pub(super) enum MasterLevel {
    /// The master volume, set by `SetMasterVolume`.
    Volume,
    /// The headphones volume, set by `SetHeadphonesVolume`.
    Headphones,
}

impl MasterLevel {
    /// The attribute of `<master>` that records it.
    fn attribute(self) -> &'static str {
        match self {
            Self::Volume => "volume",
            Self::Headphones => "headphonesVolume",
        }
    }

    /// The name of the ACTS event that reports it.
    fn event(self) -> &'static str {
        match self {
            Self::Volume => "MasterVolume",
            Self::Headphones => "MasterHeadphones",
        }
    }
}

/// The ACTS event an audio change sends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AudioEvent {
    /// The event the FUNCTION requesting the change sends, when the change
    /// changes something (the audio scenarios of `gaps-20261206`).
    Sent,
    /// None: the FUNCTION sent its event before the change applied
    /// (`SoloAllOff`).
    Preceded,
    /// Unknown: an operator's change, which no capture observed.
    Uncaptured,
}

/// The configured GT stinger that is running.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct GtStinger {
    /// The GT input it plays.
    source: u32,
    /// Whether the source has joined the Program tally.
    on_air: bool,
}

/// Program and Preview, as the document names them.
#[derive(Clone, Copy)]
struct Buses {
    program: Option<u32>,
    preview: Option<u32>,
}

impl Buses {
    /// The buses `document` records.
    fn of(document: &Served) -> Self {
        Self {
            program: document.program(),
            preview: document.preview(),
        }
    }
}

/// The inputs a take to Program swaps: the one on Program, which goes to
/// Preview, and the one on Preview.
#[derive(Clone, Copy)]
pub(super) struct Swap {
    pub(super) program: u32,
    pub(super) preview: u32,
}

/// The lines an applied action pushes to subscribers, in order.
struct Pushes {
    /// TALLY pushes before the events.
    tally_before: usize,
    /// ACTS events, without line endings.
    events: Vec<String>,
    /// Whether one TALLY push follows the events.
    tally_after: bool,
}

impl Pushes {
    /// `events` followed by one TALLY push: what most changes send.
    fn events(events: impl IntoIterator<Item = String>) -> Self {
        Self {
            tally_before: 0,
            events: events.into_iter().collect(),
            tally_after: true,
        }
    }

    /// `events` alone: what audio changes send.
    fn acts(events: impl IntoIterator<Item = String>) -> Self {
        Self {
            tally_after: false,
            ..Self::events(events)
        }
    }

    /// No pushes at all.
    fn none() -> Self {
        Self {
            tally_before: 0,
            events: Vec::new(),
            tally_after: false,
        }
    }

    /// The lines, each ending in CRLF, with `tally` as the TALLY digits.
    fn lines(self, tally: &str) -> Vec<String> {
        let push = format!("TALLY OK {tally}\r\n");
        let mut lines = vec![push.clone(); self.tally_before];
        lines.extend(self.events.into_iter().map(|event| format!("{event}\r\n")));
        if self.tally_after {
            lines.push(push);
        }
        lines
    }
}

/// The share of full gain that a fader at `level`, 0 to 100, passes: the
/// fourth power of `level / 100`. vMix raises the single-precision share to
/// the power in double precision and keeps the result in single: that
/// reproduces 44 of the 53 levels the fades of `volume-fades-20261206`
/// published on their way, where a single-precision power reproduces 37.
/// Level 50 passes 0.0625 (`volume` in `gaps-20261206`).
pub(super) fn fraction(level: f64) -> f32 {
    let share = level as f32 / 100.0;
    f64::from(share).powi(4) as f32
}

/// Whether setting master level `which` to fader `level` changes
/// `document`.
pub(super) fn changes_master_level(document: &Served, which: MasterLevel, level: f64) -> bool {
    document
        .master_attr(which.attribute())
        .is_some_and(|gain| gain != gain_text(fraction(level)))
}

/// The ACTS event that reports master level `which` at fader `level`.
pub(super) fn master_level_event(which: MasterLevel, level: f64) -> String {
    format!("ACTS OK {} {}", which.event(), gain_event(fraction(level)))
}

/// The gain the document writes for the share `fraction`: a percentage,
/// rounded to single precision. Level 50 is 6.25
/// (`drive-20261123-corrected`).
fn gain_text(fraction: f32) -> String {
    g7((f64::from(fraction) * 100.0) as f32)
}

/// The share `fraction` as an ACTS volume event writes it: level 50 is
/// `ACTS OK InputVolume 1 0.0625` (`volume` in `gaps-20261206`).
fn gain_event(fraction: f32) -> String {
    g7(fraction)
}

/// `value` as vMix writes a single-precision number, with .NET's `G7`
/// format: seven significant digits without trailing zeros, in scientific
/// notation when the exponent is below -4 or above 6. The captures show
/// 6.25, 48.22529 and 11.57889 in documents, and 0.0625, 0.4822529,
/// 0.1157889 and 1 in events.
fn g7(value: f32) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    // Seven significant digits of the exact value, as `d.dddddde<exp>`.
    let scientific = format!("{:.6e}", f64::from(value));
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let sign = if mantissa.starts_with('-') { "-" } else { "" };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_end_matches('0');
    if !(-4..=6).contains(&exponent) {
        let (first, rest) = digits.split_at(1);
        let point = if rest.is_empty() { "" } else { "." };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!(
            "{sign}{first}{point}{rest}E{exponent_sign}{:02}",
            exponent.unsigned_abs()
        );
    }
    let digits_before_point = usize::try_from(exponent + 1).unwrap_or(0);
    if digits_before_point == 0 {
        let zeros = "0".repeat(exponent.unsigned_abs() as usize - 1);
        return format!("{sign}0.{zeros}{digits}");
    }
    if digits.len() <= digits_before_point {
        let zeros = "0".repeat(digits_before_point - digits.len());
        return format!("{sign}{digits}{zeros}");
    }
    let (whole, fraction) = digits.split_at(digits_before_point);
    format!("{sign}{whole}.{fraction}")
}

/// The fader level of the document's `gain`, a percentage: the inverse of
/// [`fraction`] and [`gain_text`].
pub(super) fn level(gain: f64) -> f64 {
    100.0 * (gain / 100.0).powf(0.25)
}

impl State {
    /// A switcher serving `document`, at time zero, with nothing recorded.
    pub(super) fn new(document: Served) -> Self {
        Self {
            document,
            presets: BTreeMap::new(),
            next_input_id: 0,
            virtual_inputs: BTreeMap::new(),
            stinger_gt_inputs: BTreeMap::new(),
            gt_stinger: None,
            volume_fades: BTreeMap::new(),
            volume_fade_count: 0,
            cut_generation: 0,
            transitioning: None,
            variants: Variants::default(),
            time: Duration::ZERO,
            pending: VecDeque::new(),
            removed_at: None,
            scheduled: Vec::new(),
            next_schedule: 0,
            observation_delay: ObservationDelay::Immediate,
            held: VecDeque::new(),
            observed: None,
            acknowledged_function: None,
            sequence: Sequence::START,
            applied: Vec::new(),
            commands: Vec::new(),
            transcript: Vec::new(),
            history: History::Full,
            on_exchange: None,
            connections: BTreeSet::new(),
            peers: Peers::default(),
            subscribed: BTreeSet::new(),
            uncharacterised_requests: BTreeSet::new(),
            faults: FaultTable::default(),
            function_hold: None,
            function_reply_hold: None,
            xml_hold: None,
            signals: Signals {
                pushes: broadcast::channel(PUSH_CAPACITY).0,
                clock: Arc::new(Notify::new()),
                changed: Arc::new(Notify::new()),
            },
        }
    }

    /// Serve `document` from now on, as a test control: nothing is recorded
    /// or pushed, queued effects and scheduled actions stay pending and
    /// apply to it, and the rest of the switcher's state is kept. A queued
    /// effect names its inputs by the numbers the document it was planned
    /// for gave them: one that names an input `document` does not list
    /// changes nothing when it falls due, as [`State::perform`] has it.
    /// Clients observe `document` at once, whatever the observation delay.
    /// What the simulator knew of the Virtual inputs it made is forgotten:
    /// `document` does not say what its Virtual inputs were made from.
    pub(super) fn replace_document(&mut self, document: Served) {
        self.document = document;
        self.virtual_inputs.clear();
        self.observe_current_document();
    }

    /// The state document, including effects that clients have not observed
    /// yet.
    pub(super) fn document(&self) -> &Served {
        &self.document
    }

    /// Record that the captures do not characterise `request`.
    pub(super) fn uncharacterised(&mut self, request: impl Into<String>) {
        self.uncharacterised_requests.insert(request.into());
        self.signals.changed.notify_waiters();
    }

    /// The pushes of a change no subscribed session captured: none are
    /// sent, and while a connection is subscribed, and so could observe
    /// them, `what` is recorded as uncharacterised.
    fn uncaptured_pushes(&mut self, what: &str) -> Pushes {
        if !self.subscribed.is_empty() {
            self.uncharacterised(format!("notifications of {what}"));
        }
        Pushes::none()
    }

    /// The pushes of an audio change that sends `event`, `line`, unless it
    /// changed nothing: whether vMix sends an event then is unknown, so none
    /// is sent and `what` is recorded as uncharacterised while a connection
    /// is subscribed.
    fn audio_pushes(
        &mut self,
        event: AudioEvent,
        changed: bool,
        line: String,
        what: &str,
    ) -> Pushes {
        match event {
            AudioEvent::Sent if changed => Pushes::acts([line]),
            AudioEvent::Sent => self.uncaptured_pushes(&format!("{what} that changes nothing")),
            AudioEvent::Preceded => Pushes::none(),
            AudioEvent::Uncaptured => self.uncaptured_pushes(what),
        }
    }

    /// Set attribute `key` of input `number` to `value`, and report whether
    /// that changed it: `None`, changing nothing, when the input lacks the
    /// attribute.
    fn set_input_attr(&mut self, number: u32, key: &str, value: &str) -> Option<bool> {
        let before = self.document.input_attr(number, key)?;
        self.document
            .set_attr(number, key, value)
            .then(|| before != value)
    }

    /// Set attribute `key` of the master bus to `value`, and report whether
    /// that changed it: `None`, changing nothing, when the master bus lacks
    /// the attribute.
    fn set_master_attr(&mut self, key: &str, value: &str) -> Option<bool> {
        let before = self.document.master_attr(key)?;
        self.document
            .set_master_attr(key, value)
            .then(|| before != value)
    }

    /// Record `change` as uncharacterised, because the document lacks the
    /// element or attribute that would record it, does not list the input
    /// it names, or has no input on the bus it changes, and change nothing:
    /// what [`State::perform`] returns for such a change.
    fn unrecorded<T>(&mut self, change: &str) -> Option<T> {
        self.uncharacterised(format!("{change} that the document cannot record"));
        None
    }

    /// Start a new Program take, superseding any queued one.
    pub(super) fn next_cut_generation(&mut self) -> u64 {
        self.cut_generation += 1;
        self.cut_generation
    }

    /// Whether any waiting effect changes this target.
    pub(super) fn queued(&self, target: Target) -> bool {
        self.pending
            .iter()
            .any(|effect| effect.action.writes(target))
    }

    /// How to record a request that overlaps a queued change.
    pub(super) fn queued_change(&self, target: Target, name: &str) -> Option<String> {
        self.queued(target).then(|| {
            let what = match target {
                Target::Program => "Program",
                Target::Overlay(_) | Target::AnyOverlay => "an overlay channel",
                Target::Solo(_) | Target::AnySolo => "an input's solo",
                Target::FadeToBlack => "Fade to Black",
                Target::Streaming => "streaming",
            };
            format!("{name} while a change of {what} is queued")
        })
    }

    /// Whether a take to Program is under way: a transition or a configured
    /// GT stinger is running, or a queued change will move Program.
    pub(super) fn taking(&self) -> bool {
        self.transitioning.is_some() || self.gt_stinger.is_some() || self.queued(Target::Program)
    }

    /// The inputs on Program and Preview, which a take to Program swaps:
    /// `None` unless each bus holds one. Every captured document has an
    /// input on both, so no capture shows a take from a bus without one, or
    /// what it pushes for the input it replaces.
    pub(super) fn swap(&self) -> Option<Swap> {
        let buses = Buses::of(&self.document);
        Some(Swap {
            program: buses.program?,
            preview: buses.preview?,
        })
    }

    /// The steps of a transition of `input` to Program lasting `duration`,
    /// from the buses as `swap` has them: select it on Preview unless it is
    /// there, mark it as transitioning, and swap the buses when the
    /// duration has passed. It supersedes any pending take.
    pub(super) fn transition(&mut self, input: u32, swap: Swap, duration: Duration) -> Vec<Step> {
        self.transition_with_started_tally(input, swap, duration, false)
    }

    /// Select whether the staged Preview's TALLY push shows the take starting.
    pub(super) fn transition_with_started_tally(
        &mut self,
        input: u32,
        swap: Swap,
        duration: Duration,
        started_tally: bool,
    ) -> Vec<Step> {
        let generation = self.next_cut_generation();
        let mut steps = Vec::with_capacity(3);
        if swap.preview != input {
            let stage = if started_tally {
                Action::TransitionPreview { input }
            } else {
                Action::Preview { input }
            };
            steps.push((Duration::ZERO, stage));
        }
        steps.push((Duration::ZERO, Action::TransitionStarted { input }));
        let complete = Action::Transition {
            input,
            original: swap.program,
            generation,
        };
        steps.push((duration, complete));
        steps
    }

    /// Apply `action` now, record it, and publish its pushes. A superseded
    /// take, a phase of a GT stinger that is no longer running, or a
    /// reopened project the captures do not characterise does nothing.
    pub(super) fn apply(
        &mut self,
        action: Action,
        origin: EffectOrigin,
        schedule: Option<Schedule>,
    ) {
        let action = match action {
            Action::VolumeFadePublish { input, fade } => {
                let Some(publish) = self.publish_volume_fade(input, fade) else {
                    return;
                };
                if let Some(next) = publish.next {
                    let delay = next.saturating_sub(self.time);
                    let next = Action::VolumeFadePublish { input, fade };
                    self.queue_steps(vec![(delay, next)], &origin, schedule);
                    // A real-time clock waits for the next publish too.
                    self.signals.clock.notify_one();
                }
                let Some(level) = publish.level else {
                    return;
                };
                let level = f64::from(level);
                let event = AudioEvent::Sent;
                Action::Volume {
                    input,
                    level,
                    event,
                }
            }
            action => action,
        };
        let before = Buses::of(&self.document);
        let unobserved = self.unobserved();
        if let Action::Event(event) = action {
            // An event changes nothing, so no effect is recorded.
            let tally = self.tally();
            self.publish(vec![format!("{event}\r\n")], tally, unobserved);
            return;
        }
        if matches!(action, Action::Tally) {
            // Like an event, a TALLY push changes nothing: no effect.
            let tally = self.tally();
            let line = format!("TALLY OK {tally}\r\n");
            self.publish(vec![line], tally, unobserved);
            return;
        }
        let staged_transition = match &action {
            Action::TransitionPreview { input } => Some(*input),
            _ => None,
        };
        let removal = matches!(action, Action::Remove { .. });
        let Some((kind, pushes)) = self.perform(action, before) else {
            return;
        };
        if removal {
            self.removed_at = Some(self.time);
            // vMix sends the TALLY push of a removal some time after its
            // event, whoever removed the input.
            let tally = vec![(REMOVE_INPUT_TALLY_DELAY, Action::Tally)];
            self.queue_steps(tally, &origin, schedule);
            // A real-time clock waits for that push too.
            self.signals.clock.notify_one();
        }
        let sequence = self.next_sequence();
        let after = Buses::of(&self.document);
        self.record_effect(AppliedEffect {
            sequence,
            elapsed: self.time,
            origin,
            kind,
            before_program: before.program,
            before_preview: before.preview,
            program: after.program,
            preview: after.preview,
            schedule,
        });
        self.signals.changed.notify_waiters();
        let tally = self.tally();
        let lines = match staged_transition {
            Some(input) => pushes.lines(&self.tally_with_transition(Some(input))),
            None => pushes.lines(&tally),
        };
        self.publish(lines, tally, unobserved);
    }

    /// Change the switcher as `action` asks, and return what changed and
    /// what it pushes; `None` when it does nothing. An action the document
    /// cannot record changes nothing and is recorded as uncharacterised: one
    /// whose element or attribute it lacks, one that would put an input it
    /// does not list on a bus or an overlay, as a change still queued when
    /// [`State::replace_document`] serves another document can,
    /// or a take onto a bus that holds no input, which no captured document
    /// has. `before` holds the buses before it.
    fn perform(&mut self, action: Action, before: Buses) -> Option<(EffectKind, Pushes)> {
        let performed = match action {
            Action::Preview { input } | Action::TransitionPreview { input } => {
                // A take that finds its input on its bus moves nothing and
                // pushes no off and on of one input. No request plans one,
                // but the bus can move before a planned take applies:
                // `replace_document` serves another document, or a take of
                // the same input that was planned alongside it, while a
                // reply was still being written, applies first.
                if before.preview == Some(input) {
                    return None;
                }
                let Some(old) = before.preview else {
                    return self.unrecorded("a Preview change");
                };
                if !self.document.set_preview(input) {
                    return self.unrecorded("a Preview change");
                }
                let pushes = Pushes::events([
                    format!("ACTS OK InputPreview {old} 0"),
                    format!("ACTS OK InputPreview {input} 1"),
                ]);
                (EffectKind::Preview { input }, pushes)
            }
            Action::Cut { input, generation } => {
                if generation != self.cut_generation {
                    return None;
                }
                // The cut superseded any transition when it was queued, so
                // that transition is over whether or not the cut moves
                // Program.
                self.transitioning = None;
                if before.program == Some(input) {
                    return None;
                }
                let Some(old) = before.program else {
                    return self.unrecorded("a Program change");
                };
                if !self.document.set_program(input) {
                    return self.unrecorded("a Program change");
                }
                let pushes = Pushes::events([
                    format!("ACTS OK Input {old} 0"),
                    format!("ACTS OK Input {input} 1"),
                ]);
                (EffectKind::Cut { input }, pushes)
            }
            Action::MixInput { mix, bus, input } => {
                let Some(old) = self.document.mix_input(mix, bus) else {
                    return self.unrecorded("a change of another mix");
                };
                if old == input {
                    return None;
                }
                if !self.document.set_mix_input(mix, bus, input) {
                    return self.unrecorded("a change of another mix");
                }
                // `preview-input-mix` and `active-input-mix` in
                // `bus-inputs-20261208`, for the mix numbered 2.
                let (event, kind) = match bus {
                    Bus::Program => ("InputMix", EffectKind::MixProgram { mix, input }),
                    Bus::Preview => ("InputPreviewMix", EffectKind::MixPreview { mix, input }),
                };
                let pushes = Pushes::events([
                    format!("ACTS OK {event}{mix} {old} 0"),
                    format!("ACTS OK {event}{mix} {input} 1"),
                ]);
                (kind, pushes)
            }
            Action::TransitionStarted { input } => {
                if self.document.input(input).is_none() {
                    return self.unrecorded("a started transition");
                }
                self.transitioning = Some(input);
                (EffectKind::TransitionStarted { input }, Pushes::events([]))
            }
            Action::Transition {
                input,
                original,
                generation,
            } => {
                if generation != self.cut_generation {
                    return None;
                }
                debug_assert_ne!(original, input, "an Input off/on pair for one input");
                // The transition ends whether or not the document can
                // record its completion.
                self.transitioning = None;
                if !self.document.set_buses(input, original) {
                    return self.unrecorded("a completed transition");
                }
                let pushes = Pushes::events([
                    format!("ACTS OK Input {original} 0"),
                    format!("ACTS OK Input {input} 1"),
                    format!("ACTS OK InputPreview {input} 0"),
                    format!("ACTS OK InputPreview {original} 1"),
                ]);
                (EffectKind::TransitionCompleted { input }, pushes)
            }
            Action::Overlay {
                channel,
                input,
                tally_pushes,
            } => {
                let previous = self.document.overlay(channel);
                if let (Some(input), Some(previous)) = (input, previous)
                    && input != previous
                {
                    self.uncharacterised("an overlay change on a channel showing another input");
                    return None;
                }
                if !self.document.put_overlay(channel, input) {
                    return self.unrecorded("an overlay change");
                }
                let event = match input {
                    Some(input) => Some(format!("ACTS OK Overlay{channel} {input} 1")),
                    None => {
                        previous.map(|previous| format!("ACTS OK Overlay{channel} {previous} 0"))
                    }
                };
                let pushes = Pushes {
                    tally_before: usize::from(tally_pushes),
                    ..Pushes::events(event)
                };
                (EffectKind::Overlay { channel, input }, pushes)
            }
            // `apply` publishes a fade's level as a `Volume`.
            Action::VolumeFadePublish { .. } => return None,
            Action::Volume {
                input,
                level,
                event,
            } => {
                let fraction = fraction(level);
                let Some(changed) = self.set_input_attr(input, "volume", &gain_text(fraction))
                else {
                    return self.unrecorded("an input volume change");
                };
                let line = format!("ACTS OK InputVolume {input} {}", gain_event(fraction));
                let pushes = self.audio_pushes(event, changed, line, "an input volume change");
                (EffectKind::Volume { input, level }, pushes)
            }
            Action::Mute {
                input,
                muted,
                event,
            } => {
                let Some(changed) = self.set_input_attr(input, "muted", xml::boolean(muted)) else {
                    return self.unrecorded("an input mute change");
                };
                let line = format!("ACTS OK InputAudio {input} {}", u8::from(!muted));
                let pushes = self.audio_pushes(event, changed, line, "an input mute change");
                (EffectKind::Mute { input, on: muted }, pushes)
            }
            Action::Solo { input, on, event } => {
                let Some(changed) = self.set_input_attr(input, "solo", xml::boolean(on)) else {
                    return self.unrecorded("an input solo change");
                };
                let line = format!("ACTS OK InputSolo {input} {}", u8::from(on));
                let pushes = self.audio_pushes(event, changed, line, "an input solo change");
                (EffectKind::Solo { input, on }, pushes)
            }
            Action::SoloPfl { input } => {
                let on = self.document.input_flag(input, "soloPFL") != Some(true);
                if !self.document.set_attr(input, "soloPFL", xml::boolean(on)) {
                    return self.unrecorded("an input solo PFL change");
                }
                // `solo-pfl` in `gaps-20261206` sent no event.
                (EffectKind::SoloPfl { input, on }, Pushes::none())
            }
            Action::MasterLevel { which, level } => {
                let Some(changed) =
                    self.set_master_attr(which.attribute(), &gain_text(fraction(level)))
                else {
                    return self.unrecorded("a master level change");
                };
                let line = master_level_event(which, level);
                let pushes =
                    self.audio_pushes(AudioEvent::Sent, changed, line, "a master level change");
                let kind = match which {
                    MasterLevel::Volume => EffectKind::MasterVolume { level },
                    MasterLevel::Headphones => EffectKind::HeadphonesVolume { level },
                };
                (kind, pushes)
            }
            Action::MasterMute { muted } => {
                let Some(changed) = self.set_master_attr("muted", xml::boolean(muted)) else {
                    return self.unrecorded("a master mute change");
                };
                let line = format!("ACTS OK MasterAudio {}", u8::from(!muted));
                let pushes =
                    self.audio_pushes(AudioEvent::Sent, changed, line, "a master mute change");
                (EffectKind::MasterMute { on: muted }, pushes)
            }
            Action::Event(_) | Action::Tally => return None,
            Action::ToggleBlack => {
                let on = self.document.flag("fadeToBlack") != Some(true);
                if !self.document.put_element("fadeToBlack", xml::boolean(on)) {
                    return self.unrecorded("a Fade to Black change");
                }
                // One TALLY push precedes the event when Fade to Black turns
                // on, none when it turns off (`fade-black-on` and
                // `fade-black-off` in the output captures).
                let pushes = Pushes {
                    tally_before: usize::from(on),
                    events: vec![format!("ACTS OK FadeToBlack {}", u8::from(on))],
                    tally_after: false,
                };
                (EffectKind::FadeToBlack { on }, pushes)
            }
            Action::ClearOverlays => {
                let mut events = Vec::new();
                for channel in 1..=OVERLAY_CHANNELS {
                    // Only a channel showing an input changes. The document
                    // lists it, so clearing it finds it.
                    if let Some(input) = self.document.overlay(channel)
                        && self.document.put_overlay(channel, None)
                    {
                        events.push(format!("ACTS OK Overlay{channel} {input} 0"));
                    }
                }
                let pushes = Pushes {
                    tally_before: ALL_OVERLAYS_OFF_TALLY_PUSHES,
                    ..Pushes::events(events)
                };
                (EffectKind::ClearOverlays, pushes)
            }
            Action::Name { input, name } => {
                let Some(renamed) = self.name_input(input, name.as_deref()) else {
                    return self.unrecorded("an input rename");
                };
                // A request that leaves the input's name and every title as
                // they were changes nothing.
                let title = renamed?;
                // `added-inputs-20261208` received no push for a rename.
                (EffectKind::Rename { input, title }, Pushes::none())
            }
            Action::Text { input, name, value } => {
                if !self.document.set_text(input, &name, &value) {
                    return self.unrecorded("a text field change");
                }
                (EffectKind::Text { input, name, value }, Pushes::none())
            }
            Action::StingerGtInput { slot, input } => {
                self.stinger_gt_inputs.insert(slot, input);
                (EffectKind::StingerGtInput { slot, input }, Pushes::none())
            }
            Action::GtStinger {
                source,
                phase,
                tally_pushes,
            } => {
                let pushes = self.gt_stinger_phase(source, phase)?;
                let pushes = Pushes {
                    tally_before: usize::from(tally_pushes),
                    ..pushes
                };
                (EffectKind::GtStinger { source, phase }, pushes)
            }
            Action::Remove { input } => {
                if let Some(gap) = self.removal_gap(input) {
                    self.uncharacterised(format!("RemoveInput of {gap}"));
                    return None;
                }
                let Some(moved) = self.remove_input(input) else {
                    return self.unrecorded("an input removal");
                };
                // No capture shows the pushes of a removal that moves a bus
                // or an overlay channel: the captured removal of an input on
                // no bus sends the ones below.
                if moved {
                    self.uncaptured_pushes("an input removal that renumbers a bus or an overlay");
                }
                // The TALLY push follows later: see `apply`.
                let pushes = Pushes::acts([format!("ACTS OK InputPlaying {input} 0")]);
                (EffectKind::Remove { input }, pushes)
            }
            Action::AddColour => {
                if let Some(gap) = self.addition_gap() {
                    self.uncharacterised(format!("AddInput {gap}"));
                    return None;
                }
                let Some(number) = self.document.next_colour_number() else {
                    return self.unrecorded("an added input");
                };
                if self
                    .add_input(number, "Colour", &Titles::same("Colour"))
                    .is_none()
                {
                    return self.unrecorded("an added input");
                }
                (EffectKind::AddColour { input: number }, Pushes::events([]))
            }
            Action::AddVirtual { source } => {
                if let Some(gap) = self.virtual_gap(source) {
                    self.uncharacterised(format!("CreateVirtualInput {gap}"));
                    return None;
                }
                let made = self
                    .document
                    .input_attr(source, "key")
                    .zip(self.document.input_attr(source, "title"));
                let Some((source_key, name)) = made else {
                    return self.unrecorded("a new Virtual input");
                };
                // `virtual-created` in `added-inputs-20261208`: after the
                // last input, named after its source, and one TALLY push.
                let Some(number) = self.document.number_after_last() else {
                    return self.unrecorded("a new Virtual input");
                };
                let titles = Titles::of_virtual(&name);
                let Some(key) = self.add_input(number, "Virtual", &titles) else {
                    return self.unrecorded("a new Virtual input");
                };
                let made = MadeVirtual {
                    source: source_key,
                    named: false,
                };
                self.virtual_inputs.insert(key, made);
                let effect = EffectKind::AddVirtual {
                    input: number,
                    source,
                };
                (effect, Pushes::events([]))
            }
            Action::SavePreset { path } => {
                if !self.document.put_preset(&path) {
                    return self.unrecorded("a saved preset");
                }
                self.presets.insert(path.clone(), self.document.clone());
                let pushes = self.uncaptured_pushes("SavePreset");
                (EffectKind::SavePreset { path }, pushes)
            }
            Action::OpenPreset { path } => {
                let pushes = self.open_preset(&path, before)?;
                (EffectKind::OpenPreset { path }, pushes)
            }
            Action::Output {
                kind,
                number,
                shown,
            } => {
                // `output2-output` in `output-sources-20261207`: an output
                // asked for the source it shows stays as it is.
                if self.document.output(kind, number) == OutputRow::Shows(shown) {
                    return None;
                }
                if !self.document.put_output(kind, number, shown) {
                    return self.unrecorded("an output change");
                }
                let (input, mix) = match shown {
                    Shown::Input(input) => (Some(input), None),
                    Shown::Mix(mix) => (None, Some(mix)),
                    Shown::Output
                    | Shown::Preview
                    | Shown::MultiView
                    | Shown::Replay
                    | Shown::Number(_) => (None, None),
                };
                let effect = EffectKind::Output {
                    output_type: kind.to_owned(),
                    number,
                    source: shown.source().into_owned(),
                    input,
                    mix,
                };
                // `output-sources-20261207` was subscribed to TALLY and ACTS,
                // and no change of an output sent it a line.
                (effect, Pushes::none())
            }
            Action::StreamingStopped => {
                if !self.document.put_element("streaming", "False") {
                    return self.unrecorded("a streaming stop");
                }
                // No TALLY push follows (`streaming-start-unconfigured`).
                let pushes = Pushes {
                    tally_after: false,
                    ..Pushes::events(["ACTS OK Streaming 0".to_owned()])
                };
                (EffectKind::StreamingStopped, pushes)
            }
        };
        Some(performed)
    }

    /// Run one phase of the GT stinger of `source`, and return its pushes
    /// apart from TALLY pushes before them. Every phase but the start does
    /// nothing unless that stinger is running.
    fn gt_stinger_phase(&mut self, source: u32, phase: GtStingerPhase) -> Option<Pushes> {
        if phase != GtStingerPhase::Started
            && self.gt_stinger.map(|stinger| stinger.source) != Some(source)
        {
            return None;
        }
        let pushes = match phase {
            GtStingerPhase::Started => {
                if !self.document.put_overlay(GT_STINGER_OVERLAY, Some(source)) {
                    return self.unrecorded("a GT stinger's start");
                }
                self.gt_stinger = Some(GtStinger {
                    source,
                    on_air: false,
                });
                Pushes::none()
            }
            GtStingerPhase::Playing => Pushes {
                events: vec![format!("ACTS OK InputPlaying {source} 1")],
                ..Pushes::none()
            },
            GtStingerPhase::Running => {
                if !self.document.set_attr(source, "state", "Running") {
                    return self.unrecorded("a GT stinger's playback");
                }
                Pushes::none()
            }
            GtStingerPhase::OnAir => {
                self.gt_stinger = Some(GtStinger {
                    source,
                    on_air: true,
                });
                Pushes::events([])
            }
            GtStingerPhase::Stopped => {
                // The stinger ends whether or not the document can record
                // its stop. The source's state is checked first, so that
                // the stop changes both or neither.
                self.gt_stinger = None;
                if self.document.input_attr(source, "state").is_none()
                    || !self.document.put_overlay(GT_STINGER_OVERLAY, None)
                    || !self.document.set_attr(source, "state", "Paused")
                {
                    return self.unrecorded("a GT stinger's stop");
                }
                Pushes {
                    events: vec![format!("ACTS OK InputPlaying {source} 0")],
                    ..Pushes::none()
                }
            }
        };
        Some(pushes)
    }

    /// The inputs on Program, Preview and the overlay channels, as the
    /// document names them.
    fn bus_inputs(&self) -> Vec<u32> {
        let buses = Buses::of(&self.document);
        buses
            .program
            .into_iter()
            .chain(buses.preview)
            .chain(self.overlay_inputs())
            .collect()
    }

    /// The inputs on the overlay channels, as the document names them.
    fn overlay_inputs(&self) -> Vec<u32> {
        (1..=OVERLAY_CHANNELS)
            .filter_map(|channel| self.document.overlay(channel))
            .collect()
    }

    /// Why removing input `number` is not modelled, as what is removed: the
    /// removal changes nothing and is recorded as uncharacterised. `None`
    /// when it is.
    ///
    /// No capture removes an input while a `SetVolumeFade` moves a fader, so
    /// none shows what the fade does once its input is removed or takes
    /// another number. Only one removal of an input on a bus is captured: in
    /// `disposable-catalog-20261123` the Program input, number 1 of two
    /// inputs, with the other on Preview and no overlay showing it, was
    /// removed and Preview followed its input from 2 to 1 while Program
    /// stayed on 1. No capture shows what vMix does with a bus when its
    /// input is removed otherwise, and none shows a removal that a queued
    /// change, a running transition or a configured GT stinger source
    /// names, whose input numbers would move, or one that removes or
    /// renumbers an input on a bus of another mix. A removal renumbers every
    /// input the document lists after the removed one, and an earlier one
    /// too in a document that does not number its inputs 1, 2, 3 in order.
    ///
    /// The rows of `<outputs>` are no obstacle: a row keeps its number
    /// whatever is removed (`output2-renumbered` and `output2-removed` in
    /// `added-inputs-20261208`). Nor is a Virtual input made from the
    /// removed one, which stays listed under the title it had
    /// (`output2-renumbered`).
    pub(super) fn removal_gap(&self, number: u32) -> Option<&'static str> {
        // Whether the removal would remove an input or give it another
        // number. A removal the document cannot record names no numbers: it
        // gives no gap here and fails where it applies.
        let numbers = self.document.renumbering(number);
        let moves = |input: &u32| {
            numbers
                .as_ref()
                .is_some_and(|numbers| numbers.get(input) != Some(input))
        };
        if self.volume_fades.keys().any(moves) {
            return Some("a fading input or one whose removal renumbers it");
        }
        let buses = Buses::of(&self.document);
        let on_bus = self.bus_inputs().contains(&number);
        let captured = buses.program == Some(1)
            && number == 1
            && buses.preview == Some(2)
            && self.document.inputs().len() == 2
            && !self.overlay_inputs().contains(&1);
        if on_bus && !captured {
            return Some("an input on Program, Preview or an overlay");
        }
        let on_other_mix = self
            .document
            .mix_inputs()
            .iter()
            .any(|(_, _, input)| moves(input));
        if on_other_mix {
            return Some("an input on a bus of another mix or one whose removal renumbers it");
        }
        let named = self.transitioning == Some(number)
            || self
                .stinger_gt_inputs
                .values()
                .any(|input| *input == number)
            || self
                .pending
                .iter()
                .any(|effect| effect.action.inputs().contains(&number));
        named.then_some("an input that a queued change, a transition or a stinger names")
    }

    /// Why adding a Colour input is not modelled, as what the addition
    /// does: it changes nothing and is recorded as uncharacterised. `None`
    /// when it is.
    ///
    /// A new Colour input replaces the first Blank input and takes its
    /// number (`disposable-catalog-20261123`). No capture shows what an
    /// output's row names once the Blank input it shows is replaced:
    /// `output-sources-20261207` adds no input, and every output shows
    /// `Output` in every document of `catalog-20261123` and
    /// `disposable-catalog-20261123`.
    pub(super) fn addition_gap(&self) -> Option<&'static str> {
        self.document
            .first_blank()
            .filter(|blank| self.document.output_inputs().contains(blank))
            .map(|_| "replacing a Blank input an output shows")
    }

    /// Why making a Virtual input from input `source` is not modelled, as
    /// the end of a record: it changes nothing and is recorded as
    /// uncharacterised. `None` when it is.
    ///
    /// `added-inputs-20261208` made one from a Colour input, in a document
    /// without a Blank input, where it was listed after the last input
    /// (`virtual-created`). No capture makes one from an input of another
    /// type, and none shows whether one replaces a Blank input as a new
    /// Colour input does.
    pub(super) fn virtual_gap(&self, source: u32) -> Option<&'static str> {
        if self.document.input_attr(source, "type").as_deref() != Some("Colour") {
            return Some("of an input that is not a Colour input");
        }
        self.document
            .first_blank()
            .map(|_| "in a document that lists a Blank input")
    }

    /// The name vMix gives input `input` when it has none of its own, which
    /// an empty `SetInputName` goes back to and which `SetInputName` does
    /// not take as a name: `None` for an input whose name no capture shows.
    /// Or what no capture covers about naming the input at all, as the end
    /// of a record.
    ///
    /// `added-inputs-20261208` shows the name for a Colour input, `Colour`,
    /// and for a Virtual input made from one, the title of that input as it
    /// is now (`title-reset`, `virtual-title`). No capture shows it for an
    /// input of another type.
    ///
    /// Not covered at all: a Virtual input once its source is removed, and
    /// one whose source the simulator does not know, since a document does
    /// not say what a Virtual input was made from. Nor is an input whose
    /// title is such a Virtual input's short title: it may be that input's
    /// source, which a rename would retitle too, and the tally rule ties
    /// the two by that title.
    pub(super) fn default_name(&self, input: u32) -> Result<Option<String>, &'static str> {
        let attribute = |key: &str| self.document.input_attr(input, key);
        let made = |key: &String| self.virtual_inputs.get(key);
        if let Some(made) = attribute("key").as_ref().and_then(made) {
            return self
                .document
                .input_with_key(&made.source)
                .and_then(|source| self.document.input_attr(source, "title"))
                .map(Some)
                .ok_or("of a Virtual input whose source is no longer listed");
        }
        let kind = attribute("type");
        if kind.as_deref() == Some("Virtual") {
            return Err("of a Virtual input CreateVirtualInput did not make");
        }
        let title = attribute("title");
        let may_follow = self.document.inputs().iter().any(|other| {
            other.kind.as_deref() == Some("Virtual")
                && other.short_title == title
                && other.key.as_ref().and_then(made).is_none()
        });
        if may_follow {
            return Err("of an input a Virtual input names");
        }
        Ok((kind.as_deref() == Some("Colour")).then(|| "Colour".to_owned()))
    }

    /// Give input `input` the name `name` as its own, or with `None` the
    /// name vMix gives it, and retitle it and every Virtual input made from
    /// it that has no name of its own. The result is the input's title, or
    /// `Some(None)` where the input had that name already, as its own or as
    /// the one vMix gives it, and every title stays as it was: `None`,
    /// changing nothing, for an input [`Self::default_name`] does not cover,
    /// one that has no name to go back to, or one the document cannot
    /// retitle.
    fn name_input(&mut self, input: u32, name: Option<&str>) -> Option<Option<String>> {
        let before = self.document.text().to_owned();
        let default = self.default_name(input).ok()?;
        let own = name.is_some();
        let name = name.or(default.as_deref())?;
        // An input without a key is none `CreateVirtualInput` made, and
        // none it made one from.
        let key = self.document.input_attr(input, "key");
        let made_here = key
            .as_ref()
            .is_some_and(|key| self.virtual_inputs.contains_key(key));
        let titles = if made_here {
            Titles::of_virtual(name)
        } else {
            Titles::same(name)
        };
        if !self.document.retitle_input(input, &titles) {
            return None;
        }
        let mut renamed = false;
        if let Some(key) = key {
            if let Some(made) = self.virtual_inputs.get_mut(&key) {
                renamed = made.named != own;
                made.named = own;
            }
            let followers: Vec<u32> = self
                .virtual_inputs
                .iter()
                .filter(|(_, made)| made.source == key && !made.named)
                .filter_map(|(follower, _)| self.document.input_with_key(follower))
                .collect();
            for follower in followers {
                // A listed input made here has both titles.
                self.document
                    .retitle_input(follower, &Titles::of_virtual(&titles.title));
            }
        }
        Some((renamed || self.document.text() != before).then_some(titles.title))
    }

    /// Remove input `number` and renumber the inputs after it, and with
    /// them every bus, overlay channel and other input number the switcher
    /// holds, keeping at least [`MINIMUM_INPUTS`] listed with Blank
    /// placeholders. Report whether it could, and whether it moved a bus or
    /// overlay channel to a new number: `None`, changing nothing, for a
    /// document without the input, or with another input without a number.
    fn remove_input(&mut self, number: u32) -> Option<bool> {
        let numbers = self.document.renumbering(number)?;
        let moved = self
            .bus_inputs()
            .iter()
            .any(|input| numbers.get(input).is_some_and(|new| new != input));
        if !self.document.remove_input(number) {
            return None;
        }
        let follow = |input: &mut u32| *input = numbers.get(input).copied().unwrap_or(*input);
        self.stinger_gt_inputs.values_mut().for_each(follow);
        if let Some(stinger) = &mut self.gt_stinger {
            follow(&mut stinger.source);
        }
        self.transitioning.iter_mut().for_each(follow);
        for effect in &mut self.pending {
            effect.action.renumber(&numbers);
        }
        self.virtual_inputs
            .retain(|key, _| self.document.input_with_key(key).is_some());
        let listed = u32::try_from(self.document.inputs().len()).unwrap_or(u32::MAX);
        // The inputs element held the removed input, so it holds these too.
        (listed.saturating_add(1)..=MINIMUM_INPUTS)
            .all(|number| {
                self.add_input(number, "Blank", &Titles::same("Blank"))
                    .is_some()
            })
            .then_some(moved)
    }

    /// Add an input of type `kind` numbered `number`, with `titles` and a
    /// key the document does not use yet, as [`Served::place_input`] places
    /// it, and return its key: `None` when the document cannot hold it,
    /// which leaves the document unchanged.
    fn add_input(&mut self, number: u32, kind: &str, titles: &Titles) -> Option<String> {
        let key = loop {
            self.next_input_id += 1;
            let candidate = xml::generated_key(self.next_input_id);
            if !self.document.text().contains(&candidate) {
                break candidate;
            }
        };
        self.document
            .place_input(number, &key, kind, titles)
            .then_some(key)
    }

    /// Reopen the document saved as preset `path`, and return its pushes:
    /// `None`, with the request recorded, when the captures do not
    /// characterise the reopen. `before` holds the buses before it.
    ///
    /// Two projects are characterised. The GT title fixture of the media
    /// captures, a Colour, a Colour and a GT input, reopened from Program 2
    /// and Preview 1, sends the notifications those captures record. Two
    /// Colour inputs, reopened in `project-colour-20261123`, replace the
    /// document; that session subscribed to nothing, so its notifications are
    /// unknown: none are sent, and the gap is recorded when a connection is
    /// subscribed.
    ///
    /// Every output showed `Output` when those projects were saved and when
    /// they were reopened, so no capture shows whether a project holds what
    /// its outputs show: one saved with `<outputs>` other than the
    /// document's is not reopened.
    fn open_preset(&mut self, path: &str, before: Buses) -> Option<Pushes> {
        let Some(saved) = self.presets.get(path).cloned() else {
            self.uncharacterised("OpenPreset of a project not saved in this session");
            return None;
        };
        let list = saved.inputs();
        let kinds: Vec<_> = list
            .iter()
            .filter_map(|input| input.kind.as_deref())
            .collect();
        let after = Buses::of(&saved);
        let buses = |buses: Buses| (buses.program, buses.preview);
        let gt_fixture = kinds == ["Colour", "Colour", "GT"]
            && buses(before) == (Some(2), Some(1))
            && buses(after) == (Some(1), Some(2));
        let colour_pair = kinds == ["Colour", "Colour"];
        if !gt_fixture && !colour_pair {
            self.uncharacterised("OpenPreset of a project unlike the captured ones");
            return None;
        }
        if saved.outputs() != self.document.outputs() {
            self.uncharacterised("OpenPreset of a project saved with other outputs");
            return None;
        }
        self.document = saved;
        // Neither project lists a Virtual input.
        self.virtual_inputs.clear();
        self.pending.clear();
        self.volume_fades.clear();
        self.cut_generation += 1;
        self.transitioning = None;
        self.gt_stinger = None;
        if colour_pair {
            return Some(self.uncaptured_pushes("OpenPreset of a Colour project"));
        }
        let mut events = vec!["ACTS OK Fullscreen 0".to_owned()];
        for number in list.iter().filter_map(|input| input.number) {
            events.push(format!("ACTS OK InputPlaying {number} 0"));
        }
        for which in [MasterLevel::Volume, MasterLevel::Headphones] {
            if let Some(gain) = self
                .document
                .master_attr(which.attribute())
                .and_then(|value| value.parse::<f32>().ok())
            {
                // The project's document holds the gain, not the level.
                events.push(format!("ACTS OK {} {}", which.event(), g7(gain / 100.0)));
            }
        }
        events.extend([
            "ACTS OK Input 2 0".to_owned(),
            "ACTS OK Input 1 1".to_owned(),
            "ACTS OK InputPreview 1 0".to_owned(),
            "ACTS OK InputPreview 2 1".to_owned(),
        ]);
        Some(Pushes::events(events))
    }

    /// The tally digits, one per input number: `1` for inputs on air (on
    /// Program, fading in, on an overlay channel, or the source of a virtual
    /// input on air), `2` for inputs on Preview, `0` for the rest.
    pub(super) fn tally(&self) -> String {
        self.tally_with_transition(self.transitioning)
    }

    fn tally_with_transition(&self, transitioning: Option<u32>) -> String {
        let list = self.document.inputs();
        let highest = xml::highest_number(&list);
        let buses = Buses::of(&self.document);
        let mut program: BTreeSet<u32> = buses.program.into_iter().collect();
        if let Some(incoming) = transitioning {
            program.insert(incoming);
        }
        for channel in 1..=OVERLAY_CHANNELS {
            if let Some(input) = self.document.overlay(channel) {
                // A GT stinger's source joins Program only once it is on air.
                let waiting = GtStinger {
                    source: input,
                    on_air: false,
                };
                if channel == GT_STINGER_OVERLAY && self.gt_stinger == Some(waiting) {
                    continue;
                }
                program.insert(input);
            }
        }
        let mut preview: BTreeSet<u32> = buses.preview.into_iter().collect();
        // A virtual input shares its tally with the NDI input its short
        // title names. One made from a Colour input shares none: with it on
        // Preview and then on Program, its source's digit stayed 0
        // (`virtual-preview` and `virtual-program` in
        // `added-inputs-20261208`).
        for input in &list {
            let Some(number) = input.number else {
                continue;
            };
            let made_here = input
                .key
                .as_ref()
                .is_some_and(|key| self.virtual_inputs.contains_key(key));
            if input.kind.as_deref() != Some("Virtual") || made_here {
                continue;
            }
            let source = list
                .iter()
                .find(|other| {
                    other.title == input.short_title && other.kind.as_deref() == Some("NDI")
                })
                .and_then(|other| other.number);
            if let Some(source) = source {
                if program.contains(&number) {
                    program.insert(source);
                }
                if preview.contains(&number) {
                    preview.insert(source);
                }
            }
        }
        (1..=highest)
            .map(|number| {
                if program.contains(&number) {
                    '1'
                } else if preview.contains(&number) {
                    '2'
                } else {
                    '0'
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::xml::served;

    /// Two NDI inputs with audio, one virtual view of the second, and two
    /// overlay channels: Program 1, Preview 2.
    const XML: &str = "<vmix><inputs>\
        <input key=\"a\" number=\"1\" type=\"NDI\" title=\"A\" shortTitle=\"A\" muted=\"False\" volume=\"100\">A</input>\
        <input key=\"b\" number=\"2\" type=\"NDI\" title=\"B\" shortTitle=\"B\" muted=\"False\" volume=\"100\">B</input>\
        <input key=\"c\" number=\"3\" type=\"Virtual\" title=\"B view\" shortTitle=\"B\">B view</input>\
        </inputs><overlays><overlay number=\"1\" /><overlay number=\"9\" /></overlays>\
        <preview>2</preview><active>1</active><fadeToBlack>False</fadeToBlack>\
        <audio><master volume=\"100\" headphonesVolume=\"100\" /></audio></vmix>\r\n";

    fn console(state: &mut State, action: Action) {
        state.apply(action, EffectOrigin::Console, None);
    }

    /// [`XML`] with the six outputs every captured document lists.
    fn with_outputs() -> String {
        XML.replace("<overlays>", &format!("{}<overlays>", xml::OUTPUTS))
    }

    #[test]
    fn each_action_declares_which_guarded_targets_it_writes() {
        use Target::*;

        let targets = [
            Program,
            Overlay(1),
            Overlay(2),
            Overlay(9),
            AnyOverlay,
            Solo(1),
            Solo(2),
            AnySolo,
            FadeToBlack,
            Streaming,
        ];
        let rows: &[(Action, &[Target])] = &[
            (Action::Preview { input: 1 }, &[]),
            (Action::TransitionPreview { input: 1 }, &[]),
            (
                Action::Cut {
                    input: 1,
                    generation: 0,
                },
                &[Program],
            ),
            (
                Action::MixInput {
                    mix: 2,
                    bus: Bus::Program,
                    input: 1,
                },
                &[],
            ),
            (Action::TransitionStarted { input: 1 }, &[Program]),
            (
                Action::Transition {
                    input: 1,
                    original: 2,
                    generation: 0,
                },
                &[Program],
            ),
            (
                Action::Overlay {
                    channel: 1,
                    input: None,
                    tally_pushes: 0,
                },
                &[Overlay(1), AnyOverlay],
            ),
            (
                Action::Volume {
                    input: 1,
                    level: 0.0,
                    event: AudioEvent::Sent,
                },
                &[],
            ),
            (
                Action::Mute {
                    input: 1,
                    muted: false,
                    event: AudioEvent::Sent,
                },
                &[],
            ),
            (
                Action::Solo {
                    input: 1,
                    on: false,
                    event: AudioEvent::Preceded,
                },
                &[Solo(1), AnySolo],
            ),
            (Action::SoloPfl { input: 1 }, &[]),
            (
                Action::MasterLevel {
                    which: MasterLevel::Volume,
                    level: 0.0,
                },
                &[],
            ),
            (Action::MasterMute { muted: false }, &[]),
            (Action::Event(String::new()), &[]),
            (Action::Tally, &[]),
            (Action::VolumeFadePublish { input: 1, fade: 0 }, &[]),
            (Action::ToggleBlack, &[FadeToBlack]),
            (
                Action::Name {
                    input: 1,
                    name: None,
                },
                &[],
            ),
            (
                Action::Text {
                    input: 1,
                    name: String::new(),
                    value: String::new(),
                },
                &[],
            ),
            (Action::StingerGtInput { slot: 1, input: 1 }, &[]),
            (
                Action::GtStinger {
                    source: 1,
                    phase: GtStingerPhase::Started,
                    tally_pushes: 0,
                },
                &[Program, Overlay(9), AnyOverlay],
            ),
            (Action::Remove { input: 1 }, &[]),
            (Action::AddColour, &[]),
            (Action::AddVirtual { source: 1 }, &[]),
            (
                Action::SavePreset {
                    path: String::new(),
                },
                &[],
            ),
            (
                Action::OpenPreset {
                    path: String::new(),
                },
                &[],
            ),
            (
                Action::ClearOverlays,
                &[Overlay(1), Overlay(2), Overlay(9), AnyOverlay],
            ),
            (
                Action::Output {
                    kind: "output",
                    number: 2,
                    shown: Shown::Output,
                },
                &[],
            ),
            (Action::StreamingStopped, &[Streaming]),
        ];
        for (row, (action, expected)) in rows.iter().enumerate() {
            let written: Vec<_> = targets
                .into_iter()
                .filter(|target| action.writes(*target))
                .collect();
            assert_eq!(&written, expected, "action table row {row}");
        }
    }

    #[test]
    fn a_virtual_input_shares_its_sources_tally() {
        let mut state = State::new(served(XML));
        assert_eq!(state.tally(), "120");
        console(&mut state, Action::Preview { input: 3 });
        assert_eq!(state.tally(), "122");
        console(&mut state, Action::Preview { input: 1 });
        assert_eq!(state.tally(), "100");
    }

    #[test]
    fn a_gt_source_joins_program_only_on_air() {
        // The stinger's source records its playback state, as GT inputs do.
        let source = XML.replace(
            "title=\"B\" shortTitle=\"B\"",
            "title=\"B\" shortTitle=\"B\" state=\"Paused\"",
        );
        let mut state = State::new(served(&source));
        let mut receiver = state.signals.pushes.subscribe();
        let phase = |phase, tally_pushes| Action::GtStinger {
            source: 2,
            phase,
            tally_pushes,
        };
        console(&mut state, phase(GtStingerPhase::Running, 0));
        assert!(state.applied.is_empty(), "no stinger is running");
        console(&mut state, phase(GtStingerPhase::Started, 1));
        assert_eq!(state.tally(), "120");
        console(&mut state, phase(GtStingerPhase::OnAir, 0));
        assert_eq!(state.tally(), "110");
        console(&mut state, phase(GtStingerPhase::Stopped, 2));
        assert_eq!(state.tally(), "120");
        assert!(state.document().text().contains("<overlay number=\"9\" />"));
        let lines: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|push| push.line)
            .collect();
        assert_eq!(
            lines,
            [
                "TALLY OK 120\r\n",
                "TALLY OK 110\r\n",
                "TALLY OK 120\r\n",
                "TALLY OK 120\r\n",
                "ACTS OK InputPlaying 2 0\r\n",
            ]
        );
        let kinds: Vec<_> = state.applied.iter().map(|effect| &effect.kind).collect();
        assert_eq!(
            kinds,
            [
                GtStingerPhase::Started,
                GtStingerPhase::OnAir,
                GtStingerPhase::Stopped
            ]
            .map(|phase| EffectKind::GtStinger { source: 2, phase })
            .iter()
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn fader_levels_and_gains_are_inverse() {
        assert_eq!(gain_text(fraction(50.0)), "6.25");
        assert!((level(6.25) - 50.0).abs() < 1e-9);
        let mut state = State::new(served(XML));
        let action = Action::MasterLevel {
            which: MasterLevel::Headphones,
            level: 50.0,
        };
        console(&mut state, action);
        assert!(
            state
                .document()
                .text()
                .contains("<master volume=\"100\" headphonesVolume=\"6.25\" />")
        );
        assert_eq!(
            state.applied[0].kind,
            EffectKind::HeadphonesVolume { level: 50.0 }
        );
    }

    #[test]
    fn gains_are_written_as_vmix_writes_single_precision_numbers() {
        for (value, text) in [
            (6.25, "6.25"),
            (100.0, "100"),
            (1.0, "1"),
            (0.0625, "0.0625"),
            (0.0, "0"),
            (0.0001, "0.0001"),
            (0.000_01, "1E-05"),
            (1_234_567.0, "1234567"),
            (12_345_678.0, "1.234568E+07"),
            (-2.5, "-2.5"),
        ] {
            assert_eq!(g7(value), text, "{value}");
        }
        assert_eq!(gain_event(fraction(50.0)), "0.0625");
        assert_eq!(gain_event(fraction(100.0)), "1");
        // The fade to 0 of `volume-fades-20261206` published 0.001600003
        // from the level 20.00000762939453 that twelve steps of -6.666666507720947
        // left, and a document gain of 0.1600003, where the share in percent
        // rounds to 0.1600002 in single precision.
        let level = f64::from(20.000_008_f32);
        assert_eq!(gain_event(fraction(level)), "0.001600003");
        assert_eq!(gain_text(fraction(level)), "0.1600002");
    }

    #[test]
    fn a_superseded_take_does_nothing() {
        let mut state = State::new(served(XML));
        let stale = state.next_cut_generation();
        state.next_cut_generation();
        let action = Action::Cut {
            input: 2,
            generation: stale,
        };
        console(&mut state, action);
        assert!(state.applied.is_empty());
        assert_eq!(state.document().program(), Some(1));
    }

    #[test]
    fn a_document_without_buses_records_none() {
        let xml = "<vmix><inputs /><streaming>True</streaming></vmix>\r\n";
        let mut state = State::new(served(xml));
        assert_eq!(state.tally(), "");
        console(&mut state, Action::StreamingStopped);
        let effect = &state.applied[0];
        assert_eq!((effect.before_program, effect.before_preview), (None, None));
    }

    #[test]
    fn an_action_the_document_cannot_record_changes_nothing() {
        let xml = "<vmix><inputs><input key=\"a\" number=\"1\" type=\"Virtual\" title=\"A\" />\
            </inputs><overlays><overlay number=\"1\" /></overlays></vmix>\r\n";
        let mut state = State::new(served(xml));
        let actions = [
            Action::Preview { input: 1 },
            Action::Cut {
                input: 1,
                generation: 0,
            },
            Action::Transition {
                input: 1,
                original: 2,
                generation: 0,
            },
            Action::MixInput {
                mix: 2,
                bus: Bus::Preview,
                input: 1,
            },
            Action::Overlay {
                channel: 2,
                input: Some(1),
                tally_pushes: 0,
            },
            Action::Volume {
                input: 1,
                level: 50.0,
                event: AudioEvent::Uncaptured,
            },
            Action::Mute {
                input: 1,
                muted: true,
                event: AudioEvent::Sent,
            },
            Action::Solo {
                input: 1,
                on: true,
                event: AudioEvent::Preceded,
            },
            Action::SoloPfl { input: 1 },
            Action::MasterLevel {
                which: MasterLevel::Volume,
                level: 50.0,
            },
            Action::MasterMute { muted: true },
            Action::ToggleBlack,
            Action::Name {
                input: 2,
                name: Some("B".to_owned()),
            },
            Action::Text {
                input: 1,
                name: "Headline.Text".to_owned(),
                value: "x".to_owned(),
            },
            Action::Remove { input: 2 },
            Action::Output {
                kind: "output",
                number: 2,
                shown: Shown::Preview,
            },
            Action::StreamingStopped,
        ];
        for action in actions {
            console(&mut state, action);
        }
        assert_eq!(state.document().text(), xml);
        assert!(state.applied.is_empty());
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            [
                "a Fade to Black change",
                "a Preview change",
                "a Program change",
                "a change of another mix",
                "a completed transition",
                "a master level change",
                "a master mute change",
                "a streaming stop",
                "a text field change",
                "an input mute change",
                "an input removal",
                "an input rename",
                "an input solo PFL change",
                "an input solo change",
                "an input volume change",
                "an output change",
                "an overlay change",
            ]
            .map(|change| format!("{change} that the document cannot record"))
        );
    }

    #[test]
    fn a_queued_change_meets_the_document_served_when_it_falls_due() {
        // Queued for a document of three inputs and due after one of two
        // replaces it: Program 1, Preview 2, the six outputs.
        let two = with_outputs().replace(
            "<input key=\"c\" number=\"3\" type=\"Virtual\" title=\"B view\" shortTitle=\"B\">B view</input>",
            "",
        );
        assert_eq!(served(&two).inputs().len(), 2);
        let queued = [
            // Input 2 is on Preview: the take moves nothing.
            Action::Preview { input: 2 },
            // The document does not list input 3.
            Action::Preview { input: 3 },
            Action::TransitionStarted { input: 3 },
            Action::GtStinger {
                source: 3,
                phase: GtStingerPhase::Started,
                tally_pushes: 0,
            },
            // An output's row takes the number whether or not an input has
            // it: vMix left `inputNumber="197"` in a document of 22 inputs
            // (`output2-mix-sweep` in `output-parameters-20261208`).
            Action::Output {
                kind: "output",
                number: 2,
                shown: Shown::Input(3),
            },
        ];
        let mut state = State::new(served(&with_outputs()));
        let steps = queued.into_iter().map(|action| (ms(5), action)).collect();
        state.queue_steps(steps, &EffectOrigin::Console, None);
        state.replace_document(served(&two));
        state.step_to(ms(10));
        let shown = two.replace(
            "<output type=\"output\" number=\"2\" source=\"Output\" />",
            "<output type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"3\" />",
        );
        assert_ne!(shown, two);
        assert_eq!(state.document().text(), shown);
        assert_eq!(
            kinds(&state, 0),
            [EffectKind::Output {
                output_type: "output".to_owned(),
                number: 2,
                source: "Input".to_owned(),
                input: Some(3),
                mix: None,
            }]
        );
        assert_eq!(state.applied[0].elapsed, ms(5));
        assert_eq!(state.transitioning, None);
        assert!(state.gt_stinger.is_none());
        assert_eq!(state.tally(), "12");
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            [
                "a GT stinger's start",
                "a Preview change",
                "a started transition",
            ]
            .map(|change| format!("{change} that the document cannot record"))
        );
    }

    #[test]
    fn the_second_of_two_planned_previews_of_one_input_moves_nothing() {
        // Both were planned with input 2 on Preview, as two connections'
        // `PreviewInput` can be on a manual clock while the first reply is
        // still being written.
        let mut state = State::new(served(XML));
        let previews = vec![
            (ms(5), Action::Preview { input: 1 }),
            (ms(5), Action::Preview { input: 1 }),
        ];
        state.queue_steps(previews, &EffectOrigin::Console, None);
        state.step_to(ms(10));
        assert_eq!(state.document().preview(), Some(1));
        assert_eq!(state.applied.len(), 1);
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn a_removal_renumbers_every_input_number_the_switcher_holds() {
        // Program 2, Preview 3 and a GT source on overlay 9, all after the
        // removed input 1.
        let renumbered = XML
            .replace(
                "<preview>2</preview><active>1</active>",
                "<preview>3</preview><active>2</active>",
            )
            .replace(
                "<overlay number=\"9\" />",
                "<overlay number=\"9\">3</overlay>",
            );
        let mut state = State::new(served(&renumbered));
        state.stinger_gt_inputs.insert(1, 3);
        state.gt_stinger = Some(GtStinger {
            source: 3,
            on_air: true,
        });
        state.transitioning = Some(3);
        let queued = [
            Action::Cut {
                input: 3,
                generation: 0,
            },
            Action::Transition {
                input: 2,
                original: 3,
                generation: 0,
            },
            Action::Overlay {
                channel: 1,
                input: Some(2),
                tally_pushes: 0,
            },
            Action::Preview { input: 5 },
            Action::Output {
                kind: "output",
                number: 2,
                shown: Shown::Input(3),
            },
            // A mix's number is not an input's.
            Action::Output {
                kind: "output",
                number: 3,
                shown: Shown::Mix(3),
            },
        ];
        let steps = queued.into_iter().map(|action| (ms(5), action)).collect();
        state.queue_steps(steps, &EffectOrigin::Console, None);
        assert_eq!(state.removal_gap(1), None);

        console(&mut state, Action::Remove { input: 1 });
        assert_eq!(state.document().program(), Some(1));
        assert_eq!(state.document().preview(), Some(2));
        assert_eq!(state.document().overlay(9), Some(2));
        assert_eq!(state.stinger_gt_inputs.get(&1), Some(&2));
        assert_eq!(state.gt_stinger.map(|stinger| stinger.source), Some(2));
        assert_eq!(state.transitioning, Some(2));
        let held: Vec<_> = state
            .pending
            .iter()
            .map(|effect| effect.action.inputs())
            .collect();
        // The removal's own TALLY push waits behind them, and holds none.
        assert_eq!(
            held,
            [
                vec![2],
                vec![1, 2],
                vec![1],
                vec![5],
                vec![2],
                vec![],
                vec![]
            ]
        );
        let last = state.pending.back().map(|effect| &effect.action);
        assert!(matches!(last, Some(Action::Tally)));
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn a_removal_that_a_queued_change_or_a_configured_source_names_changes_nothing() {
        let named = [
            Some(Action::Preview { input: 3 }),
            Some(Action::Transition {
                input: 1,
                original: 3,
                generation: 0,
            }),
            Some(Action::Output {
                kind: "output",
                number: 2,
                shown: Shown::Input(3),
            }),
            None,
        ];
        for action in named {
            let mut state = State::new(served(XML));
            match action {
                Some(action) => {
                    state.queue_steps(vec![(ms(5), action)], &EffectOrigin::Console, None)
                }
                None => {
                    state.stinger_gt_inputs.insert(1, 3);
                }
            }
            assert!(state.removal_gap(3).is_some());
            console(&mut state, Action::Remove { input: 3 });
            assert_eq!(state.document().text(), XML);
            assert!(state.applied.is_empty());
            assert_eq!(state.uncharacterised_requests.len(), 1);
        }
    }

    #[test]
    fn an_output_change_records_its_row_and_pushes_nothing() {
        let mut state = State::new(served(&with_outputs()));
        let mut receiver = state.signals.pushes.subscribe();
        let show = |shown| Action::Output {
            kind: "fullscreen",
            number: 2,
            shown,
        };
        for shown in [
            Shown::Input(3),
            // The source the output shows already: nothing changes.
            Shown::Input(3),
            Shown::Mix(1),
            Shown::Replay,
            // An input the document does not list, and a number where the
            // source's name goes: what `Mix=256` and `Mix=-1` left in
            // `output2-mix-sweep` and `output2-mix-negative-sweep` of
            // `output-parameters-20261208`.
            Shown::Input(197),
            Shown::Number(39),
            Shown::Output,
            // `output2-output` in `output-sources-20261207`.
            Shown::Output,
        ] {
            console(&mut state, show(shown));
        }
        assert_eq!(state.document().text(), with_outputs());
        let row = |source: &str, input, mix| EffectKind::Output {
            output_type: "fullscreen".to_owned(),
            number: 2,
            source: source.to_owned(),
            input,
            mix,
        };
        assert_eq!(
            kinds(&state, 0),
            [
                row("Input", Some(3), None),
                row("Mix", None, Some(1)),
                row("Replay", None, None),
                row("Input", Some(197), None),
                row("39", None, None),
                row("Output", None, None),
            ]
        );
        assert!(
            receiver.try_recv().is_err(),
            "an output change pushes nothing"
        );
        assert!(state.uncharacterised_requests.is_empty());
    }

    /// Route output 3 to `input`.
    fn route(input: u32) -> Action {
        Action::Output {
            kind: "output",
            number: 3,
            shown: Shown::Input(input),
        }
    }

    #[test]
    fn a_removal_leaves_every_output_row_as_it_is() {
        // Program and Preview on input 1, output 2 showing input 2 and
        // output 3 showing input 3.
        let xml = with_outputs().replace("<preview>2</preview>", "<preview>1</preview>");
        let mut state = State::new(served(&xml));
        let second = Action::Output {
            kind: "output",
            number: 2,
            shown: Shown::Input(2),
        };
        console(&mut state, second);
        console(&mut state, route(3));
        let rows = state.document().outputs().map(str::to_owned);
        assert_eq!(state.document().output_inputs(), [2, 3]);

        // `output2-removed` in `added-inputs-20261208`: output 2 showed the
        // input that was removed, and its row kept the number, which was
        // the next input's from then on. `output2-renumbered`: an output
        // showed the input after the removed one, and its row kept that
        // number too. Here input 2 goes, and output 3 names no input
        // afterwards.
        assert_eq!(state.removal_gap(2), None);
        console(&mut state, Action::Remove { input: 2 });
        let title = |state: &State| state.document().input_attr(2, "title");
        assert_eq!(title(&state).as_deref(), Some("B view"));
        assert_eq!(state.document().inputs().len(), 2);
        assert_eq!(state.document().outputs(), rows.as_deref());

        // The last input goes as well, with output 2 showing it.
        assert_eq!(state.removal_gap(2), None);
        console(&mut state, Action::Remove { input: 2 });
        assert_eq!(title(&state).as_deref(), Some("Blank"));
        assert_eq!(state.document().outputs(), rows.as_deref());
        assert_eq!(state.document().output_inputs(), [2, 3]);
        assert_eq!(
            kinds(&state, 2),
            [
                EffectKind::Remove { input: 2 },
                EffectKind::Remove { input: 2 }
            ]
        );
        assert!(state.uncharacterised_requests.is_empty());
    }

    /// What [`State::removal_gap`] calls a removal that would remove an
    /// input on a bus of another mix or give it another number.
    const ON_ANOTHER_MIX: &str =
        "an input on a bus of another mix or one whose removal renumbers it";

    #[test]
    fn a_removal_that_removes_or_renumbers_an_input_on_another_mix_changes_nothing() {
        // A hand-written document numbers its inputs 1, 3, 5 and 7, and a
        // removal numbers the three it leaves 1, 2 and 3. Program and
        // Preview are on input 1, as is Preview of a second mix, whose
        // Program is on input 3. Output 3 shows input 3 too.
        let inputs: String = [(1, "A"), (3, "B"), (5, "C"), (7, "D")]
            .iter()
            .map(|(number, title)| {
                format!(
                    "<input key=\"{title}\" number=\"{number}\" type=\"Colour\" \
                     title=\"{title}\">{title}</input>"
                )
            })
            .collect();
        let xml = format!(
            "<vmix><inputs>{inputs}</inputs>{}<overlays><overlay number=\"1\" /></overlays>\
             <preview>1</preview><active>1</active>\
             <mix number=\"2\"><preview>1</preview><active>3</active></mix></vmix>\r\n",
            xml::OUTPUTS
        );
        let numbers = |state: &State| -> Vec<String> {
            state
                .document()
                .inputs()
                .iter()
                .filter_map(|input| Some(input.number?.to_string()))
                .collect()
        };
        let mut state = State::new(served(&xml));
        console(&mut state, route(3));
        let shown = state.document().text().to_owned();
        // Removing input 3 removes what the mix shows, and removing input 5
        // or 7, both after it, would number it 2. No capture shows what
        // vMix does with the bus of another mix then: every removal of
        // `added-inputs-20261208` left inputs 1 and 2, which its second mix
        // was on, as they were.
        for input in [3, 5, 7] {
            assert_eq!(
                state.removal_gap(input),
                Some(ON_ANOTHER_MIX),
                "input {input}"
            );
            console(&mut state, Action::Remove { input });
        }
        assert_eq!(state.document().text(), shown);
        assert_eq!(numbers(&state), ["1", "3", "5", "7"]);
        assert_eq!(state.applied.len(), 1);
        assert!(state.pending.is_empty());
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(recorded, [format!("RemoveInput of {ON_ANOTHER_MIX}")]);

        // Input 1 keeps its number whichever other input is removed. With
        // both of the mix's buses on it the removal applies, and the row of
        // output 3 keeps its number, as in `output2-renumbered`.
        let program = Action::MixInput {
            mix: 2,
            bus: Bus::Program,
            input: 1,
        };
        console(&mut state, program);
        assert_eq!(state.removal_gap(7), None);
        console(&mut state, Action::Remove { input: 7 });
        assert_eq!(numbers(&state), ["1", "2", "3"]);
        assert_eq!(state.document().output_inputs(), [3]);
        assert_eq!(state.document().mix_input(2, Bus::Program), Some(1));
        assert_eq!(state.document().mix_input(2, Bus::Preview), Some(1));
        assert_eq!(state.uncharacterised_requests.len(), 1);
    }

    #[test]
    fn an_added_input_does_not_replace_a_blank_input_an_output_shows() {
        // Input 2, on Preview, is the first Blank input.
        let xml =
            with_outputs().replace("number=\"2\" type=\"NDI\"", "number=\"2\" type=\"Blank\"");
        let kind = |state: &State, input| state.document().input_attr(input, "type");
        let mut state = State::new(served(&xml));
        assert_eq!(kind(&state, 2).as_deref(), Some("Blank"));
        assert_eq!(state.addition_gap(), None);
        console(&mut state, route(2));
        let shown = state.document().text().to_owned();
        assert_eq!(
            state.addition_gap(),
            Some("replacing a Blank input an output shows")
        );
        console(&mut state, Action::AddColour);
        assert_eq!(state.document().text(), shown);
        assert_eq!(state.applied.len(), 1);
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            ["AddInput replacing a Blank input an output shows"]
        );

        // With the output on another input, the new input replaces the
        // Blank one.
        console(&mut state, route(1));
        assert_eq!(state.addition_gap(), None);
        console(&mut state, Action::AddColour);
        assert_eq!(kind(&state, 2).as_deref(), Some("Colour"));
        assert_eq!(state.document().inputs().len(), 3);
        assert_eq!(state.document().output_inputs(), [1]);
        // Without a Blank input the new one follows the last, whatever the
        // outputs show.
        console(&mut state, route(2));
        assert_eq!(state.addition_gap(), None);
        console(&mut state, Action::AddColour);
        assert_eq!(kind(&state, 4).as_deref(), Some("Colour"));
        assert_eq!(state.document().output_inputs(), [2]);
        assert_eq!(state.uncharacterised_requests.len(), 1);
    }

    #[test]
    fn a_project_saved_with_other_outputs_is_not_reopened() {
        // Two Colour inputs, the project `project-colour-20261123` reopens,
        // with one output.
        let xml = "<vmix><inputs>\
            <input key=\"a\" number=\"1\" type=\"Colour\" title=\"A\">A</input>\
            <input key=\"b\" number=\"2\" type=\"Colour\" title=\"B\">B</input>\
            </inputs><outputs><output type=\"output\" number=\"2\" source=\"Output\" /></outputs>\
            <preview>2</preview><active>1</active></vmix>\r\n";
        let mut state = State::new(served(xml));
        let path = || "saved".to_owned();
        let show = |shown| Action::Output {
            kind: "output",
            number: 2,
            shown,
        };
        console(&mut state, Action::SavePreset { path: path() });
        console(&mut state, show(Shown::Preview));
        let shown = state.document().text().to_owned();
        console(&mut state, Action::OpenPreset { path: path() });
        assert_eq!(state.document().text(), shown);
        assert_eq!(state.applied.len(), 2);
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            ["OpenPreset of a project saved with other outputs"]
        );

        // With the output as the project was saved, it reopens.
        console(&mut state, show(Shown::Output));
        console(&mut state, Action::OpenPreset { path: path() });
        let reopened = state.applied.last().map(|effect| effect.kind.clone());
        assert_eq!(reopened, Some(EffectKind::OpenPreset { path: path() }));
        assert_eq!(state.uncharacterised_requests.len(), 1);
    }

    /// The lines pushed since `receiver` last read.
    fn sent(receiver: &mut broadcast::Receiver<Push>) -> Vec<String> {
        std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|push| push.line)
            .collect()
    }

    /// The kinds of the effects applied so far, from the one at `from` on.
    fn kinds(state: &State, from: usize) -> Vec<EffectKind> {
        state.applied[from..]
            .iter()
            .map(|effect| effect.kind.clone())
            .collect()
    }

    #[test]
    fn a_removal_sends_its_event_and_its_tally_push_follows() {
        let mut state = State::new(served(XML));
        let mut receiver = state.signals.pushes.subscribe();
        // `output2-renumbered` in `added-inputs-20261208`: the event when
        // the input goes, and the TALLY push, a digit shorter, after it.
        console(&mut state, Action::Remove { input: 3 });
        assert_eq!(sent(&mut receiver), ["ACTS OK InputPlaying 3 0\r\n"]);
        assert_eq!(kinds(&state, 0), [EffectKind::Remove { input: 3 }]);
        assert_eq!(state.document().inputs().len(), 2);
        state.step_to(REMOVE_INPUT_TALLY_DELAY - ms(1));
        assert!(sent(&mut receiver).is_empty());
        state.step_to(REMOVE_INPUT_TALLY_DELAY);
        assert_eq!(sent(&mut receiver), ["TALLY OK 12\r\n"]);
        // The push is no effect of its own.
        assert_eq!(state.applied.len(), 1);
        assert!(state.pending.is_empty());

        // A removal that changes nothing sends neither: input 2 is on
        // Preview.
        console(&mut state, Action::Remove { input: 2 });
        assert_eq!(state.document().inputs().len(), 2);
        assert!(state.pending.is_empty());
        state.step_to(REMOVE_INPUT_TALLY_DELAY * 3);
        assert!(sent(&mut receiver).is_empty());
        assert_eq!(state.applied.len(), 1);
        assert_eq!(state.uncharacterised_requests.len(), 1);
    }

    /// Four NDI inputs with the buses of every document of
    /// `bus-inputs-20261208`: Program 3 and Preview 2, and in the mix
    /// numbered 2 Preview 1 and Program 2.
    fn with_a_second_mix() -> String {
        let inputs: String = (1..=4)
            .map(|number| {
                format!(
                    "<input key=\"k{number}\" number=\"{number}\" type=\"NDI\" \
                     title=\"T{number}\" shortTitle=\"T{number}\">T{number}</input>"
                )
            })
            .collect();
        format!(
            "<vmix><inputs>{inputs}</inputs><overlays><overlay number=\"1\" /></overlays>\
             <preview>2</preview><active>3</active>\
             <mix number=\"2\"><preview>1</preview><active>2</active></mix></vmix>\r\n"
        )
    }

    #[test]
    fn a_change_of_another_mix_sends_its_own_events_and_leaves_the_tally() {
        let mut state = State::new(served(&with_a_second_mix()));
        let mut receiver = state.signals.pushes.subscribe();
        assert_eq!(state.tally(), "0210");
        let put = |bus, input| Action::MixInput { mix: 2, bus, input };
        // `preview-input-mix` and `active-input-mix` in
        // `bus-inputs-20261208` put input 4 on Preview and then on Program
        // of the mix numbered 2: the events name that mix, and the TALLY
        // push that follows them is the one before.
        console(&mut state, put(Bus::Preview, 4));
        console(&mut state, put(Bus::Program, 4));
        // The bus holds the input already, as a bus of the main mix can
        // when a planned take applies: nothing moves and nothing is sent.
        console(&mut state, put(Bus::Program, 4));
        assert_eq!(
            sent(&mut receiver),
            [
                "ACTS OK InputPreviewMix2 1 0\r\n",
                "ACTS OK InputPreviewMix2 4 1\r\n",
                "TALLY OK 0210\r\n",
                "ACTS OK InputMix2 2 0\r\n",
                "ACTS OK InputMix2 4 1\r\n",
                "TALLY OK 0210\r\n",
            ]
        );
        assert_eq!(
            kinds(&state, 0),
            [
                EffectKind::MixPreview { mix: 2, input: 4 },
                EffectKind::MixProgram { mix: 2, input: 4 }
            ]
        );
        assert_eq!(state.document().mix_input(2, Bus::Preview), Some(4));
        assert_eq!(state.document().mix_input(2, Bus::Program), Some(4));
        // The main mix stays as it was, in the document and in each record.
        for effect in &state.applied {
            let before = (effect.before_program, effect.before_preview);
            assert_eq!(before, (Some(3), Some(2)));
            assert_eq!((effect.program, effect.preview), (Some(3), Some(2)));
        }
        assert!(state.uncharacterised_requests.is_empty());

        // A mix the document does not list, and an input it does not list.
        let before = state.document().text().to_owned();
        let unlisted_mix = Action::MixInput {
            mix: 3,
            bus: Bus::Preview,
            input: 1,
        };
        console(&mut state, unlisted_mix);
        console(&mut state, put(Bus::Preview, 9));
        // A bus that holds no input, which no captured document has.
        let empty = before.replace("<active>4</active></mix>", "<active /></mix>");
        assert_ne!(empty, before);
        state.replace_document(served(&empty));
        console(&mut state, put(Bus::Program, 1));
        assert_eq!(state.document().text(), empty);
        assert_eq!(state.applied.len(), 2);
        assert!(sent(&mut receiver).is_empty());
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            ["a change of another mix that the document cannot record"]
        );
    }

    /// A switcher serving [`XML`] to which two Colour inputs were added, as
    /// `added` of `added-inputs-20261208` added two to its project: inputs 4
    /// and 5, behind the two NDI inputs and the Virtual input of the second.
    fn with_colours() -> State {
        let mut state = State::new(served(XML));
        console(&mut state, Action::AddColour);
        console(&mut state, Action::AddColour);
        for input in [4, 5] {
            assert!(lists(&state, input, "Colour", &Titles::same("Colour")));
        }
        state
    }

    /// Whether the document lists input `number` as vMix writes an input it
    /// adds, of type `kind` and with `titles`: its attributes and its text.
    fn lists(state: &State, number: u32, kind: &str, titles: &Titles) -> bool {
        state
            .document()
            .input_attr(number, "key")
            .is_some_and(|key| {
                let element = xml::input_element(&key, number, kind, titles);
                state.document().text().contains(&element)
            })
    }

    /// What [`State::default_name`] says of an input vMix names `name`.
    fn given(name: &str) -> Result<Option<String>, &'static str> {
        Ok(Some(name.to_owned()))
    }

    /// What it says of an input no capture covers the naming of.
    fn uncovered(gap: &'static str) -> Result<Option<String>, &'static str> {
        Err(gap)
    }

    /// Name `input` `name`, or take its own name away with `None`.
    fn name(input: u32, name: Option<&str>) -> Action {
        Action::Name {
            input,
            name: name.map(str::to_owned),
        }
    }

    #[test]
    fn an_added_colour_input_is_listed_with_one_tally_push() {
        let mut state = State::new(served(XML));
        let mut receiver = state.signals.pushes.subscribe();
        // `added` in `added-inputs-20261208`: a document without a Blank
        // input lists the new input after its last, named `Colour`, and one
        // TALLY push with a digit for it follows, and no event.
        console(&mut state, Action::AddColour);
        assert!(state.document().text().contains(
            "<input key=\"00000000-0000-4000-8000-000000000001\" number=\"4\" type=\"Colour\" \
             title=\"Colour\" shortTitle=\"Colour\" state=\"Paused\" position=\"0\" duration=\"0\" \
             loop=\"False\">Colour</input></inputs>"
        ));
        assert_eq!(sent(&mut receiver), ["TALLY OK 1200\r\n"]);
        assert_eq!(kinds(&state, 0), [EffectKind::AddColour { input: 4 }]);
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn a_virtual_input_is_listed_last_under_its_sources_name() {
        let mut state = with_colours();
        let mut receiver = state.signals.pushes.subscribe();
        // `virtual-created` in `added-inputs-20261208`: made from a Colour
        // input named `Capture Source`, the Virtual input is listed after
        // the last input as `Virtual - Capture Source`, with the short
        // title `Capture Source`, and one TALLY push with a digit for it
        // follows, and no event.
        console(&mut state, name(4, Some("Capture Source")));
        console(&mut state, Action::AddVirtual { source: 4 });
        assert_eq!(state.document().inputs().len(), 6);
        assert!(state.document().text().contains(
            "<input key=\"00000000-0000-4000-8000-000000000003\" number=\"6\" type=\"Virtual\" \
             title=\"Virtual - Capture Source\" shortTitle=\"Capture Source\" state=\"Paused\" \
             position=\"0\" duration=\"0\" loop=\"False\">Virtual - Capture Source</input></inputs>"
        ));
        assert_eq!(sent(&mut receiver), ["TALLY OK 120000\r\n"]);
        let made = EffectKind::AddVirtual {
            input: 6,
            source: 4,
        };
        assert_eq!(kinds(&state, 3), [made]);
        assert_eq!(state.document().program(), Some(1));
        assert_eq!(state.document().preview(), Some(2));
        assert!(state.uncharacterised_requests.is_empty());

        // No capture makes one from an input of another type: an NDI input,
        // a Virtual input, and an input the document does not list.
        let before = state.document().text().to_owned();
        assert_eq!(state.virtual_gap(5), None);
        for source in [1, 3, 6, 9] {
            assert_eq!(
                state.virtual_gap(source),
                Some("of an input that is not a Colour input"),
                "input {source}"
            );
            console(&mut state, Action::AddVirtual { source });
        }
        assert_eq!(state.document().text(), before);
        assert_eq!(state.applied.len(), 4);
        assert!(sent(&mut receiver).is_empty());
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            ["CreateVirtualInput of an input that is not a Colour input"]
        );
    }

    #[test]
    fn a_virtual_input_is_not_made_where_no_capture_makes_one() {
        // A Colour input and a Blank input: no capture shows whether a new
        // Virtual input replaces the Blank one, as a new Colour input does.
        let blank = "<vmix><inputs>\
            <input key=\"r\" number=\"1\" type=\"Colour\" title=\"Colour\" shortTitle=\"Colour\">Colour</input>\
            <input key=\"n\" number=\"2\" type=\"Blank\" title=\"Blank\" shortTitle=\"Blank\">Blank</input>\
            </inputs><preview>2</preview><active>1</active></vmix>\r\n";
        let mut state = State::new(served(blank));
        assert_eq!(
            state.virtual_gap(1),
            Some("in a document that lists a Blank input")
        );
        console(&mut state, Action::AddVirtual { source: 1 });
        assert_eq!(state.document().text(), blank);
        assert!(state.applied.is_empty());
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            ["CreateVirtualInput in a document that lists a Blank input"]
        );

        // A Colour input without a key or a title, which vMix always
        // writes: the Virtual input would have no source to name and none
        // to be named after.
        let colours = blank.replace("type=\"Blank\"", "type=\"Colour\"");
        for attribute in [" key=\"r\"", " title=\"Colour\""] {
            let bare = colours.replace(attribute, "");
            assert_ne!(bare, colours, "{attribute}");
            let mut state = State::new(served(&bare));
            assert_eq!(state.virtual_gap(1), None, "{attribute}");
            console(&mut state, Action::AddVirtual { source: 1 });
            assert_eq!(state.document().text(), bare, "{attribute}");
            assert!(state.applied.is_empty(), "{attribute}");
            let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
            assert_eq!(
                recorded,
                ["a new Virtual input that the document cannot record"],
                "{attribute}"
            );
        }
    }

    #[test]
    fn a_colour_input_takes_a_name_and_goes_back_to_colour() {
        let mut state = with_colours();
        let mut receiver = state.signals.pushes.subscribe();
        assert_eq!(state.default_name(4), given("Colour"));
        // `added-inputs-20261208`: `title-shared` gave two inputs one name,
        // `title-blank` a single space as a name, and `title-later-number`
        // and `title-earlier-key` another input's number and its key.
        let key = state
            .document()
            .input_attr(4, "key")
            .expect("the key of input 4");
        for (input, value) in [
            (4, "Capture Shared"),
            (5, "Capture Shared"),
            (5, " "),
            (4, "5"),
            (5, key.as_str()),
        ] {
            console(&mut state, name(input, Some(value)));
            assert!(
                lists(&state, input, "Colour", &Titles::same(value)),
                "{value:?}"
            );
            // The name it goes back to stays `Colour` whatever its own.
            assert_eq!(state.default_name(input), given("Colour"), "{value:?}");
        }
        // `title-reset`: without a name of its own it is `Colour` again.
        console(&mut state, name(4, None));
        assert!(lists(&state, 4, "Colour", &Titles::same("Colour")));
        let renamed = |input, title: &str| EffectKind::Rename {
            input,
            title: title.to_owned(),
        };
        assert_eq!(
            kinds(&state, 2),
            [
                renamed(4, "Capture Shared"),
                renamed(5, "Capture Shared"),
                renamed(5, " "),
                renamed(4, "5"),
                renamed(5, key.as_str()),
                renamed(4, "Colour"),
            ]
        );
        // The session received no push for any of its renames.
        assert!(sent(&mut receiver).is_empty());
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn a_virtual_input_follows_its_sources_name_until_it_has_its_own() {
        let mut state = with_colours();
        // `virtual-created` in `added-inputs-20261208`: made from a source
        // named `Capture Source`, and then the source's name taken away.
        console(&mut state, name(4, Some("Capture Source")));
        console(&mut state, Action::AddVirtual { source: 4 });
        console(&mut state, name(4, None));
        let listed = |state: &State, source: &str, made: &str| {
            lists(state, 4, "Colour", &Titles::same(source))
                && lists(state, 6, "Virtual", &Titles::of_virtual(made))
        };
        assert!(listed(&state, "Colour", "Colour"));

        // `virtual-title`, in its order: the input named, the name, and
        // then the names of the source and of the Virtual input.
        let steps = [
            // A name of its own, which its title is put before.
            (6, Some("Capture Shared"), "Colour", "Capture Shared"),
            // Its source's new name does not reach it.
            (
                4,
                Some("Capture Source"),
                "Capture Source",
                "Capture Shared",
            ),
            // A title is a name like any other.
            (
                6,
                Some("Virtual - Capture Source"),
                "Capture Source",
                "Virtual - Capture Source",
            ),
            // Without a name of its own it is named after its source again,
            (6, None, "Capture Source", "Capture Source"),
            // and follows the source's next name.
            (
                4,
                Some("Capture Shared"),
                "Capture Shared",
                "Capture Shared",
            ),
            // The session's restore: both go back. The Virtual input has no
            // name of its own by then and is titled after its source
            // already, so the request for it changes nothing.
            (4, None, "Colour", "Colour"),
            (6, None, "Colour", "Colour"),
        ];
        for (input, value, source, made) in steps {
            console(&mut state, name(input, value));
            assert!(listed(&state, source, made), "input {input} {value:?}");
            // The name it goes back to is its source's title as it is now.
            assert_eq!(
                state.default_name(6),
                given(source),
                "input {input} {value:?}"
            );
        }
        // Each rename that changed a name or a title records the title the
        // input has afterwards: the last request did neither.
        let renamed = |input, title: &str| EffectKind::Rename {
            input,
            title: title.to_owned(),
        };
        assert_eq!(
            kinds(&state, 5),
            [
                renamed(6, "Virtual - Capture Shared"),
                renamed(4, "Capture Source"),
                renamed(6, "Virtual - Virtual - Capture Source"),
                renamed(6, "Virtual - Capture Source"),
                renamed(4, "Capture Shared"),
                renamed(4, "Colour"),
            ]
        );
        // The other Colour input was none of this.
        assert!(lists(&state, 5, "Colour", &Titles::same("Colour")));
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn a_rename_that_changes_no_name_and_no_title_records_nothing() {
        let mut state = with_colours();
        let renamed = |input, title: &str| EffectKind::Rename {
            input,
            title: title.to_owned(),
        };
        // An empty name for an input that has none of its own, and then the
        // name an input has already.
        let applied = state.applied.len();
        console(&mut state, name(4, None));
        assert_eq!(state.applied.len(), applied);
        console(&mut state, name(4, Some("Capture Source")));
        console(&mut state, name(4, Some("Capture Source")));
        assert_eq!(kinds(&state, applied), [renamed(4, "Capture Source")]);

        // A Virtual input whose own name is its source's title: taking that
        // name away leaves both its titles, and is still a change, since the
        // input follows its source from then on.
        console(&mut state, Action::AddVirtual { source: 4 });
        console(&mut state, name(6, Some("Capture Shared")));
        console(&mut state, name(4, Some("Capture Shared")));
        assert!(lists(
            &state,
            6,
            "Virtual",
            &Titles::of_virtual("Capture Shared")
        ));
        let before = state.document().text().to_owned();
        let applied = state.applied.len();
        console(&mut state, name(6, None));
        assert_eq!(state.document().text(), before);
        assert_eq!(
            kinds(&state, applied),
            [renamed(6, "Virtual - Capture Shared")]
        );
        console(&mut state, name(4, Some("Capture Next")));
        assert!(lists(
            &state,
            6,
            "Virtual",
            &Titles::of_virtual("Capture Next")
        ));
        // Taking it away again changes nothing.
        let applied = state.applied.len();
        console(&mut state, name(6, None));
        assert_eq!(state.applied.len(), applied);
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn no_input_is_added_after_the_largest_number() {
        // Only a document written by hand numbers an input 4294967295. No
        // number follows it, so an addition changes nothing and is listed.
        let mut document = served(XML);
        assert!(document.place_input(u32::MAX, "z", "Colour", &Titles::same("Colour")));
        let mut state = State::new(document.clone());
        let mut receiver = state.signals.pushes.subscribe();
        console(&mut state, Action::AddColour);
        console(&mut state, Action::AddVirtual { source: u32::MAX });
        assert_eq!(state.document().text(), document.text());
        assert!(state.applied.is_empty());
        assert!(sent(&mut receiver).is_empty());
        let recorded: Vec<&str> = state
            .uncharacterised_requests
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(
            recorded,
            [
                "a new Virtual input that the document cannot record",
                "an added input that the document cannot record",
            ]
        );
    }

    #[test]
    fn a_name_is_given_only_where_a_capture_shows_the_name_vmix_gives() {
        // Input 3 of `XML` is a Virtual input the document came with, whose
        // short title is input 2's title.
        let mut state = with_colours();
        console(&mut state, Action::AddVirtual { source: 4 });
        let before = state.document().text().to_owned();
        let applied = state.applied.len();
        // No capture shows the name vMix gives an NDI input, so it has none
        // to go back to.
        assert_eq!(state.default_name(1), Ok(None));
        // A document does not say what a Virtual input was made from.
        let foreign = uncovered("of a Virtual input CreateVirtualInput did not make");
        assert_eq!(state.default_name(3), foreign);
        // Input 2 may be that input's source, which a rename would retitle
        // too, and their tallies are tied by the title.
        let followed = uncovered("of an input a Virtual input names");
        assert_eq!(state.default_name(2), followed);
        for action in [
            name(1, None),
            name(2, Some("C")),
            name(2, None),
            name(3, Some("C")),
            name(3, None),
            // An input the document does not list.
            name(9, Some("C")),
        ] {
            console(&mut state, action);
        }
        assert_eq!(state.document().text(), before);
        assert_eq!(state.applied.len(), applied);
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            ["an input rename that the document cannot record"]
        );

        // An NDI input no Virtual input names takes a name, as its title
        // and its short title.
        console(&mut state, name(1, Some("C")));
        let titles = |state: &State, input| {
            let attribute = |key| state.document().input_attr(input, key);
            (attribute("title"), attribute("shortTitle"))
        };
        let both = |title: &str| (Some(title.to_owned()), Some(title.to_owned()));
        assert_eq!(titles(&state, 1), both("C"));
        assert!(state.document().text().contains("volume=\"100\">C</input>"));
        let renamed = EffectKind::Rename {
            input: 1,
            title: "C".to_owned(),
        };
        assert_eq!(kinds(&state, applied), [renamed]);

        // A Colour input that takes the short title of the document's own
        // Virtual input may be that input's source from then on.
        console(&mut state, name(5, Some("B")));
        assert_eq!(titles(&state, 5), both("B"));
        assert_eq!(state.default_name(5), followed);
        let retitled = state.document().text().to_owned();
        console(&mut state, name(5, None));
        console(&mut state, name(5, Some("Capture Shared")));
        assert_eq!(state.document().text(), retitled);
        // One the simulator made a Virtual input from is still covered:
        // input 6 is short-titled `Colour`, as input 4 is titled.
        assert_eq!(state.default_name(4), given("Colour"));
        assert_eq!(state.default_name(6), given("Colour"));
        assert_eq!(state.uncharacterised_requests.len(), 1);
    }

    #[test]
    fn an_input_without_a_key_takes_a_name() {
        // Every captured document keys its inputs, and a document written
        // for a test may not: such an input is none `CreateVirtualInput`
        // made or made one from.
        let xml = "<vmix><inputs>\
            <input number=\"1\" type=\"Colour\" title=\"Colour\" shortTitle=\"Colour\">Colour</input>\
            <input number=\"2\" type=\"NDI\" title=\"A\" shortTitle=\"A\">A</input>\
            </inputs><preview>2</preview><active>1</active></vmix>\r\n";
        let mut state = State::new(served(xml));
        assert_eq!(state.default_name(1), given("Colour"));
        assert_eq!(state.default_name(2), Ok(None));
        console(&mut state, name(1, Some("Capture Shared")));
        console(&mut state, name(2, Some("B")));
        assert!(state.document().text().contains(
            "<input number=\"1\" type=\"Colour\" title=\"Capture Shared\" \
             shortTitle=\"Capture Shared\">Capture Shared</input>\
             <input number=\"2\" type=\"NDI\" title=\"B\" shortTitle=\"B\">B</input>"
        ));
        console(&mut state, name(1, None));
        assert!(state.document().text().contains(
            "<input number=\"1\" type=\"Colour\" title=\"Colour\" shortTitle=\"Colour\">Colour</input>"
        ));
        assert_eq!(state.applied.len(), 3);
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn a_virtual_input_made_from_a_colour_input_shares_no_tally() {
        let mut state = with_colours();
        console(&mut state, Action::AddVirtual { source: 4 });
        assert_eq!(state.tally(), "120000");
        let cut = |state: &mut State, input| {
            let generation = state.next_cut_generation();
            console(state, Action::Cut { input, generation });
        };
        // `virtual-preview` in `added-inputs-20261208`: with the Virtual
        // input on Preview its source's digit stayed 0, and with the source
        // there the Virtual input's did.
        console(&mut state, Action::Preview { input: 6 });
        assert_eq!(state.tally(), "100002");
        console(&mut state, Action::Preview { input: 4 });
        assert_eq!(state.tally(), "100200");
        // `virtual-program`: the same on Program.
        console(&mut state, Action::Preview { input: 2 });
        cut(&mut state, 6);
        assert_eq!(state.tally(), "020001");
        cut(&mut state, 4);
        assert_eq!(state.tally(), "020100");
        // The Virtual input the document came with still shares its tally
        // with the NDI input its short title names.
        console(&mut state, Action::Preview { input: 3 });
        assert_eq!(state.tally(), "022100");
        console(&mut state, Action::Preview { input: 1 });
        cut(&mut state, 3);
        assert_eq!(state.tally(), "211000");
    }

    #[test]
    fn a_removal_forgets_a_virtual_input_and_leaves_one_whose_source_goes() {
        let mut state = with_colours();
        console(&mut state, name(4, Some("Capture Source")));
        console(&mut state, Action::AddVirtual { source: 4 });
        console(&mut state, Action::AddVirtual { source: 5 });
        assert_eq!(state.virtual_inputs.len(), 2);
        assert!(lists(&state, 7, "Virtual", &Titles::of_virtual("Colour")));
        let applied = state.applied.len();

        // `output2-renumbered` in `added-inputs-20261208` removed the
        // source of a Virtual input: it stayed listed under the title it
        // had, one number lower. No capture names it afterwards.
        assert_eq!(state.removal_gap(4), None);
        console(&mut state, Action::Remove { input: 4 });
        assert_eq!(state.document().inputs().len(), 6);
        assert!(lists(
            &state,
            5,
            "Virtual",
            &Titles::of_virtual("Capture Source")
        ));
        assert_eq!(state.virtual_inputs.len(), 2);
        let orphan = uncovered("of a Virtual input whose source is no longer listed");
        assert_eq!(state.default_name(5), orphan);
        let before = state.document().text().to_owned();
        console(&mut state, name(5, Some("Capture Shared")));
        console(&mut state, name(5, None));
        assert_eq!(state.document().text(), before);
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            ["an input rename that the document cannot record"]
        );
        // The other one still follows its source, input 4 now.
        console(&mut state, name(4, Some("Capture Shared")));
        assert!(lists(
            &state,
            6,
            "Virtual",
            &Titles::of_virtual("Capture Shared")
        ));

        // A removed Virtual input is forgotten, and its source is named
        // without it.
        console(&mut state, Action::Remove { input: 6 });
        assert_eq!(state.virtual_inputs.len(), 1);
        console(&mut state, name(4, None));
        assert!(lists(&state, 4, "Colour", &Titles::same("Colour")));
        assert_eq!(state.document().inputs().len(), 5);
        assert_eq!(
            kinds(&state, applied),
            [
                EffectKind::Remove { input: 4 },
                EffectKind::Rename {
                    input: 4,
                    title: "Capture Shared".to_owned()
                },
                EffectKind::Remove { input: 6 },
                EffectKind::Rename {
                    input: 4,
                    title: "Colour".to_owned()
                },
            ]
        );
        assert_eq!(state.uncharacterised_requests.len(), 1);
    }

    #[test]
    fn a_replaced_document_forgets_the_virtual_inputs_made_in_the_last() {
        let mut state = with_colours();
        console(&mut state, Action::AddVirtual { source: 4 });
        assert_eq!(state.default_name(6), given("Colour"));
        assert_eq!(state.default_name(4), given("Colour"));
        // The same document served again: it does not say what its Virtual
        // inputs were made from, so input 6 is one the simulator did not
        // make, and inputs 4 and 5, titled as it is short-titled, may each
        // be its source.
        let same = state.document().clone();
        state.replace_document(same.clone());
        assert!(state.virtual_inputs.is_empty());
        let foreign = uncovered("of a Virtual input CreateVirtualInput did not make");
        assert_eq!(state.default_name(6), foreign);
        for input in [4, 5] {
            let followed = uncovered("of an input a Virtual input names");
            assert_eq!(state.default_name(input), followed, "input {input}");
            console(&mut state, name(input, Some("Capture Shared")));
        }
        console(&mut state, name(6, None));
        assert_eq!(state.document().text(), same.text());
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            ["an input rename that the document cannot record"]
        );
        // A Virtual input made in the document served now is known again.
        console(&mut state, Action::AddVirtual { source: 5 });
        assert_eq!(state.virtual_inputs.len(), 1);
        assert_eq!(state.default_name(7), given("Colour"));
    }

    fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }
}
