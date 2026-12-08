//! The client against the captured-behaviour simulator.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use grafton_vmix::client::ArgumentError;
use grafton_vmix::client::{
    Backoff, Client, ClientBuilder, ConnectionError, Event, Events, MAX_BODY, MAX_LINE,
    Subscription,
};
use grafton_vmix::endpoint::EndpointError;
use grafton_vmix::function::{EffectTake, MixNumber, Stinger, TransitionButton};
use grafton_vmix::gate::{Delivery, Disposition, SendGate, Unsent};
use grafton_vmix::sim::{
    self, AcceptFaults, Banner, ClockMode, Direction, Faults, OperatorAction, SimServer,
};
use grafton_vmix::{
    ConnectError, ConnectionId, ConnectionInfo, DisconnectReason, Endpoint, Error, Function,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// Helpers shared by the tests. They panic on failure, as tests do.
#[cfg(test)]
mod support {
    use super::*;

    /// How long a loopback connection to a port where nothing listens can
    /// take to be refused. Linux and macOS refuse it at once; Windows retries
    /// the attempt before it reports the refusal, which takes seconds.
    pub(crate) const REFUSAL: Duration = if cfg!(windows) {
        Duration::from_secs(10)
    } else {
        Duration::from_millis(400)
    };

    /// Long enough for anything a test waits for, a refusal included.
    pub(crate) const WAIT: Duration = REFUSAL.saturating_add(Duration::from_secs(3));

    pub(crate) const GREETING: &[u8] = b"VERSION OK 29.0.0.47\r\n";

    pub(crate) fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    pub(crate) fn builder() -> ClientBuilder {
        Client::builder()
            .command_timeout(ms(400))
            .connect_timeout(ms(400))
            .greeting_timeout(ms(200))
    }

    pub(crate) fn reconnecting() -> ClientBuilder {
        builder().reconnect(Backoff::new(ms(20), ms(100)))
    }

    pub(crate) fn endpoint(sim: &SimServer) -> Endpoint {
        Endpoint::try_from(sim.local_addr()).unwrap()
    }

    pub(crate) async fn sim() -> SimServer {
        SimServer::start().await.unwrap()
    }

    /// A loopback endpoint where nothing listens, so a connection to it is
    /// refused, with the [`Reservation`] of its port.
    pub(crate) fn dead_endpoint() -> (Reservation, Endpoint) {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = socket.local_addr().unwrap();
        let reservation = Reservation {
            socket: cfg!(target_os = "linux").then_some(socket),
            address,
        };
        (reservation, Endpoint::try_from(address).unwrap())
    }

    /// The port of a dead endpoint. On Linux a socket bound without
    /// listening holds it: Linux refuses connections to that socket, and no
    /// other test's listener can take the port while it lives. macOS and
    /// Windows do not refuse a connection to such a socket promptly, so there
    /// the port is left free, and is only unlikely to be taken meanwhile.
    pub(crate) struct Reservation {
        socket: Option<tokio::net::TcpSocket>,
        address: std::net::SocketAddr,
    }

    impl Reservation {
        /// Start a listener on the port.
        pub(crate) fn listen(self) -> TcpListener {
            let socket = self.socket.unwrap_or_else(|| {
                let socket = tokio::net::TcpSocket::new_v4().unwrap();
                socket.bind(self.address).unwrap();
                socket
            });
            socket.listen(16).unwrap()
        }
    }

    /// A simulator and a client connected to it, with the `Connected` event
    /// already taken.
    pub(crate) async fn connected(builder: ClientBuilder) -> (SimServer, Client, Events) {
        let sim = sim().await;
        let client = builder.build();
        let mut events = client.events();
        let info = client.connect(sim.local_addr()).await.unwrap();
        assert!(
            matches!(next(&mut events).await, Event::Connected(connected) if connected == info)
        );
        (sim, client, events)
    }

    pub(crate) async fn next(events: &mut Events) -> Event {
        tokio::time::timeout(WAIT, events.recv())
            .await
            .expect("an event in time")
            .expect("the client is alive")
    }

    /// The next event that is not a push.
    pub(crate) async fn next_change(events: &mut Events) -> Event {
        loop {
            match next(events).await {
                Event::Tally { .. } | Event::Activator { .. } => {}
                event => return event,
            }
        }
    }

    pub(crate) async fn next_tally(events: &mut Events) -> String {
        loop {
            if let Event::Tally { tally, .. } = next(events).await {
                return tally.to_string();
            }
        }
    }

    pub(crate) async fn next_activator(events: &mut Events) -> String {
        loop {
            if let Event::Activator { activator, .. } = next(events).await {
                return activator.to_string();
            }
        }
    }

    /// The input on Program, by `ACTS Input`.
    pub(crate) async fn program(client: &Client) -> Option<u32> {
        client.activator("Input").await.unwrap().input()
    }

    /// The next `Connected` event, skipping ended connections and failed
    /// attempts.
    pub(crate) async fn next_connected(events: &mut Events) -> ConnectionInfo {
        let connected = async {
            loop {
                match next_change(events).await {
                    Event::Disconnected { .. } | Event::Retrying { .. } => {}
                    Event::Connected(info) => return info,
                    other => panic!("expected Connected, got {other:?}"),
                }
            }
        };
        tokio::time::timeout(WAIT, connected)
            .await
            .expect("a connection in time")
    }

    /// Whether no event arrives within `window`.
    pub(crate) async fn quiet(events: &mut Events, window: Duration) -> bool {
        tokio::time::timeout(window, events.recv()).await.is_err()
    }

    /// Every event that arrives within `window`.
    pub(crate) async fn within(events: &mut Events, window: Duration) -> Vec<Event> {
        let mut seen = Vec::new();
        let _ = tokio::time::timeout(window, async {
            while let Some(event) = events.recv().await {
                seen.push(event);
            }
        })
        .await;
        seen
    }

    pub(crate) fn disconnected(event: Event) -> (u64, DisconnectReason) {
        match event {
            Event::Disconnected { connection, reason } => (connection.get(), reason),
            other => panic!("expected Disconnected, got {other:?}"),
        }
    }

    pub(crate) fn connection_id(event: Event) -> u64 {
        match event {
            Event::Connected(info) => info.connection.get(),
            other => panic!("expected Connected, got {other:?}"),
        }
    }

    /// The error of a `Retrying` event.
    pub(crate) fn retrying(event: &Event) -> Arc<ConnectError> {
        match event {
            Event::Retrying { error, .. } => Arc::clone(error),
            other => panic!("expected Retrying, got {other:?}"),
        }
    }

    /// Where a failed attempt was made.
    pub(crate) fn attempted(error: &ConnectError) -> Endpoint {
        match error {
            ConnectError::Failed { endpoint, .. } | ConnectError::TimedOut { endpoint, .. } => {
                endpoint.clone()
            }
            other => panic!("unexpected connect error {other:?}"),
        }
    }

    /// Why the connection was lost, from a command's result.
    pub(crate) fn lost<T: std::fmt::Debug>(result: Result<T, Error>) -> DisconnectReason {
        match result {
            Err(Error::OutcomeUnknown(reason)) => reason,
            other => panic!("expected OutcomeUnknown, got {other:?}"),
        }
    }

    /// The error of a failed connection.
    pub(crate) fn failure(reason: DisconnectReason) -> Arc<ConnectionError> {
        match reason {
            DisconnectReason::Failed(error) => error,
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    /// The command lines the simulator received on its `n`th connection.
    pub(crate) async fn received(sim: &SimServer, n: u64) -> Vec<String> {
        sim.transcript()
            .await
            .into_iter()
            .filter(|exchange| {
                exchange.connection.get() == n && exchange.direction == Direction::Received
            })
            .map(|exchange| {
                String::from_utf8_lossy(&exchange.bytes)
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    /// Make the current connection close at its next command, and
    /// send one.
    pub(crate) async fn lose(sim: &SimServer, client: &Client) {
        close_at_next_command(sim, client).await;
        assert!(matches!(
            client.version().await,
            Err(Error::OutcomeUnknown(DisconnectReason::Closed))
        ));
    }

    /// Make the current connection close at its next command.
    pub(crate) async fn close_at_next_command(sim: &SimServer, client: &Client) {
        assert!(
            sim.update_connection_faults(
                sim.connection_from(client.connection().unwrap().local)
                    .await
                    .unwrap(),
                |faults| faults.close_after_commands = Some(0),
            )
            .await
        );
    }

    /// Make the simulator answer the next command of every connection
    /// without its own faults with `reply`, instead of performing it.
    pub(crate) async fn reply_next_with(sim: &SimServer, reply: impl Into<Vec<u8>>) {
        let reply = reply.into();
        sim.update_faults(|faults| faults.next_raw_replies.push_back(reply))
            .await;
    }

    /// Make the simulator close each connection it accepts from now on.
    pub(crate) async fn close_on_accept(sim: &SimServer) {
        sim.update_accept_faults(|faults| faults.close_on_accept = true)
            .await;
    }

    /// Lose connection 1 to a simulator that now closes every connection it
    /// accepts.
    pub(crate) async fn lose_to_refusing(sim: &SimServer, client: &Client) {
        close_on_accept(sim).await;
        lose(sim, client).await;
    }

    /// A peer that sends `greeting` on accepting a connection, then, for each
    /// step in turn, reads exactly the bytes the client must write and
    /// writes the step's reply. It then reads until the client closes the
    /// connection, and the task fails if the client wrote anything more.
    pub(crate) async fn scripted(
        greeting: &'static str,
        steps: Vec<(&'static str, &'static str)>,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let peer = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.set_nodelay(true).unwrap();
            stream.write_all(greeting.as_bytes()).await.unwrap();
            for (expected, reply) in steps {
                let mut written = vec![0; expected.len()];
                stream.read_exact(&mut written).await.unwrap();
                assert_eq!(String::from_utf8_lossy(&written), expected);
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
            let mut rest = Vec::new();
            stream.read_to_end(&mut rest).await.unwrap();
            assert_eq!(String::from_utf8_lossy(&rest), "");
        });
        (address, peer)
    }

    /// Whether the peer of `stream` has closed it.
    pub(crate) async fn closed_by_peer(stream: &mut tokio::net::TcpStream) -> bool {
        let mut buffer = [0; 64];
        matches!(
            tokio::time::timeout(WAIT, stream.read(&mut buffer)).await,
            Ok(Ok(0) | Err(_))
        )
    }

    /// Linux drops connection attempts once a listener's accept queue is full,
    /// so the next attempt can only time out. The listener and its queued
    /// connections must be kept alive.
    #[cfg(target_os = "linux")]
    pub(crate) async fn unanswering() -> (
        tokio::net::TcpListener,
        Vec<tokio::net::TcpStream>,
        Endpoint,
    ) {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let listener = socket.listen(1).unwrap();
        let address = listener.local_addr().unwrap();
        let mut queued = Vec::new();
        while let Ok(stream) =
            tokio::time::timeout(ms(100), tokio::net::TcpStream::connect(address)).await
        {
            queued.push(stream.unwrap());
            assert!(queued.len() < 64, "the accept queue never filled");
        }
        (listener, queued, Endpoint::try_from(address).unwrap())
    }

    /// A call made to a gate.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Step {
        Admit,
        Written,
        Settle(Disposition),
    }

    /// A gate that records what it admitted, how it was settled, and every
    /// call made to it in order.
    #[derive(Clone, Default)]
    pub(crate) struct Recorder {
        refuse: bool,
        admitted: Arc<Mutex<Vec<u64>>>,
        settled: Arc<Mutex<Vec<Disposition>>>,
        steps: Arc<Mutex<Vec<Step>>>,
    }

    impl SendGate for Recorder {
        type Refusal = &'static str;

        fn admit(&mut self, connection: ConnectionId) -> Result<(), &'static str> {
            self.steps.lock().unwrap().push(Step::Admit);
            self.admitted.lock().unwrap().push(connection.get());
            if self.refuse {
                Err("operator has control")
            } else {
                Ok(())
            }
        }

        fn written(&mut self) {
            self.steps.lock().unwrap().push(Step::Written);
        }

        fn settle(self, disposition: Disposition) {
            self.steps.lock().unwrap().push(Step::Settle(disposition));
            self.settled.lock().unwrap().push(disposition);
        }
    }

    impl Recorder {
        pub(crate) fn refusing() -> Self {
            Self {
                refuse: true,
                ..Self::default()
            }
        }

        pub(crate) fn admitted(&self) -> Vec<u64> {
            self.admitted.lock().unwrap().clone()
        }

        pub(crate) fn settled(&self) -> Vec<Disposition> {
            self.settled.lock().unwrap().clone()
        }

        pub(crate) fn steps(&self) -> Vec<Step> {
            self.steps.lock().unwrap().clone()
        }

        pub(crate) async fn wait_written(&self) {
            tokio::time::timeout(WAIT, async {
                while !self.steps().contains(&Step::Written) {
                    tokio::time::sleep(ms(5)).await;
                }
            })
            .await
            .expect("the gate is told the function was written");
        }

        pub(crate) async fn wait_settled(&self, count: usize) {
            tokio::time::timeout(WAIT, async {
                while self.settled().len() < count {
                    tokio::time::sleep(ms(5)).await;
                }
            })
            .await
            .expect("the gate settles");
        }
    }
}

use support::*;

#[test]
fn building_and_dropping_need_no_runtime() {
    let client = Client::builder()
        .reconnect(Backoff::default())
        .event_capacity(0)
        .build();
    let mut events = client.events();
    assert!(client.connection().is_none());
    drop((Client::new(), Client::default(), client.clone()));
    drop(client);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert!(runtime.block_on(events.recv()).is_none());
}

#[test]
fn an_oversized_event_capacity_is_clamped() {
    let client = Client::builder().event_capacity(usize::MAX).build();
    assert!(client.connection().is_none());
}

#[tokio::test]
async fn connect_reports_the_greeting_peer_and_endpoint() {
    let sim = sim().await;
    let client = builder().build();
    let mut events = client.events();
    let info = client.connect(sim.local_addr()).await.unwrap();
    assert_eq!(info.connection.get(), 1);
    assert_eq!(info.version.as_deref(), Some("29.0.0.47"));
    assert_eq!(info.endpoint, endpoint(&sim));
    assert_eq!(info.peer, sim.local_addr());
    assert_eq!(client.connection(), Some(info.clone()));
    assert!(matches!(next(&mut events).await, Event::Connected(connected) if connected == info));
}

#[tokio::test]
async fn connect_takes_anything_that_converts_to_an_endpoint() {
    let sim = sim().await;
    let client = builder().build();
    let address = sim.local_addr();
    let expected = endpoint(&sim);
    let text = expected.to_string();
    let connections = [
        client.connect(address).await,
        client.connect(&expected).await,
        client.connect(expected.clone()).await,
        client.connect(text.as_str()).await,
        client.connect(text.clone()).await,
        client.connect(("127.0.0.1", address.port())).await,
    ];
    for info in connections {
        assert_eq!(info.unwrap().endpoint, expected);
    }
    let current = client.connection();
    assert!(matches!(
        client.connect("127.0.0.1:0").await,
        Err(Error::Endpoint(EndpointError::ZeroPort))
    ));
    assert_eq!(client.connection(), current);
}

#[tokio::test]
async fn connect_fails_when_nothing_listens() {
    let client = builder().connect_timeout(REFUSAL).build();
    let (_port, dead) = dead_endpoint();
    match client.connect(&dead).await {
        Err(Error::Connect(ConnectError::Failed { endpoint, source })) => {
            assert_eq!(endpoint, dead);
            assert_eq!(source.kind(), io::ErrorKind::ConnectionRefused);
        }
        other => panic!("expected a connect error, got {other:?}"),
    }
    assert!(client.connection().is_none());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn connect_times_out_when_the_peer_never_answers() {
    let (_listener, _queued, unanswering) = unanswering().await;
    let client = builder().connect_timeout(ms(150)).build();
    match client.connect(&unanswering).await {
        Err(Error::Connect(ConnectError::TimedOut { endpoint, timeout })) => {
            assert_eq!(endpoint, unanswering);
            assert_eq!(timeout, ms(150));
        }
        other => panic!("expected a connect timeout, got {other:?}"),
    }
}

#[tokio::test]
async fn a_missing_or_foreign_greeting_leaves_the_version_unknown() {
    let sim = sim().await;
    let client = builder().build();
    sim.update_accept_faults(|faults| faults.banner = Banner::Omitted)
        .await;
    assert_eq!(
        client.connect(sim.local_addr()).await.unwrap().version,
        None
    );
    sim.update_accept_faults(|faults| faults.banner = Banner::Custom(b"HELLO\r\n".to_vec()))
        .await;
    assert_eq!(
        client.connect(sim.local_addr()).await.unwrap().version,
        None
    );
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
}

#[tokio::test]
async fn version_is_answered_on_a_connection_without_a_greeting() {
    let sim = sim().await;
    sim.update_accept_faults(|faults| faults.banner = Banner::Omitted)
        .await;
    let client = builder().greeting_timeout(ms(50)).build();
    assert_eq!(
        client.connect(sim.local_addr()).await.unwrap().version,
        None
    );
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert!(client.xml().await.is_ok());
    assert_eq!(
        client.connection().map(|info| info.connection.get()),
        Some(1)
    );
}

#[tokio::test]
async fn a_late_greeting_is_dropped() {
    let sim = sim().await;
    sim.update_accept_faults(|faults| faults.banner_delay = ms(300))
        .await;
    let client = builder()
        .greeting_timeout(ms(100))
        .command_timeout(ms(1000))
        .build();
    // Arriving while VERSION is pending: taken as its reply, and the reply
    // that follows is dropped.
    assert_eq!(
        client.connect(sim.local_addr()).await.unwrap().version,
        None
    );
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    tokio::time::sleep(ms(100)).await;
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(
        client.connection().map(|info| info.connection.get()),
        Some(1)
    );
    // Arriving while another command is pending.
    client.connect(sim.local_addr()).await.unwrap();
    assert!(client.xml().await.unwrap().starts_with("<vmix>"));
    // Arriving while idle.
    let info = client.connect(sim.local_addr()).await.unwrap();
    tokio::time::sleep(ms(400)).await;
    assert_eq!(client.connection(), Some(info));
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
}

#[tokio::test]
async fn a_close_during_the_greeting_fails_the_connect() {
    let sim = sim().await;
    close_on_accept(&sim).await;
    let client = builder().build();
    match client.connect(sim.local_addr()).await {
        Err(Error::Connect(ConnectError::Failed { source, .. })) => {
            assert_eq!(source.kind(), io::ErrorKind::UnexpectedEof);
        }
        other => panic!("expected a connect error, got {other:?}"),
    }
    assert!(client.connection().is_none());
}

#[tokio::test]
async fn connecting_again_replaces_the_connection() {
    let (sim, client, mut events) = connected(builder()).await;
    let local = client.connection().unwrap().local;
    let second = client.connect(sim.local_addr()).await.unwrap();
    assert_eq!(second.connection.get(), 2);
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Replaced)
    ));
    assert!(matches!(next(&mut events).await, Event::Connected(info) if info == second));
    sim.wait_for_connection_closed(sim.connection_from(local).await.unwrap())
        .await
        .unwrap();
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(client.connection(), Some(second));
}

#[tokio::test]
async fn a_failed_connect_keeps_the_current_connection() {
    let (_sim, client, mut events) = connected(builder().connect_timeout(REFUSAL)).await;
    let current = client.connection();
    let (_port, dead) = dead_endpoint();
    assert!(matches!(
        client.connect(dead).await,
        Err(Error::Connect(ConnectError::Failed { .. }))
    ));
    assert_eq!(client.connection(), current);
    assert!(quiet(&mut events, ms(50)).await);
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
}

#[tokio::test]
async fn a_cancelled_connect_keeps_the_connection_and_the_reconnect_endpoint() {
    let (sim, client, mut events) = connected(reconnecting()).await;
    let current = client.connection();
    let (_port, dead) = dead_endpoint();
    let pending = tokio::spawn({
        let (client, dead) = (client.clone(), dead.clone());
        async move { client.connect(dead).await }
    });
    // Cancelled once an attempt has failed.
    assert_eq!(attempted(&retrying(&next(&mut events).await)), dead);
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    assert_eq!(client.connection(), current);
    lose(&sim, &client).await;
    // Failures of the cancelled attempt may still be queued; every attempt
    // after the loss goes to the endpoint of the connection lost.
    let seen = within(&mut events, ms(300)).await;
    let lost_at = seen
        .iter()
        .position(|event| matches!(event, Event::Disconnected { .. }))
        .expect("the loss is reported");
    let reconnected = seen[lost_at..].iter().find_map(|event| match event {
        Event::Connected(info) => Some(info.clone()),
        Event::Retrying { error, .. } => {
            assert_eq!(attempted(error), endpoint(&sim), "{seen:?}");
            None
        }
        _ => None,
    });
    let reconnected = reconnected.expect("a reconnect");
    assert_eq!(
        (reconnected.connection.get(), reconnected.endpoint),
        (2, endpoint(&sim))
    );
}

#[tokio::test]
async fn a_disconnect_supersedes_a_connect_in_flight() {
    // A peer that accepts and never greets, holding the attempt open.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let client = builder().greeting_timeout(ms(2000)).build();
    let mut events = client.events();
    let pending = tokio::spawn({
        let client = client.clone();
        async move { client.connect(address).await }
    });
    let (mut stream, _) = listener.accept().await.unwrap();
    client.disconnect().await;
    let result = tokio::time::timeout(ms(500), pending)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(Error::Superseded)), "{result:?}");
    assert!(client.connection().is_none());
    assert!(closed_by_peer(&mut stream).await);
    assert!(quiet(&mut events, ms(50)).await);
}

