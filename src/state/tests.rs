use std::time::Duration;

use super::*;
use crate::StructureError;
use crate::function::AudioBus;

const SAMPLE: &str = r#"<vmix><version>29.0.0.47</version><edition>Max</edition><preset>fixtures\shows\show.vmix</preset><inputs><input key="k1" number="1" type="NDI" title="Cam 1" shortTitle="Cam 1" state="Running" position="0" duration="0" loop="False" muted="False" volume="6.25" balance="0" solo="False" soloPFL="False" audiobusses="MA" meterF1="0.5" meterF2="0.25" gainDb="3" selectedIndex="0">Cam 1</input><input key="k2" number="2" type="Colour" title="Black" shortTitle="Black" state="Paused" position="1500" duration="60000" loop="True">Black</input><input key="k3" number="3" type="GT" title="Lower third" shortTitle="Lower third" state="Running" position="0" duration="0" loop="False">lower.gtzip<text index="0" name="Headline.Text">Hello</text><color index="0" name="Backdrop.Fill.Color">#173E5A</color><text index="1" name="Sub.Text">World</text></input></inputs><outputs><output type="fullscreen" number="1" source="Output" /><output type="output" number="1" source="Output" ndi="True" /></outputs><overlays><overlay number="1" /><overlay number="2">3</overlay></overlays><preview>2</preview><active>1</active><fadeToBlack>False</fadeToBlack><transitions><transition number="1" effect="Fade" duration="500" /><transition number="2" effect="CubeZoom" duration="1000" /></transitions><recording>True</recording><external>False</external><streaming>False</streaming><playList>False</playList><multiCorder>False</multiCorder><fullscreen>False</fullscreen><audio><master volume="31.64063" muted="True" meterF1="0.1" meterF2="0.2" headphonesVolume="100" /></audio><dynamic><input1>k1</input1><input2></input2><input3></input3><input4></input4><value1>x</value1><value2></value2><value3></value3><value4></value4></dynamic></vmix>"#;

#[test]
fn parses_the_top_level_document() {
    let state = State::parse(SAMPLE).unwrap();
    assert_eq!(state.version, "29.0.0.47");
    assert_eq!(state.edition, "Max");
    assert_eq!(state.preset.as_deref(), Some(r"fixtures\shows\show.vmix"));
    assert_eq!(state.program, Some(1));
    assert_eq!(state.preview, Some(2));
    assert_eq!(state.recording, Some(true));
    assert_eq!(
        (state.streaming, state.fade_to_black, state.multi_corder),
        (Some(false), Some(false), Some(false))
    );
    assert_eq!(
        state.program_input().map(|input| input.title.as_str()),
        Some("Cam 1")
    );
    assert_eq!(state.preview_input().map(|input| input.number), Some(2));
}

#[test]
fn parses_inputs_with_audio_and_playback() {
    let state = State::parse(SAMPLE).unwrap();
    let camera = &state.inputs[0];
    assert_eq!(camera.kind, Some(InputKind::Ndi));
    assert_eq!(camera.playback, Some(Playback::Running));
    assert_eq!(camera.text, "Cam 1");
    let audio = camera.audio.as_ref().unwrap();
    assert_eq!(audio.muted, Some(false));
    assert_eq!(audio.amplitude, Some(6.25));
    assert_eq!(audio.level(), Some(50.0));
    assert_eq!(audio.gain_db, Some(3.0));
    assert!(
        audio.routed_to(MixBus::Master)
            && audio.routed_to(AudioBus::A)
            && !audio.routed_to(AudioBus::B)
    );
    assert_eq!(camera.selected_index, Some(0));

    let colour = &state.inputs[1];
    assert_eq!(colour.kind, Some(InputKind::Colour));
    assert_eq!(colour.playback, Some(Playback::Paused));
    assert_eq!(colour.position, Some(Duration::from_millis(1500)));
    assert_eq!(colour.duration, Some(Duration::from_secs(60)));
    assert_eq!(colour.looping, Some(true));
    assert_eq!(colour.audio, None);
}

#[test]
fn keeps_title_fields_in_document_order_and_the_element_text() {
    let state = State::parse(SAMPLE).unwrap();
    let title = &state.inputs[2];
    assert_eq!(title.kind, Some(InputKind::Gt));
    assert_eq!(title.text, "lower.gtzip");
    let fields: Vec<_> = title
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
    assert_eq!(
        fields,
        [
            (TitleFieldKind::Text, 0, "Headline.Text", "Hello"),
            (TitleFieldKind::Color, 0, "Backdrop.Fill.Color", "#173E5A"),
            (TitleFieldKind::Text, 1, "Sub.Text", "World"),
        ]
    );
}

#[test]
fn parses_overlays_transitions_outputs_audio_and_dynamic_slots() {
    let state = State::parse(SAMPLE).unwrap();
    assert_eq!(state.overlay(1).map(|overlay| overlay.input), Some(None));
    assert_eq!(state.overlay(2).map(|overlay| overlay.input), Some(Some(3)));
    let cube = state.transition(2).unwrap();
    assert_eq!(cube.effect, Some(TransitionEffect::CubeZoom));
    assert_eq!(cube.duration, Some(Duration::from_secs(1)));
    assert_eq!(state.outputs.len(), 2);
    // vMix writes `ndi` only on outputs sent over NDI.
    assert_eq!(
        (state.outputs[0].ndi, state.outputs[1].ndi),
        (None, Some(true))
    );
    let master = state.audio.master.unwrap();
    assert_eq!(master.muted, Some(true));
    assert_eq!(master.level(), Some(75.0));
    assert_eq!(master.headphones_level(), Some(100.0));
    assert_eq!(state.dynamic.inputs[0], "k1");
    assert_eq!(state.dynamic.values[0], "x");
}

