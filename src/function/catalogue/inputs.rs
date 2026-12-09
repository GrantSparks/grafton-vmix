//! Inputs and playback: adding, removing and playing inputs.

use std::time::Duration;

use crate::function::{Function, InputRef};

/// The kind of input `AddInput` creates, the part of its value before `|`.
///
/// This is the `AddInput` vocabulary, not the state document's: an input
/// added as [`AddInputKind::Colour`] reads back with the kind
/// [`InputKind::Colour`](crate::state::InputKind::Colour), and the kinds no
/// capture adds read back as whatever type vMix writes for them.
///
/// Evidence: in `added-inputs-20261208`, `AddInput Value=Colour|#FF0000`
/// added an input that the state document wrote with `type="Colour"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum AddInputKind {
    /// A video file (`Video`).
    Video,
    /// An image file (`Image`).
    Image,
    /// A folder of photos (`Photos`).
    Photos,
    /// A title file such as a `.gtzip` (`Title`).
    Title,
    /// A playlist file such as a `.m3u` (`VideoList`).
    VideoList,
    /// A solid colour given as an HTML colour such as `#FF0000` (`Colour`).
    Colour,
    /// An audio file (`AudioFile`).
    AudioFile,
    /// A Flash file (`Flash`).
    Flash,
    /// A PowerPoint file (`PowerPoint`).
    PowerPoint,
}

impl AddInputKind {
    fn token(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Image => "Image",
            Self::Photos => "Photos",
            Self::Title => "Title",
            Self::VideoList => "VideoList",
            Self::Colour => "Colour",
            Self::AudioFile => "AudioFile",
            Self::Flash => "Flash",
            Self::PowerPoint => "PowerPoint",
        }
    }
}

impl Function {
    /// `AddInput`: create a new input of the given kind from a file path,
    /// folder or colour. The value is sent as `<kind>|<source>`.
    ///
    /// Wire: `FUNCTION AddInput Value=Colour%7C%23FF0000`
    #[must_use]
    pub fn add_input(kind: AddInputKind, source: &str) -> Self {
        Self::known("AddInput").param("Value", format_args!("{}|{source}", kind.token()))
    }

    /// `RemoveInput`: remove an input.
    ///
    /// Wire: `FUNCTION RemoveInput Input=3`
    #[must_use]
    pub fn remove_input(input: impl Into<InputRef>) -> Self {
        Self::known("RemoveInput").param("Input", input.into())
    }

    /// `CreateVirtualInput`: add a virtual input that shows `input`.
    ///
    /// vMix lists the new input after every other, with the type
    /// `Virtual`, and titles it `Virtual - ` and the title of `input`, with
    /// that title alone as its short title (see [`Function::set_input_name`]
    /// for how its name changes later).
    ///
    /// Wire: `FUNCTION CreateVirtualInput Input=3`
    ///
    /// # Evidence
    ///
    /// In `virtual-created` of `added-inputs-20261208`,
    /// `CreateVirtualInput Input=<key>` of input 23, a Colour input titled
    /// `Capture Source`, was answered `FUNCTION OK Completed` and added
    /// input 25 of type `Virtual`, titled `Virtual - Capture Source` with
    /// the short title `Capture Source`.
    #[must_use]
    pub fn create_virtual_input(input: impl Into<InputRef>) -> Self {
        Self::known("CreateVirtualInput").param("Input", input.into())
    }

    /// `SetInputName`: rename an input, changing its title.
    ///
    /// Two names are read apart from the rest:
    ///
    /// - An empty `name` gives the input its default name back.
    /// - A `name` equal to the default name is ignored, and the input keeps
    ///   the name it has. So only an empty `name` returns an input to its
    ///   default name.
    ///
    /// A virtual input's default name is the title of the input it was made
    /// from, and vMix titles a virtual input `Virtual - ` and its name, with
    /// the name alone as its short title.
    ///
    /// Wire: `FUNCTION SetInputName Input=3&Value=Camera%201`
    ///
    /// # Evidence
    ///
    /// vMix 29.0.0.47 in `added-inputs-20261208`. A Colour input renamed
    /// `Capture Shared` was titled `Colour` again by an empty name, and the
    /// name `Colour` left it titled `Capture Shared` (`title-reset`).
    ///
    /// A virtual input made from an input titled `Capture Source` was
    /// titled `Virtual - Capture Source`, and `Virtual - Colour` once that
    /// input had its default name back (`virtual-created`). Named
    /// `Capture Shared`, it was titled `Virtual - Capture Shared`, and kept
    /// that title when its source was renamed `Capture Source`. The name
    /// `Capture Source` was then ignored, the name
    /// `Virtual - Capture Source` titled it
    /// `Virtual - Virtual - Capture Source`, and an empty name titled it
    /// `Virtual - Capture Source` (`virtual-title`).
    #[must_use]
    pub fn set_input_name(input: impl Into<InputRef>, name: &str) -> Self {
        Self::known("SetInputName")
            .param("Input", input.into())
            .param("Value", name)
    }

    /// `Play`: start playing an input.
    ///
    /// Wire: `FUNCTION Play Input=3`
    #[must_use]
    pub fn play(input: impl Into<InputRef>) -> Self {
        Self::known("Play").param("Input", input.into())
    }

    /// `Pause`: pause an input.
    ///
    /// Wire: `FUNCTION Pause Input=3`
    #[must_use]
    pub fn pause(input: impl Into<InputRef>) -> Self {
        Self::known("Pause").param("Input", input.into())
    }

    /// `PlayPause`: toggle an input between playing and paused.
    ///
    /// Wire: `FUNCTION PlayPause Input=3`
    #[must_use]
    pub fn play_pause(input: impl Into<InputRef>) -> Self {
        Self::known("PlayPause").param("Input", input.into())
    }

