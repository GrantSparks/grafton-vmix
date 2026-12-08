//! `grafton-vmix-sim`: the simulator of `grafton_vmix::sim` as a standalone
//! server, for trying any vMix TCP API client without a switcher.
//!
//! `grafton-vmix-sim --help` lists its flags; the `sim` module documentation
//! describes what it reproduces.

use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, Write as _},
    net::SocketAddr,
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};

use grafton_vmix::sim::{
    BareCutTiming, Direction, Exchange, FadeToBlackOnTiming, History, ObservationDelay, SimServer,
    UnconfiguredStreamingNotification, Variants,
};
use tokio::sync::mpsc;

/// The program's name in messages.
const NAME: &str = "grafton-vmix-sim";

/// The port vMix serves its TCP API on.
const DEFAULT_LISTEN: &str = "127.0.0.1:8099";

/// How often newly uncharacterised requests are looked for while no
/// exchange arrives.
const UNCHARACTERISED_POLL: Duration = Duration::from_millis(100);

const HELP: &str = "\
grafton-vmix-sim: a simulated vMix 29.0.0.47 on the vMix TCP API

Usage: grafton-vmix-sim [OPTIONS]

Serves a vMix state document and changes it as vMix 29.0.0.47 did in the
captures the simulator reproduces, with their replies, TALLY and ACTS pushes
and delays. The first line on standard output is `listening on ADDRESS`; a
line per exchange follows unless --quiet. A request the captures do not
characterise is acknowledged as vMix acknowledges an unknown function,
changes nothing, and is reported once on standard error. Stop it with Ctrl-C.

Options:
  --listen ADDR       Address to listen on [default: 127.0.0.1:8099]
  --xml PATH          State document to serve [default: the captured
                      read-only baseline: five NDI inputs and sixteen
                      virtual inputs]
  --bare-cut standard|late
                      When a bare Cut swaps Program and Preview: 20 ms or
                      50 ms after its reply [default: standard]
  --fade-to-black-on deferred|immediate
                      When FadeToBlack turns Fade to Black on: 20 ms after
                      its reply, or at once [default: deferred]
  --streaming-notification stopped|silent
                      What follows StartStreaming with no destination:
                      ACTS OK Streaming 0 after 575 ms, or nothing
                      [default: stopped]
  --started-transition-tally fade|merge|zoom
                      Show the incoming target as transitioning in the first
                      TALLY of a staged take without Duration. Repeat for multiple effects
                      [default: none]
  --observation-delay MS|next-function
                      Clients observe each change MS milliseconds after it
                      applies, or once the next FUNCTION is acknowledged
                      [default: 0]
  --quiet             Do not log exchanges
  -h, --help          Print this help
  -V, --version       Print the version

An exchange line reads: seconds since start, connection, `<-` for a command
received or `->` for bytes sent, and the bytes, escaped. An XML document is
shown by its length.
";

/// What the command line asks for.
enum Request {
    /// Serve with these options.
    Serve(Options),
    /// Print the help.
    Help,
    /// Print the version.
    Version,
}

/// How to serve.
struct Options {
    listen: SocketAddr,
    xml: Option<PathBuf>,
    variants: Variants,
    observation_delay: ObservationDelay,
    quiet: bool,
}

/// Read the flags in `arguments`, without the program name.
fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Request, String> {
    let mut options = Options {
        listen: DEFAULT_LISTEN
            .parse()
            .map_err(|error| format!("default address: {error}"))?,
        xml: None,
        variants: Variants::default(),
        observation_delay: ObservationDelay::Immediate,
        quiet: false,
    };
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        let (flag, inline) = match argument.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_owned(), Some(value.to_owned()))
            }
            _ => (argument, None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| arguments.next())
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        // A flag that takes no value must not swallow one: `--quiet=false`
        // would otherwise turn quiet on.
        let no_value = || match &inline {
            Some(_) => Err(format!("{flag} takes no value")),
            None => Ok(()),
        };
        match flag.as_str() {
            "-h" | "--help" => {
                no_value()?;
                return Ok(Request::Help);
            }
            "-V" | "--version" => {
                no_value()?;
                return Ok(Request::Version);
            }
            "--quiet" => {
                no_value()?;
                options.quiet = true;
            }
            "--listen" => {
                let address = value()?;
                options.listen = address
                    .parse()
                    .map_err(|_| format!("--listen: not an address and port: {address}"))?;
            }
            "--xml" => options.xml = Some(PathBuf::from(value()?)),
            "--bare-cut" => {
                options.variants.bare_cut = match value()?.as_str() {
                    "standard" => BareCutTiming::Standard,
                    "late" => BareCutTiming::Late,
                    other => {
                        return Err(format!(
                            "--bare-cut: expected standard or late, not {other}"
                        ));
                    }
                }
            }
            "--fade-to-black-on" => {
                options.variants.fade_to_black_on = match value()?.as_str() {
                    "deferred" => FadeToBlackOnTiming::Deferred,
                    "immediate" => FadeToBlackOnTiming::Immediate,
                    other => {
                        return Err(format!(
                            "--fade-to-black-on: expected deferred or immediate, not {other}"
                        ));
                    }
                }
            }
            "--streaming-notification" => {
                options.variants.unconfigured_streaming = match value()?.as_str() {
                    "stopped" => UnconfiguredStreamingNotification::StoppedAfterDelay,
                    "silent" => UnconfiguredStreamingNotification::Silent,
                    other => {
                        return Err(format!(
                            "--streaming-notification: expected stopped or silent, not {other}"
                        ));
                    }
                }
            }
            "--started-transition-tally" => {
                let tallies = &mut options.variants.started_transition_tallies;
                match value()?.as_str() {
                    "fade" => tallies.fade = true,
                    "merge" => tallies.merge = true,
                    "zoom" => tallies.zoom = true,
                    other => {
                        return Err(format!(
                            "--started-transition-tally: expected fade, merge or zoom, not {other}"
                        ));
                    }
                }
            }
            "--observation-delay" => {
                let delay = value()?;
                options.observation_delay = match delay.as_str() {
                    "next-function" => ObservationDelay::AfterNextFunction,
                    "0" => ObservationDelay::Immediate,
                    milliseconds => milliseconds
                        .parse()
                        .map(|milliseconds| ObservationDelay::After(Duration::from_millis(milliseconds)))
                        .map_err(|_| {
                            format!(
                                "--observation-delay: expected milliseconds or next-function, not {delay}"
                            )
                        })?,
                };
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Request::Serve(options))
}

