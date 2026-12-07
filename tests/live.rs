//! Read-only checks against a running vMix.
//!
//! Every test is ignored by default and none sends a `FUNCTION`. Run them
//! against a vMix you may query:
//!
//! ```text
//! VMIX_HOST=192.0.2.10 cargo test --test live -- --ignored
//! ```
//!
//! `VMIX_PORT` overrides the default port 8099. Without `VMIX_HOST` each test
//! prints a note and passes.

use std::time::Duration;

use grafton_vmix::client::{Client, Event, Subscription};
use grafton_vmix::{DEFAULT_PORT, Endpoint};

/// Helpers shared by the tests. They panic on failure, as tests do.
#[cfg(test)]
mod support {
    use super::*;

    /// The vMix to test against, from `VMIX_HOST` and `VMIX_PORT`.
    pub(crate) fn endpoint() -> Option<Endpoint> {
        let Ok(host) = std::env::var("VMIX_HOST") else {
            eprintln!("VMIX_HOST is not set; skipping this live test");
            return None;
        };
        let port = std::env::var("VMIX_PORT").map_or(DEFAULT_PORT, |port| {
            port.parse().expect("VMIX_PORT is a port number")
        });
        Some(Endpoint::new(&host, port).expect("VMIX_HOST and VMIX_PORT form an endpoint"))
    }

    /// A client connected to the vMix under test, or `None` when none is set.
    pub(crate) async fn connected() -> Option<Client> {
        let endpoint = endpoint()?;
        let client = Client::new();
        client.connect(&endpoint).await.expect("connect to vMix");
        Some(client)
    }
}

use support::*;

#[tokio::test]
#[ignore = "needs a vMix at VMIX_HOST"]
async fn connects_and_reads_the_version() {
    let Some(endpoint) = endpoint() else { return };
    let client = Client::new();
    let info = client.connect(&endpoint).await.expect("connect to vMix");
    let version = client.version().await.expect("VERSION");
    assert!(!version.is_empty());
    if let Some(greeting) = info.version {
        assert_eq!(greeting, version);
    }
}

#[tokio::test]
#[ignore = "needs a vMix at VMIX_HOST"]
async fn the_state_document_parses() {
    let Some(client) = connected().await else {
        return;
    };
    let state = client.state().await.expect("XML parses as a state");
    assert_eq!(state.version, client.version().await.expect("VERSION"));
    for input in &state.inputs {
        assert!(input.number >= 1, "{input:?}");
    }
}

#[tokio::test]
#[ignore = "needs a vMix at VMIX_HOST"]
async fn tally_reads() {
    let Some(client) = connected().await else {
        return;
    };
    let tally = client.tally().await.expect("TALLY");
    assert!(tally.program().count() <= 1, "{tally}");
}

#[tokio::test]
#[ignore = "needs a vMix at VMIX_HOST"]
async fn xml_text_reads_the_version() {
    let Some(client) = connected().await else {
        return;
    };
    let version = client.xml_text("vmix/version").await.expect("XMLTEXT");
    assert_eq!(version, client.version().await.expect("VERSION"));
}

#[tokio::test]
#[ignore = "needs a vMix at VMIX_HOST"]
async fn a_tally_subscription_pushes_the_current_tally() {
    let Some(client) = connected().await else {
        return;
    };
    let mut events = client.events();
    client
        .subscribe(Subscription::Tally)
        .await
        .expect("SUBSCRIBE TALLY");
    let pushed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = events.recv().await {
            if let Event::Tally { tally, .. } = event {
                return Some(tally);
            }
        }
        None
    })
    .await
    .expect("a tally push within 5 seconds");
    assert!(pushed.is_some());
    client
        .unsubscribe(Subscription::Tally)
        .await
        .expect("UNSUBSCRIBE TALLY");
}
