//! Gated send: decide at the last moment whether a function goes out, and
//! learn exactly what happened to it.
//!
//! [`Client::function`](crate::Client::function) is enough for most uses. Use
//! [`Client::function_gated`](crate::Client::function_gated) when you need
//! any of these:
//!
//! - **Preparation in command order.** [SendGate::poll_prepare] can wait
//!   for a prerequisite once the send reaches the front of the queue.
//! - **A last-moment check.** [`SendGate::admit`] runs on the connection's
//!   I/O task immediately before the function is written, with no await
//!   point between its decision and the write. A safety interlock checked
//!   there cannot be overtaken by a later change in your own state.
//! - **An exact outcome.** [`Delivery`] says whether the function was never
//!   written, acknowledged, rejected, or written with no reply to say what
//!   vMix did. Only the last case can leave you unsure whether vMix ran it.
//!
//! # Sequence
//!
//! 1. `function_gated` takes charge of the gate at once, but the send is
//!    queued only when its future is first polled, on the connection current
//!    then. With no connection the result is [`Unsent::NotConnected`].
//!    Dropping the future before its first poll sends nothing and settles
//!    the gate as [`Disposition::Unsent`].
//! 2. The connection's I/O task takes the send in its turn. If the
//!    connection ends first, the send is never written and the result is
//!    [`Unsent::ConnectionEnded`].
//! 3. [SendGate::poll_prepare] runs with the send at the front of the queue.
//!    The task keeps handling pushes and connection loss while it waits.
//! 4. [`SendGate::admit`] runs. A refusal at either step gives [`Unsent::Refused`].
//! 5. The function is written and its reply read, each within the command
//!    timeout. Once the line has been written in full, and before the reply
//!    is read, [`SendGate::written`] runs; a write that fails or times out
//!    skips it. `FUNCTION OK` is [`Delivery::Acknowledged`]. `FUNCTION ER`
//!    and `ER` are [`Delivery::Rejected`] and the connection stays open.
//!    Anything else is [`Delivery::OutcomeUnknown`], and the connection is
//!    closed because the reply stream can no longer be trusted.
//! 6. [`SendGate::settle`] runs exactly once with the final [`Disposition`],
//!    before the caller sees the result. It runs even if the caller stopped
//!    waiting, so a gate can account for every send it admitted.

use std::convert::Infallible;
use std::task::{Context, Poll};

use crate::Error;
use crate::client::{ConnectionId, DisconnectReason};

/// The caller's last-moment decision over one function send, and the
/// outcome it is told about. See the [module documentation](self).
pub trait SendGate: Send + 'static {
    /// Why the gate refused. Returned to the caller unchanged in
    /// [`Unsent::Refused`].
    type Refusal: Send + 'static;

    /// Prepare at the front of `connection`'s command queue. The default is
    /// immediately ready. A pending preparation keeps its place while the
    /// I/O task continues to process pushes and detect connection loss.
    /// The task checks readiness even during a continuous stream of pushes.
    ///
    /// Return [Poll::Pending] only after arranging a wakeup through `cx`.
    /// Supply a preparation deadline if one is needed. The command timeout
    /// starts with the write, after preparation and admission. Preparation
    /// cannot wait for another command on this same connection.
    ///
    /// A ready refusal leaves the function unsent without calling [Self::admit].
    /// Check any conditions that must hold at write time in [Self::admit].
    fn poll_prepare(
        &mut self,
        _connection: ConnectionId,
        _cx: &mut Context<'_>,
    ) -> Poll<Result<(), Self::Refusal>> {
        Poll::Ready(Ok(()))
    }

    /// Decide whether the function is written to `connection`. Runs on the
    /// connection's I/O task; the write follows `Ok` with no await point in
    /// between. Keep it short: the connection handles nothing else while it
    /// runs.
    ///
    /// # Errors
    ///
    /// Return the refusal to leave the function unsent.
    fn admit(&mut self, connection: ConnectionId) -> Result<(), Self::Refusal>;

    /// Called once the function's line has been written in full to the
    /// socket, before its reply is read: the point to release an interlock
    /// held since [`admit`](Self::admit), while vMix may still be running the
    /// function. The default does nothing.
    ///
    /// It runs on the connection's I/O task, exactly once for a send whose
    /// line was written in full: after `admit` returned `Ok` and before
    /// [`settle`](Self::settle). It is never called when the gate refused,
    /// when the send was never written, or when the write failed or timed
    /// out. `settle` runs in every case, so a gate must also release in
    /// `settle` whatever `written` would have released. Keep it short, as
    /// `admit`: the connection handles nothing else while it runs, and the
    /// reply is not read until it returns.
    fn written(&mut self) {}

    /// Called exactly once with the final disposition. The default does
    /// nothing.
    fn settle(self, disposition: Disposition)
    where
        Self: Sized,
    {
        let _ = disposition;
    }
}

