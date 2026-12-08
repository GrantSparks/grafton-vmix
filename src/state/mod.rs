//! The vMix state document returned by the `XML` command.
//!
//! [`State::parse`] turns the document into plain Rust types. Parsing is
//! lenient value by value, so one odd value never costs the whole document.
//! A value vMix did not report, or reported unreadably, is `None`: a flag
//! such as [`State::recording`], an amplitude such as [`Master::amplitude`],
//! a time such as [`Input::position`]. The model never invents `false` or `0` for
//! one. Identity and naming fields, such as an input's number, key and
//! title, fall back to the documented defaults instead. Elements the model
//! does not know are skipped. Only XML that is not well formed, or a
//! document not rooted at `<vmix>`, fails.
//!
//! The model covers every element and attribute in the documents captured
//! from vMix 29.0.0.47 that ship with this crate's tests; the `corpus`
//! integration test checks every path against the model. It also reads two
//! parts of the vMix document format that those captures do not contain, so
//! that what the crate's functions set can be read back: the auxiliary buses
//! `<busA>` to `<busG>` ([`Audio::buses`]) and image title fields
//! ([`TitleFieldKind::Image`]).
//!
//! # Vocabularies
//!
//! Some values are names from a set vMix keeps open: an input's type
//! ([`InputKind`]) and playback state ([`Playback`]), a transition's effect
//! ([`TransitionEffect`]), an output row's type ([`OutputKind`]) and what
//! it shows ([`OutputSource`]). Each is an enum with a variant for every
//! name this crate recognises and an `Other` variant that keeps any other
//! text as written, in an [`Unrecognised`]. Recognised names compare
//! ignoring ASCII case and display in vMix's spelling.
//! Reading text with `From<&str>` or `From<String>` is the only way to
//! build an `Other`, and it gives a recognised name its own variant, so two
//! equal values are always the same variant. The field is `None` when vMix
//! wrote nothing: the attribute is absent, empty or only whitespace. JSON
//! writes the text.
//!
//! ```
//! use grafton_vmix::state::InputKind;
//!
//! assert_eq!(InputKind::from("ndi"), InputKind::Ndi);
//! assert_eq!(InputKind::Ndi.to_string(), "NDI");
//! let other = InputKind::from("Stream");
//! assert!(matches!(&other, InputKind::Other(text) if text.as_str() == "Stream"));
//! ```
//!
//! # Audio levels
//!
//! vMix writes an audio `volume` attribute as a linear amplitude, a
//! percentage of unity from 0 to 100, which is 100 times the fourth power of
//! the fader position. The model keeps it as `amplitude`. `SetVolume`, the
//! other volume functions and the vMix user interface use the fader
//! position, which [`InputAudio::level`], [`Master::level`] and
//! [`Bus::level`] give: an amplitude of 6.25 is a fader position of 50. Each
//! is `None` when the amplitude is, and passes straight to
//! [`Function::set_volume`](crate::Function::set_volume) and its siblings.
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
//! use grafton_vmix::state::{Bus, Input, InputAudio, Master, Playback};
//!
//! let mut audio = InputAudio::default();
//! audio.muted = Some(false);
//! audio.amplitude = Some(6.25);
//!
//! let mut input = Input::default();
//! input.number = 1;
//! input.key = "a1".to_owned();
//! input.title = "Camera 1".to_owned();
//! input.playback = Some(Playback::Running);
//! input.position = Some(Duration::ZERO);
//! input.audio = Some(audio);
//!
//! let mut master = Master::default();
//! master.amplitude = Some(100.0);
//! master.muted = Some(false);
//!
//! let mut bus = Bus::new(AudioBus::A);
//! bus.amplitude = Some(31.64063);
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

use std::num::NonZeroU32;
use std::str::FromStr;
use std::time::Duration;

