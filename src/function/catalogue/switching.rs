//! Switching: cuts, transitions, stingers and fade to black.

use std::time::Duration;

use crate::function::{Function, InputRef, MixNumber};

/// A take without an effect, [`Function::cut`] or [`Function::stinger`],
/// with its optional `Input` and `Mix` parameters.
///
/// [`input`](Self::input) and [`mix`](Self::mix) set a parameter,
/// replacing an earlier value, and the function sends `Input` before `Mix`
/// whatever order they were set in. Convert it with `.into()`, or pass it
/// to anything that takes `impl Into<Function>`, such as
/// `Client::function`.
///
/// ```
/// use grafton_vmix::Function;
/// use grafton_vmix::function::MixNumber;
///
/// let second = MixNumber::try_from(2)?;
/// let function: Function = Function::cut().mix(second).input(4).into();
/// assert_eq!(function.to_string(), "Cut Input=4&Mix=1");
/// # Ok::<(), grafton_vmix::function::OutOfRangeError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[must_use]
pub struct Take {
    name: String,
    input: Option<InputRef>,
    mix: Option<MixNumber>,
}

impl Take {
    fn new(name: impl Into<String>, input: Option<InputRef>) -> Self {
        Self {
            name: name.into(),
            input,
            mix: None,
        }
    }

    /// Set the `Input` parameter, replacing any earlier one.
    pub fn input(mut self, input: impl Into<InputRef>) -> Self {
        self.input = Some(input.into());
        self
    }

    /// Set the mix the function addresses, sent as a `Mix` parameter one
    /// less than its number. [`MixNumber::MAIN`] sends `Mix=0`.
    pub fn mix(mut self, mix: MixNumber) -> Self {
        self.mix = Some(mix);
        self
    }
}

impl Take {
    /// The function, with its parameters in the order `Input`, `Duration`,
    /// `Mix`.
    fn into_function(self, duration: Option<Duration>) -> Function {
        let mut function = Function::known(self.name);
        if let Some(input) = self.input {
            function = function.param("Input", input);
        }
        if let Some(duration) = duration {
            function = function.param("Duration", duration.as_millis());
        }
        if let Some(mix) = self.mix {
            function = function.param("Mix", mix.parameter());
        }
        function
    }
}

impl From<Take> for Function {
    /// The function with its parameters in the order `Input`, `Mix`.
    fn from(take: Take) -> Self {
        take.into_function(None)
    }
}

/// A function that puts an input on a bus, [`Function::preview_input`] or
/// [`Function::active_input`], with its optional `Mix` parameter.
///
/// The input is the constructor's argument. [`mix`](Self::mix) addresses a
/// mix other than the main one, replacing an earlier value, and the function
/// sends `Input` before `Mix`. Convert it with `.into()`, or pass it to
/// anything that takes `impl Into<Function>`, such as `Client::function`.
///
/// ```
/// use grafton_vmix::Function;
/// use grafton_vmix::function::MixNumber;
///
/// let second = MixNumber::try_from(2)?;
/// let function: Function = Function::preview_input(4).mix(second).into();
/// assert_eq!(function.to_string(), "PreviewInput Input=4&Mix=1");
/// # Ok::<(), grafton_vmix::function::OutOfRangeError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[must_use]
pub struct Selection {
    take: Take,
}

impl Selection {
    pub(super) fn new(name: &'static str, input: InputRef) -> Self {
        Self {
            take: Take::new(name, Some(input)),
        }
    }

    /// Set the mix the function addresses, as [`Take::mix`] does.
    pub fn mix(mut self, mix: MixNumber) -> Self {
        self.take = self.take.mix(mix);
        self
    }
}

impl From<Selection> for Function {
    /// The function with its parameters in the order `Input`, `Mix`.
    fn from(selection: Selection) -> Self {
        selection.take.into_function(None)
    }
}

