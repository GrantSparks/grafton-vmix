//! Exercise the actual rmcp protocol in both the initialization and
//! per-request discovery lifecycles, including on a disconnected client.
#![cfg(test)]

use std::time::Duration;

#[cfg(feature = "sim")]
use grafton_vmix::sim::SimServer;
use grafton_vmix::{
    Client,
    mcp::{
        Access, VmixServer,
        rmcp::{RoleServer, Service, ServiceExt},
    },
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf},
    time::timeout,
};

mod cli;
#[cfg(feature = "sim")]
mod confirmation;
#[cfg(feature = "sim")]
mod controls;
mod conventions;
#[cfg(feature = "sim")]
mod guide;
mod mount;
#[cfg(feature = "sim")]
mod resources;
#[cfg(feature = "sim")]
mod subscriptions;
#[cfg(feature = "sim")]
mod switchers;

const WAIT: Duration = Duration::from_secs(8);

// Use JSON frames at the transport boundary to check what a host using any
// SDK receives, without enabling the rmcp client in library builds.
struct Host {
    reader: Lines<BufReader<ReadHalf<DuplexStream>>>,
    writer: WriteHalf<DuplexStream>,
    pending: Vec<Value>,
    next_id: u64,
    modern: bool,
    capabilities: Value,
}

impl Host {
    fn connect(service: impl Service<RoleServer>, modern: bool) -> Self {
        let (host, server) = tokio::io::duplex(128 * 1024);
        tokio::spawn(async move {
            service
                .serve(server)
                .await
                .unwrap()
                .waiting()
                .await
                .unwrap();
        });
        let (reader, writer) = tokio::io::split(host);
        Self {
            reader: BufReader::new(reader).lines(),
            writer,
            pending: Vec::new(),
            next_id: 1,
            modern,
            capabilities: json!({}),
        }
    }

    async fn initialized(service: impl Service<RoleServer>) -> Self {
        Self::with_capabilities(service, false, json!({})).await
    }

    async fn with_capabilities(
        service: impl Service<RoleServer>,
        modern: bool,
        capabilities: Value,
    ) -> Self {
        let mut host = Self::connect(service, modern);
        host.capabilities = capabilities;
        if modern {
            return host;
        }
        let info = host
            .request(
                "initialize",
                json!({
                    "protocolVersion":"2025-11-25",
                    "capabilities":host.capabilities,
                    "clientInfo":{"name":"test","version":"1"}
                }),
            )
            .await;
        assert_eq!(info["protocolVersion"], "2025-11-25");
        host.notify("notifications/initialized", json!({})).await;
        host
    }

    async fn send(&mut self, message: Value) {
        let line = format!("{message}\n");
        timeout(WAIT, self.writer.write_all(line.as_bytes()))
            .await
            .unwrap()
            .unwrap();
    }

    async fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc":"2.0","method":method,"params":params}))
            .await;
    }

    async fn begin(&mut self, method: &str, mut params: Value) -> u64 {
        if self.modern {
            let meta = &mut params["_meta"];
            meta["io.modelcontextprotocol/protocolVersion"] = json!("2026-07-28");
            meta["io.modelcontextprotocol/clientInfo"] = json!({"name":"test","version":"1"});
            meta["io.modelcontextprotocol/clientCapabilities"] = self.capabilities.clone();
        }
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await;
        id
    }

    async fn receive(&mut self, key: &str, value: Value) -> Value {
        if let Some(i) = self.pending.iter().position(|frame| frame[key] == value) {
            return self.pending.remove(i);
        }
        timeout(WAIT, async {
            loop {
                let line = self.reader.next_line().await.unwrap().expect("MCP frame");
                let frame: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(frame["jsonrpc"], "2.0");
                if frame[key] == value {
                    return frame;
                }
                self.pending.push(frame);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("waiting for {key}={value}, got {:?}", self.pending))
    }

    async fn response(&mut self, method: &str, params: Value) -> Value {
        let id = self.begin(method, params).await;
        self.receive("id", json!(id)).await
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let response = self.response(method, params).await;
        assert!(response.get("result").is_some(), "{method}: {response}");
        response["result"].clone()
    }

    async fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name":name,"arguments":arguments}))
            .await
    }

    async fn success(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.call(name, arguments).await;
        assert_ne!(result["isError"], true, "{name}: {result}");
        let data = &result["structuredContent"];
        let fallback: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(fallback, *data, "{name}");
        data.clone()
    }

    async fn tools(&mut self) -> Vec<Value> {
        self.request("tools/list", json!({})).await["tools"]
            .as_array()
            .unwrap()
            .clone()
    }
}

#[cfg(feature = "sim")]
async fn studio() -> (SimServer, Client) {
    let sim = SimServer::start().await.unwrap();
    let client = Client::new();
    client.connect(sim.local_addr()).await.unwrap();
    (sim, client)
}

#[cfg(feature = "sim")]
async fn two_studios() -> (SimServer, SimServer, VmixServer) {
    let (main, a) = studio().await;
    let (backup, b) = studio().await;
    let server = VmixServer::from_switchers([("main", a), ("backup", b)]).unwrap();
    (main, backup, server)
}

