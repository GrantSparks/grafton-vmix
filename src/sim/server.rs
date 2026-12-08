//! The simulator's public face: [`SimServer`], its builder, and the task
//! that accepts connections.

use std::{
    fmt, io,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::{
    net::TcpListener,
    sync::{Mutex, MutexGuard, oneshot},
    task::{JoinHandle, JoinSet},
};

use super::{
    BASELINE_XML,
    clock::{self, ClockMode},
    command::Command,
    connection,
    faults::{AcceptFaults, Faults},
    observation::ObservationDelay,
    operator::{OperatorAction, ScheduleId, ScheduledOperatorAction},
    records::{AppliedEffect, Exchange, History, SimConnectionId},
    switcher::{ExchangeHook, Signals, State},
    timing::Variants,
};

/// How long the `wait_for_*` methods wait unless
/// [`SimServerBuilder::wait_timeout`] sets another limit.
pub const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the server waits before accepting again after a failed accept,
/// such as when the process runs out of file descriptors.
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(50);

/// A simulator wait failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WaitError {
    /// The awaited event was not observed within the simulator's wait timeout.
    TimedOut {
        /// How long the method waited.
        timeout: Duration,
    },
}

impl fmt::Display for WaitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut { timeout } => write!(
                f,
                "the simulator did not observe the awaited event within {timeout:?}"
            ),
        }
    }
}

impl std::error::Error for WaitError {}

/// Why a simulator could not start.
#[derive(Debug)]
#[non_exhaustive]
pub enum StartError {
    /// The listener could not be bound or its address could not be read.
    Listen(io::Error),
    /// The initial state document was refused.
    Document(DocumentError),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Listen(error) => error.fmt(f),
            Self::Document(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for StartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(match self {
            Self::Listen(error) => error,
            Self::Document(error) => error,
        })
    }
}

/// Why the simulator refused a state document.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DocumentError {
    /// The document does not begin with `<vmix>`.
    NotState,
    /// The document contains markup the simulator cannot read.
    Unreadable,
    /// A bus or occupied overlay refers to an unlisted input. Holds the reference.
    UnlistedInput(String),
}

impl fmt::Display for DocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotState => {
                f.write_str("expected a vMix state document, which starts with <vmix>")
            }
            Self::Unreadable => {
                f.write_str("expected a vMix state document whose markup can be read to its end")
            }
            Self::UnlistedInput(reference) => write!(
                f,
                "expected a vMix state document whose buses and overlays name listed inputs: {reference}"
            ),
        }
    }
}

impl std::error::Error for DocumentError {}

/// Configures and starts a [`SimServer`]; [`SimServer::builder`] returns
/// one. Unless a method changes it, the simulator serves [`BASELINE_XML`]
/// on `127.0.0.1` at a port the system chooses, with a
/// [`ClockMode::RealTime`] clock whose epoch is the moment it starts, the
/// default [`Variants`], the [`History::Full`] history, and a
/// [`DEFAULT_WAIT_TIMEOUT`].
///
/// [`start`](Self::start) starts it, inside a Tokio runtime, and fails on a
/// document the simulator refuses or an address it cannot listen on.
///
/// ```
/// use std::time::Duration;
///
/// use grafton_vmix::sim::{ClockMode, Document, OperatorAction, SimServer};
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let xml = Document::new().input("Colour", "A").input("Colour", "B").to_xml();
/// let sim = SimServer::builder()
///     .xml(xml)
///     .clock(ClockMode::Manual)
///     .start()
///     .await?;
///
/// let duration = Duration::from_secs(1);
/// sim.operate(OperatorAction::Transition { input: 2, duration }).await;
/// assert!(sim.xml().await.contains("<active>1</active>"));
/// sim.advance(duration).await;
/// assert!(sim.xml().await.contains("<active>2</active>"));
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
#[must_use = "a builder does nothing until it is started"]
pub struct SimServerBuilder {
    /// The document to serve; [`BASELINE_XML`] when `None`.
    xml: Option<String>,
    bind: SocketAddr,
    clock: ClockMode,
    epoch: Option<Instant>,
    variants: Variants,
    wait_timeout: Duration,
    history: History,
    on_exchange: Option<ExchangeHook>,
}

impl Default for SimServerBuilder {
    fn default() -> Self {
        Self {
            xml: None,
            bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            clock: ClockMode::RealTime,
            epoch: None,
            variants: Variants::default(),
            wait_timeout: DEFAULT_WAIT_TIMEOUT,
            history: History::Full,
            on_exchange: None,
        }
    }
}

impl fmt::Debug for SimServerBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimServerBuilder")
            .field("xml", &self.xml.as_ref().map(String::len))
            .field("bind", &self.bind)
            .field("clock", &self.clock)
            .field("epoch", &self.epoch)
            .field("variants", &self.variants)
            .field("wait_timeout", &self.wait_timeout)
            .field("history", &self.history)
            .field("on_exchange", &self.on_exchange.is_some())
            .finish()
    }
}

impl SimServerBuilder {
    /// Serve `xml`, a vMix state document, instead of [`BASELINE_XML`].
    ///
    /// The document is stored as vMix sends it: a leading UTF-8 byte order
    /// mark and surrounding whitespace are dropped, and CRLF ends it. It is
    /// then served byte for byte until a command changes it, so a captured
    /// `XML` body round-trips exactly.
    pub fn xml(mut self, xml: impl Into<String>) -> Self {
        self.xml = Some(xml.into());
        self
    }

