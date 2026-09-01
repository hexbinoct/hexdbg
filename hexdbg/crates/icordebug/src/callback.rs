//! `ICorDebugManagedCallback` 1–4 as a hand-built COM object that turns every callback into
//! an [`Event`] on a channel and does nothing else.
//!
//! mscordbi calls *into* this object on its own threads. The spike validated the shape —
//! one allocation, four vtable pointers, one refcount, interior pointers recovered by
//! subtracting the field offset — on x86-64 and arm64 (`ROADMAP.md` §6.9). What changed
//! from the spike is what the thunks do: nothing. They AddRef the arguments, build an
//! `Event`, send it, and return `S_OK`. The process stays stopped until whoever receives
//! the event calls `Continue` on the controller the event carries, on their own thread.
//!
//! That is the threading invariant of `DESIGN.md` §3 made structural: this object holds a
//! `Sender<Event>` and no `ICorDebugProcess`, so it *cannot* continue. `NEXT.md` hard-won
//! fact 1 — a `Continue` from inside a callback tears the debuggee down and looks like an
//! attach failure — is additionally guarded at run time by [`inside_callback`], which the
//! engine consults before every `Continue`.

#![allow(non_snake_case)]

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::bindings::*;
use crate::com::{
    ComPtr, Guid, Hresult, IUnknownVtbl, E_NOINTERFACE, E_POINTER, IID_IUNKNOWN, S_FALSE, S_OK,
};
use crate::wide::from_wide;

// ------------------------------------------------------------------ the re-entrancy guard

thread_local! {
    static CALLBACK_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// True while the calling thread is inside a managed callback. `Continue` from such a
/// thread is the bug class the spike hit; the engine refuses it.
pub fn inside_callback() -> bool {
    CALLBACK_DEPTH.with(|d| d.get() > 0)
}

struct CallbackScope;

impl CallbackScope {
    fn enter() -> Self {
        CALLBACK_DEPTH.with(|d| d.set(d.get() + 1));
        Self
    }
}

impl Drop for CallbackScope {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|d| d.set(d.get() - 1));
    }
}

/// For tests and for the engine's own guard tests: run `f` as if inside a callback.
pub fn with_callback_scope<T>(f: impl FnOnce() -> T) -> T {
    let _scope = CallbackScope::enter();
    f()
}

// ------------------------------------------------------------------ events

/// One managed callback, as data. Every variant that can be continued carries the
/// controller mscordbi handed us, so the receiver continues on the right object.
#[derive(Debug)]
pub struct Event {
    /// The `ICorDebugAppDomain` / `ICorDebugProcess` / `ICorDebugController` passed to the
    /// callback, as a controller. `None` only for `ExitProcess`, which must not be continued.
    pub controller: Option<ComPtr<ICorDebugController>>,
    pub kind: EventKind,
}

