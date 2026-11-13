//! The interpreter against the arena: opcode semantics with no debuggee, no runtime and
//! no process, which is what the `Memory` trait is for.
//!
//! Each test assembles a small body by hand. That is deliberate — a body harvested from a
//! real assembly would test the decoder and the interpreter at once, and when it failed it
//! would not say which. The real-assembly check is the other half of §4: the same getter
//! run by the interpreter and by a func-eval, on the same stop, must agree.

use cil::memory::{Body, ExceptionRegion, FieldId, HandlerKind, MethodId, Resolved, Token, TypeId};
use cil::{Arena, Budget, ExecError, Interpreter, JitIntrinsic, Made, Value};

fn body(il: Vec<u8>, locals: usize) -> Body {
    Body {
        il,
        max_stack: 8,
        locals: vec![TypeId(0); locals],
        init_locals: true,
        exception_regions: Vec::new(),
        arguments: Vec::new(),
        placeholder: None,
        zeroes_localloc: true,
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

/// Division by zero is the *program's* exception. It was a refusal until 2026-09-17, when
/// section 8 question 4's rule was applied to every event it covers rather than to overflow
/// alone; `division_by_zero_and_min_over_minus_one_are_the_programs_exceptions` at the foot
/// of this file is the rest of that change.
#[test]
fn division_by_zero_is_the_programs_exception() {
    // ldc.i4.1; ldc.i4.0; div; ret
    let mut arena = Arena::new();
    let err = run(&mut arena, body(vec![0x17, 0x16, 0x5B, 0x2A], 0), vec![]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.DivideByZeroException");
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

/// A field of null is the program's `NullReferenceException` -- and, above all, not a
/// crash: the point of this test is the shape of the answer, and the *kind* of answer moved
/// from a refusal to a throw on 2026-09-17 (section 8 question 4).
#[test]
fn a_field_of_null_is_the_programs_exception_not_a_crash() {
    let mut arena = Arena::new();
    arena.map_token(Token(0x0400_0001), Resolved::Field(FieldId(7)));
    let mut il = vec![0x02, 0x7B];
    il.extend_from_slice(&0x0400_0001u32.to_le_bytes());
    il.push(0x2A);
    let err = run(&mut arena, body(il, 0), vec![Value::Obj(cil::Ref::NULL)]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.NullReferenceException");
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

/// ECMA-335 Table III.8: widening an `int32` to 64 bits follows the *target's* sign.
/// `conv.u8` and `conv.u` zero-extend, `conv.i8` and `conv.i` sign-extend, `conv.r.un`
/// reads the integer as unsigned. All three unsigned forms sign-extended until 2026-10-19,
/// and `Dictionary<string, _>`'s bucket arithmetic (`HashHelpers.FastMod`, below) put every
/// key whose hash has bit 31 set outside its bucket array.
#[test]
fn widening_an_int32_follows_the_targets_sign() {
    let one = |il: Vec<u8>, arg: Value| {
        let mut arena = Arena::new();
        run(&mut arena, body(il, 0), vec![arg]).unwrap()
    };
    let high = Value::I32(0x956f_05bbu32 as i32); // "two"'s non-randomized hash
    // ldarg.0; conv.u8; ret
    assert_eq!(one(vec![0x02, 0x6E, 0x2A], high.clone()), Some(Value::I64(0x956f_05bb)));
    // ldarg.0; conv.i8; ret
    assert_eq!(one(vec![0x02, 0x6A, 0x2A], high.clone()), Some(Value::I64(0x956f_05bbu32 as i32 as i64)));
    // ldarg.0; conv.u; ret
    assert_eq!(one(vec![0x02, 0xE0, 0x2A], high.clone()), Some(Value::NativeInt(0x956f_05bb)));
    // ldarg.0; conv.i; ret
    assert_eq!(one(vec![0x02, 0xD3, 0x2A], high.clone()), Some(Value::NativeInt(0x956f_05bbu32 as i32 as i64)));
    // ldarg.0; conv.r.un; ret  -- -1 read as 4294967295, and a long as a ulong
    assert_eq!(one(vec![0x02, 0x76, 0x2A], Value::I32(-1)), Some(Value::F(4_294_967_295.0)));
    assert_eq!(one(vec![0x02, 0x76, 0x2A], Value::I64(-1)), Some(Value::F(u64::MAX as f64)));
    // ldarg.0; conv.u8; ret  -- a double in [2^63, 2^64) is in range and does not saturate
    assert_eq!(one(vec![0x02, 0x6E, 0x2A], Value::F(1.5 * 2f64.powi(63))), Some(Value::I64((1.5 * 2f64.powi(63)) as u64 as i64)));

    // `HashHelpers.FastMod(uint value, uint divisor, ulong multiplier)` as Roslyn emits it:
    // ldarg.2; ldarg.0; conv.u8; mul; ldc.i4.s 32; shr.un; ldc.i4.1; conv.i8; add;
    // ldarg.1; conv.u8; mul; ldc.i4.s 32; shr.un; conv.u4; ret
    let fast_mod = vec![0x04, 0x02, 0x6E, 0x5A, 0x1F, 32, 0x64, 0x17, 0x6A, 0x58, 0x03, 0x6E, 0x5A, 0x1F, 32, 0x64, 0x6D, 0x2A];
    let divisor = 7u32;
    let multiplier = u64::MAX / u64::from(divisor) + 1; // `HashHelpers.GetFastModMultiplier`
    for hash in [0x4ae5_19e6u32, 0x956f_05bb, 0x9130_ec36, 0xf861_8bcf, u32::MAX] {
        let mut arena = Arena::new();
        let out = run(
            &mut arena,
            body(fast_mod.clone(), 0),
            vec![Value::I32(hash as i32), Value::I32(divisor as i32), Value::I64(multiplier as i64)],
        )
        .unwrap();
        assert_eq!(out, Some(Value::I32((hash % divisor) as i32)), "FastMod({hash:#x}, {divisor})");
    }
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
    // newobj 0x0A000001, a class constructor. (Since M4 the interpreter resolves the
    // token first, because a *struct's* constructor is not an allocation at all -- see
    // `a_value_types_constructor_builds_a_copy_and_allocates_nothing` -- so the token has
    // to name a method for the rule to be reached.)
    let mut il = vec![0x73];
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.push(0x2A);
    let mut arena = Arena::new();
    arena.map_token(Token(0x0A00_0001), Resolved::Method(MethodId(2)));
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
    // opcode nobody got round to. Since §8 question 8 the refusal is what an implementation
    // that cannot name the array's type gives, and the arena here names none; the length
    // is on the stack because `newarr` now pops it before it asks.
    // ldc.i4.2; newarr T; ret
    let mut il = vec![0x18, 0x8D];
    il.extend_from_slice(&0x0100_0001u32.to_le_bytes());
    il.push(0x2A);
    let mut arena = Arena::new();
    arena.map_token(Token(0x0100_0001), Resolved::Type(TypeId(3)));
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("does not allocate"), "{err}");
    assert!(!err.contains("does not implement"), "{err}");
    assert!(arena.call_outs.is_empty());
}

#[test]
fn an_opcode_that_decodes_but_is_not_interpreted_names_itself_too() {
    // `endfilter`: it decodes and is refused by name, because no filter ever runs. The
    // opcode this test used to use was `ldstr`, which is the one that actually leaked --
    // the first refusal a user saw for `Shapes.Person.Full` read `LdStr(Token(1879048261))
    // at IL_0006` -- and M3 gave `ldstr` an arm; then `box`, until M4 gave that one an arm
    // too; then `leave`, until exception clauses gave it one. The example moves, the rule
    // does not.
    let il = vec![0x16, 0xFE, 0x11, 0x2A];
    let mut arena = Arena::new();
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("endfilter"), "{err}");
    assert!(!err.contains("Unsupported {"), "the Rust Debug form must not reach a user: {err}");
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
    // Runs on a thread of its own with a stack size we name, because the default is not
    // the same everywhere and this test is the one place where running out of it aborts
    // the process instead of failing. Measured 2026-09-18 on win-x64, by running this
    // test under falling `RUST_MIN_STACK`: 64 frames need <= 384 KiB in release and
    // <= 3 MiB in debug -- ~6 KiB and ~48 KiB of host stack per interpreted frame. The
    // libtest default is 2 MiB, so the *debug* build of this test overflowed and took the
    // harness down with it, while release passed; 8 MiB covers both with room to spare.
    // The engine itself is fine either way: no thread in `engine` or `hexdbg` sets a
    // stack size, so the controller thread has Rust's 2 MiB default and 384 KiB of it is
    // the most `max_frames: 64` can ask for.
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(recursion_runs_out_of_frames_body)
        .unwrap()
        .join()
        .unwrap();
}

fn recursion_runs_out_of_frames_body() {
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
    assert_eq!(err, "the evaluation threw System.NullReferenceException");
}

// ------------------------------------------------------------------ M4: the struct copy

/// A value type the tests share: two int fields, `FieldId(1)` and `FieldId(2)`, its zero
/// declared to the arena so `initobj` and `newobj` know what to build.
const STRUCT: TypeId = TypeId(5);

fn zero_struct() -> Value {
    Value::Struct { ty: STRUCT, fields: vec![(FieldId(1), Value::I32(0)), (FieldId(2), Value::I32(0))] }
}

fn struct_arena() -> Arena {
    let mut arena = Arena::new();
    arena.define_value_type(STRUCT, zero_struct());
    arena.map_token(Token(0x1B00_0001), Resolved::Type(STRUCT));
    arena.map_token(Token(0x0400_0001), Resolved::Field(FieldId(1)));
    arena.map_token(Token(0x0400_0002), Resolved::Field(FieldId(2)));
    arena
}

fn tok(il: &mut Vec<u8>, op: &[u8], token: u32) {
    il.extend_from_slice(op);
    il.extend_from_slice(&token.to_le_bytes());
}

/// `initobj` zeroes a local, `stfld` through `ldloca` writes one field of *that local*,
/// and a getter called with `ldloca` as `this` reads it back from a different frame --
/// which is the case M3 refused by name ("a managed pointer into another method's frame")
/// and the whole reason the frames became an explicit stack.
#[test]
fn a_struct_local_is_written_through_its_address_and_read_by_a_getter_in_another_frame() {
    let mut arena = struct_arena();
    // getter: ldarg.0; ldfld f1; ret  -- `this` is a `&` to the caller's local
    let mut getter = vec![0x02];
    tok(&mut getter, &[0x7B], 0x0400_0001);
    getter.push(0x2A);
    let mut getter = body(getter, 0);
    getter.arguments = vec![TypeId(0)];
    arena.define(MethodId(2), getter);
    arena.map_token(Token(0x0A00_0002), Resolved::Method(MethodId(2)));

    // ldloca.s 0; initobj T; ldloca.s 0; ldc.i4.7; stfld f1; ldloca.s 0; call getter; ret
    let mut il = vec![0x12, 0x00];
    tok(&mut il, &[0xFE, 0x15], 0x1B00_0001);
    il.extend_from_slice(&[0x12, 0x00, 0x1D]);
    tok(&mut il, &[0x7D], 0x0400_0001);
    il.extend_from_slice(&[0x12, 0x00]);
    tok(&mut il, &[0x28], 0x0A00_0002);
    il.push(0x2A);
    let out = run(&mut arena, body(il, 1), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(7)));
    assert!(arena.call_outs.is_empty(), "a struct getter must not need a func-eval");
}

/// `newobj` on a struct's constructor allocates nothing: a zeroed copy, the constructor
/// run against a pointer to it, the copy as the result. `new int?(5)` is this.
#[test]
fn a_value_types_constructor_builds_a_copy_and_allocates_nothing() {
    let mut arena = struct_arena();
    // ctor: ldarg.0; ldarg.1; stfld f1; ret
    let mut ctor = vec![0x02, 0x03];
    tok(&mut ctor, &[0x7D], 0x0400_0001);
    ctor.push(0x2A);
    let mut ctor = body(ctor, 0);
    ctor.arguments = vec![TypeId(0); 2];
    arena.define(MethodId(3), ctor);
    arena.define_value_ctor(MethodId(3), STRUCT);
    arena.map_token(Token(0x0A00_0003), Resolved::Method(MethodId(3)));

    // ldc.i4.s 9; newobj ctor; stloc.0; ldloc.0; ldfld f1; ret
    let mut il = vec![0x1F, 0x09];
    tok(&mut il, &[0x73], 0x0A00_0003);
    il.extend_from_slice(&[0x0A, 0x06]);
    tok(&mut il, &[0x7B], 0x0400_0001);
    il.push(0x2A);
    let out = run(&mut arena, body(il, 1), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(9)));
    assert!(arena.call_outs.is_empty());
}

/// `ldelema` then `ldfld`: a field of a struct element read through the pointer, which is
/// `ref Entry entry = ref entries[i]; entry.hashCode` in `Dictionary.FindValue`.
#[test]
fn a_field_of_a_struct_element_is_read_through_a_pointer_into_the_array() {
    let mut arena = struct_arena();
    let element = Value::Struct { ty: STRUCT, fields: vec![(FieldId(1), Value::I32(11)), (FieldId(2), Value::I32(12))] };
    let array = arena.array(vec![zero_struct(), element]);
    // ldarg.0; ldc.i4.1; ldelema T; ldfld f2; ret
    let mut il = vec![0x02, 0x17];
    tok(&mut il, &[0x8F], 0x1B00_0001);
    tok(&mut il, &[0x7B], 0x0400_0002);
    il.push(0x2A);
    let mut entry = body(il, 0);
    entry.arguments = vec![TypeId(0)];
    let out = run(&mut arena, entry, vec![Value::Obj(array)]).unwrap();
    assert_eq!(out, Some(Value::I32(12)));
}

/// `conv.u` on a pointer and `ldind.u4` through the native int it became read the
/// debuggee's memory -- the shape of every `fixed (char* p = ...)` walk over a string.
#[test]
fn ldind_through_an_unmanaged_pointer_reads_memory_as_the_instruction_names() {
    let mut arena = Arena::new();
    arena.place_memory(0x1000, vec![0x78, 0x56, 0x34, 0x12, 0xFF]);
    // ldc.i4 0x1000; conv.u; ldind.u4; ret
    let mut il = vec![0x20];
    il.extend_from_slice(&0x1000u32.to_le_bytes());
    il.extend_from_slice(&[0xE0, 0x4B, 0x2A]);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(0x1234_5678)));

    // ldc.i4 0x1004; conv.u; ldind.i1; ret  -- sign-extends
    let mut il = vec![0x20];
    il.extend_from_slice(&0x1004u32.to_le_bytes());
    il.extend_from_slice(&[0xE0, 0x46, 0x2A]);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(-1)));
}

