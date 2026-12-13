use rmcp::handler::server::router::tool::ToolRouter;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{Built, Control, Effect, Function, NonBlank, Target, command, schema};
use crate::function::{MixNumber, OutputSlot, OutputSource, StreamNumber};

pub(super) fn register<S: rmcp::service::MaybeSend + 'static>(
    router: &mut ToolRouter<S>,
    control: &Control,
) {
    router.add_route(command(control, "vmix_output", "Control production outputs",
        "Start, stop or toggle recording, streaming, external or fullscreen output. Streaming affects every destination unless stream is supplied. vmix_wait checks the overall streaming flag only.",
        Effect::External, output));
    router.add_route(command(control, "vmix_route_output", "Route an output",
        "Select what feeds an output slot. Supply input only for source input and mix only for source mix. Inspect routes with vmix_query section outputs.",
        Effect::Set, route_output));
    router.add_route(command(control, "vmix_snapshot", "Save a frame",
        "Save Program or an input image on the vMix machine. Omitting path opens a save dialog there.",
        Effect::External, snapshot));
    router.add_route(command(control, "vmix_preset", "Open or save a production",
        "Open replaces the current production. Save may overwrite a preset. Use a path on the vMix machine.",
        Effect::External, preset));
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(example = json!({"target":"streaming","action":"stop","stream":2}), extend(
    "if" = json!({"required":["stream"]}),
    "then" = json!({"properties":{"target":{"const":"streaming"}}})
))]
struct Output {
    target: OutputTarget,
    action: OutputAction,
    /// Streaming destination, 1–3. Omit for all destinations.
    stream: Option<StreamNumber>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum OutputTarget {
    Recording,
    Streaming,
    External,
    Fullscreen,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum OutputAction {
    Start,
    Stop,
    Toggle,
}

fn output(args: Output) -> Built {
    use OutputAction::*;
    use OutputTarget::*;
    Ok(match (args.target, args.action, args.stream) {
        (Streaming, Start, Some(stream)) => Function::start_streaming_at(stream),
        (Streaming, Stop, Some(stream)) => Function::stop_streaming_at(stream),
        (Streaming, Toggle, Some(stream)) => Function::start_stop_streaming_at(stream),
        (_, _, Some(_)) => return Err("Only streaming accepts a stream number.".into()),
        (Recording, Start, None) => Function::start_recording(),
        (Recording, Stop, None) => Function::stop_recording(),
        (Recording, Toggle, None) => Function::start_stop_recording(),
        (Streaming, Start, None) => Function::start_streaming(),
        (Streaming, Stop, None) => Function::stop_streaming(),
        (Streaming, Toggle, None) => Function::start_stop_streaming(),
        (External, Start, None) => Function::start_external(),
        (External, Stop, None) => Function::stop_external(),
        (External, Toggle, None) => Function::start_stop_external(),
        (Fullscreen, Start, None) => Function::fullscreen_on(),
        (Fullscreen, Stop, None) => Function::fullscreen_off(),
        (Fullscreen, Toggle, None) => Function::fullscreen(),
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "source", rename_all = "camelCase", deny_unknown_fields)]
#[schemars(transform = schema::source, example = json!({"slot":"output2","source":"input","input":3}))]
enum Route {
    Program { slot: OutputSlot },
    Preview { slot: OutputSlot },
    MultiView { slot: OutputSlot },
    Replay { slot: OutputSlot },
    Input { slot: OutputSlot, input: Target },
    Mix { slot: OutputSlot, mix: MixNumber },
}

fn route_output(args: Route) -> Built {
    use Route::*;
    let (slot, source) = match args {
        Program { slot } => (slot, OutputSource::Output),
        Preview { slot } => (slot, OutputSource::Preview),
        MultiView { slot } => (slot, OutputSource::MultiView),
        Replay { slot } => (slot, OutputSource::Replay),
        Input { slot, input } => (slot, OutputSource::Input(input.into())),
        Mix { slot, mix } => (slot, OutputSource::Mix(mix)),
    };
    Ok(Function::set_output(slot, source))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(example = json!({"input":2,"path":r"C:\Show\still.png"}))]
struct Snapshot {
    /// Omit for Program.
    input: Option<Target>,
    /// Destination path on the vMix machine.
    path: Option<NonBlank>,
}

fn snapshot(args: Snapshot) -> Built {
    Ok(match (args.input, args.path) {
        (None, None) => Function::snapshot(),
        (None, Some(NonBlank(path))) => Function::snapshot_to(&path),
        (Some(input), None) => Function::snapshot_input(input),
        (Some(input), Some(NonBlank(path))) => Function::snapshot_input_to(input, &path),
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(example = json!({"action":"save","path":r"C:\Show\backup.vmix"}))]
struct Preset {
    action: PresetAction,
    path: NonBlank,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum PresetAction {
    Open,
    Save,
}

fn preset(args: Preset) -> Built {
    Ok(match args.action {
        PresetAction::Open => Function::open_preset(&args.path.0),
        PresetAction::Save => Function::save_preset(&args.path.0),
    })
}
