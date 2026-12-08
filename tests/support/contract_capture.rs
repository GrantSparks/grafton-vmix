//! Replay of contract captures on a disposable scratch preset.

use std::{collections::BTreeMap, fs, path::Path, time::Duration};

use grafton_vmix::{
    Function, InputRef,
    sim::{ClockMode, SimServer, StartedTransitionTallies, Variants},
    state::{Input, State},
};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use super::{
    captured_bytes, captured_transcript, corpus_root, normalise_meters, receive_reply, xml_body,
};
use crate::support::{Client, connect};

const TOPICS: [&str; 2] = ["TALLY", "ACTS"];
const PTZ_RETURN_STABILITY_NS: u64 = 1_150_000_000;

struct Frame {
    at: u64,
    kind: String,
    text: String,
}

impl Frame {
    fn from_row(row: &Value) -> Self {
        assert_eq!(row["connection"], 1, "complete captures use one connection");
        let kind = string(&row["kind"]);
        match kind {
            "command" => assert_eq!(row["direction"], "sent"),
            "banner" | "event" | "reply" | "xmlBody" => assert_eq!(row["direction"], "received"),
            _ => panic!("incomplete capture frame: {kind}"),
        }
        let text = String::from_utf8(captured_bytes(row)).expect("UTF-8 capture frame");
        if kind != "xmlBody" {
            let line = text.strip_suffix("\r\n").expect("CRLF on captured line");
            assert!(!line.contains(['\r', '\n']), "one line per capture frame");
        }
        if kind == "event" {
            assert!(
                TOPICS
                    .iter()
                    .any(|topic| text.starts_with(&format!("{topic} OK "))),
                "captured subscription event: {text:?}"
            );
        }
        Self {
            at: timestamp(&row["elapsedNs"]),
            kind: kind.to_owned(),
            text,
        }
    }
}

struct Exchange<'a> {
    command: &'a Frame,
    reply: &'a Frame,
    body: Option<&'a Frame>,
}

fn exchanges(mut rows: &[Frame]) -> Vec<Exchange<'_>> {
    let mut result = Vec::new();
    while let Some((row, tail)) = rows.split_first() {
        rows = tail;
        if row.kind == "event" {
            continue;
        }
        assert_eq!(row.kind, "command", "expected a command frame");
        let prefix = reply_prefix(&row.text);
        while rows.first().is_some_and(|frame| frame.kind == "event") {
            rows = &rows[1..];
        }
        let (reply, tail) = rows.split_first().expect("captured command lacks a reply");
        assert_eq!(reply.kind, "reply", "expected a reply for {}", row.text);
        assert!(reply.text.starts_with(prefix), "reply to {}", row.text);
        rows = tail;
        let body = if row.text == "XML\r\n" {
            let (body, tail) = rows.split_first().expect("captured XML lacks a body");
            assert_eq!(body.kind, "xmlBody", "expected an XML body frame");
            let length = reply.text[4..].trim().parse::<usize>().expect("XML length");
            assert_eq!(body.text.len(), length, "captured XML body length");
            rows = tail;
            Some(body)
        } else {
            None
        };
        result.push(Exchange {
            command: row,
            reply,
            body,
        });
    }
    result
}

fn reply_prefix(command: &str) -> &str {
    match command {
        "XML\r\n" => "XML ",
        line if line.starts_with("FUNCTION ") => "FUNCTION ",
        line if line.starts_with("SUBSCRIBE ") => "SUBSCRIBE ",
        line if line.starts_with("UNSUBSCRIBE ") => "UNSUBSCRIBE ",
        _ => panic!("unexpected contract capture command: {command:?}"),
    }
}

struct Window<'a> {
    start: usize,
    end: usize,
    from: u64,
    to: u64,
    rows: &'a [Frame],
}

fn check_window<'a>(metadata: &Value, frames: &'a [Frame]) -> Window<'a> {
    let start = index(&metadata["transcriptStart"]);
    let end = index(&metadata["transcriptEnd"]);
    let from = timestamp(&metadata["elapsedNsStart"]);
    let to = timestamp(&metadata["elapsedNsEnd"]);
    assert!(from < to, "capture must observe a nonempty time window");
    let rows = frames
        .get(start..end)
        .expect("capture window outside transcript");
    assert!(
        rows.iter().all(|frame| (from..=to).contains(&frame.at)),
        "capture window timestamps must enclose its frames"
    );
    for topic in TOPICS {
        let count = events(rows).filter(|line| line.starts_with(topic)).count();
        assert_eq!(
            index(&metadata["notifications"][topic]),
            count,
            "{topic} count"
        );
    }
    Window {
        start,
        end,
        from,
        to,
        rows,
    }
}

