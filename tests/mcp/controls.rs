use grafton_vmix::Function;
use serde_json::json;

use super::{Host, VmixServer, studio};

#[tokio::test]
async fn every_listed_example_runs_and_returns_the_promised_json() {
    let (sim, client) = studio().await;
    client.function(Function::active_input(3)).await.unwrap();
    let mut host = Host::initialized(VmixServer::new(client)).await;

    // Use wire acknowledgements for examples that would otherwise need
    // media, configured devices, replay or a preset. Check every wire line.
    for tool in host.tools().await {
        let name = tool["name"].as_str().unwrap();
        let write = tool["annotations"]["readOnlyHint"] == false;
        if write {
            sim.update_faults(|faults| {
                faults
                    .next_raw_replies
                    .push_back(b"FUNCTION OK Completed\r\n".to_vec());
            })
            .await;
        }
        let args = &tool["inputSchema"]["examples"][0];
        let data = host.success(name, args.clone()).await;
        let schema = &tool["outputSchema"];
        let validator = jsonschema::validator_for(schema).unwrap();
        if let Some(error) = validator.iter_errors(&data).next() {
            panic!("{name}: {error} at {}", error.instance_path());
        }
        if write {
            assert_eq!(data["disposition"], "acknowledged", "{name}");
        }
    }
    assert_eq!(
        &sim.functions().await[1..],
        [
            "SetVolumeFade Input=2&Value=65%2C250",
            "SetMasterVolume Value=80",
            "SetCountdown Input=3&Value=00%3A01%3A00",
            "SetText Input=3&Value=A%20%2B%20B",
            "AddInput Value=Colour%7C%23173E5A",
            "StopStreaming Value=1",
            "OverlayInput1In Input=3",
            "SetPosition Input=2&Value=1500",
            "SavePreset Value=C%3A%5CShow%5Cbackup%2Evmix",
            "PreviewInput Input=2",
            "PTZMoveToVirtualInputPosition Input=6",
            "ReplayMarkInOut Value=10",
            "SetOutput2 Value=Input&Input=3",
            "SnapshotInput Input=2&Value=C%3A%5CShow%5Cstill%2Epng",
            "Fade Input=3&Duration=500",
            "SetText Input=3&SelectedName=Headline%2EText&Value=Welcome",
        ]
    );
}

#[tokio::test]
async fn find_preview_take_and_observe_a_delayed_transition() {
    let (sim, client) = studio().await;
    let mut host = Host::initialized(VmixServer::new(client)).await;
    let first = host
        .success("vmix_inputs", json!({"query":"cAmErA","limit":1}))
        .await;
    assert_eq!(first["nextOffset"], 1);
    let second = host
        .success(
            "vmix_inputs",
            json!({"query":"Camera","offset":1,"limit":1}),
        )
        .await;
    assert_eq!(second["total"], first["total"]);
    let input = &second["inputs"][0];
    assert_eq!(input["number"], 2);
    let receipt = host
        .success("vmix_preview", json!({"input":input["key"]}))
        .await;
    assert_eq!(receipt["busEffect"], "preview");
    let detail = host.success("vmix_input", json!({"input":"preview"})).await;
    assert_eq!(detail["input"]["key"], input["key"]);
    let receipt = host.success("vmix_take", json!({"effect":"cut"})).await;
    assert_eq!(receipt["busEffect"], "transition");
    let taken = host
        .success("vmix_wait", json!({"program":input["title"],"preview":1}))
        .await;
    assert_eq!(taken["program"], *input);

    host.success(
        "vmix_take",
        json!({"effect":"fade","durationMs":200,"input":3}),
    )
    .await;
    let faded = host
        .success(
            "vmix_wait",
            json!({"program":3,"preview":2,"recording":false}),
        )
        .await;
    assert_eq!(faded["program"]["number"], 3);
    let tally = host.success("vmix_tally", json!({})).await;
    assert_eq!(tally["onAir"], json!([3]));
    assert_eq!(tally["preview"], json!([2]));
    assert_eq!(sim.functions().await.len(), 3);
}

