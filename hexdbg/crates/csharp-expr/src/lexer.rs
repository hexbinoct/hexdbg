//! Text to tokens.
//!
//! The lexer is total: it never panics and it never stops at the first problem. It returns
//! the tokens it read *and* the diagnostics it collected, because a watch expression that
//! is half-typed is the normal case in a debugger, and the parser gives a better message
//! when it can see the shape of what follows the mistake.

use crate::diagnostic::Diagnostic;
use crate::span::Span;
use crate::token::{IntSuffix, Keyword, RealKind, Token, TokenKind};

#[derive(Debug, Clone, PartialEq)]
pub struct Lexed {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Lexed {
    pub fn is_ok(&self) -> bool {
        self.diagnostics.is_empty()
    }
}

pub fn lex(text: &str) -> Lexed {
    Lexer::new(text).run()
}

struct Lexer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    tokens: Vec<Token>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Lexer<'a> {
    fn new(text: &'a str) -> Lexer<'a> {
        Lexer { text, bytes: text.as_bytes(), pos: 0, tokens: Vec::new(), diagnostics: Vec::new() }
    }

    fn run(mut self) -> Lexed {
        loop {
            self.skip_trivia();
            let start = self.pos;
            if self.pos >= self.bytes.len() {
                self.tokens.push(Token::new(TokenKind::Eof, Span::new(start, start)));
                break;
            }
            match self.next_token(start) {
                Some(kind) => {
                    let span = Span::new(start, self.pos);
                    self.tokens.push(Token::new(kind, span));
                }
                None => {
                    // next_token recorded a diagnostic and consumed at least one character
                    debug_assert!(self.pos > start, "the lexer must always make progress");
                }
            }
        }
        Lexed { tokens: self.tokens, diagnostics: self.diagnostics }
    }

    fn skip_trivia(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() {
                self.pos += 1;
            } else if b == b'/' && self.peek_byte(1) == Some(b'/') {
                while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                    self.pos += 1;
                }
            } else if b == b'/' && self.peek_byte(1) == Some(b'*') {
                let start = self.pos;
                self.pos += 2;
                loop {
                    if self.pos >= self.bytes.len() {
                        self.error(Span::new(start, self.pos), "unterminated comment");
                        return;
                    }
                    if self.bytes[self.pos] == b'*' && self.peek_byte(1) == Some(b'/') {
                        self.pos += 2;
                        break;
                    }
                    self.pos += 1;
                }
            } else {
                return;
            }
        }
    }

    fn next_token(&mut self, start: usize) -> Option<TokenKind> {
        let b = self.bytes[self.pos];
        match b {
            b'0'..=b'9' => Some(self.number(start)),
            b'"' => self.string_literal(start),
            b'\'' => self.char_literal(start),
            b'@' if self.peek_byte(1) == Some(b'"') => {
                self.pos += 1;
                self.verbatim_string(start)
            }
            b'$' if matches!(self.peek_byte(1), Some(b'"')) => self.interpolated_string(start),
            b'$' => Some(self.pseudo_var(start)),
            b'.' if matches!(self.peek_byte(1), Some(c) if c.is_ascii_digit()) => {
                Some(self.number(start))
            }
            _ => {
                if let Some(kind) = self.punctuation() {
                    return Some(kind);
                }
                let c = self.current_char();
                if c == '_' || c == '@' || is_ident_start(c) {
                    return Some(self.identifier_or_keyword());
                }
                self.pos += c.len_utf8();
                self.error(
                    Span::new(start, self.pos),
                    format!("unexpected character '{c}' in the expression"),
                );
                None
            }
        }
    }

    fn identifier_or_keyword(&mut self) -> TokenKind {
        let verbatim = self.current_char() == '@';
        if verbatim {
            self.pos += 1;
        }
        let name_start = self.pos;
        while self.pos < self.bytes.len() {
            let c = self.current_char();
            if is_ident_continue(c) {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
        let name = &self.text[name_start..self.pos];
        // `@int` is the identifier `int`, never the keyword: that is what the `@` is for.
        if !verbatim {
            if let Some(kw) = Keyword::from_text(name) {
                return TokenKind::Keyword(kw);
            }
        }
        TokenKind::Ident(name.to_string())
    }

    /// `$exception`, `$returnValue`: no debugger's watch window is without them, and they
    /// are not C#, so they are their own token kind rather than an identifier the binder
    /// has to special-case by name.
    fn pseudo_var(&mut self, start: usize) -> TokenKind {
        self.pos += 1; // the '$'
        while self.pos < self.bytes.len() && is_ident_continue(self.current_char()) {
            self.pos += self.current_char().len_utf8();
        }
        let name = &self.text[start..self.pos];
        if name.len() == 1 {
            self.error(Span::new(start, self.pos), "'$' must be followed by a name");
        }
        TokenKind::PseudoVar(name.to_string())
    }

    fn number(&mut self, start: usize) -> TokenKind {
        // hex and binary are integers only
        if self.bytes[self.pos] == b'0' {
            match self.peek_byte(1) {
                Some(b'x') | Some(b'X') => return self.radix_number(start, 16),
                Some(b'b') | Some(b'B') => return self.radix_number(start, 2),
                _ => {}
            }
        }

        let mut is_real = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_digit() || b == b'_' {
                self.pos += 1;
            } else if b == b'.'
                && !is_real
                && matches!(self.peek_byte(1), Some(c) if c.is_ascii_digit())
            {
                is_real = true;
                self.pos += 1;
            } else if (b == b'e' || b == b'E')
                && matches!(self.peek_byte(1), Some(c) if c.is_ascii_digit() || c == b'+' || c == b'-')
            {
                is_real = true;
                self.pos += 2;
            } else {
                break;
            }
        }

        let digits: String =
            self.text[start..self.pos].chars().filter(|c| *c != '_').collect::<String>();

        // the suffix decides the type, and a suffixed literal has its own type in C#
        let suffix_start = self.pos;
        while self.pos < self.bytes.len() && self.current_char().is_ascii_alphabetic() {
            self.pos += 1;
        }
        let suffix = self.text[suffix_start..self.pos].to_ascii_lowercase();

        match suffix.as_str() {
            "m" => return TokenKind::Decimal(digits),
            "f" => return self.real(start, &digits, RealKind::Float),
            "d" => return self.real(start, &digits, RealKind::Double),
            "" if is_real => return self.real(start, &digits, RealKind::Double),
            "" => return self.integer(start, &digits, IntSuffix::None),
            "u" if !is_real => return self.integer(start, &digits, IntSuffix::U),
            "l" if !is_real => return self.integer(start, &digits, IntSuffix::L),
            "ul" | "lu" if !is_real => return self.integer(start, &digits, IntSuffix::UL),
            _ => {}
        }
        self.error(
            Span::new(suffix_start, self.pos),
            format!("'{suffix}' is not a valid suffix for a numeric literal"),
        );
        if is_real {
            self.real(start, &digits, RealKind::Double)
        } else {
            self.integer(start, &digits, IntSuffix::None)
        }
    }

    fn radix_number(&mut self, start: usize, radix: u32) -> TokenKind {
        self.pos += 2;
        let digits_start = self.pos;
        while self.pos < self.bytes.len() {
            let c = self.current_char();
            if c == '_' || c.is_digit(radix) {
                self.pos += 1;
            } else {
                break;
            }
        }
        let digits: String = self.text[digits_start..self.pos].chars().filter(|c| *c != '_').collect();
        let suffix_start = self.pos;
        while self.pos < self.bytes.len() && self.current_char().is_ascii_alphabetic() {
            self.pos += 1;
        }
        let suffix = match self.text[suffix_start..self.pos].to_ascii_lowercase().as_str() {
            "" => IntSuffix::None,
            "u" => IntSuffix::U,
            "l" => IntSuffix::L,
            "ul" | "lu" => IntSuffix::UL,
            other => {
                self.error(
                    Span::new(suffix_start, self.pos),
                    format!("'{other}' is not a valid suffix for a numeric literal"),
                );
                IntSuffix::None
            }
        };
        if digits.is_empty() {
            self.error(Span::new(start, self.pos), "a numeric literal has no digits");
            return TokenKind::Int { value: 0, suffix };
        }
        match u128::from_str_radix(&digits, radix) {
            Ok(value) => TokenKind::Int { value, suffix },
            Err(_) => {
                self.error(Span::new(start, self.pos), "the numeric literal is too large");
                TokenKind::Int { value: 0, suffix }
            }
        }
    }

    fn integer(&mut self, start: usize, digits: &str, suffix: IntSuffix) -> TokenKind {
        match digits.parse::<u128>() {
            Ok(value) => TokenKind::Int { value, suffix },
            Err(_) => {
                self.error(Span::new(start, self.pos), "the numeric literal is too large");
                TokenKind::Int { value: 0, suffix }
            }
        }
    }

    fn real(&mut self, start: usize, digits: &str, kind: RealKind) -> TokenKind {
        match digits.parse::<f64>() {
            Ok(value) => TokenKind::Real { value, kind },
            Err(_) => {
                self.error(Span::new(start, self.pos), "the numeric literal is not a number");
                TokenKind::Real { value: 0.0, kind }
            }
        }
    }

    fn string_literal(&mut self, start: usize) -> Option<TokenKind> {
        self.pos += 1; // the opening quote
        let mut value = String::new();
        loop {
            if self.pos >= self.bytes.len() {
                self.error(Span::new(start, self.pos), "the string literal has no closing quote");
                return Some(TokenKind::Str(value));
            }
            let c = self.current_char();
            match c {
                '"' => {
                    self.pos += 1;
                    return Some(TokenKind::Str(value));
                }
                '\\' => {
                    self.pos += 1;
                    if let Some(ch) = self.escape(start) {
                        value.push(ch);
                    }
                }
                '\n' => {
                    self.error(Span::new(start, self.pos), "the string literal has no closing quote");
                    return Some(TokenKind::Str(value));
                }
                _ => {
                    value.push(c);
                    self.pos += c.len_utf8();
                }
            }
        }
    }

    fn verbatim_string(&mut self, start: usize) -> Option<TokenKind> {
        self.pos += 1; // the opening quote
        let mut value = String::new();
        loop {
            if self.pos >= self.bytes.len() {
                self.error(Span::new(start, self.pos), "the string literal has no closing quote");
                return Some(TokenKind::Str(value));
            }
            let c = self.current_char();
            if c == '"' {
                if self.peek_byte(1) == Some(b'"') {
                    value.push('"');
                    self.pos += 2;
                    continue;
                }
                self.pos += 1;
                return Some(TokenKind::Str(value));
            }
            value.push(c);
            self.pos += c.len_utf8();
        }
    }

    /// The body is kept raw. Its holes are expressions, and parsing them is the parser's
    /// job (M1), by re-entering itself on each hole.
    fn interpolated_string(&mut self, start: usize) -> Option<TokenKind> {
        self.pos += 1; // '$'
        self.pos += 1; // '"'
        let body_start = self.pos;
        let mut depth = 0usize;
        loop {
            if self.pos >= self.bytes.len() {
                self.error(
                    Span::new(start, self.pos),
                    "the interpolated string has no closing quote",
                );
                return Some(TokenKind::InterpolatedStr(self.text[body_start..self.pos].to_string()));
            }
            let c = self.current_char();
            match c {
                // A doubled brace is an escape only in the text; inside a hole `}}` closes two
                // braces (`$"{x switch { _ => 0 }}"`, 2026-10-25).
                '{' if depth == 0 && self.peek_byte(1) == Some(b'{') => self.pos += 2,
                '}' if depth == 0 && self.peek_byte(1) == Some(b'}') => self.pos += 2,
                '{' => {
                    depth += 1;
                    self.pos += 1;
                }
                '}' => {
                    depth = depth.saturating_sub(1);
                    self.pos += 1;
                }
                '\\' => self.pos += 2,
                '"' if depth == 0 => {
                    let body = self.text[body_start..self.pos].to_string();
                    self.pos += 1;
                    return Some(TokenKind::InterpolatedStr(body));
                }
                _ => self.pos += c.len_utf8(),
            }
        }
    }

    fn char_literal(&mut self, start: usize) -> Option<TokenKind> {
        self.pos += 1; // the opening quote
        if self.pos >= self.bytes.len() {
            self.error(Span::new(start, self.pos), "the character literal is empty");
            return Some(TokenKind::Char('\0'));
        }
        let value = if self.current_char() == '\\' {
            self.pos += 1;
            self.escape(start).unwrap_or('\0')
        } else {
            let c = self.current_char();
            self.pos += c.len_utf8();
            c
        };
        if self.pos < self.bytes.len() && self.current_char() == '\'' {
            self.pos += 1;
        } else {
            self.error(Span::new(start, self.pos), "the character literal has no closing quote");
        }
        Some(TokenKind::Char(value))
    }

    fn escape(&mut self, start: usize) -> Option<char> {
        if self.pos >= self.bytes.len() {
            self.error(Span::new(start, self.pos), "the escape sequence is incomplete");
            return None;
        }
        let c = self.current_char();
        self.pos += c.len_utf8();
        Some(match c {
            '0' => '\0',
            'a' => '\u{7}',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\u{b}',
            '\\' => '\\',
            '\'' => '\'',
            '"' => '"',
            // `\u` takes exactly four hex digits; `\x` takes one to four. The difference is
            // why the length is checked rather than assumed: `\u12` is an error in C# and
            // `\x12` is the character 0x12.
            'u' | 'x' => {
                let digits_start = self.pos;
                while self.pos < self.bytes.len()
                    && self.pos - digits_start < 4
                    && self.current_char().is_ascii_hexdigit()
                {
                    self.pos += 1;
                }
                let text = &self.text[digits_start..self.pos];
                if c == 'u' && text.len() != 4 {
                    self.error(
                        Span::new(digits_start, self.pos),
                        "a \\u escape needs exactly four hexadecimal digits",
                    );
                    return None;
                }
                match u32::from_str_radix(text, 16).ok().and_then(char::from_u32) {
                    Some(ch) => ch,
                    None => {
                        self.error(
                            Span::new(digits_start, self.pos),
                            "the escape sequence is not a character",
                        );
                        return None;
                    }
                }
            }
            'U' => {
                let digits_start = self.pos;
                while self.pos < self.bytes.len()
                    && self.pos - digits_start < 8
                    && self.current_char().is_ascii_hexdigit()
                {
                    self.pos += 1;
                }
                let text = &self.text[digits_start..self.pos];
                match u32::from_str_radix(text, 16).ok().and_then(char::from_u32) {
                    Some(ch) => ch,
                    None => {
                        self.error(
                            Span::new(digits_start, self.pos),
                            "the escape sequence is not a character",
                        );
                        return None;
                    }
                }
            }
            other => {
                self.error(
                    Span::new(self.pos - other.len_utf8(), self.pos),
                    format!("'\\{other}' is not an escape sequence"),
                );
                other
            }
        })
    }

    fn punctuation(&mut self) -> Option<TokenKind> {
        use TokenKind::*;
        let rest = &self.text[self.pos..];
        // longest first, so `<<=` is not read as `<` `<=`
        const THREE: &[(&str, &str)] = &[("<<=", "<<="), (">>=", ">>=")];
        for (text, compound) in THREE {
            if rest.starts_with(text) {
                self.pos += text.len();
                return Some(CompoundAssign(compound));
            }
        }
        let two: &[(&str, TokenKind)] = &[
            ("?.", QuestionDot),
            ("?[", QuestionBracket),
            ("??", QuestionQuestion),
            ("=>", FatArrow),
            ("->", Arrow),
            ("::", ColonColon),
            ("==", EqEq),
            ("!=", BangEq),
            ("<=", Le),
            (">=", Ge),
            ("&&", AmpAmp),
            ("||", PipePipe),
            ("<<", Shl),
            // `>>` is deliberately NOT a token. `List<List<int>>` ends in two closing angle
            // brackets, and a lexer that reads them as a shift operator makes the nested
            // generic unparseable. C# solves this the same way round: the parser rejoins two
            // adjacent `>` into a shift, which it can do because it knows whether it is
            // looking at a type. Spans make "adjacent" exact: the first ends where the
            // second starts.
            ("++", PlusPlus),
            ("--", MinusMinus),
            ("+=", CompoundAssign("+=")),
            ("-=", CompoundAssign("-=")),
            ("*=", CompoundAssign("*=")),
            ("/=", CompoundAssign("/=")),
            ("%=", CompoundAssign("%=")),
            ("&=", CompoundAssign("&=")),
            ("|=", CompoundAssign("|=")),
            ("^=", CompoundAssign("^=")),
        ];
        for (text, kind) in two {
            if rest.starts_with(text) {
                self.pos += text.len();
                return Some(kind.clone());
            }
        }
        let one = match self.bytes[self.pos] {
            b'.' => Dot,
            b',' => Comma,
            b':' => Colon,
            b';' => Semicolon,
            b'?' => Question,
            b'(' => LParen,
            b')' => RParen,
            b'[' => LBracket,
            b']' => RBracket,
            b'{' => LBrace,
            b'}' => RBrace,
            b'+' => Plus,
            b'-' => Minus,
            b'*' => Star,
            b'/' => Slash,
            b'%' => Percent,
            b'&' => Amp,
            b'|' => Pipe,
            b'^' => Caret,
            b'!' => Bang,
            b'~' => Tilde,
            b'=' => Eq,
            b'<' => Lt,
            b'>' => Gt,
            _ => return None,
        };
        self.pos += 1;
        Some(one)
    }

    fn current_char(&self) -> char {
        self.text[self.pos..].chars().next().unwrap_or('\0')
    }

    fn peek_byte(&self, ahead: usize) -> Option<u8> {
        self.bytes.get(self.pos + ahead).copied()
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::error(span, message));
    }
}

