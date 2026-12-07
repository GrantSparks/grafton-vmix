//! The simulator through its public methods and a loopback TCP client, where
//! a test also needs the module's internals.

use std::time::{Duration, Instant};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

use super::{
    timing::{ADD_INPUT_DELAY, GT_STINGER_STOP},
    *,
};

/// Two NDI inputs with audio and one overlay channel: Program 1, Preview 2,
/// tally `12`.
const XML: &str = "<vmix><version>29.0.0.47</version><preset>test</preset><inputs><input key=\"a\" number=\"1\" type=\"NDI\" title=\"A\" shortTitle=\"A\" muted=\"False\" volume=\"100\" /><input key=\"b\" number=\"2\" type=\"NDI\" title=\"B &amp; C\" shortTitle=\"B &amp; C\" muted=\"False\" volume=\"100\" /></inputs><overlays><overlay number=\"1\" /></overlays><preview>2</preview><active>1</active><transitions><transition number=\"1\" effect=\"Fade\" duration=\"500\" /></transitions><unknown preserved=\"yes\" /></vmix>\r\n";

const OK: &str = "FUNCTION OK Completed\r\n";

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

async fn manual(xml: &str) -> SimServer {
    SimServer::builder()
        .xml(xml)
        .clock(ClockMode::Manual)
        .start()
        .await
        .expect("manual simulator")
}

/// Connect and read the banner.
async fn connect(sim: &SimServer) -> BufReader<TcpStream> {
    let mut stream = BufReader::new(
        TcpStream::connect(sim.local_addr())
            .await
            .expect("connection"),
    );
    assert_eq!(line(&mut stream).await, "VERSION OK 29.0.0.47\r\n");
    stream
}

/// The next line, failing the test when none arrives in time.
async fn line(stream: &mut BufReader<TcpStream>) -> String {
    let mut line = String::new();
    tokio::time::timeout(DEFAULT_WAIT_TIMEOUT, stream.read_line(&mut line))
        .await
        .expect("a line in time")
        .expect("line");
    line
}

async fn send(stream: &mut BufReader<TcpStream>, command: &str) {
    stream
        .get_mut()
        .write_all(format!("{command}\r\n").as_bytes())
        .await
        .expect("command");
}

async fn request(stream: &mut BufReader<TcpStream>, command: &str) -> String {
    send(stream, command).await;
    line(stream).await
}

/// Subscribe to TALLY and ACTS and return the initial tally push.
async fn subscribe(stream: &mut BufReader<TcpStream>) -> String {
    assert_eq!(
        request(stream, "SUBSCRIBE TALLY").await,
        "SUBSCRIBE OK TALLY Subscribed\r\n"
    );
    let tally = line(stream).await;
    assert_eq!(
        request(stream, "SUBSCRIBE ACTS").await,
        "SUBSCRIBE OK ACTS Subscribed\r\n"
    );
    tally
}

/// Send `XML` and return the reply's body.
async fn xml_query(stream: &mut BufReader<TcpStream>) -> Vec<u8> {
    let header = request(stream, "XML").await;
    let length = header
        .strip_prefix("XML ")
        .and_then(|length| length.trim().parse::<usize>().ok())
        .expect("XML header");
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.expect("XML body");
    body
}

async fn program(sim: &SimServer) -> Option<u32> {
    xml::program(&sim.xml().await)
}

/// The identity of the connection accepted last.
async fn newest(sim: &SimServer) -> ConnectionId {
    *sim.connections().await.last().expect("an open connection")
}

#[tokio::test]
async fn xml_round_trip_is_exact() {
    let sim = manual(XML).await;
    assert_eq!(sim.xml().await, XML);
    let mut stream = connect(&sim).await;
    assert_eq!(xml_query(&mut stream).await, XML.as_bytes());
}

#[tokio::test]
async fn the_builder_defaults_to_the_baseline_in_real_time_on_loopback() {
    let builder = SimBuilder::default();
    let debug = format!("{builder:?}");
    assert!(debug.contains("RealTime") && debug.contains("127.0.0.1:0"));
    let before = Instant::now();
    let sim = builder.start().await.expect("default simulator");
    assert_eq!(sim.xml().await, BASELINE_XML);
    assert!(sim.local_addr().ip().is_loopback());
    assert_ne!(sim.local_addr().port(), 0);
    assert!(before <= sim.epoch() && sim.epoch() <= Instant::now());
    assert!(format!("{sim:?}").contains("RealTime"));
}

