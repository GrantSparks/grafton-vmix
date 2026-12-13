//! A connection to a vMix TCP API, kept by a [`Client`].
//!
//! A [`Client`] has at most one connection at a time. A background task
//! owns the socket: it runs one command at a time, reads its reply, and
//! reads the socket continuously so pushed `TALLY OK` and `ACTS OK` lines
//! and a closed connection are noticed at once. Pushes and connection
//! changes arrive on [`Events`], and [`Client::pushes`] counts the pushes.
//!
//! # Connecting
//!
//! [`Client::connect`] opens a connection, replacing the current one. The
//! latest call wins: a `connect` overtaken by a later `connect` or
//! [`Client::disconnect`] installs nothing and fails with
//! [`Error::Superseded`].
//!
//! With [`ClientBuilder::reconnect`] the client stays connected: `connect`
//! retries until it succeeds, and a connection that is lost (not one ended
//! by `disconnect` or replaced by `connect`) is re-established with backoff,
//! to the endpoint of the latest successful `connect`. Each failed attempt
//! is reported as [`Event::Retrying`].
//!
//! Commands are never queued across connections: while disconnected they
//! fail with [`Error::NotConnected`], so a function cannot run late on a
//! new connection.
//!
//! # Subscriptions
//!
//! Subscriptions belong to the client, not to a connection.
//! [`Client::subscribe`] remembers a subscription until
//! [`Client::unsubscribe`], through `connect`, reconnects and `disconnect`,
//! and every new connection sends the remembered subscriptions before any
//! other command. Subscribing while disconnected only remembers.
//!
//! Every pushed line is delivered as an event. While a connection is
//! subscribed to tally, the reply to [`Client::tally`] has the shape of a
//! push, and so, while it is subscribed to activators, does the reply to
//! [`Client::activator`]. Such a query is written together with `VERSION`,
//! whose reply no push imitates, and every line of its reply's shape read
//! before that reply is delivered as an event, the reply included. The
//! query is answered with the last of them, or with vMix's refusal.
//!
//! # Example
//!
//! ```no_run
//! # async fn example() -> Result<(), grafton_vmix::Error> {
//! use grafton_vmix::client::{Backoff, Client, Event, Subscription};
//!
//! let client = Client::builder().reconnect(Backoff::default()).build();
//! let mut events = client.events();
//! client.subscribe(Subscription::Tally).await?;
//! // With reconnect, this returns once vMix answers, however long it takes.
//! client.connect("192.0.2.10").await?;
//!
//! while let Some(event) = events.recv().await {
//!     if let Event::Tally { tally, .. } = event {
//!         println!("Program: {:?}", tally.program().collect::<Vec<_>>());
//!     }
//! }
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{self, Instant};

use crate::activator::Activator;
use crate::command_text;
use crate::endpoint::Endpoint;
use crate::error::Error;
use crate::function::Function;
use crate::gate::{Delivery, SendGate, Unsent};
use crate::state::State;
use crate::tally::Tally;

use self::connection::{Gated, Job, Opened, Task, queue};
use self::protocol::{Command, Pushed};

pub use crate::error::{ArgumentError, ConnectError, ConnectionError};

mod connection;
mod protocol;
#[cfg(feature = "mcp")]
mod watch;
#[cfg(feature = "mcp")]
pub(crate) use watch::Watch;

/// Default bound on writing a command and on waiting for its reply.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

/// Default bound on opening the TCP connection.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Default wait for vMix's `VERSION OK` greeting on a new connection.
pub const DEFAULT_GREETING_TIMEOUT: Duration = Duration::from_millis(500);

/// Default spacing between the state reads of [`Client::wait_for_state`].
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Shortest spacing between the state reads of [`Client::wait_for_state`].
const MIN_POLL_INTERVAL: Duration = Duration::from_millis(1);

/// Longest deadline the client sets, about 30 years, as tokio's timers read a
/// timeout too long to represent. A longer timeout reads as this one.
const FAR_FUTURE: Duration = Duration::from_secs(86_400 * 365 * 30);

/// Default number of undelivered events kept for each [`Events`] receiver.
pub const DEFAULT_EVENT_CAPACITY: usize = 256;

/// Largest event capacity [`ClientBuilder::event_capacity`] accepts. The
/// buffer is allocated up front, so larger values are reduced to this.
pub const MAX_EVENT_CAPACITY: usize = 1 << 16;

/// Longest line accepted from vMix, in bytes without its line ending. Replies
/// and pushes are short; the long `XML` document is length-prefixed. A longer
/// line ends the connection with [`ConnectionError::TooLong`].
pub const MAX_LINE: usize = 1 << 20;

/// Longest length-prefixed body accepted from vMix, in bytes. A reply that
/// announces a longer one ends the connection with
/// [`ConnectionError::TooLong`].
pub const MAX_BODY: usize = 64 << 20;

/// Identifies one established connection of one [`Client`]. Ids start at 1
/// and rise with every connection the client opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct ConnectionId(NonZeroU64);

impl ConnectionId {
    /// The id of a client's first connection.
    const FIRST: Self = Self(NonZeroU64::MIN);

    /// The id as a number, never 0.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0.get()
    }

    /// The id of the connection after this one. It saturates: every
    /// connection after the one with the largest id has that id too.
    fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl fmt::Display for ConnectionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// An established connection.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct ConnectionInfo {
    /// Which connection this is.
    pub connection: ConnectionId,
    /// The endpoint it was opened to.
    pub endpoint: Endpoint,
    /// The peer's socket address.
    pub peer: SocketAddr,
    /// The client's local socket address.
    pub local: SocketAddr,
    /// The version from vMix's greeting, if one arrived within the greeting
    /// timeout ([`ClientBuilder::greeting_timeout`]).
    pub version: Option<String>,
}

/// Something vMix can push once subscribed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum Subscription {
    /// `SUBSCRIBE TALLY`: a [`Event::Tally`] on every tally change, starting
    /// with the current tally.
    Tally,
    /// `SUBSCRIBE ACTS`: an [`Event::Activator`] on every activator change.
    Activators,
}

/// Retry delays: `initial`, doubling up to `max`.
///
/// [`Client::connect`] makes its first attempt at once and waits `initial`
/// before the second. Re-establishing a lost connection waits `initial`
/// before its first attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(from = "BackoffFields"))]
#[cfg_attr(feature = "schemars", schemars(!from))]
pub struct Backoff {
    #[cfg_attr(feature = "serde", serde(with = "crate::millis"))]
    #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
    initial: Duration,
    #[cfg_attr(feature = "serde", serde(with = "crate::millis"))]
    #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
    #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
    max: Duration,
}

