//! The vMix state document returned by the `XML` command.
//!
//! [`State::parse`] turns the document into plain Rust types. Parsing is
//! lenient value by value, so one odd value never costs the whole document.
//! A value vMix did not report, or reported unreadably, is `None`: a flag
//! such as [`State::recording`], a gain such as [`Master::volume`], a time
//! such as [`Input::position`]. The model never invents `false` or `0` for
//! one. Identity and naming fields, such as an input's number, key and
//! title, fall back to the documented defaults instead. Elements the model
//! does not know are skipped. Only XML that is not well formed, or a
//! document not rooted at `<vmix>`, fails.
//!
//! The model covers every element and attribute in the documents captured
//! from vMix 29.0.0.47 that ship with this crate's tests; the `corpus`
//! integration test checks every path against the model. It also reads
//! three parts of the vMix document format that those captures do not
//! contain, so that what the crate's functions set can be read back: the
//! auxiliary buses `<busA>` to `<busG>` ([`Audio::buses`]), image title
//! fields ([`TitleFieldKind::Image`]) and the extra mixes `<mix>`
//! ([`State::mixes`]).
//!
//! # Volumes
//!
//! vMix reports an audio `volume` as a gain from 0 to 100, which is 100 times
//! the fourth power of the fader position. `SetVolume` and the vMix user
//! interface use the fader position. [`InputAudio::level`],
//! [`Master::level`] and [`Bus::level`] convert: a gain of 6.25 is a fader
//! position of 50. Each is `None` when the gain is.
//!
//! # Building a state
//!
//! Every struct here is `#[non_exhaustive]`, so code outside this crate
//! cannot build one with a struct literal. Start from `Default`, or from
//! [`Bus::new`] or [`TitleField::new`], which take what the value is, and
//! assign the fields:
//!
//! ```
//! use std::time::Duration;
//!
//! use grafton_vmix::State;
//! use grafton_vmix::function::AudioBus;
//! use grafton_vmix::state::{Bus, Input, InputAudio, InputState, Master};
//!
//! let mut audio = InputAudio::default();
//! audio.muted = Some(false);
//! audio.volume = Some(6.25);
//!
//! let mut input = Input::default();
//! input.number = 1;
//! input.key = "a1".to_owned();
//! input.title = "Camera 1".to_owned();
//! input.state = InputState::Running;
//! input.position = Some(Duration::ZERO);
//! input.audio = Some(audio);
//!
//! let mut master = Master::default();
//! master.volume = Some(100.0);
//! master.muted = Some(false);
//!
//! let mut bus = Bus::new(AudioBus::A);
//! bus.volume = Some(31.64063);
//! bus.send_to_master = Some(true);
//!
//! let mut state = State::default();
//! state.program = Some(1);
//! state.inputs.push(input);
//! state.audio.master = Some(master);
//! state.audio.buses.push(bus);
//!
//! let camera = state.program_input().expect("input 1 is on Program");
//! assert_eq!(camera.title, "Camera 1");
//! assert_eq!(camera.audio.as_ref().and_then(InputAudio::level), Some(50.0));
//! assert_eq!(camera.duration, None);
//! assert_eq!(state.audio.bus(AudioBus::A).and_then(Bus::level), Some(75.0));
//! let master = state.audio.master.expect("master audio");
//! assert_eq!((master.level(), master.headphones_level()), (Some(100.0), None));
//! assert_eq!(state.recording, None);
//! assert_eq!(state.tally().as_str(), "1");
//! ```

use std::str::FromStr;
use std::time::Duration;

use crate::function::{AudioBus, InputRef, MixBus, TransitionButton};
use crate::tally::{Tally, TallyState};
use crate::xml::{boolean, identifier, number, real};

mod xml;

