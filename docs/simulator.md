# vMix capture corpus

The simulator (`grafton_vmix::sim`, the `sim` feature) reproduces only what
captured vMix 29.0.0.47 sessions show. Its user documentation is the `sim`
module's rustdoc. This document covers the evidence: the corpus, how to
capture more, and how the simulator is checked against it.

## The corpus

`tests/corpus/29.0.0.47/` holds one directory per capture session, named
after its mode and date. Each holds:

- `manifest.json`: the capture mode, its scenarios, and whether it
  `completed` and `restored` the switcher. `host` is always `vmix.example`:
  the capture tool never records the address it connected to.
- `*.xml`: exact `XML` reply bodies, trailing CRLF included. `baseline.xml`
  is the state before driving and `restored.xml` the state after
  restoration; the others are snapshots taken during scenarios.
- `transcript.json.gz`: a gzip JSON array with one timestamped row per line
  or body sent or received on each connection, its bytes in base64.

These files are byte-exact evidence, with one exception: before
publication, names that identified the capture site were replaced with
placeholders of the same length, so every length prefix, offset and
timestamp still holds. Never edit, reformat or regenerate a file: when
evidence is wrong or incomplete, capture a new session under a new dated
name and keep the old one.

| Directory | Mode | Contents |
|---|---|---|
| `readonly-20261123`, `disposable-readonly-20261123` | read-only | VERSION, XML, XMLTEXT, TALLY, ACTS and subscriptions on two connections |
| `drive-20261123-corrected` | `--drive` | 16 switching and audio scenarios, each restored |
| `drive-20261123` | `--drive` | The first driving run; it failed restoration, and `restore-mismatch.xml` and `recovered.xml` record that |
| `events-20261123` | `--drive-events` | Subscribed TALLY and ACTS order, pipelining, overlays and benign errors |
| `catalog-20261123` | `--drive-catalog` | Adding, renaming and removing one Colour input |
| `disposable-catalog-20261123` | `--drive-catalog` | A failed run on a Blank project; `capture-gap.json` explains what it shows |
| `edges-20261123` | `--edge-queries` | Framing, addressing and tally edge cases |
| `cut-during-fade-20261123` | `--drive-cut-interrupt` | A `CutDirect` interrupting a `Fade` |
| `project-20261123`, `project-colour-20261123` | `--drive-project-directory` | Saving and reopening scratch projects; only the Colour run restored |
| `media-title-setup-20261123` | fixture setup | Creating the synthetic title fixture and its scratch preset |
| `media-title-stinger-20261123`, `media-title-stinger-repeat-20261123` | `--drive-fixture-config` | A title text change and the configured GT `Stinger1` |
| `media-stinger-target-20261123` | `--drive-fixture-config` | `Stinger1` to an input other than the one on Preview |
| `outputs-20261123`, `outputs-repeat-20261123`, `outputs-late-cut-20261123` | `--drive-output-edges` | Bare `Cut`, `OverlayInput1Off`, Fade to Black, unconfigured streaming |
| `connections-24-idle-90s-20261123` | `--connection-count` | 24 connections answering before and after 90 seconds idle |
| `gaps-20261206` | `--drive-gaps` | Subscribed: transitions without `Duration` or `Input`, `Cut` with an input, the input and master audio functions, `SetVolumeFade`, `SoloAllOff`, and a virtual PTZ recall and return |
| `volume-fades-20261206` | `--drive-volume-fades` | 12 `SetVolumeFade`s of Input 1 with ACTS subscribed and `TALLY` polled every 5 ms: from 100 to 50 over 50 ms to 2000 ms, from 50 to 100, to 0, and to the current level |
| `contracts-switching-20261206` | `--drive-contracts-config`, switching | Five named transitions to a percent-escaped GUID with omitted `Duration`, and `Cut Input=24` with Input 23 on Preview. Each scenario starts on Program 22 and restores both buses. |
| `contracts-ptz-20261206` | `--drive-contracts-config`, PTZ | Recall of Virtual Input 16 by percent-escaped GUID, independent pan/tilt/zoom readings and a verified return to the original pose. Captured before `--ptz-helper` existed: its configuration's `ptz` object and its `ptzProtocolVersion` describe the camera service that took the readings. |
| `fenced-queries-20261207` | `--drive-fenced-queries` | Subscribed: `TALLY` and `ACTS Input` each written with a `VERSION` fence, unraced, behind a `CutDirect` in the same write and just after a `CutDirect` on a second connection, and a refused `ACTS Overlay1`. Each query's reply preceded the fence's, and every cut's pushes followed it |
| `output-sources-20261207` | `--drive-output-sources` | Subscribed: each of the six `SetOutput…` functions with `Value=Preview` and with `Value=Input&Input=1`; `SetOutput2` showing MultiView, Replay, Mix 0, 1 and 2, and Output while it shows Output; the input by its key and by its title, each as written and in the other case; seven changes in a row with nothing restored between them; an unlisted input, `Value=multiview`, an unknown `Value` while showing Output and while showing MultiView, an empty `Value`, and no parameter. Every change was in the document read as the reply arrived, changed nothing outside `<outputs>`, and pushed no line |

