//! Decoding IL into instructions.
//!
//! M0 carried the opcodes a property getter needs, and M2a is where they are actually run:
//! loads and stores, field access, arithmetic, comparison, branches, `call`/`callvirt`,
//! `ret`. The rest decode to [`Instr::Unsupported`] with their byte, so an unimplemented
//! opcode is a named refusal rather than a wrong answer — the same rule the Phase 1
//! evaluator follows and the reason its refusals are readable.

use crate::memory::Token;

#[derive(Debug, Clone, PartialEq)]
pub enum Instr {
    Nop,
    Break,

    LdArg(u16),
    LdArgA(u16),
    StArg(u16),
    LdLoc(u16),
    LdLocA(u16),
    StLoc(u16),

    LdcI4(i32),
    LdcI8(i64),
    LdcR4(f32),
    LdcR8(f64),
    LdStr(Token),
    LdNull,

    Dup,
    Pop,

    LdFld(Token),
    LdFldA(Token),
    StFld(Token),
    LdSFld(Token),
    LdSFldA(Token),
    StSFld(Token),

    /// `ldind.*`: read through a pointer, as the given width. `None` is `ldind.ref`.
    LdInd(Option<ConvTo>),
    /// `stind.*`: write through a pointer. `None` is `stind.ref`.
    StInd(Option<ConvTo>),

    LdLen,
    LdElem(Option<Token>),
    StElem(Option<Token>),
    LdElemA(Token),

    Add,
    Sub,
    Mul,
    Div,
    DivUn,
    Rem,
    RemUn,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    ShrUn,
    Neg,
    Not,

    /// `add.ovf`, `mul.ovf`, … kept apart because C#'s `checked` maps onto them and the
    /// difference is observable.
    AddOvf { unsigned: bool },
    SubOvf { unsigned: bool },
    MulOvf { unsigned: bool },

    Ceq,
    Cgt { unsigned: bool },
    Clt { unsigned: bool },

    Br(i32),
    BrTrue(i32),
    BrFalse(i32),
    Beq(i32),
    Bne(i32),
    Bge { offset: i32, unsigned: bool },
    Bgt { offset: i32, unsigned: bool },
    Ble { offset: i32, unsigned: bool },
    Blt { offset: i32, unsigned: bool },
    Switch(Vec<i32>),

    Call(Token),
    CallVirt(Token),
    NewObj(Token),
    /// Decoded so the interpreter can refuse it *as an allocation*, the same rule as
    /// `newobj`, rather than as an opcode it has not built.
    NewArr(Token),
    /// `ldftn`: a pointer to a method, which C# only ever hands to a delegate's constructor
    /// (`new Func<T, bool>(closure.Method)`, a method group). The interpreter makes the
    /// delegate in its own heap; see `Value::Function`.
    LdFtn(Token),
    /// `ldvirtftn`: the same, with the method looked up on an object's runtime type first.
    LdVirtFtn(Token),
    Ret,

    Conv(ConvTo),
    /// `conv.ovf.*`: a conversion that throws `OverflowException` rather than truncating.
    /// `unsigned` is the `.un` form, which reads its operand as unsigned first.
    ConvOvf { to: ConvTo, unsigned: bool },
    Box(Token),
    Unbox(Token),
    UnboxAny(Token),
    IsInst(Token),
    CastClass(Token),
    LdObj(Token),
    StObj(Token),
    InitObj(Token),
    LdToken(Token),
    SizeOf(Token),

    Throw,
    Rethrow,
    Leave(i32),
    EndFinally,

    Constrained(Token),
    /// The prefixes an interpreter steps over: hints to a JIT, not semantics.
    Unaligned(u8),
    Volatile,
    Tail,
    Readonly,

    /// `localloc` (III.3.47): a block of the frame's own memory, `stackalloc` in C#.
    LocAlloc,