/// The whole vMix state document.
///
/// A value vMix did not report, or reported unreadably, is `None`. The
/// identity and naming fields, here the version and edition, fall back to
/// their documented defaults instead.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct State {
    /// vMix version, such as `29.0.0.47`; empty if it was missing.
    pub version: String,
    /// vMix edition, such as `Max`; empty if it was missing.
    pub edition: String,
    /// Path of the loaded preset file, `None` when the project is unsaved.
    pub preset: Option<String>,
    /// Input number on Program, `None` when there is none. vMix writes it as
    /// `<active>`.
    pub program: Option<u32>,
    /// Input number on Preview, `None` when there is none.
    pub preview: Option<u32>,
    /// Whether Fade to Black is on, `None` when `<fadeToBlack>` is absent or
    /// unreadable.
    pub fade_to_black: Option<bool>,
    /// Whether recording is on, `None` when `<recording>` is absent or
    /// unreadable.
    pub recording: Option<bool>,
    /// Whether streaming is on, `None` when `<streaming>` is absent or
    /// unreadable.
    pub streaming: Option<bool>,
    /// Whether external output is on, `None` when `<external>` is absent or
    /// unreadable.
    pub external: Option<bool>,
    /// Whether the playlist is running, `None` when `<playList>` is absent
    /// or unreadable.
    pub playlist: Option<bool>,
    /// Whether MultiCorder is recording, `None` when `<multiCorder>` is
    /// absent or unreadable.
    pub multi_corder: Option<bool>,
    /// Whether fullscreen output is on, `None` when `<fullscreen>` is absent
    /// or unreadable.
    pub fullscreen: Option<bool>,
    /// Inputs in the order vMix lists them.
    pub inputs: Vec<Input>,
    /// Overlay channels.
    pub overlays: Vec<Overlay>,
    /// The four transition buttons.
    pub transitions: Vec<Transition>,
    /// Output routing.
    pub outputs: Vec<Output>,
    /// Master and auxiliary bus audio.
    pub audio: Audio,
    /// Dynamic input and value slots used by scripting.
    pub dynamic: Dynamic,
    /// The mixes other than the main one (`<mix>`), in document order.
    pub mixes: Vec<Mix>,
}

impl State {
    /// Parse an `XML` state document.
    ///
    /// Each value is read on its own, so one odd value never fails the
    /// document, and text follows one rule:
    ///
    /// - Identifiers, numbers and booleans are read through surrounding
    ///   whitespace. One that is absent or unreadable reads as `None`, or
    ///   for an identity or naming field as the documented default. The
    ///   identifiers are the version, edition and preset path, an input's
    ///   key, type, state and bus list, a title field's name, a
    ///   transition's effect, and an output's type and source. Booleans are
    ///   `True` or `False` in any ASCII case. A blank value is unreadable,
    ///   and so is a boolean spelled any other way and a number that does
    ///   not parse, is out of range or is not finite.
    /// - Free text is kept as written: an input's title, short title and
    ///   text, a title field's value, and the dynamic slots. Element text
    ///   that is only whitespace reads as empty, because the XML reader
    ///   drops it.
    ///
    /// Entities are decoded in both. A leading byte order mark is skipped,
    /// and CRLF line endings read like LF.
    ///
    /// vMix writes each element once, but a document that repeats one still
    /// parses: where the model holds one value, such as `<active>`,
    /// `<inputs>` or `<busA>`, the first occurrence wins and later ones are
    /// dropped. An element that holds markup where a value belongs reads as
    /// its direct text: its own text runs joined, child elements skipped.
    /// That is also how an input's text, split around its title fields, is
    /// read.
    /// The playlist accepts both `<playList>` and `<playlist>` and
    /// prefers `<playList>` when both are present. Use
    /// [`State::parse_unique`] to reject repeated single-value elements,
    /// child elements inside scalar text fields, and duplicate collection
    /// identifiers.
    ///
    /// # Errors
    ///
    /// Fails when the document is not well-formed XML, or when its root
    /// element is not `<vmix>`.
    pub fn parse(document: &str) -> Result<Self, ParseError> {
        Self::parse_document(document, false)
    }

    /// Parse an `XML` state document with unique fields and identifiers.
    ///
    /// Uniqueness applies to modeled children of `<vmix>` with a single
    /// value, the master and each lettered bus in `<audio>`, individual
    /// `<dynamic>` slots, and the two buses within each `<mix>`. The two
    /// playlist spellings count as one field.
    ///
    /// Text-only fields accept text and CDATA and reject child elements.
    /// This applies to top-level scalar fields such as `<active>` and
    /// `<preset>`, dynamic slots, the bus fields of a mix, overlay input
    /// numbers, and input title field values.
    ///
    /// Collections retain their document order. Inputs may not repeat a
    /// number or key, and overlays, transitions and mixes may not repeat a
    /// number. Two keys that differ only in ASCII case repeat a key:
    /// [`State::find_input`] matches a key in either case, so it could never
    /// select the second of them by its key. An output is identified by its
    /// type and number together.
    /// Input titles can repeat. Identifiers use the same normalization as
    /// [`State::parse`], and missing or unreadable identifiers are skipped
    /// by the uniqueness check. Missing values, unreadable values and
    /// extensions inside containers otherwise follow [`State::parse`].
    ///
    /// # Errors
    ///
    /// Fails on the same documents as [`State::parse`] and on documents
    /// that repeat a modeled single-value element or collection identifier,
    /// or put child elements inside a modeled text-only field.
    pub fn parse_unique(document: &str) -> Result<Self, ParseError> {
        Self::parse_document(document, true)
    }

