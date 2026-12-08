//! The simulator's clock, console and records through its public API and a
//! loopback client: scheduled console actions, a shared epoch, late
//! observations, faults, connections and the records that tie effects to
//! commands.
// The whole crate is test code, so helpers may unwrap like the tests.
#![cfg(test)]

mod support;

use std::time::{Duration, Instant};

use grafton_vmix::sim::{
    AcceptFaults, AppliedEffect, Banner, ClockMode, DEFAULT_WAIT_TIMEOUT, Direction, EffectKind,
    EffectOrigin, Exchange, ObservationDelay, OperatorAction, ScheduleId, SimConnectionId,
    SimServer,
};
use support::{OK, connect, line, ms, request, send, subscribe_tally, within, xml_query};
use tokio::{io::AsyncBufReadExt, net::TcpStream};

/// Program 1, Preview 2, three inputs: tally digits `120`.
const XML: &str = "<vmix><version>29.0.0.47</version><preset>test</preset><inputs><input key=\"a\" number=\"1\" type=\"NDI\" title=\"A\" shortTitle=\"A\" /><input key=\"b\" number=\"2\" type=\"NDI\" title=\"B\" shortTitle=\"B\" /><input key=\"c\" number=\"3\" type=\"NDI\" title=\"C\" shortTitle=\"C\" /></inputs><overlays><overlay number=\"1\" /></overlays><preview>2</preview><active>1</active><transitions><transition number=\"1\" effect=\"Fade\" duration=\"500\" /></transitions></vmix>\r\n";

async fn start(clock: ClockMode) -> SimServer {
    SimServer::builder()
        .xml(XML)
        .clock(clock)
        .start()
        .await
        .expect("simulator")
}

async fn client(sim: &SimServer) -> support::Client {
    connect(sim.local_addr()).await.expect("connection")
}

#[cfg(feature = "client")]
#[tokio::test]
async fn overlay_out_delivers_the_original_inputs_off_edge() {
    use grafton_vmix::{
        Client, Function,
        client::{Event, Subscription},
        function::OverlayChannel,
    };

    let sim = start(ClockMode::Manual).await;
    let client = Client::builder().build();
    let mut events = client.events();
    client.connect(sim.local_addr()).await.unwrap();
    client.subscribe(Subscription::Activators).await.unwrap();
    let channel = OverlayChannel::One;
    for command in [
        Function::overlay_input_in(channel, 3),
        Function::overlay_input_out(channel),
        Function::overlay_input_in(channel, 2),
    ] {
        assert_eq!(client.function(command).await.unwrap(), "Completed");
    }
    sim.advance(ms(600)).await;

    let mut edges = Vec::new();
    within(async {
        while edges.len() < 2 {
            if let Event::Activator { activator, .. } = events.recv().await.unwrap() {
                edges.push(activator.to_string());
            }
        }
    })
    .await;
    assert_eq!(edges, ["Overlay1 3 1", "Overlay1 3 0"]);
    let state = client.state().await.unwrap();
    assert_eq!(state.overlay(channel).unwrap().input, None);
    assert_eq!(client.pushes(Subscription::Activators), 2);
    assert_eq!(
        sim.uncharacterised().await,
        ["OverlayInput1In while a change of an overlay channel is queued"]
    );
}

/// Program and Preview.
type Buses = (Option<u32>, Option<u32>);

/// Program and Preview before and after `effect`.
fn buses(effect: &AppliedEffect) -> (Buses, Buses) {
    (
        (effect.before_program, effect.before_preview),
        (effect.program, effect.preview),
    )
}

async fn scheduled_actions(sim: &SimServer) -> Vec<(ScheduleId, Duration, OperatorAction)> {
    sim.scheduled()
        .await
        .into_iter()
        .map(|action| (action.schedule.id, action.schedule.offset, action.action))
        .collect()
}

fn scheduled(effect: &AppliedEffect) -> Option<(ScheduleId, Duration)> {
    effect
        .schedule
        .map(|schedule| (schedule.id, schedule.offset))
}

fn follows(effect: &AppliedEffect, id: ScheduleId) -> bool {
    effect.schedule.is_some_and(|schedule| schedule.id == id)
}

/// Report an assertion a loaded host made the test skip. Written to stderr
/// directly, so the test harness shows it even when the test passes.
fn skipped(assertion: &str, scheduled_by: Duration, offset: Duration) {
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "SKIPPED ASSERTION: {assertion}: scheduling finished at {scheduled_by:?}, \
         not before the offset {offset:?}"
    );
}