#[derive(Debug)]
pub enum EventKind {
    Breakpoint {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
        breakpoint: ComPtr<ICorDebugBreakpoint>,
    },
    StepComplete {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
        stepper: ComPtr<ICorDebugStepper>,
        reason: CorDebugStepReason,
    },
    Break {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
    },
    /// The v1 exception callback: first chance (`unhandled == false`) or unhandled.
    Exception {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
        unhandled: bool,
    },
    /// The v2 exception callback, with the phase (`CorDebugExceptionCallbackType`).
    Exception2 {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
        frame: Option<ComPtr<ICorDebugFrame>>,
        offset: u32,
        event_type: CorDebugExceptionCallbackType,
        flags: u32,
    },
    ExceptionUnwind {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
        event_type: CorDebugExceptionUnwindCallbackType,
        flags: u32,
    },
    EvalComplete {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
        eval: ComPtr<ICorDebugEval>,
    },
    EvalException {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
        eval: ComPtr<ICorDebugEval>,
    },
    CreateProcess {
        process: ComPtr<ICorDebugProcess>,
    },
    ExitProcess {
        process: ComPtr<ICorDebugProcess>,
    },
    CreateThread {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
    },
    ExitThread {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
    },
    LoadModule {
        appdomain: ComPtr<ICorDebugAppDomain>,
        module: ComPtr<ICorDebugModule>,
    },
    UnloadModule {
        appdomain: ComPtr<ICorDebugAppDomain>,
        module: ComPtr<ICorDebugModule>,
    },
    LoadClass {
        appdomain: ComPtr<ICorDebugAppDomain>,
        class: ComPtr<ICorDebugClass>,
    },
    UnloadClass {
        appdomain: ComPtr<ICorDebugAppDomain>,
        class: ComPtr<ICorDebugClass>,
    },
    DebuggerError {
        process: ComPtr<ICorDebugProcess>,
        hr: Hresult,
        code: u32,
    },
    LogMessage {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
        level: i32,
        switch_name: String,
        message: String,
    },
    CreateAppDomain {
        process: ComPtr<ICorDebugProcess>,
        appdomain: ComPtr<ICorDebugAppDomain>,
    },
    ExitAppDomain {
        process: ComPtr<ICorDebugProcess>,
        appdomain: ComPtr<ICorDebugAppDomain>,
    },
    LoadAssembly {
        appdomain: ComPtr<ICorDebugAppDomain>,
        assembly: ComPtr<ICorDebugAssembly>,
    },
    UnloadAssembly {
        appdomain: ComPtr<ICorDebugAppDomain>,
        assembly: ComPtr<ICorDebugAssembly>,
    },
    ControlCTrap {
        process: ComPtr<ICorDebugProcess>,
    },
    NameChange {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: Option<ComPtr<ICorDebugThread>>,
    },
    UpdateModuleSymbols {
        appdomain: ComPtr<ICorDebugAppDomain>,
        module: ComPtr<ICorDebugModule>,
    },
    BreakpointSetError {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
        breakpoint: ComPtr<ICorDebugBreakpoint>,
        error: u32,
    },
    MdaNotification {
        thread: ComPtr<ICorDebugThread>,
        mda: ComPtr<ICorDebugMDA>,
    },
    CustomNotification {
        appdomain: ComPtr<ICorDebugAppDomain>,
        thread: ComPtr<ICorDebugThread>,
    },
    BeforeGarbageCollection {
        process: ComPtr<ICorDebugProcess>,
    },
    AfterGarbageCollection {
        process: ComPtr<ICorDebugProcess>,
    },
    DataBreakpoint {
        process: ComPtr<ICorDebugProcess>,
        thread: ComPtr<ICorDebugThread>,
    },
    /// A callback the engine has no use for (connections, remap, log switches). Continued
    /// without further ado.
    Other {
        name: &'static str,
    },
}

// ------------------------------------------------------------------ the object

#[repr(C)]
pub struct Callback {
    vtbl1: *const ICorDebugManagedCallbackVtbl,
    vtbl2: *const ICorDebugManagedCallback2Vtbl,
    vtbl3: *const ICorDebugManagedCallback3Vtbl,
    vtbl4: *const ICorDebugManagedCallback4Vtbl,
    refs: AtomicU32,
    sink: Box<dyn Fn(Event) + Send + Sync>,
}

/// Where events go. A closure rather than a channel so the receiver can fold them into
/// whatever it multiplexes on; `std::sync::mpsc` has no `select`.
pub type EventSink = Box<dyn Fn(Event) + Send + Sync>;

// The four interface pointers we hand out are interior pointers into one Callback; each
// thunk recovers the object by subtracting its vtable field's offset.
unsafe fn base_from(this: *mut c_void, field_offset: usize) -> *mut Callback {
    (this as *mut u8).sub(field_offset) as *mut Callback
}

unsafe fn base1<'a>(this: *mut c_void) -> &'a Callback {
    &*base_from(this, offset_of!(Callback, vtbl1))
}
unsafe fn base2<'a>(this: *mut c_void) -> &'a Callback {
    &*base_from(this, offset_of!(Callback, vtbl2))
}
unsafe fn base3<'a>(this: *mut c_void) -> &'a Callback {
    &*base_from(this, offset_of!(Callback, vtbl3))
}
unsafe fn base4<'a>(this: *mut c_void) -> &'a Callback {
    &*base_from(this, offset_of!(Callback, vtbl4))
}

