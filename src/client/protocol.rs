//! Command lines, which reply line answers which command, and which lines
//! are pushes.
//!
//! vMix answers a command with one line that repeats the command's keyword,
//! or with a header line and a length-prefixed body. Once subscribed it also
//! sends `TALLY OK` and `ACTS OK` lines that no command asked for.

use crate::activator::Activator;
use crate::function::Function;
use crate::tally::Tally;

use super::Subscription;

/// A command for vMix, with its arguments. It gives the line written and
/// decides the lines that answer it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Command {
    Function(Function),
    Xml,
    /// `XMLTEXT` with its path.
    XmlText(String),
    Tally,
    Version,
    /// `ACTS` with the activator's name.
    Activator(String),
    Subscribe(Subscription),
    Unsubscribe(Subscription),
}

impl Command {
    /// The keyword that starts the command and that vMix repeats at the
    /// start of its reply.
    fn keyword(&self) -> &'static str {
        match self {
            Self::Function(_) => "FUNCTION",
            Self::Xml => "XML",
            Self::XmlText(_) => "XMLTEXT",
            Self::Tally => "TALLY",
            Self::Version => "VERSION",
            Self::Activator(_) => "ACTS",
            Self::Subscribe(_) => "SUBSCRIBE",
            Self::Unsubscribe(_) => "UNSUBSCRIBE",
        }
    }

    /// The line to write, with its CRLF.
    pub(super) fn line(&self) -> String {
        let keyword = self.keyword();
        match self {
            Self::Function(function) => function.line(),
            Self::XmlText(argument) | Self::Activator(argument) => {
                format!("{keyword} {argument}\r\n")
            }
            Self::Subscribe(subscription) | Self::Unsubscribe(subscription) => {
                format!("{keyword} {}\r\n", topic(*subscription))
            }
            Self::Xml | Self::Tally | Self::Version => format!("{keyword}\r\n"),
        }
    }
}

/// The argument of `SUBSCRIBE` and `UNSUBSCRIBE` for a subscription.
fn topic(subscription: Subscription) -> &'static str {
    match subscription {
        Subscription::Tally => "TALLY",
        Subscription::Activators => "ACTS",
    }
}

/// How a line read while a command is pending is to be taken.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reading<'a> {
    /// The command's reply, with the text after its `OK`.
    Reply(&'a str),
    /// vMix refused the command, with its message.
    Rejected(&'a str),
    /// The header of a length-prefixed reply: this many bytes follow.
    Body(usize),
    /// A push that is not this command's reply.
    Push(Push<'a>),
    /// Neither this command's reply nor a push.
    Unexpected,
}

/// A pushed line, before its fields are validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Push<'a> {
    /// The digits after `TALLY OK`.
    Tally(&'a str),
    /// The fields after `ACTS OK`.
    Activator(&'a str),
}

/// A validated push: what [`Push::payload`] reads from a pushed line.
#[derive(Debug)]
pub(super) enum Pushed {
    /// The tally of a `TALLY OK` push.
    Tally(Tally),
    /// The activator change of an `ACTS OK` push.
    Activator(Activator),
}

impl Pushed {
    /// The subscription that brings this push.
    pub(super) fn subscription(&self) -> Subscription {
        match self {
            Self::Tally(_) => Subscription::Tally,
            Self::Activator(_) => Subscription::Activators,
        }
    }
}

impl Push<'_> {
    /// What this push reports, or `None` when its fields are malformed.
    pub(super) fn payload(self) -> Option<Pushed> {
        match self {
            Self::Tally(digits) => Tally::parse(digits).ok().map(Pushed::Tally),
            Self::Activator(fields) => Activator::parse(fields).ok().map(Pushed::Activator),
        }
    }
}

/// The text after `prefix` when `line` is `prefix` alone, or `prefix`, a
/// space and the text.
pub(super) fn after<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(prefix)?;
    if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix(' ')
    }
}

/// The push a line carries, if it has the shape of one.
pub(super) fn push(line: &str) -> Option<Push<'_>> {
    if let Some(digits) = after(line, "TALLY OK") {
        return Some(Push::Tally(digits));
    }
    after(line, "ACTS OK").map(Push::Activator)
}