#[test]
fn an_output_reads_the_input_or_the_mix_it_shows() {
    let source = |row: &str| {
        let state = State::parse(&format!("<vmix><outputs>{row}</outputs></vmix>")).unwrap();
        state.outputs[0].source.clone()
    };
    let row = |attributes: &str| {
        source(&format!(
            r#"<output type="output" number="2" {attributes} />"#
        ))
    };
    let mix = |number: u32| Some(OutputSource::Mix(MixNumber::try_from(number).unwrap()));
    let input = |number: u32| Some(OutputSource::Input(InputRef::from(number)));
    // The rows `output-sources-20261207` shows after `SetOutput2` with
    // `Value=Input&Input=1`, `Value=Mix&Mix=1` and `Value=Preview`. The
    // `mix` attribute counts from 0, as the `Mix` parameter does.
    assert_eq!(row(r#"source="Input" inputNumber="1""#), input(1));
    assert_eq!(row(r#"source="Mix" mix="1""#), mix(2));
    assert_eq!(row(r#"source="Preview""#), Some(OutputSource::Preview));
    // Mix 0 is the main mix, the one `Mix=0` sent. Input 0 is no input, as
    // on a bus or an overlay channel; no capture writes it.
    assert_eq!(
        row(r#"source="Mix" mix="0""#),
        Some(OutputSource::Mix(MixNumber::MAIN))
    );
    assert_eq!(
        row(r#"source="Mix" mix="59""#),
        Some(OutputSource::Mix(MixNumber::MAX))
    );
    assert_eq!(
        row(r#"source="Mix" mix="60""#),
        Some(OutputSource::from("Mix"))
    );
    assert_eq!(
        row(r#"source="Input" inputNumber="0""#),
        Some(OutputSource::from("Input"))
    );
    // The rows `output-parameters-20261208` shows after `SetOutput2` with
    // `Value=Mix&Mix=-1` and `Value=Mix&Mix=1000`
    // (`output2-mix-negative-sweep`, `output2-mix-sweep`): a source that is
    // a number, kept as written, and an input the document of 22 inputs
    // does not list.
    let numbered = row(r#"source="39""#);
    assert!(
        matches!(&numbered, Some(OutputSource::Other(text)) if text.as_str() == "39"),
        "{numbered:?}"
    );
    assert_eq!(row(r#"source="Input" inputNumber="941""#), input(941));

    // Names compare ignoring ASCII case; other text is kept as written.
    assert_eq!(row(r#"source="multiview""#), Some(OutputSource::MultiView));
    assert_eq!(row(r#"source="INPUT" inputNumber="2""#), input(2));
    assert_eq!(row(r#"source="mix" mix="3""#), mix(4));
    let odd = row(r#"source=" Program Feed ""#);
    assert!(
        matches!(&odd, Some(OutputSource::Other(text)) if text.as_str() == "Program Feed"),
        "{odd:?}"
    );
    // No source, or a blank one, is no source.
    assert_eq!(row(r#"inputNumber="1""#), None);
    assert_eq!(row(r#"source=" " mix="1""#), None);

    // Each number is read through surrounding whitespace, and a source whose
    // number does not read is kept as written.
    assert_eq!(row(r#"source="Input" inputNumber=" 3 ""#), input(3));
    assert_eq!(row(r#"source="Mix" mix=" 2 ""#), mix(3));
    for value in ["", " ", "one", "-1", "1.5", "4294967296"] {
        assert_eq!(
            row(&format!(r#"source="Input" inputNumber="{value}""#)),
            Some(OutputSource::from("Input")),
            "{value:?}"
        );
        assert_eq!(
            row(&format!(r#"source="Mix" mix="{value}""#)),
            Some(OutputSource::from("Mix")),
            "{value:?}"
        );
    }
    // The last `mix` a u32 holds names no mix a MixNumber can hold.
    assert_eq!(
        row(r#"source="Mix" mix="4294967295""#),
        Some(OutputSource::from("Mix"))
    );
    // The other attributes do not depend on the source.
    let state = State::parse(
        r#"<vmix><outputs><output type="Output" number="2" source="Input" inputNumber="x" /></outputs></vmix>"#,
    )
    .unwrap();
    let output = &state.outputs[0];
    assert_eq!(
        (&output.kind, output.number),
        (&Some(OutputKind::Output), 2)
    );
}

#[test]
fn an_unreadable_value_never_fails_the_document() {
    let odd = SAMPLE
        .replace(
            r#"muted="False" volume="6.25""#,
            r#"muted="maybe" volume="loud""#,
        )
        .replace("<active>1</active>", "<active>one</active>")
        .replace(
            r#"number="1" effect="Fade" duration="500""#,
            r#"number="1" effect="Fade" duration="-5""#,
        );
    let state = State::parse(&odd).unwrap();
    assert_eq!(state.program, None);
    let audio = state.inputs[0].audio.as_ref().unwrap();
    assert_eq!(
        (audio.muted, audio.amplitude, audio.level()),
        (None, None, None)
    );
    // The input's other values still read.
    assert_eq!(audio.balance, Some(0.0));
    assert_eq!(audio.gain_db, Some(3.0));
    assert_eq!(state.transition(1).unwrap().duration, None);
    assert_eq!(
        state.transition(2).unwrap().duration,
        Some(Duration::from_secs(1))
    );
}

#[test]
fn missing_elements_read_as_absent_or_default() {
    let state = State::parse("<vmix><version>29</version><inputs/></vmix>").unwrap();
    assert_eq!(state.preset, None);
    assert_eq!(state.program, None);
    assert_eq!(state.preview, None);
    assert!(state.inputs.is_empty() && state.transitions.is_empty());
    assert_eq!(state.audio.master, None);
    assert!(state.audio.buses.is_empty() && state.mixes.is_empty());
    assert!(state.tally().is_empty());
    assert_eq!(
        [
            state.fade_to_black,
            state.recording,
            state.streaming,
            state.external,
            state.playlist,
            state.multi_corder,
            state.fullscreen,
        ],
        [None; 7]
    );
}

#[test]
fn zero_bus_numbers_mean_no_input() {
    let state = State::parse("<vmix><active>0</active><preview>0</preview></vmix>").unwrap();
    assert_eq!((state.program, state.preview), (None, None));
}

#[test]
fn unknown_elements_and_attributes_are_skipped() {
    let state = State::parse(
        r#"<vmix><future a="b"><nested/></future><inputs><input key="k" number="1" type="Video" title="T" novel="x"><position x="1"/>T</input></inputs><audio><busH volume="1"/><bus volume="1"/><future/></audio></vmix>"#,
    )
    .unwrap();
    assert!(
        matches!(&state.inputs[0].kind, Some(InputKind::Other(text)) if text.as_str() == "Video"),
        "{:?}",
        state.inputs[0].kind
    );
    assert_eq!(state.inputs[0].text, "T");
    assert!(state.inputs[0].fields.is_empty());
    assert!(state.audio.buses.is_empty() && state.audio.master.is_none());
}

#[test]
fn malformed_xml_fails() {
    assert!(State::parse("not xml at all <").is_err());
    assert!(State::parse("<vmix><inputs></vmix>").is_err());
    let error = State::parse("").unwrap_err();
    assert_eq!(error.to_string(), "no root element");
}

#[test]
fn a_root_other_than_vmix_fails() {
    for document in [
        "<XML><Version>9</Version></XML>",
        "<state><active>1</active></state>",
        "<VMIX/>",
    ] {
        let error = State::parse(document).unwrap_err();
        assert!(error.to_string().contains("not <vmix>"), "{error}");
    }
    assert!(State::parse("<?xml version=\"1.0\"?>\r\n<vmix/>").is_ok());
}

#[test]
fn parses_through_from_str() {
    let state: State = SAMPLE.parse().unwrap();
    assert_eq!(state, State::parse(SAMPLE).unwrap());
    assert_eq!(
        "<XML/>".parse::<State>().unwrap_err(),
        State::parse("<XML/>").unwrap_err()
    );
}

/// The number of the input [`State::input`] selects for `input`.
fn selected(state: &State, input: impl Into<InputRef>) -> Option<u32> {
    state.input(input).map(|input| input.number)
}

/// The number of the input [`State::input`] selects for `token`, which is the
/// same whichever variant renders the token.
fn named(state: &State, token: &str) -> Option<u32> {
    let as_title = selected(state, InputRef::Title(token.to_owned()));
    let as_key = selected(state, InputRef::Key(token.to_owned()));
    assert_eq!(as_key, as_title, "{token:?}");
    as_title
}

/// One input of a [`listing`]: its number, key, title and short title.
type Listed<'a> = (u32, &'a str, &'a str, &'a str);

/// Inputs 1 to 3 of the capture fixture, which are NDI cameras, and input 6,
/// the first of its virtual inputs, which shows camera 1.
const FIXTURE: [Listed<'static>; 4] = [
    (
        1,
        "4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
        "NDI Camera1 (Chan 1)",
        "NDI Camera1 (Chan 1)",
    ),
    (
        2,
        "7c40a4d9-d8c2-4bdc-b349-b62c8b4edce3",
        "NDI Camera2 (Chan 1)",
        "NDI Camera2 (Chan 1)",
    ),
    (
        3,
        "83d95c97-c3d4-483b-8faa-994ab520024e",
        "NDI Camera3 (Chan 1)",
        "NDI Camera3 (Chan 1)",
    ),
    (
        6,
        "226608ac-4e0b-4b18-8b1c-4a91e8004104",
        "PTZ - NDI Camera1 (Chan 1)",
        "NDI Camera1 (Chan 1)",
    ),
];

/// The keys of the inputs `added-inputs-20261208` created: the Colour inputs
/// 23 and 24, the virtual input 25 and the Colour input 26.
const ADDED: [&str; 4] = [
    "1a58b4f4-b0c0-4818-ac1c-b358679833bb",
    "085f3d16-4df1-4e31-bed5-34c05dceedda",
    "40ebc813-17b2-4bde-971e-95b38b4172bd",
    "9df4cc9e-ac63-42e5-8fdb-4af370b9704b",
];

/// A state of [`FIXTURE`] and then `added`, with input 3 on Program and
/// input 2 on Preview as in the captures.
fn listing(added: &[Listed<'_>]) -> State {
    State {
        program: Some(3),
        preview: Some(2),
        inputs: FIXTURE
            .iter()
            .chain(added)
            .map(|&(number, key, title, short_title)| Input {
                number,
                key: key.to_owned(),
                title: title.to_owned(),
                short_title: short_title.to_owned(),
                ..Input::default()
            })
            .collect(),
        ..State::default()
    }
}

/// A [`listing`] with the two Colour inputs `added-inputs-20261208` started
/// from: input 23 titled `title`, and input 24 titled `Colour` as vMix
/// titled it.
fn titled(title: &str) -> State {
    listing(&[
        (23, ADDED[0], title, title),
        (24, ADDED[1], "Colour", "Colour"),
    ])
}

#[test]
fn lookups_take_the_selectors_functions_take() {
    use crate::function::{OverlayChannel, TransitionButton};

    let state = State::parse(&SAMPLE.replace(
        "</vmix>",
        r#"<mix number="2"><preview>3</preview><active>2</active></mix></vmix>"#,
    ))
    .unwrap();
    assert_eq!(state.input(1).map(|input| input.key.as_str()), Some("k1"));
    assert_eq!(
        state.input(&state.inputs[2]).map(|input| input.number),
        Some(3)
    );
    assert_eq!(
        state
            .overlay(OverlayChannel::Two)
            .and_then(|overlay| overlay.input),
        Some(3)
    );
    assert_eq!(
        state
            .transition(TransitionButton::Two)
            .and_then(|button| button.effect.clone()),
        Some(TransitionEffect::CubeZoom)
    );
    let second = MixNumber::try_from(2).unwrap();
    assert_eq!(state.mix(second).and_then(|mix| mix.preview), Some(3));
    assert_eq!(state.mix(MixNumber::MAIN), None);
    // A bare number literal selects the same row as the typed number.
    assert_eq!(state.overlay(2), state.overlay(OverlayChannel::Two));
    assert_eq!(state.transition(2), state.transition(TransitionButton::Two));
    assert_eq!(state.mix(2), state.mix(second));
    // Output 1 has no slot, and its id finds it.
    let output1 = OutputId {
        kind: OutputKind::Output,
        number: 1,
    };
    assert_eq!(state.output(output1), Some(&state.outputs[1]));
    assert_eq!(
        state.output(OutputSlot::Fullscreen),
        Some(&state.outputs[0])
    );
    assert_eq!(state.output(OutputSlot::Output2), None);
}

#[test]
fn finds_inputs_the_way_an_input_parameter_selects_them() {
    let state = State::parse(SAMPLE).unwrap();
    assert_eq!(
        state
            .input(InputRef::from(2))
            .map(|input| input.key.as_str()),
        Some("k2")
    );
    assert_eq!(selected(&state, InputRef::Key("k3".into())), Some(3));
    assert_eq!(selected(&state, InputRef::Title("Black".into())), Some(2));
    assert_eq!(selected(&state, 9), None);
    // A key matches in either case, a title only as written.
    assert_eq!(selected(&state, InputRef::Key("K3".into())), Some(3));
    assert_eq!(selected(&state, InputRef::Title("black".into())), None);
    assert_eq!(selected(&state, InputRef::Title(String::new())), None);
}

#[test]
fn input_lookup_selects_none_for_an_empty_token() {
    // `output2-input-empty` in `output-parameters-20261208`, and in
    // `bus-inputs-20261208` `volume-input-empty`, `preview-input-empty`,
    // `cut-direct-input-empty`, `active-input-empty`, `audio-input-empty`
    // and `overlay-input-empty`.
    assert_eq!(named(&listing(&[]), ""), None);
    // Not even an input that has no key, title or short title.
    assert_eq!(named(&listing(&[(23, "", "", "")]), ""), None);
}

#[test]
fn input_lookup_reads_a_number_as_vmix_reads_one() {
    let state = listing(&[]);
    // In `output-parameters-20261208`: `output2-input`, `output2-input-plus`
    // and `output2-input-leading-zero`; `1` behind a space, a tab, a line
    // feed, a vertical tab, a form feed and a carriage return
    // (`output2-input-leading-space`, `output2-input-leading-tab`,
    // `output2-input-leading-line-feed`,
    // `output2-input-leading-vertical-tab`,
    // `output2-input-leading-form-feed`,
    // `output2-input-leading-carriage-return`); and `1` before a space and
    // a tab (`output2-input-trailing-space`, `output2-input-trailing-tab`).
    for token in [
        "1", "+1", "01", " 1", "\t1", "\n1", "\u{b}1", "\u{c}1", "\r1", "1 ", "1\t",
    ] {
        assert_eq!(named(&state, token), Some(1), "{token:?}");
    }
    // `volume-input-plus` and `preview-input-leading-zero` in
    // `bus-inputs-20261208`.
    assert_eq!(named(&state, "+2"), Some(2));
    assert_eq!(named(&state, "03"), Some(3));
    // `output2-input-unlisted` and `output2-input-negative`: a number no
    // input has.
    for token in ["23", "-3"] {
        assert_eq!(named(&state, token), None, "{token:?}");
    }
    // No capture sends these. They read by the same rule: the spellings
    // combined, and each white space character after the digits.
    for token in [
        " +01 ",
        "\r\n\t1\u{b}\u{c}",
        "1\n",
        "1\u{b}",
        "1\u{c}",
        "1\r",
    ] {
        assert_eq!(named(&state, token), Some(1), "{token:?}");
    }
}

#[test]
fn input_lookup_selects_the_buses_by_zero_and_minus_one() {
    // `volume-input-zero` and `volume-input-minus-one` in
    // `bus-inputs-20261208`, with input 3 on Program and input 2 on Preview:
    // 0 is the input on Preview and -1 the input on Program.
    let state = listing(&[]);
    assert_eq!(selected(&state, 0), Some(2));
    assert_eq!(named(&state, "-1"), Some(3));
    // `preview-input-zero-mix` and `preview-input-minus-one-mix`: they are
    // the buses of the main mix whichever mix a function addresses. With
    // input 1 on the Preview of `<mix number="2">` and input 2 on its
    // Program, `PreviewInput` with `Mix=1` took inputs 2 and 3.
    let mixed = State {
        mixes: vec![Mix {
            number: 2,
            program: Some(2),
            preview: Some(1),
        }],
        ..listing(&[])
    };
    assert_eq!(selected(&mixed, 0), Some(2));
    assert_eq!(named(&mixed, "-1"), Some(3));
    // The spellings `output-parameters-20261208` shows to be 0
    // (`output2-input-minus-zero`, `output2-input-plus-zero`,
    // `output2-input-double-zero`) and -1 (`output2-input-minus-zero-one`,
    // `output2-input-minus-one-in-spaces`).
    for token in ["-0", "+0", "00"] {
        assert_eq!(named(&state, token), Some(2), "{token:?}");
    }
    for token in ["-01", " -1 "] {
        assert_eq!(named(&state, token), Some(3), "{token:?}");
    }
    // No capture reads either while its bus holds no input, or holds one the
    // document does not list. Each then selects none.
    for (program, preview) in [(None, None), (Some(9), Some(9))] {
        let state = State {
            program,
            preview,
            ..listing(&[])
        };
        assert_eq!(selected(&state, 0), None);
        assert_eq!(named(&state, "-1"), None);
    }
}

#[test]
fn input_lookup_never_reads_a_number_as_a_title() {
    // In `added-inputs-20261208`, with input 23 titled as the token:
    // `title-later-number` and `title-later-number-behind-zero` showed input
    // 24, and `title-unlisted-number`, where no input is numbered 25, none.
    assert_eq!(named(&titled("24"), "24"), Some(24));
    assert_eq!(named(&titled("024"), "024"), Some(24));
    assert_eq!(named(&titled("25"), "25"), None);
    // `title-zero` and `title-minus-one` showed the buses.
    assert_eq!(named(&titled("0"), "0"), Some(2));
    assert_eq!(named(&titled("-1"), "-1"), Some(3));
    // `title-earlier-number`: input 24 titled `23`.
    let state = listing(&[
        (23, ADDED[0], "Colour", "Colour"),
        (24, ADDED[1], "23", "23"),
    ]);
    assert_eq!(named(&state, "23"), Some(23));
    // No capture titles an input with another spelling. By the same rule
    // each is a number, and none selects the input titled with it: here no
    // input has the number, and neither bus holds input 23.
    for token in [
        "+25",
        "025",
        " 25",
        "\t25",
        "\n25",
        "\u{b}25",
        "\u{c}25",
        "\r25",
        "25 ",
        "25\t",
        "-3",
        "-0",
        "+0",
        "00",
        "-01",
        " -1 ",
        "2147483647",
        "-2147483648",
    ] {
        assert_ne!(named(&titled(token), token), Some(23), "{token:?}");
    }
}

#[test]
fn input_lookup_reads_what_is_no_number_as_a_title() {
    // `title-past-largest-number` in `added-inputs-20261208`: one past the
    // largest 32-bit integer is no number, and showed the input titled so.
    assert_eq!(named(&titled("2147483648"), "2147483648"), Some(23));
    // `InputRef::Number` holds any `u32` and renders that token too, which
    // then selects by title and not the input a document gives that number.
    let mut state = titled("2147483648");
    state.inputs.push(Input {
        number: 2_147_483_648,
        ..Input::default()
    });
    assert_eq!(selected(&state, 2_147_483_648), Some(23));
    // What `output-parameters-20261208` shows to be no number, where it
    // selected nothing: `1` behind a no-break space, `1.0`, `1.5`, `2.5`,
    // `1e0`, `0x1`, `&H1`, `(1)`, a full-width digit and `1x`
    // (`output2-input-leading-no-break-space`, `output2-input-fraction`,
    // `output2-input-half`, `output2-input-next-half`,
    // `output2-input-exponent`, `output2-input-hexadecimal`,
    // `output2-input-basic-hexadecimal`, `output2-input-parenthesised`,
    // `output2-input-full-width`, `output2-input-trailing-letter`). No
    // capture titles an input with one: by the rule it selects that input.
    for token in [
        "\u{a0}1", "1.0", "1.5", "2.5", "1e0", "0x1", "&H1", "(1)", "\u{ff11}", "1x",
    ] {
        assert_eq!(named(&listing(&[]), token), None, "{token:?}");
        assert_eq!(named(&titled(token), token), Some(23), "{token:?}");
    }
    // No capture sends these either. By the same rule none is a number: a
    // sign apart from its digits, two signs, a sign alone, digits apart,
    // white space that is not one of the six characters, and a number past
    // 32 bits.
    for token in [
        "+ 1",
        "- 1",
        "+-1",
        "--1",
        "+",
        "-",
        "1 1",
        "\u{2003}1",
        "1\u{85}",
        "-2147483649",
        "99999999999999999999",
    ] {
        assert_eq!(named(&titled(token), token), Some(23), "{token:?}");
    }
}

#[test]
fn input_lookup_reads_a_guid_in_each_of_five_forms_as_a_key() {
    let state = listing(&[]);
    // The key of input 1 as `output-parameters-20261208` sent it:
    // `output2-input-key-without-hyphens`, `output2-input-key`,
    // `output2-input-key-in-braces`, `output2-input-key-in-parentheses` and
    // `output2-input-key-hexadecimal-fields`.
    for token in [
        "4d08c3c4dfd449db9cf06712760c87f8",
        "4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
        "{4d08c3c4-dfd4-49db-9cf0-6712760c87f8}",
        "(4d08c3c4-dfd4-49db-9cf0-6712760c87f8)",
        "{0x4d08c3c4,0xdfd4,0x49db,{0x9c,0xf0,0x67,0x12,0x76,0x0c,0x87,0xf8}}",
    ] {
        assert_eq!(named(&state, token), Some(1), "{token:?}");
    }
    // `output2-input-key-other-case`, `output2-input-key-leading-space`,
    // `output2-input-key-leading-tab`,
    // `output2-input-key-leading-no-break-space` and
    // `output2-input-key-trailing-space`.
    for token in [
        "4D08C3C4-DFD4-49DB-9CF0-6712760C87F8",
        " 4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
        "\t4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
        "\u{a0}4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
        "4d08c3c4-dfd4-49db-9cf0-6712760c87f8 ",
    ] {
        assert_eq!(named(&state, token), Some(1), "{token:?}");
    }
    // No capture combines them. By the same rule each form reads in either
    // case and through any Unicode white space around it.
    for token in [
        "\u{3000}4D08C3C4DFD449DB9CF06712760C87F8\u{a0}",
        "\r\n{4D08c3c4-DFD4-49db-9CF0-6712760C87F8}\t ",
        " (4D08C3C4-dfd4-49DB-9cf0-6712760c87f8) ",
        "\u{2003}{0x4D08C3C4,0xDFD4,0x49DB,{0x9C,0xF0,0x67,0x12,0x76,0x0C,0x87,0xF8}}\u{85}",
    ] {
        assert_eq!(named(&state, token), Some(1), "{token:?}");
    }
    assert_eq!(
        named(&state, "{7C40A4D9-D8C2-4BDC-B349-B62C8B4EDCE3}"),
        Some(2)
    );
    // vMix writes a key in lower case with hyphens. A document that spells
    // one another way still holds that key.
    let state = listing(&[(23, "{1A58B4F4-B0C0-4818-AC1C-B358679833BB}", "", "")]);
    assert_eq!(named(&state, ADDED[0]), Some(23));
}

#[test]
fn input_lookup_never_reads_a_guid_as_a_title() {
    // In `added-inputs-20261208`: `title-later-key`, with input 23 titled
    // with the key of input 24, and `title-earlier-key`, with input 24
    // titled with the key of input 23.
    assert_eq!(named(&titled(ADDED[1]), ADDED[1]), Some(24));
    let state = listing(&[
        (23, ADDED[0], "Colour", "Colour"),
        (24, ADDED[1], ADDED[0], ADDED[0]),
    ]);
    assert_eq!(named(&state, ADDED[0]), Some(23));
    // `title-unlisted-key`: input 23 titled with a GUID that is no input's
    // key.
    let unlisted = "0a1b2c3d-0000-4000-8000-00000000cafe";
    assert_eq!(named(&titled(unlisted), unlisted), None);
    // No capture titles an input with another spelling of a GUID. By the
    // same rule each is a key no input has, and none selects the input
    // titled with it.
    for token in [
        "0a1b2c3d00004000800000000000cafe",
        "{0a1b2c3d-0000-4000-8000-00000000cafe}",
        "(0a1b2c3d-0000-4000-8000-00000000cafe)",
        "{0x0a1b2c3d,0x0000,0x4000,{0x80,0x00,0x00,0x00,0x00,0x00,0xca,0xfe}}",
        "0A1B2C3D-0000-4000-8000-00000000CAFE",
        " 0a1b2c3d-0000-4000-8000-00000000cafe",
        "0a1b2c3d-0000-4000-8000-00000000cafe\u{a0}",
    ] {
        assert_eq!(named(&titled(token), token), None, "{token:?}");
    }
    // What is none of the five forms is no GUID, and selects the input
    // titled with it: a digit short or over, a letter past `f`, a hyphen out
    // of place, brackets that do not match or do not close, braces without
    // hyphens, and white space inside.
    for token in [
        "0a1b2c3d00004000800000000000caf",
        "0a1b2c3d00004000800000000000cafe0",
        "0a1b2c3d-0000-4000-8000-00000000cafg",
        "0a1b2c3d0-000-4000-8000-00000000cafe",
        "{0a1b2c3d-0000-4000-8000-00000000cafe)",
        "{0a1b2c3d-0000-4000-8000-00000000cafe",
        "{0a1b2c3d00004000800000000000cafe}",
        "0a1b2c3d-0000-4000-8000- 00000000cafe",
    ] {
        assert_eq!(named(&titled(token), token), Some(23), "{token:?}");
    }
}

#[test]
fn input_lookup_takes_the_first_input_with_the_title_or_the_short_title() {
    let state = listing(&[]);
    // `output2-input-title` in `output-parameters-20261208`: the title of
    // input 1, which the later virtual input 6 has for its short title.
    assert_eq!(named(&state, "NDI Camera1 (Chan 1)"), Some(1));
    assert_eq!(named(&state, "PTZ - NDI Camera1 (Chan 1)"), Some(6));
    // `output2-input-title-other-case`, `output2-input-title-leading-space`,
    // `output2-input-title-trailing-space` and `output2-input-blank`: a
    // title matches only as written.
    for token in [
        "ndi cAMERA1 (cHAN 1)",
        " NDI Camera1 (Chan 1)",
        "NDI Camera1 (Chan 1) ",
        " ",
    ] {
        assert_eq!(named(&state, token), None, "{token:?}");
    }

    // In `added-inputs-20261208`: `title-as-added` and `title-shared`, where
    // inputs 23 and 24 share a title.
    assert_eq!(named(&titled("Colour"), "Colour"), Some(23));
    let shared = (24, ADDED[1], "Capture Shared", "Capture Shared");
    let state = listing(&[(23, ADDED[0], "Capture Shared", "Capture Shared"), shared]);
    assert_eq!(named(&state, "Capture Shared"), Some(23));
    // `title-blank`: a title of a single space, as vMix wrote the input.
    let state = State::parse(
        r#"<vmix><inputs><input key="1a58b4f4-b0c0-4818-ac1c-b358679833bb" number="23" type="Colour" title=" " shortTitle=" " state="Paused" position="0" duration="0" loop="False"> </input></inputs></vmix>"#,
    )
    .unwrap();
    assert_eq!(named(&state, " "), Some(23));
    assert_eq!(named(&state, "  "), None);

    // `output2-virtual`: the virtual input 25 by its key and by its title,
    // as vMix titled it.
    let colours = [
        (23, ADDED[0], "Colour", "Colour"),
        (24, ADDED[1], "Colour", "Colour"),
    ];
    let default_virtual = (25, ADDED[2], "Virtual - Colour", "Colour");
    let state = listing(&[colours[0], colours[1], default_virtual]);
    assert_eq!(named(&state, ADDED[2]), Some(25));
    assert_eq!(named(&state, "Virtual - Colour"), Some(25));
    // `virtual-title`: by its short title, once it was named.
    let named_virtual = (25, ADDED[2], "Virtual - Capture Shared", "Capture Shared");
    let state = listing(&[colours[0], colours[1], named_virtual]);
    assert_eq!(named(&state, "Capture Shared"), Some(25));
    // `title-earlier-short-title`: the short title of input 25 is the title
    // of the later input 26.
    let later = (26, ADDED[3], "Capture Shared", "Capture Shared");
    let state = listing(&[colours[0], colours[1], named_virtual, later]);
    assert_eq!(named(&state, "Capture Shared"), Some(25));
    // `title-earlier-long-title`: the title of input 25 is the title and the
    // short title of the later input 26.
    let later = (26, ADDED[3], "Virtual - Colour", "Virtual - Colour");
    let state = listing(&[colours[0], colours[1], default_virtual, later]);
    assert_eq!(named(&state, "Virtual - Colour"), Some(25));
    // No capture sends `Colour` there. By the same rule it is input 23, by
    // its title, ahead of input 25, whose short title it is.
    assert_eq!(named(&state, "Colour"), Some(23));
}

#[test]
fn input_lookup_matches_a_key_that_is_no_guid_before_any_title() {
    // vMix writes every key as a GUID, so no capture shows such a key.
    let state = State::parse(
        r#"<vmix><inputs><input key="k1" number="1" title="Same"/><input key="Same" number="2" title="k3"/><input key="k3" number="3" title="Same"/><input key="É" number="4" title="same"/><input key="k5" number="5" title="Other"/><input key="k6" number="6" title="Other"/></inputs></vmix>"#,
    )
    .unwrap();
    // A key is matched before any title, whichever input comes first.
    assert_eq!(named(&state, "Same"), Some(2));
    assert_eq!(named(&state, "k3"), Some(3));
    // It matches in either ASCII case, where a title matches only as
    // written.
    assert_eq!(named(&state, "K1"), Some(1));
    assert_eq!(named(&state, "same"), Some(2));
    assert_eq!(named(&state, "other"), None);
    // Only ASCII letters match in either case.
    assert_eq!(named(&state, "É"), Some(4));
    assert_eq!(named(&state, "é"), None);
    // A token that is no input's key selects the first input titled so.
    assert_eq!(named(&state, "Other"), Some(5));

    // A token that is a number is never a key, as it is never a title.
    let state = State::parse(
        r#"<vmix><inputs><input key="2" number="1" title="A"/><input key="-1" number="2" title="0"/><input key="k3" number="3" title="C"/></inputs><preview>3</preview><active>1</active></vmix>"#,
    )
    .unwrap();
    assert_eq!(named(&state, "2"), Some(2));
    assert_eq!(named(&state, "0"), Some(3));
    assert_eq!(named(&state, "-1"), Some(1));

    // A key that is a GUID is matched as a GUID only. A token that spells
    // its hexadecimal fields behind `0X` is no GUID: it is not that key in
    // another case, and selects the input titled so.
    let fields = "{0x0a1b2c3d,0x0000,0x4000,{0x80,0x00,0x00,0x00,0x00,0x00,0xca,0xfe}}";
    let other_case = fields.replace("0x", "0X");
    let state = listing(&[(23, fields, "Colour", "Colour")]);
    assert_eq!(named(&state, fields), Some(23));
    assert_eq!(named(&state, &other_case), None);
    let state = listing(&[
        (23, fields, "Colour", "Colour"),
        (24, ADDED[1], &other_case, &other_case),
    ]);
    assert_eq!(named(&state, &other_case), Some(24));
}

#[test]
fn an_input_converts_to_its_key_or_else_its_number_or_else_its_title() {
    let state = State::parse(
        r#"<vmix><inputs><input key="k1" number="1" title="A"/><input number="2" title="B"/><input title="C"/><input/></inputs><preview>1</preview></vmix>"#,
    )
    .unwrap();
    assert_eq!(InputRef::from(&state.inputs[0]), InputRef::Key("k1".into()));
    assert_eq!(InputRef::from(&state.inputs[1]), InputRef::from(2));
    // Without a number an input reads as number 0, the token of Preview: it
    // is named by its title, and selects itself and not the input on Preview.
    assert_eq!(
        InputRef::from(&state.inputs[2]),
        InputRef::Title("C".into())
    );
    for input in &state.inputs[..3] {
        assert_eq!(state.input(input), Some(input));
    }
    // An input with nothing to name it converts to a token that selects none.
    assert_eq!(
        InputRef::from(&state.inputs[3]),
        InputRef::Title(String::new())
    );
    assert_eq!(state.input(&state.inputs[3]), None);
}

#[test]
fn tally_comes_from_the_same_document() {
    let state = State::parse(SAMPLE).unwrap();
    // Input 3 is on overlay channel 2, so it is on air.
    assert_eq!(state.tally().as_str(), "121");
}

#[test]
fn tally_reports_program_overlays_and_preview() {
    let tally = |active: &str, preview: &str, overlays: &str| {
        State::parse(&format!(
            r#"<vmix><inputs><input key="a" number="1"/><input key="b" number="2"/><input key="c" number="3"/></inputs><overlays>{overlays}</overlays><active>{active}</active><preview>{preview}</preview></vmix>"#
        ))
        .unwrap()
        .tally()
        .to_string()
    };
    assert_eq!(tally("1", "2", ""), "120");
    // An overlay input is Program, and Program wins over Preview.
    assert_eq!(tally("1", "2", r#"<overlay number="1">2</overlay>"#), "110");
    assert_eq!(tally("1", "2", r#"<overlay number="9">3</overlay>"#), "121");
    // The same input on both buses is Program.
    assert_eq!(tally("2", "2", ""), "010");
    assert_eq!(tally("0", "0", ""), "000");
    // Inputs a bus or an overlay names past the listed ones are not covered.
    assert_eq!(tally("1", "4", ""), "100");
    assert_eq!(tally("1", "0", r#"<overlay number="1">5</overlay>"#), "100");
}

/// The tally of `document`, which must cover `listed` inputs and not `absent`.
fn assert_tally_covers_only_listed(document: &str, listed: usize, absent: u32) {
    let tally = State::parse(document).unwrap().tally();
    assert_eq!(tally.len(), listed, "{document}");
    assert_eq!(tally.get(absent), None, "{document}");
}

#[test]
fn tally_is_not_sized_by_a_number_a_bus_or_overlay_names() {
    // Each of these once made the tally as long as its largest number.
    assert_tally_covers_only_listed(
        r#"<vmix><inputs><input key="a" number="1"/></inputs><preview>100000000</preview></vmix>"#,
        1,
        100_000_000,
    );
    assert_tally_covers_only_listed(
        r#"<vmix><inputs><input key="a" number="50000000"/></inputs></vmix>"#,
        1,
        50_000_000,
    );
    assert_tally_covers_only_listed(
        r#"<vmix><inputs><input key="a" number="1"/></inputs><overlays><overlay number="1">30000000</overlay></overlays></vmix>"#,
        1,
        30_000_000,
    );
}

#[test]
fn tally_ignores_u32_max_in_every_position() {
    let max = u32::MAX;
    let input = |number: u32| format!(r#"<inputs><input key="a" number="{number}"/></inputs>"#);
    let overlay = format!(r#"<overlays><overlay number="1">{max}</overlay></overlays>"#);
    assert_tally_covers_only_listed(&format!("<vmix>{}</vmix>", input(max)), 1, max);
    assert_tally_covers_only_listed(
        &format!("<vmix>{}<active>{max}</active></vmix>", input(1)),
        1,
        max,
    );
    assert_tally_covers_only_listed(
        &format!("<vmix>{}<preview>{max}</preview></vmix>", input(1)),
        1,
        max,
    );
    assert_tally_covers_only_listed(&format!("<vmix>{}{overlay}</vmix>", input(1)), 1, max);
}

#[test]
fn tally_of_a_built_state_covers_its_listed_inputs() {
    let mut state = State::default();
    assert!(state.tally().is_empty());
    state.program = Some(u32::MAX);
    state.preview = Some(u32::MAX);
    assert!(state.tally().is_empty());

    let template = State::parse(
        r#"<vmix><inputs><input key="a" number="1"/><input key="b" number="2"/><input key="c" number="3"/></inputs></vmix>"#,
    )
    .unwrap();
    state.inputs = template.inputs;
    state.program = Some(3);
    state.preview = None;
    assert_eq!(state.tally().as_str(), "001");
}

#[test]
fn level_conversion_matches_the_vmix_fader() {
    for (amplitude, level) in [
        (100.0, 100.0),
        (31.64063, 75.0),
        (6.25, 50.0),
        (0.390625, 25.0),
        (0.01, 10.0),
        (0.0, 0.0),
    ] {
        assert_eq!(
            amplitude_to_level(amplitude),
            level,
            "amplitude {amplitude}"
        );
    }
}

#[test]
fn level_conversion_clamps_the_amplitude() {
    for (amplitude, level) in [
        (150.0, 100.0),
        (100.01, 100.0),
        (f64::INFINITY, 100.0),
        (-5.0, 0.0),
        (f64::NEG_INFINITY, 0.0),
        (f64::NAN, 0.0),
    ] {
        assert_eq!(
            amplitude_to_level(amplitude),
            level,
            "amplitude {amplitude}"
        );
    }
}

/// A trimmed document shaped like a vMix 29.0.0.47 capture: the same element
/// order, attribute order and trailing CRLF, with generic titles and keys.
const CAPTURED_SHAPE: &str = concat!(
    r#"<vmix><version>29.0.0.47</version><edition>Max</edition><preset>fixtures\shows\show.vmix</preset><inputs>"#,
    r#"<input key="00000000-0000-4000-8000-000000000001" number="1" type="NDI" title="Camera 1" shortTitle="Camera 1" state="Running" position="0" duration="0" loop="False" muted="False" volume="100" balance="0" solo="False" soloPFL="False" audiobusses="M" meterF1="0.0001592154" meterF2="0.0001657033" gainDb="0" selectedIndex="0">Camera 1</input>"#,
    r#"<input key="00000000-0000-4000-8000-000000000002" number="2" type="NDI" title="Camera 2" shortTitle="Camera 2" state="Running" position="0" duration="0" loop="False" muted="True" volume="100" balance="0" solo="False" soloPFL="False" audiobusses="M" meterF1="0" meterF2="0" gainDb="0" selectedIndex="0">Camera 2</input>"#,
    r#"<input key="00000000-0000-4000-8000-000000000003" number="3" type="Virtual" title="PTZ - Camera 1" shortTitle="Camera 1" state="Paused" position="0" duration="0" loop="False">PTZ - Camera 1</input>"#,
    r#"<input key="00000000-0000-4000-8000-000000000004" number="4" type="Colour" title="Colour" shortTitle="Colour" state="Paused" position="0" duration="0" loop="False">Colour</input>"#,
    r#"<input key="00000000-0000-4000-8000-000000000005" number="5" type="GT" title="title.gtzip" shortTitle="title.gtzip" state="Running" position="0" duration="0" loop="False" selectedIndex="0">title.gtzip<text index="0" name="Headline.Text">Headline</text><color index="0" name="Backdrop.Fill.Color">#173E5A</color></input>"#,
    r#"</inputs><outputs><output type="fullscreen" number="1" source="Output" /><output type="fullscreen" number="2" source="Output" /><output type="output" number="1" source="Output" ndi="True" /><output type="output" number="2" source="Output" /></outputs>"#,
    r#"<overlays><overlay number="1" /><overlay number="2">5</overlay><overlay number="3" /><overlay number="4" /></overlays>"#,
    r#"<preview>2</preview><active>1</active><fadeToBlack>False</fadeToBlack>"#,
    r#"<transitions><transition number="1" effect="Fade" duration="500" /><transition number="2" effect="Merge" duration="1000" /><transition number="3" effect="Wipe" duration="1000" /><transition number="4" effect="CubeZoom" duration="1000" /></transitions>"#,
    r#"<recording>False</recording><external>False</external><streaming>False</streaming><playList>False</playList><multiCorder>False</multiCorder><fullscreen>False</fullscreen>"#,
    r#"<audio><master volume="100" muted="False" meterF1="0.0002262056" meterF2="0.0002545964" headphonesVolume="100" /></audio>"#,
    r#"<dynamic><input1></input1><input2></input2><input3></input3><input4></input4><value1></value1><value2></value2><value3></value3><value4></value4></dynamic></vmix>"#,
    "\r\n",
);

#[test]
fn the_captured_shape_parses_in_full() {
    let state = State::parse(CAPTURED_SHAPE).unwrap();
    assert_eq!(state.inputs.len(), 5);
    assert_eq!((state.program, state.preview), (Some(1), Some(2)));
    assert_eq!(state.tally().as_str(), "12001");
    assert_eq!(state.overlay(2).and_then(|overlay| overlay.input), Some(5));
    assert_eq!(state.inputs[4].fields.len(), 2);
    assert_eq!(state.dynamic, Dynamic::default());
}

#[test]
fn every_prefix_returns_without_panicking() {
    const STEPS: usize = 64;
    let mut errors = 0;
    for step in 0..=STEPS {
        let mut end = CAPTURED_SHAPE.len() * step / STEPS;
        while !CAPTURED_SHAPE.is_char_boundary(end) {
            end -= 1;
        }
        if State::parse(&CAPTURED_SHAPE[..end]).is_err() {
            errors += 1;
        }
    }
    // Only the whole document closes `<vmix>`; a prefix that stops inside
    // the trailing CRLF would parse too, but no step lands there.
    assert_eq!(errors, STEPS, "{errors} of {STEPS} prefixes failed");
    assert!(State::parse(&CAPTURED_SHAPE[..0]).is_err());
}

#[test]
fn entities_decode_in_titles_and_text() {
    let state = State::parse(
        r#"<vmix><inputs><input key="k" number="1" type="GT" title="Camera &amp; &quot;1&quot; &#x2713;" shortTitle="A&amp;B">t &amp; u<text index="0" name="Name&#46;Text">Caf&#xE9; &#x2713; &amp; &quot;q&quot;</text></input></inputs></vmix>"#,
    )
    .unwrap();
    let input = &state.inputs[0];
    assert_eq!(input.title, "Camera & \"1\" \u{2713}");
    assert_eq!(input.short_title, "A&B");
    assert_eq!(input.text, "t & u");
    assert_eq!(input.fields[0].name, "Name.Text");
    assert_eq!(input.fields[0].value, "Caf\u{e9} \u{2713} & \"q\"");
}

#[test]
fn out_of_range_and_non_finite_numbers_read_as_absent_or_default() {
    let state = State::parse(
        r#"<vmix><active>4294967296</active><preview>-1</preview><inputs><input key="k" number="-3" type="NDI" position="-1" duration="18446744073709551616" selectedIndex="99999999999" muted="False" volume="NaN" balance="inf" meterF1="-inf" meterF2="1e999" gainDb="nan"><text index="-1" name="a">b</text></input></inputs><overlays><overlay number="1">4294967296</overlay></overlays><transitions><transition number="1" effect="Fade" duration="-500"/></transitions><audio><master volume="NaN" headphonesVolume="inf" meterF1="-1e999"/></audio></vmix>"#,
    )
    .unwrap();
    assert_eq!((state.program, state.preview), (None, None));
    let input = &state.inputs[0];
    assert_eq!(input.number, 0);
    assert_eq!((input.position, input.duration), (None, None));
    assert_eq!(input.selected_index, None);
    assert_eq!(input.fields[0].index, 0);
    let audio = input.audio.as_ref().unwrap();
    assert_eq!(
        [
            audio.amplitude,
            audio.balance,
            audio.meter_left,
            audio.meter_right,
            audio.gain_db
        ],
        [None; 5]
    );
    assert_eq!(audio.muted, Some(false));
    assert_eq!(state.overlay(1).unwrap().input, None);
    assert_eq!(state.transition(1).unwrap().duration, None);
    let master = state.audio.master.unwrap();
    assert_eq!(
        [
            master.amplitude,
            master.headphones_amplitude,
            master.meter_left,
            master.meter_right
        ],
        [None; 4]
    );
    assert_eq!((master.level(), master.headphones_level()), (None, None));
    // One listed input, numbered 0 here, gives one digit, and no bus is on it.
    assert_eq!(state.tally().as_str(), "0");
}

#[test]
fn values_are_read_through_surrounding_whitespace() {
    let state = State::parse(
        "<vmix><version>\t29.0.0.47 \r\n</version><active> \t3\r\n</active><preview>\n2 </preview><fadeToBlack>\n true \n</fadeToBlack><recording> FALSE</recording><inputs><input key=\"k\" number=\" 3 \" type=\"NDI\" title=\" Camera 1 \" position=\" 1500\" loop=\"\ttrue\" muted=\" True \" volume=\" 6.25 \" audiobusses=\" MA \"> Camera 1 </input></inputs><overlays><overlay number=\"1\"> 3 </overlay></overlays></vmix>",
    )
    .unwrap();
    assert_eq!(state.version, "29.0.0.47");
    assert_eq!((state.program, state.preview), (Some(3), Some(2)));
    assert_eq!(
        (state.fade_to_black, state.recording),
        (Some(true), Some(false))
    );
    let input = &state.inputs[0];
    assert_eq!(input.number, 3);
    assert_eq!(input.position, Some(Duration::from_millis(1500)));
    assert_eq!(input.looping, Some(true));
    // Strings are kept as written.
    assert_eq!(input.title, " Camera 1 ");
    assert_eq!(input.text, " Camera 1 ");
    let audio = input.audio.as_ref().unwrap();
    assert_eq!(audio.muted, Some(true));
    assert_eq!(audio.amplitude, Some(6.25));
    assert_eq!(audio.buses, [MixBus::Master, MixBus::Aux(AudioBus::A)]);
    assert_eq!(state.overlay(1).unwrap().input, Some(3));
}

#[test]
fn the_first_of_repeated_elements_wins() {
    let state = State::parse(
        r#"<vmix><active>1</active><preview>3</preview><active>2</active><version>29</version><version>30</version><inputs><input key="a" number="1"/></inputs><inputs><input key="b" number="2"/></inputs><audio><master volume="100"/></audio><audio><master volume="0"/></audio><dynamic><input1>first</input1><input1>second</input1></dynamic><dynamic><value1>later</value1></dynamic><fadeToBlack>True</fadeToBlack><fadeToBlack>False</fadeToBlack></vmix>"#,
    )
    .unwrap();
    assert_eq!((state.program, state.preview), (Some(1), Some(3)));
    assert_eq!(state.version, "29");
    assert_eq!(state.inputs.len(), 1);
    assert_eq!(state.inputs[0].key, "a");
    assert_eq!(state.audio.master.unwrap().amplitude, Some(100.0));
    assert_eq!(state.dynamic.inputs[0], "first");
    assert_eq!(state.dynamic.values[0], "");
    assert_eq!(state.fade_to_black, Some(true));
}

#[test]
fn strict_state_rejects_nonadjacent_single_value_elements() {
    for element in [
        "version",
        "edition",
        "preset",
        "active",
        "preview",
        "fadeToBlack",
        "recording",
        "streaming",
        "external",
        "playList",
        "multiCorder",
        "fullscreen",
        "inputs",
        "overlays",
        "transitions",
        "outputs",
        "audio",
        "dynamic",
    ] {
        let xml = format!("<vmix><{element}/><ignored/><{element}/></vmix>");
        assert!(State::parse(&xml).is_ok(), "{element}");
        let error = State::parse_strict(&xml).unwrap_err();
        assert_eq!(error.to_string(), format!("duplicate element {element}"));
    }
}

#[test]
fn strict_state_counts_both_playlist_spellings_as_one_field() {
    let canonical = "<vmix><playList>True</playList></vmix>";
    let alternate = "<vmix><playlist>True</playlist></vmix>";
    assert_eq!(State::parse_strict(canonical).unwrap().playlist, Some(true));
    assert_eq!(State::parse_strict(alternate).unwrap().playlist, Some(true));

    for repeated in [
        "<playlist>False</playlist><ignored/><playList>True</playList>",
        "<playlist>False</playlist><ignored/><playlist>True</playlist>",
    ] {
        let xml = format!("<vmix>{repeated}</vmix>");
        assert!(State::parse(&xml).is_ok());
        assert_eq!(
            State::parse_strict(&xml).unwrap_err().to_string(),
            "duplicate element playList"
        );
    }
}

#[test]
fn strict_state_rejects_repeated_nested_single_value_elements() {
    for (xml, path) in [
        (
            "<audio><master/><ignored/><master/></audio>",
            "audio/master",
        ),
        ("<audio><busA/><busB/><busA/></audio>", "audio/busA"),
        (
            "<dynamic><input1/><value1/><input1/></dynamic>",
            "dynamic/input1",
        ),
        (
            "<dynamic><value4/><input4/><value4/></dynamic>",
            "dynamic/value4",
        ),
        (
            "<mix><active>2</active><preview/><active>1</active></mix>",
            "mix/active",
        ),
        (
            "<mix><preview>2</preview><active/><preview>1</preview></mix>",
            "mix/preview",
        ),
    ] {
        let document = format!("<vmix>{xml}</vmix>");
        assert!(State::parse(&document).is_ok());
        let error = State::parse_strict(&document).unwrap_err();
        assert_eq!(error.to_string(), format!("duplicate element {path}"));
    }
}

#[test]
fn child_markup_cannot_join_parts_of_a_program_input_number_in_strict_state() {
    let xml = "<vmix><active>1<x/>2</active><inputs><input number=\"1\"/><input number=\"12\"/></inputs></vmix>";
    let state = State::parse(xml).unwrap();
    assert!(state.input(1).is_some());
    assert!(state.input(12).is_some());
    assert_eq!(state.program, Some(12));
    assert_eq!(
        State::parse_strict(xml).unwrap_err().to_string(),
        "element active contains a child element"
    );
}

#[test]
fn strict_state_rejects_child_elements_in_modeled_scalar_text() {
    for (xml, path) in [
        ("<preview><x>1</x></preview>", "preview"),
        ("<preset>file<x/>.vmix</preset>", "preset"),
        ("<recording>Tr<x/>ue</recording>", "recording"),
        ("<playlist>Tr<x/>ue</playlist>", "playlist"),
        ("<mix><active>1<x/>2</active></mix>", "mix/active"),
        ("<mix><preview>2<x/>1</preview></mix>", "mix/preview"),
        (
            "<dynamic><input1>1<x/>2</input1></dynamic>",
            "dynamic/input1",
        ),
        (
            "<dynamic><value4>on<x/> air</value4></dynamic>",
            "dynamic/value4",
        ),
        (
            "<overlays><overlay>1<x/>2</overlay></overlays>",
            "overlays/overlay",
        ),
        (
            "<inputs><input><text>one<x/>two</text></input></inputs>",
            "inputs/input/text",
        ),
        (
            "<inputs><input><color>#aa<x/>0011</color></input></inputs>",
            "inputs/input/color",
        ),
        (
            "<inputs><input><image>title<x/>.png</image></input></inputs>",
            "inputs/input/image",
        ),
    ] {
        let document = format!("<vmix>{xml}</vmix>");
        assert!(State::parse(&document).is_ok());
        let error = State::parse_strict(&document).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("element {path} contains a child element")
        );
    }
}

#[test]
fn strict_state_joins_text_and_cdata_with_only_comments_between() {
    let xml = "<vmix><active>1<![CDATA[2]]><!-- ignored -->3</active><dynamic><value1>in<![CDATA[put]]></value1></dynamic></vmix>";
    let state = State::parse_strict(xml).unwrap();
    assert_eq!(state, State::parse(xml).unwrap());
    assert_eq!(state.program, Some(123));
    assert_eq!(state.dynamic.values[0], "input");
}

#[test]
fn strict_state_keeps_collections_and_skips_unknown_elements() {
    let xml = r#"<vmix>
        <active>1</active>
        <ignored><active>9</active><active>7</active></ignored>
        <ignored><preview>9</preview></ignored>
        <inputs><input number="1">first<ignored><text><x/></text></ignored><text index="0">one</text><text index="1">two</text>second</input><input number="2"/></inputs>
        <overlays><overlay number="1"/><overlay number="2"/></overlays>
        <transitions><transition number="1"/><transition number="2"/></transitions>
        <outputs><output number="1"/><output number="2"/></outputs>
        <mix number="2"><active>2</active><preview>1</preview></mix>
        <mix number="3"><active>1</active><preview>2</preview></mix>
    </vmix>"#;
    let state = State::parse_strict(xml).unwrap();
    assert_eq!(state, State::parse(xml).unwrap());
    assert_eq!(state.program, Some(1));
    assert_eq!(state.inputs.len(), 2);
    assert_eq!(state.inputs[0].fields.len(), 2);
    assert_eq!(state.inputs[0].text, "firstsecond");
    assert_eq!(state.overlays.len(), 2);
    assert_eq!(state.transitions.len(), 2);
    assert_eq!(state.outputs.len(), 2);
    assert_eq!(state.mixes.len(), 2);
    assert_eq!(State::parse_strict(SAMPLE), State::parse(SAMPLE));
}

#[test]
fn strict_state_rejects_adjacent_and_separated_duplicate_numbers() {
    for (open, element, close) in [
        ("<inputs>", "input", "</inputs>"),
        ("<overlays>", "overlay", "</overlays>"),
        ("<transitions>", "transition", "</transitions>"),
        ("", "mix", ""),
    ] {
        let first = format!(r#"<{element} number="2"/>"#);
        let distinct = format!(r#"<{element} number="3"/>"#);
        let repeated = format!(r#"<{element} number=" 02 "/>"#);
        let make_document = |entries| format!("<vmix>{open}{entries}{close}</vmix>");
        let distinct_document = make_document(format!("{first}{distinct}"));
        assert_eq!(
            State::parse_strict(&distinct_document),
            State::parse(&distinct_document)
        );
        for between in ["", &distinct] {
            let document = make_document(format!("{first}{between}{repeated}"));
            assert!(State::parse(&document).is_ok());
            assert_eq!(
                State::parse_strict(&document).unwrap_err().to_string(),
                format!("duplicate {element} number 2")
            );
        }
    }
}

#[test]
fn strict_state_rejects_duplicate_input_keys_but_accepts_repeated_titles() {
    let rows = [
        r#"<input number="1" key="Cam-1" title="Camera"/>"#,
        r#"<input number="2" key="Cam-2" title="Camera"/>"#,
    ];
    let make_document = |entries| format!("<vmix><inputs>{entries}</inputs></vmix>");
    let document = make_document(rows.concat());
    let state = State::parse_strict(&document).unwrap();
    assert_eq!(state, State::parse(&document).unwrap());
    assert_eq!(selected(&state, InputRef::Title("Camera".into())), Some(1));
    assert_eq!(selected(&state, InputRef::Key("Cam-1".into())), Some(1));
    assert_eq!(selected(&state, InputRef::Key("cam-2".into())), Some(2));

    // A key repeats when `State::input` could not tell the two inputs apart
    // by it: as written, through surrounding whitespace, or in another
    // ASCII case. The error names the key as its first input spells it.
    for key in ["Cam-1", " Cam-1 ", "cam-1", "CAM-1"] {
        let repeated = format!(r#"<input number="3" key="{key}" title="Different camera"/>"#);
        for between in ["", rows[1]] {
            let document = make_document(format!("{}{between}{repeated}", rows[0]));
            let lenient = State::parse(&document).unwrap();
            assert_eq!(
                selected(&lenient, InputRef::Key(key.trim().into())),
                Some(1),
                "{key:?}"
            );
            assert_eq!(
                State::parse_strict(&document).unwrap_err().to_string(),
                r#"duplicate input key "Cam-1""#,
                "{key:?}"
            );
        }
    }
    let lower_first = make_document(format!(
        r#"<input number="1" key="cam-1"/>{}"#,
        rows[0].replace(r#"number="1""#, r#"number="2""#)
    ));
    assert_eq!(
        State::parse_strict(&lower_first).unwrap_err().to_string(),
        r#"duplicate input key "cam-1""#
    );

    // Only ASCII letters match in either case, as in `State::input`.
    let accented =
        make_document(r#"<input number="1" key="É"/><input number="2" key="é"/>"#.to_owned());
    let state = State::parse_strict(&accented).unwrap();
    assert_eq!(selected(&state, InputRef::Key("é".into())), Some(2));

    // Two keys that spell one GUID repeat a key, in whichever form and
    // case each is written: `State::input` reads each as that GUID, and
    // selects the first input by either.
    let guid = "4d08c3c4-dfd4-49db-9cf0-6712760c87f8";
    for spelling in [
        "4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
        "4D08C3C4-DFD4-49DB-9CF0-6712760C87F8",
        "4d08c3c4dfd449db9cf06712760c87f8",
        "{4d08c3c4-dfd4-49db-9cf0-6712760c87f8}",
        "(4D08C3C4-dfd4-49db-9cf0-6712760c87f8)",
        "{0x4d08c3c4,0xdfd4,0x49db,{0x9c,0xf0,0x67,0x12,0x76,0x0c,0x87,0xf8}}",
    ] {
        let document = make_document(format!(
            r#"<input number="1" key="{guid}"/><input number="2" key="{spelling}"/>"#
        ));
        let lenient = State::parse(&document).unwrap();
        assert_eq!(
            selected(&lenient, InputRef::Key(spelling.into())),
            Some(1),
            "{spelling:?}"
        );
        assert_eq!(
            State::parse_strict(&document).unwrap_err().to_string(),
            format!("duplicate input key {guid:?}"),
            "{spelling:?}"
        );
    }
    // Another GUID is another key, and so is a key that is no GUID.
    let distinct = make_document(format!(
        r#"<input number="1" key="{guid}"/><input number="2" key="4d08c3c4-dfd4-49db-9cf0-6712760c87f9"/><input number="3" key="{guid}x"/>"#
    ));
    let state = State::parse_strict(&distinct).unwrap();
    assert_eq!(selected(&state, InputRef::Key(guid.into())), Some(1));
    assert_eq!(selected(&state, InputRef::Key(format!("{guid}x"))), Some(3));
}

#[test]
fn strict_state_checks_output_kind_and_number_together() {
    let first = r#"<output type="fullscreen" number="1"/>"#;
    let another_type = r#"<output type="output" number="1"/>"#;
    let another_number = r#"<output type="fullscreen" number="2"/>"#;
    let repeated = r#"<output type=" fullscreen " number="01"/>"#;
    let make_document = |entries| format!("<vmix><outputs>{entries}</outputs></vmix>");
    let document = make_document(format!("{first}{another_type}{another_number}"));
    let state = State::parse_strict(&document).unwrap();
    assert_eq!(state, State::parse(&document).unwrap());
    assert_eq!(state.outputs.len(), 3);

    for between in ["", another_type] {
        let document = make_document(format!("{first}{between}{repeated}"));
        assert!(State::parse(&document).is_ok());
        assert_eq!(
            State::parse_strict(&document).unwrap_err().to_string(),
            "duplicate output fullscreen 1"
        );
    }
}

#[test]
fn strict_state_compares_output_types_as_lookups_read_them() {
    let make_document = |entries| format!("<vmix><outputs>{entries}</outputs></vmix>");
    // A recognised type reads the same in any case, so `State::output`
    // could never find the second of these.
    let document =
        make_document(r#"<output type="Output" number="2"/><output type="output" number="2"/>"#);
    assert_eq!(
        State::parse_strict(&document),
        Err(StateError::Structure(StructureError::DuplicateOutput(
            OutputId {
                kind: OutputKind::Output,
                number: 2,
            }
        )))
    );
    // An unrecognised type is kept as written, so these are two outputs.
    let document =
        make_document(r#"<output type="Stream" number="1"/><output type="stream" number="1"/>"#);
    let state = State::parse_strict(&document).unwrap();
    for output in &state.outputs {
        assert_eq!(state.output(output.id().unwrap()), Some(output));
    }
}

#[test]
fn strict_state_does_not_compare_missing_or_unreadable_identifiers() {
    let document = r#"<vmix>
        <inputs><input/><input number="bad" key=" "/><input number="0"/></inputs>
        <overlays><overlay/><overlay number="bad"/><overlay number="0"/></overlays>
        <transitions><transition/><transition number="bad"/><transition number="0"/></transitions>
        <mix/><mix number="bad"/><mix number="0"/>
        <outputs>
            <output type="output"/><output type="output" number="bad"/><output type="output" number="0"/>
            <output number="1"/><output type=" " number="1"/>
        </outputs>
    </vmix>"#;
    let state = State::parse_strict(document).unwrap();
    assert_eq!(state, State::parse(document).unwrap());
    assert_eq!(state.inputs.len(), 3);
    assert_eq!(state.outputs.len(), 5);
}

#[test]
fn markup_where_a_value_belongs_never_fails_the_document() {
    let state = State::parse(
        r#"<vmix><active><b/></active><preview a="x">2<i>9</i></preview><edition><b>Max</b></edition><inputs><input key="k" number="1" type="GT">part<text index="0" name="a">v</text>two</input></inputs></vmix>"#,
    )
    .unwrap();
    assert_eq!((state.program, state.preview), (None, Some(2)));
    assert_eq!(state.edition, "");
    assert_eq!(state.inputs[0].text, "parttwo");
    assert_eq!(state.inputs[0].fields.len(), 1);
}

#[test]
fn crlf_line_endings_parse_like_the_compact_document() {
    let compact = State::parse(SAMPLE).unwrap();
    let crlf = SAMPLE.replace("><", ">\r\n<") + "\r\n";
    assert_eq!(State::parse(&crlf).unwrap(), compact);
    let shape = CAPTURED_SHAPE.replace("><", ">\r\n<");
    assert_eq!(
        State::parse(&shape).unwrap(),
        State::parse(CAPTURED_SHAPE).unwrap()
    );
}

#[test]
fn a_byte_order_mark_is_skipped() {
    let with_bom = format!("\u{feff}{SAMPLE}");
    assert_eq!(
        State::parse(&with_bom).unwrap(),
        State::parse(SAMPLE).unwrap()
    );
}

fn buses_of(attribute: &str) -> Vec<MixBus> {
    let state = State::parse(&format!(
        r#"<vmix><inputs><input key="k" number="1" type="NDI" audiobusses="{attribute}"/></inputs></vmix>"#
    ))
    .unwrap();
    state.inputs[0].audio.as_ref().unwrap().buses.clone()
}

#[test]
fn audio_buses_are_read_from_a_comma_separated_list() {
    let buses = buses_of("M,A,C");
    assert_eq!(
        buses,
        [
            MixBus::Master,
            MixBus::Aux(AudioBus::A),
            MixBus::Aux(AudioBus::C)
        ]
    );
    let audio = InputAudio {
        buses,
        ..InputAudio::default()
    };
    assert!(audio.routed_to(MixBus::Master) && audio.routed_to(AudioBus::C));
    assert!(!audio.routed_to(AudioBus::B));
    assert!(buses_of(" , ").is_empty());
}

#[test]
fn unknown_bus_letters_are_dropped() {
    assert_eq!(
        buses_of("A,X,7,g"),
        [MixBus::Aux(AudioBus::A), MixBus::Aux(AudioBus::G)]
    );
}

#[test]
fn repeated_buses_keep_their_first_position() {
    assert_eq!(
        buses_of("B,M,B,M,A"),
        [
            MixBus::Aux(AudioBus::B),
            MixBus::Master,
            MixBus::Aux(AudioBus::A)
        ]
    );
}

/// Auxiliary buses in the shape of the vMix document format: the corpus has
/// none, because the captured productions use only the master bus.
const BUSES: &str = r#"<vmix><audio><master volume="100" muted="False" meterF1="0.1" meterF2="0.2" headphonesVolume="31.64063" /><busB volume="6.25" muted="True" meterF1="0.5" meterF2="0.25" solo="True" sendToMaster="False" /><busA volume="100" muted="False" meterF1="0" meterF2="0" solo="False" sendToMaster="True" /><busB volume="0" muted="False" /></audio></vmix>"#;

#[test]
fn parses_auxiliary_buses_in_document_order() {
    let state = State::parse(BUSES).unwrap();
    let audio = &state.audio;
    assert_eq!(
        audio.buses.iter().map(|bus| bus.bus).collect::<Vec<_>>(),
        [AudioBus::B, AudioBus::A]
    );
    let b = audio.bus(AudioBus::B).unwrap();
    assert_eq!(b.amplitude, Some(6.25));
    assert_eq!(b.level(), Some(50.0));
    assert_eq!(
        (b.muted, b.solo, b.send_to_master),
        (Some(true), Some(true), Some(false))
    );
    assert_eq!((b.meter_left, b.meter_right), (Some(0.5), Some(0.25)));
    let a = audio.bus(AudioBus::A).unwrap();
    assert_eq!(a.level(), Some(100.0));
    assert_eq!(
        (a.muted, a.solo, a.send_to_master),
        (Some(false), Some(false), Some(true))
    );
    assert_eq!(audio.bus(AudioBus::C), None);
    // The master is still read alongside the buses.
    let master = audio.master.unwrap();
    assert_eq!(master.headphones_level(), Some(75.0));
    assert_eq!(
        (master.meter_left, master.meter_right),
        (Some(0.1), Some(0.2))
    );
}

#[test]
fn unreadable_bus_values_read_as_none() {
    let state = State::parse(
        r#"<vmix><audio><busG volume="loud" muted="maybe" meterF1="NaN" solo="" sendToMaster=" TRUE "/></audio></vmix>"#,
    )
    .unwrap();
    let g = state.audio.bus(AudioBus::G).unwrap();
    assert_eq!([g.amplitude, g.meter_left, g.meter_right], [None; 3]);
    assert_eq!(g.level(), None);
    assert_eq!(
        (g.muted, g.solo, g.send_to_master),
        (None, None, Some(true))
    );
}

#[test]
fn parses_image_title_fields() {
    let state = State::parse(
        r#"<vmix><inputs><input key="k" number="1" type="GT"><text index="0" name="Name.Text">Ann</text><image index="0" name="Logo.Source"> assets\logo.png </image><image index="1" name="Photo.Source"></image></input></inputs></vmix>"#,
    )
    .unwrap();
    let fields: Vec<_> = state.inputs[0]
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
    assert_eq!(
        fields,
        [
            (TitleFieldKind::Text, 0, "Name.Text", "Ann"),
            (
                TitleFieldKind::Image,
                0,
                "Logo.Source",
                r" assets\logo.png "
            ),
            (TitleFieldKind::Image, 1, "Photo.Source", ""),
        ]
    );
}

#[test]
fn parses_the_other_mixes() {
    let state = State::parse(
        r#"<vmix><active>1</active><preview>2</preview><mix number="2"><active>3</active><preview>0</preview></mix><mix number="3"><active> 4 </active><preview>1</preview><active>5</active></mix><mix><preview>x</preview></mix></vmix>"#,
    )
    .unwrap();
    assert_eq!((state.program, state.preview), (Some(1), Some(2)));
    assert_eq!(
        state.mixes,
        [
            Mix {
                number: 2,
                program: Some(3),
                preview: None
            },
            Mix {
                number: 3,
                program: Some(4),
                preview: Some(1)
            },
            Mix {
                number: 0,
                program: None,
                preview: None
            },
        ]
    );
    assert_eq!(state.mix(3).and_then(|mix| mix.program), Some(4));
    assert_eq!(state.mix(4), None);
}

#[test]
fn playback_reads_known_values_in_any_case_and_keeps_others_as_written() {
    for (text, expected) in [
        ("Running", Playback::Running),
        ("running", Playback::Running),
        ("PAUSED", Playback::Paused),
    ] {
        assert_eq!(Playback::from(text), expected, "{text:?}");
    }
    let state = State::parse(
        r#"<vmix><inputs><input key="a" number="1" state="Completed"/><input key="b" number="2"/><input key="c" number="3" state=" running "/><input key="d" number="4" state="  "/></inputs></vmix>"#,
    ).unwrap();
    let playback: Vec<_> = state
        .inputs
        .iter()
        .map(|input| input.playback.clone())
        .collect();
    assert_eq!(
        playback,
        [
            Some(Playback::from("Completed")),
            None,
            Some(Playback::Running),
            None
        ]
    );
    assert_eq!(
        playback[0].as_ref().map(Playback::as_str),
        Some("Completed")
    );
}

#[test]
fn vocabularies_read_recognised_names_in_any_case_as_their_variant() {
    for (text, kind) in [
        ("NDI", InputKind::Ndi),
        ("ndi", InputKind::Ndi),
        ("virtual", InputKind::Virtual),
        ("COLOUR", InputKind::Colour),
        ("blank", InputKind::Blank),
        ("gt", InputKind::Gt),
        ("mix", InputKind::Mix),
    ] {
        assert_eq!(InputKind::from(text), kind, "{text}");
        assert_eq!(InputKind::from(text.to_owned()), kind, "{text}");
    }
    assert_eq!(InputKind::Ndi.to_string(), "NDI");
    assert_eq!(InputKind::Gt.as_str(), "GT");
    assert_eq!(String::from(InputKind::Colour), "Colour");
    assert_eq!(
        TransitionEffect::from("cubezoom"),
        TransitionEffect::CubeZoom
    );
    assert_eq!(TransitionEffect::CubeZoom.to_string(), "CubeZoom");
    assert_eq!(OutputKind::from("FULLSCREEN"), OutputKind::Fullscreen);
    assert_eq!(OutputKind::Fullscreen.to_string(), "fullscreen");
    assert_eq!(OutputSource::from("preview"), OutputSource::Preview);
    assert_eq!(
        OutputSource::from(String::from("MULTIVIEW")),
        OutputSource::MultiView
    );
}

#[test]
fn vocabularies_keep_unrecognised_text_exactly() {
    for text in ["Stream", "stream", "Video List", "", " NDI"] {
        let kind = InputKind::from(text);
        assert!(
            matches!(&kind, InputKind::Other(other) if other.as_str() == text),
            "{text:?}: {kind:?}"
        );
        assert_eq!(kind.as_str(), text);
        assert_eq!(kind.to_string(), text);
        assert_eq!(String::from(kind), text);
    }
    let other = OutputSource::from("Input");
    match &other {
        OutputSource::Other(text) => {
            assert_eq!(text.as_str(), "Input");
            assert_eq!(text.to_string(), "Input");
            assert_eq!(AsRef::<str>::as_ref(text), "Input");
        }
        _ => panic!("{other:?}"),
    }
    assert_ne!(InputKind::from("Stream"), InputKind::from("stream"));
}

#[test]
fn vocabulary_hashing_agrees_with_equality() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    fn hash_of(value: &impl Hash) -> u64 {
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }

    for (a, b) in [
        (InputKind::from("ndi"), InputKind::Ndi),
        (InputKind::from("NDI".to_owned()), InputKind::from("nDi")),
        (
            InputKind::from("Stream"),
            InputKind::from("Stream".to_owned()),
        ),
    ] {
        assert_eq!(a, b);
        assert_eq!(hash_of(&a), hash_of(&b), "{a:?}");
    }
    assert_eq!(
        hash_of(&OutputSource::from("replay")),
        hash_of(&OutputSource::Replay)
    );
    assert_eq!(
        hash_of(&Playback::from("paused")),
        hash_of(&Playback::Paused)
    );
}

#[test]
fn any_audio_attribute_gives_an_input_audio_even_unreadable() {
    let audio_of = |attributes: &str| {
        State::parse(&format!(
            r#"<vmix><inputs><input key="k" number="1" {attributes}/></inputs></vmix>"#
        ))
        .unwrap()
        .inputs[0]
            .audio
            .clone()
    };
    assert_eq!(
        audio_of(r#"muted="x" volume="NaN""#),
        Some(InputAudio::default())
    );
    for attribute in [
        "muted",
        "volume",
        "balance",
        "solo",
        "soloPFL",
        "audiobusses",
        "meterF1",
        "meterF2",
        "gainDb",
    ] {
        assert!(
            audio_of(&format!(r#"{attribute}="""#)).is_some(),
            "{attribute}"
        );
    }
    assert_eq!(audio_of(r#"type="Colour" loop="True""#), None);
}

#[test]
fn identifiers_are_trimmed_and_free_text_is_kept() {
    let state = State::parse(
        r#"<vmix><version> 29 </version><edition>
Max
</edition><preset>  </preset><inputs><input key=" k1 " number="1" type=" gt " title=" T " shortTitle=" S " state=" Paused ">  text  <text index=" 0 " name=" Headline.Text "> Hello </text></input></inputs><transitions><transition number="1" effect=" Fade " duration=" 500 "/></transitions><outputs><output type=" output " number=" 1 " source=" Preview " ndi=" true "/></outputs><dynamic><input1> k1 </input1><value1> a  b </value1><value2>   </value2></dynamic></vmix>"#,
    )
    .unwrap();
    assert_eq!(
        (state.version.as_str(), state.edition.as_str()),
        ("29", "Max")
    );
    assert_eq!(state.preset, None);
    let input = &state.inputs[0];
    assert_eq!(input.key, "k1");
    assert_eq!(input.kind, Some(InputKind::Gt));
    assert_eq!(input.playback, Some(Playback::Paused));
    assert_eq!(
        (input.title.as_str(), input.short_title.as_str()),
        (" T ", " S ")
    );
    assert_eq!(input.text, "  text  ");
    assert_eq!(input.fields[0].name, "Headline.Text");
    assert_eq!(input.fields[0].value, " Hello ");
    let transition = state.transition(1).unwrap();
    assert_eq!(transition.effect, Some(TransitionEffect::Fade));
    assert_eq!(transition.duration, Some(Duration::from_millis(500)));
    let output = &state.outputs[0];
    assert_eq!(
        (&output.kind, &output.source, output.ndi),
        (
            &Some(OutputKind::Output),
            &Some(OutputSource::Preview),
            Some(true)
        )
    );
    assert_eq!(state.dynamic.inputs[0], " k1 ");
    assert_eq!(state.dynamic.values[0], " a  b ");
    // Element text that is only whitespace is dropped by the XML reader.
    assert_eq!(state.dynamic.values[1], "");
}

#[test]
fn markup_inside_a_value_reads_as_the_direct_text() {
    let state = State::parse(
        r#"<vmix><inputs><input key="k" number="1" type="GT"><text index="0" name="a">x<b>ignored</b>y</text><color index="0" name="c"><i/></color></input></inputs><overlays><overlay number="1">1<b>9</b></overlay></overlays><dynamic><value1>a<b/>c</value1><input1><b>k</b></input1></dynamic><version>2<b/>9</version></vmix>"#,
    )
    .unwrap();
    let fields = &state.inputs[0].fields;
    assert_eq!(
        (fields[0].value.as_str(), fields[1].value.as_str()),
        ("xy", "")
    );
    assert_eq!(state.overlay(1).unwrap().input, Some(1));
    assert_eq!(state.dynamic.values[0], "ac");
    assert_eq!(state.dynamic.inputs[0], "");
    assert_eq!(state.version, "29");
}

#[test]
fn master_is_copy() {
    let state = State::parse(SAMPLE).unwrap();
    let master: Master = state.audio.master.unwrap();
    let copy = master;
    assert_eq!(copy, master);
}

/// A document with every value the model reads as an `Option` set to
/// `value`: the top-level flags, an input's playback and audio, a
/// transition's duration, an output's NDI flag, the master and bus A.
fn every_reported_value(value: &str) -> State {
    State::parse(&format!(
        r#"<vmix><inputs><input key="k" number="1" type="NDI" position="{value}" duration="{value}" loop="{value}" muted="{value}" volume="{value}" balance="{value}" solo="{value}" soloPFL="{value}" meterF1="{value}" meterF2="{value}" gainDb="{value}">Cam</input></inputs><transitions><transition number="1" effect="Fade" duration="{value}"/></transitions><outputs><output type="output" number="1" source="Output" ndi="{value}"/></outputs><fadeToBlack>{value}</fadeToBlack><recording>{value}</recording><streaming>{value}</streaming><external>{value}</external><playList>{value}</playList><multiCorder>{value}</multiCorder><fullscreen>{value}</fullscreen><audio><master volume="{value}" muted="{value}" meterF1="{value}" meterF2="{value}" headphonesVolume="{value}"/><busA volume="{value}" muted="{value}" meterF1="{value}" meterF2="{value}" solo="{value}" sendToMaster="{value}"/></audio></vmix>"#
    ))
    .unwrap()
}

/// The flags of `state`, in a fixed order: the seven top-level flags, then
/// the input's loop, muted, solo and soloPFL, the output's NDI flag, the
/// master's mute, and bus A's mute, solo and send to master.
fn flags_of(state: &State) -> Vec<Option<bool>> {
    let input = &state.inputs[0];
    let audio = input.audio.as_ref().unwrap();
    let master = state.audio.master.unwrap();
    let bus = state.audio.bus(AudioBus::A).unwrap();
    vec![
        state.fade_to_black,
        state.recording,
        state.streaming,
        state.external,
        state.playlist,
        state.multi_corder,
        state.fullscreen,
        input.looping,
        audio.muted,
        audio.solo,
        audio.solo_pfl,
        state.outputs[0].ndi,
        master.muted,
        bus.muted,
        bus.solo,
        bus.send_to_master,
    ]
}

/// The amplitudes, meters and other reals of `state`, then each level helper.
fn reals_of(state: &State) -> Vec<Option<f64>> {
    let audio = state.inputs[0].audio.as_ref().unwrap();
    let master = state.audio.master.unwrap();
    let bus = state.audio.bus(AudioBus::A).unwrap();
    vec![
        audio.amplitude,
        audio.balance,
        audio.meter_left,
        audio.meter_right,
        audio.gain_db,
        audio.level(),
        master.amplitude,
        master.headphones_amplitude,
        master.meter_left,
        master.meter_right,
        master.level(),
        master.headphones_level(),
        bus.amplitude,
        bus.meter_left,
        bus.meter_right,
        bus.level(),
    ]
}

/// The input's position and duration, then the transition's duration.
fn durations_of(state: &State) -> Vec<Option<Duration>> {
    let input = &state.inputs[0];
    vec![
        input.position,
        input.duration,
        state.transition(1).unwrap().duration,
    ]
}

#[test]
fn absent_flags_levels_and_durations_read_as_none() {
    let state = State::parse(
        r#"<vmix><inputs><input key="k" number="1" type="NDI" audiobusses="M">Cam</input></inputs><transitions><transition number="1" effect="Fade"/></transitions><outputs><output type="output" number="1" source="Output"/></outputs><audio><master/><busA/></audio></vmix>"#,
    )
    .unwrap();
    // `audiobusses` alone gives the input its audio; every other value is
    // absent.
    let audio = state.inputs[0].audio.as_ref().unwrap();
    assert_eq!(audio.buses, [MixBus::Master]);
    assert_eq!(flags_of(&state), [None; 16]);
    assert_eq!(reals_of(&state), [None; 16]);
    assert_eq!(durations_of(&state), [None; 3]);
    // The identity fields keep their values.
    assert_eq!(state.inputs[0].number, 1);
    assert_eq!(state.transitions[0].effect, Some(TransitionEffect::Fade));
    assert_eq!(state.outputs[0].source, Some(OutputSource::Output));
}

#[test]
fn unreadable_values_read_as_none() {
    for value in ["maybe", "NaN", "inf", "-inf", "12abc", "", " "] {
        let state = every_reported_value(value);
        assert_eq!(flags_of(&state), [None; 16], "{value:?}");
        assert_eq!(reals_of(&state), [None; 16], "{value:?}");
        assert_eq!(durations_of(&state), [None; 3], "{value:?}");
        // One odd value costs only itself.
        assert_eq!(state.inputs[0].key, "k", "{value:?}");
        assert_eq!(state.inputs[0].text, "Cam", "{value:?}");
    }
}

#[test]
fn present_values_read_as_some() {
    let state = every_reported_value("True");
    assert_eq!(flags_of(&state), [Some(true); 16]);
    let state = every_reported_value(" false ");
    assert_eq!(flags_of(&state), [Some(false); 16]);

    let state = every_reported_value("6.25");
    let reals = reals_of(&state);
    // The amplitudes, meters and balance read as written; each level helper is
    // the fader position of a 6.25 amplitude.
    for (index, expected) in [
        6.25, 6.25, 6.25, 6.25, 6.25, 50.0, 6.25, 6.25, 6.25, 6.25, 50.0, 50.0, 6.25, 6.25, 6.25,
        50.0,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(reals[index], Some(expected), "real {index}");
    }

    let state = every_reported_value("0");
    assert_eq!(reals_of(&state), [Some(0.0); 16]);
    assert_eq!(durations_of(&state), [Some(Duration::ZERO); 3]);
    let state = every_reported_value("1500");
    assert_eq!(durations_of(&state), [Some(Duration::from_millis(1500)); 3]);
}

#[test]
fn level_is_none_without_an_amplitude() {
    assert_eq!(InputAudio::default().level(), None);
    let master = Master::default();
    assert_eq!((master.level(), master.headphones_level()), (None, None));
    assert_eq!(Bus::new(AudioBus::A).level(), None);

    let audio = InputAudio {
        amplitude: Some(6.25),
        ..InputAudio::default()
    };
    assert_eq!(audio.level(), Some(50.0));
    let master = Master {
        headphones_amplitude: Some(31.64063),
        ..Master::default()
    };
    assert_eq!(
        (master.level(), master.headphones_level()),
        (None, Some(75.0))
    );
    let mut bus = Bus::new(AudioBus::A);
    // The helpers keep the clamping of `amplitude_to_level`.
    bus.amplitude = Some(150.0);
    assert_eq!(bus.level(), Some(100.0));
}

#[test]
fn constructors_start_with_every_value_absent() {
    let bus = Bus::new(AudioBus::C);
    assert_eq!(bus.bus, AudioBus::C);
    assert_eq!([bus.muted, bus.solo, bus.send_to_master], [None; 3]);
    assert_eq!([bus.amplitude, bus.meter_left, bus.meter_right], [None; 3]);
    let field = TitleField::new(TitleFieldKind::Image);
    assert_eq!(
        (
            field.kind,
            field.index,
            field.name.as_str(),
            field.value.as_str()
        ),
        (TitleFieldKind::Image, 0, "", "")
    );
    assert_eq!(Master::default().muted, None);
    let output = Output::default();
    assert_eq!(
        (&output.kind, &output.source, output.ndi),
        (&None, &None, None)
    );
    assert_eq!(Transition::default().duration, None);
    let input = Input::default();
    assert_eq!(
        (input.position, input.duration, input.looping, input.audio),
        (None, None, None, None)
    );
    assert_eq!(State::default().recording, None);
}

#[cfg(feature = "serde")]
#[test]
fn absent_values_serialize_as_null() {
    let state = State::parse(
        r#"<vmix><inputs><input key="k" number="1" type="NDI" audiobusses="M">Cam</input></inputs><transitions><transition number="1" effect="Fade"/></transitions><outputs><output type="output" number="1" source="Output"/></outputs><audio><master/><busA/></audio></vmix>"#,
    )
    .unwrap();
    let json = serde_json::to_value(&state).unwrap();
    let null = serde_json::Value::Null;
    for key in [
        "fadeToBlack",
        "recording",
        "streaming",
        "external",
        "playlist",
        "multiCorder",
        "fullscreen",
    ] {
        assert_eq!(json[key], null, "{key}");
    }
    let input = &json["inputs"][0];
    for key in ["position", "duration", "looping"] {
        assert_eq!(input.get(key), Some(&null), "{key}");
    }
    for key in [
        "muted",
        "amplitude",
        "balance",
        "solo",
        "soloPfl",
        "meterLeft",
        "meterRight",
        "gainDb",
    ] {
        assert_eq!(input["audio"].get(key), Some(&null), "{key}");
    }
    assert_eq!(json["transitions"][0].get("duration"), Some(&null));
    assert_eq!(json["outputs"][0].get("ndi"), Some(&null));
    for key in [
        "amplitude",
        "muted",
        "headphonesAmplitude",
        "meterLeft",
        "meterRight",
    ] {
        assert_eq!(json["audio"]["master"].get(key), Some(&null), "{key}");
    }
    for key in [
        "amplitude",
        "muted",
        "meterLeft",
        "meterRight",
        "solo",
        "sendToMaster",
    ] {
        assert_eq!(json["audio"]["buses"][0].get(key), Some(&null), "{key}");
    }
    let back: State = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(back, state);

    // A missing key reads as `None`, as it does for every `Option`.
    let mut trimmed = json;
    for key in ["position", "duration", "looping"] {
        trimmed["inputs"][0].as_object_mut().unwrap().remove(key);
    }
    trimmed["transitions"][0]
        .as_object_mut()
        .unwrap()
        .remove("duration");
    for key in ["input", "mix", "ndi"] {
        trimmed["outputs"][0].as_object_mut().unwrap().remove(key);
    }
    let back: State = serde_json::from_value(trimmed).unwrap();
    assert_eq!(back, state);
}

#[cfg(feature = "serde")]
#[test]
fn serde_field_names_are_camel_case() {
    let mut state = State::parse(SAMPLE).unwrap();
    state.audio.buses = State::parse(BUSES).unwrap().audio.buses;
    state.mixes = vec![Mix {
        number: 2,
        program: Some(1),
        preview: None,
    }];
    let json = serde_json::to_value(&state).unwrap();
    let keys = |value: &serde_json::Value| {
        let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(
        keys(&json),
        [
            "audio",
            "dynamic",
            "edition",
            "external",
            "fadeToBlack",
            "fullscreen",
            "inputs",
            "mixes",
            "multiCorder",
            "outputs",
            "overlays",
            "playlist",
            "preset",
            "preview",
            "program",
            "recording",
            "streaming",
            "transitions",
            "version"
        ]
    );
    assert_eq!(
        keys(&json["inputs"][0]),
        [
            "audio",
            "duration",
            "fields",
            "key",
            "kind",
            "looping",
            "number",
            "playback",
            "position",
            "selectedIndex",
            "shortTitle",
            "text",
            "title"
        ]
    );
    assert_eq!(
        keys(&json["inputs"][0]["audio"]),
        [
            "amplitude",
            "balance",
            "buses",
            "gainDb",
            "meterLeft",
            "meterRight",
            "muted",
            "solo",
            "soloPfl"
        ]
    );
    assert_eq!(
        keys(&json["audio"]["master"]),
        [
            "amplitude",
            "headphonesAmplitude",
            "meterLeft",
            "meterRight",
            "muted"
        ]
    );
    assert_eq!(
        keys(&json["audio"]["buses"][0]),
        [
            "amplitude",
            "bus",
            "meterLeft",
            "meterRight",
            "muted",
            "sendToMaster",
            "solo"
        ]
    );
    assert_eq!(json["audio"]["buses"][0]["bus"], "B");
    assert_eq!(
        keys(&json["outputs"][0]),
        ["kind", "ndi", "number", "source"]
    );
    assert_eq!(keys(&json["mixes"][0]), ["number", "preview", "program"]);
    assert_eq!(json["inputs"][2]["fields"][1]["kind"], "color");
    assert_eq!(json["inputs"][0]["playback"], "Running");
    assert_eq!(json["inputs"][0]["kind"], "NDI");
    assert_eq!(json["outputs"][0]["kind"], "fullscreen");
    assert_eq!(json["inputs"][1]["position"], 1500);
    assert_eq!(json["transitions"][1]["duration"], 1000);
    assert_eq!(json["recording"], true);
    let back: State = serde_json::from_value(json).unwrap();
    assert_eq!(back, state);
}

#[test]
fn state_errors_expose_the_conflicting_field_or_identifier() {
    use crate::XmlError;

    assert!(matches!(
        State::parse("<vmix>"),
        Err(StateError::Xml(XmlError::Malformed(_)))
    ));
    assert_eq!(State::parse(""), Err(StateError::Xml(XmlError::NoRoot)));
    assert_eq!(
        State::parse("<XML />"),
        Err(StateError::Xml(XmlError::WrongRoot {
            found: "XML".into(),
            expected: "vmix"
        }))
    );
    for (body, error) in [
        (
            "<active>1</active><active>2</active>",
            StructureError::DuplicateElement("active".into()),
        ),
        (
            "<active><child /></active>",
            StructureError::ChildElement("active".into()),
        ),
        (
            r#"<inputs><input number="1" /><input number="1" /></inputs>"#,
            StructureError::DuplicateNumber {
                collection: "input",
                number: 1,
            },
        ),
        (
            r#"<inputs><input key="a" /><input key="A" /></inputs>"#,
            StructureError::DuplicateInputKey("a".into()),
        ),
        (
            r#"<outputs><output type="output" number="2" /><output type="output" number="2" /></outputs>"#,
            StructureError::DuplicateOutput(OutputId {
                kind: OutputKind::Output,
                number: 2,
            }),
        ),
    ] {
        assert_eq!(
            State::parse_strict(&format!("<vmix>{body}</vmix>")),
            Err(StateError::Structure(error))
        );
    }
}

#[test]
fn outputs_expose_routable_slots_and_typed_sources() {
    let state = State::parse(
        r#"<vmix><outputs>
        <output type="output" number="1" source="Output"/>
        <output type="output" number="2" source="Input" inputNumber="1"/>
        <output type="output" number="3" source="Mix" mix="0"/>
        <output type="output" number="4" source="Preview"/>
        <output type="fullscreen" number="1" source="MultiView"/>
        <output type="fullscreen" number="2" source="Replay"/>
        <output type="future" number="2" source="39"/>
        <output type="output" number="2" source="Input" inputNumber="0"/>
        <output type="output" number="3" source="Mix"/>
        <output type="output" number="4" source="Mix" mix="1"/>
    </outputs></vmix>"#,
    )
    .unwrap();
    for (row, slot, source) in [
        (
            1,
            OutputSlot::Output2,
            OutputSource::Input(InputRef::from(1)),
        ),
        (2, OutputSlot::Output3, OutputSource::Mix(MixNumber::MAIN)),
        (3, OutputSlot::Output4, OutputSource::Preview),
        (4, OutputSlot::Fullscreen, OutputSource::MultiView),
        (5, OutputSlot::Fullscreen2, OutputSource::Replay),
    ] {
        assert_eq!(state.outputs[row].slot(), Some(slot));
        assert_eq!(state.outputs[row].id(), Some(OutputId::from(slot)));
        assert_eq!(state.outputs[row].source, Some(source));
        assert_eq!(state.output(slot), Some(&state.outputs[row]));
    }
    assert_eq!(state.outputs[0].slot(), None);
    assert_eq!(
        state.outputs[0].id(),
        Some(OutputId {
            kind: OutputKind::Output,
            number: 1
        })
    );
    assert_eq!(state.outputs[0].source, Some(OutputSource::Output));
    assert_eq!(state.outputs[6].slot(), None);
    assert_eq!(
        state.outputs[6].id(),
        Some(OutputId {
            kind: OutputKind::from("future"),
            number: 2
        })
    );
    for (row, text) in [(6, "39"), (7, "Input"), (8, "Mix")] {
        assert_eq!(state.outputs[row].source, Some(OutputSource::from(text)));
    }
    assert_eq!(
        state.outputs[9].source,
        Some(OutputSource::Mix(MixNumber::try_from(2).unwrap()))
    );
    assert_eq!(Output::default().id(), None);
}

/// A `<vmix>` document in which the element at `path` (segments joined by
/// `/`) holds `element`.
fn document_with(path: &str, element: &str) -> String {
    let mut segments = path.rsplit('/');
    let name = segments.next().unwrap();
    let mut xml = element.replace("{}", name);
    for parent in segments {
        xml = format!("<{parent}>{xml}</{parent}>");
    }
    format!("<vmix>{xml}</vmix>")
}

#[test]
fn strict_state_checks_every_declared_element() {
    let text = [
        xml::RawState::TEXT_PATHS,
        xml::RawDynamic::TEXT_PATHS,
        xml::RawMix::TEXT_PATHS,
    ]
    .concat();
    let nested = [
        xml::RawState::NESTED_PATHS,
        xml::RawDynamic::NESTED_PATHS,
        xml::RawMix::NESTED_PATHS,
    ]
    .concat();
    // 12 elements read for their text and 6 that hold others at the root,
    // the 8 slots of `<dynamic>` and the 2 buses of `<mix>`.
    assert_eq!((text.len(), nested.len()), (22, 6));
    for path in text.iter().chain(&nested) {
        let duplicate = document_with(path, "<{}/><{}/>");
        assert!(State::parse(&duplicate).is_ok(), "{path}");
        assert_eq!(
            State::parse_strict(&duplicate).unwrap_err(),
            StateError::Structure(StructureError::DuplicateElement((*path).to_owned())),
            "{path}"
        );
    }
    for path in &text {
        let child = document_with(path, "<{}><child/></{}>");
        assert!(State::parse(&child).is_ok(), "{path}");
        assert_eq!(
            State::parse_strict(&child).unwrap_err(),
            StateError::Structure(StructureError::ChildElement((*path).to_owned())),
            "{path}"
        );
    }
}

#[test]
fn an_input_carries_audio_with_any_one_audio_attribute() {
    let names: Vec<&str> = xml::RawInput::AUDIO_ATTRIBUTES
        .iter()
        .map(|name| name.strip_prefix('@').unwrap())
        .collect();
    assert_eq!(names.len(), 9);
    for name in &names {
        let state = State::parse(&format!(
            r#"<vmix><inputs><input key="k" number="1" {name}="x"/></inputs></vmix>"#
        ))
        .unwrap();
        assert!(state.inputs[0].audio.is_some(), "{name}");
    }
    let state =
        State::parse(r#"<vmix><inputs><input key="k" number="1" title="t"/></inputs></vmix>"#)
            .unwrap();
    assert_eq!(state.inputs[0].audio, None);
}

#[test]
fn the_input_audio_docs_list_the_audio_attributes() {
    let source = include_str!("mod.rs");
    let start = source.find("any of the audio attributes").unwrap();
    let end = start + source[start..].find("even one").unwrap();
    let listed: Vec<&str> = source[start..end].split('`').skip(1).step_by(2).collect();
    let declared: Vec<&str> = xml::RawInput::AUDIO_ATTRIBUTES
        .iter()
        .map(|name| name.strip_prefix('@').unwrap())
        .collect();
    assert_eq!(listed, declared);
}

#[test]
fn an_output_row_reads_back_as_its_slot() {
    for slot in OutputSlot::ALL {
        let id = OutputId::from(slot);
        let output = Output {
            kind: Some(id.kind),
            number: id.number,
            ..Output::default()
        };
        assert_eq!(output.slot(), Some(slot));
    }
    let output_1 = Output {
        kind: Some(OutputKind::Output),
        number: 1,
        ..Output::default()
    };
    assert_eq!(output_1.slot(), None);
    assert_eq!(Output::default().slot(), None);
}
