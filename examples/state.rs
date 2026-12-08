//! Print a vMix's version, Program, Preview and inputs.
//!
//! ```text
//! cargo run --example state -- 192.0.2.10[:port]
//! ```
//!
//! The port defaults to 8099; write an IPv6 address as `[::1]:8099`. The
//! example only reads; it changes nothing.

use grafton_vmix::Client;
use grafton_vmix::state::Input;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let address = std::env::args()
        .nth(1)
        .ok_or("usage: state <host>[:port]")?;

    let client = Client::new();
    let info = client.connect(address).await?;
    let version = client.version().await?;
    println!("Connected to vMix {version} at {}", info.peer);

    let state = client.state().await?;
    let describe = |input: Option<&Input>| {
        input.map_or_else(
            || "(none)".to_owned(),
            |input| format!("{} {}", input.number, input.title),
        )
    };
    println!("Program: {}", describe(state.program_input()));
    println!("Preview: {}", describe(state.preview_input()));
    println!("Inputs:");
    for input in &state.inputs {
        println!(
            "  {:>3}  {:<12} {}",
            input.number,
            input.kind.as_ref().map_or("", |kind| kind.as_str()),
            input.title
        );
    }
    Ok(())
}
