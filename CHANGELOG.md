# Changelog

All notable changes to this crate are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `Event::Tally` and `Event::Activator` carry the `ConnectionId` they were read on and their ordinal within the subscription (the value `Client::pushes` reaches when the push is counted), so a receiver that gets `Event::Lagged` can resynchronise from the next push.
- `Client`: an async connection to the vMix TCP API, owned by a background task, with typed commands, pushed tally and activator events, and optional reconnection (`Backoff`) that keeps subscriptions across connections.
- Gated send: `Client::function_gated` runs a last-moment check on the connection's I/O task and returns a `gate::Delivery` saying whether the function was never written, acknowledged, rejected, or written with its outcome unknown.
- `SendGate::poll_prepare` lets a gated function wait at the front of the command queue while the client continues to handle pushes and connection loss.
- `State`: the `XML` state document as plain Rust types (inputs, audio and buses, titles, overlays, transitions, mixes and outputs), parsed leniently value by value.
- `State::parse_unique` rejects repeated XML elements that represent one switcher value.
- `Client::wait_for_state` polls until a state predicate matches on the original connection. It shares one deadline across reads and reports the last valid state on timeout.
- `Function`: function calls encoded the way vMix expects, with typed constructors for switching, audio, inputs, overlays, titles, outputs, PTZ and replay, and an escape hatch for any other function.
- `Endpoint`, `Tally` and `Activator`, the `switcher` module (which functions change Program or Preview), and the `preset` parser for saved `.vmix` files.
- The `sim` feature: `sim::SimServer`, a simulator of behaviour captured from vMix 29.0.0.47, for Rust tests or, as the `grafton-vmix-sim` binary, for clients in any language. Requests no capture characterises are listed by `uncharacterised()`.
- `sim::Faults::drop_function_reply_named` drops the reply to a single matching FUNCTION after it runs. Unrelated commands leave the fault armed.
- The `serde`, `schemars` and `ts-rs` features: one camelCase JSON form for every public data type, with a JSON Schema and a TypeScript type that describe it exactly.
- Without default features, a runtime-free core that builds for `wasm32-unknown-unknown`.
- Minimum supported Rust version: 1.88.

### Fixed

- Simulator: no bus or overlay names an input the document does not list. `SimBuilder::xml`, `SimServer::replace_document` and `--xml` refuse such a document, an `OperatorAction` naming an unlisted input or overlay channel is recorded as uncharacterised and changes nothing, and `Document` lists two Blank placeholders when it has fewer than two inputs so its default buses resolve.
- Continuous vMix pushes can no longer keep queued commands or gate preparation from making progress.
- `State::parse_unique` rejects child elements inside text-only state fields so adjacent text cannot be joined into a different switcher value.
- `State::parse_unique` rejects duplicate input numbers and keys, overlay, transition and mix numbers, and output type and number pairs. Input titles may repeat.
- The simulator reads each command line once and matches its first word exactly. `FUNCTIONX` and `FUNCTIONPreviewInput` are unknown commands, a FUNCTION whose name does not follow the keyword after a single space performs nothing and is uncharacterised, a repeated `XMLTEXT` or `ACTS` keyword is no longer skipped, and every line that adds an input in real time waits for the `AddInput` delay.
- The simulator records every `ACTS`, `XMLTEXT` and command form no capture shows (such as an unmodelled `ACTS` name, an `XMLTEXT` path other than `vmix/<element>` or an input attribute, or `TALLY` with arguments) as uncharacterised, as it does a FUNCTION, and `XMLTEXT` of an element with child elements answers with its text content instead of its markup.
- A queued read whose caller has stopped waiting is no longer written to vMix, so abandoned `xml` calls and timed-out `wait_for_state` reads no longer run ahead of live commands. An `unsubscribe` is still always written.
- `grafton-vmix-sim` rejects a value on a flag that takes none, so `--quiet=false` no longer turns quiet on and `--help=no` no longer prints the help.
- On a connection subscribed to tally or activators, `Client::tally` and `Client::activator` write `VERSION` with the query as a fence, deliver and count every line of the reply's shape read before the fence's reply, the reply included, as an event in wire order, and return the last of them. Before, the first such line answered the query, so a pushed change could be taken for the reply and never delivered, the answer could be a tally vMix had already superseded or another moment's deactivation edge, and the real reply arrived later as an extra event. `Client::pushes` now always equals the number of events. On a connection not subscribed to the topic, a query writes only its own line, as before. Such a line that cannot be read ends the connection, as any malformed push does. The fence relies on vMix answering pipelined commands in order, which `fenced-queries-20261207` captures.
- The simulator no longer acknowledges a function whose document edit cannot apply: a change whose element or attribute the document lacks changes nothing and is listed by `uncharacterised()`. One markup scanner now finds every element and attribute it reads or edits, so a title such as `Mic volume=`, a `>` inside a value, a comment or a nested `<mix>` no longer misdirects an edit, and a document whose markup it cannot read to its end is refused with `InvalidData`.
- The simulator performs a modelled function only with the parameters and number spellings its captures used. A request with another parameter, such as `Mix` on any function but `PreviewInput`, with a query part that is not `Key=Value`, with a repeated parameter, or with a number that has a sign or a leading zero, changes nothing and is uncharacterised. `OverlayInput9` to `OverlayInput16` are recorded as functions no capture sent.
- The simulator renumbers Program, Preview, the overlay channels and the other input numbers it holds along with the inputs when `RemoveInput` or an operator removes one, as `disposable-catalog-20261123` shows for Preview. Only that capture's removal of an input on a bus is modelled; any other is listed by `uncharacterised()` and changes nothing, and its notifications are listed while a connection is subscribed.
- The simulator performs `SetInputName` only where its capture covers it. An empty `Value`, one with a control character, a Virtual input, and the NDI input a Virtual input names change nothing and are listed by `uncharacterised()`. Titles are written with line breaks and tabs as character references so they parse back unchanged, an `XMLTEXT` reply is always one line, and an empty `Input` no longer selects an input whose title is empty.
- The simulator no longer pushes the off and on of one input for a take that moves no bus. `PreviewInput` of the input on Preview, and `OperatorAction::Preview` of it, answer with a TALLY push and no `InputPreview` event, as the captured restore steps of `events-20261123` do. `OperatorAction::Cut` of the input on Program pushes nothing, as `CutDirect` does. A transition to the input on Program, by `Fade`, `Merge`, `Zoom`, `Wipe`, `Slide`, `StingerN`, `TransitionN`, a bare `Fade` or `OperatorAction::Transition`, changes nothing and is uncharacterised. The events replay now also replays the capture's restore steps.

[Unreleased]: https://github.com/GrantSparks/grafton-vmix/commits/main