#[tokio::test]
async fn a_disconnect_supersedes_a_retrying_connect_at_once() {
    let client = builder()
        .reconnect(Backoff::new(ms(1000), ms(1000)))
        .build();
    let mut events = client.events();
    let (_port, dead) = dead_endpoint();
    let pending = tokio::spawn({
        let client = client.clone();
        async move { client.connect(dead).await }
    });
    assert!(
        matches!(next(&mut events).await, Event::Retrying { attempt: 1, retry_in, .. } if retry_in == ms(1000))
    );
    client.disconnect().await;
    let result = tokio::time::timeout(ms(500), pending)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(Error::Superseded)), "{result:?}");
    assert!(quiet(&mut events, ms(50)).await);
}

#[tokio::test]
async fn a_later_connect_supersedes_a_slower_one() {
    let sim = sim().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let client = reconnecting().greeting_timeout(ms(2000)).build();
    let mut events = client.events();
    let slow = tokio::spawn({
        let client = client.clone();
        async move { client.connect(address).await }
    });
    let (mut stream, _) = listener.accept().await.unwrap();
    let fast = client.connect(sim.local_addr()).await.unwrap();
    let result = tokio::time::timeout(ms(500), slow).await.unwrap().unwrap();
    assert!(matches!(result, Err(Error::Superseded)), "{result:?}");
    assert!(closed_by_peer(&mut stream).await);
    assert_eq!(client.connection(), Some(fast.clone()));
    assert!(matches!(next(&mut events).await, Event::Connected(info) if info == fast));
    // Reconnects go to the endpoint of the call that won.
    lose(&sim, &client).await;
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Closed)
    ));
    let reconnected = next_connected(&mut events).await;
    assert_eq!(
        (reconnected.connection.get(), reconnected.endpoint),
        (2, endpoint(&sim))
    );
}

#[tokio::test]
async fn connect_with_reconnect_retries_until_vmix_listens() {
    let client = reconnecting().connect_timeout(REFUSAL).build();
    let mut events = client.events();
    let (port, late) = dead_endpoint();
    let pending = tokio::spawn({
        let (client, late) = (client.clone(), late.clone());
        async move { client.connect(late).await }
    });
    match next(&mut events).await {
        Event::Retrying {
            attempt: 1,
            retry_in,
            error,
        } => {
            assert_eq!(retry_in, ms(20));
            match &*error {
                ConnectError::Failed { endpoint, source } => {
                    assert_eq!(*endpoint, late);
                    assert_eq!(source.kind(), io::ErrorKind::ConnectionRefused);
                }
                other => panic!("expected a refusal, got {other:?}"),
            }
        }
        other => panic!("expected Retrying, got {other:?}"),
    }
    // vMix starts on the port.
    let listener = port.listen();
    let peer = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.write_all(GREETING).await.unwrap();
        stream
    });
    let info = tokio::time::timeout(WAIT, pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            info.connection.get(),
            info.endpoint.clone(),
            info.version.as_deref()
        ),
        (1, late, Some("29.0.0.47"))
    );
    assert_eq!(next_connected(&mut events).await, info);
    drop(peer.await.unwrap());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn retrying_reports_a_connect_timeout() {
    let (_listener, _queued, unanswering) = unanswering().await;
    let client = reconnecting().connect_timeout(ms(100)).build();
    let mut events = client.events();
    let pending = tokio::spawn({
        let client = client.clone();
        async move { client.connect(unanswering).await }
    });
    match &*retrying(&next(&mut events).await) {
        ConnectError::TimedOut { timeout, .. } => assert_eq!(*timeout, ms(100)),
        other => panic!("expected a timeout, got {other:?}"),
    }
    pending.abort();
}

#[tokio::test]
async fn a_loss_during_a_connect_waits_for_it_and_dropping_it_resumes_reconnecting() {
    let (sim, client, mut events) = connected(reconnecting()).await;
    let (_port, dead) = dead_endpoint();
    let pending = tokio::spawn({
        let (client, dead) = (client.clone(), dead.clone());
        async move { client.connect(dead).await }
    });
    assert_eq!(attempted(&retrying(&next(&mut events).await)), dead);
    lose(&sim, &client).await;
    // The connect in flight is establishing the next connection: nothing
    // goes back to the old endpoint.
    let seen = within(&mut events, ms(200)).await;
    let mut ended = false;
    for event in &seen {
        match event {
            Event::Retrying { error, .. } => assert_eq!(attempted(error), dead, "{seen:?}"),
            Event::Disconnected {
                reason: DisconnectReason::Closed,
                ..
            } => ended = true,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(ended, "{seen:?}");
    // Dropped, it leaves the client reconnecting to the old endpoint.
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    let reconnected = next_connected(&mut events).await;
    assert_eq!(
        (reconnected.connection.get(), reconnected.endpoint),
        (2, endpoint(&sim))
    );
}

#[tokio::test]
async fn a_dropped_retrying_connect_resumes_reconnecting_to_the_previous_endpoint() {
    let (sim, client, mut events) = connected(reconnecting()).await;
    lose_to_refusing(&sim, &client).await;
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Closed)
    ));
    assert_eq!(
        attempted(&retrying(&next(&mut events).await)),
        endpoint(&sim)
    );
    // A connect elsewhere stops that loop, and is given up.
    let (_port, dead) = dead_endpoint();
    assert!(
        tokio::time::timeout(ms(100), client.connect(&dead))
            .await
            .is_err()
    );
    sim.update_accept_faults(|faults| *faults = AcceptFaults::default())
        .await;
    let reconnected = next_connected(&mut events).await;
    assert_eq!(
        (reconnected.connection.get(), reconnected.endpoint),
        (2, endpoint(&sim))
    );
}

#[tokio::test]
async fn a_peer_close_while_idle_ends_the_connection() {
    let (sim, client, mut events) = connected(builder()).await;
    drop(sim);
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Closed)
    ));
    assert!(client.connection().is_none());
    assert!(matches!(client.version().await, Err(Error::NotConnected)));
}

#[tokio::test]
async fn pushes_arrive_before_their_connection_ends() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let lines = [GREETING, b"TALLY OK 0120\r\nACTS OK Input 2 1\r\n"].concat();
        stream.write_all(&lines).await.unwrap();
    });
    let client = builder().build();
    let mut events = client.events();
    client.connect(address).await.unwrap();
    peer.await.unwrap();
    assert_eq!(connection_id(next(&mut events).await), 1);
    assert!(
        matches!(next(&mut events).await, Event::Tally { tally, .. } if tally.as_str() == "0120")
    );
    assert!(
        matches!(next(&mut events).await, Event::Activator { activator, .. } if activator.to_string() == "Input 2 1")
    );
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Closed)
    ));
}

#[tokio::test]
async fn wait_for_state_observes_a_take_after_acknowledgment() {
    let sim = SimServer::builder()
        .clock(ClockMode::Manual)
        .start()
        .await
        .unwrap();
    let client = builder().poll_interval(Duration::ZERO).build();
    client.connect(sim.local_addr()).await.unwrap();
    client.function(Function::cut_direct(3)).await.unwrap();

    let (saw_initial, observed) = oneshot::channel();
    let mut saw_initial = Some(saw_initial);
    let waiting = client.wait_for_state(WAIT, |state| {
        if let Some(saw_initial) = saw_initial.take() {
            assert_eq!(state.program, Some(1));
            saw_initial.send(()).unwrap();
        }
        state.program == Some(3)
    });
    let apply_take = async {
        observed.await.unwrap();
        sim.advance(ms(100)).await;
    };
    let (matched, ()) = tokio::join!(waiting, apply_take);
    assert_eq!(matched.unwrap().program, Some(3));
    assert_eq!(sim.functions().await, [Function::cut_direct(3).to_string()]);
}

#[tokio::test]
async fn wait_for_state_keeps_the_last_state_when_a_read_runs_out_of_time() {
    let builder = builder().command_timeout(WAIT).poll_interval(ms(20));
    let (sim, client, _events) = connected(builder).await;
    let (saw_initial, observed) = oneshot::channel();
    let mut saw_initial = Some(saw_initial);
    let waiting = client.wait_for_state(ms(300), |_| {
        saw_initial
            .take()
            .expect("only the first state")
            .send(())
            .unwrap();
        false
    });
    let hold_read = async {
        observed.await.unwrap();
        sim.hold_next_xml_reply().await
    };
    let (result, hold) = tokio::join!(waiting, hold_read);
    assert!(matches!(
        result,
        Err(Error::WaitTimedOut { timeout, last: Some(last), skipped: None })
            if timeout == ms(300) && last.program == Some(1)
    ));
    assert_eq!(sim.commands().await, ["XML", "XML"]);
    hold.release();
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
}

#[tokio::test]
async fn wait_for_state_skips_rejected_and_ambiguous_replies() {
    let (sim, client, _events) = connected(builder().poll_interval(ms(5))).await;
    let ambiguous = "<vmix><active>2</active><active>1</active></vmix>\r\n";
    sim.update_faults(|faults| {
        faults
            .next_raw_replies
            .push_back(b"XML ER Busy\r\n".to_vec());
        faults
            .next_raw_replies
            .push_back(format!("XML {}\r\n{ambiguous}", ambiguous.len()).into_bytes());
    })
    .await;

    let matched = client
        .wait_for_state(WAIT, |state| state.program.is_some())
        .await
        .unwrap();
    assert_eq!(matched.program, Some(1));
    assert_eq!(sim.commands().await, ["XML", "XML", "XML"]);
}

#[tokio::test]
async fn wait_for_state_rejects_replacement_during_a_read() {
    let builder = builder().command_timeout(WAIT).poll_interval(ms(30));
    let (original, client, _events) = connected(builder).await;
    let connection = client.connection().unwrap().connection;
    let _hold = original.hold_next_xml_reply().await;
    let replacement = sim().await;
    replacement.operate(OperatorAction::Cut { input: 3 }).await;

    let waiting = client.wait_for_state(WAIT, |state| state.program == Some(3));
    let replace = async {
        original
            .wait_for_command(|line| line == "XML")
            .await
            .unwrap();
        client.connect(replacement.local_addr()).await.unwrap()
    };
    let (result, connected) = tokio::join!(waiting, replace);
    assert!(matches!(
        result,
        Err(Error::OutcomeUnknown(DisconnectReason::Replaced))
    ));
    assert_ne!(connected.connection, connection);
    assert!(replacement.commands().await.is_empty());
}

#[tokio::test]
async fn wait_for_state_does_not_query_without_a_connection_or_time() {
    let (sim, client, _events) = connected(builder()).await;
    assert!(matches!(
        client.wait_for_state(Duration::ZERO, |_| true).await,
        Err(Error::WaitTimedOut {
            timeout: Duration::ZERO,
            last: None,
            skipped: None
        })
    ));
    assert!(sim.commands().await.is_empty());
    client.disconnect().await;
    assert!(matches!(
        client.wait_for_state(WAIT, |_| true).await,
        Err(Error::NotConnected)
    ));
}

#[tokio::test]
async fn timeouts_too_long_for_the_clock_wait_without_end() {
    let (_sim, client, _events) = connected(builder().command_timeout(Duration::MAX)).await;
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    let state = client
        .wait_for_state(Duration::MAX, |_| true)
        .await
        .unwrap();
    assert_eq!(state.program, Some(1));
}

#[tokio::test]
async fn commands_return_their_replies() {
    let (sim, client, _events) = connected(builder()).await;
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    let document = client.xml().await.unwrap();
    let served = sim.xml().await;
    assert_eq!(document, served.strip_suffix("\r\n").unwrap_or(&served));
    let state = client.state().await.unwrap();
    assert_eq!(state.version, "29.0.0.47");
    assert_eq!((state.program, state.preview), (Some(1), Some(4)));
    let tally = client.tally().await.unwrap();
    assert_eq!(tally.program().collect::<Vec<_>>(), [1]);
    assert_eq!(tally.preview().collect::<Vec<_>>(), [4]);
    assert_eq!(client.xml_text("vmix/version").await.unwrap(), "29.0.0.47");
    assert_eq!(
        client
            .xml_text("vmix/inputs/input[1]/@title")
            .await
            .unwrap(),
        "NDI Camera1 (Chan 1)"
    );
    let program = client.activator("Input").await.unwrap();
    assert_eq!(
        (program.name(), program.input(), program.is_on()),
        ("Input", Some(1), Some(true))
    );
    assert_eq!(
        client.activator("InputPreview").await.unwrap().input(),
        Some(4)
    );
    assert!(matches!(
        client.activator("Overlay1").await,
        Err(Error::Rejected(message)) if message == "No Input"
    ));
    assert!(matches!(
        client.xml_text("vmix/noSuchEntry").await,
        Err(Error::Rejected(message)) if message == "XML Entry Not Found"
    ));
    // Rejections leave the connection open.
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(
        client.connection().map(|info| info.connection.get()),
        Some(1)
    );
}

#[tokio::test]
async fn a_length_prefixed_xmltext_reply_is_read_as_a_body() {
    let (sim, client, _events) = connected(builder()).await;
    reply_next_with(&sim, b"XMLTEXT 11\r\nCaf\xc3\xa9 \xe2\x9c\x93\r\n").await;
    assert_eq!(
        client
            .xml_text("vmix/inputs/input[1]/@title")
            .await
            .unwrap(),
        "Café ✓"
    );
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
}

