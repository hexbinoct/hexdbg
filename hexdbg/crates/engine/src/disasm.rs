//! The JIT's native code for the managed methods a stop can name, decoded: DAP's
//! `disassemble`, and the native instruction pointer a frame carries
//! (`instructionPointerReference`), `ROADMAP.md` §4E.
//!
//! **Only code the engine can name is decoded.** CoreCLR's ICorDebug has no lookup from an
//! address to the method containing it: `ICorDebugProcess6::GetCode` is the interface that
//! would answer it, and `CordbProcess` does not implement `ICorDebugProcess6` (read in
//! `coreclr/debug/di/rspriv.h`, v10.0.13). So the code known at a stop is what is reachable
//! from a method: every frame of the walked threads (`ICorDebugFrame::GetCode` on the native
//! frame, its chunks from `ICorDebugCode2::GetCodeChunks`, so a method split into hot and cold
//! code is two regions), and, to name what a call lands in, the methods those frames' IL
//! calls ([`CodeIndex::add_callees`]). Every other byte is answered as an invalid row (`??`,
//! one per byte, at its own address), as DAP asks of an adapter that cannot resolve an
//! instruction: x86 cannot be decoded backwards from an arbitrary address, and decoding from
//! a guessed start shows instructions the processor never runs.
//!
//! **A call is named only where it provably lands.** The target is followed through the
//! memory the program holds -- an indirect call's cell, then a precode's `jmp` and its cell
//! (at most [`HOPS`] jumps) -- and named only when it arrives exactly at the entry of a
//! method the index holds. Nothing is inferred from the IL's call tokens beyond which
//! methods to look up.
//!
//! The bytes are read with `ICorDebugProcess::ReadMemory`, which hides the debugger's own
//! breakpoint patches, so a breakpoint's `int3` is shown as the instruction it replaced.
//!
//! x64 is decoded by iced-x86 (Intel syntax), arm64 by yaxpeax-arm. Built on linux-x64; the
//! arm64 path first ran live on osx-arm64 (2026-10-25), where calls go through registers
//! (`decode_arm64`).

use std::collections::{HashMap, HashSet};

use icordebug::*;

use crate::frames::FrameInfo;
use crate::module::Modules;
use crate::{Error, Result};

/// The most rows one `disassemble` answers. VS Code's view asks for 400 at a time.
pub const MAX_INSTRUCTIONS: usize = 100_000;

/// How many jumps a call's target is followed through looking for a method entry: an
/// indirect call's cell, a precode's `jmp [rip+x]`, and one more for luck.
const HOPS: usize = 4;

/// One row of a `disassemble` answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instruction {
    pub address: u64,
    /// The instruction's bytes; empty on a row the engine cannot decode.
    pub bytes: Vec<u8>,
    /// The instruction, Intel syntax on x64; `??` where nothing could be decoded. A call
    /// that lands on a method this stop can name ends `; Ns.Type.Method(...)`.
    pub text: String,
    /// The method the instruction belongs to (DAP's `symbol`: the name at this location).
    pub symbol: Option<String>,
    pub source: Option<String>,
    pub source_reference: Option<u32>,
    /// The source span of the sequence point the instruction's IL offset falls in; 0 when
    /// it has none (prolog, epilog, a hidden point, a method without symbols).
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    /// Nothing the engine can decode is here.
    pub invalid: bool,
}

impl Instruction {
    fn unknown(address: u64) -> Self {
        Instruction { address, bytes: Vec::new(), text: "??".into(), symbol: None, source: None, source_reference: None, line: 0, column: 0, end_line: 0, end_column: 0, invalid: true }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arch {
    X64,
    Arm64,
}

impl Arch {
    /// The debuggee's architecture: the engine debugs a process on its own machine, through
    /// the dbgshim and DBI built for it.
    pub(crate) fn host() -> Option<Arch> {
        if cfg!(target_arch = "x86_64") {
            Some(Arch::X64)
        } else if cfg!(target_arch = "aarch64") {
            Some(Arch::Arm64)
        } else {
            None
        }
    }

    fn max_len(self) -> usize {
        match self {
            Arch::X64 => 15,
            Arch::Arm64 => 4,
        }
    }

    /// How many bytes at a call's target are read for the jump a precode makes.
    fn precode_len(self) -> usize {
        match self {
            Arch::X64 => 15,
            Arch::Arm64 => 16,
        }
    }
}

/// Where a call or a jump goes, as decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// To this address.
    Direct(u64),
    /// To the address held in the pointer-sized cell at this address.
    Through(u64),
}

/// One instruction as the decoder read it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Decoded {
    address: u64,
    len: u32,
    text: String,
    invalid: bool,
    /// A call's target.
    call: Option<Target>,
    /// An unconditional jump's target: how a precode is followed.
    jump: Option<Target>,
}

/// Decode `bytes`, which start at `start`, to the end. An undecodable instruction is a row
/// of its own, and decoding resumes after it.
fn decode(arch: Arch, start: u64, bytes: &[u8]) -> Vec<Decoded> {
    match arch {
        Arch::X64 => decode_x64(start, bytes),
        Arch::Arm64 => decode_arm64(start, bytes),
    }
}

