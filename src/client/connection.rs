//! One connection: opening its socket, and the task that owns the socket.

use std::convert::Infallible;
use std::future::{Future, poll_fn};
use std::io;
use std::net::SocketAddr;
use std::ops::ControlFlow;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::protocol::{self, Answer, Command, Fence, Reading, Step, Topics, Unsolicited};
use super::{
    ConnectionId, DisconnectReason, MAX_BODY, MAX_LINE, Shared, Subscription, deadline_after,
};
use crate::endpoint::Endpoint;
use crate::error::{ConnectError, ConnectionError, Error};
use crate::function::Function;
use crate::gate::{Delivery, SendGate, Unsent};

/// Most memory reserved before a length-prefixed body arrives. A longer body
/// grows as it is read, so a bad length cannot force a huge allocation.
const BODY_RESERVATION: usize = 1 << 20;

/// Give waiting work priority after this many consecutive idle lines.
const IDLE_READ_BURST: u8 = 16;

/// The socket of one connection, with the part of a line read so far.
pub(super) struct Socket {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    /// Bytes of a line whose end has not arrived yet.
    partial: Vec<u8>,
    /// A `VERSION OK` that answers no command may still come: the greeting,
    /// which did not arrive in time, or the reply to a second fence written
    /// in case the greeting was taken for a fence's reply (see [`Fence`]).
    late_greeting: bool,
    /// The topics that may push on this connection, filled by the
    /// subscriptions it sends.
    topics: Topics,
}

impl Socket {
    /// Read one line without its line ending; `None` at the end of the
    /// stream. Cancel safe: an unfinished line is kept for the next call.
    async fn read_line(&mut self) -> Result<Option<String>, ConnectionError> {
        loop {
            let available = self
                .reader
                .fill_buf()
                .await
                .map_err(ConnectionError::ReadFailed)?;
            if available.is_empty() {
                return Ok(None);
            }
            let end = available.iter().position(|&byte| byte == b'\n');
            let content = end.unwrap_or(available.len());
            self.partial.extend_from_slice(&available[..content]);
            self.reader.consume(end.map_or(content, |end| end + 1));
            if end.is_none() {
                // One byte more than the limit may be the CR of a line that
                // is just within it.
                if self.partial.len() > MAX_LINE + 1 {
                    return Err(ConnectionError::TooLong);
                }
                continue;
            }
            let mut line = std::mem::take(&mut self.partial);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.len() > MAX_LINE {
                return Err(ConnectionError::TooLong);
            }
            return String::from_utf8(line)
                .map(Some)
                .map_err(|_| ConnectionError::NotUtf8);
        }
    }

    /// Read what follows the header of a reply with a body of `length`
    /// bytes: the body, without its trailing CRLF, or, where the body is a
    /// state `document`, a line vMix wrote before it; `None` when the stream
    /// ends first.
    ///
    /// vMix writes the header of an `XML` reply and the document apart, and
    /// a line it pushes meanwhile lands between them: the header counts the
    /// document alone. `xml-pushes-20261208` sent a function and `XML` in
    /// one write, on a connection subscribed to `TALLY` and `ACTS`. In 5 of
    /// the 20 trials of its `overlay` scenario, each of them an
    /// `OverlayInputAllOff`, a `TALLY OK` line arrived between the header
    /// and the document; in the 200 trials of `preview-input` none did. A
    /// document starts with `<`, which no other line vMix sends does, so
    /// each line before that byte is read as a line.
    async fn read_framed(
        &mut self,
        length: usize,
        document: bool,
    ) -> Result<Option<Framed>, ConnectionError> {
        if length > MAX_BODY {
            return Err(ConnectionError::TooLong);
        }
        if document && length > 0 {
            let available = self
                .reader
                .fill_buf()
                .await
                .map_err(ConnectionError::ReadFailed)?;
            match available.first() {
                None => return Ok(None),
                Some(b'<') => {}
                Some(_) => return Ok(self.read_line().await?.map(Framed::Line)),
            }
        }
        let mut body = Vec::with_capacity(length.min(BODY_RESERVATION));
        let limit = u64::try_from(length).unwrap_or(u64::MAX);
        (&mut self.reader)
            .take(limit)
            .read_to_end(&mut body)
            .await
            .map_err(ConnectionError::ReadFailed)?;
        if body.len() < length {
            return Ok(None);
        }
        if body.ends_with(b"\r\n") {
            body.truncate(body.len() - 2);
        }
        String::from_utf8(body)
            .map(|body| Some(Framed::Body(body)))
            .map_err(|_| ConnectionError::NotUtf8)
    }
}

