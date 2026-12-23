//! The media lanes: what each provider's catalog projects to, what a lane's view and a resolved request say, whose credentials
//! a run uses, whether a lane is signed in, and how its catalog is fetched and kept.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_services::media::accounts::{
    ACCOUNT_PROVIDERS, AccountProbe, AccountScope, ScopedLaneSources, SelectedAccounts, StudioAccounts, media_lane_account_provider, provider_account_path,
};
use mixdog_services::media::catalog::{CatalogFailure, catalog_diagnostic, catalog_http_code, catalog_message, project_media_models};
use mixdog_services::media::catalog_fetch::{
    Auth, CatalogHttp, FetchError, FileCatalogCache, HttpFailure, HttpReply, fetch_media_model_rows, media_catalog_timeout,
};
use mixdog_services::media::lanes::{CatalogRows, LaneSources, MediaLanes, lane_at_once, lane_auth, lane_auth_provider};
use mixdog_services::media::loader::CatalogCache;
use mixdog_services::media::probe::{AccountedProbe, AgentKeys, AgentSettings, FileAccountProbe, ProbeParts, ProviderAuth};
use mixdog_services::media::tool::PinnedAccounts;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn ids(models: &[mixdog_services::media::catalog::Model]) -> Vec<&str> {
    models.iter().map(|m| m.id.as_str()).collect()
}

// ---- projecting a provider's catalog ----

#[test]
fn grok_rows_keep_the_imagine_models_of_both_kinds_newest_first_and_skip_the_rest() {
    let rows = [
        json!({"id": "grok-imagine-image"}),
        json!({"id": "grok-imagine-image-pro", "created": 5}),
        json!({"id": "grok-imagine-image"}),
        json!({"id": "grok-imagine-video"}),
        json!({"id": "grok-imagine-video-1.5"}),
        json!({"id": "grok-imagine-image-old", "deprecated": true}),
        json!({"id": "grok-2"}),
        json!({"id": ""}),
    ];
    let projected = project_media_models("xai", &rows);
    assert_eq!(ids(&projected.image), ["grok-imagine-image-pro", "grok-imagine-image"], "the newer first, a repeated id once");
    assert_eq!(ids(&projected.video), ["grok-imagine-video-1.5", "grok-imagine-video"], "the newer first; both make a clip from a prompt alone");
    assert_eq!(projected.image[1].label, "Grok Imagine Image");
    assert_eq!(project_media_models("grok-oauth", &rows), projected, "both Grok lanes read the same rows alike");
}

#[test]
fn each_grok_model_publishes_what_it_renders_and_how_many_pictures_it_takes() {
    let rows = ["grok-imagine-image", "grok-imagine-image-2.0", "grok-imagine-video", "grok-imagine-video-1.5", "grok-imagine-video-1.5-lite"]
        .map(|id| json!({"id": id}));
    let projected = project_media_models("grok-oauth", &rows);
    let control = |models: &[mixdog_services::media::catalog::Model], id: &str, key: &str| models.iter().find(|m| m.id == id).unwrap().controls[key].clone();
    assert_eq!(control(&projected.image, "grok-imagine-image-2.0", "quality"), json!(["auto", "low", "medium"]));
    assert_eq!(control(&projected.image, "grok-imagine-image", "quality"), Value::Null, "only Image 2.0 pins a quality");
    assert_eq!(control(&projected.video, "grok-imagine-video", "resolution"), json!(["480p", "720p"]));
    assert_eq!(control(&projected.video, "grok-imagine-video-1.5", "resolution"), json!(["480p", "720p", "1080p"]));
    assert_eq!(control(&projected.video, "grok-imagine-video-1.5", "maxReferences"), json!(14));
    assert_eq!(control(&projected.video, "grok-imagine-video-1.5", "referenceModes"), json!(["first_last_frame", "references"]));
    assert_eq!(control(&projected.video, "grok-imagine-video-1.5-lite", "maxReferences"), json!(1), "Lite takes a first frame only");
    assert_eq!(control(&projected.video, "grok-imagine-video-1.5-lite", "referenceModes"), json!(["first_last_frame"]));
    assert_eq!(control(&projected.video, "grok-imagine-video", "referenceModes"), json!(["first_last_frame", "references"]));
    assert_eq!(control(&projected.video, "grok-imagine-video", "maxFrames"), json!(1), "the original pins a first frame only");
}

#[test]
fn google_rows_need_their_methods_and_put_stable_models_before_previews() {
    let rows = [
        json!({"name": "models/gemini-3.1-flash-image-preview", "supportedGenerationMethods": ["generateContent"]}),
        json!({"name": "models/gemini-2.5-flash-image", "supportedGenerationMethods": ["generateContent"]}),
        json!({"name": "models/gemini-2.0-flash-image", "supportedGenerationMethods": ["embedContent"]}),
        json!({"name": "models/veo-3.1-generate-preview", "supportedGenerationMethods": ["predictLongRunning"]}),
        json!({"name": "models/veo-3.0-generate-001", "supportedGenerationMethods": ["countTokens"]}),
        json!({"name": "models/veo-2.0-generate-001", "supportedGenerationMethods": ["predictLongRunning"]}),
        json!({"name": "models/gemini-omni-flash"}),
        json!({"name": "models/gemini-2.5-pro"}),
        json!({"name": "models/gemini-nano-banana-2.1", "supportedGenerationMethods": ["generateContent"]}),
    ];
    let projected = project_media_models("gemini", &rows);
    assert_eq!(ids(&projected.image), ["gemini-2.5-flash-image", "gemini-nano-banana-2.1", "gemini-3.1-flash-image-preview"]);
    assert_eq!(ids(&projected.video), ["gemini-omni-flash", "veo-3.1-generate-preview"]);
    let image = |id: &str| projected.image.iter().find(|m| m.id == id).unwrap();
    assert_eq!(image("gemini-2.5-flash-image").label, "Nano Banana · Gemini 2.5 Flash Image");
    assert_eq!(image("gemini-3.1-flash-image-preview").label, "Nano Banana 2 · Gemini 3.1 Flash Image (Preview)");
    assert_eq!(image("gemini-nano-banana-2.1").label, "Nano Banana 2.1");
    let omni = &projected.video[0].controls;
    assert_eq!(omni["resolution"], json!(["720p", "1080p", "4k", "360p"]), "Omni renders 720p unless asked");
    assert_eq!((omni["durationRange"].clone(), omni["maxReferences"].clone()), (json!([3, 15]), json!(6)));
    assert_eq!(omni["maxFrames"], 2, "a first and a last frame");
    let flash = &image("gemini-3.1-flash-image-preview").controls;
    assert_eq!(flash["resolution"], json!(["auto", "512", "1K", "2K", "4K"]), "Auto, the model's own size, comes before 512 to 4K");
    assert!(flash["aspectRatio"].as_array().unwrap().contains(&json!("8:1")));
    assert_eq!((flash["maxReferences"].clone(), flash["thinking"].clone()), (json!(14), json!(["auto", "minimal", "high"])));
    let banana = &image("gemini-nano-banana-2.1").controls;
    assert_eq!((banana["resolution"].clone(), banana["thinking"].clone()), (json!(["auto", "1K", "2K", "4K"]), json!(["auto", "minimal", "medium", "high"])));
    let antigravity = project_media_models("antigravity-oauth", &rows);
    assert_eq!(ids(&antigravity.image), ids(&projected.image));
    assert!(antigravity.image.iter().all(|m| m.controls.get("thinking").is_none()), "the gateway is not asked to think");
    assert!(antigravity.video.is_empty(), "the gateway lists image models only");
}

