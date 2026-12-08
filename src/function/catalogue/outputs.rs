//! Outputs: recording, streaming, external output, snapshots and output
//! routing.

use crate::function::{Function, InputRef};

/// The zero-based index of one of vMix's three independently controllable streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(extend("enum" = [0, 1, 2]))
)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "0 | 1 | 2"))]
#[cfg_attr(feature = "serde", serde(try_from = "u32", into = "u32"))]
pub enum StreamIndex {
    /// The primary stream (`Value=0`).
    First = 0,
    /// The second stream (`Value=1`).
    Second = 1,
    /// The third stream (`Value=2`).
    Third = 2,
}

impl StreamIndex {
    /// Every independently controllable stream, in index order.
    pub const ALL: [Self; 3] = [Self::First, Self::Second, Self::Third];

    /// The zero-based index sent as vMix's `Value`.
    #[must_use]
    pub fn index(self) -> u32 {
        self as u32
    }
}

impl From<StreamIndex> for u32 {
    fn from(stream: StreamIndex) -> Self {
        stream.index()
    }
}

impl TryFrom<u32> for StreamIndex {
    type Error = InvalidStreamIndex;

    fn try_from(index: u32) -> Result<Self, Self::Error> {
        match index {
            0 => Ok(Self::First),
            1 => Ok(Self::Second),
            2 => Ok(Self::Third),
            _ => Err(InvalidStreamIndex { index }),
        }
    }
}

/// A stream index outside the independently controllable range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("stream index {index} is outside the range 0-2")]
#[non_exhaustive]
pub struct InvalidStreamIndex {
    /// The zero-based index that was supplied.
    pub index: u32,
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
    /// The External2 output (`SetOutputExternal2`). In the
    /// `output-sources-20261207` capture vMix 29.0.0.47 changed the row of
    /// Output 2 for it, as for `SetOutput2`.
    External2,
    /// The fullscreen output (`SetOutputFullscreen`).
    Fullscreen,
    /// The second fullscreen output (`SetOutputFullscreen2`).
    Fullscreen2,
}

impl OutputSlot {
    fn function_name(self) -> &'static str {
        match self {
            Self::Output2 => "SetOutput2",
            Self::Output3 => "SetOutput3",
            Self::Output4 => "SetOutput4",
            Self::External2 => "SetOutputExternal2",
            Self::Fullscreen => "SetOutputFullscreen",
            Self::Fullscreen2 => "SetOutputFullscreen2",
        }
    }
}

