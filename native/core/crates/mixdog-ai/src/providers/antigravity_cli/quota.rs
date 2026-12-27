//! Plan quota fetching via `agy usage --json`
//! and normalization into Mixdog's standard quota snapshot format.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio::process::Command;

use crate::oauth::CredentialFile;
use crate::service::usage_antigravity;
use crate::transport::HttpSend;

use super::binary;
use super::credentials;

/// Timeout for one `agy usage --json` invocation.
const USAGE_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Source tag stamped on quota windows read from the Antigravity CLI.
pub const USAGE_SOURCE: &str = "acp-agent-usage";

/// Converts the CLI's snake_case quota report (`groups` of `buckets` with `id`,
/// `remaining_fraction`, `reset_time`, `name`, `disabled`) into the camelCase shape
/// accepted by [`usage_antigravity::quota_windows`], then stamps [`USAGE_SOURCE`].
pub fn report_windows(report: &Value) -> Vec<Value> {
    let groups = report.get("groups").and_then(Value::as_array).into_iter().flatten();
    let normalized_groups: Vec<Value> = groups
        .map(|group| {
            let buckets = group.get("buckets").and_then(Value::as_array).into_iter().flatten();
            let normalized_buckets: Vec<Value> = buckets
                .map(|bucket| {
                    let mut mapped = Map::new();
                    for (ours, theirs) in [
                        ("bucketId", "id"),
                        ("window", "window"),
                        ("remainingFraction", "remaining_fraction"),
                        ("resetTime", "reset_time"),
                        ("displayName", "name"),
                        ("disabled", "disabled"),
                    ] {
                        if let Some(value) = bucket.get(theirs).or_else(|| bucket.get(ours)) {
                            mapped.insert(ours.to_owned(), value.clone());
                        }
                    }
                    Value::Object(mapped)
                })
                .collect();
            json!({ "buckets": normalized_buckets })
        })
        .collect();
    let mut rows = usage_antigravity::quota_windows(&json!({ "groups": normalized_groups }));
    for row in &mut rows {
        if let Some(obj) = row.as_object_mut() {
            obj.insert("source".into(), USAGE_SOURCE.into());
        }
    }
    rows
}

/// Extracts the quota payload object from `agy usage --json` output.
/// Accepts either `{ "command": { "data": { "groups": [...] } } }` or a direct `{ "groups": [...] }`
/// document, and also tolerates leading non-JSON log lines before the JSON line.
pub fn parse_usage_payload(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Antigravity CLI /usage returned empty output".to_owned());
    }
    let mut parsed: Value = serde_json::from_str(trimmed).or_else(|_| {
        trimmed
            .lines()
            .rev()
            .map(str::trim)
            .filter(|line| line.starts_with('{'))
            .find_map(|line| serde_json::from_str::<Value>(line).ok())
            .ok_or_else(|| "Antigravity CLI /usage output was not valid JSON".to_owned())
    })?;
    let data = match parsed.pointer_mut("/command/data") {
        Some(data) if data.is_object() => data.take(),
        _ => parsed,
    };
    if data.get("groups").and_then(Value::as_array).is_none() {
        return Err("Antigravity CLI /usage JSON did not contain quota groups".to_owned());
    }
    Ok(data)
}

