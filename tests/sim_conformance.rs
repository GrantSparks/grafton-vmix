//! Conformance of the simulator to vMix 29.0.0.47.
//!
//! The captures under `tests/corpus/29.0.0.47/` are the oracle: each test
//! replays one capture's commands against the simulator and compares the
//! replies, pushes and XML documents with the recorded bytes. The ignored
//! `live_*` tests capture a fresh session from a disposable vMix first, and
//! replay that.
// The whole crate is test code, so helpers may unwrap like the tests.
#![cfg(test)]

#[path = "support/contract_capture.rs"]
mod contract_capture;
mod support;

use std::{io, time::Duration};

use grafton_vmix::sim::{
    ClockMode, Direction, DocumentError, EffectKind, SimServer, StartError, Variants,
};
use support::{Client, command, connect, line, subscribe_acts, subscribe_tally};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn captured_document_roundtrips_over_tcp() {
    let xml = include_str!("corpus/29.0.0.47/readonly-20261123/state-01.xml");
    let sim = SimServer::builder()
        .xml(xml)
        .clock(ClockMode::Manual)
        .start()
        .await
        .unwrap();
    let mut stream = connect(sim.local_addr()).await.unwrap();
    assert_eq!(
        command(&mut stream, "XML").await.unwrap(),
        format!("XML {}\r\n{xml}", xml.len()).into_bytes()
    );
    assert_eq!(
        command(&mut stream, "VERSION").await.unwrap(),
        b"VERSION OK 29.0.0.47\r\n"
    );
}
#[tokio::test]
#[ignore = "reads a live vMix: requires VMIX_HOST"]
async fn live_readonly_conformance() {
    let host = std::env::var("VMIX_HOST").expect("VMIX_HOST required");
    let port = std::env::var("VMIX_PORT")
        .unwrap_or_else(|_| "8099".into())
        .parse()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        let address = tokio::net::lookup_host((host.as_str(), port))
            .await
            .unwrap()
            .next()
            .expect("VMIX_HOST resolves");
        let mut live = connect(address).await.unwrap();
        let xml_response = command(&mut live, "XML").await.unwrap();
        let split = xml_response.windows(2).position(|s| s == b"\r\n").unwrap() + 2;
        let xml = std::str::from_utf8(&xml_response[split..]).unwrap();
        let sim = SimServer::builder()
            .xml(xml)
            .clock(ClockMode::Manual)
            .start()
            .await
            .unwrap();
        let mut simulated = connect(sim.local_addr()).await.unwrap();
        for request in [
            "VERSION",
            "TALLY",
            "ACTS Input",
            "ACTS InputPreview",
            "NOTACOMMAND",
        ] {
            assert_eq!(
                command(&mut live, request).await.unwrap(),
                command(&mut simulated, request).await.unwrap(),
                "{request}"
            );
        }
    })
    .await
    .expect("bounded readonly conformance");
}

fn corpus_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/29.0.0.47")
}

/// Audio meters vary independently of switcher control and are the only
/// baseline attributes removed by the live capture restoration check.
fn normalise_meters(xml: &str) -> String {
    let mut normalised = xml.to_owned();
    while let Some(start) = normalised.find(" meterF") {
        let value = normalised[start..].find("=\"").expect("meter attribute");
        let end = normalised[start + value + 2..]
            .find('"')
            .expect("closing meter quote");
        normalised.replace_range(start..start + value + 3 + end, "");
    }
    normalised
}

fn xml_body(response: &[u8]) -> &str {
    let offset = response
        .windows(2)
        .position(|bytes| bytes == b"\r\n")
        .expect("XML framing")
        + 2;
    std::str::from_utf8(&response[offset..]).expect("captured UTF-8 XML")
}

#[tokio::test]
async fn every_captured_xml_document_roundtrips_byte_for_byte() {
    for directory in std::fs::read_dir(corpus_root()).expect("version corpus") {
        let directory = directory.expect("capture directory");
        if !directory.path().is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(directory.path()).expect("capture entries") {
            let path = entry.expect("capture entry").path();
            if path.extension().and_then(|value| value.to_str()) != Some("xml") {
                continue;
            }
            let xml = std::fs::read_to_string(&path).expect("captured XML");
            let simulator = SimServer::builder()
                .xml(&xml)
                .clock(ClockMode::Manual)
                .start()
                .await
                .expect("XML simulator");
            assert_eq!(
                simulator.xml().await.as_bytes(),
                xml.as_bytes(),
                "{}",
                path.display()
            );
        }
    }
}

/// The gate accepts every document of the corpus: each `.xml` file and the
/// body of each reply to `XML` in each transcript. Among them are the ones
/// `output-parameters-20261208` read while output 2 named an input its
/// document does not list, after each `Mix` it sent from 82 to 1000
/// (`output2-mix-higher` and `output2-mix-sweep`), and a source written as a
/// number, after each from -1 to -8 (`output2-mix-negative-sweep`).
#[tokio::test(flavor = "multi_thread")]
async fn the_gate_accepts_every_captured_document() {
    // Each distinct document, with every place that holds it: a file, or a
    // row of a session's transcript.
    let mut documents = std::collections::BTreeMap::<String, Vec<String>>::new();
    for directory in std::fs::read_dir(corpus_root()).expect("version corpus") {
        let directory = directory.expect("capture directory").path();
        if !directory.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&directory).expect("capture entries") {
            let path = entry.expect("capture entry").path();
            if path.extension().and_then(|value| value.to_str()) != Some("xml") {
                continue;
            }
            let xml = std::fs::read_to_string(&path).expect("captured XML");
            let place = path.display().to_string();
            documents.entry(xml).or_default().push(place);
        }
        if !directory.join("transcript.json.gz").exists() {
            continue;
        }
        let session = directory
            .file_name()
            .and_then(|name| name.to_str())
            .expect("session name")
            .to_owned();
        for (row, captured) in captured_transcript(&directory).iter().enumerate() {
            if captured["kind"] == "xmlBody" {
                let xml = captured_text(captured);
                let place = format!("{session} row {row}");
                documents.entry(xml).or_default().push(place);
            }
        }
    }
    let places: usize = documents.values().map(Vec::len).sum();
    assert!(places > 4800, "{places} captured documents");
    // The gate reads the document and nothing else, so each distinct one
    // goes through it once, on sixteen simulators at a time.
    let mut refused = Vec::new();
    let mut checks = tokio::task::JoinSet::new();
    let mut documents = documents.into_iter();
    loop {
        let share: Vec<_> = documents.by_ref().take(64).collect();
        if share.is_empty() {
            break;
        }
        if checks.len() == 16 {
            refused.extend(checks.join_next().await.expect("a check").expect("a share"));
        }
        checks.spawn(async move {
            let simulator = SimServer::builder()
                .clock(ClockMode::Manual)
                .start()
                .await
                .expect("baseline simulator");
            let mut refused = Vec::new();
            for (xml, places) in share {
                if let Err(error) = simulator.replace_document(xml).await {
                    let complaint = error.to_string();
                    refused.extend(places.into_iter().map(|place| (place, complaint.clone())));
                }
            }
            refused
        });
    }
    while let Some(check) = checks.join_next().await {
        refused.extend(check.expect("a share"));
    }
    refused.sort();
    assert_eq!(refused, Vec::<(String, String)>::new());
    SimServer::builder()
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("baseline simulator")
        .replace_document(grafton_vmix::sim::Document::new().to_xml())
        .await
        .expect("the default built document");
}

/// A document whose Program, Preview or overlay names an input it does not
/// list is refused, at the start and when it replaces the served one. The
/// row of an output is not held to that: vMix itself served rows that name
/// input 941 of 22 and the source `39` (`output2-mix-sweep` and
/// `output2-mix-negative-sweep` in `output-parameters-20261208`).
#[tokio::test]
async fn a_document_with_a_bus_or_overlay_on_an_unlisted_input_is_refused() {
    let two = grafton_vmix::sim::Document::new()
        .input("Colour", "A")
        .input("Colour", "B");
    let simulator = SimServer::builder()
        .xml(two.to_xml())
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("two inputs");
    let served = simulator.xml().await;
    let bus = two.program(5).preview(0).to_xml();
    let overlay = served.replace(
        "<overlay number=\"3\" />",
        "<overlay number=\"3\">9</overlay>",
    );
    assert_ne!(overlay, served);
    for (rejected, named) in [
        (bus, "<active> names input 5"),
        (overlay, "overlay 3 names input 9"),
    ] {
        let message = format!(
            "expected a vMix state document whose buses and overlays name listed inputs: {named}"
        );
        let error = SimServer::builder()
            .xml(rejected.as_str())
            .start()
            .await
            .expect_err("start refuses");
        assert!(
            matches!(&error, StartError::Document(DocumentError::UnlistedInput(reference)) if reference == named)
        );
        assert_eq!(error.to_string(), message);
        let error = simulator
            .replace_document(rejected)
            .await
            .expect_err("replace refuses");
        assert_eq!(error, DocumentError::UnlistedInput(named.to_owned()));
        assert_eq!(error.to_string(), message);
        assert_eq!(simulator.xml().await, served);
    }
    // An output on a listed input, on an unlisted one and on a source
    // written as a number is accepted, at the start and later, and served
    // as given.
    for source in [
        "source=\"Input\" inputNumber=\"2\"",
        "source=\"Input\" inputNumber=\"3\"",
        "source=\"39\"",
    ] {
        let accepted = served.replace(
            "<output type=\"output\" number=\"2\" source=\"Output\" />",
            &format!("<output type=\"output\" number=\"2\" {source} />"),
        );
        assert_ne!(accepted, served);
        let started = SimServer::builder()
            .xml(accepted.as_str())
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("an output row as vMix writes one");
        assert_eq!(started.xml().await, accepted, "{source}");
        simulator
            .replace_document(accepted.as_str())
            .await
            .expect("an output row as vMix writes one");
        assert_eq!(simulator.xml().await, accepted, "{source}");
    }
}

#[tokio::test]
async fn captured_driving_replies_and_settled_xml_match() {
    assert_driving_directory(&corpus_root().join("drive-20261123-corrected")).await;
}

async fn assert_driving_directory(directory: &std::path::Path) {
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("driving manifest"),
    )
    .expect("manifest JSON");
    assert_eq!(manifest["completed"], true);
    assert_eq!(manifest["restored"], true);
    let baseline = std::fs::read_to_string(directory.join("baseline.xml")).expect("baseline");
    let mut mismatches = Vec::new();
    for scenario in manifest["scenarios"]
        .as_array()
        .expect("captured scenarios")
    {
        let name = scenario["name"].as_str().expect("scenario name");
        let simulator = SimServer::builder()
            .xml(&baseline)
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("scenario simulator");
        let mut stream = connect(simulator.local_addr())
            .await
            .expect("scenario connection");
        let request = format!(
            "FUNCTION {} {}",
            scenario["function"].as_str().expect("function"),
            scenario["parameters"].as_str().expect("parameters")
        );
        let reply = command(&mut stream, request.trim_end())
            .await
            .expect("function reply");
        let expected_reply = format!(
            "{}\r\n",
            scenario["reply"].as_str().expect("captured reply")
        );
        if reply != expected_reply.as_bytes() {
            mismatches.push(format!("{name}: reply differs"));
        }
        let snapshots = scenario["snapshots"].as_array().expect("snapshots");
        let closing = snapshots.last().expect("settled snapshot");
        simulator
            .advance(Duration::from_nanos(
                closing["elapsedNs"].as_u64().expect("snapshot time"),
            ))
            .await;
        let expected = std::fs::read_to_string(
            directory.join(closing["file"].as_str().expect("snapshot path")),
        )
        .expect("captured settled state");
        let actual = command(&mut stream, "XML").await.expect("closing XML");
        // Only the probe of an unknown function relies on behaviour no
        // capture characterises: the reply vMix gives every unknown function.
        let uncharacterised = simulator.uncharacterised().await;
        let probe: &[&str] = if name == "unknown-function" {
            &["UnknownCaptureProbe"]
        } else {
            &[]
        };
        if uncharacterised != probe {
            mismatches.push(format!("{name}: uncharacterised {uncharacterised:?}"));
        }
        if normalise_meters(xml_body(&actual)) != normalise_meters(&expected) {
            mismatches.push(format!("{name}: settled XML differs"));
        }
    }
    assert!(
        mismatches.is_empty(),
        "captured conformance failures\n{}",
        mismatches.join("\n")
    );
}

fn captured_transcript(directory: &std::path::Path) -> Vec<serde_json::Value> {
    use std::io::Read;
    let file =
        std::fs::File::open(directory.join("transcript.json.gz")).expect("captured transcript");
    let mut json = Vec::new();
    flate2::read::GzDecoder::new(file)
        .read_to_end(&mut json)
        .expect("gzip transcript");
    serde_json::from_slice(&json).expect("transcript JSON")
}

fn captured_bytes(row: &serde_json::Value) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(row["base64"].as_str().expect("base64 wire bytes"))
        .expect("valid captured base64")
}

fn captured_text(row: &serde_json::Value) -> String {
    String::from_utf8(captured_bytes(row)).expect("captured UTF-8")
}

/// Every distinct FUNCTION line any capture sent, pipelined ones included,
/// without its line ending.
fn captured_function_lines() -> std::collections::BTreeSet<String> {
    let mut lines = std::collections::BTreeSet::new();
    for directory in std::fs::read_dir(corpus_root()).expect("version corpus") {
        let directory = directory.expect("capture directory").path();
        if !directory.is_dir() {
            continue;
        }
        for row in captured_transcript(&directory) {
            if row["direction"] != "sent" {
                continue;
            }
            for line in captured_bytes(&row).split(|byte| *byte == b'\n') {
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                if line.starts_with(b"FUNCTION ") {
                    let line = std::str::from_utf8(line).expect("a UTF-8 FUNCTION line");
                    lines.insert(line.to_owned());
                }
            }
        }
    }
    lines
}

/// The simulator declares, for each function it models, the parameters the
/// captures send with it, and records a request with any other, with a
/// query part that is not `Key=Value`, with a repeated parameter or with a
/// number that is not plain. Every captured FUNCTION passes that check, so
/// the declarations cannot drift from the corpus. A function no capture
/// characterises is recorded by its name; the captures send one, the
/// `unknown-function` probe.
///
/// A line is checked by the records that are new after it. That checks
/// every line, because no record of these kinds is let stand but the
/// probe's, which is the probe's name and so the record of no other line:
/// any other fails the line that first produced it, and with it the test.
///
/// The replays check what each command does in its captured state; this
/// checks its name, parameters and numbers in whatever state it meets.
#[tokio::test]
async fn every_captured_function_uses_only_the_parameters_declared_for_it() {
    const PROBE: &str = "UnknownCaptureProbe";
    let lines = captured_function_lines();
    for captured in [
        "FUNCTION Transition2 Input=3&Duration=2000",
        "FUNCTION PreviewInput Input=3&Mix=99",
        "FUNCTION SetVolumeFade Input=1&Value=50&Duration=200",
        "FUNCTION OverlayInput1In Input=5",
        "FUNCTION ActiveInput Input=4&Mix=1",
        "FUNCTION SetOutput2 Value=Mix&Mix=2147483647",
    ] {
        assert!(lines.contains(captured), "the walk reads {captured}");
    }
    let simulator = SimServer::builder()
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("walk simulator");
    let mut stream = connect(simulator.local_addr())
        .await
        .expect("walk connection");
    let mut failures = Vec::new();
    for line in &lines {
        let before = simulator.uncharacterised().await;
        command(&mut stream, line).await.expect("function reply");
        let name = line["FUNCTION ".len()..]
            .split(' ')
            .next()
            .expect("a function name");
        for record in simulator.uncharacterised().await {
            let undeclared = record == name && name != PROBE;
            let shape = [
                " with parameters",
                " with a query part",
                " with a repeated parameter",
                "plain number",
            ]
            .iter()
            .any(|marker| record.contains(marker));
            if !before.contains(&record) && (undeclared || shape) {
                failures.push(format!("{line}: {record}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "captured functions the simulator does not accept as captured:\n{}",
        failures.join("\n")
    );
    let recorded = simulator.uncharacterised().await;
    assert!(
        recorded.iter().any(|listed| listed == PROBE),
        "the probe is recorded"
    );
}

async fn receive_reply(
    stream: &mut Client,
    prefix: &str,
    events: &mut Vec<String>,
) -> io::Result<Vec<u8>> {
    loop {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(2), stream.read_line(&mut line)).await??;
        if line.is_empty() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "reply ended"));
        }
        if (line.starts_with("TALLY OK ") || line.starts_with("ACTS OK "))
            && !line.starts_with(prefix)
        {
            events.push(line);
            continue;
        }
        if !line.starts_with(prefix) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, line));
        }
        let mut bytes = line.as_bytes().to_vec();
        if prefix == "XML " {
            let length: usize = line[4..].trim().parse().expect("XML length");
            let mut body = vec![0; length];
            stream.read_exact(&mut body).await?;
            bytes.extend(body);
        }
        return Ok(bytes);
    }
}

#[tokio::test]
async fn captured_event_sequences_and_pipelined_commands_match() {
    assert_events_directory(&corpus_root().join("events-20261123")).await;
}

