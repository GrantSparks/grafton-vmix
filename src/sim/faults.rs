//! Protocol faults a test injects: as a connection is accepted, server-wide,
//! or for one connection.

use std::{
    collections::{BTreeMap, VecDeque},
    time::Duration,
};

use super::records::SimConnectionId;

/// Faults applied to each connection as it is accepted, before it reads a
/// command. The default injects none.
///
/// [`SimServer::update_accept_faults`](super::SimServer::update_accept_faults)
/// changes them for every connection accepted afterwards. The delay runs on
/// the wall clock, even with [`ClockMode::Manual`](super::ClockMode::Manual).
///
/// ```
/// use grafton_vmix::sim::{AcceptFaults, Banner};
///
/// let mut faults = AcceptFaults::default();
/// faults.banner = Banner::Custom(b"HELLO\r\n".to_vec());
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct AcceptFaults {
    /// What the connection receives as its greeting.
    pub banner: Banner,
    /// Wait this long before sending the banner; zero by default.
    #[cfg_attr(feature = "serde", serde(with = "super::millis"))]
    #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
    pub banner_delay: Duration,
    /// Close each connection as soon as it is accepted, before the banner.
    /// The client's connect succeeds, and its first read sees end of file.
    pub close_on_accept: bool,
}

/// What a connection receives as its greeting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum Banner {
    /// `VERSION OK 29.0.0.47\r\n`, as vMix sends. The default.
    #[default]
    Standard,
    /// These bytes instead, written as given.
    Custom(Vec<u8>),
    /// Nothing: the first bytes the client reads are a reply.
    Omitted,
}

/// Faults injected into the commands of a connection; the default injects
/// none. Standing faults apply to every command until they are changed.
/// One-shot faults, each named for the `next` command it applies to, apply
/// once and are then removed from the set the connection uses.
///
/// - Standing: [`tally_reply`](Self::tally_reply),
///   [`reply_delay`](Self::reply_delay),
///   [`close_after_commands`](Self::close_after_commands),
///   [`xml_delay`](Self::xml_delay), [`split_write_at`](Self::split_write_at)
///   and [`xml_body_limit`](Self::xml_body_limit).
/// - One-shot: [`next_function_error`](Self::next_function_error),
///   [`ignore_next_function_named`](Self::ignore_next_function_named),
///   [`drop_next_function_reply`](Self::drop_next_function_reply),
///   [`drop_next_function_reply_named`](Self::drop_next_function_reply_named)
///   and [`next_raw_replies`](Self::next_raw_replies), whose replies are used
///   one each.
///
/// A connection uses its own set when
/// [`SimServer::update_connection_faults`](super::SimServer::update_connection_faults)
/// or
/// [`SimServer::update_next_connection_faults`](super::SimServer::update_next_connection_faults)
/// gave it one, and otherwise the server-wide set
/// [`SimServer::update_faults`](super::SimServer::update_faults) changes. It
/// reads the set before each command, and a one-shot fault that fires is
/// removed from that set.
///
/// ```
/// use std::time::Duration;
///
/// use grafton_vmix::sim::SimServer;
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), grafton_vmix::sim::StartError> {
/// let sim = SimServer::start().await?;
/// sim.update_faults(|faults| faults.reply_delay = Duration::from_millis(200))
///     .await;
/// // Arm a one-shot error; the reply delay stands.
/// sim.update_faults(|faults| faults.next_function_error = Some("Invalid Parameters.".into()))
///     .await;
/// # Ok(())
/// # }
/// ```
///
/// A raw reply stands in for its command, so a FUNCTION it replaces uses
/// none of the FUNCTION faults. Of the others, `next_function_error` is
/// checked before `ignore_next_function_named`. Both reply-drop faults apply
/// to whichever reply results, and both are removed if they match the same
/// FUNCTION.
///
/// Faults change replies. A hold instead pauses one until it is released:
/// [`SimServer::hold_next_function`](super::SimServer::hold_next_function),
/// [`SimServer::hold_next_function_reply`](super::SimServer::hold_next_function_reply)
/// and [`SimServer::hold_next_xml_reply`](super::SimServer::hold_next_xml_reply)
/// return the [`Hold`](super::Hold) that releases it.
///
/// Delays run on the wall clock, even with
/// [`ClockMode::Manual`](super::ClockMode::Manual): they hold back bytes on
/// the wire, not the simulated switcher.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Faults {
    /// Reply to every `TALLY` with `TALLY OK <value>`, written verbatim even
    /// when it is not tally digits, instead of the computed tally. The tally
    /// line after `SUBSCRIBE TALLY` and pushes are unaffected:
    /// [`SimServer::inject_event`](super::SimServer::inject_event) sends any
    /// push. Standing.
    pub tally_reply: Option<String>,
    /// Wait this long before replying to each command. Standing.
    #[cfg_attr(feature = "serde", serde(with = "super::millis"))]
    #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
    pub reply_delay: Duration,
    /// Close the connection when a command arrives after this many on it.
    /// Standing.
    pub close_after_commands: Option<usize>,
    /// Wait this long before replying to `XML`, after any
    /// [`reply_delay`](Self::reply_delay). Standing.
    #[cfg_attr(feature = "serde", serde(with = "super::millis"))]
    #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
    pub xml_delay: Duration,
    /// Send each write in two parts, split at this byte offset. Standing.
    pub split_write_at: Option<usize>,
    /// Send only this many bytes of an `XML` reply's body, then close the
    /// connection. Standing.
    pub xml_body_limit: Option<usize>,
    /// Reply to the next FUNCTION with `FUNCTION ER <message>` instead of
    /// performing it. One-shot.
    pub next_function_error: Option<String>,
    /// Acknowledge the next FUNCTION with this name with
    /// `FUNCTION OK Completed`, the reply vMix gives a function it accepts,
    /// and perform nothing: no effect, no push, and nothing listed by
    /// [`SimServer::uncharacterised`](super::SimServer::uncharacterised).
    /// The command is still recorded. The name is the word after
    /// `FUNCTION`, matched exactly, case included, as the simulator matches
    /// the functions it models. One-shot: FUNCTIONs with other names pass
    /// through and leave it in place.
    pub ignore_next_function_named: Option<String>,
    /// Perform the next FUNCTION as usual, then close the connection
    /// instead of writing its reply. It models a connection lost after vMix
    /// ran the function: the command and its effects are recorded, and the
    /// effects apply at their usual times as if the reply had been sent.
    /// One-shot.
    pub drop_next_function_reply: bool,
    /// Close the connection instead of replying to the next FUNCTION with
    /// this name, with the same timing and recorded effects as
    /// [`drop_next_function_reply`](Self::drop_next_function_reply).
    /// The name is matched exactly, case included. One-shot: other commands
    /// leave it armed.
    pub drop_next_function_reply_named: Option<String>,
    /// Exact replies, sent in order instead of the replies to the next
    /// commands, each used once. A raw reply replaces the reply and the
    /// command is not performed: a FUNCTION changes nothing, a subscription
    /// is not made, and `QUIT` does not close the connection. Pushes due
    /// before the reply still precede it. One-shot, one reply per command.
    #[cfg_attr(feature = "ts-rs", ts(as = "Vec<Vec<u8>>"))]
    pub next_raw_replies: VecDeque<Vec<u8>>,
}