fn decode_x64(start: u64, bytes: &[u8]) -> Vec<Decoded> {
    use iced_x86::{Decoder, DecoderOptions, Formatter, IntelFormatter, Mnemonic, OpKind, Register};
    let mut decoder = Decoder::with_ip(64, bytes, start, DecoderOptions::NONE);
    let mut formatter = IntelFormatter::new();
    formatter.options_mut().set_hex_prefix("0x");
    formatter.options_mut().set_hex_suffix("");
    formatter.options_mut().set_uppercase_hex(false);
    formatter.options_mut().set_space_after_operand_separator(true);
    formatter.options_mut().set_branch_leading_zeros(false);
    let mut out = Vec::new();
    let mut instr = iced_x86::Instruction::default();
    while decoder.can_decode() {
        let position = decoder.position();
        decoder.decode_out(&mut instr);
        let address = start + position as u64;
        if instr.is_invalid() {
            // One byte, and decoding resumes at the next: the decoder's own length for an
            // invalid instruction says where it gave up, not where the next one starts.
            out.push(Decoded { address, len: 1, text: "??".into(), invalid: true, call: None, jump: None });
            let _ = decoder.set_position(position + 1);
            decoder.set_ip(address + 1);
            continue;
        }
        let mut text = String::new();
        formatter.format(&instr, &mut text);
        let target = || match instr.op0_kind() {
            OpKind::NearBranch64 | OpKind::NearBranch32 | OpKind::NearBranch16 => Some(Target::Direct(instr.near_branch_target())),
            OpKind::Memory if instr.is_ip_rel_memory_operand() => Some(Target::Through(instr.ip_rel_memory_address())),
            OpKind::Memory if instr.memory_base() == Register::None && instr.memory_index() == Register::None => Some(Target::Through(instr.memory_displacement64())),
            _ => None,
        };
        let (call, jump) = match instr.mnemonic() {
            Mnemonic::Call => (target(), None),
            Mnemonic::Jmp => (None, target()),
            _ => (None, None),
        };
        out.push(Decoded { address, len: instr.len() as u32, text, invalid: false, call, jump });
    }
    out
}

/// What a general-purpose register is known to hold, within a straight run of code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// This address, built by `movz`/`movk`, `adr`/`adrp` and `add`.
    Address(u64),
    /// The pointer loaded from the cell at this address (`ldr` from a known address).
    Cell(u64),
}