#[tokio::test]
async fn levels_are_fader_positions_and_waits_report_the_last_observation() {
    let (_sim, client) = studio().await;
    let mut host = Host::initialized(VmixServer::new(client)).await;
    host.success(
        "vmix_audio",
        json!({"action":"setLevel","level":49.9,"input":2}),
    )
    .await;
    let detail = host.success("vmix_input", json!({"input":2})).await;
    assert_eq!(detail["input"]["audio"]["amplitude"], 6.25);
    assert_eq!(detail["input"]["audio"]["level"], 50.0);
    host.success(
        "vmix_bus",
        json!({"action":"setLevel","bus":"M","level":detail["input"]["audio"]["level"]}),
    )
    .await;
    let mixer = host.read("vmix://switchers/main/audio").await;
    assert_eq!(mixer["master"]["level"], 50.0);
    let timeout = host
        .call("vmix_wait", json!({"program":999,"timeoutMs":250}))
        .await;
    assert_eq!(timeout["isError"], true);
    let message = timeout["content"][0]["text"].as_str().unwrap();
    assert!(message.contains("Last switcher status"), "{message}");
    assert!(message.contains("program"));
}

#[tokio::test]
async fn selectors_and_shortcuts_preserve_data_and_wire_numbering() {
    let (sim, client) = studio().await;
    let mut host = Host::initialized(VmixServer::new(client)).await;
    for (name, args) in [
        ("vmix_preview", json!({"mix":2,"input":4})),
        ("vmix_audio", json!({"input":"program","action":"mute"})),
        (
            "vmix_title",
            json!({"action":"setText","input":"preview","field":0,"value":"Café + A&B\r\n=100%"}),
        ),
        (
            "vmix_function",
            json!({"name":"FutureShortcut","params":[
            {"key":"Z","value":"a=b&c"},{"key":"A","value":"+"},{"key":"Z","value":"λ"}]}),
        ),
    ] {
        sim.update_faults(|f| {
            f.next_raw_replies
                .push_back(b"FUNCTION OK Completed\r\n".to_vec())
        })
        .await;
        host.success(name, args).await;
    }
    assert_eq!(
        sim.functions().await,
        [
            "PreviewInput Input=4&Mix=1",
            "AudioOff Input=%2D1",
            "SetText Input=0&SelectedIndex=0&Value=Caf%C3%A9%20%2B%20A%26B%0D%0A%3D100%25",
            "FutureShortcut Z=a%3Db%26c&A=%2B&Z=%CE%BB",
        ]
    );
}

#[tokio::test]
async fn invalid_calls_are_actionable_and_send_nothing() {
    let (sim, client) = studio().await;
    let mut host = Host::initialized(VmixServer::new(client)).await;
    let tools = host.tools().await;
    let before = sim.commands().await;
    for (name, args) in [
        ("vmix_status", json!({"endpoint":"elsewhere"})),
        ("vmix_inputs", json!({"limit":0})),
        ("vmix_input", json!({"input":0})),
        (
            "vmix_query",
            json!({"section":"xmlText","path":"vmix/active\r\nFUNCTION Cut"}),
        ),
        (
            "vmix_query",
            json!({"section":"activator","name":"Input 1"}),
        ),
        ("vmix_query", json!({"section":"audio","path":"ignored"})),
        ("vmix_wait", json!({})),
        ("vmix_wait", json!({"timeoutMs":30001,"recording":true})),
        ("vmix_preview", json!({"input":1,"step":"next"})),
        ("vmix_preview", json!({"input":3,"mix":61})),
        ("vmix_take", json!({"effect":"button","button":1,"input":1})),
        ("vmix_take", json!({"effect":"cut","durationMs":250})),
        ("vmix_take", json!({"effect":"cut","input":null})),
        ("vmix_wait", json!({"overlay":{"channel":1,"input":null}})),
        ("vmix_preview", json!({"input":2,"mix":null})),
        ("vmix_inputs", json!({"limit":null})),
        ("vmix_take", json!({"effect":"cutDirect"})),
        ("vmix_take", json!({"effect":"toggleFadeToBlack","input":3})),
        ("vmix_overlay", json!({"action":"allOff","channel":1})),
        ("vmix_audio", json!({"action":"route","input":1})),
        (
            "vmix_bus",
            json!({"action":"setHeadphonesLevel","level":101}),
        ),
        ("vmix_replay", json!({"action":"deleteSelected","event":1})),
        ("vmix_take", json!({"effect":"stinger","stinger":0})),
        (
            "vmix_overlay",
            json!({"action":"show","channel":9,"input":1}),
        ),
        (
            "vmix_audio",
            json!({"action":"setLevel","level":101,"input":1}),
        ),
        (
            "vmix_bus",
            json!({"action":"setLevel","level":50,"durationMs":250,"bus":"M"}),
        ),
        (
            "vmix_playback",
            json!({"action":"seek","speed":1.0,"input":3}),
        ),
        (
            "vmix_title",
            json!({"action":"setText","input":3,"field":"","value":"bad"}),
        ),
        (
            "vmix_countdown",
            json!({"action":"set","seconds":-1,"input":2}),
        ),
        (
            "vmix_manage_input",
            json!({"action":"remove","input":2,"name":"ignored"}),
        ),
        (
            "vmix_output",
            json!({"action":"start","target":"streaming","stream":0}),
        ),
        (
            "vmix_route_output",
            json!({"slot":"output2","source":"program","input":3}),
        ),
        ("vmix_snapshot", json!({"path":" "})),
        ("vmix_preset", json!({"action":"open","path":""})),
        ("vmix_ptz", json!({"input":"-1"})),
        ("vmix_replay", json!({"action":"copyLast","list":20})),
        ("vmix_function", json!({"name":"Cut\r\nFUNCTION Fade"})),
        ("vmix_function", json!({"name":"Cut?Input=2"})),
        ("vmix_function", json!({"name":"Cut","params":{"":"bad"}})),
    ] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        let schema = &tool["inputSchema"];
        assert!(
            !jsonschema::is_valid(schema, &args),
            "{name} schema accepted {args}: {schema}"
        );
        let error = host.call(name, args.clone()).await;
        assert_eq!(error["isError"], true, "{name} {args} returned {error}");
        assert!(!error["content"][0]["text"].as_str().unwrap().is_empty());
    }
    assert_eq!(sim.commands().await, before);
}

