//! Values: turn an `ICorDebugValue` into text, a type name, and (if it has any) children.
//!
//! Phase 1 rendering, chosen to match what both oracles already agree on so that the first
//! divergences are about substance (`DESIGN.md` §7): primitives as C# literals, `97 'a'`
//! for a char, strings quoted, `null`, objects as `{Ns.Type}`, arrays as `{int[5]}`, enums
//! by name. No `DebuggerDisplay`, no properties, no `ToString()` — Phase 2 owns
//! presentation and func-eval is Phase 3.
//!
//! Every value handle here is stop-scoped. They live in a [`ValueTable`] owned by the
//! session's `Stopped` state and are dropped with it (`DESIGN.md` §4).

use icordebug::*;

use crate::metadata::string_value;
use crate::module::{Module, Modules};
use crate::types::{is_primitive, type_name, type_parameters};
use crate::{msg, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub type_name: String,
    /// 0 when the value has no children.
    pub reference: u32,
    pub named: Option<u32>,
    pub indexed: Option<u32>,
}

/// What a `variablesReference` names.
pub enum Node {
    /// The `Locals` scope of a frame; expanded by the session, which owns the frames.
    Locals { frame: usize },
    Object { value: ComPtr<ICorDebugObjectValue>, ty: ComPtr<ICorDebugType> },
    Array { value: ComPtr<ICorDebugArrayValue>, element: String },
}

pub struct ValueTable {
    generation: u32,
    nodes: Vec<Node>,
}

impl ValueTable {
    pub fn new(generation: u32) -> Self {
        Self { generation, nodes: Vec::new() }
    }

    /// Register a node and return its reference. References carry the stop's generation so
    /// one from an earlier stop cannot alias a node of this one.
    pub fn add(&mut self, node: Node) -> u32 {
        self.nodes.push(node);
        ((self.generation & 0x7FF) << 20) | (self.nodes.len() as u32 & 0xF_FFFF)
    }