/// What follows the header of a length-prefixed reply.
enum Framed {
    /// The body, without its trailing CRLF.
    Body(String),
    /// A line written before the body, without its line ending.
    Line(String),
}

/// An open socket that has been through the greeting step.
pub(super) struct Opened {
    pub(super) socket: Socket,
    pub(super) peer: SocketAddr,
    pub(super) local: SocketAddr,
    pub(super) version: Option<String>,
}

/// Open a socket to `endpoint` within `connect_timeout`, then wait up to
/// `greeting_timeout` for vMix's greeting.
pub(super) async fn open(
    endpoint: &Endpoint,
    connect_timeout: Duration,
    greeting_timeout: Duration,
) -> Result<Opened, ConnectError> {
    let failed = |source| ConnectError::Failed {
        endpoint: endpoint.clone(),
        source,
    };
    let connecting = TcpStream::connect((endpoint.host(), endpoint.port()));
    let stream = match tokio::time::timeout(connect_timeout, connecting).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(source)) => return Err(failed(source)),
        Err(_) => {
            return Err(ConnectError::TimedOut {
                endpoint: endpoint.clone(),
                timeout: connect_timeout,
            });
        }
    };
    let peer = stream.peer_addr().map_err(failed)?;
    let local = stream.local_addr().map_err(failed)?;
    stream.set_nodelay(true).map_err(failed)?;
    let (reader, writer) = stream.into_split();
    let mut socket = Socket {
        reader: BufReader::new(reader),
        writer,
        partial: Vec::new(),
        late_greeting: false,
        topics: Topics::default(),
    };
    let version = match tokio::time::timeout(greeting_timeout, socket.read_line()).await {
        Err(_) => {
            socket.late_greeting = true;
            None
        }
        Ok(Ok(None)) => {
            return Err(failed(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "vMix closed the connection before its greeting",
            )));
        }
        Ok(Err(ConnectionError::ReadFailed(source))) => return Err(failed(source)),
        Ok(Err(error)) => return Err(failed(io::Error::new(io::ErrorKind::InvalidData, error))),
        Ok(Ok(Some(line))) => protocol::after(&line, "VERSION OK")
            .filter(|version| !version.is_empty())
            .map(str::to_owned),
    };
    Ok(Opened {
        socket,
        peer,
        local,
        version,
    })
}

/// Where a command's caller waits for its reply text.
type Reply = oneshot::Sender<Result<String, Error>>;

/// One unit of work for the I/O task.
pub(super) enum Job {
    /// A command that only reads: `XML`, `XMLTEXT`, `TALLY`, `VERSION` or
    /// `ACTS`. The I/O task drops it, unwritten, when its caller has stopped
    /// waiting.
    Query { command: Command, reply: Reply },
    /// `SUBSCRIBE`, from a subscribe call or re-sent on a new connection with
    /// no caller waiting. A refusal forgets the subscription unless it has
    /// been sent again since, which changes its stamp.
    Subscribe {
        subscription: Subscription,
        stamp: u64,
        reply: Option<Reply>,
    },
    /// `UNSUBSCRIBE`. The client has already forgotten the subscription, so it
    /// is written whether or not its caller still waits.
    Unsubscribe {
        subscription: Subscription,
        reply: Reply,
    },
    /// A gated function.
    Function {
        function: Function,
        admission: Box<dyn Admission>,
    },
}

