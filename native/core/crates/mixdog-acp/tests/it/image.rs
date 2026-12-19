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

    // Wait briefly for SharedServer retirement on stdin EOF after the non-closing image session ends.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !world.log().iter().any(|l| l == "eof") {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let log = world.log();
    let session_line = log.iter().find(|l| l.starts_with("image-session ")).expect("image-session logged");
    assert!(!session_line.contains("generate_image"), "generate_image must be enabled in image-only session: {session_line}");
    assert!(session_line.contains("search_web") && session_line.contains("run_command"), "other tools stay disabled: {session_line}");
    assert!(session_line.contains("mcp=0") && session_line.contains("fs_read=false"), "no MCP or fs.readTextFile: {session_line}");
    assert!(log.iter().any(|l| l == "eof"), "image-only session must retire shared server to avoid helper pileup: {log:?}");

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

#[tokio::test]
async fn acp_image_surfaces_tool_failure_policy_refusal_and_auth_error_in_plain_words() {
    let world = World::official(&[]);
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    let tool_fail = within(
        "acp image tool fail",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_TOOL_FAIL".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect_err("tool failure must return error");
    assert_eq!(tool_fail.kind, mixdog_acp::image::AcpImageErrorKind::Failed);
    assert!(tool_fail.message.contains("Could not read input image."), "unexpected tool failure message: {}", tool_fail.message);
    let brain_root = home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("brain");
    #[allow(clippy::disallowed_methods, reason = "test checks brain cleanup on failure")]
    let remaining_after_fail: usize = std::fs::read_dir(&brain_root).map(|d| d.count()).unwrap_or(0);
    assert_eq!(remaining_after_fail, 0, "brain folder must be cleaned up on tool failure");

    let refused = within(
        "acp image policy refusal",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_POLICY_REFUSE".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect_err("policy refusal must return error");
    assert_eq!(refused.kind, mixdog_acp::image::AcpImageErrorKind::Refusal);
    assert!(refused.message.contains("violates content policy"), "unexpected refusal message: {}", refused.message);

    let auth_err = within(
        "acp image auth fail",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_AUTH_FAIL".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect_err("auth error must return sign-in error");
    assert_eq!(auth_err.kind, mixdog_acp::image::AcpImageErrorKind::SignIn);
    assert!(auth_err.message.contains("signed out"), "unexpected auth error message: {}", auth_err.message);
    assert!(!image_gen.authenticated("acp-antigravity").await, "auth error marks agent signed out");
}

#[tokio::test]
async fn acp_image_reads_file_only_output_from_agent_home() {
    let world = World::official(&[]);
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    let reply = within(
        "acp image file-only output",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_FILE_ONLY".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect("file-only output from agent home succeeds");
    assert_eq!(reply.mime, "image/png");
    assert_eq!(reply.bytes, b"\x89PNG\r\n\x1a\nfile-only-bytes");
    let file_only_path = home_of(world.dir.path(), "antigravity").join("brain").join("fake-file-only").join("saved.png");
    assert!(!file_only_path.exists(), "file-only generated image must be deleted after its bytes are read");

    // Cancel after server wrote an in-flight image file in the session brain dir: must clean up the brain dir too.
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let log_dir = world.dir.path().to_path_buf();
    let cancel_task = tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            #[allow(clippy::disallowed_methods, reason = "test polls fake agent log")]
            let text = std::fs::read_to_string(log_dir.join("agent.log")).unwrap_or_default();
            if text.lines().any(|line| line == "image-cancel-wrote") {
                cancel_trigger.cancel();
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    });
    let cancelled = within(
        "acp image cancel after write",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_CANCEL_AFTER_WRITE".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &cancel,
        ),
    )
    .await
    .expect_err("cancelled request returns Cancelled");
    let _ = cancel_task.await;
    assert_eq!(cancelled.kind, mixdog_acp::image::AcpImageErrorKind::Cancelled);
    let brain_root = home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("brain");
    #[allow(clippy::disallowed_methods, reason = "test checks brain cleanup on cancel")]
    let remaining_after_cancel: usize = std::fs::read_dir(&brain_root).map(|d| d.count()).unwrap_or(0);
    assert_eq!(remaining_after_cancel, 0, "brain folder must be cleaned up on cancellation");
}

#[tokio::test]
async fn acp_image_reports_unavailable_causes_without_starting_readiness_check() {
    let world = World::official(&[]);
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    // 1. ACP agents turned off.
    world.enabled.store(false, Ordering::SeqCst);
    assert!(!image_gen.authenticated("acp-antigravity").await);
    assert_eq!(image_gen.unavailable_reason("acp-antigravity").await.as_deref(), Some("ACP agents are turned off in Settings."));
    world.enabled.store(true, Ordering::SeqCst);

    // 2. Installed build too old: its build folder holds the helpers, as an install of it leaves them.
    let builds = world.dir.path().join("acp-agents").join("bin").join("antigravity");
    let installed_json = builds.join("installed.json");
    #[allow(clippy::disallowed_methods, reason = "test rewrites installed.json")]
    let orig_installed = std::fs::read_to_string(&installed_json).expect("installed.json");
    let mut parsed: Value = serde_json::from_str(&orig_installed).expect("valid json");
    parsed["version"] = json!("1.0.0");
    let Distribution::Registry { helpers, .. } = &world.preset.distribution else { panic!("the official server is a registry agent") };
    #[allow(clippy::disallowed_methods, reason = "test installs an old build")]
    {
        std::fs::create_dir_all(builds.join("1.0.0")).expect("the old build");
        for helper in helpers {
            std::fs::write(builds.join("1.0.0").join(helper), "").expect("the old build's helper");
        }
        std::fs::write(&installed_json, parsed.to_string()).expect("write old version");
    }
    assert!(!image_gen.authenticated("acp-antigravity").await);
    let too_old = image_gen.unavailable_reason("acp-antigravity").await.expect("too-old reason");
    assert!(too_old.contains("too old"), "expected too-old reason, got: {too_old}");

    // 3. Not installed.
    #[allow(clippy::disallowed_methods, reason = "test removes installed.json")]
    std::fs::remove_file(&installed_json).expect("remove installed.json");
    assert!(!image_gen.authenticated("acp-antigravity").await);
    let missing = image_gen.unavailable_reason("acp-antigravity").await.expect("not-installed reason");
    assert!(missing.contains("not installed"), "expected not-installed reason, got: {missing}");

    // 4. Installed and current, but signed out: unavailable_reason is None so sign-in prompt applies.
    #[allow(clippy::disallowed_methods, reason = "test restores installed.json")]
    std::fs::write(&installed_json, orig_installed).expect("restore installed.json");
    let token_file = home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("acp_token.json");
    #[allow(clippy::disallowed_methods, reason = "test removes token")]
    std::fs::remove_file(&token_file).expect("remove token");
    assert!(!image_gen.authenticated("acp-antigravity").await);
    assert_eq!(image_gen.unavailable_reason("acp-antigravity").await, None);

    // None of the above checks may spawn a server or start a readiness check.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(world.log().is_empty(), "authenticated/unavailable_reason must never spawn a check: {:?}", world.log());
}
