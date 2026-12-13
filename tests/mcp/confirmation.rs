use serde_json::{Value, json};

use super::{Host, VmixServer, studio};

const TOOL: &str = "vmix_preview";

fn form() -> Value {
    json!({"elicitation":{"form":{}}})
}

fn accept() -> Value {
    json!({"action":"accept","content":{"confirm":true}})
}

fn check_question(question: &Value) {
    assert_eq!(question["method"], "elicitation/create");
    let params = &question["params"];
    assert_eq!(params["mode"], "form");
    let text = params["message"].as_str().unwrap();
    assert!(text.contains("main") && text.contains("PreviewInput") && text.contains('2'));
    let schema = &params["requestedSchema"];
    assert_eq!(schema["required"], json!(["confirm"]));
    assert_eq!(schema["properties"]["confirm"]["default"], false);
}

fn unsent(result: &Value) {
    assert_eq!(result["isError"], true, "{result}");
    assert_eq!(result["structuredContent"]["disposition"], "unsent");
}

#[tokio::test]
async fn confirmation_requires_form_support_and_only_applies_to_valid_writes() {
    let (sim, client) = studio().await;
    let server = VmixServer::new(client).require_confirmation(true);
    for modern in [false, true] {
        for capabilities in [json!({}), json!({"elicitation":{"url":{}}})] {
            let mut host = Host::with_capabilities(server.clone(), modern, capabilities).await;
            host.success("vmix_status", json!({})).await;
            unsent(&host.call(TOOL, json!({"input":2})).await);
            unsent(&host.call("vmix_function", json!({"name":"Cut"})).await);
        }
        let mut host = Host::with_capabilities(server.clone(), modern, form()).await;
        unsent(&host.call(TOOL, json!({"input":0})).await);
    }
    assert!(sim.functions().await.is_empty());
}

#[tokio::test]
async fn legacy_elicitation_waits_outside_the_queue_and_needs_an_explicit_yes() {
    let (sim, client) = studio().await;
    let server = VmixServer::new(client).require_confirmation(true);
    let mut reader = Host::connect(server.clone(), true);
    let mut host = Host::with_capabilities(server, false, json!({"elicitation":{}})).await;
    for response in [
        json!({"action":"decline"}),
        json!({"action":"cancel"}),
        json!({"action":"accept","content":{"confirm":false}}),
        accept(),
    ] {
        let request = host
            .begin("tools/call", json!({"name":TOOL,"arguments":{"input":2}}))
            .await;
        let question = host.receive("method", json!("elicitation/create")).await;
        check_question(&question);
        reader.success("vmix_status", json!({})).await;
        assert!(sim.functions().await.is_empty());
        host.send(json!({"jsonrpc":"2.0","id":question["id"],"result":response}))
            .await;
        let reply = host.receive("id", json!(request)).await;
        let result = &reply["result"];
        if response == accept() {
            assert_eq!(result["structuredContent"]["disposition"], "acknowledged");
        } else {
            unsent(result);
        }
    }
    assert_eq!(sim.functions().await, ["PreviewInput Input=2"]);
}

async fn ask(host: &mut Host) -> Value {
    let args = json!({"input":2,"switcher":"main"});
    let step = host.call(TOOL, args.clone()).await;
    assert_eq!(step["resultType"], "input_required", "{step}");
    check_question(&step["inputRequests"]["confirm"]);
    assert!(step["requestState"].is_string());
    json!({
        "name":TOOL, "arguments":args, "requestState":step["requestState"],
        "inputResponses":{"confirm":accept()}
    })
}

#[tokio::test]
async fn modern_confirmation_is_single_use_and_bound_to_command_switcher_and_connection() {
    let (main, client) = studio().await;
    let (backup, other) = studio().await;
    let server = VmixServer::from_switchers([("main", client.clone()), ("backup", other)])
        .unwrap()
        .require_confirmation(true);
    let mut host = Host::with_capabilities(server.clone(), true, form()).await;
    let mut changed = ask(&mut host).await;
    changed["arguments"]["input"] = json!(3);
    unsent(&host.request("tools/call", changed).await);
    let mut redirected = ask(&mut host).await;
    redirected["arguments"]["switcher"] = json!("backup");
    unsent(&host.request("tools/call", redirected).await);
    for response in [
        json!({"action":"decline"}),
        json!({"action":"accept"}),
        json!({"action":"cancel"}),
        json!({"action":"accept","content":{"confirm":"true"}}),
    ] {
        let mut retry = ask(&mut host).await;
        retry["inputResponses"]["confirm"] = response;
        unsent(&host.request("tools/call", retry).await);
    }
    let stale = ask(&mut host).await;
    client.disconnect().await;
    client.connect(main.local_addr()).await.unwrap();
    unsent(&host.request("tools/call", stale).await);
    assert!(main.functions().await.is_empty() && backup.functions().await.is_empty());

    let retry = ask(&mut host).await;
    let reply = host.request("tools/call", retry.clone()).await;
    assert_eq!(reply["structuredContent"]["disposition"], "acknowledged");
    unsent(&host.request("tools/call", retry).await);
    assert_eq!(main.functions().await, ["PreviewInput Input=2"]);

    let mut locked =
        Host::with_capabilities(server.guard(|_, _, _| Err("Locked".into())), true, form()).await;
    let retry = ask(&mut locked).await;
    unsent(&locked.request("tools/call", retry).await);
    assert_eq!(main.functions().await.len(), 1);
}