#[test]
fn new_generations_of_each_google_family_are_listed_with_what_their_line_takes() {
    let rows = [
        json!({"name": "models/gemini-4.0-flash-image", "supportedGenerationMethods": ["generateContent"]}),
        json!({"name": "models/gemini-3-pro-image", "supportedGenerationMethods": ["generateContent"]}),
        json!({"name": "models/gemini-omni-2.0-pro"}),
        json!({"name": "models/veo-4.0-generate-001", "supportedGenerationMethods": ["predictLongRunning"]}),
        json!({"name": "models/gemini-3.8-flash-tts", "supportedGenerationMethods": ["generateContent"]}),
        json!({"name": "models/lyria-3.5-clip", "supportedGenerationMethods": ["generateContent"]}),
        json!({"name": "models/lyria-3-clip", "supportedGenerationMethods": ["generateContent"]}),
        json!({"name": "models/gemini-3.8-flash", "supportedGenerationMethods": ["generateContent"]}),
    ];
    let projected = project_media_models("gemini", &rows);
    let controls = |models: &[mixdog_services::media::catalog::Model], id: &str| models.iter().find(|m| m.id == id).unwrap().controls.clone();
    let flash = controls(&projected.image, "gemini-4.0-flash-image");
    assert_eq!((flash["maxReferences"].clone(), flash["search"].clone()), (json!(14), json!(["off", "web", "image"])), "a newer Flash takes what 3.1 takes");
    assert_eq!(controls(&projected.image, "gemini-3-pro-image")["search"], json!(["off", "web"]), "Pro grounds in the web, not its pictures");
    assert_eq!(ids(&projected.video), ["gemini-omni-2.0-pro", "veo-4.0-generate-001"]);
    assert_eq!(controls(&projected.video, "gemini-omni-2.0-pro")["videoOperations"], json!(["edit", "extend"]));
    assert_eq!(ids(&projected.audio), ["gemini-3.8-flash-tts", "lyria-3.5-clip", "lyria-3-clip"]);
    let speech = controls(&projected.audio, "gemini-3.8-flash-tts");
    assert_eq!((speech["voices"].as_array().map(Vec::len), speech["voices"][0].clone()), (Some(30), json!({"id": "Zephyr", "label": "Zephyr · Bright"})));
    assert_eq!(controls(&projected.audio, "lyria-3.5-clip")["maxReferences"], 10, "Lyria 3.5 also composes from pictures");
    assert_eq!(controls(&projected.audio, "lyria-3-clip")["maxReferences"], 10, "Lyria 3 also composes from pictures");
    assert!(project_media_models("antigravity-oauth", &rows).audio.is_empty(), "the gateway lists image models only");
}

#[test]
fn grok_speaks_in_the_accounts_voices_and_its_newer_video_lends_them_to_its_people() {
    let voices = json!([{"voice_id": "eve", "name": "Eve"}, {"voice_id": "rex"}]);
    let rows = [json!({"id": "grok-imagine-video"}), json!({"id": "grok-imagine-video-1.5"}), json!({"id": "grok-tts", "voices": voices})];
    let projected = project_media_models("xai", &rows);
    assert_eq!((projected.audio[0].id.as_str(), projected.audio[0].label.as_str()), ("grok-tts", "Grok Speech"));
    let listed = json!([{"id": "eve", "label": "Eve"}, {"id": "rex", "label": "rex"}]);
    assert_eq!(projected.audio[0].controls, json!({"voices": listed, "maxReferences": 0}));
    let video = |id: &str| projected.video.iter().find(|m| m.id == id).unwrap().controls.clone();
    assert_eq!((video("grok-imagine-video-1.5")["voices"].clone(), video("grok-imagine-video-1.5")["maxVoices"].clone()), (listed, json!(3)));
    assert_eq!(video("grok-imagine-video-1.5")["maxFrames"], 6, "a first, four keyframes and a last");
    let original = video("grok-imagine-video");
    assert_eq!((original["videoOperations"].clone(), original["extendRange"].clone()), (json!(["edit", "extend"]), json!([2, 10])));
    assert!(project_media_models("xai", &rows[..2]).audio.is_empty(), "no voices listed, no speech");
}

#[test]
fn the_chatgpt_account_exposes_its_image_engines_routed_through_a_listed_model() {
    let rows = [json!({"id": "gpt-4o"}), json!({"id": "gpt-5-codex"}), json!({"id": "gpt-5.1"}), json!({"id": "custom-x", "supportsImageGeneration": true})];
    let projected = project_media_models("openai-oauth", &rows);
    assert_eq!(ids(&projected.image), ["gpt-image-2", "gpt-image-2.6-sunburst", "gpt-image-2.6-flare", "gpt-image-2.5-sunburst", "gpt-image-2.5-flare"]);
    let engine = &projected.image[0];
    assert_eq!((engine.id.as_str(), engine.label.as_str()), ("gpt-image-2", "GPT Image 2"));
    assert!(
        projected.image.iter().all(|e| e.request_model.as_deref().is_some_and(|m| m == "gpt-5.1" || m == "custom-x")),
        "every engine runs under one orchestrator"
    );
    assert_eq!(engine.controls["background"], json!(["auto", "transparent", "opaque"]));
    assert_eq!(engine.controls["quality"], json!(["auto", "low", "medium", "high"]));
    assert!(projected.image.iter().all(|e| e.controls.get("maxCount").is_none()), "the ChatGPT subscription backend draws one image per call");
    let newest = &projected.image[1].controls;
    assert_eq!((newest["format"].clone(), newest["frameRange"].clone()), (json!(["png", "jpeg", "webp", "gif"]), json!([2, 16])));
    assert_eq!(newest["background"], Value::Null, "2.6 draws no transparent background");
    assert_eq!(projected.image[3].controls["quality"], json!(["auto", "low", "medium", "high", "xhigh", "max"]));
    assert!(
        project_media_models("openai-oauth", &[json!({"id": "gpt-4o"}), json!({"id": "gpt-5-chat"})]).image.is_empty(),
        "no usable orchestrator, no engine"
    );
}

#[test]
fn an_openai_key_offers_every_gpt_image_engine_it_lists_with_the_engines_settings() {
    let rows = [
        json!({"id": "gpt-image-2", "created": 1}),
        json!({"id": "gpt-image-2.6-flare", "created": 3}),
        json!({"id": "gpt-5.5", "created": 4}),
        json!({"id": "dall-e-3", "created": 2}),
        json!({"id": "gpt-image-3", "created": 5}),
    ];
    let projected = project_media_models("openai", &rows);
    assert_eq!(ids(&projected.image), ["gpt-image-3", "gpt-image-2.6-flare", "gpt-image-2"], "newest first; chat and DALL·E models draw nothing here");
    let newest = &projected.image[0];
    assert_eq!(
        (newest.label.as_str(), newest.controls["maxReferences"].clone(), newest.controls["maxCount"].clone()),
        ("gpt-image-3", json!(16), json!(10)),
        "an engine the key lists before any update"
    );
    let flare = &projected.image[1];
    assert_eq!((flare.label.as_str(), flare.description.as_deref()), ("GPT Image 2.6 Flare", Some("The fast GPT Image 2.6; draws animated GIFs.")));
    assert_eq!((flare.controls["format"].clone(), flare.controls["maxReferences"].clone()), (json!(["png", "jpeg", "webp", "gif"]), json!(16)));
    assert_eq!(projected.image[2].controls["background"], json!(["auto", "transparent", "opaque"]));
    assert!(projected.image.iter().all(|engine| engine.request_model.is_none()), "a key draws with the engine itself");
    assert!(projected.video.is_empty() && projected.audio.is_empty());
}

#[tokio::test]
async fn openai_oauth_never_offers_multiple_images_while_openai_api_key_keeps_max_count() {
    let sources = Arc::new(Sources::default());
    sources.sign_in("openai-oauth", rows(json!([{"id": "gpt-5.1"}])));
    sources.sign_in("openai", rows(json!([{"id": "gpt-image-2"}])));
    let views = MediaLanes::new(sources).list(None).await;

    let chatgpt = view_of(&views, "openai-oauth");
    assert!(chatgpt["image"]["controls"].get("maxCount").is_none(), "openai-oauth lane must not offer count > 1");
    let chatgpt_models = chatgpt["image"]["models"].as_array().unwrap();
    assert!(!chatgpt_models.is_empty());
    assert!(chatgpt_models.iter().all(|m| m["controls"].get("maxCount").is_none()), "no openai-oauth engine may offer maxCount");

    let api = view_of(&views, "openai");
    assert_eq!(api["image"]["controls"]["maxCount"], json!(10));
    assert_eq!(api["image"]["models"][0]["controls"]["maxCount"], json!(10));
}

