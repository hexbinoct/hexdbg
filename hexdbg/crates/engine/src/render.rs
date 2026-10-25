//! Rendering that runs program code: func-eval's second slice, step 4 (`EVALUATOR.md`
//! section 8 question 10). A value's presentation may need code -- a `ToString()` override,
//! a `[DebuggerDisplay]` member with a body (`display.rs`), a `[DebuggerTypeProxy]` -- and a
//! `variables` listing, where these run, is never a request.
//!
//! **The call-free rendering stays the primary path.** The code is *interpreted* first,
//! exactly as a property row's getter is: nothing runs in the program, and most of it
//! answers that way. A call is made only where the interpretation refuses, by escalation
//! (step 3) -- the nearest enclosing call whose receiver and arguments are the program's
//! own -- and only under the setting:
//!
//! * `never`: none of this; the output is the engine's before step 4, byte for byte
//!   (`funceval::rendering` is false).
//! * `onRequest`: a value whose presentation needs a call is offered by name as a lazy row
//!   (`values::variable`), and its expansion is the request that makes it; a proxy that
//!   needs its construction made is a lazy `Proxy View` row beside the raw members.
//! * `always`: made, in the listing's own replay, one call a round, within the request's
//!   budget; past the budget every row still waiting is offered by name, as under
//!   `onRequest`, rather than shown with whatever wall it stopped on.
//!
//! A call the interpreter has proved writes to the program follows the same rule (decided
//! by the user 2026-10-20): made under `always`, offered by name under `onRequest` -- the
//! offer saying the call writes -- and never under `never`, where none of this runs.

use icordebug::*;

use crate::eval::getter::{self, Got};
use crate::funceval::{self, Answer, CallArg, EngineCall};
use crate::module::Modules;
use crate::types;
use crate::values;
use crate::{Error, Result};

/// A value's `ToString()` override, as the value column shows it: `{text}`, in braces as
/// Visual Studio shows one -- a summary the debugger computed, told apart from a string
/// (quoted) and from a `[DebuggerDisplay]` (as written). `None` keeps the default
/// rendering: no override (`getter::to_string_override` has the rule), `never`, or an
/// interpretation that refused for a reason of this evaluator's -- which, where a call
/// would answer, has recorded or named that call for the session (`values::variable`
/// offers it, or the replay makes it). A `ToString` that throws is no presentation either.
/// A call that writes is made or offered like any other (decided 2026-10-20).
pub(crate) fn to_string_text(
    value: &ComPtr<ICorDebugValue>,
    ty: &ComPtr<ICorDebugType>,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
) -> Option<String> {
    if !funceval::rendering() {
        return None;
    }
    to_string_on(getter::This::Live(value), ty, modules, frame)
}