use crate::function::{
    AudioBus, InputRef, MixBus, MixNumber, OutputSlot, OutputSource, OverlayChannel,
    TransitionButton,
};
use crate::input_key::InputKey;
use crate::tally::{Tally, TallyState};
use crate::vocabulary::{Unrecognised, vocabulary};
use crate::xml::{boolean, identifier, identifier_text, number, real};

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
    ///   drops it; an attribute keeps it, so an input titled with
    ///   whitespace alone keeps it in its title and short title.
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
    /// [`State::parse_strict`] to reject repeated single-value elements,
    /// child elements inside scalar text fields, and duplicate collection
    /// identifiers.
    ///
    /// # Errors
    ///
    /// Fails when the document is not well-formed XML, or when its root
    /// element is not `<vmix>`.
    ///
    /// # Evidence
    ///
    /// In `title-blank` of `added-inputs-20261208`, vMix wrote an input
    /// titled with a single space as `title=" " shortTitle=" "` and the
    /// element text ` `.
    pub fn parse(document: &str) -> Result<Self, StateError> {
        Self::parse_document(document, false)
    }

    /// Parse an `XML` state document whose fields and identifiers are
    /// unique.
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
    /// number. Two keys repeat a key when [`State::input`] matches
    /// them alike, so that it could never select the second of them by its
    /// key: two that spell one GUID, in whichever form and case each is
    /// written, and two that are no GUID and differ only in ASCII case. An
    /// output is identified by its [`OutputId`], so two outputs repeat one
    /// when [`State::output`] could never find the second.
    /// Input titles can repeat. Identifiers use the same normalization as
    /// [`State::parse`], and missing or unreadable identifiers are skipped
    /// by the uniqueness check. Missing values, unreadable values and
    /// extensions inside containers otherwise follow [`State::parse`].
    ///
    /// # Errors
    ///
    /// Fails on the same documents as [`State::parse`], and with
    /// [`StateError::Structure`] on documents that repeat a modeled
    /// single-value element or collection identifier, or put child elements
    /// inside a modeled text-only field.
    pub fn parse_strict(document: &str) -> Result<Self, StateError> {
        Self::parse_document(document, true)
    }

    fn parse_document(document: &str, strict: bool) -> Result<Self, StateError> {
        let raw: xml::RawState = crate::xml::parse(document, "vmix")?;
        if strict && let Some(error) = raw.structure_error() {
            return Err(error.into());
        }
        Ok(Self::from(raw))
    }

    /// The input an `Input` parameter naming `input` would select, `None`
    /// when it selects none. A number, a key or a title converts with
    /// `.into()`, as does an [`Input`] (see [`InputRef`]).
    ///
    /// vMix 29.0.0.47 reads the parameter by what it spells, whichever
    /// [`InputRef`] variant rendered it, and so does this. The first rule
    /// that fits the token decides:
    ///
    /// 1. An empty token selects no input.
    /// 2. A number selects by number alone: 0 is the input on Preview, -1
    ///    the input on Program, and any other number the input with that
    ///    number.
    /// 3. A GUID selects the input with that key.
    /// 4. Any other token selects the input whose key it is in either ASCII
    ///    case, and otherwise the first input in document order whose title
    ///    or short title it is exactly, case and white space included.
    ///
    /// So a title that is a number or a GUID never selects its input.
    ///
    /// A token is a number when it is ASCII digits behind a plus sign, a
    /// minus sign or neither, with or without white space before and after,
    /// and its value fits a signed 32-bit integer: how .NET's `int.TryParse`
    /// reads an integer. White space is a tab, a line feed, a vertical tab,
    /// a form feed, a carriage return or a space.
    ///
    /// A token is a GUID when, without any Unicode white space around it, it
    /// is 32 hexadecimal digits in either case, in one of the five forms
    /// .NET writes a GUID in. vMix writes a key in the second form, in lower
    /// case:
    ///
    /// ```text
    /// 4d08c3c4dfd449db9cf06712760c87f8
    /// 4d08c3c4-dfd4-49db-9cf0-6712760c87f8
    /// {4d08c3c4-dfd4-49db-9cf0-6712760c87f8}
    /// (4d08c3c4-dfd4-49db-9cf0-6712760c87f8)
    /// {0x4d08c3c4,0xdfd4,0x49db,{0x9c,0xf0,0x67,0x12,0x76,0x0c,0x87,0xf8}}
    /// ```
    ///
    /// Spellings no capture sent follow these rules as stated: `+01` between
    /// spaces is 1, a key in upper case and braces is that key, and a bus
    /// that holds no input selects none. The .NET parsers may read
    /// spellings that no capture sent, such as a number followed by NUL
    /// characters, or the hexadecimal fields of a GUID behind `0X`, in fewer
    /// digits than a field holds, or with white space among them; each is
    /// no number and no GUID here, and is read as a title.
    ///
    /// # Evidence
    ///
    /// Numbers: `output-parameters-20261208` sent each spelling as the
    /// `Input` of `SetOutput2 Value=Input`, whose row in the state document
    /// then names the input vMix selected. The row showed input 1 for `1`,
    /// `+1` and `01` (`output2-input`, `output2-input-plus`,
    /// `output2-input-leading-zero`), for `1` behind a space, a tab, a line
    /// feed, a vertical tab, a form feed or a carriage return
    /// (`output2-input-leading-space`, `output2-input-leading-tab`,
    /// `output2-input-leading-line-feed`,
    /// `output2-input-leading-vertical-tab`,
    /// `output2-input-leading-form-feed`,
    /// `output2-input-leading-carriage-return`) and for `1` before a space
    /// or a tab (`output2-input-trailing-space`,
    /// `output2-input-trailing-tab`). It showed Preview for `0`, `-0`, `+0`
    /// and `00` (`output2-input-zero`, `output2-input-minus-zero`,
    /// `output2-input-plus-zero`, `output2-input-double-zero`) and Output
    /// for `-1`, `-01` and `-1` between spaces (`output2-input-minus-one`,
    /// `output2-input-minus-zero-one`, `output2-input-minus-one-in-spaces`):
    /// that function shows the bus itself for the two numbers (see
    /// [`OutputSource::Input`]). The row stayed as it was for `23` among 22
    /// inputs and for `-3` (`output2-input-unlisted`,
    /// `output2-input-negative`), and for each spelling vMix does not read
    /// as a number: `1` behind a no-break space, `1.0`, `1.5`, `2.5`, `1e0`,
    /// `0x1`, `&H1`, `(1)`, `1x` and the full-width digit U+FF11
    /// (`output2-input-leading-no-break-space`, `output2-input-fraction`,
    /// `output2-input-half`, `output2-input-next-half`,
    /// `output2-input-exponent`, `output2-input-hexadecimal`,
    /// `output2-input-basic-hexadecimal`, `output2-input-parenthesised`,
    /// `output2-input-trailing-letter`, `output2-input-full-width`).
    /// vMix's developer documentation says of the buses: "0 can be used for
    /// Preview and -1 for Active".
    ///
    /// `bus-inputs-20261208` shows which inputs 0 and -1 are. With input 3
    /// on Program and input 2 on Preview, `SetVolume` set the level of
    /// input 2 for `Input=0` and of input 3 for `Input=-1`
    /// (`volume-input-zero`, `volume-input-minus-one`), and `PreviewInput`,
    /// `CutDirect`, `ActiveInput`, `AudioOn` and `OverlayInput1In` took the
    /// same two inputs (`preview-input-minus-one`, `cut-direct-input-zero`,
    /// `active-input-zero`, `audio-input-zero`, `audio-input-minus-one`,
    /// `overlay-input-zero`, `overlay-input-minus-one`). An empty `Input`
    /// changed nothing in any of the six (`volume-input-empty`,
    /// `preview-input-empty`, `cut-direct-input-empty`,
    /// `active-input-empty`, `audio-input-empty`, `overlay-input-empty`).
    /// 0 and -1 are the buses of the main mix whichever mix a function
    /// addresses. With input 1 on the Preview of `<mix number="2">` and
    /// input 2 on its Program, `PreviewInput` with `Mix=1` put input 2 on
    /// that Preview for `Input=0` and input 3 for `Input=-1`
    /// (`preview-input-zero-mix`, `preview-input-minus-one-mix`).
    ///
    /// `added-inputs-20261208` shows that a number is never read as a
    /// title. It added two Colour inputs, 23 and 24, renamed them with
    /// `SetInputName` and sent `SetOutput2 Value=Input` the new title. With
    /// input 23 titled `24`, `24` showed input 24, and so did `024` with
    /// input 23 titled `024` (`title-later-number`,
    /// `title-later-number-behind-zero`). With input 23 titled `25` and no
    /// input 25, `25` changed nothing (`title-unlisted-number`). With input
    /// 23 titled `0`, `0` showed Preview, and with it titled `-1`, `-1`
    /// showed Output (`title-zero`, `title-minus-one`). `2147483648` is one
    /// past the largest 32-bit integer and so no number: with input 23
    /// titled that, it showed input 23 (`title-past-largest-number`).
    ///
    /// Keys: `output-parameters-20261208` sent the key of input 1 in each
    /// of the five forms, and the row showed input 1 each time
    /// (`output2-input-key-without-hyphens`, `output2-input-key`,
    /// `output2-input-key-in-braces`, `output2-input-key-in-parentheses`,
    /// `output2-input-key-hexadecimal-fields`). It showed input 1 too for
    /// the key in upper case (`output2-input-key-other-case`), behind a
    /// space, a tab or a no-break space (`output2-input-key-leading-space`,
    /// `output2-input-key-leading-tab`,
    /// `output2-input-key-leading-no-break-space`) and before a space
    /// (`output2-input-key-trailing-space`): around a GUID, a no-break space
    /// is white space, where before digits it leaves no number.
    ///
    /// `added-inputs-20261208` shows that a GUID is never read as a title.
    /// With input 23 titled with the key of input 24, that key showed input
    /// 24, and with input 24 titled with the key of input 23, input 23
    /// (`title-later-key`, `title-earlier-key`). With input 23 titled with
    /// a GUID that is no input's key, the GUID changed nothing
    /// (`title-unlisted-key`). vMix writes every key as a GUID; a key that
    /// is none, as a hand-written document may hold, is matched before the
    /// titles by rule 4.
    ///
    /// Titles: in `output-parameters-20261208` the title of input 1 showed
    /// input 1, though it is also the short title of the virtual inputs 6,
    /// 7 and 17 (`output2-input-title`). The same title in the other case,
    /// or with a space before or after it, changed nothing
    /// (`output2-input-title-other-case`,
    /// `output2-input-title-leading-space`,
    /// `output2-input-title-trailing-space`), and neither did an empty
    /// token or a single space (`output2-input-empty`,
    /// `output2-input-blank`). In `edges-20261123`,
    /// `PreviewInput Input=NDI+Camera3+%28Chan+1%29` put input 3 on Preview.
    ///
    /// In `added-inputs-20261208` the inputs 23 and 24 were both titled
    /// `Colour`, and then both `Capture Shared`: each title showed input
    /// 23, the first of the two (`title-as-added`, `title-shared`). With
    /// input 23 titled with a single space, a single space showed it
    /// (`title-blank`).
    ///
    /// The same capture shows the short titles. vMix titles a virtual input
    /// `Virtual - ` and its name, and gives it the name alone as its short
    /// title. Input 25, titled `Virtual - Capture Shared`, was shown for
    /// `Capture Shared` (`virtual-title`), and still was once the later
    /// input 26 was titled `Capture Shared` (`title-earlier-short-title`).
    /// With input 25 titled `Virtual - Colour` and the later input 26
    /// renamed to that, `Virtual - Colour` showed input 25
    /// (`title-earlier-long-title`). So the earlier input wins, by its title
    /// or by its short title.
    ///
    /// No capture combines the spellings of a number or of a key, puts white
    /// space other than a space or a tab after a number, or sends 0 or -1
    /// while that bus holds no input.
    #[must_use]
    pub fn input(&self, input: impl Into<InputRef>) -> Option<&Input> {
        let token = input.into().to_string();
        if let Some(number) = input_number(&token) {
            return match number {
                0 => self.preview_input(),
                -1 => self.program_input(),
                number => u32::try_from(number)
                    .ok()
                    .and_then(|number| self.numbered(number)),
            };
        }
        let key = InputKey::new(&token)?;
        let matched = self.inputs.iter().find(|input| key.matches(&input.key));
        if key.is_guid() {
            return matched;
        }
        matched.or_else(|| {
            self.inputs
                .iter()
                .find(|input| input.title == token || input.short_title == token)
        })
    }

    /// The input with this number.
    fn numbered(&self, number: u32) -> Option<&Input> {
        self.inputs.iter().find(|input| input.number == number)
    }

    /// The input on Program.
    #[must_use]
    pub fn program_input(&self) -> Option<&Input> {
        self.program.and_then(|number| self.numbered(number))
    }

    /// The input on Preview.
    #[must_use]
    pub fn preview_input(&self) -> Option<&Input> {
        self.preview.and_then(|number| self.numbered(number))
    }

    /// Transition button `number`, 1 to 4: a `u32` or a
    /// [`TransitionButton`].
    #[must_use]
    pub fn transition(&self, number: impl Number<Transition>) -> Option<&Transition> {
        let number = number.get();
        self.transitions
            .iter()
            .find(|transition| transition.number == number)
    }

    /// The output row with this type and number. An [`OutputSlot`] converts
    /// with `.into()`; so does an [`OutputId`] built for a row no slot
    /// routes, such as Output 1.
    #[must_use]
    pub fn output(&self, id: impl Into<OutputId>) -> Option<&Output> {
        let id = id.into();
        self.outputs
            .iter()
            .find(|output| output.id().as_ref() == Some(&id))
    }

    /// Overlay channel `number`: a `u32`, since the documents also list
    /// channels past 8 (see [`Overlay::number`]), or an [`OverlayChannel`].
    #[must_use]
    pub fn overlay(&self, number: impl Number<Overlay>) -> Option<&Overlay> {
        let number = number.get();
        self.overlays
            .iter()
            .find(|overlay| overlay.number == number)
    }

    /// The mix the document numbers `number`, one of [`State::mixes`]: a
    /// `u32` or a [`MixNumber`]. The main mix, number 1, is
    /// [`State::program`] and [`State::preview`], and is not listed.
    #[must_use]
    pub fn mix(&self, number: impl Number<Mix>) -> Option<&Mix> {
        let number = number.get();
        self.mixes.iter().find(|mix| mix.number == number)
    }

    /// The tally this document shows, with one digit for each listed input,
    /// numbered from 1 as vMix's are: input numbers `1..=inputs.len()`.
    /// A number that a bus or an overlay names beyond them is not covered,
    /// so [`Tally::get`] returns `None` for it and the length of the tally
    /// never depends on a number in the document.
    ///
    /// An input is Program (`1`) when it is on [`State::program`] or shown
    /// on any overlay channel, otherwise Preview (`2`) when it is on
    /// [`State::preview`], otherwise off. That matches the tally vMix sends,
    /// and reading it this way keeps input numbers and bus state from the
    /// same instant.
    ///
    /// The document cannot show everything vMix tallies. vMix also reports
    /// indirect sources as on air, such as the camera a virtual input on
    /// Program takes its picture from, and as a transition starts the
    /// document and vMix's tally can disagree for a moment. The tally vMix
    /// sends, from `Client::tally` or a tally subscription, is the
    /// authority.
    ///
    /// # Evidence
    ///
    /// In `outputs-20261123`, with input 1 on Program, input 2 on Preview
    /// and overlay channel 1 showing input 2, vMix sent `TALLY OK 110`. In
    /// `edges-20261123`, with virtual input 8 on Program and its source,
    /// input 2, on Preview, vMix sent `TALLY OK 010000010…` where this
    /// method gives `020000010…`. In `cut-during-fade-20261123` vMix
    /// tallied the input fading in as Program while the document still had
    /// it on Preview, and in `media-stinger-target-20261123` the document
    /// listed a GT stinger on overlay channel 9 a few snapshots before vMix
    /// tallied it.
    #[must_use]
    pub fn tally(&self) -> Tally {
        let overlaid = |number| {
            self.overlays
                .iter()
                .any(|overlay| overlay.input == Some(number))
        };
        let covered = u32::try_from(self.inputs.len()).unwrap_or(u32::MAX);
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
    type Err = StateError;

    /// Parse the document as [`State::parse`] does.
    fn from_str(document: &str) -> Result<Self, StateError> {
        Self::parse(document)
    }
}

