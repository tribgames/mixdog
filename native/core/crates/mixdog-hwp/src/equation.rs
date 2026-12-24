//! Hangul equation scripts as LaTeX. The engine parses the script; this module writes the tree out, and refuses a tree
//! that lost part of what the script says.

use rhwp::renderer::equation::ast::EqNode;
use rhwp::renderer::equation::ast::MatrixStyle;
use rhwp::renderer::equation::ast::PileAlign;
use rhwp::renderer::equation::ast::SpaceKind;
use rhwp::renderer::equation::parser::parse;
use rhwp::renderer::equation::symbols::DECORATIONS;
use rhwp::renderer::equation::symbols::DecoKind;
use rhwp::renderer::equation::symbols::FONT_STYLES;
use rhwp::renderer::equation::symbols::FontStyleKind;
use rhwp::renderer::equation::symbols::is_function;
use rhwp::renderer::equation::symbols::is_structure_command;
use rhwp::renderer::equation::symbols::lookup_symbol;
use rhwp::renderer::equation::tokenizer::Token;
use rhwp::renderer::equation::tokenizer::TokenType;
use rhwp::renderer::equation::tokenizer::tokenize;

/// The LaTeX of `script`, or `None` when some of it is not understood.
pub fn latex(script: &str) -> Option<String> {
    let tokens = tokenize(script);
    if !balanced(&tokens) {
        return None;
    }
    let mut writer = Writer { letters: 0, style: None };
    let written = writer.node(&parse(script))?;
    let written = without_outer_space(&written);
    (!written.is_empty() && writer.letters == script_letters(&tokens)).then(|| written.to_owned())
}

/// Scripts pad an equation from the words beside it, which the sentence does with blanks of its own.
fn without_outer_space(latex: &str) -> &str {
    let mut rest = latex;
    loop {
        let before = rest;
        for space in ["\\,", "~", " "] {
            rest = rest.strip_prefix(space).unwrap_or(rest);
            rest = rest.strip_suffix(space).unwrap_or(rest);
        }
        if rest == before {
            return rest;
        }
    }
}

fn is_command(token: &Token, name: &str) -> bool {
    token.ty == TokenType::Command && token.value.eq_ignore_ascii_case(name)
}

fn balanced(tokens: &[Token]) -> bool {
    let count = |matches: &dyn Fn(&Token) -> bool| tokens.iter().filter(|token| matches(token)).count();
    // A brace right after LEFT or RIGHT is the delimiter itself.
    let delimiter = |at: usize| at > 0 && (is_command(&tokens[at - 1], "LEFT") || is_command(&tokens[at - 1], "RIGHT"));
    let braces = |ty: TokenType| tokens.iter().enumerate().filter(|&(at, token)| token.ty == ty && !delimiter(at)).count();
    braces(TokenType::LBrace) == braces(TokenType::RBrace) && count(&|t| is_command(t, "LEFT")) == count(&|t| is_command(t, "RIGHT"))
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric() || matches!(c, '+' | '-' | '=')).count()
}

/// The letters, digits and plain signs a script writes for the page, command words left out.
fn script_letters(tokens: &[Token]) -> usize {
    tokens
        .iter()
        .map(|token| match token.ty {
            TokenType::Command if is_word(&token.value) => 0,
            // `->`, `!=` and their like come out as one character.
            TokenType::Symbol if token.value.len() > 1 => 0,
            // `sqrt {n} of {x}`
            _ if token.value.eq_ignore_ascii_case("of") => 0,
            TokenType::Command | TokenType::Number | TokenType::Text | TokenType::Quoted | TokenType::Symbol => letters(&token.value),
            _ => 0,
        })
        .sum()
}

/// A command word: a name the page shows as something other than its letters.
fn is_word(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    is_structure_command(&upper)
        || is_structure_command(name)
        || matches!(upper.as_str(), "EQALIGN" | "COL" | "LCOL" | "RCOL" | "BIGG" | "BENZENE")
        || is_function(name)
        || is_function(&name.to_ascii_lowercase())
        || lookup_symbol(name).is_some()
        || DECORATIONS.contains_key(name)
        || DECORATIONS.contains_key(name.to_ascii_lowercase().as_str())
        || FONT_STYLES.contains_key(name)
        || FONT_STYLES.contains_key(name.to_ascii_lowercase().as_str())
}