/// A box the evaluation makes is not an allocation in the debuggee; it is truthy for the
/// null check generic code boxes for, and `unbox.any` gives the value back.
#[test]
fn boxing_a_value_is_ours_and_unboxing_gives_it_back() {
    let mut arena = struct_arena();
    arena.define_value_type(TypeId(6), Value::I32(0));
    arena.map_token(Token(0x1B00_0006), Resolved::Type(TypeId(6)));
    // ldc.i4.5; box int; unbox.any int; ret
    let mut il = vec![0x1B];
    tok(&mut il, &[0x8C], 0x1B00_0006);
    tok(&mut il, &[0xA5], 0x1B00_0006);
    il.push(0x2A);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(5)));
    assert!(arena.call_outs.is_empty());

    // ldc.i4.5; box int; brtrue.s +2; ldc.i4.0; ret; ldc.i4.1; ret  -- a box is not null
    let mut il = vec![0x1B];
    tok(&mut il, &[0x8C], 0x1B00_0006);
    il.extend_from_slice(&[0x2D, 0x02, 0x16, 0x2A, 0x17, 0x2A]);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(1)));
}

/// A box has reference identity (`EVALUATOR.md` §8 question 8): a write through `unbox` on
/// one copy of the reference is what `unbox.any` on another copy reads. The value-semantics
/// box this replaced deep-cloned on `dup` and answered 0 -- a mutable struct in a box, an
/// enumerator most often, silently reset.
#[test]
fn a_write_through_unbox_is_seen_through_every_copy_of_the_box() {
    let mut arena = struct_arena();
    // ldloca.s 0; initobj T; ldloc.0; box T; dup; unbox T; ldc.i4.7; stfld f1;
    // unbox.any T; ldfld f1; ret
    let mut il = vec![0x12, 0x00];
    tok(&mut il, &[0xFE, 0x15], 0x1B00_0001);
    il.push(0x06);
    tok(&mut il, &[0x8C], 0x1B00_0001);
    il.push(0x25);
    tok(&mut il, &[0x79], 0x1B00_0001);
    il.push(0x1D);
    tok(&mut il, &[0x7D], 0x0400_0001);
    tok(&mut il, &[0xA5], 0x1B00_0001);
    tok(&mut il, &[0x7B], 0x0400_0001);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 1), vec![]), Ok(Some(Value::I32(7))));
}

/// An index outside the array is what the program would have thrown, named as such, and
/// not a sentence about the interpreter.
#[test]
fn an_index_outside_the_array_is_the_programs_exception() {
    let mut arena = Arena::new();
    let array = arena.array(vec![Value::I32(1), Value::I32(2)]);
    // ldarg.0; ldc.i4.5; ldelem.i4; ret
    let mut entry = body(vec![0x02, 0x1B, 0x94, 0x2A], 0);
    entry.arguments = vec![TypeId(0)];
    let err = run(&mut arena, entry, vec![Value::Obj(array)]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.IndexOutOfRangeException");
}

/// `checked` arithmetic and `conv.ovf` throw `OverflowException` where the unchecked
/// forms wrap -- and both decode from the bytes III.1.2.1 gives them, which an earlier
/// table here had wrong.
#[test]
fn checked_arithmetic_and_conversions_throw_overflow_rather_than_wrapping() {
    let mut il = vec![0x20];
    il.extend_from_slice(&i32::MAX.to_le_bytes());
    il.extend_from_slice(&[0x17, 0xD6, 0x2A]); // ldc.i4.1; add.ovf; ret
    let mut arena = Arena::new();
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.OverflowException");

    // ldc.i4 200; conv.ovf.i1; ret
    let mut il = vec![0x20];
    il.extend_from_slice(&200i32.to_le_bytes());
    il.extend_from_slice(&[0xB3, 0x2A]);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.OverflowException");

    // ldc.i4 100; conv.ovf.i1; ret
    let mut il = vec![0x20];
    il.extend_from_slice(&100i32.to_le_bytes());
    il.extend_from_slice(&[0xB3, 0x2A]);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(100)));
}

/// A pointer into a frame that has returned is refused, never read against whichever
/// frame has that slot now.
#[test]
fn a_pointer_into_a_returned_frame_is_refused_rather_than_followed() {
    let mut arena = Arena::new();
    // callee: ldloca.s 0; ret  -- hands out a pointer to its own local
    arena.map_token(Token(0x0A00_0001), Resolved::Method(MethodId(2)));
    arena.define(MethodId(2), body(vec![0x12, 0x00, 0x2A], 1));
    // caller: call; ldind.i4; ret
    let mut il = vec![0x28];
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.extend_from_slice(&[0x4A, 0x2A]);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("already returned"), "{err}");
}

/// `constrained. T callvirt M` on a value type calls `M` with the pointer as `this`, so
/// `n.HasValue`-shaped calls run against the caller's copy without boxing anything.
#[test]
fn a_constrained_call_on_a_value_type_passes_the_pointer_as_this() {
    let mut arena = struct_arena();
    let mut method = vec![0x02];
    tok(&mut method, &[0x7B], 0x0400_0002);
    method.push(0x2A);
    let mut method = body(method, 0);
    method.arguments = vec![TypeId(0)];
    arena.define(MethodId(4), method);
    arena.map_token(Token(0x0A00_0004), Resolved::Method(MethodId(4)));

    // ldloca.s 0; initobj T; ldloca.s 0; ldc.i4.3; stfld f2; ldloca.s 0; constrained. T; callvirt M; ret
    let mut il = vec![0x12, 0x00];
    tok(&mut il, &[0xFE, 0x15], 0x1B00_0001);
    il.extend_from_slice(&[0x12, 0x00, 0x19]);
    tok(&mut il, &[0x7D], 0x0400_0002);
    il.extend_from_slice(&[0x12, 0x00]);
    tok(&mut il, &[0xFE, 0x16], 0x1B00_0001);
    tok(&mut il, &[0x6F], 0x0A00_0004);
    il.push(0x2A);
    let out = run(&mut arena, body(il, 1), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(3)));
}

// ---------------------------------------------------------------- what M3c's review found
//
// Four tests for four findings of the 2026-09-15 review, each written to fail against the
// code as it stood. None of them was reachable from a corpus row, which is exactly why the
// existing tests -- one happy path per mechanism -- saw none of them: every one of these
// exercises the branch that separates the implementation from the naive one.

/// An arena where `TypeId(7)` is `Nullable<int>`: `int` is `TypeId(6)`, `long` is
/// `TypeId(8)`, and the two nullable fields are `hasValue` then `value`.
fn nullable_arena() -> Arena {
    let mut arena = Arena::new();
    arena.define_value_type(TypeId(6), Value::I32(0));
    arena.define_value_type(TypeId(8), Value::I64(0));
    arena.define_nullable(TypeId(7), TypeId(6), FieldId(10), FieldId(11));
    arena.map_token(Token(0x1B00_0006), Resolved::Type(TypeId(6))); // int
    arena.map_token(Token(0x1B00_0007), Resolved::Type(TypeId(7))); // int?
    arena.map_token(Token(0x1B00_0008), Resolved::Type(TypeId(8))); // long
    arena.map_token(Token(0x0400_000A), Resolved::Field(FieldId(10)));
    arena.map_token(Token(0x0400_000B), Resolved::Field(FieldId(11)));
    arena
}

/// `box` asked `nullable_of` and nothing else did, so the round trip through `object` lost
/// the nullable: `(int?)(object)5` came back a bare `I32`, and a bare `I32` has no
/// `hasValue` to read. `(int?)(object)0` therefore read as `HasValue == false` -- everyday
/// C#, and a wrong value rather than a refusal.
#[test]
fn a_nullable_survives_the_round_trip_through_object() {
    // ldc.i4.0; box int; unbox.any int?; ldfld hasValue; ret
    //
    // Zero is the case that matters: with `unbox.any` answering the bare value, `hasValue`
    // read the value itself, so the assert below passed for 5 and failed for 0.
    let mut arena = nullable_arena();
    let mut il = vec![0x16];
    tok(&mut il, &[0x8C], 0x1B00_0006);
    tok(&mut il, &[0xA5], 0x1B00_0007);
    tok(&mut il, &[0x7B], 0x0400_000A);
    il.push(0x2A);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(1)), "(int?)(object)0 has a value, and the value is 0");

    // ... and the value under it is the zero that was boxed, not the flag.
    let mut arena = nullable_arena();
    let mut il = vec![0x16];
    tok(&mut il, &[0x8C], 0x1B00_0006);
    tok(&mut il, &[0xA5], 0x1B00_0007);
    tok(&mut il, &[0x7B], 0x0400_000B);
    il.push(0x2A);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(0)));

    // III.4.33: `unbox.any Nullable<T>` on null is the *empty* nullable, not a throw.
    // ldnull; unbox.any int?; ldfld hasValue; ret
    let mut arena = nullable_arena();
    let mut il = vec![0x14];
    tok(&mut il, &[0xA5], 0x1B00_0007);
    tok(&mut il, &[0x7B], 0x0400_000A);
    il.push(0x2A);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(0)), "(int?)(object)null is the empty nullable");

    // III.4.6: `o as int?` is `isinst Nullable<int>`, which tests for a **boxed int**.
    // Testing against the nullable struct itself answered false for every box a program
    // can hold, so `o as int?` was always null.
    // ldc.i4.5; box int; isinst int?; unbox.any int?; ldfld value; ret
    let mut arena = nullable_arena();
    let mut il = vec![0x1B];
    tok(&mut il, &[0x8C], 0x1B00_0006);
    tok(&mut il, &[0x75], 0x1B00_0007);
    tok(&mut il, &[0xA5], 0x1B00_0007);
    tok(&mut il, &[0x7B], 0x0400_000B);
    il.push(0x2A);
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(5)));
}

/// Unboxing is exact (III.4.32). `unbox.any` never compared the box's type with the token,
/// so `(long)(object)5` answered `5` where the CLR raises.
#[test]
fn unboxing_to_the_wrong_type_is_the_programs_invalid_cast() {
    // ldc.i4.5; box int; unbox.any long; ret
    let mut arena = nullable_arena();
    let mut il = vec![0x1B];
    tok(&mut il, &[0x8C], 0x1B00_0006);
    tok(&mut il, &[0xA5], 0x1B00_0008);
    il.push(0x2A);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.InvalidCastException");

    // The same box to its own type still answers, so the check is a check and not a wall.
    let mut arena = nullable_arena();
    let mut il = vec![0x1B];
    tok(&mut il, &[0x8C], 0x1B00_0006);
    tok(&mut il, &[0xA5], 0x1B00_0006);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 0), vec![]).unwrap(), Some(Value::I32(5)));
}

