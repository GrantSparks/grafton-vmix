//! Command lines, which reply line answers which command, and which lines
//! are pushes.
//!
//! vMix answers a command with one line that repeats the command's keyword,
//! or with a header line and a length-prefixed body. Once subscribed it also
//! sends `TALLY OK` and `ACTS OK` lines that no command asked for.
//!
//! The reply to `TALLY`, and to `ACTS` for an activator, has the shape of a
//! push. On a connection not subscribed to the push's topic the line can only
//! be the reply. On one that is, the two cannot be told apart, so the line is
//! read as [`Reading::Ambiguous`]: a push, delivered as one, that may also be
//! the reply. [`Topics`] holds which topics may push on a connection.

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

    /// The topic whose pushes have the shape of this command's reply, if
    /// any.
    fn pushed_as(&self) -> Option<Subscription> {
        match self {
            Self::Tally => Some(Subscription::Tally),
            Self::Activator(_) => Some(Subscription::Activators),
            Self::Function(_)
            | Self::Xml
            | Self::XmlText(_)
            | Self::Version
            | Self::Subscribe(_)
            | Self::Unsubscribe(_) => None,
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

/// The topics that may push on one connection. A new connection starts with
/// none.
///
/// A topic is added once a `SUBSCRIBE` of it has been written, and removed
/// only when vMix acknowledges an `UNSUBSCRIBE` of it with
/// `UNSUBSCRIBE OK <topic>`. A refused `SUBSCRIBE` leaves it added: the
/// refusal does not show that none of its pushes will come, and an earlier
/// `SUBSCRIBE` of the topic on the same connection may still be in force. A
/// refused or unanswered `UNSUBSCRIBE` leaves it added too. So a topic counts
/// as subscribed whenever a push of it could arrive: erring that way delivers
/// a reply as a push as well, where erring the other way would lose a push.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Topics {
    tally: bool,
    activators: bool,
}

impl Topics {
    /// Whether pushes of `subscription` may arrive.
    pub(super) fn contains(self, subscription: Subscription) -> bool {
        match subscription {
            Subscription::Tally => self.tally,
            Subscription::Activators => self.activators,
        }
    }

    /// Take account of `command`, whose line has just been written in full:
    /// a `SUBSCRIBE` adds its topic.
    pub(super) fn wrote(&mut self, command: &Command) {
        if let Command::Subscribe(subscription) = command {
            *self.slot(*subscription) = true;
        }
    }

    /// Take account of the reply that acknowledged `command`: an
    /// `UNSUBSCRIBE` removes its topic.
    pub(super) fn acknowledged(&mut self, command: &Command) {
        if let Command::Unsubscribe(subscription) = command {
            *self.slot(*subscription) = false;
        }
    }

    fn slot(&mut self, subscription: Subscription) -> &mut bool {
        match subscription {
            Subscription::Tally => &mut self.tally,
            Subscription::Activators => &mut self.activators,
        }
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
    /// A push with the shape of this command's reply, read on a connection
    /// subscribed to its topic. It is delivered as a push, and it may also be
    /// the reply: the two cannot be told apart. Its text is the text the
    /// reply would have.
    Ambiguous(Push<'a>),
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

impl<'a> Push<'a> {
    /// What this push reports, or `None` when its fields are malformed.
    pub(super) fn payload(self) -> Option<Pushed> {
        match self {
            Self::Tally(digits) => Tally::parse(digits).ok().map(Pushed::Tally),
            Self::Activator(fields) => Activator::parse(fields).ok().map(Pushed::Activator),
        }
    }

    /// The text after `TALLY OK` or `ACTS OK`: also the text of a reply of
    /// this shape.
    pub(super) fn text(self) -> &'a str {
        match self {
            Self::Tally(text) | Self::Activator(text) => text,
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

/// How `line` is to be taken while `command` is pending, on a connection
/// where pushes of `topics` may arrive.
///
/// A `TALLY OK` line has the shape of the reply to a pending `TALLY`, and is
/// a push otherwise. An `ACTS OK` line has the shape of the reply to a
/// pending `ACTS` only when it names the activator asked for (ignoring ASCII
/// case); a change of another activator is a push. A line of the reply's
/// shape is the reply when its topic is not in `topics`, and
/// [`Reading::Ambiguous`] when it is.
pub(super) fn read<'a>(command: &Command, topics: Topics, line: &'a str) -> Reading<'a> {
    let subscribed = command
        .pushed_as()
        .is_some_and(|subscription| topics.contains(subscription));
    let shaped = |push: Push<'a>| {
        if subscribed {
            Reading::Ambiguous(push)
        } else {
            Reading::Reply(push.text())
        }
    };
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
            .map(|fields| shaped(Push::Activator(fields))),
        Command::Tally => after(rest, "OK").map(|digits| shaped(Push::Tally(digits))),
        Command::Subscribe(subscription) | Command::Unsubscribe(subscription) => after(rest, "OK")
            .and_then(|rest| after(rest, topic(*subscription)))
            .map(Reading::Reply),
        Command::Function(_) | Command::Version => after(rest, "OK").map(Reading::Reply),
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

    /// Every topic state a connection can be in.
    const EVERY_TOPICS: [Topics; 4] = [
        Topics {
            tally: false,
            activators: false,
        },
        Topics {
            tally: true,
            activators: false,
        },
        Topics {
            tally: false,
            activators: true,
        },
        Topics {
            tally: true,
            activators: true,
        },
    ];

    /// How `command` reads `line`, checked to be the same in every topic
    /// state.
    fn read_any<'a>(command: &Command, line: &'a str) -> Reading<'a> {
        let reading = read(command, Topics::default(), line);
        for topics in EVERY_TOPICS {
            assert_eq!(
                read(command, topics, line),
                reading,
                "{command:?} {topics:?} {line:?}"
            );
        }
        reading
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
    fn topics_follow_written_subscribes_and_acknowledged_unsubscribes() {
        let mut topics = Topics::default();
        let tally = Subscription::Tally;
        let activators = Subscription::Activators;
        assert!(!topics.contains(tally) && !topics.contains(activators));
        // Only a SUBSCRIBE adds a topic when written.
        for command in all() {
            if !matches!(command, Command::Subscribe(_)) {
                topics.wrote(&command);
            }
        }
        assert_eq!(topics, Topics::default());
        topics.wrote(&Command::Subscribe(tally));
        assert!(topics.contains(tally) && !topics.contains(activators));
        topics.wrote(&Command::Subscribe(activators));
        assert!(topics.contains(tally) && topics.contains(activators));
        // A SUBSCRIBE's own answer changes nothing: a refusal is never
        // acknowledged, and its topic stays added.
        topics.acknowledged(&Command::Subscribe(tally));
        assert!(topics.contains(tally));
        // An UNSUBSCRIBE removes its topic once acknowledged, not when
        // written: until vMix answers, pushes may still come.
        topics.wrote(&Command::Unsubscribe(tally));
        assert!(topics.contains(tally));
        topics.acknowledged(&Command::Unsubscribe(tally));
        assert!(!topics.contains(tally) && topics.contains(activators));
        // Acknowledging any other command changes nothing.
        for command in all() {
            if !matches!(command, Command::Unsubscribe(_)) {
                topics.acknowledged(&command);
            }
        }
        assert!(!topics.contains(tally) && topics.contains(activators));
        topics.acknowledged(&Command::Unsubscribe(activators));
        assert_eq!(topics, Topics::default());
    }

    /// A representative line, and how each command reads it.
    struct Row {
        line: &'static str,
        /// The command whose answer has this line's shape, with how it reads
        /// the line on a connection subscribed to nothing.
        answers: Option<(Command, Reading<'static>)>,
        /// The topic whose pushes have this line's shape, with how the
        /// command it answers reads it on a connection subscribed to that
        /// topic.
        pushed: Option<(Subscription, Reading<'static>)>,
        /// How every other command reads it, on any connection.
        otherwise: Reading<'static>,
    }

    #[test]
    fn every_command_reads_every_line_by_topic_state() {
        let tally = Push::Tally("0120");
        let program = Push::Activator("Input 4 1");
        let lower = Push::Activator("input 4 0");
        let input = || Command::Activator("Input".to_owned());
        let rows = [
            Row {
                line: "FUNCTION OK Completed",
                answers: Some((
                    Command::Function(Function::cut()),
                    Reading::Reply("Completed"),
                )),
                pushed: None,
                otherwise: Reading::Unexpected,
            },
            Row {
                line: "XML 12",
                answers: Some((Command::Xml, Reading::Body(12))),
                pushed: None,
                otherwise: Reading::Unexpected,
            },
            Row {
                line: "XMLTEXT OK 29.0.0.47",
                answers: Some((
                    Command::XmlText("vmix/version".to_owned()),
                    Reading::Reply("29.0.0.47"),
                )),
                pushed: None,
                otherwise: Reading::Unexpected,
            },
            Row {
                line: "TALLY OK 0120",
                answers: Some((Command::Tally, Reading::Reply("0120"))),
                pushed: Some((Subscription::Tally, Reading::Ambiguous(tally))),
                otherwise: Reading::Push(tally),
            },
            Row {
                line: "VERSION OK 29.0.0.47",
                answers: Some((Command::Version, Reading::Reply("29.0.0.47"))),
                pushed: None,
                otherwise: Reading::Unexpected,
            },
            Row {
                line: "ACTS OK Input 4 1",
                answers: Some((input(), Reading::Reply("Input 4 1"))),
                pushed: Some((Subscription::Activators, Reading::Ambiguous(program))),
                otherwise: Reading::Push(program),
            },
            Row {
                line: "ACTS OK input 4 0",
                answers: Some((input(), Reading::Reply("input 4 0"))),
                pushed: Some((Subscription::Activators, Reading::Ambiguous(lower))),
                otherwise: Reading::Push(lower),
            },
            Row {
                line: "ACTS OK InputPreview 3 1",
                answers: None,
                pushed: None,
                otherwise: Reading::Push(Push::Activator("InputPreview 3 1")),
            },
            Row {
                line: "SUBSCRIBE OK TALLY Subscribed",
                answers: Some((
                    Command::Subscribe(Subscription::Tally),
                    Reading::Reply("Subscribed"),
                )),
                pushed: None,
                otherwise: Reading::Unexpected,
            },
            Row {
                line: "UNSUBSCRIBE OK ACTS Unsubscribed",
                answers: Some((
                    Command::Unsubscribe(Subscription::Activators),
                    Reading::Reply("Unsubscribed"),
                )),
                pushed: None,
                otherwise: Reading::Unexpected,
            },
            Row {
                line: "TALLY ER Busy",
                answers: Some((Command::Tally, Reading::Rejected("Busy"))),
                pushed: None,
                otherwise: Reading::Unexpected,
            },
            Row {
                line: "ACTS ER No Input",
                answers: Some((input(), Reading::Rejected("No Input"))),
                pushed: None,
                otherwise: Reading::Unexpected,
            },
            Row {
                line: "ER oops",
                answers: None,
                pushed: None,
                otherwise: Reading::Rejected("oops"),
            },
            Row {
                line: "QUIT OK Bye",
                answers: None,
                pushed: None,
                otherwise: Reading::Unexpected,
            },
            Row {
                line: "",
                answers: None,
                pushed: None,
                otherwise: Reading::Unexpected,
            },
        ];
        for row in &rows {
            for command in all() {
                for topics in EVERY_TOPICS {
                    let expected = match (&row.answers, &row.pushed) {
                        (Some((answered, _)), Some((topic, subscribed)))
                            if *answered == command && topics.contains(*topic) =>
                        {
                            subscribed
                        }
                        (Some((answered, unsubscribed)), _) if *answered == command => unsubscribed,
                        _ => &row.otherwise,
                    };
                    assert_eq!(
                        read(&command, topics, row.line),
                        *expected,
                        "{command:?} {topics:?} {:?}",
                        row.line
                    );
                }
            }
        }
    }

    #[test]
    fn function_replies() {
        let function = Command::Function(Function::cut());
        let read = |line| read_any(&function, line);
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
        assert_eq!(read_any(&Command::Xml, "XML 1234"), Reading::Body(1234));
        assert_eq!(read_any(&Command::Xml, "XML 0"), Reading::Body(0));
        assert_eq!(
            read_any(&Command::Xml, "XML ER Busy"),
            Reading::Rejected("Busy")
        );
        for line in ["XML", "XML ", "XML +5", "XML 5 ", "XML -1", "XML 1x"] {
            assert_eq!(
                read_any(&Command::Xml, line),
                Reading::Unexpected,
                "{line:?}"
            );
        }
        assert_eq!(read_any(&xml_text, "XMLTEXT 12"), Reading::Body(12));
        assert_eq!(
            read_any(&xml_text, "XMLTEXT OK NDI Camera1 (Chan 1)"),
            Reading::Reply("NDI Camera1 (Chan 1)")
        );
        assert_eq!(read_any(&xml_text, "XMLTEXT OK 12"), Reading::Reply("12"));
        assert_eq!(read_any(&xml_text, "XMLTEXT OK"), Reading::Reply(""));
        assert_eq!(
            read_any(&xml_text, "XMLTEXT ER XML Entry Not Found"),
            Reading::Rejected("XML Entry Not Found")
        );
    }

    #[test]
    fn a_tally_line_is_the_reply_only_while_tally_is_not_subscribed() {
        for topics in EVERY_TOPICS {
            let read = |line| read(&Command::Tally, topics, line);
            let shaped = |digits| {
                if topics.contains(Subscription::Tally) {
                    Reading::Ambiguous(Push::Tally(digits))
                } else {
                    Reading::Reply(digits)
                }
            };
            assert_eq!(read("TALLY OK 0120"), shaped("0120"), "{topics:?}");
            assert_eq!(read("TALLY OK"), shaped(""), "{topics:?}");
            assert_eq!(read("TALLY ER Busy"), Reading::Rejected("Busy"));
            assert_eq!(read("TALLY OKAY"), Reading::Unexpected);
            assert_eq!(
                read("ACTS OK Input 4 1"),
                Reading::Push(Push::Activator("Input 4 1"))
            );
        }
    }

    #[test]
    fn an_activator_line_names_its_activator_and_is_the_reply_only_while_unsubscribed() {
        let input = Command::Activator("Input".to_owned());
        for topics in EVERY_TOPICS {
            let read = |line| read(&input, topics, line);
            let shaped = |fields| {
                if topics.contains(Subscription::Activators) {
                    Reading::Ambiguous(Push::Activator(fields))
                } else {
                    Reading::Reply(fields)
                }
            };
            assert_eq!(read("ACTS OK Input 4 1"), shaped("Input 4 1"), "{topics:?}");
            assert_eq!(read("ACTS OK input 4 1"), shaped("input 4 1"), "{topics:?}");
            assert_eq!(read("ACTS OK Input"), shaped("Input"), "{topics:?}");
            assert_eq!(read("ACTS ER No Input"), Reading::Rejected("No Input"));
            assert_eq!(read("TALLY OK 12"), Reading::Push(Push::Tally("12")));
            // A change of another activator is a push.
            for (line, fields) in [
                ("ACTS OK InputPreview 3 1", "InputPreview 3 1"),
                ("ACTS OK Inputs 1 1", "Inputs 1 1"),
                ("ACTS OK", ""),
            ] {
                assert_eq!(
                    read(line),
                    Reading::Push(Push::Activator(fields)),
                    "{line:?} {topics:?}"
                );
            }
        }
    }

    #[test]
    fn pushes_are_recognised_while_any_other_command_is_pending() {
        for command in all() {
            for topics in EVERY_TOPICS {
                if command != Command::Tally {
                    assert_eq!(
                        read(&command, topics, "TALLY OK 012"),
                        Reading::Push(Push::Tally("012")),
                        "{command:?} {topics:?}"
                    );
                }
                assert_eq!(
                    read(&command, topics, "ACTS OK FadeToBlack 1"),
                    Reading::Push(Push::Activator("FadeToBlack 1")),
                    "{command:?} {topics:?}"
                );
            }
            assert_eq!(read_any(&command, "ER oops"), Reading::Rejected("oops"));
            assert_eq!(read_any(&command, ""), Reading::Unexpected);
            assert_eq!(read_any(&command, "QUIT OK Bye"), Reading::Unexpected);
        }
    }

    #[test]
    fn version_and_subscription_replies() {
        assert_eq!(
            read_any(&Command::Version, "VERSION OK 29.0.0.47"),
            Reading::Reply("29.0.0.47")
        );
        assert_eq!(
            read_any(
                &Command::Subscribe(Subscription::Tally),
                "SUBSCRIBE OK TALLY Subscribed"
            ),
            Reading::Reply("Subscribed")
        );
        assert_eq!(
            read_any(
                &Command::Subscribe(Subscription::Tally),
                "SUBSCRIBE OK ACTS Subscribed"
            ),
            Reading::Unexpected
        );
        assert_eq!(
            read_any(
                &Command::Subscribe(Subscription::Activators),
                "SUBSCRIBE ER Nope"
            ),
            Reading::Rejected("Nope")
        );
        assert_eq!(
            read_any(
                &Command::Unsubscribe(Subscription::Activators),
                "UNSUBSCRIBE OK ACTS Unsubscribed"
            ),
            Reading::Reply("Unsubscribed")
        );
        assert_eq!(
            read_any(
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