#[tokio::test]
async fn the_builder_stores_a_document_as_vmix_sends_it_and_rejects_others() {
    let sim = SimServer::builder()
        .xml("\u{feff}\n<vmix><inputs /></vmix>")
        .start()
        .await
        .expect("a document with a byte order mark");
    assert_eq!(sim.xml().await, "<vmix><inputs /></vmix>\r\n");
    let error = SimServer::builder()
        .xml("<html></html>")
        .start()
        .await
        .expect_err("not a vMix document");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[tokio::test]
async fn console_transition_and_catalog_actions_keep_their_origin() {
    let sim = manual(XML).await;
    let transition = OperatorAction::Transition {
        input: 2,
        duration: Duration::from_secs(2),
    };
    sim.operate(transition).await;
    sim.advance(ms(1999)).await;
    assert_eq!(program(&sim).await, Some(1));
    sim.advance(ms(1)).await;
    assert_eq!(program(&sim).await, Some(2));

    let original = sim.xml().await;
    sim.operate(OperatorAction::AddColour).await;
    let added = sim
        .applied_effects()
        .await
        .last()
        .map(|effect| effect.kind.clone());
    assert_eq!(added, Some(EffectKind::AddColour { input: 3 }));
    assert!(sim.xml().await.contains("type=\"Colour\""));
    sim.operate(OperatorAction::Remove(3)).await;
    assert_eq!(sim.xml().await, original);

    assert!(sim.commands().await.is_empty());
    let effects = sim.applied_effects().await;
    let kinds: Vec<_> = effects.iter().map(|effect| effect.kind.clone()).collect();
    assert_eq!(
        kinds,
        [
            EffectKind::TransitionStarted { input: 2 },
            EffectKind::TransitionCompleted { input: 2 },
            EffectKind::AddColour { input: 3 },
            EffectKind::Remove { input: 3 },
        ]
    );
    assert!(
        effects
            .iter()
            .all(|effect| effect.origin == EffectOrigin::Console)
    );
}

#[tokio::test]
async fn colour_replaces_blank_and_removal_retains_the_other_placeholder() {
    let original =
        include_str!("../../tests/corpus/29.0.0.47/disposable-catalog-20261123/baseline.xml");
    let sim = manual(original).await;
    let original_inputs = xml::inputs(original);
    let retained_key = xml::attr(&original_inputs[1], "key").expect("second blank key");

    sim.operate(OperatorAction::AddColour).await;
    let added = xml::inputs(&sim.xml().await);
    assert_eq!(added.len(), 2);
    assert_eq!(xml::attr(&added[0], "type").as_deref(), Some("Colour"));
    assert_eq!(
        xml::attr(&added[1], "key").as_deref(),
        Some(retained_key.as_str())
    );
    let colour_key = xml::attr(&added[0], "key").expect("created colour key");

    sim.operate(OperatorAction::Remove(1)).await;
    let removed = xml::inputs(&sim.xml().await);
    assert_eq!(removed.len(), 2);
    assert_eq!(xml::attr(&removed[0], "number").as_deref(), Some("1"));
    assert_eq!(
        xml::attr(&removed[0], "key").as_deref(),
        Some(retained_key.as_str())
    );
    assert_eq!(xml::attr(&removed[1], "number").as_deref(), Some("2"));
    assert_eq!(xml::attr(&removed[1], "type").as_deref(), Some("Blank"));
    let regenerated_key = xml::attr(&removed[1], "key").expect("regenerated placeholder key");
    assert_ne!(regenerated_key, retained_key);
    assert_ne!(regenerated_key, colour_key);
    assert_eq!(program(&sim).await, Some(1));
    // Preview followed its input from 2 to 1 (`restored.xml`).
    assert_eq!(xml::preview(&sim.xml().await), Some(1));

    sim.operate(OperatorAction::AddColour).await;
    let readded = xml::inputs(&sim.xml().await);
    assert_ne!(xml::attr(&readded[0], "key"), Some(colour_key));
}

#[tokio::test]
async fn console_cut_supersedes_an_earlier_pending_take() {
    let sim = manual(XML).await;
    sim.operate(OperatorAction::AddColour).await;
    let mut host = connect(&sim).await;
    assert_eq!(request(&mut host, "FUNCTION CutDirect Input=2").await, OK);

    sim.operate(OperatorAction::Cut(3)).await;
    sim.advance(ms(100)).await;
    assert_eq!(program(&sim).await, Some(3));
    assert!(
        sim.applied_effects()
            .await
            .iter()
            .all(|effect| effect.origin == EffectOrigin::Console)
    );
}

#[tokio::test]
async fn built_documents_are_served_byte_for_byte_and_resolve_decoded_titles() {
    let xml = Document::new()
        .input("Colour", "A & <B>")
        .input("GT", "Caf\u{e9} \"'")
        .program(2)
        .preview(1)
        .to_xml();
    let sim = manual(&xml).await;
    assert_eq!(sim.xml().await, xml);
    assert_eq!(xml::program(&xml), Some(2));
    assert_eq!(xml::preview(&xml), Some(1));
    assert_eq!(xml::resolve(&xml, "A & <B>"), Some(1));
    let mut stream = connect(&sim).await;
    assert_eq!(
        request(&mut stream, "FUNCTION CutDirect Input=A%20%26%20%3CB%3E").await,
        OK
    );
    sim.advance(ms(20)).await;
    assert_eq!(program(&sim).await, Some(1));
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn an_effect_records_the_command_that_caused_it_after_the_reply() {
    let sim = manual(XML).await;
    let mut stream = connect(&sim).await;
    assert_eq!(
        request(&mut stream, "FUNCTION PreviewInput Input=1").await,
        OK
    );
    let transcript = sim.transcript().await;
    let directions: Vec<_> = transcript.iter().map(|row| row.direction).collect();
    assert_eq!(
        directions,
        [Direction::Sent, Direction::Received, Direction::Sent]
    );
    let (command, reply) = (&transcript[1], &transcript[2]);
    assert_eq!(command.bytes, b"FUNCTION PreviewInput Input=1\r\n");
    assert_eq!(reply.bytes, OK.as_bytes());
    assert!(transcript.iter().all(|row| row.elapsed == Duration::ZERO));
    let connection = newest(&sim).await;
    assert!(transcript.iter().all(|row| row.connection == connection));

    // A preview applies at the command's own instant, but after its reply.
    let effects = sim.applied_effects().await;
    assert_eq!(effects.len(), 1);
    assert_eq!(
        effects[0].origin,
        EffectOrigin::Tcp {
            connection,
            sequence: command.sequence,
            command: "FUNCTION PreviewInput Input=1".to_owned(),
        }
    );
    assert_eq!(effects[0].kind, EffectKind::Preview { input: 1 });
    assert!(effects[0].sequence > reply.sequence);
    assert_eq!(effects[0].elapsed, Duration::ZERO);

    sim.operate(OperatorAction::Preview(2)).await;
    assert_eq!(sim.applied_effects().await[1].origin, EffectOrigin::Console);
    assert_eq!(sim.commands().await.len(), 1);
}

#[tokio::test]
async fn pushes_of_an_effect_follow_the_reply_of_its_command() {
    let sim = manual(XML).await;
    let mut stream = connect(&sim).await;
    assert_eq!(subscribe(&mut stream).await, "TALLY OK 12\r\n");
    send(&mut stream, "FUNCTION PreviewInput Input=1").await;
    assert_eq!(line(&mut stream).await, OK);
    assert_eq!(line(&mut stream).await, "ACTS OK InputPreview 2 0\r\n");
    assert_eq!(line(&mut stream).await, "ACTS OK InputPreview 1 1\r\n");
    assert_eq!(line(&mut stream).await, "TALLY OK 10\r\n");
}

#[tokio::test]
async fn raw_replies_replace_replies_and_the_server_drop_closes_connections() {
    let sim = manual(XML).await;
    let mut stream = connect(&sim).await;
    let faults = Faults {
        raw_replies: [b"FUNCTION OKAY\r\n".to_vec(), b"BYE?\r\n".to_vec()].into(),
        ..Faults::default()
    };
    sim.set_faults(faults).await;
    assert_eq!(
        request(&mut stream, "FUNCTION PreviewInput Input=1").await,
        "FUNCTION OKAY\r\n"
    );
    // The replaced FUNCTION was not performed, and QUIT does not close.
    sim.advance(Duration::from_secs(1)).await;
    assert!(sim.applied_effects().await.is_empty());
    assert_eq!(request(&mut stream, "QUIT").await, "BYE?\r\n");
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK 12\r\n");

    drop(sim);
    let mut line = String::new();
    let length = tokio::time::timeout(Duration::from_secs(1), stream.read_line(&mut line))
        .await
        .expect("closed in time")
        .expect("clean close");
    assert_eq!(length, 0);
}

#[tokio::test]
async fn connection_faults_apply_to_their_connection_until_it_closes() {
    let sim = manual(XML).await;
    let mut own = connect(&sim).await;
    let own_id = newest(&sim).await;
    let mut other = connect(&sim).await;
    let faults = Faults {
        raw_replies: [b"FIRST\r\n".to_vec(), b"SECOND\r\n".to_vec()].into(),
        ..Faults::default()
    };
    assert!(sim.set_connection_faults(own_id, faults.clone()).await);
    assert_eq!(
        request(&mut other, "VERSION").await,
        "VERSION OK 29.0.0.47\r\n"
    );
    assert_eq!(request(&mut own, "VERSION").await, "FIRST\r\n");
    assert_eq!(request(&mut own, "TALLY").await, "SECOND\r\n");
    assert_eq!(request(&mut own, "TALLY").await, "TALLY OK 12\r\n");

    drop(own);
    sim.wait_for_connection_closed(own_id)
        .await
        .expect("the client closed");
    assert!(!sim.connections().await.contains(&own_id));
    // Faults for a closed connection are discarded, not kept for later.
    sim.set_connection_faults(own_id, faults).await;
    assert_eq!(request(&mut other, "TALLY").await, "TALLY OK 12\r\n");
}

#[tokio::test]
async fn a_function_error_is_taken_from_the_faults_its_connection_uses() {
    let sim = manual(XML).await;
    let faults = Faults {
        next_function_error: Some("Server".into()),
        ..Faults::default()
    };
    sim.set_faults(faults).await;
    let mut own = connect(&sim).await;
    let faults = Faults {
        next_function_error: Some("Own".into()),
        ..Faults::default()
    };
    sim.set_connection_faults(newest(&sim).await, faults).await;
    let mut other = connect(&sim).await;
    let preview = "FUNCTION PreviewInput Input=1";
    assert_eq!(request(&mut own, preview).await, "FUNCTION ER Own\r\n");
    // One-shot, and the server-wide fault does not apply to a connection
    // with its own faults.
    assert_eq!(request(&mut own, preview).await, OK);
    // The second accepted request names the input now off Preview, so it
    // takes effect.
    let preview = "FUNCTION PreviewInput Input=2";
    assert_eq!(request(&mut other, preview).await, "FUNCTION ER Server\r\n");
    assert_eq!(request(&mut other, preview).await, OK);
    assert_eq!(sim.applied_effects().await.len(), 2, "only the accepted");
}

#[tokio::test]
async fn an_xml_body_limit_truncates_the_reply_and_closes() {
    let sim = manual(XML).await;
    let faults = Faults {
        xml_body_limit: Some(10),
        ..Faults::default()
    };
    sim.set_faults(faults).await;
    let mut stream = connect(&sim).await;
    let id = newest(&sim).await;
    assert_eq!(
        request(&mut stream, "XML").await,
        format!("XML {}\r\n", XML.len())
    );
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).await.expect("truncated body");
    assert_eq!(rest, &XML.as_bytes()[..10]);
    sim.wait_for_connection_closed(id)
        .await
        .expect("closed by the fault");
}

#[tokio::test]
async fn xml_and_banner_delays_hold_back_their_replies_on_the_wall_clock() {
    let delay = ms(150);
    let sim = manual(XML).await;
    let connect_faults = ConnectFaults {
        banner_delay: delay,
        ..ConnectFaults::default()
    };
    sim.set_connect_faults(connect_faults).await;
    let faults = Faults {
        xml_delay: delay,
        ..Faults::default()
    };
    sim.set_faults(faults).await;
    let started = Instant::now();
    let mut stream = connect(&sim).await;
    assert!(started.elapsed() >= delay, "banner after {delay:?}");

    let started = Instant::now();
    assert_eq!(
        request(&mut stream, "VERSION").await,
        "VERSION OK 29.0.0.47\r\n"
    );
    assert!(started.elapsed() < delay, "only XML is delayed");
    let started = Instant::now();
    assert_eq!(xml_query(&mut stream).await, XML.as_bytes());
    assert!(started.elapsed() >= delay, "XML after {delay:?}");
    // The manual clock did not move.
    assert!(
        sim.transcript()
            .await
            .iter()
            .all(|row| row.elapsed == Duration::ZERO)
    );
}

#[tokio::test]
async fn variants_select_each_captured_alternative() {
    async fn start(variants: Variants) -> (SimServer, BufReader<TcpStream>) {
        let sim = SimServer::builder()
            .clock(ClockMode::Manual)
            .variants(variants)
            .start()
            .await
            .expect("simulator");
        let host = connect(&sim).await;
        (sim, host)
    }
    async fn took_at(sim: &SimServer, host: &mut BufReader<TcpStream>, command: &str) -> Duration {
        assert_eq!(request(host, command).await, OK);
        sim.advance(Duration::from_secs(1)).await;
        sim.applied_effects()
            .await
            .last()
            .expect("an effect")
            .elapsed
    }

    let (sim, mut host) = start(Variants::default()).await;
    assert_eq!(took_at(&sim, &mut host, "FUNCTION Cut").await, ms(20));
    assert_eq!(program(&sim).await, Some(4));
    let at = took_at(&sim, &mut host, "FUNCTION FadeToBlack").await;
    assert_eq!(at, Duration::from_secs(1) + ms(20));
    let at = took_at(&sim, &mut host, "FUNCTION StartStreaming").await;
    assert_eq!(at, Duration::from_secs(2) + ms(575));

    let variants = Variants {
        bare_cut: BareCutTiming::Late,
        fade_to_black_on: FadeToBlackOnTiming::Immediate,
        unconfigured_streaming: UnconfiguredStreamingNotification::Silent,
        ..Variants::default()
    };
    let (sim, mut host) = start(variants).await;
    assert_eq!(took_at(&sim, &mut host, "FUNCTION Cut").await, ms(50));
    let at = took_at(&sim, &mut host, "FUNCTION FadeToBlack").await;
    assert_eq!(at, Duration::from_secs(1));
    assert_eq!(request(&mut host, "FUNCTION StartStreaming").await, OK);
    sim.advance(Duration::from_secs(1)).await;
    assert_eq!(sim.applied_effects().await.len(), 2, "no streaming event");
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn operator_overlay_changes_the_channel_and_pushes_its_event() {
    let sim = manual(XML).await;
    let mut observer = connect(&sim).await;
    assert_eq!(subscribe(&mut observer).await, "TALLY OK 12\r\n");

    let overlay = |input| OperatorAction::Overlay { channel: 1, input };
    sim.operate(overlay(Some(2))).await;
    assert!(
        sim.xml()
            .await
            .contains("<overlay number=\"1\">2</overlay>")
    );
    assert_eq!(line(&mut observer).await, "ACTS OK Overlay1 2 1\r\n");
    assert_eq!(line(&mut observer).await, "TALLY OK 11\r\n");

    sim.operate(overlay(None)).await;
    assert!(sim.xml().await.contains("<overlay number=\"1\" />"));
    assert_eq!(line(&mut observer).await, "ACTS OK Overlay1 2 0\r\n");
    assert_eq!(line(&mut observer).await, "TALLY OK 12\r\n");
    assert_eq!(
        request(&mut observer, "ACTS Overlay1").await,
        "ACTS ER No Input\r\n"
    );
}

#[tokio::test]
async fn audio_events_precede_the_reply_of_their_function() {
    let sim = manual(XML).await;
    let mut stream = connect(&sim).await;
    subscribe(&mut stream).await;
    send(&mut stream, "FUNCTION SetVolume Input=1&Value=50").await;
    assert_eq!(line(&mut stream).await, "ACTS OK InputVolume 1 0.0625\r\n");
    assert_eq!(line(&mut stream).await, OK);

    // A held reply waits; the event does not.
    let hold = sim.hold_next_function_reply().await;
    send(&mut stream, "FUNCTION AudioOff Input=1").await;
    assert_eq!(line(&mut stream).await, "ACTS OK InputAudio 1 0\r\n");
    hold.release();
    assert_eq!(line(&mut stream).await, OK);

    // Split writes keep the order.
    let faults = Faults {
        split_write_at: Some(4),
        ..Faults::default()
    };
    sim.set_faults(faults).await;
    send(&mut stream, "FUNCTION AudioOn Input=1").await;
    assert_eq!(line(&mut stream).await, "ACTS OK InputAudio 1 1\r\n");
    assert_eq!(line(&mut stream).await, OK);
    assert!(sim.uncharacterised().await.is_empty());
    let kinds: Vec<_> = sim
        .applied_effects()
        .await
        .into_iter()
        .map(|effect| effect.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            EffectKind::Volume {
                input: 1,
                level: 50.0
            },
            EffectKind::Mute {
                input: 1,
                muted: true
            },
            EffectKind::Mute {
                input: 1,
                muted: false
            },
        ]
    );
}

#[tokio::test]
async fn a_volume_fade_publishes_on_a_real_time_clock() {
    let sim = SimServer::builder()
        .xml(XML)
        .start()
        .await
        .expect("simulator");
    let mut stream = connect(&sim).await;
    let subscribed = request(&mut stream, "SUBSCRIBE ACTS").await;
    assert_eq!(subscribed, "SUBSCRIBE OK ACTS Subscribed\r\n");
    let started = Instant::now();
    send(&mut stream, "FUNCTION SetVolumeFade Input=1&Value=50%2C200").await;
    assert_eq!(line(&mut stream).await, OK);
    for value in ["0.4822529", "0.1157889", "0.0625"] {
        let expected = format!("ACTS OK InputVolume 1 {value}\r\n");
        assert_eq!(line(&mut stream).await, expected);
    }
    // The last publish is due 265 ms after the command.
    assert!(started.elapsed() >= ms(265));
    assert!(sim.uncharacterised().await.is_empty());
}

/// In real time the reply to `AddInput` waits out the delay before the
/// input appears, so every line that adds an input replies after it. A line
/// that does not name `AddInput` a single space after `FUNCTION` adds
/// nothing.
#[tokio::test]
async fn every_line_that_adds_an_input_replies_after_the_add_input_delay() {
    let sim = SimServer::builder()
        .xml(XML)
        .start()
        .await
        .expect("real-time simulator");
    let mut stream = connect(&sim).await;
    let lines = [
        (
            "FUNCTIONAddInput Value=Colour|Red",
            "FUNCTIONAddInput ER Unknown Command\r\n",
        ),
        ("FUNCTION  AddInput Value=Colour|Red", OK),
        ("FUNCTION\tAddInput Value=Colour|Red", OK),
        ("FUNCTION AddInput Value=Colour|Red", OK),
        ("FUNCTION AddInput Value=Colour%7CBlue", OK),
    ];
    let mut waited = Vec::new();
    for (line, reply) in lines {
        let sent = Instant::now();
        assert_eq!(request(&mut stream, line).await, reply, "{line:?}");
        waited.push((line, sent.elapsed()));
    }
    // Each input is added the delay after its reply, so once the last
    // line's is, so is any earlier line's.
    let last = "FUNCTION AddInput Value=Colour%7CBlue";
    sim.wait_for_effect(
        |effect| matches!(&effect.origin, EffectOrigin::Tcp { command, .. } if command == last),
    )
    .await
    .expect("the last line adds an input");
    let effects = sim.applied_effects().await;
    let adding: Vec<_> = effects
        .iter()
        .filter_map(|effect| match (&effect.kind, &effect.origin) {
            (EffectKind::AddColour { .. }, EffectOrigin::Tcp { command, .. }) => {
                Some(command.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(adding, ["FUNCTION AddInput Value=Colour|Red", last]);
    for (line, elapsed) in waited {
        if adding.contains(&line) {
            assert!(elapsed >= ADD_INPUT_DELAY, "{line:?} after {elapsed:?}");
        }
    }
    assert_eq!(
        sim.uncharacterised().await,
        ["FUNCTION without a name after a single space"]
    );
}

#[tokio::test]
async fn operator_audio_changes_push_nothing_and_record_the_gap_only_when_observable() {
    let sim = manual(XML).await;
    let volume = |sim_xml: &str, input| {
        let header = xml::input(sim_xml, input).expect("input");
        xml::attr(&header, "volume")
    };

    // No connection is subscribed, so the missing pushes cannot be observed.
    sim.operate(OperatorAction::Volume {
        input: 1,
        level: 50.0,
    })
    .await;
    assert_eq!(volume(&sim.xml().await, 1).as_deref(), Some("6.25"));
    assert!(sim.uncharacterised().await.is_empty());

    // No capture observed an operator's audio change: nothing is pushed, and
    // a subscribed connection makes the gap observable, so it is recorded.
    let mut observer = connect(&sim).await;
    subscribe(&mut observer).await;
    sim.operate(OperatorAction::Volume {
        input: 1,
        level: 100.0,
    })
    .await;
    assert_eq!(volume(&sim.xml().await, 1).as_deref(), Some("100"));
    for muted in [true, false] {
        sim.operate(OperatorAction::Mute { input: 2, muted }).await;
        let header = xml::input(&sim.xml().await, 2).expect("input 2");
        let expected = if muted { "True" } else { "False" };
        assert_eq!(xml::attr(&header, "muted").as_deref(), Some(expected));
    }
    // The first line after the changes is the reply to a query.
    assert_eq!(request(&mut observer, "TALLY").await, "TALLY OK 12\r\n");
    assert_eq!(
        sim.uncharacterised().await,
        [
            "notifications of an input mute change",
            "notifications of an input volume change"
        ]
    );
}

#[tokio::test]
async fn injected_events_reach_only_subscribers_of_their_kind() {
    let sim = manual(XML).await;
    let mut acts = connect(&sim).await;
    assert_eq!(
        request(&mut acts, "SUBSCRIBE ACTS").await,
        "SUBSCRIBE OK ACTS Subscribed\r\n"
    );
    sim.inject_event("TALLY OK 21").await;
    sim.inject_event("ACTS OK Input 2 1\n").await;
    assert_eq!(line(&mut acts).await, "ACTS OK Input 2 1\r\n");
    assert_eq!(
        request(&mut acts, "VERSION").await,
        "VERSION OK 29.0.0.47\r\n",
        "the TALLY push was not forwarded"
    );
}

#[tokio::test]
async fn xmltext_decodes_entities_and_records_that_no_capture_shows_one() {
    let sim = manual(XML).await;
    let mut stream = connect(&sim).await;
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix/inputs/input[1]/@title").await,
        "XMLTEXT OK A\r\n"
    );
    assert!(sim.uncharacterised().await.is_empty());
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix/inputs/input[2]/@title").await,
        "XMLTEXT OK B & C\r\n"
    );
    assert_eq!(
        sim.uncharacterised().await,
        ["XMLTEXT of a value with an XML entity"]
    );
}

/// A line is answered by its first word, matched exactly. A first word that
/// is no keyword is an unknown command whatever follows it, as
/// `NOTACOMMAND` is in `events-20261123` and `edges-20261123`, and a
/// repeated keyword is part of what follows the first. None of these lines
/// changes anything, and none is a FUNCTION.
#[tokio::test]
async fn a_line_is_answered_by_its_exact_first_word() {
    let sim = manual(XML).await;
    let mut stream = connect(&sim).await;
    for (command, reply) in [
        (
            "FUNCTIONPreviewInput Input=1",
            "FUNCTIONPreviewInput ER Unknown Command\r\n",
        ),
        (
            "FUNCTIONX PreviewInput Input=1",
            "FUNCTIONX ER Unknown Command\r\n",
        ),
        (
            "XMLTEXT XMLTEXT vmix/version",
            "XMLTEXT ER XML Entry Not Found\r\n",
        ),
        ("ACTS ACTS Input", "ACTS ER No Input\r\n"),
        ("NONSENSE", "NONSENSE ER Unknown Command\r\n"),
        (
            "function PreviewInput Input=1",
            "function ER Unknown Command\r\n",
        ),
        ("TALLY x", "TALLY ER Unknown Command\r\n"),
        ("XML extra", "XML ER Unknown Command\r\n"),
        (
            " FUNCTION PreviewInput Input=1",
            "FUNCTION ER Unknown Command\r\n",
        ),
        // The captured forms of the repeated ones.
        ("XMLTEXT vmix/version", "XMLTEXT OK 29.0.0.47\r\n"),
        ("ACTS Input", "ACTS OK Input 1 1\r\n"),
    ] {
        assert_eq!(request(&mut stream, command).await, reply, "{command:?}");
    }
    sim.advance(Duration::from_secs(1)).await;
    assert_eq!(sim.xml().await, XML);
    assert!(sim.applied_effects().await.is_empty());
    assert!(sim.function_commands().await.is_empty());
    // The unknown first words are captured. The rest are forms no capture
    // shows, recorded once each by description.
    assert_eq!(
        sim.uncharacterised().await,
        [
            "ACTS of an activator other than Input, InputPreview or Overlay<n>",
            "TALLY with arguments",
            "XML with arguments",
            "XMLTEXT of a path other than vmix/<element> or vmix/inputs/input[<n>]/@<attribute>",
            "a line that starts with whitespace",
        ]
    );
}

const ACTS_FORM: &str = "ACTS of an activator other than Input, InputPreview or Overlay<n>";
const XMLTEXT_FORM: &str =
    "XMLTEXT of a path other than vmix/<element> or vmix/inputs/input[<n>]/@<attribute>";
const SUBSCRIBE_FORM: &str = "SUBSCRIBE of a topic other than TALLY or ACTS";
const NO_INPUT: &str = "ACTS ER No Input\r\n";
const NOT_FOUND: &str = "XMLTEXT ER XML Entry Not Found\r\n";

/// A line, the FUNCTIONs sent first, its expected reply and the form it is
/// recorded as.
type Row = (&'static [&'static str], &'static str, String, &'static str);

fn unknown(word: &str) -> String {
    format!("{word} ER Unknown Command\r\n")
}

/// The lines of the tables of issue 18, measured on the baseline document.
fn uncaptured_rows() -> Vec<Row> {
    let overlay: &[&str] = &["FUNCTION OverlayInput1In Input=5"];
    let rows: [Row; 36] = [
        (
            &["FUNCTION AudioOff Input=1"],
            "ACTS InputAudio",
            NO_INPUT.into(),
            ACTS_FORM,
        ),
        (
            &["FUNCTION MasterAudioOff"],
            "ACTS MasterAudio",
            NO_INPUT.into(),
            ACTS_FORM,
        ),
        (&[], "ACTS Streaming", NO_INPUT.into(), ACTS_FORM),
        (&[], "ACTS InputPlaying", NO_INPUT.into(), ACTS_FORM),
        (&[], "ACTS Bogus", NO_INPUT.into(), ACTS_FORM),
        (&[], "ACTS input", NO_INPUT.into(), ACTS_FORM),
        (&[], "ACTS", unknown("ACTS"), ACTS_FORM),
        (&[], "ACTS ACTS Input", NO_INPUT.into(), ACTS_FORM),
        (
            overlay,
            "ACTS Overlay+1",
            "ACTS OK Overlay+1 5 1\r\n".into(),
            ACTS_FORM,
        ),
        (
            overlay,
            "ACTS Overlay01",
            "ACTS OK Overlay01 5 1\r\n".into(),
            ACTS_FORM,
        ),
        (
            &[],
            "XMLTEXT vmix/audio/master/@volume",
            NOT_FOUND.into(),
            XMLTEXT_FORM,
        ),
        (
            &[],
            "XMLTEXT vmix/transitions/transition[1]/@effect",
            NOT_FOUND.into(),
            XMLTEXT_FORM,
        ),
        (
            &[],
            "XMLTEXT vmix/overlays/overlay[1]/@number",
            NOT_FOUND.into(),
            XMLTEXT_FORM,
        ),
        (
            &[],
            "XMLTEXT vmix/inputs/input[1]",
            NOT_FOUND.into(),
            XMLTEXT_FORM,
        ),
        (
            &[],
            "XMLTEXT vmix/inputs/input[@number='1']/@title",
            NOT_FOUND.into(),
            XMLTEXT_FORM,
        ),
        (&[], "XMLTEXT /vmix/version", NOT_FOUND.into(), XMLTEXT_FORM),
        (
            &[],
            "XMLTEXT vmix/version/text()",
            NOT_FOUND.into(),
            XMLTEXT_FORM,
        ),
        (&[], "XMLTEXT vmix", NOT_FOUND.into(), XMLTEXT_FORM),
        (&[], "XMLTEXT version", NOT_FOUND.into(), XMLTEXT_FORM),
        (&[], "XMLTEXT active", NOT_FOUND.into(), XMLTEXT_FORM),
        (
            &[],
            "XMLTEXT vmix/inputs/input[+1]/@title",
            "XMLTEXT OK NDI Camera1 (Chan 1)\r\n".into(),
            XMLTEXT_FORM,
        ),
        (
            &[],
            "XMLTEXT vmix/inputs/input[01]/@title",
            "XMLTEXT OK NDI Camera1 (Chan 1)\r\n".into(),
            XMLTEXT_FORM,
        ),
        (&[], "XMLTEXT", unknown("XMLTEXT"), XMLTEXT_FORM),
        (
            &[],
            "XMLTEXT XMLTEXT vmix/version",
            NOT_FOUND.into(),
            XMLTEXT_FORM,
        ),
        (&[], "TALLY x", unknown("TALLY"), "TALLY with arguments"),
        (&[], "TALLY ", unknown("TALLY"), "TALLY with arguments"),
        (&[], "TALLY\t", unknown("TALLY"), "TALLY with arguments"),
        (
            &[],
            " TALLY",
            unknown("TALLY"),
            "a line that starts with whitespace",
        ),
        (&[], "XML extra", unknown("XML"), "XML with arguments"),
        (
            &[],
            "VERSION 1",
            unknown("VERSION"),
            "VERSION with arguments",
        ),
        (&[], "QUIT now", unknown("QUIT"), "QUIT with arguments"),
        (&[], "SUBSCRIBE", unknown("SUBSCRIBE"), SUBSCRIBE_FORM),
        (&[], "SUBSCRIBE FOO", unknown("SUBSCRIBE"), SUBSCRIBE_FORM),
        (&[], "SUBSCRIBE tally", unknown("SUBSCRIBE"), SUBSCRIBE_FORM),
        (
            &[],
            "UNSUBSCRIBE FOO",
            unknown("UNSUBSCRIBE"),
            "UNSUBSCRIBE of a topic other than TALLY or ACTS",
        ),
        (&[], "", " ER Unknown Command\r\n".into(), "an empty line"),
    ];
    rows.into()
}

/// Where no capture shows a command's form, the reply is a guess: it is kept
/// as it was, the document is not changed, and the form is recorded once.
#[tokio::test]
async fn an_uncaptured_form_keeps_its_reply_and_is_recorded_once() {
    for (setup, command, reply, description) in uncaptured_rows() {
        let sim = SimServer::builder()
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("simulator");
        let mut stream = connect(&sim).await;
        for function in setup {
            assert_eq!(request(&mut stream, function).await, OK, "{function:?}");
        }
        sim.advance(Duration::from_secs(1)).await;
        let before = sim.uncharacterised().await;
        let document = sim.xml().await;
        assert_eq!(request(&mut stream, command).await, reply, "{command:?}");
        sim.advance(Duration::from_secs(1)).await;
        let mut expected = before;
        expected.push(description.to_owned());
        expected.sort();
        expected.dedup();
        assert_eq!(sim.uncharacterised().await, expected, "{command:?}");
        assert_eq!(sim.xml().await, document, "{command:?}");
    }
}

/// An `XMLTEXT` never answers with markup: an element with child elements is
/// answered with its text content, as vMix is inferred to answer.
#[tokio::test]
async fn xmltext_of_an_element_with_child_elements_answers_its_text_without_markup() {
    let document = "<vmix><version>29.0.0.47</version><audio><master volume=\"100\">a&amp;b<!-- c --></master>x<bus>y</bus><empty /></audio><inputs><input number=\"1\" title=\"T\" /><input number=\"2\" title=\"U\" /></inputs><active>1</active><preview>2</preview></vmix>\r\n";
    let sim = manual(document).await;
    let mut stream = connect(&sim).await;
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix/audio").await,
        "XMLTEXT OK a&bxy\r\n"
    );
    assert_eq!(
        sim.uncharacterised().await,
        [
            "XMLTEXT of a value with an XML entity",
            "XMLTEXT of an element with child elements"
        ]
    );
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix/inputs").await,
        "XMLTEXT OK \r\n"
    );
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix").await,
        NOT_FOUND,
        "the root is no element of the root"
    );
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix/audio/master").await,
        NOT_FOUND,
        "a path below an element is no element of the root"
    );
    assert_eq!(sim.xml().await, document);
}