    fn parse_document(document: &str, unique: bool) -> Result<Self, ParseError> {
        let raw: xml::RawState =
            crate::xml::parse(document, "vmix").map_err(|error| ParseError(error.to_string()))?;
        if unique && let Some(error) = raw.structure_error() {
            return Err(ParseError(error.to_string()));
        }
        Ok(Self::from(raw))
    }

    /// The input with this number.
    #[must_use]
    pub fn input(&self, number: u32) -> Option<&Input> {
        self.inputs.iter().find(|input| input.number == number)
    }

    /// The input an `Input` parameter would select.
    ///
    /// vMix resolves the parameter in one namespace, whichever
    /// [`InputRef`] variant rendered it: the first input in document order
    /// whose number, key or title is the token is selected. A key matches
    /// in either ASCII case and a title only as written.
    ///
    /// The `output-sources-20261207` capture shows each of these on one
    /// input: `SetOutput2 Value=Input&Input=<token>` showed input 1 for its
    /// number, for its key as the document spells it (`output2-input-key`)
    /// and in upper case (`output2-input-key-other-case`), and for its
    /// title (`output2-input-title`), and changed nothing for that title in
    /// the other case (`output2-input-title-other-case`). The
    /// `edges-20261123` capture shows a title selecting its input too
    /// (`PreviewInput Input=NDI+Camera3+%28Chan+1%29` put input 3 on
    /// Preview). No capture sends a title that several inputs share,
    /// although the `edges-20261123` documents give up to four inputs one
    /// title, so for those this follows the captured rule as written: the
    /// first in document order.
    ///
    /// No capture sends an empty token, `0` or `-1` either. Here an empty
    /// token selects no input, and `0` or `-1` selects one only where it is
    /// that input's key or title, while vMix's developer documentation says
    /// that "0 can be used for Preview and -1 for Active".
    #[must_use]
    pub fn find_input(&self, input: &InputRef) -> Option<&Input> {
        let token = input.to_string();
        if token.is_empty() {
            return None;
        }
        // Only the decimal form a number is written in selects it.
        let number = token
            .parse::<u32>()
            .ok()
            .filter(|number| *number != 0 && number.to_string() == token);
        self.inputs.iter().find(|candidate| {
            number == Some(candidate.number)
                || candidate.key.eq_ignore_ascii_case(&token)
                || candidate.title == token
        })
    }

    /// The input on Program.
    #[must_use]
    pub fn program_input(&self) -> Option<&Input> {
        self.program.and_then(|number| self.input(number))
    }

    /// The input on Preview.
    #[must_use]
    pub fn preview_input(&self) -> Option<&Input> {
        self.preview.and_then(|number| self.input(number))
    }

    /// A transition button.
    #[must_use]
    pub fn transition(&self, button: TransitionButton) -> Option<&Transition> {
        self.transitions
            .iter()
            .find(|transition| transition.number == button.number())
    }

    /// Overlay channel `number`. An
    /// [`OverlayChannel`](crate::function::OverlayChannel) converts with
    /// `.into()`; the documents also list channels past 8 (see
    /// [`Overlay::number`]).
    #[must_use]
    pub fn overlay(&self, number: u32) -> Option<&Overlay> {
        self.overlays
            .iter()
            .find(|overlay| overlay.number == number)
    }

    /// Mix `number`, one of [`State::mixes`]. The main mix is
    /// [`State::program`] and [`State::preview`].
    #[must_use]
    pub fn mix(&self, number: u32) -> Option<&Mix> {
        self.mixes.iter().find(|mix| mix.number == number)
    }

    /// The tally this document shows, covering every listed input.
    ///
    /// An input is Program (`1`) when it is on [`State::program`] or shown
    /// on any overlay channel, otherwise Preview (`2`) when it is on
    /// [`State::preview`], otherwise off. That matches the tally vMix sends:
    /// in `outputs-20261123`, with input 1 on Program, input 2 on Preview
    /// and overlay channel 1 showing input 2, vMix sent `TALLY OK 110`.
    /// Reading the tally this way keeps input numbers and bus state from the
    /// same instant.
    ///
    /// The document cannot show everything vMix tallies. vMix also reports
    /// indirect sources as on air, such as the camera a virtual input on
    /// Program takes its picture from: in `edges-20261123`, with virtual
    /// input 8 on Program and its source, input 2, on Preview, vMix sent
    /// `TALLY OK 010000010…` where this method gives `020000010…`. And
    /// as a transition starts, the document and vMix's tally can disagree
    /// for a moment: in `cut-during-fade-20261123` vMix tallied the input
    /// fading in as Program while the document still had it on Preview, and
    /// in `media-stinger-target-20261123` the document listed a GT stinger
    /// on overlay channel 9 a few snapshots before vMix tallied it. The
    /// tally vMix sends, from `Client::tally` or a tally subscription, is the
    /// authority.
    #[must_use]
    pub fn tally(&self) -> Tally {
        let overlaid = |number| {
            self.overlays
                .iter()
                .any(|overlay| overlay.input == Some(number))
        };
        let covered = self
            .inputs
            .iter()
            .map(|input| input.number)
            .chain(self.program)
            .chain(self.preview)
            .chain(self.overlays.iter().filter_map(|overlay| overlay.input))
            .max()
            .unwrap_or(0);
        Tally::from_states((1..=covered).map(|number| {
            if self.program == Some(number) || overlaid(number) {
                TallyState::Program
            } else if self.preview == Some(number) {
                TallyState::Preview
            } else {
                TallyState::Off
            }
        }))
    }
}

