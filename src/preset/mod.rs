//! Parser for saved `.vmix` preset files.
//!
//! When vMix saves a production it writes a preset file: an XML document
//! rooted at `<XML>` that records every input with its configuration. Each
//! input is a top-level `<Input>` element (there is no wrapper element) whose
//! fields are PascalCase attributes:
//!
//! ```xml
//! <XML>
//!   <Version>9</Version>
//!   <Input Type="4000" Key="2f0c…" OriginalTitle="Feed 1"
//!          PTZConnection="192.0.2.21" NDISourceName="STUDIO-PC (Feed 1)" />
//!   <Input Type="22" Key="8b41…" Title="Feed 1 Wide"
//!          VirtualInputKey="2f0c…" ShaderSource="2f0c…" />
//! </XML>
//! ```
//!
//! The live `XML` state document ([`crate::State`]) describes what vMix is
//! doing now, but it leaves out much of how inputs are configured. Use this
//! parser when you need that configuration, for example to learn which input
//! a virtual input reframes, or which PTZ connection or NDI source an input
//! reads from. Join the two through the input key: preset inputs have no
//! number, while the live state reports both.
//!
//! [`Preset::parse`] keeps only the fields of [`PresetInput`]. Other
//! attributes, other root elements and every child element of an `<Input>`
//! are ignored, including children that carry their own `Key` attribute.
//!
//! Text follows the rule of [`State::parse`](crate::State::parse), with
//! entities decoded. Identifiers, which are every field but the two titles,
//! are read through surrounding whitespace, and a blank one reads as `None`
//! (or as empty, for the key). The titles are free text, kept
//! as written; an empty one reads as `None`. In the two reference fields
//! vMix's [`NULL_KEY`], in any spelling of that GUID, also reads as "no
//! reference".
//!
//! # Example
//!
//! ```
//! use grafton_vmix::preset::{Preset, ReferenceField};
//! use grafton_vmix::state::InputKind;
//!
//! let preset = Preset::parse(
//!     r#"<XML>
//!          <Version>9</Version>
//!          <Input Type="4000" Key="base-1" OriginalTitle="Feed 1"
//!                 NDISourceName="STUDIO-PC (Feed 1)" />
//!          <Input Type="22" Key="virtual-1" Title="Feed 1 Wide"
//!                 VirtualInputKey="base-1" />
//!        </XML>"#,
//! )?;
//!
//! let wide = preset.input("virtual-1").ok_or("missing input")?;
//! assert_eq!(wide.kind, Some(InputKind::Virtual));
//! let reference = wide.source_reference().ok_or("no reference")?;
//! assert_eq!(reference.field, ReferenceField::VirtualInputKey);
//!
//! let source = preset.source_of(wide).ok_or("unresolved")?;
//! assert_eq!(source.ndi_source_name.as_deref(), Some("STUDIO-PC (Feed 1)"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod xml;

use std::str::FromStr;

use crate::input_key::InputKey;
use crate::state::InputKind;
use crate::xml::{StructureError, duplicate_input_key, identifier, identifier_text};

/// The key vMix writes in a reference field that refers to no input, in its
/// canonical spelling. The reference fields read the null GUID as no
/// reference in every spelling that [`Preset::input`] treats as the same key:
/// braces, parentheses, no hyphens or hexadecimal fields, in either case.
pub const NULL_KEY: &str = "00000000-0000-0000-0000-000000000000";

/// A parsed preset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Preset {
    /// The `<Version>` element's direct text, `None` when it is absent or
    /// blank. A repeated `<Version>` reads as the first, and fails
    /// [`Preset::parse_strict`].
    pub version: Option<String>,
    /// Every top-level `<Input>`, in document order.
    pub inputs: Vec<PresetInput>,
}

impl Preset {
    /// Parse the text of a saved preset file.
    ///
    /// Unknown attributes and elements are ignored and a preset without
    /// inputs parses to an empty list. Any well-formed document rooted at
    /// `<XML>` parses.
    ///
    /// # Errors
    ///
    /// Fails when the text is not well-formed XML or its root element is not
    /// `<XML>`.
    pub fn parse(xml: &str) -> Result<Self, PresetError> {
        let raw: xml::RawPreset = crate::xml::parse(xml, "XML")?;
        Ok(Self::from(raw))
    }

    /// Parse a preset as [`Preset::parse`] does, refusing one that repeats
    /// `<Version>` or gives two inputs one key.
    ///
    /// Two keys are one key when [`Preset::input`] matches them alike, so
    /// that it could never find the second of them: two that spell one
    /// GUID, in whichever form and case each is written, and two that are no
    /// GUID and differ only in ASCII case. Inputs without a key are not
    /// compared.
    ///
    /// # Errors
    ///
    /// Fails on the documents [`Preset::parse`] refuses, and with
    /// [`PresetError::Structure`] holding
    /// [`StructureError::DuplicateElement`] for a repeated `<Version>`, or
    /// [`StructureError::DuplicateInputKey`] naming the key as the first of
    /// its inputs spells it.
    pub fn parse_strict(xml: &str) -> Result<Self, PresetError> {
        let raw: xml::RawPreset = crate::xml::parse(xml, "XML")?;
        if raw.version.repeated {
            return Err(StructureError::DuplicateElement("Version".to_owned()).into());
        }
        let preset = Self::from(raw);
        match duplicate_input_key(preset.inputs.iter().map(|input| input.key.as_str())) {
            Some(error) => Err(error.into()),
            None => Ok(preset),
        }
    }

