//! The metadata root, the `#~` table stream, and the six Portable PDB tables.

use std::collections::HashMap;

use crate::reader::Reader;
use crate::{Error, LineLocation, Result};

// Table numbers (ECMA-335 II.22 and the Portable PDB spec).
const T_MODULE: usize = 0x00;
const T_TYPEREF: usize = 0x01;
const T_TYPEDEF: usize = 0x02;
const T_FIELD: usize = 0x04;
const T_METHODDEF: usize = 0x06;
const T_PARAM: usize = 0x08;
const T_INTERFACEIMPL: usize = 0x09;
const T_MEMBERREF: usize = 0x0A;
const T_DECLSECURITY: usize = 0x0E;
const T_STANDALONESIG: usize = 0x11;
const T_EVENT: usize = 0x14;
const T_PROPERTY: usize = 0x17;
const T_MODULEREF: usize = 0x1A;
const T_TYPESPEC: usize = 0x1B;
const T_ASSEMBLY: usize = 0x20;
const T_ASSEMBLYREF: usize = 0x23;
const T_FILE: usize = 0x26;
const T_EXPORTEDTYPE: usize = 0x27;
const T_MANIFESTRESOURCE: usize = 0x28;
const T_GENERICPARAM: usize = 0x2A;
const T_METHODSPEC: usize = 0x2B;
const T_GENERICPARAMCONSTRAINT: usize = 0x2C;
const T_DOCUMENT: usize = 0x30;
const T_METHODDEBUGINFORMATION: usize = 0x31;
const T_LOCALSCOPE: usize = 0x32;
const T_LOCALVARIABLE: usize = 0x33;
const T_LOCALCONSTANT: usize = 0x34;
const T_IMPORTSCOPE: usize = 0x35;
const T_STATEMACHINEMETHOD: usize = 0x36;
const T_CUSTOMDEBUGINFORMATION: usize = 0x37;

const HAS_CUSTOM_DEBUG_INFORMATION: [usize; 27] = [
    T_METHODDEF, T_FIELD, T_TYPEREF, T_TYPEDEF, T_PARAM, T_INTERFACEIMPL, T_MEMBERREF, T_MODULE,
    T_DECLSECURITY, T_PROPERTY, T_EVENT, T_STANDALONESIG, T_MODULEREF, T_TYPESPEC, T_ASSEMBLY,
    T_ASSEMBLYREF, T_FILE, T_EXPORTEDTYPE, T_MANIFESTRESOURCE, T_GENERICPARAM,
    T_GENERICPARAMCONSTRAINT, T_METHODSPEC, T_DOCUMENT, T_LOCALSCOPE, T_LOCALVARIABLE,
    T_LOCALCONSTANT, T_IMPORTSCOPE,
];

/// `LocalVariableAttributes.DebuggerHidden`.
const LOCAL_DEBUGGER_HIDDEN: u16 = 1;
/// CustomDebugInformation kind `StateMachineHoistedLocalScopes`
/// (6DA9A61E-F8C7-4874-BE62-68BC5630DF71), as the #GUID heap stores it.
const KIND_HOISTED_LOCAL_SCOPES: [u8; 16] = [0x1e, 0xa6, 0xa9, 0x6d, 0xc7, 0xf8, 0x74, 0x48, 0xbe, 0x62, 0x68, 0xbc, 0x56, 0x30, 0xdf, 0x71];
/// CustomDebugInformation kind `AsyncMethodSteppingInformationBlob`
/// (54FD2AC5-E925-401A-9C2A-F94F171072F8), as the #GUID heap stores it.
const KIND_ASYNC_METHOD_STEPPING: [u8; 16] = [0xc5, 0x2a, 0xfd, 0x54, 0x25, 0xe9, 0x1a, 0x40, 0x9c, 0x2a, 0xf9, 0x4f, 0x17, 0x10, 0x72, 0xf8];
/// CustomDebugInformation kind `EmbeddedSource`
/// (0E8A571B-6926-466E-B4AD-8AB04611F5FE), as the #GUID heap stores it.
const KIND_EMBEDDED_SOURCE: [u8; 16] = [0x1b, 0x57, 0x8a, 0x0e, 0x26, 0x69, 0x6e, 0x46, 0xb4, 0xad, 0x8a, 0xb0, 0x46, 0x11, 0xf5, 0xfe];
/// CustomDebugInformation kind `SourceLink`
/// (CC110556-A091-4D38-9FEC-25AB9A351A6A), as the #GUID heap stores it.
const KIND_SOURCE_LINK: [u8; 16] = [0x56, 0x05, 0x11, 0xcc, 0x91, 0xa0, 0x38, 0x4d, 0x9f, 0xec, 0x25, 0xab, 0x9a, 0x35, 0x1a, 0x6a];
/// `Document`'s tag in the `HasCustomDebugInformation` coded index.
const TAG_DOCUMENT: u32 = 22;
/// `Module`'s tag in the `HasCustomDebugInformation` coded index.
const TAG_MODULE: u32 = 7;
/// The line number that marks a hidden sequence point in the wire format.
const HIDDEN_LINE: u32 = 0xFEEFEE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub name: String,
    pub language: [u8; 16],
    /// The checksum of the file as it was compiled, when the PDB records one in an
    /// algorithm this reader names: what a downloaded copy is checked against.
    pub checksum: Option<Checksum>,
}

/// A document's checksum: the bytes of the file the compiler read, hashed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checksum {
    pub algorithm: HashAlgorithm,
    pub hash: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashAlgorithm {
    /// ff1816ec-aa5e-4d10-87f7-6f4963833460
    Sha1,
    /// 8829d00f-11b8-4213-878b-770e8597ac16
    Sha256,
}

