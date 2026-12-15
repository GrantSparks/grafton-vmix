# grafton-vmix

[![crates.io](https://img.shields.io/crates/v/grafton-vmix.svg)](https://crates.io/crates/grafton-vmix)
[![docs.rs](https://docs.rs/grafton-vmix/badge.svg)](https://docs.rs/grafton-vmix)
[![CI](https://github.com/GrantSparks/grafton-vmix/actions/workflows/ci.yml/badge.svg)](https://github.com/GrantSparks/grafton-vmix/actions/workflows/ci.yml)

An async Rust client, state model, MCP server and simulator for the [vMix](https://www.vmix.com) TCP API.

- **Client.** A connection owned by a background task, with typed commands, pushed tally
  and activator events, automatic reconnection that keeps your subscriptions, and a gated
  send that distinguishes an unsent function from one whose outcome is unknown.
- **MCP.** [Serve one or more switchers](#control-vmix-over-mcp) over stdio or Streamable
  HTTP, or add vMix tools, resources and prompts to an existing rmcp server.
- **State.** The `XML` state document as plain Rust types: inputs, audio and buses, titles,
  overlays, transitions, mixes and outputs. Parsing is lenient value by value, so one odd
  attribute never costs you the whole document.
- **Functions.** Typed constructors that encode function calls the way vMix expects, plus an
  escape hatch for anything else.
- **Simulator.** A TCP server that reproduces behaviour captured from a real vMix, to test a
  controller in CI without a switcher. It runs inside your Rust tests or as a standalone
  server for clients in any language.

See the [1.1.1 release notes](https://github.com/GrantSparks/grafton-vmix/blob/main/RELEASE_NOTES.md#111)
for the MCP build fix with rmcp 3.15.
The repository includes protocol captures from vMix 29.0.0.47 and conformance tests
that replay them.

To try MCP from a checkout, run two simulated switchers and point your MCP client
at `http://127.0.0.1:9000/mcp`. Ask it to check what's on air on both switchers and
stage camera 2 on `backup`.

```sh
cargo run --locked --example mcp_http --features mcp-http,sim
```

## Install

```toml
[dependencies]
grafton-vmix = "1"
tokio = { version = "1", features = ["macros", "rt"] }
```

The async examples use Tokio's single-threaded runtime.

| Feature    | Default | Enables |
|------------|---------|---------|
| `client`   | yes     | `Client` and gated send (tokio) |
| `mcp`      | no      | `mcp::VmixServer`, rmcp routers and the `grafton-vmix-mcp` binary (enables `client` and `schemars`) |
| `mcp-http` | no      | Streamable HTTP, including `--listen` on the standalone server (enables `mcp`) |
| `sim`      | no      | `sim::SimServer` and the `grafton-vmix-sim` binary (tokio); independent of `client` |
| `serde`    | no      | `Serialize`/`Deserialize` on public value types |
| `schemars` | no      | JSON Schema definitions via `schemars::JsonSchema` (enables `serde`) |
| `ts-rs`    | no      | TypeScript definitions via `ts_rs::TS` (enables `serde`) |

With `default-features = false` the crate is a runtime-free core (state model, functions,
tally and activator types, switcher semantics, preset parser) that also builds for
`wasm32-unknown-unknown`, with or without `serde`, `schemars` and `ts-rs`.

JSON uses camelCase field names and whole milliseconds for durations. JSON Schema and
TypeScript describe what `serde` writes. Client events and the connection errors they carry
have JSON too; handles, builders, other errors and values carrying caller-defined refusals
are outside the JSON API. The
[crate documentation](https://docs.rs/grafton-vmix/latest/grafton_vmix/#json) has the
details, including the ts-rs setting for `u64` values.

## Connect and switch

```rust,no_run
use grafton_vmix::{Client, Function, InputRef};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), grafton_vmix::Error> {
    let client = Client::new();
    // A host, "host:port", "[ipv6]:port", a (host, port) pair or a SocketAddr;
    // the port defaults to 8099.
    let info = client.connect("192.0.2.10").await?;
    println!("connected to vMix {}", info.version.as_deref().unwrap_or("(unknown)"));

    let state = client.state().await?;
    for input in &state.inputs {
        println!("{:>3} {}", input.number, input.title);
    }

    client.function(Function::preview_input(2)).await?;
    client.function(Function::fade().input(InputRef::Title("Camera 1".into()))).await?;
    Ok(())
}
```

A function that vMix rejects returns `Error::Rejected` and the connection stays open. A
timeout, a closed socket or a reply the protocol does not allow ends the connection.

## Control vMix over MCP

The optional `mcp` feature provides `mcp::VmixServer` and a standalone stdio server.
Install the server from crates.io and start with read-only access to a local vMix.

```sh
cargo install grafton-vmix --locked --features mcp --bin grafton-vmix-mcp
```

```json
{
  "mcpServers": {
    "vmix": {
      "command": "grafton-vmix-mcp",
      "args": ["--endpoint", "127.0.0.1:8099", "--read-only"]
    }
  }
}
```

To use the built-in simulator, install with `--features mcp,sim` and set
`"args": ["--simulate"]`. Each stdio launch starts with a fresh simulated production.

To [embed the server in Rust](https://github.com/GrantSparks/grafton-vmix/blob/main/docs/mcp.md#embed-in-an-rmcp-server),
use `grafton-vmix = { version = "1.1.1", features = ["mcp"] }`. If you also depend
on rmcp directly, allow version 3.15 or a later compatible 3.x release.

Use `vmix_status` to check Program and Preview, `vmix_inputs` to find a shot and
`vmix_tally` to check which sources are on air. Removing `--read-only` enables live
control, including recording, streaming and arbitrary vMix functions.

The [MCP guide](https://github.com/GrantSparks/grafton-vmix/blob/main/docs/mcp.md)
covers shared HTTP connections, named switchers, live defaults, verification,
subscriptions, confirmation and embedding. The [stdio example](https://github.com/GrantSparks/grafton-vmix/blob/main/examples/mcp.rs)
adds vMix to a studio's own rmcp router.

## Tally and activators

vMix pushes tally and activator changes once subscribed. Every push, and every change of
connection, arrives on an event stream. Subscriptions belong to the client: subscribe once,
even before connecting, and every connection sends them. With `reconnect`, `connect` waits
until vMix answers and a lost connection is re-established, so a tally light survives vMix
starting late or restarting.

```rust,no_run
use grafton_vmix::client::{Backoff, Event, Subscription};
use grafton_vmix::Client;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), grafton_vmix::Error> {
    let client = Client::builder().reconnect(Backoff::default()).build();
    let mut events = client.events();
    client.subscribe(Subscription::Tally).await?;
    client.connect("192.0.2.10").await?;

    let mut previous: Option<grafton_vmix::Tally> = None;
    while let Some(event) = events.recv().await {
        match event {
            Event::Tally { tally, .. } => {
                if let Some(previous) = &previous {
                    for change in tally.changes(previous) {
                        println!("input {}: {:?} -> {:?}", change.input, change.before, change.after);
                    }
                }
                previous = Some(tally);
            }
            Event::Disconnected { reason, .. } => println!("disconnected: {reason}"),
            Event::Retrying { retry_in, error, .. } => println!("retrying in {retry_in:?}: {error}"),
            _ => {}
        }
    }
    Ok(())
}
```

## Gated send

Some controllers must check a condition at the last moment before a function goes out, and
must know afterwards whether vMix could have run it. `function_gated` runs your check on the
connection's I/O task, with no await point between the decision and the start of the write.
The result is a `Delivery` of unsent, acknowledged, rejected, or outcome unknown.
A gate that implements `SendGate::written` is also called once the function is on the wire and
before its reply is read, the moment to release an interlock held since the check.

```rust,no_run
use grafton_vmix::gate::{self, Delivery, Unsent};
use grafton_vmix::{Client, Function};

async fn take(client: &Client, operator_has_control: fn() -> bool) {
    let gate = gate::from_fn(move |_connection| {
        if operator_has_control() { Err("operator has control") } else { Ok(()) }
    });
    match client.function_gated(Function::cut_direct(3), gate).await {
        Delivery::Acknowledged(_) => println!("on air"),
        Delivery::Rejected(reason) => println!("vMix refused: {reason}"),
        Delivery::Unsent(Unsent::Refused(why)) => println!("not sent: {why}"),
        Delivery::Unsent(_) => println!("not sent: no connection"),
        Delivery::OutcomeUnknown(reason) => println!("may or may not have run: {reason}"),
    }
}
```

## Parse state without a connection

```rust
use grafton_vmix::State;

let xml = r#"<vmix><version>29.0.0.47</version><inputs>
  <input key="a1" number="1" type="Colour" title="Black" state="Paused">Black</input>
  <input key="b2" number="2" type="NDI" title="Camera 1" state="Running" muted="False" volume="6.25">Camera 1</input>
</inputs><active>1</active><preview>2</preview></vmix>"#;

let state: State = xml.parse()?;
assert_eq!(state.preview_input().map(|input| input.title.as_str()), Some("Camera 1"));
let audio = state.inputs[1].audio.as_ref().expect("an NDI input carries audio");
assert_eq!(audio.amplitude, Some(6.25)); // the volume attribute, linear
assert_eq!(audio.level(), Some(50.0)); // level() is the fader position SetVolume takes
assert_eq!(state.inputs[1].playback, Some(grafton_vmix::state::Playback::Running));
assert_eq!(audio.solo, None); // a value vMix did not report is None
assert_eq!(state.tally().as_str(), "12");
# Ok::<(), grafton_vmix::state::StateError>(())
```

## Test without a switcher

Enable `sim` in your dev-dependencies and run your controller against `SimServer`.

```toml
[dev-dependencies]
grafton-vmix = { version = "1", features = ["sim"] }
```

The server answers the API the way the captured vMix did, applies switching effects
with their measured delays, pushes tally and activators, and records what happened for you
to assert on. A request no capture characterises is acknowledged as vMix acknowledges an
unknown function, changes nothing, and is listed by `uncharacterised()`, so a test cannot
silently rely on guessed behaviour.

```rust
use grafton_vmix::sim::SimServer;
use grafton_vmix::{Client, Function};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let sim = SimServer::start().await?;
    let client = Client::new();
    client.connect(sim.local_addr()).await?;

    let preview: Function = Function::preview_input(2).into();
    client.function(preview.clone()).await?;
    assert_eq!(client.state().await?.preview, Some(2));
    assert_eq!(sim.functions().await, [preview.to_string()]);
    assert!(sim.uncharacterised().await.is_empty());
    Ok(())
}
```

`SimServer::builder()` chooses the state document, the listening address, a manual clock
for deterministic timing, and the capture variants. Faults, held replies, an operator
console and schedules cover the cases a real switcher makes hard to reproduce. The
[`sim` module documentation](https://docs.rs/grafton-vmix/latest/grafton_vmix/sim/) lists
every supported command and function, the capture behind each, and the measured delays.

### As a standalone server

The simulator also runs on its own, for controllers written in any language:

```sh
cargo install grafton-vmix --locked --no-default-features --features sim
grafton-vmix-sim                     # listens on 127.0.0.1:8099
grafton-vmix-sim --listen 127.0.0.1:9000 --xml fixture.xml --quiet
```

Its first line on standard output is `listening on ADDRESS`, followed by one line per
exchange unless `--quiet`. Each uncharacterised request is reported once on standard error.
`grafton-vmix-sim --help` lists the flags.

The [conformance guide](https://github.com/GrantSparks/grafton-vmix/blob/main/docs/simulator.md)
explains the fixtures and how to run the simulator checks.

## Compatibility

- **vMix.** The conformance tests are based on vMix 29.0.0.47.
- **Rust.** The minimum supported Rust version is 1.89. A minor release may raise it.
- **Platforms.** CI tests Linux, macOS and Windows.

## Security

The vMix TCP API has no authentication and no encryption. Anyone who can reach port 8099
can control the switcher. Keep it on a trusted network; do not expose it to the internet.

Use trusted MCP clients. Even read-only access can disclose private titles, paths and
network addresses. The standalone HTTP server listens on loopback without authentication.

To report a vulnerability in this crate, see the
[security policy](https://github.com/GrantSparks/grafton-vmix/blob/main/SECURITY.md).

## Trademarks

vMix is a trademark of its owner. This is an unofficial crate, not affiliated with or
endorsed by the makers of vMix.

## License

Licensed under either of

- Apache License, Version 2.0
  ([LICENSE-APACHE](https://github.com/GrantSparks/grafton-vmix/blob/main/LICENSE-APACHE))
- MIT license ([LICENSE-MIT](https://github.com/GrantSparks/grafton-vmix/blob/main/LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed
as above, without any additional terms or conditions.
