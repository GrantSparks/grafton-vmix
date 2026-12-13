//! One control call builds exactly one Function. Action variants define
//! the fields a caller can supply and drive both validation and discovery.

use std::time::Duration;

use rmcp::handler::server::router::tool::ToolRouter;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::Function;

use super::{
    Control,
    read::Target,
    schema,
    tools::{Effect, command},
};

mod audio;
mod inputs;
mod outputs;
mod replay;

mod shortcut;
mod switching;

pub(super) fn register<S: rmcp::service::MaybeSend + 'static>(
    router: &mut ToolRouter<S>,
    control: &Control,
) {
    switching::register(router, control);
    audio::register(router, control);
    inputs::register(router, control);
    outputs::register(router, control);
    replay::register(router, control);
    if control.access == super::Access::Full {
        shortcut::register(router, control);
    }
}

type Built = Result<Function, String>;

fn ms(value: u32) -> Duration {
    Duration::from_millis(value.into())
}

// Paths, source descriptions and field names must be nonempty, but leading
// or trailing spaces can be significant to vMix. Keep the original value.
#[derive(Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(extend("pattern" = r"\S"))]
struct NonBlank(String);

impl TryFrom<String> for NonBlank {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.trim().is_empty() {
            Err("expected a nonempty value")
        } else {
            Ok(Self(value))
        }
    }
}