    pub fn get(&self, reference: u32) -> Option<&Node> {
        if reference >> 20 != self.generation & 0x7FF {
            return None;
        }
        let idx = (reference & 0xF_FFFF) as usize;
        if idx == 0 {
            return None;
        }
        self.nodes.get(idx - 1)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

pub struct Described {
    pub value: String,
    pub type_name: String,
    pub expand: Option<Node>,
    pub named: Option<u32>,
    pub indexed: Option<u32>,
}

/// Follow references and unbox until a value that can be read.
struct Peeled {
    value: ComPtr<ICorDebugValue>,
    ty: ComPtr<ICorDebugType>,
    is_null: bool,
}

fn exact_type(v: &ComPtr<ICorDebugValue>) -> Result<ComPtr<ICorDebugType>> {
    let v2 = v.cast::<ICorDebugValue2>()?;
    Ok(com_get!(v2, GetExactType => ICorDebugType)?)
}

fn element_type(v: &ComPtr<ICorDebugValue>) -> Result<u32> {
    let mut et = 0u32;
    com_call!(v, GetType, &mut et)?;
    Ok(et)
}

fn peel(original: &ComPtr<ICorDebugValue>) -> Result<Peeled> {
    let mut v = original.clone();
    loop {
        let et = element_type(&v)?;
        let is_ref = matches!(
            et,
            ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY | ELEMENT_TYPE_BYREF | ELEMENT_TYPE_PTR
        );
        if !is_ref {
            break;
        }
        let Ok(r) = v.cast::<ICorDebugReferenceValue>() else { break };
        if et == ELEMENT_TYPE_PTR {
            // A raw pointer is a value in its own right, not something to follow.
            break;
        }
        let mut is_null = 0i32;
        com_call!(r, IsNull, &mut is_null)?;
        if is_null != 0 {
            let ty = exact_type(&v).or_else(|_| exact_type(original))?;
            return Ok(Peeled { value: v, ty, is_null: true });
        }
        v = com_get!(r, Dereference => ICorDebugValue)?;
    }
    if let Ok(boxed) = v.cast::<ICorDebugBoxValue>() {
        let inner = com_get!(boxed, GetObject => ICorDebugObjectValue)?;
        v = inner.cast::<ICorDebugValue>()?;
    }
    let ty = exact_type(&v)?;
    Ok(Peeled { value: v, ty, is_null: false })
}

pub fn describe(original: &ComPtr<ICorDebugValue>, modules: &Modules) -> Result<Described> {
    let peeled = peel(original)?;
    let tname = type_name(&peeled.ty, modules)?;
    if peeled.is_null {
        return Ok(Described { value: "null".into(), type_name: tname, expand: None, named: None, indexed: None });
    }
    let mut et = 0u32;
    com_call!(peeled.ty, GetType, &mut et)?;

    if is_primitive(et) {
        return Ok(Described { value: primitive_text(&peeled.value, et)?, type_name: tname, expand: None, named: None, indexed: None });
    }
    match et {
        ELEMENT_TYPE_STRING => {
            let s = peeled.value.cast::<ICorDebugStringValue>()?;
            Ok(Described { value: quote(&string_value(&s)?), type_name: tname, expand: None, named: None, indexed: None })
        }
        ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY => {
            let a = peeled.value.cast::<ICorDebugArrayValue>()?;
            let mut count = 0u32;
            com_call!(a, GetCount, &mut count)?;
            let mut rank = 0u32;
            com_call!(a, GetRank, &mut rank)?;
            let mut dims = vec![0u32; rank.max(1) as usize];
            com_call!(a, GetDimensions, rank, dims.as_mut_ptr())?;
            let element = type_name(&com_get!(peeled.ty, GetFirstTypeParameter => ICorDebugType)?, modules)?;
            let dims_text: Vec<String> = dims.iter().map(|d| d.to_string()).collect();
            // `int[2][]` for a jagged array: the sizes go on the outermost rank, which C#
            // spells first, so they are inserted before the element type's own brackets.
            let text = match element.find('[') {
                Some(i) => format!("{{{}[{}]{}}}", &element[..i], dims_text.join(", "), &element[i..]),
                None => format!("{{{}[{}]}}", element, dims_text.join(", ")),
            };
            Ok(Described {
                value: text,
                type_name: tname,
                expand: if count > 0 { Some(Node::Array { value: a, element }) } else { None },
                named: None,
                indexed: if count > 0 { Some(count) } else { None },
            })
        }
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE => {
            let class = com_get!(peeled.ty, GetClass => ICorDebugClass)?;
            let (module, token) = modules.for_class(&class)?;
            let full = module.metadata.type_def_full_name(token)?;
            let object = peeled.value.cast::<ICorDebugObjectValue>()?;

            if et == ELEMENT_TYPE_VALUETYPE {
                if let Some(text) = enum_text(&peeled.value, module, token)? {
                    return Ok(Described { value: text, type_name: tname, expand: None, named: None, indexed: None });
                }
                if full == "System.Decimal" {
                    return Ok(Described { value: decimal_text(&object, module, token)?, type_name: tname, expand: None, named: None, indexed: None });
                }
                if full == "System.Nullable`1" {
                    return nullable(&object, &peeled.ty, module, token, tname, modules);
                }
            }
            let count = instance_field_count(&peeled.ty, modules).unwrap_or(0);
            Ok(Described {
                value: format!("{{{tname}}}"),
                type_name: tname,
                expand: if count > 0 { Some(Node::Object { value: object, ty: peeled.ty.clone() }) } else { None },
                named: Some(count),
                indexed: None,
            })
        }
        ELEMENT_TYPE_PTR => {
            let r = peeled.value.cast::<ICorDebugReferenceValue>()?;
            let mut addr = 0u64;
            com_call!(r, GetValue, &mut addr)?;
            Ok(Described { value: format!("0x{addr:016x}"), type_name: tname, expand: None, named: None, indexed: None })
        }
        _ => Ok(Described { value: format!("{{{tname}}}"), type_name: tname, expand: None, named: None, indexed: None }),
    }
}

/// Describe and register: the `Variable` a DAP client sees.
pub fn variable(name: String, v: &ComPtr<ICorDebugValue>, modules: &Modules, table: &mut ValueTable) -> Variable {
    match describe(v, modules) {
        Ok(d) => {
            let reference = d.expand.map_or(0, |node| table.add(node));
            Variable { name, value: d.value, type_name: d.type_name, reference, named: d.named, indexed: d.indexed }
        }
        Err(e) => Variable { name, value: format!("<error: {e}>"), type_name: String::new(), reference: 0, named: None, indexed: None },
    }
}

/// Children of an object or array node. `start`/`count` page an array.
pub fn children(node: &Node, modules: &Modules, table: &mut ValueTable, start: usize, count: Option<usize>) -> Result<Vec<Variable>> {
    match node {
        Node::Locals { .. } => Ok(Vec::new()),
        Node::Object { value, ty } => object_children(value, ty, modules, table),
        Node::Array { value, .. } => array_children(value, modules, table, start, count),
    }
}

fn read_generic(v: &ComPtr<ICorDebugValue>) -> Result<Vec<u8>> {
    let g = v.cast::<ICorDebugGenericValue>()?;
    let mut size = 0u32;
    com_call!(v, GetSize, &mut size)?;
    let mut buf = vec![0u8; size as usize];
    com_call!(g, GetValue, buf.as_mut_ptr() as *mut _)?;
    Ok(buf)
}

fn le_u64(b: &[u8]) -> u64 {
    let mut a = [0u8; 8];
    a[..b.len().min(8)].copy_from_slice(&b[..b.len().min(8)]);
    u64::from_le_bytes(a)
}

fn le_i64(b: &[u8]) -> i64 {
    let raw = le_u64(b);
    let bits = (b.len().min(8) * 8) as u32;
    if bits == 64 {
        raw as i64
    } else {
        let shift = 64 - bits;
        ((raw << shift) as i64) >> shift
    }
}

fn primitive_text(v: &ComPtr<ICorDebugValue>, et: u32) -> Result<String> {
    let b = read_generic(v)?;
    Ok(match et {
        ELEMENT_TYPE_BOOLEAN => if b.first().copied().unwrap_or(0) != 0 { "true".into() } else { "false".into() },
        ELEMENT_TYPE_CHAR => {
            let c = le_u64(&b) as u32;
            let ch = char::from_u32(c).unwrap_or('\u{FFFD}');
            format!("{c} '{}'", escape_char(ch, '\''))
        }
        ELEMENT_TYPE_I1 | ELEMENT_TYPE_I2 | ELEMENT_TYPE_I4 | ELEMENT_TYPE_I8 | ELEMENT_TYPE_I => le_i64(&b).to_string(),
        ELEMENT_TYPE_U1 | ELEMENT_TYPE_U2 | ELEMENT_TYPE_U4 | ELEMENT_TYPE_U8 | ELEMENT_TYPE_U => le_u64(&b).to_string(),
        ELEMENT_TYPE_R4 => float_text(f32::from_le_bytes(b[..4].try_into().unwrap()) as f64, true),
        ELEMENT_TYPE_R8 => float_text(f64::from_le_bytes(b[..8].try_into().unwrap()), false),
        _ => format!("<0x{et:x}>"),
    })
}

/// C#'s default `ToString()` since .NET Core 3.0: the shortest string that round-trips.
/// Rust's `{}` is that for both widths; the float is formatted at its own width so `9.9f`
/// prints `9.9`, not the double expansion `9.899999618530273`.
fn float_text(x: f64, single: bool) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "∞".into() } else { "-∞".into() };
    }
    if single {
        format!("{}", x as f32)
    } else {
        format!("{x}")
    }
}

