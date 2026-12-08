//! Private serde mirror of the `XML` document.
//!
//! These types only drive quick-xml's deserializer and hold raw text;
//! [`super::State`] is built from them in one place, where each value is
//! read with the shared readers in [`crate::xml`]. Elements and attributes
//! the model does not know are skipped.
//!
//! Elements the model reads once are collected as sequences. The reader keeps
//! the first occurrence and records whether another was present. Text fields
//! retain their joined text runs and record the presence of child elements
//! for strict state parsing.
//!
//! Attributes use quick-xml's `@name` convention; element content uses
//! `$value`.

use std::{
    collections::HashSet,
    fmt,
    hash::{Hash, Hasher},
};

use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::function::AudioBus;
use crate::xml::{DirectText, First, identifier_text, number};

#[derive(Debug, thiserror::Error)]
pub(super) enum StructureError<'a> {
    #[error("duplicate vMix state element {0}")]
    Duplicate(&'a str),
    #[error("vMix state element {0} contains a child element")]
    ChildElement(&'a str),
    #[error("duplicate vMix state {collection} number {number}")]
    DuplicateNumber {
        collection: &'static str,
        number: u32,
    },
    #[error("duplicate vMix state input key {0:?}")]
    DuplicateInputKey(&'a str),
    #[error("duplicate vMix state output type {output_type:?} number {number}")]
    DuplicateOutput { output_type: &'a str, number: u32 },
}

fn first_error<'a, T>(element: &First<T>, path: &'a str) -> Option<StructureError<'a>> {
    if element.repeated {
        Some(StructureError::Duplicate(path))
    } else {
        element
            .has_children
            .then_some(StructureError::ChildElement(path))
    }
}

#[derive(Deserialize)]
pub(super) struct RawState {
    #[serde(default, deserialize_with = "First::text")]
    pub(super) version: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) edition: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) preset: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) active: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) preview: First<Option<String>>,
    #[serde(rename = "fadeToBlack", default, deserialize_with = "First::text")]
    pub(super) fade_to_black: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) recording: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) streaming: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) external: First<Option<String>>,
    #[serde(rename = "playList", default, deserialize_with = "First::text")]
    pub(super) playlist: First<Option<String>>,
    #[serde(rename = "playlist", default, deserialize_with = "First::text")]
    pub(super) playlist_alternate: First<Option<String>>,
    #[serde(rename = "multiCorder", default, deserialize_with = "First::text")]
    pub(super) multi_corder: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) fullscreen: First<Option<String>>,
    #[serde(default)]
    pub(super) inputs: First<RawInputs>,
    #[serde(default)]
    pub(super) overlays: First<RawOverlays>,
    #[serde(default)]
    pub(super) transitions: First<RawTransitions>,
    #[serde(default)]
    pub(super) outputs: First<RawOutputs>,
    #[serde(default)]
    pub(super) audio: First<RawAudio>,
    #[serde(default)]
    pub(super) dynamic: First<RawDynamic>,
    #[serde(default)]
    pub(super) mix: Vec<RawMix>,
}

