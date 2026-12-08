# vMix capture corpus

The simulator (`grafton_vmix::sim`, the `sim` feature) reproduces only what
captured vMix 29.0.0.47 sessions show. Its user documentation is the `sim`
module's rustdoc. This document covers the evidence: the corpus, how to
capture more, and how the simulator is checked against it.

In client integration tests, use `sim.connection_from(info.local).await`
to find the simulator's connection id from a client's `ConnectionInfo`.
Use `sim.functions().await` to inspect received function text, which
`Function::parse` can read. `sim.commands().await` keeps the complete command
lines, including the `FUNCTION` keyword.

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
| `output-parameters-20261208` | `--drive-output-sources` | Subscribed, 88 cases: the 29 of `output-sources-20261207` again, with the same replies and rows, then 59 sent to `SetOutput2` while it showed MultiView. `Value=Input` showed Preview for an `Input` that reads as 0 (`0`, `-0`, `+0`, `00`) and without `Input`, and Output for one that reads as -1 (`-1`, `-01`, and `-1` between spaces). It showed input 1 for `+1`, `01`, the number behind a space, a tab, a line feed, a vertical tab, a form feed or a carriage return and before a space or a tab, and for the input's key in braces, in parentheses, without hyphens, as hexadecimal fields, behind or before a space, behind a tab and behind a no-break space. It changed nothing for `-3`, an empty or a blank `Input`, the number behind a no-break space, `1.0`, `1.5`, `2.5`, `1e0`, `0x1`, `&H1`, `(1)`, a full-width `１`, `1x`, and the title behind or before a space. `Value=Mix` showed mix 1 for `Mix=01`, `+1`, ` 1` and `1 `, and mix 0 without `Mix` and for an empty one, a text, `1.0` and `2147483648`; `Mix=2147483647` was refused with `FUNCTION ER Arithmetic operation resulted in an overflow.` `Input=1` or `Mix=1` without `Value` was refused as the function without a parameter is, and a parameter the `Value` does not read changed nothing about what it showed. A sweep wrote `Mix` 0 to 59 back as `mix`, left `source="Input"` with an `inputNumber` 59 less than `Mix` for 60 to 64, 81 to 100, 127, 128, 255, 256 and 1000, in a document of 22 inputs, and `source="39"` down to `source="32"` for -1 to -8. No request pushed a line |
| `bus-inputs-20261208` | `--drive-bus-inputs` | Subscribed, 38 cases, with Input 3 on Program, Input 2 on Preview, Input 4 on no bus and a mix the document numbers 2: `SetVolume`, `PreviewInput`, `CutDirect`, `ActiveInput`, `AudioOn` and `OverlayInput1In`, each with `Input=0`, with `Input=-1`, without `Input` and with an empty `Input`, and all but `PreviewInput` with `Input=23`, a number no input has. `0` and a missing `Input` reached the input on Preview and `-1` the input on Program in every one; the empty and the unlisted `Input` changed nothing and pushed nothing. `SetVolume Input=+2` and `PreviewInput Input=03` reached Inputs 2 and 3, and `SetVolume Input=23&Value=50.5` was acknowledged. `ActiveInput Input=4` put Input 4 on Program at once and left Preview as it was. With `Mix=1`, `PreviewInput` and `ActiveInput` changed the Preview and the Program of mix 2 and pushed `InputPreviewMix2` and `InputMix2` events, `Input=0` and `Input=-1` named the inputs on the main Preview and Program, and `PreviewInput Input=4&Mix=2` changed nothing |
| `added-inputs-20261208` | `--drive-added-inputs` | Subscribed, 25 cases on inputs the capture created: two Colour inputs added after the 22 listed ones, a virtual input created from the first, and a third Colour input. Output 2, asked from MultiView for an input by one text, showed which input the text names. A text that reads as a number names the input with that number or none, whatever is titled so (`title-later-number`, `title-later-number-behind-zero`, `title-earlier-number`, `title-unlisted-number`, `title-zero`, `title-minus-one`), and `2147483648` is no number and named the input titled so. A text that reads as a GUID names the input with that key or none (`title-later-key`, `title-earlier-key`, `title-unlisted-key`). Any other names the first input in document order whose title or short title it is: the first of two with one title, an input titled with a single space for that space, and an earlier input by its short title or its title before a later one by its title. `SetInputName` ignored a `Value` equal to the name vMix gives the input and gave that name back for an empty one. The virtual input was titled `Virtual - ` and its source's title, with that title as its short title, followed its source's renames until it was given a name of its own, and shared no tally with its source on Preview or on Program. An output's row kept its `inputNumber` when a removal renumbered the inputs and when it removed the input the row named |
| `xml-pushes-20261208` | `--drive-xml-pushes` | Subscribed: a function and `XML` in one write, 220 times, with where each pushed line arrived. The `TALLY` line of `PreviewInput` of the input on Preview came before the header of the XML reply in 194 of 200 trials and after the document in 6. Of 10 `OverlayInput1In` and 10 `OverlayInputAllOff` trials, 5 of the latter had a `TALLY` line between the header and the document, which followed complete at its announced length, and 6 trials had one before the function's own reply |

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
`--drive-volume-fades`, `--drive-fenced-queries`, `--drive-output-sources`,
`--drive-bus-inputs`, `--drive-added-inputs` and `--drive-xml-pushes`.
`make capture-contracts` runs the contract mode below; run the script
directly for the project, fixture and connection modes.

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

