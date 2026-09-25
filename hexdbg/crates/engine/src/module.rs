//! Loaded modules: the durable `ICorDebugModule`, its metadata, and its symbols.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use cil::ExceptionRegion;

use icordebug::*;
use ppdb::PortablePdb;

use crate::metadata::{module_name, Metadata};
use crate::pe::Image;
use crate::{Error, Result};

pub struct Module {
    pub raw: ComPtr<ICorDebugModule>,
    pub base: u64,
    pub path: String,
    /// File name only, e.g. `Basics.dll`.
    pub name: String,
    pub metadata: Metadata,
    pub pdb: Option<PortablePdb>,
    pub dynamic: bool,
    pub in_memory: bool,
    /// The file's section table, read on first use. See [`crate::pe`].
    image: OnceCell<std::result::Result<Image, String>>,
    /// Each method's exception clauses and the code size its header gave, read once: a
    /// session enters the same CoreLib methods over and over.
    clauses: RefCell<HashMap<u32, (u32, Rc<Vec<ExceptionRegion>>)>>,
}

impl Module {
    pub fn load(raw: ComPtr<ICorDebugModule>, symbols: Option<PortablePdb>) -> Result<Self> {
        let mut base = 0u64;
        com_call!(raw, GetBaseAddress, &mut base)?;
        let path = module_name(&raw)?;
        let name = Path::new(&path).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
        let mut dynamic = 0i32;
        let mut in_memory = 0i32;
        let _ = com_call!(raw, IsDynamic, &mut dynamic);
        let _ = com_call!(raw, IsInMemory, &mut in_memory);
        let import = com_get!(raw, GetMetaDataInterface => IMetaDataImport, &IMetaDataImport::IID)?;
        let metadata = Metadata::new(import);
        let pdb = match symbols {
            Some(p) => Some(p),
            None if dynamic == 0 && in_memory == 0 && Path::new(&path).is_file() => match ppdb::find_for_assembly(Path::new(&path)) {
                Ok((_, pdb)) => Some(pdb),
                Err(ppdb::Error::NoPdb(_)) => None,
                Err(e) => {
                    // A PDB that exists but does not match or parse is worth knowing about;
                    // it is not a reason to refuse the module.
                    eprintln!("hexdbg: symbols for {name}: {e}");
                    None
                }
            },
            None => None,
        };
        Ok(Self {
            raw,
            base,
            path,
            name,
            metadata,
            pdb,
            dynamic: dynamic != 0,
            in_memory: in_memory != 0,
            image: OnceCell::new(),
            clauses: RefCell::new(HashMap::new()),
        })
    }

    /// The assembly's bytes by RVA, from its file. Refused for a module with no file behind
    /// it -- a dynamic or in-memory one -- rather than read from somewhere that might not be
    /// the image the runtime loaded.
    pub fn image(&self) -> std::result::Result<&Image, String> {
        self.image
            .get_or_init(|| {
                if self.dynamic || self.in_memory {
                    return Err(format!("'{}' is a dynamic or in-memory module, with no file to read its image from", self.name));
                }
                Image::open(&self.path)
            })
            .as_ref()
            .map_err(String::clone)
    }

    /// A method's exception clauses (II.25.4.5-6), read from the body at `rva`.
    ///
    /// **`il_len` is checked against the header's code size**, because a clause is a pair of
    /// offsets into one particular IL: were the IL `ICorDebugCode` handed back ever not the
    /// body in the file -- an Edit and Continue version, a file replaced on disk -- the
    /// clauses would be applied to the wrong instructions, and a `finally` run at the wrong
    /// offset is worse than none. A mismatch is an error, not an empty table.
    pub fn exception_regions(&self, method: u32, rva: u32, il_len: usize) -> std::result::Result<Rc<Vec<ExceptionRegion>>, String> {
        let cached = self.clauses.borrow().get(&method).cloned();
        let (code_size, regions) = match cached {
            Some(hit) => hit,
            None => {
                if rva == 0 {
                    return Err("the method has IL but no RVA to read its header from".to_string());
                }
                let image = self.image()?;
                let mut read = |offset: u32, len: usize| image.read(rva + offset, len);
                let (header, regions) = cil::header::exception_regions(&mut read)?;
                let entry = (header.code_size, Rc::new(regions));
                self.clauses.borrow_mut().insert(method, entry.clone());
                entry
            }
        };
        if code_size as usize != il_len {
            return Err(format!(
                "the method's header in '{}' says its code is {code_size} bytes and the debugger read {il_len}, so its exception clauses would not line up with the IL",
                self.path
            ));
        }
        Ok(regions)
    }