impl RawState {
    pub(super) fn structure_error(&self) -> Option<StructureError<'_>> {
        let repeated_playlist = self.playlist.repeated
            || self.playlist_alternate.repeated
            || (self.playlist.value.is_some() && self.playlist_alternate.value.is_some());
        let playlist_error = if repeated_playlist {
            Some(StructureError::Duplicate("playList"))
        } else {
            first_error(&self.playlist, "playList")
                .or_else(|| first_error(&self.playlist_alternate, "playlist"))
        };
        [
            first_error(&self.version, "version"),
            first_error(&self.edition, "edition"),
            first_error(&self.preset, "preset"),
            first_error(&self.active, "active"),
            first_error(&self.preview, "preview"),
            first_error(&self.fade_to_black, "fadeToBlack"),
            first_error(&self.recording, "recording"),
            first_error(&self.streaming, "streaming"),
            first_error(&self.external, "external"),
            playlist_error,
            first_error(&self.multi_corder, "multiCorder"),
            first_error(&self.fullscreen, "fullscreen"),
            first_error(&self.inputs, "inputs"),
            first_error(&self.overlays, "overlays"),
            first_error(&self.transitions, "transitions"),
            first_error(&self.outputs, "outputs"),
            first_error(&self.audio, "audio"),
            first_error(&self.dynamic, "dynamic"),
        ]
        .into_iter()
        .flatten()
        .next()
        .or_else(|| {
            self.audio
                .value
                .repeated
                .as_deref()
                .map(StructureError::Duplicate)
        })
        .or_else(|| self.dynamic.value.structure_error())
        .or_else(|| self.mix.iter().find_map(RawMix::structure_error))
        .or_else(|| {
            self.inputs
                .value
                .input
                .iter()
                .find_map(RawInput::structure_error)
        })
        .or_else(|| {
            self.overlays
                .value
                .overlay
                .iter()
                .any(|overlay| overlay.input.has_children)
                .then_some(StructureError::ChildElement("overlays/overlay"))
        })
        .or_else(|| self.duplicate_collection_key())
    }

    fn duplicate_collection_key(&self) -> Option<StructureError<'_>> {
        let inputs = &self.inputs.value.input;
        let overlays = &self.overlays.value.overlay;
        let transitions = &self.transitions.value.transition;
        let outputs = &self.outputs.value.output;
        duplicate_number("input", inputs.iter().map(|input| input.number.as_deref()))
            .or_else(|| {
                first_duplicate(
                    inputs
                        .iter()
                        .filter_map(|input| identifier_text(input.key.as_deref()))
                        .map(InputKey),
                )
                .map(|key| StructureError::DuplicateInputKey(key.0))
            })
            .or_else(|| {
                duplicate_number(
                    "overlay",
                    overlays.iter().map(|overlay| overlay.number.as_deref()),
                )
            })
            .or_else(|| {
                duplicate_number(
                    "transition",
                    transitions
                        .iter()
                        .map(|transition| transition.number.as_deref()),
                )
            })
            .or_else(|| duplicate_number("mix", self.mix.iter().map(|mix| mix.number.as_deref())))
            .or_else(|| {
                first_duplicate(outputs.iter().filter_map(|output| {
                    let output_type = identifier_text(output.output_type.as_deref())?;
                    let number = number(output.number.as_deref())?;
                    Some((output_type, number))
                }))
                .map(|(output_type, number)| StructureError::DuplicateOutput {
                    output_type,
                    number,
                })
            })
    }
}

fn duplicate_number<'a>(
    collection: &'static str,
    values: impl Iterator<Item = Option<&'a str>>,
) -> Option<StructureError<'static>> {
    first_duplicate(values.filter_map(number::<u32>))
        .map(|number| StructureError::DuplicateNumber { collection, number })
}

/// The first key that repeats an earlier one, as the earlier one is written.
fn first_duplicate<T: Eq + Hash>(mut keys: impl Iterator<Item = T>) -> Option<T> {
    let mut seen = HashSet::new();
    keys.find_map(|key| seen.replace(key))
}

/// An input key as [`super::State::find_input`] matches it: two keys that
/// spell one GUID are one key, in whichever form and case each is written,
/// and so are two keys that are no GUID and differ only in ASCII case.
struct InputKey<'a>(&'a str);

impl PartialEq for InputKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (super::guid(self.0), super::guid(other.0)) {
            (Some(one), Some(other)) => one == other,
            (None, None) => self.0.eq_ignore_ascii_case(other.0),
            _ => false,
        }
    }
}

impl Eq for InputKey<'_> {}

impl Hash for InputKey<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match super::guid(self.0) {
            Some(guid) => state.write_u128(guid),
            None => {
                for byte in self.0.bytes() {
                    state.write_u8(byte.to_ascii_lowercase());
                }
            }
        }
    }
}

#[derive(Default, Deserialize)]
pub(super) struct RawInputs {
    #[serde(default)]
    pub(super) input: Vec<RawInput>,
}

