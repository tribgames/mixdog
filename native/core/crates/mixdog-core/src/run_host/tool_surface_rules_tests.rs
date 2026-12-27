//! The tool catalog a session can load from: the boot catalog and the tools servers published later, merged by name with the
//! newer definition winning and the first position kept, minus what the session denies (and the retired staging tool).

use mixdog_agent::env::Clock;
use serde_json::Value;
use serde_json::json;

use super::tool_surface::SurfaceHost;
use super::tool_surface::ToolSurface;

struct Fixed;

impl Clock for Fixed {
    fn now_ms(&self) -> i64 {
        1
    }
}

struct Host;

impl SurfaceHost for Host {
    fn bridge_tools(&self) -> Vec<Value> {
        Vec::new()
    }
    fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
        json!({})
    }
    fn defined(&self, _: &str) -> bool {
        true
    }
}

fn tool(name: &str, description: &str) -> Value {
    json!({ "name": name, "description": description })
}

fn union(session: Value) -> Vec<Value> {
    ToolSurface { host: &Host, clock: &Fixed }.catalog_union(&session)
}

fn names(tools: &[Value]) -> Vec<&str> {
    tools.iter().map(|tool| tool["name"].as_str().expect("a name")).collect()
}

#[test]
fn a_denied_tool_and_the_retired_staging_tool_are_not_in_the_catalog() {
    let tools = union(json!({
        "disallowedTools": [" b "],
        "deferredToolCatalog": [tool("a", "a"), tool("b", "b"), tool("git_stage", "retired")],
        "deferredLateToolCatalog": [tool("c", "c"), tool("b", "b again"), tool("git_stage", "retired again")],
    }));
    assert_eq!(names(&tools), ["a", "c"]);
}
