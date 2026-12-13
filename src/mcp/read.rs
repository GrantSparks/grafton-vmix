//! Observation tools and shared input selectors.

use std::time::Duration;

use rmcp::{handler::server::router::tool::ToolRouter, model::ProgressNotificationParam};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Client, Error, InputRef, State,
    function::{MixNumber, OverlayChannel},
    state::Input,
};

use super::{
    Context, Switchers, resources,
    tools::read_tool,
    views::{Status, Summary, detail, status, summary, tally},
};

pub(super) fn register<S: rmcp::service::MaybeSend + 'static>(
    router: &mut ToolRouter<S>,
    switchers: &Switchers,
) {
    router.add_route(read_tool(switchers, "vmix_status", "Check the switcher",
        "Start here. See Program, Preview, active overlays, extra mixes and output flags in one snapshot. Null means unreported.",
        |client, _: Empty, _| async move { Ok(status(&client.state().await.map_err(error)?)) }));
    router.add_route(read_tool(switchers, "vmix_inputs", "Find inputs",
        "Search the live input list by name, number, key or type. Use a key for a stable target and vmix_input for fields and full audio details.",
        inputs));
    router.add_route(read_tool(switchers, "vmix_input", "Inspect one input",
        "Read one input, including title fields, positionMs, durationMs and audio routing. Use input.audio.level (0–100) for setLevel. Amplitude is a linear percentage.",
        |client, request: OneInput, _| async move {
            let state = client.state().await.map_err(error)?;
            request.input.resolve(&state).map(detail)
        }));
    router.add_route(read_tool(switchers, "vmix_tally", "Check on-air sources",
        "Get authoritative TALLY digits and input numbers. On air includes indirect sources and overlays. Preview may be masked by Program.",
        |client, _: Empty, _| async move { Ok(tally(&client.tally().await.map_err(error)?)) }));
    router.add_route(read_tool(switchers, "vmix_query", "Read switcher data",
        "Read a section, version, ACTS activator or XMLTEXT path. Full state and XML can be large. Paths and names are literal, without a command prefix.",
        |client, query: resources::Query, _| async move { query.run(&client).await }));
    router.add_route(read_tool(switchers, "vmix_wait", "Verify a switcher change",
        "Verify all conditions in one fresh snapshot. Use a fixed input key or number to verify a shot. Returns vmix_status data. Does not send or retry functions.",
        wait));
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(example = json!({}))]
pub(super) struct Empty {}

/// Input number from 1, exact title or key, or "program" / "preview" for a main bus.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(try_from = "Selector")]
#[schemars(with = "Selector")]
pub(super) struct Target(InputRef);

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Selector {
    Number(#[schemars(range(min = 1, max = 2147483647))] u32),
    Text(#[schemars(regex(pattern = r"\S"), extend("not" = json!({"enum":["0","-1"]})))] String),
}

impl TryFrom<Selector> for Target {
    type Error = &'static str;

    fn try_from(value: Selector) -> Result<Self, Self::Error> {
        match value {
            Selector::Number(number @ 1..=2147483647) => Ok(Self(number.into())),
            Selector::Number(_) => Err("input numbers run from 1 to 2147483647"),
            Selector::Text(text) => Self::parse(&text),
        }
    }
}

impl Target {
    pub(super) fn parse(text: &str) -> Result<Self, &'static str> {
        if text.trim().is_empty() {
            return Err("use an input number, key, exact title, program or preview");
        }
        Ok(Self(match text {
            "program" => InputRef::Program,
            "preview" => InputRef::Preview,
            _ if text.trim().parse::<i32>().is_ok_and(|number| number <= 0) => {
                return Err("use positive input numbers or the words program and preview");
            }
            _ => InputRef::Title(text.to_owned()),
        }))
    }

    // An earlier input's short title or an input number can shadow a title.
    pub(super) fn suggestion(state: &State, input: &Input) -> String {
        match Self::parse(&input.title) {
            Ok(target @ Self(InputRef::Title(_)))
                if target.find(state).is_some_and(|i| i.number == input.number) =>
            {
                input.title.clone()
            }
            _ => input.number.to_string(),
        }
    }

    pub(super) fn resolve<'a>(&self, state: &'a State) -> Result<&'a Input, String> {
        self.find(state).ok_or_else(|| {
            "Input not found. Use vmix_inputs for current numbers and keys.".to_owned()
        })
    }

    fn find<'a>(&self, state: &'a State) -> Option<&'a Input> {
        state.input(self.0.clone())
    }
}

