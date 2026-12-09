//! Outputs: recording, streaming, external output, snapshots and output
//! routing.

use crate::function::{Function, InputRef, MixNumber};
use crate::vocabulary::{self, Unrecognised, Vocabulary};

/// One of vMix's three independently controllable streams, numbered from 1
/// like every other numbered family. The streaming functions count streams
/// from 0, so they send one less: stream 1 is `Value=0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(extend("enum" = [1, 2, 3]))
)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "1 | 2 | 3"))]
#[cfg_attr(feature = "serde", serde(try_from = "u32", into = "u32"))]
pub enum StreamNumber {
    /// The primary stream (`Value=0`).
    One = 1,
    /// The second stream (`Value=1`).
    Two = 2,
    /// The third stream (`Value=2`).
    Three = 3,
}

numbered_family!(StreamNumber, "stream", "1 to 3", [One, Two, Three]);

impl StreamNumber {
    /// The `Value` the streaming functions take for this stream, which
    /// counts from 0.
    const fn parameter(self) -> u32 {
        self.number() - 1
    }
}

/// An output whose source `SetOutput…` functions change.
/// External 1 follows the main Program output (Output 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum OutputSlot {
    /// Output 2 (`SetOutput2`).
    Output2,
    /// Output 3 (`SetOutput3`).
    Output3,
    /// Output 4 (`SetOutput4`).
    Output4,
    /// The fullscreen output (`SetOutputFullscreen`).
    Fullscreen,
    /// The second fullscreen output (`SetOutputFullscreen2`).
    Fullscreen2,
}

impl OutputSlot {
    /// Every slot.
    pub const ALL: [Self; 5] = [
        Self::Output2,
        Self::Output3,
        Self::Output4,
        Self::Fullscreen,
        Self::Fullscreen2,
    ];

    fn function_name(self) -> &'static str {
        match self {
            Self::Output2 => "SetOutput2",
            Self::Output3 => "SetOutput3",
            Self::Output4 => "SetOutput4",
            Self::Fullscreen => "SetOutputFullscreen",
            Self::Fullscreen2 => "SetOutputFullscreen2",
        }
    }
}

/// What an output shows: the `Value` of a `SetOutput…` function, and the
/// source of an output row in the state document
/// ([`Output::source`](crate::state::Output::source)).
///
/// The four bus names are an open vocabulary (see the
/// [`state`](crate::state#vocabularies) module): [`From<&str>`] reads
/// `Output`, `Preview`, `MultiView` and `Replay` as their variants in any
/// ASCII case, and any other text, a bare `Input` or `Mix` included, as
/// [`OutputSource::Other`] with the text as written.
///
/// JSON writes a bus name as its camelCase variant name, such as
/// `"multiView"`, and the other variants as an object with one member:
/// `{"input": 3}`, `{"mix": 2}` or `{"other": "39"}`. Reading
/// `{"other": "Preview"}` gives [`OutputSource::Preview`], as
/// [`From<&str>`] does.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(from = "json::OutputSource", into = "json::OutputSource")
)]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(with = "json::OutputSource")
)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(as = "json::OutputSource"))]
#[non_exhaustive]
pub enum OutputSource {
    /// The main Program output (`Output`).
    Output,
    /// Preview (`Preview`).
    Preview,
    /// The multiview (`MultiView`).
    MultiView,
    /// The replay output (`Replay`).
    Replay,
    /// One input (`Input`, with an `Input` parameter). An input that vMix
    /// does not find leaves the output as it is. The two bus selectors
    /// [`InputRef::Preview`] and [`InputRef::Program`] show the bus itself,
    /// as [`Preview`](Self::Preview) and [`Output`](Self::Output) do.
    ///
    /// Evidence: in `output-parameters-20261208`, an unlisted and an empty
    /// input left output 2 as it was (`output2-input-unlisted`,
    /// `output2-input-empty`), and `SetOutput2` wrote `source="Preview"` for
    /// `0` and `source="Output"` for `-1` (`output2-input-zero`,
    /// `output2-input-minus-one`).
    Input(InputRef),
    /// One mix from 1 to 60, sent as `Value=Mix` with a `Mix` parameter
    /// from 0 to 59. Parameter 0 selects the main mix.
    /// The state document reads the output back as the same
    /// [`MixNumber`].
    ///
    /// Evidence: that `Mix` counts from 0 is inferred from `PreviewInput`
    /// and `ActiveInput` (see [`MixNumber`]): the document writes the
    /// parameter back and does not show which mix the output then shows.
    /// `output-parameters-20261208` shows what vMix 29.0.0.47 writes back
    /// for `SetOutput2`. Each `Mix` from 0 to 59, mixes 1 to 60, became the
    /// output's `mix`, beside `source="Mix"`. Each `Mix` from 60 up gave
    /// `source="Input"` with the parameter less 59 as its `inputNumber`,
    /// whether or not the document lists that input: 60 gave input 1, and
    /// 1000 gave input 941 in a document of 22 inputs (`output2-mix-sweep`).
    /// 2147483647 was refused with
    /// `FUNCTION ER Arithmetic operation resulted in an overflow.`
    /// (`output2-mix-largest`). 2147483648, which is no 32-bit integer, read
    /// as 0 (`output2-mix-past-largest`), as text that is no integer does
    /// (`output2-mix-text`). A `Mix` below 0, which this type cannot send,
    /// left a number as the source (see
    /// [`Output::source`](crate::state::Output::source)).
    Mix(MixNumber),
    /// Text this crate does not read as a source, sent as the `Value` as
    /// written. The state document writes a number here where a function
    /// sent a `Mix` below 0 (see
    /// [`Output::source`](crate::state::Output::source)).
    Other(Unrecognised),
}