/// What an output shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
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
    /// does not find leaves the output as it is (`output2-input-unlisted`
    /// and `output2-input-empty` in `output-parameters-20261208`). The two
    /// numbers that select a bus (see [`InputRef`]) show the bus and not the
    /// input on it: in that capture `SetOutput2` wrote `source="Preview"`
    /// for `0` and `source="Output"` for `-1` (`output2-input-zero`,
    /// `output2-input-minus-one`), as [`Preview`](Self::Preview) and
    /// [`Output`](Self::Output) do.
    Input(InputRef),
    /// One mix (`Mix`, with a `Mix` parameter). The number is passed through
    /// as vMix's `Mix` parameter unchanged.
    ///
    /// That parameter counts from 0, the main mix, so it is one less than
    /// the number the state document gives a mix
    /// ([`Mix::number`](crate::state::Mix::number)). In
    /// `bus-inputs-20261208`, `PreviewInput` and `ActiveInput` with `Mix=1`
    /// moved the buses of `<mix number="2">` (`preview-input-mix`,
    /// `active-input-mix`), and `PreviewInput` with `Mix=2` changed nothing
    /// in that document, whose only `<mix>` is that one
    /// (`preview-input-mix-number`). For an output this reading is inferred
    /// from those functions: the document writes the number back and does
    /// not show which mix the output then shows.
    ///
    /// `output-parameters-20261208` shows what vMix 29.0.0.47 writes back
    /// for `SetOutput2`. Each number from 0 to 59 became the output's `mix`,
    /// beside `source="Mix"`. Each number sent from 60 up gave
    /// `source="Input"` with the number less 59 as its `inputNumber`,
    /// whether or not the document lists that input: 60 gave input 1, and
    /// 1000 gave input 941 in a document of 22 inputs (`output2-mix-sweep`).
    /// 2147483647 was refused with
    /// `FUNCTION ER Arithmetic operation resulted in an overflow.`
    /// (`output2-mix-largest`). 2147483648, which is no 32-bit integer, read
    /// as 0 (`output2-mix-past-largest`), as text that is no integer does
    /// (`output2-mix-text`). A `Mix` below 0, which this type cannot send,
    /// left a number as the source (see
    /// [`Output::source`](crate::state::Output::source)).
    Mix(u32),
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
    /// Wire: `FUNCTION StartStreaming Value=0`
    #[must_use]
    pub fn start_streaming_at(stream: StreamIndex) -> Self {
        Self::start_streaming().param("Value", stream.index())
    }

    /// `StopStreaming` with `Value`: stop a single stream.
    ///
    /// Wire: `FUNCTION StopStreaming Value=1`
    #[must_use]
    pub fn stop_streaming_at(stream: StreamIndex) -> Self {
        Self::stop_streaming().param("Value", stream.index())
    }

    /// `StartStopStreaming` with `Value`: toggle a single stream.
    ///
    /// Wire: `FUNCTION StartStopStreaming Value=2`
    #[must_use]
    pub fn start_stop_streaming_at(stream: StreamIndex) -> Self {
        Self::start_stop_streaming().param("Value", stream.index())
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

    /// `Snapshot`: save an image of Program. `filename` is a path on the
    /// vMix machine and may contain a date format such as `{0:dd MMM yyyy}`;
    /// without one vMix opens a save dialog.
    ///
    /// Wire: `FUNCTION Snapshot Value=C%3A%5Cshot%2Ejpg`
    #[must_use]
    pub fn snapshot(filename: Option<&str>) -> Self {
        let function = Self::known("Snapshot");
        match filename {
            Some(filename) => function.param("Value", filename),
            None => function,
        }
    }

    /// `SnapshotInput`: save an image of one input. `filename` is a path on
    /// the vMix machine; without one vMix opens a save dialog.
    ///
    /// Wire: `FUNCTION SnapshotInput Input=3&Value=C%3A%5Cshot%2Ejpg`
    #[must_use]
    pub fn snapshot_input(input: impl Into<InputRef>, filename: Option<&str>) -> Self {
        let function = Self::known("SnapshotInput").param("Input", input.into());
        match filename {
            Some(filename) => function.param("Value", filename),
            None => function,
        }
    }

    /// `SetOutput2`, `SetOutput3`, `SetOutput4`, `SetOutputExternal2`,
    /// `SetOutputFullscreen` and `SetOutputFullscreen2`: change what an
    /// output shows.
    ///
    /// Wire: `FUNCTION SetOutput2 Value=Preview` or
    /// `FUNCTION SetOutput2 Value=Input&Input=3` or
    /// `FUNCTION SetOutput2 Value=Mix&Mix=2`
    #[must_use]
    pub fn set_output(slot: OutputSlot, source: OutputSource) -> Self {
        let function = Self::known(slot.function_name());
        match source {
            OutputSource::Output => function.param("Value", "Output"),
            OutputSource::Preview => function.param("Value", "Preview"),
            OutputSource::MultiView => function.param("Value", "MultiView"),
            OutputSource::Replay => function.param("Value", "Replay"),
            OutputSource::Input(input) => function.param("Value", "Input").param("Input", input),
            OutputSource::Mix(mix) => function.param("Value", "Mix").param("Mix", mix),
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
    use super::*;

    #[test]
    fn start_recording_line() {
        assert_eq!(
            Function::start_recording().line(),
            "FUNCTION StartRecording\r\n"
        );
    }

    #[test]
    fn stop_recording_line() {
        assert_eq!(
            Function::stop_recording().line(),
            "FUNCTION StopRecording\r\n"
        );
    }

    #[test]
    fn start_stop_recording_line() {
        assert_eq!(
            Function::start_stop_recording().line(),
            "FUNCTION StartStopRecording\r\n"
        );
    }

    #[test]
    fn start_streaming_line() {
        assert_eq!(
            Function::start_streaming().line(),
            "FUNCTION StartStreaming\r\n"
        );
    }

    #[test]
    fn stop_streaming_line() {
        assert_eq!(
            Function::stop_streaming().line(),
            "FUNCTION StopStreaming\r\n"
        );
    }

    #[test]
    fn start_stop_streaming_line() {
        assert_eq!(
            Function::start_stop_streaming().line(),
            "FUNCTION StartStopStreaming\r\n"
        );
    }

    #[test]
    fn indexed_streaming_sends_the_explicit_stream_value() {
        for (stream, index) in StreamIndex::ALL.into_iter().zip(0..) {
            assert_eq!(
                Function::start_streaming_at(stream).line(),
                format!("FUNCTION StartStreaming Value={index}\r\n")
            );
            assert_eq!(
                Function::stop_streaming_at(stream).line(),
                format!("FUNCTION StopStreaming Value={index}\r\n")
            );
            assert_eq!(
                Function::start_stop_streaming_at(stream).line(),
                format!("FUNCTION StartStopStreaming Value={index}\r\n")
            );
        }
    }

    #[test]
    fn stream_indices_are_zero_based_and_reject_out_of_range_values() {
        for (stream, index) in StreamIndex::ALL.into_iter().zip(0..) {
            assert_eq!(u32::from(stream), index);
            assert_eq!(StreamIndex::try_from(index), Ok(stream));
        }
        for index in [3, u32::MAX] {
            assert_eq!(
                StreamIndex::try_from(index),
                Err(InvalidStreamIndex { index })
            );
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn stream_indices_serialize_as_numbers() {
        super::super::family_tests::serde_round_trip(StreamIndex::First, "0", "-1");
        super::super::family_tests::serde_round_trip(StreamIndex::Second, "1", "\"1\"");
        super::super::family_tests::serde_round_trip(StreamIndex::Third, "2", "3");
    }

    #[test]
    fn start_external_line() {
        assert_eq!(
            Function::start_external().line(),
            "FUNCTION StartExternal\r\n"
        );
    }

    #[test]
    fn stop_external_line() {
        assert_eq!(
            Function::stop_external().line(),
            "FUNCTION StopExternal\r\n"
        );
    }

    #[test]
    fn start_stop_external_line() {
        assert_eq!(
            Function::start_stop_external().line(),
            "FUNCTION StartStopExternal\r\n"
        );
    }

    #[test]
    fn snapshot_line() {
        assert_eq!(
            Function::snapshot(Some("C:\\shot.jpg")).line(),
            "FUNCTION Snapshot Value=C%3A%5Cshot%2Ejpg\r\n"
        );
        assert_eq!(Function::snapshot(None).line(), "FUNCTION Snapshot\r\n");
    }

    #[test]
    fn snapshot_input_line() {
        assert_eq!(
            Function::snapshot_input(3, Some("C:\\shot.jpg")).line(),
            "FUNCTION SnapshotInput Input=3&Value=C%3A%5Cshot%2Ejpg\r\n"
        );
        assert_eq!(
            Function::snapshot_input(3, None).line(),
            "FUNCTION SnapshotInput Input=3\r\n"
        );
    }

    #[test]
    fn set_output_line() {
        let slots = [
            (OutputSlot::Output2, "SetOutput2"),
            (OutputSlot::Output3, "SetOutput3"),
            (OutputSlot::Output4, "SetOutput4"),
            (OutputSlot::External2, "SetOutputExternal2"),
            (OutputSlot::Fullscreen, "SetOutputFullscreen"),
            (OutputSlot::Fullscreen2, "SetOutputFullscreen2"),
        ];
        for (slot, name) in slots {
            assert_eq!(
                Function::set_output(slot, OutputSource::Preview).line(),
                format!("FUNCTION {name} Value=Preview\r\n")
            );
            let input = InputRef::Title("Studio & Hall".into());
            assert_eq!(
                Function::set_output(slot, OutputSource::Input(input)).line(),
                format!("FUNCTION {name} Value=Input&Input=Studio%20%26%20Hall\r\n")
            );
        }
        let sources = [
            (OutputSource::Output, "Value=Output"),
            (OutputSource::MultiView, "Value=MultiView"),
            (OutputSource::Replay, "Value=Replay"),
            (OutputSource::Input(3.into()), "Value=Input&Input=3"),
            (OutputSource::Mix(2), "Value=Mix&Mix=2"),
        ];
        for (source, query) in sources {
            assert_eq!(
                Function::set_output(OutputSlot::Output2, source).line(),
                format!("FUNCTION SetOutput2 {query}\r\n")
            );
        }
    }

    #[test]
    fn fullscreen_line() {
        assert_eq!(Function::fullscreen().line(), "FUNCTION Fullscreen\r\n");
    }

    #[test]
    fn fullscreen_on_line() {
        assert_eq!(
            Function::fullscreen_on().line(),
            "FUNCTION FullscreenOn\r\n"
        );
    }

    #[test]
    fn fullscreen_off_line() {
        assert_eq!(
            Function::fullscreen_off().line(),
            "FUNCTION FullscreenOff\r\n"
        );
    }
}
