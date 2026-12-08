//! vMix functions: a name and a query string, sent as one `FUNCTION` line.
//!
//! The TCP API reuses the HTTP API's query-string syntax for function
//! parameters: `FUNCTION <Name> <Key>=<Value>&<Key>=<Value>`. Keys and values
//! are percent-encoded, so user text can never break the line.
//!
//! Build a function with a typed constructor such as
//! [`Function::cut_direct`], or name any function and add parameters:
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

use std::fmt;
use std::time::Duration;

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

mod catalogue;

pub use catalogue::{
    AddInputKind, AudioBus, MixBus, OutputSlot, OutputSource, OverlayChannel, Stinger, StreamIndex,
    StreamIndexError, TransitionButton, UnknownBusError,
};

/// A vMix function call: a single-token name and an encoded query string.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Function {
    name: String,
    query: String,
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
            query: String::new(),
        })
    }

    /// Name a function with a query string that is already encoded, such as
    /// one taken from a vMix HTTP API URL. The query is sent as given.
    ///
    /// # Errors
    ///
    /// Fails when the name is not a single token, or when the name or the
    /// query contains CR or LF.
    pub fn with_query(name: &str, query: &str) -> Result<Self, CommandError> {
        validate_atom("function name", name)?;
        validate_payload("function parameters", query)?;
        Ok(Self {
            name: name.to_owned(),
            query: query.to_owned(),
        })
    }

    /// Append a parameter. Both key and value are percent-encoded.
    #[must_use]
    pub fn param(mut self, key: &str, value: impl fmt::Display) -> Self {
        if !self.query.is_empty() {
            self.query.push('&');
        }
        self.query
            .extend(utf8_percent_encode(key, NON_ALPHANUMERIC));
        self.query.push('=');
        self.query
            .extend(utf8_percent_encode(&value.to_string(), NON_ALPHANUMERIC));
        self
    }

    /// Append an `Input` parameter, such as the input a transition takes to
    /// Program instead of Preview.
    #[must_use]
    pub fn input(self, input: impl Into<InputRef>) -> Self {
        self.param("Input", input.into())
    }

    /// Append a `Duration` parameter in whole milliseconds, the unit vMix
    /// uses, such as how long a transition runs.
    #[must_use]
    pub fn duration(self, duration: Duration) -> Self {
        self.param("Duration", duration.as_millis())
    }

    /// The function name, such as `CutDirect`.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The encoded query string, empty when there are no parameters.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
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
            query: String::new(),
        }
    }
}

impl fmt::Display for Function {
    /// The name and query as they appear on the wire, without the
    /// `FUNCTION` keyword and line ending.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.query.is_empty() {
            f.write_str(&self.name)
        } else {
            write!(f, "{} {}", self.name, self.query)
        }
    }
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
/// holds then, and a key or title of `-1` whatever Program holds.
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
}

/// A number outside a numbered vMix family, such as overlay channel 9.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{family} {number} does not exist; the range is {min}-{max}")]
#[non_exhaustive]
pub struct OutOfRangeError {
    /// The family, such as `"overlay channel"`.
    pub family: &'static str,
    /// The number given.
    pub number: u32,
    /// The lowest number in the family.
    pub min: u32,
    /// The highest number in the family.
    pub max: u32,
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
        let function = Function::with_query("Fade", "Input=2&Duration=500").unwrap();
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
            Function::with_query("Cut", "Input=1\r\nFUNCTION Fade"),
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
