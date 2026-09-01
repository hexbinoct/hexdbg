//! A bounds-checked byte cursor with the ECMA-335 compressed-integer encodings (II.23.2).

use crate::{Error, Result};

pub struct Reader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn at(data: &'a [u8], pos: usize) -> Result<Self> {
        if pos > data.len() {
            return Err(Error::Malformed("offset past end"));
        }
        Ok(Self { data, pos })
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.remaining() < n {
            return Err(Error::Malformed("unexpected end of data"));
        }
        let out = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16> {
        let b = self.bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn u32(&mut self) -> Result<u32> {
        let b = self.bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn u64(&mut self) -> Result<u64> {
        let b = self.bytes(8)?;
        Ok(u64::from_le_bytes(b.try_into().unwrap()))
    }

    /// A 2- or 4-byte index, as table columns are.
    pub fn index(&mut self, wide: bool) -> Result<u32> {
        if wide {
            self.u32()
        } else {
            Ok(self.u16()? as u32)
        }
    }

    pub fn align(&mut self, to: usize) {
        let rem = self.pos % to;
        if rem != 0 {
            self.pos = (self.pos + to - rem).min(self.data.len());
        }
    }

    /// II.23.2 compressed unsigned integer.
    pub fn compressed_u32(&mut self) -> Result<u32> {
        let b0 = self.u8()? as u32;
        if b0 & 0x80 == 0 {
            Ok(b0)
        } else if b0 & 0xC0 == 0x80 {
            let b1 = self.u8()? as u32;
            Ok(((b0 & 0x3F) << 8) | b1)
        } else if b0 & 0xE0 == 0xC0 {
            let b1 = self.u8()? as u32;
            let b2 = self.u8()? as u32;
            let b3 = self.u8()? as u32;
            Ok(((b0 & 0x1F) << 24) | (b1 << 16) | (b2 << 8) | b3)
        } else {
            Err(Error::Malformed("bad compressed integer"))
        }
    }

    /// II.23.2 compressed signed integer: the sign travels in the low bit, and the width of
    /// the encoding decides how far to sign-extend.
    pub fn compressed_i32(&mut self) -> Result<i32> {
        let start = self.pos;
        let raw = self.compressed_u32()?;
        let width = self.pos - start;
        let negative = raw & 1 != 0;
        let mut value = (raw >> 1) as i32;
        if negative {
            value |= match width {
                1 => 0xFFFF_FFC0u32 as i32,
                2 => 0xFFFF_E000u32 as i32,
                _ => 0xF000_0000u32 as i32,
            };
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressed_unsigned_widths() {
        assert_eq!(Reader::new(&[0x03]).compressed_u32().unwrap(), 3);
        assert_eq!(Reader::new(&[0x7F]).compressed_u32().unwrap(), 0x7F);
        assert_eq!(Reader::new(&[0x80, 0x80]).compressed_u32().unwrap(), 0x80);
        assert_eq!(Reader::new(&[0xAE, 0x57]).compressed_u32().unwrap(), 0x2E57);
        assert_eq!(Reader::new(&[0xBF, 0xFF]).compressed_u32().unwrap(), 0x3FFF);
        assert_eq!(Reader::new(&[0xC0, 0x00, 0x40, 0x00]).compressed_u32().unwrap(), 0x4000);
        assert_eq!(Reader::new(&[0xDF, 0xFF, 0xFF, 0xFF]).compressed_u32().unwrap(), 0x1FFF_FFFF);
    }

    #[test]
    fn compressed_signed_examples_from_the_spec() {
        // ECMA-335 II.23.2 table of signed encodings.
        assert_eq!(Reader::new(&[0x06]).compressed_i32().unwrap(), 3);
        assert_eq!(Reader::new(&[0x7B]).compressed_i32().unwrap(), -3);
        assert_eq!(Reader::new(&[0x80, 0x80]).compressed_i32().unwrap(), 64);
        assert_eq!(Reader::new(&[0x01]).compressed_i32().unwrap(), -64);
        assert_eq!(Reader::new(&[0xC0, 0x00, 0x40, 0x00]).compressed_i32().unwrap(), 8192);
        assert_eq!(Reader::new(&[0x80, 0x01]).compressed_i32().unwrap(), -8192);
        assert_eq!(Reader::new(&[0xDF, 0xFF, 0xFF, 0xFE]).compressed_i32().unwrap(), 268435455);
        assert_eq!(Reader::new(&[0xC0, 0x00, 0x00, 0x01]).compressed_i32().unwrap(), -268435456);
    }
}
