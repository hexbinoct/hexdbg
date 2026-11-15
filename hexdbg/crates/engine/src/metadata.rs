//! Typed helpers over `IMetaDataImport`: names, flags, signatures, constants. Every
//! function here is a thin, checked wrapper over one metadata call; the naming policy
//! (C# keywords, generic arity stripping) lives in `types.rs`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;

use icordebug::{com_call, ComPtr, IMetaDataImport, IMetaDataImport2, Result};
use icordebug::wide::from_wide;

pub struct Metadata {
    pub import: ComPtr<IMetaDataImport>,
    pub import2: Option<ComPtr<IMetaDataImport2>>,
    typedef_names: RefCell<HashMap<u32, String>>,
    /// What [`Metadata::method_props`], [`Metadata::property_props`],
    /// [`Metadata::member_ref_props`] and [`Metadata::type_ref_full_name`] answered, by token:
    /// an evaluation asks the same few thousand rows over and over (the virtual-dispatch walk
    /// alone asked `method_props` 14,652 times for one ASP.NET controller stop's evaluations,
    /// callgrind 2026-11-02), and each answer is a COM call and a UTF-16 conversion. Off for a
    /// dynamic module, whose rows can still change ([`Metadata::uncached`]).
    rows: Option<RefCell<Rows>>,
}

#[derive(Default)]
struct Rows {
    methods: HashMap<u32, MethodProps>,
    properties: HashMap<u32, PropertyProps>,
    member_refs: HashMap<u32, MemberRefProps>,
    type_refs: HashMap<u32, String>,
    /// [`Metadata::is_params`], by method and parameter sequence.
    params: HashMap<(u32, u32), bool>,
}

#[derive(Debug, Clone)]
pub struct TypeDefProps {
    pub name: String,
    pub flags: u32,
    pub extends: u32,
}

#[derive(Debug, Clone)]
pub struct MethodProps {
    pub class: u32,
    pub name: String,
    pub attrs: u32,
    pub signature: Vec<u8>,
    /// Where the method's body starts in the image (II.22.26); 0 for a method with none.
    pub rva: u32,
}