/// A dereference of null is a **throw**, not a refusal: the program did the read and the
/// runtime would have raised. `EVALUATOR.md` section 8 question 4, applied to the older
/// opcodes 2026-09-17 -- M3c's new ones already threw, which left the interpreter giving
/// two different answers to one event depending on which opcode reached it.
#[test]
fn dereferencing_null_is_the_programs_exception_whichever_opcode_reaches_it() {
    // ldarg.0; ldlen; ret  -- `x.Length` with `x == null`
    let mut arena = Arena::new();
    let mut entry = body(vec![0x02, 0x8E, 0x2A], 0);
    entry.arguments = vec![TypeId(0)];
    let err = run(&mut arena, entry, vec![Value::Obj(cil::value::Ref::NULL)]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.NullReferenceException");

    // ldarg.0; ldfld f1; ret  -- a field of null
    let mut arena = struct_arena();
    let mut il = vec![0x02];
    tok(&mut il, &[0x7B], 0x0400_0001);
    il.push(0x2A);
    let mut entry = body(il, 0);
    entry.arguments = vec![TypeId(0)];
    let err = run(&mut arena, entry, vec![Value::Obj(cil::value::Ref::NULL)]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.NullReferenceException");

    // ldarg.0; ldc.i4.0; ldelem.i4; ret  -- an element of a null array
    let mut arena = Arena::new();
    let mut entry = body(vec![0x02, 0x16, 0x94, 0x2A], 0);
    entry.arguments = vec![TypeId(0)];
    let err = run(&mut arena, entry, vec![Value::Obj(cil::value::Ref::NULL)]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.NullReferenceException");
}

/// Division by zero is the program's exception too, and `int.MinValue / -1` has no
/// representable answer: both were a refusal, and the second wrapped to `MinValue` silently
/// where the program raises. What it raises is `OverflowException` -- for `rem` as for `div`,
/// at 32 bits and at 64 -- on linux-x64 .NET 10.0.13 (a scratch program, checked and unchecked
/// alike) and on arm64 by the JIT's own check (`SCK_ARITH_EXCPN`, `CORINFO_HELP_OVERFLOW`,
/// JIT source at v10.0.13); until 2026-10-31 this raised ECMA's `ArithmeticException`.
#[test]
fn division_by_zero_and_min_over_minus_one_are_the_programs_exceptions() {
    // ldc.i4.1; ldc.i4.0; div; ret
    let mut arena = Arena::new();
    let err = run(&mut arena, body(vec![0x17, 0x16, 0x5B, 0x2A], 0), vec![]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.DivideByZeroException");

    // ldc.i4 i32::MIN; ldc.i4.m1; div; ret
    let mut il = vec![0x20];
    il.extend_from_slice(&i32::MIN.to_le_bytes());
    il.extend_from_slice(&[0x15, 0x5B, 0x2A]);
    let mut arena = Arena::new();
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.OverflowException");

    // ldc.i4 i32::MIN; ldc.i4.m1; rem; ret -- the remainder raises too, it does not answer 0.
    let mut il = vec![0x20];
    il.extend_from_slice(&i32::MIN.to_le_bytes());
    il.extend_from_slice(&[0x15, 0x5D, 0x2A]);
    let mut arena = Arena::new();
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert_eq!(err, "the evaluation threw System.OverflowException");

    // ldc.i8 i64::MIN; ldc.i4.m1; conv.i8; div / rem; ret
    for op in [0x5Bu8, 0x5D] {
        let mut il = vec![0x21];
        il.extend_from_slice(&i64::MIN.to_le_bytes());
        il.extend_from_slice(&[0x15, 0x6A, op, 0x2A]);
        let mut arena = Arena::new();
        let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
        assert_eq!(err, "the evaluation threw System.OverflowException", "opcode {op:#x}");
    }

    // `div.un` reads the same bits as unsigned, where the pair is ordinary: 0x80000000 / 1.
    let mut il = vec![0x20];
    il.extend_from_slice(&i32::MIN.to_le_bytes());
    il.extend_from_slice(&[0x15, 0x5C, 0x2A]);
    let mut arena = Arena::new();
    let out = run(&mut arena, body(il, 0), vec![]).unwrap();
    assert_eq!(out, Some(Value::I32(0)));
}

// ---------------------------------------------------------------------------- M4: indexers
//
// A multi-dimensional array's `Get`, `Set` and `Address` are pseudo-methods the runtime
// provides (II.14.2), so there is no body to enter and no dispatch to do. C# emits
// `Get` for `ints2dim[i, j]`, which is what every rank-2 indexer body in the corpus runs.

/// The receiver is under the indices, exactly as a call's arguments are, and all of them
/// come off the stack in order. The arena's arrays are flat and read by the first index,
/// so the *whole* index vector is asserted through `elements_read` rather than through the
/// value, which is the part that would be wrong if the stack discipline were.
#[test]
fn a_rank_two_array_get_takes_the_receiver_from_under_its_indices() {
    let mut arena = Arena::new();
    let array = arena.array(vec![Value::I32(10), Value::I32(11), Value::I32(12)]);
    arena.map_token(Token(0x0A00_0007), Resolved::ArrayAccessor { op: cil::memory::ArrayOp::Get, rank: 2 });

    // ldarg.0; ldc.i4.1; ldc.i4.2; call int32[,]::Get(int32, int32); ret
    let mut il = vec![0x02, 0x17, 0x18];
    tok(&mut il, &[0x28], 0x0A00_0007);
    il.push(0x2A);
    let mut method = body(il, 0);
    method.arguments = vec![TypeId(0)];
    let out = run(&mut arena, method, vec![Value::Obj(array)]).unwrap();

    assert_eq!(out, Some(Value::I32(11)));
    assert_eq!(arena.elements_read, vec![(array, vec![1, 2])]);
    assert!(arena.call_outs.is_empty(), "a Get is a read, never a func-eval: {:?}", arena.call_outs);
}

/// A negative index is an IndexOutOfRangeException, not a refusal and not a read of some
/// other element: `u32::try_from` would wrap it into a huge index the memory might answer.
#[test]
fn a_negative_index_to_an_array_get_throws_rather_than_wrapping() {
    let mut arena = Arena::new();
    let array = arena.array(vec![Value::I32(10), Value::I32(11)]);
    arena.map_token(Token(0x0A00_0007), Resolved::ArrayAccessor { op: cil::memory::ArrayOp::Get, rank: 2 });

    // ldarg.0; ldc.i4.m1; ldc.i4.0; call Get; ret
    let mut il = vec![0x02, 0x15, 0x16];
    tok(&mut il, &[0x28], 0x0A00_0007);
    il.push(0x2A);
    let mut method = body(il, 0);
    method.arguments = vec![TypeId(0)];
    let err = run(&mut arena, method, vec![Value::Obj(array)]).unwrap_err();

    assert!(err.contains("IndexOutOfRangeException"), "{err}");
    assert!(arena.elements_read.is_empty(), "nothing was read: {:?}", arena.elements_read);
}

/// `Address` hands back a managed pointer into an element, and `ManagedPtr::Element`
/// carries one flat index. Inventing one for a rank-2 array would be a pointer to the
/// wrong element, so it refuses and says which operation it is.
#[test]
fn a_multi_dimensional_element_address_refuses_rather_than_guessing() {
    let mut arena = Arena::new();
    let array = arena.array(vec![Value::I32(10)]);
    arena.map_token(Token(0x0A00_0007), Resolved::ArrayAccessor { op: cil::memory::ArrayOp::Address, rank: 2 });

    let mut il = vec![0x02, 0x16, 0x16];
    tok(&mut il, &[0x28], 0x0A00_0007);
    il.push(0x2A);
    let mut method = body(il, 0);
    method.arguments = vec![TypeId(0)];
    let err = run(&mut arena, method, vec![Value::Obj(array)]).unwrap_err();

    assert!(err.contains("address of a multi-dimensional array element"), "{err}");
}

// ------------------------------------------------------------------ M5: delegates
//
// `Resolved::DelegateInvoke` is the second token that resolves to an *operation* rather
// than to a body, after `ArrayAccessor`, and the reason is the same: the runtime provides
// a delegate's `Invoke` and there is no IL to enter. These pin the three things the
// interpreter decides on its own -- which delegate the receiver names, how many values
// come off the stack, and whether anything goes back on -- because everything else about
// a lambda is the engine's and cannot be reached from here.

/// `ldarg.0; ldarg.1; callvirt Invoke; ret` -- a predicate called with one argument, which
/// is exactly the shape `List<T>.Find`'s `match(_items[i])` compiles to.
fn invoke_body() -> Body {
    Body { arguments: vec![TypeId(0); 2], ..body(vec![0x02, 0x03, 0x6F, 0x01, 0x00, 0x00, 0x0A, 0x2A], 0) }
}

#[test]
fn a_lambda_receiver_reaches_invoke_delegate_and_its_answer_is_the_call_s() {
    let mut arena = Arena::new();
    arena.map_token(Token(0x0A000001), Resolved::DelegateInvoke { arguments: 2, returns_value: true });
    arena.delegate_results.push(Value::I32(1));

    let out = run(&mut arena, invoke_body(), vec![Value::Lambda(7), Value::I32(991)]).unwrap();

    assert_eq!(out, Some(Value::I32(1)));
    // The receiver is not passed on as an argument: `Invoke`'s `this` *is* the delegate.
    assert_eq!(arena.delegate_invocations, vec![(cil::Delegate::Expression(7), vec![Value::I32(991)])]);
}

#[test]
fn a_delegate_the_program_made_arrives_as_an_object_rather_than_a_lambda() {
    let mut arena = Arena::new();
    arena.map_token(Token(0x0A000001), Resolved::DelegateInvoke { arguments: 2, returns_value: true });
    arena.delegate_results.push(Value::I32(0));

    run(&mut arena, invoke_body(), vec![Value::Obj(cil::Ref(42)), Value::I32(1)]).unwrap();

    assert_eq!(arena.delegate_invocations[0].0, cil::Delegate::Object(cil::Ref(42)));
}

#[test]
fn an_action_pushes_nothing_where_a_func_pushes_its_answer() {
    // The same body twice: `ret` with a value on the stack is a returning method, and
    // without one is a void method, so the flag decides what the caller sees.
    let mut arena = Arena::new();
    arena.map_token(Token(0x0A000001), Resolved::DelegateInvoke { arguments: 2, returns_value: false });
    arena.delegate_results.push(Value::I32(5));

    let out = run(&mut arena, invoke_body(), vec![Value::Lambda(0), Value::I32(1)]).unwrap();

    assert_eq!(out, None);
}

#[test]
fn invoking_a_null_delegate_throws_rather_than_refusing() {
    // §8 question 4: the program would have raised, so we say it raised. A refusal here
    // would be a statement about this evaluator for something the evaluator did correctly.
    let mut arena = Arena::new();
    arena.map_token(Token(0x0A000001), Resolved::DelegateInvoke { arguments: 2, returns_value: true });

    let err = run(&mut arena, invoke_body(), vec![Value::Obj(cil::Ref::NULL), Value::I32(1)]).unwrap_err();

    assert!(err.contains("NullReferenceException") || err.contains("Object reference"), "{err}");
    assert!(arena.delegate_invocations.is_empty(), "a null delegate must not be handed over");
}

#[test]
fn invoking_something_that_is_not_a_delegate_refuses_and_names_what_it_was() {
    let mut arena = Arena::new();
    arena.map_token(Token(0x0A000001), Resolved::DelegateInvoke { arguments: 2, returns_value: true });

    let err = run(&mut arena, invoke_body(), vec![Value::I32(3), Value::I32(1)]).unwrap_err();

    assert!(err.contains("not one"), "{err}");
    assert!(err.contains("32-bit integer"), "{err}");
}

#[test]
fn a_lambda_is_truthy_so_core_lib_s_own_null_guard_lets_it_through() {
    // Every one of `Find`, `FindIndex` and `TrueForAll` opens with `if (match == null)
    // ThrowHelper...`, which is `ldarg.1; brtrue`. A lambda that read as false here would
    // be rejected by CoreLib before the loop it was passed to ever ran.
    // ldarg.0; brtrue.s +2; ldc.i4.0; ret; ldc.i4.1; ret
    let mut arena = Arena::new();
    let out = run(
        &mut arena,
        Body { arguments: vec![TypeId(0)], ..body(vec![0x02, 0x2D, 0x02, 0x16, 0x2A, 0x17, 0x2A], 0) },
        vec![Value::Lambda(0)],
    )
    .unwrap();
    assert_eq!(out, Some(Value::I32(1)));
}

/// A lambda the expression wrote against a delegate the program holds (decided by the user
/// 2026-10-31, `EVALUATOR.md` section 8 question (d)): never the same object, so `ceq` is 0,
/// `cgt.un` (C#'s `!=`) 1, and `beq`/`bne.un` branch on that -- in either order. What
/// `EnumerableSorter.ComputeKeys` asks (`keySelector == IdentityFunction<T>.Instance`) before
/// an `OrderBy(..)` is sorted. Against null the same (the user's decision of 2026-10-31, second
/// round: a lambda the expression wrote is never null). Two lambdas stay refused.
#[test]
fn a_lambda_is_never_the_same_object_as_a_program_delegate() {
    let two = |il: Vec<u8>| Body { arguments: vec![TypeId(0); 2], ..body(il, 0) };
    let program = Value::Obj(cil::Ref(42));
    // ldarg.0; ldarg.1; ceq; ret
    let ceq = vec![0x02, 0x03, 0xFE, 0x01, 0x2A];
    // ldarg.0; ldarg.1; cgt.un; ret
    let cgt_un = vec![0x02, 0x03, 0xFE, 0x03, 0x2A];
    // ldarg.0; ldarg.1; beq.s +2; ldc.i4.0; ret; ldc.i4.1; ret
    let beq = vec![0x02, 0x03, 0x2E, 0x02, 0x16, 0x2A, 0x17, 0x2A];
    // ldarg.0; ldarg.1; bne.un.s +2; ldc.i4.0; ret; ldc.i4.1; ret
    let bne = vec![0x02, 0x03, 0x33, 0x02, 0x16, 0x2A, 0x17, 0x2A];
    let null = Value::Obj(cil::Ref::NULL);
    for (lambda_first, args) in [
        (true, vec![Value::Lambda(0), program.clone()]),
        (false, vec![program.clone(), Value::Lambda(0)]),
        (true, vec![Value::Lambda(0), null.clone()]),
        (false, vec![null.clone(), Value::Lambda(0)]),
    ] {
        let mut arena = Arena::new();
        assert_eq!(run(&mut arena, two(ceq.clone()), args.clone()), Ok(Some(Value::I32(0))), "ceq, lambda first: {lambda_first}");
        assert_eq!(run(&mut arena, two(cgt_un.clone()), args.clone()), Ok(Some(Value::I32(1))), "cgt.un, lambda first: {lambda_first}");
        assert_eq!(run(&mut arena, two(beq.clone()), args.clone()), Ok(Some(Value::I32(0))), "beq, lambda first: {lambda_first}");
        assert_eq!(run(&mut arena, two(bne.clone()), args.clone()), Ok(Some(Value::I32(1))), "bne.un, lambda first: {lambda_first}");
        assert!(arena.call_outs.is_empty() && arena.delegate_invocations.is_empty());
    }
    // Not decided, so not answered: two lambdas, the same one included (C# makes a capturing
    // lambda evaluated twice into two delegates, and one index does not say which it is).
    let mut arena = Arena::new();
    let err = run(&mut arena, two(ceq.clone()), vec![Value::Lambda(0), Value::Lambda(0)]).unwrap_err();
    assert!(err.contains("comparing a lambda"), "{err}");
    let err = run(&mut arena, two(ceq.clone()), vec![Value::Lambda(0), Value::Lambda(1)]).unwrap_err();
    assert!(err.contains("comparing a lambda"), "{err}");
    // Two program objects are compared as before: by reference.
    assert_eq!(run(&mut arena, two(ceq), vec![program.clone(), program]), Ok(Some(Value::I32(1))));
}

// ---------------------------------------------------------------- the evaluator-owned heap
//
// `EVALUATOR.md` §8 question 8, stage 1: an object or array the interpreted code allocates
// is built in the interpreter's own heap, never the debuggee's, and is an intermediate --
// consumed by further interpretation, never handed back as a live value.

const CLASS: TypeId = TypeId(7);
const ELEMENT: TypeId = TypeId(8);
const ARRAY: TypeId = TypeId(9);

/// A class with two int fields, whose constructor `(int)` stores its argument into f1.
fn class_arena() -> Arena {
    let mut arena = Arena::new();
    arena.map_token(Token(0x0400_0001), Resolved::Field(FieldId(1)));
    arena.map_token(Token(0x0400_0002), Resolved::Field(FieldId(2)));
    // ctor: ldarg.0; ldarg.1; stfld f1; ret
    let mut ctor = vec![0x02, 0x03];
    tok(&mut ctor, &[0x7D], 0x0400_0001);
    ctor.push(0x2A);
    let mut ctor = body(ctor, 0);
    ctor.arguments = vec![TypeId(0); 2];
    arena.define(MethodId(3), ctor);
    arena.define_class_ctor(MethodId(3), CLASS, vec![(FieldId(1), Value::I32(0)), (FieldId(2), Value::I32(0))]);
    arena.map_token(Token(0x0A00_0003), Resolved::Method(MethodId(3)));
    arena.map_token(Token(0x0100_0008), Resolved::Type(ELEMENT));
    arena.map_token(Token(0x0100_0007), Resolved::Type(CLASS));
    arena.define_array_type(ELEMENT, ARRAY);
    arena
}

#[test]
fn a_class_constructor_runs_against_an_object_in_our_heap_and_nothing_reaches_the_debuggee() {
    let mut arena = class_arena();
    // ldc.i4.s 9; newobj ctor; ldfld f1; ret
    let mut il = vec![0x1F, 0x09];
    tok(&mut il, &[0x73], 0x0A00_0003);
    tok(&mut il, &[0x7B], 0x0400_0001);
    il.push(0x2A);
    arena.define(MethodId(1), body(il, 0));
    let mut interp = Interpreter::new(Budget::default());
    let out = interp.run(&mut arena, MethodId(1), Default::default(), vec![]).map_err(|e| e.to_string());
    assert_eq!(out, Ok(Some(Value::I32(9))));
    assert_eq!(interp.allocations(), 1);
    assert!(arena.call_outs.is_empty(), "a built object must not need a func-eval");
}

/// Unlike a struct copy, a built object has reference identity: a store through one copy
/// of the reference is seen through another, `dup; ceq` is true, and two allocations are
/// never the same object.
#[test]
fn a_built_object_has_identity_the_way_a_reference_does() {
    let mut arena = class_arena();
    // ldc.i4.1; newobj; stloc.0; ldloc.0; ldc.i4.5; stfld f2; ldloc.0; ldfld f2; ret
    let mut il = vec![0x17];
    tok(&mut il, &[0x73], 0x0A00_0003);
    il.extend_from_slice(&[0x0A, 0x06, 0x1B]);
    tok(&mut il, &[0x7D], 0x0400_0002);
    il.push(0x06);
    tok(&mut il, &[0x7B], 0x0400_0002);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 1), vec![]), Ok(Some(Value::I32(5))));

    // ldc.i4.1; newobj; dup; ceq; ret
    let mut il = vec![0x17];
    tok(&mut il, &[0x73], 0x0A00_0003);
    il.extend_from_slice(&[0x25, 0xFE, 0x01, 0x2A]);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(1))));

    // ldc.i4.1; newobj; ldc.i4.1; newobj; ceq; ret
    let mut il = vec![0x17];
    tok(&mut il, &[0x73], 0x0A00_0003);
    il.push(0x17);
    tok(&mut il, &[0x73], 0x0A00_0003);
    il.extend_from_slice(&[0xFE, 0x01, 0x2A]);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(0))));

    // Never null: ldc.i4.1; newobj; ldnull; ceq; ret
    let mut il = vec![0x17];
    tok(&mut il, &[0x73], 0x0A00_0003);
    il.extend_from_slice(&[0x14, 0xFE, 0x01, 0x2A]);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(0))));
}

