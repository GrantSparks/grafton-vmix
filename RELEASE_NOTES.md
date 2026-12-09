# Release notes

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
