//! One client connection: the protocol loop, subscriptions, the transcript
//! and injected faults.

use std::{io, mem, sync::Arc, time::Duration};

use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpStream, tcp::OwnedWriteHalf},
    sync::{
        Notify,
        broadcast::{
            self,
            error::{RecvError, TryRecvError},
        },
        oneshot,
    },
};

use super::{
    clock::ClockMode,
    command::{Argument, Command, Function},
    faults::Banner,
    functions,
    observation::Push,
    records::{Direction, EffectOrigin, Sequence, SimConnectionId},
    server::Inner,
    switcher::State,
    timing::ADD_INPUT_REPLY_DELAY,
    xml,
};

/// The banner vMix 29.0.0.47 sends on connect, which is also its reply to
/// `VERSION`.
const VERSION_REPLY: &str = "VERSION OK 29.0.0.47\r\n";

/// Whether the protocol loop goes on after a command.
#[derive(PartialEq, Eq)]
enum Next {
    /// Read the next command.
    Continue,
    /// Close the connection.
    Close,
}

/// The writing side of a connection, and what it is subscribed to.
struct Connection {
    inner: Arc<Inner>,
    id: SimConnectionId,
    write: OwnedWriteHalf,
    /// Subscribed to `TALLY` pushes.
    tally: bool,
    /// Subscribed to `ACTS` pushes.
    acts: bool,
}