/// A named transition effect with its optional `Input`, `Duration` and
/// `Mix` parameters.
///
/// [`Function::fade`], [`Function::zoom`], [`Function::wipe`],
/// [`Function::slide`] and [`Function::merge`] return one. Each method sets
/// a parameter, replacing an earlier value, and the function sends `Input`,
/// `Duration` and `Mix` in that order whatever order they were set in.
/// Convert it with `.into()`, or pass it to anything that takes
/// `impl Into<Function>`.
///
/// ```
/// use std::time::Duration;
///
/// use grafton_vmix::Function;
///
/// let fade: Function = Function::fade()
///     .duration(Duration::from_millis(500))
///     .input(3)
///     .into();
/// assert_eq!(fade.to_string(), "Fade Input=3&Duration=500");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[must_use]
pub struct EffectTake {
    take: Take,
    duration: Option<Duration>,
}

impl EffectTake {
    fn new(name: &'static str) -> Self {
        Self {
            take: Take::new(name, None),
            duration: None,
        }
    }

    /// Set the `Input` parameter, the input the effect takes to Program,
    /// replacing any earlier one.
    pub fn input(mut self, input: impl Into<InputRef>) -> Self {
        self.take = self.take.input(input);
        self
    }

    /// Set the `Duration` parameter, how long the effect runs, replacing any
    /// earlier one. It is sent in whole milliseconds, the unit vMix uses; a
    /// sub-millisecond part is dropped.
    pub fn duration(mut self, duration: Duration) -> Self {
        self.duration = Some(duration);
        self
    }

    /// Set the mix the function addresses, as [`Take::mix`] does.
    pub fn mix(mut self, mix: MixNumber) -> Self {
        self.take = self.take.mix(mix);
        self
    }
}

impl From<EffectTake> for Function {
    /// The function with its parameters in the order `Input`, `Duration`,
    /// `Mix`.
    fn from(effect: EffectTake) -> Self {
        effect.take.into_function(effect.duration)
    }
}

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
    "1 to 8",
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
    "1 to 4",
    [One, Two, Three, Four]
);

impl Function {
    /// `Cut`: swap Program and Preview. With [`Take::input`], vMix first
    /// puts that input on Preview, unless it is there already, and then
    /// swaps.
    ///
    /// Wire: `FUNCTION Cut`, or `FUNCTION Cut Input=3`
    ///
    /// # Evidence
    ///
    /// Bare `Cut` is `cut-swap` in the `outputs-*` captures. `Cut Input=3`
    /// and `Cut Input=21`, with input 21 already on Preview, are
    /// `cut-with-input` and `cut-with-preview-input` in `gaps-20261206`;
    /// `contracts-switching-20261206` sends the form too. No capture sends
    /// `Cut` with `Mix`.
    pub fn cut() -> Take {
        Take::new("Cut", None)
    }

    /// `ActiveInput`: put an input on Program at once, leaving Preview as it
    /// is. With [`Selection::mix`] it acts on that mix instead of the main
    /// one.
    ///
    /// Wire: `FUNCTION ActiveInput Input=3`, or
    /// `FUNCTION ActiveInput Input=4&Mix=1`
    ///
    /// # Evidence
    ///
    /// In `bus-inputs-20261208`, with input 3 on Program and input 2 on
    /// Preview, the state document read straight after the reply to
    /// `ActiveInput Input=4` had input 4 on Program and input 2 still on
    /// Preview (`active-input-number`). `ActiveInput Input=0` put input 2,
    /// the input on Preview, on Program and left it on Preview as well
    /// (`active-input-zero`). `ActiveInput Input=4&Mix=1` put input 4 on
    /// the Program of `<mix number="2">` (`active-input-mix`).
    pub fn active_input(input: impl Into<InputRef>) -> Selection {
        Selection::new("ActiveInput", input.into())
    }

