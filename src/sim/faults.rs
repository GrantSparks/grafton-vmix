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
/// [`SimServer::set_connect_faults`](super::SimServer::set_connect_faults)
/// sets them for every connection accepted afterwards. The delay runs on the
/// wall clock, even with [`ClockMode::Manual`](super::ClockMode::Manual).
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

/// Faults for the commands of a connection. The default injects none: start
/// from [`Faults::default()`] and set the fields to inject.
///
/// ```
/// use std::time::Duration;
///
/// use grafton_vmix::sim::Faults;
///
/// let mut faults = Faults::default();
/// faults.reply_delay = Duration::from_millis(200);
/// faults.next_function_error = Some("Invalid Parameters.".to_owned());
/// ```
///
/// A connection uses its own faults when
/// [`SimServer::set_connection_faults`](super::SimServer::set_connection_faults)
/// or [`SimServer::set_next_connection_faults`](super::SimServer::set_next_connection_faults)
/// gave it some, and otherwise the server-wide faults of
/// [`SimServer::set_faults`](super::SimServer::set_faults). It reads them
/// before each command. The one-shot faults,
/// [`next_function_error`](Self::next_function_error),
/// [`ignore_function_named`](Self::ignore_function_named),
/// [`drop_next_function_reply`](Self::drop_next_function_reply),
/// [`drop_function_reply_named`](Self::drop_function_reply_named) and
/// [`raw_replies`](Self::raw_replies), are taken from the faults it uses when
/// they are used.
///
/// A raw reply stands in for its command, so a FUNCTION it replaces uses
/// none of the FUNCTION faults. Of the others, `next_function_error` is
/// checked before `ignore_function_named`. Both reply-drop faults apply to
/// whichever reply results, and both are consumed if they match the same
/// FUNCTION.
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
    pub ignore_function_named: Option<String>,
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
    pub drop_function_reply_named: Option<String>,
    /// Reply to every `TALLY` with `TALLY OK <value>`, written verbatim even
    /// when it is not tally digits, instead of the computed tally. The tally
    /// line after `SUBSCRIBE TALLY` and pushes are unaffected:
    /// [`SimServer::inject_event`](super::SimServer::inject_event) sends any
    /// push.
    pub tally_reply: Option<String>,
    /// Exact replies, sent in order instead of the replies to the next
    /// commands, each used once. A raw reply replaces the reply and the
    /// command is not performed: a FUNCTION changes nothing, a subscription
    /// is not made, and `QUIT` does not close the connection. Pushes due
    /// before the reply still precede it.
    #[cfg_attr(feature = "ts-rs", ts(as = "Vec<Vec<u8>>"))]
    pub raw_replies: VecDeque<Vec<u8>>,
    /// Wait this long before replying to each command.
    #[cfg_attr(feature = "serde", serde(with = "super::millis"))]
    #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
    pub reply_delay: Duration,
    /// Close the connection when a command arrives after this many.
    pub close_after_commands: Option<usize>,
    /// Wait this long before replying to `XML`, after any
    /// [`reply_delay`](Self::reply_delay).
    #[cfg_attr(feature = "serde", serde(with = "super::millis"))]
    #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
    pub xml_delay: Duration,
    /// Send each write in two parts, split at this byte offset.
    pub split_write_at: Option<usize>,
    /// Send only this many bytes of an `XML` reply's body, then close the
    /// connection.
    pub xml_body_limit: Option<usize>,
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
