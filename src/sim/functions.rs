//! FUNCTION commands: the reply vMix gives each one, and the effects it
//! queues on the switcher's clock.
//!
//! [`plan`] is the table of modelled functions: one arm per function or
//! family decides, from the request and the switcher, what happens and when.
//! Beside it, [`captured_parameters`] declares the parameters the captures
//! send with each, and a request with any other, a query part that is not
//! `Key=Value` or a repeated parameter is recorded before its arm runs.
//! Every request either performs captured behaviour, is ignored or rejected
//! as a capture shows vMix doing, or is recorded as uncharacterised. Capture
//! directories named here are under `tests/corpus/29.0.0.47/`.

use std::{collections::BTreeMap, str::FromStr, time::Duration};

use super::{
    clock::Step,
    command::Function,
    fade,
    records::{EffectOrigin, GtStingerPhase},
    switcher::{self, Action, AudioEvent, MasterLevel, State, Swap},
    timing::{
        ADD_INPUT_DELAY, AFTER_ACKNOWLEDGMENT, CUT_DELAY, GT_STINGER_ON_AIR, GT_STINGER_PLAYING,
        GT_STINGER_RUNNING, GT_STINGER_STOP, GT_STINGER_SWAP, OVERLAY_OUT_DELAY,
        SOLO_ALL_OFF_DELAY, STINGER_DURATION, UNCONFIGURED_STREAMING_DELAY,
        UNTIMED_TRANSITION_DURATION, UnconfiguredStreamingNotification,
    },
    xml::{self, OutputRow, Shown, attr},
};

/// The reply to a FUNCTION vMix accepted. vMix gives it to functions it does
/// not know too (`unknown-function` in `drive-20261123-corrected`).
pub(super) const COMPLETED: &str = "FUNCTION OK Completed\r\n";

/// The reply to a FUNCTION whose parameters vMix rejected: the
/// `volume-fade-invalid` scenario of `drive-20261123-corrected`, and the
/// decimal levels of the restoration commands in `drive-20261123`.
const INVALID_PARAMETERS: &str = "FUNCTION ER Invalid Parameters.\r\n";

/// The reply to a `SetOutput…` function sent without a query: the
/// `output2-value-missing` scenario of `output-sources-20261207`.
const OBJECT_REFERENCE: &str =
    "FUNCTION ER Object reference not set to an instance of an object.\r\n";

/// The transitions a FUNCTION names by effect, each captured with `Input`
/// in `drive-20261123-corrected` (with `Duration`) and
/// `contracts-switching-20261206` (without `Duration`).
const TRANSITION_EFFECTS: [&str; 5] = ["Fade", "Merge", "Zoom", "Wipe", "Slide"];

/// The audio buses a FUNCTION's `Value` names by letter.
const AUDIO_BUSES: std::ops::RangeInclusive<char> = 'A'..='G';

/// The stinger and transition button slots, `Stinger1` to `Stinger4` and
/// `Transition1` to `Transition4`.
const SLOTS: std::ops::RangeInclusive<u32> = 1..=4;

/// The overlay channels of the modelled `OverlayInput` functions,
/// `OverlayInput1` to `OverlayInput8`: the functions the client's catalogue
/// names. The captures exercise channel 1. The documents list sixteen
/// channels, but no function of channels 9 to 16 is modelled.
const OVERLAY_FUNCTION_CHANNELS: std::ops::RangeInclusive<u32> = 1..=8;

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

