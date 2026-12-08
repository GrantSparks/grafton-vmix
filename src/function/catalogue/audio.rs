//! Audio: input mutes and routing, volumes, and bus mutes.

use std::time::Duration;

use super::fader_level;
use crate::function::{Function, InputRef, OutOfRangeError};

/// One of vMix's seven auxiliary audio buses, `A` to `G`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(extend("enum" = ["A", "B", "C", "D", "E", "F", "G"]))
)]
#[cfg_attr(
    feature = "ts-rs",
    derive(ts_rs::TS),
    ts(type = "\"A\" | \"B\" | \"C\" | \"D\" | \"E\" | \"F\" | \"G\"")
)]
#[cfg_attr(feature = "serde", serde(try_from = "char", into = "char"))]
#[repr(u8)]
pub enum AudioBus {
    /// Bus A.
    A = b'A',
    /// Bus B.
    B = b'B',
    /// Bus C.
    C = b'C',
    /// Bus D.
    D = b'D',
    /// Bus E.
    E = b'E',
    /// Bus F.
    F = b'F',
    /// Bus G.
    G = b'G',
}

impl AudioBus {
    /// Every auxiliary bus, `A` to `G`.
    pub const ALL: [Self; 7] = [
        Self::A,
        Self::B,
        Self::C,
        Self::D,
        Self::E,
        Self::F,
        Self::G,
    ];

    /// The bus letter, uppercase, as it appears in vMix function names.
    #[must_use]
    pub fn letter(self) -> char {
        char::from(self as u8)
    }
}

impl From<AudioBus> for char {
    fn from(bus: AudioBus) -> Self {
        bus.letter()
    }
}

impl TryFrom<char> for AudioBus {
    type Error = OutOfRangeError;

    /// The bus with this letter, in either ASCII case.
    fn try_from(letter: char) -> Result<Self, OutOfRangeError> {
        Self::ALL
            .into_iter()
            .find(|bus| bus.letter().eq_ignore_ascii_case(&letter))
            .ok_or_else(|| OutOfRangeError {
                family: "audio bus",
                value: letter.to_string(),
                expected: "A to G",
            })
    }
}

/// A mix bus: the master bus or one of the auxiliary buses. Functions that
/// take the bus as a `Value` letter (`M`, `A` to `G`) accept either.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(extend("enum" = ["M", "A", "B", "C", "D", "E", "F", "G"]))
)]
#[cfg_attr(
    feature = "ts-rs",
    derive(ts_rs::TS),
    ts(type = "\"M\" | \"A\" | \"B\" | \"C\" | \"D\" | \"E\" | \"F\" | \"G\"")
)]
#[cfg_attr(feature = "serde", serde(try_from = "char", into = "char"))]
pub enum MixBus {
    /// The master bus, `M`.
    Master,
    /// An auxiliary bus.
    Aux(AudioBus),
}

impl From<AudioBus> for MixBus {
    fn from(bus: AudioBus) -> Self {
        Self::Aux(bus)
    }
}

impl MixBus {
    /// Every bus: master, then `A` to `G`.
    pub const ALL: [Self; 8] = [
        Self::Master,
        Self::Aux(AudioBus::A),
        Self::Aux(AudioBus::B),
        Self::Aux(AudioBus::C),
        Self::Aux(AudioBus::D),
        Self::Aux(AudioBus::E),
        Self::Aux(AudioBus::F),
        Self::Aux(AudioBus::G),
    ];

    /// The bus letter, uppercase: `M` for master, `A` to `G` otherwise.
    #[must_use]
    pub fn letter(self) -> char {
        match self {
            Self::Master => 'M',
            Self::Aux(bus) => bus.letter(),
        }
    }
}

impl From<MixBus> for char {
    fn from(bus: MixBus) -> Self {
        bus.letter()
    }
}

impl TryFrom<char> for MixBus {
    type Error = OutOfRangeError;

    /// `M` for the master bus, otherwise an auxiliary bus letter, in either
    /// ASCII case.
    fn try_from(letter: char) -> Result<Self, OutOfRangeError> {
        if letter.eq_ignore_ascii_case(&'M') {
            Ok(Self::Master)
        } else {
            AudioBus::try_from(letter)
                .map(Self::Aux)
                .map_err(|_| OutOfRangeError {
                    family: "mix bus",
                    value: letter.to_string(),
                    expected: "M or A to G",
                })
        }
    }
}