struct Writer {
    /// How many of [`letters`] were written.
    letters: usize,
    /// The font the text being written is in already.
    style: Option<FontStyleKind>,
}

/// Appends `piece`, keeping a command word apart from a letter that follows it.
fn append(out: &mut String, piece: &str) {
    if piece.starts_with(|c: char| c.is_ascii_alphabetic()) {
        let word = out.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        if word.len() < out.len() && word.ends_with('\\') {
            out.push(' ');
        }
    }
    out.push_str(piece);
}

fn escaped(c: char) -> Option<&'static str> {
    Some(match c {
        '#' => "\\#",
        '$' => "\\$",
        '%' => "\\%",
        '&' => "\\&",
        '_' => "\\_",
        '{' => "\\{",
        '}' => "\\}",
        '~' => "\\sim ",
        '^' => "\\hat{}",
        '\\' => "\\backslash ",
        _ => return None,
    })
}

impl Writer {
    fn count(&mut self, text: &str) {
        self.letters += letters(text);
    }

    fn text(&mut self, text: &str) -> String {
        self.count(text);
        let mut out = String::new();
        let mut words = String::new();
        let flush = |out: &mut String, words: &mut String| {
            if !words.is_empty() {
                out.push_str(&format!("\\text{{{words}}}"));
                words.clear();
            }
        };
        for c in text.chars() {
            if let Some(command) = symbol(c) {
                flush(&mut out, &mut words);
                append(&mut out, command);
            } else if c.is_ascii() {
                flush(&mut out, &mut words);
                match escaped(c) {
                    Some(escape) => out.push_str(escape),
                    None => append(&mut out, c.encode_utf8(&mut [0; 4])),
                }
            } else {
                words.push(c);
            }
        }
        flush(&mut out, &mut words);
        out
    }

    /// A symbol a command stands for, or one typed as itself.
    fn symbols(&mut self, text: &str) -> String {
        let text = if text.chars().count() > 1 { lookup_symbol(text).unwrap_or(text) } else { text };
        let mut out = String::new();
        for c in text.chars() {
            match symbol(c).or_else(|| escaped(c)) {
                Some(command) => append(&mut out, command),
                None => out.push(c),
            }
        }
        out
    }

    fn row(&mut self, nodes: &[EqNode]) -> Option<String> {
        let mut out = String::new();
        let mut at = 0;
        while let Some(node) = nodes.get(at) {
            at += 1;
            // The engine marks each letter after `rm` on its own.
            if let EqNode::FontStyle { style, body } = node {
                let outer = self.style.replace(*style);
                let mut inner = self.node(body)?;
                while let Some(EqNode::FontStyle { style: next, body }) = nodes.get(at) {
                    if next != style {
                        break;
                    }
                    append(&mut inner, &self.node(body)?);
                    at += 1;
                }
                self.style = outer;
                append(&mut out, &if outer == Some(*style) { inner } else { styled(*style, &inner) });
                continue;
            }
            append(&mut out, &self.node(node)?);
        }
        Some(out)
    }

    fn rows(&mut self, rows: &[EqNode]) -> Option<String> {
        let rows: Option<Vec<String>> = rows.iter().map(|row| self.node(row)).collect();
        Some(rows?.join(" \\\\ "))
    }

    fn scripts(&mut self, sub: Option<&EqNode>, sup: Option<&EqNode>) -> Option<String> {
        let mut out = String::new();
        for (mark, script) in [('_', sub), ('^', sup)] {
            if let Some(script) = script {
                out.push_str(&format!("{mark}{{{}}}", self.node(script)?.trim()));
            }
        }
        Some(out)
    }

