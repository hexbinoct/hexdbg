//! The interpreter: frames, the evaluation stack, and the loop.
//!
//! It never allocates in the debuggee, never runs a static constructor, never calls native
//! code, and never runs without a budget. Each of those is a refusal with a sentence, not a
//! silent fallback, because the whole reason for interpreting rather than func-evaluating
//! is that a func-eval's side effects are invisible — netcoredbg#238, where expanding an
//! exception runs its lazy getters and changes the object being looked at.

use crate::memory::{Body, Memory, MethodId, Resolved, Token};
use crate::opcode::{decode, ConvTo, Instr};
use crate::value::{Instantiation, Ref, Value};

/// What the interpreter is allowed to spend before it gives up.
///
/// `EVALUATOR.md` §8 question 5. Both halves are needed and they bound different failures:
/// the instruction count bounds a loop that makes progress, the wall clock bounds one that
/// does not — a `Memory` call can block on the debuggee, and an unbounded interpretation is
/// a hung debugger with the debuggee's thread stopped underneath it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub instructions: u64,
    pub wall_clock: Option<std::time::Duration>,
    pub max_frames: u32,
    pub max_stack: u32,
}

impl Default for Budget {
    fn default() -> Budget {
        // A property getter is a handful of instructions; a `Where(...).ToList()` over a
        // few thousand elements is the other end of what we mean to serve. Both numbers are
        // first guesses: the scenario that tunes them does not exist yet, and when it does
        // it will tune them against netcoredbg's own "Evaluation timed out." (recorded at
        // `TestTimeOut()`, which never returns).
        Budget {
            instructions: 1_000_000,
            wall_clock: Some(std::time::Duration::from_secs(2)),
            max_frames: 64,
            max_stack: 1024,
        }
    }
}

#[derive(Debug)]
pub enum ExecError<E> {
    /// The debuggee raised. Carries the exception object so the response can offer it,
    /// which is what vsdbg does and what §8 question 4 settles for us.
    Thrown { exception: Ref, type_name: Option<String> },
    /// The interpreter will not do this, and says which rule stopped it.
    Refused(String),
    /// The interpreter cannot do this yet. Distinct from `Refused`: one is a rule, the
    /// other is unfinished work, and a user reading the message deserves to know which.
    Unsupported(String),
    /// A budget ran out.
    Budget(&'static str),
    /// The IL is not valid, or not valid here.
    Invalid(String),
    /// The `Memory` implementation failed: a COM error in the engine, a bad handle in the
    /// arena.
    Memory(E),
}

impl<E: std::fmt::Display> std::fmt::Display for ExecError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExecError::Thrown { type_name, .. } => match type_name {
                Some(name) => write!(f, "the evaluation threw {name}"),
                None => write!(f, "the evaluation threw"),
            },
            ExecError::Refused(m) | ExecError::Unsupported(m) | ExecError::Invalid(m) => {
                f.write_str(m)
            }
            ExecError::Budget(what) => write!(f, "the evaluation ran out of {what}"),
            ExecError::Memory(e) => write!(f, "{e}"),
        }
    }
}

type Exec<T, E> = Result<T, ExecError<E>>;

/// One call frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub method: MethodId,
    pub instantiation: Instantiation,
    pub body: Body,
    pub ip: u32,
    pub locals: Vec<Option<Value>>,
    pub arguments: Vec<Value>,
    pub stack: Vec<Value>,
}

impl Frame {
    pub fn new(method: MethodId, body: Body, instantiation: Instantiation, arguments: Vec<Value>) -> Frame {
        let locals = vec![None; body.locals.len()];
        Frame { method, instantiation, body, ip: 0, locals, arguments, stack: Vec::new() }
    }
}

pub struct Interpreter {
    pub budget: Budget,
    spent: u64,
    started: Option<std::time::Instant>,
    /// How deep the call chain is. A nested call is a recursive `run_frame`, so this is
    /// what stops a recursive getter from taking the *host's* stack down with it: the
    /// budget is checked before the recursion, not after.
    depth: u32,
}

impl Interpreter {
    pub fn new(budget: Budget) -> Interpreter {
        Interpreter { budget, spent: 0, started: None, depth: 0 }
    }

    pub fn instructions_spent(&self) -> u64 {
        self.spent
    }