#[derive(Debug, Clone)]
pub struct PropertyProps {
    pub class: u32,
    pub name: String,
    pub flags: u32,
    pub signature: Vec<u8>,
    /// `None` where the property has no accessor of that kind — a get-only property has no
    /// setter, and `setVariable` on one is the 28-entry class M2 is measured against.
    pub getter: Option<u32>,
    pub setter: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct MemberRefProps {
    pub parent: u32,
    pub name: String,
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct FieldProps {
    pub class: u32,
    pub name: String,
    pub attrs: u32,
    pub signature: Vec<u8>,
    /// `(ELEMENT_TYPE_*, raw bytes)` for a literal field.
    pub constant: Option<(u32, Vec<u8>)>,
}

impl Metadata {
    pub fn new(import: ComPtr<IMetaDataImport>) -> Self {
        let import2 = import.cast::<IMetaDataImport2>().ok();
        Self { import, import2, typedef_names: RefCell::new(HashMap::new()), rows: Some(RefCell::new(Rows::default())) }
    }

    /// No row cache: for a dynamic module, which can still gain and change rows.
    pub fn uncached(mut self) -> Self {
        self.rows = None;
        self
    }

    fn cached<T: Clone>(&self, pick: impl Fn(&mut Rows) -> &mut HashMap<u32, T>, token: u32, read: impl FnOnce() -> Result<T>) -> Result<T> {
        let Some(rows) = &self.rows else { return read() };
        if let Some(hit) = pick(&mut rows.borrow_mut()).get(&token) {
            return Ok(hit.clone());
        }
        let value = read()?;
        pick(&mut rows.borrow_mut()).insert(token, value.clone());
        Ok(value)
    }

    pub fn type_def_props(&self, td: u32) -> Result<TypeDefProps> {
        let mut flags = 0u32;
        let mut extends = 0u32;
        let name = unsafe {
            icordebug::wide::read_wide(|cap, needed, buf| {
                (self.import.vtbl().GetTypeDefProps)(self.import.as_raw(), td, buf, cap, needed, &mut flags, &mut extends)
            })?
        };
        Ok(TypeDefProps { name, flags, extends })
    }

    /// The enclosing type of a nested TypeDef, if any.
    pub fn enclosing_type(&self, td: u32) -> Option<u32> {
        let mut enclosing = 0u32;
        let hr = unsafe { (self.import.vtbl().GetNestedClassProps)(self.import.as_raw(), td, &mut enclosing) };
        if hr == 0 && enclosing != 0 {
            Some(enclosing)
        } else {
            None
        }
    }

    /// `Namespace.Outer.Inner`, generic arity suffixes kept (`List`1`) — the caller
    /// decides how to render them.
    pub fn type_def_full_name(&self, td: u32) -> Result<String> {
        if let Some(name) = self.typedef_names.borrow().get(&td) {
            return Ok(name.clone());
        }
        let props = self.type_def_props(td)?;
        let name = match self.enclosing_type(td) {
            Some(outer) => format!("{}.{}", self.type_def_full_name(outer)?, props.name),
            None => props.name,
        };
        self.typedef_names.borrow_mut().insert(td, name.clone());
        Ok(name)
    }

    /// A TypeRef's name, with nesting resolved through its resolution scope.
    pub fn type_ref_full_name(&self, tr: u32) -> Result<String> {
        self.cached(|r| &mut r.type_refs, tr, || self.read_type_ref_full_name(tr))
    }

    fn read_type_ref_full_name(&self, tr: u32) -> Result<String> {
        let mut scope = 0u32;
        let name = unsafe {
            icordebug::wide::read_wide(|cap, needed, buf| {
                (self.import.vtbl().GetTypeRefProps)(self.import.as_raw(), tr, &mut scope, buf, cap, needed)
            })?
        };
        if scope >> 24 == 0x01 {
            // Nested in another TypeRef.
            return Ok(format!("{}.{}", self.type_ref_full_name(scope)?, name));
        }
        Ok(name)
    }

    pub fn method_props(&self, md: u32) -> Result<MethodProps> {
        self.cached(|r| &mut r.methods, md, || self.read_method_props(md))
    }

    fn read_method_props(&self, md: u32) -> Result<MethodProps> {
        let mut class = 0u32;
        let mut attrs = 0u32;
        let mut sig: *const u8 = std::ptr::null();
        let mut sig_len = 0u32;
        let mut rva = 0u32;
        let mut impl_flags = 0u32;
        let name = unsafe {
            icordebug::wide::read_wide(|cap, needed, buf| {
                (self.import.vtbl().GetMethodProps)(
                    self.import.as_raw(), md, &mut class, buf, cap, needed, &mut attrs, &mut sig, &mut sig_len, &mut rva, &mut impl_flags,
                )
            })?
        };
        let signature = if sig.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(sig, sig_len as usize) }.to_vec() };
        Ok(MethodProps { class, name, attrs, signature, rva })
    }

