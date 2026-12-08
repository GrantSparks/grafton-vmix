//! Every public type the `serde` feature serializes is also described by the
//! `schemars` and `ts-rs` features, so a consumer that exports a type's JSON
//! Schema or TypeScript never finds one of its fields undescribed.
//!
//! The scan reads the source: each `derive(serde::Serialize,
//! serde::Deserialize)` must sit in the same attribute block as a
//! `derive(schemars::JsonSchema)` and a `derive(ts_rs::TS)`. The feature tests
//! (tests/json_schema.rs, tests/typescript.rs) check what those derives say.

// The whole crate is test code, so helpers may unwrap like the tests.
#![cfg(test)]

use std::{
    fs,
    path::{Path, PathBuf},
};

const SERDE: &str = "derive(serde::Serialize, serde::Deserialize)";
const DESCRIPTIONS: [&str; 2] = ["derive(schemars::JsonSchema)", "derive(ts_rs::TS)"];

/// Every `.rs` file under `dir`.
fn sources(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(sources(&path));
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    files
}

/// The doc comments and attributes of the item that line `at` belongs to:
/// back to the blank line or item end before it, and on to its `struct` or
/// `enum` line.
fn attributes(lines: &[&str], at: usize) -> String {
    let ends_item = |line: &str| {
        let line = line.trim();
        line.is_empty() || line == "}" || line.ends_with(';')
    };
    let is_item = |line: &str| {
        let line = line.trim_start();
        ["pub ", "pub(", "struct ", "enum "]
            .iter()
            .any(|start| line.starts_with(start))
    };
    let start = (0..at)
        .rev()
        .find(|&index| ends_item(lines[index]))
        .map_or(0, |index| index + 1);
    let end = (at..lines.len())
        .find(|&index| is_item(lines[index]))
        .unwrap_or(lines.len());
    lines[start..end].join("\n")
}

/// The public types that are not values with a JSON representation.
const NO_JSON: &[(&str, &str)] = &[
    ("Client", "owns a live client connection"),
    (
        "ClientBuilder",
        "configures a client and its runtime resources",
    ),
    ("Events", "receives live client events"),
    ("SimServer", "owns a listener and simulator tasks"),
    (
        "SimBuilder",
        "configures a simulator, including a caller hook",
    ),
    ("Hold", "owns the release of a withheld reply"),
    ("FnGate", "owns caller-supplied code"),
    ("Document", "builds a simulator XML document"),
    ("ActivatorError", "an activator parse failure"),
    ("CommandError", "a command validation failure"),
    ("ConnectError", "a connection attempt failure"),
    ("ConnectionError", "an I/O task failure"),
    ("DocumentError", "a simulator document refusal"),
    ("EndpointError", "an endpoint parse or validation failure"),
    ("Error", "a client operation failure"),
    ("OutOfRangeError", "a numbered family validation failure"),
    ("PresetError", "a preset document failure"),
    ("StartError", "a simulator startup failure"),
    ("StateError", "a state document failure"),
    ("StructureError", "a state document structural conflict"),
    ("TallyError", "a tally parse failure"),
    ("UnknownBusError", "a bus selector validation failure"),
    ("WaitError", "a simulator wait failure"),
    ("XmlError", "an XML document failure"),
    ("Event", "can carry a disconnect reason or connection error"),
    ("DisconnectReason", "can carry an I/O error"),
    (
        "Delivery",
        "can carry a disconnect reason or a caller-defined refusal",
    ),
    ("Unsent", "can carry a caller-defined refusal"),
];

/// Public structs and enums retain their own attributes for the convention checks.
fn public_type(line: &str) -> Option<&str> {
    line.trim_start()
        .strip_prefix("pub struct ")
        .or_else(|| line.trim_start().strip_prefix("pub enum "))
        .and_then(|item| {
            item.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .next()
        })
}

