//! XML reading shared by the state and preset parsers.
//!
//! Both parsers deserialize into private serde mirrors that hold raw text:
//! every attribute is an `Option<String>`, present or not, and every element
//! that holds one value is its direct text. The public models are then built
//! from that text with the readers here, so one rule applies everywhere:
//!
//! - identifiers, numbers and booleans are read through surrounding
//!   whitespace, and a blank one reads as `None`;
//! - free text is kept as written.
//!
//! quick-xml decodes entities in both, and drops element text that is only
//! whitespace.

use std::collections::HashSet;
use std::hash::Hash;
use std::str::FromStr;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

use crate::input_key::InputKey;
use crate::state::OutputId;

/// Why a document was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum XmlError {
    /// The text is not well-formed XML; the message is the XML reader's.
    #[error("malformed XML: {0}")]
    Malformed(String),
    /// The text holds no element.
    #[error("no root element")]
    NoRoot,
    /// The root element has another name.
    #[error("root element is <{found}>, not <{expected}>")]
    WrongRoot {
        /// The name of the root element that was read.
        found: String,
        /// The root element expected by the parser.
        expected: &'static str,
    },
}

/// A well-formed document that a strict parser refuses:
/// [`State::parse_strict`](crate::State::parse_strict) or
/// [`Preset::parse_strict`](crate::preset::Preset::parse_strict).
///
/// Paths name elements as the document spells them, relative to its root,
/// such as `active`, `audio/busA` or `Version`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum StructureError {
    /// An element the model reads once is repeated. Holds its path.
    #[error("duplicate element {0}")]
    DuplicateElement(String),
    /// A text-only element contains markup. Holds its path.
    #[error("element {0} contains a child element")]
    ChildElement(String),
    /// A numbered collection repeats a number.
    #[error("duplicate {collection} number {number}")]
    DuplicateNumber {
        /// The collection, such as `"input"` or `"overlay"`.
        collection: &'static str,
        /// The repeated number.
        number: u32,
    },
    /// Two inputs have one key. Holds the key as the first of them spells
    /// it.
    #[error("duplicate input key {0:?}")]
    DuplicateInputKey(String),
    /// Two outputs have one type and number. Holds them as the first of
    /// the outputs reads.
    #[error("duplicate output {} {}", .0.kind, .0.number)]
    DuplicateOutput(OutputId),
}

/// The first key that repeats an earlier one by the comparison input
/// lookups use, as the earlier one spells it. Empty keys are skipped.
pub(crate) fn duplicate_input_key<'a>(
    keys: impl Iterator<Item = &'a str>,
) -> Option<StructureError> {
    first_duplicate(keys.filter_map(InputKey::new))
        .map(|key| StructureError::DuplicateInputKey(key.as_str().to_owned()))
}

/// The first value that repeats an earlier one, as the earlier one is
/// written.
pub(crate) fn first_duplicate<T: Eq + Hash>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let mut seen = HashSet::new();
    values.find_map(|value| seen.replace(value))
}

/// Deserialize `document` after checking that its root element is `<root>`.
pub(crate) fn parse<T: DeserializeOwned>(
    document: &str,
    root: &'static str,
) -> Result<T, XmlError> {
    check_root(document, root)?;
    quick_xml::de::from_str(document).map_err(|error| XmlError::Malformed(error.to_string()))
}

/// Fails unless the first element of `document` is `<expected>`.
fn check_root(document: &str, expected: &'static str) -> Result<(), XmlError> {
    use quick_xml::events::Event;

    let mut reader = quick_xml::Reader::from_str(document);
    loop {
        match reader.read_event() {
            Ok(Event::Start(element) | Event::Empty(element)) => {
                let name = element.name();
                let found = name.as_ref();
                return if found == expected {
                    Ok(())
                } else {
                    Err(XmlError::WrongRoot {
                        found: found.to_owned(),
                        expected,
                    })
                };
            }
            Ok(Event::Eof) => return Err(XmlError::NoRoot),
            Ok(_) => {}
            Err(error) => return Err(XmlError::Malformed(error.to_string())),
        }
    }
}

/// The first occurrence of an element and whether another was present.
///
/// quick-xml hands every occurrence of a repeated element to a sequence
/// field, wherever they sit among their siblings, so a duplicate never
/// reaches serde's duplicate-field check.
#[derive(Default)]
pub(crate) struct First<T> {
    pub(crate) value: T,
    pub(crate) repeated: bool,
    /// Whether the first occurrence of a text field contained child markup.
    pub(crate) has_children: bool,
}

impl<'de, T> Deserialize<'de> for First<T>
where
    T: Deserialize<'de> + Default,
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut values = Vec::<T>::deserialize(deserializer)?.into_iter();
        Ok(Self {
            value: values.next().unwrap_or_default(),
            repeated: values.next().is_some(),
            has_children: false,
        })
    }
}

