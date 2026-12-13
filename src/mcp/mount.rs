//! Compose typed handlers so rmcp handles negotiation, version-specific
//! response shapes and subscription acknowledgments exactly once. This
//! also lets the composite be used by StreamableHttpService.

use std::{borrow::Cow, sync::Arc};

use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::{
        common::reject_cursor, prompt::PromptContext, router::Router, tool::ToolCallContext,
    },
    model::*,
    service::{NotificationContext, SubscriptionContext},
};

use super::{Context, VmixServer, skill, subscriptions};

type Notice = NotificationContext<RoleServer>;
type Page = Option<PaginatedRequestParams>;

pub(super) struct Mounted<H> {
    host: Arc<H>,
    // A Router owns routes for H and implements Service, not ServerHandler.
    // Retain it to preserve its route state and list-change notifier.
    routes: Option<Router<H>>,
    vmix: VmixServer,
}

fn vmix_name(name: &str) -> bool {
    name.starts_with("vmix_")
}

fn vmix_uri(uri: &str) -> bool {
    uri.starts_with("vmix://")
}

fn first(page: &Page) -> bool {
    page.as_ref().is_none_or(|params| params.cursor.is_none())
}

impl<H: ServerHandler> Mounted<H> {
    pub(super) fn new(host: H, vmix: VmixServer) -> Self {
        Self {
            host: Arc::new(host),
            routes: None,
            vmix,
        }
    }

    pub(super) fn router(routes: Router<H>, vmix: VmixServer) -> Self {
        Self {
            host: routes.service.clone(),
            routes: Some(routes),
            vmix,
        }
    }

    fn owns_resource(&self, uri: &str) -> bool {
        vmix_uri(uri) || self.vmix.workflow_skill && uri == skill::URI
    }

    fn advertise(&self, caps: &mut ServerCapabilities, instructions: &mut Option<String>) {
        caps.tools.get_or_insert_default();
        caps.prompts.get_or_insert_default();
        caps.completions.get_or_insert_default();
        caps.resources.get_or_insert_default().subscribe = Some(true);
        let vmix = self.vmix.get_info();
        if let Some(extensions) = vmix.capabilities.extensions {
            let existing = caps.extensions.get_or_insert_default();
            for (name, settings) in extensions {
                // A host may already offer skills without directory reads.
                // Preserve its other settings and advertise the combined set.
                existing.entry(name).or_default().extend(settings);
            }
        }
        if let Some(guide) = vmix.instructions {
            let text = instructions.get_or_insert_default();
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&guide);
        }
    }

    fn server_info(&self, mut info: ServerConfig) -> ServerConfig {
        self.advertise(&mut info.capabilities, &mut info.instructions);
        if self.routes.is_some() {
            info.capabilities.tools.get_or_insert_default().list_changed = Some(true);
        }
        info
    }
}

// A host keeps its pagination and metadata. Reserve the vMix namespace on
// every page and append the standalone handler's entries only on page one.
// The SDK generates these result types with different field names and no
// public common page trait.
macro_rules! catalogue {
    ($($method:ident -> $page:ident.$items:ident, $cap:ident,
        $($router:ident,)? |$server:tt, $item:ident| $ours:expr;)*) => {$(
        async fn $method(&self, request: Page, context: Context) -> Result<$page, ErrorData> {
            let append = first(&request);
            let mut page = match &self.routes {
                $(Some(routes) => {
                    reject_cursor(request.as_ref())?;
                    $page::with_all_items(routes.$router.list_all())
                })?
                _ if self.host.get_info().capabilities.$cap.is_some() => {
                    self.host.$method(request, context.clone()).await?
                }
                _ => return self.vmix.$method(request, context).await,
            };
            let $server = self;
            page.$items.retain(|$item| !($ours));
            if append {
                let local = self.vmix.$method(None, context).await?;
                page.$items.extend(local.$items);
                page.cache_scope = Some(CacheScope::Private);
            }
            Ok(page)
        }
    )*};
}