impl Vocabulary for OutputSource {
    const NAMES: &'static [(&'static str, Self)] = &[
        ("Output", Self::Output),
        ("Preview", Self::Preview),
        ("MultiView", Self::MultiView),
        ("Replay", Self::Replay),
    ];

    fn unrecognised(text: Unrecognised) -> Self {
        Self::Other(text)
    }
}

impl From<&str> for OutputSource {
    /// The bus `text` names, ignoring ASCII case, or
    /// [`OutputSource::Other`] with `text` as written.
    fn from(text: &str) -> Self {
        vocabulary::read(text)
    }
}

impl From<String> for OutputSource {
    /// The bus `text` names, ignoring ASCII case, or
    /// [`OutputSource::Other`] with `text` as written.
    fn from(text: String) -> Self {
        vocabulary::read(text)
    }
}

/// The JSON form of [`OutputSource`](super::OutputSource), whose `Other`
/// holds plain text; reading it back goes through `From<String>`, so a bus
/// name in `other` reads as that bus.
#[cfg(any(feature = "serde", feature = "schemars", feature = "ts-rs"))]
mod json {
    use crate::function::{InputRef, MixNumber};

    #[derive(Clone)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    #[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
    #[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
    #[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
    pub(super) enum OutputSource {
        Output,
        Preview,
        MultiView,
        Replay,
        Input(InputRef),
        Mix(MixNumber),
        Other(String),
    }

    impl From<super::OutputSource> for OutputSource {
        fn from(source: super::OutputSource) -> Self {
            match source {
                super::OutputSource::Output => Self::Output,
                super::OutputSource::Preview => Self::Preview,
                super::OutputSource::MultiView => Self::MultiView,
                super::OutputSource::Replay => Self::Replay,
                super::OutputSource::Input(input) => Self::Input(input),
                super::OutputSource::Mix(mix) => Self::Mix(mix),
                super::OutputSource::Other(text) => Self::Other(text.as_str().to_owned()),
            }
        }
    }

    impl From<OutputSource> for super::OutputSource {
        fn from(source: OutputSource) -> Self {
            match source {
                OutputSource::Output => Self::Output,
                OutputSource::Preview => Self::Preview,
                OutputSource::MultiView => Self::MultiView,
                OutputSource::Replay => Self::Replay,
                OutputSource::Input(input) => Self::Input(input),
                OutputSource::Mix(mix) => Self::Mix(mix),
                OutputSource::Other(text) => Self::from(text),
            }
        }
    }
}

