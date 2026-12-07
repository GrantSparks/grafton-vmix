//! The `grafton-vmix-sim` binary: its flags, its listening line, its
//! exchange log and the simulator it serves.
// The whole crate is test code, so helpers may unwrap like the tests.
#![cfg(test)]

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    process::{Child, Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const BINARY: &str = env!("CARGO_BIN_EXE_grafton-vmix-sim");

/// How long any one read may take before the test fails.
const DEADLINE: Duration = Duration::from_secs(10);

/// A running binary, killed when dropped, with its output read line by line
/// on their own threads.
struct Server {
    child: Child,
    stdout: mpsc::Receiver<String>,
    stderr: mpsc::Receiver<String>,
    address: SocketAddr,
}

impl Server {
    fn start(arguments: &[&str]) -> Self {
        let mut child = Command::new(BINARY)
            .args(arguments)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("binary starts");
        let stdout = lines(child.stdout.take().expect("piped stdout"));
        let stderr = lines(child.stderr.take().expect("piped stderr"));
        let first = stdout.recv_timeout(DEADLINE).expect("first line");
        let address = first
            .strip_prefix("listening on ")
            .expect("the first line names the address")
            .parse()
            .expect("an address");
        Self {
            child,
            stdout,
            stderr,
            address,
        }
    }

    fn connect(&self) -> BufReader<TcpStream> {
        let stream = TcpStream::connect(self.address).expect("connection");
        stream.set_read_timeout(Some(DEADLINE)).expect("timeout");
        BufReader::new(stream)
    }

    fn stdout_line(&self) -> String {
        self.stdout.recv_timeout(DEADLINE).expect("a log line")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The lines of `output`, without line endings, as they arrive.
fn lines(output: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    receiver
}

fn request(stream: &mut BufReader<TcpStream>, command: &str) -> String {
    stream
        .get_mut()
        .write_all(format!("{command}\r\n").as_bytes())
        .expect("command");
    read_line(stream)
}

fn read_line(stream: &mut BufReader<TcpStream>) -> String {
    let mut line = String::new();
    stream.read_line(&mut line).expect("line");
    line
}

fn run(arguments: &[&str]) -> Output {
    Command::new(BINARY)
        .args(arguments)
        .output()
        .expect("binary runs")
}

#[test]
fn it_serves_the_baseline_logs_exchanges_and_reports_uncharacterised_requests() {
    let server = Server::start(&["--listen", "127.0.0.1:0"]);
    assert!(server.address.ip().is_loopback());
    assert_ne!(server.address.port(), 0);
    let mut stream = server.connect();
    assert_eq!(read_line(&mut stream), "VERSION OK 29.0.0.47\r\n");
    assert_eq!(
        request(&mut stream, "FUNCTION PreviewInput Input=2"),
        "FUNCTION OK Completed\r\n"
    );
    for expected in [
        "#1 -> VERSION OK 29.0.0.47\\r\\n",
        "#1 <- FUNCTION PreviewInput Input=2\\r\\n",
        "#1 -> FUNCTION OK Completed\\r\\n",
    ] {
        let line = server.stdout_line();
        assert!(line.ends_with(expected), "{line:?} ends with {expected:?}");
        let seconds = line.split_whitespace().next().expect("time");
        assert!(seconds.parse::<f64>().is_ok(), "{line:?}");
    }

    let header = request(&mut stream, "XML");
    let length: usize = header
        .strip_prefix("XML ")
        .and_then(|length| length.trim().parse().ok())
        .expect("XML header");
    let mut body = vec![0; length];
    stream.read_exact(&mut body).expect("XML body");
    assert!(body.starts_with(b"<vmix>"));
    assert!(server.stdout_line().ends_with("#1 <- XML\\r\\n"));
    assert!(
        server
            .stdout_line()
            .ends_with(&format!("#1 -> XML {length}\\r\\n<{length} bytes of XML>"))
    );

    assert_eq!(
        request(&mut stream, "FUNCTION NotAFunction"),
        "FUNCTION OK Completed\r\n"
    );
    assert_eq!(
        server.stderr.recv_timeout(DEADLINE).expect("a report"),
        "uncharacterised: NotAFunction"
    );
}

#[test]
fn it_serves_a_given_document_quietly_with_the_selected_variants() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/corpus/29.0.0.47/outputs-late-cut-20261123/baseline.xml"
    );
    let server = Server::start(&[
        "--listen=127.0.0.1:0",
        "--xml",
        path,
        "--bare-cut",
        "late",
        "--fade-to-black-on=immediate",
        "--streaming-notification",
        "silent",
        "--observation-delay",
        "next-function",
        "--quiet",
    ]);
    let mut stream = server.connect();
    assert_eq!(read_line(&mut stream), "VERSION OK 29.0.0.47\r\n");
    let header = request(&mut stream, "XML");
    let expected = std::fs::read(path).expect("captured document");
    assert_eq!(header, format!("XML {}\r\n", expected.len()));
    let mut body = vec![0; expected.len()];
    stream.read_exact(&mut body).expect("XML body");
    assert_eq!(body, expected);
    assert!(
        server
            .stdout
            .recv_timeout(Duration::from_millis(200))
            .is_err(),
        "--quiet logs no exchange"
    );
}

#[test]
fn help_and_version_print_and_succeed() {
    let help = run(&["--help"]);
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).expect("UTF-8 help");
    assert!(text.starts_with("grafton-vmix-sim: a simulated vMix 29.0.0.47"));
    for flag in [
        "--listen ADDR",
        "--xml PATH",
        "--bare-cut standard|late",
        "--fade-to-black-on deferred|immediate",
        "--streaming-notification stopped|silent",
        "--started-transition-tally fade|merge|zoom",
        "--observation-delay MS|next-function",
        "--quiet",
        "--version",
    ] {
        assert!(text.contains(flag), "help lists {flag}");
    }
    assert_eq!(run(&["-h"]).stdout, text.as_bytes());

    let version = run(&["--version"]);
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8(version.stdout).expect("UTF-8 version"),
        format!(
            "grafton-vmix-sim {} (vMix 29.0.0.47)\n",
            env!("CARGO_PKG_VERSION")
        )
    );
}