impl Job {
    /// Answer a job the connection ended before running.
    fn unsent(self) {
        match self {
            Self::Query { reply, .. }
            | Self::Unsubscribe { reply, .. }
            | Self::Subscribe {
                reply: Some(reply), ..
            } => {
                let _ = reply.send(Err(Error::ConnectionEnded));
            }
            Self::Subscribe { reply: None, .. } => {}
            // Dropping an unrun admission settles its gate as unsent and
            // answers its caller.
            Self::Function { admission, .. } => drop(admission),
        }
    }
}

/// Queue `job` for a connection's I/O task. A task that no longer takes jobs
/// leaves it unsent. Unsending a function runs its gate's `settle`, so never
/// queue one with the session locked.
pub(super) fn queue(jobs: &mpsc::UnboundedSender<Job>, job: Job) {
    if let Err(mpsc::error::SendError(job)) = jobs.send(job) {
        job.unsent();
    }
}

/// A function send as the I/O task drives it: its gate and its caller, with
/// the gate's type erased.
pub(super) trait Admission: Send {
    /// Prepare the front job. A refusal settles and answers the caller.
    fn poll_prepare(&mut self, connection: ConnectionId, cx: &mut Context<'_>) -> Poll<bool>;

    /// Run the gate for `connection`. A refusal settles the send, answers its
    /// caller and returns `false`.
    fn admit(&mut self, connection: ConnectionId) -> bool;

    /// Tell the gate of an admitted send that its line has been written in
    /// full. Called at most once, and only before `settle`.
    fn written(&mut self);

    /// Settle an admitted send with how its exchange ended, and answer its
    /// caller.
    fn settle(&mut self, result: Result<Answer, DisconnectReason>);
}

/// A gate and its caller, settled exactly once: by the I/O task, or when
/// dropped unsettled.
pub(super) struct Gated<G: SendGate> {
    gate: Option<G>,
    reply: Option<oneshot::Sender<Delivery<G::Refusal>>>,
    /// Admitted, so the function may have been written.
    admitted: bool,
}

impl<G: SendGate> Gated<G> {
    /// Take charge of `gate`, which is settled exactly once from now on. The
    /// receiver gets the delivery.
    pub(super) fn new(gate: G) -> (Self, oneshot::Receiver<Delivery<G::Refusal>>) {
        let (reply, delivery) = oneshot::channel();
        let gated = Self {
            gate: Some(gate),
            reply: Some(reply),
            admitted: false,
        };
        (gated, delivery)
    }

    /// Settle the gate, then answer the caller if it is still waiting.
    pub(super) fn finish(&mut self, delivery: Delivery<G::Refusal>) {
        if let Some(gate) = self.gate.take() {
            gate.settle(delivery.disposition());
        }
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(delivery);
        }
    }
}

impl<G: SendGate> Drop for Gated<G> {
    fn drop(&mut self) {
        if self.gate.is_none() {
            return;
        }
        let delivery = if self.admitted {
            // Only a task stopped from outside drops an admitted send.
            Delivery::OutcomeUnknown(DisconnectReason::failed(ConnectionError::TaskStopped))
        } else {
            Delivery::Unsent(Unsent::ConnectionEnded)
        };
        self.finish(delivery);
    }
}