async fn assert_events_directory(directory: &std::path::Path) {
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("event manifest"),
    )
    .expect("event JSON");
    let transcript = captured_transcript(directory);
    let baseline = std::fs::read_to_string(directory.join("baseline.xml")).expect("event baseline");
    let mut mismatches = Vec::new();
    for scenario in manifest["scenarios"].as_array().expect("event scenarios") {
        let name = scenario["name"].as_str().expect("event case");
        let simulator = SimServer::builder()
            .xml(&baseline)
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("event simulator");
        let mut stream = connect(simulator.local_addr()).await.expect("event stream");
        let mut events = Vec::new();
        command(&mut stream, "SUBSCRIBE TALLY")
            .await
            .expect("subscribe tally");
        // Consume the initial tally explicitly so subsequent events belong to the case.
        let mut initial = String::new();
        stream.read_line(&mut initial).await.expect("initial tally");
        assert!(initial.starts_with("TALLY OK "));
        command(&mut stream, "SUBSCRIBE ACTS")
            .await
            .expect("subscribe acts");
        let commands = scenario["commands"].as_array().expect("commands");
        for request in commands {
            stream
                .get_mut()
                .write_all(format!("{}\r\n", request.as_str().expect("request")).as_bytes())
                .await
                .expect("pipeline send");
        }
        for (index, request) in commands.iter().enumerate() {
            let request = request.as_str().expect("request");
            let prefix = format!("{} ", request.split(' ').next().expect("command prefix"));
            let actual = receive_reply(&mut stream, &prefix, &mut events)
                .await
                .expect("pipeline reply");
            let expected = format!(
                "{}\r\n",
                scenario["replies"][index].as_str().expect("reply")
            );
            if actual != expected.as_bytes() {
                mismatches.push(format!("{name}: reply {index} differs"));
            }
        }
        let snapshots = scenario["snapshots"].as_array().expect("event snapshots");
        let mut elapsed = 0;
        for snapshot in snapshots {
            let at = snapshot["elapsedNs"].as_u64().expect("sample time");
            simulator.advance(Duration::from_nanos(at - elapsed)).await;
            elapsed = at;
            stream
                .get_mut()
                .write_all(b"XML\r\n")
                .await
                .expect("sample request");
            let actual = receive_reply(&mut stream, "XML ", &mut events)
                .await
                .expect("sample reply");
            let expected = std::fs::read_to_string(
                directory.join(snapshot["file"].as_str().expect("sample file")),
            )
            .expect("sample XML");
            if normalise_meters(xml_body(&actual)) != normalise_meters(&expected) {
                mismatches.push(format!("{name}: {} differs", snapshot["file"]));
            }
        }
        let start = scenario["transcriptStart"]
            .as_u64()
            .expect("transcript start") as usize;
        let end = scenario["transcriptEnd"].as_u64().expect("transcript end") as usize;
        let mut expected_events = Vec::new();
        let mut samples = 0;
        let mut last_sample = start;
        for (offset, row) in transcript[start..end].iter().enumerate() {
            if row["kind"] == "xmlBody" {
                samples += 1;
            }
            if row["kind"] == "event" {
                expected_events.push(captured_text(row));
            }
            if samples == snapshots.len() {
                last_sample = start + offset;
                break;
            }
        }
        if events != expected_events {
            mismatches.push(format!(
                "{name}: ordered events differ\nactual {events:?}\nexpected {expected_events:?}"
            ));
        }
        // The capture tool then restored the project with commands of its
        // own, after the last snapshot: replay them too. vMix pushed 17 or
        // 18 TALLY lines as it answered them, all but the last one or two
        // of them one line again and again, and not at one place among the
        // replies: the first came before the reply to `OverlayInputAllOff`
        // in five of the eleven scenarios and after it in the other six. So
        // the replies are compared apart from the pushed lines, and each
        // run of one TALLY line as one line.
        let mut replay = Replay::from_row(&simulator, &mut stream, &transcript, last_sample);
        let leeway = Leeway {
            replies_apart: true,
            tally_runs_as_one: true,
            ..Leeway::default()
        };
        mismatches.extend(replay_restore(name, &mut replay, last_sample + 1..end, leeway).await);
        let uncharacterised = simulator.uncharacterised().await;
        if !uncharacterised.is_empty() {
            mismatches.push(format!("{name}: uncharacterised {uncharacterised:?}"));
        }
    }
    assert!(
        mismatches.is_empty(),
        "event conformance failures\n{}",
        mismatches.join("\n")
    );
}

#[tokio::test]
async fn captured_fenced_queries_match() {
    assert_fenced_directory(&corpus_root().join("fenced-queries-20261207")).await;
}

/// Replay each scenario of a `--drive-fenced-queries` capture on a
/// simulator started from its baseline, subscribed as the capture was. Each
/// exchange's commands are written at once, and the lines read through the
/// fence's reply, the racing cut's reply, the lines that followed the fence
/// and the document after the last exchange must be the captured ones.
///
/// vMix sent a cut's first push 7.2 to 27.1 ms after acknowledging the cut,
/// and the simulator applies a `CutDirect` 20 ms after acknowledging it.
/// Only the order of the pushes is compared: the clock is advanced to the
/// capture's next command before they are read.
async fn assert_fenced_directory(directory: &std::path::Path) {
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("fenced manifest"),
    )
    .expect("fenced JSON");
    assert_eq!(manifest["mode"], "driveFencedQueries");
    assert_eq!(manifest["fence"], "VERSION");
    assert_eq!(manifest["completed"], true);
    assert_eq!(manifest["restored"], true);
    let transcript = captured_transcript(directory);
    let baseline =
        std::fs::read_to_string(directory.join("baseline.xml")).expect("fenced baseline");
    let row = |value: &serde_json::Value| value.as_u64().expect("transcript row") as usize;
    let at = |index: usize| transcript[index]["elapsedNs"].as_u64().expect("row time");
    let lines = |value: &serde_json::Value| -> Vec<String> {
        value
            .as_array()
            .expect("captured lines")
            .iter()
            .map(|line| format!("{}\r\n", line["line"].as_str().expect("captured line")))
            .collect()
    };
    let subscribed_tally = subscription_tally(&transcript);
    let mut mismatches = Vec::new();
    for scenario in manifest["scenarios"].as_array().expect("fenced scenarios") {
        let name = scenario["name"].as_str().expect("scenario name");
        // Every case started quiet, from the restored baseline.
        assert_eq!(scenario["beforeCase"], serde_json::json!([]), "{name}");
        assert_eq!(scenario["restored"], true, "{name}");
        let (simulator, mut stream, tally) = subscribed_simulator(&baseline).await;
        if tally != subscribed_tally {
            mismatches.push(format!("{name}: subscribed tally {tally:?}"));
        }
        let mut racer = if scenario["race"] == "secondConnection" {
            Some(
                connect(simulator.local_addr())
                    .await
                    .expect("racing stream"),
            )
        } else {
            None
        };
        let exchanges = scenario["exchanges"].as_array().expect("exchanges");
        for (index, exchange) in exchanges.iter().enumerate() {
            let label = format!("{name} exchange {index}");
            let race = exchange["race"].as_object();
            if let Some(race) = race {
                // The cut is acknowledged before the query is written.
                let cut = format!("{}\r\n", race["command"].as_str().expect("racing cut"));
                let racer = racer.as_mut().expect("a racing connection");
                send_and_await_reply(&simulator, racer, cut.as_bytes()).await;
            }
            let commands: String = exchange["commands"]
                .as_array()
                .expect("commands")
                .iter()
                .map(|command| format!("{}\r\n", command.as_str().expect("command")))
                .collect();
            stream
                .get_mut()
                .write_all(commands.as_bytes())
                .await
                .expect("one write");
            let mut fenced = Vec::new();
            loop {
                let read = line(&mut stream).await;
                let fence = read.starts_with("VERSION OK ");
                fenced.push(read);
                if fence {
                    break;
                }
            }
            let expected = lines(&exchange["lines"]);
            if fenced != expected {
                mismatches.push(format!(
                    "{label}: lines through the fence\nactual {fenced:?}\nexpected {expected:?}"
                ));
            }
            if let Some(race) = race {
                let reply = line(racer.as_mut().expect("a racing connection")).await;
                let expected = format!("{}\r\n", race["reply"].as_str().expect("racing reply"));
                if reply != expected {
                    mismatches.push(format!("{label}: racing reply {reply:?}"));
                }
            }
            let next = transcript[row(&exchange["transcriptEnd"])..]
                .iter()
                .find(|row| row["direction"] == "sent")
                .and_then(|row| row["elapsedNs"].as_u64())
                .expect("a later command");
            let start = at(row(&exchange["transcriptStart"]));
            simulator.advance(Duration::from_nanos(next - start)).await;
            let expected = lines(&exchange["afterFence"]);
            let mut after = Vec::new();
            for _ in &expected {
                after.push(line(&mut stream).await);
            }
            if after != expected {
                mismatches.push(format!(
                    "{label}: lines after the fence\nactual {after:?}\nexpected {expected:?}"
                ));
            }
        }
        // The next document, with no line before it, is the one vMix sent.
        let last = exchanges.last().expect("an exchange");
        let captured = transcript[row(&last["transcriptEnd"])..]
            .iter()
            .find(|row| row["connection"] == 1 && row["kind"] == "xmlBody")
            .map(captured_text)
            .expect("a document after the case");
        stream
            .get_mut()
            .write_all(b"XML\r\n")
            .await
            .expect("closing XML");
        let mut stray = Vec::new();
        let actual = receive_reply(&mut stream, "XML ", &mut stray)
            .await
            .expect("closing document");
        if !stray.is_empty() {
            mismatches.push(format!("{name}: lines before the document {stray:?}"));
        }
        if normalise_meters(xml_body(&actual)) != normalise_meters(&captured) {
            mismatches.push(format!("{name}: closing XML differs"));
        }
        let uncharacterised = simulator.uncharacterised().await;
        if !uncharacterised.is_empty() {
            mismatches.push(format!("{name}: uncharacterised {uncharacterised:?}"));
        }
    }
    assert!(
        mismatches.is_empty(),
        "fenced query conformance failures\n{}",
        mismatches.join("\n")
    );
}

#[tokio::test]
async fn captured_output_sources_match() {
    assert_output_sources_directory(&corpus_root().join("output-sources-20261207")).await;
}

#[tokio::test]
async fn captured_output_parameters_match() {
    assert_output_sources_directory(&corpus_root().join("output-parameters-20261208")).await;
}

/// Replay each scenario of a `--drive-output-sources` capture on a
/// simulator started from its baseline, subscribed as the capture was. Each
/// step's command must get the captured reply, and each `XML` the capture
/// sent after it the captured document, meters aside: the first as it read
/// the reply and the last 1150 ms later, or 100 ms later in the two sweeps
/// of `output-parameters-20261208`. The rows that restored the outputs are
/// replayed with their replies and documents, and must leave the baseline,
/// byte for byte. vMix pushed no line in the session, so none may reach the
/// replay, and the simulator must record each change of a row, and nothing
/// else, as the effect that carries the row the capture read, and list no
/// request.
///
/// In `output-sources-20261207` and `output-parameters-20261208` vMix sent
/// its reply 46 ms to 81 ms after a command that reached an output, and
/// within 5.1 ms of one that reached none; the simulator replies at once.
/// The replay reads each document as long after the reply as the capture
/// asked for it.
async fn assert_output_sources_directory(directory: &std::path::Path) {
    let manifest = driving_manifest(directory, "driveOutputSources");
    let transcript = captured_transcript(directory);
    let baseline =
        std::fs::read_to_string(directory.join("baseline.xml")).expect("output source baseline");
    let row = |value: &serde_json::Value| value.as_u64().expect("transcript row") as usize;
    let at = |index: usize| row_time(&transcript[index]);
    // The effect that records an `<output>` row, as the manifest lists its
    // attributes.
    let effect = |output: &serde_json::Value| {
        let attribute = |key: &str| output[key].as_str();
        let number = |key: &str| attribute(key).map(|value| value.parse().expect("a row number"));
        EffectKind::Output {
            output_type: attribute("type").expect("row type").to_owned(),
            number: number("number").expect("row number"),
            source: attribute("source").expect("row source").to_owned(),
            input: number("inputNumber"),
            mix: number("mix"),
        }
    };
    let subscribed_tally = subscription_tally(&transcript);
    let mut mismatches = Vec::new();
    for scenario in manifest["scenarios"].as_array().expect("output scenarios") {
        let name = scenario["name"].as_str().expect("scenario name");
        assert_eq!(scenario["restored"], true, "{name}");
        // vMix pushed nothing during the case or the quiet time after it.
        assert_eq!(scenario["events"], serde_json::json!([]), "{name}");
        let (simulator, mut stream, tally) = subscribed_simulator(&baseline).await;
        if tally != subscribed_tally {
            mismatches.push(format!("{name}: subscribed tally {tally:?}"));
        }
        let mut pushed = Vec::new();
        // The change of the scenario's output from the baseline, as the
        // capture last read it: `None` while its row is the baseline's.
        let mut shown: Option<&serde_json::Value> = None;
        let mut last_sample = row(&scenario["transcriptStart"]);
        let steps = scenario["steps"].as_array().expect("steps");
        for (index, step) in steps.iter().enumerate() {
            let label = format!("{name} step {index}");
            let samples = step["samples"].as_array().expect("samples");
            // A step's rows: its command, its reply, and for each sample
            // the query, the reply's header and the document.
            let first = row(&samples[0]["transcriptRow"]);
            let (sent, replied) = (first - 4, first - 3);
            let request = wire_line(&step["command"]);
            let captured_reply = wire_line(&step["reply"]);
            assert_eq!(captured_text(&transcript[sent]), request, "{label}");
            assert_eq!(
                captured_text(&transcript[replied]),
                captured_reply,
                "{label}"
            );
            let recorded = simulator.applied_effects().await.len();
            stream
                .get_mut()
                .write_all(request.as_bytes())
                .await
                .expect("step send");
            let reply = receive_reply(&mut stream, "FUNCTION ", &mut pushed)
                .await
                .expect("step reply");
            if reply != captured_reply.as_bytes() {
                mismatches.push(format!(
                    "{label}: reply {:?}",
                    String::from_utf8_lossy(&reply)
                ));
            }
            let mut elapsed = 0;
            for (number, sample) in samples.iter().enumerate() {
                let document = row(&sample["transcriptRow"]);
                let asked = at(document - 2) - at(replied);
                simulator
                    .advance(Duration::from_nanos(asked - elapsed))
                    .await;
                elapsed = asked;
                stream
                    .get_mut()
                    .write_all(b"XML\r\n")
                    .await
                    .expect("sample request");
                let actual = receive_reply(&mut stream, "XML ", &mut pushed)
                    .await
                    .expect("sample reply");
                let expected = captured_text(&transcript[document]);
                if normalise_meters(xml_body(&actual)) != normalise_meters(&expected) {
                    mismatches.push(format!("{label}: sample {number} differs"));
                }
                last_sample = document;
            }
            // A case drives one output, so a step lists at most one row that
            // differs from the baseline. The step changed that row exactly
            // when the capture read another row after it than before it.
            let changes = step["changes"].as_array().expect("changes");
            assert!(changes.len() <= 1, "{label}");
            let change = changes.first();
            let expected = match (shown, change) {
                (before, Some(change))
                    if before.map(|before| &before["now"]) != Some(&change["now"]) =>
                {
                    vec![effect(&change["now"])]
                }
                (Some(before), None) => vec![effect(&before["was"])],
                _ => Vec::new(),
            };
            shown = change;
            let effects = simulator.applied_effects().await;
            let applied: Vec<_> = effects[recorded..]
                .iter()
                .map(|effect| effect.kind.clone())
                .collect();
            if applied != expected {
                mismatches.push(format!(
                    "{label}: effects differ\nactual {applied:?}\nexpected {expected:?}"
                ));
            }
        }
        // The capture then read the document and, unless it was the
        // baseline, set each function of the case to Output: replay those
        // rows, which the manifest lists as the case's restoration.
        let end = row(&scenario["transcriptEnd"]);
        let restore = last_sample + 1..end;
        let restored_by: Vec<String> = scenario["restoredBy"]
            .as_array()
            .expect("restoration")
            .iter()
            .map(|step| wire_line(&step["command"]))
            .collect();
        assert_eq!(
            sent_functions(&transcript[restore.clone()]),
            restored_by,
            "{name}"
        );
        let mut replay = Replay::from_row(&simulator, &mut stream, &transcript, last_sample);
        mismatches.extend(replay_restore(name, &mut replay, restore, Leeway::default()).await);
        // The next document, after the time the capture watched for a push
        // and with no line before it, is the baseline.
        let mut late = Vec::new();
        let closing = replay.closing_document(end, &mut late).await;
        if !(pushed.is_empty() && late.is_empty()) {
            mismatches.push(format!("{name}: pushed {pushed:?} {late:?}"));
        }
        if closing != baseline {
            mismatches.push(format!("{name}: the outputs are not restored"));
        }
        let uncharacterised = simulator.uncharacterised().await;
        if !uncharacterised.is_empty() {
            mismatches.push(format!("{name}: uncharacterised {uncharacterised:?}"));
        }
    }
    assert!(
        mismatches.is_empty(),
        "output source conformance failures\n{}",
        mismatches.join("\n")
    );
}

#[tokio::test]
async fn captured_bus_inputs_match() {
    assert_bus_inputs_directory(&corpus_root().join("bus-inputs-20261208")).await;
}

