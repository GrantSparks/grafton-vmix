//! Helpers the simulator's integration tests share: a loopback client that
//! speaks the vMix TCP API line by line.
#![allow(dead_code, reason = "each test crate uses a different subset")]

use std::{future::Future, io, net::SocketAddr, time::Duration};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

/// A client connection, buffered for reading lines.
pub(crate) type Client = BufReader<TcpStream>;

/// The banner vMix 29.0.0.47 sends on connect.
pub(crate) const BANNER: &str = "VERSION OK 29.0.0.47\r\n";

/// The reply to an accepted FUNCTION.
pub(crate) const OK: &str = "FUNCTION OK Completed\r\n";

/// How long a test case may take before it fails: a bound for failures
/// only, since every case waits on a condition.
const CASE_DEADLINE: Duration = Duration::from_secs(10);

/// `value` milliseconds.
pub(crate) fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

/// Run `future`, failing the test if it takes longer than the case deadline.
pub(crate) async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(CASE_DEADLINE, future)
        .await
        .expect("case deadline")
}

/// Connect to `address` and read the banner, which must be vMix's.
pub(crate) async fn connect(address: SocketAddr) -> io::Result<Client> {
    let mut stream = BufReader::new(TcpStream::connect(address).await?);
    let mut banner = String::new();
    stream.read_line(&mut banner).await?;
    if banner != BANNER {
        return Err(io::Error::new(io::ErrorKind::InvalidData, banner));
    }
    Ok(stream)
}

/// Read one line, with its line ending; empty at end of file. Fails the
/// test when none arrives within the case deadline.
pub(crate) async fn line(stream: &mut Client) -> String {
    let mut line = String::new();
    within(stream.read_line(&mut line)).await.expect("line");
    line
}

/// Send `command` with a CRLF.
pub(crate) async fn send(stream: &mut Client, command: &str) {
    stream
        .get_mut()
        .write_all(format!("{command}\r\n").as_bytes())
        .await
        .expect("command");
}

/// Send `command` and read one line.
pub(crate) async fn request(stream: &mut Client, command: &str) -> String {
    send(stream, command).await;
    line(stream).await
}

/// Send `command` and return its reply's bytes: one line, followed by the
/// body when the reply is an `XML` header.
pub(crate) async fn command(stream: &mut Client, command: &str) -> io::Result<Vec<u8>> {
    stream
        .get_mut()
        .write_all(format!("{command}\r\n").as_bytes())
        .await?;
    let mut header = String::new();
    stream.read_line(&mut header).await?;
    let mut reply = header.as_bytes().to_vec();
    if let Some(length) = header
        .strip_prefix("XML ")
        .and_then(|length| length.trim().parse::<usize>().ok())
    {
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await?;
        reply.extend(body);
    }
    Ok(reply)
}

/// Send `XML` and return the reply's body.
pub(crate) async fn xml_query(stream: &mut Client) -> String {
    let header = request(stream, "XML").await;
    let length = header
        .strip_prefix("XML ")
        .and_then(|length| length.trim().parse::<usize>().ok())
        .expect("XML header");
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.expect("XML body");
    String::from_utf8(body).expect("UTF-8 XML")
}

/// Subscribe to TALLY and return the initial tally push.
pub(crate) async fn subscribe_tally(stream: &mut Client) -> String {
    assert_eq!(
        request(stream, "SUBSCRIBE TALLY").await,
        "SUBSCRIBE OK TALLY Subscribed\r\n"
    );
    line(stream).await
}

/// Subscribe to ACTS.
pub(crate) async fn subscribe_acts(stream: &mut Client) {
    assert_eq!(
        request(stream, "SUBSCRIBE ACTS").await,
        "SUBSCRIBE OK ACTS Subscribed\r\n"
    );
}
