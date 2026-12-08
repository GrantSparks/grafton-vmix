//! Audio: input mutes and routing, volumes, and bus mutes.

use std::time::Duration;

use super::volume;
use crate::function::{Function, InputRef};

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
    type Error = UnknownBusError;

    /// The bus with this letter, in either ASCII case.
    fn try_from(letter: char) -> Result<Self, UnknownBusError> {
        Self::ALL
            .into_iter()
            .find(|bus| bus.letter().eq_ignore_ascii_case(&letter))
            .ok_or(UnknownBusError { letter })
    }
}

/// A letter that names no audio bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{letter:?} is not an audio bus letter")]
#[non_exhaustive]
pub struct UnknownBusError {
    /// The letter given.
    pub letter: char,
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
    type Error = UnknownBusError;

    /// `M` for the master bus, otherwise an auxiliary bus letter, in either
    /// ASCII case.
    fn try_from(letter: char) -> Result<Self, UnknownBusError> {
        if letter.eq_ignore_ascii_case(&'M') {
            Ok(Self::Master)
        } else {
            AudioBus::try_from(letter).map(Self::Aux)
        }
    }
}

/// A volume and a fade time in one value, `<volume>,<milliseconds>`.
fn fade_value(value: u8, duration: Duration) -> String {
    format!("{},{}", volume(value), duration.as_millis())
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

    /// `SetVolume`: set an input's volume, 0–100; larger values are clamped
    /// to 100.
    ///
    /// Wire: `FUNCTION SetVolume Input=3&Value=50`
    #[must_use]
    pub fn set_volume(input: impl Into<InputRef>, value: u8) -> Self {
        Self::known("SetVolume")
            .param("Input", input.into())
            .param("Value", volume(value))
    }

    /// `SetVolumeFade`: fade an input's volume to 0–100 (larger values are
    /// clamped to 100) over a duration sent in whole milliseconds. vMix takes
    /// both in one value, `<volume>,<milliseconds>`.
    ///
    /// Wire: `FUNCTION SetVolumeFade Input=3&Value=50%2C200`
    #[must_use]
    pub fn set_volume_fade(input: impl Into<InputRef>, value: u8, duration: Duration) -> Self {
        Self::known("SetVolumeFade")
            .param("Input", input.into())
            .param("Value", fade_value(value, duration))
    }

    /// Set one input's level in the selected bus using `SetVolumeBusMixerM`
    /// or `SetVolumeBusMixerA` through `SetVolumeBusMixerG`. Values above
    /// 100 are clamped to 100.
    ///
    /// `FUNCTION SetVolumeBusMixerM Input=3&Value=50` sets input 3 to 50
    /// on the master bus.
    #[must_use]
    pub fn set_volume_bus_mixer(
        input: impl Into<InputRef>,
        bus: impl Into<MixBus>,
        value: u8,
    ) -> Self {
        Self::known(format!("SetVolumeBusMixer{}", bus.into().letter()))
            .param("Input", input.into())
            .param("Value", volume(value))
    }

    /// `SetMasterVolume`: set the master volume, 0–100; larger values are
    /// clamped to 100.
    ///
    /// Wire: `FUNCTION SetMasterVolume Value=80`
    #[must_use]
    pub fn set_master_volume(value: u8) -> Self {
        Self::known("SetMasterVolume").param("Value", volume(value))
    }

    /// `SetHeadphonesVolume`: set the headphones volume, 0–100; larger values
    /// are clamped to 100.
    ///
    /// Wire: `FUNCTION SetHeadphonesVolume Value=80`
    #[must_use]
    pub fn set_headphones_volume(value: u8) -> Self {
        Self::known("SetHeadphonesVolume").param("Value", volume(value))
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

    /// `SetBusAVolume` to `SetBusGVolume`: set an auxiliary bus volume,
    /// 0–100; larger values are clamped to 100.
    ///
    /// Wire: `FUNCTION SetBusAVolume Value=75`
    #[must_use]
    pub fn set_bus_volume(bus: AudioBus, value: u8) -> Self {
        Self::known(format!("SetBus{}Volume", bus.letter())).param("Value", volume(value))
    }

    /// `SetBusAVolumeFade` to `SetBusGVolumeFade`: fade an auxiliary bus
    /// volume to 0–100 (larger values are clamped to 100) over a duration
    /// sent in whole milliseconds, as one value `<volume>,<milliseconds>`.
    ///
    /// Wire: `FUNCTION SetBusAVolumeFade Value=50%2C200`
    #[must_use]
    pub fn set_bus_volume_fade(bus: AudioBus, value: u8, duration: Duration) -> Self {
        Self::known(format!("SetBus{}VolumeFade", bus.letter()))
            .param("Value", fade_value(value, duration))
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
        assert_eq!(Function::audio(3).line(), "FUNCTION Audio Input=3\r\n");
    }

    #[test]
    fn audio_on_line() {
        assert_eq!(Function::audio_on(3).line(), "FUNCTION AudioOn Input=3\r\n");
    }

    #[test]
    fn solo_line() {
        assert_eq!(Function::solo(3).line(), "FUNCTION Solo Input=3\r\n");
    }

    #[test]
    fn solo_on_line() {
        assert_eq!(Function::solo_on(3).line(), "FUNCTION SoloOn Input=3\r\n");
    }

    #[test]
    fn solo_off_line() {
        assert_eq!(Function::solo_off(3).line(), "FUNCTION SoloOff Input=3\r\n");
    }

    #[test]
    fn solo_all_off_line() {
        assert_eq!(Function::solo_all_off().line(), "FUNCTION SoloAllOff\r\n");
    }

    #[test]
    fn solo_pfl_line() {
        assert_eq!(Function::solo_pfl(3).line(), "FUNCTION SoloPFL Input=3\r\n");
    }

    #[test]
    fn audio_off_line() {
        assert_eq!(
            Function::audio_off(3).line(),
            "FUNCTION AudioOff Input=3\r\n"
        );
    }

    #[test]
    fn master_audio_line() {
        assert_eq!(Function::master_audio().line(), "FUNCTION MasterAudio\r\n");
    }

    #[test]
    fn master_audio_on_line() {
        assert_eq!(
            Function::master_audio_on().line(),
            "FUNCTION MasterAudioOn\r\n"
        );
    }

    #[test]
    fn master_audio_off_line() {
        assert_eq!(
            Function::master_audio_off().line(),
            "FUNCTION MasterAudioOff\r\n"
        );
    }

    #[test]
    fn set_volume_line() {
        assert_eq!(
            Function::set_volume(3, 50).line(),
            "FUNCTION SetVolume Input=3&Value=50\r\n"
        );
        assert_eq!(
            Function::set_volume(3, 200).line(),
            "FUNCTION SetVolume Input=3&Value=100\r\n"
        );
    }

    #[test]
    fn set_volume_fade_line() {
        assert_eq!(
            Function::set_volume_fade(3, 50, Duration::from_millis(200)).line(),
            "FUNCTION SetVolumeFade Input=3&Value=50%2C200\r\n"
        );
        assert_eq!(
            Function::set_volume_fade(3, 101, Duration::from_secs(1)).line(),
            "FUNCTION SetVolumeFade Input=3&Value=100%2C1000\r\n"
        );
    }

    #[test]
    fn set_volume_bus_mixer_line() {
        assert_eq!(
            Function::set_volume_bus_mixer(3, MixBus::Master, 75).line(),
            "FUNCTION SetVolumeBusMixerM Input=3&Value=75\r\n"
        );
        assert_eq!(
            Function::set_master_volume(75).line(),
            "FUNCTION SetMasterVolume Value=75\r\n"
        );
        for (bus, letter) in BUSES {
            assert_eq!(
                Function::set_volume_bus_mixer(3, bus, 75).line(),
                format!("FUNCTION SetVolumeBusMixer{letter} Input=3&Value=75\r\n")
            );
        }
        assert_eq!(
            Function::set_volume_bus_mixer(3, AudioBus::G, 255).line(),
            "FUNCTION SetVolumeBusMixerG Input=3&Value=100\r\n"
        );
    }

    #[test]
    fn set_master_volume_line() {
        assert_eq!(
            Function::set_master_volume(80).line(),
            "FUNCTION SetMasterVolume Value=80\r\n"
        );
        assert_eq!(
            Function::set_master_volume(150).line(),
            "FUNCTION SetMasterVolume Value=100\r\n"
        );
    }

    #[test]
    fn set_headphones_volume_line() {
        assert_eq!(
            Function::set_headphones_volume(80).line(),
            "FUNCTION SetHeadphonesVolume Value=80\r\n"
        );
    }

    #[test]
    fn audio_bus_line() {
        assert_eq!(
            Function::audio_bus(3, AudioBus::A).line(),
            "FUNCTION AudioBus Input=3&Value=A\r\n"
        );
        assert_eq!(
            Function::audio_bus(3, MixBus::Master).line(),
            "FUNCTION AudioBus Input=3&Value=M\r\n"
        );
        for (bus, letter) in BUSES {
            assert_eq!(
                Function::audio_bus(3, bus).line(),
                format!("FUNCTION AudioBus Input=3&Value={letter}\r\n")
            );
        }
    }

    #[test]
    fn audio_bus_on_line() {
        assert_eq!(
            Function::audio_bus_on(3, MixBus::Master).line(),
            "FUNCTION AudioBusOn Input=3&Value=M\r\n"
        );
    }

    #[test]
    fn audio_bus_off_line() {
        assert_eq!(
            Function::audio_bus_off(3, AudioBus::B).line(),
            "FUNCTION AudioBusOff Input=3&Value=B\r\n"
        );
    }

    #[test]
    fn set_bus_volume_line() {
        for (bus, letter) in BUSES {
            assert_eq!(
                Function::set_bus_volume(bus, 75).line(),
                format!("FUNCTION SetBus{letter}Volume Value=75\r\n")
            );
        }
        assert_eq!(
            Function::set_bus_volume(AudioBus::G, 255).line(),
            "FUNCTION SetBusGVolume Value=100\r\n"
        );
    }

    #[test]
    fn set_bus_volume_fade_line() {
        for (bus, letter) in BUSES {
            assert_eq!(
                Function::set_bus_volume_fade(bus, 50, Duration::from_millis(200)).line(),
                format!("FUNCTION SetBus{letter}VolumeFade Value=50%2C200\r\n")
            );
        }
    }

    #[test]
    fn bus_audio_line() {
        assert_eq!(
            Function::bus_audio(AudioBus::A).line(),
            "FUNCTION BusXAudio Value=A\r\n"
        );
    }

    #[test]
    fn bus_audio_on_line() {
        assert_eq!(
            Function::bus_audio_on(AudioBus::C).line(),
            "FUNCTION BusXAudioOn Value=C\r\n"
        );
        assert_eq!(
            Function::bus_audio_on(MixBus::Master).line(),
            "FUNCTION BusXAudioOn Value=M\r\n"
        );
    }

    #[test]
    fn bus_audio_off_line() {
        assert_eq!(
            Function::bus_audio_off(AudioBus::G).line(),
            "FUNCTION BusXAudioOff Value=G\r\n"
        );
    }

    #[test]
    fn bus_solo_line() {
        assert_eq!(
            Function::bus_solo(MixBus::Master).line(),
            "FUNCTION BusXSolo Value=M\r\n"
        );
        assert_eq!(
            Function::bus_solo(AudioBus::B).line(),
            "FUNCTION BusXSolo Value=B\r\n"
        );
    }

    #[test]
    fn audio_buses_are_lettered_a_to_g() {
        family_tests::lettered(&AudioBus::ALL, "ABCDEFG");
        // Master is not an auxiliary bus.
        assert_eq!(
            AudioBus::try_from('M'),
            Err(UnknownBusError { letter: 'M' })
        );
        assert_eq!(
            UnknownBusError { letter: 'h' }.to_string(),
            "'h' is not an audio bus letter"
        );
    }

    #[test]
    fn mix_buses_are_master_then_a_to_g() {
        family_tests::lettered(&MixBus::ALL, "MABCDEFG");
        assert_eq!(MixBus::try_from('m'), Ok(MixBus::Master));
        assert_eq!(MixBus::try_from('c'), Ok(MixBus::Aux(AudioBus::C)));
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