fn events(rows: &[Frame]) -> impl Iterator<Item = &str> {
    rows.iter()
        .filter(|row| row.kind == "event")
        .map(|row| row.text.as_str())
}

fn transition_tallies(scenarios: &[Value], frames: &[Frame]) -> StartedTransitionTallies {
    let mut started = StartedTransitionTallies::default();
    for scenario in scenarios {
        let setting = match string(&scenario["name"]) {
            "fade-omitted-duration" => &mut started.fade,
            "merge-omitted-duration" => &mut started.merge,
            "zoom-omitted-duration" => &mut started.zoom,
            _ => continue,
        };
        let observation = check_window(&scenario["observationWindow"], frames);
        let mut tallies = events(observation.rows).filter(|line| line.starts_with("TALLY OK "));
        // A duplicate selects the captured publishing profile. Replay still
        // computes and compares each individual push within its window.
        *setting = tallies
            .next()
            .zip(tallies.next())
            .is_some_and(|(first, second)| first == second);
    }
    started
}

fn string(field: &Value) -> &str {
    field.as_str().expect("manifest string")
}

fn timestamp(field: &Value) -> u64 {
    field.as_u64().expect("manifest nonnegative integer")
}

fn index(field: &Value) -> usize {
    usize::try_from(timestamp(field)).expect("manifest index")
}

fn xml_file(directory: &Path, name: &str) -> String {
    let path = Path::new(name);
    assert!(
        path.file_name().and_then(|part| part.to_str()) == Some(name)
            && path.extension().is_some_and(|extension| extension == "xml"),
        "capture XML filename: {name}"
    );
    fs::read_to_string(directory.join(path)).expect("captured XML file")
}

fn input_for<'a>(state: &'a State, config: &Value, role: &str) -> &'a Input {
    let identity = &config["inputs"][role];
    let mut matching = state.inputs.iter().filter(|input| {
        input.key == string(&identity["key"])
            && input.kind.as_ref().map(|kind| kind.as_str()) == Some(string(&identity["type"]))
            && input.title == string(&identity["title"])
    });
    let input = matching
        .next()
        .expect("configured input in scratch baseline");
    assert!(
        matching.next().is_none() && input.number > 0,
        "ambiguous {role}"
    );
    input
}

fn cases(config: &Value, seed: &State) -> BTreeMap<String, String> {
    assert_eq!(config["schemaVersion"], 1, "fixture configuration version");
    assert_eq!(
        seed.preset.as_deref(),
        Some(string(&config["expectedPreset"]))
    );
    let program = input_for(seed, config, "program").number;
    let preview = input_for(seed, config, "preview").number;
    let target = input_for(seed, config, "target");
    assert_eq!((seed.program, seed.preview), (Some(program), Some(preview)));
    assert_ne!(program, preview);
    assert!(![program, preview].contains(&target.number), "third input");
    let mut cases = BTreeMap::from([(
        "subscription-control".to_owned(),
        Function::from(Function::preview_input(target.number)).line(),
    )]);
    let groups = config["scenarios"]
        .as_array()
        .expect("capture scenario groups");
    assert!(!groups.is_empty(), "capture must select a scenario group");
    for group in groups {
        let required: Vec<(String, String)> = match string(group) {
            "switching" => [
                ("fade", Function::fade()),
                ("merge", Function::merge()),
                ("zoom", Function::zoom()),
                ("wipe", Function::wipe()),
                ("slide", Function::slide()),
            ]
            .map(|(name, function)| {
                (
                    format!("{name}-omitted-duration"),
                    Function::from(function.input(InputRef::Key(target.key.clone()))).line(),
                )
            })
            .into_iter()
            .chain([(
                "cut-with-input".into(),
                Function::from(Function::cut().input(target.number)).line(),
            )])
            .collect(),
            "audio" => audio_cases(input_for(seed, config, "audio")),
            "ptz" => {
                let target = input_for(seed, config, "ptzTarget");
                assert_eq!(target.kind, Some(grafton_vmix::state::InputKind::Virtual));
                vec![(
                    "ptz-virtual-recall".into(),
                    Function::ptz_move_to_virtual_input_position(InputRef::Key(target.key.clone()))
                        .line(),
                )]
            }
            name => panic!("unexpected scenario group: {name}"),
        };
        for (name, command) in required {
            assert!(
                cases.insert(name, command).is_none(),
                "duplicate scenario group"
            );
        }
    }
    cases
}