/// A fader level and a fade time in one value, `<level>,<milliseconds>`.
fn fade_value(level: f64, duration: Duration) -> String {
    format!("{},{}", fader_level(level), duration.as_millis())
}

impl Function {
    /// `Audio`: toggle an input's mute.
    ///
    /// Wire: `FUNCTION Audio Input=3`
    #[must_use]
    pub fn audio(input: impl Into<InputRef>) -> Self {
        Self::known("Audio").param("Input", input.into())
    }

    /// `AudioOn`: unmute an input.
    ///
    /// Wire: `FUNCTION AudioOn Input=3`
    #[must_use]
    pub fn audio_on(input: impl Into<InputRef>) -> Self {
        Self::known("AudioOn").param("Input", input.into())
    }

    /// `AudioOff`: mute an input.
    ///
    /// Wire: `FUNCTION AudioOff Input=3`
    #[must_use]
    pub fn audio_off(input: impl Into<InputRef>) -> Self {
        Self::known("AudioOff").param("Input", input.into())
    }

    /// `Solo`: toggle solo for an input.
    ///
    /// Wire: `FUNCTION Solo Input=3`
    #[must_use]
    pub fn solo(input: impl Into<InputRef>) -> Self {
        Self::known("Solo").param("Input", input.into())
    }

    /// `SoloOn`: turn solo on for an input.
    ///
    /// Wire: `FUNCTION SoloOn Input=3`
    #[must_use]
    pub fn solo_on(input: impl Into<InputRef>) -> Self {
        Self::known("SoloOn").param("Input", input.into())
    }

    /// `SoloOff`: turn solo off for an input.
    ///
    /// Wire: `FUNCTION SoloOff Input=3`
    #[must_use]
    pub fn solo_off(input: impl Into<InputRef>) -> Self {
        Self::known("SoloOff").param("Input", input.into())
    }

    /// `SoloAllOff`: turn off solo for all inputs and buses.
    ///
    /// Wire: `FUNCTION SoloAllOff`
    #[must_use]
    pub fn solo_all_off() -> Self {
        Self::known("SoloAllOff")
    }

    /// `SoloPFL`: toggle between AFL and PFL mode for solo. The `Input`
    /// parameter is sent, as the vMix reference lists it.
    ///
    /// Wire: `FUNCTION SoloPFL Input=3`
    #[must_use]
    pub fn solo_pfl(input: impl Into<InputRef>) -> Self {
        Self::known("SoloPFL").param("Input", input.into())
    }

    /// `MasterAudio`: toggle the master bus mute.
    ///
    /// Wire: `FUNCTION MasterAudio`
    #[must_use]
    pub fn master_audio() -> Self {
        Self::known("MasterAudio")
    }

    /// `MasterAudioOn`: unmute the master bus.
    ///
    /// Wire: `FUNCTION MasterAudioOn`
    #[must_use]
    pub fn master_audio_on() -> Self {
        Self::known("MasterAudioOn")
    }

    /// `MasterAudioOff`: mute the master bus.
    ///
    /// Wire: `FUNCTION MasterAudioOff`
    #[must_use]
    pub fn master_audio_off() -> Self {
        Self::known("MasterAudioOff")
    }

    /// `SetVolume`: set an input's fader level, on the 0 to 100 scale that
    /// [`InputAudio::level`](crate::state::InputAudio::level) reads back.
    ///
    /// vMix takes a level only as a whole number, so every fader-level
    /// constructor sends its level as one: clamped to 0 to 100, with NaN as
    /// 0, and rounded to the nearest whole number, halves away from zero. A
    /// level read from state sends the nearest whole position, so
    /// `Function::set_volume(3, audio.level()?)` puts the fader back where
    /// it was to within half a step.
    ///
    /// Wire: `FUNCTION SetVolume Input=3&Value=50`
    ///
    /// # Evidence
    ///
    /// vMix 29.0.0.47 answered `FUNCTION ER Invalid Parameters.` to
    /// `SetVolume Input=1&Value=100.00000000`,
    /// `SetMasterVolume Value=100.00000000` and
    /// `SetHeadphonesVolume Value=100.00000000` in the restoration commands
    /// of `drive-20261123`, and accepted each with `Value=100`. In
    /// `bus-inputs-20261208` it acknowledged `SetVolume Input=23&Value=50.5`
    /// only because it listed no input 23 (`volume-input-unlisted-fraction`).
    #[must_use]
    pub fn set_volume(input: impl Into<InputRef>, level: impl Into<f64>) -> Self {
        Self::known("SetVolume")
            .param("Input", input.into())
            .param("Value", fader_level(level.into()))
    }

