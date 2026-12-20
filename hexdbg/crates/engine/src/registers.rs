//! A frame's machine registers, as a `Registers` scope (DAP `presentationHint: "registers"`,
//! the hint cpptools gives its own), opt-in by `showRegisters` (2026-12-20; off by default,
//! so a session that does not ask sees the scopes it always saw).
//!
//! **Where the values come from.** `ICorDebugNativeFrame::GetRegisterSet` hands back a
//! `CordbRegisterSet` over the frame's `DebuggerREGDISPLAY` -- the leaf thread context for the
//! frame the thread is in, and for every caller the context the stack walk unwound to
//! (`di/rsthread.cpp`, `CordbNativeFrame::GetRegisterSet`). `GetRegisters` reads the general
//! registers out of it; `GetThreadContext` is the only way to the flags and the full vector
//! registers, and it fills them only for the leaf (`rsregsetcommon.cpp`: the leaf's managed
//! context is copied in when the set is `m_active`, and then the frame's REGDISPLAY written
//! over it).
//!
//! **What `GetRegistersAvailable` does not say** (read in the runtime source, v10.0.11, and
//! measured on osx-arm64): which registers a *caller* frame really has. On arm64 it is a
//! constant -- pc, sp, fp, lr, x0-x28, v0-v30, whatever the frame (`arm64/cordbregisterset.cpp`)
//! -- and on x64 it drops the integer registers only for a "quickly unwound" frame and the
//! xmm registers for every frame but the leaf (`amd64/cordbregisterset.cpp`). Neither marks a
//! volatile register of a caller unavailable, and the unwinder does not restore those: what
//! the REGDISPLAY holds for them is whatever the callee left there. So a caller's register
//! set is cut here, by the ABI, to what an unwind does restore -- the instruction pointer
//! (the return address), the stack pointer, and the callee-saved registers -- and marked
//! partial. Never an invented zero: a register not shown is one this frame cannot vouch for.
//! Measured 2026-12-20 (osx-arm64, runtime 10.0.11, corpus `Disasm` stopped in `Add` called
//! from `Main`): `GetRegistersAvailable` answered `0xffffffffffffffff` for both frames
//! (`ICorDebugRegisterSet2`'s nine bytes add `v31`); the caller's `x0`-`x18` came back equal,
//! register for register, to the leaf's, and its `lr` equal to its own `pc`; its `fp` and `pc`
//! were exactly the frame record at the leaf's `fp` (`engine/tests/registers.rs` reads it).
//! The leaf's `GetThreadContext` came back with `ContextFlags` `0x08400027` (control, integer,
//! floating point, and the runtime's own high bits); the caller's with the `0x00400000` we
//! passed. x64 is built from `amd64/cordbregisterset.cpp` and `dbgtargetcontext.h` and unit
//! tested on synthetic contexts; **not run live** (this box is arm64).
//!
//! **Which frame is the leaf** is the runtime's answer, not the stack's first row: a set
//! whose `GetThreadContext` came back with the leaf context copied in (its `ContextFlags`
//! carries the control bit, which the bare architecture flag we pass does not). A thread
//! waiting or sleeping in native code has no managed leaf (`CordbNativeFrame::IsLeafFrame`),
//! so its top frame is partial too, as it should be: its volatile registers belong to the
//! native code below it (read in the source, not measured: the test stops at a breakpoint).
//!
//! **Read-only in this cut**: `setVariable` on a register is refused, with the reason.
//! **Stop-scoped**: nothing here holds a handle. A `Registers` node names a frame of the stop
//! by index and re-reads the set when it is expanded; it dies with the value table at a
//! resume, as every node does (DESIGN.md §4).

use icordebug::*;

use crate::disasm::Arch;
use crate::values::Variable;
use crate::{Error, Result};

/// Which part of a frame's registers a `Registers` node lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Group {
    /// The scope itself: the general registers, then the flags and vector rows.
    All,
    /// The flag bits of `cpsr` / `eflags`.
    Flags,
    /// The vector registers, full width.
    Vectors,
}

/// One register as read: its name and value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Register {
    pub name: &'static str,
    pub value: u64,
}