Every case after those sets `SetOutput2` to `MultiView` first, so that a
request that changes nothing, one that shows Preview as an unknown `Value`
does, and one that shows an input each leave a different row. Most of them
then send one request:

- `Value=Input` with an `Input` written as no input is numbered: `0` and
  `-1`, which vMix's developer documentation gives to Preview and to
  Program, the larger of the Program and Preview numbers behind a minus
  sign, an empty `Input` and a blank one, and the named input's number
  behind a plus sign, behind a zero, behind a space and before one;
- `Value=Input` without `Input`, `Input` without `Value`, and `Value=Mix`
  without `Mix`;
- a parameter the `Value` does not read: `Value=Preview` with `Input`,
  `Value=Input` with `Mix`, and `Value=Mix` with `Input`;
- `Value=Input` with the named input's number in other white space: behind
  a tab, a line feed, a vertical tab, a form feed, a carriage return and a
  no-break space, and before a tab;
- `Value=Input` with 0 and -1 written other ways, as `-0`, `+0`, `00`, `-01`
  and `-1` between spaces, and with the named input's number as other
  notations write one: with a fraction of zero and of a half, the next
  number and a half, with an exponent, as hexadecimal behind `0x` and behind
  `&H`, in parentheses, in full-width digits, and before a letter;
- `Value=Input` with the named input's key behind and before a space, behind
  a tab and behind a no-break space, as .NET also writes a GUID, in braces,
  in parentheses, without hyphens and as hexadecimal fields, and with its
  title behind and before a space;
- `Value=Mix` with a `Mix` written `01`, `+1`, ` 1` and `1 `, with an empty
  one, a text and `1.0`, and with 2147483647, the largest number a 32-bit
  integer holds, and the number after it; and `Mix=1` without `Value`.

Three cases send several requests after the `MultiView`, with nothing
restored between them: `Value=Mix` with `Mix=3`, `4`, `7`, `8`, `15`, `16`
and `99`; a sweep of `Mix` from 0 to 100 and then 127, 128, 255, 256 and
1000; and a sweep from -1 down to -8. A `Mix` past the mixes leaves the row
of an input, so a sweep does not send a number whose row would name a
virtual input, going by the difference between `Mix` and `inputNumber` that
the rows before it show, and it ends at the first row that names one all the
same.

`Input=0` and `Input=-1` may show the input on Preview or on Program, so the
capture refuses unless the two buses hold different inputs, neither of them
a virtual input.

The capture names one input: the first listed one that is not a virtual
input, is on neither Program nor Preview, has a letter in its key and in its
title, and whose title no input listed before it has as its key, title or
short title. Its key must be a GUID, which the capture writes each way a
GUID is written. The two inputs numbered after it must be listed and must
not be virtual inputs, since a number written with a fraction could be
rounded to either. No input may have as its key, title or short title one of
the texts the capture sends as an `Input`.

The capture reads `XML` 0, 25, 100, 250, 650 and 1150 ms after each
function's reply, and 0 and 100 ms after each reply of a sweep.
After each case it sets the functions the case used back to `Output`, unless
the document already equals the baseline, and verifies the whole document
before the next case. If the connection fails with an output changed, the
capture sets every output back over a second connection before it reports
the failure.

