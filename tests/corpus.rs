//! The state parser against every captured document.
//!
//! Every `XML` state document captured from vMix 29.0.0.47 must parse, and
//! every element and attribute path vMix emitted must be either exposed by
//! the public model ([`MODELLED`]) or deliberately skipped with a reason
//! ([`IGNORED`]). The model also reads paths of the vMix document format
//! that no captured document contains ([`UNCAPTURED`]). The lists stay
//! honest both ways: a path on [`MODELLED`] or [`IGNORED`] that the corpus
//! no longer shows fails the test, and so does a path on [`UNCAPTURED`] that
//! it does show (move it to [`MODELLED`]).
//!
//! The documents are the captured `.xml` files rooted at `<vmix>` and the
//! body of every reply to `XML` in the capture transcripts. A transcript can
//! hold a state no file does: in `output-sources-20261207` only the
//! transcript shows an output on an input or a mix.
//!
//! The model's values are checked against an independent walk of each
//! document, [`State::tally`] against the tally lines vMix sent with the
//! documents in the capture transcripts, and [`State::input`] against
//! what vMix put on output 2 for each `Input` the transcripts sent
//! `SetOutput2 Value=Input`.

// The whole crate is test code, so helpers may panic like the tests.
#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use grafton_vmix::function::{MixNumber, OutputSlot, OutputSource};
use grafton_vmix::state::{
    InputKind, Output, OutputKind, Playback, TitleFieldKind, TransitionEffect,
};
use grafton_vmix::{InputRef, State, Tally, TallyState};
use percent_encoding::percent_decode_str;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

/// Root of the captured corpus.
const CORPUS: &str = "tests/corpus/29.0.0.47";

/// Number of captured `.xml` files rooted at `<vmix>`.
const DOCUMENTS: usize = 944;

/// Number of documents in the capture transcripts: the body of every reply
/// to `XML`.
const TRANSCRIPT_DOCUMENTS: usize = 3943;

/// Number of documents in the capture transcripts that pair with a tally
/// vMix sent (see [`tally_pairs`]).
const TALLY_PAIRS: usize = 1168;

/// Number of `SetOutput2 Value=Input` requests in the capture transcripts
/// that sent an `Input` (see [`input_requests`]).
const INPUT_REQUESTS: usize = 77;

/// Paths the public model exposes, with the item that exposes each.
const MODELLED: &[(&str, &str)] = &[
    ("vmix", "State"),
    ("vmix/version", "State::version"),
    ("vmix/edition", "State::edition"),
    ("vmix/preset", "State::preset"),
    ("vmix/active", "State::program"),
    ("vmix/preview", "State::preview"),
    ("vmix/fadeToBlack", "State::fade_to_black"),
    ("vmix/recording", "State::recording"),
    ("vmix/streaming", "State::streaming"),
    ("vmix/external", "State::external"),
    ("vmix/playList", "State::playlist"),
    ("vmix/multiCorder", "State::multi_corder"),
    ("vmix/fullscreen", "State::fullscreen"),
    ("vmix/inputs", "State::inputs"),
    ("vmix/inputs/input", "Input and Input::text"),
    ("vmix/inputs/input/@key", "Input::key"),
    ("vmix/inputs/input/@number", "Input::number"),
    ("vmix/inputs/input/@type", "Input::kind"),
    ("vmix/inputs/input/@title", "Input::title"),
    ("vmix/inputs/input/@shortTitle", "Input::short_title"),
    ("vmix/inputs/input/@state", "Input::playback"),
    ("vmix/inputs/input/@position", "Input::position"),
    ("vmix/inputs/input/@duration", "Input::duration"),
    ("vmix/inputs/input/@loop", "Input::looping"),
    ("vmix/inputs/input/@selectedIndex", "Input::selected_index"),
    ("vmix/inputs/input/@muted", "InputAudio::muted"),
    ("vmix/inputs/input/@volume", "InputAudio::amplitude"),
    ("vmix/inputs/input/@balance", "InputAudio::balance"),
    ("vmix/inputs/input/@solo", "InputAudio::solo"),
    ("vmix/inputs/input/@soloPFL", "InputAudio::solo_pfl"),
    ("vmix/inputs/input/@audiobusses", "InputAudio::buses"),
    ("vmix/inputs/input/@meterF1", "InputAudio::meter_left"),
    ("vmix/inputs/input/@meterF2", "InputAudio::meter_right"),
    ("vmix/inputs/input/@gainDb", "InputAudio::gain_db"),
    (
        "vmix/inputs/input/text",
        "TitleField (Text) and TitleField::value",
    ),
    ("vmix/inputs/input/text/@index", "TitleField::index"),
    ("vmix/inputs/input/text/@name", "TitleField::name"),
    (
        "vmix/inputs/input/color",
        "TitleField (Color) and TitleField::value",
    ),
    ("vmix/inputs/input/color/@index", "TitleField::index"),
    ("vmix/inputs/input/color/@name", "TitleField::name"),
    ("vmix/overlays", "State::overlays"),
    ("vmix/overlays/overlay", "Overlay::input"),
    ("vmix/overlays/overlay/@number", "Overlay::number"),
    ("vmix/transitions", "State::transitions"),
    ("vmix/transitions/transition", "Transition"),
    ("vmix/transitions/transition/@number", "Transition::number"),
    ("vmix/transitions/transition/@effect", "Transition::effect"),
    (
        "vmix/transitions/transition/@duration",
        "Transition::duration",
    ),
    ("vmix/outputs", "State::outputs"),
    ("vmix/outputs/output", "Output"),
    ("vmix/outputs/output/@type", "Output::kind"),
    ("vmix/outputs/output/@number", "Output::number"),
    ("vmix/outputs/output/@source", "Output::source"),
    ("vmix/outputs/output/@inputNumber", "Output::source"),
    ("vmix/outputs/output/@mix", "Output::source"),
    ("vmix/outputs/output/@ndi", "Output::ndi"),
    ("vmix/audio", "State::audio"),
    ("vmix/audio/master", "Audio::master"),
    ("vmix/audio/master/@volume", "Master::amplitude"),
    ("vmix/audio/master/@muted", "Master::muted"),
    (
        "vmix/audio/master/@headphonesVolume",
        "Master::headphones_amplitude",
    ),
    ("vmix/audio/master/@meterF1", "Master::meter_left"),
    ("vmix/audio/master/@meterF2", "Master::meter_right"),
    ("vmix/dynamic", "State::dynamic"),
    ("vmix/dynamic/input1", "Dynamic::inputs[0]"),
    ("vmix/dynamic/input2", "Dynamic::inputs[1]"),
    ("vmix/dynamic/input3", "Dynamic::inputs[2]"),
    ("vmix/dynamic/input4", "Dynamic::inputs[3]"),
    ("vmix/dynamic/value1", "Dynamic::values[0]"),
    ("vmix/dynamic/value2", "Dynamic::values[1]"),
    ("vmix/dynamic/value3", "Dynamic::values[2]"),
    ("vmix/dynamic/value4", "Dynamic::values[3]"),
    ("vmix/mix", "State::mixes"),
    ("vmix/mix/@number", "Mix::number"),
    ("vmix/mix/active", "Mix::program"),
    ("vmix/mix/preview", "Mix::preview"),
];

