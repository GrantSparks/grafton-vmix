//! FUNCTION commands: the reply vMix gives each one, and the effects it
//! queues on the switcher's clock.
//!
//! A function's name is read once, by [`Modelled::parse`], into the closed
//! set of modelled functions; a name it does not read is recorded as
//! uncharacterised. [`plan`] is the table of modelled functions: one arm per
//! function or family decides, from the request and the switcher, what
//! happens and when. Beside it, [`Modelled::parameters`] declares the
//! parameters the captures send with each, and a request with any other, a
//! query part that is not `Key=Value` or a repeated parameter is recorded
//! before its arm runs. Both match every [`Modelled`] function, so a
//! function cannot be added without its parameters and its arm. Every
//! request either performs captured behaviour, is ignored or rejected as a
//! capture shows vMix doing, or is recorded as uncharacterised. Capture
//! directories named here are under `tests/corpus/29.0.0.47/`.

use std::{collections::BTreeMap, fmt, str::FromStr, time::Duration};

use super::{
    clock::Step,
    command::Function,
    fade,
    records::{EffectOrigin, GtStingerPhase},
    switcher::{self, Action, AudioEvent, MasterLevel, State, Swap, Target},
    timing::{
        CUT_DELAY, GT_STINGER_ON_AIR, GT_STINGER_PLAYING, GT_STINGER_RUNNING, GT_STINGER_STOP,
        GT_STINGER_SWAP, OVERLAY_OUT_DELAY, SOLO_ALL_OFF_DELAY, STINGER_DURATION,
        UNCONFIGURED_STREAMING_DELAY, UNTIMED_TRANSITION_DURATION,
        UnconfiguredStreamingNotification,
    },
    xml::{self, Bus, Named, OutputRow, Served, Shown},
};

/// The reply to a FUNCTION vMix accepted. vMix gives it to functions it does
/// not know too (`unknown-function` in `drive-20261123-corrected`).
pub(super) const COMPLETED: &str = "FUNCTION OK Completed\r\n";

/// The reply to a FUNCTION whose parameters vMix rejected: the
/// `volume-fade-invalid` scenario of `drive-20261123-corrected`, and the
/// decimal levels of the restoration commands in `drive-20261123`.
const INVALID_PARAMETERS: &str = "FUNCTION ER Invalid Parameters.\r\n";

/// The reply to a `SetOutput…` function sent without a `Value`: with no
/// query in the `output2-value-missing` scenario of
/// `output-sources-20261207`, and with `Input=1` or `Mix=1` alone in
/// `output2-value-missing-with-input` and `output2-value-missing-with-mix`
/// of `output-parameters-20261208`.
const OBJECT_REFERENCE: &str =
    "FUNCTION ER Object reference not set to an instance of an object.\r\n";

/// The reply to `SetOutput2 Value=Mix&Mix=2147483647`, the largest `i32`
/// (`output2-mix-largest` in `output-parameters-20261208`).
const OVERFLOW: &str = "FUNCTION ER Arithmetic operation resulted in an overflow.\r\n";

/// The audio buses a FUNCTION's `Value` names by letter.
const AUDIO_BUSES: std::ops::RangeInclusive<char> = 'A'..='G';

/// The title of the synthetic GT title fixture, `media-title-setup-20261123`.
/// Only its configured stinger is characterised.
const GT_FIXTURE_TITLE: &str = "disposable-vmix-fixture.gtzip";

// TALLY pushes before the ACTS event of an overlay change, by request, in
// `events-20261123`.

/// `OverlayInputNIn`: the `overlay-in` scenario.
const OVERLAY_IN_TALLY_PUSHES: u8 = 3;

/// `OverlayInputN` putting an input on an empty channel: the
/// `overlay-toggle` scenario.
const OVERLAY_TOGGLE_IN_TALLY_PUSHES: u8 = 2;

/// Any request that clears a channel: the `overlay-out` and `overlay-toggle`
/// scenarios.
const OVERLAY_OUT_TALLY_PUSHES: u8 = 1;

// TALLY pushes in the phases of a configured GT stinger, in the traces
// `media-title-stinger-20261123`, `media-title-stinger-repeat-20261123` and
// `media-stinger-target-20261123`.

/// When it starts with its target already on Preview.
const GT_START_TALLY_PUSHES: u8 = 3;

/// When it starts by staging its target on Preview
/// (`media-stinger-target-20261123`).
const GT_START_STAGED_TALLY_PUSHES: u8 = 2;

/// Before `ACTS OK InputPlaying <source> 0` when its source stops.
const GT_STOP_TALLY_PUSHES: u8 = 2;

/// A function [`plan`] models, as [`Modelled::parse`] reads it from its
/// name: one variant for each function or family, carrying what the name
/// encodes. [`plan`] and [`Modelled::parameters`] match every variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Modelled {
    /// `PreviewInput`.
    PreviewInput,
    /// `ActiveInput`.
    ActiveInput,
    /// `CutDirect`.
    CutDirect,
    /// `Cut`.
    Cut,
    /// A transition named by its effect, such as `Fade`.
    Effect(TransitionEffect),
    /// `Transition1` to `Transition4`: a transition button.
    TransitionButton(Slot),
    /// `Stinger1` to `Stinger4`.
    Stinger(Slot),
    /// `OverlayInput1` to `OverlayInput8`, each alone or followed by `In`,
    /// `Out` or `Off`: what it does to which channel.
    Overlay {
        channel: Channel,
        operation: OverlayOperation,
    },
    /// `OverlayInputAllOff`.
    OverlayAllOff,
    /// `SetOutput2`, `SetOutput3`, `SetOutput4`, `SetOutputExternal2`,
    /// `SetOutputFullscreen` and `SetOutputFullscreen2`: the output each
    /// sets.
    Output(OutputSlot),
    /// `SetVolumeFade`.
    SetVolumeFade,
    /// `SoloAllOff`.
    SoloAllOff,
    /// The other audio functions, which [`audio`] performs.
    Audio(AudioFunction),
    /// `PTZMoveToVirtualInputPosition`.
    PtzMoveToVirtualInputPosition,
    /// `AddInput`.
    AddInput,
    /// `CreateVirtualInput`.
    CreateVirtualInput,
    /// `SetInputName`.
    SetInputName,
    /// `RemoveInput`.
    RemoveInput,
    /// `SetText`.
    SetText,
    /// `SetStingerGTInput1`: the GT input of stinger slot 1.
    SetStingerGtInput1,
    /// `SavePreset`.
    SavePreset,
    /// `OpenPreset`.
    OpenPreset,
    /// `FadeToBlack`.
    FadeToBlack,
    /// `StartStreaming`.
    StartStreaming,
    /// `StopStreaming`.
    StopStreaming,
}

impl Modelled {
    /// The function `name` names, matched exactly, case included; `None`
    /// for one [`plan`] does not model. This is the only place a name is
    /// read. The number in the name of a family's function is a
    /// [plain number](number), as every captured one is: a slot or a
    /// channel spelt otherwise, or out of its family's range, names no
    /// modelled function.
    fn parse(name: &str) -> Option<Self> {
        let modelled = match name {
            "PreviewInput" => Self::PreviewInput,
            "ActiveInput" => Self::ActiveInput,
            "CutDirect" => Self::CutDirect,
            "Cut" => Self::Cut,
            "Fade" => Self::Effect(TransitionEffect::Fade),
            "Merge" => Self::Effect(TransitionEffect::Merge),
            "Zoom" => Self::Effect(TransitionEffect::Zoom),
            "Wipe" => Self::Effect(TransitionEffect::Wipe),
            "Slide" => Self::Effect(TransitionEffect::Slide),
            "OverlayInputAllOff" => Self::OverlayAllOff,
            "SetOutput2" | "SetOutputExternal2" => Self::Output(OutputSlot::Output2),
            "SetOutput3" => Self::Output(OutputSlot::Output3),
            "SetOutput4" => Self::Output(OutputSlot::Output4),
            "SetOutputFullscreen" => Self::Output(OutputSlot::Fullscreen),
            "SetOutputFullscreen2" => Self::Output(OutputSlot::Fullscreen2),
            "SetVolumeFade" => Self::SetVolumeFade,
            "SoloAllOff" => Self::SoloAllOff,
            "SetVolume" => Self::Audio(AudioFunction::SetVolume),
            "SetMasterVolume" => Self::Audio(AudioFunction::SetMasterVolume),
            "SetHeadphonesVolume" => Self::Audio(AudioFunction::SetHeadphonesVolume),
            "AudioOn" => Self::Audio(AudioFunction::Audio(Switch::On)),
            "AudioOff" => Self::Audio(AudioFunction::Audio(Switch::Off)),
            "Audio" => Self::Audio(AudioFunction::Audio(Switch::Toggle)),
            "SoloOn" => Self::Audio(AudioFunction::Solo(Switch::On)),
            "SoloOff" => Self::Audio(AudioFunction::Solo(Switch::Off)),
            "Solo" => Self::Audio(AudioFunction::Solo(Switch::Toggle)),
            "SoloPFL" => Self::Audio(AudioFunction::SoloPfl),
            "MasterAudioOn" => Self::Audio(AudioFunction::MasterAudio(Switch::On)),
            "MasterAudioOff" => Self::Audio(AudioFunction::MasterAudio(Switch::Off)),
            "MasterAudio" => Self::Audio(AudioFunction::MasterAudio(Switch::Toggle)),
            "AudioBusOn" => Self::Audio(AudioFunction::AudioBusOn),
            "AudioBus" => Self::Audio(AudioFunction::AudioBus),
            "PTZMoveToVirtualInputPosition" => Self::PtzMoveToVirtualInputPosition,
            "AddInput" => Self::AddInput,
            "CreateVirtualInput" => Self::CreateVirtualInput,
            "SetInputName" => Self::SetInputName,
            "RemoveInput" => Self::RemoveInput,
            "SetText" => Self::SetText,
            "SetStingerGTInput1" => Self::SetStingerGtInput1,
            "SavePreset" => Self::SavePreset,
            "OpenPreset" => Self::OpenPreset,
            "FadeToBlack" => Self::FadeToBlack,
            "StartStreaming" => Self::StartStreaming,
            "StopStreaming" => Self::StopStreaming,
            _ => {
                if let Some(slot) = name.strip_prefix("Stinger") {
                    return number(slot).and_then(Slot::numbered).map(Self::Stinger);
                }
                if let Some(slot) = name.strip_prefix("Transition") {
                    return number(slot)
                        .and_then(Slot::numbered)
                        .map(Self::TransitionButton);
                }
                // `OverlayInput1In` names channel 1 and `In`.
                let suffix = name.strip_prefix("OverlayInput")?;
                let digits = suffix
                    .find(|character: char| !character.is_ascii_digit())
                    .unwrap_or(suffix.len());
                let (channel, operation) = suffix.split_at(digits);
                let operation = match operation {
                    "" => OverlayOperation::Toggle,
                    "In" => OverlayOperation::In,
                    "Out" => OverlayOperation::Out,
                    "Off" => OverlayOperation::Off,
                    _ => return None,
                };
                let channel = number(channel).and_then(Channel::numbered)?;
                Self::Overlay { channel, operation }
            }
        };
        Some(modelled)
    }

    /// The parameters the captures send with the function, the only keys a
    /// request for it may use, in the order the record of a request with
    /// another key lists them. `tests/sim_conformance.rs` checks every
    /// captured FUNCTION against these lists.
    fn parameters(self) -> &'static [Param] {
        match self {
            // The named transitions, and `Transition2 Input=3&Duration=2000`
            // in `slot-ignores-parameters` of `drive-20261123-corrected`,
            // whose button ignores both.
            Self::Effect(_) | Self::TransitionButton(_) => &[Param::Input, Param::Duration],
            // `Mix` in `main-mix` and `missing-mix` of `edges-20261123`, and
            // in `preview-input-mix` and `active-input-mix` of
            // `bus-inputs-20261208`.
            Self::PreviewInput | Self::ActiveInput => &[Param::Input, Param::Mix],
            // `OverlayInput1 Input=5` and `OverlayInput1In Input=5` in
            // `events-20261123`; `OverlayInput1Out` and `OverlayInput1Off`
            // alone.
            Self::Overlay {
                operation: OverlayOperation::Toggle | OverlayOperation::In,
                ..
            } => &[Param::Input],
            Self::Overlay {
                operation: OverlayOperation::Out | OverlayOperation::Off,
                ..
            } => &[],
            // `Value` in every scenario of `output-sources-20261207` and
            // `output-parameters-20261208`, `Input` in those named
            // `…-input…` and `Mix` in those named `output2-mix-…`.
            Self::Output(_) => &[Param::Value, Param::Input, Param::Mix],
            Self::Stinger(_)
            | Self::CreateVirtualInput
            | Self::CutDirect
            | Self::Cut
            | Self::PtzMoveToVirtualInputPosition
            | Self::RemoveInput
            | Self::SetStingerGtInput1 => &[Param::Input],
            Self::SetInputName => &[Param::Input, Param::Value],
            // `Duration` in `volume-fade-invalid`, which vMix rejected.
            Self::SetVolumeFade => &[Param::Input, Param::Value, Param::Duration],
            Self::SetText => &[Param::Input, Param::SelectedName, Param::Value],
            Self::AddInput | Self::SavePreset | Self::OpenPreset => &[Param::Value],
            Self::OverlayAllOff
            | Self::SoloAllOff
            | Self::FadeToBlack
            | Self::StartStreaming
            | Self::StopStreaming => &[],
            Self::Audio(function) => function.parameters(),
        }
    }
}

/// The effect a transition function names: `Fade`, `Merge`, `Zoom`, `Wipe`
/// or `Slide`, each captured with `Input` in `drive-20261123-corrected`
/// (with `Duration`) and `contracts-switching-20261206` (without
/// `Duration`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransitionEffect {
    /// `Fade`.
    Fade,
    /// `Merge`.
    Merge,
    /// `Zoom`.
    Zoom,
    /// `Wipe`.
    Wipe,
    /// `Slide`.
    Slide,
}

/// A stinger or transition button slot, as `Stinger2` and `Transition2`
/// name slot 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// Slot 1.
    One = 1,
    /// Slot 2.
    Two = 2,
    /// Slot 3.
    Three = 3,
    /// Slot 4.
    Four = 4,
}

impl Slot {
    /// Every slot, in number order.
    const ALL: [Self; 4] = [Self::One, Self::Two, Self::Three, Self::Four];

    /// The slot numbered `number`.
    fn numbered(number: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|slot| slot.number() == number)
    }

    /// The slot's number.
    fn number(self) -> u32 {
        self as u32
    }
}

/// An overlay channel of the modelled `OverlayInput` functions,
/// `OverlayInput1` to `OverlayInput8`: the functions the client's catalogue
/// names. The captures exercise channel 1. The documents list sixteen
/// channels, but no function of channels 9 to 16 is modelled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channel {
    /// Channel 1.
    One = 1,
    /// Channel 2.
    Two = 2,
    /// Channel 3.
    Three = 3,
    /// Channel 4.
    Four = 4,
    /// Channel 5.
    Five = 5,
    /// Channel 6.
    Six = 6,
    /// Channel 7.
    Seven = 7,
    /// Channel 8.
    Eight = 8,
}

impl Channel {
    /// Every channel, in number order.
    const ALL: [Self; 8] = [
        Self::One,
        Self::Two,
        Self::Three,
        Self::Four,
        Self::Five,
        Self::Six,
        Self::Seven,
        Self::Eight,
    ];

    /// The channel numbered `number`.
    fn numbered(number: u32) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|channel| channel.number() == number)
    }

    /// The channel's number.
    fn number(self) -> u32 {
        self as u32
    }
}

/// What an `OverlayInput` function of one channel does, named after the
/// channel's number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverlayOperation {
    /// Nothing follows the number, as in `OverlayInput1`: a toggle.
    Toggle,
    /// `In`.
    In,
    /// `Out`.
    Out,
    /// `Off`.
    Off,
}

/// The output a `SetOutput…` function sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputSlot {
    /// Output 2: `SetOutput2` and `SetOutputExternal2`.
    Output2,
    /// Output 3: `SetOutput3`.
    Output3,
    /// Output 4: `SetOutput4`.
    Output4,
    /// The fullscreen output: `SetOutputFullscreen`.
    Fullscreen,
    /// The second fullscreen output: `SetOutputFullscreen2`.
    Fullscreen2,
}

impl OutputSlot {
    /// The `type` and `number` of the output's row in the document's
    /// `<outputs>`. Each of the six functions changed that row, and no
    /// other, in its `…-preview` and `…-input` scenarios of
    /// `output-sources-20261207`: `SetOutputExternal2` the row `SetOutput2`
    /// changes.
    fn row(self) -> (&'static str, u32) {
        match self {
            Self::Output2 => ("output", 2),
            Self::Output3 => ("output", 3),
            Self::Output4 => ("output", 4),
            Self::Fullscreen => ("fullscreen", 1),
            Self::Fullscreen2 => ("fullscreen", 2),
        }
    }
}

/// The audio functions [`audio`] performs: every modelled one but
/// `SetVolumeFade` and `SoloAllOff`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AudioFunction {
    /// `SetVolume`.
    SetVolume,
    /// `SetMasterVolume`.
    SetMasterVolume,
    /// `SetHeadphonesVolume`.
    SetHeadphonesVolume,
    /// `AudioOn`, `AudioOff` and `Audio`: an input's audio, on when the
    /// input is not muted.
    Audio(Switch),
    /// `SoloOn`, `SoloOff` and `Solo`: an input's solo.
    Solo(Switch),
    /// `SoloPFL`.
    SoloPfl,
    /// `MasterAudioOn`, `MasterAudioOff` and `MasterAudio`: the master
    /// bus's audio, on when the bus is not muted.
    MasterAudio(Switch),
    /// `AudioBusOn`.
    AudioBusOn,
    /// `AudioBus`.
    AudioBus,
}

impl AudioFunction {
    /// The parameters the captures send with the function: see
    /// [`Modelled::parameters`].
    fn parameters(self) -> &'static [Param] {
        match self {
            Self::SetVolume | Self::AudioBusOn | Self::AudioBus => &[Param::Input, Param::Value],
            Self::Audio(_) | Self::Solo(_) | Self::SoloPfl => &[Param::Input],
            Self::SetMasterVolume | Self::SetHeadphonesVolume => &[Param::Value],
            Self::MasterAudio(_) => &[],
        }
    }
}

/// What an audio function that switches something does: its name ends in
/// `On` or `Off`, or in neither for a toggle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Switch {
    /// `…On`.
    On,
    /// `…Off`.
    Off,
    /// Neither: a toggle.
    Toggle,
}

impl Switch {
    /// The state `On` and `Off` set, on or off; `None` for a toggle, which
    /// turns over the state it finds.
    fn set(self) -> Option<bool> {
        match self {
            Self::On => Some(true),
            Self::Off => Some(false),
            Self::Toggle => None,
        }
    }
}

/// A parameter of a modelled function's request: every key
/// [`Modelled::parameters`] declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Param {
    /// `Input`: the input the request acts on ([`InputParameter`]).
    Input,
    /// `Value`.
    Value,
    /// `Duration`.
    Duration,
    /// `Mix`.
    Mix,
    /// `SelectedName`: the field of a title `SetText` sets.
    SelectedName,
}

impl Param {
    /// The key as a query writes it, matched exactly, case included.
    fn as_str(self) -> &'static str {
        match self {
            Self::Input => "Input",
            Self::Value => "Value",
            Self::Duration => "Duration",
            Self::Mix => "Mix",
            Self::SelectedName => "SelectedName",
        }
    }
}

impl fmt::Display for Param {
    /// The key as a query writes it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A FUNCTION's name, as received, and its decoded query parameters.
struct Request<'a> {
    name: &'a str,
    parameters: BTreeMap<Param, String>,
}

impl<'a> Request<'a> {
    /// The name of `function` and its query's `&`-separated `Key=Value`
    /// parameters, their values decoded as vMix decodes them: `+` is a
    /// space, then `%XX` escapes. `keys` are the parameters the captures
    /// send with the function.
    ///
    /// Every captured query has that shape, its keys among its function's,
    /// matched exactly, case included, and none repeated. Any other query is
    /// the outcome of a request no capture characterises, described by the
    /// first of these it has: a part that is not `Key=Value`, a key not
    /// among `keys`, a repeated key.
    fn parse(function: Function<'a>, keys: &[Param]) -> Result<Self, Outcome> {
        let name = function.name;
        let parts = if function.query.is_empty() {
            Vec::new()
        } else {
            function
                .query
                .split('&')
                .map(|part| part.split_once('=').filter(|(key, _)| !key.is_empty()))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| {
                    Outcome::Uncharacterised(format!(
                        "{name} with a query part that is not Key=Value"
                    ))
                })?
        };
        let parts = parts
            .into_iter()
            .map(|(key, value)| {
                let key = keys.iter().copied().find(|param| param.as_str() == key)?;
                Some((key, value))
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| other_parameters(name, keys))?;
        let mut parameters = BTreeMap::new();
        for (key, value) in parts {
            if parameters
                .insert(key, percent_decode(&value.replace('+', " ")))
                .is_some()
            {
                return Err(Outcome::Uncharacterised(format!(
                    "{name} with a repeated parameter"
                )));
            }
        }
        Ok(Self { name, parameters })
    }

    /// The decoded value of parameter `key`.
    fn get(&self, key: Param) -> Option<&str> {
        self.parameters.get(&key).map(String::as_str)
    }

    /// The decoded value of parameter `key`, or the outcome of a request
    /// without it.
    fn required(&self, key: Param) -> Result<&str, Outcome> {
        self.get(key)
            .ok_or_else(|| Outcome::Uncharacterised(format!("{} without {key}", self.name)))
    }
}

