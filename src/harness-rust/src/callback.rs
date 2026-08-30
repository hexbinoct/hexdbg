//! `ICorDebugManagedCallback` 1-4 implemented as a hand-built COM object.
//!
//! This is the part of the port RUST-ARM.md 4.2 calls the highest risk: mscordbi calls
//! *into* us, so we have to hand the runtime a vtable it can invoke. One allocation carries
//! four vtable pointers and one refcount, which keeps COM identity correct — every
//! QueryInterface for IUnknown returns the same pointer — without tear-off objects.
//!
//! Two rules from the C# arm are load-bearing here (RUST-ARM.md 1a and the ClrDebug
//! rooting lesson):
//!   * never call Continue from inside a callback — queue the controller for the pump thread;
//!   * keep the breakpoint rooted, or the interface is released out from under the attach.

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use crate::com::{
    check, ComPtr, Guid, Hresult, IUnknownVtbl, Interface, E_NOINTERFACE, E_POINTER, IID_IUNKNOWN,
    S_FALSE, S_OK,
};
use crate::cordebug::*;
use crate::walker::{WalkResult, Walker};

pub struct Sample {
    pub ms: f64,
    pub result: WalkResult,
}

/// State shared between the callback (running on mscordbi's thread) and `main`.
pub struct Session {
    pub max_depth: i32,
    pub target_module: String,
    pub target_type: Vec<u16>,
    pub target_method: Vec<u16>,
    pub warmup_hits: usize,
    pub continue_tx: Mutex<Sender<ComPtr<ICorDebugController>>>,
    pub samples: Mutex<Vec<Sample>>,
    pub breakpoint_set: AtomicBool,
    /// Rooted for the lifetime of the attach. Dropping this releases the only reference we
    /// hold to the breakpoint, which is the Rust equivalent of the collected-RCW bug.
    pub breakpoint: Mutex<Option<ComPtr<ICorDebugBreakpoint>>>,
    pub finished: Mutex<bool>,
    pub finished_cv: Condvar,
}

impl Session {
    pub fn finish(&self) {
        *self.finished.lock().unwrap() = true;
        self.finished_cv.notify_all();
    }
}

// ------------------------------------------------------------------ vtable layouts

#[repr(C)]
pub struct ManagedCallbackVtbl {
    pub base: IUnknownVtbl,
    pub slots: [*const c_void; 26],
}

#[repr(C)]
pub struct ManagedCallback2Vtbl {
    pub base: IUnknownVtbl,
    pub slots: [*const c_void; 8],
}

#[repr(C)]
pub struct ManagedCallback3Vtbl {
    pub base: IUnknownVtbl,
    pub slots: [*const c_void; 1],
}

#[repr(C)]
pub struct ManagedCallback4Vtbl {
    pub base: IUnknownVtbl,
    pub slots: [*const c_void; 3],
}

#[repr(C)]
pub struct Callback {
    vtbl1: *const ManagedCallbackVtbl,
    vtbl2: *const ManagedCallback2Vtbl,
    vtbl3: *const ManagedCallback3Vtbl,
    vtbl4: *const ManagedCallback4Vtbl,
    refs: AtomicU32,
    session: Arc<Session>,
}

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

impl Callback {
    pub fn new(session: Arc<Session>) -> *mut Callback {
        let boxed = Box::new(Callback {
            vtbl1: &VTBL1,
            vtbl2: &VTBL2,
            vtbl3: &VTBL3,
            vtbl4: &VTBL4,
            refs: AtomicU32::new(1),
            session,
        });
        Box::into_raw(boxed)
    }

    /// The `ICorDebugManagedCallback` pointer to hand to `SetManagedHandler`. vtbl1 is at
    /// offset 0, so this is also the object's IUnknown identity.
    pub fn as_interface(this: *mut Callback) -> *mut c_void {
        this as *mut c_void
    }

    /// Queue a controller for the pump thread. Continuing here would be re-entrant and
    /// would tear the debuggee down (RUST-ARM.md 1a).
    unsafe fn queue_continue(&self, controller: *mut c_void) {
        match ComPtr::<ICorDebugController>::clone_from_raw(controller) {
            Ok(c) => {
                let _ = self.session.continue_tx.lock().unwrap().send(c);
            }
            Err(_) => eprintln!("event arrived with no controller; cannot continue"),
        }
    }
}

// ------------------------------------------------------------------ IUnknown

