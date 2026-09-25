//! Bytes of an assembly by RVA, read from its file on disk.
//!
//! **The file rather than the loaded image, deliberately**: an RVA is an address in the
//! image's *mapped* layout, and whether the runtime mapped a given IL image or loaded it
//! flat differs by platform and by how the assembly was produced. The section table turns an
//! RVA into a file offset the same way everywhere, and what is read through it -- constant
//! data, method headers, exception tables -- is the same bytes the runtime loaded.
//!
//! The section table is read once per module and kept; each read after that opens the file
//! and reads only the bytes asked for. CoreLib is tens of megabytes and a single evaluation
//! can enter hundreds of its methods, so neither reading the whole file nor re-reading the
//! headers per method is affordable.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

#[derive(Debug)]
struct Section {
    virtual_address: u32,
    /// The larger of the section's virtual and raw sizes: an RVA inside either belongs to it.
    extent: u32,
    raw_pointer: u32,
}

#[derive(Debug)]
pub struct Image {
    path: String,
    sections: Vec<Section>,
}

impl Image {
    /// The section table of the PE file at `path` (PE/COFF: the DOS header's `e_lfanew`, the
    /// COFF header's section count and optional-header size, then 40-byte section headers of
    /// `VirtualSize`, `VirtualAddress`, `SizeOfRawData`, `PointerToRawData`).
    pub fn open(path: &str) -> Result<Image, String> {
        let mut file = File::open(path).map_err(|e| format!("reading the assembly '{path}' failed: {e}"))?;
        let bad = || format!("'{path}' is not a PE image this engine can read");
        let pe = u32_at(&read_at(&mut file, 0x3C, 4).map_err(|_| bad())?, 0) as u64;
        let coff = read_at(&mut file, pe, 24).map_err(|_| bad())?;
        if &coff[..4] != b"PE\0\0" {
            return Err(bad());
        }
        let count = u16::from_le_bytes([coff[6], coff[7]]) as usize;
        let optional = u16::from_le_bytes([coff[20], coff[21]]) as u64;
        let table = read_at(&mut file, pe + 24 + optional, count * 40).map_err(|_| bad())?;
        let sections = table
            .chunks_exact(40)
            .map(|h| Section {
                virtual_address: u32_at(h, 12),
                extent: u32_at(h, 8).max(u32_at(h, 16)),
                raw_pointer: u32_at(h, 20),
            })
            .collect();
        Ok(Image { path: path.to_string(), sections })
    }

    /// `size` bytes at `rva`.
    pub fn read(&self, rva: u32, size: usize) -> Result<Vec<u8>, String> {
        let section = self
            .sections
            .iter()
            .find(|s| rva >= s.virtual_address && rva - s.virtual_address < s.extent)
            .ok_or_else(|| format!("no section of '{}' holds RVA 0x{rva:x}", self.path))?;
        let offset = u64::from(section.raw_pointer) + u64::from(rva - section.virtual_address);
        let mut file = File::open(&self.path).map_err(|e| format!("reading the assembly '{}' failed: {e}", self.path))?;
        read_at(&mut file, offset, size).map_err(|e| format!("reading {size} bytes at RVA 0x{rva:x} of '{}' failed: {e}", self.path))
    }
}

fn read_at(file: &mut File, offset: u64, size: usize) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0u8; size];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
