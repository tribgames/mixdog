//! The application's side of the prompt handlers ([`PromptHost`]) and of the paste reads ([`PasteIo`]).

use std::collections::BTreeMap;

use mixdog_term::os::{Platform, SystemRunner};
use mixdog_term::paste::{
    ImageAttachment, PastedImage, ResizeRequest, ResizedImage, read_clipboard_image_attachment, read_clipboard_text, read_image_attachment_from_path,
};
use serde_json::{Value, json};

use super::super::AppState;
use crate::editor::draft::Draft;
use crate::handlers::host::{PromptHost, Reply};
use crate::handlers::interrupt::InterruptOutcome;
use crate::handlers::paste::PasteIo;
use crate::handlers::queue_restore::RestoredQueue;
use crate::handlers::state::PromptState;
use crate::slash::host::TextPrompt;
use crate::slash::palette::PaletteItem;
use crate::surface::latch::EnterLatch;

pub(in crate::app) fn text_of(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => mixdog_js::value_to_string(other),
    }
}

fn pasted_images_of(value: Option<&Value>) -> Option<BTreeMap<u64, PastedImage>> {
    let map = value?.as_object()?;
    Some(
        map.iter()
            .filter_map(|(id, image)| {
                let id: u64 = id.parse().ok()?;
                Some((
                    id,
                    PastedImage {
                        id,
                        content: text_of(image, "content"),
                        media_type: image.get("mediaType").and_then(Value::as_str).map(str::to_owned),
                        metadata_text: image.get("metadataText").and_then(Value::as_str).map(str::to_owned),
                    },
                ))
            })
            .collect(),
    )
}

fn pasted_texts_of(value: Option<&Value>) -> Option<BTreeMap<u64, String>> {
    let map = value?.as_object()?;
    Some(map.iter().filter_map(|(id, text)| Some((id.parse().ok()?, text.as_str()?.to_owned()))).collect())
}

impl PromptHost for AppState {
    fn prompt(&mut self) -> &mut PromptState {
        &mut self.prompt
    }

    fn sync_prompt_layout_rows(&mut self, text: &str) {
        self.prompt_layout_value = text.to_owned();
    }

    fn dismiss_welcome_prompt_hint(&mut self) {
        self.dismiss_welcome_hint();
    }

    fn usage_panel_open(&self) -> bool {
        self.surface.usage().is_some()
    }

    fn context_panel_open(&self) -> bool {
        self.surface.context().is_some()
    }

    fn btw_panel_open(&self) -> bool {
        self.btw.panel().is_some()
    }

    fn close_btw_panel(&mut self) {
        let mut btw = std::mem::take(&mut self.btw);
        btw.close(self);
        self.btw = btw;
    }

    fn open_message_selector(&mut self) -> bool {
        self.with_extensions(|_, host| crate::pickers::extensions::message_selector::open_message_selector(host)).unwrap_or(false)
    }

    fn store_busy(&self) -> bool {
        self.store.state().get("busy") == Some(&Value::Bool(true))
    }

    fn remember_prompt_history(&mut self, text: &str) -> Result<(), String> {
        if !self.store.has_method("rememberPromptHistory") {
            return Ok(());
        }
        self.call_store("rememberPromptHistory", json!([text])).map(|_| ())
    }

    fn abort(&mut self, _generation: u64) -> Reply<Option<InterruptOutcome>> {
        let answer = self.store.abort(&json!({ "restorePrompt": false }));
        Reply::Ready(answer.map(|answer| interrupt_outcome(&answer)))
    }

    fn restore_queued(&mut self) -> Reply<Option<RestoredQueue>> {
        let answer = self.store.restore_queued("");
        Reply::Ready(answer.map(|answer| restored_queue(&answer)))
    }

    fn queued(&self) -> Vec<Value> {
        self.store.state().get("queued").and_then(Value::as_array).cloned().unwrap_or_default()
    }

    fn current_draft(&self) -> Option<Draft> {
        self.live_draft.clone().or_else(|| self.editor.as_ref().map(|editor| editor.draft().clone()))
    }

    fn recent_prompt_history(&self) -> Vec<String> {
        let state = self.store.state();
        let published: Option<Vec<String>> =
            state.get("promptHistory").and_then(Value::as_array).map(|list| list.iter().filter_map(|entry| entry.as_str().map(str::to_owned)).collect());
        crate::history::recent_prompt_history(published.as_deref(), state.get("items").and_then(Value::as_array).map_or(&[], Vec::as_slice))
    }

    fn selected_palette_item(&self) -> Option<PaletteItem> {
        let palette = self.palette();
        palette.slash_commands.get(self.palette_selection(&palette)).cloned()
    }

