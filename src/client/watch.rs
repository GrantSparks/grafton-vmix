//! A TCP subscription is shared by the application and any number of
//! temporary MCP listeners. All ownership changes happen under Session's
//! lock so a reconnect always sees the right subscriptions to restore.

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::Arc,
};

use tokio::sync::Mutex;

use super::{Client, Error, Session, Subscription, subscription_result};

#[derive(Default)]
pub(super) struct Watches {
    // Serialize initial subscriptions without holding the session mutex
    // while waiting for the I/O task.
    starting: Arc<Mutex<()>>,
    interests: HashMap<Subscription, Interest>,
}

struct Interest {
    application: bool,
    listeners: usize,
}

impl Watches {
    /// Update application ownership and report whether a listener is active.
    pub(super) fn set_application(&mut self, subscription: Subscription, enable: bool) -> bool {
        if let Some(interest) = self.interests.get_mut(&subscription) {
            interest.application = enable;
            true
        } else {
            false
        }
    }

    fn acquire(&mut self, subscription: Subscription, remembered: bool) {
        let interest = self.interests.entry(subscription).or_insert(Interest {
            application: remembered,
            listeners: 0,
        });
        // A refused SUBSCRIBE forgets the application's request too.
        interest.application &= remembered;
        interest.listeners += 1;
    }

    /// True if nobody else is using this feed.
    fn release(&mut self, subscription: Subscription) -> bool {
        let Entry::Occupied(mut entry) = self.interests.entry(subscription) else {
            return false;
        };
        entry.get_mut().listeners -= 1;
        entry.get().listeners == 0 && !entry.remove().application
    }
}

impl Session {
    fn remembers(&self, subscription: Subscription) -> bool {
        self.subscriptions
            .iter()
            .any(|s| s.subscription == subscription)
    }
}

pub(crate) struct Watch {
    client: Client,
    subscription: Subscription,
}

impl Client {
    pub(crate) async fn watch(&self, subscription: Subscription) -> Result<Watch, Error> {
        // Another listener must not report success while the first is
        // still waiting for the initial SUBSCRIBE acknowledgement.
        let starting = self.shared().session().watches.starting.clone();
        let _lock = starting.lock().await;
        let answer = {
            let mut session = self.shared().session();
            let remembered = session.remembers(subscription);
            session.watches.acquire(subscription, remembered);
            if remembered {
                None
            } else {
                session.subscribe(subscription)
            }
        };
        // Install the drop guard before the first cancellation point.
        let watch = Watch {
            client: self.clone(),
            subscription,
        };
        subscription_result(answer).await?;
        Ok(watch)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut session = self.client.shared().session();
        if session.watches.release(self.subscription) && session.remembers(self.subscription) {
            drop(session.unsubscribe(self.subscription));
        }
    }
}
