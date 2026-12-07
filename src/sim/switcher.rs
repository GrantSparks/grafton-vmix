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
        AppliedEffect, ConnectionId, EffectKind, EffectOrigin, Exchange, GtStingerPhase, Sequence,
    },
    timing::Variants,
    xml::{self, OVERLAY_CHANNELS, OutputRow, Shown, attr},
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
    /// The state document, edited in place. It ends in CRLF, as vMix sends
    /// it.
    pub(super) xml: String,
    /// Documents saved with `SavePreset`, by path.
    presets: BTreeMap<String, String>,
    /// The last number used in a generated input key.
    next_input_id: u64,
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
    /// Every applied effect, in order.
    pub(super) applied: Vec<AppliedEffect>,
    /// Every received command line, without its line ending.
    pub(super) commands: Vec<String>,
    /// Every byte received and sent, while recording.
    pub(super) transcript: Vec<Exchange>,
    /// Whether transcript rows are kept.
    pub(super) record_transcript: bool,
    /// Receives every transcript row, kept or not.
    pub(super) on_exchange: Option<ExchangeHook>,
    /// Connections that are open, in accept order.
    pub(super) connections: BTreeSet<ConnectionId>,
    /// Open connections subscribed to `TALLY` or `ACTS` pushes, which can
    /// observe the pushes of a change.
    pub(super) subscribed: BTreeSet<ConnectionId>,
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