impl Function {
    /// `StartRecording`: start recording.
    ///
    /// Wire: `FUNCTION StartRecording`
    #[must_use]
    pub fn start_recording() -> Self {
        Self::known("StartRecording")
    }

    /// `StopRecording`: stop recording.
    ///
    /// Wire: `FUNCTION StopRecording`
    #[must_use]
    pub fn stop_recording() -> Self {
        Self::known("StopRecording")
    }

    /// `StartStopRecording`: toggle recording.
    ///
    /// Wire: `FUNCTION StartStopRecording`
    #[must_use]
    pub fn start_stop_recording() -> Self {
        Self::known("StartStopRecording")
    }

    /// `StartStreaming`: start every stream. Use [`Self::start_streaming_at`]
    /// to start a single stream.
    ///
    /// Wire: `FUNCTION StartStreaming`
    #[must_use]
    pub fn start_streaming() -> Self {
        Self::known("StartStreaming")
    }

    /// `StopStreaming`: stop every stream. Use [`Self::stop_streaming_at`]
    /// to stop a single stream.
    ///
    /// Wire: `FUNCTION StopStreaming`
    #[must_use]
    pub fn stop_streaming() -> Self {
        Self::known("StopStreaming")
    }

    /// `StartStopStreaming`: toggle every stream. Use
    /// [`Self::start_stop_streaming_at`] to toggle a single stream.
    ///
    /// Wire: `FUNCTION StartStopStreaming`
    #[must_use]
    pub fn start_stop_streaming() -> Self {
        Self::known("StartStopStreaming")
    }

    /// `StartStreaming` with `Value`: start a single stream.
    ///
    /// Wire: `FUNCTION StartStreaming Value=0` for [`StreamNumber::One`]
    #[must_use]
    pub fn start_streaming_at(stream: StreamNumber) -> Self {
        Self::start_streaming().param("Value", stream.parameter())
    }

    /// `StopStreaming` with `Value`: stop a single stream.
    ///
    /// Wire: `FUNCTION StopStreaming Value=1` for [`StreamNumber::Two`]
    #[must_use]
    pub fn stop_streaming_at(stream: StreamNumber) -> Self {
        Self::stop_streaming().param("Value", stream.parameter())
    }

    /// `StartStopStreaming` with `Value`: toggle a single stream.
    ///
    /// Wire: `FUNCTION StartStopStreaming Value=2` for [`StreamNumber::Three`]
    #[must_use]
    pub fn start_stop_streaming_at(stream: StreamNumber) -> Self {
        Self::start_stop_streaming().param("Value", stream.parameter())
    }

    /// `StartExternal`: start the external output.
    ///
    /// Wire: `FUNCTION StartExternal`
    #[must_use]
    pub fn start_external() -> Self {
        Self::known("StartExternal")
    }

    /// `StopExternal`: stop the external output.
    ///
    /// Wire: `FUNCTION StopExternal`
    #[must_use]
    pub fn stop_external() -> Self {
        Self::known("StopExternal")
    }

    /// `StartStopExternal`: toggle the external output.
    ///
    /// Wire: `FUNCTION StartStopExternal`
    #[must_use]
    pub fn start_stop_external() -> Self {
        Self::known("StartStopExternal")
    }

    /// `Snapshot`: save an image of Program, asking for a filename in a
    /// save dialog on the vMix machine. Use [`Self::snapshot_to`] to name
    /// the file.
    ///
    /// Wire: `FUNCTION Snapshot`
    #[must_use]
    pub fn snapshot() -> Self {
        Self::known("Snapshot")
    }

    /// `Snapshot` with `Value`: save an image of Program to `filename`, a
    /// path on the vMix machine that may contain a date format such as
    /// `{0:dd MMM yyyy}`.
    ///
    /// Wire: `FUNCTION Snapshot Value=captures%5Cshot%2Ejpg`
    #[must_use]
    pub fn snapshot_to(filename: &str) -> Self {
        Self::snapshot().param("Value", filename)
    }

    /// `SnapshotInput`: save an image of one input, asking for a filename
    /// in a save dialog on the vMix machine. Use [`Self::snapshot_input_to`]
    /// to name the file.
    ///
    /// Wire: `FUNCTION SnapshotInput Input=3`
    #[must_use]
    pub fn snapshot_input(input: impl Into<InputRef>) -> Self {
        Self::known("SnapshotInput").param("Input", input.into())
    }

