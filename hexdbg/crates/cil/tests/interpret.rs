//! The interpreter against the arena: opcode semantics with no debuggee, no runtime and
//! no process, which is what the `Memory` trait is for.
//!
//! Each test assembles a small body by hand. That is deliberate — a body harvested from a
//! real assembly would test the decoder and the interpreter at once, and when it failed it
//! would not say which. The real-assembly check is the other half of §4: the same getter
//! run by the interpreter and by a func-eval, on the same stop, must agree.

use cil::memory::{Body, FieldId, MethodId, Resolved, Token, TypeId};
use cil::{Arena, Budget, ExecError, Interpreter, Value};

fn body(il: Vec<u8>, locals: usize) -> Body {
    Body {
        il,
        max_stack: 8,
        locals: vec![TypeId(0); locals],
        init_locals: true,
        exception_regions: Vec::new(),
        arguments: Vec::new(),
    }
}

fn run(arena: &mut Arena, body_: Body, args: Vec<Value>) -> Result<Option<Value>, String> {
    let method = MethodId(1);
    arena.define(method, body_);
    let mut interp = Interpreter::new(Budget::default());
    interp
        .run(arena, method, Default::default(), args)
        .map_err(|e: ExecError<_>| e.to_string())
}

#[test]
fn ldc_and_add_are_int32_arithmetic() {
    // ldc.i4.3; ldc.i4.4; add; ret
    let mut arena = Arena::new();
    let out = run(&mut arena, body(vec![0x19, 0x1A, 0x58, 0x2A], 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(7)));
}

#[test]
fn int32_arithmetic_wraps_rather_than_panicking() {
    // ldc.i4 i32::MAX; ldc.i4.1; add; ret
    let mut il = vec![0x20];
    il.extend_from_slice(&i32::MAX.to_le_bytes());
    il.extend_from_slice(&[0x17, 0x58, 0x2A]);
    let mut arena = Arena::new();
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(i32::MIN)));
}

#[test]
fn division_by_zero_is_a_refusal_with_a_sentence() {
    // ldc.i4.1; ldc.i4.0; div; ret
    let mut arena = Arena::new();
    let err = run(&mut arena, body(vec![0x17, 0x16, 0x5B, 0x2A], 0), vec![]).unwrap_err();
    assert_eq!(err, "division by zero");
}

#[test]
fn the_clr_stack_types_do_not_mix_silently() {
    // ldc.i4.1; ldc.r8 1.0; add; ret  -- int32 and F are different stack types
    let mut il = vec![0x17, 0x23];
    il.extend_from_slice(&1.0f64.to_bits().to_le_bytes());
    il.extend_from_slice(&[0x58, 0x2A]);
    let mut arena = Arena::new();
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("do not mix"), "{err}");
}

#[test]
fn locals_round_trip() {
    // ldc.i4.5; stloc.0; ldloc.0; ldloc.0; mul; ret
    let mut arena = Arena::new();
    let out = run(&mut arena, body(vec![0x1B, 0x0A, 0x06, 0x06, 0x5A, 0x2A], 1), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(25)));
}

#[test]
fn an_argument_is_readable_and_this_is_argument_zero() {
    // ldarg.0; ldarg.1; add; ret
    let mut arena = Arena::new();
    let out = run(
        &mut arena,
        body(vec![0x02, 0x03, 0x58, 0x2A], 0),
        vec![Value::I32(40), Value::I32(2)],
    )
    .unwrap();
    assert_eq!(out, Some(Value::I32(42)));
}

#[test]
fn a_field_is_read_through_memory_and_never_by_the_interpreter() {
    // ldarg.0; ldfld 0x04000001; ret  -- the shape of every auto-property getter
    let mut arena = Arena::new();
    let field = FieldId(7);
    arena.map_token(Token(0x0400_0001), Resolved::Field(field));
    let obj = arena.object(&[(field, Value::I32(1234))]);

    let mut il = vec![0x02, 0x7B];
    il.extend_from_slice(&0x0400_0001u32.to_le_bytes());
    il.push(0x2A);

    let out = run(&mut arena, body(il, 0), vec![Value::Obj(obj)]).unwrap();
    assert_eq!(out, Some(Value::I32(1234)));
    assert!(arena.call_outs.is_empty(), "reading a field must not need a func-eval");
}