fn push_times(transcript: &[Exchange], line: &str) -> Vec<Duration> {
    transcript
        .iter()
        .filter(|row| row.direction == Direction::Sent && row.bytes == line.as_bytes())
        .map(|row| row.elapsed)
        .collect()
}

fn received(transcript: &[Exchange]) -> Vec<&Exchange> {
    transcript
        .iter()
        .filter(|row| row.direction == Direction::Received)
        .collect()
}

/// The origin of an effect `command`, a received transcript row, caused.
fn tcp(command: &Exchange) -> EffectOrigin {
    let line = String::from_utf8_lossy(&command.bytes);
    EffectOrigin::Tcp {
        connection: command.connection,
        sequence: command.sequence,
        command: line.trim_end_matches(['\r', '\n']).to_owned(),
    }
}

#[tokio::test]
async fn scheduled_external_cut_between_two_protocol_commands_in_manual_time() {
    within(async {
        let epoch = Instant::now();
        let sim = SimServer::builder()
            .xml(XML)
            .clock(ClockMode::Manual)
            .epoch(epoch)
            .start()
            .await
            .expect("manual simulator");
        assert_eq!(sim.epoch(), epoch);
        let cut = sim.schedule(ms(30), OperatorAction::Cut { input: 3 }).await;
        assert_eq!(
            scheduled_actions(&sim).await,
            [(cut, ms(30), OperatorAction::Cut { input: 3 })]
        );

        let mut host = client(&sim).await;
        assert_eq!(request(&mut host, "FUNCTION CutDirect Input=2").await, OK);
        sim.advance(ms(20)).await;
        // The clock crosses the external cut's offset between the commands.
        sim.advance(ms(40)).await;
        assert!(sim.scheduled().await.is_empty());
        assert_eq!(request(&mut host, "FUNCTION CutDirect Input=1").await, OK);
        sim.advance(ms(20)).await;

        let effects = sim.applied_effects().await;
        let transcript = sim.transcript().await;
        let commands = received(&transcript);
        assert_eq!(commands.len(), 2, "the external cut sends no command");
        assert_eq!(effects.len(), 3, "effects: {effects:#?}");
        assert_eq!(effects[0].origin, tcp(commands[0]));
        assert_eq!(effects[0].elapsed, ms(20));
        assert_eq!(effects[0].kind, EffectKind::Cut { input: 2 });
        assert_eq!(
            (effects[0].before_program, effects[0].program),
            (Some(1), Some(2))
        );
        assert_eq!(effects[0].schedule, None);
        assert_eq!(effects[1].origin, EffectOrigin::Console);
        assert_eq!(scheduled(&effects[1]), Some((cut, ms(30))));
        assert_eq!(effects[1].elapsed, ms(30), "applied on time");
        assert_eq!(
            (effects[1].before_program, effects[1].program),
            (Some(2), Some(3))
        );
        assert_eq!(effects[2].origin, tcp(commands[1]));
        assert_eq!(effects[2].elapsed, ms(80));
        assert_eq!(
            (effects[2].before_program, effects[2].program),
            (Some(3), Some(1))
        );
        assert!(commands[0].sequence < effects[0].sequence);
        assert!(effects[0].sequence < effects[1].sequence);
        assert!(effects[1].sequence < commands[1].sequence);
        assert!(commands[1].sequence < effects[2].sequence);
    })
    .await;
}

