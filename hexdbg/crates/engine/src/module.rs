//! Loaded modules: the durable `ICorDebugModule`, its metadata, and its symbols.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use cil::ExceptionRegion;

use icordebug::*;
use ppdb::PortablePdb;

use crate::metadata::{module_name, Metadata};
use crate::pe::Image;
use crate::symbols::SymbolSettings;
use crate::{Error, Result};

/// The largest source file a SourceLink fetch reads, and how long it may take.
const SOURCE_LIMIT: u64 = 32 * 1024 * 1024;
const SOURCE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

pub struct Module {
    pub raw: ComPtr<ICorDebugModule>,
    pub base: u64,
    pub path: String,
    /// File name only, e.g. `Basics.dll`.
    pub name: String,
    pub metadata: Metadata,
    pub pdb: Option<PortablePdb>,
    /// Where `pdb` was read from.
    pub pdb_path: Option<PathBuf>,
    /// The PDB's SourceLink map, when it has a valid one (`ppdb::SourceLink`).
    pub source_link: Option<ppdb::SourceLink>,
    /// The symbols came from a symbol server or search path (`symbols::find_symbols`), not
    /// from beside the module: they give it lines and sources, and do not make it the
    /// user's code.
    pub symbols_found_elsewhere: bool,
    pub dynamic: bool,
    pub in_memory: bool,
    /// The image's size in the process (`ICorDebugModule::GetSize`), 0 when not given.
    pub size: u32,
    /// Whether the JIT optimizes this module's code, as the runtime reported it once the
    /// load's flags were set ([`Module::read_optimized`]); `None` when it would not say.
    pub optimized: Option<bool>,
    /// False once the runtime has unloaded it. The entry stays, so indices stay stable.
    pub loaded: bool,
    /// The file's section table, read on first use. See [`crate::pe`].
    image: OnceCell<std::result::Result<Image, String>>,
    /// Each method's exception clauses and the code size its header gave, read once: a
    /// session enters the same CoreLib methods over and over.
    clauses: RefCell<HashMap<u32, (u32, Rc<Vec<ExceptionRegion>>)>>,
    /// Each method's `CorILMethod_InitLocals`, as its header in the file has it (`false` for
    /// a tiny header, which has no flags). Filled with `clauses`, by the same read.
    init_locals: RefCell<HashMap<u32, bool>>,
    /// Every `[Extension]` method the module declares, by name, as (class, method): read once,
    /// because the binder looks for one on every call with a receiver its type does not
    /// answer, and asking each type of each module for the attribute was 46% of an
    /// evaluation's instructions on an ASP.NET controller stop (callgrind, 2026-11-02). Not
    /// kept for a dynamic module, which can gain types after it loads.
    extensions: OnceCell<HashMap<String, Vec<(u32, u32)>>>,
}

