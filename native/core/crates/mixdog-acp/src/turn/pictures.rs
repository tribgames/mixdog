//! The pictures the agent's calls show, kept and shown as Mixdog keeps a picture it made.

use super::*;

impl Reply<'_> {
    /// The result a `media` card of the agent's call `agent_id` shows: the first of its `pictures` kept, the rest
    /// returned to be shown after it as cards of their own; `fallback` where it has none or none is kept.
    pub(super) async fn picture_result_or(
        &mut self,
        agent_id: &str,
        pictures: Vec<Picture>,
        prompt: &str,
        aspect: Option<&str>,
        fallback: String,
    ) -> (String, Vec<(usize, Picture)>) {
        let mut iter = pictures.into_iter().enumerate();
        let first_kept = match iter.next() {
            Some((n, pic)) => self.keep_picture(pic, prompt, aspect, &format!("{agent_id}-picture-{}", n + 1)).await,
            None => None,
        };
        let rest = iter.collect();
        let text = match first_kept {
            Some(kept) => rows::picture_result(&kept, prompt, (&self.session.preset.provider, &self.context.model)),
            None => fallback,
        };
        (text, rest)
    }

    /// Shows each of `rest`, the pictures of the call `agent_id` after the one its `media` card holds, as a card of its own.
    pub(super) async fn show_late_pictures(&mut self, agent_id: &str, rest: Vec<(usize, Picture)>, prompt: &str, aspect: Option<&str>) -> Result<(), RunError> {
        for (n, pic) in rest {
            let _ = self.show_picture(pic, prompt, aspect, &format!("{agent_id}-picture-{}", n + 1)).await?;
        }
        Ok(())
    }

    /// Keeps the pictures the result of the call `agent_id` shows, each shown as a picture's card; their bytes leave the
    /// call.
    pub(super) async fn show_pictures(&mut self, agent_id: &str) -> Result<(), RunError> {
        let Some(call) = self.calls.get_mut(agent_id) else { return Ok(()) };
        let tool = call.tool.clone();
        call.tool.drop_pictures();
        self.show_pictures_of(agent_id, &tool).await
    }

    /// [`Self::show_pictures`] of `tool`, the agent's call `agent_id`: each picture's card is named after the call, so
    /// it is the same card whatever report of the call showed it.
    pub(super) async fn show_pictures_of(&mut self, agent_id: &str, tool: &AgentTool) -> Result<(), RunError> {
        let (prompt, aspect) = tool.picture_request();
        for (n, picture) in tool.pictures().into_iter().enumerate() {
            let _ = self.show_picture(picture, &prompt, aspect.as_deref(), &format!("{agent_id}-picture-{}", n + 1)).await?;
        }
        Ok(())
    }

    /// Keeps `picture`, made from `prompt` at `aspect` where the agent says, as Mixdog keeps a picture it made. Returns
    /// `None` if storage is unavailable, the picture cannot be read, or `card` was already kept.
    pub(super) async fn keep_picture(&mut self, picture: Picture, prompt: &str, aspect: Option<&str>, card: &str) -> Option<crate::runs::KeptImage> {
        let pictures = self.context.pictures.clone()?;
        if self.shown.contains(card) {
            return None;
        }
        let (bytes, mime) = pictures.bytes(picture, &self.session.cwd).await?;
        let options = aspect.map_or_else(|| json!({}), |aspect| json!({ "aspect": aspect }));
        let (lane, model) = (self.session.preset.provider.clone(), self.context.model.clone());
        let shown = ShownImage { bytes, mime, prompt: prompt.to_owned(), options, provider: lane, model };
        let kept = pictures.keep.keep_image(shown).await?;
        self.shown.insert(card.to_owned());
        Some(kept)
    }

    /// Keeps `picture`, made from `prompt` at `aspect` where the agent says, as Mixdog keeps a picture it made, and shows it
    /// as the card of the call `card` of Mixdog's `media` tool that made it. Returns whether a card was shown.
    pub(super) async fn show_picture(&mut self, picture: Picture, prompt: &str, aspect: Option<&str>, card: &str) -> Result<bool, RunError> {
        let Some(kept) = self.keep_picture(picture, prompt, aspect, card).await else { return Ok(false) };
        self.end_reasoning().await?;
        let surface = self.surface.clone();
        self.end_text(surface.as_ref()).await?;
        let id = self.context.call_ids.issue(self.session, card, self.context.turn.as_str(), self.epoch);
        let (lane, model) = (self.session.preset.provider.clone(), self.context.model.clone());
        let (name, arguments, result) = rows::picture_card(&kept, prompt, aspect, (&lane, &model));
        self.commit_assistant(surface.as_ref(), new_item_id(), "", vec![(id.clone(), name, arguments)]).await?;
        self.commit_result(rows::tool_result(new_item_id(), &id, result, false, None)).await?;
        Ok(true)
    }
}