fn escape_char(c: char, quote: char) -> String {
    match c {
        '\\' => "\\\\".into(),
        '\n' => "\\n".into(),
        '\r' => "\\r".into(),
        '\t' => "\\t".into(),
        '\0' => "\\0".into(),
        '\u{7}' => "\\a".into(),
        '\u{8}' => "\\b".into(),
        '\u{c}' => "\\f".into(),
        '\u{b}' => "\\v".into(),
        c if c == quote => format!("\\{quote}"),
        c if c.is_control() => format!("\\u{:04x}", c as u32),
        c => c.to_string(),
    }
}

pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        out.push_str(&escape_char(c, '"'));
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------- enums

fn is_enum(module: &Module, token: u32) -> Result<bool> {
    let props = module.metadata.type_def_props(token)?;
    let base = match props.extends >> 24 {
        0x01 => module.metadata.type_ref_full_name(props.extends)?,
        0x02 => module.metadata.type_def_full_name(props.extends)?,
        _ => return Ok(false),
    };
    Ok(base == "System.Enum")
}

/// An enum value by name (`Red`, `Read | Write`), or `None` if the type is not an enum.
fn enum_text(v: &ComPtr<ICorDebugValue>, module: &Module, token: u32) -> Result<Option<String>> {
    if !is_enum(module, token)? {
        return Ok(None);
    }
    let raw = read_generic(v)?;
    let value = le_u64(&raw);
    let signed = |bytes: &[u8]| le_i64(bytes);
    let mut names: Vec<(u64, String)> = Vec::new();
    for fd in module.metadata.enum_fields(token)? {
        let f = module.metadata.field_props(fd)?;
        if f.attrs & fdLiteral == 0 {
            continue;
        }
        if let Some((_, bytes)) = f.constant {
            names.push((le_u64(&bytes) & mask(raw.len()), f.name));
        }
    }
    let masked = value & mask(raw.len());
    if let Some((_, name)) = names.iter().find(|(v, _)| *v == masked) {
        return Ok(Some(name.clone()));
    }
    let flags = module.metadata.custom_attribute(token, "System.FlagsAttribute").is_some();
    if flags && masked != 0 {
        let mut rest = masked;
        let mut parts = Vec::new();
        for (v, name) in names.iter().filter(|(v, _)| *v != 0) {
            if rest & v == *v {
                parts.push(name.clone());
                rest &= !v;
            }
        }
        if rest == 0 && !parts.is_empty() {
            return Ok(Some(parts.join(" | ")));
        }
    }
    Ok(Some(signed(&raw).to_string()))
}

