//! The lexer against the suite's own expressions.
//!
//! `tests/corpus/expressions.txt` is every expression the difftest suite asks — real watch
//! expressions from netcoredbg's test suite and ours, harvested by
//! `difftest/tools/harvest_expressions.py`. `tests/corpus/roslyn.jsonl` is Roslyn's reading
//! of each one, produced offline by `tools/roslyn-oracle` and committed so this test runs
//! on a machine with no .NET SDK.
//!
//! At M0 the claim is narrow and worth making anyway: the lexer accepts everything C#
//! accepts, refuses the same three the compiler refuses, and its spans tile the input. The
//! AST comparison is M1, when there is an AST.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use csharp_expr::{lex, TokenKind};

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("corpus")
}

fn expressions() -> Vec<String> {
    let text = fs::read_to_string(corpus_dir().join("expressions.txt"))
        .expect("the corpus is committed; re-run difftest/tools/harvest_expressions.py");
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.to_string())
        .collect()
}

/// expression -> the Roslyn diagnostic ids it produced, from the committed oracle run.
fn oracle() -> HashMap<String, Vec<String>> {
    let text = fs::read_to_string(corpus_dir().join("roslyn.jsonl"))
        .expect("the oracle snapshot is committed; re-run tools/roslyn-oracle");
    let mut out = HashMap::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let expression = json_string_field(line, "\"expression\":").unwrap_or_default();
        let ids = json_ids(line);
        out.insert(expression, ids);
    }
    out
}

#[test]
fn every_corpus_expression_has_an_oracle_reading() {
    let oracle = oracle();
    let missing: Vec<_> =
        expressions().into_iter().filter(|e| !oracle.contains_key(e)).collect();
    assert!(
        missing.is_empty(),
        "{} expressions have no oracle record; re-run tools/roslyn-oracle over the corpus. First: {:?}",
        missing.len(),
        &missing[..missing.len().min(5)]
    );
}

#[test]
fn the_lexer_accepts_everything_roslyn_accepts() {
    let oracle = oracle();
    let mut disagreements = Vec::new();
    for expression in expressions() {
        let lexed = lex(&expression);
        let roslyn_ok = oracle.get(&expression).map(|ids| ids.is_empty()).unwrap_or(false);
        if roslyn_ok && !lexed.is_ok() {
            disagreements.push(format!(
                "{expression:?}: Roslyn parses it, the lexer says {:?}",
                lexed.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>()
            ));
        }
    }
    assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
}

#[test]
fn the_lexer_never_hangs_or_panics_on_the_corpus() {
    for expression in expressions() {
        let lexed = lex(&expression);
        assert!(
            matches!(lexed.tokens.last().map(|t| &t.kind), Some(TokenKind::Eof)),
            "{expression:?} did not lex to an end-of-expression token"
        );
    }
}

#[test]
fn spans_are_in_order_and_inside_the_text() {
    for expression in expressions() {
        let lexed = lex(&expression);
        let mut previous_end = 0u32;
        for token in &lexed.tokens {
            assert!(
                token.span.start >= previous_end,
                "{expression:?}: token spans go backwards at {}",
                token.span
            );
            assert!(
                token.span.end as usize <= expression.len(),
                "{expression:?}: a span runs past the end of the text"
            );
            previous_end = token.span.end;
        }
    }
}

/// The three the compiler refuses are refused for a reason worth keeping: they are
/// netcoredbg's own tests asking what an empty index does, and the answer is CS0443.
#[test]
fn the_expressions_roslyn_refuses_are_the_ones_we_expect() {
    let refused: Vec<_> = oracle()
        .into_iter()
        .filter(|(_, ids)| !ids.is_empty())
        .map(|(expr, ids)| format!("{expr} {ids:?}"))
        .collect();
    let mut refused = refused;
    refused.sort();
    assert_eq!(
        refused,
        vec![
            "array1[] [\"CS0443\"]".to_string(),
            "multi_array2[,] [\"CS0443\", \"CS0443\"]".to_string(),
            "multi_array2[] [\"CS0443\"]".to_string(),
        ],
        "the corpus grew a new expression Roslyn refuses; check it is deliberate, then update this test"
    );
}

// A two-field reader, rather than a serde dependency for a test: the oracle's shape is ours
// and it is one line per record.
fn json_string_field(line: &str, key: &str) -> Option<String> {
    let start = line.find(key)? + key.len();
    let rest = &line[start..];
    let rest = rest.trim_start();
    let mut chars = rest.char_indices();
    if chars.next()?.1 != '"' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for (_, c) in chars {
        if escaped {
            out.push(match c {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            });
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

fn json_ids(line: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let Some(start) = line.find("\"diagnostics\":") else {
        return ids;
    };
    let rest = &line[start..];
    let mut search = rest;
    while let Some(at) = search.find("\"id\":") {
        search = &search[at + 5..];
        if let Some(id) = json_string_field(&format!("\"id\":{search}"), "\"id\":") {
            ids.push(id);
        }
    }
    ids
}
