use grafton_vmix::{Client, sim::SimServer};
use serde_json::{Value, json};

use super::{Access, Host, VmixServer, studio};

impl Host {
    pub(super) async fn read(&mut self, uri: &str) -> Value {
        let result = self.request("resources/read", json!({"uri":uri})).await;
        let item = &result["contents"][0];
        assert_eq!(item["uri"], uri);
        let text = item["text"].as_str().unwrap();
        match item["mimeType"].as_str().unwrap() {
            "application/json" => serde_json::from_str(text).unwrap(),
            "text/plain" | "application/xml" => json!(text),
            mime => panic!("unexpected resource type {mime}"),
        }
    }
}

#[tokio::test]
async fn resources_and_queries_agree_and_template_arguments_decode_once() {
    let (sim, client) = studio().await;
    let mut host = Host::connect(VmixServer::new(client).access(Access::ReadOnly), true);
    let list = host.request("resources/list", json!({})).await;
    let resources = list["resources"].as_array().unwrap();
    assert_eq!(resources.len(), 14);
    for entry in resources {
        let uri = entry["uri"].as_str().unwrap();
        if uri == "vmix://switchers" {
            assert_eq!(
                host.read(uri).await,
                host.success("vmix_switchers", json!({})).await
            );
            continue;
        }
        let section = uri.strip_prefix("vmix://switchers/main/").unwrap();
        let data = host.read(uri).await;
        let tool = host.success("vmix_query", json!({"section":section})).await;
        assert_eq!(data, tool["value"], "{uri}");
    }
    let result = host
        .request(
            "resources/read",
            json!({"uri":"vmix://switchers/main/status"}),
        )
        .await;
    assert_eq!(result["cacheScope"], "private");
    assert_eq!(result["ttlMs"], 0);

    let templates = host.request("resources/templates/list", json!({})).await;
    assert_eq!(templates["resourceTemplates"].as_array().unwrap().len(), 3);
    let input = host.read("vmix://switchers/main/inputs/1").await;
    assert_eq!(
        host.read("vmix://switchers/main/inputs/NDI%20Camera1%20%28Chan%201%29")
            .await,
        input
    );
    assert_eq!(
        host.read("vmix://switchers/main/inputs/program").await,
        input
    );
    assert_eq!(
        host.read("vmix://switchers/main/xmltext/vmix%2Factive")
            .await,
        "1"
    );
    assert_eq!(
        host.read("vmix://switchers/main/activators/InputPreview")
            .await["name"],
        "InputPreview"
    );
    for uri in [
        "vmix://switchers/main/inputs/9999",
        "vmix://switchers/main/inputs/",
        "vmix://switchers/main/inputs/%xy",
        "vmix://switchers/main/inputs/%FF",
        "vmix://switchers/main/inputs/NDI%2520Camera1%20%28Chan%201%29",
        "vmix://switchers/main/activators/two%20words",
        "vmix://switchers/main/xmltext/vmix/active",
        "vmix://switchers/main/xmltext/path%0D%0A",
        "file:///unknown",
    ] {
        let response = host.response("resources/read", json!({"uri":uri})).await;
        assert_eq!(response["error"]["code"], -32602, "{uri}: {response}");
    }
    assert!(sim.functions().await.is_empty());
}

#[tokio::test]
async fn workflows_use_one_live_snapshot_and_never_send_functions() {
    let (sim, client) = studio().await;
    let mut host = Host::initialized(VmixServer::new(client)).await;
    let before = sim.commands().await.len();
    let prompt = host
        .request(
            "prompts/get",
            json!({
                "name":"vmix_prepare_take", "arguments":{"input":"2","effect":"fade"}
            }),
        )
        .await;
    let messages = &prompt["messages"];
    let status = &messages[0]["content"]["resource"];
    assert_eq!(status["uri"], "vmix://switchers/main/status");
    let detail = &messages[1]["content"]["resource"];
    assert_eq!(detail["uri"], "vmix://switchers/main/inputs/2");
    let input: Value = serde_json::from_str(detail["text"].as_str().unwrap()).unwrap();
    assert_eq!(input["input"]["number"], 2);
    let plan = messages[2]["content"]["text"].as_str().unwrap();
    assert!(plan.contains("fade") && plan.contains("approval"));
    assert_eq!(&sim.commands().await[before..], ["XML"]);
    for args in [
        json!({}),
        json!({"input":"2","effect":"unknown"}),
        json!({"input":"2","ignored":"argument"}),
    ] {
        let response = host
            .response(
                "prompts/get",
                json!({"name":"vmix_prepare_take","arguments":args}),
            )
            .await;
        assert_eq!(response["error"]["code"], -32602);
    }
    assert!(sim.functions().await.is_empty());
}

