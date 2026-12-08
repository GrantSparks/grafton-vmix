//! Overlays: the eight overlay channels.

use crate::function::{Function, InputRef};

/// One of vMix's eight overlay channels, `OverlayInput1` to `OverlayInput8`.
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
pub enum OverlayChannel {
    /// Overlay channel 1.
    One = 1,
    /// Overlay channel 2.
    Two = 2,
    /// Overlay channel 3.
    Three = 3,
    /// Overlay channel 4.
    Four = 4,
    /// Overlay channel 5.
    Five = 5,
    /// Overlay channel 6.
    Six = 6,
    /// Overlay channel 7.
    Seven = 7,
    /// Overlay channel 8.
    Eight = 8,
}

numbered_family!(
    OverlayChannel,
    "overlay channel",
    "1 to 8",
    [One, Two, Three, Four, Five, Six, Seven, Eight]
);

impl Function {
    /// `OverlayInput1` to `OverlayInput8`: toggle an input on an overlay
    /// channel, using the channel's configured transition.
    ///
    /// Wire: `FUNCTION OverlayInput1 Input=5`
    #[must_use]
    pub fn overlay_input(channel: OverlayChannel, input: impl Into<InputRef>) -> Self {
        Self::known(format!("OverlayInput{}", channel.number())).param("Input", input.into())
    }

    /// `OverlayInput1In` to `OverlayInput8In`: transition an input in on an
    /// overlay channel.
    ///
    /// Wire: `FUNCTION OverlayInput1In Input=5`
    #[must_use]
    pub fn overlay_input_in(channel: OverlayChannel, input: impl Into<InputRef>) -> Self {
        Self::known(format!("OverlayInput{}In", channel.number())).param("Input", input.into())
    }

    /// `OverlayInput1Out` to `OverlayInput8Out`: transition an overlay
    /// channel out.
    ///
    /// Wire: `FUNCTION OverlayInput1Out`
    #[must_use]
    pub fn overlay_input_out(channel: OverlayChannel) -> Self {
        Self::known(format!("OverlayInput{}Out", channel.number()))
    }

    /// `OverlayInput1Off` to `OverlayInput8Off`: switch an overlay channel
    /// off at once, without a transition.
    ///
    /// Wire: `FUNCTION OverlayInput1Off`
    #[must_use]
    pub fn overlay_input_off(channel: OverlayChannel) -> Self {
        Self::known(format!("OverlayInput{}Off", channel.number()))
    }

    /// `OverlayInputAllOff`: switch every overlay channel off at once.
    ///
    /// Wire: `FUNCTION OverlayInputAllOff`
    #[must_use]
    pub fn overlay_input_all_off() -> Self {
        Self::known("OverlayInputAllOff")
    }
}

#[cfg(test)]
mod tests {
    use super::super::family_tests;
    use super::super::family_tests::assert_wire;
    use super::*;

    const CHANNELS: [(OverlayChannel, u8); 8] = [
        (OverlayChannel::One, 1),
        (OverlayChannel::Two, 2),
        (OverlayChannel::Three, 3),
        (OverlayChannel::Four, 4),
        (OverlayChannel::Five, 5),
        (OverlayChannel::Six, 6),
        (OverlayChannel::Seven, 7),
        (OverlayChannel::Eight, 8),
    ];

    #[test]
    fn overlay_input_line() {
        for (channel, n) in CHANNELS {
            assert_wire(
                Function::overlay_input(channel, 5),
                format!("FUNCTION OverlayInput{n} Input=5\r\n"),
            );
        }
    }

    #[test]
    fn overlay_input_in_line() {
        for (channel, n) in CHANNELS {
            assert_wire(
                Function::overlay_input_in(channel, 5),
                format!("FUNCTION OverlayInput{n}In Input=5\r\n"),
            );
        }
    }

    #[test]
    fn overlay_input_out_line() {
        for (channel, n) in CHANNELS {
            assert_wire(
                Function::overlay_input_out(channel),
                format!("FUNCTION OverlayInput{n}Out\r\n"),
            );
        }
    }

    #[test]
    fn overlay_input_off_line() {
        for (channel, n) in CHANNELS {
            assert_wire(
                Function::overlay_input_off(channel),
                format!("FUNCTION OverlayInput{n}Off\r\n"),
            );
        }
    }

    #[test]
    fn overlay_input_all_off_line() {
        assert_wire(
            Function::overlay_input_all_off(),
            "FUNCTION OverlayInputAllOff\r\n",
        );
    }

    #[test]
    fn channels_are_numbered_one_to_eight() {
        family_tests::numbered(&OverlayChannel::ALL, "overlay channel", 1);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn channels_serialize_as_their_number() {
        family_tests::serde_round_trip(OverlayChannel::Five, "5", "9");
        family_tests::serde_round_trip(OverlayChannel::One, "1", "0");
    }
}
