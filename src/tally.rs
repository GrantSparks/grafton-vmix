//! Tally digits: which inputs vMix shows as on air or on Preview.
//!
//! vMix reports tally as one digit per input, in input-number order:
//! `0` off, `1` Program, `2` Preview. `TALLY OK 0120` means input 2 is on
//! Program and input 3 is on Preview. A single digit cannot say that one
//! input is on both buses; vMix reports such an input as Program.
//!
//! Program means on air, not only the Program bus: the captures show vMix
//! reporting `1` for an input shown on an overlay channel
//! (`outputs-20261123`, `events-20261123`) and for the camera a virtual
//! input on Program takes its picture from (`edges-20261123`).
//! [`State::tally`](crate::State::tally) derives the tally from a state
//! document, and says what a document cannot show.

use std::fmt;
use std::str::FromStr;

/// The tally of one input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum TallyState {
    /// Neither on air nor on Preview (`0`).
    Off,
    /// On air (`1`): on Program, on an overlay channel, or the source of a
    /// virtual input on Program (see the [module documentation](self)).
    Program,
    /// On Preview (`2`).
    Preview,
}

impl TallyState {
    /// The wire digit for this state.
    #[must_use]
    pub fn digit(self) -> char {
        match self {
            Self::Off => '0',
            Self::Program => '1',
            Self::Preview => '2',
        }
    }

    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            b'0' => Some(Self::Off),
            b'1' => Some(Self::Program),
            b'2' => Some(Self::Preview),
            _ => None,
        }
    }
}

/// A validated tally digit string. Input `n` is digit `n - 1`.
///
/// An empty tally is valid: it is what vMix reports with no inputs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(extend("pattern" = "^[012]*$"))
)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "string"))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct Tally {
    digits: String,
}

impl Tally {
    /// Parse tally digits as they appear after `TALLY OK `.
    ///
    /// # Errors
    ///
    /// Fails on any character other than `0`, `1` and `2`.
    pub fn parse(digits: &str) -> Result<Self, TallyError> {
        validate(digits)?;
        Ok(Self {
            digits: digits.to_owned(),
        })
    }

    /// The tally of inputs `1, 2, …` in that order.
    pub(crate) fn from_states(states: impl IntoIterator<Item = TallyState>) -> Self {
        Self {
            digits: states.into_iter().map(TallyState::digit).collect(),
        }
    }

    /// The tally of input `input` (1-based), or `None` when the tally does
    /// not cover it.
    #[must_use]
    pub fn get(&self, input: u32) -> Option<TallyState> {
        let slot = usize::try_from(input.checked_sub(1)?).ok()?;
        TallyState::from_byte(*self.digits.as_bytes().get(slot)?)
    }

    /// How many inputs the tally covers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.digits.len()
    }

    /// Whether the tally covers no inputs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.digits.is_empty()
    }

    /// Every covered input with its state, in input order.
    pub fn iter(&self) -> impl Iterator<Item = (u32, TallyState)> {
        (1u32..).zip(self.digits.bytes().filter_map(TallyState::from_byte))
    }

    /// Inputs on Program.
    pub fn program(&self) -> impl Iterator<Item = u32> {
        self.inputs_in(TallyState::Program)
    }

    /// Inputs on Preview.
    pub fn preview(&self) -> impl Iterator<Item = u32> {
        self.inputs_in(TallyState::Preview)
    }

    /// Inputs whose state differs between `previous` and `self`, in input
    /// order. An input covered by only one of the two reports `None` on the
    /// other side.
    pub fn changes(&self, previous: &Self) -> impl Iterator<Item = TallyChange> {
        let inputs = self.len().max(previous.len());
        (1..=u32::try_from(inputs).unwrap_or(u32::MAX)).filter_map(move |input| {
            let before = previous.get(input);
            let after = self.get(input);
            (before != after).then_some(TallyChange {
                input,
                before,
                after,
            })
        })
    }

    /// The digits as received.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.digits
    }

    fn inputs_in(&self, state: TallyState) -> impl Iterator<Item = u32> {
        self.iter()
            .filter(move |(_, value)| *value == state)
            .map(|(input, _)| input)
    }
}

impl fmt::Display for Tally {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.digits)
    }
}

impl FromStr for Tally {
    type Err = TallyError;

    fn from_str(digits: &str) -> Result<Self, Self::Err> {
        Self::parse(digits)
    }
}

impl TryFrom<String> for Tally {
    type Error = TallyError;