/// arm64 calls and jumps to a register: the JIT builds an indirection cell's address
/// (`movz`/`movk`, or `adrp` and `add`), loads it, and `blr`s the register; a precode loads
/// a literal and `br`s. So each register's known value is followed through the run, and
/// forgotten at any other write to it, at a call (the callee may change any) and at a branch
/// (code after one may be reached from elsewhere). Measured 2026-10-25 (osx-arm64, .NET
/// 10.0.11): `mov x2, #0x7330; movk x2, #0xe34, lsl #16; movk x2, #0x1, lsl #32;
/// ldr x2, [x2]; blr x2` for a call to a method jitted before it.
fn decode_arm64(start: u64, bytes: &[u8]) -> Vec<Decoded> {
    use yaxpeax_arch::{Decoder, U8Reader};
    use yaxpeax_arm::armv8::a64::{InstDecoder, Opcode, Operand, SizeCode};
    let decoder = InstDecoder::default();
    let mut out = Vec::new();
    let mut held: [Option<Held>; 32] = [None; 32];
    let x = |op: &Operand| match *op {
        Operand::Register(SizeCode::X, r) | Operand::RegisterOrSP(SizeCode::X, r) if r < 31 => Some(r as usize),
        _ => None,
    };
    for (i, word) in bytes.chunks(4).enumerate() {
        let address = start + 4 * i as u64;
        if word.len() < 4 {
            for (j, _) in word.iter().enumerate() {
                out.push(Decoded { address: address + j as u64, len: 1, text: "??".into(), invalid: true, call: None, jump: None });
            }
            break;
        }
        match decoder.decode(&mut U8Reader::new(word)) {
            Ok(inst) => {
                let ops = &inst.operands;
                let relative = match ops[0] {
                    Operand::PCOffset(offset) => Some(Target::Direct(address.wrapping_add_signed(offset))),
                    _ => None,
                };
                let through = |held: &[Option<Held>; 32]| match x(&ops[0]).and_then(|r| held[r]) {
                    Some(Held::Address(a)) => Some(Target::Direct(a)),
                    Some(Held::Cell(c)) => Some(Target::Through(c)),
                    None => None,
                };
                let (call, jump) = match inst.opcode {
                    Opcode::BL => (relative, None),
                    Opcode::B => (None, relative),
                    Opcode::BLR => (through(&held), None),
                    Opcode::BR => (None, through(&held)),
                    _ => (None, None),
                };
                // What this instruction leaves in its destination, when it is followed.
                let dest = x(&ops[0]);
                let value = match (inst.opcode, ops[1], ops[2]) {
                    (Opcode::MOVZ, Operand::ImmShift(imm, shift), _) => Some(Held::Address((imm as u64) << shift)),
                    (Opcode::MOVK, Operand::ImmShift(imm, shift), _) => match dest.and_then(|r| held[r]) {
                        Some(Held::Address(a)) => Some(Held::Address((a & !(0xFFFFu64 << shift)) | ((imm as u64) << shift))),
                        _ => None,
                    },
                    (Opcode::ADR, Operand::PCOffset(offset), _) => Some(Held::Address(address.wrapping_add_signed(offset))),
                    (Opcode::ADRP, Operand::PCOffset(offset), _) => Some(Held::Address((address & !0xFFF).wrapping_add_signed(offset))),
                    (Opcode::ADD, base, Operand::Immediate(imm)) => match x(&base).and_then(|r| held[r]) {
                        Some(Held::Address(a)) => Some(Held::Address(a.wrapping_add(imm as u64))),
                        _ => None,
                    },
                    (Opcode::ADD, base, Operand::ImmShift(imm, shift)) => match x(&base).and_then(|r| held[r]) {
                        Some(Held::Address(a)) => Some(Held::Address(a.wrapping_add((imm as u64) << shift))),
                        _ => None,
                    },
                    (Opcode::LDR, Operand::PCOffset(offset), _) => Some(Held::Cell(address.wrapping_add_signed(offset))),
                    (Opcode::LDR, Operand::RegPreIndex(base, offset, false), _) => match held.get(base as usize).copied().flatten() {
                        Some(Held::Address(a)) => Some(Held::Cell(a.wrapping_add_signed(offset as i64))),
                        _ => None,
                    },
                    _ => None,
                };
                let branch = matches!(inst.opcode, Opcode::B | Opcode::BR | Opcode::Bcc(_) | Opcode::CBZ | Opcode::CBNZ | Opcode::TBZ | Opcode::TBNZ | Opcode::RET);
                if branch || call.is_some() || matches!(inst.opcode, Opcode::BL | Opcode::BLR) {
                    held = [None; 32];
                } else {
                    // Any other write forgets the register; the second operand too, for the
                    // instructions that write two (`ldp`) -- forgetting a source is only lost
                    // knowledge, never a wrong answer.
                    for op in &ops[..2] {
                        if let Operand::Register(_, r) | Operand::RegisterOrSP(_, r) = *op {
                            if (r as usize) < 32 {
                                held[r as usize] = None;
                            }
                        }
                    }
                    if let (Some(r), Some(v)) = (dest, value) {
                        held[r] = Some(v);
                    }
                }
                out.push(Decoded { address, len: 4, text: inst.to_string(), invalid: false, call, jump });
            }
            Err(_) => {
                held = [None; 32];
                out.push(Decoded { address, len: 4, text: "??".into(), invalid: true, call: None, jump: None });
            }
        }
    }
    out
}

/// A run of one method's native code, decoded.
struct Region {
    start: u64,
    end: u64,
    /// Index into [`CodeIndex::methods`].
    method: usize,
    rows: Vec<Decoded>,
}

/// A slot of the answer: a decoded row of a region, or a byte nothing names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Row { region: usize, row: usize },
    Unknown(u64),
}

/// The rows from `instruction_offset` to `instruction_offset + count` around `anchor`
/// (row 0 is the one containing it), over `regions` sorted by start and disjoint.
fn window(regions: &[Region], anchor: u64, instruction_offset: i64, count: usize) -> Vec<Slot> {
    let containing = |at: u64| regions.iter().position(|r| r.start <= at && at < r.end);
    // Row 0 starts where the instruction containing the anchor starts.
    let anchor = match containing(anchor) {
        Some(r) => regions[r].rows.iter().rev().find(|d| d.address <= anchor).map_or(anchor, |d| d.address),
        None => anchor,
    };
    let mut out = Vec::with_capacity(count);
    if instruction_offset < 0 {
        let wanted = instruction_offset.unsigned_abs() as usize;
        let mut back = Vec::with_capacity(wanted);
        let mut at = anchor;
        while back.len() < wanted && at > 0 {
            match containing(at - 1) {
                Some(r) => {
                    for (i, d) in regions[r].rows.iter().enumerate().rev() {
                        if d.address < at && back.len() < wanted {
                            back.push(Slot::Row { region: r, row: i });
                        }
                    }
                    at = regions[r].start;
                }
                None => {
                    at -= 1;
                    back.push(Slot::Unknown(at));
                }
            }
        }
        // Short of the start of the address space: the rows before it do not exist.
        out.extend(std::iter::repeat_n(Slot::Unknown(0), wanted - back.len()).take(count));
        out.extend(back.into_iter().rev().take(count - out.len()));
    }
    let skip = instruction_offset.max(0) as usize;
    let mut seen = 0usize;
    let mut at = Some(anchor);
    while out.len() < count {
        let Some(here) = at else {
            out.push(Slot::Unknown(u64::MAX));
            continue;
        };
        match containing(here) {
            Some(r) => {
                for (i, d) in regions[r].rows.iter().enumerate() {
                    if d.address >= here && out.len() < count {
                        if seen >= skip {
                            out.push(Slot::Row { region: r, row: i });
                        }
                        seen += 1;
                    }
                }
                at = Some(regions[r].end);
            }
            None => {
                if seen >= skip {
                    out.push(Slot::Unknown(here));
                }
                seen += 1;
                at = here.checked_add(1);
            }
        }
    }
    out
}