const HASH_SHA1: [u8; 16] = [0xec, 0x16, 0x18, 0xff, 0x5e, 0xaa, 0x10, 0x4d, 0x87, 0xf7, 0x6f, 0x49, 0x63, 0x83, 0x34, 0x60];
const HASH_SHA256: [u8; 16] = [0x0f, 0xd0, 0x29, 0x88, 0xb8, 0x11, 0x13, 0x42, 0x87, 0x8b, 0x77, 0x0e, 0x85, 0x97, 0xac, 0x16];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequencePoint {
    pub il_offset: u32,
    pub document: usize,
    pub start_line: u32,
    pub start_column: u16,
    pub end_line: u32,
    pub end_column: u16,
    pub hidden: bool,
}

/// One `await` of an async method's `MoveNext`, as its IL offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Await {
    /// Where the state machine gives up the thread: the task was not complete, the state
    /// is saved, and `AwaitUnsafeOnCompleted` is about to be called before `MoveNext`
    /// returns. Execution passes here only when the await really suspends.
    pub yield_offset: u32,
    /// Where the continuation re-enters after the dispatch on `<>1__state`: the awaiter is
    /// restored and `GetResult` follows. Never reached when the await completed
    /// synchronously, which jumps past it.
    pub resume_offset: u32,
}

/// The async-method stepping information Roslyn records for a state machine's `MoveNext`
/// (`AsyncMethodSteppingInformationBlob`): what a debugger needs to step over an await
/// without evaluating anything in the debuggee. netcoredbg reads the same blob
/// (`SymbolReader.GetAsyncMethodSteppingInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsyncInfo {
    /// The IL offset of the catch handler that routes an exception to `SetException`,
    /// when the compiler recorded one.
    pub catch_handler: Option<u32>,
    /// Every await, in IL order.
    pub awaits: Vec<Await>,
}

impl AsyncInfo {
    /// The await a step from `il_offset` would suspend at, if it suspends: the first whose
    /// yield is at or past the offset, unless the offset is already inside an await's
    /// suspend-and-resume plumbing, where there is nothing to plant (the same rule as
    /// netcoredbg's `FindNextAwaitInfo`).
    pub fn next_await(&self, il_offset: u32) -> Option<&Await> {
        for a in &self.awaits {
            if il_offset <= a.yield_offset {
                return Some(a);
            }
            if il_offset < a.resume_offset {
                return None;
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    /// IL local slot.
    pub slot: u16,
    pub name: String,
    pub hidden: bool,
    pub scope_start: u32,
    pub scope_end: u32,
}

#[derive(Debug, Clone)]
struct LocalScope {
    method: u32,
    /// ImportScope row, 1-based; 0 for none.
    import_scope: u32,
    first_variable: u32,
    start: u32,
    length: u32,
}

/// One entry of an ImportScope's `Imports` blob (Portable PDB spec, "Imports Blob"): what a
/// `using` directive, an `extern alias` or an alias declaration in scope brings in. Kept
/// whole, kind by kind, so a reader can tell "not imported" from "imported in a shape
/// nobody reads yet".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Import {
    /// `using System;` (kind 1).
    Namespace(String),
    /// `using System;` resolved against an extern alias's assembly (kind 2): the AssemblyRef
    /// row, then the namespace.
    AssemblyNamespace { assembly: u32, namespace: String },
    /// `using static System.Math;` (kind 3): a TypeDefOrRefOrSpec coded index into the
    /// assembly's own metadata tables, still encoded.
    Type(u32),
    /// `using X = System.Text;` (kind 7), and with an extern alias's assembly (kind 8).
    AliasNamespace { alias: String, assembly: Option<u32>, namespace: String },
    /// `using SB = System.Text.StringBuilder;` (kind 9): the target still coded.
    AliasType { alias: String, target: u32 },
    /// Kinds 4, 5 and 6: an XML namespace (VB) and the two extern-alias declarations. Kept
    /// by kind so the blob stays aligned; nothing here resolves a C# name through them.
    Other(u32),
}

#[derive(Debug, Clone)]
struct ImportScope {
    /// ImportScope row, 1-based; 0 for the root.
    parent: u32,
    imports: Vec<Import>,
}

#[derive(Debug, Clone)]
struct LocalVariable {
    attributes: u16,
    slot: u16,
    name: String,
}

pub struct PortablePdb {
    id: [u8; 20],
    entry_point: u32,
    documents: Vec<Document>,
    /// Indexed by MethodDef row - 1.
    sequence_points: Vec<Vec<SequencePoint>>,
    scopes: Vec<LocalScope>,
    variables: Vec<LocalVariable>,
    import_scopes: Vec<ImportScope>,
    /// MoveNext MethodDef row → kickoff MethodDef row.
    state_machines: HashMap<u32, u32>,
    /// MoveNext MethodDef row -> `(start, length)` per hoisted local field, in slot order.
    hoisted_scopes: HashMap<u32, Vec<(u32, u32)>>,
    /// MoveNext MethodDef row -> its awaits.
    async_info: HashMap<u32, AsyncInfo>,
    /// Document index -> its `EmbeddedSource` blob, as stored (the format int32 first).
    /// Inflated only when asked for ([`PortablePdb::embedded_source`]).
    embedded: HashMap<usize, Vec<u8>>,
    /// The module's `SourceLink` blob (UTF-8 JSON), as stored. Parsed only when asked for
    /// ([`PortablePdb::source_link`]).
    source_link: Option<Vec<u8>>,
}

struct Heaps<'a> {
    strings: &'a [u8],
    blob: &'a [u8],
    guid: &'a [u8],
}

impl<'a> Heaps<'a> {
    fn string(&self, offset: u32) -> Result<String> {
        let start = offset as usize;
        if start > self.strings.len() {
            return Err(Error::Malformed("string offset past #Strings"));
        }
        let end = self.strings[start..].iter().position(|&b| b == 0).map_or(self.strings.len(), |p| start + p);
        Ok(String::from_utf8_lossy(&self.strings[start..end]).into_owned())
    }

    fn blob(&self, offset: u32) -> Result<&'a [u8]> {
        if offset == 0 {
            return Ok(&[]);
        }
        let mut r = Reader::at(self.blob, offset as usize)?;
        let len = r.compressed_u32()? as usize;
        r.bytes(len)
    }

