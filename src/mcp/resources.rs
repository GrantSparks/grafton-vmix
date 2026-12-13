//! Stable addresses for the live switcher. Keep the catalogue independent of
//! connection state so hosts can discover and bookmark resources offline.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use rmcp::{
    ErrorData,
    model::{
        CacheScope, CallToolResult, ContentBlock, ReadResourceResult, Resource, ResourceContents,
        ResourceTemplate,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Client;

use super::{
    Switchers,
    read::{Target, error},
    schema, views,
};

const JSON: &str = "application/json";
const XML: &str = "application/xml";
const TEXT: &str = "text/plain";

const DIRECTORY: &str = "vmix://switchers";
const PLACEHOLDER: &str = "{switcher}";

pub(super) fn uri(switcher: &str, path: &str) -> String {
    format!("{DIRECTORY}/{switcher}/{path}")
}

pub(super) fn input_uri(switcher: &str, selector: &str) -> String {
    // Preserve unreserved characters, including the hyphens in vMix keys.
    const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    let value = utf8_percent_encode(selector, COMPONENT);
    uri(switcher, &format!("inputs/{value}"))
}

fn split(uri: &str) -> Option<(&str, &str)> {
    uri.strip_prefix(DIRECTORY)?
        .strip_prefix('/')?
        .split_once('/')
}

pub(super) fn resolve<'a, 'b>(
    switchers: &'a Switchers,
    uri: &'b str,
) -> Option<(&'b str, &'a Client, &'b str)> {
    let (name, path) = split(uri)?;
    Some((name, switchers.get(name)?, path))
}

pub(super) fn template_path(uri: &str) -> Option<&str> {
    let (name, path) = split(uri)?;
    (name == PLACEHOLDER).then_some(path)
}

pub(super) const CONNECTION: &str = "connection";
pub(super) const STATUS: &str = "status";
pub(super) const TALLY: &str = "tally";
pub(super) const INPUT: &str = "inputs/{input}";
pub(super) const ACTIVATOR: &str = "activators/{name}";
pub(super) const XML_TEXT: &str = "xmltext/{path}";

// Tool requests and resource URIs resolve to the same typed query. The
// section also tags the reply without echoing arguments like XML paths.
#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "section", rename_all = "camelCase", deny_unknown_fields)]
#[schemars(transform = schema::section, example = json!({"section":"xmlText","path":"vmix/inputs/input[1]/@title"}))]
pub(super) enum Query {
    Connection {},
    Version {},
    Status {},
    Inputs {},
    Audio {},
    Outputs {},
    Overlays {},
    Transitions {},
    Mixes {},
    Dynamic {},
    Tally {},
    State {},
    Xml {},
    XmlText {
        /// A single XMLTEXT path, e.g. vmix/inputs/input[1]/@title.
        #[serde(skip_serializing)]
        #[schemars(regex(pattern = r"^[^\r\n]*\S[^\r\n]*$"))]
        path: String,
    },
    Activator {
        /// ACTS name, e.g. InputPreview, Input or Overlay1.
        #[serde(skip_serializing)]
        #[schemars(regex(pattern = r"^\S+$"))]
        name: String,
    },
}

#[derive(Serialize, JsonSchema)]
pub(super) struct QueryResult {
    #[serde(flatten)]
    query: Query,
    /// Text for version, XML and XMLTEXT. Other sections return JSON.
    value: Value,
}

impl Query {
    fn from_path(path: &str) -> Option<Self> {
        if let Some(entry) = entry(path) {
            Some(entry.1.clone())
        } else if let Some(name) = activator_name(path) {
            Some(Self::Activator { name })
        } else {
            let path = argument(path, XML_TEXT).filter(|p| !p.trim().is_empty())?;
            Some(Self::XmlText { path })
        }
    }

    fn mime_type(&self) -> &'static str {
        match self {
            Self::Xml {} => XML,
            Self::Version {} | Self::XmlText { .. } => TEXT,
            _ => JSON,
        }
    }

    pub(super) async fn run(self, client: &Client) -> Result<QueryResult, String> {
        // Only sections that need XML poll this future.
        let state = async { client.state().await.map_err(error) };
        let value = match &self {
            Self::Connection {} => super::switchers::connection(client),
            Self::Version {} => Value::String(client.version().await.map_err(error)?),
            Self::Xml {} => Value::String(client.xml().await.map_err(error)?),
            Self::Tally {} => json!(views::tally(&client.tally().await.map_err(error)?)),
            Self::XmlText { path } => {
                if path.trim().is_empty() {
                    return Err("Supply a path such as vmix/active.".into());
                }
                Value::String(client.xml_text(path).await.map_err(error)?)
            }
            Self::Activator { name } => {
                let value = client.activator(name).await.map_err(error)?;
                json!({ "name": value.name(), "input": value.input(), "value": value.value() })
            }
            Self::Status {} => json!(views::status(&state.await?)),
            Self::Inputs {} => json!(
                state
                    .await?
                    .inputs
                    .iter()
                    .map(views::summary)
                    .collect::<Vec<_>>()
            ),
            Self::Audio {} => views::audio(&state.await?.audio),
            Self::Outputs {} => json!(
                state
                    .await?
                    .outputs
                    .iter()
                    .map(views::output)
                    .collect::<Vec<_>>()
            ),
            Self::Overlays {} => json!(views::overlays(&state.await?).collect::<Vec<_>>()),
            Self::Transitions {} => json!(
                state
                    .await?
                    .transitions
                    .iter()
                    .map(views::transition)
                    .collect::<Vec<_>>()
            ),
            Self::Mixes {} => json!(views::mixes(&state.await?)),
            Self::Dynamic {} => json!(state.await?.dynamic),
            Self::State {} => json!(state.await?),
        };
        Ok(QueryResult { query: self, value })
    }
}

