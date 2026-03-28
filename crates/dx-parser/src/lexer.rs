//! Lexer for dx (Python superset).
//!
//! Tokenizes Python source with dx extensions:
//! - `perform` keyword
//! - `d` soft keyword (in `d expr / d var` pattern)
//! - `Tensor[m, n]` type annotations (handled by parser, not lexer)
//! - `@effect`, `@handler`, `@smooth_primitive` decorators (regular decorators)
//!
//! Handles Python indentation (INDENT/DEDENT tokens) for significant whitespace.

use dx_ir::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    // Literals
    Int,
    Float,
    String,
    FStringStart,
    FStringEnd,
    FStringMid,     // literal part between { }
    FStringFormatSpec, // format spec after : in {expr:.4f}
    Bytes,
    True,
    False,
    NoneLit,

    // Identifiers & keywords
    Ident,
    // Python keywords
    And, As, Assert, Async, Await, Break, Class, Continue,
    Def, Del, Elif, Else, Except, Finally, For, From,
    Global, If, Import, In, Is, Lambda, Nonlocal, Not,
    Or, Pass, Raise, Return, Try, While, With, Yield,
    // dx keywords
    Perform,
    Resume,
    Rewrite,
    Comptime,
    Where,

    // Operators
    Plus, Minus, Star, Slash, DoubleSlash, Percent, DoubleStar,
    At,             // @ (matmul + decorator)
    Eq, NotEq, Lt, Gt, LtEq, GtEq,
    Assign,         // =
    PlusAssign, MinusAssign, StarAssign, SlashAssign,
    DoubleStarAssign, DoubleSlashAssign, PercentAssign, AtAssign,
    AmpAssign, PipeAssign, CaretAssign, LShiftAssign, RShiftAssign,
    Amp, Pipe, Caret, Tilde, LShift, RShift,
    ColonAssign,    // := (walrus)
    Arrow,          // ->
    Dot,
    Ellipsis,       // ...

    // Delimiters
    LParen, RParen,
    LBracket, RBracket,
    LBrace, RBrace,
    Comma, Colon, Semi,
    Backslash,      // line continuation

    // Structure
    Newline,
    Indent,
    Dedent,
    Eof,

    // Comments
    Comment,

    // Error
    Error,
}

pub struct Lexer<'a> {
    source: &'a str,
    bytes: &'a [u8],
    pos: usize,
    file_id: u32,
    tokens: Vec<Token>,
    indent_stack: Vec<usize>,
    at_line_start: bool,
    paren_depth: usize,  // track ( [ { nesting — no INDENT/DEDENT inside
}

impl<'a> Lexer<'a> {
    pub fn new(source: &'a str, file_id: u32) -> Self {
        Self {
            source,
            bytes: source.as_bytes(),
            pos: 0,
            file_id,
            tokens: Vec::new(),
            indent_stack: vec![0],
            at_line_start: true,
            paren_depth: 0,
        }
    }