/// Serve connection `id` until the client or a fault closes it.
pub(super) async fn serve(
    stream: TcpStream,
    inner: Arc<Inner>,
    id: SimConnectionId,
) -> io::Result<()> {
    let (read, write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut pushes = inner.signals.pushes.subscribe();
    let faults = inner.state.lock().await.faults.accept.clone();
    if faults.close_on_accept {
        return Ok(());
    }
    let mut connection = Connection {
        inner,
        id,
        write,
        tally: false,
        acts: false,
    };
    tokio::time::sleep(faults.banner_delay).await;
    match &faults.banner {
        Banner::Standard => connection.send(VERSION_REPLY.as_bytes()).await?,
        Banner::Custom(banner) => connection.send(banner).await?,
        Banner::Omitted => {}
    }
    let mut count = 0;
    loop {
        // Forward pushes while waiting for a command. A push and a command
        // that are both ready go in that order: the push was sent first.
        tokio::select! {
            biased;
            push = pushes.recv() => {
                connection.forward_received(push).await?;
                continue;
            }
            ready = reader.fill_buf() => {
                if ready?.is_empty() {
                    return Ok(());
                }
            }
        }
        let mut line = Vec::new();
        if reader.read_until(b'\n', &mut line).await? == 0 {
            return Ok(());
        }
        let command = String::from_utf8_lossy(&line)
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        count += 1;
        let Some(sequence) = connection.receive(&command, &line, count).await else {
            return Ok(());
        };
        let next = connection
            .respond(&command, Command::parse(&command), sequence, &mut pushes)
            .await?;
        if next == Next::Close {
            return Ok(());
        }
    }
}

impl Connection {
    /// Record the received command line `line`, the `count`th on this
    /// connection, and return its sequence: `None` when a fault closes the
    /// connection instead.
    async fn receive(&self, command: &str, line: &[u8], count: usize) -> Option<Sequence> {
        let mut state = self.inner.synchronized().await;
        state.record_command(command);
        let elapsed = self.inner.transcript_time(&state, None);
        let sequence = state.record(self.id, elapsed, Direction::Received, line);
        let closes = state
            .faults
            .of(self.id)
            .close_after_commands
            .is_some_and(|limit| count > limit);
        (!closes).then_some(sequence)
    }

    /// Answer `command`, read from `line`, received as `sequence`.
    async fn respond(
        &mut self,
        line: &str,
        command: Command<'_>,
        sequence: Sequence,
        pushes: &mut broadcast::Receiver<Push>,
    ) -> io::Result<Next> {
        let reply_delay = self.inner.state.lock().await.faults.of(self.id).reply_delay;
        if !reply_delay.is_zero() {
            tokio::time::sleep(reply_delay).await;
        }
        let raw_reply = self
            .inner
            .state
            .lock()
            .await
            .faults
            .of_mut(self.id)
            .next_raw_replies
            .pop_front();
        if let Some(reply) = raw_reply {
            self.drain(pushes).await?;
            self.send(&reply).await?;
            return Ok(Next::Continue);
        }
        if let Some(form) = uncaptured(command) {
            self.inner.state.lock().await.uncharacterised(form);
        }
        let reply = match command {
            Command::Quit(Argument::Absent) => {
                self.drain(pushes).await?;
                self.send(b"QUIT OK Bye\r\n").await?;
                return Ok(Next::Close);
            }
            Command::Version(Argument::Absent) => VERSION_REPLY.to_owned(),
            Command::Subscribe(Argument::Spaced("TALLY")) => {
                self.tally = true;
                let mut state = self.inner.state.lock().await;
                self.publish_subscriptions(&mut state);
                let tally = state.observed_tally();
                format!("SUBSCRIBE OK TALLY Subscribed\r\nTALLY OK {tally}\r\n")
            }
            Command::Subscribe(Argument::Spaced("ACTS")) => {
                self.acts = true;
                self.publish_subscriptions(&mut *self.inner.state.lock().await);
                "SUBSCRIBE OK ACTS Subscribed\r\n".to_owned()
            }
            Command::Unsubscribe(Argument::Spaced("TALLY")) => {
                self.tally = false;
                self.publish_subscriptions(&mut *self.inner.state.lock().await);
                "UNSUBSCRIBE OK TALLY Unsubscribed\r\n".to_owned()
            }
            Command::Unsubscribe(Argument::Spaced("ACTS")) => {
                self.acts = false;
                self.publish_subscriptions(&mut *self.inner.state.lock().await);
                "UNSUBSCRIBE OK ACTS Unsubscribed\r\n".to_owned()
            }
            Command::Tally(Argument::Absent) => {
                let state = self.inner.state.lock().await;
                match &state.faults.of(self.id).tally_reply {
                    Some(value) => format!("TALLY OK {value}\r\n"),
                    None => format!("TALLY OK {}\r\n", state.observed_tally()),
                }
            }
            Command::Xml(Argument::Absent) => match self.xml().await? {
                Some(reply) => reply,
                None => return Ok(Next::Close),
            },
            Command::Function(function) => {
                return self.function(line, function, sequence, pushes).await;
            }
            Command::XmlText(Argument::Spaced(path)) => {
                let mut state = self.inner.state.lock().await;
                xmltext(&mut state, path)
            }
            Command::Activator(Argument::Spaced(name)) => {
                let state = self.inner.state.lock().await;
                let observed = state.observed_document();
                let input = match name {
                    "Input" => observed.program(),
                    "InputPreview" => observed.preview(),
                    _ => name
                        .strip_prefix("Overlay")
                        .and_then(|channel| channel.parse().ok())
                        .and_then(|channel| observed.overlay(channel)),
                };
                input.map_or_else(
                    || "ACTS ER No Input\r\n".to_owned(),
                    |input| format!("ACTS OK {name} {input} 1\r\n"),
                )
            }
            // An unknown word, or a form of a command no arm above takes,
            // is answered as vMix answers an unknown command.
            _ => format!("{} ER Unknown Command\r\n", command.word()),
        };
        self.drain(pushes).await?;
        self.send(reply.as_bytes()).await?;
        Ok(Next::Continue)
    }

    /// The reply to `XML`: `None` when a body limit fault cut it short and
    /// the connection must close.
    async fn xml(&mut self) -> io::Result<Option<String>> {
        let hold = self.inner.state.lock().await.xml_hold.take();
        if let Some(hold) = hold {
            let _ = hold.await;
        }
        let delay = self.inner.state.lock().await.faults.of(self.id).xml_delay;
        tokio::time::sleep(delay).await;
        let (reply, limit) = {
            let state = self.inner.state.lock().await;
            // The document ends in CRLF, as the body vMix sends does.
            let body = state.observed_document().text();
            let reply = format!("XML {}\r\n{body}", body.len());
            (reply, state.faults.of(self.id).xml_body_limit)
        };
        let Some(limit) = limit else {
            return Ok(Some(reply));
        };
        let end = (reply.find("\r\n").unwrap_or(0) + 2).saturating_add(limit);
        let bytes = reply.as_bytes();
        self.send(&bytes[..end.min(bytes.len())]).await?;
        Ok(None)
    }

    /// Perform the FUNCTION on `line`, received as `sequence`, and
    /// acknowledge it. It names `function`, or no function when `None`.
    ///
    /// The reply is recorded and written in the critical section that
    /// queues the command's effects, before any of them, or any effect the
    /// reply releases, applies. Its effects therefore follow it on the wire
    /// and in the records, except those the function applies before it,
    /// whose pushes precede it there. Only when the client has stopped
    /// reading, or the faults split writes, does the rest of the reply wait
    /// outside the critical section; the effects then apply once it is
    /// written, unless the clock reaches them first. A reply that cannot be
    /// written ends the connection, and the clock applies the effects.
    ///
    /// Two test controls change that. A held reply leaves the critical
    /// section unwritten: the effects due now apply at once, the clock
    /// applies the rest, and pushes are forwarded while the reply waits for
    /// its release. A dropped reply is never written: the FUNCTION counts as
    /// acknowledged and the connection closes.
    async fn function(
        &mut self,
        line: &str,
        function: Option<Function<'_>>,
        sequence: Sequence,
        pushes: &mut broadcast::Receiver<Push>,
    ) -> io::Result<Next> {
        let name = function.map(|function| function.name);
        let adds_input = matches!(name, Some("AddInput" | "CreateVirtualInput"));
        if adds_input && self.inner.mode == ClockMode::RealTime {
            tokio::time::sleep(ADD_INPUT_REPLY_DELAY).await;
        }
        let hold = self.inner.state.lock().await.function_hold.take();
        if let Some(hold) = hold {
            let _ = hold.await;
        }
        // Pushes sent while the command waited precede its reply.
        self.drain(pushes).await?;
        let mut state = self.inner.synchronized().await;
        let reply = self.perform(&mut state, line, function, sequence);
        // Every exit from here on, with the reply written or not, wakes a
        // real-time clock to the deadlines the function queued.
        let _wake = WakeClock(Arc::clone(&self.inner.signals.clock));
        let faults = state.faults.of_mut(self.id);
        let mut drop_reply = mem::take(&mut faults.drop_next_function_reply);
        if let Some(name) = name
            && faults.drop_next_function_reply_named.as_deref() == Some(name)
        {
            faults.drop_next_function_reply_named = None;
            drop_reply = true;
        }
        if let Some(reply_hold) = state.function_reply_hold.take() {
            // Only the reply waits: effects due now apply without it.
            state.apply_due();
            drop(state);
            self.inner.signals.clock.notify_one();
            self.forward_until(reply_hold, pushes).await?;
            // Pushes still queued were sent before the release.
            self.drain(pushes).await?;
            state = self.inner.synchronized().await;
        }
        if drop_reply {
            // The connection is lost after the function ran: nothing is
            // written, and its effects proceed as if acknowledged.
            acknowledge(&mut state, sequence);
            state.release_observations();
            state.apply_due();
            drop(state);
            return Ok(Next::Close);
        }
        // The pushes of effects applied before the reply precede it.
        let mut segments = self.take_pushes(&mut state, pushes);
        let split = self.record(&mut state, reply.as_bytes(), None);
        acknowledge(&mut state, sequence);
        segments.push((reply.into_bytes(), split));
        let bytes: Vec<u8> = segments
            .iter()
            .flat_map(|(segment, _)| segment.iter().copied())
            .collect();
        let split_writes = segments.iter().any(|(_, split)| split.is_some());
        let written = if split_writes {
            0
        } else {
            match self.write.try_write(&bytes) {
                Ok(written) => written,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => 0,
                Err(error) => return Err(error),
            }
        };
        if written == bytes.len() {
            // Effects due now follow the acknowledgment. A manual clock
            // stays where it is until the test advances it.
            state.release_observations();
            state.apply_due();
        }
        drop(state);
        if written < bytes.len() {
            if split_writes {
                for (segment, split) in &segments {
                    self.write(segment, *split).await?;
                }
            } else {
                self.write(&bytes[written..], None).await?;
            }
            let mut state = self.inner.synchronized().await;
            state.release_observations();
            state.apply_due();
        }
        Ok(Next::Continue)
    }

    /// Perform the FUNCTION on `line`, received as `sequence`, which names
    /// `function`, as the faults of this connection allow, queueing its
    /// effects, and return its reply.
    fn perform(
        &self,
        state: &mut State,
        line: &str,
        function: Option<Function<'_>>,
        sequence: Sequence,
    ) -> String {
        let faults = state.faults.of_mut(self.id);
        if let Some(message) = faults.next_function_error.take() {
            return format!("FUNCTION ER {message}\r\n");
        }
        if let Some(function) = function
            && faults.ignore_next_function_named.as_deref() == Some(function.name)
        {
            faults.ignore_next_function_named = None;
            return functions::COMPLETED.to_owned();
        }
        let origin = EffectOrigin::Tcp {
            connection: self.id,
            sequence,
            command: line.to_owned(),
        };
        functions::prepare(state, function, &origin).to_owned()
    }

    /// Forward pushes until `hold` is released or dropped.
    async fn forward_until(
        &mut self,
        mut hold: oneshot::Receiver<()>,
        pushes: &mut broadcast::Receiver<Push>,
    ) -> io::Result<()> {
        loop {
            tokio::select! {
                biased;
                _ = &mut hold => return Ok(()),
                push = pushes.recv() => {
                    self.forward_received(push).await?;
                }
            }
        }
    }

    /// Record in the shared state whether this connection is subscribed to
    /// anything, so a change knows whether its pushes can be observed.
    fn publish_subscriptions(&self, state: &mut State) {
        if self.tally || self.acts {
            state.subscribed.insert(self.id);
        } else {
            state.subscribed.remove(&self.id);
        }
    }

    /// Whether this connection is subscribed to pushes like `line`.
    fn subscribed(&self, line: &str) -> bool {
        (self.tally && line.starts_with("TALLY")) || (self.acts && line.starts_with("ACTS"))
    }

    /// Forward the push a wait for one returned. When this connection has
    /// lagged behind, the wait returns how many pushes it missed instead:
    /// [`lagged`] records them, and the next read returns the oldest push
    /// still buffered.
    async fn forward_received(&mut self, received: Result<Push, RecvError>) -> io::Result<()> {
        match received {
            Ok(push) => self.forward(&push).await,
            Err(RecvError::Lagged(missed)) => {
                lagged(&mut *self.inner.state.lock().await, self.id, missed);
                Ok(())
            }
            // The server holds a sender for as long as a connection runs.
            Err(RecvError::Closed) => Ok(()),
        }
    }

    /// Write `push` when this connection is subscribed to it.
    async fn forward(&mut self, push: &Push) -> io::Result<()> {
        if self.subscribed(&push.line) {
            let split = {
                let mut state = self.inner.state.lock().await;
                self.record(&mut state, push.line.as_bytes(), Some(push.at))
            };
            self.write(push.line.as_bytes(), split).await?;
        }
        Ok(())
    }

    /// Record the pushes sent so far that this connection is subscribed to,
    /// in the critical section `state` holds, and return each line with
    /// where the faults split its write.
    fn take_pushes(
        &self,
        state: &mut State,
        pushes: &mut broadcast::Receiver<Push>,
    ) -> Vec<(Vec<u8>, Option<usize>)> {
        let mut taken = Vec::new();
        while let Some(push) = next_push(state, self.id, pushes) {
            if self.subscribed(&push.line) {
                let split = self.record(state, push.line.as_bytes(), Some(push.at));
                taken.push((push.line.into_bytes(), split));
            }
        }
        taken
    }

    /// Forward the pushes sent while a command was handled, so that they
    /// precede its reply.
    async fn drain(&mut self, pushes: &mut broadcast::Receiver<Push>) -> io::Result<()> {
        loop {
            // The state is unlocked again before the push is forwarded.
            let push = next_push(&mut *self.inner.state.lock().await, self.id, pushes);
            let Some(push) = push else {
                return Ok(());
            };
            self.forward(&push).await?;
        }
    }

    /// Write `bytes` and record them at the current time.
    async fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        let split = {
            let mut state = self.inner.state.lock().await;
            self.record(&mut state, bytes, None)
        };
        self.write(bytes, split).await
    }

    /// Record `bytes` as sent, at manual time `at` when given, and return
    /// where the faults split their write.
    fn record(&self, state: &mut State, bytes: &[u8], at: Option<Duration>) -> Option<usize> {
        let elapsed = self.inner.transcript_time(state, at);
        state.record(self.id, elapsed, Direction::Sent, bytes);
        state.faults.of(self.id).split_write_at
    }

    /// Write `bytes`, in two parts when `split` falls inside them.
    async fn write(&mut self, bytes: &[u8], split: Option<usize>) -> io::Result<()> {
        match split.filter(|at| *at < bytes.len()) {
            Some(at) => {
                self.write.write_all(&bytes[..at]).await?;
                tokio::task::yield_now().await;
                self.write.write_all(&bytes[at..]).await
            }
            None => self.write.write_all(bytes).await,
        }
    }
}