/// A change to the switcher, applied when the clock reaches it.
pub(super) enum Action {
    /// Select `input` on Preview.
    Preview { input: u32 },
    /// Stage `input` on Preview with a TALLY push that already shows the take starting.
    TransitionPreview { input: u32 },
    /// Cut `input` to Program, unless a later take superseded `generation`.
    Cut { input: u32, generation: u64 },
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
    /// Retitle `input`.
    Rename { input: u32, title: String },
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
            | Self::Rename { input, .. }
            | Self::Text { input, .. }
            | Self::StingerGtInput { input, .. }
            | Self::Remove { input } => vec![*input],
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
            | Self::Rename { input, .. }
            | Self::Text { input, .. }
            | Self::StingerGtInput { input, .. }
            | Self::Remove { input } => follow(input),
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
    /// The buses `xml` records.
    fn of(xml: &str) -> Self {
        Self {
            program: xml::program(xml),
            preview: xml::preview(xml),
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

/// Whether setting master level `which` to fader `level` changes the
/// document `xml`.
pub(super) fn changes_master_level(xml: &str, which: MasterLevel, level: f64) -> bool {
    xml::master_attr(xml, which.attribute()).is_some_and(|gain| gain != gain_text(fraction(level)))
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
    /// A switcher serving `xml`, at time zero, with nothing recorded.
    pub(super) fn new(xml: String) -> Self {
        Self {
            xml,
            presets: BTreeMap::new(),
            next_input_id: 0,
            stinger_gt_inputs: BTreeMap::new(),
            gt_stinger: None,
            volume_fades: BTreeMap::new(),
            volume_fade_count: 0,
            cut_generation: 0,
            transitioning: None,
            variants: Variants::default(),
            time: Duration::ZERO,
            pending: VecDeque::new(),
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
            record_transcript: true,
            on_exchange: None,
            connections: BTreeSet::new(),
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

    /// Serve `xml`, already validated and normalised, from now on, as a test
    /// control: nothing is recorded or pushed, queued effects and scheduled
    /// actions stay pending and apply to it, and the rest of the switcher's
    /// state is kept. A queued effect names its inputs by the numbers the
    /// document it was planned for gave them: one that names an input `xml`
    /// does not list changes nothing when it falls due, as [`State::perform`]
    /// has it. Clients observe `xml` at once, whatever the observation
    /// delay.
    pub(super) fn replace_document(&mut self, xml: String) {
        self.xml = xml;
        self.observe_current_document();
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
        let before = xml::input_attr(&self.xml, number, key)?;
        xml::set_attr(&mut self.xml, number, key, value).then(|| before != value)
    }

    /// Set attribute `key` of the master bus to `value`, and report whether
    /// that changed it: `None`, changing nothing, when the master bus lacks
    /// the attribute.
    fn set_master_attr(&mut self, key: &str, value: &str) -> Option<bool> {
        let before = xml::master_attr(&self.xml, key)?;
        xml::set_master_attr(&mut self.xml, key, value).then(|| before != value)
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

    /// The inputs on Program and Preview, which a take to Program swaps:
    /// `None` unless each bus holds one. Every captured document has an
    /// input on both, so no capture shows a take from a bus without one, or
    /// what it pushes for the input it replaces.
    pub(super) fn swap(&self) -> Option<Swap> {
        let buses = Buses::of(&self.xml);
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
        let before = Buses::of(&self.xml);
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
        let Some((kind, pushes)) = self.perform(action, before) else {
            return;
        };
        let sequence = self.next_sequence();
        let after = Buses::of(&self.xml);
        self.applied.push(AppliedEffect {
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
    /// does not list on a bus, an overlay or an output, as a change still
    /// queued when [`State::replace_document`] serves another document can,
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
                if !xml::set_preview(&mut self.xml, input) {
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
                if !xml::set_program(&mut self.xml, input) {
                    return self.unrecorded("a Program change");
                }
                let pushes = Pushes::events([
                    format!("ACTS OK Input {old} 0"),
                    format!("ACTS OK Input {input} 1"),
                ]);
                (EffectKind::Cut { input }, pushes)
            }
            Action::TransitionStarted { input } => {
                if xml::input(&self.xml, input).is_none() {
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
                if !xml::set_buses(&mut self.xml, input, original) {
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
                let previous = xml::overlay(&self.xml, channel);
                if !xml::put_overlay(&mut self.xml, channel, input) {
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
                (EffectKind::Mute { input, muted }, pushes)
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
                let on = xml::input_flag(&self.xml, input, "soloPFL") != Some(true);
                if !xml::set_attr(&mut self.xml, input, "soloPFL", xml::boolean(on)) {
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
                (EffectKind::MasterMute { muted }, pushes)
            }
            Action::Event(_) | Action::Tally => return None,
            Action::ToggleBlack => {
                let on = xml::flag(&self.xml, "fadeToBlack") != Some(true);
                if !xml::put_element(&mut self.xml, "fadeToBlack", xml::boolean(on)) {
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
                    if let Some(input) = xml::overlay(&self.xml, channel)
                        && xml::put_overlay(&mut self.xml, channel, None)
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
            Action::Rename { input, title } => {
                if !xml::rename_input(&mut self.xml, input, &title) {
                    return self.unrecorded("an input rename");
                }
                (EffectKind::Rename { input, title }, Pushes::none())
            }
            Action::Text { input, name, value } => {
                if !xml::set_text(&mut self.xml, input, &name, &value) {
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
                let pushes = Pushes::events([format!("ACTS OK InputPlaying {input} 0")]);
                (EffectKind::Remove { input }, pushes)
            }
            Action::AddColour => {
                if let Some(gap) = self.addition_gap() {
                    self.uncharacterised(format!("AddInput {gap}"));
                    return None;
                }
                let number = xml::next_colour_number(&self.xml);
                let element = self.new_input(number, "Colour");
                if !xml::place_input(&mut self.xml, number, &element) {
                    return self.unrecorded("an added input");
                }
                (EffectKind::AddColour { input: number }, Pushes::events([]))
            }
            Action::SavePreset { path } => {
                if !xml::put_preset(&mut self.xml, &path) {
                    return self.unrecorded("a saved preset");
                }
                self.presets.insert(path.clone(), self.xml.clone());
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
                if xml::output(&self.xml, kind, number) == OutputRow::Shows(shown) {
                    return None;
                }
                if !xml::put_output(&mut self.xml, kind, number, shown) {
                    return self.unrecorded("an output change");
                }
                let (input, mix) = match shown {
                    Shown::Input(input) => (Some(input), None),
                    Shown::Mix(mix) => (None, Some(mix)),
                    Shown::Output | Shown::Preview | Shown::MultiView | Shown::Replay => {
                        (None, None)
                    }
                };
                let effect = EffectKind::Output {
                    output_type: kind.to_owned(),
                    number,
                    source: shown.source().to_owned(),
                    input,
                    mix,
                };
                // `output-sources-20261207` was subscribed to TALLY and ACTS,
                // and no change of an output sent it a line.
                (effect, Pushes::none())
            }
            Action::StreamingStopped => {
                if !xml::put_element(&mut self.xml, "streaming", "False") {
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
                if !xml::put_overlay(&mut self.xml, GT_STINGER_OVERLAY, Some(source)) {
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
                if !xml::set_attr(&mut self.xml, source, "state", "Running") {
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
                if xml::input_attr(&self.xml, source, "state").is_none()
                    || !xml::put_overlay(&mut self.xml, GT_STINGER_OVERLAY, None)
                    || !xml::set_attr(&mut self.xml, source, "state", "Paused")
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
        let buses = Buses::of(&self.xml);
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
            .filter_map(|channel| xml::overlay(&self.xml, channel))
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
    /// names, whose input numbers would move. Nor does any show what an
    /// output's row names once the input it shows is removed or takes
    /// another number: `output-sources-20261207` removes none. A removal
    /// renumbers every input the document lists after the removed one, and
    /// an earlier one too in a document that does not number its inputs 1,
    /// 2, 3 in order.
    pub(super) fn removal_gap(&self, number: u32) -> Option<&'static str> {
        // Whether the removal would remove an input or give it another
        // number. A removal the document cannot record names no numbers: it
        // gives no gap here and fails where it applies.
        let numbers = xml::renumbering(&self.xml, number);
        let moves = |input: &u32| {
            numbers
                .as_ref()
                .is_some_and(|numbers| numbers.get(input) != Some(input))
        };
        if self.volume_fades.keys().any(moves) {
            return Some("a fading input or one whose removal renumbers it");
        }
        let buses = Buses::of(&self.xml);
        let on_bus = self.bus_inputs().contains(&number);
        let captured = buses.program == Some(1)
            && number == 1
            && buses.preview == Some(2)
            && xml::inputs(&self.xml).len() == 2
            && !self.overlay_inputs().contains(&1);
        if on_bus && !captured {
            return Some("an input on Program, Preview or an overlay");
        }
        if xml::output_inputs(&self.xml).iter().any(moves) {
            return Some("an input an output shows or one whose removal renumbers it");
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
        xml::first_blank(&self.xml)
            .filter(|blank| xml::output_inputs(&self.xml).contains(blank))
            .map(|_| "replacing a Blank input an output shows")
    }

    /// Remove input `number` and renumber the inputs after it, and with
    /// them every bus, overlay channel and other input number the switcher
    /// holds, keeping at least [`MINIMUM_INPUTS`] listed with Blank
    /// placeholders. Report whether it could, and whether it moved a bus or
    /// overlay channel to a new number: `None`, changing nothing, for a
    /// document without the input, or with another input without a number.
    fn remove_input(&mut self, number: u32) -> Option<bool> {
        let numbers = xml::renumbering(&self.xml, number)?;
        let moved = self
            .bus_inputs()
            .iter()
            .any(|input| numbers.get(input).is_some_and(|new| new != input));
        if !xml::remove_input(&mut self.xml, number) {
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
        let listed = u32::try_from(xml::inputs(&self.xml).len()).unwrap_or(u32::MAX);
        // The inputs element held the removed input, so it holds these too.
        (listed.saturating_add(1)..=MINIMUM_INPUTS)
            .all(|number| {
                let blank = self.new_input(number, "Blank");
                xml::place_input(&mut self.xml, number, &blank)
            })
            .then_some(moved)
    }

    /// A new input element of type `kind` numbered `number`, titled after
    /// its type as vMix titles it, with a key the document does not use yet.
    fn new_input(&mut self, number: u32, kind: &str) -> String {
        let key = loop {
            self.next_input_id += 1;
            let candidate = xml::generated_key(self.next_input_id);
            if !self.xml.contains(&candidate) {
                break candidate;
            }
        };
        xml::input_element(&key, number, kind, kind)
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
        let list = xml::inputs(&saved);
        let kinds: Vec<_> = list
            .iter()
            .filter_map(|input| attr(input, "type"))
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
        if xml::outputs(&saved) != xml::outputs(&self.xml) {
            self.uncharacterised("OpenPreset of a project saved with other outputs");
            return None;
        }
        self.xml = saved;
        self.pending.clear();
        self.volume_fades.clear();
        self.cut_generation += 1;
        self.transitioning = None;
        self.gt_stinger = None;
        if colour_pair {
            return Some(self.uncaptured_pushes("OpenPreset of a Colour project"));
        }
        let mut events = vec!["ACTS OK Fullscreen 0".to_owned()];
        for input in &list {
            if let Some(number) = attr(input, "number") {
                events.push(format!("ACTS OK InputPlaying {number} 0"));
            }
        }
        for which in [MasterLevel::Volume, MasterLevel::Headphones] {
            if let Some(gain) = xml::master_attr(&self.xml, which.attribute())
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
        let list = xml::inputs(&self.xml);
        let highest = xml::highest_number(&list);
        let buses = Buses::of(&self.xml);
        let mut program: BTreeSet<u32> = buses.program.into_iter().collect();
        if let Some(incoming) = transitioning {
            program.insert(incoming);
        }
        for channel in 1..=OVERLAY_CHANNELS {
            if let Some(input) = xml::overlay(&self.xml, channel) {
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
        // title names.
        for input in &list {
            let Some(number) = attr(input, "number").and_then(|value| value.parse::<u32>().ok())
            else {
                continue;
            };
            if attr(input, "type").as_deref() != Some("Virtual") {
                continue;
            }
            let title = attr(input, "shortTitle");
            let source = list
                .iter()
                .find(|other| {
                    attr(other, "title") == title && attr(other, "type").as_deref() == Some("NDI")
                })
                .and_then(|other| attr(other, "number"))
                .and_then(|value| value.parse::<u32>().ok());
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
    fn a_virtual_input_shares_its_sources_tally() {
        let mut state = State::new(XML.to_owned());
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
        let mut state = State::new(source);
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
        assert!(state.xml.contains("<overlay number=\"9\" />"));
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
        let mut state = State::new(XML.to_owned());
        let action = Action::MasterLevel {
            which: MasterLevel::Headphones,
            level: 50.0,
        };
        console(&mut state, action);
        assert!(
            state
                .xml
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
        let mut state = State::new(XML.to_owned());
        let stale = state.next_cut_generation();
        state.next_cut_generation();
        let action = Action::Cut {
            input: 2,
            generation: stale,
        };
        console(&mut state, action);
        assert!(state.applied.is_empty());
        assert_eq!(xml::program(&state.xml), Some(1));
    }

    #[test]
    fn a_document_without_buses_records_none() {
        let xml = "<vmix><inputs /><streaming>True</streaming></vmix>\r\n";
        let mut state = State::new(xml.to_owned());
        assert_eq!(state.tally(), "");
        console(&mut state, Action::StreamingStopped);
        let effect = &state.applied[0];
        assert_eq!((effect.before_program, effect.before_preview), (None, None));
    }

    #[test]
    fn an_action_the_document_cannot_record_changes_nothing() {
        let xml = "<vmix><inputs><input key=\"a\" number=\"1\" type=\"Virtual\" title=\"A\" />\
            </inputs><overlays><overlay number=\"1\" /></overlays></vmix>\r\n";
        let mut state = State::new(xml.to_owned());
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
            Action::Rename {
                input: 2,
                title: "B".to_owned(),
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
        assert_eq!(state.xml, xml);
        assert!(state.applied.is_empty());
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            [
                "a Fade to Black change",
                "a Preview change",
                "a Program change",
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
        assert_eq!(xml::inputs(&two).len(), 2);
        let queued = [
            // Input 2 is on Preview: the take moves nothing.
            Action::Preview { input: 2 },
            // The document does not list input 3.
            Action::Preview { input: 3 },
            Action::TransitionStarted { input: 3 },
            Action::Output {
                kind: "output",
                number: 2,
                shown: Shown::Input(3),
            },
            Action::GtStinger {
                source: 3,
                phase: GtStingerPhase::Started,
                tally_pushes: 0,
            },
        ];
        let mut state = State::new(with_outputs());
        let steps = queued.into_iter().map(|action| (ms(5), action)).collect();
        state.queue_steps(steps, &EffectOrigin::Console, None);
        state.replace_document(two.clone());
        state.step_to(ms(10));
        assert_eq!(state.xml, two);
        assert!(state.applied.is_empty());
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
                "an output change",
            ]
            .map(|change| format!("{change} that the document cannot record"))
        );

        // The same output change applies once the document lists input 3.
        let mut state = State::new(with_outputs());
        console(
            &mut state,
            Action::Output {
                kind: "output",
                number: 2,
                shown: Shown::Input(3),
            },
        );
        assert_eq!(xml::output_inputs(&state.xml), [3]);
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn the_second_of_two_planned_previews_of_one_input_moves_nothing() {
        // Both were planned with input 2 on Preview, as two connections'
        // `PreviewInput` can be on a manual clock while the first reply is
        // still being written.
        let mut state = State::new(XML.to_owned());
        let previews = vec![
            (ms(5), Action::Preview { input: 1 }),
            (ms(5), Action::Preview { input: 1 }),
        ];
        state.queue_steps(previews, &EffectOrigin::Console, None);
        state.step_to(ms(10));
        assert_eq!(xml::preview(&state.xml), Some(1));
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
        let mut state = State::new(renumbered);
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
        assert_eq!(xml::program(&state.xml), Some(1));
        assert_eq!(xml::preview(&state.xml), Some(2));
        assert_eq!(xml::overlay(&state.xml, 9), Some(2));
        assert_eq!(state.stinger_gt_inputs.get(&1), Some(&2));
        assert_eq!(state.gt_stinger.map(|stinger| stinger.source), Some(2));
        assert_eq!(state.transitioning, Some(2));
        let held: Vec<_> = state
            .pending
            .iter()
            .map(|effect| effect.action.inputs())
            .collect();
        assert_eq!(
            held,
            [vec![2], vec![1, 2], vec![1], vec![5], vec![2], vec![]]
        );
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
            let mut state = State::new(XML.to_owned());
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
            assert_eq!(state.xml, XML);
            assert!(state.applied.is_empty());
            assert_eq!(state.uncharacterised_requests.len(), 1);
        }
    }

    #[test]
    fn an_output_change_records_its_row_and_pushes_nothing() {
        let mut state = State::new(with_outputs());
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
            Shown::Output,
            // `output2-output` in `output-sources-20261207`.
            Shown::Output,
        ] {
            console(&mut state, show(shown));
        }
        assert_eq!(state.xml, with_outputs());
        let row = |source: &str, input, mix| EffectKind::Output {
            output_type: "fullscreen".to_owned(),
            number: 2,
            source: source.to_owned(),
            input,
            mix,
        };
        let kinds: Vec<_> = state
            .applied
            .iter()
            .map(|effect| effect.kind.clone())
            .collect();
        assert_eq!(
            kinds,
            [
                row("Input", Some(3), None),
                row("Mix", None, Some(1)),
                row("Replay", None, None),
                row("Output", None, None),
            ]
        );
        assert!(
            receiver.try_recv().is_err(),
            "an output change pushes nothing"
        );
        assert!(state.uncharacterised_requests.is_empty());
    }

    /// What [`State::removal_gap`] calls a removal that would remove an
    /// input an output shows or give it another number.
    const SHOWN: &str = "an input an output shows or one whose removal renumbers it";

    /// Route output 3 to `input`.
    fn route(input: u32) -> Action {
        Action::Output {
            kind: "output",
            number: 3,
            shown: Shown::Input(input),
        }
    }

    #[test]
    fn a_removal_that_removes_or_renumbers_an_input_an_output_shows_changes_nothing() {
        // Program and Preview on input 1, and output 3 showing input 3.
        let xml = with_outputs().replace("<preview>2</preview>", "<preview>1</preview>");
        let mut state = State::new(xml);
        console(&mut state, route(3));
        let shown = state.xml.clone();
        // Input 3 itself, and input 2, whose removal would number it 2.
        for input in [2, 3] {
            assert_eq!(state.removal_gap(input), Some(SHOWN), "input {input}");
            console(&mut state, Action::Remove { input });
        }
        assert_eq!(state.xml, shown);
        assert_eq!(state.applied.len(), 1);
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(recorded, [format!("RemoveInput of {SHOWN}")]);

        // An input after the one the output shows is removed as any other.
        console(&mut state, route(2));
        assert_eq!(state.removal_gap(3), None);
        console(&mut state, Action::Remove { input: 3 });
        assert_eq!(xml::inputs(&state.xml).len(), 2);
        assert_eq!(xml::output_inputs(&state.xml), [2]);
        assert_eq!(state.uncharacterised_requests.len(), 1);
    }

    #[test]
    fn a_removal_renumbers_an_earlier_input_of_a_document_not_numbered_in_order() {
        // A hand-written document numbers its inputs 1, 3, 5 and 7, and a
        // removal numbers the three it leaves 1, 2 and 3. Program and
        // Preview are on input 1, and output 3 shows input 3.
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
             <preview>1</preview><active>1</active></vmix>\r\n",
            xml::OUTPUTS
        );
        let numbers = |state: &State| -> Vec<String> {
            xml::inputs(&state.xml)
                .iter()
                .filter_map(|input| xml::attr(input, "number"))
                .collect()
        };
        let mut state = State::new(xml);
        console(&mut state, route(3));
        let shown = state.xml.clone();
        // Removing input 3 removes what the output shows, and removing
        // input 5 or 7, both after it, would number it 2.
        for input in [3, 5, 7] {
            assert_eq!(state.removal_gap(input), Some(SHOWN), "input {input}");
            console(&mut state, Action::Remove { input });
        }
        assert_eq!(state.xml, shown);
        assert_eq!(numbers(&state), ["1", "3", "5", "7"]);
        assert_eq!(state.applied.len(), 1);
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(recorded, [format!("RemoveInput of {SHOWN}")]);

        // Input 1 keeps its number whichever other input is removed.
        console(&mut state, route(1));
        assert_eq!(state.removal_gap(7), None);
        console(&mut state, Action::Remove { input: 7 });
        assert_eq!(numbers(&state), ["1", "2", "3"]);
        assert_eq!(xml::output_inputs(&state.xml), [1]);
        assert_eq!(state.uncharacterised_requests.len(), 1);
    }

    #[test]
    fn an_added_input_does_not_replace_a_blank_input_an_output_shows() {
        // Input 2, on Preview, is the first Blank input.
        let xml =
            with_outputs().replace("number=\"2\" type=\"NDI\"", "number=\"2\" type=\"Blank\"");
        let kind = |state: &State, input| xml::input_attr(&state.xml, input, "type");
        let mut state = State::new(xml);
        assert_eq!(kind(&state, 2).as_deref(), Some("Blank"));
        assert_eq!(state.addition_gap(), None);
        console(&mut state, route(2));
        let shown = state.xml.clone();
        assert_eq!(
            state.addition_gap(),
            Some("replacing a Blank input an output shows")
        );
        console(&mut state, Action::AddColour);
        assert_eq!(state.xml, shown);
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
        assert_eq!(xml::inputs(&state.xml).len(), 3);
        assert_eq!(xml::output_inputs(&state.xml), [1]);
        // Without a Blank input the new one follows the last, whatever the
        // outputs show.
        console(&mut state, route(2));
        assert_eq!(state.addition_gap(), None);
        console(&mut state, Action::AddColour);
        assert_eq!(kind(&state, 4).as_deref(), Some("Colour"));
        assert_eq!(xml::output_inputs(&state.xml), [2]);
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
        let mut state = State::new(xml.to_owned());
        let path = || "saved".to_owned();
        let show = |shown| Action::Output {
            kind: "output",
            number: 2,
            shown,
        };
        console(&mut state, Action::SavePreset { path: path() });
        console(&mut state, show(Shown::Preview));
        let shown = state.xml.clone();
        console(&mut state, Action::OpenPreset { path: path() });
        assert_eq!(state.xml, shown);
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

    fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }
}