    /// Whether this module counts as the user's code: it has symbols we can read.
    pub fn is_user_code(&self) -> bool {
        self.pdb.is_some()
    }

    pub fn function(&self, method_token: u32) -> Result<ComPtr<ICorDebugFunction>> {
        Ok(com_get!(self.raw, GetFunctionFromToken => ICorDebugFunction, method_token)?)
    }

    /// Apply the just-my-code policy to the module: everything with symbols is user code,
    /// except what the three debugger attributes carve out. `DebuggerStepThrough` and
    /// `DebuggerNonUserCode` on a type take the whole type out; any of the three,
    /// `DebuggerHidden` included, on a method takes that method out. (`DebuggerHidden` on
    /// a property does not reach its accessors, and neither attribute is inherited, which
    /// is why the attributed method itself is the unit.) That is what makes a `stepIn`
    /// into `[DebuggerStepThrough] void f()` land on the next statement instead.
    ///
    /// The runtime's JMC status is set for every module with symbols whether or not the
    /// session's just-my-code is on (netcoredbg does the same): an ordinary stepper only
    /// consults it when created with `SetJMC`, which follows the setting, and the async
    /// step-out needs a just-my-code stepper either way to get through the runtime to the
    /// caller's continuation. The attributes are applied only with the setting on.
    pub fn apply_jmc(&self, just_my_code: bool) {
        if let Ok(m2) = self.raw.cast::<ICorDebugModule2>() {
            let user = self.is_user_code();
            let _ = com_call!(m2, SetJMCStatus, i32::from(user), 0, std::ptr::null());
            if user {
                // Debug-quality code for anything we have symbols for, so locals are not
                // optimised into registers we cannot read. netcoredbg does the same.
                let _ = com_call!(m2, SetJITCompilerFlags, CORDEBUG_JIT_DISABLE_OPTIMIZATION);
            }
            if just_my_code && user {
                self.apply_jmc_attributes();
            }
        }
    }

    fn apply_jmc_attributes(&self) {
        const TYPE_ATTRS: [&str; 2] = ["System.Diagnostics.DebuggerStepThroughAttribute", "System.Diagnostics.DebuggerNonUserCodeAttribute"];
        const METHOD_ATTRS: [&str; 3] = [
            "System.Diagnostics.DebuggerStepThroughAttribute",
            "System.Diagnostics.DebuggerNonUserCodeAttribute",
            "System.Diagnostics.DebuggerHiddenAttribute",
        ];
        let meta = &self.metadata;
        let has = |token: u32, names: &[&str]| names.iter().any(|n| meta.custom_attribute(token, n).is_some());
        for td in meta.enum_type_defs().unwrap_or_default() {
            if has(td, &TYPE_ATTRS) {
                if let Ok(class) = com_get!(self.raw, GetClassFromToken => ICorDebugClass, td) {
                    if let Ok(c2) = class.cast::<ICorDebugClass2>() {
                        let _ = com_call!(c2, SetJMCStatus, 0);
                    }
                }
                continue;
            }
            for md in meta.enum_methods(td).unwrap_or_default() {
                if has(md, &METHOD_ATTRS) {
                    if let Ok(function) = self.function(md) {
                        if let Ok(f2) = function.cast::<ICorDebugFunction2>() {
                            let _ = com_call!(f2, SetJMCStatus, 0);
                        }
                    }
                }
            }
        }
    }
}

#[derive(Default)]
pub struct Modules {
    list: Vec<Module>,
    by_base: HashMap<u64, usize>,
}

impl Modules {
    pub fn add(&mut self, module: Module) -> usize {
        let idx = self.list.len();
        self.by_base.insert(module.base, idx);
        self.list.push(module);
        idx
    }