/// A FUNCTION's name and its decoded query parameters.
struct Request<'a> {
    name: &'a str,
    parameters: BTreeMap<&'a str, String>,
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
    fn parse(function: Function<'a>, keys: &[&str]) -> Result<Self, Outcome> {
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
        if parts.iter().any(|(key, _)| !keys.contains(key)) {
            return Err(other_parameters(name, keys));
        }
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
    fn get(&self, key: &str) -> Option<&str> {
        self.parameters.get(key).map(String::as_str)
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

/// How a request names an input.
enum InputParameter {
    /// It has no `Input` parameter.
    Missing,
    /// Its `Input` is written as no capture writes one: see
    /// [`uncaptured_input`].
    Uncaptured,
    /// Its `Input` names no input the document lists: it is a plain number
    /// no input has, or a text that is no input's key or title.
    Unknown,
    /// Its `Input` names this input, by number, key or title.
    Found(u32),
}

impl InputParameter {
    /// The input `request` names in the document `xml`. How the value is
    /// written is read first, so that a title such as `0` or `007` does not
    /// make an `Input` no capture sends name an input.
    fn of(xml: &str, request: &Request<'_>) -> Self {
        match request.get("Input") {
            None => Self::Missing,
            Some(value) if uncaptured_input(value) => Self::Uncaptured,
            Some(value) => xml::resolve(xml, value).map_or(Self::Unknown, Self::Found),
        }
    }

    /// The input, or the outcome of a request whose input the captures do
    /// not characterise.
    fn required(self, name: &str) -> Result<u32, Outcome> {
        match self {
            Self::Found(input) => Ok(input),
            Self::Missing => Err(Outcome::Uncharacterised(format!("{name} without Input"))),
            Self::Uncaptured => Err(Self::uncaptured(name)),
            Self::Unknown => Err(Outcome::Uncharacterised(format!(
                "{name} with an Input that names no input"
            ))),
        }
    }

    /// The outcome of a `name` request whose `Input` is
    /// [`Uncaptured`](Self::Uncaptured).
    fn uncaptured(name: &str) -> Outcome {
        Outcome::Uncharacterised(format!(
            "{name} with an Input that is empty, 0 or not a plain number"
        ))
    }
}

/// Whether `value` is an `Input` written as no capture writes one: empty or
/// blank, or a number that is not a [plain number](number) from 1 up. That
/// is `0`, and digits with a sign, a leading zero or whitespace around them,
/// such as `-1`, `+1`, `01` or ` 1`.
///
/// Every captured `Input` is a plain number from 1 up, a key or a title.
/// Those that name no input are a plain number no input has (`Input=99` in
/// `missing-preview-input`, `Input=22` in `output2-input-unlisted`) and a
/// title in the other case (`output2-input-title-other-case`). vMix's
/// developer documentation gives two of the values no capture sends a
/// meaning of their own: "0 can be used for Preview and -1 for Active".
fn uncaptured_input(value: &str) -> bool {
    let text = value.trim();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let numeric = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    let plain = digits == value && !value.starts_with('0');
    text.is_empty() || (numeric && !plain)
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
    let name = function.name;
    // A function no capture sent is recorded by name, whatever its query.
    let Some(keys) = captured_parameters(name) else {
        return Outcome::Uncharacterised(name.to_owned());
    };
    let request = match Request::parse(function, keys) {
        Ok(request) => request,
        Err(outcome) => return outcome,
    };
    let request = &request;
    if TRANSITION_EFFECTS.contains(&name) {
        return named_transition(state, request);
    }
    if let Some(slot) = slot(name, "Stinger") {
        return stinger(state, request, slot);
    }
    if let Some(slot) = slot(name, "Transition") {
        return transition_button(state, slot);
    }
    if let Some(suffix) = name.strip_prefix("OverlayInput") {
        return overlay(state, request, suffix);
    }
    if let Some((kind, number)) = output_function(name) {
        return output(&state.xml, request, kind, number);
    }
    let input = InputParameter::of(&state.xml, request);
    let value = request.get("Value");
    let result = match name {
        "PreviewInput" => preview_input(&state.xml, request, input),
        "CutDirect" => input.required(name).and_then(|input| {
            if Some(input) == xml::program(&state.xml) {
                // The second command of `pipeline-current-drop` in
                // `events-20261123` names the input still on Program.
                return Ok(Outcome::Ignore);
            }
            if !xml::has_element(&state.xml, "active") {
                return Err(Outcome::Uncharacterised(format!(
                    "{name} without an active element"
                )));
            }
            // Every captured document has an input on Program.
            if xml::program(&state.xml).is_none() {
                return Err(Outcome::Uncharacterised(format!("{name} without Program")));
            }
            let generation = state.next_cut_generation();
            Ok(Outcome::after(CUT_DELAY, Action::Cut { input, generation }))
        }),
        "Cut" => cut(state, request, input),
        "SetVolumeFade" => volume_fade(state, request, input),
        "SoloAllOff" => solo_all_off(state),
        "SetVolume"
        | "SetMasterVolume"
        | "SetHeadphonesVolume"
        | "AudioOn"
        | "AudioOff"
        | "Audio"
        | "SoloOn"
        | "SoloOff"
        | "Solo"
        | "SoloPFL"
        | "MasterAudioOn"
        | "MasterAudioOff"
        | "MasterAudio"
        | "AudioBusOn"
        | "AudioBus" => audio(state, request, input),
        // `gaps-20261206` and `contracts-ptz-20261206` show an acknowledgment
        // with no XML change or pushes. The latter independently confirms
        // camera movement and return. This simulator models the TCP side.
        "PTZMoveToVirtualInputPosition" => input.required(name).and_then(|input| {
            if is_virtual(&state.xml, input) {
                Ok(Outcome::Ignore)
            } else {
                Err(Outcome::Uncharacterised(format!(
                    "{name} of an input that is not virtual"
                )))
            }
        }),
        // `catalog-20261123`, `disposable-catalog-20261123`: both
        // projects listed inputs, as vMix always does.
        "AddInput" if value.is_some_and(|value| value.starts_with("Colour|")) => {
            if xml::inputs(&state.xml).is_empty() {
                Err(Outcome::Uncharacterised(
                    "AddInput to a document without inputs".to_owned(),
                ))
            } else if let Some(gap) = state.addition_gap() {
                Err(Outcome::Uncharacterised(format!("{name} {gap}")))
            } else {
                Ok(Outcome::after(ADD_INPUT_DELAY, Action::AddColour))
            }
        }
        "AddInput" => Err(Outcome::Uncharacterised(
            "AddInput of a type other than Colour".to_owned(),
        )),
        "SetInputName" => input.required(name).and_then(|input| {
            let title = required(name, "Value", value)?.to_owned();
            if let Some(uncovered) = uncovered_rename(&state.xml, input, &title) {
                return Err(Outcome::Uncharacterised(format!("{name} {uncovered}")));
            }
            let titled = ["title", "shortTitle"]
                .iter()
                .all(|key| xml::input_attr(&state.xml, input, key).is_some());
            if !titled {
                return Err(Outcome::Uncharacterised(format!(
                    "{name} of an input without a title or short title"
                )));
            }
            Ok(Outcome::after(
                AFTER_ACKNOWLEDGMENT,
                Action::Rename { input, title },
            ))
        }),
        "RemoveInput" => input.required(name).and_then(|input| {
            // Only a removal the captures cover is modelled.
            if let Some(gap) = state.removal_gap(input) {
                return Err(Outcome::Uncharacterised(format!("{name} of {gap}")));
            }
            Ok(Outcome::after(
                AFTER_ACKNOWLEDGMENT,
                Action::Remove { input },
            ))
        }),
        // The media captures set the fixture's `Headline.Text`.
        "SetText" => input.required(name).and_then(|input| {
            let field = required(name, "SelectedName", request.get("SelectedName"))?;
            let value = required(name, "Value", value)?;
            if !xml::has_text(&state.xml, input, field) {
                return Err(Outcome::Uncharacterised(
                    "SetText of a field the input lacks".to_owned(),
                ));
            }
            let action = Action::Text {
                input,
                name: field.to_owned(),
                value: value.to_owned(),
            };
            Ok(Outcome::after(Duration::ZERO, action))
        }),
        // The media captures configure the fixture's GT input.
        "SetStingerGTInput1" => input.required(name).and_then(|input| {
            let is_gt = xml::input(&state.xml, input)
                .is_some_and(|header| attr(&header, "type").as_deref() == Some("GT"));
            if !is_gt {
                return Err(Outcome::Uncharacterised(
                    "SetStingerGTInput1 with an input that is not GT".to_owned(),
                ));
            }
            let action = Action::StingerGtInput { slot: 1, input };
            Ok(Outcome::after(Duration::ZERO, action))
        }),
        // The project captures; which projects reopen is decided when the
        // effect applies, after any queued save.
        "SavePreset" | "OpenPreset" => required(name, "Value", value).map(|path| {
            let path = path.to_owned();
            let action = if name == "SavePreset" {
                Action::SavePreset { path }
            } else {
                Action::OpenPreset { path }
            };
            Outcome::after(AFTER_ACKNOWLEDGMENT, action)
        }),
        "FadeToBlack" => match xml::flag(&state.xml, "fadeToBlack") {
            // `fade-black-off` in the output captures.
            Some(true) => Ok(Outcome::after(Duration::ZERO, Action::ToggleBlack)),
            // `fade-black-on` in the output captures.
            Some(false) => {
                let delay = state.variants.fade_to_black_on.delay();
                Ok(Outcome::after(delay, Action::ToggleBlack))
            }
            None => Err(Outcome::Uncharacterised(
                "FadeToBlack without a fadeToBlack element".to_owned(),
            )),
        },
        // `streaming-start-unconfigured` in the output captures, with no
        // streaming destination configured.
        "StartStreaming" => match xml::flag(&state.xml, "streaming") {
            Some(false) => Ok(match state.variants.unconfigured_streaming {
                UnconfiguredStreamingNotification::StoppedAfterDelay => {
                    Outcome::after(UNCONFIGURED_STREAMING_DELAY, Action::StreamingStopped)
                }
                UnconfiguredStreamingNotification::Silent => Outcome::Ignore,
            }),
            _ => Err(Outcome::Uncharacterised(
                "StartStreaming unless streaming is off".to_owned(),
            )),
        },
        "StopStreaming" => match xml::flag(&state.xml, "streaming") {
            // `streaming-stop-idle` in the output captures.
            Some(false) => Ok(Outcome::Ignore),
            _ => Err(Outcome::Uncharacterised(
                "StopStreaming unless streaming is off".to_owned(),
            )),
        },
        _ => Err(Outcome::Uncharacterised(name.to_owned())),
    };
    result.unwrap_or_else(|outcome| outcome)
}

/// The parameters the captures send with function `name`, the only keys a
/// request for it may use; `None` for a function [`plan`] does not model.
/// `tests/sim_conformance.rs` checks every captured FUNCTION against these
/// lists.
fn captured_parameters(name: &str) -> Option<&'static [&'static str]> {
    const NONE: &[&str] = &[];
    const INPUT: &[&str] = &["Input"];
    const VALUE: &[&str] = &["Value"];
    const INPUT_AND_VALUE: &[&str] = &["Input", "Value"];
    // The named transitions, and `Transition2 Input=3&Duration=2000` in
    // `slot-ignores-parameters` of `drive-20261123-corrected`, whose button
    // ignores both.
    const INPUT_AND_DURATION: &[&str] = &["Input", "Duration"];
    if TRANSITION_EFFECTS.contains(&name) || slot(name, "Transition").is_some() {
        return Some(INPUT_AND_DURATION);
    }
    if slot(name, "Stinger").is_some() {
        return Some(INPUT);
    }
    if let Some(suffix) = name.strip_prefix("OverlayInput") {
        if suffix == "AllOff" {
            return Some(NONE);
        }
        // `OverlayInput1 Input=5` and `OverlayInput1In Input=5` in
        // `events-20261123`; `OverlayInput1Out` and `OverlayInput1Off` alone.
        return overlay_function(suffix).map(|(_, operation)| match operation {
            "" | "In" => INPUT,
            _ => NONE,
        });
    }
    if output_function(name).is_some() {
        // `Value` in every scenario of `output-sources-20261207`, `Input` in
        // those named `…-input` and `Mix` in `output2-mix-0` to
        // `output2-mix-2`.
        return Some(&["Value", "Input", "Mix"]);
    }
    let keys: &'static [&'static str] = match name {
        // `Mix` in `main-mix` and `missing-mix` of `edges-20261123`.
        "PreviewInput" => &["Input", "Mix"],
        "CutDirect"
        | "Cut"
        | "AudioOn"
        | "AudioOff"
        | "Audio"
        | "SoloOn"
        | "SoloOff"
        | "Solo"
        | "SoloPFL"
        | "PTZMoveToVirtualInputPosition"
        | "RemoveInput"
        | "SetStingerGTInput1" => INPUT,
        "SetVolume" | "AudioBusOn" | "AudioBus" | "SetInputName" => INPUT_AND_VALUE,
        // `Duration` in `volume-fade-invalid`, which vMix rejected.
        "SetVolumeFade" => &["Input", "Value", "Duration"],
        "SetText" => &["Input", "SelectedName", "Value"],
        "SetMasterVolume" | "SetHeadphonesVolume" | "AddInput" | "SavePreset" | "OpenPreset" => {
            VALUE
        }
        "SoloAllOff" | "MasterAudioOn" | "MasterAudioOff" | "MasterAudio" | "FadeToBlack"
        | "StartStreaming" | "StopStreaming" => NONE,
        _ => return None,
    };
    Some(keys)
}

