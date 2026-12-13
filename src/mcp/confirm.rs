//! Optional, operator-facing confirmation of writes. A client can answer
//! its own elicitation, so this is never an authorization boundary.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use rmcp::{
    handler::server::tool::ToolCallContext,
    model::{
        ClientResult, ElicitRequest, ElicitRequestParams, ElicitResult, ElicitationAction,
        ElicitationSchema, InputRequest, InputRequests, InputRequiredResult, ProtocolVersion,
        ServerRequest, sha256_digest,
    },
};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{Client, ConnectionId, Error, Function};

use super::read;

const QUESTION: &str = "confirm";
const TIMEOUT: Duration = Duration::from_secs(120);
const MAX_PENDING: usize = 256;
const EXPIRED: &str = "Confirmation expired or no longer matches. Check live state first.";

// Only store a digest, never the raw shortcut parameters. Clones share the
// same table because HTTP can deliver the second round to a fresh handler.
#[derive(Clone, Default)]
pub(super) struct Confirmations(Arc<Mutex<HashMap<Uuid, Pending>>>);

struct Pending {
    digest: String,
    approval: Approval,
}

pub(super) struct Approval {
    connection: ConnectionId,
    deadline: Instant,
}

impl Approval {
    pub(super) fn validate(&self, connection: ConnectionId) -> Result<(), String> {
        if connection != self.connection || Instant::now() >= self.deadline {
            return Err(EXPIRED.into());
        }
        Ok(())
    }
}

pub(super) enum Decision {
    Approved(Approval),
    Ask(InputRequiredResult),
}

impl Confirmations {
    pub(super) async fn check<S>(
        &self,
        ctx: &ToolCallContext<'_, S>,
        name: &str,
        client: &Client,
        function: &Function,
    ) -> Result<Decision, String> {
        let context = &ctx.request_context;
        let form = context
            .client_capabilities()
            .and_then(|caps| caps.elicitation)
            .is_some_and(|caps| caps.form.is_some() || caps.url.is_none());
        let version = context.protocol_version();
        if !form || version < Some(ProtocolVersion::V_2025_06_18) {
            return Err(
                "This server requires confirmation. Use a client with MCP form elicitation.".into(),
            );
        }
        let connection = client
            .connection()
            .ok_or_else(|| read::error(Error::NotConnected))?
            .connection;
        let approval = Approval {
            connection,
            deadline: Instant::now() + TIMEOUT,
        };
        if version >= Some(ProtocolVersion::V_2026_07_28) {
            // The retry must ask for exactly the function that was shown.
            let digest = sha256_digest(format!("{name}\n{}\n{function}", ctx.name).as_bytes());
            if let Some(state) = &ctx.request_state {
                let id = Uuid::parse_str(state).map_err(|_| EXPIRED)?;
                let pending = self
                    .0
                    .lock()
                    .map_err(|_| EXPIRED)?
                    .remove(&id)
                    .ok_or(EXPIRED)?;
                pending.approval.validate(connection)?;
                if digest != pending.digest {
                    return Err(EXPIRED.into());
                }
                let response = ctx
                    .input_responses
                    .as_ref()
                    .and_then(|responses| responses.get(QUESTION))
                    .and_then(|value| serde_json::from_value(value.clone()).ok());
                return approved(response, pending.approval);
            }
            if ctx.input_responses.is_some() {
                return Err(EXPIRED.into());
            }
            let request = question(name, function)?;
            let id = Uuid::new_v4();
            let mut pending = self.0.lock().map_err(|_| EXPIRED)?;
            let now = Instant::now();
            pending.retain(|_, item| item.approval.deadline > now);
            if pending.len() >= MAX_PENDING {
                return Err(
                    "Too many pending confirmations. Wait for outstanding requests to finish."
                        .into(),
                );
            }
            pending.insert(id, Pending { digest, approval });
            let requests =
                InputRequests::from([(QUESTION.into(), InputRequest::Elicitation(request))]);
            return Ok(Decision::Ask(InputRequiredResult::new(
                Some(requests),
                Some(id.to_string()),
            )));
        }

        // Session-based clients answer a server request during tools/call.
        // Never reserve the vMix command queue while waiting on the operator.
        let request = ServerRequest::ElicitRequest(question(name, function)?);
        tokio::select! {
            biased;
            () = context.ct.cancelled() => Err("Confirmation cancelled.".into()),
            () = tokio::time::sleep_until(approval.deadline) => Err(EXPIRED.into()),
            result = context.peer.send_request(request) => match result {
                Ok(ClientResult::ElicitResult(response)) => approved(Some(response), approval),
                _ => Err("The client did not return a confirmation.".into()),
            }
        }
    }
}

fn question(name: &str, function: &Function) -> Result<ElicitRequest, String> {
    // Show the destination and operation. Leave arbitrary values, title
    // text and private paths in the client's original tool call.
    let input = function
        .params()
        .find(|(key, _)| key.eq_ignore_ascii_case("Input"))
        .map(|(_, value)| format!(" for input {value:?}"))
        .unwrap_or_default();
    let message = format!(
        "Send {:?}{input} to vMix switcher {name:?}? This can affect a live production. Review the tool arguments before approving.",
        function.name()
    );
    let requested_schema = ElicitationSchema::builder()
        .required_bool_property(QUESTION, |field| {
            field.title("Send this command").with_default(false)
        })
        .build()?;
    Ok(ElicitRequest::new(
        ElicitRequestParams::FormElicitationParams {
            meta: None,
            message,
            requested_schema,
        },
    ))
}

fn approved(result: Option<ElicitResult>, approval: Approval) -> Result<Decision, String> {
    if let Some(response) = result
        && response.action == ElicitationAction::Accept
        && response
            .content
            .as_ref()
            .and_then(|v| v.get(QUESTION))
            .and_then(|v| v.as_bool())
            == Some(true)
    {
        Ok(Decision::Approved(approval))
    } else {
        Err("The command was not confirmed. Nothing was sent.".into())
    }
}
