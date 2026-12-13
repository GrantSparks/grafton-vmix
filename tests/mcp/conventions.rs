//! Cross-tool contracts. These compare related interfaces so a change to
//! one tool cannot silently give a shared concept a different meaning.

use serde_json::{Value, json};

use super::{Access, Client, Host, VmixServer};

#[tokio::test]
async fn common_arguments_and_results_have_common_schemas() {
    let mut host = Host::connect(VmixServer::new(Client::new()), true);
    let tools = host.tools().await;
    let tool = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap();
    let status = tool("vmix_status");
    let switcher = &status["inputSchema"]["properties"]["switcher"];
    let receipt = &tool("vmix_take")["outputSchema"];
    let mut shared = std::collections::BTreeMap::new();
    // Help can explain a tool-specific default. Compare the accepted values.
    let shape = |schema: &Value| {
        let mut properties = schema.as_object().unwrap().clone();
        properties.remove("description");
        properties
    };
    for entry in &tools {
        let name = entry["name"].as_str().unwrap();
        let properties = &entry["inputSchema"]["properties"];
        assert!(properties.is_object(), "{name}");
        if name == "vmix_switchers" {
            assert_eq!(*properties, json!({}));
            continue;
        }
        assert_eq!(&properties["switcher"], switcher, "{name}");
        if entry["annotations"]["readOnlyHint"] == false {
            assert_eq!(&entry["outputSchema"], receipt, "{name}");
        }
        for field in ["input", "mix", "bus", "level", "durationMs", "stinger"] {
            if let Some(schema) = properties.get(field) {
                let shape = shape(schema);
                assert_eq!(
                    shared.entry(field).or_insert_with(|| shape.clone()),
                    &shape,
                    "{name}.{field}"
                );
            }
        }
    }
    let wait = tool("vmix_wait");
    assert_eq!(status["outputSchema"], wait["outputSchema"]);
    let conditions = &wait["inputSchema"]["properties"];
    let overlay = &conditions["overlay"]["properties"];
    assert_eq!(
        tool("vmix_overlay")["inputSchema"]["properties"]["channel"],
        overlay["channel"]
    );
    for target in [
        &conditions["program"],
        &conditions["preview"],
        &overlay["input"],
    ] {
        assert_eq!(shape(target), shared["input"]);
    }
}

#[tokio::test]
async fn changing_access_after_discovery_preserves_the_original_and_its_clones() {
    let server = VmixServer::new(Client::new());
    let mut original = Host::connect(server.clone(), true);
    let all = original.tools().await;
    let prompts = original.request("prompts/list", json!({})).await;
    let restricted = server.clone().access(Access::ReadOnly);
    let mut observer = Host::connect(restricted.clone(), true);
    assert_eq!(observer.tools().await.len(), 7);
    let review = observer.request("prompts/list", json!({})).await;
    assert_eq!(review["prompts"].as_array().unwrap().len(), 2);
    let mut typed = Host::connect(restricted.access(Access::Typed), true);
    assert_eq!(typed.tools().await.len(), all.len() - 1);
    assert_eq!(typed.request("prompts/list", json!({})).await, prompts);
    assert_eq!(Host::connect(server, true).tools().await, all);
    assert_eq!(original.tools().await, all);
    assert_eq!(observer.tools().await.len(), 7);
}

