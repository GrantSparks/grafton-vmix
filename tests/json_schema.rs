//! The JSON Schemas of the `schemars` feature describe the JSON the `serde`
//! feature writes. Every value checked here serializes to JSON its type's
//! schema accepts and reads back to the same JSON: each state document in
//! the capture corpus, a project file, tallies, activators, endpoints, every
//! function parameter and, with the simulator, the records of a run. The
//! closed sets serialized through a conversion (bus letters, numbered
//! channels, tally digits) list exactly their members, and their schemas
//! reject what deserialization rejects.

// The whole crate is test code, so helpers may unwrap like the tests.
#![cfg(test)]

use std::{fmt::Debug, fs, path::Path, time::Duration};

use grafton_vmix::{
    Activator, Endpoint, Function, InputRef, State, Tally,
    function::{
        AddInputKind, AudioBus, MixBus, MixNumber, OutputSlot, OutputSource, OverlayChannel,
        Stinger, StreamNumber, TitleFieldRef, TransitionButton,
    },
    preset::{Preset, ReferenceField},
    state::{InputKind, OutputId, OutputKind, Playback, TitleFieldKind, TransitionEffect},
    switcher::BusEffect,
    tally::TallyState,
};
use schemars::{JsonSchema, schema_for};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

/// `T`'s JSON Schema.
fn schema<T: JsonSchema>() -> Value {
    serde_json::to_value(schema_for!(T)).expect("schema as JSON")
}

/// The reasons `T`'s schema rejects `json`, empty when it accepts it.
fn violations<T: JsonSchema>(json: &Value) -> Vec<String> {
    let schema = schema::<T>();
    let validator = jsonschema::validator_for(&schema).expect("a valid schema");
    validator
        .iter_errors(json)
        .map(|error| error.to_string())
        .collect()
}

/// `value` serializes to JSON its type's schema accepts, and reads back to
/// the same JSON.
fn check<T: Serialize + DeserializeOwned + JsonSchema>(value: &T) {
    let json = serde_json::to_value(value).expect("serializes");
    let violations = violations::<T>(&json);
    assert!(
        violations.is_empty(),
        "{} rejects {json}:\n{}",
        std::any::type_name::<T>(),
        violations.join("\n")
    );
    let back: T = serde_json::from_value(json.clone()).expect("reads back");
    assert_eq!(serde_json::to_value(&back).expect("serializes again"), json);
}

/// Neither `T`'s schema nor deserialization accepts `json`.
fn rejects<T: DeserializeOwned + JsonSchema + Debug>(json: &Value) {
    assert!(
        !violations::<T>(json).is_empty(),
        "the {} schema accepts {json}",
        std::any::type_name::<T>()
    );
    let read = serde_json::from_value::<T>(json.clone());
    assert!(read.is_err(), "{json} deserializes to {read:?}");
}

/// The schema of a closed set lists exactly what its members serialize to.
fn lists_exactly<T: Serialize + DeserializeOwned + JsonSchema>(members: &[T]) {
    for member in members {
        check(member);
    }
    let listed = schema::<T>()["enum"].clone();
    assert_eq!(listed, json!(members), "{}", std::any::type_name::<T>());
}

/// Every state document the corpus holds.
fn corpus_states() -> Vec<(String, State)> {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut documents = Vec::new();
    let mut pending = vec![corpus];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("corpus directory") {
            let path = entry.expect("corpus entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "xml") {
                let text = fs::read_to_string(&path).expect("corpus document");
                let state = State::parse(&text).unwrap_or_else(|error| {
                    panic!("{} is not a state document: {error}", path.display())
                });
                documents.push((path.display().to_string(), state));
            }
        }
    }
    documents.sort_by(|a, b| a.0.cmp(&b.0));
    documents
}

#[test]
fn every_captured_state_document_matches_the_schema() {
    let states = corpus_states();
    assert!(
        states.len() > 20,
        "the corpus holds {} documents",
        states.len()
    );
    let mut previous = Tally::default();
    for (_, state) in &states {
        check(state);
        let tally = state.tally();
        check(&tally);
        for change in tally.changes(&previous) {
            check(&change);
        }
        previous = tally;
        for input in &state.inputs {
            check(&input.kind);
            check(&input.playback);
        }
    }
}