impl SendGate for () {
    type Refusal = Infallible;

    fn admit(&mut self, _connection: ConnectionId) -> Result<(), Self::Refusal> {
        Ok(())
    }
}

/// What happened to a gated function send.
///
/// Exhaustive on purpose: these are the only possible outcomes of a send,
/// and a caller that acts on them should handle each one.
#[derive(Debug)]
#[must_use]
pub enum Delivery<R> {
    /// Never written.
    Unsent(Unsent<R>),
    /// vMix replied `FUNCTION OK`, with the text that followed.
    Acknowledged(String),
    /// vMix replied `FUNCTION ER` or `ER`, with the text that followed.
    Rejected(String),
    /// Written, or possibly written, with no reply that says what vMix did:
    /// vMix may or may not have run the function, as with
    /// [`Error::OutcomeUnknown`].
    ///
    /// That always ends the connection, so the reason is why it ended:
    /// [`DisconnectReason::Requested`] when the client closed it by
    /// [`Client::disconnect`](crate::Client::disconnect) or being dropped,
    /// [`DisconnectReason::Replaced`] when
    /// [`Client::connect`](crate::Client::connect) replaced it,
    /// [`DisconnectReason::Closed`] when vMix closed it, and
    /// [`DisconnectReason::Failed`] with what went wrong otherwise.
    OutcomeUnknown(DisconnectReason),
}

impl<R> Delivery<R> {
    /// The disposition this result was settled with.
    #[must_use]
    pub fn disposition(&self) -> Disposition {
        match self {
            Self::Unsent(_) => Disposition::Unsent,
            Self::Acknowledged(_) => Disposition::Acknowledged,
            Self::Rejected(_) => Disposition::Rejected,
            Self::OutcomeUnknown(_) => Disposition::OutcomeUnknown,
        }
    }
}

impl Delivery<Infallible> {
    /// Return the acknowledgment text or the matching client error.
    ///
    /// # Errors
    ///
    /// [`Error::NotConnected`] or [`Error::ConnectionEnded`] for an unsent
    /// delivery, [`Error::Rejected`] for a rejected one, and
    /// [`Error::OutcomeUnknown`] when the outcome is unknown.
    pub fn into_result(self) -> Result<String, Error> {
        match self {
            Self::Acknowledged(text) => Ok(text),
            Self::Rejected(text) => Err(Error::Rejected(text)),
            Self::OutcomeUnknown(reason) => Err(Error::OutcomeUnknown(reason)),
            Self::Unsent(Unsent::NotConnected) => Err(Error::NotConnected),
            Self::Unsent(Unsent::ConnectionEnded) => Err(Error::ConnectionEnded),
            Self::Unsent(Unsent::Refused(never)) => match never {},
        }
    }
}

/// Why a gated function was never written.
///
/// Exhaustive on purpose, as [`Delivery`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsent<R> {
    /// There was no connection when the send's future was first polled.
    NotConnected,
    /// The connection ended before the send was admitted.
    ConnectionEnded,
    /// The gate refused.
    Refused(R),
}

/// The final disposition passed to [`SendGate::settle`].
///
/// Exhaustive on purpose, as [`Delivery`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum Disposition {
    /// Never written.
    Unsent,
    /// Acknowledged by vMix.
    Acknowledged,
    /// Rejected by vMix.
    Rejected,
    /// Written, or possibly written, with no reply that says what vMix did:
    /// [`Delivery::OutcomeUnknown`].
    OutcomeUnknown,
}

/// A [`SendGate`] whose [`admit`](SendGate::admit) calls `admit`: `Ok`
/// writes the function, and `Err` leaves it unsent with the error as the
/// refusal. It does nothing when [written](SendGate::written) or
/// [settled](SendGate::settle); implement [`SendGate`] for a gate that
/// needs either.
///
/// ```
/// use grafton_vmix::gate;
///
/// let gate = gate::from_fn(|_connection| {
///     let operator_has_control = false;
///     if operator_has_control { Err("operator has control") } else { Ok(()) }
/// });
/// # let _ = gate;
/// ```
pub fn from_fn<F, R>(admit: F) -> FnGate<F>
where
    F: FnMut(ConnectionId) -> Result<(), R> + Send + 'static,
    R: Send + 'static,
{
    FnGate { admit }
}

/// The gate returned by [`from_fn`].
#[derive(Debug, Clone)]
pub struct FnGate<F> {
    admit: F,
}

impl<F, R> SendGate for FnGate<F>
where
    F: FnMut(ConnectionId) -> Result<(), R> + Send + 'static,
    R: Send + 'static,
{
    type Refusal = R;

    fn admit(&mut self, connection: ConnectionId) -> Result<(), R> {
        (self.admit)(connection)
    }
}
