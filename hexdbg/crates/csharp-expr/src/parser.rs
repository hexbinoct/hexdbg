//! Tokens to AST: a recursive-descent parser for the C# expression grammar.
//!
//! Precedence climbing for the binary operators, a hand-written cascade for everything
//! else, and **speculation with a rewind** for the three places C# is genuinely ambiguous
//! and a parser cannot decide by looking at one token:
//!
//! * `(` — a parenthesised expression, a cast, a tuple, or a lambda's parameter list;
//! * `<` — the less-than operator, or the start of a type argument list;
//! * `x` — an identifier, or a lambda's single parameter.
//!
//! Speculation is cheap here because the tokens are a `Vec` the lexer already produced: a
//! checkpoint is an index, and a rewind is an assignment. That is the reason for lexing to
//! completion first rather than streaming, and it is worth more than the allocation costs.
//!
//! The parser never panics and always returns a tree if it can — `Parsed` carries both the
//! expression and the diagnostics, and a diagnostic does not stop parsing. A debugger gets
//! half-typed expressions all day, and a client that shows nothing until the text is valid
//! is worse than one that says what is wrong with it.

use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::lexer::lex;
use crate::span::Span;
use crate::token::{Keyword, Token, TokenKind};

#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    /// The expression, if one could be built at all.
    pub expr: Option<Expr>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Parsed {
    pub fn is_ok(&self) -> bool {
        self.expr.is_some() && self.diagnostics.is_empty()
    }
}

pub fn parse(text: &str) -> Parsed {
    let lexed = lex(text);
    let mut parser = Parser { tokens: lexed.tokens, pos: 0, diagnostics: lexed.diagnostics };
    parser.reject_query_expression();
    let expr = parser.parse_expression();
    parser.expect_end();
    Parsed { expr, diagnostics: parser.diagnostics }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    diagnostics: Vec<Diagnostic>,
}

/// A saved parser position, for the speculative parses the grammar needs.
#[derive(Debug, Clone, Copy)]
struct Checkpoint {
    pos: usize,
    diagnostics: usize,
}

impl Parser {
    // ---------------------------------------------------------------- plumbing

    fn peek(&self) -> &TokenKind {
        &self.tokens[self.pos.min(self.tokens.len() - 1)].kind
    }

    fn peek_at(&self, ahead: usize) -> &TokenKind {
        &self.tokens[(self.pos + ahead).min(self.tokens.len() - 1)].kind
    }

    fn span(&self) -> Span {
        self.tokens[self.pos.min(self.tokens.len() - 1)].span
    }

    /// The span of the token just consumed, for closing an expression's own span.
    fn previous_span(&self) -> Span {
        self.tokens[self.pos.saturating_sub(1).min(self.tokens.len() - 1)].span
    }

    fn at_end(&self) -> bool {
        matches!(self.peek(), TokenKind::Eof)
    }

    fn advance(&mut self) -> Token {
        let token = self.tokens[self.pos.min(self.tokens.len() - 1)].clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        token
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.peek() == kind {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, what: &str) -> bool {
        if self.eat(kind) {
            return true;
        }
        let found = self.tokens[self.pos.min(self.tokens.len() - 1)].describe();
        self.error(self.span(), format!("expected {what}, found {found}"));
        false
    }

    /// The binary operator at the cursor, its precedence, and how many tokens it spans.
    ///
    /// Two tokens only for `>>`: the lexer does not produce it, so that `List<List<int>>`
    /// can close, and it is rejoined here when the two `>` are adjacent in the source. A
    /// space between them (`a > > b`) is not a shift in C# either.
    fn peek_binary(&self) -> Option<(BinaryOp, u8, usize)> {
        if matches!(self.peek(), TokenKind::Gt) && matches!(self.peek_at(1), TokenKind::Gt) {
            let first = self.tokens[self.pos.min(self.tokens.len() - 1)].span;
            let second = self.tokens[(self.pos + 1).min(self.tokens.len() - 1)].span;
            if first.end == second.start {
                return Some((BinaryOp::ShiftRight, precedence::SHIFT, 2));
            }
        }
        binary_op(self.peek()).map(|(op, precedence)| (op, precedence, 1))
    }

    fn checkpoint(&self) -> Checkpoint {
        Checkpoint { pos: self.pos, diagnostics: self.diagnostics.len() }
    }

    /// Undo everything since the checkpoint, diagnostics included: a speculative parse
    /// that failed must leave no trace, or a rewound attempt reports errors about a
    /// reading the parser then abandoned.
    fn rewind(&mut self, to: Checkpoint) {
        self.pos = to.pos;
        self.diagnostics.truncate(to.diagnostics);
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::error(span, message));
    }