`readonly-20261123/state-01.xml` is the simulator's `BASELINE_XML`. The
title fixture is the synthetic GT title
`media-title-setup-20261123/disposable-vmix-fixture.gtzip` (SHA-256
`816ac1a1c485c6f0177d5643a3eb7e028e65aa7a23d88b3dab0177d40657dc84`), with
one text field, `Headline.Text`, and no third-party media. Windows paths in
the manifests belong to the capture machine.

To extend the simulator, capture the behaviour first, add the session to the
corpus, then model it and cite the capture next to the code that reproduces
it. Until then, the simulator records the request as uncharacterised.

## Capturing

`scripts/vmix-capture.py` is the capture tool; `--help` lists its modes, and
`--self-test` checks it on loopback without a switcher. It has no default
host and reads only, unless given a driving mode. The Makefile wraps the
common modes, and fails before any network use when `VMIX_HOST` is unset
(`VMIX_PORT` defaults to 8099):

```sh
make capture-readonly VMIX_HOST=vmix.example VMIX_CAPTURE_OUTPUT=captures/readonly-new
make capture VMIX_HOST=vmix.example VMIX_CAPTURE_OUTPUT=captures/events-new VMIX_CAPTURE_MODE=--drive-events
```

`VMIX_CAPTURE_OUTPUT` must not exist yet. `captures/` is ignored by Git:
review a capture there before copying it into the corpus. The vMix traffic
itself is recorded as sent, so check the preset paths and input titles in
the XML before a capture goes public. `make capture` takes exactly one of the
switching modes the Makefile lists in `DRIVE_MODES`: `--drive`,
`--drive-events`, `--drive-catalog`, `--drive-cut-interrupt`,
`--drive-output-edges`, `--edge-queries`, `--drive-gaps`,
`--drive-volume-fades`, `--drive-fenced-queries` and
`--drive-output-sources`. `make capture-contracts` runs the contract mode
below; run the script directly for the project, fixture and connection
modes.

### Fenced query captures

`--drive-fenced-queries` captures what the client relies on to answer
`TALLY` and `ACTS` on a connection subscribed to their pushes, where a push
has the shape of the reply. One connection subscribes to `TALLY` and `ACTS`.
Each exchange writes a query and a `VERSION` fence in one write, reads
through the fence's reply, and then reads for half a second more. The cases:

- `TALLY` + `VERSION`, and `ACTS Input` + `VERSION`, with nothing changing;
- each of them behind `FUNCTION CutDirect` in the same write, so that the
  cut's pushes race the query on its own connection;
- each of them written just after a second, unsubscribed connection writes
  the `CutDirect`, so that the pushes of a cut made elsewhere race it;
- `ACTS Overlay1` + `VERSION` with overlay 1 empty, which vMix refuses.

A cut case makes two exchanges, cutting to Input 4 and then to Input 5, and
runs again cutting to 5 and then to 4. Each case starts by reading for half a
second, keeping any line as `beforeCase`, and is restored and verified before
the next.