#[test]
fn every_public_value_has_json_schema_and_typescript() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut exceptions = std::collections::BTreeSet::new();
    let mut serialized = 0;
    for file in sources(&src) {
        let text = fs::read_to_string(&file).unwrap();
        let lines: Vec<_> = text.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let Some(name) = public_type(line) else {
                continue;
            };
            let block = attributes(&lines, index);
            if NO_JSON.iter().any(|(exception, _)| *exception == name) {
                assert!(!block.contains(SERDE), "{name} now has JSON");
                exceptions.insert(name.to_owned());
                continue;
            }
            assert!(block.contains(SERDE), "{name} lacks serde");
            for description in DESCRIPTIONS {
                assert!(block.contains(description), "{name} lacks {description}");
            }
            serialized += 1;
        }
    }
    assert!(serialized > 0, "the scan found no values");
    for (exception, reason) in NO_JSON {
        assert!(
            exceptions.contains(*exception),
            "stale exception {exception}: {reason}"
        );
    }
}

#[test]
fn public_errors_have_consistent_names_and_are_extensible() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut errors = 0;
    for file in sources(&src) {
        let text = fs::read_to_string(&file).unwrap();
        let lines: Vec<_> = text.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let line = line.trim_start();
            if let Some(name) = public_type(line) {
                let block = attributes(&lines, index);
                if !block.contains("thiserror::Error") {
                    continue;
                }
                assert!(name.ends_with("Error"), "{name}");
                assert!(block.contains("#[non_exhaustive]"), "{name}");
                errors += 1;
            }
            // DisconnectReason describes a disconnect, including an intentional one.
            if let Some(item) = line.strip_prefix("impl std::error::Error for ") {
                let name = item.split_whitespace().next().unwrap();
                assert!(
                    name.ends_with("Error") || name == "DisconnectReason",
                    "{name}"
                );
            }
        }
    }
    assert!(errors > 0);
}

#[cfg(feature = "client")]
#[test]
fn deliveries_and_client_errors_agree_on_disposition() {
    use grafton_vmix::DisconnectReason;
    use grafton_vmix::gate::{Delivery, Unsent};

    for delivery in [
        Delivery::Unsent(Unsent::NotConnected),
        Delivery::Unsent(Unsent::ConnectionEnded),
        Delivery::Rejected("invalid input".into()),
        Delivery::Unknown(DisconnectReason::Closed),
    ] {
        let disposition = delivery.disposition();
        assert_eq!(
            delivery.into_result().unwrap_err().disposition(),
            Some(disposition)
        );
    }
    assert_eq!(
        Delivery::Acknowledged("Completed".into())
            .into_result()
            .unwrap(),
        "Completed"
    );
}

#[test]
fn wire_text_types_share_conversions_and_round_trip() {
    use grafton_vmix::{Activator, Endpoint, Function, Tally};
    use std::{fmt, str::FromStr};

    fn wire_text<T, E>(value: T)
    where
        T: fmt::Display
            + fmt::Debug
            + PartialEq
            + FromStr<Err = E>
            + for<'a> TryFrom<&'a str, Error = E>
            + TryFrom<String, Error = E>
            + Into<String>,
        E: fmt::Debug,
    {
        let text = value.to_string();
        assert_eq!(text.parse::<T>().unwrap(), value);
        assert_eq!(T::try_from(text.as_str()).unwrap(), value);
        assert_eq!(T::try_from(text.clone()).unwrap(), value);
        assert_eq!(value.into(), text);
    }

    wire_text(Tally::parse("012").unwrap());
    wire_text(Activator::parse("InputVolume 1 0.0625").unwrap());
    wire_text(Endpoint::parse("[::1]:8100").unwrap());
    wire_text(Function::parse("SetText Input=1&SelectedName=Headline.Text&Value=Hi").unwrap());
}