/// Replay each scenario of a `--drive-bus-inputs` capture on a simulator
/// started from its baseline, subscribed as the capture was: the case's
/// request with each `XML` the capture sent after it, and then the rows that
/// restored what the request changed. In each of the two spans the
/// simulator must send what vMix sent, in the order vMix sent it: the
/// reply, each pushed line and each document, meters aside. The lines the
/// simulator has pushed by the time of the capture's next case count with
/// the second span, and the document it serves then must be the baseline,
/// byte for byte.
///
/// The replay leaves out what the session shows vMix not to keep to, which
/// [`Leeway`] describes with the cases that show it: what [`Leeway::among`]
/// gives for the lines a span pushed, and the documents vMix served while
/// it was at work. The manifest's `settledBySample` numbers the first
/// document of a case that vMix served once it was done.
///
/// The simulator must record the level of each input the manifest lists
/// with another volume, and then its restoration, and no other level; and
/// it must list no request.
async fn assert_bus_inputs_directory(directory: &std::path::Path) {
    let manifest = driving_manifest(directory, "driveBusInputs");
    let level = manifest["level"].as_f64().expect("the level each case set");
    let transcript = captured_transcript(directory);
    let baseline =
        std::fs::read_to_string(directory.join("baseline.xml")).expect("bus input baseline");
    let row = |value: &serde_json::Value| value.as_u64().expect("transcript row") as usize;
    let subscribed_tally = subscription_tally(&transcript);
    let leeway = |captured: &Span| Leeway {
        unsettled_apart: true,
        ..Leeway::among(&captured.heard)
    };
    let mut mismatches = Vec::new();
    for scenario in manifest["scenarios"]
        .as_array()
        .expect("bus input scenarios")
    {
        let name = scenario["name"].as_str().expect("scenario name");
        assert_eq!(scenario["restored"], true, "{name}");
        // The case changed nothing the manifest's changes leave out.
        assert_eq!(scenario["outsidePicture"], false, "{name}");
        let (start, restoring, end) = (
            row(&scenario["transcriptStart"]),
            row(&scenario["restoreStart"]),
            row(&scenario["transcriptEnd"]),
        );
        let (simulator, mut stream, tally) = subscribed_simulator(&baseline).await;
        if tally != subscribed_tally {
            mismatches.push(format!("{name}: subscribed tally {tally:?}"));
        }
        let mut replay = Replay::from_row(&simulator, &mut stream, &transcript, start);
        // The manifest lists what the rows hold: the request and its reply,
        // the requests that restored the case, and each line vMix pushed.
        let case = replay.captured(start..restoring);
        let restore = replay.captured(restoring..end);
        assert_eq!(
            sent_functions(&transcript[start..restoring]),
            [wire_line(&scenario["command"])],
            "{name}"
        );
        assert_eq!(case.replies(), [wire_line(&scenario["reply"])], "{name}");
        assert_eq!(
            sent_functions(&transcript[restoring..end]),
            wire_lines(&scenario["restoredBy"]),
            "{name}"
        );
        assert_eq!(
            [case.pushed(), restore.pushed()].concat(),
            wire_lines(&scenario["events"]),
            "{name}"
        );
        assert_eq!(
            settled_from(&case.documents),
            row(&scenario["settledBySample"]),
            "{name}"
        );
        let replayed = replay.play(start..restoring).await;
        mismatches.extend(replayed.mismatches(name, &case, leeway(&case)));
        let mut replayed = replay.play(restoring..end).await;
        let closing = replay.closing_document(end, &mut replayed.heard).await;
        let label = format!("{name} restore");
        mismatches.extend(replayed.mismatches(&label, &restore, leeway(&restore)));
        if closing != baseline {
            mismatches.push(format!("{name}: the baseline is not restored"));
        }
        // Each input the capture read another volume of, at the level the
        // request set and then back at the level it had: the mode starts
        // only from faders at 100.
        let changes = scenario["changes"].as_array().expect("changes");
        let moved = |to: f64| {
            changes.iter().filter_map(move |change| {
                let input = change["what"]
                    .as_str()?
                    .strip_prefix("input")?
                    .strip_suffix(".volume")?;
                assert_eq!(change["was"], "100");
                Some(EffectKind::Volume {
                    input: input.parse().expect("an input number"),
                    level: to,
                })
            })
        };
        let expected: Vec<_> = moved(level).chain(moved(100.0)).collect();
        let applied: Vec<_> = simulator
            .applied_effects()
            .await
            .into_iter()
            .map(|effect| effect.kind)
            .filter(|kind| matches!(kind, EffectKind::Volume { .. }))
            .collect();
        if applied != expected {
            mismatches.push(format!(
                "{name}: levels differ\nactual {applied:?}\nexpected {expected:?}"
            ));
        }
        let uncharacterised = simulator.uncharacterised().await;
        if !uncharacterised.is_empty() {
            mismatches.push(format!("{name}: uncharacterised {uncharacterised:?}"));
        }
    }
    assert!(
        mismatches.is_empty(),
        "bus input conformance failures\n{}",
        mismatches.join("\n")
    );
}

#[tokio::test]
async fn captured_added_inputs_match() {
    assert_added_inputs_directory(&corpus_root().join("added-inputs-20261208")).await;
}

/// Replay a `--drive-added-inputs` capture in the order it was taken, on one
/// simulator started from its baseline and subscribed as the capture was.
/// Its cases build on each other: the inputs the capture creates live until
/// its last cases remove them. In each step of a case, with each `XML` the
/// capture sent after it, and then in the rows that restored the case, the
/// simulator must send what vMix sent, whole: the replies, the pushed lines
/// and the documents in the order vMix sent them, and each document, meters
/// aside. The lines the simulator has pushed by the time of the next case
/// count with the restoration, and the document it serves then must be the
/// last the capture read in the case, meters aside. After the last case the
/// simulator must serve the baseline, byte for byte, and it must list no
/// request.
///
/// The order holds each pushed line between the two documents the capture
/// read it between, and so times what vMix does later than it replies. The
/// input a `RemoveInput` names is still listed in the document the capture
/// asked for 25 ms after the reply and gone from the one it asked for 100
/// ms after it: vMix pushed the `InputPlaying` line of the removal between
/// those two, and its `TALLY` line between the second and the next, asked
/// for 250 ms after the reply.
///
/// vMix makes the key of each input it creates, and so does the simulator.
/// The manifest lists, after each step, the inputs the capture had created.
/// Where it lists one for the first time, the simulator's document must
/// list an input of that number, whose key stands for vMix's from then on:
/// in the commands the replay sends, and in the lines and documents it
/// compares. The replay ends at a step that leaves no such input, since
/// nothing after it can name the input.
async fn assert_added_inputs_directory(directory: &std::path::Path) {
    let manifest = driving_manifest(directory, "driveAddedInputs");
    let transcript = captured_transcript(directory);
    let baseline =
        std::fs::read_to_string(directory.join("baseline.xml")).expect("added input baseline");
    let row = |value: &serde_json::Value| value.as_u64().expect("transcript row") as usize;
    let scenarios = manifest["scenarios"]
        .as_array()
        .expect("added input scenarios");
    let (simulator, mut stream, tally) = subscribed_simulator(&baseline).await;
    let mut mismatches = Vec::new();
    if tally != subscription_tally(&transcript) {
        mismatches.push(format!("subscribed tally {tally:?}"));
    }
    let first = row(&scenarios[0]["transcriptStart"]);
    let mut replay = Replay::from_row(&simulator, &mut stream, &transcript, first);
    // How many requests the simulator had listed before the case.
    let mut listed = 0;
    'capture: for scenario in scenarios {
        let name = scenario["name"].as_str().expect("scenario name");
        assert_eq!(scenario["restored"], true, "{name}");
        let (start, restoring, end) = (
            row(&scenario["transcriptStart"]),
            row(&scenario["restoreStart"]),
            row(&scenario["transcriptEnd"]),
        );
        let steps = scenario["steps"].as_array().expect("steps");
        let mut from = start;
        for (index, step) in steps.iter().enumerate() {
            let label = format!("{name} step {index}");
            // A step's rows end with its last sample, and those of a case's
            // last step with the last row before the restoration.
            let until = if index + 1 == steps.len() {
                restoring
            } else {
                let samples = step["samples"].as_array().expect("samples");
                row(&samples.last().expect("a sample")["transcriptRow"]) + 1
            };
            assert_eq!(
                sent_functions(&transcript[from..until]),
                [wire_line(&step["command"])],
                "{label}"
            );
            let replayed = replay.play(from..until).await;
            for input in step["added"].as_array().expect("added inputs") {
                let key = input["key"].as_str().expect("a key");
                if replay.keys.iter().any(|(captured, _)| captured == key) {
                    continue;
                }
                let number = input["number"].to_string();
                let simulated = replayed
                    .documents
                    .last()
                    .and_then(|document| input_keys(document).remove(&number));
                let Some(simulated) = simulated else {
                    mismatches.push(format!("{label}: no input {number} is listed"));
                    break 'capture;
                };
                replay.keys.push((key.to_owned(), simulated));
            }
            let captured = replay.captured(from..until);
            assert_eq!(captured.replies(), [wire_line(&step["reply"])], "{label}");
            mismatches.extend(replayed.mismatches(&label, &captured, Leeway::default()));
            from = until;
        }
        // The manifest lists the requests that restored the case with their
        // replies, and each line vMix pushed in the case.
        let captured = replay.captured(restoring..end);
        let restored_by = |field: &str| -> Vec<String> {
            scenario["restoredBy"]
                .as_array()
                .expect("restoration")
                .iter()
                .map(|request| wire_line(&request[field]))
                .collect()
        };
        assert_eq!(
            sent_functions(&transcript[restoring..end]),
            restored_by("command"),
            "{name}"
        );
        assert_eq!(captured.replies(), restored_by("reply"), "{name}");
        let case = replay.captured(start..end);
        assert_eq!(case.pushed(), wire_lines(&scenario["events"]), "{name}");
        let mut replayed = replay.play(restoring..end).await;
        let closing = replay.closing_document(end, &mut replayed.heard).await;
        let label = format!("{name} restore");
        mismatches.extend(replayed.mismatches(&label, &captured, Leeway::default()));
        let last = case.documents.last().expect("a document of the case");
        if normalise_meters(&closing) != normalise_meters(last) {
            mismatches.push(format!("{name}: the closing document differs"));
        }
        let uncharacterised = simulator.uncharacterised().await;
        if uncharacterised.len() > listed {
            mismatches.push(format!(
                "{name}: uncharacterised {:?}",
                &uncharacterised[listed..]
            ));
            listed = uncharacterised.len();
        }
    }
    if simulator.xml().await != baseline {
        mismatches.push("the baseline is not restored".to_owned());
    }
    assert!(
        mismatches.is_empty(),
        "added input conformance failures\n{}",
        mismatches.join("\n")
    );
}

#[tokio::test]
async fn captured_xml_pushes_match() {
    assert_xml_pushes_directory(&corpus_root().join("xml-pushes-20261208")).await;
}

/// Replay a `--drive-xml-pushes` capture in the order it was taken, on one
/// simulator started from its baseline and subscribed as the capture was.
/// Each trial wrote a FUNCTION and `XML` in one write, and so does the
/// replay; a trial of `overlay` then sends the `XML` the capture sent a
/// second later. In each trial the simulator must send what vMix sent, in
/// the order vMix sent it: the reply, each pushed line and each document,
/// meters aside, with the leeway [`Leeway::among`] gives the lines the
/// trial pushed. The lines the simulator has pushed by the time of the next
/// trial count with the trial, and the document it serves then must be the
/// last the capture read in the trial, meters aside. After the last trial
/// the simulator must serve the baseline, byte for byte, and it must list
/// no request.
///
/// So where a pushed line falls about the reply to the `XML` written with
/// the function is not compared, since vMix does not keep to one place
/// there. The document of that reply is compared: it is the baseline in
/// each of the 200 trials of `preview-input`, whose request names the input
/// already on Preview, and in each of the 20 trials of `overlay` it shows
/// the overlay as the function left it. The simulator writes a reply whole,
/// which [`Replay::receive`] requires of every reply to `XML`.
async fn assert_xml_pushes_directory(directory: &std::path::Path) {
    let manifest = driving_manifest(directory, "driveXmlPushes");
    let transcript = captured_transcript(directory);
    let baseline =
        std::fs::read_to_string(directory.join("baseline.xml")).expect("XML push baseline");
    let row = |value: &serde_json::Value| value.as_u64().expect("transcript row") as usize;
    let scenarios = manifest["scenarios"]
        .as_array()
        .expect("XML push scenarios");
    let (simulator, mut stream, tally) = subscribed_simulator(&baseline).await;
    let mut mismatches = Vec::new();
    if tally != subscription_tally(&transcript) {
        mismatches.push(format!("subscribed tally {tally:?}"));
    }
    let first = row(&scenarios[0]["transcriptStart"]);
    let mut replay = Replay::from_row(&simulator, &mut stream, &transcript, first);
    for scenario in scenarios {
        let name = scenario["name"].as_str().expect("scenario name");
        let trials = scenario["trials"].as_array().expect("trials");
        for (index, trial) in trials.iter().enumerate() {
            let label = format!("{name} trial {index}");
            let (start, end) = (row(&trial["transcriptStart"]), row(&trial["transcriptEnd"]));
            // The manifest lists what the rows hold: the FUNCTION written
            // with `XML`, its reply and each line vMix pushed.
            let captured = replay.captured(start..end);
            assert_eq!(
                captured_text(&transcript[start]),
                format!("{}XML\r\n", wire_line(&trial["command"])),
                "{label}"
            );
            assert_eq!(captured.replies(), [wire_line(&trial["reply"])], "{label}");
            let pushed: Vec<String> = trial["pushed"]
                .as_array()
                .expect("pushed lines")
                .iter()
                .map(|pushed| wire_line(&pushed["line"]))
                .collect();
            assert_eq!(captured.pushed(), pushed, "{label}");
            let leeway = Leeway::among(&captured.heard);
            let mut replayed = replay.play(start..end).await;
            let closing = replay.closing_document(end, &mut replayed.heard).await;
            mismatches.extend(replayed.mismatches(&label, &captured, leeway));
            let last = captured.documents.last().expect("a document of the trial");
            if normalise_meters(&closing) != normalise_meters(last) {
                mismatches.push(format!("{label}: the closing document differs"));
            }
        }
    }
    let uncharacterised = simulator.uncharacterised().await;
    if !uncharacterised.is_empty() {
        mismatches.push(format!("uncharacterised {uncharacterised:?}"));
    }
    if simulator.xml().await != baseline {
        mismatches.push("the baseline is not restored".to_owned());
    }
    assert!(
        mismatches.is_empty(),
        "XML push conformance failures\n{}",
        mismatches.join("\n")
    );
}

/// The manifest of the driving capture in `directory`, which must be of
/// `mode`, taken on a connection subscribed to TALLY and ACTS, complete and
/// restored.
fn driving_manifest(directory: &std::path::Path, mode: &str) -> serde_json::Value {
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("driving manifest"),
    )
    .expect("driving manifest JSON");
    assert_eq!(manifest["mode"], mode);
    assert_eq!(
        manifest["subscriptions"],
        serde_json::json!(["TALLY", "ACTS"])
    );
    assert_eq!(manifest["completed"], true);
    assert_eq!(manifest["restored"], true);
    manifest
}

/// The line vMix pushed as the capture subscribed to TALLY: the first line
/// it pushed on the capture's first connection.
fn subscription_tally(transcript: &[serde_json::Value]) -> String {
    transcript
        .iter()
        .find(|row| row["connection"] == 1 && row["kind"] == "event")
        .map(captured_text)
        .expect("the subscription's tally")
}

/// Start a simulator from `baseline` on a manual clock and connect to it
/// subscribed to TALLY and ACTS, as a driving capture was. Returns both with
/// the line the simulator pushed as the connection subscribed to TALLY.
async fn subscribed_simulator(baseline: &str) -> (SimServer, Client, String) {
    let simulator = SimServer::builder()
        .xml(baseline)
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("a simulator of the baseline");
    let mut stream = connect(simulator.local_addr())
        .await
        .expect("a connection to the simulator");
    let tally = subscribe_tally(&mut stream).await;
    subscribe_acts(&mut stream).await;
    (simulator, stream, tally)
}

/// A line a manifest lists, as it was on the wire.
fn wire_line(line: &serde_json::Value) -> String {
    format!("{}\r\n", line.as_str().expect("a captured line"))
}

/// The lines a manifest lists, as they were on the wire.
fn wire_lines(lines: &serde_json::Value) -> Vec<String> {
    lines
        .as_array()
        .expect("captured lines")
        .iter()
        .map(wire_line)
        .collect()
}

/// The FUNCTION lines `rows` sent, in order.
fn sent_functions(rows: &[serde_json::Value]) -> Vec<String> {
    rows.iter()
        .filter(|row| row["direction"] == "sent")
        .map(captured_text)
        .filter(|sent| sent.starts_with("FUNCTION "))
        .collect()
}

/// When transcript row `row` was sent or received, in nanoseconds of the
/// capture's clock.
fn row_time(row: &serde_json::Value) -> u64 {
    row["elapsedNs"].as_u64().expect("row time")
}

/// What vMix or the simulator sent a connection, piece by piece.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Heard {
    /// The reply to a command other than `XML`.
    Reply(String),
    /// A `TALLY` or `ACTS` line that no command asked for.
    Pushed(String),
    /// The reply to an `XML`. Its document is the next of the span's.
    Document,
}

/// What a replay leaves out as it compares a span, each on a capture's
/// evidence that vMix does not keep to it. Without any of it a span is
/// compared whole: its replies, pushed lines and documents in the order the
/// connection was sent them, and each document, meters aside.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Leeway {
    /// The place of a reply among the lines pushed between two documents.
    /// [`Leeway::among`] names the lines it is for.
    replies_apart: bool,
    /// How many times a `TALLY` line is pushed in a row: each run of
    /// identical `TALLY` lines counts as one line. [`Leeway::among`] names
    /// the lines it is for.
    tally_runs_as_one: bool,
    /// The place of a pushed line about the first document after a reply: a
    /// line pushed next after that document counts as pushed before it.
    /// [`Leeway::among`] names the lines it is for.
    first_document_apart: bool,
    /// The documents [`Span::unsettled`] numbers, which vMix served while
    /// it was at work, and the place of a pushed line among them.
    ///
    /// How long vMix is at work is not constant. In `bus-inputs-20261208`
    /// it had pushed the lines of the cut of `cut-direct-input-zero` by the
    /// document the capture asked for 25 ms after the reply, which shows
    /// the cut. It pushed those of `cut-direct-input-missing` after that
    /// document, which does not show the cut, and before the one asked for
    /// 100 ms after the reply, which does.
    unsettled_apart: bool,
}