    /// `SetVolumeFade`: fade an input's fader level to `level` over
    /// `duration`. vMix takes both in one value, `<level>,<milliseconds>`:
    /// the level is sent as [`Function::set_volume`] describes, and the
    /// duration in whole milliseconds.
    ///
    /// Wire: `FUNCTION SetVolumeFade Input=3&Value=50%2C200`
    #[must_use]
    pub fn set_volume_fade(
        input: impl Into<InputRef>,
        level: impl Into<f64>,
        duration: Duration,
    ) -> Self {
        Self::known("SetVolumeFade")
            .param("Input", input.into())
            .param("Value", fade_value(level.into(), duration))
    }

    /// `SetVolumeBusMixerM` and `SetVolumeBusMixerA` to `SetVolumeBusMixerG`:
    /// set one input's fader level in the selected bus. The level is sent as
    /// [`Function::set_volume`] describes.
    ///
    /// Wire: `FUNCTION SetVolumeBusMixerM Input=3&Value=50`
    #[must_use]
    pub fn set_volume_bus_mixer(
        input: impl Into<InputRef>,
        bus: impl Into<MixBus>,
        level: impl Into<f64>,
    ) -> Self {
        Self::known(format!("SetVolumeBusMixer{}", bus.into().letter()))
            .param("Input", input.into())
            .param("Value", fader_level(level.into()))
    }

    /// `SetMasterVolume`: set the master fader level, on the scale
    /// [`Master::level`](crate::state::Master::level) reads back. The level
    /// is sent as [`Function::set_volume`] describes.
    ///
    /// Wire: `FUNCTION SetMasterVolume Value=80`
    #[must_use]
    pub fn set_master_volume(level: impl Into<f64>) -> Self {
        Self::known("SetMasterVolume").param("Value", fader_level(level.into()))
    }

    /// `SetHeadphonesVolume`: set the headphones fader level, on the scale
    /// [`Master::headphones_level`](crate::state::Master::headphones_level)
    /// reads back. The level is sent as [`Function::set_volume`] describes.
    ///
    /// Wire: `FUNCTION SetHeadphonesVolume Value=80`
    #[must_use]
    pub fn set_headphones_volume(level: impl Into<f64>) -> Self {
        Self::known("SetHeadphonesVolume").param("Value", fader_level(level.into()))
    }

    /// `AudioBus`: toggle whether an input is routed to a bus.
    ///
    /// Wire: `FUNCTION AudioBus Input=3&Value=A`
    #[must_use]
    pub fn audio_bus(input: impl Into<InputRef>, bus: impl Into<MixBus>) -> Self {
        Self::known("AudioBus")
            .param("Input", input.into())
            .param("Value", bus.into().letter())
    }

    /// `AudioBusOn`: route an input to a bus.
    ///
    /// Wire: `FUNCTION AudioBusOn Input=3&Value=M`
    #[must_use]
    pub fn audio_bus_on(input: impl Into<InputRef>, bus: impl Into<MixBus>) -> Self {
        Self::known("AudioBusOn")
            .param("Input", input.into())
            .param("Value", bus.into().letter())
    }

    /// `AudioBusOff`: stop routing an input to a bus.
    ///
    /// Wire: `FUNCTION AudioBusOff Input=3&Value=B`
    #[must_use]
    pub fn audio_bus_off(input: impl Into<InputRef>, bus: impl Into<MixBus>) -> Self {
        Self::known("AudioBusOff")
            .param("Input", input.into())
            .param("Value", bus.into().letter())
    }

    /// `SetBusAVolume` to `SetBusGVolume`: set an auxiliary bus fader level,
    /// on the scale [`Bus::level`](crate::state::Bus::level) reads back. The
    /// level is sent as [`Function::set_volume`] describes.
    ///
    /// Wire: `FUNCTION SetBusAVolume Value=75`
    #[must_use]
    pub fn set_bus_volume(bus: AudioBus, level: impl Into<f64>) -> Self {
        Self::known(format!("SetBus{}Volume", bus.letter()))
            .param("Value", fader_level(level.into()))
    }