#[derive(Deserialize)]
pub(super) struct RawInput {
    #[serde(rename = "@key")]
    pub(super) key: Option<String>,
    #[serde(rename = "@number")]
    pub(super) number: Option<String>,
    #[serde(rename = "@type")]
    pub(super) input_type: Option<String>,
    #[serde(rename = "@title")]
    pub(super) title: Option<String>,
    #[serde(rename = "@shortTitle")]
    pub(super) short_title: Option<String>,
    #[serde(rename = "@state")]
    pub(super) state: Option<String>,
    #[serde(rename = "@position")]
    pub(super) position: Option<String>,
    #[serde(rename = "@duration")]
    pub(super) duration: Option<String>,
    #[serde(rename = "@loop")]
    pub(super) looping: Option<String>,
    #[serde(rename = "@selectedIndex")]
    pub(super) selected_index: Option<String>,
    #[serde(rename = "@muted")]
    pub(super) muted: Option<String>,
    #[serde(rename = "@volume")]
    pub(super) volume: Option<String>,
    #[serde(rename = "@balance")]
    pub(super) balance: Option<String>,
    #[serde(rename = "@solo")]
    pub(super) solo: Option<String>,
    #[serde(rename = "@soloPFL")]
    pub(super) solo_pfl: Option<String>,
    #[serde(rename = "@audiobusses")]
    pub(super) audio_buses: Option<String>,
    #[serde(rename = "@meterF1")]
    pub(super) meter_left: Option<String>,
    #[serde(rename = "@meterF2")]
    pub(super) meter_right: Option<String>,
    #[serde(rename = "@gainDb")]
    pub(super) gain_db: Option<String>,
    /// Text and child elements in document order, so text split around
    /// child elements never repeats a field.
    #[serde(rename = "$value", default)]
    pub(super) content: Vec<RawInputContent>,
}

impl RawInput {
    /// Whether the input carries any audio attribute, readable or not.
    pub(super) fn has_audio(&self) -> bool {
        [
            &self.muted,
            &self.volume,
            &self.balance,
            &self.solo,
            &self.solo_pfl,
            &self.audio_buses,
            &self.meter_left,
            &self.meter_right,
            &self.gain_db,
        ]
        .iter()
        .any(|attribute| attribute.is_some())
    }

    fn structure_error(&self) -> Option<StructureError<'static>> {
        self.content.iter().find_map(|content| {
            let (path, field) = match content {
                RawInputContent::TextField(field) => ("inputs/input/text", field),
                RawInputContent::ColorField(field) => ("inputs/input/color", field),
                RawInputContent::ImageField(field) => ("inputs/input/image", field),
                RawInputContent::Text(_) | RawInputContent::Other => return None,
            };
            field
                .value
                .has_children
                .then_some(StructureError::ChildElement(path))
        })
    }
}

/// One piece of an input's content.
#[derive(Deserialize)]
pub(super) enum RawInputContent {
    /// A run of element text.
    #[serde(rename = "$text")]
    Text(String),
    /// A title text field.
    #[serde(rename = "text")]
    TextField(RawTitleField),
    /// A title colour field.
    #[serde(rename = "color")]
    ColorField(RawTitleField),
    /// A title image field.
    #[serde(rename = "image")]
    ImageField(RawTitleField),
    /// An element the model does not read.
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub(super) struct RawTitleField {
    #[serde(rename = "@index")]
    pub(super) index: Option<String>,
    #[serde(rename = "@name")]
    pub(super) name: Option<String>,
    #[serde(rename = "$value", default)]
    pub(super) value: DirectText,
}

#[derive(Default, Deserialize)]
pub(super) struct RawOverlays {
    #[serde(default)]
    pub(super) overlay: Vec<RawOverlay>,
}

#[derive(Deserialize)]
pub(super) struct RawOverlay {
    #[serde(rename = "@number")]
    pub(super) number: Option<String>,
    #[serde(rename = "$value", default)]
    pub(super) input: DirectText,
}

#[derive(Default, Deserialize)]
pub(super) struct RawTransitions {
    #[serde(default)]
    pub(super) transition: Vec<RawTransition>,
}

#[derive(Deserialize)]
pub(super) struct RawTransition {
    #[serde(rename = "@number")]
    pub(super) number: Option<String>,
    #[serde(rename = "@effect")]
    pub(super) effect: Option<String>,
    #[serde(rename = "@duration")]
    pub(super) duration: Option<String>,
}

#[derive(Default, Deserialize)]
pub(super) struct RawOutputs {
    #[serde(default)]
    pub(super) output: Vec<RawOutput>,
}

#[derive(Deserialize)]
pub(super) struct RawOutput {
    #[serde(rename = "@number")]
    pub(super) number: Option<String>,
    #[serde(rename = "@type")]
    pub(super) output_type: Option<String>,
    #[serde(rename = "@source")]
    pub(super) source: Option<String>,
    #[serde(rename = "@inputNumber")]
    pub(super) input: Option<String>,
    #[serde(rename = "@mix")]
    pub(super) mix: Option<String>,
    #[serde(rename = "@ndi")]
    pub(super) ndi: Option<String>,
}

/// `<audio>`: the master bus and the auxiliary buses, each kept once, the
/// first occurrence winning, and the buses in document order.
#[derive(Default)]
pub(super) struct RawAudio {
    pub(super) master: Option<RawAudioBus>,
    pub(super) buses: Vec<(AudioBus, RawAudioBus)>,
    repeated: Option<String>,
}

/// The attributes of `<master>` and of `<busA>` to `<busG>`; each element
/// carries the ones that apply to it.
#[derive(Deserialize)]
pub(super) struct RawAudioBus {
    #[serde(rename = "@volume")]
    pub(super) volume: Option<String>,
    #[serde(rename = "@muted")]
    pub(super) muted: Option<String>,
    #[serde(rename = "@meterF1")]
    pub(super) meter_left: Option<String>,
    #[serde(rename = "@meterF2")]
    pub(super) meter_right: Option<String>,
    #[serde(rename = "@headphonesVolume")]
    pub(super) headphones_volume: Option<String>,
    #[serde(rename = "@solo")]
    pub(super) solo: Option<String>,
    #[serde(rename = "@sendToMaster")]
    pub(super) send_to_master: Option<String>,
}

impl<'de> Deserialize<'de> for RawAudio {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(AudioVisitor)
    }
}