#[test]
fn bad_flags_fail_with_a_usage_message() {
    for (arguments, message) in [
        (&["--bogus"][..], "unknown argument: --bogus"),
        (&["--listen"][..], "--listen needs a value"),
        (
            &["--listen", "8099"][..],
            "--listen: not an address and port: 8099",
        ),
        (
            &["--bare-cut", "sideways"][..],
            "--bare-cut: expected standard or late, not sideways",
        ),
        (
            &["--started-transition-tally", "wipe"][..],
            "--started-transition-tally: expected fade, merge or zoom, not wipe",
        ),
        (
            &["--started-transition-tally"][..],
            "--started-transition-tally needs a value",
        ),
        (
            &["--observation-delay", "soon"][..],
            "--observation-delay: expected milliseconds or next-function, not soon",
        ),
    ] {
        let output = run(arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        let stderr = String::from_utf8(output.stderr).expect("UTF-8 message");
        assert_eq!(
            stderr,
            format!("grafton-vmix-sim: {message}\nTry 'grafton-vmix-sim --help'.\n")
        );
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn an_unreadable_or_invalid_document_fails_before_listening() {
    let missing = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/no-such-file.xml");
    let output = run(&["--listen", "127.0.0.1:0", "--xml", missing]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 message");
    assert!(
        stderr.starts_with(&format!("grafton-vmix-sim: cannot read {missing}: ")),
        "{stderr}"
    );
    assert!(output.stdout.is_empty());

    // A capture manifest is readable, but not a vMix state document.
    let manifest = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/corpus/29.0.0.47/outputs-late-cut-20261123/manifest.json"
    );
    let output = run(&["--listen", "127.0.0.1:0", "--xml", manifest]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 message");
    assert_eq!(
        stderr,
        format!(
            "grafton-vmix-sim: {manifest}: expected a vMix state document, which starts with <vmix>\n"
        )
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn a_document_with_a_bus_on_an_unlisted_input_fails_before_listening() {
    let baseline = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/corpus/29.0.0.47/disposable-catalog-20261123/baseline.xml"
    );
    let xml = std::fs::read_to_string(baseline)
        .expect("captured baseline")
        .replace("<active>1</active>", "<active>9</active>");
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("unlisted-bus.xml");
    std::fs::write(&path, xml).expect("write the document");
    let path = path.to_str().expect("UTF-8 path");
    let output = run(&["--listen", "127.0.0.1:0", "--xml", path]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 message");
    assert!(
        stderr.starts_with(&format!(
            "grafton-vmix-sim: {path}: expected a vMix state document"
        )),
        "{stderr}"
    );
    assert!(stderr.contains("<active> names input 9"), "{stderr}");
    assert!(output.stdout.is_empty());
}

#[test]
fn a_flag_that_takes_no_value_rejects_an_inline_one() {
    for (argument, flag) in [
        ("--quiet=false", "--quiet"),
        ("--help=no", "--help"),
        ("--version=1", "--version"),
    ] {
        let output = run(&[argument]);
        assert_eq!(output.status.code(), Some(2), "{argument}");
        let stderr = String::from_utf8(output.stderr).expect("UTF-8 message");
        assert_eq!(
            stderr,
            format!("grafton-vmix-sim: {flag} takes no value\nTry 'grafton-vmix-sim --help'.\n"),
            "{argument}"
        );
        assert!(output.stdout.is_empty(), "{argument}");
    }
}

#[test]
fn a_flag_that_takes_a_value_accepts_it_inline_or_separately() {
    for arguments in [
        &["--listen=127.0.0.1:0"][..],
        &["--listen", "127.0.0.1:0"][..],
    ] {
        let server = Server::start(arguments);
        assert!(server.address.ip().is_loopback(), "{arguments:?}");
    }
}

#[test]
fn an_uncaptured_acts_name_is_reported_on_standard_error() {
    let server = Server::start(&["--listen", "127.0.0.1:0"]);
    let mut stream = server.connect();
    assert_eq!(read_line(&mut stream), "VERSION OK 29.0.0.47\r\n");
    assert_eq!(request(&mut stream, "ACTS Bogus"), "ACTS ER No Input\r\n");
    assert_eq!(
        server.stderr.recv_timeout(DEADLINE).expect("a report"),
        "uncharacterised: ACTS of an activator other than Input, InputPreview or Overlay<n>"
    );
}