/// One logged exchange: seconds since start, connection, direction and the
/// escaped bytes, with an XML document shown by its length.
fn describe(row: &Exchange) -> String {
    let arrow = match row.direction {
        Direction::Received => "<-",
        Direction::Sent => "->",
    };
    let bytes = row.bytes.as_slice();
    let text = match xml_header(bytes) {
        Some((header, length)) => {
            format!("{}<{length} bytes of XML>", header.escape_ascii())
        }
        None => bytes.escape_ascii().to_string(),
    };
    format!(
        "{:>12.6} #{} {arrow} {text}",
        row.elapsed.as_secs_f64(),
        row.connection
    )
}

/// The header line and body length of an `XML` reply.
fn xml_header(bytes: &[u8]) -> Option<(&[u8], usize)> {
    let end = bytes.windows(2).position(|pair| pair == b"\r\n")? + 2;
    let header = &bytes[..end];
    let length = std::str::from_utf8(header.strip_prefix(b"XML ")?)
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some((header, length))
}

/// Serve until the process is stopped; return why it could not start.
async fn serve(options: Options) -> Result<(), String> {
    let mut builder = SimServer::builder()
        .bind(options.listen)
        .variants(options.variants)
        .history(History::None);
    if let Some(path) = &options.xml {
        let xml = fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        builder = builder.xml(xml);
    }
    let (rows, mut exchanges) = mpsc::unbounded_channel();
    if !options.quiet {
        builder = builder.on_exchange(move |row| {
            let _ = rows.send(row.clone());
        });
    }
    let sim = builder
        .start()
        .await
        .map_err(|error| match (&error, &options.xml) {
            (grafton_vmix::sim::StartError::Document(_), Some(path)) => {
                format!("{}: {error}", path.display())
            }
            (grafton_vmix::sim::StartError::Listen(_), _) => {
                format!("cannot listen on {}: {error}", options.listen)
            }
            _ => error.to_string(),
        })?;
    sim.set_observation_delay(options.observation_delay).await;
    // Write errors, such as a closed pipe, stop nothing: the server goes on.
    let _ = writeln!(io::stdout(), "listening on {}", sim.local_addr());
    let mut reported = BTreeSet::new();
    let mut poll = tokio::time::interval(UNCHARACTERISED_POLL);
    loop {
        tokio::select! {
            row = exchanges.recv(), if !options.quiet => {
                if let Some(row) = row {
                    let _ = writeln!(io::stdout(), "{}", describe(&row));
                }
            }
            _ = poll.tick() => {}
        }
        for request in sim.uncharacterised().await {
            if !reported.contains(&request) {
                let _ = writeln!(io::stderr(), "uncharacterised: {request}");
                reported.insert(request);
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match parse(env::args().skip(1)) {
        Ok(Request::Help) => {
            let _ = write!(io::stdout(), "{HELP}");
            ExitCode::SUCCESS
        }
        Ok(Request::Version) => {
            let _ = writeln!(
                io::stdout(),
                "{NAME} {} (vMix 29.0.0.47)",
                env!("CARGO_PKG_VERSION")
            );
            ExitCode::SUCCESS
        }
        Ok(Request::Serve(options)) => match serve(options).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                let _ = writeln!(io::stderr(), "{NAME}: {message}");
                ExitCode::FAILURE
            }
        },
        Err(message) => {
            let _ = writeln!(io::stderr(), "{NAME}: {message}\nTry '{NAME} --help'.");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Request, parse};

    #[test]
    fn started_transition_tallies_are_selected_independently() {
        for (arguments, expected) in [
            (&[][..], [false, false, false]),
            (
                &["--started-transition-tally", "fade"][..],
                [true, false, false],
            ),
            (
                &["--started-transition-tally=merge"][..],
                [false, true, false],
            ),
            (
                &["--started-transition-tally", "zoom"][..],
                [false, false, true],
            ),
            (
                &[
                    "--started-transition-tally",
                    "zoom",
                    "--started-transition-tally=fade",
                    "--started-transition-tally=zoom",
                ][..],
                [true, false, true],
            ),
        ] {
            let request = parse(arguments.iter().copied().map(str::to_owned)).expect("valid flags");
            let Request::Serve(options) = request else {
                panic!("expected server options for {arguments:?}");
            };
            let tallies = options.variants.started_transition_tallies;
            assert_eq!([tallies.fade, tallies.merge, tallies.zoom], expected);
        }
    }
}
