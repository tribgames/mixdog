use mixdog_ai::service::web_search::native_web_search_tool;
use serde_json::Value;
use serde_json::json;

fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn the_tool_of_each_family_takes_its_own_fields_in_the_wire_order() {
    // (arguments, OpenAI-family tool, Anthropic tool, xAI tool); the Gemini tool is its type alone.
    let rows: [(&str, &str, &str, &str); 20] = [
        (
            r#"{}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"site":"a.com OR b.com"}"#,
            r#"{"type":"web_search","search_context_size":"low","filters":{"allowed_domains":["a.com","b.com"]}}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5,"allowed_domains":["a.com","b.com"]}"#,
            r#"{"type":"web_search","filters":{"allowed_domains":["a.com","b.com"]}}"#,
        ),
        (
            r#"{"site":"x.org","maxResults":3}"#,
            r#"{"type":"web_search","search_context_size":"low","filters":{"allowed_domains":["x.org"]}}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":3,"allowed_domains":["x.org"]}"#,
            r#"{"type":"web_search","filters":{"allowed_domains":["x.org"]}}"#,
        ),
        (
            r#"{"maxResults":"7"}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":7}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"maxResults":0}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"maxResults":99}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":10}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"maxResults":-4}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":1}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"maxResults":7.5}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":7.5}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"maxResults":"abc"}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"maxResults":"0x10"}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":10}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"maxResults":true}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":1}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"maxResults":null}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"maxResults":[]}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"contextSize":" high "}"#,
            r#"{"type":"web_search","search_context_size":"high"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"contextSize":5}"#,
            r#"{"type":"web_search","search_context_size":"5"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"locale":{"country":"KR","city":" Seoul ","zip":"1"}}"#,
            r#"{"type":"web_search","search_context_size":"low","user_location":{"type":"approximate","country":"KR","city":"Seoul"}}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5,"user_location":{"type":"approximate","country":"KR","city":"Seoul"}}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"locale":{}}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"locale":[]}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"locale":{"country":""}}"#,
            r#"{"type":"web_search","search_context_size":"low"}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":5}"#,
            r#"{"type":"web_search"}"#,
        ),
        (
            r#"{"site":"a.com","locale":{"timezone":"Asia/Seoul"},"contextSize":"medium","maxResults":2}"#,
            r#"{"type":"web_search","search_context_size":"medium","filters":{"allowed_domains":["a.com"]},"user_location":{"type":"approximate","timezone":"Asia/Seoul"}}"#,
            r#"{"type":"web_search_20250305","name":"web_search","max_uses":2,"allowed_domains":["a.com"],"user_location":{"type":"approximate","timezone":"Asia/Seoul"}}"#,
            r#"{"type":"web_search","filters":{"allowed_domains":["a.com"]}}"#,
        ),
    ];
    for (args, openai, anthropic, xai) in rows {
        let args = parsed(args);
        for (family, want) in [("openai", openai), ("", openai), ("anthropic", anthropic), ("xai", xai)] {
            assert_eq!(native_web_search_tool(&args, "web_search", family).to_string(), parsed(want).to_string(), "{family:?} {args}");
        }
        assert_eq!(native_web_search_tool(&args, " google_search ", "gemini"), json!({"type": "google_search"}), "gemini {args}");
    }
}
