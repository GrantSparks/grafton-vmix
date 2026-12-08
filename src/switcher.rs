//! Which functions change Program or Preview.
//!
//! vMix has two buses that callers usually track: Program (`<active>` in the
//! state document, what is on air) and Preview. [`BusEffect`] classifies the
//! functions this crate knows to move them: the preview, cut and transition
//! functions, and Fade to Black. A function it does not classify is not
//! known to leave the buses alone, and may still change one: `OpenPreset`,
//! for one, loads a whole production.
//!
//! A transition takes its `Input` parameter to Program, or Preview when it
//! has none, and swaps the buses: the input that was on Program goes to
//! Preview. The transition functions are every transition effect in the
//! vMix shortcut function reference, the stingers and the four transition
//! buttons.
//!
//! `Transition1` to `Transition4` run the effect and duration configured on
//! their button (see [`State::transitions`](crate::State::transitions)) on
//! the input on Preview, whatever the request names. In the
//! `slot-ignores-parameters` scenario of `drive-20261123`,
//! `Transition2 Input=3&Duration=2000` took input 4, then on Preview, to
//! Program, and had finished by the snapshot 1.26 s later, within its
//! button's 1000 ms Merge rather than the 2000 ms asked for.
//!
//! Only the main mix is classified. vMix addresses its other mixes with a
//! `Mix` parameter, and in `edges-20261123` `PreviewInput Input=3&Mix=99`
//! left the main Preview unchanged while `PreviewInput Input=3&Mix=0` put
//! input 3 on it. [`Function::bus_effect`] therefore classifies a function
//! with a `Mix` parameter other than `0` as `None`: a
//! [`Take`](crate::function::Take) for any mix but
//! [`MixNumber::MAIN`](crate::function::MixNumber::MAIN).

use crate::function::Function;

/// How a function changes Program and Preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum BusEffect {
    /// Changes Preview only: `PreviewInput` puts its `Input` parameter
    /// there; `PreviewInputNext` and `PreviewInputPrevious` step through the
    /// inputs.
    Preview,
    /// Puts the `Input` parameter on Program at once, leaving Preview
    /// unchanged (`CutDirect`, `ActiveInput`).
    Program,
    /// Takes the `Input` parameter, or Preview without one, to Program and
    /// swaps the buses: `Cut`, the transition effects (`Fade`, `Zoom`,
    /// `Wipe`, `Slide`, `Fly`, `CrossZoom`, `FlyRotate`, `Cube`, `CubeZoom`,
    /// `VerticalWipe`, `VerticalSlide`, `Merge`, `WipeReverse`,
    /// `SlideReverse`, `VerticalWipeReverse`, `VerticalSlideReverse`,
    /// `BarnDoor`, `RollerDoor`) and `Stinger1` to `Stinger8`.
    /// `Transition1` to `Transition4` always take Preview and ignore an
    /// `Input` parameter (see the [module documentation](self)).
    Transition,
    /// Toggles Fade to Black on the output; neither bus changes
    /// (`FadeToBlack`).
    FadeToBlack,
}

/// Every function [`BusEffect::of`] classifies.
const EFFECTS: [(&str, BusEffect); 37] = [
    ("PreviewInput", BusEffect::Preview),
    ("PreviewInputNext", BusEffect::Preview),
    ("PreviewInputPrevious", BusEffect::Preview),
    ("CutDirect", BusEffect::Program),
    ("ActiveInput", BusEffect::Program),
    ("Cut", BusEffect::Transition),
    ("Fade", BusEffect::Transition),
    ("Zoom", BusEffect::Transition),
    ("Wipe", BusEffect::Transition),
    ("Slide", BusEffect::Transition),
    ("Fly", BusEffect::Transition),
    ("CrossZoom", BusEffect::Transition),
    ("FlyRotate", BusEffect::Transition),
    ("Cube", BusEffect::Transition),
    ("CubeZoom", BusEffect::Transition),
    ("VerticalWipe", BusEffect::Transition),
    ("VerticalSlide", BusEffect::Transition),
    ("Merge", BusEffect::Transition),
    ("WipeReverse", BusEffect::Transition),
    ("SlideReverse", BusEffect::Transition),
    ("VerticalWipeReverse", BusEffect::Transition),
    ("VerticalSlideReverse", BusEffect::Transition),
    ("BarnDoor", BusEffect::Transition),
    ("RollerDoor", BusEffect::Transition),
    ("Stinger1", BusEffect::Transition),
    ("Stinger2", BusEffect::Transition),
    ("Stinger3", BusEffect::Transition),
    ("Stinger4", BusEffect::Transition),
    ("Stinger5", BusEffect::Transition),
    ("Stinger6", BusEffect::Transition),
    ("Stinger7", BusEffect::Transition),
    ("Stinger8", BusEffect::Transition),
    ("Transition1", BusEffect::Transition),
    ("Transition2", BusEffect::Transition),
    ("Transition3", BusEffect::Transition),
    ("Transition4", BusEffect::Transition),
    ("FadeToBlack", BusEffect::FadeToBlack),
];

impl BusEffect {
    /// The effect of the function named `name` on the main mix, ignoring
    /// ASCII case, or `None` for a function this crate does not classify.
    /// `None` does not mean the buses stay as they are: an unclassified
    /// function may change one.
    #[must_use]
    pub fn of(name: &str) -> Option<Self> {
        EFFECTS
            .iter()
            .find(|(function, _)| function.eq_ignore_ascii_case(name))
            .map(|(_, effect)| *effect)
    }

    /// Whether the function can change what is on Program.
    #[must_use]
    pub fn changes_program(self) -> bool {
        matches!(self, Self::Program | Self::Transition)
    }