fn mask(bytes: usize) -> u64 {
    if bytes >= 8 { u64::MAX } else { (1u64 << (bytes * 8)) - 1 }
}

// ---------------------------------------------------------------- structs with a spelling

fn field_by_name(object: &ComPtr<ICorDebugObjectValue>, module: &Module, token: u32, name: &str) -> Result<ComPtr<ICorDebugValue>> {
    let class = com_get!(object, GetClass => ICorDebugClass)?;
    for fd in module.metadata.enum_fields(token)? {
        let f = module.metadata.field_props(fd)?;
        if f.name == name {
            return Ok(com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), fd)?);
        }
    }
    msg(format!("no field {name}"))
}

fn decimal_text(object: &ComPtr<ICorDebugObjectValue>, module: &Module, token: u32) -> Result<String> {
    // System.Decimal: int _flags; uint _hi32; ulong _lo64 (or lo/mid in older layouts).
    let flags = le_u64(&read_generic(&field_by_name(object, module, token, "_flags")?)?) as u32;
    let hi = le_u64(&read_generic(&field_by_name(object, module, token, "_hi32")?)?) as u32;
    let lo = le_u64(&read_generic(&field_by_name(object, module, token, "_lo64")?)?);
    let negative = flags & 0x8000_0000 != 0;
    let scale = ((flags >> 16) & 0xFF) as usize;
    let magnitude = ((hi as u128) << 64) | lo as u128;
    let mut digits = magnitude.to_string();
    if scale > 0 {
        while digits.len() <= scale {
            digits.insert(0, '0');
        }
        digits.insert(digits.len() - scale, '.');
    }
    Ok(format!("{}{}", if negative { "-" } else { "" }, digits))
}

fn nullable(object: &ComPtr<ICorDebugObjectValue>, ty: &ComPtr<ICorDebugType>, module: &Module, token: u32, tname: String, modules: &Modules) -> Result<Described> {
    let has = le_u64(&read_generic(&field_by_name(object, module, token, "hasValue")?)?) != 0;
    if !has {
        return Ok(Described { value: "null".into(), type_name: tname, expand: None, named: None, indexed: None });
    }
    let inner = field_by_name(object, module, token, "value")?;
    let mut d = describe(&inner, modules)?;
    let _ = ty;
    d.type_name = tname;
    Ok(d)
}

// ---------------------------------------------------------------- children

