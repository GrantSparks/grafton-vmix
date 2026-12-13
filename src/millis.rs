//! Serde for a [`Duration`] as whole milliseconds, the unit vMix uses for
//! every duration and position. A sub-millisecond part is dropped, as
//! [`Function`](crate::Function) parameters drop it. The simulator keeps its
//! own copy, since it shares no code with the rest of the crate.
//!
//! A field that uses it declares a `u64` schema and a TypeScript `number`
//! for the JSON value:
//!
//! ```text
//! #[cfg_attr(feature = "serde", serde(with = "crate::millis"))]
//! #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
//! #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
//! ```
//!
//! An `Option<Duration>` field uses [`option`], which writes `None` as
//! `null`. Its schema uses `Option<u64>` and TypeScript uses
//! `number | null`. Serde's `default` also lets a missing key read as
//! `None`:
//!
//! ```text
//! #[cfg_attr(feature = "serde", serde(default, with = "crate::millis::option"))]
//! #[cfg_attr(feature = "schemars", schemars(with = "Option<u64>"))]
//! #[cfg_attr(feature = "ts-rs", ts(type = "number | null"))]
//! ```

use std::time::Duration;

use serde::{Deserialize, Deserializer, Serializer};

/// Convert to whole milliseconds, saturating at `u64::MAX`.
pub(crate) fn whole(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Serialize `duration` as whole milliseconds, saturating at `u64::MAX`.
pub(crate) fn serialize<S: Serializer>(
    duration: &Duration,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_u64(whole(*duration))
}

/// Deserialize whole milliseconds.
pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Duration, D::Error> {
    u64::deserialize(deserializer).map(Duration::from_millis)
}

/// Serde for an `Option<Duration>`: whole milliseconds as the parent
/// module writes them, or `null` for `None`.
pub(crate) mod option {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    /// A duration in the parent module's form.
    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    struct Millis(#[serde(with = "super")] Duration);

    /// Serialize `duration` as whole milliseconds, saturating at `u64::MAX`,
    /// or as `null` when it is `None`.
    pub(crate) fn serialize<S: Serializer>(
        duration: &Option<Duration>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        duration.map(Millis).serialize(serializer)
    }

    /// Deserialize whole milliseconds, or `null` as `None`.
    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Duration>, D::Error> {
        Option::<Millis>::deserialize(deserializer)
            .map(|millis| millis.map(|Millis(duration)| duration))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    #[derive(serde::Serialize, serde::Deserialize)]
    struct Timed(#[serde(with = "super")] Duration);

    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct MaybeTimed(#[serde(with = "super::option")] Option<Duration>);

    #[test]
    fn writes_whole_milliseconds_and_drops_the_rest() {
        let json = serde_json::to_string(&Timed(Duration::from_micros(2_999))).unwrap();
        assert_eq!(json, "2");
        let Timed(read) = serde_json::from_str("1500").unwrap();
        assert_eq!(read, Duration::from_millis(1500));
    }

    #[test]
    fn saturates_beyond_u64_milliseconds() {
        let json = serde_json::to_string(&Timed(Duration::MAX)).unwrap();
        assert_eq!(json, u64::MAX.to_string());
    }

    #[test]
    fn an_optional_duration_is_milliseconds_or_null() {
        for (value, json) in [
            (Some(Duration::from_micros(2_999)), "2"),
            (Some(Duration::MAX), "18446744073709551615"),
            (None, "null"),
        ] {
            assert_eq!(serde_json::to_string(&MaybeTimed(value)).unwrap(), json);
        }
        for (json, value) in [
            ("1500", Some(Duration::from_millis(1500))),
            ("0", Some(Duration::ZERO)),
            ("null", None),
        ] {
            assert_eq!(
                serde_json::from_str::<MaybeTimed>(json).unwrap(),
                MaybeTimed(value)
            );
        }
        assert!(serde_json::from_str::<MaybeTimed>("-1").is_err());
    }
}
