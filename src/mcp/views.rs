//! Operator-facing projections shared by tools, resources and prompts.
//! Keep summaries a subset of the corresponding detail, down to the
//! placement of faders and the units of media times.

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    InputRef, State, Tally,
    function::OutputSource,
    millis::whole,
    state::{Audio, Input, InputAudio, InputKind, Output, Playback, TitleField, Transition},
};

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Source<A> {
    number: u32,
    key: String,
    title: String,
    short_title: String,
    kind: Option<InputKind>,
    audio: Option<A>,
}

fn source<A>(input: &Input, audio: impl FnOnce(&InputAudio) -> A) -> Source<A> {
    Source {
        number: input.number,
        key: input.key.clone(),
        title: input.title.clone(),
        short_title: input.short_title.clone(),
        kind: input.kind.clone(),
        audio: input.audio.as_ref().map(audio),
    }
}

#[derive(Serialize, JsonSchema)]
pub(super) struct AudioSummary {
    muted: Option<bool>,
    level: Option<f64>,
}

pub(super) type Summary = Source<AudioSummary>;

pub(super) fn summary(input: &Input) -> Summary {
    source(input, |audio| AudioSummary {
        muted: audio.muted,
        level: audio.level(),
    })
}

#[derive(Serialize, JsonSchema)]
struct Fader<T> {
    #[serde(flatten)]
    settings: T,
    /// Fader position from 0 to 100, suitable for setLevel.
    level: Option<f64>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Detail {
    input: DetailedInput,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct DetailedInput {
    #[serde(flatten)]
    source: Source<Fader<InputAudio>>,
    text: String,
    playback: Option<Playback>,
    position_ms: Option<u64>,
    duration_ms: Option<u64>,
    looping: Option<bool>,
    selected_index: Option<u32>,
    fields: Vec<TitleField>,
}

pub(super) fn detail(input: &Input) -> Detail {
    Detail {
        input: DetailedInput {
            source: source(input, |audio| Fader {
                settings: audio.clone(),
                level: audio.level(),
            }),
            text: input.text.clone(),
            playback: input.playback.clone(),
            position_ms: input.position.map(whole),
            duration_ms: input.duration.map(whole),
            looping: input.looping,
            selected_index: input.selected_index,
            fields: input.fields.clone(),
        },
    }
}

pub(super) fn audio(audio: &Audio) -> Value {
    let master = audio.master.map(|master| {
        let mut value = json!(Fader {
            settings: master,
            level: master.level()
        });
        value["bus"] = json!("M");
        value["headphonesLevel"] = json!(master.headphones_level());
        value
    });
    let buses = audio
        .buses
        .iter()
        .map(|bus| Fader {
            settings: bus,
            level: bus.level(),
        })
        .collect::<Vec<_>>();
    json!({ "master": master, "buses": buses })
}

pub(super) fn transition(transition: &Transition) -> Value {
    json!({
        "button": transition.number,
        "effect": transition.effect,
        "durationMs": transition.duration.map(whole)
    })
}

// Output input numbers can be stale after renumbering. Report the number
// vMix supplied without guessing which source currently occupies the slot.
pub(super) fn output(output: &Output) -> Value {
    let (source, input, mix) = match output.source.as_ref() {
        Some(OutputSource::Output) => (Some("program"), None, None),
        Some(OutputSource::Preview) => (Some("preview"), None, None),
        Some(OutputSource::MultiView) => (Some("multiView"), None, None),
        Some(OutputSource::Replay) => (Some("replay"), None, None),
        Some(OutputSource::Mix(mix)) => (Some("mix"), None, Some(mix)),
        Some(OutputSource::Input(target)) => {
            let selector = match target {
                InputRef::Number(n) => json!(n),
                InputRef::Program => json!("program"),
                InputRef::Preview => json!("preview"),
                InputRef::Title(s) | InputRef::Key(s) => json!(s),
            };
            (Some("input"), Some(selector), None)
        }
        Some(OutputSource::Other(name)) => (Some(name.as_str()), None, None),
        None => (None, None, None),
    };
    json!({
        "slot": output.slot(), "kind": output.kind, "number": output.number,
        "source": source, "input": input, "mix": mix, "ndi": output.ndi
    })
}

fn selected(state: &State, number: Option<u32>) -> Option<Summary> {
    number
        .filter(|&n| n > 0)
        .and_then(|n| state.input(n))
        .map(summary)
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Mix {
    mix: u32,
    program: Option<Summary>,
    preview: Option<Summary>,
}

pub(super) fn mixes(state: &State) -> Vec<Mix> {
    state
        .mixes
        .iter()
        .map(|mix| Mix {
            mix: mix.number,
            program: selected(state, mix.program),
            preview: selected(state, mix.preview),
        })
        .collect()
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Overlay {
    channel: u32,
    input: Option<Summary>,
}

pub(super) fn overlays(state: &State) -> impl Iterator<Item = Overlay> {
    state.overlays.iter().map(|overlay| Overlay {
        channel: overlay.number,
        input: selected(state, overlay.input),
    })
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Status {
    version: String,
    input_count: usize,
    program: Option<Summary>,
    preview: Option<Summary>,
    active_overlays: Vec<Overlay>,
    mixes: Vec<Mix>,
    fade_to_black: Option<bool>,
    recording: Option<bool>,
    streaming: Option<bool>,
    external: Option<bool>,
    fullscreen: Option<bool>,
    multi_corder: Option<bool>,
    playlist: Option<bool>,
}

pub(super) fn status(state: &State) -> Status {
    Status {
        version: state.version.clone(),
        input_count: state.inputs.len(),
        program: state.program_input().map(summary),
        preview: state.preview_input().map(summary),
        active_overlays: overlays(state).filter(|o| o.input.is_some()).collect(),
        mixes: mixes(state),
        fade_to_black: state.fade_to_black,
        recording: state.recording,
        streaming: state.streaming,
        external: state.external,
        fullscreen: state.fullscreen,
        multi_corder: state.multi_corder,
        playlist: state.playlist,
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct TallyView {
    digits: String,
    on_air: Vec<u32>,
    preview: Vec<u32>,
}

pub(super) fn tally(tally: &Tally) -> TallyView {
    TallyView {
        digits: tally.to_string(),
        on_air: tally.program().collect(),
        preview: tally.preview().collect(),
    }
}
