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

/// The element type a framework primitive's class stands for: `System.Int32` is
/// `ELEMENT_TYPE_I4`.
///
/// A value normally arrives already typed `I4`. The exception is a value read through a
/// type *this engine built* — `TestGeneric<int, string>` instantiated by
/// `ICorDebugClass2::GetParameterizedType` with `System.Int32` as a value-type argument,
/// which is the only way the API offers to spell `int` — where the runtime's debugger side
/// types the field as `VALUETYPE` of that class rather than as the primitive. The bytes
/// are the same and `ICorDebugGenericValue` reads them; only the element type has to be
/// recovered from the class name.
pub fn primitive_element_type(full: &str) -> Option<u32> {
    Some(match full {
        "System.Boolean" => ELEMENT_TYPE_BOOLEAN,
        "System.Char" => ELEMENT_TYPE_CHAR,
        "System.SByte" => ELEMENT_TYPE_I1,
        "System.Byte" => ELEMENT_TYPE_U1,
        "System.Int16" => ELEMENT_TYPE_I2,
        "System.UInt16" => ELEMENT_TYPE_U2,
        "System.Int32" => ELEMENT_TYPE_I4,
        "System.UInt32" => ELEMENT_TYPE_U4,
        "System.Int64" => ELEMENT_TYPE_I8,
        "System.UInt64" => ELEMENT_TYPE_U8,
        "System.Single" => ELEMENT_TYPE_R4,
        "System.Double" => ELEMENT_TYPE_R8,
        "System.IntPtr" => ELEMENT_TYPE_I,
        "System.UIntPtr" => ELEMENT_TYPE_U,
        _ => return None,
    })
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
        // A function pointer's type parameters are its signature's types, the return type
        // first; C# writes it last. The calling convention is not in an ICorDebugType, so
        // an unmanaged one reads as the managed spelling here.
        ELEMENT_TYPE_FNPTR => {
            let mut names = Vec::new();
            for parameter in type_parameters(ty).unwrap_or_default() {
                names.push(type_name(&parameter, modules)?);
            }
            if names.is_empty() {
                return Ok("delegate*".to_string());
            }
            names.rotate_left(1);
            Ok(format!("delegate*<{}>", names.join(", ")))
        }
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
            // A method signature follows (II.23.2.1) and must be read past: calling
            // convention, a generic arity, the parameter count, the return type, the
            // parameters. C# writes the return type last.
            ELEMENT_TYPE_FNPTR => {
                let convention = self.byte().unwrap_or(0);
                if convention & 0x10 != 0 {
                    self.compressed_u32();
                }
                let count = self.compressed_u32().unwrap_or(0);
                let returns = self.type_name();
                let mut names = Vec::new();
                for _ in 0..count {
                    if self.data.get(self.pos) == Some(&0x41) {
                        self.pos += 1; // SENTINEL, before a vararg signature's optional part
                    }
                    names.push(self.type_name());
                }
                names.push(returns);
                let managed = if convention & 0x0f == 0 { "" } else { " unmanaged" };
                format!("delegate*{managed}<{}>", names.join(", "))
            }
            _ => format!("<0x{et:x}>"),
        }
    }
}

/// A bare `Type` blob's name, in C#'s spelling: a `TypeSpec`, which is how a generic
/// interface is named in an `InterfaceImpl` row. `type_generics` says what `!0` means, so
/// `IEquatable<!0>` on `Box<int>` renders `IEquatable<int>` and compares with a name built
/// from a live type.
pub fn type_name_from_sig(metadata: &Metadata, signature: &[u8], type_generics: &[String], method_generics: &[String]) -> String {
    SigReader { data: signature, pos: 0, metadata, type_generics, method_generics }.type_name()
}

/// The return type name from a MethodDef signature, in C#'s spelling.
///
/// A property's value is rendered at the type the *property* declares, not at the CLR
/// stack type the getter left behind: III.1.1 widens `byte`, `bool` and `char` all to
/// int32 on the stack, so a getter returning any of them comes back as `I32` and only the
/// signature can say which it was.
pub fn method_return_type_name(metadata: &Metadata, signature: &[u8], type_generics: &[String], method_generics: &[String]) -> String {
    let mut r = SigReader { data: signature, pos: 0, metadata, type_generics, method_generics };
    let Some(conv) = r.byte() else { return String::new() };
    if conv & 0x10 != 0 {
        r.compressed_u32(); // generic parameter count
    }
    r.compressed_u32(); // parameter count
    r.type_name()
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

/// The outermost shape of one type in a signature: its element type with the custom
/// modifiers stepped over, the token of a `CLASS`/`VALUETYPE` (or of a `GENERICINST`'s
/// generic type, whose kind is then in `et`), and the index of a `VAR`/`MVAR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SigShape {
    pub et: u32,
    pub token: Option<u32>,
    pub index: Option<u32>,
}

