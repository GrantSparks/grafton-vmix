//! The delays the simulator reproduces, and the variants a simulator selects
//! where captures of the same request differ.
//!
//! Capture directories named here are under `tests/corpus/29.0.0.47/`.
//! Delays count from a FUNCTION's acknowledgment unless they say otherwise.
//! The simulator acknowledges a FUNCTION as it receives it; vMix, unless
//! busy, acknowledged within about a millisecond and timed the effects from
//! receipt, so windows measured from the command are the ones the
//! simulator's delays must fall in. The module documentation lists them for
//! users.

use std::time::Duration;

/// When a `CutDirect`, or a `Cut` with [`BareCutTiming::Standard`], swaps
/// the buses: the `cut` scenario of `drive-20261123-corrected`, the
/// `cut-events` scenario of `events-20261123`, and the `cut-swap` scenario
/// of `outputs-20261123` and `outputs-repeat-20261123`. `cut-with-input` and
/// `cut-with-preview-input` in `gaps-20261206` swapped after the documents
/// read 2.8 ms and 1.7 ms after the command and before those requested
/// 100.07 ms after it, which this and the late variant fit.
pub(super) const CUT_DELAY: Duration = Duration::from_millis(20);

/// When a `Cut` swaps the buses with [`BareCutTiming::Late`]: the
/// `cut-swap` scenario of `outputs-late-cut-20261123`.
const LATE_BARE_CUT_DELAY: Duration = Duration::from_millis(50);

/// When Fade to Black turns on with [`FadeToBlackOnTiming::Deferred`]: the
/// `fade-black-on` scenario of the output captures. It turns off at once
/// (`fade-black-off`).
const FADE_TO_BLACK_ON_DELAY: Duration = Duration::from_millis(20);

/// How long `AddInput` takes, characterised by `catalog-20261123`. In real
/// time the reply waits this long, and the new input appears this long after
/// the reply.
pub(super) const ADD_INPUT_DELAY: Duration = Duration::from_millis(160);

/// When an unconfigured `StartStreaming` sends `ACTS OK Streaming 0` with
/// [`UnconfiguredStreamingNotification::StoppedAfterDelay`]: the
/// `streaming-start-unconfigured` scenario of the output captures.
pub(super) const UNCONFIGURED_STREAMING_DELAY: Duration = Duration::from_millis(575);

/// When an overlay leaves its channel after `OverlayInputNOut`, or after an
/// `OverlayInputN` that toggles it off: the `overlay-out` and
/// `overlay-toggle` scenarios of `events-20261123`. `OverlayInputNOff`
/// clears the channel at once (`overlay-off` in the output captures).
pub(super) const OVERLAY_OUT_DELAY: Duration = Duration::from_millis(530);

/// How long a stinger without a configured GT source runs: the
/// `stinger-unconfigured` scenario of `drive-20261123-corrected`.
pub(super) const STINGER_DURATION: Duration = Duration::from_millis(500);

/// When the effect of a FUNCTION without a measured delay applies: just
/// after its acknowledgment.
pub(super) const AFTER_ACKNOWLEDGMENT: Duration = Duration::from_millis(1);

/// The representative bus swap time for a named transition without `Duration`,
/// independent of the transition buttons' durations. In `gaps-20261206`,
/// `merge-without-duration`, `zoom-without-duration` and
/// `fade-without-input-or-duration` swapped the buses after the last
/// documents showing the old ones, read up to 401.7 ms after the command, and
/// no later than the first showing the new ones, requested from 500.06 ms
/// after it; `fade-without-input`, with `Duration=500`, alike.
/// `fade-without-duration`, which vMix acknowledged only after 128.8 ms,
/// swapped them between 471.3 ms and 571.3 ms after the acknowledgment.
/// In `contracts-switching-20261206`, the last XML request showing the old
/// Program was between 250.2 and 251.1 ms after acknowledgment for all five
/// effects, and the first showing the new Program was between 500.2 and 501.2 ms.
pub(super) const UNTIMED_TRANSITION_DURATION: Duration = Duration::from_millis(500);