    /// `SetBusAVolumeFade` to `SetBusGVolumeFade`: fade an auxiliary bus
    /// fader level to `level` over `duration`, as one value
    /// `<level>,<milliseconds>`. The level is sent as
    /// [`Function::set_volume`] describes, and the duration in whole
    /// milliseconds.
    ///
    /// Wire: `FUNCTION SetBusAVolumeFade Value=50%2C200`
    #[must_use]
    pub fn set_bus_volume_fade(bus: AudioBus, level: impl Into<f64>, duration: Duration) -> Self {
        Self::known(format!("SetBus{}VolumeFade", bus.letter()))
            .param("Value", fade_value(level.into(), duration))
    }

    /// `BusXAudio`: toggle a bus mute.
    ///
    /// Wire: `FUNCTION BusXAudio Value=A`
    #[must_use]
    pub fn bus_audio(bus: impl Into<MixBus>) -> Self {
        Self::known("BusXAudio").param("Value", bus.into().letter())
    }

    /// `BusXAudioOn`: unmute a bus.
    ///
    /// Wire: `FUNCTION BusXAudioOn Value=A`
    #[must_use]
    pub fn bus_audio_on(bus: impl Into<MixBus>) -> Self {
        Self::known("BusXAudioOn").param("Value", bus.into().letter())
    }

    /// `BusXAudioOff`: mute a bus.
    ///
    /// Wire: `FUNCTION BusXAudioOff Value=A`
    #[must_use]
    pub fn bus_audio_off(bus: impl Into<MixBus>) -> Self {
        Self::known("BusXAudioOff").param("Value", bus.into().letter())
    }

    /// `BusXSolo`: toggle solo for the specified bus.
    ///
    /// Wire: `FUNCTION BusXSolo Value=A`
    #[must_use]
    pub fn bus_solo(bus: impl Into<MixBus>) -> Self {
        Self::known("BusXSolo").param("Value", bus.into().letter())
    }
}

#[cfg(test)]
mod tests {
    use super::super::family_tests;
    use super::super::family_tests::assert_wire;
    use super::*;

    const BUSES: [(AudioBus, &str); 7] = [
        (AudioBus::A, "A"),
        (AudioBus::B, "B"),
        (AudioBus::C, "C"),
        (AudioBus::D, "D"),
        (AudioBus::E, "E"),
        (AudioBus::F, "F"),
        (AudioBus::G, "G"),
    ];

    #[test]
    fn audio_line() {
        assert_wire(Function::audio(3), "FUNCTION Audio Input=3\r\n");
    }

    #[test]
    fn audio_on_line() {
        assert_wire(Function::audio_on(3), "FUNCTION AudioOn Input=3\r\n");
    }

    #[test]
    fn solo_line() {
        assert_wire(Function::solo(3), "FUNCTION Solo Input=3\r\n");
    }

    #[test]
    fn solo_on_line() {
        assert_wire(Function::solo_on(3), "FUNCTION SoloOn Input=3\r\n");
    }

    #[test]
    fn solo_off_line() {
        assert_wire(Function::solo_off(3), "FUNCTION SoloOff Input=3\r\n");
    }

    #[test]
    fn solo_all_off_line() {
        assert_wire(Function::solo_all_off(), "FUNCTION SoloAllOff\r\n");
    }

    #[test]
    fn solo_pfl_line() {
        assert_wire(Function::solo_pfl(3), "FUNCTION SoloPFL Input=3\r\n");
    }

    #[test]
    fn audio_off_line() {
        assert_wire(Function::audio_off(3), "FUNCTION AudioOff Input=3\r\n");
    }

    #[test]
    fn master_audio_line() {
        assert_wire(Function::master_audio(), "FUNCTION MasterAudio\r\n");
    }

    #[test]
    fn master_audio_on_line() {
        assert_wire(Function::master_audio_on(), "FUNCTION MasterAudioOn\r\n");
    }

    #[test]
    fn master_audio_off_line() {
        assert_wire(Function::master_audio_off(), "FUNCTION MasterAudioOff\r\n");
    }

