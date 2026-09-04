//! Type names, the way C# spells them: `int`, `string`, `int[]`,
//! `System.Collections.Generic.List<string>`, `int?`, `Outer.Inner`.
//!
//! Two sources. A live value's *exact* type comes from `ICorDebugValue2::GetExactType`,
//! which already has generic arguments substituted, so no signature decoding is needed
//! for values. A method's parameter types come from its metadata signature blob
//! (ECMA-335 II.23.2.1), which is what frame names need.

use icordebug::*;

use crate::metadata::Metadata;
use crate::module::Modules;
use crate::Result;

pub fn keyword(element_type: u32) -> Option<&'static str> {
    Some(match element_type {
        ELEMENT_TYPE_VOID => "void",
        ELEMENT_TYPE_BOOLEAN => "bool",
        ELEMENT_TYPE_CHAR => "char",
        ELEMENT_TYPE_I1 => "sbyte",
        ELEMENT_TYPE_U1 => "byte",
        ELEMENT_TYPE_I2 => "short",
        ELEMENT_TYPE_U2 => "ushort",
        ELEMENT_TYPE_I4 => "int",
        ELEMENT_TYPE_U4 => "uint",
        ELEMENT_TYPE_I8 => "long",
        ELEMENT_TYPE_U8 => "ulong",
        ELEMENT_TYPE_R4 => "float",
        ELEMENT_TYPE_R8 => "double",
        ELEMENT_TYPE_STRING => "string",
        ELEMENT_TYPE_OBJECT => "object",
        ELEMENT_TYPE_I => "nint",
        ELEMENT_TYPE_U => "nuint",
        ELEMENT_TYPE_TYPEDBYREF => "TypedReference",
        _ => return None,
    })
}

pub fn is_primitive(element_type: u32) -> bool {
    matches!(
        element_type,
        ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_CHAR | ELEMENT_TYPE_I1 | ELEMENT_TYPE_U1 | ELEMENT_TYPE_I2
            | ELEMENT_TYPE_U2 | ELEMENT_TYPE_I4 | ELEMENT_TYPE_U4 | ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8
            | ELEMENT_TYPE_R4 | ELEMENT_TYPE_R8 | ELEMENT_TYPE_I | ELEMENT_TYPE_U
    )
}

/// Distribute generic arguments over a full name: ``Dictionary`2.Entry`` with
/// `[string, int]` is `Dictionary<string, int>.Entry`, because the arguments belong to the
/// segment whose arity suffix declares them, not to the innermost type.
pub fn apply_generic_args(full: &str, args: &[String]) -> String {
    let mut remaining = args;
    let mut out = String::with_capacity(full.len() + 16);
    for (i, segment) in full.split('.').enumerate() {
        if i > 0 {
            out.push('.');
        }
        let (bare, arity) = match segment.rfind('`') {
            Some(p) if segment[p + 1..].chars().all(|c| c.is_ascii_digit()) && p + 1 < segment.len() => {
                (&segment[..p], segment[p + 1..].parse::<usize>().unwrap_or(0))
            }
            _ => (segment, 0),
        };
        out.push_str(bare);
        if arity > 0 {
            let take = arity.min(remaining.len());
            if take > 0 {
                out.push('<');
                out.push_str(&remaining[..take].join(", "));
                out.push('>');
            }
            remaining = &remaining[take..];
        }
    }
    if !remaining.is_empty() {
        // More arguments than arity: keep them visible rather than lose them.
        out.push('<');
        out.push_str(&remaining.join(", "));
        out.push('>');
    }
    out
}

/// `List`1` → `List`.
pub fn strip_arity(name: &str) -> &str {
    match name.rfind('`') {
        Some(i) if name[i + 1..].chars().all(|c| c.is_ascii_digit()) && i + 1 < name.len() => &name[..i],
        _ => name,
    }
}

/// A well-known full name, spelled the C# way where C# has a spelling.
pub fn canonical_keyword(full: &str) -> Option<&'static str> {
    Some(match full {
        "System.Boolean" => "bool",
        "System.Char" => "char",
        "System.SByte" => "sbyte",
        "System.Byte" => "byte",
        "System.Int16" => "short",
        "System.UInt16" => "ushort",
        "System.Int32" => "int",
        "System.UInt32" => "uint",
        "System.Int64" => "long",
        "System.UInt64" => "ulong",
        "System.Single" => "float",
        "System.Double" => "double",
        "System.String" => "string",
        "System.Object" => "object",
        "System.IntPtr" => "nint",
        "System.UIntPtr" => "nuint",
        "System.Decimal" => "decimal",
        "System.Void" => "void",
        _ => return None,
    })
}

