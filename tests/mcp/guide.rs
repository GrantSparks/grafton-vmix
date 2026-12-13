//! Ensure the public guide describes the tools and replay its walkthrough.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{Client, Host, VmixServer, two_studios};

const GUIDE: &str = include_str!("../../docs/mcp.md");

fn calls(section: &str) -> impl Iterator<Item = (&str, Value)> {
    section.lines().filter_map(|line| {
        let row = line.strip_prefix("| `")?;
        if !row.starts_with("vmix_") {
            return None;
        }
        let (name, remaining) = row.split_once("` | `").unwrap();
        let (args, _) = remaining.split_once("` |").unwrap();
        Some((name, serde_json::from_str(args).unwrap()))
    })
}

#[tokio::test]
async fn guide_has_a_valid_example_for_every_tool() {
    let mut host = Host::connect(VmixServer::new(Client::new()), true);
    let (_, reference) = GUIDE.split_once("## Tool reference").unwrap();
    let mut examples = calls(reference).collect::<BTreeMap<_, _>>();
    for tool in host.tools().await {
        let name = tool["name"].as_str().unwrap();
        let args = examples
            .remove(name)
            .unwrap_or_else(|| panic!("no example for {name}"));
        assert!(
            jsonschema::is_valid(&tool["inputSchema"], &args),
            "{name}: {args}"
        );
    }
    assert!(examples.is_empty(), "{examples:?}");
}

#[tokio::test]
async fn guide_walkthrough_runs_against_both_simulators() {
    let (main, backup, server) = two_studios().await;
    let mut host = Host::connect(server, true);
    let (walkthrough, _) = GUIDE.split_once("## Tool reference").unwrap();
    for (tool, args) in calls(walkthrough) {
        let data = host.success(tool, args).await;
        if tool == "vmix_inputs" {
            assert_eq!(data["inputs"][0]["number"], 2);
        }
    }
    assert_eq!(
        host.success("vmix_status", json!({"switcher":"backup"}))
            .await["program"]["number"],
        2
    );
    assert!(main.functions().await.is_empty());
    assert_eq!(
        backup.functions().await,
        ["PreviewInput Input=2", "Fade Input=2&Duration=500"]
    );
}

#[tokio::test]
async fn guide_selects_the_direct_camera_and_verifies_its_key() {
    let (_main, _backup, server) = two_studios().await;
    let mut host = Host::connect(server, true);
    let (_, section) = GUIDE.split_once("#### Stage and verify by key").unwrap();
    let (section, _) = section.split_once("\n### ").unwrap();
    let mut blocks = section
        .split("```json")
        .skip(1)
        .map(|block| serde_json::from_str::<Value>(block.split_once("```").unwrap().0).unwrap());
    let preview = blocks.next().unwrap();
    let expected = blocks.next().unwrap();
    let wait = blocks.next().unwrap();
    assert!(blocks.next().is_none());

    let (_, search) = calls(GUIDE)
        .find(|(tool, _)| *tool == "vmix_inputs")
        .unwrap();
    let page = host.success("vmix_inputs", search).await;
    let inputs = page["inputs"].as_array().unwrap();
    let camera = inputs.iter().find(|row| row["kind"] == "NDI").unwrap();
    assert!(
        inputs
            .iter()
            .any(|row| { row["kind"] == "Virtual" && row["shortTitle"] == camera["shortTitle"] })
    );
    assert_eq!(camera["key"], preview["input"]);
    assert_eq!(camera["key"], wait["preview"]);
    let receipt = host.success("vmix_preview", preview).await;
    for field in ["switcher", "function", "disposition", "busEffect"] {
        assert_eq!(receipt[field], expected[field], "{field}");
    }
    let observed = host.success("vmix_wait", wait).await;
    assert_eq!(observed["preview"], *camera);
}