/// A frame's registers, read at the stop.
#[derive(Debug, Clone)]
pub(crate) struct Registers {
    pub arch: Arch,
    /// The runtime copied the leaf context in: every general register is this frame's.
    pub complete: bool,
    /// In display order: the instruction, stack and frame pointers (and `lr`) first.
    pub general: Vec<Register>,
    /// `cpsr` / `eflags`, from the leaf context only.
    pub flags: Option<u32>,
    /// `v0`-`v31` / `xmm0`-`xmm15`, full width, from the leaf context only, where its flags
    /// say it carries the floating-point state.
    pub vectors: Vec<(String, u128)>,
}

impl Arch {
    /// A `CorDebugRegister` index's name (`cordebug.idl`'s order), for the general registers.
    pub(crate) fn register_name(self, index: u32) -> Option<&'static str> {
        const X64: [&str; 17] = ["rip", "rsp", "rbp", "rax", "rcx", "rdx", "rbx", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
        const ARM64: [&str; 33] = [
            "pc", "sp", "fp", "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12", "x13", "x14", "x15", "x16", "x17", "x18", "x19", "x20", "x21",
            "x22", "x23", "x24", "x25", "x26", "x27", "x28", "lr",
        ];
        match self {
            Arch::X64 => X64.get(index as usize).copied(),
            Arch::Arm64 => ARM64.get(index as usize).copied(),
        }
    }

    /// The general registers' indices in the order a registers window lists them: the
    /// instruction, stack and frame pointers first (and arm64's `lr`), then by number.
    pub(crate) fn display_order(self) -> Vec<u32> {
        match self {
            // rip rsp rbp, then rax rbx rcx rdx rsi rdi r8-r15 (the manuals' order, not the
            // encoding's rax rcx rdx rbx).
            Arch::X64 => [0, 1, 2, REGISTER_AMD64_RAX, REGISTER_AMD64_RBX, REGISTER_AMD64_RCX, REGISTER_AMD64_RDX, REGISTER_AMD64_RSI, REGISTER_AMD64_RDI]
                .into_iter()
                .chain(REGISTER_AMD64_R8..=REGISTER_AMD64_R15)
                .collect(),
            Arch::Arm64 => [REGISTER_ARM64_PC, REGISTER_ARM64_SP, REGISTER_ARM64_FP, REGISTER_ARM64_LR].into_iter().chain(REGISTER_ARM64_X0..=REGISTER_ARM64_X28).collect(),
        }
    }

    /// The general registers an unwind restores, and so the only ones a caller frame has:
    /// the instruction pointer (the return address), the stack pointer, and the callee-saved
    /// registers of the platform's ABI. arm64 (AAPCS64): x19-x28 and fp; `lr` is not -- the
    /// call itself overwrote it. x64 System V: rbx, rbp, r12-r15; the Windows x64 ABI adds
    /// rsi and rdi.
    pub(crate) fn preserved(self, windows: bool) -> Vec<u32> {
        match self {
            Arch::X64 => {
                let mut out = vec![REGISTER_AMD64_RIP, REGISTER_AMD64_RSP, REGISTER_AMD64_RBP, REGISTER_AMD64_RBX];
                if windows {
                    out.extend([REGISTER_AMD64_RSI, REGISTER_AMD64_RDI]);
                }
                out.extend(REGISTER_AMD64_R12..=REGISTER_AMD64_R15);
                out
            }
            Arch::Arm64 => [REGISTER_ARM64_PC, REGISTER_ARM64_SP, REGISTER_ARM64_FP].into_iter().chain(REGISTER_ARM64_X19..=REGISTER_ARM64_X28).collect(),
        }
    }