    /// Listen on `address` instead of `127.0.0.1` at a port the system
    /// chooses. Port 0 still lets the system choose:
    /// [`SimServer::local_addr`] reports the port.
    pub fn bind(mut self, address: SocketAddr) -> Self {
        self.bind = address;
        self
    }

    /// Run the simulator's clock in `mode`.
    pub fn clock(mut self, mode: ClockMode) -> Self {
        self.clock = mode;
        self
    }

    /// Measure every recorded time from `epoch` instead of from the moment
    /// the simulator starts.
    ///
    /// In real time, simulators started with one epoch record directly
    /// comparable times. A manual clock reads zero at the epoch and moves only
    /// through [`SimServer::advance`].
    pub fn epoch(mut self, epoch: Instant) -> Self {
        self.epoch = Some(epoch);
        self
    }

    /// Select the captured alternative for each request whose captures
    /// differ.
    pub fn variants(mut self, variants: Variants) -> Self {
        self.variants = variants;
        self
    }

    /// Give up the `wait_for_*` methods after `timeout` instead of
    /// [`DEFAULT_WAIT_TIMEOUT`].
    pub fn wait_timeout(mut self, timeout: Duration) -> Self {
        self.wait_timeout = timeout;
        self
    }

    /// Keep the records `history` names: [`History::Full`] by default.
    ///
    /// The full history holds a copy of every byte exchanged, every command
    /// and every applied effect, so it grows without bound: a client polling
    /// `XML` ten times a second adds about a quarter of a gigabyte an hour
    /// against the baseline document. A long-running server keeps
    /// [`History::None`], and uses [`on_exchange`](Self::on_exchange) to see
    /// the rows.
    pub fn history(mut self, history: History) -> Self {
        self.history = history;
        self
    }

    /// Call `hook` with every transcript row as it is recorded, kept or not.
    ///
    /// Rows arrive in sequence order. The hook runs on the server's tasks
    /// while the simulator's state is locked, so it must be quick and must
    /// not block; it cannot call back into the simulator. To act on a row,
    /// send it to another task or thread.
    pub fn on_exchange(mut self, hook: impl Fn(&Exchange) + Send + Sync + 'static) -> Self {
        self.on_exchange = Some(Arc::new(hook));
        self
    }

    /// Start the simulator. It must be started inside a Tokio runtime.
    ///
    /// # Errors
    ///
    /// Fails with [`DocumentError`] when the document does not
    /// start with `<vmix>`, its markup cannot be read to its end (see the
    /// [module documentation](super)), or `<active>`, `<preview>`, an
    /// occupied overlay or a bus of another mix names an input the document
    /// does not list. Returns [`StartError::Listen`] if the listener cannot be opened.
    pub async fn start(self) -> Result<SimServer, StartError> {
        let xml = served_document(self.xml.as_deref().unwrap_or(BASELINE_XML))
            .map_err(StartError::Document)?;
        let listener = TcpListener::bind(self.bind)
            .await
            .map_err(StartError::Listen)?;
        let address = listener.local_addr().map_err(StartError::Listen)?;
        let mut state = State::new(xml);
        state.variants = self.variants;
        state.history = self.history;
        state.on_exchange = self.on_exchange;
        let inner = Arc::new(Inner {
            signals: state.signals.clone(),
            state: Mutex::new(state),
            epoch: self.epoch.unwrap_or_else(Instant::now),
            mode: self.clock,
            wait_timeout: self.wait_timeout,
        });
        let task = tokio::spawn(accept(listener, Arc::clone(&inner)));
        let clock = (self.clock == ClockMode::RealTime)
            .then(|| tokio::spawn(clock::run_realtime(Arc::clone(&inner))));
        Ok(SimServer {
            address,
            inner,
            task,
            clock,
        })
    }
}

/// `xml` as the simulator stores it: without a byte order mark or
/// surrounding whitespace, and ending in CRLF. It must start with `<vmix>`,
/// and its markup must be one the simulator reads to its end, so that every
/// later read and edit finds what it looks for. Program, Preview, every
/// occupied overlay and every bus of another mix must name an input the
/// document lists, as in every captured document. An output need not: vMix
/// served rows that name no listed input (`output2-mix-sweep` in
/// `output-parameters-20261208`).
fn served_document(xml: &str) -> Result<String, DocumentError> {
    let xml = xml.trim_start_matches('\u{feff}').trim();
    if !xml.starts_with("<vmix>") {
        return Err(DocumentError::NotState);
    }
    if !super::xml::scannable(xml) {
        return Err(DocumentError::Unreadable);
    }
    if let Some(reference) = super::xml::unlisted_reference(xml) {
        return Err(DocumentError::UnlistedInput(reference));
    }
    Ok(format!("{xml}\r\n"))
}

/// The state every task of one simulator shares.
pub(super) struct Inner {
    /// The switcher, its clock and its records.
    pub(super) state: Mutex<State>,
    /// The same handles the state holds, for use without its lock.
    pub(super) signals: Signals,
    /// Zero of every recorded time.
    pub(super) epoch: Instant,
    /// How the clock advances.
    pub(super) mode: ClockMode,
    /// How long the `wait_for_*` methods wait.
    wait_timeout: Duration,
}

impl Inner {
    /// Bring a real-time clock up to the wall clock, applying the work that
    /// fell due on the way.
    fn synchronize(&self, state: &mut State) {
        if self.mode == ClockMode::RealTime {
            state.step_to(self.epoch.elapsed());
        }
    }

