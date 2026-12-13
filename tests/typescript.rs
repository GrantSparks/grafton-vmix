//! The TypeScript types of the `ts-rs` feature describe the JSON the `serde`
//! feature writes. ts-rs reads serde's renames itself; what it cannot read is
//! a conversion (`try_from`/`into`, `with`), so each type serialized through
//! one states its TypeScript type, and these tests check each statement
//! against what serde writes. Millisecond fields use TypeScript numbers.
//! Other `u64` values follow the consumer's large-integer setting. Every
//! type exports with its dependencies.

// The whole crate is test code, so helpers may unwrap like the tests.
#![cfg(test)]

use std::{collections::BTreeSet, fs, path::PathBuf};

use grafton_vmix::{
    Activator, Endpoint, Function, InputRef, State, Tally,
    function::{
        AddInputKind, AudioBus, MixBus, MixNumber, OutputSlot, OutputSource, OverlayChannel,
        Stinger, StreamNumber, TitleFieldRef, TransitionButton,
    },
    preset::{Preset, SourceReference},
    state::{
        Input, InputKind, Output, OutputId, OutputKind, Playback, Transition, TransitionEffect,
    },
    switcher::BusEffect,
    tally::TallyChange,
};
use serde::Serialize;
use ts_rs::{Config, TS};

/// The TypeScript union of what `members` serialize to, such as `"A" | "B"`
/// or `1 | 2`.
fn union_of<T: Serialize>(members: &[T]) -> String {
    members
        .iter()
        .map(|member| serde_json::to_string(member).expect("serializes"))
        .collect::<Vec<_>>()
        .join(" | ")
}

#[test]
fn types_serialized_through_a_conversion_state_their_json() {
    let cfg = Config::new();
    assert_eq!(AudioBus::inline(&cfg), union_of(&AudioBus::ALL));
    assert_eq!(MixBus::inline(&cfg), union_of(&MixBus::ALL));
    assert_eq!(OverlayChannel::inline(&cfg), union_of(&OverlayChannel::ALL));
    assert_eq!(Stinger::inline(&cfg), union_of(&Stinger::ALL));
    assert_eq!(StreamNumber::inline(&cfg), "1 | 2 | 3");
    assert_eq!(MixNumber::inline(&cfg), "number");
    assert_eq!(
        TransitionButton::inline(&cfg),
        union_of(&TransitionButton::ALL)
    );
    for string in [
        Tally::inline(&cfg),
        Activator::inline(&cfg),
        Endpoint::inline(&cfg),
        Function::inline(&cfg),
        InputKind::inline(&cfg),
        Playback::inline(&cfg),
        TransitionEffect::inline(&cfg),
        OutputKind::inline(&cfg),
    ] {
        assert_eq!(string, "string");
    }
}

#[test]
fn output_sources_declare_their_json_with_other_as_text() {
    let cfg = Config::new();
    let source = OutputSource::inline(&cfg);
    for member in [
        "\"output\"",
        "\"preview\"",
        "\"multiView\"",
        "\"replay\"",
        "{ \"input\": InputRef }",
        "{ \"mix\": MixNumber }",
        "{ \"other\": string }",
    ] {
        assert!(source.contains(member), "{member} in {source}");
    }
    assert_eq!(OutputSource::name(&cfg), "OutputSource");
    let id = OutputId::decl(&cfg);
    assert!(id.contains("kind: OutputKind"), "{id}");
    assert!(id.contains("number: number"), "{id}");
    let output = Output::decl(&cfg);
    assert!(output.contains("source: OutputSource | null"), "{output}");
    assert!(output.contains("kind: OutputKind | null"), "{output}");
}