#[tokio::test]
async fn arguments_are_checked_before_anything_is_sent() {
    let disconnected = builder().build();
    let refused = disconnected
        .xml_text("vmix/version\r\nFUNCTION Cut")
        .await
        .unwrap_err();
    assert!(
        matches!(
            refused,
            Error::Argument(ArgumentError::LineBreak {
                argument: "XMLTEXT path"
            })
        ),
        "{refused:?}"
    );
    assert_eq!(refused.disposition(), Some(Disposition::Unsent));
    assert_eq!(
        refused.to_string(),
        "XMLTEXT path must not contain CR or LF"
    );
    let refused = disconnected.activator("Input Preview").await.unwrap_err();
    assert!(
        matches!(
            refused,
            Error::Argument(ArgumentError::NotSingleToken {
                argument: "activator name"
            })
        ),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        "activator name must be one non-empty token without white space"
    );
    let (sim, client, _events) = connected(builder()).await;
    assert!(matches!(
        client.xml_text("vmix\npreset").await,
        Err(Error::Argument(ArgumentError::LineBreak { .. }))
    ));
    assert!(matches!(
        client.activator("").await,
        Err(Error::Argument(ArgumentError::NotSingleToken { .. }))
    ));
    assert!(matches!(
        client.activator("Input\r\n").await,
        Err(Error::Argument(ArgumentError::LineBreak { .. }))
    ));
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(sim.commands().await, ["VERSION"]);
}

#[tokio::test]
async fn xml_length_counts_utf8_bytes_and_survives_fragmented_writes() {
    let title = "Café ✓ Kamera — ünï";
    let document = grafton_vmix::sim::BASELINE_XML.replace("NDI Camera1 (Chan 1)", title);
    let sim = SimServer::builder()
        .xml(&document)
        .clock(ClockMode::RealTime)
        .start()
        .await
        .unwrap();
    // Split the XML reply inside the two-byte "é" of the title.
    let header = format!("XML {}\r\n", document.len());
    let split = header.len() + document.find('é').unwrap() + 1;
    sim.update_faults(|faults| faults.split_write_at = Some(split))
        .await;
    let client = builder().build();
    client.connect(sim.local_addr()).await.unwrap();
    let xml = client.xml().await.unwrap();
    assert_eq!(xml, document.strip_suffix("\r\n").unwrap());
    assert!(xml.len() > xml.chars().count());
    let state = client.state().await.unwrap();
    assert_eq!(state.input(1).unwrap().title, title);
    assert_eq!(
        client
            .xml_text("vmix/inputs/input[1]/@title")
            .await
            .unwrap(),
        title
    );
}

#[tokio::test]
async fn pushes_between_the_xml_header_and_the_document_are_delivered() {
    let (sim, client, mut events) = connected(builder()).await;
    let document = sim.xml().await;
    // vMix writes the header and the document apart, and what it pushes
    // meanwhile lands between them: the header counts the document alone.
    let reply = |between: &str| format!("XML {}\r\n{between}{document}", document.len());
    reply_next_with(&sim, reply("TALLY OK 0210\r\nACTS OK Overlay1 2 0\r\n")).await;
    assert_eq!(
        client.xml().await.unwrap(),
        document.strip_suffix("\r\n").unwrap()
    );
    assert_eq!(next_tally(&mut events).await, "0210");
    assert_eq!(next_activator(&mut events).await, "Overlay1 2 0");
    // The connection reads on from the end of the document.
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    // A line there that is no push is not one to read on from.
    reply_next_with(&sim, reply("VERSION OK 29.0.0.47\r\n")).await;
    let error = failure(lost(client.xml().await));
    assert!(
        matches!(&*error, ConnectionError::UnexpectedLine(line) if line == "VERSION OK 29.0.0.47"),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_late_greeting_between_the_xml_header_and_the_document_is_dropped() {
    let sim = sim().await;
    sim.update_accept_faults(|faults| faults.banner = Banner::Omitted)
        .await;
    let client = builder().greeting_timeout(ms(50)).build();
    let mut events = client.events();
    let info = client.connect(sim.local_addr()).await.unwrap();
    assert_eq!(info.version, None);
    let document = sim.xml().await;
    let reply = |between: &str| format!("XML {}\r\n{between}{document}", document.len());
    reply_next_with(&sim, reply("TALLY OK 0210\r\nVERSION OK 29.0.0.47\r\n")).await;
    assert_eq!(
        client.xml().await.unwrap(),
        document.strip_suffix("\r\n").unwrap()
    );
    assert_eq!(next_tally(&mut events).await, "0210");
    assert_eq!(client.connection(), Some(info));
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    // Once the greeting has come, no later line is taken for it.
    reply_next_with(&sim, reply("VERSION OK 29.0.0.47\r\n")).await;
    let error = failure(lost(client.xml().await));
    assert!(
        matches!(&*error, ConnectionError::UnexpectedLine(line) if line == "VERSION OK 29.0.0.47"),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_truncated_body_loses_the_connection() {
    let (sim, client, mut events) = connected(builder()).await;
    sim.update_faults(|faults| faults.xml_body_limit = Some(100))
        .await;
    assert!(matches!(lost(client.xml().await), DisconnectReason::Closed));
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Closed)
    ));
}

#[tokio::test]
async fn lines_and_bodies_over_the_limits_end_the_connection() {
    let (sim, client, _events) = connected(builder()).await;
    let reply = |length: usize| {
        let mut reply = b"XMLTEXT OK ".to_vec();
        reply.resize(length, b'x');
        reply.extend_from_slice(b"\r\n");
        reply
    };
    reply_next_with(&sim, reply(MAX_LINE)).await;
    assert_eq!(
        client.xml_text("vmix/version").await.unwrap().len(),
        MAX_LINE - "XMLTEXT OK ".len()
    );
    reply_next_with(&sim, reply(MAX_LINE + 1)).await;
    let too_long = failure(lost(client.xml_text("vmix/version").await));
    assert!(
        matches!(*too_long, ConnectionError::TooLong),
        "{too_long:?}"
    );
    // A line whose end never comes.
    client.connect(sim.local_addr()).await.unwrap();
    reply_next_with(&sim, vec![b'x'; MAX_LINE + 2]).await;
    let too_long = failure(lost(client.version().await));
    assert!(
        matches!(*too_long, ConnectionError::TooLong),
        "{too_long:?}"
    );
    // A body announced over the limit is not read.
    client.connect(sim.local_addr()).await.unwrap();
    reply_next_with(&sim, format!("XML {}\r\n", MAX_BODY + 1).as_bytes()).await;
    let too_long = failure(lost(client.xml().await));
    assert!(
        matches!(*too_long, ConnectionError::TooLong),
        "{too_long:?}"
    );
}

#[tokio::test]
async fn a_line_that_is_not_utf8_ends_the_connection() {
    let (sim, client, mut events) = connected(builder()).await;
    reply_next_with(&sim, b"VERSION OK \xff\xfe\r\n").await;
    let error = failure(lost(client.version().await));
    assert!(matches!(*error, ConnectionError::NotUtf8), "{error:?}");
    let (id, reason) = disconnected(next(&mut events).await);
    assert_eq!(id, 1);
    assert!(matches!(*failure(reason), ConnectionError::NotUtf8));
}

#[tokio::test]
async fn function_replies() {
    let (sim, client, _events) = connected(builder()).await;
    assert_eq!(
        client.function(Function::preview_input(2)).await.unwrap(),
        "Completed"
    );
    sim.update_faults(|faults| faults.next_function_error = Some("Invalid Parameters.".to_owned()))
        .await;
    assert!(matches!(
        client.function(Function::preview_input(99)).await,
        Err(Error::Rejected(message)) if message == "Invalid Parameters."
    ));
    reply_next_with(&sim, b"ER Bad input\r\n").await;
    assert!(matches!(
        client.function(Function::preview_input(3)).await,
        Err(Error::Rejected(message)) if message == "Bad input"
    ));
    reply_next_with(&sim, b"FUNCTION OK\r\n").await;
    assert_eq!(
        client.function(Function::preview_input(3)).await.unwrap(),
        ""
    );
    assert_eq!(
        client.connection().map(|info| info.connection.get()),
        Some(1)
    );
    assert_eq!(sim.functions().await.len(), 4);
}

/// A function with a `Mix` other than `0` addresses another mix:
/// [`Function::bus_effect`] does not classify it, and the simulator moves
/// neither main bus. Its default document lists no other mix. `PreviewInput`
/// for such a mix changes nothing, as captured (`missing-mix` in
/// `edges-20261123`, `preview-input-mix-number` in `bus-inputs-20261208`);
/// no capture sends any other of these functions for one, so the simulator
/// records each.
#[tokio::test]
async fn a_switching_function_on_another_mix_moves_neither_main_bus() {
    let sim = SimServer::builder()
        .clock(ClockMode::Manual)
        .start()
        .await
        .unwrap();
    let client = builder().build();
    client.connect(sim.local_addr()).await.unwrap();
    let mut functions: Vec<Function> = vec![
        Function::preview_input(3).into(),
        Function::preview_input_next(),
        Function::preview_input_previous(),
        Function::cut_direct(3),
        Function::active_input(3).into(),
        Function::cut().into(),
        Function::cut().input(3).into(),
        Function::fade_to_black(),
    ];
    let named: [fn() -> EffectTake; 5] = [
        Function::fade,
        Function::zoom,
        Function::wipe,
        Function::slide,
        Function::merge,
    ];
    for transition in named {
        functions.push(transition().into());
        functions.push(transition().input(3).duration(ms(100)).into());
    }
    for button in TransitionButton::ALL {
        functions.push(Function::transition(button));
    }
    for stinger in Stinger::ALL {
        functions.push(Function::stinger(stinger).into());
        functions.push(Function::stinger(stinger).input(3).into());
    }
    for function in functions {
        assert!(function.bus_effect().is_some(), "{function}");
        let function = function.param("Mix", 1);
        let sent = function.to_string();
        let name = function.name().to_owned();
        assert_eq!(function.bus_effect(), None, "{sent}");
        assert_eq!(client.function(function).await.unwrap(), "Completed");
        let recorded = sim.uncharacterised().await;
        let is_recorded = recorded
            .iter()
            .any(|record| record == &name || record.starts_with(&format!("{name} ")));
        assert_eq!(is_recorded, name != "PreviewInput", "{sent}: {recorded:?}");
    }
    sim.advance(Duration::from_secs(10)).await;
    assert!(sim.applied_effects().await.is_empty());
    let state = client.state().await.unwrap();
    assert_eq!((state.program, state.preview), (Some(1), Some(4)));
}

/// `PreviewInput` and `ActiveInput` with `Mix=1` move the buses of the mix
/// the document numbers 2, and neither main bus (`preview-input-mix` and
/// `active-input-mix` in `bus-inputs-20261208`).
#[tokio::test]
async fn preview_and_active_input_move_the_buses_of_a_listed_mix() {
    let document = grafton_vmix::sim::BASELINE_XML.replace(
        "</vmix>",
        r#"<mix number="2"><preview>1</preview><active>2</active></mix></vmix>"#,
    );
    let sim = SimServer::builder()
        .xml(document)
        .clock(ClockMode::Manual)
        .start()
        .await
        .unwrap();
    let client = builder().build();
    client.connect(sim.local_addr()).await.unwrap();
    let before = client.state().await.unwrap();
    let second = MixNumber::try_from(2).unwrap();
    let mix = before.mix(second).expect("the mix");
    assert_eq!((mix.preview, mix.program), (Some(1), Some(2)));
    for function in [
        Function::preview_input(4).mix(second),
        Function::active_input(5).mix(second),
    ] {
        assert_eq!(client.function(function).await.unwrap(), "Completed");
    }
    let after = client.state().await.unwrap();
    let mix = after.mix(second).expect("the mix");
    assert_eq!((mix.preview, mix.program), (Some(4), Some(5)));
    assert_eq!(
        (after.program, after.preview),
        (before.program, before.preview)
    );
    assert!(sim.uncharacterised().await.is_empty());
}

/// The simulator and [`State::input`] read an `Input` by the same
/// rules, each in code of its own. For every token here, the row
/// `SetOutput2 Value=Input` leaves in the simulator shows what `State::input`
/// selects in the document the simulator serves: that input, the bus where
/// the token names one, or the row as it was where it names none.
#[tokio::test]
async fn the_simulator_and_state_input_read_an_input_alike() {
    use grafton_vmix::function::{OutputSlot, OutputSource};
    use grafton_vmix::{InputRef, State};

    // Inputs titled as a later input's number, as a later input's key, as
    // each other, as the two numbers that name a bus, and as texts that
    // are no number.
    let fourth_key = "00000000-0000-4000-8000-000000000004";
    let document = sim::Document::new()
        .input("Colour", "3")
        .input("Colour", fourth_key)
        .input("Colour", "Shared")
        .input("Colour", "Shared")
        .input("Colour", "0")
        .input("Colour", "-1")
        .input("Colour", " ")
        .input("Colour", "2147483648")
        .input("Colour", "1.0")
        .program(3)
        .preview(4)
        .to_xml();
    let sim = SimServer::builder()
        .xml(document)
        .clock(ClockMode::Manual)
        .start()
        .await
        .unwrap();
    let client = builder().build();
    client.connect(sim.local_addr()).await.unwrap();
    let state = client.state().await.unwrap();
    assert_eq!(state.input(4).unwrap().key, fourth_key);
    // The same inputs with others on the two buses: a token whose input
    // moves with a bus names that bus.
    let mut moved = state.clone();
    (moved.program, moved.preview) = (Some(2), Some(1));

    let numbers = [
        "",
        "0",
        "-0",
        "+0",
        "00",
        "-1",
        "-01",
        " -1 ",
        "1",
        "+1",
        "01",
        " 1",
        "1 ",
        "\t1",
        "\n1",
        "\u{b}1",
        "\u{c}1",
        "\r1",
        "1\t",
        "1\n",
        " +01 ",
        "3",
        "03",
        "9",
        "10",
        "-3",
        "2147483647",
        "2147483648",
        "-2147483648",
        "-2147483649",
        "99999999999999999999",
        "+ 1",
        "--1",
        "1 1",
        "\u{a0}1",
        "1.0",
        "1.5",
        "1e0",
        "0x1",
        "&H1",
        "(1)",
        "\u{ff11}",
        "1x",
    ];
    let texts = ["Shared", "shared", " Shared", "Shared ", " ", "  ", "Other"];
    let keys = [
        "00000000-0000-4000-8000-000000000004",
        "00000000-0000-4000-8000-00000000000A",
        "00000000000040008000000000000004",
        "{00000000-0000-4000-8000-000000000004}",
        "(00000000-0000-4000-8000-000000000004)",
        "{0x00000000,0x0000,0x4000,{0x80,0x00,0x00,0x00,0x00,0x00,0x00,0x04}}",
        " 00000000-0000-4000-8000-000000000004",
        "00000000-0000-4000-8000-000000000004 ",
        "\t00000000-0000-4000-8000-000000000004",
        "\u{a0}{00000000-0000-4000-8000-000000000004}\u{3000}",
        "0a1b2c3d-0000-4000-8000-00000000cafe",
        "{00000000-0000-4000-8000-000000000004",
        "{00000000000040008000000000000004}",
        "00000000-0000-4000-8000-00000000000",
        "00000000-0000-4000-8000-00000000000g",
    ];
    let output2 = |state: &State| {
        let row = state.output(OutputSlot::Output2).expect("output 2");
        row.source.clone().expect("a source")
    };
    let mut rows = std::collections::BTreeMap::new();
    for token in numbers.into_iter().chain(texts).chain(keys) {
        let named = InputRef::Title(token.to_owned());
        let selected = |state: &State| state.input(named.clone()).map(|input| input.number);
        let expected = match (selected(&state), selected(&moved)) {
            (here, there) if here == there => match here {
                Some(input) => OutputSource::Input(InputRef::from(input)),
                None => OutputSource::MultiView,
            },
            buses if buses == (state.preview, moved.preview) => OutputSource::Preview,
            buses if buses == (state.program, moved.program) => OutputSource::Output,
            other => panic!("{token:?} selects {other:?}"),
        };
        for source in [OutputSource::MultiView, OutputSource::Input(named.clone())] {
            let function = Function::set_output(OutputSlot::Output2, source);
            assert_eq!(client.function(function).await.unwrap(), "Completed");
        }
        let shown = output2(&client.state().await.unwrap());
        assert_eq!(shown, expected, "{token:?}");
        rows.insert(token, shown);
    }
    assert!(sim.uncharacterised().await.is_empty());
    // What the two agree on is what the captures show: a number and a key
    // are never a title, 0 and -1 are the buses, and a text is the first
    // input titled so.
    let input = |number: u32| OutputSource::Input(InputRef::from(number));
    for (token, row) in [
        ("3", input(3)),
        (fourth_key, input(4)),
        ("Shared", input(3)),
        (" ", input(7)),
        ("2147483648", input(8)),
        ("1.0", input(9)),
        ("0", OutputSource::Preview),
        ("-1", OutputSource::Output),
        ("", OutputSource::MultiView),
        ("shared", OutputSource::MultiView),
    ] {
        assert_eq!(rows[token], row, "{token:?}");
    }
}

#[tokio::test]
async fn every_typed_mix_round_trips_through_an_output() {
    use grafton_vmix::function::{OutputSlot, OutputSource};

    let (sim, client, _) = connected(builder()).await;
    let slot = OutputSlot::Output2;
    for number in MixNumber::MAIN.number()..=MixNumber::MAX.number() {
        let source = OutputSource::Mix(MixNumber::try_from(number).unwrap());
        let function = Function::set_output(slot, source.clone());
        assert_eq!(client.function(function).await.unwrap(), "Completed");
        let state = client.state().await.unwrap();
        assert_eq!(state.output(slot).unwrap().source.as_ref(), Some(&source));
    }
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test]
async fn a_reply_timeout_ends_the_connection() {
    let (sim, client, mut events) = connected(builder().command_timeout(ms(150))).await;
    sim.update_faults(|faults| faults.reply_delay = ms(600))
        .await;
    let error = failure(lost(client.version().await));
    assert!(
        matches!(*error, ConnectionError::ReplyTimedOut { timeout } if timeout == ms(150)),
        "{error:?}"
    );
    let (id, reason) = disconnected(next(&mut events).await);
    assert_eq!(id, 1);
    assert!(matches!(
        *failure(reason),
        ConnectionError::ReplyTimedOut { timeout } if timeout == ms(150)
    ));
    assert!(client.connection().is_none());
}

#[tokio::test]
async fn a_peer_close_before_the_reply_ends_the_connection() {
    let (sim, client, mut events) = connected(builder()).await;
    close_at_next_command(&sim, &client).await;
    assert!(matches!(
        lost(client.function(Function::preview_input(2)).await),
        DisconnectReason::Closed
    ));
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Closed)
    ));
}