// `SetVolumeFade` runs on two timers of vMix's own, characterised by the 12
// fades of `volume-fades-20261206`: the fader steps once a frame, and the
// level is published about every 110 ms. Both run free, so their phase
// against the command differs on every run; these defaults reproduce the
// `volume-fade` scenarios of `drive-20261123-corrected` and
// `gaps-20261206` (see `SetVolumeFade` in the module documentation).

/// The frames per second at which the fader steps. Each step moves it by
/// the span times one frame's share of the duration, and every captured
/// value is, to within 10⁻⁴, the level after a whole number of steps.
pub(super) const VOLUME_FADE_FRAME_RATE: u32 = 30;

/// How far the frame count runs ahead of the time since the simulator
/// performed the command: frame `k` has passed once that time plus this
/// reaches `k` thirtieths of a second.
pub(super) const VOLUME_FADE_FRAME_PHASE: Duration = Duration::from_millis(25);

/// When the level is first published after the simulator performs the
/// command. `drive-20261123-corrected` read the level after two frames in
/// the document it read 53.5 ms after the command, and `gaps-20261206`
/// pushed it within 100.2 ms; the 200 ms fades of `volume-fades-20261206`
/// first pushed 29.4 ms and 79.4 ms after their acknowledgments.
pub(super) const VOLUME_FADE_FIRST_PUBLISH: Duration = Duration::from_millis(45);

/// The interval between publishes: the pushes of the 1000 ms and 2000 ms
/// fades of `volume-fades-20261206` came 109.0 ms to 110.0 ms apart on
/// average.
pub(super) const VOLUME_FADE_PUBLISH_PERIOD: Duration = Duration::from_millis(110);

/// When `SoloAllOff` clears the solo it reported clearing: its document
/// still showed the input soloed when read 2.1 ms after the command, and no
/// longer when requested 98.9 ms after it (`solo-all-off` in
/// `gaps-20261206`).
pub(super) const SOLO_ALL_OFF_DELAY: Duration = Duration::from_millis(50);

// The configured GT `Stinger1` of the synthetic title fixture runs through
// phases measured in three traces: `media-title-stinger-20261123`,
// `media-title-stinger-repeat-20261123` and `media-stinger-target-20261123`.
// These representative times lie inside every trace's window; receiver
// timestamps are not device constants.

/// When the GT source reports `ACTS OK InputPlaying <source> 1`.
pub(super) const GT_STINGER_PLAYING: Duration = Duration::from_millis(1);

/// When the GT source's state becomes `Running`.
pub(super) const GT_STINGER_RUNNING: Duration = Duration::from_millis(10);

/// When the GT source joins the Program tally.
pub(super) const GT_STINGER_ON_AIR: Duration = Duration::from_millis(125);

/// When Program and Preview swap.
pub(super) const GT_STINGER_SWAP: Duration = Duration::from_millis(400);

/// When the GT source stops. The traces stopped it between 1089.694 ms and
/// 1190.180 ms after the command; only the instants after 1140.071 ms (the
/// last on-air TALLY reply in `media-stinger-target-20261123`) and up to
/// 1141.271 ms (the first stopped document requested in
/// `media-title-stinger-repeat-20261123`) agree with all three.
pub(super) const GT_STINGER_STOP: Duration = Duration::from_millis(1141);

