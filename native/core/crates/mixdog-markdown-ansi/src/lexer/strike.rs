//! The `del` tokenizer of `render-ansi.mjs`'s `configureMarked()`. marked's own `del` also accepts a single tilde, which
//! turns approximation prose ("~100", "1~2") into struck text, so the TUI replaces it with a pair-only rule (in step with
//! the desktop's remark-gfm `singleTilde: false`). The replacement returns `undefined` when it does not match, which
//! marked reads as "no token": there is no fall back to the original rule.

use super::Lexer;
use super::token::{Token, TokenKind};

lazy_re!(DEL, r"^~~(?=[^\s~])([\s\S]*?[^\s~])~~(?!~)");

impl Lexer {
    pub(super) fn del(&mut self, src: &str) -> Option<Token> {
        let cap = DEL.exec(src)?;
        let text = cap.get(1).unwrap_or("");
        let children = self.inline_tokens(text);
        let mut token = Token::with_text(TokenKind::Del, cap.whole(), text);
        token.tokens = Some(children);
        Some(token)
    }
}