/// The number of the input a bus, an overlay channel or an output shows,
/// `None` for 0 (no input) or an unreadable value.
fn shown_input(value: Option<&str>) -> Option<u32> {
    number(value).filter(|number| *number != 0)
}

/// The number an `Input` token is, the way .NET's `int.TryParse` reads a
/// 32-bit integer: ASCII digits behind a plus sign, a minus sign or neither,
/// with or without white space before and after, where white space is
/// U+0009 to U+000D and U+0020. A value past the range of `i32` is no
/// number.
fn input_number(token: &str) -> Option<i32> {
    token
        .trim_matches(|character| matches!(character, '\t'..='\r' | ' '))
        .parse()
        .ok()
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
                    effect: identifier_text(transition.effect.as_deref())
                        .map(TransitionEffect::from),
                    duration: millis(transition.duration.as_deref()),
                })
                .collect(),
            outputs: raw
                .outputs
                .value
                .output
                .into_iter()
                .map(|output| Output {
                    kind: identifier_text(output.kind.as_deref()).map(OutputKind::from),
                    number: number(output.number.as_deref()).unwrap_or(0),
                    source: output_source(
                        output.source.as_deref(),
                        output.input.as_deref(),
                        output.mix.as_deref(),
                    ),
                    ndi: boolean(output.ndi.as_deref()),
                })
                .collect(),
            audio: Audio {
                master: audio.master.map(|master| Master {
                    amplitude: real(master.volume.as_deref()),
                    muted: boolean(master.muted.as_deref()),
                    headphones_amplitude: real(master.headphones_volume.as_deref()),
                    meter_left: real(master.meter_left.as_deref()),
                    meter_right: real(master.meter_right.as_deref()),
                }),
                buses: audio
                    .buses
                    .into_iter()
                    .map(|(bus, raw)| Bus {
                        bus,
                        amplitude: real(raw.volume.as_deref()),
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

/// The number of a numbered row, which [`State::overlay`],
/// [`State::transition`] and [`State::mix`] take: the `u32` the document
/// writes, or the typed number the functions take for that row, an
/// [`OverlayChannel`] for an [`Overlay`], a [`TransitionButton`] for a
/// [`Transition`] and a [`MixNumber`] for a [`Mix`].
///
/// ```
/// use grafton_vmix::State;
/// use grafton_vmix::function::OverlayChannel;
///
/// let state = State::parse(
///     r#"<vmix><overlays><overlay number="1">2</overlay></overlays></vmix>"#,
/// )?;
/// assert_eq!(state.overlay(1), state.overlay(OverlayChannel::One));
/// # Ok::<(), grafton_vmix::state::StateError>(())
/// ```
///
/// This crate implements it for those types alone.
pub trait Number<Row>: sealed::Number<Row> {}

mod sealed {
    /// The conversion behind [`Number`](super::Number), which only this
    /// crate can implement.
    pub trait Number<Row> {
        /// The row's number as the document writes it.
        fn get(self) -> u32;
    }
}

/// Implement [`Number`] for each row and the types that number it.
macro_rules! row_numbers {
    ($($row:ty: $($number:ty),+;)+) => {$($(
        impl sealed::Number<$row> for $number {
            fn get(self) -> u32 {
                u32::from(self)
            }
        }

        impl Number<$row> for $number {}
    )+)+};
}

row_numbers! {
    Overlay: u32, OverlayChannel;
    Transition: u32, TransitionButton;
    Mix: u32, MixNumber;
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
    /// The input's type, `None` when the `type` attribute is absent or
    /// blank.
    pub kind: Option<InputKind>,
    /// Title; empty if it was missing.
    pub title: String,
    /// Short title; empty if it was missing.
    pub short_title: String,
    /// The element's text content: the displayed title, or the file name
    /// for file-based inputs. Empty where that text is only whitespace: see
    /// [`State::parse`].
    pub text: String,
    /// The input's playback state, `None` when the `state` attribute is
    /// absent or blank.
    pub playback: Option<Playback>,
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

impl From<xml::RawInput> for Input {
    fn from(raw: xml::RawInput) -> Self {
        let audio = raw.has_audio().then(|| InputAudio {
            muted: boolean(raw.muted.as_deref()),
            amplitude: real(raw.volume.as_deref()),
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
            kind: identifier_text(raw.kind.as_deref()).map(InputKind::from),
            title: raw.title.unwrap_or_default(),
            short_title: raw.short_title.unwrap_or_default(),
            text,
            playback: identifier_text(raw.state.as_deref()).map(Playback::from),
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
    /// The input's key; its number when the document gave it no key; and
    /// its title when the document gave it neither.
    ///
    /// The key is preferred because it is the input's identity: vMix keeps
    /// it for as long as the input exists. A number is a position in the
    /// input list, and a title need not be unique, so either can select a
    /// different input than the one this came from. An input the document
    /// gave no number has the number 0, which names no input of its own.
    ///
    /// # Evidence
    ///
    /// In `catalog-20261123`, `SetInputName` changed an input's title and
    /// kept its key. The `edges-20261123` documents give up to four inputs
    /// one title.
    fn from(input: &Input) -> Self {
        if !input.key.is_empty() {
            Self::Key(input.key.clone())
        } else if let Some(number) = NonZeroU32::new(input.number) {
            Self::Number(number)
        } else {
            Self::Title(input.title.clone())
        }
    }
}

/// An input's type, the `type` attribute of `<input>`.
///
/// An open vocabulary (see [the module documentation](self#vocabularies)):
/// the five recognised names read as their own variants in any ASCII case,
/// and any other type as [`InputKind::Other`] with its text as written. It
/// displays and serializes as vMix spells it.
///
/// An input added with [`AddInputKind::Colour`](crate::function::AddInputKind::Colour)
/// reads back as [`InputKind::Colour`]. The kinds no capture adds read back
/// as whatever vMix writes for them.
///
/// # Evidence
///
/// The captures of vMix 29.0.0.47 write `NDI`, `Virtual`, `Colour`,
/// `Blank`, `GT` and `Mix`; `type="Mix"` is input 22 of
/// `bus-inputs-20261208`. `AddInput Value=Colour|…` added an input of type
/// `Colour` in `added-inputs-20261208`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(with = "String")
)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "string"))]
#[cfg_attr(feature = "serde", serde(from = "String", into = "String"))]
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
    /// A GT title (`GT`).
    Gt,
    /// A mix input, which shows one of the mixes (`Mix`).
    Mix,
    /// A type this crate does not recognise, as written.
    Other(Unrecognised),
}

vocabulary!(InputKind {
    Ndi = "NDI",
    Virtual = "Virtual",
    Colour = "Colour",
    Blank = "Blank",
    Gt = "GT",
    Mix = "Mix",
});

/// An input's playback state, the `state` attribute of `<input>`.
///
/// An open vocabulary (see [the module documentation](self#vocabularies)):
/// `Running` and `Paused` read as their own variants in any ASCII case, and
/// any other state as [`Playback::Other`] with its text as written.
///
/// Evidence: the captures of vMix 29.0.0.47 write only `Running` and
/// `Paused`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(with = "String")
)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "string"))]
#[cfg_attr(feature = "serde", serde(from = "String", into = "String"))]
#[non_exhaustive]
pub enum Playback {
    /// Playing (`Running`).
    Running,
    /// Not playing (`Paused`).
    Paused,
    /// A state this crate does not recognise, as written.
    Other(Unrecognised),
}