#[test]
fn a_gateway_model_publishes_its_own_enums_and_reference_limit() {
    let rows = [
        json!({"id": "vendor/img", "architecture": {"output_modalities": ["image"], "input_modalities": ["text", "image"]}, "supported_parameters": {"aspect_ratio": {"type": "enum", "values": ["1:1", " 16:9", "1:1"]}, "quality": {"type": "range"}}}),
        json!({"id": "vendor/ranged", "architecture": {"output_modalities": ["image"]}, "supported_parameters": {"input_references": {"type": "range", "max": 40}}}),
        json!({"id": "vendor/text", "architecture": {"output_modalities": ["text"]}}),
        json!({"id": "vendor/off", "architecture": {"output_modalities": ["image"]}, "capabilities": {"image_generation": false}}),
    ];
    let projected = project_media_models("openrouter", &rows);
    assert_eq!(projected.image.len(), 2);
    let by_id = |id: &str| projected.image.iter().find(|m| m.id == id).unwrap();
    assert_eq!(by_id("vendor/img").controls, json!({"aspectRatio": ["1:1", "16:9"], "maxReferences": 16}));
    assert_eq!(by_id("vendor/ranged").controls, json!({"maxReferences": 16}), "a limit above sixteen is sixteen");
    assert!(projected.video.is_empty());
    assert_eq!(project_media_models("nano-gpt", &rows[..1]).image.len(), 1);
}

#[tokio::test]
async fn a_gateway_model_is_listed_under_the_maker_its_listing_names() {
    let image = |row: Value| {
        let mut row = row;
        row["architecture"] = json!({"output_modalities": ["image"]});
        row
    };
    let sources = Arc::new(Sources::default());
    sources.sign_in(
        "openrouter",
        rows(json!([
            image(json!({"id": "bytedance-seed/seedream-5-5", "name": "ByteDance Seed: Seedream 5.5"})),
            image(json!({"id": "vendor/plain", "name": "Plain"})),
        ])),
    );
    let views = MediaLanes::new(sources).list(None).await;
    let models = view_of(&views, "openrouter")["image"]["models"].as_array().unwrap().clone();
    let brand = |id: &str| models.iter().find(|m| m["id"] == id).unwrap()["brand"].clone();
    assert_eq!((brand("bytedance-seed/seedream-5-5"), brand("vendor/plain")), (json!("ByteDance Seed"), Value::Null));
    let nano_gpt = project_media_models("nano-gpt", &[image(json!({"id": "kling-image-v4", "name": "Kling Image V4", "owned_by": "kling"}))]);
    assert_eq!(nano_gpt.image[0].brand.as_deref(), Some("kling"));
    let grok = project_media_models("xai", &[json!({"id": "grok-imagine-image", "owned_by": "xai"})]);
    assert_eq!(grok.image[0].brand, None, "a lane of one maker's models names none");
}

/// A gateway video model offers what its own listing names, Auto first where the setting is the model's to
/// leave; a model that needs a source clip, a voice or any field Studio does not fill is not offered.
#[test]
fn a_gateway_video_model_publishes_what_its_listing_names() {
    let video = |row: Value| {
        let mut row = row;
        row["studioKind"] = json!("video");
        row
    };
    let openrouter = [
        video(json!({
            "id": "google/veo-3.1", "supported_durations": [4, 6, 8], "supported_resolutions": ["720p", "1080p", "4K"],
            "supported_aspect_ratios": ["16:9", "9:16"], "supported_frame_images": ["first_frame", "last_frame"], "generate_audio": true
        })),
        video(json!({"id": "bytedance/seedance", "supported_durations": [-1, 4, 5, 6, 7], "supported_frame_images": ["first_frame"], "generate_audio": false})),
        video(json!({"id": "vendor/video-edit", "supported_durations": null, "supported_resolutions": ["720p"]})),
        json!({"id": "vendor/img", "architecture": {"output_modalities": ["image"]}}),
    ];
    let projected = project_media_models("openrouter", &openrouter);
    assert_eq!(ids(&projected.image), ["vendor/img"]);
    assert_eq!(ids(&projected.video).len(), 2, "an edit takes its length from a source clip");
    let by_id = |id: &str| projected.video.iter().find(|m| m.id == id).unwrap().controls.clone();
    assert_eq!(
        by_id("google/veo-3.1"),
        json!({
            "aspectRatio": ["auto", "16:9", "9:16"], "resolution": ["auto", "720p", "1080p", "4K"], "durations": [4, 6, 8],
            "maxReferences": 2, "referenceModes": ["first_last_frame"], "maxFrames": 2, "audio": ["on", "off"]
        })
    );
    assert_eq!(
        by_id("bytedance/seedance"),
        json!({"durationRange": [4, 7], "maxReferences": 1, "referenceModes": ["first_last_frame"], "maxFrames": 1, "audio": ["off", "on"]})
    );

    let nano_gpt = [
        video(json!({
            "id": "veo3", "capabilities": {"text_to_video": true, "image_to_video": true},
            "supported_parameters": {"parameters": {
                "aspect_ratio": {"type": "select", "options": [{"value": ""}, {"value": "16:9"}, {"value": "9:16"}]},
                "resolution": {"type": "select", "required": true, "options": [{"value": "720p"}, {"value": "1080p"}]},
                "duration": {"type": "select", "options": [{"value": "5"}, {"value": "10"}, {"value": "auto"}]},
                "generateAudio": {"type": "switch", "default": true},
                "prompt": {"type": "string", "required": true}
            }}
        })),
        video(json!({
            "id": "wan-i2v", "capabilities": {"text_to_video": false, "image_to_video": true},
            "supported_parameters": {"parameters": {"duration": {"type": "number", "min": 2, "max": 30, "step": 1}}}
        })),
        video(
            json!({"id": "upscaler", "capabilities": {"video_to_video": true, "text_to_video": true}, "supported_parameters": {"parameters": {"videoUrl": {"required": true}}}}),
        ),
        video(json!({"id": "nothing", "capabilities": {"video_to_video": true}})),
    ];
    let projected = project_media_models("nano-gpt", &nano_gpt);
    let by_id = |id: &str| projected.video.iter().find(|m| m.id == id).map(|m| m.controls.clone());
    assert_eq!(
        by_id("veo3"),
        Some(json!({
            "aspectRatio": ["auto", "16:9", "9:16"], "resolution": ["720p", "1080p"], "durations": [5, 10], "maxReferences": 1,
            "referenceModes": ["first_last_frame"], "maxFrames": 1, "audio": ["on", "off"]
        })),
        "a required setting has no Auto"
    );
    assert_eq!(
        by_id("wan-i2v"),
        Some(json!({"durationRange": [2, 30], "maxReferences": 1, "referenceModes": ["first_last_frame"], "maxFrames": 1, "minReferences": 1})),
        "it starts from a picture"
    );
    assert_eq!(projected.video.len(), 2);
}

#[test]
fn a_catalog_failure_is_told_by_a_safe_code_and_a_fixed_sentence() {
    for (status, body, code) in [
        (401, "", "MEDIA_AUTH_REJECTED"),
        (403, "", "MEDIA_ACCESS_DENIED"),
        (429, "", "MEDIA_RATE_LIMITED"),
        (408, "", "MEDIA_CATALOG_TIMEOUT"),
        (504, "", "MEDIA_CATALOG_TIMEOUT"),
        (500, "", "MEDIA_CATALOG_UNAVAILABLE"),
        (500, "Insufficient_Quota for this key", "MEDIA_BILLING_BLOCKED"),
        (401, "your credit balance is too low", "MEDIA_BILLING_BLOCKED"),
    ] {
        assert_eq!(catalog_http_code(status, body), code, "{status} {body}");
        assert!(catalog_message(code).is_some_and(|m| !m.is_empty()));
    }
    assert_eq!(catalog_message("MEDIA_BILLING_BLOCKED"), Some("API credits exhausted or spending limit reached. Check provider billing."));
    assert_eq!(catalog_message("OTHER"), None);
    assert_eq!(catalog_diagnostic(&CatalogFailure { code: Some("MEDIA_RATE_LIMITED".into()), timed_out: false, message: None }).0, "MEDIA_RATE_LIMITED");
    assert_eq!(catalog_diagnostic(&CatalogFailure { code: None, timed_out: true, message: None }).0, "MEDIA_CATALOG_TIMEOUT");
    assert_eq!(
        catalog_diagnostic(&CatalogFailure { code: Some("SECRET_DETAIL".into()), timed_out: false, message: None }).0,
        "MEDIA_CATALOG_UNAVAILABLE",
        "an unknown code is never passed on"
    );
}

// ---- the lanes' views and resolved requests ----

#[derive(Default)]
struct Sources {
    signed_in: Mutex<HashSet<String>>,
    unavailable: Mutex<HashMap<String, String>>,
    models: Mutex<HashMap<String, Result<CatalogRows, CatalogFailure>>>,
    asked: AtomicUsize,
}

