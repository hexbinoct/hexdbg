//! A method body's header and the data sections after its code (ECMA-335 II.25.4).
//!
//! `ICorDebugCode::GetCode` hands back the IL and nothing around it, so the exception table
//! -- which lives after the code, in the same body -- has to be read from the image at the
//! method's RVA. This module is the format and nothing else: the caller supplies the bytes
//! through a reader, so the same code serves a PE file on disk and a test's `Vec`.

use crate::memory::{ExceptionRegion, HandlerKind, Token};

/// What a method body's header says (II.25.4.1-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Bytes of header before the first IL byte: 1 for a tiny header, 12 for every fat one
    /// a compiler writes.
    pub header_size: u32,
    pub code_size: u32,
    /// `CorILMethod_MoreSects`: data sections follow the code. Only a fat header can say so.
    pub more_sections: bool,
    /// `CorILMethod_InitLocals` (II.25.4.4): the runtime zeroes the locals -- and, III.3.47,
    /// the memory `localloc` hands out. A tiny header has no flags and no locals; a
    /// `localloc` in such a body gets memory nothing zeroed. CoreLib is compiled with
    /// `[module: SkipLocalsInit]`, so its `stackalloc` buffers hold whatever the stack held.
    pub init_locals: bool,
}

const TINY: u8 = 0x2;
const FAT: u8 = 0x3;
const MORE_SECTS: u16 = 0x8;
const INIT_LOCALS: u16 = 0x10;

const SECTION_EH_TABLE: u8 = 0x01;
const SECTION_FAT: u8 = 0x40;
const SECTION_MORE: u8 = 0x80;

/// A reader over the method body: `read(offset, len)` is `len` bytes starting `offset` bytes
/// after the first byte of the header.
pub type Read<'a> = dyn FnMut(u32, usize) -> Result<Vec<u8>, String> + 'a;

/// The header at the start of a method body.
pub fn header(read: &mut Read<'_>) -> Result<Header, String> {
    let first = read(0, 1)?;
    let byte = *first.first().ok_or("the method body is empty")?;
    match byte & 0x3 {
        TINY => Ok(Header { header_size: 1, code_size: u32::from(byte >> 2), more_sections: false, init_locals: false }),
        FAT => {
            let b = read(0, 12)?;
            if b.len() < 12 {
                return Err("the method's fat header is cut short".to_string());
            }
            let word = u16::from_le_bytes([b[0], b[1]]);
            let header_size = u32::from(word >> 12) * 4;
            if header_size < 12 {
                return Err(format!("the method's fat header says it is {header_size} bytes, less than the 12 II.25.4.3 requires"));
            }
            let code_size = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
            Ok(Header { header_size, code_size, more_sections: word & MORE_SECTS != 0, init_locals: word & INIT_LOCALS != 0 })
        }
        other => Err(format!("the method's header format is 0x{other:x}, neither tiny nor fat")),
    }
}

/// The method's exception clauses, and its header -- which the caller should check against
/// the IL it already holds, because a clause's offsets are only meaningful against the code
/// they were written for.
pub fn exception_regions(read: &mut Read<'_>) -> Result<(Header, Vec<ExceptionRegion>), String> {
    let header = header(read)?;
    let mut regions = Vec::new();
    if !header.more_sections {
        return Ok((header, regions));
    }
    let mut at = align4(header.header_size + header.code_size);
    // A bound for malformed input only: a real body has one section, the EH table.
    for _ in 0..64 {
        let head = read(at, 4)?;
        if head.len() < 4 {
            return Err("a data section after the method's code is cut short".to_string());
        }
        let kind = head[0];
        let fat = kind & SECTION_FAT != 0;
        let size = if fat { u32::from_le_bytes([head[1], head[2], head[3], 0]) } else { u32::from(head[1]) };
        if size < 4 {
            return Err(format!("a data section after the method's code says it is {size} bytes"));
        }
        if kind & SECTION_EH_TABLE != 0 {
            let data = read(at + 4, (size - 4) as usize)?;
            let width = if fat { 24 } else { 12 };
            if data.len() != (size - 4) as usize || data.len() % width != 0 {
                return Err(format!("the method's exception table is {} bytes, not a whole number of {width}-byte clauses", data.len()));
            }
            for clause in data.chunks_exact(width) {
                let region = if fat { fat_clause(clause) } else { small_clause(clause) }?;
                let fits = |offset: u32, length: u32| offset.checked_add(length).is_some_and(|end| end <= header.code_size);
                if !fits(region.try_offset, region.try_length) || !fits(region.handler_offset, region.handler_length) {
                    return Err("an exception clause reaches past the end of the method's code".to_string());
                }
                regions.push(region);
            }
        }
        if kind & SECTION_MORE == 0 {
            return Ok((header, regions));
        }
        at = align4(at + size);
    }
    Err("the method has more data sections than any compiler writes".to_string())
}

fn align4(n: u32) -> u32 {
    (n + 3) & !3
}

/// II.25.4.6, the small form: flags u16, try offset u16, try length u8, handler offset u16,
/// handler length u8, class token or filter offset u32.
fn small_clause(c: &[u8]) -> Result<ExceptionRegion, String> {
    let u16_at = |i: usize| u32::from(u16::from_le_bytes([c[i], c[i + 1]]));
    region(
        u16_at(0),
        u16_at(2),
        u32::from(c[4]),
        u16_at(5),
        u32::from(c[7]),
        u32::from_le_bytes([c[8], c[9], c[10], c[11]]),
    )
}