#[tokio::test]
async fn scheduled_external_cut_is_performed_by_the_real_time_clock() {
    within(async {
        let epoch = Instant::now();
        let sim = SimServer::builder()
            .xml(XML)
            .clock(ClockMode::RealTime)
            .epoch(epoch)
            .start()
            .await
            .expect("real-time simulator");
        let mut observer = client(&sim).await;
        assert_eq!(subscribe_tally(&mut observer).await, "TALLY OK 120\r\n");
        let mut host = client(&sim).await;

        assert_eq!(request(&mut host, "FUNCTION CutDirect Input=2").await, OK);
        let first = sim
            .wait_for_effect(|effect| effect.program == Some(2))
            .await
            .expect("first cut");
        assert_eq!(line(&mut observer).await, "TALLY OK 010\r\n");

        let offset = epoch.elapsed() + ms(50);
        let id = sim.schedule(offset, OperatorAction::Cut { input: 3 }).await;
        let scheduled_by = epoch.elapsed();
        // Nothing but the simulator's own clock can perform the cut now: the
        // test only reads the subscribed observer.
        assert_eq!(line(&mut observer).await, "TALLY OK 021\r\n");
        let external = sim
            .applied_effects()
            .await
            .into_iter()
            .find(|effect| follows(effect, id))
            .expect("external cut applied");
        assert_eq!(external.origin, EffectOrigin::Console);
        assert_eq!(scheduled(&external), Some((id, offset)));
        assert_eq!(
            (external.before_program, external.program),
            (Some(2), Some(3))
        );
        if scheduled_by < offset {
            assert_eq!(external.elapsed, offset, "applied on time");
        } else {
            skipped(
                "external cut applies exactly at its offset",
                scheduled_by,
                offset,
            );
            assert!(external.elapsed >= offset);
        }

        assert_eq!(request(&mut host, "FUNCTION CutDirect Input=1").await, OK);
        let last = sim
            .wait_for_effect(|effect| effect.program == Some(1))
            .await
            .expect("last cut");
        let transcript = sim.transcript().await;
        let commands = received(&transcript);
        // The observer's subscription, then the host's two commands.
        assert_eq!(commands.len(), 3);
        assert_eq!(first.origin, tcp(commands[1]));
        assert_eq!(last.origin, tcp(commands[2]));
        assert!(commands[1].sequence < first.sequence);
        assert!(first.sequence < external.sequence);
        assert!(external.sequence < commands[2].sequence);
        assert!(commands[2].sequence < last.sequence);
    })
    .await;
}