impl Sources {
    fn sign_in(&self, lane: &str, models: Result<CatalogRows, CatalogFailure>) {
        self.signed_in.lock().unwrap().insert(lane.to_owned());
        self.models.lock().unwrap().insert(lane.to_owned(), models);
    }

    fn set_unavailable(&self, lane: &str, reason: &str) {
        self.unavailable.lock().unwrap().insert(lane.to_owned(), reason.to_owned());
    }
}

#[async_trait]
impl LaneSources for Sources {
    async fn authenticated(&self, lane: &str) -> bool {
        self.signed_in.lock().unwrap().contains(lane)
    }
    async fn unavailable_reason(&self, lane: &str) -> Option<String> {
        self.unavailable.lock().unwrap().get(lane).cloned()
    }
    async fn models(&self, lane: &str) -> Result<CatalogRows, CatalogFailure> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.models.lock().unwrap().get(lane).cloned().unwrap_or_else(|| Ok(CatalogRows::default()))
    }
}

fn rows(list: Value) -> Result<CatalogRows, CatalogFailure> {
    Ok(CatalogRows { rows: list.as_array().unwrap().clone(), warning: None })
}

fn view_of<'a>(views: &'a [Value], id: &str) -> &'a Value {
    views.iter().find(|v| v["id"] == id).unwrap_or_else(|| panic!("no view of {id}"))
}

#[tokio::test]
async fn a_lane_that_is_signed_out_lists_its_kinds_and_loads_nothing() {
    let sources = Arc::new(Sources::default());
    let views = MediaLanes::new(sources.clone()).list(None).await;
    assert_eq!(views.len(), 10);
    let dreamina = view_of(&views, "dreamina");
    assert_eq!(
        (dreamina["authType"].clone(), dreamina["supportedKinds"].clone(), dreamina["authenticated"].clone()),
        (json!("connector"), json!(["image", "video", "audio"]), json!(false))
    );
    let grok = view_of(&views, "xai");
    assert_eq!(
        (grok["authenticated"].clone(), grok["supportedKinds"].clone(), grok["kinds"].clone()),
        (json!(false), json!(["image", "video", "audio"]), json!([]))
    );
    assert_eq!(view_of(&views, "openrouter")["supportedKinds"], json!(["image", "video"]));
    let openai = view_of(&views, "openai");
    assert_eq!((openai["authType"].clone(), openai["supportedKinds"].clone()), (json!("api-key"), json!(["image"])));
    let acp = view_of(&views, "acp-antigravity");
    assert_eq!((acp["authType"].clone(), acp["supportedKinds"].clone(), acp["authenticated"].clone()), (json!("acp"), json!(["image"]), json!(false)));
    assert_eq!(sources.asked.load(Ordering::SeqCst), 0, "no catalog is asked for a signed-out lane");
}

#[tokio::test]
async fn a_signed_in_lane_publishes_each_models_controls_over_the_lanes_own() {
    let sources = Arc::new(Sources::default());
    sources.sign_in(
        "xai",
        Ok(CatalogRows {
            rows: vec![json!({"id": "grok-imagine-image"}), json!({"id": "grok-imagine-video"})],
            warning: Some("served from the last catalog".into()),
        }),
    );
    let views = MediaLanes::new(sources).list(None).await;
    let grok = view_of(&views, "xai");
    assert_eq!(grok["kinds"], json!(["image", "video"]));
    assert_eq!(grok["catalogWarning"], "served from the last catalog");
    assert_eq!(grok["image"]["defaultModel"], "grok-imagine-image");
    assert_eq!(grok["image"]["controls"]["resolution"], json!(["1k", "2k"]));
    assert_eq!(grok["video"]["models"][0]["controls"]["resolution"], json!(["480p", "720p"]), "the model's own list replaces the lane's");
    assert_eq!(grok["video"]["models"][0]["controls"]["durationRange"], json!([1, 15]), "and the lane's other controls stay");
}

#[tokio::test]
async fn a_catalog_that_failed_is_reported_without_the_providers_words_and_a_blocked_bill_hides_the_lane() {
    let sources = Arc::new(Sources::default());
    sources.sign_in("xai", Err(CatalogFailure { code: Some("MEDIA_AUTH_REJECTED".into()), timed_out: false, message: None }));
    sources.sign_in("openai-oauth", Err(CatalogFailure { code: None, timed_out: true, message: None }));
    sources.sign_in("gemini", Err(CatalogFailure { code: Some("MEDIA_BILLING_BLOCKED".into()), timed_out: false, message: None }));
    let views = MediaLanes::new(sources).list(None).await;
    let grok = view_of(&views, "xai");
    assert_eq!(grok["catalogErrorCode"], "MEDIA_AUTH_REJECTED");
    assert_eq!(grok["catalogError"], "Grok Imagine (API key): Authentication failed. Check the API key or reconnect the account.");
    assert_eq!(
        view_of(&views, "openai-oauth")["catalogError"],
        "OpenAI Images (Account): Model catalog request timed out. Retry after checking the connection."
    );
    assert!(views.iter().all(|v| v["id"] != "gemini"), "an unpaid lane is absent");
    assert_eq!(views.len(), 9);
}

#[tokio::test]
async fn a_request_resolves_to_the_default_or_a_named_model_or_says_why_not() {
    let sources = Arc::new(Sources::default());
    sources.sign_in(
        "xai",
        rows(json!([{"id": "grok-imagine-image", "created": 1}, {"id": "grok-imagine-image-pro", "created": 9}, {"id": "grok-imagine-video"}])),
    );
    sources.sign_in("openrouter", Err(CatalogFailure { code: Some("MEDIA_RATE_LIMITED".into()), timed_out: false, message: None }));
    let lanes = MediaLanes::new(sources);
    let resolved = lanes.resolve(" xai ", "image", "").await.unwrap();
    assert_eq!((resolved.model.as_str(), resolved.kind.as_str()), ("grok-imagine-image-pro", "image"), "the first listed is the default");
    assert_eq!(lanes.resolve("xai", "image", "grok-imagine-image").await.unwrap().model, "grok-imagine-image");
    let cases = [
        (lanes.resolve("xai", "3d", "").await, "unsupported media kind \"3d\"", "MEDIA_KIND_UNSUPPORTED", 400),
        (lanes.resolve("zzz", "image", "").await, "unknown media lane \"zzz\"", "MEDIA_LANE_UNKNOWN", 400),
        (lanes.resolve("openai-oauth", "video", "").await, "openai-oauth does not support video", "MEDIA_KIND_UNSUPPORTED", 400),
        (
            lanes.resolve("gemini", "image", "").await,
            "Google Gemini is not authenticated — sign in from Settings → Providers first",
            "MEDIA_LANE_UNAUTHENTICATED",
            400,
        ),
        (lanes.resolve("xai", "image", "nope").await, "model \"nope\" is not available on xai/image", "MEDIA_MODEL_UNSUPPORTED", 400),
        (lanes.resolve("openrouter", "image", "").await, "OpenRouter (API key): Too many requests. Wait a moment and retry.", "MEDIA_RATE_LIMITED", 503),
    ];
    for (outcome, message, code, status) in cases {
        let error = outcome.unwrap_err();
        assert_eq!((error.message.as_str(), error.code, error.status), (message, code, status));
    }
}

#[test]
fn each_lane_names_how_it_signs_in() {
    assert_eq!(lane_auth("xai"), Some(("api-key", "xai")));
    assert_eq!(lane_auth(" grok-oauth "), Some(("oauth", "grok-oauth")));
    assert_eq!(lane_auth_provider("openrouter"), Some("openrouter"));
    assert_eq!(lane_auth("nope"), None);
}

#[test]
fn each_lane_states_how_many_generations_it_runs_at_once() {
    let numbers = [
        ("grok-oauth", 4),
        ("xai", 8),
        ("openai-oauth", 4),
        ("openai", 8),
        ("gemini", 8),
        ("antigravity-oauth", 4),
        ("openrouter", 4),
        ("nano-gpt", 8),
        ("acp-antigravity", 4),
        ("dreamina", 10),
    ];
    for (lane, at_once) in numbers {
        assert_eq!(lane_at_once(lane), Some(at_once), "{lane}");
    }
    assert_eq!(lane_at_once("nope"), None);
}

// ---- whose credentials a run uses ----