#[test]
fn a_project_file_matches_the_schema() {
    let preset = Preset::parse(
        r#"<XML>
  <Version>9</Version>
  <Input Type="4000" Key="source-1" OriginalTitle="STUDIO-PC (Feed 1)"
         PTZProvider="Example PTZ" PTZConnection="192.0.2.21"
         NDISourceName="STUDIO-PC (Feed 1)" />
  <Input Type="22" Key="virtual-wide" Title="Feed 1 Wide"
         VirtualInputKey="source-1" ShaderSource="source-1" />
  <Input Type="22" Key="virtual-close" Title="Feed 1 Close"
         VirtualInputKey="00000000-0000-0000-0000-000000000000"
         ShaderSource="source-1" />
</XML>"#,
    )
    .expect("a project file");
    check(&preset);
    let references: Vec<_> = preset
        .inputs
        .iter()
        .filter_map(|input| input.source_reference())
        .collect();
    assert_eq!(references.len(), 2);
    for reference in &references {
        check(reference);
    }
    check(&ReferenceField::VirtualInputKey);
    check(&ReferenceField::ShaderSource);
}

#[test]
fn values_parsed_from_text_match_their_schemas() {
    let function = Function::set_text_field(1, "Headline.Text", "Hi");
    check(&function);
    assert_eq!(
        serde_json::to_value(&function).unwrap(),
        json!(function.to_string())
    );
    for digits in ["", "0", "0120", "2222"] {
        check(&Tally::parse(digits).expect("tally digits"));
    }
    for fields in [
        "Input 4 1",
        "Overlay1 5 0",
        "FadeToBlack 1",
        "InputPlaying 2 1",
    ] {
        check(&Activator::parse(fields).expect("activator"));
    }
    for address in [
        "192.0.2.10",
        "192.0.2.10:9000",
        "[2001:db8::1]:8099",
        "vmix.example",
    ] {
        check(&address.parse::<Endpoint>().expect("endpoint"));
    }
    for state in [TallyState::Off, TallyState::Program, TallyState::Preview] {
        check(&state);
    }
}

#[test]
fn every_enumeration_matches_its_schema() {
    for kind in [
        InputKind::Ndi,
        InputKind::Virtual,
        InputKind::Colour,
        InputKind::Blank,
        InputKind::Gt,
        InputKind::Mix,
        InputKind::from("Stream"),
    ] {
        check(&kind);
    }
    for state in [
        Playback::Running,
        Playback::Paused,
        Playback::from("Stopped"),
    ] {
        check(&state);
    }
    for effect in [
        TransitionEffect::Fade,
        TransitionEffect::Merge,
        TransitionEffect::Wipe,
        TransitionEffect::CubeZoom,
        TransitionEffect::from("Slide"),
    ] {
        check(&effect);
    }
    for kind in [
        OutputKind::Output,
        OutputKind::Fullscreen,
        OutputKind::from("future"),
    ] {
        check(&kind);
    }
    for kind in [
        TitleFieldKind::Text,
        TitleFieldKind::Color,
        TitleFieldKind::Image,
    ] {
        check(&kind);
    }
    for effect in [
        BusEffect::Preview,
        BusEffect::Program,
        BusEffect::Transition,
        BusEffect::FadeToBlack,
    ] {
        check(&effect);
    }
    for kind in [
        AddInputKind::Video,
        AddInputKind::Image,
        AddInputKind::Photos,
        AddInputKind::Title,
        AddInputKind::VideoList,
        AddInputKind::Colour,
        AddInputKind::AudioFile,
        AddInputKind::Flash,
        AddInputKind::PowerPoint,
    ] {
        check(&kind);
    }
    for slot in [
        OutputSlot::Output2,
        OutputSlot::Output3,
        OutputSlot::Output4,
        OutputSlot::Fullscreen,
        OutputSlot::Fullscreen2,
    ] {
        check(&slot);
    }
    for input in [
        InputRef::from(3),
        InputRef::Key("6f3d2a10-1c4b-4d62-9a8e-0b1c2d3e4f50".to_owned()),
        InputRef::Title("Camera 1".to_owned()),
    ] {
        check(&input);
        check(&OutputSource::Input(input));
    }
    for source in [
        OutputSource::Output,
        OutputSource::Preview,
        OutputSource::MultiView,
        OutputSource::Replay,
        OutputSource::Mix(MixNumber::try_from(2).unwrap()),
        OutputSource::from("39"),
    ] {
        check(&source);
    }
    check(&OutputId::from(OutputSlot::Fullscreen2));
    for field in [
        TitleFieldRef::Name("Headline.Text".to_owned()),
        TitleFieldRef::Index(1),
    ] {
        check(&field);
    }
}

