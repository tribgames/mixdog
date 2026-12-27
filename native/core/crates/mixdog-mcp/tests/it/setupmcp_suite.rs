//! The MCP, skills, plugins and connectors setup actions: the input each checks, the calls each makes on the runtime and the
//! result it answers (the receipt belongs to the dispatcher).

use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_mcp::setup_actions::SetupRuntime;
use mixdog_mcp::setup_actions::run;
use serde_json::Value;
use serde_json::json;

struct Facade {
    status: Value,
    configs: Value,
    plugins: Value,
    calls: Mutex<Vec<Value>>,
}

impl Facade {
    fn record(&self, call: Value) {
        self.calls.lock().unwrap().push(call);
    }
}

#[async_trait]
impl SetupRuntime for Facade {
    async fn add_mcp_server(&self, server: &Value) -> Result<Value, String> {
        self.record(json!(["addMcpServer", server]));
        let name = server["name"].as_str().unwrap_or_default();
        Ok(if name == "nameless" { json!({"status": self.status}) } else { json!({"name": format!("{name}!"), "status": self.status}) })
    }

    async fn save_mcp_server(&self, server: &Value) -> Result<Value, String> {
        self.record(json!(["saveMcpServer", server]));
        let name =
            if server.get("originalName").is_some_and(|o| o.as_str().is_some_and(|s| !s.is_empty())) { &server["originalName"] } else { &server["name"] };
        let status = if server["name"] == "empty" { json!({}) } else { self.status.clone() };
        Ok(json!({"name": name, "status": status}))
    }

    async fn remove_mcp_server(&self, name: &str) -> Result<Value, String> {
        self.record(json!(["removeMcpServer", name]));
        Ok(self.status.clone())
    }

    async fn set_mcp_server_enabled(&self, name: &str, enabled: bool) -> Result<Value, String> {
        self.record(json!(["setMcpServerEnabled", name, enabled]));
        Ok(json!({}))
    }

    async fn reconnect_mcp(&self, name: Option<&str>) -> Result<Value, String> {
        self.record(json!(["reconnectMcp", name]));
        Ok(self.status.clone())
    }

    async fn mcp_status(&self) -> Result<Value, String> {
        Ok(self.status.clone())
    }

    async fn mcp_server_config(&self, name: &Value) -> Result<Value, String> {
        self.record(json!(["getMcpServerConfig", name]));
        let key = if name.is_null() { String::new() } else { name.as_str().unwrap_or_default().trim().to_owned() };
        self.configs.get(&key).cloned().ok_or_else(|| format!("MCP server not configured: {key}"))
    }

    async fn set_disabled_skills(&self, names: &[String]) -> Result<Value, String> {
        self.record(json!(["setDisabledSkills", names]));
        Ok(json!({"disabled": names}))
    }

    async fn set_skill_user_only(&self, key: &str, user_only: Option<bool>) -> Result<Value, String> {
        self.record(json!(["setSkillUserOnly", key, user_only]));
        Ok(json!({"skill": {"key": key, "userOnly": user_only.unwrap_or(false)}}))
    }

    async fn set_extension_scope(&self, kind: &str, name: &str, projects: &[String]) -> Result<Value, String> {
        self.record(json!(["setExtensionScope", kind, name, projects]));
        Ok(match kind {
            "mcp" => self.status.clone(),
            "plugins" => self.plugins.clone(),
            _ if name == "null" => Value::Null,
            _ => json!({"skills": []}),
        })
    }

    async fn add_plugin(&self, source: &str) -> Result<Value, String> {
        self.record(json!(["addPlugin", source]));
        Ok(if source == "none" { json!({}) } else { json!({"plugin": {"id": "x", "source": source}}) })
    }

    async fn update_plugin(&self, name: &str) -> Result<Value, String> {
        self.record(json!(["updatePlugin", name]));
        Ok(if name == "none" { Value::Null } else { json!({"plugin": {"id": name, "updated": true}}) })
    }

    async fn set_plugin_enabled(&self, name: &str, enabled: bool) -> Result<Value, String> {
        self.record(json!(["setPluginEnabled", name, enabled]));
        Ok(json!({"plugin": {"id": name, "enabled": enabled}}))
    }

    async fn remove_plugin(&self, name: &str) -> Result<Value, String> {
        self.record(json!(["removePlugin", name]));
        Ok(json!({"plugin": null}))
    }

    async fn plugins_status(&self) -> Result<Value, String> {
        Ok(self.plugins.clone())
    }