/// Paths the model skips on purpose, with the reason. vMix 29.0.0.47 emitted
/// nothing in the captured corpus that the model leaves out.
const IGNORED: &[(&str, &str)] = &[];

/// Paths the model reads that the vMix document format has but no captured
/// document contains, with the item that exposes each. The captured
/// productions use no auxiliary bus or image title field; the crate's
/// functions set them (`SetBusAVolume`, `BusXAudioOn`, `SetImage`) and the
/// model reads them back. `{bus}` stands for each of `busA` to `busG`.
const UNCAPTURED: &[(&str, &str)] = &[
    ("vmix/audio/{bus}", "Bus and Audio::buses"),
    ("vmix/audio/{bus}/@volume", "Bus::amplitude"),
    ("vmix/audio/{bus}/@muted", "Bus::muted"),
    ("vmix/audio/{bus}/@meterF1", "Bus::meter_left"),
    ("vmix/audio/{bus}/@meterF2", "Bus::meter_right"),
    ("vmix/audio/{bus}/@solo", "Bus::solo"),
    ("vmix/audio/{bus}/@sendToMaster", "Bus::send_to_master"),
    (
        "vmix/inputs/input/image",
        "TitleField (Image) and TitleField::value",
    ),
    ("vmix/inputs/input/image/@index", "TitleField::index"),
    ("vmix/inputs/input/image/@name", "TitleField::name"),
];

/// The bus letters `{bus}` stands for in [`UNCAPTURED`].
const BUS_LETTERS: &str = "ABCDEFG";

/// Every run of captured pairs whose tallies differ in one input because a
/// transition was starting, and the document and vMix's tally disagreed
/// until it was under way: the capture, the transcript rows of the first and
/// last documents of the run, the input, its state in [`State::tally`] and
/// in the tally vMix sent. [`with_virtual_sources`] accounts for the inputs
/// virtual inputs take their pictures from.
const TALLY_DIFFERENCES: &[(&str, RangeInclusive<usize>, u32, TallyState, TallyState)] = &[
    // `Fade Input=3&Duration=500`, then `CutDirect Input=4` mid-fade: vMix
    // already has the incoming input 3 on air.
    (
        "cut-during-fade-20261123",
        19..=19,
        3,
        TallyState::Preview,
        TallyState::Program,
    ),
    // `fade-without-duration`, `merge-without-duration` and
    // `zoom-without-duration`: input 3 fades in from Preview.
    (
        "gaps-20261206",
        20..=35,
        3,
        TallyState::Preview,
        TallyState::Program,
    ),
    (
        "gaps-20261206",
        101..=113,
        3,
        TallyState::Preview,
        TallyState::Program,
    ),
    (
        "gaps-20261206",
        185..=197,
        3,
        TallyState::Preview,
        TallyState::Program,
    ),
    // `fade-without-input` and `fade-without-input-or-duration`: the virtual
    // input 21 on Preview fades in, and with it its source, input 5.
    (
        "gaps-20261206",
        266..=278,
        21,
        TallyState::Preview,
        TallyState::Program,
    ),
    (
        "gaps-20261206",
        347..=359,
        21,
        TallyState::Preview,
        TallyState::Program,
    ),
    // With the named transitions' Duration omitted, input 24 is already
    // tallied as Program while XML still shows it on Preview.
    // Fade.
    (
        "contracts-switching-20261206",
        60..=69,
        24,
        TallyState::Preview,
        TallyState::Program,
    ),
    // Merge.
    (
        "contracts-switching-20261206",
        126..=135,
        24,
        TallyState::Preview,
        TallyState::Program,
    ),
    // Zoom.
    (
        "contracts-switching-20261206",
        192..=201,
        24,
        TallyState::Preview,
        TallyState::Program,
    ),
    // Wipe.
    (
        "contracts-switching-20261206",
        258..=267,
        24,
        TallyState::Preview,
        TallyState::Program,
    ),
    // Slide.
    (
        "contracts-switching-20261206",
        324..=333,
        24,
        TallyState::Preview,
        TallyState::Program,
    ),
    // `Stinger1` starting with a GT title as its stinger: the document lists
    // the title on overlay channel 9 before vMix tallies it, which it does
    // from the next snapshots on (see OVERLAY_TALLIES).
    (
        "media-stinger-target-20261123",
        27..=37,
        3,
        TallyState::Program,
        TallyState::Off,
    ),
    (
        "media-title-stinger-20261123",
        37..=44,
        3,
        TallyState::Program,
        TallyState::Off,
    ),
    (
        "media-title-stinger-repeat-20261123",
        38..=41,
        3,
        TallyState::Program,
        TallyState::Off,
    ),
];

/// Documents vMix served before it pushed the tally of their state: the
/// capture, the transcript row of the document and the row of the tally vMix
/// pushed for it afterwards. The latest tally before such a document is that
/// of an earlier state, and covers another number of inputs than the
/// document lists.
const LATE_TALLIES: &[(&str, usize, usize)] = &[
    // The restore of `output2-removed` sent two `RemoveInput` commands, one
    // straight after the other. vMix acknowledged each at once and removed
    // the inputs later, one at a time: it pushed the tally of 23 inputs,
    // served this document of 22 and pushed their tally after it.
    ("added-inputs-20261208", 1782, 1783),
];