    fn guid(&self, index: u32) -> Result<[u8; 16]> {
        if index == 0 {
            return Ok([0; 16]);
        }
        let start = (index as usize - 1) * 16;
        if start + 16 > self.guid.len() {
            return Err(Error::Malformed("GUID index past #GUID"));
        }
        Ok(self.guid[start..start + 16].try_into().unwrap())
    }
}

impl PortablePdb {
    pub fn parse(bytes: Vec<u8>) -> Result<Self> {
        let data = &bytes[..];
        let mut r = Reader::new(data);
        if r.u32()? != 0x424A_5342 {
            return Err(Error::NotPortable);
        }
        let _major = r.u16()?;
        let _minor = r.u16()?;
        let _reserved = r.u32()?;
        let version_len = r.u32()? as usize;
        r.bytes(version_len)?;
        r.align(4);
        let _flags = r.u16()?;
        let stream_count = r.u16()? as usize;

        let mut streams: HashMap<String, &[u8]> = HashMap::new();
        for _ in 0..stream_count {
            let offset = r.u32()? as usize;
            let size = r.u32()? as usize;
            let name_start = r.pos;
            let name_end = data[name_start..].iter().position(|&b| b == 0).ok_or(Error::Malformed("stream name"))? + name_start;
            let name = String::from_utf8_lossy(&data[name_start..name_end]).into_owned();
            r.pos = name_end + 1;
            r.align(4);
            if offset + size > data.len() {
                return Err(Error::Malformed("stream past end of file"));
            }
            streams.insert(name, &data[offset..offset + size]);
        }

        let pdb_stream = streams.get("#Pdb").ok_or(Error::NotPortable)?;
        let tables_stream = streams.get("#~").ok_or(Error::Malformed("no #~ stream"))?;
        let heaps = Heaps {
            strings: streams.get("#Strings").copied().unwrap_or(&[]),
            blob: streams.get("#Blob").copied().unwrap_or(&[]),
            guid: streams.get("#GUID").copied().unwrap_or(&[]),
        };

        // ---- #Pdb: id, entry point, and the row counts of the type-system tables this
        // PDB refers to, which size the columns that index them.
        let mut p = Reader::new(pdb_stream);
        let id: [u8; 20] = p.bytes(20)?.try_into().unwrap();
        let entry_point = p.u32()?;
        let referenced = p.u64()?;
        let mut rows = [0u32; 64];
        for (t, row) in rows.iter_mut().enumerate() {
            if referenced & (1u64 << t) != 0 {
                *row = p.u32()?;
            }
        }

        // ---- #~ header
        let mut t = Reader::new(tables_stream);
        let _reserved = t.u32()?;
        let _major = t.u8()?;
        let _minor = t.u8()?;
        let heap_sizes = t.u8()?;
        let _reserved = t.u8()?;
        let valid = t.u64()?;
        let _sorted = t.u64()?;
        for (i, row) in rows.iter_mut().enumerate() {
            if valid & (1u64 << i) != 0 {
                *row = t.u32()?;
            }
        }
        for i in 0..T_DOCUMENT {
            if valid & (1u64 << i) != 0 {
                // A standalone portable PDB carries only the debug tables; anything else
                // here is not a PDB we understand, and guessing widths would misread it.
                return Err(Error::Malformed("type-system table present in a portable PDB"));
            }
        }
        let wide_strings = heap_sizes & 1 != 0;
        let wide_guid = heap_sizes & 2 != 0;
        let wide_blob = heap_sizes & 4 != 0;
        let wide_index = |table: usize| rows[table] >= 0x1_0000;
        let wide_coded = {
            let bits = 5;
            HAS_CUSTOM_DEBUG_INFORMATION.iter().any(|&tbl| rows[tbl] >= 1 << (16 - bits))
        };

        // ---- Document
        let mut documents = Vec::with_capacity(rows[T_DOCUMENT] as usize);
        for _ in 0..rows[T_DOCUMENT] {
            let name = t.index(wide_blob)?;
            let hash_algorithm = t.index(wide_guid)?;
            let hash = t.index(wide_blob)?;
            let language = t.index(wide_guid)?;
            let algorithm = match heaps.guid(hash_algorithm)? {
                HASH_SHA1 => Some(HashAlgorithm::Sha1),
                HASH_SHA256 => Some(HashAlgorithm::Sha256),
                _ => None,
            };
            let hash = heaps.blob(hash)?;
            documents.push(Document {
                name: document_name(&heaps, name)?,
                language: heaps.guid(language)?,
                checksum: algorithm.filter(|_| !hash.is_empty()).map(|algorithm| Checksum { algorithm, hash: hash.to_vec() }),
            });
        }

        // ---- MethodDebugInformation: one row per MethodDef, in MethodDef order.
        let mut sequence_points = Vec::with_capacity(rows[T_METHODDEBUGINFORMATION] as usize);
        for _ in 0..rows[T_METHODDEBUGINFORMATION] {
            let document = t.index(wide_index(T_DOCUMENT))?;
            let blob = t.index(wide_blob)?;
            let points = if blob == 0 {
                Vec::new()
            } else {
                decode_sequence_points(heaps.blob(blob)?, document)?
            };
            sequence_points.push(points);
        }

        // ---- LocalScope
        let mut scopes = Vec::with_capacity(rows[T_LOCALSCOPE] as usize);
        for _ in 0..rows[T_LOCALSCOPE] {
            let method = t.index(wide_index(T_METHODDEF))?;
            let import_scope = t.index(wide_index(T_IMPORTSCOPE))?;
            let first_variable = t.index(wide_index(T_LOCALVARIABLE))?;
            let _first_constant = t.index(wide_index(T_LOCALCONSTANT))?;
            let start = t.u32()?;
            let length = t.u32()?;
            scopes.push(LocalScope { method, import_scope, first_variable, start, length });
        }

        // ---- LocalVariable
        let mut variables = Vec::with_capacity(rows[T_LOCALVARIABLE] as usize);
        for _ in 0..rows[T_LOCALVARIABLE] {
            let attributes = t.u16()?;
            let slot = t.u16()?;
            let name = t.index(wide_strings)?;
            variables.push(LocalVariable { attributes, slot, name: heaps.string(name)? });
        }

        // ---- LocalConstant (skipped, sized)
        for _ in 0..rows[T_LOCALCONSTANT] {
            t.index(wide_strings)?;
            t.index(wide_blob)?;
        }
        // ---- ImportScope
        let mut import_scopes = Vec::with_capacity(rows[T_IMPORTSCOPE] as usize);
        for _ in 0..rows[T_IMPORTSCOPE] {
            let parent = t.index(wide_index(T_IMPORTSCOPE))?;
            let blob = t.index(wide_blob)?;
            let imports = decode_imports(heaps.blob(blob)?, &heaps)?;
            import_scopes.push(ImportScope { parent, imports });
        }
        // ---- StateMachineMethod
        let mut state_machines = HashMap::new();
        for _ in 0..rows[T_STATEMACHINEMETHOD] {
            let move_next = t.index(wide_index(T_METHODDEF))?;
            let kickoff = t.index(wide_index(T_METHODDEF))?;
            state_machines.insert(move_next, kickoff);
        }
        // ---- CustomDebugInformation: the two kinds a state machine's MoveNext carries
        // for a debugger, the hoisted-local scopes and the async stepping information.
        let mut hoisted_scopes: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
        let mut async_info: HashMap<u32, AsyncInfo> = HashMap::new();
        let mut embedded: HashMap<usize, Vec<u8>> = HashMap::new();
        let mut source_link = None;
        for _ in 0..rows[T_CUSTOMDEBUGINFORMATION] {
            let parent = t.index(wide_coded)?;
            let kind = t.index(wide_guid)?;
            let value = t.index(wide_blob)?;
            // HasCustomDebugInformation: 5 tag bits, tag 0 is MethodDef. A document's
            // embedded source is the one kind read off another parent.
            if parent & 0x1F == TAG_DOCUMENT {
                let row = (parent >> 5) as usize;
                if row >= 1 && row <= documents.len() && heaps.guid(kind)? == KIND_EMBEDDED_SOURCE {
                    embedded.insert(row - 1, heaps.blob(value)?.to_vec());
                }
                continue;
            }
            // The SourceLink map hangs off the module row, the one row there is.
            if parent & 0x1F == TAG_MODULE {
                if heaps.guid(kind)? == KIND_SOURCE_LINK {
                    source_link = Some(heaps.blob(value)?.to_vec());
                }
                continue;
            }
            if parent & 0x1F != 0 {
                continue;
            }
            let kind = heaps.guid(kind)?;
            if kind == KIND_HOISTED_LOCAL_SCOPES {
                let blob = heaps.blob(value)?;
                let mut r = Reader::new(blob);
                let mut scopes = Vec::with_capacity(blob.len() / 8);
                while r.remaining() >= 8 {
                    scopes.push((r.u32()?, r.u32()?));
                }
                hoisted_scopes.insert(parent >> 5, scopes);
            } else if kind == KIND_ASYNC_METHOD_STEPPING {
                // Roslyn (`MetadataWriter.PortablePdb.cs`, `SerializeAsyncMethodSteppingInfo`):
                // the catch handler offset plus one (0 for none), then per await its yield
                // offset, resume offset and the resume method's row as a compressed integer
                // (the MoveNext itself).
                let blob = heaps.blob(value)?;
                let mut r = Reader::new(blob);
                let catch_handler = r.u32()?.checked_sub(1);
                let mut awaits = Vec::with_capacity(blob.len() / 9);
                while r.remaining() >= 9 {
                    let yield_offset = r.u32()?;
                    let resume_offset = r.u32()?;
                    r.compressed_u32()?;
                    awaits.push(Await { yield_offset, resume_offset });
                }
                async_info.insert(parent >> 5, AsyncInfo { catch_handler, awaits });
            }
        }

        Ok(Self {
            id,
            entry_point,
            documents,
            sequence_points,
            scopes,
            variables,
            import_scopes,
            state_machines,
            hoisted_scopes,
            async_info,
            embedded,
            source_link,
        })
    }