    fn base(&mut self, base: &EqNode) -> Option<String> {
        let written = self.node(base)?;
        // A script stands on the last letter of a word there as here.
        let grouped = matches!(
            base,
            EqNode::Empty
                | EqNode::Row(_)
                | EqNode::Group(_)
                | EqNode::Superscript { .. }
                | EqNode::Subscript { .. }
                | EqNode::SubSup { .. }
                | EqNode::LeftScripts { .. }
        );
        Some(if grouped && written.chars().count() != 1 { format!("{{{written}}}") } else { written })
    }

    fn node(&mut self, node: &EqNode) -> Option<String> {
        Some(match node {
            EqNode::Row(nodes) => self.row(nodes)?,
            EqNode::Group(body) => match &**body {
                EqNode::Empty => "{}".to_owned(),
                body => self.node(body)?,
            },
            EqNode::Text(text) => self.text(text),
            EqNode::Number(text) => {
                self.count(text);
                text.clone()
            }
            EqNode::Symbol(text) => {
                if text.len() == 1 {
                    self.count(text);
                }
                self.symbols(text)
            }
            EqNode::MathSymbol(text) => self.symbols(text),
            EqNode::Function(name) => function(name),
            EqNode::Fraction { numer, denom } => format!("\\frac{{{}}}{{{}}}", self.node(numer)?.trim(), self.node(denom)?.trim()),
            EqNode::Atop { top, bottom } => format!("\\substack{{{} \\\\ {}}}", self.node(top)?.trim(), self.node(bottom)?.trim()),
            EqNode::Binomial { top, bottom } => format!("\\binom{{{}}}{{{}}}", self.node(top)?.trim(), self.node(bottom)?.trim()),
            EqNode::Sqrt { body, .. } if **body == EqNode::Empty => return None,
            EqNode::Sqrt { index: None, body } => format!("\\sqrt{{{}}}", self.node(body)?.trim()),
            EqNode::Sqrt { index: Some(index), body } => format!("\\sqrt[{}]{{{}}}", self.node(index)?.trim(), self.node(body)?.trim()),
            EqNode::Superscript { base, sup } => self.base(base)? + &self.scripts(None, Some(sup))?,
            EqNode::Subscript { base, sub } => self.base(base)? + &self.scripts(Some(sub), None)?,
            EqNode::SubSup { base, sub, sup } => self.base(base)? + &self.scripts(Some(sub), Some(sup))?,
            EqNode::LeftScripts { base, sub, sup } => format!("{{}}{}{}", self.scripts(sub.as_deref(), sup.as_deref())?, self.base(base)?),
            EqNode::BigOp { symbol, sub, sup } => big_operator(symbol)?.to_owned() + &self.scripts(sub.as_deref(), sup.as_deref())?,
            EqNode::Limit { is_upper, sub } => {
                let name = if *is_upper { "\\operatorname*{Lim}" } else { "\\lim" };
                name.to_owned() + &self.scripts(sub.as_deref(), None)?
            }
            EqNode::Matrix { rows, style } => {
                let name = match style {
                    MatrixStyle::Plain => "matrix",
                    MatrixStyle::Paren => "pmatrix",
                    MatrixStyle::Bracket => "bmatrix",
                    MatrixStyle::Vert => "vmatrix",
                    MatrixStyle::Ladder | MatrixStyle::ShortLadder => return None,
                };
                let rows: Option<Vec<String>> = rows
                    .iter()
                    .map(|row| {
                        let cells: Option<Vec<String>> = row.iter().map(|cell| self.node(cell).map(|cell| cell.trim().to_owned())).collect();
                        Some(cells?.join(" & "))
                    })
                    .collect();
                format!("\\begin{{{name}}}{}\\end{{{name}}}", rows?.join(" \\\\ "))
            }
            EqNode::Cases { rows } => format!("\\begin{{cases}}{}\\end{{cases}}", self.rows(rows)?),
            EqNode::Pile { rows, align } => {
                let column = match align {
                    PileAlign::Center => 'c',
                    PileAlign::Left => 'l',
                    PileAlign::Right => 'r',
                };
                format!("\\begin{{array}}{{{column}}}{}\\end{{array}}", self.rows(rows)?)
            }
            EqNode::EqAlign { rows, alignment_marks } => {
                let mut lines = Vec::new();
                for (at, (left, right)) in rows.iter().enumerate() {
                    let left = self.node(left)?;
                    let right = self.node(right)?;
                    let mark = if alignment_marks.get(at) == Some(&true) || !right.is_empty() { " & " } else { "" };
                    lines.push(format!("{}{mark}{}", left.trim(), right.trim()));
                }
                while lines.len() > 1 && lines.last().is_some_and(String::is_empty) {
                    lines.pop();
                }
                format!("\\begin{{aligned}}{}\\end{{aligned}}", lines.join(" \\\\ "))
            }
            EqNode::Rel { arrow, over, under } => {
                let arrow = self.symbols(arrow);
                let over = self.node(over)?;
                let stacked = format!("\\overset{{{}}}{{{arrow}}}", over.trim());
                match under {
                    Some(under) => format!("\\underset{{{}}}{{{stacked}}}", self.node(under)?.trim()),
                    None => stacked,
                }
            }
            EqNode::LongDiv { .. } => return None,
            EqNode::Paren { left, right, body } => {
                let body = self.node(body)?;
                format!("\\left{} {} \\right{}", delimiter(left)?, body.trim(), delimiter(right)?)
            }
            EqNode::Decoration { kind, body } => decorated(*kind, self.node(body)?.trim()),
            EqNode::FontStyle { style, body } => {
                let outer = self.style.replace(*style);
                let body = self.node(body)?;
                self.style = outer;
                if outer == Some(*style) { body } else { styled(*style, &body) }
            }
            EqNode::Color { body, .. } => self.node(body)?,
            EqNode::Space(SpaceKind::Normal | SpaceKind::Tab | SpaceKind::AlignmentSeparator) => "~".to_owned(),
            EqNode::Space(SpaceKind::Thin) => "\\,".to_owned(),
            EqNode::Newline => " \\\\ ".to_owned(),
            EqNode::Quoted(text) => {
                self.count(text);
                let text: String = text.chars().map(|c| escaped(c).filter(|_| !matches!(c, '~' | '^' | '\\')).map_or(c.to_string(), str::to_owned)).collect();
                format!("\\text{{{text}}}")
            }
            EqNode::Empty => String::new(),
        })
    }
}