// Keep host-only operations transparent, including those a vMix-only
// server doesn't implement. All parameters and request extensions survive.
macro_rules! forward {
    ($($method:ident($($arg:ident: $ty:ty)?) -> $ret:ty;)*) => {$(
        async fn $method(&self, $($arg: $ty,)? context: Context) -> Result<$ret, ErrorData> {
            self.host.$method($($arg,)? context).await
        }
    )*};
    (notifications: $($method:ident($($arg:ident: $ty:ty)?);)*) => {$(
        async fn $method(&self, $($arg: $ty,)? context: Notice) {
            self.host.$method($($arg,)? context).await;
        }
    )*};
}

impl<H: ServerHandler> ServerHandler for Mounted<H> {
    fn get_info(&self) -> ServerConfig {
        self.server_info(self.host.get_info())
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        self.host.supported_protocol_versions()
    }

    fn negotiate_initialize(
        &self,
        request: &InitializeRequestParams,
    ) -> Result<InitializeResult, ErrorData> {
        self.host
            .negotiate_initialize(request)
            .map(|info| self.server_info(info))
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: Context,
    ) -> Result<InitializeResult, ErrorData> {
        self.host
            .initialize(request, context)
            .await
            .map(|info| self.server_info(info))
    }

    async fn discover(&self, context: Context) -> Result<DiscoverResult, ErrorData> {
        let mut info = self.host.discover(context).await?;
        self.advertise(&mut info.capabilities, &mut info.instructions);
        info.cache_scope = CacheScope::Private;
        Ok(info)
    }

    // Each declaration pairs the rmcp list with its namespace and, for
    // Router hosts, the router that owns that list.
    catalogue! {
        list_tools -> ListToolsResult.tools, tools, tool_router, |_, t| vmix_name(&t.name);
        list_prompts -> ListPromptsResult.prompts, prompts, prompt_router, |_, p| vmix_name(&p.name);
        list_resources -> ListResourcesResult.resources, resources, |server, r| server.owns_resource(&r.uri);
        list_resource_templates -> ListResourceTemplatesResult.resource_templates, resources, |_, t| vmix_uri(&t.uri_template);
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        if vmix_name(name) {
            self.vmix.get_tool(name)
        } else if let Some(routes) = &self.routes {
            routes.tool_router.get(name).cloned()
        } else {
            self.host.get_tool(name)
        }
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: Context,
    ) -> Result<CallToolResponse, ErrorData> {
        if vmix_name(&request.name) {
            self.vmix.call_tool(request, context).await
        } else if let Some(routes) = &self.routes
            && (routes.tool_router.map.contains_key(&request.name)
                || !routes.tool_router.transparent_when_not_found)
        {
            routes
                .tool_router
                .call(ToolCallContext::new(&*self.host, request, context))
                .await
        } else {
            self.host.call_tool(request, context).await
        }
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        context: Context,
    ) -> Result<GetPromptResponse, ErrorData> {
        if vmix_name(&request.name) {
            self.vmix.get_prompt(request, context).await
        } else if let Some(routes) = &self.routes
            && routes.prompt_router.has_route(&request.name)
        {
            routes
                .prompt_router
                .get_prompt(PromptContext::new(
                    &*self.host,
                    request.name,
                    request.arguments,
                    context,
                ))
                .await
        } else {
            self.host.get_prompt(request, context).await
        }
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: Context,
    ) -> Result<ReadResourceResponse, ErrorData> {
        if self.owns_resource(&request.uri) {
            self.vmix.read_resource(request, context).await
        } else {
            self.host.read_resource(request, context).await
        }
    }

    async fn list_skills(
        &self,
        request: Page,
        context: Context,
    ) -> Result<ListSkillsResult, ErrorData> {
        if !self.vmix.workflow_skill {
            return self.host.list_skills(request, context).await;
        }
        if !self.host.get_info().capabilities.supports_skills() {
            return self.vmix.list_skills(request, context).await;
        }
        let append = first(&request);
        let mut page = self.host.list_skills(request, context).await?;
        page.skills.retain(|entry| entry.uri != skill::URI);
        if append {
            page.skills.push(skill::manifest());
            page.cache_scope = Some(CacheScope::Private);
        }
        Ok(page)
    }

