use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::{
        common::schema_for_empty_input,
        router::{Router, tool::ToolRoute},
    },
    model::{
        CallToolResult, Implementation, ListResourcesResult, PaginatedRequestParams,
        ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
        ResourceContents, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
};
use serde_json::json;

use super::{Access, Client, Host, VmixServer};

struct Studio;

impl ServerHandler for Studio {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_resources().build())
            .with_server_info(Implementation::new("studio", "2.0"))
            .with_instructions("Keep the studio schedule in mind.")
    }

    async fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let mut page = ListResourcesResult::default();
        match request.and_then(|r| r.cursor).as_deref() {
            None => {
                page.resources
                    .push(Resource::new("studio://today", "Today"));
                page.next_cursor = Some("second".into());
            }
            Some("second") => page
                .resources
                .push(Resource::new("studio://tomorrow", "Tomorrow")),
            _ => return Err(ErrorData::invalid_params("Bad cursor", None)),
        }
        Ok(page)
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        Ok(ReadResourceResult::new(vec![ResourceContents::text("Rehearsal", request.uri)]).into())
    }
}

#[tokio::test]
async fn mounting_keeps_the_host_handshake_routes_and_cursors() {
    let server = Router::new(Studio).with_tool(ToolRoute::new_dyn(
        Tool::new("show_time", "Show time", schema_for_empty_input()),
        |_| Box::pin(async { Ok(CallToolResult::structured(json!({"hour":18})).into()) }),
    ));
    let vmix = VmixServer::new(Client::new()).access(Access::ReadOnly);
    let mut host = Host::connect(vmix.mount_on_router(server), true);
    let info = host.request("server/discover", json!({})).await;
    assert_eq!(
        info["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "studio"
    );
    let instructions = info["instructions"].as_str().unwrap();
    assert!(instructions.starts_with("Keep the studio"));
    assert!(instructions.contains("vmix_status"));
    assert!(info["capabilities"]["tools"].is_object());
    assert!(info["capabilities"]["prompts"].is_object());
    assert!(info["capabilities"]["completions"].is_object());
    assert_eq!(info["capabilities"]["resources"]["subscribe"], true);
    assert_eq!(host.tools().await.len(), 8);
    assert_eq!(host.success("show_time", json!({})).await["hour"], 18);
    assert_eq!(
        host.success("vmix_query", json!({"section":"connection"}))
            .await["value"]["connected"],
        false
    );
    let list = host.request("prompts/list", json!({})).await;
    assert_eq!(list["prompts"].as_array().unwrap().len(), 2);
    let paths = host
        .request(
            "completion/complete",
            json!({
                "ref":{"type":"ref/resource","uri":"vmix://switchers/{switcher}/xmltext/{path}"},
                "argument":{"name":"path","value":"active"}
            }),
        )
        .await;
    assert_eq!(paths["completion"]["values"], json!(["vmix/active"]));

    let page = host.request("resources/list", json!({})).await;
    assert_eq!(page["resources"][0]["uri"], "studio://today");
    assert_eq!(page["resources"].as_array().unwrap().len(), 15);
    let next = host
        .request("resources/list", json!({"cursor":page["nextCursor"]}))
        .await;
    assert_eq!(next["resources"].as_array().unwrap().len(), 1);
    assert_eq!(next["resources"][0]["uri"], "studio://tomorrow");
    let error = host
        .response("resources/list", json!({"cursor":"other"}))
        .await;
    assert_eq!(error["error"]["message"], "Bad cursor");
    let item = host
        .request("resources/read", json!({"uri":"studio://today"}))
        .await;
    assert_eq!(item["contents"][0]["text"], "Rehearsal");
    let item = host
        .request(
            "resources/read",
            json!({"uri":"vmix://switchers/main/connection"}),
        )
        .await;
    assert_eq!(item["contents"][0]["mimeType"], "application/json");
}

#[tokio::test]
async fn mounting_on_a_plain_handler_supports_initialization_and_direct_calls() {
    let vmix = VmixServer::new(Client::new()).access(Access::Typed);
    let mut host = Host::connect(vmix.mount_on(Studio), false);
    let info = host.request("initialize",json!({
        "protocolVersion":"2025-11-25","clientInfo":{"name":"test","version":"1"},"capabilities":{}
    })).await;
    assert_eq!(info["serverInfo"]["name"], "studio");
    assert!(info["capabilities"]["tools"].is_object());
    host.notify("notifications/initialized", json!({})).await;
    assert_eq!(host.tools().await.len(), 22);
    let result = host.call("vmix_preview", json!({"input":2})).await;
    assert_eq!(result["structuredContent"]["disposition"], "unsent");
    let request = host
        .response(
            "tools/call",
            json!({"name":"vmix_function","arguments":{"name":"Cut"}}),
        )
        .await;
    assert!(request["error"].is_object());
}

#[tokio::test]
async fn opt_in_workflow_is_one_verifiable_file_on_a_standalone_or_mounted_server() {
    use rmcp::model::{Skill, SkillResources};

    let server = VmixServer::new(Client::new()).workflow_skill(true);
    let mut standalone = Host::connect(server.clone(), true);
    let mut mounted = Host::connect(server.mount_on(Studio), true);
    let uri = "skill://grafton/vmix-production/SKILL.md";
    for host in [&mut standalone, &mut mounted] {
        let info = host.request("server/discover", json!({})).await;
        assert_eq!(
            info["capabilities"]["extensions"]["io.modelcontextprotocol/skills"]["directoryRead"],
            true
        );
        let list = host.request("skills/list", json!({})).await;
        let entry = host.request("skills/get", json!({"uri":uri})).await;
        assert_eq!(list["skills"], json!([entry["skill"]]));
        let skill: Skill = serde_json::from_value(entry["skill"].clone()).unwrap();
        skill.validate().unwrap();
        assert_eq!(skill.name(), "vmix-production");
        let SkillResources::Files(files) = skill.resources else {
            panic!("expected a static file")
        };
        let directory = host
            .request(
                "resources/directory/read",
                json!({
                    "uri":"skill://grafton/vmix-production"
                }),
            )
            .await;
        assert_eq!(directory["resources"][0]["uri"], uri);
        let resources = host.request("resources/list", json!({})).await;
        assert!(
            resources["resources"]
                .as_array()
                .unwrap()
                .contains(&directory["resources"][0])
        );
        let data = host.request("resources/read", json!({"uri":uri})).await;
        let text = data["contents"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("---\nname: vmix-production\n"));
        assert!(text.contains("vmix_wait"));
        files[0].verify(text.as_bytes()).unwrap();
        let missing = host
            .response("skills/get", json!({"uri":"file:///elsewhere"}))
            .await;
        assert_eq!(missing["error"]["code"], -32602);
    }

    let mut plain = Host::connect(VmixServer::new(Client::new()), true);
    assert_eq!(
        plain.response("skills/list", json!({})).await["error"]["code"],
        -32601
    );
}

#[tokio::test]
async fn mounting_the_workflow_extends_existing_skills_and_their_capabilities() {
    use rmcp::model::{
        ListSkillsResult, SKILLS_EXTENSION_ID, Skill, SkillFrontmatter, SkillResource,
        SkillResources,
    };
    const STUDIO: &str = "skill://studio/production/SKILL.md";
    struct HostSkills;

    impl ServerHandler for HostSkills {
        fn get_info(&self) -> ServerConfig {
            let mut caps = ServerCapabilities::builder()
                .enable_resources()
                .enable_skills()
                .build();
            caps.extensions
                .as_mut()
                .unwrap()
                .get_mut(SKILLS_EXTENSION_ID)
                .unwrap()
                .insert("studioSetting".into(), json!(true));
            ServerConfig::new(caps)
        }

        async fn list_skills(
            &self,
            _: Option<PaginatedRequestParams>,
            _: RequestContext<RoleServer>,
        ) -> Result<ListSkillsResult, ErrorData> {
            let skill = Skill::new(
                STUDIO,
                SkillFrontmatter::new("production", "Plan the studio schedule."),
                SkillResources::Files(vec![SkillResource::from_bytes(STUDIO, b"Studio guide")]),
            );
            Ok(ListSkillsResult::with_all_items(vec![skill]))
        }
    }

    let vmix = VmixServer::new(Client::new()).workflow_skill(true);
    let mut host = Host::connect(vmix.mount_on(HostSkills), true);
    let discovery = host.request("server/discover", json!({})).await;
    let settings = &discovery["capabilities"]["extensions"][SKILLS_EXTENSION_ID];
    assert_eq!(settings["directoryRead"], true);
    assert_eq!(settings["studioSetting"], true);
    let page = host.request("skills/list", json!({})).await;
    assert_eq!(page["skills"][0]["uri"], STUDIO);
    assert_eq!(
        page["skills"][1]["uri"],
        "skill://grafton/vmix-production/SKILL.md"
    );
}
