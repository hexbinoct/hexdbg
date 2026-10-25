//! The parser against Roslyn, over every expression we can lay hands on.
//!
//! Two corpora, both with a committed oracle reading beside them so this runs on a machine
//! with no .NET SDK:
//!
//! * **`expressions.txt`** — every expression the difftest suite asks (1,222 of them),
//!   harvested by `difftest/tools/harvest_expressions.py`. Real watch expressions from
//!   netcoredbg's test suite and ours: wide, and written by people trying to break an
//!   evaluator.
//! * **`grammar.txt`** — expressions the suite does *not* ask, written to break a parser.
//!   It exists because of a negative control: giving `*` the same precedence as `+` passed
//!   the entire suite corpus, since nothing in it mixes two arithmetic levels without
//!   parentheses. A corpus that cannot fail measures nothing.
//!
//! The comparison is `canonical.rs`'s rendering on both sides — see that file for why it is
//! a string rather than a tree walk, and what the two deliberate weakenings are.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use csharp_expr::{canonical, lex, parse, TokenKind};

/// (corpus file, the oracle's reading of it)
const CORPORA: &[(&str, &str)] = &[
    ("expressions.txt", "roslyn.jsonl"),
    ("grammar.txt", "roslyn-grammar.jsonl"),
];

/// Expressions we accept and C# does not, on purpose. `$exception` is what every debugger
/// calls the exception being handled and what no compiler has ever heard of; Roslyn reports
/// CS1056 ("unexpected character '$'"). Listed rather than skipped, so that accepting one
/// stays a decision instead of becoming an accident.
const DELIBERATE_DIVERGENCES: &[&str] = &[
    "$exception",
    "$exception.Message",
    "$exception.InnerException.StackTrace",
];

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("corpus")
}

fn expressions(file: &str) -> Vec<String> {
    let text = fs::read_to_string(corpus_dir().join(file))
        .unwrap_or_else(|e| panic!("{file}: {e}; re-run difftest/tools/harvest_expressions.py"));
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| l.to_string())
        .collect()
}

/// One oracle record: what Roslyn made of an expression.
struct Reading {
    canonical: String,
    diagnostic_ids: Vec<String>,
}

impl Reading {
    fn accepted(&self) -> bool {
        self.diagnostic_ids.is_empty()
    }
}

fn oracle(file: &str) -> HashMap<String, Reading> {
    let text = fs::read_to_string(corpus_dir().join(file))
        .unwrap_or_else(|e| panic!("{file}: {e}; re-run tools/roslyn-oracle over the corpus"));
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let expression = json_string_field(line, "\"expression\":").unwrap_or_default();
            let canonical = json_string_field(line, "\"canonical\":").unwrap_or_default();
            (expression, Reading { canonical, diagnostic_ids: json_ids(line) })
        })
        .collect()
}

/// **The milestone's own test.** For every expression Roslyn accepts, our parse and its
/// parse must render to the same canonical string. A disagreement is not a matter of
/// style: it means the two read the same text as different expressions, and a debugger
/// that reads `a < b > c` differently from the compiler answers confidently and wrongly.
#[test]
fn our_parse_agrees_with_roslyn_over_both_corpora() {
    let mut disagreements = Vec::new();
    let mut compared = 0usize;

    for (corpus, oracle_file) in CORPORA {
        let oracle = oracle(oracle_file);
        for expression in expressions(corpus) {
            let Some(reading) = oracle.get(&expression) else {
                disagreements.push(format!("{expression:?}: no oracle record ({oracle_file})"));
                continue;
            };
            if !reading.accepted() {
                continue; // refused by C#; tested by the two tests below instead
            }

            let parsed = parse(&expression);
            let Some(expr) = &parsed.expr else {
                disagreements.push(format!("{expression:?}: we produced no expression at all"));
                continue;
            };
            if !parsed.diagnostics.is_empty() {
                disagreements.push(format!(
                    "{expression:?}: Roslyn parses it, we report {:?}",
                    parsed.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>()
                ));
                continue;
            }

            compared += 1;
            let ours = canonical(expr, &expression);
            if ours != reading.canonical {
                disagreements.push(format!(
                    "{expression:?}\n    roslyn: {}\n    ours:   {}",
                    reading.canonical, ours
                ));
            }
        }
    }

    assert!(
        disagreements.is_empty(),
        "{} of {compared} expressions parse differently from Roslyn:\n{}",
        disagreements.len(),
        disagreements.join("\n")
    );
    assert!(compared > 1_300, "only {compared} expressions were compared; a corpus shrank");
}