    /// The 20-byte PDB id: 16 bytes of GUID matching the assembly's CodeView entry, then
    /// a stamp.
    pub fn id(&self) -> &[u8; 20] {
        &self.id
    }

    /// Entry-point MethodDef token recorded in the PDB (0 if none).
    pub fn entry_point_token(&self) -> u32 {
        self.entry_point
    }

    pub fn documents(&self) -> &[Document] {
        &self.documents
    }

    /// Whether a document's text is embedded in the PDB.
    pub fn has_embedded_source(&self, document: usize) -> bool {
        self.embedded.contains_key(&document)
    }

    /// A document's embedded text, `None` when the PDB does not carry it.
    ///
    /// The blob is the `EmbeddedSource` format (the Portable PDB spec): an int32, then the
    /// file's bytes -- as they are when the int32 is 0, DEFLATE-compressed to that many bytes
    /// when it is positive. The bytes are the file as it was compiled, preamble included, so
    /// a UTF-8 or UTF-16 byte order mark picks the decoding and is dropped; with none the
    /// text is read as UTF-8, and a file in a legacy code page comes back with replacement
    /// characters where its bytes are not UTF-8, rather than refused.
    pub fn embedded_source(&self, document: usize) -> Option<Result<String>> {
        let blob = self.embedded.get(&document)?;
        Some(decode_embedded(blob))
    }

    /// The module's SourceLink map, `None` when the PDB carries none; an error when it
    /// carries one that is not valid ([`crate::SourceLink::parse`]).
    pub fn source_link(&self) -> Option<std::result::Result<crate::SourceLink, String>> {
        let blob = self.source_link.as_ref()?;
        // UTF-8, possibly with a byte order mark (Roslyn writes the file it was given).
        let text = String::from_utf8_lossy(blob);
        Some(crate::SourceLink::parse(text.trim_start_matches('\u{feff}')))
    }

