//! The one-shot host (`office-com-host.ps1`'s entry): the whole of stdin is one JSON request, the answer is exactly one JSON
//! line, the exit code is 0 for an answer and 1 after an error line, and the handler's `finally` always runs after the
//! line was written.

use super::emit::Emitter;
use super::emit::error_answer;
use super::handlers::OneShotHandler;
use crate::ps::Value;
use crate::ps::payload;

/// `throw 'Office host received an empty request'`.
pub const EMPTY_REQUEST: &str = "Office host received an empty request";

fn request(handler: &mut dyn OneShotHandler, out: &mut Emitter, text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Err(EMPTY_REQUEST.to_owned());
    }
    let parsed = payload::parse_payload(text)?;
    handler.handle(out, &parsed)
}

/// Runs the request in `text` and answers the exit code; the handler's cleanup runs after the answer.
pub fn run(handler: &mut dyn OneShotHandler, out: &mut Emitter, text: &str) -> i32 {
    let code = match request(handler, out, text) {
        Ok(value) => {
            out.line(&value);
            0
        }
        Err(message) => {
            out.line(&error_answer(&message));
            1
        }
    };
    handler.finish(out);
    code
}
