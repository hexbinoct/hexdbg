//! The debuggee's memory, as DAP's `readMemory` and `writeMemory` see it, and the
//! `memoryReference` a value carries (`ROADMAP.md` §4E).
//!
//! **A memory reference is an address as of the stop it was handed out in.** At a stop
//! nothing moves; a func-eval runs the program, and the GC may compact the heap while it
//! does, so an object's address read before a call may afterwards be another object's, or
//! free space. A read through a stale reference is only a stale picture. A write through one
//! could corrupt the heap, which is why a write is checked against the regions *this* stop
//! handed out since the program last ran ([`Region`], forgotten at every func-eval and at
//! every resume), and accepted only where every byte it changes is a byte no runtime
//! structure depends on (see [`Holds`] for which those are, and why).

use icordebug::*;

use crate::module::Modules;
use crate::types::is_primitive;
use crate::values::ValueTable;
use crate::{Error, Result};

/// The granularity a read that fails part-way is retried at. The OS maps memory in pages
/// of at least this size on every target (16 KiB on Apple silicon is four of these), so a
/// page boundary is where readable memory can end.
const PAGE: u64 = 0x1000;

/// The most one `readMemory` reads. A client asks for what it shows -- VS Code's hex view
/// asks for a screenful -- and a count past this is refused rather than allocated.
pub const MAX_READ: u64 = 16 << 20;

/// What a `readMemory` answers: the bytes that could be read from `address` on, and how
/// many of the requested bytes after them could not be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRead {
    pub address: u64,
    pub data: Vec<u8>,
    pub unreadable: u64,
}

/// The bytes a value's memory reference covers, kept for the stop so that a write can be
/// checked against what it would change.
#[derive(Clone, Debug)]
pub(crate) struct Region {
    start: u64,
    len: u64,
    holds: Holds,
}

/// What a region's bytes are, which decides whether a write may change them.
///
/// A write is safe for the runtime where the bytes hold no object reference (the GC reads
/// and moves those) and no runtime header (a method table pointer, an array's length, a
/// string's length): a primitive, an enum, or a struct made only of those, wherever it
/// lives -- a local's home on the stack, a field inside an object, an array's elements.
/// Everything else is refused, with why:
///
/// - an object as a whole (its header and reference fields): a field is written through
///   its own row, whose reference is that field's home;
/// - an array's elements when they are references, or structs holding one;
/// - a string's characters: a string is immutable, and a literal is interned -- one object
///   shared by every use of that text in the program -- so a write would change all of
///   them at once;
/// - what a pointer points at: the debugger knows neither its type nor its extent.
#[derive(Clone, Debug)]
enum Holds {
    /// A value type's bytes in place: its element type, and for a struct its type id.
    Home { et: u32, id: Option<COR_TYPEID> },
    Elements { component_type: u32, component: COR_TYPEID },
    Characters,
    Object,
    Pointee,
}

/// `address + offset`, or why there is no such address.
pub(crate) fn offset_address(address: u64, offset: i64) -> Result<u64> {
    address.checked_add_signed(offset).ok_or_else(|| Error::Message(format!("0x{address:x} offset by {offset} is outside the address space")))
}

/// Where a value's bytes are, recorded in the table as a region of this stop: see
/// [`crate::values::Variable::memory_reference`] for what that is for each kind of value.
pub(crate) fn locate(v: &ComPtr<ICorDebugValue>, modules: &Modules, table: &mut ValueTable) -> Option<u64> {
    let region = region_of(v, modules, table)?;
    let start = region.start;
    table.note_region(region);
    Some(start)
}

fn region_of(original: &ComPtr<ICorDebugValue>, modules: &Modules, table: &mut ValueTable) -> Option<Region> {
    let mut v = original.clone();
    // A `ref` local or parameter is followed to what it refers to; a reference to a
    // reference is not something C# writes, so a short walk is enough.
    for _ in 0..4 {
        let et = crate::values::element_type(&v).ok()?;
        match et {
            ELEMENT_TYPE_PTR => {
                let r = v.cast::<ICorDebugReferenceValue>().ok()?;
                let mut target = 0u64;
                com_call!(r, GetValue, &mut target).ok()?;
                return (target != 0).then_some(Region { start: target, len: 0, holds: Holds::Pointee });
            }
            ELEMENT_TYPE_BYREF => {
                let r = v.cast::<ICorDebugReferenceValue>().ok()?;
                v = com_get!(r, Dereference => ICorDebugValue).ok()?;
            }
            ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY => {
                let (object, target) = match v.cast::<ICorDebugReferenceValue>() {
                    Ok(r) => {
                        let mut is_null = 0i32;
                        com_call!(r, IsNull, &mut is_null).ok()?;
                        if is_null != 0 {
                            return None;
                        }
                        let mut object = 0u64;
                        com_call!(r, GetValue, &mut object).ok()?;
                        (object, com_get!(r, Dereference => ICorDebugValue).ok()?)
                    }
                    // Already the object (an expansion hands a getter its receiver so):
                    // its own address is the one a reference to it holds.
                    Err(_) => {
                        let mut object = 0u64;
                        com_call!(v, GetAddress, &mut object).ok()?;
                        (object, v.clone())
                    }
                };
                if object == 0 {
                    return None;
                }
                return Some(object_region(object, &target, et, modules, table));
            }
            ELEMENT_TYPE_FNPTR => return None,
            _ => {
                let mut home = 0u64;
                com_call!(v, GetAddress, &mut home).ok()?;
                if home == 0 {
                    // In a register, or a value the debugger made rather than read.
                    return None;
                }
                let mut size = 0u32;
                com_call!(v, GetSize, &mut size).ok()?;
                let id = (et == ELEMENT_TYPE_VALUETYPE).then(|| type_id(&v)).flatten();
                return Some(Region { start: home, len: u64::from(size), holds: Holds::Home { et, id } });
            }
        }
    }
    None
}

