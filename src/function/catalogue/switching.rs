//! Switching: cuts, transitions, stingers and fade to black.

use crate::function::{Function, InputRef};

/// One of vMix's eight stinger transitions, `Stinger1` to `Stinger8`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(extend("enum" = [1, 2, 3, 4, 5, 6, 7, 8]))
)]
#[cfg_attr(
    feature = "ts-rs",
    derive(ts_rs::TS),
    ts(type = "1 | 2 | 3 | 4 | 5 | 6 | 7 | 8")
)]
#[cfg_attr(feature = "serde", serde(try_from = "u32", into = "u32"))]
pub enum Stinger {
    /// Stinger 1.
    One = 1,
    /// Stinger 2.
    Two = 2,
    /// Stinger 3.
    Three = 3,
    /// Stinger 4.
    Four = 4,
    /// Stinger 5.
    Five = 5,
    /// Stinger 6.
    Six = 6,
    /// Stinger 7.
    Seven = 7,
    /// Stinger 8.
    Eight = 8,
}

numbered_family!(
    Stinger,
    "stinger",
    [One, Two, Three, Four, Five, Six, Seven, Eight]
);

/// One of the four transition buttons in the vMix main window,
/// `Transition1` to `Transition4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(extend("enum" = [1, 2, 3, 4]))
)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "1 | 2 | 3 | 4"))]
#[cfg_attr(feature = "serde", serde(try_from = "u32", into = "u32"))]
pub enum TransitionButton {
    /// Transition button 1.
    One = 1,
    /// Transition button 2.
    Two = 2,
    /// Transition button 3.
    Three = 3,
    /// Transition button 4.
    Four = 4,
}

numbered_family!(
    TransitionButton,
    "transition button",
    [One, Two, Three, Four]
);

impl Function {
    /// `Cut`: swap Program and Preview in the captured parameterless case.
    /// [`input`](Function::input) can encode an explicit target. The effect
    /// of that parameterized form still needs switcher verification.
    ///
    /// Wire: `FUNCTION Cut`, or `FUNCTION Cut Input=3`
    #[must_use]
    pub fn cut() -> Self {
        Self::known("Cut")
    }

    /// `ActiveInput`: put an input on Program at once, leaving Preview as it
    /// is.
    ///
    /// In `bus-inputs-20261208`, with input 3 on Program and input 2 on
    /// Preview, the state document read straight after the reply to
    /// `ActiveInput Input=4` had input 4 on Program and input 2 still on
    /// Preview (`active-input-number`). `ActiveInput Input=0` put input 2,
    /// the input on Preview, on Program and left it on Preview as well
    /// (`active-input-zero`).
    ///
    /// Wire: `FUNCTION ActiveInput Input=3`
    #[must_use]
    pub fn active_input(input: impl Into<InputRef>) -> Self {
        Self::known("ActiveInput").param("Input", input.into())
    }

    /// `Fade`: send a named fade. In the captured cases, vMix stages the
    /// specified [`input`](Function::input) on Preview and swaps it to Program
    /// over the supplied [`duration`](Function::duration). The builder sends
    /// bare `Fade` until parameters are appended. The bare and partial forms
    /// still need switcher verification, including their timing.
    ///
    /// Wire: `FUNCTION Fade`, or `FUNCTION Fade Input=3&Duration=500`
    #[must_use]
    pub fn fade() -> Self {
        Self::known("Fade")
    }

    /// `Zoom`: send a named zoom. The parameters and capture coverage are as
    /// described for [`Function::fade`].
    ///
    /// Wire: `FUNCTION Zoom Input=3&Duration=200`
    #[must_use]
    pub fn zoom() -> Self {
        Self::known("Zoom")
    }

    /// `Wipe`: send a named wipe. The parameters and capture coverage are as
    /// described for [`Function::fade`].
    ///
    /// Wire: `FUNCTION Wipe Input=3&Duration=200`
    #[must_use]
    pub fn wipe() -> Self {
        Self::known("Wipe")
    }

    /// `Slide`: send a named slide. The parameters and capture coverage are as
    /// described for [`Function::fade`].
    ///
    /// Wire: `FUNCTION Slide Input=3&Duration=200`
    #[must_use]
    pub fn slide() -> Self {
        Self::known("Slide")
    }

    /// `Merge`: send a named merge. The parameters and capture coverage are as
    /// described for [`Function::fade`].
    ///
    /// Wire: `FUNCTION Merge Input=3&Duration=200`
    #[must_use]
    pub fn merge() -> Self {
        Self::known("Merge")
    }

    /// `FadeToBlack`: toggle fade to black on Program.
    ///
    /// Wire: `FUNCTION FadeToBlack`
    #[must_use]
    pub fn fade_to_black() -> Self {
        Self::known("FadeToBlack")
    }

