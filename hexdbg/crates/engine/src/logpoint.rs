//! A logpoint's message: a `SourceBreakpoint` with a `logMessage` writes instead of
//! stopping. Every `{expression}` in the message is evaluated in the stopping frame by the
//! same evaluator `evaluate` uses and replaced by what it renders; `{{` and `}}` are
//! literal braces. An expression the evaluator refuses is rendered in place, in braces,
//! as the refusal it gave: a logpoint that failed whole would say nothing at all, and the
//! refusal text is what the user would have seen in the watch window for the same
//! expression. A `{` that is never closed is text.
//!
//! **A hole that throws renders what the watch window shows for a throw** (`EVALUATOR.md`
//! section 8 question 4, built 2026-10-25): `{'d[7]' threw an exception of type
//! 'System.Collections.Generic.KeyNotFoundException'}`, still in braces -- the braces are
//! what says a hole is not a value. The rule above is the reason: the hole says what the
//! watch window would have said, and the watch window now tells a throw from a refusal, so
//! the hole does too, and a refusal keeps its own sentence.
//!
//! This is the primitive `ROADMAP.md` §5's trace-collect is built on, which is why the
//! splitting is separate from the evaluating and tested on its own.

/// One piece of a message, after splitting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    Expression(String),
}

/// Split a message into text and the expressions to evaluate.
pub fn pieces(message: &str) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    let mut text = String::new();
    let mut rest = message;
    while let Some(c) = rest.chars().next() {
        match c {
            '{' if rest.starts_with("{{") => {
                text.push('{');
                rest = &rest[2..];
            }
            '}' if rest.starts_with("}}") => {
                text.push('}');
                rest = &rest[2..];
            }
            '{' => match rest[1..].find('}') {
                Some(close) => {
                    let expression = rest[1..1 + close].trim();
                    if expression.is_empty() {
                        text.push_str("{}");
                    } else {
                        if !text.is_empty() {
                            out.push(Piece::Text(std::mem::take(&mut text)));
                        }
                        out.push(Piece::Expression(expression.to_string()));
                    }
                    rest = &rest[1 + close + 1..];
                }
                None => {
                    text.push_str(rest);
                    rest = "";
                }
            },
            _ => {
                text.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    if !text.is_empty() {
        out.push(Piece::Text(text));
    }
    out
}

/// What a hole that failed renders, inside its braces: a throw as the watch window's result
/// for it, anything else as the refusal's own sentence.
pub fn hole_failed(expression: &str, error: &crate::Error) -> String {
    match error {
        crate::Error::Thrown(thrown) => thrown.result_text(expression),
        other => other.to_string(),
    }
}

/// Render a message, `evaluate` answering each expression with its rendering or the
/// refusal to put in its place.
pub fn render(message: &str, mut evaluate: impl FnMut(&str) -> std::result::Result<String, String>) -> String {
    let mut out = String::with_capacity(message.len());
    for piece in pieces(message) {
        match piece {
            Piece::Text(t) => out.push_str(&t),
            Piece::Expression(e) => match evaluate(&e) {
                Ok(value) => out.push_str(&value),
                Err(refusal) => {
                    out.push('{');
                    out.push_str(&refusal);
                    out.push('}');
                }
            },
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_with_frame(message: &str) -> String {
        render(message, |expr| match expr {
            "i" => Ok("3".into()),
            "name" => Ok("\"Bo\"".into()),
            "i + 1" => Ok("4".into()),
            other => Err(format!("The name '{other}' does not exist in the current context")),
        })
    }

    /// A throw renders as the watch window's answer for it, a refusal as its sentence.
    #[test]
    fn a_hole_that_throws_says_so_and_a_refusal_keeps_its_sentence() {
        let thrown = crate::Error::thrown("System.DivideByZeroException", "Attempted to divide by zero", None);
        assert_eq!(hole_failed("i / zero", &thrown), "'i / zero' threw an exception of type 'System.DivideByZeroException'");
        let refused = crate::Error::Message("The name 'x' does not exist in the current context".into());
        assert_eq!(hole_failed("x", &refused), "The name 'x' does not exist in the current context");
        let line = render("q = {i / zero}", |e| Err(hole_failed(e, &thrown)));
        assert_eq!(line, "q = {'i / zero' threw an exception of type 'System.DivideByZeroException'}");
    }

    #[test]
    fn expressions_are_split_from_text_and_braces_escape() {
        assert_eq!(pieces("plain"), vec![Piece::Text("plain".into())]);
        assert_eq!(pieces("i = {i}"), vec![Piece::Text("i = ".into()), Piece::Expression("i".into())]);
        assert_eq!(pieces("{ i + 1 } then"), vec![Piece::Expression("i + 1".into()), Piece::Text(" then".into())]);
        assert_eq!(pieces("{{not}} {i}"), vec![Piece::Text("{not} ".into()), Piece::Expression("i".into())]);
        assert_eq!(pieces("a {} b"), vec![Piece::Text("a {} b".into())]);
        assert_eq!(pieces("open {i"), vec![Piece::Text("open {i".into())]);
        assert_eq!(pieces("close }"), vec![Piece::Text("close }".into())]);
        assert_eq!(pieces(""), Vec::<Piece>::new());
    }

    #[test]
    fn a_message_renders_values_and_refusals_in_place() {
        assert_eq!(render_with_frame("i = {i}, name = {name}"), "i = 3, name = \"Bo\"");
        assert_eq!(render_with_frame("{i + 1} {{literal}}"), "4 {literal}");
        assert_eq!(render_with_frame("x is {x}"), "x is {The name 'x' does not exist in the current context}");
        assert_eq!(render_with_frame("no expressions"), "no expressions");
        assert_eq!(render_with_frame("unicode é {i} ✓"), "unicode é 3 ✓");
    }
}
