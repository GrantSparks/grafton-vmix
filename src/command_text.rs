//! The rules a command line puts on the text that goes into it, shared by
//! [`Function`](crate::Function) and the client's command arguments.
//!
//! Each command is one line ended by CRLF, so text inside it must not hold
//! CR or LF; a name must also be one token, since a space ends it.

/// What is wrong with a piece of command text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextFault {
    /// It contains CR or LF, which would end the command line early.
    LineBreak,
    /// It is empty or contains white space where one token belongs.
    NotSingleToken,
}

/// Refuse text that contains CR or LF.
pub(crate) fn payload(text: &str) -> Result<(), TextFault> {
    if text.contains(['\r', '\n']) {
        Err(TextFault::LineBreak)
    } else {
        Ok(())
    }
}

/// Refuse text that is not one non-empty token without white space. A line
/// break is reported as such, before the token check.
pub(crate) fn token(text: &str) -> Result<(), TextFault> {
    payload(text)?;
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        Err(TextFault::NotSingleToken)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_payload_refuses_only_line_breaks() {
        for text in ["", " ", "a b", "vmix/inputs/input[1]/@title"] {
            assert_eq!(payload(text), Ok(()), "{text:?}");
        }
        for text in ["\r", "\n", "a\r\nb", "a\nb"] {
            assert_eq!(payload(text), Err(TextFault::LineBreak), "{text:?}");
        }
    }

    #[test]
    fn a_token_is_one_word_and_a_line_break_is_reported_first() {
        assert_eq!(token("Input"), Ok(()));
        for text in ["", " ", "Cut Direct", "Cut\tDirect", "\u{a0}x"] {
            assert_eq!(token(text), Err(TextFault::NotSingleToken), "{text:?}");
        }
        for text in ["Cut\r\n", "\n", "a b\r"] {
            assert_eq!(token(text), Err(TextFault::LineBreak), "{text:?}");
        }
    }
}