#[test]
fn an_account_lives_under_its_providers_folder_and_the_default_account_has_no_file_of_its_own() {
    let data = Path::new("/data");
    let id = "11111111-2222-3333-4444-555555555555";
    assert_eq!(provider_account_path(data, "grok-oauth", id), Ok(Some(data.join("provider-accounts").join("grok-oauth").join(format!("{id}.json")))));
    assert_eq!(provider_account_path(data, "custom-mine", id).unwrap().is_some(), true);
    assert_eq!(provider_account_path(data, "grok-oauth", "default"), Ok(None));
    assert_eq!(provider_account_path(data, "xai", id), Err("Unknown OAuth provider.".to_owned()));
    assert_eq!(provider_account_path(data, "custom-", id), Err("Unknown OAuth provider.".to_owned()));
    for bad in ["", "../x", "ABCDEF12-2222-3333-4444-555555555555", "11111111-2222-3333-4444-55555555555"] {
        assert_eq!(provider_account_path(data, "grok-oauth", bad), Err("Invalid provider account id.".to_owned()), "{bad}");
    }
    assert_eq!(ACCOUNT_PROVIDERS.len(), 10);
}

#[test]
fn only_the_oauth_lanes_that_pool_accounts_have_an_account_provider() {
    assert_eq!(media_lane_account_provider("grok-oauth"), "grok-oauth");
    assert_eq!(media_lane_account_provider("openai-oauth"), "openai-oauth");
    assert_eq!(media_lane_account_provider("antigravity-oauth"), "antigravity-oauth");
    for single_key in ["xai", "gemini", "openrouter", "nano-gpt", "nope"] {
        assert_eq!(media_lane_account_provider(single_key), "", "{single_key}");
    }
}

struct Selected(HashMap<String, String>);

#[async_trait]
impl SelectedAccounts for Selected {
    async fn selected(&self, provider: &str) -> Option<String> {
        self.0.get(provider).cloned()
    }
}

const ACCOUNT_A: &str = "aaaaaaaa-0000-0000-0000-000000000001";
const ACCOUNT_B: &str = "bbbbbbbb-0000-0000-0000-000000000002";

#[tokio::test]
async fn a_bound_account_outranks_the_selected_one_and_a_nested_binding_replaces_the_outer() {
    let data = Path::new("/data");
    let selected = Selected(HashMap::from([("grok-oauth".to_owned(), ACCOUNT_A.to_owned())]));
    let open = AccountScope::default();
    assert_eq!(open.account_id("grok-oauth", &selected).await, ACCOUNT_A, "the selected account when nothing is bound");
    assert_eq!(open.account_id("openai-oauth", &selected).await, "default");
    assert_eq!(open.account_id("xai", &selected).await, "default", "a provider that pools no accounts");
    let bound = open.with(data, "grok-oauth", ACCOUNT_B).unwrap();
    assert_eq!(bound.account_id("grok-oauth", &selected).await, ACCOUNT_B);
    assert_eq!(bound.auth_path(data, "grok-oauth", &selected).await, Some(data.join("provider-accounts").join("grok-oauth").join(format!("{ACCOUNT_B}.json"))));
    let nested = bound.with(data, "grok-oauth", "default").unwrap();
    assert_eq!(nested.account_id("grok-oauth", &selected).await, "default");
    assert_eq!(nested.auth_path(data, "grok-oauth", &selected).await, None, "the default account's file is where the provider keeps it");
    assert_eq!(open.auth_path(data, "grok-oauth", &selected).await, Some(data.join("provider-accounts").join("grok-oauth").join(format!("{ACCOUNT_A}.json"))));
    assert!(open.with(data, "xai", ACCOUNT_A).is_err() && open.with(data, "grok-oauth", "nope").is_err());
}

#[tokio::test]
async fn a_credential_file_the_host_bound_outranks_the_pool_and_is_what_the_default_account_falls_back_to() {
    let data = Path::new("/data");
    let selected = Selected(HashMap::from([("grok-oauth".to_owned(), ACCOUNT_A.to_owned())]));
    let host = AccountScope::under_host(vec![("grok-oauth".to_owned(), PathBuf::from("/host/grok.json"))]);
    assert_eq!(host.account_id("grok-oauth", &selected).await, "default");
    assert_eq!(host.auth_path(data, "grok-oauth", &selected).await, Some(PathBuf::from("/host/grok.json")));
    let in_scope = host.with(data, "grok-oauth", "default").unwrap();
    assert_eq!(in_scope.auth_path(data, "grok-oauth", &selected).await, Some(PathBuf::from("/host/grok.json")));
    let chosen = host.with(data, "grok-oauth", ACCOUNT_B).unwrap();
    assert_eq!(
        chosen.auth_path(data, "grok-oauth", &selected).await,
        Some(data.join("provider-accounts").join("grok-oauth").join(format!("{ACCOUNT_B}.json")))
    );
}

#[derive(Default)]
struct Probing {
    seen: Mutex<Vec<(String, Option<PathBuf>)>>,
}

#[async_trait]
impl AccountProbe for Probing {
    async fn authenticated(&self, lane: &str, account: Option<&Path>) -> bool {
        self.seen.lock().unwrap().push((lane.to_owned(), account.map(Path::to_owned)));
        lane == "grok-oauth"
    }
    async fn models(&self, lane: &str, account: Option<&Path>) -> Result<CatalogRows, CatalogFailure> {
        self.seen.lock().unwrap().push((format!("models:{lane}"), account.map(Path::to_owned)));
        Ok(CatalogRows { rows: vec![json!({"id": "grok-imagine-image"})], warning: None })
    }
}

#[tokio::test]
async fn the_lanes_of_a_pinned_account_read_that_accounts_credentials() {
    let data = tempfile::tempdir().unwrap();
    let probe = Arc::new(Probing::default());
    let accounts = StudioAccounts { data_dir: data.path().to_owned(), host: Vec::new(), selected: Arc::new(Selected(HashMap::new())), probe: probe.clone() };
    assert_eq!(accounts.provider_of("grok-oauth"), "grok-oauth");
    assert_eq!(accounts.provider_of("xai"), "");
    let lanes = accounts.lanes_as("grok-oauth", ACCOUNT_B).await.unwrap();
    let grok = lanes.iter().find(|l| l["id"] == "grok-oauth").unwrap();
    assert_eq!((grok["authenticated"].clone(), grok["image"]["defaultModel"].clone()), (json!(true), json!("grok-imagine-image")));
    let account_file = data.path().join("provider-accounts").join("grok-oauth").join(format!("{ACCOUNT_B}.json"));
    let seen = probe.seen.lock().unwrap().clone();
    assert!(seen.contains(&("grok-oauth".to_owned(), Some(account_file.clone()))) && seen.contains(&("models:grok-oauth".to_owned(), Some(account_file))));
    assert!(seen.contains(&("xai".to_owned(), None)), "a lane without accounts is probed with no file");
    assert!(accounts.lanes_as("grok-oauth", "bad").await.is_err());
    assert!(accounts.lanes_as("xai", ACCOUNT_A).await.is_err());
    let scoped = ScopedLaneSources {
        data_dir: data.path().to_owned(),
        scope: AccountScope::default(),
        selected: Arc::new(Selected(HashMap::new())),
        probe: probe.clone(),
    };
    assert!(scoped.authenticated("grok-oauth").await && !scoped.authenticated("xai").await);
}

// ---- whether a lane is signed in, and where its catalog comes from ----

struct Keys(HashMap<String, String>);

#[async_trait]
impl AgentKeys for Keys {
    async fn has(&self, provider: &str) -> bool {
        self.0.contains_key(provider)
    }
    async fn get(&self, provider: &str) -> Option<String> {
        self.0.get(provider).cloned()
    }
}

struct Settings {
    providers: Value,
    developer: bool,
}

impl AgentSettings for Settings {
    fn providers(&self) -> Value {
        self.providers.clone()
    }
    fn developer_enabled(&self, _: &str) -> bool {
        self.developer
    }
}

struct Oauth;

#[async_trait]
impl ProviderAuth for Oauth {
    async fn oauth(&self, _: &str, account: Option<&Path>) -> Result<Auth, FetchError> {
        Ok(Auth {
            token: "bearer".into(),
            base_url: "https://oauth.example".into(),
            project_id: Some(format!("project-of-{}", account.map_or("default".to_owned(), |a| a.display().to_string()))),
            account_id: None,
        })
    }
    async fn provider_rows(&self, _: &str, _: &Auth) -> Result<Value, FetchError> {
        Ok(json!([{"id": "gpt-5.1"}]))
    }
}

#[derive(Default)]
struct Net {
    replies: Mutex<Vec<Result<HttpReply, HttpFailure>>>,
    asked: Mutex<Vec<(String, Vec<(String, String)>, Duration)>>,
}