/// Pairs that show vMix tallying an overlay input as Program, which must be
/// among those checked: the capture, the transcript row of the document and
/// the tally vMix sent.
const OVERLAY_TALLIES: &[(&str, usize, &str)] = &[
    // Input 1 on Program, input 2 on Preview and on overlay channel 1.
    ("outputs-20261123", 59, "110"),
    // `overlay-toggle-2.xml`: input 1 on Program, input 4 on Preview, input
    // 5 on overlay channel 1.
    ("events-20261123", 257, "100210000000000000000"),
    // Input 1 on Program, input 2 on Preview, and the GT stinger, input 3,
    // on overlay channel 9 while `Stinger1` plays.
    ("media-stinger-target-20261123", 43, "121"),
];

/// A failure with the document or path it concerns.
type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// One state document.
struct Document {
    /// Where it is: the path of a file, or a capture and the transcript row
    /// of the document.
    at: String,
    text: String,
}

/// The captured corpus directory.
fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(CORPUS)
}

/// Every `.xml` file under `dir`, recursively.
fn xml_files(dir: &Path, found: &mut Vec<PathBuf>) -> TestResult {
    for entry in fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            xml_files(&path, found)?;
        } else if path.extension().is_some_and(|extension| extension == "xml") {
            found.push(path);
        }
    }
    Ok(())
}

/// The name of an element.
fn name(element: &BytesStart<'_>) -> String {
    element.name().as_ref().to_owned()
}

/// The attributes of an element, decoded and unescaped.
fn attributes(element: &BytesStart<'_>) -> TestResult<BTreeMap<String, String>> {
    let mut attributes = BTreeMap::new();
    for attribute in element.attributes() {
        let attribute = attribute?;
        let value = attribute.normalized_value(XmlVersion::Implicit1_0)?;
        attributes.insert(attribute.key.as_ref().to_owned(), value.into_owned());
    }
    Ok(attributes)
}

/// The captured `.xml` files rooted at `<vmix>`, sorted by path.
fn files() -> TestResult<Vec<Document>> {
    let mut paths = Vec::new();
    xml_files(&corpus(), &mut paths)?;
    paths.sort();
    let mut documents = Vec::new();
    for path in paths {
        let text =
            fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let mut reader = Reader::from_str(&text);
        let is_state = loop {
            match reader.read_event() {
                Ok(Event::Start(element) | Event::Empty(element)) => {
                    break name(&element) == "vmix";
                }
                Ok(Event::Eof) | Err(_) => break false,
                Ok(_) => {}
            }
        };
        if is_state {
            documents.push(Document {
                at: path.display().to_string(),
                text,
            });
        }
    }
    Ok(documents)
}

/// Every captured document: the files, then the documents in the
/// transcripts.
fn documents() -> TestResult<Vec<Document>> {
    let mut documents = files()?;
    documents.extend(transcript_documents()?);
    Ok(documents)
}

/// One element as the walk reads it.
#[derive(Default)]
struct Element {
    /// Its attributes.
    attributes: BTreeMap<String, String>,
    /// Its direct text, child elements' text excluded.
    text: String,
}

impl Element {
    /// The attribute `name`, empty when absent.
    fn attribute(&self, name: &str) -> &str {
        self.attributes.get(name).map_or("", String::as_str)
    }

    /// The flag attribute `name`, `None` when absent.
    fn flag(&self, name: &str) -> Option<bool> {
        self.attributes.get(name).map(|value| flag(value))
    }

    /// The number attribute `name`, `None` when absent.
    fn real(&self, name: &str) -> Option<f64> {
        self.attributes.get(name).map(|value| number(value))
    }

    /// The whole-number attribute `name`, `None` when absent.
    fn whole(&self, name: &str) -> Option<u32> {
        self.attributes.get(name).map(|value| number(value))
    }
}

/// One input as the walk reads it.
#[derive(Default)]
struct WalkedInput {
    element: Element,
    /// Title fields: the element name (`text`, `color` or `image`) and the
    /// element.
    fields: Vec<(String, Element)>,
}

/// One `<mix>` as the walk reads it.
#[derive(Default)]
struct WalkedMix {
    number: String,
    active: String,
    preview: String,
}

/// What the test reads from one document without the model.
#[derive(Default)]
struct Walk {
    /// Every element and attribute path.
    paths: BTreeSet<String>,
    /// Text of each value element directly under `vmix`, by name.
    scalars: BTreeMap<String, String>,
    inputs: Vec<WalkedInput>,
    overlays: Vec<Element>,
    transitions: Vec<Element>,
    outputs: Vec<Element>,
    master: Option<Element>,
    /// `busA` to `busG`, by element name, in document order.
    buses: Vec<(String, Element)>,
    /// Text of each `<dynamic>` slot, by name.
    dynamic: BTreeMap<String, String>,
    mixes: Vec<WalkedMix>,
}

impl Walk {
    /// The text of the value element `name` directly under `vmix`.
    fn scalar(&self, name: &str) -> &str {
        self.scalars.get(name).map_or("", String::as_str)
    }

    /// Record an element at `path`.
    fn start(&mut self, path: &str, element: Element) {
        let parts: Vec<&str> = path.split('/').collect();
        match parts.as_slice() {
            ["vmix", "inputs", "input"] => self.inputs.push(WalkedInput {
                element,
                fields: Vec::new(),
            }),
            [
                "vmix",
                "inputs",
                "input",
                kind @ ("text" | "color" | "image"),
            ] => {
                if let Some(input) = self.inputs.last_mut() {
                    input.fields.push(((*kind).to_owned(), element));
                }
            }
            ["vmix", "overlays", "overlay"] => self.overlays.push(element),
            ["vmix", "transitions", "transition"] => self.transitions.push(element),
            ["vmix", "outputs", "output"] => self.outputs.push(element),
            ["vmix", "audio", "master"] => self.master = Some(element),
            ["vmix", "audio", bus] if bus.starts_with("bus") => {
                self.buses.push(((*bus).to_owned(), element));
            }
            ["vmix", "mix"] => self.mixes.push(WalkedMix {
                number: element.attribute("number").to_owned(),
                ..WalkedMix::default()
            }),
            _ => {}
        }
    }

    /// Where text at `path` belongs, if the test reads it.
    fn text_at(&mut self, path: &str) -> Option<&mut String> {
        let parts: Vec<&str> = path.split('/').collect();
        match parts.as_slice() {
            ["vmix", "inputs", "input"] => Some(&mut self.inputs.last_mut()?.element.text),
            ["vmix", "inputs", "input", _] => {
                Some(&mut self.inputs.last_mut()?.fields.last_mut()?.1.text)
            }
            ["vmix", "overlays", "overlay"] => Some(&mut self.overlays.last_mut()?.text),
            ["vmix", "dynamic", slot] => Some(self.dynamic.entry((*slot).to_owned()).or_default()),
            ["vmix", "mix", "active"] => Some(&mut self.mixes.last_mut()?.active),
            ["vmix", "mix", "preview"] => Some(&mut self.mixes.last_mut()?.preview),
            ["vmix", scalar] => Some(self.scalars.entry((*scalar).to_owned()).or_default()),
            _ => None,
        }
    }
}

