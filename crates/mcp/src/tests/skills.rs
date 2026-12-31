//! Verify both MCP discovery paths without opening a project.
use super::{call, rpc, server};
use serde_json::json;

#[test]
fn bundled_skills_are_discoverable_and_identical_on_both_transports() {
    let mut s = server();
    let init = rpc(&mut s, "initialize", json!({"protocolVersion":crate::PROTOCOL_VERSION}));
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("skill_reference"));
    let tools = rpc(&mut s, "tools/list", json!({}));
    let tool = tools["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "skill_reference").unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    let index = call(&mut s, "skill_reference", json!({}));
    let available = index["structuredContent"]["skills"].as_array().unwrap();
    let resources = rpc(&mut s, "resources/list", json!({}));
    assert_eq!(available.len(), 1);
    for entry in available {
        let name = entry["name"].as_str().unwrap();
        assert_eq!(name, "pcbcraft-schematic");
        assert!(instructions.contains(name));
        assert!(resources["result"]["resources"].as_array().unwrap().contains(entry));
        let resource = rpc(&mut s, "resources/read", json!({"uri":entry["uri"]}));
        let result = call(&mut s, "skill_reference", json!({"skill":name}));
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(resource["result"]["contents"][0]["text"], text);
        assert!(text.lines().any(|l| l == format!("name: {name}")));
        assert!(text.len() < 20_000);
        for id in text
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|id| id.contains('.') && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_')))
        {
            assert!(pcbcraft_engine::command(id).is_some(), "unknown command {id} in {name}");
        }
    }
}

#[test]
fn bundled_skills_refuse_unknown_names_and_paths() {
    let mut s = server();
    for name in ["unknown", "../Cargo.toml", "pcbcraft-schematic/../unknown", ""] {
        let refused = call(&mut s, "skill_reference", json!({"skill":name}));
        assert_eq!(refused["isError"], true);
        assert!(refused["content"][0]["text"].as_str().unwrap().contains("pcbcraft-schematic"));
        let read = rpc(&mut s, "resources/read", json!({"uri": format!("pcbcraft://skills/{name}")}));
        assert_eq!(read["error"]["code"], -32002);
    }
    for args in [json!({"file":"Cargo.toml"}), json!({"skill":null})] {
        let bad = rpc(&mut s, "tools/call", json!({"name":"skill_reference","arguments":args}));
        assert_eq!(bad["error"]["code"], -32602);
    }
}

#[test]
fn command_first_clients_can_read_the_skills_without_resources_or_a_project() {
    let mut s = server();
    let tools = rpc(&mut s, "tools/list", json!({}));
    for id in ["inspect_project", "list_commands"] {
        let entry = tools["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == id).unwrap();
        let intro = entry["description"].as_str().unwrap().chars().take(180).collect::<String>();
        assert!(intro.contains("skill_reference") && intro.contains("pcbcraft-schematic"));
    }
    for request in [json!({"detail":false}), json!({"filter":"schematic"}), json!({})] {
        let reply = call(&mut s, "list_commands", request);
        let metadata = serde_json::from_str::<serde_json::Value>(reply["content"][1]["text"].as_str().unwrap()).unwrap();
        let calls = &reply["structuredContent"]["skill_reference"];
        assert_eq!(calls, &metadata["skill_reference"]);
        assert_eq!(calls.as_array().unwrap().len(), crate::skills::listing().count());
        for args in calls.as_array().unwrap() {
            let reference = call(&mut s, "skill_reference", args.clone());
            let expected = format!("name: {}", args["skill"].as_str().unwrap());
            assert!(reference["content"][0]["text"].as_str().unwrap().lines().any(|l| l == expected));
        }
    }
}
