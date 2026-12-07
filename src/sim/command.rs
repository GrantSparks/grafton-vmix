//! A received command line, read once where it arrives: its keyword and what
//! follows it.
//!
//! The keyword is the line's first word, everything before its first
//! whitespace character, matched exactly, case included. Every captured
//! command separates the keyword from what follows with a single space, and
//! every captured FUNCTION its name from its query with another. The parse
//! keeps whatever follows a keyword, so that the reply can tell a captured
//! form from any other.
//!
//! The client has a command type of the same shape. The simulator shares no
//! code with it.

/// A command line, without its line ending, as the simulator reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Command<'a> {
    /// `FUNCTION <name> <query>`: the function it names, or `None` when no
    /// name follows the keyword after a single space, which no capture
    /// shows.
    Function(Option<Function<'a>>),
    /// `XML`, and what follows the keyword: [`Argument::Absent`] when
    /// captured.
    Xml(Argument<'a>),
    /// `XMLTEXT <path>`: the path follows the keyword after a single space.
    XmlText(Argument<'a>),
    /// `TALLY`, and what follows the keyword: [`Argument::Absent`] when
    /// captured.
    Tally(Argument<'a>),
    /// `ACTS <name>`: the activator's name follows the keyword after a
    /// single space.
    Activator(Argument<'a>),
    /// `SUBSCRIBE <topic>`: the topic follows the keyword after a single
    /// space.
    Subscribe(Argument<'a>),
    /// `UNSUBSCRIBE <topic>`: the topic follows the keyword after a single
    /// space.
    Unsubscribe(Argument<'a>),
    /// `VERSION`, and what follows the keyword: [`Argument::Absent`] when
    /// captured.
    Version(Argument<'a>),
    /// `QUIT`, and what follows the keyword: [`Argument::Absent`] when
    /// captured.
    Quit(Argument<'a>),
    /// Any other line, whole: its first word is no keyword above, or it
    /// starts with whitespace, or it is empty.
    Unknown(&'a str),
}

/// What follows a command's keyword on its line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Argument<'a> {
    /// Nothing: the keyword ends the line.
    Absent,
    /// The text after the single space that ends the keyword. It may be
    /// empty, or start with more whitespace.
    Spaced(&'a str),
    /// The rest of the line when other whitespace, such as a tab, ends the
    /// keyword, that whitespace included.
    Other(&'a str),
}

/// The function a FUNCTION line names, and its query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Function<'a> {
    /// The name: the text after the keyword and a single space, up to the
    /// next space. It is never empty and never starts with whitespace. The
    /// simulator matches it exactly, case included.
    pub(super) name: &'a str,
    /// The query, undecoded: the text after the space that ends the name,
    /// or empty when the name ends the line.
    pub(super) query: &'a str,
}

impl<'a> Command<'a> {
    /// Read the command line `line`, without its line ending.
    pub(super) fn parse(line: &'a str) -> Self {
        let end = line.find(char::is_whitespace).unwrap_or(line.len());
        let (keyword, rest) = line.split_at(end);
        let argument = if rest.is_empty() {
            Argument::Absent
        } else if let Some(text) = rest.strip_prefix(' ') {
            Argument::Spaced(text)
        } else {
            Argument::Other(rest)
        };
        match keyword {
            "FUNCTION" => Self::Function(Function::named(argument)),
            "XML" => Self::Xml(argument),
            "XMLTEXT" => Self::XmlText(argument),
            "TALLY" => Self::Tally(argument),
            "ACTS" => Self::Activator(argument),
            "SUBSCRIBE" => Self::Subscribe(argument),
            "UNSUBSCRIBE" => Self::Unsubscribe(argument),
            "VERSION" => Self::Version(argument),
            "QUIT" => Self::Quit(argument),
            _ => Self::Unknown(line),
        }
    }

    /// The line's first word, which vMix names at the start of its reply:
    /// the keyword, or the first word of an unknown line after any leading
    /// whitespace, empty when it has none.
    pub(super) fn word(&self) -> &'a str {
        match *self {
            Self::Function(_) => "FUNCTION",
            Self::Xml(_) => "XML",
            Self::XmlText(_) => "XMLTEXT",
            Self::Tally(_) => "TALLY",
            Self::Activator(_) => "ACTS",
            Self::Subscribe(_) => "SUBSCRIBE",
            Self::Unsubscribe(_) => "UNSUBSCRIBE",
            Self::Version(_) => "VERSION",
            Self::Quit(_) => "QUIT",
            Self::Unknown(line) => line.split_whitespace().next().unwrap_or(""),
        }
    }
}

impl<'a> Function<'a> {
    /// The function `argument`, what follows `FUNCTION`, names: `None`
    /// unless a name follows a single space.
    fn named(argument: Argument<'a>) -> Option<Self> {
        let Argument::Spaced(text) = argument else {
            return None;
        };
        if text.is_empty() || text.starts_with(char::is_whitespace) {
            return None;
        }
        let (name, query) = text.split_once(' ').unwrap_or((text, ""));
        Some(Self { name, query })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn function<'a>(name: &'a str, query: &'a str) -> Command<'a> {
        Command::Function(Some(Function { name, query }))
    }

    #[test]
    fn a_line_is_read_as_its_first_word_and_what_follows_it() {
        use Argument::{Absent, Other, Spaced};
        for (line, command) in [
            // Captured forms.
            (
                "FUNCTION PreviewInput Input=3",
                function("PreviewInput", "Input=3"),
            ),
            (
                "FUNCTION Fade Input=2&Duration=500",
                function("Fade", "Input=2&Duration=500"),
            ),
            ("FUNCTION Cut", function("Cut", "")),
            ("XML", Command::Xml(Absent)),
            (
                "XMLTEXT vmix/inputs/input[1]/@title",
                Command::XmlText(Spaced("vmix/inputs/input[1]/@title")),
            ),
            ("TALLY", Command::Tally(Absent)),
            ("ACTS Overlay1", Command::Activator(Spaced("Overlay1"))),
            ("SUBSCRIBE TALLY", Command::Subscribe(Spaced("TALLY"))),
            ("UNSUBSCRIBE ACTS", Command::Unsubscribe(Spaced("ACTS"))),
            ("VERSION", Command::Version(Absent)),
            ("QUIT", Command::Quit(Absent)),
            ("NOTACOMMAND", Command::Unknown("NOTACOMMAND")),
            // The keyword is the whole first word, matched exactly.
            (
                "FUNCTIONPreviewInput Input=3",
                Command::Unknown("FUNCTIONPreviewInput Input=3"),
            ),
            (
                "FUNCTIONX PreviewInput Input=3",
                Command::Unknown("FUNCTIONX PreviewInput Input=3"),
            ),
            (
                "function PreviewInput Input=3",
                Command::Unknown("function PreviewInput Input=3"),
            ),
            ("NONSENSE", Command::Unknown("NONSENSE")),
            ("", Command::Unknown("")),
            (" XML", Command::Unknown(" XML")),
            (
                " FUNCTION PreviewInput Input=3",
                Command::Unknown(" FUNCTION PreviewInput Input=3"),
            ),
            // A repeated keyword is part of what follows the first.
            (
                "XMLTEXT XMLTEXT vmix/version",
                Command::XmlText(Spaced("XMLTEXT vmix/version")),
            ),
            ("ACTS ACTS Input", Command::Activator(Spaced("ACTS Input"))),
            ("FUNCTION FUNCTION Cut", function("FUNCTION", "Cut")),
            // Whatever follows a keyword is kept.
            ("TALLY x", Command::Tally(Spaced("x"))),
            ("XML extra", Command::Xml(Spaced("extra"))),
            ("VERSION ", Command::Version(Spaced(""))),
            ("QUIT\t", Command::Quit(Other("\t"))),
            ("SUBSCRIBE FOO", Command::Subscribe(Spaced("FOO"))),
            ("SUBSCRIBE  TALLY", Command::Subscribe(Spaced(" TALLY"))),
            ("UNSUBSCRIBE", Command::Unsubscribe(Absent)),
            (
                "XMLTEXT  vmix/version",
                Command::XmlText(Spaced(" vmix/version")),
            ),
            (
                "XMLTEXT\tvmix/version",
                Command::XmlText(Other("\tvmix/version")),
            ),
            ("ACTS", Command::Activator(Absent)),
            // A FUNCTION names its function a single space after the keyword.
            ("FUNCTION", Command::Function(None)),
            ("FUNCTION ", Command::Function(None)),
            (
                "FUNCTION  AddInput Value=Colour|Red",
                Command::Function(None),
            ),
            ("FUNCTION   PreviewInput Input=3", Command::Function(None)),
            ("FUNCTION\tPreviewInput Input=3", Command::Function(None)),
            ("FUNCTION \tPreviewInput Input=3", Command::Function(None)),
            // The name ends at the next space; the query is the rest, as
            // received.
            ("FUNCTION Cut ", function("Cut", "")),
            (
                "FUNCTION SetText Input=1&Value=a b",
                function("SetText", "Input=1&Value=a b"),
            ),
        ] {
            assert_eq!(Command::parse(line), command, "{line:?}");
        }
    }

    #[test]
    fn the_first_word_is_the_keyword_or_the_unknown_word() {
        for (line, word) in [
            ("FUNCTION", "FUNCTION"),
            ("FUNCTION\tPreviewInput Input=3", "FUNCTION"),
            ("XMLTEXT", "XMLTEXT"),
            ("TALLY x", "TALLY"),
            ("SUBSCRIBE FOO", "SUBSCRIBE"),
            ("QUIT ", "QUIT"),
            ("FUNCTIONX PreviewInput Input=3", "FUNCTIONX"),
            ("NOTACOMMAND \u{fffd}", "NOTACOMMAND"),
            (" XML", "XML"),
            ("\t", ""),
            ("", ""),
        ] {
            assert_eq!(Command::parse(line).word(), word, "{line:?}");
        }
    }
}