fn audio_cases(input: &Input) -> Vec<(String, String)> {
    let number = input.number;
    let muted = input
        .audio
        .as_ref()
        .and_then(|audio| audio.muted)
        .expect("captured input mute");
    [
        (
            "audio-input-level",
            format!("FUNCTION SetVolume Input={number}&Value="),
        ),
        (
            "audio-input-fade",
            format!("FUNCTION SetVolumeFade Input={number}&Value="),
        ),
        (
            "audio-input-mute",
            if muted {
                Function::audio_on(number)
            } else {
                Function::audio_off(number)
            }
            .line(),
        ),
        (
            "audio-master-level",
            "FUNCTION SetMasterVolume Value=".into(),
        ),
        (
            "audio-headphones-level",
            "FUNCTION SetHeadphonesVolume Value=".into(),
        ),
    ]
    .map(|(name, command)| (name.into(), command))
    .into()
}

/// Verify the probe identity and return its requested fade time, if any.
fn probe_duration(name: &str, command: &str, expected: &str) -> u64 {
    if !expected.ends_with("Value=") {
        assert_eq!(command, expected, "{name} requested bytes");
        return 0;
    }
    let params = command
        .strip_prefix(expected)
        .and_then(|line| line.strip_suffix("\r\n"))
        .expect("captured fader command and target");
    let (level, delay) = if name == "audio-input-fade" {
        let decoded = percent_encoding::percent_decode_str(params)
            .decode_utf8()
            .expect("encoded fade");
        let (level, delay) = decoded.split_once(',').expect("level and fade duration");
        let delay = delay.parse::<u64>().expect("fade time in milliseconds");
        assert!(delay > 0, "fade probe needs a nonzero duration");
        (level.parse::<u8>(), delay)
    } else {
        (params.parse::<u8>(), 0)
    };
    assert!(
        matches!(level, Ok(0..=100)),
        "{name} expected a valid fader level"
    );
    delay
}

fn audio_field(state: &State, name: &str, number: u32) -> Option<f64> {
    let input = || state.input(number)?.audio.as_ref();
    match name {
        "audio-input-level" | "audio-input-fade" => input()?.amplitude,
        "audio-input-mute" => input()?.muted.map(|value| f64::from(u8::from(value))),
        "audio-master-level" => state.audio.master?.amplitude,
        "audio-headphones-level" => state.audio.master?.headphones_amplitude,
        _ => unreachable!("known audio case"),
    }
}