/// Owning handle to the callback object, for the side that created it. Dropping it
/// releases our reference; mscordbi keeps its own for as long as it holds the handler.
pub struct CallbackHandle {
    raw: *mut Callback,
}

unsafe impl Send for CallbackHandle {}

impl CallbackHandle {
    /// The `ICorDebugManagedCallback` pointer to hand to `SetManagedHandler`. vtbl1 is at
    /// offset 0, so this is also the object's IUnknown identity.
    pub fn as_interface(&self) -> *mut c_void {
        self.raw as *mut c_void
    }
}

impl Drop for CallbackHandle {
    fn drop(&mut self) {
        unsafe {
            release(self.raw);
        }
    }
}

impl Callback {
    pub fn new(sink: EventSink) -> CallbackHandle {
        let boxed = Box::new(Callback {
            vtbl1: &VTBL1,
            vtbl2: &VTBL2,
            vtbl3: &VTBL3,
            vtbl4: &VTBL4,
            refs: AtomicU32::new(1),
            sink,
        });
        CallbackHandle { raw: Box::into_raw(boxed) }
    }

    /// Forward an event. `controller` is the `[in]` controller pointer of the callback,
    /// which is only valid for the duration of the call unless AddRef'd — `clone_from_raw`
    /// does that.
    unsafe fn emit(&self, controller: *mut c_void, kind: EventKind) {
        let controller = ComPtr::<ICorDebugController>::clone_from_raw(controller).ok();
        (self.sink)(Event { controller, kind });
    }
}

// ------------------------------------------------------------------ IUnknown

unsafe fn qi(cb: &Callback, this: *mut Callback, iid: *const Guid, out: *mut *mut c_void) -> Hresult {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let iid = *iid;
    let base = this as *mut u8;
    let found = if iid == IID_IUNKNOWN || iid == IID_ICorDebugManagedCallback {
        base.add(offset_of!(Callback, vtbl1))
    } else if iid == IID_ICorDebugManagedCallback2 {
        base.add(offset_of!(Callback, vtbl2))
    } else if iid == IID_ICorDebugManagedCallback3 {
        base.add(offset_of!(Callback, vtbl3))
    } else if iid == IID_ICorDebugManagedCallback4 {
        base.add(offset_of!(Callback, vtbl4))
    } else {
        *out = std::ptr::null_mut();
        return E_NOINTERFACE;
    };
    cb.refs.fetch_add(1, Ordering::Relaxed);
    *out = found as *mut c_void;
    S_OK
}

unsafe fn release(this: *mut Callback) -> u32 {
    let left = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(this));
    }
    left
}