#[cfg(feature = "serde")]
#[derive(serde::Deserialize)]
struct BackoffFields {
    #[serde(with = "crate::millis")]
    initial: Duration,
    #[serde(with = "crate::millis")]
    max: Duration,
}

#[cfg(feature = "serde")]
impl From<BackoffFields> for Backoff {
    fn from(fields: BackoffFields) -> Self {
        Self::new(fields.initial, fields.max)
    }
}

impl Backoff {
    /// The shortest delay: a refused connection fails at once, so a zero
    /// delay would retry in a busy loop.
    pub const MIN_DELAY: Duration = Duration::from_millis(1);

    /// Delays from `initial`, doubling up to `max`.
    ///
    /// An `initial` below [`Backoff::MIN_DELAY`] is raised to it, and a `max`
    /// below `initial` is raised to `initial`.
    #[must_use]
    pub fn new(initial: Duration, max: Duration) -> Self {
        let initial = initial.max(Self::MIN_DELAY);
        Self {
            initial,
            max: max.max(initial),
        }
    }

    /// The first delay.
    #[must_use]
    pub fn initial(self) -> Duration {
        self.initial
    }

    /// The longest delay between attempts.
    #[must_use]
    pub fn max(self) -> Duration {
        self.max
    }

    /// The delay after `delay`: double it, capped at `max`.
    fn next(self, delay: Duration) -> Duration {
        delay.saturating_mul(2).min(self.max)
    }

    /// Every delay in order, without end.
    fn delays(self) -> impl Iterator<Item = Duration> + Send {
        std::iter::successors(Some(self.initial), move |&delay| Some(self.next(delay)))
    }
}

impl Default for Backoff {
    /// One second, doubling up to 30 seconds.
    fn default() -> Self {
        Self::new(Duration::from_secs(1), Duration::from_secs(30))
    }
}

/// Something that happened on the client's connection, as an [`Events`]
/// receiver delivers it.
///
/// With the `serde` feature an event has the crate's JSON form, the errors
/// it carries included, such as `{ "lagged": { "missed": 3 } }`. An I/O
/// error is an object with the name of its
/// [`ErrorKind`](std::io::ErrorKind) variant in camelCase and its message,
/// such as `{ "kind": "connectionRefused", "message": "Connection refused" }`.
/// Every kind stable at the minimum supported Rust version reads back as
/// itself. Other names read as `ErrorKind::Other`.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(
    feature = "serde",
    serde(rename_all = "camelCase", rename_all_fields = "camelCase")
)]
#[non_exhaustive]
pub enum Event {
    /// A connection was established, by [`Client::connect`] or a reconnect.
    Connected(ConnectionInfo),
    /// A connection ended. Every event of that connection is delivered
    /// before this one.
    Disconnected {
        /// The connection that ended.
        connection: ConnectionId,
        /// Why it ended.
        reason: DisconnectReason,
    },
    /// An attempt to connect failed, and the next starts after `retry_in`.
    /// Only a client built with [`ClientBuilder::reconnect`] retries: in
    /// [`Client::connect`], and to re-establish a lost connection.
    Retrying {
        /// Attempts that have failed so far, from 1, in this `connect` call
        /// or for this lost connection.
        attempt: u32,
        /// Delay before the next attempt.
        #[cfg_attr(feature = "serde", serde(with = "crate::millis"))]
        #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
        #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
        retry_in: Duration,
        /// Why the attempt failed.
        error: Arc<ConnectError>,
    },
    /// vMix pushed a tally.
    Tally {
        /// The connection it was read on.
        connection: ConnectionId,
        /// Its position among the tally pushes the client has counted, from
        /// 1: the value [`Client::pushes`] reports for
        /// [`Subscription::Tally`] once it is counted. Ordinals continue
        /// across reconnects.
        ordinal: u64,
        /// The tally.
        tally: Tally,
    },
    /// vMix pushed an activator change.
    Activator {
        /// The connection it was read on.
        connection: ConnectionId,
        /// Its position among the activator pushes the client has counted,
        /// from 1: the value [`Client::pushes`] reports for
        /// [`Subscription::Activators`] once it is counted. Ordinals
        /// continue across reconnects.
        ordinal: u64,
        /// The activator change.
        activator: Activator,
    },
    /// This receiver fell behind, and `missed` events were dropped before
    /// it read them. The events after them arrive as usual.
    ///
    /// To resynchronise, read lifecycle state again with
    /// [`Client::connection`]: a connection change may be among the events
    /// missed. The push position comes from the next push of each
    /// subscription: its `connection` is the connection the stream is on,
    /// and the gap between its `ordinal` and the last one this receiver
    /// processed is the number of pushes of that subscription missed. The
    /// receiver has caught up with a subscription when a push's `ordinal`
    /// equals [`Client::pushes`] of that subscription.
    Lagged {
        /// How many events this receiver missed, at least 1.
        missed: u64,
    },
}

/// Why a connection ended.
///
/// It is also the cause carried by [`Error::OutcomeUnknown`] and
/// [`Delivery::OutcomeUnknown`]: a command with no reply always ends the
/// connection, so why the connection ended is why there was no reply.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum DisconnectReason {
    /// The client closed it: [`Client::disconnect`] was called, or the last
    /// [`Client`] clone was dropped.
    Requested,
    /// [`Client::connect`] replaced it with a new connection.
    Replaced,
    /// vMix closed it.
    Closed,
    /// It failed as the error says, and the client closed it.
    Failed(Arc<ConnectionError>),
}

impl DisconnectReason {
    fn failed(error: ConnectionError) -> Self {
        Self::Failed(Arc::new(error))
    }
}

impl fmt::Display for DisconnectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Requested => "the client closed the connection",
            Self::Replaced => "the client replaced the connection",
            Self::Closed => "vMix closed the connection",
            Self::Failed(_) => "the connection failed",
        })
    }
}

impl std::error::Error for DisconnectReason {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Failed(error) => Some(&**error),
            Self::Requested | Self::Replaced | Self::Closed => None,
        }
    }
}

/// Receives the client's [`Event`]s. Each receiver gets every event sent
/// after it was created.
#[derive(Debug)]
pub struct Events {
    receiver: broadcast::Receiver<Event>,
}

impl Events {
    /// The next event, or `None` once the client has been dropped.
    pub async fn recv(&mut self) -> Option<Event> {
        match self.receiver.recv().await {
            Ok(event) => Some(event),
            Err(broadcast::error::RecvError::Lagged(missed)) => Some(Event::Lagged { missed }),
            Err(broadcast::error::RecvError::Closed) => None,
        }
    }
}

/// Settings for a [`Client`].
#[derive(Debug, Clone)]
#[must_use]
pub struct ClientBuilder {
    command_timeout: Duration,
    connect_timeout: Duration,
    greeting_timeout: Duration,
    poll_interval: Duration,
    reconnect: Option<Backoff>,
    event_capacity: usize,
}