On the subscribed connection the transcript records every `TALLY OK` and
`ACTS OK` line as an event, the query's own answer included, since nothing
tells the two apart, and every other line as a reply. Each exchange in the
manifest lists its `commands`, the racing cut if any, the `lines` read
through the fence with their kinds, the `answers` among them (lines of the
reply's shape, naming the activator asked for, or a refusal) with the last as
`answer`, the lines read after the fence as `afterFence`, and the transcript
rows it spans: `transcriptStart`, `fenceEnd` just after the fence's reply,
and `transcriptEnd`. The racing connection's reply is read after the fence.

### Output source captures

`--drive-output-sources` captures what `SetOutput2`, `SetOutput3`,
`SetOutput4`, `SetOutputExternal2`, `SetOutputFullscreen` and
`SetOutputFullscreen2` do to the `<outputs>` of the state document. The
connection subscribes to `TALLY` and `ACTS`, so the transcript also shows
whether a change pushes anything. The cases:

- each function with `Value=Preview`, and each with `Value=Input` and one
  input by number, which shows the output each function addresses;
- `SetOutput2` with `MultiView`, with `Replay`, with `Mix` and `Mix=0`, `1`
  and `2`, and with `Output` while the output already shows it;
- `SetOutput2` with the input's key and with its title, each as the document
  writes it and in the other case;
- `SetOutput2` through Preview, the input, MultiView, Mix 1, Replay, the
  input and Output, with nothing restored in between;
- `SetOutput2` with an input number the document does not list, with
  `Value=multiview`, with an unknown `Value` while it shows Output and while
  it shows MultiView, with an empty `Value`, and with no parameter.

The capture names one input: the first listed one that is not a virtual
input, is on neither Program nor Preview, has a letter in its key and in its
title, and whose title no input listed before it has as its key, title or
short title. It reads `XML` 0, 25, 100, 250, 650 and 1150 ms after each
function's reply.
After each case it sets the functions the case used back to `Output`, unless
the document already equals the baseline, and verifies the whole document
before the next case. If the connection fails with an output changed, the
capture sets every output back over a second connection before it reports
the failure.

In the manifest, `input` is the input the capture named and
`baselineOutputs` the rows it started from. Each scenario lists its `steps`.
A step has the `command`, its `reply`, the `samples` with the transcript row
of each document read, the `changes` from the baseline in the last sample
(each changed output's row as it `was` and is `now`), `settledBySample`, the
first sample that shows that last state, and `outsideOutputs`, whether
anything but `<outputs>` and the meters differs from the baseline there. A
scenario also has `restoredBy`, the commands that restored it with their
replies, `events`, the lines pushed during it, and the transcript rows it
spans: `transcriptStart`, `restoreStart` and `transcriptEnd`.

### Contract captures

`--drive-contracts-config FILE` captures the cases the simulator's newer
behaviour rests on: named transitions and `Cut` addressed to an input,
subscribed audio changes, and a virtual PTZ recall. It first makes a
Preview change that must deliver both TALLY and ACTS pushes. Each case is
sampled with XML snapshots and restored and verified before the next; when
a case fails midway, for example with a lost reply, the capture restores the
scratch state over a fresh connection before reporting the failure.

The configuration is a JSON object:

- `schemaVersion`: `1`.
- `expectedPreset`: the absolute Windows path of the saved
  `disposable-capture-` preset; `expectedVersion` defaults to `29.0.0.47`.
- `scenarios`: any of `"switching"`, `"audio"` and `"ptz"`.
- `inputs`: each role bound to its input as `{"key", "type", "title"}`,
  `key` being the input's GUID. `program`, `preview` and `target` are
  unlayered Colour inputs, with Program and Preview on the first two.
  The audio group adds `audio`, a paused AudioFile or Video input, and needs
  it and the master and headphone faders at whole fader levels so that they
  can be restored exactly; the PTZ group adds `ptzSource`, an NDI or Camera
  input, and
  `ptzTarget`, a virtual input holding one of its positions.
- `retainedInputs`: every other input in the preset, bound the same way. The
  capture refuses a catalog that differs in any input.

The manifest records the configuration and its SHA-256, so keep
site-specific names out of the titles.

The PTZ group moves a real camera and checks the move with readings vMix
does not report, so it requires `--ptz-helper COMMAND` (`VMIX_PTZ_HELPER`
for make), a command line that talks to the camera, split like a POSIX
shell and not recorded:

- `COMMAND pose` prints one JSON object: `{"pan": …, "tilt": …, "zoom": …}`,
  pan from −180 to 180 and tilt from −90 to 90 degrees, zoom from 0 to 1.
- `COMMAND move PAN TILT ZOOM` stops any motion, moves the camera to that
  absolute pose and exits once it is there, within 35 seconds. Values may
  be negative.
- A non-zero exit fails the step, and its standard error says why.

The capture reads the pose before and after the recall, moves the camera
back to where it started, and requires readings within 0.25° and 0.005
zoom of the start for 1.15 seconds.

```sh
make capture-contracts VMIX_HOST=vmix.example VMIX_CAPTURE_OUTPUT=captures/contracts-new \
  VMIX_CONTRACTS_CONFIG=contracts.json VMIX_PTZ_HELPER='python3 camera.py --camera 5'
```

### Safety rules for driving

Driving modes change the switcher's live state. Never drive a vMix that is in
production use, whatever its state.

- **Disposable vMix, scratch preset.** Every mode that sends a `FUNCTION`
  checks the first `XML` document before sending anything, and refuses
  unless the preset's file name starts with `disposable-capture-` and
  `<recording>` and `<streaming>` are both `False`. A refused run closes the
  connection and creates no output. The read-only modes (the default,
  `--connection-count`, `--fixture-config`) send no `FUNCTION`.
- **The inputs each mode needs.** The check also refuses, naming the input,
  when the preset lacks one the mode drives: `--drive` needs Inputs 1 and 3,
  `--drive-events` 3, 4 and 5, `--drive-cut-interrupt` 3 and 4, and
  `--edge-queries` 2, 3 and 8. `--drive-gaps` needs Inputs 1, 3 and 4,
  with 3 and 4 on neither Program nor Preview, audio on Input 1 and master
  audio; it drives bus A only when the preset has one.
  `--drive-volume-fades` needs audio on Input 1 at fader level 100, and
  every input and bus gain at a whole fader level, so that it can restore
  them exactly. `--drive-fenced-queries` needs Inputs 4 and 5, both on
  neither Program nor Preview, and empty overlays. `--drive-catalog` refuses
  Blank inputs. `--drive-output-sources` needs every listed output on
  `Output` and an input it can name, as its section above describes: one
  that is neither a virtual input nor on Program or Preview. While it runs,
  Outputs 2 to 4, External 2 and both fullscreen
  outputs show other sources than the one they are set to.
  `--drive-output-edges` requires Colour inputs only, different inputs on
  Program and Preview, empty overlays and Fade to Black off.
  `--drive-fixture-config` requires the preset and inputs its configuration
  names. `--drive-contracts-config` requires exactly the inputs its
  configuration binds and retains, Program and Preview on the configured
  inputs, empty overlays and Fade to Black off.
- **The project exception.** `--drive-project-directory` may also start from
  an unsaved project holding only Blank inputs, with recording and streaming
  off. It writes two UUID-named `.vmix` files into the Windows directory it
  is given and leaves them there: name only a directory approved for
  scratch files. It verifies restoration against the project it saved, not
  the one it started from, which keeps the Colour inputs it added.
- **Explicit opt-in.** The script drives only when given a driving flag, and
  `make capture` refuses to run without one. Live driving conformance also
  requires `VMIX_CONFORMANCE_DRIVE=1`.
- **Restoration.** Every driving mode records a baseline, restores it, and
  compares the full XML, audio meters aside. If restoration fails or cannot
  be verified, the manifest keeps `restored: false`, the script exits
  non-zero, and its last line on standard error says the switcher was NOT
  restored and names the output directory. Do not use the switcher until its
  state is restored.
- **PTZ.** `--drive-gaps` sends `PTZMoveToVirtualInputPosition` only with
  `--ptz-virtual-input N`, and refuses unless Input N is a virtual input.
  The camera moves to that position and stays there: no XML records where
  it was, so restoration cannot return it. `--ptz-return-input M` moves it
  on to the position stored in Input M once the move is captured, and
  refuses unless M is another virtual input with N's title, which vMix
  gives every position of one camera. Name inputs only when the camera's
  owner has agreed it may move, and name M only when its position is where
  the camera rests. `--drive-contracts-config` moves a camera only through
  its `--ptz-helper`, and returns it to the starting pose the helper read.
- **Streaming.** Streaming scenarios run only with
  `--streaming-unconfigured`, after an operator has checked that no
  streaming destination is configured: the XML cannot show it.

## Conformance

`tests/sim_conformance.rs` replays every capture against the simulator:
every XML file round-trips byte for byte, and each session's commands are
replayed with replies, ordered pushes and XML compared to the recorded bytes,
audio meters aside. Each replay also requires that it relied on nothing
uncharacterised, except where a capture documents the gap. The simulator
performs a function only with the parameters its captures sent, so a walk
over every captured `FUNCTION` also sends each to it and requires that none
is recorded for its name, its parameters or the spelling of its numbers:
the simulator's declarations cannot drift from the corpus.

The exact replays send each command at its captured time, so effects the
simulator times from its acknowledgment start as vMix's started from
receipt. A FUNCTION vMix acknowledged more than 10 ms late, its reply the
next line, waited while vMix was busy and is sent at its acknowledgment.

In `fade-without-duration` from `gaps-20261206`, vMix sent two TALLY pushes
after replying to the next XML query. Both showed Input 3 fading in. The replay
selects that Fade behavior, holds the two pushes until the recorded point,
and compares both payloads exactly.

`fenced-queries-20261207` is replayed case by case, each on a simulator
started from the baseline and subscribed as the capture was, with each
exchange's commands written at once. The lines read through each fence's
reply, the racing cut's reply and the document after the case are compared
exactly, and the pushes read after the fence in order. vMix sent a cut's
first push 7.2 to 27.1 ms after acknowledging the cut, so the replay
advances the clock to the capture's next command before reading them.

`output-sources-20261207` is replayed case by case too, each on a simulator
started from the baseline and subscribed as the capture was. Each step's
reply is compared exactly, and each of the six documents the capture read
after it with the captured one, meters aside, read as long after the reply
as the capture asked for it: the first as the reply arrives, so a row that
changed any later would fail the replay. vMix sent that reply 47 ms to
58 ms after a command that reached an output, and the simulator sends it at
once. The rows that restored the outputs are replayed the same way and must
leave the baseline, byte for byte. No line may be pushed, as none was in
the capture, and the simulator must record each row the capture shows
changing, and nothing else, as an effect carrying that row.

`volume-fades-20261206` is not replayed exactly, because vMix's publish
timer jitters: its fades, and the simulator's runs of the same fades, are
checked against the model instead, which lists the nine published values
it misses in the last digit. The `volume-fade` scenario of
`drive-20261123-corrected` is compared at each of its snapshots.

`tests/sim_operator_timeline.rs`, `tests/sim_cli.rs` and the module's unit
tests check the simulator's own API and binary, and
`tests/sim_independence.rs` checks that the simulator shares no code with
the rest of the crate.

| Command | Runs | Needs |
|---|---|---|
| `make test-sim` | the offline simulator tests, doctests and the capture tool's self-test | |
| `make conform-readonly` | compares VERSION, TALLY, ACTS and an unknown command on a live vMix with the simulator seeded from its document | `VMIX_HOST` |
| `make conform` | captures `--drive` and `--drive-events` on a disposable vMix, checks restoration, and replays the fresh captures | `VMIX_HOST`, `VMIX_CONFORMANCE_DRIVE=1` |
| `make conform-fixture` | captures and replays the title and stinger fixture scenarios | `VMIX_HOST`, `VMIX_CONFORMANCE_DRIVE=1`, `VMIX_FIXTURE_DRIVE_CONFIG` |
| `make conform-outputs` | captures and replays the output edges | `VMIX_HOST`, `VMIX_CONFORMANCE_DRIVE=1`; `VMIX_STREAMING_UNCONFIGURED=1` adds the streaming scenarios |
| `make conform-contracts` | replays a saved contract capture on a local simulator | `VMIX_CAPTURE_INPUT` |
| `VMIX_HOST=… cargo test --test live -- --ignored` | the client's read-only checks against a live vMix | `VMIX_HOST` |

The driving targets go through the safety check above, so the switcher needs
a saved `disposable-capture-` preset with the inputs the modes drive. The
older corpus baselines, saved as `dev.vmix`, would be refused today.

### Replaying contract captures

Use a complete, restored capture directory from `--drive-contracts-config`,
containing its manifest, gzipped TCP transcript, baseline, and named XML
snapshots. The manifest selects one or more of the switching, audio, and
virtual PTZ groups.

```sh
make conform-contracts VMIX_CAPTURE_INPUT=/path/to/capture
```

In `contracts-switching-20261206`, `Fade`, `Merge`, `Zoom`, `Wipe` and
`Slide` each accepted the percent-escaped GUID for Input 24 without
`Duration`. All five staged Input 24 on Preview and took it to Program.
The XML samples still showed Program 22 at 251–254 ms and showed Program
24 by 501–504 ms from the request. `Cut Input=24` took the same target
while Input 23 was on Preview. XML showed Program 22 at 2.4 ms and Program 24
by 28.8 ms. These sampling intervals bound the observed swaps.

Fade, Merge and Zoom each produced two early TALLY pushes with the target
already transitioning. Wipe and Slide first reported the target on Preview,
then transitioning. Earlier numeric-input captures also show the staged
form. The simulator's `Variants::started_transition_tallies` selects the
observed first TALLY for Fade, Merge and Zoom individually. Replay compares
every push, including duplicates, in its recorded window.

In `contracts-ptz-20261206` the recorded pan changed from 69.44° to −3.40°
during the recall. Program and Preview held at 22 and 23. The subscribed
client received no TALLY or ACTS pushes during the observation window. After
return, independent readings held the original pan, tilt and zoom across
the settling window and matched again on the final read.

`gaps-20261206` records subscribed audio level and mute changes.
`volume-fades-20261206` records the intermediate levels published during
12 input fades. The contract capture also requires an observed fader or
mute change in each audio probe, and positive TALLY and ACTS delivery
during the Preview control.

Replay sends the recorded requests to a loopback simulator at their transcript
times. It checks exact acknowledgments and XML snapshots with audio meter values
ignored. Each observation and restoration window compares the ordered
subscription pushes through its recorded end. Every uncharacterised request
fails conformance, including requests that return a generic acknowledgment.