macro_rules! iunknown_for {
    ($field:ident, $qi:ident, $addref:ident, $release:ident) => {
        unsafe extern "system" fn $qi(
            this: *mut c_void,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> Hresult {
            let base = base_from(this, offset_of!(Callback, $field));
            qi(&*base, base, iid, out)
        }
        unsafe extern "system" fn $addref(this: *mut c_void) -> u32 {
            let base = base_from(this, offset_of!(Callback, $field));
            (*base).refs.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "system" fn $release(this: *mut c_void) -> u32 {
            release(base_from(this, offset_of!(Callback, $field)))
        }
    };
}

iunknown_for!(vtbl1, qi1, addref1, release1);
iunknown_for!(vtbl2, qi2, addref2, release2);
iunknown_for!(vtbl3, qi3, addref3, release3);
iunknown_for!(vtbl4, qi4, addref4, release4);

// ------------------------------------------------------------------ thunks

/// AddRef a borrowed `[in]` interface pointer, or bail out of the thunk with a queued
/// `Other` event so the process is still continued.
macro_rules! take {
    ($cb:expr, $controller:expr, $raw:expr, $iface:ty, $name:expr) => {
        match ComPtr::<$iface>::clone_from_raw($raw) {
            Ok(p) => p,
            Err(_) => {
                $cb.emit($controller, EventKind::Other { name: $name });
                return S_OK;
            }
        }
    };
}

macro_rules! thunk {
    // Events that carry (appdomain, thread) and nothing else.
    ($base:ident, $name:ident, $variant:ident) => {
        unsafe extern "system" fn $name(this: *mut c_void, appdomain: *mut c_void, thread: *mut c_void) -> Hresult {
            let _scope = CallbackScope::enter();
            let cb = $base(this);
            let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, stringify!($variant));
            let th = take!(cb, appdomain, thread, ICorDebugThread, stringify!($variant));
            cb.emit(appdomain, EventKind::$variant { appdomain: ad, thread: th });
            S_OK
        }
    };
}

// --- ICorDebugManagedCallback

unsafe extern "system" fn cb_breakpoint(this: *mut c_void, appdomain: *mut c_void, thread: *mut c_void, breakpoint: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "Breakpoint");
    let th = take!(cb, appdomain, thread, ICorDebugThread, "Breakpoint");
    let bp = take!(cb, appdomain, breakpoint, ICorDebugBreakpoint, "Breakpoint");
    cb.emit(appdomain, EventKind::Breakpoint { appdomain: ad, thread: th, breakpoint: bp });
    S_OK
}

unsafe extern "system" fn cb_step_complete(this: *mut c_void, appdomain: *mut c_void, thread: *mut c_void, stepper: *mut c_void, reason: u32) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "StepComplete");
    let th = take!(cb, appdomain, thread, ICorDebugThread, "StepComplete");
    let st = take!(cb, appdomain, stepper, ICorDebugStepper, "StepComplete");
    cb.emit(appdomain, EventKind::StepComplete { appdomain: ad, thread: th, stepper: st, reason });
    S_OK
}

thunk!(base1, cb_break, Break);

unsafe extern "system" fn cb_exception(this: *mut c_void, appdomain: *mut c_void, thread: *mut c_void, unhandled: i32) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "Exception");
    let th = take!(cb, appdomain, thread, ICorDebugThread, "Exception");
    cb.emit(appdomain, EventKind::Exception { appdomain: ad, thread: th, unhandled: unhandled != 0 });
    S_OK
}

unsafe extern "system" fn cb_eval_complete(this: *mut c_void, appdomain: *mut c_void, thread: *mut c_void, eval: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "EvalComplete");
    let th = take!(cb, appdomain, thread, ICorDebugThread, "EvalComplete");
    let ev = take!(cb, appdomain, eval, ICorDebugEval, "EvalComplete");
    cb.emit(appdomain, EventKind::EvalComplete { appdomain: ad, thread: th, eval: ev });
    S_OK
}

unsafe extern "system" fn cb_eval_exception(this: *mut c_void, appdomain: *mut c_void, thread: *mut c_void, eval: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "EvalException");
    let th = take!(cb, appdomain, thread, ICorDebugThread, "EvalException");
    let ev = take!(cb, appdomain, eval, ICorDebugEval, "EvalException");
    cb.emit(appdomain, EventKind::EvalException { appdomain: ad, thread: th, eval: ev });
    S_OK
}

unsafe extern "system" fn cb_create_process(this: *mut c_void, process: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let p = take!(cb, process, process, ICorDebugProcess, "CreateProcess");
    cb.emit(process, EventKind::CreateProcess { process: p });
    S_OK
}

/// The debuggee is gone. No controller is attached to the event: there is nothing left to
/// continue, and continuing a dead process is one of the ways the spike previously looked
/// like an attach failure.
unsafe extern "system" fn cb_exit_process(this: *mut c_void, process: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    if let Ok(p) = ComPtr::<ICorDebugProcess>::clone_from_raw(process) {
        (cb.sink)(Event { controller: None, kind: EventKind::ExitProcess { process: p } });
    }
    S_OK
}

thunk!(base1, cb_create_thread, CreateThread);
thunk!(base1, cb_exit_thread, ExitThread);