#[test]
fn mix_numbers_are_whole_numbers_from_one_to_sixty() {
    for number in [1, 2, 60] {
        let mix = MixNumber::try_from(number).unwrap();
        check(&mix);
        assert_eq!(serde_json::to_value(mix).unwrap(), json!(number));
    }
    assert_eq!(schema::<MixNumber>()["minimum"], json!(1));
    assert_eq!(schema::<MixNumber>()["maximum"], json!(60));
    rejects::<MixNumber>(&json!(61));
    rejects::<MixNumber>(&json!(u32::MAX));
}

#[test]
fn closed_sets_list_exactly_their_members() {
    lists_exactly(&AudioBus::ALL);
    lists_exactly(&MixBus::ALL);
    lists_exactly(&OverlayChannel::ALL);
    lists_exactly(&Stinger::ALL);
    lists_exactly(&StreamNumber::ALL);
    lists_exactly(&TransitionButton::ALL);
}

#[test]
fn schemas_reject_what_deserialization_rejects() {
    rejects::<AudioBus>(&json!("H"));
    rejects::<AudioBus>(&json!("M"));
    rejects::<MixBus>(&json!("Z"));
    rejects::<OverlayChannel>(&json!(0));
    rejects::<OverlayChannel>(&json!(9));
    rejects::<Stinger>(&json!(9));
    rejects::<MixNumber>(&json!(0));
    rejects::<InputRef>(&json!({ "number": 0 }));
    rejects::<InputKind>(&json!(1));
    rejects::<OutputSource>(&json!({ "other": 39 }));
    rejects::<OutputSource>(&json!("input"));
    rejects::<MixNumber>(&json!(-1));
    rejects::<MixNumber>(&json!("2"));
    rejects::<StreamNumber>(&json!(0));
    rejects::<StreamNumber>(&json!(4));
    rejects::<StreamNumber>(&json!("1"));
    rejects::<TransitionButton>(&json!(5));
    rejects::<Tally>(&json!("0123"));
    rejects::<Tally>(&json!(12));
}

#[test]
fn json_names_are_camel_case_and_durations_are_milliseconds() {
    let state = State::parse(
        r#"<vmix><version>29.0.0.47</version><inputs>
  <input key="a1" number="1" type="VideoList" title="Clips" state="Running"
         position="1500" duration="9007199254740993" loop="False">Clips</input>
</inputs><transitions><transition number="1" effect="Fade" duration="500"/></transitions>
<active>1</active><preview>1</preview><fadeToBlack>False</fadeToBlack></vmix>"#,
    )
    .expect("a state document");
    let json = serde_json::to_value(&state).expect("serializes");
    assert_eq!(json["fadeToBlack"], json!(false));
    assert_eq!(json["inputs"][0]["kind"], json!("VideoList"));
    assert_eq!(json["inputs"][0]["playback"], json!("Running"));
    assert_eq!(json["transitions"][0]["effect"], json!("Fade"));
    assert_eq!(json["inputs"][0]["position"], json!(1500));
    // Rust keeps the exact integer even above JavaScript's safe range.
    let duration_ms = 9_007_199_254_740_993_u64;
    assert_eq!(json["inputs"][0]["duration"], json!(duration_ms));
    assert_eq!(json["transitions"][0]["duration"], json!(500));
    assert_eq!(
        serde_json::to_value(OutputSource::Input(InputRef::from(3))).expect("serializes"),
        json!({ "input": { "number": 3 } })
    );
    assert_eq!(
        serde_json::to_value(AddInputKind::VideoList).expect("serializes"),
        json!("videoList")
    );
    let round_tripped: State = serde_json::from_value(json).expect("reads back");
    assert_eq!(
        round_tripped.inputs[0].duration,
        Some(Duration::from_millis(duration_ms))
    );
}