impl Net {
    fn with(replies: Vec<Result<HttpReply, HttpFailure>>) -> Arc<Self> {
        Arc::new(Self { replies: Mutex::new(replies), asked: Mutex::default() })
    }
}

#[async_trait]
impl CatalogHttp for Net {
    async fn get(&self, url: &str, headers: &[(String, String)], timeout: Duration) -> Result<HttpReply, HttpFailure> {
        self.asked.lock().unwrap().push((url.to_owned(), headers.to_vec(), timeout));
        let mut replies = self.replies.lock().unwrap();
        assert!(!replies.is_empty(), "an unexpected request: {url}");
        replies.remove(0)
    }
}

fn ok(body: Value) -> Result<HttpReply, HttpFailure> {
    Ok(HttpReply { status: 200, body: body.to_string() })
}

struct Rig {
    probe: AccountedProbe,
    net: Arc<Net>,
    data: tempfile::TempDir,
}

fn rig(keys: &[(&str, &str)], env: &[(&str, &str)], providers: Value, developer: bool, net: Arc<Net>) -> Rig {
    let data = tempfile::tempdir().unwrap();
    let env: HashMap<String, String> = env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let parts = ProbeParts {
        data_dir: data.path().to_owned(),
        lane: mixdog_rt::testing::tokens().durability_io,
        now: Arc::new(|| 1_800_000_000_000),
        env: Arc::new(move |name| env.get(name).cloned()),
        keys: Arc::new(Keys(keys.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())),
        settings: Arc::new(Settings { providers, developer }),
        provider_auth: Arc::new(Oauth),
        http: net.clone(),
        revision: Arc::new(|| "r1".to_owned()),
        acp_image: None,
        dreamina: None,
    };
    Rig { probe: AccountedProbe(Arc::new(FileAccountProbe::new(parts))), net, data }
}

fn write(path: &Path, doc: Value) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, doc.to_string()).unwrap();
}

fn jwt(exp: i64) -> String {
    use base64::Engine as _;
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json!({"exp": exp}).to_string());
    format!("h.{payload}.s")
}

#[tokio::test]
async fn an_api_key_lane_is_signed_in_when_its_key_is_known_and_never_on_a_remote_client() {
    let net = Net::with(vec![]);
    let with_keys = rig(&[("xai", "k"), ("gemini", "g"), ("openrouter", "o")], &[], json!({}), false, net.clone());
    for lane in ["xai", "gemini", "openrouter"] {
        assert!(with_keys.probe.authenticated(lane, None).await, "{lane}");
    }
    assert!(!with_keys.probe.authenticated("nano-gpt", None).await && !with_keys.probe.authenticated("nope", None).await);
    let remote = rig(&[("xai", "k")], &[("MIXDOG_MODEL_PROXY", "client")], json!({}), false, net);
    assert!(!remote.probe.authenticated("xai", None).await, "a server that proxies models holds none");
}

#[tokio::test]
async fn nano_gpt_is_signed_in_through_an_enabled_custom_endpoint_on_its_own_host_with_a_key() {
    let net = Net::with(vec![]);
    let provider = |extra: Value| {
        let mut base = json!({"type": "custom", "baseURL": "https://api.nano-gpt.com/api/v1", "apiKey": "k"});
        base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json!({"custom-nano": base})
    };
    assert!(rig(&[], &[], provider(json!({})), false, net.clone()).probe.authenticated("nano-gpt", None).await);
    for (extra, why) in [
        (json!({"enabled": false}), "disabled"),
        (json!({"auth": "none"}), "no auth"),
        (json!({"baseURL": "https://evil.example/v1"}), "another host"),
        (json!({"apiKey": ""}), "no key"),
    ] {
        assert!(!rig(&[], &[], provider(extra), false, net.clone()).probe.authenticated("nano-gpt", None).await, "{why}");
    }
    let by_env = rig(&[], &[("NANO_KEY", "x")], provider(json!({"apiKey": "", "apiKeyEnv": "NANO_KEY"})), false, net.clone());
    assert!(by_env.probe.authenticated("nano-gpt", None).await, "the key may come from a variable");
    let by_keychain = rig(&[("custom-nano", "x")], &[], provider(json!({"apiKey": ""})), false, net);
    assert!(by_keychain.probe.authenticated("nano-gpt", None).await, "or from the keychain");
}

#[tokio::test]
async fn an_oauth_lane_is_signed_in_by_a_usable_token_document_in_the_accounts_file() {
    let net = Net::with(vec![]);
    let r = rig(&[], &[], json!({}), false, net);
    let file = r.data.path().join("openai-oauth.json");
    assert!(!r.probe.authenticated("openai-oauth", None).await, "no file");
    write(&file, json!({"access_token": "t", "refresh_token": "r"}));
    assert!(r.probe.authenticated("openai-oauth", None).await, "a refresh token keeps it signed in");
    write(&file, json!({"access_token": "t", "expires_at": 1_800_000_100}));
    assert!(r.probe.authenticated("openai-oauth", None).await, "seconds are read as seconds");
    write(&file, json!({"access_token": "t", "expires_at": 1_799_999_000}));
    assert!(!r.probe.authenticated("openai-oauth", None).await, "an expired token without a refresh token is not");
    write(&file, json!({"access_token": jwt(1_800_000_500)}));
    assert!(r.probe.authenticated("openai-oauth", None).await, "the token's own expiry counts when none is stated");
    write(&file, json!({"access_token": jwt(1_700_000_000)}));
    assert!(!r.probe.authenticated("openai-oauth", None).await);
    write(&file, json!({"refresh_token": "r"}));
    assert!(!r.probe.authenticated("openai-oauth", None).await, "no access token");
    std::fs::write(&file, "{not json").unwrap();
    assert!(!r.probe.authenticated("openai-oauth", None).await);
    let account = r.data.path().join("account.json");
    write(&account, json!({"access_token": "t", "refresh_token": "r"}));
    assert!(r.probe.authenticated("openai-oauth", Some(&account)).await, "the bound account's file is the one read");
}

#[tokio::test]
async fn grok_needs_both_tokens_and_antigravity_a_project_and_the_developer_option() {
    let net = Net::with(vec![]);
    let r = rig(&[], &[], json!({}), false, net.clone());
    write(&r.data.path().join("grok-oauth.json"), json!({"access_token": "t"}));
    assert!(!r.probe.authenticated("grok-oauth", None).await);
    write(&r.data.path().join("grok-oauth.json"), json!({"access_token": "t", "refresh_token": "r"}));
    assert!(r.probe.authenticated("grok-oauth", None).await);
    write(&r.data.path().join("antigravity-oauth.json"), json!({"access_token": "t", "refresh_token": "r", "project_id": "p"}));
    assert!(!r.probe.authenticated("antigravity-oauth", None).await, "a developer-only provider");
    let dev = rig(&[], &[], json!({}), true, net.clone());
    write(&dev.data.path().join("antigravity-oauth.json"), json!({"access_token": "t", "refresh_token": "r"}));
    assert!(!dev.probe.authenticated("antigravity-oauth", None).await, "no project");
    write(&dev.data.path().join("antigravity-oauth.json"), json!({"access_token": "t", "refresh_token": "r", "project_id": "p"}));
    assert!(dev.probe.authenticated("antigravity-oauth", None).await);
    let by_variable = rig(&[], &[("GROK_OAUTH_CREDENTIALS_PATH", r.data.path().join("grok-oauth.json").to_str().unwrap())], json!({}), false, net);
    assert!(by_variable.probe.authenticated("grok-oauth", None).await, "the provider's path variable names the file");
}