/// An object's region: an array's elements and a string's characters from the first one,
/// as the runtime lays them out (`ICorDebugProcess5::GetArrayLayout`); anything else from
/// its start, the method table pointer.
fn object_region(object: u64, target: &ComPtr<ICorDebugValue>, et: u32, modules: &Modules, table: &mut ValueTable) -> Region {
    let whole = || {
        let mut size = 0u32;
        let _ = com_call!(target, GetSize, &mut size);
        Region { start: object, len: u64::from(size), holds: Holds::Object }
    };
    // The reference's declared type may be `object`; what it points at decides.
    let actual = crate::values::element_type(target).unwrap_or(et);
    if !matches!(actual, ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY) {
        return whole();
    }
    let Some(process) = table.process5(modules) else { return whole() };
    let Some(layout) = array_layout(&process, object) else { return whole() };
    let count = if actual == ELEMENT_TYPE_STRING {
        target.cast::<ICorDebugStringValue>().ok().and_then(|s| {
            let mut length = 0u32;
            com_call!(s, GetLength, &mut length).ok().map(|_| length)
        })
    } else {
        target.cast::<ICorDebugArrayValue>().ok().and_then(|a| {
            let mut count = 0u32;
            com_call!(a, GetCount, &mut count).ok().map(|_| count)
        })
    };
    let Some(count) = count else { return whole() };
    // The object as a whole is shown too, so that a write into the header before the first
    // element -- the length -- is refused as the header it is.
    table.note_region(whole());
    let holds = if actual == ELEMENT_TYPE_STRING { Holds::Characters } else { Holds::Elements { component_type: layout.componentType, component: layout.componentID } };
    Region { start: object + u64::from(layout.firstElementOffset), len: u64::from(count) * u64::from(layout.elementSize), holds }
}

fn array_layout(process: &ComPtr<ICorDebugProcess5>, object: u64) -> Option<COR_ARRAY_LAYOUT> {
    let mut id = COR_TYPEID { token1: 0, token2: 0 };
    com_call!(process, GetTypeID, object, &mut id).ok()?;
    let mut layout = COR_ARRAY_LAYOUT {
        componentID: COR_TYPEID { token1: 0, token2: 0 },
        componentType: 0,
        firstElementOffset: 0,
        elementSize: 0,
        countOffset: 0,
        rankSize: 0,
        numRanks: 0,
        rankOffset: 0,
    };
    com_call!(process, GetArrayLayout, id, &mut layout).ok()?;
    Some(layout)
}

fn type_id(v: &ComPtr<ICorDebugValue>) -> Option<COR_TYPEID> {
    let ty = crate::values::exact_type(v).ok()?;
    let ty2 = ty.cast::<ICorDebugType2>().ok()?;
    let mut id = COR_TYPEID { token1: 0, token2: 0 };
    com_call!(ty2, GetTypeID, &mut id).ok()?;
    Some(id)
}