#[tokio::test]
async fn an_unexpected_reply_ends_the_connection() {
    let (sim, client, mut events) = connected(builder()).await;
    let local = client.connection().unwrap().local;
    reply_next_with(&sim, b"VERSION OK 29.0.0.47\r\n").await;
    let error = failure(lost(client.xml().await));
    assert!(
        matches!(&*error, ConnectionError::UnexpectedLine(line) if line == "VERSION OK 29.0.0.47"),
        "{error:?}"
    );
    let (_, reason) = disconnected(next(&mut events).await);
    assert!(matches!(
        *failure(reason),
        ConnectionError::UnexpectedLine(_)
    ));
    sim.wait_for_connection_closed(sim.connection_from(local).await.unwrap())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_malformed_push_ends_the_connection() {
    let (sim, client, mut events) = connected(builder()).await;
    client.subscribe(Subscription::Tally).await.unwrap();
    next_tally(&mut events).await;
    sim.inject_event("TALLY OK 01x").await;
    let (id, reason) = disconnected(next_change(&mut events).await);
    assert_eq!(id, 1);
    let error = failure(reason);
    assert!(
        matches!(&*error, ConnectionError::UnexpectedLine(line) if line == "TALLY OK 01x"),
        "{error:?}"
    );
    assert!(client.connection().is_none());
    // Only the subscription's tally was counted.
    assert_eq!(client.pushes(Subscription::Tally), 1);
}

/// Windows takes the whole write into its buffers even when the peer never
/// reads: CI saw it accept 32 MiB to a peer with an 8 KiB receive buffer. The
/// write finishes there and the reply times out, so a write that cannot
/// finish can only be set up elsewhere.
#[cfg(not(windows))]
#[tokio::test]
async fn a_write_that_cannot_finish_times_out() {
    // A peer that greets and then never reads.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.write_all(GREETING).await.unwrap();
        tokio::time::sleep(Duration::from_secs(10)).await;
        drop(stream);
    });
    let client = builder().command_timeout(ms(200)).build();
    let mut events = client.events();
    client.connect(address).await.unwrap();
    let text = "x".repeat(32 << 20);
    let function = Function::new("SetText").unwrap().param("Value", &text);
    let gate = Recorder::default();
    match client.function_gated(function, gate.clone()).await {
        Delivery::OutcomeUnknown(reason) => {
            let error = failure(reason);
            assert!(
                matches!(*error, ConnectionError::WriteTimedOut { timeout } if timeout == ms(200)),
                "{error:?}"
            );
        }
        other => panic!("expected an unknown outcome, got {other:?}"),
    }
    assert_eq!(gate.settled(), [Disposition::OutcomeUnknown]);
    // The write never finished, so the gate was never told it had.
    assert_eq!(
        gate.steps(),
        [Step::Admit, Step::Settle(Disposition::OutcomeUnknown)]
    );
    assert_eq!(connection_id(next(&mut events).await), 1);
    let (_, reason) = disconnected(next(&mut events).await);
    assert!(matches!(
        *failure(reason),
        ConnectionError::WriteTimedOut { timeout } if timeout == ms(200)
    ));
    peer.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnecting_answers_the_pending_and_queued_sends() {
    let (sim, client, mut events) = connected(builder().command_timeout(ms(2000))).await;
    let local = client.connection().unwrap().local;
    let hold = sim.hold_next_function().await;
    let held_gate = Recorder::default();
    let held = tokio::spawn(client.function_gated(Function::preview_input(2), held_gate.clone()));
    sim.wait_for_command(|line| line.starts_with("FUNCTION"))
        .await
        .unwrap();
    let queued_gate = Recorder::default();
    let mut queued = Box::pin(client.function_gated(Function::cut_direct(3), queued_gate.clone()));
    let mut plain = Box::pin(client.function(Function::preview_input(4)));
    // One poll each puts both sends in the queue behind the held one.
    tokio::select! {
        biased;
        _ = &mut queued => panic!("the queued send finished early"),
        _ = &mut plain => panic!("the plain send finished early"),
        () = std::future::ready(()) => {}
    }
    client.disconnect().await;
    assert!(matches!(
        held.await.unwrap(),
        Delivery::OutcomeUnknown(DisconnectReason::Requested)
    ));
    assert!(matches!(
        queued.await,
        Delivery::Unsent(Unsent::ConnectionEnded)
    ));
    assert!(matches!(plain.await, Err(Error::ConnectionEnded)));
    assert_eq!(held_gate.settled(), [Disposition::OutcomeUnknown]);
    assert_eq!(queued_gate.settled(), [Disposition::Unsent]);
    assert!(queued_gate.admitted().is_empty());
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Requested)
    ));
    drop(hold);
    sim.wait_for_connection_closed(sim.connection_from(local).await.unwrap())
        .await
        .unwrap();
    assert_eq!(
        sim.functions().await,
        [Function::from(Function::preview_input(2)).to_string()]
    );
}

#[tokio::test]
async fn reconnecting_by_hand_answers_the_pending_command() {
    let (sim, client, mut events) = connected(builder().command_timeout(ms(2000))).await;
    let hold = sim.hold_next_xml_reply().await;
    let pending = tokio::spawn({
        let client = client.clone();
        async move { client.xml().await }
    });
    sim.wait_for_command(|line| line == "XML").await.unwrap();
    let second = client.connect(sim.local_addr()).await.unwrap();
    assert!(matches!(
        lost(pending.await.unwrap()),
        DisconnectReason::Replaced
    ));
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Replaced)
    ));
    assert_eq!(
        connection_id(next(&mut events).await),
        second.connection.get()
    );
    drop(hold);
    assert!(client.xml().await.is_ok());
}

/// The I/O task runs on the runtime that connected. Shut down mid-command,
/// it can answer nothing, so the command is lost with the task.
#[test]
fn a_task_stopped_by_its_runtime_loses_its_command() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let sim = runtime.block_on(sim());
    let hold = runtime.block_on(sim.hold_next_xml_reply());
    let client = builder().command_timeout(ms(2000)).build();
    let mut events = client.events();
    let address = sim.local_addr();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let owner = std::thread::spawn({
        let client = client.clone();
        move || {
            let own = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            own.block_on(client.connect(address)).unwrap();
            // Drive the connection's task until told to stop, then shut
            // its runtime down.
            let _ = own.block_on(stopped);
        }
    });
    runtime.block_on(async {
        assert_eq!(connection_id(next(&mut events).await), 1);
        let pending = tokio::spawn({
            let client = client.clone();
            async move { client.xml().await }
        });
        sim.wait_for_command(|line| line == "XML").await.unwrap();
        stop.send(()).unwrap();
        let error = failure(lost(pending.await.unwrap()));
        assert!(matches!(*error, ConnectionError::TaskStopped), "{error:?}");
        let (id, reason) = disconnected(next(&mut events).await);
        assert_eq!(id, 1);
        assert!(matches!(*failure(reason), ConnectionError::TaskStopped));
        assert!(client.connection().is_none());
    });
    owner.join().unwrap();
    drop(hold);
}

/// The commands queued behind the one a task stopped by its runtime held
/// were never written, and are answered as unsent.
#[test]
fn a_task_stopped_by_its_runtime_leaves_its_queued_commands_unsent() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let sim = runtime.block_on(sim());
    let hold = runtime.block_on(sim.hold_next_xml_reply());
    let client = builder().command_timeout(ms(2000)).build();
    let mut events = client.events();
    let address = sim.local_addr();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let owner = std::thread::spawn({
        let client = client.clone();
        move || {
            let own = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            own.block_on(client.connect(address)).unwrap();
            // Drive the connection's task until told to stop, then shut
            // its runtime down.
            let _ = own.block_on(stopped);
        }
    });
    runtime.block_on(async {
        assert_eq!(connection_id(next(&mut events).await), 1);
        let held = tokio::spawn({
            let client = client.clone();
            async move { client.xml().await }
        });
        sim.wait_for_command(|line| line == "XML").await.unwrap();
        let gate = Recorder::default();
        let mut version = Box::pin(client.version());
        let mut subscribe = Box::pin(client.subscribe(Subscription::Activators));
        let mut unsubscribe = Box::pin(client.unsubscribe(Subscription::Tally));
        let mut function = Box::pin(client.function_gated(Function::cut_direct(3), gate.clone()));
        // One poll each queues them, in this order, behind the held XML.
        tokio::select! {
            biased;
            _ = &mut version => panic!("VERSION finished early"),
            _ = &mut subscribe => panic!("SUBSCRIBE finished early"),
            _ = &mut unsubscribe => panic!("UNSUBSCRIBE finished early"),
            _ = &mut function => panic!("the function finished early"),
            () = std::future::ready(()) => {}
        }
        stop.send(()).unwrap();
        let error = failure(lost(held.await.unwrap()));
        assert!(matches!(*error, ConnectionError::TaskStopped), "{error:?}");
        for queued in [version.await.map(drop), subscribe.await, unsubscribe.await] {
            let error = queued.unwrap_err();
            assert_eq!(error.disposition(), Some(Disposition::Unsent));
            assert!(matches!(error, Error::ConnectionEnded), "{error:?}");
        }
        assert!(matches!(
            function.await,
            Delivery::Unsent(Unsent::ConnectionEnded)
        ));
        assert_eq!(gate.settled(), [Disposition::Unsent]);
        assert!(gate.admitted().is_empty());
        let (id, reason) = disconnected(next(&mut events).await);
        assert_eq!(id, 1);
        assert!(matches!(*failure(reason), ConnectionError::TaskStopped));
        assert!(client.connection().is_none());
        assert_eq!(received(&sim, 1).await, ["XML"]);
    });
    owner.join().unwrap();
    drop(hold);
}

#[tokio::test]
async fn without_a_connection_commands_fail_and_gates_settle_unsent() {
    let client = builder().build();
    assert!(matches!(client.version().await, Err(Error::NotConnected)));
    assert!(matches!(client.xml().await, Err(Error::NotConnected)));
    assert!(matches!(
        client.function(Function::preview_input(1)).await,
        Err(Error::NotConnected)
    ));
    let gate = Recorder::default();
    assert!(matches!(
        client
            .function_gated(Function::preview_input(1), gate.clone())
            .await,
        Delivery::Unsent(Unsent::NotConnected)
    ));
    assert_eq!(gate.settled(), [Disposition::Unsent]);
    assert!(gate.admitted().is_empty());
}

#[tokio::test]
async fn a_gated_send_is_queued_when_first_polled() {
    let sim = sim().await;
    let client = builder().build();
    // Dropped before its first poll: nothing is sent, and the gate settles.
    let (sim_dropped, client_dropped, _events) = connected(builder()).await;
    let dropped = Recorder::default();
    drop(client_dropped.function_gated(Function::cut_direct(2), dropped.clone()));
    assert_eq!(dropped.settled(), [Disposition::Unsent]);
    assert!(dropped.admitted().is_empty());
    assert_eq!(client_dropped.version().await.unwrap(), "29.0.0.47");
    assert!(sim_dropped.functions().await.is_empty());
    // Made before a connection exists, it goes out on the connection current
    // when it is polled.
    let gate = Recorder::default();
    let send = client.function_gated(Function::preview_input(2), gate.clone());
    let info = client.connect(sim.local_addr()).await.unwrap();
    assert!(matches!(send.await, Delivery::Acknowledged(text) if text == "Completed"));
    assert_eq!(gate.admitted(), [info.connection.get()]);
    assert_eq!(gate.settled(), [Disposition::Acknowledged]);
}

#[tokio::test]
async fn a_refused_function_is_never_written() {
    let (sim, client, _events) = connected(builder()).await;
    let gate = Recorder::refusing();
    assert!(matches!(
        client
            .function_gated(Function::cut_direct(2), gate.clone())
            .await,
        Delivery::Unsent(Unsent::Refused("operator has control"))
    ));
    assert_eq!(gate.admitted(), [1]);
    assert_eq!(gate.settled(), [Disposition::Unsent]);
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert!(sim.functions().await.is_empty());
}

type Preparation = Result<(), &'static str>;

/// Exercises a preparation that has to register an I/O task waker.
struct PreparingGate {
    started: Option<oneshot::Sender<ConnectionId>>,
    ready: oneshot::Receiver<Preparation>,
    recorder: Recorder,
}

impl PreparingGate {
    fn new(
        recorder: Recorder,
    ) -> (
        Self,
        oneshot::Receiver<ConnectionId>,
        oneshot::Sender<Preparation>,
    ) {
        let (started, entered) = oneshot::channel();
        let (complete, ready) = oneshot::channel();
        (
            Self {
                started: Some(started),
                ready,
                recorder,
            },
            entered,
            complete,
        )
    }
}

impl SendGate for PreparingGate {
    type Refusal = &'static str;

    fn poll_prepare(
        &mut self,
        connection: ConnectionId,
        cx: &mut Context<'_>,
    ) -> Poll<Preparation> {
        if let Some(started) = self.started.take() {
            let _ = started.send(connection);
        }
        Pin::new(&mut self.ready)
            .poll(cx)
            .map(|ready| ready.unwrap_or(Err("preparation canceled")))
    }

    fn admit(&mut self, connection: ConnectionId) -> Result<(), Self::Refusal> {
        self.recorder.admit(connection)
    }

    fn written(&mut self) {
        self.recorder.written();
    }

    fn settle(self, disposition: Disposition) {
        self.recorder.settle(disposition);
    }
}

#[tokio::test]
async fn preparation_preserves_command_order_and_keeps_pushes_flowing() {
    let (sim, client, mut events) = connected(builder().command_timeout(WAIT)).await;
    client.subscribe(Subscription::Tally).await.unwrap();
    let _ = next_tally(&mut events).await;
    let hold = sim.hold_next_xml_reply().await;
    let first_xml = tokio::spawn({
        let client = client.clone();
        async move { client.xml().await }
    });
    sim.wait_for_command(|line| line == "XML").await.unwrap();

    let recorder = Recorder::default();
    let (gate, mut entered, complete) = PreparingGate::new(recorder.clone());
    let mut gated = Box::pin(client.function_gated(Function::preview_input(2), gate));
    let mut later_xml = Box::pin(client.xml());
    // One poll submits each job behind the XML request already on the wire.
    tokio::select! {
        biased;
        _ = &mut gated => panic!("gated send finished early"),
        _ = &mut later_xml => panic!("later XML finished early"),
        () = std::future::ready(()) => {}
    }
    assert_eq!(entered.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    hold.release();
    first_xml.await.unwrap().unwrap();
    let connection = tokio::time::timeout(WAIT, entered).await.unwrap().unwrap();
    assert_eq!(connection, client.connection().unwrap().connection);

    sim.inject_event("TALLY OK 0120").await;
    assert_eq!(next_tally(&mut events).await, "0120");
    assert!(recorder.steps().is_empty());
    assert_eq!(sim.commands().await, ["SUBSCRIBE TALLY", "XML"]);

    complete.send(Ok(())).unwrap();
    let (delivery, document) = tokio::time::timeout(WAIT, async { tokio::join!(gated, later_xml) })
        .await
        .unwrap();
    assert!(matches!(delivery, Delivery::Acknowledged(_)));
    assert_eq!(
        grafton_vmix::State::parse(&document.unwrap())
            .unwrap()
            .preview,
        Some(2)
    );
    assert_eq!(
        sim.commands().await,
        [
            "SUBSCRIBE TALLY",
            "XML",
            "FUNCTION PreviewInput Input=2",
            "XML"
        ]
    );
    assert_eq!(
        recorder.steps(),
        [
            Step::Admit,
            Step::Written,
            Step::Settle(Disposition::Acknowledged)
        ]
    );
}

#[tokio::test]
async fn queued_sends_and_preparation_progress_through_a_readable_push_batch() {
    use std::fmt::Write as _;
    use tokio::io::{AsyncBufReadExt, BufReader};

    const PUSHES: u64 = 128;

    struct YieldingGate {
        client: Client,
        first_poll: Option<u64>,
        observations: Option<oneshot::Sender<(u64, u64)>>,
    }

    impl SendGate for YieldingGate {
        type Refusal = std::convert::Infallible;

        fn poll_prepare(
            &mut self,
            _connection: ConnectionId,
            cx: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Refusal>> {
            let pushes = self.client.pushes(Subscription::Activators);
            if let Some(first) = self.first_poll {
                self.observations
                    .take()
                    .unwrap()
                    .send((first, pushes))
                    .unwrap();
                Poll::Ready(Ok(()))
            } else {
                self.first_poll = Some(pushes);
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }

        fn admit(&mut self, _connection: ConnectionId) -> Result<(), Self::Refusal> {
            Ok(())
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (queued, can_reply) = oneshot::channel();
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        stream.set_nodelay(true).unwrap();
        let mut stream = BufReader::new(stream);
        stream.get_mut().write_all(GREETING).await.unwrap();
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        assert_eq!(line, "VERSION\r\n");
        can_reply.await.unwrap();

        // One write leaves available lines after the client reads its reply.
        let mut batch = String::from("VERSION OK 29.0.0.47\r\n");
        for input in 1..=PUSHES {
            write!(batch, "ACTS OK Input {input} 1\r\n").unwrap();
        }
        stream.get_mut().write_all(batch.as_bytes()).await.unwrap();
        line.clear();
        stream.read_line(&mut line).await.unwrap();
        assert_eq!(line, "FUNCTION PreviewInput Input=2\r\n");
        stream
            .get_mut()
            .write_all(b"FUNCTION OK Completed\r\n")
            .await
            .unwrap();
    });

    let client = builder().command_timeout(WAIT).build();
    let mut events = client.events();
    client.connect(address).await.unwrap();
    let (observations, observed) = oneshot::channel();
    let gate = YieldingGate {
        client: client.clone(),
        first_poll: None,
        observations: Some(observations),
    };
    let mut version = std::pin::pin!(client.version());
    let mut send = std::pin::pin!(client.function_gated(Function::preview_input(2), gate));
    // Queue the version query before the function, then allow the reply and
    // its batch of pushes to arrive.
    tokio::select! {
        biased;
        _ = &mut version => panic!("version answered before the reply"),
        _ = &mut send => panic!("function answered before its turn"),
        () = std::future::ready(()) => {}
    }
    queued.send(()).unwrap();
    let (version, delivery) = tokio::time::timeout(WAIT, async { tokio::join!(version, send) })
        .await
        .unwrap();
    assert_eq!(version.unwrap(), "29.0.0.47");
    assert!(matches!(delivery, Delivery::Acknowledged(_)));
    let (first, ready) = observed.await.unwrap();
    assert!(
        0 < first && first <= ready && ready < PUSHES,
        "preparation polled at {first} and {ready} of {PUSHES} pushes"
    );
    for input in 1..=PUSHES {
        assert_eq!(
            next_activator(&mut events).await,
            format!("Input {input} 1")
        );
    }
    peer.await.unwrap();
}

#[tokio::test]
async fn a_preparation_refusal_settles_without_admitting() {
    let (sim, client, _events) = connected(builder()).await;
    let recorder = Recorder::default();
    let (gate, _entered, complete) = PreparingGate::new(recorder.clone());
    complete.send(Err("precondition unavailable")).unwrap();

    assert!(matches!(
        client
            .function_gated(Function::preview_input(2), gate)
            .await,
        Delivery::Unsent(Unsent::Refused("precondition unavailable"))
    ));
    assert_eq!(recorder.steps(), [Step::Settle(Disposition::Unsent)]);
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert!(sim.functions().await.is_empty());
}

#[tokio::test]
async fn replacing_a_connection_settles_a_preparing_send_without_writing() {
    let (sim, client, mut events) = connected(builder()).await;
    let recorder = Recorder::default();
    let (gate, entered, complete) = PreparingGate::new(recorder.clone());
    let send = tokio::spawn(client.function_gated(Function::preview_input(2), gate));
    let original = tokio::time::timeout(WAIT, entered).await.unwrap().unwrap();
    let replacement = client.connect(sim.local_addr()).await.unwrap();
    assert_ne!(original, replacement.connection);
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Replaced)
    ));
    assert!(matches!(
        tokio::time::timeout(WAIT, send).await.unwrap().unwrap(),
        Delivery::Unsent(Unsent::ConnectionEnded)
    ));
    assert!(complete.send(Ok(())).is_err());
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert!(sim.functions().await.is_empty());
    assert_eq!(recorder.steps(), [Step::Settle(Disposition::Unsent)]);
}

