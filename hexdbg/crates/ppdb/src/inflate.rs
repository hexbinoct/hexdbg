//! A raw DEFLATE decoder (RFC 1951), for the one compressed thing a portable PDB carries
//! that a debugger has to read: an embedded source (`EmbeddedSource` custom debug
//! information, compressed when its leading int32 is nonzero). The rest of this crate takes
//! no dependencies, and an inflater is a closed, fully specified algorithm of a page, so it
//! is here rather than pulled in.
//!
//! Decoding only, no streaming: the input is one blob and the output its whole text. The
//! caller passes the length the blob says the output is, and a stream that ends elsewhere
//! is malformed rather than silently truncated or padded.

use crate::{Error, Result};

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    bit: u32,
    nbits: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, bit: 0, nbits: 0 }
    }

    fn need(&mut self, n: u32) -> Result<()> {
        while self.nbits < n {
            let byte = *self.data.get(self.pos).ok_or(Error::Malformed("deflate stream ends early"))?;
            self.pos += 1;
            self.bit |= u32::from(byte) << self.nbits;
            self.nbits += 8;
        }
        Ok(())
    }

    fn bits(&mut self, n: u32) -> Result<u32> {
        if n == 0 {
            return Ok(0);
        }
        self.need(n)?;
        let v = self.bit & ((1u32 << n) - 1);
        self.bit >>= n;
        self.nbits -= n;
        Ok(v)
    }

    /// Drop to the next byte boundary, for a stored block.
    fn align(&mut self) {
        self.bit = 0;
        self.nbits = 0;
    }
}

/// A canonical Huffman code, as RFC 1951 3.2.2 builds one from code lengths: the count of
/// codes per length and the symbols in code order.
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        // Over-subscribed is malformed; an incomplete code is legal (a single distance code).
        let mut left: i32 = 1;
        for &c in &counts[1..] {
            left = (left << 1) - i32::from(c);
            if left < 0 {
                return Err(Error::Malformed("deflate Huffman code over-subscribed"));
            }
        }
        let mut offsets = [0u16; 16];
        for len in 1..15 {
            offsets[len + 1] = offsets[len] + counts[len];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbols[offsets[l as usize] as usize] = sym as u16;
                offsets[l as usize] += 1;
            }
        }
        Ok(Self { counts, symbols })
    }

    /// One symbol, read a bit at a time (codes are packed most-significant bit first).
    fn decode(&self, bits: &mut Bits) -> Result<u16> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..16 {
            code |= bits.bits(1)? as i32;
            let count = i32::from(self.counts[len]);
            if code - count < first {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err(Error::Malformed("deflate code not in its table"))
    }
}

const LENGTH_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LENGTH_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
/// The order the code-length code's lengths are sent in (RFC 1951 3.2.7).
const CLEN_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// Inflate `data`, a raw DEFLATE stream (no zlib or gzip header), whose output is
/// `expected_len` bytes.
pub fn inflate(data: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(expected_len);
    let mut bits = Bits::new(data);
    loop {
        let last = bits.bits(1)? == 1;
        match bits.bits(2)? {
            0 => {
                bits.align();
                let header = data.get(bits.pos..bits.pos + 4).ok_or(Error::Malformed("deflate stored block ends early"))?;
                let len = u16::from_le_bytes([header[0], header[1]]);
                let nlen = u16::from_le_bytes([header[2], header[3]]);
                if len != !nlen {
                    return Err(Error::Malformed("deflate stored block length check"));
                }
                let start = bits.pos + 4;
                let body = data.get(start..start + len as usize).ok_or(Error::Malformed("deflate stored block ends early"))?;
                out.extend_from_slice(body);
                bits.pos = start + len as usize;
            }
            1 => {
                let mut lengths = [0u8; 288];
                lengths[..144].fill(8);
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                lengths[280..].fill(8);
                let lit = Huffman::new(&lengths)?;
                let dist = Huffman::new(&[5u8; 30])?;
                block(&mut bits, &mut out, &lit, &dist, expected_len)?;
            }
            2 => {
                let hlit = bits.bits(5)? as usize + 257;
                let hdist = bits.bits(5)? as usize + 1;
                let hclen = bits.bits(4)? as usize + 4;
                let mut clen = [0u8; 19];
                for &i in &CLEN_ORDER[..hclen] {
                    clen[i] = bits.bits(3)? as u8;
                }
                let clen = Huffman::new(&clen)?;
                let mut lengths = vec![0u8; hlit + hdist];
                let mut i = 0;
                while i < hlit + hdist {
                    let sym = clen.decode(&mut bits)?;
                    let (value, repeat) = match sym {
                        0..=15 => (sym as u8, 1),
                        16 => {
                            let prev = *lengths[..i].last().ok_or(Error::Malformed("deflate repeat with no previous length"))?;
                            (prev, 3 + bits.bits(2)? as usize)
                        }
                        17 => (0, 3 + bits.bits(3)? as usize),
                        _ => (0, 11 + bits.bits(7)? as usize),
                    };
                    if i + repeat > lengths.len() {
                        return Err(Error::Malformed("deflate code lengths overrun"));
                    }
                    lengths[i..i + repeat].fill(value);
                    i += repeat;
                }
                if lengths[256] == 0 {
                    return Err(Error::Malformed("deflate block has no end-of-block code"));
                }
                let lit = Huffman::new(&lengths[..hlit])?;
                let dist = Huffman::new(&lengths[hlit..])?;
                block(&mut bits, &mut out, &lit, &dist, expected_len)?;
            }
            _ => return Err(Error::Malformed("deflate block type 3")),
        }
        if last {
            break;
        }
    }
    if out.len() != expected_len {
        return Err(Error::Malformed("deflate output is not the length the blob records"));
    }
    Ok(out)
}