#[test]
fn a_field_of_null_is_refused_with_the_reason_not_a_crash() {
    let mut arena = Arena::new();
    arena.map_token(Token(0x0400_0001), Resolved::Field(FieldId(7)));
    let mut il = vec![0x02, 0x7B];
    il.extend_from_slice(&0x0400_0001u32.to_le_bytes());
    il.push(0x2A);
    let err = run(&mut arena, body(il, 0), vec![Value::Obj(cil::Ref::NULL)]).unwrap_err();
    assert!(err.contains("null reference"), "{err}");
}

#[test]
fn array_length_and_indexing_go_through_memory() {
    // ldarg.0; ldlen; ret
    let mut arena = Arena::new();
    let array = arena.array(vec![Value::I32(10), Value::I32(20), Value::I32(30)]);
    let out = run(&mut arena, body(vec![0x02, 0x8E, 0x2A], 0), vec![Value::Obj(array)]).unwrap();
    assert_eq!(out, Some(Value::NativeInt(3)));

    // ldarg.0; ldc.i4.1; ldelem.i4; ret
    let mut arena = Arena::new();
    let array = arena.array(vec![Value::I32(10), Value::I32(20), Value::I32(30)]);
    let out = run(&mut arena, body(vec![0x02, 0x17, 0x94, 0x2A], 0), vec![Value::Obj(array)]).unwrap();
    assert_eq!(out, Some(Value::I32(20)));
}

#[test]
fn a_branch_runs_a_loop_to_completion() {
    // sum 1..=5:
    //   ldc.i4.0; stloc.0            sum
    //   ldc.i4.1; stloc.1            i
    // loop:
    //   ldloc.0; ldloc.1; add; stloc.0
    //   ldloc.1; ldc.i4.1; add; stloc.1
    //   ldloc.1; ldc.i4.5; ble.s loop
    //   ldloc.0; ret
    let il = vec![
        0x16, 0x0A, // ldc.i4.0; stloc.0
        0x17, 0x0B, // ldc.i4.1; stloc.1
        // loop starts at offset 4
        0x06, 0x07, 0x58, 0x0A, // ldloc.0; ldloc.1; add; stloc.0
        0x07, 0x17, 0x58, 0x0B, // ldloc.1; ldc.i4.1; add; stloc.1
        0x07, 0x1B, 0x31, 0xF4, // ldloc.1; ldc.i4.5; ble.s -12  (16 - 12 = 4)
        0x06, 0x2A, // ldloc.0; ret
    ];
    let mut arena = Arena::new();
    let out = run(&mut arena, body(il, 2), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(15)));
}

#[test]
fn comparisons_push_one_or_zero() {
    // ldc.i4.3; ldc.i4.4; clt; ret
    let mut arena = Arena::new();
    let out = run(&mut arena, body(vec![0x19, 0x1A, 0xFE, 0x04, 0x2A], 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(1)));

    // ldc.i4.4; ldc.i4.3; clt; ret
    let mut arena = Arena::new();
    let out = run(&mut arena, body(vec![0x1A, 0x19, 0xFE, 0x04, 0x2A], 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(0)));
}

#[test]
fn cgt_un_on_references_is_the_clrs_inequality() {
    // `ldarg.0; ldnull; cgt.un; ret` -- which is what C# emits for `x != null` on a
    // reference type, and what four of System.Exception's getters open with. ECMA-335
    // III.4.3 defines the unsigned form for object references for exactly this reason.
    let il = vec![0x02, 0x14, 0xFE, 0x03, 0x2A];
    let mut arena = Arena::new();
    let obj = arena.object(&[]);
    let out = run(&mut arena, body(il.clone(), 0), vec![Value::Obj(obj)]).unwrap();
    assert_eq!(out, Some(Value::I32(1)), "a live reference is != null");

    let mut arena = Arena::new();
    let out = run(&mut arena, body(il, 0), vec![Value::Obj(cil::Ref::NULL)]).unwrap();
    assert_eq!(out, Some(Value::I32(0)), "null is not != null");
}

#[test]
fn ordering_two_references_is_still_refused() {
    // `clt` signed on references: the CLR does not define an ordering, and answering one
    // would be inventing a fact about where the GC happened to put two objects.
    let il = vec![0x02, 0x14, 0xFE, 0x04, 0x2A];
    let mut arena = Arena::new();
    let obj = arena.object(&[]);
    let err = run(&mut arena, body(il, 0), vec![Value::Obj(obj)]).unwrap_err();
    assert!(err.contains("compared for equality"), "{err}");
}