fn walk(document: &Document) -> TestResult<Walk> {
    let at = |error: &dyn Error| format!("{}: {error}", document.at);
    let mut walk = Walk::default();
    let mut stack: Vec<String> = Vec::new();
    let mut reader = Reader::from_str(&document.text);
    loop {
        let event = reader.read_event().map_err(|error| at(&error))?;
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                stack.push(name(element));
                let path = stack.join("/");
                let attributes = attributes(element).map_err(|error| at(&*error))?;
                for key in attributes.keys() {
                    walk.paths.insert(format!("{path}/@{key}"));
                }
                walk.start(
                    &path,
                    Element {
                        attributes,
                        text: String::new(),
                    },
                );
                walk.paths.insert(path);
                if matches!(event, Event::Empty(_)) {
                    stack.pop();
                }
            }
            Event::End(_) => {
                stack.pop();
            }
            Event::Text(text) => {
                if let Some(target) = walk.text_at(&stack.join("/")) {
                    target.push_str(&text.xml10_content());
                }
            }
            Event::GeneralRef(reference) => {
                let resolved = match reference.resolve_char_ref().map_err(|error| at(&error))? {
                    Some(character) => character.to_string(),
                    None => {
                        quick_xml::escape::resolve_predefined_entity(&reference.xml10_content())
                            .ok_or_else(|| {
                                format!("{}: unknown entity {reference:?}", document.at)
                            })?
                            .to_owned()
                    }
                };
                if let Some(target) = walk.text_at(&stack.join("/")) {
                    target.push_str(&resolved);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(walk)
}

fn parse(document: &Document) -> TestResult<State> {
    State::parse(&document.text).map_err(|error| format!("{}: {error}", document.at).into())
}

/// A vMix flag, which the documents write as `True` or `False`.
fn flag(text: &str) -> bool {
    match text {
        "True" => true,
        "False" => false,
        other => panic!("not a vMix flag: {other:?}"),
    }
}

/// A number the documents write in decimal.
fn number<T: FromStr>(text: &str) -> T {
    text.parse()
        .unwrap_or_else(|_| panic!("not a number: {text:?}"))
}

/// The input number a bus element, an overlay or an output's `inputNumber`
/// holds, `None` for `0` or nothing.
fn bus(text: &str) -> Option<u32> {
    (!text.is_empty())
        .then(|| number(text))
        .filter(|number| *number != 0)
}

/// Check every value the model reads from `document` against the walk.
fn check_values(document: &Document) -> TestResult {
    let state = parse(document)?;
    let walk = walk(document)?;
    let at = &document.at;

    assert_eq!(state.version, walk.scalar("version"), "{at}: version");
    assert_eq!(state.edition, walk.scalar("edition"), "{at}: edition");
    assert_eq!(
        state.preset.as_deref(),
        Some(walk.scalar("preset")).filter(|preset| !preset.is_empty()),
        "{at}: preset"
    );
    assert_eq!(state.program, bus(walk.scalar("active")), "{at}: program");
    assert_eq!(state.preview, bus(walk.scalar("preview")), "{at}: preview");
    for (element, value) in [
        ("fadeToBlack", state.fade_to_black),
        ("recording", state.recording),
        ("streaming", state.streaming),
        ("external", state.external),
        ("playList", state.playlist),
        ("multiCorder", state.multi_corder),
        ("fullscreen", state.fullscreen),
    ] {
        let expected = walk.scalars.get(element).map(|text| flag(text));
        assert_eq!(value, expected, "{at}: {element}");
    }

    assert_eq!(state.inputs.len(), walk.inputs.len(), "{at}: input count");
    for (input, walked) in state.inputs.iter().zip(&walk.inputs) {
        let raw = &walked.element;
        let number_of = raw.attribute("number");
        let at = format!("{at}: input {number_of}");
        assert_eq!(input.number, number::<u32>(number_of), "{at}");
        assert_eq!(input.key, raw.attribute("key"), "{at}: key");
        // Every captured type is one the model recognises.
        let kind = match raw.attribute("type") {
            "NDI" => InputKind::Ndi,
            "Virtual" => InputKind::Virtual,
            "Colour" => InputKind::Colour,
            "Blank" => InputKind::Blank,
            "GT" => InputKind::Gt,
            "Mix" => InputKind::Mix,
            other => panic!("{at} has unexpected type {other:?}"),
        };
        assert_eq!(input.kind, Some(kind), "{at}: type");
        assert_eq!(input.title, raw.attribute("title"), "{at}: title");
        assert_eq!(input.short_title, raw.attribute("shortTitle"), "{at}");
        // Text that is only whitespace reads as empty (see `State::parse`).
        // vMix wrote such text for the input `title-blank` titled with a
        // single space, in `added-inputs-20261208`.
        let blank = raw
            .text
            .bytes()
            .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'));
        let text = if blank { "" } else { raw.text.as_str() };
        assert_eq!(input.text, text, "{at}: text");
        let expected_state = match raw.attribute("state") {
            "Running" => Playback::Running,
            "Paused" => Playback::Paused,
            other => panic!("{at} has unexpected state {other:?}"),
        };
        assert_eq!(input.playback, Some(expected_state), "{at}: playback");
        // Every captured input reports its position and duration.
        let millis = |name| Some(Duration::from_millis(number(raw.attribute(name))));
        assert_eq!(input.position, millis("position"), "{at}: position");
        assert_eq!(input.duration, millis("duration"), "{at}: duration");
        assert_eq!(input.looping, raw.flag("loop"), "{at}: loop");
        assert_eq!(
            input.selected_index,
            raw.whole("selectedIndex"),
            "{at}: selectedIndex"
        );

        let audio_attributes = [
            "muted",
            "volume",
            "balance",
            "solo",
            "soloPFL",
            "audiobusses",
            "meterF1",
            "meterF2",
            "gainDb",
        ];
        let has_audio = audio_attributes
            .iter()
            .any(|name| raw.attributes.contains_key(*name));
        assert_eq!(input.audio.is_some(), has_audio, "{at}: audio");
        if let Some(audio) = &input.audio {
            assert_eq!(audio.muted, raw.flag("muted"), "{at}: muted");
            assert_eq!(audio.amplitude, raw.real("volume"), "{at}: volume");
            assert_eq!(audio.balance, raw.real("balance"), "{at}: balance");
            assert_eq!(audio.solo, raw.flag("solo"), "{at}: solo");
            assert_eq!(audio.solo_pfl, raw.flag("soloPFL"), "{at}: soloPFL");
            assert_eq!(audio.meter_left, raw.real("meterF1"), "{at}: meterF1");
            assert_eq!(audio.meter_right, raw.real("meterF2"), "{at}: meterF2");
            assert_eq!(audio.gain_db, raw.real("gainDb"), "{at}: gainDb");
            let letters: String = audio.buses.iter().map(|bus| bus.letter()).collect();
            assert_eq!(
                letters,
                raw.attribute("audiobusses").replace(',', ""),
                "{at}: audiobusses"
            );
        }

        let fields: Vec<_> = input
            .fields
            .iter()
            .map(|field| {
                (
                    field.kind,
                    field.index,
                    field.name.as_str(),
                    field.value.as_str(),
                )
            })
            .collect();
        let walked_fields: Vec<_> = walked
            .fields
            .iter()
            .map(|(kind, field)| {
                let kind = match kind.as_str() {
                    "text" => TitleFieldKind::Text,
                    "color" => TitleFieldKind::Color,
                    _ => TitleFieldKind::Image,
                };
                let index = number(field.attribute("index"));
                (kind, index, field.attribute("name"), field.text.as_str())
            })
            .collect();
        assert_eq!(fields, walked_fields, "{at}: title fields");
    }

    let overlays: Vec<_> = state
        .overlays
        .iter()
        .map(|overlay| (overlay.number, overlay.input))
        .collect();
    let walked: Vec<_> = walk
        .overlays
        .iter()
        .map(|overlay| (number(overlay.attribute("number")), bus(&overlay.text)))
        .collect();
    assert_eq!(overlays, walked, "{at}: overlays");

    let transitions: Vec<_> = state
        .transitions
        .iter()
        .map(|button| (button.number, button.effect.clone(), button.duration))
        .collect();
    let walked: Vec<_> = walk
        .transitions
        .iter()
        .map(|button| {
            // Every captured effect is one the model recognises.
            let effect = match button.attribute("effect") {
                "Fade" => TransitionEffect::Fade,
                "Merge" => TransitionEffect::Merge,
                "Wipe" => TransitionEffect::Wipe,
                "CubeZoom" => TransitionEffect::CubeZoom,
                other => panic!("{at} has unexpected effect {other:?}"),
            };
            (
                number(button.attribute("number")),
                Some(effect),
                Some(Duration::from_millis(number(button.attribute("duration")))),
            )
        })
        .collect();
    assert_eq!(transitions, walked, "{at}: transitions");

    let outputs: Vec<_> = state
        .outputs
        .iter()
        .map(|output| {
            (
                output.kind.clone(),
                output.number,
                output.source.clone(),
                output.ndi,
            )
        })
        .collect();
    let walked: Vec<_> = walk
        .outputs
        .iter()
        .map(|output| {
            // Every captured type is one the model recognises.
            let kind = match output.attribute("type") {
                "output" => OutputKind::Output,
                "fullscreen" => OutputKind::Fullscreen,
                other => panic!("{at} has unexpected output type {other:?}"),
            };
            // The captured sources are the four buses, an input or a mix
            // with its number, and the numbers vMix writes after a `Mix`
            // below 0, which are kept as written.
            let source = match output.attribute("source") {
                "Output" => OutputSource::Output,
                "Preview" => OutputSource::Preview,
                "MultiView" => OutputSource::MultiView,
                "Replay" => OutputSource::Replay,
                "Input" => {
                    let input = bus(output.attribute("inputNumber"));
                    OutputSource::Input(InputRef::from(input.expect("an input number")))
                }
                "Mix" => {
                    let mix = output.whole("mix").expect("a mix number");
                    OutputSource::Mix(MixNumber::try_from(mix + 1).expect("a mix"))
                }
                other => {
                    assert!(other.parse::<u32>().is_ok(), "{at}: source {other:?}");
                    OutputSource::from(other)
                }
            };
            (
                Some(kind),
                number(output.attribute("number")),
                Some(source),
                output.flag("ndi"),
            )
        })
        .collect();
    assert_eq!(outputs, walked, "{at}: outputs");
    for (output, (kind, number, ..)) in state.outputs.iter().zip(walked) {
        let slot = match (kind, number) {
            (Some(OutputKind::Output), 2) => Some(OutputSlot::Output2),
            (Some(OutputKind::Output), 3) => Some(OutputSlot::Output3),
            (Some(OutputKind::Output), 4) => Some(OutputSlot::Output4),
            (Some(OutputKind::Fullscreen), 1) => Some(OutputSlot::Fullscreen),
            (Some(OutputKind::Fullscreen), 2) => Some(OutputSlot::Fullscreen2),
            _ => None,
        };
        assert_eq!(output.slot(), slot, "{at}: output slot");
    }

    let master = state.audio.master.map(|master| {
        (
            master.amplitude,
            master.muted,
            master.headphones_amplitude,
            master.meter_left,
            master.meter_right,
        )
    });
    let walked = walk.master.as_ref().map(|master| {
        (
            master.real("volume"),
            master.flag("muted"),
            master.real("headphonesVolume"),
            master.real("meterF1"),
            master.real("meterF2"),
        )
    });
    assert_eq!(master, walked, "{at}: master");

    let buses: Vec<_> = state
        .audio
        .buses
        .iter()
        .map(|bus| {
            (
                format!("bus{}", bus.bus.letter()),
                bus.amplitude,
                bus.muted,
                bus.meter_left,
                bus.meter_right,
                bus.solo,
                bus.send_to_master,
            )
        })
        .collect();
    let walked: Vec<_> = walk
        .buses
        .iter()
        .map(|(name, bus)| {
            (
                name.clone(),
                bus.real("volume"),
                bus.flag("muted"),
                bus.real("meterF1"),
                bus.real("meterF2"),
                bus.flag("solo"),
                bus.flag("sendToMaster"),
            )
        })
        .collect();
    assert_eq!(buses, walked, "{at}: buses");

    for slot in 1..=4 {
        let text = |name: String| walk.dynamic.get(&name).cloned().unwrap_or_default();
        assert_eq!(
            state.dynamic.inputs[slot - 1],
            text(format!("input{slot}")),
            "{at}: dynamic input{slot}"
        );
        assert_eq!(
            state.dynamic.values[slot - 1],
            text(format!("value{slot}")),
            "{at}: dynamic value{slot}"
        );
    }

    let mixes: Vec<_> = state
        .mixes
        .iter()
        .map(|mix| (mix.number, mix.program, mix.preview))
        .collect();
    let walked: Vec<_> = walk
        .mixes
        .iter()
        .map(|mix| (number(&mix.number), bus(&mix.active), bus(&mix.preview)))
        .collect();
    assert_eq!(mixes, walked, "{at}: mixes");
    Ok(())
}

#[test]
fn the_corpus_has_the_expected_documents() -> TestResult {
    assert_eq!(
        files()?.len(),
        DOCUMENTS,
        "the captured corpus changed; review the path lists and update DOCUMENTS"
    );
    assert_eq!(
        transcript_documents()?.len(),
        TRANSCRIPT_DOCUMENTS,
        "the captured transcripts changed; review the path lists and update TRANSCRIPT_DOCUMENTS"
    );
    Ok(())
}

#[test]
fn every_captured_document_parses() -> TestResult {
    for document in documents()? {
        let tolerant = parse(&document)?;
        let strict = State::parse_strict(&document.text)
            .map_err(|error| format!("{}: {error}", document.at))?;
        assert_eq!(strict, tolerant, "{}", document.at);
    }
    Ok(())
}

/// [`UNCAPTURED`] with `{bus}` expanded to `busA` to `busG`.
fn uncaptured() -> BTreeSet<String> {
    UNCAPTURED
        .iter()
        .flat_map(|(path, _)| {
            if path.contains("{bus}") {
                BUS_LETTERS
                    .chars()
                    .map(|letter| path.replace("{bus}", &format!("bus{letter}")))
                    .collect()
            } else {
                vec![(*path).to_owned()]
            }
        })
        .collect()
}

#[test]
fn every_path_is_modelled_or_ignored_and_every_listed_path_is_seen() -> TestResult {
    let mut seen = BTreeSet::new();
    for document in documents()? {
        seen.extend(walk(&document)?.paths);
    }
    let listed: BTreeSet<&str> = MODELLED
        .iter()
        .chain(IGNORED)
        .map(|(path, _)| *path)
        .collect();
    assert_eq!(
        listed.len(),
        MODELLED.len() + IGNORED.len(),
        "a path is listed twice"
    );
    let uncaptured = uncaptured();
    assert!(
        uncaptured
            .iter()
            .all(|path| !listed.contains(path.as_str())),
        "a path is listed as both captured and uncaptured"
    );

    let unlisted: Vec<&str> = seen
        .iter()
        .map(String::as_str)
        .filter(|path| !listed.contains(path))
        .collect();
    assert!(
        unlisted.is_empty(),
        "paths on neither MODELLED nor IGNORED (move any on UNCAPTURED to MODELLED):\n  {}",
        unlisted.join("\n  ")
    );

    let unseen: Vec<&str> = listed
        .iter()
        .copied()
        .filter(|path| !seen.contains(*path))
        .collect();
    assert!(
        unseen.is_empty(),
        "listed paths the corpus never shows:\n  {}",
        unseen.join("\n  ")
    );
    Ok(())
}

#[test]
fn model_values_match_the_documents() -> TestResult {
    for document in documents()? {
        check_values(&document)?;
    }
    Ok(())
}

/// A document with every [`UNCAPTURED`] path, in the vMix document format,
/// around the captured paths it needs. It also holds two mixes, each with a
/// bus that holds no input: a captured document holds one `<mix>` at most,
/// with an input on both of its buses.
fn uncaptured_document() -> Document {
    let buses: String = BUS_LETTERS
        .chars()
        .zip(1..)
        .map(|(letter, step)| {
            let flag = if step % 2 == 0 { "True" } else { "False" };
            format!(
                r#"<bus{letter} volume="{}" muted="{flag}" meterF1="0.{step}" meterF2="0.0{step}" solo="{flag}" sendToMaster="True" />"#,
                step * 10
            )
        })
        .collect();
    let text = format!(
        r#"<vmix><version>29.0.0.47</version><inputs><input key="k1" number="1" type="GT" title="Title" shortTitle="Title" state="Running" position="0" duration="0" loop="False">title.gtzip<text index="0" name="Name.Text">Ann</text><image index="0" name="Logo.Source">assets\logo.png</image><image index="1" name="Photo.Source"></image></input></inputs><active>1</active><preview>1</preview><audio><master volume="100" muted="False" meterF1="0" meterF2="0" headphonesVolume="100" />{buses}</audio><mix number="2"><active>1</active><preview>0</preview></mix><mix number="3"><active>0</active><preview>1</preview></mix></vmix>"#
    );
    Document {
        at: "uncaptured document".to_owned(),
        text,
    }
}

#[test]
fn the_uncaptured_paths_are_read_by_the_model() -> TestResult {
    let document = uncaptured_document();
    let paths = walk(&document)?.paths;
    let uncaptured = uncaptured();
    let listed: BTreeSet<&str> = MODELLED.iter().map(|(path, _)| *path).collect();
    for path in &paths {
        assert!(
            uncaptured.contains(path) || listed.contains(path.as_str()),
            "{path} is on no list"
        );
    }
    for path in &uncaptured {
        assert!(paths.contains(path), "the document lacks {path}");
    }

    check_values(&document)?;
    let state = parse(&document)?;
    assert_eq!(state.audio.buses.len(), BUS_LETTERS.len());
    let kinds: Vec<_> = state.inputs[0]
        .fields
        .iter()
        .map(|field| field.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            TitleFieldKind::Text,
            TitleFieldKind::Image,
            TitleFieldKind::Image
        ]
    );
    assert_eq!(state.mixes.len(), 2);
    Ok(())
}

/// One row of a capture transcript.
struct Row {
    connection: u64,
    kind: String,
    text: String,
}

/// The rows of the transcript of the capture in `dir`, if it has one.
fn transcript(dir: &Path) -> TestResult<Option<Vec<Row>>> {
    use base64::Engine;
    use std::io::Read;

    let path = dir.join("transcript.json.gz");
    if !path.exists() {
        return Ok(None);
    }
    let mut json = Vec::new();
    flate2::read::GzDecoder::new(fs::File::open(&path)?).read_to_end(&mut json)?;
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&json)?;
    let mut decoded = Vec::with_capacity(rows.len());
    for row in rows {
        let field = |name: &str| {
            row[name]
                .as_str()
                .ok_or(format!("{}: {name}", path.display()))
        };
        let bytes = base64::engine::general_purpose::STANDARD.decode(field("base64")?)?;
        decoded.push(Row {
            connection: row["connection"].as_u64().ok_or("connection")?,
            kind: field("kind")?.to_owned(),
            text: String::from_utf8_lossy(&bytes).trim().to_owned(),
        });
    }
    Ok(Some(decoded))
}