fn block(bits: &mut Bits, out: &mut Vec<u8>, lit: &Huffman, dist: &Huffman, limit: usize) -> Result<()> {
    loop {
        let sym = lit.decode(bits)?;
        match sym {
            0..=255 => out.push(sym as u8),
            256 => return Ok(()),
            257..=285 => {
                let i = (sym - 257) as usize;
                let len = LENGTH_BASE[i] as usize + bits.bits(u32::from(LENGTH_EXTRA[i]))? as usize;
                let d = dist.decode(bits)? as usize;
                if d >= 30 {
                    return Err(Error::Malformed("deflate distance code out of range"));
                }
                let distance = DIST_BASE[d] as usize + bits.bits(u32::from(DIST_EXTRA[d]))? as usize;
                if distance > out.len() {
                    return Err(Error::Malformed("deflate distance reaches before the output"));
                }
                let from = out.len() - distance;
                for k in 0..len {
                    out.push(out[from + k]);
                }
            }
            _ => return Err(Error::Malformed("deflate literal/length code out of range")),
        }
        if out.len() > limit {
            return Err(Error::Malformed("deflate output is longer than the blob records"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::inflate;

    // Vectors made with Python's `zlib.compressobj(level, zlib.DEFLATED, -15)`: raw DEFLATE,
    // which is what Roslyn's `DeflateStream` writes into an `EmbeddedSource` blob.

    #[test]
    fn stored_block() {
        // level 0: one stored block.
        let data = [0x01, 0x05, 0x00, 0xfa, 0xff, b'h', b'e', b'l', b'l', b'o'];
        assert_eq!(inflate(&data, 5).unwrap(), b"hello");
    }

    #[test]
    fn fixed_huffman_with_a_back_reference() {
        // "abcabcabcabc" at level 9: the fixed code, a literal run then a match.
        let data = [0x4b, 0x4c, 0x4a, 0x4e, 0x84, 0x21, 0x00];
        assert_eq!(inflate(&data, 12).unwrap(), b"abcabcabcabc");
    }

    #[test]
    fn dynamic_huffman() {
        // 4,137 bytes of C#-shaped text, made by the same loop the vector was made from,
        // so the comparison does not depend on how a checkout spells line ends.
        let mut text = String::from("namespace Inflate;\n\nclass Program\n{\n    static void Main()\n    {\n");
        for i in 0..60 {
            text += &format!("    // BREAK: line{i}\n    var value{i} = Compute({i}, \"text {}\") + {};\n", i * i, i % 7);
        }
        text += "    }\n}\n";
        assert_eq!(text.len(), 4137);
        assert_eq!(inflate(DYNAMIC, text.len()).unwrap(), text.as_bytes());
    }

    #[test]
    fn a_wrong_length_is_malformed() {
        let data = [0x01, 0x05, 0x00, 0xfa, 0xff, b'h', b'e', b'l', b'l', b'o'];
        assert!(inflate(&data, 4).is_err());
        assert!(inflate(&data, 6).is_err());
        assert!(inflate(&data[..7], 5).is_err());
    }

    const DYNAMIC: &[u8] = include_bytes!("../tests/inflate-dynamic.deflate");
}