#[test]
fn unsigned_comparison_is_a_different_answer_from_signed() {
    // ldc.i4.m1; ldc.i4.1; clt     -1 < 1 signed is true
    let mut arena = Arena::new();
    let out = run(&mut arena, body(vec![0x15, 0x17, 0xFE, 0x04, 0x2A], 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(1)));

    // ldc.i4.m1; ldc.i4.1; clt.un  0xFFFFFFFF < 1 unsigned is false
    let mut arena = Arena::new();
    let out = run(&mut arena, body(vec![0x15, 0x17, 0xFE, 0x05, 0x2A], 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(0)));
}

#[test]
fn conv_r4_rounds_to_float_precision_on_the_stack() {
    // This is the recorded `double d = 310.1f` behaviour, from the other side: the CLR
    // narrows through float and the value that survives is the float's.
    let mut il = vec![0x23];
    il.extend_from_slice(&310.1f64.to_bits().to_le_bytes());
    il.extend_from_slice(&[0x6B, 0x2A]); // conv.r4; ret
    let mut arena = Arena::new();
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::F(310.1f32 as f64)));
    assert_ne!(out, Some(Value::F(310.1f64)));
}

#[test]
fn the_interpreter_will_not_allocate_in_the_debuggee() {
    // newobj 0x0A000001
    let mut il = vec![0x73];
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.push(0x2A);
    let mut arena = Arena::new();
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("does not allocate"), "{err}");
    assert!(arena.call_outs.is_empty());
}

#[test]
fn an_unimplemented_opcode_names_itself_rather_than_answering_wrongly() {
    // cpobj, which nothing has implemented. (This test used `newarr` until M3b, when
    // `newarr` became a refusal in its own words -- an allocation -- rather than an
    // unimplemented opcode; the example moved, the rule did not.)
    let mut il = vec![0x70];
    il.extend_from_slice(&0x0100_0001u32.to_le_bytes());
    il.push(0x2A);
    let mut arena = Arena::new();
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    // The *mnemonic*, not a Rust `Debug` of the decoded instruction. This reaches a user's
    // watch window through the property getter that could not be run, and `cpobj` is a
    // thing a reader can look up where `Unsupported { byte: 112, .. }` is not.
    assert!(err.contains("cpobj"), "{err}");
    assert!(err.contains("does not implement"), "{err}");
}

#[test]
fn an_array_allocation_is_refused_as_an_allocation_not_as_unfinished_work() {
    // `newarr`: `new char[] { ' ', '.' }` in an extension method's body. The rule is the
    // one `newobj` states, and the sentence has to say so, or a reader takes it for an
    // opcode nobody got round to.
    let mut il = vec![0x8D];
    il.extend_from_slice(&0x0100_0001u32.to_le_bytes());
    il.push(0x2A);
    let mut arena = Arena::new();
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("does not allocate"), "{err}");
    assert!(!err.contains("does not implement"), "{err}");
    assert!(arena.call_outs.is_empty());
}

#[test]
fn an_opcode_that_decodes_but_is_not_interpreted_names_itself_too() {
    // `box`: it decodes (the token is read) and the loop has no arm for it. The opcode
    // this test used to use was `ldstr`, which is the one that actually leaked -- the
    // first refusal a user saw for `Shapes.Person.Full` read `LdStr(Token(1879048261)) at
    // IL_0006` -- and M3 gave `ldstr` an arm, so the example moved rather than the rule.
    let mut il = vec![0x8C];
    il.extend_from_slice(&0x0100_0001u32.to_le_bytes());
    il.push(0x2A);
    let mut arena = Arena::new();
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("box"), "{err}");
    assert!(!err.contains("Box("), "the Rust Debug form must not reach a user: {err}");
}

/// `ldstr` pushes the *characters*, never a reference.
///
/// Interning a `System.String` in the debuggee is an allocation, so `Resolved::String`
/// hands the text over already read and `Value::Str` holds it. This is what M2b's
/// `String.Concat` boundary was waiting on: a string the interpreter can carry without the
/// debuggee having one.
#[test]
fn ldstr_pushes_characters_rather_than_allocating() {
    let mut il = vec![0x72];
    il.extend_from_slice(&0x7000_0005u32.to_le_bytes());
    il.push(0x2A);
    let mut arena = Arena::new();
    arena.map_token(Token(0x7000_0005), Resolved::String("hello".to_string()));
    let value = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(value, Some(Value::Str("hello".to_string())));
    // And the whole point: nothing was asked of a func-eval to produce it.
    assert!(arena.call_outs.is_empty(), "{:?}", arena.call_outs);
}