#[tokio::test]
async fn discovery_and_schemas_work_before_connecting() {
    let mut host = Host::connect(VmixServer::new(Client::new()), true);
    let info = host.request("server/discover", json!({})).await;
    for capability in ["tools", "prompts", "resources", "completions"] {
        assert!(info["capabilities"][capability].is_object(), "{info}");
    }
    assert_eq!(info["capabilities"]["resources"]["subscribe"], true);
    let tools = host.tools().await;
    assert_eq!(tools.len(), 23);
    assert_eq!(tools, host.tools().await);
    let mut reads = 0;
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        assert!(name.starts_with("vmix_"));
        assert!(tool["title"].is_string() && tool["description"].is_string());
        let hints = &tool["annotations"];
        if hints["readOnlyHint"] == true {
            reads += 1;
            assert_eq!(hints["destructiveHint"], false);
        } else {
            assert_eq!(hints["destructiveHint"], true);
        }
        let schema = &tool["inputSchema"];
        let example = &schema["examples"][0];
        assert!(example.is_object(), "{name}");
        let input = jsonschema::validator_for(schema).unwrap();
        assert!(input.is_valid(example), "{name}: {schema}");
        assert!(!input.is_valid(&json!({"typo":true})), "{name}");
        let output = &tool["outputSchema"];
        assert_eq!(output["type"], "object", "{name}");
        jsonschema::validator_for(output).unwrap();
    }
    assert_eq!(reads, 7);
    let connection = host
        .success("vmix_query", json!({"section":"connection"}))
        .await;
    assert_eq!(connection["value"]["connected"], false);
    let result = host.call("vmix_status", json!({})).await;
    assert_eq!(result["isError"], true);
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("connection")
    );
    let result = host.call("vmix_preview", json!({"input":1})).await;
    assert_eq!(result["structuredContent"]["disposition"], "unsent");
    assert!(
        host.response("tools/list", json!({"cursor":"invalid"}))
            .await["error"]
            .is_object()
    );
}

#[tokio::test]
async fn restricted_tools_are_absent_and_uncallable() {
    let client = Client::new();
    for (server, count, prompts) in [
        (
            VmixServer::new(client.clone()).access(Access::ReadOnly),
            7,
            2,
        ),
        (VmixServer::new(client).access(Access::Typed), 22, 4),
    ] {
        let mut host = Host::initialized(server).await;
        let tools = host.tools().await;
        assert_eq!(tools.len(), count);
        assert_eq!(
            host.request("prompts/list", json!({})).await["prompts"]
                .as_array()
                .unwrap()
                .len(),
            prompts
        );
        for name in ["vmix_function", "vmix_take"] {
            if count == 22 && name == "vmix_take" {
                continue;
            }
            assert!(!tools.iter().any(|t| t["name"] == name));
            let denied = host
                .response("tools/call", json!({"name":name,"arguments":{}}))
                .await;
            assert!(denied["error"].is_object(), "{denied}");
        }
    }
}

#[tokio::test]
async fn merge_with_an_unrelated_servers_tools_and_prompts() {
    use rmcp::{
        ServerHandler,
        handler::server::{
            common::schema_for_empty_input,
            router::{Router, prompt::PromptRoute, tool::ToolRoute},
        },
        model::{CallToolResult, GetPromptResult, Prompt, PromptMessage, Role, Tool},
    };

    struct Studio(&'static str);
    impl ServerHandler for Studio {}

    let existing = ToolRoute::<Studio>::new_dyn(
        Tool::new("studio_name", "Studio name", schema_for_empty_input()),
        |ctx| {
            Box::pin(
                async move { Ok(CallToolResult::structured(json!({"name":ctx.service.0})).into()) },
            )
        },
    );
    let greeting = PromptRoute::<Studio>::new_dyn(
        Prompt::new("greet", Some("Greet the operator"), None),
        |_| {
            Box::pin(async {
                Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, "Hello")]).into())
            })
        },
    );
    let vmix = VmixServer::new(Client::new()).access(Access::ReadOnly);
    let server = Router::new(Studio("One"))
        .with_tool(existing)
        .with_prompt(greeting)
        .with_tools(vmix.tool_router())
        .with_prompts(vmix.prompt_router());
    let mut host = Host::initialized(server).await;
    assert_eq!(host.tools().await.len(), 8);
    let name = host.success("studio_name", json!({})).await;
    assert_eq!(name["name"], "One");
    let query = host
        .success("vmix_query", json!({"section":"connection"}))
        .await;
    assert_eq!(query["value"]["connected"], false);
    let prompts = host.request("prompts/list", json!({})).await;
    assert_eq!(prompts["prompts"].as_array().unwrap().len(), 3);
    let greeting = host.request("prompts/get", json!({"name":"greet"})).await;
    assert_eq!(greeting["messages"][0]["content"]["text"], "Hello");
    let check = host
        .response("prompts/get", json!({"name":"vmix_check_input"}))
        .await;
    assert_eq!(check["error"]["code"], -32602);
}
