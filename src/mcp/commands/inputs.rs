use rmcp::handler::server::router::tool::ToolRouter;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{Built, Control, Effect, Function, NonBlank, Target, command, ms, schema};
use crate::function::{AddInputKind, Stinger, TitleFieldRef};
use std::time::Duration;

pub(super) fn register<S: rmcp::service::MaybeSend + 'static>(
    router: &mut ToolRouter<S>,
    control: &Control,
) {
    router.add_route(command(control, "vmix_manage_input", "Manage the input list",
        "Add, rename, remove or create a virtual input. Removal can renumber later inputs. assignStinger configures a GT title as a stinger.",
        Effect::External, manage_input));
    router.add_route(command(control, "vmix_playback", "Control media playback",
        "Play, pause, restart, seek or set speed on one input. Check position and duration with vmix_input.",
        Effect::Change, playback));
    router.add_route(command(control, "vmix_title", "Edit a title field",
        "Set text or an image. Use vmix_input for field names and indices. Text may be on air. Pass literal text, including punctuation and line breaks.",
        Effect::External, title));
    router.add_route(command(
        control,
        "vmix_countdown",
        "Control a title countdown",
        "Set or adjust in whole seconds. togglePause toggles pause, stop resets the countdown.",
        Effect::Change,
        countdown,
    ));
    router.add_route(command(control, "vmix_ptz", "Recall a camera position",
        "Move a PTZ camera to the stored position of the specified virtual input. The camera may be on air.",
        Effect::External, ptz));
}

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
#[schemars(transform = schema::action, example = json!({"action":"add","kind":"colour","source":"#173E5A"}))]
enum ManageInput {
    Add {
        kind: AddInputKind,
        /// File path, folder or colour on the vMix machine.
        source: NonBlank,
    },
    Remove {
        input: Target,
    },
    Rename {
        input: Target,
        /// New name. Empty restores the default name.
        name: String,
    },
    CreateVirtual {
        input: Target,
    },
    AssignStinger {
        input: Target,
        stinger: Stinger,
    },
}

fn manage_input(args: ManageInput) -> Built {
    use ManageInput::*;
    Ok(match args {
        Add { kind, source } => Function::add_input(kind, &source.0),
        Remove { input } => Function::remove_input(input),
        Rename { input, name } => Function::set_input_name(input, &name),
        CreateVirtual { input } => Function::create_virtual_input(input),
        AssignStinger { input, stinger } => Function::set_stinger_gt_input(stinger, input),
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(transform = schema::action, example = json!({"input":2,"action":"seek","positionMs":1500}))]
enum Playback {
    Play {
        input: Target,
    },
    Pause {
        input: Target,
    },
    Toggle {
        input: Target,
    },
    Restart {
        input: Target,
    },
    Seek {
        input: Target,
        /// Absolute media position in milliseconds.
        position_ms: u32,
    },
    SetSpeed {
        input: Target,
        /// Speed for setSpeed. 1 is normal playback.
        #[schemars(range(min = 0.1, max = 4))]
        speed: f64,
    },
}

fn playback(args: Playback) -> Built {
    use Playback::*;
    Ok(match args {
        Play { input } => Function::play(input),
        Pause { input } => Function::pause(input),
        Toggle { input } => Function::play_pause(input),
        Restart { input } => Function::restart(input),
        Seek { input, position_ms } => Function::set_position(input, ms(position_ms)),
        SetSpeed { input, speed } if (0.1..=4.0).contains(&speed) => {
            Function::set_rate(input, speed)
        }
        SetSpeed { .. } => return Err("Use a playback speed between 0.1 and 4.".into()),
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(example = json!({"action":"setText","input":3,"field":"Headline.Text","value":"Welcome"}))]
struct Title {
    input: Target,
    action: TitleAction,
    /// Exact field name (e.g. Headline.Text) or zero-based index. Omit for the default field.
    field: Option<Field>,
    /// Literal text or an image path on the vMix machine. Empty clears the field.
    value: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Field {
    Name(NonBlank),
    Index(u32),
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum TitleAction {
    SetText,
    SetImage,
}

fn title(args: Title) -> Built {
    let field = match args.field {
        Some(Field::Name(NonBlank(name))) => Some(TitleFieldRef::Name(name)),
        Some(Field::Index(index)) => Some(TitleFieldRef::Index(index)),
        None => None,
    };
    Ok(match (args.action, field) {
        (TitleAction::SetText, None) => Function::set_text(args.input, &args.value),
        (TitleAction::SetText, Some(field)) => {
            Function::set_text_field(args.input, field, &args.value)
        }
        (TitleAction::SetImage, None) => Function::set_image(args.input, &args.value),
        (TitleAction::SetImage, Some(field)) => {
            Function::set_image_field(args.input, field, &args.value)
        }
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
#[schemars(transform = schema::action, example = json!({"action":"set","input":3,"seconds":60}))]
enum Countdown {
    Start {
        input: Target,
    },
    TogglePause {
        input: Target,
    },
    Stop {
        input: Target,
    },
    Set {
        input: Target,
        /// Initial time in whole seconds.
        seconds: u32,
    },
    Adjust {
        input: Target,
        /// Number of seconds to add. Negative shortens the countdown.
        seconds: i32,
    },
}

fn countdown(args: Countdown) -> Built {
    use Countdown::*;
    Ok(match args {
        Start { input } => Function::start_countdown(input),
        TogglePause { input } => Function::pause_countdown(input),
        Stop { input } => Function::stop_countdown(input),
        Set { input, seconds } => {
            Function::set_countdown(input, Duration::from_secs(seconds.into()))
        }
        Adjust { input, seconds } => Function::adjust_countdown(input, seconds),
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(example = json!({"input":6}))]
struct Ptz {
    /// Virtual input whose PTZ position to recall.
    input: Target,
}

fn ptz(args: Ptz) -> Built {
    Ok(Function::ptz_move_to_virtual_input_position(args.input))
}