/// Wakes a real-time clock when dropped. A FUNCTION that queued effects
/// holds one until its reply ends, written or not, so the clock learns of
/// their deadlines on every way out, and applies them when they fall due.
struct WakeClock(Arc<Notify>);

impl Drop for WakeClock {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

/// Record that the FUNCTION received as `sequence` was acknowledged: effects
/// held until a later FUNCTION is acknowledged are observed after it.
fn acknowledge(state: &mut State, sequence: Sequence) {
    state.acknowledged_function = state.acknowledged_function.max(Some(sequence));
}

/// Take the next push buffered in `pushes` for `connection`, without
/// waiting: `None` when none is.
///
/// Every connection reads the switcher's pushes from one channel that
/// buffers the last 1,024, those it is not subscribed to included. A
/// connection held up for longer than that many pushes, by a hold, a delay
/// fault or a client that stopped reading, misses the oldest, and the read
/// reports how many instead. [`lagged`] records them, and reading goes on
/// with the oldest push still buffered, so that every one of those is still
/// taken, in order.
fn next_push(
    state: &mut State,
    connection: SimConnectionId,
    pushes: &mut broadcast::Receiver<Push>,
) -> Option<Push> {
    loop {
        match pushes.try_recv() {
            Ok(push) => return Some(push),
            Err(TryRecvError::Lagged(missed)) => lagged(state, connection, missed),
            Err(TryRecvError::Empty | TryRecvError::Closed) => return None,
        }
    }
}

/// Record that `connection` fell so far behind the switcher's pushes that it
/// missed `missed` of them: while it is subscribed, and so could have
/// observed them, they are uncharacterised, since no capture shows what vMix
/// does with a client that falls behind.
fn lagged(state: &mut State, connection: SimConnectionId, missed: u64) {
    if state.subscribed.contains(&connection) {
        state.uncharacterised(format!("{missed} pushes a connection lagged behind"));
    }
}

/// Whether `text` is a plain decimal number: ASCII digits only, the first
/// of them not zero, so no sign and no leading zero.
fn is_plain_decimal(text: &str) -> bool {
    text.starts_with(|character: char| matches!(character, '1'..='9'))
        && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Whether `text` is a plain XML name: letters, digits, `_`, `-` and `.`,
/// starting with a letter or `_`.
fn is_plain_name(text: &str) -> bool {
    text.starts_with(|character: char| character.is_alphabetic() || character == '_')
        && text
            .chars()
            .all(|character| character.is_alphanumeric() || matches!(character, '_' | '-' | '.'))
}

/// Whether a capture shows `XMLTEXT path`: `vmix/<element>`, or
/// `vmix/inputs/input[<n>]/@<attribute>` with a plain decimal `n`.
fn is_captured_xmltext_path(path: &str) -> bool {
    let Some(path) = path.strip_prefix("vmix/") else {
        return false;
    };
    match path.strip_prefix("inputs/input[") {
        Some(selector) => selector
            .split_once("]/@")
            .is_some_and(|(index, attribute)| is_plain_decimal(index) && is_plain_name(attribute)),
        None => is_plain_name(path),
    }
}

/// The description of `command`, when no capture shows its form, so that
/// the simulator's reply to it is a guess; `None` for a captured form. The
/// description names the form, never its values.
///
/// Every command other than FUNCTION is decided here, and a FUNCTION by the
/// function it names. An `XMLTEXT` of an element with child elements is
/// decided with its document, in [`xmltext`].
fn uncaptured(command: Command<'_>) -> Option<&'static str> {
    let with_arguments =
        |argument: Argument<'_>, description| (argument != Argument::Absent).then_some(description);
    match command {
        Command::Function(_) => None,
        Command::Xml(argument) => with_arguments(argument, "XML with arguments"),
        Command::Tally(argument) => with_arguments(argument, "TALLY with arguments"),
        Command::Version(argument) => with_arguments(argument, "VERSION with arguments"),
        Command::Quit(argument) => with_arguments(argument, "QUIT with arguments"),
        Command::XmlText(Argument::Spaced(path)) if is_captured_xmltext_path(path) => None,
        Command::XmlText(_) => Some(
            "XMLTEXT of a path other than vmix/<element> or vmix/inputs/input[<n>]/@<attribute>",
        ),
        Command::Activator(Argument::Spaced("Input" | "InputPreview")) => None,
        Command::Activator(Argument::Spaced(name))
            if name.strip_prefix("Overlay").is_some_and(is_plain_decimal) =>
        {
            None
        }
        Command::Activator(_) => {
            Some("ACTS of an activator other than Input, InputPreview or Overlay<n>")
        }
        Command::Subscribe(Argument::Spaced("TALLY" | "ACTS")) => None,
        Command::Subscribe(_) => Some("SUBSCRIBE of a topic other than TALLY or ACTS"),
        Command::Unsubscribe(Argument::Spaced("TALLY" | "ACTS")) => None,
        Command::Unsubscribe(_) => Some("UNSUBSCRIBE of a topic other than TALLY or ACTS"),
        Command::Unknown("") => Some("an empty line"),
        Command::Unknown(line) if line.starts_with(char::is_whitespace) => {
            Some("a line that starts with whitespace")
        }
        Command::Unknown(_) => None,
    }
}

/// The reply to `XMLTEXT path`: the decoded value, or vMix's rejection when
/// the document has no such entry.
///
/// No capture read a value containing an XML entity; such a value is
/// decoded, as XML defines it, and recorded as uncharacterised. Nor does
/// any read an element with child elements: its reply is its text content
/// without markup, which is what XPath calls its string-value, and it is
/// recorded as uncharacterised. That vMix answers so is an inference, not a
/// capture. The reply never carries markup.
///
/// The reply is one line. A value with a CR or LF, which only a hand-written
/// document or `Document::input` can hold, is recorded as uncharacterised and
/// has each of them replaced by a space, as an XML parser normalises a raw
/// line break in an attribute. That vMix answers so is an inference, not a
/// capture.
fn xmltext(state: &mut State, path: &str) -> String {
    let Some(read) = state.observed_document().xmltext(path) else {
        return "XMLTEXT ER XML Entry Not Found\r\n".to_owned();
    };
    let value = xml::unescape(&read.text);
    if read.nested {
        state.uncharacterised("XMLTEXT of an element with child elements");
    }
    if value != read.text {
        state.uncharacterised("XMLTEXT of a value with an XML entity");
    }
    let value = if value.contains(['\r', '\n']) {
        state.uncharacterised("XMLTEXT of a value with a line break");
        value.replace(['\r', '\n'], " ")
    } else {
        value
    };
    format!("XMLTEXT OK {value}\r\n")
}

#[cfg(test)]
mod tests {
    use std::iter;

    use super::*;
    use crate::sim::xml::served;

    /// A channel that buffers two pushes, sent the five lines `1` to `5`,
    /// and its receiver, which has read none of them.
    fn lagging() -> (broadcast::Sender<Push>, broadcast::Receiver<Push>) {
        let (sender, receiver) = broadcast::channel(2);
        for line in ["1", "2", "3", "4", "5"] {
            let push = Push {
                line: line.to_owned(),
                at: Duration::ZERO,
            };
            assert!(sender.send(push).is_ok(), "a receiver");
        }
        (sender, receiver)
    }

    /// Every push `next_push` takes for `connection`, and what it recorded.
    fn take_all(state: &mut State, connection: SimConnectionId) -> (Vec<String>, Vec<String>) {
        let (_sender, mut pushes) = lagging();
        let taken = iter::from_fn(|| next_push(state, connection, &mut pushes))
            .map(|push| push.line)
            .collect();
        let recorded = state.uncharacterised_requests.iter().cloned().collect();
        (taken, recorded)
    }

    #[test]
    fn a_lag_is_recorded_once_with_its_count_and_the_next_push_is_taken() {
        let mut state = State::new(served("<vmix></vmix>"));
        let connection = SimConnectionId::FIRST;
        state.subscribed.insert(connection);
        let (taken, recorded) = take_all(&mut state, connection);
        assert_eq!(taken, ["4", "5"]);
        assert_eq!(recorded, ["3 pushes a connection lagged behind"]);
    }

    #[test]
    fn a_connection_subscribed_to_nothing_loses_nothing_it_would_forward() {
        let mut state = State::new(served("<vmix></vmix>"));
        let (taken, recorded) = take_all(&mut state, SimConnectionId::FIRST);
        assert_eq!(taken, ["4", "5"]);
        assert!(recorded.is_empty(), "{recorded:?}");
    }
}
