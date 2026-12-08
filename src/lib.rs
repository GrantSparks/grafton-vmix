//! Async client, state model and captured-behaviour simulator for the
//! [vMix](https://www.vmix.com) TCP API.
//!
//! vMix listens for API clients on TCP port 8099. Commands are single
//! CRLF-terminated lines; replies are lines, or a header line followed by a
//! length-prefixed body for `XML` and some `XMLTEXT` replies. After
//! `SUBSCRIBE TALLY` or `SUBSCRIBE ACTS`, vMix also pushes unsolicited
//! `TALLY OK` and `ACTS OK` lines on the same connection.
//!
//! This crate provides:
//!
//! - [`Client`]: one connection owned by a background I/O task, with typed
//!   commands, pushed tally and activator events, optional automatic
//!   reconnection, and a [gated send][gate] that reports exactly whether a
//!   function was written.
//! - [`State`]: the `XML` state document as plain Rust types, parsed with
//!   [`State::parse`].
//! - [`Endpoint`]: a validated vMix address, converted from `"host"`,
//!   `"host:port"`, `"[ipv6]:port"`, a `(host, port)` pair or a socket
//!   address.
//! - [`Function`]: function names and query strings, encoded the way vMix
//!   expects, with typed constructors for common functions.
//! - [`Tally`] and [`Activator`]: tally digits and activator events.
//! - [`switcher`]: which functions change Program or Preview.
//! - [`preset`]: a parser for saved `.vmix` preset files.
//! - [`sim`]: a simulator built from captured vMix behaviour, for testing
//!   clients without a switcher, in Rust tests or as the standalone
//!   `grafton-vmix-sim` server.
//!
//! # Features
//!
//! | Feature  | Default | Enables |
//! |----------|---------|---------|
//! | `client` | yes     | [`Client`] and [`gate`] (needs tokio) |
//! | `sim`    | no      | [`sim`] and the `grafton-vmix-sim` binary (needs tokio; independent of `client`) |
//! | `serde`  | no      | `Serialize`/`Deserialize` on public value types |
//! | `schemars` | no    | `schemars::JsonSchema` on the same types (implies `serde`) |
//! | `ts-rs`  | no      | `ts_rs::TS` on the same types (implies `serde`) |
//!
//! Without default features the crate is a runtime-free core: the state
//! model and parser, functions, tally and activator types, switcher semantics
//! and the preset parser. It builds for `wasm32-unknown-unknown` with any of
//! `serde`, `schemars` and `ts-rs`.
//!
//! # Conventions
//!
//! - Wire values such as [`Tally`], [`Activator`], [`Endpoint`] and
//!   [`Function`] have `parse`, `FromStr`, `TryFrom<&str>`,
//!   `TryFrom<String>`, `Display` and `From<T> for String`. Their JSON is
//!   their display text, which parses back to the value.
//! - State and preset documents have `parse`, `FromStr`, structured JSON,
//!   and `Default` for construction by field assignment.
//! - Identifiers have a private representation, `get() -> u64`, `Display`,
//!   `Copy`, `Ord` and `Hash`. JSON represents them as numbers. Public
//!   fields holding a connection id are named `connection`.
//! - Public values have JSON, schema and TypeScript forms, and so do client
//!   events and the connection errors they carry. Handles, other errors,
//!   and values carrying caller-defined refusals are exceptions.
//! - Errors use names ending in `Error` and are non-exhaustive.
//!   [`Client`] uses one error type. A gated send also reports whether a
//!   command was unsent, acknowledged, rejected or its outcome is unknown.
//! - Open text fields keep vMix's spelling. Typed views return `Option`,
//!   using an `of(&str)` classifier when one text determines the view.
//!   Always-written text defaults to an empty string when absent. Unreported
//!   numbers, flags and times use `Option`.
//! - Lookups use the type of the field they match, or a typed view of the
//!   fields that jointly identify a value.
//! - Selectors are sent as given. Quantities saturate to their documented
//!   range. Numbered function families share one set of conversions.
//! - Public enums and structs with public fields are non-exhaustive unless
//!   the API defines a closed set.
//! - The simulator is independent. It connects through protocol text or
//!   standard-library types such as socket addresses. Its types that share
//!   a plain name with a client type use the `Sim` prefix.
//!
//! # JSON
//!
//! With `serde`, each public value type has a JSON form, described by the
//! `schemars` JSON Schema and the `ts-rs` TypeScript type, and so do client
//! events and the connection errors they carry. Handles, other errors and
//! types carrying caller-defined refusals have no JSON form.
//!
//! The JSON follows these conventions:
//!
//! - Field and enum variant names are camelCase: `fadeToBlack`, `"program"`,
//!   `{ "input": { "number": 3 } }`. A unit variant is a string; a variant
//!   with data is an object with one key.
//! - An absent optional value is `null`.
//! - Durations are whole milliseconds, the unit vMix uses; a sub-millisecond
//!   part is dropped.
//! - Values vMix writes as a letter or number stay one: bus letters (`"M"`,
//!   `"A"` to `"G"`), overlay channels, stingers and transition buttons
//!   (numbers), and tally digits, activators, endpoints and functions (strings).
//!
//! TypeScript declares millisecond fields as `number`, or `number | null`
//! for optional values. Serde and JSON Schema retain the `u64` range, so
//! JavaScript can lose precision above `Number.MAX_SAFE_INTEGER` (`2^53 - 1`
//! milliseconds).
//!
//! Other `u64` fields, such as the simulator's identifiers, still follow
//! the consumer's large-integer setting (`TS_RS_LARGE_INT` or
//! `ts_rs::Config::with_large_int`), which defaults to `bigint`. Use the
//! `number` setting when reading those fields with `JSON.parse`.
//!
//! # Example
//!
//! ```no_run
//! # #[cfg(feature = "client")]
//! # async fn example() -> Result<(), grafton_vmix::Error> {
//! use grafton_vmix::{Client, Function};
//!
//! let client = Client::new();
//! // The port defaults to 8099.
//! client.connect("192.0.2.10").await?;
//!
//! let state = client.state().await?;
//! if let Some(input) = state.program_input() {
//!     println!("Program is {}", input.title);
//! }
//!
//! client.function(Function::preview_input(2)).await?;
//! # Ok(())
//! # }
//! ```
//!
//! # Security
//!
//! The vMix TCP API has no authentication and no encryption. Anyone who can
//! reach the port can control the switcher. Keep it on a trusted network.
//!
//! # Trademarks
//!
//! vMix is a trademark of its owner. This crate is unofficial and is not
//! affiliated with or endorsed by the makers of vMix.

