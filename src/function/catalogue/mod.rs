//! Typed constructors for vMix functions.
//!
//! Each constructor produces exactly the wire line shown in its
//! documentation, and is named after its vMix function in snake case:
//! `CutDirect` is [`Function::cut_direct`], and
//! `PTZMoveToVirtualInputPosition` is
//! [`Function::ptz_move_to_virtual_input_position`].
//!
//! Functions that differ only in a number, a letter or an output name form a
//! family with one constructor. It is named after the family with that part
//! left out, and takes the part as a small enum: `OverlayInput1In` to
//! `OverlayInput8In` are [`Function::overlay_input_in`] with an
//! [`OverlayChannel`], `SetBusAVolume` to `SetBusGVolume` are
//! [`Function::set_bus_volume`] with an [`AudioBus`], and `SetOutput2` to
//! `SetOutputFullscreen2` are [`Function::set_output`] with an
//! [`OutputSlot`]. vMix itself writes `X` for the bus in `BusXAudio`, which
//! takes the bus letter as its `Value`; that constructor is
//! [`Function::bus_audio`].
//!
//! Parameters follow one rule. Required parameters are constructor
//! arguments, and there are no `Option` arguments.
//!
//! - The switching functions share their optional parameters, `Input`,
//!   `Duration` and `Mix`, so each returns a builder with one method for
//!   each it takes, and a parameter has the same method wherever it
//!   appears: [`Selection`] (`Mix`) from [`Function::preview_input`] and
//!   [`Function::active_input`], [`Take`] (`Input`, `Mix`) from
//!   [`Function::cut`] and [`Function::stinger`], and [`EffectTake`]
//!   (`Input`, `Duration`, `Mix`) from the named effects such as
//!   [`Function::fade`]. A builder becomes a [`Function`] through `From`.
//! - Any other function with an optional parameter has a sibling
//!   constructor that takes it: [`Function::snapshot`] and
//!   [`Function::snapshot_to`], [`Function::start_streaming`] and
//!   [`Function::start_streaming_at`].
//!
//! [`Function::param`] is the one generic way to append any other
//! parameter.

use super::{Function, InputRef};

/// Give a numbered enum, whose variants have their numbers as explicit
/// discriminants, its list of members and the conversions to and from
/// `u32`. `$expected` spells the range for `OutOfRangeError::expected`,
/// such as `"1 to 8"`.
macro_rules! numbered_family {
    ($name:ident, $family:literal, $expected:literal, [$($variant:ident),+ $(,)?]) => {
        impl $name {
            /// Every member, in number order.
            pub const ALL: [Self; [$(stringify!($variant)),+].len()] = [$(Self::$variant),+];

            /// The number vMix uses for this member.
            #[must_use]
            pub const fn number(self) -> u32 {
                self as u32
            }
        }

        impl From<$name> for u32 {
            fn from(value: $name) -> Self {
                value.number()
            }
        }

        impl TryFrom<u32> for $name {
            type Error = $crate::function::OutOfRangeError;

            fn try_from(number: u32) -> Result<Self, Self::Error> {
                Self::ALL
                    .into_iter()
                    .find(|member| member.number() == number)
                    .ok_or_else(|| $crate::function::OutOfRangeError {
                        family: $family,
                        value: number.to_string(),
                        expected: $expected,
                    })
            }
        }
    };
}

mod audio;
mod inputs;
mod outputs;
mod overlays;
mod presets;
mod ptz;
mod replay;
mod switching;
mod titles;

pub use self::audio::{AudioBus, MixBus};
pub use self::inputs::AddInputKind;
pub use self::outputs::{OutputSlot, OutputSource, StreamNumber};
pub use self::overlays::OverlayChannel;
pub use self::switching::{EffectTake, Selection, Stinger, Take, TransitionButton};

/// A fader level as vMix accepts it: a whole number from 0 to 100. NaN reads
/// as 0, a level outside the range is clamped to it, and the rest is rounded
/// to the nearest whole number, halves away from zero.
fn fader_level(level: f64) -> u8 {
    if level.is_nan() {
        0
    } else {
        // In range after the clamp, so the cast is exact.
        level.clamp(0.0, 100.0).round() as u8
    }
}

impl Function {
    /// `PreviewInput`: put an input on Preview. With [`Selection::mix`] it acts on
    /// that mix instead of the main one.
    ///
    /// Wire: `FUNCTION PreviewInput Input=2`, or
    /// `FUNCTION PreviewInput Input=4&Mix=1`
    ///
    /// # Evidence
    ///
    /// `PreviewInput Input=2` is the `preview` scenario of
    /// `drive-20261123-corrected`. In `bus-inputs-20261208`,
    /// `PreviewInput Input=4&Mix=1` put input 4 on the Preview of
    /// `<mix number="2">` (`preview-input-mix`), and in `edges-20261123`
    /// `PreviewInput Input=3&Mix=0` put input 3 on the main Preview.
    pub fn preview_input(input: impl Into<InputRef>) -> Selection {
        Selection::new("PreviewInput", input.into())
    }

    /// `PreviewInputNext`: put the next input on Preview.
    ///
    /// Wire: `FUNCTION PreviewInputNext`
    #[must_use]
    pub fn preview_input_next() -> Self {
        Self::known("PreviewInputNext")
    }