    async fn get_skill(
        &self,
        request: GetSkillRequestParams,
        context: Context,
    ) -> Result<GetSkillResult, ErrorData> {
        if self.vmix.workflow_skill
            && (request.uri == skill::URI || !self.host.get_info().capabilities.supports_skills())
        {
            self.vmix.get_skill(request, context).await
        } else {
            self.host.get_skill(request, context).await
        }
    }

    async fn read_resource_directory(
        &self,
        request: ReadResourceDirectoryRequestParams,
        context: Context,
    ) -> Result<ReadResourceDirectoryResult, ErrorData> {
        if self.vmix.workflow_skill
            && (request.uri == skill::ROOT
                || !self.host.get_info().capabilities.supports_directory_read())
        {
            self.vmix.read_resource_directory(request, context).await
        } else {
            self.host.read_resource_directory(request, context).await
        }
    }

    async fn complete(
        &self,
        request: CompleteRequestParams,
        context: Context,
    ) -> Result<CompleteResult, ErrorData> {
        let reference = &request.r#ref;
        if reference.as_prompt_name().is_some_and(vmix_name)
            || reference.as_resource_uri().is_some_and(vmix_uri)
        {
            self.vmix.complete(request, context).await
        } else {
            self.host.complete(request, context).await
        }
    }

    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        let mut host = requested.clone();
        if let Some(uris) = &mut host.resource_subscriptions {
            uris.retain(|uri| !vmix_uri(uri));
        }
        let mut accepted = self
            .host
            .accepted_subscription_filter(&host)
            .unwrap_or_default()
            .intersection(&host)
            .supported_by(&self.host.get_info().capabilities);
        if let Some(uris) =
            subscriptions::filter(&self.vmix.control.switchers, requested).resource_subscriptions
        {
            accepted
                .resource_subscriptions
                .get_or_insert_default()
                .extend(uris);
        }
        Some(accepted)
    }

    async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
        let switchers = &self.vmix.control.switchers;
        let own = subscriptions::filter(switchers, context.accepted());
        if context.accepted().is_subset_of(&own) {
            return self.vmix.listen(context).await;
        }
        if own.resource_subscriptions.is_none() {
            return self.host.listen(context).await;
        }
        // Both handlers use the same request ID and one SDK acknowledgment.
        let sink = context.sink().clone();
        let cancelled = context.request_context().ct.clone();
        tokio::select! {
            () = cancelled.cancelled() => Ok(()),
            result = subscriptions::forward(switchers, &own, sink) => result,
            result = self.host.listen(context) => result,
        }
    }

    #[allow(deprecated)]
    async fn subscribe(
        &self,
        request: SubscribeRequestParams,
        context: Context,
    ) -> Result<(), ErrorData> {
        if vmix_uri(&request.uri) {
            self.vmix.subscribe(request, context).await
        } else {
            self.host.subscribe(request, context).await
        }
    }

    #[allow(deprecated)]
    async fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        context: Context,
    ) -> Result<(), ErrorData> {
        if vmix_uri(&request.uri) {
            self.vmix.unsubscribe(request, context).await
        } else {
            self.host.unsubscribe(request, context).await
        }
    }

    async fn on_initialized(&self, context: Notice) {
        if let Some(routes) = &self.routes {
            let initialized = ClientNotification::InitializedNotification(Default::default());
            let _ = rmcp::Service::handle_notification(routes, initialized, context).await;
        } else {
            self.host.on_initialized(context).await;
        }
    }

    forward! {
        notifications:
        on_cancelled(event: CancelledNotificationParam);
        on_progress(event: ProgressNotificationParam);
        on_roots_list_changed();
        on_custom_notification(event: CustomNotification);
    }

    // Logging is legacy-only, but mounted handlers can still implement it.
    #[allow(deprecated)]
    async fn set_level(
        &self,
        request: SetLevelRequestParams,
        context: Context,
    ) -> Result<(), ErrorData> {
        self.host.set_level(request, context).await
    }

    forward! {
        ping() -> ();
        on_custom_request(request: CustomRequest) -> CustomResult;
        get_task(request: GetTaskParams) -> GetTaskResult;
        update_task(request: UpdateTaskParams) -> ();
        cancel_task(request: CancelTaskParams) -> ();
    }
}
