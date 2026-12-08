//! The simulator through its public methods and a loopback TCP client, where
//! a test also needs the module's internals.

use std::time::{Duration, Instant};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

use super::{
    timing::{
        ADD_INPUT_REPLY_DELAY, GT_STINGER_STOP, OVERLAY_OUT_DELAY, REMOVE_INPUT_DELAY,
        REMOVE_INPUT_SPACING, REMOVE_INPUT_TALLY_DELAY,
    },
    xml::served,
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
    served(&sim.xml().await).program()
}

/// The identity of the connection accepted last.
async fn newest(sim: &SimServer) -> SimConnectionId {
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
    let builder = SimServerBuilder::default();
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
    assert!(matches!(
        error,
        super::StartError::Document(super::DocumentError::NotState)
    ));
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
    sim.operate(OperatorAction::Remove { input: 3 }).await;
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
    let original_inputs = served(original).inputs();
    let retained_key = original_inputs[1].key.clone().expect("second blank key");

    sim.operate(OperatorAction::AddColour).await;
    let added = served(&sim.xml().await).inputs();
    assert_eq!(added.len(), 2);
    assert_eq!(added[0].kind.as_deref(), Some("Colour"));
    assert_eq!(added[1].key.as_deref(), Some(retained_key.as_str()));
    let colour_key = added[0].key.clone().expect("created colour key");

    sim.operate(OperatorAction::Remove { input: 1 }).await;
    let removed = served(&sim.xml().await).inputs();
    assert_eq!(removed.len(), 2);
    assert_eq!(removed[0].number, Some(1));
    assert_eq!(removed[0].key.as_deref(), Some(retained_key.as_str()));
    assert_eq!(removed[1].number, Some(2));
    assert_eq!(removed[1].kind.as_deref(), Some("Blank"));
    let regenerated_key = removed[1].key.clone().expect("regenerated placeholder key");
    assert_ne!(regenerated_key, retained_key);
    assert_ne!(regenerated_key, colour_key);
    assert_eq!(program(&sim).await, Some(1));
    // Preview followed its input from 2 to 1 (`restored.xml`).
    assert_eq!(served(&sim.xml().await).preview(), Some(1));

    sim.operate(OperatorAction::AddColour).await;
    let readded = served(&sim.xml().await).inputs();
    assert_ne!(readded[0].key, Some(colour_key));
}