#[tokio::test]
async fn completions_use_the_current_inputs_and_selected_title() {
    let (sim, client) = studio().await;
    let mut host = Host::initialized(VmixServer::new(client)).await;
    let completion = host
        .request(
            "completion/complete",
            json!({
                "ref":{"type":"ref/prompt","name":"vmix_check_input"},
                "argument":{"name":"input","value":"camera1"}
            }),
        )
        .await;
    assert_eq!(
        completion["completion"]["values"][0],
        "NDI Camera1 (Chan 1)"
    );
    // A user can type a title when completing a URI segment.
    let uri = host
        .request(
            "completion/complete",
            json!({
                "ref":{"type":"ref/resource","uri":"vmix://switchers/{switcher}/inputs/{input}"},
                "argument":{"name":"input","value":"camera1"}
            }),
        )
        .await;
    assert_eq!(uri["completion"]["values"][0], "1");
    let effect = host
        .request(
            "completion/complete",
            json!({
                "ref":{"type":"ref/prompt","name":"vmix_prepare_take"},
                "argument":{"name":"effect","value":"FA"}
            }),
        )
        .await;
    assert_eq!(effect["completion"]["values"], json!(["fade"]));
    let activators = host
        .request(
            "completion/complete",
            json!({
                "ref":{"type":"ref/resource","uri":"vmix://switchers/{switcher}/activators/{name}"},
                "argument":{"name":"name","value":"Overlay"}
            }),
        )
        .await;
    assert_eq!(activators["completion"]["total"], 8);

    sim.replace_document(include_str!(
        "../corpus/29.0.0.47/media-title-stinger-20261123/baseline.xml"
    ))
    .await
    .unwrap();
    let fields = host
        .request(
            "completion/complete",
            json!({
                "ref":{"type":"ref/prompt","name":"vmix_prepare_title"},
                "argument":{"name":"field","value":"line"},
                "context":{"arguments":{"input":"3"}}
            }),
        )
        .await;
    assert_eq!(fields["completion"]["values"], json!(["Headline.Text"]));
    let title = host
        .request(
            "prompts/get",
            json!({
                "name":"vmix_prepare_title", "arguments":{"input":"3","field":"Headline.Text"}
            }),
        )
        .await;
    assert!(title["messages"].to_string().contains("Headline.Text"));
    assert!(sim.functions().await.is_empty());
}

#[tokio::test]
async fn suggestions_round_trip_even_for_shadowed_titles_and_bus_names() {
    let (sim, client) = studio().await;
    sim.replace_document(
        r#"<vmix><version>29.0.0.47</version><inputs>
        <input number="1" key="a" title="Virtual - Band" shortTitle="Band"/>
        <input number="2" key="b" title="Band"/>
        <input number="3" key="c" title="program"/>
        <input number="4" key="d" title="1"/>
    </inputs><active>1</active><preview>2</preview></vmix>"#,
    )
    .await
    .unwrap();
    let mut host = Host::initialized(VmixServer::new(client)).await;
    let suggestions = host
        .request(
            "completion/complete",
            json!({
                "ref":{"type":"ref/prompt","name":"vmix_check_input"},
                "argument":{"name":"input","value":""}
            }),
        )
        .await;
    let values = suggestions["completion"]["values"].as_array().unwrap();
    assert_eq!(values.len(), 4);
    for (index, value) in values.iter().enumerate() {
        let data = host.success("vmix_input", json!({"input":value})).await;
        assert_eq!(data["input"]["number"], index + 1, "{value}");
    }
}

#[tokio::test]
async fn completions_are_bounded_even_for_large_productions() {
    let inputs = (1..=105)
        .map(|n| format!(r#"<input key="key-{n}" number="{n}" title="Input {n}" type="Colour"/>"#))
        .collect::<String>();
    let xml = format!(
        "<vmix><version>29.0.0.47</version><inputs>{inputs}</inputs><active>1</active><preview>2</preview></vmix>"
    );
    let sim = SimServer::builder().xml(xml).start().await.unwrap();
    let client = Client::new();
    client.connect(sim.local_addr()).await.unwrap();
    let mut host = Host::initialized(VmixServer::new(client).access(Access::ReadOnly)).await;
    let page = host
        .request(
            "completion/complete",
            json!({
                "ref":{"type":"ref/resource","uri":"vmix://switchers/{switcher}/inputs/{input}"},
                "argument":{"name":"input","value":""}
            }),
        )
        .await;
    let result = &page["completion"];
    assert_eq!(result["values"].as_array().unwrap().len(), 100);
    assert_eq!(result["total"], 105);
    assert_eq!(result["hasMore"], true);
}

#[tokio::test]
async fn resource_links_point_to_real_resources_and_keep_the_text_fallback_first() {
    let (_sim, client) = studio().await;
    let mut host = Host::initialized(VmixServer::new(client)).await;
    for (tool, args, expected) in [
        ("vmix_switchers", json!({}), "status"),
        ("vmix_status", json!({}), "tally"),
        ("vmix_inputs", json!({}), "inputs"),
        ("vmix_query", json!({"section":"audio"}), "audio"),
        ("vmix_audio", json!({"action":"mute","input":2}), "inputs"),
        ("vmix_input", json!({"input":1}), "inputs/"),
        ("vmix_preview", json!({"input":2}), "status"),
    ] {
        let result = host.call(tool, args).await;
        let content = &result["content"];
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "resource_link", "{tool}: {result}");
        let uri = content[1]["uri"].as_str().unwrap();
        assert!(uri.starts_with(&format!("vmix://switchers/main/{expected}")));
        let current = host.read(uri).await;
        if tool == "vmix_input" {
            assert_eq!(current["input"], result["structuredContent"]["input"]);
            assert!(uri.ends_with(current["input"]["key"].as_str().unwrap()));
        }
    }
}