impl Leeway {
    /// The leeway the captures show the pushed lines among `heard` to need,
    /// where `heard` is of a span in which a capture sent one function at a
    /// time.
    ///
    /// vMix keeps a reply's place among the lines it pushes. Throughout
    /// `bus-inputs-20261208` it wrote the line of a level or of a mute
    /// before the reply and the lines of Program and Preview after it, and
    /// in each of the 200 trials of `preview-input` in `xml-pushes-20261208`
    /// it wrote the `TALLY` line after the reply. Two kinds of line are the
    /// exceptions, and a span that holds one is compared with its replies
    /// apart. vMix wrote the lines of a mix's buses after the reply seven
    /// times in `bus-inputs-20261208` and before it once, as it restored
    /// `preview-input-zero-mix`. It wrote the first `TALLY` line of an
    /// overlay function before the reply as it restored
    /// `overlay-input-minus-one` there and in 6 of the 20 trials of
    /// `overlay` in `xml-pushes-20261208`, and after the reply in the other
    /// 19 runs of the two captures.
    ///
    /// An overlay function pushes its `ACTS` line among repeats of one
    /// `TALLY` line, and not at one place among them. In the 13 runs of
    /// `OverlayInputAllOff` in those captures vMix wrote the `TALLY` line 17
    /// times: with the `ACTS` line after 15 of them as it restored
    /// `overlay-input-zero` and `overlay-input-missing`, after 16 as it
    /// restored `overlay-input-minus-one`, and after 11 to 16 in the ten
    /// trials of `overlay` that sent the function. Such a span is compared
    /// with each run of identical `TALLY` lines as one line, which leaves a
    /// `TALLY` line on either side of the `ACTS` line in each of the 26
    /// runs.
    ///
    /// The captures asked for the first document after a reply with the
    /// request or as they read the reply, and vMix served it while it could
    /// still be pushing what the request did. Two kinds of line show it on
    /// either side of that document, and a span that holds one is compared
    /// without their place about it. One is the `TALLY` line vMix pushes
    /// with no `ACTS` line, for a request that leaves each bus as it was:
    /// in `xml-pushes-20261208` vMix wrote that of a `PreviewInput` before
    /// the document asked for with it in 194 trials and after it in 6, and
    /// in `bus-inputs-20261208` it wrote that of `preview-input-zero` before
    /// the first document and that of `preview-input-missing` after it. The
    /// other is the lines of an overlay function: in each of the 10 trials
    /// that sent `OverlayInputAllOff` vMix wrote 4 to 8 of the `TALLY` lines
    /// after the document asked for with it, and in 5 of them one between
    /// the header and the document.
    fn among(heard: &[Heard]) -> Self {
        let pushed = |start: &str| {
            heard
                .iter()
                .any(|heard| matches!(heard, Heard::Pushed(line) if line.starts_with(start)))
        };
        let overlay = pushed("ACTS OK Overlay");
        Self {
            replies_apart: overlay
                || pushed("ACTS OK InputMix")
                || pushed("ACTS OK InputPreviewMix"),
            tally_runs_as_one: overlay,
            first_document_apart: overlay || !pushed("ACTS "),
            unsettled_apart: false,
        }
    }

    /// `heard` as a replay compares it with this leeway, where `unsettled`
    /// numbers the documents [`Leeway::unsettled_apart`] leaves out.
    fn compared(self, heard: &[Heard], unsettled: &std::ops::Range<usize>) -> Vec<Heard> {
        let mut heard = heard.to_vec();
        if self.first_document_apart {
            // Whether a reply has come since the last document.
            let mut replied = false;
            let mut at = 0;
            while at < heard.len() {
                match heard[at] {
                    Heard::Reply(_) => replied = true,
                    Heard::Document if replied => {
                        replied = false;
                        let pushed = heard[at + 1..]
                            .iter()
                            .take_while(|heard| matches!(heard, Heard::Pushed(_)))
                            .count();
                        heard[at..=at + pushed].rotate_left(1);
                        at += pushed;
                    }
                    Heard::Pushed(_) | Heard::Document => {}
                }
                at += 1;
            }
        }
        let mut documents = 0;
        heard.retain(|heard| {
            if *heard != Heard::Document {
                return true;
            }
            documents += 1;
            !unsettled.contains(&(documents - 1))
        });
        if self.replies_apart {
            for stretch in heard.split_mut(|heard| *heard == Heard::Document) {
                // The sort is stable: the replies keep their order, and the
                // pushed lines theirs.
                stretch.sort_by_key(|heard| matches!(heard, Heard::Pushed(_)));
            }
        }
        if self.tally_runs_as_one {
            heard.dedup_by(|line, kept| {
                line == kept && matches!(line, Heard::Pushed(line) if line.starts_with("TALLY "))
            });
        }
        heard
    }
}

/// What a connection was sent over a span of a capture's rows, or over the
/// replay of those rows.
#[derive(Default)]
struct Span {
    /// What it was sent, in the order it arrived.
    heard: Vec<Heard>,
    /// The document of each reply to `XML`.
    documents: Vec<String>,
}

impl Span {
    /// The replies to commands other than `XML`, in order.
    fn replies(&self) -> Vec<&str> {
        self.heard
            .iter()
            .filter_map(|heard| match heard {
                Heard::Reply(line) => Some(line.as_str()),
                Heard::Pushed(_) | Heard::Document => None,
            })
            .collect()
    }

    /// The pushed lines, in order.
    fn pushed(&self) -> Vec<&str> {
        self.heard
            .iter()
            .filter_map(|heard| match heard {
                Heard::Pushed(line) => Some(line.as_str()),
                Heard::Reply(_) | Heard::Document => None,
            })
            .collect()
    }

    /// The documents vMix served while it was at work on what the span
    /// asked of it: those between the first document after the span's first
    /// reply and the first from which each is as the last one is, meters
    /// aside.
    ///
    /// The first document after the reply is none of them. A capture asks
    /// for it as it reads the reply, and vMix served it before it began:
    /// that document shows no cut in any of the seven spans of
    /// `bus-inputs-20261208` in which a `CutDirect` made one.
    fn unsettled(&self) -> std::ops::Range<usize> {
        let before = self
            .heard
            .iter()
            .take_while(|heard| !matches!(heard, Heard::Reply(_)))
            .filter(|heard| **heard == Heard::Document)
            .count();
        let settled = settled_from(&self.documents);
        (before + 1).min(settled)..settled
    }

    /// How `self`, what the simulator sent as a span was replayed, differs
    /// from `captured`, what vMix sent in it: in its replies, pushed lines
    /// and documents and their order, and in each document, meters aside,
    /// but for what `leeway` leaves out.
    fn mismatches(&self, label: &str, captured: &Self, leeway: Leeway) -> Vec<String> {
        assert_eq!(
            self.documents.len(),
            captured.documents.len(),
            "{label}: a document for each XML"
        );
        let unsettled = if leeway.unsettled_apart {
            captured.unsettled()
        } else {
            0..0
        };
        let mut mismatches = Vec::new();
        let actual = leeway.compared(&self.heard, &unsettled);
        let expected = leeway.compared(&captured.heard, &unsettled);
        if actual != expected {
            mismatches.push(format!(
                "{label}: lines differ\nactual {actual:?}\nexpected {expected:?}"
            ));
        }
        let documents = self.documents.iter().zip(&captured.documents);
        for (number, (actual, expected)) in documents.enumerate() {
            let (actual, expected) = (normalise_meters(actual), normalise_meters(expected));
            if actual != expected && !unsettled.contains(&number) {
                mismatches.push(format!(
                    "{label}: document {number} differs\n{}",
                    first_difference(&actual, &expected)
                ));
            }
        }
        mismatches
    }
}

/// The number of the first of `documents` from which each equals the last,
/// meters aside.
fn settled_from(documents: &[String]) -> usize {
    let last = documents.last().map(|document| normalise_meters(document));
    documents
        .iter()
        .rposition(|document| Some(normalise_meters(document)) != last)
        .map_or(0, |unsettled| unsettled + 1)
}

/// Where two documents first differ: each from the start of the element
/// that holds the place, for 80 characters.
fn first_difference(actual: &str, expected: &str) -> String {
    let same: usize = actual
        .chars()
        .zip(expected.chars())
        .take_while(|(actual, expected)| actual == expected)
        .map(|(shared, _)| shared.len_utf8())
        .sum();
    let from = actual[..same].rfind('<').unwrap_or(0);
    let shown = |document: &str| document[from..].chars().take(80).collect::<String>();
    format!("actual {:?}\nexpected {:?}", shown(actual), shown(expected))
}

/// `text` with each key vMix gave an input a capture created replaced by the
/// key the simulator gave its own: as a document writes a key, and as the
/// captures' FUNCTION lines do, with `%2D` for each hyphen.
fn rekeyed(text: &str, keys: &[(String, String)]) -> String {
    let escaped = |key: &str| key.replace('-', "%2D");
    keys.iter()
        .fold(text.to_owned(), |text, (captured, simulated)| {
            text.replace(captured, simulated)
                .replace(&escaped(captured), &escaped(simulated))
        })
}

/// The replay of a capture's rows on a simulator, on the capture's clock.
struct Replay<'a> {
    simulator: &'a SimServer,
    stream: &'a mut Client,
    transcript: &'a [serde_json::Value],
    /// The time of the capture the simulator's clock stands at, in
    /// nanoseconds.
    now: u64,
    /// The key vMix gave each input the capture created, with the key the
    /// simulator gave the input it created in its place.
    keys: Vec<(String, String)>,
}

impl<'a> Replay<'a> {
    /// A replay of `transcript` whose simulator's clock stands at the time
    /// of row `row`.
    fn from_row(
        simulator: &'a SimServer,
        stream: &'a mut Client,
        transcript: &'a [serde_json::Value],
        row: usize,
    ) -> Self {
        Self {
            simulator,
            stream,
            transcript,
            now: row_time(&transcript[row]),
            keys: Vec::new(),
        }
    }

    /// Advance the simulator's clock to the time `at` of the capture.
    async fn advance_to(&mut self, at: u64) {
        let ahead = at
            .checked_sub(self.now)
            .expect("rows in the order of their times");
        self.simulator.advance(Duration::from_nanos(ahead)).await;
        self.now = at;
    }

    /// What vMix sent in rows `span`, with each key it gave an input the
    /// capture created replaced by the simulator's.
    fn captured(&self, span: std::ops::Range<usize>) -> Span {
        let mut captured = Span::default();
        let received = self.transcript[span]
            .iter()
            .filter(|row| row["direction"] == "received");
        for row in received {
            let text = rekeyed(&captured_text(row), &self.keys);
            match row["kind"].as_str() {
                Some("event") => captured.heard.push(Heard::Pushed(text)),
                Some("xmlBody") => {
                    captured.heard.push(Heard::Document);
                    captured.documents.push(text);
                }
                Some("reply") if !text.starts_with("XML ") => {
                    captured.heard.push(Heard::Reply(text));
                }
                _ => {}
            }
        }
        captured
    }

    /// Send what rows `span` sent, each row in one write, and return what
    /// the simulator sent back.
    ///
    /// A FUNCTION is sent when [`function_send_time`] says. An `XML` is sent
    /// when the capture had the document it asked for: vMix made the
    /// document at some time after the query, which a capture cannot place,
    /// and the simulator must serve it by the time the capture held it. A
    /// driving capture reads its connection only as it asks for a document,
    /// so the row of a pushed line holds the time of that read, which may
    /// be long after vMix pushed the line. What the capture fixes is the
    /// two documents the line came between, and between those the replay
    /// must hear it.
    async fn play(&mut self, span: std::ops::Range<usize>) -> Span {
        let transcript = self.transcript;
        let mut replayed = Span::default();
        for index in span {
            let row = &transcript[index];
            if row["direction"] != "sent" {
                continue;
            }
            let captured = captured_text(row);
            let at = if captured == "XML\r\n" {
                transcript[index..]
                    .iter()
                    .find(|row| row["kind"] == "xmlBody")
                    .map(row_time)
                    .expect("the document the capture asked for")
            } else {
                function_send_time(transcript, index)
            };
            self.advance_to(at).await;
            let sent = rekeyed(&captured, &self.keys);
            self.stream
                .get_mut()
                .write_all(sent.as_bytes())
                .await
                .expect("captured command");
            for line in sent.split("\r\n").filter(|line| !line.is_empty()) {
                let prefix = format!("{} ", line.split(' ').next().expect("command word"));
                if let Some(document) = self.receive(&prefix, &mut replayed.heard).await {
                    replayed.heard.push(Heard::Document);
                    replayed.documents.push(document);
                }
            }
        }
        replayed
    }

    /// Read the reply that starts with `prefix`. The lines pushed before it
    /// go to `heard`, and so does the reply, unless it is a reply to `XML`:
    /// then its document is returned, which must be one whole document, with
    /// no line pushed between the header and it or inside it.
    async fn receive(&mut self, prefix: &str, heard: &mut Vec<Heard>) -> Option<String> {
        let mut pushed = Vec::new();
        let reply = receive_reply(self.stream, prefix, &mut pushed)
            .await
            .expect("a reply");
        heard.extend(pushed.into_iter().map(Heard::Pushed));
        if prefix != "XML " {
            heard.push(Heard::Reply(
                String::from_utf8(reply).expect("a UTF-8 reply"),
            ));
            return None;
        }
        let document = xml_body(&reply);
        assert!(
            document.starts_with("<vmix>") && document.ends_with("</vmix>\r\n"),
            "a reply to XML is one whole document"
        );
        Some(document.to_owned())
    }

    /// Advance the simulator's clock to the time of row `row` and return
    /// the document it serves then, asked for with an `XML` of the replay's
    /// own. The lines the simulator pushed by then go to `heard`.
    async fn closing_document(&mut self, row: usize, heard: &mut Vec<Heard>) -> String {
        self.advance_to(row_time(&self.transcript[row])).await;
        self.stream
            .get_mut()
            .write_all(b"XML\r\n")
            .await
            .expect("closing XML");
        self.receive("XML ", heard)
            .await
            .expect("the closing document")
    }
}

/// Replay the rows with which a capture restored its project after a
/// scenario: rows `span`, the commands the capture tool sent after the
/// scenario's last snapshot with what vMix answered and pushed. `replay`
/// carries on from the scenario, its clock at that snapshot. What the
/// simulator sends must match what vMix sent, as [`Span::mismatches`]
/// compares the two with `leeway`.
async fn replay_restore(
    name: &str,
    replay: &mut Replay<'_>,
    span: std::ops::Range<usize>,
    leeway: Leeway,
) -> Vec<String> {
    let captured = replay.captured(span.clone());
    let replayed = replay.play(span).await;
    replayed.mismatches(&format!("{name} restore"), &captured, leeway)
}

fn input_key_for_title(xml: &str, title: &str) -> Option<String> {
    for input in xml.split("<input ").skip(1) {
        let header = input.split('>').next()?;
        if header.contains(&format!("title=\"{title}\"")) {
            return Some(header.split("key=\"").nth(1)?.split('"').next()?.to_owned());
        }
    }
    None
}

#[tokio::test]
async fn captured_catalog_commands_and_xml_match() {
    let directory = corpus_root().join("catalog-20261123");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("catalog manifest"),
    )
    .expect("catalog JSON");
    let captured_key = manifest["createdKey"]
        .as_str()
        .expect("captured new input key");
    let baseline =
        std::fs::read_to_string(directory.join("baseline.xml")).expect("catalog baseline");
    let simulator = SimServer::builder()
        .xml(&baseline)
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("catalog simulator");
    let mut stream = connect(simulator.local_addr())
        .await
        .expect("catalog stream");
    let mut events = Vec::new();
    command(&mut stream, "SUBSCRIBE TALLY")
        .await
        .expect("subscribe tally");
    let mut initial = String::new();
    stream.read_line(&mut initial).await.expect("initial tally");
    command(&mut stream, "SUBSCRIBE ACTS")
        .await
        .expect("subscribe acts");
    for (request, snapshot, wait) in [
        (
            "FUNCTION AddInput Value=Colour|%23FF0000".to_owned(),
            "added.xml",
            200,
        ),
        ("rename".to_owned(), "renamed.xml", 100),
        ("remove".to_owned(), "restored.xml", 200),
    ] {
        let request = match request.as_str() {
            "rename" => format!(
                "FUNCTION SetInputName Input={}&Value=Capture%20Colour",
                input_key_for_title(&simulator.xml().await, "Colour").expect("new input key")
            ),
            "remove" => format!(
                "FUNCTION RemoveInput Input={}",
                input_key_for_title(&simulator.xml().await, "Capture Colour")
                    .expect("renamed input key")
            ),
            _ => request,
        };
        stream
            .get_mut()
            .write_all(format!("{request}\r\n").as_bytes())
            .await
            .expect("catalog send");
        let reply = receive_reply(&mut stream, "FUNCTION ", &mut events)
            .await
            .expect("catalog reply");
        assert_eq!(reply, b"FUNCTION OK Completed\r\n");
        simulator.advance(Duration::from_millis(wait)).await;
        stream
            .get_mut()
            .write_all(b"XML\r\n")
            .await
            .expect("catalog XML request");
        let actual = receive_reply(&mut stream, "XML ", &mut events)
            .await
            .expect("catalog XML");
        let actual = xml_body(&actual);
        let expected = std::fs::read_to_string(directory.join(snapshot)).expect("catalog snapshot");
        let expected = if snapshot == "restored.xml" {
            expected
        } else {
            let title = if snapshot == "added.xml" {
                "Colour"
            } else {
                "Capture Colour"
            };
            let actual_key = input_key_for_title(actual, title).expect("simulated created key");
            expected.replace(captured_key, &actual_key)
        };
        assert_eq!(
            normalise_meters(actual),
            normalise_meters(&expected),
            "{snapshot}"
        );
    }
    let transcript = captured_transcript(&directory);
    let expected_events: Vec<_> = transcript
        .iter()
        .filter(|row| row["kind"] == "event")
        .map(|row| String::from_utf8(captured_bytes(row)).expect("catalog event"))
        .collect();
    // The subscription's initial tally was consumed before collecting operation events.
    let expected_events = expected_events
        .strip_prefix(&[initial])
        .unwrap_or(&expected_events);
    assert_eq!(events, expected_events, "catalog event order");
    assert_eq!(simulator.uncharacterised().await, Vec::<String>::new());
}

