# Simulator conformance

The grafton-vmix simulator implements behaviour observed on vMix 29.0.0.47.
The [simulator API documentation](https://docs.rs/grafton-vmix/latest/grafton_vmix/sim/)
describes the supported commands and functions, their timing, and how to use
the simulator in your own tests.

## Run the checks

    make test-sim

The offline tests replay captured requests and check replies, state documents,
tally and activator pushes, and the timing of delayed effects. They run on
Linux, macOS and Windows without a switcher. The simulator is built with the
client feature disabled for these checks.

For a separate read-only check against your own switcher, set the host name
and run the following command. Set VMIX_PORT if the TCP API uses a port
other than 8099.

    make conform-readonly VMIX_HOST=vmix.example

The optional conform-contracts target accepts an existing, complete capture
directory through VMIX_CAPTURE_INPUT and replays it offline.

## Fixture layout

Each subdirectory of [tests/corpus/29.0.0.47](../tests/corpus/29.0.0.47) contains
one recorded session. Its manifest.json describes the scenarios and whether
the session completed and restored the switcher's starting state. The XML
files are state snapshots, including the original CRLF line endings. The
transcript.json.gz file contains timestamped rows with connection IDs,
directions, frame kinds and base64-encoded bytes.

Site-specific values such as preset paths use same-length placeholders, so
frame lengths, byte offsets and timestamps are preserved. The simulator's
default state document comes from the
[read-only baseline](../tests/corpus/29.0.0.47/readonly-20261123/state-01.xml).

| Sessions | Behaviour exercised |
| --- | --- |
| readonly, edges and connections | Command framing, query and subscription replies, input addressing and idle connections |
| drive, events, switching contracts and cut-during-fade | Switching, transitions, overlays, audio controls and push order |
| project, catalog, added-inputs and media | Presets, input names and keys, virtual inputs, title text and stinger transitions |
| outputs, output-sources, output-parameters and bus-inputs | Output routing, Program and Preview selection, fade to black and streaming state |
| fenced-queries and xml-pushes | Query reply boundaries and pushes interleaved with commands and XML replies |
| volume-fades and PTZ contracts | Fader timing and an observed virtual PTZ recall and return |

When submitting evidence for a new behaviour, include the request, reply,
relevant state snapshots and any subscribed pushes. Include timing when it
affects the outcome. Review state documents, manifests and decoded transcript
rows for site-specific information before sharing them, and preserve frame
lengths and line endings when substituting placeholders.
