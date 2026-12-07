//! Titles: text, images and countdowns.

use std::time::Duration;

use crate::function::{Function, InputRef, TitleFieldRef};

/// A title function that writes a value to a field, optionally selected.
fn selected(
    name: &'static str,
    input: InputRef,
    field: Option<TitleFieldRef>,
    value: &str,
) -> Function {
    let function = Function::known(name).param("Input", input);
    let function = match field {
        Some(TitleFieldRef::Name(field_name)) => function.param("SelectedName", field_name),
        Some(TitleFieldRef::Index(index)) => function.param("SelectedIndex", index),
        None => function,
    };
    function.param("Value", value)
}

impl Function {
    /// `SetText`: change the text of a title's default text field. To pick a
    /// field, use [`Function::set_text_field`].
    ///
    /// Wire: `FUNCTION SetText Input=3&Value=Hello`
    #[must_use]
    pub fn set_text(input: impl Into<InputRef>, text: &str) -> Self {
        selected("SetText", input.into(), None, text)
    }

    /// `SetText`: change the text of one title field, selected by name
    /// (`SelectedName`, such as `Headline.Text`) or by index
    /// (`SelectedIndex`).
    ///
    /// Wire: `FUNCTION SetText Input=3&SelectedName=Headline%2EText&Value=Hello`
    /// or `FUNCTION SetText Input=3&SelectedIndex=1&Value=Hello`
    #[must_use]
    pub fn set_text_field(
        input: impl Into<InputRef>,
        field: impl Into<TitleFieldRef>,
        text: &str,
    ) -> Self {
        selected("SetText", input.into(), Some(field.into()), text)
    }

    /// `SetImage`: change the image of a title's default image field to a
    /// file, or clear it with an empty filename. To pick a field, use
    /// [`Function::set_image_field`].
    ///
    /// Wire: `FUNCTION SetImage Input=3&Value=C%3A%5Clogo%2Epng`
    #[must_use]
    pub fn set_image(input: impl Into<InputRef>, filename: &str) -> Self {
        selected("SetImage", input.into(), None, filename)
    }

    /// `SetImage`: change the image of one title field to a file, or clear it
    /// with an empty filename. The field is selected by name (`SelectedName`,
    /// such as `Logo.Source`) or by index (`SelectedIndex`).
    ///
    /// Wire: `FUNCTION SetImage Input=3&SelectedName=Logo%2ESource&Value=C%3A%5Clogo%2Epng`
    /// or `FUNCTION SetImage Input=3&SelectedIndex=0&Value=C%3A%5Clogo%2Epng`
    #[must_use]
    pub fn set_image_field(
        input: impl Into<InputRef>,
        field: impl Into<TitleFieldRef>,
        filename: &str,
    ) -> Self {
        selected("SetImage", input.into(), Some(field.into()), filename)
    }

    /// `StartCountdown`: start a title's countdown.
    ///
    /// Wire: `FUNCTION StartCountdown Input=3`
    #[must_use]
    pub fn start_countdown(input: impl Into<InputRef>) -> Self {
        Self::known("StartCountdown").param("Input", input.into())
    }

    /// `StopCountdown`: stop a title's countdown and reset it.
    ///
    /// Wire: `FUNCTION StopCountdown Input=3`
    #[must_use]
    pub fn stop_countdown(input: impl Into<InputRef>) -> Self {
        Self::known("StopCountdown").param("Input", input.into())
    }

    /// `PauseCountdown`: pause or resume a title's countdown, or restart it
    /// when it has finished.
    ///
    /// Wire: `FUNCTION PauseCountdown Input=3`
    #[must_use]
    pub fn pause_countdown(input: impl Into<InputRef>) -> Self {
        Self::known("PauseCountdown").param("Input", input.into())
    }