impl FromStr for State {
    type Err = ParseError;

    /// Parse the document as [`State::parse`] does.
    fn from_str(document: &str) -> Result<Self, ParseError> {
        Self::parse(document)
    }
}

/// The number of the input a bus, an overlay channel or an output shows,
/// `None` for 0 (no input) or an unreadable value.
fn shown_input(value: Option<&str>) -> Option<u32> {
    number(value).filter(|number| *number != 0)
}

/// Milliseconds as a duration, `None` when absent or unreadable.
fn millis(value: Option<&str>) -> Option<Duration> {
    number(value).map(Duration::from_millis)
}

impl From<xml::RawState> for State {
    fn from(raw: xml::RawState) -> Self {
        let dynamic = raw.dynamic.value;
        let playlist = raw.playlist.value.or(raw.playlist_alternate.value);
        let audio = raw.audio.value;
        Self {
            version: identifier(raw.version.value.as_deref()).unwrap_or_default(),
            edition: identifier(raw.edition.value.as_deref()).unwrap_or_default(),
            preset: identifier(raw.preset.value.as_deref()),
            program: shown_input(raw.active.value.as_deref()),
            preview: shown_input(raw.preview.value.as_deref()),
            fade_to_black: boolean(raw.fade_to_black.value.as_deref()),
            recording: boolean(raw.recording.value.as_deref()),
            streaming: boolean(raw.streaming.value.as_deref()),
            external: boolean(raw.external.value.as_deref()),
            playlist: boolean(playlist.as_deref()),
            multi_corder: boolean(raw.multi_corder.value.as_deref()),
            fullscreen: boolean(raw.fullscreen.value.as_deref()),
            inputs: raw
                .inputs
                .value
                .input
                .into_iter()
                .map(Input::from)
                .collect(),
            overlays: raw
                .overlays
                .value
                .overlay
                .into_iter()
                .map(|overlay| Overlay {
                    number: number(overlay.number.as_deref()).unwrap_or(0),
                    input: shown_input(Some(&overlay.input.value)),
                })
                .collect(),
            transitions: raw
                .transitions
                .value
                .transition
                .into_iter()
                .map(|transition| Transition {
                    number: number(transition.number.as_deref()).unwrap_or(0),
                    effect: identifier(transition.effect.as_deref()).unwrap_or_default(),
                    duration: millis(transition.duration.as_deref()),
                })
                .collect(),
            outputs: raw
                .outputs
                .value
                .output
                .into_iter()
                .map(|output| Output {
                    number: number(output.number.as_deref()).unwrap_or(0),
                    output_type: identifier(output.output_type.as_deref()).unwrap_or_default(),
                    source: identifier(output.source.as_deref()).unwrap_or_default(),
                    input: shown_input(output.input.as_deref()),
                    mix: number(output.mix.as_deref()),
                    ndi: boolean(output.ndi.as_deref()),
                })
                .collect(),
            audio: Audio {
                master: audio.master.map(|master| Master {
                    volume: real(master.volume.as_deref()),
                    muted: boolean(master.muted.as_deref()),
                    headphones_volume: real(master.headphones_volume.as_deref()),
                    meter_left: real(master.meter_left.as_deref()),
                    meter_right: real(master.meter_right.as_deref()),
                }),
                buses: audio
                    .buses
                    .into_iter()
                    .map(|(bus, raw)| Bus {
                        bus,
                        volume: real(raw.volume.as_deref()),
                        muted: boolean(raw.muted.as_deref()),
                        meter_left: real(raw.meter_left.as_deref()),
                        meter_right: real(raw.meter_right.as_deref()),
                        solo: boolean(raw.solo.as_deref()),
                        send_to_master: boolean(raw.send_to_master.as_deref()),
                    })
                    .collect(),
            },
            dynamic: Dynamic {
                inputs: [
                    dynamic.input1.value,
                    dynamic.input2.value,
                    dynamic.input3.value,
                    dynamic.input4.value,
                ]
                .map(Option::unwrap_or_default),
                values: [
                    dynamic.value1.value,
                    dynamic.value2.value,
                    dynamic.value3.value,
                    dynamic.value4.value,
                ]
                .map(Option::unwrap_or_default),
            },
            mixes: raw
                .mix
                .into_iter()
                .map(|mix| Mix {
                    number: number(mix.number.as_deref()).unwrap_or(0),
                    program: shown_input(mix.active.value.as_deref()),
                    preview: shown_input(mix.preview.value.as_deref()),
                })
                .collect(),
        }
    }
}