/// The name of an `ICorDebugType`.
pub fn type_name(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Result<String> {
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et)?;
    if let Some(k) = keyword(et) {
        return Ok(k.to_string());
    }
    match et {
        ELEMENT_TYPE_SZARRAY => {
            let inner = com_get!(ty, GetFirstTypeParameter => ICorDebugType)?;
            Ok(format!("{}[]", type_name(&inner, modules)?))
        }
        ELEMENT_TYPE_ARRAY => {
            let inner = com_get!(ty, GetFirstTypeParameter => ICorDebugType)?;
            let mut rank = 0u32;
            com_call!(ty, GetRank, &mut rank)?;
            Ok(format!("{}[{}]", type_name(&inner, modules)?, ",".repeat(rank.saturating_sub(1) as usize)))
        }
        ELEMENT_TYPE_BYREF => {
            let inner = com_get!(ty, GetFirstTypeParameter => ICorDebugType)?;
            Ok(format!("ref {}", type_name(&inner, modules)?))
        }
        ELEMENT_TYPE_PTR => {
            let inner = com_get!(ty, GetFirstTypeParameter => ICorDebugType)?;
            Ok(format!("{}*", type_name(&inner, modules)?))
        }
        ELEMENT_TYPE_FNPTR => Ok("nint".to_string()),
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE => {
            let class = com_get!(ty, GetClass => ICorDebugClass)?;
            let (module, token) = modules.for_class(&class)?;
            let full = module.metadata.type_def_full_name(token)?;
            if let Some(c) = canonical_keyword(&full) {
                return Ok(c.to_string());
            }
            let args = type_parameters(ty)?;
            if args.is_empty() {
                return Ok(strip_arity(&full).to_string());
            }
            let names: Result<Vec<String>> = args.iter().map(|a| type_name(a, modules)).collect();
            let names = names?;
            if full == "System.Nullable`1" && names.len() == 1 {
                return Ok(format!("{}?", names[0]));
            }
            Ok(apply_generic_args(&full, &names))
        }
        _ => Ok(format!("<type 0x{et:x}>")),
    }
}

pub fn type_parameters(ty: &ComPtr<ICorDebugType>) -> Result<Vec<ComPtr<ICorDebugType>>> {
    let e = com_get!(ty, EnumerateTypeParameters => ICorDebugTypeEnum)?;
    enum_next::<ICorDebugTypeEnum, ICorDebugType>(&e, |e, n, out, got| unsafe { (e.vtbl().Next)(e.as_raw(), n, out, got) })
}

/// Drain a COM enumerator whose `Next` has the `(celt, values, fetched)` shape.
pub fn enum_next<E: Interface, T: Interface>(
    e: &ComPtr<E>,
    mut next: impl FnMut(&ComPtr<E>, u32, *mut *mut std::ffi::c_void, *mut u32) -> Hresult,
) -> Result<Vec<ComPtr<T>>> {
    const CHUNK: usize = 16;
    let mut out = Vec::new();
    loop {
        let mut raw = [std::ptr::null_mut::<std::ffi::c_void>(); CHUNK];
        let mut got = 0u32;
        let hr = next(e, CHUNK as u32, raw.as_mut_ptr(), &mut got);
        icordebug::check(hr, "ICorDebugEnum::Next")?;
        if got == 0 {
            break;
        }
        for p in raw.iter().take(got as usize) {
            if !p.is_null() {
                out.push(unsafe { ComPtr::<T>::from_raw(*p)? });
            }
        }
        if hr == icordebug::com::S_FALSE {
            break;
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- signatures

/// Decoder for the type part of a metadata signature (II.23.2.12), rendering names with
/// the metadata of the module the signature lives in. Generic parameters are rendered by
/// name where the owner's names are known, else `T0`/`M0`.
pub struct SigReader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
    pub metadata: &'a Metadata,
    pub type_generics: &'a [String],
    pub method_generics: &'a [String],
}

impl<'a> SigReader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    pub fn compressed_u32(&mut self) -> Option<u32> {
        let b0 = self.byte()? as u32;
        if b0 & 0x80 == 0 {
            Some(b0)
        } else if b0 & 0xC0 == 0x80 {
            Some(((b0 & 0x3F) << 8) | self.byte()? as u32)
        } else {
            let b1 = self.byte()? as u32;
            let b2 = self.byte()? as u32;
            let b3 = self.byte()? as u32;
            Some(((b0 & 0x1F) << 24) | (b1 << 16) | (b2 << 8) | b3)
        }
    }

    /// TypeDefOrRefOrSpecEncoded → token.
    fn coded_token(&mut self) -> Option<u32> {
        let v = self.compressed_u32()?;
        let table = match v & 3 {
            0 => 0x02,
            1 => 0x01,
            2 => 0x1B,
            _ => return None,
        };
        Some((table << 24) | (v >> 2))
    }

    fn token_full_name(&self, token: u32) -> String {
        match token >> 24 {
            0x02 => self.metadata.type_def_full_name(token).unwrap_or_else(|_| format!("typedef:{token:x}")),
            0x01 => self.metadata.type_ref_full_name(token).unwrap_or_else(|_| format!("typeref:{token:x}")),
            _ => format!("token:{token:x}"),
        }
    }

    fn token_name(&self, token: u32) -> String {
        let name = self.token_full_name(token);
        canonical_keyword(&name).map(str::to_string).unwrap_or_else(|| apply_generic_args(&name, &[]))
    }

    pub fn type_name(&mut self) -> String {
        let Some(et) = self.byte().map(u32::from) else { return "?".into() };
        if let Some(k) = keyword(et) {
            return k.to_string();
        }
        match et {
            ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE => match self.coded_token() {
                Some(t) => self.token_name(t),
                None => "?".into(),
            },
            ELEMENT_TYPE_SZARRAY => format!("{}[]", self.type_name()),
            ELEMENT_TYPE_ARRAY => {
                let inner = self.type_name();
                let rank = self.compressed_u32().unwrap_or(1);
                let sizes = self.compressed_u32().unwrap_or(0);
                for _ in 0..sizes {
                    self.compressed_u32();
                }
                let lo = self.compressed_u32().unwrap_or(0);
                for _ in 0..lo {
                    self.compressed_u32();
                }
                format!("{inner}[{}]", ",".repeat(rank.saturating_sub(1) as usize))
            }
            ELEMENT_TYPE_GENERICINST => {
                let _kind = self.byte();
                let full = match self.coded_token() {
                    Some(t) => self.token_full_name(t),
                    None => "?".into(),
                };
                let n = self.compressed_u32().unwrap_or(0);
                let args: Vec<String> = (0..n).map(|_| self.type_name()).collect();
                if full == "System.Nullable`1" && args.len() == 1 {
                    return format!("{}?", args[0]);
                }
                apply_generic_args(&full, &args)
            }
            ELEMENT_TYPE_VAR => {
                let n = self.compressed_u32().unwrap_or(0) as usize;
                self.type_generics.get(n).cloned().unwrap_or_else(|| format!("T{n}"))
            }
            ELEMENT_TYPE_MVAR => {
                let n = self.compressed_u32().unwrap_or(0) as usize;
                self.method_generics.get(n).cloned().unwrap_or_else(|| format!("M{n}"))
            }
            ELEMENT_TYPE_BYREF => format!("ref {}", self.type_name()),
            ELEMENT_TYPE_PTR => format!("{}*", self.type_name()),
            ELEMENT_TYPE_CMOD_REQD | ELEMENT_TYPE_CMOD_OPT => {
                self.coded_token();
                self.type_name()
            }
            ELEMENT_TYPE_PINNED => self.type_name(),
            ELEMENT_TYPE_FNPTR => "nint".into(),
            _ => format!("<0x{et:x}>"),
        }
    }
}