#[test]
fn absent_values_are_null_and_match_the_schema() {
    let state = State::parse(
        r#"<vmix><inputs><input key="a1" number="1" type="NDI" title="Camera 1" audiobusses="M" volume="loud">Camera 1</input></inputs><transitions><transition number="1" effect="Fade"/></transitions><outputs><output type="output" number="1" source="Output"/></outputs><audio><master volume="NaN"/><busA muted="maybe"/></audio></vmix>"#,
    )
    .expect("a state document");
    check(&state);
    let json = serde_json::to_value(&state).expect("serializes");
    assert_eq!(json["recording"], Value::Null);
    assert_eq!(json["inputs"][0].get("position"), Some(&Value::Null));
    assert_eq!(json["inputs"][0].get("duration"), Some(&Value::Null));
    assert_eq!(json["inputs"][0]["looping"], Value::Null);
    assert_eq!(json["inputs"][0]["audio"]["amplitude"], Value::Null);
    assert_eq!(json["transitions"][0].get("duration"), Some(&Value::Null));
    assert_eq!(json["outputs"][0].get("ndi"), Some(&Value::Null));
    assert_eq!(json["audio"]["master"]["amplitude"], Value::Null);
    assert_eq!(json["audio"]["buses"][0]["muted"], Value::Null);

    // The schema does not require an optional key, and deserialization
    // reads a missing one as `None`, durations included.
    let mut trimmed = json;
    for key in ["position", "duration", "looping"] {
        trimmed["inputs"][0]
            .as_object_mut()
            .expect("an input object")
            .remove(key);
    }
    trimmed["transitions"][0]
        .as_object_mut()
        .expect("a transition object")
        .remove("duration");
    trimmed["outputs"][0]
        .as_object_mut()
        .expect("an output object")
        .remove("ndi");
    assert!(violations::<State>(&trimmed).is_empty());
    let back: State = serde_json::from_value(trimmed).expect("reads back");
    assert_eq!(back, state);
}

#[test]
fn an_output_on_an_input_or_a_mix_matches_the_schema() {
    // The rows the transcript of `output-sources-20261207` shows. That
    // capture saved no `.xml` file with an output on an input or a mix, so
    // `every_captured_state_document_matches_the_schema` does not reach one.
    for (row, source) in [
        (
            r#"<output type="output" number="2" source="Input" inputNumber="1" />"#,
            json!({ "input": { "number": 1 } }),
        ),
        (
            r#"<output type="output" number="2" source="Mix" mix="1" />"#,
            json!({ "mix": 2 }),
        ),
        (
            r#"<output type="output" number="2" source="39" />"#,
            json!({ "other": "39" }),
        ),
        (
            r#"<output type="output" number="2" source="MultiView" />"#,
            json!("multiView"),
        ),
    ] {
        let state = State::parse(&format!("<vmix><outputs>{row}</outputs></vmix>"))
            .expect("a state document");
        check(&state);
        let json = serde_json::to_value(&state).expect("serializes");
        assert_eq!(json["outputs"][0]["source"], source, "{row}");
        assert_eq!(json["outputs"][0]["kind"], json!("output"), "{row}");
    }
}

#[test]
fn vocabularies_read_from_json_normalise_recognised_names() {
    let read = |json: Value| serde_json::from_value::<OutputSource>(json).expect("reads");
    assert_eq!(read(json!({ "other": "Preview" })), OutputSource::Preview);
    assert_eq!(read(json!({ "other": "replay" })), OutputSource::Replay);
    assert_eq!(read(json!("preview")), OutputSource::Preview);
    let kept = read(json!({ "other": "Input" }));
    assert_eq!(kept, OutputSource::from("Input"));
    assert_eq!(
        serde_json::to_value(&kept).unwrap(),
        json!({ "other": "Input" })
    );
    assert_eq!(
        serde_json::from_value::<InputKind>(json!("ndi")).unwrap(),
        InputKind::Ndi
    );
    assert_eq!(serde_json::to_value(InputKind::Ndi).unwrap(), json!("NDI"));
    let other: InputKind = serde_json::from_value(json!("stream")).unwrap();
    assert_eq!(serde_json::to_value(&other).unwrap(), json!("stream"));
    assert_eq!(
        serde_json::to_value(OutputId::from(OutputSlot::Output2)).unwrap(),
        json!({ "kind": "output", "number": 2 })
    );
}

#[cfg(feature = "sim")]
mod sim {
    use std::time::Duration;