impl SigReader<'_> {
    /// The shape of the next type, consuming the whole type.
    fn shape(&mut self) -> Option<SigShape> {
        loop {
            let et = u32::from(*self.data.get(self.pos)?);
            if et == ELEMENT_TYPE_CMOD_REQD || et == ELEMENT_TYPE_CMOD_OPT {
                self.pos += 1;
                self.coded_token()?;
                continue;
            }
            let start = self.pos;
            let shape = match et {
                ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE => {
                    self.pos += 1;
                    let token = self.coded_token()?;
                    self.pos = start;
                    SigShape { et, token: Some(token), index: None }
                }
                ELEMENT_TYPE_GENERICINST => {
                    let kind = u32::from(*self.data.get(start + 1)?);
                    self.pos = start + 2;
                    let token = self.coded_token()?;
                    self.pos = start;
                    SigShape { et: kind, token: Some(token), index: None }
                }
                ELEMENT_TYPE_VAR | ELEMENT_TYPE_MVAR => {
                    self.pos += 1;
                    let index = self.compressed_u32()?;
                    self.pos = start;
                    SigShape { et, token: None, index: Some(index) }
                }
                _ => SigShape { et, token: None, index: None },
            };
            self.type_name();
            return Some(shape);
        }
    }
}

/// The return type's and every parameter's [`SigShape`] from a MethodDef signature, for a
/// call that has to build its arguments in the debuggee.
pub fn method_sig_shapes(metadata: &Metadata, signature: &[u8]) -> Option<(SigShape, Vec<SigShape>)> {
    let mut r = SigReader { data: signature, pos: 0, metadata, type_generics: &[], method_generics: &[] };
    let conv = r.byte()?;
    if conv & 0x10 != 0 {
        r.compressed_u32()?;
    }
    let count = r.compressed_u32()?;
    let ret = r.shape()?;
    let params = (0..count).map(|_| r.shape()).collect::<Option<Vec<_>>>()?;
    Some((ret, params))
}

/// A compressed unsigned integer at `pos`, advancing it (II.23.2). The one primitive every
/// signature blob is built from, and the only part of a blob the callers below have to read.
pub(crate) fn compressed_at(data: &[u8], pos: &mut usize) -> Option<u32> {
    let mut byte = || {
        let b = data.get(*pos).copied();
        *pos += 1;
        b
    };
    let b0 = byte()? as u32;
    if b0 & 0x80 == 0 {
        Some(b0)
    } else if b0 & 0xC0 == 0x80 {
        Some(((b0 & 0x3F) << 8) | byte()? as u32)
    } else {
        let (b1, b2, b3) = (byte()? as u32, byte()? as u32, byte()? as u32);
        Some(((b0 & 0x1F) << 24) | (b1 << 16) | (b2 << 8) | b3)
    }
}