/// Every capture that has a transcript, sorted by name: the name and the
/// transcript's rows.
fn transcripts() -> TestResult<Vec<(String, Vec<Row>)>> {
    let mut captures: Vec<PathBuf> = fs::read_dir(corpus())?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    captures.sort();
    let mut transcripts = Vec::new();
    for dir in captures {
        let Some(rows) = transcript(&dir)? else {
            continue;
        };
        let capture = dir
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("capture name")?
            .to_owned();
        transcripts.push((capture, rows));
    }
    Ok(transcripts)
}

/// The documents in the capture transcripts, by capture and transcript row:
/// the body of every reply to `XML`.
fn transcript_documents() -> TestResult<Vec<Document>> {
    let mut documents = Vec::new();
    for (capture, rows) in transcripts()? {
        for (index, row) in rows.into_iter().enumerate() {
            if row.kind == "xmlBody" {
                documents.push(Document {
                    at: format!("{capture} row {index}"),
                    text: row.text,
                });
            }
        }
    }
    Ok(documents)
}

/// A state document in a transcript and the tally vMix sent for the same
/// state.
struct TallyPair {
    capture: String,
    /// Transcript row of the document.
    row: usize,
    state: State,
    /// The tally vMix sent.
    vmix: Tally,
}

/// The digits of a `TALLY OK` line.
fn tally_line(text: &str) -> Option<&str> {
    text.strip_prefix("TALLY OK").map(str::trim_start)
}