/// One input.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Input {
    /// 1-based input number. vMix always reports it; 0 if it was missing.
    pub number: u32,
    /// Key (a GUID) that identifies the input while it exists; empty if it
    /// was missing.
    pub key: String,
    /// Input type as vMix spells it, such as `NDI`, `Virtual`, `Colour`,
    /// `Blank` or `GT`; empty if it was missing. See [`Input::kind`].
    pub input_type: String,
    /// Title; empty if it was missing.
    pub title: String,
    /// Short title; empty if it was missing.
    pub short_title: String,
    /// The element's text content: the displayed title, or the file name
    /// for file-based inputs.
    pub text: String,
    /// Playback state, [`InputState::Unknown`] when it was absent or blank.
    pub state: InputState,
    /// Playback position, `None` when the `position` attribute is absent or
    /// unreadable.
    #[cfg_attr(feature = "serde", serde(default, with = "crate::millis::option"))]
    #[cfg_attr(feature = "schemars", schemars(with = "Option<u64>"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number | null"))]
    pub position: Option<Duration>,
    /// Media duration, zero for live sources; `None` when the `duration`
    /// attribute is absent or unreadable.
    #[cfg_attr(feature = "serde", serde(default, with = "crate::millis::option"))]
    #[cfg_attr(feature = "schemars", schemars(with = "Option<u64>"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number | null"))]
    pub duration: Option<Duration>,
    /// Whether playback loops, `None` when the `loop` attribute is absent or
    /// unreadable.
    pub looping: Option<bool>,
    /// Selected item index, for inputs that have items.
    pub selected_index: Option<u32>,
    /// Audio settings, for inputs that carry audio.
    ///
    /// `Some` when the input has any of the audio attributes `muted`,
    /// `volume`, `balance`, `solo`, `soloPFL`, `audiobusses`, `meterF1`,
    /// `meterF2` and `gainDb`, even one that does not read; each value is
    /// then `None` on its own when its attribute is absent or unreadable.
    /// `None` when the input has none of them.
    pub audio: Option<InputAudio>,
    /// Title fields, for title inputs, in document order.
    pub fields: Vec<TitleField>,
}

impl Input {
    /// The input type as a known kind.
    #[must_use]
    pub fn kind(&self) -> InputKind {
        InputKind::of(&self.input_type)
    }
}

impl From<xml::RawInput> for Input {
    fn from(raw: xml::RawInput) -> Self {
        let audio = raw.has_audio().then(|| InputAudio {
            muted: boolean(raw.muted.as_deref()),
            volume: real(raw.volume.as_deref()),
            balance: real(raw.balance.as_deref()),
            solo: boolean(raw.solo.as_deref()),
            solo_pfl: boolean(raw.solo_pfl.as_deref()),
            buses: identifier(raw.audio_buses.as_deref())
                .map(|buses| parse_buses(&buses))
                .unwrap_or_default(),
            meter_left: real(raw.meter_left.as_deref()),
            meter_right: real(raw.meter_right.as_deref()),
            gain_db: real(raw.gain_db.as_deref()),
        });
        let mut text = String::new();
        let mut fields = Vec::new();
        for content in raw.content {
            let (kind, field) = match content {
                xml::RawInputContent::Text(run) => {
                    text.push_str(&run);
                    continue;
                }
                xml::RawInputContent::TextField(field) => (TitleFieldKind::Text, field),
                xml::RawInputContent::ColorField(field) => (TitleFieldKind::Color, field),
                xml::RawInputContent::ImageField(field) => (TitleFieldKind::Image, field),
                xml::RawInputContent::Other => continue,
            };
            fields.push(TitleField {
                kind,
                index: number(field.index.as_deref()).unwrap_or(0),
                name: identifier(field.name.as_deref()).unwrap_or_default(),
                value: field.value.value,
            });
        }
        Self {
            number: number(raw.number.as_deref()).unwrap_or(0),
            key: identifier(raw.key.as_deref()).unwrap_or_default(),
            input_type: identifier(raw.input_type.as_deref()).unwrap_or_default(),
            title: raw.title.unwrap_or_default(),
            short_title: raw.short_title.unwrap_or_default(),
            text,
            state: InputState::from(raw.state.unwrap_or_default()),
            position: millis(raw.position.as_deref()),
            duration: millis(raw.duration.as_deref()),
            looping: boolean(raw.looping.as_deref()),
            selected_index: number(raw.selected_index.as_deref()),
            audio,
            fields,
        }
    }
}

