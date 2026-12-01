use mixdog_app_protocol::v2::thread::{ThreadPredictionCancelParams, ThreadPredictionParams, ThreadPredictionResponse};

use super::super::prediction::{PredictionInput, TIMEOUT, context, suggestion};
use super::*;

pub(crate) struct Finished {
    caller: Caller,
    response: ThreadPredictionResponse,
    revision: HistoryRevision,
    tx: Waiter,
}

impl SessionActor {
    fn prediction_eligible(&self, turn: &TurnId) -> bool {
        self.predictions.completed.as_ref() == Some(turn)
            && !self.ui_busy()
            && self.deferred_start.is_none()
            && !self.turn_pending()
            && !self.compacting()
            && !self.queue_holds_work()
            && !self.shutting_down
            && !self.deleting
            && !self.tombstoned
            && !self.cell.closed.load(SeqCst)
            && !super::super::close::is_worker(&self.projected.header)
    }

    pub(super) fn prediction(&mut self, req: CoreRequest, tx: Waiter) -> Result<(), (CoreError, Waiter)> {
        if req.method.as_str() == "thread/prediction/cancel" {
            let params: ThreadPredictionCancelParams = match parse(&req.params, "ThreadPredictionCancelParams") {
                Ok(params) => params,
                Err(error) => return Err((error, tx)),
            };
            if params.thread_id != self.id || !valid_id(&params.prediction_id, 128) {
                return Err((invalid("predictionId", "a nonempty id of at most 128 characters for this thread"), tx));
            }
            self.predictions.cancel(&req.ctx.caller, &req.ctx.cancel, &params.prediction_id);
            let _ = tx.send(Ok(Reply::Value(json!({}))));
            return Ok(());
        }
        let params: ThreadPredictionParams = match parse(&req.params, "ThreadPredictionParams") {
            Ok(params) => params,
            Err(error) => return Err((error, tx)),
        };
        if params.thread_id != self.id
            || !valid_id(&params.prediction_id, 128)
            || !valid_id(params.after_turn_id.as_str(), 512)
            || params.locale.as_ref().is_some_and(|locale| !valid_locale(locale))
        {
            return Err((
                invalid("prediction", "valid thread and turn ids, a prediction id of at most 128 characters and a locale of at most 35 characters"),
                tx,
            ));
        }
        let mut response = ThreadPredictionResponse {
            thread_id: self.id.clone(),
            after_turn_id: params.after_turn_id.clone(),
            prediction_id: params.prediction_id.clone(),
            text: None,
        };
        let ready = self
            .deps
            .predictions
            .as_ref()
            .filter(|model| model.configured())
            .cloned()
            .filter(|_| self.prediction_eligible(&params.after_turn_id) && !req.ctx.cancel.is_cancelled());
        // Rendering fills the acknowledged window when a record is released; its projected fold can precede rendering.
        let Some((model, revision, source)) =
            ready.and_then(|model| Some((model, self.history_revision(true).ok()?, context(&self.acked.window, &params.after_turn_id)?)))
        else {
            let _ = tx.send(Ok(Reply::Value(json!(response))));
            return Ok(());
        };
        let Some(cancel) = self.predictions.begin(&req.ctx.caller, &req.ctx.cancel, &params.prediction_id) else {
            let _ = tx.send(Ok(Reply::Value(json!(response))));
            return Ok(());
        };
        let input = PredictionInput { thread_id: self.id.clone(), source, locale: params.locale.unwrap_or_default() };
        let jobs = self.jobs_tx.clone();
        drop(mixdog_rt::spawn("composer-prediction", TaskClass::Work, async move {
            let result = tokio::select! {
                biased;
                () = cancel.cancelled() => None,
                () = mixdog_rt::time::sleep(TIMEOUT) => {
                    cancel.cancel();
                    None
                }
                result = model.generate(&input, &cancel) => match result {
                    Ok(text) => text.and_then(|text| suggestion(&text)),
                    Err(error) => {
                        tracing::debug!(thread = %input.thread_id, "composer prediction failed: {error}");
                        None
                    }
                },
            };
            if !cancel.is_cancelled() {
                response.text = result;
            }
            let finished = Finished { caller: req.ctx.caller, response, revision, tx };
            if let Err(mpsc::error::SendError(JobDone::Predicted(mut finished))) = jobs.send(JobDone::Predicted(Box::new(finished))) {
                finished.response.text = None;
                let _ = finished.tx.send(Ok(Reply::Value(json!(finished.response))));
            }
        }));
        Ok(())
    }

    pub(super) fn prediction_finished(&mut self, mut finished: Box<Finished>) {
        // A title or other metadata record advances the log end without replacing the conversation.
        // Check the incarnation before removing an active id, so a late result cannot finish a newer turn's request.
        let current = self.prediction_eligible(&finished.response.after_turn_id)
            && self.history_revision(true).is_ok_and(|revision| revision.log_id == finished.revision.log_id && revision.revision == finished.revision.revision)
            && self.predictions.finish(&finished.caller, &finished.response.prediction_id);
        if !current {
            finished.response.text = None;
        }
        let _ = finished.tx.send(Ok(Reply::Value(json!(finished.response))));
    }

    pub(super) fn prediction_record(&mut self, record: &Record) {
        match record {
            Record::Run(run) if run.phase == RunPhase::Completed => {
                // Only a newly completed ordinary response, never a restored run, refusal, truncation or interrupted turn.
                let ordinary = self.completed_reasons.as_ref().is_some_and(|(id, _, termination)| id == run.rid.as_str() && termination.is_none());
                if ordinary {
                    self.predictions.completed(TurnId::from(run.rid.as_str()));
                } else {
                    self.predictions.invalidate();
                }
            }
            Record::Run(run) if run.phase != RunPhase::Attempt => self.predictions.invalidate(),
            Record::Item(item) if item.model => self.predictions.invalidate(),
            Record::Amend(_) | Record::Rewind(_) | Record::Compacted(_) | Record::Queue(_) => self.predictions.invalidate(),
            _ => {}
        }
    }
}

fn valid_id(id: &str, max: usize) -> bool {
    !id.trim().is_empty() && id.encode_utf16().count() <= max
}

fn valid_locale(locale: &str) -> bool {
    let mut parts = locale.split('-');
    let language = parts.next().unwrap_or_default();
    locale.len() <= 35
        && (2..=3).contains(&language.len())
        && language.chars().all(|ch| ch.is_ascii_alphabetic())
        && parts.all(|part| (2..=8).contains(&part.len()) && part.chars().all(|ch| ch.is_ascii_alphanumeric()))
}
