//! The simulator is the client's independent test oracle. If it shared code
//! with the client, a bug in that code would pass every client test. So:
//!
//! - `src/sim` uses only the standard library, tokio, serde and the two
//!   crates that describe serde's form (schemars and ts-rs), and nothing else
//!   from this crate: no path to the rest of the crate, no macro defined
//!   outside `src/sim`, and no other dependency;
//! - the simulator's binary uses only those and `grafton_vmix::sim`;
//! - nothing else in the library uses the simulator. The MCP executable
//!   can start one with `--simulate` and connect through the public TCP API.
//!
//! The scan reads whole files, code, comments and doc links alike, so a
//! `use` that spans lines or a doc link cannot slip past it.

// The whole crate is test code, so helpers may unwrap like the tests.
#![cfg(test)]

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// The crates the simulator may name besides itself.
const ALLOWED_CRATES: [&str; 7] = [
    "std", "core", "alloc", "tokio", "serde", "schemars", "ts_rs",
];

/// The simulator's binary, which may use `grafton_vmix::sim`.
const BINARY: &str = "src/bin/grafton-vmix-sim.rs";

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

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

/// `text` with the whitespace around each `::` removed, so that `crate ::
/// {` reads `crate::{`.
fn normalise(text: &str) -> String {
    let mut normalised = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("::") {
        normalised.push_str(rest[..at].trim_end());
        normalised.push_str("::");
        rest = rest[at + 2..].trim_start();
    }
    normalised.push_str(rest);
    normalised
}

fn is_identifier(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// Byte offsets where `word` starts as a whole identifier, not preceded by
/// another identifier character or the `$` of `$crate`.
fn occurrences<'a>(text: &'a str, word: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(word)
        .map(|(at, _)| at)
        .filter(move |at| {
            let before = &text[..*at];
            !before.ends_with(is_identifier) && !before.ends_with('$')
        })
}

/// The first segment of every path that starts with `prefix::` in `text`,
/// with the offset of the prefix: `sim` for `prefix::sim::Item`, and each
/// item's first segment for `prefix::{sim::A, state::B}`.
fn segments_after(text: &str, prefix: &str) -> Vec<(usize, String)> {
    let mut segments = Vec::new();
    let pattern = format!("{prefix}::");
    for at in occurrences(text, &pattern) {
        let rest = &text[at + pattern.len()..];
        let Some(group) = rest.strip_prefix('{') else {
            let segment: String = rest.chars().take_while(|c| is_identifier(*c)).collect();
            segments.push((at, segment));
            continue;
        };
        let mut depth = 0;
        let mut item = String::new();
        let mut items = Vec::new();
        for character in group.chars() {
            match character {
                '{' => depth += 1,
                '}' if depth == 0 => break,
                '}' => depth -= 1,
                ',' if depth == 0 => {
                    items.push(std::mem::take(&mut item));
                    continue;
                }
                _ => {}
            }
            item.push(character);
        }
        items.push(item);
        for item in items {
            // An item of a group in a doc comment continues after `///`.
            let item = item.replace("//!", "").replace("///", "");
            let segment: String = item
                .trim()
                .chars()
                .take_while(|c| is_identifier(*c))
                .collect();
            if !segment.is_empty() {
                segments.push((at, segment));
            }
        }
    }
    segments
}

/// The crates `Cargo.toml` depends on, with `-` read as `_`.
fn dependencies() -> BTreeSet<String> {
    let manifest = fs::read_to_string(root().join("Cargo.toml")).unwrap();
    let mut names = BTreeSet::new();
    let mut in_dependencies = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_dependencies = line.trim_matches(['[', ']']).ends_with("dependencies");
            continue;
        }
        if !in_dependencies || line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.split(['=', '.']).next() {
            names.insert(name.trim().replace('-', "_"));
        }
    }
    names
}

/// Macros `macro_rules!` defines in `src` outside `src/sim`.
fn crate_macros() -> BTreeSet<String> {
    let simulator = root().join("src/sim");
    let mut names = BTreeSet::new();
    for file in sources(&root().join("src")) {
        if file.starts_with(&simulator) {
            continue;
        }
        let text = fs::read_to_string(&file).unwrap();
        for (at, _) in text.match_indices("macro_rules!") {
            let name: String = text[at + "macro_rules!".len()..]
                .trim_start()
                .chars()
                .take_while(|c| is_identifier(*c))
                .collect();
            names.insert(name);
        }
    }
    names
}

