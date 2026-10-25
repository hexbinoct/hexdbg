//! What the calls a step over a statement made returned: Visual Studio's "`Square`
//! returned" rows (ROADMAP §4C, 2026-10-24).
//!
//! The runtime reads a call's return value only at that call's return address
//! (`ICorDebugILFrame3::GetReturnValueForILOffset` compares the frame's native offset with
//! `ICorDebugCode3::GetReturnValueLiveOffset` and refuses any other, `E_UNEXPECTED`). A step
//! *out* stops there by itself (`session::return_value_after_step_out`); a step *over* a
//! statement runs its calls and returns from them inside the step, so by the stop every value
//! is gone. So before a step over, every `call`/`callvirt` of the statement's IL range whose
//! callee returns something the runtime will read gets a native breakpoint at its live
//! offset -- the instruction after the native call it compiled to, which the runtime finds
//! from the JIT's call-site map and its own call decoder -- in the stepping frame's own native
//! code. A hit on the stepping frame reads the value there, keeps it past the `Continue` (a
//! strong handle on an object, the bytes of a primitive), drops that call's breakpoints and is
//! continued without a stop: the stepper is still active and the step goes on. The watch dies
//! with whatever stop ends the step; at a step stop on the same frame the values are listed.
//!
//! Only the stepping frame's calls count: the breakpoints are in the method's code, so a
//! recursive call, another thread or a lambda's own frame hits them too, and each hit is
//! checked against the thread and the frame (its stack range, or its depth where the
//! runtime has no range) the step started on.

use icordebug::*;

use crate::frames::{self, FrameInfo};
use crate::funceval::Answer;
use crate::module::Modules;

/// One call of the stepped statement that returns a readable value.
struct Site {
    il_offset: u32,
    name: String,
    breakpoints: Vec<ComPtr<ICorDebugFunctionBreakpoint>>,
}

/// The calls a step over watches, alive from the step to whatever stop ends it.
pub(crate) struct ReturnWatch {
    thread_id: u32,
    module: usize,
    method_token: u32,
    frame: FrameKey,
    sites: Vec<Site>,
    /// What the calls returned, in the order they returned.
    returned: Vec<Returned>,
}

/// One call's value, kept past the `Continue` that neuters the register it was read from.
pub(crate) struct Returned {
    pub name: String,
    pub answer: Answer,
}

/// A frame's identity across a `Continue`: its stack range's root end (the caller's stack
/// pointer, fixed for the frame's life), or its depth when the runtime has no range.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FrameKey {
    Range(u64),
    Depth(usize),
}

fn frame_key(frame: &FrameInfo, depth: usize) -> FrameKey {
    let (mut start, mut end) = (0u64, 0u64);
    match com_call!(frame.frame, GetStackRange, &mut start, &mut end) {
        Ok(()) if end != 0 => FrameKey::Range(end),
        _ => FrameKey::Depth(depth),
    }
}

impl ReturnWatch {
    /// Watch the calls in `range` (the stepped statement's IL range) of `frame`, the top frame
    /// of thread `thread_id`, `depth` frames deep. `None` when there is nothing to watch: no
    /// call returns a value the runtime will read (`void`, a struct), or the frame has no
    /// native code or IL to find them in.
    pub(crate) fn new(frame: &FrameInfo, thread_id: u32, depth: usize, range: (u32, u32), modules: &Modules) -> Option<Self> {
        let module_idx = frame.module?;
        let module = modules.get(module_idx)?;
        let il = crate::session::frame_il(frame)?;
        let native = crate::disasm::frame_code(&frame.frame)?;
        let code3 = native.cast::<ICorDebugCode3>().ok()?;
        let mut sites = Vec::new();
        let mut offset = range.0;
        while offset < range.1 && (offset as usize) < il.len() {
            let Ok(decoded) = cil::opcode::decode(&il, offset) else { break };
            offset = decoded.next;
            let token = match decoded.instr {
                cil::opcode::Instr::Call(t) | cil::opcode::Instr::CallVirt(t) => t.0,
                _ => continue,
            };
            // The runtime's own answer to "does this call return something I will read": it
            // refuses `void` and the structs it does not read from registers, as it does
            // for a step out (`EnsureReturnValueAllowed`).
            let mut count = 0u32;
            if com_call!(code3, GetReturnValueLiveOffset, decoded.offset, 0, &mut count, std::ptr::null_mut()).is_err() || count == 0 {
                continue;
            }
            let mut natives = vec![0u32; count as usize];
            let mut fetched = 0u32;
            if com_call!(code3, GetReturnValueLiveOffset, decoded.offset, count, &mut fetched, natives.as_mut_ptr()).is_err() {
                continue;
            }
            natives.truncate(fetched as usize);
            let mut breakpoints = Vec::with_capacity(natives.len());
            for native_offset in natives {
                // A native code object's `CreateBreakpoint` takes a native offset.
                if let Ok(bp) = com_get!(native, CreateBreakpoint => ICorDebugFunctionBreakpoint, native_offset) {
                    if com_call!(bp, base.Activate, 1).is_ok() {
                        breakpoints.push(bp);
                    }
                }
            }
            if breakpoints.is_empty() {
                continue;
            }
            let name = match crate::session::callee_name(module, token) {
                Some((type_name, method, _)) => {
                    let short = type_name.rsplit(['.', '/', '+']).next().unwrap_or(&type_name).to_string();
                    format!("{short}.{method} returned")
                }
                None => format!("0x{token:08x} returned"),
            };
            sites.push(Site { il_offset: decoded.offset, name, breakpoints });
        }
        if sites.is_empty() {
            return None;
        }
        Some(ReturnWatch { thread_id, module: module_idx, method_token: frame.method_token, frame: frame_key(frame, depth), sites, returned: Vec::new() })
    }

