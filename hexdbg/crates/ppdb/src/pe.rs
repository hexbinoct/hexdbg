//! The little of a PE image a managed debugger needs to read from disk: the CLR header's
//! entry-point token, the CodeView debug entry (which PDB is *this* assembly's), and an
//! embedded portable PDB if there is one.

use crate::reader::Reader;
use crate::{Error, Result};

const DIR_DEBUG: usize = 6;
const DIR_COM_DESCRIPTOR: usize = 14;
const DEBUG_TYPE_CODEVIEW: u32 = 2;
const DEBUG_TYPE_EMBEDDED_PDB: u32 = 17;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeView {
    pub guid: [u8; 16],
    pub age: u32,
    pub path: String,
    /// The entry's minor version is `0x504D` ("PM"): the PDB is portable (the Portable PDB
    /// spec, "PE/COFF Debug Directory"), not a Windows PDB.
    pub portable: bool,
}

struct Section {
    virtual_address: u32,
    virtual_size: u32,
    raw_pointer: u32,
    raw_size: u32,
}

pub struct PeFile<'a> {
    data: &'a [u8],
    sections: Vec<Section>,
    data_directories: Vec<(u32, u32)>,
}

impl<'a> PeFile<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        if r.u16()? != 0x5A4D {
            return Err(Error::Malformed("not a PE image (no MZ)"));
        }
        let pe_offset = Reader::at(data, 0x3C)?.u32()? as usize;
        let mut r = Reader::at(data, pe_offset)?;
        if r.u32()? != 0x0000_4550 {
            return Err(Error::Malformed("not a PE image (no PE signature)"));
        }
        let _machine = r.u16()?;
        let section_count = r.u16()? as usize;
        let _timestamp = r.u32()?;
        let _symbols = r.u32()?;
        let _symbol_count = r.u32()?;
        let optional_size = r.u16()? as usize;
        let _characteristics = r.u16()?;
        let optional_start = r.pos;
        let magic = r.u16()?;
        let pe32_plus = match magic {
            0x10B => false,
            0x20B => true,
            _ => return Err(Error::Malformed("unknown optional header magic")),
        };
        // Data directories sit at a fixed offset from the optional header start.
        let dirs_offset = optional_start + if pe32_plus { 112 } else { 96 };
        let mut d = Reader::at(data, dirs_offset - 4)?;
        let dir_count = d.u32()? as usize;
        let mut data_directories = Vec::with_capacity(dir_count);
        for _ in 0..dir_count.min(16) {
            data_directories.push((d.u32()?, d.u32()?));
        }
        let mut s = Reader::at(data, optional_start + optional_size)?;
        let mut sections = Vec::with_capacity(section_count);
        for _ in 0..section_count {
            let _name = s.bytes(8)?;
            let virtual_size = s.u32()?;
            let virtual_address = s.u32()?;
            let raw_size = s.u32()?;
            let raw_pointer = s.u32()?;
            let _rest = s.bytes(16)?;
            sections.push(Section { virtual_address, virtual_size, raw_pointer, raw_size });
        }
        Ok(Self { data, sections, data_directories })
    }

    fn rva_to_offset(&self, rva: u32) -> Option<usize> {
        for s in &self.sections {
            let size = s.virtual_size.max(s.raw_size);
            if rva >= s.virtual_address && rva < s.virtual_address.saturating_add(size) {
                return Some((rva - s.virtual_address + s.raw_pointer) as usize);
            }
        }
        None
    }

    fn directory(&self, index: usize) -> Option<&'a [u8]> {
        let &(rva, size) = self.data_directories.get(index)?;
        if rva == 0 || size == 0 {
            return None;
        }
        let offset = self.rva_to_offset(rva)?;
        self.data.get(offset..offset + size as usize)
    }

    /// `IMAGE_COR20_HEADER.EntryPointToken`, or `None` for a library or a non-CLR image.
    /// Bit 31 set means the entry point is a native RVA, not a token.
    pub fn entry_point_token(&self) -> Option<u32> {
        let header = self.directory(DIR_COM_DESCRIPTOR)?;
        let mut r = Reader::new(header);
        let _cb = r.u32().ok()?;
        let _major = r.u16().ok()?;
        let _minor = r.u16().ok()?;
        let _metadata = r.u64().ok()?;
        let flags = r.u32().ok()?;
        let token = r.u32().ok()?;
        const COMIMAGE_FLAGS_NATIVE_ENTRYPOINT: u32 = 0x10;
        if token == 0 || flags & COMIMAGE_FLAGS_NATIVE_ENTRYPOINT != 0 {
            return None;
        }
        Some(token)
    }

    /// (type, size, file pointer, minor version) per debug directory entry.
    fn debug_entries(&self) -> Vec<(u32, u32, u32, u16)> {
        let Some(dir) = self.directory(DIR_DEBUG) else { return Vec::new() };
        let mut r = Reader::new(dir);
        let mut out = Vec::new();
        while r.remaining() >= 28 {
            let _characteristics = r.u32().unwrap();
            let _timestamp = r.u32().unwrap();
            let _major = r.u16().unwrap();
            let minor = r.u16().unwrap();
            let kind = r.u32().unwrap();
            let size = r.u32().unwrap();
            let _address = r.u32().unwrap();
            let pointer = r.u32().unwrap();
            out.push((kind, size, pointer, minor));
        }
        out
    }

    /// The `RSDS` CodeView entry: which PDB belongs to this image. The portable PDB's entry
    /// when there is one, else the first. A ReadyToRun image built on Windows carries two --
    /// first the native image's Windows PDB (`System.Private.CoreLib.ni.pdb`, not portable),
    /// then the IL's portable PDB -- so "the first" would name a PDB `ppdb` cannot read and
    /// whose id no portable PDB has (measured on win-x64's CoreLib, 10.0.1, 2026-11-13).
    pub fn codeview(&self) -> Option<CodeView> {
        let mut first = None;
        for (kind, size, pointer, minor) in self.debug_entries() {
            if kind != DEBUG_TYPE_CODEVIEW {
                continue;
            }
            let Some(bytes) = self.data.get(pointer as usize..(pointer as usize).saturating_add(size as usize)) else { continue };
            let Some(cv) = Self::rsds(bytes, minor == 0x504D) else { continue };
            if cv.portable {
                return Some(cv);
            }
            first.get_or_insert(cv);
        }
        first
    }

    /// One `RSDS` record: signature, GUID, age, NUL-terminated path.
    fn rsds(bytes: &[u8], portable: bool) -> Option<CodeView> {
        let mut r = Reader::new(bytes);
        if r.u32().ok()? != 0x5344_5352 {
            return None;
        }
        let guid: [u8; 16] = r.bytes(16).ok()?.try_into().ok()?;
        let age = r.u32().ok()?;
        let rest = r.bytes(r.remaining()).ok()?;
        let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        let path = String::from_utf8_lossy(&rest[..end]).into_owned();
        Some(CodeView { guid, age, path, portable })
    }

    /// The raw bytes of an embedded portable PDB entry (`MPDB` header + deflate stream),
    /// if the image has one. Decompression is the caller's problem for now.
    pub fn embedded_pdb_raw(&self) -> Option<&'a [u8]> {
        for (kind, size, pointer, _) in self.debug_entries() {
            if kind == DEBUG_TYPE_EMBEDDED_PDB {
                return self.data.get(pointer as usize..(pointer + size) as usize);
            }
        }
        None
    }
}