    async fn enable_plugin_mcp(&self, plugin: &Value) -> Result<Value, String> {
        self.record(json!(["enablePluginMcp", plugin]));
        Ok(if plugin["id"] == "p2" {
            json!({"serverName": "s9", "status": {}})
        } else {
            json!({"serverName": "s1", "serverNames": ["s1", "s2"], "status": self.status})
        })
    }
}

fn facade() -> Facade {
    Facade {
        status: json!({"connectedCount": 1, "servers": [{"name": "fs", "connected": true, "transport": "stdio", "toolCount": 3, "source": "user"}]}),
        configs: json!({"fs": {"name": "fs", "source": "user", "enabled": true, "config": {"command": "node", "args": ["a", "b"], "env": {"HOME_DIR": "x"}, "url": "https://example.com/mcp?x=1"}}}),
        plugins: json!({"plugins": [{"id": "p1", "name": "plug"}]}),
        calls: Mutex::default(),
    }
}

async fn refusal(action: &str, args: Value) -> String {
    let facade = facade();
    let answer = run(action, &args, &facade).await.unwrap_err();
    assert!(facade.calls.lock().unwrap().is_empty(), "{action} {args}: a refused input reaches no runtime");
    answer
}

#[tokio::test]
async fn a_server_input_holds_no_credential_values() {
    assert_eq!(
        refusal("add_mcp_server", json!({"server": {"name": "a", "command": "x", "env": {"API_KEY": "secret"}}})).await,
        "setup: env.API_KEY must use an environment-variable reference, not a credential value"
    );
    assert_eq!(
        refusal("add_mcp_server", json!({"server": {"name": "a", "url": "https://h.example/m", "headers": {"Authorization": "Bearer x"}}})).await,
        "setup: headers.Authorization must use an environment-variable reference, not a credential value"
    );
    assert_eq!(
        refusal("add_mcp_server", json!({"server": {"name": "a", "url": "https://u:p@h.example/m"}})).await,
        "MCP URL credentials are not accepted; use environment-variable references"
    );
    assert_eq!(
        refusal("add_mcp_server", json!({"server": {"name": "a", "url": "https://h.example/m?token=1"}})).await,
        "MCP URL credentials are not accepted; use environment-variable references"
    );
}

#[tokio::test]
async fn a_server_input_selects_one_transport_with_a_supported_url() {
    assert_eq!(refusal("add_mcp_server", json!({"server": {"name": "a", "url": "ftp://h.example/m"}})).await, "MCP URL must use HTTP(S) or WS(S)");
    assert_eq!(
        refusal("add_mcp_server", json!({"server": {"name": "a", "command": "x", "url": "https://h.example/m"}})).await,
        "MCP input must select command or url, not both"
    );
    assert_eq!(
        refusal("add_mcp_server", json!({"server": {"name": "a", "type": "stdio", "url": "https://h.example/m"}})).await,
        "stdio requires command, not url"
    );
    assert_eq!(
        refusal("add_mcp_server", json!({"server": {"name": "a", "type": "http", "command": "x"}})).await,
        "network MCP transports require url, not command"
    );
}

#[tokio::test]
async fn a_valid_added_server_reaches_the_runtime_and_answers_its_name_and_the_public_rows() {
    let facade = facade();
    let answer = run("add_mcp_server", &json!({"server": {"name": "fs", "command": "node"}}), &facade).await.unwrap();
    assert_eq!(facade.calls.lock().unwrap()[0], json!(["addMcpServer", {"name": "fs", "command": "node"}]));
    assert_eq!(answer["name"], "fs!");
    assert_eq!(
        answer["mcp"],
        json!({"connectedCount": 1, "servers": [{"name": "fs", "enabled": true, "connected": true, "transport": "stdio", "toolCount": 3, "source": "user", "error": null, "scope": null}]})
    );
}

#[tokio::test]
async fn a_server_description_hides_every_raw_connection_value() {
    let facade = facade();
    let answer = run("get_mcp_server", &json!({"name": "fs"}), &facade).await.unwrap();
    assert_eq!(answer["endpointOrigin"], "https://example.com", "the address is reduced to its origin");
    assert_eq!(answer["argumentCount"], 2);
    assert_eq!(answer["environmentNames"], json!(["HOME_DIR"]));
    assert_eq!(answer["hiddenFields"], json!(["command", "args", "url", "env"]));
    let text = answer.to_string();
    assert!(!text.contains("\"node\"") && !text.contains("?x=1"), "no raw command, argument or query is returned: {text}");
    assert_eq!(answer["type"], "stdio", "a server with no declared type is stdio");
}