    /// `Restart`: return an input to its start.
    ///
    /// Wire: `FUNCTION Restart Input=3`
    #[must_use]
    pub fn restart(input: impl Into<InputRef>) -> Self {
        Self::known("Restart").param("Input", input.into())
    }

    /// `SetPosition`: seek an input to a position, sent in whole
    /// milliseconds.
    ///
    /// Wire: `FUNCTION SetPosition Input=3&Value=1500`
    #[must_use]
    pub fn set_position(input: impl Into<InputRef>, position: Duration) -> Self {
        Self::known("SetPosition")
            .param("Input", input.into())
            .param("Value", position.as_millis())
    }

    /// `SetRate`: set the playback rate of a video or video delay input,
    /// where `1` is normal speed. The rate is clamped to vMix's 0.1–4 range;
    /// NaN is sent as `1`.
    ///
    /// Wire: `FUNCTION SetRate Input=3&Value=0%2E5`
    #[must_use]
    pub fn set_rate(input: impl Into<InputRef>, rate: impl Into<f64>) -> Self {
        let rate = rate.into();
        let rate = if rate.is_nan() {
            1.0
        } else {
            rate.clamp(0.1, 4.0)
        };
        Self::known("SetRate")
            .param("Input", input.into())
            .param("Value", rate)
    }
}

#[cfg(test)]
mod tests {
    use super::super::family_tests::assert_wire;
    use super::*;

    #[test]
    fn add_input_line() {
        assert_wire(
            Function::add_input(AddInputKind::Colour, "#FF0000"),
            "FUNCTION AddInput Value=Colour%7C%23FF0000\r\n",
        );
        assert_wire(
            Function::add_input(AddInputKind::Title, "assets\\titles\\Lower Third.gtzip"),
            "FUNCTION AddInput Value=Title%7Cassets%5Ctitles%5CLower%20Third%2Egtzip\r\n",
        );
        let kinds = [
            (AddInputKind::Video, "Video"),
            (AddInputKind::Image, "Image"),
            (AddInputKind::Photos, "Photos"),
            (AddInputKind::VideoList, "VideoList"),
            (AddInputKind::AudioFile, "AudioFile"),
            (AddInputKind::Flash, "Flash"),
            (AddInputKind::PowerPoint, "PowerPoint"),
        ];
        for (kind, token) in kinds {
            assert_wire(
                Function::add_input(kind, "x"),
                format!("FUNCTION AddInput Value={token}%7Cx\r\n"),
            );
        }
    }

    #[test]
    fn remove_input_line() {
        assert_wire(
            Function::remove_input(InputRef::Key("a1b2-c3".into())),
            "FUNCTION RemoveInput Input=a1b2%2Dc3\r\n",
        );
    }

    #[test]
    fn create_virtual_input_line() {
        assert_wire(
            Function::create_virtual_input(3),
            "FUNCTION CreateVirtualInput Input=3\r\n",
        );
        // The request of `virtual-created` in `added-inputs-20261208`.
        assert_wire(
            Function::create_virtual_input(InputRef::Key(
                "1a58b4f4-b0c0-4818-ac1c-b358679833bb".into(),
            )),
            "FUNCTION CreateVirtualInput Input=1a58b4f4%2Db0c0%2D4818%2Dac1c%2Db358679833bb\r\n",
        );
    }

    #[test]
    fn set_input_name_line() {
        assert_wire(
            Function::set_input_name(3, "Camera 1"),
            "FUNCTION SetInputName Input=3&Value=Camera%201\r\n",
        );
        // The request vMix accepted in the `catalog-20261123` capture, which
        // sent the key's hyphens unescaped; both forms decode to the same key.
        let key = "a5a32cc2-e129-4d44-8a11-ff341a99d65c";
        assert_eq!(
            Function::set_input_name(InputRef::Key(key.into()), "Capture Colour").query(),
            "Input=a5a32cc2%2De129%2D4d44%2D8a11%2Dff341a99d65c&Value=Capture%20Colour"
        );
    }

    #[test]
    fn play_line() {
        assert_wire(Function::play(3), "FUNCTION Play Input=3\r\n");
    }

    #[test]
    fn pause_line() {
        assert_wire(Function::pause(3), "FUNCTION Pause Input=3\r\n");
    }

    #[test]
    fn play_pause_line() {
        assert_wire(Function::play_pause(3), "FUNCTION PlayPause Input=3\r\n");
    }

    #[test]
    fn restart_line() {
        assert_wire(Function::restart(3), "FUNCTION Restart Input=3\r\n");
    }

    #[test]
    fn set_position_line() {
        assert_wire(
            Function::set_position(3, Duration::from_millis(1_500)),
            "FUNCTION SetPosition Input=3&Value=1500\r\n",
        );
    }

    #[test]
    fn set_rate_line() {
        assert_wire(
            Function::set_rate(3, 0.5),
            "FUNCTION SetRate Input=3&Value=0%2E5\r\n",
        );
        assert_wire(
            Function::set_rate(3, 9.0),
            "FUNCTION SetRate Input=3&Value=4\r\n",
        );
        assert_wire(
            Function::set_rate(3, 0.0),
            "FUNCTION SetRate Input=3&Value=0%2E1\r\n",
        );
        assert_wire(
            Function::set_rate(3, f64::NAN),
            "FUNCTION SetRate Input=3&Value=1\r\n",
        );
        assert_wire(
            Function::set_rate(3, 2),
            "FUNCTION SetRate Input=3&Value=2\r\n",
        );
        assert_wire(
            Function::set_rate(3, 1.5_f32),
            "FUNCTION SetRate Input=3&Value=1%2E5\r\n",
        );
    }
}