/// Read `count` bytes from `address + offset`: what is readable from the start, and the
/// rest of the count reported as unreadable.
///
/// **The unreadable count is the rest of the request, not the length of the gap.** DAP
/// lets an adapter say how long the unreadable run after the data is, but VS Code (read
/// from 1.138's workbench bundle) takes the data to cover `count - unreadableBytes` bytes
/// and pads it with zeros to that length -- so a gap followed by readable memory inside one
/// request would be shown as zeros that were never read. Reporting everything after the first unreadable
/// byte as unreadable never shows a byte that was not read; a client finds the readable
/// memory beyond by asking from there.
pub(crate) fn read(process: &ComPtr<ICorDebugProcess>, address: u64, offset: i64, count: u64) -> Result<MemoryRead> {
    let start = offset_address(address, offset)?;
    if count > MAX_READ {
        return Err(Error::Message(format!("readMemory of {count} bytes refused: at most {MAX_READ} bytes are read at once")));
    }
    // A range past the end of the address space is read up to its end.
    let count = count.min((u64::MAX - start).saturating_add(1));
    let data = readable_prefix(start, count, |at, buf| {
        let mut read = 0usize;
        // A partial read fails with `ERROR_PARTIAL_COPY` and still says how much it read.
        let _ = com_call!(process, ReadMemory, at, buf.len() as u32, buf.as_mut_ptr(), &mut read);
        read.min(buf.len())
    });
    let unreadable = count - data.len() as u64;
    Ok(MemoryRead { address: start, data, unreadable })
}

/// The bytes readable from `start` on, up to `count`: the whole range read at once and,
/// where that comes back short, the rest read a page at a time until a page will not read.
/// `reader` reads into its buffer and answers how many bytes it filled from the front.
pub(crate) fn readable_prefix(start: u64, count: u64, mut reader: impl FnMut(u64, &mut [u8]) -> usize) -> Vec<u8> {
    let mut data = vec![0u8; count as usize];
    let mut done = if count == 0 { 0 } else { reader(start, &mut data) as u64 };
    while done < count {
        let at = start + done;
        let page_end = (at / PAGE + 1).saturating_mul(PAGE);
        let chunk = (page_end - at).min(count - done);
        let got = reader(at, &mut data[done as usize..(done + chunk) as usize]) as u64;
        done += got;
        if got < chunk {
            break;
        }
    }
    data.truncate(done as usize);
    data
}

/// Whether a write of `len` bytes at `at` changes only bytes a region of this stop says
/// may be changed; if not, why not, in words.
pub(crate) fn check_write(table: &mut ValueTable, modules: &Modules, at: u64, len: u64) -> Result<()> {
    let end = at.checked_add(len).ok_or_else(|| Error::Message("the write runs past the end of the address space".into()))?;
    let process = table.process5(modules);
    let regions = table.regions().to_vec();
    let mut refusal: Option<String> = None;
    // The innermost region containing the start speaks for it: a field's home inside an
    // object, an element inside an array.
    let mut containing: Vec<&Region> = regions.iter().filter(|r| r.start <= at && at < r.start + r.len.max(1)).collect();
    containing.sort_by_key(|r| r.len);
    for r in containing {
        let inside = end <= r.start + r.len;
        match writable(&r.holds, process.as_ref()) {
            Ok(()) if inside => return Ok(()),
            Ok(()) => {
                refusal.get_or_insert_with(|| format!("the write runs {} byte(s) past the end of the value at 0x{:x} ({} bytes), into memory this stop has not shown as writable", end - (r.start + r.len), r.start, r.len));
            }
            Err(why) => {
                refusal.get_or_insert(why);
            }
        }
    }
    Err(Error::Message(match refusal {
        Some(why) => format!("writeMemory at 0x{at:x} refused: {why}"),
        None if !table.program_ran() => format!(
            "writeMemory at 0x{at:x} refused: it is not inside a value this stop has shown with a memory reference; only the bytes of a value read at this stop can be written"
        ),
        None => format!(
            "writeMemory at 0x{at:x} refused: the program has run code for an evaluation since this stop's memory references were handed out, and the garbage collector may have moved what they pointed at; read the variable again for its current address"
        ),
    }))
}

fn writable(holds: &Holds, process: Option<&ComPtr<ICorDebugProcess5>>) -> std::result::Result<(), String> {
    match holds {
        Holds::Home { et, id } => {
            if is_primitive(*et) || reference_free(*et, *id, process, 0) {
                Ok(())
            } else {
                Err("the value holds an object reference, which the garbage collector reads and moves; write a field through its own row".into())
            }
        }
        Holds::Elements { component_type, component } => {
            if is_primitive(*component_type) || reference_free(*component_type, Some(*component), process, 0) {
                Ok(())
            } else {
                Err("the array's elements are, or hold, object references, which the garbage collector reads and moves".into())
            }
        }
        Holds::Characters => Err("a string is immutable, and a literal is interned -- one object shared by every use of that text in the program -- so writing its characters would change every one of them".into()),
        Holds::Object => Err("these are an object's header and fields as a whole; the runtime's method table pointer and the object's references are not written as bytes -- write a field through its own row, whose memory reference is that field".into()),
        Holds::Pointee => Err("the debugger knows neither the type nor the extent of what a pointer points at".into()),
    }
}