type Entry = (&'static str, Query, &'static str, &'static str);
const CATALOGUE: &[Entry] = &[
    (
        STATUS,
        Query::Status {},
        "Switcher status",
        "Program, Preview, overlays, mixes and production flags. Subscribe for tally and activator change hints.",
    ),
    (
        CONNECTION,
        Query::Connection {},
        "Connection",
        "TCP connection details, also available offline. Supports subscription.",
    ),
    (
        TALLY,
        Query::Tally {},
        "Live tally",
        "On-air and Preview input numbers from TALLY. Supports subscription.",
    ),
    (
        "inputs",
        Query::Inputs {},
        "Input list",
        "Input numbers, stable keys, titles, kinds and audio levels.",
    ),
    (
        "audio",
        Query::Audio {},
        "Audio mixer",
        "Master, headphones and auxiliary buses. Levels are fader positions from 0 to 100.",
    ),
    (
        "outputs",
        Query::Outputs {},
        "Output routes",
        "Current sources and NDI flags.",
    ),
    (
        "overlays",
        Query::Overlays {},
        "Overlay channels",
        "All channels, including inactive channels.",
    ),
    (
        "transitions",
        Query::Transitions {},
        "Transition buttons",
        "Configured effects and durations in milliseconds.",
    ),
    (
        "mixes",
        Query::Mixes {},
        "Additional mixes",
        "Program and Preview for mixes other than the main mix.",
    ),
    (
        "dynamic",
        Query::Dynamic {},
        "Dynamic inputs and values",
        "Current shortcut variables.",
    ),
    (
        "version",
        Query::Version {},
        "vMix version",
        "Live reply to VERSION.",
    ),
    (
        "state",
        Query::State {},
        "Full switcher state",
        "Complete parsed state. May be large and contain private data.",
    ),
    (
        "xml",
        Query::Xml {},
        "Raw state XML",
        "Original XML document, including unmodelled attributes and paths.",
    ),
];

fn entry(path: &str) -> Option<&'static Entry> {
    CATALOGUE.iter().find(|entry| entry.0 == path)
}

pub(super) fn list(switchers: &Switchers) -> Vec<Resource> {
    let directory = Resource::new(DIRECTORY, "vMix switchers")
        .with_description("Configured names, connection status and versions. Available offline.")
        .with_mime_type(JSON);
    std::iter::once(directory)
        .chain(
            switchers
                .names()
                .flat_map(|switcher| CATALOGUE.iter().map(move |entry| resource(switcher, entry))),
        )
        .collect()
}

fn resource(switcher: &str, (path, section, name, description): &Entry) -> Resource {
    Resource::new(uri(switcher, path), format!("{switcher} · {name}"))
        .with_description(*description)
        .with_mime_type(section.mime_type())
}