unsafe extern "system" fn cb_load_module(this: *mut c_void, appdomain: *mut c_void, module: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "LoadModule");
    let m = take!(cb, appdomain, module, ICorDebugModule, "LoadModule");
    cb.emit(appdomain, EventKind::LoadModule { appdomain: ad, module: m });
    S_OK
}

unsafe extern "system" fn cb_unload_module(this: *mut c_void, appdomain: *mut c_void, module: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "UnloadModule");
    let m = take!(cb, appdomain, module, ICorDebugModule, "UnloadModule");
    cb.emit(appdomain, EventKind::UnloadModule { appdomain: ad, module: m });
    S_OK
}

unsafe extern "system" fn cb_load_class(this: *mut c_void, appdomain: *mut c_void, class: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "LoadClass");
    let c = take!(cb, appdomain, class, ICorDebugClass, "LoadClass");
    cb.emit(appdomain, EventKind::LoadClass { appdomain: ad, class: c });
    S_OK
}

unsafe extern "system" fn cb_unload_class(this: *mut c_void, appdomain: *mut c_void, class: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "UnloadClass");
    let c = take!(cb, appdomain, class, ICorDebugClass, "UnloadClass");
    cb.emit(appdomain, EventKind::UnloadClass { appdomain: ad, class: c });
    S_OK
}

unsafe extern "system" fn cb_debugger_error(this: *mut c_void, process: *mut c_void, hr: Hresult, code: u32) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let p = take!(cb, process, process, ICorDebugProcess, "DebuggerError");
    cb.emit(process, EventKind::DebuggerError { process: p, hr, code });
    S_OK
}

unsafe fn wide_or_empty(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    from_wide(std::slice::from_raw_parts(p, len))
}

unsafe extern "system" fn cb_log_message(this: *mut c_void, appdomain: *mut c_void, thread: *mut c_void, level: i32, switch_name: *const u16, message: *const u16) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "LogMessage");
    let th = take!(cb, appdomain, thread, ICorDebugThread, "LogMessage");
    cb.emit(
        appdomain,
        EventKind::LogMessage {
            appdomain: ad,
            thread: th,
            level,
            switch_name: wide_or_empty(switch_name),
            message: wide_or_empty(message),
        },
    );
    S_OK
}

unsafe extern "system" fn cb_log_switch(this: *mut c_void, appdomain: *mut c_void, _thread: *mut c_void, _level: i32, _reason: u32, _name: *const u16, _parent: *const u16) -> Hresult {
    let _scope = CallbackScope::enter();
    base1(this).emit(appdomain, EventKind::Other { name: "LogSwitch" });
    S_OK
}

unsafe extern "system" fn cb_create_appdomain(this: *mut c_void, process: *mut c_void, appdomain: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let p = take!(cb, process, process, ICorDebugProcess, "CreateAppDomain");
    let ad = take!(cb, process, appdomain, ICorDebugAppDomain, "CreateAppDomain");
    cb.emit(process, EventKind::CreateAppDomain { process: p, appdomain: ad });
    S_OK
}

unsafe extern "system" fn cb_exit_appdomain(this: *mut c_void, process: *mut c_void, appdomain: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let p = take!(cb, process, process, ICorDebugProcess, "ExitAppDomain");
    let ad = take!(cb, process, appdomain, ICorDebugAppDomain, "ExitAppDomain");
    cb.emit(process, EventKind::ExitAppDomain { process: p, appdomain: ad });
    S_OK
}

unsafe extern "system" fn cb_load_assembly(this: *mut c_void, appdomain: *mut c_void, assembly: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "LoadAssembly");
    let a = take!(cb, appdomain, assembly, ICorDebugAssembly, "LoadAssembly");
    cb.emit(appdomain, EventKind::LoadAssembly { appdomain: ad, assembly: a });
    S_OK
}

unsafe extern "system" fn cb_unload_assembly(this: *mut c_void, appdomain: *mut c_void, assembly: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "UnloadAssembly");
    let a = take!(cb, appdomain, assembly, ICorDebugAssembly, "UnloadAssembly");
    cb.emit(appdomain, EventKind::UnloadAssembly { appdomain: ad, assembly: a });
    S_OK
}

