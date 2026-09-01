//! The Phase 1 expression evaluator: identifiers, field access, array `Length` and
//! indexing by an integer literal. Nothing else — Phase 3 owns the real evaluator
//! (`ROADMAP.md` §4B, B3) — and anything else is refused with a message that says so,
//! because `error: 0xADDR` is the failure `difftest/README.md` records as the worst one a
//! debugger can hand an agent.

use icordebug::*;

use crate::frames::{self, FrameInfo};
use crate::module::Modules;
use crate::values;
use crate::{Error, Result};

#[derive(Debug, PartialEq, Clone)]
enum Tok {
    Ident(String),
    Dot,
    LBracket,
    RBracket,
    Comma,
    Int(u32),
}

fn tokenize(expr: &str) -> Result<Vec<Tok>> {
    let mut out = Vec::new();
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '.' {
            out.push(Tok::Dot);
            i += 1;
        } else if c == '[' {
            out.push(Tok::LBracket);
            i += 1;
        } else if c == ']' {
            out.push(Tok::RBracket);
            i += 1;
        } else if c == ',' {
            out.push(Tok::Comma);
            i += 1;
        } else if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            out.push(Tok::Int(text.parse().map_err(|_| Error::Message(format!("'{text}' is not a valid index")))?));
        } else if c.is_alphabetic() || c == '_' || c == '@' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(Tok::Ident(chars[start..i].iter().collect::<String>().trim_start_matches('@').to_string()));
        } else {
            return Err(unsupported(expr));
        }
    }
    Ok(out)
}

fn unsupported(expr: &str) -> Error {
    Error::Unsupported(format!(
        "'{expr}' is not evaluated: Phase 1 supports identifiers, field access (a.b.c), array Length and \
         indexing by integers (a[0], g[1, 2]); properties, method calls, operators and literals are Phase 3"
    ))
}

/// Evaluate `expr` in the frame. The result is a live value handle, stop-scoped like every
/// other.
pub fn evaluate(expr: &str, frame: &FrameInfo, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    let toks = tokenize(expr)?;
    let mut it = toks.into_iter().peekable();
    let Some(Tok::Ident(name)) = it.next() else { return Err(unsupported(expr)) };
    let locals = frames::locals(frame, modules)?;
    let raw_frame = Some(&frame.frame);
    let mut current = match locals.iter().find(|(n, _)| *n == name) {
        Some((_, v)) => v.clone(),
        None => match resolve_bare_identifier(&name, &locals, frame, modules) {
            Ok(v) => v,
            Err(not_found) => {
                // `Type.member`: a static of a type named in the frame's module.
                let mut ahead = it.clone();
                match (ahead.next(), ahead.next()) {
                    (Some(Tok::Dot), Some(Tok::Ident(member))) => match type_static(&name, &member, frame, modules)? {
                        Some(v) => {
                            it.next();
                            it.next();
                            v
                        }
                        None => return Err(not_found),
                    },
                    _ => return Err(not_found),
                }
            }
        },
    };

    while let Some(tok) = it.next() {
        match tok {
            Tok::Dot => {
                let Some(Tok::Ident(member)) = it.next() else { return Err(unsupported(expr)) };
                if member == "Length" {
                    if let Some(n) = values::array_length(&current)? {
                        return synthesize_int(n as i32, frame, modules, &current);
                    }
                }
                current = values::member(&current, &member, modules, raw_frame)?;
            }
            Tok::LBracket => {
                let mut indices = Vec::new();
                loop {
                    let Some(Tok::Int(index)) = it.next() else { return Err(unsupported(expr)) };
                    indices.push(index);
                    match it.next() {
                        Some(Tok::RBracket) => break,
                        Some(Tok::Comma) => continue,
                        _ => return Err(unsupported(expr)),
                    }
                }
                current = if indices.len() == 1 {
                    values::array_element(&current, indices[0])?
                } else {
                    values::array_element_at(&current, &indices)?
                };
            }
            _ => return Err(unsupported(expr)),
        }
    }
    Ok(current)
}

/// There is no way to conjure an `ICorDebugValue` for a computed integer without a
/// func-eval, so `Length` is answered as a synthetic: the caller renders it from the text
/// we hand back through a marker error the session turns into a plain result.
fn synthesize_int(n: i32, _frame: &FrameInfo, _modules: &Modules, _from: &ComPtr<ICorDebugValue>) -> Result<ComPtr<ICorDebugValue>> {
    Err(Error::Synthetic { value: n.to_string(), type_name: "int".into() })
}

/// `Type.member` where `Type` is a non-generic type of the frame's module: the simple name,
/// the name in the current class's namespace, or a type nested in the current class.
/// Generic types need their arguments to make an `ICorDebugType`; Phase 3.
fn type_static(type_name: &str, member: &str, frame: &FrameInfo, modules: &Modules) -> Result<Option<ComPtr<ICorDebugValue>>> {
    let (Some(module_idx), Some(function)) = (frame.module, &frame.function) else { return Ok(None) };
    let module = modules.get(module_idx).unwrap();
    let props = module.metadata.method_props(frame.method_token)?;
    let current_class = module.metadata.type_def_full_name(props.class).unwrap_or_default();
    let namespace = current_class.rsplit_once('.').map(|(ns, _)| ns.to_string()).unwrap_or_default();
    let mut candidates = vec![(type_name.to_string(), 0u32)];
    if !namespace.is_empty() {
        candidates.push((format!("{namespace}.{type_name}"), 0));
    }
    candidates.push((type_name.to_string(), props.class));
    let _ = function;
    for (name, enclosing) in candidates {
        if let Some(td) = module.metadata.find_type_def(&name, enclosing) {
            let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td)?;
            return values::static_of_class(&class, member, modules, Some(&frame.frame)).map(|v| {
                v.or_else(|| None)
            });
        }
    }
    Ok(None)
}

/// An identifier that is not a local: a member of `this` (an instance field, or a static
/// through it), else a static field of the method's declaring class.
fn resolve_bare_identifier(name: &str, locals: &[(String, ComPtr<ICorDebugValue>)], frame: &FrameInfo, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    let not_found = || Error::Message(format!("The name '{name}' does not exist in the current context"));
    if let Some((_, this)) = locals.iter().find(|(n, _)| n == "this") {
        if let Ok(v) = values::member(this, name, modules, Some(&frame.frame)) {
            return Ok(v);
        }
    }
    if let Some(function) = &frame.function {
        if let Ok(class) = com_get!(function, GetClass => ICorDebugClass) {
            if let Some(v) = values::static_of_class(&class, name, modules, Some(&frame.frame))? {
                return Ok(v);
            }
        }
    }
    Err(not_found())
}
