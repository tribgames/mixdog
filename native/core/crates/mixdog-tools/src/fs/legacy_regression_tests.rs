//! Behaviours of the Node v1.4.5 file tools that the Rust tools had lost.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the tests build and inspect real work trees with blocking filesystem calls")]

use mixdog_core_api::domain::tool::Tool;

use super::tests::context_seeded_local;
use super::tests::small_dir;
use super::tests::text_of;
use super::*;

fn local() -> std::sync::Arc<dyn mixdog_core_api::domain::fs::FileService> {
    std::sync::Arc::new(mixdog_workspace::localfs::LocalFileService::new())
}

/// A file named as the path is the one file searched (ripgrep's file operand): not the files of that name below its
/// folder, and no folder beside it is walked to find it.
#[tokio::test]
async fn a_file_named_as_the_path_is_the_only_file_searched() {
    let (_dir, root) = small_dir();
    let ctx = context_seeded_local(
        &root,
        local(),
        vec![
            ("package.json".to_owned(), b"needle top\n".to_vec()),
            ("sub/package.json".to_owned(), b"needle below\n".to_vec()),
            ("sub/deep/package.json".to_owned(), b"needle deep\n".to_vec()),
            ("README.md".to_owned(), b"needle beside\n".to_vec()),
            ("sub/notes.md".to_owned(), b"needle notes\n".to_vec()),
        ],
    );
    let grep = GrepTool::new();
    // An include glob confines nothing beside the file and opens no sibling: matched by the file or not, the file alone is
    // searched, as without the glob.
    for glob in ["*.md", "*.json", "**/*.md"] {
        for mode in ["content", "files_with_matches", "count"] {
            let (_, text) =
                text_of(grep.call(&ctx, serde_json::json!({ "pattern": "needle", "path": "package.json", "glob": glob, "output_mode": mode })).await);
            assert!(!text.contains("sub") && !text.contains("README"), "{glob} {mode}: {text}");
        }
        let (_, text) =
            text_of(grep.call(&ctx, serde_json::json!({ "pattern": "needle", "path": "package.json", "glob": glob, "output_mode": "content" })).await);
        assert!(text.contains("needle top") && text.matches("needle").count() == 1, "{glob}: {text}");
    }
    for mode in ["content", "files_with_matches", "count"] {
        let (_, text) = text_of(grep.call(&ctx, serde_json::json!({ "pattern": "needle", "path": "package.json", "output_mode": mode })).await);
        assert!(!text.contains("sub"), "{mode}: {text}");
    }
    let (_, text) = text_of(grep.call(&ctx, serde_json::json!({ "pattern": "needle", "path": "package.json", "output_mode": "content" })).await);
    assert_eq!(text.matches("needle").count(), 1, "{text}");
    assert!(text.contains("needle top"), "{text}");
    let (_, below) = text_of(grep.call(&ctx, serde_json::json!({ "pattern": "needle", "path": "sub/package.json", "output_mode": "content" })).await);
    assert!(below.contains("needle below") && !below.contains("deep"), "{below}");
}