    /// Lock the state, first bringing a real-time clock up to the wall
    /// clock.
    pub(super) async fn synchronized(&self) -> MutexGuard<'_, State> {
        let mut state = self.state.lock().await;
        self.synchronize(&mut state);
        state
    }

    /// The time a transcript row records: on a manual clock, `at` for a push
    /// the switcher sent earlier, or else the clock; in real time, the wall
    /// clock.
    pub(super) fn transcript_time(&self, state: &State, at: Option<Duration>) -> Duration {
        match self.mode {
            ClockMode::Manual => at.unwrap_or(state.time),
            ClockMode::RealTime => self.epoch.elapsed(),
        }
    }

    /// Wait until `check` finds what it looks for, checking again after
    /// every change the waiters are told of.
    async fn wait_until<T>(
        &self,
        mut check: impl FnMut(&mut State) -> Option<T>,
    ) -> Result<T, WaitError> {
        tokio::time::timeout(self.wait_timeout, async {
            loop {
                // Registered before the check, so no change is missed.
                let changed = self.signals.changed.notified();
                if let Some(found) = check(&mut *self.state.lock().await) {
                    return found;
                }
                changed.await;
            }
        })
        .await
        .map_err(|_| WaitError::TimedOut {
            timeout: self.wait_timeout,
        })
    }

    /// Change the state with `change`, then apply the work that fell due and
    /// wake a real-time clock to the new deadlines.
    async fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let result = {
            let mut state = self.synchronized().await;
            let result = change(&mut state);
            state.apply_due();
            result
        };
        self.signals.clock.notify_one();
        result
    }
}

/// A dual-stack listener can report an IPv4 peer as an IPv4-mapped address.
fn canonical_peer(peer: SocketAddr) -> SocketAddr {
    if let SocketAddr::V6(address) = peer
        && let Some(ip) = address.ip().to_ipv4_mapped()
    {
        return SocketAddr::from((ip, address.port()));
    }
    peer
}

/// Accept connections until the server stops this task, serving each on its
/// own task.
async fn accept(listener: TcpListener, inner: Arc<Inner>) {
    let mut next = SimConnectionId::FIRST;
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else {
                    // A failed accept, such as when the process is out of
                    // file descriptors, passes: try again shortly rather than
                    // stop serving.
                    tokio::time::sleep(ACCEPT_RETRY_DELAY).await;
                    continue;
                };
                let id = next;
                next = next.next();
                let peer = canonical_peer(peer);
                {
                    let mut state = inner.state.lock().await;
                    state.connections.insert(id);
                    state.peers.accepted(peer, id);
                    state.faults.accepted(id);
                }
                let inner = Arc::clone(&inner);
                connections.spawn(async move {
                    let _ = connection::serve(stream, Arc::clone(&inner), id).await;
                    let mut state = inner.state.lock().await;
                    state.connections.remove(&id);
                    state.peers.closed(peer, id);
                    state.subscribed.remove(&id);
                    state.faults.connections.remove(&id);
                    inner.signals.changed.notify_waiters();
                });
            }
            _ = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

/// A reply the simulator withholds until this is released or dropped.
#[derive(Debug)]
#[must_use = "dropping a hold releases the reply at once"]
pub struct Hold {
    release: oneshot::Sender<()>,
}

impl Hold {
    /// Release the withheld reply.
    pub fn release(self) {
        let _ = self.release.send(());
    }
}

/// A running vMix simulator.
///
/// Dropping it closes the listener and every connection and stops its
/// clock. See the [module documentation](super) for an overview.
pub struct SimServer {
    address: SocketAddr,
    inner: Arc<Inner>,
    /// Accepts connections and owns their tasks.
    task: JoinHandle<()>,
    /// Performs queued and scheduled work in real time; absent in manual
    /// mode.
    clock: Option<JoinHandle<()>>,
}

impl fmt::Debug for SimServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimServer")
            .field("address", &self.address)
            .field("clock", &self.inner.mode)
            .field("epoch", &self.inner.epoch)
            .finish_non_exhaustive()
    }
}

impl Drop for SimServer {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(clock) = &self.clock {
            clock.abort();
        }
    }
}

/// Starting, addressing and reading the records.
impl SimServer {
    /// A builder that chooses the document, the address, the clock, the
    /// variants and the records.
    pub fn builder() -> SimServerBuilder {
        SimServerBuilder::default()
    }

    /// Start a simulator with the defaults of [`SimServerBuilder`]: shorthand
    /// for `SimServer::builder().start()`.
    ///
    /// # Errors
    ///
    /// Fails when the loopback listener cannot be bound.
    pub async fn start() -> Result<Self, StartError> {
        Self::builder().start().await
    }

    /// The address the simulator listens on, with the port the system
    /// chose when it was asked to choose.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// The latest connection accepted from `peer`, open or among the last
    /// 1,024 to close, whatever the [`History`]. IPv4 and IPv4-mapped IPv6
    /// addresses match the same peer.
    pub async fn connection_from(&self, peer: SocketAddr) -> Option<SimConnectionId> {
        self.inner
            .state
            .lock()
            .await
            .peers
            .get(canonical_peer(peer))
    }

    /// Zero of every time the simulator records.
    #[must_use]
    pub fn epoch(&self) -> Instant {
        self.inner.epoch
    }

