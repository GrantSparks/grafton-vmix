//! When clients observe the switcher: the pushes subscribers receive, and the
//! holds that delay them.

use std::time::Duration;

use super::{records::Sequence, switcher::State, xml::Served};

/// When clients observe an applied effect: as it applies, a fixed time
/// after it on the simulator's clock, or once a later FUNCTION is
/// acknowledged. A simulator starts with [`Immediate`](Self::Immediate), and
/// [`SimServer::set_observation_delay`](super::SimServer::set_observation_delay)
/// selects another for effects applied from then on.
///
/// A held effect's subscribed TALLY and ACTS pushes are withheld, and the
/// XML, XMLTEXT, TALLY and ACTS queries keep reporting the state before it,
/// until it is released. Effects are released in the order they applied, so
/// an effect waits behind an older one that is not yet due. Holds belong to
/// the switcher, apply to every client and survive a client's disconnect.
/// [`SimServer::applied_effects`](super::SimServer::applied_effects) and
/// [`SimServer::xml`](super::SimServer::xml) report the applied state at
/// once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
#[non_exhaustive]
pub enum ObservationDelay {
    /// Clients observe every effect when it applies.
    Immediate,
    /// Clients observe an effect this long after it applies, on the
    /// simulator's clock.
    After(
        #[cfg_attr(feature = "serde", serde(with = "super::millis"))]
        #[cfg_attr(feature = "schemars", schemars(with = "u64"))]
        #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
        Duration,
    ),
    /// Clients observe an effect once the simulator has acknowledged a
    /// FUNCTION command received after it applied, on any connection.
    /// Queries do not release it, so the observation always follows a host's
    /// next send.
    AfterNextFunction,
}

/// One unsolicited line for subscribed clients.
#[derive(Clone)]
pub(super) struct Push {
    /// The line, with its CRLF.
    pub(super) line: String,
    /// The simulator's time when the switcher sent it. A manual clock's
    /// transcript records this time, which may precede the moment a
    /// connection writes the line: `advance` applies effects at every due
    /// time on its way.
    pub(super) at: Duration,
}

/// When a held effect is released.
#[derive(Clone, Copy)]
enum Release {
    /// When the clock reaches this time.
    At(Duration),
    /// Once a FUNCTION received after the effect with this sequence number
    /// is acknowledged.
    AfterFunction(Sequence),
}

/// The switcher as clients observe it.
pub(super) struct Snapshot {
    /// The state document.
    document: Served,
    /// The tally digits.
    tally: String,
}

/// The client-visible result of one held effect.
pub(super) struct Observation {
    release: Release,
    pushes: Vec<String>,
    /// What clients observe once it is released.
    snapshot: Snapshot,
}

impl State {
    /// The switcher as clients observe it now, when the next applied effect
    /// starts a hold: clients keep observing the state before the first held
    /// effect.
    pub(super) fn unobserved(&self) -> Option<Snapshot> {
        (self.observation_delay != ObservationDelay::Immediate && self.observed.is_none()).then(
            || Snapshot {
                document: self.document().clone(),
                tally: self.tally(),
            },
        )
    }

    /// Send the pushes of an effect that just applied, or hold them, with the
    /// state after it, until the observation delay releases them.
    /// `unobserved` is what clients observed before the effect.
    pub(super) fn publish(
        &mut self,
        pushes: Vec<String>,
        tally: String,
        unobserved: Option<Snapshot>,
    ) {
        let release = match self.observation_delay {
            ObservationDelay::Immediate => {
                self.send_now(pushes);
                return;
            }
            ObservationDelay::After(delay) => Release::At(self.time.saturating_add(delay)),
            ObservationDelay::AfterNextFunction => Release::AfterFunction(self.sequence),
        };
        if unobserved.is_some() {
            self.observed = unobserved;
        }
        self.held.push_back(Observation {
            release,
            pushes,
            snapshot: Snapshot {
                document: self.document().clone(),
                tally,
            },
        });
        self.signals.clock.notify_one();
    }

    /// Release, oldest first, the held effects whose observation is due.
    pub(super) fn release_observations(&mut self) {
        while self
            .held
            .front()
            .is_some_and(|observation| match observation.release {
                Release::At(at) => at <= self.time,
                Release::AfterFunction(sequence) => self
                    .acknowledged_function
                    .is_some_and(|acknowledged| sequence < acknowledged),
            })
        {
            let Some(observation) = self.held.pop_front() else {
                break;
            };
            self.send_now(observation.pushes);
            self.observed = if self.held.is_empty() {
                None
            } else {
                Some(observation.snapshot)
            };
        }
    }

    /// Select when clients observe effects applied from now on.
    /// [`ObservationDelay::Immediate`] releases every held effect at once.
    pub(super) fn set_observation_delay(&mut self, delay: ObservationDelay) {
        self.observation_delay = delay;
        if delay == ObservationDelay::Immediate {
            while let Some(observation) = self.held.pop_front() {
                self.send_now(observation.pushes);
            }
            self.observed = None;
        }
        self.signals.clock.notify_one();
    }

    /// Make clients observe the current document and tally from now on,
    /// while held effects keep their pushes and release times: what a
    /// replaced document needs, since it is no effect to hold.
    pub(super) fn observe_current_document(&mut self) {
        let tally = self.tally();
        // Taken out while they change, so the document can be read.
        let mut observed = self.observed.take();
        let mut held = std::mem::take(&mut self.held);
        let snapshots = held.iter_mut().map(|observation| &mut observation.snapshot);
        for snapshot in observed.iter_mut().chain(snapshots) {
            snapshot.document.clone_from(self.document());
            snapshot.tally.clone_from(&tally);
        }
        self.observed = observed;
        self.held = held;
    }

    /// The release time of the oldest held effect, when the clock releases
    /// it. Release is first in, first out, so only the oldest can be due.
    pub(super) fn next_release(&self) -> Option<Duration> {
        self.held
            .front()
            .and_then(|observation| match observation.release {
                Release::At(at) => Some(at),
                Release::AfterFunction(_) => None,
            })
    }

    /// The state document as clients observe it.
    pub(super) fn observed_document(&self) -> &Served {
        self.observed
            .as_ref()
            .map_or(self.document(), |snapshot| &snapshot.document)
    }

    /// The tally digits as clients observe them.
    pub(super) fn observed_tally(&self) -> String {
        self.observed
            .as_ref()
            .map_or_else(|| self.tally(), |snapshot| snapshot.tally.clone())
    }

    /// Send `lines`, each ending in CRLF, to subscribed clients now.
    pub(super) fn send_now(&self, lines: Vec<String>) {
        for line in lines {
            let push = Push {
                line,
                at: self.time,
            };
            // Without a connection there is no receiver, and nothing to send.
            let _ = self.signals.pushes.send(push);
        }
    }
}