    pub fn field_props(&self, fd: u32) -> Result<FieldProps> {
        let mut class = 0u32;
        let mut attrs = 0u32;
        let mut sig: *const u8 = std::ptr::null();
        let mut sig_len = 0u32;
        let mut cplus_type = 0u32;
        let mut value: *const c_void = std::ptr::null();
        let mut value_len = 0u32;
        let name = unsafe {
            icordebug::wide::read_wide(|cap, needed, buf| {
                (self.import.vtbl().GetFieldProps)(
                    self.import.as_raw(), fd, &mut class, buf, cap, needed, &mut attrs, &mut sig, &mut sig_len, &mut cplus_type, &mut value, &mut value_len,
                )
            })?
        };
        let signature = if sig.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(sig, sig_len as usize) }.to_vec() };
        let constant = if value.is_null() || cplus_type == 0 {
            None
        } else {
            let bytes = constant_size(cplus_type, value_len);
            Some((cplus_type, unsafe { std::slice::from_raw_parts(value as *const u8, bytes) }.to_vec()))
        };
        Ok(FieldProps { class, name, attrs, signature, constant })
    }

    pub fn enum_fields(&self, td: u32) -> Result<Vec<u32>> {
        self.enumerate(|henum, buf, n, fetched| unsafe {
            (self.import.vtbl().EnumFields)(self.import.as_raw(), henum, td, buf, n, fetched)
        })
    }

    pub fn enum_type_defs(&self) -> Result<Vec<u32>> {
        self.enumerate(|henum, buf, n, fetched| unsafe {
            (self.import.vtbl().EnumTypeDefs)(self.import.as_raw(), henum, buf, n, fetched)
        })
    }

    pub fn enum_properties(&self, td: u32) -> Result<Vec<u32>> {
        self.enumerate(|henum, buf, n, fetched| unsafe {
            (self.import.vtbl().EnumProperties)(self.import.as_raw(), henum, td, buf, n, fetched)
        })
    }

    /// The token of the property this type declares under `name`, if any. Used to read an
    /// attribute the author put on a property when what the engine is showing is the
    /// property's compiler-generated backing field.
    pub fn find_property(&self, td: u32, name: &str) -> Option<u32> {
        self.enum_properties(td).ok()?.into_iter().find(|pd| self.property_name(*pd).as_deref() == Ok(name))
    }

    pub fn property_name(&self, pd: u32) -> Result<String> {
        self.property_props(pd).map(|p| p.name)
    }

    /// A property's name and its accessors.
    ///
    /// **The getter comes from the Property table, not from the name `get_X`.** The two
    /// agree for everything C# emits, and relying on the name would be relying on a
    /// convention rather than on metadata: an explicit interface implementation is
    /// `Ns.IFace.get_X`, and an assembly from another language need not follow the
    /// convention at all.
    pub fn property_props(&self, pd: u32) -> Result<PropertyProps> {
        self.cached(|r| &mut r.properties, pd, || self.read_property_props(pd))
    }

    fn read_property_props(&self, pd: u32) -> Result<PropertyProps> {
        let mut class = 0u32;
        let mut flags = 0u32;
        let mut sig: *const u8 = std::ptr::null();
        let mut sig_len = 0u32;
        let mut cplus = 0u32;
        let mut default: *const c_void = std::ptr::null();
        let mut default_len = 0u32;
        let (mut setter, mut getter, mut others) = (0u32, 0u32, 0u32);
        let name = unsafe {
            icordebug::wide::read_wide(|cap, needed, buf| {
                (self.import.vtbl().GetPropertyProps)(
                    self.import.as_raw(), pd, &mut class, buf, cap, needed, &mut flags,
                    &mut sig, &mut sig_len, &mut cplus, &mut default, &mut default_len,
                    &mut setter, &mut getter, std::ptr::null_mut(), 0, &mut others,
                )
            })?
        };
        let signature = if sig.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(sig, sig_len as usize) }.to_vec() };
        // mdMethodDefNil is 0x06000000, not 0: the table is named in the top byte and an
        // absent accessor is the nil token of that table. Testing `!= 0` would take the
        // nil token for a real one.
        let accessor = |t: u32| (t & 0x00ff_ffff != 0).then_some(t);
        Ok(PropertyProps { class, name, flags, signature, getter: accessor(getter), setter: accessor(setter) })
    }

    /// A standalone signature blob by token, which is how a method body names its locals
    /// (`ICorDebugFunction::GetLocalVarSigToken` gives the token, this gives the blob).
    pub fn sig_from_token(&self, tk: u32) -> Result<Vec<u8>> {
        let mut sig: *const u8 = std::ptr::null();
        let mut len = 0u32;
        unsafe {
            icordebug::check((self.import.vtbl().GetSigFromToken)(self.import.as_raw(), tk, &mut sig, &mut len), "GetSigFromToken")?;
            Ok(if sig.is_null() { Vec::new() } else { std::slice::from_raw_parts(sig, len as usize).to_vec() })
        }
    }

    /// A `TypeSpec` token's signature blob: one type (II.23.2.14), most often a
    /// `GENERICINST` naming a generic type over `!0`-style arguments.
    pub fn type_spec_sig(&self, ts: u32) -> Result<Vec<u8>> {
        let mut sig: *const u8 = std::ptr::null();
        let mut len = 0u32;
        unsafe {
            icordebug::check((self.import.vtbl().GetTypeSpecFromToken)(self.import.as_raw(), ts, &mut sig, &mut len), "GetTypeSpecFromToken")?;
            Ok(if sig.is_null() { Vec::new() } else { std::slice::from_raw_parts(sig, len as usize).to_vec() })
        }
    }

    /// A `MethodSpec` token's parent (a MethodDef or MemberRef) and its instantiation
    /// blob (II.23.2.15: `GENRICINST`, a count, the types).
    pub fn method_spec_props(&self, ms: u32) -> Result<(u32, Vec<u8>)> {
        let Some(import2) = &self.import2 else {
            return Err(icordebug::ComError { hr: icordebug::com::E_NOINTERFACE, what: "IMetaDataImport2" });
        };
        let mut parent = 0u32;
        let mut sig: *const u8 = std::ptr::null();
        let mut len = 0u32;
        unsafe {
            icordebug::check((import2.vtbl().GetMethodSpecProps)(import2.as_raw(), ms, &mut parent, &mut sig, &mut len), "GetMethodSpecProps")?;
            Ok((parent, if sig.is_null() { Vec::new() } else { std::slice::from_raw_parts(sig, len as usize).to_vec() }))
        }
    }

    /// A `ldstr` token's text, read out of the module's user-string heap.
    ///
    /// The text, not a `System.String` in the debuggee: materialising one would be an
    /// allocation, and the interpreter does not allocate.
    pub fn user_string(&self, tk: u32) -> Result<String> {
        unsafe {
            icordebug::wide::read_wide(|cap, needed, buf| {
                (self.import.vtbl().GetUserString)(self.import.as_raw(), tk, buf, cap, needed)
            })
        }
    }

    /// A MemberRef's parent token, name and signature: what a `call` to another module's
    /// method resolves through.
    pub fn member_ref_props(&self, mr: u32) -> Result<MemberRefProps> {
        self.cached(|r| &mut r.member_refs, mr, || self.read_member_ref_props(mr))
    }

    fn read_member_ref_props(&self, mr: u32) -> Result<MemberRefProps> {
        let mut parent = 0u32;
        let mut sig: *const u8 = std::ptr::null();
        let mut sig_len = 0u32;
        let name = unsafe {
            icordebug::wide::read_wide(|cap, needed, buf| {
                (self.import.vtbl().GetMemberRefProps)(
                    self.import.as_raw(), mr, &mut parent, buf, cap, needed, &mut sig, &mut sig_len,
                )
            })?
        };
        let signature = if sig.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(sig, sig_len as usize) }.to_vec() };
        Ok(MemberRefProps { parent, name, signature })
    }

    pub fn enum_methods(&self, td: u32) -> Result<Vec<u32>> {
        self.enumerate(|henum, buf, n, fetched| unsafe {
            (self.import.vtbl().EnumMethods)(self.import.as_raw(), henum, td, buf, n, fetched)
        })
    }

    /// The `InterfaceImpl` rows of a type: every interface it declares directly. The
    /// *whole* set a type implements is this plus its bases' plus each named interface's
    /// own bases, which is `Metadata`'s caller's walk to do, not this wrapper's.
    pub fn enum_interface_impls(&self, td: u32) -> Result<Vec<u32>> {
        self.enumerate(|henum, buf, n, fetched| unsafe {
            (self.import.vtbl().EnumInterfaceImpls)(self.import.as_raw(), henum, td, buf, n, fetched)
        })
    }

    /// `(implementing class, interface)` for an `InterfaceImpl` row. The interface token is
    /// a TypeDef, TypeRef or TypeSpec -- a `TypeSpec` whenever the interface is generic,
    /// which is most of the ones an evaluation asks about.
    pub fn interface_impl_props(&self, ii: u32) -> Result<(u32, u32)> {
        let mut class = 0u32;
        let mut iface = 0u32;
        com_call!(self.import, GetInterfaceImplProps, ii, &mut class, &mut iface)?;
        Ok((class, iface))
    }

    /// `(body, declaration)` for each `MethodImpl` row of a type: C#'s *explicit* interface
    /// implementation, `void IFoo.Bar()`, where the body carries a name the interface does
    /// not have and only this table connects the two. The declaration is a MethodDef or a
    /// MemberRef; the body is a MethodDef on `td`.
    pub fn enum_method_impls(&self, td: u32) -> Result<Vec<(u32, u32)>> {
        const CHUNK: usize = 64;
        let mut henum: *mut c_void = std::ptr::null_mut();
        let mut out = Vec::new();
        let mut bodies = [0u32; CHUNK];
        let mut decls = [0u32; CHUNK];
        loop {
            let mut fetched = 0u32;
            let hr = unsafe {
                (self.import.vtbl().EnumMethodImpls)(
                    self.import.as_raw(),
                    &mut henum,
                    td,
                    bodies.as_mut_ptr(),
                    decls.as_mut_ptr(),
                    CHUNK as u32,
                    &mut fetched,
                )
            };
            if hr < 0 {
                if !henum.is_null() {
                    unsafe { (self.import.vtbl().CloseEnum)(self.import.as_raw(), henum) };
                }
                return Err(icordebug::ComError { hr, what: "IMetaDataImport::EnumMethodImpls" });
            }
            if fetched == 0 {
                break;
            }
            for i in 0..fetched as usize {
                out.push((bodies[i], decls[i]));
            }
        }
        if !henum.is_null() {
            unsafe { (self.import.vtbl().CloseEnum)(self.import.as_raw(), henum) };
        }
        Ok(out)
    }

    pub fn enum_params(&self, md: u32) -> Result<Vec<u32>> {
        self.enumerate(|henum, buf, n, fetched| unsafe {
            (self.import.vtbl().EnumParams)(self.import.as_raw(), henum, md, buf, n, fetched)
        })
    }

    /// `(sequence, name)` for each parameter; sequence 0 is the return value.
    pub fn param_names(&self, md: u32) -> Result<Vec<(u32, String)>> {
        let mut out = Vec::new();
        for pd in self.enum_params(md)? {
            let mut method = 0u32;
            let mut seq = 0u32;
            let mut attrs = 0u32;
            let mut cplus = 0u32;
            let mut value: *const c_void = std::ptr::null();
            let mut value_len = 0u32;
            let name = unsafe {
                icordebug::wide::read_wide(|cap, needed, buf| {
                    (self.import.vtbl().GetParamProps)(
                        self.import.as_raw(), pd, &mut method, &mut seq, buf, cap, needed, &mut attrs, &mut cplus, &mut value, &mut value_len,
                    )
                })?
            };
            out.push((seq, name));
        }
        Ok(out)
    }

    /// Whether parameter `sequence` (1-based) of `md` is C#'s `params`: `[ParamArray]` on an
    /// array, or C# 13's `[ParamCollection]` on a span or collection.
    ///
    /// Remembered per method and sequence (2026-11-13): overload resolution asks it of every
    /// candidate whose normal form does not apply, each time the name is called.
    pub fn is_params(&self, md: u32, sequence: u32) -> bool {
        let Some(rows) = &self.rows else { return self.read_is_params(md, sequence) };
        if let Some(hit) = rows.borrow().params.get(&(md, sequence)) {
            return *hit;
        }
        let answer = self.read_is_params(md, sequence);
        rows.borrow_mut().params.insert((md, sequence), answer);
        answer
    }

    fn read_is_params(&self, md: u32, sequence: u32) -> bool {
        let Ok(params) = self.enum_params(md) else { return false };
        params.into_iter().any(|pd| {
            let mut method = 0u32;
            let mut seq = 0u32;
            let mut attrs = 0u32;
            let mut cplus = 0u32;
            let mut value: *const c_void = std::ptr::null();
            let mut value_len = 0u32;
            let mut needed = 0u32;
            let read = unsafe {
                (self.import.vtbl().GetParamProps)(
                    self.import.as_raw(), pd, &mut method, &mut seq, std::ptr::null_mut(), 0, &mut needed, &mut attrs, &mut cplus, &mut value, &mut value_len,
                )
            };
            read >= 0
                && seq == sequence
                && (self.custom_attribute(pd, "System.ParamArrayAttribute").is_some()
                    || self.custom_attribute(pd, "System.Runtime.CompilerServices.ParamCollectionAttribute").is_some())
        })
    }

    /// Names of the generic parameters of a type or method, in declaration order.
    pub fn generic_param_names(&self, owner: u32) -> Result<Vec<String>> {
        let Some(import2) = &self.import2 else { return Ok(Vec::new()) };
        let params = self.enumerate(|henum, buf, n, fetched| unsafe {
            (import2.vtbl().EnumGenericParams)(import2.as_raw(), henum, owner, buf, n, fetched)
        })?;
        let mut out = Vec::new();
        for gp in params {
            let mut seq = 0u32;
            let mut flags = 0u32;
            let mut owner_out = 0u32;
            let mut reserved = 0u32;
            let name = unsafe {
                icordebug::wide::read_wide(|cap, needed, buf| {
                    (import2.vtbl().GetGenericParamProps)(import2.as_raw(), gp, &mut seq, &mut flags, &mut owner_out, &mut reserved, buf, cap, needed)
                })?
            };
            out.push(name);
        }
        Ok(out)
    }

    /// Whether the type declares a method with exactly this name (a property's accessor
    /// is `get_Name`). Used to say "that is a property, Phase 3" rather than "no such name".
    pub fn has_method(&self, td: u32, name: &str) -> bool {
        let wide = icordebug::wide::to_wide(name);
        self.enumerate(|henum, buf, n, fetched| unsafe {
            (self.import.vtbl().EnumMethodsWithName)(self.import.as_raw(), henum, td, wide.as_ptr(), buf, n, fetched)
        })
        .map(|m| !m.is_empty())
        .unwrap_or(false)
    }

    pub fn find_type_def(&self, name: &str, enclosing: u32) -> Option<u32> {
        let wide = icordebug::wide::to_wide(name);
        let mut td = 0u32;
        let hr = unsafe { (self.import.vtbl().FindTypeDefByName)(self.import.as_raw(), wide.as_ptr(), enclosing, &mut td) };
        if hr == 0 { Some(td) } else { None }
    }

    /// The RVA of a field's initial data (II.22.18, `FieldRVA`): where the constant bytes of a
    /// `<PrivateImplementationDetails>` field -- an array initialiser's payload -- live in the
    /// image. `None` for a field with no RVA.
    pub fn field_rva(&self, fd: u32) -> Option<u32> {
        let mut rva = 0u32;
        let mut flags = 0u32;
        let hr = unsafe { (self.import.vtbl().GetRVA)(self.import.as_raw(), fd, &mut rva, &mut flags) };
        (hr == 0 && rva != 0).then_some(rva)
    }

    /// Custom attribute blob by attribute type name (`System.Diagnostics.DebuggerHiddenAttribute`).
    pub fn custom_attribute(&self, token: u32, attribute: &str) -> Option<Vec<u8>> {
        let wide = icordebug::wide::to_wide(attribute);
        let mut data: *const c_void = std::ptr::null();
        let mut len = 0u32;
        let hr = unsafe { (self.import.vtbl().GetCustomAttributeByName)(self.import.as_raw(), token, wide.as_ptr(), &mut data, &mut len) };
        if hr != 0 {
            return None;
        }
        Some(if data.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(data as *const u8, len as usize) }.to_vec() })
    }

    /// Every blob of an attribute applied to `token` more than once -- `InternalsVisibleTo` on
    /// an assembly is the case -- where [`Self::custom_attribute`] returns only the first.
    /// Matched by the attribute type's full name, through its constructor's parent.
    pub fn custom_attributes(&self, token: u32, attribute: &str) -> Vec<Vec<u8>> {
        let Ok(rows) = self.enumerate(|henum, buf, n, fetched| unsafe {
            (self.import.vtbl().EnumCustomAttributes)(self.import.as_raw(), henum, token, 0, buf, n, fetched)
        }) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for cv in rows {
            let (mut owner, mut ctor, mut data, mut len) = (0u32, 0u32, std::ptr::null::<c_void>(), 0u32);
            let hr = unsafe { (self.import.vtbl().GetCustomAttributeProps)(self.import.as_raw(), cv, &mut owner, &mut ctor, &mut data, &mut len) };
            if hr != 0 {
                continue;
            }
            let class = match ctor >> 24 {
                0x0a => self.member_ref_props(ctor).ok().map(|m| m.parent),
                0x06 => self.method_props(ctor).ok().map(|m| m.class),
                _ => None,
            };
            let name = match class.map(|c| (c >> 24, c)) {
                Some((0x01, c)) => self.type_ref_full_name(c).ok(),
                Some((0x02, c)) => self.type_def_full_name(c).ok(),
                _ => None,
            };
            if name.as_deref() == Some(attribute) {
                out.push(if data.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(data as *const u8, len as usize) }.to_vec() });
            }
        }
        out
    }

    pub fn scope_name(&self) -> Result<String> {
        let mut mvid = icordebug::Guid::new(0, 0, 0, [0; 8]);
        unsafe {
            icordebug::wide::read_wide(|cap, needed, buf| {
                (self.import.vtbl().GetScopeProps)(self.import.as_raw(), buf, cap, needed, &mut mvid)
            })
        }
    }

    fn enumerate(
        &self,
        mut next: impl FnMut(*mut *mut c_void, *mut u32, u32, *mut u32) -> i32,
    ) -> Result<Vec<u32>> {
        const CHUNK: usize = 64;
        let mut henum: *mut c_void = std::ptr::null_mut();
        let mut out = Vec::new();
        let mut buf = [0u32; CHUNK];
        loop {
            let mut fetched = 0u32;
            let hr = next(&mut henum, buf.as_mut_ptr(), CHUNK as u32, &mut fetched);
            if hr < 0 {
                if !henum.is_null() {
                    unsafe { (self.import.vtbl().CloseEnum)(self.import.as_raw(), henum) };
                }
                return Err(icordebug::ComError { hr, what: "IMetaDataImport enumeration" });
            }
            if fetched == 0 {
                break;
            }
            out.extend_from_slice(&buf[..fetched as usize]);
        }
        if !henum.is_null() {
            unsafe { (self.import.vtbl().CloseEnum)(self.import.as_raw(), henum) };
        }
        Ok(out)
    }
}

