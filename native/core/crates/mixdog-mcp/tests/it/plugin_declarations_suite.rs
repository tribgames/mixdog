//! A plugin's `.mcp.json` that is not JSON is described by where it breaks and never by the text around it (which may hold a credential).

use std::path::Path;

use mixdog_mcp::plugins;
use mixdog_rt::InLane;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_statefile::Opts;
use tokio_util::sync::CancellationToken;

async fn on_lane<T: Send + 'static>(work: impl FnOnce(&InLane<MaintenanceIo>) -> T + Send + 'static) -> T {
    mixdog_rt::testing::tokens().maintenance_io.submit(&CancellationToken::new(), work).unwrap().await.unwrap()
}

async fn declared(root: &Path, mcp_json: &str) -> plugins::PluginMcpDeclarations {
    let (root, text) = (root.to_path_buf(), mcp_json.to_owned());
    on_lane(move |lane| {
        mixdog_statefile::create_dir_all(lane, &root).unwrap();
        mixdog_statefile::write_file(lane, &root.join(".mcp.json"), text.as_bytes(), &Opts::default()).map(drop).unwrap();
        plugins::load_declarations(lane, &root)
    })
    .await
}

fn messages(declarations: &plugins::PluginMcpDeclarations) -> Vec<&str> {
    declarations.errors.iter().map(|error| error.message.as_str()).collect()
}

// V8's `JSON.parse` words each failure with its position; the plugin keeps only that location: "line L column C", else "position N",
// else (a text that just ends) "unexpected end of input", else a bare "invalid JSON" (e.g. an unexpected token, whose message quotes text).
#[tokio::test]
async fn a_damaged_declaration_file_is_described_by_where_it_breaks() {
    let scratch = tempfile::tempdir().unwrap();
    let rows = [
        ("", "invalid JSON: unexpected end of input"),
        ("   \n", "invalid JSON: unexpected end of input"),
        ("nul", "invalid JSON: unexpected end of input"),
        ("{", "invalid JSON at line 1 column 2"),
        ("{'a':1}", "invalid JSON at line 1 column 2"),
        ("{\"a\"", "invalid JSON at line 1 column 5"),
        ("{\"a\":1,", "invalid JSON at line 1 column 8"),
        ("{\"a\":1,}", "invalid JSON at line 1 column 8"),
        ("{\"a\":\"x\\q\"}", "invalid JSON at line 1 column 9"),
        ("{\"a\":01}", "invalid JSON at line 1 column 7"),
        ("\"abc", "invalid JSON at line 1 column 5"),
        ("[1 2]", "invalid JSON at line 1 column 4"),
        ("{\"a\":1}\n{\"b\":2}", "invalid JSON at line 2 column 1"),
        ("{\"a\":\"line\nbreak\"}", "invalid JSON at line 1 column 11"),
        ("{\"a\":}", "invalid JSON"),
        ("[1,]", "invalid JSON"),
        ("\u{feff}{}", "invalid JSON"),
    ];
    for (index, (text, expected)) in rows.into_iter().enumerate() {
        let found = declared(&scratch.path().join(index.to_string()), text).await;
        assert_eq!(messages(&found), [expected], "{text:?}");
        assert!(found.servers.is_empty());
    }
}