#[test]
fn an_array_we_built_is_zeroed_indexed_and_measured_without_memory() {
    let mut arena = class_arena();
    arena.define_value_type(ELEMENT, Value::I32(0));
    // ldc.i4.3; newarr E; stloc.0;
    // ldloc.0; ldc.i4.1; ldc.i4.7; stelem.i4;
    // ldloc.0; ldc.i4.1; ldelem.i4; ldloc.0; ldc.i4.2; ldelem.i4; add;
    // ldloc.0; ldlen; conv.i4; add; ret          -> 7 + 0 + 3
    let mut il = vec![0x19];
    tok(&mut il, &[0x8D], 0x0100_0008);
    il.extend_from_slice(&[0x0A, 0x06, 0x17, 0x1D, 0x9E]);
    il.extend_from_slice(&[0x06, 0x17, 0x94, 0x06, 0x18, 0x94, 0x58]);
    il.extend_from_slice(&[0x06, 0x8E, 0x69, 0x58, 0x2A]);
    assert_eq!(run(&mut arena, body(il, 1), vec![]), Ok(Some(Value::I32(10))));
    assert!(arena.elements_read.is_empty(), "a built array is not read through Memory");
}

#[test]
fn a_built_array_checks_its_bounds_and_a_negative_length_overflows() {
    let mut arena = class_arena();
    arena.define_value_type(ELEMENT, Value::I32(0));
    // ldc.i4.2; newarr E; ldc.i4.2; ldelem.i4; ret
    let mut il = vec![0x18];
    tok(&mut il, &[0x8D], 0x0100_0008);
    il.extend_from_slice(&[0x18, 0x94, 0x2A]);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("IndexOutOfRangeException"), "{err}");

    // ldc.i4.m1; newarr E; ret
    let mut il = vec![0x15];
    tok(&mut il, &[0x8D], 0x0100_0008);
    il.push(0x2A);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("OverflowException"), "{err}");
}

#[test]
fn allocation_is_bounded_by_the_budget_by_count_and_by_size() {
    let mut arena = class_arena();
    arena.define_value_type(ELEMENT, Value::I32(0));
    // ldc.i4.1; newobj; pop; ldc.i4.1; newobj; ret
    let mut il = vec![0x17];
    tok(&mut il, &[0x73], 0x0A00_0003);
    il.extend_from_slice(&[0x26, 0x17]);
    tok(&mut il, &[0x73], 0x0A00_0003);
    il.push(0x2A);
    arena.define(MethodId(1), body(il, 0));
    let mut interp = Interpreter::new(Budget { allocations: 1, ..Budget::default() });
    let err = interp.run(&mut arena, MethodId(1), Default::default(), vec![]).unwrap_err().to_string();
    assert!(err.contains("ran out of allocations"), "{err}");

    // ldc.i4 2_000_000; newarr E; ret -- refused before a single element is made.
    let mut il = vec![0x20];
    il.extend_from_slice(&2_000_000i32.to_le_bytes());
    tok(&mut il, &[0x8D], 0x0100_0008);
    il.push(0x2A);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("ran out of heap"), "{err}");
}

/// A built object that reaches the end of the interpretation is reported for what it is,
/// so the caller can refuse it by type rather than render something that exists nowhere.
#[test]
fn a_built_result_is_recognisable_by_its_type() {
    let mut arena = class_arena();
    // ldc.i4.1; newobj; ret
    let mut il = vec![0x17];
    tok(&mut il, &[0x73], 0x0A00_0003);
    il.push(0x2A);
    arena.define(MethodId(1), body(il, 0));
    let mut interp = Interpreter::new(Budget::default());
    let out = interp.run(&mut arena, MethodId(1), Default::default(), vec![]).ok().flatten().unwrap();
    assert_eq!(interp.built_type(&out), Some(CLASS));
    assert_eq!(interp.built_field(&out, FieldId(1)), Some(&Value::I32(1)));
    assert_eq!(interp.built_type(&Value::I32(1)), None);
}

/// `String.Length` on a string this evaluation built is `ldfld _stringLength` on a
/// `Value::Str`, answered from the characters in UTF-16 code units; any other field of one
/// refuses and names the field.
#[test]
fn a_built_strings_length_is_its_utf16_count_and_other_fields_are_named_when_refused() {
    let mut arena = Arena::new();
    arena.string_length = Some(FieldId(1));
    arena.map_token(Token(0x0400_0001), Resolved::Field(FieldId(1)));
    arena.map_token(Token(0x0400_0002), Resolved::Field(FieldId(2)));
    arena.map_token(Token(0x7000_0001), Resolved::String("h\u{e9}\u{1F600}".to_string()));
    // ldstr; ldfld _stringLength; ret -> 1 + 1 + 2 code units
    let mut il = Vec::new();
    tok(&mut il, &[0x72], 0x7000_0001);
    tok(&mut il, &[0x7B], 0x0400_0001);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(4))));

    let mut il = Vec::new();
    tok(&mut il, &[0x72], 0x7000_0001);
    tok(&mut il, &[0x7B], 0x0400_0002);
    il.push(0x2A);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("'field 2'"), "{err}");
}

/// `new char[] {' ', '.', '?'}` as C# emits it: `newarr`, `dup`, `ldtoken` of the
/// initialiser field, `call RuntimeHelpers.InitializeArray`. The call has no IL; the
/// interpreter fills its own array from what `Memory::initialize_array` decodes, and never
/// reaches `call_out`.
#[test]
fn an_array_initialiser_fills_a_built_array_from_its_fields_constant_data() {
    let mut arena = class_arena();
    arena.define_value_type(ELEMENT, Value::I32(0));
    arena.map_token(Token(0x0400_0009), Resolved::Static(TypeId(0), FieldId(9)));
    arena.map_token(Token(0x0A00_0009), Resolved::Method(MethodId(9)));
    let mut init = body(Vec::new(), 0);
    init.arguments = vec![TypeId(0); 2];
    arena.define(MethodId(9), init);
    arena.initialize_array = Some(MethodId(9));
    arena.array_data.insert(FieldId(9), vec![Value::I32(32), Value::I32(46), Value::I32(63)]);
    // ldc.i4.3; newarr E; dup; ldtoken f; call InitializeArray; ldc.i4.2; ldelem.i4; ret
    let mut il = vec![0x19];
    tok(&mut il, &[0x8D], 0x0100_0008);
    il.push(0x25);
    tok(&mut il, &[0xD0], 0x0400_0009);
    tok(&mut il, &[0x28], 0x0A00_0009);
    il.extend_from_slice(&[0x18, 0x94, 0x2A]);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(63))));
    assert!(arena.call_outs.is_empty(), "InitializeArray must not become a func-eval");
}

#[test]
fn throwing_an_object_we_built_names_its_type_and_isinst_sees_it() {
    let mut arena = class_arena();
    // ldc.i4.1; newobj; throw
    let mut il = vec![0x17];
    tok(&mut il, &[0x73], 0x0A00_0003);
    il.push(0x7A);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("threw type 7"), "{err}");

    // ldc.i4.1; newobj; isinst CLASS; ldnull; cgt.un; ret -> 1
    let mut il = vec![0x17];
    tok(&mut il, &[0x73], 0x0A00_0003);
    tok(&mut il, &[0x75], 0x0100_0007);
    il.extend_from_slice(&[0x14, 0xFE, 0x03, 0x2A]);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(1))));
}

/// A JIT placeholder standing in for `Unsafe.IsNullRef` / `Unsafe.As<T>(object)`: one
/// argument, and a body that throws if it is ever run -- which is what CoreLib's IL does.
fn placeholder_callee(arena: &mut Arena, question: JitIntrinsic) -> Token {
    let token = Token(0x0A00_00F1);
    arena.map_token(token, Resolved::Method(MethodId(2)));
    // ldnull; throw
    let mut callee = body(vec![0x14, 0x7A], 0);
    callee.arguments = vec![TypeId(0)];
    callee.placeholder = Some("the IL body of 'Unsafe' is a placeholder".to_string());
    arena.define(MethodId(2), callee);
    arena.jit_intrinsics.insert(MethodId(2), question);
    token
}

/// `EVALUATOR.md` §8, 2026-09-24: a managed pointer to something that exists is not null,
/// and the interpreter answers that from the pointer -- never from what it points at, which
/// is what `Memory::intrinsic` would have been shown.
#[test]
fn is_null_ref_on_a_real_pointer_is_false_without_running_the_placeholder() {
    let mut arena = Arena::new();
    let token = placeholder_callee(&mut arena, JitIntrinsic::IsNullRef);
    // ldc.i4.7; stloc.0; ldloca.s 0; call IsNullRef; ret
    let mut il = vec![0x1D, 0x0A, 0x12, 0x00];
    tok(&mut il, &[0x28], token.0);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 1), vec![]), Ok(Some(Value::I32(0))));
}

/// `Unsafe.NullRef<T>()` is `AsRef<T>((void*)0)` and *runs*: the null it makes is a zero
/// pointer, and `Dictionary`'s indexer asks `IsNullRef` of exactly that for a missing key.
#[test]
fn is_null_ref_on_the_zero_pointer_null_ref_makes_is_true() {
    let mut arena = Arena::new();
    let token = placeholder_callee(&mut arena, JitIntrinsic::IsNullRef);
    // ldc.i4.0; conv.u; call IsNullRef; ret
    let mut il = vec![0x16, 0xE0];
    tok(&mut il, &[0x28], token.0);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(1))));
}

/// A shape the admitted answer does not cover is refused with the placeholder's sentence,
/// before the throwing body can run and be reported as the program's exception.
#[test]
fn an_admitted_placeholder_outside_its_shape_is_still_refused() {
    let mut arena = Arena::new();
    let token = placeholder_callee(&mut arena, JitIntrinsic::IsNullRef);
    // ldc.i4.3; call IsNullRef; ret
    let mut il = vec![0x19];
    tok(&mut il, &[0x28], token.0);
    il.push(0x2A);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("placeholder"), "{err}");
    assert!(!err.contains("threw"), "{err}");
}

/// `As<T>(object)` hands back the same reference -- for a box we made, the box, not the
/// value in it, which is what the dereferenced arguments of `Memory::intrinsic` would have
/// given. `unbox.any` after it only works on a box.
#[test]
fn as_on_a_box_hands_back_the_box_itself() {
    let mut arena = struct_arena();
    let token = placeholder_callee(&mut arena, JitIntrinsic::AsObject);
    // ldloca.s 0; initobj T; ldloc.0; box T; call As; unbox.any T; ldfld f1; ret
    let mut il = vec![0x12, 0x00];
    tok(&mut il, &[0xFE, 0x15], 0x1B00_0001);
    il.push(0x06);
    tok(&mut il, &[0x8C], 0x1B00_0001);
    tok(&mut il, &[0x28], token.0);
    tok(&mut il, &[0xA5], 0x1B00_0001);
    tok(&mut il, &[0x7B], 0x0400_0001);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 1), vec![]), Ok(Some(Value::I32(0))));
}

/// `Object.GetType()` on an object this evaluation built is the type it was built as, a type
/// handle that compares by identity with `typeof` (`EVALUATOR.md` section 8, the LINQ
/// intermediates entry, decided by the user 2026-10-25): `source.GetType() == typeof(T[])` is
/// how `Enumerable.Sum`/`Max`/`Min`/`Average` choose their path. The callee's body throws if it
/// is ever run, as the real one reaches `RuntimeHelpers.GetMethodTable`; a program object's
/// `GetType()` is not answered here and goes on to that body.
#[test]
fn get_type_on_an_object_we_built_is_its_type_and_on_a_program_object_is_not_answered() {
    let get_type = |arena: &mut Arena| {
        let token = Token(0x0A00_00F2);
        arena.map_token(token, Resolved::Method(MethodId(4)));
        // ldnull; throw -- what running the body would report, wrongly, as the answer
        let mut callee = body(vec![0x14, 0x7A], 0);
        callee.arguments = vec![TypeId(0)];
        arena.define(MethodId(4), callee);
        arena.jit_intrinsics.insert(MethodId(4), JitIntrinsic::BuiltType);
        arena.map_token(Token(0x0100_0009), Resolved::Type(ARRAY));
        token
    };
    let compare = |make: &[u8], against: u32| {
        let mut arena = class_arena();
        let token = get_type(&mut arena);
        // <make>; callvirt GetType; ldtoken <against>; ceq; ret
        let mut il = make.to_vec();
        tok(&mut il, &[0x6F], token.0);
        tok(&mut il, &[0xD0], against);
        il.extend_from_slice(&[0xFE, 0x01, 0x2A]);
        run(&mut arena, body(il, 0), vec![])
    };
    // ldc.i4.1; newobj CLASS::.ctor
    let mut object = vec![0x17];
    tok(&mut object, &[0x73], 0x0A00_0003);
    assert_eq!(compare(&object, 0x0100_0007), Ok(Some(Value::I32(1))));
    assert_eq!(compare(&object, 0x0100_0008), Ok(Some(Value::I32(0))));
    // ldc.i4.2; newarr ELEMENT -- an array's type is the array type, not its element's
    let mut array = vec![0x18];
    tok(&mut array, &[0x8D], 0x0100_0008);
    assert_eq!(compare(&array, 0x0100_0009), Ok(Some(Value::I32(1))));
    assert_eq!(compare(&array, 0x0100_0008), Ok(Some(Value::I32(0))));

    // A program object: the body runs (and here throws), so nothing was answered for it.
    let mut arena = class_arena();
    let token = get_type(&mut arena);
    let program = arena.object(&[]);
    let mut il = vec![0x02];
    tok(&mut il, &[0x6F], token.0);
    il.push(0x2A);
    let err = run(&mut arena, body(il, 0), vec![Value::Obj(program)]).unwrap_err();
    assert!(err.contains("threw"), "{err}");
}

/// `MemoryMarshal.GetArrayDataReference<T>(T[])` and `Unsafe.Add<T>(ref T, ...)` as the
/// placeholders CoreLib's IL makes them (2026-10-24): token `F2` is the first, `F3` the
/// second, each with a body that must never run.
fn span_placeholders(arena: &mut Arena) -> (Token, Token) {
    let mut define = |token: u32, method: u64, arguments: usize, question: JitIntrinsic| {
        arena.map_token(Token(token), Resolved::Method(MethodId(method)));
        let mut callee = body(vec![0x14, 0x7A], 0);
        callee.arguments = vec![TypeId(0); arguments];
        callee.placeholder = Some("the IL body of 'MemoryMarshal' or 'Unsafe' is a placeholder".to_string());
        arena.define(MethodId(method), callee);
        arena.jit_intrinsics.insert(MethodId(method), question);
        Token(token)
    };
    let data = define(0x0A00_00F2, 3, 1, JitIntrinsic::ArrayDataReference);
    let add = define(0x0A00_00F3, 4, 2, JitIntrinsic::AddElements);
    (data, add)
}