fn styled(style: FontStyleKind, body: &str) -> String {
    let command = match style {
        FontStyleKind::Italic => return body.to_owned(),
        // A letter outside ASCII is upright text already.
        _ if body.starts_with("\\text{") && body.ends_with('}') && body.matches('{').count() == 1 => return body.to_owned(),
        FontStyleKind::Roman => "mathrm",
        FontStyleKind::Bold => "mathbf",
        FontStyleKind::Blackboard => "mathbb",
        FontStyleKind::Calligraphy => "mathcal",
        FontStyleKind::Fraktur => "mathfrak",
        FontStyleKind::SansSerif => "mathsf",
        FontStyleKind::Monospace => "mathtt",
    };
    format!("\\{command}{{{body}}}")
}

fn decorated(kind: DecoKind, body: &str) -> String {
    let command = match kind {
        DecoKind::Box => "boxed",
        DecoKind::Hat => "hat",
        DecoKind::Check => "check",
        DecoKind::Tilde => "tilde",
        DecoKind::Acute => "acute",
        DecoKind::Grave => "grave",
        DecoKind::Dot => "dot",
        DecoKind::DDot => "ddot",
        DecoKind::Bar | DecoKind::Overline => "overline",
        DecoKind::Vec => "overrightarrow",
        DecoKind::Dyad => "overleftrightarrow",
        DecoKind::Under | DecoKind::Underline => "underline",
        DecoKind::Arch => "overset{\\frown}",
        DecoKind::StrikeThrough => "not",
    };
    format!("\\{command}{{{body}}}")
}