vocabulary!(Playback {
    Running = "Running",
    Paused = "Paused",
});

/// The effect of a transition button, the `effect` attribute of
/// `<transition>`.
///
/// An open vocabulary (see [the module documentation](self#vocabularies)):
/// the four recognised effects read as their own variants in any ASCII
/// case, and any other effect as [`TransitionEffect::Other`] with its text
/// as written.
///
/// Evidence: the captures of vMix 29.0.0.47 write `Fade`, `Merge`, `Wipe`
/// and `CubeZoom`, the four buttons' effects in every captured document.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(with = "String")
)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "string"))]
#[cfg_attr(feature = "serde", serde(from = "String", into = "String"))]
#[non_exhaustive]
pub enum TransitionEffect {
    /// `Fade`.
    Fade,
    /// `Merge`.
    Merge,
    /// `Wipe`.
    Wipe,
    /// `CubeZoom`.
    CubeZoom,
    /// An effect this crate does not recognise, as written.
    Other(Unrecognised),
}

vocabulary!(TransitionEffect {
    Fade = "Fade",
    Merge = "Merge",
    Wipe = "Wipe",
    CubeZoom = "CubeZoom",
});

/// The type of an output row, the `type` attribute of `<output>`.
///
/// An open vocabulary (see [the module documentation](self#vocabularies)):
/// `output` and `fullscreen` read as their own variants in any ASCII case,
/// and any other type as [`OutputKind::Other`] with its text as written.
///
/// Evidence: the captures of vMix 29.0.0.47 write `output`, for Outputs 1
/// to 4, and `fullscreen`, for the two fullscreen outputs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(with = "String")
)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "string"))]
#[cfg_attr(feature = "serde", serde(from = "String", into = "String"))]
#[non_exhaustive]
pub enum OutputKind {
    /// One of the numbered outputs (`output`).
    Output,
    /// One of the fullscreen outputs (`fullscreen`).
    Fullscreen,
    /// A type this crate does not recognise, as written.
    Other(Unrecognised),
}