/// Every document in the transcripts paired with the tally vMix sent for
/// the same state: the reply to a `TALLY` query sent right after the
/// document on the same connection, or else, on a connection subscribed to
/// tally, the latest `TALLY OK` line before the document with no command
/// but `XML` or `TALLY` sent since. A document on [`LATE_TALLIES`] is paired
/// with the tally listed there instead, once the tally this rule gives is
/// seen to cover another number of inputs than the document lists.
fn tally_pairs() -> TestResult<Vec<TallyPair>> {
    let mut pairs = Vec::new();
    for (capture, rows) in transcripts()? {
        let mut subscribed = BTreeSet::new();
        let mut latest: BTreeMap<u64, usize> = BTreeMap::new();
        for (index, row) in rows.iter().enumerate() {
            let connection = row.connection;
            match row.kind.as_str() {
                "command" => {
                    match row.text.as_str() {
                        "SUBSCRIBE TALLY" => {
                            subscribed.insert(connection);
                        }
                        "UNSUBSCRIBE TALLY" => {
                            subscribed.remove(&connection);
                        }
                        _ => {}
                    }
                    if !matches!(row.text.as_str(), "XML" | "TALLY") {
                        latest.remove(&connection);
                    }
                }
                "event" | "reply" if tally_line(&row.text).is_some() => {
                    latest.insert(connection, index);
                }
                "xmlBody" => {
                    let mut next = rows
                        .iter()
                        .enumerate()
                        .skip(index + 1)
                        .filter(|(_, later)| later.connection == connection);
                    let queried = match (next.next(), next.next()) {
                        (Some((_, query)), Some((reply, answer)))
                            if query.kind == "command"
                                && query.text == "TALLY"
                                && answer.kind == "reply" =>
                        {
                            Some(reply)
                        }
                        _ => None,
                    };
                    let pushed = subscribed
                        .contains(&connection)
                        .then(|| latest.get(&connection).copied())
                        .flatten();
                    let Some(by_rule) = queried.or(pushed) else {
                        continue;
                    };
                    let digits = |tally_row: usize| {
                        tally_line(&rows[tally_row].text)
                            .ok_or(format!("{capture} row {tally_row}: not a tally line"))
                    };
                    let state = State::parse(&row.text)
                        .map_err(|error| format!("{capture} row {index}: {error}"))?;
                    let late = LATE_TALLIES
                        .iter()
                        .find(|(name, document, _)| *name == capture && *document == index);
                    let tally_row = match late {
                        Some((_, _, later)) => {
                            assert_ne!(
                                digits(by_rule)?.len(),
                                state.inputs.len(),
                                "{capture} row {index}: the tally before the document covers its inputs"
                            );
                            *later
                        }
                        None => by_rule,
                    };
                    pairs.push(TallyPair {
                        capture: capture.clone(),
                        row: index,
                        state,
                        vmix: Tally::parse(digits(tally_row)?)?,
                    });
                }
                _ => {}
            }
        }
    }
    Ok(pairs)
}