/// Steps `pos` past one type in a signature blob (II.23.2.12), reading nothing but its bytes:
/// no metadata, nothing instantiated. `None` where the blob ends inside the type or a byte
/// cannot start one.
///
/// For a caller after the *n*th type of a list -- a local's slot, a parameter -- that needs
/// none of the types before it. Decoding those through `instantiate::type_from_sig` builds an
/// `ICorDebugType` for each (`List<string>` is a class lookup in CoreLib and an instantiation
/// over the debugger API), only to throw it away: for corpus Basics' `chain`, three locals in,
/// that was most of the cost of typing its root (2026-11-01, `bench_adapters.py --hexdbg`).
pub(crate) fn skip_type(data: &[u8], pos: &mut usize) -> Option<()> {
    let et = u32::from(*data.get(*pos)?);
    *pos += 1;
    if keyword(et).is_some() {
        return Some(());
    }
    match et {
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE | ELEMENT_TYPE_VAR | ELEMENT_TYPE_MVAR => {
            compressed_at(data, pos)?;
        }
        ELEMENT_TYPE_GENERICINST => {
            data.get(*pos)?; // CLASS or VALUETYPE
            *pos += 1;
            compressed_at(data, pos)?;
            for _ in 0..compressed_at(data, pos)? {
                skip_type(data, pos)?;
            }
        }
        ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_BYREF | ELEMENT_TYPE_PTR | ELEMENT_TYPE_PINNED => skip_type(data, pos)?,
        ELEMENT_TYPE_ARRAY => {
            skip_type(data, pos)?;
            compressed_at(data, pos)?; // rank
            for _ in 0..compressed_at(data, pos)? {
                compressed_at(data, pos)?; // a size
            }
            for _ in 0..compressed_at(data, pos)? {
                compressed_at(data, pos)?; // a lower bound
            }
        }
        ELEMENT_TYPE_CMOD_REQD | ELEMENT_TYPE_CMOD_OPT => {
            compressed_at(data, pos)?;
            skip_type(data, pos)?;
        }
        // A method signature (II.23.2.1): calling convention, arity if generic, count, return
        // type, parameters -- a vararg one with a SENTINEL before its optional part.
        ELEMENT_TYPE_FNPTR => {
            let conv = *data.get(*pos)?;
            *pos += 1;
            if conv & 0x10 != 0 {
                compressed_at(data, pos)?;
            }
            let count = compressed_at(data, pos)?;
            skip_type(data, pos)?;
            for _ in 0..count {
                if u32::from(*data.get(*pos)?) == ELEMENT_TYPE_SENTINEL {
                    *pos += 1;
                }
                skip_type(data, pos)?;
            }
        }
        _ => return None,
    }
    Some(())
}

/// Whether a MethodDef signature's return type is `void`.
pub fn returns_void(signature: &[u8]) -> bool {
    let Some(conv) = signature.first().copied() else { return false };
    let mut pos = 1usize;
    if conv & 0x10 != 0 && compressed_at(signature, &mut pos).is_none() {
        return false;
    }
    if compressed_at(signature, &mut pos).is_none() {
        return false;
    }
    signature.get(pos).copied() == Some(ELEMENT_TYPE_VOID as u8)
}

/// How many generic parameters a MethodDef signature declares: the arity after the
/// `GENERIC` calling convention, or 0 for a method that has none (II.23.2.1).
pub fn method_generic_arity(signature: &[u8]) -> usize {
    const GENERIC: u8 = 0x10;
    let Some(conv) = signature.first().copied() else { return 0 };
    if conv & GENERIC == 0 {
        return 0;
    }
    let mut pos = 1usize;
    compressed_at(signature, &mut pos).unwrap_or(0) as usize
}

/// How many values a call to this method takes off the evaluation stack: its declared
/// parameters, plus `this` when `HASTHIS` is set (II.23.2.1).
///
/// The interpreter needs the *count* and nothing else — the types on the stack are the
/// CLR's stack types and were settled by whatever pushed them — so this reads the two
/// leading compressed integers and stops, rather than walking the parameter types.
pub fn method_arg_count(signature: &[u8]) -> Option<usize> {
    const HASTHIS: u8 = 0x20;
    const GENERIC: u8 = 0x10;
    let conv = signature.first().copied()?;
    let mut pos = 1usize;
    if conv & GENERIC != 0 {
        compressed_at(signature, &mut pos)?;
    }
    let params = compressed_at(signature, &mut pos)? as usize;
    Some(params + usize::from(conv & HASTHIS != 0))
}