impl Default for ClientBuilder {
    fn default() -> Self {
        Self {
            command_timeout: DEFAULT_COMMAND_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            greeting_timeout: DEFAULT_GREETING_TIMEOUT,
            poll_interval: DEFAULT_POLL_INTERVAL,
            reconnect: None,
            event_capacity: DEFAULT_EVENT_CAPACITY,
        }
    }
}

impl ClientBuilder {
    /// Bound on writing a command and, separately, on waiting for its reply.
    /// A timeout ends the connection. Defaults to
    /// [`DEFAULT_COMMAND_TIMEOUT`].
    pub fn command_timeout(mut self, timeout: Duration) -> Self {
        self.command_timeout = timeout;
        self
    }

    /// Bound on opening the TCP connection: resolving the host and
    /// connecting. The wait for vMix's greeting that follows is bounded
    /// separately, by [`greeting_timeout`](Self::greeting_timeout). Defaults
    /// to [`DEFAULT_CONNECT_TIMEOUT`].
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// How long a new connection waits for vMix's `VERSION OK` greeting
    /// before it is used without one, with [`ConnectionInfo::version`] left
    /// `None`. A greeting that arrives later is recognised and dropped.
    /// Defaults to [`DEFAULT_GREETING_TIMEOUT`].
    pub fn greeting_timeout(mut self, timeout: Duration) -> Self {
        self.greeting_timeout = timeout;
        self
    }

    /// How long [`Client::wait_for_state`] waits after a read before it
    /// starts the next, at least 1 ms: shorter intervals read as 1 ms.
    /// Defaults to [`DEFAULT_POLL_INTERVAL`].
    pub fn poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval.max(MIN_POLL_INTERVAL);
        self
    }

    /// Keep the client connected, retrying with this backoff:
    /// [`Client::connect`] retries until it succeeds, and a lost connection
    /// is re-established. Without it, `connect` makes one attempt and a lost
    /// connection stays lost.
    pub fn reconnect(mut self, backoff: Backoff) -> Self {
        self.reconnect = Some(backoff);
        self
    }

    /// How many undelivered events each [`Events`] receiver keeps before it
    /// reports [`Event::Lagged`], from 1 to [`MAX_EVENT_CAPACITY`]. Values
    /// outside that range are clamped to it.
    pub fn event_capacity(mut self, capacity: usize) -> Self {
        self.event_capacity = capacity.clamp(1, MAX_EVENT_CAPACITY);
        self
    }

    /// Create the client, disconnected.
    #[must_use]
    pub fn build(self) -> Client {
        let (events, _) = broadcast::channel(self.event_capacity);
        let shared = Arc::new(Shared {
            command_timeout: self.command_timeout,
            connect_timeout: self.connect_timeout,
            greeting_timeout: self.greeting_timeout,
            poll_interval: self.poll_interval,
            reconnect: self.reconnect,
            events,
            pushes: Pushes::default(),
            session: Mutex::new(Session::default()),
        });
        Client {
            handle: Arc::new(Handle { shared }),
        }
    }
}

/// State shared by a client's clones and its tasks.
struct Shared {
    command_timeout: Duration,
    connect_timeout: Duration,
    greeting_timeout: Duration,
    poll_interval: Duration,
    reconnect: Option<Backoff>,
    events: broadcast::Sender<Event>,
    pushes: Pushes,
    session: Mutex<Session>,
}

/// Pushes delivered so far, by subscription, across every connection: see
/// [`Client::pushes`].
#[derive(Default)]
struct Pushes {
    tally: AtomicU64,
    activators: AtomicU64,
}

impl Pushes {
    fn counter(&self, subscription: Subscription) -> &AtomicU64 {
        match subscription {
            Subscription::Tally => &self.tally,
            Subscription::Activators => &self.activators,
        }
    }

    /// Count one push, returning its ordinal: the new count. Call before its
    /// event is sent.
    fn count(&self, subscription: Subscription) -> u64 {
        // Relaxed is enough: a count only rises, and the event channel orders
        // this increment before anything a receiver does once it has taken
        // the event.
        self.counter(subscription).fetch_add(1, Ordering::Relaxed) + 1
    }

    fn get(&self, subscription: Subscription) -> u64 {
        self.counter(subscription).load(Ordering::Relaxed)
    }
}

/// The mutable part of [`Shared`]. Every event is sent while this is
/// locked, so the order of events matches the order of state changes. No
/// user code runs while it is locked.
#[derive(Default)]
struct Session {
    current: Option<Current>,
    /// Where reconnects go: the endpoint of the latest connection
    /// established.
    endpoint: Option<Endpoint>,
    /// Remembered subscriptions, in the order they were first made.
    subscriptions: Vec<Remembered>,
    #[cfg(feature = "mcp")]
    watches: watch::Watches,
    /// Subscribe calls so far, which stamp the remembered subscriptions.
    stamps: u64,
    /// The latest connection established, current or not.
    latest: Option<ConnectionId>,
    /// Changes with every connect and disconnect and when a reconnect loop
    /// starts. A connect attempt or reconnect loop of an older generation
    /// must not install its connection.
    generation: u64,
    /// The latest generation's `connect` call or reconnect loop, while it
    /// is establishing the next connection.
    establishing: Establishing,
}

/// What is establishing a client's next connection: nothing, a `connect`
/// call or a reconnect loop. Each of them starts a generation, superseding
/// the one before, so there is never more than one.
#[derive(Default)]
enum Establishing {
    /// Nothing.
    #[default]
    Idle,
    /// A `connect` call in flight, told it has been superseded when the
    /// sender is dropped.
    Connect(oneshot::Sender<()>),
    /// A reconnect loop, aborted when it is superseded.
    Reconnect(JoinHandle<()>),
}

/// A remembered subscription, stamped by the latest subscribe call for it.
struct Remembered {
    subscription: Subscription,
    stamp: u64,
}

/// The current connection, as seen from the client. Taking it out of the
/// session with [`Shared::detach`] ends the connection: dropping it stops
/// the I/O task, which is first told why.
struct Current {
    info: ConnectionInfo,
    jobs: mpsc::UnboundedSender<Job>,
    /// Tells the I/O task why the client ended the connection.
    stop: oneshot::Sender<DisconnectReason>,
    /// Resolves once the I/O task has finished with the socket.
    done: oneshot::Receiver<()>,
}

impl Session {
    /// Start a new generation: stop any reconnect loop, and tell the
    /// `connect` call in flight, if any, that it has been superseded.
    fn supersede(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        match std::mem::take(&mut self.establishing) {
            Establishing::Idle => {}
            Establishing::Connect(superseded) => drop(superseded),
            Establishing::Reconnect(task) => task.abort(),
        }
        self.generation
    }

