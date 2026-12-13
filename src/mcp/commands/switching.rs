use rmcp::handler::server::router::tool::ToolRouter;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::function::{self, EffectTake, MixNumber, OverlayChannel, Stinger, TransitionButton};

use super::{Built, Control, Effect, Function, Target, command, ms, schema};

pub(super) fn register<S: rmcp::service::MaybeSend + 'static>(
    router: &mut ToolRouter<S>,
    control: &Control,
) {
    router.add_route(command(control, "vmix_preview", "Stage a shot",
        "Change Preview only. Provide input and optional mix, or step through inputs on the main mix.",
        Effect::Change, preview));
    router.add_route(command(control, "vmix_take", "Take to Program",
        "Changes live Program. Cut and timed effects take the supplied input or current Preview, then swap buses. cutDirect and activeInput leave Preview in place. Check vmix_status first.",
        Effect::Change, take));
    router.add_route(command(control, "vmix_overlay", "Show or clear an overlay",
        "Show an input over Program, transition it out, or switch it off immediately. Prefer show and hide over toggle.",
        Effect::Change, overlay));
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(example = json!({"input":2}), extend(
    "if" = json!({"required":["step"]}),
    "then" = json!({"properties":{"input":false,"mix":false}}),
    "else" = json!({"required":["input"]})
))]
struct Preview {
    input: Option<Target>,
    /// Main mix is 1. Omit when using step.
    mix: Option<MixNumber>,
    /// Alternative to input. Changes main Preview only.
    step: Option<Step>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum Step {
    Next,
    Previous,
}

fn preview(args: Preview) -> Built {
    match (args.input, args.mix, args.step) {
        (Some(input), mix, None) => {
            let mut select = Function::preview_input(input);
            if let Some(mix) = mix {
                select = select.mix(mix);
            }
            Ok(select.into())
        }
        (None, None, Some(Step::Next)) => Ok(Function::preview_input_next()),
        (None, None, Some(Step::Previous)) => Ok(Function::preview_input_previous()),
        _ => Err("Provide input and optional mix, or just step (next or previous).".into()),
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "effect", rename_all = "camelCase", deny_unknown_fields)]
#[schemars(transform = schema::effect, example = json!({"effect":"fade","input":3,"durationMs":500}))]
enum Take {
    Cut {
        input: Option<Target>,
        mix: Option<MixNumber>,
    },
    CutDirect {
        input: Target,
    },
    ActiveInput {
        input: Target,
        mix: Option<MixNumber>,
    },
    Fade(Timing),
    Merge(Timing),
    Wipe(Timing),
    Slide(Timing),
    Zoom(Timing),
    Button {
        /// Uses the configured effect, duration and current Preview.
        button: TransitionButton,
    },
    Stinger {
        stinger: Stinger,
        input: Option<Target>,
        mix: Option<MixNumber>,
    },
    ToggleFadeToBlack {},
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Timing {
    input: Option<Target>,
    mix: Option<MixNumber>,
    /// For fade, merge, wipe, slide and zoom. Omit for vMix timing.
    duration_ms: Option<u32>,
}

impl Timing {
    fn apply(self, mut take: EffectTake) -> Function {
        if let Some(input) = self.input {
            take = take.input(input);
        }
        if let Some(duration) = self.duration_ms {
            take = take.duration(ms(duration));
        }
        if let Some(mix) = self.mix {
            take = take.mix(mix);
        }
        take.into()
    }
}

fn instant(mut take: function::Take, input: Option<Target>, mix: Option<MixNumber>) -> Function {
    if let Some(input) = input {
        take = take.input(input);
    }
    if let Some(mix) = mix {
        take = take.mix(mix);
    }
    take.into()
}

fn take(args: Take) -> Built {
    use Take::*;
    Ok(match args {
        Cut { input, mix } => instant(Function::cut(), input, mix),
        Stinger {
            stinger,
            input,
            mix,
        } => instant(Function::stinger(stinger), input, mix),
        CutDirect { input } => Function::cut_direct(input),
        ActiveInput { input, mix } => {
            let mut select = Function::active_input(input);
            if let Some(mix) = mix {
                select = select.mix(mix);
            }
            select.into()
        }
        Fade(timing) => timing.apply(Function::fade()),
        Merge(timing) => timing.apply(Function::merge()),
        Wipe(timing) => timing.apply(Function::wipe()),
        Slide(timing) => timing.apply(Function::slide()),
        Zoom(timing) => timing.apply(Function::zoom()),
        Button { button } => Function::transition(button),
        ToggleFadeToBlack {} => Function::fade_to_black(),
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
#[schemars(transform = schema::action, example = json!({"action":"show","channel":1,"input":3}))]
enum Overlay {
    Show {
        channel: OverlayChannel,
        input: Target,
    },
    Hide {
        channel: OverlayChannel,
    },
    Off {
        channel: OverlayChannel,
    },
    Toggle {
        channel: OverlayChannel,
        input: Target,
    },
    AllOff {},
}

fn overlay(args: Overlay) -> Built {
    use Overlay::*;
    Ok(match args {
        Show { channel, input } => Function::overlay_input_in(channel, input),
        Toggle { channel, input } => Function::overlay_input(channel, input),
        Hide { channel } => Function::overlay_input_out(channel),
        Off { channel } => Function::overlay_input_off(channel),
        AllOff {} => Function::overlay_input_all_off(),
    })
}