/// The documents of `disposable-catalog-20261123`, whose transcript a
/// recovery run overwrote (`capture-gap.json`): its steps are driven and
/// each document compared, not its pushes. Removing the Program input of two
/// left Program on 1, and Preview followed its input from 2 to 1.
#[tokio::test]
async fn captured_disposable_catalog_documents_match() {
    let directory = corpus_root().join("disposable-catalog-20261123");
    let read = |name: &str| std::fs::read_to_string(directory.join(name)).expect(name);
    let manifest: serde_json::Value =
        serde_json::from_str(&read("manifest.json")).expect("catalog JSON");
    let captured_key = manifest["createdKey"].as_str().expect("created key");
    let baseline = read("baseline.xml");
    let simulator = SimServer::builder()
        .xml(&baseline)
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("catalog simulator");
    let mut stream = connect(simulator.local_addr()).await.expect("stream");
    for (request, snapshot, wait) in [
        ("FUNCTION AddInput Value=Colour|%23FF0000", "added.xml", 200),
        ("rename", "renamed.xml", 100),
        ("remove", "restored.xml", 200),
    ] {
        let request = match request {
            "rename" => format!(
                "FUNCTION SetInputName Input={}&Value=Capture%20Colour",
                input_key_for_title(&simulator.xml().await, "Colour").expect("new input key")
            ),
            "remove" => format!(
                "FUNCTION RemoveInput Input={}",
                input_key_for_title(&simulator.xml().await, "Capture Colour")
                    .expect("renamed input key")
            ),
            request => request.to_owned(),
        };
        assert_eq!(
            command(&mut stream, &request).await.expect("reply"),
            b"FUNCTION OK Completed\r\n"
        );
        simulator.advance(Duration::from_millis(wait)).await;
        let actual = simulator.xml().await;
        let expected = read(snapshot);
        let expected = if snapshot == "restored.xml" {
            // The placeholder vMix created has a key of its own, which the
            // simulator generates differently: the second input's.
            let key_of_second = |xml: &str| {
                xml.split("key=\"")
                    .nth(2)
                    .and_then(|rest| rest.split('"').next())
                    .expect("second input key")
                    .to_owned()
            };
            expected.replace(&key_of_second(&expected), &key_of_second(&actual))
        } else {
            let title = if snapshot == "added.xml" {
                "Colour"
            } else {
                "Capture Colour"
            };
            let actual_key = input_key_for_title(&actual, title).expect("simulated created key");
            expected.replace(captured_key, &actual_key)
        };
        for element in ["active", "preview"] {
            assert_eq!(
                xml_element(&actual, element),
                xml_element(&expected, element),
                "{snapshot} {element}"
            );
        }
        assert_eq!(
            normalise_meters(&actual),
            normalise_meters(&expected),
            "{snapshot}"
        );
    }
    assert_eq!(xml_element(&simulator.xml().await, "preview"), "1");
    assert_eq!(simulator.uncharacterised().await, Vec::<String>::new());
}

#[tokio::test]
#[ignore = "drives a disposable vMix: requires VMIX_HOST and VMIX_CONFORMANCE_DRIVE=1"]
async fn live_driving_conformance() {
    assert_eq!(
        std::env::var("VMIX_CONFORMANCE_DRIVE").as_deref(),
        Ok("1"),
        "Driving requires VMIX_CONFORMANCE_DRIVE=1 on a disposable vMix that is not in production use"
    );
    let host = std::env::var("VMIX_HOST").expect("VMIX_HOST required");
    let port = std::env::var("VMIX_PORT").unwrap_or_else(|_| "8099".into());
    let output = unique_live_output();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/vmix-capture.py");
    for (flag, name) in [("--drive", "functions"), ("--drive-events", "events")] {
        let destination = output.join(name);
        let status = std::process::Command::new("python3")
            .arg(&script)
            .args(["--host", &host, "--port", &port, "--output"])
            .arg(&destination)
            .arg(flag)
            .status()
            .expect("launch restoration-verified capture");
        assert!(
            status.success(),
            "live capture or restoration failed, inspect {}",
            destination.display()
        );
        if flag == "--drive" {
            assert_driving_directory(&destination).await;
        } else {
            assert_events_directory(&destination).await;
        }
    }
}

#[tokio::test]
async fn captured_addressing_and_bus_precedence_match() {
    let directory = corpus_root().join("edges-20261123");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("edges manifest"),
    )
    .expect("edges JSON");
    let baseline = std::fs::read_to_string(directory.join("baseline.xml")).expect("edges baseline");
    for scenario in manifest["scenarios"].as_array().expect("edges scenarios") {
        let Some(commands) = scenario["commands"].as_array() else {
            continue;
        };
        let name = scenario["name"].as_str().expect("case name");
        let simulator = SimServer::builder()
            .xml(&baseline)
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("edge simulator");
        let mut stream = connect(simulator.local_addr())
            .await
            .expect("edge connection");
        let mut events = Vec::new();
        for (index, request) in commands.iter().enumerate() {
            let request = request.as_str().expect("edge request");
            stream
                .get_mut()
                .write_all(format!("{request}\r\n").as_bytes())
                .await
                .expect("edge send");
            let prefix = format!("{} ", request.split(' ').next().expect("prefix"));
            let reply = receive_reply(&mut stream, &prefix, &mut events)
                .await
                .expect("edge reply");
            assert_eq!(
                reply,
                format!(
                    "{}\r\n",
                    scenario["replies"][index].as_str().expect("captured reply")
                )
                .as_bytes(),
                "{name}"
            );
        }
        simulator.advance(Duration::from_millis(200)).await;
        stream
            .get_mut()
            .write_all(b"TALLY\r\n")
            .await
            .expect("edge tally query");
        let tally = receive_reply(&mut stream, "TALLY ", &mut events)
            .await
            .expect("edge tally");
        assert_eq!(
            tally,
            format!(
                "{}\r\n",
                scenario["tally"].as_str().expect("captured tally")
            )
            .as_bytes(),
            "{name}"
        );
        let actual = command(&mut stream, "XML").await.expect("edge XML");
        let expected =
            std::fs::read_to_string(directory.join(format!("{name}.xml"))).expect("edge snapshot");
        assert_eq!(
            normalise_meters(xml_body(&actual)),
            normalise_meters(&expected),
            "{name}"
        );
        assert_eq!(
            simulator.uncharacterised().await,
            Vec::<String>::new(),
            "{name}"
        );
    }
}

#[tokio::test]
async fn captured_line_endings_encoding_and_quit_match() {
    let directory = corpus_root().join("edges-20261123");
    let transcript = captured_transcript(&directory);
    let baseline = std::fs::read_to_string(directory.join("baseline.xml")).expect("edges baseline");
    for identity in 2..=6 {
        let simulator = SimServer::builder()
            .xml(&baseline)
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("framing simulator");
        let mut stream = connect(simulator.local_addr())
            .await
            .expect("framing stream");
        let rows: Vec<_> = transcript
            .iter()
            .filter(|row| row["connection"] == identity)
            .collect();
        for row in &rows {
            if row["kind"] == "banner" {
                continue;
            }
            let bytes = captured_bytes(row);
            if row["direction"] == "sent" {
                stream
                    .get_mut()
                    .write_all(&bytes)
                    .await
                    .expect("raw request");
            } else {
                let mut reply = vec![0; bytes.len()];
                tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut reply))
                    .await
                    .expect("captured reply deadline")
                    .expect("raw response");
                assert_eq!(reply, bytes, "captured connection {identity}");
            }
        }
        if identity == 3 {
            let mut byte = [0];
            assert!(
                tokio::time::timeout(Duration::from_millis(400), stream.read(&mut byte))
                    .await
                    .is_err(),
                "unterminated command produced a reply"
            );
        }
    }
}

#[tokio::test]
async fn captured_cut_during_fade_timeline_matches() {
    replay_exact_timeline("cut-during-fade-20261123", false).await;
}

#[tokio::test]
async fn captured_gaps_timeline_matches() {
    replay_exact_timeline("gaps-20261206", false).await;
}

/// The `volume-fade` scenario of `drive-20261123-corrected` read the
/// document while the fader moved: each snapshot matches.
#[tokio::test]
async fn captured_volume_fade_snapshots_match() {
    let directory = corpus_root().join("drive-20261123-corrected");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("driving manifest"),
    )
    .expect("manifest JSON");
    let scenario = manifest["scenarios"]
        .as_array()
        .expect("captured scenarios")
        .iter()
        .find(|scenario| scenario["name"] == "volume-fade")
        .expect("the volume-fade scenario");
    let baseline = std::fs::read_to_string(directory.join("baseline.xml")).expect("baseline");
    let simulator = SimServer::builder()
        .xml(&baseline)
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("scenario simulator");
    let mut stream = connect(simulator.local_addr())
        .await
        .expect("scenario connection");
    let request = format!(
        "FUNCTION {} {}",
        scenario["function"].as_str().expect("function"),
        scenario["parameters"].as_str().expect("parameters")
    );
    assert_eq!(
        command(&mut stream, &request)
            .await
            .expect("function reply"),
        b"FUNCTION OK Completed\r\n"
    );
    let mut elapsed = 0;
    for snapshot in scenario["snapshots"].as_array().expect("snapshots") {
        let at = snapshot["elapsedNs"].as_u64().expect("snapshot time");
        simulator.advance(Duration::from_nanos(at - elapsed)).await;
        elapsed = at;
        let file = snapshot["file"].as_str().expect("snapshot path");
        let expected = std::fs::read_to_string(directory.join(file)).expect("captured snapshot");
        let actual = command(&mut stream, "XML").await.expect("snapshot XML");
        assert_eq!(
            normalise_meters(xml_body(&actual)),
            normalise_meters(&expected),
            "{file}"
        );
    }
    assert!(simulator.uncharacterised().await.is_empty());
}

/// The values the fades of `volume-fades-20261206` published on their way
/// that the model does not reproduce exactly, with the model's value: vMix's
/// exact accumulation is unknown. Each lies within [`FADE_LEVEL_TOLERANCE`]
/// of the model's level; the other 44 match exactly.
const FADE_LAST_DIGIT_DIFFERENCES: &[(&str, &str, &str)] = &[
    ("down-500ms", "0.08090848", "0.08090851"),
    ("down-1000ms", "0.08090887", "0.08090891"),
    ("down-2000ms", "0.1093121", "0.1093122"),
    ("down-2000ms", "0.09150559", "0.09150562"),
    ("down-2000ms", "0.07596858", "0.07596861"),
    ("up-1000ms", "0.08090863", "0.08090866"),
    ("up-1000ms", "0.1296", "0.1296001"),
    ("to-zero-500ms", "0.02560003", "0.02560002"),
    // The single-precision leftover just before the fade lands on 0.
    ("to-zero-500ms", "2.36251E-28", "5.427133E-29"),
];

/// How far, as a fader level, a published value may lie from the model's.
const FADE_LEVEL_TOLERANCE: f64 = 1e-4;

/// One published fader level: when, in milliseconds after the
/// acknowledgment, and the value its `ACTS OK InputVolume` event carried.
struct FadePublish {
    at: f64,
    value: String,
}

/// The fader levels of a fade from `start` to `target` over `milliseconds`
/// after each frame, ending with the target, as the model computes them:
/// one single-precision step a frame, computed in double precision.
fn fade_levels(start: f64, target: f64, milliseconds: u64) -> Vec<f32> {
    let step = ((target - start) * (1000.0 / 30.0) / milliseconds as f64) as f32;
    let target = target as f32;
    let mut level = start as f32;
    let mut levels = vec![level];
    while level != target {
        let next = level + step;
        let passed = if step < 0.0 {
            next <= target
        } else {
            next >= target
        };
        level = if passed { target } else { next };
        levels.push(level);
    }
    levels
}

/// The share of full gain a fader at `level` passes, as vMix computes it.
fn fade_share(level: f32) -> f32 {
    f64::from(level / 100.0).powi(4) as f32
}

/// `value` as .NET's `G7` format writes it.
fn g7(value: f32) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    let value = f64::from(value);
    let scientific = format!("{value:.6e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("an exponent");
    let exponent: i32 = exponent.parse().expect("a whole exponent");
    if !(-4..=6).contains(&exponent) {
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!("{mantissa}E{sign}{:02}", exponent.abs());
    }
    let decimals = usize::try_from(6 - exponent).expect("at most ten decimals");
    let fixed = format!("{value:.decimals$}");
    if fixed.contains('.') {
        fixed.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        fixed
    }
}

/// The fader level that published `value` passes.
fn published_level(value: &str) -> f64 {
    100.0 * value.parse::<f64>().expect("a published value").powf(0.25)
}

/// Check that `publishes` of the fade `scenario` from `start` to `target`
/// over `milliseconds` behave as the model has them, and return, for each
/// publish before the last, the frames after which the model's level is
/// the published one:
/// (a) each value is the model's level after some whole number of frames,
/// within [`FADE_LEVEL_TOLERANCE`], the frame counts increasing, or is the
/// target; (b) successive publishes are 100 ms to 120 ms apart; (c) each
/// before the last is published within 40 ms of its frame; (d) the target
/// is published last, and only last; (e) a fade to the current level
/// publishes nothing.
fn assert_fade_publishes(
    scenario: &str,
    (start, target, milliseconds): (f64, f64, u64),
    publishes: &[FadePublish],
) -> Vec<usize> {
    let levels = fade_levels(start, target, milliseconds);
    let Some((last, earlier)) = publishes.split_last() else {
        assert_eq!(start, target, "{scenario}: (d) the target is published");
        return Vec::new();
    };
    assert_ne!(
        start, target,
        "{scenario}: (e) a fade to the current level publishes nothing"
    );
    assert_eq!(
        published_level(&last.value),
        target,
        "{scenario}: (d) the target is published last"
    );
    let on_the_way = &levels[..levels.len() - 1];
    let mut frames: Vec<usize> = Vec::new();
    for publish in earlier {
        let level = published_level(&publish.value);
        assert_ne!(
            level, target,
            "{scenario}: (d) only the last publish is the target"
        );
        let (frame, distance) = on_the_way
            .iter()
            .map(|model| (f64::from(*model) - level).abs())
            .enumerate()
            .min_by(|left, right| left.1.total_cmp(&right.1))
            .expect("a level on the way");
        assert!(
            distance <= FADE_LEVEL_TOLERANCE,
            "{scenario}: (a) {} is {distance} from the model's level after {frame} frames",
            publish.value
        );
        assert!(
            frames.last().is_none_or(|previous| *previous < frame),
            "{scenario}: (a) the frame counts increase at {}",
            publish.value
        );
        let frame_time = frame as f64 * 1000.0 / 30.0;
        assert!(
            (frame_time - publish.at).abs() <= 40.0,
            "{scenario}: (c) {} published at {} ms, frame {frame} at {frame_time} ms",
            publish.value,
            publish.at
        );
        frames.push(frame);
    }
    for pair in publishes.windows(2) {
        let interval = pair[1].at - pair[0].at;
        assert!(
            (100.0..=120.0).contains(&interval),
            "{scenario}: (b) publishes {interval} ms apart at {} ms",
            pair[1].at
        );
    }
    frames
}