impl<G: SendGate> Admission for Gated<G> {
    fn poll_prepare(&mut self, connection: ConnectionId, cx: &mut Context<'_>) -> Poll<bool> {
        let Some(gate) = self.gate.as_mut() else {
            return Poll::Ready(false);
        };
        match gate.poll_prepare(connection, cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(())) => Poll::Ready(true),
            Poll::Ready(Err(refusal)) => {
                self.finish(Delivery::Unsent(Unsent::Refused(refusal)));
                Poll::Ready(false)
            }
        }
    }

    fn admit(&mut self, connection: ConnectionId) -> bool {
        let Some(gate) = self.gate.as_mut() else {
            return false;
        };
        match gate.admit(connection) {
            Ok(()) => {
                self.admitted = true;
                true
            }
            Err(refusal) => {
                self.finish(Delivery::Unsent(Unsent::Refused(refusal)));
                false
            }
        }
    }

    fn written(&mut self) {
        if let Some(gate) = self.gate.as_mut() {
            gate.written();
        }
    }

    fn settle(&mut self, result: Result<Answer, DisconnectReason>) {
        self.finish(delivery(result));
    }
}

/// What happened to a command that was written and ended with `result`:
/// acknowledged or rejected by its answer, or, when the connection ended
/// without one, written with its outcome unknown.
fn delivery<R>(result: Result<Answer, DisconnectReason>) -> Delivery<R> {
    match result {
        Ok(Answer::Reply(text)) => Delivery::Acknowledged(text),
        Ok(Answer::Rejected(text)) => Delivery::Rejected(text),
        Err(reason) => Delivery::OutcomeUnknown(reason),
    }
}

/// The connection ends because `line` was not a line it could take.
fn unexpected(line: String) -> DisconnectReason {
    DisconnectReason::failed(ConnectionError::UnexpectedLine(line))
}

/// Why the client ended the connection, received on the task's `stop`. The
/// client always says why before it drops the sender.
fn stopped(reason: Result<DisconnectReason, oneshot::error::RecvError>) -> DisconnectReason {
    reason.unwrap_or(DisconnectReason::Requested)
}

/// Whether the task goes on after a command that ended this way.
fn flow_after<T>(result: &Result<T, DisconnectReason>) -> ControlFlow<()> {
    if result.is_ok() {
        ControlFlow::Continue(())
    } else {
        ControlFlow::Break(())
    }
}

/// When the reply to a command is due: `timeout` after its line was written.
#[derive(Clone, Copy)]
struct Deadline {
    at: Instant,
    timeout: Duration,
}

impl Deadline {
    fn after(timeout: Duration) -> Self {
        Self {
            at: deadline_after(timeout),
            timeout,
        }
    }
}

/// Wait for `read` until `deadline`, unless the client ends the connection
/// first.
async fn within<T>(
    stop: &mut oneshot::Receiver<DisconnectReason>,
    deadline: Deadline,
    read: impl Future<Output = Result<Option<T>, ConnectionError>>,
) -> Result<T, DisconnectReason> {
    tokio::select! {
        biased;
        reason = stop => Err(stopped(reason)),
        read = tokio::time::timeout_at(deadline.at, read) => match read {
            Ok(Ok(Some(value))) => Ok(value),
            Ok(Ok(None)) => Err(DisconnectReason::Closed),
            Ok(Err(error)) => Err(DisconnectReason::failed(error)),
            Err(_) => Err(DisconnectReason::failed(ConnectionError::ReplyTimedOut {
                timeout: deadline.timeout,
            })),
        },
    }
}

enum IdleAction<T> {
    Read(Result<Option<String>, ConnectionError>),
    Work(T),
}

/// Observe shutdown first. Prefer an available socket line until the idle
/// read burst is exhausted, then poll work before reading another line.
async fn next_idle<T>(
    stop: &mut oneshot::Receiver<DisconnectReason>,
    socket: &mut Socket,
    work: impl Future<Output = T>,
    idle_reads: u8,
) -> Result<IdleAction<T>, DisconnectReason> {
    let mut work = pin!(work);
    let mut read = pin!(socket.read_line());
    let work_first = idle_reads >= IDLE_READ_BURST;
    tokio::select! {
        biased;
        reason = stop => Err(stopped(reason)),
        action = poll_fn(|cx| {
            if work_first && let Poll::Ready(item) = work.as_mut().poll(cx) {
                return Poll::Ready(IdleAction::Work(item));
            }
            if let Poll::Ready(line) = read.as_mut().poll(cx) {
                return Poll::Ready(IdleAction::Read(line));
            }
            if work_first {
                Poll::Pending
            } else {
                work.as_mut().poll(cx).map(IdleAction::Work)
            }
        }) => Ok(action),
    }
}

