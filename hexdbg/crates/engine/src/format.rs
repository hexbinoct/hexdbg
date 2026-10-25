//! Value formatting a client asks for (2026-10-24): DAP's `ValueFormat { hex }`
//! (`supportsValueFormattingOptions`), and Visual Studio's format specifiers on a watch --
//! `x, h` (hex), `x, d` (decimal, overriding a hex request), `s, nq` (a string without its
//! quotes). Applied to the *answer* -- the text of the `Variable`s a request returns, by
//! their type -- and never inside the evaluation: a computed value's text is parsed back
//! mid-chain (`parse_primitive`), and a hex number there would be a wrong number.
//!
//! The widths are Visual Studio's: the type's size in hex digits, two's complement for a
//! negative (`-1` as an `int` is `0xffffffff`), and a `char` as its code point with the
//! character (`0x0041 'A'`). Anything that is not an integral number -- a float, a bool, an
//! enum by name, an object -- is left as it is.

use crate::values::Variable;

/// A format specifier a watch expression ends with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Specifier {
    Hex,
    Decimal,
    NoQuotes,
}

/// `expr, spec` split at its last top-level comma, where what follows is a specifier this
/// engine knows; `None` for an expression with no specifier (a comma inside a call's
/// arguments, an indexer's or a string literal is not one).
pub fn split(expression: &str) -> Option<(&str, Specifier)> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut last = None;
    for (i, c) in expression.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => last = Some(i),
            _ => {}
        }
    }
    let at = last?;
    let (head, tail) = (expression[..at].trim(), expression[at + 1..].trim());
    let spec = match tail {
        "h" | "H" | "x" | "X" => Specifier::Hex,
        "d" | "D" => Specifier::Decimal,
        "nq" => Specifier::NoQuotes,
        _ => return None,
    };
    (!head.is_empty()).then_some((head, spec))
}

/// A value's text in hex, by its type: `None` where the type is not an integral one or the
/// text is not a number of it (an error, a refusal, an offer).
pub fn hex(value: &str, type_name: &str) -> Option<String> {
    let base = type_name.trim_end_matches('?');
    let digits = match base {
        "sbyte" | "byte" => 2,
        "short" | "ushort" | "char" => 4,
        "int" | "uint" => 8,
        "long" | "ulong" | "nint" | "nuint" => 16,
        _ => return None,
    };
    if base == "char" {
        // `65 'A'`: the code point first.
        let (code, rest) = value.split_once(' ').unwrap_or((value, ""));
        let n: u32 = code.parse().ok()?;
        let rest = if rest.is_empty() { String::new() } else { format!(" {rest}") };
        return Some(format!("0x{n:0digits$x}{rest}"));
    }
    let n: i128 = value.parse().ok()?;
    let bits = digits * 4;
    let masked = (n as u128) & ((1u128 << bits) - 1);
    Some(format!("0x{masked:0digits$x}"))
}

/// A string's text without its quotes and escapes, as `nq` shows it; `None` for anything
/// that is not a string.
pub fn unquoted(value: &str, type_name: &str) -> Option<String> {
    if type_name != "string" {
        return None;
    }
    crate::eval::string_literal(value)
}

/// Apply hex to every variable of an answer, except one whose own expression asked for
/// decimal (`x, d`).
pub fn hex_all(vars: &mut [Variable]) {
    for v in vars {
        if split(&v.name).map(|(_, s)| s) == Some(Specifier::Decimal) {
            continue;
        }
        if let Some(text) = hex(&v.value, &v.type_name) {
            v.value = text;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_specifier_is_the_last_top_level_comma() {
        assert_eq!(split("x, h"), Some(("x", Specifier::Hex)));
        assert_eq!(split("s,nq"), Some(("s", Specifier::NoQuotes)));
        assert_eq!(split("Max(a, b), d"), Some(("Max(a, b)", Specifier::Decimal)));
        assert_eq!(split("Max(a, b)"), None);
        assert_eq!(split("dict[\"a, h\"]"), None);
        assert_eq!(split("grid[1, 2]"), None);
        assert_eq!(split("x, y"), None);
        assert_eq!(split(", h"), None);
    }

    #[test]
    fn hex_is_the_types_width_in_twos_complement() {
        assert_eq!(hex("10", "int").as_deref(), Some("0x0000000a"));
        assert_eq!(hex("-1", "int").as_deref(), Some("0xffffffff"));
        assert_eq!(hex("255", "byte").as_deref(), Some("0xff"));
        assert_eq!(hex("-2", "sbyte").as_deref(), Some("0xfe"));
        assert_eq!(hex("-7", "long").as_deref(), Some("0xfffffffffffffff9"));
        assert_eq!(hex("18446744073709551615", "ulong").as_deref(), Some("0xffffffffffffffff"));
        assert_eq!(hex("65 'A'", "char").as_deref(), Some("0x0041 'A'"));
        assert_eq!(hex("5", "int?").as_deref(), Some("0x00000005"));
        assert_eq!(hex("null", "int?"), None);
        assert_eq!(hex("1.5", "double"), None);
        assert_eq!(hex("Red", "Ns.Color"), None);
        assert_eq!(hex("<error: x>", "int"), None);
    }

    #[test]
    fn no_quotes_reads_the_string_back() {
        assert_eq!(unquoted("\"a\\tb\"", "string").as_deref(), Some("a\tb"));
        assert_eq!(unquoted("5", "int"), None);
    }
}