fn one_argument(il: Vec<u8>, locals: usize) -> Body {
    let mut entry = body(il, locals);
    entry.arguments = vec![TypeId(0)];
    entry
}

/// `GetArrayDataReference` is `ldelema` at 0 (the JIT's expansion: a null check, then the
/// element's address with no range check), and `Unsafe.Add` moves that pointer by whole
/// elements -- `new Span<T>(array, start, length)` then `span[i]`. Read through, each is the
/// element; nothing is made in the program and no placeholder is offered to be.
#[test]
fn array_data_reference_is_element_zero_and_add_moves_by_elements() {
    let mut arena = Arena::new();
    let (data, add) = span_placeholders(&mut arena);
    let array = arena.array(vec![Value::I32(10), Value::I32(20), Value::I32(30)]);
    // ldarg.0; call GetArrayDataReference; ldind.i4; ret
    let mut il = vec![0x02];
    tok(&mut il, &[0x28], data.0);
    il.extend_from_slice(&[0x4A, 0x2A]);
    assert_eq!(run(&mut arena, one_argument(il, 0), vec![Value::Obj(array)]), Ok(Some(Value::I32(10))));
    // ldarg.0; call GetArrayDataReference; ldc.i4.2; call Add; ldind.i4; ret -- an int offset
    let mut il = vec![0x02];
    tok(&mut il, &[0x28], data.0);
    il.push(0x18);
    tok(&mut il, &[0x28], add.0);
    il.extend_from_slice(&[0x4A, 0x2A]);
    assert_eq!(run(&mut arena, one_argument(il, 0), vec![Value::Obj(array)]), Ok(Some(Value::I32(30))));
    // ldarg.0; ldc.i4.2; ldelema T; ldc.i4.m1; conv.i; call Add; ldind.i4; ret -- a native
    // int offset, backwards
    arena.map_token(Token(0x0100_0001), Resolved::Type(TypeId(3)));
    let mut il = vec![0x02, 0x18];
    tok(&mut il, &[0x8F], 0x0100_0001);
    il.extend_from_slice(&[0x15, 0xD3]);
    tok(&mut il, &[0x28], add.0);
    il.extend_from_slice(&[0x4A, 0x2A]);
    assert_eq!(run(&mut arena, one_argument(il, 0), vec![Value::Obj(array)]), Ok(Some(Value::I32(20))));
    // ldarg.0; call GetArrayDataReference; ldc.i4.1; call Add; ldarg.0; ldc.i4.1; ldelema T;
    // ceq; ret -- the same pointer `ldelema` makes
    let mut il = vec![0x02];
    tok(&mut il, &[0x28], data.0);
    il.push(0x17);
    tok(&mut il, &[0x28], add.0);
    il.extend_from_slice(&[0x02, 0x17]);
    tok(&mut il, &[0x8F], 0x0100_0001);
    il.extend_from_slice(&[0xFE, 0x01, 0x2A]);
    assert_eq!(run(&mut arena, one_argument(il, 0), vec![Value::Obj(array)]), Ok(Some(Value::I32(1))));
    assert!(arena.call_outs.is_empty());
    assert!(arena.placeholder_calls.is_empty());
}

/// A null array is the expansion's null check: the program's `NullReferenceException`.
#[test]
fn array_data_reference_of_null_throws_null_reference() {
    let mut arena = Arena::new();
    let (data, _) = span_placeholders(&mut arena);
    // ldnull; call GetArrayDataReference; ldind.i4; ret
    let mut il = vec![0x14];
    tok(&mut il, &[0x28], data.0);
    il.extend_from_slice(&[0x4A, 0x2A]);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("NullReferenceException"), "{err}");
}

/// Past the end -- an empty array's "where element 0 would have been", or `Add` beyond the
/// last element -- the pointer exists, as in the program, and comparing it is fine; reading
/// through it is undefined in the program, so it is refused, never answered and never
/// reported as an `IndexOutOfRangeException` the program would not have thrown.
#[test]
fn a_pointer_past_the_end_of_an_array_is_refused_when_read() {
    let mut arena = Arena::new();
    let (data, add) = span_placeholders(&mut arena);
    let empty = arena.array(vec![]);
    let three = arena.array(vec![Value::I32(10), Value::I32(20), Value::I32(30)]);
    // ldarg.0; call GetArrayDataReference; ldind.i4; ret
    let mut il = vec![0x02];
    tok(&mut il, &[0x28], data.0);
    il.extend_from_slice(&[0x4A, 0x2A]);
    let err = run(&mut arena, one_argument(il, 0), vec![Value::Obj(empty)]).unwrap_err();
    assert!(err.contains("past the end of an array"), "{err}");
    assert!(!err.contains("threw"), "{err}");
    // ldarg.0; call GetArrayDataReference; ldc.i4.3; call Add; ldind.i4; ret
    let mut il = vec![0x02];
    tok(&mut il, &[0x28], data.0);
    il.push(0x19);
    tok(&mut il, &[0x28], add.0);
    il.extend_from_slice(&[0x4A, 0x2A]);
    let err = run(&mut arena, one_argument(il, 0), vec![Value::Obj(three)]).unwrap_err();
    assert!(err.contains("past the end of an array"), "{err}");
    assert!(!err.contains("threw"), "{err}");
}

/// What `Add` is not answered for: a pointer to a local moved by anything but zero (our
/// frames have no layout), and an element pointer moved before element 0. Both are the
/// placeholder's refusal, before its body could run. Moved by zero, any pointer is itself.
#[test]
fn add_outside_an_array_is_the_placeholders_refusal() {
    let mut arena = Arena::new();
    let (data, add) = span_placeholders(&mut arena);
    let array = arena.array(vec![Value::I32(10)]);
    // ldc.i4.7; stloc.0; ldloca.s 0; ldc.i4.1; call Add; ldind.i4; ret
    let mut il = vec![0x1D, 0x0A, 0x12, 0x00, 0x17];
    tok(&mut il, &[0x28], add.0);
    il.extend_from_slice(&[0x4A, 0x2A]);
    let err = run(&mut arena, body(il, 1), vec![]).unwrap_err();
    assert!(err.contains("placeholder"), "{err}");
    assert!(!err.contains("threw"), "{err}");
    // ldc.i4.7; stloc.0; ldloca.s 0; ldc.i4.0; call Add; ldind.i4; ret
    let mut il = vec![0x1D, 0x0A, 0x12, 0x00, 0x16];
    tok(&mut il, &[0x28], add.0);
    il.extend_from_slice(&[0x4A, 0x2A]);
    assert_eq!(run(&mut arena, body(il, 1), vec![]), Ok(Some(Value::I32(7))));
    // ldarg.0; call GetArrayDataReference; ldc.i4.m1; call Add; ldind.i4; ret
    let mut il = vec![0x02];
    tok(&mut il, &[0x28], data.0);
    il.push(0x15);
    tok(&mut il, &[0x28], add.0);
    il.extend_from_slice(&[0x4A, 0x2A]);
    let err = run(&mut arena, one_argument(il, 0), vec![Value::Obj(array)]).unwrap_err();
    assert!(err.contains("placeholder"), "{err}");
}

/// `Unsafe.IsAddressLessThan<T>(ref T, ref T)` (admitted by the user 2026-10-31, second
/// round): two element pointers into the same array are ordered by their indices -- one past
/// the last included, the pointer `Enumerable.FillIncrementing`'s loop ends on -- and nothing
/// else is answered: two arrays, or a pointer to a local, are the placeholder's refusal.
#[test]
fn is_address_less_than_orders_two_elements_of_one_array_by_index() {
    let mut arena = Arena::new();
    let (data, add) = span_placeholders(&mut arena);
    arena.map_token(Token(0x0A00_00F4), Resolved::Method(MethodId(5)));
    let mut less = body(vec![0x14, 0x7A], 0);
    less.arguments = vec![TypeId(0); 2];
    less.placeholder = Some("the IL body of 'Unsafe.IsAddressLessThan' is a placeholder".to_string());
    arena.define(MethodId(5), less);
    arena.jit_intrinsics.insert(MethodId(5), JitIntrinsic::AddressLessThan);
    let three = arena.array(vec![Value::I32(10), Value::I32(20), Value::I32(30)]);
    let other = arena.array(vec![Value::I32(10), Value::I32(20), Value::I32(30)]);
    // ldarg.0; call GetArrayDataReference; ldc.i4.<i>; call Add;
    // ldarg.1; call GetArrayDataReference; ldc.i4.<j>; call Add; call IsAddressLessThan; ret
    let compare = |i: u8, j: u8| {
        let mut il = vec![0x02];
        tok(&mut il, &[0x28], data.0);
        il.push(0x16 + i);
        tok(&mut il, &[0x28], add.0);
        il.push(0x03);
        tok(&mut il, &[0x28], data.0);
        il.push(0x16 + j);
        tok(&mut il, &[0x28], add.0);
        tok(&mut il, &[0x28], 0x0A00_00F4);
        il.push(0x2A);
        Body { arguments: vec![TypeId(0); 2], ..body(il, 0) }
    };
    for (i, j, answer) in [(0, 1, 1), (1, 0, 0), (2, 2, 0), (2, 3, 1), (3, 3, 0)] {
        assert_eq!(
            run(&mut arena, compare(i, j), vec![Value::Obj(three), Value::Obj(three)]),
            Ok(Some(Value::I32(answer))),
            "element {i} < element {j}"
        );
    }
    // Two arrays: an address question, refused.
    let err = run(&mut arena, compare(0, 1), vec![Value::Obj(three), Value::Obj(other)]).unwrap_err();
    assert!(err.contains("IsAddressLessThan' is a placeholder"), "{err}");
    // A pointer to a local against an element: refused.
    // ldc.i4.7; stloc.0; ldloca.s 0; ldarg.0; call GetArrayDataReference; call IsAddressLessThan; ret
    let mut il = vec![0x1D, 0x0A, 0x12, 0x00, 0x02];
    tok(&mut il, &[0x28], data.0);
    tok(&mut il, &[0x28], 0x0A00_00F4);
    il.push(0x2A);
    let err = run(&mut arena, Body { arguments: vec![TypeId(0)], ..body(il, 1) }, vec![Value::Obj(three)]).unwrap_err();
    assert!(err.contains("IsAddressLessThan' is a placeholder"), "{err}");
    assert!(arena.call_outs.is_empty());
}

/// `Vector.IsHardwareAccelerated` (the user's request of 2026-11-01): asked by the runtime's
/// own code it is `false`, the JIT's answer under `DOTNET_EnableHWIntrinsic=0`, so the
/// framework takes its scalar branch and nothing is offered to the program. Asked by code
/// that is not the runtime's, or by the expression itself, it is the program's answer, made
/// as every self-calling placeholder is.
#[test]
fn is_hardware_accelerated_is_false_only_for_the_runtime_s_own_code() {
    let mut arena = Arena::new();
    arena.map_token(Token(0x0A00_00F5), Resolved::Method(MethodId(6)));
    let mut getter = body(vec![0x14, 0x7A], 0);
    getter.placeholder = Some("the IL body of 'Vector.get_IsHardwareAccelerated' is a placeholder".to_string());
    arena.define(MethodId(6), getter.clone());
    arena.jit_intrinsics.insert(MethodId(6), JitIntrinsic::NotHardwareAccelerated);
    // call get_IsHardwareAccelerated; ret
    let mut il = Vec::new();
    tok(&mut il, &[0x28], 0x0A00_00F5);
    il.push(0x2A);

    // The caller (method 1, `run`'s entry) is the runtime's own: false, nothing made.
    arena.runtime_methods.insert(MethodId(1));
    assert_eq!(run(&mut arena, body(il.clone(), 0), vec![]), Ok(Some(Value::I32(0))));
    assert!(arena.placeholder_calls.is_empty());

    // The same call from code that is not: the program answers.
    arena.runtime_methods.clear();
    arena.placeholder_results.push(Made::Returned(Some(Value::I32(1))));
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(1))));
    assert_eq!(arena.placeholder_calls.len(), 1);

    // Asked directly, with no caller at all -- even with every method marked the runtime's.
    arena.runtime_methods.insert(MethodId(1));
    arena.placeholder_results.push(Made::Returned(Some(Value::I32(1))));
    assert_eq!(run(&mut arena, getter, vec![]), Ok(Some(Value::I32(1))));
    assert_eq!(arena.placeholder_calls.len(), 2);

    // CoreLib's own shape, `get => IsHardwareAccelerated;`, asked straight from the
    // expression: the getter is its own caller, and the runtime's code, and still not the
    // asker -- found live (it answered `false` where the program says `true`).
    let mut arena = Arena::new();
    arena.map_token(Token(0x0A00_00F6), Resolved::Method(MethodId(1)));
    arena.jit_intrinsics.insert(MethodId(1), JitIntrinsic::NotHardwareAccelerated);
    arena.runtime_methods.insert(MethodId(1));
    arena.placeholder_results.push(Made::Returned(Some(Value::I32(1))));
    let mut calls_itself = Vec::new();
    tok(&mut calls_itself, &[0x28], 0x0A00_00F6);
    calls_itself.push(0x2A);
    assert_eq!(run(&mut arena, body(calls_itself, 0), vec![]), Ok(Some(Value::I32(1))));
    assert_eq!(arena.placeholder_calls.len(), 1);
    assert!(arena.call_outs.is_empty());
}

// ---------------------------------------------------- delegates interpreted code makes
//
// `ldftn`/`ldvirtftn` and `newobj` of a delegate type (2026-10-31): the delegate is made in the
// interpreter's own heap over the method the function pointer names, `Invoke` on it interprets
// that method, and it never reaches the program. What a capturing lambda, a method group and
// LINQ's own `CombinePredicates` and `EnumerableSorter.QuickSort` compile to.

const DELEGATE: TypeId = TypeId(20);

/// `class_arena()` plus: an instance method `10` of the class (`f1 + x`), a static `12` (`x *
/// 3`), a delegate type whose runtime-provided constructor is `11` (token `0x0A000011`), its
/// `Invoke(int)` (token `0x0A000012`), and `ldftn` tokens `0x0600000A`/`0x0600000C`.
fn delegate_arena() -> Arena {
    let mut arena = class_arena();
    // closure method: ldarg.0; ldfld f1; ldarg.1; add; ret
    let mut il = vec![0x02];
    tok(&mut il, &[0x7B], 0x0400_0001);
    il.extend_from_slice(&[0x03, 0x58, 0x2A]);
    arena.define(MethodId(10), Body { arguments: vec![TypeId(0); 2], ..body(il, 0) });
    arena.map_token(Token(0x0600_000A), Resolved::Method(MethodId(10)));
    // static: ldarg.0; ldc.i4.3; mul; ret
    arena.define(MethodId(12), Body { arguments: vec![TypeId(0)], ..body(vec![0x02, 0x19, 0x5A, 0x2A], 0) });
    arena.map_token(Token(0x0600_000C), Resolved::Method(MethodId(12)));
    // The delegate's constructor: (this, object, native int), no IL -- the runtime's.
    arena.define(MethodId(11), Body { arguments: vec![TypeId(0); 3], ..body(vec![], 0) });
    arena.delegate_ctors.insert(MethodId(11), DELEGATE);
    arena.map_token(Token(0x0A00_0011), Resolved::Method(MethodId(11)));
    arena.map_token(Token(0x0A00_0012), Resolved::DelegateInvoke { arguments: 2, returns_value: true });
    arena
}