    /// An opcode this interpreter does not implement. Carries what it read so the refusal
    /// can name it.
    Unsupported { byte: u16, name: &'static str },
}

impl Instr {
    /// The ECMA-335 mnemonic, for a refusal a person reads.
    ///
    /// This exists because the derived `Debug` leaked into a user's watch window:
    /// `'Shapes.Person.Full' is not evaluated: LdStr(Token(1879048261)) at IL_0006 is not
    /// implemented` is the shape of failure `difftest/README.md` records as the worst a
    /// debugger can hand an agent — it names our internals instead of the program's.
    /// `ldstr` is a thing a reader can look up; `LdStr(Token(1879048261))` is not.
    pub fn mnemonic(&self) -> &'static str {
        match self {
            Instr::Nop => "nop",
            Instr::Break => "break",
            Instr::LdArg(_) => "ldarg",
            Instr::LdArgA(_) => "ldarga",
            Instr::StArg(_) => "starg",
            Instr::LdLoc(_) => "ldloc",
            Instr::LdLocA(_) => "ldloca",
            Instr::StLoc(_) => "stloc",
            Instr::LdcI4(_) => "ldc.i4",
            Instr::LdcI8(_) => "ldc.i8",
            Instr::LdcR4(_) => "ldc.r4",
            Instr::LdcR8(_) => "ldc.r8",
            Instr::LdStr(_) => "ldstr",
            Instr::LdNull => "ldnull",
            Instr::Dup => "dup",
            Instr::Pop => "pop",
            Instr::LdFld(_) => "ldfld",
            Instr::LdFldA(_) => "ldflda",
            Instr::StFld(_) => "stfld",
            Instr::LdSFld(_) => "ldsfld",
            Instr::LdSFldA(_) => "ldsflda",
            Instr::StSFld(_) => "stsfld",
            Instr::LdInd(_) => "ldind",
            Instr::StInd(_) => "stind",
            Instr::LdLen => "ldlen",
            Instr::LdElem(_) => "ldelem",
            Instr::StElem(_) => "stelem",
            Instr::LdElemA(_) => "ldelema",
            Instr::Add => "add",
            Instr::Sub => "sub",
            Instr::Mul => "mul",
            Instr::Div => "div",
            Instr::DivUn => "div.un",
            Instr::Rem => "rem",
            Instr::RemUn => "rem.un",
            Instr::And => "and",
            Instr::Or => "or",
            Instr::Xor => "xor",
            Instr::Shl => "shl",
            Instr::Shr => "shr",
            Instr::ShrUn => "shr.un",
            Instr::Neg => "neg",
            Instr::Not => "not",
            Instr::AddOvf { .. } => "add.ovf",
            Instr::SubOvf { .. } => "sub.ovf",
            Instr::MulOvf { .. } => "mul.ovf",
            Instr::Ceq => "ceq",
            Instr::Cgt { .. } => "cgt",
            Instr::Clt { .. } => "clt",
            Instr::Br(_) => "br",
            Instr::BrTrue(_) => "brtrue",
            Instr::BrFalse(_) => "brfalse",
            Instr::Beq(_) => "beq",
            Instr::Bne(_) => "bne.un",
            Instr::Bge { .. } => "bge",
            Instr::Bgt { .. } => "bgt",
            Instr::Ble { .. } => "ble",
            Instr::Blt { .. } => "blt",
            Instr::Switch(_) => "switch",
            Instr::Call(_) => "call",
            Instr::CallVirt(_) => "callvirt",
            Instr::NewObj(_) => "newobj",
            Instr::NewArr(_) => "newarr",
            Instr::LdFtn(_) => "ldftn",
            Instr::LdVirtFtn(_) => "ldvirtftn",
            Instr::Ret => "ret",
            Instr::Conv(_) => "conv",
            Instr::ConvOvf { .. } => "conv.ovf",
            Instr::Box(_) => "box",
            Instr::Unbox(_) => "unbox",
            Instr::UnboxAny(_) => "unbox.any",
            Instr::IsInst(_) => "isinst",
            Instr::CastClass(_) => "castclass",
            Instr::LdObj(_) => "ldobj",
            Instr::StObj(_) => "stobj",
            Instr::InitObj(_) => "initobj",
            Instr::LdToken(_) => "ldtoken",
            Instr::SizeOf(_) => "sizeof",
            Instr::Throw => "throw",
            Instr::Rethrow => "rethrow",
            Instr::Leave(_) => "leave",
            Instr::EndFinally => "endfinally",
            Instr::Constrained(_) => "constrained.",
            Instr::Unaligned(_) => "unaligned.",
            Instr::Volatile => "volatile.",
            Instr::Tail => "tail.",
            Instr::Readonly => "readonly.",
            Instr::LocAlloc => "localloc",
            Instr::Unsupported { name, .. } => name,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvTo {
    I1,
    I2,
    I4,
    I8,
    U1,
    U2,
    U4,
    U8,
    R4,
    R8,
    I,
    U,
    RUn,
}

/// One decoded instruction and where it was.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    pub offset: u32,
    /// The offset of the instruction after this one, which is what a branch is relative to.
    pub next: u32,
    pub instr: Instr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError {
    pub offset: u32,
    pub message: String,
}

/// Decode one instruction at `offset`.
pub fn decode(il: &[u8], offset: u32) -> Result<Decoded, DecodeError> {
    let mut r = Reader { il, pos: offset as usize, start: offset };
    let op = r.u8()?;
    let instr = match op {
        0x00 => Instr::Nop,
        0x01 => Instr::Break,
        0x02..=0x05 => Instr::LdArg((op - 0x02) as u16),
        0x06..=0x09 => Instr::LdLoc((op - 0x06) as u16),
        0x0A..=0x0D => Instr::StLoc((op - 0x0A) as u16),
        0x0E => Instr::LdArg(r.u8()? as u16),
        0x0F => Instr::LdArgA(r.u8()? as u16),
        0x10 => Instr::StArg(r.u8()? as u16),
        0x11 => Instr::LdLoc(r.u8()? as u16),
        0x12 => Instr::LdLocA(r.u8()? as u16),
        0x13 => Instr::StLoc(r.u8()? as u16),
        0x14 => Instr::LdNull,
        0x15..=0x1E => Instr::LdcI4(op as i32 - 0x16), // ldc.i4.m1 is 0x15 -> -1
        0x1F => Instr::LdcI4(r.i8()? as i32),
        0x20 => Instr::LdcI4(r.i32()?),
        0x21 => Instr::LdcI8(r.i64()?),
        0x22 => Instr::LdcR4(f32::from_bits(r.u32()?)),
        0x23 => Instr::LdcR8(f64::from_bits(r.u64()?)),
        0x25 => Instr::Dup,
        0x26 => Instr::Pop,
        0x28 => Instr::Call(r.token()?),
        0x29 => Instr::Unsupported { byte: 0x29, name: "calli" },
        0x2A => Instr::Ret,
        0x2B => Instr::Br(r.i8()? as i32),
        0x2C => Instr::BrFalse(r.i8()? as i32),
        0x2D => Instr::BrTrue(r.i8()? as i32),
        0x2E => Instr::Beq(r.i8()? as i32),
        0x2F => Instr::Bge { offset: r.i8()? as i32, unsigned: false },
        0x30 => Instr::Bgt { offset: r.i8()? as i32, unsigned: false },
        0x31 => Instr::Ble { offset: r.i8()? as i32, unsigned: false },
        0x32 => Instr::Blt { offset: r.i8()? as i32, unsigned: false },
        0x33 => Instr::Bne(r.i8()? as i32),
        0x34 => Instr::Bge { offset: r.i8()? as i32, unsigned: true },
        0x35 => Instr::Bgt { offset: r.i8()? as i32, unsigned: true },
        0x36 => Instr::Ble { offset: r.i8()? as i32, unsigned: true },
        0x37 => Instr::Blt { offset: r.i8()? as i32, unsigned: true },
        0x38 => Instr::Br(r.i32()?),
        0x39 => Instr::BrFalse(r.i32()?),
        0x3A => Instr::BrTrue(r.i32()?),
        0x3B => Instr::Beq(r.i32()?),
        0x3C => Instr::Bge { offset: r.i32()?, unsigned: false },
        0x3D => Instr::Bgt { offset: r.i32()?, unsigned: false },
        0x3E => Instr::Ble { offset: r.i32()?, unsigned: false },
        0x3F => Instr::Blt { offset: r.i32()?, unsigned: false },
        0x40 => Instr::Bne(r.i32()?),
        0x41 => Instr::Bge { offset: r.i32()?, unsigned: true },
        0x42 => Instr::Bgt { offset: r.i32()?, unsigned: true },
        0x43 => Instr::Ble { offset: r.i32()?, unsigned: true },
        0x44 => Instr::Blt { offset: r.i32()?, unsigned: true },
        0x45 => {
            let count = r.u32()?;
            let mut targets = Vec::with_capacity(count as usize);
            for _ in 0..count {
                targets.push(r.i32()?);
            }
            Instr::Switch(targets)
        }
        0x46 => Instr::LdInd(Some(ConvTo::I1)),
        0x47 => Instr::LdInd(Some(ConvTo::U1)),
        0x48 => Instr::LdInd(Some(ConvTo::I2)),
        0x49 => Instr::LdInd(Some(ConvTo::U2)),
        0x4A => Instr::LdInd(Some(ConvTo::I4)),
        0x4B => Instr::LdInd(Some(ConvTo::U4)),
        0x4C => Instr::LdInd(Some(ConvTo::I8)),
        0x4D => Instr::LdInd(Some(ConvTo::I)),
        0x4E => Instr::LdInd(Some(ConvTo::R4)),
        0x4F => Instr::LdInd(Some(ConvTo::R8)),
        0x50 => Instr::LdInd(None),
        0x51 => Instr::StInd(None),
        0x52 => Instr::StInd(Some(ConvTo::I1)),
        0x53 => Instr::StInd(Some(ConvTo::I2)),
        0x54 => Instr::StInd(Some(ConvTo::I4)),
        0x55 => Instr::StInd(Some(ConvTo::I8)),
        0x56 => Instr::StInd(Some(ConvTo::R4)),
        0x57 => Instr::StInd(Some(ConvTo::R8)),
        0x58 => Instr::Add,
        0x59 => Instr::Sub,
        0x5A => Instr::Mul,
        0x5B => Instr::Div,
        0x5C => Instr::DivUn,
        0x5D => Instr::Rem,
        0x5E => Instr::RemUn,
        0x5F => Instr::And,
        0x60 => Instr::Or,
        0x61 => Instr::Xor,
        0x62 => Instr::Shl,
        0x63 => Instr::Shr,
        0x64 => Instr::ShrUn,
        0x65 => Instr::Neg,
        0x66 => Instr::Not,
        0x67 => Instr::Conv(ConvTo::I1),
        0x68 => Instr::Conv(ConvTo::I2),
        0x69 => Instr::Conv(ConvTo::I4),
        0x6A => Instr::Conv(ConvTo::I8),
        0x6B => Instr::Conv(ConvTo::R4),
        0x6C => Instr::Conv(ConvTo::R8),
        0x6D => Instr::Conv(ConvTo::U4),
        0x6E => Instr::Conv(ConvTo::U8),
        0x6F => Instr::CallVirt(r.token()?),
        0x70 => Instr::Unsupported { byte: 0x70, name: "cpobj" },
        0x71 => Instr::LdObj(r.token()?),
        0x72 => Instr::LdStr(r.token()?),
        0x73 => Instr::NewObj(r.token()?),
        0x74 => Instr::CastClass(r.token()?),
        0x75 => Instr::IsInst(r.token()?),
        0x76 => Instr::Conv(ConvTo::RUn),
        0x79 => Instr::Unbox(r.token()?),
        0x7A => Instr::Throw,
        0x7B => Instr::LdFld(r.token()?),
        0x7C => Instr::LdFldA(r.token()?),
        0x7D => Instr::StFld(r.token()?),
        0x7E => Instr::LdSFld(r.token()?),
        0x7F => Instr::LdSFldA(r.token()?),
        0x80 => Instr::StSFld(r.token()?),
        // conv.ovf.*.un: III.3.19, the unsigned-source forms come first in the table.
        0x82 => Instr::ConvOvf { to: ConvTo::I1, unsigned: true },
        0x83 => Instr::ConvOvf { to: ConvTo::I2, unsigned: true },
        0x84 => Instr::ConvOvf { to: ConvTo::I4, unsigned: true },
        0x85 => Instr::ConvOvf { to: ConvTo::I8, unsigned: true },
        0x86 => Instr::ConvOvf { to: ConvTo::U1, unsigned: true },
        0x87 => Instr::ConvOvf { to: ConvTo::U2, unsigned: true },
        0x88 => Instr::ConvOvf { to: ConvTo::U4, unsigned: true },
        0x89 => Instr::ConvOvf { to: ConvTo::U8, unsigned: true },
        0x8A => Instr::ConvOvf { to: ConvTo::I, unsigned: true },
        0x8B => Instr::ConvOvf { to: ConvTo::U, unsigned: true },
        0x81 => Instr::StObj(r.token()?),
        0x8C => Instr::Box(r.token()?),
        0x8D => Instr::NewArr(r.token()?),
        0x8E => Instr::LdLen,
        0x8F => Instr::LdElemA(r.token()?),
        0x90..=0x98 => Instr::LdElem(None),
        0x99 => Instr::LdElem(None), // ldelem.r8
        0x9A => Instr::LdElem(None), // ldelem.ref
        0x9B..=0xA1 => Instr::StElem(None),
        0xA2 => Instr::StElem(None),
        0xA3 => Instr::LdElem(Some(r.token()?)),
        0xA4 => Instr::StElem(Some(r.token()?)),
        0xA5 => Instr::UnboxAny(r.token()?),
        // III.1.2.1's one-byte table, read off the spec rather than remembered: 0xB3..0xBA
        // are `conv.ovf.i1` through `conv.ovf.u8`, 0xD4/0xD5 `conv.ovf.i`/`.u`, and the
        // checked arithmetic is 0xD6..0xDB. An earlier table here had `add.ovf` at 0xB3,
        // which named the wrong opcode in a refusal -- exactly the failure a named refusal
        // exists to avoid, and one no test caught because both were refused.
        0xB3 => Instr::ConvOvf { to: ConvTo::I1, unsigned: false },
        0xB4 => Instr::ConvOvf { to: ConvTo::U1, unsigned: false },
        0xB5 => Instr::ConvOvf { to: ConvTo::I2, unsigned: false },
        0xB6 => Instr::ConvOvf { to: ConvTo::U2, unsigned: false },
        0xB7 => Instr::ConvOvf { to: ConvTo::I4, unsigned: false },
        0xB8 => Instr::ConvOvf { to: ConvTo::U4, unsigned: false },
        0xB9 => Instr::ConvOvf { to: ConvTo::I8, unsigned: false },
        0xBA => Instr::ConvOvf { to: ConvTo::U8, unsigned: false },
        0xC2 => Instr::Unsupported { byte: 0xC2, name: "refanyval" },
        0xC3 => Instr::Unsupported { byte: 0xC3, name: "ckfinite" },
        0xC6 => Instr::Unsupported { byte: 0xC6, name: "mkrefany" },
        0xD4 => Instr::ConvOvf { to: ConvTo::I, unsigned: false },
        0xD5 => Instr::ConvOvf { to: ConvTo::U, unsigned: false },
        0xD6 => Instr::AddOvf { unsigned: false },
        0xD7 => Instr::AddOvf { unsigned: true },
        0xD8 => Instr::MulOvf { unsigned: false },
        0xD9 => Instr::MulOvf { unsigned: true },
        0xDA => Instr::SubOvf { unsigned: false },
        0xDB => Instr::SubOvf { unsigned: true },
        0xDC => Instr::EndFinally,
        0xDD => Instr::Leave(r.i32()?),
        0xDE => Instr::Leave(r.i8()? as i32),
        0xD0 => Instr::LdToken(r.token()?),
        0xD1 => Instr::Conv(ConvTo::U2),
        0xD2 => Instr::Conv(ConvTo::U1),
        0xD3 => Instr::Conv(ConvTo::I),
        0xDF => Instr::StInd(Some(ConvTo::I)),
        0xE0 => Instr::Conv(ConvTo::U),
        0xFE => {
            let second = r.u8()?;
            match second {
                0x01 => Instr::Ceq,
                0x02 => Instr::Cgt { unsigned: false },
                0x03 => Instr::Cgt { unsigned: true },
                0x04 => Instr::Clt { unsigned: false },
                0x05 => Instr::Clt { unsigned: true },
                0x09 => Instr::LdArg(r.u16()?),
                0x0A => Instr::LdArgA(r.u16()?),
                0x0B => Instr::StArg(r.u16()?),
                0x0C => Instr::LdLoc(r.u16()?),
                0x0D => Instr::LdLocA(r.u16()?),
                0x0E => Instr::StLoc(r.u16()?),
                0x15 => Instr::InitObj(r.token()?),
                0x16 => Instr::Constrained(r.token()?),
                0x1A => Instr::Rethrow,
                0x1C => Instr::SizeOf(r.token()?),
                // The prefixes that change nothing for an interpreter: a memory-ordering
                // hint, an alignment hint, a tail-call hint, and a read-only array
                // address. Each is decoded so the instruction it prefixes is still read
                // at the right offset, and the loop steps over it.
                0x12 => Instr::Unaligned(r.u8()?),
                0x13 => Instr::Volatile,
                0x14 => Instr::Tail,
                0x1E => Instr::Readonly,
                // Named, every one, because `fe-prefixed (0xfe16)` reached a user's
                // watch window through a `Lazy<T>` getter and its hex is masked in a
                // capture, so the recorded refusal could not even say which opcode.
                0x00 => Instr::Unsupported { byte: 0xFE00, name: "arglist" },
                0x06 => Instr::LdFtn(r.token()?),
                0x07 => Instr::LdVirtFtn(r.token()?),
                0x0F => Instr::LocAlloc,
                0x11 => Instr::Unsupported { byte: 0xFE11, name: "endfilter" },
                0x17 => Instr::Unsupported { byte: 0xFE17, name: "cpblk" },
                0x18 => Instr::Unsupported { byte: 0xFE18, name: "initblk" },
                0x19 => {
                    r.u8()?;
                    Instr::Unsupported { byte: 0xFE19, name: "no." }
                }
                0x1D => Instr::Unsupported { byte: 0xFE1D, name: "refanytype" },
                other => Instr::Unsupported { byte: 0xFE00 | other as u16, name: "fe-prefixed" },
            }
        }
        other => Instr::Unsupported { byte: other as u16, name: "opcode" },
    };
    Ok(Decoded { offset, next: r.pos as u32, instr })
}

struct Reader<'a> {
    il: &'a [u8],
    pos: usize,
    start: u32,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.pos + n;
        if end > self.il.len() {
            return Err(DecodeError {
                offset: self.start,
                message: "the instruction runs past the end of the method body".to_string(),
            });
        }
        let slice = &self.il[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }

    fn i8(&mut self) -> Result<i8, DecodeError> {
        Ok(self.take(1)?[0] as i8)
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> Result<i32, DecodeError> {
        Ok(self.u32()? as i32)
    }

    fn u64(&mut self) -> Result<u64, DecodeError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    fn i64(&mut self) -> Result<i64, DecodeError> {
        Ok(self.u64()? as i64)
    }

    fn token(&mut self) -> Result<Token, DecodeError> {
        Ok(Token(self.u32()?))
    }
}

/// The exception constructor, when `il` can only end by throwing a new exception: every
/// instruction runs in order, none returns, branches or leaves, and the last two are `newobj
/// <ctor>; throw`.
///
/// This is the IL half of recognising a JIT placeholder -- a CoreLib `[Intrinsic]` whose real
/// body the runtime supplies at compile time; the caller checks the attribute. Two shapes
/// exist and both must be caught: `newobj; throw` alone (`Unsafe.AsPointer`), and the same
/// preceded by `typeof(T).ToString();`, which CoreLib writes into `Unsafe.Add`,
/// `ReadUnaligned` and `WriteUnaligned` "for the type token used by the actual method body".
/// Measured 2026-09-24: the second shape slipped past an exact six-byte match, and every
/// string indexer (`String.get_Chars` -> `Unsafe.Add`) ran it; only an unrelated wall inside
/// `typeof(T).ToString()` stood between that and "threw PlatformNotSupportedException".
/// A body with a branch or a `ret` anywhere is not claimed: it has a way not to throw.
pub fn throws_unconditionally(il: &[u8]) -> Option<Token> {
    let mut offset = 0u32;
    let mut last_two: [Option<Instr>; 2] = [None, None];
    while (offset as usize) < il.len() {
        let decoded = decode(il, offset).ok()?;
        match decoded.instr {
            Instr::Ret
            | Instr::Br(_)
            | Instr::BrTrue(_)
            | Instr::BrFalse(_)
            | Instr::Beq(_)
            | Instr::Bne(_)
            | Instr::Bge { .. }
            | Instr::Bgt { .. }
            | Instr::Ble { .. }
            | Instr::Blt { .. }
            | Instr::Switch(_)
            | Instr::Leave(_)
            | Instr::EndFinally
            | Instr::Rethrow => return None,
            _ => {}
        }
        last_two = [last_two[1].take(), Some(decoded.instr)];
        offset = decoded.next;
    }
    match last_two {
        [Some(Instr::NewObj(ctor)), Some(Instr::Throw)] => Some(ctor),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_placeholder_body_is_newobj_then_throw_with_or_without_a_type_token_before_it() {
        // newobj 0x0A000010; throw -- `Unsafe.AsPointer`
        let bare = [0x73, 0x10, 0x00, 0x00, 0x0A, 0x7A];
        assert_eq!(throws_unconditionally(&bare), Some(Token(0x0A00_0010)));
        // ldtoken !!0; call GetTypeFromHandle; callvirt ToString; pop; newobj; throw
        // -- `Unsafe.Add`, the shape the exact six-byte match missed
        let mut with_token = vec![0xD0, 0x01, 0x00, 0x00, 0x1B, 0x28, 0x02, 0x00, 0x00, 0x0A, 0x6F, 0x03, 0x00, 0x00, 0x0A, 0x26];
        with_token.extend_from_slice(&bare);
        assert_eq!(throws_unconditionally(&with_token), Some(Token(0x0A00_0010)));
    }

    #[test]
    fn a_body_that_can_return_or_branch_is_not_a_placeholder() {
        // ldarg.0; brtrue.s +6; newobj; throw; ldc.i4.1; ret
        let guarded = [0x02, 0x2D, 0x06, 0x73, 0x10, 0x00, 0x00, 0x0A, 0x7A, 0x17, 0x2A];
        assert_eq!(throws_unconditionally(&guarded), None);
        // ldc.i4.1; ret
        assert_eq!(throws_unconditionally(&[0x17, 0x2A]), None);
        // ldarg.0; throw -- rethrowing a value it was given is not building one
        assert_eq!(throws_unconditionally(&[0x02, 0x7A]), None);
    }


    #[test]
    fn the_short_load_constants_cover_minus_one_to_eight() {
        assert_eq!(decode(&[0x15], 0).unwrap().instr, Instr::LdcI4(-1));
        assert_eq!(decode(&[0x16], 0).unwrap().instr, Instr::LdcI4(0));
        assert_eq!(decode(&[0x1E], 0).unwrap().instr, Instr::LdcI4(8));
    }

    #[test]
    fn a_token_operand_is_read_little_endian() {
        // ldfld 0x04000001
        let d = decode(&[0x7B, 0x01, 0x00, 0x00, 0x04], 0).unwrap();
        assert_eq!(d.instr, Instr::LdFld(Token(0x0400_0001)));
        assert_eq!(d.next, 5);
    }

    #[test]
    fn a_branch_offset_is_relative_to_the_next_instruction() {
        // br.s +3 at offset 0: the target is 2 + 3
        let d = decode(&[0x2B, 0x03], 0).unwrap();
        assert_eq!(d.instr, Instr::Br(3));
        assert_eq!(d.next, 2);
    }

    #[test]
    fn an_unknown_opcode_is_named_rather_than_guessed() {
        assert!(matches!(decode(&[0xF0], 0).unwrap().instr, Instr::Unsupported { .. }));
    }

    #[test]
    fn a_truncated_operand_is_an_error_not_a_panic() {
        let err = decode(&[0x20, 0x01], 0).unwrap_err();
        assert!(err.message.contains("past the end"));
    }

    /// The bytes the table used to get wrong, pinned to the spec.
    #[test]
    fn checked_arithmetic_and_overflow_conversions_sit_where_the_spec_puts_them() {
        assert_eq!(decode(&[0xD6], 0).unwrap().instr, Instr::AddOvf { unsigned: false });
        assert_eq!(decode(&[0xDA], 0).unwrap().instr, Instr::SubOvf { unsigned: false });
        assert_eq!(decode(&[0xB3], 0).unwrap().instr, Instr::ConvOvf { to: ConvTo::I1, unsigned: false });
        assert_eq!(decode(&[0xB7], 0).unwrap().instr, Instr::ConvOvf { to: ConvTo::I4, unsigned: false });
        assert_eq!(decode(&[0x84], 0).unwrap().instr, Instr::ConvOvf { to: ConvTo::I4, unsigned: true });
        assert_eq!(decode(&[0x4A], 0).unwrap().instr, Instr::LdInd(Some(ConvTo::I4)));
        assert_eq!(decode(&[0x50], 0).unwrap().instr, Instr::LdInd(None));
        assert_eq!(decode(&[0xDF], 0).unwrap().instr, Instr::StInd(Some(ConvTo::I)));
    }

    #[test]
    fn the_two_byte_prefix_decodes() {
        assert_eq!(decode(&[0xFE, 0x01], 0).unwrap().instr, Instr::Ceq);
        assert_eq!(decode(&[0xFE, 0x04], 0).unwrap().instr, Instr::Clt { unsigned: false });
        // ldftn 0x06000012, ldvirtftn 0x0A000003: a token operand each, six bytes long.
        let d = decode(&[0xFE, 0x06, 0x12, 0x00, 0x00, 0x06], 0).unwrap();
        assert_eq!((d.instr, d.next), (Instr::LdFtn(Token(0x0600_0012)), 6));
        assert_eq!(decode(&[0xFE, 0x07, 0x03, 0x00, 0x00, 0x0A], 0).unwrap().instr, Instr::LdVirtFtn(Token(0x0A00_0003)));
    }
}