    pub fn remove(&mut self, raw: &ComPtr<ICorDebugModule>) {
        let mut base = 0u64;
        if com_call!(raw, GetBaseAddress, &mut base).is_ok() {
            if let Some(idx) = self.by_base.remove(&base) {
                // Keep indices stable: replace with a tombstone-free approach by leaving the
                // slot and marking. Simplest: keep the entry; lookups go through by_base.
                let _ = idx;
            }
        }
    }

    pub fn get(&self, idx: usize) -> Option<&Module> {
        self.list.get(idx)
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, &Module)> {
        self.list.iter().enumerate()
    }

    pub fn by_base(&self, base: u64) -> Option<(usize, &Module)> {
        self.by_base.get(&base).map(|&i| (i, &self.list[i]))
    }

    pub fn for_raw(&self, raw: &ComPtr<ICorDebugModule>) -> Result<(usize, &Module)> {
        let mut base = 0u64;
        com_call!(raw, GetBaseAddress, &mut base)?;
        self.by_base(base).ok_or_else(|| Error::State(format!("module at 0x{base:x} is not registered")))
    }

    /// The module and TypeDef token of a class.
    pub fn for_class(&self, class: &ComPtr<ICorDebugClass>) -> Result<(&Module, u32)> {
        let raw = com_get!(class, GetModule => ICorDebugModule)?;
        let (_, module) = self.for_raw(&raw)?;
        let mut token = 0u32;
        com_call!(class, GetToken, &mut token)?;
        Ok((module, token))
    }

    pub fn for_function(&self, function: &ComPtr<ICorDebugFunction>) -> Result<(usize, &Module, u32)> {
        let raw = com_get!(function, GetModule => ICorDebugModule)?;
        let (idx, module) = self.for_raw(&raw)?;
        let mut token = 0u32;
        com_call!(function, GetToken, &mut token)?;
        Ok((idx, module, token))
    }

    /// The module that *declares* a type, by its full metadata name.
    ///
    /// A `TypeRef` names a type in another assembly and carries no pointer to it, so the
    /// only way across is by name over the modules the runtime has actually loaded. That
    /// is honest rather than merely convenient: a type nobody has loaded is a type with no
    /// storage in the debuggee, and a resolution that invented one would be answering
    /// about a program that is not running.
    ///
    /// The user's own modules are searched first, so a type the debuggee redefines wins
    /// over a framework type of the same name.
    pub fn find_type(&self, full_name: &str) -> Option<(usize, &Module, u32)> {
        let mut fallback = None;
        for (i, m) in self.list.iter().enumerate() {
            if let Some(td) = find_type_def_nested(&m.metadata, full_name) {
                if m.is_user_code() {
                    return Some((i, m, td));
                }
                fallback.get_or_insert((i, m, td));
            }
        }
        fallback
    }

    /// Every (module, document) pair whose document is `path`.
    pub fn find_document(&self, path: &str) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (i, m) in self.list.iter().enumerate() {
            if let Some(pdb) = &m.pdb {
                if let Some(d) = pdb.find_document(path) {
                    out.push((i, d));
                }
            }
        }
        out
    }
}

/// `FindTypeDefByName` with a nested name spelt the way this engine spells one,
/// `Ns.Outer.Inner`, which the metadata API does not take: it wants the enclosing type's
/// token and the bare inner name. So the dotted name is tried whole first (a plain
/// namespaced type), then split from the right until a prefix names a type, and each
/// remaining segment is looked up nested in the one before.
fn find_type_def_nested(metadata: &crate::metadata::Metadata, full_name: &str) -> Option<u32> {
    if let Some(td) = metadata.find_type_def(full_name, 0) {
        return Some(td);
    }
    let segments: Vec<&str> = full_name.split('.').collect();
    for split in (1..segments.len()).rev() {
        let outer = segments[..split].join(".");
        let Some(mut td) = metadata.find_type_def(&outer, 0) else { continue };
        let mut ok = true;
        for inner in &segments[split..] {
            match metadata.find_type_def(inner, td) {
                Some(nested) => td = nested,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            return Some(td);
        }
    }
    None
}