#[tokio::test]
async fn guard_refusal_rejection_and_unknown_delivery_are_distinct_and_never_retried() {
    let (sim, client) = studio().await;
    let connection = client.connection().unwrap().connection;
    let server = VmixServer::new(client).guard(move |name, id, function| {
        assert_eq!(name, "main");
        assert_eq!(id, connection);
        if function.name() == "Cut" {
            Err("Cuts are locked.".into())
        } else {
            Ok(())
        }
    });
    let mut host = Host::initialized(server).await;
    for (tool, args) in [
        ("vmix_function", json!({"name":"Cut"})),
        ("vmix_take", json!({"effect":"cut"})),
    ] {
        let error = host.call(tool, args).await;
        assert_eq!(error["structuredContent"]["disposition"], "unsent");
        assert!(
            error["structuredContent"]["message"]
                .as_str()
                .unwrap()
                .contains("locked")
        );
    }
    assert!(sim.functions().await.is_empty());
    sim.update_faults(|f| f.next_function_error = Some("Invalid Parameters.".into()))
        .await;
    let rejected = host.call("vmix_preview", json!({"input":2})).await;
    assert_eq!(rejected["isError"], true);
    assert_eq!(rejected["structuredContent"]["disposition"], "rejected");
    sim.update_faults(|f| f.drop_next_function_reply = true)
        .await;
    let unknown = host.call("vmix_preview", json!({"input":3})).await;
    assert_eq!(unknown["isError"], true);
    assert_eq!(
        unknown["structuredContent"]["disposition"],
        "outcomeUnknown"
    );
    assert_eq!(
        sim.functions().await,
        ["PreviewInput Input=2", "PreviewInput Input=3"]
    );
}

#[tokio::test]
async fn independent_peers_share_the_queue_and_receive_only_their_own_reply() {
    let (sim, client) = studio().await;
    let server = VmixServer::new(client.clone());
    let connection = client.connection().unwrap();
    let mut first = Host::initialized(server.clone()).await;
    let mut second = Host::initialized(server).await;
    let hold = sim.hold_next_function_reply().await;
    let start = first
        .begin(
            "tools/call",
            json!({
                "name":"vmix_preview","arguments":{"input":2}
            }),
        )
        .await;
    super::subscriptions::saw(&sim, "FUNCTION PreviewInput Input=2").await;
    let take = second
        .begin(
            "tools/call",
            json!({
                "name":"vmix_take","arguments":{"effect":"cut","input":3}
            }),
        )
        .await;
    // Even an identical JSON-RPC ID belongs to a different peer. Discovery
    // is still available while the shared vMix command queue is blocked.
    assert_eq!(start, take);
    second.request("prompts/list", json!({})).await;
    assert_eq!(sim.functions().await, ["PreviewInput Input=2"]);
    hold.release();
    let (a, b) = tokio::join!(
        first.receive("id", json!(start)),
        second.receive("id", json!(take))
    );
    assert_eq!(a["result"]["structuredContent"]["function"], "PreviewInput");
    assert_eq!(b["result"]["structuredContent"]["function"], "Cut");
    assert_eq!(
        sim.functions().await,
        ["PreviewInput Input=2", "Cut Input=3"]
    );
    drop(first);
    let status = second.success("vmix_wait", json!({"program":3})).await;
    assert_eq!(status["program"]["number"], 3);
    assert_eq!(client.connection().unwrap(), connection);
}