/// Decode `%XX` escapes, leaving a `%` without two hex digits as it is, and
/// replace invalid UTF-8 in the result.
fn percent_decode(text: &str) -> String {
    fn hex(byte: Option<&u8>) -> Option<u8> {
        char::from(*byte?)
            .to_digit(16)
            .and_then(|digit| u8::try_from(digit).ok())
    }
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%'
            && let (Some(high), Some(low)) = (hex(bytes.get(index + 1)), hex(bytes.get(index + 2)))
        {
            decoded.push(high * 16 + low);
            index += 3;
            continue;
        }
        decoded.push(byte);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// What the simulator does with one FUNCTION.
enum Outcome {
    /// Apply each action of `now`, whose pushes precede the reply, then
    /// acknowledge, then apply each action of `later` its delay after the
    /// acknowledgment.
    Perform { now: Vec<Action>, later: Vec<Step> },
    /// Acknowledge and change nothing, as a capture shows vMix doing. Each
    /// use cites its capture.
    Ignore,
    /// Reply with a captured rejection and change nothing.
    Reject(&'static str),
    /// Acknowledge as vMix acknowledges an unknown function, change nothing,
    /// and record the request, described without its values, as
    /// uncharacterised.
    Uncharacterised(String),
}

impl Outcome {
    /// Perform one action `delay` after the acknowledgment.
    fn after(delay: Duration, action: Action) -> Self {
        Self::later(vec![(delay, action)])
    }

    /// Perform each step its delay after the acknowledgment.
    fn later(later: Vec<Step>) -> Self {
        Self::Perform {
            now: Vec::new(),
            later,
        }
    }

    /// Perform `action` before the acknowledgment, so that its pushes
    /// precede the reply.
    fn now(action: Action) -> Self {
        Self::Perform {
            now: vec![action],
            later: Vec::new(),
        }
    }
}

/// How a request names an input: see [`Served::named`].
enum InputParameter {
    /// It has no `Input` parameter.
    Missing,
    /// Its `Input` reads as 0, which is Preview: the input Preview holds,
    /// if it holds one.
    Preview(Option<u32>),
    /// Its `Input` reads as -1, which is Program: the input Program holds,
    /// if it holds one.
    Program(Option<u32>),
    /// Its `Input` names no input the document lists: it is empty, a number
    /// no input has, a key no input has, or a text that is no input's title
    /// or short title.
    Unknown,
    /// Its `Input` names this input, by number, key, title or short title.
    Found(u32),
}

impl InputParameter {
    /// The input `request` names in `document`.
    fn of(document: &Served, request: &Request<'_>) -> Self {
        match request.get(Param::Input).map(|value| document.named(value)) {
            None => Self::Missing,
            Some(Some(Named::Preview)) => Self::Preview(document.preview()),
            Some(Some(Named::Program)) => Self::Program(document.program()),
            Some(Some(Named::Input(input))) => Self::Found(input),
            Some(None) => Self::Unknown,
        }
    }

    /// The input, or the outcome of a request whose input the captures do
    /// not characterise. Every captured document has an input on Program
    /// and one on Preview.
    fn required(self, name: &str) -> Result<u32, Outcome> {
        let gap = match self {
            Self::Found(input) | Self::Preview(Some(input)) | Self::Program(Some(input)) => {
                return Ok(input);
            }
            Self::Missing => "without Input",
            Self::Preview(None) => "of the input on Preview without Preview",
            Self::Program(None) => "of the input on Program without Program",
            Self::Unknown => "with an Input that names no input",
        };
        Err(Outcome::Uncharacterised(format!("{name} {gap}")))
    }

    /// The input a `name` request acts on in `document`, for the
    /// functions `bus-inputs-20261208` sent without `Input` and with one
    /// that names no input: `SetVolume`, `PreviewInput`, `CutDirect`,
    /// `ActiveInput`, `AudioOn` and `OverlayInput1In`. Without `Input` each
    /// acted on the input on Preview (the scenarios named `…-input-missing`),
    /// and with an empty `Input` or the number of no input each was
    /// acknowledged, changed nothing and pushed nothing (`…-input-empty`,
    /// `…-input-unlisted`): `None` here.
    fn or_preview(self, document: &Served, name: &str) -> Result<Option<u32>, Outcome> {
        match self {
            Self::Missing => document.preview().map(Some).ok_or_else(|| {
                Outcome::Uncharacterised(format!("{name} without Input or Preview"))
            }),
            Self::Unknown => Ok(None),
            input => input.required(name).map(Some),
        }
    }
}

/// How vMix reads a fader level parameter, 0 to 100.
enum Level {
    /// A [plain number](number) from 0 to 100. The captures set 50 and 100.
    Whole(f64),
    /// A decimal such as `100.00000000`, a plain number, a point and
    /// digits, which vMix rejected with [`INVALID_PARAMETERS`] in the
    /// restoration commands of `drive-20261123` while it accepted `100`.
    Decimal,
    /// Anything else, which no capture characterises.
    Other,
}

impl Level {
    /// Read `value`.
    fn parse(value: Option<&str>) -> Self {
        let digits =
            |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        let Some(value) = value else {
            return Self::Other;
        };
        match value.split_once('.') {
            None => number::<u8>(value)
                .filter(|level| *level <= 100)
                .map_or(Self::Other, |level| Self::Whole(f64::from(level))),
            Some((whole, fraction)) if number::<u64>(whole).is_some() && digits(fraction) => {
                Self::Decimal
            }
            Some(_) => Self::Other,
        }
    }

    /// The level, or the outcome of a request whose level is rejected or
    /// not characterised.
    fn required(self, name: &str) -> Result<f64, Outcome> {
        match self {
            Self::Whole(level) => Ok(level),
            Self::Decimal => Err(Outcome::Reject(INVALID_PARAMETERS)),
            Self::Other => Err(Outcome::Uncharacterised(format!(
                "{name} with a Value other than a plain number from 0 to 100"
            ))),
        }
    }
}

/// Prepare a FUNCTION that names `function`, or no function when `None`:
/// apply the effects whose pushes precede its reply, queue the rest on the
/// switcher's clock, record it when the captures do not characterise it,
/// and return the reply vMix gives it.
pub(super) fn prepare(
    state: &mut State,
    function: Option<Function<'_>>,
    origin: &EffectOrigin,
) -> &'static str {
    let outcome = match function {
        Some(function) => plan(state, function),
        // Every captured FUNCTION names its function a single space after
        // the keyword.
        None => Outcome::Uncharacterised("FUNCTION without a name after a single space".to_owned()),
    };
    match outcome {
        Outcome::Perform { now, later } => {
            for action in now {
                state.apply(action, origin.clone(), None);
            }
            state.queue_steps(later, origin, None);
            COMPLETED
        }
        Outcome::Ignore => COMPLETED,
        Outcome::Reject(reply) => reply,
        Outcome::Uncharacterised(request) => {
            state.uncharacterised(request);
            COMPLETED
        }
    }
}

/// What `function` does on `state`, with the delay of each effect.
fn plan(state: &mut State, function: Function<'_>) -> Outcome {
    // A function no capture sent is recorded by name, whatever its query.
    let Some(modelled) = Modelled::parse(function.name) else {
        return Outcome::Uncharacterised(function.name.to_owned());
    };
    let request = match Request::parse(function, modelled.parameters()) {
        Ok(request) => request,
        Err(outcome) => return outcome,
    };
    let request = &request;
    let name = request.name;
    let target = match modelled {
        Modelled::Overlay { channel, .. } => Some(Target::Overlay(channel.number())),
        Modelled::OverlayAllOff => Some(Target::AnyOverlay),
        Modelled::SoloAllOff => Some(Target::AnySolo),
        Modelled::FadeToBlack => Some(Target::FadeToBlack),
        Modelled::StartStreaming | Modelled::StopStreaming => Some(Target::Streaming),
        _ => None,
    };
    if let Some(gap) = target.and_then(|target| state.queued_change(target, name)) {
        return Outcome::Uncharacterised(gap);
    }
    let input = InputParameter::of(state.document(), request);
    let result = match modelled {
        Modelled::PreviewInput => take(state, request, input, Bus::Preview),
        Modelled::ActiveInput => take(state, request, input, Bus::Program),
        Modelled::CutDirect => input.or_preview(state.document(), name).and_then(|input| {
            // `cut-direct-input-empty` and `cut-direct-input-unlisted` in
            // `bus-inputs-20261208`.
            let Some(input) = input else {
                return Ok(Outcome::Ignore);
            };
            if Some(input) == state.document().program() {
                // The second command of `pipeline-current-drop` in
                // `events-20261123` names the input still on Program, and so
                // does `cut-direct-input-minus-one` in `bus-inputs-20261208`.
                return Ok(Outcome::Ignore);
            }
            if !state.document().has_element("active") {
                return Err(Outcome::Uncharacterised(format!(
                    "{name} without an active element"
                )));
            }
            // Every captured document has an input on Program.
            if state.document().program().is_none() {
                return Err(Outcome::Uncharacterised(format!("{name} without Program")));
            }
            let generation = state.next_cut_generation();
            Ok(Outcome::after(CUT_DELAY, Action::Cut { input, generation }))
        }),
        Modelled::Cut => cut(state, request, input),
        Modelled::Effect(effect) => Ok(named_transition(state, request, effect, input)),
        Modelled::TransitionButton(slot) => Ok(transition_button(state, name, slot)),
        Modelled::Stinger(slot) => Ok(stinger(state, request, slot, input)),
        Modelled::Overlay { channel, operation } => {
            Ok(overlay(state, request, channel, operation, input))
        }
        // `all-overlays-off` in `events-20261123`, and `overlay` in
        // `xml-pushes-20261208`, where every channel is clear at the reply.
        Modelled::OverlayAllOff => Ok(Outcome::after(Duration::ZERO, Action::ClearOverlays)),
        Modelled::Output(slot) => Ok(output(state.document(), request, slot, input)),
        Modelled::SetVolumeFade => volume_fade(state, request, input),
        Modelled::SoloAllOff => solo_all_off(state, name),
        Modelled::Audio(function) => audio(state, request, function, input),
        // `gaps-20261206` and `contracts-ptz-20261206` show an acknowledgment
        // with no XML change or pushes. The latter independently confirms
        // camera movement and return. This simulator models the TCP side.
        Modelled::PtzMoveToVirtualInputPosition => input.required(name).and_then(|input| {
            if is_virtual(state.document(), input) {
                Ok(Outcome::Ignore)
            } else {
                Err(Outcome::Uncharacterised(format!(
                    "{name} of an input that is not virtual"
                )))
            }
        }),
        // `catalog-20261123`, `disposable-catalog-20261123`: both
        // projects listed inputs, as vMix always does.
        Modelled::AddInput
            if request
                .get(Param::Value)
                .is_some_and(|value| value.starts_with("Colour|")) =>
        {
            if state.document().inputs().is_empty() {
                Err(Outcome::Uncharacterised(format!(
                    "{name} to a document without inputs"
                )))
            } else if let Some(gap) = state.addition_gap() {
                Err(Outcome::Uncharacterised(format!("{name} {gap}")))
            } else {
                Ok(Outcome::after(Duration::ZERO, Action::AddColour))
            }
        }
        Modelled::AddInput => Err(Outcome::Uncharacterised(format!(
            "{name} of a type other than Colour"
        ))),
        // `virtual-created` in `added-inputs-20261208`, of a Colour input
        // in a document without a Blank input. Like `AddInput`, vMix took
        // over 100 ms to reply and listed the input by then.
        Modelled::CreateVirtualInput => input.required(name).and_then(|source| {
            if let Some(gap) = state.virtual_gap(source) {
                return Err(Outcome::Uncharacterised(format!("{name} {gap}")));
            }
            Ok(Outcome::after(
                Duration::ZERO,
                Action::AddVirtual { source },
            ))
        }),
        Modelled::SetInputName => input
            .required(name)
            .and_then(|input| set_input_name(state, name, input, request.required(Param::Value)?)),
        Modelled::RemoveInput => input.required(name).and_then(|input| {
            // Only a removal the captures cover is modelled.
            if let Some(gap) = state.removal_gap(input) {
                return Err(Outcome::Uncharacterised(format!("{name} of {gap}")));
            }
            Ok(Outcome::after(
                state.removal_delay(),
                Action::Remove { input },
            ))
        }),
        // The media captures set the fixture's `Headline.Text`.
        Modelled::SetText => input.required(name).and_then(|input| {
            let field = request.required(Param::SelectedName)?;
            let value = request.required(Param::Value)?;
            if !state.document().has_text(input, field) {
                return Err(Outcome::Uncharacterised(format!(
                    "{name} of a field the input lacks"
                )));
            }
            let action = Action::Text {
                input,
                name: field.to_owned(),
                value: value.to_owned(),
            };
            Ok(Outcome::after(Duration::ZERO, action))
        }),
        // The media captures configure the fixture's GT input.
        Modelled::SetStingerGtInput1 => input.required(name).and_then(|input| {
            let is_gt = state
                .document()
                .input(input)
                .is_some_and(|row| row.kind.as_deref() == Some("GT"));
            if !is_gt {
                return Err(Outcome::Uncharacterised(format!(
                    "{name} with an input that is not GT"
                )));
            }
            let action = Action::StingerGtInput {
                slot: Slot::One.number(),
                input,
            };
            Ok(Outcome::after(Duration::ZERO, action))
        }),
        // The project captures; which projects reopen is decided when the
        // effect applies, after any queued save.
        Modelled::SavePreset => request.required(Param::Value).map(|path| {
            let action = Action::SavePreset {
                path: path.to_owned(),
            };
            Outcome::after(Duration::ZERO, action)
        }),
        Modelled::OpenPreset => request.required(Param::Value).map(|path| {
            let action = Action::OpenPreset {
                path: path.to_owned(),
            };
            Outcome::after(Duration::ZERO, action)
        }),
        Modelled::FadeToBlack => match state.document().flag("fadeToBlack") {
            // `fade-black-off` in the output captures.
            Some(true) => Ok(Outcome::after(Duration::ZERO, Action::ToggleBlack)),
            // `fade-black-on` in the output captures.
            Some(false) => {
                let delay = state.variants.fade_to_black_on.delay();
                Ok(Outcome::after(delay, Action::ToggleBlack))
            }
            None => Err(Outcome::Uncharacterised(format!(
                "{name} without a fadeToBlack element"
            ))),
        },
        // `streaming-start-unconfigured` in the output captures, with no
        // streaming destination configured.
        Modelled::StartStreaming => match state.document().flag("streaming") {
            Some(false) => Ok(match state.variants.unconfigured_streaming {
                UnconfiguredStreamingNotification::StoppedAfterDelay => {
                    Outcome::after(UNCONFIGURED_STREAMING_DELAY, Action::StreamingStopped)
                }
                UnconfiguredStreamingNotification::Silent => Outcome::Ignore,
            }),
            _ => Err(Outcome::Uncharacterised(format!(
                "{name} unless streaming is off"
            ))),
        },
        Modelled::StopStreaming => match state.document().flag("streaming") {
            // `streaming-stop-idle` in the output captures.
            Some(false) => Ok(Outcome::Ignore),
            _ => Err(Outcome::Uncharacterised(format!(
                "{name} unless streaming is off"
            ))),
        },
    };
    result.unwrap_or_else(|outcome| outcome)
}

/// The outcome of a `name` request with a parameter other than `keys`, the
/// parameters the captures send with the function.
fn other_parameters(name: &str, keys: &[Param]) -> Outcome {
    Outcome::Uncharacterised(match keys {
        [] => format!("{name} with parameters"),
        [key] => format!("{name} with parameters other than {key}"),
        [keys @ .., last] => format!(
            "{name} with parameters other than {} and {last}",
            keys.iter()
                .map(|key| key.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    })
}

/// `SetInputName`, which gives input `input` the name `value`.
///
/// `catalog-20261123` renames a Colour input to `Capture Colour`, and
/// `added-inputs-20261208` shows the rest. An input has a name vMix gives it
/// and may have one of its own. A Colour input's is `Colour`, and a Virtual
/// input's is the title of the input it was made from, as that title is
/// now. `SetInputName` with:
///
/// - the name vMix gives the input is acknowledged and changes nothing,
///   whatever name the input has: `Value=Colour` left a Colour input titled
///   `Capture Shared` (`title-reset`), and `Value=Capture Source` left a
///   Virtual input made from the input titled so named `Capture Shared`
///   (`virtual-title`);
/// - an empty `Value` takes the input's own name away (`title-reset`, and
///   the restore steps of every scenario that names an input);
/// - any other `Value` is the input's own name, a single space included
///   (`title-blank`), and two inputs may have one (`title-shared`).
///
/// A Colour input's title and short title are its name. A Virtual input's
/// short title is its name and its title that name behind `Virtual - `; so
/// `Value=Virtual - Capture Source` titled one
/// `Virtual - Virtual - Capture Source`. While a Virtual input has no name
/// of its own it follows its source: renaming the source, or taking the
/// source's name away, retitles it (`virtual-created`, `virtual-title`).
/// With a name of its own it stays as it is.
///
/// The session pushed nothing for any of them. No capture shows the name
/// vMix gives an input of another type, so one is retitled with any `Value`
/// but an empty one, as the Colour input was, and the simulator cannot tell
/// a `Value` vMix would not take as a name: see [`State::default_name`],
/// which also says which Virtual inputs and which inputs a Virtual input
/// names are not covered. None sends a control character.
fn set_input_name(state: &State, name: &str, input: u32, value: &str) -> Result<Outcome, Outcome> {
    if value.chars().any(char::is_control) {
        return Err(Outcome::Uncharacterised(format!(
            "{name} with a control character in the Value"
        )));
    }
    let default = state
        .default_name(input)
        .map_err(|gap| Outcome::Uncharacterised(format!("{name} {gap}")))?;
    let titled = ["title", "shortTitle"]
        .iter()
        .all(|key| state.document().input_attr(input, key).is_some());
    if !titled {
        return Err(Outcome::Uncharacterised(format!(
            "{name} of an input without a title or short title"
        )));
    }
    match default {
        Some(default) if value == default => return Ok(Outcome::Ignore),
        None if value.is_empty() => {
            return Err(Outcome::Uncharacterised(format!(
                "{name} with an empty Value of an input that is neither a Colour input nor a \
                 Virtual input"
            )));
        }
        _ => {}
    }
    let own = (!value.is_empty()).then(|| value.to_owned());
    let action = Action::Name { input, name: own };
    Ok(Outcome::after(Duration::ZERO, action))
}

/// Whether input `input` of `document` is a Virtual input.
fn is_virtual(document: &Served, input: u32) -> bool {
    document.input_attr(input, "type").as_deref() == Some("Virtual")
}

/// A plain number: `text` when it is written as every captured number is,
/// in ASCII digits without a sign or a leading zero, read as a `T`.
/// The numbers in captured function names, durations, fade times and
/// levels use no other spelling, so any other is uncharacterised:
/// `str::parse` alone would read `+2` and `02` as 2.
fn number<T: FromStr>(text: &str) -> Option<T> {
    let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if digits && (text == "0" || !text.starts_with('0')) {
        text.parse().ok()
    } else {
        None
    }
}

/// The mix a `PreviewInput` or `ActiveInput` request addresses.
enum MixParameter {
    /// The main mix, whose buses are Program and Preview.
    Main,
    /// The mix the document lists with this number.
    Listed(u32),
    /// A mix the document does not list.
    Unlisted,
}

impl MixParameter {
    /// The mix `request` addresses in `document`, whose `bus` it
    /// changes: the main mix without `Mix` or with `Mix=0` (`main-mix` in
    /// `edges-20261123`), and otherwise the mix the document numbers one
    /// more than `Mix`. In `bus-inputs-20261208`, whose only other mix is
    /// `<mix number="2">`, `Mix=1` changed that mix (`preview-input-mix`,
    /// `active-input-mix`) and `PreviewInput` with `Mix=2` changed nothing
    /// (`preview-input-mix-number`), as it did with `Mix=99` in a document
    /// without mixes (`missing-mix` in `edges-20261123`). Every captured
    /// `Mix` of these two functions is a [plain number](number), and every
    /// captured mix has both its buses.
    fn of(document: &Served, request: &Request<'_>, bus: Bus) -> Result<Self, Outcome> {
        let name = request.name;
        let mix = match request.get(Param::Mix).map(number::<u32>) {
            None | Some(Some(0)) => return Ok(Self::Main),
            Some(Some(mix)) => mix.checked_add(1),
            Some(None) => {
                return Err(Outcome::Uncharacterised(format!(
                    "{name} with a Mix other than a plain number"
                )));
            }
        };
        match mix.filter(|listed| document.mixes().contains(listed)) {
            Some(listed) if document.has_mix_bus(listed, bus) => Ok(Self::Listed(listed)),
            Some(_) => Err(Outcome::Uncharacterised(format!(
                "{name} for a mix without {}",
                bus.an_element()
            ))),
            None => Ok(Self::Unlisted),
        }
    }
}

/// `PreviewInput` and `ActiveInput`: put an input on `bus` of a mix, Preview
/// or Program, at once. vMix sends the pushes just after the reply.
///
/// On the main mix `PreviewInput` moves Preview alone and `ActiveInput`
/// Program alone: `active-input-number` in `bus-inputs-20261208` took input
/// 4 to Program and left Preview on input 2, with the `Input` events and
/// the TALLY push of a cut. An input already on the bus stays, and vMix
/// sends one TALLY push and no event: the ten `PreviewInput Input=4` restore
/// steps of `events-20261123` that found input 4 on Preview,
/// `preview-input-zero` and `preview-input-missing`, and
/// `active-input-minus-one`. No capture sends `ActiveInput` while a
/// transition, a stinger or another take is under way, whatever its `Input`.
///
/// On another mix each sends the events of its bus under the mix's number,
/// `InputPreviewMix2` and `InputMix2`, and a TALLY push whose digits are
/// those of the main mix, unchanged (`preview-input-mix`,
/// `active-input-mix`). There `Input=0` and `Input=-1` are still the inputs
/// on the main mix's Preview and Program (`preview-input-zero-mix`,
/// `preview-input-minus-one-mix`). Each of those scenarios names an input:
/// no capture addresses another mix without `Input` or with one that names
/// no input, none names the input already on that bus, and none sends
/// `ActiveInput` for a mix the document does not list.
fn take(
    state: &mut State,
    request: &Request<'_>,
    input: InputParameter,
    bus: Bus,
) -> Result<Outcome, Outcome> {
    let name = request.name;
    let mix = match MixParameter::of(state.document(), request, bus)? {
        // `missing-mix` and `preview-input-mix-number`, both `PreviewInput`.
        MixParameter::Unlisted if bus == Bus::Preview => return Ok(Outcome::Ignore),
        MixParameter::Unlisted => {
            return Err(Outcome::Uncharacterised(format!(
                "{name} for a mix the document does not list"
            )));
        }
        MixParameter::Main => None,
        MixParameter::Listed(mix) => Some(mix),
    };
    if mix.is_none() && bus == Bus::Program && state.taking() {
        return Err(Outcome::Uncharacterised(format!(
            "{name} during a transition, a stinger or another take"
        )));
    }
    let input = match (mix, input) {
        (Some(_), InputParameter::Missing) => {
            return Err(Outcome::Uncharacterised(format!(
                "{name} for another mix without Input"
            )));
        }
        (Some(_), InputParameter::Unknown) => {
            return Err(Outcome::Uncharacterised(format!(
                "{name} for another mix with an Input that names no input"
            )));
        }
        // `missing-preview-input` in `drive-20261123-corrected`, `Input=99`;
        // `preview-input-empty`, `active-input-empty` and
        // `active-input-unlisted` in `bus-inputs-20261208`.
        (_, input) => match input.or_preview(state.document(), name)? {
            Some(input) => input,
            None => return Ok(Outcome::Ignore),
        },
    };
    let (element, held, without) = match (mix, bus) {
        (Some(mix), _) => (
            true,
            state.document().mix_input(mix, bus),
            "an input on that bus of the mix",
        ),
        (None, Bus::Preview) => (
            state.document().has_element("preview"),
            state.document().preview(),
            "Preview",
        ),
        (None, Bus::Program) => (
            state.document().has_element("active"),
            state.document().program(),
            "Program",
        ),
    };
    if !element {
        return Err(Outcome::Uncharacterised(format!(
            "{name} without {}",
            bus.an_element()
        )));
    }
    // Every captured document has an input on each bus of each mix.
    let Some(held) = held else {
        return Err(Outcome::Uncharacterised(format!(
            "{name} without {without}"
        )));
    };
    let action = match (mix, bus) {
        (None, _) if held == input => Action::Tally,
        (Some(_), _) if held == input => {
            return Err(Outcome::Uncharacterised(format!(
                "{name} of the input on that bus of another mix"
            )));
        }
        (Some(mix), _) => Action::MixInput { mix, bus, input },
        (None, Bus::Preview) => Action::Preview { input },
        (None, Bus::Program) => Action::Cut {
            input,
            generation: state.next_cut_generation(),
        },
    };
    Ok(Outcome::after(Duration::ZERO, action))
}

/// The outcome of a `name` request that takes the input on Program to
/// Program, which no capture shows: `CutDirect` is the only take the
/// captures send against that input.
fn on_program(name: &str) -> Outcome {
    Outcome::Uncharacterised(format!("{name} of the input on Program"))
}

/// The buses a `name` request swaps when it transitions `input` to Program,
/// or the outcome of one the captures do not cover: in a document without
/// `<active>` or `<preview>`, in one whose Program or Preview holds no
/// input, or of the input on Program.
fn transition_swap(state: &State, name: &str, input: u32) -> Result<Swap, Outcome> {
    if !state.document().has_buses() {
        return Err(Outcome::Uncharacterised(format!(
            "{name} without a preview or active element"
        )));
    }
    let Some(swap) = state.swap() else {
        return Err(Outcome::Uncharacterised(format!(
            "{name} without Program and Preview"
        )));
    };
    if swap.program == input {
        return Err(on_program(name));
    }
    Ok(swap)
}

/// `Cut`, which swaps Program and Preview without staging a transition
/// (`cut-swap` in the output captures). With `Input` it first puts that
/// input on Preview, unless it is there (`cut-with-input` and
/// `cut-with-preview-input` in `gaps-20261206`).
fn cut(
    state: &mut State,
    request: &Request<'_>,
    input: InputParameter,
) -> Result<Outcome, Outcome> {
    let name = request.name;
    let Some(swap) = state.swap() else {
        return Err(Outcome::Uncharacterised(format!(
            "{name} without Program and Preview"
        )));
    };
    let input = match input {
        InputParameter::Missing => swap.preview,
        input => input.required(name)?,
    };
    if input == swap.program {
        return Err(on_program(name));
    }
    let mut steps = Vec::with_capacity(2);
    if input != swap.preview {
        steps.push((Duration::ZERO, Action::Preview { input }));
    }
    let complete = Action::Transition {
        input,
        original: swap.program,
        generation: state.next_cut_generation(),
    };
    steps.push((state.variants.bare_cut.delay(), complete));
    Ok(Outcome::later(steps))
}

/// `function`, one of the audio functions but `SetVolumeFade` and
/// `SoloAllOff`. Each changes the switcher before its reply and sends its
/// ACTS event first, as every audio scenario of `gaps-20261206` shows:
/// `volume`, `audio-off`, `audio-toggle`, `solo-on`, `solo-toggle`,
/// `solo-pfl`, `input-bus-on`, `input-bus-toggle`, `master-volume`,
/// `headphones-volume`, `master-audio-off`, `master-audio-toggle`, and the
/// restoration commands after them.
fn audio(
    state: &mut State,
    request: &Request<'_>,
    function: AudioFunction,
    input: InputParameter,
) -> Result<Outcome, Outcome> {
    let name = request.name;
    let event = AudioEvent::Sent;
    let value = request.get(Param::Value);
    let action = match function {
        AudioFunction::SetVolume => {
            // `volume-input-empty`, `volume-input-unlisted` and
            // `volume-input-unlisted-fraction` in `bus-inputs-20261208`: an
            // `Input` that names no input sets none. vMix rejects a decimal
            // level for an input it finds, and acknowledged `Value=50.5`
            // for input 23 of 22, so it looks for the input before it
            // judges the level. Those scenarios send a whole level and a
            // decimal one: any other is as uncharacterised for no input as
            // for one.
            let level = Level::parse(value);
            let Some(input) = input.or_preview(state.document(), name)? else {
                return match level {
                    Level::Decimal => Ok(Outcome::Ignore),
                    level => level.required(name).map(|_| Outcome::Ignore),
                };
            };
            let level = level.required(name)?;
            if state.fading(input) {
                return Err(Outcome::Uncharacterised(format!(
                    "{name} of an input during a SetVolumeFade"
                )));
            }
            input_attr(state, input, "volume", name)?;
            Action::Volume {
                input,
                level,
                event,
            }
        }
        AudioFunction::SetMasterVolume => {
            let level = Level::parse(value).required(name)?;
            master_attr(state, "volume", name)?;
            Action::MasterLevel {
                which: MasterLevel::Volume,
                level,
            }
        }
        AudioFunction::SetHeadphonesVolume => {
            let level = Level::parse(value).required(name)?;
            master_attr(state, "headphonesVolume", name)?;
            let which = MasterLevel::Headphones;
            // `headphones-volume` sent its event again after the reply,
            // before it answered the next command.
            let later = if switcher::changes_master_level(state.document(), which, level) {
                let event = Action::Event(switcher::master_level_event(which, level));
                vec![(Duration::ZERO, event)]
            } else {
                Vec::new()
            };
            return Ok(Outcome::Perform {
                now: vec![Action::MasterLevel { which, level }],
                later,
            });
        }
        AudioFunction::Audio(switch) => {
            let input = match switch {
                // `bus-inputs-20261208` sent `AudioOn` alone without `Input`
                // and with one that names no input, since every input of its
                // project was muted (`audio-input-missing`,
                // `audio-input-empty`, `audio-input-unlisted`).
                Switch::On => match input.or_preview(state.document(), name)? {
                    Some(input) => input,
                    None => return Ok(Outcome::Ignore),
                },
                Switch::Off | Switch::Toggle => input.required(name)?,
            };
            let muted = match switch.set() {
                Some(on) => {
                    input_attr(state, input, "muted", name)?;
                    !on
                }
                None => !input_flag(state, input, "muted", name)?,
            };
            Action::Mute {
                input,
                muted,
                event,
            }
        }
        AudioFunction::Solo(switch) => {
            let input = input.required(name)?;
            if let Some(gap) = state.queued_change(Target::Solo(input), name) {
                return Err(Outcome::Uncharacterised(gap));
            }
            let on = match switch.set() {
                Some(on) => {
                    input_attr(state, input, "solo", name)?;
                    on
                }
                None => !input_flag(state, input, "solo", name)?,
            };
            Action::Solo { input, on, event }
        }
        AudioFunction::SoloPfl => {
            let input = input.required(name)?;
            input_flag(state, input, "soloPFL", name)?;
            Action::SoloPfl { input }
        }
        AudioFunction::MasterAudio(switch) => {
            let muted = match switch.set() {
                Some(on) => {
                    master_attr(state, "muted", name)?;
                    !on
                }
                None => !state.document().master_flag("muted").ok_or_else(|| {
                    Outcome::Uncharacterised(format!("{name} without a master bus"))
                })?,
            };
            Action::MasterMute { muted }
        }
        // On a bus the document does not list, vMix reports the input on it
        // and changes nothing (`input-bus-on` and `input-bus-toggle`;
        // afterwards vMix reported input 1 off bus A).
        AudioFunction::AudioBusOn | AudioFunction::AudioBus => {
            let input = input.required(name)?;
            input_flag(state, input, "muted", name)?;
            let letter = value
                .and_then(|value| {
                    let mut letters = value.chars();
                    letters.next().filter(|_| letters.next().is_none())
                })
                .filter(|letter| AUDIO_BUSES.contains(letter))
                .ok_or_else(|| {
                    Outcome::Uncharacterised(format!(
                        "{name} with a Value other than a bus letter from A to G"
                    ))
                })?;
            if state.document().has_bus(letter) {
                return Err(Outcome::Uncharacterised(format!(
                    "{name} of a bus the document lists"
                )));
            }
            Action::Event(format!("ACTS OK InputBus{letter}Audio {input} 1"))
        }
    };
    Ok(Outcome::now(action))
}

/// Boolean attribute `key` of `input`, or the outcome of a `name` request
/// for an input without it, which no capture characterises.
fn input_flag(state: &State, input: u32, key: &str, name: &str) -> Result<bool, Outcome> {
    state
        .document()
        .input_flag(input, key)
        .ok_or_else(|| Outcome::Uncharacterised(format!("{name} of an input without audio")))
}

/// Check that `input` has attribute `key`, which a `name` request sets: the
/// outcome of the request otherwise, which no capture characterises.
fn input_attr(state: &State, input: u32, key: &str, name: &str) -> Result<(), Outcome> {
    match state.document().input_attr(input, key) {
        Some(_) => Ok(()),
        None => Err(Outcome::Uncharacterised(format!(
            "{name} of an input without audio"
        ))),
    }
}

/// Check that the master bus has attribute `key`, which a `name` request
/// sets: the outcome of the request otherwise, which no capture
/// characterises.
fn master_attr(state: &State, key: &str, name: &str) -> Result<(), Outcome> {
    match state.document().master_attr(key) {
        Some(_) => Ok(()),
        None => Err(Outcome::Uncharacterised(format!(
            "{name} without a master bus"
        ))),
    }
}

/// `SoloAllOff`, captured with one input soloed (`solo-all-off` in
/// `gaps-20261206`): after the reply, before it answers the next command,
/// vMix reports the input unsoloed, and its document follows
/// [`SOLO_ALL_OFF_DELAY`] later.
fn solo_all_off(state: &State, name: &str) -> Result<Outcome, Outcome> {
    let soloed = state.document().flagged_inputs("solo");
    let [input] = soloed[..] else {
        return Err(Outcome::Uncharacterised(format!(
            "{name} unless exactly one input is soloed"
        )));
    };
    let event = Action::Event(format!("ACTS OK InputSolo {input} 0"));
    let clear = Action::Solo {
        input,
        on: false,
        event: AudioEvent::Preceded,
    };
    Ok(Outcome::later(vec![
        (Duration::ZERO, event),
        (SOLO_ALL_OFF_DELAY, clear),
    ]))
}

/// A transition named by its effect, `effect`, such as
/// `Fade Input=3&Duration=500`. Without `Duration` the transition lasts [`UNTIMED_TRANSITION_DURATION`].
/// Without `Input`, `Fade` takes the input
/// on Preview (`fade-without-input` and `fade-without-input-or-duration` in
/// `gaps-20261206`).
fn named_transition(
    state: &mut State,
    request: &Request<'_>,
    effect: TransitionEffect,
    input: InputParameter,
) -> Outcome {
    let name = request.name;
    let input = match input {
        InputParameter::Missing if effect == TransitionEffect::Fade => state
            .document()
            .preview()
            .ok_or_else(|| Outcome::Uncharacterised(format!("{name} without Input or Preview"))),
        input => input.required(name),
    };
    let input = match input {
        Ok(input) => input,
        Err(outcome) => return outcome,
    };
    let swap = match transition_swap(state, name, input) {
        Ok(swap) => swap,
        Err(outcome) => return outcome,
    };
    let (duration, started_tally) = match request.get(Param::Duration).map(number::<u64>) {
        Some(Some(milliseconds)) => (Duration::from_millis(milliseconds), false),
        Some(None) => {
            return Outcome::Uncharacterised(format!(
                "{name} with a Duration other than a plain number"
            ));
        }
        None => (
            UNTIMED_TRANSITION_DURATION,
            state.variants.started_transition_tallies.includes(effect),
        ),
    };
    Outcome::later(state.transition_with_started_tally(input, swap, duration, started_tally))
}

/// `TransitionN`, named `name`: the transition button `slot` takes the
/// input on Preview over the button's duration, whatever the request names
/// (`slot-ignores-parameters` in `drive-20261123-corrected`, captured for
/// button 2).
fn transition_button(state: &mut State, name: &str, slot: Slot) -> Outcome {
    let Some(input) = state.document().preview() else {
        return Outcome::Uncharacterised(format!("{name} without Preview"));
    };
    let swap = match transition_swap(state, name, input) {
        Ok(swap) => swap,
        Err(outcome) => return outcome,
    };
    match state
        .document()
        .transition_duration(&slot.number().to_string())
    {
        Some(milliseconds) => {
            Outcome::later(state.transition(input, swap, Duration::from_millis(milliseconds)))
        }
        None => Outcome::Uncharacterised(format!("{name} without a button duration")),
    }
}

/// `StingerN`, of stinger `slot`. Without a configured GT source a stinger
/// transitions to its input over [`STINGER_DURATION`] (`stinger-unconfigured`
/// in `drive-20261123-corrected`, captured for slot 1).
fn stinger(state: &mut State, request: &Request<'_>, slot: Slot, input: InputParameter) -> Outcome {
    let input = match input.required(request.name) {
        Ok(input) => input,
        Err(outcome) => return outcome,
    };
    let swap = match transition_swap(state, request.name, input) {
        Ok(swap) => swap,
        Err(outcome) => return outcome,
    };
    match state.stinger_gt_inputs.get(&slot.number()).copied() {
        Some(source) => gt_stinger(state, request.name, source, input, swap),
        None => Outcome::later(state.transition(input, swap, STINGER_DURATION)),
    }
}

/// `OverlayInputN`, `OverlayInputNIn`, `OverlayInputNOut` and
/// `OverlayInputNOff`: `operation` on overlay `channel`. The captures
/// exercise channel 1; channels 2 to 8 behave alike when the document lists
/// them.
///
/// A channel shows its input, and every channel is clear, at the reply: in
/// each of the 20 trials of `overlay` in `xml-pushes-20261208` the document
/// vMix sent for an `XML` written in the same write as `OverlayInput1In` or
/// `OverlayInputAllOff` has the change.
fn overlay(
    state: &State,
    request: &Request<'_>,
    channel: Channel,
    operation: OverlayOperation,
    input: InputParameter,
) -> Outcome {
    let name = request.name;
    let channel = channel.number();
    if !state.document().has_overlay(channel) {
        return Outcome::Uncharacterised(format!("{name}, naming no overlay channel"));
    }
    let current = state.document().overlay(channel);
    let clear = |delay| {
        Outcome::after(
            delay,
            Action::Overlay {
                channel,
                input: None,
                tally_pushes: OVERLAY_OUT_TALLY_PUSHES,
            },
        )
    };
    let show = |input, tally_pushes| {
        Outcome::after(
            Duration::ZERO,
            Action::Overlay {
                channel,
                input: Some(input),
                tally_pushes,
            },
        )
    };
    match (operation, current) {
        // `overlay-out` in `events-20261123`.
        (OverlayOperation::Out, Some(_)) => clear(OVERLAY_OUT_DELAY),
        // `overlay-off` in the output captures.
        (OverlayOperation::Off, Some(_)) => clear(Duration::ZERO),
        (OverlayOperation::Out, None) => {
            Outcome::Uncharacterised("OverlayInputOut on an empty channel".to_owned())
        }
        (OverlayOperation::Off, None) => {
            Outcome::Uncharacterised("OverlayInputOff on an empty channel".to_owned())
        }
        // `overlay-in` in `events-20261123`; `overlay-input-empty` and
        // `overlay-input-unlisted` in `bus-inputs-20261208`.
        (OverlayOperation::In, None) => match input.or_preview(state.document(), name) {
            Ok(Some(input)) => show(input, OVERLAY_IN_TALLY_PUSHES),
            Ok(None) => Outcome::Ignore,
            Err(outcome) => outcome,
        },
        (OverlayOperation::In, Some(_)) => {
            Outcome::Uncharacterised("OverlayInputIn on a busy channel".to_owned())
        }
        // `overlay-toggle` in `events-20261123`: on, then off again.
        (OverlayOperation::Toggle, None) => match input.required(name) {
            Ok(input) => show(input, OVERLAY_TOGGLE_IN_TALLY_PUSHES),
            Err(outcome) => outcome,
        },
        // The toggle reads its `Input` as the other arms do, and only the
        // input the channel shows takes it off.
        (OverlayOperation::Toggle, Some(showing)) => match input.required(name) {
            Ok(input) if input == showing => clear(OVERLAY_OUT_DELAY),
            Ok(_) => Outcome::Uncharacterised(
                "OverlayInput toggle of a channel showing another input".to_owned(),
            ),
            Err(outcome) => outcome,
        },
    }
}

/// `SetOutput2`, `SetOutput3`, `SetOutput4`, `SetOutputExternal2`,
/// `SetOutputFullscreen` and `SetOutputFullscreen2`: output `slot` shows the
/// source `Value` names, in `document`.
///
/// `output-sources-20261207` sent Preview and an input to each of the six
/// and every other source to `SetOutput2`; the six behave alike here.
/// `output-parameters-20261208` sent `SetOutput2` every spelling of its
/// parameters. Their `XML` queries, the first written as the reply was read
/// and answered 1 ms to 5 ms later, show the row as the request left it and
/// nothing else changed, and the sessions, subscribed to TALLY and ACTS,
/// received no push. So the row changes at the reply and pushes nothing.
/// vMix took about 50 ms to send that reply to a request that reached an
/// output, and within 6 ms to one that reached none, because its `Input`
/// named no input or because vMix refused it; the simulator replies at once,
/// as it does to every function but `AddInput` and `CreateVirtualInput`.
///
/// The request is read before the output's row is looked at. One that vMix
/// refuses, and one whose `Input` names no input, never reaches the row, so
/// each is answered as captured whatever the document lists for the output.
/// Only a request that would change a row is held to the rows the sessions
/// show changing.
fn output(
    document: &Served,
    request: &Request<'_>,
    slot: OutputSlot,
    input: InputParameter,
) -> Outcome {
    let name = request.name;
    // No capture shows whether vMix reads a `Mix` that overflows before it
    // misses the `Value`, or when the `Value` names another source.
    let overflows = request.get(Param::Mix).and_then(xml::int32) == Some(i32::MAX);
    let value = match request.get(Param::Value) {
        Some(value) if overflows && !value.eq_ignore_ascii_case(Param::Mix.as_str()) => {
            return Outcome::Uncharacterised(format!(
                "{name} with a Mix of {} that its Value does not read",
                i32::MAX
            ));
        }
        Some(value) => value,
        None if overflows => {
            return Outcome::Uncharacterised(format!(
                "{name} with a Mix of {} and no Value",
                i32::MAX
            ));
        }
        // `output2-value-missing`, the function without a query;
        // `output2-value-missing-with-input`, `Input=1` alone; and
        // `output2-value-missing-with-mix`, `Mix=1` alone.
        None => return Outcome::Reject(OBJECT_REFERENCE),
    };
    let shown = match output_source(request, input, value) {
        Ok(Some(shown)) => shown,
        // An `Input` that names no input leaves the output as it is:
        // `output2-input-unlisted`, `Input=23` of 22 inputs,
        // `output2-input-title-other-case`, and `output2-input-negative`,
        // `output2-input-empty` and `output2-input-blank`, which found the
        // output on MultiView and left it there.
        Ok(None) => return Outcome::Ignore,
        Err(outcome) => return outcome,
    };
    let (kind, number) = slot.row();
    match document.output(kind, number) {
        // Every captured document lists the six outputs.
        OutputRow::Missing => {
            Outcome::Uncharacterised(format!("{name} without its output element"))
        }
        // The sessions change rows of `type`, `number` and `source` only.
        OutputRow::Unlike => {
            Outcome::Uncharacterised(format!("{name} of an output row unlike the captured ones"))
        }
        // A row that shows the source already stays as it is when the
        // change applies (`output2-output`).
        OutputRow::Shows(_) => Outcome::after(
            Duration::ZERO,
            Action::Output {
                kind,
                number,
                shown,
            },
        ),
    }
}

/// What `value`, the `Value` of a `SetOutput…` request whose `Input` is
/// `input`, asks its output to show: `None` when `input` names an input the
/// document does not list, and the outcome of a request the sessions do not
/// characterise.
///
/// `Value` names a source in either ASCII case (`Value=multiview` in
/// `output2-value-other-case`), and any other `Value`, the empty one
/// included, is Preview (`output2-value-unknown`,
/// `output2-value-unknown-after-multiview`, `output2-value-empty`). The
/// sources `Input` and `Mix` are named after the parameter each reads.
///
/// `Input` reads the `Input` parameter as every function does
/// ([`Served::named`]). One that is Preview, and none at all, show Preview, and
/// one that is Program shows Output: `output2-input-zero`,
/// `output2-input-missing` and `output2-input-minus-one` in
/// `output-parameters-20261208` each left that source in the row, and no
/// input's number. A Virtual input is shown as any other
/// (`output2-virtual` in `added-inputs-20261208`).
///
/// `Mix` reads the `Mix` parameter as a [number](xml::int32), and as 0
/// without one or with one that reads as no number: an empty one, text,
/// `1.0` and `2147483648` (`output2-mix-missing`, `output2-mix-empty`,
/// `output2-mix-text`, `output2-mix-fraction`, `output2-mix-past-largest`).
/// What the row then holds is not always a mix:
///
/// - 0 to 59 is that mix, as in `source="Mix" mix="59"`, in a project with
///   one other mix or none: `output2-mix-sweep` sent every one;
/// - 60 and up is an input, the one numbered 59 less, listed or not:
///   `Mix=60` left `source="Input" inputNumber="1"` and `Mix=1000`
///   `inputNumber="941"` in a document of 22 inputs. The sweep sent 60 to
///   64, 81 to 100, 127, 128, 255, 256 and 1000, and the numbers between
///   them are read by the same rule here;
/// - -1 to -8 is a number where the source's name goes, 40 more than the
///   `Mix`: `source="39"` down to `source="32"`
///   (`output2-mix-negative-sweep`);
/// - 2147483647 is refused, `FUNCTION ER Arithmetic operation resulted in an
///   overflow.`, and the row stays (`output2-mix-largest`).
///
/// No capture sends a `Mix` below -8 or between 1001 and 2147483646.
///
/// An `Input` or a `Mix` that the `Value` does not read changes nothing
/// about what it shows (`output2-preview-with-input`,
/// `output2-input-with-mix`, `output2-mix-with-input`).
fn output_source(
    request: &Request<'_>,
    input: InputParameter,
    value: &str,
) -> Result<Option<Shown>, Outcome> {
    let name = request.name;
    let names = |source: &str| value.eq_ignore_ascii_case(source);
    if names(Param::Input.as_str()) {
        return Ok(match input {
            InputParameter::Missing | InputParameter::Preview(_) => Some(Shown::Preview),
            InputParameter::Program(_) => Some(Shown::Output),
            InputParameter::Found(input) => Some(Shown::Input(input)),
            InputParameter::Unknown => None,
        });
    }
    if names(Param::Mix.as_str()) {
        let mix = request.get(Param::Mix).and_then(xml::int32).unwrap_or(0);
        let shown = |number: i32| u32::try_from(number).ok();
        let shown = match mix {
            0..=59 => shown(mix).map(Shown::Mix),
            60..=1000 => shown(mix - 59).map(Shown::Input),
            -8..=-1 => shown(mix + 40).map(Shown::Number),
            i32::MAX => return Err(Outcome::Reject(OVERFLOW)),
            _ => None,
        };
        return shown.map(Some).ok_or_else(|| {
            Outcome::Uncharacterised(format!("{name} with a Mix below -8 or above 1000"))
        });
    }
    let shown = Shown::PLAIN
        .into_iter()
        .find(|shown| names(&shown.source()))
        .unwrap_or(Shown::Preview);
    Ok(Some(shown))
}

/// `SetVolumeFade`, whose level and duration share `Value`, as `50,200`.
/// The fader steps once a frame and its level is published on a timer of
/// its own (see the `fade` module), as the fades of `volume-fades-20261206`
/// show for durations from 50 ms to 2000 ms, up and down and to 0. A fade to
/// the level the fader is at publishes nothing (`to-current-200ms`).
fn volume_fade(
    state: &mut State,
    request: &Request<'_>,
    input: InputParameter,
) -> Result<Outcome, Outcome> {
    let name = request.name;
    let value = request.get(Param::Value);
    // `volume-fade-invalid` in `drive-20261123-corrected`:
    // `Value=50&Duration=200`.
    if request.get(Param::Duration).is_some() || !value.is_some_and(|value| value.contains(',')) {
        return Err(Outcome::Reject(INVALID_PARAMETERS));
    }
    let input = input.required(name)?;
    let (level, milliseconds) = value.and_then(|value| value.split_once(',')).unzip();
    let Level::Whole(target) = Level::parse(level) else {
        return Err(Outcome::Uncharacterised(format!(
            "{name} with a level other than a plain number from 0 to 100"
        )));
    };
    let Some(duration) = milliseconds.and_then(number).map(Duration::from_millis) else {
        return Err(Outcome::Uncharacterised(format!(
            "{name} with a duration other than a plain number"
        )));
    };
    if duration.is_zero() {
        return Err(Outcome::Uncharacterised(format!("{name} over no time")));
    }
    if state.fading(input) {
        return Err(Outcome::Uncharacterised(format!(
            "{name} of an input during a SetVolumeFade"
        )));
    }
    let Some(start) = state
        .document()
        .input_attr(input, "volume")
        .and_then(|gain| gain.parse::<f64>().ok())
        .map(switcher::level)
    else {
        return Err(Outcome::Uncharacterised(format!(
            "{name} of an input without audio"
        )));
    };
    let Some(step) = fade::step(start, target, duration) else {
        return Err(Outcome::Uncharacterised(format!(
            "{name} too slow to move the fader"
        )));
    };
    Ok(match state.begin_volume_fade(input, start, target, step) {
        Some(publish) => Outcome::later(vec![publish]),
        None => Outcome::Ignore,
    })
}

/// Run the configured GT `Stinger1`, named `name`, of `source` into
/// `input`, from the buses as `swap` has them: its phases, the bus swap and
/// the source's stop. Only the synthetic title fixture is characterised,
/// one stinger at a time.
fn gt_stinger(state: &mut State, name: &str, source: u32, input: u32, swap: Swap) -> Outcome {
    let captured = state.document().input(source).is_some_and(|row| {
        row.kind.as_deref() == Some("GT") && row.title.as_deref() == Some(GT_FIXTURE_TITLE)
    });
    if !captured {
        return Outcome::Uncharacterised(format!("{name} of an uncaptured GT animation"));
    }
    if state.gt_stinger.is_some() {
        return Outcome::Uncharacterised(format!("{name} during a running GT stinger"));
    }
    let generation = state.next_cut_generation();
    let stage_preview = swap.preview != input;
    let mut steps = Vec::new();
    if stage_preview {
        steps.push((Duration::ZERO, Action::Preview { input }));
    }
    let start_pushes = if stage_preview {
        GT_START_STAGED_TALLY_PUSHES
    } else {
        GT_START_TALLY_PUSHES
    };
    let phases = [
        (Duration::ZERO, GtStingerPhase::Started, start_pushes),
        (GT_STINGER_PLAYING, GtStingerPhase::Playing, 0),
        (GT_STINGER_RUNNING, GtStingerPhase::Running, 0),
        (GT_STINGER_ON_AIR, GtStingerPhase::OnAir, 0),
    ];
    for (delay, phase, tally_pushes) in phases {
        let action = Action::GtStinger {
            source,
            phase,
            tally_pushes,
        };
        steps.push((delay, action));
    }
    let complete = Action::Transition {
        input,
        original: swap.program,
        generation,
    };
    steps.push((GT_STINGER_SWAP, complete));
    let stop = Action::GtStinger {
        source,
        phase: GtStingerPhase::Stopped,
        tally_pushes: GT_STOP_TALLY_PUSHES,
    };
    steps.push((GT_STINGER_STOP, stop));
    Outcome::later(steps)
}

#[cfg(test)]
mod tests {
    use tokio::sync::broadcast;

    use super::*;
    use crate::sim::{
        BASELINE_XML, Document, EffectKind, OperatorAction, StartedTransitionTallies,
        command::Command,
        observation::Push,
        timing::{REMOVE_INPUT_DELAY, REMOVE_INPUT_SPACING, REMOVE_INPUT_TALLY_DELAY},
        xml::served,
    };

    /// The transitions a FUNCTION names by effect.
    const TRANSITION_EFFECTS: [&str; 5] = ["Fade", "Merge", "Zoom", "Wipe", "Slide"];

    /// Two NDI inputs with audio: Program 1, Preview 2.
    const XML: &str = "<vmix><version>29.0.0.47</version><preset>test</preset><inputs><input key=\"a\" number=\"1\" type=\"NDI\" title=\"A\" shortTitle=\"A\" muted=\"False\" volume=\"100\" /><input key=\"b\" number=\"2\" type=\"NDI\" title=\"B\" shortTitle=\"B\" muted=\"False\" volume=\"100\" /></inputs><overlays><overlay number=\"1\" /></overlays><preview>2</preview><active>1</active><fadeToBlack>False</fadeToBlack><transitions><transition number=\"1\" effect=\"Fade\" duration=\"500\" /></transitions><streaming>False</streaming><unknown preserved=\"yes\" /></vmix>\r\n";

    /// Prepare the FUNCTION line `command`.
    fn prepared(state: &mut State, command: &str) -> &'static str {
        let Command::Function(function) = Command::parse(command) else {
            panic!("not a FUNCTION line: {command}");
        };
        prepare(state, function, &EffectOrigin::Console)
    }

    #[test]
    fn percent_decoding_matches_vmix_parameters() {
        assert_eq!(percent_decode("a%20b%2Bc"), "a b+c");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
        assert_eq!(percent_decode("%+1"), "%+1");
        assert_eq!(percent_decode("Caf%C3%A9"), "Caf\u{e9}");
        assert_eq!(percent_decode("%FF"), "\u{fffd}");
    }

    #[test]
    fn parameters_decode_plus_as_space_and_parse_only_in_the_captured_shape() {
        const SET_TEXT: [Param; 3] = [Param::Input, Param::SelectedName, Param::Value];
        let parse = |name, query, keys: &[Param]| Request::parse(Function { name, query }, keys);
        let Ok(request) = parse("SetText", "Input=1&Value=a+b%2B", &SET_TEXT) else {
            panic!("a captured shape parses");
        };
        assert_eq!(request.name, "SetText");
        assert_eq!(request.get(Param::Input), Some("1"));
        assert_eq!(request.get(Param::Value), Some("a b+"));
        let Ok(bare) = parse("Cut", "", &[Param::Input]) else {
            panic!("a bare function parses");
        };
        assert_eq!(bare.name, "Cut");
        assert!(bare.parameters.is_empty());

        let malformed = "SetText with a query part that is not Key=Value";
        let other = "SetText with parameters other than Input, SelectedName and Value";
        let repeated = "SetText with a repeated parameter";
        for (query, record) in [
            ("Input", malformed),
            ("Input%3D1", malformed),
            ("=1", malformed),
            ("Input=1&", malformed),
            ("&Input=1", malformed),
            ("Input=1&&Value=a", malformed),
            ("input=1", other),
            (" Input=1", other),
            ("In%70ut=1", other),
            ("Input=1&Mix=0", other),
            ("Input=1&Value=a&Value=b", repeated),
            ("Value=a&Input=1&Value=a", repeated),
            // A malformed part is described before another key, and another
            // key before a repeat, wherever each comes in the query.
            ("Mix=1&Input", malformed),
            ("Input=1&Input=2&Mix=1", other),
        ] {
            match parse("SetText", query, &SET_TEXT) {
                Err(Outcome::Uncharacterised(recorded)) => assert_eq!(recorded, record, "{query}"),
                _ => panic!("{query:?} is not uncharacterised"),
            }
        }
        let described: [(&str, &[Param], &str); 3] = [
            ("FadeToBlack", &[], "FadeToBlack with parameters"),
            (
                "Cut",
                &[Param::Input],
                "Cut with parameters other than Input",
            ),
            (
                "Fade",
                &[Param::Input, Param::Duration],
                "Fade with parameters other than Input and Duration",
            ),
        ];
        for (name, keys, record) in described {
            match parse(name, "Mix=1", keys) {
                Err(Outcome::Uncharacterised(recorded)) => assert_eq!(recorded, record),
                _ => panic!("{name} with Mix is not uncharacterised"),
            }
        }
    }

    /// Every name [`Modelled::parse`] reads, with the function it reads it
    /// as and the keys the captures send with it, in the order a record
    /// lists them: each modelled function and each member of each family.
    fn modelled_names() -> Vec<(String, Modelled, &'static [&'static str])> {
        const NONE: &[&str] = &[];
        const INPUT: &[&str] = &["Input"];
        const VALUE: &[&str] = &["Value"];
        const INPUT_AND_VALUE: &[&str] = &["Input", "Value"];
        const INPUT_AND_MIX: &[&str] = &["Input", "Mix"];
        const INPUT_AND_DURATION: &[&str] = &["Input", "Duration"];
        const OUTPUT: &[&str] = &["Value", "Input", "Mix"];
        use AudioFunction::{
            Audio, AudioBus, AudioBusOn, MasterAudio, SetHeadphonesVolume, SetMasterVolume,
            SetVolume, Solo, SoloPfl,
        };
        use Switch::{Off, On, Toggle};
        let named = [
            ("PreviewInput", Modelled::PreviewInput, INPUT_AND_MIX),
            ("ActiveInput", Modelled::ActiveInput, INPUT_AND_MIX),
            ("CutDirect", Modelled::CutDirect, INPUT),
            ("Cut", Modelled::Cut, INPUT),
            (
                "Fade",
                Modelled::Effect(TransitionEffect::Fade),
                INPUT_AND_DURATION,
            ),
            (
                "Merge",
                Modelled::Effect(TransitionEffect::Merge),
                INPUT_AND_DURATION,
            ),
            (
                "Zoom",
                Modelled::Effect(TransitionEffect::Zoom),
                INPUT_AND_DURATION,
            ),
            (
                "Wipe",
                Modelled::Effect(TransitionEffect::Wipe),
                INPUT_AND_DURATION,
            ),
            (
                "Slide",
                Modelled::Effect(TransitionEffect::Slide),
                INPUT_AND_DURATION,
            ),
            ("OverlayInputAllOff", Modelled::OverlayAllOff, NONE),
            ("SetOutput2", Modelled::Output(OutputSlot::Output2), OUTPUT),
            (
                "SetOutputExternal2",
                Modelled::Output(OutputSlot::Output2),
                OUTPUT,
            ),
            ("SetOutput3", Modelled::Output(OutputSlot::Output3), OUTPUT),
            ("SetOutput4", Modelled::Output(OutputSlot::Output4), OUTPUT),
            (
                "SetOutputFullscreen",
                Modelled::Output(OutputSlot::Fullscreen),
                OUTPUT,
            ),
            (
                "SetOutputFullscreen2",
                Modelled::Output(OutputSlot::Fullscreen2),
                OUTPUT,
            ),
            (
                "SetVolumeFade",
                Modelled::SetVolumeFade,
                &["Input", "Value", "Duration"],
            ),
            ("SoloAllOff", Modelled::SoloAllOff, NONE),
            ("SetVolume", Modelled::Audio(SetVolume), INPUT_AND_VALUE),
            ("SetMasterVolume", Modelled::Audio(SetMasterVolume), VALUE),
            (
                "SetHeadphonesVolume",
                Modelled::Audio(SetHeadphonesVolume),
                VALUE,
            ),
            ("AudioOn", Modelled::Audio(Audio(On)), INPUT),
            ("AudioOff", Modelled::Audio(Audio(Off)), INPUT),
            ("Audio", Modelled::Audio(Audio(Toggle)), INPUT),
            ("SoloOn", Modelled::Audio(Solo(On)), INPUT),
            ("SoloOff", Modelled::Audio(Solo(Off)), INPUT),
            ("Solo", Modelled::Audio(Solo(Toggle)), INPUT),
            ("SoloPFL", Modelled::Audio(SoloPfl), INPUT),
            ("MasterAudioOn", Modelled::Audio(MasterAudio(On)), NONE),
            ("MasterAudioOff", Modelled::Audio(MasterAudio(Off)), NONE),
            ("MasterAudio", Modelled::Audio(MasterAudio(Toggle)), NONE),
            ("AudioBusOn", Modelled::Audio(AudioBusOn), INPUT_AND_VALUE),
            ("AudioBus", Modelled::Audio(AudioBus), INPUT_AND_VALUE),
            (
                "PTZMoveToVirtualInputPosition",
                Modelled::PtzMoveToVirtualInputPosition,
                INPUT,
            ),
            ("AddInput", Modelled::AddInput, VALUE),
            ("CreateVirtualInput", Modelled::CreateVirtualInput, INPUT),
            ("SetInputName", Modelled::SetInputName, INPUT_AND_VALUE),
            ("RemoveInput", Modelled::RemoveInput, INPUT),
            (
                "SetText",
                Modelled::SetText,
                &["Input", "SelectedName", "Value"],
            ),
            ("SetStingerGTInput1", Modelled::SetStingerGtInput1, INPUT),
            ("SavePreset", Modelled::SavePreset, VALUE),
            ("OpenPreset", Modelled::OpenPreset, VALUE),
            ("FadeToBlack", Modelled::FadeToBlack, NONE),
            ("StartStreaming", Modelled::StartStreaming, NONE),
            ("StopStreaming", Modelled::StopStreaming, NONE),
        ];
        let mut names: Vec<_> = named
            .into_iter()
            .map(|(name, modelled, keys)| (name.to_owned(), modelled, keys))
            .collect();
        let slots = [
            (1, Slot::One),
            (2, Slot::Two),
            (3, Slot::Three),
            (4, Slot::Four),
        ];
        for (number, slot) in slots {
            names.push((format!("Stinger{number}"), Modelled::Stinger(slot), INPUT));
            names.push((
                format!("Transition{number}"),
                Modelled::TransitionButton(slot),
                INPUT_AND_DURATION,
            ));
        }
        let channels = [
            (1, Channel::One),
            (2, Channel::Two),
            (3, Channel::Three),
            (4, Channel::Four),
            (5, Channel::Five),
            (6, Channel::Six),
            (7, Channel::Seven),
            (8, Channel::Eight),
        ];
        let operations = [
            ("", OverlayOperation::Toggle, INPUT),
            ("In", OverlayOperation::In, INPUT),
            ("Out", OverlayOperation::Out, NONE),
            ("Off", OverlayOperation::Off, NONE),
        ];
        for (number, channel) in channels {
            for (suffix, operation, keys) in operations {
                names.push((
                    format!("OverlayInput{number}{suffix}"),
                    Modelled::Overlay { channel, operation },
                    keys,
                ));
            }
        }
        names
    }

    #[test]
    fn a_name_is_read_once_as_the_function_it_models_or_recorded_as_received() {
        for (name, modelled, _) in modelled_names() {
            assert_eq!(Modelled::parse(&name), Some(modelled), "{name}");
        }
        // Names that model nothing: a slot or a channel out of its range or
        // not a plain number, an operation or a member of a family no
        // capture sent, and a modelled name in another case. Each is
        // recorded as received, whatever its query.
        for name in [
            "Stinger0",
            "Stinger5",
            "Stinger01",
            "Stinger+1",
            "Stinger",
            "Stinger1In",
            "Transition0",
            "Transition5",
            "Transition+1",
            "Transition02",
            "Transition",
            "OverlayInput0",
            "OverlayInput9",
            "OverlayInput9In",
            "OverlayInput16",
            "OverlayInput01In",
            "OverlayInput+1In",
            "OverlayInput1Zoom",
            "OverlayInput1in",
            "OverlayInput1AllOff",
            "OverlayInputIn",
            "OverlayInput",
            "OverlayInputAllOn",
            "SetOutput",
            "SetOutput1",
            "SetOutput5",
            "SetOutputExternal3",
            "SetOutputFullscreen1",
            "SetOutputFullscreen3",
            "SetStingerGTInput2",
            "SetStingerGtInput1",
            "AudioBusOff",
            "MasterAudioToggle",
            "PTZMoveUp",
            "previewinput",
            "PREVIEWINPUT",
            "Previewinput",
            "fade",
            "cut",
            "soloPFL",
            "SoloPfl",
            "audiobuson",
        ] {
            assert_eq!(Modelled::parse(name), None, "{name}");
            let mut state = State::new(served(XML));
            let command = format!("FUNCTION {name} Input=1&Mix=1");
            assert_eq!(prepared(&mut state, &command), COMPLETED, "{name}");
            assert_eq!(recorded(&state), [name], "{name}");
        }
    }

    #[test]
    fn every_modelled_function_accepts_exactly_the_parameters_it_declares() {
        const PARAMS: [Param; 5] = [
            Param::Input,
            Param::Value,
            Param::Duration,
            Param::Mix,
            Param::SelectedName,
        ];
        for (name, modelled, keys) in modelled_names() {
            let declared: Vec<_> = modelled
                .parameters()
                .iter()
                .map(|key| key.as_str())
                .collect();
            assert_eq!(declared, keys, "{name}");
            // The record of a request with a key the function does not
            // declare.
            let other = match keys {
                [] => "with parameters",
                ["Input"] => "with parameters other than Input",
                ["Value"] => "with parameters other than Value",
                ["Input", "Mix"] => "with parameters other than Input and Mix",
                ["Input", "Value"] => "with parameters other than Input and Value",
                ["Input", "Duration"] => "with parameters other than Input and Duration",
                ["Value", "Input", "Mix"] => "with parameters other than Value, Input and Mix",
                ["Input", "Value", "Duration"] => {
                    "with parameters other than Input, Value and Duration"
                }
                ["Input", "SelectedName", "Value"] => {
                    "with parameters other than Input, SelectedName and Value"
                }
                _ => panic!("{name}: no record for {keys:?}"),
            };
            // Every key it declares, together.
            let query: Vec<_> = keys.iter().map(|key| format!("{key}=1")).collect();
            let query = query.join("&");
            let function = Function {
                name: &name,
                query: &query,
            };
            let Ok(request) = Request::parse(function, modelled.parameters()) else {
                panic!("{name} {query} is not accepted");
            };
            for key in PARAMS {
                let value = keys.contains(&key.as_str()).then_some("1");
                assert_eq!(request.get(key), value, "{name} {key}");
            }
            // Each key alone, and keys that are no parameter's.
            for key in PARAMS
                .map(Param::as_str)
                .into_iter()
                .chain(["input", "INPUT", "Other", "Value "])
            {
                let query = format!("{key}=1");
                let function = Function {
                    name: &name,
                    query: &query,
                };
                match Request::parse(function, modelled.parameters()) {
                    Ok(request) => {
                        assert!(keys.contains(&key), "{name} accepts {key}");
                        assert_eq!(request.parameters.len(), 1, "{name} {key}");
                    }
                    Err(Outcome::Uncharacterised(record)) => {
                        assert!(!keys.contains(&key), "{name} refuses {key}");
                        assert_eq!(record, format!("{name} {other}"), "{name} {key}");
                    }
                    Err(_) => panic!("{name} {key} is not uncharacterised"),
                }
            }
        }
    }

    #[test]
    fn a_record_names_the_function_as_received() {
        let streaming = XML.replace("<streaming>False", "<streaming>True");
        let no_preview = XML.replace("<preview>2</preview>", "<preview></preview>");
        let no_program = XML.replace("<active>1</active>", "");
        for (xml, request, record) in [
            (
                XML,
                "SetStingerGTInput1 Input=1",
                "SetStingerGTInput1 with an input that is not GT",
            ),
            (
                &streaming,
                "StartStreaming",
                "StartStreaming unless streaming is off",
            ),
            (
                &streaming,
                "StopStreaming",
                "StopStreaming unless streaming is off",
            ),
            (&no_preview, "Transition1", "Transition1 without Preview"),
            (
                &no_program,
                "Transition1",
                "Transition1 without a preview or active element",
            ),
            (XML, "SavePreset", "SavePreset without Value"),
            (
                XML,
                "SetText Input=1&Value=x",
                "SetText without SelectedName",
            ),
            (
                XML,
                "SetText Input=1&SelectedName=Headline.Text",
                "SetText without Value",
            ),
        ] {
            changes_nothing(xml, request, &[record]);
        }

        // A configured GT stinger of another title, and the fixture's while
        // it runs.
        let xml = Document::new()
            .input("Colour", "A")
            .input("Colour", "B")
            .input("GT", GT_FIXTURE_TITLE)
            .input("GT", "other.gtzip")
            .to_xml();
        let mut state = State::new(served(&xml));
        let stinger = "FUNCTION Stinger1 Input=2";
        assert_eq!(
            prepared(&mut state, "FUNCTION SetStingerGTInput1 Input=4"),
            COMPLETED
        );
        state.apply_due();
        assert_eq!(prepared(&mut state, stinger), COMPLETED);
        assert_eq!(
            prepared(&mut state, "FUNCTION SetStingerGTInput1 Input=3"),
            COMPLETED
        );
        state.apply_due();
        assert_eq!(prepared(&mut state, stinger), COMPLETED);
        state.step_to(Duration::ZERO);
        assert!(state.gt_stinger.is_some(), "the fixture's stinger runs");
        assert_eq!(prepared(&mut state, stinger), COMPLETED);
        assert_eq!(
            recorded(&state),
            [
                "Stinger1 during a running GT stinger",
                "Stinger1 of an uncaptured GT animation",
            ]
        );
    }

    #[test]
    fn numbers_are_plain_digits_without_a_sign_or_a_leading_zero() {
        assert_eq!(number::<u32>("0"), Some(0));
        assert_eq!(number::<u32>("7"), Some(7));
        assert_eq!(number::<u64>("2000"), Some(2000));
        for text in [
            "", "00", "02", "0002", "+2", "-2", " 2", "2 ", "2.0", "1e3", "\u{662}", "x",
        ] {
            assert_eq!(number::<u64>(text), None, "{text:?}");
        }
        // Too large for the type.
        assert_eq!(number::<u8>("256"), None);
        assert_eq!(number::<u64>("18446744073709551616"), None);
    }

    #[test]
    fn a_title_that_reads_as_a_number_is_not_what_the_number_names() {
        // Titles as the `title-…` scenarios of `added-inputs-20261208` gave
        // a Colour input: the third, the fourth and the fifth read as
        // numbers, and the sixth as one too large to be one.
        let xml = Document::new()
            .input("Colour", "A")
            .input("Colour", "B")
            .input("Colour", "007")
            .input("Colour", "0")
            .input("Colour", "-1")
            .input("Colour", "2147483648")
            .to_xml();
        let mut state = State::new(served(&xml));
        // `title-unlisted-number`: a value that reads as a number names the
        // input with that number, and none when no input has it, whatever
        // input it is the title of. `007` reads as 7.
        for input in ["007", "7", "9"] {
            let command = format!("FUNCTION PreviewInput Input={input}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
            assert_eq!(state.document().text(), xml, "{command}");
        }
        // `title-later-number-behind-zero`: `03` reads as 3, the number of
        // the input titled `007`. `title-past-largest-number`: one more than
        // the largest number a value reads as is a title, and names its
        // input.
        for (input, named) in [("03", 3), ("4", 4), ("2147483648", 6)] {
            let command = format!("FUNCTION PreviewInput Input={input}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
            assert_eq!(state.document().preview(), Some(named), "{command}");
        }
        // `title-zero` and `title-minus-one`: 0 is Preview, which holds the
        // sixth input, and -1 Program, which holds the first: not the fourth
        // and the fifth inputs, whose titles they are.
        let command = "FUNCTION PreviewInput Input=0";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(state.document().preview(), Some(6));
        let command = "FUNCTION PreviewInput Input=%2D1";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(state.document().preview(), Some(1));
        for (query, source) in [
            ("Value=Input&Input=0", "source=\"Preview\""),
            ("Value=Input&Input=%2D1", "source=\"Output\""),
            (
                "Value=Input&Input=2147483648",
                "source=\"Input\" inputNumber=\"6\"",
            ),
            ("Value=Input&Input=03", "source=\"Input\" inputNumber=\"3\""),
            // No input has the number 7, so the row stays.
            (
                "Value=Input&Input=007",
                "source=\"Input\" inputNumber=\"3\"",
            ),
        ] {
            let command = format!("FUNCTION SetOutput2 {query}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{query}");
            let row = output_row("output", 2, source);
            assert!(state.document().text().contains(&row), "{query}");
        }
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn an_input_reads_as_a_number_a_bus_or_nothing_in_a_function_that_acts_on_one() {
        let volume = |state: &State, input| state.document().input_attr(input, "volume");
        // `volume-input-zero` and `volume-input-minus-one` in
        // `bus-inputs-20261208`: 0 is the input on Preview, input 2 here,
        // and -1 the input on Program, input 1.
        let mut state = State::new(served(XML));
        let command = "FUNCTION SetVolume Input=0&Value=50";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(volume(&state, 2).as_deref(), Some("6.25"));
        assert_eq!(volume(&state, 1).as_deref(), Some("100"));
        let command = "FUNCTION SetVolume Input=%2D1&Value=50";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(volume(&state, 1).as_deref(), Some("6.25"));
        // `volume-input-missing`: without `Input`, the input on Preview.
        let command = "FUNCTION SetVolume Value=100";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(volume(&state, 2).as_deref(), Some("100"));
        // `volume-input-empty` and `volume-input-unlisted`: an `Input` that
        // names no input sets none. `volume-input-unlisted-fraction`: nor
        // does vMix then reject a decimal level, as it does for an input it
        // finds.
        let before = state.document().text().to_owned();
        for query in [
            "Input=&Value=75",
            "Input=%20&Value=75",
            "Input=%2D3&Value=75",
            "Input=9&Value=75",
            "Input=9&Value=50.5",
            "Input=&Value=1.5",
        ] {
            let command = format!("FUNCTION SetVolume {query}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{query}");
            assert_eq!(state.document().text(), before, "{query}");
        }
        assert!(state.pending.is_empty());
        assert!(state.uncharacterised_requests.is_empty());
        // Those scenarios send no input a whole level and a decimal one. No
        // capture sends it another level, or none.
        for query in [
            "Input=9",
            "Input=9&Value=",
            "Input=9&Value=loud",
            "Input=&Value=101",
            "Input=9&Value=%2D1",
            "Input=9&Value=.5",
        ] {
            let command = format!("FUNCTION SetVolume {query}");
            let mut state = State::new(served(&before));
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{query}");
            assert_eq!(state.document().text(), before, "{query}");
            assert_eq!(
                recorded(&state),
                ["SetVolume with a Value other than a plain number from 0 to 100"],
                "{query}"
            );
        }
        // A decimal level is rejected for an input the request names, and
        // without `Input`, which names the input on Preview.
        for query in ["Input=2&Value=1.5", "Input=0&Value=1.5", "Value=1.5"] {
            let command = format!("FUNCTION SetVolume {query}");
            assert_eq!(
                acknowledged(&mut state, &command),
                INVALID_PARAMETERS,
                "{query}"
            );
            assert_eq!(state.document().text(), before, "{query}");
        }
        assert!(state.uncharacterised_requests.is_empty());

        // The spellings `output-parameters-20261208` shows naming input 1
        // name it here: `+1`, `01`, ` 1` and `1 ` (`output2-input-plus`,
        // `output2-input-leading-zero`, `output2-input-leading-space`,
        // `output2-input-trailing-space`), and the number behind or before
        // a tab, a line feed, a vertical tab, a form feed or a carriage
        // return (`output2-input-leading-tab` and the scenarios after it).
        // `bus-inputs-20261208` sent these functions two such spellings
        // (`volume-input-plus`, `preview-input-leading-zero`).
        for input in [
            "%2B1", "01", "%201", "1+", "%091", "1%09", "%0A1", "%0B1", "%0C1", "%0D1",
        ] {
            let mut state = State::new(served(XML));
            let command = format!("FUNCTION PreviewInput Input={input}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{input}");
            assert_eq!(state.document().preview(), Some(1), "{input}");
            assert!(state.uncharacterised_requests.is_empty(), "{input}");
            let command = format!("FUNCTION SetVolume Input={input}&Value=50");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{input}");
            assert_eq!(volume(&state, 1).as_deref(), Some("6.25"), "{input}");
        }
        // Preview of the input on Preview moves nothing, and Preview of the
        // input on Program puts it there.
        let mut state = State::new(served(XML));
        let command = "FUNCTION PreviewInput Input=0";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(state.document().text(), XML);
        let command = "FUNCTION PreviewInput Input=%2D1";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(state.document().preview(), Some(1));
        // An `Input` that names no input: `PreviewInput` ignores it, as it
        // does `Input=99` in `missing-preview-input` and the empty one of
        // `preview-input-empty`. A number behind a no-break space is none
        // (`output2-input-leading-no-break-space`), nor is one in any other
        // notation (`output2-input-fraction`, `output2-input-exponent`,
        // `output2-input-hexadecimal`, `output2-input-parenthesised`,
        // `output2-input-full-width`, `output2-input-trailing-letter`).
        let mut state = State::new(served(XML));
        for input in [
            "",
            "%20",
            "%2D3",
            "%C2%A01",
            "1.0",
            "1e0",
            "0x1",
            "%26H1",
            "(1)",
            "%EF%BC%91",
            "1x",
        ] {
            let command = format!("FUNCTION PreviewInput Input={input}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{input:?}");
            assert_eq!(state.document().text(), XML, "{input:?}");
        }
        assert!(state.applied.is_empty());
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn a_function_line_without_a_name_after_a_single_space_changes_nothing() {
        let mut state = State::new(served(XML));
        for command in [
            "FUNCTION",
            "FUNCTION ",
            "FUNCTION  Fade Input=2&Duration=5",
            "FUNCTION\tPreviewInput Input=1",
        ] {
            assert_eq!(prepared(&mut state, command), COMPLETED, "{command:?}");
        }
        assert!(state.pending.is_empty(), "nothing queued");
        state.step_to(Duration::from_secs(10));
        assert_eq!(state.document().text(), XML);
        assert!(state.applied.is_empty());
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(recorded, ["FUNCTION without a name after a single space"]);
    }

    #[test]
    fn levels_are_whole_decimal_or_uncharacterised() {
        assert!(matches!(Level::parse(Some("50")), Level::Whole(50.0)));
        assert!(matches!(Level::parse(Some("0")), Level::Whole(0.0)));
        // The captured rejection, and decimals like it.
        for value in ["100.00000000", "50.5", "0.5"] {
            assert!(
                matches!(Level::parse(Some(value)), Level::Decimal),
                "{value}"
            );
        }
        for value in [
            None,
            Some(""),
            Some("101"),
            Some("-1"),
            Some("5e1"),
            Some(".5"),
            // Spellings no capture used, whole or as a decimal's whole part.
            Some("050"),
            Some("+50"),
            Some("00"),
            Some("050.5"),
            Some("+50.5"),
            Some("50."),
        ] {
            assert!(matches!(Level::parse(value), Level::Other), "{value:?}");
        }
    }

    #[test]
    fn a_manual_preview_applies_at_its_own_instant() {
        let mut state = State::new(served(XML));
        assert_eq!(
            prepared(&mut state, "FUNCTION PreviewInput Input=1"),
            COMPLETED
        );
        assert!(state.applied.is_empty(), "nothing applies before the reply");
        state.step_to(Duration::from_secs(60));
        let effects = &state.applied;
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].elapsed, Duration::ZERO);
        assert_eq!(
            (effects[0].before_program, effects[0].before_preview),
            (Some(1), Some(2))
        );
        assert_eq!((effects[0].program, effects[0].preview), (Some(1), Some(1)));
    }

    #[test]
    fn a_fade_keeps_program_until_its_duration() {
        let mut state = State::new(served(XML));
        let fade = "FUNCTION Fade Input=2&Duration=2000";
        assert_eq!(prepared(&mut state, fade), COMPLETED);
        state.step_to(Duration::from_millis(1999));
        assert_eq!(state.document().program(), Some(1));
        state.step_to(Duration::from_millis(2000));
        assert_eq!(state.document().program(), Some(2));
        assert!(
            state
                .document()
                .text()
                .contains("<unknown preserved=\"yes\" />")
        );
    }

    #[test]
    fn rejections_and_uncharacterised_requests_change_nothing() {
        let mut state = State::new(served(XML));
        for (command, reply) in [
            ("FUNCTION NotReal Input=2", COMPLETED),
            (
                "FUNCTION SetVolumeFade Input=1&Value=50&Duration=1000",
                INVALID_PARAMETERS,
            ),
            (
                "FUNCTION SetVolume Input=1&Value=100.00000000",
                INVALID_PARAMETERS,
            ),
            ("FUNCTION SetMasterVolume Value=50.5", INVALID_PARAMETERS),
            ("FUNCTION SetVolume Input=1&Value=loud", COMPLETED),
            ("FUNCTION Merge", COMPLETED),
            ("FUNCTION Merge Input=9&Duration=100", COMPLETED),
            ("FUNCTION Wipe Input=2&Duration=fast", COMPLETED),
            ("FUNCTION Cut Input=2&Mix=1", COMPLETED),
            ("FUNCTION Cut Input=1", COMPLETED),
            ("FUNCTION SetVolumeFade Input=1&Value=50%2C0", COMPLETED),
            (
                "FUNCTION SetVolumeFade Input=1&Value=99%2C18446744073709551615",
                COMPLETED,
            ),
            ("FUNCTION SoloAllOff", COMPLETED),
            ("FUNCTION Solo Input=1", COMPLETED),
            ("FUNCTION AudioBusOn Input=1&Value=M", COMPLETED),
            ("FUNCTION AudioBusOff Input=1&Value=A", COMPLETED),
            ("FUNCTION MasterAudio", COMPLETED),
            ("FUNCTION Stinger2", COMPLETED),
            ("FUNCTION Transition3", COMPLETED),
            ("FUNCTION OverlayInput1Zoom Input=2", COMPLETED),
            ("FUNCTION OverlayInput2In Input=2", COMPLETED),
            ("FUNCTION OverlayInput1Out", COMPLETED),
            ("FUNCTION OverlayInput1", COMPLETED),
            ("FUNCTION PreviewInput Input=1&Mix=one", COMPLETED),
            ("FUNCTION ActiveInput Input=2&Mix=2", COMPLETED),
            ("FUNCTION AudioOff", COMPLETED),
            ("FUNCTION AudioOff Input=Nobody", COMPLETED),
            ("FUNCTION OpenPreset", COMPLETED),
            (
                "FUNCTION SetText Input=1&SelectedName=Headline.Text&Value=x",
                COMPLETED,
            ),
            ("FUNCTION AddInput Value=Video|clip.mp4", COMPLETED),
            ("FUNCTION PTZMoveToVirtualInputPosition Input=1", COMPLETED),
            ("FUNCTION SetOutput2", OBJECT_REFERENCE),
            ("FUNCTION SetOutput2 Value=Preview", COMPLETED),
        ] {
            assert_eq!(prepared(&mut state, command), reply, "{command}");
        }
        // Captured no-ops change nothing either, and are not recorded.
        for command in [
            "FUNCTION PreviewInput Input=99",
            "FUNCTION PreviewInput Input=1&Mix=99",
            // `preview-input-mix-number` in `bus-inputs-20261208`: a mix
            // the document does not list.
            "FUNCTION PreviewInput Input=1&Mix=2",
            "FUNCTION CutDirect Input=1",
            // `cut-direct-input-empty` and `cut-direct-input-unlisted` in
            // `bus-inputs-20261208`, and a text that is no input's title.
            "FUNCTION CutDirect Input=",
            "FUNCTION CutDirect Input=9",
            "FUNCTION CutDirect Input=Nobody",
            // `audio-input-empty` and `audio-input-unlisted`.
            "FUNCTION AudioOn Input=",
            "FUNCTION AudioOn Input=9",
            "FUNCTION StopStreaming",
            // `to-current-200ms` in `volume-fades-20261206`.
            "FUNCTION SetVolumeFade Input=1&Value=100%2C200",
            // `output2-input-unlisted` in `output-sources-20261207`.
            "FUNCTION SetOutput2 Value=Input&Input=22",
        ] {
            assert_eq!(prepared(&mut state, command), COMPLETED, "{command}");
        }
        assert!(state.pending.is_empty(), "nothing queued");
        state.step_to(Duration::from_secs(10));
        assert_eq!(state.document().text(), XML);
        assert!(state.applied.is_empty());
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            [
                "ActiveInput for a mix the document does not list",
                "AddInput of a type other than Colour",
                "AudioBusOff",
                "AudioBusOn with a Value other than a bus letter from A to G",
                "AudioOff with an Input that names no input",
                "AudioOff without Input",
                "Cut of the input on Program",
                "Cut with parameters other than Input",
                "MasterAudio without a master bus",
                "Merge with an Input that names no input",
                "Merge without Input",
                "NotReal",
                "OpenPreset without Value",
                "OverlayInput1 without Input",
                "OverlayInput1Zoom",
                "OverlayInput2In, naming no overlay channel",
                "OverlayInputOut on an empty channel",
                "PTZMoveToVirtualInputPosition of an input that is not virtual",
                "PreviewInput with a Mix other than a plain number",
                "SetOutput2 without its output element",
                "SetText of a field the input lacks",
                "SetVolume with a Value other than a plain number from 0 to 100",
                "SetVolumeFade over no time",
                "SetVolumeFade too slow to move the fader",
                "Solo of an input without audio",
                "SoloAllOff unless exactly one input is soloed",
                "Stinger2 without Input",
                "Transition3 without a button duration",
                "Wipe with a Duration other than a plain number",
            ]
        );
    }

    /// Requests no capture sent, each with the record it makes on the
    /// baseline document, Program 1 and Preview 4: with a parameter no
    /// capture of the function used, with a query part that is not
    /// `Key=Value`, with a number spelt as no capture spells one, with a
    /// `Mix` no capture of the function sent, or with an `Input` that names
    /// no input in a function no capture sends one to. A lenient reading
    /// performed most of them, as if the parameter were absent or the number
    /// plain.
    const UNCAPTURED_SHAPES: [(&str, &str); 43] = [
        // Parameters no capture used.
        (
            "FUNCTION CutDirect Input=3&Mix=1",
            "CutDirect with parameters other than Input",
        ),
        (
            "FUNCTION Fade Input=3&Duration=100&Mix=1",
            "Fade with parameters other than Input and Duration",
        ),
        (
            "FUNCTION Merge Input=3&Mix=1",
            "Merge with parameters other than Input and Duration",
        ),
        (
            "FUNCTION Stinger1 Input=3&Mix=1",
            "Stinger1 with parameters other than Input",
        ),
        (
            "FUNCTION Transition1 Mix=1",
            "Transition1 with parameters other than Input and Duration",
        ),
        (
            "FUNCTION OverlayInput1In Input=5&Mix=1",
            "OverlayInput1In with parameters other than Input",
        ),
        (
            "FUNCTION PreviewInput Input=3&mix=1",
            "PreviewInput with parameters other than Input and Mix",
        ),
        (
            "FUNCTION PreviewInput Input=3&Mix=1&Mix=0",
            "PreviewInput with a repeated parameter",
        ),
        (
            "FUNCTION PreviewInput Input=3&Mix=0&Mix=1",
            "PreviewInput with a repeated parameter",
        ),
        (
            "FUNCTION ActiveInput Input=3&mix=1",
            "ActiveInput with parameters other than Input and Mix",
        ),
        (
            "FUNCTION ActiveInput Input=3&Mix=0&Mix=0",
            "ActiveInput with a repeated parameter",
        ),
        // `ActiveInput` for a mix the document does not list: every such
        // request of the captures is a `PreviewInput`.
        (
            "FUNCTION ActiveInput Input=3&Mix=1",
            "ActiveInput for a mix the document does not list",
        ),
        (
            "FUNCTION ActiveInput Input=3&Mix=99",
            "ActiveInput for a mix the document does not list",
        ),
        ("FUNCTION Cut Mix=1", "Cut with parameters other than Input"),
        // Parts the parser dropped or did not match.
        (
            "FUNCTION Fade input=3&duration=100",
            "Fade with parameters other than Input and Duration",
        ),
        (
            "FUNCTION Fade  Input=3&Duration=100",
            "Fade with parameters other than Input and Duration",
        ),
        (
            "FUNCTION Fade Input",
            "Fade with a query part that is not Key=Value",
        ),
        (
            "FUNCTION Fade Input%3D3",
            "Fade with a query part that is not Key=Value",
        ),
        (
            "FUNCTION Cut junk",
            "Cut with a query part that is not Key=Value",
        ),
        (
            "FUNCTION Cut Input",
            "Cut with a query part that is not Key=Value",
        ),
        // Number spellings and channels.
        ("FUNCTION Transition02", "Transition02"),
        ("FUNCTION Transition+2", "Transition+2"),
        ("FUNCTION Transition0002", "Transition0002"),
        ("FUNCTION Stinger01 Input=3", "Stinger01"),
        ("FUNCTION Stinger+1 Input=3", "Stinger+1"),
        ("FUNCTION OverlayInput01In Input=5", "OverlayInput01In"),
        ("FUNCTION OverlayInput0001 Input=5", "OverlayInput0001"),
        ("FUNCTION OverlayInput+1In Input=5", "OverlayInput+1In"),
        (
            "FUNCTION Fade Input=3&Duration=%2B500",
            "Fade with a Duration other than a plain number",
        ),
        (
            "FUNCTION Fade Input=3&Duration=0500",
            "Fade with a Duration other than a plain number",
        ),
        (
            "FUNCTION SetVolumeFade Input=1&Value=50,%2B200",
            "SetVolumeFade with a duration other than a plain number",
        ),
        (
            "FUNCTION SetVolumeFade Input=1&Value=50,0200",
            "SetVolumeFade with a duration other than a plain number",
        ),
        (
            "FUNCTION SetVolume Input=1&Value=050",
            "SetVolume with a Value other than a plain number from 0 to 100",
        ),
        (
            "FUNCTION SetVolume Input=1&Value=%2B50",
            "SetVolume with a Value other than a plain number from 0 to 100",
        ),
        ("FUNCTION OverlayInput9In Input=5", "OverlayInput9In"),
        ("FUNCTION OverlayInput16 Input=5", "OverlayInput16"),
        // A `Mix` of `PreviewInput` or `ActiveInput` spelt as no capture of
        // them spells one.
        (
            "FUNCTION PreviewInput Input=3&Mix=01",
            "PreviewInput with a Mix other than a plain number",
        ),
        (
            "FUNCTION PreviewInput Input=3&Mix=%2B1",
            "PreviewInput with a Mix other than a plain number",
        ),
        (
            "FUNCTION PreviewInput Input=3&Mix=",
            "PreviewInput with a Mix other than a plain number",
        ),
        (
            "FUNCTION ActiveInput Input=3&Mix=%201",
            "ActiveInput with a Mix other than a plain number",
        ),
        (
            "FUNCTION ActiveInput Input=3&Mix=%2D1",
            "ActiveInput with a Mix other than a plain number",
        ),
        // An `Input` that names no input, in a function no capture sends
        // one to.
        (
            "FUNCTION OverlayInput1 Input=-5",
            "OverlayInput1 with an Input that names no input",
        ),
        (
            "FUNCTION AudioOff Input=-5",
            "AudioOff with an Input that names no input",
        ),
    ];

    #[test]
    fn parameters_and_spellings_no_capture_used_change_nothing() {
        let further = [
            (
                "FUNCTION OverlayInput1Out Input=5",
                "OverlayInput1Out with parameters",
            ),
            ("FUNCTION FadeToBlack Mix=1", "FadeToBlack with parameters"),
            (
                "FUNCTION SetText Input=1&SelectedName=Headline.Text&Value=x&Mix=1",
                "SetText with parameters other than Input, SelectedName and Value",
            ),
            (
                "FUNCTION Fade Input=3&Input=4",
                "Fade with a repeated parameter",
            ),
            (
                "FUNCTION Fade Input=3&",
                "Fade with a query part that is not Key=Value",
            ),
            ("FUNCTION Transition5", "Transition5"),
            ("FUNCTION Stinger5 Input=3", "Stinger5"),
            ("FUNCTION OverlayInput0In Input=5", "OverlayInput0In"),
            // A function no capture sent is recorded by name, whatever its
            // query.
            ("FUNCTION PTZMoveUp junk", "PTZMoveUp"),
            ("FUNCTION OverlayInput9In Input=5&Mix=1", "OverlayInput9In"),
        ];
        for (command, record) in UNCAPTURED_SHAPES.into_iter().chain(further) {
            let mut state = State::new(served(BASELINE_XML));
            let mut receiver = state.signals.pushes.subscribe();
            assert_eq!(prepared(&mut state, command), COMPLETED, "{command}");
            state.step_to(Duration::from_secs(10));
            assert_eq!(state.document().text(), BASELINE_XML, "{command}");
            assert!(state.applied.is_empty(), "{command}");
            assert!(sent(&mut receiver).is_empty(), "{command}");
            let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
            assert_eq!(recorded, [record], "{command}");
        }
    }

    #[test]
    fn an_edit_of_what_the_document_lacks_is_uncharacterised() {
        let audio = XML
            .replace(
                "volume=\"100\" />",
                "volume=\"100\" solo=\"False\" soloPFL=\"False\" />",
            )
            .replace(
                "<streaming>",
                "<audio><master volume=\"100\" muted=\"False\" headphonesVolume=\"100\" />\
                 </audio><streaming>",
            );
        // A document without inputs names none on a bus or an overlay, so
        // the cases that drop the inputs drop those elements too.
        let listing = audio
            .find("<inputs>")
            .zip(audio.find("<fadeToBlack>"))
            .map(|(start, end)| audio[start..end].to_owned())
            .expect("the inputs, the overlays and the buses");
        let preset_and_listing = format!("<preset>test</preset>{listing}");
        // Each modelled function that edits an element or attribute, with
        // what the document lacks: a text it no longer holds and what
        // replaces that text, then the command and what is recorded.
        let without_audio = |name: &str| format!("{name} of an input without audio");
        let without_buses = |name: &str| format!("{name} without a preview or active element");
        let without_inputs = |name: &str| format!("{name} without Program and Preview");
        let without_master = |name: &str| format!("{name} without a master bus");
        let unrecorded = |change: &str| format!("{change} that the document cannot record");
        let cases = [
            (
                "<preview>2</preview>",
                "",
                "PreviewInput Input=1",
                "PreviewInput without a preview element".to_owned(),
            ),
            (
                "<active>1</active>",
                "",
                "CutDirect Input=2",
                "CutDirect without an active element".to_owned(),
            ),
            (
                "<active>1</active>",
                "",
                "Cut",
                "Cut without Program and Preview".to_owned(),
            ),
            (
                "<active>1</active>",
                "",
                "Fade Input=2&Duration=500",
                without_buses("Fade"),
            ),
            (
                "<preview>2</preview>",
                "",
                "Merge Input=2",
                without_buses("Merge"),
            ),
            (
                "<active>1</active>",
                "",
                "Zoom Input=2",
                without_buses("Zoom"),
            ),
            (
                "<active>1</active>",
                "",
                "Wipe Input=2",
                without_buses("Wipe"),
            ),
            (
                "<active>1</active>",
                "",
                "Slide Input=2",
                without_buses("Slide"),
            ),
            (
                "<active>1</active>",
                "",
                "Transition1",
                without_buses("Transition1"),
            ),
            (
                "<active>1</active>",
                "",
                "Stinger1 Input=2",
                without_buses("Stinger1"),
            ),
            // A bus that holds no input, which no captured document has.
            (
                "<preview>2</preview>",
                "<preview></preview>",
                "PreviewInput Input=1",
                "PreviewInput without Preview".to_owned(),
            ),
            (
                "<active>1</active>",
                "<active></active>",
                "CutDirect Input=2",
                "CutDirect without Program".to_owned(),
            ),
            (
                "<preview>2</preview>",
                "<preview></preview>",
                "Cut Input=2",
                without_inputs("Cut"),
            ),
            (
                "<active>1</active>",
                "<active></active>",
                "Fade Input=2&Duration=500",
                without_inputs("Fade"),
            ),
            (
                "<preview>2</preview>",
                "<preview></preview>",
                "Merge Input=2",
                without_inputs("Merge"),
            ),
            (
                "<active>1</active>",
                "<active></active>",
                "Transition1",
                without_inputs("Transition1"),
            ),
            (
                "<active>1</active>",
                "<active></active>",
                "Stinger1 Input=2",
                without_inputs("Stinger1"),
            ),
            (
                "<preview>2</preview>",
                "<preview></preview>",
                "SetVolume Input=0&Value=50",
                "SetVolume of the input on Preview without Preview".to_owned(),
            ),
            (
                "<active>1</active>",
                "<active></active>",
                "SetVolume Input=-1&Value=50",
                "SetVolume of the input on Program without Program".to_owned(),
            ),
            (
                "<preview>2</preview>",
                "<preview></preview>",
                "SetVolume Value=50",
                "SetVolume without Input or Preview".to_owned(),
            ),
            (
                "<overlay number=\"1\" />",
                "",
                "OverlayInput1In Input=2",
                "OverlayInput1In, naming no overlay channel".to_owned(),
            ),
            (
                " volume=\"100\" solo",
                " solo",
                "SetVolume Input=1&Value=50",
                without_audio("SetVolume"),
            ),
            (
                " volume=\"100\" solo",
                " solo",
                "SetVolumeFade Input=1&Value=50%2C200",
                without_audio("SetVolumeFade"),
            ),
            (
                " muted=\"False\" volume",
                " volume",
                "AudioOn Input=1",
                without_audio("AudioOn"),
            ),
            (
                " muted=\"False\" volume",
                " volume",
                "AudioOff Input=1",
                without_audio("AudioOff"),
            ),
            (
                " muted=\"False\" volume",
                " volume",
                "Audio Input=1",
                without_audio("Audio"),
            ),
            (
                " solo=\"False\"",
                "",
                "SoloOn Input=1",
                without_audio("SoloOn"),
            ),
            (
                " solo=\"False\"",
                "",
                "SoloOff Input=1",
                without_audio("SoloOff"),
            ),
            (" solo=\"False\"", "", "Solo Input=1", without_audio("Solo")),
            (
                " soloPFL=\"False\"",
                "",
                "SoloPFL Input=1",
                without_audio("SoloPFL"),
            ),
            (
                "<master volume=\"100\" ",
                "<master ",
                "SetMasterVolume Value=50",
                without_master("SetMasterVolume"),
            ),
            (
                " headphonesVolume=\"100\"",
                "",
                "SetHeadphonesVolume Value=50",
                without_master("SetHeadphonesVolume"),
            ),
            (
                " muted=\"False\" headphonesVolume",
                " headphonesVolume",
                "MasterAudioOn",
                without_master("MasterAudioOn"),
            ),
            (
                " muted=\"False\" headphonesVolume",
                " headphonesVolume",
                "MasterAudioOff",
                without_master("MasterAudioOff"),
            ),
            (
                " muted=\"False\" headphonesVolume",
                " headphonesVolume",
                "MasterAudio",
                without_master("MasterAudio"),
            ),
            (
                "<fadeToBlack>False</fadeToBlack>",
                "",
                "FadeToBlack",
                "FadeToBlack without a fadeToBlack element".to_owned(),
            ),
            (
                "<streaming>False</streaming>",
                "",
                "StartStreaming",
                "StartStreaming unless streaming is off".to_owned(),
            ),
            (
                listing.as_str(),
                "<inputs />",
                "AddInput Value=Colour|Red",
                "AddInput to a document without inputs".to_owned(),
            ),
            (
                " shortTitle=\"A\"",
                "",
                "SetInputName Input=1&Value=X",
                "SetInputName of an input without a title or short title".to_owned(),
            ),
            (
                "",
                "",
                "SetText Input=1&SelectedName=Headline.Text&Value=x",
                "SetText of a field the input lacks".to_owned(),
            ),
            // Found missing only when the effect applies.
            // An input after the one removed has no number. No bus can
            // name it, so it is a third input beside one on no bus.
            (
                "</inputs>",
                "<input key=\"c\" number=\"3\" type=\"Colour\" title=\"C\" />\
                 <input key=\"d\" type=\"Colour\" title=\"D\" /></inputs>",
                "RemoveInput Input=3",
                unrecorded("an input removal"),
            ),
            (
                preset_and_listing.as_str(),
                "",
                "SavePreset Value=saved",
                unrecorded("a saved preset"),
            ),
        ];
        for (missing, replacement, command, record) in cases {
            let xml = audio.replacen(missing, replacement, 1);
            assert!(missing.is_empty() || xml != audio, "{command}");
            let mut state = State::new(served(&xml));
            let command = format!("FUNCTION {command}");
            assert_eq!(prepared(&mut state, &command), COMPLETED, "{command}");
            state.step_to(Duration::from_secs(10));
            assert_eq!(state.document().text(), xml, "{command}");
            assert!(state.applied.is_empty(), "{command}");
            let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
            assert_eq!(recorded, [record], "{command}");
        }
    }

    #[test]
    fn the_captured_shapes_beside_them_are_performed() {
        // `slot-ignores-parameters` in `drive-20261123-corrected`: button 2,
        // a 1000 ms Merge, takes Preview whatever the request names.
        for (command, input, duration) in [
            ("FUNCTION Transition2 Input=3&Duration=2000", 4, 1000),
            // `fade` in `drive-20261123-corrected`.
            ("FUNCTION Fade Input=3&Duration=2000", 3, 2000),
            // `stinger-unconfigured` in `drive-20261123-corrected`.
            ("FUNCTION Stinger1 Input=3", 3, 500),
        ] {
            let mut state = State::new(served(BASELINE_XML));
            assert_eq!(prepared(&mut state, command), COMPLETED, "{command}");
            state.step_to(Duration::from_millis(duration - 1));
            assert_eq!(state.document().program(), Some(1), "{command}");
            state.step_to(Duration::from_millis(duration));
            assert_eq!(state.document().program(), Some(input), "{command}");
            assert!(state.uncharacterised_requests.is_empty(), "{command}");
        }

        // `main-mix` in `edges-20261123`.
        let mut state = State::new(served(BASELINE_XML));
        let command = "FUNCTION PreviewInput Input=3&Mix=0";
        assert_eq!(prepared(&mut state, command), COMPLETED);
        state.step_to(Duration::from_secs(1));
        assert_eq!(state.document().preview(), Some(3));
        // `overlay-in` in `events-20261123`, and the last channel the
        // `OverlayInput` functions name.
        for (channel, at) in [(1, 2), (8, 3)] {
            let command = format!("FUNCTION OverlayInput{channel}In Input=5");
            assert_eq!(prepared(&mut state, &command), COMPLETED);
            state.step_to(Duration::from_secs(at));
            assert_eq!(state.document().overlay(channel), Some(5), "{command}");
        }
        assert!(state.uncharacterised_requests.is_empty());

        // `output2-input-leading-tab` in `output-parameters-20261208`: a
        // number behind a tab names its input.
        let mut state = State::new(served(BASELINE_XML));
        let command = "FUNCTION PreviewInput Input=%091";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(state.document().preview(), Some(1));
        let command = "FUNCTION SetVolume Input=%092&Value=50";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(volume(&state, 2).as_deref(), Some("6.25"));
        // Ignored, as the captures show: a title behind a space
        // (`output2-input-title-leading-space`), `PreviewInput` for a mix the
        // document does not list (`missing-mix` in `edges-20261123`), and an
        // `Input` that names no input in `OverlayInput1In`
        // (`overlay-input-unlisted` in `bus-inputs-20261208`).
        let before = state.document().text().to_owned();
        let effects = state.applied.len();
        for command in [
            "FUNCTION PreviewInput Input=%20NDI%20Camera3%20%28Chan%201%29",
            "FUNCTION PreviewInput Input=3&Mix=1",
            "FUNCTION PreviewInput Input=3%0A&Mix=99",
            "FUNCTION OverlayInput1In Input=-5",
        ] {
            assert_eq!(acknowledged(&mut state, command), COMPLETED, "{command}");
        }
        state.step_to(Duration::from_secs(10));
        assert_eq!(state.document().text(), before);
        assert_eq!(state.applied.len(), effects);
        assert!(state.uncharacterised_requests.is_empty());
    }

    /// The six `SetOutput…` functions, each with the `type` and `number` of
    /// the row it changes.
    const OUTPUT_FUNCTIONS: [(&str, &str, u32); 6] = [
        ("SetOutput2", "output", 2),
        ("SetOutput3", "output", 3),
        ("SetOutput4", "output", 4),
        ("SetOutputExternal2", "output", 2),
        ("SetOutputFullscreen", "fullscreen", 1),
        ("SetOutputFullscreen2", "fullscreen", 2),
    ];

    /// The row of output `number` of type `kind` as the captures write it:
    /// `source` is its `source` attribute and what follows it.
    fn output_row(kind: &str, number: u32, source: &str) -> String {
        format!("<output type=\"{kind}\" number=\"{number}\" {source} />")
    }

    /// The baseline document with the row of output `number` of type `kind`
    /// showing `source`, written as in [`output_row`].
    fn baseline_showing(kind: &str, number: u32, source: &str) -> String {
        let baseline = output_row(kind, number, "source=\"Output\"");
        assert!(BASELINE_XML.contains(&baseline), "{baseline}");
        BASELINE_XML.replace(&baseline, &output_row(kind, number, source))
    }

    /// Prepare the FUNCTION line `command` and apply what is due at its
    /// reply, as a connection does once it has written the reply.
    fn acknowledged(state: &mut State, command: &str) -> &'static str {
        let reply = prepared(state, command);
        state.apply_due();
        reply
    }

    #[test]
    fn each_output_function_changes_its_own_row_at_the_reply() {
        // The `…-preview` and `…-input` scenarios of
        // `output-sources-20261207`, and the `Value=Output` that restores
        // each.
        for (name, kind, number) in OUTPUT_FUNCTIONS {
            let mut state = State::new(served(BASELINE_XML));
            let mut receiver = state.signals.pushes.subscribe();
            for (query, source) in [
                ("Value=Preview", "source=\"Preview\""),
                ("Value=Input&Input=1", "source=\"Input\" inputNumber=\"1\""),
                ("Value=Output", "source=\"Output\""),
            ] {
                let command = format!("FUNCTION {name} {query}");
                assert_eq!(prepared(&mut state, &command), COMPLETED, "{command}");
                assert_eq!(state.pending.len(), 1, "{command}");
                state.apply_due();
                assert_eq!(
                    state.document().text(),
                    baseline_showing(kind, number, source),
                    "{command}"
                );
            }
            assert_eq!(state.document().text(), BASELINE_XML, "{name}");
            let row = |source: &str, input| EffectKind::Output {
                output_type: kind.to_owned(),
                number,
                source: source.to_owned(),
                input,
                mix: None,
            };
            let effects: Vec<_> = state
                .applied
                .iter()
                .map(|effect| (effect.elapsed, effect.kind.clone()))
                .collect();
            assert_eq!(
                effects,
                [
                    row("Preview", None),
                    row("Input", Some(1)),
                    row("Output", None)
                ]
                .map(|kind| (Duration::ZERO, kind)),
                "{name}"
            );
            assert!(sent(&mut receiver).is_empty(), "{name}");
            assert!(state.uncharacterised_requests.is_empty(), "{name}");
        }
    }

    #[test]
    fn an_output_shows_the_source_its_value_names() {
        let mut state = State::new(served(BASELINE_XML));
        let mut receiver = state.signals.pushes.subscribe();
        // The queries `output-sources-20261207` sent `SetOutput2`, each with
        // the row its `XML` samples show.
        let cases = [
            // `output2-sequence`, in its order: no row keeps an attribute of
            // the source before it.
            ("Value=Preview", "source=\"Preview\""),
            ("Value=Input&Input=1", "source=\"Input\" inputNumber=\"1\""),
            ("Value=MultiView", "source=\"MultiView\""),
            ("Value=Mix&Mix=1", "source=\"Mix\" mix=\"1\""),
            ("Value=Replay", "source=\"Replay\""),
            ("Value=Input&Input=1", "source=\"Input\" inputNumber=\"1\""),
            ("Value=Output", "source=\"Output\""),
            // `output2-mix-0` and `output2-mix-2`.
            ("Value=Mix&Mix=0", "source=\"Mix\" mix=\"0\""),
            ("Value=Mix&Mix=2", "source=\"Mix\" mix=\"2\""),
            // `output2-value-other-case`.
            ("Value=multiview", "source=\"MultiView\""),
            // `output2-value-unknown-after-multiview`.
            ("Value=CaptureProbe", "source=\"Preview\""),
            ("Value=Output", "source=\"Output\""),
            // `output2-value-unknown` and `output2-value-empty`.
            ("Value=CaptureProbe", "source=\"Preview\""),
            ("Value=Output", "source=\"Output\""),
            ("Value=", "source=\"Preview\""),
            // `output2-input-key`, `output2-input-key-other-case` and
            // `output2-input-title`: the row holds the input's number.
            (
                "Value=Input&Input=4d08c3c4%2Ddfd4%2D49db%2D9cf0%2D6712760c87f8",
                "source=\"Input\" inputNumber=\"1\"",
            ),
            ("Value=Output", "source=\"Output\""),
            (
                "Value=Input&Input=4D08C3C4%2DDFD4%2D49DB%2D9CF0%2D6712760C87F8",
                "source=\"Input\" inputNumber=\"1\"",
            ),
            ("Value=Output", "source=\"Output\""),
            (
                "Value=Input&Input=NDI%20Camera1%20%28Chan%201%29",
                "source=\"Input\" inputNumber=\"1\"",
            ),
            // Another input, by its key in upper case and by its title.
            (
                "Value=Input&Input=7C40A4D9%2DD8C2%2D4BDC%2DB349%2DB62C8B4EDCE3",
                "source=\"Input\" inputNumber=\"2\"",
            ),
            (
                "Value=Input&Input=NDI%20Camera5%20%28Chan%201%29",
                "source=\"Input\" inputNumber=\"5\"",
            ),
            // The other spellings of each source's name.
            ("Value=PREVIEW", "source=\"Preview\""),
            ("Value=input&Input=3", "source=\"Input\" inputNumber=\"3\""),
            ("Value=MIX&Mix=1", "source=\"Mix\" mix=\"1\""),
            ("Value=replay", "source=\"Replay\""),
            ("Value=output", "source=\"Output\""),
        ];
        for (index, (query, source)) in cases.into_iter().enumerate() {
            let command = format!("FUNCTION SetOutput2 {query}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
            assert_eq!(
                state.document().text(),
                baseline_showing("output", 2, source),
                "{command}"
            );
            assert_eq!(state.applied.len(), index + 1, "{command}");
        }
        assert_eq!(state.document().text(), BASELINE_XML);
        assert!(sent(&mut receiver).is_empty());
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn output_requests_that_change_nothing_as_captured_are_not_recorded() {
        for (name, _, _) in OUTPUT_FUNCTIONS {
            let mut state = State::new(served(BASELINE_XML));
            let mut receiver = state.signals.pushes.subscribe();
            // `output2-value-missing`: the function without a query.
            let bare = format!("FUNCTION {name}");
            assert_eq!(acknowledged(&mut state, &bare), OBJECT_REFERENCE, "{name}");
            for query in [
                // `output2-output`: the source the output shows already.
                "Value=Output",
                // `output2-input-unlisted`: the baseline lists 21 inputs.
                "Value=Input&Input=22",
                // `output2-input-title-other-case`.
                "Value=Input&Input=ndi%20cAMERA1%20%28cHAN%201%29",
            ] {
                let command = format!("FUNCTION {name} {query}");
                assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
            }
            assert!(state.pending.is_empty(), "{name}");
            assert_eq!(state.document().text(), BASELINE_XML, "{name}");
            assert!(state.applied.is_empty(), "{name}");
            assert!(sent(&mut receiver).is_empty(), "{name}");
            assert!(state.uncharacterised_requests.is_empty(), "{name}");
        }

        // An output showing another source is asked for it again.
        let mut state = State::new(served(BASELINE_XML));
        for query in ["Value=Mix&Mix=1", "Value=Mix&Mix=1", "Value=mix&Mix=1"] {
            let command = format!("FUNCTION SetOutput3 {query}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
        }
        assert_eq!(
            state.document().text(),
            baseline_showing("output", 3, "source=\"Mix\" mix=\"1\"")
        );
        assert_eq!(state.applied.len(), 1);
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn output_requests_no_session_shows_change_nothing() {
        let range = "with a Mix below -8 or above 1000";
        let unread = "with a Mix of 2147483647 that its Value does not read";
        let no_value = "with a Mix of 2147483647 and no Value";
        let shapes = [
            // A `Mix` outside the ranges that `output2-mix-sweep` and
            // `output2-mix-negative-sweep` of `output-parameters-20261208`
            // cover, short of the largest number, which vMix refuses.
            ("SetOutput2 Value=Mix&Mix=%2D9", range),
            ("SetOutput2 Value=Mix&Mix=%2D2147483648", range),
            ("SetOutput2 Value=Mix&Mix=1001", range),
            ("SetOutput2 Value=mix&Mix=2147483646", range),
            // The largest number where no capture shows whether vMix reads
            // it: with a `Value` that names another source, and without one.
            ("SetOutput2 Value=Preview&Mix=2147483647", unread),
            ("SetOutput3 Value=Input&Input=2&Mix=2147483647", unread),
            ("SetOutput4 Value=&Mix=%2B2147483647", unread),
            ("SetOutputFullscreen2 Mix=2147483647", no_value),
            ("SetOutputExternal2 Input=2&Mix=%202147483647", no_value),
        ];
        let named = shapes.map(|(command, record)| {
            let name = command.split(' ').next().unwrap_or(command);
            (command, format!("{name} {record}"))
        });
        // The query rules of every modelled function, and names no capture
        // sent.
        let further = [
            (
                "SetOutput2 value=Preview",
                "SetOutput2 with parameters other than Value, Input and Mix",
            ),
            (
                "SetOutput2 Value=Preview&Duration=500",
                "SetOutput2 with parameters other than Value, Input and Mix",
            ),
            (
                "SetOutput2 Value=Preview&Value=Output",
                "SetOutput2 with a repeated parameter",
            ),
            (
                "SetOutput2 Preview",
                "SetOutput2 with a query part that is not Key=Value",
            ),
            ("SetOutput Value=Preview", "SetOutput"),
            ("SetOutput1 Value=Preview", "SetOutput1"),
            ("SetOutput5 Value=Preview", "SetOutput5"),
            ("SetOutput02 Value=Preview", "SetOutput02"),
            ("SetOutputExternal Value=Preview", "SetOutputExternal"),
            ("SetOutputExternal3 Value=Preview", "SetOutputExternal3"),
            ("SetOutputFullscreen1 Value=Preview", "SetOutputFullscreen1"),
            ("SetOutputFullscreen3 Value=Preview", "SetOutputFullscreen3"),
            ("setoutput2 Value=Preview", "setoutput2"),
        ]
        .map(|(command, record)| (command, record.to_owned()));
        // Output 2 shows input 1, so that a request performed by a lenient
        // reading would change the document.
        let showing = baseline_showing("output", 2, "source=\"Input\" inputNumber=\"1\"");
        for (command, record) in named.into_iter().chain(further) {
            let mut state = State::new(served(&showing));
            let mut receiver = state.signals.pushes.subscribe();
            let command = format!("FUNCTION {command}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
            state.step_to(Duration::from_secs(10));
            assert_eq!(state.document().text(), showing, "{command}");
            assert!(state.applied.is_empty(), "{command}");
            assert!(sent(&mut receiver).is_empty(), "{command}");
            let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
            assert_eq!(recorded, [record], "{command}");
        }
    }

    #[test]
    fn an_output_request_reads_its_parameters_as_the_second_session_shows() {
        // Each scenario of `output-parameters-20261208` after its 29th set
        // output 2 to MultiView and then sent one request: the row its `XML`
        // samples show after it.
        const KEY: &str = "4d08c3c4-dfd4-49db-9cf0-6712760c87f8";
        const FIELDS: &str =
            "%7B0x4d08c3c4,0xdfd4,0x49db,%7B0x9c,0xf0,0x67,0x12,0x76,0x0c,0x87,0xf8%7D%7D";
        let preview = "source=\"Preview\"";
        let output = "source=\"Output\"";
        let multiview = "source=\"MultiView\"";
        let first = "source=\"Input\" inputNumber=\"1\"";
        let main_mix = "source=\"Mix\" mix=\"0\"";
        let second_mix = "source=\"Mix\" mix=\"1\"";
        let cases = [
            // `output2-input-zero` and `output2-input-minus-one`: Preview and
            // Output, and no input's number.
            ("Value=Input&Input=0".to_owned(), preview),
            ("Value=Input&Input=%2D1".to_owned(), output),
            // `output2-input-minus-zero`, `output2-input-plus-zero` and
            // `output2-input-double-zero`; `output2-input-minus-zero-one` and
            // `output2-input-minus-one-in-spaces`.
            ("Value=Input&Input=%2D0".to_owned(), preview),
            ("Value=Input&Input=%2B0".to_owned(), preview),
            ("Value=Input&Input=00".to_owned(), preview),
            ("Value=Input&Input=%2D01".to_owned(), output),
            ("Value=Input&Input=%20%2D1%20".to_owned(), output),
            // `output2-input-negative`, `output2-input-empty` and
            // `output2-input-blank`: no input, and no change.
            ("Value=Input&Input=%2D3".to_owned(), multiview),
            ("Value=Input&Input=".to_owned(), multiview),
            ("Value=Input&Input=%20".to_owned(), multiview),
            // `output2-input-plus`, `output2-input-leading-zero`,
            // `output2-input-leading-space`, `output2-input-trailing-space`.
            ("Value=Input&Input=%2B1".to_owned(), first),
            ("Value=Input&Input=01".to_owned(), first),
            ("Value=Input&Input=%201".to_owned(), first),
            ("Value=Input&Input=1%20".to_owned(), first),
            // `output2-input-leading-tab`, `output2-input-trailing-tab`,
            // `output2-input-leading-line-feed`,
            // `output2-input-leading-vertical-tab`,
            // `output2-input-leading-form-feed` and
            // `output2-input-leading-carriage-return`.
            ("Value=Input&Input=%091".to_owned(), first),
            ("Value=Input&Input=1%09".to_owned(), first),
            ("Value=Input&Input=%0A1".to_owned(), first),
            ("Value=Input&Input=%0B1".to_owned(), first),
            ("Value=Input&Input=%0C1".to_owned(), first),
            ("Value=Input&Input=%0D1".to_owned(), first),
            // `output2-input-leading-no-break-space`: no number, and no
            // change.
            ("Value=Input&Input=%C2%A01".to_owned(), multiview),
            // `output2-input-fraction`, `output2-input-half`,
            // `output2-input-next-half`, `output2-input-exponent`,
            // `output2-input-hexadecimal`, `output2-input-basic-hexadecimal`,
            // `output2-input-parenthesised`, `output2-input-full-width` and
            // `output2-input-trailing-letter`: no number either.
            ("Value=Input&Input=1.0".to_owned(), multiview),
            ("Value=Input&Input=1.5".to_owned(), multiview),
            ("Value=Input&Input=2.5".to_owned(), multiview),
            ("Value=Input&Input=1e0".to_owned(), multiview),
            ("Value=Input&Input=0x1".to_owned(), multiview),
            ("Value=Input&Input=%26H1".to_owned(), multiview),
            ("Value=Input&Input=(1)".to_owned(), multiview),
            ("Value=Input&Input=%EF%BC%91".to_owned(), multiview),
            ("Value=Input&Input=1x".to_owned(), multiview),
            // `output2-input-key-leading-space`,
            // `output2-input-key-trailing-space`,
            // `output2-input-key-leading-tab` and
            // `output2-input-key-leading-no-break-space`: a key in white
            // space, the no-break space included.
            (format!("Value=Input&Input=%20{KEY}"), first),
            (format!("Value=Input&Input={KEY}%20"), first),
            (format!("Value=Input&Input=%09{KEY}"), first),
            (format!("Value=Input&Input=%C2%A0{KEY}"), first),
            // `output2-input-key-in-braces`,
            // `output2-input-key-in-parentheses`,
            // `output2-input-key-without-hyphens` and
            // `output2-input-key-hexadecimal-fields`.
            (format!("Value=Input&Input=%7B{KEY}%7D"), first),
            (format!("Value=Input&Input=({KEY})"), first),
            (format!("Value=Input&Input={}", KEY.replace('-', "")), first),
            (format!("Value=Input&Input={FIELDS}"), first),
            // `output2-input-title-leading-space` and
            // `output2-input-title-trailing-space`: a title is matched
            // whole.
            (
                "Value=Input&Input=%20NDI%20Camera1%20%28Chan%201%29".to_owned(),
                multiview,
            ),
            (
                "Value=Input&Input=NDI%20Camera1%20%28Chan%201%29%20".to_owned(),
                multiview,
            ),
            // `output2-input-missing` and `output2-mix-missing`.
            ("Value=Input".to_owned(), preview),
            ("Value=Mix".to_owned(), main_mix),
            // `output2-preview-with-input`, `output2-input-with-mix` and
            // `output2-mix-with-input`: a parameter the `Value` does not
            // read.
            ("Value=Preview&Input=1".to_owned(), preview),
            ("Value=Input&Input=1&Mix=1".to_owned(), first),
            ("Value=Mix&Mix=1&Input=1".to_owned(), second_mix),
            // `output2-mix-leading-zero`, `output2-mix-plus`,
            // `output2-mix-leading-space` and `output2-mix-trailing-space`.
            ("Value=Mix&Mix=01".to_owned(), second_mix),
            ("Value=Mix&Mix=%2B1".to_owned(), second_mix),
            ("Value=Mix&Mix=%201".to_owned(), second_mix),
            ("Value=Mix&Mix=1%20".to_owned(), second_mix),
            // `output2-mix-empty`, `output2-mix-text`, `output2-mix-fraction`
            // and `output2-mix-past-largest`: no number, and so mix 0.
            ("Value=Mix&Mix=".to_owned(), main_mix),
            ("Value=Mix&Mix=CaptureProbe".to_owned(), main_mix),
            ("Value=Mix&Mix=1.0".to_owned(), main_mix),
            ("Value=Mix&Mix=2147483648".to_owned(), main_mix),
        ];
        let multiview_shown = baseline_showing("output", 2, multiview);
        for (query, source) in cases {
            let mut state = State::new(served(&multiview_shown));
            let mut receiver = state.signals.pushes.subscribe();
            let command = format!("FUNCTION SetOutput2 {query}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{query}");
            assert_eq!(
                state.document().text(),
                baseline_showing("output", 2, source),
                "{query}"
            );
            assert!(sent(&mut receiver).is_empty(), "{query}");
            assert!(state.uncharacterised_requests.is_empty(), "{query}");
        }
        // `output2-value-missing-with-input` and
        // `output2-value-missing-with-mix`: without `Value`, the reply to
        // the function without a query, and no change.
        for query in ["Input=1", "Mix=1", "Input=1&Mix=1"] {
            let mut state = State::new(served(&multiview_shown));
            let command = format!("FUNCTION SetOutput2 {query}");
            assert_eq!(
                acknowledged(&mut state, &command),
                OBJECT_REFERENCE,
                "{query}"
            );
            assert_eq!(state.document().text(), multiview_shown, "{query}");
            assert!(state.uncharacterised_requests.is_empty(), "{query}");
        }
    }

    #[test]
    fn the_mix_of_an_output_request_is_a_mix_an_input_or_a_number() {
        let multiview = baseline_showing("output", 2, "source=\"MultiView\"");
        let row = |source: &str, input, mix| EffectKind::Output {
            output_type: "output".to_owned(),
            number: 2,
            source: source.to_owned(),
            input,
            mix,
        };
        // `output2-mix-sweep` in `output-parameters-20261208`: 0 to 59 is
        // that mix.
        let mixes = (0..=59_u32).map(|mix| {
            let source = format!("source=\"Mix\" mix=\"{mix}\"");
            (mix.to_string(), source, row("Mix", None, Some(mix)))
        });
        // 60 and up is the input numbered 59 less, whether the document
        // lists it or not: the baseline lists 21 inputs. The sweep sent
        // these.
        let sent_as_inputs = (60..=64_u32)
            .chain(81..=100)
            .chain([127, 128, 255, 256, 1000]);
        let inputs = sent_as_inputs.map(|mix| {
            let input = mix - 59;
            let source = format!("source=\"Input\" inputNumber=\"{input}\"");
            (mix.to_string(), source, row("Input", Some(input), None))
        });
        // `output2-mix-negative-sweep`: -1 to -8 is a number where the
        // source's name goes, 40 more than the `Mix`.
        let numbers = (1..=8_u32).map(|below| {
            let number = (40 - below).to_string();
            let source = format!("source=\"{number}\"");
            (format!("%2D{below}"), source, row(&number, None, None))
        });
        for (mix, source, effect) in mixes.chain(inputs).chain(numbers) {
            let mut state = State::new(served(&multiview));
            let mut receiver = state.signals.pushes.subscribe();
            let command = format!("FUNCTION SetOutput2 Value=Mix&Mix={mix}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
            assert_eq!(
                state.document().text(),
                baseline_showing("output", 2, &source),
                "{command}"
            );
            assert_eq!(kinds(&state, 0), [effect], "{command}");
            assert_eq!(state.applied[0].elapsed, Duration::ZERO, "{command}");
            assert!(sent(&mut receiver).is_empty(), "{command}");
            assert!(state.uncharacterised_requests.is_empty(), "{command}");
        }
        // The ends of the sweep: mix 59 and input 1, input 941 and source
        // 32.
        let mut state = State::new(served(&multiview));
        for (mix, source) in [
            ("59", "source=\"Mix\" mix=\"59\""),
            ("60", "source=\"Input\" inputNumber=\"1\""),
            ("1000", "source=\"Input\" inputNumber=\"941\""),
            ("%2D1", "source=\"39\""),
            ("%2D8", "source=\"32\""),
        ] {
            let command = format!("FUNCTION SetOutput2 Value=Mix&Mix={mix}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
            assert_eq!(
                state.document().text(),
                baseline_showing("output", 2, source),
                "{command}"
            );
        }
        // A row that holds a number is asked for another source as any
        // other row is, as the restore step of the sweep shows.
        let restore = "FUNCTION SetOutput2 Value=Output";
        assert_eq!(acknowledged(&mut state, restore), COMPLETED);
        assert_eq!(state.document().text(), BASELINE_XML);
        assert!(state.uncharacterised_requests.is_empty());

        // `output2-mix-largest`: the largest number is refused, and the row
        // stays.
        let mut state = State::new(served(&multiview));
        let mut receiver = state.signals.pushes.subscribe();
        let command = "FUNCTION SetOutput2 Value=Mix&Mix=2147483647";
        assert_eq!(acknowledged(&mut state, command), OVERFLOW);
        assert_eq!(
            OVERFLOW,
            "FUNCTION ER Arithmetic operation resulted in an overflow.\r\n"
        );
        state.step_to(Duration::from_secs(10));
        assert_eq!(state.document().text(), multiview);
        assert!(state.applied.is_empty());
        assert!(sent(&mut receiver).is_empty());
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn an_output_shows_a_virtual_input_as_any_other() {
        // Inputs 6 to 21 of the baseline are Virtual, each a view of one of
        // the NDI cameras, inputs 1 to 5. `output2-virtual` in
        // `added-inputs-20261208` showed a Virtual input on output 2, named
        // by its key and by its title.
        let named = [
            ("6", 6),
            ("21", 21),
            // Input 6 by its key, in either case, and by its title, which
            // inputs 7 and 17 share.
            ("226608ac%2D4e0b%2D4b18%2D8b1c%2D4a91e8004104", 6),
            ("226608AC%2D4E0B%2D4B18%2D8B1C%2D4A91E8004104", 6),
            ("PTZ%20%2D%20NDI%20Camera1%20%28Chan%201%29", 6),
            // Its short title is the title of the camera, which the document
            // lists before it.
            ("NDI%20Camera1%20%28Chan%201%29", 1),
        ];
        for (name, kind, number) in OUTPUT_FUNCTIONS {
            for (input, shown) in named {
                let mut state = State::new(served(BASELINE_XML));
                let mut receiver = state.signals.pushes.subscribe();
                let command = format!("FUNCTION {name} Value=Input&Input={input}");
                assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
                let source = format!("source=\"Input\" inputNumber=\"{shown}\"");
                assert_eq!(
                    state.document().text(),
                    baseline_showing(kind, number, &source),
                    "{command}"
                );
                let effect = EffectKind::Output {
                    output_type: kind.to_owned(),
                    number,
                    source: "Input".to_owned(),
                    input: Some(shown),
                    mix: None,
                };
                assert_eq!(kinds(&state, 0), [effect], "{command}");
                assert!(sent(&mut receiver).is_empty(), "{command}");
                assert!(state.uncharacterised_requests.is_empty(), "{command}");
            }
        }

        // An output that shows a camera shows a view of it when asked.
        let showing = baseline_showing("output", 2, "source=\"Input\" inputNumber=\"1\"");
        let mut state = State::new(served(&showing));
        let command = "FUNCTION SetOutput2 Value=Input&Input=6";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(
            state.document().text(),
            baseline_showing("output", 2, "source=\"Input\" inputNumber=\"6\"")
        );
        assert!(state.uncharacterised_requests.is_empty());

        // The scenario itself: a Virtual input made from a Colour input,
        // named by its key and by its title.
        let xml = Document::new()
            .input("Colour", "A")
            .input("Colour", "B")
            .input("Colour", "Colour")
            .to_xml();
        let mut state = State::new(served(&xml));
        let create = "FUNCTION CreateVirtualInput Input=3";
        assert_eq!(acknowledged(&mut state, create), COMPLETED);
        let key = state
            .document()
            .input_attr(4, "key")
            .expect("the Virtual input's key");
        for input in [key.as_str(), "Virtual+-+Colour"] {
            let restore = "FUNCTION SetOutput2 Value=MultiView";
            assert_eq!(acknowledged(&mut state, restore), COMPLETED, "{input}");
            let command = format!("FUNCTION SetOutput2 Value=Input&Input={input}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{input}");
            let row = output_row("output", 2, "source=\"Input\" inputNumber=\"4\"");
            assert!(state.document().text().contains(&row), "{input}");
        }
        assert!(state.uncharacterised_requests.is_empty());

        // Each NDI camera is shown as `output-sources-20261207` shows the
        // first.
        let mut state = State::new(served(BASELINE_XML));
        for input in 1..=5 {
            let command = format!("FUNCTION SetOutput2 Value=Input&Input={input}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
            let source = format!("source=\"Input\" inputNumber=\"{input}\"");
            assert_eq!(
                state.document().text(),
                baseline_showing("output", 2, &source),
                "{command}"
            );
        }
        assert_eq!(state.applied.len(), 5);
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn add_input_in_place_of_a_blank_input_an_output_shows_is_uncharacterised() {
        // A built document: a Colour input and the Blank placeholder, which
        // a new Colour input replaces as input 2.
        let xml = Document::new().input("Colour", "A").to_xml();
        let kind = |state: &State| state.document().input_attr(2, "type");
        let gap = ["AddInput replacing a Blank input an output shows"];
        let mut state = State::new(served(&xml));
        let add = "FUNCTION AddInput Value=Colour|Red";
        let show = "FUNCTION SetOutput2 Value=Input&Input=2";
        assert_eq!(acknowledged(&mut state, show), COMPLETED);
        let shown = state.document().text().to_owned();
        assert_eq!(prepared(&mut state, add), COMPLETED);
        assert!(state.pending.is_empty(), "nothing queued");
        state.step_to(Duration::from_secs(1));
        assert_eq!(state.document().text(), shown);
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(recorded, gap);

        // An output starts showing the Blank input once the addition is
        // queued and before it applies, as another connection's request can
        // while the reply to `AddInput` is still being written.
        let restore = "FUNCTION SetOutput2 Value=Output";
        assert_eq!(acknowledged(&mut state, restore), COMPLETED);
        state.uncharacterised_requests.clear();
        assert_eq!(prepared(&mut state, add), COMPLETED);
        assert_eq!(state.pending.len(), 1);
        let shows_blank = Action::Output {
            kind: "fullscreen",
            number: 1,
            shown: Shown::Input(2),
        };
        state.apply(shows_blank, EffectOrigin::Console, None);
        let shown = state.document().text().to_owned();
        state.apply_due();
        assert!(state.pending.is_empty());
        assert_eq!(state.document().text(), shown);
        assert_eq!(kind(&state).as_deref(), Some("Blank"));
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(recorded, gap);

        // Once no output shows it, the Blank input is replaced, and at the
        // reply: `catalog-20261123` and `added` in `added-inputs-20261208`
        // read the new input a millisecond or two after it, and the latter
        // received one TALLY push with it.
        let restore = "FUNCTION SetOutputFullscreen Value=Output";
        assert_eq!(acknowledged(&mut state, restore), COMPLETED);
        let mut receiver = state.signals.pushes.subscribe();
        let at = state.time;
        assert_eq!(prepared(&mut state, add), COMPLETED);
        assert_eq!(
            kind(&state).as_deref(),
            Some("Blank"),
            "not before the reply"
        );
        assert!(sent(&mut receiver).is_empty());
        state.apply_due();
        assert_eq!(kind(&state).as_deref(), Some("Colour"));
        assert_eq!(state.document().inputs().len(), 2);
        let added = state.applied.last().expect("the addition");
        assert_eq!(
            (added.elapsed, &added.kind),
            (at, &EffectKind::AddColour { input: 2 })
        );
        assert_eq!(sent(&mut receiver), ["TALLY OK 12\r\n"]);
        assert!(state.pending.is_empty());
        assert_eq!(state.uncharacterised_requests.len(), 1);

        // An output asked for input 2 from then on shows the Colour input.
        assert_eq!(acknowledged(&mut state, show), COMPLETED);
        let row = output_row("output", 2, "source=\"Input\" inputNumber=\"2\"");
        assert!(state.document().text().contains(&row));
        assert_eq!(kind(&state).as_deref(), Some("Colour"));
    }

    #[test]
    fn an_output_function_changes_only_a_row_in_the_captured_shape() {
        let row = output_row("output", 2, "source=\"Output\"");
        let without_row = BASELINE_XML.replace(&row, "");
        let without_outputs = BASELINE_XML
            .find("<outputs>")
            .zip(BASELINE_XML.find("</outputs>"))
            .map(|(start, end)| {
                let mut xml = BASELINE_XML.to_owned();
                xml.replace_range(start..end + "</outputs>".len(), "");
                xml
            })
            .expect("the outputs element");
        let missing = "SetOutput2 without its output element";
        let unlike = "SetOutput2 of an output row unlike the captured ones";
        let cases = [
            (without_row, missing),
            (without_outputs, missing),
            // The attribute the first output's row carries in every captured
            // document, and rows no capture shows.
            (
                baseline_showing("output", 2, "source=\"Output\" ndi=\"True\""),
                unlike,
            ),
            (
                baseline_showing("output", 2, "source=\"Preview\" inputNumber=\"1\""),
                unlike,
            ),
            (baseline_showing("output", 2, "source=\"Input\""), unlike),
            (baseline_showing("output", 2, "source=\"Virtual\""), unlike),
        ];
        for (xml, record) in cases {
            assert_ne!(xml, BASELINE_XML, "{record}");
            for query in ["Value=Preview", "Value=Input&Input=1", "Value=Output"] {
                let mut state = State::new(served(&xml));
                let command = format!("FUNCTION SetOutput2 {query}");
                assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
                state.step_to(Duration::from_secs(10));
                assert_eq!(state.document().text(), xml, "{command}");
                assert!(state.applied.is_empty(), "{command}");
                let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
                assert_eq!(recorded, [record], "{command}");
            }
            // The requests that reach no output are answered as captured.
            let mut state = State::new(served(&xml));
            assert_eq!(
                acknowledged(&mut state, "FUNCTION SetOutput2"),
                OBJECT_REFERENCE
            );
            let unlisted = "FUNCTION SetOutput2 Value=Input&Input=22";
            assert_eq!(acknowledged(&mut state, unlisted), COMPLETED);
            assert_eq!(state.document().text(), xml);
            assert!(state.uncharacterised_requests.is_empty(), "{record}");
        }

        // The other outputs' rows are as captured, and change.
        let mut state = State::new(served(&baseline_showing(
            "output",
            2,
            "source=\"Output\" ndi=\"True\"",
        )));
        let command = "FUNCTION SetOutput3 Value=Preview";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert!(
            state
                .document()
                .text()
                .contains(&output_row("output", 3, "source=\"Preview\""))
        );
        assert!(state.uncharacterised_requests.is_empty());
    }

    /// The pushes `receiver` has been sent, in order.
    fn sent(receiver: &mut broadcast::Receiver<Push>) -> Vec<String> {
        std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|push| push.line)
            .collect()
    }

    /// The `volume` of input `number`.
    fn volume(state: &State, number: u32) -> Option<String> {
        state.document().input_attr(number, "volume")
    }

    #[test]
    fn a_volume_fade_publishes_its_level_on_its_own_timer() {
        let mut state = State::new(served(XML));
        let mut receiver = state.signals.pushes.subscribe();
        let fade = "FUNCTION SetVolumeFade Input=1&Value=50%2C200";
        assert_eq!(prepared(&mut state, fade), COMPLETED);
        assert!(state.applied.is_empty(), "nothing changes before the reply");
        // `volume-fade` in `gaps-20261206`: after two frames, after five,
        // then the target.
        for (at, gain) in [
            (44, "100"),
            (45, "48.22529"),
            (155, "11.57889"),
            (265, "6.25"),
        ] {
            state.step_to(Duration::from_millis(at));
            assert_eq!(volume(&state, 1).as_deref(), Some(gain), "{at} ms");
        }
        let times: Vec<_> = state.applied.iter().map(|effect| effect.elapsed).collect();
        assert_eq!(times, [45, 155, 265].map(Duration::from_millis));
        assert_eq!(
            sent(&mut receiver),
            [
                "ACTS OK InputVolume 1 0.4822529\r\n",
                "ACTS OK InputVolume 1 0.1157889\r\n",
                "ACTS OK InputVolume 1 0.0625\r\n",
            ]
        );
        assert!(state.pending.is_empty(), "the target ends the fade");
        assert!(!state.fading(1));
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn a_long_fade_publishes_until_it_lands_on_its_target() {
        let mut state = State::new(served(XML));
        let mut receiver = state.signals.pushes.subscribe();
        let fade = "FUNCTION SetVolumeFade Input=1&Value=0%2C2000";
        assert_eq!(prepared(&mut state, fade), COMPLETED);
        state.step_to(Duration::from_secs(5));
        let pushes = sent(&mut receiver);
        // Sixty frames reach the target, 1975 ms after the command; the
        // publish at 2025 ms is the nineteenth.
        assert_eq!(pushes.len(), 19);
        assert_eq!(
            pushes.last().map(String::as_str),
            Some("ACTS OK InputVolume 1 0\r\n")
        );
        assert!(pushes[..18].iter().all(|push| !push.ends_with(" 0\r\n")));
        let last = state.applied.last().map(|effect| effect.elapsed);
        assert_eq!(last, Some(Duration::from_millis(2025)));
        assert_eq!(volume(&state, 1).as_deref(), Some("0"));
        assert!(state.pending.is_empty());
    }

    #[test]
    fn volume_changes_during_a_fade_are_uncharacterised() {
        let mut state = State::new(served(XML));
        let fade = "FUNCTION SetVolumeFade Input=1&Value=50%2C1000";
        assert_eq!(prepared(&mut state, fade), COMPLETED);
        for command in [
            "FUNCTION SetVolume Input=1&Value=20",
            "FUNCTION SetVolumeFade Input=1&Value=20%2C200",
            "FUNCTION RemoveInput Input=1",
        ] {
            assert_eq!(prepared(&mut state, command), COMPLETED, "{command}");
        }
        state.operate(
            OperatorAction::Volume {
                input: 1,
                level: 20.0,
            },
            None,
        );
        state.operate(OperatorAction::Remove { input: 1 }, None);
        // Input 2 fades on its own, and its fader can still be set once
        // that ends.
        let other = "FUNCTION SetVolumeFade Input=2&Value=50%2C200";
        assert_eq!(prepared(&mut state, other), COMPLETED);
        state.step_to(Duration::from_secs(2));
        assert_eq!(volume(&state, 1).as_deref(), Some("6.25"));
        assert_eq!(volume(&state, 2).as_deref(), Some("6.25"));
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            [
                "RemoveInput of a fading input or one whose removal renumbers it",
                "SetVolume of an input during a SetVolumeFade",
                "SetVolumeFade of an input during a SetVolumeFade",
                "an operator's removal of a fading input or one whose removal renumbers it",
                "an operator's volume change during a SetVolumeFade",
            ]
        );
        assert_eq!(
            prepared(&mut state, "FUNCTION SetVolume Input=1&Value=20"),
            COMPLETED
        );
        assert_eq!(volume(&state, 1).as_deref(), Some("0.16"));
    }

    #[test]
    fn a_publish_of_an_ended_fade_does_nothing() {
        let mut state = State::new(served(XML));
        let fade = "FUNCTION SetVolumeFade Input=1&Value=50%2C1000";
        assert_eq!(prepared(&mut state, fade), COMPLETED);
        state.volume_fades.clear();
        state.step_to(Duration::from_secs(2));
        assert!(
            state.applied.is_empty(),
            "a publish of an ended fade does nothing"
        );
        assert!(state.pending.is_empty());
    }

    #[test]
    fn named_transitions_without_duration_last_the_captured_time() {
        let xml = XML.replace("duration=\"500\"", "duration=\"1000\"");
        for effect in TRANSITION_EFFECTS {
            let mut state = State::new(served(&xml));
            assert_eq!(
                prepared(&mut state, &format!("FUNCTION {effect} Input=2")),
                COMPLETED
            );
            state.step_to(UNTIMED_TRANSITION_DURATION - Duration::from_millis(1));
            assert_eq!(state.document().program(), Some(1), "{effect}");
            state.step_to(UNTIMED_TRANSITION_DURATION);
            assert_eq!(state.document().program(), Some(2), "{effect}");
            assert!(state.uncharacterised_requests.is_empty(), "{effect}");
        }
    }

    #[test]
    fn started_tally_profiles_affect_only_their_staged_omitted_duration_takes() {
        let three = XML.replace(
            "</inputs>",
            "<input key=\"c\" number=\"3\" type=\"NDI\" title=\"C\" /></inputs>",
        );
        let defaults = StartedTransitionTallies::default();
        let mut fade = defaults;
        fade.fade = true;
        let mut merge = defaults;
        merge.merge = true;
        let mut zoom = defaults;
        zoom.zoom = true;
        for (selected, profile) in [
            (None, defaults),
            (Some("Fade"), fade),
            (Some("Merge"), merge),
            (Some("Zoom"), zoom),
        ] {
            for effect in TRANSITION_EFFECTS {
                for duration in ["", "&Duration=500"] {
                    let command = format!("FUNCTION {effect} Input=3{duration}");
                    let mut state = State::new(served(&three));
                    state.variants.started_transition_tallies = profile;
                    let mut receiver = state.signals.pushes.subscribe();
                    assert_eq!(prepared(&mut state, &command), COMPLETED);
                    state.step_to(Duration::ZERO);
                    let first_tally = if selected == Some(effect) && duration.is_empty() {
                        "TALLY OK 101\r\n"
                    } else {
                        "TALLY OK 102\r\n"
                    };
                    assert_eq!(
                        sent(&mut receiver),
                        [
                            "ACTS OK InputPreview 2 0\r\n",
                            "ACTS OK InputPreview 3 1\r\n",
                            first_tally,
                            "TALLY OK 101\r\n",
                        ],
                        "{command} with {profile:?}"
                    );
                    assert_eq!(
                        (state.document().program(), state.document().preview()),
                        (Some(1), Some(3))
                    );
                    state.step_to(UNTIMED_TRANSITION_DURATION);
                    assert_eq!(
                        sent(&mut receiver),
                        [
                            "ACTS OK Input 1 0\r\n",
                            "ACTS OK Input 3 1\r\n",
                            "ACTS OK InputPreview 3 0\r\n",
                            "ACTS OK InputPreview 1 1\r\n",
                            "TALLY OK 201\r\n",
                        ],
                        "{command} with {profile:?}"
                    );
                    let kinds: Vec<_> = state.applied.iter().map(|effect| &effect.kind).collect();
                    assert_eq!(
                        kinds,
                        [
                            &EffectKind::Preview { input: 3 },
                            &EffectKind::TransitionStarted { input: 3 },
                            &EffectKind::TransitionCompleted { input: 3 },
                        ]
                    );
                    assert_eq!(
                        (state.document().program(), state.document().preview()),
                        (Some(3), Some(1))
                    );
                    assert!(state.uncharacterised_requests.is_empty(), "{command}");
                }
            }
        }
    }

    #[test]
    fn a_fade_without_input_takes_the_input_on_preview() {
        for (command, duration) in [("FUNCTION Fade Duration=300", 300), ("FUNCTION Fade", 500)] {
            let mut state = State::new(served(XML));
            state.variants.started_transition_tallies.fade = true;
            let mut receiver = state.signals.pushes.subscribe();
            assert_eq!(prepared(&mut state, command), COMPLETED);
            state.step_to(Duration::ZERO);
            assert_eq!(sent(&mut receiver), ["TALLY OK 11\r\n"], "{command}");
            state.step_to(Duration::from_millis(duration - 1));
            assert_eq!(state.document().program(), Some(1), "{command}");
            state.step_to(Duration::from_millis(duration));
            assert_eq!(
                (state.document().program(), state.document().preview()),
                (Some(2), Some(1)),
                "{command}"
            );
            assert!(state.uncharacterised_requests.is_empty(), "{command}");
        }
    }

    #[test]
    fn a_cut_with_input_stages_it_on_preview_then_swaps() {
        let three = XML.replace(
            "</inputs>",
            "<input key=\"c\" number=\"3\" type=\"NDI\" title=\"C\" shortTitle=\"C\" muted=\"False\" volume=\"100\" /></inputs>",
        );
        let mut state = State::new(served(&three));
        let mut receiver = state.signals.pushes.subscribe();
        assert_eq!(prepared(&mut state, "FUNCTION Cut Input=3"), COMPLETED);
        state.step_to(CUT_DELAY - Duration::from_millis(1));
        assert_eq!(
            (state.document().program(), state.document().preview()),
            (Some(1), Some(3))
        );
        state.step_to(CUT_DELAY);
        assert_eq!(
            (state.document().program(), state.document().preview()),
            (Some(3), Some(1))
        );
        assert_eq!(
            sent(&mut receiver),
            [
                "ACTS OK InputPreview 2 0\r\n",
                "ACTS OK InputPreview 3 1\r\n",
                "TALLY OK 102\r\n",
                "ACTS OK Input 1 0\r\n",
                "ACTS OK Input 3 1\r\n",
                "ACTS OK InputPreview 3 0\r\n",
                "ACTS OK InputPreview 1 1\r\n",
                "TALLY OK 201\r\n",
            ]
        );

        // Naming the input on Preview is a bare cut.
        let mut state = State::new(served(XML));
        assert_eq!(prepared(&mut state, "FUNCTION Cut Input=2"), COMPLETED);
        state.step_to(CUT_DELAY);
        let kinds: Vec<_> = state.applied.iter().map(|effect| &effect.kind).collect();
        assert_eq!(kinds, [&EffectKind::TransitionCompleted { input: 2 }]);
    }

    #[test]
    fn audio_functions_apply_before_the_reply_and_send_their_events() {
        let audio = XML.replace("volume=\"100\" />", "volume=\"100\" solo=\"False\" soloPFL=\"False\" audiobusses=\"M\" />")
            .replace("<streaming>", "<audio><master volume=\"100\" muted=\"False\" headphonesVolume=\"100\" /></audio><streaming>");
        let mut state = State::new(served(&audio));
        let mut receiver = state.signals.pushes.subscribe();
        for (command, events) in [
            (
                "FUNCTION SetVolume Input=1&Value=50",
                &["ACTS OK InputVolume 1 0.0625"][..],
            ),
            ("FUNCTION AudioOff Input=1", &["ACTS OK InputAudio 1 0"]),
            ("FUNCTION Audio Input=1", &["ACTS OK InputAudio 1 1"]),
            ("FUNCTION SoloOn Input=1", &["ACTS OK InputSolo 1 1"]),
            ("FUNCTION Solo Input=1", &["ACTS OK InputSolo 1 0"]),
            ("FUNCTION SoloPFL Input=1", &[]),
            (
                "FUNCTION AudioBusOn Input=1&Value=A",
                &["ACTS OK InputBusAAudio 1 1"],
            ),
            (
                "FUNCTION AudioBus Input=1&Value=A",
                &["ACTS OK InputBusAAudio 1 1"],
            ),
            (
                "FUNCTION SetMasterVolume Value=50",
                &["ACTS OK MasterVolume 0.0625"],
            ),
            (
                "FUNCTION SetHeadphonesVolume Value=50",
                &["ACTS OK MasterHeadphones 0.0625"],
            ),
            ("FUNCTION MasterAudioOff", &["ACTS OK MasterAudio 0"]),
            ("FUNCTION MasterAudio", &["ACTS OK MasterAudio 1"]),
        ] {
            assert_eq!(prepared(&mut state, command), COMPLETED, "{command}");
            let expected: Vec<_> = events.iter().map(|event| format!("{event}\r\n")).collect();
            assert_eq!(sent(&mut receiver), expected, "{command}");
        }
        for (key, value) in [
            ("volume", "6.25"),
            ("muted", "False"),
            ("solo", "False"),
            ("soloPFL", "True"),
            ("audiobusses", "M"),
        ] {
            assert_eq!(
                state.document().input_attr(1, key).as_deref(),
                Some(value),
                "{key}"
            );
        }
        assert_eq!(
            state.document().input_attr(2, "soloPFL").as_deref(),
            Some("False")
        );
        assert!(
            state
                .document()
                .text()
                .contains("<master volume=\"6.25\" muted=\"False\" headphonesVolume=\"6.25\" />")
        );
        // The headphones event comes again after the reply.
        assert_eq!(state.pending.len(), 1);
        state.step_to(Duration::ZERO);
        assert_eq!(sent(&mut receiver), ["ACTS OK MasterHeadphones 0.0625\r\n"]);
        assert!(state.uncharacterised_requests.is_empty());

        // A request that changes nothing sends nothing: whether vMix sends
        // an event then is unknown.
        assert_eq!(
            prepared(&mut state, "FUNCTION SetVolume Input=1&Value=50"),
            COMPLETED
        );
        assert!(sent(&mut receiver).is_empty());
    }

    #[test]
    fn solo_all_off_reports_first_and_clears_later() {
        let soloed = XML.replace(
            "muted=\"False\" volume=\"100\" />",
            "muted=\"False\" volume=\"100\" solo=\"True\" />",
        );
        let soloed = soloed.replacen("solo=\"True\"", "solo=\"False\"", 1);
        let mut state = State::new(served(&soloed));
        let mut receiver = state.signals.pushes.subscribe();
        assert_eq!(prepared(&mut state, "FUNCTION SoloAllOff"), COMPLETED);
        state.step_to(Duration::ZERO);
        assert_eq!(sent(&mut receiver), ["ACTS OK InputSolo 2 0\r\n"]);
        assert_eq!(state.document().input_flag(2, "solo"), Some(true));
        state.step_to(SOLO_ALL_OFF_DELAY);
        assert_eq!(state.document().input_flag(2, "solo"), Some(false));
        assert!(sent(&mut receiver).is_empty());
        let kinds: Vec<_> = state.applied.iter().map(|effect| &effect.kind).collect();
        assert_eq!(
            kinds,
            [&EffectKind::Solo {
                input: 2,
                on: false
            }]
        );
    }

    #[test]
    fn overlay_requests_respect_a_queued_clear() {
        for (show, clear, later, name) in [
            (
                "OverlayInput1In Input=3",
                "OverlayInput1Out",
                "OverlayInput1In Input=2",
                "OverlayInput1In",
            ),
            (
                "OverlayInput1 Input=3",
                "OverlayInput1 Input=3",
                "OverlayInput1 Input=3",
                "OverlayInput1",
            ),
            (
                "OverlayInput1In Input=3",
                "OverlayInput1Out",
                "OverlayInputAllOff",
                "OverlayInputAllOff",
            ),
            (
                "OverlayInput1In Input=3",
                "OverlayInput1Out",
                "OverlayInput1Off",
                "OverlayInput1Off",
            ),
            (
                "OverlayInput1In Input=3",
                "OverlayInput1Out",
                "OverlayInput1Out",
                "OverlayInput1Out",
            ),
        ] {
            let mut state = State::new(served(BASELINE_XML));
            let mut receiver = state.signals.pushes.subscribe();
            for command in [show, clear, later] {
                assert_eq!(
                    prepared(&mut state, &format!("FUNCTION {command}")),
                    COMPLETED
                );
                state.step_to(Duration::ZERO);
            }
            assert_eq!(state.document().overlay(1), Some(3), "{later}");
            state.step_to(OVERLAY_OUT_DELAY);
            assert_eq!(state.document().overlay(1), None, "{later}");
            assert_eq!(
                state
                    .applied
                    .iter()
                    .map(|effect| (effect.elapsed, &effect.kind))
                    .collect::<Vec<_>>(),
                [
                    (
                        Duration::ZERO,
                        &EffectKind::Overlay {
                            channel: 1,
                            input: Some(3)
                        }
                    ),
                    (
                        OVERLAY_OUT_DELAY,
                        &EffectKind::Overlay {
                            channel: 1,
                            input: None
                        }
                    ),
                ],
                "{later}"
            );
            let activators: Vec<_> = sent(&mut receiver)
                .into_iter()
                .filter(|line| line.starts_with("ACTS "))
                .collect();
            assert_eq!(
                activators,
                ["ACTS OK Overlay1 3 1\r\n", "ACTS OK Overlay1 3 0\r\n"],
                "{later}"
            );
            let gaps: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
            assert_eq!(
                gaps,
                [format!(
                    "{name} while a change of an overlay channel is queued"
                )]
            );
        }
    }

    #[test]
    fn solo_requests_respect_a_queued_clear() {
        for (later, name) in [
            ("SoloAllOff", "SoloAllOff"),
            ("SoloOn Input=1", "SoloOn"),
            ("SoloOff Input=1", "SoloOff"),
            ("Solo Input=1", "Solo"),
        ] {
            let mut state = State::new(served(BASELINE_XML));
            let mut receiver = state.signals.pushes.subscribe();
            for command in ["SoloOn Input=1", "SoloAllOff", later] {
                assert_eq!(
                    prepared(&mut state, &format!("FUNCTION {command}")),
                    COMPLETED
                );
                state.step_to(Duration::ZERO);
            }
            assert_eq!(
                sent(&mut receiver),
                ["ACTS OK InputSolo 1 1\r\n", "ACTS OK InputSolo 1 0\r\n"],
                "{later}"
            );
            assert_eq!(
                state.document().input_flag(1, "solo"),
                Some(true),
                "{later}"
            );
            state.step_to(SOLO_ALL_OFF_DELAY);
            assert_eq!(
                state.document().input_flag(1, "solo"),
                Some(false),
                "{later}"
            );
            assert_eq!(
                state
                    .applied
                    .iter()
                    .map(|effect| (effect.elapsed, &effect.kind))
                    .collect::<Vec<_>>(),
                [
                    (Duration::ZERO, &EffectKind::Solo { input: 1, on: true }),
                    (
                        SOLO_ALL_OFF_DELAY,
                        &EffectKind::Solo {
                            input: 1,
                            on: false
                        }
                    ),
                ],
                "{later}"
            );
            assert!(sent(&mut receiver).is_empty(), "{later}");
            let gaps: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
            assert_eq!(
                gaps,
                [format!(
                    "{name} while a change of an input's solo is queued"
                )]
            );
        }
    }

    #[test]
    fn queued_clears_do_not_block_other_channels_or_inputs() {
        let mut state = State::new(served(BASELINE_XML));
        for command in [
            "OverlayInput1In Input=3",
            "OverlayInput1Out",
            "OverlayInput2In Input=2",
            "SoloOn Input=1",
            "SoloAllOff",
            "SoloOn Input=2",
        ] {
            assert_eq!(
                prepared(&mut state, &format!("FUNCTION {command}")),
                COMPLETED
            );
            state.step_to(Duration::ZERO);
        }
        state.step_to(OVERLAY_OUT_DELAY);
        assert_eq!(state.document().overlay(1), None);
        assert_eq!(state.document().overlay(2), Some(2));
        assert_eq!(state.document().input_flag(1, "solo"), Some(false));
        assert_eq!(state.document().input_flag(2, "solo"), Some(true));
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn a_second_fade_to_black_respects_the_queued_toggle() {
        let mut state = State::new(served(XML));
        let mut receiver = state.signals.pushes.subscribe();
        let delay = state.variants.fade_to_black_on.delay();
        assert_eq!(prepared(&mut state, "FUNCTION FadeToBlack"), COMPLETED);
        assert_eq!(prepared(&mut state, "FUNCTION FadeToBlack"), COMPLETED);
        assert_eq!(state.document().flag("fadeToBlack"), Some(false));
        state.step_to(delay + delay);
        assert_eq!(state.document().flag("fadeToBlack"), Some(true));
        let effects: Vec<_> = state
            .applied
            .iter()
            .map(|effect| (effect.elapsed, &effect.kind))
            .collect();
        assert_eq!(effects, [(delay, &EffectKind::FadeToBlack { on: true })]);
        assert_eq!(
            sent(&mut receiver),
            [
                format!("TALLY OK {}\r\n", state.tally()),
                "ACTS OK FadeToBlack 1\r\n".to_owned()
            ]
        );
        let gaps: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            gaps,
            ["FadeToBlack while a change of Fade to Black is queued"]
        );
    }

    #[test]
    fn streaming_requests_respect_the_queued_stop() {
        for name in ["StartStreaming", "StopStreaming"] {
            let mut state = State::new(served(XML));
            let mut receiver = state.signals.pushes.subscribe();
            assert_eq!(prepared(&mut state, "FUNCTION StartStreaming"), COMPLETED);
            assert_eq!(prepared(&mut state, &format!("FUNCTION {name}")), COMPLETED);
            state.step_to(UNCONFIGURED_STREAMING_DELAY);
            assert_eq!(state.document().flag("streaming"), Some(false));
            let effects: Vec<_> = state
                .applied
                .iter()
                .map(|effect| (effect.elapsed, &effect.kind))
                .collect();
            assert_eq!(
                effects,
                [(UNCONFIGURED_STREAMING_DELAY, &EffectKind::StreamingStopped)]
            );
            assert_eq!(sent(&mut receiver), ["ACTS OK Streaming 0\r\n"]);
            let gaps: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
            assert_eq!(
                gaps,
                [format!("{name} while a change of streaming is queued")]
            );
        }
    }

    #[test]
    fn a_cut_transition_or_stinger_counts_as_a_take_until_it_ends() {
        let gt_fixture = XML.replace(
            "</inputs>",
            &format!(r#"<input key="c" number="3" type="GT" title="{GT_FIXTURE_TITLE}" state="Paused" /></inputs>"#),
        ).replace("</overlays>", r#"<overlay number="9" /></overlays>"#);
        for (command, duration, gt) in [
            ("CutDirect Input=2", CUT_DELAY, false),
            ("Fade Duration=500", Duration::from_millis(500), false),
            ("Stinger1 Input=2", STINGER_DURATION, false),
            ("Stinger1 Input=2", GT_STINGER_STOP, true),
        ] {
            let mut state = State::new(served(if gt { &gt_fixture } else { XML }));
            if gt {
                state.stinger_gt_inputs.insert(1, 3);
            }
            assert!(!state.taking(), "{command}");
            assert_eq!(
                prepared(&mut state, &format!("FUNCTION {command}")),
                COMPLETED
            );
            assert!(state.taking(), "{command}");
            state.step_to(duration - Duration::from_millis(1));
            assert!(state.taking(), "{command}");
            state.step_to(duration);
            assert!(!state.taking(), "{command}");
            assert_eq!(state.document().program(), Some(2), "{command}");
            assert!(state.uncharacterised_requests.is_empty(), "{command}");
        }
    }

    #[test]
    fn a_ptz_move_to_a_virtual_input_acknowledges_without_a_document_change() {
        let with_virtual = XML.replace(
            "</inputs>",
            "<input key=\"v\" number=\"3\" type=\"Virtual\" title=\"PTZ - B\" shortTitle=\"B\" /></inputs>",
        );
        let mut state = State::new(served(&with_virtual));
        let mut receiver = state.signals.pushes.subscribe();
        let command = "FUNCTION PTZMoveToVirtualInputPosition Input=3";
        assert_eq!(prepared(&mut state, command), COMPLETED);
        assert!(state.pending.is_empty());
        assert_eq!(state.document().text(), with_virtual);
        assert!(sent(&mut receiver).is_empty());
        assert!(state.uncharacterised_requests.is_empty());
    }

    /// The baseline document as `bus-inputs-20261208` found its project:
    /// Program on input 3, Preview on input 2, and a second mix, numbered 2,
    /// with input 1 on its Preview and input 2 on its Program.
    fn with_a_second_mix() -> String {
        let main = "<preview>4</preview><active>1</active>";
        let mix = "<mix number=\"2\"><preview>1</preview><active>2</active></mix><audio>";
        assert!(BASELINE_XML.contains(main) && BASELINE_XML.contains("<audio>"));
        BASELINE_XML
            .replacen(main, "<preview>2</preview><active>3</active>", 1)
            .replacen("<audio>", mix, 1)
    }

    /// The test document with further NDI inputs titled `titles`, numbered
    /// from 3 and keyed by their titles in lower case.
    fn with_inputs(titles: &[&str]) -> String {
        let more: String = (3_u32..)
            .zip(titles)
            .map(|(number, title)| {
                let key = title.to_lowercase();
                format!(
                    "<input key=\"{key}\" number=\"{number}\" type=\"NDI\" title=\"{title}\" \
                     shortTitle=\"{title}\" />"
                )
            })
            .collect();
        XML.replace("</inputs>", &format!("{more}</inputs>"))
    }

    /// The TALLY push of the baseline's 21 inputs whose first digits are
    /// `first` and whose other digits are 0.
    fn tally(first: &str) -> String {
        format!("TALLY OK {first:0<21}\r\n")
    }

    /// The ACTS push of `event`.
    fn acts(event: &str) -> String {
        format!("ACTS OK {event}\r\n")
    }

    /// The kinds of the effects applied from index `from` on.
    fn kinds(state: &State, from: usize) -> Vec<EffectKind> {
        state.applied[from..]
            .iter()
            .map(|effect| effect.kind.clone())
            .collect()
    }

    /// The inputs on Program and Preview of the main mix.
    fn buses(state: &State) -> (Option<u32>, Option<u32>) {
        (state.document().program(), state.document().preview())
    }

    /// The requests recorded as uncharacterised, in order.
    fn recorded(state: &State) -> Vec<String> {
        state.uncharacterised_requests.iter().cloned().collect()
    }

    /// The title and the short title of input `number`.
    fn titles(state: &State, number: u32) -> (String, String) {
        let attribute = |key| state.document().input_attr(number, key).unwrap_or_default();
        (attribute("title"), attribute("shortTitle"))
    }

    /// Send `SetInputName` for the input `input` names with `Value=<value>`,
    /// and apply it, as sending the reply does.
    fn rename(state: &mut State, input: &str, value: &str) {
        let command = format!("FUNCTION SetInputName Input={input}&Value={value}");
        assert_eq!(prepared(state, &command), COMPLETED, "{command}");
        state.apply_due();
    }

    /// Send `request` to a switcher serving `xml`, let ten seconds pass, and
    /// check that it was acknowledged, changed nothing, pushed nothing and
    /// recorded `records`.
    fn changes_nothing(xml: &str, request: &str, records: &[&str]) {
        let mut state = State::new(served(xml));
        let mut receiver = state.signals.pushes.subscribe();
        let command = format!("FUNCTION {request}");
        assert_eq!(prepared(&mut state, &command), COMPLETED, "{request}");
        assert!(state.pending.is_empty(), "{request}");
        state.step_to(Duration::from_secs(10));
        assert_eq!(state.document().text(), xml, "{request}");
        assert!(state.applied.is_empty(), "{request}");
        assert!(sent(&mut receiver).is_empty(), "{request}");
        assert_eq!(recorded(&state), records, "{request}");
    }

    #[test]
    fn zero_minus_one_and_no_input_are_the_bus_inputs_in_six_functions() {
        // The `…-input-zero`, `…-input-minus-one` and `…-input-missing`
        // scenarios of `bus-inputs-20261208`, each sent with Program on
        // input 3 and Preview on input 2: 0 is the input on Preview, -1 the
        // input on Program, and a request without `Input` acts on the input
        // on Preview.
        let fixture = with_a_second_mix();
        let fader = |input: u32| vec![acts(&format!("InputVolume {input} 0.0625"))];
        let unmuted = |input: u32| vec![acts(&format!("InputAudio {input} 1"))];
        let unchanged = || vec![tally("021")];
        let previewed = || {
            vec![
                acts("InputPreview 2 0"),
                acts("InputPreview 3 1"),
                tally("001"),
            ]
        };
        let cut = || vec![acts("Input 3 0"), acts("Input 2 1"), tally("01")];
        let overlaid = |input: u32, digits: &str| {
            let mut lines = vec![tally(digits); usize::from(OVERLAY_IN_TALLY_PUSHES)];
            lines.push(acts(&format!("Overlay1 {input} 1")));
            lines.push(tally(digits));
            lines
        };
        let level = |input| vec![EffectKind::Volume { input, level: 50.0 }];
        let audible = |input| vec![EffectKind::Mute { input, on: false }];
        let shown = |input| {
            vec![EffectKind::Overlay {
                channel: 1,
                input: Some(input),
            }]
        };
        let taken = || vec![EffectKind::Cut { input: 2 }];
        let now = Duration::ZERO;
        // Each request with the pushes before its reply, how long after the
        // reply the others follow, those pushes, its effects, and Program
        // and Preview after it.
        let cases = [
            // `volume-input-zero`, `volume-input-minus-one` and
            // `volume-input-missing`: the event precedes the reply.
            (
                "SetVolume Input=0&Value=50",
                fader(2),
                now,
                vec![],
                level(2),
                (3, 2),
            ),
            (
                "SetVolume Input=%2D1&Value=50",
                fader(3),
                now,
                vec![],
                level(3),
                (3, 2),
            ),
            (
                "SetVolume Value=50",
                fader(2),
                now,
                vec![],
                level(2),
                (3, 2),
            ),
            // `audio-input-zero`, `audio-input-minus-one` and
            // `audio-input-missing`: inputs 2 and 3 are muted.
            (
                "AudioOn Input=0",
                unmuted(2),
                now,
                vec![],
                audible(2),
                (3, 2),
            ),
            (
                "AudioOn Input=%2D1",
                unmuted(3),
                now,
                vec![],
                audible(3),
                (3, 2),
            ),
            ("AudioOn", unmuted(2), now, vec![], audible(2), (3, 2)),
            // `preview-input-zero` and `preview-input-missing`: one TALLY
            // push for the input Preview holds already.
            // `preview-input-minus-one`: the Program input goes to Preview.
            (
                "PreviewInput Input=0",
                vec![],
                now,
                unchanged(),
                vec![],
                (3, 2),
            ),
            (
                "PreviewInput Input=%2D1",
                vec![],
                now,
                previewed(),
                vec![EffectKind::Preview { input: 3 }],
                (3, 3),
            ),
            ("PreviewInput", vec![], now, unchanged(), vec![], (3, 2)),
            // `active-input-zero` and `active-input-missing`: the Preview
            // input is cut to Program. `active-input-minus-one`: one TALLY
            // push.
            ("ActiveInput Input=0", vec![], now, cut(), taken(), (2, 2)),
            (
                "ActiveInput Input=%2D1",
                vec![],
                now,
                unchanged(),
                vec![],
                (3, 2),
            ),
            ("ActiveInput", vec![], now, cut(), taken(), (2, 2)),
            // `cut-direct-input-zero` and `cut-direct-input-missing`: the
            // same cut, after the delay of `CutDirect`.
            // `cut-direct-input-minus-one`: nothing.
            (
                "CutDirect Input=0",
                vec![],
                CUT_DELAY,
                cut(),
                taken(),
                (2, 2),
            ),
            (
                "CutDirect Input=%2D1",
                vec![],
                CUT_DELAY,
                vec![],
                vec![],
                (3, 2),
            ),
            ("CutDirect", vec![], CUT_DELAY, cut(), taken(), (2, 2)),
            // `overlay-input-zero`, `overlay-input-missing` and
            // `overlay-input-minus-one`.
            (
                "OverlayInput1In Input=0",
                vec![],
                Duration::ZERO,
                overlaid(2, "011"),
                shown(2),
                (3, 2),
            ),
            (
                "OverlayInput1In Input=%2D1",
                vec![],
                Duration::ZERO,
                overlaid(3, "021"),
                shown(3),
                (3, 2),
            ),
            (
                "OverlayInput1In",
                vec![],
                Duration::ZERO,
                overlaid(2, "011"),
                shown(2),
                (3, 2),
            ),
        ];
        for (request, before, delay, after, effects, on_buses) in cases {
            let mut state = State::new(served(&fixture));
            let mut receiver = state.signals.pushes.subscribe();
            let command = format!("FUNCTION {request}");
            assert_eq!(prepared(&mut state, &command), COMPLETED, "{request}");
            assert_eq!(sent(&mut receiver), before, "{request} before its reply");
            if let Some(earlier) = delay.checked_sub(Duration::from_millis(1)) {
                state.step_to(earlier);
                assert!(sent(&mut receiver).is_empty(), "{request} too early");
            }
            state.step_to(delay);
            assert_eq!(sent(&mut receiver), after, "{request}");
            state.step_to(Duration::from_secs(10));
            assert!(sent(&mut receiver).is_empty(), "{request} later");
            assert_eq!(kinds(&state, 0), effects, "{request}");
            let (program, preview) = on_buses;
            assert_eq!(buses(&state), (Some(program), Some(preview)), "{request}");
            assert!(state.uncharacterised_requests.is_empty(), "{request}");
        }
    }

    #[test]
    fn an_input_that_names_no_input_is_ignored_by_the_six_functions_sent_one() {
        // The `…-input-empty` and `…-input-unlisted` scenarios of
        // `bus-inputs-20261208`, the latter with the number after the last
        // input's, `volume-input-unlisted-fraction`, and `Input=99` in
        // `missing-preview-input` of `drive-20261123-corrected`: each was
        // acknowledged, changed nothing and pushed nothing.
        let fixture = with_a_second_mix();
        for request in [
            "SetVolume Input=&Value=50",
            "SetVolume Input=22&Value=50",
            "SetVolume Input=22&Value=50.5",
            "PreviewInput Input=",
            "PreviewInput Input=99",
            "CutDirect Input=",
            "CutDirect Input=22",
            "ActiveInput Input=",
            "ActiveInput Input=22",
            "AudioOn Input=",
            "AudioOn Input=22",
            "OverlayInput1In Input=",
            "OverlayInput1In Input=22",
        ] {
            changes_nothing(&fixture, request, &[]);
        }
    }

    #[test]
    fn a_missing_or_unknown_input_is_uncharacterised_in_every_other_function() {
        // No capture sends these without `Input` or with one that names no
        // input: each with the rest of a query it is otherwise sent with.
        let others = [
            ("AudioOff", ""),
            ("Audio", ""),
            ("SoloOn", ""),
            ("SoloOff", ""),
            ("Solo", ""),
            ("SoloPFL", ""),
            ("AudioBusOn", "Value=A"),
            ("AudioBus", "Value=A"),
            ("SetVolumeFade", "Value=50%2C200"),
            ("Merge", ""),
            ("Zoom", ""),
            ("Wipe", ""),
            ("Slide", ""),
            ("Stinger1", ""),
            ("OverlayInput1", ""),
            ("PTZMoveToVirtualInputPosition", ""),
            ("CreateVirtualInput", ""),
            ("SetInputName", "Value=Capture+Shared"),
            ("RemoveInput", ""),
            ("SetText", "SelectedName=Headline.Text&Value=x"),
            ("SetStingerGTInput1", ""),
        ];
        let fixture = with_a_second_mix();
        for (name, rest) in others {
            let (bare, and) = if rest.is_empty() {
                (name.to_owned(), String::new())
            } else {
                (format!("{name} {rest}"), format!("&{rest}"))
            };
            let missing = format!("{name} without Input");
            changes_nothing(&fixture, &bare, &[missing.as_str()]);
            let unknown = format!("{name} with an Input that names no input");
            for input in ["", "22", "Nobody"] {
                let request = format!("{name} Input={input}{and}");
                changes_nothing(&fixture, &request, &[unknown.as_str()]);
            }
        }
        // `Fade` and `Cut` without `Input` take the input on Preview
        // (`fade-without-input` in `gaps-20261206`, `cut-swap` in the output
        // captures), and no capture sends either one that names no input.
        for name in ["Fade", "Cut"] {
            let unknown = format!("{name} with an Input that names no input");
            for input in ["", "22"] {
                let request = format!("{name} Input={input}");
                changes_nothing(&fixture, &request, &[unknown.as_str()]);
            }
        }
    }

    #[test]
    fn active_input_cuts_to_its_input_at_the_reply_and_leaves_preview() {
        // `active-input-number` in `bus-inputs-20261208`: with Program on
        // input 3 and Preview on input 2, `ActiveInput Input=4` sent the
        // `Input` events and the TALLY push of a cut just after its reply,
        // and Preview stayed.
        let mut state = State::new(served(&with_a_second_mix()));
        let mut receiver = state.signals.pushes.subscribe();
        let command = "FUNCTION ActiveInput Input=4";
        assert_eq!(prepared(&mut state, command), COMPLETED);
        assert!(state.applied.is_empty(), "nothing applies before the reply");
        assert!(sent(&mut receiver).is_empty());
        state.apply_due();
        assert_eq!(
            sent(&mut receiver),
            [acts("Input 3 0"), acts("Input 4 1"), tally("0201")]
        );
        assert_eq!(buses(&state), (Some(4), Some(2)));
        let [effect] = &state.applied[..] else {
            panic!("one effect");
        };
        assert_eq!(effect.elapsed, Duration::ZERO);
        assert_eq!(effect.kind, EffectKind::Cut { input: 4 });
        assert_eq!(
            (effect.before_program, effect.before_preview),
            (Some(3), Some(2))
        );
        assert_eq!((effect.program, effect.preview), (Some(4), Some(2)));
        // `active-input-minus-one`: the input on Program stays there, and
        // vMix sends one TALLY push and no event.
        for input in ["%2D1", "4"] {
            let command = format!("FUNCTION ActiveInput Input={input}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{input}");
            assert_eq!(sent(&mut receiver), [tally("0201")], "{input}");
        }
        assert_eq!(state.applied.len(), 1);
        // `Mix=0` is the main mix, as `main-mix` in `edges-20261123` shows
        // for `PreviewInput`.
        let command = "FUNCTION ActiveInput Input=1&Mix=0";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(
            sent(&mut receiver),
            [acts("Input 4 0"), acts("Input 1 1"), tally("1200")]
        );
        assert_eq!(buses(&state), (Some(1), Some(2)));
        assert_eq!(state.applied.len(), 2);
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn active_input_during_another_take_is_uncharacterised() {
        // No capture sends `ActiveInput` while a transition, a stinger or
        // another take to Program is under way.
        let record = ["ActiveInput during a transition, a stinger or another take"];
        let request = "FUNCTION ActiveInput Input=5";
        // Each take of input 4 from Program 3, how long after it the request
        // comes, and when the take is over.
        for (take, after, over) in [
            // A transition still queued, and one under way.
            ("Fade Input=4&Duration=500", 0, 500),
            ("Fade Input=4&Duration=500", 100, 500),
            // A stinger without a GT source, which runs as a transition.
            ("Stinger1 Input=4", 100, 500),
            // A cut still to come.
            ("CutDirect Input=4", 0, 20),
            ("CutDirect Input=4", 19, 20),
            // Another `ActiveInput` whose cut has not applied yet.
            ("ActiveInput Input=4", 0, 0),
        ] {
            let mut state = State::new(served(&with_a_second_mix()));
            let command = format!("FUNCTION {take}");
            assert_eq!(prepared(&mut state, &command), COMPLETED, "{take}");
            if after > 0 {
                state.step_to(Duration::from_millis(after));
            }
            let before = state.document().text().to_owned();
            let applied = state.applied.len();
            assert_eq!(prepared(&mut state, request), COMPLETED, "{take}");
            assert_eq!(state.document().text(), before, "{take}");
            assert_eq!(state.applied.len(), applied, "{take}");
            assert_eq!(recorded(&state), record, "{take} after {after} ms");
            // The take ends as if the request had not come, and the request
            // is then performed.
            state.step_to(Duration::from_millis(over));
            assert_eq!(state.document().program(), Some(4), "{take}");
            assert_eq!(acknowledged(&mut state, request), COMPLETED, "{take}");
            assert_eq!(state.document().program(), Some(5), "{take}");
            assert_eq!(state.uncharacterised_requests.len(), 1, "{take}");
        }

        // Whatever its `Input`: none, one that names no input, the input
        // still on Program, the buses themselves and the input being taken
        // there. Each of them changes nothing on its own or sends a TALLY
        // push only, and no capture shows that it does so during a take.
        for input in [
            "",
            " Input=",
            " Input=99",
            " Input=3",
            " Input=0",
            " Input=%2D1",
            " Input=4",
        ] {
            let request = format!("FUNCTION ActiveInput{input}");
            let mut state = State::new(served(&with_a_second_mix()));
            let mut receiver = state.signals.pushes.subscribe();
            let fade = "FUNCTION Fade Input=4&Duration=500";
            assert_eq!(prepared(&mut state, fade), COMPLETED);
            state.step_to(Duration::from_millis(100));
            sent(&mut receiver);
            let before = state.document().text().to_owned();
            let applied = state.applied.len();
            assert_eq!(acknowledged(&mut state, &request), COMPLETED, "{request}");
            assert_eq!(state.document().text(), before, "{request}");
            assert_eq!(state.applied.len(), applied, "{request}");
            assert!(sent(&mut receiver).is_empty(), "{request}");
            assert_eq!(recorded(&state), record, "{request}");
        }

        // A configured GT stinger, as the media captures run one: from its
        // start until its source stops.
        let fixture =
            include_str!("../../tests/corpus/29.0.0.47/media-title-stinger-20261123/baseline.xml");
        let mut state = State::new(served(fixture));
        let configure = "FUNCTION SetStingerGTInput1 Input=3";
        assert_eq!(acknowledged(&mut state, configure), COMPLETED);
        assert_eq!(prepared(&mut state, "FUNCTION Stinger1 Input=2"), COMPLETED);
        // Before the stinger swaps the buses, and after: an input that is
        // on Program at neither time.
        let request = "FUNCTION ActiveInput Input=3";
        for at in [200, 1000] {
            state.step_to(Duration::from_millis(at));
            assert_eq!(prepared(&mut state, request), COMPLETED, "{at} ms");
            assert_eq!(recorded(&state), record, "{at} ms");
        }
        state.step_to(GT_STINGER_STOP);
        assert_eq!(state.document().program(), Some(2));
        assert_eq!(acknowledged(&mut state, request), COMPLETED);
        assert_eq!(state.document().program(), Some(3));
        assert_eq!(state.uncharacterised_requests.len(), 1);
    }

    #[test]
    fn a_take_on_another_mix_sends_that_mixes_events_and_leaves_the_tally() {
        // `preview-input-mix` and `active-input-mix` in
        // `bus-inputs-20261208`: `Mix=1` is the mix the document numbers 2,
        // with input 1 on its Preview and input 2 on its Program. Each sent
        // the events of its bus under the mix's number, and a TALLY push of
        // the main mix's digits, unchanged.
        let fixture = with_a_second_mix();
        let mut state = State::new(served(&fixture));
        let mut receiver = state.signals.pushes.subscribe();
        let steps = [
            (
                "PreviewInput Input=4&Mix=1",
                ["InputPreviewMix2 1 0", "InputPreviewMix2 4 1"],
                EffectKind::MixPreview { mix: 2, input: 4 },
            ),
            (
                "ActiveInput Input=4&Mix=1",
                ["InputMix2 2 0", "InputMix2 4 1"],
                EffectKind::MixProgram { mix: 2, input: 4 },
            ),
            // `preview-input-zero-mix` and `preview-input-minus-one-mix`: 0
            // and -1 are still the inputs on the main mix's Preview and
            // Program, inputs 2 and 3.
            (
                "PreviewInput Input=0&Mix=1",
                ["InputPreviewMix2 4 0", "InputPreviewMix2 2 1"],
                EffectKind::MixPreview { mix: 2, input: 2 },
            ),
            (
                "PreviewInput Input=%2D1&Mix=1",
                ["InputPreviewMix2 2 0", "InputPreviewMix2 3 1"],
                EffectKind::MixPreview { mix: 2, input: 3 },
            ),
        ];
        for (index, (request, [off, on], effect)) in steps.into_iter().enumerate() {
            let command = format!("FUNCTION {request}");
            assert_eq!(prepared(&mut state, &command), COMPLETED, "{request}");
            assert!(sent(&mut receiver).is_empty(), "{request} before its reply");
            state.apply_due();
            assert_eq!(
                sent(&mut receiver),
                [acts(off), acts(on), tally("021")],
                "{request}"
            );
            assert_eq!(kinds(&state, index), [effect], "{request}");
            assert_eq!(buses(&state), (Some(3), Some(2)), "{request}");
        }
        // Nothing but the buses of the mix changed.
        let before = "<mix number=\"2\"><preview>1</preview><active>2</active></mix>";
        let after = "<mix number=\"2\"><preview>3</preview><active>4</active></mix>";
        assert_eq!(state.document().text(), fixture.replace(before, after));
        let late = state
            .applied
            .iter()
            .any(|effect| effect.elapsed != Duration::ZERO);
        assert!(!late, "each applies at its reply");
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn a_take_for_a_mix_the_document_does_not_list_is_ignored_only_as_a_preview() {
        // `preview-input-mix-number` in `bus-inputs-20261208`, `Mix=2` where
        // the only other mix is numbered 2, and `missing-mix` in
        // `edges-20261123`, `Mix=99` in a document without another mix: vMix
        // acknowledged `PreviewInput` and changed nothing. No capture sends
        // `ActiveInput` for such a mix.
        let record = ["ActiveInput for a mix the document does not list"];
        for (xml, mix) in [
            (with_a_second_mix(), 2),
            (with_a_second_mix(), 99),
            (BASELINE_XML.to_owned(), 1),
            (BASELINE_XML.to_owned(), 99),
        ] {
            changes_nothing(&xml, &format!("PreviewInput Input=5&Mix={mix}"), &[]);
            changes_nothing(&xml, &format!("ActiveInput Input=5&Mix={mix}"), &record);
        }
    }

    #[test]
    fn a_take_on_another_mix_that_no_capture_covers_is_uncharacterised() {
        let fixture = with_a_second_mix();
        // The input the bus of the mix holds already: input 1 on the Preview
        // of mix 2, and input 2 on its Program, which is also the input on
        // the main mix's Preview.
        for (request, name) in [
            ("PreviewInput Input=1&Mix=1", "PreviewInput"),
            ("ActiveInput Input=2&Mix=1", "ActiveInput"),
            ("ActiveInput Input=0&Mix=1", "ActiveInput"),
        ] {
            let record = format!("{name} of the input on that bus of another mix");
            changes_nothing(&fixture, request, &[record.as_str()]);
        }
        // A `Mix` spelt as no capture of these functions spells one: each
        // is a plain number.
        for mix in ["", "00", "01", "%2B1", "%201", "1%20", "1.0", "%2D1", "one"] {
            for name in ["PreviewInput", "ActiveInput"] {
                let request = format!("{name} Input=4&Mix={mix}");
                let record = format!("{name} with a Mix other than a plain number");
                changes_nothing(&fixture, &request, &[record.as_str()]);
            }
        }
        // A mix whose bus holds no input, which no captured document has.
        let listed = "<mix number=\"2\"><preview>1</preview>";
        let empty = fixture.replace(listed, "<mix number=\"2\"><preview></preview>");
        assert_ne!(empty, fixture);
        let record = ["PreviewInput without an input on that bus of the mix"];
        changes_nothing(&empty, "PreviewInput Input=4&Mix=1", &record);

        // Every captured request for another mix names an input. On the main
        // mix a request without `Input` takes the input on Preview and one
        // whose `Input` names no input is ignored, and no capture shows
        // either for another mix.
        for name in ["PreviewInput", "ActiveInput"] {
            let record = format!("{name} for another mix without Input");
            changes_nothing(&fixture, &format!("{name} Mix=1"), &[record.as_str()]);
            let record = format!("{name} for another mix with an Input that names no input");
            for input in ["", "99", "Missing", "%20"] {
                let request = format!("{name} Input={input}&Mix=1");
                changes_nothing(&fixture, &request, &[record.as_str()]);
            }
        }

        // A mix the document lists without the bus, which no captured
        // document has: it is no mix the document does not list, which
        // `PreviewInput` is ignored for.
        let both = "<mix number=\"2\"><preview>1</preview><active>2</active></mix>";
        for (name, kept, record) in [
            (
                "PreviewInput",
                "<mix number=\"2\"><active>2</active></mix>",
                "PreviewInput for a mix without a preview element",
            ),
            (
                "ActiveInput",
                "<mix number=\"2\"><preview>1</preview></mix>",
                "ActiveInput for a mix without an active element",
            ),
        ] {
            let lacking = fixture.replace(both, kept);
            assert_ne!(lacking, fixture);
            changes_nothing(&lacking, &format!("{name} Input=4&Mix=1"), &[record]);
            // The bus it does list is taken as in any mix.
            let other = if name == "PreviewInput" {
                "ActiveInput"
            } else {
                "PreviewInput"
            };
            let mut state = State::new(served(&lacking));
            let request = format!("FUNCTION {other} Input=4&Mix=1");
            assert_eq!(acknowledged(&mut state, &request), COMPLETED, "{request}");
            assert_eq!(state.applied.len(), 1, "{request}");
            assert!(state.uncharacterised_requests.is_empty(), "{request}");
        }
    }

    #[test]
    fn create_virtual_input_lists_a_view_of_a_colour_input_at_the_reply() {
        // `virtual-created` in `added-inputs-20261208`: a Virtual input made
        // from a Colour input titled `Capture Source`, in a document without
        // a Blank input. It was listed after the last input when the reply
        // came, named after its source, with one TALLY push and no event.
        let xml = Document::new()
            .input("Colour", "Colour")
            .input("Colour", "Capture Source")
            .to_xml();
        let mut state = State::new(served(&xml));
        let mut receiver = state.signals.pushes.subscribe();
        let create = "FUNCTION CreateVirtualInput Input=2";
        assert_eq!(prepared(&mut state, create), COMPLETED);
        assert_eq!(state.document().text(), xml, "not before the reply");
        assert!(sent(&mut receiver).is_empty());
        state.apply_due();
        // The element as vMix writes it.
        let key = state
            .document()
            .input_attr(3, "key")
            .expect("the new input's key");
        assert!(!xml.contains(&key), "a key of its own");
        let element = format!(
            "<input key=\"{key}\" number=\"3\" type=\"Virtual\" title=\"Virtual - Capture Source\" \
             shortTitle=\"Capture Source\" state=\"Paused\" position=\"0\" duration=\"0\" \
             loop=\"False\">Virtual - Capture Source</input></inputs>"
        );
        assert!(
            state.document().text().contains(&element),
            "{}",
            state.document().text()
        );
        assert_eq!(state.document().inputs().len(), 3);
        assert_eq!(sent(&mut receiver), ["TALLY OK 120\r\n"]);
        let [effect] = &state.applied[..] else {
            panic!("one effect");
        };
        let made = EffectKind::AddVirtual {
            input: 3,
            source: 2,
        };
        assert_eq!((effect.elapsed, &effect.kind), (Duration::ZERO, &made));
        assert!(state.pending.is_empty());
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn create_virtual_input_is_modelled_only_as_the_capture_made_one() {
        // No capture makes a Virtual input from an input of another type,
        // such as the cameras and the Virtual inputs of the baseline, and
        // none shows whether one replaces a Blank input as a new Colour
        // input does.
        let not_colour = ["CreateVirtualInput of an input that is not a Colour input"];
        let blank = ["CreateVirtualInput in a document that lists a Blank input"];
        let with_blank = Document::new().input("Colour", "Colour").to_xml();
        changes_nothing(BASELINE_XML, "CreateVirtualInput Input=1", &not_colour);
        changes_nothing(BASELINE_XML, "CreateVirtualInput Input=6", &not_colour);
        changes_nothing(&with_blank, "CreateVirtualInput Input=1", &blank);
        changes_nothing(&with_blank, "CreateVirtualInput Input=2", &not_colour);

        // Nor from a Virtual input made here.
        let xml = Document::new()
            .input("Colour", "A")
            .input("Colour", "B")
            .to_xml();
        let mut state = State::new(served(&xml));
        let create = "FUNCTION CreateVirtualInput Input=2";
        assert_eq!(acknowledged(&mut state, create), COMPLETED);
        assert!(state.uncharacterised_requests.is_empty());
        let again = "FUNCTION CreateVirtualInput Input=3";
        assert_eq!(acknowledged(&mut state, again), COMPLETED);
        assert_eq!(state.document().inputs().len(), 3);
        assert_eq!(state.applied.len(), 1);
        assert_eq!(recorded(&state), not_colour);
    }

    #[test]
    fn set_input_name_gives_a_colour_input_a_name_of_its_own() {
        let pair = |name: &str| (name.to_owned(), name.to_owned());
        let xml = Document::new()
            .input("NDI", "Camera")
            .input("Colour", "Colour")
            .input("Colour", "Colour")
            .to_xml();
        let mut state = State::new(served(&xml));
        let mut receiver = state.signals.pushes.subscribe();
        // `title-shared` in `added-inputs-20261208`: the input has its name
        // at the reply, and two inputs may have one name.
        let command = "FUNCTION SetInputName Input=2&Value=Capture+Shared";
        assert_eq!(prepared(&mut state, command), COMPLETED);
        assert_eq!(titles(&state, 2), pair("Colour"), "before the reply");
        state.apply_due();
        assert_eq!(titles(&state, 2), pair("Capture Shared"));
        rename(&mut state, "3", "Capture+Shared");
        assert_eq!(titles(&state, 3), pair("Capture Shared"));
        let renamed = |input, title: &str| EffectKind::Rename {
            input,
            title: title.to_owned(),
        };
        assert_eq!(
            kinds(&state, 0),
            [renamed(2, "Capture Shared"), renamed(3, "Capture Shared")]
        );
        assert_eq!(state.applied[0].elapsed, Duration::ZERO);
        // `title-reset`: `Colour`, the name vMix gives a Colour input, is no
        // name of its own, so the request is acknowledged and changes
        // nothing. An empty `Value` takes the input's own name away.
        let command = "FUNCTION SetInputName Input=2&Value=Colour";
        assert_eq!(prepared(&mut state, command), COMPLETED);
        assert!(state.pending.is_empty());
        assert_eq!(titles(&state, 2), pair("Capture Shared"));
        rename(&mut state, "2", "");
        assert_eq!(titles(&state, 2), pair("Colour"));
        // `title-blank`: a single space is a name. `title-later-number`: so
        // is a number.
        rename(&mut state, "3", "%20");
        assert_eq!(titles(&state, 3), pair(" "));
        rename(&mut state, "3", "24");
        assert_eq!(titles(&state, 3), pair("24"));
        rename(&mut state, "3", "");
        assert_eq!(titles(&state, 3), pair("Colour"));
        // The session received no push for any of them.
        assert!(sent(&mut receiver).is_empty());
        assert!(state.uncharacterised_requests.is_empty());

        // An input of another type that no Virtual input names: no capture
        // shows the name vMix gives one, so it takes any name but an empty
        // one, which is not characterised.
        rename(&mut state, "1", "Wide");
        assert_eq!(titles(&state, 1), pair("Wide"));
        assert!(state.uncharacterised_requests.is_empty());
        let command = "FUNCTION SetInputName Input=1&Value=";
        assert_eq!(prepared(&mut state, command), COMPLETED);
        assert!(state.pending.is_empty());
        assert_eq!(titles(&state, 1), pair("Wide"));
        assert_eq!(
            recorded(&state),
            [
                "SetInputName with an empty Value of an input that is neither a Colour input nor \
                 a Virtual input"
            ]
        );
        assert!(sent(&mut receiver).is_empty());
    }

    #[test]
    fn set_input_name_of_a_virtual_input_made_here_follows_the_capture() {
        let pair = |title: &str, short: &str| (title.to_owned(), short.to_owned());
        // Two cameras on the buses, a Colour input titled `Capture Source`
        // and the Virtual input made from it, input 4: `virtual-created` in
        // `added-inputs-20261208`.
        let xml = Document::new()
            .input("NDI", "Camera")
            .input("NDI", "Wide")
            .input("Colour", "Colour")
            .to_xml();
        let mut state = State::new(served(&xml));
        let mut receiver = state.signals.pushes.subscribe();
        rename(&mut state, "3", "Capture+Source");
        let create = "FUNCTION CreateVirtualInput Input=3";
        assert_eq!(acknowledged(&mut state, create), COMPLETED);
        let named_after_source = pair("Virtual - Capture Source", "Capture Source");
        assert_eq!(titles(&state, 4), named_after_source);
        assert_eq!(sent(&mut receiver), ["TALLY OK 1200\r\n"]);
        // Its source's name is taken away, and it follows.
        rename(&mut state, "3", "");
        assert_eq!(titles(&state, 3), pair("Colour", "Colour"));
        assert_eq!(titles(&state, 4), pair("Virtual - Colour", "Colour"));
        // `virtual-title`: its own name is its short title, and its title
        // that name behind `Virtual - `.
        let shared = pair("Virtual - Capture Shared", "Capture Shared");
        rename(&mut state, "4", "Capture+Shared");
        assert_eq!(titles(&state, 4), shared);
        // With a name of its own it stays as it is when its source is
        // renamed.
        rename(&mut state, "3", "Capture+Source");
        assert_eq!(titles(&state, 3), pair("Capture Source", "Capture Source"));
        assert_eq!(titles(&state, 4), shared);
        // Its source's title, the name vMix gives it, is no name of its
        // own: the request is acknowledged and changes nothing.
        let command = "FUNCTION SetInputName Input=4&Value=Capture+Source";
        assert_eq!(prepared(&mut state, command), COMPLETED);
        assert!(state.pending.is_empty());
        assert_eq!(titles(&state, 4), shared);
        // The title it would have without a name is a name like any other.
        rename(&mut state, "4", "Virtual+-+Capture+Source");
        assert_eq!(
            titles(&state, 4),
            pair(
                "Virtual - Virtual - Capture Source",
                "Virtual - Capture Source"
            )
        );
        // Without a name of its own it follows its source again.
        rename(&mut state, "4", "");
        assert_eq!(titles(&state, 4), named_after_source);
        rename(&mut state, "3", "Capture+Shared");
        assert_eq!(titles(&state, 4), shared);
        // No rename pushed anything.
        assert!(sent(&mut receiver).is_empty());
        assert!(state.uncharacterised_requests.is_empty());

        // `output2-renumbered`: once its source is removed the Virtual input
        // stays listed under the title it had. No capture names it then.
        let remove = "FUNCTION RemoveInput Input=3";
        assert_eq!(prepared(&mut state, remove), COMPLETED);
        state.step_to(state.time + REMOVE_INPUT_DELAY + REMOVE_INPUT_TALLY_DELAY);
        assert_eq!(titles(&state, 3), shared);
        let before = state.document().text().to_owned();
        for value in ["Orphan", ""] {
            let command = format!("FUNCTION SetInputName Input=3&Value={value}");
            assert_eq!(prepared(&mut state, &command), COMPLETED, "{value:?}");
            assert!(state.pending.is_empty(), "{value:?}");
        }
        assert_eq!(state.document().text(), before);
        assert_eq!(
            recorded(&state),
            ["SetInputName of a Virtual input whose source is no longer listed"]
        );
    }

    #[test]
    fn set_input_name_of_an_input_no_capture_covers_is_uncharacterised() {
        let foreign = ["SetInputName of a Virtual input CreateVirtualInput did not make"];
        let named = ["SetInputName of an input a Virtual input names"];
        let untitled = ["SetInputName of an input without a title or short title"];
        let control = ["SetInputName with a control character in the Value"];
        let no_value = ["SetInputName without Value"];
        // A document does not say what its Virtual inputs were made from.
        // Here input 3 is one, a view of input 2 by its short title, which
        // is also the title of the Colour input 4. Input 5 has no short
        // title.
        let more = "<input key=\"v\" number=\"3\" type=\"Virtual\" title=\"PTZ - B\" \
                    shortTitle=\"B\" /><input key=\"c\" number=\"4\" type=\"Colour\" title=\"B\" \
                    shortTitle=\"B\" /><input key=\"d\" number=\"5\" type=\"Colour\" \
                    title=\"Colour\" /></inputs>";
        let xml = XML.replace("</inputs>", more);
        for (query, record) in [
            ("Input=3&Value=X", foreign),
            ("Input=3&Value=", foreign),
            ("Input=2&Value=X", named),
            ("Input=4&Value=X", named),
            ("Input=4&Value=", named),
            ("Input=5&Value=X", untitled),
            ("Input=1&Value=a%09b", control),
            ("Input=1&Value=%7F", control),
            ("Input=1", no_value),
        ] {
            changes_nothing(&xml, &format!("SetInputName {query}"), &record);
        }
        // The cameras of the baseline, each of which some of its Virtual
        // inputs name, and those Virtual inputs.
        for (input, record) in [(1, named), (5, named), (6, foreign), (21, foreign)] {
            let request = format!("SetInputName Input={input}&Value=X");
            changes_nothing(BASELINE_XML, &request, &record);
        }
        // Input 1 here is a camera that no Virtual input names: it takes a
        // name, and nothing is recorded.
        let mut state = State::new(served(&xml));
        rename(&mut state, "1", "Close");
        assert_eq!(titles(&state, 1), ("Close".to_owned(), "Close".to_owned()));
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn a_virtual_input_made_from_a_colour_input_has_a_tally_of_its_own() {
        // `virtual-preview` and `virtual-program` in `added-inputs-20261208`:
        // with the Virtual input on Preview and then on Program, the digit
        // of the Colour input it was made from stayed 0.
        let xml = Document::new()
            .input("NDI", "Camera")
            .input("NDI", "Wide")
            .input("Colour", "Colour")
            .to_xml();
        let mut state = State::new(served(&xml));
        let create = "FUNCTION CreateVirtualInput Input=3";
        assert_eq!(acknowledged(&mut state, create), COMPLETED);
        let mut receiver = state.signals.pushes.subscribe();
        for (request, off, on, digits) in [
            (
                "PreviewInput Input=4",
                "InputPreview 2 0",
                "InputPreview 4 1",
                "1002",
            ),
            (
                "PreviewInput Input=3",
                "InputPreview 4 0",
                "InputPreview 3 1",
                "1020",
            ),
            ("ActiveInput Input=4", "Input 1 0", "Input 4 1", "0021"),
            ("ActiveInput Input=3", "Input 4 0", "Input 3 1", "0010"),
        ] {
            let command = format!("FUNCTION {request}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{request}");
            let push = format!("TALLY OK {digits}\r\n");
            assert_eq!(
                sent(&mut receiver),
                [acts(off), acts(on), push],
                "{request}"
            );
        }
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn remove_input_takes_effect_after_its_delay_and_its_tally_push_later() {
        // `output2-renumbered` and `output2-removed` in
        // `added-inputs-20261208`: the documents read just after the reply
        // still list the input, the next ones do not, and the session
        // received `ACTS OK InputPlaying <n> 0` and, later, the TALLY push.
        let xml = with_inputs(&["C"]);
        let mut state = State::new(served(&xml));
        let mut receiver = state.signals.pushes.subscribe();
        let moment = Duration::from_millis(1);
        assert_eq!(state.removal_delay(), REMOVE_INPUT_DELAY);
        let remove = "FUNCTION RemoveInput Input=3";
        assert_eq!(prepared(&mut state, remove), COMPLETED);
        state.step_to(REMOVE_INPUT_DELAY - moment);
        assert_eq!(state.document().text(), xml, "still listed");
        assert!(sent(&mut receiver).is_empty());
        state.step_to(REMOVE_INPUT_DELAY);
        assert_eq!(state.document().inputs().len(), 2);
        assert!(state.document().input(3).is_none());
        assert_eq!(sent(&mut receiver), ["ACTS OK InputPlaying 3 0\r\n"]);
        let tally_at = REMOVE_INPUT_DELAY + REMOVE_INPUT_TALLY_DELAY;
        state.step_to(tally_at - moment);
        assert!(sent(&mut receiver).is_empty(), "no TALLY push yet");
        state.step_to(tally_at);
        assert_eq!(sent(&mut receiver), ["TALLY OK 12\r\n"]);
        assert!(state.pending.is_empty());
        let effects: Vec<_> = state
            .applied
            .iter()
            .map(|effect| (effect.elapsed, effect.kind.clone()))
            .collect();
        assert_eq!(
            effects,
            [(REMOVE_INPUT_DELAY, EffectKind::Remove { input: 3 })]
        );
        assert!(state.uncharacterised_requests.is_empty());

        // An operator's removal is immediate, and its TALLY push follows as
        // late.
        let mut state = State::new(served(&xml));
        let mut receiver = state.signals.pushes.subscribe();
        state.operate(OperatorAction::Remove { input: 3 }, None);
        assert_eq!(state.document().inputs().len(), 2);
        assert_eq!(sent(&mut receiver), ["ACTS OK InputPlaying 3 0\r\n"]);
        state.step_to(REMOVE_INPUT_TALLY_DELAY - moment);
        assert!(sent(&mut receiver).is_empty(), "no TALLY push yet");
        state.step_to(REMOVE_INPUT_TALLY_DELAY);
        assert_eq!(sent(&mut receiver), ["TALLY OK 12\r\n"]);
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn removals_asked_for_together_take_effect_one_at_a_time() {
        // The restore steps of `output2-removed` in `added-inputs-20261208`
        // sent two `RemoveInput` together: the first input went, then its
        // TALLY push came, then the second input went, then its TALLY push.
        let event = |input: u32| format!("ACTS OK InputPlaying {input} 0\r\n");
        let tally_of = |digits: &str| format!("TALLY OK {digits}\r\n");
        let moment = Duration::from_millis(1);
        let second = REMOVE_INPUT_DELAY + REMOVE_INPUT_SPACING;
        // In the order of the capture, the later input first; and the
        // earlier one first, whose removal gives the other its number.
        for (first_input, second_input, numbers) in [("4", "3", [4, 3]), ("3", "d", [3, 3])] {
            let mut state = State::new(served(&with_inputs(&["C", "D"])));
            let mut receiver = state.signals.pushes.subscribe();
            let command = format!("FUNCTION RemoveInput Input={first_input}");
            assert_eq!(prepared(&mut state, &command), COMPLETED, "{command}");
            assert_eq!(state.removal_delay(), second, "behind the one to come");
            let command = format!("FUNCTION RemoveInput Input={second_input}");
            assert_eq!(prepared(&mut state, &command), COMPLETED, "{command}");
            let timeline = [
                (REMOVE_INPUT_DELAY, event(numbers[0]), 3),
                (
                    REMOVE_INPUT_DELAY + REMOVE_INPUT_TALLY_DELAY,
                    tally_of("120"),
                    3,
                ),
                (second, event(numbers[1]), 2),
                (second + REMOVE_INPUT_TALLY_DELAY, tally_of("12"), 2),
            ];
            for (at, push, listed) in timeline {
                state.step_to(at - moment);
                assert!(sent(&mut receiver).is_empty(), "before {at:?}");
                state.step_to(at);
                assert_eq!(sent(&mut receiver), [push], "at {at:?}");
                assert_eq!(state.document().inputs().len(), listed, "at {at:?}");
            }
            assert_eq!(titles(&state, 1).0, "A");
            assert_eq!(titles(&state, 2).0, "B");
            let effects: Vec<_> = state
                .applied
                .iter()
                .map(|effect| (effect.elapsed, effect.kind.clone()))
                .collect();
            assert_eq!(
                effects,
                [
                    (REMOVE_INPUT_DELAY, EffectKind::Remove { input: numbers[0] }),
                    (second, EffectKind::Remove { input: numbers[1] }),
                ]
            );
            assert!(state.pending.is_empty());
            assert!(state.uncharacterised_requests.is_empty());
        }

        // A removal asked for a while after one still to come waits for that
        // one all the same.
        let mut state = State::new(served(&with_inputs(&["C", "D"])));
        let remove = "FUNCTION RemoveInput Input=4";
        assert_eq!(prepared(&mut state, remove), COMPLETED);
        let later = Duration::from_millis(30);
        state.step_to(later);
        assert_eq!(state.removal_delay(), second - later);
        // The input a removal still to come names is not removed again.
        assert_eq!(prepared(&mut state, remove), COMPLETED);
        assert_eq!(
            recorded(&state),
            ["RemoveInput of an input that a queued change, a transition or a stinger names"]
        );
    }

    #[test]
    fn a_removal_keeps_its_distance_from_one_that_has_taken_effect() {
        // No capture asks for a removal after another has taken effect and
        // before `REMOVE_INPUT_SPACING` has passed. The two are kept as far
        // apart as the two the capture sent together, so the second never
        // goes before the first one's TALLY push.
        let moment = Duration::from_millis(1);
        let second = REMOVE_INPUT_DELAY + REMOVE_INPUT_SPACING;
        let tally_at = REMOVE_INPUT_DELAY + REMOVE_INPUT_TALLY_DELAY;
        for asked in [REMOVE_INPUT_DELAY, tally_at, REMOVE_INPUT_SPACING] {
            let mut state = State::new(served(&with_inputs(&["C", "D"])));
            let mut receiver = state.signals.pushes.subscribe();
            assert_eq!(
                prepared(&mut state, "FUNCTION RemoveInput Input=4"),
                COMPLETED
            );
            state.step_to(asked);
            assert_eq!(state.document().inputs().len(), 3, "asked at {asked:?}");
            assert_eq!(state.removal_delay(), second - asked);
            assert_eq!(
                prepared(&mut state, "FUNCTION RemoveInput Input=3"),
                COMPLETED
            );
            state.step_to(second - moment);
            assert_eq!(state.document().inputs().len(), 3, "asked at {asked:?}");
            state.step_to(second + REMOVE_INPUT_TALLY_DELAY);
            assert_eq!(state.document().inputs().len(), 2, "asked at {asked:?}");
            assert_eq!(
                sent(&mut receiver),
                [
                    "ACTS OK InputPlaying 4 0\r\n",
                    "TALLY OK 120\r\n",
                    "ACTS OK InputPlaying 3 0\r\n",
                    "TALLY OK 12\r\n",
                ],
                "asked at {asked:?}"
            );
            let times: Vec<_> = state.applied.iter().map(|effect| effect.elapsed).collect();
            assert_eq!(times, [REMOVE_INPUT_DELAY, second], "asked at {asked:?}");
            assert!(state.uncharacterised_requests.is_empty());
        }

        // Once that long has passed a removal takes its own time.
        let mut state = State::new(served(&with_inputs(&["C", "D"])));
        assert_eq!(
            prepared(&mut state, "FUNCTION RemoveInput Input=4"),
            COMPLETED
        );
        state.step_to(REMOVE_INPUT_SPACING + moment);
        assert_eq!(state.removal_delay(), REMOVE_INPUT_DELAY);

        // An operator's removal is one as any other.
        let mut state = State::new(served(&with_inputs(&["C", "D"])));
        assert_eq!(state.removal_delay(), REMOVE_INPUT_DELAY);
        state.operate(OperatorAction::Remove { input: 4 }, None);
        assert_eq!(state.removal_delay(), REMOVE_INPUT_SPACING);
        state.step_to(REMOVE_INPUT_SPACING - REMOVE_INPUT_DELAY);
        assert_eq!(state.removal_delay(), REMOVE_INPUT_DELAY);
    }

    #[test]
    fn remove_input_refuses_an_input_on_a_bus_of_another_mix() {
        // No capture removes an input that a bus of another mix holds, or
        // one before it: input 1 is on the Preview of mix 2 and input 2 on
        // its Program.
        let fixture = with_a_second_mix();
        let record =
            ["RemoveInput of an input on a bus of another mix or one whose removal renumbers it"];
        changes_nothing(&fixture, "RemoveInput Input=1", &record);
        // `output2-renumbered` and `output2-removed` removed inputs after
        // them, in a project with that mix.
        let mut state = State::new(served(&fixture));
        let remove = "FUNCTION RemoveInput Input=21";
        assert_eq!(prepared(&mut state, remove), COMPLETED);
        state.step_to(REMOVE_INPUT_DELAY);
        assert_eq!(state.document().inputs().len(), 20);
        assert_eq!(state.document().mix_input(2, Bus::Preview), Some(1));
        assert_eq!(state.document().mix_input(2, Bus::Program), Some(2));
        assert!(state.uncharacterised_requests.is_empty());
    }
}
