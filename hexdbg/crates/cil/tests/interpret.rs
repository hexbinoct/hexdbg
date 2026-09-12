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
    // newarr, which M0 does not implement
    let mut il = vec![0x8D];
    il.extend_from_slice(&0x0100_0001u32.to_le_bytes());
    il.push(0x2A);
    let mut arena = Arena::new();
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("not implemented"), "{err}");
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

#[test]
fn calling_another_body_is_m2_and_says_so() {
    // call 0x0A000001
    let mut arena = Arena::new();
    arena.map_token(Token(0x0A00_0001), Resolved::Method(MethodId(2)));
    let mut il = vec![0x28];
    il.extend_from_slice(&0x0A00_0001u32.to_le_bytes());
    il.push(0x2A);
    let err = run(&mut arena, body(il, 0), vec![]).unwrap_err();
    assert!(err.contains("M2"), "{err}");
}