/// `volume-fades-20261206` published each fader level on a timer that
/// jitters, so it cannot be replayed byte for byte: its publishes, and the
/// simulator's for the same fades, are checked against the model instead.
#[tokio::test]
async fn captured_volume_fades_follow_the_model() {
    let directory = corpus_root().join("volume-fades-20261206");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("fade manifest"),
    )
    .expect("manifest JSON");
    assert_eq!(manifest["completed"], true);
    assert_eq!(manifest["restored"], true);
    let baseline = std::fs::read_to_string(directory.join("baseline.xml")).expect("baseline");
    let transcript = captured_transcript(&directory);
    let mut differences = Vec::new();
    for scenario in manifest["scenarios"]
        .as_array()
        .expect("captured scenarios")
    {
        let name = scenario["name"].as_str().expect("scenario name");
        let start = scenario["startLevel"].as_f64().unwrap_or(100.0);
        let target = scenario["targetLevel"].as_f64().expect("target level");
        let milliseconds = scenario["durationMs"].as_u64().expect("duration");
        let command_text = scenario["command"].as_str().expect("command");
        let index = |key: &str| {
            usize::try_from(scenario[key].as_u64().expect("transcript row")).expect("row index")
        };
        let rows = &transcript[index("fadeStart")..index("transcriptEnd")];
        assert_eq!(
            String::from_utf8(captured_bytes(&rows[0])).expect("UTF-8 command"),
            format!("{command_text}\r\n"),
            "{name}: the fade's row"
        );
        let acknowledged = rows
            .iter()
            .find(|row| row["kind"] == "reply")
            .and_then(|row| row["elapsedNs"].as_u64())
            .expect("the fade's reply");
        // The fade's rows end where the restoration's SetVolume begins.
        let captured: Vec<FadePublish> = rows
            .iter()
            .take_while(|row| {
                row["direction"] != "sent"
                    || !captured_bytes(row).starts_with(b"FUNCTION SetVolume ")
            })
            .filter(|row| row["kind"] == "event")
            .map(|row| {
                let line = String::from_utf8(captured_bytes(row)).expect("UTF-8 event");
                let value = line
                    .trim_end()
                    .strip_prefix("ACTS OK InputVolume 1 ")
                    .expect("a volume event")
                    .to_owned();
                let read = row["elapsedNs"].as_u64().expect("event time");
                FadePublish {
                    at: (read - acknowledged) as f64 / 1e6,
                    value,
                }
            })
            .collect();
        let fade = (start, target, milliseconds);
        let frames = assert_fade_publishes(name, fade, &captured);
        let levels = fade_levels(start, target, milliseconds);
        for (publish, frame) in captured.iter().zip(&frames) {
            let model = g7(fade_share(levels[*frame]));
            if model != publish.value {
                differences.push((name, publish.value.clone(), model));
            }
        }

        // The simulator, running the same fade from the same level.
        let simulator = SimServer::builder()
            .xml(&baseline)
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("fade simulator");
        let mut stream = connect(simulator.local_addr())
            .await
            .expect("fade connection");
        if let Some(level) = scenario["startLevel"].as_u64() {
            let set = format!("FUNCTION SetVolume Input=1&Value={level}");
            assert_eq!(
                command(&mut stream, &set).await.expect("start level"),
                b"FUNCTION OK Completed\r\n"
            );
        }
        subscribe_acts(&mut stream).await;
        let before = simulator.applied_effects().await.len();
        assert_eq!(
            command(&mut stream, command_text)
                .await
                .expect("fade reply"),
            b"FUNCTION OK Completed\r\n"
        );
        simulator
            .advance(Duration::from_millis(milliseconds + 1000))
            .await;
        let effects = simulator.applied_effects().await;
        let mut published = Vec::new();
        for effect in &effects[before..] {
            assert!(
                matches!(effect.kind, EffectKind::Volume { input: 1, .. }),
                "{name}: the fade only moves the fader"
            );
            let line = line(&mut stream).await;
            let value = line
                .trim_end()
                .strip_prefix("ACTS OK InputVolume 1 ")
                .expect("a volume event")
                .to_owned();
            published.push(FadePublish {
                at: effect.elapsed.as_secs_f64() * 1000.0,
                value,
            });
        }
        assert_fade_publishes(name, fade, &published);
        assert!(
            published.len().abs_diff(captured.len()) <= 1,
            "{name}: {} publishes, {} captured",
            published.len(),
            captured.len()
        );
        if let (Some(ours), Some(theirs)) = (published.last(), captured.last()) {
            assert!(
                (ours.at - theirs.at).abs() <= 120.0,
                "{name}: last published at {} ms, captured at {} ms",
                ours.at,
                theirs.at
            );
        }
        let uncharacterised = simulator.uncharacterised().await;
        assert!(uncharacterised.is_empty(), "{name}: {uncharacterised:?}");
    }
    let known: Vec<_> = FADE_LAST_DIGIT_DIFFERENCES
        .iter()
        .map(|(name, captured, model)| (*name, (*captured).to_owned(), (*model).to_owned()))
        .collect();
    assert_eq!(
        differences, known,
        "values the model does not reproduce exactly"
    );
}

/// How long vMix took to acknowledge a FUNCTION, beyond which the replay
/// sends it at its acknowledgment. The replayed captures acknowledged every
/// FUNCTION within 5 ms except `OpenPreset`, which sends events first,
/// `SetStingerGTInput1` (43 ms; it has no timed effect) and the first `Fade`
/// of `gaps-20261206` (128.8 ms).
const LATE_ACKNOWLEDGMENT_NS: u64 = 10_000_000;

/// When the replay sends the FUNCTION at transcript row `index`.
///
/// The simulator acknowledges a FUNCTION as it receives it. vMix times the
/// effects of a FUNCTION it acknowledged promptly from its receipt: the four
/// 500 ms transitions of `gaps-20261206` completed 500.1 ms to 500.2 ms
/// after they were sent, 499.1 ms to 499.6 ms after their acknowledgments.
/// Those commands are sent at their captured time. A FUNCTION vMix
/// acknowledged late, its reply the next line on the connection, waited
/// while vMix was busy, and is sent at its acknowledgment: the first
/// `Fade Input=3` of `gaps-20261206`, acknowledged after 128.8 ms, completed
/// no earlier than 471.3 ms after its acknowledgment, 600.1 ms after it was
/// sent. When vMix sent other lines first, as it does while `OpenPreset`
/// loads a project, the command is sent at its captured time.
fn function_send_time(transcript: &[serde_json::Value], index: usize) -> u64 {
    let connection = &transcript[index]["connection"];
    let sent = transcript[index]["elapsedNs"]
        .as_u64()
        .expect("command time");
    let next = transcript[index + 1..]
        .iter()
        .find(|row| row["direction"] == "received" && row["connection"] == *connection)
        .expect("a captured reply");
    let replied = next["elapsedNs"].as_u64().expect("reply time");
    if next["kind"] == "reply" && replied - sent > LATE_ACKNOWLEDGMENT_NS {
        replied
    } else {
        sent
    }
}

async fn replay_exact_timeline(capture: &str, retain_baseline_preset: bool) {
    replay_timeline_directory(
        &corpus_root().join(capture),
        capture,
        retain_baseline_preset,
    )
    .await;
}

async fn replay_timeline_directory(
    directory: &std::path::Path,
    capture: &str,
    retain_baseline_preset: bool,
) {
    let transcript = captured_transcript(directory);
    let baseline =
        std::fs::read_to_string(directory.join("baseline.xml")).expect("timeline baseline");
    let gap_capture = capture == "gaps-20261206";
    let mut variants = Variants::default();
    // Its numeric Fade probe published the fading-in tally twice.
    variants.started_transition_tallies.fade = gap_capture;
    let simulator = SimServer::builder()
        .xml(&baseline)
        .clock(ClockMode::Manual)
        .variants(variants)
        .start()
        .await
        .expect("timeline simulator");
    let mut stream = connect(simulator.local_addr())
        .await
        .expect("timeline stream");
    if retain_baseline_preset {
        if capture == "media-stinger-target-20261123" {
            let fixture_manifest: serde_json::Value = serde_json::from_slice(
                &std::fs::read(corpus_root().join("media-title-stinger-20261123/manifest.json"))
                    .expect("captured stinger configuration"),
            )
            .expect("configuration JSON");
            let source = fixture_manifest["configuration"]["inputs"]["title"]["key"]
                .as_str()
                .expect("captured configured source");
            assert_eq!(
                command(
                    &mut stream,
                    &format!("FUNCTION SetStingerGTInput1 Input={source}")
                )
                .await
                .expect("configure captured stinger source"),
                b"FUNCTION OK Completed\r\n"
            );
        }
        let preset = baseline
            .split("<preset>")
            .nth(1)
            .expect("preset element")
            .split("</preset>")
            .next()
            .expect("preset value");
        let encoded =
            percent_encoding::utf8_percent_encode(preset, percent_encoding::NON_ALPHANUMERIC);
        assert_eq!(
            command(&mut stream, &format!("FUNCTION SavePreset Value={encoded}"))
                .await
                .expect("retain baseline preset"),
            b"FUNCTION OK Completed\r\n"
        );
    }
    let gt_capture = capture.starts_with("media-");
    let mut captured_phases = Vec::new();
    let mut actual_phases = Vec::new();
    let mut stinger_bus = None;
    let mut last_captured_bus = None;
    let mut opened_preset = false;
    let mut elapsed = transcript.first().expect("timeline banner")["elapsedNs"]
        .as_u64()
        .expect("banner time");
    let mut xml_length = None;
    let mut actual_events = Vec::new();
    let mut expected_events = Vec::new();
    let mut stinger_sent_at = None;
    let mut stop_samples_skipped = 0;
    let mut held_tally_pushes = std::collections::VecDeque::new();
    let mut late_tally_pushes = 0;
    for (index, row) in transcript.iter().enumerate().skip(1) {
        let at = row["elapsedNs"].as_u64().expect("timeline timestamp");
        let expected = captured_bytes(row);
        // Rows captured before a FUNCTION's send time are already due.
        let due = if row["direction"] == "sent" && expected.starts_with(b"FUNCTION ") {
            function_send_time(&transcript, index)
        } else {
            at
        };
        if due > elapsed {
            simulator.advance(Duration::from_nanos(due - elapsed)).await;
            elapsed = due;
        }
        if gt_capture && row["kind"] == "event" {
            expected_events.push(String::from_utf8(expected).expect("captured event UTF8"));
            continue;
        }
        if row["direction"] == "sent" {
            if expected.starts_with(b"FUNCTION Stinger1 ") {
                stinger_sent_at = Some(at);
                stinger_bus = last_captured_bus.clone();
            }
            if expected.starts_with(b"FUNCTION OpenPreset ") {
                opened_preset = true;
            }
            send_and_await_reply(&simulator, &mut stream, &expected).await;
        } else if row["kind"] == "xmlBody" {
            let mut actual = vec![0; xml_length.take().expect("preceding XML header")];
            stream
                .read_exact(&mut actual)
                .await
                .expect("timeline XML body");
            let actual = normalise_meters(std::str::from_utf8(&actual).expect("XML UTF8"));
            let expected =
                normalise_meters(std::str::from_utf8(&expected).expect("captured XML UTF8"));
            last_captured_bus = Some((
                xml_element(&expected, "active"),
                xml_element(&expected, "preview"),
            ));
            if gt_capture && stinger_sent_at.is_some() && !opened_preset {
                observe_gt_phase(
                    &expected,
                    stinger_bus.as_ref().expect("pre-stinger bus"),
                    &mut captured_phases,
                );
                observe_gt_phase(
                    &actual,
                    stinger_bus.as_ref().expect("pre-stinger bus"),
                    &mut actual_phases,
                );
            }
            // A live device stops the GT source at a slightly different time
            // on each run. A sample taken between its stop and the
            // simulator's sees one stopped and the other not; it is skipped
            // and counted. The captured traces have none.
            if captured_phases.last() == Some(&2) && actual_phases.last() != Some(&2)
                || actual_phases.last() == Some(&2) && captured_phases.last() != Some(&2)
            {
                stop_samples_skipped += 1;
                continue;
            }
            let phase = stinger_sent_at.map(|sent| at.saturating_sub(sent));
            let variable_playing =
                gt_capture && phase.is_some_and(|ns| (0..=55_314_000).contains(&ns));
            let actual = if variable_playing {
                normalise_gt_playing(&actual)
            } else {
                actual
            };
            let expected = if variable_playing {
                normalise_gt_playing(&expected)
            } else {
                expected
            };
            if actual != expected {
                let difference = actual
                    .as_bytes()
                    .iter()
                    .zip(expected.as_bytes())
                    .position(|(left, right)| left != right)
                    .unwrap_or(actual.len().min(expected.len()));
                let start = difference.saturating_sub(80);
                let actual_end = (difference + 120).min(actual.len());
                let expected_end = (difference + 120).min(expected.len());
                panic!(
                    "{capture} timeline row {index}, phase {phase:?}, first XML difference byte {difference}\nactual {}\nexpected {}",
                    String::from_utf8_lossy(&actual.as_bytes()[start..actual_end]),
                    String::from_utf8_lossy(&expected.as_bytes()[start..expected_end])
                );
            }
        } else {
            let held = if expected.starts_with(b"TALLY OK ") {
                held_tally_pushes.pop_front()
            } else {
                None
            };
            let actual = match held {
                Some(line) => line,
                None => loop {
                    let mut line = String::new();
                    tokio::time::timeout(Duration::from_secs(2), stream.read_line(&mut line))
                        .await
                        .expect("timeline reply deadline")
                        .expect("timeline reply");
                    let early_tally =
                        line.starts_with("TALLY OK ") && !expected.starts_with(b"TALLY OK ");
                    if gt_capture && (line.starts_with("ACTS OK ") || early_tally) {
                        actual_events.push(line);
                    } else if early_tally && expected.starts_with(b"XML ") {
                        // The gaps capture published both Fade tallies after
                        // the first XML reply. Hold them in order and compare
                        // their bytes when the captured pushes arrive.
                        late_tally_pushes += 1;
                        held_tally_pushes.push_back(line);
                    } else {
                        break line;
                    }
                },
            };
            let expected = std::str::from_utf8(&expected).expect("reply UTF8");
            if gt_capture && expected.starts_with("TALLY OK ") {
                actual_events.push(actual.clone());
                expected_events.push(expected.to_owned());
            }
            if expected.starts_with("XML ") {
                xml_length = Some(
                    actual
                        .strip_prefix("XML ")
                        .unwrap_or_else(|| {
                            panic!(
                                "{capture} timeline row {index}: {actual:?} is not an XML header"
                            )
                        })
                        .trim()
                        .parse::<usize>()
                        .expect("XML length"),
                );
            } else {
                assert_eq!(actual, expected, "timeline row {index}");
            }
        }
    }
    assert!(
        held_tally_pushes.is_empty(),
        "{capture}: TALLY pushes vMix never sent: {held_tally_pushes:?}"
    );
    assert_eq!(
        simulator.uncharacterised().await,
        Vec::<String>::new(),
        "{capture} relies only on captured behaviour"
    );
    if directory.starts_with(corpus_root()) {
        assert_eq!(
            stop_samples_skipped, 0,
            "{capture}: the simulated GT stop agrees with every captured sample"
        );
        assert_eq!(
            late_tally_pushes,
            if gap_capture { 2 } else { 0 },
            "{capture}: TALLY pushes delayed across an XML reply"
        );
    }
    if gt_capture {
        assert_eq!(
            captured_phases,
            [0, 1, 2],
            "{capture} captured GT phase progression"
        );
        assert_eq!(
            actual_phases,
            [0, 1, 2],
            "{capture} simulated GT phase progression"
        );
        for prefix in ["ACTS OK ", "TALLY OK "] {
            let actual: Vec<_> = actual_events
                .iter()
                .filter(|line| line.starts_with(prefix))
                .collect();
            let expected: Vec<_> = expected_events
                .iter()
                .filter(|line| line.starts_with(prefix))
                .collect();
            assert_eq!(actual, expected, "{capture} ordered {prefix} events");
        }
    }
}

/// Send the captured command `bytes` and wait until the simulator has
/// recorded a reply to it, without reading the reply from the socket. A
/// replay must not advance the clock to the next captured record before the
/// command is handled at its own captured time.
async fn send_and_await_reply(simulator: &SimServer, stream: &mut Client, bytes: &[u8]) {
    let prefix = bytes
        .split(|byte| *byte == b' ' || *byte == b'\r')
        .next()
        .expect("command prefix")
        .to_vec();
    let last = simulator.transcript().await.last().map(|row| row.sequence);
    stream
        .get_mut()
        .write_all(bytes)
        .await
        .expect("captured command");
    simulator
        .wait_for_exchange(|row| {
            Some(row.sequence) > last
                && row.direction == Direction::Sent
                && row.bytes.starts_with(&prefix)
        })
        .await
        .expect("reply recorded");
}

// The two retained GT captures bound the source's Playing edge differently.
// Preserve every XML field while comparing that single observed variable edge.
fn normalise_gt_playing(xml: &str) -> String {
    let mut normalised = xml.to_owned();
    let mut offset = 0;
    while let Some(relative) = normalised[offset..].find("<input ") {
        let start = offset + relative;
        let end = start + normalised[start..].find('>').expect("input header");
        let header = &normalised[start..end];
        if header.contains("type=\"GT\"") {
            let replacement = header
                .replace("state=\"Paused\"", "state=\"PlayingEdge\"")
                .replace("state=\"Running\"", "state=\"PlayingEdge\"");
            normalised.replace_range(start..end, &replacement);
            offset = start + replacement.len() + 1;
        } else {
            offset = end + 1;
        }
    }
    normalised
}

fn input_keys(xml: &str) -> std::collections::BTreeMap<String, String> {
    xml.split("<input ")
        .skip(1)
        .filter_map(|element| {
            let header = element.split('>').next()?;
            let number = header
                .split("number=\"")
                .nth(1)?
                .split('"')
                .next()?
                .to_owned();
            let key = header.split("key=\"").nth(1)?.split('"').next()?.to_owned();
            Some((number, key))
        })
        .collect()
}

#[tokio::test]
async fn captured_saved_projects_reopen_their_exact_state() {
    let directory = corpus_root().join("project-colour-20261123");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("project manifest"),
    )
    .expect("project JSON");
    assert_eq!(manifest["completed"], true);
    assert_eq!(manifest["restored"], true);
    let initial =
        std::fs::read_to_string(directory.join("initial.xml")).expect("project initial XML");
    let original_keys = input_keys(&initial);
    let simulator = SimServer::builder()
        .xml(&initial)
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("project simulator");
    let mut stream = connect(simulator.local_addr())
        .await
        .expect("project connection");
    let transcript = captured_transcript(&directory);
    let mut elapsed = transcript[0]["elapsedNs"]
        .as_u64()
        .expect("initial timestamp");
    let mut xml_length = None;
    for (index, row) in transcript.iter().enumerate().skip(1) {
        let at = row["elapsedNs"].as_u64().expect("record timestamp");
        simulator.advance(Duration::from_nanos(at - elapsed)).await;
        elapsed = at;
        let expected = captured_bytes(row);
        if row["direction"] == "sent" {
            send_and_await_reply(&simulator, &mut stream, &expected).await;
        } else if row["kind"] == "xmlBody" {
            let mut actual = vec![0; xml_length.take().expect("XML header")];
            stream
                .read_exact(&mut actual)
                .await
                .expect("project XML body");
            let actual = std::str::from_utf8(&actual).expect("project XML UTF8");
            let mut expected = String::from_utf8(expected).expect("captured XML UTF8");
            let actual_keys = input_keys(actual);
            for (number, key) in input_keys(&expected) {
                if original_keys.get(&number) != Some(&key) {
                    let actual_key = actual_keys.get(&number).expect("created input number");
                    expected = expected.replace(&key, actual_key);
                }
            }
            assert_eq!(
                normalise_meters(actual),
                normalise_meters(&expected),
                "project record {index}"
            );
        } else {
            let mut actual = String::new();
            tokio::time::timeout(Duration::from_secs(2), stream.read_line(&mut actual))
                .await
                .expect("project response deadline")
                .expect("project response");
            let expected = std::str::from_utf8(&expected).expect("captured response UTF8");
            if expected.starts_with("XML ") {
                xml_length = Some(
                    actual
                        .strip_prefix("XML ")
                        .expect("XML response")
                        .trim()
                        .parse::<usize>()
                        .expect("XML length"),
                );
            } else {
                assert_eq!(actual, expected, "project response {index}");
            }
        }
    }
    // The session subscribed to nothing: what a reopen pushes is unknown,
    // but nothing here could observe it, so nothing is recorded.
    assert_eq!(simulator.uncharacterised().await, Vec::<String>::new());
}