    fn enter_latch(&mut self) -> &mut EnterLatch {
        &mut self.enter_latch
    }

    /// `providerPrompt.login.cancel()`: an MCP sign-in is cancelled and said so; a provider sign-in's flow is cancelled in the core.
    fn cancel_provider_login(&mut self, target: &TextPrompt) {
        if crate::pickers::extensions::mcp_login::is_login_prompt(target) {
            self.with_extensions(|extensions, host| extensions.login.cancel(host));
            return;
        }
        let flow = target.text("_login");
        if !flow.is_empty() {
            let _ = self.call_store("cancelOAuthProviderLogin", json!([flow]));
        }
    }

    /// `providerPrompt.cancelReturn()`: the OAuth code prompt goes back to the provider's sign-in actions (not to the `returnTo`
    /// of the open, which is `afterSave`'s).
    fn provider_cancel_return(&mut self, target: &TextPrompt) -> bool {
        if target.fields.get("_cancelReturn").is_some_and(crate::slash::notices::truthy) {
            crate::pickers::provider::oauth_cancel_return(self);
            return true;
        }
        false
    }
}

/// `{ aborted, restoreText, pastedImages, pastedTexts, discardPastedImages, discardPastedTexts }` of `store.abort`.
fn interrupt_outcome(answer: &Value) -> Option<InterruptOutcome> {
    if answer.is_null() {
        return None;
    }
    Some(InterruptOutcome {
        result: crate::editor::interrupt::InterruptResult {
            aborted: answer.get("aborted").and_then(Value::as_bool),
            restore_text: text_of(answer, "restoreText"),
        },
        pasted_images: pasted_images_of(answer.get("pastedImages")),
        pasted_texts: pasted_texts_of(answer.get("pastedTexts")),
        discard_pasted_images: pasted_images_of(answer.get("discardPastedImages")),
        discard_pasted_texts: pasted_texts_of(answer.get("discardPastedTexts")),
    })
}

/// `{ count, text, pastedImages, pastedTexts, notice }` of `store.restoreQueued`.
fn restored_queue(answer: &Value) -> Option<RestoredQueue> {
    if answer.is_null() {
        return None;
    }
    Some(RestoredQueue {
        count: answer.get("count").and_then(Value::as_u64).map_or(0, |count| count as usize),
        text: text_of(answer, "text"),
        pasted_images: pasted_images_of(answer.get("pastedImages")),
        pasted_texts: pasted_texts_of(answer.get("pastedTexts")),
        notice: answer.get("notice").and_then(Value::as_str).filter(|notice| !notice.is_empty()).map(str::to_owned),
    })
}

impl PasteIo for AppState {
    fn platform(&self) -> Platform {
        Platform::current()
    }

    fn paste_cwd(&self) -> String {
        self.session_cwd()
    }

    fn read_image_from_path(&mut self, raw_path: &str) -> Result<Option<ImageAttachment>, String> {
        if let Some(read) = self.paste.reads.take_path(raw_path) {
            return read;
        }
        let cwd = self.session_cwd();
        let provider = text_of(&self.store.state(), "provider");
        let platform = Platform::current();
        let cwd_path = std::path::PathBuf::from(&cwd);
        let resize = self.image_resizer();
        read_image_attachment_from_path(raw_path, Some(&cwd_path), &provider, platform, &resize)
    }

    fn read_clipboard_text(&mut self) -> Result<String, String> {
        if let Some(read) = self.paste.reads.take_text() {
            return read;
        }
        read_clipboard_text(Platform::current(), &SystemRunner)
    }

    fn read_clipboard_image(&mut self) -> Result<Option<ImageAttachment>, String> {
        if let Some(read) = self.paste.reads.take_image() {
            return read;
        }
        let provider = text_of(&self.store.state(), "provider");
        let resize = self.image_resizer();
        read_clipboard_image_attachment(Platform::current(), &SystemRunner, &provider, &resize)
    }
}

impl AppState {
    /// The resize of a pasted image is the core's (`thread/resizeImage`).
    fn image_resizer(&mut self) -> impl Fn(&ResizeRequest<'_>) -> Result<ResizedImage, String> + '_ {
        let cell = std::cell::RefCell::new(self);
        move |request: &ResizeRequest<'_>| {
            let data = mixdog_term::paste::base64_encode(request.bytes);
            let input = json!({ "data": data, "mimeType": request.mime_type, "filename": request.label });
            let answer = cell.borrow_mut().call_store("resizeImage", json!([input]))?;
            Ok(ResizedImage {
                data: text_of(&answer, "data"),
                media_type: text_of(&answer, "mimeType"),
                metadata_text: answer.get("metadataText").and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned),
            })
        }
    }
}