    /// The first input with this key, `None` for an empty key. Two
    /// spellings of one GUID match, in whichever form and case each is
    /// written, and other keys are compared ignoring ASCII case. Preset
    /// inputs have no number, so the key is how to find one.
    #[must_use]
    pub fn input(&self, key: &str) -> Option<&PresetInput> {
        let key = InputKey::new(key)?;
        self.inputs.iter().find(|input| key.matches(&input.key))
    }

    /// The input a virtual input takes its picture from, following
    /// [`PresetInput::source_reference`].
    ///
    /// `None` when the input has no reference or no input has the referenced
    /// key.
    #[must_use]
    pub fn source_of(&self, input: &PresetInput) -> Option<&PresetInput> {
        let reference = input.source_reference()?;
        self.input(&reference.key)
    }
}

impl FromStr for Preset {
    type Err = PresetError;

    /// Parse the text as [`Preset::parse`] does.
    fn from_str(xml: &str) -> Result<Self, PresetError> {
        Self::parse(xml)
    }
}

impl From<xml::RawPreset> for Preset {
    fn from(raw: xml::RawPreset) -> Self {
        Self {
            version: identifier(raw.version.value.as_deref()),
            inputs: raw.inputs.into_iter().map(PresetInput::from).collect(),
        }
    }
}

/// One `<Input>` of a preset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct PresetInput {
    /// `Key`, the GUID that identifies the input. Empty when the input has
    /// none.
    pub key: String,
    /// `Type`, the input's type, `None` when the attribute is absent or
    /// blank.
    ///
    /// Presets spell a type as a numeric code, and only one code is
    /// established: `22`, a virtual input, reads as [`InputKind::Virtual`].
    /// Any other code reads as [`InputKind::Other`] with the code as
    /// written.
    pub kind: Option<InputKind>,
    /// `Title`, the name the operator gave the input, as written.
    pub title: Option<String>,
    /// `OriginalTitle`, the name vMix derived from the input's source, as
    /// written.
    pub original_title: Option<String>,
    /// `VirtualInputKey`, the key of the input a virtual input reframes.
    /// [`NULL_KEY`] reads as `None`.
    pub virtual_input_key: Option<String>,
    /// `ShaderSource`, the key of the input whose picture this input
    /// processes. [`NULL_KEY`] reads as `None`.
    pub shader_source: Option<String>,
    /// `PTZProvider`, the PTZ control protocol vMix uses for this input.
    pub ptz_provider: Option<String>,
    /// `PTZConnection`, the address vMix sends PTZ control to.
    pub ptz_connection: Option<String>,
    /// `NDISourceName`, the NDI source the input receives.
    pub ndi_source_name: Option<String>,
}

impl PresetInput {
    /// `VirtualInputKey` if set and not the null GUID, else `ShaderSource`
    /// likewise.
    #[must_use]
    pub fn source_reference(&self) -> Option<SourceReference> {
        let (key, field) = match (&self.virtual_input_key, &self.shader_source) {
            (Some(key), _) => (key, ReferenceField::VirtualInputKey),
            (None, Some(key)) => (key, ReferenceField::ShaderSource),
            (None, None) => return None,
        };
        Some(SourceReference {
            key: key.clone(),
            field,
        })
    }
}

impl From<xml::RawInput> for PresetInput {
    fn from(raw: xml::RawInput) -> Self {
        let title = |value: Option<String>| value.filter(|title| !title.is_empty());
        Self {
            key: identifier(raw.key.as_deref()).unwrap_or_default(),
            kind: identifier_text(raw.kind.as_deref()).map(input_kind),
            title: title(raw.title),
            original_title: title(raw.original_title),
            virtual_input_key: reference(raw.virtual_input_key.as_deref()),
            shader_source: reference(raw.shader_source.as_deref()),
            ptz_provider: identifier(raw.ptz_provider.as_deref()),
            ptz_connection: identifier(raw.ptz_connection.as_deref()),
            ndi_source_name: identifier(raw.ndi_source_name.as_deref()),
        }
    }
}

/// The kind a preset's `Type` code names: `22` is a virtual input, and any
/// other code is kept as written.
fn input_kind(code: &str) -> InputKind {
    if code == "22" {
        InputKind::Virtual
    } else {
        InputKind::from(code)
    }
}

/// A reference from one input to the input it takes its picture from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct SourceReference {
    /// The referenced input's key.
    pub key: String,
    /// The attribute the key came from.
    pub field: ReferenceField,
}

/// The attribute a [`SourceReference`] came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum ReferenceField {
    /// `VirtualInputKey`, which takes precedence.
    VirtualInputKey,
    /// `ShaderSource`, used when `VirtualInputKey` is unset.
    ShaderSource,
}

/// The text failed [`Preset::parse`] or [`Preset::parse_strict`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PresetError {
    /// The text is malformed XML, or its root element is not `<XML>`.
    #[error("{0}")]
    Xml(#[from] crate::XmlError),
    /// The document failed the checks in [`Preset::parse_strict`].
    #[error("{0}")]
    Structure(#[from] StructureError),
}

/// A reference field's value, with the null GUID in any spelling read as no
/// reference.
fn reference(value: Option<&str>) -> Option<String> {
    identifier(value).filter(|value| !InputKey::new(value).is_some_and(InputKey::is_null))
}

#[cfg(test)]
mod tests;