#[tokio::test]
async fn a_lanes_catalog_is_fetched_with_its_key_cached_per_credential_and_served_from_the_cache() {
    let no_voices = ok(json!({"voices": []}));
    let net = Net::with(vec![ok(json!({"data": [{"id": "grok-imagine-image"}]})), no_voices]);
    let r = rig(&[("xai", "xk")], &[], json!({}), false, net);
    let first = r.probe.models("xai", None).await.unwrap();
    assert_eq!(first.rows, vec![json!({"id": "grok-imagine-image"})], "an account with no voices is offered no speech");
    let asked = r.net.asked.lock().unwrap().clone();
    assert_eq!(
        (asked[0].0.as_str(), asked[0].1.clone(), asked[0].2),
        ("https://api.x.ai/v1/models", vec![("Authorization".to_owned(), "Bearer xk".to_owned())], Duration::from_secs(10))
    );
    assert_eq!(asked[1].0, "https://api.x.ai/v1/tts/voices");
    let scope: String = Sha256::digest(b"xk").iter().map(|b| format!("{b:02x}")).collect::<String>().chars().take(24).collect();
    let file = r.data.path().join(format!("studio-models-xai-{scope}.json"));
    let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        (saved["version"].clone(), saved["fetchedAt"].clone(), saved["models"].clone()),
        (json!(2), json!(1_800_000_000_000i64), json!([{"id": "grok-imagine-image"}]))
    );
    assert!(!std::fs::read_to_string(&file).unwrap().contains("xk"), "the key is never in the cache file");
    assert_eq!(r.probe.models("xai", None).await.unwrap().rows, first.rows);
    assert_eq!(r.net.asked.lock().unwrap().len(), 2, "the second listing is the cache's");
}