    /// Index of the document `path` names, exactly or by netcoredbg's relative-spelling
    /// rule (see [`crate::resolve_document`]).
    pub fn find_document(&self, path: &str) -> Option<usize> {
        let names: Vec<&str> = self.documents.iter().map(|d| d.name.as_str()).collect();
        crate::resolve_document(&names, path)
    }

    /// Sequence points of a method by MethodDef token, in IL order.
    pub fn sequence_points(&self, method_token: u32) -> &[SequencePoint] {
        match rid(method_token) {
            Some(r) if r as usize <= self.sequence_points.len() => &self.sequence_points[r as usize - 1],
            _ => &[],
        }
    }

    /// The distinct lines of `document` in `first..=last` on which a visible sequence
    /// point starts, in order: the lines a breakpoint can be asked for in a range without
    /// resolving every line of the range.
    pub fn lines_with_code(&self, document: usize, first: u32, last: u32) -> Vec<u32> {
        let mut lines: Vec<u32> = self
            .sequence_points
            .iter()
            .flatten()
            .filter(|p| !p.hidden && p.document == document && (first..=last).contains(&p.start_line))
            .map(|p| p.start_line)
            .collect();
        lines.sort_unstable();
        lines.dedup();
        lines
    }

    /// The source location of `il_offset`: the last non-hidden sequence point at or
    /// before it, hidden points skipped. An offset inside compiler-generated code (a
    /// `using`'s finally, an await's resume plumbing, the epilogue of a state machine)
    /// is attributed to the visible statement before it, which is what a caller's return
    /// address usually is and what every .NET debugger shows for it. `None` only when the
    /// method has no visible point before the offset. Whether the offset itself is in
    /// hidden code is [`at_hidden`](Self::at_hidden), a stepper's question.
    pub fn location(&self, method_token: u32, il_offset: u32) -> Option<SequencePoint> {
        let points = self.sequence_points(method_token);
        let mut best: Option<SequencePoint> = None;
        for p in points {
            if p.il_offset > il_offset {
                break;
            }
            if !p.hidden {
                best = Some(*p);
            }
        }
        best
    }

    /// Whether the sequence point covering `il_offset` is a hidden one (compiler-generated
    /// code a source-level step passes through).
    pub fn at_hidden(&self, method_token: u32, il_offset: u32) -> bool {
        let mut covering: Option<&SequencePoint> = None;
        for p in self.sequence_points(method_token) {
            if p.il_offset > il_offset {
                break;
            }
            covering = Some(p);
        }
        covering.is_some_and(|p| p.hidden)
    }

    /// Where a breakpoint on `line` of `document` binds.
    ///
    /// The rule every .NET debugger follows: the nearest line at or after the requested
    /// one that carries a sequence point, and every method with a point on that line —
    /// a lambda and its enclosing method both bind when they share a line. Within a
    /// method the first point on the line (lowest IL) is the one to stop at.
    pub fn resolve_line(&self, document: usize, line: u32) -> Vec<LineLocation> {
        // netcoredbg's rule (`GetMethodTokensByLineNumber` in modules_sources.cpp and the
        // managed `ResolveBreakPoints`), so the two arms bind alike: ONE method per line,
        // not every method with code on it. Before this a line shared by a statement and
        // the lambda or local function starting on it bound in both and stopped twice,
        // and a blank line inside a lambda bound to the enclosing call instead of the
        // lambda's next statement (`nc-srcbreakpointresolve`, 41 stops against 33).
        //
        // Each method with visible points in the document has a range, its first to its
        // last point. The method that takes the line is the innermost whose range holds
        // it strictly inside; failing that, one starting on it (the outermost of those);
        // failing that, the first one starting below it, so a line above all code moves
        // down. Inside that method the point is the one ending soonest at or after the
        // line: the statement starting there, else the statement whose span covers it
        // (the third line of a three-line call binds to the call), else the next one.
        // A nested method starting on the line or first below it competes: its first
        // point wins when it ends before the enclosing method's point does, unless its
        // whole body lies inside that point, which is a lambda passed as an argument,
        // where the call is what the user meant. A span that appears in several methods,
        // a field initialiser compiled into every constructor, binds in all of them.
        #[derive(Clone, Copy)]
        struct Range {
            method: usize,
            start: (u32, u16),
            end: (u32, u16),
        }
        let visible = |p: &SequencePoint| !p.hidden && p.document == document;
        let mut ranges: Vec<Range> = Vec::new();
        for (i, points) in self.sequence_points.iter().enumerate() {
            let mut range: Option<Range> = None;
            for p in points.iter().filter(|p| visible(p)) {
                let (s, e) = ((p.start_line, p.start_column), (p.end_line, p.end_column));
                let r = range.get_or_insert(Range { method: i, start: s, end: e });
                r.start = r.start.min(s);
                r.end = r.end.max(e);
            }
            if let Some(r) = range {
                ranges.push(r);
            }
        }
        let within = |inner: &Range, outer: &Range| {
            inner.start >= outer.start && inner.end <= outer.end && (inner.start, inner.end) != (outer.start, outer.end)
        };

        let mut holder: Option<Range> = None;
        for r in ranges.iter().filter(|r| r.start.0 < line && line <= r.end.0) {
            if holder.is_none_or(|h| within(r, &h)) {
                holder = Some(*r);
            }
        }
        let mut nested: Option<Range> = None;
        let result = match holder {
            Some(outer) => {
                for r in ranges.iter().filter(|r| within(r, &outer) && r.start.0 >= line) {
                    if nested.is_none_or(|n| r.start < n.start) {
                        nested = Some(*r);
                    }
                }
                outer
            }
            None => {
                let mut starting: Option<Range> = None;
                for r in ranges.iter().filter(|r| r.start.0 == line) {
                    if starting.is_none_or(|s| within(&s, r)) {
                        starting = Some(*r);
                    }
                }
                let below = || {
                    let mut best: Option<Range> = None;
                    for r in ranges.iter().filter(|r| r.start.0 > line) {
                        if best.is_none_or(|b| r.start < b.start) {
                            best = Some(*r);
                        }
                    }
                    best
                };
                match starting.or_else(below) {
                    Some(r) => r,
                    None => return Vec::new(),
                }
            }
        };

        let candidates = |method: usize| self.sequence_points[method].iter().filter(|p| visible(p) && p.end_line >= line);
        // The point ending soonest is the statement on the line -- unless it starts *below*
        // the line, which with a statement starting on (or spanning) the line means it is
        // nested inside that statement: a switch expression's arm ends long before the
        // `var r = x switch { ... };` holding it, and binding the arm meant a breakpoint on
        // the statement's own line stopped only if that arm was taken (netcoredbg's rule,
        // which this one was, has the same hole). The statement is what the line names:
        // the outermost point starting on the line, else the innermost spanning it.
        let first_point = |method: usize| {
            let soonest = candidates(method).min_by_key(|p| (p.end_line, p.end_column)).copied()?;
            if soonest.start_line <= line {
                return Some(soonest);
            }
            let spanning = || candidates(method).filter(|p| p.start_line <= line);
            let starting = spanning().filter(|p| p.start_line == line).min_by_key(|p| (p.start_column, p.il_offset));
            starting.or_else(|| spanning().min_by_key(|p| (p.end_line, p.end_column))).copied().or(Some(soonest))
        };
        let last_point = |method: usize| candidates(method).max_by_key(|p| (p.end_line, p.end_column)).copied();
        let Some(current) = first_point(result.method) else { return Vec::new() };
        let mut chosen = current;
        if let Some(n) = nested {
            if let (Some(start), Some(end)) = (first_point(n.method), last_point(n.method)) {
                let inside = (start.start_line, start.start_column) > (current.start_line, current.start_column)
                    && (end.end_line, end.end_column) < (current.end_line, current.end_column);
                if !inside && (current.end_line, current.end_column) > (start.end_line, start.end_column) {
                    chosen = start;
                }
            }
        }

        let span = (chosen.start_line, chosen.start_column, chosen.end_line, chosen.end_column);
        let mut out = Vec::new();
        for (i, points) in self.sequence_points.iter().enumerate() {
            let same_span = |p: &&SequencePoint| visible(p) && (p.start_line, p.start_column, p.end_line, p.end_column) == span;
            // The lowest IL offset of that span: a loop condition can carry it twice.
            if let Some(p) = points.iter().filter(same_span).min_by_key(|p| p.il_offset) {
                out.push(LineLocation {
                    method_token: 0x0600_0000 | (i as u32 + 1),
                    il_offset: p.il_offset,
                    line: p.start_line,
                    document,
                });
            }
        }
        out
    }

