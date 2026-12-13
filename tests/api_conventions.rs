//! Source conventions for every feature configuration, plus compile-time and
//! round-trip checks for the public conversions.

#![cfg(test)]

use std::{collections::BTreeSet, fs, path::Path};
use syn::{Attribute, Item, Meta, Token, Type, Visibility, punctuated::Punctuated};

/// The public types that are not values with a JSON representation.
const NO_JSON: &[(&str, &str)] = &[
    ("Client", "owns a live client connection"),
    ("VmixServer", "serves MCP requests using a live client"),
    (
        "ClientBuilder",
        "configures a client and its runtime resources",
    ),
    ("Events", "receives live client events"),
    ("SimServer", "owns a listener and simulator tasks"),
    (
        "SimServerBuilder",
        "configures a simulator, including a caller hook",
    ),
    ("Hold", "owns the release of a withheld reply"),
    ("FnGate", "owns caller-supplied code"),
    ("Document", "builds a simulator XML document"),
    (
        "Unrecognised",
        "appears only inside a vocabulary or OutputSource, whose JSON carries its text",
    ),
    ("Selection", "builds a Function, which has a JSON form"),
    ("Take", "builds a Function, which has a JSON form"),
    ("EffectTake", "builds a Function, which has a JSON form"),
    ("ActivatorError", "an activator parse failure"),
    ("SwitcherError", "an MCP switcher configuration failure"),
    ("FunctionError", "a function text validation failure"),
    ("ArgumentError", "a client argument validation failure"),
    ("DocumentError", "a simulator document refusal"),
    ("EndpointError", "an endpoint parse or validation failure"),
    ("Error", "a client operation failure"),
    (
        "OutOfRangeError",
        "a closed selector family validation failure",
    ),
    ("PresetError", "a preset document failure"),
    ("StartError", "a simulator startup failure"),
    ("StateError", "a state document failure"),
    (
        "StructureError",
        "a structural conflict in a state or preset document",
    ),
    ("TallyError", "a tally parse failure"),
    ("WaitError", "a simulator wait failure"),
    ("XmlError", "an XML document failure"),
    ("Delivery", "can carry a caller-defined refusal"),
    ("Unsent", "can carry a caller-defined refusal"),
];

/// Public types that are intentionally exhaustive.
const CLOSED: &[(&str, &str)] = &[
    ("AudioBus", "lettered auxiliary buses A through G"),
    ("MixBus", "the master bus and lettered buses A through G"),
    (
        "OverlayChannel",
        "the eight channels the function family addresses",
    ),
    ("Stinger", "the eight stinger positions"),
    ("TransitionButton", "the four function-addressable buttons"),
    (
        "StreamNumber",
        "the three independently controllable streams",
    ),
    ("InputRef", "number, key, title or main bus selector"),
    ("TitleFieldRef", "name or index selector"),
    (
        "OutputId",
        "the type and number that identify an output row",
    ),
    ("TallyState", "the three wire digits"),
    ("TallyChange", "a complete tally change"),
    ("Direction", "the two directions of a TCP exchange"),
    ("Delivery", "every possible command outcome"),
    ("Disposition", "every possible command disposition"),
    ("Unsent", "every way a gated send can end before writing"),
];

struct PublicType {
    name: String,
    derives: BTreeSet<String>,
    non_exhaustive: bool,
    needs_non_exhaustive: bool,
}

#[derive(Default)]
struct Api {
    types: Vec<PublicType>,
    error_impls: BTreeSet<String>,
}

impl Api {
    fn read() -> Self {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut api = Self::default();
        api.read_directory(&src);
        api
    }

    fn read_directory(&mut self, dir: &Path) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                self.read_directory(&path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let text = fs::read_to_string(&path).unwrap();
                let file = syn::parse_file(&text)
                    .unwrap_or_else(|error| panic!("cannot parse {}: {error}", path.display()));
                self.scan(&file.items);
            }
        }
    }

    fn scan(&mut self, items: &[Item]) {
        for item in items {
            match item {
                Item::Struct(item) if matches!(item.vis, Visibility::Public(_)) => {
                    let public_field = item
                        .fields
                        .iter()
                        .any(|field| matches!(field.vis, Visibility::Public(_)));
                    self.public_type(item.ident.to_string(), &item.attrs, public_field);
                }
                Item::Enum(item) if matches!(item.vis, Visibility::Public(_)) => {
                    self.public_type(item.ident.to_string(), &item.attrs, true);
                }
                Item::Impl(item) => {
                    if let Some((path, _)) = &item.trait_
                        && path
                            .segments
                            .last()
                            .is_some_and(|segment| segment.ident == "Error")
                        && let Type::Path(value) = item.self_ty.as_ref()
                        && let Some(segment) = value.path.segments.last()
                    {
                        self.error_impls.insert(segment.ident.to_string());
                    }
                }
                Item::Mod(module) => {
                    if let Some((_, items)) = &module.content {
                        self.scan(items);
                    }
                }
                _ => {}
            }
        }
    }

    fn public_type(&mut self, name: String, attributes: &[Attribute], needs_non_exhaustive: bool) {
        let mut derives = BTreeSet::new();
        for attr in attributes {
            collect_derives(&attr.meta, &mut derives);
            assert!(!attr.path().is_ident("deprecated"), "{name} is deprecated");
        }
        self.types.push(PublicType {
            name,
            derives,
            non_exhaustive: attributes
                .iter()
                .any(|attr| attr.path().is_ident("non_exhaustive")),
            needs_non_exhaustive,
        });
    }
}