unsafe fn qi(cb: &Callback, this: *mut Callback, iid: *const Guid, out: *mut *mut c_void) -> Hresult {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let iid = *iid;
    let base = this as *mut u8;
    let found = if iid == IID_IUNKNOWN || iid == IID_ICORDEBUG_MANAGED_CALLBACK {
        base.add(offset_of!(Callback, vtbl1))
    } else if iid == IID_ICORDEBUG_MANAGED_CALLBACK2 {
        base.add(offset_of!(Callback, vtbl2))
    } else if iid == IID_ICORDEBUG_MANAGED_CALLBACK3 {
        base.add(offset_of!(Callback, vtbl3))
    } else if iid == IID_ICORDEBUG_MANAGED_CALLBACK4 {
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

/// Generates the three IUnknown thunks for one of the four interface views.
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

// ------------------------------------------------------------------ event thunks
//
// Every method of callbacks 1, 2 and 4 takes its controller (an ICorDebugAppDomain,
// ICorDebugProcess or ICorDebugController — all single-inheritance from
// ICorDebugController) as the first parameter, so the default handling is uniform: ignore
// the event, queue the controller, return S_OK. Callback 3 is the exception and is written
// out by hand below.

macro_rules! passthrough {
    ($base:ident, $name:ident $(, $p:ident : $t:ty)*) => {
        unsafe extern "system" fn $name(
            this: *mut c_void,
            controller: *mut c_void
            $(, $p: $t)*
        ) -> Hresult {
            $( let _ = $p; )*
            $base(this).queue_continue(controller);
            S_OK
        }
    };
}

// --- ICorDebugManagedCallback
passthrough!(base1, cb_step_complete, _t: *mut c_void, _s: *mut c_void, _r: u32);
passthrough!(base1, cb_break, _t: *mut c_void);
passthrough!(base1, cb_exception, _t: *mut c_void, _u: Bool32);
passthrough!(base1, cb_eval_complete, _t: *mut c_void, _e: *mut c_void);
passthrough!(base1, cb_eval_exception, _t: *mut c_void, _e: *mut c_void);
passthrough!(base1, cb_create_process);
passthrough!(base1, cb_create_thread, _t: *mut c_void);
passthrough!(base1, cb_exit_thread, _t: *mut c_void);
passthrough!(base1, cb_unload_module, _m: *mut c_void);
passthrough!(base1, cb_load_class, _c: *mut c_void);
passthrough!(base1, cb_unload_class, _c: *mut c_void);
passthrough!(base1, cb_debugger_error, _hr: Hresult, _code: u32);
passthrough!(base1, cb_log_message, _t: *mut c_void, _l: i32, _n: *mut u16, _m: *mut u16);
passthrough!(base1, cb_log_switch, _t: *mut c_void, _l: i32, _r: u32, _n: *mut u16, _p: *mut u16);
passthrough!(base1, cb_create_appdomain, _ad: *mut c_void);
passthrough!(base1, cb_exit_appdomain, _ad: *mut c_void);
passthrough!(base1, cb_load_assembly, _a: *mut c_void);
passthrough!(base1, cb_unload_assembly, _a: *mut c_void);
passthrough!(base1, cb_name_change, _t: *mut c_void);
passthrough!(base1, cb_update_module_symbols, _m: *mut c_void, _s: *mut c_void);
passthrough!(base1, cb_edit_and_continue_remap, _t: *mut c_void, _f: *mut c_void, _a: Bool32);
passthrough!(base1, cb_breakpoint_set_error, _t: *mut c_void, _b: *mut c_void, _e: u32);

/// ControlCTrap must report whether it handled the trap; we did not.
unsafe extern "system" fn cb_control_c_trap(this: *mut c_void, process: *mut c_void) -> Hresult {
    base1(this).queue_continue(process);
    S_FALSE
}

/// The debuggee is gone — there is nothing left to continue, and continuing a dead process
/// is one of the ways this spike previously looked like an attach failure.
unsafe extern "system" fn cb_exit_process(this: *mut c_void, _process: *mut c_void) -> Hresult {
    base1(this).session.finish();
    S_OK
}

unsafe extern "system" fn cb_load_module(
    this: *mut c_void,
    appdomain: *mut c_void,
    module: *mut c_void,
) -> Hresult {
    let cb = base1(this);
    if let Err(e) = arm_breakpoint(cb, module) {
        eprintln!("failed to arm breakpoint: {e}");
        cb.session.finish();
    }
    cb.queue_continue(appdomain);
    S_OK
}

unsafe extern "system" fn cb_breakpoint(
    this: *mut c_void,
    appdomain: *mut c_void,
    thread: *mut c_void,
    _breakpoint: *mut c_void,
) -> Hresult {
    let cb = base1(this);
    if let Err(e) = on_breakpoint(cb, thread) {
        eprintln!("walk failed: {e}");
    }
    cb.queue_continue(appdomain);
    S_OK
}

// --- ICorDebugManagedCallback2
passthrough!(base2, cb2_function_remap_opportunity, _t: *mut c_void, _o: *mut c_void, _n: *mut c_void, _il: u32);
passthrough!(base2, cb2_create_connection, _id: u32, _n: *mut u16);
passthrough!(base2, cb2_change_connection, _id: u32);
passthrough!(base2, cb2_destroy_connection, _id: u32);
passthrough!(base2, cb2_exception, _t: *mut c_void, _f: *mut c_void, _off: u32, _k: u32, _fl: u32);
passthrough!(base2, cb2_exception_unwind, _t: *mut c_void, _k: u32, _fl: u32);
passthrough!(base2, cb2_function_remap_complete, _t: *mut c_void, _f: *mut c_void);
passthrough!(base2, cb2_mda_notification, _t: *mut c_void, _m: *mut c_void);

// --- ICorDebugManagedCallback3: the one method whose controller is not the first parameter.
unsafe extern "system" fn cb3_custom_notification(
    this: *mut c_void,
    _thread: *mut c_void,
    appdomain: *mut c_void,
) -> Hresult {
    base3(this).queue_continue(appdomain);
    S_OK
}

// --- ICorDebugManagedCallback4
passthrough!(base4, cb4_before_gc);
passthrough!(base4, cb4_after_gc);
passthrough!(base4, cb4_data_breakpoint, _t: *mut c_void, _ctx: *mut u8, _n: u32);

// ------------------------------------------------------------------ the two real handlers

unsafe fn arm_breakpoint(cb: &Callback, module: *mut c_void) -> crate::com::Result<()> {
    if cb.session.breakpoint_set.load(Ordering::Relaxed) {
        return Ok(());
    }
    let module = ComPtr::<ICorDebugModule>::clone_from_raw(module)?;
    let name = crate::wide::module_name(&module)?;
    if !name.to_ascii_lowercase().ends_with(&cb.session.target_module.to_ascii_lowercase()) {
        return Ok(());
    }

    let mut import_raw = std::ptr::null_mut();
    check(
        (module.vtbl().GetMetaDataInterface)(module.as_raw(), &IMetaDataImport::IID, &mut import_raw),
        "ICorDebugModule::GetMetaDataInterface",
    )?;
    let import = ComPtr::<IMetaDataImport>::from_raw(import_raw)?;

    let mut type_def: MdTypeDef = 0;
    check(
        (import.vtbl().FindTypeDefByName)(
            import.as_raw(),
            cb.session.target_type.as_ptr(),
            0,
            &mut type_def,
        ),
        "IMetaDataImport::FindTypeDefByName",
    )?;

    let mut henum: HCorEnum = std::ptr::null_mut();
    let mut method: MdMethodDef = 0;
    let mut fetched: u32 = 0;
    check(
        (import.vtbl().EnumMethodsWithName)(
            import.as_raw(),
            &mut henum,
            type_def,
            cb.session.target_method.as_ptr(),
            &mut method,
            1,
            &mut fetched,
        ),
        "IMetaDataImport::EnumMethodsWithName",
    )?;
    if !henum.is_null() {
        (import.vtbl().CloseEnum)(import.as_raw(), henum);
    }
    if fetched == 0 {
        return Err(crate::com::ComError { hr: E_POINTER, what: "target method not found" });
    }

    let mut function_raw = std::ptr::null_mut();
    check(
        (module.vtbl().GetFunctionFromToken)(module.as_raw(), method, &mut function_raw),
        "ICorDebugModule::GetFunctionFromToken",
    )?;
    let function = ComPtr::<ICorDebugFunction>::from_raw(function_raw)?;

    let mut bp_raw = std::ptr::null_mut();
    check(
        (function.vtbl().CreateBreakpoint)(function.as_raw(), &mut bp_raw),
        "ICorDebugFunction::CreateBreakpoint",
    )?;
    let bp = ComPtr::<ICorDebugBreakpoint>::from_raw(bp_raw)?;
    check((bp.vtbl().Activate)(bp.as_raw(), 1), "ICorDebugBreakpoint::Activate")?;

    *cb.session.breakpoint.lock().unwrap() = Some(bp);
    cb.session.breakpoint_set.store(true, Ordering::Relaxed);

    println!("breakpoint armed at Debuggee.Program.Probe");
    println!();
    println!("  hit      ms      values   objects    fields  elements   strings  failures");
    println!("  ---  ------  ----------  --------  --------  --------  --------  --------");
    Ok(())
}

unsafe fn on_breakpoint(cb: &Callback, thread: *mut c_void) -> crate::com::Result<()> {
    let thread = ComPtr::<ICorDebugThread>::clone_from_raw(thread)?;

    let mut frame_raw = std::ptr::null_mut();
    check(
        (thread.vtbl().GetActiveFrame)(thread.as_raw(), &mut frame_raw),
        "ICorDebugThread::GetActiveFrame",
    )?;
    let frame = ComPtr::<ICorDebugILFrame>::from_raw(frame_raw)?;
    let il = frame.cast::<ICorDebugILFrame>()?;

    let mut enum_raw = std::ptr::null_mut();
    check(
        (il.vtbl().EnumerateArguments)(il.as_raw(), &mut enum_raw),
        "ICorDebugILFrame::EnumerateArguments",
    )?;
    let args = ComPtr::<ICorDebugValueEnum>::from_raw(enum_raw)?;

    let mut first_raw = std::ptr::null_mut();
    let mut fetched = 0u32;
    check(
        (args.vtbl().Next)(args.as_raw(), 1, &mut first_raw, &mut fetched),
        "ICorDebugValueEnum::Next",
    )?;
    if fetched == 0 {
        eprintln!("no arguments on frame");
        return Ok(());
    }
    let root = ComPtr::<ICorDebugValue>::from_raw(first_raw)?;

    // Only the walk is timed — matching the C# arm, which starts its stopwatch after the
    // frame and argument have been fetched.
    let mut walker = Walker::new(cb.session.max_depth);
    let started = Instant::now();
    let result = walker.walk(&root);
    let ms = started.elapsed().as_secs_f64() * 1000.0;

    let mut samples = cb.session.samples.lock().unwrap();
    let hit = samples.len();
    let tag = if hit < cb.session.warmup_hits { 'w' } else { ' ' };
    println!(
        "  {hit:3}{tag} {ms:6.1}  {:10}  {:8}  {:8}  {:8}  {:8}  {:8}",
        result.values, result.objects, result.fields, result.elements, result.strings,
        result.failures
    );
    samples.push(Sample { ms, result });
    Ok(())
}

// ------------------------------------------------------------------ the vtables themselves

// `static` rather than `const` so all four interface views share one address, which is what
// makes COM identity comparisons on the vtable meaningful.
static VTBL1: ManagedCallbackVtbl = ManagedCallbackVtbl {
    base: IUnknownVtbl { query_interface: qi1, add_ref: addref1, release: release1 },
    slots: [
        cb_breakpoint as *const c_void,
        cb_step_complete as *const c_void,
        cb_break as *const c_void,
        cb_exception as *const c_void,
        cb_eval_complete as *const c_void,
        cb_eval_exception as *const c_void,
        cb_create_process as *const c_void,
        cb_exit_process as *const c_void,
        cb_create_thread as *const c_void,
        cb_exit_thread as *const c_void,
        cb_load_module as *const c_void,
        cb_unload_module as *const c_void,
        cb_load_class as *const c_void,
        cb_unload_class as *const c_void,
        cb_debugger_error as *const c_void,
        cb_log_message as *const c_void,
        cb_log_switch as *const c_void,
        cb_create_appdomain as *const c_void,
        cb_exit_appdomain as *const c_void,
        cb_load_assembly as *const c_void,
        cb_unload_assembly as *const c_void,
        cb_control_c_trap as *const c_void,
        cb_name_change as *const c_void,
        cb_update_module_symbols as *const c_void,
        cb_edit_and_continue_remap as *const c_void,
        cb_breakpoint_set_error as *const c_void,
    ],
};

static VTBL2: ManagedCallback2Vtbl = ManagedCallback2Vtbl {
    base: IUnknownVtbl { query_interface: qi2, add_ref: addref2, release: release2 },
    slots: [
        cb2_function_remap_opportunity as *const c_void,
        cb2_create_connection as *const c_void,
        cb2_change_connection as *const c_void,
        cb2_destroy_connection as *const c_void,
        cb2_exception as *const c_void,
        cb2_exception_unwind as *const c_void,
        cb2_function_remap_complete as *const c_void,
        cb2_mda_notification as *const c_void,
    ],
};

static VTBL3: ManagedCallback3Vtbl = ManagedCallback3Vtbl {
    base: IUnknownVtbl { query_interface: qi3, add_ref: addref3, release: release3 },
    slots: [cb3_custom_notification as *const c_void],
};

static VTBL4: ManagedCallback4Vtbl = ManagedCallback4Vtbl {
    base: IUnknownVtbl { query_interface: qi4, add_ref: addref4, release: release4 },
    slots: [
        cb4_before_gc as *const c_void,
        cb4_after_gc as *const c_void,
        cb4_data_breakpoint as *const c_void,
    ],
};

// The vtables are immutable function-pointer tables shared with mscordbi's threads.
unsafe impl Sync for ManagedCallbackVtbl {}
unsafe impl Sync for ManagedCallback2Vtbl {}
unsafe impl Sync for ManagedCallback3Vtbl {}
unsafe impl Sync for ManagedCallback4Vtbl {}