    use grafton_vmix::sim::{
        BareCutTiming, ClockMode, Direction, EffectKind, FadeToBlackOnTiming, GtStingerPhase,
        History, ObservationDelay, OperatorAction, SimServer, UnconfiguredStreamingNotification,
        Variants,
    };
    use serde::Deserialize;
    use serde_json::json;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpStream,
    };

    use super::{check, violations};

    /// The records of a run on the manual clock: functions over TCP, console
    /// actions, and a scheduled action before and after it runs.
    #[tokio::test]
    async fn the_records_of_a_run_match_their_schemas() {
        let sim = SimServer::builder()
            .clock(ClockMode::Manual)
            .history(History::Full)
            .start()
            .await
            .expect("simulator");
        let mut stream =
            BufReader::new(TcpStream::connect(sim.local_addr()).await.expect("connect"));
        let mut line = String::new();
        stream.read_line(&mut line).await.expect("banner");
        for command in [
            "FUNCTION PreviewInput Input=2",
            "FUNCTION Fade Input=3&Duration=500",
            "FUNCTION CutDirect Input=4",
            "FUNCTION SetOutput2 Value=Input&Input=1",
            "XML",
        ] {
            stream
                .get_mut()
                .write_all(format!("{command}\r\n").as_bytes())
                .await
                .expect("command");
            line.clear();
            stream.read_line(&mut line).await.expect("reply");
            sim.advance(Duration::from_secs(1)).await;
        }
        for action in [
            OperatorAction::Preview { input: 5 },
            OperatorAction::Cut { input: 6 },
            OperatorAction::Transition {
                input: 7,
                duration: Duration::from_millis(250),
            },
            OperatorAction::Overlay {
                channel: 1,
                input: Some(8),
            },
            OperatorAction::Volume {
                input: 2,
                level: 50.0,
            },
            OperatorAction::Mute { input: 2, on: true },
            OperatorAction::AddColour,
            OperatorAction::Remove { input: 9 },
        ] {
            check(&action);
            sim.operate(action).await;
        }
        let id = sim
            .schedule(
                Duration::from_secs(60),
                OperatorAction::Preview { input: 3 },
            )
            .await;
        check(&id);
        let scheduled = sim.scheduled().await;
        assert_eq!(scheduled.len(), 1);
        check(&scheduled[0]);
        sim.advance(Duration::from_secs(60)).await;

        let exchanges = sim.transcript().await;
        assert!(
            exchanges
                .iter()
                .any(|exchange| exchange.direction == Direction::Received)
        );
        for exchange in &exchanges {
            check(exchange);
            check(&exchange.connection);
            check(&exchange.sequence);
            let json = serde_json::to_value(exchange).expect("serializes");
            assert_eq!(
                json["elapsed"].as_u64().map(u128::from),
                Some(exchange.elapsed.as_millis())
            );
        }
        let effects = sim.applied_effects().await;
        assert!(effects.iter().any(|effect| effect.schedule.is_some()));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect.kind, EffectKind::TransitionCompleted { .. }))
        );
        // The one effect with a field whose name has several words.
        let output = effects
            .iter()
            .find(|effect| matches!(effect.kind, EffectKind::Output { .. }))
            .expect("an output effect");
        assert_eq!(
            serde_json::to_value(&output.kind).expect("serializes"),
            json!({ "output": {
                "outputType": "output",
                "number": 2,
                "source": "Input",
                "input": 1,
                "mix": null
            } })
        );
        for effect in &effects {
            check(effect);
            check(&effect.origin);
            check(&effect.kind);
            let json = serde_json::to_value(effect).expect("serializes");
            assert_eq!(
                json["elapsed"].as_u64().map(u128::from),
                Some(effect.elapsed.as_millis())
            );
            if let Some(schedule) = effect.schedule {
                assert_eq!(json["schedule"]["offset"], json!(60_000));
                assert_eq!(schedule.offset, Duration::from_secs(60));
            }
        }
        let json = serde_json::to_value(scheduled[0]).expect("serializes");
        assert_eq!(json["schedule"]["offset"], json!(60_000));
        assert_eq!(json["schedule"]["id"], json!(id.get()));
        assert_eq!(json["action"], json!({ "preview": { "input": 3 } }));
        // Whole milliseconds, the sub-millisecond part dropped.
        let transition = OperatorAction::Transition {
            input: 2,
            duration: Duration::from_micros(2_999),
        };
        assert_eq!(
            serde_json::to_value(transition).expect("serializes"),
            json!({ "transition": { "input": 2, "duration": 2 } })
        );
    }

    #[test]
    fn started_transition_tally_settings_accept_omitted_options() {
        let mut json = json!({
            "bareCut": "standard",
            "fadeToBlackOn": "deferred",
            "unconfiguredStreaming": "stoppedAfterDelay"
        });
        assert!(violations::<Variants>(&json).is_empty());
        let variants = Variants::deserialize(&json).expect("older variant profile");
        assert_eq!(variants, Variants::default());

        json["startedTransitionTallies"] = json!({ "merge": true });
        assert!(violations::<Variants>(&json).is_empty());
        let variants = Variants::deserialize(&json).expect("partial variant profile");
        let tallies = variants.started_transition_tallies;
        assert_eq!(
            (tallies.fade, tallies.merge, tallies.zoom),
            (false, true, false)
        );
        check(&variants);
    }

    #[test]
    fn the_simulator_settings_match_their_schemas() {
        check(&Variants::default());
        for mode in [ClockMode::RealTime, ClockMode::Manual] {
            check(&mode);
        }
        for timing in [BareCutTiming::Standard, BareCutTiming::Late] {
            check(&timing);
        }
        for timing in [
            FadeToBlackOnTiming::Deferred,
            FadeToBlackOnTiming::Immediate,
        ] {
            check(&timing);
        }
        for notification in [
            UnconfiguredStreamingNotification::StoppedAfterDelay,
            UnconfiguredStreamingNotification::Silent,
        ] {
            check(&notification);
        }
        for delay in [
            ObservationDelay::Immediate,
            ObservationDelay::After(Duration::from_millis(40)),
            ObservationDelay::AfterNextFunction,
        ] {
            check(&delay);
        }
        for history in [History::Full, History::None] {
            check(&history);
        }
        assert_eq!(
            serde_json::to_value(ObservationDelay::After(Duration::from_millis(40)))
                .expect("serializes"),
            json!({ "after": 40 })
        );
        for phase in [
            GtStingerPhase::Started,
            GtStingerPhase::Playing,
            GtStingerPhase::Running,
            GtStingerPhase::OnAir,
            GtStingerPhase::Stopped,
        ] {
            check(&EffectKind::GtStinger { source: 2, phase });
        }
        check(&EffectKind::MixPreview { mix: 2, input: 4 });
        check(&EffectKind::MixProgram { mix: 2, input: 4 });
        check(&EffectKind::AddVirtual {
            input: 25,
            source: 23,
        });
        check(&Direction::Sent);
        check(&Direction::Received);
    }
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_access_matches_its_schema() {
    use grafton_vmix::mcp::Access;

    for (mode, spelling) in [
        (Access::ReadOnly, "readOnly"),
        (Access::Typed, "typed"),
        (Access::Full, "full"),
    ] {
        check(&mode);
        assert_eq!(serde_json::to_value(mode).unwrap(), spelling);
    }
}

