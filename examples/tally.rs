//! Print every tally change of a vMix, for as long as the example runs.
//!
//! ```text
//! cargo run --example tally -- 192.0.2.10[:port]
//! ```
//!
//! The port defaults to 8099; write an IPv6 address as `[::1]:8099`. The
//! client keeps itself connected: it waits for vMix to start, reconnects
//! when vMix restarts, and subscribes again on every connection, so the
//! example keeps running until stopped.

use std::error::Error;
use std::iter;

use grafton_vmix::client::{Backoff, Event, Events, Subscription};
use grafton_vmix::{Client, Tally};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let address = std::env::args()
        .nth(1)
        .ok_or("usage: tally <host>[:port]")?;

    let client = Client::builder().reconnect(Backoff::default()).build();
    // Subscribe once: the client remembers it and sends it on every
    // connection.
    client.subscribe(Subscription::Tally).await?;
    let printing = tokio::spawn(print(client.events()));
    // With reconnect, this returns once vMix answers, however long that
    // takes; the failed attempts are printed meanwhile.
    client.connect(address).await?;
    printing.await?;
    Ok(())
}

async fn print(mut events: Events) {
    let mut previous = Tally::default();
    while let Some(event) = events.recv().await {
        match event {
            Event::Tally { tally, .. } => {
                for change in tally.changes(&previous) {
                    println!(
                        "input {}: {:?} -> {:?}",
                        change.input, change.before, change.after
                    );
                }
                previous = tally;
            }
            Event::Connected(info) => println!("connected to {}", info.endpoint),
            Event::Disconnected { reason, .. } => println!("disconnected: {}", report(&reason)),
            Event::Retrying {
                attempt,
                retry_in,
                error,
            } => println!(
                "attempt {attempt} failed: {}; retrying in {retry_in:?}",
                report(&*error)
            ),
            Event::Lagged { missed } => println!("missed {missed} events"),
            _ => {}
        }
    }
}

/// An error followed by each of its sources, such as "could not connect to
/// 192.0.2.10:8099: Connection refused".
fn report(error: &(dyn Error + 'static)) -> String {
    iter::successors(Some(error), |&error| error.source())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}
