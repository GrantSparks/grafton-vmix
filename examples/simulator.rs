//! Drive the bundled simulator with the client: put input 2 on Preview, cut
//! it to Program, and print the resulting state.
//!
//! ```text
//! cargo run --example simulator --features sim
//! ```
//!
//! No vMix is needed. The simulator listens on a free local port and answers
//! as the captured vMix 29 does.

use std::time::Duration;

use grafton_vmix::sim::SimServer;
use grafton_vmix::{Client, Event, Function, Subscription};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let sim = SimServer::start().await?;
    let client = Client::new();
    let mut events = client.events();
    let info = client.connect(sim.local_addr()).await?;
    println!(
        "Connected to the simulator at {} (vMix {})",
        info.peer,
        info.version.as_deref().unwrap_or("unknown")
    );
    client.subscribe(Subscription::Tally).await?;

    let preview: Function = Function::preview_input(2).into();
    client.function(preview.clone()).await?;
    assert_eq!(sim.functions().await, [preview.to_string()]);
    client.function(Function::cut()).await?;

    // vMix acknowledges a cut before it completes; the tally push shows it.
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(event) = events.recv().await {
            if let Event::Tally { tally, .. } = event
                && tally.program().any(|input| input == 2)
            {
                break;
            }
        }
    })
    .await?;

    let state = client.state().await?;
    let title = |number: Option<u32>| {
        number
            .and_then(|number| state.input(number))
            .map_or("(none)", |input| input.title.as_str())
    };
    println!("Program: {:?} {}", state.program, title(state.program));
    println!("Preview: {:?} {}", state.preview, title(state.preview));
    Ok(())
}