#[tokio::test]
async fn scheduled_actions_apply_in_offset_order_with_cancellation_and_lateness() {
    within(async {
        let sim = SimServer::builder()
            .xml(XML)
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("manual simulator");
        let late = sim
            .schedule(ms(400), OperatorAction::Cut { input: 3 })
            .await;
        let first = sim
            .schedule(ms(100), OperatorAction::Preview { input: 3 })
            .await;
        let transition = OperatorAction::Transition {
            input: 2,
            duration: ms(200),
        };
        let middle = sim.schedule(ms(150), transition).await;
        let withdrawn = sim
            .schedule(ms(200), OperatorAction::Cut { input: 1 })
            .await;
        assert_eq!(
            scheduled_actions(&sim).await,
            [
                (first, ms(100), OperatorAction::Preview { input: 3 }),
                (middle, ms(150), transition),
                (withdrawn, ms(200), OperatorAction::Cut { input: 1 }),
                (late, ms(400), OperatorAction::Cut { input: 3 }),
            ]
        );
        assert!(sim.cancel(withdrawn).await);
        assert!(!sim.cancel(withdrawn).await, "cancelled only once");

        // One advance crosses every offset; each applies at its own.
        sim.advance(Duration::from_secs(1)).await;
        let effects = sim.applied_effects().await;
        let summary: Vec<_> = effects
            .iter()
            .map(|effect| (effect.elapsed, scheduled(effect), buses(effect)))
            .collect();
        let bus = |program, preview| (Some(program), Some(preview));
        assert_eq!(
            summary,
            [
                (ms(100), Some((first, ms(100))), (bus(1, 2), bus(1, 3))),
                // The transition stages Preview, starts, and completes after
                // its duration: that phase is 200 ms later than its offset.
                (ms(150), Some((middle, ms(150))), (bus(1, 3), bus(1, 2))),
                (ms(150), Some((middle, ms(150))), (bus(1, 2), bus(1, 2))),
                (ms(350), Some((middle, ms(150))), (bus(1, 2), bus(2, 1))),
                (ms(400), Some((late, ms(400))), (bus(2, 1), bus(3, 1))),
            ]
        );
        let kinds: Vec<_> = effects.iter().map(|effect| effect.kind.clone()).collect();
        assert_eq!(
            kinds,
            [
                EffectKind::Preview { input: 3 },
                EffectKind::Preview { input: 2 },
                EffectKind::TransitionStarted { input: 2 },
                EffectKind::TransitionCompleted { input: 2 },
                EffectKind::Cut { input: 3 },
            ]
        );
        assert!(
            effects
                .iter()
                .all(|effect| effect.origin == EffectOrigin::Console)
        );
        assert!(
            effects
                .windows(2)
                .all(|pair| pair[0].sequence < pair[1].sequence)
        );
        assert!(!sim.cancel(first).await, "already performed");
        assert!(sim.scheduled().await.is_empty());

        // An offset that has passed is performed at once, late by the gap.
        let past = sim
            .schedule(ms(500), OperatorAction::Preview { input: 2 })
            .await;
        let effects = sim.applied_effects().await;
        assert_eq!(effects.len(), 6);
        assert_eq!(scheduled(&effects[5]), Some((past, ms(500))));
        assert_eq!(effects[5].elapsed, Duration::from_secs(1));
        assert_eq!(effects[5].preview, Some(2));
        assert!(sim.scheduled().await.is_empty());
        assert!(sim.commands().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn observation_held_until_the_next_function_follows_the_hosts_send() {
    within(async {
        let sim = SimServer::builder()
            .xml(XML)
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("manual simulator");
        let mut observer = client(&sim).await;
        assert_eq!(subscribe_tally(&mut observer).await, "TALLY OK 120\r\n");
        sim.set_observation_delay(ObservationDelay::AfterNextFunction)
            .await;

        sim.operate(OperatorAction::Cut { input: 3 }).await;
        let cut = sim.applied_effects().await[0].clone();
        assert_eq!((cut.before_program, cut.program), (Some(1), Some(3)));
        assert!(sim.xml().await.contains("<active>3</active>"));
        // Queries keep reporting the state before the held cut and do not
        // release it.
        let mut query = client(&sim).await;
        assert_eq!(request(&mut query, "TALLY").await, "TALLY OK 120\r\n");
        assert_eq!(
            request(&mut query, "ACTS Input").await,
            "ACTS OK Input 1 1\r\n"
        );
        assert!(xml_query(&mut query).await.contains("<active>1</active>"));

        // The host's own send is acknowledged before it observes the cut.
        assert_eq!(
            request(&mut observer, "FUNCTION PreviewInput Input=1").await,
            OK
        );
        assert_eq!(line(&mut observer).await, "TALLY OK 021\r\n");
        let transcript = sim.transcript().await;
        let send = transcript
            .iter()
            .find(|row| {
                row.direction == Direction::Received
                    && row.bytes == b"FUNCTION PreviewInput Input=1\r\n"
            })
            .expect("host send");
        let acknowledgment = transcript
            .iter()
            .find(|row| row.direction == Direction::Sent && row.sequence > send.sequence)
            .expect("acknowledgment");
        let push = transcript
            .iter()
            .find(|row| row.direction == Direction::Sent && row.bytes == b"TALLY OK 021\r\n")
            .expect("late push");
        assert_eq!(acknowledgment.bytes, OK.as_bytes());
        assert!(cut.sequence < send.sequence, "applied before the send");
        assert!(acknowledgment.sequence < push.sequence, "observed after it");

        // The host's own Preview change is held in turn behind the cut.
        assert_eq!(request(&mut query, "TALLY").await, "TALLY OK 021\r\n");
        sim.set_observation_delay(ObservationDelay::Immediate).await;
        assert_eq!(line(&mut observer).await, "TALLY OK 201\r\n");
        assert_eq!(request(&mut query, "TALLY").await, "TALLY OK 201\r\n");
    })
    .await;
}

#[tokio::test]
async fn observation_delayed_on_the_manual_clock() {
    within(async {
        let sim = SimServer::builder()
            .xml(XML)
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("manual simulator");
        let mut observer = client(&sim).await;
        assert_eq!(subscribe_tally(&mut observer).await, "TALLY OK 120\r\n");
        sim.set_observation_delay(ObservationDelay::After(ms(100)))
            .await;
        sim.operate(OperatorAction::Cut { input: 3 }).await;

        // A push already sent would precede these replies.
        assert_eq!(
            request(&mut observer, "VERSION").await,
            "VERSION OK 29.0.0.47\r\n"
        );
        assert!(
            xml_query(&mut observer)
                .await
                .contains("<active>1</active>")
        );
        sim.advance(ms(99)).await;
        assert_eq!(
            request(&mut observer, "VERSION").await,
            "VERSION OK 29.0.0.47\r\n"
        );
        sim.advance(ms(1)).await;
        assert_eq!(line(&mut observer).await, "TALLY OK 021\r\n");
        assert!(
            xml_query(&mut observer)
                .await
                .contains("<active>3</active>")
        );

        let effect = sim.applied_effects().await[0].clone();
        assert_eq!(effect.elapsed, Duration::ZERO);
        let transcript = sim.transcript().await;
        let push = transcript
            .iter()
            .find(|row| row.direction == Direction::Sent && row.bytes == b"TALLY OK 021\r\n")
            .expect("late push");
        assert_eq!(push.elapsed, ms(100));
    })
    .await;
}

#[tokio::test]
async fn one_advance_releases_each_held_observation_at_its_own_time() {
    within(async {
        let sim = SimServer::builder()
            .xml(XML)
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("manual simulator");
        let mut observer = client(&sim).await;
        assert_eq!(subscribe_tally(&mut observer).await, "TALLY OK 120\r\n");
        sim.set_observation_delay(ObservationDelay::After(ms(100)))
            .await;
        sim.operate(OperatorAction::Cut { input: 3 }).await;
        sim.advance(ms(30)).await;
        sim.operate(OperatorAction::Preview { input: 1 }).await;
        let cut = sim
            .schedule(ms(600), OperatorAction::Cut { input: 2 })
            .await;

        // A single advance passes every release time and the scheduled cut;
        // the clock stops at each, so each push is sent when it is due.
        sim.advance(Duration::from_secs(1)).await;
        assert_eq!(line(&mut observer).await, "TALLY OK 021\r\n");
        assert_eq!(line(&mut observer).await, "TALLY OK 201\r\n");
        assert_eq!(line(&mut observer).await, "TALLY OK 210\r\n");

        let effects = sim.applied_effects().await;
        let applied: Vec<_> = effects.iter().map(|effect| effect.elapsed).collect();
        assert_eq!(applied, [Duration::ZERO, ms(30), ms(600)]);
        assert_eq!(scheduled(&effects[2]), Some((cut, ms(600))));
        let transcript = sim.transcript().await;
        assert_eq!(push_times(&transcript, "TALLY OK 021\r\n"), [ms(100)]);
        assert_eq!(push_times(&transcript, "TALLY OK 201\r\n"), [ms(130)]);
        assert_eq!(push_times(&transcript, "TALLY OK 210\r\n"), [ms(700)]);
    })
    .await;
}

#[tokio::test]
async fn a_scheduled_push_inside_one_advance_is_sent_at_its_offset() {
    within(async {
        let sim = SimServer::builder()
            .xml(XML)
            .clock(ClockMode::Manual)
            .start()
            .await
            .expect("manual simulator");
        let mut observer = client(&sim).await;
        assert_eq!(subscribe_tally(&mut observer).await, "TALLY OK 120\r\n");
        sim.schedule(ms(40), OperatorAction::Cut { input: 3 }).await;
        sim.advance(ms(500)).await;
        assert_eq!(line(&mut observer).await, "TALLY OK 021\r\n");
        let transcript = sim.transcript().await;
        assert_eq!(push_times(&transcript, "TALLY OK 021\r\n"), [ms(40)]);
    })
    .await;
}

#[tokio::test]
async fn observation_delayed_in_real_time_is_released_by_the_simulator() {
    within(async {
        let sim = SimServer::builder()
            .xml(XML)
            .clock(ClockMode::RealTime)
            .start()
            .await
            .expect("real-time simulator");
        let mut observer = client(&sim).await;
        assert_eq!(subscribe_tally(&mut observer).await, "TALLY OK 120\r\n");
        sim.set_observation_delay(ObservationDelay::After(ms(50)))
            .await;
        sim.operate(OperatorAction::Cut { input: 3 }).await;
        let effect = sim.applied_effects().await[0].clone();

        // The test sends nothing; the simulator's clock releases the push.
        assert_eq!(line(&mut observer).await, "TALLY OK 021\r\n");
        let transcript = sim.transcript().await;
        let push = transcript
            .iter()
            .find(|row| row.direction == Direction::Sent && row.bytes == b"TALLY OK 021\r\n")
            .expect("late push");
        assert!(push.elapsed >= effect.elapsed + ms(50));
    })
    .await;
}

#[tokio::test]
async fn simulators_started_with_one_epoch_share_a_timeline() {
    within(async {
        let epoch = Instant::now();
        let first = SimServer::builder()
            .xml(XML)
            .clock(ClockMode::RealTime)
            .epoch(epoch)
            .start()
            .await
            .expect("first simulator");
        let second = SimServer::builder()
            .xml(XML)
            .clock(ClockMode::RealTime)
            .epoch(epoch)
            .start()
            .await
            .expect("second simulator");
        let before = Instant::now();
        let own = SimServer::builder()
            .xml(XML)
            .clock(ClockMode::RealTime)
            .start()
            .await
            .expect("simulator with its own epoch");
        let after = Instant::now();
        assert_eq!(first.epoch(), epoch);
        assert_eq!(second.epoch(), epoch);
        // Without an epoch the server's start remains its epoch.
        assert!(before <= own.epoch() && own.epoch() <= after);
        let lag = own.epoch().duration_since(epoch);

        let base = epoch.elapsed() + ms(200);
        let a = first
            .schedule(base + ms(40), OperatorAction::Cut { input: 3 })
            .await;
        let b = second
            .schedule(base + ms(20), OperatorAction::Preview { input: 3 })
            .await;
        // The same instant as `base + 60 ms` on the shared epoch.
        let own_offset = (base + ms(60))
            .checked_sub(lag)
            .expect("own epoch precedes the window");
        let c = own
            .schedule(own_offset, OperatorAction::Cut { input: 2 })
            .await;
        let scheduled_by = epoch.elapsed();

        let a = first
            .wait_for_effect(|effect| follows(effect, a))
            .await
            .expect("first server's cut");
        let b = second
            .wait_for_effect(|effect| follows(effect, b))
            .await
            .expect("second server's preview");
        let c = own
            .wait_for_effect(|effect| follows(effect, c))
            .await
            .expect("own server's cut");
        // Records of servers with one epoch compare directly; another epoch
        // converts by the difference between the epochs.
        let mut timeline = [
            (a.elapsed, "first"),
            (b.elapsed, "second"),
            (c.elapsed + lag, "own"),
        ];
        timeline.sort();
        assert!(a.elapsed >= base + ms(40));
        assert!(b.elapsed >= base + ms(20));
        assert!(c.elapsed >= own_offset);
        if scheduled_by < base {
            assert_eq!(timeline.map(|(_, name)| name), ["second", "first", "own"]);
            assert_eq!(
                timeline.map(|(elapsed, _)| elapsed),
                [ms(20), ms(40), ms(60)].map(|step| base + step)
            );
            assert_eq!(c.elapsed, own_offset);
        } else {
            skipped(
                "three servers' scheduled actions apply at their offsets, in shared-timeline order",
                scheduled_by,
                base,
            );
        }
    })
    .await;
}

#[cfg(feature = "serde")]
#[tokio::test]
async fn effects_serialize_with_their_kind_origin_and_schedule() {
    let sim = start(ClockMode::Manual).await;
    let mut host = client(&sim).await;
    assert_eq!(
        request(&mut host, "FUNCTION PreviewInput Input=1").await,
        OK
    );
    let id = sim
        .schedule(Duration::ZERO, OperatorAction::Preview { input: 2 })
        .await;
    let effects = sim.applied_effects().await;
    assert_eq!(effects[1].schedule.map(|schedule| schedule.id), Some(id));
    let json = serde_json::to_value(&effects).expect("serialized effects");
    let mut keys: Vec<_> = json[0]
        .as_object()
        .expect("effect object")
        .keys()
        .cloned()
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "beforePreview",
            "beforeProgram",
            "elapsed",
            "kind",
            "origin",
            "preview",
            "program",
            "schedule",
            "sequence"
        ]
    );
    // Identities and sequences serialize as plain numbers, durations as
    // whole milliseconds, and an effect no schedule produced as null.
    assert_eq!(
        json[0]["origin"],
        serde_json::json!({
            "tcp": {
                "connection": 1,
                "sequence": 2,
                "command": "FUNCTION PreviewInput Input=1"
            }
        })
    );
    assert_eq!(
        json[0]["kind"],
        serde_json::json!({ "preview": { "input": 1 } })
    );
    assert_eq!(json[0]["schedule"], serde_json::Value::Null);
    assert_eq!(json[1]["origin"], serde_json::json!("console"));
    assert_eq!(
        json[1]["schedule"],
        serde_json::json!({ "id": 1, "offset": 0 })
    );
    let back: Vec<AppliedEffect> = serde_json::from_value(json).expect("deserialized effects");
    assert_eq!(back, effects);
}

#[tokio::test]
async fn one_advance_applies_protocol_effects_at_their_due_times() {
    within(async {
        // A fade completes at its duration, even when one advance crosses it.
        let sim = start(ClockMode::Manual).await;
        let mut host = client(&sim).await;
        assert_eq!(
            request(&mut host, "FUNCTION Fade Input=2&Duration=100").await,
            OK
        );
        sim.advance(Duration::from_secs(1)).await;
        let effects: Vec<_> = sim
            .applied_effects()
            .await
            .into_iter()
            .map(|effect| (effect.elapsed, effect.kind))
            .collect();
        assert_eq!(
            effects,
            [
                (Duration::ZERO, EffectKind::TransitionStarted { input: 2 }),
                (ms(100), EffectKind::TransitionCompleted { input: 2 }),
            ]
        );

        // A cut applies at 20 ms and its held push is sent 100 ms later,
        // inside one advance of 500 ms.
        let sim = start(ClockMode::Manual).await;
        let mut observer = client(&sim).await;
        assert_eq!(subscribe_tally(&mut observer).await, "TALLY OK 120\r\n");
        sim.set_observation_delay(ObservationDelay::After(ms(100)))
            .await;
        let mut host = client(&sim).await;
        assert_eq!(request(&mut host, "FUNCTION CutDirect Input=3").await, OK);
        sim.advance(ms(500)).await;
        assert_eq!(line(&mut observer).await, "TALLY OK 021\r\n");
        let cut = sim.applied_effects().await[0].clone();
        assert_eq!(
            (cut.elapsed, cut.kind),
            (ms(20), EffectKind::Cut { input: 3 })
        );
        let transcript = sim.transcript().await;
        assert_eq!(push_times(&transcript, "TALLY OK 021\r\n"), [ms(120)]);
    })
    .await;
}

#[tokio::test]
async fn observation_held_until_the_next_function_in_real_time() {
    within(async {
        let sim = start(ClockMode::RealTime).await;
        let mut observer = client(&sim).await;
        assert_eq!(subscribe_tally(&mut observer).await, "TALLY OK 120\r\n");
        sim.set_observation_delay(ObservationDelay::AfterNextFunction)
            .await;
        sim.operate(OperatorAction::Cut { input: 3 }).await;
        // Time passes, but only a FUNCTION releases the cut.
        tokio::time::sleep(ms(50)).await;
        let mut query = client(&sim).await;
        assert_eq!(request(&mut query, "TALLY").await, "TALLY OK 120\r\n");

        let mut host = client(&sim).await;
        assert_eq!(
            request(&mut host, "FUNCTION PreviewInput Input=2").await,
            OK
        );
        assert_eq!(line(&mut observer).await, "TALLY OK 021\r\n");
        let reply = sim
            .wait_for_exchange(|row| row.direction == Direction::Sent && row.bytes == OK.as_bytes())
            .await
            .expect("acknowledgment");
        let push = sim
            .wait_for_exchange(|row| row.bytes == b"TALLY OK 021\r\n")
            .await
            .expect("released push");
        assert!(reply.sequence < push.sequence);
        assert!(reply.elapsed <= push.elapsed);
    })
    .await;
}

#[tokio::test]
async fn connections_are_identified_in_accept_order_and_carry_their_own_faults() {
    within(async {
        let sim = start(ClockMode::Manual).await;
        let mut first = client(&sim).await;
        let mut second = client(&sim).await;
        let ids = sim.connections().await;
        assert_eq!(ids.iter().map(|id| id.get()).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(ids[1].to_string(), "2");
        assert!(ids[0] < ids[1]);

        assert!(
            sim.update_connection_faults(ids[1], |faults| {
                faults.next_function_error = Some("Second only".into());
            })
            .await
        );
        let preview = "FUNCTION PreviewInput Input=3";
        assert_eq!(request(&mut first, preview).await, OK);
        assert_eq!(
            request(&mut second, preview).await,
            "FUNCTION ER Second only\r\n"
        );
        // The first request left input 3 on Preview, so this one names an
        // input off it and takes effect.
        assert_eq!(
            request(&mut second, "FUNCTION PreviewInput Input=2").await,
            OK
        );

        // Each row and effect names its connection, and the sequence orders
        // them all.
        let transcript = sim.transcript().await;
        let commands = received(&transcript);
        let connections: Vec<SimConnectionId> = commands.iter().map(|row| row.connection).collect();
        assert_eq!(connections, [ids[0], ids[1], ids[1]]);
        assert!(
            transcript
                .windows(2)
                .all(|pair| pair[0].sequence < pair[1].sequence)
        );
        assert_eq!(transcript[0].sequence.get(), 1);
        let effects = sim.applied_effects().await;
        assert_eq!(effects.len(), 2);
        assert_eq!(effects[0].origin, tcp(commands[0]));
        assert_eq!(effects[1].origin, tcp(commands[2]));

        drop(first);
        sim.wait_for_connection_closed(ids[0])
            .await
            .expect("first closed");
        assert_eq!(sim.connections().await, [ids[1]]);
    })
    .await;
}

#[tokio::test]
async fn accept_faults_replace_omit_or_refuse_the_banner() {
    within(async {
        let sim = start(ClockMode::Manual).await;
        let open = |sim: &SimServer| TcpStream::connect(sim.local_addr());
        sim.update_accept_faults(|faults| faults.banner = Banner::Custom(b"HELLO\r\n".to_vec()))
            .await;
        let mut replaced = tokio::io::BufReader::new(open(&sim).await.expect("connect"));
        assert_eq!(line(&mut replaced).await, "HELLO\r\n");

        sim.update_accept_faults(|faults| faults.banner = Banner::Omitted)
            .await;
        let mut silent = tokio::io::BufReader::new(open(&sim).await.expect("connect"));
        assert_eq!(
            request(&mut silent, "VERSION").await,
            "VERSION OK 29.0.0.47\r\n",
            "the first line is the reply, not a banner"
        );

        sim.update_accept_faults(|faults| faults.close_on_accept = true)
            .await;
        let mut refused = tokio::io::BufReader::new(open(&sim).await.expect("connect"));
        let mut rest = String::new();
        assert_eq!(refused.read_line(&mut rest).await.expect("end of file"), 0);

        // Connections accepted afterwards are served normally again, and the
        // connection accepted before the change keeps working.
        sim.update_accept_faults(|faults| *faults = AcceptFaults::default())
            .await;
        let mut normal = client(&sim).await;
        assert_eq!(request(&mut normal, "TALLY").await, "TALLY OK 120\r\n");
        assert_eq!(request(&mut replaced, "TALLY").await, "TALLY OK 120\r\n");
    })
    .await;
}

#[tokio::test]
async fn a_held_function_and_its_effect_wait_for_its_release() {
    within(async {
        let sim = start(ClockMode::Manual).await;
        let mut host = client(&sim).await;
        let hold = sim.hold_next_function().await;
        send(&mut host, "FUNCTION PreviewInput Input=3").await;
        sim.wait_for_command(|command| command.starts_with("FUNCTION"))
            .await
            .expect("received");
        let early = tokio::time::timeout(ms(50), line(&mut host)).await;
        assert!(early.is_err(), "no reply while held");
        assert!(sim.applied_effects().await.is_empty(), "nor an effect");
        hold.release();
        assert_eq!(line(&mut host).await, OK);
        let effect = sim
            .wait_for_effect(|effect| effect.preview == Some(3))
            .await
            .expect("applied after the release");
        assert_eq!(effect.kind, EffectKind::Preview { input: 3 });
    })
    .await;
}

#[tokio::test]
async fn a_held_reply_follows_the_effect_and_its_push() {
    within(async {
        let sim = start(ClockMode::Manual).await;
        let mut host = client(&sim).await;
        assert_eq!(subscribe_tally(&mut host).await, "TALLY OK 120\r\n");
        let replies = |transcript: &[Exchange]| {
            transcript
                .iter()
                .filter(|row| row.direction == Direction::Sent && row.bytes == OK.as_bytes())
                .count()
        };

        // Holding the whole function holds its effect too.
        let hold = sim.hold_next_function().await;
        send(&mut host, "FUNCTION PreviewInput Input=3").await;
        sim.wait_for_command(|command| command == "FUNCTION PreviewInput Input=3")
            .await
            .expect("received");
        assert!(sim.applied_effects().await.is_empty(), "no effect yet");
        hold.release();
        assert_eq!(line(&mut host).await, OK);
        assert_eq!(line(&mut host).await, "TALLY OK 102\r\n");

        // Holding only the reply: the effect applies, and its push reaches
        // the host, before the reply.
        let hold = sim.hold_next_function_reply().await;
        send(&mut host, "FUNCTION PreviewInput Input=2").await;
        let effect = sim
            .wait_for_effect(|effect| effect.preview == Some(2))
            .await
            .expect("applied while the reply is held");
        assert_eq!(line(&mut host).await, "TALLY OK 120\r\n");
        assert_eq!(replies(&sim.transcript().await), 1, "the reply is held");
        hold.release();
        assert_eq!(line(&mut host).await, OK);

        let transcript = sim.transcript().await;
        assert_eq!(replies(&transcript), 2);
        let reply = transcript
            .iter()
            .rfind(|row| row.bytes == OK.as_bytes())
            .expect("the released reply");
        assert!(effect.sequence < reply.sequence);
        assert_eq!(effect.elapsed, Duration::ZERO);
        let commands = received(&transcript);
        assert_eq!(effect.origin, tcp(commands[2]));
    })
    .await;
}

#[tokio::test]
async fn the_builder_binds_the_address_it_is_given() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = taken.local_addr().expect("address");
    let error = SimServer::builder()
        .bind(address)
        .start()
        .await
        .expect_err("the port is taken");
    assert!(
        matches!(error, grafton_vmix::sim::StartError::Listen(source) if source.kind() == std::io::ErrorKind::AddrInUse)
    );
    drop(taken);
    let sim = SimServer::builder()
        .bind(address)
        .start()
        .await
        .expect("the port is free again");
    assert_eq!(sim.local_addr(), address);
    assert_eq!(DEFAULT_WAIT_TIMEOUT, Duration::from_secs(5));
}