#[test]
fn a_runaway_body_hits_the_instruction_budget() {
    // br.s -2: a tight infinite loop
    let mut arena = Arena::new();
    let method = MethodId(1);
    arena.define(method, body(vec![0x2B, 0xFE], 0));
    let mut interp = Interpreter::new(Budget { instructions: 1_000, ..Budget::default() });
    let err = interp
        .run(&mut arena, method, Default::default(), vec![])
        .unwrap_err()
        .to_string();
    assert!(err.contains("ran out of instructions"), "{err}");
    assert!(interp.instructions_spent() > 1_000);
}

#[test]
fn a_body_that_runs_off_the_end_is_an_error_not_a_read_past_the_buffer() {
    // ldc.i4.1 with no ret
    let mut arena = Arena::new();
    let err = run(&mut arena, body(vec![0x17], 0), vec![]).unwrap_err();
    assert!(err.contains("past the end"), "{err}");
}

#[test]
fn a_static_read_goes_through_memory_and_runs_no_class_constructor() {
    // ldsfld 0x04000009; ret
    let mut arena = Arena::new();
    let field = FieldId(9);
    arena.map_token(Token(0x0400_0009), Resolved::Field(field));
    arena.set_static(field, Value::I32(77));
    let mut il = vec![0x7E];
    il.extend_from_slice(&0x0400_0009u32.to_le_bytes());
    il.push(0x2A);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(77)));
    assert!(arena.call_outs.is_empty(), "a static read must not become a func-eval");
}

/// `call 0x0A000001; ret`, where the callee is the body given.
fn caller_of(callee: Body, arena: &mut Arena) -> Body {
    arena.map_token(Token(0x0A00_0001), Resolved::Method(MethodId(2)));
    arena.define(MethodId(2), callee);
    let mut il = vec![0x28];
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.push(0x2A);
    body(il, 0)
}

#[test]
fn a_call_runs_the_callees_body_and_brings_its_value_back() {
    // The callee is `ldc.i4.5; ret`, which is the shape every property getter in the
    // corpus reduces to once the debug build's local round-trip is folded away.
    let mut arena = Arena::new();
    let caller = caller_of(body(vec![0x1B, 0x2A], 0), &mut arena);
    let out = run(&mut arena, caller, vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(5)));
    assert!(arena.call_outs.is_empty(), "an IL body must not become a func-eval");
}

#[test]
fn a_call_takes_its_arguments_off_the_callers_stack_in_order() {
    // callee: `ldarg.0; ldarg.1; sub; ret` -- subtraction, so the order is visible in the
    // answer. Addition would pass whichever way round they arrived.
    let mut arena = Arena::new();
    let mut callee = body(vec![0x02, 0x03, 0x59, 0x2A], 0);
    callee.arguments = vec![TypeId(0); 2];
    arena.map_token(Token(0x0A00_0001), Resolved::Method(MethodId(2)));
    arena.define(MethodId(2), callee);
    // ldc.i4.7; ldc.i4.3; call; ret
    let mut il = vec![0x1D, 0x19, 0x28];
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.push(0x2A);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(4)));
}

#[test]
fn a_void_callee_leaves_the_callers_stack_as_it_found_it() {
    // callee: `ret` with nothing on its stack. The caller pushes 9 first and returns it,
    // so a spurious push would come back as the wrong value rather than as a stack error.
    let mut arena = Arena::new();
    arena.map_token(Token(0x0A00_0001), Resolved::Method(MethodId(2)));
    arena.define(MethodId(2), body(vec![0x2A], 0));
    // ldc.i4.s 9; call; ret
    let mut il = vec![0x1F, 0x09, 0x28];
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.push(0x2A);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(9)));
}

#[test]
fn a_method_with_no_il_is_the_only_thing_that_reaches_a_func_eval() {
    // An empty body is the `Memory` implementation saying "no IL here": a native method,
    // an internal call, a P/Invoke. That, and nothing else, is what may be handed out.
    let mut arena = Arena::new();
    arena.call_out_results.push(Value::I32(42));
    let caller = caller_of(body(Vec::new(), 0), &mut arena);
    let out = run(&mut arena, caller, vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(42)));
    assert_eq!(arena.call_outs.len(), 1, "exactly the native call, and nothing else");
    assert_eq!(arena.call_outs[0].0, MethodId(2));
}