#[tokio::test]
async fn a_peer_close_settles_a_preparing_send_without_admitting() {
    let (sim, client, mut events) = connected(builder()).await;
    let recorder = Recorder::default();
    let (gate, entered, _complete) = PreparingGate::new(recorder.clone());
    let send = tokio::spawn(client.function_gated(Function::preview_input(2), gate));
    tokio::time::timeout(WAIT, entered).await.unwrap().unwrap();
    drop(sim);
    assert!(matches!(
        tokio::time::timeout(WAIT, send).await.unwrap().unwrap(),
        Delivery::Unsent(Unsent::ConnectionEnded)
    ));
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Closed)
    ));
    assert_eq!(recorder.steps(), [Step::Settle(Disposition::Unsent)]);
}

#[tokio::test]
async fn every_outcome_settles_the_gate_once() {
    let (sim, client, _events) = connected(builder()).await;
    let acknowledged = Recorder::default();
    assert!(matches!(
        client
            .function_gated(Function::preview_input(2), acknowledged.clone())
            .await,
        Delivery::Acknowledged(text) if text == "Completed"
    ));
    assert_eq!(acknowledged.settled(), [Disposition::Acknowledged]);

    sim.update_faults(|faults| faults.next_function_error = Some("Invalid Parameters.".to_owned()))
        .await;
    let rejected = Recorder::default();
    assert!(matches!(
        client
            .function_gated(Function::preview_input(99), rejected.clone())
            .await,
        Delivery::Rejected(text) if text == "Invalid Parameters."
    ));
    assert_eq!(rejected.settled(), [Disposition::Rejected]);

    reply_next_with(&sim, b"NONSENSE\r\n").await;
    let unknown = Recorder::default();
    match client
        .function_gated(Function::preview_input(3), unknown.clone())
        .await
    {
        Delivery::OutcomeUnknown(reason) => assert!(
            matches!(&*failure(reason), ConnectionError::UnexpectedLine(line) if line == "NONSENSE")
        ),
        other => panic!("expected an unknown outcome, got {other:?}"),
    }
    assert_eq!(unknown.settled(), [Disposition::OutcomeUnknown]);

    // That reply ended the connection.
    let unsent = Recorder::default();
    assert!(matches!(
        client
            .function_gated(Function::preview_input(3), unsent.clone())
            .await,
        Delivery::Unsent(Unsent::NotConnected)
    ));
    assert_eq!(unsent.settled(), [Disposition::Unsent]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gate_settles_after_its_caller_stops_waiting() {
    let (sim, client, _events) = connected(builder().command_timeout(ms(2000))).await;
    let hold = sim.hold_next_function().await;
    let gate = Recorder::default();
    let caller = tokio::spawn(client.function_gated(Function::preview_input(2), gate.clone()));
    sim.wait_for_command(|line| line.starts_with("FUNCTION"))
        .await
        .unwrap();
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    assert!(gate.settled().is_empty());
    hold.release();
    gate.wait_settled(1).await;
    tokio::time::sleep(ms(50)).await;
    assert_eq!(gate.settled(), [Disposition::Acknowledged]);
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
}

#[tokio::test]
async fn written_runs_between_admit_and_settle() {
    let (sim, client, _events) = connected(builder()).await;
    let acknowledged = Recorder::default();
    assert!(matches!(
        client
            .function_gated(Function::preview_input(2), acknowledged.clone())
            .await,
        Delivery::Acknowledged(_)
    ));
    assert_eq!(
        acknowledged.steps(),
        [
            Step::Admit,
            Step::Written,
            Step::Settle(Disposition::Acknowledged)
        ]
    );

    sim.update_faults(|faults| faults.next_function_error = Some("Invalid Parameters.".to_owned()))
        .await;
    let rejected = Recorder::default();
    assert!(matches!(
        client
            .function_gated(Function::preview_input(99), rejected.clone())
            .await,
        Delivery::Rejected(_)
    ));
    assert_eq!(
        rejected.steps(),
        [
            Step::Admit,
            Step::Written,
            Step::Settle(Disposition::Rejected)
        ]
    );

    // Written in full, then a reply that ends the connection.
    reply_next_with(&sim, b"NONSENSE\r\n").await;
    let unknown = Recorder::default();
    assert!(matches!(
        client
            .function_gated(Function::preview_input(3), unknown.clone())
            .await,
        Delivery::OutcomeUnknown(_)
    ));
    assert_eq!(
        unknown.steps(),
        [
            Step::Admit,
            Step::Written,
            Step::Settle(Disposition::OutcomeUnknown)
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn written_runs_while_the_reply_is_pending() {
    let (sim, client, _events) = connected(builder().command_timeout(ms(2000))).await;
    let hold = sim.hold_next_function_reply().await;
    let gate = Recorder::default();
    let send = tokio::spawn(client.function_gated(Function::preview_input(2), gate.clone()));
    gate.wait_written().await;
    // The simulator has performed the function but holds its reply, so the
    // send cannot have settled.
    assert_eq!(gate.steps(), [Step::Admit, Step::Written]);
    assert!(!send.is_finished());
    hold.release();
    assert!(matches!(
        send.await.unwrap(),
        Delivery::Acknowledged(text) if text == "Completed"
    ));
    assert_eq!(
        gate.steps(),
        [
            Step::Admit,
            Step::Written,
            Step::Settle(Disposition::Acknowledged)
        ]
    );
}

#[tokio::test]
async fn a_refused_gate_is_never_told_written() {
    let (sim, client, _events) = connected(builder()).await;
    let gate = Recorder::refusing();
    assert!(matches!(
        client
            .function_gated(Function::cut_direct(2), gate.clone())
            .await,
        Delivery::Unsent(Unsent::Refused(_))
    ));
    assert_eq!(
        gate.steps(),
        [Step::Admit, Step::Settle(Disposition::Unsent)]
    );
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert!(sim.functions().await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unsent_gate_is_never_told_written() {
    // No connection.
    let gate = Recorder::default();
    assert!(matches!(
        builder()
            .build()
            .function_gated(Function::preview_input(1), gate.clone())
            .await,
        Delivery::Unsent(Unsent::NotConnected)
    ));
    assert_eq!(gate.steps(), [Step::Settle(Disposition::Unsent)]);

    // The connection ends while the send is queued, before its admission.
    let (sim, client, _events) = connected(builder().command_timeout(ms(2000))).await;
    let hold = sim.hold_next_function().await;
    let held_gate = Recorder::default();
    let held = tokio::spawn(client.function_gated(Function::preview_input(2), held_gate.clone()));
    held_gate.wait_written().await;
    let queued_gate = Recorder::default();
    let mut queued = Box::pin(client.function_gated(Function::cut_direct(3), queued_gate.clone()));
    // One poll puts the send in the queue behind the held one.
    tokio::select! {
        biased;
        _ = &mut queued => panic!("the queued send finished early"),
        () = std::future::ready(()) => {}
    }
    client.disconnect().await;
    assert!(matches!(
        queued.await,
        Delivery::Unsent(Unsent::ConnectionEnded)
    ));
    assert_eq!(queued_gate.steps(), [Step::Settle(Disposition::Unsent)]);
    // The held send was written, so it was told so before it settled.
    assert!(matches!(
        held.await.unwrap(),
        Delivery::OutcomeUnknown(DisconnectReason::Requested)
    ));
    assert_eq!(
        held_gate.steps(),
        [
            Step::Admit,
            Step::Written,
            Step::Settle(Disposition::OutcomeUnknown)
        ]
    );
    drop(hold);
}

#[tokio::test]
async fn a_lagging_receiver_is_told_how_many_events_it_missed() {
    let sim = sim().await;
    let client = builder().event_capacity(1).build();
    let mut events = client.events();
    client.connect(sim.local_addr()).await.unwrap();
    client.disconnect().await;
    client.connect(sim.local_addr()).await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        Event::Lagged { missed: 2 }
    ));
    assert_eq!(connection_id(next(&mut events).await), 2);
}

#[tokio::test]
async fn a_lost_connection_is_reestablished_with_its_subscriptions() {
    let (sim, client, mut events) = connected(reconnecting()).await;
    client.subscribe(Subscription::Activators).await.unwrap();
    client.subscribe(Subscription::Tally).await.unwrap();
    assert!(
        sim.update_connection_faults(
            sim.connection_from(client.connection().unwrap().local)
                .await
                .unwrap(),
            |faults| faults.close_after_commands = Some(2),
        )
        .await
    );
    assert!(matches!(
        lost(client.version().await),
        DisconnectReason::Closed
    ));
    assert!(matches!(
        disconnected(next_change(&mut events).await),
        (1, DisconnectReason::Closed)
    ));
    assert_eq!(connection_id(next_change(&mut events).await), 2);
    // The tally subscription, re-sent last, brings the current tally.
    next_tally(&mut events).await;
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(
        received(&sim, 2).await,
        ["SUBSCRIBE ACTS", "SUBSCRIBE TALLY", "VERSION"]
    );
}

#[tokio::test]
async fn admit_is_given_the_reconnected_connection() {
    let (sim, client, mut events) = connected(reconnecting()).await;
    lose(&sim, &client).await;
    let reconnected = next_connected(&mut events).await;
    let gate = Recorder::default();
    assert!(matches!(
        client
            .function_gated(Function::preview_input(2), gate.clone())
            .await,
        Delivery::Acknowledged(_)
    ));
    assert_eq!(gate.admitted(), [reconnected.connection.get()]);
    assert_eq!(reconnected.connection.get(), 2);
}

#[tokio::test]
async fn failed_attempts_are_reported_with_their_backoff() {
    let (sim, client, mut events) = connected(reconnecting()).await;
    lose_to_refusing(&sim, &client).await;
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Closed)
    ));
    for (expected_attempt, expected_delay) in [(1, ms(40)), (2, ms(80)), (3, ms(100))] {
        match next(&mut events).await {
            Event::Retrying {
                attempt,
                retry_in,
                error,
            } => {
                assert_eq!((attempt, retry_in), (expected_attempt, expected_delay));
                match &*error {
                    ConnectError::Failed {
                        endpoint: failed,
                        source,
                    } => {
                        assert_eq!(*failed, endpoint(&sim));
                        assert!(source.to_string().contains("greeting"), "{source}");
                    }
                    other => panic!("expected ConnectError::Failed, got {other:?}"),
                }
            }
            other => panic!("expected Retrying, got {other:?}"),
        }
    }
    sim.update_accept_faults(|faults| *faults = AcceptFaults::default())
        .await;
    assert_eq!(next_connected(&mut events).await.connection.get(), 2);
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
}

#[tokio::test]
async fn disconnect_stops_reconnecting() {
    // Long enough delays that the test sees the first failure well before
    // the second attempt.
    let backoff = Backoff::new(ms(200), ms(400));
    let (sim, client, mut events) = connected(builder().reconnect(backoff)).await;
    lose_to_refusing(&sim, &client).await;
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Closed)
    ));
    assert!(matches!(
        next(&mut events).await,
        Event::Retrying { attempt: 1, .. }
    ));
    client.disconnect().await;
    sim.update_accept_faults(|faults| *faults = AcceptFaults::default())
        .await;
    assert!(quiet(&mut events, ms(400)).await);
    assert!(client.connection().is_none());
}

#[tokio::test]
async fn tally_pushes_arrive_as_events() {
    let (sim, client, mut events) = connected(builder()).await;
    client.subscribe(Subscription::Tally).await.unwrap();
    let initial = next_tally(&mut events).await;
    assert!(initial.starts_with("1002"), "{initial}");
    sim.inject_event("TALLY OK 0120").await;
    assert_eq!(next_tally(&mut events).await, "0120");
    // A push that arrives ahead of a reply is delivered, and the reply read.
    let hold = sim.hold_next_xml_reply().await;
    let xml = tokio::spawn({
        let client = client.clone();
        async move { client.xml().await }
    });
    sim.wait_for_command(|line| line == "XML").await.unwrap();
    sim.inject_event("TALLY OK 2100").await;
    hold.release();
    assert!(xml.await.unwrap().unwrap().starts_with("<vmix>"));
    assert_eq!(next_tally(&mut events).await, "2100");
    client.unsubscribe(Subscription::Tally).await.unwrap();
    sim.inject_event("TALLY OK 1000").await;
    assert!(quiet(&mut events, ms(200)).await);
    assert!(
        sim.commands()
            .await
            .contains(&"UNSUBSCRIBE TALLY".to_owned())
    );
}

#[tokio::test]
async fn a_pending_tally_is_answered_by_its_reply_after_an_earlier_push() {
    let (sim, client, mut events) = connected(builder().command_timeout(ms(2000))).await;
    client.subscribe(Subscription::Tally).await.unwrap();
    let current = next_tally(&mut events).await;
    sim.update_faults(|faults| faults.reply_delay = ms(500))
        .await;
    let pending = tokio::spawn({
        let client = client.clone();
        async move { client.tally().await }
    });
    sim.wait_for_command(|line| line == "TALLY").await.unwrap();
    sim.inject_event("TALLY OK 2001").await;
    // The push came before the reply, and the reply is the last tally line
    // before the fence.
    assert_eq!(pending.await.unwrap().unwrap().to_string(), current);
    // Both were counted before the query was answered, and both are
    // delivered, in the order vMix sent them.
    assert_eq!(pushes(&client), (3, 0));
    assert_eq!(next_tally(&mut events).await, "2001");
    assert_eq!(next_tally(&mut events).await, current);
    assert_eq!(
        client.connection().map(|info| info.connection.get()),
        Some(1)
    );
    assert_eq!(
        sim.commands().await,
        ["SUBSCRIBE TALLY", "TALLY", "VERSION"]
    );
}

#[tokio::test]
async fn a_pending_activator_takes_only_its_own_line() {
    let (sim, client, mut events) = connected(builder().command_timeout(ms(2000))).await;
    client.subscribe(Subscription::Activators).await.unwrap();
    sim.update_faults(|faults| faults.reply_delay = ms(300))
        .await;
    let pending = tokio::spawn({
        let client = client.clone();
        async move { client.activator("Input").await }
    });
    sim.wait_for_command(|line| line == "ACTS Input")
        .await
        .unwrap();
    sim.inject_event("ACTS OK InputPreview 3 1").await;
    let program = pending.await.unwrap().unwrap();
    assert_eq!((program.name(), program.input()), ("Input", Some(1)));
    // Both lines were counted before the query was answered: the change of
    // another activator, and the reply, which cannot be told apart from a
    // push of this one.
    assert_eq!(pushes(&client), (0, 2));
    assert_eq!(next_activator(&mut events).await, "InputPreview 3 1");
    assert_eq!(next_activator(&mut events).await, "Input 1 1");
    assert_eq!(
        client.connection().map(|info| info.connection.get()),
        Some(1)
    );
    assert_eq!(
        sim.commands().await,
        ["SUBSCRIBE ACTS", "ACTS Input", "VERSION"]
    );
}