fn check_snapshot_files(
    directory: &Path,
    scenario: &Value,
    name: &str,
    expected: &str,
    observation: &[Exchange<'_>],
    recorded_reply: &Frame,
) {
    let (probe, samples) = observation.split_first().expect("captured probe");
    assert!(
        std::ptr::eq(probe.reply, recorded_reply),
        "{name} reply index"
    );
    let fade_ms = probe_duration(name, &probe.command.text, expected);
    assert_eq!(
        scenario["commands"],
        serde_json::json!([probe.command.text.trim_end()])
    );
    assert_eq!(
        scenario["replies"],
        serde_json::json!([probe.reply.text.trim_end()])
    );
    let snapshots = scenario["snapshots"].as_array().expect("capture snapshots");
    assert!(
        samples.len() >= 2 && samples.len() == snapshots.len(),
        "{name} XML samples"
    );
    let last_request = samples.last().expect("closing sample").command.at;
    assert!(
        samples[0].command.at < last_request
            && (last_request - probe.reply.at) / 1_000_000 >= fade_ms,
        "{name} lacks observations over the requested effect"
    );
    for (sample, snapshot) in samples.iter().zip(snapshots) {
        let frame = sample.body.expect("observation snapshot must use XML");
        assert!(
            timestamp(&snapshot["elapsedNs"]) >= frame.at,
            "{name} sample timestamp"
        );
        assert_eq!(
            frame.text,
            xml_file(directory, string(&snapshot["file"])),
            "{name} XML bytes"
        );
    }
}

fn check_pose(manifest: &Value, scenario: &Value, from: u64, to: u64, restored_at: u64) {
    fn pose(reading: &Value) -> [f64; 3] {
        let pose = ["pan", "tilt", "zoom"]
            .map(|axis| reading["pose"][axis].as_f64().expect("PTZ pose data"));
        for (value, bounds) in pose
            .into_iter()
            .zip([-180.0..=180.0, -90.0..=90.0, 0.0..=1.0])
        {
            assert!(bounds.contains(&value), "PTZ reading outside axis range");
        }
        pose
    }
    let tolerance = ["pan", "tilt", "zoom"].map(|axis| {
        manifest["poseTolerance"][axis]
            .as_f64()
            .expect("PTZ pose tolerance")
    });
    for (value, limit) in tolerance.into_iter().zip([180.0, 90.0, 1.0]) {
        assert!(
            value > 0.0 && value < limit,
            "PTZ tolerance outside axis range"
        );
    }
    let before = scenario["poseBefore"]
        .as_array()
        .expect("pose before recall");
    let after = &scenario["poseAfter"];
    let rest = &scenario["restoration"];
    let returned = rest["poseSamples"].as_array().expect("returned pose");
    assert!(!before.is_empty());
    let (final_read, stable_reads) = returned.split_last().expect("final PTZ read");
    assert!(
        rest["returnErrors"]
            .as_array()
            .expect("PTZ return errors")
            .is_empty()
    );
    let baseline = pose(&manifest["initialPose"]);
    let time = |sample: &Value| timestamp(&sample["elapsedNs"]);
    assert!(time(&manifest["initialPose"]) <= time(&before[0]));
    assert!(time(before.last().expect("last initial pose")) <= from);
    assert!((from..=to).contains(&time(after)));
    assert!(
        returned
            .windows(2)
            .all(|pair| time(&pair[0]) <= time(&pair[1]))
    );
    assert!(
        returned
            .iter()
            .all(|sample| time(sample) >= to && time(sample) <= restored_at)
    );
    let near = |sample| {
        pose(sample)
            .into_iter()
            .zip(baseline)
            .zip(tolerance)
            .all(|((seen, initial), tolerance)| (seen - initial).abs() <= tolerance)
    };
    assert!(
        before.iter().all(near),
        "PTZ camera must start at the baseline pose"
    );
    assert_eq!(scenario["stateChangeObserved"], !near(after));
    let stable_end = stable_reads.last().expect("PTZ stability reads");
    let stable_start = stable_reads
        .iter()
        .rev()
        .take_while(|sample| near(sample))
        .last()
        .expect("PTZ stability reads at baseline");
    assert!(
        time(stable_end) - time(stable_start) >= PTZ_RETURN_STABILITY_NS,
        "PTZ return must stay at baseline for 1.15 seconds"
    );
    assert!(
        time(final_read) > time(stable_end) && near(final_read),
        "final PTZ baseline read"
    );
    eprintln!("PTZ pose reads validated as external capture evidence");
}

struct Replay<'a> {
    simulator: &'a SimServer,
    client: Client,
    clock: u64,
    mismatches: Vec<String>,
}

impl<'a> Replay<'a> {
    async fn connect(simulator: &'a SimServer) -> Self {
        let client = connect(simulator.local_addr())
            .await
            .expect("capture replay stream");
        Self {
            simulator,
            client,
            clock: 0,
            mismatches: Vec::new(),
        }
    }

    async fn advance_to(&mut self, now: u64) {
        let delta = now
            .checked_sub(self.clock)
            .expect("replay window time order");
        self.simulator.advance(Duration::from_nanos(delta)).await;
        self.clock = now;
    }

    async fn window(&mut self, label: &str, rows: &[Frame], end: u64) {
        let mut pushes = Vec::new();
        for exchange in exchanges(rows) {
            let at = exchange.command.at;
            self.advance_to(at).await;
            self.client
                .get_mut()
                .write_all(exchange.command.text.as_bytes())
                .await
                .expect("replay write");
            let reply = receive_reply(
                &mut self.client,
                reply_prefix(&exchange.command.text),
                &mut pushes,
            )
            .await
            .expect("replayed reply");
            let matches = match exchange.body {
                Some(body) => normalise_meters(xml_body(&reply)) == normalise_meters(&body.text),
                None => reply == exchange.reply.text.as_bytes(),
            };
            if !matches {
                self.mismatches.push(format!(
                    "{label}: {} at {at} ns differs",
                    exchange.command.text.trim_end()
                ));
            }
        }
        // A VERSION reply follows any pushes queued through the window's end.
        self.advance_to(end).await;
        self.client
            .get_mut()
            .write_all(b"VERSION\r\n")
            .await
            .expect("replay barrier");
        receive_reply(&mut self.client, "VERSION ", &mut pushes)
            .await
            .expect("replay barrier reply");
        let expected: Vec<_> = events(rows).collect();
        if pushes != expected {
            self.mismatches.push(format!(
                "{label}: ordered pushes differ\ncaptured {expected:?}\nsimulated {pushes:?}"
            ));
        }
    }