    /// `PreviewInputPrevious`: put the previous input on Preview.
    ///
    /// Wire: `FUNCTION PreviewInputPrevious`
    #[must_use]
    pub fn preview_input_previous() -> Self {
        Self::known("PreviewInputPrevious")
    }

    /// `CutDirect`: cut an input straight to Program, leaving Preview as it is.
    ///
    /// Wire: `FUNCTION CutDirect Input=3`
    #[must_use]
    pub fn cut_direct(input: impl Into<InputRef>) -> Self {
        Self::known("CutDirect").param("Input", input.into())
    }
}

/// Checks shared by the tests of every numbered and lettered family.
#[cfg(test)]
mod family_tests {
    use std::fmt::Debug;

    use crate::function::{Function, OutOfRangeError};

    /// Each catalogue wire fixture also checks the public text round trip.
    #[track_caller]
    pub(super) fn assert_wire(function: impl Into<Function>, expected: impl AsRef<str>) {
        let function = function.into();
        assert_eq!(function.line(), expected.as_ref());
        assert_eq!(function.to_string().parse::<Function>(), Ok(function));
    }

    /// Members are consecutive from `min`, convert both ways, and refuse
    /// numbers outside the family with an error that names the family and
    /// its range.
    pub(super) fn numbered<T>(all: &[T], family: &'static str, min: u32)
    where
        T: Copy + Debug + PartialEq + Into<u32> + TryFrom<u32, Error = OutOfRangeError>,
    {
        let max = min + u32::try_from(all.len()).unwrap() - 1;
        for (member, number) in all.iter().copied().zip(min..) {
            assert_eq!(member.into(), number);
            assert_eq!(T::try_from(number), Ok(member));
        }
        let expected = format!("{min} to {max}");
        for number in min.checked_sub(1).into_iter().chain([max + 1, u32::MAX]) {
            let error = T::try_from(number).unwrap_err();
            assert_eq!(error.family, family);
            assert_eq!(error.value, number.to_string());
            assert_eq!(error.expected, expected);
        }
        let error = T::try_from(max + 1).unwrap_err().to_string();
        assert!(
            error.starts_with(&format!("{} is not a", max + 1))
                && error.ends_with(&format!(" {family} (expected {expected})")),
            "{error}"
        );
    }

    /// Members convert to their letters and back, in either case, and reject
    /// a letter that is not a bus with an error that names the family and
    /// its letters.
    pub(super) fn lettered<T>(all: &[T], letters: &str, family: &str, expected: &str)
    where
        T: Copy + Debug + PartialEq + Into<char> + TryFrom<char, Error = OutOfRangeError>,
    {
        assert_eq!(all.len(), letters.chars().count());
        for (member, letter) in all.iter().copied().zip(letters.chars()) {
            assert_eq!(member.into(), letter);
            assert_eq!(T::try_from(letter), Ok(member));
            assert_eq!(T::try_from(letter.to_ascii_lowercase()), Ok(member));
        }
        for other in ['H', 'h', 'Z', '1', ' ', 'é'] {
            let error = T::try_from(other).unwrap_err();
            assert_eq!(
                (error.family, error.value.as_str(), error.expected),
                (family, other.to_string().as_str(), expected)
            );
        }
    }

    /// Members serialize as `expected` and read back; `bad` is refused.
    #[cfg(feature = "serde")]
    pub(super) fn serde_round_trip<T>(member: T, expected: &str, bad: &str)
    where
        T: Copy + Debug + PartialEq + serde::Serialize + serde::de::DeserializeOwned,
    {
        let json = serde_json::to_string(&member).unwrap();
        assert_eq!(json, expected);
        assert_eq!(serde_json::from_str::<T>(&json).unwrap(), member);
        assert!(serde_json::from_str::<T>(bad).is_err(), "{bad}");
    }
}

#[cfg(test)]
mod tests {
    use super::family_tests::assert_wire;
    use super::*;

    #[test]
    fn preview_input_line() {
        assert_wire(
            Function::preview_input(2),
            "FUNCTION PreviewInput Input=2\r\n",
        );
    }

    #[test]
    fn preview_input_next_line() {
        assert_wire(
            Function::preview_input_next(),
            "FUNCTION PreviewInputNext\r\n",
        );
    }

    #[test]
    fn preview_input_previous_line() {
        assert_wire(
            Function::preview_input_previous(),
            "FUNCTION PreviewInputPrevious\r\n",
        );
    }

    #[test]
    fn cut_direct_line() {
        assert_wire(
            Function::cut_direct(InputRef::from(3)),
            "FUNCTION CutDirect Input=3\r\n",
        );
    }

    #[test]
    fn fader_levels_round_to_a_whole_number_from_zero_to_one_hundred() {
        for (level, sent) in [
            (0.0, 0),
            (50.0, 50),
            (100.0, 100),
            (49.5, 50),
            (49.4, 49),
            (0.5, 1),
            (99.6, 100),
            (-3.0, 0),
            (140.0, 100),
            (f64::NAN, 0),
            (f64::INFINITY, 100),
            (f64::NEG_INFINITY, 0),
        ] {
            assert_eq!(fader_level(level), sent, "{level}");
        }
    }
}