#[tokio::test]
async fn activator_pushes_arrive_as_events() {
    let (sim, client, mut events) = connected(builder()).await;
    client.subscribe(Subscription::Activators).await.unwrap();
    sim.operate(OperatorAction::Preview { input: 3 }).await;
    assert_eq!(next_activator(&mut events).await, "InputPreview 4 0");
    assert_eq!(next_activator(&mut events).await, "InputPreview 3 1");
}

/// The client's push counts, tally first.
fn pushes(client: &Client) -> (u64, u64) {
    (
        client.pushes(Subscription::Tally),
        client.pushes(Subscription::Activators),
    )
}

#[tokio::test]
async fn pushes_are_counted_by_kind() {
    let client = builder().build();
    assert_eq!(pushes(&client), (0, 0));
    let (sim, client, mut events) = connected(builder()).await;
    assert_eq!(pushes(&client), (0, 0));
    client.subscribe(Subscription::Activators).await.unwrap();
    client.subscribe(Subscription::Tally).await.unwrap();
    // The tally that follows SUBSCRIBE TALLY is a push.
    next_tally(&mut events).await;
    assert_eq!(pushes(&client), (1, 0));
    sim.inject_event("TALLY OK 0120").await;
    assert_eq!(next_tally(&mut events).await, "0120");
    assert_eq!(pushes(&client), (2, 0));
    sim.inject_event("ACTS OK Input 2 1").await;
    assert_eq!(next_activator(&mut events).await, "Input 2 1");
    assert_eq!(pushes(&client), (2, 1));
    sim.inject_event("ACTS OK InputPreview 3 1").await;
    assert_eq!(next_activator(&mut events).await, "InputPreview 3 1");
    sim.inject_event("TALLY OK 2100").await;
    assert_eq!(next_tally(&mut events).await, "2100");
    // A round trip reads every line sent before it.
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(pushes(&client), (3, 2));
}

#[tokio::test]
async fn a_tally_reply_is_counted_only_while_subscribed() {
    let (sim, client, mut events) = connected(builder()).await;
    client.tally().await.unwrap();
    assert_eq!(pushes(&client), (0, 0));
    client.subscribe(Subscription::Tally).await.unwrap();
    let current = next_tally(&mut events).await;
    assert_eq!(pushes(&client), (1, 0));
    // The reply cannot be told apart from a push, so it is delivered and
    // counted as one, before the query is answered: one event, one count.
    assert_eq!(client.tally().await.unwrap().to_string(), current);
    assert_eq!(pushes(&client), (2, 0));
    assert_eq!(next_tally(&mut events).await, current);
    // Once the unsubscribe is acknowledged, a reply is only a reply again.
    client.unsubscribe(Subscription::Tally).await.unwrap();
    client.tally().await.unwrap();
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(pushes(&client), (2, 0));
    assert!(quiet(&mut events, ms(50)).await);
    // Only the subscribed query wrote a fence.
    assert_eq!(
        sim.commands().await,
        [
            "TALLY",
            "SUBSCRIBE TALLY",
            "TALLY",
            "VERSION",
            "UNSUBSCRIBE TALLY",
            "TALLY",
            "VERSION"
        ]
    );
}

/// Every byte the simulator received on its `n`th connection.
async fn written(sim: &SimServer, n: u64) -> String {
    sim.transcript()
        .await
        .iter()
        .filter(|exchange| {
            exchange.connection.get() == n && exchange.direction == Direction::Received
        })
        .map(|exchange| String::from_utf8_lossy(&exchange.bytes))
        .collect()
}

#[tokio::test]
async fn a_query_is_fenced_only_while_its_topic_is_subscribed() {
    let (sim, client, mut events) = connected(builder()).await;
    // Subscribed to nothing, each query is written alone, and its reply is
    // no event.
    let tally = client.tally().await.unwrap();
    assert_eq!(program(&client).await, Some(1));
    assert_eq!(pushes(&client), (0, 0));
    assert_eq!(sim.commands().await, ["TALLY", "ACTS Input"]);
    assert_eq!(written(&sim, 1).await, "TALLY\r\nACTS Input\r\n");
    // A subscription fences only the query whose reply has its pushes'
    // shape.
    client.subscribe(Subscription::Activators).await.unwrap();
    assert_eq!(client.tally().await.unwrap(), tally);
    assert_eq!(pushes(&client), (0, 0));
    assert_eq!(program(&client).await, Some(1));
    assert_eq!(pushes(&client), (0, 1));
    assert_eq!(next_activator(&mut events).await, "Input 1 1");
    assert!(quiet(&mut events, ms(50)).await);
    assert_eq!(
        written(&sim, 1).await,
        "TALLY\r\nACTS Input\r\nSUBSCRIBE ACTS\r\nTALLY\r\nACTS Input\r\nVERSION\r\n"
    );
}

#[tokio::test]
async fn a_refused_fenced_query_is_rejected_and_its_fence_consumed() {
    let (sim, client, mut events) = connected(builder()).await;
    client.subscribe(Subscription::Activators).await.unwrap();
    assert!(matches!(
        client.activator("Overlay1").await,
        Err(Error::Rejected(message)) if message == "No Input"
    ));
    // The fence's reply was read with the query: the next command reads its
    // own, on the same connection.
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(
        client.connection().map(|info| info.connection.get()),
        Some(1)
    );
    assert_eq!(pushes(&client), (0, 0));
    assert!(quiet(&mut events, ms(50)).await);
    assert_eq!(
        sim.commands().await,
        ["SUBSCRIBE ACTS", "ACTS Overlay1", "VERSION", "VERSION"]
    );
}

#[tokio::test]
async fn a_query_issued_right_after_subscribe_is_fenced() {
    let (sim, client, mut events) = connected(builder()).await;
    // The subscription is queued first, so its SUBSCRIBE is written first.
    let (subscribed, tally) = tokio::join!(client.subscribe(Subscription::Tally), client.tally());
    subscribed.unwrap();
    let tally = tally.unwrap().to_string();
    // The tally that follows SUBSCRIBE TALLY and the reply are both tally
    // lines before the fence; the reply, the later, answers.
    assert_eq!(pushes(&client), (2, 0));
    assert_eq!(next_tally(&mut events).await, tally);
    assert_eq!(next_tally(&mut events).await, tally);
    assert_eq!(
        sim.commands().await,
        ["SUBSCRIBE TALLY", "TALLY", "VERSION"]
    );
}

#[tokio::test]
async fn a_query_racing_unsubscribe_follows_its_connections_subscription() {
    let (sim, client, mut events) = connected(builder().command_timeout(ms(2000))).await;
    client.subscribe(Subscription::Tally).await.unwrap();
    let current = next_tally(&mut events).await;
    // Unsubscribing while a fenced query waits for its reply: the query was
    // written subscribed, so it is answered through its fence, and its
    // reply is an event.
    sim.update_faults(|faults| faults.reply_delay = ms(300))
        .await;
    let pending = tokio::spawn({
        let client = client.clone();
        async move { client.tally().await }
    });
    sim.wait_for_command(|line| line == "TALLY").await.unwrap();
    client.unsubscribe(Subscription::Tally).await.unwrap();
    assert_eq!(pending.await.unwrap().unwrap().to_string(), current);
    assert_eq!(next_tally(&mut events).await, current);
    assert_eq!(pushes(&client), (2, 0));
    sim.update_faults(|faults| *faults = Faults::default())
        .await;
    // A query issued after an unsubscribe is written once vMix has
    // acknowledged it, so it is no longer fenced, though the client forgot
    // the subscription before either was written.
    client.subscribe(Subscription::Tally).await.unwrap();
    assert_eq!(next_tally(&mut events).await, current);
    let (unsubscribed, tally) =
        tokio::join!(client.unsubscribe(Subscription::Tally), client.tally());
    unsubscribed.unwrap();
    assert_eq!(tally.unwrap().to_string(), current);
    assert_eq!(pushes(&client), (3, 0));
    assert!(quiet(&mut events, ms(50)).await);
    assert_eq!(
        sim.commands().await,
        [
            "SUBSCRIBE TALLY",
            "TALLY",
            "VERSION",
            "UNSUBSCRIBE TALLY",
            "SUBSCRIBE TALLY",
            "UNSUBSCRIBE TALLY",
            "TALLY"
        ]
    );
}

/// The next push of either kind, as the text after its `OK`, with its
/// ordinal.
async fn next_push(events: &mut Events) -> (String, u64) {
    loop {
        match next(events).await {
            Event::Tally { tally, ordinal, .. } => return (tally.to_string(), ordinal),
            Event::Activator {
                activator, ordinal, ..
            } => return (activator.to_string(), ordinal),
            _ => {}
        }
    }
}