fn function(name: &str) -> String {
    match name {
        "sin" | "cos" | "tan" | "cot" | "sec" | "csc" | "arcsin" | "arccos" | "arctan" | "sinh" | "cosh" | "tanh" | "coth" | "log" | "ln" | "lg" | "exp"
        | "det" | "dim" | "ker" | "hom" | "arg" | "deg" | "gcd" | "max" | "min" | "sup" | "inf" | "lim" | "Pr" => format!("\\{name}"),
        "lim sup" => "\\limsup".to_owned(),
        "lim inf" => "\\liminf".to_owned(),
        other => format!("\\operatorname{{{other}}}"),
    }
}

fn big_operator(symbol: &str) -> Option<&'static str> {
    Some(match symbol {
        "∫" => "\\int",
        "∬" => "\\iint",
        "∭" => "\\iiint",
        "∮" => "\\oint",
        "∯" => "\\oiint",
        "∰" => "\\oiiint",
        "∑" | "Σ" => "\\sum",
        "∏" => "\\prod",
        "∐" => "\\coprod",
        "∪" => "\\bigcup",
        "∩" => "\\bigcap",
        "⊔" => "\\bigsqcup",
        "⊓" => "\\sqcap",
        "⊎" => "\\biguplus",
        "⋀" => "\\bigwedge",
        "⋁" => "\\bigvee",
        "⊕" => "\\oplus",
        "⊗" => "\\otimes",
        "⊙" => "\\odot",
        "⊖" => "\\ominus",
        "⊘" => "\\oslash",
        _ => return None,
    })
}

fn delimiter(text: &str) -> Option<&'static str> {
    Some(match text {
        "" => ".",
        "(" => "(",
        ")" => ")",
        "[" => "[",
        "]" => "]",
        "{" => "\\{",
        "}" => "\\}",
        "|" => "|",
        "‖" => "\\|",
        "⌈" => "\\lceil",
        "⌉" => "\\rceil",
        "⌊" => "\\lfloor",
        "⌋" => "\\rfloor",
        "⟨" => "\\langle",
        "⟩" => "\\rangle",
        _ => return None,
    })
}