impl From<&Input> for InputRef {
    /// The input's key, or its number when the document gave it no key.
    ///
    /// The key is preferred because it is the input's identity: vMix keeps
    /// it for as long as the input exists. A number is a position in the
    /// input list, and a title need not be unique (the `edges-20261123`
    /// documents give up to four inputs one title), so either can select a
    /// different input than the one this came from. In `catalog-20261123`,
    /// `SetInputName` changed an input's title and kept its key.
    fn from(input: &Input) -> Self {
        if input.key.is_empty() {
            Self::Number(input.number)
        } else {
            Self::Key(input.key.clone())
        }
    }
}

/// Known input types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum InputKind {
    /// An NDI source (`NDI`).
    Ndi,
    /// A virtual input that reframes another input, such as a PTZ virtual
    /// input (`Virtual`).
    Virtual,
    /// A solid colour (`Colour`).
    Colour,
    /// A blank input (`Blank`).
    Blank,
    /// A GT title (`GT`). vMix has other title types, which are
    /// [`InputKind::Other`].
    Gt,
    /// Any other type; see [`Input::input_type`].
    Other,
}

impl InputKind {
    /// Classify a vMix input type, ignoring ASCII case.
    #[must_use]
    pub fn of(input_type: &str) -> Self {
        const KINDS: [(&str, InputKind); 5] = [
            ("NDI", InputKind::Ndi),
            ("Virtual", InputKind::Virtual),
            ("Colour", InputKind::Colour),
            ("Blank", InputKind::Blank),
            ("GT", InputKind::Gt),
        ];
        KINDS
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(input_type))
            .map_or(Self::Other, |(_, kind)| *kind)
    }
}

/// An input's playback state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum InputState {
    /// `Running`.
    Running,
    /// `Paused`.
    Paused,
    /// Any other state, as vMix spelled it without surrounding whitespace.
    Other(String),
    /// The state was absent or blank.
    #[default]
    Unknown,
}

impl InputState {
    /// The state as vMix spells it: `Running`, `Paused`, or the text of
    /// [`InputState::Other`]. `None` for [`InputState::Unknown`].
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Running => Some("Running"),
            Self::Paused => Some("Paused"),
            Self::Other(state) => Some(state),
            Self::Unknown => None,
        }
    }
}

impl From<String> for InputState {
    /// Read a state through surrounding whitespace, ignoring ASCII case.
    fn from(state: String) -> Self {
        let trimmed = state.trim();
        if trimmed.eq_ignore_ascii_case("Running") {
            Self::Running
        } else if trimmed.eq_ignore_ascii_case("Paused") {
            Self::Paused
        } else if trimmed.is_empty() {
            Self::Unknown
        } else if trimmed.len() == state.len() {
            Self::Other(state)
        } else {
            Self::Other(trimmed.to_owned())
        }
    }
}

/// The buses in vMix's `audiobusses` attribute, such as `M,A,C`: one letter
/// each, with commas and whitespace between. Unknown letters and repeats are
/// dropped.
fn parse_buses(text: &str) -> Vec<MixBus> {
    let mut buses = Vec::new();
    for letter in text.chars().filter(|c| *c != ',' && !c.is_whitespace()) {
        if let Ok(bus) = MixBus::try_from(letter)
            && !buses.contains(&bus)
        {
            buses.push(bus);
        }
    }
    buses
}

/// Audio settings of one input.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct InputAudio {
    /// Whether the input is muted, `None` when the `muted` attribute is
    /// absent or unreadable.
    pub muted: Option<bool>,
    /// Gain from 0 to 100, `None` when the `volume` attribute is absent or
    /// unreadable; see [`InputAudio::level`].
    pub volume: Option<f64>,
    /// Balance from -1 (left) to 1 (right), `None` when the `balance`
    /// attribute is absent or unreadable.
    pub balance: Option<f64>,
    /// Whether solo is on, `None` when the `solo` attribute is absent or
    /// unreadable.
    pub solo: Option<bool>,
    /// Whether solo uses pre-fader listen, `None` when the `soloPFL`
    /// attribute is absent or unreadable.
    pub solo_pfl: Option<bool>,
    /// Buses the input is routed to, in the order vMix lists them. Unknown
    /// letters and repeats are dropped.
    pub buses: Vec<MixBus>,
    /// Left meter level, vMix's `meterF1`; `None` when it is absent or
    /// unreadable.
    pub meter_left: Option<f64>,
    /// Right meter level, vMix's `meterF2`; `None` when it is absent or
    /// unreadable.
    pub meter_right: Option<f64>,
    /// Input gain in dB, `None` when the `gainDb` attribute is absent or
    /// unreadable.
    pub gain_db: Option<f64>,
}