    pub fn tokenize(mut self) -> Vec<Token> {
        while self.pos < self.bytes.len() {
            if self.at_line_start && self.paren_depth == 0 {
                self.handle_indentation();
                self.at_line_start = false;
            }
            self.skip_spaces();
            if self.pos >= self.bytes.len() {
                break;
            }
            match self.bytes[self.pos] {
                b'\n' => {
                    if self.paren_depth == 0 {
                        let start = self.pos;
                        self.pos += 1;
                        self.emit(TokenKind::Newline, start, self.pos);
                        self.at_line_start = true;
                    } else {
                        self.pos += 1; // skip newlines inside parens
                        // Continuation lines inside parens ignore indentation
                        // entirely, so don't let the next token trigger
                        // mid-line indentation handling when the paren closes.
                        self.at_line_start = false;
                    }
                }
                b'\r' => {
                    self.pos += 1;
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b'\n' {
                        self.pos += 1;
                    }
                    if self.paren_depth == 0 {
                        self.emit(TokenKind::Newline, self.pos - 1, self.pos);
                        self.at_line_start = true;
                    } else {
                        self.at_line_start = false;
                    }
                }
                b'#' => {
                    let start = self.pos;
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                    self.emit(TokenKind::Comment, start, self.pos);
                }
                b'\\' => {
                    // Line continuation
                    self.pos += 1;
                    // Skip \n or \r\n
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b'\r' {
                        self.pos += 1;
                    }
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b'\n' {
                        self.pos += 1;
                    }
                    // Don't set at_line_start — continuation
                }
                b'0'..=b'9' => self.lex_number(),
                b'"' | b'\'' => self.lex_string(),
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.lex_ident_or_keyword(),
                b'(' => { self.paren_depth += 1; self.single(TokenKind::LParen); }
                b')' => { if self.paren_depth > 0 { self.paren_depth -= 1; } self.single(TokenKind::RParen); }
                b'[' => { self.paren_depth += 1; self.single(TokenKind::LBracket); }
                b']' => { if self.paren_depth > 0 { self.paren_depth -= 1; } self.single(TokenKind::RBracket); }
                b'{' => { self.paren_depth += 1; self.single(TokenKind::LBrace); }
                b'}' => { if self.paren_depth > 0 { self.paren_depth -= 1; } self.single(TokenKind::RBrace); }
                b',' => self.single(TokenKind::Comma),
                b';' => self.single(TokenKind::Semi),
                b'~' => self.single(TokenKind::Tilde),
                _ => self.lex_operator(),
            }
        }

        // Emit final DEDENT tokens
        while self.indent_stack.len() > 1 {
            self.indent_stack.pop();
            self.emit(TokenKind::Dedent, self.pos, self.pos);
        }
        // Ensure file ends with NEWLINE
        if self.tokens.last().map_or(true, |t| t.kind != TokenKind::Newline) {
            self.emit(TokenKind::Newline, self.pos, self.pos);
        }
        self.emit(TokenKind::Eof, self.pos, self.pos);
        self.tokens
    }

