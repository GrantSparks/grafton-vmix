//! Activator events: `ACTS OK <Name> [<Input>] <Value>`.
//!
//! After `SUBSCRIBE ACTS`, vMix pushes one line whenever an activator
//! changes, and `ACTS <Name>` asks for one activator's current value. The
//! captured corpus shows both shapes:
//!
//! ```text
//! ACTS OK Input 4 1              activator, input number, value
//! ACTS OK InputPreview 3 0
//! ACTS OK InputPreviewMix2 4 1
//! ACTS OK Overlay1 5 0
//! ACTS OK InputVolume 2 0.0625
//! ACTS OK FadeToBlack 1          activator, value
//! ACTS OK MasterVolume 1
//! ```
//!
//! The value of an on/off activator is `0` or `1`, which
//! [`Activator::is_on`] reads. The level activators `InputVolume`,
//! `MasterVolume` and `MasterHeadphones` carry a number from 0 to 1, which
//! [`Activator::level`] reads: one hundredth of the gain the state document
//! reports as `volume` (see the [state model](crate::state#volumes)). In the
//! `bus-inputs-20261208` capture `SetVolume` with `Value=50` pushed
//! `InputVolume 2 0.0625`, and the document read next had `volume="6.25"`
//! for input 2.
//!
//! `Input` and `InputPreview` report the Program and the Preview of the main
//! mix. Another mix has activators of its own, named with the number the
//! state document gives it. In the same capture, `PreviewInput` and
//! `ActiveInput` with `Mix=1` moved the buses of `<mix number="2">`, and
//! vMix pushed `InputPreviewMix2` and `InputMix2` lines for the inputs that
//! left and joined them.

use std::fmt;
use std::str::FromStr;

/// One activator value.
///
/// With the `serde` feature it serializes as its wire fields, such as
/// `"Input 4 1"`, and is validated when read.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "string"))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct Activator {
    name: String,
    input: Option<u32>,
    value: String,
}

impl Activator {
    /// Parse the fields after `ACTS OK `: a name, an optional input number
    /// and a value, separated by single spaces.
    ///
    /// # Errors
    ///
    /// Fails when there are not two or three fields, when a field is empty,
    /// or when the middle field of three is not an input number.
    pub fn parse(fields: &str) -> Result<Self, ActivatorError> {
        let malformed = || ActivatorError::Malformed(fields.to_owned());
        let mut parts = fields.split(' ');
        let (Some(name), Some(second), third, None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(malformed());
        };
        let (input, value) = match third {
            Some(value) => (Some(second.parse().map_err(|_| malformed())?), value),
            None => (None, second),
        };
        if name.is_empty() || value.is_empty() {
            return Err(malformed());
        }
        Ok(Self {
            name: name.to_owned(),
            input,
            value: value.to_owned(),
        })
    }

    /// The activator name, such as `Input`, `InputPreview`, `InputMix2`,
    /// `Overlay1` or `FadeToBlack`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The input the event is about, for per-input activators.
    #[must_use]
    pub fn input(&self) -> Option<u32> {
        self.input
    }

    /// The value as received.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The value of an on/off activator: `Some(true)` for `1`,
    /// `Some(false)` for `0`, otherwise `None`.
    #[must_use]
    pub fn is_on(&self) -> Option<bool> {
        match self.value.as_str() {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        }
    }

    /// The value as a number, for the level activators `InputVolume`,
    /// `MasterVolume` and `MasterHeadphones`; `None` when it is not a finite
    /// number. Their value runs from 0 to 1 and is one hundredth of the
    /// gain, so [`gain_to_level`](crate::state::gain_to_level) of 100 times
    /// it is the fader position.
    #[must_use]
    pub fn level(&self) -> Option<f64> {
        self.value
            .parse()
            .ok()
            .filter(|level: &f64| level.is_finite())
    }
}

impl fmt::Display for Activator {
    /// The fields as they follow `ACTS OK ` on the wire.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.input {
            Some(input) => write!(f, "{} {input} {}", self.name, self.value),
            None => write!(f, "{} {}", self.name, self.value),
        }
    }
}

impl FromStr for Activator {
    type Err = ActivatorError;

    fn from_str(fields: &str) -> Result<Self, Self::Err> {
        Self::parse(fields)
    }
}

impl TryFrom<String> for Activator {
    type Error = ActivatorError;

    fn try_from(fields: String) -> Result<Self, Self::Error> {
        Self::parse(&fields)
    }
}

impl From<Activator> for String {
    fn from(activator: Activator) -> Self {
        activator.to_string()
    }
}

/// Why activator fields were refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ActivatorError {
    /// The fields do not have the `<Name> [<Input>] <Value>` shape.
    #[error("malformed activator fields: {0:?}")]
    Malformed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_per_input_activators() {
        let event = Activator::parse("Input 4 1").unwrap();
        assert_eq!(event.name(), "Input");
        assert_eq!(event.input(), Some(4));
        assert_eq!(event.value(), "1");
        assert_eq!(event.is_on(), Some(true));
        assert_eq!(event.to_string(), "Input 4 1");

        let overlay = Activator::parse("Overlay1 5 0").unwrap();
        assert_eq!(overlay.input(), Some(5));
        assert_eq!(overlay.is_on(), Some(false));
    }

    #[test]
    fn parses_global_activators_and_levels() {
        let black = Activator::parse("FadeToBlack 1").unwrap();
        assert_eq!(black.input(), None);
        assert_eq!(black.is_on(), Some(true));

        let volume = Activator::parse("MasterVolume 1").unwrap();
        assert_eq!(volume.level(), Some(1.0));
        assert_eq!(volume.to_string(), "MasterVolume 1");

        let fraction = Activator::parse("MasterVolume 0.75").unwrap();
        assert_eq!(fraction.level(), Some(0.75));
        assert_eq!(fraction.is_on(), None);
        assert_eq!(Activator::parse("MasterVolume NaN").unwrap().level(), None);
    }

    #[test]
    fn refuses_other_shapes() {
        for fields in [
            "",
            "Input",
            "Input  1",
            "Input 1 ",
            "Input x 1",
            "Input -1 1",
            "Input 1 2 3",
            " Input 1",
            "Input 1  ",
        ] {
            assert!(Activator::parse(fields).is_err(), "{fields:?}");
        }
    }

    #[test]
    fn round_trips_through_strings() {
        let activator = Activator::parse("Input 4 1").unwrap();
        assert_eq!(String::from(activator.clone()), "Input 4 1");
        assert_eq!(Activator::try_from("Input 4 1".to_owned()), Ok(activator));
        assert!(Activator::try_from("Input".to_owned()).is_err());
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_uses_the_wire_fields_and_validates() {
        for fields in ["Input 4 1", "FadeToBlack 1", "MasterVolume 0.75"] {
            let activator = Activator::parse(fields).unwrap();
            let json = serde_json::to_string(&activator).unwrap();
            assert_eq!(json, format!("\"{fields}\""));
            assert_eq!(serde_json::from_str::<Activator>(&json).unwrap(), activator);
        }
        for bad in ["\"Input\"", "\"\"", "\"Input x 1\"", "\"Input 1 2 3\""] {
            assert!(serde_json::from_str::<Activator>(bad).is_err(), "{bad}");
        }
    }
}