/// The LaTeX command of a mathematical character. One without a command stands for itself.
fn symbol(c: char) -> Option<&'static str> {
    Some(match c {
        'α' => "\\alpha",
        'β' => "\\beta",
        'γ' => "\\gamma",
        'δ' => "\\delta",
        'ε' => "\\varepsilon",
        'ϵ' => "\\epsilon",
        'ζ' => "\\zeta",
        'η' => "\\eta",
        'θ' => "\\theta",
        'ϑ' => "\\vartheta",
        'ι' => "\\iota",
        'κ' => "\\kappa",
        'λ' => "\\lambda",
        'μ' => "\\mu",
        'ν' => "\\nu",
        'ξ' => "\\xi",
        'π' => "\\pi",
        'ϖ' => "\\varpi",
        'ρ' => "\\rho",
        'ϱ' => "\\varrho",
        'σ' => "\\sigma",
        'ς' => "\\varsigma",
        'τ' => "\\tau",
        'υ' => "\\upsilon",
        'φ' => "\\varphi",
        'ϕ' => "\\phi",
        'χ' => "\\chi",
        'ψ' => "\\psi",
        'ω' => "\\omega",
        'ο' => "o",
        'Γ' => "\\Gamma",
        'Δ' => "\\Delta",
        'Θ' => "\\Theta",
        'Λ' => "\\Lambda",
        'Ξ' => "\\Xi",
        'Π' => "\\Pi",
        'Σ' => "\\Sigma",
        'Υ' | 'ϒ' => "\\Upsilon",
        'Φ' => "\\Phi",
        'Ψ' => "\\Psi",
        'Ω' => "\\Omega",
        'Α' => "\\mathrm{A}",
        'Β' => "\\mathrm{B}",
        'Ε' => "\\mathrm{E}",
        'Ζ' => "\\mathrm{Z}",
        'Η' => "\\mathrm{H}",
        'Ι' => "\\mathrm{I}",
        'Κ' => "\\mathrm{K}",
        'Μ' => "\\mathrm{M}",
        'Ν' => "\\mathrm{N}",
        'Ο' => "\\mathrm{O}",
        'Ρ' => "\\mathrm{P}",
        'Τ' => "\\mathrm{T}",
        'Χ' => "\\mathrm{X}",
        '∫' => "\\int",
        '∬' => "\\iint",
        '∭' => "\\iiint",
        '∮' => "\\oint",
        '∯' => "\\oiint",
        '∰' => "\\oiiint",
        '∑' => "\\sum",
        '∏' => "\\prod",
        '∐' => "\\coprod",
        '∞' => "\\infty",
        'ℵ' => "\\aleph",
        'ℏ' => "\\hbar",
        'ı' => "\\imath",
        'ȷ' => "\\jmath",
        'ℓ' => "\\ell",
        '℘' => "\\wp",
        'ℑ' => "\\Im",
        'ℜ' => "\\Re",
        'Å' => "\\mathring{A}",
        '⋯' => "\\cdots",
        '…' => "\\ldots",
        '⋮' => "\\vdots",
        '⋱' => "\\ddots",
        '△' => "\\triangle",
        '▽' => "\\triangledown",
        '∠' => "\\angle",
        '∡' => "\\measuredangle",
        '∢' => "\\sphericalangle",
        '⊥' => "\\perp",
        '⊤' => "\\top",
        'ℒ' => "\\mathcal{L}",
        '°' => "^{\\circ}",
        '℃' => "^{\\circ}\\mathrm{C}",
        '℉' => "^{\\circ}\\mathrm{F}",
        '′' => "'",
        '♯' => "\\sharp",
        '×' => "\\times",
        '÷' => "\\div",
        '±' => "\\pm",
        '∓' => "\\mp",
        '⋅' | '·' => "\\cdot",
        '∘' => "\\circ",
        '∙' => "\\bullet",
        '∗' => "\\ast",
        '★' => "\\star",
        '⊞' => "\\boxplus",
        '≠' => "\\neq",
        '≤' => "\\leq",
        '≥' => "\\geq",
        '≪' => "\\ll",
        '≫' => "\\gg",
        '⋘' => "\\lll",
        '⋙' => "\\ggg",
        '≈' => "\\approx",
        '∼' => "\\sim",
        '≃' => "\\simeq",
        '≅' => "\\cong",
        '≡' => "\\equiv",
        '≍' => "\\asymp",
        '≐' => "\\doteq",
        '∝' => "\\propto",
        '∪' => "\\cup",
        '∩' => "\\cap",
        '⊂' => "\\subset",
        '⊃' => "\\supset",
        '⊆' => "\\subseteq",
        '⊇' => "\\supseteq",
        '⊏' => "\\sqsubset",
        '⊐' => "\\sqsupset",
        '⊑' => "\\sqsubseteq",
        '⊒' => "\\sqsupseteq",
        '∈' => "\\in",
        '∉' => "\\notin",
        '∋' => "\\ni",
        '≺' => "\\prec",
        '≻' => "\\succ",
        '∀' => "\\forall",
        '∃' => "\\exists",
        '∄' => "\\nexists",
        '¬' => "\\neg",
        '∧' => "\\wedge",
        '∨' => "\\vee",
        '⊻' => "\\veebar",
        '∂' => "\\partial",
        '∇' => "\\nabla",
        '∅' => "\\emptyset",
        '∴' => "\\therefore",
        '∵' => "\\because",
        '⊢' => "\\vdash",
        '⊣' => "\\dashv",
        '⊨' => "\\models",
        '†' => "\\dagger",
        '‡' => "\\ddagger",
        '○' => "\\bigcirc",
        '◇' | '⋄' => "\\diamond",
        '⊕' => "\\oplus",
        '⊗' => "\\otimes",
        '←' => "\\leftarrow",
        '→' => "\\rightarrow",
        '↑' => "\\uparrow",
        '↓' => "\\downarrow",
        '↔' => "\\leftrightarrow",
        '↕' => "\\updownarrow",
        '⇐' => "\\Leftarrow",
        '⇒' => "\\Rightarrow",
        '⇑' => "\\Uparrow",
        '⇓' => "\\Downarrow",
        '⇔' => "\\Leftrightarrow",
        '⇕' => "\\Updownarrow",
        '↖' => "\\nwarrow",
        '↗' => "\\nearrow",
        '↙' => "\\swarrow",
        '↘' => "\\searrow",
        '↦' => "\\mapsto",
        '↩' => "\\hookleftarrow",
        '↪' => "\\hookrightarrow",
        '⟶' => "\\longrightarrow",
        '⟵' => "\\longleftarrow",
        '⟹' => "\\Longrightarrow",
        '⟸' => "\\Longleftarrow",
        '⟼' => "\\longmapsto",
        '‖' => "\\|",
        '⌈' => "\\lceil",
        '⌉' => "\\rceil",
        '⌊' => "\\lfloor",
        '⌋' => "\\rfloor",
        '⟨' => "\\langle",
        '⟩' => "\\rangle",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::latex;

    #[track_caller]
    fn is(script: &str, expected: &str) {
        assert_eq!(latex(script).as_deref(), Some(expected), "{script}");
    }

    #[test]
    fn fractions_roots_and_scripts() {
        is("{1} over {3}", "\\frac{1}{3}");
        is("sqrt {3} of {5}", "\\sqrt[3]{5}");
        is("sqrt {x+1}", "\\sqrt{x+1}");
        is("sqrt {3} of {5} times 25^{{1} over {3}}`", "\\sqrt[3]{5}\\times25^{\\frac{1}{3}}");
        is("x^2 + y_1", "x^{2}+y_{1}");
        is("a_{n+1}^{2}", "a_{n+1}^{2}");
    }

    #[test]
    fn operators_limits_and_functions() {
        is("sum _{k=1} ^{n} a_k", "\\sum_{k=1}^{n}a_{k}");
        is("int _{0} ^{1} f(x)dx", "\\int_{0}^{1}f(x)dx");
        is("lim _{x -> 0} {sin x} over {x}", "\\lim_{x\\rightarrow0}\\frac{\\sin x}{x}");
        is("log _{2} 8", "\\log_{2}8");
    }

    #[test]
    fn brackets_and_blocks() {
        is("LEFT ( {a} over {b} RIGHT )", "\\left( \\frac{a}{b} \\right)");
        is("LEFT { x RIGHT }", "\\left\\{ x \\right\\}");
        is("{pmatrix{a & b # c & d}}", "\\begin{pmatrix}a & b \\\\ c & d\\end{pmatrix}");
        is("cases{eqalign{x&=1#y&=2}}", "\\begin{cases}\\begin{aligned}x & =1 \\\\ y & =2\\end{aligned}\\end{cases}");
    }

    #[test]
    fn letters_symbols_and_styles() {
        is("alpha TIMES beta", "\\alpha\\times\\beta");
        is("alpha x", "\\alpha x");
        is("a``b", "a\\,\\,b");
        is("rm ABC", "\\mathrm{ABC}");
        is("{rm {P`}}", "\\mathrm{P\\,}");
        is("a != 3", "a\\neq3");
        is("ax^2", "ax^{2}");
        is("{a+b}^2", "{a+b}^{2}");
        is("`x``", "x");
        is("bar {AB}", "\\overline{AB}");
        is("\"넓이\" = 3", "\\text{넓이}=3");
        is("넓이 = 3", "\\text{넓이}=3");
    }

    #[test]
    fn a_script_that_is_not_fully_understood_has_no_latex() {
        for script in ["", "{1 over", "LEFT ( x", "LONGDIV{3}{12}{36}", "over {3} {", "LADDER{2&4#1&2}"] {
            assert_eq!(latex(script), None, "{script}");
        }
    }

    #[test]
    fn hostile_nesting_ends_without_latex() {
        assert_eq!(latex(&format!("{}x{}", "{".repeat(5000), "}".repeat(5000))), None);
        assert_eq!(latex(&"sqrt ".repeat(5000)), None);
    }
}