    /// The statements of `line` of `document`, by method: where execution could be moved to
    /// on that line (DAP `gotoTargets`). Unlike [`resolve_line`](Self::resolve_line), which
    /// picks one point of one method for a breakpoint, this keeps every visible point that
    /// starts on the line -- a `for` header is three -- in every method with one, since the
    /// method that matters is the one a thread is stopped in, which the caller knows and
    /// this does not. A method with no point starting on the line answers the points whose
    /// span covers it instead (the third line of a three-line call is that call). Nothing
    /// moves down: a line without code has no statement to move to. One entry per span (a
    /// span carried twice keeps its lowest offset, as `resolve_line` does), in method order,
    /// then source order.
    /// Where a breakpoint at `line`:`column` binds (DAP's inline breakpoint, VS Code's Shift+F9):
    /// the statement starting exactly there, in whichever method holds it -- a lambda's body,
    /// a `for` header's condition -- else the innermost statement whose span covers the
    /// position; every method carrying that span (a field initialiser compiled into each
    /// constructor). Empty when nothing on the line is there: the caller falls back to the
    /// line's rule (`resolve_line`). Columns 1-based, as the PDB has them.
    pub fn resolve_column(&self, document: usize, line: u32, column: u32) -> Vec<(u32, SequencePoint)> {
        let on_line = self.statements_on_line(document, line);
        let span = |p: &SequencePoint| (p.start_line, p.start_column, p.end_line, p.end_column);
        let at = (line, column as u16);
        let chosen = on_line
            .iter()
            .find(|(_, p)| p.start_line == line && u32::from(p.start_column) == column)
            .or_else(|| {
                on_line
                    .iter()
                    .filter(|(_, p)| (p.start_line, p.start_column) <= at && at <= (p.end_line, p.end_column))
                    .min_by_key(|(_, p)| (p.end_line - p.start_line, i64::from(p.end_column) - i64::from(p.start_column)))
            })
            .map(|(_, p)| span(p));
        match chosen {
            Some(s) => on_line.into_iter().filter(|(_, p)| span(p) == s).collect(),
            None => Vec::new(),
        }
    }

    pub fn statements_on_line(&self, document: usize, line: u32) -> Vec<(u32, SequencePoint)> {
        let mut out = Vec::new();
        for (i, points) in self.sequence_points.iter().enumerate() {
            let visible = |p: &&SequencePoint| !p.hidden && p.document == document;
            let starting: Vec<&SequencePoint> = points.iter().filter(visible).filter(|p| p.start_line == line).collect();
            let chosen = if starting.is_empty() {
                points.iter().filter(visible).filter(|p| p.start_line < line && line <= p.end_line).collect()
            } else {
                starting
            };
            let mut mine: Vec<SequencePoint> = Vec::new();
            for p in chosen {
                let same_span = |q: &SequencePoint| (q.start_line, q.start_column, q.end_line, q.end_column) == (p.start_line, p.start_column, p.end_line, p.end_column);
                match mine.iter_mut().find(|q| same_span(q)) {
                    Some(q) if p.il_offset < q.il_offset => *q = *p,
                    Some(_) => {}
                    None => mine.push(*p),
                }
            }
            mine.sort_by_key(|p| (p.start_line, p.start_column, p.il_offset));
            out.extend(mine.into_iter().map(|p| (0x0600_0000 | (i as u32 + 1), p)));
        }
        out
    }

