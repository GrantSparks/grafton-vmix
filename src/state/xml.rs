//! Private serde mirror of the `XML` document.
//!
//! These types only drive quick-xml's deserializer and hold raw text;
//! [`super::State`] is built from them in one place, where each value is
//! read with the shared readers in [`crate::xml`]. Elements and attributes
//! the model does not know are skipped.
//!
//! Elements the model reads once are collected as sequences. The reader keeps
//! the first occurrence and records whether another was present. An
//! element that holds a value is read for its direct text, so markup inside
//! it never fails the document either.
//!
//! Attributes use quick-xml's `@name` convention; element content uses
//! `$value`.

use std::fmt;

use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::function::AudioBus;
use crate::xml::{First, direct_text};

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
    pub(super) fn duplicate_element(&self) -> Option<&str> {
        let repeated_playlist = self.playlist.repeated
            || self.playlist_alternate.repeated
            || (self.playlist.value.is_some() && self.playlist_alternate.value.is_some());
        [
            ("version", self.version.repeated),
            ("edition", self.edition.repeated),
            ("preset", self.preset.repeated),
            ("active", self.active.repeated),
            ("preview", self.preview.repeated),
            ("fadeToBlack", self.fade_to_black.repeated),
            ("recording", self.recording.repeated),
            ("streaming", self.streaming.repeated),
            ("external", self.external.repeated),
            ("playList", repeated_playlist),
            ("multiCorder", self.multi_corder.repeated),
            ("fullscreen", self.fullscreen.repeated),
            ("inputs", self.inputs.repeated),
            ("overlays", self.overlays.repeated),
            ("transitions", self.transitions.repeated),
            ("outputs", self.outputs.repeated),
            ("audio", self.audio.repeated),
            ("dynamic", self.dynamic.repeated),
        ]
        .into_iter()
        .find_map(|(field, repeated)| repeated.then_some(field))
        .or(self.audio.value.repeated.as_deref())
        .or_else(|| self.dynamic.value.duplicate_element())
        .or_else(|| self.mix.iter().find_map(RawMix::duplicate_element))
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
    #[serde(rename = "$value", default, deserialize_with = "direct_text")]
    pub(super) value: String,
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
    #[serde(rename = "$value", default, deserialize_with = "direct_text")]
    pub(super) input: String,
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
    fn duplicate_element(&self) -> Option<&'static str> {
        [
            ("dynamic/input1", self.input1.repeated),
            ("dynamic/input2", self.input2.repeated),
            ("dynamic/input3", self.input3.repeated),
            ("dynamic/input4", self.input4.repeated),
            ("dynamic/value1", self.value1.repeated),
            ("dynamic/value2", self.value2.repeated),
            ("dynamic/value3", self.value3.repeated),
            ("dynamic/value4", self.value4.repeated),
        ]
        .into_iter()
        .find_map(|(field, repeated)| repeated.then_some(field))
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
    fn duplicate_element(&self) -> Option<&'static str> {
        if self.active.repeated {
            Some("mix/active")
        } else {
            self.preview.repeated.then_some("mix/preview")
        }
    }
}
