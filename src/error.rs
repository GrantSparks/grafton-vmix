//! Errors from [`Client`](crate::Client).

use std::convert::Infallible;
use std::io;
use std::time::Duration;

use crate::activator::ActivatorError;
use crate::client::DisconnectReason;
use crate::command_text::TextFault;
use crate::endpoint::{Endpoint, EndpointError};
use crate::gate::Disposition;
use crate::state::{State, StateError};
use crate::tally::TallyError;

/// An error from a [`Client`](crate::Client) operation.
///
/// Errors that end the connection say so; the others leave it open.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The client has no connection. Commands are never queued for a later
    /// connection, so nothing was sent.
    #[error("not connected to vMix")]
    NotConnected,

    /// Opening a connection failed.
    #[error(transparent)]
    Connect(#[from] ConnectError),

    /// A later [`Client::connect`](crate::Client::connect) or
    /// [`Client::disconnect`](crate::Client::disconnect) took effect before
    /// this `connect` installed its connection. This call changed nothing.
    #[error("a later connect or disconnect took effect first")]
    Superseded,

    /// vMix answered `ER`. The connection stays open.
    #[error("vMix rejected the command: {0}")]
    Rejected(String),

    /// The connection ended while the command ran: after it was written, or
    /// while it may have been. The reason says why the connection ended. For
    /// a function, vMix may or may not have run it.
    #[error("the connection ended before the command outcome was known")]
    OutcomeUnknown(#[source] DisconnectReason),

    /// The connection ended before the command was written.
    #[error("the connection ended before the command was sent")]
    ConnectionEnded,

    /// A command argument cannot be sent, so nothing was sent.
    #[error(transparent)]
    Argument(#[from] ArgumentError),

    /// An endpoint is invalid.
    #[error(transparent)]
    Endpoint(#[from] EndpointError),

    /// The reply failed to parse as a state document. The connection stays open.
    #[error("invalid state document")]
    State(#[from] StateError),

    /// [`Client::wait_for_state`](crate::Client::wait_for_state) read no
    /// state its predicate accepted within its timeout. The connection stays
    /// open.
    #[error("no vMix state satisfied the predicate within {timeout:?}")]
    WaitTimedOut {
        /// The timeout that passed, as the caller gave it.
        timeout: Duration,
        /// The latest valid state read before the deadline, if any.
        last: Option<Box<State>>,
        /// Why the most recent completed read was skipped, if it was.
        skipped: Option<Box<Error>>,
    },

    /// A tally reply has invalid digits. The connection stays open.
    #[error("invalid tally reply")]
    Tally(#[from] TallyError),

    /// An activator reply is malformed. The connection stays open.
    #[error("invalid activator reply")]
    Activator(#[from] ActivatorError),
}

impl Error {
    /// The command's disposition when the error describes its delivery.
    ///
    /// [`Disposition::Unsent`] means the command can be sent again without
    /// repeating a command that vMix might already have run.
    #[must_use]
    pub fn disposition(&self) -> Option<Disposition> {
        match self {
            Self::NotConnected | Self::ConnectionEnded | Self::Argument(_) => {
                Some(Disposition::Unsent)
            }
            Self::Rejected(_) => Some(Disposition::Rejected),
            Self::OutcomeUnknown(_) => Some(Disposition::OutcomeUnknown),
            Self::Connect(_)
            | Self::Superseded
            | Self::Endpoint(_)
            | Self::State(_)
            | Self::WaitTimedOut { .. }
            | Self::Tally(_)
            | Self::Activator(_) => None,
        }
    }
}

/// Why a client command refused one of its arguments before sending
/// anything, such as an `XMLTEXT` path or an activator name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ArgumentError {
    /// The argument contains CR or LF, which would end the command line
    /// early.
    #[error("{argument} must not contain CR or LF")]
    LineBreak {
        /// The argument at fault, such as `"XMLTEXT path"`.
        argument: &'static str,
    },
    /// The argument must be one non-empty token without white space.
    #[error("{argument} must be one non-empty token without white space")]
    NotSingleToken {
        /// The argument at fault, such as `"activator name"`.
        argument: &'static str,
    },
}

impl ArgumentError {
    /// The error for `argument` with this fault.
    pub(crate) fn new(argument: &'static str, fault: TextFault) -> Self {
        match fault {
            TextFault::LineBreak => Self::LineBreak { argument },
            TextFault::NotSingleToken => Self::NotSingleToken { argument },
        }
    }
}

/// Lets [`Client::connect`](crate::Client::connect) take an [`Endpoint`] or
/// `&Endpoint`, whose conversion cannot fail.
impl From<Infallible> for Error {
    fn from(never: Infallible) -> Self {
        match never {}
    }
}

/// Why opening a connection failed.
///
/// Its JSON writes an I/O error as [`Event`](crate::client::Event)
/// describes.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(
    feature = "serde",
    serde(rename_all = "camelCase", rename_all_fields = "camelCase")
)]
#[non_exhaustive]
pub enum ConnectError {
    /// The TCP connection could not be opened, or it failed or was closed
    /// before the greeting step finished.
    #[error("could not connect to {endpoint}")]
    Failed {
        /// Where the connection was attempted.
        endpoint: Endpoint,
        /// Why it failed.
        #[source]
        #[cfg_attr(feature = "serde", serde(with = "io_json"))]
        #[cfg_attr(feature = "schemars", schemars(with = "io_json::IoError"))]
        #[cfg_attr(feature = "ts-rs", ts(type = "{ kind: string, message: string }"))]
        source: io::Error,
    },

    /// Opening the TCP connection did not finish within the connect timeout.
    #[error("connecting to {endpoint} timed out after {timeout:?}")]
    TimedOut {
        /// Where the connection was attempted.
        endpoint: Endpoint,
        /// The [connect timeout](crate::ClientBuilder::connect_timeout).
        #[cfg_attr(feature = "serde", serde(with = "crate::millis"))]
        #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
        #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
        timeout: Duration,
    },
}

/// Why an open connection failed, carried by
/// [`DisconnectReason::Failed`].
///
/// Its JSON writes an I/O error as [`Event`](crate::client::Event)
/// describes.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(
    feature = "serde",
    serde(rename_all = "camelCase", rename_all_fields = "camelCase")
)]
#[non_exhaustive]
pub enum ConnectionError {
    /// Writing a command failed.
    #[error("writing a command failed")]
    WriteFailed(
        #[source]
        #[cfg_attr(feature = "serde", serde(with = "io_json"))]
        #[cfg_attr(feature = "schemars", schemars(with = "io_json::IoError"))]
        #[cfg_attr(feature = "ts-rs", ts(type = "{ kind: string, message: string }"))]
        io::Error,
    ),

    /// Writing a command did not finish within the command timeout.
    #[error("writing a command did not finish within {timeout:?}")]
    WriteTimedOut {
        /// The [command timeout](crate::ClientBuilder::command_timeout)
        /// that passed.
        #[cfg_attr(feature = "serde", serde(with = "crate::millis"))]
        #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
        #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
        timeout: Duration,
    },

    /// Reading from the socket failed.
    #[error("reading from vMix failed")]
    ReadFailed(
        #[source]
        #[cfg_attr(feature = "serde", serde(with = "io_json"))]
        #[cfg_attr(feature = "schemars", schemars(with = "io_json::IoError"))]
        #[cfg_attr(feature = "ts-rs", ts(type = "{ kind: string, message: string }"))]
        io::Error,
    ),

    /// No reply arrived within the command timeout.
    #[error("no reply within {timeout:?}")]
    ReplyTimedOut {
        /// The [command timeout](crate::ClientBuilder::command_timeout)
        /// that passed.
        #[cfg_attr(feature = "serde", serde(with = "crate::millis"))]
        #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
        #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
        timeout: Duration,
    },

    /// vMix sent a line the protocol does not allow there: a reply the
    /// pending command does not allow, a line no command asked for, or a
    /// push with malformed fields. Holds the line.
    #[error("vMix sent a line the protocol does not allow here: {0}")]
    UnexpectedLine(String),

    /// vMix sent a line longer than [`MAX_LINE`](crate::client::MAX_LINE)
    /// bytes, or announced a body longer than
    /// [`MAX_BODY`](crate::client::MAX_BODY) bytes.
    #[error("vMix sent a line or announced a body over the size limit")]
    TooLong,

    /// vMix sent a line or a body that is not UTF-8.
    #[error("vMix sent text that is not UTF-8")]
    NotUtf8,

    /// The connection's I/O task was stopped from outside, such as by its
    /// runtime shutting down.
    #[error("the connection's task was stopped")]
    TaskStopped,
}

/// Serde for an [`io::Error`] as its kind and message:
/// `{ "kind": "connectionRefused", "message": "Connection refused" }`.
///
/// The kind is the name of its [`ErrorKind`](io::ErrorKind) variant in
/// camelCase, for every kind, and the message is the error's `Display`
/// text. Reading builds `io::Error::new(kind, message)`. Every kind stable at
/// the minimum supported Rust version, 1.88, reads back as itself; any other
/// name reads as `ErrorKind::Other`.
#[cfg(feature = "serde")]
mod io_json {
    use std::io::{self, ErrorKind};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    /// The kinds a name reads as: every kind stable at Rust 1.88.
    const KINDS: [ErrorKind; 39] = [
        ErrorKind::NotFound,
        ErrorKind::PermissionDenied,
        ErrorKind::ConnectionRefused,
        ErrorKind::ConnectionReset,
        ErrorKind::HostUnreachable,
        ErrorKind::NetworkUnreachable,
        ErrorKind::ConnectionAborted,
        ErrorKind::NotConnected,
        ErrorKind::AddrInUse,
        ErrorKind::AddrNotAvailable,
        ErrorKind::NetworkDown,
        ErrorKind::BrokenPipe,
        ErrorKind::AlreadyExists,
        ErrorKind::WouldBlock,
        ErrorKind::NotADirectory,
        ErrorKind::IsADirectory,
        ErrorKind::DirectoryNotEmpty,
        ErrorKind::ReadOnlyFilesystem,
        ErrorKind::StaleNetworkFileHandle,
        ErrorKind::InvalidInput,
        ErrorKind::InvalidData,
        ErrorKind::TimedOut,
        ErrorKind::WriteZero,
        ErrorKind::StorageFull,
        ErrorKind::NotSeekable,
        ErrorKind::QuotaExceeded,
        ErrorKind::FileTooLarge,
        ErrorKind::ResourceBusy,
        ErrorKind::ExecutableFileBusy,
        ErrorKind::Deadlock,
        ErrorKind::CrossesDevices,
        ErrorKind::TooManyLinks,
        ErrorKind::InvalidFilename,
        ErrorKind::ArgumentListTooLong,
        ErrorKind::Interrupted,
        ErrorKind::Unsupported,
        ErrorKind::UnexpectedEof,
        ErrorKind::OutOfMemory,
        ErrorKind::Other,
    ];

    /// An I/O error as JSON.
    #[derive(Serialize, Deserialize)]
    #[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
    pub(super) struct IoError {
        /// The camelCase name of the error's kind.
        kind: String,
        /// The error's message.
        message: String,
    }

    /// The name of `kind`'s variant, in camelCase.
    fn name(kind: ErrorKind) -> String {
        let mut name = format!("{kind:?}");
        if let Some(first) = name.get_mut(..1) {
            first.make_ascii_lowercase();
        }
        name
    }

    /// The kind `name` reads as.
    fn kind(name: &str) -> ErrorKind {
        KINDS
            .into_iter()
            .find(|&kind| self::name(kind) == name)
            .unwrap_or(ErrorKind::Other)
    }

    /// Serialize `error` as its kind's name and its message.
    pub(super) fn serialize<S: Serializer>(
        error: &io::Error,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let json = IoError {
            kind: name(error.kind()),
            message: error.to_string(),
        };
        json.serialize(serializer)
    }

    /// Deserialize an error of the named kind with the message.
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<io::Error, D::Error> {
        let IoError {
            kind: name,
            message,
        } = IoError::deserialize(deserializer)?;
        Ok(io::Error::new(kind(&name), message))
    }

    #[cfg(test)]
    mod tests {
        use serde_json::json;

        use super::*;

        #[derive(serde::Serialize, serde::Deserialize)]
        struct Wrapped(#[serde(with = "super")] io::Error);

        fn write(error: io::Error) -> serde_json::Value {
            serde_json::to_value(Wrapped(error)).unwrap()
        }

        fn read(json: serde_json::Value) -> io::Error {
            serde_json::from_value::<Wrapped>(json).unwrap().0
        }

        #[test]
        fn kinds_are_named_by_their_variant_in_camel_case() {
            for (kind, name) in [
                (ErrorKind::ConnectionRefused, "connectionRefused"),
                (ErrorKind::IsADirectory, "isADirectory"),
                (ErrorKind::UnexpectedEof, "unexpectedEof"),
                (ErrorKind::Other, "other"),
            ] {
                let json = write(io::Error::new(kind, "refused by peer"));
                assert_eq!(json, json!({ "kind": name, "message": "refused by peer" }));
            }
        }

        #[test]
        fn every_stable_kind_round_trips_with_its_message() {
            for kind in KINDS {
                let error = read(write(io::Error::new(kind, "refused by peer")));
                assert_eq!(error.kind(), kind);
                assert_eq!(error.to_string(), "refused by peer");
            }
        }

        #[test]
        fn an_unknown_name_reads_as_other() {
            // `filesystemLoop` names a kind not stable at Rust 1.88.
            for name in ["filesystemLoop", "uncategorized", "ConnectionRefused", ""] {
                let error = read(json!({ "kind": name, "message": "loop" }));
                assert_eq!(error.kind(), ErrorKind::Other, "{name}");
                assert_eq!(error.to_string(), "loop");
            }
        }

        #[test]
        fn an_operating_system_error_keeps_its_text() {
            let error = io::Error::from_raw_os_error(2);
            let text = error.to_string();
            let json = write(error);
            assert_eq!(json["message"], text.as_str());
            assert_eq!(read(json).to_string(), text);
        }

        #[test]
        fn both_fields_are_required() {
            for json in [
                json!({ "kind": "timedOut" }),
                json!({ "message": "late" }),
                json!("timedOut"),
            ] {
                assert!(serde_json::from_value::<Wrapped>(json).is_err());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;
    use std::sync::Arc;

    use super::*;

    /// The text must not repeat the source, and the source must be reachable.
    fn assert_source_not_in_text(error: &dyn std::error::Error, source_text: &str) {
        assert!(
            !error.to_string().contains(source_text),
            "{error} repeats {source_text}"
        );
        let source = error.source().expect("the error has a source");
        assert_eq!(source.to_string(), source_text);
    }

    #[test]
    fn connect_returns_its_source_instead_of_printing_it() {
        let io_error = io::Error::new(io::ErrorKind::ConnectionRefused, "refused by peer");
        let error = Error::from(ConnectError::Failed {
            endpoint: Endpoint::new("vmix.example", 8099).unwrap(),
            source: io_error,
        });
        assert_eq!(error.to_string(), "could not connect to vmix.example:8099");
        assert_source_not_in_text(&error, "refused by peer");
    }

    #[test]
    fn parse_returns_its_source_instead_of_printing_it() {
        let parse_error = crate::State::parse("<vmix>").unwrap_err();
        let source_text = parse_error.to_string();
        let error = Error::from(parse_error);
        assert_eq!(error.to_string(), "invalid state document");
        assert_source_not_in_text(&error, &source_text);
    }

    #[test]
    fn connection_lost_returns_why_the_connection_ended() {
        let error = Error::OutcomeUnknown(DisconnectReason::Closed);
        assert_eq!(
            error.to_string(),
            "the connection ended before the command outcome was known"
        );
        assert_source_not_in_text(&error, "vMix closed the connection");
    }

    #[test]
    fn timeouts_say_how_long() {
        let timeout = Duration::from_millis(150);
        assert_eq!(
            ConnectionError::WriteTimedOut { timeout }.to_string(),
            "writing a command did not finish within 150ms"
        );
        assert_eq!(
            ConnectionError::ReplyTimedOut { timeout }.to_string(),
            "no reply within 150ms"
        );
        let wait = Error::WaitTimedOut {
            timeout,
            last: None,
            skipped: None,
        };
        assert_eq!(
            wait.to_string(),
            "no vMix state satisfied the predicate within 150ms"
        );
    }

    #[test]
    fn a_failed_connection_chains_to_its_io_error() {
        let io_error = io::Error::new(io::ErrorKind::ConnectionReset, "reset by peer");
        let reason = DisconnectReason::Failed(Arc::new(ConnectionError::ReadFailed(io_error)));
        assert_source_not_in_text(&reason, "reading from vMix failed");
        let failure = reason.source().expect("a failure has a source");
        assert!(failure.is::<ConnectionError>());
        assert_source_not_in_text(failure, "reset by peer");
        let error = Error::OutcomeUnknown(reason);
        assert_source_not_in_text(&error, "the connection failed");
    }
}