/// A method's native code: its chunks, in the order the method's native offsets run
/// through them, and the IL-to-native map those offsets index.
pub(crate) struct MethodCode {
    pub(crate) code: ComPtr<ICorDebugCode>,
    pub(crate) name: String,
    pub(crate) module: Option<usize>,
    pub(crate) token: u32,
    pub(crate) chunks: Vec<(u64, u32)>,
    map: Vec<COR_DEBUG_IL_TO_NATIVE_MAP>,
}

impl MethodCode {
    pub(crate) fn read(code: ComPtr<ICorDebugCode>, name: String, module: Option<usize>, token: u32) -> Result<Self> {
        let mut is_il = 0i32;
        com_call!(code, IsIL, &mut is_il)?;
        if is_il != 0 {
            return Err(Error::Message("the code is IL, not native".into()));
        }
        let chunks = chunks(&code)?;
        let mut n = 0u32;
        let mut map = Vec::new();
        if com_call!(code, GetILToNativeMapping, 0, &mut n, std::ptr::null_mut()).is_ok() && n > 0 {
            map = vec![COR_DEBUG_IL_TO_NATIVE_MAP { ilOffset: 0, nativeStartOffset: 0, nativeEndOffset: 0 }; n as usize];
            let mut got = 0u32;
            com_call!(code, GetILToNativeMapping, n, &mut got, map.as_mut_ptr())?;
            map.truncate(got as usize);
        }
        Ok(MethodCode { code, name, module, token, chunks, map })
    }

    /// The method's native offset of `address`: offsets run through the hot chunk, then
    /// the cold one.
    pub(crate) fn offset_of(&self, address: u64) -> Option<u32> {
        let mut base = 0u32;
        for &(start, len) in &self.chunks {
            if start <= address && address < start + len as u64 {
                return Some(base + (address - start) as u32);
            }
            base += len;
        }
        None
    }

    /// The IL offset the instruction at native offset `offset` was generated for; `None`
    /// in the prolog, the epilog, or code the map does not cover.
    fn il_offset(&self, offset: u32) -> Option<u32> {
        self.map
            .iter()
            .filter(|m| m.nativeStartOffset <= offset && offset < m.nativeEndOffset)
            .map(|m| m.ilOffset)
            .find(|&il| il != NO_MAPPING && il != PROLOG && il != EPILOG)
    }
}

/// A native code object's chunks: hot, then cold.
fn chunks(code: &ComPtr<ICorDebugCode>) -> Result<Vec<(u64, u32)>> {
    if let Ok(code2) = code.cast::<ICorDebugCode2>() {
        let mut n = 0u32;
        if com_call!(code2, GetCodeChunks, 0, &mut n, std::ptr::null_mut()).is_ok() && n > 0 {
            let mut buf = vec![CodeChunkInfo { startAddr: 0, length: 0 }; n as usize];
            let mut got = 0u32;
            com_call!(code2, GetCodeChunks, n, &mut got, buf.as_mut_ptr())?;
            let out: Vec<(u64, u32)> = buf.iter().take(got as usize).filter(|c| c.length > 0).map(|c| (c.startAddr, c.length)).collect();
            if !out.is_empty() {
                return Ok(out);
            }
        }
    }
    let mut start = 0u64;
    let mut size = 0u32;
    com_call!(code, GetAddress, &mut start)?;
    com_call!(code, GetSize, &mut size)?;
    Ok(vec![(start, size)])
}

/// A frame's native code, when it has some (an IL frame of jitted code does).
pub(crate) fn frame_code(frame: &ComPtr<ICorDebugFrame>) -> Option<ComPtr<ICorDebugCode>> {
    let native = frame.cast::<ICorDebugNativeFrame>().ok()?;
    let code = com_get!(native, base.GetCode => ICorDebugCode).ok()?;
    let mut is_il = 1i32;
    com_call!(code, IsIL, &mut is_il).ok()?;
    (is_il == 0).then_some(code)
}

/// A frame's native instruction pointer: the next instruction to run in the top frame, the
/// return address in every other. The frame's native offset (`ICorDebugNativeFrame::GetIP`)
/// placed in its code's chunks.
pub(crate) fn native_ip(frame: &ComPtr<ICorDebugFrame>) -> Option<u64> {
    let native = frame.cast::<ICorDebugNativeFrame>().ok()?;
    let mut offset = 0u32;
    com_call!(native, GetIP, &mut offset).ok()?;
    let code = frame_code(frame)?;
    address_in(&chunks(&code).ok()?, offset)
}