/// `ldftn <method>; newobj <delegate ctor>`, after whatever pushed the target.
fn make_delegate(il: &mut Vec<u8>, method: u32) {
    tok(il, &[0xFE, 0x06], method);
    tok(il, &[0x73], 0x0A00_0011);
}

/// A delegate closed over an object the evaluation built (the closure a capturing lambda
/// compiles to), and one over a static method with a null target: `Invoke` interprets the
/// method -- the target as `this` for the first, nothing for the second -- and nothing is
/// asked of the program or of the expression's own lambdas.
#[test]
fn a_delegate_interpreted_code_makes_is_invoked_by_interpreting_its_method() {
    let mut arena = delegate_arena();
    // ldc.i4.s 40; newobj Class(int); ldftn closure; newobj D; ldc.i4.2; callvirt Invoke; ret
    let mut il = vec![0x1F, 40];
    tok(&mut il, &[0x73], 0x0A00_0003);
    make_delegate(&mut il, 0x0600_000A);
    il.push(0x18);
    tok(&mut il, &[0x6F], 0x0A00_0012);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(42))));
    // ldnull; ldftn static; newobj D; ldc.i4.5; callvirt Invoke; ret
    let mut il = vec![0x14];
    make_delegate(&mut il, 0x0600_000C);
    il.push(0x1B);
    tok(&mut il, &[0x6F], 0x0A00_0012);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(15))));
    assert!(arena.call_outs.is_empty() && arena.delegate_invocations.is_empty() && arena.placeholder_calls.is_empty());
}

/// `ldvirtftn` dispatches on the object's runtime type before the delegate is made, as
/// III.4.18 says: the override, not the declaration the token names.
#[test]
fn ldvirtftn_takes_the_override_the_built_object_provides() {
    let mut arena = delegate_arena();
    // base: ldc.i4.1; ret -- override: ldc.i4.2; ret
    arena.define(MethodId(13), Body { arguments: vec![TypeId(0)], ..body(vec![0x17, 0x2A], 0) });
    arena.define(MethodId(14), Body { arguments: vec![TypeId(0)], ..body(vec![0x18, 0x2A], 0) });
    arena.map_token(Token(0x0A00_000D), Resolved::Method(MethodId(13)));
    arena.overrides.insert((MethodId(13), CLASS), MethodId(14));
    arena.map_token(Token(0x0A00_0013), Resolved::DelegateInvoke { arguments: 1, returns_value: true });
    // ldc.i4.0; newobj Class(int); dup; ldvirtftn base; newobj D; callvirt Invoke(); ret
    let mut il = vec![0x16];
    tok(&mut il, &[0x73], 0x0A00_0003);
    il.push(0x25);
    tok(&mut il, &[0xFE, 0x07], 0x0A00_000D);
    tok(&mut il, &[0x73], 0x0A00_0011);
    tok(&mut il, &[0x6F], 0x0A00_0013);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(2))));
    // ldnull; ldvirtftn base -- the program's NullReferenceException
    let mut il = vec![0x14];
    tok(&mut il, &[0xFE, 0x07], 0x0A00_000D);
    il.extend_from_slice(&[0x26, 0x16, 0x2A]);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("NullReferenceException"), "{err}");
}

/// A delegate interpreted code made is an object of this evaluation's heap: two `newobj`s are
/// two delegates and one is itself (the CLR's `ceq` on two references, exactly), and none is a
/// lambda the expression wrote -- that lambda was never made by this interpretation.
#[test]
fn a_delegate_interpreted_code_makes_is_compared_by_identity() {
    let mut arena = delegate_arena();
    // ldnull; ldftn; newobj D; stloc.0; ldloc.0; ldloc.0; ceq; ret
    let mut il = vec![0x14];
    make_delegate(&mut il, 0x0600_000C);
    il.extend_from_slice(&[0x0A, 0x06, 0x06, 0xFE, 0x01, 0x2A]);
    assert_eq!(run(&mut arena, body(il, 1), vec![]), Ok(Some(Value::I32(1))));
    // two of them: ldnull; ldftn; newobj; ldnull; ldftn; newobj; ceq; ret
    let mut il = vec![0x14];
    make_delegate(&mut il, 0x0600_000C);
    il.push(0x14);
    make_delegate(&mut il, 0x0600_000C);
    il.extend_from_slice(&[0xFE, 0x01, 0x2A]);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(0))));
    // against the expression's lambda, in both orders: ceq 0, cgt.un 1
    for (lambda_first, compare) in [(false, [0xFE, 0x01]), (true, [0xFE, 0x01]), (false, [0xFE, 0x03])] {
        let mut il = Vec::new();
        if lambda_first {
            il.push(0x02);
        }
        il.push(0x14);
        make_delegate(&mut il, 0x0600_000C);
        if !lambda_first {
            il.push(0x02);
        }
        il.extend_from_slice(&compare);
        il.push(0x2A);
        let expected = if compare[1] == 0x01 { 0 } else { 1 };
        assert_eq!(run(&mut arena, one_argument(il, 0), vec![Value::Lambda(0)]), Ok(Some(Value::I32(expected))), "lambda first: {lambda_first}");
    }
}

/// It is never handed to the program: a method with no IL body (a func-eval) or a placeholder
/// run itself would be given an object only this evaluation has, so the call is refused by
/// name before anything is asked of the program; and it has no fields a body could read.
#[test]
fn a_delegate_interpreted_code_makes_is_never_handed_to_the_program() {
    let mut arena = delegate_arena();
    arena.call_out_results.push(Value::I32(1));
    arena.define(MethodId(15), Body { arguments: vec![TypeId(0)], ..body(vec![], 0) });
    arena.map_token(Token(0x0A00_000F), Resolved::Method(MethodId(15)));
    let mut placeholder = body(vec![0x14, 0x7A], 0);
    placeholder.arguments = vec![TypeId(0)];
    placeholder.placeholder = Some("the IL body of 'P' is a placeholder".to_string());
    arena.define(MethodId(16), placeholder);
    arena.map_token(Token(0x0A00_0010), Resolved::Method(MethodId(16)));
    arena.placeholder_results.push(Made::Returned(Some(Value::I32(1))));
    for callee in [0x0A00_000F, 0x0A00_0010] {
        // ldnull; ldftn; newobj D; call <callee>; ret
        let mut il = vec![0x14];
        make_delegate(&mut il, 0x0600_000C);
        tok(&mut il, &[0x28], callee);
        il.push(0x2A);
        let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
        assert!(err.contains("a delegate that exists only in this evaluation and is never handed to the program"), "{err}");
    }
    assert!(arena.call_outs.is_empty() && arena.placeholder_calls.is_empty());
    // ldnull; ldftn; newobj D; ldfld f1; ret
    let mut il = vec![0x14];
    make_delegate(&mut il, 0x0600_000C);
    tok(&mut il, &[0x7B], 0x0400_0001);
    il.push(0x2A);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("reading a field of a delegate this evaluation made"), "{err}");
}

// ------------------------------------------------------------------ exception clauses

fn region(kind: HandlerKind, try_offset: u32, try_length: u32, handler_offset: u32, handler_length: u32) -> ExceptionRegion {
    ExceptionRegion {
        kind,
        try_offset,
        try_length,
        handler_offset,
        handler_length,
        class_token: (kind == HandlerKind::Catch).then_some(Token(0x0100_0001)),
        filter_offset: None,
    }
}

/// `loc = loc * 10 + digit`, then `endfinally`: eight bytes, so a test can read the order
/// handlers ran in off the digits of the answer.
fn append_digit(il: &mut Vec<u8>, digit: u8) {
    // ldloc.0; ldc.i4.s 10; mul; ldc.i4.<digit>; add; stloc.0; endfinally
    il.extend_from_slice(&[0x06, 0x1F, 0x0A, 0x5A, 0x16 + digit, 0x58, 0x0A, 0xDC]);
}

#[test]
fn leave_runs_the_finally_it_leaves_and_then_jumps() {
    // 0: ldc.i4.1; stloc.0
    // 2: try { leave.s 12 }
    // 4: finally { loc = loc * 10 + 2 }
    // 12: ldloc.0; ret
    let mut il = vec![0x17, 0x0A, 0xDE, 0x08];
    append_digit(&mut il, 2);
    il.extend_from_slice(&[0x06, 0x2A]);
    let mut b = body(il, 1);
    b.exception_regions = vec![region(HandlerKind::Finally, 2, 2, 4, 8)];
    let mut arena = Arena::new();
    assert_eq!(run(&mut arena, b, vec![]), Ok(Some(Value::I32(12))));
}

/// Two blocks left at once run inner then outer, whatever order the table lists them in.
#[test]
fn a_leave_out_of_two_blocks_runs_the_inner_finally_first() {
    // 0: ldc.i4.1; stloc.0
    // 2: try { try { leave.s 20 } finally { *10 + 2 } } finally { *10 + 3 }
    // 20: ldloc.0; ret
    let mut il = vec![0x17, 0x0A, 0xDE, 0x10];
    append_digit(&mut il, 2);
    append_digit(&mut il, 3);
    il.extend_from_slice(&[0x06, 0x2A]);
    let mut b = body(il, 1);
    b.exception_regions = vec![region(HandlerKind::Finally, 2, 10, 12, 8), region(HandlerKind::Finally, 2, 2, 4, 8)];
    let mut arena = Arena::new();
    assert_eq!(run(&mut arena, b, vec![]), Ok(Some(Value::I32(123))));
}

/// A `leave` whose target is still inside an outer block runs only the inner block's
/// handler -- the shape of every `using` inside a `foreach`. Were the outer handler run by
/// the first `leave` as well, it would run twice and the answer would be 1233.
#[test]
fn a_leave_that_stays_inside_the_outer_block_does_not_run_its_finally() {
    // 0: ldc.i4.1; stloc.0
    // 2: try { try { leave.s 12 } finally { *10 + 2 }  12: leave.s 22 } finally { *10 + 3 }
    // 22: ldloc.0; ret
    let mut il = vec![0x17, 0x0A, 0xDE, 0x08];
    append_digit(&mut il, 2);
    il.extend_from_slice(&[0xDE, 0x08]);
    append_digit(&mut il, 3);
    il.extend_from_slice(&[0x06, 0x2A]);
    let mut b = body(il, 1);
    b.exception_regions = vec![region(HandlerKind::Finally, 2, 2, 4, 8), region(HandlerKind::Finally, 2, 12, 14, 8)];
    let mut arena = Arena::new();
    assert_eq!(run(&mut arena, b, vec![]), Ok(Some(Value::I32(123))));
}

/// A `fault` handler runs only for an exception; a `leave` passes it by.
#[test]
fn a_leave_does_not_run_a_fault_handler() {
    let mut il = vec![0x17, 0x0A, 0xDE, 0x08];
    append_digit(&mut il, 2);
    il.extend_from_slice(&[0x06, 0x2A]);
    let mut b = body(il, 1);
    b.exception_regions = vec![region(HandlerKind::Fault, 2, 2, 4, 8)];
    let mut arena = Arena::new();
    assert_eq!(run(&mut arena, b, vec![]), Ok(Some(Value::I32(1))));
}

/// `try { 1 / 0; } finally { *arg = 7; }`, with `arg` pointing at a pinned int: the
/// exception is still the answer, and the handler ran on its way out.
fn unwinding_body(kind: HandlerKind) -> Body {
    // 0: ldc.i4.1; ldc.i4.0; div; pop; leave.s 10
    // 6: ldarg.0; ldc.i4.7; stind.i4; endfinally
    // 10: ldc.i4.0; ret
    let il = vec![0x17, 0x16, 0x5B, 0x26, 0xDE, 0x04, 0x02, 0x1D, 0x54, 0xDC, 0x16, 0x2A];
    let mut b = body(il, 0);
    b.exception_regions = vec![region(kind, 0, 6, 6, 4)];
    b.arguments = vec![TypeId(0)];
    b
}

#[test]
fn an_exception_runs_finally_and_fault_handlers_on_its_way_out() {
    for kind in [HandlerKind::Finally, HandlerKind::Fault] {
        let mut arena = Arena::new();
        arena.define(MethodId(1), unwinding_body(kind));
        let mut interp = Interpreter::new(Budget::default());
        let cell = interp.pin(Value::I32(0));
        let err = interp
            .run(&mut arena, MethodId(1), Default::default(), vec![Value::ByRef(cell.clone())])
            .map_err(|e: ExecError<_>| e.to_string())
            .unwrap_err();
        assert_eq!(err, "the evaluation threw System.DivideByZeroException", "{kind:?}");
        assert_eq!(interp.pinned(&cell), Some(&Value::I32(7)), "{kind:?}: the handler did not run");
    }
}

/// A handler that throws replaces the exception it was running for.
#[test]
fn a_finally_that_throws_replaces_the_exception() {
    // 0: ldc.i4.1; ldc.i4.0; div; pop; leave.s 11
    // 6: ldc.i4.m1; conv.ovf.u4; pop; endfinally
    // 10: nop  11: ldc.i4.0; ret
    let il = vec![0x17, 0x16, 0x5B, 0x26, 0xDE, 0x05, 0x15, 0xB8, 0x26, 0xDC, 0x00, 0x16, 0x2A];
    let mut b = body(il, 0);
    b.exception_regions = vec![region(HandlerKind::Finally, 0, 6, 6, 4)];
    let mut arena = Arena::new();
    assert_eq!(run(&mut arena, b, vec![]), Err("the evaluation threw System.OverflowException".to_string()));
}

/// **The safety rule.** A callee throws, and its caller called it inside a `try` with a
/// `catch` (or a filter): the program would catch the exception and go on, so "the
/// evaluation threw" is not the answer. It is refused, naming the frame whose handler did
/// not run.
#[test]
fn an_exception_a_catch_would_see_is_refused_not_reported() {
    let mut arena = Arena::new();
    // M2: 1 / 0
    arena.define(MethodId(2), body(vec![0x17, 0x16, 0x5B, 0x2A], 0));
    arena.map_token(Token(0x0600_0002), Resolved::Method(MethodId(2)));
    // 0: call M2; pop; leave.s 11      -- try 0..8
    // 8: pop; leave.s 11               -- handler 8..11
    // 11: ldc.i4.0; ret
    let mut il = Vec::new();
    tok(&mut il, &[0x28], 0x0600_0002);
    il.extend_from_slice(&[0x26, 0xDE, 0x03, 0x26, 0xDE, 0x00, 0x16, 0x2A]);
    for kind in [HandlerKind::Catch, HandlerKind::Filter] {
        let mut b = body(il.clone(), 0);
        b.exception_regions = vec![region(kind, 0, 8, 8, 3)];
        let err = run(&mut arena, b, vec![]).unwrap_err();
        assert!(err.contains("would have handled this"), "{kind:?}: {err}");
        assert!(err.contains("System.DivideByZeroException"), "{kind:?}: {err}");
        assert!(err.contains("method 0x00000001"), "{kind:?}: the frame with the handler is named: {err}");
        assert!(!err.starts_with("the evaluation threw System"), "{kind:?}: {err}");
    }
}

