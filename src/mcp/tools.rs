//! The same routes serve the standalone handler and a host's own router.

use std::future::Future;

use rmcp::{
    ErrorData,
    handler::server::router::tool::{ToolRoute, ToolRouter},
    model::{CallToolResponse, CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations},
};
use schemars::{JsonSchema, generate::Contract};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    Client, Error, Function,
    gate::{self, Delivery, Disposition, Unsent},
    switcher::BusEffect,
};

use super::{
    Context, Control, Switchers, commands,
    confirm::{Approval, Decision},
    read, schema,
    switchers::Directory,
};

pub(super) fn router<S: rmcp::service::MaybeSend + 'static>(control: &Control) -> ToolRouter<S> {
    let mut router = ToolRouter::new();
    router.add_route(directory(&control.switchers));
    read::register(&mut router, &control.switchers);
    if control.access != super::Access::ReadOnly {
        commands::register(&mut router, control);
    }
    router
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Effect {
    Read,
    /// An explicit setting on this switcher.
    Set,
    /// May toggle or replace switcher state.
    Change,
    /// May affect files, devices or destinations outside the switcher.
    External,
}

fn definition<I: JsonSchema + 'static, O: JsonSchema + 'static>(
    name: &'static str,
    title: &'static str,
    description: &'static str,
    effect: Effect,
) -> Tool {
    Tool::new(
        name,
        description,
        schema::generate::<I>(Contract::Deserialize),
    )
    .with_title(title)
    .with_raw_output_schema(schema::generate::<O>(Contract::Serialize))
    .with_annotations(
        ToolAnnotations::new()
            .read_only(effect == Effect::Read)
            .destructive(effect != Effect::Read)
            .idempotent(matches!(effect, Effect::Read | Effect::Set))
            .open_world(effect == Effect::External),
    )
}

// The same flat argument appears on every switcher-specific tool. Include
// the actual choices in discovery and validate them again at execution time.
fn scoped(mut tool: Tool, switchers: &Switchers) -> Tool {
    let names: Vec<_> = switchers.names().collect();
    let schema = std::sync::Arc::make_mut(&mut tool.input_schema);
    schema.entry("properties").or_insert_with(|| json!({}))["switcher"] = json!({
        "type": "string", "enum": names,
        "description": "Configured switcher name from vmix_switchers."
    });
    if switchers.required() {
        if let Some(required) = schema
            .entry("required")
            .or_insert_with(|| json!([]))
            .as_array_mut()
        {
            required.push(json!("switcher"));
        }
        if let Some(Value::Array(examples)) = schema.get_mut("examples") {
            for example in examples {
                example["switcher"] = json!(names.first());
            }
        }
    }
    tool
}

fn parse<I: DeserializeOwned>(args: JsonObject) -> Result<I, String> {
    // Serde normally treats JSON null as omission, even on commands for
    // which omission selects a live default (for example a take of Preview).
    fn check(values: &JsonObject) -> Result<(), String> {
        for (key, value) in values {
            match value {
                Value::Null => return Err(format!("Supply a value for {key} or omit the field.")),
                Value::Object(fields) => check(fields)?,
                _ => {}
            }
        }
        Ok(())
    }
    check(&args)?;
    serde_json::from_value(Value::Object(args))
        .map_err(|error| format!("Invalid arguments. {error}"))
}

fn result(value: impl Serialize) -> Result<CallToolResult, ErrorData> {
    serde_json::to_value(value)
        .map(CallToolResult::structured)
        .map_err(|error| ErrorData::internal_error(error.to_string(), None))
}

fn directory<S: rmcp::service::MaybeSend + 'static>(switchers: &Switchers) -> ToolRoute<S> {
    let switchers = switchers.clone();
    let tool = definition::<read::Empty, Directory>(
        "vmix_switchers",
        "List switchers",
        "Discover configured names, connection status and versions without querying vMix. Supply switcher when more than one is listed.",
        Effect::Read,
    );
    ToolRoute::new_dyn(tool, move |ctx| {
        let response = match parse::<read::Empty>(ctx.arguments.unwrap_or_default()) {
            Ok(_) => result(switchers.directory()),
            Err(message) => Ok(failure(message)),
        };
        Box::pin(async move { response.map(Into::into) })
    })
}

fn failure(message: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}

#[derive(Serialize, JsonSchema)]
struct Observation<T> {
    switcher: String,
    #[serde(flatten)]
    value: T,
}