struct AudioVisitor;

impl<'de> Visitor<'de> for AudioVisitor {
    type Value = RawAudio;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("audio buses")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<RawAudio, A::Error> {
        let mut audio = RawAudio::default();
        while let Some(name) = map.next_key::<String>()? {
            if name == "master" {
                let master = map.next_value::<RawAudioBus>()?;
                if audio.master.is_some() {
                    audio
                        .repeated
                        .get_or_insert_with(|| "audio/master".to_owned());
                }
                audio.master.get_or_insert(master);
            } else if let Some(bus) = bus_element(&name) {
                let raw = map.next_value::<RawAudioBus>()?;
                if audio.buses.iter().any(|(seen, _)| *seen == bus) {
                    audio
                        .repeated
                        .get_or_insert_with(|| format!("audio/{name}"));
                } else {
                    audio.buses.push((bus, raw));
                }
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(audio)
    }
}

/// The bus an element named `busA` to `busG` describes.
fn bus_element(name: &str) -> Option<AudioBus> {
    let letter = name.strip_prefix("bus")?;
    AudioBus::ALL
        .into_iter()
        .find(|bus| letter.chars().eq([bus.letter()]))
}

#[derive(Default, Deserialize)]
pub(super) struct RawDynamic {
    #[serde(default, deserialize_with = "First::text")]
    pub(super) input1: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) input2: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) input3: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) input4: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) value1: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) value2: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) value3: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) value4: First<Option<String>>,
}

impl RawDynamic {
    fn structure_error(&self) -> Option<StructureError<'static>> {
        [
            first_error(&self.input1, "dynamic/input1"),
            first_error(&self.input2, "dynamic/input2"),
            first_error(&self.input3, "dynamic/input3"),
            first_error(&self.input4, "dynamic/input4"),
            first_error(&self.value1, "dynamic/value1"),
            first_error(&self.value2, "dynamic/value2"),
            first_error(&self.value3, "dynamic/value3"),
            first_error(&self.value4, "dynamic/value4"),
        ]
        .into_iter()
        .flatten()
        .next()
    }
}

#[derive(Deserialize)]
pub(super) struct RawMix {
    #[serde(rename = "@number")]
    pub(super) number: Option<String>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) active: First<Option<String>>,
    #[serde(default, deserialize_with = "First::text")]
    pub(super) preview: First<Option<String>>,
}

impl RawMix {
    fn structure_error(&self) -> Option<StructureError<'static>> {
        first_error(&self.active, "mix/active")
            .or_else(|| first_error(&self.preview, "mix/preview"))
    }
}