/// The outcome of a `name` request with a parameter other than `keys`, the
/// parameters the captures send with the function.
fn other_parameters(name: &str, keys: &[&str]) -> Outcome {
    Outcome::Uncharacterised(match keys {
        [] => format!("{name} with parameters"),
        [key] => format!("{name} with parameters other than {key}"),
        [keys @ .., last] => format!(
            "{name} with parameters other than {} and {last}",
            keys.join(", ")
        ),
    })
}

/// What no capture covers about renaming input `input` to `title`, as the
/// end of a record, or `None` when the rename is covered.
///
/// `catalog-20261123` renames a Colour input to `Capture Colour`. No capture
/// renames to an empty title or one with a control character, renames a
/// Virtual input, or renames the NDI input a Virtual input's short title
/// names, which the tally rule ties to it by that title. Those renames are
/// not performed.
fn uncovered_rename(xml: &str, input: u32, title: &str) -> Option<&'static str> {
    if title.is_empty() {
        return Some("with an empty Value");
    }
    if title.chars().any(char::is_control) {
        return Some("with a control character in the Value");
    }
    let list = xml::inputs(xml);
    let number = |header: &String| attr(header, "number").and_then(|value| value.parse().ok());
    let kind = |header: &String, wanted: &str| attr(header, "type").as_deref() == Some(wanted);
    let renamed = list.iter().find(|header| number(header) == Some(input))?;
    if kind(renamed, "Virtual") {
        return Some("of a Virtual input");
    }
    let names_source = list
        .iter()
        .filter(|header| kind(header, "Virtual"))
        .filter_map(|header| attr(header, "shortTitle"))
        .filter_map(|short| {
            list.iter()
                .find(|other| kind(other, "NDI") && attr(other, "title").as_deref() == Some(&short))
        })
        .any(|source| number(source) == Some(input));
    names_source.then_some("of an input a Virtual input names")
}

/// Whether input `input` of the document `xml` is a Virtual input.
fn is_virtual(xml: &str, input: u32) -> bool {
    xml::input_attr(xml, input, "type").as_deref() == Some("Virtual")
}

/// Parameter `key` of a `name` request, or the outcome of a request
/// without it.
fn required<'a>(name: &str, key: &str, value: Option<&'a str>) -> Result<&'a str, Outcome> {
    value.ok_or_else(|| Outcome::Uncharacterised(format!("{name} without {key}")))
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

/// The slot `name` names after `prefix` in a [plain number](number), as
/// `Stinger2` names 2.
fn slot(name: &str, prefix: &str) -> Option<u32> {
    name.strip_prefix(prefix)
        .and_then(number)
        .filter(|slot| SLOTS.contains(slot))
}