    /// `Fade`: take an input to Program with a fade. With
    /// [`EffectTake::input`], vMix stages that input on Preview and then
    /// swaps the buses over the [`EffectTake::duration`]; without an input
    /// it fades the input on Preview. Without a duration the captures ran
    /// the fade for 500 ms, whatever the transition buttons held.
    ///
    /// Wire: `FUNCTION Fade`, or `FUNCTION Fade Input=3&Duration=500`
    ///
    /// # Evidence
    ///
    /// `Fade Input=3&Duration=2000` is the `fade` scenario of
    /// `drive-20261123-corrected`, and `cut-during-fade-20261123` interrupts
    /// one. `Fade Input=3`, `Fade Duration=500` and bare `Fade` are
    /// `fade-without-duration`, `fade-without-input` and
    /// `fade-without-input-or-duration` in `gaps-20261206`. No capture sends
    /// a named effect with `Mix`, and only `Fade` is captured without
    /// `Input`.
    pub fn fade() -> EffectTake {
        EffectTake::new("Fade")
    }

    /// `Zoom`: take an input to Program with a zoom. The parameters are as
    /// described for [`Function::fade`].
    ///
    /// Wire: `FUNCTION Zoom Input=3&Duration=200`
    ///
    /// # Evidence
    ///
    /// `Zoom Input=3&Duration=200` is the `zoom` scenario of
    /// `drive-20261123-corrected`; `Zoom Input=3` and the form with a key
    /// are in `gaps-20261206` and `contracts-switching-20261206`.
    pub fn zoom() -> EffectTake {
        EffectTake::new("Zoom")
    }

    /// `Wipe`: take an input to Program with a wipe. The parameters are as
    /// described for [`Function::fade`].
    ///
    /// Wire: `FUNCTION Wipe Input=3&Duration=200`
    ///
    /// # Evidence
    ///
    /// `Wipe Input=3&Duration=200` is the `wipe` scenario of
    /// `drive-20261123-corrected`; the form with a key alone is in
    /// `contracts-switching-20261206`.
    pub fn wipe() -> EffectTake {
        EffectTake::new("Wipe")
    }

    /// `Slide`: take an input to Program with a slide. The parameters are as
    /// described for [`Function::fade`].
    ///
    /// Wire: `FUNCTION Slide Input=3&Duration=200`
    ///
    /// # Evidence
    ///
    /// `Slide Input=3&Duration=200` is the `slide` scenario of
    /// `drive-20261123-corrected`; the form with a key alone is in
    /// `contracts-switching-20261206`.
    pub fn slide() -> EffectTake {
        EffectTake::new("Slide")
    }

    /// `Merge`: take an input to Program with a merge. The parameters are as
    /// described for [`Function::fade`].
    ///
    /// Wire: `FUNCTION Merge Input=3&Duration=200`
    ///
    /// # Evidence
    ///
    /// `Merge Input=3&Duration=200` is the `merge` scenario of
    /// `drive-20261123-corrected`; `Merge Input=3` and the form with a key
    /// are in `gaps-20261206` and `contracts-switching-20261206`.
    pub fn merge() -> EffectTake {
        EffectTake::new("Merge")
    }

    /// `FadeToBlack`: toggle fade to black on Program.
    ///
    /// Wire: `FUNCTION FadeToBlack`
    #[must_use]
    pub fn fade_to_black() -> Self {
        Self::known("FadeToBlack")
    }

    /// `Transition1` to `Transition4`: press one of the four transition
    /// buttons, running the effect and duration configured on it on the
    /// input on Preview. It takes no parameters.
    ///
    /// Wire: `FUNCTION Transition2`
    ///
    /// # Evidence
    ///
    /// vMix's function reference lists no parameters for the buttons, and
    /// vMix ignores any sent: in `slot-ignores-parameters` of
    /// `drive-20261123-corrected`, `Transition2 Input=3&Duration=2000` took
    /// the input on Preview with the button's own effect and duration (see
    /// the [`switcher`](crate::switcher) module).
    #[must_use]
    pub fn transition(button: TransitionButton) -> Self {
        Self::known(format!("Transition{}", button.number()))
    }