    /// `SnapshotInput` with `Value`: save an image of one input to
    /// `filename`, a path on the vMix machine.
    ///
    /// Wire: `FUNCTION SnapshotInput Input=3&Value=captures%5Cshot%2Ejpg`
    #[must_use]
    pub fn snapshot_input_to(input: impl Into<InputRef>, filename: &str) -> Self {
        Self::snapshot_input(input).param("Value", filename)
    }

    /// Change what an output shows using its `SetOutput…` function.
    /// vMix also accepts `SetOutputExternal2` for [`OutputSlot::Output2`].
    ///
    /// Wire: `FUNCTION SetOutput2 Value=Preview` or
    /// `FUNCTION SetOutput2 Value=Input&Input=3` or, for mix 2,
    /// `FUNCTION SetOutput2 Value=Mix&Mix=1`; [`OutputSource::Other`] sends
    /// its text as the `Value`.
    #[must_use]
    pub fn set_output(slot: OutputSlot, source: OutputSource) -> Self {
        let function = Self::known(slot.function_name());
        match source {
            OutputSource::Output => function.param("Value", "Output"),
            OutputSource::Preview => function.param("Value", "Preview"),
            OutputSource::MultiView => function.param("Value", "MultiView"),
            OutputSource::Replay => function.param("Value", "Replay"),
            OutputSource::Input(input) => function.param("Value", "Input").param("Input", input),
            OutputSource::Mix(mix) => function.param("Value", "Mix").param("Mix", mix.parameter()),
            OutputSource::Other(text) => function.param("Value", text.as_str()),
        }
    }

    /// `Fullscreen`: toggle the fullscreen output.
    ///
    /// Wire: `FUNCTION Fullscreen`
    #[must_use]
    pub fn fullscreen() -> Self {
        Self::known("Fullscreen")
    }

    /// `FullscreenOn`: turn the fullscreen output on.
    ///
    /// Wire: `FUNCTION FullscreenOn`
    #[must_use]
    pub fn fullscreen_on() -> Self {
        Self::known("FullscreenOn")
    }

    /// `FullscreenOff`: turn the fullscreen output off.
    ///
    /// Wire: `FUNCTION FullscreenOff`
    #[must_use]
    pub fn fullscreen_off() -> Self {
        Self::known("FullscreenOff")
    }
}

#[cfg(test)]
mod tests {
    use super::super::family_tests::assert_wire;
    use super::*;

    #[test]
    fn start_recording_line() {
        assert_wire(Function::start_recording(), "FUNCTION StartRecording\r\n");
    }

    #[test]
    fn stop_recording_line() {
        assert_wire(Function::stop_recording(), "FUNCTION StopRecording\r\n");
    }

    #[test]
    fn start_stop_recording_line() {
        assert_wire(
            Function::start_stop_recording(),
            "FUNCTION StartStopRecording\r\n",
        );
    }

    #[test]
    fn start_streaming_line() {
        assert_wire(Function::start_streaming(), "FUNCTION StartStreaming\r\n");
    }

    #[test]
    fn stop_streaming_line() {
        assert_wire(Function::stop_streaming(), "FUNCTION StopStreaming\r\n");
    }

    #[test]
    fn start_stop_streaming_line() {
        assert_wire(
            Function::start_stop_streaming(),
            "FUNCTION StartStopStreaming\r\n",
        );
    }

    #[test]
    fn indexed_streaming_sends_the_explicit_stream_value() {
        for (stream, index) in StreamNumber::ALL.into_iter().zip(0..) {
            assert_wire(
                Function::start_streaming_at(stream),
                format!("FUNCTION StartStreaming Value={index}\r\n"),
            );
            assert_wire(
                Function::stop_streaming_at(stream),
                format!("FUNCTION StopStreaming Value={index}\r\n"),
            );
            assert_wire(
                Function::start_stop_streaming_at(stream),
                format!("FUNCTION StartStopStreaming Value={index}\r\n"),
            );
        }
    }