    #[test]
    fn set_volume_line() {
        assert_wire(
            Function::set_volume(3, 50),
            "FUNCTION SetVolume Input=3&Value=50\r\n",
        );
        assert_wire(
            Function::set_volume(3, 200),
            "FUNCTION SetVolume Input=3&Value=100\r\n",
        );
    }

    #[test]
    fn fader_levels_are_sent_as_whole_numbers() {
        for (level, sent) in [
            (49.5, "50"),
            (49.4, "49"),
            (-3.0, "0"),
            (140.0, "100"),
            (f64::NAN, "0"),
        ] {
            let query = format!("Input=3&Value={sent}");
            assert_eq!(Function::set_volume(3, level).query(), query, "{level}");
            let mixer = Function::set_volume_bus_mixer(3, MixBus::Master, level);
            assert_eq!(mixer.query(), query, "{level}");
            let value = format!("Value={sent}");
            assert_eq!(Function::set_master_volume(level).query(), value);
            assert_eq!(Function::set_headphones_volume(level).query(), value);
            assert_eq!(Function::set_bus_volume(AudioBus::A, level).query(), value);
            let fade = format!("Value={sent}%2C200");
            let duration = Duration::from_millis(200);
            assert_eq!(
                Function::set_bus_volume_fade(AudioBus::A, level, duration).query(),
                fade
            );
            assert_eq!(
                Function::set_volume_fade(3, level, duration).query(),
                format!("Input=3&{fade}")
            );
        }
        // Integer levels of any type that converts to `f64` are accepted.
        assert_wire(
            Function::set_volume(3, 50_u8),
            "FUNCTION SetVolume Input=3&Value=50\r\n",
        );
        assert_wire(
            Function::set_master_volume(50_u32),
            "FUNCTION SetMasterVolume Value=50\r\n",
        );
    }

    #[test]
    fn a_level_read_from_state_sends_its_nearest_whole_position() {
        let state = crate::State::parse(
            r#"<vmix><inputs><input key="k" number="3" type="NDI" volume="6.25">Cam</input><input key="j" number="4" type="NDI" volume="31.64063">Cam</input><input key="m" number="5" type="NDI" volume="10">Cam</input></inputs></vmix>"#,
        )
        .unwrap();
        for (input, sent) in state.inputs.iter().zip(["50", "75", "56"]) {
            let level = input
                .audio
                .as_ref()
                .and_then(crate::state::InputAudio::level);
            let level = level.unwrap();
            assert_eq!(
                Function::set_volume(input.number, level).query(),
                format!("Input={}&Value={sent}", input.number),
                "{level}"
            );
        }
    }

    #[test]
    fn set_volume_fade_line() {
        assert_wire(
            Function::set_volume_fade(3, 50, Duration::from_millis(200)),
            "FUNCTION SetVolumeFade Input=3&Value=50%2C200\r\n",
        );
        assert_wire(
            Function::set_volume_fade(3, 101, Duration::from_secs(1)),
            "FUNCTION SetVolumeFade Input=3&Value=100%2C1000\r\n",
        );
    }

    #[test]
    fn set_volume_bus_mixer_line() {
        assert_wire(
            Function::set_volume_bus_mixer(3, MixBus::Master, 75),
            "FUNCTION SetVolumeBusMixerM Input=3&Value=75\r\n",
        );
        assert_wire(
            Function::set_master_volume(75),
            "FUNCTION SetMasterVolume Value=75\r\n",
        );
        for (bus, letter) in BUSES {
            assert_wire(
                Function::set_volume_bus_mixer(3, bus, 75),
                format!("FUNCTION SetVolumeBusMixer{letter} Input=3&Value=75\r\n"),
            );
        }
        assert_wire(
            Function::set_volume_bus_mixer(3, AudioBus::G, 255),
            "FUNCTION SetVolumeBusMixerG Input=3&Value=100\r\n",
        );
    }

    #[test]
    fn set_master_volume_line() {
        assert_wire(
            Function::set_master_volume(80),
            "FUNCTION SetMasterVolume Value=80\r\n",
        );
        assert_wire(
            Function::set_master_volume(150),
            "FUNCTION SetMasterVolume Value=100\r\n",
        );
    }

    #[test]
    fn set_headphones_volume_line() {
        assert_wire(
            Function::set_headphones_volume(80),
            "FUNCTION SetHeadphonesVolume Value=80\r\n",
        );
    }