/// A `finally` between the throw and the `catch` does not run first: the CLR finds the
/// handler before it unwinds anything, and so does the interpreter.
#[test]
fn a_catch_further_out_is_found_before_any_finally_runs() {
    let mut arena = Arena::new();
    arena.define(MethodId(2), unwinding_body(HandlerKind::Finally));
    arena.map_token(Token(0x0600_0002), Resolved::Method(MethodId(2)));
    // 0: ldarg.0; call M2; pop; leave.s 12   -- try 0..9
    // 9: pop; leave.s 12                     -- catch 9..12
    // 12: ldc.i4.0; ret
    let mut il = vec![0x02];
    tok(&mut il, &[0x28], 0x0600_0002);
    il.extend_from_slice(&[0x26, 0xDE, 0x03, 0x26, 0xDE, 0x00, 0x16, 0x2A]);
    let mut b = body(il, 0);
    b.exception_regions = vec![region(HandlerKind::Catch, 0, 9, 9, 3)];
    b.arguments = vec![TypeId(0)];
    arena.define(MethodId(1), b);
    let mut interp = Interpreter::new(Budget::default());
    let cell = interp.pin(Value::I32(0));
    let err = interp
        .run(&mut arena, MethodId(1), Default::default(), vec![Value::ByRef(cell.clone())])
        .map_err(|e: ExecError<_>| e.to_string())
        .unwrap_err();
    assert!(err.contains("would have handled this"), "{err}");
    assert_eq!(interp.pinned(&cell), Some(&Value::I32(0)), "the callee's finally ran before the catch was found");
}

/// A lambda's failure reaches the interpreter as the implementation's own error, which
/// cannot be told from a throw; under a live `catch` it is refused, and the implementation's
/// sentence is kept. With no `catch` anywhere it is passed on unchanged.
#[test]
fn a_lambda_that_fails_under_a_catch_is_refused_and_says_what_failed() {
    let mut arena = Arena::new();
    arena.map_token(Token(0x0A000001), Resolved::DelegateInvoke { arguments: 2, returns_value: true });
    // Nothing staged, so the arena's `invoke_delegate` fails.
    let plain = run(&mut arena, invoke_body(), vec![Value::Lambda(0), Value::I32(1)]).unwrap_err();
    assert_eq!(plain, "no delegate result staged");

    // 0: ldarg.0; ldarg.1; callvirt Invoke; pop; leave.s 13   -- try 0..10
    // 10: pop; leave.s 13                                      -- catch 10..13
    // 13: ldc.i4.0; ret
    let il = vec![0x02, 0x03, 0x6F, 0x01, 0x00, 0x00, 0x0A, 0x26, 0xDE, 0x03, 0x26, 0xDE, 0x00, 0x16, 0x2A];
    let mut b = Body { arguments: vec![TypeId(0); 2], ..body(il, 0) };
    b.exception_regions = vec![region(HandlerKind::Catch, 0, 10, 10, 3)];
    let err = run(&mut arena, b, vec![Value::Lambda(0), Value::I32(1)]).unwrap_err();
    assert!(err.starts_with("the lambda failed inside a try block"), "{err}");
    assert!(err.ends_with("no delegate result staged"), "{err}");
}

// ------------------------------------------------------------------ calls made in the debuggee

/// A JIT placeholder that no admitted intrinsic answers: one argument, a body that throws.
fn bare_placeholder(arena: &mut Arena) -> Token {
    let token = Token(0x0A00_00F2);
    arena.map_token(token, Resolved::Method(MethodId(2)));
    let mut callee = body(vec![0x14, 0x7A], 0);
    callee.arguments = vec![TypeId(0)];
    callee.placeholder = Some("the IL body of 'Placeholder' is a placeholder".to_string());
    arena.define(MethodId(2), callee);
    token
}

/// `EVALUATOR.md` section 8 question 10, step 1: a placeholder is offered to the
/// implementation before it is refused, with the arguments the call was given, and what it
/// made in the debuggee is the call's value. The throwing body never runs.
#[test]
fn a_placeholder_the_implementation_makes_answers_the_call() {
    let mut arena = Arena::new();
    let token = bare_placeholder(&mut arena);
    arena.placeholder_results.push(Made::Returned(Some(Value::I32(1))));
    // ldc.i4.3; call P; ret
    let mut il = vec![0x19];
    tok(&mut il, &[0x28], token.0);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(1))));
    assert_eq!(arena.placeholder_calls, vec![(MethodId(2), vec![Value::I32(3)])]);
    assert!(arena.call_outs.is_empty(), "a placeholder is not a call with no IL");
}

/// Not made: the placeholder's own sentence, word for word as before the hook existed.
#[test]
fn a_placeholder_the_implementation_does_not_make_is_refused_as_before() {
    let mut arena = Arena::new();
    let token = bare_placeholder(&mut arena);
    let mut il = vec![0x19];
    tok(&mut il, &[0x28], token.0);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Err("the IL body of 'Placeholder' is a placeholder".to_string()));
    assert_eq!(arena.placeholder_calls.len(), 1);
}

/// The other kind of placeholder, a body that calls itself unchanged
/// (`RuntimeHelpers.GetMethodTable`), is offered at the point the interpreter recognises it.
#[test]
fn a_body_that_calls_itself_is_offered_as_a_placeholder() {
    let mut arena = Arena::new();
    let mut il = vec![0x02, 0x28];
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.push(0x2A);
    arena.map_token(Token(0x0A00_0001), Resolved::Method(MethodId(1)));
    arena.placeholder_results.push(Made::Returned(Some(Value::NativeInt(0x1000))));
    let mut entry = body(il, 0);
    entry.arguments = vec![TypeId(0)];
    let out = run(&mut arena, entry, vec![Value::Obj(cil::Ref(7))]);
    assert_eq!(out, Ok(Some(Value::NativeInt(0x1000))));
    assert_eq!(arena.placeholder_calls, vec![(MethodId(1), vec![Value::Obj(cil::Ref(7))])]);
}

/// A call made in the debuggee that threw: the exception is thrown on at the call site, so
/// it carries its type out of the evaluation...
#[test]
fn a_made_call_that_threw_throws_at_the_call_site() {
    let mut arena = Arena::new();
    let token = bare_placeholder(&mut arena);
    arena.placeholder_results.push(Made::Threw { exception: cil::Ref(9), type_name: "System.InvalidOperationException".into() });
    let mut il = vec![0x19];
    tok(&mut il, &[0x28], token.0);
    il.push(0x2A);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Err("the evaluation threw System.InvalidOperationException".to_string()));
}

/// ...and a `catch` around the call is the catch rule's, exactly as for an exception the
/// interpreted code raised itself: the program would have handled it, so it is refused.
#[test]
fn a_made_call_that_threw_inside_a_try_with_a_catch_is_refused_by_the_catch_rule() {
    let mut arena = Arena::new();
    let token = bare_placeholder(&mut arena);
    arena.placeholder_results.push(Made::Threw { exception: cil::Ref(9), type_name: "System.InvalidOperationException".into() });
    // 0: ldc.i4.3; 1: call P; 6: pop; 7: leave.s +3 (to 12)
    // 9: pop; 10: leave.s +0 (to 12) -- the catch handler
    // 12: ldc.i4.0; ret
    let mut il = vec![0x19];
    tok(&mut il, &[0x28], token.0);
    il.extend_from_slice(&[0x26, 0xDE, 0x03, 0x26, 0xDE, 0x00, 0x16, 0x2A]);
    let mut b = body(il, 0);
    b.exception_regions = vec![region(HandlerKind::Catch, 0, 9, 9, 3)];
    let err = run(&mut arena, b, vec![]).unwrap_err();
    assert!(err.starts_with("the program would have handled this: System.InvalidOperationException was thrown inside a try block"), "{err}");
}

// ------------------------------------------------------------------ escalation (step 3)

/// `mid(x) => Placeholder(x)`, called by the entry frame as `mid(7)`: three frames, the
/// innermost refused, for the escalation tests below. `mid` is method 5.
fn escalation_arena() -> (Arena, Body) {
    let mut arena = Arena::new();
    let placeholder = bare_placeholder(&mut arena);
    let mid_token = Token(0x0A00_0005);
    arena.map_token(mid_token, Resolved::Method(MethodId(5)));
    // mid: ldarg.0; call Placeholder; ret
    let mut mid_il = vec![0x02];
    tok(&mut mid_il, &[0x28], placeholder.0);
    mid_il.push(0x2A);
    let mut mid = body(mid_il, 0);
    mid.arguments = vec![TypeId(0)];
    arena.define(MethodId(5), mid);
    // entry: ldc.i4.7; call mid; ret
    let mut il = vec![0x1D];
    tok(&mut il, &[0x28], mid_token.0);
    il.push(0x2A);
    (arena, body(il, 0))
}

/// `EVALUATOR.md` section 8 question 10, step 3: a refusal is offered frame by frame,
/// innermost first, with each frame's own arguments, and the first frame the implementation
/// takes is the nearest enclosing one it can make. The refusal itself is unchanged -- the
/// call is made between runs -- and the next run answers that frame whole at its entry,
/// without interpreting its body (the placeholder is not reached again).
#[test]
fn a_refusal_escalates_to_the_nearest_frame_the_implementation_can_make() {
    let (mut arena, entry) = escalation_arena();
    arena.escalatable = vec![MethodId(5), MethodId(1)];
    let first = run(&mut arena, entry.clone(), vec![]);
    assert_eq!(first, Err("the IL body of 'Placeholder' is a placeholder".to_string()));
    let offered: Vec<(MethodId, Vec<Value>)> = arena.offered.iter().map(|(_, m, a, _)| (*m, a.clone())).collect();
    assert_eq!(offered, vec![(MethodId(5), vec![Value::I32(7)]), (MethodId(1), vec![])], "innermost first, each with its arguments");
    assert_eq!(arena.escalated, vec![MethodId(5)], "the nearest enclosing frame, not the outermost");

    arena.frame_answers.insert(MethodId(5), Made::Returned(Some(Value::I32(42))));
    let calls = arena.placeholder_calls.len();
    assert_eq!(run(&mut arena, entry, vec![]), Ok(Some(Value::I32(42))));
    assert_eq!(arena.placeholder_calls.len(), calls, "the escalated frame's body is not interpreted again");
}

/// A frame the implementation will not make (an argument it cannot hand to the program, in
/// the engine) is passed over, and the next frame out is asked.
#[test]
fn a_frame_the_implementation_cannot_make_is_passed_over() {
    let (mut arena, entry) = escalation_arena();
    arena.escalatable = vec![MethodId(1)];
    run(&mut arena, entry, vec![]).unwrap_err();
    assert_eq!(arena.offered.len(), 2);
    assert_eq!(arena.escalated, vec![MethodId(1)]);
}

/// Nothing is offered where the implementation enters no frame with a mark (`never`), and a
/// throw is an answer, not a refusal: never offered.
#[test]
fn a_throw_is_not_escalated_and_nothing_is_offered_without_a_mark() {
    let (mut arena, entry) = escalation_arena();
    assert_eq!(run(&mut arena, entry.clone(), vec![]), Err("the IL body of 'Placeholder' is a placeholder".to_string()));
    assert!(arena.offered.is_empty(), "escalation off: nothing offered, the sentence word for word");

    let (mut arena, entry) = escalation_arena();
    arena.escalatable = vec![MethodId(5), MethodId(1)];
    arena.placeholder_results.push(Made::Threw { exception: cil::Ref(9), type_name: "System.InvalidOperationException".into() });
    assert_eq!(run(&mut arena, entry, vec![]), Err("the evaluation threw System.InvalidOperationException".to_string()));
    assert!(arena.offered.is_empty());
}

/// A frame that stored into the program is offered with the store named, and the
/// implementation's refusal of it replaces the original and ends the offers: no frame
/// enclosing a store is made in its place.
#[test]
fn a_frame_that_stores_into_the_program_is_offered_with_the_store_and_settles() {
    let mut arena = Arena::new();
    arena.read_only = true;
    let field = FieldId(3);
    let obj = arena.object(&[(field, Value::I32(0))]);
    let mid_token = Token(0x0A00_0005);
    arena.map_token(mid_token, Resolved::Method(MethodId(5)));
    arena.map_token(Token(0x0400_0003), Resolved::Field(field));
    // mid: ldarg.0; ldc.i4.1; stfld F; ldc.i4.0; ret
    let mut mid_il = vec![0x02, 0x17];
    tok(&mut mid_il, &[0x7D], 0x0400_0003);
    mid_il.extend_from_slice(&[0x16, 0x2A]);
    let mut mid = body(mid_il, 0);
    mid.arguments = vec![TypeId(0)];
    arena.define(MethodId(5), mid);
    // entry: ldarg.0; call mid; ret
    let mut il = vec![0x02];
    tok(&mut il, &[0x28], mid_token.0);
    il.push(0x2A);
    let mut entry = body(il, 0);
    entry.arguments = vec![TypeId(0)];
    arena.escalatable = vec![MethodId(5), MethodId(1)];
    let err = run(&mut arena, entry, vec![Value::Obj(obj)]).unwrap_err();
    assert_eq!(err, "method 5 writes to the program (a store to 'field 3')");
    assert_eq!(arena.offered.len(), 1, "settled: the entry frame is not offered after the refusal was replaced");
    assert!(arena.escalated.is_empty());
}

/// Under the catch rule only the catching frame and its callers are offered: making the
/// frame that threw would throw the same exception in the program.
#[test]
fn under_the_catch_rule_only_the_catching_frame_and_outward_are_offered() {
    let (mut arena, _) = escalation_arena();
    arena.escalatable = vec![MethodId(5), MethodId(1)];
    arena.placeholder_results.push(Made::Threw { exception: cil::Ref(9), type_name: "System.InvalidOperationException".into() });
    // 0: ldc.i4.7; 1: call mid; 6: pop; 7: leave.s +3 (to 12); 9: pop; 10: leave.s +0;
    // 12: ldc.i4.0; ret -- the call inside a try with a catch
    let mut il = vec![0x1D];
    tok(&mut il, &[0x28], 0x0A00_0005);
    il.extend_from_slice(&[0x26, 0xDE, 0x03, 0x26, 0xDE, 0x00, 0x16, 0x2A]);
    let mut entry = body(il, 0);
    entry.exception_regions = vec![region(HandlerKind::Catch, 0, 9, 9, 3)];
    let err = run(&mut arena, entry, vec![]).unwrap_err();
    assert!(err.starts_with("the program would have handled this"), "{err}");
    let offered: Vec<MethodId> = arena.offered.iter().map(|(_, m, _, _)| *m).collect();
    assert_eq!(offered, vec![MethodId(1)], "the frame inside the try is not offered");
    assert_eq!(arena.escalated, vec![MethodId(1)]);
}