#[cfg(feature = "sim")]
#[tokio::test]
async fn summaries_are_subsets_of_detail_across_buses_lists_and_resource_reads() {
    let (sim, client) = super::studio().await;
    let xml = include_str!("../corpus/29.0.0.47/bus-inputs-20261208/baseline.xml")
        .replace(
            "<overlay number=\"1\" />",
            "<overlay number=\"1\">2</overlay>",
        )
        .replace("</audio>", r#"<busA volume="6.25" muted="False"/></audio>"#);
    sim.replace_document(xml).await.unwrap();
    let mut host = Host::initialized(VmixServer::new(client)).await;
    let status = host.success("vmix_status", json!({})).await;
    let source = &status["preview"];
    assert_eq!(source["number"], 2);
    assert_eq!(status["mixes"][0]["mix"], 2);
    assert_eq!(status["mixes"][0]["program"], *source);
    assert_eq!(status["activeOverlays"][0]["channel"], 1);
    assert_eq!(status["activeOverlays"][0]["input"], *source);
    assert_eq!(
        host.read("vmix://switchers/main/mixes").await,
        status["mixes"]
    );
    assert_eq!(
        host.read("vmix://switchers/main/overlays").await[0],
        status["activeOverlays"][0]
    );
    let page = host
        .success("vmix_inputs", json!({"query":source["key"]}))
        .await;
    assert_eq!(page["inputs"][0], *source);
    let detail = host.success("vmix_input", json!({"input":"preview"})).await;
    let input = &detail["input"];
    for field in ["number", "key", "title", "shortTitle", "kind"] {
        assert_eq!(input[field], source[field]);
    }
    for field in ["muted", "level"] {
        assert_eq!(input["audio"][field], source["audio"][field]);
    }
    assert!(input["positionMs"].is_number() && input["durationMs"].is_number());
    assert_eq!(
        host.read("vmix://switchers/main/inputs/2").await["input"],
        *input
    );
    let audio = host.read("vmix://switchers/main/audio").await;
    assert_eq!(audio["master"]["bus"], "M");
    assert_eq!(audio["master"]["level"], 100.0);
    assert_eq!(audio["buses"][0]["bus"], "A");
    assert_eq!(audio["buses"][0]["level"], 50.0);
    let info = host.read("vmix://switchers/main/connection").await;
    assert!(info["connection"].is_number());
    let directory = host.success("vmix_switchers", json!({})).await;
    for field in ["connected", "connection", "version"] {
        assert_eq!(info[field], directory["switchers"][0][field]);
    }
}

#[cfg(feature = "sim")]
#[tokio::test]
async fn related_controls_accept_the_same_values_and_keep_their_wire_semantics() {
    let (sim, client) = super::studio().await;
    let mut host = Host::initialized(VmixServer::new(client)).await;
    for (tool, args) in [
        (
            "vmix_playback",
            json!({"action":"setSpeed","speed":0.5,"input":3}),
        ),
        ("vmix_replay", json!({"action":"setSpeed","speed":0.5})),
        (
            "vmix_audio",
            json!({"action":"setLevel","level":49.9,"input":2}),
        ),
    ] {
        sim.update_faults(|faults| {
            faults
                .next_raw_replies
                .push_back(b"FUNCTION OK Completed\r\n".to_vec());
        })
        .await;
        let receipt = host.success(tool, args).await;
        assert_eq!(receipt.get("busEffect"), Some(&Value::Null));
    }
    assert_eq!(
        sim.functions().await,
        [
            "SetRate Input=3&Value=0%2E5",
            "ReplaySetSpeed Value=0%2E5",
            "SetVolume Input=2&Value=50"
        ]
    );
}

/// Simulate a client building a form from tools/list. Use only fields the
/// schema marks as required for each action. The guard checks that each
/// form reaches a real Function builder without changing a production.
#[cfg(feature = "sim")]
#[tokio::test]
async fn every_advertised_action_can_be_called_with_its_required_fields() {
    let (sim, client) = super::studio().await;
    let server = VmixServer::new(client).guard(|_, _, _| Err("form checked".into()));
    let mut host = Host::initialized(server).await;
    let samples = json!({
        "input": 2, "mix": 2, "level": 50, "bus": "A", "seconds": 10,
        "kind": "colour", "source": "#123456", "name": "Guest", "stinger": 1,
        "target": "recording", "channel": 1, "positionMs": 250, "speed": 0.5,
        "path": "production.vmix", "beforeSeconds": 10, "event": 1,
        "list": 1, "slot": "output2", "button": 1, "value": "Title"
    });
    for entry in host.tools().await {
        let name = entry["name"].as_str().unwrap();
        let schema = &entry["inputSchema"];
        let validator = jsonschema::validator_for(schema).unwrap();
        for tag in ["action", "effect", "step", "source"] {
            let Some(choices) = schema["properties"][tag]["enum"].as_array() else {
                continue;
            };
            for choice in choices {
                let mut args = json!({(tag):choice});
                let rules = schema["dependentSchemas"][tag]["oneOf"].as_array();
                let branch = rules.and_then(|rules| {
                    rules.iter().find(|rule| {
                        rule["properties"][tag]["enum"]
                            .as_array()
                            .unwrap()
                            .contains(choice)
                    })
                });
                for rule in std::iter::once(schema).chain(branch) {
                    for field in rule["required"]
                        .as_array()
                        .iter()
                        .flat_map(|fields| fields.iter())
                    {
                        let key = field.as_str().unwrap();
                        if key != tag {
                            args[key] = samples
                                .get(key)
                                .unwrap_or_else(|| panic!("sample for {name}.{key}"))
                                .clone();
                        }
                    }
                }
                assert!(validator.is_valid(&args), "{name} {args}");
                let result = host.call(name, args.clone()).await;
                let receipt = &result["structuredContent"];
                assert!(receipt["function"].is_string(), "{name} {args}: {result}");
                assert_eq!(receipt["disposition"], "unsent");
                assert!(
                    receipt["message"]
                        .as_str()
                        .unwrap()
                        .contains("form checked")
                );
            }
        }
    }
    assert!(sim.functions().await.is_empty());
}
