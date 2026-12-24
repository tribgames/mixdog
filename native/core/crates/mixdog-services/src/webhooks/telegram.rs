//! What a Telegram sender is told of a file. An update carries only the file's id, and the files are not fetched, so the
//! sender hears that the file did not arrive. The answer is a Bot API call in the webhook's own reply, which needs no token.

use serde_json::{Map, Value, json};

const FILES: [(&str, &str); 7] = [
    ("voice", "voice message"),
    ("audio", "audio file"),
    ("video", "video"),
    ("video_note", "video message"),
    ("animation", "animation"),
    ("document", "file"),
    ("photo", "photo"),
];

/// The `sendMessage` call answering an update whose message carries a file; `None` for any other update.
pub(super) fn file_notice(update: &Value) -> Option<Map<String, Value>> {
    let message = ["message", "channel_post"].iter().find_map(|key| update.get(*key))?;
    if message.pointer("/from/is_bot") == Some(&Value::Bool(true)) {
        return None;
    }
    // An animation arrives as a document too.
    let (_, what) = FILES.iter().find(|(key, _)| message.get(*key).is_some_and(|file| !file.is_null()))?;
    let chat = message.pointer("/chat/id").filter(|id| id.is_i64() || id.is_u64())?;
    let mut call = Map::new();
    call.insert("method".into(), json!("sendMessage"));
    call.insert("chat_id".into(), chat.clone());
    call.insert("text".into(), json!(format!("The {what} was not received: only the text of a message is read here. Attach it in the Mixdog app.")));
    if let Some(id) = message.get("message_id").filter(|id| id.is_i64() || id.is_u64()) {
        call.insert("reply_parameters".into(), json!({ "message_id": id, "allow_sending_without_reply": true }));
    }
    Some(call)
}