#[cfg(feature = "client")]
#[test]
fn client_values_match_their_schemas() {
    use grafton_vmix::{Backoff, ConnectionId, ConnectionInfo, Subscription, gate::Disposition};

    let json = json!({
        "connection": 1,
        "local": "127.0.0.1:12345",
        "peer": "[::1]:8099",
        "endpoint": "[::1]:8099",
        "version": null
    });
    let info: ConnectionInfo = serde_json::from_value(json.clone()).unwrap();
    check(&info);
    check(&info.connection);
    assert_eq!(serde_json::to_value(info).unwrap(), json);
    rejects::<ConnectionId>(&json!(0));
    for (subscription, expected) in [
        (Subscription::Tally, "tally"),
        (Subscription::Activators, "activators"),
    ] {
        check(&subscription);
        assert_eq!(serde_json::to_value(subscription).unwrap(), expected);
    }
    for (disposition, expected) in [
        (Disposition::Unsent, "unsent"),
        (Disposition::Acknowledged, "acknowledged"),
        (Disposition::Rejected, "rejected"),
        (Disposition::OutcomeUnknown, "outcomeUnknown"),
    ] {
        check(&disposition);
        assert_eq!(serde_json::to_value(disposition).unwrap(), expected);
    }
    rejects::<Subscription>(&json!("xml"));
    rejects::<Disposition>(&json!("sent"));

    for (initial, max) in [(0, 0), (20, 10)] {
        let backoff: Backoff =
            serde_json::from_value(json!({"initial": initial, "max": max})).unwrap();
        assert_eq!(
            backoff,
            Backoff::new(Duration::from_millis(initial), Duration::from_millis(max))
        );
        check(&backoff);
    }
}

