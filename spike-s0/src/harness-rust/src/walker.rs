//! The measured operation: expand an ICorDebugValue graph the way a watch window would.
//!
//! This is a port of `Harness.CSharp/Walker.cs` and must stay a *literal* one. Both arms
//! have to produce identical counts and an identical checksum — a faster arm that walked
//! less is not a result (ROADMAP 10.6.3) — so the call sequence per node, including the
//! ICorDebugClass::GetModule/GetBaseAddress pair behind the metadata cache, is matched
//! rather than optimised.

use std::collections::HashMap;
use std::fmt;
use std::ptr;

use crate::com::{check, ComError, ComPtr, Interface, Result};
use crate::cordebug::*;

#[derive(Default)]
pub struct WalkResult {
    pub values: i64,
    pub objects: i64,
    pub fields: i64,
    pub elements: i64,
    pub strings: i64,
    pub nulls: i64,
    pub depth_capped: i64,
    /// Reads that failed. Must be 0 for a valid measurement.
    pub failures: i64,
    /// Order-sensitive; the C# and Rust arms must agree.
    pub checksum: i64,
}

impl fmt::Display for WalkResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "values={} objects={} fields={} elements={} strings={} nulls={} capped={} \
             failures={} checksum=0x{:016X}",
            self.values,
            self.objects,
            self.fields,
            self.elements,
            self.strings,
            self.nulls,
            self.depth_capped,
            self.failures,
            self.checksum
        )
    }
}

impl WalkResult {
    /// FNV prime, wrapping multiply, then xor — the C# arm's `checksum * prime ^ v`.
    fn mix(&mut self, v: i64) {
        self.checksum = self.checksum.wrapping_mul(1099511628211) ^ v;
    }
}

pub struct Walker {
    max_depth: i32,
    metadata: HashMap<u64, ComPtr<IMetaDataImport>>,
}

impl Walker {
    pub fn new(max_depth: i32) -> Self {
        Self { max_depth, metadata: HashMap::new() }
    }

    pub fn walk(&mut self, root: &ComPtr<ICorDebugValue>) -> WalkResult {
        let mut r = WalkResult::default();
        self.visit(root, 0, &mut r);
        r
    }

    fn visit(&mut self, value: &ComPtr<ICorDebugValue>, depth: i32, r: &mut WalkResult) {
        r.values += 1;
        if depth >= self.max_depth {
            r.depth_capped += 1;
            return;
        }
        if unsafe { self.visit_inner(value, depth, r) }.is_err() {
            r.failures += 1;
        }
    }