#[test]
fn recursion_runs_out_of_frames_rather_than_out_of_the_hosts_stack() {
    // `call self; ret`: unbounded recursion. The budget has to stop it *before* the
    // recursive call, because a nested call is a recursive `run_frame` and the failure
    // this bounds would otherwise be a stack overflow of the debugger's own process --
    // which aborts rather than returning a message a user can read.
    // ldarg.0; ldc.i4.1; add; call 0x0A000001; ret -- genuine recursion, one deeper each
    // time. The argument has to *change*, or the placeholder rule below catches it first.
    let mut arena = Arena::new();
    let mut il = vec![0x02, 0x17, 0x58, 0x28];
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.push(0x2A);
    arena.map_token(Token(0x0A00_0001), Resolved::Method(MethodId(2)));
    let mut callee = body(il.clone(), 0);
    callee.arguments = vec![TypeId(0)];
    arena.define(MethodId(2), callee);
    let mut entry = body(il, 0);
    entry.arguments = vec![TypeId(0)];
    let err = run(&mut arena, entry, vec![Value::I32(0)]).unwrap_err();
    assert!(err.contains("call frames"), "{err}");
}

/// A method whose body calls itself with the arguments it was given is a *placeholder*,
/// not a program.
///
/// CoreLib writes some JIT intrinsics this way -- `RuntimeHelpers.GetMethodTable(object)`
/// is `return GetMethodTable(obj);`, with a comment saying the runtime replaces it -- and
/// `Object.GetType()` reaches it, so `x.ToString()` on a type that does not override it
/// used to recurse until the frame budget stopped it and reported only that it had. The IL
/// `ICorDebugFunction::GetILCode` hands back is not the IL that runs.
/// A refusal never spells a value's kind with Rust's name for it.
///
/// M2a recorded this defect from the other end: a `Debug` of a decoded instruction reached
/// a user's watch window, and `Instr::mnemonic` exists because of it. `Value::Str` put a
/// second one in reach — "reading a field of a Str on the stack" — so the same guard is
/// written here as an assertion that the `Debug` form is *absent*, because the next leak
/// will be a different variant.
#[test]
fn a_refusal_describes_a_value_rather_than_naming_our_enum() {
    // ldstr; ldfld 0x0A000001; ret -- a field read of a string we built, which has none.
    let mut arena = Arena::new();
    let mut il = vec![0x72];
    il.extend_from_slice(&0x7000_0005u32.to_le_bytes());
    il.push(0x7B);
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.push(0x2A);
    arena.map_token(Token(0x7000_0005), Resolved::String("hello".to_string()));
    arena.map_token(Token(0x0A00_0001), Resolved::Field(FieldId(1)));
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("a string this evaluation built"), "{err}");
    assert!(!err.contains("Str"), "the Rust name of the variant must not reach a user: {err}");
}

#[test]
fn a_body_that_calls_itself_unchanged_is_named_rather_than_run_until_a_budget_stops_it() {
    // ldarg.0; call 0x0A000001; ret, with the token mapped to this same method.
    let mut arena = Arena::new();
    let mut il = vec![0x02, 0x28];
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.push(0x2A);
    arena.map_token(Token(0x0A00_0001), Resolved::Method(MethodId(1)));
    let mut entry = body(il, 0);
    entry.arguments = vec![TypeId(0)];
    let err = run(&mut arena, entry, vec![Value::Obj(cil::Ref(7))]).unwrap_err();
    assert!(err.contains("placeholder"), "{err}");
    // The method is *named*, because the one this fires on in the wild is not the method
    // the user typed: `error.GetType()` fails inside `RuntimeHelpers.GetMethodTable`, and
    // "this method" would leave the reader believing it was `GetType`.
    assert!(err.contains("method 0x"), "the refusal must name the method: {err}");
    // And it says so *before* a budget runs out, which is the whole point: "ran out of
    // call frames" names nothing a reader can act on.
    assert!(!err.contains("call frames"), "{err}");
}

#[test]
fn callvirt_on_a_null_receiver_is_a_null_reference_not_a_walk_into_the_getter() {
    // ldnull; callvirt 0x0A000001; ret. C# emits `callvirt` for every instance call, which
    // is why `x.P` on a null `x` is a NullReferenceException before the getter is entered.
    let mut arena = Arena::new();
    let mut callee = body(vec![0x02, 0x2A], 0);
    callee.arguments = vec![TypeId(0)];
    arena.map_token(Token(0x0A00_0001), Resolved::Method(MethodId(2)));
    arena.define(MethodId(2), callee);
    let mut il = vec![0x14, 0x6F];
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.push(0x2A);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("null reference"), "{err}");
}
