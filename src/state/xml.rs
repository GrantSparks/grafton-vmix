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

use std::fmt;

use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::function::AudioBus;
use crate::xml::{
    DirectText, First, StructureError, duplicate_input_key, first_duplicate, identifier_text,
    number,
};

use super::{OutputId, OutputKind};

fn first_error<T>(element: &First<T>, path: &str) -> Option<StructureError> {
    if element.repeated {
        Some(StructureError::DuplicateElement(path.to_owned()))
    } else {
        element
            .has_children
            .then(|| StructureError::ChildElement(path.to_owned()))
    }
}

/// Declares a struct of the elements that an element holds once each, with
/// each element's name written once. From that name it derives the serde
/// field and the path that `State::parse_strict` reports when the element
/// repeats or, for a text element, has a child.
///
/// - `text` elements are read for their direct text. A `=> check` replaces
///   the generic check of that element, in its place in the order of checks,
///   with a function taking the struct.
/// - `nested` elements hold elements of their own.
/// - `unchecked` elements are read but have no check of their own, because
///   another element's `check` covers them. They are not in `TEXT_PATHS`.
/// - `rest` is any other field, written as a struct field.
///
/// The generated `element_error` reports the first error in that order, and
/// the test-only `TEXT_PATHS` and `NESTED_PATHS` list the paths checked.
macro_rules! elements {
    (
        $(#[$meta:meta])*
        struct $name:ident at $path:literal {
            text { $( $text:ident = $text_xml:literal $(=> $check:path)? ),* $(,)? }
            nested { $( $nested:ident : $nested_type:ty = $nested_xml:literal ),* $(,)? }
            unchecked { $( $unchecked:ident = $unchecked_xml:literal ),* $(,)? }
            rest { $($rest:tt)* }
        }
    ) => {
        $(#[$meta])*
        #[derive(Deserialize)]
        pub(super) struct $name {
            $(
                #[serde(rename = $text_xml, default, deserialize_with = "First::text")]
                pub(super) $text: First<Option<String>>,
            )*
            $(
                #[serde(rename = $nested_xml, default)]
                pub(super) $nested: First<$nested_type>,
            )*
            $(
                #[serde(rename = $unchecked_xml, default, deserialize_with = "First::text")]
                pub(super) $unchecked: First<Option<String>>,
            )*
            $($rest)*
        }

        impl $name {
            /// The first repeated element, or text element with a child.
            fn element_error(&self) -> Option<StructureError> {
                None
                    $( .or_else(|| element_error!(self, $text, concat!($path, $text_xml) $(, $check)?)) )*
                    $( .or_else(|| first_error(&self.$nested, concat!($path, $nested_xml))) )*
            }

            #[cfg(test)]
            pub(super) const TEXT_PATHS: &[&str] = &[
                $( concat!($path, $text_xml), )*
            ];

            #[cfg(test)]
            pub(super) const NESTED_PATHS: &[&str] = &[$( concat!($path, $nested_xml), )*];
        }
    };
}

/// One element's error: the generic check, or the struct's own `check`.
macro_rules! element_error {
    ($this:ident, $field:ident, $path:expr) => {
        first_error(&$this.$field, $path)
    };
    ($this:ident, $field:ident, $path:expr, $check:path) => {
        $check($this)
    };
}

elements! {
    struct RawState at "" {
        text {
            version = "version",
            edition = "edition",
            preset = "preset",
            active = "active",
            preview = "preview",
            fade_to_black = "fadeToBlack",
            recording = "recording",
            streaming = "streaming",
            external = "external",
            playlist = "playList" => RawState::playlist_error,
            multi_corder = "multiCorder",
            fullscreen = "fullscreen",
        }
        nested {
            inputs: RawInputs = "inputs",
            overlays: RawOverlays = "overlays",
            transitions: RawTransitions = "transitions",
            outputs: RawOutputs = "outputs",
            audio: RawAudio = "audio",
            dynamic: RawDynamic = "dynamic",
        }
        unchecked {
            playlist_alternate = "playlist",
        }
        rest {
            #[serde(default)]
            pub(super) mix: Vec<RawMix>,
        }
    }
}

impl RawState {
    /// `playList` and `playlist` are one element: either repeated, or both
    /// present, is a duplicate of the first.
    fn playlist_error(&self) -> Option<StructureError> {
        let repeated = self.playlist.repeated
            || self.playlist_alternate.repeated
            || (self.playlist.value.is_some() && self.playlist_alternate.value.is_some());
        if repeated {
            Some(StructureError::DuplicateElement("playList".to_owned()))
        } else {
            first_error(&self.playlist, "playList")
                .or_else(|| first_error(&self.playlist_alternate, "playlist"))
        }
    }

    pub(super) fn structure_error(&self) -> Option<StructureError> {
        self.element_error()
            .or_else(|| {
                self.audio
                    .value
                    .repeated
                    .as_deref()
                    .map(|path| StructureError::DuplicateElement(path.to_owned()))
            })
            .or_else(|| self.dynamic.value.element_error())
            .or_else(|| self.mix.iter().find_map(RawMix::element_error))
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
                    .then(|| StructureError::ChildElement("overlays/overlay".to_owned()))
            })
            .or_else(|| self.duplicate_collection_key())
    }

    fn duplicate_collection_key(&self) -> Option<StructureError> {
        let inputs = &self.inputs.value.input;
        let overlays = &self.overlays.value.overlay;
        let transitions = &self.transitions.value.transition;
        let outputs = &self.outputs.value.output;
        duplicate_number("input", inputs.iter().map(|input| input.number.as_deref()))
            .or_else(|| {
                duplicate_input_key(
                    inputs
                        .iter()
                        .filter_map(|input| identifier_text(input.key.as_deref())),
                )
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
                    Some(OutputId {
                        kind: OutputKind::from(identifier_text(output.kind.as_deref())?),
                        number: number(output.number.as_deref())?,
                    })
                }))
                .map(StructureError::DuplicateOutput)
            })
    }
}