vocabulary!(OutputKind {
    Output = "output",
    Fullscreen = "fullscreen",
});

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
    /// Linear amplitude as a percentage of unity, 0 to 100, as the `volume`
    /// attribute writes it; `None` when absent or unreadable. The fader
    /// position is [`InputAudio::level`].
    pub amplitude: Option<f64>,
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
    /// [`InputAudio::amplitude`] is `None`.
    #[must_use]
    pub fn level(&self) -> Option<f64> {
        self.amplitude.map(amplitude_to_level)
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
    /// [`OverlayChannel`]s that the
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
    /// The button's effect, `None` when the `effect` attribute is absent or
    /// blank.
    pub effect: Option<TransitionEffect>,
    /// Duration, `None` when the `duration` attribute is absent or
    /// unreadable.
    #[cfg_attr(feature = "serde", serde(default, with = "crate::millis::option"))]
    #[cfg_attr(feature = "schemars", schemars(with = "Option<u64>"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number | null"))]
    pub duration: Option<Duration>,
}

/// One output row, `<output>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Output {
    /// The output's type, `None` when the `type` attribute is absent or
    /// blank.
    pub kind: Option<OutputKind>,
    /// Output number within its type; 0 if it was missing.
    pub number: u32,
    /// What the output shows, `None` when the `source` attribute is absent
    /// or blank.
    ///
    /// The `source` attribute names it, compared ignoring ASCII case.
    /// `Output`, `Preview`, `MultiView` and `Replay` are those variants.
    /// `Input` is [`OutputSource::Input`] with the number of the
    /// `inputNumber` attribute, when it is 1 or more. `Mix` is
    /// [`OutputSource::Mix`] with the mix one more than the `mix`
    /// attribute, which counts from 0 as the `Mix` parameter of the
    /// function that set it does. Any other source, and `Input` or `Mix`
    /// without a number that reads, is [`OutputSource::Other`] with the
    /// source as written.
    ///
    /// The number of an [`OutputSource::Input`] is not always the number of
    /// that input in [`State::inputs`], or of any: vMix keeps the number as
    /// written while inputs are removed, and writes numbers past the last
    /// input.
    ///
    /// Evidence: the captures of vMix 29.0.0.47 write `Output`, `Preview`,
    /// `MultiView`, `Replay`, `Input` and `Mix`. They write `inputNumber`
    /// only beside `Input`, as the input's number whether the function
    /// named the input by number, key or title, and `mix` only beside `Mix`.
    /// In `added-inputs-20261208` the row still read `inputNumber="24"`
    /// once the input before the one shown was removed and the one shown
    /// had become input 23 (`output2-renumbered`), and `inputNumber="23"`
    /// once the input shown was itself removed (`output2-removed`).
    /// `output-parameters-20261208` shows what `SetOutput2 Value=Mix` writes
    /// back. Each `Mix` from 0 to 59 became the row's `mix`
    /// (`output2-mix-sweep`), and 0 where the function sent no `Mix`, an
    /// empty one or one that is no 32-bit integer (`output2-mix-missing`,
    /// `output2-mix-empty`, `output2-mix-text`, `output2-mix-fraction`,
    /// `output2-mix-past-largest`). Each `Mix` from 60 up gave
    /// `source="Input"` with the `Mix` less 59 as the number:
    /// `inputNumber="1"` for 60 and `inputNumber="941"` for 1000, in a
    /// document of 22 inputs (`output2-mix-sweep`). A `Mix` from -1 to -8
    /// left `source="39"` down to `source="32"`, with neither
    /// `inputNumber` nor `mix` (`output2-mix-negative-sweep`). The document
    /// does not show which mix the row then shows; that `mix` counts from
    /// 0 is inferred from the functions that move a mix's buses (see
    /// [`MixNumber`]).
    pub source: Option<OutputSource>,
    /// Whether the output is also sent over NDI, `None` when the `ndi`
    /// attribute is absent or unreadable. The captured vMix 29.0.0.47
    /// documents write it only on outputs sent over NDI, as `True`.
    pub ndi: Option<bool>,
}