/// The address of native offset `offset` in code laid out in `chunks`.
fn address_in(chunks: &[(u64, u32)], offset: u32) -> Option<u64> {
    let mut base = 0u32;
    for &(start, len) in chunks {
        if offset < base + len {
            return Some(start + (offset - base) as u64);
        }
        base += len;
    }
    None
}

/// The native offsets of the instruction at a frame's IP, `[start, end)`: the range a step
/// of one instruction runs until the thread leaves.
pub(crate) fn instruction_range(process: &ComPtr<ICorDebugProcess>, frame: &ComPtr<ICorDebugFrame>) -> Result<(u32, u32)> {
    let arch = Arch::host().ok_or_else(|| Error::Message("instructions are decoded on x64 and arm64 only".into()))?;
    let native = frame.cast::<ICorDebugNativeFrame>().map_err(|_| Error::Message("the frame has no native code to step through".into()))?;
    let mut offset = 0u32;
    com_call!(native, GetIP, &mut offset)?;
    let code = frame_code(frame).ok_or_else(|| Error::Message("the frame has no native code to step through".into()))?;
    let chunks = chunks(&code)?;
    let at = address_in(&chunks, offset).ok_or_else(|| Error::Message(format!("native offset 0x{offset:x} is outside the frame's code")))?;
    let end_of_chunk = chunks.iter().find(|&&(s, l)| s <= at && at < s + l as u64).map(|&(s, l)| s + l as u64).unwrap_or(at);
    let len = (end_of_chunk - at).min(arch.max_len() as u64) as usize;
    let bytes = read_exact(process, at, len).ok_or_else(|| Error::Message(format!("the instruction at 0x{at:x} cannot be read")))?;
    let first = decode(arch, at, &bytes).into_iter().next().filter(|d| !d.invalid).ok_or_else(|| Error::Message(format!("the bytes at 0x{at:x} do not decode as an instruction")))?;
    Ok((offset, offset + first.len))
}

/// The native code a stop knows, by method.
#[derive(Default)]
pub(crate) struct CodeIndex {
    pub(crate) methods: Vec<MethodCode>,
    by_entry: HashMap<u64, usize>,
    /// Methods whose callees have been looked up.
    expanded: HashSet<usize>,
}

impl CodeIndex {
    /// Every frame of `frames` that has native code.
    pub(crate) fn of_frames<'a>(frames: impl IntoIterator<Item = &'a FrameInfo>) -> Self {
        let mut index = CodeIndex::default();
        for f in frames {
            if let Some(code) = frame_code(&f.frame) {
                index.add(code, || f.name.clone(), f.module, f.method_token);
            }
        }
        index
    }

    /// Add a method's native code, once (by its entry address).
    fn add(&mut self, code: ComPtr<ICorDebugCode>, name: impl FnOnce() -> String, module: Option<usize>, token: u32) -> Option<usize> {
        let chunks = chunks(&code).ok()?;
        let entry = chunks.first()?.0;
        if let Some(&i) = self.by_entry.get(&entry) {
            return Some(i);
        }
        let method = MethodCode::read(code, name(), module, token).ok()?;
        self.methods.push(method);
        self.by_entry.insert(entry, self.methods.len() - 1);
        Some(self.methods.len() - 1)
    }

    /// The method whose code contains `address`.
    fn containing(&self, address: u64) -> Option<&MethodCode> {
        self.methods.iter().find(|m| m.offset_of(address).is_some())
    }

    /// Every known method's callees, for a request that may name any address the
    /// disassembly showed (`setInstructionBreakpoints`).
    pub(crate) fn add_all_callees(&mut self, modules: &Modules) {
        for m in 0..self.methods.len() {
            self.add_callees(m, modules);
        }
    }

    /// Where an instruction breakpoint at `address` goes: the native code of the method
    /// containing it and the instruction's native offset, when `address` is the first
    /// byte of an instruction as the method's code decodes.
    pub(crate) fn site(&self, process: &ComPtr<ICorDebugProcess>, address: u64) -> std::result::Result<crate::breakpoints::NativeSite, String> {
        let method = self.containing(address).ok_or_else(|| format!("0x{address:x} is not in the code of a method this stop can name"))?;
        let arch = Arch::host().ok_or("instructions are decoded on x64 and arm64 only")?;
        let &(start, len) = method.chunks.iter().find(|&&(s, l)| s <= address && address < s + l as u64).expect("containing");
        let bytes = read_exact(process, start, len as usize).ok_or_else(|| format!("the code of {} cannot be read", method.name))?;
        if !decode(arch, start, &bytes).iter().any(|d| d.address == address && !d.invalid) {
            return Err(format!("0x{address:x} is not the first byte of an instruction of {}", method.name));
        }
        let offset = method.offset_of(address).expect("containing");
        Ok(crate::breakpoints::NativeSite { code: method.code.clone(), offset, method: method.name.clone() })
    }

    /// Add the jitted code of every method `method`'s IL calls, so a call that lands on one
    /// can be named. A call token is resolved to the methods it may mean -- a `MethodDef`, a
    /// `MethodSpec`'s method, a `MemberRef` to every method of that name on the named type
    /// (by full name, in the loaded modules) -- which is only which code to look at: a
    /// call is named by where it lands, never by its token. A method not yet jitted has no
    /// code, and a call to it is not named.
    fn add_callees(&mut self, method: usize, modules: &Modules) {
        if !self.expanded.insert(method) {
            return;
        }
        let Some(module_idx) = self.methods[method].module else { return };
        let Some(module) = modules.get(module_idx) else { return };
        let Ok(function) = module.function(self.methods[method].token) else { return };
        let Some(il) = il_of(&function) else { return };
        let mut tokens = Vec::new();
        let mut offset = 0u32;
        while (offset as usize) < il.len() {
            let Ok(decoded) = cil::opcode::decode(&il, offset) else { break };
            if let cil::opcode::Instr::Call(t) | cil::opcode::Instr::CallVirt(t) | cil::opcode::Instr::NewObj(t) = decoded.instr {
                if !tokens.contains(&t.0) {
                    tokens.push(t.0);
                }
            }
            offset = decoded.next;
        }
        for token in tokens {
            for (m, md) in callee_definitions(modules, module_idx, token) {
                let Some(callee) = modules.get(m) else { continue };
                let Ok(function) = callee.function(md) else { continue };
                let Ok(code) = com_get!(function, GetNativeCode => ICorDebugCode) else { continue };
                let name = || crate::frames::method_display_name(&callee.metadata, md, &[]).unwrap_or_else(|_| format!("<method 0x{md:08x}>"));
                self.add(code, name, Some(m), md);
            }
        }
    }
}