#[test]
fn durations_are_numbers_under_any_large_integer_setting() {
    for cfg in [
        Config::new(),
        Config::new().with_large_int("bigint"),
        Config::new().with_large_int("number"),
    ] {
        let input = Input::decl(&cfg);
        assert!(input.contains("position: number | null,"), "{input}");
        assert!(input.contains("duration: number | null,"), "{input}");
        let transition = Transition::decl(&cfg);
        assert!(
            transition.contains("duration: number | null,"),
            "{transition}"
        );

        #[cfg(feature = "sim")]
        {
            use grafton_vmix::sim::{
                AppliedEffect, Exchange, ObservationDelay, OperatorAction, Schedule,
                ScheduledOperatorAction,
            };
            for (declaration, field) in [
                (AppliedEffect::decl(&cfg), "elapsed: number,"),
                (Exchange::decl(&cfg), "elapsed: number,"),
                (ScheduledOperatorAction::decl(&cfg), "schedule: Schedule,"),
                (Schedule::decl(&cfg), "offset: number,"),
                (OperatorAction::decl(&cfg), "duration: number"),
                (ObservationDelay::decl(&cfg), ": number"),
            ] {
                assert!(declaration.contains(field), "{declaration}");
            }
        }
    }
}

#[cfg(feature = "sim")]
#[test]
fn simulator_identifiers_follow_the_large_integer_setting() {
    use grafton_vmix::sim::{ScheduleId, Sequence, SimConnectionId};

    for large_int in ["bigint", "number"] {
        let cfg = Config::new().with_large_int(large_int);
        assert_eq!(SimConnectionId::inline(&cfg), large_int);
        assert_eq!(ScheduleId::inline(&cfg), large_int);
        assert_eq!(Sequence::inline(&cfg), large_int);
    }
}

#[cfg(feature = "sim")]
#[test]
fn simulator_profiles_accept_omitted_tally_options() {
    use grafton_vmix::sim::{StartedTransitionTallies, Variants};

    let config = Config::new();
    let declarations = StartedTransitionTallies::decl(&config);
    for property in ["fade", "merge", "zoom"] {
        assert!(declarations.contains(&format!("{property}?: boolean")));
    }
    assert!(
        Variants::decl(&config).contains("startedTransitionTallies?: StartedTransitionTallies")
    );
}

/// A fresh directory for one export.
fn export_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grafton-vmix-typescript-{}-{name}",
        std::process::id()
    ));
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("clear the export directory");
    }
    dir
}