/// The task that owns one connection's socket.
pub(super) struct Task {
    shared: Arc<Shared>,
    id: ConnectionId,
    socket: Socket,
    jobs: mpsc::UnboundedReceiver<Job>,
    idle_reads: u8,
    /// Resolves, with the reason, when the client ends the connection.
    stop: oneshot::Receiver<DisconnectReason>,
    /// Dropped last, when the task has finished with the socket.
    _done: oneshot::Sender<()>,
}

impl Task {
    pub(super) fn new(
        shared: Arc<Shared>,
        id: ConnectionId,
        socket: Socket,
        jobs: mpsc::UnboundedReceiver<Job>,
        stop: oneshot::Receiver<DisconnectReason>,
        done: oneshot::Sender<()>,
    ) -> Self {
        Self {
            shared,
            id,
            socket,
            jobs,
            idle_reads: 0,
            stop,
            _done: done,
        }
    }

    /// Serve the connection until it ends, then answer every queued job.
    pub(super) async fn run(mut self) {
        loop {
            match next_idle(
                &mut self.stop,
                &mut self.socket,
                self.jobs.recv(),
                self.idle_reads,
            )
            .await
            {
                Err(_) | Ok(IdleAction::Work(None)) => break,
                Ok(IdleAction::Read(read)) => {
                    if let Err(reason) = self.idle(read) {
                        self.shared.end(self.id, reason);
                        break;
                    }
                }
                Ok(IdleAction::Work(Some(job))) => {
                    if self.execute(job).await.is_break() {
                        break;
                    }
                    self.idle_reads = 0;
                }
            }
        }
        self.jobs.close();
        while let Some(job) = self.jobs.recv().await {
            job.unsent();
        }
    }

    /// Handle a line read while no command is pending.
    fn idle(
        &mut self,
        read: Result<Option<String>, ConnectionError>,
    ) -> Result<(), DisconnectReason> {
        let line = match read {
            Ok(Some(line)) => line,
            Ok(None) => return Err(DisconnectReason::Closed),
            Err(error) => return Err(DisconnectReason::failed(error)),
        };
        self.idle_reads = self.idle_reads.saturating_add(1);
        self.unsolicited(line)
    }

    /// Take `line`, which answers no command, as [`protocol::unsolicited`]
    /// reads it: drop the late greeting, after which no line is taken for
    /// one, deliver a push, or end the connection.
    fn unsolicited(&mut self, line: String) -> Result<(), DisconnectReason> {
        match protocol::unsolicited(&line, self.socket.late_greeting) {
            Unsolicited::Greeting => self.socket.late_greeting = false,
            Unsolicited::Push(pushed) => self.shared.push(self.id, pushed),
            Unsolicited::Unexpected => return Err(unexpected(line)),
        }
        Ok(())
    }

    /// Wait for the front gate without taking any later job. Socket reads
    /// remain cancel-safe when preparation becomes ready mid-line.
    async fn prepare(&mut self, admission: &mut dyn Admission) -> Result<bool, DisconnectReason> {
        let connection = self.id;
        loop {
            let work = poll_fn(|cx| admission.poll_prepare(connection, cx));
            match next_idle(&mut self.stop, &mut self.socket, work, self.idle_reads).await? {
                IdleAction::Read(read) => self.idle(read)?,
                IdleAction::Work(ready) => return Ok(ready),
            }
        }
    }

