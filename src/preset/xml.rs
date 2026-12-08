//! Private serde mirror of a saved preset.
//!
//! These types only drive quick-xml's deserializer and hold raw text;
//! [`super::Preset`] is built from them in one place, where each value is
//! read with the shared readers in [`crate::xml`]. Attributes use
//! quick-xml's `@name` convention. Root children other than `<Version>` and
//! `<Input>`, attributes the model does not know, and every child element of
//! an `<Input>` are skipped, so a child's own `Key` attribute can never stand
//! in for its input's. `<Version>` is read for the direct text of its first
//! occurrence, recording whether it was repeated for strict parsing.

use serde::Deserialize;

use crate::xml::First;

#[derive(Deserialize)]
pub(super) struct RawPreset {
    #[serde(rename = "Version", default, deserialize_with = "First::text")]
    pub(super) version: First<Option<String>>,
    #[serde(rename = "Input", default)]
    pub(super) inputs: Vec<RawInput>,
}

#[derive(Deserialize)]
pub(super) struct RawInput {
    #[serde(rename = "@Key")]
    pub(super) key: Option<String>,
    #[serde(rename = "@Type")]
    pub(super) input_type: Option<String>,
    #[serde(rename = "@Title")]
    pub(super) title: Option<String>,
    #[serde(rename = "@OriginalTitle")]
    pub(super) original_title: Option<String>,
    #[serde(rename = "@VirtualInputKey")]
    pub(super) virtual_input_key: Option<String>,
    #[serde(rename = "@ShaderSource")]
    pub(super) shader_source: Option<String>,
    #[serde(rename = "@PTZProvider")]
    pub(super) ptz_provider: Option<String>,
    #[serde(rename = "@PTZConnection")]
    pub(super) ptz_connection: Option<String>,
    #[serde(rename = "@NDISourceName")]
    pub(super) ndi_source_name: Option<String>,
}