    /// The flags register's name and its bits, low bit first as `(name, bit)`.
    pub(crate) fn flags(self) -> (&'static str, &'static [(&'static str, u32)]) {
        match self {
            Arch::X64 => ("eflags", &[("CF", 0), ("PF", 2), ("AF", 4), ("ZF", 6), ("SF", 7), ("TF", 8), ("IF", 9), ("DF", 10), ("OF", 11)]),
            Arch::Arm64 => ("cpsr", &[("N", 31), ("Z", 30), ("C", 29), ("V", 28)]),
        }
    }

    /// `DT_CONTEXT`'s layout (`debug/inc/dbgtargetcontext.h`): its size, where
    /// `ContextFlags`, the flags register and the vector registers are, how many vector
    /// registers and their name, and the architecture's `DT_CONTEXT_*` tag and its control
    /// and floating-point bits.
    fn context(self) -> Context {
        match self {
            Arch::X64 => Context { size: 0x4d0, flags_at: 0x30, eflags_at: 0x44, vectors_at: 0x1a0, vectors: 16, vector_name: "xmm", tag: 0x0010_0000, control: 0x1, floating: 0x8 },
            Arch::Arm64 => Context { size: 0x390, flags_at: 0x0, eflags_at: 0x4, vectors_at: 0x110, vectors: 32, vector_name: "v", tag: 0x0040_0000, control: 0x1, floating: 0x4 },
        }
    }
}

struct Context {
    size: usize,
    flags_at: usize,
    eflags_at: usize,
    vectors_at: usize,
    vectors: usize,
    vector_name: &'static str,
    tag: u32,
    control: u32,
    floating: u32,
}

/// What a leaf context read out of `GetThreadContext` holds, beyond the general registers.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LeafState {
    flags: u32,
    vectors: Vec<(String, u128)>,
}

/// Parse a `GetThreadContext` buffer that was passed in carrying only the architecture tag.
/// `None` when the runtime did not copy the leaf context in (the control bit is not set):
/// the frame is not the leaf, and the flags and vectors in the buffer are the zeros the
/// runtime cleared it to, not values.
fn leaf_state(arch: Arch, buf: &[u8]) -> Option<LeafState> {
    let c = arch.context();
    let u32_at = |at: usize| u32::from_le_bytes(buf[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(buf[at..at + 8].try_into().unwrap());
    let flags = u32_at(c.flags_at);
    if flags & (c.tag | c.control) != (c.tag | c.control) {
        return None;
    }
    let vectors = if flags & (c.tag | c.floating) == (c.tag | c.floating) {
        (0..c.vectors)
            .map(|i| {
                let at = c.vectors_at + 16 * i;
                // `{ ULONGLONG Low; LONGLONG High; }`
                (format!("{}{i}", c.vector_name), (u64_at(at + 8) as u128) << 64 | u64_at(at) as u128)
            })
            .collect()
    } else {
        Vec::new()
    };
    Some(LeafState { flags: u32_at(c.eflags_at), vectors })
}

/// A `DT_CONTEXT` buffer, aligned as the runtime declares it (`DECLSPEC_ALIGN(16)`), big
/// enough for either architecture's.
#[repr(C, align(16))]
struct ContextBuffer([u8; 0x4d0]);

/// Read a frame's registers. Refused for a frame that is not native code.
pub(crate) fn read(frame: &ComPtr<ICorDebugFrame>) -> Result<Registers> {
    let arch = Arch::host().ok_or_else(|| Error::Message("registers are read on x64 and arm64 only".into()))?;
    let native = frame.cast::<ICorDebugNativeFrame>().map_err(|_| Error::Message("the frame is not native code, so it has no registers".into()))?;
    let set = com_get!(native, GetRegisterSet => ICorDebugRegisterSet)?;
    let mut available = 0u64;
    com_call!(set, GetRegistersAvailable, &mut available)?;

    let c = arch.context();
    let mut buf = ContextBuffer([0; 0x4d0]);
    buf.0[c.flags_at..c.flags_at + 4].copy_from_slice(&c.tag.to_le_bytes());
    let leaf = match com_call!(set, GetThreadContext, c.size as u32, buf.0.as_mut_ptr()) {
        Ok(()) => leaf_state(arch, &buf.0[..c.size]),
        Err(_) => None,
    };

    let wanted: Vec<u32> = match leaf {
        Some(_) => arch.display_order(),
        None => {
            let keep = arch.preserved(cfg!(windows));
            arch.display_order().into_iter().filter(|i| keep.contains(i)).collect()
        }
    };
    let wanted: Vec<u32> = wanted.into_iter().filter(|&i| available & (1u64 << i) != 0).collect();
    let mask = wanted.iter().fold(0u64, |m, &i| m | 1u64 << i);
    let mut values = vec![0u64; wanted.len()];
    com_call!(set, GetRegisters, mask, values.len() as u32, values.as_mut_ptr())?;
    // `GetRegisters` answers in index order; the display order is a permutation of it.
    let mut by_index: Vec<u32> = wanted.clone();
    by_index.sort_unstable();
    let value_of = |i: u32| values[by_index.binary_search(&i).unwrap()];
    let general = wanted.iter().map(|&i| Register { name: arch.register_name(i).unwrap(), value: value_of(i) }).collect();

    Ok(match leaf {
        Some(state) => Registers { arch, complete: true, general, flags: Some(state.flags), vectors: state.vectors },
        None => Registers { arch, complete: false, general, flags: None, vectors: Vec::new() },
    })
}

impl Registers {
    /// How many rows the scope lists: the general registers, and a row each for the flags
    /// and the vectors where there are any.
    pub(crate) fn rows(&self) -> usize {
        self.general.len() + self.flags.is_some() as usize + (!self.vectors.is_empty()) as usize
    }

    /// The scope's name: `Registers`, or `Registers (partial)` for a caller's set.
    pub(crate) fn scope_name(&self) -> &'static str {
        if self.complete { "Registers" } else { "Registers (partial)" }
    }
}

/// A 64-bit register's text: `0x` and sixteen hex digits, whatever the client's hex toggle
/// says, as every registers window shows one.
pub(crate) fn hex64(value: u64) -> String {
    format!("0x{value:016x}")
}

/// A vector register's text: `0x` and thirty-two hex digits, the high half first.
pub(crate) fn hex128(value: u128) -> String {
    format!("0x{value:032x}")
}

fn row(name: impl Into<String>, value: String, type_name: &str) -> Variable {
    Variable { name: name.into(), value, type_name: type_name.into(), reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, thrown: None, memory_reference: None, value_location: None, evaluate_name: None }
}

/// The rows of one group. `readable` says whether a byte at an address can be read, which
/// is what gives a general register a `memoryReference`: a register is not typed, so a value
/// that points at mapped memory is offered as an address and any other is not. `child` adds
/// the node a group row expands to and answers its reference.
pub(crate) fn rows(regs: &Registers, group: Group, readable: impl Fn(u64) -> bool, mut child: impl FnMut(Group) -> u32) -> Vec<Variable> {
    match group {
        Group::All => {
            let mut out: Vec<Variable> = regs
                .general
                .iter()
                .map(|r| {
                    let mut v = row(r.name, hex64(r.value), "64-bit");
                    v.memory_reference = (r.value != 0 && readable(r.value)).then_some(r.value);
                    v
                })
                .collect();
            if let Some(flags) = regs.flags {
                let (name, bits) = regs.arch.flags();
                let mut v = row(name, format!("0x{flags:08x}"), "32-bit");
                v.reference = child(Group::Flags);
                v.named = Some(bits.len() as u32);
                out.push(v);
            }
            if !regs.vectors.is_empty() {
                let mut v = row("Vector registers", format!("{{{} registers}}", regs.vectors.len()), "");
                v.reference = child(Group::Vectors);
                v.named = Some(regs.vectors.len() as u32);
                out.push(v);
            }
            out
        }
        Group::Flags => match regs.flags {
            Some(flags) => regs.arch.flags().1.iter().map(|&(name, bit)| row(name, ((flags >> bit) & 1).to_string(), "1-bit")).collect(),
            None => Vec::new(),
        },
        Group::Vectors => regs.vectors.iter().map(|(name, value)| row(name.clone(), hex128(*value), "128-bit")).collect(),
    }
}

/// `setVariable` on a register, refused in this cut: writing one is `SetRegisters` on a set
/// the runtime reads back into the thread's context, and nothing here has checked what a
/// write to a caller's register does.
pub(crate) fn refuse_set(name: &str) -> Error {
    Error::Message(format!("'{name}' is a register, and this version of hexdbg does not set registers"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_general_register_has_its_architectures_name() {
        assert_eq!(Arch::X64.register_name(REGISTER_AMD64_RIP), Some("rip"));
        assert_eq!(Arch::X64.register_name(REGISTER_AMD64_RBX), Some("rbx"));
        assert_eq!(Arch::X64.register_name(REGISTER_AMD64_R15), Some("r15"));
        assert_eq!(Arch::X64.register_name(REGISTER_AMD64_XMM0), None, "vectors come from the context, not by index");
        assert_eq!(Arch::Arm64.register_name(REGISTER_ARM64_PC), Some("pc"));
        assert_eq!(Arch::Arm64.register_name(REGISTER_ARM64_FP), Some("fp"));
        assert_eq!(Arch::Arm64.register_name(REGISTER_ARM64_X0), Some("x0"));
        assert_eq!(Arch::Arm64.register_name(REGISTER_ARM64_X28), Some("x28"));
        assert_eq!(Arch::Arm64.register_name(REGISTER_ARM64_LR), Some("lr"));
        assert_eq!(Arch::Arm64.register_name(REGISTER_ARM64_V0), None);
        // Every index the binding names gets the name of its constant.
        for (index, name) in [(REGISTER_AMD64_RAX, "rax"), (REGISTER_AMD64_RCX, "rcx"), (REGISTER_AMD64_RDX, "rdx"), (REGISTER_AMD64_RSI, "rsi"), (REGISTER_AMD64_RDI, "rdi"), (REGISTER_AMD64_R8, "r8")] {
            assert_eq!(Arch::X64.register_name(index), Some(name));
        }
        for n in 0..=28u32 {
            assert_eq!(Arch::Arm64.register_name(REGISTER_ARM64_X0 + n).map(str::to_string), Some(format!("x{n}")));
        }
    }

    #[test]
    fn the_display_order_lists_every_general_register_once_pointers_first() {
        let x64: Vec<&str> = Arch::X64.display_order().into_iter().map(|i| Arch::X64.register_name(i).unwrap()).collect();
        assert_eq!(x64, ["rip", "rsp", "rbp", "rax", "rbx", "rcx", "rdx", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"]);
        let arm64: Vec<&str> = Arch::Arm64.display_order().into_iter().map(|i| Arch::Arm64.register_name(i).unwrap()).collect();
        assert_eq!(&arm64[..5], ["pc", "sp", "fp", "lr", "x0"]);
        assert_eq!(arm64.len(), 33);
        assert_eq!(arm64.last(), Some(&"x28"));
    }

    #[test]
    fn a_caller_keeps_only_what_an_unwind_restores() {
        let names = |arch: Arch, windows: bool| -> Vec<&str> {
            let keep = arch.preserved(windows);
            arch.display_order().into_iter().filter(|i| keep.contains(i)).map(|i| arch.register_name(i).unwrap()).collect()
        };
        assert_eq!(names(Arch::X64, false), ["rip", "rsp", "rbp", "rbx", "r12", "r13", "r14", "r15"]);
        assert_eq!(names(Arch::X64, true), ["rip", "rsp", "rbp", "rbx", "rsi", "rdi", "r12", "r13", "r14", "r15"]);
        let arm64 = names(Arch::Arm64, false);
        assert_eq!(&arm64[..3], ["pc", "sp", "fp"]);
        assert!(!arm64.contains(&"lr"), "the call overwrote lr");
        assert!(!arm64.contains(&"x0") && !arm64.contains(&"x18"));
        assert_eq!(&arm64[3..], ["x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27", "x28"]);
    }

    fn context(arch: Arch, flags: u32, eflags: u32, vector: Option<(usize, u128)>) -> Vec<u8> {
        let c = arch.context();
        let mut buf = vec![0u8; c.size];
        buf[c.flags_at..c.flags_at + 4].copy_from_slice(&flags.to_le_bytes());
        buf[c.eflags_at..c.eflags_at + 4].copy_from_slice(&eflags.to_le_bytes());
        if let Some((i, v)) = vector {
            let at = c.vectors_at + 16 * i;
            buf[at..at + 8].copy_from_slice(&(v as u64).to_le_bytes());
            buf[at + 8..at + 16].copy_from_slice(&((v >> 64) as u64).to_le_bytes());
        }
        buf
    }

    #[test]
    fn a_context_the_runtime_did_not_fill_is_no_leaf() {
        // What we pass in: the bare tag. Cleared and handed back, it is not a leaf, and its
        // zeros are not flags.
        assert_eq!(leaf_state(Arch::Arm64, &context(Arch::Arm64, 0x0040_0000, 0, None)), None);
        assert_eq!(leaf_state(Arch::X64, &context(Arch::X64, 0x0010_0000, 0, None)), None);
        // Another architecture's control bit is not ours.
        assert_eq!(leaf_state(Arch::Arm64, &context(Arch::Arm64, 0x0010_0001, 0, None)), None);
    }

    #[test]
    fn a_leaf_context_gives_the_flags_and_the_full_vectors_at_their_offsets() {
        // arm64: CONTROL | INTEGER | FLOATING_POINT; Z and C set; v31's both halves.
        let v: u128 = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210;
        let state = leaf_state(Arch::Arm64, &context(Arch::Arm64, 0x0040_0007, 0x6000_0000, Some((31, v)))).unwrap();
        assert_eq!(state.flags, 0x6000_0000);
        assert_eq!(state.vectors.len(), 32);
        assert_eq!(state.vectors[31], ("v31".to_string(), v));
        assert_eq!(state.vectors[0], ("v0".to_string(), 0));
        // x64: EFlags at 0x44, xmm15 at 0x1a0 + 15 * 16.
        let state = leaf_state(Arch::X64, &context(Arch::X64, 0x0010_000b, 0x246, Some((15, v)))).unwrap();
        assert_eq!(state.flags, 0x246);
        assert_eq!(state.vectors.len(), 16);
        assert_eq!(state.vectors[15], ("xmm15".to_string(), v));
        // Control without the floating-point bit: flags, and no vectors rather than zeros.
        let state = leaf_state(Arch::X64, &context(Arch::X64, 0x0010_0003, 0x202, Some((0, v)))).unwrap();
        assert_eq!((state.flags, state.vectors.len()), (0x202, 0));
    }

    #[test]
    fn rows_are_hex_and_offer_an_address_only_where_memory_reads() {
        let regs = Registers {
            arch: Arch::Arm64,
            complete: true,
            general: vec![Register { name: "pc", value: 0x1_0000_4000 }, Register { name: "x0", value: 0 }, Register { name: "x1", value: 42 }],
            flags: Some(0x6000_0000),
            vectors: vec![("v0".into(), 1)],
        };
        let mut children = Vec::new();
        let rows = rows(&regs, Group::All, |a| a >= 0x1_0000_0000, |g| {
            children.push(g);
            children.len() as u32
        });
        let shown: Vec<(&str, &str, Option<u64>)> = rows.iter().map(|v| (v.name.as_str(), v.value.as_str(), v.memory_reference)).collect();
        assert_eq!(
            shown,
            [
                ("pc", "0x0000000100004000", Some(0x1_0000_4000)),
                ("x0", "0x0000000000000000", None),
                ("x1", "0x000000000000002a", None),
                ("cpsr", "0x60000000", None),
                ("Vector registers", "{1 registers}", None)
            ]
        );
        assert_eq!(regs.rows(), rows.len());
        assert_eq!(children, [Group::Flags, Group::Vectors]);
        assert_eq!((rows[3].reference, rows[3].named), (1, Some(4)));
        let bits: Vec<(String, String)> = super::rows(&regs, Group::Flags, |_| false, |_| 0).into_iter().map(|v| (v.name, v.value)).collect();
        assert_eq!(bits, [("N".into(), "0".into()), ("Z".into(), "1".into()), ("C".into(), "1".into()), ("V".into(), "0".into())]);
        let vectors = super::rows(&regs, Group::Vectors, |_| false, |_| 0);
        assert_eq!(vectors[0].value, "0x00000000000000000000000000000001");
        // A partial set has neither row, and says so in its name.
        let partial = Registers { complete: false, flags: None, vectors: Vec::new(), ..regs };
        assert_eq!(partial.rows(), 3);
        assert_eq!(partial.scope_name(), "Registers (partial)");
    }
}
