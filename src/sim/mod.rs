//! A TCP server that speaks the vMix TCP API as vMix 29.0.0.47 does, for
//! testing any vMix client without a switcher.
//!
//! # Fidelity
//!
//! The simulator reproduces what captured vMix 29.0.0.47 sessions show: the
//! banner, the reply to every command and modelled FUNCTION, the order and
//! timing of subscribed `TALLY` and `ACTS` pushes, and the exact XML state
//! document after each change. The repository's
//! [conformance guide](https://github.com/GrantSparks/grafton-vmix/blob/main/docs/simulator.md)
//! describes the capture fixtures and what the replay tests check.
//!
//! It models only what a capture shows. A request no capture characterises,
//! such as an unknown function or a modelled function with parameters or
//! spellings no capture used, receives the reply vMix gives every unknown
//! function, `FUNCTION OK Completed`, changes nothing, and is recorded:
//! [`SimServer::uncharacterised`] lists it. A test that passes while that
//! list is not empty relied on behaviour nobody captured.
//!
//! The simulator shares no code with the rest of this crate: it is the
//! client's independent test oracle.
//!
//! It keeps the switcher's state as the state document's text and edits it
//! in place, so every byte a change does not touch is served as captured.
//! One markup scanner finds what each read and edit names: an element by its
//! place under its parent, from the root `<vmix>`, and an attribute by its
//! whole name among its start tag's attributes. Comments are not elements,
//! and a `>` or an attribute name inside a quoted value is text. The
//! simulator therefore serves only a document that starts with `<vmix>` and
//! that the scanner reads to its end: start, end and self-closing tags,
//! comments, and attributes written `name="value"` or `name='value'`, with
//! nothing but whitespace and comments around the root. Starting with any
//! other document, or replacing the document with one, fails with
//! [`DocumentError`].
//!
//! # Starting a simulator
//!
//! [`SimServer::start`] serves [`BASELINE_XML`], a state document captured
//! from a read-only session, on `127.0.0.1` at a port the system chooses,
//! with a [real-time clock](ClockMode::RealTime).
//! [`SimServer::builder`] chooses the document, the address, the clock, the
//! [capture variants](#capture-variants) and what is recorded, and
//! [`Document`] builds small documents. The server must be started inside a
//! Tokio runtime; dropping it closes the listener and every connection.
//!
//! ```
//! use grafton_vmix::sim::SimServer;
//! use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
//! use tokio::net::TcpStream;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let sim = SimServer::start().await?;
//! let stream = TcpStream::connect(sim.local_addr()).await?;
//! let mut stream = BufReader::new(stream);
//!
//! let mut line = String::new();
//! stream.read_line(&mut line).await?;
//! assert_eq!(line, "VERSION OK 29.0.0.47\r\n");
//!
//! stream
//!     .get_mut()
//!     .write_all(b"FUNCTION PreviewInput Input=2\r\n")
//!     .await?;
//! line.clear();
//! stream.read_line(&mut line).await?;
//! assert_eq!(line, "FUNCTION OK Completed\r\n");
//! assert_eq!(
//!     sim.functions().await,
//!     ["PreviewInput Input=2"]
//! );
//! assert!(sim.uncharacterised().await.is_empty());
//! # Ok(())
//! # }
//! ```
//!
//! # Commands
//!
//! A command is one line ending in LF or CRLF; a line without its ending is
//! not answered (`edges-20261123`). Every reply line ends in CRLF.
//!
//! The keyword is the line's first word, everything before its first
//! whitespace, matched exactly, case included: `FUNCTIONX` and `function`
//! are unknown, and so is a line that starts with whitespace. Every capture
//! separates the keyword from what follows with a single space, as the table
//! does.
//!
//! | Command | Reply | Capture |
//! |---|---|---|
//! | *(connect)* | `VERSION OK 29.0.0.47` | every session |
//! | `VERSION` | `VERSION OK 29.0.0.47` | `edges-20261123` |
//! | `XML` | `XML <length>`, then the state document of that many bytes, ending in CRLF | `readonly-20261123` |
//! | `XMLTEXT <path>` | `XMLTEXT OK <value>` for `vmix/<element>` or `vmix/inputs/input[<n>]/@<attribute>`; `XMLTEXT ER XML Entry Not Found` when the document has no such entry | `disposable-readonly-20261123` |
//! | `TALLY` | `TALLY OK <digits>`: one digit per input number, `1` on air (on Program, on an overlay channel or fading in), `2` on Preview, `0` otherwise. The NDI input a Virtual input's short title names shares that input's `1` or `2`; the Colour input `CreateVirtualInput` made one from shares none (`virtual-preview`, `virtual-program` in `added-inputs-20261208`) | `disposable-readonly-20261123`, `events-20261123`, `edges-20261123` |
//! | `ACTS Input`, `ACTS InputPreview`, `ACTS Overlay<n>` | `ACTS OK <name> <input> 1`, or `ACTS ER No Input` for an empty bus or channel | `disposable-readonly-20261123` |
//! | `SUBSCRIBE TALLY` | `SUBSCRIBE OK TALLY Subscribed`, then `TALLY OK <digits>`; a `TALLY OK` push follows each tally change | `catalog-20261123` |
//! | `SUBSCRIBE ACTS` | `SUBSCRIBE OK ACTS Subscribed`; `ACTS OK` pushes follow | `catalog-20261123` |
//! | `UNSUBSCRIBE TALLY`, `UNSUBSCRIBE ACTS` | `UNSUBSCRIBE OK TALLY Unsubscribed`, `UNSUBSCRIBE OK ACTS Unsubscribed` | `disposable-readonly-20261123` |
//! | `FUNCTION <name> <query>` | `FUNCTION OK Completed`, or `FUNCTION ER <message>`: see [Functions](#functions) | |
//! | `QUIT` | `QUIT OK Bye`, then the connection closes | `edges-20261123` |
//! | a first word that is no keyword above | `<first word> ER Unknown Command` | `edges-20261123` |
//!
//! Queries report the switcher as clients observe it: see
//! [`ObservationDelay`].
//!
//! # Functions
//!
//! A FUNCTION's name follows the keyword after a single space, and its
//! query, if any, follows the name after another. The query is
//! `&`-separated `Key=Value` pairs, decoded as vMix decodes them: `+` is a
//! space, then `%XX` escapes. A function takes only the parameters its
//! captures sent, which the table and the notes after it name: each once,
//! its key matched exactly, case included. A number, in a function's name,
//! a `Duration`, a fade time or a level, is plain, as every capture writes
//! one: ASCII digits without a sign or a leading zero. The reply comes
//! first; each effect applies its delay after the reply, and pushes for it
//! follow the reply. The audio functions but `SetVolumeFade` and
//! `SoloAllOff` are the exception: as `gaps-20261206` shows, they change the
//! switcher before the reply, and their events precede it. Captures are
//! directories under `tests/corpus/29.0.0.47/`, and quoted names are their
//! scenarios.
//!
//! `Input` names an input, and vMix reads it as the first of these it can
//! be.
//!
//! A number, as .NET reads an `i32`: ASCII digits behind a plus sign, a
//! minus sign or neither, with white space before or after, which is U+0009
//! to U+000D and the space. So `+1`, `01`, ` 1`, `1 ` and `1` behind a tab
//! each name input 1, and `1.0`, `0x1`, `1` behind a no-break space and
//! `2147483648` are no number (the scenarios named `output2-input-…` in
//! `output-parameters-20261208`, and `title-past-largest-number` in
//! `added-inputs-20261208`). Two numbers are no input's: 0 is the input on
//! Preview and -1 the input on Program, which is what vMix's developer
//! documentation says of every `Input`: "0 can be used for Preview and -1
//! for Active". `bus-inputs-20261208` shows it in `SetVolume`,
//! `PreviewInput`, `CutDirect`, `ActiveInput`, `AudioOn` and
//! `OverlayInput1In`, in the scenarios named `…-input-zero` and
//! `…-input-minus-one`, and the simulator reads the two numbers so in every
//! function that reads an `Input`: the transition buttons read none. For a
//! `SetOutput…` function they are the Preview and Output sources themselves,
//! as the table says. Any other number names the input with that number, or
//! none. No number is read as a key or a title, 0 and -1 included: an input
//! titled `24`, `0` or `-1` is not the one those name (`title-later-number`,
//! `title-earlier-number`, `title-unlisted-number`, `title-zero` and
//! `title-minus-one` in `added-inputs-20261208`).
//!
//! Otherwise a GUID, as .NET reads one once the white space around it is
//! trimmed: 32 hexadecimal digits in either case, with hyphens or without,
//! in braces or in parentheses, or as `{0x…,0x…,0x…,{0x…,…}}` (the scenarios
//! named `output2-input-key…`). It names the input with that key, or none,
//! and never a title (`title-later-key`, `title-earlier-key`,
//! `title-unlisted-key`).
//!
//! Otherwise a text, which names the first input in document order whose
//! title or short title it is, as written (`title-shared`, `title-blank`,
//! `title-earlier-short-title`, `title-earlier-long-title`;
//! `output2-input-title-other-case` in `output-sources-20261207`). vMix
//! writes every key as a GUID. Where a document written by hand holds a key
//! that is none, a text names the input with that key, in either ASCII
//! case, before any title: no capture can show such a key. A blank
//! `Input` is such a text: a single space named the input titled with a
//! single space (`title-blank`), and no input in a document without one
//! (`output2-input-blank` in `output-parameters-20261208`). An empty `Input`
//! names no input.
//!
//! The .NET parsers may read spellings that no capture sent: a number
//! followed by NUL characters, or the hexadecimal fields of a GUID behind
//! `0X`, in fewer digits than a field holds, or with white space among them.
//! Each is a text here.
//!
//! What a function does without `Input`, or with one that names no input,
//! is the function's own: the table and the list after it say what the
//! captures show, and every other case is in
//! [Uncharacterised requests](#uncharacterised-requests).
//!
//! | Function | Effect | Delay | Capture |
//! |---|---|---|---|
//! | `PreviewInput Input=<i>` | `<i>` on Preview; with `<i>` already there, the reply and a TALLY push only, with no `InputPreview` event. Without `Input`, the input on Preview, which is there already | none | `preview` in `drive-20261123-corrected`; with `Mix=0`, `main-mix` in `edges-20261123`; the restore steps of `events-20261123` for `<i>` already on Preview; `preview-input-missing` in `bus-inputs-20261208` |
//! | `ActiveInput Input=<i>` | `<i>` on Program at once, Preview as it was, with the `Input` events and the TALLY push of a cut; with `<i>` already there, the reply and a TALLY push only. Without `Input`, the input on Preview | none | `active-input-number`, `active-input-zero`, `active-input-minus-one`, `active-input-missing` in `bus-inputs-20261208` |
//! | `PreviewInput` or `ActiveInput` with `Input=<i>&Mix=<m>`, `<m>` from 1 | acts on the mix the document numbers `<m> + 1`: `PreviewInput` puts `<i>` on its preview, with `ACTS OK InputPreviewMix<m + 1> <old> 0` and `… <i> 1`, and `ActiveInput` makes `<i>` what it shows, its `<active>`, with the same events of `InputMix<m + 1>`. Each then pushes TALLY with the main mix's digits, which do not change. An `<i>` that reads as 0 or -1 is still the input on the main mix's Preview or Program | none | `preview-input-mix`, `preview-input-zero-mix`, `preview-input-minus-one-mix`, `active-input-mix` in `bus-inputs-20261208` |
//! | `CutDirect Input=<i>` | `<i>` on Program. Without `Input`, the input on Preview | 20 ms | `cut` in `drive-20261123-corrected`, `cut-events` in `events-20261123`; `cut-direct-input-missing` in `bus-inputs-20261208` |
//! | `Cut` | swaps Program and Preview | 20 ms, or 50 ms with [`BareCutTiming::Late`] | `cut-swap` in the `outputs-*` captures |
//! | `Cut Input=<i>` | stages `<i>` on Preview unless it is there, then swaps Program and Preview | staging: none; swap: as `Cut` | `gaps-20261206`, `contracts-switching-20261206` |
//! | `Fade`, `Merge`, `Zoom`, `Wipe`, `Slide` with `Input=<i>&Duration=<ms>` | stages `<i>` on Preview, adds it to the Program tally, then swaps the buses | `<ms>` | the scenario of each name in `drive-20261123-corrected`; `cut-during-fade-20261123` |
//! | `Fade`, `Merge`, `Zoom`, `Wipe`, `Slide` with `Input=<i>` and no `Duration` | stages and takes `<i>` independently of the transition buttons' durations. [`StartedTransitionTallies`] selects the first TALLY for `Fade`, `Merge` and `Zoom` | 500 ms | `gaps-20261206`, `contracts-switching-20261206` |
//! | `Fade` without `Input` | transitions the input on Preview, over `Duration` or 500 ms | `<ms>`, or 500 ms | `fade-without-input`, `fade-without-input-or-duration` in `gaps-20261206` |
//! | `Transition1` to `Transition4` | transitions the input on Preview with the button's duration; `Input` and `Duration` are ignored | the button's duration | `slot-ignores-parameters` in `drive-20261123-corrected` |
//! | `Stinger1` to `Stinger4` with `Input=<i>` | without a GT source, transitions to `<i>` | 500 ms | `stinger-unconfigured` in `drive-20261123-corrected` |
//! | `SetStingerGTInput1 Input=<gt>` then `Stinger1 Input=<i>` | runs the GT title fixture's stinger: see [GT stinger](#delays) | phases to 1141 ms | `media-title-stinger-20261123`, `media-title-stinger-repeat-20261123`, `media-stinger-target-20261123` |
//! | `SetVolume Input=<i>&Value=<0-100>` | sets the fader; the document records the gain, the level's fourth power; `ACTS OK InputVolume <i> <gain / 100>`. Without `Input`, the fader of the input on Preview | before the reply | `volume` in `drive-20261123-corrected` and `gaps-20261206`; `volume-input-missing` in `bus-inputs-20261208` |
//! | `SetVolumeFade Input=<i>&Value=<level>,<ms>` | steps the fader once a frame, a thirtieth of a second, by `(<level> − start) · (1000/30) / <ms>` in single precision until it reaches `<level>`; publishes the level, in the document and as `ACTS OK InputVolume <i> <gain / 100>`, whenever it changed since the last publish; the first publish of `<level>` ends the fade, and a fade to the fader's level publishes nothing | publishes: 45 ms, then every 110 ms | `volume-fades-20261206`; `volume-fade` in `drive-20261123-corrected` and `gaps-20261206` |
//! | `SetMasterVolume Value=<0-100>`, `SetHeadphonesVolume Value=<0-100>` | sets the master bus level; `ACTS OK MasterVolume <gain / 100>` or `ACTS OK MasterHeadphones <gain / 100>`, the headphones event again after the reply | before the reply | `master-volume`, `headphones-volume` in `drive-20261123-corrected` and `gaps-20261206` |
//! | `AudioOn Input=<i>`, `AudioOff Input=<i>`, `Audio Input=<i>` | unmutes, mutes or toggles `<i>`; `ACTS OK InputAudio <i> <1 on, 0 muted>`. `AudioOn` without `Input` unmutes the input on Preview | before the reply | `audio-off`, `audio-toggle` in `gaps-20261206`; the restoration commands of `drive-20261123-corrected`; `audio-input-missing` in `bus-inputs-20261208` |
//! | `SoloOn Input=<i>`, `SoloOff Input=<i>`, `Solo Input=<i>` | solos, unsolos or toggles `<i>`; `ACTS OK InputSolo <i> <1 or 0>` | before the reply | `solo-on`, `solo-toggle` in `gaps-20261206` |
//! | `SoloPFL Input=<i>` | toggles `soloPFL` of `<i>` only; no event | before the reply | `solo-pfl` in `gaps-20261206` |
//! | `SoloAllOff` with one input soloed | `ACTS OK InputSolo <i> 0`, then unsolos `<i>` | event: at the reply; solo: 50 ms | `solo-all-off` in `gaps-20261206` |
//! | `MasterAudioOn`, `MasterAudioOff`, `MasterAudio` | unmutes, mutes or toggles the master bus; `ACTS OK MasterAudio <1 on, 0 muted>` | before the reply | `master-audio-off`, `master-audio-toggle` in `gaps-20261206` |
//! | `AudioBusOn Input=<i>&Value=<A-G>`, `AudioBus` alike, of a bus the document does not list | `ACTS OK InputBus<A-G>Audio <i> 1`; nothing changes | before the reply | `input-bus-on`, `input-bus-toggle` in `gaps-20261206` |
//! | `OverlayInput<n>In Input=<i>`, `<n>` from 1 to 8 | `<i>` on overlay channel `<n>`. Without `Input`, the input on Preview | none | `overlay-in` in `events-20261123`; `overlay-input-missing` in `bus-inputs-20261208`; `overlay` in `xml-pushes-20261208` |
//! | `OverlayInput<n> Input=<i>` | toggles `<i>` on channel `<n>` | on: none; off: 530 ms | `overlay-toggle` in `events-20261123` |
//! | `OverlayInput<n>Out` | clears channel `<n>` | 530 ms | `overlay-out` in `events-20261123` |
//! | `OverlayInput<n>Off` | clears channel `<n>` | none | `overlay-off` in the `outputs-*` captures |
//! | `OverlayInputAllOff` | clears every channel | none | `all-overlays-off` in `events-20261123`; `overlay` in `xml-pushes-20261208` |
//! | `FadeToBlack` | toggles Fade to Black | on: 20 ms, or none with [`FadeToBlackOnTiming::Immediate`]; off: none | `fade-black-on`, `fade-black-off` in the `outputs-*` captures |
//! | `StartStreaming` with streaming off and unconfigured | `ACTS OK Streaming 0`, or nothing with [`UnconfiguredStreamingNotification::Silent`] | 575 ms | `streaming-start-unconfigured` in the `outputs-*` captures |
//! | `StopStreaming` with streaming off | nothing | | `streaming-stop-idle` in the `outputs-*` captures |
//! | `AddInput Value=Colour\|<colour>` | adds a Colour input titled `Colour`, replacing the first Blank input or after the last, and pushes TALLY; a Blank input an output shows is not replaced (see Uncharacterised requests) | none; in real time the reply waits 125 ms | `catalog-20261123`, `disposable-catalog-20261123`; `added`, `later-added` in `added-inputs-20261208` |
//! | `CreateVirtualInput Input=<i>`, `<i>` a Colour input, in a document without a Blank input | adds a Virtual input after the last input, with `<i>`'s title as its short title and that title behind `Virtual - ` as its title, and pushes TALLY | none; in real time the reply waits 125 ms | `virtual-created` in `added-inputs-20261208` |
//! | `SetInputName Input=<i>&Value=<name>` | names `<i>`: its title and short title are its name, and for a Virtual input `CreateVirtualInput` made its short title is its name and its title that name behind `Virtual - `. An empty `<name>` takes the input's own name away, which leaves the name vMix gives it: `Colour` for a Colour input, and for such a Virtual input the title of the input it was made from. That name sent as `<name>` changes nothing. A Virtual input without a name of its own is retitled whenever its source is. No push | none | `catalog-20261123`; `title-shared`, `title-blank`, `title-reset`, `virtual-created`, `virtual-title` in `added-inputs-20261208` |
//! | `RemoveInput Input=<i>` | removes `<i>`, renumbering later inputs, with `ACTS OK InputPlaying <i> 0` and, later, a TALLY push; Program, Preview, the overlay channels and every other held input number follow their inputs, while a row of `<outputs>` keeps its number and so names another input, or none; a Virtual input made from `<i>` stays as it is; Blank inputs keep two listed; an input on a bus is removed only as `disposable-catalog-20261123` shows, and no removal takes away or renumbers an input on a bus of another mix or one a `SetVolumeFade` is moving (see Uncharacterised requests) | 65 ms, the TALLY push 85 ms after that; behind a removal still to come, 200 ms after it | `catalog-20261123`, `disposable-catalog-20261123`; `output2-renumbered`, `output2-removed` in `added-inputs-20261208` |
//! | `SetText Input=<i>&SelectedName=<field>&Value=<text>` | sets a text field the input has | none | the `media-*` captures |
//! | `SavePreset Value=<path>`, `OpenPreset Value=<path>` | saves the document; reopens a saved project | none | `project-20261123`, `project-colour-20261123`, the `media-*` captures |
//! | `SetOutput2`, `SetOutput3`, `SetOutput4`, `SetOutputExternal2`, `SetOutputFullscreen`, `SetOutputFullscreen2` with `Value=<source>` | the output's row in `<outputs>` shows the source and nothing of the one before it: `Output`, `Preview`, `MultiView` or `Replay`; `Input`, with `Input=<i>`, the row carrying `inputNumber="<i's number>"`; `Mix`, with `Mix=<m>`: see below. `Value` names its source in either ASCII case, and any other `Value`, an empty one included, shows `Preview`. `Value=Input` shows `Preview` with an `Input` that reads as 0 or with none, and `Output` with one that reads as -1; and an `Input` or `Mix` the `Value` does not read is ignored. `SetOutput2` to `SetOutput4` set the rows of type `output` numbered 2 to 4, `SetOutputExternal2` the row `SetOutput2` sets, and the fullscreen functions the rows of type `fullscreen` numbered 1 and 2. No push | none | `output-sources-20261207`: Preview and an input, an NDI camera, for each function, every other source for `SetOutput2`; `output-parameters-20261208`: how `SetOutput2` reads `Input` and `Mix`; `output2-virtual` in `added-inputs-20261208`: a Virtual input |
//!
//! `Value=Mix` reads `Mix` as a number, as an `Input` is read, and as 0
//! without one or with one that reads as no number, such as `1.0` or
//! `2147483648`. What the row then holds is not always a mix. 0 to 59 is
//! that mix, `source="Mix" mix="<m>"`, listed or not. 60 to 1000 is an
//! input, the one numbered 59 less, listed or not:
//! `source="Input" inputNumber="<m − 59>"`; the capture sent 60 to 64, 81 to
//! 100, 127, 128, 255, 256 and 1000, and the simulator reads the numbers
//! between them by the same rule. -1 to -8 is a number where the source's
//! name goes, `source="39"` down to `source="32"`. 2147483647 is refused
//! with `FUNCTION ER Arithmetic operation resulted in an overflow.`
//! (`output2-mix-sweep`, `output2-mix-negative-sweep`, `output2-mix-largest`
//! and the other scenarios named `output2-mix-…` in
//! `output-parameters-20261208`).
//!
//! Gains are written as vMix writes single-precision numbers, to seven
//! significant digits: `6.25`, `0.4822529`, `1E-05`.
//!
//! These requests change nothing, as their captures show, and are not
//! recorded as uncharacterised:
//!
//! - an `Input` that names no input, in `SetVolume` with a whole level or
//!   a decimal one, `PreviewInput`, `CutDirect`, `ActiveInput`, `AudioOn`,
//!   `OverlayInput<n>In` and a `SetOutput…` function with `Value=Input`: an
//!   empty one and the number of no input in the scenarios named
//!   `…-input-empty` and `…-input-unlisted` of `bus-inputs-20261208`,
//!   `Input=99` in `missing-preview-input` of `drive-20261123-corrected`,
//!   and every spelling that names no input in
//!   `output-parameters-20261208`;
//! - `PreviewInput` for a mix the document does not list (`Mix=99` in
//!   `missing-mix` of `edges-20261123`, `Mix=2` in `preview-input-mix-number`
//!   of `bus-inputs-20261208`);
//! - `CutDirect` naming the input already on Program (`pipeline-current-drop`
//!   in `events-20261123`, `cut-direct-input-minus-one` in
//!   `bus-inputs-20261208`), and an [`OperatorAction::Cut`] of that input;
//! - `SetInputName` with the name vMix gives the input (`title-reset` and
//!   `virtual-title` in `added-inputs-20261208`);
//! - a `SetOutput…` function asked for the source its output shows
//!   (`output2-output` in `output-sources-20261207`);
//! - `StopStreaming` while streaming is off.
//!
//! `PTZMoveToVirtualInputPosition` of a virtual input
//! acknowledges with no XML change beyond meter fluctuations and no pushes in `gaps-20261206` and
//! `contracts-ptz-20261206`. The latter independently measured the camera move
//! and return. The simulator reproduces the vMix TCP behavior.
//! vMix returns `FUNCTION ER Invalid Parameters.` for `SetVolumeFade` with a separate `Duration`
//! (`volume-fade-invalid`), and a decimal level such as `Value=100.00000000`
//! (the restoration commands of `drive-20261123`). It returns
//! `FUNCTION ER Object reference not set to an instance of an object.` for
//! a `SetOutput…` function without `Value`: without a query
//! (`output2-value-missing` in `output-sources-20261207`) and with `Input`
//! or `Mix` alone (`output2-value-missing-with-input` and
//! `output2-value-missing-with-mix` in `output-parameters-20261208`).
//!
//! # Uncharacterised requests
//!
//! [`SimServer::uncharacterised`] names each request the simulator
//! acknowledged without a capture to follow, once, without its values.
//! Common ones:
//!
//! - functions no capture sent, by name, whatever their query, such as
//!   `PTZMoveUp`, `StartRecording`, `Stinger5` or `OverlayInput9In`, and
//!   names whose number is not plain, such as `Transition02`;
//! - a FUNCTION whose name does not follow the keyword after a single
//!   space, such as `FUNCTION` alone or with a tab or two spaces before the
//!   name, which no fault naming a function matches;
//! - a modelled function with parameters or spellings no capture used: a
//!   query part that is not `Key=Value`, a repeated parameter, a parameter
//!   its captures never sent, such as `Mix` on any function but
//!   `PreviewInput`, `ActiveInput` and the `SetOutput…` functions or `input`
//!   for `Input`, a `PreviewInput` or `ActiveInput` `Mix` other than a plain
//!   number, or a `Duration` or fade time other than a plain number;
//! - `PreviewInput` or `ActiveInput` for another mix without `Input`, with
//!   an `Input` that names no input, or of the input already on that bus of
//!   the mix; either for a mix the document lists without that bus;
//!   `ActiveInput` for a mix the document does not list; and `ActiveInput`
//!   on the main mix while a transition, a stinger or another take is under
//!   way, whatever its `Input`;
//! - `Merge`, `Zoom`, `Wipe` or `Slide` without `Input`, `Fade` without
//!   `Input` or a Preview, `StingerN` without `Input`, `Cut` naming the
//!   input on Program, and a transition to the input on Program: `Fade`,
//!   `Merge`, `Zoom`, `Wipe`, `Slide` or `StingerN` naming it, and
//!   `TransitionN` or `Fade` without `Input` with Preview on Program. No
//!   capture sends one, and each changes nothing. So does an
//!   [`OperatorAction::Transition`] to that input;
//! - audio functions on an input or switcher whose document lacks the
//!   attribute they change, `SoloAllOff` unless exactly one input is
//!   soloed, `AudioBusOff`, and `AudioBusOn` or `AudioBus` of a bus the
//!   document lists or with a `Value` other than a bus letter;
//! - `PTZMoveToVirtualInputPosition` of an input that is not virtual;
//! - a function whose `Input` names no input, or that has no `Input`, other
//!   than those the table and the list above show: `AudioOff`, `Audio`, the
//!   solo functions, `AudioBusOn`, `AudioBus`, `SetVolumeFade`, `Merge`,
//!   `Zoom`, `Wipe`, `Slide`, the stingers, the overlay toggle,
//!   `SetInputName`, `RemoveInput`, `CreateVirtualInput`, `SetText`,
//!   `SetStingerGTInput1` and `PTZMoveToVirtualInputPosition`, and `Cut` or
//!   `Fade` with an `Input` that names none;
//! - a function whose `Input` reads as 0 while Preview holds no input, or
//!   as -1 while Program holds none, and one that acts on the input on
//!   Preview without `Input` while Preview holds none: both buses hold an
//!   input in every captured document. A `SetOutput…` function shows the
//!   source whatever it holds;
//! - a `SetOutput…` function with `Value=Mix` and a `Mix` below -8 or
//!   between 1001 and 2147483646, which no capture sends, and one with a
//!   `Mix` of 2147483647 that its `Value` does not read or without a
//!   `Value`: no capture shows whether vMix refuses that number before it
//!   reads the `Value`;
//! - a `SetOutput…` function that would change the row of an output the
//!   document does not list, or one whose row is unlike the rows the
//!   captures show changing, which carry `type`, `number` and `source`, in
//!   that order, and then only the `inputNumber` or `mix` of their source: a
//!   row that also carries `ndi`, as the first output's does in every
//!   captured document, is one no capture changes. A request vMix refuses,
//!   and one whose `Input` names no input, never reaches a row and is
//!   answered as captured;
//! - an operator's preview, cut, transition, removal, overlay, volume change
//!   or mute of an input the document does not list, or of an overlay channel
//!   it does not list: it changes nothing, and no bus or overlay ever names
//!   an unlisted input. [`SimServerBuilder::start`] and
//!   [`SimServer::replace_document`] refuse a document whose bus or overlay
//!   names one, the main mix's or another's, and a change still queued when
//!   [`SimServer::replace_document`] serves a document that does not list
//!   its input changes nothing when it falls due. A row of `<outputs>` is
//!   not held to that, since vMix writes rows that name no listed input;
//! - `OverlayInput` requests on a channel the document lacks, with a suffix
//!   other than `In`, `Out` or `Off`, on an empty channel (`Out`, `Off`), on
//!   a busy channel (`In`), or toggling a channel showing another input;
//! - `OverlayInput<n>` (including `In`, `Out` and `Off`), `OverlayInputAllOff`,
//!   an immediate or scheduled operator overlay, `Solo`, `SoloOn`, `SoloOff`,
//!   `SoloAllOff`, `FadeToBlack`, `StartStreaming` and `StopStreaming` while
//!   a change to the same target is queued. An all-off request checks every
//!   channel or solo respectively. A queued overlay show that would replace
//!   another input also changes nothing;
//! - levels other than a plain number from 0 to 100;
//! - `SetVolume`, `SetVolumeFade` or an operator's volume change for an
//!   input a `SetVolumeFade` is moving, a removal that would remove that
//!   input or give it another number, whether the fade began before the
//!   removal was asked for or before it took effect, and `SetVolumeFade`
//!   over no time, of an input without audio, or too slow ever to move a
//!   single-precision fader;
//! - `RemoveInput`, or an operator's removal, of an input on Program,
//!   Preview or an overlay channel, other than the one removal captured: in
//!   `disposable-catalog-20261123` the Program input, number 1 of two, with
//!   the other input on Preview and none on an overlay, was removed, Program
//!   stayed on 1 and Preview followed its input from 2 to 1. Any other such
//!   removal, and one of an input that a queued change, a running
//!   transition or a configured GT stinger source names, changes nothing.
//!   Nor does a removal that would remove an input on a bus of another mix
//!   or give it another number: no capture shows what that bus names
//!   afterwards;
//! - `AddInput`, or an operator's added input, that would replace a Blank
//!   input an output shows. In `disposable-catalog-20261123` the new Colour
//!   input took the first Blank input's place and number while every output
//!   showed `Output`, so no capture shows what such a row names afterwards;
//! - the notifications of a removal that moves Program, Preview or an
//!   overlay channel to a new number, recorded while a connection is
//!   subscribed: the simulator sends the captured `InputPlaying` event and
//!   TALLY push only. Changes queued for the clock follow their inputs'
//!   new numbers, but an operator action scheduled by number is performed
//!   on the number it names;
//! - the pushes a subscribed connection missed by falling more than 1,024
//!   behind, as `<n> pushes a connection lagged behind`: see
//!   [Pushes](#pushes);
//! - `CreateVirtualInput` of an input that is not a Colour input, or in a
//!   document that lists a Blank input: no capture shows whether the new
//!   input replaces one, as a new Colour input does;
//! - `AddInput` of anything but a Colour, `SetText` of a field the input
//!   lacks, `SetStingerGTInput1` of an input that is not GT, a configured
//!   stinger of any GT animation but the captured fixture or while one runs;
//! - `StartStreaming` or `StopStreaming` while streaming is on;
//! - `OpenPreset` of a project not saved in the session, unlike the
//!   captured ones, or saved with `<outputs>` other than the document's:
//!   every output showed `Output` throughout the project captures, so none
//!   shows whether a project holds what its outputs show;
//! - `SetInputName` with a control character in its `Value`; with an empty
//!   `Value` of an input that is neither a Colour input nor a Virtual
//!   input, since no capture shows the name vMix gives one; of a Virtual
//!   input `CreateVirtualInput` did not make in the document served, or
//!   whose source has been removed; and of an input whose title is the
//!   short title of a Virtual input not made there, which may have been
//!   made from it and would follow it. A document does not say what a
//!   Virtual input was made from, so [`SimServer::replace_document`] and
//!   `OpenPreset` forget it. These change nothing. Not knowing the name
//!   vMix gives an input of another type, the simulator cannot tell when a
//!   `Value` is that name, which vMix would not take: it retitles such an
//!   input with any `Value` that is not empty, as `catalog-20261123` shows
//!   for a Colour input;
//! - an `XMLTEXT` value containing an XML entity, which no capture read: it
//!   is decoded as XML defines;
//! - an `XMLTEXT` value containing a line break, which only a hand-written
//!   document or [`Document`] can hold: the reply is one line, with each
//!   carriage return and line feed replaced by a space, which is an
//!   inference of what vMix answers;
//! - an `XMLTEXT` of an element with child elements, which no capture read:
//!   the reply is the element's text content without markup, which is an
//!   inference of what vMix answers, never markup;
//! - an `XMLTEXT` of a path other than `vmix/<element>` or
//!   `vmix/inputs/input[<n>]/@<attribute>`, with `n` a plain decimal number
//!   (digits only, no sign, no leading zero), or with no path: it is
//!   answered as before, with the value of the first element of that name
//!   under the root or `XMLTEXT ER XML Entry Not Found`;
//! - an `ACTS` of an activator other than `Input`, `InputPreview` or
//!   `Overlay<n>` with `n` a plain decimal number, or with no name: it is
//!   answered as before;
//! - `SUBSCRIBE` or `UNSUBSCRIBE` of a topic other than `TALLY` or `ACTS`,
//!   or of none;
//! - `XML`, `TALLY`, `VERSION` or `QUIT` followed by anything, a trailing
//!   space included;
//! - an empty line, or a line that starts with whitespace; these and the
//!   forms above, but for the `XMLTEXT` of an element with child elements,
//!   keep their replies and change nothing;
//! - functions that edit an element or attribute the document lacks, which
//!   every captured document had: `PreviewInput` without `<preview>`,
//!   `CutDirect` or `ActiveInput` without `<active>`, the named
//!   transitions, the transition buttons and the stingers without both,
//!   `AddInput` to a document that lists no inputs, `SetInputName` of an
//!   input without a title or a short title, and a `SetOutput…` function
//!   for an output `<outputs>` does not list;
//! - a take onto a bus that holds no input, which Program and Preview do in
//!   every captured document: `PreviewInput` while Preview is empty,
//!   `CutDirect` or `ActiveInput` while Program is, either of the two onto
//!   an empty bus of another mix, and `Cut`, a named transition, a
//!   transition button, a stinger or an [`OperatorAction::Transition`]
//!   while either is. No capture shows what such a take pushes for the
//!   input it replaces, and each changes nothing. An operator's preview or
//!   cut of that kind is named as the change below;
//! - a change whose element or attribute is missing when it applies, from a
//!   function or the operator's console, such as `RemoveInput` while another
//!   input has no number, `SavePreset` to a document without `<preset>` or
//!   `<inputs>`, or an input added after one numbered 4294967295, the
//!   largest number an input can have: it changes nothing, records no
//!   effect, and is named as `an input removal that the document cannot
//!   record`, `a saved preset that the document cannot record`, and so on. So is a queued change
//!   that falls due after [`SimServer::replace_document`] served a document
//!   that does not list its input, such as `a Program change that the
//!   document cannot record` for a `CutDirect` or `a completed transition
//!   that the document cannot record` for a `Fade`.
//!
//! # Pushes
//!
//! The simulator sends only push lines a capture shows. A change of Program
//! or Preview pushes as the captured bus changes do (`Cut`, `CutDirect`,
//! `PreviewInput`, the named transitions and the GT stinger, captured while
//! subscribed), whichever function made it. The `Input` and `InputPreview`
//! activators and the tally follow the buses. With [`StartedTransitionTallies`],
//! a staged take's first TALLY can already show the target transitioning, as
//! in `contracts-switching-20261206`. Transition buttons and an unconfigured
//! stinger use the same push sequence as the captured bus changes.
//!
//! The audio functions push the events `gaps-20261206` shows, before their
//! reply. One that changes nothing pushes nothing: no capture shows whether
//! vMix sends its event then. A `SetVolumeFade` pushes each level it
//! publishes, after its reply. The operator's audio changes
//! ([`SimServer::operate`]), `SavePreset`, and reopening the captured
//! two-Colour project were captured only without a subscriber, and no
//! capture shows a push line for them. They change the document as captured
//! and push nothing. In each of these cases, while any connection is
//! subscribed, and so could miss a push vMix would send, the change is
//! recorded in [`SimServer::uncharacterised`] as its notifications.
//!
//! The `SetOutput…` functions and `SetInputName` push nothing, as captured:
//! `output-sources-20261207`, `output-parameters-20261208` and
//! `added-inputs-20261208` were subscribed to `TALLY` and `ACTS` and received
//! no line for any of those changes.
//!
//! vMix sends a push whenever it is ready, and that can be inside its reply
//! to an `XML` query sent with a function: in `xml-pushes-20261208` a TALLY
//! push for `OverlayInputAllOff` arrived between the `XML <length>` line and
//! the document in 5 of the 10 trials that sent it, while the TALLY push of
//! 200 `PreviewInput` requests arrived before that line 194 times and after
//! the document 6 times. The simulator writes each reply whole, so its pushes
//! fall before or after one; [`Faults::next_raw_replies`] can script the
//! other order for a client test.
//!
//! Each connection receives the pushes through one buffer of the last 1,024,
//! those it is not subscribed to included. A connection held up for longer
//! than that many pushes, by a hold, a delay fault or a client that stopped
//! reading, misses the oldest. While it is subscribed, and so could have
//! observed them, [`SimServer::uncharacterised`] lists the loss as
//! `<n> pushes a connection lagged behind`: no capture shows what vMix does
//! with a client that falls behind. The pushes still buffered reach it in
//! order, before the reply they precede.
//!
//! # Delays
//!
//! Each delay counts from the FUNCTION's reply and was measured in the named
//! captures; the simulator uses one representative value inside every
//! measured window.
//!
//! | Change | Delay | Capture |
//! |---|---|---|
//! | `CutDirect`, bare `Cut` | 20 ms | `drive-20261123-corrected`, `events-20261123`, `outputs-20261123`, `outputs-repeat-20261123` |
//! | bare `Cut`, late variant | 50 ms | `outputs-late-cut-20261123` |
//! | Fade to Black on | 20 ms | the `outputs-*` captures |
//! | `RemoveInput`: the input goes, its TALLY push, the input of a removal asked for with it | 65, 150 and 265 ms | `added-inputs-20261208` |
//! | unconfigured streaming stops | 575 ms | the `outputs-*` captures |
//! | overlay out | 530 ms | `events-20261123` |
//! | unconfigured stinger | 500 ms | `drive-20261123-corrected` |
//! | `Fade`, `Merge`, `Zoom`, `Wipe`, `Slide` without `Duration` | 500 ms, representative of the XML sampling windows | `gaps-20261206`, `contracts-switching-20261206` |
//! | `SoloAllOff` clears the solo | 50 ms | `gaps-20261206` |
//! | `SetVolumeFade` publishes its level | 45 ms, then every 110 ms | `volume-fades-20261206`, `drive-20261123-corrected`, `gaps-20261206` |
//! | GT stinger: source playing, running, on air (joins the Program tally), buses swap, source stops | 1, 10, 125, 400 and 1141 ms | the three `media-*` stinger captures |
//!
//! Changes without a measured delay apply at the reply, and their pushes
//! follow it; the audio functions apply before it. No capture shows a moment
//! after a reply at which such a change is still to come: every document a
//! session asked for as it read the reply shows the change, an output's row
//! in `output-sources-20261207` and a new name in `added-inputs-20261208`
//! among them, and so does the document vMix sent for an `XML` written in
//! the same write as `OverlayInput1In` or `OverlayInputAllOff`, in each of
//! the 20 trials of `overlay` in `xml-pushes-20261208`. In
//! `output-sources-20261207`, `output-parameters-20261208` and
//! `added-inputs-20261208` vMix replied 46 ms to 80 ms after each of the 426
//! `SetOutput…` commands that reached an output, 50 ms at the median, and
//! within 6 ms of the 26 that reached none. It replied to `AddInput` and
//! `CreateVirtualInput` 102 ms to 143 ms after the command, with the new
//! input listed by then. The simulator replies at once to every function;
//! in real time its reply to those two waits 125 ms.
//!
//! `added-inputs-20261208` read its connection only as it asked for a
//! document, so a push it read between two documents arrived at some time
//! between them. A removed input was still listed in the document read 27
//! ms after the reply to `RemoveInput` and gone from the one read 101 ms
//! after it, with the `InputPlaying` event between the two, and the TALLY
//! push came after that document and before the one asked for at 250 ms.
//! Of two removals sent together, vMix performed the second between the
//! documents read 218 ms and 272 ms after the first command, and its TALLY
//! push arrived 350.5 ms after that command, as the capture was reading. The
//! simulator's three delays place every document and push of those
//! removals where the capture read it. No capture asks for a removal after
//! another has taken effect and less than 200 ms after it. The simulator
//! keeps those two 200 ms apart as well, whoever removed the first input,
//! so that it performs no two removals closer together than vMix was seen
//! to.
//!
//! vMix does not keep to one cut time. In `bus-inputs-20261208` the cut of
//! `cut-direct-input-zero` came before the read 26.0 ms after the command,
//! which 20 ms fits. That of `cut-direct-input-missing` came later: the
//! document asked for 26.2 ms after the command still shows the old
//! Program, and the cut's pushes came before the read 101.3 ms after it. One
//! case does not show that a `CutDirect` without `Input` is always that
//! late, so the simulator times it as any other, and it has no late variant
//! as the bare `Cut` has.
//!
//! The three GT traces place the source's stop between 1089.7 ms and
//! 1190.2 ms; 1141 ms falls after the last sample showing it running and no
//! later than the first showing it stopped in all three.
//!
//! A `SetVolumeFade` runs on two timers of vMix's own: the fader's frames,
//! and the publishes, which came 109 ms to 110 ms apart on average in the
//! long fades of `volume-fades-20261206`. Both run free, so their phase
//! against the command differs on every run. The simulator counts frame
//! `k` as passed `k`/30 s after the reply less 25 ms, and publishes 45 ms
//! after the reply and every 110 ms after that: this reproduces the
//! `volume-fade` scenarios of `drive-20261123-corrected` and
//! `gaps-20261206` exactly, and every capture of `volume-fades-20261206`
//! within its jitter. A share of full gain is the fourth power of the level
//! over 100, raised in double precision from single precision and kept in
//! single; the document writes it as a percentage. 44 of the 53 levels
//! those fades published on their way match the model exactly, and the
//! rest lie within 10⁻⁴ of its fader level.
//! Stinger slots and transition buttons 1 to 4, and the channels 1 to 8 of
//! the `OverlayInput` functions, behave as the captured one does.
//!
//! # Clocks
//!
//! In [`ClockMode::RealTime`] queued effects apply as the wall clock passes
//! their time. In [`ClockMode::Manual`] time starts at zero and moves only
//! through [`SimServer::advance`], which stops at every queued effect,
//! scheduled action and held observation on its way, so each applies, and
//! is recorded, at its own time: one long advance is the same as many short
//! ones. Every recorded time counts from [`SimServer::epoch`], and
//! [`SimServerBuilder::epoch`] lets several simulators share one.
//!
//! The `wait_for_*` methods wait for a command, an exchange, an effect or a
//! closed connection. They give up with [`WaitError`] after
//! [`DEFAULT_WAIT_TIMEOUT`], or the limit
//! [`SimServerBuilder::wait_timeout`] sets.
//!
//! ```
//! use std::time::Duration;
//!
//! use grafton_vmix::sim::{ClockMode, EffectKind, SimServer};
//! use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
//! use tokio::net::TcpStream;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let sim = SimServer::builder().clock(ClockMode::Manual).start().await?;
//! let mut stream = BufReader::new(TcpStream::connect(sim.local_addr()).await?);
//! let mut line = String::new();
//! stream.read_line(&mut line).await?;
//!
//! stream
//!     .get_mut()
//!     .write_all(b"FUNCTION Fade Input=2&Duration=500\r\n")
//!     .await?;
//! line.clear();
//! stream.read_line(&mut line).await?;
//! assert_eq!(line, "FUNCTION OK Completed\r\n");
//!
//! // One advance past the fade's end completes it at 500 ms.
//! sim.advance(Duration::from_secs(10)).await;
//! let completed = sim
//!     .wait_for_effect(|effect| matches!(effect.kind, EffectKind::TransitionCompleted { .. }))
//!     .await
//!     .expect("the fade completes");
//! assert_eq!(completed.elapsed, Duration::from_millis(500));
//! assert_eq!(completed.program, Some(2));
//! # Ok(())
//! # }
//! ```
//!
//! # Faults
//!
//! Faults, holds, injected pushes and a replaced document are test controls,
//! outside the evidence rule of [Fidelity](#fidelity): each does what its
//! documentation says, not what a capture shows vMix doing.
//!
//! [`AcceptFaults`], changed with [`SimServer::update_accept_faults`],
//! replace, delay or omit the [`Banner`] of connections accepted afterwards,
//! or close them at once. [`Faults`] act on commands: delayed replies, exact
//! replacement replies, a failing FUNCTION, a disconnect after a number of
//! commands, a slow or truncated `XML` reply and writes split in two.
//! [`SimServer::update_faults`] changes them for every connection without
//! its own, [`SimServer::update_connection_faults`] for one open connection
//! and [`SimServer::update_next_connection_faults`] for the next connection
//! accepted. Each update edits the set in place, so a test can arm a
//! one-shot fault without restating the standing ones; one-shot faults are
//! named for the `next` command they apply to. Fault delays run on the wall
//! clock, even with a manual clock. A replacement reply stands in for the
//! command: the command is not performed.
//!
//! ```
//! use std::time::Duration;
//!
//! use grafton_vmix::sim::{Banner, Faults, SimServer};
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), grafton_vmix::sim::StartError> {
//! let sim = SimServer::start().await?;
//! sim.update_accept_faults(|faults| faults.banner = Banner::Omitted)
//!     .await;
//! sim.update_faults(|faults| faults.reply_delay = Duration::from_millis(50))
//!     .await;
//! // The reply delay stands while the one-shot error is armed.
//! sim.update_faults(|faults| faults.next_function_error = Some("Busy".into()))
//!     .await;
//! // Clear every server-wide fault.
//! sim.update_faults(|faults| *faults = Faults::default()).await;
//! # Ok(())
//! # }
//! ```
//!
//! These faults make a reply disagree with the switcher:
//!
//! - [`Faults::drop_next_function_reply`] performs the next FUNCTION, then
//!   closes the connection instead of replying: a connection lost after vMix
//!   ran the function.
//! - [`Faults::drop_next_function_reply_named`] drops the reply and closes
//!   the connection only for the next FUNCTION matching the configured name.
//! - [`Faults::ignore_next_function_named`] acknowledges the next FUNCTION
//!   of a name with `FUNCTION OK Completed` and performs nothing.
//! - [`Faults::tally_reply`] answers every `TALLY` with a fixed value,
//!   written verbatim.
//!
//! Faults change replies; a hold pauses one until it is released.
//! [`SimServer::hold_next_function`] delays the next FUNCTION, its effects
//! and its reply, and [`SimServer::hold_next_function_reply`] performs it at
//! once but withholds its reply, each until the returned [`Hold`] is
//! released or dropped; [`SimServer::hold_next_xml_reply`] withholds the
//! next `XML` reply. [`SimServer::inject_event`] pushes any line to
//! subscribers. [`SimServer::replace_document`] serves another document from
//! then on, with no effect recorded and nothing pushed: the switcher's state
//! changing unannounced, as when the operator loads a project.
//!
//! # Records
//!
//! [`SimServer::transcript`] holds every byte exchanged as [`Exchange`]
//! rows: one per command line received and one per write sent, each with
//! its [`SimConnectionId`] and time. [`SimServer::applied_effects`] lists every
//! change to the switcher as an [`AppliedEffect`]: its [`EffectKind`], the
//! buses before and after it, and its [`EffectOrigin`], the console or a TCP
//! command. Rows and effects share one [`Sequence`], and a TCP effect names
//! the connection, the sequence and the exact line of the command that
//! caused it, so a test can match them. [`SimServer::commands`] lists the
//! command lines alone.
//!
//! These records grow with every request. A long-running server keeps none
//! of them, with [`SimServerBuilder::history`] and [`History::None`], and
//! can still see each row as it is recorded with
//! [`SimServerBuilder::on_exchange`]. [`SimServer::uncharacterised`] lists
//! what no capture characterises whatever the [`History`].
//!
//! # Operator console and schedules
//!
//! An [`OperatorAction`] is what a person at the vMix console does: it
//! changes the switcher and pushes events without a TCP command.
//! [`SimServer::operate`] performs one now, and [`SimServer::schedule`]
//! performs one at an offset on the simulator's clock, until
//! [`SimServer::cancel`] withdraws it; [`SimServer::scheduled`] lists those
//! pending. [`OperatorAction::AddColour`] adds the input vMix would add, and
//! its [`EffectKind::AddColour`] effect records the number it took.
//!
//! [`SimServer::set_observation_delay`] makes clients observe changes late,
//! as a slow network or a busy switcher would: see [`ObservationDelay`].
//!
//! # Capture variants
//!
//! Some requests behaved differently in captures of the same request.
//! [`Variants`], set with [`SimServerBuilder::variants`], selects one recorded
//! behaviour for each: when a bare `Cut` swaps the buses
//! ([`BareCutTiming`]), when Fade to Black turns on
//! ([`FadeToBlackOnTiming`]), what follows `StartStreaming` with no destination
//! ([`UnconfiguredStreamingNotification`]), and the first TALLY push when a
//! named transition stages its target without an explicit duration
//! ([`StartedTransitionTallies`]).
//!
//! # Running standalone
//!
//! The `grafton-vmix-sim` binary serves the simulator on a real-time clock
//! for any vMix client, in any language. It keeps no history
//! ([`History::None`]), so it does not grow with its traffic. Install it with
//! `cargo install grafton-vmix --features sim`. Its flags:
//!
//! | Flag | Meaning | Default |
//! |---|---|---|
//! | `--listen ADDR` | address to listen on | `127.0.0.1:8099`, vMix's port |
//! | `--xml PATH` | state document to serve | [`BASELINE_XML`] |
//! | `--bare-cut standard\|late` | [`BareCutTiming`] | `standard` |
//! | `--fade-to-black-on deferred\|immediate` | [`FadeToBlackOnTiming`] | `deferred` |
//! | `--streaming-notification stopped\|silent` | [`UnconfiguredStreamingNotification`] | `stopped` |
//! | `--started-transition-tally fade\|merge\|zoom` | show the target transitioning in the first TALLY push for the selected [`StartedTransitionTallies`] effect, repeatable | none |
//! | `--observation-delay MS\|next-function` | [`ObservationDelay`] | `0` |
//! | `--quiet` | log no exchanges | |
//! | `--help`, `--version` | print and exit | |
//!
//! The first line on standard output is `listening on <address>`. A line per
//! exchange follows: seconds since start, connection, `<-` for a command
//! received or `->` for bytes sent, and the escaped bytes, with an XML
//! document shown by its length. Each uncharacterised request is reported
//! once on standard error. A bad flag exits with status 2, and a document
//! that cannot be read or is not a vMix state document with status 1.
//!
//! ```text
//! $ grafton-vmix-sim
//! listening on 127.0.0.1:8099
//!     0.525653 #1 -> VERSION OK 29.0.0.47\r\n
//!     0.525797 #1 <- SUBSCRIBE TALLY\r\n
//!     0.526163 #1 -> SUBSCRIBE OK TALLY Subscribed\r\nTALLY OK 100200000000000000000\r\n
//!     1.225996 #1 <- FUNCTION PreviewInput Input=2\r\n
//!     1.226226 #1 -> FUNCTION OK Completed\r\n
//!     1.227016 #1 -> TALLY OK 120000000000000000000\r\n
//!     1.926177 #1 <- FUNCTION Fade Input=2&Duration=500\r\n
//!     1.926494 #1 -> FUNCTION OK Completed\r\n
//!     1.927817 #1 -> TALLY OK 110000000000000000000\r\n
//!     2.428398 #1 -> TALLY OK 210000000000000000000\r\n
//!     2.626341 #1 <- FUNCTION PTZMoveUp Input=6\r\n
//!     2.626580 #1 -> FUNCTION OK Completed\r\n
//!     3.326509 #1 <- XML\r\n
//!     3.327720 #1 -> XML 7175\r\n<7175 bytes of XML>
//! ```
//!
//! and on standard error `uncharacterised: PTZMoveUp`.
//!
//! In a test, [`SimServerBuilder::bind`] chooses the address the same way.

mod clock;
mod command;
mod connection;
mod document;
mod fade;
mod faults;
mod functions;
#[cfg(feature = "serde")]
mod millis;
mod observation;
mod operator;
mod records;
mod server;
mod switcher;
#[cfg(test)]
mod tests;
mod timing;
mod xml;

pub use self::{
    clock::ClockMode,
    document::Document,
    faults::{AcceptFaults, Banner, Faults},
    observation::ObservationDelay,
    operator::{OperatorAction, Schedule, ScheduleId, ScheduledOperatorAction},
    records::{
        AppliedEffect, Direction, EffectKind, EffectOrigin, Exchange, GtStingerPhase, History,
        Sequence, SimConnectionId,
    },
    server::{
        DEFAULT_WAIT_TIMEOUT, DocumentError, Hold, SimServer, SimServerBuilder, StartError,
        WaitError,
    },
    timing::{
        BareCutTiming, FadeToBlackOnTiming, StartedTransitionTallies,
        UnconfiguredStreamingNotification, Variants,
    },
};

/// The XML state document from a read-only vMix 29.0.0.47 session, with a
/// placeholder preset path. [`SimServer::start`] serves it by default.
///
/// It lists five NDI inputs and sixteen PTZ virtual inputs, with four
/// configured transition buttons and empty overlays.
pub const BASELINE_XML: &str = include_str!("baseline.xml");