/// ControlCTrap must report whether it handled the trap; we did not.
unsafe extern "system" fn cb_control_c_trap(this: *mut c_void, process: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let p = take!(cb, process, process, ICorDebugProcess, "ControlCTrap");
    cb.emit(process, EventKind::ControlCTrap { process: p });
    S_FALSE
}

unsafe extern "system" fn cb_name_change(this: *mut c_void, appdomain: *mut c_void, thread: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "NameChange");
    let th = ComPtr::<ICorDebugThread>::clone_from_raw_opt(thread);
    cb.emit(appdomain, EventKind::NameChange { appdomain: ad, thread: th });
    S_OK
}

unsafe extern "system" fn cb_update_module_symbols(this: *mut c_void, appdomain: *mut c_void, module: *mut c_void, _stream: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "UpdateModuleSymbols");
    let m = take!(cb, appdomain, module, ICorDebugModule, "UpdateModuleSymbols");
    cb.emit(appdomain, EventKind::UpdateModuleSymbols { appdomain: ad, module: m });
    S_OK
}

unsafe extern "system" fn cb_edit_and_continue_remap(this: *mut c_void, appdomain: *mut c_void, _thread: *mut c_void, _function: *mut c_void, _accurate: i32) -> Hresult {
    let _scope = CallbackScope::enter();
    base1(this).emit(appdomain, EventKind::Other { name: "EditAndContinueRemap" });
    S_OK
}

unsafe extern "system" fn cb_breakpoint_set_error(this: *mut c_void, appdomain: *mut c_void, thread: *mut c_void, breakpoint: *mut c_void, error: u32) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base1(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "BreakpointSetError");
    let th = take!(cb, appdomain, thread, ICorDebugThread, "BreakpointSetError");
    let bp = take!(cb, appdomain, breakpoint, ICorDebugBreakpoint, "BreakpointSetError");
    cb.emit(appdomain, EventKind::BreakpointSetError { appdomain: ad, thread: th, breakpoint: bp, error });
    S_OK
}

// --- ICorDebugManagedCallback2

unsafe extern "system" fn cb2_function_remap_opportunity(this: *mut c_void, appdomain: *mut c_void, _thread: *mut c_void, _old: *mut c_void, _new: *mut c_void, _offset: u32) -> Hresult {
    let _scope = CallbackScope::enter();
    base2(this).emit(appdomain, EventKind::Other { name: "FunctionRemapOpportunity" });
    S_OK
}

unsafe extern "system" fn cb2_create_connection(this: *mut c_void, process: *mut c_void, _id: u32, _name: *const u16) -> Hresult {
    let _scope = CallbackScope::enter();
    base2(this).emit(process, EventKind::Other { name: "CreateConnection" });
    S_OK
}

unsafe extern "system" fn cb2_change_connection(this: *mut c_void, process: *mut c_void, _id: u32) -> Hresult {
    let _scope = CallbackScope::enter();
    base2(this).emit(process, EventKind::Other { name: "ChangeConnection" });
    S_OK
}

unsafe extern "system" fn cb2_destroy_connection(this: *mut c_void, process: *mut c_void, _id: u32) -> Hresult {
    let _scope = CallbackScope::enter();
    base2(this).emit(process, EventKind::Other { name: "DestroyConnection" });
    S_OK
}

unsafe extern "system" fn cb2_exception(this: *mut c_void, appdomain: *mut c_void, thread: *mut c_void, frame: *mut c_void, offset: u32, event_type: u32, flags: u32) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base2(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "Exception2");
    let th = take!(cb, appdomain, thread, ICorDebugThread, "Exception2");
    let fr = ComPtr::<ICorDebugFrame>::clone_from_raw_opt(frame);
    cb.emit(appdomain, EventKind::Exception2 { appdomain: ad, thread: th, frame: fr, offset, event_type, flags });
    S_OK
}