impl Output {
    /// The type and number that identify this row, `None` when it has no
    /// type.
    #[must_use]
    pub fn id(&self) -> Option<OutputId> {
        Some(OutputId {
            kind: self.kind.clone()?,
            number: self.number,
        })
    }

    /// The routable slot identified by this row's type and number.
    /// Output 1 has no source-selection function.
    #[must_use]
    pub fn slot(&self) -> Option<OutputSlot> {
        match (self.kind.as_ref()?, self.number) {
            (OutputKind::Output, 2) => Some(OutputSlot::Output2),
            (OutputKind::Output, 3) => Some(OutputSlot::Output3),
            (OutputKind::Output, 4) => Some(OutputSlot::Output4),
            (OutputKind::Fullscreen, 1) => Some(OutputSlot::Fullscreen),
            (OutputKind::Fullscreen, 2) => Some(OutputSlot::Fullscreen2),
            _ => None,
        }
    }
}

/// The type and number that identify an output row: Output 1 is
/// `output` 1, and the second fullscreen output `fullscreen` 2.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct OutputId {
    /// The row's type.
    pub kind: OutputKind,
    /// The row's number within its type.
    pub number: u32,
}

impl From<OutputSlot> for OutputId {
    /// The row of the output the slot's `SetOutput…` function routes.
    fn from(slot: OutputSlot) -> Self {
        let (kind, number) = match slot {
            OutputSlot::Output2 => (OutputKind::Output, 2),
            OutputSlot::Output3 => (OutputKind::Output, 3),
            OutputSlot::Output4 => (OutputKind::Output, 4),
            OutputSlot::Fullscreen => (OutputKind::Fullscreen, 1),
            OutputSlot::Fullscreen2 => (OutputKind::Fullscreen, 2),
        };
        Self { kind, number }
    }
}