    fn handle_indentation(&mut self) {
        let mut indent = 0;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' => { indent += 1; self.pos += 1; }
                b'\t' => { indent += 8; self.pos += 1; } // tab = 8 spaces
                b'\n' | b'\r' => return, // blank line — skip
                b'#' => return, // comment line — skip indentation handling
                _ => break,
            }
        }
        if self.pos >= self.bytes.len() {
            return;
        }

        let current_indent = *self.indent_stack.last().unwrap();
        if indent > current_indent {
            self.indent_stack.push(indent);
            self.emit(TokenKind::Indent, self.pos, self.pos);
        } else if indent < current_indent {
            while self.indent_stack.len() > 1 && *self.indent_stack.last().unwrap() > indent {
                self.indent_stack.pop();
                self.emit(TokenKind::Dedent, self.pos, self.pos);
            }
        }
    }

    fn skip_spaces(&mut self) {
        while self.pos < self.bytes.len() && (self.bytes[self.pos] == b' ' || self.bytes[self.pos] == b'\t') {
            self.pos += 1;
        }
    }

    fn skip_whitespace_no_newline(&mut self) {
        while self.pos < self.bytes.len() && (self.bytes[self.pos] == b' ' || self.bytes[self.pos] == b'\t') {
            self.pos += 1;
        }
    }

    /// Lex a single token from current position (used inside f-string expressions).
    fn lex_one_token(&mut self) {
        if self.pos >= self.bytes.len() { return; }
        match self.bytes[self.pos] {
            b'\n' | b'\r' => { self.pos += 1; }
            b'0'..=b'9' => self.lex_number(),
            b'"' | b'\'' => self.lex_string(),
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.lex_ident_or_keyword(),
            b'(' => { self.paren_depth += 1; self.single(TokenKind::LParen); }
            b')' => { if self.paren_depth > 0 { self.paren_depth -= 1; } self.single(TokenKind::RParen); }
            b'[' => { self.paren_depth += 1; self.single(TokenKind::LBracket); }
            b']' => { if self.paren_depth > 0 { self.paren_depth -= 1; } self.single(TokenKind::RBracket); }
            b',' => self.single(TokenKind::Comma),
            b';' => self.single(TokenKind::Semi),
            b'~' => self.single(TokenKind::Tilde),
            _ => self.lex_operator(),
        }
    }

    fn lex_number(&mut self) {
        let start = self.pos;
        let mut is_float = false;

        // Handle 0x, 0o, 0b prefixes
        if self.bytes[self.pos] == b'0' && self.pos + 1 < self.bytes.len() {
            match self.bytes[self.pos + 1] {
                b'x' | b'X' => { self.pos += 2; while self.pos < self.bytes.len() && (self.bytes[self.pos].is_ascii_hexdigit() || self.bytes[self.pos] == b'_') { self.pos += 1; } self.emit(TokenKind::Int, start, self.pos); return; }
                b'o' | b'O' => { self.pos += 2; while self.pos < self.bytes.len() && (self.bytes[self.pos] >= b'0' && self.bytes[self.pos] <= b'7' || self.bytes[self.pos] == b'_') { self.pos += 1; } self.emit(TokenKind::Int, start, self.pos); return; }
                b'b' | b'B' => { self.pos += 2; while self.pos < self.bytes.len() && (self.bytes[self.pos] == b'0' || self.bytes[self.pos] == b'1' || self.bytes[self.pos] == b'_') { self.pos += 1; } self.emit(TokenKind::Int, start, self.pos); return; }
                _ => {}
            }
        }

        while self.pos < self.bytes.len() && (self.bytes[self.pos].is_ascii_digit() || self.bytes[self.pos] == b'_') {
            self.pos += 1;
        }
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' && self.pos + 1 < self.bytes.len() && self.bytes[self.pos + 1].is_ascii_digit() {
            is_float = true;
            self.pos += 1;
            while self.pos < self.bytes.len() && (self.bytes[self.pos].is_ascii_digit() || self.bytes[self.pos] == b'_') {
                self.pos += 1;
            }
        }
        // Exponent
        if self.pos < self.bytes.len() && (self.bytes[self.pos] == b'e' || self.bytes[self.pos] == b'E') {
            is_float = true;
            self.pos += 1;
            if self.pos < self.bytes.len() && (self.bytes[self.pos] == b'+' || self.bytes[self.pos] == b'-') {
                self.pos += 1;
            }
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        self.emit(if is_float { TokenKind::Float } else { TokenKind::Int }, start, self.pos);
    }

    fn lex_string(&mut self) {
        let start = self.pos;
        let quote = self.bytes[self.pos];

        // Check for triple-quoted string
        let triple = self.pos + 2 < self.bytes.len()
            && self.bytes[self.pos + 1] == quote
            && self.bytes[self.pos + 2] == quote;

        if triple {
            self.pos += 3;
            while self.pos + 2 < self.bytes.len() {
                if self.bytes[self.pos] == quote && self.bytes[self.pos + 1] == quote && self.bytes[self.pos + 2] == quote {
                    self.pos += 3;
                    self.emit(TokenKind::String, start, self.pos);
                    return;
                }
                if self.bytes[self.pos] == b'\\' { self.pos += 1; }
                self.pos += 1;
            }
            self.pos = self.bytes.len();
            self.emit(TokenKind::Error, start, self.pos);
        } else {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos] != quote {
                if self.bytes[self.pos] == b'\\' { self.pos += 1; }
                if self.bytes[self.pos] == b'\n' { break; } // unterminated
                self.pos += 1;
            }
            if self.pos < self.bytes.len() && self.bytes[self.pos] == quote {
                self.pos += 1;
            }
            self.emit(TokenKind::String, start, self.pos);
        }
    }

    fn lex_ident_or_keyword(&mut self) {
        let start = self.pos;

        // Check for combined string prefixes: rf"...", fr"...", rb"...", br"..." and case variants.
        if self.pos + 2 < self.bytes.len() {
            let first = self.bytes[self.pos].to_ascii_lowercase();
            let second = self.bytes[self.pos + 1].to_ascii_lowercase();
            let quote = self.bytes[self.pos + 2];
            if (quote == b'"' || quote == b'\'')
                && matches!(
                    (first, second),
                    (b'r', b'f') | (b'f', b'r') | (b'r', b'b') | (b'b', b'r')
                )
            {
                self.pos += 2;
                if first == b'b' || second == b'b' {
                    self.lex_string();
                    if let Some(tok) = self.tokens.last_mut() {
                        tok.kind = TokenKind::Bytes;
                    }
                } else {
                    self.lex_fstring();
                }
                return;
            }
        }

        // Check for f-string: f"..." or f'...'
        if (self.bytes[self.pos] == b'f' || self.bytes[self.pos] == b'F')
            && self.pos + 1 < self.bytes.len()
            && (self.bytes[self.pos + 1] == b'"' || self.bytes[self.pos + 1] == b'\'')
        {
            self.pos += 1;
            self.lex_fstring();
            return;
        }

        // Check for b-string: b"..." or b'...'
        if (self.bytes[self.pos] == b'b' || self.bytes[self.pos] == b'B')
            && self.pos + 1 < self.bytes.len()
            && (self.bytes[self.pos + 1] == b'"' || self.bytes[self.pos + 1] == b'\'')
        {
            self.pos += 1;
            self.lex_string();
            // Change last token kind to Bytes
            if let Some(tok) = self.tokens.last_mut() {
                tok.kind = TokenKind::Bytes;
            }
            return;
        }

        // Check for r-string: r"..." or r'...'
        if (self.bytes[self.pos] == b'r' || self.bytes[self.pos] == b'R')
            && self.pos + 1 < self.bytes.len()
            && (self.bytes[self.pos + 1] == b'"' || self.bytes[self.pos + 1] == b'\'')
        {
            self.pos += 1;
            self.lex_string();
            return;
        }

        while self.pos < self.bytes.len() && (self.bytes[self.pos].is_ascii_alphanumeric() || self.bytes[self.pos] == b'_') {
            self.pos += 1;
        }
        let text = &self.source[start..self.pos];
        let kind = match text {
            "and" => TokenKind::And,
            "as" => TokenKind::As,
            "assert" => TokenKind::Assert,
            "async" => TokenKind::Async,
            "await" => TokenKind::Await,
            "break" => TokenKind::Break,
            "class" => TokenKind::Class,
            "continue" => TokenKind::Continue,
            "def" => TokenKind::Def,
            "del" => TokenKind::Del,
            "elif" => TokenKind::Elif,
            "else" => TokenKind::Else,
            "except" => TokenKind::Except,
            "finally" => TokenKind::Finally,
            "for" => TokenKind::For,
            "from" => TokenKind::From,
            "global" => TokenKind::Global,
            "if" => TokenKind::If,
            "import" => TokenKind::Import,
            "in" => TokenKind::In,
            "is" => TokenKind::Is,
            "lambda" => TokenKind::Lambda,
            "nonlocal" => TokenKind::Nonlocal,
            "not" => TokenKind::Not,
            "or" => TokenKind::Or,
            "pass" => TokenKind::Pass,
            "raise" => TokenKind::Raise,
            "return" => TokenKind::Return,
            "try" => TokenKind::Try,
            "while" => TokenKind::While,
            "with" => TokenKind::With,
            "yield" => TokenKind::Yield,
            "True" => TokenKind::True,
            "False" => TokenKind::False,
            "None" => TokenKind::NoneLit,
            // dx keywords
            "perform" => TokenKind::Perform,
            "resume" => TokenKind::Resume,
            "rewrite" => TokenKind::Rewrite,
            "comptime" => TokenKind::Comptime,
            "where" => TokenKind::Where,
            _ => TokenKind::Ident,
        };
        self.emit(kind, start, self.pos);
    }

    fn lex_fstring(&mut self) {
        let fstart = self.pos - 1; // include the 'f'
        let quote = self.bytes[self.pos];
        let base_paren_depth = self.paren_depth;
        self.pos += 1; // skip opening quote
        self.emit(TokenKind::FStringStart, fstart, self.pos);

        let mut lit_start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos] != quote {
            if self.bytes[self.pos] == b'{' {
                if self.pos + 1 < self.bytes.len() && self.bytes[self.pos + 1] == b'{' {
                    // Escaped brace {{ — literal {
                    self.pos += 2;
                    continue;
                }
                // Emit literal part before {
                if self.pos > lit_start {
                    self.emit(TokenKind::FStringMid, lit_start, self.pos);
                }
                self.pos += 1; // skip {
                // Lex expression tokens inside {} using normal lexing
                let mut depth = 1;
                while self.pos < self.bytes.len() && depth > 0 {
                    self.skip_whitespace_no_newline();
                    if self.pos >= self.bytes.len() { break; }
                    match self.bytes[self.pos] {
                        b'}' => {
                            depth -= 1;
                            if depth == 0 { self.pos += 1; break; }
                            self.pos += 1;
                        }
                        b'{' => {
                            depth += 1;
                            self.pos += 1;
                        }
                        b'!' if depth == 1
                            && self.pos + 1 < self.bytes.len()
                            && matches!(self.bytes[self.pos + 1], b'r' | b'R' | b's' | b'S' | b'a' | b'A') =>
                        {
                            // Conversion flag like !r / !s / !a.
                            self.pos += 2;
                        }
                        b':' if depth == 1 && self.paren_depth == base_paren_depth => {
                            // Format spec: capture everything from : to } as raw string
                            self.pos += 1; // skip :
                            let spec_start = self.pos;
                            let mut spec_depth = 1;
                            while self.pos < self.bytes.len() && spec_depth > 0 {
                                match self.bytes[self.pos] {
                                    b'{' => { spec_depth += 1; self.pos += 1; }
                                    b'}' => {
                                        spec_depth -= 1;
                                        if spec_depth == 0 { break; } // don't consume }
                                        self.pos += 1;
                                    }
                                    _ => { self.pos += 1; }
                                }
                            }
                            if self.pos > spec_start {
                                self.emit(TokenKind::FStringFormatSpec, spec_start, self.pos);
                            }
                            // depth is still 1, the } will be consumed on next iteration
                        }
                        _ => {
                            // Lex one token normally
                            self.lex_one_token();
                        }
                    }
                }
                lit_start = self.pos;
            } else if self.bytes[self.pos] == b'\\' {
                self.pos += 2;
            } else {
                self.pos += 1;
            }
        }
        // Emit remaining literal
        if self.pos > lit_start {
            self.emit(TokenKind::FStringMid, lit_start, self.pos);
        }
        if self.pos < self.bytes.len() && self.bytes[self.pos] == quote {
            self.pos += 1;
        }
        self.emit(TokenKind::FStringEnd, self.pos - 1, self.pos);
    }

    fn lex_operator(&mut self) {
        let start = self.pos;
        let b = self.bytes[self.pos];
        let next = if self.pos + 1 < self.bytes.len() { self.bytes[self.pos + 1] } else { 0 };

        let (kind, len) = match (b, next) {
            // Two-char operators
            (b'*', b'*') => {
                let third = if self.pos + 2 < self.bytes.len() { self.bytes[self.pos + 2] } else { 0 };
                if third == b'=' { (TokenKind::DoubleStarAssign, 3) } else { (TokenKind::DoubleStar, 2) }
            }
            (b'/', b'/') => {
                let third = if self.pos + 2 < self.bytes.len() { self.bytes[self.pos + 2] } else { 0 };
                if third == b'=' { (TokenKind::DoubleSlashAssign, 3) } else { (TokenKind::DoubleSlash, 2) }
            }
            (b'<', b'<') => {
                let third = if self.pos + 2 < self.bytes.len() { self.bytes[self.pos + 2] } else { 0 };
                if third == b'=' { (TokenKind::LShiftAssign, 3) } else { (TokenKind::LShift, 2) }
            }
            (b'>', b'>') => {
                let third = if self.pos + 2 < self.bytes.len() { self.bytes[self.pos + 2] } else { 0 };
                if third == b'=' { (TokenKind::RShiftAssign, 3) } else { (TokenKind::RShift, 2) }
            }
            (b'!', b'=') => (TokenKind::NotEq, 2),
            (b'=', b'=') => (TokenKind::Eq, 2),
            (b'<', b'=') => (TokenKind::LtEq, 2),
            (b'>', b'=') => (TokenKind::GtEq, 2),
            (b'+', b'=') => (TokenKind::PlusAssign, 2),
            (b'-', b'=') => (TokenKind::MinusAssign, 2),
            (b'*', b'=') => (TokenKind::StarAssign, 2),
            (b'/', b'=') => (TokenKind::SlashAssign, 2),
            (b'%', b'=') => (TokenKind::PercentAssign, 2),
            (b'@', b'=') => (TokenKind::AtAssign, 2),
            (b'&', b'=') => (TokenKind::AmpAssign, 2),
            (b'|', b'=') => (TokenKind::PipeAssign, 2),
            (b'^', b'=') => (TokenKind::CaretAssign, 2),
            (b':', b'=') => (TokenKind::ColonAssign, 2),
            (b'-', b'>') => (TokenKind::Arrow, 2),
            (b'.', b'.') => {
                let third = if self.pos + 2 < self.bytes.len() { self.bytes[self.pos + 2] } else { 0 };
                if third == b'.' { (TokenKind::Ellipsis, 3) } else { (TokenKind::Dot, 1) }
            }
            // Single-char operators
            (b'+', _) => (TokenKind::Plus, 1),
            (b'-', _) => (TokenKind::Minus, 1),
            (b'*', _) => (TokenKind::Star, 1),
            (b'/', _) => (TokenKind::Slash, 1),
            (b'%', _) => (TokenKind::Percent, 1),
            (b'@', _) => (TokenKind::At, 1),
            (b'<', _) => (TokenKind::Lt, 1),
            (b'>', _) => (TokenKind::Gt, 1),
            (b'=', _) => (TokenKind::Assign, 1),
            (b'.', _) => (TokenKind::Dot, 1),
            (b':', _) => (TokenKind::Colon, 1),
            (b'&', _) => (TokenKind::Amp, 1),
            (b'|', _) => (TokenKind::Pipe, 1),
            (b'^', _) => (TokenKind::Caret, 1),
            _ => (TokenKind::Error, 1),
        };
        self.pos += len;
        self.emit(kind, start, self.pos);
    }

    fn single(&mut self, kind: TokenKind) {
        let start = self.pos;
        self.pos += 1;
        self.emit(kind, start, self.pos);
    }

    fn emit(&mut self, kind: TokenKind, start: usize, end: usize) {
        self.tokens.push(Token {
            kind,
            span: Span::new(start as u32, end as u32, self.file_id),
            text: self.source[start..end].to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex(src: &str) -> Vec<(TokenKind, &str)> {
        let tokens = Lexer::new(src, 0).tokenize();
        tokens.iter()
            .filter(|t| t.kind != TokenKind::Newline && t.kind != TokenKind::Eof && t.kind != TokenKind::Comment)
            .map(|t| (t.kind, &src[t.span.start as usize..t.span.end as usize]))
            .collect()
    }

    #[test]
    fn test_basic_tokens() {
        let tokens = lex("x = 42 + 3.14");
        assert_eq!(tokens, vec![
            (TokenKind::Ident, "x"),
            (TokenKind::Assign, "="),
            (TokenKind::Int, "42"),
            (TokenKind::Plus, "+"),
            (TokenKind::Float, "3.14"),
        ]);
    }

    #[test]
    fn test_keywords() {
        let tokens = lex("def if else return for while class import from");
        let kinds: Vec<_> = tokens.iter().map(|(k, _)| *k).collect();
        assert_eq!(kinds, vec![
            TokenKind::Def, TokenKind::If, TokenKind::Else, TokenKind::Return,
            TokenKind::For, TokenKind::While, TokenKind::Class,
            TokenKind::Import, TokenKind::From,
        ]);
    }

    #[test]
    fn test_dx_keyword_perform() {
        let tokens = lex("perform IO.read(path)");
        assert_eq!(tokens[0].0, TokenKind::Perform);
        assert_eq!(tokens[1].0, TokenKind::Ident);  // IO
        assert_eq!(tokens[2].0, TokenKind::Dot);
    }

    #[test]
    fn test_operators() {
        let tokens = lex("a @ b ** c // d := e -> f");
        let kinds: Vec<_> = tokens.iter().map(|(k, _)| *k).collect();
        assert_eq!(kinds, vec![
            TokenKind::Ident, TokenKind::At, TokenKind::Ident,
            TokenKind::DoubleStar, TokenKind::Ident,
            TokenKind::DoubleSlash, TokenKind::Ident,
            TokenKind::ColonAssign, TokenKind::Ident,
            TokenKind::Arrow, TokenKind::Ident,
        ]);
    }

    #[test]
    fn test_string() {
        let tokens = lex(r#""hello world" 'single'"#);
        assert_eq!(tokens.len(), 2);
        assert_eq!(tokens[0].0, TokenKind::String);
        assert_eq!(tokens[1].0, TokenKind::String);
    }

    #[test]
    fn test_raw_fstring_prefixes() {
        let tokens = lex("x = rf'foo {bar}'\ny = fr\"baz {qux}\"");
        let kinds: Vec<_> = tokens.iter().map(|(k, _)| *k).collect();
        assert!(kinds.contains(&TokenKind::FStringStart));
        assert!(kinds.contains(&TokenKind::FStringEnd));
        assert!(!tokens.iter().any(|(k, t)| *k == TokenKind::Ident && (*t == "rf" || *t == "fr")));
    }

    #[test]
    fn test_fstring_conversion_flag() {
        let tokens = lex("x = f'{value!r}'");
        assert!(!tokens.iter().any(|(k, t)| *k == TokenKind::Ident && *t == "r"));
    }

    #[test]
    fn test_fstring_slice_colon_is_not_treated_as_format_spec() {
        let tokens = Lexer::new("x = f\"{obj[:max_string]!r}+{truncated}\"\nelse:\n    pass\n", 0).tokenize();
        assert!(
            !tokens.iter().any(|t| t.kind == TokenKind::FStringFormatSpec),
            "unexpected format spec tokens: {:?}",
            tokens
                .iter()
                .filter(|t| matches!(t.kind, TokenKind::FStringFormatSpec | TokenKind::Else | TokenKind::FStringStart | TokenKind::FStringMid | TokenKind::FStringEnd))
                .map(|t| (t.kind, t.text.clone()))
                .collect::<Vec<_>>()
        );
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Else));
    }

    #[test]
    fn test_fstring_format_spec_still_lexes() {
        let tokens = Lexer::new("x = f\"{value:.2f}\"\n", 0).tokenize();
        assert!(tokens.iter().any(|t| t.kind == TokenKind::FStringFormatSpec));
    }

    #[test]
    fn test_fstring_not_eq_is_not_treated_as_conversion() {
        let tokens = Lexer::new("x = f\" argument{'s' if n != 1 else ''}\"\n", 0).tokenize();
        let kinds: Vec<_> = tokens.iter().map(|t| t.kind).collect();
        assert!(
            kinds.contains(&TokenKind::NotEq),
            "expected NotEq token in f-string expression, got: {:?}",
            tokens
                .iter()
                .map(|t| (t.kind, t.text.clone()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_elif_after_multiline_call_tokens() {
        let src = "if cond:\n    value = call(\n        x,\n        y,\n    )\nelif other:\n    value = 2\n";
        let tokens = Lexer::new(src, 0).tokenize();
        let kinds: Vec<_> = tokens
            .iter()
            .filter(|t| {
                matches!(
                    t.kind,
                    TokenKind::If
                        | TokenKind::Elif
                        | TokenKind::Indent
                        | TokenKind::Dedent
                        | TokenKind::Newline
                )
            })
            .map(|t| t.kind)
            .collect();
        assert!(kinds.contains(&TokenKind::Elif), "kinds: {:?}", kinds);
        let elif_idx = kinds.iter().position(|k| *k == TokenKind::Elif).unwrap();
        assert!(elif_idx > 0);
        assert_eq!(kinds[elif_idx - 1], TokenKind::Dedent, "kinds: {:?}", kinds);
    }

    #[test]
    fn test_indentation() {
        let src = "if True:\n    x = 1\n    y = 2\nz = 3";
        let tokens = Lexer::new(src, 0).tokenize();
        let kinds: Vec<_> = tokens.iter()
            .filter(|t| matches!(t.kind, TokenKind::Indent | TokenKind::Dedent | TokenKind::Ident | TokenKind::Newline))
            .map(|t| t.kind)
            .collect();
        // if True: NEWLINE INDENT x = 1 NEWLINE y = 2 NEWLINE DEDENT z = 3 NEWLINE
        assert!(kinds.contains(&TokenKind::Indent));
        assert!(kinds.contains(&TokenKind::Dedent));
    }

    #[test]
    fn test_matmul_operator() {
        let tokens = lex("w @ x");
        assert_eq!(tokens[1].0, TokenKind::At);
    }

    #[test]
    fn test_tensor_annotation() {
        let tokens = lex("x: Tensor[128, 784]");
        let kinds: Vec<_> = tokens.iter().map(|(k, _)| *k).collect();
        assert_eq!(kinds, vec![
            TokenKind::Ident, TokenKind::Colon, TokenKind::Ident,
            TokenKind::LBracket, TokenKind::Int, TokenKind::Comma,
            TokenKind::Int, TokenKind::RBracket,
        ]);
    }

    #[test]
    fn test_derivative_tokens() {
        // d loss(w, x, y) / d w
        let tokens = lex("d loss(w, x, y) / d w");
        // d is just an Ident (soft keyword — parser handles it)
        assert_eq!(tokens[0].0, TokenKind::Ident);
        assert_eq!(tokens[0].1, "d");
    }

    #[test]
    fn test_hex_oct_bin() {
        let tokens = lex("0xff 0o77 0b1010");
        assert_eq!(tokens.len(), 3);
        assert_eq!(tokens[0].0, TokenKind::Int);
        assert_eq!(tokens[1].0, TokenKind::Int);
        assert_eq!(tokens[2].0, TokenKind::Int);
    }

    #[test]
    fn test_ellipsis() {
        let tokens = lex("...");
        assert_eq!(tokens[0].0, TokenKind::Ellipsis);
    }

    #[test]
    fn test_walrus() {
        let tokens = lex("x := 5");
        assert_eq!(tokens[1].0, TokenKind::ColonAssign);
    }

    #[test]
    fn test_no_newline_inside_parens() {
        let src = "f(\n    a,\n    b\n)";
        let tokens = Lexer::new(src, 0).tokenize();
        // Inside parens, newlines should be suppressed
        let newlines: Vec<_> = tokens.iter().filter(|t| t.kind == TokenKind::Newline).collect();
        // Should only have the final newline + EOF, not the ones inside parens
        assert!(newlines.len() <= 2, "Too many newlines inside parens: {}", newlines.len());
    }

    #[test]
    fn test_no_spurious_indent_dedent_after_multiline_method_signature() {
        let src = "class A:\n    def f(\n        self,\n        *,\n        x: int = 1,\n    ) -> None:\n        ...\nclass B:\n    pass\n";
        let tokens = Lexer::new(src, 0).tokenize();
        let arrow_idx = tokens.iter().position(|t| t.kind == TokenKind::Arrow).unwrap();
        assert_ne!(tokens[arrow_idx - 1].kind, TokenKind::Dedent);

        let mut class_indices = tokens
            .iter()
            .enumerate()
            .filter_map(|(idx, tok)| (tok.kind == TokenKind::Class).then_some(idx));
        let _first_class = class_indices.next().unwrap();
        let second_class = class_indices.next().unwrap();
        assert_eq!(tokens[second_class - 1].kind, TokenKind::Dedent);
        assert_eq!(tokens[second_class - 2].kind, TokenKind::Dedent);
    }
}