/// The text after `OK` of every `TALLY OK` and `ACTS OK` line the simulator
/// sent on its `n`th connection after it received `command`, in order.
async fn sent_after(sim: &SimServer, n: u64, command: &str) -> Vec<String> {
    let transcript = sim.transcript().await;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    transcript
        .iter()
        .filter(|exchange| exchange.connection.get() == n)
        .skip_while(|exchange| {
            exchange.direction != Direction::Received || text(&exchange.bytes).trim_end() != command
        })
        .filter(|exchange| exchange.direction == Direction::Sent)
        .flat_map(|exchange| {
            text(&exchange.bytes)
                .split("\r\n")
                .filter_map(|line| {
                    line.strip_prefix("TALLY OK ")
                        .or_else(|| line.strip_prefix("ACTS OK "))
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The next `count` pushes, checked to carry the ordinals that follow
/// `before`.
async fn pushes_after(events: &mut Events, before: u64, count: u64) -> Vec<String> {
    let mut delivered = Vec::new();
    for expected in before + 1..=before + count {
        let (text, ordinal) = next_push(events).await;
        assert_eq!(ordinal, expected, "{text}");
        delivered.push(text);
    }
    delivered
}

// A query on a connection subscribed to its topic, while vMix changes that
// topic: the tally pushed for each cut comes before the reply.
#[tokio::test]
async fn a_tally_query_racing_two_cuts_delivers_every_line_and_answers_the_latest() {
    let (sim, client, mut events) = connected(builder().command_timeout(ms(2000))).await;
    client.subscribe(Subscription::Tally).await.unwrap();
    assert!(next_tally(&mut events).await.starts_with("1002"));
    let before = client.pushes(Subscription::Tally);
    sim.update_faults(|faults| faults.reply_delay = ms(500))
        .await;
    let pending = tokio::spawn({
        let client = client.clone();
        async move { client.tally().await }
    });
    sim.wait_for_command(|line| line == "TALLY").await.unwrap();
    sim.operate(OperatorAction::Cut { input: 3 }).await;
    sim.operate(OperatorAction::Cut { input: 4 }).await;
    let answer = pending.await.unwrap().unwrap().to_string();
    // Input 3 cut to Program, input 4 cut to Program, then the reply: the
    // lines the simulator sent, in order.
    let delivered = pushes_after(&mut events, before, 3).await;
    assert!(delivered[0].starts_with("0012"), "{delivered:?}");
    assert!(delivered[1].starts_with("0001"), "{delivered:?}");
    assert_eq!(delivered[2], delivered[1]);
    assert_eq!(delivered, sent_after(&sim, 1, "TALLY").await);
    assert_eq!(client.pushes(Subscription::Tally), before + 3);
    // The reply answers: the tally with input 4 on Program.
    assert_eq!(answer, delivered[2]);
    // Nothing else follows: a round trip reads every line sent before it.
    sim.update_faults(|faults| *faults = Faults::default())
        .await;
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(client.pushes(Subscription::Tally), before + 3);
    assert!(quiet(&mut events, ms(50)).await);
}

// A query on a connection subscribed to its topic, while vMix changes that
// topic: both edges of the cut come before the reply.
#[tokio::test]
async fn an_activator_query_racing_a_cut_delivers_both_edges_and_answers_the_activation() {
    let (sim, client, mut events) = connected(builder().command_timeout(ms(2000))).await;
    client.subscribe(Subscription::Activators).await.unwrap();
    let before = client.pushes(Subscription::Activators);
    sim.update_faults(|faults| faults.reply_delay = ms(500))
        .await;
    let pending = tokio::spawn({
        let client = client.clone();
        async move { client.activator("Input").await }
    });
    sim.wait_for_command(|line| line == "ACTS Input")
        .await
        .unwrap();
    sim.operate(OperatorAction::Cut { input: 3 }).await;
    let program = pending.await.unwrap().unwrap();
    // Input 1 left Program, input 3 on Program, then the reply: the lines
    // the simulator sent, in order.
    let delivered = pushes_after(&mut events, before, 3).await;
    assert_eq!(delivered, ["Input 1 0", "Input 3 1", "Input 3 1"]);
    assert_eq!(delivered, sent_after(&sim, 1, "ACTS Input").await);
    assert_eq!(client.pushes(Subscription::Activators), before + 3);
    // The reply answers: input 3 on Program.
    assert_eq!(program.to_string(), "Input 3 1");
    assert_eq!(
        (program.name(), program.input(), program.value()),
        ("Input", Some(3), "1")
    );
    // Nothing else follows: a round trip reads every line sent before it.
    sim.update_faults(|faults| *faults = Faults::default())
        .await;
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(client.pushes(Subscription::Activators), before + 3);
    assert!(quiet(&mut events, ms(50)).await);
}

#[tokio::test]
async fn a_reply_is_a_push_from_the_written_subscribe_to_the_acknowledged_unsubscribe() {
    let (sim, client, mut events) = connected(builder()).await;
    assert_eq!(program(&client).await, Some(1));
    // A subscription to tally leaves an activator reply only a reply.
    client.subscribe(Subscription::Tally).await.unwrap();
    next_tally(&mut events).await;
    assert_eq!(program(&client).await, Some(1));
    assert_eq!(pushes(&client), (1, 0));
    client.subscribe(Subscription::Activators).await.unwrap();
    assert_eq!(program(&client).await, Some(1));
    assert_eq!(pushes(&client), (1, 1));
    assert_eq!(next_activator(&mut events).await, "Input 1 1");
    client.unsubscribe(Subscription::Activators).await.unwrap();
    assert_eq!(program(&client).await, Some(1));
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(pushes(&client), (1, 1));
    assert!(quiet(&mut events, ms(50)).await);
    assert_eq!(
        sim.commands().await,
        [
            "ACTS Input",
            "SUBSCRIBE TALLY",
            "ACTS Input",
            "SUBSCRIBE ACTS",
            "ACTS Input",
            "VERSION",
            "UNSUBSCRIBE ACTS",
            "ACTS Input",
            "VERSION"
        ]
    );
}

#[tokio::test]
async fn a_refused_subscribe_still_counts_its_topic_as_subscribed() {
    let (sim, client, mut events) = connected(builder()).await;
    reply_next_with(&sim, b"SUBSCRIBE ER Nope\r\n").await;
    assert!(matches!(
        client.subscribe(Subscription::Tally).await,
        Err(Error::Rejected(message)) if message == "Nope"
    ));
    // The refusal does not show that no tally will be pushed, so a tally
    // line is still taken for a push.
    let tally = client.tally().await.unwrap();
    assert_eq!(pushes(&client), (1, 0));
    assert_eq!(next_tally(&mut events).await, tally.to_string());
}

#[tokio::test]
async fn a_new_connection_takes_its_topics_from_the_subscriptions_it_sends() {
    let (sim, client, mut events) = connected(reconnecting().command_timeout(ms(2000))).await;
    client.subscribe(Subscription::Activators).await.unwrap();
    // A query issued while vMix holds its acknowledgement of the re-sent
    // subscription is written after it, so it is fenced.
    sim.update_next_connection_faults(|faults| faults.reply_delay = ms(300))
        .await;
    lose(&sim, &client).await;
    assert_eq!(next_connected(&mut events).await.connection.get(), 2);
    sim.wait_for_exchange(|exchange| {
        exchange.connection.get() == 2
            && exchange.direction == Direction::Received
            && exchange.bytes == b"SUBSCRIBE ACTS\r\n"
    })
    .await
    .unwrap();
    assert_eq!(program(&client).await, Some(1));
    assert_eq!(pushes(&client), (0, 1));
    assert_eq!(next_activator(&mut events).await, "Input 1 1");
    assert_eq!(
        received(&sim, 2).await,
        ["SUBSCRIBE ACTS", "ACTS Input", "VERSION"]
    );
    // So is one issued once it is acknowledged: the tally that follows
    // SUBSCRIBE TALLY shows the acknowledgement was read.
    client.subscribe(Subscription::Tally).await.unwrap();
    assert_eq!(next_tally_position(&mut events).await, (2, 1));
    lose(&sim, &client).await;
    assert_eq!(next_connected(&mut events).await.connection.get(), 3);
    assert_eq!(next_tally_position(&mut events).await, (3, 2));
    let tally = client.tally().await.unwrap();
    assert_eq!(next_tally(&mut events).await, tally.to_string());
    assert_eq!(program(&client).await, Some(1));
    assert_eq!(next_activator(&mut events).await, "Input 1 1");
    assert_eq!(pushes(&client), (3, 2));
    assert_eq!(
        received(&sim, 3).await,
        [
            "SUBSCRIBE ACTS",
            "SUBSCRIBE TALLY",
            "TALLY",
            "VERSION",
            "ACTS Input",
            "VERSION"
        ]
    );
    // A connection with no subscription to send starts with no topics.
    client.unsubscribe(Subscription::Activators).await.unwrap();
    client.unsubscribe(Subscription::Tally).await.unwrap();
    client.connect(sim.local_addr()).await.unwrap();
    assert_eq!(program(&client).await, Some(1));
    client.tally().await.unwrap();
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(pushes(&client), (3, 2));
    assert_eq!(received(&sim, 4).await, ["ACTS Input", "TALLY", "VERSION"]);
}

/// The steps of a scripted peer up to a client's `SUBSCRIBE TALLY`, answered
/// with the tally `10`.
const SUBSCRIBED_TO_TALLY: (&str, &str) = (
    "SUBSCRIBE TALLY\r\n",
    "SUBSCRIBE OK TALLY Subscribed\r\nTALLY OK 10\r\n",
);

/// A client connected to `address`, which never greets in time, and
/// subscribed to tally, with the tally that follows `SUBSCRIBE TALLY`
/// taken.
async fn subscribed_without_greeting(address: std::net::SocketAddr) -> (Client, Events) {
    let client = builder().greeting_timeout(ms(50)).build();
    let mut events = client.events();
    let connected = client.connect(address).await;
    assert!(matches!(
        connected,
        Ok(ConnectionInfo { version: None, .. })
    ));
    assert!(client.subscribe(Subscription::Tally).await.is_ok());
    assert_eq!(next_tally(&mut events).await, "10");
    (client, events)
}

#[tokio::test]
async fn a_late_greeting_before_a_fenced_querys_answer_is_dropped() {
    let (address, peer) = scripted(
        "",
        vec![
            SUBSCRIBED_TO_TALLY,
            // The fence's reply follows the query's, so a VERSION OK before
            // it is the greeting.
            (
                "TALLY\r\nVERSION\r\n",
                "VERSION OK 29.0.0.47\r\nTALLY OK 01\r\nVERSION OK 29.0.0.47\r\n",
            ),
            // No second fence: the next bytes are the next command's.
            ("XMLTEXT vmix/version\r\n", "XMLTEXT OK 29.0.0.47\r\n"),
        ],
    )
    .await;
    let (client, mut events) = subscribed_without_greeting(address).await;
    assert_eq!(client.tally().await.unwrap().as_str(), "01");
    assert_eq!(next_tally(&mut events).await, "01");
    assert_eq!(client.xml_text("vmix/version").await.unwrap(), "29.0.0.47");
    assert_eq!(pushes(&client), (2, 0));
    assert_eq!(
        client.connection().map(|info| info.connection.get()),
        Some(1)
    );
    client.disconnect().await;
    peer.await.unwrap();
}

#[tokio::test]
async fn a_late_greeting_after_a_fenced_querys_answer_takes_a_second_fence() {
    // The VERSION OK after the reply was the greeting: the first fence's
    // reply and the second's follow, with a push before them.
    let (address, peer) = scripted(
        "",
        vec![
            SUBSCRIBED_TO_TALLY,
            (
                "TALLY\r\nVERSION\r\n",
                "TALLY OK 01\r\nVERSION OK 29.0.0.47\r\n",
            ),
            (
                "VERSION\r\n",
                "TALLY OK 02\r\nVERSION OK 29.0.0.47\r\nVERSION OK 29.0.0.47\r\n",
            ),
            ("XMLTEXT vmix/version\r\n", "XMLTEXT OK 29.0.0.47\r\n"),
        ],
    )
    .await;
    let (client, mut events) = subscribed_without_greeting(address).await;
    // The exchange ends at the first fence's reply. The push before it is
    // the last tally line, and answers.
    assert_eq!(client.tally().await.unwrap().as_str(), "02");
    assert_eq!(next_tally(&mut events).await, "01");
    assert_eq!(next_tally(&mut events).await, "02");
    // The second fence's reply is dropped in the greeting's place.
    assert_eq!(client.xml_text("vmix/version").await.unwrap(), "29.0.0.47");
    assert_eq!(pushes(&client), (3, 0));
    assert_eq!(
        client.connection().map(|info| info.connection.get()),
        Some(1)
    );
    client.disconnect().await;
    peer.await.unwrap();

    // The VERSION OK after the reply was the first fence's: the exchange
    // ends at the second fence's reply, and the greeting may still come.
    let (address, peer) = scripted(
        "",
        vec![
            SUBSCRIBED_TO_TALLY,
            (
                "TALLY\r\nVERSION\r\n",
                "TALLY OK 01\r\nVERSION OK 29.0.0.47\r\n",
            ),
            ("VERSION\r\n", "VERSION OK 29.0.0.47\r\n"),
            // The greeting arrives during the next command.
            (
                "XMLTEXT vmix/version\r\n",
                "VERSION OK 29.0.0.47\r\nXMLTEXT OK 29.0.0.47\r\n",
            ),
        ],
    )
    .await;
    let (client, mut events) = subscribed_without_greeting(address).await;
    assert_eq!(client.tally().await.unwrap().as_str(), "01");
    assert_eq!(next_tally(&mut events).await, "01");
    assert_eq!(client.xml_text("vmix/version").await.unwrap(), "29.0.0.47");
    assert_eq!(pushes(&client), (2, 0));
    assert_eq!(
        client.connection().map(|info| info.connection.get()),
        Some(1)
    );
    client.disconnect().await;
    peer.await.unwrap();
}

#[tokio::test]
async fn a_fenced_query_whose_fence_is_never_answered_times_out() {
    let (address, peer) = scripted(
        "VERSION OK 29.0.0.47\r\n",
        vec![
            SUBSCRIBED_TO_TALLY,
            ("TALLY\r\nVERSION\r\n", "TALLY OK 01\r\n"),
        ],
    )
    .await;
    let client = builder().command_timeout(ms(150)).build();
    let mut events = client.events();
    client.connect(address).await.unwrap();
    client.subscribe(Subscription::Tally).await.unwrap();
    assert_eq!(next_tally(&mut events).await, "10");
    // The reply alone does not answer: the fence's reply must follow.
    let error = failure(lost(client.tally().await));
    assert!(
        matches!(*error, ConnectionError::ReplyTimedOut { timeout } if timeout == ms(150)),
        "{error:?}"
    );
    assert_eq!(next_tally(&mut events).await, "01");
    let (id, reason) = disconnected(next_change(&mut events).await);
    assert_eq!(id, 1);
    assert!(matches!(
        *failure(reason),
        ConnectionError::ReplyTimedOut { timeout } if timeout == ms(150)
    ));
    assert!(client.connection().is_none());
    assert_eq!(pushes(&client), (2, 0));
    peer.await.unwrap();
}

#[tokio::test]
async fn disconnecting_during_a_fenced_query_answers_it() {
    let (sim, client, mut events) = connected(builder().command_timeout(ms(2000))).await;
    client.subscribe(Subscription::Tally).await.unwrap();
    next_tally(&mut events).await;
    sim.update_faults(|faults| faults.reply_delay = ms(500))
        .await;
    let pending = tokio::spawn({
        let client = client.clone();
        async move { client.tally().await }
    });
    sim.wait_for_command(|line| line == "TALLY").await.unwrap();
    client.disconnect().await;
    assert!(matches!(
        lost(pending.await.unwrap()),
        DisconnectReason::Requested
    ));
    assert!(matches!(
        disconnected(next_change(&mut events).await),
        (1, DisconnectReason::Requested)
    ));
    assert_eq!(pushes(&client), (1, 0));
}

#[tokio::test]
async fn a_fence_reply_between_the_edges_of_a_cut_answers_the_deactivation() {
    let (sim, client, mut events) = connected(builder()).await;
    client.subscribe(Subscription::Activators).await.unwrap();
    let before = client.pushes(Subscription::Activators);
    // vMix replies, sends the first edge of a cut, answers the fence, and
    // only then sends the second edge.
    sim.update_faults(|faults| {
        faults
            .next_raw_replies
            .push_back(b"ACTS OK Input 1 1\r\nACTS OK Input 1 0\r\n".to_vec());
        faults
            .next_raw_replies
            .push_back(b"VERSION OK 29.0.0.47\r\nACTS OK Input 3 1\r\n".to_vec());
    })
    .await;
    let program = client.activator("Input").await.unwrap();
    // The last line of the reply's shape before the fence answers: input 1
    // leaving Program, which the event stream reports too.
    assert_eq!(
        (program.name(), program.input(), program.value()),
        ("Input", Some(1), "0")
    );
    let delivered = pushes_after(&mut events, before, 3).await;
    assert_eq!(delivered, ["Input 1 1", "Input 1 0", "Input 3 1"]);
    assert_eq!(client.pushes(Subscription::Activators), before + 3);
    assert_eq!(
        sim.commands().await,
        ["SUBSCRIBE ACTS", "ACTS Input", "VERSION"]
    );
}

/// Pushes the simulator sends around a fenced query's reply, as the text
/// after `OK`.
#[derive(Clone, Copy)]
struct Around {
    /// Sent before the reply.
    before: &'static [&'static str],
    /// Sent after the reply and before the fence's reply.
    between: &'static [&'static str],
    /// Sent after the fence's reply.
    after: &'static [&'static str],
}

#[tokio::test]
async fn pushes_around_a_fenced_reply_are_events_and_the_last_before_the_fence_answers() {
    const TALLY: [Around; 4] = [
        Around {
            before: &[],
            between: &[],
            after: &[],
        },
        Around {
            before: &["0120"],
            between: &[],
            after: &["2100"],
        },
        Around {
            before: &[],
            between: &["0120"],
            after: &[],
        },
        Around {
            before: &["0120", "2100"],
            between: &["0012", "0001"],
            after: &["1000"],
        },
    ];
    const ACTIVATORS: [Around; 3] = [
        Around {
            before: &["Input 1 0", "Input 3 1"],
            between: &[],
            after: &[],
        },
        Around {
            before: &[],
            between: &["Input 1 0", "InputPreview 1 1"],
            after: &["Input 3 1"],
        },
        Around {
            before: &["InputPreview 3 1"],
            between: &["Overlay1 2 1"],
            after: &["Input 2 1"],
        },
    ];
    let run = |subscription: Subscription, around: Around| async move {
        let (sim, client, mut events) = connected(builder().command_timeout(ms(2000))).await;
        client.subscribe(subscription).await.unwrap();
        let tally = subscription == Subscription::Tally;
        let (query, prefix, reply) = if tally {
            ("TALLY", "TALLY OK", next_tally(&mut events).await)
        } else {
            ("ACTS Input", "ACTS OK", "Input 1 1".to_owned())
        };
        let before = client.pushes(subscription);
        sim.update_faults(|faults| faults.reply_delay = ms(150))
            .await;
        let pending = tokio::spawn({
            let client = client.clone();
            async move {
                if tally {
                    client.tally().await.map(|tally| tally.to_string())
                } else {
                    client
                        .activator("Input")
                        .await
                        .map(|program| program.to_string())
                }
            }
        });
        // The simulator holds each reply, and reads the fence only once it
        // has sent the query's reply.
        sim.wait_for_command(|line| line == query).await.unwrap();
        for push in around.before {
            sim.inject_event(&format!("{prefix} {push}")).await;
        }
        sim.wait_for_command(|line| line == "VERSION")
            .await
            .unwrap();
        for push in around.between {
            sim.inject_event(&format!("{prefix} {push}")).await;
        }
        let answer = pending.await.unwrap().unwrap();
        for push in around.after {
            sim.inject_event(&format!("{prefix} {push}")).await;
        }
        let answered: Vec<String> = around
            .before
            .iter()
            .map(|&push| push.to_owned())
            .chain([reply])
            .chain(around.between.iter().map(|&push| push.to_owned()))
            .collect();
        let sent: Vec<String> = answered
            .iter()
            .cloned()
            .chain(around.after.iter().map(|&push| push.to_owned()))
            .collect();
        let count = sent.len() as u64;
        // Every line sent is delivered, in order, and counted.
        assert_eq!(pushes_after(&mut events, before, count).await, sent);
        assert_eq!(sent_after(&sim, 1, query).await, sent);
        assert_eq!(client.pushes(subscription), before + count);
        // The last line of the reply's shape before the fence answers.
        let shaped = answered
            .iter()
            .rfind(|line| tally || line.split(' ').next() == Some("Input"));
        assert_eq!(Some(&answer), shaped, "{sent:?}");
        assert!(quiet(&mut events, ms(50)).await);
    };
    let mut runs = tokio::task::JoinSet::new();
    for around in TALLY {
        runs.spawn(run(Subscription::Tally, around));
    }
    for around in ACTIVATORS {
        runs.spawn(run(Subscription::Activators, around));
    }
    while let Some(run) = runs.join_next().await {
        run.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_push_is_counted_before_its_event_arrives() {
    let (sim, client, mut events) = connected(builder()).await;
    client.subscribe(Subscription::Tally).await.unwrap();
    assert_eq!(next_tally_position(&mut events).await, (1, 1));
    let before = client.pushes(Subscription::Tally);
    for digits in ["0120", "2100"].repeat(25) {
        sim.inject_event(&format!("TALLY OK {digits}")).await;
    }
    let mut last = 1;
    for received in 1..=50 {
        let (_, ordinal) = next_tally_position(&mut events).await;
        // Ordinals are contiguous from 1.
        assert_eq!(ordinal, last + 1);
        last = ordinal;
        // Later pushes may already be counted too; this one must be.
        let counted = client.pushes(Subscription::Tally) - before;
        assert!(counted >= received, "{counted} counted at event {received}");
    }
    assert_eq!(client.pushes(Subscription::Tally) - before, 50);
    // The simulator has stopped sending: the last ordinal is the count.
    assert_eq!(last, client.pushes(Subscription::Tally));
}

#[tokio::test]
async fn push_counts_survive_a_reconnect() {
    let (sim, client, mut events) = connected(reconnecting()).await;
    client.subscribe(Subscription::Activators).await.unwrap();
    client.subscribe(Subscription::Tally).await.unwrap();
    assert_eq!(next_tally_position(&mut events).await, (1, 1));
    sim.inject_event("ACTS OK Input 2 1").await;
    assert_eq!(next_activator_position(&mut events).await, (1, 1));
    assert_eq!(pushes(&client), (1, 1));
    lose(&sim, &client).await;
    assert_eq!(next_connected(&mut events).await.connection.get(), 2);
    // The re-sent subscription brings the current tally; its ordinal
    // continues while the connection changes.
    assert_eq!(next_tally_position(&mut events).await, (2, 2));
    assert_eq!(pushes(&client), (2, 1));
    sim.inject_event("ACTS OK Input 3 1").await;
    assert_eq!(next_activator_position(&mut events).await, (2, 2));
    assert_eq!(pushes(&client), (2, 2));
    // A connection made by hand adds to the same counts.
    client.connect(sim.local_addr()).await.unwrap();
    assert_eq!(next_tally_position(&mut events).await, (3, 3));
    assert_eq!(pushes(&client), (3, 2));
}

#[tokio::test]
async fn subscribing_while_disconnected_is_sent_on_connect() {
    let sim = sim().await;
    let client = builder().build();
    let mut events = client.events();
    client.subscribe(Subscription::Tally).await.unwrap();
    client.subscribe(Subscription::Activators).await.unwrap();
    client.unsubscribe(Subscription::Activators).await.unwrap();
    client.connect(sim.local_addr()).await.unwrap();
    next_tally(&mut events).await;
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(received(&sim, 1).await, ["SUBSCRIBE TALLY", "VERSION"]);
}

#[tokio::test]
async fn subscriptions_survive_connect_and_disconnect() {
    let (sim, client, mut events) = connected(builder()).await;
    client.subscribe(Subscription::Tally).await.unwrap();
    next_tally(&mut events).await;
    client.connect(sim.local_addr()).await.unwrap();
    next_tally(&mut events).await;
    client.disconnect().await;
    client.connect(sim.local_addr()).await.unwrap();
    next_tally(&mut events).await;
    for connection in [2, 3] {
        assert_eq!(received(&sim, connection).await, ["SUBSCRIBE TALLY"]);
    }
}

#[tokio::test]
async fn a_refused_subscription_is_forgotten() {
    let (sim, client, _events) = connected(builder()).await;
    // Refused when made.
    reply_next_with(&sim, b"SUBSCRIBE ER Nope\r\n").await;
    assert!(matches!(
        client.subscribe(Subscription::Tally).await,
        Err(Error::Rejected(message)) if message == "Nope"
    ));
    client.subscribe(Subscription::Activators).await.unwrap();
    // Refused when re-sent on a new connection.
    // The next connection's first command, the re-sent subscription.
    reply_next_with(&sim, b"SUBSCRIBE ER Nope\r\n").await;
    client.connect(sim.local_addr()).await.unwrap();
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    client.connect(sim.local_addr()).await.unwrap();
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(received(&sim, 2).await, ["SUBSCRIBE ACTS", "VERSION"]);
    assert_eq!(received(&sim, 3).await, ["VERSION"]);
}

#[tokio::test]
async fn a_lost_subscribe_stays_remembered() {
    let (sim, client, mut events) = connected(builder()).await;
    close_at_next_command(&sim, &client).await;
    assert!(matches!(
        lost(client.subscribe(Subscription::Tally).await),
        DisconnectReason::Closed
    ));
    client.connect(sim.local_addr()).await.unwrap();
    next_tally(&mut events).await;
    assert_eq!(received(&sim, 2).await, ["SUBSCRIBE TALLY"]);
}

#[tokio::test]
async fn an_unsubscribe_during_a_reconnect_is_not_undone() {
    let (sim, client, mut events) = connected(reconnecting()).await;
    client.subscribe(Subscription::Activators).await.unwrap();
    client.subscribe(Subscription::Tally).await.unwrap();
    next_tally(&mut events).await;
    // Slow replies on the next connections keep their re-sent subscriptions
    // in flight while the caller unsubscribes.
    sim.update_faults(|faults| faults.reply_delay = ms(100))
        .await;
    lose(&sim, &client).await;
    assert_eq!(next_connected(&mut events).await.connection.get(), 2);
    client.unsubscribe(Subscription::Tally).await.unwrap();
    assert_eq!(
        received(&sim, 2).await,
        ["SUBSCRIBE ACTS", "SUBSCRIBE TALLY", "UNSUBSCRIBE TALLY"]
    );
    // The re-sent subscription's tally arrived before the unsubscribe was
    // answered; none follows it.
    next_tally(&mut events).await;
    sim.inject_event("TALLY OK 0120").await;
    assert!(quiet(&mut events, ms(200)).await);
    lose(&sim, &client).await;
    assert_eq!(next_connected(&mut events).await.connection.get(), 3);
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(received(&sim, 3).await, ["SUBSCRIBE ACTS", "VERSION"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_last_client_closes_the_connection() {
    let (sim, client, mut events) = connected(builder()).await;
    let local = client.connection().unwrap().local;
    let clone = client.clone();
    drop(client);
    assert_eq!(clone.version().await.unwrap(), "29.0.0.47");
    assert!(quiet(&mut events, ms(50)).await);
    drop(clone);
    assert!(matches!(
        disconnected(next(&mut events).await),
        (1, DisconnectReason::Requested)
    ));
    let end = tokio::time::timeout(WAIT, events.recv()).await.unwrap();
    assert!(end.is_none(), "{end:?}");
    sim.wait_for_connection_closed(sim.connection_from(local).await.unwrap())
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_client_stops_reconnecting() {
    let (sim, client, mut events) = connected(reconnecting()).await;
    lose_to_refusing(&sim, &client).await;
    assert!(matches!(
        next_change(&mut events).await,
        Event::Disconnected { .. }
    ));
    assert!(matches!(next(&mut events).await, Event::Retrying { .. }));
    drop(client);
    let end = tokio::time::timeout(WAIT, async {
        while let Some(event) = events.recv().await {
            assert!(matches!(event, Event::Retrying { .. }), "{event:?}");
        }
    })
    .await;
    assert!(end.is_ok(), "events ended");
}

/// The next tally push's connection and ordinal.
async fn next_tally_position(events: &mut Events) -> (u64, u64) {
    loop {
        if let Event::Tally {
            connection,
            ordinal,
            ..
        } = next(events).await
        {
            return (connection.get(), ordinal);
        }
    }
}

/// The next activator push's connection and ordinal.
async fn next_activator_position(events: &mut Events) -> (u64, u64) {
    loop {
        if let Event::Activator {
            connection,
            ordinal,
            ..
        } = next(events).await
        {
            return (connection.get(), ordinal);
        }
    }
}

#[tokio::test]
async fn a_lagging_receiver_resynchronises_from_the_next_push() {
    let first = sim().await;
    let second = sim().await;
    let client = builder().event_capacity(8).build();
    client.subscribe(Subscription::Activators).await.unwrap();
    client.connect(first.local_addr()).await.unwrap();
    let mut events = client.events();
    client.connect(second.local_addr()).await.unwrap();
    // The subscription is re-sent first; once it is answered the simulator
    // pushes to this connection.
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    for number in 1..=12 {
        second
            .inject_event(&format!("ACTS OK Input {number} 1"))
            .await;
    }
    // A round trip reads every line sent before it.
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(client.pushes(Subscription::Activators), 12);
    // The disconnect, the connect and twelve pushes overflow eight places.
    assert!(matches!(
        next(&mut events).await,
        Event::Lagged { missed: 6 }
    ));
    let Event::Activator {
        connection,
        ordinal,
        activator,
    } = next(&mut events).await
    else {
        panic!("a push follows the lag");
    };
    assert_eq!(connection.get(), 2);
    // The simulator sent one push per number, so the ordinal is the number.
    assert_eq!(Some(ordinal), activator.input().map(u64::from));
    assert_eq!(ordinal, 5);
}

#[tokio::test]
async fn queued_reads_whose_callers_stopped_waiting_are_never_written() {
    let (sim, client, _events) = connected(builder().command_timeout(WAIT)).await;
    let hold = sim.hold_next_function().await;
    let function = tokio::spawn({
        let client = client.clone();
        async move { client.function(Function::preview_input(2)).await }
    });
    sim.wait_for_command(|line| line.starts_with("FUNCTION"))
        .await
        .unwrap();
    for _ in 0..5 {
        assert!(
            tokio::time::timeout(ms(40), client.xml()).await.is_err(),
            "the read waits behind the held function"
        );
    }
    assert!(matches!(
        client.wait_for_state(ms(60), |_| false).await,
        Err(Error::WaitTimedOut {
            last: None,
            skipped: None,
            ..
        })
    ));
    hold.release();
    function.await.unwrap().unwrap();
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(
        sim.commands().await,
        ["FUNCTION PreviewInput Input=2", "VERSION"]
    );
}

#[tokio::test]
async fn an_unsubscribe_is_written_after_its_caller_stopped_waiting() {
    let (sim, client, _events) = connected(builder().command_timeout(WAIT)).await;
    client.subscribe(Subscription::Tally).await.unwrap();
    let hold = sim.hold_next_function().await;
    let function = tokio::spawn({
        let client = client.clone();
        async move { client.function(Function::preview_input(2)).await }
    });
    sim.wait_for_command(|line| line.starts_with("FUNCTION"))
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(ms(40), client.unsubscribe(Subscription::Tally))
            .await
            .is_err(),
        "the unsubscribe waits behind the held function"
    );
    hold.release();
    function.await.unwrap().unwrap();
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(
        sim.commands().await,
        [
            "SUBSCRIBE TALLY",
            "FUNCTION PreviewInput Input=2",
            "UNSUBSCRIBE TALLY",
            "VERSION"
        ]
    );
}

#[tokio::test]
async fn a_read_dropped_while_a_gate_prepares_in_front_of_it_is_never_written() {
    let (sim, client, _events) = connected(builder().command_timeout(WAIT)).await;
    let recorder = Recorder::default();
    let (gate, entered, complete) = PreparingGate::new(recorder.clone());
    let gated = tokio::spawn(client.function_gated(Function::preview_input(2), gate));
    tokio::time::timeout(WAIT, entered).await.unwrap().unwrap();
    assert!(
        tokio::time::timeout(ms(40), client.xml()).await.is_err(),
        "the read waits behind the preparing gate"
    );
    complete.send(Ok(())).unwrap();
    assert!(matches!(gated.await.unwrap(), Delivery::Acknowledged(_)));
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(
        sim.commands().await,
        ["FUNCTION PreviewInput Input=2", "VERSION"]
    );
}

#[tokio::test]
async fn a_read_dropped_during_the_previous_commands_reply_is_never_written() {
    let (sim, client, _events) = connected(builder().command_timeout(WAIT)).await;
    let hold = sim.hold_next_xml_reply().await;
    let first = tokio::spawn({
        let client = client.clone();
        async move { client.xml().await }
    });
    sim.wait_for_command(|line| line == "XML").await.unwrap();
    assert!(
        tokio::time::timeout(ms(40), client.xml()).await.is_err(),
        "the second read waits for the first reply"
    );
    hold.release();
    first.await.unwrap().unwrap();
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(sim.commands().await, ["XML", "VERSION"]);
}

#[tokio::test]
async fn a_read_abandoned_after_it_was_written_still_completes() {
    let (sim, client, _events) = connected(builder().command_timeout(WAIT)).await;
    let hold = sim.hold_next_xml_reply().await;
    let read = tokio::spawn({
        let client = client.clone();
        async move { client.xml().await }
    });
    sim.wait_for_command(|line| line == "XML").await.unwrap();
    read.abort();
    assert!(read.await.unwrap_err().is_cancelled());
    hold.release();
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(sim.commands().await, ["XML", "VERSION"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_title_that_names_an_attribute_leaves_the_attribute_to_its_setter() {
    // A rename leaves alone the NDI input a virtual input names, so the
    // virtual inputs of the baseline name another source.
    let document = grafton_vmix::sim::BASELINE_XML.replace(
        "shortTitle=\"NDI Camera1 (Chan 1)\" state=\"Paused\"",
        "shortTitle=\"Other\" state=\"Paused\"",
    );
    let sim = SimServer::builder().xml(&document).start().await.unwrap();
    let client = builder().build();
    client.connect(sim.local_addr()).await.unwrap();
    client
        .function(Function::set_input_name(1, "Mic volume="))
        .await
        .unwrap();
    sim.wait_for_effect(|effect| {
        matches!(
            &effect.kind,
            sim::EffectKind::Rename { input: 1, title } if title == "Mic volume="
        )
    })
    .await
    .unwrap();
    assert_eq!(
        client
            .xml_text("vmix/inputs/input[1]/@volume")
            .await
            .unwrap(),
        "100"
    );
    client.function(Function::set_volume(1, 50)).await.unwrap();
    let state = client.state().await.unwrap();
    let input = &state.inputs[0];
    assert_eq!(
        (
            input.title.as_str(),
            input.short_title.as_str(),
            input.text.as_str()
        ),
        ("Mic volume=", "Mic volume=", "Mic volume=")
    );
    assert_eq!(
        input.audio.as_ref().and_then(|audio| audio.amplitude),
        Some(6.25)
    );
    assert!(sim.uncharacterised().await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rename_to_a_title_with_a_line_break_leaves_the_connection_working() {
    let (sim, client, _events) = connected(builder()).await;
    client
        .function(Function::set_input_name(2, "Line1\nLine2"))
        .await
        .unwrap();
    let title = client
        .xml_text("vmix/inputs/input[2]/@title")
        .await
        .unwrap();
    assert_eq!(title, "NDI Camera2 (Chan 1)");
    let state = client.state().await.unwrap();
    assert_eq!(state.input(2).unwrap().title, "NDI Camera2 (Chan 1)");
    assert_eq!(
        sim.uncharacterised().await,
        ["SetInputName with a control character in the Value"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_title_with_a_line_break_in_a_document_reads_as_one_line() {
    let document = sim::Document::new().input("Colour", "line\nbreak").to_xml();
    let sim = SimServer::builder().xml(&document).start().await.unwrap();
    let client = builder().build();
    client.connect(sim.local_addr()).await.unwrap();
    assert_eq!(
        client
            .xml_text("vmix/inputs/input[1]/@title")
            .await
            .unwrap(),
        "line break"
    );
    assert_eq!(client.version().await.unwrap(), "29.0.0.47");
    assert_eq!(
        client.state().await.unwrap().input(1).unwrap().title,
        "line\nbreak"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_title_with_a_control_character_parses_back_as_it_was_set() {
    for title in [
        "a\nb",
        "a\rb",
        "a\r\nb",
        "a\tb",
        "\t",
        "\n",
        " a\tb\n",
        "Q&A <\"1\"> 'x'\r\n\t",
    ] {
        let document = sim::Document::new()
            .input("Colour", title)
            .input("Colour", "B")
            .to_xml();
        let sim = SimServer::builder().xml(&document).start().await.unwrap();
        let client = builder().build();
        client.connect(sim.local_addr()).await.unwrap();
        let state = client.state().await.unwrap();
        let input = state.input(1).unwrap();
        assert_eq!(input.title, title, "{title:?}");
        assert_eq!(input.short_title, title, "{title:?}");
        assert_eq!(
            grafton_vmix::State::parse(&sim.xml().await)
                .unwrap()
                .input(1)
                .unwrap()
                .title,
            title,
            "{title:?}"
        );
    }
}

#[tokio::test]
async fn strict_reads_and_waits_report_a_repeated_key() -> Result<(), Error> {
    use grafton_vmix::StructureError;
    use grafton_vmix::state::StateError;

    let (sim, client, _events) = connected(builder()).await;
    sim.replace_document(r#"<vmix><inputs><input number="1" key="Cam-1" /><input number="2" key="cam-1" /></inputs></vmix>"#)
        .await.unwrap();
    assert!(client.state().await.is_ok());
    assert!(matches!(
        client.state_strict().await,
        Err(Error::State(StateError::Structure(StructureError::DuplicateInputKey(key)))) if key == "Cam-1"
    ));
    assert!(matches!(
        client.wait_for_state(ms(100), |_| true).await,
        Err(Error::WaitTimedOut { last: None, skipped: Some(error), .. })
            if matches!(*error, Error::State(StateError::Structure(StructureError::DuplicateInputKey(_))))
    ));
    sim.replace_document(grafton_vmix::sim::BASELINE_XML)
        .await
        .unwrap();
    client.wait_for_state(WAIT, |_| true).await?;
    Ok(())
}

#[tokio::test]
async fn wait_timeout_reports_a_rejected_read_and_clears_it_after_a_valid_read() {
    for valid_after_rejection in [false, true] {
        let interval = if valid_after_rejection { ms(5) } else { WAIT };
        let (sim, client, _events) = connected(builder().poll_interval(interval)).await;
        sim.update_faults(|faults| {
            faults
                .next_raw_replies
                .push_back(b"XML ER Busy\r\n".to_vec())
        })
        .await;
        let error = client.wait_for_state(ms(100), |_| false).await.unwrap_err();
        if valid_after_rejection {
            assert!(matches!(
                error,
                Error::WaitTimedOut {
                    last: Some(_),
                    skipped: None,
                    ..
                }
            ));
        } else {
            assert!(
                matches!(error, Error::WaitTimedOut { last: None, skipped: Some(error), .. } if matches!(error.as_ref(), Error::Rejected(text) if text == "Busy"))
            );
        }
    }
}

#[tokio::test]
async fn wait_reports_connection_ended_when_replaced_between_reads() {
    let (_original, client, _events) = connected(builder().poll_interval(WAIT)).await;
    let replacement = sim().await;
    let (read, observed) = oneshot::channel();
    let mut read = Some(read);
    let waiting = client.wait_for_state(WAIT, |_| {
        read.take().unwrap().send(()).unwrap();
        false
    });
    let replacing = async {
        observed.await.unwrap();
        client.connect(replacement.local_addr()).await.unwrap();
    };
    let (result, ()) = tokio::join!(waiting, replacing);
    assert!(matches!(result, Err(Error::ConnectionEnded)));
    assert!(replacement.commands().await.is_empty());
}

#[tokio::test]
async fn simulator_functions_parse_to_the_functions_the_client_sent() {
    let (sim, client, _events) = connected(builder()).await;
    let function = Function::cut_direct(3);
    client.function(function.clone()).await.unwrap();
    let recorded = sim.functions().await;
    assert_eq!(recorded, [function.to_string()]);
    assert_eq!(recorded[0].parse(), Ok(function));
}

#[tokio::test]
async fn local_addresses_identify_simulator_connections_and_their_exchanges() {
    use std::net::SocketAddr;

    let (sim, first, _) = connected(builder()).await;
    let second = builder().build();
    let first_info = first.connection().unwrap();
    let second_info = second.connect(sim.local_addr()).await.unwrap();
    let first_sim = sim.connection_from(first_info.local).await.unwrap();
    let second_sim = sim.connection_from(second_info.local).await.unwrap();
    assert_ne!(first_sim, second_sim);
    let SocketAddr::V4(first_local) = first_info.local else {
        panic!("the simulator defaults to IPv4");
    };
    let mapped = SocketAddr::from((first_local.ip().to_ipv6_mapped(), first_local.port()));
    assert_eq!(sim.connection_from(mapped).await, Some(first_sim));
    assert_eq!(
        sim.connection_from("127.0.0.1:0".parse().unwrap()).await,
        None
    );

    first.version().await.unwrap();
    second.xml().await.unwrap();
    for (connection, command) in [(first_sim, "VERSION\r\n"), (second_sim, "XML\r\n")] {
        let exchange = sim
            .wait_for_exchange(|exchange| {
                exchange.direction == Direction::Received && exchange.bytes == command.as_bytes()
            })
            .await
            .unwrap();
        assert_eq!(exchange.connection, connection);
    }

    first.disconnect().await;
    sim.wait_for_connection_closed(first_sim).await.unwrap();
    assert_eq!(sim.connection_from(first_info.local).await, Some(first_sim));
}

#[tokio::test]
async fn simulator_wait_predicates_can_mutate_captured_state() {
    let (sim, client, _) = connected(builder()).await;
    client.function(Function::preview_input(3)).await.unwrap();

    let mut commands = 0;
    let command = sim
        .wait_for_command(|line| {
            commands += 1;
            line == "FUNCTION PreviewInput Input=3"
        })
        .await
        .unwrap();
    assert_eq!(
        command,
        Function::from(Function::preview_input(3)).line().trim_end()
    );
    assert_eq!(commands, 1);

    let mut exchanges = 0;
    sim.wait_for_exchange(|row| {
        exchanges += 1;
        row.direction == Direction::Received
    })
    .await
    .unwrap();
    assert!(exchanges > 0);

    let mut effects = 0;
    sim.wait_for_effect(|effect| {
        effects += 1;
        effect.kind == sim::EffectKind::Preview { input: 3 }
    })
    .await
    .unwrap();
    assert_eq!(effects, 1);
}

#[tokio::test]
async fn ungated_functions_report_each_delivery_outcome() {
    let client = builder().build();
    let function = Function::from(Function::preview_input(2));
    assert!(matches!(
        client.function_gated(function.clone(), ()).await,
        Delivery::Unsent(Unsent::NotConnected)
    ));
    assert!(matches!(
        client.function(function.clone()).await,
        Err(Error::NotConnected)
    ));

    let sim = sim().await;
    client.connect(sim.local_addr()).await.unwrap();
    assert_eq!(
        client
            .function_gated(function.clone(), ())
            .await
            .into_result()
            .unwrap(),
        client.function(function.clone()).await.unwrap()
    );

    for gated in [true, false] {
        sim.update_faults(|faults| faults.next_function_error = Some("Busy".into()))
            .await;
        if gated {
            assert!(matches!(client.function_gated(function.clone(), ()).await,
                Delivery::Rejected(text) if text == "Busy"));
        } else {
            assert!(matches!(client.function(function.clone()).await,
                Err(Error::Rejected(text)) if text == "Busy"));
        }
    }

    for gated in [true, false] {
        sim.update_faults(|faults| faults.drop_next_function_reply = true)
            .await;
        if gated {
            assert!(matches!(
                client.function_gated(function.clone(), ()).await,
                Delivery::OutcomeUnknown(DisconnectReason::Closed)
            ));
        } else {
            assert!(matches!(
                client.function(function.clone()).await,
                Err(Error::OutcomeUnknown(DisconnectReason::Closed))
            ));
        }
        client.connect(sim.local_addr()).await.unwrap();
    }
}