impl Module {
    pub fn load(raw: ComPtr<ICorDebugModule>, symbols: Option<(PathBuf, PortablePdb)>) -> Result<Self> {
        let mut base = 0u64;
        com_call!(raw, GetBaseAddress, &mut base)?;
        let mut size = 0u32;
        let _ = com_call!(raw, GetSize, &mut size);
        let path = module_name(&raw)?;
        let name = Path::new(&path).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
        let mut dynamic = 0i32;
        let mut in_memory = 0i32;
        let _ = com_call!(raw, IsDynamic, &mut dynamic);
        let _ = com_call!(raw, IsInMemory, &mut in_memory);
        let import = com_get!(raw, GetMetaDataInterface => IMetaDataImport, &IMetaDataImport::IID)?;
        let metadata = if dynamic != 0 { Metadata::new(import).uncached() } else { Metadata::new(import) };
        let found = match symbols {
            Some(p) => Some(p),
            None if dynamic == 0 && in_memory == 0 && Path::new(&path).is_file() => match ppdb::find_for_assembly(Path::new(&path)) {
                Ok(found) => Some(found),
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
        let (pdb_path, pdb) = match found {
            Some((p, pdb)) => (Some(p), Some(pdb)),
            None => (None, None),
        };
        let source_link = pdb.as_ref().and_then(|pdb| read_source_link(pdb, &name));
        Ok(Self {
            raw,
            base,
            path,
            name,
            metadata,
            pdb,
            pdb_path,
            source_link,
            symbols_found_elsewhere: false,
            dynamic: dynamic != 0,
            in_memory: in_memory != 0,
            size,
            optimized: None,
            loaded: true,
            image: OnceCell::new(),
            clauses: RefCell::new(HashMap::new()),
            init_locals: RefCell::new(HashMap::new()),
            extensions: OnceCell::new(),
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
                self.init_locals.borrow_mut().insert(method, header.init_locals);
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

    /// Whether the method's header zeroes its locals -- and so the memory its `localloc`
    /// hands out (III.3.47) -- as [`Module::exception_regions`] read it. `false` where the
    /// header was never read (a placeholder, a body with no RVA): memory nothing is known to
    /// have zeroed is not assumed zero.
    pub fn zeroes_localloc(&self, method: u32) -> bool {
        self.init_locals.borrow().get(&method).copied().unwrap_or(false)
    }

    /// Whether this module counts as the user's code: it has symbols we can read, found
    /// beside it. Symbols a server supplied (the framework's, a package's) give a module
    /// lines and sources and leave it someone else's code, so just-my-code still skips it.
    /// The `[Extension]` methods named `name` the module declares, as (class, method), in
    /// metadata order: classes marked `[Extension]`, methods marked too.
    pub fn extension_methods(&self, name: &str) -> Vec<(u32, u32)> {
        if self.dynamic {
            return self.scan_extensions().remove(name).unwrap_or_default();
        }
        self.extensions.get_or_init(|| self.scan_extensions()).get(name).cloned().unwrap_or_default()
    }

    fn scan_extensions(&self) -> HashMap<String, Vec<(u32, u32)>> {
        const EXTENSION_ATTRIBUTE: &str = "System.Runtime.CompilerServices.ExtensionAttribute";
        let mut out: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
        for td in self.metadata.enum_type_defs().unwrap_or_default() {
            if self.metadata.custom_attribute(td, EXTENSION_ATTRIBUTE).is_none() {
                continue;
            }
            for md in self.metadata.enum_methods(td).unwrap_or_default() {
                let Ok(props) = self.metadata.method_props(md) else { continue };
                if self.metadata.custom_attribute(md, EXTENSION_ATTRIBUTE).is_some() {
                    out.entry(props.name).or_default().push((td, md));
                }
            }
        }
        out
    }

    pub fn is_user_code(&self) -> bool {
        self.pdb.is_some() && !self.symbols_found_elsewhere
    }

    /// Give a module that loaded without symbols the ones a search found
    /// (`symbols::find_symbols`). Called before [`Modules::add`], so its documents are
    /// numbered and announced like any other module's.
    pub fn attach_found_symbols(&mut self, from: PathBuf, pdb: PortablePdb) {
        self.source_link = read_source_link(&pdb, &self.name);
        self.pdb = Some(pdb);
        self.pdb_path = Some(from);
        self.symbols_found_elsewhere = true;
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
    ///
    /// Symbols a server supplied (only ever looked for with just-my-code off) give a module
    /// lines and sources; to be *stepped into* it also needs JMC status true, though it stays
    /// someone else's code, because the stepper is always a JMC stepper
    /// (`session::make_stepper`). The runtime refuses that status on a module whose code may
    /// be optimized (`CORDBG_E_CANT_SET_TO_JMC`), so it takes `suppressJITOptimizations`
    /// (vsdbg's attribute, off by default there too): with it the module is compiled for
    /// debugging and stepped into; without it, it runs as shipped and a step goes through it.
    pub fn apply_jmc(&self, just_my_code: bool, suppress_optimizations: bool) {
        if let Ok(m2) = self.raw.cast::<ICorDebugModule2>() {
            let user = self.is_user_code();
            let stops_here = user || (!just_my_code && suppress_optimizations && self.symbols_found_elsewhere);
            if self.symbols_found_elsewhere && suppress_optimizations {
                // Before the status: the runtime refuses JMC on a module whose code may be
                // optimized (CORDBG_E_CANT_SET_TO_JMC, measured on CoreLib 10.0.13).
                let _ = com_call!(m2, SetJITCompilerFlags, CORDEBUG_JIT_DISABLE_OPTIMIZATION);
            }
            let _ = com_call!(m2, SetJMCStatus, i32::from(stops_here), 0, std::ptr::null());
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

    /// Read whether the JIT optimizes this module, from `ICorDebugModule2::GetJITCompilerFlags`
    /// -- the runtime's own answer, which is the assembly's `DebuggableAttribute` unless a
    /// debugger overrode it, and this one does for every module with symbols
    /// ([`Module::apply_jmc`]). Read in the load callback, after that override, because the
    /// flags can change only there and the call wants the process stopped: a `modules`
    /// request answered while the program runs reads what was recorded.
    pub fn read_optimized(&mut self) {
        if let Ok(m2) = self.raw.cast::<ICorDebugModule2>() {
            let mut flags = 0u32;
            if com_call!(m2, GetJITCompilerFlags, &mut flags).is_ok() {
                // DISABLE_OPTIMIZATION (and ENABLE_ENC, which contains it) carry the bit
                // DEFAULT lacks.
                self.optimized = Some(flags & (CORDEBUG_JIT_DISABLE_OPTIMIZATION & !CORDEBUG_JIT_DEFAULT) == 0);
            }
        }
    }

    /// What the `modules` request and the `module` event say about this module.
    pub fn summary(&self, id: usize) -> ModuleSummary {
        let has_file = !self.dynamic && !self.in_memory;
        ModuleSummary {
            id,
            name: self.name.clone(),
            path: has_file.then(|| self.path.clone()),
            symbols: self.pdb.is_some(),
            symbol_file: self.pdb_path.as_ref().map(|p| p.to_string_lossy().into_owned()),
            optimized: self.optimized,
            user_code: self.is_user_code(),
            base: self.base,
            size: self.size,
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

fn read_source_link(pdb: &PortablePdb, module: &str) -> Option<ppdb::SourceLink> {
    match pdb.source_link()? {
        Ok(map) => Some(map),
        Err(e) => {
            // Like a PDB that does not match: worth saying, not a reason to refuse.
            eprintln!("hexdbg: the SourceLink map in the symbols of {module} is not used: {e}");
            None
        }
    }
}

/// One module as DAP's `Module` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSummary {
    /// The module's index in the session: unique, and the same in the `module` event, the
    /// `modules` request and the event that removes it. (A path is neither: one file can be
    /// loaded twice, and a dynamic module has none.)
    pub id: usize,
    pub name: String,
    /// The file it was loaded from; `None` for a dynamic or in-memory module.
    pub path: Option<String>,
    pub symbols: bool,
    /// The PDB the symbols were read from.
    pub symbol_file: Option<String>,
    pub optimized: Option<bool>,
    pub user_code: bool,
    pub base: u64,
    pub size: u32,
}

/// One source document of a loaded module, as DAP's `Source` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSummary {
    /// The document's name as its PDB records it.
    pub path: String,
    /// Set when the text is to be asked for with a `source` request: the document's path
    /// is not a file on this machine, and its text is embedded in its PDB or its PDB's
    /// SourceLink map names a URL the configuration lets the debugger fetch. Never 0.
    pub reference: Option<u32>,
}

#[derive(Default)]
pub struct Modules {
    list: Vec<Module>,
    by_base: HashMap<u64, usize>,
    /// `sourceReference - 1` -> (module, document): the documents with no file behind their
    /// path whose text the debugger serves (embedded, or linked to a URL it may fetch),
    /// numbered as their modules load. A number is never reused.
    served: Vec<(usize, usize)>,
    /// What the configuration lets the debugger fetch (`symbols.rs`).
    symbols: SymbolSettings,
    reference_of: HashMap<(usize, usize), u32>,
    /// Every document already announced, by [`document_key`], so a document two modules
    /// share is one source.
    announced: HashSet<String>,
    /// [`Modules::find_type`]'s answers by name, emptied whenever a module is added or
    /// removed. A lookup asks every module's metadata in turn, and an evaluation in an
    /// application with a few hundred modules asked about a thousand times: measured
    /// 2026-11-02 under callgrind on an ASP.NET controller stop, 37% of an evaluation's
    /// instructions were these scans.
    found_types: std::sync::Mutex<HashMap<String, Option<(usize, u32)>>>,
}

/// One document, one key: separators folded, and case too on Windows, as
/// [`ppdb::same_document`] compares them.
fn document_key(path: &str) -> String {
    let path = path.replace('\\', "/");
    if cfg!(windows) {
        path.to_lowercase()
    } else {
        path
    }
}

impl Modules {
    /// No modules yet, and what the session may fetch for the ones that load.
    pub fn with_symbols(symbols: SymbolSettings) -> Self {
        Self { symbols, ..Self::default() }
    }

    pub fn add(&mut self, module: Module) -> usize {
        let idx = self.list.len();
        self.by_base.insert(module.base, idx);
        if let Some(pdb) = &module.pdb {
            for d in 0..pdb.documents().len() {
                let name = &pdb.documents()[d].name;
                // Only the map is read here: nothing is fetched until a `source` asks.
                let servable = pdb.has_embedded_source(d)
                    || module.source_link.as_ref().and_then(|map| map.resolve(name)).is_some_and(|url| self.symbols.source_link_allows(&url));
                if servable && !Path::new(name).is_file() {
                    self.served.push((idx, d));
                    self.reference_of.insert((idx, d), self.served.len() as u32);
                }
            }
        }
        self.list.push(module);
        self.forget_found_types();
        idx
    }

    fn forget_found_types(&self) {
        self.found_types.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clear();
    }

    /// Mark a module unloaded; its index, its entry and its source references stay.
    /// Returns its index when it was registered.
    pub fn remove(&mut self, raw: &ComPtr<ICorDebugModule>) -> Option<usize> {
        let mut base = 0u64;
        com_call!(raw, GetBaseAddress, &mut base).ok()?;
        let idx = self.by_base.remove(&base)?;
        self.list[idx].loaded = false;
        self.forget_found_types();
        Some(idx)
    }

    /// What the session may fetch (`symbols.rs`).
    pub fn symbol_settings(&self) -> &SymbolSettings {
        &self.symbols
    }

    /// The modules the process has loaded and not unloaded, in load order.
    pub fn summaries(&self) -> Vec<ModuleSummary> {
        self.list.iter().enumerate().filter(|(_, m)| m.loaded).map(|(i, m)| m.summary(i)).collect()
    }

    fn source(&self, module: usize, document: usize) -> SourceSummary {
        let m = &self.list[module];
        let pdb = m.pdb.as_ref().expect("a document comes from a module with symbols");
        SourceSummary { path: pdb.documents()[document].name.clone(), reference: self.source_reference(module, document) }
    }

    /// The source documents of every loaded module with symbols, one per document.
    pub fn loaded_sources(&self) -> Vec<SourceSummary> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (i, m) in self.list.iter().enumerate().filter(|(_, m)| m.loaded) {
            let Some(pdb) = &m.pdb else { continue };
            for (d, doc) in pdb.documents().iter().enumerate() {
                if seen.insert(document_key(&doc.name)) {
                    out.push(self.source(i, d));
                }
            }
        }
        out
    }

    /// The documents of module `idx` that no module before it announced: what the
    /// `loadedSource` events say as it loads.
    pub fn announce_sources(&mut self, idx: usize) -> Vec<SourceSummary> {
        let Some(pdb) = &self.list[idx].pdb else { return Vec::new() };
        let fresh: Vec<usize> = (0..pdb.documents().len()).filter(|&d| self.announced.insert(document_key(&pdb.documents()[d].name))).collect();
        fresh.into_iter().map(|d| self.source(idx, d)).collect()
    }

    /// The `sourceReference` of a module's document, when it has one.
    pub fn source_reference(&self, module: usize, document: usize) -> Option<u32> {
        self.reference_of.get(&(module, document)).copied()
    }

    /// The text of a document the debugger serves, by its `sourceReference` or, with none,
    /// by its path: the first loaded module's document of that name that has a reference.
    /// Nothing is read from disk; a document that is a file is the client's to open. The
    /// text is what the PDB embeds, else what its SourceLink URL answers (`symbols.rs`:
    /// from the cache when it is there), checked against the checksum the PDB recorded.
    pub fn source_text(&self, reference: u32, path: Option<&str>) -> Result<String> {
        let (module, document) = if reference > 0 {
            *self.served.get(reference as usize - 1).ok_or_else(|| Error::Message(format!("no source has sourceReference {reference} in this session")))?
        } else {
            let path = path.filter(|p| !p.is_empty()).ok_or_else(|| Error::Message("the source request names neither a sourceReference nor a path".into()))?;
            let key = document_key(path);
            self.list
                .iter()
                .enumerate()
                .filter(|(_, m)| m.loaded)
                .find_map(|(i, m)| {
                    let pdb = m.pdb.as_ref()?;
                    (0..pdb.documents().len()).find(|&d| self.reference_of.contains_key(&(i, d)) && document_key(&pdb.documents()[d].name) == key).map(|d| (i, d))
                })
                .ok_or_else(|| {
                    Error::Message(format!(
                        "'{path}' is not a source embedded in the symbols of a loaded module or linked by their SourceLink to a URL sourceLinkOptions allows, and those are the only sources this debugger serves"
                    ))
                })?
        };
        let m = &self.list[module];
        let pdb = m.pdb.as_ref().expect("a served document comes from a module with symbols");
        let doc = &pdb.documents()[document];
        let name = &doc.name;
        match pdb.embedded_source(document) {
            Some(Ok(text)) => return Ok(text),
            Some(Err(e)) => return Err(Error::Message(format!("the source of '{name}' embedded in the symbols of {} could not be read: {e}", m.name))),
            None => {}
        }
        let url = m
            .source_link
            .as_ref()
            .and_then(|map| map.resolve(name))
            .ok_or_else(|| Error::Message(format!("'{name}' is neither embedded in the symbols of {} nor linked by their SourceLink", m.name)))?;
        let cache = self.symbols.cache_root().and_then(|root| crate::symbols::source_cache_file(&root, &url));
        let bytes = crate::symbols::fetch_cached(&url, cache.as_deref(), SOURCE_LIMIT, SOURCE_TIMEOUT)
            .map_err(|e| Error::Message(format!("the source of '{name}' could not be fetched through the SourceLink of {}: {e}", m.name)))?;
        match crate::symbols::matching_text(&bytes, doc.checksum.as_ref()) {
            Ok(text) => Ok(text),
            Err(e) => {
                // A copy that is not the file compiled is not cached as if it were.
                if let Some(file) = &cache {
                    let _ = std::fs::remove_file(file);
                }
                Err(Error::Message(format!("the source of '{name}' that SourceLink fetched from {url} is not the file {} was built from: {e}", m.name)))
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
        if let Some(known) = self.found_types.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(full_name) {
            return known.map(|(i, td)| (i, &self.list[i], td));
        }
        let found = self.scan_for_type(full_name);
        self.found_types.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(full_name.to_string(), found);
        found.map(|(i, td)| (i, &self.list[i], td))
    }

    /// [`Modules::find_type`] uncached: the first user module that defines the type, else
    /// the first module that does.
    fn scan_for_type(&self, full_name: &str) -> Option<(usize, u32)> {
        let mut fallback = None;
        for (i, m) in self.list.iter().enumerate() {
            if let Some(td) = find_type_def_nested(&m.metadata, full_name) {
                if m.is_user_code() {
                    return Some((i, td));
                }
                fallback.get_or_insert((i, td));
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
