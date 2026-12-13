use rmcp::handler::server::router::tool::ToolRouter;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{Built, Control, Effect, Function, Target, command, ms, schema};
use crate::function::MixBus;

pub(super) fn register<S: rmcp::service::MaybeSend + 'static>(
    router: &mut ToolRouter<S>,
    control: &Control,
) {
    router.add_route(command(control, "vmix_audio", "Mix an input",
        "Mute, solo, set or fade a fader, or route one input. Use setLevel with bus for an input's level on that bus. Use vmix_bus for the whole bus.",
        Effect::Change, audio));
    router.add_route(command(control, "vmix_bus", "Mix buses and headphones",
        "Control the master (M) or an auxiliary bus (A–G). setHeadphonesLevel takes just level. clearSolos clears all inputs and buses.",
        Effect::Change, bus));
}

/// Fader position from 0 to 100. vMix commands round to the nearest whole level.
#[derive(Deserialize, JsonSchema)]
#[serde(try_from = "f64")]
#[schemars(extend("minimum" = 0, "maximum" = 100))]
struct Level(f64);

impl TryFrom<f64> for Level {
    type Error = &'static str;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        (0.0..=100.0)
            .contains(&value)
            .then_some(Self(value))
            .ok_or("level must be between 0 and 100")
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(transform = schema::action, example = json!({"input":2,"action":"setLevel","level":65,"durationMs":250}),
    extend("if" = json!({"required":["durationMs"]}), "then" = json!({"properties":{"bus":false}})))]
enum Audio {
    Mute {
        input: Target,
    },
    Unmute {
        input: Target,
    },
    ToggleMute {
        input: Target,
    },
    SoloOn {
        input: Target,
    },
    SoloOff {
        input: Target,
    },
    ToggleSolo {
        input: Target,
    },
    TogglePfl {
        input: Target,
    },
    SetLevel {
        input: Target,
        level: Level,
        /// Optional fade for the input fader. Omit when setting a bus level.
        duration_ms: Option<u32>,
        bus: Option<MixBus>,
    },
    Route {
        input: Target,
        bus: MixBus,
    },
    Unroute {
        input: Target,
        bus: MixBus,
    },
    ToggleRoute {
        input: Target,
        bus: MixBus,
    },
}

fn audio(args: Audio) -> Built {
    use Audio::*;
    Ok(match args {
        Mute { input } => Function::audio_off(input),
        Unmute { input } => Function::audio_on(input),
        ToggleMute { input } => Function::audio(input),
        SoloOn { input } => Function::solo_on(input),
        SoloOff { input } => Function::solo_off(input),
        ToggleSolo { input } => Function::solo(input),
        TogglePfl { input } => Function::solo_pfl(input),
        SetLevel {
            input,
            level: Level(level),
            duration_ms,
            bus,
        } => match (bus, duration_ms) {
            (None, None) => Function::set_volume(input, level),
            (None, Some(duration)) => Function::set_volume_fade(input, level, ms(duration)),
            (Some(bus), None) => Function::set_volume_bus_mixer(input, bus, level),
            _ => return Err("For setLevel choose at most one of durationMs and bus.".into()),
        },
        Route { input, bus } => Function::audio_bus_on(input, bus),
        Unroute { input, bus } => Function::audio_bus_off(input, bus),
        ToggleRoute { input, bus } => Function::audio_bus(input, bus),
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(transform = schema::action, example = json!({"action":"setLevel","bus":"M","level":80}),
    extend("if" = json!({"properties":{"bus":{"const":"M"}}}), "then" = json!({"properties":{"durationMs":false}})))]
enum Bus {
    Mute {
        bus: MixBus,
    },
    Unmute {
        bus: MixBus,
    },
    ToggleMute {
        bus: MixBus,
    },
    ToggleSolo {
        bus: MixBus,
    },
    ClearSolos {},
    SetLevel {
        bus: MixBus,
        level: Level,
        /// Optional fade for auxiliary buses only.
        duration_ms: Option<u32>,
    },
    SetHeadphonesLevel {
        level: Level,
    },
}

fn bus(args: Bus) -> Built {
    use Bus::*;
    use MixBus::{Aux, Master};
    Ok(match args {
        Mute { bus: Master } => Function::master_audio_off(),
        Unmute { bus: Master } => Function::master_audio_on(),
        ToggleMute { bus: Master } => Function::master_audio(),
        Mute { bus } => Function::bus_audio_off(bus),
        Unmute { bus } => Function::bus_audio_on(bus),
        ToggleMute { bus } => Function::bus_audio(bus),
        ToggleSolo { bus } => Function::bus_solo(bus),
        ClearSolos {} => Function::solo_all_off(),
        SetHeadphonesLevel { level } => Function::set_headphones_volume(level.0),
        SetLevel {
            bus,
            level: Level(level),
            duration_ms,
        } => match (bus, duration_ms) {
            (Master, None) => Function::set_master_volume(level),
            (Aux(bus), None) => Function::set_bus_volume(bus, level),
            (Aux(bus), Some(duration)) => Function::set_bus_volume_fade(bus, level, ms(duration)),
            (Master, Some(_)) => return Err("Only buses A–G accept durationMs.".into()),
        },
    })
}