/// The same on the baseline document, which the issue measured.
#[tokio::test]
async fn xmltext_of_a_baseline_container_carries_no_markup() {
    for path in ["vmix/audio", "vmix/inputs"] {
        let sim = SimServer::builder()
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("simulator");
        let mut stream = connect(&sim).await;
        let reply = request(&mut stream, &format!("XMLTEXT {path}")).await;
        assert!(reply.starts_with("XMLTEXT OK "), "{path}: {reply:?}");
        assert!(!reply.contains(['<', '>']), "{path}: {reply:?}");
        assert_eq!(
            sim.uncharacterised().await,
            ["XMLTEXT of an element with child elements"],
            "{path}"
        );
    }
}

/// Every form the corpus captures is answered without a record.
#[tokio::test]
async fn captured_forms_of_every_command_record_nothing() {
    let sim = manual(XML).await;
    let mut stream = connect(&sim).await;
    for (command, reply) in [
        ("VERSION", "VERSION OK 29.0.0.47\r\n"),
        ("TALLY", "TALLY OK 12\r\n"),
        ("ACTS Input", "ACTS OK Input 1 1\r\n"),
        ("ACTS InputPreview", "ACTS OK InputPreview 2 1\r\n"),
        ("ACTS Overlay1", NO_INPUT),
        ("ACTS Overlay12", NO_INPUT),
        ("XMLTEXT vmix/version", "XMLTEXT OK 29.0.0.47\r\n"),
        ("XMLTEXT vmix/preset", "XMLTEXT OK test\r\n"),
        ("XMLTEXT vmix/noSuchEntry", NOT_FOUND),
        ("XMLTEXT vmix/inputs/input[1]/@title", "XMLTEXT OK A\r\n"),
        ("NOTACOMMAND", "NOTACOMMAND ER Unknown Command\r\n"),
        (
            "NOTACOMMAND with arguments",
            "NOTACOMMAND ER Unknown Command\r\n",
        ),
        ("UNSUBSCRIBE TALLY", "UNSUBSCRIBE OK TALLY Unsubscribed\r\n"),
        ("UNSUBSCRIBE ACTS", "UNSUBSCRIBE OK ACTS Unsubscribed\r\n"),
    ] {
        assert_eq!(request(&mut stream, command).await, reply, "{command:?}");
    }
    assert_eq!(subscribe(&mut stream).await, "TALLY OK 12\r\n");
    send(&mut stream, "XML").await;
    let header = line(&mut stream).await;
    let length: usize = header
        .strip_prefix("XML ")
        .and_then(|length| length.trim().parse().ok())
        .expect("XML header");
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.expect("XML body");
    assert_eq!(request(&mut stream, "QUIT").await, "QUIT OK Bye\r\n");
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn wait_for_effect_sees_an_advance_from_another_task() {
    let sim = std::sync::Arc::new(manual(XML).await);
    let mut host = connect(&sim).await;
    assert_eq!(request(&mut host, "FUNCTION CutDirect Input=2").await, OK);
    let advancing = std::sync::Arc::clone(&sim);
    let advance = tokio::spawn(async move {
        tokio::task::yield_now().await;
        advancing.advance(ms(20)).await;
    });
    let effect = sim
        .wait_for_effect(|effect| effect.program == Some(2))
        .await
        .expect("the advance applies the cut");
    assert_eq!(effect.elapsed, ms(20));
    advance.await.expect("advance task");
}

#[tokio::test]
async fn waits_give_up_after_the_configured_timeout() {
    let timeout = ms(50);
    let sim = SimServer::builder()
        .clock(ClockMode::Manual)
        .wait_timeout(timeout)
        .start()
        .await
        .expect("simulator");
    let started = Instant::now();
    let error = sim.wait_for_effect(|_| true).await.expect_err("no effect");
    assert!(started.elapsed() >= timeout);
    assert_eq!(error.timeout(), timeout);
    assert_eq!(
        error.to_string(),
        "the simulator did not observe the awaited event within 50ms"
    );
    assert!(sim.wait_for_command(|_| true).await.is_err());
    assert!(sim.wait_for_exchange(|_| true).await.is_err());
    assert_eq!(DEFAULT_WAIT_TIMEOUT, Duration::from_secs(5));
}

/// The configured GT stinger of the title fixture runs through its phases
/// at the representative times the three GT traces agree on. The conformance
/// replays of those traces check the same times against the wire.
#[tokio::test]
async fn a_configured_gt_stinger_runs_its_phases_at_the_captured_times() {
    let baseline =
        include_str!("../../tests/corpus/29.0.0.47/media-title-stinger-20261123/baseline.xml");
    let sim = manual(baseline).await;
    let mut host = connect(&sim).await;
    assert_eq!(
        request(&mut host, "FUNCTION SetStingerGTInput1 Input=3").await,
        OK
    );
    assert_eq!(request(&mut host, "FUNCTION Stinger1 Input=2").await, OK);
    sim.advance(Duration::from_secs(2)).await;
    let phases: Vec<_> = sim
        .applied_effects()
        .await
        .into_iter()
        .skip(1)
        .map(|effect| (effect.elapsed, effect.kind))
        .collect();
    let phase = |at, phase| (ms(at), EffectKind::GtStinger { source: 3, phase });
    assert_eq!(
        phases,
        [
            phase(0, GtStingerPhase::Started),
            phase(1, GtStingerPhase::Playing),
            phase(10, GtStingerPhase::Running),
            phase(125, GtStingerPhase::OnAir),
            (ms(400), EffectKind::TransitionCompleted { input: 2 }),
            phase(1141, GtStingerPhase::Stopped),
        ]
    );
    // After the last on-air TALLY reply of `media-stinger-target-20261123`
    // and no later than the first stopped document requested in
    // `media-title-stinger-repeat-20261123`.
    assert!(Duration::from_micros(1_140_071) < GT_STINGER_STOP);
    assert!(GT_STINGER_STOP <= Duration::from_micros(1_141_271));
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn an_exchange_hook_sees_every_row_even_when_the_transcript_is_off() {
    let (sender, receiver) = std::sync::mpsc::channel();
    let sim = SimServer::builder()
        .clock(ClockMode::Manual)
        .record_transcript(false)
        .on_exchange(move |row| {
            let _ = sender.send(row.clone());
        })
        .start()
        .await
        .expect("simulator");
    let mut stream = connect(&sim).await;
    assert_eq!(
        request(&mut stream, "VERSION").await,
        "VERSION OK 29.0.0.47\r\n"
    );
    assert!(sim.transcript().await.is_empty());
    assert_eq!(sim.commands().await, ["VERSION"]);
    let rows: Vec<_> = receiver.try_iter().collect();
    let bytes: Vec<_> = rows.iter().map(|row| row.bytes.as_slice()).collect();
    assert_eq!(
        bytes,
        [
            b"VERSION OK 29.0.0.47\r\n".as_slice(),
            b"VERSION\r\n",
            b"VERSION OK 29.0.0.47\r\n"
        ]
    );
    assert!(
        rows.windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
}

#[tokio::test]
async fn the_effects_of_a_tcp_function_carry_its_exact_command_line() {
    let sim = manual(XML).await;
    let mut stream = connect(&sim).await;
    // Sent with a bare LF and an escaped input number, which the record
    // keeps as received.
    let command = "FUNCTION Fade Input=%32&Duration=500";
    stream
        .get_mut()
        .write_all(format!("{command}\n").as_bytes())
        .await
        .expect("command");
    assert_eq!(line(&mut stream).await, OK);
    sim.advance(ms(500)).await;

    let connection = newest(&sim).await;
    let received = sim
        .transcript()
        .await
        .into_iter()
        .find(|row| row.direction == Direction::Received)
        .expect("the command row");
    let origin = EffectOrigin::Tcp {
        connection,
        sequence: received.sequence,
        command: command.to_owned(),
    };
    let effects = sim.applied_effects().await;
    let kinds: Vec<_> = effects.iter().map(|effect| effect.kind.clone()).collect();
    assert_eq!(
        kinds,
        [
            EffectKind::TransitionStarted { input: 2 },
            EffectKind::TransitionCompleted { input: 2 },
        ]
    );
    assert!(effects.iter().all(|effect| effect.origin == origin));
    assert_eq!(sim.commands().await, [command]);
}

#[tokio::test]
async fn a_dropped_function_reply_closes_the_connection_after_the_function_runs() {
    let sim = manual(XML).await;
    let faults = Faults {
        drop_next_function_reply: true,
        ..Faults::default()
    };
    sim.set_faults(faults).await;
    let mut stream = connect(&sim).await;
    let id = newest(&sim).await;
    send(&mut stream, "FUNCTION CutDirect Input=2").await;

    // The client sees the connection close with no reply.
    let mut rest = Vec::new();
    tokio::time::timeout(DEFAULT_WAIT_TIMEOUT, stream.read_to_end(&mut rest))
        .await
        .expect("closed in time")
        .expect("clean close");
    assert!(rest.is_empty(), "no reply: {rest:?}");
    sim.wait_for_connection_closed(id)
        .await
        .expect("closed by the fault");

    // The function ran: its cut applies at its usual time, and only the
    // banner was sent.
    sim.advance(ms(20)).await;
    let effects = sim.applied_effects().await;
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].kind, EffectKind::Cut { input: 2 });
    assert_eq!(effects[0].elapsed, ms(20));
    assert_eq!(
        sim.function_commands().await,
        ["FUNCTION CutDirect Input=2"]
    );
    let sent = sim
        .transcript()
        .await
        .into_iter()
        .filter(|row| row.direction == Direction::Sent)
        .count();
    assert_eq!(sent, 1, "only the banner");

    // One-shot: the next FUNCTION is answered.
    let mut next = connect(&sim).await;
    assert_eq!(request(&mut next, "FUNCTION CutDirect Input=1").await, OK);
}

#[tokio::test]
async fn a_named_function_reply_drop_matches_once_after_other_requests() {
    let sim = manual(XML).await;
    sim.set_faults(Faults {
        drop_function_reply_named: Some("CutDirect".into()),
        ..Faults::default()
    })
    .await;
    let mut stream = connect(&sim).await;
    let id = newest(&sim).await;
    assert_eq!(
        request(&mut stream, "VERSION").await,
        "VERSION OK 29.0.0.47\r\n"
    );
    assert_eq!(
        request(&mut stream, "FUNCTION PreviewInput Input=1").await,
        OK
    );
    assert_eq!(request(&mut stream, "FUNCTION cutdirect Input=2").await, OK);
    assert_eq!(sim.uncharacterised().await, ["cutdirect"]);

    send(&mut stream, "FUNCTION CutDirect Input=2").await;
    assert!(line(&mut stream).await.is_empty(), "closed without a reply");
    sim.wait_for_connection_closed(id).await.expect("closed");
    assert_eq!(program(&sim).await, Some(1));
    sim.advance(ms(20)).await;
    let effects = sim.applied_effects().await;
    assert_eq!(effects.len(), 2);
    assert_eq!(effects[0].kind, EffectKind::Preview { input: 1 });
    assert_eq!(effects[1].kind, EffectKind::Cut { input: 2 });
    assert_eq!(effects[1].elapsed, ms(20));
    assert_eq!(program(&sim).await, Some(2));

    let mut next = connect(&sim).await;
    assert_eq!(request(&mut next, "FUNCTION CutDirect Input=1").await, OK);
}

#[tokio::test]
async fn a_named_function_reply_drop_can_be_confined_to_one_connection() {
    let sim = manual(XML).await;
    let mut armed = connect(&sim).await;
    let id = newest(&sim).await;
    let faults = Faults {
        drop_function_reply_named: Some("PreviewInput".into()),
        ..Faults::default()
    };
    assert!(sim.set_connection_faults(id, faults).await);
    let mut other = connect(&sim).await;
    assert_eq!(
        request(&mut other, "FUNCTION PreviewInput Input=1").await,
        OK
    );

    send(&mut armed, "FUNCTION PreviewInput Input=2").await;
    assert!(line(&mut armed).await.is_empty(), "closed without a reply");
    sim.wait_for_connection_closed(id).await.expect("closed");
    assert_eq!(request(&mut other, "TALLY").await, "TALLY OK 12\r\n");
    let mut next = connect(&sim).await;
    assert_eq!(
        request(&mut next, "FUNCTION PreviewInput Input=1").await,
        OK
    );
}

#[tokio::test]
async fn an_ignored_function_is_acknowledged_and_changes_nothing() {
    let sim = manual(XML).await;
    let mut stream = connect(&sim).await;
    let id = newest(&sim).await;
    assert_eq!(subscribe(&mut stream).await, "TALLY OK 12\r\n");
    let ignore = |name: &str| Faults {
        ignore_next_function: Some(name.to_owned()),
        ..Faults::default()
    };
    assert!(sim.set_connection_faults(id, ignore("CutDirect")).await);

    // Another name passes through and leaves the fault in place.
    assert_eq!(
        request(&mut stream, "FUNCTION PreviewInput Input=1").await,
        OK
    );
    for push in [
        "ACTS OK InputPreview 2 0\r\n",
        "ACTS OK InputPreview 1 1\r\n",
        "TALLY OK 10\r\n",
    ] {
        assert_eq!(line(&mut stream).await, push);
    }

    // The named one is acknowledged, changes nothing and pushes nothing:
    // the next line is the reply to a query.
    assert_eq!(request(&mut stream, "FUNCTION CutDirect Input=2").await, OK);
    sim.advance(Duration::from_secs(1)).await;
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK 10\r\n");
    assert_eq!(program(&sim).await, Some(1));
    assert_eq!(sim.applied_effects().await.len(), 1);

    // One-shot: the same FUNCTION again is performed.
    assert_eq!(request(&mut stream, "FUNCTION CutDirect Input=2").await, OK);
    sim.advance(ms(20)).await;
    assert_eq!(program(&sim).await, Some(2));
    for push in [
        "ACTS OK Input 1 0\r\n",
        "ACTS OK Input 2 1\r\n",
        "TALLY OK 21\r\n",
    ] {
        assert_eq!(line(&mut stream).await, push);
    }

    // An ignored function the simulator does not model is not
    // uncharacterised, and every command is still recorded.
    assert!(sim.set_connection_faults(id, ignore("PTZMoveUp")).await);
    assert_eq!(request(&mut stream, "FUNCTION PTZMoveUp Input=1").await, OK);
    assert!(sim.uncharacterised().await.is_empty());
    assert_eq!(
        sim.function_commands().await,
        [
            "FUNCTION PreviewInput Input=1",
            "FUNCTION CutDirect Input=2",
            "FUNCTION CutDirect Input=2",
            "FUNCTION PTZMoveUp Input=1",
        ]
    );
}

/// Every captured FUNCTION names its function a single space after the
/// keyword. Any other FUNCTION line is acknowledged, performs nothing, is
/// recorded as uncharacterised and matches no fault naming a function.
#[tokio::test]
async fn a_function_line_without_a_name_after_a_single_space_performs_nothing() {
    let sim = manual(XML).await;
    sim.set_faults(Faults {
        ignore_next_function: Some("PreviewInput".into()),
        drop_function_reply_named: Some("PreviewInput".into()),
        ..Faults::default()
    })
    .await;
    let mut stream = connect(&sim).await;
    let id = newest(&sim).await;
    let lines = [
        "FUNCTION\tPreviewInput Input=1",
        "FUNCTION  PreviewInput Input=1",
        "FUNCTION   PreviewInput Input=1",
        "FUNCTION \tPreviewInput Input=1",
        "FUNCTION",
        "FUNCTION ",
    ];
    for line in lines {
        assert_eq!(request(&mut stream, line).await, OK, "{line:?}");
    }
    sim.advance(Duration::from_secs(1)).await;
    assert_eq!(sim.xml().await, XML);
    assert!(sim.applied_effects().await.is_empty());
    assert_eq!(
        sim.uncharacterised().await,
        ["FUNCTION without a name after a single space"]
    );
    assert_eq!(sim.function_commands().await, lines);

    // Both faults are still armed: the function they name is ignored, and
    // its reply dropped.
    send(&mut stream, "FUNCTION PreviewInput Input=1").await;
    assert!(line(&mut stream).await.is_empty(), "closed without a reply");
    sim.wait_for_connection_closed(id).await.expect("closed");
    sim.advance(Duration::from_secs(1)).await;
    assert_eq!(sim.xml().await, XML);
    assert!(sim.applied_effects().await.is_empty());
}

#[tokio::test]
async fn a_tally_reply_is_written_verbatim_and_pushes_are_unaffected() {
    let sim = manual(XML).await;
    let faults = Faults {
        tally_reply: Some("12x 9".into()),
        ..Faults::default()
    };
    sim.set_faults(faults).await;
    let mut stream = connect(&sim).await;
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK 12x 9\r\n");
    assert_eq!(
        request(&mut stream, "TALLY").await,
        "TALLY OK 12x 9\r\n",
        "lasting"
    );

    // The subscription's tally and the pushes report the switcher.
    assert_eq!(subscribe(&mut stream).await, "TALLY OK 12\r\n");
    sim.operate(OperatorAction::Preview(1)).await;
    for push in [
        "ACTS OK InputPreview 2 0\r\n",
        "ACTS OK InputPreview 1 1\r\n",
        "TALLY OK 10\r\n",
    ] {
        assert_eq!(line(&mut stream).await, push);
    }
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK 12x 9\r\n");
    sim.set_faults(Faults::default()).await;
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK 10\r\n");
}

#[tokio::test]
async fn next_connection_faults_apply_to_the_next_connection_only() {
    let sim = manual(XML).await;
    let tally = |value: &str| Faults {
        tally_reply: Some(value.to_owned()),
        ..Faults::default()
    };
    sim.set_faults(tally("server")).await;
    let mut open = connect(&sim).await;
    sim.set_next_connection_faults(tally("replaced")).await;
    // A second call before an accept replaces the first.
    sim.set_next_connection_faults(tally("next")).await;
    let mut next = connect(&sim).await;
    let mut after = connect(&sim).await;
    assert_eq!(request(&mut open, "TALLY").await, "TALLY OK server\r\n");
    assert_eq!(request(&mut next, "TALLY").await, "TALLY OK next\r\n");
    assert_eq!(request(&mut after, "TALLY").await, "TALLY OK server\r\n");

    // They are the connection's own, so the server-wide faults do not apply
    // to it.
    sim.set_next_connection_faults(Faults::default()).await;
    let mut own = connect(&sim).await;
    assert_eq!(request(&mut own, "TALLY").await, "TALLY OK 12\r\n");
    assert_eq!(request(&mut after, "TALLY").await, "TALLY OK server\r\n");
}

/// Program 3, Preview 1: tally `201`.
fn replacement() -> String {
    Document::new()
        .input("Colour", "X")
        .input("Colour", "Y")
        .input("Colour", "Z")
        .program(3)
        .preview(1)
        .to_xml()
}

#[tokio::test]
async fn a_replaced_document_is_served_without_an_effect_or_a_push() {
    let sim = manual(XML).await;
    let mut observer = connect(&sim).await;
    assert_eq!(subscribe(&mut observer).await, "TALLY OK 12\r\n");
    sim.operate(OperatorAction::Preview(1)).await;
    for push in [
        "ACTS OK InputPreview 2 0\r\n",
        "ACTS OK InputPreview 1 1\r\n",
        "TALLY OK 10\r\n",
    ] {
        assert_eq!(line(&mut observer).await, push);
    }
    // A cut pending at 20 ms.
    let mut host = connect(&sim).await;
    assert_eq!(request(&mut host, "FUNCTION CutDirect Input=2").await, OK);
    let effects = sim.applied_effects().await;

    // Stored as the builder stores a document.
    let replacement = replacement();
    sim.replace_document(format!("\u{feff}\n{}\n", replacement.trim_end()))
        .await
        .expect("a vMix document");
    assert_eq!(sim.xml().await, replacement);
    assert_eq!(sim.applied_effects().await, effects);
    assert!(sim.uncharacterised().await.is_empty());
    // No push precedes the replies, which report the new document.
    assert_eq!(request(&mut observer, "TALLY").await, "TALLY OK 201\r\n");
    assert_eq!(xml_query(&mut observer).await, replacement.as_bytes());

    // The pending cut applies to the new document.
    sim.advance(ms(20)).await;
    let cut = sim.applied_effects().await.pop().expect("the cut");
    assert_eq!(cut.kind, EffectKind::Cut { input: 2 });
    assert_eq!((cut.before_program, cut.program), (Some(3), Some(2)));
    assert_eq!(line(&mut observer).await, "ACTS OK Input 3 0\r\n");

    let served = sim.xml().await;
    let error = sim
        .replace_document("<html></html>")
        .await
        .expect_err("not a vMix document");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(sim.xml().await, served);
}

#[tokio::test]
async fn a_replaced_document_is_observed_at_once_while_effects_are_held() {
    let sim = manual(XML).await;
    let mut observer = connect(&sim).await;
    assert_eq!(subscribe(&mut observer).await, "TALLY OK 12\r\n");
    sim.set_observation_delay(ObservationDelay::After(ms(100)))
        .await;
    sim.operate(OperatorAction::Preview(1)).await;
    assert_eq!(request(&mut observer, "TALLY").await, "TALLY OK 12\r\n");

    let replacement = replacement();
    sim.replace_document(replacement.clone())
        .await
        .expect("a vMix document");
    assert_eq!(request(&mut observer, "TALLY").await, "TALLY OK 201\r\n");
    assert_eq!(xml_query(&mut observer).await, replacement.as_bytes());

    // The held preview keeps its pushes, sent at its release; queries still
    // report the replaced document.
    sim.advance(ms(100)).await;
    for push in [
        "ACTS OK InputPreview 2 0\r\n",
        "ACTS OK InputPreview 1 1\r\n",
        "TALLY OK 10\r\n",
    ] {
        assert_eq!(line(&mut observer).await, push);
    }
    assert_eq!(request(&mut observer, "TALLY").await, "TALLY OK 201\r\n");
}

#[tokio::test]
async fn a_queued_change_of_an_input_the_replaced_document_does_not_list_changes_nothing() {
    // Three inputs, Program 1 and Preview 2; the replacement lists the
    // first two.
    let three = three_inputs(&format!("{}{}{}", ndi(1, "A"), ndi(2, "B"), ndi(3, "C")));
    let two = three_inputs(&format!("{}{}", ndi(1, "A"), ndi(2, "B")));
    for (command, record) in [
        // A cut pending at 20 ms.
        (
            "FUNCTION CutDirect Input=3",
            "a Program change that the document cannot record",
        ),
        // A fade under way, its completion pending at 500 ms.
        (
            "FUNCTION Fade Input=3&Duration=500",
            "a completed transition that the document cannot record",
        ),
        // An overlay pending 1 ms after its acknowledgment.
        (
            "FUNCTION OverlayInput1In Input=3",
            "an overlay change that the document cannot record",
        ),
    ] {
        let sim = manual(&three).await;
        let mut stream = connect(&sim).await;
        assert_eq!(request(&mut stream, command).await, OK, "{command}");
        sim.replace_document(two.as_str())
            .await
            .expect("a document of two inputs");
        let effects = sim.applied_effects().await;
        sim.advance(ms(1000)).await;
        assert_eq!(sim.xml().await, two, "{command}");
        assert_eq!(sim.applied_effects().await, effects, "{command}");
        assert_eq!(sim.uncharacterised().await, [record], "{command}");

        // The switcher is as the document has it, with no transition left
        // running, and takes the next request.
        let tally = request(&mut stream, "TALLY").await;
        assert_eq!(tally, "TALLY OK 12\r\n", "{command}");
        acknowledged(&sim, &mut stream, &["FUNCTION Fade Input=2&Duration=100"]).await;
        let served = sim.xml().await;
        assert_eq!(xml::program(&served), Some(2), "{command}");
        assert_eq!(xml::preview(&served), Some(1), "{command}");
        assert_eq!(sim.uncharacterised().await.len(), 1, "{command}");
    }
}

#[tokio::test]
async fn a_queued_change_applies_to_a_replaced_document_that_lists_its_input() {
    // The replacement lists the same three inputs under other titles.
    let three = three_inputs(&format!("{}{}{}", ndi(1, "A"), ndi(2, "B"), ndi(3, "C")));
    let renamed = three_inputs(&format!("{}{}{}", ndi(1, "D"), ndi(2, "E"), ndi(3, "F")));
    for (command, program, preview, overlay) in [
        ("FUNCTION CutDirect Input=3", 3, 2, None),
        ("FUNCTION Fade Input=3&Duration=500", 3, 1, None),
        ("FUNCTION OverlayInput1In Input=3", 1, 2, Some(3)),
    ] {
        let sim = manual(&three).await;
        let mut stream = connect(&sim).await;
        assert_eq!(request(&mut stream, command).await, OK, "{command}");
        sim.replace_document(renamed.as_str())
            .await
            .expect("a document of three inputs");
        sim.advance(ms(1000)).await;
        let served = sim.xml().await;
        assert_eq!(xml::program(&served), Some(program), "{command}");
        assert_eq!(xml::preview(&served), Some(preview), "{command}");
        assert_eq!(xml::overlay(&served, 1), overlay, "{command}");
        assert_eq!(title(&sim, 3).await, "F", "{command}");
        assert!(sim.uncharacterised().await.is_empty(), "{command}");
    }
}

#[tokio::test]
async fn a_queued_cut_that_finds_its_input_on_program_moves_nothing() {
    // A cut to input 2 is pending at 20 ms when the replacement puts
    // input 2 on Program and input 1 on Preview.
    let replacement = XML.replace(
        "<preview>2</preview><active>1</active>",
        "<preview>1</preview><active>2</active>",
    );
    assert_ne!(replacement, XML);
    let sim = manual(XML).await;
    let mut observer = connect(&sim).await;
    assert_eq!(subscribe(&mut observer).await, "TALLY OK 12\r\n");
    let mut host = connect(&sim).await;
    assert_eq!(request(&mut host, "FUNCTION CutDirect Input=2").await, OK);
    sim.replace_document(replacement.as_str())
        .await
        .expect("a vMix document");
    let effects = sim.applied_effects().await;
    sim.advance(ms(1000)).await;
    assert_eq!(sim.xml().await, replacement);
    assert_eq!(sim.applied_effects().await, effects);
    assert!(sim.uncharacterised().await.is_empty());
    // The cut pushed no off and on of input 2: the reply is the next line.
    assert_eq!(request(&mut observer, "TALLY").await, "TALLY OK 21\r\n");
}

#[tokio::test]
async fn a_take_onto_a_bus_that_holds_no_input_is_uncharacterised() {
    // Every captured document has an input on Program and one on Preview,
    // so no capture shows what a take pushes for a bus without one.
    enum Take {
        Function(&'static str),
        Operator(OperatorAction),
    }
    let transition = OperatorAction::Transition {
        input: 2,
        duration: ms(100),
    };
    let unrecorded = |change: &str| format!("{change} that the document cannot record");
    let without_inputs = |name: &str| format!("{name} without Program and Preview");
    let cases = [
        (
            "active",
            Take::Function("CutDirect Input=2"),
            "CutDirect without Program".to_owned(),
        ),
        (
            "active",
            Take::Function("Fade Input=2&Duration=100"),
            without_inputs("Fade"),
        ),
        (
            "active",
            Take::Function("Transition1"),
            without_inputs("Transition1"),
        ),
        (
            "active",
            Take::Function("Stinger1 Input=2"),
            without_inputs("Stinger1"),
        ),
        (
            "active",
            Take::Operator(OperatorAction::Cut(2)),
            unrecorded("a Program change"),
        ),
        (
            "active",
            Take::Operator(transition),
            without_inputs("an operator's transition"),
        ),
        (
            "preview",
            Take::Function("PreviewInput Input=2"),
            "PreviewInput without Preview".to_owned(),
        ),
        (
            "preview",
            Take::Function("Cut Input=2"),
            without_inputs("Cut"),
        ),
        (
            "preview",
            Take::Function("Merge Input=2"),
            without_inputs("Merge"),
        ),
        (
            "preview",
            Take::Operator(OperatorAction::Preview(2)),
            unrecorded("a Preview change"),
        ),
        (
            "preview",
            Take::Operator(transition),
            without_inputs("an operator's transition"),
        ),
    ];
    for (bus, take, record) in cases {
        let document = match bus {
            "active" => XML.replace("<active>1</active>", "<active></active>"),
            _ => XML.replace("<preview>2</preview>", "<preview></preview>"),
        };
        assert_ne!(document, XML);
        let sim = manual(&document).await;
        let served = sim.xml().await;
        let mut observer = connect(&sim).await;
        let tally = subscribe(&mut observer).await;
        match take {
            Take::Function(function) => {
                let command = format!("FUNCTION {function}");
                let mut host = connect(&sim).await;
                assert_eq!(request(&mut host, &command).await, OK, "{record}");
            }
            Take::Operator(action) => sim.operate(action).await,
        }
        sim.advance(ms(1000)).await;
        assert_eq!(sim.xml().await, served, "{record}");
        assert!(sim.applied_effects().await.is_empty(), "{record}");
        assert_eq!(sim.uncharacterised().await, [record.as_str()], "{record}");
        // Nothing was pushed, an event for an input 0 least of all: the
        // reply is the next line.
        assert_eq!(request(&mut observer, "TALLY").await, tally, "{record}");
    }
}

/// Send each of `commands`, which must be acknowledged, then let a second
/// pass on the clock so that their effects apply. On a subscribed
/// connection, the acknowledgment must be the next line: nothing is pushed
/// before it.
async fn acknowledged(sim: &SimServer, stream: &mut BufReader<TcpStream>, commands: &[&str]) {
    for command in commands {
        assert_eq!(request(stream, command).await, OK, "{command}");
    }
    sim.advance(Duration::from_secs(1)).await;
}

/// Three NDI inputs with audio, as `inputs`, the content of `<inputs>`,
/// lists them: Program 1, Preview 2, and a master bus.
fn three_inputs(inputs: &str) -> String {
    format!(
        "<vmix><inputs>{inputs}</inputs><overlays><overlay number=\"1\" /></overlays>\
         <preview>2</preview><active>1</active>\
         <audio><master volume=\"100\" muted=\"False\" headphonesVolume=\"100\" /></audio>\
         </vmix>\r\n"
    )
}

/// An NDI input with audio, numbered `number` and titled `title`, as
/// written.
fn ndi(number: u32, title: &str) -> String {
    format!(
        "<input key=\"{number}\" number=\"{number}\" type=\"NDI\" title=\"{title}\" \
         shortTitle=\"{title}\" muted=\"False\" volume=\"100\">{title}</input>"
    )
}

#[tokio::test]
async fn audio_setters_of_an_input_without_audio_are_uncharacterised() {
    // Input 6 of the baseline is a virtual input, without audio, as are the
    // inputs a built document lists.
    let built = Document::new()
        .input("Colour", "A")
        .input("Colour", "B")
        .to_xml();
    for (xml, input) in [(BASELINE_XML.to_owned(), 6), (built, 1)] {
        let sim = manual(&xml).await;
        let mut stream = connect(&sim).await;
        subscribe(&mut stream).await;
        let commands = [
            format!("FUNCTION SetVolume Input={input}&Value=50"),
            format!("FUNCTION AudioOff Input={input}"),
            format!("FUNCTION AudioOn Input={input}"),
            format!("FUNCTION SoloOn Input={input}"),
            format!("FUNCTION SoloOff Input={input}"),
        ];
        let commands: Vec<_> = commands.iter().map(String::as_str).collect();
        acknowledged(&sim, &mut stream, &commands).await;
        assert_eq!(sim.xml().await, xml);
        assert!(sim.applied_effects().await.is_empty());
        assert_eq!(
            sim.uncharacterised().await,
            ["AudioOff", "AudioOn", "SetVolume", "SoloOff", "SoloOn"]
                .map(|name| format!("{name} of an input without audio"))
        );
    }
}

#[tokio::test]
async fn an_attribute_named_inside_a_title_is_not_the_attribute() {
    // The baseline's NDI inputs each have a virtual input, which a rename
    // leaves alone, so the document has none. Input 2 is muted.
    let muted = ndi(2, "Cam Two").replace("muted=\"False\"", "muted=\"True\"");
    let xml = three_inputs(&format!("{}{muted}{}", ndi(1, "Cam One"), ndi(3, "C")));
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    acknowledged(
        &sim,
        &mut stream,
        &["FUNCTION SetInputName Input=1&Value=Mic+volume%3D"],
    )
    .await;
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix/inputs/input[1]/@title").await,
        "XMLTEXT OK Mic volume=\r\n"
    );
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix/inputs/input[1]/@volume").await,
        "XMLTEXT OK 100\r\n"
    );
    acknowledged(&sim, &mut stream, &["FUNCTION SetVolume Input=1&Value=50"]).await;
    let expected =
        xml.replace("Cam One", "Mic volume=")
            .replacen("volume=\"100\"", "volume=\"6.25\"", 1);
    assert_eq!(sim.xml().await, expected);

    // A title that ends in `muted=` leaves input 2 muted until it is
    // unmuted.
    acknowledged(
        &sim,
        &mut stream,
        &["FUNCTION SetInputName Input=2&Value=Not+muted%3D"],
    )
    .await;
    assert_eq!(xml::input_flag(&sim.xml().await, 2, "muted"), Some(true));
    acknowledged(&sim, &mut stream, &["FUNCTION AudioOn Input=2"]).await;
    let header = xml::input(&sim.xml().await, 2).expect("input 2");
    assert_eq!(xml::attr(&header, "muted").as_deref(), Some("False"));
    assert_eq!(xml::attr(&header, "title").as_deref(), Some("Not muted="));
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn master_audio_reads_only_the_master_bus() {
    let xml = "<vmix><inputs>\
        <input key=\"a\" number=\"1\" type=\"NDI\" title=\"A\" shortTitle=\"A\">A</input>\
        </inputs><preview>1</preview><active>1</active><audio>\
        <master volume=\"100\" headphonesVolume=\"100\" />\
        <busA volume=\"100\" muted=\"True\" /></audio></vmix>\r\n";
    let sim = manual(xml).await;
    let mut stream = connect(&sim).await;
    acknowledged(
        &sim,
        &mut stream,
        &["FUNCTION MasterAudio", "FUNCTION MasterAudioOff"],
    )
    .await;
    assert_eq!(sim.xml().await, xml);
    assert!(sim.applied_effects().await.is_empty());
    assert_eq!(
        sim.uncharacterised().await,
        [
            "MasterAudio without a master bus",
            "MasterAudioOff without a master bus"
        ]
    );
}

#[tokio::test]
async fn a_title_holding_a_closing_bracket_is_one_value() {
    let xml = three_inputs(&format!(
        "{}{}{}",
        ndi(1, "A > B"),
        ndi(2, "B"),
        ndi(3, "C")
    ));
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    acknowledged(&sim, &mut stream, &["FUNCTION SetVolume Input=1&Value=50"]).await;
    assert_eq!(
        sim.xml().await,
        xml.replacen("volume=\"100\"", "volume=\"6.25\"", 1)
    );
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix/inputs/input[1]/@title").await,
        "XMLTEXT OK A > B\r\n"
    );
    assert!(sim.uncharacterised().await.is_empty());

    // Self-closing, with `>` or `/>` in a title, an input ends at its own
    // tag.
    for title in ["A > B", "in/>out"] {
        let input = |number, title| {
            format!("<input key=\"{number}\" number=\"{number}\" type=\"NDI\" title=\"{title}\" />")
        };
        // The buses are on inputs 2 and 3, which follow their inputs.
        let xml = three_inputs(&format!(
            "{}{}{}",
            input(1, title),
            input(2, "B"),
            input(3, "C")
        ))
        .replace(
            "<preview>2</preview><active>1</active>",
            "<preview>3</preview><active>2</active>",
        );
        let sim = manual(&xml).await;
        let mut stream = connect(&sim).await;
        acknowledged(&sim, &mut stream, &["FUNCTION RemoveInput Input=1"]).await;
        let remaining = "<input key=\"2\" number=\"1\" type=\"NDI\" title=\"B\" />\
            <input key=\"3\" number=\"2\" type=\"NDI\" title=\"C\" />";
        assert_eq!(sim.xml().await, three_inputs(remaining), "{title}");
        assert!(sim.uncharacterised().await.is_empty());
    }
}