/// How many locals a LocalVarSig declares (II.23.2.6: `0x07`, a count, then the types).
///
/// The interpreter allocates a slot per local and never asks what type one is — an
/// unwritten slot is `None` and a written one carries the stack type the store gave it —
/// so, as above, the count is the whole of what has to be read here.
pub fn local_count(signature: &[u8]) -> Option<usize> {
    const LOCAL_SIG: u8 = 0x07;
    if signature.first().copied()? != LOCAL_SIG {
        return None;
    }
    let mut pos = 1usize;
    compressed_at(signature, &mut pos).map(|n| n as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// II.23.2.1 by hand: calling convention, then (for a generic method) the arity, then
    /// the parameter count. Built here rather than harvested so the test says which byte it
    /// is asserting about; the real blobs go through the debuggee, where a wrong count shows
    /// up as the interpreter popping the wrong number of values off a caller's stack.
    #[test]
    fn a_calls_argument_count_includes_this_only_when_hasthis_is_set() {
        // DEFAULT, 2 params, void ret, int, int
        assert_eq!(method_arg_count(&[0x00, 0x02, 0x01, 0x08, 0x08]), Some(2));
        // HASTHIS | DEFAULT, 0 params -- a property getter, which is the whole of M2
        assert_eq!(method_arg_count(&[0x20, 0x00, 0x08]), Some(1));
        // DEFAULT, 0 params -- a *static* getter, and the one-off that made this worth a
        // test: an instance and a static getter have the same parameter count and a
        // different stack cost.
        assert_eq!(method_arg_count(&[0x00, 0x00, 0x08]), Some(0));
        // GENERIC | HASTHIS, arity 1, 1 param: the arity comes first and is not a count of
        // arguments. Reading it as one would take `T f<T>(int)` for a two-argument call.
        assert_eq!(method_arg_count(&[0x30, 0x01, 0x01, 0x1e, 0x08]), Some(2));
        assert_eq!(method_arg_count(&[]), None);
    }

    /// Each blob is one type and then a marker byte (0x7f, which no type starts with): the
    /// skip must stop exactly on the marker. Hand-built from II.23.2.12, as above.
    #[test]
    fn a_type_is_skipped_to_its_last_byte_and_no_further() {
        let skipped = |blob: &[u8]| {
            let mut pos = 0;
            skip_type(blob, &mut pos).map(|()| pos)
        };
        let cases: &[(&str, &[u8])] = &[
            ("int", &[0x08, 0x7f]),
            ("string", &[0x0e, 0x7f]),
            ("a class by TypeRef 0x01000012 (coded 0x49)", &[0x12, 0x49, 0x7f]),
            ("a class by a two-byte coded token", &[0x12, 0x81, 0x00, 0x7f]),
            ("List<string>", &[0x15, 0x12, 0x49, 0x01, 0x0e, 0x7f]),
            ("Dictionary<string, int>", &[0x15, 0x12, 0x4d, 0x02, 0x0e, 0x08, 0x7f]),
            ("List<KeyValuePair<string, int[]>>", &[0x15, 0x12, 0x49, 0x01, 0x15, 0x11, 0x51, 0x02, 0x0e, 0x1d, 0x08, 0x7f]),
            ("int[]", &[0x1d, 0x08, 0x7f]),
            ("int[,] with sizes 2, 3 and lower bounds 0, 0", &[0x14, 0x08, 0x02, 0x02, 0x02, 0x03, 0x02, 0x00, 0x00, 0x7f]),
            ("ref !0", &[0x10, 0x13, 0x00, 0x7f]),
            ("!!1*", &[0x0f, 0x1e, 0x01, 0x7f]),
            ("pinned byte&", &[0x45, 0x10, 0x05, 0x7f]),
            ("modreq(IsVolatile) int", &[0x1f, 0x49, 0x08, 0x7f]),
            ("delegate*<int, string, void>", &[0x1b, 0x00, 0x02, 0x01, 0x08, 0x0e, 0x7f]),
            ("a vararg delegate*<void>(int, ..., long)", &[0x1b, 0x05, 0x02, 0x01, 0x08, 0x41, 0x0a, 0x7f]),
        ];
        for (what, blob) in cases {
            assert_eq!(skipped(blob), Some(blob.len() - 1), "{what}");
        }
        // Truncated inside a type, or a byte no type starts with: refused, never read past.
        assert_eq!(skipped(&[0x15, 0x12, 0x49, 0x02, 0x0e]), None);
        assert_eq!(skipped(&[0x1d]), None);
        assert_eq!(skipped(&[0x7f]), None);
        assert_eq!(skipped(&[]), None);
    }

    #[test]
    fn a_local_signature_is_recognised_by_its_leading_byte_not_assumed() {
        // LOCAL_SIG, 3 locals
        assert_eq!(local_count(&[0x07, 0x03, 0x08, 0x08, 0x08]), Some(3));
        // A compressed count of 0x80 or more takes two bytes: 0x8100 is 256.
        assert_eq!(local_count(&[0x07, 0x81, 0x00]), Some(256));
        // A MethodDef signature handed here by mistake is refused rather than read as a
        // count -- `0x20, 0x00` would otherwise answer "0 locals" and a body that stores to
        // one would fail somewhere far from the cause.
        assert_eq!(local_count(&[0x20, 0x00, 0x08]), None);
        assert_eq!(local_count(&[]), None);
    }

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