    /// `SetCountdown`: set a title's countdown duration, sent as `hh:mm:ss`
    /// in whole seconds (fractions of a second are dropped).
    ///
    /// Wire: `FUNCTION SetCountdown Input=3&Value=00%3A05%3A00`
    #[must_use]
    pub fn set_countdown(input: impl Into<InputRef>, duration: Duration) -> Self {
        let seconds = duration.as_secs();
        let value = format!(
            "{:02}:{:02}:{:02}",
            seconds / 3_600,
            seconds % 3_600 / 60,
            seconds % 60
        );
        Self::known("SetCountdown")
            .param("Input", input.into())
            .param("Value", value)
    }

    /// `AdjustCountdown`: add seconds to a title's running countdown, or
    /// subtract them with a negative value.
    ///
    /// Wire: `FUNCTION AdjustCountdown Input=3&Value=%2D30`
    #[must_use]
    pub fn adjust_countdown(input: impl Into<InputRef>, seconds: i32) -> Self {
        Self::known("AdjustCountdown")
            .param("Input", input.into())
            .param("Value", seconds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_text_line() {
        assert_eq!(
            Function::set_text(3, "Q&A = Café ✓").line(),
            "FUNCTION SetText Input=3&Value=Q%26A%20%3D%20Caf%C3%A9%20%E2%9C%93\r\n"
        );
    }

    #[test]
    fn set_text_field_line() {
        assert_eq!(
            Function::set_text_field(3, "Headline.Text", "Hello").line(),
            "FUNCTION SetText Input=3&SelectedName=Headline%2EText&Value=Hello\r\n"
        );
        assert_eq!(
            Function::set_text_field(3, 1_u32, "Hello").line(),
            "FUNCTION SetText Input=3&SelectedIndex=1&Value=Hello\r\n"
        );
    }

    #[test]
    fn set_image_line() {
        assert_eq!(
            Function::set_image(3, "C:\\logo.png").line(),
            "FUNCTION SetImage Input=3&Value=C%3A%5Clogo%2Epng\r\n"
        );
        assert_eq!(
            Function::set_image(3, "").line(),
            "FUNCTION SetImage Input=3&Value=\r\n"
        );
    }

    #[test]
    fn set_image_field_line() {
        assert_eq!(
            Function::set_image_field(3, "Logo.Source", "C:\\logo.png").line(),
            "FUNCTION SetImage Input=3&SelectedName=Logo%2ESource&Value=C%3A%5Clogo%2Epng\r\n"
        );
        assert_eq!(
            Function::set_image_field(3, 0_u32, "").line(),
            "FUNCTION SetImage Input=3&SelectedIndex=0&Value=\r\n"
        );
    }

    #[test]
    fn start_countdown_line() {
        assert_eq!(
            Function::start_countdown(3).line(),
            "FUNCTION StartCountdown Input=3\r\n"
        );
    }

    #[test]
    fn stop_countdown_line() {
        assert_eq!(
            Function::stop_countdown(3).line(),
            "FUNCTION StopCountdown Input=3\r\n"
        );
    }

    #[test]
    fn pause_countdown_line() {
        assert_eq!(
            Function::pause_countdown(3).line(),
            "FUNCTION PauseCountdown Input=3\r\n"
        );
    }

    #[test]
    fn set_countdown_line() {
        assert_eq!(
            Function::set_countdown(3, Duration::from_secs(300)).line(),
            "FUNCTION SetCountdown Input=3&Value=00%3A05%3A00\r\n"
        );
        assert_eq!(
            Function::set_countdown(3, Duration::from_millis(3_723_900)).line(),
            "FUNCTION SetCountdown Input=3&Value=01%3A02%3A03\r\n"
        );
    }

    #[test]
    fn adjust_countdown_line() {
        assert_eq!(
            Function::adjust_countdown(3, -30).line(),
            "FUNCTION AdjustCountdown Input=3&Value=%2D30\r\n"
        );
        assert_eq!(
            Function::adjust_countdown(3, 15).line(),
            "FUNCTION AdjustCountdown Input=3&Value=15\r\n"
        );
    }
}