/// The entry is a `call` like any other: a method with no IL to interpret -- an `abstract`
/// one, an FCall -- goes to `call_out`, as a nested call's does. Run straight, the empty body
/// was entered and refused as "execution ran past the end of the method body", which a
/// listing's `Attributes (System.Reflection.MethodBase)` row showed (2026-10-20).
#[test]
fn an_entry_with_no_il_is_a_call_out_not_a_run_past_its_end() {
    let mut arena = Arena::new();
    arena.call_out_results.push(Value::I32(6));
    let out = run(&mut arena, body(Vec::new(), 0), vec![]);
    assert_eq!(out, Ok(Some(Value::I32(6))));
    assert_eq!(arena.call_outs.len(), 1);
    assert_eq!(arena.call_outs[0].0, MethodId(1));
}

/// A refusal at an arithmetic or bitwise instruction quotes the instruction: "or on an
/// object reference and a 32-bit integer" read as a sentence that had lost its start.
#[test]
fn a_refused_instruction_is_named_in_quotes() {
    // ldc.i4.1; ldnull; or; ret
    let mut arena = Arena::new();
    let err = run(&mut arena, body(vec![0x17, 0x14, 0x60, 0x2A], 0), vec![]).unwrap_err();
    assert_eq!(err, "'or' on a 32-bit integer and an object reference");
    // ldc.i4.1; ldnull; add; ret
    let mut arena = Arena::new();
    let err = run(&mut arena, body(vec![0x17, 0x14, 0x58, 0x2A], 0), vec![]).unwrap_err();
    assert!(err.starts_with("'add' on a 32-bit integer and an object reference"), "{err}");
}

/// `ceq` of two type handles is the identity of the `RuntimeType` each stands for -- one per
/// type, so the same type is the same object -- which `Memory::same_type` answers for ids
/// it did not intern as one. `Type.op_Equality` starts there, and every `DateTime.ToString()`
/// reaches it through `CultureInfo.GetFormat`; it was refused as "comparing a type handle
/// with a type handle". A handle is never null.
#[test]
fn two_type_handles_compare_by_the_type_they_name() {
    let compare = |first: u32, second: u32| {
        let mut arena = Arena::new();
        arena.map_token(Token(0x0100_0001), Resolved::Type(TypeId(5)));
        arena.map_token(Token(0x0100_0002), Resolved::Type(TypeId(5)));
        arena.map_token(Token(0x0100_0003), Resolved::Type(TypeId(6)));
        // ldtoken a; ldtoken b; ceq; ret
        let mut il = Vec::new();
        tok(&mut il, &[0xD0], first);
        tok(&mut il, &[0xD0], second);
        il.extend_from_slice(&[0xFE, 0x01, 0x2A]);
        run(&mut arena, body(il, 0), vec![])
    };
    assert_eq!(compare(0x0100_0001, 0x0100_0002), Ok(Some(Value::I32(1))));
    assert_eq!(compare(0x0100_0001, 0x0100_0003), Ok(Some(Value::I32(0))));
    // ldtoken a; ldnull; ceq; ret
    let mut arena = Arena::new();
    arena.map_token(Token(0x0100_0001), Resolved::Type(TypeId(5)));
    let mut il = Vec::new();
    tok(&mut il, &[0xD0], 0x0100_0001);
    il.extend_from_slice(&[0x14, 0xFE, 0x01, 0x2A]);
    assert_eq!(run(&mut arena, body(il, 0), vec![]), Ok(Some(Value::I32(0))));
}

/// A `Type` the program holds against a type handle the evaluation holds:
/// `source.GetType() == typeof(TSource[])` in LINQ's `TryGetSpan`. One `RuntimeType` per
/// type, so the object is the handle's object exactly when it names the handle's type
/// (`Memory::type_object`), in either order and under `ceq`, `cgt.un` and `bne.un`. An
/// object the implementation cannot map is refused as before.
#[test]
fn a_program_type_compares_with_a_type_handle_by_the_type_it_names() {
    let compare = |object_first: bool, ty: Option<TypeId>, tail: &[u8]| {
        let mut arena = Arena::new();
        let program_type = arena.object(&[]);
        if let Some(ty) = ty {
            arena.type_objects.insert(program_type, ty);
        }
        arena.map_token(Token(0x0100_0001), Resolved::Type(TypeId(5)));
        let mut il = Vec::new();
        if object_first {
            il.push(0x02); // ldarg.0
            tok(&mut il, &[0xD0], 0x0100_0001);
        } else {
            tok(&mut il, &[0xD0], 0x0100_0001);
            il.push(0x02);
        }
        il.extend_from_slice(tail);
        run(&mut arena, body(il, 0), vec![Value::Obj(program_type)])
    };
    const CEQ: &[u8] = &[0xFE, 0x01, 0x2A];
    const CGT_UN: &[u8] = &[0xFE, 0x03, 0x2A];
    // bne.un +2; ldc.i4.0; ret; ldc.i4.1; ret
    const BNE: &[u8] = &[0x40, 0x02, 0x00, 0x00, 0x00, 0x16, 0x2A, 0x17, 0x2A];
    for first in [true, false] {
        assert_eq!(compare(first, Some(TypeId(5)), CEQ), Ok(Some(Value::I32(1))));
        assert_eq!(compare(first, Some(TypeId(6)), CEQ), Ok(Some(Value::I32(0))));
        assert_eq!(compare(first, Some(TypeId(6)), CGT_UN), Ok(Some(Value::I32(1))));
        assert_eq!(compare(first, Some(TypeId(5)), BNE), Ok(Some(Value::I32(0))));
        assert_eq!(compare(first, Some(TypeId(6)), BNE), Ok(Some(Value::I32(1))));
        let refused = compare(first, None, CEQ).unwrap_err();
        assert!(refused.contains("type handle"), "{refused}");
    }
}

// ---------------------------------------------------------------- localloc (2026-11-13)

/// `ldc.i4.s size; conv.u; localloc; stloc.0`, the head of every test below.
fn stackalloc(size: u8) -> Vec<u8> {
    vec![0x1F, size, 0xE0, 0xFE, 0x0F, 0x0A]
}

fn unzeroed(il: Vec<u8>, locals: usize) -> Body {
    let mut entry = body(il, locals);
    entry.zeroes_localloc = false;
    entry
}

/// A `localloc` block is bytes: what `stind.i4` wrote is read back by `ldind.u1` one byte at
/// a time, little-endian, and by `ldind.i1` with its sign -- the block is the one place the
/// interpreter holds a layout, because a width is all `localloc` is ever given.
#[test]
fn a_localloc_block_is_read_at_the_width_the_instruction_names() {
    let read = |offset: u8, load: u8| {
        // p = localloc 8; *(int*)(p + 4) = 0x81020304; return *(p + offset) at `load`'s width
        let mut il = stackalloc(8);
        il.extend_from_slice(&[0x06, 0x1A, 0x58, 0x20]);
        il.extend_from_slice(&0x8102_0304u32.to_le_bytes());
        il.extend_from_slice(&[0x54, 0x06, 0x1F, offset, 0x58, load, 0x2A]);
        run(&mut Arena::new(), unzeroed(il, 1), vec![])
    };
    assert_eq!(read(4, 0x47), Ok(Some(Value::I32(0x04)))); // ldind.u1
    assert_eq!(read(7, 0x47), Ok(Some(Value::I32(0x81))));
    assert_eq!(read(7, 0x46), Ok(Some(Value::I32(-127)))); // ldind.i1
    assert_eq!(read(4, 0x49), Ok(Some(Value::I32(0x0304)))); // ldind.u2
    assert_eq!(read(4, 0x4A), Ok(Some(Value::I32(0x8102_0304u32 as i32)))); // ldind.i4
}

/// III.3.47: the block is zeroed only where the method's header zeroes locals. Where it does
/// not -- all of CoreLib, `[SkipLocalsInit]` -- a read before any write is whatever the stack
/// held in the program, so it is refused; a byte is known once something has stored it, and
/// a read that covers even one unknown byte is still refused.
#[test]
fn localloc_memory_is_zero_only_where_the_header_says_so() {
    // p = localloc 8; return *(int*)p
    let mut il = stackalloc(8);
    il.extend_from_slice(&[0x06, 0x4A, 0x2A]);
    assert_eq!(run(&mut Arena::new(), body(il.clone(), 1), vec![]), Ok(Some(Value::I32(0))));
    let err = run(&mut Arena::new(), unzeroed(il, 1), vec![]).unwrap_err();
    assert!(err.contains("nothing has written yet"), "{err}");
    // p = localloc 8; *(short*)p = 7; return *(int*)p -- two of the four bytes
    let mut il = stackalloc(8);
    il.extend_from_slice(&[0x06, 0x1D, 0x53, 0x06, 0x4A, 0x2A]);
    let err = run(&mut Arena::new(), unzeroed(il, 1), vec![]).unwrap_err();
    assert!(err.contains("nothing has written yet"), "{err}");
    // ... return *(short*)p -- the two that were
    let mut il = stackalloc(8);
    il.extend_from_slice(&[0x06, 0x1D, 0x53, 0x06, 0x48, 0x2A]);
    assert_eq!(run(&mut Arena::new(), unzeroed(il, 1), vec![]), Ok(Some(Value::I32(7))));
}

/// A pointer into a block moves anywhere from its first byte to one past its last, and no
/// further: one past the end is a pointer (every loop's `end`), a read through it is not the
/// block's memory, and a move beyond either end is refused where it is made.
#[test]
fn a_pointer_into_a_localloc_block_stays_inside_it() {
    let moved = |by: i8, then: &[u8]| {
        // p = localloc 8; q = p + by; ...
        let mut il = stackalloc(8);
        il.extend_from_slice(&[0x06, 0x1F, by as u8, 0x58]);
        il.extend_from_slice(then);
        run(&mut Arena::new(), body(il, 1), vec![])
    };
    // (p + 8) - p, and how p + 8 and p compare (`cgt.un`/`clt.un`, what C# emits for pointers)
    assert_eq!(moved(8, &[0x06, 0x59, 0x2A]), Ok(Some(Value::NativeInt(8))));
    assert_eq!(moved(8, &[0x06, 0xFE, 0x03, 0x2A]), Ok(Some(Value::I32(1))));
    assert_eq!(moved(8, &[0x06, 0xFE, 0x05, 0x2A]), Ok(Some(Value::I32(0))));
    assert_eq!(moved(0, &[0x06, 0xFE, 0x01, 0x2A]), Ok(Some(Value::I32(1))));
    let err = moved(8, &[0x47, 0x2A]).unwrap_err();
    assert!(err.contains("runs past the end of the stackalloc block"), "{err}");
    let err = moved(6, &[0x4A, 0x2A]).unwrap_err();
    assert!(err.contains("runs past the end of the stackalloc block"), "{err}");
    let err = moved(9, &[0x26, 0x16, 0x2A]).unwrap_err();
    assert!(err.contains("leaves the stackalloc block"), "{err}");
    let err = moved(-1, &[0x26, 0x16, 0x2A]).unwrap_err();
    assert!(err.contains("leaves the stackalloc block"), "{err}");
}

/// The pointer is not a number. `conv.u` leaves it the pointer it is (C# emits it between
/// `localloc` and every use); a conversion to an integer type, arithmetic on it as one, and
/// an ordering against a pointer into another block all need an address, and are refused.
#[test]
fn a_localloc_pointer_has_no_address() {
    let after = |then: &[u8]| {
        let mut il = stackalloc(8);
        il.push(0x06);
        il.extend_from_slice(then);
        run(&mut Arena::new(), body(il, 2), vec![])
    };
    // conv.u; ldc.i4.5; stind.i1; ldloc.0; conv.i; ldind.u1
    assert_eq!(after(&[0xE0, 0x1B, 0x52, 0x06, 0xD3, 0x47, 0x2A]), Ok(Some(Value::I32(5))));
    let err = after(&[0x6E, 0x2A]).unwrap_err(); // conv.u8
    assert!(err.contains("has no address"), "{err}");
    let err = after(&[0x19, 0x5F, 0x2A]).unwrap_err(); // ldc.i4.3; and
    assert!(err.contains("as though it were a number"), "{err}");
    let err = after(&[0x18, 0x5A, 0x2A]).unwrap_err(); // ldc.i4.2; mul
    assert!(err.contains("as though it were a number"), "{err}");
    // a second block, then p < q
    let err = after(&[0x1A, 0xE0, 0xFE, 0x0F, 0xFE, 0x05, 0x2A]).unwrap_err();
    assert!(err.contains("ordering two pointers"), "{err}");
    // ... and p == q, which two blocks never are
    assert_eq!(after(&[0x1A, 0xE0, 0xFE, 0x0F, 0xFE, 0x01, 0x2A]), Ok(Some(Value::I32(0))));
}

/// A block dies with the frame that made it: a pointer the method returned is a pointer into
/// memory the program has reused, and is not followed. And a block of zero bytes is not
/// made: III.3.47 leaves its pointer unspecified.
#[test]
fn a_localloc_pointer_does_not_outlive_its_frame() {
    let mut arena = Arena::new();
    arena.map_token(Token(0x0600_0002), Resolved::Method(MethodId(2)));
    // p = localloc 4; *(int*)p = 5; return p
    arena.define(MethodId(2), body(vec![0x1A, 0xE0, 0xFE, 0x0F, 0x25, 0x1B, 0x54, 0x2A], 0));
    // return *(int*)Leak()
    let mut il = Vec::new();
    tok(&mut il, &[0x28], 0x0600_0002);
    il.extend_from_slice(&[0x4A, 0x2A]);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("a method that has already returned"), "{err}");
    // the same block read inside the frame that made it
    let read = vec![0x1A, 0xE0, 0xFE, 0x0F, 0x25, 0x1B, 0x54, 0x16, 0x2A];
    assert!(run(&mut Arena::new(), body(read, 0), vec![]).is_ok());
    let err = run(&mut Arena::new(), body(vec![0x16, 0xE0, 0xFE, 0x0F, 0x2A], 0), vec![]).unwrap_err();
    assert!(err.contains("localloc of zero bytes"), "{err}");
}

/// Only a number is stored in a block: a reference has no bytes the interpreter holds, and a
/// pointer the evaluation holds has no address to write there.
#[test]
fn only_a_number_is_stored_in_a_localloc_block() {
    let store = |value: &[u8], op: u8| {
        let mut il = stackalloc(8);
        il.push(0x06);
        il.extend_from_slice(value);
        il.extend_from_slice(&[op, 0x16, 0x2A]);
        run(&mut Arena::new(), body(il, 1), vec![])
    };
    assert!(store(&[0x1B], 0x54).is_ok()); // ldc.i4.5; stind.i4
    let err = store(&[0x14], 0x51).unwrap_err(); // ldnull; stind.ref
    assert!(err.contains("object reference"), "{err}");
    let err = store(&[0x06], 0xDF).unwrap_err(); // the pointer itself; stind.i
    assert!(err.contains("storing a pointer the evaluation holds"), "{err}");
}