    fn is_current(&self, id: ConnectionId) -> bool {
        self.current
            .as_ref()
            .is_some_and(|current| current.info.connection == id)
    }

    /// Remember `subscription` for a new subscribe call, and give the call's
    /// stamp.
    fn remember(&mut self, subscription: Subscription) -> u64 {
        self.stamps = self.stamps.wrapping_add(1);
        let stamp = self.stamps;
        match self
            .subscriptions
            .iter_mut()
            .find(|remembered| remembered.subscription == subscription)
        {
            Some(remembered) => remembered.stamp = stamp,
            None => self.subscriptions.push(Remembered {
                subscription,
                stamp,
            }),
        }
        stamp
    }

    /// Update the application's interest under the same lock used by
    /// temporary listeners, reconnects and the TCP job queue.
    fn subscription(&mut self, subscription: Subscription, enable: bool) -> Option<Reply> {
        #[cfg(feature = "mcp")]
        if self.watches.set_application(subscription, enable) && !enable {
            return None;
        }
        if enable {
            self.subscribe(subscription)
        } else {
            self.unsubscribe(subscription)
        }
    }

    fn subscribe(&mut self, subscription: Subscription) -> Option<Reply> {
        let stamp = self.remember(subscription);
        let current = self.current.as_ref()?;
        let (reply, answer) = oneshot::channel();
        let job = Job::Subscribe {
            subscription,
            stamp,
            reply: Some(reply),
        };
        queue(&current.jobs, job);
        Some(answer)
    }

    fn unsubscribe(&mut self, subscription: Subscription) -> Option<Reply> {
        self.subscriptions
            .retain(|remembered| remembered.subscription != subscription);
        let current = self.current.as_ref()?;
        let (reply, answer) = oneshot::channel();
        let job = Job::Unsubscribe {
            subscription,
            reply,
        };
        queue(&current.jobs, job);
        Some(answer)
    }
}

impl Shared {
    fn session(&self) -> MutexGuard<'_, Session> {
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Send an event; call with the session locked.
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// Count and emit a push from connection `id`, unless that connection
    /// has ended. Called by the connection's I/O task as it reads the push.
    fn push(&self, id: ConnectionId, pushed: Pushed) {
        let session = self.session();
        if session.is_current(id) {
            let ordinal = self.pushes.count(pushed.subscription());
            self.emit(match pushed {
                Pushed::Tally(tally) => Event::Tally {
                    connection: id,
                    ordinal,
                    tally,
                },
                Pushed::Activator(activator) => Event::Activator {
                    connection: id,
                    ordinal,
                    activator,
                },
            });
        }
    }

    /// Open a connection to `endpoint`, retrying after each failure, with
    /// the next of `delays`, until one opens, the delays run out or a later
    /// generation supersedes `generation`. Each retried failure is reported.
    async fn establish(
        &self,
        generation: u64,
        endpoint: &Endpoint,
        mut delays: impl Iterator<Item = Duration> + Send,
    ) -> Result<Opened, Error> {
        let mut attempt: u32 = 0;
        loop {
            attempt = attempt.saturating_add(1);
            let opened =
                connection::open(endpoint, self.connect_timeout, self.greeting_timeout).await;
            let error = match opened {
                Ok(opened) => return Ok(opened),
                Err(error) => error,
            };
            let Some(delay) = delays.next() else {
                return Err(error.into());
            };
            {
                let session = self.session();
                if session.generation != generation {
                    return Err(Error::Superseded);
                }
                self.emit(Event::Retrying {
                    attempt,
                    retry_in: delay,
                    error: Arc::new(error),
                });
            }
            tokio::time::sleep(delay).await;
        }
    }

    /// Make `opened` the current connection, replacing any other, unless a
    /// later generation supersedes `generation`. The remembered
    /// subscriptions are queued on it before anything else can be.
    fn install(
        self: &Arc<Self>,
        generation: u64,
        opened: Opened,
        endpoint: Endpoint,
    ) -> Result<ConnectionInfo, Error> {
        let (info, task) = {
            let mut session = self.session();
            if session.generation != generation {
                return Err(Error::Superseded);
            }
            session.establishing = Establishing::Idle;
            self.detach(&mut session, DisconnectReason::Replaced);
            let id = session
                .latest
                .map_or(ConnectionId::FIRST, ConnectionId::next);
            session.latest = Some(id);
            let info = ConnectionInfo {
                connection: id,
                endpoint: endpoint.clone(),
                peer: opened.peer,
                local: opened.local,
                version: opened.version,
            };
            session.endpoint = Some(endpoint);
            let (jobs, queued) = mpsc::unbounded_channel();
            for remembered in &session.subscriptions {
                let job = Job::Subscribe {
                    subscription: remembered.subscription,
                    stamp: remembered.stamp,
                    reply: None,
                };
                queue(&jobs, job);
            }
            let (stop, stopped) = oneshot::channel();
            let (finished, done) = oneshot::channel();
            let task = Task::new(
                Arc::clone(self),
                id,
                opened.socket,
                queued,
                stopped,
                finished,
            );
            session.current = Some(Current {
                info: info.clone(),
                jobs,
                stop,
                done,
            });
            self.emit(Event::Connected(info.clone()));
            (info, task)
        };
        tokio::spawn(task.run());
        Ok(info)
    }

    /// Take the current connection out of the session for `reason`, report
    /// that it ended, and tell its task why. The result resolves once the
    /// task has finished with the socket.
    fn detach(
        &self,
        session: &mut Session,
        reason: DisconnectReason,
    ) -> Option<oneshot::Receiver<()>> {
        let Current {
            info, stop, done, ..
        } = session.current.take()?;
        self.emit(Event::Disconnected {
            connection: info.connection,
            reason: reason.clone(),
        });
        let _ = stop.send(reason);
        Some(done)
    }

    /// End the current connection at the client's request, stop
    /// reconnecting, and supersede any `connect` in flight.
    fn close(&self) -> Option<oneshot::Receiver<()>> {
        let mut session = self.session();
        session.supersede();
        self.detach(&mut session, DisconnectReason::Requested)
    }

    /// End connection `id` for `reason` if it is still current, and
    /// reconnect unless a `connect` call is already establishing the next
    /// connection.
    fn end(self: &Arc<Self>, id: ConnectionId, reason: DisconnectReason) {
        let mut session = self.session();
        if !session.is_current(id) {
            return;
        }
        self.detach(&mut session, reason);
        if !matches!(session.establishing, Establishing::Connect(_)) {
            self.start_reconnect(&mut session);
        }
    }