    /// Run one job. Breaks when the connection has ended.
    async fn execute(&mut self, job: Job) -> ControlFlow<()> {
        match job {
            Job::Query { command, reply } => {
                if reply.is_closed() {
                    return ControlFlow::Continue(());
                }
                let (result, flow) = self.query(&command).await;
                let _ = reply.send(result);
                flow
            }
            Job::Subscribe {
                subscription,
                stamp,
                reply,
            } => {
                let (result, flow) = self.query(&Command::Subscribe(subscription)).await;
                if matches!(result, Err(Error::Rejected(_))) {
                    self.shared.forget(self.id, subscription, stamp);
                }
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
                flow
            }
            Job::Unsubscribe {
                subscription,
                reply,
            } => {
                let (result, flow) = self.query(&Command::Unsubscribe(subscription)).await;
                let _ = reply.send(result);
                flow
            }
            Job::Function {
                function,
                mut admission,
            } => {
                match self.prepare(admission.as_mut()).await {
                    Ok(true) => {}
                    Ok(false) => return ControlFlow::Continue(()),
                    Err(reason) => {
                        self.shared.end(self.id, reason);
                        return ControlFlow::Break(());
                    }
                }
                if !self.shared.session().is_current(self.id) {
                    return ControlFlow::Break(());
                }
                // The write starts in the same poll as an admitting gate.
                if !admission.admit(self.id) {
                    return ControlFlow::Continue(());
                }
                let command = Command::Function(function);
                let result = self.command(&command, || admission.written()).await;
                let flow = flow_after(&result);
                admission.settle(result);
                flow
            }
        }
    }

    /// Run a command other than `FUNCTION` and give its reply text.
    async fn query(&mut self, command: &Command) -> (Result<String, Error>, ControlFlow<()>) {
        let result = self.command(command, || {}).await;
        let flow = flow_after(&result);
        (delivery::<Infallible>(result).into_result(), flow)
    }

    /// Run one command, calling `written` once its line is written in full.
    /// When the connection ends during it, end it for the client before the
    /// caller is answered, so the caller sees the connection already gone.
    async fn command(
        &mut self,
        command: &Command,
        written: impl FnOnce(),
    ) -> Result<Answer, DisconnectReason> {
        let result = self.exchange(command, written).await;
        if let Err(reason) = &result {
            self.shared.end(self.id, reason.clone());
        }
        result
    }

    /// Write one command, call `written` if the whole of it was written, and
    /// read its answer, routing pushes that arrive first.
    ///
    /// On a connection subscribed to the topic whose pushes have the shape of
    /// the reply, the command is a query: it is written in one write with a
    /// fence, and answered by [`Task::fenced`].
    async fn exchange(
        &mut self,
        command: &Command,
        written: impl FnOnce(),
    ) -> Result<Answer, DisconnectReason> {
        let fence = Fence::new(command, self.socket.topics);
        let line = fence.as_ref().map_or_else(|| command.line(), Fence::line);
        self.write(&line).await?;
        written();
        self.socket.topics.wrote(command);
        let deadline = Deadline::after(self.shared.command_timeout);
        match fence {
            Some(fence) => self.fenced(fence, deadline).await,
            None => self.answer(command, deadline).await,
        }
    }