#[tokio::test]
async fn captured_unicode_title_and_configured_gt_stinger_match() {
    // The captured SetStingerGTInput1 command is part of this trace. Its
    // configured source is established through the protocol before Stinger1.
    replay_exact_timeline("media-title-stinger-20261123", true).await;
}

#[tokio::test]
async fn captured_configured_stinger_honours_target_over_staged_preview() {
    replay_exact_timeline("media-stinger-target-20261123", true).await;
}

/// The capture held 24 connections open together, sent `VERSION` on each,
/// waited 90 seconds and sent it again: vMix served every one. The replay
/// opens 24 connections at once and plays every captured banner, command and
/// reply in captured order across them, byte for byte. The simulator closes
/// no connection on its own, so the idle wait has nothing to reproduce.
#[tokio::test]
async fn captured_twenty_four_concurrent_connections_replay_byte_for_byte() {
    let directory = corpus_root().join("connections-24-idle-90s-20261123");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("connection observation manifest"),
    )
    .expect("connection observation JSON");
    let count = manifest["accepted"]
        .as_u64()
        .expect("captured connection count");
    assert_eq!(count, 24);
    let simulator = SimServer::builder()
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("connection simulator");
    let mut connections = std::collections::BTreeMap::new();
    for identity in 1..=count {
        let stream = tokio::net::TcpStream::connect(simulator.local_addr())
            .await
            .expect("concurrent connection");
        connections.insert(identity, tokio::io::BufReader::new(stream));
    }
    let mut transcript = captured_transcript(&directory);
    transcript.sort_by_key(|row| row["elapsedNs"].as_u64().expect("capture timestamp"));
    for row in &transcript {
        let identity = row["connection"].as_u64().expect("captured connection");
        let stream = connections.get_mut(&identity).expect("replayed connection");
        let bytes = captured_bytes(row);
        if row["direction"] == "sent" {
            stream.get_mut().write_all(&bytes).await.expect("command");
        } else {
            let mut actual = vec![0; bytes.len()];
            tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut actual))
                .await
                .expect("reply deadline")
                .expect("reply");
            assert_eq!(actual, bytes, "connection {identity}, {}", row["kind"]);
        }
    }
    assert_eq!(simulator.connections().await.len(), 24);
    let rows = |kind: &str| transcript.iter().filter(|row| row["kind"] == kind).count();
    assert_eq!(
        (rows("banner"), rows("command"), rows("reply")),
        (24, 48, 48)
    );
}

fn unique_live_output() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "vmix-conformance-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ))
}

#[tokio::test]
#[ignore = "drives a disposable vMix: requires VMIX_HOST, VMIX_CONFORMANCE_DRIVE=1 and VMIX_FIXTURE_DRIVE_CONFIG"]
async fn live_fixture_conformance() {
    assert_eq!(
        std::env::var("VMIX_CONFORMANCE_DRIVE").as_deref(),
        Ok("1"),
        "Driving requires VMIX_CONFORMANCE_DRIVE=1 on a disposable vMix that is not in production use"
    );
    let configuration_path = std::path::PathBuf::from(
        std::env::var_os("VMIX_FIXTURE_DRIVE_CONFIG").expect("VMIX_FIXTURE_DRIVE_CONFIG required"),
    );
    let configuration: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&configuration_path).expect("fixture configuration file"),
    )
    .expect("fixture configuration JSON");
    assert_eq!(
        configuration["scenarios"],
        serde_json::json!(["title", "stinger"]),
        "Fixture conformance supports the captured title then stinger scenarios"
    );
    let host = std::env::var("VMIX_HOST").expect("VMIX_HOST required");
    let port = std::env::var("VMIX_PORT").unwrap_or_else(|_| "8099".into());
    let output = unique_live_output();
    println!(
        "Fixture capture evidence will remain at {}",
        output.display()
    );
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/vmix-capture.py");
    let status = std::process::Command::new("python3")
        .arg(script)
        .args(["--host", &host, "--port", &port, "--output"])
        .arg(&output)
        .arg("--drive-fixture-config")
        .arg(&configuration_path)
        .status()
        .expect("launch restoration-verified fixture capture");
    assert!(
        status.success(),
        "Fixture capture or restoration failed, inspect {}",
        output.display()
    );
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(output.join("manifest.json")).expect("fresh fixture manifest"),
    )
    .expect("fresh fixture JSON");
    assert_eq!(manifest["completed"], true, "fixture capture completion");
    assert_eq!(manifest["restored"], true, "fixture capture restoration");
    assert_eq!(
        manifest["configuration"], configuration,
        "captured fixture configuration"
    );
    replay_timeline_directory(&output, "media-live-fixture", true).await;
}

fn xml_element(xml: &str, name: &str) -> String {
    xml.split(&format!("<{name}>"))
        .nth(1)
        .and_then(|value| value.split(&format!("</{name}>")).next())
        .unwrap_or("")
        .to_owned()
}

fn observe_gt_phase(xml: &str, initial: &(String, String), phases: &mut Vec<u8>) {
    let header = xml
        .split("<input ")
        .skip(1)
        .find_map(|input| {
            let header = input.split('>').next()?;
            header.contains("type=\"GT\"").then_some(header)
        })
        .expect("GT input");
    let running = header.contains("state=\"Running\"");
    let paused = header.contains("state=\"Paused\"");
    let source = header
        .split("number=\"")
        .nth(1)
        .expect("GT source number")
        .split('"')
        .next()
        .expect("GT source value");
    let overlay = xml.split("<overlay number=\"9\"").nth(1).map(|value| {
        if value.starts_with(" />") || value.starts_with("/>") {
            ""
        } else {
            value
                .strip_prefix('>')
                .and_then(|value| value.split("</overlay>").next())
                .unwrap_or("")
        }
    });
    let overlay_on = overlay == Some(source);
    let overlay_off = overlay.is_none_or(str::is_empty);
    let unchanged_program = xml_element(xml, "active") == initial.0;
    let phase = if running && overlay_on {
        Some(if unchanged_program { 0 } else { 1 })
    } else if paused && overlay_off {
        Some(2)
    } else {
        None
    };
    if let Some(phase) = phase {
        // Opening Paused samples precede the required Running phases.
        if phase == 2 && phases.is_empty() {
            return;
        }
        if phases.last() != Some(&phase) {
            phases.push(phase);
        }
    }
}

#[tokio::test]
async fn captured_repeated_gt_stinger_retains_all_phases() {
    replay_exact_timeline("media-title-stinger-repeat-20261123", true).await;
}

#[test]
fn gt_phase_evidence_rejects_missing_and_reordered_progression() {
    fn sample(active: u32, preview: u32, running: bool, overlay: bool) -> String {
        format!(
            "<vmix><inputs><input number=\"3\" type=\"GT\" state=\"{}\" /></inputs><active>{active}</active><preview>{preview}</preview><overlays>{}</overlays></vmix>",
            if running { "Running" } else { "Paused" },
            if overlay {
                "<overlay number=\"9\">3</overlay>"
            } else {
                "<overlay number=\"9\" />"
            }
        )
    }
    let initial = ("1".to_owned(), "2".to_owned());
    let before_swap = sample(1, 2, true, true);
    let after_swap = sample(2, 1, true, true);
    let stopped = sample(2, 1, false, false);
    for evidence in [
        vec![&before_swap, &stopped],
        vec![&after_swap, &stopped],
        vec![&before_swap, &after_swap, &before_swap, &stopped],
        vec![&before_swap, &after_swap],
    ] {
        let mut phases = Vec::new();
        for xml in evidence {
            observe_gt_phase(xml, &initial, &mut phases);
        }
        assert_ne!(
            phases,
            [0, 1, 2],
            "incomplete or reordered evidence must fail acceptance"
        );
    }
    let mut phases = Vec::new();
    for xml in [&before_swap, &after_swap, &stopped] {
        observe_gt_phase(xml, &initial, &mut phases);
    }
    assert_eq!(phases, [0, 1, 2]);
}

async fn assert_output_directory(directory: &std::path::Path, label: &str) {
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("manifest.json")).expect("output capture manifest"),
    )
    .expect("output capture JSON");
    assert_eq!(
        manifest["mode"], "driveOutputEdges",
        "output capture producer"
    );
    assert_eq!(manifest["completed"], true, "output capture completion");
    assert_eq!(manifest["restored"], true, "output capture restoration");
    let scenarios = manifest["scenarios"].as_array().expect("output scenarios");
    for required in ["cut-swap", "overlay-off", "fade-black-on", "fade-black-off"] {
        assert!(
            scenarios
                .iter()
                .any(|scenario| scenario["name"] == required),
            "{label} missing {required}"
        );
    }
    if manifest["streamingUnconfigured"] == true {
        for required in ["streaming-start-unconfigured", "streaming-stop-idle"] {
            assert!(
                scenarios
                    .iter()
                    .any(|scenario| scenario["name"] == required),
                "{label} missing {required}"
            );
        }
    }
    let transcript = captured_transcript(directory);
    for scenario in scenarios {
        let name = scenario["name"].as_str().expect("output scenario name");
        assert_eq!(scenario["restored"], true, "{label} {name} restoration");
        let start = scenario["transcriptStart"]
            .as_u64()
            .expect("scenario start") as usize;
        let end = scenario["transcriptEnd"].as_u64().expect("scenario end") as usize;
        let seed = transcript[..start]
            .iter()
            .rev()
            .find(|row| row["kind"] == "xmlBody")
            .expect("last captured XML before scenario");
        let seed = captured_bytes(seed);
        let snapshots = scenario["snapshots"].as_array().expect("output snapshots");
        assert!(!snapshots.is_empty(), "{label} {name} must have snapshots");
        let records = &transcript[start..end];
        let mut count = 0;
        let mut expected_events = Vec::new();
        for row in records {
            if row["kind"] == "xmlBody" {
                count += 1;
            }
            if row["kind"] == "event" {
                expected_events
                    .push(String::from_utf8(captured_bytes(row)).expect("output event UTF8"));
            }
            if count == snapshots.len() {
                break;
            }
        }
        let ack = records
            .iter()
            .position(|row| {
                row["direction"] == "received" && captured_bytes(row).starts_with(b"FUNCTION ")
            })
            .expect("captured function acknowledgment");
        let bodies: Vec<_> = records
            .iter()
            .enumerate()
            .filter(|(_, row)| row["kind"] == "xmlBody")
            .take(snapshots.len())
            .map(|(index, _)| index)
            .collect();
        assert_eq!(bodies.len(), snapshots.len(), "{label} {name} XML bodies");
        let xml_replies: Vec<_> = records
            .iter()
            .enumerate()
            .filter(|(_, row)| row["kind"] == "reply" && captured_bytes(row).starts_with(b"XML "))
            .take(snapshots.len())
            .map(|(index, _)| index)
            .collect();
        assert_eq!(
            xml_replies.len(),
            snapshots.len(),
            "{label} {name} XML replies"
        );
        let event_positions: Vec<_> = records
            .iter()
            .enumerate()
            .filter(|(index, row)| {
                row["kind"] == "event" && *index <= *bodies.last().expect("closing body")
            })
            .map(|(index, _)| index)
            .collect();
        assert!(
            event_positions.iter().all(|position| *position > ack),
            "{label} {name} captured events must follow FUNCTION ACK"
        );
        let captured_states: Vec<_> = snapshots
            .iter()
            .map(|snapshot| {
                std::fs::read_to_string(
                    directory.join(snapshot["file"].as_str().expect("snapshot file")),
                )
                .expect("captured output XML")
            })
            .collect();
        // The capture's evidence selects the variant the simulator runs.
        let mut variants = Variants::default();
        if name == "cut-swap" {
            use grafton_vmix::sim::BareCutTiming;
            assert_eq!(scenario["command"], "Cut", "{label} bare cut command");
            let seed_xml = std::str::from_utf8(&seed).expect("cut seed XML");
            let before = (
                xml_element(seed_xml, "active"),
                xml_element(seed_xml, "preview"),
            );
            assert_ne!(
                before.0, before.1,
                "{label} cut requires distinct initial buses"
            );
            assert!(
                snapshots.len() >= 3,
                "{label} cut needs three timing samples"
            );
            let first = snapshots[0]["elapsedNs"]
                .as_u64()
                .expect("first cut sample time");
            let second = snapshots[1]["elapsedNs"]
                .as_u64()
                .expect("second cut sample time");
            let third = snapshots[2]["elapsedNs"]
                .as_u64()
                .expect("third cut sample time");
            assert!(
                first < 20_000_000
                    && (20_000_000..50_000_000).contains(&second)
                    && third > 50_000_000,
                "{label} cut sample times must bracket standard and late effects"
            );
            let buses: Vec<_> = captured_states
                .iter()
                .map(|xml| (xml_element(xml, "active"), xml_element(xml, "preview")))
                .collect();
            let swapped = (before.1.clone(), before.0.clone());
            assert_eq!(
                buses[0], before,
                "{label} cut first sample still has original buses"
            );
            let changed_sample = if buses[1] == swapped {
                1
            } else {
                assert_eq!(buses[1], before, "{label} late cut second sample");
                variants.bare_cut = BareCutTiming::Late;
                2
            };
            assert!(
                buses[changed_sample..].iter().all(|bus| bus == &swapped),
                "{label} cut must swap once without reverting"
            );
            assert_eq!(expected_events.len(), 5, "{label} full cut event count");
            assert_eq!(
                &expected_events[..4],
                &[
                    format!("ACTS OK Input {} 0\r\n", before.0),
                    format!("ACTS OK Input {} 1\r\n", before.1),
                    format!("ACTS OK InputPreview {} 0\r\n", before.1),
                    format!("ACTS OK InputPreview {} 1\r\n", before.0),
                ],
                "{label} full cut ACTS ordering"
            );
            assert!(
                expected_events[4].starts_with("TALLY OK "),
                "{label} final cut tally"
            );
            assert!(
                event_positions
                    .iter()
                    .all(|index| *index > bodies[changed_sample - 1]
                        && *index < xml_replies[changed_sample]),
                "{label} cut events must lie in the captured swap sample interval"
            );
        }
        if name == "fade-black-on" {
            use grafton_vmix::sim::FadeToBlackOnTiming;
            assert_eq!(scenario["command"], "FadeToBlack", "{label} {name} command");
            assert_eq!(
                xml_element(std::str::from_utf8(&seed).expect("seed XML"), "fadeToBlack"),
                "False",
                "{label} {name} initial fade-to-black state"
            );
            assert!(
                snapshots.len() >= 2,
                "{label} {name} needs two timing samples"
            );
            assert!(
                snapshots[0]["elapsedNs"]
                    .as_u64()
                    .expect("first sample time")
                    < 20_000_000,
                "{label} {name} first snapshot must precede deferred timing"
            );
            assert!(
                snapshots[1]["elapsedNs"]
                    .as_u64()
                    .expect("second sample time")
                    > 20_000_000,
                "{label} {name} second snapshot must follow deferred timing"
            );
            assert!(
                expected_events.len() == 2
                    && expected_events[0].starts_with("TALLY OK ")
                    && expected_events[1] == "ACTS OK FadeToBlack 1\r\n",
                "{label} {name} allowed events: {expected_events:?}"
            );
            let states: Vec<_> = captured_states
                .iter()
                .map(|xml| xml_element(xml, "fadeToBlack"))
                .collect();
            let immediate = states.iter().all(|state| state == "True");
            if immediate {
                assert!(
                    event_positions
                        .iter()
                        .all(|index| *index > ack && *index < xml_replies[0]),
                    "{label} {name}: immediate events must follow ACK and precede first XML reply"
                );
                variants.fade_to_black_on = FadeToBlackOnTiming::Immediate;
            } else {
                assert_eq!(states[0], "False", "{label} {name} initial snapshot");
                assert!(
                    states[1..].iter().all(|state| state == "True"),
                    "{label} {name}: fade-to-black must turn on once without reverting"
                );
                assert!(
                    event_positions
                        .iter()
                        .all(|index| *index > bodies[0] && *index < xml_replies[1]),
                    "{label} {name}: deferred events must follow first XML body and precede second XML reply"
                );
            }
        }
        if name == "streaming-start-unconfigured" {
            use grafton_vmix::sim::UnconfiguredStreamingNotification;
            assert_eq!(
                manifest["streamingUnconfigured"], true,
                "{label} {name} fixture"
            );
            assert_eq!(
                scenario["command"], "StartStreaming",
                "{label} {name} command"
            );
            assert_eq!(
                xml_element(std::str::from_utf8(&seed).expect("seed XML"), "streaming"),
                "False",
                "{label} {name} initial streaming state"
            );
            assert!(
                captured_states
                    .iter()
                    .all(|xml| xml_element(xml, "streaming") == "False"),
                "{label} {name} must remain stopped"
            );
            if expected_events.is_empty() {
                assert!(
                    snapshots.last().expect("closing sample")["elapsedNs"]
                        .as_u64()
                        .expect("closing time")
                        >= 1_150_000_000,
                    "{label} {name}: silent streaming evidence requires at least 1.15 seconds"
                );
                variants.unconfigured_streaming = UnconfiguredStreamingNotification::Silent;
            } else {
                assert_eq!(
                    expected_events,
                    ["ACTS OK Streaming 0\r\n"],
                    "{label} {name} allowed events"
                );
                assert!(
                    snapshots.len() >= 5,
                    "{label} {name} needs five timing samples"
                );
                assert!(
                    event_positions
                        .iter()
                        .all(|index| *index > bodies[3] && *index < xml_replies[4]),
                    "{label} {name}: streaming notification must fall between fourth body and fifth XML reply"
                );
            }
        }
        let simulator = SimServer::builder()
            .xml(std::str::from_utf8(&seed).expect("captured scenario seed"))
            .clock(ClockMode::Manual)
            .variants(variants)
            .start()
            .await
            .expect("output simulator");
        let mut stream = connect(simulator.local_addr())
            .await
            .expect("output stream");
        command(&mut stream, "SUBSCRIBE TALLY")
            .await
            .expect("output subscribe tally");
        let mut initial = String::new();
        stream
            .read_line(&mut initial)
            .await
            .expect("output initial tally");
        assert!(initial.starts_with("TALLY OK "));
        command(&mut stream, "SUBSCRIBE ACTS")
            .await
            .expect("output subscribe acts");
        if name == "fade-black-on" {
            // Turning Fade to Black on pushes the unchanged tally first.
            assert_eq!(expected_events[0], initial, "{label} {name} tally push");
        }
        let mut actual_events = Vec::new();
        stream
            .get_mut()
            .write_all(
                format!(
                    "FUNCTION {}\r\n",
                    scenario["command"].as_str().expect("output command")
                )
                .as_bytes(),
            )
            .await
            .expect("output function send");
        let reply = receive_reply(&mut stream, "FUNCTION ", &mut actual_events)
            .await
            .expect("output function reply");
        assert_eq!(
            reply,
            captured_bytes(&records[ack]),
            "{label} {name} function reply"
        );
        assert!(
            actual_events.is_empty(),
            "{label} {name} events must follow FUNCTION ACK"
        );
        let mut elapsed = 0;
        for (sample_index, (snapshot, expected)) in
            snapshots.iter().zip(&captured_states).enumerate()
        {
            let at = snapshot["elapsedNs"]
                .as_u64()
                .expect("post-ack sample time");
            simulator.advance(Duration::from_nanos(at - elapsed)).await;
            elapsed = at;
            stream
                .get_mut()
                .write_all(b"XML\r\n")
                .await
                .expect("output sample request");
            let actual = receive_reply(&mut stream, "XML ", &mut actual_events)
                .await
                .expect("output sample");
            assert_eq!(
                normalise_meters(xml_body(&actual)),
                normalise_meters(expected),
                "{label} {name} {}",
                snapshot["file"]
            );
            let event_count = event_positions
                .iter()
                .take_while(|position| **position <= bodies[sample_index])
                .count();
            assert_eq!(
                actual_events,
                expected_events[..event_count],
                "{label} {name} exact event prefix at sample {sample_index}"
            );
        }
        assert_eq!(
            actual_events, expected_events,
            "{label} {name} exact event order"
        );
        assert_eq!(
            simulator.uncharacterised().await,
            Vec::<String>::new(),
            "{label} {name} relies only on captured behaviour"
        );
    }
}

