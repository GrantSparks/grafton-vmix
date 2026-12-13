//! Exercise the installed entry point, including clean stdio and EOF.

use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
};

use serde_json::{Value, json};

use super::WAIT;

const BIN: &str = env!("CARGO_BIN_EXE_grafton-vmix-mcp");

#[test]
fn flags_and_diagnostics() {
    for flag in ["--help", "--version"] {
        let output = Command::new(BIN).arg(flag).output().unwrap();
        assert!(output.status.success());
        assert!(
            String::from_utf8(output.stdout)
                .unwrap()
                .contains("grafton-vmix-mcp")
        );
    }
    for args in [
        &["--bad"][..],
        &["--endpoint"],
        &["--endpoint", "--read-only"],
        &["--endpoint=host:0"],
        &["--endpoint=a", "--endpoint=b"],
        &["--switcher", "missing-name"],
        &["--simulate", "--endpoint", "studio"],
        &["--simulate", "--switcher", "main=studio"],
        #[cfg(not(feature = "sim"))]
        &["--simulate"],
        &["--switcher", "main=a", "--endpoint", "b"],
        &["--switcher=a/b=localhost"],
        &["--switcher=x=localhost", "--switcher=x=studio"],
        &["--listen", "0.0.0.0:9000"],
        #[cfg(not(feature = "mcp-http"))]
        &["--listen", "127.0.0.1:0"],
    ] {
        let output = Command::new(BIN).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
}

struct Process {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Process {
    fn start(args: &[&str], endpoint: &str) -> Self {
        let mut child = Command::new(BIN)
            .args(args)
            .env("VMIX_ENDPOINT", endpoint)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn request(&mut self, method: &str, mut params: Value) -> Value {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientInfo":{"name":"cli-test","version":"1"},
            "io.modelcontextprotocol/clientCapabilities":{}
        });
        let frame = json!({"id":1,"jsonrpc":"2.0","method":method,"params":params});
        writeln!(self.child.stdin.as_mut().unwrap(), "{frame}").unwrap();
        let line = self.lines.recv_timeout(WAIT).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 1);
        assert!(response.get("result").is_some(), "{response}");
        response["result"].clone()
    }

    fn close(mut self) {
        drop(self.child.stdin.take());
        assert_eq!(
            self.lines.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn offline_discovery_keeps_stdout_clean_and_exits_on_eof() {
    let endpoint = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let mut server = Process::start(&["--read-only"], &endpoint.to_string());
    let tools = server.request("tools/list", json!({}));
    let tools = tools["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 7);
    assert!(
        tools
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true)
    );
    server.close();
}

#[cfg(feature = "sim")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_line_endpoint_overrides_the_environment_and_no_raw_keeps_controls() {
    let sim = grafton_vmix::sim::SimServer::start().await.unwrap();
    let mut server = Process::start(
        &["--no-raw", "--endpoint", &sim.local_addr().to_string()],
        "invalid:0",
    );
    let tools = server.request("tools/list", json!({}));
    assert_eq!(tools["tools"].as_array().unwrap().len(), 22);
    let start = std::time::Instant::now();
    loop {
        let query = server.request(
            "tools/call",
            json!({"name":"vmix_query","arguments":{"section":"connection"}}),
        );
        if query["structuredContent"]["value"]["connected"] == true {
            break;
        }
        assert!(start.elapsed() < WAIT);
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let receipt = server.request(
        "tools/call",
        json!({"name":"vmix_preview","arguments":{"input":2}}),
    );
    assert_eq!(receipt["structuredContent"]["disposition"], "acknowledged");
    assert_eq!(sim.functions().await, ["PreviewInput Input=2"]);
    server.close();
}

#[test]
fn named_switchers_override_the_environment_and_remain_discoverable_offline() {
    let endpoint = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let mut server = Process::start(
        &[
            "--switcher",
            &format!("main={endpoint}"),
            &format!("--switcher=backup={endpoint}"),
            "--skill",
            "--confirm",
        ],
        "invalid:0",
    );
    let result = server.request(
        "tools/call",
        json!({"name":"vmix_switchers","arguments":{}}),
    );
    let entries = &result["structuredContent"]["switchers"];
    assert_eq!(entries[0]["name"], "backup");
    assert_eq!(entries[1]["name"], "main");
    let refused = server.request(
        "tools/call",
        json!({"name":"vmix_preview","arguments":{"input":2,"switcher":"main"}}),
    );
    assert_eq!(refused["structuredContent"]["disposition"], "unsent");
    assert!(
        refused["structuredContent"]["message"]
            .as_str()
            .unwrap()
            .contains("elicitation")
    );
    let list = server.request("skills/list", json!({}));
    assert_eq!(list["skills"].as_array().unwrap().len(), 1);
    server.close();
}

#[cfg(feature = "mcp-http")]
#[test]
fn local_http_serves_clients_at_one_url_and_checks_host_and_origin() {
    use std::{io::Read, net::TcpStream};
    let server = Process::start(&["--listen", "127.0.0.1:0", "--read-only"], "127.0.0.1:1");
    let line = server.lines.recv_timeout(WAIT).unwrap();
    let url = line.strip_prefix("listening on ").unwrap();
    let address = url
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix("/mcp")
        .unwrap();
    let post = |host: &str, origin: &str| {
        let mut stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        let frame = json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":"vmix_switchers", "arguments":{}, "_meta":{
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientInfo":{"name":"http-test","version":"1"},
                "io.modelcontextprotocol/clientCapabilities":{}
            }}
        })
        .to_string();
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\n\
            MCP-Method: tools/call\r\nMCP-Name: vmix_switchers\r\nMCP-Protocol-Version: 2026-07-28\r\n\
            Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
            Connection: close\r\nContent-Length: {}\r\n\r\n{frame}",
            frame.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        // rmcp can reject a header before consuming the body. On macOS
        // that can reset the socket after the client receives the status.
        let mut response = BufReader::new(stream);
        let mut status = String::new();
        response.read_line(&mut status).unwrap();
        (status, response)
    };
    let origin = format!("http://{address}");
    for _ in 0..2 {
        let (status, mut reader) = post(address, &origin);
        assert!(status.starts_with("HTTP/1.1 200 "), "{status}");
        let mut response = String::new();
        reader.read_to_string(&mut response).unwrap();
        let body = response.split_once("\r\n\r\n").unwrap().1;
        let reply: Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            reply["result"]["structuredContent"]["switchers"][0]["name"],
            "main"
        );
    }
    for (host, origin) in [
        ("example.invalid", origin.as_str()),
        (address, "https://example.invalid"),
    ] {
        let (status, _) = post(host, origin);
        assert!(status.starts_with("HTTP/1.1 403 "), "{status}");
    }
}

#[cfg(feature = "sim")]
#[test]
fn embedded_simulator_is_ready_on_first_call_and_ignores_live_configuration() {
    let mut server = Process::start(&["--simulate"], "invalid:0");
    let mut call = |name: &str, args: Value| {
        let result = server.request("tools/call", json!({"name":name,"arguments":args}));
        assert_ne!(result["isError"], true, "{result}");
        result["structuredContent"].clone()
    };
    let first = call("vmix_status", json!({}));
    assert_eq!(first["switcher"], "simulator");
    assert_eq!(first["program"]["number"], 1);
    call("vmix_preview", json!({"input":2}));
    call("vmix_take", json!({"effect":"cut"}));
    let status = call("vmix_wait", json!({"program":2}));
    assert_eq!(status["program"]["number"], 2);
    server.close();
}
