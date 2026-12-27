//! `ToolModuleSettings` is the `toolModules` settings value: a value deserializes and serializes back to the same JSON, so a
//! field the type lacks, drops or renames fails here, and the distinction between a key written as `null` and a key left out
//! survives.

use mixdog_protocol::LocalInference;
use mixdog_protocol::ToolModuleSettings;
use serde_json::Value;
use serde_json::json;

fn model(extra: Value) -> Value {
    let mut model = json!({
        "id": "m", "name": "M", "description": "d", "sizeBytes": 10, "remainingDownloadBytes": 4, "estimatedVramBytes": 12,
        "minimumVramBytes": 8, "configuredContextWindow": null, "defaultContextWindow": 4096, "minContextWindow": 1024,
        "maxContextWindow": 8192, "contextWindow": 4096, "runtimeContextWindow": 4096, "supportsFunctionCalling": true,
        "supportsReasoning": null, "supportsImages": false, "supportsReasoningSettings": false, "architecture": null,
        "compatibility": "ok", "revision": null, "license": "MIT", "source": "s", "recommended": false, "compatible": true,
        "installed": false, "present": true
    });
    model.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    model
}

fn provider(installations: Value, models: Value) -> Value {
    json!({
        "platformSupported": true, "available": true,
        "runtime": { "installed": true, "version": "b1", "downloadBytes": 5, "source": "s", "license": "MIT", "backend": "cpu" },
        "hardware": { "platform": "linux", "arch": "x64", "gpu": null, "gpus": [], "supported": true, "checking": false, "checkedAt": 1700000000000i64, "error": null },
        "disk": { "availableBytes": null }, "models": models, "recommendation": null, "running": false, "starting": false,
        "activeModel": null, "gpu": null, "loadTimeMs": null, "lastExit": null, "lastError": null, "activeRequests": 0,
        "queuedRequests": 0, "idleTtlSeconds": 3600, "idleDeadline": null, "lastUnloadError": null, "installations": installations,
        "installationCommandError": null, "enabled": true, "installed": true
    })
}

fn settings(local_provider: Value) -> Value {
    json!({
        "instructionFiles": "off", "autoEffortBase": "medium", "webSearch": { "enabled": true },
        "memory": { "enabled": false, "installed": false, "semanticSearchSupported": true,
            "info": { "model": "e5", "dtype": null, "dimensions": 384, "device": "", "engine": "onnx", "supported": true } },
        "git": { "enabled": true, "installed": false, "localGitAvailable": true }, "office": { "enabled": false, "installed": false },
        "tidy": { "enabled": false, "installed": false }, "visualize": { "enabled": true, "installed": true },
        "media": { "enabled": true, "installed": true }, "localProvider": local_provider,
        "autoEffort": { "supported": true, "enabled": true, "installed": true, "installing": false, "ready": false, "lastError": "",
            "info": { "model": "g", "quantization": "4-bit", "engine": "onnx", "device": "CPU", "modelBytes": 153062716u64, "ready": false } }
    })
}

/// Numbers compare as f64: a millisecond count written as 0 comes back as 0.0.
fn canon(value: &Value) -> Value {
    match value {
        Value::Number(n) => json!(n.as_f64().unwrap()),
        Value::Array(items) => Value::Array(items.iter().map(canon).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), canon(v))).collect()),
        other => other.clone(),
    }
}

fn round_trip(value: &Value) -> ToolModuleSettings {
    let typed: ToolModuleSettings = serde_json::from_value(value.clone()).unwrap_or_else(|error| panic!("{error}\n{value}"));
    assert_eq!(canon(&serde_json::to_value(&typed).unwrap()), canon(value));
    typed
}

#[test]
fn an_unknown_instruction_files_mode_is_refused() {
    let mut value = settings(provider(json!([]), json!([])));
    value["instructionFiles"] = json!("everything");
    assert!(serde_json::from_value::<ToolModuleSettings>(value).is_err());
}

#[test]
fn a_models_latest_request_is_running_complete_or_failed() {
    let end = |state: &str, error: Value| {
        json!({ "state": state, "at": "2026-01-01T00:00:00.000Z", "queueWaitMs": 0, "durationMs": 5, "firstResponseMs": null,
            "outputTokens": null, "inputTokens": null, "tokensPerSecond": null, "error": error })
    };
    let models = json!([
        model(json!({ "inference": { "state": "running", "queueWaitMs": 3 } })),
        model(json!({ "inference": end("complete", Value::Null) })),
        model(json!({ "inference": end("failed", json!("boom")) })),
    ]);
    let typed = round_trip(&settings(provider(json!([]), models)));
    let inference: Vec<_> = typed.local_provider.models.into_iter().map(|m| m.inference.unwrap()).collect();
    assert!(matches!(inference[0], LocalInference::Running { queue_wait_ms } if queue_wait_ms == 3.0));
    assert!(matches!(inference[1], LocalInference::Complete(_)));
    assert!(matches!(&inference[2], LocalInference::Failed(end) if end.error.as_deref() == Some("boom")));
}