/// The same for a struct copy the evaluation holds (`values::StructCopy`, 2026-10-24): its
/// `ToString()` override interpreted against the copy, under the same rules -- a call it needs
/// recorded for the replay, which makes it with the copy boxed as its receiver (step 5's box),
/// or the row offered by name; nothing under `never`. The copy itself is never made in the
/// program to be shown (the user's decision of 2026-10-24).
pub(crate) fn copy_to_string_text(copy: &values::StructCopy, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> Option<String> {
    if !funceval::rendering() {
        return None;
    }
    let held = copy.held.as_ref().ok()?;
    to_string_on(getter::This::Copy(held), &copy.ty, modules, frame)
}

fn to_string_on(this: getter::This<'_>, ty: &ComPtr<ICorDebugType>, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> Option<String> {
    let (module_idx, token, inst) = getter::to_string_override(ty, modules)?;
    let read = funceval::rendering_code(|| getter::interpret_on(module_idx, token, &inst, this, modules, frame, "", "ToString override"));
    match read {
        Ok(Got::Live(text)) => values::string_text(&text).ok().flatten().map(|t| format!("{{{t}}}")),
        Ok(Got::Computed { text: Some(t), .. }) => Some(format!("{{{t}}}")),
        Ok(Got::Computed { .. }) => None,
        Err(_) => None,
    }
}

// ------------------------------------------------------------------ type proxies

const PROXY_ATTRIBUTE: &str = "System.Diagnostics.DebuggerTypeProxyAttribute";

/// The name of the row a proxy is offered or explained under, beside the raw members.
pub(crate) const PROXY_ROW: &str = "Proxy View";

/// A `[DebuggerTypeProxy]` that applies to a value: its constructor, ready to be made with
/// the value as its one argument.
pub(crate) struct ProxySpec {
    key: (usize, u32),
    name: String,
    function: ComPtr<ICorDebugFunction>,
    type_args: Vec<ComPtr<ICorDebugType>>,
}

/// The proxy a value is presented through, under a mode that presents one: the attribute
/// on the value's type or the nearest base that declares it (`Inherited = true`), its type
/// resolved by name in the declaring module and then in every loaded one, and a public
/// constructor taking one argument. A generic proxy takes the declaring level's type
/// arguments (`ICollectionDebugView<T>` on `List<T>`).
///
/// **A struct too, since step 5.** A struct the program holds in place -- a local, a field --
/// has no address a strong handle could hold, so step 4 constructed no struct's proxy; it is
/// now passed to the constructor as the live value, at its home (`CallArg::InPlace`), in the
/// round that recorded the construction, which copies it into the by-value parameter as the
/// program's own `new Proxy(value)` would.
pub(crate) fn proxy_for(peeled: &values::Peeled, modules: &Modules) -> Option<ProxySpec> {
    if funceval::mode() == crate::settings::FuncEvalMode::Never || peeled.is_null {
        return None;
    }
    let mut et = 0u32;
    com_call!(peeled.ty, GetType, &mut et).ok()?;
    if !matches!(et, ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE) {
        return None;
    }
    for (t, _, module_idx, td) in values::hierarchy(&peeled.ty, modules).ok()? {
        let module = modules.get(module_idx)?;
        let Some(blob) = module.metadata.custom_attribute(td, PROXY_ATTRIBUTE) else { continue };
        let named = proxy_type_name(&blob)?;
        let (proxy_idx, proxy_td) = resolve_type(&named, module_idx, modules)?;
        let proxy_module = modules.get(proxy_idx)?;
        let arity = proxy_module.metadata.generic_param_names(proxy_td).unwrap_or_default().len();
        let inst = types::type_parameters(&t).ok()?;
        let type_args = if arity == 0 {
            Vec::new()
        } else if arity == inst.len() {
            inst
        } else {
            return None;
        };
        const MD_STATIC: u32 = 0x0010;
        let ctor = proxy_module.metadata.enum_methods(proxy_td).ok()?.into_iter().find(|md| {
            proxy_module.metadata.method_props(*md).is_ok_and(|p| p.name == ".ctor" && p.attrs & MD_STATIC == 0 && types::method_arg_count(&p.signature) == Some(2))
        })?;
        let function = proxy_module.function(ctor).ok()?;
        let name = format!("{}..ctor", proxy_module.metadata.type_def_full_name(proxy_td).ok()?);
        return Some(ProxySpec { key: (proxy_idx, ctor), name, function, type_args });
    }
    None
}

/// Whether a value's type carries a `[DebuggerTypeProxy]` this setting presents: the cheap
/// question `describe` asks of every object (the attribute only; [`proxy_for`] resolves it).
pub(crate) fn has_proxy(peeled: &values::Peeled, modules: &Modules) -> bool {
    if funceval::mode() == crate::settings::FuncEvalMode::Never || peeled.is_null {
        return false;
    }
    let mut et = 0u32;
    if com_call!(peeled.ty, GetType, &mut et).is_err() || !matches!(et, ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE) {
        return false;
    }
    values::hierarchy(&peeled.ty, modules)
        .map(|chain| chain.iter().any(|(_, _, module_idx, td)| modules.get(*module_idx).is_some_and(|m| m.metadata.custom_attribute(*td, PROXY_ATTRIBUTE).is_some())))
        .unwrap_or(false)
}

/// What constructing a value's proxy came to, in this run of the request.
pub(crate) enum Proxy {
    /// Made, now or in an earlier round: the proxy object, held by the request's memo.
    Made(ComPtr<ICorDebugValue>),
    /// Not made yet: recorded for the session to make (`always`, or the user's expansion),
    /// or only named (`onRequest` implicitly, or another call of this round waits). The
    /// name is the constructor's.
    Wanted(String),
    /// It cannot be made, or did not answer: the sentence says why.
    Failed(String),
    /// No replay is open for this read: nothing can be made, and nothing is offered.
    Closed,
}

/// Construct the proxy for `value` in the program (`ICorDebugEval2::NewParameterizedObject`),
/// through the request's replay like any other call: an earlier round's construction is
/// answered from the memo.
pub(crate) fn make_proxy(spec: &ProxySpec, value: &ComPtr<ICorDebugValue>) -> Proxy {
    let made = funceval::rendering_code(|| {
        funceval::engine_call(spec.key, 1, &spec.name, || {
            let arg = match crate::eval::memory::in_place_struct(value) {
                Some((address, bytes)) => CallArg::InPlace { value: value.clone(), address, bytes },
                None => CallArg::Object(crate::eval::memory::strong_handle(value, HANDLE_STRONG).map_err(|e| format!("the proxy '{}' could not be given the value: {e}", spec.name))?),
            };
            Ok(funceval::Call {
                key: spec.key,
                name: spec.name.clone(),
                function: spec.function.clone(),
                type_args: spec.type_args.clone(),
                args: vec![arg],
                pins: Vec::new(),
                escalation: None,
                new_object: true,
            })
        })
    });
    match made {
        EngineCall::Closed => Proxy::Closed,
        EngineCall::Wanted => Proxy::Wanted(spec.name.clone()),
        EngineCall::Mismatch(why) => Proxy::Failed(why),
        EngineCall::Made(Answer::Object(handle)) => match handle.cast::<ICorDebugValue>() {
            Ok(v) => Proxy::Made(v),
            Err(e) => Proxy::Failed(e.to_string()),
        },
        EngineCall::Made(Answer::Threw { type_name, .. }) => Proxy::Failed(format!("the proxy's constructor '{}' threw {type_name}", spec.name)),
        EngineCall::Made(Answer::Failed(why)) => Proxy::Failed(why),
        EngineCall::Made(_) => Proxy::Failed(format!("the proxy's constructor '{}' answered no object", spec.name)),
    }
}

/// The proxy of a value, for a path that runs through it (`Source::Proxy`): made, or the
/// refusal a read along the path answers with.
pub(crate) fn proxy_value(value: &ComPtr<ICorDebugValue>, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    let peeled = values::peel(value)?;
    let Some(spec) = proxy_for(&peeled, modules) else {
        return Err(Error::Message("the value has no [DebuggerTypeProxy] that this setting presents".into()));
    };
    match make_proxy(&spec, value) {
        Proxy::Made(v) => Ok(v),
        Proxy::Wanted(name) => Err(Error::Unsupported(format!("the proxy is made by a call to '{name}' in the program, which has not been run"))),
        Proxy::Failed(why) => Err(Error::Message(why)),
        Proxy::Closed => Err(Error::Unsupported("the proxy is made by a call in the program, and no call can be made for this read".into())),
    }
}

/// The type a `DebuggerTypeProxyAttribute` blob names. Both constructors (`Type` and
/// `string`) serialise their argument as a SerString (II.23.3): the type's name, assembly
/// qualified when it is in another assembly.
fn proxy_type_name(blob: &[u8]) -> Option<String> {
    if blob.get(..2)? != [0x01, 0x00] || *blob.get(2)? == 0xFF {
        return None;
    }
    let mut pos = 2usize;
    let len = types::compressed_at(blob, &mut pos)? as usize;
    let text = String::from_utf8_lossy(blob.get(pos..pos + len)?).into_owned();
    // `Ns.Outer+Proxy, Assembly, Version=...`: the type is what precedes the first comma
    // outside brackets (an open generic carries none).
    let mut depth = 0i32;
    let end = text
        .char_indices()
        .find(|(_, c)| {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
            *c == ',' && depth == 0
        })
        .map_or(text.len(), |(i, _)| i);
    Some(text[..end].trim().to_string())
}

/// A type by its reflection name (`Ns.Outer+Nested`), in the module that named it first and
/// then in every loaded module.
fn resolve_type(name: &str, first: usize, modules: &Modules) -> Option<(usize, u32)> {
    let find = |module: &crate::module::Module| -> Option<u32> {
        let mut parts = name.split('+');
        let mut td = module.metadata.find_type_def(parts.next()?, 0)?;
        for nested in parts {
            td = module.metadata.find_type_def(nested, td)?;
        }
        Some(td)
    };
    if let Some(td) = modules.get(first).and_then(&find) {
        return Some((first, td));
    }
    modules.iter().find_map(|(i, m)| find(m).map(|td| (i, td)))
}

// ------------------------------------------------------------- an exception's message

/// An exception's message for `exceptionInfo` and the stop's description: its `Message`
/// property, interpreted -- a type may override it (`ArgumentException` appends the
/// parameter), and a null `_message` is the getter's own default ("Exception of type 'X'
/// was thrown.") -- with the call escalation needs made where the session's setting makes
/// one. Where the property cannot be read, the stored `_message`, which is what was shown
/// before step 4 and what netcoredbg shows.
/// An exception's `StackTrace` property, read as `exception_message` reads `Message`, for
/// `exceptionInfo`'s `details.stackTrace` (Visual Studio Code's exception widget shows it).
/// The getter builds the text with a `System.Diagnostics.StackTrace`, whose frames come from
/// the runtime, so it is a call: made under `always`, absent under `onRequest` and `never`.
/// The stop's frames are not put in its place (they are not the exception's once it has been
/// caught and rethrown); the exception's own, as the runtime records them, are
/// ([`exception_call_stack`], 2026-10-25).
pub(crate) fn exception_stack_trace(exception: &ComPtr<ICorDebugValue>, modules: &Modules) -> Option<String> {
    if funceval::mode() == crate::settings::FuncEvalMode::Never {
        return None;
    }
    match funceval::rendering_code(|| getter::display_member(exception, "StackTrace", false, modules, None)) {
        Some(Ok(Got::Live(text))) => values::string_text(&text).ok().flatten(),
        Some(Ok(Got::Computed { text: Some(t), .. })) => Some(t),
        _ => None,
    }
    .filter(|t| !t.is_empty())
}

/// Where an exception was thrown, from the runtime's own record of it rather than from a
/// call: `ICorDebugExceptionObjectValue::EnumerateExceptionCallStack`, which reads the
/// exception's captured frames (the `_stackTrace` its throws filled in, every segment an
/// `await` or `ExceptionDispatchInfo` carried) through the DAC, nothing run in the program.
/// So under `onRequest` and `never` too, where the `StackTrace` getter is a call this
/// setting does not make -- and those are the stops where it matters most: an exception
/// that faulted a task and was rethrown by an awaiter stops at `ExceptionDispatchInfo.Throw`
/// with no user frame on the stack at all (every unhandled exception out of `async Main`).
///
/// One line per frame, `   at Ns.Type.Method(params) in path:line N` where the module has
/// symbols, as the property's own text reads; a state machine's `MoveNext` named for the
/// method the user wrote, as the property names it; `[StackTraceHidden]` frames left out, as
/// the property leaves them; and the property's separator after the last frame of a segment
/// that was captured elsewhere, which it leaves out after an async method's frame. It is the debugger's rendering of the same frames, not the
/// property's text: parameter types are C# keywords, and a generic method is named by its
/// parameters, the instantiation not being recorded. `None` when the runtime has no frames.
pub(crate) fn exception_call_stack(exception: &ComPtr<ICorDebugValue>, modules: &Modules) -> Option<String> {
    let peeled = values::peel(exception).ok()?;
    if peeled.is_null {
        return None;
    }
    let object = peeled.value.cast::<ICorDebugExceptionObjectValue>().ok()?;
    let frames = com_get!(object, EnumerateExceptionCallStack => ICorDebugExceptionObjectCallStackEnum).ok()?;
    let mut lines = Vec::new();
    loop {
        let mut frame = CorDebugExceptionObjectStackFrame { pModule: std::ptr::null_mut(), ip: 0, methodDef: 0, isLastForeignExceptionFrame: 0 };
        let mut fetched = 0u32;
        let hr = unsafe { (frames.vtbl().Next)(frames.as_raw(), 1, &mut frame, &mut fetched) };
        if hr < 0 || fetched == 0 {
            break;
        }
        // The enumerator keeps the module's reference; ours is taken and dropped here.
        let module = unsafe { ComPtr::<ICorDebugModule>::clone_from_raw_opt(frame.pModule) };
        let Some((line, in_async)) = module.and_then(|m| exception_frame_line(&m, frame.methodDef, frame.ip, modules)) else { continue };
        lines.push(line);
        // The property marks where a rethrow carried the trace, except after an async
        // method's frame, where every `await` would mark one.
        if frame.isLastForeignExceptionFrame != 0 && !in_async {
            lines.push("--- End of stack trace from previous location ---".to_string());
        }
        if lines.len() > 512 {
            break;
        }
    }
    while lines.last().is_some_and(|l| l.starts_with("---")) {
        lines.pop();
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// One frame of [`exception_call_stack`], and whether it is an async method's; `None` for a
/// frame the property hides.
fn exception_frame_line(raw: &ComPtr<ICorDebugModule>, method_def: u32, ip: u64, modules: &Modules) -> Option<(String, bool)> {
    const HIDDEN: &str = "System.Diagnostics.StackTraceHiddenAttribute";
    let (_, module) = modules.for_raw(raw).ok()?;
    let meta = &module.metadata;
    let props = meta.method_props(method_def).ok()?;
    if meta.custom_attribute(method_def, HIDDEN).is_some() || meta.custom_attribute(props.class, HIDDEN).is_some() {
        return None;
    }
    let pdb = module.pdb.as_ref();
    // A state machine's `MoveNext` is the method the user wrote.
    let named = pdb.and_then(|p| p.kickoff_method(method_def)).unwrap_or(method_def);
    let name = crate::frames::method_display_name(meta, named, &[]).unwrap_or_else(|_| format!("<method 0x{named:08x}>"));
    let mut line = format!("   at {name}");
    let location = pdb.and_then(|pdb| {
        // A recorded IP is a return address (of the call, or of the throw helper's call);
        // the instruction it belongs to is the one before it.
        let il = native_to_il(&module.function(method_def).ok()?, ip.checked_sub(1)?)?;
        let point = pdb.location(method_def, il)?;
        Some((pdb.documents().get(point.document)?.name.clone(), point.start_line))
    });
    if let Some((path, number)) = location {
        line.push_str(&format!(" in {path}:line {number}"));
    }
    Some((line, pdb.is_some_and(|p| p.async_info(method_def).is_some())))
}

/// The IL offset whose native code holds `address`, in the function's current native code.
fn native_to_il(function: &ComPtr<ICorDebugFunction>, address: u64) -> Option<u32> {
    let code = com_get!(function, GetNativeCode => ICorDebugCode).ok()?;
    let (mut start, mut size) = (0u64, 0u32);
    com_call!(code, GetAddress, &mut start).ok()?;
    com_call!(code, GetSize, &mut size).ok()?;
    let offset = u32::try_from(address.checked_sub(start)?).ok().filter(|&o| o < size)?;
    let mut count = 0u32;
    com_call!(code, GetILToNativeMapping, 0, &mut count, std::ptr::null_mut()).ok()?;
    let mut map = vec![COR_DEBUG_IL_TO_NATIVE_MAP { ilOffset: 0, nativeStartOffset: 0, nativeEndOffset: 0 }; count as usize];
    com_call!(code, GetILToNativeMapping, count, &mut count, map.as_mut_ptr()).ok()?;
    map.truncate(count as usize);
    // Negative IL offsets are the prolog, the epilog and unmapped code.
    map.iter().filter(|m| (m.ilOffset as i32) >= 0 && m.nativeStartOffset <= offset && offset < m.nativeEndOffset).map(|m| m.ilOffset).max()
}

pub(crate) fn exception_message(exception: &ComPtr<ICorDebugValue>, modules: &Modules) -> Option<String> {
    let stored = || values::member(exception, "_message", modules, None).ok().and_then(|m| values::string_text(&m).ok().flatten());
    if funceval::mode() == crate::settings::FuncEvalMode::Never {
        return stored();
    }
    let read = funceval::rendering_code(|| getter::display_member(exception, "Message", false, modules, None));
    match read {
        Some(Ok(Got::Live(text))) => match values::string_text(&text) {
            Ok(Some(t)) => Some(t),
            _ => stored(),
        },
        Some(Ok(Got::Computed { text: Some(t), .. })) => Some(t),
        Some(Ok(Got::Computed { .. })) => None,
        _ => stored(),
    }
}