    #[test]
    fn stream_numbers_count_from_one_and_reject_out_of_range_values() {
        super::super::family_tests::numbered(&StreamNumber::ALL, "stream", 1);
        assert_eq!(
            StreamNumber::try_from(0).unwrap_err().to_string(),
            "0 is not a stream (expected 1 to 3)"
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn stream_numbers_serialize_as_numbers() {
        super::super::family_tests::serde_round_trip(StreamNumber::One, "1", "0");
        super::super::family_tests::serde_round_trip(StreamNumber::Two, "2", "\"2\"");
        super::super::family_tests::serde_round_trip(StreamNumber::Three, "3", "4");
    }

    #[test]
    fn start_external_line() {
        assert_wire(Function::start_external(), "FUNCTION StartExternal\r\n");
    }

    #[test]
    fn stop_external_line() {
        assert_wire(Function::stop_external(), "FUNCTION StopExternal\r\n");
    }

    #[test]
    fn start_stop_external_line() {
        assert_wire(
            Function::start_stop_external(),
            "FUNCTION StartStopExternal\r\n",
        );
    }

    #[test]
    fn snapshot_line() {
        assert_wire(
            Function::snapshot_to("captures\\shot.jpg"),
            "FUNCTION Snapshot Value=captures%5Cshot%2Ejpg\r\n",
        );
        assert_wire(Function::snapshot(), "FUNCTION Snapshot\r\n");
    }

    #[test]
    fn snapshot_input_line() {
        assert_wire(
            Function::snapshot_input_to(3, "captures\\shot.jpg"),
            "FUNCTION SnapshotInput Input=3&Value=captures%5Cshot%2Ejpg\r\n",
        );
        assert_wire(
            Function::snapshot_input(3),
            "FUNCTION SnapshotInput Input=3\r\n",
        );
    }

    #[test]
    fn set_output_line() {
        let slots = [
            (OutputSlot::Output2, "SetOutput2"),
            (OutputSlot::Output3, "SetOutput3"),
            (OutputSlot::Output4, "SetOutput4"),
            (OutputSlot::Fullscreen, "SetOutputFullscreen"),
            (OutputSlot::Fullscreen2, "SetOutputFullscreen2"),
        ];
        for (slot, name) in slots {
            assert_wire(
                Function::set_output(slot, OutputSource::Preview),
                format!("FUNCTION {name} Value=Preview\r\n"),
            );
            let input = InputRef::Title("Studio & Hall".into());
            assert_wire(
                Function::set_output(slot, OutputSource::Input(input)),
                format!("FUNCTION {name} Value=Input&Input=Studio%20%26%20Hall\r\n"),
            );
        }
        for query in ["Value=Preview", "Value=Input&Input=Studio%20%26%20Hall"] {
            assert_wire(
                Function::parse(&format!("SetOutputExternal2 {query}")).unwrap(),
                format!("FUNCTION SetOutputExternal2 {query}\r\n"),
            );
        }
        let sources = [
            (OutputSource::Output, "Value=Output"),
            (OutputSource::MultiView, "Value=MultiView"),
            (OutputSource::Replay, "Value=Replay"),
            (OutputSource::Input(3.into()), "Value=Input&Input=3"),
            (OutputSource::Mix(MixNumber::MAIN), "Value=Mix&Mix=0"),
            (OutputSource::Mix(MixNumber::MAX), "Value=Mix&Mix=59"),
            (
                OutputSource::Mix(MixNumber::try_from(3).unwrap()),
                "Value=Mix&Mix=2",
            ),
        ];
        for (source, query) in sources {
            assert_wire(
                Function::set_output(OutputSlot::Output2, source),
                format!("FUNCTION SetOutput2 {query}\r\n"),
            );
        }
    }

    #[test]
    fn fullscreen_line() {
        assert_wire(Function::fullscreen(), "FUNCTION Fullscreen\r\n");
    }

    #[test]
    fn fullscreen_on_line() {
        assert_wire(Function::fullscreen_on(), "FUNCTION FullscreenOn\r\n");
    }

    #[test]
    fn fullscreen_off_line() {
        assert_wire(Function::fullscreen_off(), "FUNCTION FullscreenOff\r\n");
    }
}