    /// The locals in scope at `il_offset` of a method, in scope order (outermost first).
    /// Compiler-generated locals are included with `hidden: true` so the caller decides.
    pub fn locals_at(&self, method_token: u32, il_offset: u32) -> Vec<Local> {
        let Some(method_rid) = rid(method_token) else { return Vec::new() };
        let mut out = Vec::new();
        for (i, scope) in self.scopes.iter().enumerate() {
            if scope.method != method_rid {
                continue;
            }
            let end = scope.start.saturating_add(scope.length);
            if il_offset < scope.start || il_offset >= end {
                continue;
            }
            let first = scope.first_variable as usize;
            let last = self.scopes.get(i + 1).map_or(self.variables.len() + 1, |s| s.first_variable as usize);
            for v in &self.variables[first.saturating_sub(1)..last.saturating_sub(1).min(self.variables.len())] {
                out.push(Local {
                    slot: v.slot,
                    name: v.name.clone(),
                    hidden: v.attributes & LOCAL_DEBUGGER_HIDDEN != 0,
                    scope_start: scope.start,
                    scope_end: end,
                });
            }
        }
        out
    }

    /// The imports in force in a method, innermost first: the import scope its root local
    /// scope names, then each parent in turn. One slice per scope, because C# looks a name
    /// up scope by scope and an ambiguity is only an error *within* one -- a `using` in a
    /// namespace declaration hides nothing in the file's, it is simply asked first. Empty
    /// for a method that has neither a local scope nor a sequence point.
    ///
    /// **Roslyn gives some methods no import scope** -- no local scope at all, or one whose
    /// ImportScope column is nil -- and one of them has a sequence point a debugger can stop
    /// on: measured on `corpus/Linq`, a member at line 138 (a nil column), one of eight. Its `using` directives are its file's, so it borrows the import scope of
    /// another method whose code is in the same document. A `using` inside a namespace
    /// *declaration* could make two methods of one file differ; no corpus file has one.
    pub fn imports(&self, method_token: u32) -> Vec<&[Import]> {
        let Some(method_rid) = rid(method_token) else { return Vec::new() };
        let own = self.scopes.iter().find(|s| s.method == method_rid).map_or(0, |s| s.import_scope);
        let root = match own {
            own if own != 0 => own,
            _ => {
                let Some(document) = self.sequence_points(method_token).first().map(|p| p.document) else {
                    return Vec::new();
                };
                let same_file = |s: &&LocalScope| {
                    s.import_scope != 0
                        && self
                            .sequence_points.get(s.method as usize - 1)
                            .and_then(|points| points.first())
                            .is_some_and(|p| p.document == document)
                };
                match self.scopes.iter().find(same_file) {
                    Some(scope) => scope.import_scope,
                    None => return Vec::new(),
                }
            }
        };
        let mut out = Vec::new();
        let mut at = root;
        // A malformed parent chain could loop; a scope chain is never longer than the table.
        while at != 0 && out.len() < self.import_scopes.len() {
            let Some(scope) = self.import_scopes.get(at as usize - 1) else { break };
            out.push(scope.imports.as_slice());
            at = scope.parent;
        }
        out
    }

    /// For a state machine's `MoveNext`, whether hoisted local `slot` (the `N` in a field
    /// named `<name>5__N`, 1-based) is in scope at `il_offset`. A slot with no recorded
    /// scope, or an empty one, is treated as always in scope.
    pub fn hoisted_local_in_scope(&self, move_next_token: u32, slot: u32, il_offset: u32) -> bool {
        let Some(r) = rid(move_next_token) else { return true };
        let Some(scopes) = self.hoisted_scopes.get(&r) else { return true };
        match slot.checked_sub(1).and_then(|i| scopes.get(i as usize)) {
            Some(&(start, length)) if length > 0 => il_offset >= start && il_offset < start.saturating_add(length),
            _ => true,
        }
    }

    /// Whether the PDB recorded hoisted-local scopes for this method at all.
    pub fn has_hoisted_scopes(&self, move_next_token: u32) -> bool {
        rid(move_next_token).is_some_and(|r| self.hoisted_scopes.contains_key(&r))
    }

    /// The async stepping information of a `MoveNext` with at least one await; `None` for
    /// any other method, an await-free async method included.
    pub fn async_info(&self, move_next_token: u32) -> Option<&AsyncInfo> {
        self.async_info.get(&rid(move_next_token)?).filter(|a| !a.awaits.is_empty())
    }

    /// The IL offset of the method's last visible sequence point: the `}` of an async
    /// method, past which only the state machine's completion remains.
    pub fn last_user_offset(&self, method_token: u32) -> Option<u32> {
        self.sequence_points(method_token).iter().filter(|p| !p.hidden).map(|p| p.il_offset).max()
    }

    /// For an async/iterator `MoveNext`, the user method it was generated from.
    pub fn kickoff_method(&self, move_next_token: u32) -> Option<u32> {
        let r = rid(move_next_token)?;
        self.state_machines.get(&r).map(|k| 0x0600_0000 | k)
    }

    /// True if the method has at least one non-hidden sequence point — the "has user
    /// code" test just-my-code wants.
    pub fn has_user_code(&self, method_token: u32) -> bool {
        self.sequence_points(method_token).iter().any(|p| !p.hidden)
    }
}

fn rid(method_token: u32) -> Option<u32> {
    if method_token >> 24 != 0x06 {
        return None;
    }
    let r = method_token & 0x00FF_FFFF;
    if r == 0 {
        None
    } else {
        Some(r)
    }
}

/// Document names are stored as a separator byte followed by blob indexes of the path
/// parts, so `/Users/ab/x.cs` costs one copy of `Users` across every file under it.
fn document_name(heaps: &Heaps, blob: u32) -> Result<String> {
    let bytes = heaps.blob(blob)?;
    let mut r = Reader::new(bytes);
    let sep = r.u8()?;
    let sep = if sep == 0 { String::new() } else { (sep as char).to_string() };
    let mut parts = Vec::new();
    while !r.is_empty() {
        let part = r.compressed_u32()?;
        let text = if part == 0 { String::new() } else { String::from_utf8_lossy(heaps.blob(part)?).into_owned() };
        parts.push(text);
    }
    Ok(parts.join(&sep))
}