    /// The clock starts at the first instruction, not at construction: an interpreter can
    /// be built well before it is handed a body.
    fn out_of_time(&mut self) -> bool {
        let Some(limit) = self.budget.wall_clock else { return false };
        let started = *self.started.get_or_insert_with(std::time::Instant::now);
        // Checked every 1024 instructions: reading the clock on every one of them costs
        // more than the loop it is guarding.
        self.spent.is_multiple_of(1024) && started.elapsed() > limit
    }

    /// Run one method to its `ret`.
    pub fn run<M: Memory>(
        &mut self,
        memory: &mut M,
        method: MethodId,
        instantiation: Instantiation,
        arguments: Vec<Value>,
    ) -> Exec<Option<Value>, M::Error> {
        let body = memory.method_body(method, &instantiation).map_err(ExecError::Memory)?;
        // Without `.locals init` the CLR does not zero them, so an unwritten local holds
        // whatever was on the stack. The frame still runs; it is the *read* of an unwritten
        // local that refuses, rather than inventing a zero.
        let mut frame = Frame::new(method, body, instantiation, arguments);
        self.run_frame(memory, &mut frame)
    }

    fn run_frame<M: Memory>(&mut self, memory: &mut M, frame: &mut Frame) -> Exec<Option<Value>, M::Error> {
        loop {
            self.spent += 1;
            if self.spent > self.budget.instructions {
                return Err(ExecError::Budget("instructions"));
            }
            if self.out_of_time() {
                return Err(ExecError::Budget("time"));
            }
            if frame.stack.len() as u32 > self.budget.max_stack {
                return Err(ExecError::Budget("evaluation stack"));
            }
            if frame.ip as usize >= frame.body.il.len() {
                return Err(ExecError::Invalid(
                    "execution ran past the end of the method body".to_string(),
                ));
            }

            let decoded = decode(&frame.body.il, frame.ip)
                .map_err(|e| ExecError::Invalid(format!("{} at IL_{:04x}", e.message, e.offset)))?;
            let next = decoded.next;

            match decoded.instr {
                Instr::Nop | Instr::Break => {}
                Instr::Ret => {
                    let value = frame.stack.pop();
                    return Ok(value);
                }

                Instr::LdcI4(v) => frame.stack.push(Value::I32(v)),
                Instr::LdcI8(v) => frame.stack.push(Value::I64(v)),
                Instr::LdcR4(v) => frame.stack.push(Value::F(v as f64)),
                Instr::LdcR8(v) => frame.stack.push(Value::F(v)),
                Instr::LdNull => frame.stack.push(Value::Obj(Ref::NULL)),

                Instr::LdArg(i) => {
                    let value = frame.arguments.get(i as usize).cloned().ok_or_else(|| {
                        ExecError::Invalid(format!("ldarg {i} but the method has {} arguments", frame.arguments.len()))
                    })?;
                    frame.stack.push(value);
                }
                Instr::LdLoc(i) => {
                    let slot = frame.locals.get(i as usize).ok_or_else(|| {
                        ExecError::Invalid(format!("ldloc {i} but the method has {} locals", frame.locals.len()))
                    })?;
                    match slot {
                        Some(v) => frame.stack.push(v.clone()),
                        None if frame.body.init_locals => frame.stack.push(Value::I32(0)),
                        None => {
                            return Err(ExecError::Refused(format!(
                                "local {i} has not been written and the method does not zero its locals"
                            )))
                        }
                    }
                }
                Instr::StLoc(i) => {
                    let value = self.pop(frame)?;
                    let slot = frame.locals.get_mut(i as usize).ok_or_else(|| {
                        ExecError::Invalid(format!("stloc {i} is out of range"))
                    })?;
                    *slot = Some(value);
                }
                Instr::StArg(i) => {
                    let value = self.pop(frame)?;
                    let slot = frame.arguments.get_mut(i as usize).ok_or_else(|| {
                        ExecError::Invalid(format!("starg {i} is out of range"))
                    })?;
                    *slot = value;
                }

                Instr::Dup => {
                    let top = frame.stack.last().cloned().ok_or_else(|| {
                        ExecError::Invalid("dup on an empty stack".to_string())
                    })?;
                    frame.stack.push(top);
                }
                Instr::Pop => {
                    self.pop(frame)?;
                }

                Instr::LdFld(token) => {
                    let obj = self.pop(frame)?;
                    let field = self.field(memory, frame.method, token)?;
                    let value = match obj {
                        Value::Obj(r) if r.is_null() => {
                            return Err(self.null_reference("a field of"));
                        }
                        Value::Obj(r) => memory.read_field(r, field).map_err(ExecError::Memory)?,
                        other => {
                            return Err(ExecError::Unsupported(format!(
                                "reading a field of a {:?} on the stack is not implemented",
                                other.kind()
                            )))
                        }
                    };
                    frame.stack.push(value);
                }
                Instr::StFld(token) => {
                    let value = self.pop(frame)?;
                    let obj = self.pop(frame)?;
                    let field = self.field(memory, frame.method, token)?;
                    match obj {
                        Value::Obj(r) if r.is_null() => return Err(self.null_reference("a field of")),
                        Value::Obj(r) => {
                            memory.write_field(r, field, value).map_err(ExecError::Memory)?
                        }
                        other => {
                            return Err(ExecError::Unsupported(format!(
                                "writing a field of a {:?} on the stack is not implemented",
                                other.kind()
                            )))
                        }
                    }
                }
                Instr::LdSFld(token) => {
                    let (ty, field) = self.static_field(memory, frame.method, token)?;
                    let value = memory.read_static(ty, field).map_err(ExecError::Memory)?;
                    frame.stack.push(value);
                }

                Instr::LdLen => {
                    let array = self.pop(frame)?;
                    match array {
                        Value::Obj(r) if r.is_null() => return Err(self.null_reference("the length of")),
                        Value::Obj(r) => {
                            let len = memory.array_length(r).map_err(ExecError::Memory)?;
                            frame.stack.push(Value::NativeInt(len as i64));
                        }
                        other => {
                            return Err(ExecError::Invalid(format!(
                                "ldlen on a {:?}, which is not an array",
                                other.kind()
                            )))
                        }
                    }
                }
                Instr::LdElem(_) => {
                    let index = self.pop(frame)?;
                    let array = self.pop(frame)?;
                    let index = index.as_i64().ok_or_else(|| {
                        ExecError::Invalid("an array index must be an integer".to_string())
                    })?;
                    match array {
                        Value::Obj(r) if r.is_null() => return Err(self.null_reference("an element of")),
                        Value::Obj(r) => {
                            if index < 0 {
                                return Err(ExecError::Refused(
                                    "the index is negative".to_string(),
                                ));
                            }
                            let value = memory
                                .read_element(r, &[index as u32])
                                .map_err(ExecError::Memory)?;
                            frame.stack.push(value);
                        }
                        other => {
                            return Err(ExecError::Invalid(format!(
                                "ldelem on a {:?}, which is not an array",
                                other.kind()
                            )))
                        }
                    }
                }

                Instr::Add => self.binary_numeric(frame, "add")?,
                Instr::Sub => self.binary_numeric(frame, "sub")?,
                Instr::Mul => self.binary_numeric(frame, "mul")?,
                Instr::Div => self.binary_numeric(frame, "div")?,
                Instr::Rem => self.binary_numeric(frame, "rem")?,
                Instr::And => self.binary_integer(frame, "and")?,
                Instr::Or => self.binary_integer(frame, "or")?,
                Instr::Xor => self.binary_integer(frame, "xor")?,
                Instr::Shl => self.shift(frame, "shl")?,
                Instr::Shr => self.shift(frame, "shr")?,
                Instr::ShrUn => self.shift(frame, "shr.un")?,
                Instr::Neg => {
                    let v = self.pop(frame)?;
                    let out = match v {
                        Value::I32(a) => Value::I32(a.wrapping_neg()),
                        Value::I64(a) => Value::I64(a.wrapping_neg()),
                        Value::NativeInt(a) => Value::NativeInt(a.wrapping_neg()),
                        Value::F(a) => Value::F(-a),
                        other => {
                            return Err(ExecError::Invalid(format!(
                                "neg on a {:?}",
                                other.kind()
                            )))
                        }
                    };
                    frame.stack.push(out);
                }
                Instr::Not => {
                    let v = self.pop(frame)?;
                    let out = match v {
                        Value::I32(a) => Value::I32(!a),
                        Value::I64(a) => Value::I64(!a),
                        Value::NativeInt(a) => Value::NativeInt(!a),
                        other => {
                            return Err(ExecError::Invalid(format!("not on a {:?}", other.kind())))
                        }
                    };
                    frame.stack.push(out);
                }

                Instr::Ceq => self.compare(frame, Comparison::Equal, false)?,
                Instr::Cgt { unsigned } => self.compare(frame, Comparison::Greater, unsigned)?,
                Instr::Clt { unsigned } => self.compare(frame, Comparison::Less, unsigned)?,

                Instr::Br(offset) => {
                    frame.ip = branch(next, offset)?;
                    continue;
                }
                Instr::BrTrue(offset) => {
                    let v = self.pop(frame)?;
                    frame.ip = if v.is_truthy() { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::BrFalse(offset) => {
                    let v = self.pop(frame)?;
                    frame.ip = if v.is_truthy() { next } else { branch(next, offset)? };
                    continue;
                }
                Instr::Beq(offset) => {
                    let taken = self.compare_branch(frame, Comparison::Equal, false)?;
                    frame.ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::Bne(offset) => {
                    let taken = !self.compare_branch(frame, Comparison::Equal, false)?;
                    frame.ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::Blt { offset, unsigned } => {
                    let taken = self.compare_branch(frame, Comparison::Less, unsigned)?;
                    frame.ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::Bgt { offset, unsigned } => {
                    let taken = self.compare_branch(frame, Comparison::Greater, unsigned)?;
                    frame.ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::Ble { offset, unsigned } => {
                    let taken = !self.compare_branch(frame, Comparison::Greater, unsigned)?;
                    frame.ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::Bge { offset, unsigned } => {
                    let taken = !self.compare_branch(frame, Comparison::Less, unsigned)?;
                    frame.ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }

                Instr::Conv(to) => {
                    let v = self.pop(frame)?;
                    frame.stack.push(convert(v, to)?);
                }

                Instr::Call(token) | Instr::CallVirt(token) => {
                    let virtual_dispatch = matches!(decoded.instr, Instr::CallVirt(_));
                    let value = self.call(memory, frame, token, virtual_dispatch)?;
                    // A void method leaves nothing behind. The distinction is the callee's
                    // `ret` finding an empty stack, not a signature we parsed: III.3.19
                    // says the return value is whatever `ret` left, and a void body leaves
                    // nothing, so the two readings cannot disagree.
                    if let Some(value) = value {
                        frame.stack.push(value);
                    }
                }
                Instr::NewObj(_) => {
                    return Err(ExecError::Refused(
                        "the interpreter does not allocate in the debuggee; an allocation is a func-eval"
                            .to_string(),
                    ))
                }
                Instr::Throw | Instr::Rethrow => {
                    let exception = self
                        .pop::<M::Error>(frame)
                        .ok()
                        .and_then(|v| v.as_ref())
                        .unwrap_or(Ref::NULL);
                    return Err(ExecError::Thrown { exception, type_name: None });
                }
                Instr::Unsupported { byte, name } => {
                    return Err(ExecError::Unsupported(format!(
                        "{name} (0x{byte:02x}) at IL_{:04x} is an opcode this interpreter does not implement",
                        decoded.offset
                    )))
                }
                other => {
                    return Err(ExecError::Unsupported(format!(
                        "{} at IL_{:04x} is an opcode this interpreter does not implement",
                        other.mnemonic(),
                        decoded.offset
                    )))
                }
            }

            frame.ip = next;
        }
    }

    fn pop<E>(&self, frame: &mut Frame) -> Exec<Value, E> {
        frame
            .stack
            .pop()
            .ok_or_else(|| ExecError::Invalid("the evaluation stack is empty".to_string()))
    }

    fn null_reference<E>(&self, what: &str) -> ExecError<E> {
        ExecError::Refused(format!("reading {what} a null reference"))
    }

    fn field<M: Memory>(
        &self,
        memory: &mut M,
        scope: MethodId,
        token: Token,
    ) -> Exec<crate::memory::FieldId, M::Error> {
        match memory.resolve(token, scope).map_err(ExecError::Memory)? {
            Resolved::Field(f) => Ok(f),
            other => Err(ExecError::Invalid(format!(
                "token 0x{:08x} is {other:?}, not a field",
                token.0
            ))),
        }
    }

    fn static_field<M: Memory>(
        &self,
        memory: &mut M,
        scope: MethodId,
        token: Token,
    ) -> Exec<(crate::memory::TypeId, crate::memory::FieldId), M::Error> {
        match memory.resolve(token, scope).map_err(ExecError::Memory)? {
            // The declaring type comes with the field in the engine's resolver; the arena
            // gives a type of 0 because it has one static table.
            Resolved::Field(f) => Ok((crate::memory::TypeId(0), f)),
            other => Err(ExecError::Invalid(format!(
                "token 0x{:08x} is {other:?}, not a field",
                token.0
            ))),
        }
    }

    fn method<M: Memory>(
        &self,
        memory: &mut M,
        scope: MethodId,
        token: Token,
    ) -> Exec<MethodId, M::Error> {
        match memory.resolve(token, scope).map_err(ExecError::Memory)? {
            Resolved::Method(m) => Ok(m),
            other => Err(ExecError::Invalid(format!(
                "token 0x{:08x} is {other:?}, not a method",
                token.0
            ))),
        }
    }

    /// `call` and `callvirt`: a second body, run in a frame of its own.
    ///
    /// **The argument count comes from the callee's body, not from a signature this crate
    /// parsed**, and `Body::arguments` carries `this` for an instance method so the two
    /// cases need no separate reckoning here. That also means the implementation of
    /// [`Memory::method_body`] is the single place that has to know how a method's
    /// arguments are counted, which is where the metadata already is.
    ///
    /// **An empty `il` means "no body here"** — a native method, an internal call, a
    /// P/Invoke — and routes the call to [`Memory::call_out`]. That is the boundary the
    /// whole crate exists to draw: we interpret the IL that is in the debuggee, and
    /// anything that is not IL is somebody else's decision to allow.
    fn call<M: Memory>(
        &mut self,
        memory: &mut M,
        frame: &mut Frame,
        token: Token,
        virtual_dispatch: bool,
    ) -> Exec<Option<Value>, M::Error> {
        let method = self.method(memory, frame.method, token)?;
        // The instantiation is the caller's for now: a generic callee written with its own
        // type arguments is M3's, and reaching one here would mean running a body under the
        // wrong instantiation, which reads the wrong field offsets and answers confidently.
        let instantiation = frame.instantiation.clone();
        let body = memory.method_body(method, &instantiation).map_err(ExecError::Memory)?;

        let count = body.arguments.len();
        if frame.stack.len() < count {
            return Err(ExecError::Invalid(format!(
                "calling a method that takes {count} argument(s) with {} value(s) on the stack",
                frame.stack.len()
            )));
        }
        let arguments: Vec<Value> = frame.stack.split_off(frame.stack.len() - count);

        // `callvirt` null-checks its receiver before anything else (III.4.2), and C# emits
        // it for every instance call whether or not the method is virtual -- which is the
        // whole reason `this.P` on a null reference is a NullReferenceException and not a
        // crash inside the getter.
        if virtual_dispatch {
            match arguments.first() {
                Some(Value::Obj(r)) if r.is_null() => {
                    return Err(self.null_reference("a member through"))
                }
                _ => {}
            }
        }

        // Dispatch before the body is chosen, so an override runs rather than the base
        // declaration the token names. `Memory` answers this because only it can see the
        // receiver's runtime type.
        let (method, body) = match (virtual_dispatch, arguments.first()) {
            (true, Some(Value::Obj(receiver))) => {
                let target = memory.virtual_target(method, *receiver).map_err(ExecError::Memory)?;
                if target == method {
                    (method, body)
                } else {
                    let body =
                        memory.method_body(target, &instantiation).map_err(ExecError::Memory)?;
                    (target, body)
                }
            }
            _ => (method, body),
        };

        if body.il.is_empty() {
            return memory.call_out(method, &arguments).map(Some).map_err(ExecError::Memory);
        }

        if self.depth + 1 > self.budget.max_frames {
            return Err(ExecError::Budget("call frames"));
        }
        let mut callee = Frame::new(method, body, instantiation, arguments);
        self.depth += 1;
        let result = self.run_frame(memory, &mut callee);
        self.depth -= 1;
        result
    }

    fn binary_numeric<E>(&self, frame: &mut Frame, op: &str) -> Exec<(), E> {
        let b = self.pop(frame)?;
        let a = self.pop(frame)?;
        let out = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => Value::I32(int_op32(*x, *y, op)?),
            (Value::I64(x), Value::I64(y)) => Value::I64(int_op64(*x, *y, op)?),
            (Value::NativeInt(x), Value::NativeInt(y)) => Value::NativeInt(int_op64(*x, *y, op)?),
            // III.1.5: int32 and native int mix, and the result is native int
            (Value::I32(x), Value::NativeInt(y)) => Value::NativeInt(int_op64(*x as i64, *y, op)?),
            (Value::NativeInt(x), Value::I32(y)) => Value::NativeInt(int_op64(*x, *y as i64, op)?),
            (Value::F(x), Value::F(y)) => Value::F(float_op(*x, *y, op)),
            _ => {
                return Err(ExecError::Invalid(format!(
                    "{op} on {:?} and {:?}, which the CLR's stack types do not mix",
                    a.kind(),
                    b.kind()
                )))
            }
        };
        frame.stack.push(out);
        Ok(())
    }

    fn binary_integer<E>(&self, frame: &mut Frame, op: &str) -> Exec<(), E> {
        let b = self.pop(frame)?;
        let a = self.pop(frame)?;
        let out = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => Value::I32(match op {
                "and" => x & y,
                "or" => x | y,
                _ => x ^ y,
            }),
            (Value::I64(x), Value::I64(y)) => Value::I64(match op {
                "and" => x & y,
                "or" => x | y,
                _ => x ^ y,
            }),
            _ => {
                return Err(ExecError::Invalid(format!(
                    "{op} on {:?} and {:?}",
                    a.kind(),
                    b.kind()
                )))
            }
        };
        frame.stack.push(out);
        Ok(())
    }

    fn shift<E>(&self, frame: &mut Frame, op: &str) -> Exec<(), E> {
        let amount = self.pop(frame)?;
        let value = self.pop(frame)?;
        let shift = amount.as_i64().ok_or_else(|| {
            ExecError::Invalid("a shift amount must be an integer".to_string())
        })?;
        let out = match value {
            // III.3.58: the shift amount is masked to the operand's width
            Value::I32(v) => {
                let s = (shift as u32) & 31;
                Value::I32(match op {
                    "shl" => v.wrapping_shl(s),
                    "shr" => v.wrapping_shr(s),
                    _ => ((v as u32).wrapping_shr(s)) as i32,
                })
            }
            Value::I64(v) => {
                let s = (shift as u32) & 63;
                Value::I64(match op {
                    "shl" => v.wrapping_shl(s),
                    "shr" => v.wrapping_shr(s),
                    _ => ((v as u64).wrapping_shr(s)) as i64,
                })
            }
            other => {
                return Err(ExecError::Invalid(format!("{op} on a {:?}", other.kind())))
            }
        };
        frame.stack.push(out);
        Ok(())
    }

    fn compare<E>(&self, frame: &mut Frame, how: Comparison, unsigned: bool) -> Exec<(), E> {
        let result = self.compare_branch(frame, how, unsigned)?;
        frame.stack.push(Value::I32(result as i32));
        Ok(())
    }

    fn compare_branch<E>(&self, frame: &mut Frame, how: Comparison, unsigned: bool) -> Exec<bool, E> {
        let b = self.pop(frame)?;
        let a = self.pop(frame)?;
        let result = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => {
                compare_ints(*x as i64, *y as i64, *x as u32 as u64, *y as u32 as u64, how, unsigned)
            }
            (Value::I64(x), Value::I64(y)) | (Value::NativeInt(x), Value::NativeInt(y)) => {
                compare_ints(*x, *y, *x as u64, *y as u64, how, unsigned)
            }
            (Value::F(x), Value::F(y)) => match how {
                Comparison::Equal => x == y,
                Comparison::Less => x < y,
                Comparison::Greater => x > y,
            },
            // `ceq` is `==`, and **`cgt.un` on two references is the CLR's `!=`** (III.4.3:
            // the unsigned form is defined for object references precisely so a compiler
            // has an inequality to emit). C# uses it for every `x != null` on a reference
            // type, which is the single most common instruction in a property getter that
            // guards a lazily computed field — so refusing it stopped four of
            // `System.Exception`'s getters before they reached anything interesting.
            // `cgt`/`clt` signed on references stay refused: ordering two references is not
            // a thing the CLR defines.
            (Value::Obj(x), Value::Obj(y)) => match (how, unsigned) {
                (Comparison::Equal, _) => x == y,
                (Comparison::Greater, true) => x != y,
                _ => {
                    return Err(ExecError::Invalid(
                        "object references can only be compared for equality".to_string(),
                    ))
                }
            },
            _ => {
                return Err(ExecError::Invalid(format!(
                    "comparing a {:?} with a {:?}",
                    a.kind(),
                    b.kind()
                )))
            }
        };
        Ok(result)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Comparison {
    Equal,
    Less,
    Greater,
}

fn compare_ints(a: i64, b: i64, ua: u64, ub: u64, how: Comparison, unsigned: bool) -> bool {
    match (how, unsigned) {
        (Comparison::Equal, _) => a == b,
        (Comparison::Less, false) => a < b,
        (Comparison::Less, true) => ua < ub,
        (Comparison::Greater, false) => a > b,
        (Comparison::Greater, true) => ua > ub,
    }
}

fn int_op32<E>(a: i32, b: i32, op: &str) -> Exec<i32, E> {
    Ok(match op {
        "add" => a.wrapping_add(b),
        "sub" => a.wrapping_sub(b),
        "mul" => a.wrapping_mul(b),
        "div" => {
            if b == 0 {
                return Err(ExecError::Refused("division by zero".to_string()));
            }
            a.wrapping_div(b)
        }
        _ => {
            if b == 0 {
                return Err(ExecError::Refused("division by zero".to_string()));
            }
            a.wrapping_rem(b)
        }
    })
}

fn int_op64<E>(a: i64, b: i64, op: &str) -> Exec<i64, E> {
    Ok(match op {
        "add" => a.wrapping_add(b),
        "sub" => a.wrapping_sub(b),
        "mul" => a.wrapping_mul(b),
        "div" => {
            if b == 0 {
                return Err(ExecError::Refused("division by zero".to_string()));
            }
            a.wrapping_div(b)
        }
        _ => {
            if b == 0 {
                return Err(ExecError::Refused("division by zero".to_string()));
            }
            a.wrapping_rem(b)
        }
    })
}

fn float_op(a: f64, b: f64, op: &str) -> f64 {
    match op {
        "add" => a + b,
        "sub" => a - b,
        "mul" => a * b,
        "div" => a / b,
        _ => a % b,
    }
}

fn convert<E>(v: Value, to: ConvTo) -> Exec<Value, E> {
    let as_f = v.as_f64();
    let as_i = v.as_i64();
    Ok(match to {
        ConvTo::I1 => Value::I32(narrow(as_i, as_f)? as i8 as i32),
        ConvTo::I2 => Value::I32(narrow(as_i, as_f)? as i16 as i32),
        ConvTo::I4 => Value::I32(narrow(as_i, as_f)? as i32),
        ConvTo::U1 => Value::I32(narrow(as_i, as_f)? as u8 as i32),
        ConvTo::U2 => Value::I32(narrow(as_i, as_f)? as u16 as i32),
        ConvTo::U4 => Value::I32(narrow(as_i, as_f)? as u32 as i32),
        ConvTo::I8 | ConvTo::U8 => Value::I64(narrow(as_i, as_f)?),
        ConvTo::I | ConvTo::U => Value::NativeInt(narrow(as_i, as_f)?),
        // conv.r4 rounds to float precision and stays on the stack as F: this is the
        // recorded `double d = 310.1f` behaviour, and losing it here would lose it there.
        ConvTo::R4 => Value::F(widen(as_i, as_f)? as f32 as f64),
        ConvTo::R8 | ConvTo::RUn => Value::F(widen(as_i, as_f)?),
    })
}

fn narrow<E>(as_i: Option<i64>, as_f: Option<f64>) -> Exec<i64, E> {
    if let Some(i) = as_i {
        return Ok(i);
    }
    if let Some(f) = as_f {
        return Ok(f as i64);
    }
    Err(ExecError::Invalid("conv on a value that is not a number".to_string()))
}

fn widen<E>(as_i: Option<i64>, as_f: Option<f64>) -> Exec<f64, E> {
    if let Some(f) = as_f {
        return Ok(f);
    }
    if let Some(i) = as_i {
        return Ok(i as f64);
    }
    Err(ExecError::Invalid("conv on a value that is not a number".to_string()))
}

fn branch<E>(next: u32, offset: i32) -> Exec<u32, E> {
    let target = next as i64 + offset as i64;
    if target < 0 {
        return Err(ExecError::Invalid("a branch goes before the method body".to_string()));
    }
    Ok(target as u32)
}