/// Whether a value type holds no object reference, however deeply: only primitives,
/// enums and structs of those (`ICorDebugProcess5::GetTypeFields`, which gives an enum
/// field as its underlying primitive and a `ref` field -- a `Span<T>`'s -- as `BYREF`).
fn reference_free(et: u32, id: Option<COR_TYPEID>, process: Option<&ComPtr<ICorDebugProcess5>>, depth: usize) -> bool {
    if is_primitive(et) {
        return true;
    }
    let (ELEMENT_TYPE_VALUETYPE, Some(id), Some(process)) = (et, id, process) else { return false };
    if depth > 16 {
        return false;
    }
    let mut layout = COR_TYPE_LAYOUT { parentID: COR_TYPEID { token1: 0, token2: 0 }, objectSize: 0, numFields: 0, boxOffset: 0, type_: 0 };
    if com_call!(process, GetTypeLayout, id, &mut layout).is_err() {
        return false;
    }
    if is_primitive(layout.type_) {
        // An enum: its internal element type is its underlying one.
        return true;
    }
    let n = layout.numFields;
    let mut fields = vec![COR_FIELD { token: 0, offset: 0, id: COR_TYPEID { token1: 0, token2: 0 }, fieldType: 0 }; n as usize];
    let mut fetched = 0u32;
    if n > 0 && com_call!(process, GetTypeFields, id, n, fields.as_mut_ptr(), &mut fetched).is_err() {
        return false;
    }
    fields.iter().all(|f| reference_free(f.fieldType, Some(f.id), Some(process), depth + 1))
}

/// Write `data` at `address + offset`, where [`check_write`] allows it.
pub(crate) fn write(process: &ComPtr<ICorDebugProcess>, table: &mut ValueTable, modules: &Modules, address: u64, offset: i64, data: &[u8]) -> Result<(u64, usize)> {
    let at = offset_address(address, offset)?;
    if data.is_empty() {
        return Ok((at, 0));
    }
    check_write(table, modules, at, data.len() as u64)?;
    let mut written = 0usize;
    com_call!(process, WriteMemory, at, data.len() as u32, data.as_ptr(), &mut written)
        .map_err(|e| Error::Message(format!("writeMemory at 0x{at:x}: the runtime refused the write: {e}")))?;
    Ok((at, written))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory that is readable in `[lo, hi)` and nowhere else, read the way the runtime's
    /// `ReadMemory` does: a read reaching outside fails, reporting nothing read, when it
    /// starts outside, and the readable part when it starts inside and crosses a page.
    fn mapped(lo: u64, hi: u64, partial: bool) -> impl FnMut(u64, &mut [u8]) -> usize {
        move |at, buf| {
            if at < lo || at >= hi {
                return 0;
            }
            let n = (buf.len() as u64).min(hi - at) as usize;
            if n < buf.len() && !partial {
                return 0;
            }
            for (i, b) in buf[..n].iter_mut().enumerate() {
                *b = ((at + i as u64) & 0xFF) as u8;
            }
            n
        }
    }

    #[test]
    fn a_read_returns_the_readable_prefix_page_by_page() {
        // Readable from 0x1000 to 0x3000; a read from 0x2ff0 of 0x40 bytes reads 0x10.
        let all_or_nothing = readable_prefix(0x2FF0, 0x40, mapped(0x1000, 0x3000, false));
        assert_eq!(all_or_nothing, (0xF0u8..=0xFF).collect::<Vec<_>>());
        let partial = readable_prefix(0x2FF0, 0x40, mapped(0x1000, 0x3000, true));
        assert_eq!(partial, all_or_nothing, "a reader that reports a partial read answers the same");
        // Across two whole readable pages and into the hole: every readable page is read.
        let long = readable_prefix(0x1800, 0x2000, mapped(0x1000, 0x3000, false));
        assert_eq!(long.len(), 0x1800);
        assert_eq!(&long[..2], &[0x00, 0x01]);
        // Starting in the hole: nothing.
        assert!(readable_prefix(0x3000, 0x10, mapped(0x1000, 0x3000, false)).is_empty());
        // Entirely readable: one read, all of it.
        let mut calls = 0;
        let mut inner = mapped(0x1000, 0x3000, false);
        let whole = readable_prefix(0x1004, 8, |at, buf| {
            calls += 1;
            inner(at, buf)
        });
        assert_eq!((whole, calls), (vec![4, 5, 6, 7, 8, 9, 10, 11], 1));
        assert!(readable_prefix(0x1000, 0, mapped(0x1000, 0x3000, false)).is_empty());
    }

    #[test]
    fn an_offset_moves_the_address_either_way_and_never_wraps() {
        assert_eq!(offset_address(0x1000, -8).unwrap(), 0xFF8);
        assert_eq!(offset_address(0x1000, 16).unwrap(), 0x1010);
        assert!(offset_address(4, -8).is_err());
        assert!(offset_address(u64::MAX, 1).is_err());
    }
}
