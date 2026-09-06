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
                // `Ns.Type.Nested.member`: the leading dotted chain names a type (by simple
                // name, relative to the frame's namespace, nested in the frame's class or
                // one enclosing it, or fully qualified) and the segment after it a static.
                let mut chain = vec![name.clone()];
                let mut ahead = it.clone();
                while let (Some(Tok::Dot), Some(Tok::Ident(next))) = (ahead.next(), ahead.next()) {
                    chain.push(next);
                }
                if chain.len() < 2 {
                    return Err(not_found);
                }
                match type_static(&chain, frame, modules)? {
                    Some((v, used)) => {
                        // `used` chain segments were the type and its member; the rest
                        // are ordinary member accesses, left in the token stream.
                        for _ in 0..(used - 1) * 2 {
                            it.next();
                        }
                        v
                    }
                    None => return Err(not_found),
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
                // `Count` is a property, so Phase 1 refuses it in general -- but a value
                // with a collection view has already read the number out of its fields, so
                // this one needs no func-eval (Phase 2, `collections.rs`).
                if member == "Count" {
                    if let Some(n) = values::view_count(&current, modules) {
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
                    // A `List<T>` indexes by position, and the view knows where element i
                    // lives, so this needs no func-eval either. Only `List<T>`: a
                    // dictionary's `d[0]` is a lookup of the key 0 and the rest have no
                    // indexer, so those still refuse (`collections::indexes_by_position`).
                    match values::view_element(&current, indices[0], modules)? {
                        Some(v) => v,
                        None => values::array_element(&current, indices[0], modules)?,
                    }
                } else {
                    values::array_element_at(&current, &indices, modules)?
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

/// A leading dotted chain that names a non-generic type of the frame's module, then a
/// static member of it. C# lookup order for the first segment: a type nested in the
/// frame's class or one enclosing it, a type in the frame's namespace or one of its
/// parents, then the chain read as `Namespace.Type` (any number of namespace segments).
/// Every segment after the type that names a nested type is taken as one; the first that
/// does not is the member. Returns the member's value and how many chain segments were
/// used (type segments plus the member). Generic types need their arguments to make an
/// `ICorDebugType`; Phase 3.
fn type_static(chain: &[String], frame: &FrameInfo, modules: &Modules) -> Result<Option<(ComPtr<ICorDebugValue>, usize)>> {
    let Some(module_idx) = frame.module else { return Ok(None) };
    let module = modules.get(module_idx).unwrap();
    let meta = &module.metadata;
    let props = meta.method_props(frame.method_token)?;

    // The frame's class, then each type enclosing it, outermost last.
    let mut enclosing = vec![props.class];
    while let Some(outer) = meta.enclosing_type(*enclosing.last().unwrap()) {
        enclosing.push(outer);
    }
    let outermost = meta.type_def_props(*enclosing.last().unwrap()).map(|p| p.name).unwrap_or_default();
    let mut namespaces: Vec<String> = Vec::new();
    let mut ns = outermost.rsplit_once('.').map(|(ns, _)| ns.to_string()).unwrap_or_default();
    while !ns.is_empty() {
        namespaces.push(ns.clone());
        ns = ns.rsplit_once('.').map(|(p, _)| p.to_string()).unwrap_or_default();
    }
    namespaces.push(String::new());

    // (type token, index of the first segment after the type's name)
    let mut found: Option<(u32, usize)> = None;
    for scope in &enclosing {
        if let Some(td) = meta.find_type_def(&chain[0], *scope) {
            found = Some((td, 1));
            break;
        }
    }
    if found.is_none() {
        'outer: for ns in &namespaces {
            // `Type`, `Sub.Type`, `Sub.Sub.Type`, ... relative to this namespace; the last
            // segment is always left for the member.
            for end in 1..chain.len() {
                let name = chain[..end].join(".");
                let qualified = if ns.is_empty() { name } else { format!("{ns}.{name}") };
                if let Some(td) = meta.find_type_def(&qualified, 0) {
                    found = Some((td, end));
                    break 'outer;
                }
            }
        }
    }
    let Some((mut td, mut next)) = found else {
        // The whole chain may name a type and nothing else (`Ns.Type`): say so rather than
        // blaming its first segment.
        for ns in &namespaces {
            let name = chain.join(".");
            let qualified = if ns.is_empty() { name } else { format!("{ns}.{name}") };
            if meta.find_type_def(&qualified, 0).is_some() {
                return Err(Error::Message(format!("'{qualified}' is a type, which is not valid in the given context")));
            }
        }
        return Ok(None);
    };
    while next + 1 < chain.len() {
        match meta.find_type_def(&chain[next], td) {
            Some(nested) => {
                td = nested;
                next += 1;
            }
            None => break,
        }
    }
    let member = &chain[next];
    let class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, td)?;
    if let Some(v) = values::static_of_class(&class, member, modules, Some(&frame.frame))? {
        return Ok(Some((v, next + 1)));
    }
    let type_name = meta.type_def_full_name(td).unwrap_or_else(|_| chain[..next].join("."));
    if values::class_has_accessor(&class, member, modules) {
        return Err(Error::Unsupported(format!(
            "'{type_name}.{member}' is not evaluated: it is a property or method, and those are Phase 3"
        )));
    }
    let is_instance_field = meta.enum_fields(td)?.into_iter().any(|fd| {
        meta.field_props(fd).map(|f| f.attrs & fdStatic == 0 && values::display_field_name(&f.name) == *member).unwrap_or(false)
    });
    if is_instance_field {
        return Err(Error::Message(format!(
            "An object reference is required for the non-static field, method, or property '{type_name}.{member}'"
        )));
    }
    Err(Error::Message(format!("'{type_name}' does not contain a definition for '{member}'")))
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
            if values::class_has_accessor(&class, name, modules) {
                return Err(Error::Unsupported(format!(
                    "'{name}' is not evaluated: it is a property or method, and those are Phase 3"
                )));
            }
        }
    }
    Err(not_found())
}