    /// A `connect` call of `generation` has finished or been dropped. If it
    /// was not superseded and left no connection, go back to reconnecting.
    fn abandon(self: &Arc<Self>, generation: u64) {
        let mut session = self.session();
        if session.generation != generation {
            return;
        }
        session.establishing = Establishing::Idle;
        if session.current.is_none() {
            self.start_reconnect(&mut session);
        }
    }

    /// Start a reconnect loop when reconnecting is enabled and a connection
    /// has been established before.
    fn start_reconnect(self: &Arc<Self>, session: &mut Session) {
        let (Some(backoff), Some(endpoint)) = (self.reconnect, session.endpoint.clone()) else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let generation = session.supersede();
        let shared = Arc::clone(self);
        session.establishing = Establishing::Reconnect(
            runtime.spawn(reconnect(shared, generation, endpoint, backoff)),
        );
    }

    /// The queue of the current connection.
    fn jobs(&self) -> Option<mpsc::UnboundedSender<Job>> {
        self.session()
            .current
            .as_ref()
            .map(|current| current.jobs.clone())
    }

    /// Send a command other than `FUNCTION` and `SUBSCRIBE` and wait for its
    /// reply text.
    async fn query(&self, command: Command) -> Result<String, Error> {
        let jobs = self.jobs().ok_or(Error::NotConnected)?;
        query(&jobs, command).await
    }

    /// vMix refused a `SUBSCRIBE` that connection `id` sent with `stamp`:
    /// forget the subscription, unless it has been sent again since, by a
    /// later subscribe call or on a newer connection.
    fn forget(&self, id: ConnectionId, subscription: Subscription, stamp: u64) {
        let mut session = self.session();
        if session.latest == Some(id) {
            session.subscriptions.retain(|remembered| {
                remembered.subscription != subscription || remembered.stamp != stamp
            });
        }
    }
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let connection = self
            .session()
            .current
            .as_ref()
            .map(|current| current.info.clone());
        f.debug_struct("Shared")
            .field("connection", &connection)
            .field("command_timeout", &self.command_timeout)
            .field("connect_timeout", &self.connect_timeout)
            .field("greeting_timeout", &self.greeting_timeout)
            .field("poll_interval", &self.poll_interval)
            .field("reconnect", &self.reconnect)
            .finish_non_exhaustive()
    }
}

/// Send a query on this specific connection and wait for its reply text.
async fn query(jobs: &mpsc::UnboundedSender<Job>, command: Command) -> Result<String, Error> {
    let (reply, answer) = oneshot::channel();
    queue(jobs, Job::Query { command, reply });
    answered(answer).await
}

/// Read and validate state on a specific connection.
async fn query_strict_state(jobs: &mpsc::UnboundedSender<Job>) -> Result<State, Error> {
    Ok(State::parse_strict(&query(jobs, Command::Xml).await?)?)
}

type Reply = oneshot::Receiver<Result<String, Error>>;

async fn subscription_result(answer: Option<Reply>) -> Result<(), Error> {
    match answer {
        Some(reply) => answered(reply).await.map(drop),
        None => Ok(()),
    }
}

/// The reply text to a queued command. The I/O task answers every command
/// it takes, and a task stopped from outside answers those still queued as
/// never sent. So a reply dropped unanswered means the task was stopped
/// while it held the command, which may have been written.
async fn answered(answer: Reply) -> Result<String, Error> {
    answer.await.unwrap_or_else(|_| {
        Err(Error::OutcomeUnknown(DisconnectReason::failed(
            ConnectionError::TaskStopped,
        )))
    })
}

/// The instant `timeout` from now, with a timeout longer than
/// [`FAR_FUTURE`] read as that, so no timeout overflows the clock.
fn deadline_after(timeout: Duration) -> Instant {
    Instant::now() + timeout.min(FAR_FUTURE)
}

/// Re-establish a lost connection to `endpoint`: wait, try, and back off
/// until a connection is made or a later generation supersedes the loop.
async fn reconnect(shared: Arc<Shared>, generation: u64, endpoint: Endpoint, backoff: Backoff) {
    tokio::time::sleep(backoff.initial).await;
    let delays = backoff.delays().skip(1);
    if let Ok(opened) = shared.establish(generation, &endpoint, delays).await {
        // Superseded by a later call if it fails, which changes nothing.
        let _ = shared.install(generation, opened, endpoint);
    }
}

/// A `connect` call in flight, from the start of its generation. However the
/// call ends, dropping this hands the session back: see [`Shared::abandon`].
struct Attempt<'a> {
    shared: &'a Arc<Shared>,
    generation: u64,
    /// Resolves when a later call supersedes this one.
    superseded: oneshot::Receiver<()>,
}

impl<'a> Attempt<'a> {
    /// Start a generation for a `connect` call, superseding any other.
    fn begin(shared: &'a Arc<Shared>) -> Self {
        let (connecting, superseded) = oneshot::channel();
        let mut session = shared.session();
        let generation = session.supersede();
        session.establishing = Establishing::Connect(connecting);
        Self {
            shared,
            generation,
            superseded,
        }
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        self.shared.abandon(self.generation);
    }
}

/// Held only by [`Client`] clones: dropping the last one ends the
/// connection. Tasks hold [`Shared`] and never keep the client alive.
#[derive(Debug)]
struct Handle {
    shared: Arc<Shared>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        drop(self.shared.close());
    }
}

/// A vMix TCP API client. Cheap to clone; clones share one connection.
/// The connection closes when the last clone is dropped.
#[derive(Debug, Clone)]
pub struct Client {
    handle: Arc<Handle>,
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    /// A disconnected client with default settings and no reconnect.
    #[must_use]
    pub fn new() -> Self {
        ClientBuilder::default().build()
    }

    /// Settings for a client.
    pub fn builder() -> ClientBuilder {
        ClientBuilder::default()
    }