#[tokio::test]
async fn console_cut_supersedes_an_earlier_pending_take() {
    let sim = manual(XML).await;
    sim.operate(OperatorAction::AddColour).await;
    let mut host = connect(&sim).await;
    assert_eq!(request(&mut host, "FUNCTION CutDirect Input=2").await, OK);

    sim.operate(OperatorAction::Cut { input: 3 }).await;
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
    let document = served(&xml);
    assert_eq!(document.program(), Some(2));
    assert_eq!(document.preview(), Some(1));
    assert_eq!(document.named("A & <B>"), Some(xml::Named::Input(1)));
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

    sim.operate(OperatorAction::Preview { input: 2 }).await;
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
async fn next_raw_replies_replace_replies_and_the_server_drop_closes_connections() {
    let sim = manual(XML).await;
    let mut stream = connect(&sim).await;
    sim.update_faults(|faults| {
        faults.next_raw_replies = [b"FUNCTION OKAY\r\n".to_vec(), b"BYE?\r\n".to_vec()].into();
    })
    .await;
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
    let replies = |faults: &mut Faults| {
        faults.next_raw_replies = [b"FIRST\r\n".to_vec(), b"SECOND\r\n".to_vec()].into();
    };
    assert!(sim.update_connection_faults(own_id, replies).await);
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
    sim.update_connection_faults(own_id, replies).await;
    assert_eq!(request(&mut other, "TALLY").await, "TALLY OK 12\r\n");
}

#[tokio::test]
async fn a_function_error_is_taken_from_the_faults_its_connection_uses() {
    let sim = manual(XML).await;
    sim.update_faults(|faults| faults.next_function_error = Some("Server".into()))
        .await;
    let mut own = connect(&sim).await;
    sim.update_connection_faults(newest(&sim).await, |faults| {
        faults.next_function_error = Some("Own".into());
    })
    .await;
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
    sim.update_faults(|faults| faults.xml_body_limit = Some(10))
        .await;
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
    sim.update_accept_faults(|faults| faults.banner_delay = delay)
        .await;
    sim.update_faults(|faults| faults.xml_delay = delay).await;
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
async fn immediate_and_scheduled_operator_overlays_respect_a_queued_clear() {
    for scheduled in [false, true] {
        let sim = manual(BASELINE_XML).await;
        let mut host = connect(&sim).await;
        for command in [
            "FUNCTION OverlayInput1In Input=3",
            "FUNCTION OverlayInput1Out",
        ] {
            assert_eq!(request(&mut host, command).await, OK);
        }
        let action = OperatorAction::Overlay {
            channel: 1,
            input: Some(2),
        };
        if scheduled {
            sim.schedule(ms(100), action).await;
            sim.advance(ms(100)).await;
            assert!(sim.scheduled().await.is_empty());
        } else {
            sim.operate(action).await;
        }
        assert_eq!(served(&sim.xml().await).overlay(1), Some(3));
        assert_eq!(
            sim.uncharacterised().await,
            ["an operator's overlay while a change of an overlay channel is queued"]
        );
        sim.advance(OVERLAY_OUT_DELAY).await;
        assert_eq!(served(&sim.xml().await).overlay(1), None);
        let effects = sim.applied_effects().await;
        assert_eq!(effects.len(), 2);
        assert_eq!(effects[1].elapsed, OVERLAY_OUT_DELAY);
    }
}

#[test]
fn a_queued_overlay_show_respects_a_busy_replacement_document() {
    let mut state = switcher::State::new(served(XML));
    let mut pushes = state.signals.pushes.subscribe();
    let command::Command::Function(function) =
        command::Command::parse("FUNCTION OverlayInput1In Input=2")
    else {
        panic!("an overlay show");
    };
    assert_eq!(
        functions::prepare(&mut state, function, &EffectOrigin::Console),
        OK
    );
    assert_eq!(state.pending.len(), 1);
    let busy = XML.replace(
        r#"<overlay number="1" />"#,
        r#"<overlay number="1">1</overlay>"#,
    );
    state.replace_document(served(&busy));
    state.step_to(Duration::ZERO);
    assert_eq!(state.document().overlay(1), Some(1));
    assert!(state.applied.is_empty());
    assert!(matches!(
        pushes.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    let gaps: Vec<_> = state.uncharacterised_requests.iter().cloned().collect();
    assert_eq!(
        gaps,
        ["an overlay change on a channel showing another input"]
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
    sim.update_faults(|faults| faults.split_write_at = Some(4))
        .await;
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
            EffectKind::Mute { input: 1, on: true },
            EffectKind::Mute {
                input: 1,
                on: false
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

/// In real time the reply to `AddInput` and to `CreateVirtualInput` waits as
/// long as vMix took to send it: 102 ms in `catalog-20261123`, and 118 ms to
/// 143 ms in `added-inputs-20261208` (`added`, `virtual-created`,
/// `later-added`). The input is listed when the reply is sent. A line that
/// does not name its function a single space after `FUNCTION` adds nothing.
#[tokio::test]
async fn every_line_that_adds_an_input_replies_after_the_reply_delay() {
    let sim = SimServer::builder()
        .xml(XML)
        .start()
        .await
        .expect("real-time simulator");
    let mut stream = connect(&sim).await;
    // The two Colour inputs are added as inputs 3 and 4, and the Virtual
    // input made from the first as input 5.
    let lines = [
        (
            "FUNCTIONAddInput Value=Colour|Red",
            "FUNCTIONAddInput ER Unknown Command\r\n",
        ),
        ("FUNCTION  AddInput Value=Colour|Red", OK),
        ("FUNCTION\tAddInput Value=Colour|Red", OK),
        ("FUNCTION AddInput Value=Colour|Red", OK),
        ("FUNCTION AddInput Value=Colour%7CBlue", OK),
        ("FUNCTION  CreateVirtualInput Input=3", OK),
        ("FUNCTION CreateVirtualInput Input=3", OK),
    ];
    let mut waited = Vec::new();
    for (line, reply) in lines {
        let sent = Instant::now();
        assert_eq!(request(&mut stream, line).await, reply, "{line:?}");
        waited.push((line, sent.elapsed()));
    }
    // Each input is listed when its reply is sent, so once the last line's
    // is, so is any earlier line's.
    let last = "FUNCTION CreateVirtualInput Input=3";
    sim.wait_for_effect(
        |effect| matches!(&effect.origin, EffectOrigin::Tcp { command, .. } if command == last),
    )
    .await
    .expect("the last line adds an input");
    let effects = sim.applied_effects().await;
    let adding: Vec<_> = effects
        .iter()
        .filter_map(|effect| match (&effect.kind, &effect.origin) {
            (
                EffectKind::AddColour { input } | EffectKind::AddVirtual { input, .. },
                EffectOrigin::Tcp { command, .. },
            ) => Some((command.as_str(), *input)),
            _ => None,
        })
        .collect();
    assert_eq!(
        adding,
        [
            ("FUNCTION AddInput Value=Colour|Red", 3),
            ("FUNCTION AddInput Value=Colour%7CBlue", 4),
            (last, 5),
        ]
    );
    for (line, elapsed) in waited {
        if adding.iter().any(|(command, _)| *command == line) {
            assert!(
                elapsed >= ADD_INPUT_REPLY_DELAY,
                "{line:?} after {elapsed:?}"
            );
        }
    }
    assert_eq!(served(&sim.xml().await).inputs().len(), 5);
    assert_eq!(
        sim.uncharacterised().await,
        ["FUNCTION without a name after a single space"]
    );
}

#[tokio::test]
async fn operator_audio_changes_push_nothing_and_record_the_gap_only_when_observable() {
    let sim = manual(XML).await;
    let volume = |sim_xml: &str, input| served(sim_xml).input_attr(input, "volume");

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
        sim.operate(OperatorAction::Mute {
            input: 2,
            on: muted,
        })
        .await;
        let muted_attribute = served(&sim.xml().await).input_attr(2, "muted");
        let expected = if muted { "True" } else { "False" };
        assert_eq!(muted_attribute.as_deref(), Some(expected));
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
    assert!(sim.functions().await.is_empty());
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
    assert_eq!(error, super::WaitError::TimedOut { timeout });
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
async fn an_exchange_hook_sees_every_row_even_when_no_history_is_kept() {
    let (sender, receiver) = std::sync::mpsc::channel();
    let sim = SimServer::builder()
        .clock(ClockMode::Manual)
        .history(History::None)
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
    assert!(sim.commands().await.is_empty());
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
    sim.update_faults(|faults| faults.drop_next_function_reply = true)
        .await;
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
    assert_eq!(sim.functions().await, ["CutDirect Input=2"]);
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
    sim.update_faults(|faults| faults.drop_next_function_reply_named = Some("CutDirect".into()))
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
    assert!(
        sim.update_connection_faults(id, |faults| {
            faults.drop_next_function_reply_named = Some("PreviewInput".into());
        })
        .await
    );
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
    let ignore = |name: &'static str| {
        move |faults: &mut Faults| faults.ignore_next_function_named = Some(name.to_owned())
    };
    assert!(sim.update_connection_faults(id, ignore("CutDirect")).await);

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
    assert!(sim.update_connection_faults(id, ignore("PTZMoveUp")).await);
    assert_eq!(request(&mut stream, "FUNCTION PTZMoveUp Input=1").await, OK);
    assert!(sim.uncharacterised().await.is_empty());
    assert_eq!(
        sim.functions().await,
        [
            "PreviewInput Input=1",
            "CutDirect Input=2",
            "CutDirect Input=2",
            "PTZMoveUp Input=1",
        ]
    );
}

/// Every captured FUNCTION names its function a single space after the
/// keyword. Any other FUNCTION line is acknowledged, performs nothing, is
/// recorded as uncharacterised and matches no fault naming a function.
#[tokio::test]
async fn a_function_line_without_a_name_after_a_single_space_performs_nothing() {
    let sim = manual(XML).await;
    sim.update_faults(|faults| {
        faults.ignore_next_function_named = Some("PreviewInput".into());
        faults.drop_next_function_reply_named = Some("PreviewInput".into());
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
    assert!(sim.functions().await.is_empty());
    assert_eq!(sim.commands().await, lines);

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
    sim.update_faults(|faults| faults.tally_reply = Some("12x 9".into()))
        .await;
    let mut stream = connect(&sim).await;
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK 12x 9\r\n");
    assert_eq!(
        request(&mut stream, "TALLY").await,
        "TALLY OK 12x 9\r\n",
        "lasting"
    );

    // The subscription's tally and the pushes report the switcher.
    assert_eq!(subscribe(&mut stream).await, "TALLY OK 12\r\n");
    sim.operate(OperatorAction::Preview { input: 1 }).await;
    for push in [
        "ACTS OK InputPreview 2 0\r\n",
        "ACTS OK InputPreview 1 1\r\n",
        "TALLY OK 10\r\n",
    ] {
        assert_eq!(line(&mut stream).await, push);
    }
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK 12x 9\r\n");
    sim.update_faults(|faults| *faults = Faults::default())
        .await;
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK 10\r\n");
}

#[tokio::test]
async fn next_connection_faults_apply_to_the_next_connection_only() {
    let sim = manual(XML).await;
    let tally = |value: &'static str| {
        move |faults: &mut Faults| faults.tally_reply = Some(value.to_owned())
    };
    sim.update_faults(tally("server")).await;
    let mut open = connect(&sim).await;
    sim.update_next_connection_faults(tally("replaced")).await;
    // A second update before an accept edits the same pending set.
    sim.update_next_connection_faults(tally("next")).await;
    let mut next = connect(&sim).await;
    let mut after = connect(&sim).await;
    assert_eq!(request(&mut open, "TALLY").await, "TALLY OK server\r\n");
    assert_eq!(request(&mut next, "TALLY").await, "TALLY OK next\r\n");
    assert_eq!(request(&mut after, "TALLY").await, "TALLY OK server\r\n");

    // They are the connection's own, so the server-wide faults do not apply
    // to it.
    sim.update_next_connection_faults(|_| {}).await;
    let mut own = connect(&sim).await;
    assert_eq!(request(&mut own, "TALLY").await, "TALLY OK 12\r\n");
    assert_eq!(request(&mut after, "TALLY").await, "TALLY OK server\r\n");
}

#[tokio::test]
async fn an_update_arms_a_one_shot_fault_and_keeps_the_standing_ones() {
    let sim = manual(XML).await;
    sim.update_faults(|faults| faults.tally_reply = Some("standing".into()))
        .await;
    sim.update_faults(|faults| faults.next_function_error = Some("once".into()))
        .await;
    let mut stream = connect(&sim).await;
    let preview = "FUNCTION PreviewInput Input=1";
    assert_eq!(request(&mut stream, preview).await, "FUNCTION ER once\r\n");
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK standing\r\n");
    // The one-shot fault left the set when it fired; the standing one stays.
    assert_eq!(request(&mut stream, preview).await, OK);
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK standing\r\n");
    sim.update_faults(|faults| *faults = Faults::default())
        .await;
    assert_eq!(request(&mut stream, "TALLY").await, "TALLY OK 10\r\n");
}

#[tokio::test]
async fn a_connection_update_starts_from_no_faults_and_runs_only_while_it_is_open() {
    let sim = manual(XML).await;
    sim.update_faults(|faults| faults.tally_reply = Some("server".into()))
        .await;
    let mut own = connect(&sim).await;
    let id = newest(&sim).await;
    assert!(
        sim.update_connection_faults(id, |faults| {
            faults.next_function_error = Some("own".into());
        })
        .await
    );
    // Its own set started from no faults, so the server's tally reply is
    // not in it.
    assert_eq!(request(&mut own, "TALLY").await, "TALLY OK 12\r\n");
    // A second update edits that set: the one-shot error stays armed.
    assert!(
        sim.update_connection_faults(id, |faults| faults.tally_reply = Some("own".into()))
            .await
    );
    assert_eq!(request(&mut own, "TALLY").await, "TALLY OK own\r\n");
    assert_eq!(
        request(&mut own, "FUNCTION PreviewInput Input=1").await,
        "FUNCTION ER own\r\n"
    );

    drop(own);
    sim.wait_for_connection_closed(id).await.expect("closed");
    let mut ran = false;
    assert!(!sim.update_connection_faults(id, |_| ran = true).await);
    assert!(!ran, "the update of a closed connection does not run");
}

#[tokio::test]
async fn updates_before_an_accept_build_one_set_for_the_next_connection() {
    let sim = manual(XML).await;
    sim.update_next_connection_faults(|faults| faults.tally_reply = Some("next".into()))
        .await;
    sim.update_next_connection_faults(|faults| faults.next_function_error = Some("once".into()))
        .await;
    let mut next = connect(&sim).await;
    let mut after = connect(&sim).await;
    assert_eq!(request(&mut next, "TALLY").await, "TALLY OK next\r\n");
    assert_eq!(
        request(&mut next, "FUNCTION PreviewInput Input=1").await,
        "FUNCTION ER once\r\n"
    );
    assert_eq!(request(&mut after, "TALLY").await, "TALLY OK 12\r\n");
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
    sim.operate(OperatorAction::Preview { input: 1 }).await;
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
    assert_eq!(error, super::DocumentError::NotState);
    assert_eq!(sim.xml().await, served);
}

#[tokio::test]
async fn a_replaced_document_does_not_say_what_its_virtual_inputs_were_made_from() {
    // Two cameras on the buses, a Colour input, and the Virtual input made
    // from it, which follows its source's name.
    let built = Document::new()
        .input("NDI", "Camera")
        .input("NDI", "Wide")
        .input("Colour", "Colour")
        .to_xml();
    let sim = manual(&built).await;
    let mut stream = connect(&sim).await;
    let made = [
        "FUNCTION CreateVirtualInput Input=3",
        "FUNCTION SetInputName Input=3&Value=Blue",
    ];
    acknowledged(&sim, &mut stream, &made).await;
    assert_eq!(titles(&sim, 4).await, pair("Virtual - Blue", "Blue"));
    assert!(sim.uncharacterised().await.is_empty());

    // The same document, served anew: nothing in it says that input 4 was
    // made from input 3, so neither is named as the captures show.
    let served = sim.xml().await;
    sim.replace_document(served.clone())
        .await
        .expect("a vMix document");
    let renames = [
        "FUNCTION SetInputName Input=4&Value=Close",
        "FUNCTION SetInputName Input=3&Value=Red",
    ];
    acknowledged(&sim, &mut stream, &renames).await;
    assert_eq!(sim.xml().await, served);
    assert_eq!(
        sim.uncharacterised().await,
        [
            "SetInputName of a Virtual input CreateVirtualInput did not make",
            "SetInputName of an input a Virtual input names",
        ]
    );
}

#[tokio::test]
async fn a_replaced_document_is_observed_at_once_while_effects_are_held() {
    let sim = manual(XML).await;
    let mut observer = connect(&sim).await;
    assert_eq!(subscribe(&mut observer).await, "TALLY OK 12\r\n");
    sim.set_observation_delay(ObservationDelay::After(ms(100)))
        .await;
    sim.operate(OperatorAction::Preview { input: 1 }).await;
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
        let served = served(&sim.xml().await);
        assert_eq!(served.program(), Some(2), "{command}");
        assert_eq!(served.preview(), Some(1), "{command}");
        assert_eq!(sim.uncharacterised().await.len(), 1, "{command}");
    }
}

#[tokio::test]
async fn a_queued_change_applies_to_a_replaced_document_that_lists_its_input() {
    // The replacement lists the same three inputs under other titles.
    let three = three_inputs(&format!("{}{}{}", ndi(1, "A"), ndi(2, "B"), ndi(3, "C")));
    let renamed = three_inputs(&format!("{}{}{}", ndi(1, "D"), ndi(2, "E"), ndi(3, "F")));
    for (command, program, preview) in [
        ("FUNCTION CutDirect Input=3", 3, 2),
        ("FUNCTION Fade Input=3&Duration=500", 3, 1),
    ] {
        let sim = manual(&three).await;
        let mut stream = connect(&sim).await;
        assert_eq!(request(&mut stream, command).await, OK, "{command}");
        sim.replace_document(renamed.as_str())
            .await
            .expect("a document of three inputs");
        sim.advance(ms(1000)).await;
        let served = served(&sim.xml().await);
        assert_eq!(served.program(), Some(program), "{command}");
        assert_eq!(served.preview(), Some(preview), "{command}");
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
            Take::Operator(OperatorAction::Cut { input: 2 }),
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
            Take::Operator(OperatorAction::Preview { input: 2 }),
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
    assert_eq!(served(&sim.xml().await).input_flag(2, "muted"), Some(true));
    acknowledged(&sim, &mut stream, &["FUNCTION AudioOn Input=2"]).await;
    let document = served(&sim.xml().await);
    assert_eq!(document.input_attr(2, "muted").as_deref(), Some("False"));
    assert_eq!(
        document.input_attr(2, "title").as_deref(),
        Some("Not muted=")
    );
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
    let busy = "<overlay number=\"1\">3</overlay>";
    let xml = three_inputs(&format!("{}{}{}", ndi(1, "A"), ndi(2, "B"), ndi(3, "C")))
        .replace("<overlay number=\"1\" />", busy);
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    // Another input, by its number, as 0 for Preview, as -1 for Program,
    // which is input 1, and behind a zero; an `Input` that names no input;
    // and none.
    let toggles = [
        "FUNCTION OverlayInput1 Input=2",
        "FUNCTION OverlayInput1 Input=0",
        "FUNCTION OverlayInput1 Input=-1",
        "FUNCTION OverlayInput1 Input=02",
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
            "OverlayInput1 with an Input that names no input",
            "OverlayInput1 without Input",
        ]
    );

    // The input the channel shows toggles it off (`overlay-toggle` in
    // `events-20261123`): by its number, and by its number behind a tab,
    // which reads as the number (`output2-input-leading-tab` in
    // `output-parameters-20261208`).
    for input in ["3", "%093"] {
        let sim = manual(&xml).await;
        let mut stream = connect(&sim).await;
        let toggle = format!("FUNCTION OverlayInput1 Input={input}");
        acknowledged(&sim, &mut stream, &[&toggle]).await;
        assert_eq!(
            sim.xml().await,
            xml.replace(busy, "<overlay number=\"1\" />"),
            "{input}"
        );
        assert!(sim.uncharacterised().await.is_empty(), "{input}");
    }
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
    sim.operate(OperatorAction::Mute { input: 6, on: true })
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
    served(&sim.xml().await)
        .input_attr(number, "title")
        .expect("input title")
}

async fn volume(sim: &SimServer, number: u32) -> String {
    served(&sim.xml().await)
        .input_attr(number, "volume")
        .expect("input volume")
}

async fn preview(sim: &SimServer) -> Option<u32> {
    served(&sim.xml().await).preview()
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
    sim.operate(OperatorAction::Remove { input: 2 }).await;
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
    assert_eq!(served(&sim.xml().await).overlay(1), Some(5));
    assert_eq!(title(&sim, 5).await, "NDI Camera5 (Chan 1)");

    acknowledged(&sim, &mut host, &["FUNCTION RemoveInput Input=3"]).await;
    assert_eq!(served(&sim.xml().await).overlay(1), Some(4));
    assert_eq!(title(&sim, 4).await, "NDI Camera5 (Chan 1)");
    // Preview was on input 4 and followed it to 3.
    assert_eq!(preview(&sim).await, Some(3));
    assert_eq!(title(&sim, 3).await, "NDI Camera4 (Chan 1)");

    sim.operate(OperatorAction::Remove { input: 2 }).await;
    assert_eq!(served(&sim.xml().await).overlay(1), Some(3));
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
    assert_eq!(served(&sim.xml().await).overlay(1), Some(5));
    assert_eq!(served(&sim.xml().await).inputs().len(), 20);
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
        sim.operate(OperatorAction::Remove { input }).await;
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
async fn a_removal_leaves_an_output_row_the_input_number_it_has() {
    // `output2-renumbered` and `output2-removed` in `added-inputs-20261208`:
    // output 2 showed input 24 when input 23 was removed, and then input 23
    // when that input was removed. Both times its row kept its
    // `inputNumber`, which then named the input after the one it had shown.
    let row = "<output type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"20\" />";
    let sim = manual(BASELINE_XML).await;
    let mut host = connect(&sim).await;
    let show = "FUNCTION SetOutput2 Value=Input&Input=20";
    acknowledged(&sim, &mut host, &[show]).await;
    assert!(sim.xml().await.contains(row));
    assert_eq!(title(&sim, 20).await, "PTZ - NDI Camera4 (Chan 1)");

    // An input before the one the output shows: that one becomes input 19,
    // and the row names what was input 21.
    acknowledged(&sim, &mut host, &["FUNCTION RemoveInput Input=19"]).await;
    let renumbered = sim.xml().await;
    assert_eq!(served(&renumbered).inputs().len(), 20);
    assert!(renumbered.contains(row));
    assert_eq!(title(&sim, 19).await, "PTZ - NDI Camera4 (Chan 1)");
    assert_eq!(title(&sim, 20).await, "PTZ - NDI Camera5 (Chan 1)");

    // The input the row names: the row then names no input of the document.
    acknowledged(&sim, &mut host, &["FUNCTION RemoveInput Input=20"]).await;
    let removed = sim.xml().await;
    assert_eq!(served(&removed).inputs().len(), 19);
    assert!(removed.contains(row));

    // An operator's removal leaves the row as a function's does.
    sim.operate(OperatorAction::Remove { input: 18 }).await;
    let fewer = sim.xml().await;
    assert_eq!(served(&fewer).inputs().len(), 18);
    assert!(fewer.contains(row));
    assert_eq!(served(&fewer).output_inputs(), [20]);
    assert!(sim.uncharacterised().await.is_empty());

    // The output is set again as any other, as the restore steps of both
    // scenarios set it.
    acknowledged(&sim, &mut host, &["FUNCTION SetOutput2 Value=Output"]).await;
    assert!(served(&sim.xml().await).output_inputs().is_empty());
    let output = |source: &str, input| EffectKind::Output {
        output_type: "output".to_owned(),
        number: 2,
        source: source.to_owned(),
        input,
        mix: None,
    };
    let kinds: Vec<_> = sim
        .applied_effects()
        .await
        .into_iter()
        .map(|effect| effect.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            output("Input", Some(20)),
            EffectKind::Remove { input: 19 },
            EffectKind::Remove { input: 20 },
            EffectKind::Remove { input: 18 },
            output("Output", None),
        ]
    );
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn an_output_request_shows_a_virtual_input_as_any_other() {
    // `output2-virtual` in `added-inputs-20261208`: output 2 showed a
    // Virtual input named by its key and by its title. Input 6 of the
    // baseline is a Virtual input, a view of input 1.
    let sim = manual(BASELINE_XML).await;
    let mut stream = connect(&sim).await;
    assert_eq!(
        served(BASELINE_XML).input_attr(6, "type").as_deref(),
        Some("Virtual")
    );
    let row = |source: &str| format!("<output type=\"output\" number=\"2\" {source} />");
    // The Virtual input by number, key and title, and then the camera it is
    // a view of. The camera's title is also the Virtual input's short
    // title: it names the first input in the document with that title or
    // short title (`title-earlier-short-title`, `title-earlier-long-title`),
    // the camera.
    let names = [
        ("6", 6),
        ("226608ac%2D4e0b%2D4b18%2D8b1c%2D4a91e8004104", 6),
        ("PTZ%20%2D%20NDI%20Camera1%20%28Chan%201%29", 6),
        ("1", 1),
        ("4d08c3c4%2Ddfd4%2D49db%2D9cf0%2D6712760c87f8", 1),
        ("NDI%20Camera1%20%28Chan%201%29", 1),
    ];
    for (input, number) in names {
        let show = format!("FUNCTION SetOutput2 Value=Input&Input={input}");
        assert_eq!(request(&mut stream, &show).await, OK, "{input}");
        let shown = row(&format!("source=\"Input\" inputNumber=\"{number}\""));
        assert_eq!(
            sim.xml().await,
            BASELINE_XML.replace(&row("source=\"Output\""), &shown),
            "{input}"
        );
        let restore = "FUNCTION SetOutput2 Value=Output";
        assert_eq!(request(&mut stream, restore).await, OK, "{input}");
        assert_eq!(sim.xml().await, BASELINE_XML, "{input}");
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
    assert_eq!(shown, [6, 6, 6, 1, 1, 1]);
    assert!(sim.uncharacterised().await.is_empty());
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
    // Output 2 shows input 3. Removing input 5 numbers that input 2, and
    // the row keeps the number it has (`output2-renumbered` in
    // `added-inputs-20261208`), which is then the number of what was
    // input 7.
    let show = "FUNCTION SetOutput2 Value=Input&Input=3";
    acknowledged(&sim, &mut stream, &[show]).await;
    assert_eq!(served(&sim.xml().await).output_inputs(), [3]);
    acknowledged(&sim, &mut stream, &["FUNCTION RemoveInput Input=5"]).await;
    let removed = sim.xml().await;
    assert_eq!(served(&removed).inputs().len(), 3);
    assert_eq!(served(&removed).output_inputs(), [3]);
    assert_eq!(title(&sim, 1).await, "Camera 1");
    assert_eq!(title(&sim, 2).await, "Camera 3");
    assert_eq!(title(&sim, 3).await, "Camera 7");

    // An operator's removal of an input before the one the row names leaves
    // the row as well, and it then names no input.
    sim.operate(OperatorAction::Remove { input: 2 }).await;
    let fewer = sim.xml().await;
    assert_eq!(served(&fewer).inputs().len(), 2);
    assert_eq!(served(&fewer).output_inputs(), [3]);
    assert_eq!(title(&sim, 2).await, "Camera 7");
    assert_eq!(sim.applied_effects().await.len(), 3);
    assert!(sim.uncharacterised().await.is_empty());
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
        sim.operate(OperatorAction::Remove { input }).await;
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
    assert_eq!(served(&sim.xml().await).inputs().len(), 3);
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
    // effect `REMOVE_INPUT_DELAY` later. The fade of input 3, which the
    // removal would number 2, begins in between.
    let removal = "FUNCTION RemoveInput Input=2";
    assert_eq!(request(&mut stream, removal).await, OK);
    let fade = "FUNCTION SetVolumeFade Input=3&Value=0%2C2000";
    assert_eq!(request(&mut stream, fade).await, OK);
    assert!(sim.uncharacterised().await.is_empty());
    sim.advance(ms(300)).await;
    assert_eq!(served(&sim.xml().await).inputs().len(), 4);
    assert_eq!(
        sim.uncharacterised().await,
        ["RemoveInput of a fading input or one whose removal renumbers it"]
    );

    // The removal of an input after the fading one leaves it its number.
    acknowledged(&sim, &mut stream, &["FUNCTION RemoveInput Input=4"]).await;
    assert_eq!(served(&sim.xml().await).inputs().len(), 3);
    // The fade lands on its target, and input 2 is then removed.
    sim.advance(ms(2000)).await;
    assert_eq!(volume(&sim, 3).await, "0");
    acknowledged(&sim, &mut stream, &[removal]).await;
    assert_eq!(served(&sim.xml().await).inputs().len(), 2);
    assert_eq!(title(&sim, 2).await, "Camera 3");
    assert_eq!(volume(&sim, 2).await, "0");
    assert_eq!(sim.uncharacterised().await.len(), 1);
}

#[tokio::test]
async fn an_added_input_does_not_replace_a_blank_input_an_output_shows() {
    // A built document: a Colour input and the Blank placeholder, which a
    // new Colour input replaces as input 2.
    let built = Document::new().input("Colour", "A").to_xml();
    let kind = |xml: &str| served(xml).input_attr(2, "type");
    let sim = manual(&built).await;
    let mut stream = connect(&sim).await;
    let add = "FUNCTION AddInput Value=Colour|Red";
    // While an output shows the Blank input, neither a request nor the
    // operator adds an input.
    let show = "FUNCTION SetOutput2 Value=Input&Input=2";
    assert_eq!(request(&mut stream, show).await, OK);
    let shown = sim.xml().await;
    assert_eq!(served(&shown).output_inputs(), [2]);
    assert_eq!(kind(&shown).as_deref(), Some("Blank"));
    assert!(sim.uncharacterised().await.is_empty());
    assert_eq!(request(&mut stream, add).await, OK);
    assert_eq!(sim.xml().await, shown);
    assert_eq!(
        sim.uncharacterised().await,
        ["AddInput replacing a Blank input an output shows"]
    );
    sim.operate(OperatorAction::AddColour).await;
    sim.advance(Duration::from_secs(1)).await;
    assert_eq!(sim.xml().await, shown);
    assert_eq!(sim.applied_effects().await.len(), 1);
    assert_eq!(
        sim.uncharacterised().await,
        [
            "AddInput replacing a Blank input an output shows",
            "an operator's added input replacing a Blank input an output shows"
        ]
    );

    // Once no output shows it, the Blank input is replaced, and the input
    // is listed when its request is acknowledged (`added` in
    // `added-inputs-20261208`): no later request finds the Blank input in
    // its place, and one that names input 2 shows the Colour input.
    let restore = "FUNCTION SetOutput2 Value=Output";
    assert_eq!(request(&mut stream, restore).await, OK);
    assert_eq!(request(&mut stream, add).await, OK);
    let added = sim.xml().await;
    assert_eq!(kind(&added).as_deref(), Some("Colour"));
    assert_eq!(served(&added).inputs().len(), 2);
    assert_eq!(request(&mut stream, show).await, OK);
    let shown = sim.xml().await;
    assert_eq!(served(&shown).output_inputs(), [2]);
    assert_eq!(kind(&shown).as_deref(), Some("Colour"));
    assert_eq!(sim.uncharacterised().await.len(), 2);
}

/// `added` and `later-added` in `added-inputs-20261208`, as `catalog-20261123`
/// before them, and `virtual-created`: the TALLY push came with the reply to
/// `AddInput` and to `CreateVirtualInput`, and the document read 1 ms to 2 ms
/// later listed the new input.
#[tokio::test]
async fn an_added_input_is_listed_when_its_request_is_acknowledged() {
    let built = Document::new()
        .input("Colour", "Colour")
        .input("Colour", "Capture Source")
        .to_xml();
    let (sim, mut stream) = subscribed(&built).await;
    let add = "FUNCTION AddInput Value=Colour|Red";
    assert_eq!(request(&mut stream, add).await, OK);
    // The clock has not moved.
    assert_eq!(pushes(&mut stream).await, ["TALLY OK 120\r\n"]);
    let added = sim.xml().await;
    assert_eq!(served(&added).inputs().len(), 3);
    assert_eq!(
        served(&added).input_attr(3, "type").as_deref(),
        Some("Colour")
    );

    // The Virtual input is listed after the last input, named after the
    // Colour input it is made from, as vMix writes one.
    let create = "FUNCTION CreateVirtualInput Input=2";
    assert_eq!(request(&mut stream, create).await, OK);
    assert_eq!(pushes(&mut stream).await, ["TALLY OK 1200\r\n"]);
    let made = sim.xml().await;
    let key = served(&made)
        .input_attr(4, "key")
        .expect("the key of the new input");
    assert!(!added.contains(&key), "a key of its own");
    let element = format!(
        "<input key=\"{key}\" number=\"4\" type=\"Virtual\" title=\"Virtual - Capture Source\" \
         shortTitle=\"Capture Source\" state=\"Paused\" position=\"0\" duration=\"0\" \
         loop=\"False\">Virtual - Capture Source</input></inputs>"
    );
    assert!(made.contains(&element), "{made}");
    assert_eq!(served(&made).inputs().len(), 4);

    let effects: Vec<_> = sim
        .applied_effects()
        .await
        .into_iter()
        .map(|effect| (effect.elapsed, effect.kind))
        .collect();
    let virtual_input = EffectKind::AddVirtual {
        input: 4,
        source: 2,
    };
    assert_eq!(
        effects,
        [
            (Duration::ZERO, EffectKind::AddColour { input: 3 }),
            (Duration::ZERO, virtual_input),
        ]
    );
    // Nothing follows later.
    sim.advance(Duration::from_secs(1)).await;
    assert!(pushes(&mut stream).await.is_empty());
    assert_eq!(sim.xml().await, made);
    assert!(sim.uncharacterised().await.is_empty());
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

/// `output2-mix-sweep`, `output2-mix-negative-sweep`, `output2-mix-text` and
/// `output2-mix-largest` in `output-parameters-20261208`: with `Value=Mix`
/// the `Mix` is a mix from 0 to 59, an input from 60 on, listed or not, and
/// a numbered source below 0; a text is mix 0, and the largest number is
/// refused.
#[tokio::test]
async fn the_mix_of_an_output_request_is_a_mix_an_input_or_a_numbered_source() {
    let (sim, mut stream) = subscribed(BASELINE_XML).await;
    let row = |source: &str| format!("<output type=\"output\" number=\"2\" {source} />");
    let showing = |source: &str| BASELINE_XML.replace(&row("source=\"Output\""), &row(source));
    for (mix, source) in [
        ("59", "source=\"Mix\" mix=\"59\""),
        ("60", "source=\"Input\" inputNumber=\"1\""),
        ("1000", "source=\"Input\" inputNumber=\"941\""),
        ("-1", "source=\"39\""),
        ("-8", "source=\"32\""),
        ("CaptureProbe", "source=\"Mix\" mix=\"0\""),
    ] {
        let command = format!("FUNCTION SetOutput2 Value=Mix&Mix={mix}");
        assert_eq!(request(&mut stream, &command).await, OK, "{command}");
        // Nothing was pushed: the next line is the header of the query's
        // reply.
        assert_eq!(
            xml_query(&mut stream).await,
            showing(source).into_bytes(),
            "{command}"
        );
    }
    // The request vMix refuses leaves the row as it is.
    assert_eq!(
        request(&mut stream, "FUNCTION SetOutput2 Value=Mix&Mix=2147483647").await,
        "FUNCTION ER Arithmetic operation resulted in an overflow.\r\n"
    );
    assert_eq!(
        xml_query(&mut stream).await,
        showing("source=\"Mix\" mix=\"0\"").into_bytes()
    );
    assert_eq!(sim.applied_effects().await.len(), 6);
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
    assert_eq!(served(&sim.xml().await).inputs().len(), 2);
    assert!(sim.uncharacterised().await.is_empty());

    // Program on input 2, or Preview on input 1, was not captured.
    for (program_input, preview_input) in [(2, 1), (1, 1), (2, 2)] {
        let moved = original.replace(
            "<preview>2</preview><active>1</active>",
            &format!("<preview>{preview_input}</preview><active>{program_input}</active>"),
        );
        let sim = manual(&moved).await;
        sim.operate(OperatorAction::Remove {
            input: program_input,
        })
        .await;
        assert_eq!(sim.xml().await, moved);
        assert_eq!(sim.uncharacterised().await.len(), 1);
    }

    // Nor was Program removed with more than two inputs, or while an overlay
    // shows it.
    let mut crowded = manual(BASELINE_XML).await;
    crowded.operate(OperatorAction::Remove { input: 1 }).await;
    assert_eq!(served(&crowded.xml().await).inputs().len(), 21);
    crowded = manual(original).await;
    crowded
        .operate(OperatorAction::Overlay {
            channel: 1,
            input: Some(1),
        })
        .await;
    crowded.operate(OperatorAction::Remove { input: 1 }).await;
    assert_eq!(served(&crowded.xml().await).inputs().len(), 2);
    assert_eq!(served(&crowded.xml().await).overlay(1), Some(1));
    assert_eq!(crowded.uncharacterised().await.len(), 1);
}

#[tokio::test]
async fn a_removal_that_moves_a_bus_records_its_notifications_for_a_subscriber() {
    let sim = manual(BASELINE_XML).await;
    let mut host = connect(&sim).await;
    subscribe(&mut host).await;

    // On no bus and before no bus: the pushes the capture shows, the event
    // when the input goes and the TALLY push later (`output2-removed` in
    // `added-inputs-20261208`).
    assert_eq!(
        request(&mut host, "FUNCTION RemoveInput Input=21").await,
        OK
    );
    sim.advance(REMOVE_INPUT_DELAY).await;
    assert_eq!(line(&mut host).await, "ACTS OK InputPlaying 21 0\r\n");
    sim.advance(REMOVE_INPUT_TALLY_DELAY).await;
    assert_eq!(
        line(&mut host).await,
        format!("TALLY OK {:0<20}\r\n", "1002")
    );
    assert!(sim.uncharacterised().await.is_empty());

    // Asked for as the TALLY push of the first removal goes, this one keeps
    // `REMOVE_INPUT_SPACING` from it.
    assert_eq!(request(&mut host, "FUNCTION RemoveInput Input=2").await, OK);
    let apart = REMOVE_INPUT_SPACING - REMOVE_INPUT_TALLY_DELAY;
    sim.advance(apart - ms(1)).await;
    assert_eq!(preview(&sim).await, Some(4));
    sim.advance(ms(1)).await;
    assert_eq!(preview(&sim).await, Some(3));
    assert_eq!(
        sim.uncharacterised().await,
        ["notifications of an input removal that renumbers a bus or an overlay"]
    );
}

/// `output2-renumbered` and `output2-removed` in `added-inputs-20261208`: the
/// documents read just after the reply to `RemoveInput` still list the input
/// and the next ones do not. `ACTS OK InputPlaying <n> 0` comes when the
/// input goes, and the TALLY push later.
#[tokio::test]
async fn a_removed_input_goes_after_the_removal_delay_and_its_tally_push_follows() {
    let moment = ms(1);
    let tally = |inputs: usize| format!("TALLY OK {:0<inputs$}\r\n", "1002");
    let (sim, mut stream) = subscribed(BASELINE_XML).await;
    let remove = "FUNCTION RemoveInput Input=21";
    assert_eq!(request(&mut stream, remove).await, OK);
    sim.advance(REMOVE_INPUT_DELAY - moment).await;
    assert!(pushes(&mut stream).await.is_empty());
    assert_eq!(sim.xml().await, BASELINE_XML, "still listed");
    sim.advance(moment).await;
    assert_eq!(pushes(&mut stream).await, ["ACTS OK InputPlaying 21 0\r\n"]);
    assert_eq!(served(&sim.xml().await).inputs().len(), 20);
    sim.advance(REMOVE_INPUT_TALLY_DELAY - moment).await;
    assert!(pushes(&mut stream).await.is_empty(), "no TALLY push yet");
    sim.advance(moment).await;
    assert_eq!(pushes(&mut stream).await, [tally(20)]);
    let effects = sim.applied_effects().await;
    let [effect] = &effects[..] else {
        panic!("one effect: {effects:?}");
    };
    assert_eq!(effect.kind, EffectKind::Remove { input: 21 });
    assert_eq!(effect.elapsed, REMOVE_INPUT_DELAY);
    assert!(
        matches!(&effect.origin, EffectOrigin::Tcp { command, .. } if command == remove),
        "{effect:?}"
    );

    // An operator's removal is immediate, and its TALLY push follows as
    // late.
    sim.operate(OperatorAction::Remove { input: 20 }).await;
    assert_eq!(pushes(&mut stream).await, ["ACTS OK InputPlaying 20 0\r\n"]);
    assert_eq!(served(&sim.xml().await).inputs().len(), 19);
    sim.advance(REMOVE_INPUT_TALLY_DELAY - moment).await;
    assert!(pushes(&mut stream).await.is_empty(), "no TALLY push yet");
    sim.advance(moment).await;
    assert_eq!(pushes(&mut stream).await, [tally(19)]);
    assert!(sim.uncharacterised().await.is_empty());
}

/// The restore steps of `output2-removed` in `added-inputs-20261208` sent two
/// `RemoveInput` together: the first input went, then its TALLY push came,
/// then the second input went, then its TALLY push.
#[tokio::test]
async fn removals_sent_together_take_effect_one_after_the_other() {
    let moment = ms(1);
    let tally = |inputs: usize| format!("TALLY OK {:0<inputs$}\r\n", "1002");
    let event = |input: u32| format!("ACTS OK InputPlaying {input} 0\r\n");
    let last_key = served(BASELINE_XML)
        .input_attr(21, "key")
        .expect("the key of input 21");
    let second = REMOVE_INPUT_DELAY + REMOVE_INPUT_SPACING;
    // In the order of the capture, the later input first; and the earlier
    // one first, whose removal gives the other its number.
    let orders = [("21", "20", [21, 20]), ("20", last_key.as_str(), [20, 20])];
    for (first_input, second_input, numbers) in orders {
        let (sim, mut stream) = subscribed(BASELINE_XML).await;
        for input in [first_input, second_input] {
            let remove = format!("FUNCTION RemoveInput Input={input}");
            assert_eq!(request(&mut stream, &remove).await, OK, "{remove}");
        }
        let timeline = [
            (REMOVE_INPUT_DELAY, event(numbers[0]), 20),
            (REMOVE_INPUT_DELAY + REMOVE_INPUT_TALLY_DELAY, tally(20), 20),
            (second, event(numbers[1]), 19),
            (second + REMOVE_INPUT_TALLY_DELAY, tally(19), 19),
        ];
        let mut now = Duration::ZERO;
        for (at, push, listed) in timeline {
            sim.advance(at - now - moment).await;
            assert!(pushes(&mut stream).await.is_empty(), "before {at:?}");
            sim.advance(moment).await;
            now = at;
            assert_eq!(pushes(&mut stream).await, [push], "at {at:?}");
            assert_eq!(served(&sim.xml().await).inputs().len(), listed, "at {at:?}");
        }
        // The inputs left are the first 19 of the baseline.
        assert_eq!(title(&sim, 19).await, "PTZ - NDI Camera3 (Chan 1)");
        let effects: Vec<_> = sim
            .applied_effects()
            .await
            .into_iter()
            .map(|effect| (effect.elapsed, effect.kind))
            .collect();
        assert_eq!(
            effects,
            [
                (REMOVE_INPUT_DELAY, EffectKind::Remove { input: numbers[0] }),
                (second, EffectKind::Remove { input: numbers[1] }),
            ]
        );
        assert!(sim.uncharacterised().await.is_empty());
    }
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
    assert_eq!(served(&sim.xml().await).inputs().len(), 21);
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
    // title names input 2, and the tally rule follows that title. A document
    // does not say what its Virtual inputs were made from, and the only
    // names a capture shows are those of a Colour input and of the Virtual
    // input made from it (`virtual-title` in `added-inputs-20261208`).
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
            "FUNCTION SetInputName Input=8&Value=",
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
            "SetInputName of a Virtual input CreateVirtualInput did not make",
            "SetInputName of an input a Virtual input names",
        ]
    );
}

/// The title and the short title of input `number`.
async fn titles(sim: &SimServer, number: u32) -> (String, String) {
    let xml = sim.xml().await;
    let document = served(&xml);
    let attribute = |key| document.input_attr(number, key).unwrap_or_default();
    (attribute("title"), attribute("shortTitle"))
}

/// A title and a short title, as `titles` returns them.
fn pair(title: &str, short_title: &str) -> (String, String) {
    (title.to_owned(), short_title.to_owned())
}

/// Send `SetInputName` for input `input` with `Value=<value>`, which must be
/// acknowledged. The name changes at the reply.
async fn rename(stream: &mut BufReader<TcpStream>, input: u32, value: &str) {
    let command = format!("FUNCTION SetInputName Input={input}&Value={value}");
    assert_eq!(request(stream, &command).await, OK, "{command}");
}

#[tokio::test]
async fn a_rename_to_an_empty_title_of_an_input_of_another_type_is_uncharacterised() {
    // An empty `Value` takes an input's own name away, and vMix then names
    // it as it names an input of its type: `Colour` for a Colour input
    // (`title-reset` in `added-inputs-20261208`). No capture shows the name
    // it gives an NDI input.
    let sim = manual(&plain_inputs()).await;
    let mut stream = connect(&sim).await;
    acknowledged(&sim, &mut stream, &["FUNCTION SetInputName Input=2&Value="]).await;
    assert_eq!(sim.xml().await, plain_inputs());
    assert_eq!(
        sim.uncharacterised().await,
        [
            "SetInputName with an empty Value of an input that is neither a Colour input nor a \
             Virtual input"
        ]
    );
    // Any other name is given to it, as its title and its short title.
    rename(&mut stream, 2, "Wide").await;
    assert_eq!(titles(&sim, 2).await, pair("Wide", "Wide"));
    assert_eq!(sim.uncharacterised().await.len(), 1);
}

/// `title-shared`, `title-blank` and `title-reset` in `added-inputs-20261208`:
/// a Colour input takes any name, also one another input has and a single
/// space; `Colour`, the name vMix gives it, is none of its own; and an empty
/// `Value` gives it that name back. No rename pushed anything.
#[tokio::test]
async fn a_colour_input_takes_a_name_and_an_empty_value_takes_it_away() {
    let built = Document::new()
        .input("Colour", "Colour")
        .input("Colour", "Colour")
        .to_xml();
    let (sim, mut stream) = subscribed(&built).await;
    let shared = pair("Capture Shared", "Capture Shared");
    let colour = pair("Colour", "Colour");
    // `title-shared`: the name is in the document at the reply, and a second
    // input may take it.
    let command = "FUNCTION SetInputName Input=1&Value=Capture+Shared";
    assert_eq!(request(&mut stream, command).await, OK);
    assert_eq!(titles(&sim, 1).await, shared);
    rename(&mut stream, 2, "Capture+Shared").await;
    assert_eq!(titles(&sim, 2).await, shared);
    // `title-reset`: `Colour` changes nothing, and an empty `Value` takes
    // the input's own name away.
    rename(&mut stream, 1, "Colour").await;
    assert_eq!(titles(&sim, 1).await, shared);
    rename(&mut stream, 1, "").await;
    assert_eq!(titles(&sim, 1).await, colour);
    // `title-blank`: a single space is a name.
    rename(&mut stream, 2, "%20").await;
    assert_eq!(titles(&sim, 2).await, pair(" ", " "));
    rename(&mut stream, 2, "").await;
    assert_eq!(titles(&sim, 2).await, colour);

    // Each change records the title the input has after it, a moment after
    // its request.
    let renames: Vec<_> = sim
        .applied_effects()
        .await
        .into_iter()
        .map(|effect| match effect.kind {
            EffectKind::Rename { input, title } => (input, title),
            other => panic!("not a rename: {other:?}"),
        })
        .collect();
    let expected = [
        (1, "Capture Shared"),
        (2, "Capture Shared"),
        (1, "Colour"),
        (2, " "),
        (2, "Colour"),
    ]
    .map(|(input, title)| (input, title.to_owned()));
    assert_eq!(renames, expected);
    assert!(pushes(&mut stream).await.is_empty());
    assert!(sim.uncharacterised().await.is_empty());
}

/// `virtual-created` and `virtual-title` in `added-inputs-20261208`: a Virtual
/// input made from a Colour input is named after it and follows its name
/// until it has one of its own, which is its short title, with its title
/// that name behind `Virtual - `. `virtual-preview` and `virtual-program`: on
/// a bus it has a tally digit of its own, and its source's stays 0.
#[tokio::test]
async fn a_virtual_input_made_from_a_colour_input_is_named_as_the_capture_shows() {
    // Two cameras on the buses, the Colour input 3, and the Virtual input
    // made from it, input 4.
    let built = Document::new()
        .input("NDI", "Camera")
        .input("NDI", "Wide")
        .input("Colour", "Colour")
        .to_xml();
    let (sim, mut stream) = subscribed(&built).await;
    rename(&mut stream, 3, "Capture+Source").await;
    let create = "FUNCTION CreateVirtualInput Input=3";
    assert_eq!(request(&mut stream, create).await, OK);
    assert_eq!(pushes(&mut stream).await, ["TALLY OK 1200\r\n"]);
    let after_its_source = pair("Virtual - Capture Source", "Capture Source");
    assert_eq!(titles(&sim, 4).await, after_its_source);
    // Its source's name is taken away, and it follows.
    rename(&mut stream, 3, "").await;
    assert_eq!(titles(&sim, 4).await, pair("Virtual - Colour", "Colour"));
    // A name of its own, which it keeps when its source is renamed.
    let shared = pair("Virtual - Capture Shared", "Capture Shared");
    rename(&mut stream, 4, "Capture+Shared").await;
    assert_eq!(titles(&sim, 4).await, shared);
    rename(&mut stream, 3, "Capture+Source").await;
    assert_eq!(
        titles(&sim, 3).await,
        pair("Capture Source", "Capture Source")
    );
    assert_eq!(titles(&sim, 4).await, shared);
    // Its source's title, the name vMix gives it, is none of its own, and
    // the request changes nothing.
    rename(&mut stream, 4, "Capture+Source").await;
    assert_eq!(titles(&sim, 4).await, shared);
    // The title it would have without a name is a name like any other.
    rename(&mut stream, 4, "Virtual+-+Capture+Source").await;
    assert_eq!(
        titles(&sim, 4).await,
        pair(
            "Virtual - Virtual - Capture Source",
            "Virtual - Capture Source"
        )
    );
    // Without a name it follows its source again.
    rename(&mut stream, 4, "").await;
    assert_eq!(titles(&sim, 4).await, after_its_source);
    rename(&mut stream, 3, "Capture+Shared").await;
    assert_eq!(titles(&sim, 4).await, shared);
    // No rename pushed anything.
    assert!(pushes(&mut stream).await.is_empty());

    // On Preview and then on Program, the Virtual input has its digit and
    // the Colour input, input 3, none.
    for (request_line, lines) in [
        (
            "FUNCTION PreviewInput Input=4",
            [
                "ACTS OK InputPreview 2 0\r\n",
                "ACTS OK InputPreview 4 1\r\n",
                "TALLY OK 1002\r\n",
            ],
        ),
        (
            "FUNCTION ActiveInput Input=4",
            [
                "ACTS OK Input 1 0\r\n",
                "ACTS OK Input 4 1\r\n",
                "TALLY OK 0001\r\n",
            ],
        ),
    ] {
        assert_eq!(request(&mut stream, request_line).await, OK);
        assert_eq!(pushes(&mut stream).await, lines, "{request_line}");
    }
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn an_empty_input_selects_no_input_even_when_a_title_is_empty() {
    // A hand-written document: no rename gives an input an empty title.
    let xml = three_inputs(&format!("{}{}{}", ndi(1, "A"), ndi(2, "B"), ndi(3, "")));
    let sim = manual(&xml).await;
    let mut stream = connect(&sim).await;
    assert_eq!(served(&xml).named(""), None);
    assert_eq!(served(&xml).named("B"), Some(xml::Named::Input(2)));
    // `preview-input-empty` in `bus-inputs-20261208`, as
    // `output2-input-empty` in `output-parameters-20261208`: an empty `Input`
    // names no input, which `PreviewInput` ignores, as it does `Input=99` in
    // `missing-preview-input`.
    acknowledged(&sim, &mut stream, &["FUNCTION PreviewInput Input="]).await;
    assert_eq!(sim.xml().await, xml);
    assert!(sim.applied_effects().await.is_empty());
    assert_eq!(sim.uncharacterised().await, Vec::<String>::new());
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
        ("preview", OperatorAction::Preview { input: missing }),
        ("cut", OperatorAction::Cut { input: missing }),
        (
            "transition",
            OperatorAction::Transition {
                input: missing,
                duration: ms(500),
            },
        ),
        ("removal", OperatorAction::Remove { input: missing }),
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
                on: true,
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
    before_xml_reply(stream).await
}

/// Read up to the end of the reply to an `XML` already sent, and return the
/// lines before it.
async fn before_xml_reply(stream: &mut BufReader<TcpStream>) -> Vec<String> {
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

/// `active-input-number` in `bus-inputs-20261208`: `ActiveInput` cuts to its
/// input at the reply, with the `Input` events and the TALLY push of a cut,
/// and leaves Preview where it is.
#[tokio::test]
async fn active_input_cuts_at_the_reply_and_leaves_preview() {
    let (sim, mut stream) = subscribed(&buses(1, 2)).await;
    assert_eq!(
        request(&mut stream, "FUNCTION ActiveInput Input=3").await,
        OK
    );
    // The clock has not moved.
    assert_eq!(
        pushes(&mut stream).await,
        [
            "ACTS OK Input 1 0\r\n",
            "ACTS OK Input 3 1\r\n",
            "TALLY OK 021\r\n"
        ]
    );
    assert_eq!(
        (program(&sim).await, preview(&sim).await),
        (Some(3), Some(2))
    );
    // `active-input-minus-one`: the input on Program stays there, with one
    // TALLY push and no event.
    assert_eq!(
        request(&mut stream, "FUNCTION ActiveInput Input=-1").await,
        OK
    );
    assert_eq!(pushes(&mut stream).await, ["TALLY OK 021\r\n"]);
    // `active-input-empty` and `active-input-unlisted`: nothing.
    for input in ["", "9"] {
        let request_line = format!("FUNCTION ActiveInput Input={input}");
        assert_eq!(request(&mut stream, &request_line).await, OK);
        assert!(pushes(&mut stream).await.is_empty(), "{request_line}");
    }
    // `active-input-missing`: the input on Preview.
    assert_eq!(request(&mut stream, "FUNCTION ActiveInput").await, OK);
    assert_eq!(
        pushes(&mut stream).await,
        [
            "ACTS OK Input 3 0\r\n",
            "ACTS OK Input 2 1\r\n",
            "TALLY OK 010\r\n"
        ]
    );
    let effects: Vec<_> = sim
        .applied_effects()
        .await
        .into_iter()
        .map(|effect| (effect.elapsed, effect.kind))
        .collect();
    assert_eq!(
        effects,
        [
            (Duration::ZERO, EffectKind::Cut { input: 3 }),
            (Duration::ZERO, EffectKind::Cut { input: 2 }),
        ]
    );
    assert!(sim.uncharacterised().await.is_empty());
}

/// The baseline document as `bus-inputs-20261208` found its project:
/// Program on input 3, Preview on input 2, and a second mix, numbered 2,
/// with input 1 on its Preview and input 2 on its Program.
fn with_a_second_mix() -> String {
    let main = "<preview>4</preview><active>1</active>";
    let mix = "<mix number=\"2\"><preview>1</preview><active>2</active></mix><audio>";
    assert!(BASELINE_XML.contains(main) && BASELINE_XML.contains("<audio>"));
    BASELINE_XML
        .replacen(main, "<preview>2</preview><active>3</active>", 1)
        .replacen("<audio>", mix, 1)
}

/// `preview-input-mix` and `active-input-mix` in `bus-inputs-20261208`: with
/// `Mix=1`, the mix the document numbers 2, each sent the events of its bus
/// under that number and a TALLY push of the main mix's digits, unchanged.
#[tokio::test]
async fn a_take_on_another_mix_pushes_the_events_of_that_mix() {
    let fixture = with_a_second_mix();
    let (sim, mut stream) = subscribed(&fixture).await;
    let tally = format!("TALLY OK {:0<21}\r\n", "021");
    for (request_line, off, on) in [
        (
            "PreviewInput Input=4&Mix=1",
            "InputPreviewMix2 1 0",
            "InputPreviewMix2 4 1",
        ),
        (
            "ActiveInput Input=4&Mix=1",
            "InputMix2 2 0",
            "InputMix2 4 1",
        ),
    ] {
        let reply = request(&mut stream, &format!("FUNCTION {request_line}")).await;
        assert_eq!(reply, OK, "{request_line}");
        let lines = [
            format!("ACTS OK {off}\r\n"),
            format!("ACTS OK {on}\r\n"),
            tally.clone(),
        ];
        assert_eq!(pushes(&mut stream).await, lines, "{request_line}");
    }
    // Only the buses of that mix moved.
    let before = "<mix number=\"2\"><preview>1</preview><active>2</active></mix>";
    let after = "<mix number=\"2\"><preview>4</preview><active>4</active></mix>";
    let served = sim.xml().await;
    assert_eq!(served, fixture.replace(before, after));
    let kinds: Vec<_> = sim
        .applied_effects()
        .await
        .into_iter()
        .map(|effect| effect.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            EffectKind::MixPreview { mix: 2, input: 4 },
            EffectKind::MixProgram { mix: 2, input: 4 },
        ]
    );

    // `preview-input-mix-number`: `Mix=2` is no mix of this document, and
    // `PreviewInput` for it is acknowledged and ignored. No capture sends
    // `ActiveInput` for such a mix.
    for name in ["PreviewInput", "ActiveInput"] {
        let request_line = format!("FUNCTION {name} Input=5&Mix=2");
        assert_eq!(request(&mut stream, &request_line).await, OK);
        assert!(pushes(&mut stream).await.is_empty(), "{request_line}");
    }
    assert_eq!(sim.xml().await, served);
    assert_eq!(sim.applied_effects().await.len(), 2);
    assert_eq!(
        sim.uncharacterised().await,
        ["ActiveInput for a mix the document does not list"]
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
    sim.operate(OperatorAction::Preview { input: 2 }).await;
    assert_eq!(pushes(&mut stream).await, ["TALLY OK 12\r\n"]);
    assert_eq!(sim.xml().await, XML);
    assert!(sim.applied_effects().await.is_empty());
    assert!(sim.uncharacterised().await.is_empty());

    // `Cut` of the input on Program: nothing, as `CutDirect`.
    sim.operate(OperatorAction::Cut { input: 1 }).await;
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
    sim.operate(OperatorAction::Cut { input: 1 }).await;
    sim.operate(OperatorAction::Preview { input: 1 }).await;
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
        takes.push(Take::Operator(OperatorAction::Preview { input }));
        takes.push(Take::Operator(OperatorAction::Cut { input }));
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

/// What holds up a connection's reply to `XML` while pushes are sent.
#[derive(Clone, Copy, Debug)]
enum HeldUp {
    /// [`SimServer::hold_next_xml_reply`], while another connection sends
    /// the requests; released once they are answered.
    Hold,
    /// A one-second [`Faults::reply_delay`]. It runs on the wall clock, so
    /// the requests' pushes are injected instead, which takes far less time.
    ReplyDelay,
}

/// The lines `PreviewInput` of `input`, 1 or 2, pushes on [`XML`] after a
/// `PreviewInput` of the other: two `InputPreview` events and a TALLY line.
fn preview_pushes(input: u32) -> [String; 3] {
    let other = 3 - input;
    let tally = if input == 1 { "10" } else { "12" };
    [
        format!("ACTS OK InputPreview {other} 0"),
        format!("ACTS OK InputPreview {input} 1"),
        format!("TALLY OK {tally}"),
    ]
}

/// The lines a connection subscribed to TALLY receives before its reply to
/// `XML` and after it, while `held_up` holds that reply up through the pushes
/// of `requests` `PreviewInput` requests alternating between inputs 1 and 2;
/// and what the simulator then lists as uncharacterised.
async fn around_a_held_up_reply(
    held_up: HeldUp,
    requests: u32,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let sim = manual(XML).await;
    let mut subscriber = connect(&sim).await;
    let id = newest(&sim).await;
    assert_eq!(
        request(&mut subscriber, "SUBSCRIBE TALLY").await,
        "SUBSCRIBE OK TALLY Subscribed\r\n"
    );
    assert_eq!(line(&mut subscriber).await, "TALLY OK 12\r\n");
    let delay = Duration::from_secs(1);
    let hold = match held_up {
        HeldUp::Hold => Some(sim.hold_next_xml_reply().await),
        HeldUp::ReplyDelay => {
            sim.update_connection_faults(id, |faults| faults.reply_delay = delay)
                .await;
            None
        }
    };
    let started = Instant::now();
    send(&mut subscriber, "XML").await;
    sim.wait_for_command(|command| command == "XML")
        .await
        .expect("the XML request");

    let inputs = (0..requests).map(|request| 1 + request % 2);
    match hold {
        Some(hold) => {
            let mut sender = connect(&sim).await;
            let lines: String = inputs
                .map(|input| format!("FUNCTION PreviewInput Input={input}\r\n"))
                .collect();
            sender
                .get_mut()
                .write_all(lines.as_bytes())
                .await
                .expect("requests");
            for _ in 0..requests {
                assert_eq!(line(&mut sender).await, OK);
            }
            hold.release();
        }
        None => {
            for push in inputs.flat_map(preview_pushes) {
                sim.inject_event(&push).await;
            }
            assert!(
                started.elapsed() < delay,
                "the pushes are sent while the reply waits"
            );
        }
    }

    let before = before_xml_reply(&mut subscriber).await;
    sim.update_connection_faults(id, |faults| faults.reply_delay = Duration::ZERO)
        .await;
    // A push still to forward arrives before the reply to `VERSION`.
    send(&mut subscriber, "VERSION").await;
    let mut after = Vec::new();
    loop {
        let next = line(&mut subscriber).await;
        if next == "VERSION OK 29.0.0.47\r\n" {
            break;
        }
        after.push(next);
    }
    (before, after, sim.uncharacterised().await)
}

/// The 900 lines that 300 requests push fit in the 1,024 the channel
/// buffers, and every TALLY line precedes the held-up reply. A connection
/// held up through the 1,200 lines of 400 requests misses the first 176, 58
/// of them TALLY lines: the loss is recorded, and the 342 TALLY lines still
/// buffered precede the reply.
async fn pushes_precede_a_held_up_reply_or_are_recorded_as_lost(held_up: HeldUp) {
    for (requests, kept, recorded) in [
        (300, 300, None),
        (400, 342, Some("176 pushes a connection lagged behind")),
    ] {
        let (before, after, uncharacterised) = around_a_held_up_reply(held_up, requests).await;
        let what = format!("{held_up:?} through {requests} requests");
        assert_eq!(before.len(), kept, "{what}");
        assert!(
            before.iter().all(|line| line.starts_with("TALLY OK ")),
            "{what}: {before:?}"
        );
        // The last request put input 2 on Preview.
        assert_eq!(
            before.last().map(String::as_str),
            Some("TALLY OK 12\r\n"),
            "{what}"
        );
        assert!(after.is_empty(), "{what}: {after:?}");
        assert_eq!(uncharacterised, Vec::from_iter(recorded), "{what}");
    }
}

#[tokio::test]
async fn pushes_sent_while_an_xml_reply_is_held_precede_it_or_are_recorded_as_lost() {
    pushes_precede_a_held_up_reply_or_are_recorded_as_lost(HeldUp::Hold).await;
}

#[tokio::test]
async fn pushes_sent_during_a_reply_delay_precede_the_reply_or_are_recorded_as_lost() {
    pushes_precede_a_held_up_reply_or_are_recorded_as_lost(HeldUp::ReplyDelay).await;
}

/// A real-time simulator on [`buses`]`(1, 2)`.
async fn real_time_on_three_inputs() -> SimServer {
    SimServer::builder()
        .xml(buses(1, 2))
        .start()
        .await
        .expect("real-time simulator")
}

/// Write `PreviewInput` and then `CutDirect` of input 3 to `sim` and close
/// the connection without reading anything, so that the reply to
/// `CutDirect` cannot be written.
async fn cut_without_reading_the_reply(sim: &SimServer) {
    let mut stream = TcpStream::connect(sim.local_addr())
        .await
        .expect("connection");
    // Unread bytes make the close reset the connection.
    stream.peek(&mut [0; 1]).await.expect("the banner");
    stream
        .write_all(b"FUNCTION PreviewInput Input=3\r\n")
        .await
        .expect("PreviewInput");
    sim.wait_for_exchange(|row| row.bytes == OK.as_bytes())
        .await
        .expect("the reply to PreviewInput");
    // `CutDirect` is performed once the connection is reset.
    let hold = sim.hold_next_function().await;
    stream
        .write_all(b"FUNCTION CutDirect Input=3\r\n")
        .await
        .expect("CutDirect");
    sim.wait_for_command(|command| command == "FUNCTION CutDirect Input=3")
        .await
        .expect("CutDirect received");
    drop(stream);
    hold.release();
}

/// A FUNCTION whose reply cannot be written still wakes a real-time clock,
/// which applies its cut when it falls due, with no other request.
#[tokio::test]
async fn a_cut_whose_reply_cannot_be_written_applies_when_it_falls_due() {
    let sim = real_time_on_three_inputs().await;
    cut_without_reading_the_reply(&sim).await;
    let cut = sim
        .wait_for_effect(|effect| effect.kind == EffectKind::Cut { input: 3 })
        .await
        .expect("the cut applies");
    assert_eq!(cut.program, Some(3));
}

/// A connection subscribed to TALLY receives the push of that cut without
/// sending anything.
#[tokio::test]
async fn a_subscriber_receives_the_push_of_a_cut_whose_reply_cannot_be_written() {
    let sim = real_time_on_three_inputs().await;
    let mut subscriber = connect(&sim).await;
    assert_eq!(
        request(&mut subscriber, "SUBSCRIBE TALLY").await,
        "SUBSCRIBE OK TALLY Subscribed\r\n"
    );
    assert_eq!(line(&mut subscriber).await, "TALLY OK 120\r\n");
    cut_without_reading_the_reply(&sim).await;
    assert_eq!(line(&mut subscriber).await, "TALLY OK 102\r\n");
    assert_eq!(line(&mut subscriber).await, "TALLY OK 001\r\n");
}

/// With no history kept the switcher works as it does with the full
/// history, but its records are empty and the waits that read them give up
/// after the wait timeout. The exchange hook, `uncharacterised()` and
/// `connection_from` work as before.
#[tokio::test]
async fn with_no_history_the_records_are_empty_and_their_waits_time_out() {
    assert_eq!(History::default(), History::Full);
    let timeout = ms(50);
    let (sender, receiver) = std::sync::mpsc::channel();
    let sim = SimServer::builder()
        .xml(XML)
        .clock(ClockMode::Manual)
        .history(History::None)
        .wait_timeout(timeout)
        .on_exchange(move |row| {
            let _ = sender.send(row.bytes.clone());
        })
        .start()
        .await
        .expect("simulator");
    let mut stream = connect(&sim).await;
    let id = newest(&sim).await;
    let local = stream.get_ref().local_addr().expect("local address");
    assert_eq!(request(&mut stream, "FUNCTION CutDirect Input=2").await, OK);
    assert_eq!(request(&mut stream, "FUNCTION PTZMoveUp").await, OK);
    sim.advance(ms(20)).await;
    assert_eq!(program(&sim).await, Some(2));

    assert!(sim.transcript().await.is_empty());
    assert!(sim.commands().await.is_empty());
    assert!(sim.functions().await.is_empty());
    assert!(sim.applied_effects().await.is_empty());
    let timed_out = Some(WaitError::TimedOut { timeout });
    let started = Instant::now();
    assert_eq!(sim.wait_for_command(|_| true).await.err(), timed_out);
    assert_eq!(sim.wait_for_exchange(|_| true).await.err(), timed_out);
    assert_eq!(sim.wait_for_effect(|_| true).await.err(), timed_out);
    let waited = started.elapsed();
    assert!(
        waited >= timeout * 3 && waited < DEFAULT_WAIT_TIMEOUT,
        "{waited:?}"
    );

    assert_eq!(sim.uncharacterised().await, ["PTZMoveUp"]);
    let rows: Vec<_> = receiver.try_iter().collect();
    assert_eq!(
        rows,
        [
            b"VERSION OK 29.0.0.47\r\n".as_slice(),
            b"FUNCTION CutDirect Input=2\r\n",
            OK.as_bytes(),
            b"FUNCTION PTZMoveUp\r\n",
            OK.as_bytes(),
        ]
    );
    drop(stream);
    sim.wait_for_connection_closed(id)
        .await
        .expect("the client closed");
    assert_eq!(sim.connection_from(local).await, Some(id));
}
