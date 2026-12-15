# vMix over MCP

The `mcp` feature exposes the [vMix TCP client](https://docs.rs/grafton-vmix/latest/grafton_vmix/client/)
through [rmcp](https://docs.rs/rmcp/). Each switcher has its own client, command
queue and reconnect policy. Use the standalone server or
[add vMix to a Rust server](#embed-in-an-rmcp-server).

Start with [a rehearsal](#try-it-without-a-switcher), [connect to vMix](#run-the-standalone-server)
or go straight to [the tool reference](#tool-reference). Before making a live
change, check [what omission means](#defaults-that-can-change-the-shot)
and [how to verify a command](#delivery-progress-and-cancellation).

## Try it without a switcher

Build the MCP binary with `sim` and start it with `--simulate`. The server starts
a private simulator on a loopback port, connects to it before serving MCP and
stops it on exit. The switcher is named `simulator`. Connect your MCP client
to `http://127.0.0.1:9000/mcp` and ask it to check what's on Program.

```sh
cargo install grafton-vmix --locked --features mcp-http,sim --bin grafton-vmix-mcp
grafton-vmix-mcp --simulate --listen 127.0.0.1:9000
```

For stdio, configure the installed `grafton-vmix-mcp` with just
`"args":["--simulate"]`. Each launch starts with a fresh production. Use the
HTTP form to share the simulated production with other clients.

For two switchers, stop the first server and run the [Streamable HTTP example](../examples/mcp_http.rs)
from the repository root.

```sh
cargo run --locked --example mcp_http --features mcp-http,sim
```

Connect your MCP client to `http://127.0.0.1:9000/mcp`. The example starts
two private simulators called `main` and `backup`. Try the following sequence
on those simulators. Each row is one tool call.

| Tool | Arguments | What to check |
| --- | --- | --- |
| `vmix_switchers` | `{}` | Both names should be connected. |
| `vmix_status` | `{"switcher":"backup"}` | Note the current Program and Preview. |
| `vmix_inputs` | `{"switcher":"backup","query":"Camera2"}` | Check the intended shot and its number. |
| `vmix_preview` | `{"switcher":"backup","input":2}` | Only Preview should change. |
| `vmix_wait` | `{"switcher":"backup","preview":2}` | Confirm Preview before taking the shot. |
| `vmix_take` | `{"switcher":"backup","effect":"fade","input":2,"durationMs":500}` | Take the named shot on backup. |
| `vmix_wait` | `{"switcher":"backup","program":2}` | Verify the new Program. |
| `vmix_status` | `{"switcher":"main"}` | The other switcher is unchanged. |

For a stdio client, configure the following command with the repository as
the working directory. This [example](../examples/mcp.rs) adds vMix to a
studio router with its own `rundown` tool and a single private simulator.

```sh
cargo run --quiet --locked --example mcp --features mcp,sim
```

To supply your own XML document or observe the TCP traffic, run the standalone
simulator and MCP server in separate terminals. Use a dedicated port so
there is no chance of connecting to a real vMix on its default port.

```sh
cargo run --locked --features sim --bin grafton-vmix-sim -- --listen 127.0.0.1:18099 --xml fixture.xml
```

```sh
grafton-vmix-mcp --endpoint 127.0.0.1:18099 --listen 127.0.0.1:9000
```

The [simulator](simulator.md) uses captured behaviour. Some functions need
actual media, devices or licenses. Confirm behaviour on a rehearsal system
before using it on air.

## Run the standalone server

Install from crates.io with both stdio and HTTP support. Use `--features mcp`
for a smaller stdio-only build.

```sh
cargo install grafton-vmix --locked --features mcp-http --bin grafton-vmix-mcp
```

To install from a local checkout, replace `cargo install grafton-vmix` with
`cargo install --path .` at the repository root.

For one MCP client that can start a process, use stdio. The server reserves
stdout for MCP and stops on EOF. A typical client configuration is

```json
{
  "mcpServers": {
    "vmix": {
      "command": "grafton-vmix-mcp",
      "args": ["--endpoint", "studio:8099", "--read-only"]
    }
  }
}
```

For clients that connect by URL, start one server and use
`http://127.0.0.1:9000/mcp` in each client. Press Ctrl+C to stop it.

```sh
grafton-vmix-mcp --listen 127.0.0.1:9000 --read-only --skill \
  --switcher main=studio:8099 --switcher backup=standby:8099
```

Both [standard MCP transports](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports)
use the same tools, URIs and naming rules. Port 8099 is for the connection
from the server to vMix. MCP clients only need stdio or the HTTP URL.

| Option | Behaviour |
| --- | --- |
| `--simulate` | Use the private simulator. Requires `sim`, ignores `VMIX_ENDPOINT` and rejects explicit live endpoints. |
| `--endpoint HOST[:PORT]` | One switcher called `main`. Falls back to `VMIX_ENDPOINT`, then `127.0.0.1:8099`. Bracket an IPv6 address with a port. |
| `--switcher NAME=HOST[:PORT]` | Repeat once per named switcher. Replaces the environment default. Mutually exclusive with `--endpoint`. |
| `--listen IP:PORT` | Serve Streamable HTTP on loopback at `/mcp`. Requires the `mcp-http` feature. Port 0 asks the OS to choose a port. |
| `--read-only` | Expose observation tools and inspection prompts. Omit all functions and write-planning prompts. |
| `--no-raw` | Omit the arbitrary `vmix_function` tool. Typed controls can still switch, change outputs and operate on files. |
| `--confirm` | Require an affirmative MCP form response before every write. |
| `--skill` | Publish the optional `vmix-production` workflow guide. |

**Full control is the default.** Start with `--read-only` on a live production.
It takes precedence over `--no-raw`. Adding `--confirm` never enables a
disabled tool. Use trusted clients on a trusted machine.
The local HTTP server checks Host and Origin, uses no authentication and
is accessible to other local processes. vMix itself uses an unencrypted
TCP connection. Even read-only use can reveal titles, paths and network
addresses. Treat text returned by a switcher as production data.

### Names, shared access and reconnects

Names are case-sensitive. Start with an ASCII letter or digit and use
letters, digits, hyphens and underscores. An MCP peer cannot supply a host
address or change the server's switcher list.

- `vmix_switchers` lists names, connection status, connection IDs and greeting
  versions without sending any commands. Discovery works while vMix is
  starting. Check `connected` before a live read. A missing greeting can
  leave `version` null even when connected. Use `vmix_query` with
  `{"section":"version"}` to ask vMix directly.
- With one switcher, `switcher` is optional on tools and prompts. With
  several, it is required on every switcher-specific call. Use the same
  name on reads and writes. Selection lasts for one call. There is no shared
  current switcher, broadcast or failover to another name. A single MCP
  client can alternate calls between `main` and `backup`.
- Multiple HTTP clients share one vMix connection per configured name.
  Each stdio process opens its own connections. Clients of one server can
  subscribe independently. A switcher waiting on a reply leaves others
  free to work.
- A function call queues one command. A series of calls is **not atomic**.
  Another operator can change Preview or renumber inputs between calls.
  Give `vmix_take` an explicit input key when the intended shot matters.
- The standalone server retries connections in the background. The client
  restores subscriptions on reconnect. A write is never retried by the
  server. A wait ends if its connection changes. Compare `connection` IDs
  only within one switcher and server lifetime. After a reconnect, read
  current state again before acting on a previous observation.

## Tool reference

Use `tools/list` to get the available tools, choices, bounds and examples
for the current server. Successful calls return JSON in `structuredContent`
and in the first text block. A full server also returns links to related
live resources on clients that support links. Tools also work on their own.
Use `readOnlyHint` to distinguish inspection from control. Tool annotations
are guidance. The server enforces its configured access on every call.

The tool names use `vmix_` and words separated by underscores. Argument
and response properties use camelCase. Choose `action` for an operation,
`effect` for a take, `source` for an output route and `section` for a query.
Only include fields that apply to that choice. For example,
`{"effect":"cut","durationMs":500}` is invalid. Use `fade` to specify timing.
Unknown fields and explicit null arguments are rejected before a function
is sent.

The examples below use the single-switcher shorthand. Choose valid inputs,
files, buses and destinations for your own production. Examples of writes
illustrate the API and can affect live equipment.

| Tool | Example arguments | Purpose |
| --- | --- | --- |
| `vmix_switchers` | `{}` | Discover configured switchers, including disconnected ones. |
| `vmix_status` | `{}` | Read Program, Preview, overlays, mixes, recording and output flags. |
| `vmix_inputs` | `{"query":"camera","limit":10}` | Find inputs by title, number, type or key. Follow `nextOffset` with `offset`. |
| `vmix_input` | `{"input":"program"}` | Inspect one input's audio, playback, title fields and other state. |
| `vmix_tally` | `{}` | Read TALLY digits and on-air and Preview input numbers, including indirect sources. |
| `vmix_query` | `{"section":"audio"}` | Read a section, full state, XML, XMLTEXT, version, connection or activator. |
| `vmix_wait` | `{"program":3,"recording":true,"timeoutMs":2000}` | Wait until all conditions hold in one fresh snapshot. |
| `vmix_preview` | `{"input":2}` | Stage a source or step to the next or previous input. |
| `vmix_take` | `{"effect":"cut","input":2}` | Change Program, use an effect, button or stinger, or toggle fade to black. |
| `vmix_overlay` | `{"action":"show","channel":1,"input":3}` | Show, hide, toggle or clear overlays. |
| `vmix_audio` | `{"action":"setLevel","input":2,"level":65,"durationMs":250}` | Set input levels, mute, solo or route to a bus. |
| `vmix_bus` | `{"action":"setLevel","bus":"M","level":80}` | Control master, auxiliary buses, solos or headphones. |
| `vmix_manage_input` | `{"action":"rename","input":2,"name":"Guest"}` | Add, remove, rename, create a virtual input or assign a stinger. |
| `vmix_playback` | `{"action":"seek","input":2,"positionMs":1500}` | Play, pause, restart, seek or set media speed. |
| `vmix_title` | `{"action":"setText","input":3,"field":"Headline.Text","value":"Welcome"}` | Edit a title's text or image. |
| `vmix_countdown` | `{"action":"set","input":3,"seconds":60}` | Set, adjust, start, stop or pause a title timer. |
| `vmix_output` | `{"target":"streaming","action":"stop","stream":2}` | Operate recording, streaming, external or fullscreen output. |
| `vmix_route_output` | `{"slot":"output2","source":"input","input":3}` | Route an output slot. |
| `vmix_snapshot` | `{"input":2,"path":"C:\\Show\\still.png"}` | Save a frame on the vMix machine. |
| `vmix_preset` | `{"action":"save","path":"C:\\Show\\backup.vmix"}` | Save or open a production. |
| `vmix_ptz` | `{"input":6}` | Recall a virtual input's camera position. |
| `vmix_replay` | `{"action":"markInOut","beforeSeconds":10}` | Control replay playback, recording and events. |
| `vmix_function` | `{"name":"SetText","params":{"Input":3,"Value":"A + B"}}` | Send one vMix shortcut, including functions outside the typed controls. |

### Selecting a source

`vmix_inputs` searches titles, short titles, keys and types by
case-insensitive substring. It also includes an exact input number match.
Searching for `"2"` can return many rows. Use `vmix_input` with `{"input":2}`
to read just slot 2. The default page size is 25, with a maximum of 100.
Repeat the same query with `offset` set to `nextOffset` until it is null.
Each page is a fresh read.

An `input` selector accepts a positive number, key, exact title or short
title, or the strings `"program"` and `"preview"`. The same selectors work
in `vmix_wait` conditions. Choose the form that matches your intent.

| Intent | What to send | What can change |
| --- | --- | --- |
| Keep the same camera | Its `key` from an input summary | Keys survive renumbering. Recheck after removal, replacement or a preset change. |
| Use the current input in a numbered slot | A number such as `2` | Removing an earlier input can change which source this selects. |
| Use a title | The exact title or short title | vMix checks numbers and keys before titles. The first matching title or short title wins. Use a key for a numeric, duplicate or reserved title. |
| Follow the live or staged bus | `"program"` or `"preview"` | These refer to the main bus when evaluated, even when the destination is another mix. Use a fixed key to verify a specific shot. |

#### Stage and verify by key

In the [two-switcher rehearsal](#try-it-without-a-switcher), the search for
`Camera2` on `backup` finds several inputs with the same short title.
Inspect `structuredContent.inputs` and choose the `NDI` camera if you want
the direct feed. The `Virtual` rows represent other shots.

Pass the chosen row's `key` to `vmix_preview`. Use the key from your
switcher. This one comes from the simulator.

```json
{"switcher":"backup","input":"7c40a4d9-d8c2-4bdc-b349-b62c8b4edce3"}
```

The receipt in `structuredContent` tells you how the command was delivered.

```json
{
  "switcher": "backup",
  "function": "PreviewInput",
  "disposition": "acknowledged",
  "busEffect": "preview",
  "message": "vMix acknowledged the command (Completed). Verify its effect with vmix_wait or a fresh read."
}
```

To verify the shot, call `vmix_wait` with the same key in `preview`.

```json
{"switcher":"backup","preview":"7c40a4d9-d8c2-4bdc-b349-b62c8b4edce3"}
```

On success, `structuredContent.preview.key` matches the camera you chose.
Using `"preview":"preview"` here would compare Preview with itself.

### Defaults that can change the shot

Omit unused arguments. An empty string is meaningful on some commands,
such as clearing title text or restoring an input's default name.

| Operation | When a field is omitted |
| --- | --- |
| Take | `{"effect":"cut"}` takes the current Preview. An explicit `input` stages that source and takes it in one command. Cut and timed transitions swap the buses. `cutDirect` and `activeInput` require a target and leave Preview in place. |
| Transition | Omit `durationMs` to use vMix timing. `{"effect":"button","button":1}` uses that button's effect, timing and Preview. |
| Mix | Omit `mix` for the main mix (1). In `vmix_wait` it scopes only the Program and Preview conditions. |
| Streaming | Omitting `stream` affects **all destinations**. Supply 1, 2 or 3 for one destination. |
| Snapshot | Omitting `input` captures Program. Omitting `path` opens a save dialog on the vMix machine. File paths for snapshots, presets, media and images are local to that machine. |
| Title | Omit `field` for the default field. Use an exact name such as `Headline.Text` or a zero-based index. |
| Overlay wait | `{"overlay":{"channel":1}}` waits for an empty channel. Add `"input":2` inside `overlay` to wait for that source. |

### Reading results and reusing values

- Read `structuredContent` by field name. A null observation means the
  value is unavailable or the slot is empty. In particular, a null
  `streaming` flag gives no evidence that streaming has stopped.
- `vmix_status` and `vmix_wait` report the overall `streaming` flag.
  If you start stream 2 while stream 1 is live, a wait for
  `{"streaming":true}` can succeed immediately. Check the specific
  destination before reporting that it is live.
- `vmix_status` and a successful `vmix_wait` have the same shape.
  `program`, `preview`, extra mixes' buses, active overlays' `input` and
  `vmix_inputs.inputs[]` use the same compact input summary. Pass that
  object's `key` or `number` to the next tool. `vmix_input.input` adds
  playback details, audio routing and title fields.
- Use `vmix_tally.onAir` for the input numbers contributing to the live
  picture, including indirect sources. Program takes precedence in TALLY,
  so a source on both buses can be missing from the tally's `preview` list.
- `input.audio.level`, `master.level` and each bus's `level` use the 0–100
  fader scale. Pass a level to `setLevel`. vMix commands round to the
  nearest whole position. `amplitude` is the underlying linear percentage.
  Setting `vmix_audio` with a bus adjusts that input's contribution.
  `vmix_bus` adjusts the whole bus. Use `M` for master and `A`–`G` for
  auxiliaries. Fades with `durationMs` apply to the main input fader or
  an auxiliary bus. Omit it for the master or a per-bus input level.
- Use `durationMs`, `positionMs` and `timeoutMs` for whole milliseconds.
  Countdown `seconds` and replay `beforeSeconds` are whole seconds.
  Playback and replay both use `{"action":"setSpeed","speed":0.5}` for
  half speed. Add `input` for playback. The ranges are 0.1–4 for playback
  and 0–1 for replay. Replay event lists use 0–19. For `playEvent`,
  event 0 selects the bottom of the list.
- The `outputs` section gives a routable `slot` or null, and a `source`
  such as `program`, `input` or `mix`. An output's recorded input number
  can outlive that input or refer to its old position. Recheck the
  current input list before reusing it.
- For overlays, `hide` uses the transition out and `off` clears the
  channel immediately. Prefer explicit show, hide, start or stop actions
  when available. A toggle depends on state at the moment it runs.

### Raw shortcuts

`vmix_function` uses the original [vMix shortcuts](https://www.vmix.com/help29/TCPAPI.html).
Send just the function name and literal parameter values. The library
encodes each value once. An object is sent in sorted key order. Use
`"params":[{"key":"Input","value":3},{"key":"Value","value":"A + B"}]`
to preserve order or repeat a key. Use the original vMix parameter names
and numbering here. Typed mixes, streams, overlay channels, stingers and
transition buttons start at 1. Raw mix and streaming parameters start at 0.

### Delivery, progress and cancellation

Check the MCP response before reading a result. A missing or disabled tool
can produce a protocol error. A validation or vMix failure on an available
tool sets `isError` and includes an explanation. Read failures can be text
only. Completed function calls return a structured receipt even when
`isError` is true.

Use `disposition` for control flow. The `message` is for people.
`busEffect` describes what the function is expected to do to Program or
Preview. It can be null, and it cannot tell you whether a visible change
actually happened. When validation fails before a target or function is
known, `switcher` or `function` can also be null.

| Disposition | Meaning |
| --- | --- |
| `acknowledged` | vMix answered `FUNCTION OK`. Some effects take time, and vMix can acknowledge unknown functions. Verify with a fresh read. |
| `unsent` | The server did not send the command. Check the arguments, connection, confirmation or guard. |
| `rejected` | vMix returned an error for the command. |
| `outcomeUnknown` | The function may have run. Check live state before considering another write. |

`vmix_wait` accepts Program and Preview conditions, an overlay channel and
optional input, or flags such as `streaming`, `recording` and `fadeToBlack`.
All supplied conditions must hold together in a fresh, structurally valid
snapshot on the same connection. For example, after staging input 2, call
`vmix_wait` with `{"preview":2}`. After a cut to the same shot, verify
`{"program":2}`. A matching observation cannot establish which operator
caused the change.

The default timeout is 3000 ms, with a supported range of 1–30000 ms.
Pass a progress token in the request metadata for elapsed-time updates
in seconds. A timeout reports the last valid observation when available.
It leaves the switcher alone. Check state before deciding whether to retry.

Cancellation can prevent a queued function from being written. It cannot
recall a command already sent. If you stop waiting for a response, read
the switcher before deciding what to do next.

## Resources, prompts and subscriptions

Read `vmix://switchers` for the directory. Every other live URI includes
the configured name, even on a single-switcher server. For example,
`vmix://switchers/main/status` is the same address whether or not a backup
is configured. With `--simulate`, use `vmix://switchers/simulator/status`.
On protocol versions with cache hints, live reads are private with a zero
cache lifetime. Treat each result as an observation at the time of the read.

| Path under `vmix://switchers/{switcher}/` | Data |
| --- | --- |
| `status`, `tally`, `connection`, `version` | Production overview, on-air inputs, connection details or version text |
| `inputs`, `inputs/{input}` | All input summaries or a single input's details |
| `audio`, `overlays`, `transitions`, `mixes`, `outputs`, `dynamic` | Individual state sections |
| `state`, `xml` | Full parsed state or original XML, both potentially large |
| `activators/{name}`, `xmltext/{path}` | An ACTS value or an XMLTEXT query |

Encode a template value as one URI path segment. For example,
`vmix://switchers/main/xmltext/vmix%2Factive` reads the active input.
Tool-only clients can call `vmix_query` with
`{"section":"xmlText","path":"vmix/active"}` or
`{"section":"activator","name":"InputPreview"}`.

### Matching tools to resources

A scoped tool includes the `switcher` name in its result. The resource URI
already identifies the switcher. For instance, `vmix_status` returns
`switcher` plus the fields of the `status` resource. `vmix_query` returns
`switcher`, `section` and `value`. The last field is the data you would
get by reading the resource. Parse JSON resources by their MIME type.
Version, XML and XMLTEXT are text. A resource link points to a fresh read,
which can differ from the observation that produced the link.

Use `state` when you need the full [Rust state model](https://docs.rs/grafton-vmix/latest/grafton_vmix/state/struct.State.html)
as JSON. It preserves the library's field names and input numbers.
For example, the state uses `position` and `duration` in milliseconds,
while `vmix_input` uses `positionMs` and `durationMs`. The `xml` resource
preserves the original vMix document, including unmodelled fields.

### Keeping a view current

Subscribe to `connection`, `tally`, `status` or an individual activator.
Read the current value after subscribing. Updates contain the URI, so
re-read it when notified. Multiple changes can occur between reads.
Status updates come from tally and activator events, so an XML-only change
may have no notification. Use `vmix_wait` when a specific condition matters.
The server shares the TCP subscriptions with other listeners and restores
them on reconnect. A Rust application's own subscriptions remain in force.

Clients using the 2026-07-28 protocol can request URIs across switchers in
one `subscriptions/listen` and check the acknowledged filter. Cancel the
request to stop listening. Session-based clients can use
`resources/subscribe` and `resources/unsubscribe` with individual URIs.

### Preparing a change

`vmix_preflight` and `vmix_check_input` review a production or input.
`vmix_prepare_take` and `vmix_prepare_title` plan a change. Each prompt
embeds one live snapshot and sends no functions. Use `completion/complete`
on a prompt or template to find switcher names, inputs, effects, title
fields, activators and XML paths. Include `switcher` in the completion
context on a multi-switcher server and `input` for title fields.
Prompt arguments are strings, including numeric selectors such as `"2"`.
Completing a resource's input by title returns its number for use in the
URI. Prompt completion prefers a title that resolves to the intended
input. If another input shadows it, the suggestion is a number.

With `--skill`, clients supporting the [MCP skills extension](https://skills.extensions.modelcontextprotocol.io/)
can use `skills/list`, `skills/get` and `resources/directory/read`. Other
clients can read `skill://grafton/vmix-production/SKILL.md` as Markdown.
The guide is built into the crate and needs no filesystem access.

## Embed in an rmcp server

Enable `mcp` on the library. For the HTTP helpers, use `mcp-http`, which
also enables `mcp`.

```toml
[dependencies]
grafton-vmix = { version = "1.1.1", features = ["mcp"] }
```

Import the SDK through `grafton_vmix::mcp::rmcp` to share the server's
handler and router types. If you depend on rmcp directly, allow 3.15 or
a later compatible 3.x release. Version 1.1.1 enables rmcp's `skill-digest`
feature automatically. If your lockfile still selects grafton-vmix 1.1.0,
run `cargo update -p grafton-vmix` after relaxing any older exact pins.

A server takes ownership of cheap `Client` clones. Connecting them and
choosing their timeouts and reconnect policy stay with your application.

If your application enables rmcp's `local` feature, use `mcp` and run
the handler inside a Tokio `LocalSet`. This allows hosts with thread-local
state. For `mcp-http`, use the standard multithread-capable rmcp build.
rmcp disables its Tower HTTP service when `local` is enabled. Cargo
combines features requested by dependencies on the same rmcp version.

```rust
use grafton_vmix::{
    Client,
    mcp::{Access, SwitcherError, VmixServer, rmcp::ServerHandler},
};

fn studio(
    host: impl ServerHandler,
    main: Client,
    backup: Client,
) -> Result<impl ServerHandler, SwitcherError> {
    let vmix = VmixServer::from_switchers([("main", main), ("backup", backup)])?
        .access(Access::Typed)
        .workflow_skill(true)
        .guard(|name, _connection, function| {
            if name == "main" && function.name() == "OpenPreset" {
                return Err("Preset changes are locked on main.".into());
            }
            Ok(())
        });
    Ok(vmix.mount_on(host))
}
```

- Use `VmixServer::new(client)` for a single switcher called `main`.
  `from_switchers` also accepts a single custom name. Both produce the
  same type with the same policy methods.
- To serve just vMix, use rmcp's `ServiceExt::serve`, or
  `serve_local_http` with a loopback listener and a shutdown future.
  `http_service(config)` returns rmcp's Tower service for an existing
  application. For a remote deployment, authenticate callers, configure
  allowed hosts and origins and use TLS.
- Use `mount_on(handler)` for an existing `ServerHandler`, including one
  using rmcp macros. Use `mount_on_router(router)` for a
  `rmcp::handler::server::router::Router`. Both return a `ServerHandler`.
  Reserve names beginning with `vmix_` and URIs beginning with `vmix://`.
  The optional workflow also reserves `skill://grafton/vmix-production`.
  The host keeps its identity, handlers, instructions and pagination.
  In a mixed subscription, process only your own URIs.
- For a subset, merge `vmix.tool_router()` into your `ToolRouter` or
  `vmix.prompt_router()` into your `PromptRouter`. The routers capture the
  configured clients and need no fields on your host. Advertise the
  capabilities you implement. Standalone tool routes omit resource links.
- Configure policies before exporting routers. Clone a configured
  `VmixServer` **once per MCP session**. The clone shares the clients and
  pending confirmations and starts with its own subscriptions. With an
  HTTP factory, keep the configured server outside the factory and call
  `vmix.clone().mount_on(host)` inside it.

### Access and confirmation

| Rust setting | Standalone option | What the client sees |
| --- | --- | --- |
| `.access(Access::ReadOnly)` | `--read-only` | Inspection tools and prompts, resources and updates |
| `.access(Access::Typed)` | `--no-raw` | Also typed writes and planning prompts |
| `.access(Access::Full)` | Default | Also the arbitrary shortcut tool |
| `.require_confirmation(true)` | `--confirm` | Each permitted write needs approval |
| `.workflow_skill(true)` | `--skill` | The workflow skill and its Markdown resource |

The last `.access(...)` call on a Rust handler selects its mode. Clones and
routers already handed out keep their policy. A `.guard(...)` check runs on
the vMix I/O task at the front of the queue. Keep it short and nonblocking.
Guard refusals go back to the MCP peer, so keep their messages suitable
for that audience.

Apply authentication and authorization around the combined service.
Mounted vMix requests use the vMix routes directly. An access check
inside your host's original `call_tool` will only see host tool calls.

Confirmation requires MCP form elicitation and an explicit yes. Clients
without form support can still read state. Their writes are `unsent`.

- Session-based clients answer `elicitation/create` during the call.
- With the 2026-07-28 protocol, handle `input_required` before expecting a
  receipt. Display the tool arguments alongside the question. To approve,
  repeat the same call with the returned `requestState` and the accepted
  `confirm` response containing `{"confirm":true}`. The first round sends no
  function. Use the SDK's elicitation flow to decline or cancel.

An approval is single-use and expires after two minutes, including time
spent in the queue. Changing the switcher, tool, encoded function or
connection invalidates it. Other operators can still change the scene
during confirmation. A guard runs after approval. The peer supplies the
answer, so use separate authentication and authorization.

## Compatibility

The MCP interface starts in grafton-vmix 1.1. The crate version and the
MCP protocol version serve different purposes. Let your SDK negotiate
the protocol, check advertised capabilities and list the available tools.
Treat tool and prompt names, existing argument meanings, receipt fields
and resource URIs as public API. Clients should tolerate additional
tools, fields and resources. Avoid relying on list order or human-readable
descriptions, examples and messages. For Rust integrations, use the rmcp
re-export to share the handler and router types used by this crate.