/// `PreviewInput`, on the main mix only, of the document `xml`.
fn preview_input(
    xml: &str,
    request: &Request<'_>,
    input: InputParameter,
) -> Result<Outcome, Outcome> {
    // No capture sends such an `Input`, with a mix or without one.
    if matches!(input, InputParameter::Uncaptured) {
        return Err(InputParameter::uncaptured(request.name));
    }
    match request.get("Mix") {
        // `main-mix` in `edges-20261123`.
        None | Some("0") => {}
        // `missing-mix` in `edges-20261123`: a mix the project lacks.
        Some("99") => return Ok(Outcome::Ignore),
        Some(_) => {
            return Err(Outcome::Uncharacterised(
                "PreviewInput with a Mix other than 0 or 99".to_owned(),
            ));
        }
    }
    match input {
        // `missing-preview-input` in `drive-20261123-corrected`: `Input=99`.
        InputParameter::Unknown => Ok(Outcome::Ignore),
        input => {
            let input = input.required(request.name)?;
            if !xml::has_element(xml, "preview") {
                return Err(Outcome::Uncharacterised(
                    "PreviewInput without a preview element".to_owned(),
                ));
            }
            match xml::preview(xml) {
                // Every captured document has an input on Preview.
                None => Err(Outcome::Uncharacterised(
                    "PreviewInput without Preview".to_owned(),
                )),
                // The ten `PreviewInput Input=4` restore steps of
                // `events-20261123` that found input 4 already on Preview:
                // the reply and a TALLY push, no `InputPreview` event and
                // no change to the document.
                Some(preview) if preview == input => {
                    Ok(Outcome::after(Duration::ZERO, Action::Tally))
                }
                Some(_) => Ok(Outcome::after(Duration::ZERO, Action::Preview { input })),
            }
        }
    }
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
    if !xml::has_buses(&state.xml) {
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

/// The audio functions but `SetVolumeFade` and `SoloAllOff`. Each changes
/// the switcher before its reply and sends its ACTS event first, as every
/// audio scenario of `gaps-20261206` shows: `volume`, `audio-off`,
/// `audio-toggle`, `solo-on`, `solo-toggle`, `solo-pfl`, `input-bus-on`,
/// `input-bus-toggle`, `master-volume`, `headphones-volume`,
/// `master-audio-off`, `master-audio-toggle`, and the restoration commands
/// after them.
fn audio(
    state: &mut State,
    request: &Request<'_>,
    input: InputParameter,
) -> Result<Outcome, Outcome> {
    let name = request.name;
    let event = AudioEvent::Sent;
    let value = request.get("Value");
    let action = match name {
        "SetVolume" => {
            let input = input.required(name)?;
            let level = Level::parse(value).required(name)?;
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
        "SetMasterVolume" => {
            let level = Level::parse(value).required(name)?;
            master_attr(state, "volume", name)?;
            Action::MasterLevel {
                which: MasterLevel::Volume,
                level,
            }
        }
        "SetHeadphonesVolume" => {
            let level = Level::parse(value).required(name)?;
            master_attr(state, "headphonesVolume", name)?;
            let which = MasterLevel::Headphones;
            // `headphones-volume` sent its event again after the reply,
            // before it answered the next command.
            let later = if switcher::changes_master_level(&state.xml, which, level) {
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
        "AudioOn" | "AudioOff" | "Audio" => {
            let input = input.required(name)?;
            let muted = match name {
                "AudioOn" | "AudioOff" => {
                    input_attr(state, input, "muted", name)?;
                    name == "AudioOff"
                }
                _ => !input_flag(state, input, "muted", name)?,
            };
            Action::Mute {
                input,
                muted,
                event,
            }
        }
        "SoloOn" | "SoloOff" | "Solo" => {
            let input = input.required(name)?;
            let on = match name {
                "SoloOn" | "SoloOff" => {
                    input_attr(state, input, "solo", name)?;
                    name == "SoloOn"
                }
                _ => !input_flag(state, input, "solo", name)?,
            };
            Action::Solo { input, on, event }
        }
        "SoloPFL" => {
            let input = input.required(name)?;
            input_flag(state, input, "soloPFL", name)?;
            Action::SoloPfl { input }
        }
        "MasterAudioOn" | "MasterAudioOff" | "MasterAudio" => {
            let muted = match name {
                "MasterAudioOn" | "MasterAudioOff" => {
                    master_attr(state, "muted", name)?;
                    name == "MasterAudioOff"
                }
                _ => !xml::master_flag(&state.xml, "muted").ok_or_else(|| {
                    Outcome::Uncharacterised(format!("{name} without a master bus"))
                })?,
            };
            Action::MasterMute { muted }
        }
        // `AudioBusOn` and `AudioBus`: on a bus the document does not list,
        // vMix reports the input on it and changes nothing (`input-bus-on`
        // and `input-bus-toggle`; afterwards vMix reported input 1 off bus
        // A).
        _ => {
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
            if xml::has_bus(&state.xml, letter) {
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
    xml::input_flag(&state.xml, input, key)
        .ok_or_else(|| Outcome::Uncharacterised(format!("{name} of an input without audio")))
}

/// Check that `input` has attribute `key`, which a `name` request sets: the
/// outcome of the request otherwise, which no capture characterises.
fn input_attr(state: &State, input: u32, key: &str, name: &str) -> Result<(), Outcome> {
    match xml::input_attr(&state.xml, input, key) {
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
    match xml::master_attr(&state.xml, key) {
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
fn solo_all_off(state: &State) -> Result<Outcome, Outcome> {
    let soloed: Vec<u32> = xml::inputs(&state.xml)
        .iter()
        .filter(|header| attr(header, "solo").as_deref() == Some("True"))
        .filter_map(|header| attr(header, "number")?.parse().ok())
        .collect();
    let [input] = soloed[..] else {
        return Err(Outcome::Uncharacterised(
            "SoloAllOff unless exactly one input is soloed".to_owned(),
        ));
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

/// A transition named by its effect, such as `Fade Input=3&Duration=500`.
/// Without `Duration` the transition lasts [`UNTIMED_TRANSITION_DURATION`].
/// Without `Input`, `Fade` takes the input
/// on Preview (`fade-without-input` and `fade-without-input-or-duration` in
/// `gaps-20261206`).
fn named_transition(state: &mut State, request: &Request<'_>) -> Outcome {
    let name = request.name;
    let input = match InputParameter::of(&state.xml, request) {
        InputParameter::Missing if name == "Fade" => xml::preview(&state.xml)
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
    let (duration, started_tally) = match request.get("Duration").map(number::<u64>) {
        Some(Some(milliseconds)) => (Duration::from_millis(milliseconds), false),
        Some(None) => {
            return Outcome::Uncharacterised(format!(
                "{name} with a Duration other than a plain number"
            ));
        }
        None => (
            UNTIMED_TRANSITION_DURATION,
            state.variants.started_transition_tallies.includes(name),
        ),
    };
    Outcome::later(state.transition_with_started_tally(input, swap, duration, started_tally))
}

/// `TransitionN`: the transition button `slot` takes the input on Preview
/// over the button's duration, whatever the request names
/// (`slot-ignores-parameters` in `drive-20261123-corrected`, captured for
/// button 2).
fn transition_button(state: &mut State, slot: u32) -> Outcome {
    let Some(input) = xml::preview(&state.xml) else {
        return Outcome::Uncharacterised(format!("Transition{slot} without Preview"));
    };
    let swap = match transition_swap(state, &format!("Transition{slot}"), input) {
        Ok(swap) => swap,
        Err(outcome) => return outcome,
    };
    match xml::transition_duration(&state.xml, &slot.to_string()) {
        Some(milliseconds) => {
            Outcome::later(state.transition(input, swap, Duration::from_millis(milliseconds)))
        }
        None => Outcome::Uncharacterised(format!("Transition{slot} without a button duration")),
    }
}

/// `StingerN`. Without a configured GT source a stinger transitions to its
/// input over [`STINGER_DURATION`] (`stinger-unconfigured` in
/// `drive-20261123-corrected`, captured for slot 1).
fn stinger(state: &mut State, request: &Request<'_>, slot: u32) -> Outcome {
    let input = match InputParameter::of(&state.xml, request).required(request.name) {
        Ok(input) => input,
        Err(outcome) => return outcome,
    };
    let swap = match transition_swap(state, request.name, input) {
        Ok(swap) => swap,
        Err(outcome) => return outcome,
    };
    match state.stinger_gt_inputs.get(&slot).copied() {
        Some(source) => gt_stinger(state, source, input, swap),
        None => Outcome::later(state.transition(input, swap, STINGER_DURATION)),
    }
}

/// The channel and the operation after it that `OverlayInput<suffix>`
/// names, when [`plan`] models the function: `OverlayInput1In` names
/// channel 1 and `In`. The channel is a [plain number](number) in
/// [`OVERLAY_FUNCTION_CHANNELS`], and the operation is empty, for a toggle,
/// or `In`, `Out` or `Off`.
fn overlay_function(suffix: &str) -> Option<(u32, &str)> {
    let digits = suffix
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(suffix.len());
    let (channel, operation) = suffix.split_at(digits);
    let channel = number(channel).filter(|channel| OVERLAY_FUNCTION_CHANNELS.contains(channel))?;
    ["", "In", "Out", "Off"]
        .contains(&operation)
        .then_some((channel, operation))
}

/// `OverlayInputN`, `OverlayInputNIn`, `OverlayInputNOut`,
/// `OverlayInputNOff` and `OverlayInputAllOff`, named by `suffix`, the name
/// after `OverlayInput`. The captures exercise channel 1; channels 2 to 8
/// behave alike when the document lists them.
fn overlay(state: &mut State, request: &Request<'_>, suffix: &str) -> Outcome {
    let name = request.name;
    if suffix == "AllOff" {
        // `all-overlays-off` in `events-20261123`.
        return Outcome::after(AFTER_ACKNOWLEDGMENT, Action::ClearOverlays);
    }
    let Some((channel, operation)) =
        overlay_function(suffix).filter(|(channel, _)| xml::has_overlay(&state.xml, *channel))
    else {
        return Outcome::Uncharacterised(format!("{name}, naming no overlay channel"));
    };
    // A request acts on the channel as the queued changes will leave it.
    let current = state
        .pending
        .iter()
        .rev()
        .find_map(|effect| match effect.action {
            Action::Overlay {
                channel: queued,
                input,
                ..
            } if queued == channel => Some(input),
            _ => None,
        })
        .unwrap_or_else(|| xml::overlay(&state.xml, channel));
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
            AFTER_ACKNOWLEDGMENT,
            Action::Overlay {
                channel,
                input: Some(input),
                tally_pushes,
            },
        )
    };
    let input = InputParameter::of(&state.xml, request);
    match (operation, current) {
        // `overlay-out` in `events-20261123`.
        ("Out", Some(_)) => clear(OVERLAY_OUT_DELAY),
        // `overlay-off` in the output captures.
        ("Off", Some(_)) => clear(Duration::ZERO),
        ("Out" | "Off", None) => {
            Outcome::Uncharacterised(format!("OverlayInput{operation} on an empty channel"))
        }
        // `overlay-in` in `events-20261123`.
        ("In", None) => match input.required(name) {
            Ok(input) => show(input, OVERLAY_IN_TALLY_PUSHES),
            Err(outcome) => outcome,
        },
        ("In", Some(_)) => Outcome::Uncharacterised("OverlayInputIn on a busy channel".to_owned()),
        // `overlay-toggle` in `events-20261123`: on, then off again.
        (_, None) => match input.required(name) {
            Ok(input) => show(input, OVERLAY_TOGGLE_IN_TALLY_PUSHES),
            Err(outcome) => outcome,
        },
        // The toggle reads its `Input` as the other arms do, and only the
        // input the channel shows takes it off.
        (_, Some(showing)) => match input.required(name) {
            Ok(input) if input == showing => clear(OVERLAY_OUT_DELAY),
            Ok(_) => Outcome::Uncharacterised(
                "OverlayInput toggle of a channel showing another input".to_owned(),
            ),
            Err(outcome) => outcome,
        },
    }
}

/// The output a `SetOutput…` function sets, as the `type` and `number` of
/// its row in the document's `<outputs>`; `None` for any other function.
/// Each of the six changed that row, and no other, in its `…-preview` and
/// `…-input` scenarios of `output-sources-20261207`: `SetOutputExternal2`
/// the row `SetOutput2` changes.
fn output_function(name: &str) -> Option<(&'static str, u32)> {
    let row = match name {
        "SetOutput2" | "SetOutputExternal2" => ("output", 2),
        "SetOutput3" => ("output", 3),
        "SetOutput4" => ("output", 4),
        "SetOutputFullscreen" => ("fullscreen", 1),
        "SetOutputFullscreen2" => ("fullscreen", 2),
        _ => return None,
    };
    Some(row)
}

/// `SetOutput2`, `SetOutput3`, `SetOutput4`, `SetOutputExternal2`,
/// `SetOutputFullscreen` and `SetOutputFullscreen2`: output `number` of type
/// `kind` shows the source `Value` names, in the document `xml`.
///
/// Every rule is a scenario of `output-sources-20261207`. That session sent
/// Preview and an input to each of the six and every other source to
/// `SetOutput2`; the six behave alike here. Its `XML` queries, the first
/// written as the reply was read and answered 1 ms to 5 ms later, show the
/// row as the request left it and nothing else changed, and the session,
/// subscribed to TALLY and ACTS, received no push. So the row changes at
/// the reply and pushes nothing. vMix took 47 ms to 58 ms to send that reply
/// to every request that reached an output; the simulator replies at once,
/// as it does to every function but `AddInput`.
fn output(xml: &str, request: &Request<'_>, kind: &'static str, number: u32) -> Outcome {
    let name = request.name;
    // `output2-value-missing`: the function without a query.
    if request.parameters.is_empty() {
        return Outcome::Reject(OBJECT_REFERENCE);
    }
    let shown = match output_source(xml, request) {
        Ok(Some(shown)) => shown,
        // `output2-input-unlisted`, `Input=22` of 21 inputs, and
        // `output2-input-title-other-case`: an `Input` that names no input
        // leaves the output as it is.
        Ok(None) => return Outcome::Ignore,
        Err(outcome) => return outcome,
    };
    match xml::output(xml, kind, number) {
        // Every captured document lists the six outputs.
        OutputRow::Missing => {
            Outcome::Uncharacterised(format!("{name} without its output element"))
        }
        // The session changes rows of `type`, `number` and `source` only.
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

/// What the `Value` of a `SetOutput…` request asks its output to show in
/// the document `xml`: `None` when it names an input the document does not
/// list, and the outcome of a request the session does not characterise.
///
/// `Value` names a source in either ASCII case (`Value=multiview` in
/// `output2-value-other-case`), and any other `Value`, the empty one
/// included, is Preview (`output2-value-unknown`,
/// `output2-value-unknown-after-multiview`, `output2-value-empty`). `Input`
/// reads the `Input` parameter (`output2-input`, and by key and by title in
/// the scenarios named after them) and `Mix` the `Mix` parameter, 0, 1 or 2
/// (`output2-mix-0` to `output2-mix-2`). No capture sends a query without
/// `Value`, `Input` without an `Input` parameter or with one
/// [written as none is](uncaptured_input), `Mix` without a `Mix` parameter
/// or with another number, or a parameter the `Value` does not read. Nor
/// does any name a Virtual input: the session routes input 1, an NDI
/// camera, and no other.
fn output_source(xml: &str, request: &Request<'_>) -> Result<Option<Shown>, Outcome> {
    let name = request.name;
    let value = required(name, "Value", request.get("Value"))?;
    let names = |source: &str| value.eq_ignore_ascii_case(source);
    let reads = |keys: &[&str]| {
        if ["Input", "Mix"]
            .iter()
            .all(|key| keys.contains(key) || request.get(key).is_none())
        {
            Ok(())
        } else {
            Err(Outcome::Uncharacterised(format!(
                "{name} with an Input or Mix its Value does not read"
            )))
        }
    };
    if names("Input") {
        reads(&["Input"])?;
        return match InputParameter::of(xml, request) {
            // The session routes one input, an NDI camera: the capture tool
            // never names a Virtual input, since selecting one can move a
            // camera.
            InputParameter::Found(input) if is_virtual(xml, input) => Err(
                Outcome::Uncharacterised(format!("{name} of a Virtual input")),
            ),
            InputParameter::Found(input) => Ok(Some(Shown::Input(input))),
            InputParameter::Unknown => Ok(None),
            InputParameter::Missing => Err(Outcome::Uncharacterised(format!(
                "{name} of an input without Input"
            ))),
            InputParameter::Uncaptured => Err(InputParameter::uncaptured(name)),
        };
    }
    if names("Mix") {
        reads(&["Mix"])?;
        let Some(mix) = request.get("Mix") else {
            return Err(Outcome::Uncharacterised(format!(
                "{name} of a mix without Mix"
            )));
        };
        return match number(mix) {
            Some(mix @ 0..=2) => Ok(Some(Shown::Mix(mix))),
            _ => Err(Outcome::Uncharacterised(format!(
                "{name} with a Mix other than 0, 1 or 2"
            ))),
        };
    }
    reads(&[])?;
    let shown = Shown::PLAIN
        .into_iter()
        .find(|shown| names(shown.source()))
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
    let value = request.get("Value");
    // `volume-fade-invalid` in `drive-20261123-corrected`:
    // `Value=50&Duration=200`.
    if request.parameters.contains_key("Duration")
        || !value.is_some_and(|value| value.contains(','))
    {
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
    let Some(start) = xml::input(&state.xml, input)
        .and_then(|header| attr(&header, "volume"))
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

/// Run the configured GT `Stinger1` of `source` into `input`, from the
/// buses as `swap` has them: its phases, the bus swap and the source's
/// stop. Only the synthetic title fixture is characterised, one stinger at
/// a time.
fn gt_stinger(state: &mut State, source: u32, input: u32, swap: Swap) -> Outcome {
    let captured = xml::input(&state.xml, source).is_some_and(|header| {
        attr(&header, "type").as_deref() == Some("GT")
            && attr(&header, "title").as_deref() == Some(GT_FIXTURE_TITLE)
    });
    if !captured {
        return Outcome::Uncharacterised("Stinger1 of an uncaptured GT animation".to_owned());
    }
    if state.gt_stinger.is_some() {
        return Outcome::Uncharacterised("Stinger1 during a running GT stinger".to_owned());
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
        command::Command, observation::Push,
    };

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
        const SET_TEXT: [&str; 3] = ["Input", "SelectedName", "Value"];
        let parse = |name, query, keys: &[&str]| Request::parse(Function { name, query }, keys);
        let Ok(request) = parse("SetText", "Input=1&Value=a+b%2B", &SET_TEXT) else {
            panic!("a captured shape parses");
        };
        assert_eq!(request.name, "SetText");
        assert_eq!(request.get("Input"), Some("1"));
        assert_eq!(request.get("Value"), Some("a b+"));
        let Ok(bare) = parse("Cut", "", &["Input"]) else {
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
        let described: [(&str, &[&str], &str); 3] = [
            ("FadeToBlack", &[], "FadeToBlack with parameters"),
            ("Cut", &["Input"], "Cut with parameters other than Input"),
            (
                "Fade",
                &["Input", "Duration"],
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
    fn an_input_is_captured_as_a_plain_number_from_1_a_key_or_a_title() {
        for value in [
            "",
            " ",
            "\t",
            "0",
            "00",
            "-0",
            "+0",
            "-1",
            "+1",
            "01",
            "007",
            " 1",
            "1 ",
            " 1 ",
            " -1",
            "-22",
            "+99999999999",
        ] {
            assert!(uncaptured_input(value), "{value:?}");
        }
        for value in [
            "1",
            "22",
            "99",
            "99999999999",
            "4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
            "NDI Camera1 (Chan 1)",
            "ndi cAMERA1 (cHAN 1)",
            " A ",
            "-",
            "+",
            "- 1",
            "1.0",
            "1e3",
            "1x",
            "\u{662}",
        ] {
            assert!(!uncaptured_input(value), "{value:?}");
        }
    }

    #[test]
    fn an_input_written_as_no_capture_writes_one_names_no_input_by_title() {
        // Titles only a built or hand-written document holds: each reads as
        // a number, and no input has the number 9.
        let xml = Document::new()
            .input("Colour", "A")
            .input("Colour", "B")
            .input("Colour", "007")
            .input("Colour", "0")
            .input("Colour", "9")
            .to_xml();
        let mut state = State::new(xml.clone());
        for command in [
            "FUNCTION PreviewInput Input=007",
            "FUNCTION PreviewInput Input=0",
            "FUNCTION SetOutput2 Value=Input&Input=007",
            "FUNCTION SetOutput2 Value=Input&Input=0",
        ] {
            assert_eq!(acknowledged(&mut state, command), COMPLETED, "{command}");
            assert_eq!(state.xml, xml, "{command}");
        }
        assert!(state.applied.is_empty());
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            [
                "PreviewInput with an Input that is empty, 0 or not a plain number",
                "SetOutput2 with an Input that is empty, 0 or not a plain number",
            ]
        );

        // A title that is a plain number names its input, as any title
        // does, and the inputs titled otherwise answer to their numbers.
        for (command, input) in [
            ("FUNCTION PreviewInput Input=9", 5),
            ("FUNCTION PreviewInput Input=3", 3),
            ("FUNCTION PreviewInput Input=4", 4),
        ] {
            assert_eq!(acknowledged(&mut state, command), COMPLETED, "{command}");
            assert_eq!(xml::preview(&state.xml), Some(input), "{command}");
        }
        for (command, input) in [
            ("FUNCTION SetOutput2 Value=Input&Input=9", 5),
            ("FUNCTION SetOutput2 Value=Input&Input=3", 3),
        ] {
            assert_eq!(acknowledged(&mut state, command), COMPLETED, "{command}");
            let row = output_row(
                "output",
                2,
                &format!("source=\"Input\" inputNumber=\"{input}\""),
            );
            assert!(state.xml.contains(&row), "{command}");
        }
        assert_eq!(state.uncharacterised_requests.len(), 2);
    }

    #[test]
    fn a_function_line_without_a_name_after_a_single_space_changes_nothing() {
        let mut state = State::new(XML.to_owned());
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
        assert_eq!(state.xml, XML);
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
        let mut state = State::new(XML.to_owned());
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
        let mut state = State::new(XML.to_owned());
        let fade = "FUNCTION Fade Input=2&Duration=2000";
        assert_eq!(prepared(&mut state, fade), COMPLETED);
        state.step_to(Duration::from_millis(1999));
        assert_eq!(xml::program(&state.xml), Some(1));
        state.step_to(Duration::from_millis(2000));
        assert_eq!(xml::program(&state.xml), Some(2));
        assert!(state.xml.contains("<unknown preserved=\"yes\" />"));
    }

    #[test]
    fn rejections_and_uncharacterised_requests_change_nothing() {
        let mut state = State::new(XML.to_owned());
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
            ("FUNCTION PreviewInput Input=1&Mix=2", COMPLETED),
            ("FUNCTION PreviewInput", COMPLETED),
            ("FUNCTION CutDirect Input=Nobody", COMPLETED),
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
            "FUNCTION CutDirect Input=1",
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
        assert_eq!(state.xml, XML);
        assert!(state.applied.is_empty());
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            [
                "AddInput of a type other than Colour",
                "AudioBusOff",
                "AudioBusOn with a Value other than a bus letter from A to G",
                "Cut of the input on Program",
                "Cut with parameters other than Input",
                "CutDirect with an Input that names no input",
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
                "PreviewInput with a Mix other than 0 or 99",
                "PreviewInput without Input",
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
    /// `Key=Value`, with a number spelt as no capture spells one, or with an
    /// `Input` written as no capture writes one. A lenient reading performed
    /// most of them, as if the parameter were absent or the number plain.
    const UNCAPTURED_SHAPES: [(&str, &str); 47] = [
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
            "FUNCTION PreviewInput Input=3&Mix=1",
            "PreviewInput with a Mix other than 0 or 99",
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
        // An `Input` written as no capture writes one: empty, blank, 0, or a
        // number behind a sign, a leading zero or a space. vMix documents 0
        // as Preview and -1 as the active input.
        (
            "FUNCTION PreviewInput Input=",
            "PreviewInput with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION PreviewInput Input=%20",
            "PreviewInput with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION PreviewInput Input=0",
            "PreviewInput with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION PreviewInput Input=-1",
            "PreviewInput with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION PreviewInput Input=%2B1",
            "PreviewInput with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION PreviewInput Input=01",
            "PreviewInput with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION PreviewInput Input=%201",
            "PreviewInput with an Input that is empty, 0 or not a plain number",
        ),
        // With the mix of `main-mix` and the missing one of `missing-mix`.
        (
            "FUNCTION PreviewInput Input=-1&Mix=0",
            "PreviewInput with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION PreviewInput Input=0&Mix=99",
            "PreviewInput with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION CutDirect Input=3+",
            "CutDirect with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION Fade Input=03&Duration=100",
            "Fade with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION OverlayInput1In Input=-5",
            "OverlayInput1In with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION SetVolume Input=01&Value=50",
            "SetVolume with an Input that is empty, 0 or not a plain number",
        ),
        (
            "FUNCTION RemoveInput Input=00",
            "RemoveInput with an Input that is empty, 0 or not a plain number",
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
            let mut state = State::new(BASELINE_XML.to_owned());
            let mut receiver = state.signals.pushes.subscribe();
            assert_eq!(prepared(&mut state, command), COMPLETED, "{command}");
            state.step_to(Duration::from_secs(10));
            assert_eq!(state.xml, BASELINE_XML, "{command}");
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
        let inputs = audio
            .find("<inputs>")
            .zip(audio.find("</inputs>"))
            .map(|(start, end)| audio[start..end + "</inputs>".len()].to_owned())
            .expect("the inputs element");
        let preset_and_inputs = format!("<preset>test</preset>{inputs}");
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
                inputs.as_str(),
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
            (
                " number=\"2\"",
                "",
                "RemoveInput Input=1",
                unrecorded("an input removal"),
            ),
            (
                preset_and_inputs.as_str(),
                "",
                "SavePreset Value=saved",
                unrecorded("a saved preset"),
            ),
        ];
        for (missing, replacement, command, record) in cases {
            let xml = audio.replacen(missing, replacement, 1);
            assert!(missing.is_empty() || xml != audio, "{command}");
            let mut state = State::new(xml.clone());
            let command = format!("FUNCTION {command}");
            assert_eq!(prepared(&mut state, &command), COMPLETED, "{command}");
            state.step_to(Duration::from_secs(10));
            assert_eq!(state.xml, xml, "{command}");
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
            let mut state = State::new(BASELINE_XML.to_owned());
            assert_eq!(prepared(&mut state, command), COMPLETED, "{command}");
            state.step_to(Duration::from_millis(duration - 1));
            assert_eq!(xml::program(&state.xml), Some(1), "{command}");
            state.step_to(Duration::from_millis(duration));
            assert_eq!(xml::program(&state.xml), Some(input), "{command}");
            assert!(state.uncharacterised_requests.is_empty(), "{command}");
        }

        // `main-mix` in `edges-20261123`.
        let mut state = State::new(BASELINE_XML.to_owned());
        let command = "FUNCTION PreviewInput Input=3&Mix=0";
        assert_eq!(prepared(&mut state, command), COMPLETED);
        state.step_to(Duration::from_secs(1));
        assert_eq!(xml::preview(&state.xml), Some(3));
        // `overlay-in` in `events-20261123`, and the last channel the
        // `OverlayInput` functions name.
        for (channel, at) in [(1, 2), (8, 3)] {
            let command = format!("FUNCTION OverlayInput{channel}In Input=5");
            assert_eq!(prepared(&mut state, &command), COMPLETED);
            state.step_to(Duration::from_secs(at));
            assert_eq!(xml::overlay(&state.xml, channel), Some(5), "{command}");
        }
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
            let mut state = State::new(BASELINE_XML.to_owned());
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
                    state.xml,
                    baseline_showing(kind, number, source),
                    "{command}"
                );
            }
            assert_eq!(state.xml, BASELINE_XML, "{name}");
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
        let mut state = State::new(BASELINE_XML.to_owned());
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
                state.xml,
                baseline_showing("output", 2, source),
                "{command}"
            );
            assert_eq!(state.applied.len(), index + 1, "{command}");
        }
        assert_eq!(state.xml, BASELINE_XML);
        assert!(sent(&mut receiver).is_empty());
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn output_requests_that_change_nothing_as_captured_are_not_recorded() {
        for (name, _, _) in OUTPUT_FUNCTIONS {
            let mut state = State::new(BASELINE_XML.to_owned());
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
            assert_eq!(state.xml, BASELINE_XML, "{name}");
            assert!(state.applied.is_empty(), "{name}");
            assert!(sent(&mut receiver).is_empty(), "{name}");
            assert!(state.uncharacterised_requests.is_empty(), "{name}");
        }

        // An output showing another source is asked for it again.
        let mut state = State::new(BASELINE_XML.to_owned());
        for query in ["Value=Mix&Mix=1", "Value=Mix&Mix=1", "Value=mix&Mix=1"] {
            let command = format!("FUNCTION SetOutput3 {query}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
        }
        assert_eq!(
            state.xml,
            baseline_showing("output", 3, "source=\"Mix\" mix=\"1\"")
        );
        assert_eq!(state.applied.len(), 1);
        assert!(state.uncharacterised_requests.is_empty());
    }

    #[test]
    fn output_requests_the_session_does_not_show_change_nothing() {
        let unread = "with an Input or Mix its Value does not read";
        let other_mix = "with a Mix other than 0, 1 or 2";
        let uncaptured = "with an Input that is empty, 0 or not a plain number";
        let shapes = [
            // A query without `Value`.
            ("SetOutput2 Input=1", "SetOutput2 without Value"),
            ("SetOutput3 Mix=1", "SetOutput3 without Value"),
            ("SetOutput4 Input=1&Mix=1", "SetOutput4 without Value"),
            // A source without the parameter it reads.
            (
                "SetOutput2 Value=Input",
                "SetOutput2 of an input without Input",
            ),
            (
                "SetOutputFullscreen Value=input",
                "SetOutputFullscreen of an input without Input",
            ),
            ("SetOutput2 Value=Mix", "SetOutput2 of a mix without Mix"),
            (
                "SetOutputExternal2 Value=mix",
                "SetOutputExternal2 of a mix without Mix",
            ),
            // A mix the session did not send, or a number spelt as it spells
            // none.
            ("SetOutput2 Value=Mix&Mix=3", other_mix),
            ("SetOutput2 Value=Mix&Mix=99", other_mix),
            ("SetOutput2 Value=Mix&Mix=", other_mix),
            ("SetOutput2 Value=Mix&Mix=01", other_mix),
            ("SetOutput2 Value=Mix&Mix=%2B1", other_mix),
            ("SetOutput2 Value=Mix&Mix=one", other_mix),
            // A parameter the `Value` does not read, described before a
            // missing one.
            ("SetOutput2 Value=Preview&Input=1", unread),
            ("SetOutput2 Value=Output&Mix=0", unread),
            ("SetOutput2 Value=CaptureProbe&Input=1", unread),
            ("SetOutput2 Value=&Mix=1", unread),
            ("SetOutput2 Value=Input&Input=1&Mix=1", unread),
            ("SetOutput2 Value=Input&Input=22&Mix=1", unread),
            ("SetOutput2 Value=Mix&Mix=1&Input=1", unread),
            ("SetOutput2 Value=Input&Mix=1", unread),
            ("SetOutput2 Value=Mix&Input=1", unread),
            // An `Input` written as no capture writes one: empty, blank, 0,
            // or a number behind a sign, a leading zero or a space.
            ("SetOutput2 Value=Input&Input=", uncaptured),
            ("SetOutput2 Value=Input&Input=%20", uncaptured),
            ("SetOutput2 Value=Input&Input=0", uncaptured),
            ("SetOutput2 Value=Input&Input=-1", uncaptured),
            ("SetOutput2 Value=Input&Input=%2B1", uncaptured),
            ("SetOutput2 Value=Input&Input=01", uncaptured),
            ("SetOutput2 Value=Input&Input=%201", uncaptured),
            ("SetOutput2 Value=Input&Input=02", uncaptured),
            ("SetOutput2 Value=Input&Input=2+", uncaptured),
            ("SetOutput3 Value=Input&Input=0", uncaptured),
            ("SetOutput4 Value=Input&Input=-1", uncaptured),
            ("SetOutputExternal2 Value=input&Input=", uncaptured),
            ("SetOutputFullscreen Value=Input&Input=00", uncaptured),
            ("SetOutputFullscreen2 Value=Input&Input=%2B2", uncaptured),
        ];
        let named = shapes.map(|(command, record)| {
            let name = command.split(' ').next().unwrap_or(command);
            let record = if record.starts_with("with ") {
                format!("{name} {record}")
            } else {
                record.to_owned()
            };
            (command, record)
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
            let mut state = State::new(showing.clone());
            let mut receiver = state.signals.pushes.subscribe();
            let command = format!("FUNCTION {command}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
            state.step_to(Duration::from_secs(10));
            assert_eq!(state.xml, showing, "{command}");
            assert!(state.applied.is_empty(), "{command}");
            assert!(sent(&mut receiver).is_empty(), "{command}");
            let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
            assert_eq!(recorded, [record], "{command}");
        }
    }

    #[test]
    fn an_output_request_for_a_virtual_input_is_uncharacterised() {
        // Inputs 6 to 21 of the baseline are Virtual, each a view of one of
        // the NDI cameras, inputs 1 to 5.
        let named = [
            "6",
            "21",
            // Input 6 by its key, in either case, and by its title, which
            // inputs 7 and 17 share.
            "226608ac%2D4e0b%2D4b18%2D8b1c%2D4a91e8004104",
            "226608AC%2D4E0B%2D4B18%2D8B1C%2D4A91E8004104",
            "PTZ%20%2D%20NDI%20Camera1%20%28Chan%201%29",
        ];
        for (name, _, _) in OUTPUT_FUNCTIONS {
            for input in named {
                let mut state = State::new(BASELINE_XML.to_owned());
                let mut receiver = state.signals.pushes.subscribe();
                let command = format!("FUNCTION {name} Value=Input&Input={input}");
                assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
                state.step_to(Duration::from_secs(10));
                assert_eq!(state.xml, BASELINE_XML, "{command}");
                assert!(state.applied.is_empty(), "{command}");
                assert!(sent(&mut receiver).is_empty(), "{command}");
                let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
                assert_eq!(
                    recorded,
                    [format!("{name} of a Virtual input")],
                    "{command}"
                );
            }
        }

        // An output that shows an input keeps it.
        let showing = baseline_showing("output", 2, "source=\"Input\" inputNumber=\"1\"");
        let mut state = State::new(showing.clone());
        let command = "FUNCTION SetOutput2 Value=Input&Input=6";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert_eq!(state.xml, showing);
        assert_eq!(state.uncharacterised_requests.len(), 1);

        // Each NDI camera is shown as `output-sources-20261207` shows the
        // first.
        let mut state = State::new(BASELINE_XML.to_owned());
        for input in 1..=5 {
            let command = format!("FUNCTION SetOutput2 Value=Input&Input={input}");
            assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
            let source = format!("source=\"Input\" inputNumber=\"{input}\"");
            assert_eq!(
                state.xml,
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
        let kind = |state: &State| xml::input_attr(&state.xml, 2, "type");
        let mut state = State::new(xml);
        let add = "FUNCTION AddInput Value=Colour|Red";
        let show = "FUNCTION SetOutput2 Value=Input&Input=2";
        assert_eq!(acknowledged(&mut state, show), COMPLETED);
        let shown = state.xml.clone();
        assert_eq!(prepared(&mut state, add), COMPLETED);
        assert!(state.pending.is_empty(), "nothing queued");
        state.step_to(Duration::from_secs(1));
        assert_eq!(state.xml, shown);
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            ["AddInput replacing a Blank input an output shows"]
        );

        // An output starts showing the Blank input after the request, before
        // the input is added.
        let restore = "FUNCTION SetOutput2 Value=Output";
        assert_eq!(acknowledged(&mut state, restore), COMPLETED);
        state.uncharacterised_requests.clear();
        assert_eq!(prepared(&mut state, add), COMPLETED);
        assert_eq!(state.pending.len(), 1);
        let show = "FUNCTION SetOutputFullscreen Value=Input&Input=2";
        assert_eq!(acknowledged(&mut state, show), COMPLETED);
        let shown = state.xml.clone();
        state.step_to(Duration::from_secs(2));
        assert!(state.pending.is_empty());
        assert_eq!(state.xml, shown);
        assert_eq!(kind(&state).as_deref(), Some("Blank"));
        let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
        assert_eq!(
            recorded,
            ["AddInput replacing a Blank input an output shows"]
        );

        // Once no output shows it, the Blank input is replaced.
        let restore = "FUNCTION SetOutputFullscreen Value=Output";
        assert_eq!(acknowledged(&mut state, restore), COMPLETED);
        assert_eq!(prepared(&mut state, add), COMPLETED);
        state.step_to(Duration::from_secs(3));
        assert_eq!(kind(&state).as_deref(), Some("Colour"));
        assert_eq!(xml::inputs(&state.xml).len(), 2);
        assert!(matches!(
            state.applied.last().map(|effect| &effect.kind),
            Some(EffectKind::AddColour { input: 2 })
        ));
        assert_eq!(state.uncharacterised_requests.len(), 1);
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
                let mut state = State::new(xml.clone());
                let command = format!("FUNCTION SetOutput2 {query}");
                assert_eq!(acknowledged(&mut state, &command), COMPLETED, "{command}");
                state.step_to(Duration::from_secs(10));
                assert_eq!(state.xml, xml, "{command}");
                assert!(state.applied.is_empty(), "{command}");
                let recorded: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
                assert_eq!(recorded, [record], "{command}");
            }
            // The requests that reach no output are answered as captured.
            let mut state = State::new(xml.clone());
            assert_eq!(
                acknowledged(&mut state, "FUNCTION SetOutput2"),
                OBJECT_REFERENCE
            );
            let unlisted = "FUNCTION SetOutput2 Value=Input&Input=22";
            assert_eq!(acknowledged(&mut state, unlisted), COMPLETED);
            assert_eq!(state.xml, xml);
            assert!(state.uncharacterised_requests.is_empty(), "{record}");
        }

        // The other outputs' rows are as captured, and change.
        let mut state = State::new(baseline_showing(
            "output",
            2,
            "source=\"Output\" ndi=\"True\"",
        ));
        let command = "FUNCTION SetOutput3 Value=Preview";
        assert_eq!(acknowledged(&mut state, command), COMPLETED);
        assert!(
            state
                .xml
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
        xml::input(&state.xml, number).and_then(|header| attr(&header, "volume"))
    }

    #[test]
    fn a_volume_fade_publishes_its_level_on_its_own_timer() {
        let mut state = State::new(XML.to_owned());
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
        let mut state = State::new(XML.to_owned());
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
        let mut state = State::new(XML.to_owned());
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
        state.operate(OperatorAction::Remove(1), None);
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
        let mut state = State::new(XML.to_owned());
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
            let mut state = State::new(xml.clone());
            assert_eq!(
                prepared(&mut state, &format!("FUNCTION {effect} Input=2")),
                COMPLETED
            );
            state.step_to(UNTIMED_TRANSITION_DURATION - Duration::from_millis(1));
            assert_eq!(xml::program(&state.xml), Some(1), "{effect}");
            state.step_to(UNTIMED_TRANSITION_DURATION);
            assert_eq!(xml::program(&state.xml), Some(2), "{effect}");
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
                    let mut state = State::new(three.clone());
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
                        (xml::program(&state.xml), xml::preview(&state.xml)),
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
                        (xml::program(&state.xml), xml::preview(&state.xml)),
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
            let mut state = State::new(XML.to_owned());
            state.variants.started_transition_tallies.fade = true;
            let mut receiver = state.signals.pushes.subscribe();
            assert_eq!(prepared(&mut state, command), COMPLETED);
            state.step_to(Duration::ZERO);
            assert_eq!(sent(&mut receiver), ["TALLY OK 11\r\n"], "{command}");
            state.step_to(Duration::from_millis(duration - 1));
            assert_eq!(xml::program(&state.xml), Some(1), "{command}");
            state.step_to(Duration::from_millis(duration));
            assert_eq!(
                (xml::program(&state.xml), xml::preview(&state.xml)),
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
        let mut state = State::new(three);
        let mut receiver = state.signals.pushes.subscribe();
        assert_eq!(prepared(&mut state, "FUNCTION Cut Input=3"), COMPLETED);
        state.step_to(CUT_DELAY - Duration::from_millis(1));
        assert_eq!(
            (xml::program(&state.xml), xml::preview(&state.xml)),
            (Some(1), Some(3))
        );
        state.step_to(CUT_DELAY);
        assert_eq!(
            (xml::program(&state.xml), xml::preview(&state.xml)),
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
        let mut state = State::new(XML.to_owned());
        assert_eq!(prepared(&mut state, "FUNCTION Cut Input=2"), COMPLETED);
        state.step_to(CUT_DELAY);
        let kinds: Vec<_> = state.applied.iter().map(|effect| &effect.kind).collect();
        assert_eq!(kinds, [&EffectKind::TransitionCompleted { input: 2 }]);
    }

    #[test]
    fn audio_functions_apply_before_the_reply_and_send_their_events() {
        let audio = XML.replace("volume=\"100\" />", "volume=\"100\" solo=\"False\" soloPFL=\"False\" audiobusses=\"M\" />")
            .replace("<streaming>", "<audio><master volume=\"100\" muted=\"False\" headphonesVolume=\"100\" /></audio><streaming>");
        let mut state = State::new(audio);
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
        let first = xml::input(&state.xml, 1).expect("input 1");
        for (key, value) in [
            ("volume", "6.25"),
            ("muted", "False"),
            ("solo", "False"),
            ("soloPFL", "True"),
            ("audiobusses", "M"),
        ] {
            assert_eq!(attr(&first, key).as_deref(), Some(value), "{key}");
        }
        let second = xml::input(&state.xml, 2).expect("input 2");
        assert_eq!(attr(&second, "soloPFL").as_deref(), Some("False"));
        assert!(
            state
                .xml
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
        let mut state = State::new(soloed);
        let mut receiver = state.signals.pushes.subscribe();
        assert_eq!(prepared(&mut state, "FUNCTION SoloAllOff"), COMPLETED);
        state.step_to(Duration::ZERO);
        assert_eq!(sent(&mut receiver), ["ACTS OK InputSolo 2 0\r\n"]);
        assert_eq!(xml::input_flag(&state.xml, 2, "solo"), Some(true));
        state.step_to(SOLO_ALL_OFF_DELAY);
        assert_eq!(xml::input_flag(&state.xml, 2, "solo"), Some(false));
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
    fn a_ptz_move_to_a_virtual_input_acknowledges_without_a_document_change() {
        let with_virtual = XML.replace(
            "</inputs>",
            "<input key=\"v\" number=\"3\" type=\"Virtual\" title=\"PTZ - B\" shortTitle=\"B\" /></inputs>",
        );
        let mut state = State::new(with_virtual.clone());
        let mut receiver = state.signals.pushes.subscribe();
        let command = "FUNCTION PTZMoveToVirtualInputPosition Input=3";
        assert_eq!(prepared(&mut state, command), COMPLETED);
        assert!(state.pending.is_empty());
        assert_eq!(state.xml, with_virtual);
        assert!(sent(&mut receiver).is_empty());
        assert!(state.uncharacterised_requests.is_empty());
    }
}