fn hierarchy(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Result<Vec<(ComPtr<ICorDebugType>, ComPtr<ICorDebugClass>, usize, u32)>> {
    let mut out = Vec::new();
    let mut current = Some(ty.clone());
    while let Some(t) = current {
        let mut et = 0u32;
        com_call!(t, GetType, &mut et)?;
        if et != ELEMENT_TYPE_CLASS && et != ELEMENT_TYPE_VALUETYPE {
            break;
        }
        let class = com_get!(t, GetClass => ICorDebugClass)?;
        let (module, token) = modules.for_class(&class)?;
        let full = module.metadata.type_def_full_name(token)?;
        if matches!(full.as_str(), "System.Object" | "System.ValueType" | "System.Enum") {
            break;
        }
        let module_idx = modules.iter().find(|(_, m)| std::ptr::eq(*m, module)).map(|(i, _)| i).unwrap_or(0);
        out.push((t.clone(), class, module_idx, token));
        current = com_get!(t, GetBase => ICorDebugType).ok();
    }
    Ok(out)
}

fn instance_field_count(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Result<u32> {
    let mut n = 0u32;
    for (_, _, module_idx, token) in hierarchy(ty, modules)? {
        let module = modules.get(module_idx).unwrap();
        for fd in module.metadata.enum_fields(token)? {
            let f = module.metadata.field_props(fd)?;
            if f.attrs & fdStatic == 0 && f.attrs & fdLiteral == 0 {
                n += 1;
            }
        }
    }
    Ok(n)
}

fn object_children(object: &ComPtr<ICorDebugObjectValue>, ty: &ComPtr<ICorDebugType>, modules: &Modules, table: &mut ValueTable) -> Result<Vec<Variable>> {
    let mut out = Vec::new();
    for (_, class, module_idx, token) in hierarchy(ty, modules)? {
        let module = modules.get(module_idx).unwrap();
        for fd in module.metadata.enum_fields(token)? {
            let f = module.metadata.field_props(fd)?;
            if f.attrs & fdStatic != 0 || f.attrs & fdLiteral != 0 {
                continue;
            }
            let name = display_field_name(&f.name);
            match com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), fd) {
                Ok(v) => out.push(variable(name, &v, modules, table)),
                Err(e) => out.push(Variable { name, value: format!("<unavailable: {e}>"), type_name: String::new(), reference: 0, named: None, indexed: None }),
            }
        }
    }
    Ok(out)
}

fn array_children(array: &ComPtr<ICorDebugArrayValue>, modules: &Modules, table: &mut ValueTable, start: usize, count: Option<usize>) -> Result<Vec<Variable>> {
    let mut total = 0u32;
    com_call!(array, GetCount, &mut total)?;
    let mut rank = 0u32;
    com_call!(array, GetRank, &mut rank)?;
    let mut dims = vec![0u32; rank.max(1) as usize];
    com_call!(array, GetDimensions, rank, dims.as_mut_ptr())?;
    let mut has_base = 0i32;
    let _ = com_call!(array, HasBaseIndicies, &mut has_base);
    let mut bases = vec![0u32; rank.max(1) as usize];
    if has_base != 0 {
        let _ = com_call!(array, GetBaseIndicies, rank, bases.as_mut_ptr());
    }
    let end = count.map_or(total as usize, |c| (start + c).min(total as usize));
    let mut out = Vec::new();
    for position in start..end {
        // Row-major position → per-dimension indices.
        let mut rem = position;
        let mut idx = vec![0usize; dims.len()];
        for d in (0..dims.len()).rev() {
            let size = dims[d].max(1) as usize;
            idx[d] = rem % size;
            rem /= size;
        }
        let name = format!("[{}]", idx.iter().zip(&bases).map(|(i, b)| (*i as u64 + *b as u64).to_string()).collect::<Vec<_>>().join(", "));
        match com_get!(array, GetElementAtPosition => ICorDebugValue, position as u32) {
            Ok(v) => out.push(variable(name, &v, modules, table)),
            Err(e) => out.push(Variable { name, value: format!("<unavailable: {e}>"), type_name: String::new(), reference: 0, named: None, indexed: None }),
        }
    }
    Ok(out)
}

/// The element count of an array value, for `.Length`.
pub fn array_length(v: &ComPtr<ICorDebugValue>) -> Result<Option<u32>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return msg("Object reference not set to an instance of an object.");
    }
    let Ok(a) = peeled.value.cast::<ICorDebugArrayValue>() else { return Ok(None) };
    let mut n = 0u32;
    com_call!(a, GetCount, &mut n)?;
    Ok(Some(n))
}

/// An element of an array value by flat position.
pub fn array_element(v: &ComPtr<ICorDebugValue>, index: u32) -> Result<ComPtr<ICorDebugValue>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return msg("Object reference not set to an instance of an object.");
    }
    let a = peeled.value.cast::<ICorDebugArrayValue>().map_err(|_| crate::Error::Message("Cannot apply indexing with [] to a value that is not an array".into()))?;
    let mut n = 0u32;
    com_call!(a, GetCount, &mut n)?;
    if index >= n {
        return msg("Index was outside the bounds of the array.");
    }
    Ok(com_get!(a, GetElementAtPosition => ICorDebugValue, index)?)
}