impl InputAudio {
    /// The fader position from 0 to 100 that `SetVolume` uses, `None` when
    /// [`InputAudio::volume`] is `None`.
    #[must_use]
    pub fn level(&self) -> Option<f64> {
        self.volume.map(gain_to_level)
    }

    /// Whether the input is routed to `bus`, the master bus or an
    /// auxiliary bus.
    #[must_use]
    pub fn routed_to(&self, bus: impl Into<MixBus>) -> bool {
        self.buses.contains(&bus.into())
    }
}

/// One title field.
///
/// Its kind has no natural default, so it has no `Default`: build one with
/// [`TitleField::new`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct TitleField {
    /// What the field holds.
    pub kind: TitleFieldKind,
    /// Field index within its kind; 0 if it was missing.
    pub index: u32,
    /// Field name, such as `Headline.Text`; the `SelectedName` of `SetText`
    /// and `SetImage`. Empty if it was missing.
    pub name: String,
    /// Current value: the text, the colour or the image file.
    pub value: String,
}

impl TitleField {
    /// A field of `kind` with index 0, an empty name and an empty value.
    #[must_use]
    pub fn new(kind: TitleFieldKind) -> Self {
        Self {
            kind,
            index: 0,
            name: String::new(),
            value: String::new(),
        }
    }
}

/// What a title field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum TitleFieldKind {
    /// Text (`<text>`).
    Text,
    /// A colour such as `#173E5A` (`<color>`).
    Color,
    /// An image file (`<image>`).
    Image,
}

/// One overlay channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Overlay {
    /// Channel number, from 1. Channels 1 to 8 are the
    /// [`OverlayChannel`](crate::function::OverlayChannel)s that the
    /// `OverlayInput` functions address. The captured vMix 29.0.0.47
    /// documents list sixteen channels, and its GT stinger played on
    /// channel 9. 0 if it was missing.
    pub number: u32,
    /// Input shown on the channel, `None` when it is off.
    pub input: Option<u32>,
}

/// One transition button.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Transition {
    /// Button number, 1 to 4; 0 if it was missing.
    pub number: u32,
    /// Effect, such as `Fade`, `Merge`, `Wipe` or `CubeZoom`; empty if it
    /// was missing.
    pub effect: String,
    /// Duration, `None` when the `duration` attribute is absent or
    /// unreadable.
    #[cfg_attr(feature = "serde", serde(default, with = "crate::millis::option"))]
    #[cfg_attr(feature = "schemars", schemars(with = "Option<u64>"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number | null"))]
    pub duration: Option<Duration>,
}

/// One output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Output {
    /// Output number within its type; 0 if it was missing.
    pub number: u32,
    /// Output type as vMix spells it, such as `fullscreen` or `output`;
    /// empty if it was missing.
    pub output_type: String,
    /// What the output shows, such as `Output`; empty if it was missing.
    pub source: String,
    /// Number of the input the output shows, `None` when the `inputNumber`
    /// attribute is absent, 0 or unreadable. In the
    /// `output-sources-20261207` capture vMix 29.0.0.47 writes it only while
    /// `source` is `Input`, and as the input's number whether the function
    /// named the input by number, key or title.
    pub input: Option<u32>,
    /// Mix the output shows, `None` when the `mix` attribute is absent or
    /// unreadable. In the `output-sources-20261207` capture vMix 29.0.0.47
    /// writes it only while `source` is `Mix`, as the number the function's
    /// `Mix` parameter sent: 0, 1 and 2, in a project whose state document
    /// lists no `<mix>`. The `edges-20261123` capture shows `PreviewInput`'s
    /// `Mix=0` addressing the main mix. No capture shows which mix a
    /// `SetOutput…` number selects.
    pub mix: Option<u32>,
    /// Whether the output is also sent over NDI, `None` when the `ndi`
    /// attribute is absent or unreadable. The captured vMix 29.0.0.47
    /// documents write it only on outputs sent over NDI, as `True`.
    pub ndi: Option<bool>,
}

/// Master and auxiliary bus audio, `<audio>`.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Audio {
    /// The master bus, when reported.
    pub master: Option<Master>,
    /// The auxiliary buses vMix reports (`<busA>` to `<busG>`), in document
    /// order, each once.
    pub buses: Vec<Bus>,
}

impl Audio {
    /// Auxiliary bus `bus`, when reported.
    #[must_use]
    pub fn bus(&self, bus: AudioBus) -> Option<&Bus> {
        self.buses.iter().find(|candidate| candidate.bus == bus)
    }
}

