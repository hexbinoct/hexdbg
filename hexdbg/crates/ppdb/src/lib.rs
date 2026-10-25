//! Portable PDB reader — the symbol side of the engine, with no COM in it.
//!
//! The format is ECMA-335 metadata plus six debug tables (`Document`,
//! `MethodDebugInformation`, `LocalScope`, `LocalVariable`, `LocalConstant`,
//! `StateMachineMethod`, spec: dotnet/runtime `docs/design/specs/PortablePdb-Metadata.md`).
//! netcoredbg reaches it by hosting the CLR to run `System.Reflection.Metadata`; that is an
//! enormous amount of machinery for a table lookup, and there is nothing to lean on in
//! Rust, so this reads the tables directly (`DESIGN.md` §6).
//!
//! Three queries the engine needs:
//!
//! * a **source line → (method, IL offset)** set, for `setBreakpoints`;
//! * an **(method, IL offset) → (document, line, column)**, for `stackTrace`;
//! * **local names by slot at an IL offset**, honouring scope ranges, for `scopes`.
//!
//! And a document's **embedded source** (`EmbeddedSource` custom debug information, Roslyn's
//! `EmbedAllSources`), inflated by [`inflate`], for a `source` request on a document that
//! is not on disk. And the module's **SourceLink** map ([`SourceLink`]), which says the URL
//! of a document that is neither on disk nor embedded.
//!
//! Plus the PE side in [`pe`]: the entry-point token for `stopAtEntry`, and the CodeView
//! GUID that says whether a `.pdb` beside an assembly is *its* PDB.

mod inflate;
pub mod pe;
mod reader;
mod sourcelink;
mod tables;

use std::fmt;
use std::path::{Path, PathBuf};

pub use sourcelink::SourceLink;
pub use tables::decode_text as decode_source;
pub use tables::{AsyncInfo, Await, Checksum, Document, HashAlgorithm, Import, Local, PortablePdb, SequencePoint};

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Malformed(&'static str),
    NotPortable,
    /// The PDB's id does not match the assembly's CodeView entry: a stale or foreign PDB.
    Mismatch { expected: [u8; 16], found: [u8; 16] },
    NoPdb(PathBuf),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Malformed(what) => write!(f, "malformed portable PDB: {what}"),
            Error::NotPortable => write!(f, "not a portable PDB (no BSJB signature)"),
            Error::Mismatch { expected, found } => write!(
                f,
                "PDB id {} does not match the assembly's {}",
                hex(found),
                hex(expected)
            ),
            Error::NoPdb(p) => write!(f, "no portable PDB found for {}", p.display()),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Where a source line maps to in IL: one entry per method that has a sequence point on
/// the resolved line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineLocation {
    /// `0x06xxxxxx` MethodDef token.
    pub method_token: u32,
    pub il_offset: u32,
    /// The line actually bound, which may be later than the one asked for.
    pub line: u32,
    pub document: usize,
}

/// Find the PDB for an assembly: beside it as `<name>.pdb`, then the path recorded in
/// the assembly's CodeView entry. The id is checked against the assembly, because a stale
/// PDB that parses is worse than none — it maps lines to the wrong IL and the debugger
/// stops in the wrong place while looking right.
pub fn find_for_assembly(assembly: &Path) -> Result<(PathBuf, PortablePdb)> {
    let image = std::fs::read(assembly)?;
    let pe = pe::PeFile::parse(&image)?;
    let codeview = pe.codeview();

    let mut candidates: Vec<PathBuf> = vec![assembly.with_extension("pdb")];
    if let Some(cv) = &codeview {
        let recorded = PathBuf::from(&cv.path);
        if recorded.is_absolute() && !candidates.contains(&recorded) {
            candidates.push(recorded);
        }
    }

    let mut last_err = None;
    for candidate in candidates {
        if !candidate.is_file() {
            continue;
        }
        let bytes = match std::fs::read(&candidate) {
            Ok(b) => b,
            Err(e) => {
                last_err = Some(Error::Io(e));
                continue;
            }
        };
        match PortablePdb::parse(bytes) {
            Ok(pdb) => {
                if let Some(cv) = &codeview {
                    if pdb.id()[..16] != cv.guid {
                        last_err = Some(Error::Mismatch { expected: cv.guid, found: pdb.id()[..16].try_into().unwrap() });
                        continue;
                    }
                }
                return Ok((candidate, pdb));
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| Error::NoPdb(assembly.to_path_buf())))
}

/// Compare two document paths the way a breakpoint request means them: separators folded,
/// case-insensitive on Windows (where the file system is), exact elsewhere.
pub fn same_document(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.replace('\\', "/");
    let (a, b) = (norm(a), norm(b));
    if cfg!(windows) {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

/// Which of `documents` a breakpoint request's `path` names.
///
/// The exact document first (`same_document`). Otherwise the rule netcoredbg applies
/// (`ModulesSources::ResolveRelativeSourceFileName`), so that a client's spelling binds
/// the same file under both: an absolute path that is no document is nobody's; a
/// relative spelling has its `.` and `..` folded (a `..` with nothing left to pop is
/// dropped, so `../Program.cs` is `Program.cs`), and then, among the documents with its
/// file name, a bare name takes the shortest path and a longer tail the shortest path
/// that ends with it at a directory boundary. Separators fold; case as `same_document`.
/// `wrong_folder/Program.cs` matches nothing, `Dir/folder/../Program.cs` matches
/// `.../Dir/Program.cs` and not `.../Dir/folder/Program.cs`. The one departure from
/// netcoredbg is the boundary: its tail compare would let `older/Program.cs` match
/// `folder/Program.cs`.
pub fn resolve_document(documents: &[&str], path: &str) -> Option<usize> {
    if let Some(i) = documents.iter().position(|d| same_document(d, path)) {
        return Some(i);
    }
    let spelled = path.replace('\\', "/");
    let bytes = spelled.as_bytes();
    let absolute = spelled.starts_with('/')
        || (bytes.len() > 2 && bytes[1] == b':' && bytes[2] == b'/');
    if absolute {
        return None;
    }
    let mut dirs: Vec<&str> = Vec::new();
    let mut parts = spelled.split('/').peekable();
    let mut file = "";
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            file = part;
            break;
        }
        match part {
            "" | "." => {}
            ".." => {
                dirs.pop();
            }
            dir => dirs.push(dir),
        }
    }
    if file.is_empty() {
        return None;
    }
    let same = |a: &str, b: &str| if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b };
    let tail = if dirs.is_empty() { file.to_string() } else { format!("{}/{}", dirs.join("/"), file) };
    let mut best: Option<(usize, usize)> = None;
    for (i, document) in documents.iter().enumerate() {
        let name = document.replace('\\', "/");
        let base = name.rsplit('/').next().unwrap_or(&name);
        if !same(base, file) {
            continue;
        }
        let fits = dirs.is_empty()
            || (name.len() > tail.len()
                && name.is_char_boundary(name.len() - tail.len())
                && same(&name[name.len() - tail.len()..], &tail)
                && name.as_bytes()[name.len() - tail.len() - 1] == b'/');
        if fits && best.map_or(true, |(_, len)| name.len() < len) {
            best = Some((i, name.len()));
        }
    }
    best.map(|(i, _)| i)
}
