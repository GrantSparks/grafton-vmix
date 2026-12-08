//! vMix functions: a name and a query string, sent as one `FUNCTION` line.
//!
//! The TCP API reuses the HTTP API's query-string syntax for function
//! parameters: `FUNCTION <Name> <Key>=<Value>&<Key>=<Value>`. Keys and values
//! are percent-encoded, so user text can never break the line.
//!
//! Build a function with a typed constructor such as
//! [`Function::cut_direct`], or name any function and add parameters.
//! Required parameters are constructor arguments. The switching functions
//! return a builder, [`Selection`], [`Take`] or [`EffectTake`], whose
//! methods set their optional parameters and which converts into a
//! [`Function`]; any other optional parameter has a sibling constructor,
//! such as [`Function::snapshot_to`].
//!
//! ```
//! use grafton_vmix::{Function, InputRef};
//!
//! let typed = Function::cut_direct(3);
//! let named = Function::new("CutDirect")?.param("Input", 3);
//! assert_eq!(typed, named);
//! assert_eq!(typed.line(), "FUNCTION CutDirect Input=3\r\n");
//! # Ok::<(), grafton_vmix::function::FunctionError>(())
//! ```

use std::num::{NonZeroU8, NonZeroU32};
use std::{borrow::Cow, fmt};

use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

use crate::command_text;

mod catalogue;

pub use catalogue::{
    AddInputKind, AudioBus, EffectTake, MixBus, OutputSlot, OutputSource, OverlayChannel,
    Selection, Stinger, StreamNumber, Take, TransitionButton,
};

/// A vMix function call: a single-token name and ordered, decoded parameters.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
#[cfg_attr(feature = "schemars", schemars(with = "String"))]
#[cfg_attr(feature = "ts-rs", ts(type = "string"))]
pub struct Function {
    name: String,
    params: Vec<(String, String)>,
}

impl Function {
    /// Name a function with no parameters.
    ///
    /// # Errors
    ///
    /// [`FunctionError::InvalidName`] when the name is empty, contains white
    /// space, or contains CR or LF.
    pub fn new(name: &str) -> Result<Self, FunctionError> {
        command_text::token(name).map_err(|_| FunctionError::InvalidName)?;
        Ok(Self {
            name: name.to_owned(),
            params: Vec::new(),
        })
    }

    /// Parse a name and optional query, without the `FUNCTION` keyword
    /// or line ending. Percent escapes and `+` are decoded in parameters.
    ///
    /// # Errors
    ///
    /// [`FunctionError::InvalidName`] for a name [`Function::new`] refuses,
    /// [`FunctionError::LineBreak`] for a literal CR or LF in the
    /// parameters, [`FunctionError::MissingEquals`] for a parameter without
    /// `=`, and [`FunctionError::InvalidEscape`] for a malformed escape or
    /// decoded UTF-8 sequence.
    pub fn parse(text: &str) -> Result<Self, FunctionError> {
        let Some((name, query)) = text.split_once(' ') else {
            return Self::new(text);
        };
        let mut function = Self::new(name)?;
        command_text::payload(query).map_err(|_| FunctionError::LineBreak)?;
        for parameter in query.split('&') {
            let (key, value) = parameter
                .split_once('=')
                .ok_or(FunctionError::MissingEquals)?;
            function
                .params
                .push((decode_parameter(key)?, decode_parameter(value)?));
        }
        Ok(function)
    }

    /// Append a parameter. Its key and value are encoded when formatted.
    #[must_use]
    pub fn param(mut self, key: &str, value: impl fmt::Display) -> Self {
        self.params.push((key.to_owned(), value.to_string()));
        self
    }

    /// The function name, such as `CutDirect`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The encoded query string, empty when there are no parameters.
    #[must_use]
    pub fn query(&self) -> String {
        let mut query = String::new();
        // Writing to a String cannot fail.
        let _ = self.write_query(&mut query);
        query
    }

    /// Decoded keys and values in the order they were supplied.
    pub fn params(&self) -> impl Iterator<Item = (&str, &str)> {
        self.params
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }

    fn write_query(&self, out: &mut impl fmt::Write) -> fmt::Result {
        for (index, (key, value)) in self.params().enumerate() {
            if index > 0 {
                out.write_char('&')?;
            }
            write!(
                out,
                "{}={}",
                utf8_percent_encode(key, NON_ALPHANUMERIC),
                utf8_percent_encode(value, NON_ALPHANUMERIC)
            )?;
        }
        Ok(())
    }

    /// The command line written to the socket, including the trailing CRLF.
    #[must_use]
    pub fn line(&self) -> String {
        format!("FUNCTION {self}\r\n")
    }