/// The captured alternatives for requests whose captures differ, each
/// selecting one recorded behaviour.
///
/// Set them with [`SimBuilder::variants`](super::SimBuilder::variants):
///
/// ```
/// use grafton_vmix::sim::{BareCutTiming, SimServer, Variants};
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let mut variants = Variants::default();
/// variants.bare_cut = BareCutTiming::Late;
/// let sim = SimServer::builder().variants(variants).start().await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct Variants {
    /// When a `Cut` swaps Program and Preview.
    pub bare_cut: BareCutTiming,
    /// When `FadeToBlack` turns Fade to Black on.
    pub fade_to_black_on: FadeToBlackOnTiming,
    /// What follows `StartStreaming` with no streaming destination
    /// configured.
    pub unconfigured_streaming: UnconfiguredStreamingNotification,
    /// Which staged, omitted-duration named transitions already show the
    /// incoming input on air in their first TALLY push.
    #[cfg_attr(feature = "serde", serde(default))]
    #[cfg_attr(feature = "ts-rs", ts(optional = nullable))]
    pub started_transition_tallies: StartedTransitionTallies,
}

/// TALLY alternatives for named transitions with an explicit target and no
/// `Duration`. When a take stages the target on Preview first, its Preview
/// and transition-start pushes can both show that target as transitioning.
/// `contracts-switching-20261206` shows this alternative for `Fade`, `Merge`
/// and `Zoom`. The default shows the target on Preview in the first push.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[non_exhaustive]
pub struct StartedTransitionTallies {
    /// A staged `Fade` without `Duration`.
    #[cfg_attr(feature = "ts-rs", ts(optional = nullable))]
    pub fade: bool,
    /// A staged `Merge` without `Duration`.
    #[cfg_attr(feature = "ts-rs", ts(optional = nullable))]
    pub merge: bool,
    /// A staged `Zoom` without `Duration`.
    #[cfg_attr(feature = "ts-rs", ts(optional = nullable))]
    pub zoom: bool,
}

impl StartedTransitionTallies {
    pub(super) fn includes(self, effect: &str) -> bool {
        match effect {
            "Fade" => self.fade,
            "Merge" => self.merge,
            "Zoom" => self.zoom,
            _ => false,
        }
    }
}

/// When a `Cut` swaps Program and Preview, with or without `Input`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum BareCutTiming {
    /// 20 ms after the acknowledgment, as in `outputs-20261123` and
    /// `outputs-repeat-20261123`. The default.
    #[default]
    Standard,
    /// 50 ms after the acknowledgment, as in `outputs-late-cut-20261123`.
    Late,
}

impl BareCutTiming {
    /// When a `Cut` swaps the buses.
    pub(super) fn delay(self) -> Duration {
        match self {
            Self::Standard => CUT_DELAY,
            Self::Late => LATE_BARE_CUT_DELAY,
        }
    }
}

/// When `FadeToBlack` turns Fade to Black on. It always turns off at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum FadeToBlackOnTiming {
    /// 20 ms after the acknowledgment. The default.
    #[default]
    Deferred,
    /// As soon as the command is acknowledged.
    Immediate,
}

impl FadeToBlackOnTiming {
    /// When Fade to Black turns on.
    pub(super) fn delay(self) -> Duration {
        match self {
            Self::Deferred => FADE_TO_BLACK_ON_DELAY,
            Self::Immediate => Duration::ZERO,
        }
    }
}

/// What follows `StartStreaming` with no streaming destination configured.
/// Streaming stays off either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum UnconfiguredStreamingNotification {
    /// `ACTS OK Streaming 0` follows the acknowledgment after 575 ms. The
    /// default.
    #[default]
    StoppedAfterDelay,
    /// No streaming event follows.
    Silent,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_select_their_captured_delays() {
        let defaults = Variants::default();
        assert_eq!(defaults.bare_cut.delay(), Duration::from_millis(20));
        assert_eq!(BareCutTiming::Late.delay(), Duration::from_millis(50));
        assert_eq!(defaults.fade_to_black_on.delay(), Duration::from_millis(20));
        assert_eq!(FadeToBlackOnTiming::Immediate.delay(), Duration::ZERO);
        assert_eq!(
            defaults.unconfigured_streaming,
            UnconfiguredStreamingNotification::StoppedAfterDelay
        );
    }
}
