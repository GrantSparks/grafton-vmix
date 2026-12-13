//! One immutable set of operator-chosen names for every MCP surface.
//! An omitted name is never a request to choose the first online switcher.

use std::{collections::BTreeMap, sync::Arc};

use rmcp::model::JsonObject;
use schemars::JsonSchema;
use serde::Serialize;

use crate::{Client, ConnectionId, ConnectionInfo};

/// Invalid names or an empty configuration in [`super::VmixServer::from_switchers`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum SwitcherError {
    /// No switcher was supplied.
    #[error("configure at least one vMix switcher")]
    Empty,
    /// Names are URI path segments. Use ASCII letters, digits, - and _,
    /// starting with a letter or digit.
    #[error(
        "invalid vMix switcher name {0:?}. Use ASCII letters, digits, - and _, starting with a letter or digit"
    )]
    InvalidName(String),
    /// Names must be unique within the server.
    #[error("duplicate vMix switcher name {0:?}")]
    DuplicateName(String),
}

#[derive(Clone)]
pub(super) struct Switchers(Arc<BTreeMap<String, Client>>);

impl Switchers {
    pub(super) fn single(client: Client) -> Self {
        Self(Arc::new(BTreeMap::from([("main".into(), client)])))
    }

    pub(super) fn new(
        clients: impl IntoIterator<Item = (impl Into<String>, Client)>,
    ) -> Result<Self, SwitcherError> {
        let mut entries = BTreeMap::new();
        for (name, client) in clients {
            let name = name.into();
            if !name.starts_with(|c: char| c.is_ascii_alphanumeric())
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Err(SwitcherError::InvalidName(name));
            }
            if entries.insert(name.clone(), client).is_some() {
                return Err(SwitcherError::DuplicateName(name));
            }
        }
        if entries.is_empty() {
            return Err(SwitcherError::Empty);
        }
        Ok(Self(Arc::new(entries)))
    }

    pub(super) fn required(&self) -> bool {
        self.0.len() > 1
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    pub(super) fn get(&self, name: &str) -> Option<&Client> {
        self.0.get(name)
    }

    pub(super) fn select(&self, name: Option<&str>) -> Result<(&str, &Client), String> {
        let selected = match name {
            Some(name) => self.0.get_key_value(name),
            None if !self.required() => self.0.first_key_value(),
            None => None,
        };
        selected
            .map(|(name, client)| (name.as_str(), client))
            .ok_or_else(|| {
                let names = self.names().collect::<Vec<_>>().join(", ");
                format!("Specify one configured switcher by name. Available switchers are {names}.")
            })
    }

    pub(super) fn extract(&self, args: &mut JsonObject) -> Result<(&str, &Client), String> {
        let value = args.remove("switcher");
        let name = value
            .as_ref()
            .map(|v| {
                v.as_str()
                    .ok_or("The switcher argument must be a name from vmix_switchers.")
            })
            .transpose()?;
        self.select(name)
    }

    pub(super) fn directory(&self) -> Directory {
        let switchers = self
            .0
            .iter()
            .map(|(name, client)| Entry {
                name: name.clone(),
                status: Connection::from(client.connection().as_ref()),
            })
            .collect();
        Directory { switchers }
    }
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Directory {
    switchers: Vec<Entry>,
}

#[derive(Serialize, JsonSchema)]
struct Entry {
    name: String,
    #[serde(flatten)]
    status: Connection,
}

#[derive(Serialize, JsonSchema)]
struct Connection {
    connected: bool,
    connection: Option<ConnectionId>,
    /// Version from the connection greeting, if available.
    version: Option<String>,
}

impl From<Option<&ConnectionInfo>> for Connection {
    fn from(info: Option<&ConnectionInfo>) -> Self {
        Self {
            connected: info.is_some(),
            connection: info.map(|c| c.connection),
            version: info.and_then(|c| c.version.clone()),
        }
    }
}

pub(super) fn connection(client: &Client) -> serde_json::Value {
    #[derive(Serialize)]
    struct Details<'a> {
        #[serde(flatten)]
        status: Connection,
        endpoint: Option<&'a crate::Endpoint>,
        peer: Option<std::net::SocketAddr>,
        local: Option<std::net::SocketAddr>,
    }
    let current = client.connection();
    let info = current.as_ref();
    serde_json::json!(Details {
        status: Connection::from(info),
        endpoint: info.map(|c| &c.endpoint),
        peer: info.map(|c| c.peer),
        local: info.map(|c| c.local),
    })
}