// Links to feature-gated items resolve in the crate when the feature is on,
// and to the published documentation when it is off.
#![cfg_attr(
    feature = "client",
    doc = "\n\n[`Client`]: crate::Client\n[`gate`]: crate::gate\n[gate]: crate::gate"
)]
#![cfg_attr(
    not(feature = "client"),
    doc = "\n\n[`Client`]: https://docs.rs/grafton-vmix/latest/grafton_vmix/struct.Client.html\n\
           [`gate`]: https://docs.rs/grafton-vmix/latest/grafton_vmix/gate/index.html\n\
           [gate]: https://docs.rs/grafton-vmix/latest/grafton_vmix/gate/index.html"
)]
#![cfg_attr(feature = "sim", doc = "\n\n[`sim`]: crate::sim")]
#![cfg_attr(
    not(feature = "sim"),
    doc = "\n\n[`sim`]: https://docs.rs/grafton-vmix/latest/grafton_vmix/sim/index.html"
)]
#![cfg_attr(docsrs, feature(doc_cfg))]

/// Conversions common to values represented by one piece of protocol text.
macro_rules! wire_text {
    ($value:ty, $error:ty) => {
        impl std::str::FromStr for $value {
            type Err = $error;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Self::parse(text)
            }
        }

        impl TryFrom<&str> for $value {
            type Error = $error;

            fn try_from(text: &str) -> Result<Self, Self::Error> {
                Self::parse(text)
            }
        }

        impl TryFrom<String> for $value {
            type Error = $error;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                Self::parse(&text)
            }
        }

        impl From<$value> for String {
            fn from(value: $value) -> Self {
                value.to_string()
            }
        }
    };
}

pub mod activator;
#[cfg(feature = "client")]
pub mod client;
mod command_text;
pub mod endpoint;
#[cfg(feature = "client")]
mod error;
pub mod function;
#[cfg(feature = "client")]
pub mod gate;
mod input_key;
#[cfg(feature = "serde")]
mod millis;
pub mod preset;
#[cfg(feature = "sim")]
pub mod sim;
pub mod state;
pub mod switcher;
pub mod tally;
mod vocabulary;
mod xml;

pub use activator::Activator;
#[cfg(feature = "client")]
pub use client::{
    Backoff, Client, ClientBuilder, ConnectionId, ConnectionInfo, DisconnectReason, Event, Events,
    Subscription,
};
pub use endpoint::{DEFAULT_PORT, Endpoint};
#[cfg(feature = "client")]
pub use error::{ArgumentError, ConnectError, ConnectionError, Error};
pub use function::{Function, InputRef};
pub use state::State;
pub use tally::{Tally, TallyState};
pub use vocabulary::Unrecognised;
pub use xml::{StructureError, XmlError};

// Compile and run the README's examples as doctests so they track the API.
#[cfg(all(doctest, feature = "client", feature = "sim"))]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