/// `tally` with the inputs virtual inputs take their pictures from: vMix
/// tallies each source with its virtual input. A virtual input names its
/// source in its short title, which is the title of the NDI input it takes
/// its picture from: in `edges-20261123` virtual input 8 on Program lit its
/// source, input 2, and in `gaps-20261206` virtual input 21 lit input 5 on
/// Preview and on Program. The document cannot show the link, so
/// [`State::tally`] leaves the sources as the buses show them.
fn with_virtual_sources(state: &State, tally: &Tally) -> TestResult<Tally> {
    let mut digits: Vec<char> = tally.as_str().chars().collect();
    let rank = |digit: char| match digit {
        '1' => 2,
        '2' => 1,
        _ => 0,
    };
    for input in &state.inputs {
        if input.kind != Some(InputKind::Virtual) {
            continue;
        }
        let lit = tally
            .get(input.number)
            .ok_or(format!("input {} is not in the tally", input.number))?
            .digit();
        for source in state.inputs.iter().filter(|source| {
            source.kind == Some(InputKind::Ndi) && source.title == input.short_title
        }) {
            let slot = digits
                .get_mut(source.number as usize - 1)
                .ok_or(format!("input {} is not in the tally", source.number))?;
            if rank(lit) > rank(*slot) {
                *slot = lit;
            }
        }
    }
    Ok(Tally::parse(&digits.into_iter().collect::<String>())?)
}