    /// Whether `bp` is one of this watch's breakpoints. Matched by COM identity: the offset
    /// is native, and an IL breakpoint of the same method (a line's, an async step's) may
    /// carry the same number.
    pub(crate) fn owns(&self, bp: &ComPtr<ICorDebugBreakpoint>) -> bool {
        self.sites.iter().any(|s| s.breakpoints.iter().any(|b| b.same_object(bp)))
    }

    /// A hit of one of this watch's breakpoints (`owns`): on the stepping frame, the call's
    /// value is read and kept and the call's breakpoints go; anywhere else (a recursive call,
    /// another thread) nothing happens. Either way the event is continued, not reported.
    pub(crate) fn hit(&mut self, bp: &ComPtr<ICorDebugBreakpoint>, thread: &ComPtr<ICorDebugThread>, modules: &Modules) {
        let Some(index) = self.sites.iter().position(|s| s.breakpoints.iter().any(|b| b.same_object(bp))) else { return };
        let mut tid = 0u32;
        let _ = com_call!(thread, GetID, &mut tid);
        if tid != self.thread_id {
            return;
        }
        let Ok(frames) = frames::walk(thread, modules) else { return };
        let Some(top) = frames.first() else { return };
        if !self.is_frame(top, frames.len()) {
            return;
        }
        let site = self.sites.remove(index);
        for b in &site.breakpoints {
            let _ = com_call!(b, base.Activate, 0);
        }
        let Some(il3) = top.il_frame.as_ref().and_then(|f| f.cast::<ICorDebugILFrame3>().ok()) else { return };
        match com_get!(il3, GetReturnValueForILOffset => ICorDebugValue, site.il_offset) {
            Ok(value) => match crate::session::kept_answer(&value, &site.name) {
                Answer::Failed(_) | Answer::Void | Answer::Threw { .. } => {}
                answer => self.returned.push(Returned { name: site.name, answer }),
            },
            Err(e) => crate::session::trace(|| format!("ReturnWatch: {} at IL_{:04X} not read: {e}", site.name, site.il_offset)),
        }
    }

    /// Whether `top`, `depth` frames deep, is the frame the step started on.
    pub(crate) fn is_frame(&self, top: &FrameInfo, depth: usize) -> bool {
        top.module == Some(self.module) && top.method_token == self.method_token && frame_key(top, depth) == self.frame
    }

    pub(crate) fn thread_id(&self) -> u32 {
        self.thread_id
    }

    /// The values read so far, taken: the stop that ends the step owns them now.
    pub(crate) fn take_returned(&mut self) -> Vec<Returned> {
        std::mem::take(&mut self.returned)
    }
}

impl Drop for ReturnWatch {
    fn drop(&mut self) {
        for site in &self.sites {
            for b in &site.breakpoints {
                let _ = com_call!(b, base.Activate, 0);
            }
        }
        release(std::mem::take(&mut self.returned));
    }
}

/// Let go of the handles kept values hold.
pub(crate) fn release(returned: Vec<Returned>) {
    for r in returned {
        if let Answer::Object(handle) = r.answer {
            let _ = com_call!(handle, Dispose);
        }
    }
}

/// The value to list for a kept answer, made at the stop: an object's handle is the value
/// itself; a primitive is made again from its bytes (`ICorDebugEval::CreateValue`, which runs
/// nothing in the program), and so is a null reference. `None` for what cannot be shown.
pub(crate) fn value_of(answer: &Answer, thread: &ComPtr<ICorDebugThread>) -> Option<ComPtr<ICorDebugValue>> {
    match answer {
        Answer::Object(handle) => handle.cast::<ICorDebugValue>().ok(),
        Answer::Null => {
            let eval = com_get!(thread, CreateEval => ICorDebugEval).ok()?;
            com_get!(eval, CreateValue => ICorDebugValue, ELEMENT_TYPE_CLASS, std::ptr::null_mut()).ok()
        }
        Answer::Primitive { et, bytes } => {
            // `CreateValue` makes nothing wider than the primitives up to `R8` (as for a
            // call's argument, `session::call_values`), and no pointer.
            let created = match *et {
                ELEMENT_TYPE_I if bytes.len() == 8 => ELEMENT_TYPE_I8,
                ELEMENT_TYPE_U if bytes.len() == 8 => ELEMENT_TYPE_U8,
                ELEMENT_TYPE_PTR | ELEMENT_TYPE_FNPTR => return None,
                other => other,
            };
            let eval = com_get!(thread, CreateEval => ICorDebugEval).ok()?;
            let value = com_get!(eval, CreateValue => ICorDebugValue, created, std::ptr::null_mut()).ok()?;
            let generic = value.cast::<ICorDebugGenericValue>().ok()?;
            com_call!(generic, SetValue, bytes.as_ptr() as *mut std::ffi::c_void).ok()?;
            Some(value)
        }
        Answer::Void | Answer::Threw { .. } | Answer::Failed(_) => None,
    }
}