/// II.25.4.6, the fat form: six u32s in the same order.
fn fat_clause(c: &[u8]) -> Result<ExceptionRegion, String> {
    let u32_at = |i: usize| u32::from_le_bytes([c[i], c[i + 1], c[i + 2], c[i + 3]]);
    region(u32_at(0), u32_at(4), u32_at(8), u32_at(12), u32_at(16), u32_at(20))
}

fn region(flags: u32, try_offset: u32, try_length: u32, handler_offset: u32, handler_length: u32, last: u32) -> Result<ExceptionRegion, String> {
    let kind = match flags {
        0 => HandlerKind::Catch,
        1 => HandlerKind::Filter,
        2 => HandlerKind::Finally,
        4 => HandlerKind::Fault,
        other => return Err(format!("an exception clause has flags 0x{other:x}, which II.25.4.6 does not define")),
    };
    Ok(ExceptionRegion {
        kind,
        try_offset,
        try_length,
        handler_offset,
        handler_length,
        class_token: (kind == HandlerKind::Catch).then_some(Token(last)),
        filter_offset: (kind == HandlerKind::Filter).then_some(last),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn over(bytes: &[u8]) -> impl FnMut(u32, usize) -> Result<Vec<u8>, String> + '_ {
        move |at, len| {
            bytes
                .get(at as usize..at as usize + len)
                .map(<[u8]>::to_vec)
                .ok_or_else(|| format!("read of {len} at {at} past {}", bytes.len()))
        }
    }

    /// A fat header for `code` bytes of IL, with `MoreSects` as asked.
    fn fat(code: u32, more: bool) -> Vec<u8> {
        let flags: u16 = 0x3003 | 0x10 | if more { MORE_SECTS } else { 0 };
        let mut b = flags.to_le_bytes().to_vec();
        b.extend_from_slice(&8u16.to_le_bytes());
        b.extend_from_slice(&code.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b
    }

    #[test]
    fn a_tiny_header_has_no_sections() {
        // 3 bytes of code: 0x0E = (3 << 2) | 2.
        let body = [0x0E, 0x16, 0x2A, 0x00];
        let (h, regions) = exception_regions(&mut over(&body)).unwrap();
        assert_eq!(h, Header { header_size: 1, code_size: 3, more_sections: false, init_locals: false });
        assert!(regions.is_empty());
    }

    /// `CorILMethod_InitLocals` is a fat header's 0x10; a tiny header has no flags at all.
    /// What a `localloc` in the body hands out is zeroed only with it (III.3.47).
    #[test]
    fn init_locals_is_the_fat_headers_flag() {
        let mut with = fat(4, false);
        with.extend_from_slice(&[0u8; 4]);
        assert!(header(&mut over(&with)).unwrap().init_locals);
        let mut without = with.clone();
        without[0] &= !0x10;
        assert!(!header(&mut over(&without)).unwrap().init_locals);
    }

    #[test]
    fn a_small_table_after_unaligned_code_is_found_at_the_next_four_byte_boundary() {
        // 13 bytes of code, so the section starts at align4(12 + 13) = 28, three bytes of pad.
        let mut body = fat(13, true);
        body.extend_from_slice(&[0u8; 13]);
        body.extend_from_slice(&[0xFF; 3]);
        // EH table, small, 4 + 2 * 12 bytes: a finally, then a catch of TypeRef 0x01000005.
        body.extend_from_slice(&[SECTION_EH_TABLE, 28, 0, 0]);
        body.extend_from_slice(&[2, 0, 1, 0, 5, 7, 0, 3, 0, 0, 0, 0]);
        body.extend_from_slice(&[0, 0, 0, 0, 10, 10, 0, 2, 5, 0, 0, 1]);
        let (h, regions) = exception_regions(&mut over(&body)).unwrap();
        assert_eq!(h.code_size, 13);
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].kind, HandlerKind::Finally);
        assert_eq!((regions[0].try_offset, regions[0].try_length, regions[0].handler_offset, regions[0].handler_length), (1, 5, 7, 3));
        assert_eq!(regions[0].class_token, None);
        assert_eq!(regions[1].kind, HandlerKind::Catch);
        assert_eq!(regions[1].class_token, Some(Token(0x0100_0005)));
    }

    #[test]
    fn a_fat_table_carries_a_filter_offset_not_a_token() {
        let mut body = fat(40, true);
        body.extend_from_slice(&[0u8; 40]);
        body.extend_from_slice(&[SECTION_EH_TABLE | SECTION_FAT, 28, 0, 0]);
        for word in [1u32, 0, 10, 20, 8, 12] {
            body.extend_from_slice(&word.to_le_bytes());
        }
        let (_, regions) = exception_regions(&mut over(&body)).unwrap();
        assert_eq!(regions[0].kind, HandlerKind::Filter);
        assert_eq!(regions[0].filter_offset, Some(12));
        assert_eq!(regions[0].class_token, None);
    }

    #[test]
    fn a_fat_header_without_more_sections_reads_nothing_after_the_code() {
        // The reader would fail past the header: nothing may ask it to.
        let body = fat(100, false);
        let (h, regions) = exception_regions(&mut over(&body)).unwrap();
        assert_eq!(h.code_size, 100);
        assert!(regions.is_empty());
    }

    #[test]
    fn a_clause_past_the_code_is_an_error_not_a_region() {
        let mut body = fat(4, true);
        body.extend_from_slice(&[0u8; 4]);
        body.extend_from_slice(&[SECTION_EH_TABLE, 16, 0, 0]);
        body.extend_from_slice(&[2, 0, 0, 0, 2, 2, 0, 9, 0, 0, 0, 0]);
        let err = exception_regions(&mut over(&body)).unwrap_err();
        assert!(err.contains("past the end"), "{err}");
    }
}
