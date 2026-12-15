# Release notes

## 1.1.1

- Fixes builds with `mcp` or `mcp-http` when Cargo selects rmcp 3.15.
  These features now enable rmcp's `skill-digest` feature for command
  confirmations and the built-in workflow skill.
- If your application pins rmcp to a version below 3.15, change the version
  requirement to `"3.15"` or remove the direct dependency and import
  `grafton_vmix::mcp::rmcp`. The default client, MCP interface and minimum
  Rust version (1.89) are unchanged.

## 1.1.0

- The optional `mcp` feature adds `mcp::VmixServer` for embedding in rmcp projects
  and a standalone `grafton-vmix-mcp` stdio server. Use `mcp-http` for Streamable
  HTTP and a shared endpoint for multiple MCP clients. Enable `sim` for
  `--simulate`, which starts and connects to a private simulator.
- Each server can control one or more named switchers. The [MCP guide](https://github.com/GrantSparks/grafton-vmix/blob/main/docs/mcp.md)
  covers typed controls, arbitrary shortcuts, live resources and subscriptions,
  prompts, completion, the optional workflow skill, read-only access, operator
  confirmation and send guards.
- The minimum supported Rust version increases from 1.88 to 1.89 for all
  feature sets. The default feature remains `client`. The lockfile uses the latest
  compatible dependencies, including Tokio 1.54.2 and rmcp 3.13.0.

## 1.0.0

The first public release of `grafton-vmix` provides an async Rust client, a state model,
and a simulator for the vMix TCP API.

- **TCP client.** Send typed function calls, query state and tally, and subscribe to pushed
  tally and activator events. Optional automatic reconnection restores subscriptions.
  Gated sends let controllers check an interlock before sending and distinguish an unsent
  command from one whose outcome is unknown.
- **Commands and state.** Typed function builders cover switching, inputs, audio, titles,
  overlays, outputs, presets, replay and PTZ. Custom functions can supply their own
  parameters. Parse live XML state and saved `.vmix` presets with lenient or strict
  parsing, and look up inputs, mixes and outputs using typed selectors.
- **Simulator.** Test controllers in Rust or against the standalone `grafton-vmix-sim`
  TCP server. The simulator models behaviour captured from vMix 29.0.0.47 and supports a
  manual clock, operator actions, fault injection and exchange history for integration tests.
  It records requests outside the behaviour it models so tests can detect them.
- **Data and platform support.** The optional `serde`, `schemars` and `ts-rs` features
  provide JSON, JSON Schema and TypeScript definitions. The core builds for
  `wasm32-unknown-unknown` without the default client feature. The minimum supported
  Rust version is 1.88.

See the [README](https://github.com/GrantSparks/grafton-vmix#readme) for installation
and examples, and the [API documentation](https://docs.rs/grafton-vmix/1.0.0/grafton_vmix/)
for the full reference.