/// An output row's source from its `source`, `inputNumber` and `mix`
/// attributes, as [`Output::source`] describes.
fn output_source(
    source: Option<&str>,
    input: Option<&str>,
    mix: Option<&str>,
) -> Option<OutputSource> {
    let source = identifier_text(source)?;
    let numbered = if source.eq_ignore_ascii_case("Input") {
        shown_input(input).map(|number| OutputSource::Input(InputRef::from(number)))
    } else if source.eq_ignore_ascii_case("Mix") {
        number::<u32>(mix)
            .and_then(|mix| mix.checked_add(1))
            .and_then(|number| MixNumber::try_from(number).ok())
            .map(OutputSource::Mix)
    } else {
        None
    };
    Some(numbered.unwrap_or_else(|| OutputSource::from(source)))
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
    /// Linear amplitude as a percentage of unity, 0 to 100, as the `volume`
    /// attribute writes it; `None` when absent or unreadable. The fader
    /// position is [`Master::level`].
    pub amplitude: Option<f64>,
    /// Whether the master is muted, `None` when the `muted` attribute is
    /// absent or unreadable.
    pub muted: Option<bool>,
    /// Headphones linear amplitude as a percentage of unity, 0 to 100, as
    /// the `headphonesVolume` attribute writes it; `None` when absent or
    /// unreadable. The fader position is [`Master::headphones_level`].
    pub headphones_amplitude: Option<f64>,
    /// Left meter level, vMix's `meterF1`; `None` when it is absent or
    /// unreadable.
    pub meter_left: Option<f64>,
    /// Right meter level, vMix's `meterF2`; `None` when it is absent or
    /// unreadable.
    pub meter_right: Option<f64>,
}