fn collect_derives(meta: &Meta, derives: &mut BTreeSet<String>) {
    let Meta::List(list) = meta else { return };
    if list.path.is_ident("cfg_attr") {
        let items = list
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .unwrap();
        for item in items.iter().skip(1) {
            collect_derives(item, derives);
        }
    } else if list.path.is_ident("derive") {
        let paths = list
            .parse_args_with(Punctuated::<syn::Path, Token![,]>::parse_terminated)
            .unwrap();
        derives.extend(paths.iter().map(|path| {
            path.segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect::<Vec<_>>()
                .join("::")
        }));
    }
}

fn assert_current_exceptions(table: &[(&str, &str)], seen: &BTreeSet<&str>) {
    for (name, reason) in table {
        assert!(seen.contains(name), "stale exception {name}: {reason}");
    }
}

#[test]
fn every_public_value_has_json_schema_and_typescript() {
    let api = Api::read();
    let mut exceptions = BTreeSet::new();
    for item in &api.types {
        let name = item.name.as_str();
        if NO_JSON.iter().any(|&(exception, _)| exception == name) {
            assert!(
                !item.derives.contains("serde::Serialize"),
                "{name} now has JSON"
            );
            assert!(
                !item.derives.contains("serde::Deserialize"),
                "{name} now has JSON"
            );
            exceptions.insert(name);
            continue;
        }
        for derive in [
            "serde::Serialize",
            "serde::Deserialize",
            "schemars::JsonSchema",
            "ts_rs::TS",
        ] {
            assert!(item.derives.contains(derive), "{name} lacks {derive}");
        }
    }
    assert_current_exceptions(NO_JSON, &exceptions);
}

#[test]
fn public_errors_have_consistent_names_and_are_extensible() {
    let api = Api::read();
    for item in &api.types {
        let name = item.name.as_str();
        if item.derives.contains("thiserror::Error") || api.error_impls.contains(name) {
            // DisconnectReason also describes intentional disconnects.
            assert!(
                name.ends_with("Error") || name == "DisconnectReason",
                "{name}"
            );
            assert!(item.non_exhaustive, "{name} is exhaustive");
        }
    }
}

#[test]
fn public_fields_and_enums_allow_future_extensions() {
    let api = Api::read();
    let mut exceptions = BTreeSet::new();
    for item in api.types.iter().filter(|item| item.needs_non_exhaustive) {
        let name = item.name.as_str();
        if CLOSED.iter().any(|&(exception, _)| exception == name) {
            assert!(!item.non_exhaustive, "{name} is now extensible");
            exceptions.insert(name);
        } else {
            assert!(item.non_exhaustive, "{name} is exhaustive");
        }
    }
    assert_current_exceptions(CLOSED, &exceptions);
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
        Delivery::OutcomeUnknown(DisconnectReason::Closed),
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
    use grafton_vmix::function::FunctionError;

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
            Err(FunctionError::InvalidEscape)
        );
    }
    assert_eq!(Function::parse("Test V"), Err(FunctionError::MissingEquals));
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
        State, StructureError,
        preset::{Preset, PresetError, PresetInput},
        state::{Input, StateError},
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
            state
                .input(grafton_vmix::InputRef::Key(query.into()))
                .map(|input| input.key.as_str()),
            expected
        );
        assert_eq!(
            preset.input(query).map(|input| input.key.as_str()),
            expected
        );
    }
    // Strict parsing refuses, in either document, two keys a lookup cannot
    // tell apart, naming the key as the first input spells it.
    let keys = [
        "4d08c3c4-dfd4-49db-9cf0-6712760c87f8",
        "4D08C3C4DFD449DB9CF06712760C87F8",
    ];
    let duplicate = StructureError::DuplicateInputKey(keys[0].into());
    assert_eq!(
        Preset::parse_strict(&format!(
            r#"<XML><Input Key="{}"/><Input Key="{}"/></XML>"#,
            keys[0], keys[1]
        )),
        Err(PresetError::Structure(duplicate.clone()))
    );
    assert_eq!(
        State::parse_strict(&format!(
            r#"<vmix><inputs><input key="{}"/><input key="{}"/></inputs></vmix>"#,
            keys[0], keys[1]
        )),
        Err(StateError::Structure(duplicate))
    );
}

#[test]
fn addressed_inputs_and_replay_selectors_are_sent_as_supplied() {
    use grafton_vmix::{Function, InputRef, State};

    let state = State::parse(r#"<vmix><inputs><input number="1" /><input number="2" /></inputs><active>1</active><preview>2</preview></vmix>"#).unwrap();
    assert_eq!(state.input(InputRef::Preview), state.preview_input());
    assert_eq!(state.input(InputRef::Program), state.program_input());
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

#[cfg(feature = "client")]
#[test]
fn client_auto_traits_are_preserved_across_feature_sets() {
    fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<grafton_vmix::Client>();
}