    /// `Stinger1` to `Stinger8`: run a stinger transition from Preview to
    /// Program, or to the input [`Take::input`] names.
    ///
    /// Wire: `FUNCTION Stinger1`, or `FUNCTION Stinger1 Input=3`
    ///
    /// # Evidence
    ///
    /// `Stinger1 Input=3` is `stinger-unconfigured` in
    /// `drive-20261123-corrected`, and the media title captures send
    /// `Stinger1` with the key of an input after configuring a GT stinger.
    /// No capture sends a stinger without `Input`, a stinger other than 1,
    /// or `Mix`.
    pub fn stinger(stinger: Stinger) -> Take {
        Take::new(format!("Stinger{}", stinger.number()), None)
    }

    /// `SetStingerGTInput1` to `SetStingerGTInput8`: make a GT title input
    /// the source of a stinger, which [`Function::stinger`] then runs.
    ///
    /// Wire: `FUNCTION SetStingerGTInput1 Input=3`
    ///
    /// # Evidence
    ///
    /// In `media-title-setup-20261123`, `SetStingerGTInput1 Input=<key>` of
    /// the GT title input it had just added was answered
    /// `FUNCTION OK Completed`, and `Stinger1` then ran the title's stinger in
    /// `media-title-stinger-20261123`, `media-title-stinger-repeat-20261123`
    /// and `media-stinger-target-20261123`. The captures configure stinger
    /// 1 only.
    #[must_use]
    pub fn set_stinger_gt_input(stinger: Stinger, input: impl Into<InputRef>) -> Self {
        Self::known(format!("SetStingerGTInput{}", stinger.number())).param("Input", input.into())
    }
}

#[cfg(test)]
mod tests {
    use super::super::family_tests::assert_wire;
    use std::time::Duration;

    use super::super::family_tests;
    use super::*;

    const HALF_SECOND: Duration = Duration::from_millis(500);

    #[test]
    fn cut_line() {
        assert_wire(Function::cut(), "FUNCTION Cut\r\n");
        assert_wire(Function::cut().input(3), "FUNCTION Cut Input=3\r\n");
    }

    #[test]
    fn active_input_line() {
        assert_wire(
            Function::active_input(3),
            "FUNCTION ActiveInput Input=3\r\n",
        );
    }

    #[test]
    fn fade_line() {
        assert_wire(
            Function::fade().input(3).duration(HALF_SECOND),
            "FUNCTION Fade Input=3&Duration=500\r\n",
        );
        assert_wire(Function::fade(), "FUNCTION Fade\r\n");
        assert_wire(
            Function::fade()
                .duration(HALF_SECOND)
                .input(InputRef::Key("f9166db7-afdc-4f6e-b7e3-fea6a765d176".into())),
            "FUNCTION Fade Input=f9166db7%2Dafdc%2D4f6e%2Db7e3%2Dfea6a765d176&Duration=500\r\n",
        );
        assert_wire(
            Function::fade().duration(Duration::from_micros(2_000_999)),
            "FUNCTION Fade Duration=2000\r\n",
        );
    }

    #[test]
    fn zoom_line() {
        assert_wire(
            Function::zoom().input(3).duration(HALF_SECOND),
            "FUNCTION Zoom Input=3&Duration=500\r\n",
        );
    }

    #[test]
    fn wipe_line() {
        assert_wire(
            Function::wipe().input(3).duration(HALF_SECOND),
            "FUNCTION Wipe Input=3&Duration=500\r\n",
        );
    }

    #[test]
    fn slide_line() {
        assert_wire(
            Function::slide().input(3).duration(HALF_SECOND),
            "FUNCTION Slide Input=3&Duration=500\r\n",
        );
    }

    #[test]
    fn merge_line() {
        assert_wire(
            Function::merge().input(InputRef::Title("Camera 2".into())),
            "FUNCTION Merge Input=Camera%202\r\n",
        );
    }

