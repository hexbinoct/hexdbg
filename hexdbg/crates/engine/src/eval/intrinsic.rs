//! Methods answered in *our* process instead of the debuggee's.
//!
//! M2b ran into this from three directions at once — `Person.Full`, `Exception.StackTrace`,
//! `Exception.Source` — and they all reduce to one sentence: **`String.Concat`'s whole job
//! is to allocate.** The interpreter does not allocate, so no amount of adding opcodes
//! reaches it, and func-evaling it gives up the argument this phase exists to make. The
//! third way is to recognise the method and compute the answer here, which is exactly what
//! `fold` already does for `"test" + ""`.
//!
//! **The rule, so this file cannot grow into a second CoreLib.** A method belongs here only
//! if its result is a pure function of values already in hand, fixed by the C# language or
//! by a documented BCL contract that does not vary with program state. Four families
//! qualify and nothing else has been let in:
//!
//! * **`ToString()` on a primitive.** The BCL's own contract, and the one a watch window
//!   asks for constantly. Note it is *not* the value column's rendering: `bool.ToString()`
//!   is `"True"` where the value column shows `true`, and `char.ToString()` is `"c"` where
//!   the value column shows `99 'c'`. Following the renderer here would have been the
//!   plausible wrong answer.
//! * **`String.Concat` of strings**, which is `+` on strings under another name.
//! * **`Object.ToString()`**, which the BCL documents as the runtime type's name, and which
//!   we can answer because we can see that type. A generic type is handed back rather than
//!   guessed at: `Type.ToString()` spells one `` List`1[System.Int32] `` and this engine
//!   spells it `List<int>`, and inventing a third spelling would be worse than refusing.
//! * **Type identity of a value the interpretation holds** (decided by the user 2026-10-25,
//!   `EVALUATOR.md` section 8, the LINQ intermediates entry): `Object.GetType()` on an object
//!   the interpretation *built* is the type it built it as, a type handle compared by identity
//!   with `typeof` -- and nothing wider: not a program object's `GetType()`, not reflection over
//!   the type value. It lives with the interpreter (`cil::JitIntrinsic::BuiltType`), because
//!   only the interpreter can see the objects it built.
//!
//! **What is deliberately *not* here**, with the reason, because each looks tempting:
//! `int.Parse` and `string.Format` (culture), `DateTime.Now` and `Environment.TickCount`
//! (program state), `string.Equals` (reachable by interpreting real IL, so it needs no
//! shortcut), and every `Math.*` (likewise, and an intrinsic would drift from the runtime's
//! own rounding).
//!
//! **The culture question, answered rather than ignored.** `int.ToString()` is formally
//! culture-sensitive — a negative sign and digit shapes come from `CultureInfo.CurrentCulture`,
//! which lives in the debuggee and which reading would be a func-eval. We format invariantly.
//! For every culture the corpus and every debugger UI actually runs under this is the same
//! string; under a culture that overrides `NegativeSign` it would not be, and that is a
//! named divergence rather than a hidden one.

use super::decimal::Decimal;
use super::primitive::{CsType, CsValue};
use crate::values;

/// `ToString()` on a C# primitive, as the BCL defines it.
///
/// Deliberately not [`values::describe`]'s rendering — see the module comment: two of these
/// differ, and following the renderer would be the plausible wrong answer.
pub fn primitive_to_string(value: &CsValue) -> Option<String> {
    Some(match value {
        // `Boolean.ToString()` returns the literals `"True"` and `"False"`, capitalised,
        // which is `bool.TrueString`. The value column shows C#'s `true`.
        CsValue::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        // `Char.ToString()` is the one character. The value column shows `99 'c'`, because
        // a debugger reader wants the code point; a program calling `ToString()` does not.
        CsValue::Char(c) => char::from_u32(u32::from(*c)).map(String::from).unwrap_or_default(),
        CsValue::SByte(v) => v.to_string(),
        CsValue::Byte(v) => v.to_string(),
        CsValue::Short(v) => v.to_string(),
        CsValue::UShort(v) => v.to_string(),
        CsValue::Int(v) => v.to_string(),
        CsValue::UInt(v) => v.to_string(),
        CsValue::Long(v) => v.to_string(),
        CsValue::ULong(v) => v.to_string(),
        // .NET Core 3.0 changed `float`/`double` formatting to the shortest string that
        // round-trips, which is exactly what `float_text` produces for the value column —
        // so here the two *do* agree, and for a stated reason rather than by luck.
        CsValue::Float(v) => values::float_text(f64::from(*v), true),
        CsValue::Double(v) => values::float_text(*v, false),
        CsValue::Decimal(d) => d.to_string(),
        // `"abc".ToString()` returns the same instance. The receiver is the answer.
        CsValue::String(s) => s.clone(),
        // A null receiver is a `NullReferenceException`, not an empty string, and saying so
        // is the caller's job.
        CsValue::Null => return None,
    })
}