    /// A function whose name is a known-good literal.
    fn known(name: impl Into<String>) -> Self {
        let name = name.into();
        debug_assert!(command_text::token(&name).is_ok());
        Self {
            name,
            params: Vec::new(),
        }
    }
}

impl fmt::Display for Function {
    /// The name and query as they appear on the wire, without the
    /// `FUNCTION` keyword and line ending.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        if self.params.is_empty() {
            return Ok(());
        }
        f.write_str(" ")?;
        self.write_query(f)
    }
}

wire_text!(Function, FunctionError);

/// Decode a query component, refusing escapes the permissive decoder would leave untouched.
fn decode_parameter(text: &str) -> Result<String, FunctionError> {
    let mut bytes = text.bytes();
    while bytes.any(|byte| byte == b'%') {
        for _ in 0..2 {
            if !bytes.next().is_some_and(|byte| byte.is_ascii_hexdigit()) {
                return Err(FunctionError::InvalidEscape);
            }
        }
    }
    let text = if text.contains('+') {
        Cow::Owned(text.replace('+', " "))
    } else {
        Cow::Borrowed(text)
    };
    percent_decode_str(&text)
        .decode_utf8()
        .map(Cow::into_owned)
        .map_err(|_| FunctionError::InvalidEscape)
}

/// An `Input` parameter value: the token a function sends to name an input.
///
/// The variant records which of an input's names the caller means. vMix
/// sees only the token, which is the same whichever variant renders it, and
/// reads it by what it spells:
///
/// - A number names the input with that number and nothing else, so
///   `InputRef::Title("24".into())` is input 24, and an input titled `24`
///   cannot be named by its title.
/// - A GUID names the input with that key and nothing else.
/// - Any other token names the first input in the state document whose
///   title or short title it is, exactly as written.
/// - An empty token names no input.
///
/// [`InputRef::Preview`] (`0`) and [`InputRef::Program`] (`-1`) name the
/// input on that bus when vMix performs the function.
/// [`State::input`](crate::State::input) resolves a value against a state
/// document by the same rules; its documentation says which tokens are
/// numbers and which are GUIDs, and lists the captures behind each rule.
///
/// # Evidence
///
/// vMix 29.0.0.47 in `added-inputs-20261208`: with input 23 titled `24`, the
/// token `24` selected input 24 (`title-later-number`); with input 23 titled
/// with the key of input 24, that key selected input 24 (`title-later-key`);
/// with inputs 23 and 24 both titled `Capture Shared`, that token selected
/// input 23 (`title-shared`). An empty token selected no input
/// (`output2-input-empty` in `output-parameters-20261208`). With input 2 on
/// Preview and input 3 on Program, `SetVolume Input=0` set the volume of
/// input 2 and `SetVolume Input=-1` that of input 3 (`volume-input-zero`
/// and `volume-input-minus-one` in `bus-inputs-20261208`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum InputRef {
    /// An input number, from 1. vMix reads a number up to 2147483647, the
    /// largest 32-bit integer; it reads a token past that as a title.
    ///
    /// Evidence: `title-past-largest-number` in `added-inputs-20261208`,
    /// where `2147483648` selected the input titled so.
    Number(NonZeroU32),
    /// The input on the main Preview bus when the function runs (`0`).
    Preview,
    /// The input on the main Program bus when the function runs (`-1`).
    Program,
    /// An input key (a GUID assigned by vMix).
    Key(String),
    /// An input title or short title.
    Title(String),
}

impl From<u32> for InputRef {
    /// [`InputRef::Number`], or [`InputRef::Preview`] for 0, the input
    /// vMix reads `Input=0` as.
    ///
    /// # Evidence
    ///
    /// `volume-input-zero` in `bus-inputs-20261208`: with input 2 on
    /// Preview, `SetVolume Input=0` set the volume of input 2.
    fn from(number: u32) -> Self {
        NonZeroU32::new(number).map_or(Self::Preview, Self::Number)
    }
}

impl From<NonZeroU32> for InputRef {
    fn from(number: NonZeroU32) -> Self {
        Self::Number(number)
    }
}