#[cfg(feature = "client")]
#[test]
fn the_event_stream_matches_its_schemas() {
    use std::{io, sync::Arc};

    use grafton_vmix::{
        ConnectError, ConnectionError, ConnectionId, ConnectionInfo, DisconnectReason, Event,
    };

    let endpoint: Endpoint = "192.0.2.10".parse().unwrap();
    let connect_errors = || {
        [
            ConnectError::Failed {
                endpoint: endpoint.clone(),
                source: io::Error::new(io::ErrorKind::ConnectionRefused, "refused by peer"),
            },
            ConnectError::TimedOut {
                endpoint: endpoint.clone(),
                timeout: Duration::from_millis(400),
            },
        ]
    };
    let connection_errors = || {
        [
            ConnectionError::WriteFailed(io::Error::new(io::ErrorKind::BrokenPipe, "broken")),
            ConnectionError::WriteTimedOut {
                timeout: Duration::from_millis(150),
            },
            ConnectionError::ReadFailed(io::Error::new(io::ErrorKind::ConnectionReset, "reset")),
            ConnectionError::ReplyTimedOut {
                timeout: Duration::from_millis(150),
            },
            ConnectionError::UnexpectedLine("NONSENSE".to_owned()),
            ConnectionError::TooLong,
            ConnectionError::NotUtf8,
            ConnectionError::TaskStopped,
        ]
    };
    let reasons = || {
        [
            DisconnectReason::Requested,
            DisconnectReason::Replaced,
            DisconnectReason::Closed,
        ]
        .into_iter()
        .chain(
            connection_errors()
                .into_iter()
                .map(|error| DisconnectReason::Failed(Arc::new(error))),
        )
    };
    for error in connect_errors() {
        check(&error);
    }
    for error in connection_errors() {
        check(&error);
    }
    for reason in reasons() {
        check(&reason);
    }

    let connection: ConnectionId = serde_json::from_value(json!(1)).unwrap();
    let info: ConnectionInfo = serde_json::from_value(json!({
        "connection": 1,
        "local": "127.0.0.1:12345",
        "peer": "192.0.2.10:8099",
        "endpoint": "192.0.2.10:8099",
        "version": "29.0.0.47"
    }))
    .unwrap();
    let mut events = vec![
        Event::Connected(info),
        Event::Tally {
            connection,
            ordinal: 4,
            tally: Tally::parse("012").unwrap(),
        },
        Event::Activator {
            connection,
            ordinal: 2,
            activator: Activator::parse("Input 4 1").unwrap(),
        },
        Event::Lagged { missed: 3 },
    ];
    events.extend(reasons().map(|reason| Event::Disconnected { connection, reason }));
    events.extend(connect_errors().into_iter().map(|error| Event::Retrying {
        attempt: 1,
        retry_in: Duration::from_millis(20),
        error: Arc::new(error),
    }));
    for event in &events {
        check(event);
    }

    // Unit variants are strings, data variants objects with one key, and
    // durations whole milliseconds.
    for (value, expected) in [
        (
            serde_json::to_value(Event::Lagged { missed: 3 }),
            json!({ "lagged": { "missed": 3 } }),
        ),
        (
            serde_json::to_value(Event::Retrying {
                attempt: 2,
                retry_in: Duration::from_micros(20_999),
                error: Arc::new(ConnectError::TimedOut {
                    endpoint: endpoint.clone(),
                    timeout: Duration::from_millis(400),
                }),
            }),
            json!({ "retrying": {
                "attempt": 2,
                "retryIn": 20,
                "error": { "timedOut": { "endpoint": "192.0.2.10:8099", "timeout": 400 } }
            } }),
        ),
        (
            serde_json::to_value(Event::Disconnected {
                connection,
                reason: DisconnectReason::Closed,
            }),
            json!({ "disconnected": { "connection": 1, "reason": "closed" } }),
        ),
        (
            serde_json::to_value(DisconnectReason::Failed(Arc::new(
                ConnectionError::ReplyTimedOut {
                    timeout: Duration::from_millis(150),
                },
            ))),
            json!({ "failed": { "replyTimedOut": { "timeout": 150 } } }),
        ),
        (
            serde_json::to_value(ConnectionError::NotUtf8),
            json!("notUtf8"),
        ),
        (
            serde_json::to_value(ConnectError::Failed {
                endpoint: endpoint.clone(),
                source: io::Error::new(io::ErrorKind::ConnectionRefused, "refused by peer"),
            }),
            json!({ "failed": {
                "endpoint": "192.0.2.10:8099",
                "source": { "kind": "connectionRefused", "message": "refused by peer" }
            } }),
        ),
    ] {
        assert_eq!(value.unwrap(), expected);
    }

    // An I/O error reads back with its kind and message.
    let json = json!({ "readFailed": { "kind": "connectionReset", "message": "reset by peer" } });
    let ConnectionError::ReadFailed(error) = serde_json::from_value(json).unwrap() else {
        panic!("a read failure");
    };
    assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
    assert_eq!(error.to_string(), "reset by peer");
    rejects::<ConnectionError>(&json!({ "readFailed": { "kind": "connectionReset" } }));
    rejects::<ConnectionError>(&json!({ "readFailed": "connectionReset" }));
    rejects::<Event>(&json!({ "lagged": 3 }));
    rejects::<DisconnectReason>(&json!("failed"));
}