/// The C# type a framework type name denotes, for the `System.Int32::ToString` shape of
/// lookup. A thin wrapper so the call sites read as the question they are asking.
pub fn primitive_named(full_name: &str) -> Option<CsType> {
    CsType::from_framework_name(full_name)
}

/// A stack value read back as the C# primitive a declared type says it is.
///
/// The CLR's evaluation stack widens `bool`, `char`, `byte` and `short` all to int32
/// (III.1.1), so only the declaring type can say which of them a receiver was — the same
/// reason `getter::narrow` exists, and the same table seen from the other end.
pub fn as_primitive(ty: CsType, value: &cil::Value) -> Option<CsValue> {
    let i = value.as_i64();
    let f = value.as_f64();
    Some(match ty {
        CsType::Bool => CsValue::Bool(i? != 0),
        CsType::Char => CsValue::Char(i? as u16),
        CsType::SByte => CsValue::SByte(i? as i8),
        CsType::Byte => CsValue::Byte(i? as u8),
        CsType::Short => CsValue::Short(i? as i16),
        CsType::UShort => CsValue::UShort(i? as u16),
        CsType::Int => CsValue::Int(i? as i32),
        CsType::UInt => CsValue::UInt(i? as u32),
        CsType::Long => CsValue::Long(i?),
        CsType::ULong => CsValue::ULong(i? as u64),
        CsType::Float => CsValue::Float(f? as f32),
        CsType::Double => CsValue::Double(f?),
        // A `decimal` is a struct and never arrives on the interpreter's stack as one of
        // these; the binder reads it through the value layer instead.
        CsType::Decimal | CsType::String | CsType::Null => return None,
    })
}

/// `Decimal` is re-exported so a caller can build one without reaching past this module
/// into the arithmetic.
pub type Dec = Decimal;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_string_follows_the_bcl_and_not_the_value_column() {
        // The two that differ, which is the whole reason this is a separate function.
        assert_eq!(primitive_to_string(&CsValue::Bool(true)).unwrap(), "True");
        assert_eq!(primitive_to_string(&CsValue::Char(99)).unwrap(), "c");
        // And the ones the corpus pins, from netcoredbg's own capture.
        assert_eq!(primitive_to_string(&CsValue::Int(-7)).unwrap(), "-7");
        assert_eq!(primitive_to_string(&CsValue::Float(3.03)).unwrap(), "3.03");
        assert_eq!(primitive_to_string(&CsValue::Double(2.02)).unwrap(), "2.02");
    }

    #[test]
    fn a_null_receiver_has_no_text() {
        assert!(primitive_to_string(&CsValue::Null).is_none());
    }

    #[test]
    fn a_stack_i32_narrows_to_what_the_declared_type_says() {
        // One int32 on the stack, four different C# answers.
        let v = cil::Value::I32(99);
        assert_eq!(as_primitive(CsType::Char, &v), Some(CsValue::Char(99)));
        assert_eq!(as_primitive(CsType::Bool, &v), Some(CsValue::Bool(true)));
        assert_eq!(as_primitive(CsType::Byte, &v), Some(CsValue::Byte(99)));
        assert_eq!(as_primitive(CsType::Int, &v), Some(CsValue::Int(99)));
    }
}
