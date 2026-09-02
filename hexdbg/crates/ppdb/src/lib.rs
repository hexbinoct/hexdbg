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
//! Plus the PE side in [`pe`]: the entry-point token for `stopAtEntry`, and the CodeView
//! GUID that says whether a `.pdb` beside an assembly is *its* PDB.

pub mod pe;
mod reader;
mod tables;

use std::fmt;
use std::path::{Path, PathBuf};

pub use tables::{AsyncInfo, Await, Document, Local, PortablePdb, SequencePoint};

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