/// Parses `agy usage --json` stdout into a Mixdog usage snapshot.
pub fn parse_usage_snapshot(raw: &str) -> Result<Value, String> {
    let data = parse_usage_payload(raw)?;
    let windows = report_windows(&data);
    let plan = data.get("plan").or_else(|| data.get("plan_name")).or_else(|| data.get("tier")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let mut out = Map::new();
    out.insert("provider".into(), credentials::PROVIDER_ID.into());
    out.insert("model".into(), Value::Null);
    out.insert("source".into(), USAGE_SOURCE.into());
    if let Some(plan) = plan {
        out.insert("plan".into(), plan.into());
    }
    out.insert("quotaWindows".into(), Value::Array(windows));
    Ok(Value::Object(out))
}

/// Fetches a live quota snapshot for one Antigravity CLI account by refreshing and staging
/// its credentials in a private home and invoking `agy usage --json`.
pub async fn fetch_agy_usage(
    data_dir: &Path,
    download_http: &reqwest::Client,
    http: &Arc<dyn HttpSend>,
    credential_file: &CredentialFile,
    now_ms: i64,
) -> Result<(Value, credentials::AntigravityCliGrant), String> {
    let grant = credentials::ensure_fresh_grant(credential_file, http, now_ms).await.map_err(|err| credentials::sanitize_diagnostic(&err.message))?;
    let agy_bin = binary::resolve_agy_binary_on_lane(data_dir, download_http, credential_file.io()).await?;
    let mut cmd = usage_command(&agy_bin, data_dir, credential_file, &grant).await?;
    let output = mixdog_rt::time::timeout(USAGE_COMMAND_TIMEOUT, cmd.output())
        .await
        .map_err(|_| format!("Antigravity CLI /usage timed out after {}s", USAGE_COMMAND_TIMEOUT.as_secs()))?
        .map_err(|err| credentials::sanitize_diagnostic(&format!("failed to run Antigravity CLI /usage: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format_usage_failure(output.status.code(), &stderr));
    }
    let snapshot = parse_usage_snapshot(&String::from_utf8_lossy(&output.stdout))?;
    credentials::record_plan(credential_file, &grant, snapshot.get("plan").and_then(Value::as_str), None).await;
    Ok((snapshot, grant))
}

fn format_usage_failure(exit_code: Option<i32>, raw_stderr: &str) -> String {
    let detail = credentials::sanitize_diagnostic(raw_stderr);
    let code = exit_code.map_or_else(|| "signal".to_owned(), |c| c.to_string());
    if detail.is_empty() { format!("Antigravity CLI /usage failed (exit {code})") } else { format!("Antigravity CLI /usage failed (exit {code}): {detail}") }
}

async fn usage_command(agy_bin: &Path, data_dir: &Path, file: &CredentialFile, grant: &credentials::AntigravityCliGrant) -> Result<Command, String> {
    let account_key = credentials::account_namespace_key(grant)?;
    // Unlike `acp`, `usage` resolves .gemini from the OS home, not --gemini-dir.
    let home = credentials::runtime_gemini_dir(data_dir, &account_key);
    credentials::stage_agy_credentials_for_file(grant, &home.join(credentials::USAGE_GEMINI_DIR), file).await?;
    let mut cmd = Command::new(agy_bin);
    cmd.args(["usage", "--json"])
        .envs(binary::agy_base_env())
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("AGY_ACP_FORCE_FILE_STORAGE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for key in ["GEMINI_HOME", "GEMINI_API_KEY", "GOOGLE_API_KEY", "GOOGLE_APPLICATION_CREDENTIALS", "GOOGLE_GENAI_USE_VERTEXAI"] {
        cmd.env_remove(key);
    }
    if cfg!(target_os = "linux") {
        cmd.env_remove("DISPLAY");
        cmd.env_remove("WAYLAND_DISPLAY");
        cmd.env_remove("DBUS_SESSION_BUS_ADDRESS");
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn usage_reads_only_the_selected_account_and_forgets_its_private_sign_in_on_disconnect() {
        let tokens = mixdog_rt::testing::tokens();
        let io = crate::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let root = tempfile::tempdir().unwrap();
        let prepare = async |email: &str| {
            let file = CredentialFile::new(root.path().join(email), io);
            let grant = credentials::AntigravityCliGrant {
                access_token: rand::random::<u128>().to_string(),
                refresh_token: rand::random::<u128>().to_string(),
                expires_at_ms: 1_900_000_000_000,
                email: Some(email.into()),
                account_id: None,
            };
            credentials::save_grant(&file, &grant).await.unwrap();
            let cmd = usage_command(Path::new("agy"), root.path(), &file, &grant).await.unwrap();
            let command = cmd.as_std();
            assert_eq!(command.get_args().collect::<Vec<_>>(), ["usage", "--json"]);
            let env = |key: &str| command.get_envs().find(|(k, _)| *k == key).and_then(|(_, value)| value).unwrap();
            let home = Path::new(env("HOME"));
            assert_eq!(home, Path::new(env("USERPROFILE")));
            assert!(home.starts_with(root.path()));
            (file, home.join(".gemini"), grant)
        };
        let (first, a, grant_a) = prepare("a@example.test").await;
        let (_, b, grant_b) = prepare("b@example.test").await;
        let kept = async || {
            let crate::oauth::Probe::Present(doc) = first.load_document().await else { panic!("missing account") };
            assert_eq!(doc["refresh_token"], grant_a.refresh_token.as_str());
            (doc["plan"].clone(), doc["tier_id"].clone())
        };
        credentials::record_plan(&first, &grant_a, Some("Pro"), Some("pro-tier")).await;
        credentials::record_plan(&first, &grant_a, Some("Ultra"), None).await;
        assert_eq!(kept().await, (json!("Ultra"), Value::Null), "the id was the other plan's");
        credentials::record_plan(&first, &grant_a, Some("Ultra"), Some("ultra-tier")).await;
        credentials::record_plan(&first, &grant_a, Some("Ultra"), None).await;
        credentials::record_plan(&first, &grant_b, Some("Free"), Some("free-tier")).await;
        assert_eq!(kept().await, (json!("Ultra"), json!("ultra-tier")));
        assert_eq!(credentials::export_agy_credentials(&a).unwrap().email.as_deref(), Some("a@example.test"));
        assert!(credentials::forget_account_and_staged(root.path(), &first).await.unwrap());
        assert!(!mixdog_fsio::exists(&mixdog_fsio::Unlaned, a.join(credentials::TOKEN_REL_PATH)).unwrap());
        assert_eq!(credentials::export_agy_credentials(&b).unwrap().email.as_deref(), Some("b@example.test"));
    }

    #[test]
    fn parses_wrapped_command_data_and_converts_snake_case_buckets() {
        let raw = r#"{
            "command": {
                "name": "usage",
                "data": {
                    "plan": "Google AI Ultra",
                    "groups": [
                        {
                            "name": "Gemini",
                            "buckets": [
                                {
                                    "id": "gemini-5h",
                                    "window": "5h",
                                    "remaining_fraction": 0.75,
                                    "reset_time": "2026-12-15T12:00:00Z"
                                },
                                {
                                    "id": "gemini-weekly",
                                    "window": "weekly",
                                    "remaining_fraction": 0.5,
                                    "reset_time": "2026-12-20T00:00:00Z"
                                }
                            ]
                        },
                        {
                            "name": "3P",
                            "buckets": [
                                {
                                    "id": "3p-5h",
                                    "window": "5h",
                                    "remaining_fraction": 0.9,
                                    "reset_time": "2026-12-15T12:00:00Z"
                                },
                                {
                                    "id": "3p-weekly",
                                    "window": "weekly",
                                    "remaining_fraction": 0.8,
                                    "reset_time": "2026-12-20T00:00:00Z",
                                    "disabled": true
                                }
                            ]
                        }
                    ]
                }
            }
        }"#;
        let snap = parse_usage_snapshot(raw).expect("valid wrapped usage report");
        assert_eq!(snap["provider"], "acp-antigravity");
        assert_eq!(snap["source"], USAGE_SOURCE);
        assert_eq!(snap["plan"], "Google AI Ultra");
        let windows = snap["quotaWindows"].as_array().expect("windows array");
        assert_eq!(windows.len(), 3, "disabled 3p-weekly bucket must be excluded");
        assert_eq!(windows[0]["label"], "5H");
        assert_eq!(windows[0]["usedPct"], 25.0);
        assert_eq!(windows[0]["source"], USAGE_SOURCE);
        assert_eq!(windows[1]["label"], "7D");
        assert_eq!(windows[1]["usedPct"], 50.0);
        assert_eq!(windows[2]["label"], "5H Claude/GPT");
        assert_eq!(windows[2]["usedPct"], 10.0);
    }

    #[test]
    fn parses_direct_groups_json_with_leading_log_line() {
        let raw = "checking quota...\n{\"groups\":[{\"buckets\":[{\"id\":\"gemini-5h\",\"window\":\"5h\",\"remaining_fraction\":0.25,\"reset_time\":\"2026-12-15T12:00:00Z\"}]}]}";
        let snap = parse_usage_snapshot(raw).expect("direct groups payload");
        let windows = snap["quotaWindows"].as_array().expect("windows array");
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["label"], "5H");
        assert_eq!(windows[0]["usedPct"], 75.0);
    }

    #[test]
    fn rejects_empty_or_malformed_usage_output() {
        assert!(parse_usage_snapshot("").is_err());
        assert!(parse_usage_snapshot("not json at all").is_err());
        assert!(parse_usage_snapshot("{\"ok\":true}").is_err());
    }

    #[test]
    fn format_usage_failure_sanitizes_secrets_and_control_characters() {
        let raw = "Authorization: Bearer ya29.secret_usage_token\nrefresh_token=1//secret_refresh_val\r\n{\"client_secret\":\"GOCSPX-secret\"}";
        let formatted = format_usage_failure(Some(1), raw);
        assert!(formatted.starts_with("Antigravity CLI /usage failed (exit 1): "));
        assert!(!formatted.contains("ya29.secret_usage_token"), "{formatted}");
        assert!(!formatted.contains("1//secret_refresh_val"), "{formatted}");
        assert!(!formatted.contains("GOCSPX-secret"), "{formatted}");
        assert!(!formatted.contains('\n') && !formatted.contains('\r'), "{formatted}");
        assert!(formatted.contains("[REDACTED]"), "{formatted}");

        assert_eq!(format_usage_failure(None, "   \n\t "), "Antigravity CLI /usage failed (exit signal)");
    }
}