/// Export every public serialized type, with its dependencies, into `dir`
/// and return the file names written.
fn export_all(cfg: &Config) -> BTreeSet<String> {
    State::export_all(cfg).expect("State");
    Preset::export_all(cfg).expect("Preset");
    SourceReference::export_all(cfg).expect("SourceReference");
    Tally::export_all(cfg).expect("Tally");
    TallyChange::export_all(cfg).expect("TallyChange");
    Activator::export_all(cfg).expect("Activator");
    Endpoint::export_all(cfg).expect("Endpoint");
    Function::export_all(cfg).expect("Function");
    InputKind::export_all(cfg).expect("InputKind");
    Playback::export_all(cfg).expect("Playback");
    TransitionEffect::export_all(cfg).expect("TransitionEffect");
    OutputKind::export_all(cfg).expect("OutputKind");
    OutputId::export_all(cfg).expect("OutputId");
    BusEffect::export_all(cfg).expect("BusEffect");
    InputRef::export_all(cfg).expect("InputRef");
    AddInputKind::export_all(cfg).expect("AddInputKind");
    OutputSlot::export_all(cfg).expect("OutputSlot");
    OutputSource::export_all(cfg).expect("OutputSource");
    AudioBus::export_all(cfg).expect("AudioBus");
    MixBus::export_all(cfg).expect("MixBus");
    OverlayChannel::export_all(cfg).expect("OverlayChannel");
    Stinger::export_all(cfg).expect("Stinger");
    StreamNumber::export_all(cfg).expect("StreamNumber");
    MixNumber::export_all(cfg).expect("MixNumber");
    TransitionButton::export_all(cfg).expect("TransitionButton");
    TitleFieldRef::export_all(cfg).expect("TitleFieldRef");
    #[cfg(feature = "mcp")]
    grafton_vmix::mcp::Access::export_all(cfg).expect("Access");
    #[cfg(feature = "client")]
    {
        use grafton_vmix::{Backoff, ConnectionInfo, Event, Subscription, gate::Disposition};
        ConnectionInfo::export_all(cfg).expect("ConnectionInfo");
        Subscription::export_all(cfg).expect("Subscription");
        Backoff::export_all(cfg).expect("Backoff");
        Disposition::export_all(cfg).expect("Disposition");
        Event::export_all(cfg).expect("Event");
    }
    #[cfg(feature = "sim")]
    {
        use grafton_vmix::sim::{
            AcceptFaults, AppliedEffect, ClockMode, Exchange, Faults, History, ObservationDelay,
            ScheduledOperatorAction, Variants,
        };
        Faults::export_all(cfg).expect("Faults");
        AcceptFaults::export_all(cfg).expect("AcceptFaults");
        AppliedEffect::export_all(cfg).expect("AppliedEffect");
        Exchange::export_all(cfg).expect("Exchange");
        ScheduledOperatorAction::export_all(cfg).expect("ScheduledOperatorAction");
        Variants::export_all(cfg).expect("Variants");
        ClockMode::export_all(cfg).expect("ClockMode");
        ObservationDelay::export_all(cfg).expect("ObservationDelay");
        History::export_all(cfg).expect("History");
    }
    fs::read_dir(cfg.out_dir())
        .expect("exported files")
        .map(|entry| {
            entry
                .expect("exported file")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[test]
fn every_type_exports_and_no_u64_escapes_the_setting() {
    let dir = export_dir("number");
    let cfg = Config::new().with_out_dir(&dir).with_large_int("number");
    let files = export_all(&cfg);
    for expected in [
        "State.ts",
        "Function.ts",
        "Input.ts",
        "InputAudio.ts",
        "Playback.ts",
        "TransitionEffect.ts",
        "OutputKind.ts",
        "OutputId.ts",
        "OutputSource.ts",
        "Audio.ts",
        "Master.ts",
        "Bus.ts",
        "Mix.ts",
        "Preset.ts",
        "PresetInput.ts",
        "ReferenceField.ts",
        "TallyState.ts",
        "MixBus.ts",
        "StreamNumber.ts",
        "MixNumber.ts",
        "TitleFieldRef.ts",
    ] {
        assert!(
            files.contains(expected),
            "{expected} was not exported: {files:?}"
        );
    }
    #[cfg(feature = "mcp")]
    assert!(files.contains("Access.ts"));
    #[cfg(feature = "client")]
    for expected in [
        "ConnectionInfo.ts",
        "ConnectionId.ts",
        "Subscription.ts",
        "Backoff.ts",
        "Disposition.ts",
        "Event.ts",
        "DisconnectReason.ts",
        "ConnectError.ts",
        "ConnectionError.ts",
    ] {
        assert!(
            files.contains(expected),
            "{expected} was not exported: {files:?}"
        );
    }
    #[cfg(feature = "sim")]
    for expected in [
        "AppliedEffect.ts",
        "EffectKind.ts",
        "SimConnectionId.ts",
        "AcceptFaults.ts",
        "Banner.ts",
        "Faults.ts",
        "Schedule.ts",
        "StartedTransitionTallies.ts",
    ] {
        assert!(
            files.contains(expected),
            "{expected} was not exported: {files:?}"
        );
    }
    for file in &files {
        let text = fs::read_to_string(dir.join(file)).expect("exported file");
        assert!(
            !text.contains("bigint"),
            "{file} ignores the setting:\n{text}"
        );
    }
    fs::remove_dir_all(&dir).expect("remove the export directory");
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_access_uses_the_json_spelling() {
    use grafton_vmix::mcp::Access;
    assert_eq!(
        Access::inline(&Config::new()),
        r#""readOnly" | "typed" | "full""#
    );
}

#[cfg(feature = "client")]
#[test]
fn client_value_declarations_describe_the_json_fields() {
    use grafton_vmix::{Backoff, ConnectionId, ConnectionInfo, Subscription, gate::Disposition};
    for large_int in ["bigint", "number"] {
        let cfg = Config::new().with_large_int(large_int);
        assert_eq!(ConnectionId::inline(&cfg), large_int);
        assert_eq!(Backoff::inline(&cfg), "{ initial: number, max: number, }");
        let info = ConnectionInfo::decl(&cfg);
        for field in [
            "connection: ConnectionId",
            "local: string",
            "peer: string",
            "endpoint: Endpoint",
            "version: string | null",
        ] {
            assert!(info.contains(field), "{info}");
        }
        assert_eq!(
            Subscription::inline(&cfg),
            union_of(&[Subscription::Tally, Subscription::Activators])
        );
        assert_eq!(
            Disposition::inline(&cfg),
            union_of(&[
                Disposition::Unsent,
                Disposition::Acknowledged,
                Disposition::Rejected,
                Disposition::OutcomeUnknown
            ])
        );
    }
}

/// A TypeScript type without its comments and whitespace.
#[cfg(feature = "client")]
fn bare(declaration: &str) -> String {
    let mut text = declaration.to_owned();
    while let Some(start) = text.find("/**") {
        let end = text[start..]
            .find("*/")
            .map_or(text.len(), |end| start + end + 2);
        text.replace_range(start..end, "");
    }
    text.split_whitespace().collect()
}

#[cfg(feature = "client")]
#[test]
fn event_declarations_describe_the_json() {
    use grafton_vmix::{ConnectError, ConnectionError, DisconnectReason, Event};

    let io_error = "{kind:string,message:string}";
    for large_int in ["bigint", "number"] {
        let cfg = Config::new().with_large_int(large_int);
        let event = r#"{"connected":ConnectionInfo}
            |{"disconnected":{connection:ConnectionId,reason:DisconnectReason,}}
            |{"retrying":{attempt:number,retryIn:number,error:ConnectError,}}
            |{"tally":{connection:ConnectionId,ordinal:u64,tally:Tally,}}
            |{"activator":{connection:ConnectionId,ordinal:u64,activator:Activator,}}
            |{"lagged":{missed:u64,}}"#;
        assert_eq!(
            bare(&Event::inline(&cfg)),
            bare(event).replace("u64", large_int)
        );
        assert_eq!(
            bare(&DisconnectReason::inline(&cfg)),
            r#""requested"|"replaced"|"closed"|{"failed":ConnectionError}"#
        );
        let connect = r#"{"failed":{endpoint:Endpoint,source:IO,}}
            |{"timedOut":{endpoint:Endpoint,timeout:number,}}"#;
        assert_eq!(
            bare(&ConnectError::inline(&cfg)),
            bare(connect).replace("IO", io_error)
        );
        let connection = r#"{"writeFailed":IO}|{"writeTimedOut":{timeout:number,}}
            |{"readFailed":IO}|{"replyTimedOut":{timeout:number,}}
            |{"unexpectedLine":string}|"tooLong"|"notUtf8"|"taskStopped""#;
        assert_eq!(
            bare(&ConnectionError::inline(&cfg)),
            bare(connection).replace("IO", io_error)
        );
    }
}

#[cfg(feature = "sim")]
#[test]
fn fault_declarations_describe_wire_bytes_and_delays() {
    use grafton_vmix::sim::{AcceptFaults, Banner, Faults};
    let cfg = Config::new().with_large_int("bigint");
    let accept = AcceptFaults::decl(&cfg);
    for field in ["banner: Banner", "bannerDelay: number"] {
        assert!(accept.contains(field), "{accept}");
    }
    assert_eq!(
        Banner::inline(&cfg),
        r#""standard" | { "custom": Array<number> } | "omitted""#
    );
    let faults = Faults::decl(&cfg);
    for field in [
        "nextRawReplies: Array<Array<number>>",
        "replyDelay: number",
        "xmlDelay: number",
    ] {
        assert!(faults.contains(field), "{faults}");
    }
}
