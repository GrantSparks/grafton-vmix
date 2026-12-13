use grafton_vmix::{Client, Function, Subscription, sim::SimServer};
use serde_json::{Value, json};
use tokio::time::timeout;

use super::{Access, Host, VmixServer, WAIT, studio, two_studios};

const TALLY: &str = "vmix://switchers/main/tally";

impl Host {
    async fn subscribe(&mut self, uri: &str) {
        self.request("resources/subscribe", json!({"uri":uri}))
            .await;
    }

    async fn unsubscribe(&mut self, uri: &str) {
        self.request("resources/unsubscribe", json!({"uri":uri}))
            .await;
    }

    async fn update(&mut self, uri: &str) -> Value {
        let update = self
            .receive("method", json!("notifications/resources/updated"))
            .await;
        assert_eq!(update["params"]["uri"], uri);
        update["params"].clone()
    }
}

pub(super) async fn saw(sim: &SimServer, line: &str) {
    timeout(WAIT, sim.wait_for_command(|command| command == line))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn legacy_sessions_share_one_feed_and_release_it_after_the_last_unsubscribe() {
    let (sim, client) = studio().await;
    let server = VmixServer::new(client.clone()).access(Access::ReadOnly);
    let mut first = Host::initialized(server.clone()).await;
    let mut second = Host::initialized(server).await;
    first.subscribe(TALLY).await;
    first.update(TALLY).await;
    first.subscribe(TALLY).await;
    second.subscribe(TALLY).await;
    first.unsubscribe(TALLY).await;
    client.function(Function::preview_input(2)).await.unwrap();
    second.update(TALLY).await;
    assert_eq!(
        sim.commands()
            .await
            .iter()
            .filter(|line| line.as_str() == "SUBSCRIBE TALLY")
            .count(),
        1
    );
    assert!(
        !sim.commands()
            .await
            .iter()
            .any(|line| line == "UNSUBSCRIBE TALLY")
    );
    second.unsubscribe(TALLY).await;
    saw(&sim, "UNSUBSCRIBE TALLY").await;
    let unsupported = first
        .response(
            "resources/subscribe",
            json!({"uri":"vmix://switchers/main/xml"}),
        )
        .await;
    assert_eq!(unsupported["error"]["code"], -32602);
}

#[tokio::test]
async fn application_subscriptions_survive_mcp_unsubscribe_in_either_order() {
    for application_first in [true, false] {
        let (sim, client) = studio().await;
        let mut host = Host::initialized(VmixServer::new(client.clone())).await;
        if application_first {
            client.subscribe(Subscription::Tally).await.unwrap();
        }
        host.subscribe(TALLY).await;
        if !application_first {
            client.subscribe(Subscription::Tally).await.unwrap();
        }
        host.unsubscribe(TALLY).await;
        // A read after unsubscribe is a barrier in the TCP queue.
        client.version().await.unwrap();
        assert!(
            !sim.commands()
                .await
                .iter()
                .any(|line| line == "UNSUBSCRIBE TALLY")
        );
        client.unsubscribe(Subscription::Tally).await.unwrap();
        saw(&sim, "UNSUBSCRIBE TALLY").await;
    }
}

#[tokio::test]
async fn modern_listen_acknowledges_only_supported_resources_and_ends_on_cancel() {
    let (sim, client) = studio().await;
    let mut host = Host::connect(VmixServer::new(client), true);
    let id = host
        .begin(
            "subscriptions/listen",
            json!({
                "notifications":{"resourceSubscriptions":[TALLY,"vmix://switchers/main/xml","elsewhere://status"]}
            }),
        )
        .await;
    let ack = host
        .receive("method", json!("notifications/subscriptions/acknowledged"))
        .await;
    let key = "io.modelcontextprotocol/subscriptionId";
    assert_eq!(ack["params"]["_meta"][key], id);
    assert_eq!(
        ack["params"]["notifications"]["resourceSubscriptions"],
        json!([TALLY])
    );
    let initial = host.update(TALLY).await;
    assert_eq!(initial["_meta"][key], id);

    // Reading TALLY produces an event too. It must not generate a fresh
    // invalidation every time the MCP peer re-reads an unchanged resource.
    host.read(TALLY).await;
    host.read(TALLY).await;
    host.success("vmix_preview", json!({"input":2})).await;
    host.update(TALLY).await;
    host.request("prompts/list", json!({})).await;
    assert!(host.pending.is_empty(), "{:?}", host.pending);

    host.notify("notifications/cancelled", json!({"requestId":id}))
        .await;
    saw(&sim, "UNSUBSCRIBE TALLY").await;
}

#[tokio::test]
async fn connection_and_activator_watches_follow_the_client_across_connections() {
    let sim = SimServer::start().await.unwrap();
    let client = Client::new();
    let mut host =
        Host::initialized(VmixServer::new(client.clone()).access(Access::ReadOnly)).await;
    let connection = "vmix://switchers/main/connection";
    host.subscribe(connection).await;
    client.connect(sim.local_addr()).await.unwrap();
    host.update(connection).await;
    assert_eq!(host.read(connection).await["connected"], true);
    client.disconnect().await;
    host.update(connection).await;
    assert_eq!(host.read(connection).await["connected"], false);
    host.unsubscribe(connection).await;

    let uri = "vmix://switchers/main/activators/InputPreview";
    host.subscribe(uri).await;
    client.connect(sim.local_addr()).await.unwrap();
    host.update(uri).await;
    saw(&sim, "SUBSCRIBE ACTS").await;
    sim.inject_event("ACTS OK InputPreview 3 1").await;
    host.update(uri).await;
    host.unsubscribe(uri).await;
    saw(&sim, "UNSUBSCRIBE ACTS").await;
}

#[tokio::test]
async fn waits_report_progress_and_respond_to_cancellation() {
    let (sim, client) = studio().await;
    let mut host = Host::initialized(VmixServer::new(client)).await;
    let id = host
        .begin(
            "tools/call",
            json!({
                "name":"vmix_wait","arguments":{"program":999,"timeoutMs":30000},
                "_meta":{"progressToken":"verify"}
            }),
        )
        .await;
    let progress = host
        .receive("method", json!("notifications/progress"))
        .await;
    assert_eq!(progress["params"]["progressToken"], "verify");
    assert_eq!(progress["params"]["total"], 30.0);
    host.notify("notifications/cancelled", json!({"requestId":id}))
        .await;
    host.request("prompts/list", json!({})).await;
    assert!(sim.functions().await.is_empty());
}

#[tokio::test]
async fn cancellation_prevents_a_queued_take_from_reaching_the_wire() {
    let (sim, client) = studio().await;
    let mut host = Host::initialized(VmixServer::new(client.clone())).await;
    let hold = sim.hold_next_function_reply().await;
    let write = tokio::spawn({
        let client = client.clone();
        async move { client.function(Function::preview_input(2)).await.unwrap() }
    });
    saw(&sim, "FUNCTION PreviewInput Input=2").await;
    let id = host
        .begin(
            "tools/call",
            json!({"name":"vmix_take","arguments":{"effect":"cut"}}),
        )
        .await;
    host.request("ping", json!({})).await;
    host.notify("notifications/cancelled", json!({"requestId":id}))
        .await;
    host.request("ping", json!({})).await;
    hold.release();
    write.await.unwrap();
    client.version().await.unwrap();
    assert_eq!(sim.functions().await, ["PreviewInput Input=2"]);
}

#[tokio::test]
async fn the_application_can_leave_while_mcp_is_still_listening() {
    let (sim, client) = studio().await;
    let mut host = Host::initialized(VmixServer::new(client.clone())).await;
    client.subscribe(Subscription::Tally).await.unwrap();
    host.subscribe(TALLY).await;
    client.unsubscribe(Subscription::Tally).await.unwrap();
    client.function(Function::preview_input(2)).await.unwrap();
    host.update(TALLY).await;
    assert!(
        !sim.commands()
            .await
            .iter()
            .any(|c| c == "UNSUBSCRIBE TALLY")
    );
    host.unsubscribe(TALLY).await;
    saw(&sim, "UNSUBSCRIBE TALLY").await;
}

#[tokio::test]
async fn one_listen_tracks_independent_switchers_and_releases_both_on_cancel() {
    let (main, backup, server) = two_studios().await;
    let mut host = Host::connect(server, true);
    let other = "vmix://switchers/backup/tally";
    let id = host.begin("subscriptions/listen", json!({
        "notifications":{"resourceSubscriptions":[TALLY,other,"vmix://switchers/missing/tally"]}
    })).await;
    let ack = host
        .receive("method", json!("notifications/subscriptions/acknowledged"))
        .await;
    assert_eq!(
        ack["params"]["notifications"]["resourceSubscriptions"],
        json!([TALLY, other])
    );
    let mut initial = Vec::new();
    for _ in 0..2 {
        let message = host
            .receive("method", json!("notifications/resources/updated"))
            .await;
        initial.push(message["params"]["uri"].as_str().unwrap().to_owned());
    }
    initial.sort();
    assert_eq!(initial, [other, TALLY]);
    for (name, uri) in [("main", TALLY), ("backup", other)] {
        host.success("vmix_preview", json!({"switcher":name,"input":2}))
            .await;
        host.update(uri).await;
    }
    host.notify("notifications/cancelled", json!({"requestId":id}))
        .await;
    saw(&main, "UNSUBSCRIBE TALLY").await;
    saw(&backup, "UNSUBSCRIBE TALLY").await;
}

#[tokio::test]
async fn disconnecting_a_subscriber_does_not_end_another_peers_feed() {
    let (sim, client) = studio().await;
    // Keep a host-owned handle alive after the last peer disconnects.
    let server = VmixServer::new(client.clone());
    let mut first = Host::initialized(server.clone()).await;
    let mut second = Host::initialized(server).await;
    first.subscribe(TALLY).await;
    first.update(TALLY).await;
    second.subscribe(TALLY).await;
    drop(first);
    second.success("vmix_preview", json!({"input":2})).await;
    second.update(TALLY).await;
    assert!(
        !sim.commands()
            .await
            .iter()
            .any(|line| line == "UNSUBSCRIBE TALLY")
    );
    drop(second);
    saw(&sim, "UNSUBSCRIBE TALLY").await;
}

#[tokio::test]
async fn mounted_host_can_subscribe_alone_or_alongside_vmix() {
    use rmcp::{
        ErrorData, ServerHandler,
        model::{ServerCapabilities, ServerConfig, SubscriptionFilter},
        service::SubscriptionContext,
    };
    use std::sync::Arc;
    use tokio::sync::Notify;

    const SCHEDULE: &str = "studio://today";
    struct Schedule(Arc<Notify>);
    impl ServerHandler for Schedule {
        fn get_info(&self) -> ServerConfig {
            ServerConfig::new(
                ServerCapabilities::builder()
                    .enable_resources()
                    .enable_resources_subscribe()
                    .build(),
            )
        }

        fn accepted_subscription_filter(
            &self,
            request: &SubscriptionFilter,
        ) -> Option<SubscriptionFilter> {
            Some(request.clone())
        }

        async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
            self.0.notified().await;
            context
                .sink()
                .notify_resource_updated(SCHEDULE)
                .await
                .unwrap();
            context.cancelled().await;
            Ok(())
        }
    }

    for mixed in [false, true] {
        let (sim, client) = studio().await;
        let tick = Arc::new(Notify::new());
        let server = VmixServer::new(client).mount_on(Schedule(tick.clone()));
        let mut host = Host::connect(server, true);
        let mut requested = vec![SCHEDULE, "vmix://switchers/main/xml"];
        if mixed {
            requested.push(TALLY);
        }
        let id = host
            .begin(
                "subscriptions/listen",
                json!({
                    "notifications":{"resourceSubscriptions":requested}
                }),
            )
            .await;
        let ack = host
            .receive("method", json!("notifications/subscriptions/acknowledged"))
            .await;
        let accepted = &ack["params"]["notifications"]["resourceSubscriptions"];
        assert_eq!(
            accepted,
            &if mixed {
                json!([SCHEDULE, TALLY])
            } else {
                json!([SCHEDULE])
            }
        );
        if mixed {
            host.update(TALLY).await;
        }
        host.request("server/discover", json!({})).await;
        tick.notify_one();
        let update = host.update(SCHEDULE).await;
        assert_eq!(
            update["_meta"]["io.modelcontextprotocol/subscriptionId"],
            id
        );
        assert!(host.pending.is_empty(), "{:?}", host.pending);
        host.notify("notifications/cancelled", json!({"requestId":id}))
            .await;
        if mixed {
            saw(&sim, "UNSUBSCRIBE TALLY").await;
        }
    }
}