#[tokio::test]
async fn captured_output_edges_match() {
    assert_output_directory(&corpus_root().join("outputs-20261123"), "outputs-20261123").await;
}

#[tokio::test]
#[ignore = "drives a disposable vMix: requires VMIX_HOST and VMIX_CONFORMANCE_DRIVE=1"]
async fn live_output_conformance() {
    assert_eq!(
        std::env::var("VMIX_CONFORMANCE_DRIVE").as_deref(),
        Ok("1"),
        "Driving requires VMIX_CONFORMANCE_DRIVE=1 on a disposable vMix that is not in production use"
    );
    let streaming = std::env::var("VMIX_STREAMING_UNCONFIGURED").unwrap_or_else(|_| "0".into());
    assert!(
        matches!(streaming.as_str(), "0" | "1"),
        "VMIX_STREAMING_UNCONFIGURED must be 0 or 1"
    );
    let host = std::env::var("VMIX_HOST").expect("VMIX_HOST required");
    let port = std::env::var("VMIX_PORT").unwrap_or_else(|_| "8099".into());
    let output = unique_live_output();
    println!(
        "Output capture evidence will remain at {}",
        output.display()
    );
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/vmix-capture.py");
    let mut capture = std::process::Command::new("python3");
    capture
        .arg(script)
        .args(["--host", &host, "--port", &port, "--output"])
        .arg(&output)
        .arg("--drive-output-edges");
    if streaming == "1" {
        capture.arg("--streaming-unconfigured");
    }
    let status = capture
        .status()
        .expect("launch restoration-verified output capture");
    assert!(
        status.success(),
        "Output capture or restoration failed, inspect {}",
        output.display()
    );
    assert_output_directory(&output, "live-output-edges").await;
}

#[tokio::test]
async fn captured_repeated_output_edges_match() {
    assert_output_directory(
        &corpus_root().join("outputs-repeat-20261123"),
        "outputs-repeat-20261123",
    )
    .await;
}

#[tokio::test]
async fn captured_late_cut_output_edges_match() {
    assert_output_directory(
        &corpus_root().join("outputs-late-cut-20261123"),
        "outputs-late-cut-20261123",
    )
    .await;
}

#[tokio::test]
async fn late_bare_cut_keeps_cut_direct_at_standard_timing() {
    use grafton_vmix::sim::BareCutTiming;
    let directory = corpus_root().join("outputs-late-cut-20261123");
    let seed =
        std::fs::read_to_string(directory.join("baseline.xml")).expect("captured cut baseline");
    let original = xml_element(&seed, "active");
    let preview = xml_element(&seed, "preview");
    assert_ne!(original, preview);
    for (request, sample_ms, intermediate_program, final_program) in [
        (
            "FUNCTION Cut".to_owned(),
            27,
            original.clone(),
            preview.clone(),
        ),
        (
            format!("FUNCTION CutDirect Input={preview}"),
            20,
            preview.clone(),
            preview.clone(),
        ),
    ] {
        let mut variants = Variants::default();
        variants.bare_cut = BareCutTiming::Late;
        let simulator = SimServer::builder()
            .xml(&seed)
            .clock(ClockMode::Manual)
            .variants(variants)
            .start()
            .await
            .expect("cut timing simulator");
        let mut stream = connect(simulator.local_addr())
            .await
            .expect("cut timing connection");
        assert_eq!(
            command(&mut stream, &request)
                .await
                .expect("cut acknowledgment"),
            b"FUNCTION OK Completed\r\n"
        );
        simulator.advance(Duration::from_millis(sample_ms)).await;
        let sample = command(&mut stream, "XML")
            .await
            .expect("cut intermediate XML");
        assert_eq!(
            xml_element(xml_body(&sample), "active"),
            intermediate_program,
            "{request} at {sample_ms}ms"
        );
        simulator
            .advance(Duration::from_millis(101 - sample_ms))
            .await;
        let sample = command(&mut stream, "XML").await.expect("cut closing XML");
        assert_eq!(
            xml_element(xml_body(&sample), "active"),
            final_program,
            "{request} at 101ms"
        );
    }
}

#[test]
fn baseline_constant_is_the_captured_read_only_state() {
    let captured = std::fs::read(corpus_root().join("readonly-20261123/state-01.xml"))
        .expect("captured read-only state");
    assert_eq!(
        grafton_vmix::sim::BASELINE_XML.as_bytes(),
        captured.as_slice()
    );
}

#[test]
fn built_documents_parse_with_the_state_model() {
    let awkward = "Ampersand & <angle> \"double\" 'single' Café ✓ 日本";
    let xml = grafton_vmix::sim::Document::new()
        .input("Colour", "First")
        .input("GT", awkward)
        .input("NDI", "Third")
        .program(3)
        .preview(2)
        .to_xml();
    let state = grafton_vmix::State::parse(&xml).expect("well-formed built document");
    assert_eq!(state.version, "29.0.0.47");
    let inputs: Vec<_> = state
        .inputs
        .iter()
        .map(|input| {
            (
                input.number,
                input.title.as_str(),
                input.kind.as_ref().map_or("", |kind| kind.as_str()),
            )
        })
        .collect();
    assert_eq!(
        inputs,
        [
            (1, "First", "Colour"),
            (2, awkward, "GT"),
            (3, "Third", "NDI")
        ]
    );
    assert_eq!(state.program, Some(3));
    assert_eq!(state.preview, Some(2));
    assert_eq!(state.transitions.len(), 4);
    assert_eq!(state.overlays.len(), 16);
    assert!(state.audio.master.is_some());
    // The six outputs every captured document lists, each showing Output.
    let baseline =
        grafton_vmix::State::parse(grafton_vmix::sim::BASELINE_XML).expect("well-formed baseline");
    assert_eq!(state.outputs, baseline.outputs);
    let outputs: Vec<_> = state
        .outputs
        .iter()
        .map(|output| {
            (
                output.kind.as_ref().map_or("", |kind| kind.as_str()),
                output.number,
                output.source.clone(),
            )
        })
        .collect();
    let shows = Some(grafton_vmix::function::OutputSource::Output);
    assert_eq!(
        outputs,
        [
            ("fullscreen", 1, shows.clone()),
            ("fullscreen", 2, shows.clone()),
            ("output", 1, shows.clone()),
            ("output", 2, shows.clone()),
            ("output", 3, shows.clone()),
            ("output", 4, shows),
        ]
    );
}

/// Every distinct XML document in the corpus, with the path of one capture
/// of it.
fn distinct_corpus_documents() -> std::collections::BTreeMap<String, std::path::PathBuf> {
    let mut documents = std::collections::BTreeMap::new();
    for directory in std::fs::read_dir(corpus_root()).expect("version corpus") {
        let directory = directory.expect("capture directory").path();
        if !directory.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&directory).expect("capture entries") {
            let path = entry.expect("capture entry").path();
            if path.extension().and_then(|value| value.to_str()) == Some("xml") {
                let xml = std::fs::read_to_string(&path).expect("captured XML");
                documents.entry(xml).or_insert(path);
            }
        }
    }
    documents
}

/// The reply to `ACTS <name>` for `input`, the state model's reading.
fn activator_reply(name: &str, input: Option<u32>) -> String {
    input.map_or_else(
        || "ACTS ER No Input\r\n".to_owned(),
        |input| format!("ACTS OK {name} {input} 1\r\n"),
    )
}

/// The queries whose replies the state model's reading `state` predicts,
/// with those replies: the buses, the overlay channels, and the identity of
/// every input.
fn predicted_replies(state: &grafton_vmix::State) -> Vec<(String, String)> {
    let mut replies = vec![
        (
            "ACTS Input".to_owned(),
            activator_reply("Input", state.program),
        ),
        (
            "ACTS InputPreview".to_owned(),
            activator_reply("InputPreview", state.preview),
        ),
    ];
    for channel in 1..=16 {
        let name = format!("Overlay{channel}");
        let input = state
            .overlays
            .iter()
            .find(|overlay| overlay.number == channel)
            .and_then(|overlay| overlay.input);
        replies.push((format!("ACTS {name}"), activator_reply(&name, input)));
    }
    for (position, input) in state.inputs.iter().enumerate() {
        let number = input.number.to_string();
        for (attribute, expected) in [
            ("number", number.as_str()),
            ("key", input.key.as_str()),
            ("type", input.kind.as_ref().map_or("", |kind| kind.as_str())),
            ("title", input.title.as_str()),
            ("shortTitle", input.short_title.as_str()),
        ] {
            replies.push((
                format!("XMLTEXT vmix/inputs/input[{}]/@{attribute}", position + 1),
                format!("XMLTEXT OK {expected}\r\n"),
            ));
        }
    }
    replies.push((
        format!(
            "XMLTEXT vmix/inputs/input[{}]/@title",
            state.inputs.len() + 1
        ),
        "XMLTEXT ER XML Entry Not Found\r\n".to_owned(),
    ));
    replies
}

/// Serve `xml`, captured at `path`, and check that the simulator answers
/// every query [`predicted_replies`] lists as the state model predicts.
async fn assert_read_as_parsed(xml: String, path: std::path::PathBuf) {
    let path = path.display();
    let state = grafton_vmix::State::parse(&xml).expect("a captured state document");
    let sim = SimServer::builder()
        .xml(xml)
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("simulator");
    let mut stream = connect(sim.local_addr()).await.unwrap();
    let replies = predicted_replies(&state);
    let pipelined: String = replies
        .iter()
        .map(|(query, _)| format!("{query}\r\n"))
        .collect();
    stream
        .get_mut()
        .write_all(pipelined.as_bytes())
        .await
        .unwrap();
    for (query, expected) in &replies {
        assert_eq!(line(&mut stream).await, *expected, "{path}: {query}");
    }
    assert!(sim.uncharacterised().await.is_empty(), "{path}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_captured_document_reads_as_the_state_model_reads_it() {
    let documents = distinct_corpus_documents();
    assert!(documents.len() > 100, "{}", documents.len());
    let mut checks = tokio::task::JoinSet::new();
    for (xml, path) in documents {
        if checks.len() == 16 {
            checks
                .join_next()
                .await
                .expect("a check")
                .expect("a check that passes");
        }
        checks.spawn(assert_read_as_parsed(xml, path));
    }
    while let Some(check) = checks.join_next().await {
        check.expect("a check that passes");
    }
}

/// Titles that hold markup, quotes, entities and attribute names as text,
/// alone, between letters and in pairs, with near-empty and long ones.
fn awkward_titles() -> Vec<String> {
    let fragments = [
        "\"",
        "'",
        ">",
        "<",
        "/>",
        "/",
        "=",
        "&",
        ";",
        " ",
        "key=\"",
        "volume=\"",
        "title=\"",
        "shortTitle='",
        "muted=\"True\"",
        " number=\"9\"",
        "&amp;",
        "&lt;",
        "&#65;",
        "&bogus;",
        "</input>",
        "<input>",
        "<!--",
        "-->",
        "<![CDATA[",
        "]]>",
        "<?",
        "?>",
        "Café",
        "日本",
        "✓",
        "Mic volume=",
    ];
    let mut titles: Vec<String> = ["a", " ", "  x  ", "1", "99"].map(str::to_owned).to_vec();
    for fragment in fragments {
        titles.push(fragment.to_owned());
        titles.push(format!("a{fragment}b"));
        for other in fragments {
            titles.push(format!("{fragment}{other}"));
        }
    }
    titles.push("x".repeat(1000));
    titles.push(fragments.concat().repeat(20));
    titles
}

/// `text` percent-encoded for a FUNCTION query: every byte but an ASCII
/// letter or digit escaped.
fn percent_encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// Retitle the baseline's first input each of `titles` in turn, and check
/// after each that the state model reads that title, short title and text,
/// and the rest of the document unchanged.
async fn assert_titles_read_as_written(titles: Vec<String>) {
    // Virtual inputs 6, 7 and 17 name input 1 by its title, and no capture
    // renames an input a Virtual input names: point them elsewhere, so input
    // 1 is an ordinary input to rename.
    let xml = grafton_vmix::sim::BASELINE_XML.replace(
        "shortTitle=\"NDI Camera1 (Chan 1)\" state=\"Paused\"",
        "shortTitle=\"Unlinked\" state=\"Paused\"",
    );
    let sim = SimServer::builder()
        .xml(xml)
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("simulator");
    let mut stream = connect(sim.local_addr()).await.unwrap();
    let original = grafton_vmix::State::parse(&sim.xml().await).expect("the baseline");
    for title in titles {
        let command = format!(
            "FUNCTION SetInputName Input=1&Value={}",
            percent_encoded(&title)
        );
        assert_eq!(
            support::request(&mut stream, &command).await,
            "FUNCTION OK Completed\r\n",
            "{title}"
        );
        sim.advance(Duration::from_millis(1)).await;
        let xml = sim.xml().await;
        let state = grafton_vmix::State::parse(&xml).unwrap_or_else(|error| {
            panic!("{title}: {error}\n{xml}");
        });
        let mut expected = original.clone();
        let input = &mut expected.inputs[0];
        input.title.clone_from(&title);
        input.short_title.clone_from(&title);
        // The state model reads text that is only whitespace as none.
        input.text = if title.trim().is_empty() {
            String::new()
        } else {
            title.clone()
        };
        assert_eq!(state.inputs[0], expected.inputs[0], "{title}");
        assert!(state == expected, "{title}");
    }
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn any_title_is_written_where_the_state_model_reads_it() {
    let titles = awkward_titles();
    let mut checks = tokio::task::JoinSet::new();
    for chunk in titles.chunks(titles.len().div_ceil(16)) {
        checks.spawn(assert_titles_read_as_written(chunk.to_vec()));
    }
    while let Some(check) = checks.join_next().await {
        check.expect("a check that passes");
    }
}

#[tokio::test]
async fn start_and_replace_expose_invalid_document_kinds() {
    let sim = SimServer::start().await.unwrap();
    let before = sim.xml().await;
    for (document, expected) in [
        ("<XML />", DocumentError::NotState),
        ("<vmix><inputs></vmix>", DocumentError::Unreadable),
    ] {
        let start = SimServer::builder().xml(document).start().await;
        assert!(matches!(start, Err(StartError::Document(error)) if error == expected));
        assert_eq!(sim.replace_document(document).await, Err(expected));
        assert_eq!(sim.xml().await, before);
    }
}