pub(super) fn read_tool<S, I, O, F, Fut>(
    switchers: &Switchers,
    name: &'static str,
    title: &'static str,
    description: &'static str,
    run: F,
) -> ToolRoute<S>
where
    S: rmcp::service::MaybeSend + 'static,
    I: DeserializeOwned + JsonSchema + Send + 'static,
    O: Serialize + JsonSchema + 'static,
    F: Fn(Client, I, Context) -> Fut + Copy + Send + Sync + 'static,
    Fut: Future<Output = Result<O, String>> + Send + 'static,
{
    let switchers = switchers.clone();
    let tool = definition::<I, Observation<O>>(name, title, description, Effect::Read);
    ToolRoute::new_dyn(scoped(tool, &switchers), move |ctx| {
        let switchers = switchers.clone();
        Box::pin(async move {
            let mut args = ctx.arguments.unwrap_or_default();
            let (name, client) = match switchers.extract(&mut args) {
                Ok(selected) => selected,
                Err(message) => return Ok(failure(message).into()),
            };
            let read = match parse(args) {
                Ok(args) => run(client.clone(), args, ctx.request_context).await,
                Err(message) => Err(message),
            };
            Ok(match read {
                Ok(value) => result(Observation {
                    switcher: name.to_owned(),
                    value,
                })?,
                Err(message) => failure(format!("Switcher {name}. {message}")),
            }
            .into())
        })
    })
}

pub(super) fn command<S, I>(
    control: &Control,
    name: &'static str,
    title: &'static str,
    description: &'static str,
    effect: Effect,
    build: fn(I) -> Result<Function, String>,
) -> ToolRoute<S>
where
    S: rmcp::service::MaybeSend + 'static,
    I: DeserializeOwned + JsonSchema + Send + 'static,
{
    let control = control.clone();
    let tool = definition::<I, Receipt>(name, title, description, effect);
    ToolRoute::new_dyn(scoped(tool, &control.switchers), move |mut ctx| {
        let control = control.clone();
        Box::pin(async move {
            let mut args = ctx.arguments.take().unwrap_or_default();
            let (switcher, client) = match control.switchers.extract(&mut args) {
                Ok(selected) => selected,
                Err(message) => return Receipt::unsent(None, message).response(),
            };
            let function = match parse(args).and_then(build) {
                Ok(function) => function,
                Err(message) => return Receipt::unsent(Some(switcher), message).response(),
            };
            let approval = if let Some(confirmations) = &control.confirmations {
                match confirmations.check(&ctx, switcher, client, &function).await {
                    Ok(Decision::Ask(request)) => return Ok(request.into()),
                    Ok(Decision::Approved(approval)) => Some(approval),
                    Err(message) => return Receipt::unsent(Some(switcher), message).response(),
                }
            } else {
                None
            };
            send(
                &control,
                switcher,
                client,
                function,
                ctx.request_context,
                approval,
            )
            .await
            .response()
        })
    })
}

// Do not echo arbitrary parameters. They may include private titles, paths
// or streaming settings. An acknowledgement is never evidence of an effect.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    switcher: Option<String>,
    function: Option<String>,
    disposition: Disposition,
    message: String,
    bus_effect: Option<BusEffect>,
}

impl Receipt {
    fn response(self) -> Result<CallToolResponse, ErrorData> {
        let mut response = result(&self)?;
        response.is_error = Some(self.disposition != Disposition::Acknowledged);
        Ok(response.into())
    }

    fn unsent(switcher: Option<&str>, message: String) -> Self {
        Self {
            switcher: switcher.map(str::to_owned),
            function: None,
            disposition: Disposition::Unsent,
            message,
            bus_effect: None,
        }
    }
}

async fn send(
    control: &Control,
    switcher: &str,
    client: &Client,
    function: Function,
    context: Context,
    approval: Option<Approval>,
) -> Receipt {
    let mut receipt = Receipt {
        switcher: Some(switcher.to_owned()),
        function: Some(function.name().to_owned()),
        disposition: Disposition::Unsent,
        message: String::new(),
        bus_effect: function.bus_effect(),
    };
    // A queued function outlives its waiting future. Check cancellation on
    // the I/O task too, including when the host drops this future.
    let cancelled = context.ct.child_token();
    let _cancel_on_drop = cancelled.clone().drop_guard();
    let check = control
        .guard
        .as_ref()
        .map(|guard| (guard.clone(), switcher.to_owned(), function.clone()));
    let gate = gate::from_fn(move |connection| {
        if cancelled.is_cancelled() {
            return Err("The request was cancelled before writing.".to_owned());
        }
        if let Some(approval) = &approval {
            approval.validate(connection)?;
        }
        if let Some((guard, name, function)) = &check {
            guard(name, connection, function)?;
        }
        Ok(())
    });
    let delivery = client.function_gated(function, gate).await;
    receipt.disposition = delivery.disposition();
    receipt.message = match delivery {
        Delivery::Acknowledged(reply) => format!(
            "vMix acknowledged the command ({reply}). Verify its effect with vmix_wait or a fresh read."
        ),
        Delivery::Unsent(Unsent::NotConnected) => read::error(Error::NotConnected),
        Delivery::Unsent(Unsent::ConnectionEnded) => Error::ConnectionEnded.to_string(),
        Delivery::Unsent(Unsent::Refused(reason)) => format!("Nothing sent. {reason}"),
        Delivery::Rejected(reason) => format!("vMix rejected the function. {reason}"),
        Delivery::OutcomeUnknown(reason) => {
            format!("The function may have run. {reason}. Check live state before any retry.")
        }
    };
    receipt
}
