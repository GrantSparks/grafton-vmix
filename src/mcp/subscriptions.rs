//! Translate TCP pushes to resource invalidations without polling XML.

use std::collections::{BTreeMap, HashMap};

use rmcp::{
    ErrorData, Peer, RoleServer,
    model::{ResourceUpdatedNotificationParam, SubscriptionFilter},
    service::{SubscriptionContext, SubscriptionSink},
};
use tokio::{
    sync::Mutex,
    task::{JoinHandle, JoinSet},
};

use crate::{Activator, Client, Event, Events, Subscription, Tally, client::Watch};

use super::{
    Switchers,
    read::error,
    resources::{self, CONNECTION, STATUS, TALLY, activator_name, unavailable},
};

enum Topic {
    Connection,
    Status,
    Tally(Option<Tally>),
    Activator(String, Option<Activator>),
}

impl Topic {
    fn parse<'a, 'b>(
        switchers: &'a Switchers,
        uri: &'b str,
    ) -> Option<(&'b str, &'a Client, Self)> {
        let (name, client, path) = resources::resolve(switchers, uri)?;
        let topic = match path {
            CONNECTION => Self::Connection,
            STATUS => Self::Status,
            TALLY => Self::Tally(None),
            _ => Self::Activator(activator_name(path)?, None),
        };
        Some((name, client, topic))
    }

    // Queries on a subscribed client also emit events. Suppress repeats
    // so a client reading a changed resource cannot create a feedback loop.
    fn changed(&mut self, event: &Event) -> bool {
        match event {
            Event::Connected(_) | Event::Disconnected { .. } | Event::Lagged { .. } => {
                match self {
                    Self::Tally(last) => *last = None,
                    Self::Activator(_, last) => *last = None,
                    _ => {}
                }
                true
            }
            Event::Tally { tally, .. } => match self {
                Self::Tally(last) => last.replace(tally.clone()).as_ref() != Some(tally),
                Self::Status => true,
                _ => false,
            },
            Event::Activator { activator, .. } => match self {
                Self::Activator(name, last) if name == activator.name() => {
                    last.replace(activator.clone()).as_ref() != Some(activator)
                }
                Self::Status => true,
                _ => false,
            },
            Event::Retrying { .. } => false,
        }
    }
}

// The two protocol generations differ only in how an update is delivered.
enum Destination {
    Session(Peer<RoleServer>),
    Request(SubscriptionSink),
}

struct Updates {
    events: Events,
    topics: BTreeMap<String, Topic>,
    _watches: Vec<Watch>,
}

impl Updates {
    async fn new(client: &Client, topics: BTreeMap<String, Topic>) -> Result<Self, ErrorData> {
        let events = client.events();
        let tally = topics
            .values()
            .any(|topic| matches!(topic, Topic::Tally(_) | Topic::Status));
        let activators = topics
            .values()
            .any(|topic| matches!(topic, Topic::Activator(..) | Topic::Status));
        let mut watches = Vec::new();
        for (needed, subscription) in [
            (tally, Subscription::Tally),
            (activators, Subscription::Activators),
        ] {
            if needed {
                watches.push(
                    client
                        .watch(subscription)
                        .await
                        .map_err(error)
                        .map_err(unavailable)?,
                );
            }
        }
        Ok(Self {
            events,
            topics,
            _watches: watches,
        })
    }

    async fn run(mut self, destination: Destination) {
        while let Some(event) = self.events.recv().await {
            for (uri, topic) in &mut self.topics {
                if !topic.changed(&event) {
                    continue;
                }
                let sent = match &destination {
                    Destination::Session(peer) => peer
                        .notify_resource_updated(ResourceUpdatedNotificationParam::new(
                            uri.as_str(),
                        ))
                        .await
                        .is_ok(),
                    Destination::Request(sink) => {
                        sink.notify_resource_updated(uri.as_str()).await.is_ok()
                    }
                };
                if !sent {
                    return;
                }
            }
        }
    }
}

fn unsupported() -> ErrorData {
    ErrorData::invalid_params(
        "Use vmix://switchers/{switcher}/ followed by connection, status, tally or activators/{name}.",
        None,
    )
}

pub(super) fn filter(switchers: &Switchers, requested: &SubscriptionFilter) -> SubscriptionFilter {
    requested
        .resource_subscriptions
        .iter()
        .flatten()
        .filter(|uri| Topic::parse(switchers, uri).is_some())
        .fold(SubscriptionFilter::builder(), |filter, uri| {
            filter.resource_subscription(uri)
        })
        .build()
}

pub(super) async fn listen(
    switchers: &Switchers,
    context: SubscriptionContext,
) -> Result<(), ErrorData> {
    tokio::select! {
        biased;
        () = context.cancelled() => Ok(()),
        result = forward(switchers, context.accepted(), context.sink().clone()) => result,
    }
}

pub(super) async fn forward(
    switchers: &Switchers,
    filter: &SubscriptionFilter,
    sink: SubscriptionSink,
) -> Result<(), ErrorData> {
    // Group by switcher so each connection uses one event receiver, even
    // for a filter with many activators. No receiver can block the others.
    let mut groups = BTreeMap::new();
    for uri in filter.resource_subscriptions.iter().flatten() {
        let (name, client, topic) = Topic::parse(switchers, uri).ok_or_else(unsupported)?;
        let (_, topics) = groups
            .entry(name)
            .or_insert_with(|| (client.clone(), BTreeMap::new()));
        topics.insert(uri.clone(), topic);
    }
    let mut listeners = JoinSet::new();
    for (client, topics) in groups.into_values() {
        let sink = sink.clone();
        listeners.spawn(async move {
            let updates = Updates::new(&client, topics).await?;
            updates.run(Destination::Request(sink)).await;
            Ok(())
        });
    }
    // Dropping the JoinSet cancels every forwarder and releases its watches.
    match listeners.join_next().await {
        Some(Ok(result)) => result,
        Some(Err(error)) => Err(unavailable(error.to_string())),
        None => Ok(()),
    }
}

// Legacy resources/subscribe is per session, without a listen request
// lifetime. Stop the forwarding task on unsubscribe or handler drop.
struct Listener(JoinHandle<()>);

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Default)]
pub(super) struct Subscriptions(Mutex<HashMap<String, Listener>>);

impl Subscriptions {
    pub(super) async fn subscribe(
        &self,
        switchers: &Switchers,
        uri: String,
        peer: Peer<RoleServer>,
    ) -> Result<(), ErrorData> {
        let mut listeners = self.0.lock().await;
        if listeners
            .get(&uri)
            .is_some_and(|task| !task.0.is_finished())
        {
            return Ok(());
        }
        let (_, client, topic) = Topic::parse(switchers, &uri).ok_or_else(unsupported)?;
        let updates = Updates::new(client, BTreeMap::from([(uri.clone(), topic)])).await?;
        let task = tokio::spawn(updates.run(Destination::Session(peer)));
        listeners.insert(uri, Listener(task));
        Ok(())
    }

    pub(super) async fn unsubscribe(
        &self,
        switchers: &Switchers,
        uri: &str,
    ) -> Result<(), ErrorData> {
        if Topic::parse(switchers, uri).is_none() {
            return Err(unsupported());
        }
        if let Some(mut listener) = self.0.lock().await.remove(uri) {
            listener.0.abort();
            let _ = (&mut listener.0).await;
        }
        Ok(())
    }
}