impl From<Target> for InputRef {
    fn from(input: Target) -> Self {
        input.0
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(example = json!({"query":"Camera","limit":10}))]
struct FindInputs {
    /// Case-insensitive substring of title, short title, type or key, or an exact input number.
    query: Option<String>,
    /// Number of matching rows to skip. Start at 0.
    offset: Option<usize>,
    /// Page size, default 25.
    #[schemars(range(min = 1, max = 100))]
    limit: Option<usize>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Page {
    inputs: Vec<Summary>,
    total: usize,
    next_offset: Option<usize>,
}

pub(super) fn matches(input: &Input, query: &str) -> bool {
    query.is_empty()
        || input.number.to_string() == query
        || input.title.to_lowercase().contains(query)
        || input.short_title.to_lowercase().contains(query)
        || input.key.to_lowercase().contains(query)
        || input
            .kind
            .as_ref()
            .is_some_and(|kind| kind.as_str().to_lowercase().contains(query))
}

async fn inputs(client: Client, request: FindInputs, _: Context) -> Result<Page, String> {
    let limit = request.limit.unwrap_or(25);
    if !(1..=100).contains(&limit) {
        return Err("Use a limit between 1 and 100.".into());
    }
    let offset = request.offset.unwrap_or(0);
    let query = request.query.unwrap_or_default().trim().to_lowercase();
    let state = client.state().await.map_err(error)?;
    let mut inputs = Vec::new();
    let mut total = 0;
    for input in state.inputs.iter().filter(|input| matches(input, &query)) {
        if total >= offset && inputs.len() < limit {
            inputs.push(summary(input));
        }
        total += 1;
    }
    let next = offset.saturating_add(inputs.len());
    Ok(Page {
        inputs,
        total,
        next_offset: (next < total).then_some(next),
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(example = json!({"input":"preview"}))]
struct OneInput {
    input: Target,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(example = json!({"program":3,"timeoutMs":2000}), extend(
    "not" = json!({"propertyNames":{"enum":["switcher", "mix", "timeoutMs"]}}),
    "dependentSchemas" = json!({
        "mix":{"anyOf":[{"required":["program"]},{"required":["preview"]}]}
    })
))]
struct Wait {
    program: Option<Target>,
    preview: Option<Target>,
    /// Applies to Program and Preview only. Defaults to the main mix (1).
    mix: Option<MixNumber>,
    overlay: Option<OverlayCondition>,
    recording: Option<bool>,
    /// Overall streaming flag. It cannot confirm a particular destination.
    streaming: Option<bool>,
    external: Option<bool>,
    fullscreen: Option<bool>,
    fade_to_black: Option<bool>,
    /// Timeout in milliseconds, default 3000.
    #[schemars(range(min = 1, max = 30000))]
    timeout_ms: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OverlayCondition {
    channel: OverlayChannel,
    /// Omit for an empty channel.
    input: Option<Target>,
}

impl Wait {
    fn validate(&self) -> Result<Duration, String> {
        let timeout = self.timeout_ms.unwrap_or(3000);
        if !(1..=30000).contains(&timeout) {
            return Err("Use a timeoutMs between 1 and 30000.".into());
        }
        if self.program.is_none() && self.preview.is_none() {
            if self.mix.is_some() {
                return Err("mix requires a program or preview condition.".into());
            }
            if self.overlay.is_none()
                && self.recording.is_none()
                && self.streaming.is_none()
                && self.external.is_none()
                && self.fullscreen.is_none()
                && self.fade_to_black.is_none()
            {
                return Err("Specify at least one condition, e.g. program or streaming.".into());
            }
        }
        Ok(Duration::from_millis(timeout.into()))
    }

    fn satisfied(&self, state: &State) -> bool {
        let (program, preview) = match self.mix {
            None | Some(MixNumber::MAIN) => (state.program, state.preview),
            Some(number) => match state.mix(number) {
                Some(mix) => (mix.program, mix.preview),
                None => return false,
            },
        };
        let is =
            |target: &Target, number| target.find(state).is_some_and(|i| Some(i.number) == number);
        self.program.as_ref().is_none_or(|t| is(t, program))
            && self.preview.as_ref().is_none_or(|t| is(t, preview))
            && self.overlay.as_ref().is_none_or(|overlay| {
                state
                    .overlay(overlay.channel)
                    .is_some_and(|row| match &overlay.input {
                        Some(target) => is(target, row.input),
                        None => row.input.is_none(),
                    })
            })
            && self
                .recording
                .is_none_or(|value| state.recording == Some(value))
            && self
                .streaming
                .is_none_or(|value| state.streaming == Some(value))
            && self
                .external
                .is_none_or(|value| state.external == Some(value))
            && self
                .fullscreen
                .is_none_or(|value| state.fullscreen == Some(value))
            && self
                .fade_to_black
                .is_none_or(|value| state.fade_to_black == Some(value))
    }
}

async fn wait(client: Client, request: Wait, context: Context) -> Result<Status, String> {
    let timeout = request.validate()?;
    let read = async {
        tokio::select! {
            biased;
            () = context.ct.cancelled() => Err("Wait cancelled.".into()),
            result = client.wait_for_state(timeout, |state| request.satisfied(state)) => result.map(|state| status(&state)).map_err(error),
        }
    };
    // Backpressure on progress notifications must not extend the wait.
    let Some(token) = context.meta.get_progress_token() else {
        return read.await;
    };
    let progress = async {
        let start = tokio::time::Instant::now();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let progress =
                ProgressNotificationParam::new(token.clone(), start.elapsed().as_secs_f64())
                    .with_total(timeout.as_secs_f64())
                    .with_message("Waiting for vMix state");
            if context.peer.notify_progress(progress).await.is_err() {
                break;
            }
        }
    };
    tokio::pin!(read);
    tokio::select! {
        result = &mut read => result,
        () = progress => read.await,
    }
}

pub(super) fn error(error: Error) -> String {
    match error {
        Error::NotConnected => "No vMix connection. Check the configured TCP endpoint and wait for a connection before trying again.".into(),
        Error::WaitTimedOut { timeout, last, skipped } => {
            let observed = last.map_or_else(
                || "No valid snapshot was available.".to_owned(),
                |state| format!("Last switcher status was {}.", json!(status(&state))),
            );
            let skipped = skipped.map(|error| format!(" Last read failed. {error}")).unwrap_or_default();
            format!("Conditions were not observed within {timeout:?}. {observed}{skipped}")
        }
        Error::OutcomeUnknown(reason) => format!("The vMix read did not finish. {reason}."),
        Error::State(reason) => format!("Could not read the vMix state. {reason}"),
        other => other.to_string(),
    }
}