    /// Write `bytes` in full within the command timeout, unless the client
    /// ends the connection first.
    async fn write(&mut self, bytes: &str) -> Result<(), DisconnectReason> {
        let timeout = self.shared.command_timeout;
        tokio::select! {
            biased;
            wrote = tokio::time::timeout(timeout, self.socket.writer.write_all(bytes.as_bytes())) => {
                match wrote {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(error)) => {
                        Err(DisconnectReason::failed(ConnectionError::WriteFailed(error)))
                    }
                    Err(_) => {
                        Err(DisconnectReason::failed(ConnectionError::WriteTimedOut { timeout }))
                    }
                }
            }
            reason = &mut self.stop => Err(stopped(reason)),
        }
    }

    /// Read the answer to `command`, written alone, by `deadline`. A line
    /// read first that answers no command is taken as
    /// [`Task::unsolicited`] takes it. A pending `VERSION` takes a
    /// `VERSION OK` line as its reply, never as the greeting, which may
    /// still come after it.
    async fn answer(
        &mut self,
        command: &Command,
        deadline: Deadline,
    ) -> Result<Answer, DisconnectReason> {
        loop {
            let line = within(&mut self.stop, deadline, self.socket.read_line()).await?;
            match protocol::read(command, self.socket.topics, &line) {
                Reading::Reply(reply) => {
                    self.socket.topics.acknowledged(command);
                    return Ok(Answer::Reply(reply.to_owned()));
                }
                Reading::Rejected(message) => return Ok(Answer::Rejected(message.to_owned())),
                Reading::Body(length) => {
                    let document = matches!(command, Command::Xml);
                    loop {
                        let read = self.socket.read_framed(length, document);
                        match within(&mut self.stop, deadline, read).await? {
                            Framed::Body(body) => return Ok(Answer::Reply(body)),
                            // The header counts the document alone, so a
                            // line before it answers no command.
                            Framed::Line(line) => self.unsolicited(line)?,
                        }
                    }
                }
                // The line answers no command: only a fenced query reads a
                // push that may also be its reply.
                Reading::Push(_) | Reading::Ambiguous(_) | Reading::Unexpected => {
                    self.unsolicited(line)?;
                }
            }
        }
    }

    /// Read the answer to the query `fence` fences, written with its fence,
    /// by `deadline`: every line through the fence's reply, delivering each
    /// push, the query's reply among them. A second fence, written when a
    /// late greeting may be taken for the first one's reply, has a deadline
    /// of its own.
    async fn fenced(
        &mut self,
        mut fence: Fence<'_>,
        mut deadline: Deadline,
    ) -> Result<Answer, DisconnectReason> {
        loop {
            let line = within(&mut self.stop, deadline, self.socket.read_line()).await?;
            match fence.read(self.socket.late_greeting, &line) {
                Step::Push(_) | Step::Greeting => self.unsolicited(line)?,
                Step::Refused => {}
                Step::Refence => {
                    self.write(&Fence::fence_line()).await?;
                    deadline = Deadline::after(self.shared.command_timeout);
                }
                Step::Answered(answer) => return Ok(answer),
                Step::Unexpected => return Err(unexpected(line)),
            }
        }
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        // The connection has normally ended by now, and every queued job has
        // been answered, which makes this a no-op. It covers a task stopped
        // from outside, such as by its runtime shutting down. The job the
        // task held, which may have been written, is dropped with it, and
        // its caller reports the outcome unknown. The jobs still queued were
        // never written: the connection ends first, so their callers see it
        // gone when they are answered.
        self.shared.end(
            self.id,
            DisconnectReason::failed(ConnectionError::TaskStopped),
        );
        self.jobs.close();
        while let Ok(job) = self.jobs.try_recv() {
            job.unsent();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_commands_answer_or_its_absence_is_its_delivery() {
        let reply = || Ok(Answer::Reply("Completed".to_owned()));
        let rejected = || Ok(Answer::Rejected("Busy".to_owned()));
        let lost = || Err(DisconnectReason::Closed);
        assert!(matches!(
            delivery::<&str>(reply()),
            Delivery::Acknowledged(text) if text == "Completed"
        ));
        assert!(matches!(
            delivery::<&str>(rejected()),
            Delivery::Rejected(text) if text == "Busy"
        ));
        assert!(matches!(
            delivery::<&str>(lost()),
            Delivery::OutcomeUnknown(DisconnectReason::Closed)
        ));
        // A query takes the same outcome as a plain function call does.
        let query = |result| delivery::<Infallible>(result).into_result();
        assert!(matches!(query(reply()), Ok(text) if text == "Completed"));
        assert!(matches!(query(rejected()), Err(Error::Rejected(text)) if text == "Busy"));
        assert!(matches!(
            query(lost()),
            Err(Error::OutcomeUnknown(DisconnectReason::Closed))
        ));
    }
}