/// Parameter type names from a MethodDef signature.
pub fn method_param_types(metadata: &Metadata, signature: &[u8], type_generics: &[String], method_generics: &[String]) -> Vec<String> {
    let mut r = SigReader { data: signature, pos: 0, metadata, type_generics, method_generics };
    let Some(conv) = r.byte() else { return Vec::new() };
    if conv & 0x10 != 0 {
        r.compressed_u32(); // generic parameter count
    }
    let count = r.compressed_u32().unwrap_or(0);
    let _ret = r.type_name();
    (0..count).map(|_| r.type_name()).collect()
}

/// Whether a MethodDef signature's return type is `void`.
pub fn returns_void(signature: &[u8]) -> bool {
    let mut pos = 0usize;
    let mut byte = || {
        let b = signature.get(pos).copied();
        pos += 1;
        b
    };
    let Some(conv) = byte() else { return false };
    let mut compressed = || -> Option<u32> {
        let b0 = byte()? as u32;
        if b0 & 0x80 == 0 {
            Some(b0)
        } else if b0 & 0xC0 == 0x80 {
            Some(((b0 & 0x3F) << 8) | byte()? as u32)
        } else {
            let (b1, b2, b3) = (byte()? as u32, byte()? as u32, byte()? as u32);
            Some(((b0 & 0x1F) << 24) | (b1 << 16) | (b2 << 8) | b3)
        }
    };
    if conv & 0x10 != 0 && compressed().is_none() {
        return false;
    }
    if compressed().is_none() {
        return false;
    }
    byte() == Some(ELEMENT_TYPE_VOID as u8)
}

/// The declared type of a field, from its signature.
pub fn field_type_name(metadata: &Metadata, signature: &[u8], type_generics: &[String]) -> String {
    let mut r = SigReader { data: signature, pos: 0, metadata, type_generics, method_generics: &[] };
    let _field = r.byte(); // 0x06
    r.type_name()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_arguments_go_to_the_segment_that_declares_them() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(apply_generic_args("System.Collections.Generic.Dictionary`2.Entry", &args(&["string", "int"])), "System.Collections.Generic.Dictionary<string, int>.Entry");
        assert_eq!(apply_generic_args("System.Collections.Generic.List`1", &args(&["string"])), "System.Collections.Generic.List<string>");
        assert_eq!(apply_generic_args("Outer`1.Inner`1", &args(&["int", "string"])), "Outer<int>.Inner<string>");
        assert_eq!(apply_generic_args("Basics.Node", &[]), "Basics.Node");
        assert_eq!(apply_generic_args("List`1", &[]), "List");
    }
}
