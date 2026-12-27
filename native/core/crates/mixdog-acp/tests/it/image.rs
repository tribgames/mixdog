//! Image generation and editing on an agent.

use super::*;

#[tokio::test]
async fn acp_image_generate_and_edit_isolate_tools_stage_references_and_retire_shared_server() {
    let world = World::official(&[]);
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    assert!(image_gen.authenticated("acp-antigravity").await, "installed & signed-in official server reports authenticated");
    assert_eq!(image_gen.unavailable_reason("acp-antigravity").await, None);
    // authenticated() and unavailable_reason() must read local state only, never starting a readiness check or spawning a process.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(world.log().is_empty(), "authenticated/unavailable_reason must not start a readiness check: {:?}", world.log());
    let rows = image_gen.catalog_models("acp-antigravity").await.expect("catalog models");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], mixdog_acp::image::IMAGE_MODEL_ID);

    // 1. Plain image generation.
    let generated = within(
        "acp image generate",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "a sunset over mountains".into(),
                aspect_ratio: Some("16:9".into()),
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect("generate succeeds");
    assert_eq!(generated.mime, "image/jpeg");
    assert!(!generated.bytes.is_empty());
    assert_eq!(generated.revised_prompt.as_deref(), Some("refined sunset over mountains"));
    assert_eq!(generated.usage, Some(json!({ "inputTokens": 120, "cachedTokens": 40, "outputTokens": 35, "images": 1 })));
    // Generated image file and session brain folder in agent home must be removed after bytes are extracted.
    let agent_folder = home_of(world.dir.path(), "antigravity").join("antigravity-acp");
    #[allow(clippy::disallowed_methods, reason = "test checks brain cleanup")]
    let remaining_brain: usize = std::fs::read_dir(agent_folder.join("brain")).map(|d| d.count()).unwrap_or(0);
    assert_eq!(remaining_brain, 0, "generated image brain folder must be removed on success");
    assert!(exists(&agent_folder.join("settings.json")) && exists(&agent_folder.join("acp_token.json")), "sign-in files must stay intact");

    // The shared server retires on stdin EOF once the non-closing image session ends.
    world.logs("eof").await;
    let log = world.log();
    let session_line = log.iter().find(|l| l.starts_with("image-session ")).expect("image-session logged");
    assert!(!session_line.contains("generate_image"), "generate_image must be enabled in image-only session: {session_line}");
    assert!(session_line.contains("search_web") && session_line.contains("run_command"), "other tools stay disabled: {session_line}");
    assert!(session_line.contains("mcp=0") && session_line.contains("fs_read=false"), "no MCP or fs.readTextFile: {session_line}");

    // 2. Edit with a staged reference image.
    let edited = within(
        "acp image edit",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "add dramatic storm clouds".into(),
                aspect_ratio: Some("16:9".into()),
                references: vec![mixdog_acp::image::AcpImageReference {
                    bytes: b"\x89PNG\r\n\x1a\n12345678".to_vec(),
                    mime: "image/png".into(),
                    name: "source.png".into(),
                }],
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect("edit succeeds");
    assert_eq!(edited.mime, "image/jpeg");
    assert!(!edited.bytes.is_empty());

    let log_after_edit = world.log();
    assert!(log_after_edit.iter().any(|l| l == "image-ref-bytes=16"), "fake agent read exact staged reference bytes: {log_after_edit:?}");
    // Sandbox folder must be cleaned up after completion.
    let sandbox_root = world.dir.path().join("acp-agents").join("image-sandbox");
    #[allow(clippy::disallowed_methods, reason = "test checks sandbox cleanup")]
    let remaining: usize = std::fs::read_dir(&sandbox_root).map(|d| d.count()).unwrap_or(0);
    assert_eq!(remaining, 0, "image sandbox directories must be cleaned up");

    // 3. Ordinary Antigravity chat session still keeps generate_image disabled.
    let surface = Surface::default();
    let end = world.ask(&surface, "meta", Turns::default()).await;
    let text = completed_text(&end);
    assert!(text.contains("generate_image"), "ordinary Antigravity session must keep generate_image disabled: {text}");
}

#[tokio::test]
async fn acp_image_refuses_disallowed_tools_and_out_of_sandbox_image_paths() {
    let world = World::official(&[]);
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    let bad_path = within(
        "acp image bad path",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_BAD_PATH".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect_err("out-of-sandbox ImagePaths must be refused");
    assert_eq!(bad_path.kind, mixdog_acp::image::AcpImageErrorKind::Refusal);

    let other_tool = within(
        "acp image other tool",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_OTHER_TOOL".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect_err("non-generate_image tool must be refused");
    assert_eq!(other_tool.kind, mixdog_acp::image::AcpImageErrorKind::Refusal);

    let denied_count = world.log().iter().filter(|l| l.as_str() == "image-perm=denied").count();
    assert_eq!(denied_count, 2, "both disallowed calls must be denied at permission gate");
}