/// How many bytes a metadata constant of the given `ELEMENT_TYPE_*` occupies. Strings are
/// UTF-16 with `value_len` in characters; everything else is fixed width.
fn constant_size(cplus_type: u32, value_len: u32) -> usize {
    use icordebug::*;
    match cplus_type {
        ELEMENT_TYPE_BOOLEAN | ELEMENT_TYPE_I1 | ELEMENT_TYPE_U1 => 1,
        ELEMENT_TYPE_CHAR | ELEMENT_TYPE_I2 | ELEMENT_TYPE_U2 => 2,
        ELEMENT_TYPE_I4 | ELEMENT_TYPE_U4 | ELEMENT_TYPE_R4 => 4,
        ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 | ELEMENT_TYPE_R8 => 8,
        ELEMENT_TYPE_STRING => value_len as usize * 2,
        _ => 0,
    }
}

/// `ICorDebugModule::GetName` and friends: the `(cch, pcch, buf)` shape.
pub fn module_name(module: &ComPtr<icordebug::ICorDebugModule>) -> Result<String> {
    unsafe {
        icordebug::wide::read_wide(|cap, needed, buf| (module.vtbl().GetName)(module.as_raw(), cap, needed, buf))
    }
}

/// Read a UTF-16 string value.
pub fn string_value(s: &ComPtr<icordebug::ICorDebugStringValue>) -> Result<String> {
    let mut len = 0u32;
    com_call!(s, GetLength, &mut len)?;
    let mut buf = vec![0u16; len as usize + 1];
    let mut got = 0u32;
    com_call!(s, GetString, len + 1, &mut got, buf.as_mut_ptr())?;
    Ok(from_wide(&buf[..got.min(len) as usize]))
}