    unsafe fn visit_inner(
        &mut self,
        value: &ComPtr<ICorDebugValue>,
        depth: i32,
        r: &mut WalkResult,
    ) -> Result<()> {
        let mut t = type_of(value)?;

        // Follow references to the thing they point at. `dereferenced` owns the target for
        // the rest of this call so `current` can borrow either it or the original.
        let dereferenced;
        let current = if is_reference(t) {
            let reference = value.cast::<ICorDebugReferenceValue>()?;
            let mut is_null: Bool32 = 0;
            check(
                (reference.vtbl().IsNull)(reference.as_raw(), &mut is_null),
                "ICorDebugReferenceValue::IsNull",
            )?;
            if is_null != 0 {
                r.nulls += 1;
                return Ok(());
            }
            let mut out = ptr::null_mut();
            check(
                (reference.vtbl().Dereference)(reference.as_raw(), &mut out),
                "ICorDebugReferenceValue::Dereference",
            )?;
            let target = ComPtr::<ICorDebugValue>::from_raw(out)?;
            t = type_of(&target)?;
            dereferenced = Some(target);
            dereferenced.as_ref().unwrap()
        } else {
            dereferenced = None;
            value
        };
        let _ = &dereferenced;

        match t {
            ELEMENT_TYPE_STRING => {
                let s = current.cast::<ICorDebugStringValue>()?;
                let mut len: u32 = 0;
                check(
                    (s.vtbl().GetLength)(s.as_raw(), &mut len),
                    "ICorDebugStringValue::GetLength",
                )?;
                if len > 0 {
                    let mut buf = vec![0u16; len as usize + 1];
                    let mut got: u32 = 0;
                    check(
                        (s.vtbl().GetString)(s.as_raw(), len + 1, &mut got, buf.as_mut_ptr()),
                        "ICorDebugStringValue::GetString",
                    )?;
                }
                r.strings += 1;
                r.mix(len as i64);
                Ok(())
            }

            ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY => {
                let array = current.cast::<ICorDebugArrayValue>()?;
                let mut count: u32 = 0;
                check(
                    (array.vtbl().GetCount)(array.as_raw(), &mut count),
                    "ICorDebugArrayValue::GetCount",
                )?;
                r.mix(count as i64);
                for i in 0..count {
                    r.elements += 1;
                    let mut out = ptr::null_mut();
                    check(
                        (array.vtbl().GetElementAtPosition)(array.as_raw(), i, &mut out),
                        "ICorDebugArrayValue::GetElementAtPosition",
                    )?;
                    let element = ComPtr::<ICorDebugValue>::from_raw(out)?;
                    self.visit(&element, depth + 1, r);
                }
                Ok(())
            }

            ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_VALUETYPE => {
                let object = current.cast::<ICorDebugObjectValue>()?;
                let mut class_raw = ptr::null_mut();
                check(
                    (object.vtbl().GetClass)(object.as_raw(), &mut class_raw),
                    "ICorDebugObjectValue::GetClass",
                )?;
                let class = ComPtr::<ICorDebugClass>::from_raw(class_raw)?;
                r.objects += 1;

                let mut module_raw = ptr::null_mut();
                check(
                    (class.vtbl().GetModule)(class.as_raw(), &mut module_raw),
                    "ICorDebugClass::GetModule",
                )?;
                let module = ComPtr::<ICorDebugModule>::from_raw(module_raw)?;
                let import = self.metadata_for(&module)?;

                let mut token: MdTypeDef = 0;
                check(
                    (class.vtbl().GetToken)(class.as_raw(), &mut token),
                    "ICorDebugClass::GetToken",
                )?;

                for field in enum_fields(&import, token)? {
                    let mut out = ptr::null_mut();
                    let hr = (object.vtbl().GetFieldValue)(
                        object.as_raw(),
                        class.as_raw(),
                        field,
                        &mut out,
                    );
                    if hr < 0 || out.is_null() {
                        // Statics and literals are not readable without a frame context.
                        // Counted, never silently dropped.
                        r.failures += 1;
                        continue;
                    }
                    let field_value = ComPtr::<ICorDebugValue>::from_raw(out)?;
                    r.fields += 1;
                    r.mix(field as i32 as i64);
                    self.visit(&field_value, depth + 1, r);
                }
                Ok(())
            }

            _ => {
                if !is_primitive(t) {
                    return Ok(());
                }
                let generic = current.cast::<ICorDebugGenericValue>()?;
                let mut size: u32 = 0;
                check(
                    (current.vtbl().GetSize)(current.as_raw(), &mut size),
                    "ICorDebugValue::GetSize",
                )?;
                if size == 0 || size > 8 {
                    return Ok(());
                }
                let mut buf = [0u8; 8];
                check(
                    (generic.vtbl().GetValue)(generic.as_raw(), buf.as_mut_ptr() as *mut _),
                    "ICorDebugGenericValue::GetValue",
                )?;
                // Full 8 bytes regardless of the declared size, matching the C# arm.
                r.mix(i64::from_le_bytes(buf));
                Ok(())
            }
        }
    }

    /// Cached per module, keyed on base address. Uncached, metadata lookups are a large
    /// fraction of the cost and the two arms would not be comparing the same thing.
    fn metadata_for(&mut self, module: &ComPtr<ICorDebugModule>) -> Result<ComPtr<IMetaDataImport>> {
        let mut base: CorDbAddress = 0;
        unsafe {
            check(
                (module.vtbl().GetBaseAddress)(module.as_raw(), &mut base),
                "ICorDebugModule::GetBaseAddress",
            )?;
        }
        if let Some(cached) = self.metadata.get(&base) {
            return Ok(cached.clone());
        }
        let mut out = ptr::null_mut();
        let import = unsafe {
            check(
                (module.vtbl().GetMetaDataInterface)(
                    module.as_raw(),
                    &IMetaDataImport::IID,
                    &mut out,
                ),
                "ICorDebugModule::GetMetaDataInterface",
            )?;
            ComPtr::<IMetaDataImport>::from_raw(out)?
        };
        self.metadata.insert(base, import.clone());
        Ok(import)
    }
}

unsafe fn type_of(value: &ComPtr<ICorDebugValue>) -> Result<u32> {
    let mut t: u32 = 0;
    check((value.vtbl().GetType)(value.as_raw(), &mut t), "ICorDebugValue::GetType")?;
    Ok(t)
}

/// All field tokens of a type, in metadata enumeration order.
unsafe fn enum_fields(import: &ComPtr<IMetaDataImport>, token: MdTypeDef) -> Result<Vec<MdFieldDef>> {
    const CHUNK: usize = 64;
    let mut henum: HCorEnum = ptr::null_mut();
    let mut fields = Vec::new();
    let mut buf = [0u32; CHUNK];
    loop {
        let mut fetched: u32 = 0;
        let hr = (import.vtbl().EnumFields)(
            import.as_raw(),
            &mut henum,
            token,
            buf.as_mut_ptr(),
            CHUNK as u32,
            &mut fetched,
        );
        if hr < 0 {
            if !henum.is_null() {
                (import.vtbl().CloseEnum)(import.as_raw(), henum);
            }
            return Err(ComError { hr, what: "IMetaDataImport::EnumFields" });
        }
        if fetched == 0 {
            break;
        }
        fields.extend_from_slice(&buf[..fetched as usize]);
    }
    if !henum.is_null() {
        (import.vtbl().CloseEnum)(import.as_raw(), henum);
    }
    Ok(fields)
}
