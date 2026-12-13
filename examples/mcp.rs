//! An existing rmcp service with a rundown tool, plus the full vMix
//! interface. It runs against a private simulator without touching a show.
//! Run this from the repository root as the client's stdio command.
//! cargo run --quiet --locked --example mcp --features mcp,sim

use grafton_vmix::{
    Client,
    mcp::{
        VmixServer,
        rmcp::{
            ServerHandler, ServiceExt,
            handler::server::{common::schema_for_empty_input, router::Router},
            model::{Implementation, ServerConfig, Tool},
            transport,
        },
    },
    sim::SimServer,
};

struct Studio;

impl ServerHandler for Studio {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::default()
            .with_server_info(Implementation::new("studio", "1.0"))
            .with_instructions("Check the rundown before planning a take.")
    }
}

fn studio() -> Router<Studio> {
    let tool = Tool::new(
        "rundown",
        "Read today's shot list.",
        schema_for_empty_input(),
    );
    Router::new(Studio).with_tool((tool, || async {
        "Open on camera 1. Preview camera 2 for the guest. Fade back to camera 1.".to_owned()
    }))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let sim = SimServer::start().await?;
    let client = Client::new();
    client.connect(sim.local_addr()).await?;

    // In an application with a vMix client, pass a clone of that client.
    let service = VmixServer::new(client)
        .workflow_skill(true)
        .mount_on_router(studio());
    service
        .serve(transport::stdio_pipes())
        .await?
        .waiting()
        .await?;
    Ok(())
}
