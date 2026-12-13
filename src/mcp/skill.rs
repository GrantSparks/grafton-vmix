//! One self-contained MCP skill. Serve the same bytes and metadata through
//! the extension and ordinary resources, without reading the host filesystem.

use std::sync::LazyLock;

use rmcp::model::{
    ReadResourceResult, Resource, ResourceContents, Skill, SkillFrontmatter, SkillResource,
    SkillResources,
};

const NAME: &str = "vmix-production";
const DESCRIPTION: &str = "Inspect a vMix production, prepare a shot or title change, and verify a live take on the intended switcher.";
pub(super) const ROOT: &str = "skill://grafton/vmix-production";
pub(super) const URI: &str = "skill://grafton/vmix-production/SKILL.md";
const MARKDOWN: &str = "text/markdown";

static TEXT: LazyLock<String> = LazyLock::new(|| {
    format!(
        "---\nname: {NAME}\ndescription: {DESCRIPTION}\n---\n\n{}",
        include_str!("workflow.md")
    )
});

pub(super) fn manifest() -> Skill {
    Skill::new(
        URI,
        SkillFrontmatter::new(NAME, DESCRIPTION),
        SkillResources::Files(vec![SkillResource::from_bytes(URI, TEXT.as_bytes())]),
    )
}

pub(super) fn resource() -> Resource {
    Resource::new(URI, "vMix production workflow")
        .with_description(DESCRIPTION)
        .with_mime_type(MARKDOWN)
}

pub(super) fn read() -> ReadResourceResult {
    ReadResourceResult::new(vec![
        ResourceContents::text(TEXT.as_str(), URI).with_mime_type(MARKDOWN),
    ])
}