    /// The current state document, including effects that clients have not
    /// observed yet.
    pub async fn xml(&self) -> String {
        self.inner.state.lock().await.xml.clone()
    }

    /// Every command line received, on any connection, in order of receipt
    /// and without its line ending. Empty with [`History::None`].
    pub async fn commands(&self) -> Vec<String> {
        self.inner.state.lock().await.commands.clone()
    }

    /// The text after `FUNCTION ` for each command that names a function,
    /// in order of receipt. [`Self::commands`] keeps the full lines. Empty
    /// with [`History::None`].
    pub async fn functions(&self) -> Vec<String> {
        self.inner
            .state
            .lock()
            .await
            .commands
            .iter()
            .filter_map(|line| match Command::parse(line) {
                Command::Function(Some(_)) => line.strip_prefix("FUNCTION ").map(str::to_owned),
                _ => None,
            })
            .collect()
    }

    /// Every byte received and sent, in order, one row per command line or
    /// write. Empty with [`History::None`]:
    /// [`SimServerBuilder::on_exchange`] still sees each row.
    pub async fn transcript(&self) -> Vec<Exchange> {
        self.inner.state.lock().await.transcript.clone()
    }

    /// Every effect applied so far, in order. Empty with [`History::None`].
    pub async fn applied_effects(&self) -> Vec<AppliedEffect> {
        self.inner.state.lock().await.applied.clone()
    }

    /// The open connections, in the order they were accepted.
    pub async fn connections(&self) -> Vec<SimConnectionId> {
        let state = self.inner.state.lock().await;
        state.connections.iter().copied().collect()
    }

    /// Requests the captures do not characterise, sorted and without
    /// duplicates: the names of unmodelled functions, and descriptions,
    /// without their values, of uncaptured cases of modelled ones.
    ///
    /// Such a FUNCTION receives the reply vMix gave for an unknown function
    /// and changes nothing, so a test that passes while this list is not
    /// empty relied on behaviour that was not captured. The
    /// [module documentation](super#uncharacterised-requests) lists the
    /// common cases. The list is kept whatever the [`History`].
    pub async fn uncharacterised(&self) -> Vec<String> {
        let state = self.inner.state.lock().await;
        state.uncharacterised_requests.iter().cloned().collect()
    }
}

/// Waiting. Each method checks what has already happened first, then waits
/// for changes until the wait timeout, [`DEFAULT_WAIT_TIMEOUT`] unless
/// [`SimServerBuilder::wait_timeout`] set another.
impl SimServer {
    /// Return the first received command line, without its line ending,
    /// that matches `predicate`, waiting up to the wait timeout for one. It
    /// reads the kept commands, so it times out with [`History::None`].
    ///
    /// Commands received before the call count. A later check may visit
    /// the same command again.
    ///
    /// # Errors
    ///
    /// [`WaitError`] when none arrives in time.
    pub async fn wait_for_command(
        &self,
        mut predicate: impl FnMut(&str) -> bool,
    ) -> Result<String, WaitError> {
        self.inner
            .wait_until(|state| {
                state
                    .commands
                    .iter()
                    .find(|command| predicate(command))
                    .cloned()
            })
            .await
    }

    /// Return the first transcript row that matches `predicate`, waiting up
    /// to the wait timeout for one. It reads the kept transcript, so it
    /// times out with [`History::None`].
    ///
    /// Rows recorded before the call count. A later check may visit the
    /// same row again.
    ///
    /// # Errors
    ///
    /// [`WaitError`] when none is recorded in time.
    pub async fn wait_for_exchange(
        &self,
        mut predicate: impl FnMut(&Exchange) -> bool,
    ) -> Result<Exchange, WaitError> {
        self.inner
            .wait_until(|state| state.transcript.iter().find(|row| predicate(row)).cloned())
            .await
    }

    /// Return the first applied effect that matches `predicate`, waiting up
    /// to the wait timeout for one to apply. It reads the kept effects, so it
    /// times out with [`History::None`].
    ///
    /// Effects applied before the call count. A later check may visit the
    /// same effect again. A real-time clock applies effects as their time
    /// comes, and each check first applies those whose time has come. A
    /// manual clock applies effects only when another task
    /// [advances](Self::advance) it.
    ///
    /// # Errors
    ///
    /// [`WaitError`] when none applies in time.
    pub async fn wait_for_effect(
        &self,
        mut predicate: impl FnMut(&AppliedEffect) -> bool,
    ) -> Result<AppliedEffect, WaitError> {
        self.inner
            .wait_until(|state| {
                self.inner.synchronize(state);
                state
                    .applied
                    .iter()
                    .find(|effect| predicate(effect))
                    .cloned()
            })
            .await
    }

    /// Return once `connection` is closed, waiting up to the wait timeout;
    /// at once for a connection that already closed.
    ///
    /// # Errors
    ///
    /// [`WaitError`] when it is still open in time.
    pub async fn wait_for_connection_closed(
        &self,
        connection: SimConnectionId,
    ) -> Result<(), WaitError> {
        self.inner
            .wait_until(|state| (!state.connections.contains(&connection)).then_some(()))
            .await
    }
}

/// The clock and delayed observation.
impl SimServer {
    /// Move a [`ClockMode::Manual`] clock forward by `duration`, stopping at
    /// every queued effect, scheduled action and observation release on the
    /// way, so that each applies and is recorded at the instant it is due.
    ///
    /// A real-time clock follows the wall clock instead: it only applies the
    /// work whose time has come.
    pub async fn advance(&self, duration: Duration) {
        let mut state = self.inner.synchronized().await;
        if self.inner.mode == ClockMode::Manual {
            let target = state.time.saturating_add(duration);
            state.step_to(target);
        }
    }