    /// Whether the function can change what is on Preview.
    #[must_use]
    pub fn changes_preview(self) -> bool {
        matches!(self, Self::Preview | Self::Transition)
    }
}

impl Function {
    /// How this function changes the main Program and Preview, as
    /// [`BusEffect::of`] classifies its name, or `None` when it is not
    /// classified. A function with a `Mix` parameter (name compared ignoring
    /// ASCII case) whose decoded value is not `0` addresses another mix and
    /// is not classified.
    #[must_use]
    pub fn bus_effect(&self) -> Option<BusEffect> {
        if self
            .params()
            .any(|(key, value)| key.eq_ignore_ascii_case("Mix") && value != "0")
        {
            return None;
        }
        BusEffect::of(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InputRef;
    use crate::function::{MixNumber, Stinger, TransitionButton};

    #[test]
    fn classifies_switching_functions() {
        let cases = [
            ("PreviewInput", Some(BusEffect::Preview)),
            ("PreviewInputNext", Some(BusEffect::Preview)),
            ("PreviewInputPrevious", Some(BusEffect::Preview)),
            ("CutDirect", Some(BusEffect::Program)),
            ("ActiveInput", Some(BusEffect::Program)),
            ("FadeToBlack", Some(BusEffect::FadeToBlack)),
            ("Transition5", None),
            ("Transition0", None),
            ("Transition12", None),
            ("FadeFast", None),
            ("Stinger9", None),
            ("Stinger", None),
            ("SetVolume", None),
            ("OverlayInput1", None),
            ("RemoveInput", None),
            ("", None),
        ];
        for (name, expected) in cases {
            assert_eq!(BusEffect::of(name), expected, "{name}");
        }
    }

    #[test]
    fn classifies_every_transition_function_of_the_reference() {
        let effects = [
            "Cut",
            "Fade",
            "Zoom",
            "Wipe",
            "Slide",
            "Fly",
            "CrossZoom",
            "FlyRotate",
            "Cube",
            "CubeZoom",
            "VerticalWipe",
            "VerticalSlide",
            "Merge",
            "WipeReverse",
            "SlideReverse",
            "VerticalWipeReverse",
            "VerticalSlideReverse",
            "BarnDoor",
            "RollerDoor",
        ];
        let stingers = Stinger::ALL.map(|stinger| format!("Stinger{}", stinger.number()));
        let buttons = TransitionButton::ALL.map(|button| format!("Transition{}", button.number()));
        let names = effects
            .into_iter()
            .chain(stingers.iter().map(String::as_str))
            .chain(buttons.iter().map(String::as_str));
        for name in names {
            assert_eq!(BusEffect::of(name), Some(BusEffect::Transition), "{name}");
        }
    }

    #[test]
    fn ignores_ascii_case() {
        assert_eq!(BusEffect::of("cutdirect"), Some(BusEffect::Program));
        assert_eq!(BusEffect::of("STINGER3"), Some(BusEffect::Transition));
        assert_eq!(BusEffect::of("barnDOOR"), Some(BusEffect::Transition));
    }

    #[test]
    fn reports_which_buses_change() {
        assert!(!BusEffect::Preview.changes_program());
        assert!(BusEffect::Preview.changes_preview());
        assert!(BusEffect::Program.changes_program());
        assert!(!BusEffect::Program.changes_preview());
        assert!(BusEffect::Transition.changes_program() && BusEffect::Transition.changes_preview());
        assert!(
            !BusEffect::FadeToBlack.changes_program() && !BusEffect::FadeToBlack.changes_preview()
        );
    }

    #[test]
    fn functions_report_their_effect() {
        assert_eq!(
            Function::from(Function::preview_input(InputRef::Number(1))).bus_effect(),
            Some(BusEffect::Preview)
        );
        assert_eq!(
            Function::cut_direct(InputRef::Number(1)).bus_effect(),
            Some(BusEffect::Program)
        );
        assert_eq!(
            Function::preview_input_next().bus_effect(),
            Some(BusEffect::Preview)
        );
        assert_eq!(Function::set_volume(1, 50).bus_effect(), None);
    }

    #[test]
    fn a_transition_button_with_an_input_is_still_a_transition() {
        for button in TransitionButton::ALL {
            let function = Function::from(Function::transition(button).input(3));
            assert_eq!(function.bus_effect(), Some(BusEffect::Transition));
        }
    }

    #[test]
    fn only_the_main_mix_is_classified() {
        let preview = || Function::from(Function::preview_input(3));
        assert_eq!(
            preview().param("Mix", 0).bus_effect(),
            Some(BusEffect::Preview)
        );
        assert_eq!(preview().param("Mix", 99).bus_effect(), None);
        assert_eq!(preview().param("Mix", 1).bus_effect(), None);
        assert_eq!(preview().param("Mix", "").bus_effect(), None);
        assert_eq!(
            Function::from(Function::cut()).param("mix", 2).bus_effect(),
            None
        );
        let main = Function::from(Function::preview_input(3).mix(MixNumber::MAIN));
        assert_eq!(main.bus_effect(), Some(BusEffect::Preview));
        let second = MixNumber::try_from(2).unwrap();
        let other = Function::from(Function::active_input(3).mix(second));
        assert_eq!(other.bus_effect(), None);
        // A query taken as written is decoded before the check.
        for (query, expected) in [
            ("Input=3&Mix=99", None),
            ("Input=3&Mix=0", Some(BusEffect::Preview)),
            ("Input=3&Mix=%30", Some(BusEffect::Preview)),
            ("Input=3&M%69x=1", None),
            ("Input=3&MIX=%31", None),
            ("Input=3&Mixer=1", Some(BusEffect::Preview)),
        ] {
            let function = Function::parse(&format!("PreviewInput {query}")).unwrap();
            assert_eq!(function.bus_effect(), expected, "{query}");
        }
    }
}