#[cfg(feature = "sim")]
#[test]
fn simulator_faults_use_milliseconds_and_byte_arrays() {
    use grafton_vmix::sim::{AcceptFaults, Banner, Faults};

    let mut accept = AcceptFaults::default();
    accept.banner = Banner::Custom(vec![0, 255]);
    accept.banner_delay = Duration::from_millis(12);
    check(&accept);
    let json = serde_json::to_value(accept).unwrap();
    assert_eq!(json["banner"], json!({ "custom": [0, 255] }));
    assert_eq!(json["bannerDelay"], 12);
    for (banner, expected) in [
        (Banner::Standard, json!("standard")),
        (Banner::Omitted, json!("omitted")),
    ] {
        check(&banner);
        assert_eq!(serde_json::to_value(banner).unwrap(), expected);
    }

    let mut faults = Faults::default();
    faults.next_raw_replies.push_back(vec![0, 255]);
    faults.reply_delay = Duration::from_millis(12);
    faults.xml_delay = Duration::from_millis(34);
    check(&faults);
    let json = serde_json::to_value(faults).unwrap();
    assert_eq!(json["nextRawReplies"], json!([[0, 255]]));
    assert_eq!(json["replyDelay"], 12);
    assert_eq!(json["xmlDelay"], 34);
}

#[test]
fn bus_input_references_use_their_string_names() {
    for (input, name) in [
        (InputRef::Preview, "preview"),
        (InputRef::Program, "program"),
    ] {
        assert_eq!(serde_json::to_value(&input).unwrap(), json!(name));
        check(&input);
        check(&OutputSource::Input(input));
    }
}

#[cfg(feature = "sim")]
#[test]
fn operator_actions_and_their_effects_share_json_shapes() {
    use grafton_vmix::sim::{EffectKind, OperatorAction};

    for (action, effect, expected) in [
        (
            OperatorAction::Preview { input: 2 },
            EffectKind::Preview { input: 2 },
            json!({"preview": {"input": 2}}),
        ),
        (
            OperatorAction::Cut { input: 2 },
            EffectKind::Cut { input: 2 },
            json!({"cut": {"input": 2}}),
        ),
        (
            OperatorAction::Remove { input: 2 },
            EffectKind::Remove { input: 2 },
            json!({"remove": {"input": 2}}),
        ),
        (
            OperatorAction::Mute { input: 2, on: true },
            EffectKind::Mute { input: 2, on: true },
            json!({"mute": {"input": 2, "on": true}}),
        ),
    ] {
        check(&action);
        check(&effect);
        assert_eq!(serde_json::to_value(action).unwrap(), expected);
        assert_eq!(serde_json::to_value(effect).unwrap(), expected);
    }
    // Every toggle effect names its state `on`.
    for (effect, expected) in [
        (
            EffectKind::MasterMute { on: false },
            json!({"masterMute": {"on": false}}),
        ),
        (
            EffectKind::Solo { input: 2, on: true },
            json!({"solo": {"input": 2, "on": true}}),
        ),
        (
            EffectKind::SoloPfl { input: 2, on: true },
            json!({"soloPfl": {"input": 2, "on": true}}),
        ),
        (
            EffectKind::FadeToBlack { on: true },
            json!({"fadeToBlack": {"on": true}}),
        ),
    ] {
        check(&effect);
        assert_eq!(serde_json::to_value(effect).unwrap(), expected);
    }
}