/// Decode a `MethodDebugInformation.SequencePoints` blob.
/// An ImportScope's `Imports` blob: a sequence of (kind, operands), every name a #Blob index
/// whose blob is UTF-8 without a terminator, every assembly an AssemblyRef row id, every
/// type a TypeDefOrRefOrSpecEncoded value -- all compressed unsigned integers.
fn decode_imports(blob: &[u8], heaps: &Heaps<'_>) -> Result<Vec<Import>> {
    let mut r = Reader::new(blob);
    let mut out = Vec::new();
    let name = |r: &mut Reader<'_>| -> Result<String> {
        let index = r.compressed_u32()?;
        Ok(String::from_utf8_lossy(heaps.blob(index)?).into_owned())
    };
    while !r.is_empty() {
        let kind = r.compressed_u32()?;
        out.push(match kind {
            1 => Import::Namespace(name(&mut r)?),
            2 => {
                let assembly = r.compressed_u32()?;
                Import::AssemblyNamespace { assembly, namespace: name(&mut r)? }
            }
            3 => Import::Type(r.compressed_u32()?),
            4 => {
                name(&mut r)?;
                name(&mut r)?;
                Import::Other(kind)
            }
            5 => {
                name(&mut r)?;
                Import::Other(kind)
            }
            6 => {
                name(&mut r)?;
                r.compressed_u32()?;
                Import::Other(kind)
            }
            7 => {
                let alias = name(&mut r)?;
                Import::AliasNamespace { alias, assembly: None, namespace: name(&mut r)? }
            }
            8 => {
                let alias = name(&mut r)?;
                let assembly = Some(r.compressed_u32()?);
                Import::AliasNamespace { alias, assembly, namespace: name(&mut r)? }
            }
            9 => {
                let alias = name(&mut r)?;
                Import::AliasType { alias, target: r.compressed_u32()? }
            }
            _ => return Err(Error::Malformed("unknown import kind in an ImportScope blob")),
        });
    }
    Ok(out)
}

fn decode_sequence_points(blob: &[u8], document: u32) -> Result<Vec<SequencePoint>> {
    let mut r = Reader::new(blob);
    let _local_signature = r.compressed_u32()?;
    let mut document = if document == 0 { r.compressed_u32()? } else { document };
    let mut out = Vec::new();
    let mut il: u32 = 0;
    let mut start_line: u32 = 0;
    let mut start_column: i32 = 0;
    let mut first = true;
    let mut first_non_hidden = true;
    while !r.is_empty() {
        let delta_il = r.compressed_u32()?;
        if !first && delta_il == 0 {
            // document-record
            document = r.compressed_u32()?;
            continue;
        }
        il = if first { delta_il } else { il.wrapping_add(delta_il) };
        first = false;

        let delta_lines = r.compressed_u32()?;
        let delta_columns = if delta_lines == 0 { r.compressed_u32()? as i32 } else { r.compressed_i32()? };
        if delta_lines == 0 && delta_columns == 0 {
            out.push(SequencePoint {
                il_offset: il,
                document: document as usize - 1,
                start_line: HIDDEN_LINE,
                start_column: 0,
                end_line: HIDDEN_LINE,
                end_column: 0,
                hidden: true,
            });
            continue;
        }
        if first_non_hidden {
            start_line = r.compressed_u32()?;
            start_column = r.compressed_u32()? as i32;
            first_non_hidden = false;
        } else {
            start_line = (start_line as i64 + r.compressed_i32()? as i64) as u32;
            start_column += r.compressed_i32()?;
        }
        let end_line = start_line + delta_lines;
        let end_column = start_column + delta_columns;
        out.push(SequencePoint {
            il_offset: il,
            document: document.checked_sub(1).ok_or(Error::Malformed("document index 0"))? as usize,
            start_line,
            start_column: start_column.clamp(0, u16::MAX as i32) as u16,
            end_line,
            end_column: end_column.clamp(0, u16::MAX as i32) as u16,
            hidden: false,
        });
    }
    Ok(out)
}

fn decode_embedded(blob: &[u8]) -> Result<String> {
    let mut r = Reader::new(blob);
    let format = r.u32()? as i32;
    let rest = &blob[4..];
    let bytes = match format {
        0 => rest.to_vec(),
        n if n > 0 => crate::inflate::inflate(rest, n as usize)?,
        _ => return Err(Error::Malformed("embedded source with a negative format")),
    };
    Ok(decode_text(&bytes))
}

/// A source file's bytes as text: a UTF-8 or UTF-16 byte order mark picks the decoding and
/// is dropped; with none the bytes are read as UTF-8, lossily. The rule for an embedded
/// source and for one downloaded through SourceLink alike.
pub fn decode_text(bytes: &[u8]) -> String {
    let utf16 = |body: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = body.chunks_exact(2).map(|c| unit([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

#[cfg(test)]
mod embedded_tests {
    use super::{decode_embedded, decode_text};

    #[test]
    fn uncompressed_and_compressed_blobs() {
        let mut plain = 0u32.to_le_bytes().to_vec();
        plain.extend_from_slice(b"\xEF\xBB\xBFclass A {}");
        assert_eq!(decode_embedded(&plain).unwrap(), "class A {}");
        // A stored DEFLATE block of "hello", behind its uncompressed length.
        let mut packed = 5u32.to_le_bytes().to_vec();
        packed.extend_from_slice(&[0x01, 0x05, 0x00, 0xfa, 0xff, b'h', b'e', b'l', b'l', b'o']);
        assert_eq!(decode_embedded(&packed).unwrap(), "hello");
        assert!(decode_embedded(&(-1i32).to_le_bytes()).is_err());
    }

    #[test]
    fn a_byte_order_mark_picks_the_decoding() {
        assert_eq!(decode_text(&[0xFF, 0xFE, b'h', 0, b'i', 0]), "hi");
        assert_eq!(decode_text(&[0xFE, 0xFF, 0, b'h', 0, b'i']), "hi");
        assert_eq!(decode_text(b"plain"), "plain");
    }
}