    /// Open a connection to `endpoint`, make it the current connection in
    /// place of any other, and return its [`ConnectionInfo`]. Without
    /// [`ClientBuilder::reconnect`] it makes one attempt; with it, it retries
    /// until it connects. Each attempt is bounded by the
    /// [connect timeout](ClientBuilder::connect_timeout), and then waits up
    /// to the [greeting timeout](ClientBuilder::greeting_timeout) for vMix's
    /// greeting.
    ///
    /// `endpoint` is anything that converts to an [`Endpoint`]: `"host"` or
    /// `"host:port"` (the port defaults to 8099), a `(host, port)` pair, a
    /// [`SocketAddr`], or an `Endpoint` or reference to one.
    ///
    /// The latest call wins: a later `connect` or
    /// [`disconnect`](Self::disconnect) supersedes this call until it has
    /// installed its connection, and it then fails with
    /// [`Error::Superseded`] having changed nothing. Once its connection is
    /// established, the endpoint becomes the one reconnects use and the
    /// remembered subscriptions are sent on it before any other command.
    ///
    /// Without [`ClientBuilder::reconnect`], `connect` makes one attempt; if
    /// it fails, the current connection, if any, is kept.
    ///
    /// With reconnect, `connect` keeps the client connected from the start:
    /// each failed attempt is reported as [`Event::Retrying`] and retried
    /// after the backoff, until one succeeds or the call is superseded or
    /// dropped. So it waits until connected, however long that takes; wrap
    /// it in [`tokio::time::timeout`] to bound the wait. While it is in
    /// flight, a loss of the current connection starts no reconnect to the
    /// old endpoint, since this call is establishing the next connection. If
    /// the call is dropped before it connects, the client is left as it
    /// was: without a connection, it goes back to reconnecting to the
    /// endpoint of the latest connection established, if there was one.
    ///
    /// # Errors
    ///
    /// [`Error::Endpoint`] when `endpoint` is invalid, [`Error::Superseded`]
    /// as above, and, without reconnect, [`Error::Connect`] when the
    /// connection cannot be opened within the connect timeout or closes
    /// before its greeting.
    pub async fn connect<E>(&self, endpoint: E) -> Result<ConnectionInfo, Error>
    where
        E: TryInto<Endpoint>,
        Error: From<E::Error>,
    {
        let endpoint = endpoint.try_into()?;
        let shared = self.shared();
        let mut attempt = Attempt::begin(shared);
        let delays = shared.reconnect.into_iter().flat_map(Backoff::delays);
        let opened = tokio::select! {
            biased;
            _ = &mut attempt.superseded => return Err(Error::Superseded),
            opened = shared.establish(attempt.generation, &endpoint, delays) => opened?,
        };
        shared.install(attempt.generation, opened, endpoint)
    }

    /// Close the current connection, if any, stop reconnecting, and
    /// supersede any [`connect`](Self::connect) in flight. Returns once the
    /// connection's socket is closed. Subscriptions stay remembered.
    pub async fn disconnect(&self) {
        if let Some(done) = self.shared().close() {
            let _ = done.await;
        }
    }

    /// The current connection.
    #[must_use]
    pub fn connection(&self) -> Option<ConnectionInfo> {
        self.shared()
            .session()
            .current
            .as_ref()
            .map(|current| current.info.clone())
    }

    /// A receiver for events from now on.
    #[must_use]
    pub fn events(&self) -> Events {
        Events {
            receiver: self.shared().events.subscribe(),
        }
    }

    /// The number of pushes of `subscription` the client has delivered as
    /// events in its lifetime, across all its connections, from 0:
    /// `TALLY OK` pushes for [`Subscription::Tally`], `ACTS OK` pushes for
    /// [`Subscription::Activators`]. It is also the `ordinal` of the latest
    /// of them. A single atomic load.
    ///
    /// An event carries the value this reaches when its push is counted, so
    /// a receiver holding an event with
    /// `ordinal == client.pushes(subscription)` has seen every push counted
    /// so far.
    ///
    /// Compare two readings to tell whether a push arrived between them. The
    /// connection's I/O task counts each push as it reads it, before sending
    /// its [`Event::Tally`] or [`Event::Activator`], so a caller that has
    /// received the event reads a count that includes it, and a caller
    /// answered by a command reads a count that includes every push read
    /// before the command was answered.
    ///
    /// The pushes counted are exactly those delivered as events, whatever
    /// their timing. The `TALLY OK` that follows `SUBSCRIBE TALLY` is one:
    /// it carries the current tally. On a connection that has sent
    /// `SUBSCRIBE TALLY`, until vMix acknowledges its `UNSUBSCRIBE TALLY`,
    /// the reply to [`Client::tally`] is delivered and counted like a push,
    /// because it cannot be told apart from one; so, on a connection that has
    /// sent `SUBSCRIBE ACTS`, is the reply to [`Client::activator`]. On any
    /// other connection those replies are neither delivered nor counted. Nor
    /// are a malformed push, which ends the connection, and a push read on a
    /// connection the client has already ended.
    ///
    /// ```no_run
    /// # async fn example(client: grafton_vmix::Client) -> Result<(), grafton_vmix::Error> {
    /// use grafton_vmix::{Function, Subscription};
    ///
    /// let before = client.pushes(Subscription::Tally);
    /// client.function(Function::cut()).await?;
    /// if client.pushes(Subscription::Tally) != before {
    ///     // A tally push arrived while the cut was in flight.
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn pushes(&self, subscription: Subscription) -> u64 {
        self.shared().pushes.get(subscription)
    }

    /// Send a function and wait for vMix to acknowledge it. Returns the text
    /// after `FUNCTION OK`.
    ///
    /// [`Error::disposition`] reports whether a failed send was written.
    ///
    /// # Errors
    ///
    /// [`Error::Rejected`] when vMix answers `ER`; otherwise
    /// [`Error::NotConnected`], [`Error::ConnectionEnded`] or
    /// [`Error::OutcomeUnknown`].
    pub async fn function(&self, function: impl Into<Function>) -> Result<String, Error> {
        self.function_gated(function, ()).await.into_result()
    }