unsafe extern "system" fn cb2_exception_unwind(this: *mut c_void, appdomain: *mut c_void, thread: *mut c_void, event_type: u32, flags: u32) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base2(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "ExceptionUnwind");
    let th = take!(cb, appdomain, thread, ICorDebugThread, "ExceptionUnwind");
    cb.emit(appdomain, EventKind::ExceptionUnwind { appdomain: ad, thread: th, event_type, flags });
    S_OK
}

unsafe extern "system" fn cb2_function_remap_complete(this: *mut c_void, appdomain: *mut c_void, _thread: *mut c_void, _function: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    base2(this).emit(appdomain, EventKind::Other { name: "FunctionRemapComplete" });
    S_OK
}

unsafe extern "system" fn cb2_mda_notification(this: *mut c_void, controller: *mut c_void, thread: *mut c_void, mda: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base2(this);
    let th = take!(cb, controller, thread, ICorDebugThread, "MDANotification");
    let m = take!(cb, controller, mda, ICorDebugMDA, "MDANotification");
    cb.emit(controller, EventKind::MdaNotification { thread: th, mda: m });
    S_OK
}

// --- ICorDebugManagedCallback3: the one method whose controller is not the first parameter.

unsafe extern "system" fn cb3_custom_notification(this: *mut c_void, thread: *mut c_void, appdomain: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base3(this);
    let ad = take!(cb, appdomain, appdomain, ICorDebugAppDomain, "CustomNotification");
    let th = take!(cb, appdomain, thread, ICorDebugThread, "CustomNotification");
    cb.emit(appdomain, EventKind::CustomNotification { appdomain: ad, thread: th });
    S_OK
}

// --- ICorDebugManagedCallback4

unsafe extern "system" fn cb4_before_gc(this: *mut c_void, process: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base4(this);
    let p = take!(cb, process, process, ICorDebugProcess, "BeforeGarbageCollection");
    cb.emit(process, EventKind::BeforeGarbageCollection { process: p });
    S_OK
}

unsafe extern "system" fn cb4_after_gc(this: *mut c_void, process: *mut c_void) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base4(this);
    let p = take!(cb, process, process, ICorDebugProcess, "AfterGarbageCollection");
    cb.emit(process, EventKind::AfterGarbageCollection { process: p });
    S_OK
}

unsafe extern "system" fn cb4_data_breakpoint(this: *mut c_void, process: *mut c_void, thread: *mut c_void, _context: *const u8, _size: u32) -> Hresult {
    let _scope = CallbackScope::enter();
    let cb = base4(this);
    let p = take!(cb, process, process, ICorDebugProcess, "DataBreakpoint");
    let th = take!(cb, process, thread, ICorDebugThread, "DataBreakpoint");
    cb.emit(process, EventKind::DataBreakpoint { process: p, thread: th });
    S_OK
}

// ------------------------------------------------------------------ the vtables themselves
//
// These are the generated, typed vtable structs, so every thunk's signature is checked
// against the IDL at compile time — the spike's `[*const c_void; 26]` could not do that.
// `static` rather than `const` so all four interface views share one address.

static VTBL1: ICorDebugManagedCallbackVtbl = ICorDebugManagedCallbackVtbl {
    base: IUnknownVtbl { query_interface: qi1, add_ref: addref1, release: release1 },
    Breakpoint: cb_breakpoint,
    StepComplete: cb_step_complete,
    Break: cb_break,
    Exception: cb_exception,
    EvalComplete: cb_eval_complete,
    EvalException: cb_eval_exception,
    CreateProcess: cb_create_process,
    ExitProcess: cb_exit_process,
    CreateThread: cb_create_thread,
    ExitThread: cb_exit_thread,
    LoadModule: cb_load_module,
    UnloadModule: cb_unload_module,
    LoadClass: cb_load_class,
    UnloadClass: cb_unload_class,
    DebuggerError: cb_debugger_error,
    LogMessage: cb_log_message,
    LogSwitch: cb_log_switch,
    CreateAppDomain: cb_create_appdomain,
    ExitAppDomain: cb_exit_appdomain,
    LoadAssembly: cb_load_assembly,
    UnloadAssembly: cb_unload_assembly,
    ControlCTrap: cb_control_c_trap,
    NameChange: cb_name_change,
    UpdateModuleSymbols: cb_update_module_symbols,
    EditAndContinueRemap: cb_edit_and_continue_remap,
    BreakpointSetError: cb_breakpoint_set_error,
};