/// What C# refuses, we refuse — except where we mean not to, and then we say so.
#[test]
fn we_refuse_what_roslyn_refuses_apart_from_the_listed_exceptions() {
    for (_, oracle_file) in CORPORA {
        for (expression, reading) in oracle(oracle_file) {
            if reading.accepted() {
                continue;
            }
            let parsed = parse(&expression);
            if DELIBERATE_DIVERGENCES.contains(&expression.as_str()) {
                assert!(
                    parsed.expr.is_some() && parsed.diagnostics.is_empty(),
                    "{expression:?} is listed as a deliberate divergence but we refuse it too; \
                     remove it from the list"
                );
                continue;
            }
            assert!(
                !parsed.diagnostics.is_empty(),
                "{expression:?}: Roslyn reports {:?} and we accepted it silently",
                reading.diagnostic_ids
            );
        }
    }
}

/// The set of expressions C# refuses is small and each one is there for a reason. Pinning
/// it means a fourth has to be looked at rather than absorbed.
#[test]
fn the_expressions_roslyn_refuses_are_the_ones_we_expect() {
    let mut refused: Vec<String> = CORPORA
        .iter()
        .flat_map(|(_, oracle_file)| oracle(oracle_file))
        .filter(|(_, reading)| !reading.accepted())
        .map(|(expression, reading)| format!("{expression} {:?}", reading.diagnostic_ids))
        .collect();
    refused.sort();

    assert_eq!(
        refused,
        vec![
            // netcoredbg's own tests, asking what an empty index does
            "array1[] [\"CS0443\"]".to_string(),
            "multi_array2[,] [\"CS0443\", \"CS0443\"]".to_string(),
            "multi_array2[] [\"CS0443\"]".to_string(),
            // the grammar corpus's: after `int?`, `and` followed by something that is not a
            // pattern makes Roslyn read the `?` as a conditional's (2026-10-25)
            "x is int? and > 5 [\"CS1003\", \"CS1733\"]".to_string(),
            // ours, and not C# at all
            "$exception [\"CS1525\", \"CS1073\", \"CS1056\"]".to_string(),
            "$exception.InnerException.StackTrace [\"CS1525\", \"CS1073\", \"CS1056\"]".to_string(),
            "$exception.Message [\"CS1525\", \"CS1073\", \"CS1056\"]".to_string(),
        ]
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>(),
        "a corpus grew an expression Roslyn refuses; check it is deliberate, then update this test"
    );
}

#[test]
fn every_corpus_expression_has_an_oracle_reading() {
    for (corpus, oracle_file) in CORPORA {
        let oracle = oracle(oracle_file);
        let missing: Vec<_> =
            expressions(corpus).into_iter().filter(|e| !oracle.contains_key(e)).collect();
        assert!(
            missing.is_empty(),
            "{corpus}: {} expressions have no oracle record; re-run tools/roslyn-oracle. First: {:?}",
            missing.len(),
            &missing[..missing.len().min(5)]
        );
    }
}

#[test]
fn the_lexer_never_hangs_or_panics_and_its_spans_tile_the_text() {
    for (corpus, _) in CORPORA {
        for expression in expressions(corpus) {
            let lexed = lex(&expression);
            assert!(
                matches!(lexed.tokens.last().map(|t| &t.kind), Some(TokenKind::Eof)),
                "{expression:?} did not lex to an end-of-expression token"
            );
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
}

// A two-field reader, rather than a serde dependency for a test: the oracle's shape is ours
// and it is one line per record.
fn json_string_field(line: &str, key: &str) -> Option<String> {
    let start = line.find(key)? + key.len();
    let rest = line[start..].trim_start();
    let mut chars = rest.chars();
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for c in chars {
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
    let mut search = &line[start..];
    while let Some(at) = search.find("\"id\":") {
        search = &search[at + 5..];
        if let Some(id) = json_string_field(&format!("\"id\":{search}"), "\"id\":") {
            ids.push(id);
        }
    }
    ids
}