#[test]
fn function_parameters_preserve_order_and_compare_decoded_text() {
    use grafton_vmix::Function;
    use grafton_vmix::function::CommandError;

    let typed = Function::set_text_field(1, "Headline.Text", "Hi");
    assert_eq!(
        "SetText Input=1&SelectedName=Headline.Text&Value=Hi".parse(),
        Ok(typed)
    );
    let parsed = Function::parse("Test V+1=Hello+world%2b&K=a=b&K=").unwrap();
    assert_eq!(
        parsed.params().collect::<Vec<_>>(),
        [("V 1", "Hello world+"), ("K", "a=b"), ("K", "")]
    );
    assert_eq!(parsed.query(), "V%201=Hello%20world%2B&K=a%3Db&K=");
    for parameter in ["V=%", "V=%0", "V=%qq", "V=%C3", "%FF=v"] {
        assert_eq!(
            Function::parse(&format!("Test {parameter}")),
            Err(CommandError::InvalidEscape)
        );
    }
    assert_eq!(Function::parse("Test V"), Err(CommandError::MissingEquals));
}

#[cfg(any(feature = "client", feature = "sim"))]
#[test]
fn identifiers_share_number_display_and_ordering_conventions() {
    fn identifier<T: Copy + Ord + std::hash::Hash + std::fmt::Display>(get: fn(T) -> u64) {
        let _ = get;
    }

    #[cfg(feature = "client")]
    identifier(grafton_vmix::ConnectionId::get);
    #[cfg(feature = "sim")]
    {
        use grafton_vmix::sim::{ScheduleId, Sequence, SimConnectionId};
        identifier(SimConnectionId::get);
        identifier(Sequence::get);
        identifier(ScheduleId::get);
    }
}

#[test]
fn state_and_preset_share_key_identity_and_can_be_built_directly() {
    use grafton_vmix::{
        State,
        preset::{Preset, PresetInput},
        state::Input,
    };
    let mut state = State::default();
    let mut preset = Preset::default();
    for key in ["ab12-cd", "4d08c3c4-dfd4-49db-9cf0-6712760c87f8", ""] {
        let mut input = Input::default();
        input.key = key.into();
        state.inputs.push(input);
        let mut input = PresetInput::default();
        input.key = key.into();
        preset.inputs.push(input);
    }
    for (query, expected) in [
        ("AB12-CD", Some("ab12-cd")),
        (
            "{4D08C3C4-DFD4-49DB-9CF0-6712760C87F8}",
            Some("4d08c3c4-dfd4-49db-9cf0-6712760c87f8"),
        ),
        ("", None),
    ] {
        assert_eq!(
            state.input_by_key(query).map(|input| input.key.as_str()),
            expected
        );
        assert_eq!(
            preset.input_by_key(query).map(|input| input.key.as_str()),
            expected
        );
    }
    let mut duplicate = PresetInput::default();
    duplicate.key = "4D08C3C4DFD449DB9CF06712760C87F8".into();
    preset.inputs.push(duplicate);
    assert_eq!(
        preset.duplicate_keys(),
        [("4d08c3c4-dfd4-49db-9cf0-6712760c87f8", 2)]
    );
}

#[test]
fn addressed_inputs_and_replay_selectors_are_sent_as_supplied() {
    use grafton_vmix::{Function, InputRef, State};

    let state = State::parse(r#"<vmix><inputs><input number="1" /><input number="2" /></inputs><active>1</active><preview>2</preview></vmix>"#).unwrap();
    assert_eq!(state.find_input(&InputRef::Preview), state.preview_input());
    assert_eq!(state.find_input(&InputRef::Program), state.program_input());
    assert_eq!(
        Function::set_volume(InputRef::Preview, 50).to_string(),
        "SetVolume Input=0&Value=50"
    );
    assert_eq!(
        Function::set_volume(InputRef::Program, 50).to_string(),
        "SetVolume Input=%2D1&Value=50"
    );
    assert_eq!(
        Function::replay_play_event(5000).to_string(),
        "ReplayPlayEvent Value=5000"
    );
    assert_eq!(
        Function::replay_copy_last_event(25).to_string(),
        "ReplayCopyLastEvent Value=25"
    );
    assert_eq!(
        Function::replay_copy_selected_event(25).to_string(),
        "ReplayCopySelectedEvent Value=25"
    );
}
