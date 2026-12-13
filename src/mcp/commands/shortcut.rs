use std::collections::BTreeMap;

use rmcp::handler::server::router::tool::ToolRouter;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{Built, Control, Effect, Function, command};

pub(super) fn register<S: rmcp::service::MaybeSend + 'static>(
    router: &mut ToolRouter<S>,
    control: &Control,
) {
    router.add_route(command(
        control,
        "vmix_function",
        "Run a vMix shortcut",
        "Advanced. Send one vMix FUNCTION with literal parameters. Prefer dedicated tools. \
         Raw Mix and stream parameters count from 0. Even unknown names can be acknowledged.",
        Effect::External,
        function,
    ));
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(example = json!({"name":"SetText","params":{"Input":"3","Value":"A + B"}}))]
struct Shortcut {
    /// One function name, e.g. SetText. No FUNCTION prefix or query string.
    #[schemars(length(min = 1), regex(pattern = r"^[^\s?&=]+$"))]
    name: String,
    /// Literal strings, numbers or booleans. Use a list of key/value pairs for order or repeated keys.
    params: Option<Parameters>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Parameters {
    Named(#[schemars(extend("propertyNames" = json!({"pattern":r"\S"})))] BTreeMap<String, Value>),
    Ordered(Vec<Parameter>),
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Parameter {
    #[schemars(regex(pattern = r"\S"))]
    key: String,
    value: Value,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Value {
    Text(String),
    Number(serde_json::Number),
    Flag(bool),
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Text(text) => f.write_str(text),
            Self::Number(number) => number.fmt(f),
            Self::Flag(flag) => flag.fmt(f),
        }
    }
}

fn function(args: Shortcut) -> Built {
    if args.name.contains(['?', '&', '=']) {
        return Err("Use a single function name. Supply parameters in params.".into());
    }
    let mut function = Function::new(&args.name).map_err(|err| err.to_string())?;
    let parameters = match args.params {
        None => return Ok(function),
        Some(Parameters::Named(map)) => map
            .into_iter()
            .map(|(key, value)| Parameter { key, value })
            .collect(),
        Some(Parameters::Ordered(items)) => items,
    };
    for parameter in parameters {
        if parameter.key.trim().is_empty() {
            return Err("Each shortcut parameter needs a nonempty key.".into());
        }
        function = function.param(&parameter.key, parameter.value);
    }
    Ok(function)
}