/// A mix numbered from 1 to 60. Mix 1 is the main mix and mix 2 is
/// the first extra mix. The `Mix` parameter counts from 0, so constructors
/// send one less.
///
/// [`State::mix`](crate::State::mix) finds a mix by this number, and
/// [`OutputSource::Mix`] reads it from an output row. JSON writes the
/// number.
///
/// # Evidence
///
/// In `bus-inputs-20261208`, `PreviewInput` and `ActiveInput` with `Mix=1`
/// moved the buses of `<mix number="2">` (`preview-input-mix`,
/// `active-input-mix`), and `PreviewInput` with `Mix=2` changed nothing in
/// that document, whose only `<mix>` is that one
/// (`preview-input-mix-number`). In `edges-20261123`,
/// `PreviewInput Input=3&Mix=0` put input 3 on the main Preview.
/// In `output-parameters-20261208`, `SetOutput2 Value=Mix` read `Mix=0`
/// through `Mix=59` as mixes, higher values in `output2-mix-sweep` as input
/// numbers, and a value outside the 32-bit range as the main mix
/// (`output2-mix-past-largest`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(extend("minimum" = 1, "maximum" = MixNumber::MAX.number()))
)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "number"))]
#[cfg_attr(feature = "serde", serde(try_from = "u32", into = "u32"))]
pub struct MixNumber(NonZeroU8);

impl MixNumber {
    /// The main mix, number 1, which functions address as `Mix=0`.
    pub const MAIN: Self = Self(NonZeroU8::MIN);

    /// The highest mix number, 60, which functions address as `Mix=59`.
    pub const MAX: Self = Self(NonZeroU8::MIN.saturating_add(59));

    /// The mix's number, from 1 to 60.
    #[must_use]
    pub const fn number(self) -> u32 {
        self.0.get() as u32
    }

    /// The `Mix` parameter that addresses this mix, which counts from 0.
    pub(crate) const fn parameter(self) -> u32 {
        self.number() - 1
    }
}

impl From<MixNumber> for u32 {
    fn from(mix: MixNumber) -> Self {
        mix.number()
    }
}

impl TryFrom<u32> for MixNumber {
    type Error = OutOfRangeError;

    /// The mix with this number, from 1 to 60.
    fn try_from(number: u32) -> Result<Self, OutOfRangeError> {
        u8::try_from(number)
            .ok()
            .and_then(NonZeroU8::new)
            .filter(|number| *number <= Self::MAX.0)
            .map(Self)
            .ok_or_else(|| OutOfRangeError {
                family: "mix",
                value: number.to_string(),
                expected: "1 to 60",
            })
    }
}

impl fmt::Display for MixNumber {
    /// The mix's number, from 1.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A title field selector for `SetText` and `SetImage`.
///
/// vMix selects a field by its name, such as `Headline.Text`
/// (`SelectedName`), or by its position (`SelectedIndex`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum TitleFieldRef {
    /// A field name, such as `Headline.Text` (`SelectedName`).
    Name(String),
    /// A field index (`SelectedIndex`).
    Index(u32),
}

impl From<&str> for TitleFieldRef {
    fn from(name: &str) -> Self {
        Self::Name(name.to_owned())
    }
}

impl From<String> for TitleFieldRef {
    fn from(name: String) -> Self {
        Self::Name(name)
    }
}

impl From<u32> for TitleFieldRef {
    fn from(index: u32) -> Self {
        Self::Index(index)
    }
}

impl fmt::Display for InputRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(number) => write!(f, "{number}"),
            Self::Preview => f.write_str("0"),
            Self::Program => f.write_str("-1"),
            Self::Key(token) | Self::Title(token) => f.write_str(token),
        }
    }
}

/// Why [`Function::new`] or [`Function::parse`] refused the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FunctionError {
    /// The name is empty, contains white space, or contains CR or LF.
    #[error("function name must be one non-empty token without white space or line breaks")]
    InvalidName,
    /// The parameters contain a literal CR or LF, which would end the
    /// command line early.
    #[error("function parameters must not contain CR or LF")]
    LineBreak,
    /// A parameter does not have the `Key=Value` shape.
    #[error("function parameter is missing '='")]
    MissingEquals,
    /// A parameter has a malformed escape or decodes to invalid UTF-8.
    #[error("function parameter is not valid percent-encoded UTF-8")]
    InvalidEscape,
}

/// A value that names no member of a closed family of selectors, such as
/// overlay channel 9 or bus letter `H`.
///
/// The numbered families ([`OverlayChannel`], [`Stinger`],
/// [`TransitionButton`], [`StreamNumber`]) refuse a number outside their
/// range, the lettered ones ([`AudioBus`], [`MixBus`]) a letter that is no
/// bus.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{value} is not {} {family} (expected {expected})", article(.family))]
#[non_exhaustive]
pub struct OutOfRangeError {
    /// The family, such as `"overlay channel"` or `"audio bus"`.
    pub family: &'static str,
    /// The value given, as text, such as `9` or `H`.
    pub value: String,
    /// The values the family accepts, such as `1 to 8` or `A to G`.
    pub expected: &'static str,
}