    async fn finish(mut self) -> Vec<String> {
        let gaps = self.simulator.uncharacterised().await;
        if !gaps.is_empty() {
            self.mismatches.push(format!(
                "uncharacterised wire behavior: {}",
                gaps.join(", ")
            ));
        }
        self.mismatches
    }
}

fn check_subscription(
    manifest: &Value,
    frames: &[Frame],
    prefix: &[Exchange<'_>],
    control: &Window<'_>,
) {
    for topic in TOPICS {
        let subscription = &manifest["subscriptions"][topic];
        assert_eq!(
            subscription["acknowledged"], true,
            "{topic} subscription acknowledgment"
        );
        assert_eq!(
            subscription["controlPushObserved"], true,
            "{topic} control push observed"
        );
        let registered_at = index(&subscription["transcriptStart"]);
        assert!(
            registered_at < control.start,
            "{topic} subscribed before control"
        );
        let command = &frames[registered_at];
        let exchange = prefix
            .iter()
            .find(|exchange| std::ptr::eq(exchange.command, command))
            .expect("subscription command and reply frames before control");
        assert_eq!(exchange.command.text, format!("SUBSCRIBE {topic}\r\n"));
        assert_eq!(
            exchange.reply.text,
            format!("SUBSCRIBE OK {topic} Subscribed\r\n")
        );
        assert_eq!(
            string(&subscription["reply"]),
            exchange.reply.text.trim_end()
        );
        assert!(
            events(control.rows).any(|line| line.starts_with(topic)),
            "{topic} missing from control wire frames"
        );
    }
    assert_eq!(
        prefix.len(),
        3,
        "baseline and two subscriptions before control"
    );
    assert_eq!(prefix[0].command.text, "XML\r\n");
}

#[tokio::test]
#[ignore = "replays a saved capture offline: requires VMIX_CAPTURE_INPUT"]
async fn replay_saved_contract_capture() {
    let path = std::env::var_os("VMIX_CAPTURE_INPUT").expect("VMIX_CAPTURE_INPUT required");
    let _ = assert_contract_directory(Path::new(&path)).await;
}

#[tokio::test]
async fn captured_switching_contracts_match() {
    let _ = assert_contract_directory(&corpus_root().join("contracts-switching-20261206")).await;
}

#[tokio::test]
async fn captured_virtual_ptz_contract_matches() {
    let manifest = assert_contract_directory(&corpus_root().join("contracts-ptz-20261206")).await;
    let recall = capture_scenario(&manifest, "ptz-virtual-recall");
    assert_eq!(
        recall["stateChangeObserved"], true,
        "retained fixture records physical movement"
    );
}

#[test]
#[should_panic(expected = "PTZ return must stay at baseline for 1.15 seconds")]
fn ptz_final_reads_alone_do_not_prove_stability() {
    let manifest = capture_manifest(&corpus_root().join("contracts-ptz-20261206"));
    let mut recall = capture_scenario(&manifest, "ptz-virtual-recall").clone();
    let samples = recall["restoration"]["poseSamples"]
        .as_array_mut()
        .expect("return samples");
    drop(samples.drain(..samples.len() - 2));
    check_pose(
        &manifest,
        &recall,
        timestamp(&recall["observationWindow"]["elapsedNsStart"]),
        timestamp(&recall["observationWindow"]["elapsedNsEnd"]),
        timestamp(&recall["restoration"]["window"]["elapsedNsEnd"]),
    );
}

#[tokio::test]
#[should_panic(expected = "fade-omitted-duration observation: ordered pushes differ")]
async fn replay_rejects_matching_but_wrong_transition_tallies() {
    let directory = corpus_root().join("contracts-switching-20261206");
    let manifest = capture_manifest(&directory);
    let mut frames = capture_frames(&directory);
    let scenarios = manifest["scenarios"].as_array().expect("capture scenarios");
    let fade = capture_scenario(&manifest, "fade-omitted-duration");
    let window = check_window(&fade["observationWindow"], &frames);
    let range = window.start..window.end;
    let mut tallies = frames[range]
        .iter_mut()
        .filter(|frame| frame.kind == "event" && frame.text.starts_with("TALLY OK "));
    let first = tallies.next().expect("first Fade tally");
    let second = tallies.next().expect("second Fade tally");
    assert_eq!(first.text, second.text);
    let value = first
        .text
        .strip_prefix("TALLY OK ")
        .expect("tally prefix")
        .trim_end();
    let wrong = format!("TALLY OK {}\r\n", "0".repeat(value.len()));
    assert_ne!(first.text, wrong);
    first.text.clone_from(&wrong);
    second.text = wrong;
    assert!(transition_tallies(scenarios, &frames).fade);
    assert_contract_frames(&directory, &manifest, &frames).await;
}

fn capture_manifest(directory: &Path) -> Value {
    let bytes = fs::read(directory.join("manifest.json")).expect("contract manifest");
    let manifest: Value = serde_json::from_slice(&bytes).expect("contract manifest JSON");
    assert_eq!(manifest["schemaVersion"], 1, "capture manifest version");
    assert_eq!(manifest["mode"], "driveContracts", "contract capture mode");
    assert_eq!(manifest["completed"], true, "capture must be complete");
    assert_eq!(
        manifest["restored"], true,
        "capture must have verified restoration"
    );
    manifest
}

fn capture_scenario<'a>(manifest: &'a Value, name: &str) -> &'a Value {
    manifest["scenarios"]
        .as_array()
        .expect("capture scenarios")
        .iter()
        .find(|scenario| scenario["name"] == name)
        .expect("captured scenario")
}