fn duplicate_number<'a>(
    collection: &'static str,
    values: impl Iterator<Item = Option<&'a str>>,
) -> Option<StructureError> {
    first_duplicate(values.filter_map(number::<u32>))
        .map(|number| StructureError::DuplicateNumber { collection, number })
}

#[derive(Default, Deserialize)]
pub(super) struct RawInputs {
    #[serde(default)]
    pub(super) input: Vec<RawInput>,
}

/// Declares [`RawInput`] with the attributes that make an input carry audio
/// listed once, as `field = "@name"`. From that list it derives their serde
/// fields, [`RawInput::audio`], which is `Some` when any of them is present,
/// and the test-only `AUDIO_ATTRIBUTES`.
macro_rules! audio_attributes {
    (
        struct RawInput { $($fields:tt)* }
        audio { $( $audio:ident = $audio_xml:literal ),* $(,)? }
    ) => {
        #[derive(Deserialize)]
        pub(super) struct RawInput {
            $($fields)*
            $(
                #[serde(rename = $audio_xml)]
                pub(super) $audio: Option<String>,
            )*
        }

        /// An input's audio attributes as written.
        pub(super) struct RawAudioAttributes<'a> {
            $( pub(super) $audio: Option<&'a str>, )*
        }

        impl RawInput {
            /// The audio attributes, `Some` when the input carries any,
            /// readable or not.
            pub(super) fn audio(&self) -> Option<RawAudioAttributes<'_>> {
                let audio = RawAudioAttributes {
                    $( $audio: self.$audio.as_deref(), )*
                };
                [$(audio.$audio),*]
                    .iter()
                    .any(Option::is_some)
                    .then_some(audio)
            }

            #[cfg(test)]
            pub(super) const AUDIO_ATTRIBUTES: &[&str] = &[$($audio_xml),*];
        }
    };
}

audio_attributes! {
    struct RawInput {
        #[serde(rename = "@key")]
        pub(super) key: Option<String>,
        #[serde(rename = "@number")]
        pub(super) number: Option<String>,
        #[serde(rename = "@type")]
        pub(super) kind: Option<String>,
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
        /// Text and child elements in document order, so text split around
        /// child elements never repeats a field.
        #[serde(rename = "$value", default)]
        pub(super) content: Vec<RawInputContent>,
    }
    audio {
        muted = "@muted",
        volume = "@volume",
        balance = "@balance",
        solo = "@solo",
        solo_pfl = "@soloPFL",
        audio_buses = "@audiobusses",
        meter_left = "@meterF1",
        meter_right = "@meterF2",
        gain_db = "@gainDb",
    }
}

impl RawInput {
    fn structure_error(&self) -> Option<StructureError> {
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
                .then(|| StructureError::ChildElement(path.to_owned()))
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
    pub(super) kind: Option<String>,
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

elements! {
    #[derive(Default)]
    struct RawDynamic at "dynamic/" {
        text {
            input1 = "input1",
            input2 = "input2",
            input3 = "input3",
            input4 = "input4",
            value1 = "value1",
            value2 = "value2",
            value3 = "value3",
            value4 = "value4",
        }
        nested {}
        unchecked {}
        rest {}
    }
}

elements! {
    struct RawMix at "mix/" {
        text {
            active = "active",
            preview = "preview",
        }
        nested {}
        unchecked {}
        rest {
            #[serde(rename = "@number")]
            pub(super) number: Option<String>,
        }
    }
}