#[test]
fn state_tally_matches_the_tally_vmix_sent() -> TestResult {
    let pairs = tally_pairs()?;
    let mut rows_seen = BTreeSet::new();
    for pair in &pairs {
        let at = format!("{} row {}", pair.capture, pair.row);
        let mut tally = pair.state.tally();
        let difference = TALLY_DIFFERENCES
            .iter()
            .find(|(capture, rows, ..)| *capture == pair.capture && rows.contains(&pair.row));
        if let Some((_, _, input, ours, theirs)) = difference {
            rows_seen.insert((pair.capture.as_str(), pair.row));
            assert_eq!(tally.get(*input), Some(*ours), "{at}");
            assert_eq!(pair.vmix.get(*input), Some(*theirs), "{at}");
            let mut digits: Vec<char> = tally.as_str().chars().collect();
            digits[*input as usize - 1] = theirs.digit();
            tally = Tally::parse(&digits.into_iter().collect::<String>())?;
        }
        assert_eq!(
            with_virtual_sources(&pair.state, &tally)?,
            pair.vmix,
            "{at}"
        );
    }
    for (capture, rows, ..) in TALLY_DIFFERENCES {
        for row in [rows.start(), rows.end()] {
            assert!(
                rows_seen.contains(&(*capture, *row)),
                "{capture} row {row} is not a checked pair"
            );
        }
    }
    for (capture, row, _) in LATE_TALLIES {
        assert!(
            pairs
                .iter()
                .any(|pair| pair.capture == *capture && pair.row == *row),
            "{capture} row {row} is not a checked pair"
        );
    }
    for (capture, row, digits) in OVERLAY_TALLIES {
        let pair = pairs
            .iter()
            .find(|pair| pair.capture == *capture && pair.row == *row)
            .ok_or(format!("{capture} row {row} is not a checked pair"))?;
        assert_eq!(pair.vmix.as_str(), *digits, "{capture} row {row}");
        assert!(
            pair.state
                .overlays
                .iter()
                .any(|overlay| overlay.input.is_some()),
            "{capture} row {row} shows no overlay"
        );
    }
    assert_eq!(
        pairs.len(),
        TALLY_PAIRS,
        "the captured pairs changed; review TALLY_DIFFERENCES and update TALLY_PAIRS"
    );
    Ok(())
}

/// A `SetOutput2 Value=Input` request in a transcript that sent an `Input`.
struct InputRequest {
    /// The capture and the transcript row of the request.
    at: String,
    /// The `Input` it sent.
    input: InputRef,
    /// The document vMix served last before the request, with no command
    /// sent in between.
    before: State,
    /// The document vMix served last before the next command.
    after: State,
}

/// The `Input` of `command`, if it is a `SetOutput2 Value=Input` request
/// that sends one. vMix reads a `+` in a request as a space: in
/// `edges-20261123`, `PreviewInput Input=NDI+Camera3+%28Chan+1%29` put the
/// input titled `NDI Camera3 (Chan 1)` on Preview.
fn requested_input(command: &str) -> TestResult<Option<InputRef>> {
    let Some(query) = command.strip_prefix("FUNCTION SetOutput2 ") else {
        return Ok(None);
    };
    let parameter = |name: &str| {
        query
            .split('&')
            .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
    };
    let (Some("Input"), Some(input)) = (parameter("Value"), parameter("Input")) else {
        return Ok(None);
    };
    let spaced = input.replace('+', " ");
    let token = percent_decode_str(&spaced).decode_utf8()?;
    Ok(Some(InputRef::Title(token.into_owned())))
}

/// Every `SetOutput2 Value=Input` request in the transcripts that sent an
/// `Input`, with the documents vMix served on the same connection before it
/// and after it.
fn input_requests() -> TestResult<Vec<InputRequest>> {
    let mut requests = Vec::new();
    for (capture, rows) in transcripts()? {
        for (index, row) in rows.iter().enumerate() {
            if row.kind != "command" {
                continue;
            }
            let Some(input) = requested_input(&row.text)? else {
                continue;
            };
            let at = format!("{capture} row {index}");
            let on_connection = |other: &Row| other.connection == row.connection;
            let last_document = |span: &[Row]| {
                span.iter()
                    .rposition(|other| on_connection(other) && other.kind == "xmlBody")
                    .ok_or(format!("{at}: no document"))
            };
            let state = |document: &Row| {
                State::parse(&document.text).map_err(|error| format!("{at}: {error}"))
            };
            let earlier = &rows[..index];
            let served = last_document(earlier)?;
            if earlier[served + 1..]
                .iter()
                .any(|other| other.kind == "command")
            {
                return Err(format!("{at}: a command follows the document before it").into());
            }
            let later = &rows[index + 1..];
            let until_next_command = later
                .iter()
                .position(|other| {
                    on_connection(other) && other.kind == "command" && other.text != "XML"
                })
                .map_or(later, |next| &later[..next]);
            let before = state(&earlier[served])?;
            let after = state(&until_next_command[last_document(until_next_command)?])?;
            requests.push(InputRequest {
                at,
                input,
                before,
                after,
            });
        }
    }
    Ok(requests)
}

/// The row of output 2 in `state`.
fn output2(state: &State) -> TestResult<&Output> {
    let output = state.output(OutputSlot::Output2).ok_or("no output 2")?;
    Ok(output)
}

#[test]
fn state_input_selects_the_input_vmix_selected() -> TestResult {
    let requests = input_requests()?;
    for request in &requests {
        let InputRequest {
            at,
            input,
            before,
            after,
        } = request;
        let row = output2(after)?;
        // vMix leaves the row as it is for an `Input` that selects none. It
        // writes Preview for one that reads as 0, Output for one that reads
        // as -1 and the number of any other input it selects. No captured
        // request names what the output shows already.
        let selected = if row == output2(before)? {
            None
        } else {
            match &row.source {
                Some(OutputSource::Input(InputRef::Number(number))) => Some(
                    before
                        .input(*number)
                        .ok_or(format!("{at}: no input {number}"))?,
                ),
                Some(OutputSource::Preview) => before.preview_input(),
                Some(OutputSource::Output) => before.program_input(),
                _ => return Err(format!("{at}: output 2 became {row:?}").into()),
            }
        };
        assert_eq!(before.input(input.clone()), selected, "{at}: {input:?}");
    }
    assert_eq!(
        requests.len(),
        INPUT_REQUESTS,
        "the captured requests changed; update INPUT_REQUESTS"
    );
    Ok(())
}