impl Master {
    /// The master fader position from 0 to 100, `None` when
    /// [`Master::amplitude`] is `None`.
    #[must_use]
    pub fn level(&self) -> Option<f64> {
        self.amplitude.map(amplitude_to_level)
    }

    /// The headphones fader position from 0 to 100, `None` when
    /// [`Master::headphones_amplitude`] is `None`.
    #[must_use]
    pub fn headphones_level(&self) -> Option<f64> {
        self.headphones_amplitude.map(amplitude_to_level)
    }
}

/// One auxiliary audio bus, `<busA>` to `<busG>`.
///
/// The bus functions set what this reads back: `SetBusAVolume`
/// ([`Function::set_bus_volume`](crate::Function::set_bus_volume)) the
/// level, `BusXAudioOn` and `BusXAudioOff`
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
    /// Linear amplitude as a percentage of unity, 0 to 100, as the `volume`
    /// attribute writes it; `None` when absent or unreadable. The fader
    /// position is [`Bus::level`].
    pub amplitude: Option<f64>,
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
            amplitude: None,
            muted: None,
            meter_left: None,
            meter_right: None,
            solo: None,
            send_to_master: None,
        }
    }

    /// The bus fader position from 0 to 100, `None` when [`Bus::amplitude`]
    /// is `None`.
    #[must_use]
    pub fn level(&self) -> Option<f64> {
        self.amplitude.map(amplitude_to_level)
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
    /// Mix number as the document writes it, the number [`MixNumber`]
    /// holds; 0 if it was missing. It is one more than the `Mix` parameter
    /// that addresses the mix, which counts from 0, the main mix.
    ///
    /// Evidence: in `bus-inputs-20261208`, `PreviewInput Input=4&Mix=1` put
    /// input 4 on the Preview of `<mix number="2">` and
    /// `ActiveInput Input=4&Mix=1` on its Program (`preview-input-mix`,
    /// `active-input-mix`), while `PreviewInput Input=4&Mix=2` changed
    /// nothing in that document, whose only `<mix>` is that one
    /// (`preview-input-mix-number`). In `edges-20261123`,
    /// `PreviewInput Input=3&Mix=0` put input 3 on the main Preview.
    pub number: u32,
    /// Input number on the mix's Program (`<active>`), `None` when there is
    /// none.
    pub program: Option<u32>,
    /// Input number on the mix's Preview, `None` when there is none.
    pub preview: Option<u32>,
}

/// Convert a linear amplitude, a percentage of unity from 0 to 100, to a
/// fader position from 0 to 100, rounded to two decimal places. An
/// amplitude outside 0 to 100 is clamped to that range first, and NaN reads
/// as 0, so the result is always from 0 to 100.
#[must_use]
pub fn amplitude_to_level(amplitude: f64) -> f64 {
    let amplitude = if amplitude.is_nan() {
        0.0
    } else {
        amplitude.clamp(0.0, 100.0)
    };
    (10_000.0 * (amplitude / 100.0).sqrt().sqrt()).round() / 100.0
}

/// The vMix state document failed [`State::parse`] or
/// [`State::parse_strict`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum StateError {
    /// The XML could not be read as a state document.
    #[error("{0}")]
    Xml(#[from] crate::XmlError),
    /// The document failed the checks in [`State::parse_strict`].
    #[error("{0}")]
    Structure(#[from] crate::StructureError),
}

#[cfg(test)]
mod tests;