    /// Send a function under a [`SendGate`] and report exactly what
    /// happened to it. Use `()` to send without an admission check.
    /// See the [`gate`](crate::gate) module.
    ///
    /// The gate is in the send's charge from this call on, and is settled
    /// exactly once. The returned future is lazy: the send is queued on the
    /// connection current when it is first polled, and dropping it before
    /// then sends nothing and settles the gate as unsent. It holds a clone
    /// of the client, so it can be spawned, and keeps the connection open
    /// until it completes.
    pub fn function_gated<G: SendGate>(
        &self,
        function: impl Into<Function>,
        gate: G,
    ) -> impl Future<Output = Delivery<G::Refusal>> + Send + 'static {
        let function = function.into();
        let client = self.clone();
        let (mut gated, delivery) = Gated::new(gate);
        async move {
            match client.shared().jobs() {
                Some(jobs) => {
                    let admission = Box::new(gated);
                    queue(
                        &jobs,
                        Job::Function {
                            function,
                            admission,
                        },
                    );
                }
                None => gated.finish(Delivery::Unsent(Unsent::NotConnected)),
            }
            // The guard always answers; a lost answer could only mean a send
            // dropped mid-exchange.
            delivery.await.unwrap_or_else(|_| {
                Delivery::OutcomeUnknown(DisconnectReason::failed(ConnectionError::TaskStopped))
            })
        }
    }

    /// The raw `XML` state document.
    ///
    /// # Errors
    ///
    /// Fails on a connection error or an `ER` reply.
    pub async fn xml(&self) -> Result<String, Error> {
        self.shared().query(Command::Xml).await
    }

    /// The parsed state document.
    ///
    /// # Errors
    ///
    /// As [`Client::xml`], or [`Error::State`] when the reply is not a state
    /// document (see [`State::parse`]).
    pub async fn state(&self) -> Result<State, Error> {
        Ok(State::parse(&self.xml().await?)?)
    }

    /// Read and validate the state document with [`State::parse_strict`].
    ///
    /// # Errors
    ///
    /// As [`Client::xml`], or [`Error::State`] when the reply fails validation.
    pub async fn state_strict(&self) -> Result<State, Error> {
        let jobs = self.shared().jobs().ok_or(Error::NotConnected)?;
        query_strict_state(&jobs).await
    }

    /// Read the state document on the current connection, validated as
    /// [`Client::state_strict`] reads it, until `predicate` accepts one, and
    /// return that state. Gives up once `timeout` has passed since the call.
    ///
    /// The first read starts at once. Each later read starts the
    /// [poll interval](ClientBuilder::poll_interval) after the previous one
    /// finished. One deadline, `timeout` from the call, bounds every read
    /// and every interval. All reads go to the connection current at the
    /// call: the wait fails if that connection ends. An `ER` reply or a
    /// document [`State::parse_strict`] rejects is skipped, and the next
    /// read follows.
    ///
    /// This is useful after a function whose acknowledgment precedes its
    /// effect. Only state reads are issued. A read that has been written may
    /// finish after the wait expires so the client can keep using the
    /// connection. A read that has not been written when the wait ends is
    /// never written.
    ///
    /// # Errors
    ///
    /// [`Error::NotConnected`] when the client has no connection,
    /// [`Error::ConnectionEnded`] or [`Error::OutcomeUnknown`] when the
    /// connection ends, and [`Error::WaitTimedOut`] when `timeout` passes
    /// first, with the last valid state read, if any, and the error of the
    /// last completed read if it was skipped.
    ///
    /// ```no_run
    /// # async fn example(client: grafton_vmix::Client) -> Result<(), grafton_vmix::Error> {
    /// use std::time::Duration;
    /// use grafton_vmix::Function;
    ///
    /// client.function(Function::cut_direct(3)).await?;
    /// let state = client
    ///     .wait_for_state(Duration::from_secs(2), |state| state.program == Some(3))
    ///     .await?;
    /// assert_eq!(state.program, Some(3));
    /// # Ok(())
    /// # }
    /// ```
    pub async fn wait_for_state(
        &self,
        timeout: Duration,
        mut predicate: impl FnMut(&State) -> bool,
    ) -> Result<State, Error> {
        let deadline = deadline_after(timeout);
        let shared = self.shared();
        let (connection, jobs) = shared
            .session()
            .current
            .as_ref()
            .map(|current| (current.info.connection, current.jobs.clone()))
            .ok_or(Error::NotConnected)?;
        let ensure_current = || {
            shared
                .session()
                .is_current(connection)
                .then_some(())
                .ok_or(Error::ConnectionEnded)
        };
        let interval = shared.poll_interval;
        let mut last = None;
        let mut skipped = None;
        loop {
            ensure_current()?;
            if Instant::now() >= deadline {
                break;
            }
            let read = match time::timeout_at(deadline, query_strict_state(&jobs)).await {
                Ok(Ok(state)) => Ok(state),
                Ok(Err(error @ (Error::Rejected(_) | Error::State(_)))) => Err(error),
                Ok(Err(error)) => return Err(error),
                Err(_) => {
                    ensure_current()?;
                    break;
                }
            };
            ensure_current()?;
            if Instant::now() >= deadline {
                break;
            }
            match read {
                Ok(state) => {
                    let accepted = predicate(&state);
                    ensure_current()?;
                    if accepted && Instant::now() < deadline {
                        return Ok(state);
                    }
                    last = Some(state);
                    skipped = None;
                }
                Err(error) => skipped = Some(error),
            }
            let now = Instant::now();
            let next_poll = now + interval.min(deadline.saturating_duration_since(now));
            tokio::select! {
                biased;
                () = jobs.closed() => return Err(Error::ConnectionEnded),
                () = time::sleep_until(next_poll) => {}
            }
        }
        Err(Error::WaitTimedOut {
            timeout,
            last: last.map(Box::new),
            skipped: skipped.map(Box::new),
        })
    }

    /// One value from the state document by path, such as
    /// `vmix/inputs/input[1]/@title`.
    ///
    /// # Errors
    ///
    /// Fails when the path contains CR or LF, on a connection error, or on
    /// an `ER` reply.
    pub async fn xml_text(&self, path: &str) -> Result<String, Error> {
        command_text::payload(path).map_err(|fault| ArgumentError::new("XMLTEXT path", fault))?;
        self.shared().query(Command::XmlText(path.to_owned())).await
    }

    /// vMix's version.
    ///
    /// # Errors
    ///
    /// Fails on a connection error or an `ER` reply.
    pub async fn version(&self) -> Result<String, Error> {
        self.shared().query(Command::Version).await
    }

    /// The current tally: vMix's reply to `TALLY` or, on a connection
    /// subscribed to tally, a tally vMix pushed after that reply. It is never
    /// older than the reply.
    ///
    /// On a connection subscribed to tally, the reply cannot be told apart
    /// from a pushed tally, so `VERSION` is written with the query as a
    /// fence, and every tally line read before the fence's reply, the reply
    /// included, is delivered as an [`Event::Tally`], and the last of them
    /// is returned. [`State::tally`] gives a tally from one consistent
    /// document.
    ///
    /// # Errors
    ///
    /// Fails on a connection error, an `ER` reply or invalid digits. On a
    /// connection subscribed to tally, a tally line with invalid digits ends
    /// the connection, as any malformed push does.
    pub async fn tally(&self) -> Result<Tally, Error> {
        let digits = self.shared().query(Command::Tally).await?;
        Ok(Tally::parse(&digits)?)
    }

    /// The current value of the activator `name`, such as `Input` or
    /// `InputPreview`: vMix's reply to `ACTS name` or, on a connection
    /// subscribed to activators, a change of that activator vMix pushed
    /// after that reply.
    ///
    /// On a connection subscribed to activators, the reply cannot be told
    /// apart from a pushed change of this activator, so `VERSION` is written
    /// with the query as a fence, and every activator line read before the
    /// fence's reply, the reply included, is delivered as an
    /// [`Event::Activator`]. The last of them that names this activator is
    /// returned, and a change pushed after the reply can be a deactivation
    /// whose matching activation comes later. Either way it is
    /// also the last event of this activator delivered before the call
    /// returns, so the value and the events agree.
    ///
    /// # Errors
    ///
    /// Fails when the name is not a single token, on a connection error, or
    /// on an `ER` reply (vMix answers `ER No Input` when the activator has
    /// no value).
    pub async fn activator(&self, name: &str) -> Result<Activator, Error> {
        command_text::token(name).map_err(|fault| ArgumentError::new("activator name", fault))?;
        let fields = self
            .shared()
            .query(Command::Activator(name.to_owned()))
            .await?;
        Ok(Activator::parse(&fields)?)
    }

    /// Remember `subscription` until [`Client::unsubscribe`], and ask vMix
    /// for its pushes on the current connection, if any, and on every later
    /// one. Returns once vMix acknowledges it, or at once while
    /// disconnected.
    ///
    /// While connected the subscription is sent at once; while disconnected
    /// it is only remembered, and the call succeeds. Either way every new
    /// connection sends it before any other command.
    ///
    /// # Errors
    ///
    /// [`Error::Rejected`] when vMix refuses it, which also forgets it,
    /// unless it has been sent again since, by a later call or on a new
    /// connection. A re-send on a new connection that vMix refuses is
    /// forgotten the same way. On a connection error the subscription stays
    /// remembered and the next connection sends it.
    pub async fn subscribe(&self, subscription: Subscription) -> Result<(), Error> {
        let answer = self.shared().session().subscription(subscription, true);
        subscription_result(answer).await
    }

    /// Forget a subscription and, while connected, ask vMix to stop its
    /// pushes. While disconnected it is only forgotten, and the call
    /// succeeds. With the `mcp` feature, active resource listeners sharing
    /// this client keep the feed alive until the last listener leaves.
    ///
    /// # Errors
    ///
    /// Fails on a connection error or an `ER` reply; the subscription is
    /// forgotten either way.
    pub async fn unsubscribe(&self, subscription: Subscription) -> Result<(), Error> {
        let answer = self.shared().session().subscription(subscription, false);
        subscription_result(answer).await
    }

    fn shared(&self) -> &Arc<Shared> {
        &self.handle.shared
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    #[test]
    fn backoff_doubles_up_to_its_maximum() {
        let backoff = Backoff::new(ms(100), ms(350));
        assert_eq!(backoff.initial(), ms(100));
        assert_eq!(backoff.max(), ms(350));
        assert_eq!(backoff.next(ms(100)), ms(200));
        assert_eq!(backoff.next(ms(200)), ms(350));
        assert_eq!(backoff.next(ms(350)), ms(350));
        assert_eq!(backoff.next(Duration::MAX), ms(350));
        let delays: Vec<Duration> = backoff.delays().take(4).collect();
        assert_eq!(delays, [ms(100), ms(200), ms(350), ms(350)]);
    }

    #[test]
    fn backoff_never_retries_without_a_delay() {
        let backoff = Backoff::new(Duration::ZERO, Duration::ZERO);
        assert_eq!(backoff.initial(), Backoff::MIN_DELAY);
        assert_eq!(backoff.max(), Backoff::MIN_DELAY);
        assert_eq!(backoff.next(backoff.initial()), Backoff::MIN_DELAY);
    }

    #[test]
    fn backoff_raises_a_maximum_below_its_initial_delay() {
        let backoff = Backoff::new(ms(500), ms(100));
        assert_eq!(backoff.max(), ms(500));
        assert_eq!(backoff.next(backoff.initial()), ms(500));
    }

    #[test]
    fn poll_intervals_below_a_millisecond_read_as_one() {
        assert_eq!(
            ClientBuilder::default().poll_interval,
            DEFAULT_POLL_INTERVAL
        );
        for (interval, read) in [
            (Duration::ZERO, ms(1)),
            (Duration::from_micros(999), ms(1)),
            (ms(1), ms(1)),
            (ms(20), ms(20)),
        ] {
            let builder = ClientBuilder::default().poll_interval(interval);
            assert_eq!(builder.poll_interval, read);
            assert_eq!(builder.build().shared().poll_interval, read);
        }
    }

    #[test]
    fn the_default_backoff_runs_from_one_second_to_thirty() {
        let backoff = Backoff::default();
        assert_eq!(backoff.initial(), Duration::from_secs(1));
        assert_eq!(backoff.max(), Duration::from_secs(30));
    }

    #[test]
    fn connection_ids_count_from_one_and_saturate() {
        assert_eq!(ConnectionId::FIRST.get(), 1);
        assert_eq!(ConnectionId::FIRST.next().get(), 2);
        let last = ConnectionId(NonZeroU64::MAX);
        assert_eq!(last.next(), last);
    }

    /// Accept a connection on `listener` and greet it.
    async fn greet(listener: &TcpListener) -> TcpStream {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.write_all(b"VERSION OK 29.0.0.47\r\n").await.unwrap();
        stream
    }

    /// A reconnecting client that remembers the tally subscription, with its
    /// stamp, and whose first connection vMix closed: the ids of that
    /// connection and of the one that re-established it, and the peer of the
    /// second, still open. Each connection sent the subscription, and vMix
    /// has answered neither.
    async fn reconnected() -> (Client, u64, ConnectionId, ConnectionId, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = ClientBuilder::default()
            .reconnect(Backoff::new(ms(1), ms(1)))
            .build();
        let stamp = client.shared().session().remember(Subscription::Tally);
        let (connected, peer) = tokio::join!(client.connect(address), greet(&listener));
        let first = connected.unwrap().connection;
        let mut events = client.events();
        drop(peer);
        let reconnected = async {
            loop {
                if let Some(Event::Connected(info)) = events.recv().await {
                    return info.connection;
                }
            }
        };
        let (peer, second) = tokio::join!(greet(&listener), reconnected);
        (client, stamp, first, second, peer)
    }

    #[tokio::test]
    async fn nothing_is_establishing_once_a_reconnect_has_succeeded() {
        let (client, _, first, second, _peer) = reconnected().await;
        assert_eq!(second, first.next());
        assert!(matches!(
            client.shared().session().establishing,
            Establishing::Idle
        ));
    }

    #[tokio::test]
    async fn a_refused_subscribe_is_forgotten_only_while_its_connection_is_the_latest() {
        let (client, stamp, first, second, _peer) = reconnected().await;
        let shared = client.shared();
        let remembered = || {
            shared
                .session()
                .subscriptions
                .iter()
                .any(|remembered| remembered.subscription == Subscription::Tally)
        };
        // The second connection sent the subscription again, so a refusal
        // read on the first no longer counts.
        shared.forget(first, Subscription::Tally, stamp);
        assert!(remembered());
        shared.forget(second, Subscription::Tally, stamp);
        assert!(!remembered());
    }
}