// Only the full handler serves resources. A tool-only router must not send
// links to URIs its host may not implement. Leave the text fallback first.
pub(super) fn add_links(tool: &str, result: &mut CallToolResult) {
    let Some(data) = &result.structured_content else {
        return;
    };
    let mut link = |switcher: &str, path: &str| {
        if let Some(entry) = entry(path) {
            result
                .content
                .push(ContentBlock::resource_link(resource(switcher, entry)));
        }
    };
    if tool == "vmix_switchers" {
        if let Some(entries) = data["switchers"].as_array() {
            for name in entries.iter().filter_map(|item| item["name"].as_str()) {
                link(name, STATUS);
            }
        }
        return;
    }
    let Some(name) = data["switcher"].as_str() else {
        return;
    };
    match tool {
        "vmix_status" => link(name, TALLY),
        "vmix_inputs" | "vmix_manage_input" | "vmix_audio" | "vmix_playback" | "vmix_title"
        | "vmix_countdown" | "vmix_ptz" => link(name, "inputs"),
        "vmix_query" => {
            // Only link fixed resource paths. Keep arbitrary XML paths and
            // other user-supplied arguments out of URIs in the transcript.
            if let Some(path) = data["section"].as_str() {
                link(name, path);
            }
        }
        "vmix_input" => {
            if let Some(key) = data["input"]["key"].as_str().filter(|s| !s.is_empty()) {
                let target = input_uri(name, key);
                let title = format!("{name} · Input {}", data["input"]["number"]);
                result.content.push(ContentBlock::resource_link(
                    Resource::new(target, title).with_mime_type(JSON),
                ));
            }
        }
        "vmix_bus" => link(name, "audio"),
        "vmix_route_output" => link(name, "outputs"),
        "vmix_overlay" => link(name, "overlays"),
        "vmix_tally" | "vmix_wait" => link(name, STATUS),
        _ if data.get("disposition").is_some() => link(name, STATUS),
        _ => {}
    }
}

pub(super) fn templates() -> Vec<ResourceTemplate> {
    [
        (
            INPUT,
            "Input details",
            "Input number, key, exact title, program or preview. Includes audio and title fields.",
            JSON,
        ),
        (
            ACTIVATOR,
            "Activator",
            "Current ACTS value by name, e.g. InputPreview. Supports subscription.",
            JSON,
        ),
        (
            XML_TEXT,
            "XML value",
            "One XMLTEXT path encoded as a URI component, e.g. vmix%2Factive.",
            TEXT,
        ),
    ]
    .into_iter()
    .map(|(path, name, description, mime)| {
        ResourceTemplate::new(uri(PLACEHOLDER, path), name)
            .with_description(description)
            .with_mime_type(mime)
    })
    .collect()
}

// A template argument is one percent-encoded path segment. Decode once,
// preserving literal plus signs and refusing incomplete escapes.
fn argument(uri: &str, template: &str) -> Option<String> {
    let (prefix, _) = template.split_once('{')?;
    let value = uri.strip_prefix(prefix)?;
    if value.is_empty() || value.contains(['/', '?', '#']) {
        return None;
    }
    let mut bytes = value.bytes();
    while bytes.any(|b| b == b'%') {
        for _ in 0..2 {
            if !bytes.next().is_some_and(|b| b.is_ascii_hexdigit()) {
                return None;
            }
        }
    }
    let text = percent_decode_str(value).decode_utf8().ok()?;
    (!text.chars().any(char::is_control)).then(|| text.into_owned())
}

pub(super) fn missing(uri: &str) -> ErrorData {
    ErrorData::resource_not_found(
        "Unknown vMix resource. Check the URI and current input list.",
        Some(json!({"uri": uri})),
    )
}

pub(super) fn unavailable(message: String) -> ErrorData {
    ErrorData::internal_error(message, None)
}

pub(super) async fn snapshot(client: &Client) -> Result<crate::State, ErrorData> {
    client.state().await.map_err(error).map_err(unavailable)
}

pub(super) async fn read(
    switchers: &Switchers,
    uri: &str,
) -> Result<ReadResourceResult, ErrorData> {
    let (text, mime) = if uri == DIRECTORY {
        (json!(switchers.directory()).to_string(), JSON)
    } else {
        let (_, client, path) = resolve(switchers, uri).ok_or_else(|| missing(uri))?;
        if let Some(query) = Query::from_path(path) {
            let mime = query.mime_type();
            let reply = query.run(client).await.map_err(unavailable)?;
            let text = match reply.value {
                Value::String(text) => text,
                data => data.to_string(),
            };
            (text, mime)
        } else if let Some(input) = argument(path, INPUT) {
            let target = Target::parse(&input).map_err(|_| missing(uri))?;
            let state = snapshot(client).await?;
            let detail = views::detail(target.resolve(&state).map_err(|_| missing(uri))?);
            (json!(detail).to_string(), JSON)
        } else {
            return Err(missing(uri));
        }
    };
    Ok(
        ReadResourceResult::new(vec![ResourceContents::text(text, uri).with_mime_type(mime)])
            .with_ttl_ms(0)
            .with_cache_scope(CacheScope::Private),
    )
}

pub(super) fn activator_name(uri: &str) -> Option<String> {
    argument(uri, ACTIVATOR).filter(|name| crate::command_text::token(name).is_ok())
}
