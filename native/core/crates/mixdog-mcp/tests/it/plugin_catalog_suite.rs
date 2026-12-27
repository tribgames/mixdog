//! The effective MCP server set: the servers a user configured plus the servers each registered plugin declares, under the names the
//! plugins give them, with the plugin's folders filled into their placeholders, and the intent a user records (off, an alias) kept in
//! the config apart from what the plugin declares.

use std::path::PathBuf;

use mixdog_mcp::plugin_servers::Declared;
use mixdog_mcp::plugin_servers::resolve_mcp_server_catalog;
use mixdog_mcp::plugin_servers::with_plugin_server_intent;
use mixdog_mcp::plugin_servers::without_plugin_intents;
use mixdog_mcp::plugins::DeclaredServer;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap()
}

fn plugin(id: &str, name: &str, root: &str, enabled: bool) -> Value {
    json!({"id": id, "name": name, "root": root, "enabled": enabled})
}

fn declaring(plugin: Value, format: &'static str, servers: &[(&str, Value)]) -> Declared {
    let servers = servers
        .iter()
        .map(|(key, config)| DeclaredServer { key: (*key).to_owned(), config: config.clone(), source: PathBuf::from("/plugins/alpha/.mcp.json") })
        .collect();
    Declared { plugin, missing: false, format, servers, errors: Vec::new() }
}

#[test]
fn a_mixdog_plugin_server_runs_in_its_plugin_folder() {
    let declared = [declaring(plugin("alpha-536a8a2d", "alpha", "/plugins/alpha", true), "mixdog", &[("tool", json!({"command": "node"}))])];
    let catalog = resolve_mcp_server_catalog(&json!({}), &declared, "/work", "/data");
    assert_eq!(catalog.servers["plugin-alpha-tool"]["cwd"], "/plugins/alpha");
}

#[test]
fn a_disabled_plugin_or_a_server_the_user_switched_off_is_listed_as_disabled_and_the_intent_comes_and_goes_with_the_config() {
    let config = json!({});
    let declared = |enabled: bool| [declaring(plugin("alpha-536a8a2d", "alpha", "/plugins/alpha", enabled), "claude", &[("tool", json!({"command": "node"}))])];
    assert_eq!(resolve_mcp_server_catalog(&config, &declared(false), "/work", "/data").servers["plugin-alpha-tool"]["enabled"], false);

    let off = with_plugin_server_intent(&config, "alpha-536a8a2d", "tool", |mut intent| {
        intent.insert("enabled".to_owned(), json!(false));
        intent
    });
    assert_eq!(resolve_mcp_server_catalog(&off, &declared(true), "/work", "/data").servers["plugin-alpha-tool"]["enabled"], false);
    let restored = without_plugin_intents(&off, "alpha-536a8a2d");
    assert_eq!(resolve_mcp_server_catalog(&restored, &declared(true), "/work", "/data").servers["plugin-alpha-tool"]["enabled"], true);
    assert_eq!(off["mcpServers"], config["mcpServers"], "an intent changes nothing else in the config");
}
