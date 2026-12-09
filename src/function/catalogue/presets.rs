//! Presets: saving the production to a preset file and opening one.

use crate::function::Function;

impl Function {
    /// `SavePreset`: save the production to the preset file at `path`, a
    /// path on the machine running vMix. The state document's `<preset>`
    /// then names that file.
    ///
    /// Wire: `FUNCTION SavePreset Value=fixtures%5Cshows%5Cshow%2Evmix`
    ///
    /// # Evidence
    ///
    /// In `project-20261123` and `media-title-setup-20261123`, each
    /// `SavePreset`, its path sent percent-encoded, was answered
    /// `FUNCTION OK Completed`, and the next state document's `<preset>`
    /// was that path.
    #[must_use]
    pub fn save_preset(path: &str) -> Self {
        Self::known("SavePreset").param("Value", path)
    }

    /// `OpenPreset`: open the preset file at `path`, a path on the machine
    /// running vMix. The state document's `<preset>` then names that file.
    ///
    /// Wire: `FUNCTION OpenPreset Value=fixtures%5Cshows%5Cshow%2Evmix`
    ///
    /// # Evidence
    ///
    /// In `project-20261123`, each `OpenPreset` of a file saved earlier in
    /// the capture was answered `FUNCTION OK Completed` about a second
    /// after it was sent (0.9 s and 1.3 s), and the next state document's
    /// `<preset>` was that path.
    #[must_use]
    pub fn open_preset(path: &str) -> Self {
        Self::known("OpenPreset").param("Value", path)
    }
}

#[cfg(test)]
mod tests {
    use super::super::family_tests::assert_wire;
    use super::*;

    /// The path the `project-20261123` capture saved first and reopened.
    const CAPTURED: &str =
        r"fixtures\vmix\1.0\xml\disposable-capture-51512a44-d65c-43f1-b90a-1c6af90c31bd-a.vmix";

    #[test]
    fn save_preset_line() {
        assert_wire(
            Function::save_preset(r"fixtures\shows\show.vmix"),
            "FUNCTION SavePreset Value=fixtures%5Cshows%5Cshow%2Evmix\r\n",
        );
        assert_eq!(
            Function::save_preset(CAPTURED),
            "SavePreset Value=fixtures%5Cvmix%5C1%2E0%5Cxml%5Cdisposable-capture-51512a44-d65c-43f1-b90a-1c6af90c31bd-a.vmix"
                .parse()
                .unwrap()
        );
    }

    #[test]
    fn open_preset_line() {
        assert_wire(
            Function::open_preset(r"fixtures\shows\show.vmix"),
            "FUNCTION OpenPreset Value=fixtures%5Cshows%5Cshow%2Evmix\r\n",
        );
        assert_eq!(
            Function::open_preset(CAPTURED),
            "OpenPreset Value=fixtures%5Cvmix%5C1%2E0%5Cxml%5Cdisposable-capture-51512a44-d65c-43f1-b90a-1c6af90c31bd-a.vmix"
                .parse()
                .unwrap()
        );
    }
}
