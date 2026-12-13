use grafton_vmix::mcp::SwitcherError;
use serde_json::{Value, json};

use super::{Access, Client, Host, VmixServer, studio, two_studios};

#[test]
fn validate_names_at_construction() {
    assert!(matches!(
        VmixServer::from_switchers(Vec::<(&str, Client)>::new()),
        Err(SwitcherError::Empty)
    ));
    assert!(matches!(
        VmixServer::from_switchers([("A", Client::new()), ("A", Client::new())]),
        Err(SwitcherError::DuplicateName(name)) if name == "A"
    ));
    for name in [
        "",
        "two words",
        "a/b",
        "../a",
        "a+b",
        "%61",
        "#x",
        "-x",
        "a?b",
    ] {
        assert!(matches!(
            VmixServer::from_switchers([(name, Client::new())]),
            Err(SwitcherError::InvalidName(invalid)) if invalid == name
        ));
    }
    VmixServer::from_switchers([("Studio-1", Client::new()), ("2_A", Client::new())]).unwrap();
}

#[tokio::test]
async fn one_configured_name_is_optional_and_cannot_be_overridden() {
    let (sim, client) = studio().await;
    let server = VmixServer::from_switchers([("studio", client)]).unwrap();
    let mut host = Host::connect(server, true);
    for args in [json!({}), json!({"switcher":"studio"})] {
        assert_eq!(
            host.success("vmix_status", args).await["switcher"],
            "studio"
        );
    }
    let result = host
        .call("vmix_preview", json!({"switcher":"main","input":2}))
        .await;
    assert_eq!(result["isError"], true);
    assert!(sim.functions().await.is_empty());
}

#[tokio::test]
async fn all_scoped_tools_require_a_known_switcher_and_schema_examples_are_valid() {
    let (sim, client) = studio().await;
    let server = VmixServer::from_switchers([("main", client), ("backup", Client::new())]).unwrap();
    let mut host = Host::connect(server, true);
    let directory = host.success("vmix_switchers", json!({})).await;
    assert_eq!(
        directory["switchers"][0],
        json!({"name":"backup","connected":false,"connection":null,"version":null})
    );
    assert_eq!(directory["switchers"][1]["name"], "main");
    assert_eq!(directory["switchers"][1]["connected"], true);
    let before = sim.commands().await;
    let tools = host.tools().await;
    assert_eq!(tools.len(), 23);
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        if name == "vmix_switchers" {
            continue;
        }
        let schema = &tool["inputSchema"];
        let validate = jsonschema::validator_for(schema).unwrap();
        let mut args = schema["examples"][0].clone();
        assert!(validate.is_valid(&args), "{name}: {args}");
        assert_eq!(
            schema["properties"]["switcher"]["enum"],
            json!(["backup", "main"])
        );
        args.as_object_mut().unwrap().remove("switcher");
        assert!(!validate.is_valid(&args), "{name}");
        assert_eq!(host.call(name, args.clone()).await["isError"], true);
        for invalid in [
            Value::Null,
            json!(1),
            json!("MAIN"),
            json!("localhost:8099"),
        ] {
            args["switcher"] = invalid;
            assert!(!validate.is_valid(&args), "{name}");
            assert_eq!(
                host.call(name, args.clone()).await["isError"],
                true,
                "{name}"
            );
        }
    }
    let failed = host
        .call("vmix_take", json!({"switcher":"backup","effect":"cut"}))
        .await;
    assert_eq!(failed["structuredContent"]["switcher"], "backup");
    assert_eq!(failed["structuredContent"]["disposition"], "unsent");
    assert_eq!(
        sim.commands().await,
        before,
        "no fallback, even if only main is online"
    );
}

#[tokio::test]
async fn one_peer_can_interleave_two_switchers_without_changing_session_state() {
    let (main, backup, server) = two_studios().await;
    let server = server.guard(|switcher, _, function| {
        if switcher == "main" && function.name() == "Cut" {
            return Err("Main is locked".into());
        }
        Ok(())
    });
    let mut host = Host::initialized(server).await;
    let hold = main.hold_next_function_reply().await;
    let first = host
        .begin(
            "tools/call",
            json!({
                "name":"vmix_preview","arguments":{"switcher":"main","input":2}
            }),
        )
        .await;
    super::subscriptions::saw(&main, "FUNCTION PreviewInput Input=2").await;
    // The main switcher is blocked. Nothing on backup needs to wait.
    let second = host
        .success("vmix_preview", json!({"switcher":"backup","input":3}))
        .await;
    assert_eq!(second["switcher"], "backup");
    assert_eq!(
        host.read("vmix://switchers/backup/status").await["preview"]["number"],
        3
    );
    hold.release();
    let receipt = host.receive("id", json!(first)).await;
    assert_eq!(receipt["result"]["structuredContent"]["switcher"], "main");
    let observed = host
        .success("vmix_wait", json!({"switcher":"main","preview":2}))
        .await;
    assert_eq!(observed["switcher"], "main");
    let denied = host
        .call("vmix_take", json!({"switcher":"main","effect":"cut"}))
        .await;
    assert_eq!(denied["structuredContent"]["disposition"], "unsent");
    host.success("vmix_take", json!({"switcher":"backup","effect":"cut"}))
        .await;
    assert_eq!(main.functions().await, ["PreviewInput Input=2"]);
    assert_eq!(backup.functions().await, ["PreviewInput Input=3", "Cut"]);
}

#[tokio::test]
async fn resources_prompts_and_completion_share_tool_names_and_selection_rules() {
    let (sim, client) = studio().await;
    let server = VmixServer::from_switchers([("main", Client::new()), ("backup", client)]).unwrap();
    let mut host = Host::connect(server.access(Access::ReadOnly), true);
    let list = host.request("resources/list", json!({})).await;
    assert_eq!(list["resources"].as_array().unwrap().len(), 27);
    assert_eq!(
        host.read("vmix://switchers/backup/status").await["program"]["number"],
        1
    );
    let prompts = host.request("prompts/list", json!({})).await;
    for prompt in prompts["prompts"].as_array().unwrap() {
        assert_eq!(prompt["arguments"][0]["name"], "switcher");
        assert_eq!(prompt["arguments"][0]["required"], true);
        let missing = host
            .response("prompts/get", json!({"name":prompt["name"]}))
            .await;
        assert_eq!(missing["error"]["code"], -32602);
    }
    let details = host
        .request(
            "prompts/get",
            json!({
                "name":"vmix_check_input", "arguments":{"input":"2","switcher":"backup"}
            }),
        )
        .await;
    assert_eq!(
        details["messages"][1]["content"]["resource"]["uri"],
        "vmix://switchers/backup/inputs/2"
    );
    for reference in [
        json!({"type":"ref/prompt","name":"vmix_check_input"}),
        json!({"type":"ref/resource","uri":"vmix://switchers/{switcher}/inputs/{input}"}),
    ] {
        let names = host
            .request(
                "completion/complete",
                json!({
                    "ref":reference, "argument":{"name":"switcher","value":"BA"}
                }),
            )
            .await;
        assert_eq!(names["completion"]["values"], json!(["backup"]));
        let mut query = json!({"ref":reference, "argument":{"name":"input","value":""}});
        let before = sim.commands().await;
        let missing = host.request("completion/complete", query.clone()).await;
        assert_eq!(missing["completion"]["values"], json!([]));
        assert_eq!(sim.commands().await, before);
        query["context"] = json!({"arguments":{"switcher":"backup"}});
        let inputs = host.request("completion/complete", query).await;
        assert!(
            !inputs["completion"]["values"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    assert!(sim.functions().await.is_empty());
}