    /// Delay when clients observe effects applied from now on; see
    /// [`ObservationDelay`].
    ///
    /// [`ObservationDelay::Immediate`] releases every held effect at once.
    pub async fn set_observation_delay(&self, delay: ObservationDelay) {
        self.inner
            .change(|state| state.set_observation_delay(delay))
            .await;
    }
}

/// A person at the console. Their actions change the switcher and push
/// events without a TCP command, and their effects carry
/// [`EffectOrigin::Console`](super::EffectOrigin::Console).
impl SimServer {
    /// Perform `action` now. Effects it queues for later, such as a
    /// transition's completion, wait for the clock.
    pub async fn operate(&self, action: OperatorAction) {
        self.inner.change(|state| state.operate(action, None)).await;
    }

    /// Perform `action` when the simulator's clock reaches `offset`, a time
    /// since [`epoch`](Self::epoch), and return its identity. An offset that
    /// has already passed is performed at once.
    ///
    /// In real time the switcher performs it from its own task, and in
    /// manual time when [`advance`](Self::advance) crosses the offset; in
    /// both before any later command, and after the effects of protocol
    /// commands due at the same instant. Its effects record the identity and
    /// the offset in [`AppliedEffect::schedule`]. Until it is performed,
    /// [`scheduled`](Self::scheduled) lists it and [`cancel`](Self::cancel)
    /// withdraws it.
    pub async fn schedule(&self, offset: Duration, action: OperatorAction) -> ScheduleId {
        self.inner
            .change(|state| state.schedule(offset, action))
            .await
    }

    /// Withdraw a scheduled action that has not been performed; report
    /// whether it was still pending.
    pub async fn cancel(&self, id: ScheduleId) -> bool {
        self.inner.change(|state| state.cancel(id)).await
    }

    /// Scheduled actions not yet performed, in the order they will be
    /// performed. A transition that has started is no longer listed while
    /// it runs.
    pub async fn scheduled(&self) -> Vec<ScheduledOperatorAction> {
        self.inner.synchronized().await.scheduled.clone()
    }
}

/// Test controls: faults, held replies, injected pushes and a replaced
/// document. None of them is vMix behaviour; each acts on the wire or the
/// records as its documentation says.
impl SimServer {
    /// Change the [`AcceptFaults`] of connections accepted from now on, in
    /// place: `update` runs once, before this returns, on the current set
    /// under the server's lock. Connections already accepted are unaffected.
    ///
    /// Replacing every accept fault is
    /// `update_accept_faults(|faults| *faults = AcceptFaults::default())`.
    ///
    /// ```
    /// # use grafton_vmix::sim::{Banner, SimServer};
    /// # async fn example(sim: &SimServer) {
    /// sim.update_accept_faults(|faults| faults.banner = Banner::Omitted).await;
    /// # }
    /// ```
    pub async fn update_accept_faults(&self, update: impl FnOnce(&mut AcceptFaults) + Send) {
        update(&mut self.inner.state.lock().await.faults.accept);
    }

    /// Change the server-wide [`Faults`], the set every connection without
    /// its own uses, in place: `update` runs once, before this returns, on
    /// the current set under the server's lock, so a test can arm a one-shot
    /// fault without restating the standing ones.
    ///
    /// A connection given its own set by
    /// [`update_connection_faults`](Self::update_connection_faults) or
    /// [`update_next_connection_faults`](Self::update_next_connection_faults)
    /// does not use this one. Replacing every fault is
    /// `update_faults(|faults| *faults = Faults::default())`.
    ///
    /// ```
    /// # use std::time::Duration;
    /// # use grafton_vmix::sim::SimServer;
    /// # async fn example(sim: &SimServer) {
    /// sim.update_faults(|faults| faults.reply_delay = Duration::from_millis(200)).await;
    /// # }
    /// ```
    pub async fn update_faults(&self, update: impl FnOnce(&mut Faults) + Send) {
        update(&mut self.inner.state.lock().await.faults.server);
    }

    /// Change, in place, the [`Faults`] of its own that the open connection
    /// `connection` uses, and return whether it was open: `update` runs
    /// once, before this returns, under the server's lock, and only for an
    /// open connection.
    ///
    /// A connection without its own set first gets `Faults::default()` as
    /// its own, which it then uses instead of the server-wide set until it
    /// closes: `update_connection_faults(connection, |_| {})` gives it a set
    /// with no faults, whatever the server-wide set holds. For a connection
    /// that is not open, `update` does not run and nothing is kept.
    ///
    /// ```
    /// # use grafton_vmix::sim::{SimConnectionId, SimServer};
    /// # async fn example(sim: &SimServer, connection: SimConnectionId) {
    /// // Close the connection when its next command arrives.
    /// sim.update_connection_faults(connection, |faults| faults.close_after_commands = Some(0))
    ///     .await;
    /// # }
    /// ```
    pub async fn update_connection_faults(
        &self,
        connection: SimConnectionId,
        update: impl FnOnce(&mut Faults) + Send,
    ) -> bool {
        let mut state = self.inner.state.lock().await;
        if !state.connections.contains(&connection) {
            return false;
        }
        update(state.faults.connections.entry(connection).or_default());
        true
    }