/// The method definitions a call token may mean: (module, MethodDef).
fn callee_definitions(modules: &Modules, module_idx: usize, token: u32) -> Vec<(usize, u32)> {
    let Some(module) = modules.get(module_idx) else { return Vec::new() };
    let meta = &module.metadata;
    match token >> 24 {
        0x06 => vec![(module_idx, token)],
        0x2B => match meta.method_spec_props(token) {
            Ok((parent, _)) => callee_definitions(modules, module_idx, parent),
            Err(_) => Vec::new(),
        },
        0x0A => {
            let Ok(props) = meta.member_ref_props(token) else { return Vec::new() };
            let owner = match props.parent >> 24 {
                0x01 => meta.type_ref_full_name(props.parent),
                0x02 => meta.type_def_full_name(props.parent),
                _ => return Vec::new(),
            };
            let Ok(owner) = owner else { return Vec::new() };
            let Some((m, owner_module, td)) = modules.find_type(&owner) else { return Vec::new() };
            owner_module
                .metadata
                .enum_methods(td)
                .unwrap_or_default()
                .into_iter()
                .filter(|&md| owner_module.metadata.method_props(md).is_ok_and(|p| p.name == props.name))
                .map(|md| (m, md))
                .collect()
        }
        _ => Vec::new(),
    }
}

fn il_of(function: &ComPtr<ICorDebugFunction>) -> Option<Vec<u8>> {
    let code = com_get!(function, GetILCode => ICorDebugCode).ok()?;
    let mut size = 0u32;
    com_call!(code, GetSize, &mut size).ok()?;
    let mut il = vec![0u8; size as usize];
    let mut read = 0u32;
    com_call!(code, GetCode, 0, size, size, il.as_mut_ptr(), &mut read).ok()?;
    il.truncate(read as usize);
    Some(il)
}

/// Read `len` bytes at `address` out of the program, all or nothing.
fn read_exact(process: &ComPtr<ICorDebugProcess>, address: u64, len: usize) -> Option<Vec<u8>> {
    let read = crate::memory::read(process, address, 0, len as u64).ok()?;
    (read.data.len() == len).then_some(read.data)
}

/// DAP `disassemble`: `count` rows from row `instruction_offset` around `address + offset`.
pub(crate) fn disassemble(
    process: &ComPtr<ICorDebugProcess>,
    index: &mut CodeIndex,
    modules: &Modules,
    address: u64,
    offset: i64,
    instruction_offset: i64,
    count: usize,
) -> Result<Vec<Instruction>> {
    let anchor = crate::memory::offset_address(address, offset)?;
    if count > MAX_INSTRUCTIONS {
        return Err(Error::Message(format!("disassemble of {count} instructions refused: at most {MAX_INSTRUCTIONS} are answered at once")));
    }
    let Some(arch) = Arch::host() else {
        return Ok((0..count).map(|i| Instruction::unknown(anchor.wrapping_add(i as u64))).collect());
    };
    // Twice: the methods the first window shows have their callees added, which may
    // themselves be code the window reaches.
    let mut regions = regions(process, index, arch);
    let first = window(&regions, anchor, instruction_offset, count);
    let shown: HashSet<usize> = first.iter().filter_map(|s| if let Slot::Row { region, .. } = s { Some(regions[*region].method) } else { None }).collect();
    let known = index.methods.len();
    for m in shown {
        index.add_callees(m, modules);
    }
    let slots = if index.methods.len() == known {
        first
    } else {
        regions = self::regions(process, index, arch);
        window(&regions, anchor, instruction_offset, count)
    };
    let mut bytes_of: HashMap<usize, Vec<u8>> = HashMap::new();
    Ok(slots
        .into_iter()
        .map(|slot| match slot {
            Slot::Unknown(at) => Instruction::unknown(at),
            Slot::Row { region, row } => {
                let r = &regions[region];
                let d = &r.rows[row];
                let method = &index.methods[r.method];
                let all = bytes_of.entry(region).or_insert_with(|| read_exact(process, r.start, (r.end - r.start) as usize).unwrap_or_default());
                let at = (d.address - r.start) as usize;
                let mut text = d.text.clone();
                if let Some(name) = d.call.and_then(|t| landing(process, index, arch, t)) {
                    text = format!("{text}  ; {name}");
                }
                let mut out = Instruction {
                    address: d.address,
                    bytes: all.get(at..at + d.len as usize).map(<[u8]>::to_vec).unwrap_or_default(),
                    text,
                    symbol: Some(method.name.clone()),
                    source: None,
                    source_reference: None,
                    line: 0,
                    column: 0,
                    end_line: 0,
                    end_column: 0,
                    invalid: d.invalid,
                };
                annotate(&mut out, method, modules);
                out
            }
        })
        .collect())
}