/// A field of an object value by name, searching the type hierarchy.
pub fn member(v: &ComPtr<ICorDebugValue>, name: &str, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return msg("Object reference not set to an instance of an object.");
    }
    let mut et = 0u32;
    com_call!(peeled.ty, GetType, &mut et)?;
    if et == ELEMENT_TYPE_SZARRAY || et == ELEMENT_TYPE_ARRAY {
        return msg(format!("'{name}' is not a field of an array; only Length is supported in Phase 1"));
    }
    let object = peeled.value.cast::<ICorDebugObjectValue>().map_err(|_| crate::Error::Message(format!("'{name}': the value has no members")))?;
    // A field by its name; an auto-property by its backing field, which is the property's
    // storage and therefore its value without a getter call; Nullable<T>'s HasValue and
    // Value by their fields for the same reason.
    let backing = format!("<{name}>k__BackingField");
    let nullable_field = match name {
        "HasValue" => Some("hasValue"),
        "Value" => Some("value"),
        _ => None,
    };
    let mut is_nullable = false;
    for (_, class, module_idx, token) in hierarchy(&peeled.ty, modules)? {
        let module = modules.get(module_idx).unwrap();
        if module.metadata.type_def_full_name(token).map(|n| n == "System.Nullable`1").unwrap_or(false) {
            is_nullable = true;
        }
        for fd in module.metadata.enum_fields(token)? {
            let f = module.metadata.field_props(fd)?;
            if f.attrs & fdStatic != 0 {
                continue;
            }
            let wanted = f.name == name || f.name == backing || (is_nullable && nullable_field == Some(f.name.as_str()));
            if wanted {
                return Ok(com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), fd)?);
            }
        }
    }
    let tname = type_name(&peeled.ty, modules).unwrap_or_default();
    msg(format!("'{tname}' does not contain a field named '{name}' (properties and methods are not evaluated in Phase 1)"))
}

/// True if this is a generic instantiation (used by callers that render differently).
pub fn is_generic_instance(ty: &ComPtr<ICorDebugType>) -> bool {
    type_parameters(ty).map(|p| !p.is_empty()).unwrap_or(false)
}

/// Every instance field of an object value, base classes included, with its value handle.
pub fn instance_fields(v: &ComPtr<ICorDebugValue>, modules: &Modules) -> Result<Vec<(String, ComPtr<ICorDebugValue>)>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return Ok(Vec::new());
    }
    let Ok(object) = peeled.value.cast::<ICorDebugObjectValue>() else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for (_, class, module_idx, token) in hierarchy(&peeled.ty, modules)? {
        let module = modules.get(module_idx).unwrap();
        for fd in module.metadata.enum_fields(token)? {
            let f = module.metadata.field_props(fd)?;
            if f.attrs & fdStatic != 0 || f.attrs & fdLiteral != 0 {
                continue;
            }
            if let Ok(value) = com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), fd) {
                out.push((display_field_name(&f.name), value));
            }
        }
    }
    Ok(out)
}

/// `<Amount>k__BackingField` is how the compiler stores the auto-property `Amount`; show it
/// under the name the source uses. Every other name is its own.
pub fn display_field_name(name: &str) -> String {
    match name.strip_prefix('<').and_then(|r| r.strip_suffix(">k__BackingField")) {
        Some(prop) => prop.to_string(),
        None => name.to_string(),
    }
}

/// An element of an array by per-dimension indices (`grid[1, 2]`).
pub fn array_element_at(v: &ComPtr<ICorDebugValue>, indices: &[u32]) -> Result<ComPtr<ICorDebugValue>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return msg("Object reference not set to an instance of an object.");
    }
    let a = peeled.value.cast::<ICorDebugArrayValue>().map_err(|_| crate::Error::Message("Cannot apply indexing with [] to a value that is not an array".into()))?;
    let mut rank = 0u32;
    com_call!(a, GetRank, &mut rank)?;
    if rank as usize != indices.len() {
        return msg(format!("Wrong number of indices inside []; expected {rank}"));
    }
    let mut dims = vec![0u32; rank as usize];
    com_call!(a, GetDimensions, rank, dims.as_mut_ptr())?;
    let mut has_base = 0i32;
    let _ = com_call!(a, HasBaseIndicies, &mut has_base);
    let mut bases = vec![0u32; rank as usize];
    if has_base != 0 {
        let _ = com_call!(a, GetBaseIndicies, rank, bases.as_mut_ptr());
    }
    for ((i, d), b) in indices.iter().zip(&dims).zip(&bases) {
        if *i < *b || *i - *b >= *d {
            return msg("Index was outside the bounds of the array.");
        }
    }
    Ok(com_get!(a, GetElement => ICorDebugValue, rank, indices.as_ptr())?)
}