/// C# identifiers follow the Unicode identifier rules, which `nc-evalnotenglish` is in the
/// suite to keep honest: it asks about locals whose names are not ASCII.
fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_ident_continue(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<TokenKind> {
        let lexed = lex(text);
        assert!(lexed.is_ok(), "{text}: {:?}", lexed.diagnostics);
        lexed.tokens.into_iter().map(|t| t.kind).filter(|k| *k != TokenKind::Eof).collect()
    }

    #[test]
    fn identifiers_and_members() {
        assert_eq!(
            kinds("a.b?.c"),
            vec![
                TokenKind::Ident("a".into()),
                TokenKind::Dot,
                TokenKind::Ident("b".into()),
                TokenKind::QuestionDot,
                TokenKind::Ident("c".into()),
            ]
        );
    }

    #[test]
    fn a_verbatim_identifier_is_not_a_keyword() {
        assert_eq!(kinds("@int"), vec![TokenKind::Ident("int".into())]);
        assert_eq!(kinds("int"), vec![TokenKind::Keyword(Keyword::Int)]);
    }

    #[test]
    fn suffixes_are_kept_because_they_are_the_literal_s_type() {
        assert_eq!(kinds("7"), vec![TokenKind::Int { value: 7, suffix: IntSuffix::None }]);
        assert_eq!(kinds("7u"), vec![TokenKind::Int { value: 7, suffix: IntSuffix::U }]);
        assert_eq!(kinds("8L"), vec![TokenKind::Int { value: 8, suffix: IntSuffix::L }]);
        assert_eq!(kinds("8UL"), vec![TokenKind::Int { value: 8, suffix: IntSuffix::UL }]);
        assert_eq!(
            kinds("10.5f"),
            vec![TokenKind::Real { value: 10.5, kind: RealKind::Float }]
        );
        assert_eq!(
            kinds("10.5d"),
            vec![TokenKind::Real { value: 10.5, kind: RealKind::Double }]
        );
    }

    #[test]
    fn a_decimal_keeps_its_text_rather_than_going_through_f64() {
        assert_eq!(kinds("10.5m"), vec![TokenKind::Decimal("10.5".into())]);
        assert_eq!(
            kinds("79228162514264337593543950335m"),
            vec![TokenKind::Decimal("79228162514264337593543950335".into())]
        );
    }

    #[test]
    fn hex_and_binary_and_separators() {
        assert_eq!(kinds("0xFF"), vec![TokenKind::Int { value: 255, suffix: IntSuffix::None }]);
        assert_eq!(kinds("0b1010"), vec![TokenKind::Int { value: 10, suffix: IntSuffix::None }]);
        assert_eq!(
            kinds("1_000_000"),
            vec![TokenKind::Int { value: 1_000_000, suffix: IntSuffix::None }]
        );
    }

    #[test]
    fn strings_chars_and_escapes() {
        assert_eq!(kinds(r#""test""#), vec![TokenKind::Str("test".into())]);
        assert_eq!(kinds(r#""a\tb\\c""#), vec![TokenKind::Str("a\tb\\c".into())]);
        assert_eq!(kinds(r#"@"a\b""#), vec![TokenKind::Str(r"a\b".into())]);
        assert_eq!(kinds(r#"@"say ""hi""""#), vec![TokenKind::Str(r#"say "hi""#.into())]);
        assert_eq!(kinds("'c'"), vec![TokenKind::Char('c')]);
        assert_eq!(kinds(r"'\n'"), vec![TokenKind::Char('\n')]);
        assert_eq!(kinds(r"'A'"), vec![TokenKind::Char('A')]);
    }

    #[test]
    fn the_pseudo_variables_are_their_own_kind() {
        assert_eq!(kinds("$exception"), vec![TokenKind::PseudoVar("$exception".into())]);
        assert_eq!(kinds("$returnValue"), vec![TokenKind::PseudoVar("$returnValue".into())]);
    }

    #[test]
    fn operators_are_read_longest_first() {
        assert_eq!(kinds("a ?? b"), vec![
            TokenKind::Ident("a".into()),
            TokenKind::QuestionQuestion,
            TokenKind::Ident("b".into())
        ]);
        assert_eq!(kinds("a <<= b"), vec![
            TokenKind::Ident("a".into()),
            TokenKind::CompoundAssign("<<="),
            TokenKind::Ident("b".into())
        ]);
        assert_eq!(kinds("x?[0]"), vec![
            TokenKind::Ident("x".into()),
            TokenKind::QuestionBracket,
            TokenKind::Int { value: 0, suffix: IntSuffix::None },
            TokenKind::RBracket
        ]);
    }

    #[test]
    fn non_ascii_identifiers_lex() {
        // nc-evalnotenglish asks about these
        assert_eq!(kinds("переменная"), vec![TokenKind::Ident("переменная".into())]);
        assert_eq!(kinds("変数"), vec![TokenKind::Ident("変数".into())]);
    }

    #[test]
    fn spans_point_at_what_was_written() {
        let lexed = lex("first + second");
        let spans: Vec<_> = lexed.tokens.iter().map(|t| t.span).collect();
        assert_eq!(spans[0].slice("first + second"), Some("first"));
        assert_eq!(spans[1].slice("first + second"), Some("+"));
        assert_eq!(spans[2].slice("first + second"), Some("second"));
    }

    #[test]
    fn a_bad_character_is_reported_and_lexing_continues() {
        let lexed = lex("a # b");
        assert_eq!(lexed.diagnostics.len(), 1);
        assert!(lexed.diagnostics[0].message.contains('#'));
        // the tokens either side are still there: a half-typed watch is the normal case
        assert!(matches!(lexed.tokens[0].kind, TokenKind::Ident(_)));
        assert!(matches!(lexed.tokens[1].kind, TokenKind::Ident(_)));
    }

    #[test]
    fn an_unterminated_string_reports_once_and_stops() {
        let lexed = lex("\"abc");
        assert_eq!(lexed.diagnostics.len(), 1);
        assert_eq!(lexed.tokens[0].kind, TokenKind::Str("abc".into()));
    }

    #[test]
    fn the_lexer_always_terminates() {
        // every byte value, alone and doubled, must not hang or panic
        for b in 0u8..=127 {
            let s = String::from_utf8(vec![b]).unwrap_or_default();
            let _ = lex(&s);
            let two = format!("{s}{s}");
            let _ = lex(&two);
        }
    }

    #[test]
    fn interpolation_keeps_its_body_for_the_parser() {
        assert_eq!(
            kinds(r#"$"a{b + c}d""#),
            vec![TokenKind::InterpolatedStr("a{b + c}d".into())]
        );
    }
}