fn capture_frames(directory: &Path) -> Vec<Frame> {
    captured_transcript(directory)
        .iter()
        .map(Frame::from_row)
        .collect()
}

async fn assert_contract_directory(directory: &Path) -> Value {
    let manifest = capture_manifest(directory);
    assert_contract_frames(directory, &manifest, &capture_frames(directory)).await;
    manifest
}

async fn assert_contract_frames(directory: &Path, manifest: &Value, frames: &[Frame]) {
    let baseline = xml_file(directory, "baseline.xml");
    let normalized = normalise_meters(&baseline);
    assert_eq!(
        normalise_meters(&xml_file(directory, "restored.xml")),
        normalized,
        "capture closing XML"
    );
    let seed = State::parse(&baseline).expect("valid baseline XML");
    let mut cases = cases(&manifest["configuration"], &seed);
    let scenarios = manifest["scenarios"].as_array().expect("capture scenarios");
    assert_eq!(cases.len(), scenarios.len(), "advertised scenario coverage");
    let (banner, _) = frames.split_first().expect("capture banner");
    assert_eq!(banner.kind, "banner");
    assert_eq!(
        banner.text,
        crate::support::BANNER,
        "simulator vMix version"
    );
    assert!(
        frames.windows(2).all(|pair| pair[0].at <= pair[1].at),
        "transcript time order"
    );
    let mut variants = Variants::default();
    variants.started_transition_tallies = transition_tallies(scenarios, frames);
    let simulator = SimServer::builder()
        .xml(&baseline)
        .clock(ClockMode::Manual)
        .variants(variants)
        .start()
        .await
        .expect("capture simulator");
    let mut replay = Replay::connect(&simulator).await;
    let mut previous_end = 1;

    for (position, scenario) in scenarios.iter().enumerate() {
        let name = string(&scenario["name"]);
        assert_eq!(
            position == 0,
            name == "subscription-control",
            "control before probes"
        );
        let expected = cases.remove(name).expect("distinct advertised probe");
        assert_eq!(scenario["completed"], true, "{name} completion");
        assert_eq!(
            scenario["restoration"]["verified"], true,
            "{name} restoration"
        );
        let before = check_window(&scenario["beforeWindow"], frames);
        let obs = check_window(&scenario["observationWindow"], frames);
        let restore = check_window(&scenario["restoration"]["window"], frames);
        assert!(
            previous_end <= before.start
                && before.end == obs.start
                && obs.end == restore.start
                && replay.clock <= before.from
                && before.to <= obs.from
                && obs.to <= restore.from,
            "{name} window ordering and coverage"
        );
        assert_eq!(index(&scenario["transcriptStart"]), obs.start);
        assert_eq!(index(&scenario["transcriptEnd"]), obs.end);
        let preceding = &frames[previous_end..before.start];
        let before_xml = xml_file(directory, string(&scenario["before"]));
        assert_eq!(
            normalise_meters(&before_xml),
            normalized,
            "{name} begins from the baseline"
        );
        let setup = exchanges(preceding);
        assert!(
            preceding
                .iter()
                .all(|row| (replay.clock..=before.from).contains(&row.at))
        );
        let (before_read, preflight) = setup.split_last().expect("before-scenario XML");
        assert_eq!(
            before_read
                .body
                .expect("captured before-scenario reply")
                .text,
            before_xml
        );
        let observation = exchanges(obs.rows);
        check_snapshot_files(
            directory,
            scenario,
            name,
            &expected,
            &observation,
            &frames[index(&scenario["replyTranscriptIndex"])],
        );
        if name == "subscription-control" {
            check_subscription(manifest, frames, preflight, &obs);
            assert_eq!(preflight[0].body.expect("initial XML frame").text, baseline);
            assert_eq!(scenario["stateChangeObserved"], true);
            let final_xml = observation
                .last()
                .expect("control closing snapshot")
                .body
                .expect("control XML");
            let settled = State::parse(&final_xml.text).expect("control state");
            let target = input_for(&seed, &manifest["configuration"], "target").number;
            assert_eq!(settled.preview, Some(target), "control must set Preview");
            let acts = format!("ACTS OK InputPreview {target} 1\r\n");
            assert!(
                events(obs.rows).any(|line| line == acts),
                "control ACTS for target"
            );
            let tally_slot = usize::try_from(target - 1).expect("tally index");
            assert!(
                events(obs.rows).any(|line| {
                    line.strip_prefix("TALLY OK ")
                        .is_some_and(|values| values.as_bytes().get(tally_slot) == Some(&b'2'))
                }),
                "control TALLY for target"
            );
        } else {
            assert!(
                preflight.is_empty(),
                "unexpected commands between scenario windows"
            );
        }
        let restoration = exchanges(restore.rows);
        let restored_xml = xml_file(directory, string(&scenario["restoration"]["file"]));
        assert_eq!(
            normalise_meters(&restored_xml),
            normalized,
            "{name} restored file"
        );
        let last = restoration.last().expect("restoration snapshots");
        assert_eq!(last.body.expect("restoration XML frame").text, restored_xml);
        assert!(
            restoration.iter().all(|exchange| exchange.body.is_some()
                || exchange.reply.text.starts_with("FUNCTION OK ")),
            "{name} restore replies"
        );
        if name == "ptz-virtual-recall" {
            check_pose(manifest, scenario, obs.from, obs.to, restore.to);
        }
        if name.starts_with("audio-") {
            let number = input_for(&seed, &manifest["configuration"], "audio").number;
            let baseline = audio_field(&seed, name, number);
            assert_eq!(
                scenario["stateChangeObserved"], true,
                "{name} did not exercise the audio control"
            );
            assert!(
                observation
                    .iter()
                    .filter_map(|exchange| exchange.body)
                    .any(|body| {
                        let state = State::parse(&body.text).expect("captured audio state");
                        audio_field(&state, name, number)
                            .is_some_and(|value| Some(value) != baseline)
                    }),
                "{name} requires an observed audio change before interpreting its pushes"
            );
        }

        for (phase, rows, end) in [
            ("setup", preceding, before.from),
            ("before", before.rows, before.to),
            ("observation", obs.rows, obs.to),
            ("restoration", restore.rows, restore.to),
        ] {
            replay.window(&format!("{name} {phase}"), rows, end).await;
        }
        previous_end = restore.end;
    }
    let remaining = &frames[previous_end..];
    let unsubscribe = exchanges(remaining);
    assert_eq!(unsubscribe.len(), 2);
    for (exchange, topic) in unsubscribe.iter().zip(["ACTS", "TALLY"]) {
        assert_eq!(exchange.command.text, format!("UNSUBSCRIBE {topic}\r\n"));
        assert_eq!(
            exchange.reply.text,
            format!("UNSUBSCRIBE OK {topic} Unsubscribed\r\n")
        );
    }
    replay
        .window(
            "unsubscribe",
            remaining,
            remaining.last().expect("closing frames").at,
        )
        .await;
    let mismatches = replay.finish().await;
    assert!(
        mismatches.is_empty(),
        "contract conformance failures\n{}",
        mismatches.join("\n")
    );
}

