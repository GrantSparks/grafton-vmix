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

/// Whether the item that line `at` belongs to is public.
fn is_public_item(lines: &[&str], at: usize) -> bool {
    lines[at..]
        .iter()
        .map(|line| line.trim_start())
        .find(|line| {
            ["pub ", "pub(", "struct ", "enum "]
                .iter()
                .any(|start| line.starts_with(start))
        })
        .is_some_and(|line| line.starts_with("pub struct ") || line.starts_with("pub enum "))
}

#[test]
fn every_serialized_type_has_a_schema_and_a_typescript_type() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut serialized = 0;
    let mut undescribed = Vec::new();
    for file in sources(&src) {
        let text = fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if !line.contains(SERDE) || !is_public_item(&lines, index) {
                continue;
            }
            serialized += 1;
            let block = attributes(&lines, index);
            for description in DESCRIPTIONS {
                if !block.contains(description) {
                    undescribed.push(format!(
                        "{}:{} lacks {description}",
                        file.strip_prefix(&src).unwrap().display(),
                        index + 1
                    ));
                }
            }
        }
    }
    assert!(serialized > 0, "the scan found no serialized type");
    assert!(undescribed.is_empty(), "{}", undescribed.join("\n"));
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
            if let Some(item) = line
                .strip_prefix("pub enum ")
                .or_else(|| line.strip_prefix("pub struct "))
            {
                let block = attributes(&lines, index);
                if !block.contains("thiserror::Error") {
                    continue;
                }
                let name = item.split(|c: char| !c.is_alphanumeric()).next().unwrap();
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
