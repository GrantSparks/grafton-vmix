//! vMix functions: a name and a query string, sent as one `FUNCTION` line.
//!
//! The TCP API reuses the HTTP API's query-string syntax for function
//! parameters: `FUNCTION <Name> <Key>=<Value>&<Key>=<Value>`. Keys and values
//! are percent-encoded, so user text can never break the line.
//!
//! Build a function with a typed constructor such as
//! [`Function::cut_direct`], or name any function and add parameters.
//! Required parameters are constructor arguments; a function with optional
//! parameters returns a builder, [`Take`] or [`EffectTake`], that sets them
//! and converts into a [`Function`].
//!
//! ```
//! use grafton_vmix::{Function, InputRef};
//!
//! let typed = Function::cut_direct(InputRef::Number(3));
//! let named = Function::new("CutDirect")?.param("Input", 3);
//! assert_eq!(typed, named);
//! assert_eq!(typed.line(), "FUNCTION CutDirect Input=3\r\n");
//! # Ok::<(), grafton_vmix::function::CommandError>(())
//! ```

use std::num::NonZeroU32;
use std::{borrow::Cow, fmt};

use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

mod catalogue;

pub use catalogue::{
    AddInputKind, AudioBus, EffectTake, MixBus, OutputSlot, OutputSource, OverlayChannel, Stinger,
    StreamIndex, Take, TransitionButton,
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
    /// Fails when the name is empty, contains whitespace, or contains CR or
    /// LF.
    pub fn new(name: &str) -> Result<Self, CommandError> {
        validate_atom("function name", name)?;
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
    /// Fails on an invalid name, a literal CR or LF, a parameter without
    /// `=`, or a malformed escape or decoded UTF-8 sequence.
    pub fn parse(text: &str) -> Result<Self, CommandError> {
        let Some((name, query)) = text.split_once(' ') else {
            return Self::new(text);
        };
        let mut function = Self::new(name)?;
        validate_payload("function parameters", query)?;
        for parameter in query.split('&') {
            let (key, value) = parameter
                .split_once('=')
                .ok_or(CommandError::MissingEquals)?;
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
        debug_assert!(validate_atom("function name", &name).is_ok());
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

wire_text!(Function, CommandError);

/// Decode a query component, refusing escapes the permissive decoder would leave untouched.
fn decode_parameter(text: &str) -> Result<String, CommandError> {
    let mut bytes = text.bytes();
    while bytes.any(|byte| byte == b'%') {
        for _ in 0..2 {
            if !bytes.next().is_some_and(|byte| byte.is_ascii_hexdigit()) {
                return Err(CommandError::InvalidEscape);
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
        .map_err(|_| CommandError::InvalidEscape)
}

/// An `Input` parameter value.
///
/// The variant records which of an input's names the caller means. vMix
/// does not see it: the wire token is the same whichever variant renders
/// it, and vMix 29.0.0.47 reads the token by what it spells.
///
/// - A token that is a number names an input by its number and by nothing
///   else, so `InputRef::Title("24".into())` is input 24, and an input
///   titled `24` cannot be named by its title. In `added-inputs-20261208`,
///   with input 23 titled `24`, the token `24` selected input 24
///   (`title-later-number`).
/// - A token that is a GUID names an input by its key and by nothing else.
///   In the same capture, with input 23 titled with the key of input 24,
///   that key selected input 24 (`title-later-key`).
/// - Any other token names the first input in the state document whose
///   title or short title it is, exactly as written. With inputs 23 and 24
///   both titled `Capture Shared`, that token selected input 23
///   (`title-shared`).
/// - An empty token names no input (`output2-input-empty` in
///   `output-parameters-20261208`).
///
/// Two numbers name a bus and no input of their own. vMix reads `0` as the
/// input on Preview and `-1` as the input on Program when it performs the
/// function (`volume-input-zero` and `volume-input-minus-one` in
/// `bus-inputs-20261208`), so `InputRef::Number(0)` names whatever Preview
/// holds then. [`InputRef::Preview`] and [`InputRef::Program`] name the
/// two buses directly.
///
/// [`State::find_input`](crate::State::find_input) resolves a value against
/// a state document by the same rules. Its documentation says which tokens
/// are numbers and which are GUIDs, and lists the captures behind each rule.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum InputRef {
    /// A 1-based input number. 0 is the input on Preview. vMix reads a
    /// number up to 2147483647, the largest 32-bit integer; a token past it
    /// is no number to vMix, which reads it as a title
    /// (`title-past-largest-number` in `added-inputs-20261208`).
    Number(u32),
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
    fn from(number: u32) -> Self {
        Self::Number(number)
    }
}

/// A mix, numbered as vMix's interface and state document number mixes: 1
/// is the main mix, 2 the first extra mix. Functions address a mix with a
/// `Mix` parameter that counts from 0, so constructors send one less.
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(extend("minimum" = 1))
)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "number"))]
#[cfg_attr(feature = "serde", serde(try_from = "u32", into = "u32"))]
pub struct MixNumber(NonZeroU32);

impl MixNumber {
    /// The main mix, number 1, which functions address as `Mix=0`.
    pub const MAIN: Self = Self(NonZeroU32::MIN);

    /// The mix's number, from 1.
    #[must_use]
    pub const fn number(self) -> u32 {
        self.0.get()
    }

    /// The `Mix` parameter that addresses this mix, which counts from 0.
    pub(crate) const fn parameter(self) -> u32 {
        self.0.get() - 1
    }
}

impl From<MixNumber> for u32 {
    fn from(mix: MixNumber) -> Self {
        mix.number()
    }
}

impl TryFrom<u32> for MixNumber {
    type Error = OutOfRangeError;

    /// The mix with this number; 0 is no mix.
    fn try_from(number: u32) -> Result<Self, OutOfRangeError> {
        NonZeroU32::new(number)
            .map(Self)
            .ok_or_else(|| OutOfRangeError {
                family: "mix",
                value: number.to_string(),
                expected: "1 or more",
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

/// Why a command was refused before it was sent.
///
/// The field names the part of the command at fault, such as
/// `"function name"`, `"function parameters"` or `"XMLTEXT path"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CommandError {
    /// The field contains CR or LF, which would end the command line early.
    #[error("{0} must not contain CR/LF characters")]
    LineBreak(&'static str),
    /// The field must be one non-empty token without whitespace.
    #[error("{0} must be a non-empty single token")]
    NotSingleToken(&'static str),
    /// A function parameter did not have the `Key=Value` shape.
    #[error("function parameter is missing '='")]
    MissingEquals,
    /// A function parameter had a malformed escape or decoded to invalid UTF-8.
    #[error("function parameter is not valid percent-encoded UTF-8")]
    InvalidEscape,
}

/// A value that names no member of a closed family of selectors, such as
/// overlay channel 9 or bus letter `H`.
///
/// The numbered families ([`OverlayChannel`], [`Stinger`],
/// [`TransitionButton`], [`StreamIndex`]) refuse a number outside their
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

/// Refuse a value containing CR or LF.
pub(crate) fn validate_payload(field: &'static str, value: &str) -> Result<(), CommandError> {
    if value.contains(['\r', '\n']) {
        return Err(CommandError::LineBreak(field));
    }
    Ok(())
}

/// Refuse a value that is not one non-empty token. A line break is reported
/// as such, before the token check.
pub(crate) fn validate_atom(field: &'static str, value: &str) -> Result<(), CommandError> {
    validate_payload(field, value)?;
    if value.is_empty() || value.chars().any(char::is_whitespace) {
        return Err(CommandError::NotSingleToken(field));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for name in ["", "  ", "Cut Direct", "Cut\tDirect"] {
            assert_eq!(
                Function::new(name),
                Err(CommandError::NotSingleToken("function name")),
                "{name:?}"
            );
        }
    }

    #[test]
    fn reports_a_line_break_before_the_token_check() {
        assert_eq!(
            Function::new("Cut\r\n"),
            Err(CommandError::LineBreak("function name"))
        );
        assert_eq!(
            Function::parse("Cut Input=1\r\nFUNCTION Fade"),
            Err(CommandError::LineBreak("function parameters"))
        );
    }

    #[test]
    fn error_text_names_the_field() {
        assert_eq!(
            CommandError::LineBreak("XMLTEXT path").to_string(),
            "XMLTEXT path must not contain CR/LF characters"
        );
        assert_eq!(
            CommandError::NotSingleToken("function name").to_string(),
            "function name must be a non-empty single token"
        );
    }

    #[test]
    fn input_refs_render_as_their_token() {
        assert_eq!(InputRef::Number(3).to_string(), "3");
        assert_eq!(InputRef::from(4).to_string(), "4");
        assert_eq!(InputRef::Key("a1b2".into()).to_string(), "a1b2");
        assert_eq!(InputRef::Title("Camera 1".into()).to_string(), "Camera 1");
    }
}