    #[test]
    fn audio_bus_line() {
        assert_wire(
            Function::audio_bus(3, AudioBus::A),
            "FUNCTION AudioBus Input=3&Value=A\r\n",
        );
        assert_wire(
            Function::audio_bus(3, MixBus::Master),
            "FUNCTION AudioBus Input=3&Value=M\r\n",
        );
        for (bus, letter) in BUSES {
            assert_wire(
                Function::audio_bus(3, bus),
                format!("FUNCTION AudioBus Input=3&Value={letter}\r\n"),
            );
        }
    }

    #[test]
    fn audio_bus_on_line() {
        assert_wire(
            Function::audio_bus_on(3, MixBus::Master),
            "FUNCTION AudioBusOn Input=3&Value=M\r\n",
        );
    }

    #[test]
    fn audio_bus_off_line() {
        assert_wire(
            Function::audio_bus_off(3, AudioBus::B),
            "FUNCTION AudioBusOff Input=3&Value=B\r\n",
        );
    }

    #[test]
    fn set_bus_volume_line() {
        for (bus, letter) in BUSES {
            assert_wire(
                Function::set_bus_volume(bus, 75),
                format!("FUNCTION SetBus{letter}Volume Value=75\r\n"),
            );
        }
        assert_wire(
            Function::set_bus_volume(AudioBus::G, 255),
            "FUNCTION SetBusGVolume Value=100\r\n",
        );
    }

    #[test]
    fn set_bus_volume_fade_line() {
        for (bus, letter) in BUSES {
            assert_wire(
                Function::set_bus_volume_fade(bus, 50, Duration::from_millis(200)),
                format!("FUNCTION SetBus{letter}VolumeFade Value=50%2C200\r\n"),
            );
        }
    }

    #[test]
    fn bus_audio_line() {
        assert_wire(
            Function::bus_audio(AudioBus::A),
            "FUNCTION BusXAudio Value=A\r\n",
        );
    }

    #[test]
    fn bus_audio_on_line() {
        assert_wire(
            Function::bus_audio_on(AudioBus::C),
            "FUNCTION BusXAudioOn Value=C\r\n",
        );
        assert_wire(
            Function::bus_audio_on(MixBus::Master),
            "FUNCTION BusXAudioOn Value=M\r\n",
        );
    }

    #[test]
    fn bus_audio_off_line() {
        assert_wire(
            Function::bus_audio_off(AudioBus::G),
            "FUNCTION BusXAudioOff Value=G\r\n",
        );
    }

    #[test]
    fn bus_solo_line() {
        assert_wire(
            Function::bus_solo(MixBus::Master),
            "FUNCTION BusXSolo Value=M\r\n",
        );
        assert_wire(
            Function::bus_solo(AudioBus::B),
            "FUNCTION BusXSolo Value=B\r\n",
        );
    }

    #[test]
    fn audio_buses_are_lettered_a_to_g() {
        family_tests::lettered(&AudioBus::ALL, "ABCDEFG", "audio bus", "A to G");
        // Master is not an auxiliary bus.
        let error = AudioBus::try_from('M').unwrap_err();
        assert_eq!(error.value, "M");
        assert_eq!(
            AudioBus::try_from('h').unwrap_err().to_string(),
            "h is not an audio bus (expected A to G)"
        );
    }

    #[test]
    fn mix_buses_are_master_then_a_to_g() {
        family_tests::lettered(&MixBus::ALL, "MABCDEFG", "mix bus", "M or A to G");
        assert_eq!(MixBus::try_from('m'), Ok(MixBus::Master));
        assert_eq!(MixBus::try_from('c'), Ok(MixBus::Aux(AudioBus::C)));
        assert_eq!(
            MixBus::try_from('Z').unwrap_err().to_string(),
            "Z is not a mix bus (expected M or A to G)"
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn buses_serialize_as_their_letter() {
        family_tests::serde_round_trip(AudioBus::C, "\"C\"", "\"H\"");
        family_tests::serde_round_trip(MixBus::Master, "\"M\"", "\"Z\"");
        family_tests::serde_round_trip(MixBus::Aux(AudioBus::G), "\"G\"", "\"AB\"");
        assert_eq!(
            serde_json::from_str::<AudioBus>("\"c\"").unwrap(),
            AudioBus::C
        );
        assert!(serde_json::from_str::<AudioBus>("\"M\"").is_err());
    }
}