    /// Change, in place, the [`Faults`] the next connection accepted takes
    /// as its own: `update` runs once, before this returns, under the
    /// server's lock, on the pending set, which starts from
    /// `Faults::default()` when none is pending.
    ///
    /// The next accept takes the pending set, before its banner, exactly as
    /// if [`update_connection_faults`](Self::update_connection_faults) had
    /// given it to that connection; a later update before that accept edits
    /// the same set. Open connections are unaffected.
    ///
    /// ```
    /// # use std::time::Duration;
    /// # use grafton_vmix::sim::SimServer;
    /// # async fn example(sim: &SimServer) {
    /// sim.update_next_connection_faults(|faults| faults.xml_delay = Duration::from_secs(1)).await;
    /// # }
    /// ```
    pub async fn update_next_connection_faults(&self, update: impl FnOnce(&mut Faults) + Send) {
        update(
            self.inner
                .state
                .lock()
                .await
                .faults
                .next_connection
                .get_or_insert_default(),
        );
    }

    /// Delay the next FUNCTION, its effects and its reply, until the
    /// returned [`Hold`] is released or dropped.
    pub async fn hold_next_function(&self) -> Hold {
        let (release, hold) = oneshot::channel();
        self.inner.state.lock().await.function_hold = Some(hold);
        Hold { release }
    }

    /// Perform the next FUNCTION at once, but withhold its reply until the
    /// returned [`Hold`] is released or dropped.
    ///
    /// The command and its effects are recorded, and its effects apply at
    /// their usual delays, counted from the moment it is performed rather
    /// than from the reply; their pushes reach subscribers, its own
    /// connection included, before the reply. The FUNCTION counts as
    /// acknowledged, for [`ObservationDelay::AfterNextFunction`], once the
    /// reply is written.
    pub async fn hold_next_function_reply(&self) -> Hold {
        let (release, hold) = oneshot::channel();
        self.inner.state.lock().await.function_reply_hold = Some(hold);
        Hold { release }
    }

    /// Withhold the reply to the next `XML` query until the returned [`Hold`]
    /// is released or dropped. Pushes sent meanwhile precede the reply, but
    /// for those a connection misses by falling more than 1,024 behind: see
    /// [Pushes](super#pushes).
    pub async fn hold_next_xml_reply(&self) -> Hold {
        let (release, hold) = oneshot::channel();
        self.inner.state.lock().await.xml_hold = Some(hold);
        Hold { release }
    }

    /// Push one unsolicited line, such as `TALLY OK 0120` or
    /// `ACTS OK Input 1 1`, to every client subscribed to its `TALLY` or
    /// `ACTS` prefix. The line ending is normalised to CRLF. The switcher is
    /// unchanged, and the line is sent whatever the observation delay.
    pub async fn inject_event(&self, event: &str) {
        let line = format!("{}\r\n", event.trim_end());
        self.inner.state.lock().await.send_now(vec![line]);
    }