#[tokio::test]
async fn an_attribute_is_found_by_its_whole_name() {
    let input = "<input key=\"a\" number=\"1\" type=\"NDI\" subtitle=\"S\" title=\"A\" \
        shortTitle=\"A\" unmuted=\"x\" muted=\"False\" gainvolume=\"7\" volume=\"100\">A</input>";
    let xml = three_inputs(&format!("{input}{}{}", ndi(2, "B"), ndi(3, "C")));
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    acknowledged(
        &sim,
        &mut stream,
        &[
            "FUNCTION SetInputName Input=1&Value=New",
            "FUNCTION AudioOff Input=1",
            "FUNCTION SetVolume Input=1&Value=50",
        ],
    )
    .await;
    let edited = "<input key=\"a\" number=\"1\" type=\"NDI\" subtitle=\"S\" title=\"New\" \
        shortTitle=\"New\" unmuted=\"x\" muted=\"True\" gainvolume=\"7\" volume=\"6.25\">New</input>";
    assert_eq!(sim.xml().await, xml.replacen(input, edited, 1));
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn a_commented_out_input_is_not_an_input() {
    let comment = "<!-- <input key=\"o\" number=\"4\" type=\"NDI\" title=\"Old\" /> -->";
    let xml = three_inputs(&format!(
        "{}{}{comment}{}",
        ndi(1, "A"),
        ndi(2, "B"),
        ndi(3, "C")
    ));
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    // Like `Input=99` in `missing-preview-input`: no input is numbered 4.
    acknowledged(&sim, &mut stream, &["FUNCTION PreviewInput Input=4"]).await;
    assert_eq!(sim.xml().await, xml);
    assert!(sim.applied_effects().await.is_empty());
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix/inputs/input[3]/@title").await,
        "XMLTEXT OK C\r\n"
    );
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix/inputs/input[4]/@title").await,
        "XMLTEXT ER XML Entry Not Found\r\n"
    );
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK 120\r\n");
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn a_mix_does_not_stand_in_for_the_main_buses() {
    let main = "<preview>2</preview><active>1</active>";
    let xml = three_inputs(&format!("{}{}{}", ndi(1, "A"), ndi(2, "B"), ndi(3, "C"))).replace(
        main,
        &format!("<mix number=\"2\"><preview>3</preview><active>3</active></mix>{main}"),
    );
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    assert_eq!(
        request(&mut stream, "ACTS Input").await,
        "ACTS OK Input 1 1\r\n"
    );
    assert_eq!(
        request(&mut stream, "ACTS InputPreview").await,
        "ACTS OK InputPreview 2 1\r\n"
    );
    acknowledged(&sim, &mut stream, &["FUNCTION PreviewInput Input=3"]).await;
    assert_eq!(
        sim.xml().await,
        xml.replace(main, "<preview>3</preview><active>1</active>")
    );
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn an_overlay_channel_with_other_attributes_holds_its_input() {
    let xml = three_inputs(&format!("{}{}{}", ndi(1, "A"), ndi(2, "B"), ndi(3, "C"))).replace(
        "<overlay number=\"1\" />",
        "<overlay number=\"1\" preview=\"True\">3</overlay>",
    );
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    assert_eq!(
        request(&mut stream, "ACTS Overlay1").await,
        "ACTS OK Overlay1 3 1\r\n"
    );
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK 121\r\n");
    acknowledged(&sim, &mut stream, &["FUNCTION OverlayInput1In Input=2"]).await;
    assert_eq!(sim.xml().await, xml);
    assert_eq!(
        sim.uncharacterised().await,
        ["OverlayInputIn on a busy channel"]
    );
}

#[tokio::test]
async fn a_toggle_of_a_busy_overlay_channel_reads_its_input() {
    // Channel 1 shows input 3, and Preview is input 2.
    let xml = three_inputs(&format!("{}{}{}", ndi(1, "A"), ndi(2, "B"), ndi(3, "C"))).replace(
        "<overlay number=\"1\" />",
        "<overlay number=\"1\">3</overlay>",
    );
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    // Another input; an `Input` written as no capture writes one, of which
    // vMix documents 0 as Preview and -1 as the active input; one that names
    // no input; and none.
    let toggles = [
        "FUNCTION OverlayInput1 Input=2",
        "FUNCTION OverlayInput1 Input=0",
        "FUNCTION OverlayInput1 Input=-1",
        "FUNCTION OverlayInput1 Input=03",
        "FUNCTION OverlayInput1 Input=",
        "FUNCTION OverlayInput1 Input=9",
        "FUNCTION OverlayInput1",
    ];
    acknowledged(&sim, &mut stream, &toggles).await;
    assert_eq!(sim.xml().await, xml);
    assert!(sim.applied_effects().await.is_empty());
    assert_eq!(
        sim.uncharacterised().await,
        [
            "OverlayInput toggle of a channel showing another input",
            "OverlayInput1 with an Input that is empty, 0 or not a plain number",
            "OverlayInput1 with an Input that names no input",
            "OverlayInput1 without Input",
        ]
    );

    // The input the channel shows toggles it off (`overlay-toggle` in
    // `events-20261123`).
    acknowledged(&sim, &mut stream, &["FUNCTION OverlayInput1 Input=3"]).await;
    assert_eq!(
        sim.xml().await,
        xml.replace(
            "<overlay number=\"1\">3</overlay>",
            "<overlay number=\"1\" />"
        )
    );
    assert_eq!(sim.uncharacterised().await.len(), 4);
}

#[tokio::test]
async fn a_self_closing_text_field_takes_its_text() {
    let field = "<text index=\"0\" name=\"Headline.Text\" />";
    let gt = format!(
        "<input key=\"g\" number=\"3\" type=\"GT\" title=\"T\" shortTitle=\"T\" \
         state=\"Paused\">T{field}</input>"
    );
    let xml = three_inputs(&format!("{}{}{gt}", ndi(1, "A"), ndi(2, "B")));
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    acknowledged(
        &sim,
        &mut stream,
        &["FUNCTION SetText Input=3&SelectedName=Headline.Text&Value=new"],
    )
    .await;
    assert_eq!(
        sim.xml().await,
        xml.replace(field, "<text index=\"0\" name=\"Headline.Text\">new</text>")
    );
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn whitespace_other_than_a_space_separates_attributes() {
    let xml = "<vmix><inputs>\
        <input\tkey=\"a\" number=\"1\" type=\"NDI\" title=\"A\" />\
        <input key=\"b\"\r\nnumber=\"2\" type=\"NDI\" title=\"B\" />\
        <input key=\"c\" number=\"3\" type=\"NDI\" title=\"C\" />\
        </inputs><preview>3</preview><active>2</active>\
        <audio><master volume=\"100\"\nmuted=\"False\" /></audio></vmix>\r\n";
    let sim = manual(xml).await;
    let mut stream = connect(&sim).await;
    assert_eq!(
        request(&mut stream, "XMLTEXT vmix/inputs/input[2]/@title").await,
        "XMLTEXT OK B\r\n"
    );
    acknowledged(
        &sim,
        &mut stream,
        &["FUNCTION RemoveInput Input=1", "FUNCTION MasterAudioOff"],
    )
    .await;
    let expected = "<vmix><inputs>\
        <input key=\"b\"\r\nnumber=\"1\" type=\"NDI\" title=\"B\" />\
        <input key=\"c\" number=\"2\" type=\"NDI\" title=\"C\" />\
        </inputs><preview>2</preview><active>1</active>\
        <audio><master volume=\"100\"\nmuted=\"True\" /></audio></vmix>\r\n";
    assert_eq!(sim.xml().await, expected);
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn a_function_whose_element_is_missing_is_uncharacterised() {
    let inputs = format!("{}{}{}", ndi(1, "A"), ndi(2, "B"), ndi(3, "C"));
    let without_buses = three_inputs(&inputs)
        .replace("<preview>2</preview><active>1</active>", "")
        .replace(" muted=\"False\" headphonesVolume=\"100\"", "");
    let without_inputs = three_inputs("")
        .replace("<inputs></inputs>", "<inputs />")
        .replace("<preview>2</preview><active>1</active>", "");
    for (xml, commands, expected) in [
        (
            without_buses,
            &[
                "FUNCTION PreviewInput Input=3",
                "FUNCTION CutDirect Input=2",
                "FUNCTION SetHeadphonesVolume Value=50",
                "FUNCTION MasterAudioOff",
            ][..],
            &[
                "CutDirect without an active element",
                "MasterAudioOff without a master bus",
                "PreviewInput without a preview element",
                "SetHeadphonesVolume without a master bus",
            ][..],
        ),
        (
            without_inputs,
            &["FUNCTION AddInput Value=Colour|Red"],
            &["AddInput to a document without inputs"],
        ),
    ] {
        let sim = manual(&xml).await;
        let mut stream = connect(&sim).await;
        subscribe(&mut stream).await;
        acknowledged(&sim, &mut stream, commands).await;
        assert_eq!(sim.xml().await, xml);
        assert!(sim.applied_effects().await.is_empty());
        assert_eq!(sim.uncharacterised().await, expected);
        // Nothing was pushed: the next line answers a query.
        assert_eq!(
            request(&mut stream, "VERSION").await,
            "VERSION OK 29.0.0.47\r\n"
        );
    }
}

#[tokio::test]
async fn an_operator_change_the_document_cannot_record_is_uncharacterised() {
    let sim = manual(BASELINE_XML).await;
    sim.operate(OperatorAction::Volume {
        input: 6,
        level: 50.0,
    })
    .await;
    sim.operate(OperatorAction::Mute {
        input: 6,
        muted: true,
    })
    .await;
    sim.operate(OperatorAction::Overlay {
        channel: 17,
        input: Some(1),
    })
    .await;
    assert_eq!(sim.xml().await, BASELINE_XML);
    assert!(sim.applied_effects().await.is_empty());
    assert_eq!(
        sim.uncharacterised().await,
        [
            "an input mute change that the document cannot record",
            "an input volume change that the document cannot record",
            "an overlay change that the document cannot record",
        ]
    );
}

/// The default document's inputs 2, 3 and 21 as a request may name them: by
/// number, by key and by title.
const INPUT_2_NAMES: [&str; 3] = [
    "2",
    "7c40a4d9-d8c2-4bdc-b349-b62c8b4edce3",
    "NDI Camera2 (Chan 1)",
];

async fn title(sim: &SimServer, number: u32) -> String {
    xml::input_attr(&sim.xml().await, number, "title").expect("input title")
}

async fn volume(sim: &SimServer, number: u32) -> String {
    xml::input_attr(&sim.xml().await, number, "volume").expect("input volume")
}

async fn preview(sim: &SimServer) -> Option<u32> {
    xml::preview(&sim.xml().await)
}

#[tokio::test]
async fn removing_an_input_before_preview_moves_preview_with_its_input() {
    // Program is input 1, Preview input 4, "NDI Camera4".
    for name in INPUT_2_NAMES {
        let sim = manual(BASELINE_XML).await;
        let mut host = connect(&sim).await;
        let command = format!("FUNCTION RemoveInput Input={}", name.replace(' ', "%20"));
        acknowledged(&sim, &mut host, &[&command]).await;
        assert_eq!(program(&sim).await, Some(1), "{name}");
        assert_eq!(preview(&sim).await, Some(3), "{name}");
        assert_eq!(title(&sim, 3).await, "NDI Camera4 (Chan 1)", "{name}");
        assert_eq!(title(&sim, 2).await, "NDI Camera3 (Chan 1)", "{name}");
        assert!(sim.uncharacterised().await.is_empty(), "{name}");
    }

    let sim = manual(BASELINE_XML).await;
    sim.operate(OperatorAction::Remove(2)).await;
    assert_eq!(
        (program(&sim).await, preview(&sim).await),
        (Some(1), Some(3))
    );
    assert_eq!(title(&sim, 3).await, "NDI Camera4 (Chan 1)");
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn removing_an_input_before_an_overlay_moves_the_overlay_with_its_input() {
    let sim = manual(BASELINE_XML).await;
    let mut host = connect(&sim).await;
    acknowledged(&sim, &mut host, &["FUNCTION OverlayInput1In Input=5"]).await;
    assert_eq!(xml::overlay(&sim.xml().await, 1), Some(5));
    assert_eq!(title(&sim, 5).await, "NDI Camera5 (Chan 1)");

    acknowledged(&sim, &mut host, &["FUNCTION RemoveInput Input=3"]).await;
    assert_eq!(xml::overlay(&sim.xml().await, 1), Some(4));
    assert_eq!(title(&sim, 4).await, "NDI Camera5 (Chan 1)");
    // Preview was on input 4 and followed it to 3.
    assert_eq!(preview(&sim).await, Some(3));
    assert_eq!(title(&sim, 3).await, "NDI Camera4 (Chan 1)");

    sim.operate(OperatorAction::Remove(2)).await;
    assert_eq!(xml::overlay(&sim.xml().await, 1), Some(3));
    assert_eq!(title(&sim, 3).await, "NDI Camera5 (Chan 1)");
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn removing_the_last_input_leaves_the_buses_where_they_were() {
    let sim = manual(BASELINE_XML).await;
    let mut host = connect(&sim).await;
    sim.operate(OperatorAction::Overlay {
        channel: 1,
        input: Some(5),
    })
    .await;
    acknowledged(&sim, &mut host, &["FUNCTION RemoveInput Input=21"]).await;
    assert_eq!(
        (program(&sim).await, preview(&sim).await),
        (Some(1), Some(4))
    );
    assert_eq!(xml::overlay(&sim.xml().await, 1), Some(5));
    assert_eq!(xml::inputs(&sim.xml().await).len(), 20);
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn removing_an_input_on_a_bus_changes_nothing_and_is_uncharacterised() {
    // Program is input 1, Preview input 4, and input 5 is on overlay 1.
    for input in [1, 4, 5] {
        let sim = manual(BASELINE_XML).await;
        sim.operate(OperatorAction::Overlay {
            channel: 1,
            input: Some(5),
        })
        .await;
        let before = sim.xml().await;
        let effects = sim.applied_effects().await.len();
        let mut host = connect(&sim).await;
        let command = format!("FUNCTION RemoveInput Input={input}");
        acknowledged(&sim, &mut host, &[&command]).await;
        sim.operate(OperatorAction::Remove(input)).await;
        assert_eq!(sim.xml().await, before, "input {input}");
        assert_eq!(sim.applied_effects().await.len(), effects, "input {input}");
        assert_eq!(
            sim.uncharacterised().await,
            [
                "RemoveInput of an input on Program, Preview or an overlay",
                "an operator's removal of an input on Program, Preview or an overlay"
            ],
            "input {input}"
        );
    }
}

#[tokio::test]
async fn a_removal_that_removes_or_renumbers_an_input_an_output_shows_is_uncharacterised() {
    // Program is input 1, Preview input 4, and output 2 shows input 5.
    let sim = manual(BASELINE_XML).await;
    let mut host = connect(&sim).await;
    let show = "FUNCTION SetOutput2 Value=Input&Input=5";
    acknowledged(&sim, &mut host, &[show]).await;
    let before = sim.xml().await;
    for input in [3, 5] {
        let command = format!("FUNCTION RemoveInput Input={input}");
        acknowledged(&sim, &mut host, &[&command]).await;
        sim.operate(OperatorAction::Remove(input)).await;
        assert_eq!(sim.xml().await, before, "input {input}");
    }
    assert_eq!(sim.applied_effects().await.len(), 1);
    assert_eq!(
        sim.uncharacterised().await,
        [
            "RemoveInput of an input an output shows or one whose removal renumbers it",
            "an operator's removal of an input an output shows or one whose removal renumbers it"
        ]
    );

    // An input after it is removed as any other, and the output keeps its
    // input.
    acknowledged(&sim, &mut host, &["FUNCTION RemoveInput Input=21"]).await;
    assert_eq!(xml::inputs(&sim.xml().await).len(), 20);
    assert_eq!(xml::output_inputs(&sim.xml().await), [5]);
    // So is the input itself once the output shows no input.
    let restore = [
        "FUNCTION SetOutput2 Value=Output",
        "FUNCTION RemoveInput Input=5",
    ];
    acknowledged(&sim, &mut host, &restore).await;
    assert_eq!(xml::inputs(&sim.xml().await).len(), 19);
    assert_eq!(title(&sim, 5).await, "PTZ - NDI Camera1 (Chan 1)");
    assert_eq!(sim.uncharacterised().await.len(), 2);
}

#[tokio::test]
async fn an_output_request_for_a_virtual_input_changes_nothing() {
    // Input 6 of the baseline is a Virtual input, a view of input 1.
    let sim = manual(BASELINE_XML).await;
    let mut stream = connect(&sim).await;
    assert_eq!(
        xml::input_attr(BASELINE_XML, 6, "type").as_deref(),
        Some("Virtual")
    );
    let virtual_input = [
        "FUNCTION SetOutput2 Value=Input&Input=6",
        "FUNCTION SetOutput2 Value=Input&Input=226608ac%2D4e0b%2D4b18%2D8b1c%2D4a91e8004104",
        "FUNCTION SetOutput2 Value=Input&Input=PTZ%20%2D%20NDI%20Camera1%20%28Chan%201%29",
    ];
    acknowledged(&sim, &mut stream, &virtual_input).await;
    assert_eq!(sim.xml().await, BASELINE_XML);
    assert!(sim.applied_effects().await.is_empty());
    assert_eq!(
        sim.uncharacterised().await,
        ["SetOutput2 of a Virtual input"]
    );

    // The NDI camera it is a view of is shown, by number, key and title.
    for input in [
        "1",
        "4d08c3c4%2Ddfd4%2D49db%2D9cf0%2D6712760c87f8",
        "NDI%20Camera1%20%28Chan%201%29",
    ] {
        let show = format!("FUNCTION SetOutput2 Value=Input&Input={input}");
        acknowledged(
            &sim,
            &mut stream,
            &[&show, "FUNCTION SetOutput2 Value=Output"],
        )
        .await;
    }
    let shown: Vec<_> = sim
        .applied_effects()
        .await
        .into_iter()
        .filter_map(|effect| match effect.kind {
            EffectKind::Output { input, .. } => input,
            _ => None,
        })
        .collect();
    assert_eq!(shown, [1, 1, 1]);
    assert_eq!(sim.xml().await, BASELINE_XML);
    assert_eq!(sim.uncharacterised().await.len(), 1);
}

#[tokio::test]
async fn a_removal_renumbers_an_earlier_input_of_a_document_not_numbered_in_order() {
    // A hand-written document numbers its inputs 1, 3, 5 and 7, and a
    // removal numbers the three it leaves 1, 2 and 3. Program and Preview
    // are on input 1.
    let inputs: String = [1, 3, 5, 7]
        .iter()
        .map(|number| ndi(*number, &format!("Camera {number}")))
        .collect();
    let xml = format!(
        "<vmix><inputs>{inputs}</inputs>{}<overlays><overlay number=\"1\" /></overlays>\
         <preview>1</preview><active>1</active></vmix>\r\n",
        xml::OUTPUTS
    );
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    // Output 2 shows input 3: removing input 5 or 7 would number it 2.
    let show = "FUNCTION SetOutput2 Value=Input&Input=3";
    acknowledged(&sim, &mut stream, &[show]).await;
    let shown = sim.xml().await;
    assert_eq!(xml::output_inputs(&shown), [3]);
    for input in [5, 7] {
        let command = format!("FUNCTION RemoveInput Input={input}");
        acknowledged(&sim, &mut stream, &[&command]).await;
        sim.operate(OperatorAction::Remove(input)).await;
        assert_eq!(sim.xml().await, shown, "input {input}");
    }
    assert_eq!(sim.applied_effects().await.len(), 1);
    assert_eq!(
        sim.uncharacterised().await,
        [
            "RemoveInput of an input an output shows or one whose removal renumbers it",
            "an operator's removal of an input an output shows or one whose removal renumbers it"
        ]
    );

    // Input 1 keeps its number whichever other input is removed.
    let removal = [
        "FUNCTION SetOutput2 Value=Input&Input=1",
        "FUNCTION RemoveInput Input=5",
    ];
    acknowledged(&sim, &mut stream, &removal).await;
    let removed = sim.xml().await;
    assert_eq!(xml::inputs(&removed).len(), 3);
    assert_eq!(xml::output_inputs(&removed), [1]);
    assert_eq!(title(&sim, 2).await, "Camera 3");
    assert_eq!(title(&sim, 3).await, "Camera 7");
    assert_eq!(sim.uncharacterised().await.len(), 2);
}

#[tokio::test]
async fn a_removal_that_removes_or_renumbers_a_fading_input_is_uncharacterised() {
    // A hand-written document numbers its inputs 1, 3, 5 and 7, and a
    // removal numbers the three it leaves 1, 2 and 3. Program and Preview
    // are on input 1, and the fader of input 3 fades to silence over 2 s.
    let inputs: String = [1, 3, 5, 7]
        .iter()
        .map(|number| ndi(*number, &format!("Camera {number}")))
        .collect();
    let xml = three_inputs(&inputs).replace("<preview>2</preview>", "<preview>1</preview>");
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    let fade = "FUNCTION SetVolumeFade Input=3&Value=0%2C2000";
    assert_eq!(request(&mut stream, fade).await, OK);
    sim.advance(ms(300)).await;
    let fading = sim.xml().await;
    // Removing input 3 removes the fading input, and removing input 5 or
    // 7, both after it, would number it 2.
    for input in [3, 5, 7] {
        let command = format!("FUNCTION RemoveInput Input={input}");
        assert_eq!(request(&mut stream, &command).await, OK, "{command}");
        sim.operate(OperatorAction::Remove(input)).await;
        assert_eq!(sim.xml().await, fading, "input {input}");
    }
    assert_eq!(
        sim.uncharacterised().await,
        [
            "RemoveInput of a fading input or one whose removal renumbers it",
            "an operator's removal of a fading input or one whose removal renumbers it"
        ]
    );

    // The fade runs on to its target, and then the input after it goes.
    sim.advance(ms(2000)).await;
    assert_eq!(volume(&sim, 3).await, "0");
    acknowledged(&sim, &mut stream, &["FUNCTION RemoveInput Input=5"]).await;
    assert_eq!(xml::inputs(&sim.xml().await).len(), 3);
    assert_eq!(title(&sim, 2).await, "Camera 3");
    assert_eq!(volume(&sim, 2).await, "0");
    assert_eq!(title(&sim, 3).await, "Camera 7");
    assert_eq!(sim.uncharacterised().await.len(), 2);
}

#[tokio::test]
async fn a_fade_begun_before_a_removal_takes_effect_stops_the_removal() {
    // Inputs 1 to 4, Program and Preview on input 1.
    let inputs: String = (1..=4)
        .map(|number| ndi(number, &format!("Camera {number}")))
        .collect();
    let xml = three_inputs(&inputs).replace("<preview>2</preview>", "<preview>1</preview>");
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    // The removal of input 2 is acknowledged while no fade runs and takes
    // effect 1 ms later. The fade of input 3, which the removal would
    // number 2, begins in between.
    let removal = "FUNCTION RemoveInput Input=2";
    assert_eq!(request(&mut stream, removal).await, OK);
    let fade = "FUNCTION SetVolumeFade Input=3&Value=0%2C2000";
    assert_eq!(request(&mut stream, fade).await, OK);
    assert!(sim.uncharacterised().await.is_empty());
    sim.advance(ms(300)).await;
    assert_eq!(xml::inputs(&sim.xml().await).len(), 4);
    assert_eq!(
        sim.uncharacterised().await,
        ["RemoveInput of a fading input or one whose removal renumbers it"]
    );

    // The removal of an input after the fading one leaves it its number.
    acknowledged(&sim, &mut stream, &["FUNCTION RemoveInput Input=4"]).await;
    assert_eq!(xml::inputs(&sim.xml().await).len(), 3);
    // The fade lands on its target, and input 2 is then removed.
    sim.advance(ms(2000)).await;
    assert_eq!(volume(&sim, 3).await, "0");
    acknowledged(&sim, &mut stream, &[removal]).await;
    assert_eq!(xml::inputs(&sim.xml().await).len(), 2);
    assert_eq!(title(&sim, 2).await, "Camera 3");
    assert_eq!(volume(&sim, 2).await, "0");
    assert_eq!(sim.uncharacterised().await.len(), 1);
}

#[tokio::test]
async fn an_added_input_does_not_replace_a_blank_input_an_output_shows() {
    // A built document: a Colour input and the Blank placeholder, which a
    // new Colour input replaces as input 2.
    let built = Document::new().input("Colour", "A").to_xml();
    let kind = |xml: &str| xml::input_attr(xml, 2, "type");
    let sim = manual(&built).await;
    let mut stream = connect(&sim).await;
    let add = "FUNCTION AddInput Value=Colour|Red";
    // An output starts showing the Blank input after the request, before
    // the input is added 160 ms later.
    assert_eq!(request(&mut stream, add).await, OK);
    let show = "FUNCTION SetOutput2 Value=Input&Input=2";
    assert_eq!(request(&mut stream, show).await, OK);
    let shown = sim.xml().await;
    assert_eq!(xml::output_inputs(&shown), [2]);
    assert!(sim.uncharacterised().await.is_empty());
    sim.advance(ADD_INPUT_DELAY).await;
    assert_eq!(sim.xml().await, shown);
    assert_eq!(kind(&shown).as_deref(), Some("Blank"));
    assert_eq!(
        sim.uncharacterised().await,
        ["AddInput replacing a Blank input an output shows"]
    );

    // A request sent while the output shows the Blank input, and the
    // operator's.
    assert_eq!(request(&mut stream, add).await, OK);
    sim.operate(OperatorAction::AddColour).await;
    sim.advance(ADD_INPUT_DELAY).await;
    assert_eq!(sim.xml().await, shown);
    assert_eq!(sim.applied_effects().await.len(), 1);
    assert_eq!(
        sim.uncharacterised().await,
        [
            "AddInput replacing a Blank input an output shows",
            "an operator's added input replacing a Blank input an output shows"
        ]
    );

    // Once no output shows it, the Blank input is replaced.
    let restore = "FUNCTION SetOutput2 Value=Output";
    assert_eq!(request(&mut stream, restore).await, OK);
    assert_eq!(request(&mut stream, add).await, OK);
    sim.advance(ADD_INPUT_DELAY).await;
    let added = sim.xml().await;
    assert_eq!(kind(&added).as_deref(), Some("Colour"));
    assert_eq!(xml::inputs(&added).len(), 2);
    assert_eq!(sim.uncharacterised().await.len(), 2);
}

#[tokio::test]
async fn an_output_change_is_in_the_next_xml_and_pushes_nothing() {
    let sim = manual(BASELINE_XML).await;
    let mut stream = connect(&sim).await;
    subscribe(&mut stream).await;
    let row = |source: &str| format!("<output type=\"output\" number=\"2\" {source} />");
    let showing = |source: &str| BASELINE_XML.replace(&row("source=\"Output\""), &row(source));
    // `output2-input`, `output2-mix-2` and their restore steps in
    // `output-sources-20261207`, the second through the function's other
    // name, as `external2-preview` shows it.
    for (command, source) in [
        (
            "FUNCTION SetOutput2 Value=Input&Input=1",
            "source=\"Input\" inputNumber=\"1\"",
        ),
        (
            "FUNCTION SetOutputExternal2 Value=Mix&Mix=2",
            "source=\"Mix\" mix=\"2\"",
        ),
        ("FUNCTION SetOutput2 Value=Output", "source=\"Output\""),
    ] {
        assert_eq!(request(&mut stream, command).await, OK, "{command}");
        // The clock has not moved and nothing was pushed: the next line is
        // the header of the query's reply.
        assert_eq!(
            xml_query(&mut stream).await,
            showing(source).into_bytes(),
            "{command}"
        );
    }
    // `output2-value-missing`.
    assert_eq!(
        request(&mut stream, "FUNCTION SetOutput2").await,
        "FUNCTION ER Object reference not set to an instance of an object.\r\n"
    );
    assert_eq!(xml_query(&mut stream).await, BASELINE_XML.as_bytes());
    let effects = sim.applied_effects().await;
    let sources: Vec<_> = effects
        .iter()
        .map(|effect| match &effect.kind {
            EffectKind::Output {
                output_type,
                number: 2,
                source,
                input,
                mix,
            } if output_type == "output" => (source.as_str(), *input, *mix),
            other => panic!("not a change of output 2: {other:?}"),
        })
        .collect();
    assert_eq!(
        sources,
        [
            ("Input", Some(1), None),
            ("Mix", None, Some(2)),
            ("Output", None, None)
        ]
    );
    assert!(
        effects
            .iter()
            .all(|effect| effect.elapsed == Duration::ZERO)
    );
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn the_output_functions_change_a_built_document_as_a_captured_one() {
    // A built document lists the six outputs every captured document lists.
    let built = Document::new()
        .input("Colour", "A")
        .input("Colour", "B")
        .to_xml();
    let sim = manual(&built).await;
    let mut stream = connect(&sim).await;
    let mut expected = built.clone();
    for (function, kind, number, source) in [
        ("SetOutput2", "output", 2, "Preview"),
        ("SetOutput3", "output", 3, "MultiView"),
        ("SetOutput4", "output", 4, "Replay"),
        ("SetOutputFullscreen", "fullscreen", 1, "Preview"),
        ("SetOutputFullscreen2", "fullscreen", 2, "Preview"),
    ] {
        let row = |source: &str| {
            format!("<output type=\"{kind}\" number=\"{number}\" source=\"{source}\" />")
        };
        let command = format!("FUNCTION {function} Value={source}");
        assert_eq!(request(&mut stream, &command).await, OK, "{command}");
        expected = expected.replace(&row("Output"), &row(source));
        assert_eq!(sim.xml().await, expected, "{command}");
    }
    // An input and a mix, through the function's other name.
    for (query, shown) in [
        ("Value=Input&Input=B", "source=\"Input\" inputNumber=\"2\""),
        ("Value=Mix&Mix=1", "source=\"Mix\" mix=\"1\""),
    ] {
        let command = format!("FUNCTION SetOutputExternal2 {query}");
        assert_eq!(request(&mut stream, &command).await, OK, "{command}");
        assert!(
            sim.xml()
                .await
                .contains(&format!("<output type=\"output\" number=\"2\" {shown} />")),
            "{command}"
        );
    }
    let effects = sim.applied_effects().await;
    assert_eq!(effects.len(), 7);
    assert!(
        effects
            .iter()
            .all(|effect| matches!(effect.kind, EffectKind::Output { .. }))
    );
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn only_the_captured_removal_of_the_program_input_is_modelled() {
    let original =
        include_str!("../../tests/corpus/29.0.0.47/disposable-catalog-20261123/baseline.xml");
    // The captured removal: Program 1 of two inputs, Preview 2.
    let sim = manual(original).await;
    let mut host = connect(&sim).await;
    acknowledged(&sim, &mut host, &["FUNCTION RemoveInput Input=1"]).await;
    assert_eq!(
        (program(&sim).await, preview(&sim).await),
        (Some(1), Some(1))
    );
    assert_eq!(xml::inputs(&sim.xml().await).len(), 2);
    assert!(sim.uncharacterised().await.is_empty());

    // Program on input 2, or Preview on input 1, was not captured.
    for (program_input, preview_input) in [(2, 1), (1, 1), (2, 2)] {
        let moved = original.replace(
            "<preview>2</preview><active>1</active>",
            &format!("<preview>{preview_input}</preview><active>{program_input}</active>"),
        );
        let sim = manual(&moved).await;
        sim.operate(OperatorAction::Remove(program_input)).await;
        assert_eq!(sim.xml().await, moved);
        assert_eq!(sim.uncharacterised().await.len(), 1);
    }

    // Nor was Program removed with more than two inputs, or while an overlay
    // shows it.
    let mut crowded = manual(BASELINE_XML).await;
    crowded.operate(OperatorAction::Remove(1)).await;
    assert_eq!(xml::inputs(&crowded.xml().await).len(), 21);
    crowded = manual(original).await;
    crowded
        .operate(OperatorAction::Overlay {
            channel: 1,
            input: Some(1),
        })
        .await;
    crowded.operate(OperatorAction::Remove(1)).await;
    assert_eq!(xml::inputs(&crowded.xml().await).len(), 2);
    assert_eq!(xml::overlay(&crowded.xml().await, 1), Some(1));
    assert_eq!(crowded.uncharacterised().await.len(), 1);
}

#[tokio::test]
async fn a_removal_that_moves_a_bus_records_its_notifications_for_a_subscriber() {
    let sim = manual(BASELINE_XML).await;
    let mut host = connect(&sim).await;
    subscribe(&mut host).await;

    // On no bus and before no bus: the pushes the capture shows.
    assert_eq!(
        request(&mut host, "FUNCTION RemoveInput Input=21").await,
        OK
    );
    sim.advance(ms(100)).await;
    assert_eq!(line(&mut host).await, "ACTS OK InputPlaying 21 0\r\n");
    assert!(line(&mut host).await.starts_with("TALLY OK "));
    assert!(sim.uncharacterised().await.is_empty());

    assert_eq!(request(&mut host, "FUNCTION RemoveInput Input=2").await, OK);
    sim.advance(ms(100)).await;
    assert_eq!(preview(&sim).await, Some(3));
    assert_eq!(
        sim.uncharacterised().await,
        ["notifications of an input removal that renumbers a bus or an overlay"]
    );
}

#[tokio::test]
async fn a_removal_queued_behind_a_fade_follows_the_inputs_the_fade_names() {
    let sim = manual(BASELINE_XML).await;
    let mut host = connect(&sim).await;
    // Fade to input 3 and remove input 2 before the fade completes: the
    // fade's input is renumbered with its removal.
    assert_eq!(
        request(&mut host, "FUNCTION Fade Input=3&Duration=2000").await,
        OK
    );
    assert_eq!(request(&mut host, "FUNCTION RemoveInput Input=2").await, OK);
    sim.advance(Duration::from_secs(5)).await;
    assert_eq!(title(&sim, 2).await, "NDI Camera3 (Chan 1)");
    assert_eq!(program(&sim).await, Some(2));
    assert_eq!(preview(&sim).await, Some(1));
    assert_eq!(title(&sim, 1).await, "NDI Camera1 (Chan 1)");
    assert!(sim.uncharacterised().await.is_empty());

    // Removing the fade's own input would leave its take pointing at a
    // vanished input: nothing changes.
    let sim = manual(BASELINE_XML).await;
    let mut host = connect(&sim).await;
    assert_eq!(
        request(&mut host, "FUNCTION Fade Input=3&Duration=2000").await,
        OK
    );
    assert_eq!(request(&mut host, "FUNCTION RemoveInput Input=3").await, OK);
    sim.advance(Duration::from_secs(5)).await;
    assert_eq!(xml::inputs(&sim.xml().await).len(), 21);
    assert_eq!(program(&sim).await, Some(3));
    // The fade has staged its input on Preview by then, or has yet to: either
    // way the removal is recorded, not performed.
    assert_eq!(sim.uncharacterised().await.len(), 1);
}

/// A document of three NDI inputs and none that is virtual.
fn plain_inputs() -> String {
    three_inputs(&format!("{}{}{}", ndi(1, "A"), ndi(2, "B"), ndi(3, "C")))
}

#[tokio::test]
async fn a_rename_of_a_virtual_input_or_its_source_is_uncharacterised() {
    // Input 8 is the virtual input of input 2 in the baseline: its short
    // title names input 2, and the tally rule follows that title.
    let sim = manual(BASELINE_XML).await;
    let mut stream = connect(&sim).await;
    acknowledged(&sim, &mut stream, &["FUNCTION PreviewInput Input=8"]).await;
    let tally = request(&mut stream, "TALLY").await;
    let xml = sim.xml().await;
    let effects = sim.applied_effects().await;
    assert!(tally.starts_with("TALLY OK 12"), "{tally}");
    acknowledged(
        &sim,
        &mut stream,
        &[
            "FUNCTION SetInputName Input=2&Value=Cam+Two",
            "FUNCTION SetInputName Input=8&Value=Wide",
            "FUNCTION SetInputName Input=3&Value=Cam+Three",
        ],
    )
    .await;
    assert_eq!(request(&mut stream, "TALLY").await, tally);
    assert_eq!(sim.xml().await, xml);
    assert_eq!(sim.applied_effects().await, effects);
    let mut records = sim.uncharacterised().await;
    records.sort();
    assert_eq!(
        records,
        [
            "SetInputName of a Virtual input",
            "SetInputName of an input a Virtual input names",
        ]
    );
}

#[tokio::test]
async fn a_rename_to_an_empty_title_is_uncharacterised() {
    let sim = manual(&plain_inputs()).await;
    let mut stream = connect(&sim).await;
    acknowledged(&sim, &mut stream, &["FUNCTION SetInputName Input=2&Value="]).await;
    assert_eq!(sim.xml().await, plain_inputs());
    assert_eq!(
        sim.uncharacterised().await,
        ["SetInputName with an empty Value"]
    );
}

#[tokio::test]
async fn an_empty_input_selects_no_input_even_when_a_title_is_empty() {
    // A hand-written document: no rename gives an input an empty title.
    let xml = three_inputs(&format!("{}{}{}", ndi(1, "A"), ndi(2, "B"), ndi(3, "")));
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    assert_eq!(xml::resolve(&xml, ""), None);
    assert_eq!(xml::resolve(&xml, "B"), Some(2));
    acknowledged(&sim, &mut stream, &["FUNCTION PreviewInput Input="]).await;
    assert_eq!(sim.xml().await, xml);
    assert!(sim.applied_effects().await.is_empty());
    // No capture sends an empty `Input`, so the request is listed.
    assert_eq!(
        sim.uncharacterised().await,
        ["PreviewInput with an Input that is empty, 0 or not a plain number"]
    );
}

#[tokio::test]
async fn a_rename_with_a_control_character_is_uncharacterised() {
    let sim = manual(&plain_inputs()).await;
    let mut stream = connect(&sim).await;
    acknowledged(
        &sim,
        &mut stream,
        &[
            "FUNCTION SetInputName Input=2&Value=a%09b",
            "FUNCTION SetInputName Input=2&Value=a%0Ab",
            "FUNCTION SetInputName Input=2&Value=a%0Db",
        ],
    )
    .await;
    assert_eq!(sim.xml().await, plain_inputs());
    assert_eq!(
        sim.uncharacterised().await,
        ["SetInputName with a control character in the Value"]
    );
}

#[tokio::test]
async fn a_title_with_a_line_break_reads_as_one_line() {
    // Written as a character reference, a line break is kept; written raw,
    // as a hand-written document may, it is replaced by a space.
    for (title, reply) in [
        ("line&#10;break", "XMLTEXT OK line break\r\n"),
        ("line&#13;&#10;break", "XMLTEXT OK line  break\r\n"),
        ("line\nbreak", "XMLTEXT OK line break\r\n"),
        ("line\r\nbreak", "XMLTEXT OK line  break\r\n"),
    ] {
        let xml = three_inputs(&format!("{}{}", ndi(1, title), ndi(2, "B")));
        let sim = manual(&xml).await;
        let mut stream = connect(&sim).await;
        assert_eq!(
            request(&mut stream, "XMLTEXT vmix/inputs/input[1]/@title").await,
            reply,
            "{title:?}"
        );
        // No second line of that reply is left to answer the next command.
        assert_eq!(
            request(&mut stream, "VERSION").await,
            "VERSION OK 29.0.0.47\r\n"
        );
        let mut records = sim.uncharacterised().await;
        records.sort();
        let expected: &[&str] = if title.contains('&') {
            &[
                "XMLTEXT of a value with a line break",
                "XMLTEXT of a value with an XML entity",
            ]
        } else {
            &["XMLTEXT of a value with a line break"]
        };
        assert_eq!(records, expected, "{title:?}");
    }
}

#[tokio::test]
async fn a_built_title_with_a_line_break_or_tab_reads_as_one_line() {
    let built = Document::new()
        .input("Colour", "line\nbreak")
        .input("Colour", "tab\tstop")
        .to_xml();
    let sim = manual(&built).await;
    let mut stream = connect(&sim).await;
    for (input, text) in [(1, "line break"), (2, "tab\tstop")] {
        let read = request(
            &mut stream,
            &format!("XMLTEXT vmix/inputs/input[{input}]/@title"),
        )
        .await;
        assert_eq!(read, format!("XMLTEXT OK {text}\r\n"));
        assert_eq!(read.matches(['\r', '\n']).count(), 2, "{read:?}");
    }
    assert_eq!(
        request(&mut stream, "VERSION").await,
        "VERSION OK 29.0.0.47\r\n"
    );
}

#[tokio::test]
async fn an_operator_action_naming_an_unlisted_input_changes_nothing() {
    let missing = 99;
    let actions = [
        ("preview", OperatorAction::Preview(missing)),
        ("cut", OperatorAction::Cut(missing)),
        (
            "transition",
            OperatorAction::Transition {
                input: missing,
                duration: ms(500),
            },
        ),
        ("removal", OperatorAction::Remove(missing)),
        (
            "overlay",
            OperatorAction::Overlay {
                channel: 1,
                input: Some(missing),
            },
        ),
        (
            "volume change",
            OperatorAction::Volume {
                input: missing,
                level: 50.0,
            },
        ),
        (
            "mute",
            OperatorAction::Mute {
                input: missing,
                muted: true,
            },
        ),
    ];
    for (what, action) in actions {
        let sim = manual(XML).await;
        let mut observer = connect(&sim).await;
        assert_eq!(subscribe(&mut observer).await, "TALLY OK 12\r\n");
        sim.operate(action).await;
        sim.schedule(ms(10), action).await;
        sim.advance(ms(5000)).await;
        assert_eq!(sim.xml().await, XML, "{what}");
        assert!(sim.applied_effects().await.is_empty(), "{what}");
        assert_eq!(
            sim.uncharacterised().await,
            [format!(
                "an operator's {what} of an input the document does not list"
            )],
            "{what}"
        );
        // Nothing was pushed: the next line is the reply to this request.
        assert_eq!(
            request(&mut observer, "TALLY").await,
            "TALLY OK 12\r\n",
            "{what}"
        );
    }
}

#[tokio::test]
async fn an_operator_overlay_on_an_unlisted_channel_changes_nothing() {
    for input in [Some(1), None] {
        let sim = manual(XML).await;
        let mut observer = connect(&sim).await;
        assert_eq!(subscribe(&mut observer).await, "TALLY OK 12\r\n");
        sim.operate(OperatorAction::Overlay { channel: 2, input })
            .await;
        assert_eq!(sim.xml().await, XML);
        assert!(sim.applied_effects().await.is_empty());
        assert_eq!(
            sim.uncharacterised().await,
            ["an overlay change that the document cannot record"]
        );
        assert_eq!(request(&mut observer, "TALLY").await, "TALLY OK 12\r\n");
    }
}

#[tokio::test]
async fn an_operator_clearing_a_listed_channel_or_adding_a_colour_is_performed() {
    let sim = manual(XML).await;
    sim.operate(OperatorAction::Overlay {
        channel: 1,
        input: None,
    })
    .await;
    sim.operate(OperatorAction::AddColour).await;
    assert!(sim.uncharacterised().await.is_empty());
    assert_eq!(sim.applied_effects().await.len(), 2);
}

/// Three NDI inputs, Program `program` and Preview `preview`, with transition
/// button 1 set to 500 ms.
fn buses(program: u32, preview: u32) -> String {
    let inputs: String = (1..=3)
        .map(|number| {
            format!(
                "<input key=\"k{number}\" number=\"{number}\" type=\"NDI\" title=\"T{number}\" shortTitle=\"T{number}\" />"
            )
        })
        .collect();
    format!(
        "<vmix><version>29.0.0.47</version><inputs>{inputs}</inputs><overlays><overlay number=\"1\" /></overlays><preview>{preview}</preview><active>{program}</active><transitions><transition number=\"1\" effect=\"Fade\" duration=\"500\" /></transitions></vmix>\r\n"
    )
}

/// The pushes the connection has received: send `XML`, and return the lines
/// before its reply.
async fn pushes(stream: &mut BufReader<TcpStream>) -> Vec<String> {
    send(stream, "XML").await;
    let mut lines = Vec::new();
    loop {
        let next = line(stream).await;
        let Some(length) = next.strip_prefix("XML ") else {
            lines.push(next);
            continue;
        };
        let mut body = vec![0; length.trim().parse().expect("XML length")];
        stream.read_exact(&mut body).await.expect("XML body");
        return lines;
    }
}

/// The name, input and state of an `ACTS OK <name> <input> <state>` line.
fn activator(line: &str) -> Option<(&str, &str, &str)> {
    let mut words = line.trim_end().split(' ');
    match (
        words.next(),
        words.next(),
        words.next(),
        words.next(),
        words.next(),
        words.next(),
    ) {
        (Some("ACTS"), Some("OK"), Some(name), Some(input), Some(state), None) => {
            Some((name, input, state))
        }
        _ => None,
    }
}

/// Whether `lines` hold an `ACTS OK <name> N 0` directly followed by
/// `ACTS OK <name> N 1`: the pair of a change, for one input.
fn has_an_off_on_pair(lines: &[String]) -> bool {
    lines
        .windows(2)
        .any(|pair| match (activator(&pair[0]), activator(&pair[1])) {
            (Some((name, input, off)), Some((next, again, on))) => {
                name == next && input == again && off == "0" && on == "1"
            }
            _ => false,
        })
}

/// A simulator on `xml` and a connection to it subscribed to TALLY and ACTS,
/// past its initial tally.
async fn subscribed(xml: &str) -> (SimServer, BufReader<TcpStream>) {
    let sim = manual(xml).await;
    let mut stream = connect(&sim).await;
    subscribe(&mut stream).await;
    (sim, stream)
}

/// `PreviewInput` of the input on Preview, as the restore steps of
/// `events-20261123` send it: the reply and a TALLY push, no `InputPreview`
/// event, nothing changed.
#[tokio::test]
async fn previewing_the_input_on_preview_pushes_a_tally_and_changes_nothing() {
    for request_line in [
        "FUNCTION PreviewInput Input=2",
        "FUNCTION PreviewInput Input=2&Mix=0",
    ] {
        let (sim, mut stream) = subscribed(XML).await;
        assert_eq!(request(&mut stream, request_line).await, OK);
        sim.advance(ms(10)).await;
        assert_eq!(pushes(&mut stream).await, ["TALLY OK 12\r\n"]);
        assert_eq!(sim.xml().await, XML);
        assert!(sim.applied_effects().await.is_empty());
        assert!(sim.uncharacterised().await.is_empty());
    }
}

/// A different input still sends the pair of events of a change.
#[tokio::test]
async fn previewing_another_input_still_pushes_the_pair() {
    let (sim, mut stream) = subscribed(XML).await;
    assert_eq!(
        request(&mut stream, "FUNCTION PreviewInput Input=1").await,
        OK
    );
    sim.advance(ms(10)).await;
    assert_eq!(
        pushes(&mut stream).await,
        [
            "ACTS OK InputPreview 2 0\r\n",
            "ACTS OK InputPreview 1 1\r\n",
            "TALLY OK 10\r\n"
        ]
    );
}

#[tokio::test]
async fn a_transition_to_the_input_on_program_changes_nothing_and_is_uncharacterised() {
    let requests = [
        "FUNCTION Fade Input=1&Duration=100",
        "FUNCTION Merge Input=1",
        "FUNCTION Zoom Input=1",
        "FUNCTION Wipe Input=1",
        "FUNCTION Slide Input=1",
        "FUNCTION Stinger1 Input=1",
        "FUNCTION Stinger2 Input=1",
    ];
    for request_line in requests {
        let (sim, mut stream) = subscribed(XML).await;
        assert_eq!(request(&mut stream, request_line).await, OK);
        sim.advance(Duration::from_secs(10)).await;
        assert!(pushes(&mut stream).await.is_empty(), "{request_line}");
        assert_eq!(sim.xml().await, XML, "{request_line}");
        assert!(sim.applied_effects().await.is_empty(), "{request_line}");
        let name = request_line["FUNCTION ".len()..]
            .split(' ')
            .next()
            .expect("function name");
        assert_eq!(
            sim.uncharacterised().await,
            [format!("{name} of the input on Program")]
        );
    }
}

#[tokio::test]
async fn a_transition_button_or_bare_fade_with_preview_on_program_changes_nothing() {
    let same = buses(1, 1);
    for (request_line, record) in [
        (
            "FUNCTION Transition1",
            "Transition1 of the input on Program",
        ),
        ("FUNCTION Fade", "Fade of the input on Program"),
        ("FUNCTION Fade Duration=100", "Fade of the input on Program"),
    ] {
        let (sim, mut stream) = subscribed(&same).await;
        assert_eq!(request(&mut stream, request_line).await, OK);
        sim.advance(Duration::from_secs(10)).await;
        assert!(pushes(&mut stream).await.is_empty(), "{request_line}");
        assert_eq!(sim.xml().await, same, "{request_line}");
        assert!(sim.applied_effects().await.is_empty(), "{request_line}");
        assert_eq!(sim.uncharacterised().await, [record], "{request_line}");
    }
}

#[tokio::test]
async fn an_operator_take_that_leaves_a_bus_pushes_what_the_function_does() {
    // `Preview` of the input on Preview: a TALLY push, as `PreviewInput`.
    let (sim, mut stream) = subscribed(XML).await;
    sim.operate(OperatorAction::Preview(2)).await;
    assert_eq!(pushes(&mut stream).await, ["TALLY OK 12\r\n"]);
    assert_eq!(sim.xml().await, XML);
    assert!(sim.applied_effects().await.is_empty());
    assert!(sim.uncharacterised().await.is_empty());

    // `Cut` of the input on Program: nothing, as `CutDirect`.
    sim.operate(OperatorAction::Cut(1)).await;
    assert!(pushes(&mut stream).await.is_empty());
    assert_eq!(sim.xml().await, XML);
    assert!(sim.applied_effects().await.is_empty());
    assert!(sim.uncharacterised().await.is_empty());

    // `Transition` to the input on Program: uncharacterised, as `Fade`.
    let transition = OperatorAction::Transition {
        input: 1,
        duration: Duration::from_millis(100),
    };
    sim.operate(transition).await;
    sim.advance(Duration::from_secs(10)).await;
    assert!(pushes(&mut stream).await.is_empty());
    assert_eq!(sim.xml().await, XML);
    assert!(sim.applied_effects().await.is_empty());
    assert_eq!(
        sim.uncharacterised().await,
        ["an operator's transition of the input on Program"]
    );
}

/// Preview on Program: `Cut` and `Preview` of that one input leave both buses.
#[tokio::test]
async fn an_operator_action_on_an_input_on_both_buses_changes_nothing() {
    let same = buses(1, 1);
    let (sim, mut stream) = subscribed(&same).await;
    sim.operate(OperatorAction::Cut(1)).await;
    sim.operate(OperatorAction::Preview(1)).await;
    assert_eq!(pushes(&mut stream).await, ["TALLY OK 100\r\n"]);
    assert_eq!(sim.xml().await, same);
    assert!(sim.applied_effects().await.is_empty());
}

/// Whatever a take does, it never pushes the off and on of one input in a
/// row: the pair of a change, which a take that leaves the bus where it is
/// must not send. Each take is made against each input on each bus.
#[tokio::test]
async fn no_take_pushes_an_off_on_pair_for_one_input() {
    enum Take {
        Function(String),
        Operator(OperatorAction),
    }
    let mut takes = Vec::new();
    for input in 1..=3 {
        for request_line in [
            format!("PreviewInput Input={input}"),
            format!("PreviewInput Input={input}&Mix=0"),
            format!("CutDirect Input={input}"),
            format!("Cut Input={input}"),
            format!("Fade Input={input}&Duration=100"),
            format!("Fade Input={input}"),
            format!("Merge Input={input}"),
            format!("Zoom Input={input}"),
            format!("Wipe Input={input}"),
            format!("Slide Input={input}"),
            format!("Stinger1 Input={input}"),
        ] {
            takes.push(Take::Function(request_line));
        }
        takes.push(Take::Operator(OperatorAction::Preview(input)));
        takes.push(Take::Operator(OperatorAction::Cut(input)));
        takes.push(Take::Operator(OperatorAction::Transition {
            input,
            duration: Duration::from_millis(100),
        }));
    }
    for request_line in ["Cut", "Fade", "Transition1"] {
        takes.push(Take::Function(request_line.to_owned()));
    }
    let mut unchanged = 0;
    for program in 1..=3 {
        for preview in 1..=3 {
            for take in &takes {
                let xml = buses(program, preview);
                let (sim, mut stream) = subscribed(&xml).await;
                let what = match take {
                    Take::Function(request_line) => {
                        let reply = request(&mut stream, &format!("FUNCTION {request_line}")).await;
                        assert_eq!(reply, OK);
                        request_line.clone()
                    }
                    Take::Operator(action) => {
                        sim.operate(*action).await;
                        format!("{action:?}")
                    }
                };
                sim.advance(Duration::from_secs(10)).await;
                let lines = pushes(&mut stream).await;
                assert!(
                    !has_an_off_on_pair(&lines),
                    "{what} on Program {program}, Preview {preview}: {lines:?}"
                );
                if sim.xml().await == xml {
                    unchanged += 1;
                }
            }
        }
    }
    assert!(unchanged > 0, "the sweep includes takes that move no bus");
}
