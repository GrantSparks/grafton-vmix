use rmcp::handler::server::router::tool::ToolRouter;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{Built, Control, Effect, Function, command, schema};
use std::time::Duration;

pub(super) fn register<S: rmcp::service::MaybeSend + 'static>(
    router: &mut ToolRouter<S>,
    control: &Control,
) {
    router.add_route(command(control, "vmix_replay", "Operate instant replay",
        "Control replay playback, recording, speed and event lists on the active channel. Delete actions remove events.",
        Effect::Change, replay));
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(transform = schema::action, example = json!({"action":"markInOut","beforeSeconds":10}))]
enum Replay {
    // Empty structs make Serde reject stray arguments on these actions.
    Play {},
    Pause {},
    Live {},
    StartRecording {},
    StopRecording {},
    ToggleRecording {},
    MarkIn {},
    MarkOut {},
    MarkInOut {
        /// How far to look back in whole seconds.
        before_seconds: u32,
    },
    PlayEvent {
        /// Event number. Zero selects the bottom of the list.
        #[schemars(range(max = 1000))]
        event: u16,
    },
    PlaySelected {},
    PlayNext {},
    PlayPrevious {},
    CopyLast(Destination),
    CopySelected(Destination),
    DeleteLast {},
    DeleteSelected {},
    Reverse {},
    SetSpeed {
        /// Replay speed. 1 is normal playback.
        #[schemars(range(min = 0, max = 1))]
        speed: f64,
    },
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Destination {
    /// Destination event list for copyLast or copySelected.
    #[schemars(range(max = 19))]
    list: u8,
}

fn replay(args: Replay) -> Built {
    use Replay::*;
    Ok(match args {
        Play {} => Function::replay_play(),
        Pause {} => Function::replay_pause(),
        Live {} => Function::replay_live(),
        StartRecording {} => Function::replay_start_recording(),
        StopRecording {} => Function::replay_stop_recording(),
        ToggleRecording {} => Function::replay_start_stop_recording(),
        MarkIn {} => Function::replay_mark_in(),
        MarkOut {} => Function::replay_mark_out(),
        MarkInOut { before_seconds } => {
            Function::replay_mark_in_out(Duration::from_secs(before_seconds.into()))
        }
        PlayEvent { event } if event <= 1000 => Function::replay_play_event(event),
        PlayEvent { .. } => return Err("Use an event number between 0 and 1000.".into()),
        PlaySelected {} => Function::replay_play_selected_event(),
        PlayNext {} => Function::replay_play_next(),
        PlayPrevious {} => Function::replay_play_previous(),
        CopyLast(destination) | CopySelected(destination) if destination.list > 19 => {
            return Err("Choose a destination list between 0 and 19.".into());
        }
        CopyLast(destination) => Function::replay_copy_last_event(destination.list),
        CopySelected(destination) => Function::replay_copy_selected_event(destination.list),
        DeleteLast {} => Function::replay_delete_last_event(),
        DeleteSelected {} => Function::replay_delete_selected_event(),
        Reverse {} => Function::replay_change_direction(),
        SetSpeed { speed } if (0.0..=1.0).contains(&speed) => Function::replay_set_speed(speed),
        SetSpeed { .. } => return Err("Use a speed between 0 and 1.".into()),
    })
}