/// The indefinite article for a family name: every family name the crate
/// uses starts with a letter that is sounded as written.
fn article(family: &str) -> &'static str {
    if family.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_numbers_are_bounded() {
        assert_eq!(MixNumber::MAX.number(), 60);
        for number in 1..=60 {
            assert_eq!(MixNumber::try_from(number).unwrap().number(), number);
        }
        for number in [0, 61, u32::MAX] {
            let error = MixNumber::try_from(number).unwrap_err();
            assert_eq!(error.family, "mix");
            assert_eq!(error.value, number.to_string());
            assert_eq!(error.expected, "1 to 60");
            assert_eq!(
                error.to_string(),
                format!("{number} is not a mix (expected 1 to 60)")
            );
        }
    }

    #[test]
    fn encodes_query_string_values() {
        let function = Function::new("SetText")
            .unwrap()
            .param("Input", "Camera 1")
            .param("SelectedName", "Headline.Text")
            .param("Value", "Hello & goodbye");
        assert_eq!(
            function.query(),
            "Input=Camera%201&SelectedName=Headline%2EText&Value=Hello%20%26%20goodbye"
        );
    }

    #[test]
    fn a_function_without_parameters_has_an_empty_query_and_a_bare_line() {
        let function = Function::new("Cut").unwrap();
        assert_eq!(function.query(), "");
        assert_eq!(function.line(), "FUNCTION Cut\r\n");
        assert_eq!(function.to_string(), "Cut");
    }

    #[test]
    fn a_line_carries_the_query_after_one_space() {
        let function = Function::parse("Fade Input=2&Duration=500").unwrap();
        assert_eq!(function.line(), "FUNCTION Fade Input=2&Duration=500\r\n");
        assert_eq!(function.to_string(), "Fade Input=2&Duration=500");
    }

    #[test]
    fn utf8_values_are_percent_encoded() {
        let function = Function::new("SetText").unwrap().param("Value", "Café ✓");
        assert_eq!(function.query(), "Value=Caf%C3%A9%20%E2%9C%93");
    }

    #[test]
    fn refuses_names_that_are_not_one_token() {
        for name in ["", "  ", "Cut Direct", "Cut\tDirect", "Cut\r\n", "Cut\n"] {
            assert_eq!(
                Function::new(name),
                Err(FunctionError::InvalidName),
                "{name:?}"
            );
        }
        // Parsing ends the name at the first space.
        for text in ["", " Input=1", "Cut\tDirect", "Cut\r\n", "Cut\r\n Input=1"] {
            assert_eq!(
                Function::parse(text),
                Err(FunctionError::InvalidName),
                "{text:?}"
            );
        }
    }

    #[test]
    fn refuses_a_line_break_in_the_parameters() {
        for text in ["Cut Input=1\r\nFUNCTION Fade", "Cut Input=1\n", "Cut \r"] {
            assert_eq!(
                Function::parse(text),
                Err(FunctionError::LineBreak),
                "{text:?}"
            );
        }
    }

    #[test]
    fn error_text_says_what_is_wrong() {
        assert_eq!(
            FunctionError::InvalidName.to_string(),
            "function name must be one non-empty token without white space or line breaks"
        );
        assert_eq!(
            FunctionError::LineBreak.to_string(),
            "function parameters must not contain CR or LF"
        );
    }

    #[test]
    fn zero_is_the_input_on_preview_and_equals_the_token_it_renders() {
        assert_eq!(InputRef::from(0), InputRef::Preview);
        assert_eq!(
            InputRef::from(7),
            InputRef::Number(NonZeroU32::new(7).unwrap())
        );
        let refs: std::collections::HashSet<InputRef> =
            [InputRef::from(0), InputRef::Preview].into();
        assert_eq!(refs.len(), 1);
        assert_eq!(
            Function::set_volume(0, 50),
            Function::set_volume(InputRef::Preview, 50)
        );
    }

    #[test]
    fn input_refs_render_as_their_token() {
        assert_eq!(InputRef::from(3).to_string(), "3");
        assert_eq!(InputRef::from(NonZeroU32::MAX).to_string(), "4294967295");
        assert_eq!(InputRef::Preview.to_string(), "0");
        assert_eq!(InputRef::Program.to_string(), "-1");
        assert_eq!(InputRef::Key("a1b2".into()).to_string(), "a1b2");
        assert_eq!(InputRef::Title("Camera 1".into()).to_string(), "Camera 1");
    }
}