    fn unsupported(&mut self, span: Span, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::unsupported(span, message));
    }

    /// A query expression is real C# and deliberately not in this grammar (`EVALUATOR.md`
    /// §3). Saying so beats "expected an expression, found identifier 'x'", which is what
    /// the ordinary path would produce from the second word of `from x in xs select x`.
    fn reject_query_expression(&mut self) {
        let (TokenKind::Ident(first), TokenKind::Ident(_)) = (self.peek(), self.peek_at(1)) else {
            return;
        };
        if first != "from" {
            return;
        }
        let span = self.span();
        self.unsupported(
            span,
            "query expressions (from ... select ...) are not part of the debugger's \
             expression grammar; write the method-chain form instead",
        );
    }

    fn expect_end(&mut self) {
        if !self.at_end() {
            let found = self.tokens[self.pos.min(self.tokens.len() - 1)].describe();
            let span = self.span();
            self.error(span, format!("unexpected {found} after the end of the expression"));
        }
    }

    // -------------------------------------------------------------- expressions

    fn parse_expression(&mut self) -> Option<Expr> {
        self.parse_assignment()
    }

    /// Assignment and lambda, the lowest precedence level, both right-associative.
    fn parse_assignment(&mut self) -> Option<Expr> {
        if let Some(lambda) = self.try_parse_lambda() {
            return Some(lambda);
        }

        let target = self.parse_conditional()?;

        let op = match self.peek() {
            TokenKind::Eq => None,
            TokenKind::CompoundAssign(text) => match compound_op(text) {
                Some(op) => Some(op),
                None => return Some(target),
            },
            _ => return Some(target),
        };
        self.advance();

        let value = self.parse_assignment()?;
        let span = target.span.to(value.span);
        Some(Expr::new(
            ExprKind::Assign { target: Box::new(target), op, value: Box::new(value) },
            span,
        ))
    }

    /// `c ? a : b`, right-associative.
    fn parse_conditional(&mut self) -> Option<Expr> {
        let condition = self.parse_coalesce()?;
        if !matches!(self.peek(), TokenKind::Question) {
            return Some(condition);
        }
        self.advance();
        let when_true = self.parse_assignment()?;
        self.expect(&TokenKind::Colon, "':' in a conditional expression");
        let when_false = self.parse_assignment()?;
        let span = condition.span.to(when_false.span);
        Some(Expr::new(
            ExprKind::Conditional {
                condition: Box::new(condition),
                when_true: Box::new(when_true),
                when_false: Box::new(when_false),
            },
            span,
        ))
    }

    /// `a ?? b`, right-associative — the one binary operator that does not fit the
    /// precedence-climbing loop, because it leans the other way.
    fn parse_coalesce(&mut self) -> Option<Expr> {
        let left = self.parse_binary(0)?;
        if !matches!(self.peek(), TokenKind::QuestionQuestion) {
            return Some(left);
        }
        self.advance();
        let right = self.parse_coalesce()?;
        let span = left.span.to(right.span);
        Some(Expr::new(ExprKind::Coalesce { left: Box::new(left), right: Box::new(right) }, span))
    }

    /// Precedence climbing over the left-associative binary operators, `is` and `as`
    /// included: they sit at the relational level and take a type on the right.
    fn parse_binary(&mut self, min_precedence: u8) -> Option<Expr> {
        let mut left = self.parse_unary()?;
        // `x switch { ... }` binds tighter than `*` and looser than a unary operator (C#
        // §12.11): `-x switch { }` switches on `-x`, `a * b switch { }` on `b`.
        while self.at_switch() {
            left = self.parse_switch(left)?;
        }

        loop {
            // `is` takes a pattern and `as` a type; both sit at relational precedence
            if let TokenKind::Keyword(kw @ (Keyword::Is | Keyword::As)) = self.peek() {
                let kw = *kw;
                if RELATIONAL < min_precedence {
                    break;
                }
                self.advance();
                if kw == Keyword::As {
                    let Some(ty) = self.parse_type_in(TypeMode::AfterAs) else { return Some(left) };
                    let span = left.span.to(ty.span);
                    left = Expr::new(ExprKind::As { operand: Box::new(left), ty }, span);
                    continue;
                }
                let Some(pattern) = self.parse_pattern(false) else { return Some(left) };
                let span = left.span.to(pattern.span);
                // Roslyn's split, which the oracle corpus holds us to: a pattern that is only
                // a type -- or a name, or `_` -- stays the old type test, and anything else is
                // a pattern.
                left = match self.bare_type(&pattern) {
                    Some(ty) => Expr::new(ExprKind::Is { operand: Box::new(left), ty }, span),
                    None => Expr::new(ExprKind::IsPattern { operand: Box::new(left), pattern: Box::new(pattern) }, span),
                };
                continue;
            }

            let Some((op, precedence, tokens)) = self.peek_binary() else { break };
            if precedence < min_precedence {
                break;
            }
            for _ in 0..tokens {
                self.advance();
            }
            // left-associative: the right side binds tighter by one level
            let Some(right) = self.parse_binary(precedence + 1) else { return Some(left) };
            let span = left.span.to(right.span);
            left = Expr::new(
                ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) },
                span,
            );
        }

        Some(left)
    }

    fn parse_unary(&mut self) -> Option<Expr> {
        let start = self.span();
        let op = match self.peek() {
            TokenKind::Plus => UnaryOp::Plus,
            TokenKind::Minus => UnaryOp::Minus,
            TokenKind::Bang => UnaryOp::Not,
            TokenKind::Tilde => UnaryOp::Complement,
            TokenKind::PlusPlus => UnaryOp::PreIncrement,
            TokenKind::MinusMinus => UnaryOp::PreDecrement,
            TokenKind::LParen => {
                if let Some(cast) = self.try_parse_cast() {
                    return Some(cast);
                }
                return self.parse_postfix();
            }
            _ => return self.parse_postfix(),
        };
        self.advance();
        let operand = self.parse_unary()?;
        let span = start.to(operand.span);
        Some(Expr::new(ExprKind::Unary { op, operand: Box::new(operand) }, span))
    }

    /// `(T)x`. Ambiguous with a parenthesised expression, and C# resolves it by looking at
    /// what follows the `)`: `(x) - y` is a subtraction, `(int) - y` is a cast. Roslyn's
    /// rule, which this follows: after a *predefined* type it is always a cast; after a
    /// named type only when the next token cannot continue a binary expression.
    fn try_parse_cast(&mut self) -> Option<Expr> {
        let start = self.checkpoint();
        let start_span = self.span();
        self.advance(); // '('

        let Some(ty) = self.parse_type() else {
            self.rewind(start);
            return None;
        };
        if !matches!(self.peek(), TokenKind::RParen) {
            self.rewind(start);
            return None;
        }
        self.advance(); // ')'

        let predefined = matches!(ty.kind, TypeRefKind::Predefined(_))
            || ty.nullable
            || !ty.array_ranks.is_empty();
        if !starts_cast_operand(self.peek(), predefined) {
            self.rewind(start);
            return None;
        }

        let Some(operand) = self.parse_unary() else {
            self.rewind(start);
            return None;
        };
        let span = start_span.to(operand.span);
        Some(Expr::new(ExprKind::Cast { ty, operand: Box::new(operand) }, span))
    }

    /// `x => …`, `(x, y) => …`, `(int x) => …`, `() => …`.
    fn try_parse_lambda(&mut self) -> Option<Expr> {
        let start = self.checkpoint();
        let start_span = self.span();

        let parameters = match self.peek() {
            TokenKind::Ident(_) if matches!(self.peek_at(1), TokenKind::FatArrow) => {
                let TokenKind::Ident(name) = self.peek().clone() else { unreachable!() };
                let span = self.span();
                self.advance();
                vec![LambdaParam { name, ty: None, span }]
            }
            TokenKind::LParen => match self.try_parse_lambda_parameters() {
                Some(parameters) => parameters,
                None => {
                    self.rewind(start);
                    return None;
                }
            },
            _ => return None,
        };

        if !self.eat(&TokenKind::FatArrow) {
            self.rewind(start);
            return None;
        }

        let Some(body) = self.parse_expression() else {
            self.rewind(start);
            return None;
        };
        let span = start_span.to(body.span);
        Some(Expr::new(ExprKind::Lambda { parameters, body: Box::new(body) }, span))
    }

    /// The parameter list of a parenthesised lambda, or `None` if this `(` begins
    /// something else. Only called speculatively.
    fn try_parse_lambda_parameters(&mut self) -> Option<Vec<LambdaParam>> {
        self.advance(); // '('
        let mut parameters = Vec::new();
        if !matches!(self.peek(), TokenKind::RParen) {
            loop {
                let span = self.span();
                // an optional type before the name: `(int x) => …`
                let checkpoint = self.checkpoint();
                let ty = self.parse_type();
                let name = match self.peek().clone() {
                    TokenKind::Ident(name) => {
                        self.advance();
                        name
                    }
                    _ => {
                        // no name, so what we read as a type was the name itself
                        self.rewind(checkpoint);
                        match self.peek().clone() {
                            TokenKind::Ident(name) => {
                                self.advance();
                                name
                            }
                            _ => return None,
                        }
                    }
                };
                let span = span.to(self.previous_span());
                parameters.push(LambdaParam { name, ty, span });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }
        if !matches!(self.peek(), TokenKind::RParen) {
            return None;
        }
        self.advance(); // ')'
        if !matches!(self.peek(), TokenKind::FatArrow) {
            return None;
        }
        Some(parameters)
    }

    /// Everything that binds tighter than a unary operator: member access, invocation,
    /// indexing, and the postfix `++`/`--`.
    fn parse_postfix(&mut self) -> Option<Expr> {
        let mut expr = self.parse_primary()?;

        loop {
            match self.peek() {
                TokenKind::Dot | TokenKind::QuestionDot => {
                    let null_conditional = matches!(self.peek(), TokenKind::QuestionDot);
                    self.advance();
                    let (name, type_args) = self.parse_member_name()?;
                    let span = expr.span.to(self.previous_span());
                    expr = Expr::new(
                        ExprKind::Member {
                            receiver: Box::new(expr),
                            name,
                            type_args,
                            null_conditional,
                        },
                        span,
                    );
                }
                TokenKind::LParen => {
                    self.advance();
                    let args = self.parse_arguments(&TokenKind::RParen)?;
                    let span = expr.span.to(self.previous_span());
                    expr = Expr::new(ExprKind::Invoke { callee: Box::new(expr), args }, span);
                }
                TokenKind::LBracket | TokenKind::QuestionBracket => {
                    let null_conditional = matches!(self.peek(), TokenKind::QuestionBracket);
                    let bracket = self.span();
                    self.advance();
                    let mut args = Vec::new();
                    if matches!(self.peek(), TokenKind::RBracket) {
                        // `a[]` is not an empty index, it is a missing one. Roslyn says
                        // CS0443 here, and a parser that accepts it has invented a meaning.
                        let span = bracket.to(self.span());
                        self.diagnostics.push(
                            Diagnostic::error(span, "an index is required between '[' and ']'")
                                .with_cs(443),
                        );
                    } else {
                        loop {
                            args.push(self.parse_expression()?);
                            if !self.eat(&TokenKind::Comma) {
                                break;
                            }
                        }
                    }
                    self.expect(&TokenKind::RBracket, "']'");
                    let span = expr.span.to(self.previous_span());
                    expr = Expr::new(
                        ExprKind::Index { receiver: Box::new(expr), args, null_conditional },
                        span,
                    );
                }
                TokenKind::PlusPlus | TokenKind::MinusMinus => {
                    let op = if matches!(self.peek(), TokenKind::PlusPlus) {
                        UnaryOp::PostIncrement
                    } else {
                        UnaryOp::PostDecrement
                    };
                    self.advance();
                    let span = expr.span.to(self.previous_span());
                    expr = Expr::new(ExprKind::Unary { op, operand: Box::new(expr) }, span);
                }
                _ => break,
            }
        }

        Some(expr)
    }

    fn parse_member_name(&mut self) -> Option<(String, Vec<TypeRef>)> {
        match self.peek().clone() {
            TokenKind::Ident(name) => {
                self.advance();
                let type_args = self.try_parse_type_arguments();
                Some((name, type_args))
            }
            _ => {
                let found = self.tokens[self.pos.min(self.tokens.len() - 1)].describe();
                let span = self.span();
                self.error(span, format!("expected a member name, found {found}"));
                None
            }
        }
    }

    fn parse_arguments(&mut self, close: &TokenKind) -> Option<Vec<Argument>> {
        let mut args = Vec::new();
        if self.peek() != close {
            loop {
                // `M(name: value)`
                let name = match (self.peek().clone(), self.peek_at(1)) {
                    (TokenKind::Ident(name), TokenKind::Colon) => {
                        self.advance();
                        self.advance();
                        Some(name)
                    }
                    _ => None,
                };
                let modifier = match self.peek() {
                    TokenKind::Keyword(Keyword::Ref) => Some(ArgModifier::Ref),
                    TokenKind::Keyword(Keyword::Out) => Some(ArgModifier::Out),
                    TokenKind::Keyword(Keyword::In) => Some(ArgModifier::In),
                    _ => None,
                };
                if modifier.is_some() {
                    self.advance();
                }
                let value = self.parse_expression()?;
                args.push(Argument { name, modifier, value });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }
        self.expect(close, "')'");
        Some(args)
    }

    fn parse_primary(&mut self) -> Option<Expr> {
        let span = self.span();
        match self.peek().clone() {
            TokenKind::Int { value, suffix } => {
                self.advance();
                Some(Expr::new(ExprKind::Literal(Literal::Int { value, suffix }), span))
            }
            TokenKind::Real { value, kind } => {
                self.advance();
                Some(Expr::new(ExprKind::Literal(Literal::Real { value, kind }), span))
            }
            TokenKind::Decimal(text) => {
                self.advance();
                Some(Expr::new(ExprKind::Literal(Literal::Decimal(text)), span))
            }
            TokenKind::Str(value) => {
                self.advance();
                Some(Expr::new(ExprKind::Literal(Literal::String(value)), span))
            }
            TokenKind::Char(value) => {
                self.advance();
                Some(Expr::new(ExprKind::Literal(Literal::Char(value)), span))
            }
            TokenKind::InterpolatedStr(body) => {
                self.advance();
                Some(self.parse_interpolation(&body, span))
            }
            TokenKind::PseudoVar(name) => {
                self.advance();
                Some(Expr::new(ExprKind::PseudoVar(name), span))
            }
            TokenKind::Ident(name) => {
                self.advance();
                let type_args = self.try_parse_type_arguments();
                Some(Expr::new(ExprKind::Ident { name, type_args }, span.to(self.previous_span())))
            }
            TokenKind::LParen => {
                self.advance();
                self.parse_parenthesised(span)
            }
            TokenKind::Keyword(kw) => self.parse_keyword_primary(kw, span),
            _ => {
                let found = self.tokens[self.pos.min(self.tokens.len() - 1)].describe();
                self.error(span, format!("expected an expression, found {found}"));
                None
            }
        }
    }

    /// After the `(` of something that is not a cast and not a lambda: a parenthesised
    /// expression, or a tuple.
    fn parse_parenthesised(&mut self, open: Span) -> Option<Expr> {
        let first = self.parse_tuple_element()?;
        if matches!(self.peek(), TokenKind::Comma) {
            let mut elements = vec![first];
            while self.eat(&TokenKind::Comma) {
                elements.push(self.parse_tuple_element()?);
            }
            self.expect(&TokenKind::RParen, "')'");
            let span = open.to(self.previous_span());
            return Some(Expr::new(ExprKind::Tuple(elements), span));
        }
        self.expect(&TokenKind::RParen, "')'");
        let span = open.to(self.previous_span());
        Some(Expr::new(ExprKind::Paren(Box::new(first.value)), span))
    }

    fn parse_tuple_element(&mut self) -> Option<TupleElement> {
        let name = match (self.peek().clone(), self.peek_at(1)) {
            (TokenKind::Ident(name), TokenKind::Colon) => {
                self.advance();
                self.advance();
                Some(name)
            }
            _ => None,
        };
        let value = self.parse_expression()?;
        Some(TupleElement { name, value })
    }

    fn parse_keyword_primary(&mut self, kw: Keyword, span: Span) -> Option<Expr> {
        match kw {
            Keyword::True => {
                self.advance();
                Some(Expr::new(ExprKind::Literal(Literal::Bool(true)), span))
            }
            Keyword::False => {
                self.advance();
                Some(Expr::new(ExprKind::Literal(Literal::Bool(false)), span))
            }
            Keyword::Null => {
                self.advance();
                Some(Expr::new(ExprKind::Literal(Literal::Null), span))
            }
            Keyword::This => {
                self.advance();
                Some(Expr::new(ExprKind::This, span))
            }
            Keyword::Base => {
                self.advance();
                Some(Expr::new(ExprKind::Base, span))
            }
            Keyword::TypeOf | Keyword::SizeOf => {
                self.advance();
                self.expect(&TokenKind::LParen, "'('");
                let ty = self.parse_type()?;
                self.expect(&TokenKind::RParen, "')'");
                let span = span.to(self.previous_span());
                let kind = if kw == Keyword::TypeOf {
                    ExprKind::TypeOf(ty)
                } else {
                    ExprKind::SizeOf(ty)
                };
                Some(Expr::new(kind, span))
            }
            Keyword::NameOf => {
                self.advance();
                self.expect(&TokenKind::LParen, "'('");
                let inner = self.parse_expression()?;
                self.expect(&TokenKind::RParen, "')'");
                let span = span.to(self.previous_span());
                Some(Expr::new(ExprKind::NameOf(Box::new(inner)), span))
            }
            Keyword::Checked | Keyword::Unchecked => {
                self.advance();
                self.expect(&TokenKind::LParen, "'('");
                let inner = self.parse_expression()?;
                self.expect(&TokenKind::RParen, "')'");
                let span = span.to(self.previous_span());
                let kind = if kw == Keyword::Checked {
                    ExprKind::Checked(Box::new(inner))
                } else {
                    ExprKind::Unchecked(Box::new(inner))
                };
                Some(Expr::new(kind, span))
            }
            Keyword::Default => {
                self.advance();
                if self.eat(&TokenKind::LParen) {
                    let ty = self.parse_type()?;
                    self.expect(&TokenKind::RParen, "')'");
                    let span = span.to(self.previous_span());
                    return Some(Expr::new(ExprKind::Default(Some(ty)), span));
                }
                Some(Expr::new(ExprKind::Default(None), span))
            }
            Keyword::New => {
                self.advance();
                self.parse_new(span)
            }
            _ if kw.predefined_type().is_some() => {
                self.advance();
                Some(Expr::new(ExprKind::PredefinedType(kw), span))
            }
            _ => {
                self.advance();
                self.error(span, format!("'{}' cannot start an expression", kw.text()));
                None
            }
        }
    }

    /// `new T(args)`, `new T { … }`, `new T[n]`, `new[] { … }`.
    fn parse_new(&mut self, start: Span) -> Option<Expr> {
        let ty = if matches!(self.peek(), TokenKind::LBracket) {
            None // `new[] { … }`
        } else {
            Some(self.parse_type()?)
        };

        let mut array_sizes = Vec::new();
        if self.eat(&TokenKind::LBracket) {
            if !matches!(self.peek(), TokenKind::RBracket) {
                loop {
                    array_sizes.push(self.parse_expression()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(&TokenKind::RBracket, "']'");
        }

        let mut args = Vec::new();
        if self.eat(&TokenKind::LParen) {
            args = self.parse_arguments(&TokenKind::RParen)?;
        }

        let mut initializer = Vec::new();
        if self.eat(&TokenKind::LBrace) {
            if !matches!(self.peek(), TokenKind::RBrace) {
                loop {
                    initializer.push(self.parse_expression()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                    if matches!(self.peek(), TokenKind::RBrace) {
                        break; // a trailing comma
                    }
                }
            }
            self.expect(&TokenKind::RBrace, "'}'");
        }

        let span = start.to(self.previous_span());
        Some(Expr::new(ExprKind::New { ty, args, initializer, array_sizes }, span))
    }

    /// `$"a{b}c"`. The lexer kept the body raw; the holes are expressions, so the parser
    /// re-enters itself on each one.
    fn parse_interpolation(&mut self, body: &str, span: Span) -> Expr {
        // the body starts after `$"`
        let body_start = span.start as usize + 2;
        let mut parts = Vec::new();
        let mut text = String::new();
        let bytes = body.as_bytes();
        let mut i = 0;

        while i < bytes.len() {
            match bytes[i] {
                b'{' if bytes.get(i + 1) == Some(&b'{') => {
                    text.push('{');
                    i += 2;
                }
                b'}' if bytes.get(i + 1) == Some(&b'}') => {
                    text.push('}');
                    i += 2;
                }
                b'{' => {
                    if !text.is_empty() {
                        parts.push(InterpolationPart::Text(std::mem::take(&mut text)));
                    }
                    let hole_start = i + 1;
                    let Some(hole_end) = find_hole_end(body, hole_start) else {
                        self.error(span, "the interpolation hole has no closing brace");
                        break;
                    };
                    let hole = &body[hole_start..hole_end];
                    parts.push(self.parse_hole(hole, body_start + hole_start));
                    i = hole_end + 1;
                }
                _ => {
                    let c = body[i..].chars().next().unwrap_or('\0');
                    text.push(c);
                    i += c.len_utf8();
                }
            }
        }
        if !text.is_empty() {
            parts.push(InterpolationPart::Text(text));
        }

        Expr::new(ExprKind::Interpolation(parts), span)
    }

    fn parse_hole(&mut self, hole: &str, offset: usize) -> InterpolationPart {
        // `{expr,alignment:format}`; the format runs to the end of the hole verbatim
        let (expr_text, format) = match split_format(hole) {
            Some((expr, format)) => (expr, Some(format.to_string())),
            None => (hole, None),
        };
        let (expr_text, alignment_text) = match split_alignment(expr_text) {
            Some((expr, alignment)) => (expr, Some(alignment)),
            None => (expr_text, None),
        };

        let inner = parse(expr_text);
        for mut diagnostic in inner.diagnostics {
            diagnostic.span = shift(diagnostic.span, offset);
            self.diagnostics.push(diagnostic);
        }
        let expr = inner
            .expr
            .map(|e| shift_expr(e, offset))
            .unwrap_or_else(|| Expr::new(ExprKind::Literal(Literal::Null), Span::default()));

        let alignment = alignment_text.and_then(|text| {
            let parsed = parse(text);
            parsed.expr.map(|e| Box::new(shift_expr(e, offset + expr_text.len() + 1)))
        });

        InterpolationPart::Hole { expr: Box::new(expr), alignment, format }
    }

    // ----------------------------------------------------------------- patterns

    /// A pattern (C# §11): `or` over `and` over `not` over a primary pattern, each
    /// combinator left-associative, as Roslyn groups them. `arm` is true in a `switch` arm,
    /// where `when` begins the arm's guard rather than naming a variable.
    fn parse_pattern(&mut self, arm: bool) -> Option<Pattern> {
        let mut left = self.parse_and_pattern(arm)?;
        while self.at_contextual("or") {
            self.advance();
            let right = self.parse_and_pattern(arm)?;
            let span = left.span.to(right.span);
            left = Pattern { kind: PatternKind::Or(Box::new(left), Box::new(right)), span };
        }
        Some(left)
    }

    fn parse_and_pattern(&mut self, arm: bool) -> Option<Pattern> {
        let mut left = self.parse_not_pattern(arm)?;
        while self.at_contextual("and") {
            self.advance();
            let right = self.parse_not_pattern(arm)?;
            let span = left.span.to(right.span);
            left = Pattern { kind: PatternKind::And(Box::new(left), Box::new(right)), span };
        }
        Some(left)
    }

    fn parse_not_pattern(&mut self, arm: bool) -> Option<Pattern> {
        if self.at_contextual("not") {
            let start = self.span();
            self.advance();
            let inner = self.parse_not_pattern(arm)?;
            let span = start.to(inner.span);
            return Some(Pattern { kind: PatternKind::Not(Box::new(inner)), span });
        }
        self.parse_primary_pattern(arm)
    }

    /// One pattern with no combinator at its top.
    fn parse_primary_pattern(&mut self, arm: bool) -> Option<Pattern> {
        let start = self.span();
        match self.peek().clone() {
            TokenKind::LParen => {
                // `(Shade)1` is a cast, so a constant; `(A)` alone and `(int)` are not.
                // `(A) or B` combines two patterns: `or` and `and` are no cast's operand here.
                let checkpoint = self.checkpoint();
                let cast = self.try_parse_cast();
                let combinator = matches!(&cast, Some(Expr { kind: ExprKind::Cast { operand, .. }, .. })
                    if matches!(&operand.kind, ExprKind::Ident { name, .. } if is_combinator(name)));
                self.rewind(checkpoint);
                if cast.is_some() && !combinator {
                    let value = self.parse_binary(precedence::SHIFT)?;
                    let span = value.span;
                    return Some(Pattern { kind: PatternKind::Constant(Box::new(value)), span });
                }
                return self.parse_parenthesised_pattern(arm);
            }
            TokenKind::LBrace => {
                let properties = self.parse_property_clause()?;
                let designation = self.parse_optional_designation(arm);
                let span = start.to(self.previous_span());
                return Some(Pattern {
                    kind: PatternKind::Recursive { ty: None, positional: None, properties: Some(properties), designation },
                    span,
                });
            }
            TokenKind::LBracket => {
                self.advance();
                let mut patterns = Vec::new();
                if !matches!(self.peek(), TokenKind::RBracket) {
                    loop {
                        patterns.push(self.parse_pattern(arm)?);
                        if !self.eat(&TokenKind::Comma) || matches!(self.peek(), TokenKind::RBracket) {
                            break;
                        }
                    }
                }
                self.expect(&TokenKind::RBracket, "']'");
                let designation = self.parse_optional_designation(arm);
                let span = start.to(self.previous_span());
                return Some(Pattern { kind: PatternKind::List { patterns, designation }, span });
            }
            TokenKind::Lt | TokenKind::Le | TokenKind::Gt | TokenKind::Ge => {
                let op = match self.peek() {
                    TokenKind::Lt => BinaryOp::Less,
                    TokenKind::Le => BinaryOp::LessOrEqual,
                    TokenKind::Gt => BinaryOp::Greater,
                    _ => BinaryOp::GreaterOrEqual,
                };
                self.advance();
                // the operand is a shift-level expression: `> 1 + 2` compares with 3
                let value = self.parse_binary(precedence::SHIFT)?;
                let span = start.to(value.span);
                return Some(Pattern { kind: PatternKind::Relational { op, value: Box::new(value) }, span });
            }
            TokenKind::Dot if self.at_range() => {
                self.advance();
                self.advance();
                let inner = if self.can_start_pattern() { Some(Box::new(self.parse_not_pattern(arm)?)) } else { None };
                let span = start.to(self.previous_span());
                return Some(Pattern { kind: PatternKind::Slice(inner), span });
            }
            TokenKind::Ident(name) if name == "_" => {
                self.advance();
                return Some(Pattern { kind: PatternKind::Discard, span: start });
            }
            TokenKind::Ident(name)
                if name == "var" && matches!(self.peek_at(1), TokenKind::Ident(_) | TokenKind::LParen) =>
            {
                self.advance();
                let designation = self.parse_designation()?;
                let span = start.to(self.previous_span());
                return Some(Pattern { kind: PatternKind::Var(designation), span });
            }
            _ => {}
        }

        if self.looks_like_type_of_pattern() {
            let checkpoint = self.checkpoint();
            if let Some(ty) = self.parse_type_in(TypeMode::Pattern) {
                match self.peek().clone() {
                    TokenKind::Ident(name) if !is_combinator(&name) && !(arm && name == "when") => {
                        let designation = self.parse_designation()?;
                        let span = start.to(self.previous_span());
                        return Some(Pattern { kind: PatternKind::Declaration { ty, designation }, span });
                    }
                    TokenKind::LBrace | TokenKind::LParen => return self.parse_recursive_pattern(Some(ty), start, arm),
                    next => {
                        // A name followed by something that continues an expression is the
                        // start of a constant (`a.b + c`, `int.MaxValue`); a plain name is a
                        // constant too, which the caller turns back into a type when it is
                        // the whole pattern, as Roslyn does. Anything that can only be a type
                        // -- a predefined one, `T?`, `T[]`, `List<int>` -- is a type pattern.
                        let continues = matches!(next, TokenKind::Dot | TokenKind::QuestionDot | TokenKind::LBracket | TokenKind::QuestionBracket)
                            || matches!(binary_op(&next), Some((_, p)) if p > RELATIONAL);
                        if !continues && !name_chain_type(&ty) {
                            let span = ty.span;
                            return Some(Pattern { kind: PatternKind::Type(ty), span });
                        }
                        self.rewind(checkpoint);
                    }
                }
            } else {
                self.rewind(checkpoint);
            }
        }

        let value = self.parse_binary(precedence::SHIFT)?;
        let span = value.span;
        Some(Pattern { kind: PatternKind::Constant(Box::new(value)), span })
    }

    /// `(...)` in a pattern: a parenthesised pattern, a parenthesised constant, or a
    /// positional pattern, told apart as Roslyn tells them -- one unnamed subpattern with
    /// nothing after the `)` is a parenthesised pattern, and a constant inside one is a
    /// parenthesised *expression* (`(1)` is the constant `(1)`).
    fn parse_parenthesised_pattern(&mut self, arm: bool) -> Option<Pattern> {
        let start = self.span();
        let checkpoint = self.checkpoint();
        self.advance(); // '('
        if !matches!(self.peek(), TokenKind::RParen) {
            let first = self.parse_subpattern(arm)?;
            if first.name.is_none() && matches!(self.peek(), TokenKind::RParen) {
                self.advance();
                let continues = matches!(self.peek(), TokenKind::LBrace)
                    || matches!(self.peek(), TokenKind::Ident(name) if !is_combinator(name) && !(arm && name == "when"));
                if !continues {
                    let span = start.to(self.previous_span());
                    let kind = match first.pattern.kind {
                        PatternKind::Constant(value) => {
                            PatternKind::Constant(Box::new(Expr::new(ExprKind::Paren(value), span)))
                        }
                        other => PatternKind::Paren(Box::new(Pattern { kind: other, span: first.pattern.span })),
                    };
                    return Some(Pattern { kind, span });
                }
            }
        }
        self.rewind(checkpoint);
        self.parse_recursive_pattern(None, start, arm)
    }

    /// `T(p, q) { A: r } name`, every part but one optional: the type, the positional
    /// clause, the property clause, the designation.
    fn parse_recursive_pattern(&mut self, ty: Option<TypeRef>, start: Span, arm: bool) -> Option<Pattern> {
        let positional = if self.eat(&TokenKind::LParen) {
            let mut subpatterns = Vec::new();
            if !matches!(self.peek(), TokenKind::RParen) {
                loop {
                    subpatterns.push(self.parse_subpattern(arm)?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(&TokenKind::RParen, "')'");
            Some(subpatterns)
        } else {
            None
        };
        let properties = if matches!(self.peek(), TokenKind::LBrace) { Some(self.parse_property_clause()?) } else { None };
        let designation = self.parse_optional_designation(arm);
        let span = start.to(self.previous_span());
        Some(Pattern { kind: PatternKind::Recursive { ty, positional, properties, designation }, span })
    }

    /// `{ A: p, B.C: q }`, a trailing comma allowed.
    fn parse_property_clause(&mut self) -> Option<Vec<Subpattern>> {
        self.advance(); // '{'
        let mut subpatterns = Vec::new();
        if !matches!(self.peek(), TokenKind::RBrace) {
            loop {
                subpatterns.push(self.parse_subpattern(false)?);
                if !self.eat(&TokenKind::Comma) || matches!(self.peek(), TokenKind::RBrace) {
                    break;
                }
            }
        }
        self.expect(&TokenKind::RBrace, "'}'");
        Some(subpatterns)
    }

    /// `Name: pattern`, `A.B: pattern` (an extended property pattern), or a bare pattern.
    fn parse_subpattern(&mut self, arm: bool) -> Option<Subpattern> {
        let mut ahead = 0usize;
        let mut names_end = None;
        while matches!(self.peek_at(ahead), TokenKind::Ident(_)) {
            match self.peek_at(ahead + 1) {
                TokenKind::Colon => {
                    names_end = Some(ahead);
                    break;
                }
                TokenKind::Dot => ahead += 2,
                _ => break,
            }
        }
        let name = match names_end {
            Some(last) => {
                let mut chain: Option<Expr> = None;
                let mut i = 0usize;
                while i <= last {
                    let token = self.advance();
                    let TokenKind::Ident(name) = token.kind else { return None };
                    chain = Some(match chain {
                        None => Expr::new(ExprKind::Ident { name, type_args: Vec::new() }, token.span),
                        Some(receiver) => {
                            let span = receiver.span.to(token.span);
                            Expr::new(
                                ExprKind::Member { receiver: Box::new(receiver), name, type_args: Vec::new(), null_conditional: false },
                                span,
                            )
                        }
                    });
                    if i < last {
                        self.advance(); // '.'
                    }
                    i += 2;
                }
                self.advance(); // ':'
                chain
            }
            None => None,
        };
        let pattern = self.parse_pattern(arm)?;
        Some(Subpattern { name, pattern })
    }

    fn parse_optional_designation(&mut self, arm: bool) -> Option<Designation> {
        match self.peek() {
            TokenKind::Ident(name) if !is_combinator(name) && !(arm && name == "when") => self.parse_designation(),
            _ => None,
        }
    }

    /// `s`, `_`, `(a, b)`.
    fn parse_designation(&mut self) -> Option<Designation> {
        let span = self.span();
        match self.peek().clone() {
            TokenKind::Ident(name) if name == "_" => {
                self.advance();
                Some(Designation::Discard(span))
            }
            TokenKind::Ident(name) => {
                self.advance();
                Some(Designation::Single { name, span })
            }
            TokenKind::LParen => {
                self.advance();
                let mut parts = Vec::new();
                if !matches!(self.peek(), TokenKind::RParen) {
                    loop {
                        parts.push(self.parse_designation()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                }
                self.expect(&TokenKind::RParen, "')'");
                Some(Designation::Parenthesized(parts))
            }
            _ => {
                let found = self.tokens[self.pos.min(self.tokens.len() - 1)].describe();
                self.error(span, format!("expected a variable name, found {found}"));
                None
            }
        }
    }

    /// `x switch { pattern when guard => value, ... }`, a trailing comma allowed.
    fn parse_switch(&mut self, governing: Expr) -> Option<Expr> {
        self.advance(); // 'switch'
        self.advance(); // '{'
        let mut arms = Vec::new();
        while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
            let pattern = self.parse_pattern(true)?;
            let guard = if self.at_contextual("when") {
                self.advance();
                // not a lambda: `_ when y => 1` is the guard `y` and the value `1`
                Some(Box::new(self.parse_conditional()?))
            } else {
                None
            };
            self.expect(&TokenKind::FatArrow, "'=>' in a switch expression arm");
            let value = self.parse_expression()?;
            let span = pattern.span.to(value.span);
            arms.push(SwitchArm { pattern, guard, value: Box::new(value), span });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "'}' to close the switch expression");
        let span = governing.span.to(self.previous_span());
        Some(Expr::new(ExprKind::Switch { governing: Box::new(governing), arms }, span))
    }

    fn at_switch(&self) -> bool {
        matches!(self.peek(), TokenKind::Ident(name) if name == "switch") && matches!(self.peek_at(1), TokenKind::LBrace)
    }

    fn at_contextual(&self, word: &str) -> bool {
        matches!(self.peek(), TokenKind::Ident(name) if name == word)
    }

    /// `..`: two dots with nothing between them.
    fn at_range(&self) -> bool {
        if !matches!(self.peek(), TokenKind::Dot) || !matches!(self.peek_at(1), TokenKind::Dot) {
            return false;
        }
        let first = self.tokens[self.pos.min(self.tokens.len() - 1)].span;
        let second = self.tokens[(self.pos + 1).min(self.tokens.len() - 1)].span;
        first.end == second.start
    }

    fn can_start_pattern(&self) -> bool {
        !matches!(
            self.peek(),
            TokenKind::Comma | TokenKind::RBracket | TokenKind::RParen | TokenKind::RBrace | TokenKind::FatArrow | TokenKind::Eof
        )
    }

    /// Roslyn's `LooksLikeTypeOfPattern`: a predefined type, or an identifier that is not
    /// the discard.
    fn looks_like_type_of_pattern(&self) -> bool {
        match self.peek() {
            TokenKind::Keyword(kw) => kw.predefined_type().is_some() && *kw != Keyword::Void,
            TokenKind::Ident(name) => name != "_",
            _ => false,
        }
    }

    /// The whole pattern as the type an `is` tests, when it is only that: a type, a name
    /// (simple, dotted or generic), or `_`. Roslyn keeps every one of these as the old
    /// `IsExpression`, so the binder sees one shape for `x is string` and `x is Color.Red`.
    fn bare_type(&self, pattern: &Pattern) -> Option<TypeRef> {
        match &pattern.kind {
            PatternKind::Type(ty) => Some(ty.clone()),
            PatternKind::Discard => Some(TypeRef {
                kind: TypeRefKind::Named(vec![TypeNamePart { name: "_".into(), type_args: Vec::new() }]),
                span: pattern.span,
                nullable: false,
                array_ranks: Vec::new(),
                pointer_depth: 0,
            }),
            PatternKind::Constant(value) => {
                let parts = name_chain(value)?;
                Some(TypeRef { kind: TypeRefKind::Named(parts), span: value.span, nullable: false, array_ranks: Vec::new(), pointer_depth: 0 })
            }
            _ => None,
        }
    }

    /// Whether the `?` at the cursor makes the type before it nullable, in a context where
    /// it could instead begin a conditional (`x is int ? a : b`). Roslyn's rule, read off
    /// its own parses (the oracle corpus): an identifier after the `?` is a declaration's
    /// variable unless the token after *it* would continue an expression (`x is int? n`,
    /// against `x is A? b ? c : d`); anything else makes it nullable only when it could not
    /// start an expression. `and` and `or` are combinators when a pattern follows them.
    fn nullable_follows(&self, mode: TypeMode) -> bool {
        let next = self.peek_at(1);
        if matches!(next, TokenKind::LBracket) && matches!(self.peek_at(2), TokenKind::RBracket | TokenKind::Comma) {
            return true; // `int?[]`
        }
        match (mode, next) {
            (TypeMode::Plain, _) => true,
            (TypeMode::Pattern, TokenKind::Ident(name)) => {
                let after = self.peek_at(2);
                if is_combinator(name) {
                    matches!(after, TokenKind::Ident(_) | TokenKind::Eof)
                } else {
                    !can_continue_expression(after)
                }
            }
            (_, next) => !can_start_expression(next),
        }
    }

    // -------------------------------------------------------------------- types

    /// A type as it appears inside an expression. Returns `None` without reporting when
    /// the tokens are not a type, because every caller is speculating.
    fn parse_type(&mut self) -> Option<TypeRef> {
        self.parse_type_in(TypeMode::Plain)
    }

    /// [`parse_type`](Self::parse_type) where a `?` after the type might be a conditional
    /// operator's instead: after `as`, and in a pattern.
    fn parse_type_in(&mut self, mode: TypeMode) -> Option<TypeRef> {
        let start = self.span();

        let kind = match self.peek().clone() {
            TokenKind::Keyword(kw) if kw.predefined_type().is_some() => {
                self.advance();
                TypeRefKind::Predefined(kw)
            }
            TokenKind::Ident(name) if name == "var" => {
                self.advance();
                TypeRefKind::Inferred
            }
            TokenKind::Ident(_) => {
                let mut parts = Vec::new();
                loop {
                    let TokenKind::Ident(name) = self.peek().clone() else { return None };
                    self.advance();
                    let type_args = self.parse_type_arguments()?;
                    parts.push(TypeNamePart { name, type_args });
                    // `Ns.Type`, but not `a.b` where `b` is the member being accessed: only
                    // a following identifier continues a type name
                    if matches!(self.peek(), TokenKind::Dot)
                        && matches!(self.peek_at(1), TokenKind::Ident(_))
                    {
                        self.advance();
                        continue;
                    }
                    break;
                }
                TypeRefKind::Named(parts)
            }
            TokenKind::LParen => {
                // a tuple type: `(int a, string b)`
                let checkpoint = self.checkpoint();
                self.advance();
                let mut elements = Vec::new();
                loop {
                    let Some(ty) = self.parse_type() else {
                        self.rewind(checkpoint);
                        return None;
                    };
                    let name = match self.peek().clone() {
                        TokenKind::Ident(name) => {
                            self.advance();
                            Some(name)
                        }
                        _ => None,
                    };
                    elements.push(TupleTypeElement { name, ty });
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                if !self.eat(&TokenKind::RParen) || elements.len() < 2 {
                    self.rewind(checkpoint);
                    return None;
                }
                TypeRefKind::Tuple(elements)
            }
            _ => return None,
        };

        // `int?[]`: the lexer reads `?[` as one token, the null-conditional index's, so a
        // nullable element type of an array arrives as that token and its rank's `]`.
        let mut array_ranks = Vec::new();
        let nullable = if matches!(self.peek(), TokenKind::QuestionBracket)
            && matches!(self.peek_at(1), TokenKind::RBracket | TokenKind::Comma)
        {
            self.advance();
            let mut rank = 1u8;
            while self.eat(&TokenKind::Comma) {
                rank = rank.saturating_add(1);
            }
            if !self.eat(&TokenKind::RBracket) {
                return None;
            }
            array_ranks.push(rank);
            true
        } else {
            matches!(self.peek(), TokenKind::Question) && self.nullable_follows(mode) && self.eat(&TokenKind::Question)
        };

        let mut pointer_depth = 0u8;
        while self.eat(&TokenKind::Star) {
            pointer_depth = pointer_depth.saturating_add(1);
        }

        while matches!(self.peek(), TokenKind::LBracket)
            && matches!(self.peek_at(1), TokenKind::RBracket | TokenKind::Comma)
        {
            self.advance();
            let mut rank = 1u8;
            while self.eat(&TokenKind::Comma) {
                rank = rank.saturating_add(1);
            }
            if !self.eat(&TokenKind::RBracket) {
                return None;
            }
            array_ranks.push(rank);
        }

        Some(TypeRef {
            kind,
            span: start.to(self.previous_span()),
            nullable,
            array_ranks,
            pointer_depth,
        })
    }

    /// `<int, string>` in an *expression*, where it might instead be the less-than
    /// operator.
    ///
    /// C# resolves this by parsing a candidate type argument list and then looking at the
    /// token *after* the `>`: only a token that cannot continue an expression confirms the
    /// reading. Without that rule `a < b > c` is ambiguous; with it, it is arithmetic
    /// unless what follows says otherwise. Returns an empty list, having rewound, when this
    /// `<` was an operator.
    fn try_parse_type_arguments(&mut self) -> Vec<TypeRef> {
        if !matches!(self.peek(), TokenKind::Lt) {
            return Vec::new();
        }
        let start = self.checkpoint();
        match self.parse_type_arguments() {
            Some(args) if !args.is_empty() && follows_type_arguments(self.peek()) => args,
            _ => {
                self.rewind(start);
                Vec::new()
            }
        }
    }

    /// `<int, string>` where a type is already expected — inside another type, after `as`,
    /// `is`, `typeof`, or a cast. There is no ambiguity to resolve here: a `<` in type
    /// position is a type argument list, and applying the expression rule would refuse
    /// `x as List<int>[]`, whose next token is `[`.
    ///
    /// `None` means the tokens are not a type argument list; the caller decides whether
    /// that is a failure or a rewind.
    fn parse_type_arguments(&mut self) -> Option<Vec<TypeRef>> {
        if !matches!(self.peek(), TokenKind::Lt) {
            return Some(Vec::new());
        }
        self.advance(); // '<'

        let mut args = Vec::new();
        loop {
            let ty = self.parse_type()?;
            args.push(ty);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        if !self.eat(&TokenKind::Gt) {
            return None;
        }
        Some(args)
    }
}

// ------------------------------------------------------------------ precedence

/// The binary precedence levels, lowest binding first. `&`, `^` and `|` get three levels
/// of their own, as C# gives them: `a | b ^ c & d` groups as `a | (b ^ (c & d))`, and
/// collapsing them to one level is a bug that stays invisible until an expression mixes
/// two of them.
mod precedence {
    pub const LOGICAL_OR: u8 = 0;
    pub const LOGICAL_AND: u8 = 1;
    pub const BITWISE_OR: u8 = 2;
    pub const BITWISE_XOR: u8 = 3;
    pub const BITWISE_AND: u8 = 4;
    pub const EQUALITY: u8 = 5;
    pub const RELATIONAL: u8 = 6;
    pub const SHIFT: u8 = 7;
    pub const ADDITIVE: u8 = 8;
    pub const MULTIPLICATIVE: u8 = 9;
}

const RELATIONAL: u8 = precedence::RELATIONAL;

/// The left-associative binary operators and their precedence. `??`, `?:` and assignment
/// are not here: they lean right and have their own functions.
fn binary_op(kind: &TokenKind) -> Option<(BinaryOp, u8)> {
    use precedence::*;
    use BinaryOp::*;
    Some(match kind {
        TokenKind::PipePipe => (LogicalOr, LOGICAL_OR),
        TokenKind::AmpAmp => (LogicalAnd, LOGICAL_AND),
        TokenKind::Pipe => (Or, BITWISE_OR),
        TokenKind::Caret => (Xor, BITWISE_XOR),
        TokenKind::Amp => (And, BITWISE_AND),
        TokenKind::EqEq => (Equal, EQUALITY),
        TokenKind::BangEq => (NotEqual, EQUALITY),
        TokenKind::Lt => (Less, RELATIONAL),
        TokenKind::Gt => (Greater, RELATIONAL),
        TokenKind::Le => (LessOrEqual, RELATIONAL),
        TokenKind::Ge => (GreaterOrEqual, RELATIONAL),
        TokenKind::Shl => (ShiftLeft, SHIFT),
        // ShiftRight is two tokens; `peek_binary` handles it
        TokenKind::Plus => (Add, ADDITIVE),
        TokenKind::Minus => (Subtract, ADDITIVE),
        TokenKind::Star => (Multiply, MULTIPLICATIVE),
        TokenKind::Slash => (Divide, MULTIPLICATIVE),
        TokenKind::Percent => (Remainder, MULTIPLICATIVE),
        _ => return None,
    })
}

/// The operator inside a compound assignment: `+=` is `Add`.
fn compound_op(text: &str) -> Option<BinaryOp> {
    use BinaryOp::*;
    Some(match text {
        "+=" => Add,
        "-=" => Subtract,
        "*=" => Multiply,
        "/=" => Divide,
        "%=" => Remainder,
        "&=" => And,
        "|=" => Or,
        "^=" => Xor,
        "<<=" => ShiftLeft,
        ">>=" => ShiftRight,
        _ => return None,
    })
}

/// After a `>` that closed a candidate type argument list, only these tokens confirm the
/// reading (C# 6.2.5, "grammar ambiguities"). Anything else means the `<` was less-than.
fn follows_type_arguments(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::LParen
            | TokenKind::RParen
            | TokenKind::RBracket
            | TokenKind::RBrace
            | TokenKind::Colon
            | TokenKind::Semicolon
            | TokenKind::Comma
            | TokenKind::Dot
            | TokenKind::Question
            | TokenKind::EqEq
            | TokenKind::BangEq
            | TokenKind::Eof
    )
}

/// What may follow `(T)` for it to be a cast rather than a parenthesised expression.
fn starts_cast_operand(kind: &TokenKind, predefined: bool) -> bool {
    match kind {
        TokenKind::Ident(_)
        | TokenKind::PseudoVar(_)
        | TokenKind::Int { .. }
        | TokenKind::Real { .. }
        | TokenKind::Decimal(_)
        | TokenKind::Char(_)
        | TokenKind::Str(_)
        | TokenKind::InterpolatedStr(_)
        | TokenKind::LParen
        | TokenKind::Tilde => true,
        TokenKind::Keyword(kw) => !matches!(kw, Keyword::Is | Keyword::As | Keyword::In),
        // `(x) - y` is a subtraction; `(int) - y` is a cast. Same for `+` and `!`.
        TokenKind::Minus | TokenKind::Plus | TokenKind::Bang => predefined,
        _ => false,
    }
}

// ------------------------------------------------------------------- patterns

/// Where a type is being read, which decides what a `?` after it means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TypeMode {
    /// A cast, `typeof`, a type argument: a `?` is always `Nullable`.
    Plain,
    /// After `as`: the `?` may be a conditional's (`x as int ? a : b`).
    AfterAs,
    /// In a pattern, where a declaration's variable may also follow (`x is int? n`).
    Pattern,
}

/// `and` and `or`, which combine patterns and so never name a pattern's variable.
fn is_combinator(name: &str) -> bool {
    name == "and" || name == "or"
}

/// The names of a chain of identifiers and member accesses, `A.B<C>.D`, as a type's parts;
/// `None` for anything else.
fn name_chain(expr: &Expr) -> Option<Vec<TypeNamePart>> {
    match &expr.kind {
        ExprKind::Ident { name, type_args } => Some(vec![TypeNamePart { name: name.clone(), type_args: type_args.clone() }]),
        ExprKind::Member { receiver, name, type_args, null_conditional: false } => {
            let mut parts = name_chain(receiver)?;
            parts.push(TypeNamePart { name: name.clone(), type_args: type_args.clone() });
            Some(parts)
        }
        _ => None,
    }
}

/// A written type that is also an expression: a dotted name with no type arguments, no
/// `?`, no rank. Inside a pattern Roslyn reads such a name as a constant, which is the
/// reading `Color.Red` needs.
fn name_chain_type(ty: &TypeRef) -> bool {
    ty.array_ranks.is_empty()
        && !ty.nullable
        && ty.pointer_depth == 0
        && matches!(&ty.kind, TypeRefKind::Named(parts) if parts.iter().all(|p| p.type_args.is_empty()))
}

/// Whether a token can begin an expression, for the `?` after a type.
fn can_start_expression(kind: &TokenKind) -> bool {
    match kind {
        TokenKind::Ident(_)
        | TokenKind::PseudoVar(_)
        | TokenKind::Int { .. }
        | TokenKind::Real { .. }
        | TokenKind::Decimal(_)
        | TokenKind::Char(_)
        | TokenKind::Str(_)
        | TokenKind::InterpolatedStr(_)
        | TokenKind::LParen
        | TokenKind::LBracket
        | TokenKind::Minus
        | TokenKind::Plus
        | TokenKind::Bang
        | TokenKind::Tilde
        | TokenKind::PlusPlus
        | TokenKind::MinusMinus
        | TokenKind::Amp
        | TokenKind::Star
        | TokenKind::Caret
        | TokenKind::Dot => true,
        TokenKind::Keyword(kw) => !matches!(kw, Keyword::Is | Keyword::As | Keyword::In | Keyword::Out | Keyword::Static),
        _ => false,
    }
}

/// Whether a token after a complete expression would continue it: an operator, a member
/// access, a call, an index, the parts of a conditional, an assignment, a lambda arrow.
fn can_continue_expression(kind: &TokenKind) -> bool {
    binary_op(kind).is_some()
        || matches!(
            kind,
            TokenKind::Dot
                | TokenKind::QuestionDot
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::QuestionBracket
                | TokenKind::PlusPlus
                | TokenKind::MinusMinus
                | TokenKind::Question
                | TokenKind::QuestionQuestion
                | TokenKind::Colon
                | TokenKind::Eq
                | TokenKind::CompoundAssign(_)
                | TokenKind::FatArrow
                | TokenKind::Arrow
                | TokenKind::Keyword(Keyword::Is | Keyword::As)
        )
}

// ------------------------------------------------------------------- interpolation

fn find_hole_end(body: &str, from: usize) -> Option<usize> {
    let bytes = body.as_bytes();
    let mut depth = 0usize;
    let mut i = from;
    let mut in_string = false;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => in_string = !in_string,
            b'{' if !in_string => depth += 1,
            b'}' if !in_string => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// `{expr:format}` — the colon that separates a format, which is not a colon inside the
/// expression (`a ? b : c` is legal in a hole, so depth has to be tracked).
fn split_format(hole: &str) -> Option<(&str, &str)> {
    let bytes = hole.as_bytes();
    let mut depth = 0usize;
    let mut conditionals = 0usize;
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b'?' if depth == 0 => conditionals += 1,
            b':' if depth == 0 => {
                if conditionals == 0 {
                    return Some((&hole[..i], &hole[i + 1..]));
                }
                conditionals -= 1;
            }
            _ => {}
        }
    }
    None
}

fn split_alignment(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return Some((&text[..i], &text[i + 1..])),
            _ => {}
        }
    }
    None
}

fn shift(span: Span, by: usize) -> Span {
    Span { start: span.start + by as u32, end: span.end + by as u32 }
}

/// Re-base a subtree parsed from a slice of the original text.
fn shift_expr(mut expr: Expr, by: usize) -> Expr {
    expr.span = shift(expr.span, by);
    let rebase = |e: Box<Expr>| Box::new(shift_expr(*e, by));
    expr.kind = match expr.kind {
        ExprKind::Member { receiver, name, type_args, null_conditional } => {
            ExprKind::Member { receiver: rebase(receiver), name, type_args, null_conditional }
        }
        ExprKind::Invoke { callee, args } => ExprKind::Invoke {
            callee: rebase(callee),
            args: args
                .into_iter()
                .map(|a| Argument { value: shift_expr(a.value, by), ..a })
                .collect(),
        },
        ExprKind::Index { receiver, args, null_conditional } => ExprKind::Index {
            receiver: rebase(receiver),
            args: args.into_iter().map(|e| shift_expr(e, by)).collect(),
            null_conditional,
        },
        ExprKind::Unary { op, operand } => ExprKind::Unary { op, operand: rebase(operand) },
        ExprKind::Binary { op, left, right } => {
            ExprKind::Binary { op, left: rebase(left), right: rebase(right) }
        }
        ExprKind::Conditional { condition, when_true, when_false } => ExprKind::Conditional {
            condition: rebase(condition),
            when_true: rebase(when_true),
            when_false: rebase(when_false),
        },
        ExprKind::Coalesce { left, right } => {
            ExprKind::Coalesce { left: rebase(left), right: rebase(right) }
        }
        ExprKind::Paren(inner) => ExprKind::Paren(rebase(inner)),
        ExprKind::Is { operand, mut ty } => {
            shift_type(&mut ty, by);
            ExprKind::Is { operand: rebase(operand), ty }
        }
        ExprKind::IsPattern { operand, pattern } => {
            ExprKind::IsPattern { operand: rebase(operand), pattern: Box::new(shift_pattern(*pattern, by)) }
        }
        ExprKind::Switch { governing, arms } => ExprKind::Switch {
            governing: rebase(governing),
            arms: arms
                .into_iter()
                .map(|arm| SwitchArm {
                    pattern: shift_pattern(arm.pattern, by),
                    guard: arm.guard.map(rebase),
                    value: rebase(arm.value),
                    span: shift(arm.span, by),
                })
                .collect(),
        },
        other => other,
    };
    expr
}

fn shift_type(ty: &mut TypeRef, by: usize) {
    ty.span = shift(ty.span, by);
}

fn shift_designation(designation: Designation, by: usize) -> Designation {
    match designation {
        Designation::Single { name, span } => Designation::Single { name, span: shift(span, by) },
        Designation::Discard(span) => Designation::Discard(shift(span, by)),
        Designation::Parenthesized(parts) => {
            Designation::Parenthesized(parts.into_iter().map(|d| shift_designation(d, by)).collect())
        }
    }
}

/// [`shift_expr`] for a pattern in an interpolation hole (`$"{x is null}"`).
fn shift_pattern(pattern: Pattern, by: usize) -> Pattern {
    let rebase = |e: Box<Expr>| Box::new(shift_expr(*e, by));
    let sub = |p: Box<Pattern>| Box::new(shift_pattern(*p, by));
    let subs = |list: Option<Vec<Subpattern>>| {
        list.map(|l| {
            l.into_iter()
                .map(|s| Subpattern { name: s.name.map(|n| shift_expr(n, by)), pattern: shift_pattern(s.pattern, by) })
                .collect()
        })
    };
    let kind = match pattern.kind {
        PatternKind::Constant(value) => PatternKind::Constant(rebase(value)),
        PatternKind::Type(mut ty) => {
            shift_type(&mut ty, by);
            PatternKind::Type(ty)
        }
        PatternKind::Declaration { mut ty, designation } => {
            shift_type(&mut ty, by);
            PatternKind::Declaration { ty, designation: shift_designation(designation, by) }
        }
        PatternKind::Var(designation) => PatternKind::Var(shift_designation(designation, by)),
        PatternKind::Discard => PatternKind::Discard,
        PatternKind::Not(inner) => PatternKind::Not(sub(inner)),
        PatternKind::And(a, b) => PatternKind::And(sub(a), sub(b)),
        PatternKind::Or(a, b) => PatternKind::Or(sub(a), sub(b)),
        PatternKind::Paren(inner) => PatternKind::Paren(sub(inner)),
        PatternKind::Relational { op, value } => PatternKind::Relational { op, value: rebase(value) },
        PatternKind::Recursive { mut ty, positional, properties, designation } => {
            if let Some(ty) = ty.as_mut() {
                shift_type(ty, by);
            }
            PatternKind::Recursive {
                ty,
                positional: subs(positional),
                properties: subs(properties),
                designation: designation.map(|d| shift_designation(d, by)),
            }
        }
        PatternKind::List { patterns, designation } => PatternKind::List {
            patterns: patterns.into_iter().map(|p| shift_pattern(p, by)).collect(),
            designation: designation.map(|d| shift_designation(d, by)),
        },
        PatternKind::Slice(inner) => PatternKind::Slice(inner.map(sub)),
    };
    Pattern { kind, span: shift(pattern.span, by) }
}