impl First<Option<String>> {
    /// The first element's direct text, with repeat information.
    pub(crate) fn text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut values = Vec::<Element>::deserialize(deserializer)?.into_iter();
        let first = values.next();
        Ok(Self {
            has_children: first
                .as_ref()
                .is_some_and(|element| element.text.has_children),
            value: first.map(|element| element.text.value),
            repeated: values.next().is_some(),
        })
    }
}

/// An element's text runs joined, with the presence of child elements
/// recorded separately. Use on a `$value` field.
#[derive(Default)]
pub(crate) struct DirectText {
    pub(crate) value: String,
    pub(crate) has_children: bool,
}

impl<'de> Deserialize<'de> for DirectText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut content = Self::default();
        for piece in Vec::<Piece>::deserialize(deserializer)? {
            match piece {
                Piece::Text(text) => content.value.push_str(&text),
                Piece::Element => content.has_children = true,
            }
        }
        Ok(content)
    }
}

/// An element read for its direct text alone.
#[derive(Deserialize)]
struct Element {
    #[serde(rename = "$value", default)]
    text: DirectText,
}

/// One piece of an element's content.
#[derive(Deserialize)]
enum Piece {
    /// A run of text.
    #[serde(rename = "$text")]
    Text(String),
    /// A child element.
    #[serde(other)]
    Element,
}

/// An identifier without surrounding whitespace, `None` when blank.
pub(crate) fn identifier(value: Option<&str>) -> Option<String> {
    identifier_text(value).map(str::to_owned)
}

/// The borrowed text of an identifier, without surrounding whitespace.
pub(crate) fn identifier_text(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// An integer read through surrounding whitespace, `None` when it does not
/// parse or is out of range.
pub(crate) fn number<T: FromStr>(value: Option<&str>) -> Option<T> {
    value?.trim().parse().ok()
}

/// A finite float read through surrounding whitespace, otherwise `None`.
pub(crate) fn real(value: Option<&str>) -> Option<f64> {
    number::<f64>(value).filter(|value| value.is_finite())
}

/// `True` or `False` in any ASCII case, read through surrounding
/// whitespace; anything else is `None`.
pub(crate) fn boolean(value: Option<&str>) -> Option<bool> {
    let value = value?.trim();
    if value.eq_ignore_ascii_case("true") {
        Some(true)
    } else if value.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_are_trimmed_and_blank_is_none() {
        assert_eq!(identifier(Some(" a b ")).as_deref(), Some("a b"));
        assert_eq!(identifier(Some(" \t")), None);
        assert_eq!(identifier(None), None);
    }

    #[test]
    fn numbers_read_through_whitespace() {
        assert_eq!(number::<u32>(Some(" 3\r\n")), Some(3));
        assert_eq!(number::<u32>(Some("-1")), None);
        assert_eq!(number::<u32>(Some("")), None);
        assert_eq!(real(Some(" 6.25 ")), Some(6.25));
        assert_eq!(real(Some("-0.5")), Some(-0.5));
        // A value that parses to a non-finite float is unreadable, whether
        // spelled as one or overflowing to one.
        for text in [
            "NaN",
            "nan",
            "inf",
            "-inf",
            "+infinity",
            "Infinity",
            "1e999",
            "-1e999",
        ] {
            assert_eq!(real(Some(text)), None, "{text}");
        }
        assert_eq!(real(Some("12abc")), None);
    }

    #[test]
    fn booleans_ignore_ascii_case() {
        assert_eq!(boolean(Some(" TRUE ")), Some(true));
        assert_eq!(boolean(Some("false")), Some(false));
        assert_eq!(boolean(Some("yes")), None);
        assert_eq!(boolean(None), None);
    }

    #[test]
    fn the_root_element_is_checked() {
        assert!(check_root("<?xml version=\"1.0\"?>\n<vmix/>", "vmix").is_ok());
        assert_eq!(
            check_root("<XML/>", "vmix").unwrap_err().to_string(),
            "root element is <XML>, not <vmix>"
        );
        assert_eq!(
            check_root("  ", "vmix").unwrap_err().to_string(),
            "no root element"
        );
        assert!(
            check_root("<vmix", "vmix")
                .unwrap_err()
                .to_string()
                .starts_with("malformed XML: ")
        );
        // The root check reads only the first tag; the rest is the
        // deserializer's to refuse.
        assert!(check_root("<vmix a=>", "vmix").is_ok());
        assert!(
            parse::<serde::de::IgnoredAny>("<vmix a=>", "vmix")
                .unwrap_err()
                .to_string()
                .starts_with("malformed XML: ")
        );
    }
}
