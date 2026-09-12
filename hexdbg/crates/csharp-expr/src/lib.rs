//! A C# *expression* parser: what a debugger's watch window and breakpoint conditions
//! need, and deliberately nothing else. No statements, no declarations, no query syntax
//! (`from … select`; the method-chain form is just invocation).
//!
//! M0 is the skeleton — spans, tokens, the lexer, the AST and diagnostics, all public,
//! because `cil` and the engine's binder are written against these types while the parser
//! itself is still being built (`hexdbg/EVALUATOR.md` §5, M1). Everything here is
//! `no_std`-shaped in spirit: no engine dependency, no COM, no debuggee. That is what lets
//! the parser be diffed against Roslyn offline, and what lets this crate be published on
//! its own later (§7).
//!
//! The oracle is Roslyn, run offline by `tools/roslyn-oracle`, never in the debugger.

#![forbid(unsafe_code)]

pub mod ast;
pub mod canonical;
pub mod diagnostic;
pub mod lexer;
pub mod parser;
pub mod span;
pub mod token;

pub use ast::{BinaryOp, Expr, ExprKind, Literal, UnaryOp};
pub use canonical::canonical;
pub use diagnostic::{Diagnostic, DiagnosticKind};
pub use lexer::{lex, Lexed};
pub use parser::{parse, Parsed};
pub use span::Span;
pub use token::{Token, TokenKind};