/// The faults in force.
#[derive(Default)]
pub(super) struct FaultTable {
    /// Faults for connections accepted from now on.
    pub(super) accept: AcceptFaults,
    /// Faults for every connection without its own.
    pub(super) server: Faults,
    /// Faults for single open connections.
    pub(super) connections: BTreeMap<SimConnectionId, Faults>,
    /// Faults for the next connection accepted, as its own.
    pub(super) next_connection: Option<Faults>,
}

impl FaultTable {
    /// Give connection `id`, just accepted, the faults set for the next
    /// connection, if any, as its own.
    pub(super) fn accepted(&mut self, id: SimConnectionId) {
        if let Some(faults) = self.next_connection.take() {
            self.connections.insert(id, faults);
        }
    }

    /// The faults connection `id` uses: its own, or the server-wide ones.
    pub(super) fn of(&self, id: SimConnectionId) -> &Faults {
        self.connections.get(&id).unwrap_or(&self.server)
    }

    /// The faults connection `id` uses, to take a one-shot fault from.
    pub(super) fn of_mut(&mut self, id: SimConnectionId) -> &mut Faults {
        match self.connections.get_mut(&id) {
            Some(faults) => faults,
            None => &mut self.server,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_uses_its_own_faults_or_the_servers() {
        let first = SimConnectionId::FIRST;
        let second = first.next();
        let mut table = FaultTable::default();
        table.server.reply_delay = Duration::from_millis(5);
        table.connections.insert(
            second,
            Faults {
                next_function_error: Some("own".into()),
                ..Faults::default()
            },
        );
        assert_eq!(table.of(first).reply_delay, Duration::from_millis(5));
        assert_eq!(table.of(second).reply_delay, Duration::ZERO);
        assert_eq!(
            table.of_mut(second).next_function_error.take().as_deref(),
            Some("own")
        );
        assert_eq!(table.of(second).next_function_error, None);
        assert_eq!(table.of_mut(first).next_function_error.take(), None);
    }

    #[test]
    fn next_connection_faults_go_to_one_accepted_connection() {
        let first = SimConnectionId::FIRST;
        let second = first.next();
        let mut table = FaultTable::default();
        table.server.reply_delay = Duration::from_millis(5);
        table.next_connection = Some(Faults {
            tally_reply: Some("next".into()),
            ..Faults::default()
        });
        table.accepted(first);
        table.accepted(second);
        assert_eq!(table.of(first).tally_reply.as_deref(), Some("next"));
        assert_eq!(table.of(first).reply_delay, Duration::ZERO);
        assert_eq!(table.of(second).tally_reply, None);
        assert_eq!(table.of(second).reply_delay, Duration::from_millis(5));
        assert!(table.next_connection.is_none());
    }
}