    /// `Transition1` to `Transition4`: press one of the four transition
    /// buttons, running the effect and duration configured on it.
    ///
    /// Wire: `FUNCTION Transition2`
    #[must_use]
    pub fn transition(button: TransitionButton) -> Self {
        Self::known(format!("Transition{}", button.number()))
    }

    /// `Stinger1` to `Stinger8`: run a stinger transition from Preview to
    /// Program. Add [`input`](Function::input) to take another input.
    ///
    /// Wire: `FUNCTION Stinger1`, or `FUNCTION Stinger1 Input=3`
    #[must_use]
    pub fn stinger(stinger: Stinger) -> Self {
        Self::known(format!("Stinger{}", stinger.number()))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::family_tests;
    use super::*;

    const HALF_SECOND: Duration = Duration::from_millis(500);

    #[test]
    fn cut_line() {
        assert_eq!(Function::cut().line(), "FUNCTION Cut\r\n");
        assert_eq!(Function::cut().input(3).line(), "FUNCTION Cut Input=3\r\n");
    }

    #[test]
    fn active_input_line() {
        assert_eq!(
            Function::active_input(3).line(),
            "FUNCTION ActiveInput Input=3\r\n"
        );
    }

    #[test]
    fn fade_line() {
        assert_eq!(
            Function::fade().input(3).duration(HALF_SECOND).line(),
            "FUNCTION Fade Input=3&Duration=500\r\n"
        );
        assert_eq!(Function::fade().line(), "FUNCTION Fade\r\n");
        assert_eq!(
            Function::fade()
                .duration(HALF_SECOND)
                .input(InputRef::Key("f9166db7-afdc-4f6e-b7e3-fea6a765d176".into()))
                .line(),
            "FUNCTION Fade Duration=500&Input=f9166db7%2Dafdc%2D4f6e%2Db7e3%2Dfea6a765d176\r\n"
        );
        assert_eq!(
            Function::fade()
                .duration(Duration::from_micros(2_000_999))
                .line(),
            "FUNCTION Fade Duration=2000\r\n"
        );
    }

    #[test]
    fn zoom_line() {
        assert_eq!(
            Function::zoom().input(3).duration(HALF_SECOND).line(),
            "FUNCTION Zoom Input=3&Duration=500\r\n"
        );
    }

    #[test]
    fn wipe_line() {
        assert_eq!(
            Function::wipe().input(3).duration(HALF_SECOND).line(),
            "FUNCTION Wipe Input=3&Duration=500\r\n"
        );
    }

    #[test]
    fn slide_line() {
        assert_eq!(
            Function::slide().input(3).duration(HALF_SECOND).line(),
            "FUNCTION Slide Input=3&Duration=500\r\n"
        );
    }

    #[test]
    fn merge_line() {
        assert_eq!(
            Function::merge()
                .input(InputRef::Title("Camera 2".into()))
                .line(),
            "FUNCTION Merge Input=Camera%202\r\n"
        );
    }

    #[test]
    fn fade_to_black_line() {
        assert_eq!(Function::fade_to_black().line(), "FUNCTION FadeToBlack\r\n");
    }

    #[test]
    fn transition_line() {
        let buttons = [
            (TransitionButton::One, "FUNCTION Transition1\r\n"),
            (TransitionButton::Two, "FUNCTION Transition2\r\n"),
            (TransitionButton::Three, "FUNCTION Transition3\r\n"),
            (TransitionButton::Four, "FUNCTION Transition4\r\n"),
        ];
        for (button, line) in buttons {
            assert_eq!(Function::transition(button).line(), line);
        }
    }

    #[test]
    fn transition_buttons_are_numbered_one_to_four() {
        family_tests::numbered(&TransitionButton::ALL, "transition button");
    }

    #[test]
    fn stingers_are_numbered_one_to_eight() {
        family_tests::numbered(&Stinger::ALL, "stinger");
    }

    #[cfg(feature = "serde")]
    #[test]
    fn numbered_enums_serialize_as_their_number() {
        family_tests::serde_round_trip(Stinger::Three, "3", "9");
        family_tests::serde_round_trip(Stinger::Eight, "8", "0");
        family_tests::serde_round_trip(TransitionButton::Four, "4", "5");
        family_tests::serde_round_trip(TransitionButton::One, "1", "0");
    }

    #[test]
    fn stinger_line() {
        let stingers = [
            (Stinger::One, "Stinger1"),
            (Stinger::Two, "Stinger2"),
            (Stinger::Three, "Stinger3"),
            (Stinger::Four, "Stinger4"),
            (Stinger::Five, "Stinger5"),
            (Stinger::Six, "Stinger6"),
            (Stinger::Seven, "Stinger7"),
            (Stinger::Eight, "Stinger8"),
        ];
        for (stinger, name) in stingers {
            assert_eq!(
                Function::stinger(stinger).input(3).line(),
                format!("FUNCTION {name} Input=3\r\n")
            );
            assert_eq!(
                Function::stinger(stinger).line(),
                format!("FUNCTION {name}\r\n")
            );
        }
    }
}