/// A body length written as decimal digits only.
fn length(text: &str) -> Option<usize> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// How `line` is to be taken while `command` is pending.
///
/// A `TALLY OK` line is the reply to a pending `TALLY` and a push otherwise.
/// An `ACTS OK` line is the reply to a pending `ACTS` only when it names the
/// activator asked for (ignoring ASCII case); a change of another activator
/// is a push.
pub(super) fn read<'a>(command: &Command, line: &'a str) -> Reading<'a> {
    let rest = after(line, command.keyword());
    let reply = rest.and_then(|rest| match command {
        Command::Xml => length(rest).map(Reading::Body),
        Command::XmlText(_) => after(rest, "OK")
            .map(Reading::Reply)
            .or_else(|| length(rest).map(Reading::Body)),
        Command::Activator(name) => after(rest, "OK")
            .filter(|fields| {
                fields
                    .split(' ')
                    .next()
                    .is_some_and(|named| named.eq_ignore_ascii_case(name))
            })
            .map(Reading::Reply),
        Command::Subscribe(subscription) | Command::Unsubscribe(subscription) => after(rest, "OK")
            .and_then(|rest| after(rest, topic(*subscription)))
            .map(Reading::Reply),
        Command::Function(_) | Command::Tally | Command::Version => {
            after(rest, "OK").map(Reading::Reply)
        }
    });
    if let Some(reply) = reply {
        return reply;
    }
    let refusal = rest
        .and_then(|rest| after(rest, "ER"))
        .or_else(|| after(line, "ER"));
    if let Some(message) = refusal {
        return Reading::Rejected(message);
    }
    push(line).map_or(Reading::Unexpected, Reading::Push)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> [Command; 8] {
        [
            Command::Function(Function::cut()),
            Command::Xml,
            Command::XmlText("vmix/version".to_owned()),
            Command::Tally,
            Command::Version,
            Command::Activator("Input".to_owned()),
            Command::Subscribe(Subscription::Tally),
            Command::Unsubscribe(Subscription::Activators),
        ]
    }

    #[test]
    fn commands_write_their_keyword_and_arguments() {
        let lines: Vec<String> = all().iter().map(Command::line).collect();
        assert_eq!(
            lines,
            [
                "FUNCTION Cut\r\n",
                "XML\r\n",
                "XMLTEXT vmix/version\r\n",
                "TALLY\r\n",
                "VERSION\r\n",
                "ACTS Input\r\n",
                "SUBSCRIBE TALLY\r\n",
                "UNSUBSCRIBE ACTS\r\n",
            ]
        );
        assert_eq!(
            Command::Function(Function::cut_direct(3)).line(),
            "FUNCTION CutDirect Input=3\r\n"
        );
    }

    #[test]
    fn after_needs_the_whole_prefix_and_one_space() {
        assert_eq!(after("FUNCTION OK", "FUNCTION OK"), Some(""));
        assert_eq!(
            after("FUNCTION OK Completed", "FUNCTION OK"),
            Some("Completed")
        );
        assert_eq!(after("FUNCTION OK  two", "FUNCTION OK"), Some(" two"));
        assert_eq!(after("FUNCTION OKAY", "FUNCTION OK"), None);
        assert_eq!(after("FUNCTION", "FUNCTION OK"), None);
    }

    #[test]
    fn function_replies() {
        let function = Command::Function(Function::cut());
        let read = |line| read(&function, line);
        assert_eq!(read("FUNCTION OK Completed"), Reading::Reply("Completed"));
        assert_eq!(read("FUNCTION OK"), Reading::Reply(""));
        assert_eq!(
            read("FUNCTION ER Invalid Parameters."),
            Reading::Rejected("Invalid Parameters.")
        );
        assert_eq!(read("FUNCTION ER"), Reading::Rejected(""));
        assert_eq!(read("ER Bad input"), Reading::Rejected("Bad input"));
        assert_eq!(read("XML ER Broken"), Reading::Unexpected);
        assert_eq!(read("VERSION OK 29.0.0.47"), Reading::Unexpected);
        assert_eq!(read("FUNCTION OKAY"), Reading::Unexpected);
    }

    #[test]
    fn length_prefixed_replies() {
        let xml_text = Command::XmlText("vmix/inputs/input[1]/@title".to_owned());
        assert_eq!(read(&Command::Xml, "XML 1234"), Reading::Body(1234));
        assert_eq!(read(&Command::Xml, "XML 0"), Reading::Body(0));
        assert_eq!(
            read(&Command::Xml, "XML ER Busy"),
            Reading::Rejected("Busy")
        );
        for line in ["XML", "XML ", "XML +5", "XML 5 ", "XML -1", "XML 1x"] {
            assert_eq!(read(&Command::Xml, line), Reading::Unexpected, "{line:?}");
        }
        assert_eq!(read(&xml_text, "XMLTEXT 12"), Reading::Body(12));
        assert_eq!(
            read(&xml_text, "XMLTEXT OK NDI Camera1 (Chan 1)"),
            Reading::Reply("NDI Camera1 (Chan 1)")
        );
        assert_eq!(read(&xml_text, "XMLTEXT OK 12"), Reading::Reply("12"));
        assert_eq!(read(&xml_text, "XMLTEXT OK"), Reading::Reply(""));
        assert_eq!(
            read(&xml_text, "XMLTEXT ER XML Entry Not Found"),
            Reading::Rejected("XML Entry Not Found")
        );
    }

    #[test]
    fn a_pending_tally_takes_the_first_tally_line() {
        assert_eq!(
            read(&Command::Tally, "TALLY OK 0120"),
            Reading::Reply("0120")
        );
        assert_eq!(read(&Command::Tally, "TALLY OK"), Reading::Reply(""));
        assert_eq!(
            read(&Command::Tally, "TALLY ER Busy"),
            Reading::Rejected("Busy")
        );
        assert_eq!(
            read(&Command::Tally, "ACTS OK Input 4 1"),
            Reading::Push(Push::Activator("Input 4 1"))
        );
    }

    #[test]
    fn a_pending_activator_takes_only_a_line_that_names_it() {
        let input = Command::Activator("Input".to_owned());
        assert_eq!(
            read(&input, "ACTS OK Input 4 1"),
            Reading::Reply("Input 4 1")
        );
        assert_eq!(
            read(&input, "ACTS OK input 4 1"),
            Reading::Reply("input 4 1")
        );
        assert_eq!(
            read(&input, "ACTS ER No Input"),
            Reading::Rejected("No Input")
        );
        for push in ["InputPreview 3 1", "Inputs 1 1", ""] {
            let line = format!("ACTS OK {push}");
            let line = line.trim_end();
            assert_eq!(
                read(&input, line),
                Reading::Push(Push::Activator(push.trim_end())),
                "{line:?}"
            );
        }
        assert_eq!(
            read(&input, "TALLY OK 12"),
            Reading::Push(Push::Tally("12"))
        );
    }

    #[test]
    fn pushes_are_recognised_while_any_other_command_is_pending() {
        for command in all() {
            if command != Command::Tally {
                assert_eq!(
                    read(&command, "TALLY OK 012"),
                    Reading::Push(Push::Tally("012")),
                    "{command:?}"
                );
            }
            assert_eq!(
                read(&command, "ACTS OK FadeToBlack 1"),
                Reading::Push(Push::Activator("FadeToBlack 1")),
                "{command:?}"
            );
            assert_eq!(
                read(&command, "ER oops"),
                Reading::Rejected("oops"),
                "{command:?}"
            );
            assert_eq!(read(&command, ""), Reading::Unexpected, "{command:?}");
            assert_eq!(
                read(&command, "QUIT OK Bye"),
                Reading::Unexpected,
                "{command:?}"
            );
        }
    }

    #[test]
    fn version_and_subscription_replies() {
        assert_eq!(
            read(&Command::Version, "VERSION OK 29.0.0.47"),
            Reading::Reply("29.0.0.47")
        );
        assert_eq!(
            read(
                &Command::Subscribe(Subscription::Tally),
                "SUBSCRIBE OK TALLY Subscribed"
            ),
            Reading::Reply("Subscribed")
        );
        assert_eq!(
            read(
                &Command::Subscribe(Subscription::Tally),
                "SUBSCRIBE OK ACTS Subscribed"
            ),
            Reading::Unexpected
        );
        assert_eq!(
            read(
                &Command::Subscribe(Subscription::Activators),
                "SUBSCRIBE ER Nope"
            ),
            Reading::Rejected("Nope")
        );
        assert_eq!(
            read(
                &Command::Unsubscribe(Subscription::Activators),
                "UNSUBSCRIBE OK ACTS Unsubscribed"
            ),
            Reading::Reply("Unsubscribed")
        );
        assert_eq!(
            read(
                &Command::Unsubscribe(Subscription::Tally),
                "SUBSCRIBE OK TALLY Subscribed"
            ),
            Reading::Unexpected
        );
    }

    #[test]
    fn push_events_validate_their_fields() {
        assert!(matches!(
            Push::Tally("0120").payload(),
            Some(Pushed::Tally(tally)) if tally.as_str() == "0120"
        ));
        assert!(matches!(
            Push::Activator("Input 4 1").payload(),
            Some(Pushed::Activator(activator)) if activator.input() == Some(4)
        ));
        assert!(Push::Tally("01x").payload().is_none());
        assert!(Push::Activator("Input").payload().is_none());
        assert_eq!(
            Push::Tally("0120")
                .payload()
                .map(|pushed| pushed.subscription()),
            Some(Subscription::Tally)
        );
        assert_eq!(
            Push::Activator("Input 4 1")
                .payload()
                .map(|pushed| pushed.subscription()),
            Some(Subscription::Activators)
        );
        assert_eq!(push("TALLY OKAY"), None);
        assert_eq!(push("ACTS OK"), Some(Push::Activator("")));
    }
}