static VTBL2: ICorDebugManagedCallback2Vtbl = ICorDebugManagedCallback2Vtbl {
    base: IUnknownVtbl { query_interface: qi2, add_ref: addref2, release: release2 },
    FunctionRemapOpportunity: cb2_function_remap_opportunity,
    CreateConnection: cb2_create_connection,
    ChangeConnection: cb2_change_connection,
    DestroyConnection: cb2_destroy_connection,
    Exception: cb2_exception,
    ExceptionUnwind: cb2_exception_unwind,
    FunctionRemapComplete: cb2_function_remap_complete,
    MDANotification: cb2_mda_notification,
};

static VTBL3: ICorDebugManagedCallback3Vtbl = ICorDebugManagedCallback3Vtbl {
    base: IUnknownVtbl { query_interface: qi3, add_ref: addref3, release: release3 },
    CustomNotification: cb3_custom_notification,
};

static VTBL4: ICorDebugManagedCallback4Vtbl = ICorDebugManagedCallback4Vtbl {
    base: IUnknownVtbl { query_interface: qi4, add_ref: addref4, release: release4 },
    BeforeGarbageCollection: cb4_before_gc,
    AfterGarbageCollection: cb4_after_gc,
    DataBreakpoint: cb4_data_breakpoint,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_scope_is_visible_to_the_guard() {
        assert!(!inside_callback());
        with_callback_scope(|| {
            assert!(inside_callback());
            with_callback_scope(|| assert!(inside_callback()));
            assert!(inside_callback());
        });
        assert!(!inside_callback());
    }

    #[test]
    fn callback_scope_is_per_thread() {
        with_callback_scope(|| {
            let other = std::thread::spawn(inside_callback).join().unwrap();
            assert!(!other, "another thread must not look like it is inside our callback");
        });
    }

    #[test]
    fn query_interface_hands_out_all_four_views_and_counts_them() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let handle = Callback::new(Box::new(move |e| { let _ = tx.send(e); }));
        let this = handle.as_interface();
        unsafe {
            let vt = &**(this as *const *const ICorDebugManagedCallbackVtbl);
            for iid in [IID_IUNKNOWN, IID_ICorDebugManagedCallback, IID_ICorDebugManagedCallback2, IID_ICorDebugManagedCallback3, IID_ICorDebugManagedCallback4] {
                let mut out = std::ptr::null_mut();
                assert_eq!((vt.base.query_interface)(this, &iid, &mut out), S_OK);
                assert!(!out.is_null());
                // IUnknown identity: the v1 view is the object itself.
                if iid == IID_IUNKNOWN {
                    assert_eq!(out, this);
                }
                let other_vt = &**(out as *const *const IUnknownVtbl);
                (other_vt.release)(out);
            }
            let mut out = std::ptr::null_mut();
            let bogus = Guid::new(1, 2, 3, [4; 8]);
            assert_eq!((vt.base.query_interface)(this, &bogus, &mut out), E_NOINTERFACE);
            assert_eq!((*(this as *const Callback)).refs.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn a_thunk_forwards_an_event_and_does_not_continue() {
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = Callback::new(Box::new(move |e| { let _ = tx.send(e); }));
        let this = handle.as_interface();
        unsafe {
            let vt = &**(this as *const *const ICorDebugManagedCallbackVtbl);
            // A null controller is tolerated by the thunk (the event is still queued); a
            // real one would be AddRef'd. Only ExitProcess has no controller by design.
            assert_eq!((vt.DebuggerError)(this, std::ptr::null_mut(), -1, 7), S_OK);
        }
        let event = rx.recv().unwrap();
        assert!(event.controller.is_none());
        assert!(matches!(event.kind, EventKind::Other { .. }));
    }
}
