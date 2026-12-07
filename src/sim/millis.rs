//! Serde for a [`Duration`] as whole milliseconds, the unit vMix uses for
//! every duration and position. A sub-millisecond part is dropped.
//!
//! The rest of the crate serializes durations the same way with its own copy
//! of these two functions: the simulator shares no code with the crate it
//! tests (tests/sim_independence.rs).
//!
//! A field that uses it declares a `u64` schema and a TypeScript `number`
//! for the JSON value:
//!
//! ```text
//! #[cfg_attr(feature = "serde", serde(with = "super::millis"))]
//! #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
//! #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
//! ```

use std::time::Duration;

use serde::{Deserialize, Deserializer, Serializer};

/// Serialize `duration` as whole milliseconds, saturating at `u64::MAX`.
pub(crate) fn serialize<S: Serializer>(
    duration: &Duration,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_u64(u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
}

/// Deserialize whole milliseconds.
pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Duration, D::Error> {
    u64::deserialize(deserializer).map(Duration::from_millis)
}