#[tokio::test]
async fn a_lane_without_credentials_fails_at_once_without_asking_the_network() {
    let r = rig(&[], &[], json!({}), false, Net::with(vec![]));
    for (lane, message_code) in [("xai", "MEDIA_LANE_UNAUTHENTICATED"), ("openrouter", "MEDIA_LANE_UNAUTHENTICATED")] {
        let failure = r.probe.models(lane, None).await.unwrap_err();
        assert_eq!(failure.code.as_deref(), Some(message_code), "{lane}");
    }
    assert!(r.net.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_account_catalog_comes_from_the_provider_layer_and_the_image_gateways_from_their_own_address() {
    let net = Net::with(vec![ok(json!({"data": [{"id": "vendor/img"}]})), ok(json!({"data": [{"id": "vendor/clip"}]}))]);
    let r = rig(&[("openrouter", "ok")], &[], json!({}), false, net);
    assert_eq!(r.probe.models("openai-oauth", None).await.unwrap().rows, vec![json!({"id": "gpt-5.1"})]);
    assert_eq!(r.probe.models("openrouter", None).await.unwrap().rows, vec![json!({"id": "vendor/img"}), json!({"id": "vendor/clip", "studioKind": "video"})]);
    let asked = r.net.asked.lock().unwrap().clone();
    assert_eq!((asked[0].0.as_str(), asked[0].2), ("https://openrouter.ai/api/v1/images/models", Duration::from_secs(60)), "a gateway gets the longer budget");
    assert_eq!(asked[1].0, "https://openrouter.ai/api/v1/videos/models");
}

#[tokio::test]
async fn two_accounts_of_one_provider_keep_their_catalogs_apart() {
    let r = rig(&[], &[], json!({}), false, Net::with(vec![]));
    let a = r.probe.models("antigravity-oauth", Some(Path::new("/a.json"))).await;
    let b = r.probe.models("antigravity-oauth", Some(Path::new("/b.json"))).await;
    assert!(a.is_ok() && b.is_ok());
    let cached: Vec<String> = std::fs::read_dir(r.data.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("studio-models-antigravity-oauth-"))
        .collect();
    assert_eq!(cached.len(), 2, "{cached:?}");
}

// ---- fetching a catalog and the cache file ----

fn gateway() -> Auth {
    Auth { token: "tok".into(), base_url: "https://gw.example/v1".into(), ..Auth::default() }
}

#[tokio::test]
async fn gemini_models_are_read_page_by_page_with_the_key_in_a_header() {
    let net = Net::with(vec![ok(json!({"models": [{"name": "models/a"}], "nextPageToken": "t k/1"})), ok(json!({"models": [{"name": "models/b"}]}))]);
    let rows = fetch_media_model_rows(net.as_ref(), "gemini", &Auth { token: "gk".into(), ..Auth::default() }).await.unwrap();
    assert_eq!(rows, json!([{"name": "models/a"}, {"name": "models/b"}]));
    let asked = net.asked.lock().unwrap().clone();
    assert_eq!(asked[0].0, "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000");
    assert_eq!(asked[1].0, "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000&pageToken=t+k%2F1");
    assert_eq!(asked[0].1, vec![("x-goog-api-key".to_owned(), "gk".to_owned())]);
    let bad = Net::with(vec![ok(json!({"nope": 1}))]);
    assert_eq!(fetch_media_model_rows(bad.as_ref(), "gemini", &Auth::default()).await.unwrap_err().message, "Invalid Gemini media catalog response");
}

#[tokio::test]
async fn other_lanes_read_a_data_list_from_their_models_route() {
    let voices = json!([{"voice_id": "eve", "name": "Eve"}]);
    let net = Net::with(vec![
        ok(json!({"data": [{"id": "m"}]})),
        ok(json!({"voices": voices})),
        ok(json!({"data": [{"id": "i"}]})),
        ok(json!({"data": [{"id": "v"}]})),
        ok(json!({"data": [{"id": "i"}]})),
        Ok(HttpReply { status: 500, body: String::new() }),
        ok(json!({"data": "no"})),
        ok(json!([])),
    ]);
    assert_eq!(
        fetch_media_model_rows(net.as_ref(), "xai", &gateway()).await.unwrap(),
        json!([{"id": "m"}, {"id": "grok-tts", "voices": voices}]),
        "the account's voices stand for its speech model"
    );
    assert_eq!(
        fetch_media_model_rows(net.as_ref(), "nano-gpt", &gateway()).await.unwrap(),
        json!([{"id": "i"}, {"id": "v", "studioKind": "video"}]),
        "a gateway's video models come from its own list"
    );
    assert_eq!(
        fetch_media_model_rows(net.as_ref(), "nano-gpt", &gateway()).await.unwrap(),
        json!({"__studioPartialCatalog": true, "rows": [{"id": "i"}], "side": "video", "code": "MEDIA_CATALOG_UNAVAILABLE", "timedOut": false}),
        "a failed video list yields a partial catalog instead of an authoritative array"
    );
    for _ in 0..2 {
        assert_eq!(fetch_media_model_rows(net.as_ref(), "xai", &gateway()).await.unwrap_err().message, "Invalid media catalog response");
    }
    let asked = net.asked.lock().unwrap().clone();
    let urls: Vec<&str> = asked.iter().take(4).map(|(url, _, _)| url.as_str()).collect();
    assert_eq!(
        urls,
        [
            "https://gw.example/v1/models",
            "https://gw.example/v1/tts/voices",
            "https://gw.example/v1/images/models",
            "https://gw.example/v1/video-models?detailed=true"
        ]
    );
    assert_eq!((asked[0].1.clone(), asked[1].1.clone()), (vec![("Authorization".to_owned(), "Bearer tok".to_owned())], asked[0].1.clone()));
    assert_eq!(
        (media_catalog_timeout("openrouter"), media_catalog_timeout("nano-gpt"), media_catalog_timeout("xai")),
        (Duration::from_secs(60), Duration::from_secs(60), Duration::from_secs(10))
    );
}

#[tokio::test]
async fn a_catalog_request_that_fails_carries_a_code_a_status_and_whether_it_timed_out() {
    let net = Net::with(vec![
        Ok(HttpReply { status: 401, body: "nope".into() }),
        Ok(HttpReply { status: 402, body: "insufficient_quota".into() }),
        Ok(HttpReply { status: 200, body: "not json".into() }),
        Err(HttpFailure::new("The operation was aborted due to timeout", true)),
        Err(HttpFailure::new("fetch failed", false)),
    ]);
    let error = fetch_media_model_rows(net.as_ref(), "xai", &gateway()).await.unwrap_err();
    assert_eq!(
        (error.code.as_deref(), error.status, error.message.as_str(), error.timed_out),
        (Some("MEDIA_AUTH_REJECTED"), Some(401), "Authentication failed. Check the API key or reconnect the account.", false)
    );
    assert_eq!(fetch_media_model_rows(net.as_ref(), "xai", &gateway()).await.unwrap_err().code.as_deref(), Some("MEDIA_BILLING_BLOCKED"));
    let invalid = fetch_media_model_rows(net.as_ref(), "xai", &gateway()).await.unwrap_err();
    assert_eq!((invalid.code, invalid.status), (None, None));
    let slow = fetch_media_model_rows(net.as_ref(), "xai", &gateway()).await.unwrap_err();
    assert!(slow.timed_out && slow.failure().timed_out);
    let down = fetch_media_model_rows(net.as_ref(), "xai", &gateway()).await.unwrap_err();
    assert_eq!((down.message.as_str(), down.timed_out), ("fetch failed", false));
}

#[tokio::test]
async fn the_catalog_file_is_valid_for_a_day_and_a_stale_read_ignores_the_age_but_not_the_version() {
    let dir = tempfile::tempdir().unwrap();
    let now = Arc::new(std::sync::atomic::AtomicI64::new(1_800_000_000_000));
    let clock = now.clone();
    let cache = FileCatalogCache {
        data_dir: dir.path().to_owned(),
        lane: mixdog_rt::testing::tokens().durability_io,
        now: Arc::new(move || clock.load(Ordering::SeqCst)),
    };
    assert_eq!(cache.load("k", false).await, None);
    cache.save("k", &[json!({"id": "m"})]).await;
    assert!(dir.path().join("studio-models-k.json").exists());
    assert_eq!(cache.load("k", false).await, Some(vec![json!({"id": "m"})]));
    now.fetch_add(24 * 60 * 60_000, Ordering::SeqCst);
    assert_eq!(cache.load("k", false).await, Some(vec![json!({"id": "m"})]), "exactly a day old is still fresh");
    now.fetch_add(1, Ordering::SeqCst);
    assert_eq!(cache.load("k", false).await, None, "older than a day");
    assert_eq!(cache.load("k", true).await, Some(vec![json!({"id": "m"})]), "a stale read takes any age");
    for (doc, why) in [
        (json!({"version": 1, "fetchedAt": 1, "models": []}), "another version"),
        (json!({"version": 2, "models": []}), "no time"),
        (json!({"version": 2, "fetchedAt": 1}), "no models"),
    ] {
        std::fs::write(dir.path().join("studio-models-k.json"), doc.to_string()).unwrap();
        assert_eq!(cache.load("k", true).await, None, "{why}");
    }
    std::fs::write(dir.path().join("studio-models-k.json"), "{broken").unwrap();
    assert_eq!(cache.load("k", true).await, None);
}

struct StubAcpImage {
    authed: bool,
    unavailable: Option<String>,
    rows: Result<Vec<Value>, CatalogFailure>,
}

#[async_trait]
impl mixdog_services::media::AcpImageBackend for StubAcpImage {
    async fn authenticated(&self, provider: &str) -> bool {
        self.authed && provider == "acp-antigravity"
    }

    async fn unavailable_reason(&self, provider: &str) -> Option<String> {
        (provider == "acp-antigravity").then(|| self.unavailable.clone()).flatten()
    }

    async fn catalog_models(&self, _provider: &str) -> Result<Vec<Value>, CatalogFailure> {
        self.rows.clone()
    }

    async fn generate(
        &self,
        _request: mixdog_services::media::AcpImageRequest,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<mixdog_services::media::AcpImageReply, mixdog_services::media::MediaFailure> {
        Err(mixdog_services::media::MediaFailure::new("stub", "MEDIA_UPSTREAM_FAILED"))
    }
}

#[tokio::test]
async fn acp_antigravity_lane_lists_image_only_and_uses_agent_label_on_catalog_error() {
    let sources = Arc::new(Sources::default());
    sources.sign_in(
        "acp-antigravity",
        rows(json!([{ "id": "antigravity-image", "displayName": "Antigravity Image", "description": "Built-in ACP image tool", "imageGeneration": true }])),
    );
    let lanes = MediaLanes::new(sources.clone());
    let views = lanes.list(None).await;
    // After the HTTP lanes so existing OpenRouter/NanoGPT fallbacks are unchanged for unnamed calls; only the
    // credit-spending Dreamina connector comes later.
    let order: Vec<&str> = views.iter().filter_map(|v| v["id"].as_str()).collect();
    assert_eq!(order[order.len() - 2..], ["acp-antigravity", "dreamina"], "acp-antigravity must stay behind the HTTP lanes");
    let acp = view_of(&views, "acp-antigravity");
    assert_eq!(acp["authenticated"], json!(true));
    assert_eq!(acp["authType"], json!("acp"));
    assert_eq!(acp["kinds"], json!(["image"]));
    assert_eq!(acp["image"]["defaultModel"], json!("antigravity-image"));
    assert_eq!(acp["image"]["controls"]["maxReferences"], json!(3));
    assert_eq!(acp["image"]["controls"]["maxCount"], json!(10));
    assert_eq!(acp["video"], Value::Null);
    let resolved = lanes.resolve("acp-antigravity", "image", "").await.expect("resolve default model");
    assert_eq!((resolved.model.as_str(), resolved.kind.as_str()), ("antigravity-image", "image"));
    assert_eq!(lanes.resolve("acp-antigravity", "video", "").await.unwrap_err().code, "MEDIA_KIND_UNSUPPORTED");

    let err_sources = Arc::new(Sources::default());
    err_sources.sign_in(
        "acp-antigravity",
        Err(CatalogFailure {
            code: Some("MEDIA_CATALOG_UNAVAILABLE".into()),
            timed_out: false,
            message: Some("Antigravity did not start: bridge process crashed".into()),
        }),
    );
    let err_lanes = MediaLanes::new(err_sources);
    let err_views = err_lanes.list(None).await;
    assert_eq!(view_of(&err_views, "acp-antigravity")["catalogError"], "Antigravity (Agent): Antigravity did not start: bridge process crashed");
    assert_eq!(
        err_lanes.resolve("acp-antigravity", "image", "").await.unwrap_err().message,
        "Antigravity (Agent): Antigravity did not start: bridge process crashed"
    );

    // Non-sign-in unavailability (ACP off, not installed, too old) names the actual cause instead of "not authenticated".
    let off_sources = Arc::new(Sources::default());
    off_sources.set_unavailable("acp-antigravity", "ACP agents are turned off in Settings.");
    let off_lanes = MediaLanes::new(off_sources);
    let off_views = off_lanes.list(None).await;
    assert_eq!(view_of(&off_views, "acp-antigravity")["unavailableReason"], "ACP agents are turned off in Settings.");
    assert_eq!(off_lanes.resolve("acp-antigravity", "image", "").await.unwrap_err().message, "ACP agents are turned off in Settings.");

    // AccountedProbe delegates authentication, unavailable_reason, and model catalog directly to AcpImageBackend.
    let data = tempfile::tempdir().unwrap();
    let probe_with_acp = AccountedProbe(Arc::new(FileAccountProbe::new(ProbeParts {
        data_dir: data.path().to_owned(),
        lane: mixdog_rt::testing::tokens().durability_io,
        now: Arc::new(|| 1_800_000_000_000),
        env: Arc::new(|_| None),
        keys: Arc::new(Keys(HashMap::new())),
        settings: Arc::new(Settings { providers: json!({}), developer: false }),
        provider_auth: Arc::new(Oauth),
        http: Net::with(vec![]),
        revision: Arc::new(|| "r1".to_owned()),
        acp_image: Some(Arc::new(StubAcpImage {
            authed: true,
            unavailable: None,
            rows: Ok(vec![json!({ "id": "antigravity-image", "displayName": "Antigravity Image", "imageGeneration": true })]),
        })),
        dreamina: None,
    })));
    assert!(probe_with_acp.authenticated("acp-antigravity", None).await);
    assert_eq!(probe_with_acp.unavailable_reason("acp-antigravity", None).await, None);
    assert_eq!(probe_with_acp.models("acp-antigravity", None).await.expect("acp models").rows.len(), 1);

    let probe_unavailable = AccountedProbe(Arc::new(FileAccountProbe::new(ProbeParts {
        data_dir: data.path().to_owned(),
        lane: mixdog_rt::testing::tokens().durability_io,
        now: Arc::new(|| 1_800_000_000_000),
        env: Arc::new(|_| None),
        keys: Arc::new(Keys(HashMap::new())),
        settings: Arc::new(Settings { providers: json!({}), developer: false }),
        provider_auth: Arc::new(Oauth),
        http: Net::with(vec![]),
        revision: Arc::new(|| "r1".to_owned()),
        acp_image: Some(Arc::new(StubAcpImage {
            authed: false,
            unavailable: Some("Antigravity 1.0.0 is too old; 1.5.2 or later is needed. Update it in Settings.".into()),
            rows: Ok(Vec::new()),
        })),
        dreamina: None,
    })));
    assert!(!probe_unavailable.authenticated("acp-antigravity", None).await);
    assert_eq!(
        probe_unavailable.unavailable_reason("acp-antigravity", None).await.as_deref(),
        Some("Antigravity 1.0.0 is too old; 1.5.2 or later is needed. Update it in Settings.")
    );
}