    fn try_from(digits: String) -> Result<Self, Self::Error> {
        validate(&digits)?;
        Ok(Self { digits })
    }
}

impl From<Tally> for String {
    fn from(tally: Tally) -> Self {
        tally.digits
    }
}

/// Fails on the first character other than `0`, `1` and `2`.
fn validate(digits: &str) -> Result<(), TallyError> {
    match digits
        .char_indices()
        .find(|(_, digit)| !matches!(digit, '0'..='2'))
    {
        Some((position, found)) => Err(TallyError::InvalidDigit { position, found }),
        None => Ok(()),
    }
}

/// One input whose tally changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct TallyChange {
    /// The 1-based input number.
    pub input: u32,
    /// The earlier state, `None` when the earlier tally did not cover it.
    pub before: Option<TallyState>,
    /// The later state, `None` when the later tally does not cover it.
    pub after: Option<TallyState>,
}

/// Why tally digits were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TallyError {
    /// A character other than `0`, `1` or `2`.
    #[error("invalid tally digit {found:?} at position {position}")]
    InvalidDigit {
        /// Byte offset of the character.
        position: usize,
        /// The character found.
        found: char,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_each_input_by_number() {
        let tally = Tally::parse("0120").unwrap();
        assert_eq!(tally.get(0), None);
        assert_eq!(tally.get(1), Some(TallyState::Off));
        assert_eq!(tally.get(2), Some(TallyState::Program));
        assert_eq!(tally.get(3), Some(TallyState::Preview));
        assert_eq!(tally.get(4), Some(TallyState::Off));
        assert_eq!(tally.get(5), None);
        assert_eq!(tally.program().collect::<Vec<_>>(), [2]);
        assert_eq!(tally.preview().collect::<Vec<_>>(), [3]);
        assert_eq!(tally.len(), 4);
    }

    #[test]
    fn an_empty_tally_is_valid() {
        let tally = Tally::parse("").unwrap();
        assert!(tally.is_empty());
        assert_eq!(tally.iter().count(), 0);
    }

    #[test]
    fn refuses_other_characters_with_their_position() {
        assert_eq!(
            Tally::parse("01x"),
            Err(TallyError::InvalidDigit {
                position: 2,
                found: 'x'
            })
        );
        assert!(Tally::parse("0 1").is_err());
        assert!(Tally::parse("3").is_err());
    }

    #[test]
    fn builds_from_states_in_input_order() {
        let tally = Tally::from_states([TallyState::Off, TallyState::Program, TallyState::Preview]);
        assert_eq!(tally.as_str(), "012");
        assert!(Tally::from_states([]).is_empty());
    }

    #[test]
    fn changes_list_every_differing_input_in_order() {
        let before = Tally::parse("120").unwrap();
        let after = Tally::parse("0120").unwrap();
        let changes: Vec<_> = after.changes(&before).collect();
        assert_eq!(
            changes,
            [
                TallyChange {
                    input: 1,
                    before: Some(TallyState::Program),
                    after: Some(TallyState::Off)
                },
                TallyChange {
                    input: 2,
                    before: Some(TallyState::Preview),
                    after: Some(TallyState::Program)
                },
                TallyChange {
                    input: 3,
                    before: Some(TallyState::Off),
                    after: Some(TallyState::Preview)
                },
                TallyChange {
                    input: 4,
                    before: None,
                    after: Some(TallyState::Off)
                },
            ]
        );
        assert_eq!(after.changes(&after).count(), 0);
    }

    #[test]
    fn round_trips_through_strings() {
        let tally: Tally = "1020".parse().unwrap();
        assert_eq!(tally.to_string(), "1020");
        assert_eq!(String::from(tally.clone()), "1020");
        assert_eq!(Tally::try_from(String::from("1020")).unwrap(), tally);
        assert_eq!(
            Tally::try_from(String::from("13")),
            Err(TallyError::InvalidDigit {
                position: 1,
                found: '3'
            })
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_uses_the_digits_and_validates() {
        let tally = Tally::parse("0120").unwrap();
        let json = serde_json::to_string(&tally).unwrap();
        assert_eq!(json, "\"0120\"");
        assert_eq!(serde_json::from_str::<Tally>(&json).unwrap(), tally);
        assert!(serde_json::from_str::<Tally>("\"\"").unwrap().is_empty());
        for bad in ["\"013\"", "\"1 2\"", "12", "null"] {
            assert!(serde_json::from_str::<Tally>(bad).is_err(), "{bad}");
        }
    }
}