/// Where `text` reaches outside what the simulator may use: other crates,
/// this crate's macros, and the paths `forbidden_path` refuses.
fn escapes(text: &str, is_module_root: bool, binary: bool) -> Vec<(usize, String)> {
    let text = normalise(text);
    let mut found = Vec::new();
    if !binary {
        for (at, segment) in segments_after(&text, "crate") {
            if segment != "sim" {
                found.push((at, format!("crate::{segment}")));
            }
        }
        for at in occurrences(&text, "super::super") {
            found.push((at, "super::super".to_owned()));
        }
        // From the module root, `super::` is the crate root.
        if is_module_root {
            for at in occurrences(&text, "super::") {
                found.push((at, "super::".to_owned()));
            }
        }
    }
    for (at, segment) in segments_after(&text, "grafton_vmix") {
        if segment != "sim" {
            found.push((at, format!("grafton_vmix::{segment}")));
        }
    }
    for dependency in dependencies() {
        if ALLOWED_CRATES.contains(&dependency.as_str()) || dependency == "grafton_vmix" {
            continue;
        }
        for (at, _) in segments_after(&text, &dependency) {
            found.push((at, format!("{dependency}::")));
        }
        let declaration = format!("extern crate {dependency}");
        for (at, _) in text.match_indices(&declaration) {
            found.push((at, declaration.clone()));
        }
    }
    for name in crate_macros() {
        for at in occurrences(&text, &format!("{name}!")) {
            found.push((at, format!("{name}!")));
        }
    }
    found
        .into_iter()
        .map(|(at, what)| (text[..at].lines().count().max(1), what))
        .collect()
}

#[test]
fn the_simulator_uses_nothing_else_from_the_crate() {
    let simulator = root().join("src/sim");
    let mut files = sources(&simulator);
    assert!(files.iter().any(|file| file.ends_with("src/sim/mod.rs")));
    files.push(root().join(BINARY));
    let mut found = Vec::new();
    for file in &files {
        let text = fs::read_to_string(file).unwrap();
        let module_root = file == &simulator.join("mod.rs");
        let binary = file.ends_with(BINARY);
        for (line, what) in escapes(&text, module_root, binary) {
            found.push(format!("{}:{line}: {what}", file.display()));
        }
    }
    assert!(
        found.is_empty(),
        "the simulator reaches outside itself:\n{}",
        found.join("\n")
    );
}

#[test]
fn nothing_else_in_the_library_uses_the_simulator() {
    let simulator = root().join("src/sim");
    let mut found = Vec::new();
    for file in sources(&root().join("src")) {
        if file.starts_with(&simulator)
            || file.ends_with(BINARY)
            || file.ends_with("src/bin/grafton-vmix-mcp.rs")
        {
            continue;
        }
        // A path into the simulator, however it was imported. A doc link to
        // the module itself, `crate::sim`, does not use it.
        let text = normalise(&fs::read_to_string(&file).unwrap());
        let uses = occurrences(&text, "sim::");
        for at in uses {
            let line = text[..at].lines().count().max(1);
            found.push(format!("{}:{line}", file.display()));
        }
    }
    assert!(
        found.is_empty(),
        "library code outside src/sim uses the simulator:\n{}",
        found.join("\n")
    );
}

#[test]
fn the_scan_sees_paths_across_lines_groups_doc_links_and_leading_colons() {
    let source = "use crate::{\n    sim::Server,\n    state :: State,\n};\n\
                  /// [`crate::{\n///     sim,\n///     tally,\n/// }`]\n\
                  /// See [`grafton_vmix::State`] and [`grafton_vmix::sim::SimServer`].\n\
                  use super ::\n    super::Other;\n\
                  fn f() { ::quick_xml::de::from_str(\"\"); numbered_family!(x); $crate::ok(); }\n";
    let found: Vec<_> = escapes(source, false, false)
        .into_iter()
        .map(|(_, what)| what)
        .collect();
    assert!(found.contains(&"crate::state".to_owned()), "{found:?}");
    assert!(found.contains(&"crate::tally".to_owned()), "{found:?}");
    assert!(
        found.contains(&"grafton_vmix::State".to_owned()),
        "{found:?}"
    );
    assert!(found.contains(&"super::super".to_owned()), "{found:?}");
    assert!(found.contains(&"quick_xml::".to_owned()), "{found:?}");
    assert!(found.contains(&"numbered_family!".to_owned()), "{found:?}");
    assert!(!found.iter().any(|what| what.contains("sim")), "{found:?}");
    assert_eq!(found.len(), 6, "{found:?}");

    let allowed = "use std::time::Duration;\nuse tokio::net::TcpListener;\n\
                   use crate::sim::OperatorAction;\nuse super::{clock, xml};\n";
    assert!(escapes(allowed, false, false).is_empty());
    assert_eq!(escapes(allowed, true, false).len(), 1, "the root's super::");
}