#[test]
#[should_panic(expected = "captured command lacks a reply")]
fn incomplete_window_cannot_pass_as_silent() {
    let command = Frame {
        at: 1,
        kind: "command".into(),
        text: "FUNCTION Cut Input=3\r\n".into(),
    };
    let _ = exchanges(&[command]);
}

#[test]
#[should_panic(expected = "ACTS count")]
fn declared_pushes_must_match_wire_frames() {
    let metadata = serde_json::json!({
        "transcriptStart": 0, "transcriptEnd": 0,
        "elapsedNsStart": 0, "elapsedNsEnd": 1_150_000_000_u64,
        "notifications": {"TALLY": 0, "ACTS": 1}
    });
    check_window(&metadata, &[]);
}

fn synthetic_frame(milliseconds: u64, kind: &str, text: impl Into<String>) -> Frame {
    Frame {
        at: milliseconds * 1_000_000,
        kind: kind.to_owned(),
        text: text.into(),
    }
}

#[tokio::test]
async fn replay_detects_push_moved_from_observation_to_restoration() {
    let baseline = concat!(
        "<vmix><version>29.0.0.47</version><inputs>",
        "<input number=\"1\" key=\"one\" type=\"Colour\" />",
        "<input number=\"2\" key=\"two\" type=\"Colour\" />",
        "<input number=\"3\" key=\"three\" type=\"Colour\" />",
        "</inputs><active>1</active><preview>2</preview></vmix>\r\n",
    );
    let frame = |at, kind, text: &str| synthetic_frame(at, kind, text);
    let header = format!("XML {}\r\n", baseline.len());
    for misplaced in [false, true] {
        let sim = SimServer::builder()
            .xml(baseline)
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("test simulator");
        let mut replay = Replay::connect(&sim).await;
        replay
            .window(
                "subscribe",
                &[
                    frame(0, "command", "SUBSCRIBE TALLY\r\n"),
                    frame(0, "reply", "SUBSCRIBE OK TALLY Subscribed\r\n"),
                    frame(0, "event", "TALLY OK 120\r\n"),
                ],
                0,
            )
            .await;
        let mut observation = vec![
            frame(1, "command", "FUNCTION CutDirect Input=3\r\n"),
            frame(1, "reply", "FUNCTION OK Completed\r\n"),
            frame(10, "command", "XML\r\n"),
            frame(10, "reply", header.as_str()),
            frame(10, "xmlBody", baseline),
        ];
        let mut restoration = vec![
            frame(32, "command", "FUNCTION CutDirect Input=1\r\n"),
            frame(32, "reply", "FUNCTION OK Completed\r\n"),
            frame(52, "event", "TALLY OK 120\r\n"),
            frame(60, "command", "XML\r\n"),
            frame(60, "reply", header.as_str()),
            frame(60, "xmlBody", baseline),
        ];
        if misplaced {
            restoration.insert(0, frame(31, "event", "TALLY OK 021\r\n"));
        } else {
            observation.push(frame(21, "event", "TALLY OK 021\r\n"));
        }
        replay.window("observation", &observation, 30_000_000).await;
        replay.window("restoration", &restoration, 65_000_000).await;
        let mismatches = replay.finish().await;
        if misplaced {
            assert_eq!(mismatches.len(), 2, "{mismatches:?}");
            assert!(mismatches[0].starts_with("observation: ordered pushes differ"));
            assert!(mismatches[1].starts_with("restoration: ordered pushes differ"));
        } else {
            assert!(mismatches.is_empty(), "{mismatches:?}");
        }
    }
}

#[tokio::test]
async fn replay_rejects_uncharacterised_requests_with_matching_ack() {
    let simulator = SimServer::builder()
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("test simulator");
    let mut replay = Replay::connect(&simulator).await;
    let frames = [
        synthetic_frame(
            0,
            "command",
            "FUNCTION PTZMoveToVirtualInputPosition Input=3\r\n",
        ),
        synthetic_frame(0, "reply", "FUNCTION OK Completed\r\n"),
    ];
    replay.window("virtual recall", &frames, 1).await;
    assert_eq!(
        replay.finish().await,
        [
            "uncharacterised wire behavior: PTZMoveToVirtualInputPosition of an input that is not virtual"
        ]
    );
}