In the manifest, `input` is the input the capture named, `buses` the numbers
of the inputs on Program and Preview, `sweepSampleOffsetsMs` the offsets a
sweep reads at, and `baselineOutputs` the rows it started from.
`output-sources-20261207` has neither `buses` nor `sweepSampleOffsetsMs`:
its capture sent no case that reads a bus and no sweep. Each scenario lists
its `steps`.
A step has the `command`, its `reply`, the `samples` with the transcript row
of each document read, the `changes` from the baseline in the last sample
(each changed output's row as it `was` and is `now`), `settledBySample`, the
first sample that shows that last state, and `outsideOutputs`, whether
anything but `<outputs>` and the meters differs from the baseline there. A
scenario also has `restoredBy`, the commands that restored it with their
replies, `events`, the lines pushed during it, and the transcript rows it
spans: `transcriptStart`, `restoreStart` and `transcriptEnd`. A sweep also
has `skippedMixes`, the numbers it did not send, and `stoppedAtMix`, the
number whose row ended it, if one did.

### Bus input captures

`--drive-bus-inputs` captures which input a function reaches from an `Input`
that is no input's number, key or title, and which mix a `Mix` addresses. An
output's row cannot show the first: `output-parameters-20261208` wrote
`Preview` and `Output` for `Input=0` and `Input=-1`, the sources and not the
inputs on them. So this mode sends functions whose effect names the input
they reached: `SetVolume` in the `volume` that changes, `PreviewInput`,
`CutDirect` and `ActiveInput` in a bus, `AudioOn` or `AudioOff`, whichever
changes the inputs on the two buses, in `muted`, and `OverlayInput1In` in
the first overlay channel. The connection subscribes to `TALLY` and `ACTS`.
Each function is sent with:

- `Input=0` and `Input=-1`, which vMix's developer documentation gives to
  Preview and to Program;
- no `Input`;
- an empty `Input`;
- a number no input has. `PreviewInput` is not sent one:
  `missing-preview-input` in `drive-20261123-corrected` shows it.

`SetVolume`, which asks for level 50, is also sent the unlisted number with
the level `50.5`, since vMix refuses a level written with a decimal point
for an input it finds, and the number of the input on Preview behind a plus
sign. `PreviewInput` is also sent the number of the input on Program behind
a zero, and `ActiveInput` the number of an input on no bus.

Where the document lists a mix, the capture then addresses the first one.
`PreviewInput` is sent the input on no bus with a `Mix` one less than the
mix's number, which vMix's developer documentation says addresses it, and
with the number itself, and then `Input=0` and `Input=-1` with the first of
the two, which shows whose buses those read. `ActiveInput` is sent the
input on no bus with the first.

The inputs on Program and Preview must be different inputs, neither of them
a virtual input, both at fader level 100 and both muted or both unmuted, so
that what changes tells them apart and one function changes either. Every
overlay channel must be empty, and an input that is neither a virtual input
nor a mix must be on no bus, of the main mix or of another. Each bus of the
first mix must hold a listed input that is not a virtual input and is not
the input the main mix has on that bus, since the capture tells the two
mixes apart by their inputs.

The capture reads `XML` 0, 25, 100, 250, 650 and 1150 ms after each reply.
It then sets back what the case changed: the buses of each mix, asked for
by the mix's number less one and then by the number itself, the faders and
mutes, the overlays with `OverlayInputAllOff`, Program with `CutDirect` and
Preview with `PreviewInput`. It verifies the whole document before the next
case. If the connection fails with something changed, it restores over a
second connection before it reports the failure.

In the manifest, `buses` holds the numbers of the inputs on Program and
Preview, `level` the level each `SetVolume` asked for, `mute` the audio
function sent, `unlisted` the number no input has, `spare` the input on no
bus, and `mix` the number of the addressed mix with the inputs on its
`program` and `preview`, or `null`. Each scenario has its `command` and
`reply`, the `samples` with the transcript row of each document read, the
`changes` in the last sample, `settledBySample`, `outsidePicture`,
`restoredBy`, the functions that restored it, `events`, and the transcript
rows it spans. A change says `what` differs from the baseline, as it `was`
and is `now`: `program` or `preview`, `mix2.program` or `mix2.preview` for a
bus of mix 2, `overlay1` for an overlay channel, and `input2.volume`,
`input2.muted` or `input2.solo` for an input. `outsidePicture` says whether
anything but those and the meters differs from the baseline there.

### Added input captures

`--drive-added-inputs` captures which input a text names when two could
have it, what `SetInputName` does with a title, and what an output shows of
a virtual, a renumbered and a removed input. It adds two Colour inputs after
the listed ones, creates a virtual input from the first and adds a third
Colour input. Those four are the only inputs it retitles, copies, shows on
an output or removes. The connection subscribes to `TALLY` and `ACTS`.

Each naming case sets Output 2 to `MultiView` and then asks it for an input
by one text, so that a request that changes nothing, one that shows a bus
and one that shows an input each leave a different row. The texts:

- the title both Colour inputs are added with, and one given to both;
- a title of the first that is the second's number, plainly and behind a
  zero, one of the second that is the first's number, one of the first that
  is a number no input has, and one that is 2147483648, the number after the
  largest a 32-bit integer holds;
- a title of the first that is the second's key, one of the second that is
  the first's, and one of the first that is a GUID no input has as its key;
- a title of `0` and one of `-1`;
- a title of a single space.

`title-reset` then gives the first input another title, then the title it
was added with, then an empty one. vMix ignored the second and gave the
input the title it was added with for the third, so an empty `Value` is how
the capture sets a title back.

The first Colour input carries another title while the virtual input is
created from it. A capture in which no input appears records that and goes
on to the removals. With the virtual input listed:

- Output 2 is asked for it by its key, and by its title and its short
  title, each where no other input has that text;
- it is given the title the two Colour inputs shared, and Output 2 is asked
  for that; its source is given another title, and it that title, then the
  title it was created with, then an empty one; and its source is given the
  shared title;
- it and then its source are put on Preview with `PreviewInput`, and then on
  Program with `ActiveInput`, for the tally of each;
- a third Colour input is added, which the document lists after it. Both
  are given the shared title, which becomes the virtual input's short title
  and the Colour input's title, and Output 2 is asked for it. Then the
  Colour input is given the virtual input's title, where that is not its
  short title too and no other input has it, and Output 2 is asked for that.

The last two cases show the second Colour input on Output 2 and remove the
first, which gives the second the first's number, and show the second again
and remove it.

The capture needs every listed output on `Output`, different inputs on
Program and Preview, neither a virtual input, and no Blank input, which
`AddInput` would replace. No input may have as its key, title or short title
a text the capture gives its own inputs: `Colour`, `Capture Shared`,
`Capture Source`, the GUID and the number above, `0`, `-1`, an empty or a
blank text, or one of the next three input numbers.

The capture reads `XML` 0, 25, 100, 250, 650 and 1150 ms after each reply.
The three cases that create inputs and the first removal leave what they
did for the cases after them. Every other case is undone: the capture sets
Output 2 back to `Output`, puts back the inputs the case started with on
Program and Preview, gives each input it created its title back with an
empty `Value`, and removes, last created first, each one the case did not
start with, and it verifies the whole document before the next case. The
document at the end must equal the one at the start. If the connection
fails, the capture restores that document over a second connection before
it reports the failure.

In the manifest, `created` lists the inputs the capture created, in order,
each with its `number`, `key`, `type`, `title` and `shortTitle` as the
document first listed it. Each scenario lists its `steps`. A step has the
`command`, its `reply`, the `samples`, the `changes` to the output rows in
the last sample, the inputs on `program` and `preview` there, and `added`,
the inputs there that the baseline does not list. A scenario also has
`restoredBy`, `events` and the transcript rows it spans, as an output
source scenario has.

### XML push captures

`--drive-xml-pushes` captures where vMix writes the lines it pushes while it
answers `XML`. The connection subscribes to `TALLY` and `ACTS`, and each
trial writes a function and `XML` in one write, so that the lines the
function pushes and the document are due together:

- 200 trials send `PreviewInput` with the input Preview holds, which pushes
  one `TALLY` line and changes nothing. The capture reads on for 50 ms after
  the document, and each document must equal the first, meters aside.
- 10 rounds send `OverlayInput1In` with that input and then
  `OverlayInputAllOff`, each of which pushes several lines. The capture
  reads on for a second and then reads `XML` again, which must show the
  overlay channel as the function asked.

Preview must hold a listed input that is not a virtual input, and every
overlay channel must be empty. A capture that fails takes the overlays off,
over a second connection if it must, and the document at the end must equal
the first.

In the manifest, `input` is the number of the input on Preview. Each
scenario lists its `trials`. A trial has the `command`, its `reply`, the
transcript rows it spans, and `pushed`, each pushed line with `where` it
arrived: `beforeReply`, before the function's reply; `beforeXml`, before the
header of the XML reply; `insideXml`, between that header and the document;
or `afterXml`, after the document. An overlay trial also has `settledRow`,
the transcript row of the document read after it.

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
  `Output`, different inputs on Program and Preview, neither a virtual
  input, and an input it can name, as its section above describes: one
  that is neither a virtual input nor on Program or Preview, with the two
  inputs numbered after it listed and not virtual inputs either. While it
  runs, Outputs 2 to 4, External 2 and both fullscreen outputs show other
  sources than the one they are set to, and Output 2 the inputs a `Mix`
  past the mixes names.
  `--drive-bus-inputs` needs different inputs on Program and Preview,
  neither a virtual input, both with audio at fader level 100 and both muted
  or both unmuted, every input and bus gain at a whole fader level, so that
  it can restore them exactly, empty overlays, and an input that is neither
  a virtual input nor a mix on no bus. Where the preset has a mix, the first
  one must be as its section above describes. While it runs, the faders of
  the two bus inputs move to 50 and their mutes change, and those two and
  the input on no bus take turns on Program, Preview, the first overlay
  channel and the mix's buses.
  `--drive-added-inputs` needs every listed output on `Output`, different
  inputs on Program and Preview, neither a virtual input, no Blank input,
  and no input named as it names its own. While it runs, the preset lists
  up to four more inputs, and they take turns on Output 2, Preview and
  Program.
  `--drive-xml-pushes` needs empty overlays and, on Preview, a listed input
  that is not a virtual input, which it shows on the first overlay channel.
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
uncharacterised, except where a capture documents the gap.

Two sweeps cover the corpus as a whole. The simulator performs a function
only with the parameters its captures sent, so a walk over every captured
`FUNCTION` sends each to it and requires that none is recorded for its name,
its parameters or the spelling of its numbers: the simulator's declarations
cannot drift from the corpus. And the simulator starts only from a document
whose buses and overlays name inputs it lists, so every captured document is
put to that check, the `.xml` files and the documents inside the
transcripts. An output's row may name an input the document does not list,
as the rows vMix wrote for a `Mix` from 82 to 1000 in `output2-mix-sweep`
do.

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

`output-parameters-20261208` is replayed the same way, all 88 cases, a
sweep's two documents after each reply as another case's six. vMix took
46 ms to 80 ms to reply to a request that reached an output, and under 6 ms
to one whose `Input` named no input and to one it refused.

`bus-inputs-20261208` is replayed case by case, each on a simulator started
from the baseline and subscribed as the capture was: the request with each
`XML` the capture sent after it, and then the functions that restored the
case. In both the simulator must send what vMix sent, in the order vMix sent
it: the reply, each pushed line and each document, meters aside. The replay
leaves out only what the captures show vMix not to keep to, by the kind of
line a case pushed:

- where the reply falls among the lines of a mix's buses or of an overlay
  function, which vMix wrote on either side of it;
- how many times an overlay function repeats its TALLY line around the
  `Overlay1` event: each run of identical TALLY lines counts as one line,
  since the event came after 11 to 16 of the 17 lines `OverlayInputAllOff`
  pushed;
- whether a line falls before or after the first document read after the
  reply, for the lines of an overlay function and for a TALLY line pushed
  without an event, which vMix wrote before that document in 194 of the 200
  `PreviewInput` trials of `xml-pushes-20261208` and after it in 6;
- the documents vMix served while it was still at work on a request: in
  `cut-direct-input-missing` the document read 25 ms after the reply does
  not show the cut yet, where in `cut-direct-input-zero` it does.

The simulator must end on the baseline, byte for byte, record the level each
volume case set and its restoration and no other, and list nothing as
uncharacterised.

`added-inputs-20261208` is replayed case by case in the capture's order, on
one simulator, since its cases build on the inputs the earlier ones created.
The simulator gives an input it creates a key of its own, so the replay
reads each key vMix gave one as the key the simulator gave the input created
at the same step, in commands, pushed lines and documents. With that, the
whole of each step and of each restoration is compared and nothing is left
out: every reply, every pushed line and every document, in the order vMix
sent them. The capture read its connection only as it asked for a document,
so that order holds each pushed line between the two documents it arrived
between, which is what times a removal: the input still listed 25 ms after
the reply and gone 100 ms after it, with the `InputPlaying` event between
the two and the TALLY push after the second. The simulator must end on the
baseline and list nothing as uncharacterised.

`xml-pushes-20261208` is replayed trial by trial, each function written
with `XML` in one write as the capture wrote it. The reply, the pushed lines
and the documents are compared as those of `bus-inputs-20261208` are, so
where a line falls about the XML reply is not: that is a race in vMix, as
the session's own trials show. The document of that reply is compared. It
is the baseline in each of the 200 `preview-input` trials, and in each of
the 20 `overlay` trials it shows the overlay as the function left it: the
change is in a document asked for in the same write. The simulator writes
each reply whole, so no line it pushes falls between an XML header and its
document. A test that needs a line there scripts the reply with
`sim::Faults::next_raw_replies`.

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