/// The master audio bus.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Master {
    /// Gain from 0 to 100, `None` when the `volume` attribute is absent or
    /// unreadable; see [`Master::level`].
    pub volume: Option<f64>,
    /// Whether the master is muted, `None` when the `muted` attribute is
    /// absent or unreadable.
    pub muted: Option<bool>,
    /// Headphones gain from 0 to 100, `None` when the `headphonesVolume`
    /// attribute is absent or unreadable; see [`Master::headphones_level`].
    pub headphones_volume: Option<f64>,
    /// Left meter level, vMix's `meterF1`; `None` when it is absent or
    /// unreadable.
    pub meter_left: Option<f64>,
    /// Right meter level, vMix's `meterF2`; `None` when it is absent or
    /// unreadable.
    pub meter_right: Option<f64>,
}

impl Master {
    /// The master fader position from 0 to 100, `None` when
    /// [`Master::volume`] is `None`.
    #[must_use]
    pub fn level(&self) -> Option<f64> {
        self.volume.map(gain_to_level)
    }

    /// The headphones fader position from 0 to 100, `None` when
    /// [`Master::headphones_volume`] is `None`.
    #[must_use]
    pub fn headphones_level(&self) -> Option<f64> {
        self.headphones_volume.map(gain_to_level)
    }
}

/// One auxiliary audio bus, `<busA>` to `<busG>`.
///
/// The bus functions set what this reads back: `SetBusAVolume`
/// ([`Function::set_bus_volume`](crate::Function::set_bus_volume)) the
/// volume, `BusXAudioOn` and `BusXAudioOff`
/// ([`Function::bus_audio_on`](crate::Function::bus_audio_on)) the mute.
///
/// Which bus it is has no natural default, so it has no `Default`: build
/// one with [`Bus::new`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Bus {
    /// Which bus this is.
    pub bus: AudioBus,
    /// Gain from 0 to 100, as for the master bus, `None` when the `volume`
    /// attribute is absent or unreadable; see [`Bus::level`].
    pub volume: Option<f64>,
    /// Whether the bus is muted, `None` when the `muted` attribute is
    /// absent or unreadable.
    pub muted: Option<bool>,
    /// Left meter level, vMix's `meterF1`; `None` when it is absent or
    /// unreadable.
    pub meter_left: Option<f64>,
    /// Right meter level, vMix's `meterF2`; `None` when it is absent or
    /// unreadable.
    pub meter_right: Option<f64>,
    /// Whether solo is on, `None` when the `solo` attribute is absent or
    /// unreadable.
    pub solo: Option<bool>,
    /// Whether the bus is also sent to the master bus, `None` when the
    /// `sendToMaster` attribute is absent or unreadable.
    pub send_to_master: Option<bool>,
}

impl Bus {
    /// Auxiliary bus `bus` with every value `None`.
    #[must_use]
    pub fn new(bus: AudioBus) -> Self {
        Self {
            bus,
            volume: None,
            muted: None,
            meter_left: None,
            meter_right: None,
            solo: None,
            send_to_master: None,
        }
    }

    /// The bus fader position from 0 to 100, `None` when [`Bus::volume`] is
    /// `None`.
    #[must_use]
    pub fn level(&self) -> Option<f64> {
        self.volume.map(gain_to_level)
    }
}

/// Dynamic input and value slots, `<dynamic>`, kept as written.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Dynamic {
    /// `input1` to `input4`.
    pub inputs: [String; 4],
    /// `value1` to `value4`.
    pub values: [String; 4],
}

/// A mix other than the main one, `<mix number="N">`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Mix {
    /// Mix number, the `Mix` parameter that addresses it; 0 if it was
    /// missing.
    pub number: u32,
    /// Input number on the mix's Program (`<active>`), `None` when there is
    /// none.
    pub program: Option<u32>,
    /// Input number on the mix's Preview, `None` when there is none.
    pub preview: Option<u32>,
}

/// Convert a gain from 0 to 100 to a fader position from 0 to 100, rounded
/// to two decimal places. A gain outside 0 to 100 is clamped to that range
/// first, and NaN reads as 0, so the result is always from 0 to 100.
#[must_use]
pub fn gain_to_level(gain: f64) -> f64 {
    let gain = if gain.is_nan() {
        0.0
    } else {
        gain.clamp(0.0, 100.0)
    };
    (10_000.0 * (gain / 100.0).sqrt().sqrt()).round() / 100.0
}

/// The vMix state document failed [`State::parse`] or
/// [`State::parse_unique`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ParseError(String);

impl ParseError {
    /// A description of the problem, including the XML reader's message
    /// when the XML is malformed.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests;