/// Every chunk of every known method, read and decoded, sorted by address. A chunk that
/// overlaps one already taken (two code objects for the same code) is left out.
fn regions(process: &ComPtr<ICorDebugProcess>, index: &CodeIndex, arch: Arch) -> Vec<Region> {
    let mut regions: Vec<Region> = Vec::new();
    for (m, method) in index.methods.iter().enumerate() {
        for &(start, len) in &method.chunks {
            let Some(bytes) = read_exact(process, start, len as usize) else { continue };
            regions.push(Region { start, end: start + len as u64, method: m, rows: decode(arch, start, &bytes) });
        }
    }
    regions.sort_by_key(|r| r.start);
    let mut out: Vec<Region> = Vec::with_capacity(regions.len());
    for r in regions {
        if out.last().is_some_and(|last| r.start < last.end) {
            continue;
        }
        out.push(r);
    }
    out
}

/// The method a call's target arrives at the entry of, followed through the program's
/// memory: an indirect call's cell, then up to [`HOPS`] unconditional jumps (a precode).
fn landing(process: &ComPtr<ICorDebugProcess>, index: &CodeIndex, arch: Arch, target: Target) -> Option<String> {
    let cell = |at: u64| read_exact(process, at, 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
    let mut at = match target {
        Target::Direct(a) => a,
        Target::Through(c) => cell(c)?,
    };
    for _ in 0..=HOPS {
        if let Some(&m) = index.by_entry.get(&at) {
            return Some(index.methods[m].name.clone());
        }
        // x64's precode jumps in its first instruction; arm64's loads the target first
        // (`ldr x11, <literal>; br x11`), so its first few are read for the jump.
        let bytes = read_exact(process, at, arch.precode_len()).or_else(|| read_exact(process, at, arch.max_len())).or_else(|| read_exact(process, at, 4))?;
        let jump = match arch {
            Arch::X64 => decode(arch, at, &bytes).into_iter().next()?.jump,
            Arch::Arm64 => decode(arch, at, &bytes).into_iter().take_while(|d| !d.invalid && d.call.is_none()).find_map(|d| d.jump),
        };
        at = match jump? {
            Target::Direct(a) => a,
            Target::Through(c) => cell(c)?,
        };
    }
    None
}

/// The source span of the sequence point the instruction's IL offset falls in, from the
/// method's PDB: the last point at or before the IL offset, when it is not hidden.
fn annotate(row: &mut Instruction, method: &MethodCode, modules: &Modules) {
    let Some(offset) = method.offset_of(row.address) else { return };
    let Some(il) = method.il_offset(offset) else { return };
    let Some(module_idx) = method.module else { return };
    let Some(module) = modules.get(module_idx) else { return };
    let Some(pdb) = &module.pdb else { return };
    let Some(point) = pdb.sequence_points(method.token).iter().take_while(|p| p.il_offset <= il).last().copied() else { return };
    if point.hidden {
        return;
    }
    row.source = pdb.documents().get(point.document).map(|d| d.name.clone());
    row.source_reference = modules.source_reference(module_idx, point.document);
    row.line = point.start_line;
    row.column = point.start_column as u32;
    row.end_line = point.end_line;
    row.end_column = point.end_column as u32;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(start: u64, bytes: &[u8], method: usize) -> Region {
        Region { start, end: start + bytes.len() as u64, method, rows: decode(Arch::X64, start, bytes) }
    }

    fn addresses(regions: &[Region], slots: &[Slot]) -> Vec<(u64, bool)> {
        slots
            .iter()
            .map(|s| match *s {
                Slot::Row { region, row } => (regions[region].rows[row].address, true),
                Slot::Unknown(a) => (a, false),
            })
            .collect()
    }

    #[test]
    fn x64_decodes_and_finds_call_targets() {
        // push rbp; mov rbp, rsp; call rel32 (+0x10); call [rip+0x20]; jmp [rip+0]; ret
        let bytes = [0x55, 0x48, 0x8B, 0xEC, 0xE8, 0x10, 0, 0, 0, 0xFF, 0x15, 0x20, 0, 0, 0, 0xFF, 0x25, 0, 0, 0, 0, 0xC3];
        let rows = decode(Arch::X64, 0x1000, &bytes);
        let text: Vec<&str> = rows.iter().map(|d| d.text.as_str()).collect();
        assert_eq!(text, ["push rbp", "mov rbp, rsp", "call 0x1019", "call qword ptr [0x102f]", "jmp qword ptr [0x1015]", "ret"]);
        assert_eq!(rows[2].call, Some(Target::Direct(0x1019)));
        assert_eq!(rows[3].call, Some(Target::Through(0x102F)));
        assert_eq!(rows[4].jump, Some(Target::Through(0x1015)));
        assert_eq!(rows.iter().map(|d| d.len).sum::<u32>() as usize, bytes.len());
    }

    #[test]
    fn x64_an_undecodable_byte_is_a_row_of_its_own() {
        // 0x06 is `push es`, invalid in 64-bit mode; then a nop.
        let rows = decode(Arch::X64, 0x10, &[0x06, 0x90]);
        assert_eq!(rows.iter().map(|d| (d.address, d.text.as_str(), d.invalid)).collect::<Vec<_>>(), [(0x10, "??", true), (0x11, "nop", false)]);
    }

    #[test]
    fn arm64_decodes_known_encodings() {
        // nop; bl +8; b -4; ret -- arm64 is unmeasured against a live process (this box is
        // linux-x64), so this is the evidence that its decoder is wired at all.
        let bytes = [0x1F, 0x20, 0x03, 0xD5, 0x02, 0x00, 0x00, 0x94, 0xFF, 0xFF, 0xFF, 0x17, 0xC0, 0x03, 0x5F, 0xD6];
        let rows = decode(Arch::Arm64, 0x2000, &bytes);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].text, "nop");
        assert_eq!(rows[1].call, Some(Target::Direct(0x200C)));
        assert_eq!(rows[2].jump, Some(Target::Direct(0x2004)));
        assert_eq!(rows[3].text, "ret");
        assert!(rows.iter().all(|d| !d.invalid));
    }

    #[test]
    fn arm64_follows_a_call_through_a_register_to_its_cell() {
        // As the JIT emitted it on osx-arm64: mov x2, #0x7330; movk x2, #0xe34, lsl #16;
        // movk x2, #0x1, lsl #32; ldr x2, [x2]; blr x2; then a precode's ldr x11, [pc+8];
        // br x11; and a blr whose register was overwritten (add x2, x2, x3) on the way.
        let words: [u32; 10] = [0xD28E6602, 0xF2A1C682, 0xF2C00022, 0xF9400042, 0xD63F0040, 0x5800004B, 0xD61F0160, 0xD28E6602, 0x8B030042, 0xD63F0040];
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let rows = decode(Arch::Arm64, 0x3000, &bytes);
        assert_eq!(rows.iter().map(|d| d.text.as_str()).take(5).collect::<Vec<_>>(), ["mov x2, #0x7330", "movk x2, #0xe34, lsl #16", "movk x2, #0x1, lsl #32", "ldr x2, [x2]", "blr x2"]);
        assert_eq!(rows[4].call, Some(Target::Through(0x1_0E34_7330)));
        assert_eq!(rows[6].jump, Some(Target::Through(0x3014 + 8)));
        assert_eq!(rows[9].call, None, "x2 was overwritten by the add");
    }

    #[test]
    fn a_window_counts_rows_and_names_unknown_bytes_one_by_one() {
        // Two methods with a gap of two unknown bytes between them.
        let regions = [region(0x100, &[0x55, 0x48, 0x8B, 0xEC, 0xC3], 0), region(0x107, &[0x90, 0x90], 1)];
        // Around the mov (anchor in its middle): two before, four from it.
        let slots = window(&regions, 0x102, -2, 6);
        assert_eq!(addresses(&regions, &slots), [(0xFF, false), (0x100, true), (0x101, true), (0x104, true), (0x105, false), (0x106, false)]);
        // Forward past the gap into the next method.
        let slots = window(&regions, 0x104, 1, 4);
        assert_eq!(addresses(&regions, &slots), [(0x105, false), (0x106, false), (0x107, true), (0x108, true)]);
        // Backward across the gap from the second method.
        let slots = window(&regions, 0x108, -4, 4);
        assert_eq!(addresses(&regions, &slots), [(0x104, true), (0x105, false), (0x106, false), (0x107, true)]);
        // Nothing known: every row is a byte.
        let slots = window(&[], 0x50, -1, 3);
        assert_eq!(addresses(&[], &slots), [(0x4F, false), (0x50, false), (0x51, false)]);
        // Exactly `count` rows, whatever the offset.
        for offset in -10..10 {
            assert_eq!(window(&regions, 0x101, offset, 7).len(), 7);
        }
    }
}
