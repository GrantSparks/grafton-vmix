//! Run two independent switchers with one Streamable HTTP listener.
//! cargo run --locked --example mcp_http --features mcp-http,sim
//! Connect an MCP client to the URL printed on startup.

use std::error::Error;

use grafton_vmix::{Client, mcp::VmixServer, sim::SimServer};
use tokio::net::TcpListener;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:9000").await?;
    let address = listener.local_addr()?;

    // Keep both simulators alive. For real switchers, connect one Client
    // to each studio's vMix TCP endpoint instead.
    let studio_a = SimServer::start().await?;
    let studio_b = SimServer::start().await?;
    let main = Client::new();
    let backup = Client::new();
    main.connect(studio_a.local_addr()).await?;
    backup.connect(studio_b.local_addr()).await?;
    let server =
        VmixServer::from_switchers([("main", main), ("backup", backup)])?.workflow_skill(true);
    println!("http://{address}/mcp");
    server
        .serve_local_http(listener, async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