    /// Serve `xml` from now on, validated and stored as
    /// [`SimServerBuilder::xml`] stores a document, or refuse it and change
    /// nothing. The switcher's state changes with no notification, as when
    /// the operator loads a project: no effect is recorded, nothing is
    /// pushed, and nothing is listed as uncharacterised. Queries report the
    /// new document at once, whatever the [`ObservationDelay`]; effects still
    /// held keep their pushes.
    ///
    /// Queued effects and scheduled actions stay pending and apply to the
    /// new document; the rest of the switcher's state, such as a running
    /// transition or a configured stinger, is kept. A queued effect names its
    /// input by number. One that names an input the new document does not
    /// list changes nothing when it falls due and is then listed by
    /// [`SimServer::uncharacterised`], so no bus or overlay ever names an
    /// input the document does not list, and a queued cut or Preview
    /// selection of the input the new document has on that bus changes and
    /// pushes nothing. A document does not say what a Virtual input was made
    /// from, so what the simulator knew of the ones `CreateVirtualInput` made
    /// is forgotten.
    ///
    /// # Errors
    ///
    /// Fails with [`DocumentError`] when the document does not
    /// start with `<vmix>`, its markup cannot be read to its end (see the
    /// [module documentation](super)), or `<active>`, `<preview>`, an
    /// occupied overlay or a bus of another mix names an input the document
    /// does not list, and then changes nothing.
    pub async fn replace_document(&self, xml: impl Into<String>) -> Result<(), DocumentError> {
        let xml = served_document(&xml.into())?;
        self.inner.synchronized().await.replace_document(xml);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{Document, xml};

    const XML: &str = "<vmix><inputs><input key=\"a\" number=\"1\" type=\"NDI\" title=\"A\" shortTitle=\"A\" /><input key=\"b\" number=\"2\" type=\"NDI\" title=\"B\" shortTitle=\"B\" /></inputs><overlays><overlay number=\"1\" /></overlays><preview>2</preview><active>1</active></vmix>\r\n";

    async fn real_time() -> SimServer {
        SimServer::builder()
            .xml(XML)
            .start()
            .await
            .expect("real-time simulator")
    }

    /// Wait until nothing but `weak` holds the simulator's shared state.
    async fn released(weak: std::sync::Weak<Inner>, deadline: Duration) {
        tokio::time::timeout(deadline, async {
            while weak.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dropping the server releases its tasks");
    }

    #[tokio::test]
    async fn console_clock_advances_and_a_pending_transition_releases_a_dropped_server() {
        let simulator = real_time().await;
        let before = simulator.inner.epoch.elapsed();
        simulator
            .operate(OperatorAction::Preview { input: 1 })
            .await;
        assert!(simulator.applied_effects().await[0].elapsed >= before);

        let transition = OperatorAction::Transition {
            input: 2,
            duration: Duration::from_secs(3600),
        };
        simulator.operate(transition).await;
        let weak = Arc::downgrade(&simulator.inner);
        drop(simulator);
        released(weak, Duration::from_secs(1)).await;
    }

    #[tokio::test]
    async fn dropping_the_server_stops_scheduled_actions_and_held_observations() {
        let simulator = real_time().await;
        simulator
            .set_observation_delay(ObservationDelay::After(Duration::from_secs(3600)))
            .await;
        simulator
            .operate(OperatorAction::Preview { input: 1 })
            .await;
        simulator
            .schedule(Duration::from_secs(3600), OperatorAction::Cut { input: 2 })
            .await;
        assert_eq!(simulator.scheduled().await.len(), 1);
        assert_eq!(simulator.inner.state.lock().await.held.len(), 1);
        let weak = Arc::downgrade(&simulator.inner);
        drop(simulator);
        released(weak, Duration::from_secs(10)).await;
    }

    #[tokio::test]
    async fn advance_leaves_a_real_time_clock_on_the_wall_clock() {
        let simulator = real_time().await;
        simulator.advance(Duration::from_secs(3600)).await;
        let time = simulator.inner.state.lock().await.time;
        assert!(time < Duration::from_secs(3600), "{time:?}");
        assert!(simulator.inner.epoch.elapsed() >= time);
    }

    #[test]
    fn a_served_document_drops_a_byte_order_mark_and_surrounding_whitespace() {
        let served = served_document("\u{feff} \r\n<vmix></vmix>\n\n").expect("a vMix document");
        assert_eq!(served, "<vmix></vmix>\r\n");
        assert_eq!(
            served_document("<vmix></vmix>\r\n").expect("a captured document"),
            "<vmix></vmix>\r\n"
        );
        for rejected in ["", "<?xml version=\"1.0\"?><vmix />", "<html></html>"] {
            let error = served_document(rejected).expect_err(rejected);
            assert_eq!(error, DocumentError::NotState);
        }
    }

    #[test]
    fn a_served_document_is_one_the_scanner_reads_to_its_end() {
        for rejected in [
            "<vmix>",
            "<vmix><inputs></vmix>",
            "<vmix><input title=\"open></input></vmix>",
            "<vmix><!-- open </vmix>",
            "<vmix></vmix><vmix></vmix>",
            "<vmix></vmix>trailing",
            "<vmix><![CDATA[x]]></vmix>",
        ] {
            let error = served_document(rejected).expect_err(rejected);
            assert_eq!(error, DocumentError::Unreadable, "{rejected}");
            assert!(error.to_string().contains("read to its end"), "{rejected}");
        }
        let commented = "<vmix><!-- a > b --><a title='x > \"y\"' /></vmix>\r\n";
        assert_eq!(
            served_document(commented).expect("a document with a comment"),
            commented
        );
    }

    #[test]
    fn a_served_document_names_only_listed_inputs_on_its_buses_and_overlays() {
        let program = XML.replace("<active>1</active>", "<active>5</active>");
        let preview = XML.replace("<preview>2</preview>", "<preview>0</preview>");
        let overlay = XML.replace(
            "<overlay number=\"1\" />",
            "<overlay number=\"1\">7</overlay>",
        );
        // A second mix, as every document of `bus-inputs-20261208` lists
        // one after the main buses.
        let mixed = |preview: u32, program: u32| {
            let mix = format!(
                "<mix number=\"2\"><preview>{preview}</preview><active>{program}</active></mix>"
            );
            XML.replace("</vmix>", &format!("{mix}</vmix>"))
        };
        for (rejected, named) in [
            (program, "<active> names input 5"),
            (preview, "<preview> names input 0"),
            (overlay, "overlay 1 names input 7"),
            (mixed(1, 3), "<active> of mix 2 names input 3"),
            (mixed(0, 2), "<preview> of mix 2 names input 0"),
        ] {
            let error = served_document(&rejected).expect_err(named);
            assert_eq!(error, DocumentError::UnlistedInput(named.to_owned()));
            assert_eq!(
                error.to_string(),
                format!(
                    "expected a vMix state document whose buses and overlays name listed \
                     inputs: {named}"
                )
            );
        }
        let listed = XML.replace(
            "<overlay number=\"1\" />",
            "<overlay number=\"1\">2</overlay>",
        );
        served_document(&listed).expect("an overlay on a listed input");
        served_document(&mixed(1, 2)).expect("another mix on listed inputs");
        served_document("<vmix><inputs></inputs></vmix>").expect("a document without buses");
    }

    #[test]
    fn a_served_document_may_show_any_number_on_an_output() {
        let showing = |kind: &str, number: u32, source: &str| {
            let row = |source: &str| {
                format!("<output type=\"{kind}\" number=\"{number}\" source={source} />")
            };
            let outputs = xml::OUTPUTS.replace(&row("\"Output\""), &row(source));
            assert_ne!(outputs, xml::OUTPUTS, "{kind} {number}");
            XML.replace("</inputs>", &format!("</inputs>{outputs}"))
        };
        // vMix serves rows that name no listed input, and ones whose source
        // is a number: `Mix=1000` and `Mix=-1` left `inputNumber="941"` and
        // `source="39"` in a document of 22 inputs (`output2-mix-sweep` and
        // `output2-mix-negative-sweep` in `output-parameters-20261208`),
        // and a row kept the number of the last input once that input was
        // removed (`output2-removed` in `added-inputs-20261208`).
        for document in [
            showing("output", 2, "\"Input\" inputNumber=\"3\""),
            showing("output", 4, "\"Input\" inputNumber=\"0\""),
            showing("fullscreen", 1, "\"Input\" inputNumber=\"941\""),
            showing("output", 3, "\"39\""),
            showing("output", 2, "\"Input\" inputNumber=\"2\""),
            showing("fullscreen", 2, "\"Mix\" mix=\"59\""),
        ] {
            let served = served_document(&document).expect("an output on any number");
            assert_eq!(served, document);
        }
    }

    #[tokio::test]
    async fn start_and_replace_document_refuse_an_unlisted_bus_and_take_any_output() {
        let bus = XML.replace("<active>1</active>", "<active>5</active>");
        // The baseline lists 21 inputs, and no mix but the main one.
        let mix = BASELINE_XML.replace(
            "</vmix>",
            "<mix number=\"2\"><preview>1</preview><active>22</active></mix></vmix>",
        );
        assert_ne!(mix, BASELINE_XML);
        for unlisted in [bus, mix] {
            let error = SimServer::builder()
                .xml(unlisted.as_str())
                .start()
                .await
                .expect_err("start refuses");
            assert!(matches!(
                error,
                StartError::Document(DocumentError::UnlistedInput(_))
            ));
            let sim = real_time().await;
            let before = sim.xml().await;
            let error = sim
                .replace_document(unlisted)
                .await
                .expect_err("replace refuses");
            assert!(matches!(error, DocumentError::UnlistedInput(_)));
            assert_eq!(sim.xml().await, before);
        }

        // An output on input 22 of 21 is served, as vMix serves such a row.
        let output = BASELINE_XML.replace(
            "<output type=\"output\" number=\"2\" source=\"Output\" />",
            "<output type=\"output\" number=\"2\" source=\"Input\" inputNumber=\"22\" />",
        );
        assert_ne!(output, BASELINE_XML);
        let served = served_document(&output).expect("an output on an unlisted input");
        let sim = SimServer::builder()
            .xml(output.as_str())
            .start()
            .await
            .expect("start accepts");
        assert_eq!(sim.xml().await, served);
        let sim = real_time().await;
        sim.replace_document(output).await.expect("replace accepts");
        assert_eq!(sim.xml().await, served);
        assert_eq!(xml::output_inputs(&served), [22]);
    }

    #[test]
    fn a_built_document_always_lists_two_inputs_and_its_default_buses_resolve() {
        for inputs in 0..=2_u32 {
            let mut document = Document::new();
            for number in 1..=inputs {
                document = document.input("Colour", &format!("Colour {number}"));
            }
            let xml = document.to_xml();
            assert_eq!(xml::inputs(&xml).len(), 2, "{inputs} inputs");
            assert_eq!(xml::program(&xml), Some(1), "{inputs} inputs");
            assert_eq!(xml::preview(&xml), Some(2), "{inputs} inputs");
            assert_eq!(xml::unlisted_reference(&xml), None, "{inputs} inputs");
            served_document(&xml).expect("a document the simulator accepts");
            for (number, attributes) in (1..).zip(xml::inputs(&xml)) {
                let kind = if number <= inputs { "Colour" } else { "Blank" };
                assert_eq!(xml::attr(&attributes, "type").as_deref(), Some(kind));
            }
        }
    }

    #[test]
    fn a_placeholder_is_a_blank_input_as_the_baseline_has_it() {
        let xml = Document::new().input("Colour", "A").to_xml();
        assert!(xml.contains(
            "<input key=\"00000000-0000-4000-8000-000000000002\" number=\"2\" type=\"Blank\" \
             title=\"Blank\" shortTitle=\"Blank\" state=\"Paused\" position=\"0\" duration=\"0\" \
             loop=\"False\">Blank</input>"
        ));
    }

    #[test]
    fn a_built_document_lists_the_outputs_as_the_baseline_has_them() {
        let block = xml::OUTPUTS;
        let rows = block
            .strip_prefix("<outputs>")
            .and_then(|rest| rest.strip_suffix("</outputs>"));
        assert_eq!(xml::outputs(BASELINE_XML).as_deref(), rows);
        // They sit where every captured document has them, between the
        // inputs and the overlays.
        let placed = format!("</inputs>{block}<overlays>");
        assert!(BASELINE_XML.contains(&placed));
        for document in [Document::new(), Document::new().input("Colour", "A")] {
            let xml = document.to_xml();
            assert_eq!(xml::outputs(&xml), xml::outputs(BASELINE_XML));
            assert!(xml.contains(&placed));
        }
    }

    #[test]
    fn a_built_document_naming_an_unlisted_bus_is_refused() {
        for xml in [
            Document::new().program(5).to_xml(),
            Document::new().preview(0).to_xml(),
            Document::new()
                .input("Colour", "A")
                .input("Colour", "B")
                .program(5)
                .preview(0)
                .to_xml(),
        ] {
            let error = served_document(&xml).expect_err("an unlisted bus");
            assert!(matches!(error, DocumentError::UnlistedInput(_)));
        }
    }
}