    #[test]
    fn takes_and_selections_send_input_then_mix_whatever_order_they_were_set_in() {
        let second = MixNumber::try_from(2).unwrap();
        assert_wire(
            Function::preview_input(4).mix(second),
            "FUNCTION PreviewInput Input=4&Mix=1\r\n",
        );
        assert_wire(
            Function::cut().mix(second).input(4),
            "FUNCTION Cut Input=4&Mix=1\r\n",
        );
        assert_wire(
            Function::active_input(3).mix(MixNumber::MAIN),
            "FUNCTION ActiveInput Input=3&Mix=0\r\n",
        );
    }

    #[test]
    fn setting_a_selection_mix_twice_keeps_the_last_value() {
        let second = MixNumber::try_from(2).unwrap();
        assert_wire(
            Function::active_input(3).mix(second).mix(MixNumber::MAIN),
            "FUNCTION ActiveInput Input=3&Mix=0\r\n",
        );
    }

    #[test]
    fn setting_a_take_parameter_twice_keeps_the_last_value() {
        let third = MixNumber::try_from(3).unwrap();
        assert_wire(
            Function::cut()
                .input(3)
                .input(InputRef::Title("Camera 2".into())),
            "FUNCTION Cut Input=Camera%202\r\n",
        );
        assert_wire(
            Function::stinger(Stinger::One)
                .mix(MixNumber::MAIN)
                .input(3)
                .mix(third),
            "FUNCTION Stinger1 Input=3&Mix=2\r\n",
        );
        assert_wire(
            Function::fade()
                .input(3)
                .duration(HALF_SECOND)
                .input(4)
                .duration(Duration::from_secs(2)),
            "FUNCTION Fade Input=4&Duration=2000\r\n",
        );
    }

    #[test]
    fn an_effect_take_sends_input_duration_then_mix_whatever_order_they_were_set_in() {
        let second = MixNumber::try_from(2).unwrap();
        let expected = "FUNCTION Merge Input=3&Duration=500&Mix=1\r\n";
        assert_wire(
            Function::merge().input(3).duration(HALF_SECOND).mix(second),
            expected,
        );
        assert_wire(
            Function::merge().mix(second).duration(HALF_SECOND).input(3),
            expected,
        );
        assert_wire(
            Function::merge().duration(HALF_SECOND).mix(second).input(3),
            expected,
        );
        assert_wire(Function::wipe().mix(second), "FUNCTION Wipe Mix=1\r\n");
    }

    #[test]
    fn fade_to_black_line() {
        assert_wire(Function::fade_to_black(), "FUNCTION FadeToBlack\r\n");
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
            assert_wire(Function::transition(button), line);
        }
    }

    #[test]
    fn transition_buttons_are_numbered_one_to_four() {
        family_tests::numbered(&TransitionButton::ALL, "transition button", 1);
    }

    #[test]
    fn stingers_are_numbered_one_to_eight() {
        family_tests::numbered(&Stinger::ALL, "stinger", 1);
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
            assert_wire(
                Function::stinger(stinger).input(3),
                format!("FUNCTION {name} Input=3\r\n"),
            );
            assert_wire(Function::stinger(stinger), format!("FUNCTION {name}\r\n"));
            assert_wire(
                Function::set_stinger_gt_input(stinger, 3),
                format!("FUNCTION SetStingerGTInput{} Input=3\r\n", stinger.number()),
            );
        }
        // The request of `media-title-setup-20261123`.
        assert_wire(
            Function::set_stinger_gt_input(
                Stinger::One,
                InputRef::Key("4411201f-2ab1-4ec0-ac2d-827df2b09c0f".into()),
            ),
            "FUNCTION SetStingerGTInput1 Input=4411201f%2D2ab1%2D4ec0%2Dac2d%2D827df2b09c0f\r\n",
        );
    }
}
