//! The interpreter: frames, the evaluation stack, and the loop.
//!
//! It never allocates in the debuggee, never runs a static constructor, never calls native
//! code, and never runs without a budget. Each of those is a refusal with a sentence, not a
//! silent fallback, because the whole reason for interpreting rather than func-evaluating
//! is that a func-eval's side effects are invisible — netcoredbg#238, where expanding an
//! exception runs its lazy getters and changes the object being looked at.
//!
//! **The frames are an explicit stack, and that is what makes a struct receiver work.** A
//! getter on a struct local is `ldloca n; call get_HasValue`, and inside the getter
//! `ldarg.0` is a managed pointer into the *caller's* frame. M3 ran each frame as a Rust
//! recursion holding `&mut Frame`, so a callee could see no frame but its own and a pointer
//! across frames was refused by name. M4 keeps every live frame in [`Interpreter::frames`]
//! and a [`ManagedPtr`] into one is followed by the frame's serial number from any depth --
//! reading through it, and writing through it, which is how `new int?(5)` constructs a
//! `Nullable<int>` in the caller's temporary and how `ref entry.value` reaches the copy it
//! was taken from and nothing else (`EVALUATOR.md` §8 question 1).

use crate::memory::{ArrayOp, Body, Delegate, Entered, FieldId, HandlerKind, JitIntrinsic, Made, Memory, MethodId, Resolved, Shape, Token, TypeId};
use crate::opcode::{decode, ConvTo, Instr};
use crate::value::{FunctionPointer, Instantiation, ManagedPtr, Ref, Value};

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
    /// How many objects and arrays one interpretation may build in its own heap, and how
    /// many values -- fields plus elements -- they may hold between them. The same reason
    /// the others exist (`EVALUATOR.md` §8 question 8): a constructor in a loop, or a
    /// `new int[n]` with a large `n`, must refuse rather than exhaust the controller thread.
    pub allocations: u32,
    pub heap_values: u64,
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
            // First guesses too, sized so a `Split` of a sentence or a `FindAll` over a
            // few thousand elements fits and a runaway loop does not.
            allocations: 10_000,
            heap_values: 1_000_000,
        }
    }
}

/// One allocation in the interpreter's own heap (`EVALUATOR.md` §8 question 8, stage 1).
///
/// An object is a field map exactly as [`Value::Struct`] is, and for the same reason:
/// metadata gives the fields and nothing gives a layout. Fields are every instance field
/// the type has, inherited ones included, present from the moment the object exists.
#[derive(Debug, Clone)]
enum Built {
    Object { ty: TypeId, fields: Vec<(FieldId, Value)> },
    /// A single-dimensional, zero-based array: all `newarr` makes. `element` is what
    /// `RuntimeHelpers.InitializeArray` decodes the initialiser's bytes as.
    Array { ty: TypeId, element: TypeId, items: Vec<Value> },
    /// A value type boxed by this evaluation: `ty` is the value's type, and the box has
    /// reference identity, so `unbox` and a call on the box reach this one cell.
    Box { ty: TypeId, value: Value },
    /// A delegate interpreted code made (`ldftn`/`ldvirtftn`, then `newobj` of a delegate
    /// type, 2026-10-31): `ty` is the delegate type, `target` the object it was closed over
    /// (null for a static method), `function` the method `Invoke` interprets. It has identity
    /// like every allocation -- two `newobj`s are two delegates, as in the CLR -- no fields a
    /// body can read, and it is never handed to the program.
    Delegate { ty: TypeId, target: Value, function: FunctionPointer },
}

impl Built {
    fn ty(&self) -> TypeId {
        match self {
            Built::Object { ty, .. } | Built::Array { ty, .. } | Built::Box { ty, .. } | Built::Delegate { ty, .. } => *ty,
        }
    }
}

/// One block `localloc` made: `stackalloc` in C# (III.3.47; built 2026-11-13).
///
/// **Bytes, not values**, unlike everything else this interpreter holds: `localloc` is
/// handed a size and no type, and the code that follows reads and writes the block at
/// whatever width each instruction names -- `stind.i4` through a `Span<int>`, `ldind.u2`
/// through a `char*` -- so the block is the one place where a width is all there is. Bytes
/// are little-endian, as on every platform the runtime supports.
///
/// **What is modelled, exactly** (the rest is refused by name, never guessed):
/// - a read or a write of one number at a width the instruction gives (`ldind.*`,
///   `stind.*`; `ldobj`/`stobj`/`initobj` of a type [`Memory::scalar`] says is one number),
///   wholly inside the block;
/// - a pointer moved by bytes with `add`/`sub`, or by elements with `Unsafe.Add<T>` where
///   `T`'s size is known, to anywhere from the block's first byte to one past its last;
/// - two pointers into the same block compared, ordered, or subtracted;
/// - `conv.u`/`conv.i` on such a pointer, which leaves it the pointer it was.
///
/// **What is refused:** a read of a byte nothing has written, where the method's header
/// does not zero `localloc` memory (`written`; CoreLib's does not -- `[module:
/// SkipLocalsInit]` -- so in the program that read gives whatever the stack held); a move
/// outside the block; any use of the pointer as a number (it has no address); a value that
/// is not one number -- a struct, a reference, a pointer the evaluation holds -- stored in
/// or read out of the block; a block of zero bytes (III.3.47 leaves its pointer
/// unspecified); and any use at all after the frame that made the block has returned.
#[derive(Debug, Clone)]
struct StackBlock {
    /// The serial number of the frame whose `localloc` made the block; it dies with it.
    frame: u32,
    bytes: Vec<u8>,
    /// Per byte, whether anything defined its value: the header's zeroing, or a store.
    written: Vec<bool>,
}

/// The characters of one string a [`ManagedPtr::StrChar`] points into, in UTF-16 code units.
///
/// **One entry per string object, as far as that can be known.** A string the program holds
/// (`owner`) has one entry however often a pointer into it is made, so two pointers into it
/// compare as the same object's. A string the evaluation holds as characters
/// ([`Value::Str`]) has no identity -- two of them with the same text may or may not be one
/// object in the program this stands in for -- so every `ldflda` of one makes a new entry,
/// and a comparison of pointers into two entries with the same text is refused, not
/// answered.
#[derive(Debug, Clone)]
struct Text {
    units: std::sync::Arc<[u16]>,
    /// The program's string and its `_firstChar` field, where this is one: the pointer to
    /// its first character stays the field pointer it always was, so `conv.u` on it is
    /// still the address the program has.
    owner: Option<(Ref, FieldId)>,
}

/// What a refused store into the program was to, for [`Interpreter::program_store`].
enum StoreTarget {
    Field(FieldId, Ref),
    Static(FieldId),
    Element(Ref),
}

/// Where an element access lands: an array the debuggee holds, or one this evaluation built.
enum ArrayAt {
    Debuggee(Ref, u32),
    Built(u32, u32),
}

#[derive(Debug)]
pub enum ExecError<E> {
    /// The debuggee raised. Carries the exception object so the response can offer it,
    /// which is what vsdbg does and what §8 question 4 settles for us. An exception the
    /// *interpreter* raised -- an index out of range it checked itself, an overflow in
    /// checked arithmetic -- has no object, `Ref::NULL`, and names its type instead.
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
    /// Value types under construction: `newobj` on a struct's constructor zeroes one here
    /// and runs the constructor against a pointer to it, then pushes the result.
    pub temps: Vec<Value>,
    /// This frame's serial number within one interpretation, stamped into every managed
    /// pointer `ldloca`/`ldarga` hands out. See [`crate::value::ManagedPtr`]: it is how a
    /// pointer into a caller's local is followed to the right frame from a callee.
    pub id: u32,
    /// `finally` handlers this frame has still to run on its way out of protected blocks,
    /// innermost last. See [`Pending`].
    pending: Vec<Pending>,
}

/// Why a frame is running `finally` handlers, and what it does once they have all run.
///
/// A stack rather than one slot because a handler can contain a `try` of its own: a `leave`
/// inside a `finally` pushes, its `endfinally` pops, and the outer handler's `endfinally`
/// finds its own entry underneath. At most one [`Pending::Unwind`] is ever present, at the
/// bottom -- an exception abandons whatever the frame was on its way to do, so a throw
/// clears the stack before it pushes.
#[derive(Debug, Clone)]
enum Pending {
    /// `leave target` (III.3.46): the handlers still to run, the next one *last*, and then
    /// the jump.
    Leave { target: u32, handlers: Vec<u32> },
    /// An exception on its way out of this frame: the `finally` and `fault` handlers still
    /// to run, the next one last. The exception itself is held by [`Interpreter::run_top`],
    /// which throws it on once the last handler ends.
    Unwind { handlers: Vec<u32> },
}

/// How [`Interpreter::run_frame`] stopped without an error.
enum Stop {
    Returned(Option<Value>),
    /// The last handler of a [`Pending::Unwind`] reached its `endfinally`.
    Unwound,
}

/// The `finally` handlers -- and on an exception the `fault` handlers too -- whose protected
/// block contains `ip`, **innermost first**, which is the order II.19 requires them run in.
/// For a `leave`, a block that also contains the target is not being left and is skipped.
///
/// Innermost is shortest: II.19 requires protected blocks to nest or be disjoint, so of two
/// blocks that both contain `ip` the inner one is strictly inside the outer. The clause
/// table is required to list inner blocks first as well; sorting rather than trusting the
/// order costs nothing and does not depend on a compiler having followed the rule.
fn handlers_leaving(body: &Body, ip: u32, target: Option<u32>, faults: bool) -> Vec<u32> {
    let mut regions: Vec<_> = body
        .exception_regions
        .iter()
        .filter(|r| r.kind == HandlerKind::Finally || (faults && r.kind == HandlerKind::Fault))
        .filter(|r| r.try_contains(ip) && !target.is_some_and(|t| r.try_contains(t)))
        .collect();
    regions.sort_by_key(|r| r.try_length);
    regions.iter().map(|r| r.handler_offset).collect()
}

impl Frame {
    pub fn new(method: MethodId, body: Body, instantiation: Instantiation, arguments: Vec<Value>) -> Frame {
        Frame::with_id(method, body, instantiation, arguments, 0)
    }

    pub fn with_id(method: MethodId, body: Body, instantiation: Instantiation, arguments: Vec<Value>, id: u32) -> Frame {
        let locals = vec![None; body.locals.len()];
        Frame { method, instantiation, body, ip: 0, locals, arguments, stack: Vec::new(), temps: Vec::new(), id, pending: Vec::new() }
    }
}

/// Refuse a body whose IL the runtime replaces at compile time. See [`Body::placeholder`].
fn refuse_placeholder<E>(body: &Body) -> Exec<(), E> {
    match &body.placeholder {
        Some(reason) => Err(ExecError::Refused(reason.clone())),
        None => Ok(()),
    }
}

/// A diagnostic, off unless `HEXDBG_EVAL_TRACE` names a file: every body the interpreter
/// enters, indented by depth, with its arguments. It exists because a refusal names the wall
/// and not the road to it, and "which branch did CoreLib take" is otherwise a matter of
/// reading source and guessing -- which is how a wrong turn hides behind a later refusal.
fn trace_call<M: Memory>(memory: &mut M, depth: usize, method: MethodId, arguments: &[Value]) {
    use std::io::Write;
    let Some(path) = std::env::var_os("HEXDBG_EVAL_TRACE") else { return };
    let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) else { return };
    let _ = writeln!(file, "{:indent$}{} {:?}", "", memory.describe(method), arguments, indent = depth * 2);
}

/// The exception the interpreter raises itself, with no object behind it.
fn thrown<E>(type_name: &str) -> ExecError<E> {
    ExecError::Thrown { exception: Ref::NULL, type_name: Some(type_name.to_string()) }
}

const INDEX_OUT_OF_RANGE: &str = "System.IndexOutOfRangeException";
const OVERFLOW: &str = "System.OverflowException";
const NULL_REFERENCE: &str = "System.NullReferenceException";
const INVALID_CAST: &str = "System.InvalidCastException";
const DIVIDE_BY_ZERO: &str = "System.DivideByZeroException";

/// A read or write through an element pointer outside its array. `ldelema` never makes one
/// (it throws first); `MemoryMarshal.GetArrayDataReference` on an empty array and
/// `Unsafe.Add` past the end do, and in the program a read through either is undefined --
/// whatever lies past the array's data -- so it is refused, never answered and never
/// reported as an `IndexOutOfRangeException` the program would not have thrown.
/// A field of a delegate the interpretation made: its target and method are bound by the
/// runtime's constructor, which this interpreter stood in for, so there is no `_target` or
/// `_methodPtr` to read -- and reading one would be reading the runtime's layout, not a value.
fn delegate_fields<E>() -> ExecError<E> {
    ExecError::Refused(
        "reading a field of a delegate this evaluation made: its target and method are the interpreter's own, not fields the runtime laid out"
            .to_string(),
    )
}

fn past_the_end<E>() -> ExecError<E> {
    ExecError::Refused(
        "reading or writing through a pointer past the end of an array (what 'GetArrayDataReference' gives for an empty array, or 'Unsafe.Add' moved beyond its last element), which the program never does either: what lies there is not an element"
            .to_string(),
    )
}

pub struct Interpreter {
    pub budget: Budget,
    spent: u64,
    started: Option<std::time::Instant>,
    /// Every live frame, the running one last. A nested call pushes and a `ret` pops, and
    /// the budget on its depth is checked before the push, which is what stops a recursive
    /// getter from taking the *host's* stack down with it.
    frames: Vec<Frame>,
    /// Values the caller of the whole interpretation pinned: a struct receiver, which a
    /// value-type method takes as a pointer and which has to be addressable from every
    /// frame without belonging to any.
    pinned: Vec<Value>,
    /// Hands out [`Frame::id`]. Monotonic within one interpretation, so two frames never
    /// share a number even after the first has returned.
    next_frame: u32,
    /// A `constrained.` prefix waiting for the `callvirt` it qualifies.
    constrained: Option<Token>,
    /// How deep the *native* recursion of the pointer helpers below is. `invoke_with` is
    /// bounded by `max_frames`, but `deref`/`store`/`read_field_of` recurse in Rust without
    /// pushing a frame, and a pathological pointer graph -- or a CoreLib body this engine
    /// mishandles -- must refuse rather than overflow the controller thread's stack, which
    /// aborts the whole process where a refusal is a sentence a reader can act on.
    guard: u32,
    /// Everything this interpretation allocated, indexed by what [`Value::Built`] carries.
    /// It lives as long as the interpreter, which is one evaluation, and nothing in it is
    /// ever handed back as a result -- see [`Interpreter::built_type`].
    heap: Vec<Built>,
    /// Fields plus elements across the whole heap, for [`Budget::heap_values`].
    heap_values: u64,
    /// The store into the program's own memory that was refused, once one has been: a
    /// frame that reached it writes to the program, and escalation (section 8 question 10,
    /// step 3) hands that to the implementation with the frame. See [`Memory::escalate`].
    wrote: Option<String>,
    /// Where an exception would have been caught (the catch rule, [`Interpreter::run_top`]):
    /// the index of the catching frame. A frame inside it is not offered for escalation,
    /// since making it would only throw the same exception in the program.
    catch_floor: Option<usize>,
    /// The implementation replaced a refusal ([`Memory::escalate`] answered `Err`): no outer
    /// frame is offered after that.
    settled: bool,
    /// What the last exception this interpretation threw itself was, where the program holds
    /// no object for it ([`LastThrow`]): kept so the implementation can make the same
    /// exception in the program where its rules allow a call (`EVALUATOR.md` section 8
    /// question 4, the user's decision (g) of 2026-10-31). The interpreter runs no `catch`
    /// handler (the catch rule), so the last throw is the one that left, unless a `finally`
    /// raised another -- which is why the reader matches it against the type it was told.
    last_throw: Option<LastThrow>,
    /// Every block `localloc` made, indexed by what [`ManagedPtr::Stack`] carries. A block
    /// is never removed: one whose frame has returned is dead, and found dead by the frame's
    /// serial number, which no later frame is given.
    blocks: Vec<StackBlock>,
    /// Every string a [`ManagedPtr::StrChar`] points into.
    texts: Vec<Text>,
}

/// An exception the interpretation threw with no object in the program behind it
/// ([`Interpreter::last_throw`]).
#[derive(Clone, Debug)]
pub enum LastThrow {
    /// `throw` of an exception object this interpretation built (`throw new X("...")` in an
    /// interpreted body): the object, in this interpreter's heap, with the fields its
    /// interpreted constructor wrote.
    Built { type_name: String, exception: Value },
    /// A throw known by its type alone: a lambda's body threw across the delegate boundary
    /// (`Memory::delegate_threw`), and what it threw -- its message included -- is not known.
    Carried { type_name: String },
}

impl Interpreter {
    pub fn new(budget: Budget) -> Interpreter {
        Interpreter {
            budget,
            spent: 0,
            started: None,
            frames: Vec::new(),
            pinned: Vec::new(),
            next_frame: 0,
            constrained: None,
            guard: 0,
            heap: Vec::new(),
            heap_values: 0,
            wrote: None,
            catch_floor: None,
            settled: false,
            last_throw: None,
            blocks: Vec::new(),
            texts: Vec::new(),
        }
    }

    pub fn instructions_spent(&self) -> u64 {
        self.spent
    }

    /// The type of an object this evaluation built, when `value` is one.
    ///
    /// **This is how a caller refuses a built object as a result**, which stage 1 of §8
    /// question 8 requires: an object that exists nowhere in the program has no
    /// `ICorDebugValue` to expand, and showing its fields would show state the program never
    /// wrote. The caller names the type in its refusal, so the reader learns what the
    /// expression would have produced.
    pub fn built_type(&self, value: &Value) -> Option<TypeId> {
        match value {
            Value::Built(h) => self.heap.get(*h as usize).map(Built::ty),
            _ => None,
        }
    }

    /// The value inside `value`, when `value` is a box this evaluation made.
    ///
    /// For every caller that wants what a box *holds* rather than the box: an intrinsic
    /// asking about `Object.ToString()` on a boxed int, a lambda handed a boxed element, and
    /// a result at the boundary -- a boxed value has no identity a reader could observe, so
    /// it is shown as the value, where an object we built is refused.
    pub fn box_contents(&self, value: &Value) -> Option<Value> {
        match value {
            Value::Built(h) => match self.heap.get(*h as usize)? {
                Built::Box { value, .. } => Some(value.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// How many objects and arrays this interpretation built.
    pub fn allocations(&self) -> usize {
        self.heap.len()
    }

    /// A single-dimensional array of `items` in this interpretation's heap, as `newarr` and a
    /// run of `stelem`s would have made it: `new int[] { 1, 2 }` written in an expression, an
    /// object only this evaluation has (`EVALUATOR.md` section 8 question 8). `None` when the
    /// heap's budget is spent.
    pub fn build_array(&mut self, ty: TypeId, element: TypeId, items: Vec<Value>) -> Option<Value> {
        self.allocate::<()>(Built::Array { ty, element, items }).ok()
    }

    /// `value`, of the value type `ty`, boxed in this interpretation's heap as `box` boxes
    /// one: what a C# boxing conversion (§10.2.9) makes of an argument the expression hands a
    /// parameter of type `object`, `System.ValueType` or an interface. The box exists only in
    /// this evaluation, like every box the interpreter makes. `None` when the heap's budget
    /// is spent.
    pub fn build_box(&mut self, ty: TypeId, value: Value) -> Option<Value> {
        self.allocate::<()>(Built::Box { ty, value }).ok()
    }

    /// Ready this interpreter for another top-level [`invoke`](Interpreter::invoke) **on the
    /// same heap**: the next link of one chain (`EVALUATOR.md` section 8 question 8, stage 1 --
    /// "the iterator `Where` returns to `Count`"), whose receiver is an object the previous
    /// call built and which exists nowhere else.
    ///
    /// What one interpretation learnt about its own run is forgotten -- a store it was
    /// refused, a catching frame, a refusal it replaced, the instruction count and the clock
    /// -- so the next call is budgeted and escalated exactly as a fresh interpreter's would
    /// be. What is kept is what the next call reads: the heap (and the heap's own budget,
    /// which bounds the objects all the calls together may build) and the pinned receivers,
    /// which a pointer in the heap may still name.
    pub fn next_call(&mut self) {
        debug_assert!(self.frames.is_empty(), "next_call between top-level calls only");
        self.frames.clear();
        self.spent = 0;
        self.started = None;
        self.constrained = None;
        self.guard = 0;
        self.wrote = None;
        self.catch_floor = None;
        self.settled = false;
        self.last_throw = None;
    }

    /// A field of an object this evaluation built, for a test to look at.
    pub fn built_field(&self, value: &Value, field: FieldId) -> Option<&Value> {
        match value {
            Value::Built(h) => match self.heap.get(*h as usize)? {
                Built::Object { fields, .. } => fields.iter().find(|(f, _)| *f == field).map(|(_, v)| v),
                Built::Array { .. } | Built::Box { .. } | Built::Delegate { .. } => None,
            },
            _ => None,
        }
    }

    /// Every field of an object this evaluation built, as its constructor left them: what an
    /// exception it threw is made from in the program (`last_throw`).
    pub fn built_fields(&self, value: &Value) -> Option<&[(FieldId, Value)]> {
        match value {
            Value::Built(h) => match self.heap.get(*h as usize)? {
                Built::Object { fields, .. } => Some(fields),
                Built::Array { .. } | Built::Box { .. } | Built::Delegate { .. } => None,
            },
            _ => None,
        }
    }

    /// The last exception this interpretation threw with no object in the program behind it,
    /// where its type is `type_name` -- the exception an `ExecError::Thrown` naming that type
    /// with `Ref::NULL` is. `None` for an exception the interpreter raised in the runtime's
    /// place (a null dereference, a division by zero: `thrown`), which carries its type only.
    pub fn last_throw(&self, type_name: &str) -> Option<&LastThrow> {
        match &self.last_throw {
            Some(t @ LastThrow::Built { type_name: n, .. }) | Some(t @ LastThrow::Carried { type_name: n }) if n == type_name => Some(t),
            _ => None,
        }
    }

    /// The elements of an array this evaluation built, for a test to look at.
    pub fn built_elements(&self, value: &Value) -> Option<&[Value]> {
        match value {
            Value::Built(h) => match self.heap.get(*h as usize)? {
                Built::Array { items, .. } => Some(items),
                Built::Object { .. } | Built::Box { .. } | Built::Delegate { .. } => None,
            },
            _ => None,
        }
    }

    /// Put a new object or array in the heap, charged against the budget first.
    fn allocate<E>(&mut self, built: Built) -> Exec<Value, E> {
        if self.heap.len() as u64 >= u64::from(self.budget.allocations) {
            return Err(ExecError::Budget("allocations"));
        }
        let size = match &built {
            Built::Object { fields, .. } => fields.len(),
            Built::Array { items, .. } => items.len(),
            Built::Box { .. } | Built::Delegate { .. } => 1,
        } as u64;
        if self.heap_values + size > self.budget.heap_values {
            return Err(ExecError::Budget("heap"));
        }
        self.heap_values += size;
        self.heap.push(built);
        Ok(Value::Built(self.heap.len() as u32 - 1))
    }

    fn built<E>(&self, h: u32) -> Exec<&Built, E> {
        self.heap.get(h as usize).ok_or_else(|| ExecError::Invalid(format!("built object {h} does not exist")))
    }

    fn built_read<E>(&self, h: u32, field: FieldId) -> Exec<Value, E> {
        match self.heap.get(h as usize) {
            Some(Built::Object { fields, .. }) => fields
                .iter()
                .find(|(f, _)| *f == field)
                .map(|(_, v)| v.clone())
                .ok_or_else(|| ExecError::Invalid("reading a field the built object does not have".to_string())),
            Some(Built::Array { .. }) => Err(ExecError::Invalid("reading a field of an array".to_string())),
            // A field of a boxed struct, or `m_value` of a boxed primitive -- which is the
            // primitive itself, as it is on the stack.
            Some(Built::Box { value, .. }) => match value {
                Value::Struct { .. } => value
                    .struct_field(field)
                    .cloned()
                    .ok_or_else(|| ExecError::Invalid("reading a field the boxed value does not have".to_string())),
                other => Ok(other.clone()),
            },
            Some(Built::Delegate { .. }) => Err(delegate_fields()),
            None => Err(ExecError::Invalid(format!("built object {h} does not exist"))),
        }
    }

    fn built_write<E>(&mut self, h: u32, field: FieldId, value: Value) -> Exec<(), E> {
        match self.heap.get_mut(h as usize) {
            Some(Built::Object { fields, .. }) => match fields.iter_mut().find(|(f, _)| *f == field) {
                Some(slot) => {
                    slot.1 = value;
                    Ok(())
                }
                None => Err(ExecError::Invalid("storing to a field the built object does not have".to_string())),
            },
            Some(Built::Array { .. }) => Err(ExecError::Invalid("storing to a field of an array".to_string())),
            Some(Built::Box { value: boxed, .. }) => {
                if !boxed.set_struct_field(field, value.clone()) {
                    *boxed = value;
                }
                Ok(())
            }
            Some(Built::Delegate { .. }) => Err(delegate_fields()),
            None => Err(ExecError::Invalid(format!("built object {h} does not exist"))),
        }
    }

    fn built_items<E>(&self, h: u32) -> Exec<&Vec<Value>, E> {
        match self.built(h)? {
            Built::Array { items, .. } => Ok(items),
            Built::Object { .. } | Built::Box { .. } | Built::Delegate { .. } => Err(ExecError::Invalid("an element access on an object that is not an array".to_string())),
        }
    }

    /// Hold a value for the whole interpretation and hand back a pointer to it. A struct
    /// receiver goes in here before the getter runs, because the getter's `this` is a `&`
    /// and the copy it points at must outlive every frame (`EVALUATOR.md` §8 question 1:
    /// the copy is ours, and the debuggee never sees what the getter did to it).
    pub fn pin(&mut self, value: Value) -> ManagedPtr {
        self.pinned.push(value);
        ManagedPtr::Pinned(self.pinned.len() as u32 - 1)
    }

    /// A pinned value as the interpretation left it.
    pub fn pinned(&self, ptr: &ManagedPtr) -> Option<&Value> {
        match ptr {
            ManagedPtr::Pinned(i) => self.pinned.get(*i as usize),
            _ => None,
        }
    }

    /// Read through a managed pointer after the interpretation has finished: what a `ref
    /// T` return refers to. A pointer into a frame refuses, because the frame is gone.
    pub fn read_through<M: Memory>(&mut self, memory: &mut M, ptr: &ManagedPtr) -> Exec<Value, M::Error> {
        self.deref(memory, ptr)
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

    fn push_frame(&mut self, method: MethodId, body: Body, instantiation: Instantiation, arguments: Vec<Value>) {
        self.next_frame += 1;
        self.frames.push(Frame::with_id(method, body, instantiation, arguments, self.next_frame));
    }

    /// Run one method to its `ret`.
    pub fn run<M: Memory>(
        &mut self,
        memory: &mut M,
        method: MethodId,
        instantiation: Instantiation,
        arguments: Vec<Value>,
    ) -> Exec<Option<Value>, M::Error> {
        // The entry is a `call` like any other (no dispatch: `invoke` is the `callvirt`), so
        // it takes the same path: the intrinsic, the placeholder, and **a method with no IL
        // to interpret** -- an `abstract` one, an FCall, a P/Invoke -- handed to
        // `Memory::call_out` as a nested call's is. Run straight, an empty body was entered
        // and refused as "execution ran past the end of the method body", which blamed the
        // IL for a body that does not exist (a listing's `Attributes (System.Reflection.
        // MethodBase)` row, 2026-10-20).
        self.invoke_with(memory, method, instantiation, arguments, false, None, None, false)
    }

    /// A frame that ended in a refusal, offered to the implementation as the call to make
    /// in the program instead (`EVALUATOR.md` section 8 question 10, step 3: escalation).
    ///
    /// **Which frames are offered.** Every frame the implementation entered with a mark
    /// ([`Memory::enter_frame`]), innermost first as the refusal travels out, so the first
    /// one the implementation takes is the *nearest enclosing* call it can make -- the
    /// implementation decides eligibility (its receiver and arguments must all be the
    /// program's own values). Only a refusal is offered: a rule (`Refused`), unfinished
    /// work (`Unsupported`), or the implementation's own refusal (`Memory`). Never a throw,
    /// which is an answer; never `Invalid`, which is this crate misreading IL and must stay
    /// visible; never `Budget`, where the frame that happened to be running when the budget
    /// ran out says nothing about which call would have answered. Under the catch rule only
    /// the catching frame and its callers are offered: making a frame inside it would throw
    /// the same exception in the program and come back to the same rule.
    fn escalated<M: Memory>(
        &mut self,
        memory: &mut M,
        shape: Shape,
        method: MethodId,
        kept: Option<(u64, Instantiation, Vec<Value>)>,
        depth: usize,
        result: Exec<Option<Value>, M::Error>,
    ) -> Exec<Option<Value>, M::Error> {
        let error = match result {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        let Some((mark, instantiation, arguments)) = kept else { return Err(error) };
        if self.settled || !matches!(error, ExecError::Refused(_) | ExecError::Unsupported(_) | ExecError::Memory(_)) {
            return Err(error);
        }
        if self.catch_floor.is_some_and(|floor| depth > floor) {
            return Err(error);
        }
        let refusal = error.to_string();
        match memory.escalate(shape, method, &instantiation, &arguments, mark, &refusal, self.wrote.as_deref(), depth == 0) {
            Ok(()) => Err(error),
            Err(replaced) => {
                self.settled = true;
                Err(ExecError::Memory(replaced))
            }
        }
    }

    /// A store into the program's own memory, which the implementation refuses: remembered
    /// (once, the first), because a frame that reached one writes to the program, and
    /// escalation tells the implementation so. See [`Interpreter::escalated`].
    fn program_store<M: Memory>(&mut self, memory: &mut M, result: Result<(), M::Error>, target: StoreTarget) -> Exec<(), M::Error> {
        match result {
            Ok(()) => Ok(()),
            Err(e) => {
                // An object this evaluation itself had made in the program (a constructor
                // escalated whole) is the program's only by address: nothing the program
                // holds reaches it, so a store into it changes nothing the program can see.
                // The store is still refused -- the interpreter writes nowhere -- but it
                // does not make the frame a writer.
                let fresh = match target {
                    StoreTarget::Field(_, owner) | StoreTarget::Element(owner) => memory.made_by_this_evaluation(owner),
                    StoreTarget::Static(_) => false,
                };
                if self.wrote.is_none() && !fresh {
                    self.wrote = Some(match target {
                        StoreTarget::Field(field, _) => format!("a store to '{}'", memory.describe_field(field)),
                        StoreTarget::Static(field) => format!("a store to the static '{}'", memory.describe_field(field)),
                        StoreTarget::Element(_) => "a store to an element of an array the program holds".to_string(),
                    });
                }
                Err(ExecError::Memory(e))
            }
        }
    }

    /// Everything a `call`/`callvirt` does once its arguments are in hand: the null check,
    /// virtual dispatch, the intrinsic question, and then the body or [`Memory::call_out`].
    ///
    /// Public because **the binder has to emit exactly what a `callvirt` emits.** M3's
    /// binder resolves a method from a name and an argument list rather than from a token,
    /// and if it called [`Interpreter::run`] straight it would skip dispatch (running
    /// `Object.ToString` where the receiver overrides it) and skip the intrinsic. Two paths
    /// into a call is two places for that to be got wrong; this is one.
    pub fn invoke<M: Memory>(
        &mut self,
        memory: &mut M,
        method: MethodId,
        instantiation: Instantiation,
        arguments: Vec<Value>,
        virtual_dispatch: bool,
    ) -> Exec<Option<Value>, M::Error> {
        self.invoke_with(memory, method, instantiation, arguments, virtual_dispatch, None, None, false)
    }

    // ------------------------------------------------------------------ the frame stack

    fn top(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("run_top runs with a frame")
    }

    fn top_ref(&self) -> &Frame {
        self.frames.last().expect("run_top runs with a frame")
    }

    fn frame_by_id(&self, id: u32) -> Option<&Frame> {
        self.frames.iter().rev().find(|f| f.id == id)
    }

    fn frame_by_id_mut(&mut self, id: u32) -> Option<&mut Frame> {
        self.frames.iter_mut().rev().find(|f| f.id == id)
    }

    fn pop<E>(&mut self) -> Exec<Value, E> {
        self.top()
            .stack
            .pop()
            .ok_or_else(|| ExecError::Invalid("the evaluation stack is empty".to_string()))
    }

    fn push(&mut self, value: Value) {
        self.top().stack.push(value);
    }

    /// A dereference of null.
    ///
    /// **This is a throw, not a refusal** (`EVALUATOR.md` section 8 question 4, settled
    /// 2026-09-17): the program did the read, the runtime would have raised, and a refusal
    /// says something else entirely -- that this interpreter declined. `what` is kept for
    /// the reader even though the exception type carries the meaning, because the
    /// interpreter's own sentence is what a watch window shows when the throw is not
    /// presented as a value.
    ///
    /// The rule has one edge that is deliberately *not* a throw: a null we were handed as
    /// a receiver by the engine rather than one the IL produced is still a refusal, because
    /// nothing was executed. There is no such path today; the note is here so that adding
    /// one is a decision.
    fn null_reference<E>(&self, _what: &str) -> ExecError<E> {
        thrown(NULL_REFERENCE)
    }

    /// One level deeper into a native helper. The limit is generous -- a real pointer
    /// chain or struct nesting is a handful deep -- so hitting it means a loop.
    fn enter<E>(&mut self) -> Exec<(), E> {
        self.guard += 1;
        if self.guard > 512 {
            self.guard -= 1;
            return Err(ExecError::Budget("pointer indirection"));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.guard = self.guard.saturating_sub(1);
    }

    // ------------------------------------------------------------------ the loop

    /// Run the top frame to its `ret`, carrying an exception out of it through the frame's
    /// `finally` and `fault` handlers.
    ///
    /// **An exception a `catch` or a filter would see is refused, not reported.** The CLR
    /// looks for a handler before it runs a single `finally` (the first of its two passes,
    /// I.12.4.2.5), and so does this: every live frame is asked, from the one that threw
    /// down to the one the evaluation started in, whether its current instruction is inside
    /// a `try` that has a `catch` or a filter. If any is, the program would have handled the
    /// exception and gone on, and "the evaluation threw" would be a confident wrong answer,
    /// so the interpreter names the handler it did not run instead. It does not ask whether
    /// the `catch` matches the exception's type: that needs a subtype walk this crate does
    /// not have for an exception it raised itself, and a refusal is the safe side of not
    /// knowing.
    ///
    /// Otherwise nothing inside the evaluation catches it, and it leaves each frame the way
    /// the CLR's second pass does: that frame's handlers run innermost first, a handler that
    /// throws replaces the exception and the search starts again from where it threw, and
    /// the caller receives it at its `call` -- where its own `ip` still is.
    fn run_top<M: Memory>(&mut self, memory: &mut M) -> Exec<Option<Value>, M::Error> {
        let mut unwinding: Option<ExecError<M::Error>> = None;
        loop {
            match self.run_frame(memory) {
                Ok(Stop::Returned(value)) => return Ok(value),
                Ok(Stop::Unwound) => {
                    return Err(unwinding.take().unwrap_or_else(|| {
                        ExecError::Invalid("a handler finished unwinding with no exception to carry on".to_string())
                    }))
                }
                Err(error @ ExecError::Thrown { .. }) => {
                    if let Some(refusal) = self.handled_by_the_program(memory, &error) {
                        self.catch_floor = self.catching_frame_index();
                        return Err(refusal);
                    }
                    self.constrained = None;
                    let frame = self.top();
                    frame.pending.clear();
                    let mut handlers = handlers_leaving(&frame.body, frame.ip, None, true);
                    if handlers.is_empty() {
                        return Err(error);
                    }
                    let first = handlers.remove(0);
                    handlers.reverse();
                    frame.pending.push(Pending::Unwind { handlers });
                    frame.stack.clear();
                    frame.ip = first;
                    unwinding = Some(error);
                }
                Err(other) => return Err(other),
            }
        }
    }

    /// The refusal for an exception some live frame would catch, or `None` when none would.
    fn handled_by_the_program<M: Memory>(&self, memory: &mut M, error: &ExecError<M::Error>) -> Option<ExecError<M::Error>> {
        let (method, ip, handler) = self.catching_frame()?;
        let thrown = match error {
            ExecError::Thrown { type_name: Some(name), .. } => name.clone(),
            _ => "an exception".to_string(),
        };
        let name = memory.describe(method);
        Some(ExecError::Refused(format!(
            "the program would have handled this: {thrown} was thrown inside a try block in '{name}' (IL_{ip:04x}) that has {handler}, and the interpreter does not run catch handlers"
        )))
    }

    /// Where in [`Interpreter::frames`] the frame [`Interpreter::catching_frame`] names is.
    fn catching_frame_index(&self) -> Option<usize> {
        self.frames.iter().rposition(|frame| {
            frame
                .body
                .exception_regions
                .iter()
                .any(|r| matches!(r.kind, HandlerKind::Catch | HandlerKind::Filter) && r.try_contains(frame.ip))
        })
    }

    /// The innermost live frame whose current instruction is inside a `try` with a `catch`
    /// or a filter: its method, that instruction, and which kind of handler.
    fn catching_frame(&self) -> Option<(MethodId, u32, &'static str)> {
        self.frames.iter().rev().find_map(|frame| {
            let region = frame
                .body
                .exception_regions
                .iter()
                .filter(|r| matches!(r.kind, HandlerKind::Catch | HandlerKind::Filter) && r.try_contains(frame.ip))
                .min_by_key(|r| r.try_length)?;
            let handler = match region.kind {
                HandlerKind::Filter => "an exception filter",
                _ => "a catch handler",
            };
            Some((frame.method, frame.ip, handler))
        })
    }

    fn run_frame<M: Memory>(&mut self, memory: &mut M) -> Exec<Stop, M::Error> {
        loop {
            self.spent += 1;
            if self.spent > self.budget.instructions {
                return Err(ExecError::Budget("instructions"));
            }
            if self.out_of_time() {
                return Err(ExecError::Budget("time"));
            }
            let frame = self.top_ref();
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
            let mut next = decoded.next;
            // A `constrained.` prefix qualifies the very next instruction and nothing
            // after it.
            let constrained = self.constrained.take();
            if matches!(decoded.instr, Instr::Call(_) | Instr::CallVirt(_)) {
                self.constrained = constrained;
            }
            if matches!(decoded.instr, Instr::Ceq | Instr::Cgt { .. } | Instr::Beq(_) | Instr::Bne(_)) {
                self.settle_type_handles(memory)?;
            }

            match decoded.instr {
                Instr::Nop | Instr::Break => {}
                // Prefixes that say something to a JIT and nothing to an interpreter:
                // `volatile.` before every load of a `volatile` field (`Lazy<T>._state`),
                // `unaligned.`, `tail.`, `readonly.`. Stepped over; the instruction they
                // prefix does the work.
                Instr::Volatile | Instr::Unaligned(_) | Instr::Tail | Instr::Readonly => {}
                Instr::Constrained(token) => self.constrained = Some(token),
                Instr::Ret => {
                    let value = self.top().stack.pop();
                    return Ok(Stop::Returned(value));
                }

                Instr::LdcI4(v) => self.push(Value::I32(v)),
                Instr::LdcI8(v) => self.push(Value::I64(v)),
                Instr::LdcR4(v) => self.push(Value::F(v as f64)),
                Instr::LdcR8(v) => self.push(Value::F(v)),
                Instr::LdNull => self.push(Value::Obj(Ref::NULL)),
                // The characters, not a reference: interning a `System.String` in the
                // debuggee is an allocation. `Resolved::String` has been shaped for this
                // since M0 and had nowhere to land until `Value::Str` existed.
                Instr::LdStr(token) => {
                    let text = self.string(memory, token)?;
                    self.push(Value::Str(text));
                }

                Instr::LdArg(i) => {
                    let frame = self.top_ref();
                    let value = frame.arguments.get(i as usize).cloned().ok_or_else(|| {
                        ExecError::Invalid(format!("ldarg {i} but the method has {} arguments", frame.arguments.len()))
                    })?;
                    self.push(value);
                }
                // The address-of family. A managed pointer is not dereferenced here: what
                // consumes one is a call whose receiver is a value type, or a load or store
                // through it, and each of those finds the frame by its number.
                Instr::LdLocA(i) => {
                    let frame = self.top_ref();
                    if frame.locals.len() <= i as usize {
                        return Err(ExecError::Invalid(format!("ldloca of slot {i}, which this method does not have")));
                    }
                    let id = frame.id;
                    self.push(Value::ByRef(ManagedPtr::Local { frame: id, slot: i }));
                }
                Instr::LdArgA(i) => {
                    let frame = self.top_ref();
                    if frame.arguments.len() <= i as usize {
                        return Err(ExecError::Invalid(format!("ldarga of argument {i}, which this method does not have")));
                    }
                    let id = frame.id;
                    self.push(Value::ByRef(ManagedPtr::Argument { frame: id, slot: i }));
                }
                Instr::LdFldA(token) => {
                    let obj = self.pop()?;
                    let resolved = self.field_or_static(memory, token)?;
                    let ptr = match resolved {
                        // III.4.11: `ldflda` of a static field is legal and ignores the
                        // object it was given.
                        Resolved::Static(ty, field) => ManagedPtr::Static { ty, field },
                        Resolved::Field(field) => match obj {
                            Value::Obj(r) if r.is_null() => return Err(self.null_reference("the address of a field of")),
                            Value::NativeInt(0) => return Err(self.null_reference("the address of a field of")),
                            Value::Obj(r) => ManagedPtr::Field { obj: r, field },
                            Value::Built(h) => ManagedPtr::BuiltField { obj: h, field },
                            // A field of a struct reached through a pointer: `ldflda` on
                            // `ref entry` inside `Dictionary.FindValue`, and on `this`
                            // inside every struct method that hands a field out by ref.
                            Value::ByRef(base) => ManagedPtr::FieldOf { base: Box::new(base), field },
                            // `ref _firstChar` of a string the evaluation holds as characters
                            // (2026-11-13): `GetRawStringData`, which every span over a string
                            // starts from, and `String.get_Chars`. A pointer to its first
                            // character, in a table entry of its own ([`Text`]). No other field
                            // of such a string has an address: there is no object.
                            // (Not where the text holds U+FFFD: a string read out of the
                            // program with an unpaired surrogate arrives with that in its
                            // place, and its characters are then not the program's.)
                            Value::Str(text) if !text.contains('\u{fffd}') && memory.first_char_field(field).map_err(ExecError::Memory)? => {
                                ManagedPtr::StrChar { text: self.text(&text, None)?, index: 0 }
                            }
                            // `describe` already supplies the article ("a 32-bit integer"), so
                            // the sentence must not: "a field of a a managed pointer" reached a
                            // watch window once.
                            other => {
                                return Err(ExecError::Unsupported(format!(
                                    "taking the address of a field of {} on the stack is not implemented",
                                    other.kind().describe()
                                )))
                            }
                        },
                        _ => unreachable!("field_or_static answers a field"),
                    };
                    self.push(Value::ByRef(ptr));
                }
                Instr::LdLoc(i) => {
                    let frame = self.top_ref();
                    let slot = frame.locals.get(i as usize).ok_or_else(|| {
                        ExecError::Invalid(format!("ldloc {i} but the method has {} locals", frame.locals.len()))
                    })?;
                    let value = match slot {
                        Some(v) => v.clone(),
                        None if frame.body.init_locals => Value::I32(0),
                        None => {
                            return Err(ExecError::Refused(format!(
                                "local {i} has not been written and the method does not zero its locals"
                            )))
                        }
                    };
                    self.push(value);
                }
                Instr::StLoc(i) => {
                    let value = self.pop()?;
                    let slot = self.top().locals.get_mut(i as usize).ok_or_else(|| {
                        ExecError::Invalid(format!("stloc {i} is out of range"))
                    })?;
                    *slot = Some(value);
                }
                Instr::StArg(i) => {
                    let value = self.pop()?;
                    let slot = self.top().arguments.get_mut(i as usize).ok_or_else(|| {
                        ExecError::Invalid(format!("starg {i} is out of range"))
                    })?;
                    *slot = value;
                }

                Instr::Dup => {
                    let top = self.top_ref().stack.last().cloned().ok_or_else(|| {
                        ExecError::Invalid("dup on an empty stack".to_string())
                    })?;
                    self.push(top);
                }
                Instr::Pop => {
                    self.pop()?;
                }

                Instr::LdFld(token) => {
                    let obj = self.pop()?;
                    let value = match self.field_or_static(memory, token)? {
                        Resolved::Static(ty, field) => memory.read_static(ty, field).map_err(ExecError::Memory)?,
                        Resolved::Field(field) => self.read_field_of(memory, obj, field)?,
                        _ => unreachable!("field_or_static answers a field"),
                    };
                    self.push(value);
                }
                Instr::StFld(token) => {
                    let value = self.pop()?;
                    let obj = self.pop()?;
                    match self.field_or_static(memory, token)? {
                        Resolved::Static(ty, field) => {
                            let stored = memory.write_static(ty, field, value);
                            self.program_store(memory, stored, StoreTarget::Static(field))?
                        }
                        Resolved::Field(field) => self.write_field_of(memory, obj, field, value)?,
                        _ => unreachable!("field_or_static answers a field"),
                    }
                }
                Instr::LdSFld(token) => {
                    let (ty, field) = self.static_field(memory, token)?;
                    let value = memory.read_static(ty, field).map_err(ExecError::Memory)?;
                    self.push(value);
                }
                Instr::LdSFldA(token) => {
                    let (ty, field) = self.static_field(memory, token)?;
                    self.push(Value::ByRef(ManagedPtr::Static { ty, field }));
                }
                Instr::StSFld(token) => {
                    let value = self.pop()?;
                    let (ty, field) = self.static_field(memory, token)?;
                    let stored = memory.write_static(ty, field, value);
                    self.program_store(memory, stored, StoreTarget::Static(field))?;
                }

                Instr::LdLen => {
                    let array = self.pop()?;
                    match array {
                        Value::Obj(r) if r.is_null() => return Err(self.null_reference("the length of")),
                        Value::Obj(r) => {
                            let len = memory.array_length(r).map_err(ExecError::Memory)?;
                            self.push(Value::NativeInt(len as i64));
                        }
                        Value::Built(h) => {
                            let len = self.built_items(h)?.len();
                            self.push(Value::NativeInt(len as i64));
                        }
                        other => {
                            return Err(ExecError::Invalid(format!(
                                "ldlen on {}, which is not an array",
                                other.kind().describe()
                            )))
                        }
                    }
                }
                Instr::LdElem(_) => {
                    let index = self.pop()?;
                    let array = self.pop()?;
                    let value = match self.element_at(memory, array, index, "an element of")? {
                        ArrayAt::Debuggee(array, index) => memory.read_element(array, &[index]).map_err(ExecError::Memory)?,
                        ArrayAt::Built(array, index) => self.deref(memory, &ManagedPtr::BuiltElement { array, index })?,
                    };
                    self.push(value);
                }
                Instr::LdElemA(_) => {
                    let index = self.pop()?;
                    let array = self.pop()?;
                    let ptr = match self.element_at(memory, array, index, "the address of an element of")? {
                        ArrayAt::Debuggee(array, index) => ManagedPtr::Element { array, index },
                        ArrayAt::Built(array, index) => ManagedPtr::BuiltElement { array, index },
                    };
                    self.push(Value::ByRef(ptr));
                }
                Instr::StElem(_) => {
                    let value = self.pop()?;
                    let index = self.pop()?;
                    let array = self.pop()?;
                    match self.element_at(memory, array, index, "an element of")? {
                        ArrayAt::Debuggee(array, index) => {
                            let stored = memory.write_element(array, &[index], value);
                            self.program_store(memory, stored, StoreTarget::Element(array))?
                        }
                        ArrayAt::Built(array, index) => self.store(memory, &ManagedPtr::BuiltElement { array, index }, value)?,
                    }
                }

                Instr::Add => {
                    if !self.pointer_arithmetic(memory, false)? {
                        self.binary_numeric("add")?
                    }
                }
                Instr::Sub => {
                    if !self.pointer_arithmetic(memory, true)? {
                        self.binary_numeric("sub")?
                    }
                }
                Instr::Mul => self.binary_numeric("mul")?,
                Instr::Div => self.binary_numeric("div")?,
                Instr::Rem => self.binary_numeric("rem")?,
                Instr::DivUn => self.binary_numeric("div.un")?,
                Instr::RemUn => self.binary_numeric("rem.un")?,
                Instr::AddOvf { unsigned } => self.checked_arithmetic("add", unsigned)?,
                Instr::SubOvf { unsigned } => self.checked_arithmetic("sub", unsigned)?,
                Instr::MulOvf { unsigned } => self.checked_arithmetic("mul", unsigned)?,
                Instr::And => self.binary_integer("and")?,
                Instr::Or => self.binary_integer("or")?,
                Instr::Xor => self.binary_integer("xor")?,
                Instr::Shl => self.shift("shl")?,
                Instr::Shr => self.shift("shr")?,
                Instr::ShrUn => self.shift("shr.un")?,
                Instr::Neg => {
                    let v = self.pop()?;
                    let out = match v {
                        Value::I32(a) => Value::I32(a.wrapping_neg()),
                        Value::I64(a) => Value::I64(a.wrapping_neg()),
                        Value::NativeInt(a) => Value::NativeInt(a.wrapping_neg()),
                        Value::F(a) => Value::F(-a),
                        other => {
                            return Err(ExecError::Invalid(format!(
                                "neg on {}",
                                other.kind().describe()
                            )))
                        }
                    };
                    self.push(out);
                }
                Instr::Not => {
                    let v = self.pop()?;
                    let out = match v {
                        Value::I32(a) => Value::I32(!a),
                        Value::I64(a) => Value::I64(!a),
                        Value::NativeInt(a) => Value::NativeInt(!a),
                        other => {
                            return Err(ExecError::Invalid(format!("not on {}", other.kind().describe())))
                        }
                    };
                    self.push(out);
                }

                Instr::Ceq => self.compare(Comparison::Equal, false)?,
                Instr::Cgt { unsigned } => self.compare(Comparison::Greater, unsigned)?,
                Instr::Clt { unsigned } => self.compare(Comparison::Less, unsigned)?,

                Instr::Br(offset) => {
                    self.top().ip = branch(next, offset)?;
                    continue;
                }
                Instr::BrTrue(offset) => {
                    let v = self.pop()?;
                    self.top().ip = if v.is_truthy() { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::BrFalse(offset) => {
                    let v = self.pop()?;
                    self.top().ip = if v.is_truthy() { next } else { branch(next, offset)? };
                    continue;
                }
                Instr::Beq(offset) => {
                    let taken = self.compare_branch(Comparison::Equal, false)?;
                    self.top().ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::Bne(offset) => {
                    let taken = !self.compare_branch(Comparison::Equal, false)?;
                    self.top().ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::Blt { offset, unsigned } => {
                    let taken = self.compare_branch(Comparison::Less, unsigned)?;
                    self.top().ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::Bgt { offset, unsigned } => {
                    let taken = self.compare_branch(Comparison::Greater, unsigned)?;
                    self.top().ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::Ble { offset, unsigned } => {
                    let taken = !self.compare_branch(Comparison::Greater, unsigned)?;
                    self.top().ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::Bge { offset, unsigned } => {
                    let taken = !self.compare_branch(Comparison::Less, unsigned)?;
                    self.top().ip = if taken { branch(next, offset)? } else { next };
                    continue;
                }
                Instr::Switch(targets) => {
                    let v = self.pop()?;
                    let index = v.as_i64().ok_or_else(|| {
                        ExecError::Invalid("a switch index must be an integer".to_string())
                    })?;
                    // III.3.66: out of range falls through to the next instruction.
                    let target = usize::try_from(index).ok().and_then(|i| targets.get(i).copied());
                    self.top().ip = match target {
                        Some(offset) => branch(next, offset)?,
                        None => next,
                    };
                    continue;
                }

                Instr::Conv(to) => {
                    let v = self.pop()?;
                    let out = match (&v, to) {
                        // `conv.u` on a managed pointer is how `fixed` turns `&_firstChar`
                        // into a `char*`: the address the pointer refers to, which only the
                        // debuggee's memory has. A pointer into our own frames has none.
                        // **A pointer into memory only this evaluation has stays the pointer it
                        // is**: a `localloc` block, an array the evaluation built (`fixed
                        // (char* p = &MemoryMarshal.GetReference(span))` over a gathered
                        // `params` array, `Trim('x', 'y')`), a string it holds as characters.
                        // There is no address to give, and none is needed for what such a
                        // pointer is then used for -- moved by whole elements and read through
                        // ([`Interpreter::moved`], the `ldind` arm). Everything else that would
                        // treat it as a number is refused where it is tried.
                        (Value::ByRef(ManagedPtr::Stack { .. } | ManagedPtr::BuiltElement { .. }), ConvTo::I | ConvTo::U) => v.clone(),
                        (Value::ByRef(ManagedPtr::StrChar { text, index }), ConvTo::I | ConvTo::U) => {
                            match self.texts.get(*text as usize).and_then(|t| t.owner) {
                                // A character of a string the program holds has the
                                // program's address: its first character's, and two bytes on
                                // for each one after.
                                Some((obj, field)) => match memory.address_of(&ManagedPtr::Field { obj, field }).map_err(ExecError::Memory)? {
                                    Some(address) => Value::NativeInt((address + 2 * u64::from(*index)) as i64),
                                    None => v.clone(),
                                },
                                None => v.clone(),
                            }
                        }
                        (Value::ByRef(ManagedPtr::Stack { .. } | ManagedPtr::StrChar { .. }), _) => {
                            return Err(ExecError::Refused(
                                "converting a pointer the evaluation holds to an integer: it points into memory only the evaluation has, which has no address".to_string(),
                            ))
                        }
                        (Value::ByRef(ptr), ConvTo::I | ConvTo::U) => {
                            match memory.address_of(ptr).map_err(ExecError::Memory)? {
                                Some(address) => Value::NativeInt(address as i64),
                                None => {
                                    return Err(ExecError::Refused(
                                        "taking the address of a value this evaluation holds itself: it is a copy, and has no address in the debuggee"
                                            .to_string(),
                                    ))
                                }
                            }
                        }
                        (Value::Obj(_) | Value::Str(_) | Value::Built(_), ConvTo::I | ConvTo::U) => {
                            return Err(ExecError::Unsupported(
                                "converting an object reference to a pointer is not implemented".to_string(),
                            ))
                        }
                        _ => convert(v, to)?,
                    };
                    self.push(out);
                }
                Instr::ConvOvf { to, unsigned } => {
                    let v = self.pop()?;
                    let out = convert_checked(v, to, unsigned)?;
                    self.push(out);
                }

                Instr::Call(token) | Instr::CallVirt(token) => {
                    let virtual_dispatch = matches!(decoded.instr, Instr::CallVirt(_));
                    let value = self.call(memory, token, virtual_dispatch)?;
                    // A void method leaves nothing behind. The distinction is the callee's
                    // `ret` finding an empty stack, not a signature we parsed: III.3.19
                    // says the return value is whatever `ret` left, and a void body leaves
                    // nothing, so the two readings cannot disagree.
                    if let Some(value) = value {
                        self.push(value);
                    }
                }
                Instr::NewObj(token) => self.new_object(memory, token)?,
                // A method's entry point, for the delegate constructor that follows. The
                // interpreter has no entry point to give, so it keeps the method itself.
                Instr::LdFtn(token) => {
                    let (method, instantiation) = self.method(memory, token)?;
                    self.push(Value::Function(Box::new(FunctionPointer { method, instantiation })));
                }
                // The same, dispatched on the object first (III.4.18): the override the
                // object's runtime type provides, as `callvirt` would reach.
                Instr::LdVirtFtn(token) => {
                    let (method, instantiation) = self.method(memory, token)?;
                    let receiver = self.pop()?;
                    let (method, instantiation) = match receiver {
                        Value::Obj(r) if r.is_null() => return Err(self.null_reference("ldvirtftn on")),
                        Value::Obj(r) => memory.virtual_target(method, r, &instantiation).map_err(ExecError::Memory)?,
                        Value::Built(h) => {
                            let ty = self.built(h)?.ty();
                            memory.virtual_target_of_type(method, ty, &instantiation).map_err(ExecError::Memory)?
                        }
                        other => {
                            return Err(ExecError::Unsupported(format!(
                                "ldvirtftn on {} is not implemented",
                                other.kind().describe()
                            )))
                        }
                    };
                    self.push(Value::Function(Box::new(FunctionPointer { method, instantiation })));
                }
                // The same rule, named for what it is: `new char[] { ' ', '.' }` in an
                // extension method's body is an allocation as much as `new Foo()` is, and
                // "an opcode this interpreter does not implement" would say it was
                // unfinished work rather than a line it does not cross.
                // `EVALUATOR.md` §8 question 8, stage 1: an array this evaluation needs is
                // built in *our* heap, zeroed at the element type's own zero, and never
                // reaches the debuggee. Where the implementation cannot name the array's type
                // the old sentence stands, because an array with no type cannot answer the
                // `isinst` that generic code asks of it.
                Instr::NewArr(token) => {
                    let length = self.pop()?;
                    let element = self.type_token(memory, token)?;
                    let length = length
                        .as_i64()
                        .ok_or_else(|| ExecError::Invalid("an array length must be an integer".to_string()))?;
                    // III.4.20: a negative length is an OverflowException.
                    if length < 0 {
                        return Err(thrown(OVERFLOW));
                    }
                    let Some(ty) = memory.array_type(element).map_err(ExecError::Memory)? else {
                        return Err(ExecError::Refused(
                            "the interpreter does not allocate in the debuggee; an array allocation is a func-eval"
                                .to_string(),
                        ));
                    };
                    if self.heap_values + length as u64 > self.budget.heap_values {
                        return Err(ExecError::Budget("heap"));
                    }
                    let zero = memory.default_of(element).map_err(ExecError::Memory)?;
                    let array = self.allocate(Built::Array { ty, element, items: vec![zero; length as usize] })?;
                    self.push(array);
                }
                Instr::Throw | Instr::Rethrow => {
                    let value = self.pop::<M::Error>().ok();
                    return Err(match value {
                        Some(Value::Obj(r)) => ExecError::Thrown { exception: r, type_name: None },
                        // `throw new InvalidOperationException(...)`: the exception object is
                        // one we built, so there is nothing in the debuggee to offer, but its
                        // type is known and is what the reader is told.
                        Some(v @ Value::Built(_)) => {
                            let name = self.built_type(&v).map(|ty| memory.describe_type(ty));
                            self.last_throw = name.clone().map(|type_name| LastThrow::Built { type_name, exception: v });
                            ExecError::Thrown { exception: Ref::NULL, type_name: name }
                        }
                        _ => ExecError::Thrown { exception: Ref::NULL, type_name: None },
                    });
                }

                // `leave` (III.3.46) empties the stack and runs, innermost first, the
                // `finally` handler of every protected block it leaves; `endfinally`
                // (III.3.35) ends one and moves on to the next, or to the target. C# lowers
                // every `using`, every `foreach` over an enumerator and every `lock` to this.
                Instr::Leave(offset) => {
                    let target = branch(next, offset)?;
                    let frame = self.top();
                    frame.stack.clear();
                    let mut handlers = handlers_leaving(&frame.body, frame.ip, Some(target), false);
                    if handlers.is_empty() {
                        next = target;
                    } else {
                        next = handlers.remove(0);
                        handlers.reverse();
                        frame.pending.push(Pending::Leave { target, handlers });
                    }
                }
                Instr::EndFinally => {
                    let frame = self.top();
                    frame.stack.clear();
                    match frame.pending.last_mut() {
                        Some(Pending::Leave { target, handlers }) => match handlers.pop() {
                            Some(handler) => next = handler,
                            None => {
                                next = *target;
                                frame.pending.pop();
                            }
                        },
                        Some(Pending::Unwind { handlers }) => match handlers.pop() {
                            Some(handler) => next = handler,
                            None => {
                                frame.pending.pop();
                                return Ok(Stop::Unwound);
                            }
                        },
                        None => {
                            return Err(ExecError::Invalid(format!(
                                "endfinally at IL_{:04x} outside a handler the interpreter entered",
                                decoded.offset
                            )))
                        }
                    }
                }

                // ---- value types: the copy, and what reaches into it
                // Through a pointer into a `localloc` block each of these reads or writes
                // bytes, at the width the instruction names (`ldind`/`stind`) or the width of
                // the one number its type is (`ldobj`/`stobj`/`initobj`): [`StackBlock`].
                Instr::InitObj(token) => {
                    let ptr = self.pop()?;
                    let ty = self.type_token(memory, token)?;
                    if let Value::ByRef(ManagedPtr::Stack { block, offset }) = ptr {
                        let to = self.stack_scalar(memory, ty, "zeroing")?;
                        self.stack_store(block, offset, &vec![0; width_of(to)])?;
                    } else {
                        let zero = memory.default_of(ty).map_err(ExecError::Memory)?;
                        self.store_through(memory, ptr, zero, "initobj")?;
                    }
                }
                Instr::LdObj(token) => {
                    let ptr = self.pop()?;
                    let value = match &ptr {
                        Value::ByRef(ManagedPtr::Stack { block, offset }) => {
                            let ty = self.type_token(memory, token)?;
                            let to = self.stack_scalar(memory, ty, "reading")?;
                            self.stack_read(*block, *offset, to)?
                        }
                        Value::ByRef(p @ ManagedPtr::StrChar { .. }) => {
                            let ty = self.type_token(memory, token)?;
                            let to = memory.scalar(ty).map_err(ExecError::Memory)?;
                            let p = p.clone();
                            self.load_number(memory, &p, to)?
                        }
                        _ => self.load_through(memory, ptr, None, "ldobj")?,
                    };
                    self.push(value);
                }
                Instr::StObj(token) => {
                    let value = self.pop()?;
                    let ptr = self.pop()?;
                    if let Value::ByRef(ManagedPtr::Stack { block, offset }) = ptr {
                        let ty = self.type_token(memory, token)?;
                        let to = self.stack_scalar(memory, ty, "writing")?;
                        self.stack_write(block, offset, &value, to)?;
                    } else {
                        self.store_through(memory, ptr, value, "stobj")?;
                    }
                }
                Instr::LdInd(kind) => {
                    let ptr = self.pop()?;
                    let value = match (&ptr, kind) {
                        (Value::ByRef(ManagedPtr::Stack { block, offset }), Some(to)) => self.stack_read(*block, *offset, to)?,
                        (Value::ByRef(ManagedPtr::Stack { .. }), None) => {
                            return Err(ExecError::Refused(
                                "reading an object reference out of stackalloc memory: a reference is never bytes the interpreter holds".to_string(),
                            ))
                        }
                        (Value::ByRef(p @ (ManagedPtr::StrChar { .. } | ManagedPtr::BuiltElement { .. })), Some(to)) => {
                            let p = p.clone();
                            self.load_number(memory, &p, Some(to))?
                        }
                        _ => self.load_through(memory, ptr, Some(kind), "ldind")?,
                    };
                    self.push(value);
                }
                Instr::StInd(kind) => {
                    let value = self.pop()?;
                    let ptr = self.pop()?;
                    match (&ptr, kind) {
                        (Value::ByRef(ManagedPtr::Stack { block, offset }), Some(to)) => self.stack_write(*block, *offset, &value, to)?,
                        (Value::ByRef(ManagedPtr::Stack { .. }), None) => {
                            return Err(ExecError::Refused(
                                "storing an object reference into stackalloc memory: a reference is never bytes the interpreter holds".to_string(),
                            ))
                        }
                        _ => self.store_through(memory, ptr, value, "stind")?,
                    }
                }
                // `localloc` (III.3.47): `size` bytes of the frame's own memory, zeroed only
                // where the method's header says locals are. C#'s `stackalloc`.
                Instr::LocAlloc => {
                    let size = self.pop()?;
                    let size = match size {
                        Value::I32(n) => u64::from(n as u32),
                        Value::NativeInt(n) => n as u64,
                        other => return Err(ExecError::Invalid(format!("localloc of {}, which is not a size", other.kind().describe()))),
                    };
                    if size == 0 {
                        return Err(ExecError::Refused(
                            "localloc of zero bytes: ECMA-335 III.3.47 leaves the pointer it gives unspecified, so what the program does with it is not known".to_string(),
                        ));
                    }
                    if self.heap_values.saturating_add(size) > self.budget.heap_values {
                        return Err(ExecError::Budget("heap"));
                    }
                    self.heap_values += size;
                    let frame = self.top_ref();
                    let (id, zeroed) = (frame.id, frame.body.zeroes_localloc);
                    self.blocks.push(StackBlock { frame: id, bytes: vec![0; size as usize], written: vec![zeroed; size as usize] });
                    self.push(Value::ByRef(ManagedPtr::Stack { block: self.blocks.len() as u32 - 1, offset: 0 }));
                }
                Instr::Box(token) => {
                    let v = self.pop()?;
                    let out = match v {
                        // `box !T` where `T` turned out to be a reference type is a no-op
                        // (III.4.1), and generic code emits it for every `T` it null-checks.
                        Value::Obj(_) | Value::Str(_) | Value::TypeHandle(_) | Value::Built(_) => v,
                        Value::ByRef(_) => {
                            return Err(ExecError::Invalid("box on a managed pointer".to_string()))
                        }
                        value => {
                            let ty = self.type_token(memory, token)?;
                            // III.4.1: boxing a `Nullable<T>` with no value is null, and
                            // boxing one with a value boxes the value at `T`. The copy is a
                            // field map in metadata order, `hasValue` then `value`.
                            //
                            // A box is an allocation in *our* heap (§8 question 8), with the
                            // reference identity a box has in the CLR.
                            let (ty, value) = match memory.nullable_of(ty).map_err(ExecError::Memory)? {
                                Some(inner) => match &value {
                                    Value::Struct { fields, .. } if fields.len() == 2 => {
                                        if !fields[0].1.is_truthy() {
                                            self.push(Value::Obj(Ref::NULL));
                                            self.top().ip = next;
                                            continue;
                                        }
                                        (inner, fields[1].1.clone())
                                    }
                                    _ => (ty, value),
                                },
                                None => (ty, value),
                            };
                            self.allocate(Built::Box { ty, value })?
                        }
                    };
                    self.push(out);
                }
                Instr::Unbox(token) => {
                    let v = self.pop()?;
                    let ty = self.type_token(memory, token)?;
                    // III.4.32 does not define `unbox` on a `Nullable<T>` -- the box is a
                    // boxed `T` and there is no `Nullable<T>` in the heap to point at -- and
                    // C# never emits it, because `(int?)o` is `unbox.any`. Handing back a
                    // pointer to the boxed `T` as though it were the nullable would read
                    // `hasValue` off the value; refuse instead.
                    if memory.nullable_of(ty).map_err(ExecError::Memory)?.is_some() {
                        return Err(ExecError::Refused(format!(
                            "unbox to {}, a nullable, has no defined pointer to hand back",
                            memory.describe_type(ty)
                        )));
                    }
                    let ptr = match v {
                        Value::Obj(r) if r.is_null() => return Err(thrown(NULL_REFERENCE)),
                        Value::Obj(r) => {
                            self.check_boxed_type(memory, Some(r), None, ty)?;
                            ManagedPtr::Unboxed { obj: r }
                        }
                        // A pointer *into* our box, not into a copy: a write through it is
                        // what every other holder of the box then reads.
                        Value::Built(h) => match self.built(h)? {
                            Built::Box { ty: actual, .. } => {
                                let actual = *actual;
                                self.check_boxed_type(memory, None, Some(actual), ty)?;
                                ManagedPtr::BuiltBox { obj: h }
                            }
                            _ => return Err(thrown(INVALID_CAST)),
                        },
                        other => {
                            return Err(ExecError::Invalid(format!("unbox on {}", other.kind().describe())))
                        }
                    };
                    self.push(Value::ByRef(ptr));
                }
                Instr::UnboxAny(token) => {
                    let v = self.pop()?;
                    let ty = self.type_token(memory, token)?;
                    let out = self.unbox_any(memory, v, ty)?;
                    self.push(out);
                }
                Instr::IsInst(token) => {
                    let v = self.pop()?;
                    let ty = self.type_token(memory, token)?;
                    let out = self.cast(memory, v, ty, false)?;
                    self.push(out);
                }
                Instr::CastClass(token) => {
                    let v = self.pop()?;
                    let ty = self.type_token(memory, token)?;
                    let out = self.cast(memory, v, ty, true)?;
                    self.push(out);
                }
                Instr::LdToken(token) => {
                    let value = match memory.resolve(token, self.top_ref().method, &self.top_ref().instantiation).map_err(ExecError::Memory)? {
                        Resolved::Type(ty) => Value::TypeHandle(ty),
                        // A field handle: what an array initialiser hands
                        // `RuntimeHelpers.InitializeArray`, and nothing else in C# makes one.
                        Resolved::Field(field) | Resolved::Static(_, field) => Value::FieldHandle(field),
                        Resolved::Method(_)
                        | Resolved::Instantiated(..)
                        | Resolved::ArrayAccessor { .. }
                        | Resolved::DelegateInvoke { .. } => {
                            return Err(ExecError::Unsupported(
                                "ldtoken of a method handle is not implemented".to_string(),
                            ))
                        }
                        Resolved::String(_) => {
                            return Err(ExecError::Invalid(format!("token 0x{:08x} is a string, not a handle", token.0)))
                        }
                    };
                    self.push(value);
                }
                Instr::SizeOf(token) => {
                    let ty = self.type_token(memory, token)?;
                    match memory.type_size(ty).map_err(ExecError::Memory)? {
                        Some(size) => self.push(Value::I32(size as i32)),
                        None => {
                            let name = memory.describe_type(ty);
                            return Err(ExecError::Unsupported(format!(
                                "the size of '{name}' is not known to the interpreter"
                            )));
                        }
                    }
                }

                Instr::Unsupported { byte, name } => {
                    return Err(ExecError::Unsupported(format!(
                        "{name} (0x{byte:02x}) at IL_{:04x} is an opcode this interpreter does not implement",
                        decoded.offset
                    )))
                }
                // No catch-all: since `leave` and `endfinally` every `Instr` the decoder
                // names has an arm, so one added without an arm is a compile error rather
                // than a refusal a user finds.
            }

            self.top().ip = next;
        }
    }

    // ------------------------------------------------------------------ tokens

    fn resolve<M: Memory>(&self, memory: &mut M, token: Token) -> Exec<Resolved, M::Error> {
        let frame = self.top_ref();
        memory.resolve(token, frame.method, &frame.instantiation).map_err(ExecError::Memory)
    }

    fn field_or_static<M: Memory>(&self, memory: &mut M, token: Token) -> Exec<Resolved, M::Error> {
        match self.resolve(memory, token)? {
            r @ (Resolved::Field(_) | Resolved::Static(..)) => Ok(r),
            other => Err(ExecError::Invalid(format!(
                "token 0x{:08x} is {other:?}, not a field",
                token.0
            ))),
        }
    }

    fn static_field<M: Memory>(&self, memory: &mut M, token: Token) -> Exec<(TypeId, FieldId), M::Error> {
        match self.resolve(memory, token)? {
            Resolved::Static(ty, field) => Ok((ty, field)),
            // An implementation with one static table gives no type; the arena is one.
            Resolved::Field(f) => Ok((TypeId(0), f)),
            other => Err(ExecError::Invalid(format!(
                "token 0x{:08x} is {other:?}, not a field",
                token.0
            ))),
        }
    }

    fn type_token<M: Memory>(&self, memory: &mut M, token: Token) -> Exec<TypeId, M::Error> {
        match self.resolve(memory, token)? {
            Resolved::Type(ty) => Ok(ty),
            other => Err(ExecError::Invalid(format!(
                "token 0x{:08x} is {other:?}, not a type",
                token.0
            ))),
        }
    }

    fn string<M: Memory>(&self, memory: &mut M, token: Token) -> Exec<String, M::Error> {
        match self.resolve(memory, token)? {
            Resolved::String(text) => Ok(text),
            other => Err(ExecError::Invalid(format!(
                "token 0x{:08x} is {other:?}, not a string",
                token.0
            ))),
        }
    }

    /// The method a call token names, and the instantiation its body runs under.
    ///
    /// A plain `MethodDef` or `MemberRef` names a method of a non-generic type and runs
    /// under no instantiation at all — C# spells a member of a generic type as a
    /// `MemberRef` whose parent is a `TypeSpec`, even from inside that type, so the
    /// caller's own arguments are never the right thing to inherit here. Where the token
    /// does carry arguments, `Memory` has already substituted the caller's into them.
    fn method<M: Memory>(&self, memory: &mut M, token: Token) -> Exec<(MethodId, Instantiation), M::Error> {
        match self.resolve(memory, token)? {
            Resolved::Method(m) => Ok((m, Instantiation::default())),
            Resolved::Instantiated(m, inst) => Ok((m, inst)),
            other => Err(ExecError::Invalid(format!(
                "token 0x{:08x} is {other:?}, not a method",
                token.0
            ))),
        }
    }

    // ------------------------------------------------------------------ raw memory

    /// The block a [`ManagedPtr::Stack`] names, while the frame that made it is still running.
    fn block<E>(&self, block: u32) -> Exec<&StackBlock, E> {
        let found = self.blocks.get(block as usize).ok_or_else(|| ExecError::Invalid(format!("stackalloc block {block} does not exist")))?;
        if self.frame_by_id(found.frame).is_none() {
            return Err(ExecError::Refused(
                "a pointer into the stackalloc memory of a method that has already returned is not followed: that memory is gone".to_string(),
            ));
        }
        Ok(found)
    }

    /// One number read out of a `localloc` block, at the width the instruction named.
    fn stack_read<E>(&self, block: u32, offset: u32, to: ConvTo) -> Exec<Value, E> {
        let found = self.block(block)?;
        let (start, width) = (offset as usize, width_of(to));
        let Some(bytes) = found.bytes.get(start..start + width) else { return Err(outside_block("read", width, found.bytes.len())) };
        if !found.written[start..start + width].iter().all(|written| *written) {
            return Err(ExecError::Refused(
                "reading stackalloc memory that nothing has written yet, in a method that does not zero its locals (CoreLib is compiled with SkipLocalsInit): in the program that read gives whatever the stack held, which the interpreter does not have"
                    .to_string(),
            ));
        }
        Ok(from_bytes(bytes, to))
    }

    /// One number written into a `localloc` block, at the width the instruction named.
    fn stack_write<E>(&mut self, block: u32, offset: u32, value: &Value, to: ConvTo) -> Exec<(), E> {
        let bytes = scalar_bytes(value, to)?;
        self.stack_store(block, offset, &bytes)
    }

    fn stack_store<E>(&mut self, block: u32, offset: u32, bytes: &[u8]) -> Exec<(), E> {
        self.block::<E>(block)?;
        let found = &mut self.blocks[block as usize];
        let (start, width) = (offset as usize, bytes.len());
        if start + width > found.bytes.len() {
            return Err(outside_block("write", width, found.bytes.len()));
        }
        found.bytes[start..start + width].copy_from_slice(bytes);
        found.written[start..start + width].fill(true);
        Ok(())
    }

    /// `ldind`/`ldobj` through a pointer to a value the interpreter holds whole -- a
    /// character of a string, an element of an array the evaluation built -- that an
    /// unverifiable instruction may name at another type (`ldind.u1` through a `char*`):
    /// the value where the instruction's width and kind are the value's own, converted
    /// where only the sign differs, and refused where they are not, since a part of a value
    /// or two values read as one is a reinterpretation of bytes the interpreter does not have.
    fn load_number<M: Memory>(&mut self, memory: &mut M, ptr: &ManagedPtr, to: Option<ConvTo>) -> Exec<Value, M::Error> {
        let held = match ptr {
            ManagedPtr::StrChar { .. } => Some(ConvTo::U2),
            ManagedPtr::BuiltElement { array, .. } => match self.heap.get(*array as usize) {
                Some(Built::Array { element, .. }) => {
                    let element = *element;
                    memory.scalar(element).map_err(ExecError::Memory)?
                }
                _ => None,
            },
            _ => None,
        };
        let value = self.deref(memory, ptr)?;
        let float = |kind: ConvTo| matches!(kind, ConvTo::R4 | ConvTo::R8 | ConvTo::RUn);
        match (held, to) {
            (Some(held), Some(to)) if held == to => Ok(value),
            (Some(held), Some(to)) if width_of(held) == width_of(to) && float(held) == float(to) => {
                if float(to) {
                    Ok(value)
                } else {
                    convert(value, to)
                }
            }
            (Some(_), to) if to.is_some() || matches!(ptr, ManagedPtr::StrChar { .. }) => Err(ExecError::Refused(format!(
                "reading {} through a pointer to {}: a part of a value, or several read as one, is a reinterpretation of bytes the interpreter does not hold",
                to.map_or_else(|| "a value that is not one number".to_string(), |to| format!("{} byte(s)", width_of(to))),
                describe_pointer(ptr),
            ))),
            _ => Ok(value),
        }
    }

    /// `ldobj`/`stobj`/`initobj` through a pointer into a `localloc` block name a type, not
    /// a width: the width of the one number a value of that type is, or a refusal naming the
    /// type -- a struct's bytes are a layout this interpreter does not have.
    fn stack_scalar<M: Memory>(&self, memory: &mut M, ty: TypeId, doing: &str) -> Exec<ConvTo, M::Error> {
        match memory.scalar(ty).map_err(ExecError::Memory)? {
            Some(to) => Ok(to),
            None => Err(ExecError::Refused(format!(
                "{doing} a '{}' in stackalloc memory: only a number is read from or written to it, and how a value of that type lies in bytes is not known to the interpreter",
                memory.describe_type(ty)
            ))),
        }
    }

    /// The entry of [`Interpreter::texts`] for a string: the program's (`owner`), found again
    /// if it was met before, or one the evaluation holds as characters, new every time
    /// ([`Text`] says why).
    fn text<E>(&mut self, text: &str, owner: Option<(Ref, FieldId)>) -> Exec<u32, E> {
        if owner.is_some() {
            if let Some(found) = self.texts.iter().position(|t| t.owner == owner) {
                return Ok(found as u32);
            }
        }
        let units: Vec<u16> = text.encode_utf16().collect();
        // The same characters are stored once; the entries stay apart.
        let units = match self.texts.iter().find(|t| *t.units == *units) {
            Some(same) => same.units.clone(),
            None => {
                if self.heap_values + units.len() as u64 > self.budget.heap_values {
                    return Err(ExecError::Budget("heap"));
                }
                self.heap_values += units.len() as u64;
                std::sync::Arc::from(units)
            }
        };
        self.texts.push(Text { units, owner });
        Ok(self.texts.len() as u32 - 1)
    }

    /// A pointer moved by `bytes`, where it is one whose target the interpreter holds as a
    /// run of numbers of a known width: a `localloc` block (any byte), a string's characters
    /// (two bytes each) or an array this evaluation built (its element's width). `None` for
    /// every other pointer, which has no neighbours the interpreter could name.
    ///
    /// **The move stays inside what the pointer points into** -- from its first byte to one
    /// past its last, the end every loop names -- and lands on a whole element; anything else
    /// is refused, since where it would land is an address question and nothing here has one.
    fn moved<M: Memory>(&mut self, memory: &mut M, ptr: &ManagedPtr, bytes: i64) -> Exec<Option<ManagedPtr>, M::Error> {
        let within = |at: i64, len: usize, what: &str| -> Exec<u32, M::Error> {
            if (0..=len as i64).contains(&at) {
                Ok(at as u32)
            } else {
                Err(ExecError::Refused(format!(
                    "pointer arithmetic that leaves {what} it started in (to {at} of {len}): where that lands is an address the interpreter does not have"
                )))
            }
        };
        let whole = |size: i64, what: &str| -> Exec<i64, M::Error> {
            if bytes % size == 0 {
                Ok(bytes / size)
            } else {
                Err(ExecError::Refused(format!("pointer arithmetic that lands inside {what} ({bytes} bytes, where one is {size}): the interpreter holds whole values, not their bytes")))
            }
        };
        Ok(Some(match ptr {
            ManagedPtr::Stack { block, offset } => {
                let len = self.block(*block)?.bytes.len();
                ManagedPtr::Stack { block: *block, offset: within(i64::from(*offset) + bytes, len, "the stackalloc block")? }
            }
            ManagedPtr::StrChar { text, index } => {
                let entry = self.texts.get(*text as usize).ok_or_else(|| ExecError::Invalid(format!("string {text} does not exist")))?;
                let index = within(i64::from(*index) + whole(2, "a character of a string")?, entry.units.len(), "the string")?;
                match entry.owner {
                    Some((obj, field)) if index == 0 => ManagedPtr::Field { obj, field },
                    _ => ManagedPtr::StrChar { text: *text, index },
                }
            }
            ManagedPtr::BuiltElement { array, index } => {
                let Some(Built::Array { element, items, .. }) = self.heap.get(*array as usize) else { return Ok(None) };
                let (element, len) = (*element, items.len());
                let Some(kind) = memory.scalar(element).map_err(ExecError::Memory)? else { return Ok(None) };
                let index = within(i64::from(*index) + whole(width_of(kind) as i64, "an element of the array")?, len, "the array")?;
                ManagedPtr::BuiltElement { array: *array, index }
            }
            _ => return Ok(None),
        }))
    }

    /// `add` or `sub` with a pointer the evaluation holds among its operands (unverifiable
    /// IL: `p + i * sizeof(T)` over a `stackalloc` buffer or a `fixed` array): a pointer
    /// moved by bytes ([`Interpreter::moved`]), or the distance between two pointers into
    /// one thing. `false`, with the stack untouched, where neither operand is a pointer.
    fn pointer_arithmetic<M: Memory>(&mut self, memory: &mut M, subtract: bool) -> Exec<bool, M::Error> {
        let stack = &self.top_ref().stack;
        let n = stack.len();
        if n < 2 || !(matches!(stack[n - 1], Value::ByRef(_)) || matches!(stack[n - 2], Value::ByRef(_))) {
            return Ok(false);
        }
        let b = self.pop()?;
        let a = self.pop()?;
        let no_address = |ptr: &ManagedPtr| -> ExecError<M::Error> {
            ExecError::Refused(format!(
                "pointer arithmetic on a managed pointer to {}: it has no address the interpreter could move",
                describe_pointer(ptr)
            ))
        };
        let out = match (&a, &b, subtract) {
            (Value::ByRef(p), n @ (Value::I32(_) | Value::NativeInt(_)), _) | (n @ (Value::I32(_) | Value::NativeInt(_)), Value::ByRef(p), false) => {
                let bytes = n.as_i64().unwrap_or_default();
                let bytes = if subtract { bytes.wrapping_neg() } else { bytes };
                match self.moved(memory, p, bytes)? {
                    Some(moved) => Value::ByRef(moved),
                    None => return Err(no_address(p)),
                }
            }
            (Value::ByRef(p), Value::ByRef(q), true) => match self.pointer_distance(memory, p, q)? {
                Some(bytes) => Value::NativeInt(bytes),
                None => {
                    return Err(ExecError::Refused(
                        "the distance between two pointers that do not point into the same stackalloc block, string or array: it is a difference of addresses the interpreter does not have"
                            .to_string(),
                    ))
                }
            },
            _ => {
                return Err(ExecError::Refused(format!(
                    "'{}' on {} and {}: a pointer the evaluation holds is not a number",
                    if subtract { "sub" } else { "add" },
                    a.kind().describe(),
                    b.kind().describe()
                )))
            }
        };
        self.push(out);
        Ok(true)
    }

    /// A pointer to the first character of a string the program holds, as the character
    /// pointer it is: `ldflda _firstChar` leaves it a field pointer (so `conv.u` on it is
    /// still the program's address), and a pointer moved off it and back is that field
    /// pointer again ([`Interpreter::moved`]), so the two spellings never both exist for one
    /// place -- but a comparison with a pointer further into the same string needs them in
    /// one vocabulary.
    fn canonical(&self, ptr: &ManagedPtr) -> ManagedPtr {
        if let ManagedPtr::Field { obj, field } = ptr {
            if let Some(text) = self.texts.iter().position(|t| t.owner == Some((*obj, *field))) {
                return ManagedPtr::StrChar { text: text as u32, index: 0 };
            }
        }
        ptr.clone()
    }

    /// `p - q` in bytes, for two pointers into the same block, string or built array.
    fn pointer_distance<M: Memory>(&mut self, memory: &mut M, p: &ManagedPtr, q: &ManagedPtr) -> Exec<Option<i64>, M::Error> {
        let (p, q) = (&self.canonical(p), &self.canonical(q));
        Ok(match (p, q) {
            (ManagedPtr::Stack { block: a, offset: i }, ManagedPtr::Stack { block: b, offset: j }) if a == b => {
                self.block(*a)?;
                Some(i64::from(*i) - i64::from(*j))
            }
            (ManagedPtr::StrChar { text: a, index: i }, ManagedPtr::StrChar { text: b, index: j }) if a == b => Some((i64::from(*i) - i64::from(*j)) * 2),
            (ManagedPtr::BuiltElement { array: a, index: i }, ManagedPtr::BuiltElement { array: b, index: j }) if a == b => {
                let Some(Built::Array { element, .. }) = self.heap.get(*a as usize) else { return Ok(None) };
                let element = *element;
                memory.scalar(element).map_err(ExecError::Memory)?.map(|kind| (i64::from(*i) - i64::from(*j)) * width_of(kind) as i64)
            }
            _ => None,
        })
    }

    /// How two managed pointers compare, where the interpreter can say without an address:
    /// two pointers into one `localloc` block, one string or one array are ordered as their
    /// offsets are (`p < end`, which C# compiles to an unsigned comparison). `None` leaves
    /// the comparison to the rules that were there before -- identity, for every other pair.
    ///
    /// Two pointers into *different* things are unequal, with two exceptions that are
    /// refused: a pointer one past the end of a `localloc` block against the start of
    /// another (adjacent on the real stack or not: unknown), and pointers into two strings
    /// the evaluation holds with the same text (one object or two: unknown, [`Text`]). An
    /// *ordering* of pointers into different things is always refused.
    fn compare_pointers<E>(&self, x: &ManagedPtr, y: &ManagedPtr, how: Comparison, unsigned: bool) -> Option<Exec<bool, E>> {
        let (x, y) = (&self.canonical(x), &self.canonical(y));
        let ordered =|i: u32, j: u32| Some(Ok(compare_ints(i64::from(i), i64::from(j), u64::from(i), u64::from(j), how, unsigned)));
        match (x, y) {
            (ManagedPtr::Stack { block: a, offset: i }, ManagedPtr::Stack { block: b, offset: j }) if a == b => match self.block(*a) {
                Ok(_) => ordered(*i, *j),
                Err(e) => Some(Err(e)),
            },
            (ManagedPtr::StrChar { text: a, index: i }, ManagedPtr::StrChar { text: b, index: j }) if a == b => ordered(*i, *j),
            (ManagedPtr::BuiltElement { array: a, index: i }, ManagedPtr::BuiltElement { array: b, index: j }) if a == b => ordered(*i, *j),
            (ManagedPtr::Element { array: a, index: i }, ManagedPtr::Element { array: b, index: j }) if a == b => ordered(*i, *j),
            (ManagedPtr::Stack { .. } | ManagedPtr::StrChar { .. }, _) | (_, ManagedPtr::Stack { .. } | ManagedPtr::StrChar { .. }) => {
                if how != Comparison::Equal {
                    return Some(Err(ExecError::Refused(
                        "ordering two pointers that do not point into the same stackalloc block or string: which comes first is a question about addresses the interpreter does not have"
                            .to_string(),
                    )));
                }
                let unknown = match (x, y) {
                    (ManagedPtr::Stack { block: a, offset: i }, ManagedPtr::Stack { block: b, offset: j }) => {
                        let end = |block: u32, offset: u32| self.blocks.get(block as usize).is_none_or(|found| offset as usize >= found.bytes.len());
                        (end(*a, *i) || end(*b, *j)).then_some("a pointer one past the end of a stackalloc block may or may not be the start of another")
                    }
                    (ManagedPtr::StrChar { text: a, .. }, ManagedPtr::StrChar { text: b, .. }) => match (self.texts.get(*a as usize), self.texts.get(*b as usize)) {
                        (Some(s), Some(t)) if s.owner.is_some() && t.owner.is_some() => None,
                        (Some(s), Some(t)) if s.units != t.units => None,
                        _ => Some("two strings this evaluation built with the same text may or may not be one object"),
                    },
                    _ => None,
                };
                Some(match unknown {
                    Some(why) => Err(ExecError::Refused(format!("comparing two pointers the evaluation holds: {why}"))),
                    None => Ok(false),
                })
            }
            _ => None,
        }
    }

    // ------------------------------------------------------------------ pointers

    /// Read through a managed pointer.
    ///
    /// A pointer into a frame is followed to that frame by its number, wherever the
    /// reader is; a frame that has returned is gone, and a pointer into it is refused
    /// rather than answered against whatever frame has its slot now.
    fn deref<M: Memory>(&mut self, memory: &mut M, ptr: &ManagedPtr) -> Exec<Value, M::Error> {
        self.enter()?;
        let out = self.deref_inner(memory, ptr);
        self.leave();
        out
    }

    fn deref_inner<M: Memory>(&mut self, memory: &mut M, ptr: &ManagedPtr) -> Exec<Value, M::Error> {
        match ptr {
            ManagedPtr::Field { obj, field } => {
                memory.read_field(*obj, *field).map_err(ExecError::Memory)
            }
            ManagedPtr::Element { array, index } => match memory.read_element(*array, &[*index]) {
                Ok(value) => Ok(value),
                // Only a pointer `ldelema` did not make can be outside its array: what
                // `GetArrayDataReference` gives for an empty one, or `Unsafe.Add` past the end.
                Err(_) if *index >= memory.array_length(*array).map_err(ExecError::Memory)? => Err(past_the_end()),
                Err(e) => Err(ExecError::Memory(e)),
            },
            ManagedPtr::Local { frame, slot } => {
                let frame = self.frame_by_id(*frame).ok_or_else(returned_frame)?;
                frame
                    .locals
                    .get(*slot as usize)
                    .cloned()
                    .flatten()
                    .ok_or_else(|| ExecError::Refused(format!("local {slot} has not been written")))
            }
            ManagedPtr::Argument { frame, slot } => {
                let frame = self.frame_by_id(*frame).ok_or_else(returned_frame)?;
                frame
                    .arguments
                    .get(*slot as usize)
                    .cloned()
                    .ok_or_else(|| ExecError::Invalid(format!("argument {slot} does not exist")))
            }
            ManagedPtr::Temp { frame, slot } => {
                let frame = self.frame_by_id(*frame).ok_or_else(returned_frame)?;
                frame
                    .temps
                    .get(*slot as usize)
                    .cloned()
                    .ok_or_else(|| ExecError::Invalid(format!("temporary {slot} does not exist")))
            }
            ManagedPtr::Pinned(i) => self
                .pinned
                .get(*i as usize)
                .cloned()
                .ok_or_else(|| ExecError::Invalid(format!("pinned value {i} does not exist"))),
            ManagedPtr::Static { ty, field } => memory.read_static(*ty, *field).map_err(ExecError::Memory),
            ManagedPtr::FieldOf { base, field } => {
                let holder = self.deref(memory, base)?;
                self.read_field_of(memory, holder, *field)
            }
            ManagedPtr::Unboxed { obj } => memory.unbox(*obj).map_err(ExecError::Memory),
            ManagedPtr::BuiltField { obj, field } => self.built_read(*obj, *field),
            ManagedPtr::BuiltBox { obj } => match self.built(*obj)? {
                Built::Box { value, .. } => Ok(value.clone()),
                _ => Err(ExecError::Invalid("a pointer into a box that is not one".to_string())),
            },
            // `element_at` checks the index before `ldelema` makes one of these, so one
            // outside its array was made by `GetArrayDataReference` or `Unsafe.Add`.
            ManagedPtr::BuiltElement { array, index } => self.built_items(*array)?.get(*index as usize).cloned().ok_or_else(past_the_end),
            // A read that names no width: `ldind` and `ldobj` never come here for one of
            // these (their arms read the block themselves), so this is a pointer handed to
            // something that takes a reference to a whole value -- a `constrained.` call on a
            // reference type, an intrinsic's argument -- and how wide that value is, the
            // pointer does not say.
            ManagedPtr::Stack { .. } => Err(ExecError::Refused(
                "reading through a pointer into stackalloc memory where nothing says how many bytes the value is: the block is bytes, not values".to_string(),
            )),
            // One UTF-16 code unit, or the terminating NUL every string carries after its
            // last (`fixed (char* p = s)` loops end on it).
            ManagedPtr::StrChar { text, index } => {
                let units = &self.texts.get(*text as usize).ok_or_else(|| ExecError::Invalid(format!("string {text} does not exist")))?.units;
                match (*index as usize).cmp(&units.len()) {
                    std::cmp::Ordering::Less => Ok(Value::I32(i32::from(units[*index as usize]))),
                    std::cmp::Ordering::Equal => Ok(Value::I32(0)),
                    std::cmp::Ordering::Greater => Err(past_the_end()),
                }
            }
        }
    }

    /// Write through a managed pointer. Into the debuggee it is `Memory`'s to refuse; into
    /// a frame, a temporary, a pinned value or a field of any of those it is ours, and it
    /// is exactly the write §8 question 1 wants to land on the copy.
    fn store<M: Memory>(&mut self, memory: &mut M, ptr: &ManagedPtr, value: Value) -> Exec<(), M::Error> {
        self.enter()?;
        let out = self.store_inner(memory, ptr, value);
        self.leave();
        out
    }

    fn store_inner<M: Memory>(&mut self, memory: &mut M, ptr: &ManagedPtr, value: Value) -> Exec<(), M::Error> {
        match ptr {
            ManagedPtr::Field { obj, field } => {
                let stored = memory.write_field(*obj, *field, value);
                self.program_store(memory, stored, StoreTarget::Field(*field, *obj))
            }
            ManagedPtr::Element { array, index } => {
                let stored = memory.write_element(*array, &[*index], value);
                self.program_store(memory, stored, StoreTarget::Element(*array))
            }
            ManagedPtr::Local { frame, slot } => {
                let frame = self.frame_by_id_mut(*frame).ok_or_else(returned_frame)?;
                let slot = frame
                    .locals
                    .get_mut(*slot as usize)
                    .ok_or_else(|| ExecError::Invalid(format!("local {slot} does not exist")))?;
                *slot = Some(value);
                Ok(())
            }
            ManagedPtr::Argument { frame, slot } => {
                let frame = self.frame_by_id_mut(*frame).ok_or_else(returned_frame)?;
                let slot = frame
                    .arguments
                    .get_mut(*slot as usize)
                    .ok_or_else(|| ExecError::Invalid(format!("argument {slot} does not exist")))?;
                *slot = value;
                Ok(())
            }
            ManagedPtr::Temp { frame, slot } => {
                let frame = self.frame_by_id_mut(*frame).ok_or_else(returned_frame)?;
                let slot = frame
                    .temps
                    .get_mut(*slot as usize)
                    .ok_or_else(|| ExecError::Invalid(format!("temporary {slot} does not exist")))?;
                *slot = value;
                Ok(())
            }
            ManagedPtr::Pinned(i) => {
                let slot = self
                    .pinned
                    .get_mut(*i as usize)
                    .ok_or_else(|| ExecError::Invalid(format!("pinned value {i} does not exist")))?;
                *slot = value;
                Ok(())
            }
            ManagedPtr::Static { ty, field } => {
                let stored = memory.write_static(*ty, *field, value);
                self.program_store(memory, stored, StoreTarget::Static(*field))
            }
            // Rewrite the field in a copy of what `base` reaches, then store the copy back
            // through `base`: the write lands wherever the struct lives, and nowhere else.
            ManagedPtr::FieldOf { base, field } => {
                let mut holder = self.deref(memory, base)?;
                match &mut holder {
                    Value::Obj(r) => {
                        let stored = memory.write_field(*r, *field, value);
                        return self.program_store(memory, stored, StoreTarget::Field(*field, *r));
                    }
                    // A reference to an object we built: the store lands in our heap, and
                    // the pointer that led here does not change.
                    Value::Built(h) => return self.built_write(*h, *field, value),
                    Value::Struct { .. } => {
                        if !holder.set_struct_field(*field, value) {
                            return Err(ExecError::Invalid("storing to a field the value type does not have".to_string()));
                        }
                    }
                    // A primitive's one field is the value itself.
                    _ => holder = value,
                }
                self.store(memory, base, holder)
            }
            ManagedPtr::Unboxed { .. } => Err(ExecError::Refused(
                "an evaluation does not write to the debuggee; the interpreter reached a store into a boxed value".to_string(),
            )),
            // §8 question 1 is about the debuggee, and these are not in it: a store here is
            // a constructor filling in the object it was handed, which is the whole reason
            // a local heap lets one run.
            ManagedPtr::BuiltField { obj, field } => self.built_write(*obj, *field, value),
            ManagedPtr::BuiltBox { obj } => match self.heap.get_mut(*obj as usize) {
                Some(Built::Box { value: boxed, .. }) => {
                    *boxed = value;
                    Ok(())
                }
                _ => Err(ExecError::Invalid("a store into a box that is not one".to_string())),
            },
            ManagedPtr::BuiltElement { array, index } => match self.heap.get_mut(*array as usize) {
                Some(Built::Array { items, .. }) => match items.get_mut(*index as usize) {
                    Some(slot) => {
                        *slot = value;
                        Ok(())
                    }
                    None => Err(past_the_end()),
                },
                _ => Err(ExecError::Invalid("an element store into something that is not a built array".to_string())),
            },
            ManagedPtr::Stack { .. } => Err(ExecError::Refused(
                "writing through a pointer into stackalloc memory where nothing says how many bytes the value is: the block is bytes, not values".to_string(),
            )),
            // A string is immutable. CoreLib does write into one -- the string it has just
            // allocated -- but that string is the program's, never one of these.
            ManagedPtr::StrChar { .. } => Err(ExecError::Refused(
                "writing a character into a string through a pointer: a string the evaluation reads is not written".to_string(),
            )),
        }
    }

    /// `ldobj`/`ldind`: what a pointer on the stack refers to. A managed pointer is
    /// followed; an unmanaged one -- a `native int` the program made from a managed pointer
    /// with `conv.u` -- reads the debuggee's memory at that address, as many bytes as the
    /// instruction names.
    fn load_through<M: Memory>(&mut self, memory: &mut M, ptr: Value, kind: Option<Option<ConvTo>>, what: &str) -> Exec<Value, M::Error> {
        match ptr {
            Value::ByRef(p) => self.deref(memory, &p),
            Value::NativeInt(0) => Err(thrown(NULL_REFERENCE)),
            Value::NativeInt(address) => {
                let Some(kind) = kind else {
                    return Err(ExecError::Unsupported(
                        "reading a typed value through an unmanaged pointer is not implemented; only ldind is".to_string(),
                    ));
                };
                let Some(to) = kind else {
                    return Err(ExecError::Unsupported(
                        "reading an object reference through an unmanaged pointer is not implemented".to_string(),
                    ));
                };
                let size = width_of(to);
                let bytes = memory.read_memory(address as u64, size).map_err(ExecError::Memory)?;
                if bytes.len() < size {
                    return Err(ExecError::Invalid(format!("read {} of {size} bytes at 0x{address:x}", bytes.len())));
                }
                Ok(from_bytes(&bytes, to))
            }
            // **A value type's `this` at the entry.** A struct method's `this` is a pointer
            // to the value (I.8.9.7), but the receiver an evaluation starts from -- a struct
            // local the user expanded, whose `ToString` override renders it -- is the
            // program's value itself, for which no pointer of the interpreter's exists, so
            // it arrives as a reference to that value. `ldobj` through it is the copy
            // `ldobj` through the pointer would have made (`DateTime.ToString` is
            // `ldarg.0; ldobj DateTime; ...`, and was refused here as "ldobj through an object
            // reference", 2026-10-20). Only a value: through a reference to an object, the
            // instruction stays the error it is.
            Value::Obj(r) if !r.is_null() => match memory.unbox(r).map_err(ExecError::Memory)? {
                Value::Obj(_) => Err(ExecError::Invalid(format!("{what} through {}", Value::Obj(r).kind().describe()))),
                value => Ok(value),
            },
            other => Err(ExecError::Invalid(format!("{what} through {}", other.kind().describe()))),
        }
    }

    fn store_through<M: Memory>(&mut self, memory: &mut M, ptr: Value, value: Value, what: &str) -> Exec<(), M::Error> {
        match ptr {
            Value::ByRef(p) => self.store(memory, &p, value),
            Value::NativeInt(0) => Err(thrown(NULL_REFERENCE)),
            Value::NativeInt(_) => {
                if self.wrote.is_none() {
                    self.wrote = Some("a store through an unmanaged pointer".to_string());
                }
                Err(ExecError::Refused(
                    "an evaluation does not write to the debuggee; the interpreter reached a store through an unmanaged pointer".to_string(),
                ))
            }
            other => Err(ExecError::Invalid(format!("{what} through {}", other.kind().describe()))),
        }
    }

    /// `ldfld` on whatever is on the stack: an object, a struct held by value, a pointer
    /// to either, a boxed value, or a primitive -- whose only field, `m_value`, is itself
    /// (`Int32.GetHashCode()` is `ldarg.0; ldfld m_value; ret`).
    fn read_field_of<M: Memory>(&mut self, memory: &mut M, target: Value, field: FieldId) -> Exec<Value, M::Error> {
        self.enter()?;
        let out = self.read_field_of_inner(memory, target, field);
        self.leave();
        out
    }

    fn read_field_of_inner<M: Memory>(&mut self, memory: &mut M, target: Value, field: FieldId) -> Exec<Value, M::Error> {
        match target {
            Value::Obj(r) if r.is_null() => Err(self.null_reference("a field of")),
            Value::Obj(r) => memory.read_field(r, field).map_err(ExecError::Memory),
            Value::Built(h) => self.built_read(h, field),
            Value::Struct { .. } => target
                .struct_field(field)
                .cloned()
                .ok_or_else(|| ExecError::Invalid("reading a field the value type does not have".to_string())),
            Value::ByRef(ptr) => {
                let holder = self.deref(memory, &ptr)?;
                self.read_field_of(memory, holder, field)
            }
            Value::NativeInt(0) => Err(self.null_reference("a field of")),
            Value::I32(_) | Value::I64(_) | Value::F(_) => Ok(target),
            Value::NativeInt(_) => Err(ExecError::Unsupported(
                "reading a field through an unmanaged pointer is not implemented".to_string(),
            )),
            Value::Str(text) => match memory.string_field(&text, field).map_err(ExecError::Memory)? {
                Some(value) => Ok(value),
                None => Err(ExecError::Unsupported(format!(
                    "reading '{}' of {} on the stack is not implemented",
                    memory.describe_field(field),
                    Value::Str(text).kind().describe()
                ))),
            },
            other => Err(ExecError::Unsupported(format!(
                "reading '{}' of {} on the stack is not implemented",
                memory.describe_field(field),
                other.kind().describe()
            ))),
        }
    }

    fn write_field_of<M: Memory>(&mut self, memory: &mut M, target: Value, field: FieldId, value: Value) -> Exec<(), M::Error> {
        match target {
            Value::Obj(r) if r.is_null() => Err(self.null_reference("a field of")),
            Value::Obj(r) => {
                let stored = memory.write_field(r, field, value);
                self.program_store(memory, stored, StoreTarget::Field(field, r))
            }
            Value::Built(h) => self.built_write(h, field, value),
            Value::NativeInt(0) => Err(self.null_reference("a field of")),
            Value::ByRef(ptr) => self.store(memory, &ManagedPtr::FieldOf { base: Box::new(ptr), field }, value),
            other => Err(ExecError::Unsupported(format!(
                "writing a field of {} on the stack is not implemented",
                other.kind().describe()
            ))),
        }
    }

    /// The array and index an element access names, checked the way the CLR checks them:
    /// a null array is a `NullReferenceException` and an index outside the array is an
    /// `IndexOutOfRangeException` -- a *throw*, which is what the program would have done,
    /// and not a refusal, which is what this interpreter says about itself.
    /// `Get`, `Set` or `Address` on a multi-dimensional array (II.14.2). The receiver is
    /// under the indices on the stack, exactly as a call's arguments are, and `Get` is a
    /// read of an element the debuggee already holds -- no allocation, no func-eval.
    /// `callvirt Predicate<T>::Invoke(T)` and its family: pop the receiver and the
    /// arguments, and hand them to [`Memory::invoke_delegate`].
    ///
    /// **Which delegate it is, is read off the receiver and nowhere else.** A lambda from
    /// the expression is a [`Value::Lambda`] and has no object anywhere; a delegate the
    /// program made is an ordinary [`Value::Obj`]. Turning one into the other here is the
    /// only place in `cil` that knows both exist, and it keeps [`Delegate`] -- which the
    /// implementation receives -- the single vocabulary for "something callable that is not
    /// a body we can enter".
    ///
    /// A null receiver is a **throw**, not a refusal: `((Predicate<int>)null)(1)` raises in
    /// the program too, and §8 question 4 is that we answer what the runtime would.
    fn delegate_invoke<M: Memory>(
        &mut self,
        memory: &mut M,
        arguments: usize,
        returns_value: bool,
    ) -> Exec<Option<Value>, M::Error> {
        let stack_len = self.top_ref().stack.len();
        if stack_len < arguments {
            return Err(ExecError::Invalid(format!(
                "invoking a delegate that takes {arguments} value(s) including its receiver, \
                 with {stack_len} on the stack"
            )));
        }
        let mut popped: Vec<Value> = self.top().stack.split_off(stack_len - arguments);
        // `arguments` counts the receiver, so there is always at least one: an `Invoke`
        // with no `this` is not an `Invoke`.
        if popped.is_empty() {
            return Err(ExecError::Invalid(
                "a delegate invocation arrived with no receiver".to_string(),
            ));
        }
        let receiver = popped.remove(0);
        // A delegate interpreted code made: its method is interpreted here, with the
        // arguments exactly as they are -- a box stays the box its method may mutate.
        if let Value::Built(h) = receiver {
            if let Some(Built::Delegate { target, function, .. }) = self.heap.get(h as usize) {
                let (target, function) = (target.clone(), function.clone());
                return self.invoke_built_delegate(memory, target, function, popped, returns_value);
            }
        }
        let delegate = match receiver {
            Value::Lambda(index) => Delegate::Expression(index),
            Value::Obj(r) if r.is_null() => return Err(self.null_reference("invoking")),
            Value::Obj(r) => Delegate::Object(r),
            other => {
                return Err(ExecError::Invalid(format!(
                    "invoking a delegate on {}, which is not one",
                    other.kind().describe()
                )))
            }
        };
        // A lambda reads its arguments as values, and the implementation cannot see our heap:
        // a boxed element goes over as what the box holds.
        let popped: Vec<Value> = popped.into_iter().map(|v| self.box_contents(&v).unwrap_or(v)).collect();
        // **A lambda that fails under a `catch` is refused.** The implementation evaluates the
        // body and reports a throw in it as an error of its own, which this crate cannot tell
        // from any other failure -- so were a live frame inside a `try` with a handler, the
        // program might have caught what the lambda threw, and the failure is not the answer.
        // Nothing in the corpus reaches this: `List<T>`'s and `Enumerable`'s loops call the
        // delegate with no `catch` around it. It is here so that the day one does, the rule
        // `run_top` keeps for IL holds for a lambda too.
        let value = match memory.invoke_delegate(&delegate, &popped) {
            Ok(value) => value,
            Err(e) => {
                return Err(match self.catching_frame() {
                    Some((method, ip, handler)) => {
                        let name = memory.describe(method);
                        ExecError::Refused(format!(
                            "the lambda failed inside a try block in '{name}' (IL_{ip:04x}) that has {handler}, so if it threw, the program would have handled it: {e}"
                        ))
                    }
                    // The body threw: the program's exception, raised here as the delegate's
                    // own throw would be (2026-10-26).
                    None => match memory.delegate_threw() {
                        Some(type_name) => {
                            self.last_throw = Some(LastThrow::Carried { type_name: type_name.clone() });
                            thrown(&type_name)
                        }
                        None => ExecError::Memory(e),
                    },
                })
            }
        };
        // An `Action` returns nothing, and pushing its placeholder would leave the stack a
        // value deeper than the IL that follows expects.
        Ok(returns_value.then_some(value))
    }

    fn array_accessor<M: Memory>(&mut self, memory: &mut M, op: ArrayOp, rank: usize) -> Exec<Option<Value>, M::Error> {
        if op == ArrayOp::Address {
            // A managed pointer into a multi-dimensional array element. `ManagedPtr`
            // carries a flat index only, and inventing one here would be a pointer to the
            // wrong element rather than a refusal.
            return Err(ExecError::Invalid(
                "taking the address of a multi-dimensional array element is not interpreted".to_string(),
            ));
        }
        let wanted = rank + 1 + usize::from(op == ArrayOp::Set);
        let stack_len = self.top_ref().stack.len();
        if stack_len < wanted {
            return Err(ExecError::Invalid(format!(
                "an array accessor of rank {rank} needs {wanted} value(s) on the stack, and there are {stack_len}"
            )));
        }
        let stored = (op == ArrayOp::Set).then(|| self.top().stack.pop().expect("checked above"));
        let stack_len = self.top_ref().stack.len();
        let indices = self.top().stack.split_off(stack_len - rank);
        let array = self.pop()?;
        let mut at = Vec::with_capacity(rank);
        for index in indices {
            let i = index
                .as_i64()
                .ok_or_else(|| ExecError::Invalid("an array index must be an integer".to_string()))?;
            match u32::try_from(i) {
                Ok(i) => at.push(i),
                Err(_) => return Err(thrown(INDEX_OUT_OF_RANGE)),
            }
        }
        let r = match array {
            Value::Obj(r) if r.is_null() => return Err(self.null_reference("an element of")),
            Value::Obj(r) => r,
            other => {
                return Err(ExecError::Invalid(format!(
                    "an array accessor on {}, which is not an array",
                    other.kind().describe()
                )))
            }
        };
        match stored {
            Some(value) => {
                let stored = memory.write_element(r, &at, value);
                self.program_store(memory, stored, StoreTarget::Element(r))?;
                Ok(None)
            }
            None => memory.read_element(r, &at).map(Some).map_err(ExecError::Memory),
        }
    }

    fn element_at<M: Memory>(&mut self, memory: &mut M, array: Value, index: Value, what: &str) -> Exec<ArrayAt, M::Error> {
        let index = index.as_i64().ok_or_else(|| {
            ExecError::Invalid("an array index must be an integer".to_string())
        })?;
        match array {
            Value::Obj(r) if r.is_null() => Err(self.null_reference(what)),
            Value::Obj(r) => {
                let length = memory.array_length(r).map_err(ExecError::Memory)?;
                if index < 0 || index >= i64::from(length) {
                    return Err(thrown(INDEX_OUT_OF_RANGE));
                }
                Ok(ArrayAt::Debuggee(r, index as u32))
            }
            Value::Built(h) => {
                let length = self.built_items(h)?.len();
                if index < 0 || index >= length as i64 {
                    return Err(thrown(INDEX_OUT_OF_RANGE));
                }
                Ok(ArrayAt::Built(h, index as u32))
            }
            other => Err(ExecError::Invalid(format!(
                "ldelem on {}, which is not an array",
                other.kind().describe()
            ))),
        }
    }

    /// `unbox.any` (III.4.33): the value inside a box, or, for a `Nullable<T>`, the
    /// nullable that box stands for.
    ///
    /// **`box` asked [`Memory::nullable_of`] and nothing else did**, which is the whole of
    /// the bug this answers: `(int?)(object)5` is `box int32` on the way in and
    /// `unbox.any Nullable<int32>` on the way back, and the second half handed back a bare
    /// `I32`. A bare `I32` has no `hasValue`, so `(int?)(object)0` read as `HasValue ==
    /// false` -- a wrong value from everyday C#, not a refusal.
    fn unbox_any<M: Memory>(&mut self, memory: &mut M, v: Value, ty: TypeId) -> Exec<Value, M::Error> {
        if let Some(inner) = memory.nullable_of(ty).map_err(ExecError::Memory)? {
            // III.4.33: the null reference is the *empty* nullable here, not a throw. It is
            // the inverse of `box` on a `Nullable<T>` with no value, which is null.
            if matches!(&v, Value::Obj(r) if r.is_null()) {
                return self.nullable_holding(memory, ty, None);
            }
            let held = self.unboxed_value(memory, v, inner)?;
            return self.nullable_holding(memory, ty, Some(held));
        }
        let is_value_type = memory.is_value_type(ty).map_err(ExecError::Memory)?;
        match v {
            // `(int)(object)null` throws; `(string)(object)null` is null.
            Value::Obj(r) if r.is_null() => {
                if is_value_type {
                    Err(thrown(NULL_REFERENCE))
                } else {
                    Ok(Value::Obj(r))
                }
            }
            v if is_value_type => self.unboxed_value(memory, v, ty),
            // A reference type: `castclass`, whose check is below.
            v => self.cast(memory, v, ty, true),
        }
    }

    /// The value inside a box, **checked against the type the instruction named**.
    ///
    /// III.4.32: a box whose type is not `ty` is an `InvalidCastException`, which is what
    /// makes `(long)(object)5` throw rather than answer `5`. Unboxing is exact -- value
    /// types are sealed, and the runtime refuses even an enum to its own underlying type --
    /// so the assignability question here is only ever "the same type", asked through
    /// [`Memory::is_assignable`] because that is the implementation that knows how two
    /// type identities compare.
    fn unboxed_value<M: Memory>(&mut self, memory: &mut M, v: Value, ty: TypeId) -> Exec<Value, M::Error> {
        match v {
            Value::Obj(r) if r.is_null() => Err(thrown(NULL_REFERENCE)),
            Value::Obj(r) => {
                self.check_boxed_type(memory, Some(r), None, ty)?;
                memory.unbox(r).map_err(ExecError::Memory)
            }
            // One of our boxes gives back a copy of its value; an object or array we built
            // is never a box, and unboxing one is the program's `InvalidCastException`.
            Value::Built(h) => match self.built(h)? {
                Built::Box { ty: actual, value } => {
                    let (actual, value) = (*actual, value.clone());
                    self.check_boxed_type(memory, None, Some(actual), ty)?;
                    Ok(value)
                }
                _ => Err(thrown(INVALID_CAST)),
            },
            // A primitive that never became a box, because the `box` that would have made
            // one was ours and we elided it. Its type was checked where it was pushed.
            other => Ok(other),
        }
    }

    /// `InvalidCastException` unless the box really holds a `ty`. Either the box is the
    /// debuggee's (`obj`, whose type only [`Memory`] can say) or one this evaluation made
    /// (`boxed`, which carries its own).
    fn check_boxed_type<M: Memory>(&mut self, memory: &mut M, obj: Option<Ref>, boxed: Option<TypeId>, ty: TypeId) -> Exec<(), M::Error> {
        let actual = match (obj, boxed) {
            (Some(r), _) => memory.type_of(r).map_err(ExecError::Memory)?,
            (_, Some(t)) => t,
            _ => return Ok(()),
        };
        if actual == ty || memory.is_assignable(actual, ty).map_err(ExecError::Memory)? {
            return Ok(());
        }
        Err(thrown(INVALID_CAST))
    }

    /// A `Nullable<T>` holding `value`, or the empty one for `None`.
    ///
    /// Built from the type's own zero rather than from field tokens this crate would have
    /// to know: [`Memory::default_of`] already answers a struct as a field map in metadata
    /// order, which for `Nullable<T>` is `hasValue` then `value` -- the same two fields,
    /// in the same order, that `box` reads on the way out.
    fn nullable_holding<M: Memory>(&mut self, memory: &mut M, ty: TypeId, value: Option<Value>) -> Exec<Value, M::Error> {
        let zero = memory.default_of(ty).map_err(ExecError::Memory)?;
        let Value::Struct { ty: zero_ty, mut fields } = zero else {
            return Err(ExecError::Invalid(format!(
                "the zero of {} is not a value type, so it cannot be a nullable",
                memory.describe_type(ty)
            )));
        };
        if fields.len() != 2 {
            return Err(ExecError::Invalid(format!(
                "{} has {} fields where a nullable has two",
                memory.describe_type(ty),
                fields.len()
            )));
        }
        if let Some(v) = value {
            fields[0].1 = Value::I32(1);
            fields[1].1 = v;
        }
        Ok(Value::Struct { ty: zero_ty, fields })
    }

    /// `isinst` and `castclass`: the value if it is a `ty`, else null or an
    /// `InvalidCastException`.
    fn cast<M: Memory>(&mut self, memory: &mut M, value: Value, ty: TypeId, throwing: bool) -> Exec<Value, M::Error> {
        // III.4.6: where `typeTok` is `Nullable<T>`, the test is for a **boxed `T`** --
        // there is no `Nullable<T>` in the heap to find. `o as int?` is `isinst
        // Nullable<int32>` followed by `unbox.any`, so testing against the nullable struct
        // itself answered false for every box the program can actually hold.
        let ty = match memory.nullable_of(ty).map_err(ExecError::Memory)? {
            Some(inner) => inner,
            None => ty,
        };
        let fits = match &value {
            Value::Obj(r) if r.is_null() => return Ok(value),
            Value::Obj(r) => {
                let actual = memory.type_of(*r).map_err(ExecError::Memory)?;
                memory.is_assignable(actual, ty).map_err(ExecError::Memory)?
            }
            Value::Built(h) => {
                let actual = self.built(*h)?.ty();
                actual == ty || memory.is_assignable(actual, ty).map_err(ExecError::Memory)?
            }
            // A string this evaluation built is a `string`, and an `object`.
            Value::Str(_) => matches!(memory.describe_type(ty).as_str(), "string" | "object" | "System.String" | "System.Object"),
            // A type handle is a `Type` object, whose class is `System.RuntimeType`.
            Value::TypeHandle(_) => match memory.runtime_type().map_err(ExecError::Memory)? {
                Some(runtime_type) => runtime_type == ty || memory.is_assignable(runtime_type, ty).map_err(ExecError::Memory)?,
                None => return Err(ExecError::Invalid(format!("a type test on {}", value.kind().describe()))),
            },
            other => {
                return Err(ExecError::Invalid(format!("a type test on {}", other.kind().describe())))
            }
        };
        if fits {
            Ok(value)
        } else if throwing {
            Err(thrown(INVALID_CAST))
        } else {
            Ok(Value::Obj(Ref::NULL))
        }
    }

    // ------------------------------------------------------------------ calls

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
        token: Token,
        virtual_dispatch: bool,
    ) -> Exec<Option<Value>, M::Error> {
        let constrained = self.constrained.take();
        // An array pseudo-method is not a method at all: there is no body to enter and
        // nothing to dispatch on, only the read the runtime would have done.
        let (method, instantiation) = match self.resolve(memory, token)? {
            Resolved::ArrayAccessor { op, rank } => return self.array_accessor(memory, op, rank),
            // Neither is `Invoke` on a delegate: the runtime provides the body, so there is
            // no IL to enter and nothing to dispatch on -- only the call the runtime would
            // have made.
            Resolved::DelegateInvoke { arguments, returns_value } => {
                return self.delegate_invoke(memory, arguments, returns_value)
            }
            Resolved::Method(m) => (m, Instantiation::default()),
            Resolved::Instantiated(m, inst) => (m, inst),
            other => {
                return Err(ExecError::Invalid(format!(
                    "token 0x{:08x} is {other:?}, not a method",
                    token.0
                )))
            }
        };
        let count = memory
            .method_body(method, &instantiation)
            .map_err(ExecError::Memory)?
            .arguments
            .len();
        let stack_len = self.top_ref().stack.len();
        if stack_len < count {
            return Err(ExecError::Invalid(format!(
                "calling a method that takes {count} argument(s) with {} value(s) on the stack",
                stack_len
            )));
        }
        let mut arguments: Vec<Value> = self.top().stack.split_off(stack_len - count);

        // **A value type's constructor called on a local nothing has written yet**: `ldloca;
        // ..; call .ctor`, which is what C# compiles `Span<int> buffer = stackalloc int[128]`
        // and `var x = new S(..)` to where it can construct in place. The local holds the
        // type's zero until the constructor fills it in -- every field, by C#'s rules for a
        // struct constructor -- so the slot is given that zero for the constructor's stores
        // to land in; without it the first `stfld` through `this` read a local "that has not
        // been written" (2026-11-13). Only for a constructor: any other read of an unwritten
        // local stays what it was.
        if let Some(Value::ByRef(ManagedPtr::Local { frame, slot })) = arguments.first() {
            let (frame, slot) = (*frame, *slot as usize);
            if self.frame_by_id(frame).is_some_and(|f| matches!(f.locals.get(slot), Some(None))) {
                if let Some(ty) = memory.constructed_value_type(method, &instantiation).map_err(ExecError::Memory)? {
                    let zero = memory.default_of(ty).map_err(ExecError::Memory)?;
                    if let Some(f) = self.frame_by_id_mut(frame) {
                        f.locals[slot] = Some(zero);
                    }
                }
            }
        }

        // `constrained. T callvirt M` (III.2.1): `this` is a pointer to a T. If T is a
        // value type the pointer *is* the receiver and the method is looked up on T; if
        // T is a reference type the pointer is dereferenced and the call is an ordinary
        // `callvirt`. Generic code emits this for every call on a `T`, which is what
        // makes one body serve `int` and `string` alike.
        let mut value_type: Option<TypeId> = None;
        if let Some(constraint) = constrained {
            let ty = self.type_token(memory, constraint)?;
            if memory.is_value_type(ty).map_err(ExecError::Memory)? {
                value_type = Some(ty);
            } else if let Some(Value::ByRef(ptr)) = arguments.first().cloned() {
                arguments[0] = self.deref(memory, &ptr)?;
            }
        }

        // A managed pointer is dereferenced **only for the intrinsic question**:
        // `data.ToString()` on an `int` field arrives as `ldflda` + `call`, so the receiver
        // is a `&` and the intrinsic wants the `int`. The frame's own copy is left alone,
        // because a real byref parameter of a real method must stay a byref.
        let asked = self.dereferenced(memory, &arguments)?;

        self.invoke_with(memory, method, instantiation, arguments, virtual_dispatch, asked, value_type, true)
    }

    /// The arguments with every managed pointer followed and every synthetic box opened,
    /// for an intrinsic to look at; `None` where one of them could not be followed.
    fn dereferenced<M: Memory>(&mut self, memory: &mut M, arguments: &[Value]) -> Exec<Option<Vec<Value>>, M::Error> {
        if !arguments.iter().any(|a| matches!(a, Value::ByRef(_)) || self.box_contents(a).is_some()) {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(arguments.len());
        for a in arguments {
            match a {
                Value::ByRef(ptr) => match self.deref(memory, ptr) {
                    Ok(v) => out.push(self.box_contents(&v).unwrap_or(v)),
                    // Not readable here: no intrinsic can apply, and the real call below
                    // still gets the pointer it was given.
                    Err(_) => return Ok(None),
                },
                other => out.push(self.box_contents(other).unwrap_or_else(|| other.clone())),
            }
        }
        Ok(Some(out))
    }

    #[allow(clippy::too_many_arguments)]
    fn invoke_with<M: Memory>(
        &mut self,
        memory: &mut M,
        method: MethodId,
        instantiation: Instantiation,
        mut arguments: Vec<Value>,
        virtual_dispatch: bool,
        asked: Option<Vec<Value>>,
        value_type: Option<TypeId>,
        has_caller: bool,
    ) -> Exec<Option<Value>, M::Error> {
        // `RuntimeHelpers.InitializeArray(array, field)` on an array we built: the runtime's
        // `memcpy` of constant image data, done into our own heap. Asked before anything else
        // because the method has no IL and would otherwise reach `call_out`.
        if let [Value::Built(h), Value::FieldHandle(field)] = arguments.as_slice() {
            if let Some(Built::Array { element, items, .. }) = self.heap.get(*h as usize) {
                let (h, element, length) = (*h, *element, items.len());
                if let Some(values) = memory.initialize_array(method, *field, element, length).map_err(ExecError::Memory)? {
                    if values.len() != length {
                        return Err(ExecError::Invalid(format!(
                            "an array initialiser gave {} element(s) for an array of {length}",
                            values.len()
                        )));
                    }
                    if let Some(Built::Array { items, .. }) = self.heap.get_mut(h as usize) {
                        *items = values;
                    }
                    return Ok(None);
                }
            }
        }

        let body = memory.method_body(method, &instantiation).map_err(ExecError::Memory)?;

        // **The receiver the caller of the whole interpretation handed in, as the program
        // would be given it.** A struct copy the caller holds arrives as the value (a method
        // a reference type declares) or as a pointer to it pinned here (a value type's own
        // method, [`Interpreter::pin`]) -- neither of which the program can be handed, a
        // pointer into this interpreter least of all, and the value is boxed into this heap
        // by the dispatch below. Where *this* frame -- the outermost, whose answer is the
        // whole answer -- is offered to the implementation to make in the program, or made
        // there because it has no IL, its receiver is the copy itself as it was on entry,
        // which the implementation boxes in the program (`EVALUATOR.md` section 8 question
        // 10, step 5); a frame inside it never is, since what it did to the copy would be
        // lost to the frames that read the copy after it.
        let outward_this = if self.frames.is_empty() && !has_caller {
            match arguments.first() {
                Some(Value::ByRef(ManagedPtr::Pinned(i))) => self.pinned.get(*i as usize).cloned(),
                Some(copy @ Value::Struct { .. }) => Some(copy.clone()),
                _ => None,
            }
        } else {
            None
        };
        let outward = |arguments: &[Value]| -> Vec<Value> {
            let mut out = arguments.to_vec();
            if let (Some(this), Some(first)) = (&outward_this, out.first_mut()) {
                *first = this.clone();
            }
            out
        };

        // `callvirt` null-checks its receiver before anything else (III.4.2), and C# emits
        // it for every instance call whether or not the method is virtual -- which is the
        // whole reason `this.P` on a null reference is a NullReferenceException and not a
        // crash inside the getter.
        if virtual_dispatch {
            match arguments.first() {
                Some(Value::Obj(r)) if r.is_null() => {
                    return Err(self.null_reference("a member through"))
                }
                Some(Value::NativeInt(0)) => return Err(self.null_reference("a member through")),
                _ => {}
            }
        }

        // Dispatch before the body is chosen, so an override runs rather than the base
        // declaration the token names. `Memory` answers this because only it can see the
        // receiver's runtime type -- or, for a value type named by `constrained.` or held
        // in a box we made, the type we already know.
        // A `callvirt` whose receiver is a struct *value*: a box the program holds, which
        // reading unboxed (`Memory::read_field` of an `object` field holding a box answers
        // the value). The CLR dispatches on the box, so it is one again here -- in our heap,
        // as `box` makes one -- and the override found takes it as `this` (a pointer into it
        // for a value type's own method). Left a value, no dispatch was asked at all and
        // `Object.GetHashCode` ran for a boxed struct whose type `ValueType.GetHashCode`
        // answers (2026-10-20).
        if virtual_dispatch && value_type.is_none() {
            if let Some(Value::Struct { ty, .. }) = arguments.first() {
                let ty = *ty;
                let value = arguments[0].clone();
                arguments[0] = self.allocate(Built::Box { ty, value })?;
            }
        }
        let declared = method;
        let (method, instantiation, body) = {
            let target = match (virtual_dispatch, arguments.first(), value_type) {
                (_, _, Some(ty)) => match memory.constrained_target(method, ty, &instantiation).map_err(ExecError::Memory)? {
                    Some(target) => Some(target),
                    // III.2.1: `T` does not implement the virtual method, so the pointer
                    // is dereferenced, the value boxed, and the `callvirt` made on the box
                    // -- `ValueType.Equals(object)` for a struct that does not override
                    // `Equals`, which every `EqualityComparer<T>.Default.Equals` on such a
                    // key reaches. Passed the pointer instead, `Object.Equals` compared it
                    // with the other operand's box (`ceq` of a managed pointer and an
                    // object, `dictmims[myInts[1]]`, 2026-10-20).
                    None => match arguments.first().cloned() {
                        Some(Value::ByRef(ptr)) => {
                            let value = self.deref(memory, &ptr)?;
                            arguments[0] = match value {
                                // Already a reference: nothing to box.
                                Value::Obj(_) | Value::Str(_) | Value::Built(_) => value,
                                value => self.allocate(Built::Box { ty, value })?,
                            };
                            Some(memory.virtual_target_of_type(method, ty, &instantiation).map_err(ExecError::Memory)?)
                        }
                        _ => Some(memory.virtual_target_of_type(method, ty, &instantiation).map_err(ExecError::Memory)?),
                    },
                },
                (true, Some(Value::Obj(receiver)), None) => {
                    Some(memory.virtual_target(method, *receiver, &instantiation).map_err(ExecError::Memory)?)
                }
                // An object we built carries its own type, so the override is found on it
                // the way a box's is -- there is no object in the debuggee to ask.
                (true, Some(Value::Built(h)), None) => {
                    let ty = self.built(*h)?.ty();
                    Some(memory.virtual_target_of_type(method, ty, &instantiation).map_err(ExecError::Memory)?)
                }
                _ => None,
            };
            match target {
                Some((target, inst)) if target != method => {
                    let body = memory.method_body(target, &inst).map_err(ExecError::Memory)?;
                    (target, inst, body)
                }
                _ => (method, instantiation, body),
            }
        };
        // A value-type method takes `this` as a pointer. A receiver we boxed ourselves gets
        // a pointer *into the box* -- not into a copy -- so an override that mutates its
        // struct mutates the box, as the CLR's does. The base declaration (`Object.ToString`
        // on a struct with no override) is answered by an intrinsic that sees the value
        // through `asked`.
        if method != declared {
            if let Some(Value::Built(h)) = arguments.first() {
                let h = *h;
                if matches!(self.heap.get(h as usize), Some(Built::Box { .. })) && memory.takes_this_by_reference(method).map_err(ExecError::Memory)? {
                    arguments[0] = Value::ByRef(ManagedPtr::BuiltBox { obj: h });
                }
            }
        }

        // An answer the implementation can compute without running anything, asked before
        // the body is looked at and **after** dispatch has chosen the target, so an
        // override runs and only an unoverridden `Object.ToString` reaches the intrinsic.
        // `String.Concat` and `Int32.ToString` both have IL, and interpreting either ends
        // at an allocation or an internal call -- which is to say at a func-eval. See
        // `Memory::intrinsic` for the rule that keeps that list from becoming a second
        // CoreLib.
        // The admitted JIT placeholders (`IsNullRef` and `As<T>(object)`, 2026-09-24;
        // `GetArrayDataReference` and `Unsafe.Add`, 2026-10-31; `IsAddressLessThan` for two
        // element pointers into one array, 2026-10-31's second round) and a built object's
        // `GetType()`, answered on the arguments *as they are*: a
        // pointer, not what it points at, and a box, not what it holds. Anything that does
        // not fit the shape falls through to the placeholder refusal below.
        if let Some(question) = memory.jit_intrinsic(method).map_err(ExecError::Memory)? {
            let answer = match (question, arguments.as_slice()) {
                (JitIntrinsic::IsNullRef, [Value::ByRef(_)]) => Some(Value::I32(0)),
                (JitIntrinsic::IsNullRef, [Value::NativeInt(address)]) => Some(Value::I32(i32::from(*address == 0))),
                (JitIntrinsic::AsObject, [reference @ (Value::Obj(_) | Value::Built(_) | Value::Str(_) | Value::Lambda(_))]) => {
                    Some(reference.clone())
                }
                // The type this evaluation built the object as -- a box's is the value's type,
                // as the CLR's box is -- and only for one it built: a program object's
                // `GetType()` goes on to the body, and to the program, as before.
                (JitIntrinsic::BuiltType, [Value::Built(h)]) => Some(Value::TypeHandle(self.built(*h)?.ty())),
                // `ldelema` at 0 without the range check; the expansion's null check throws.
                (JitIntrinsic::ArrayDataReference, [Value::Obj(array)]) if array.is_null() => return Err(thrown(NULL_REFERENCE)),
                (JitIntrinsic::ArrayDataReference, [Value::Obj(array)]) => Some(Value::ByRef(ManagedPtr::Element { array: *array, index: 0 })),
                (JitIntrinsic::ArrayDataReference, [Value::Built(array)]) if matches!(self.heap.get(*array as usize), Some(Built::Array { .. })) => {
                    Some(Value::ByRef(ManagedPtr::BuiltElement { array: *array, index: 0 }))
                }
                (JitIntrinsic::AddElements, [Value::ByRef(ptr), offset @ (Value::I32(_) | Value::NativeInt(_))]) => {
                    let offset = offset.as_i64().unwrap_or_default();
                    let moved = |index: u32| u32::try_from(i64::from(index) + offset).ok();
                    match ptr {
                        _ if offset == 0 => Some(Value::ByRef(ptr.clone())),
                        ManagedPtr::Element { array, index } => moved(*index).map(|index| Value::ByRef(ManagedPtr::Element { array: *array, index })),
                        ManagedPtr::BuiltElement { array, index } => moved(*index).map(|index| Value::ByRef(ManagedPtr::BuiltElement { array: *array, index })),
                        // **The same placeholder, for two more pointers the interpreter
                        // represents exactly** (2026-11-13): into a `localloc` block, moved
                        // by `offset * sizeof(T)` bytes where `T`'s size is known, and to a
                        // character of a string, moved by whole characters (`T` two bytes
                        // wide: `span[i]` over a string, `String.get_Chars`). Still never an
                        // address: the move stays inside the block or the string
                        // ([`Interpreter::moved`]) or is refused.
                        ManagedPtr::Stack { .. } | ManagedPtr::StrChar { .. } | ManagedPtr::Field { .. } => {
                            let ptr = match ptr {
                                // The first character of a string the program holds: the
                                // field pointer `ldflda _firstChar` made.
                                ManagedPtr::Field { obj, field } => match memory.string_characters(*obj, *field).map_err(ExecError::Memory)? {
                                    Some(text) => Some(ManagedPtr::StrChar { text: self.text(&text, Some((*obj, *field)))?, index: 0 }),
                                    None => None,
                                },
                                other => Some(other.clone()),
                            };
                            let size = match instantiation.method.first() {
                                Some(ty) => memory.scalar(*ty).map_err(ExecError::Memory)?.map(|kind| width_of(kind) as u32),
                                None => None,
                            };
                            match (ptr, size) {
                                (Some(ptr), Some(size)) => self.moved(memory, &ptr, offset.wrapping_mul(i64::from(size)))?.map(Value::ByRef),
                                (Some(ptr), None) => {
                                    return Err(ExecError::Refused(format!(
                                        "moving a pointer to {} by elements of a type whose size the interpreter does not know",
                                        describe_pointer(&ptr)
                                    )))
                                }
                                (None, _) => None,
                            }
                        }
                        _ => None,
                    }
                }
                // Two element pointers into one array are ordered by their indices; nothing
                // else is answered (the user's decision of 2026-10-31, second round).
                (JitIntrinsic::AddressLessThan, [Value::ByRef(left), Value::ByRef(right)]) => match (left, right) {
                    (ManagedPtr::Element { array: a, index: i }, ManagedPtr::Element { array: b, index: j }) if a == b => Some(Value::I32(i32::from(i < j))),
                    (ManagedPtr::BuiltElement { array: a, index: i }, ManagedPtr::BuiltElement { array: b, index: j }) if a == b => Some(Value::I32(i32::from(i < j))),
                    // Two pointers into one `localloc` block, or to characters of one string:
                    // offsets, as an array's are indices (2026-11-13).
                    _ => match (self.canonical(left), self.canonical(right)) {
                        (ManagedPtr::Stack { block: a, offset: i }, ManagedPtr::Stack { block: b, offset: j }) if a == b => {
                            self.block(a)?;
                            Some(Value::I32(i32::from(i < j)))
                        }
                        (ManagedPtr::StrChar { text: a, index: i }, ManagedPtr::StrChar { text: b, index: j }) if a == b => Some(Value::I32(i32::from(i < j))),
                        _ => None,
                    },
                },
                // The scalar branch, for the runtime's own code only (the user's request of
                // 2026-11-01): asked by the user's expression or the user's method, the
                // program's answer stands, made below as before. The asker is the nearest frame
                // that is not the getter: its IL calls itself, so asked straight from the
                // expression the getter is its own caller -- CoreLib's -- and that is not a
                // question the framework asked.
                (JitIntrinsic::NotHardwareAccelerated, []) => match self.frames.iter().rev().map(|frame| frame.method).find(|asker| *asker != method) {
                    Some(asker) if has_caller && memory.runtime_code(asker).map_err(ExecError::Memory)? => Some(Value::I32(0)),
                    _ => None,
                },
                _ => None,
            };
            if answer.is_some() {
                return Ok(answer);
            }
        }

        let asked = asked.unwrap_or_else(|| arguments.clone());
        if asked.len() == arguments.len() {
            if let Some(value) = memory.intrinsic(method, &asked).map_err(ExecError::Memory)? {
                return Ok(Some(value));
            }
        }
        // Only now, with the intrinsic asked and declined: a placeholder's IL throws an
        // exception the program never sees, and running it would report that throw as the
        // answer. See `Body::placeholder`. The implementation may run the placeholder itself
        // in the debuggee instead (`Memory::placeholder_call`), where the JIT compiled what
        // this IL only stands in for; otherwise it is refused as it always was.
        if body.placeholder.is_some() || body.il.is_empty() {
            self.escaping_delegate(memory, method, &arguments)?;
        }
        if let Some(refusal) = &body.placeholder {
            if let Some(made) = memory.placeholder_call(method, &instantiation, &outward(&arguments), refusal).map_err(ExecError::Memory)? {
                return self.made(memory, made);
            }
        }
        refuse_placeholder(&body)?;

        if body.il.is_empty() {
            let made = memory.call_out(method, &instantiation, &outward(&arguments)).map_err(ExecError::Memory)?;
            return self.made(memory, made);
        }

        // **A body that calls itself unchanged is a placeholder, not a program.**
        //
        // CoreLib writes some of its JIT intrinsics this way: the managed body of
        // `RuntimeHelpers.GetMethodTable(object)` is `return GetMethodTable(obj);`, with a
        // comment saying the runtime replaces it, and `Object.GetType()` reaches it. So the
        // IL `ICorDebugFunction::GetILCode` hands us is not the IL that runs, and
        // interpreting it recurses until a budget stops it -- which is what the frame
        // budget did, reporting only that it had run out.
        //
        // The check is exact rather than a heuristic: same method, same arguments, and
        // nothing in between that could have changed anything, so the next iteration is
        // identical to this one and every one after it. A genuinely recursive method that
        // reached this state would not terminate either.
        if has_caller {
            if let Some(caller) = self.frames.last() {
                if method == caller.method && arguments == caller.arguments {
                    let name = memory.describe(method);
                    let refusal = format!(
                        "the IL body of '{name}' calls itself with the arguments it was given, so it is a placeholder the runtime replaces when it compiles the method and there is nothing here to interpret"
                    );
                    if let Some(made) = memory.placeholder_call(method, &instantiation, &arguments, &refusal).map_err(ExecError::Memory)? {
                        return self.made(memory, made);
                    }
                    return Err(ExecError::Refused(refusal));
                }
            }
        }

        let mark = match memory.enter_frame(Shape::Call, method, &instantiation, &outward(&arguments)).map_err(ExecError::Memory)? {
            Entered::Made(made) => return self.made(memory, made),
            Entered::Interpret(mark) => mark,
        };
        if self.frames.len() as u32 >= self.budget.max_frames {
            return Err(ExecError::Budget("call frames"));
        }
        let kept = mark.map(|mark| (mark, instantiation.clone(), outward(&arguments)));
        trace_call(memory, self.frames.len(), method, &arguments);
        let base = self.frames.len();
        self.push_frame(method, body, instantiation, arguments);
        let result = self.run_top(memory);
        self.frames.truncate(base);
        self.escalated(memory, Shape::Call, method, kept, base, result)
    }

    /// A call the implementation made in the debuggee, as the interpreted caller sees it:
    /// a return value, or an exception thrown at the call site.
    fn made<M: Memory>(&mut self, _memory: &mut M, made: Made) -> Exec<Option<Value>, M::Error> {
        match made {
            Made::Returned(value) => Ok(value),
            Made::Threw { exception, type_name } => Err(ExecError::Thrown { exception, type_name: Some(type_name) }),
        }
    }

    /// `newobj`. A value type's constructor allocates nothing anywhere: a zeroed copy is
    /// made in this frame's temporaries, the constructor runs against a pointer to it, and
    /// the copy is the result -- `new int?(5)` and every `KeyValuePair` a collection builds.
    ///
    /// A class's constructor allocates, and since `EVALUATOR.md` §8 question 8's stage 1 it
    /// allocates **in this interpreter's heap**: the object is laid out from metadata with
    /// every field at its zero, the constructor runs against it, and the reference is
    /// [`Value::Built`]. Where the implementation cannot lay the type out, the old refusal
    /// stands.
    fn new_object<M: Memory>(&mut self, memory: &mut M, token: Token) -> Exec<(), M::Error> {
        let (ctor, instantiation) = self.method(memory, token)?;
        if let Some(ty) = memory.delegate_type(ctor, &instantiation).map_err(ExecError::Memory)? {
            return self.new_delegate(memory, ty);
        }
        let Some(ty) = memory.constructed_value_type(ctor, &instantiation).map_err(ExecError::Memory)? else {
            return self.new_class_object(memory, ctor, instantiation);
        };
        let count = memory
            .method_body(ctor, &instantiation)
            .map_err(ExecError::Memory)?
            .arguments
            .len()
            .saturating_sub(1);
        let stack_len = self.top_ref().stack.len();
        if stack_len < count {
            return Err(ExecError::Invalid(format!(
                "constructing a value with {count} argument(s) with {} value(s) on the stack",
                stack_len
            )));
        }
        let rest: Vec<Value> = self.top().stack.split_off(stack_len - count);
        let zero = memory.default_of(ty).map_err(ExecError::Memory)?;
        let frame = self.top();
        let slot = frame.temps.len() as u16;
        frame.temps.push(zero);
        let this = ManagedPtr::Temp { frame: frame.id, slot };
        let mut arguments = vec![Value::ByRef(this.clone())];
        arguments.extend(rest);
        self.invoke_with(memory, ctor, instantiation, arguments, false, None, None, true)?;
        let built = self.deref(memory, &this)?;
        self.push(built);
        Ok(())
    }

    /// `newobj` of a delegate type over `ldftn`/`ldvirtftn` (2026-10-31): the delegate is made
    /// in this interpreter's heap, as every object interpreted code builds is, over the method
    /// the function pointer names and the object under it. What C# compiles a lambda that
    /// captures, a method group and LINQ's own predicate combining to. A native int the
    /// interpreter did not push with `ldftn` names no method it can run, and is refused.
    fn new_delegate<M: Memory>(&mut self, memory: &mut M, ty: TypeId) -> Exec<(), M::Error> {
        let function = self.pop()?;
        let target = self.pop()?;
        let Value::Function(function) = function else {
            let name = memory.describe_type(ty);
            return Err(ExecError::Unsupported(format!(
                "constructing a '{name}' from {}, not from a method this evaluation's ldftn named, is not implemented",
                function.kind().describe()
            )));
        };
        match target {
            Value::Obj(_) | Value::Built(_) | Value::Str(_) => {}
            other => {
                return Err(ExecError::Invalid(format!(
                    "a delegate's target must be an object reference, not {}",
                    other.kind().describe()
                )))
            }
        }
        let delegate = self.allocate(Built::Delegate { ty, target, function: *function })?;
        self.push(delegate);
        Ok(())
    }

    /// `Invoke` on a delegate this interpretation made: its method, interpreted, with the
    /// target first where the method takes one more argument than `Invoke` (an instance
    /// method, or a static closed over its first argument), and without it where it takes
    /// exactly `Invoke`'s (a static method over a null target) -- the CLR's two shapes of a
    /// delegate a `newobj` makes. A value type's method closed over a box takes a pointer into
    /// the box as `this`, as a call on the box does.
    fn invoke_built_delegate<M: Memory>(
        &mut self,
        memory: &mut M,
        target: Value,
        function: FunctionPointer,
        popped: Vec<Value>,
        returns_value: bool,
    ) -> Exec<Option<Value>, M::Error> {
        let FunctionPointer { method, instantiation } = function;
        let takes = memory.method_body(method, &instantiation).map_err(ExecError::Memory)?.arguments.len();
        let mut arguments = Vec::with_capacity(takes);
        if takes == popped.len() + 1 {
            let this = match target {
                Value::Built(h) if matches!(self.heap.get(h as usize), Some(Built::Box { .. })) && memory.takes_this_by_reference(method).map_err(ExecError::Memory)? => {
                    Value::ByRef(ManagedPtr::BuiltBox { obj: h })
                }
                Value::Obj(r) if !r.is_null() => {
                    let ty = memory.type_of(r).map_err(ExecError::Memory)?;
                    if memory.is_value_type(ty).map_err(ExecError::Memory)? && memory.takes_this_by_reference(method).map_err(ExecError::Memory)? {
                        Value::ByRef(ManagedPtr::Unboxed { obj: r })
                    } else {
                        Value::Obj(r)
                    }
                }
                other => other,
            };
            arguments.push(this);
        } else if takes == popped.len() {
            if !matches!(target, Value::Obj(r) if r.is_null()) {
                let name = memory.describe(method);
                return Err(ExecError::Unsupported(format!(
                    "invoking a delegate over '{name}' that does not pass its target to the method (an open instance delegate) is not implemented"
                )));
            }
        } else {
            let name = memory.describe(method);
            return Err(ExecError::Invalid(format!(
                "a delegate over '{name}', which takes {takes} argument(s), invoked with {}",
                popped.len()
            )));
        }
        arguments.extend(popped);
        let asked = self.dereferenced(memory, &arguments)?;
        let value = self.invoke_with(memory, method, instantiation, arguments, false, asked, None, true)?;
        Ok(if returns_value { value } else { None })
    }

    /// A delegate this interpretation made, or a function pointer, among the arguments of a
    /// call about to be made **in the program** (a method with no IL, a placeholder run
    /// itself): refused by name. Neither exists anywhere in the program, and the delegate's
    /// method may be interpreted code the program never compiled.
    fn escaping_delegate<M: Memory>(&self, memory: &mut M, method: MethodId, arguments: &[Value]) -> Exec<(), M::Error> {
        for a in arguments {
            let what = match a {
                Value::Built(h) => match self.heap.get(*h as usize) {
                    Some(Built::Delegate { ty, .. }) => format!("a '{}' this evaluation made", memory.describe_type(*ty)),
                    _ => continue,
                },
                Value::Function(_) => "a function pointer from this evaluation's ldftn".to_string(),
                _ => continue,
            };
            let name = memory.describe(method);
            return Err(ExecError::Refused(format!(
                "'{name}' would be run in the program and handed {what}, a delegate that exists only in this evaluation and is never handed to the program"
            )));
        }
        Ok(())
    }

    fn new_class_object<M: Memory>(&mut self, memory: &mut M, ctor: MethodId, instantiation: Instantiation) -> Exec<(), M::Error> {
        let Some((ty, fields)) = memory.object_layout(ctor, &instantiation).map_err(ExecError::Memory)? else {
            return self.new_in_program(memory, ctor, instantiation);
        };
        let count = memory
            .method_body(ctor, &instantiation)
            .map_err(ExecError::Memory)?
            .arguments
            .len()
            .saturating_sub(1);
        let stack_len = self.top_ref().stack.len();
        if stack_len < count {
            return Err(ExecError::Invalid(format!(
                "constructing an object with {count} argument(s) with {stack_len} value(s) on the stack"
            )));
        }
        let rest: Vec<Value> = self.top().stack.split_off(stack_len - count);
        // Escalation (section 8 question 10, step 3): a constructor that ends in a refusal
        // may be made whole in the program instead -- the allocation and the constructor, as
        // `newobj` would have done them there -- when its arguments are all the program's.
        let mark = match memory.enter_frame(Shape::NewObject, ctor, &instantiation, &rest).map_err(ExecError::Memory)? {
            Entered::Made(made) => return self.push_made_object(memory, made),
            Entered::Interpret(mark) => mark,
        };
        let kept = mark.map(|mark| (mark, instantiation.clone(), rest.clone()));
        let depth = self.frames.len();
        let this = self.allocate(Built::Object { ty, fields })?;
        let mut arguments = vec![this.clone()];
        arguments.extend(rest);
        // Not a virtual call: a constructor is named exactly, and `newobj` has no null check
        // to make.
        let constructed = self.invoke_with(memory, ctor, instantiation, arguments, false, None, None, true);
        self.escalated(memory, Shape::NewObject, ctor, kept, depth, constructed)?;
        self.push(this);
        Ok(())
    }

    /// `newobj` on a type the interpreter cannot lay out in its own heap -- a string, an
    /// array, a delegate. Refused as it always was, unless escalation makes the whole
    /// `newobj` in the program (its arguments all the program's).
    fn new_in_program<M: Memory>(&mut self, memory: &mut M, ctor: MethodId, instantiation: Instantiation) -> Exec<(), M::Error> {
        let refusal = ExecError::Refused("the interpreter does not allocate in the debuggee; an allocation is a func-eval".to_string());
        let Ok(body) = memory.method_body(ctor, &instantiation) else { return Err(refusal) };
        let count = body.arguments.len().saturating_sub(1);
        let stack_len = self.top_ref().stack.len();
        if stack_len < count {
            return Err(refusal);
        }
        let rest: Vec<Value> = self.top_ref().stack[stack_len - count..].to_vec();
        let mark = match memory.enter_frame(Shape::NewObject, ctor, &instantiation, &rest).map_err(ExecError::Memory)? {
            Entered::Made(made) => {
                self.top().stack.truncate(stack_len - count);
                return self.push_made_object(memory, made);
            }
            Entered::Interpret(mark) => mark,
        };
        let kept = mark.map(|mark| (mark, instantiation, rest));
        let depth = self.frames.len();
        self.escalated(memory, Shape::NewObject, ctor, kept, depth, Err(refusal)).map(|_| ())
    }

    /// The object a `newobj` made in the program answered, pushed as the `newobj`'s result.
    fn push_made_object<M: Memory>(&mut self, memory: &mut M, made: Made) -> Exec<(), M::Error> {
        match self.made(memory, made)? {
            Some(object) => {
                self.push(object);
                Ok(())
            }
            None => Err(ExecError::Invalid("a constructor made in the program answered no object".to_string())),
        }
    }

    // ------------------------------------------------------------------ arithmetic

    fn binary_numeric<E>(&mut self, op: &str) -> Exec<(), E> {
        let b = self.pop()?;
        let a = self.pop()?;
        let out = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => Value::I32(int_op32(*x, *y, op)?),
            (Value::I64(x), Value::I64(y)) => Value::I64(int_op64(*x, *y, op)?),
            (Value::NativeInt(x), Value::NativeInt(y)) => Value::NativeInt(int_op64(*x, *y, op)?),
            // III.1.5: int32 and native int mix, and the result is native int
            (Value::I32(x), Value::NativeInt(y)) => Value::NativeInt(int_op64(*x as i64, *y, op)?),
            (Value::NativeInt(x), Value::I32(y)) => Value::NativeInt(int_op64(*x, *y as i64, op)?),
            (Value::F(x), Value::F(y)) => Value::F(float_op(*x, *y, op)),
            (Value::ByRef(_), _) | (_, Value::ByRef(_)) => return Err(pointer_as_number(op)),
            _ => {
                return Err(ExecError::Invalid(format!(
                    "'{op}' on {} and {}, which the CLR's stack types do not mix",
                    a.kind().describe(),
                    b.kind().describe()
                )))
            }
        };
        self.push(out);
        Ok(())
    }

    /// `add.ovf` and friends: the arithmetic C#'s `checked` compiles to, whose overflow is
    /// an `OverflowException` rather than a wrap.
    fn checked_arithmetic<E>(&mut self, op: &str, unsigned: bool) -> Exec<(), E> {
        let b = self.pop()?;
        let a = self.pop()?;
        let out = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => {
                let r = if unsigned {
                    checked_u64(u64::from(*x as u32), u64::from(*y as u32), op).filter(|r| *r <= u64::from(u32::MAX)).map(|r| r as u32 as i32)
                } else {
                    checked_i64(i64::from(*x), i64::from(*y), op).and_then(|r| i32::try_from(r).ok())
                };
                Value::I32(r.ok_or_else(|| thrown(OVERFLOW))?)
            }
            (Value::I64(x), Value::I64(y)) => {
                let r = if unsigned {
                    checked_u64(*x as u64, *y as u64, op).map(|r| r as i64)
                } else {
                    checked_i64(*x, *y, op)
                };
                Value::I64(r.ok_or_else(|| thrown(OVERFLOW))?)
            }
            (Value::NativeInt(_) | Value::I32(_), Value::NativeInt(_) | Value::I32(_)) => {
                let (x, y) = (a.as_i64().unwrap_or(0), b.as_i64().unwrap_or(0));
                let r = if unsigned {
                    checked_u64(x as u64, y as u64, op).map(|r| r as i64)
                } else {
                    checked_i64(x, y, op)
                };
                Value::NativeInt(r.ok_or_else(|| thrown(OVERFLOW))?)
            }
            _ => {
                return Err(ExecError::Invalid(format!(
                    "'{op}.ovf' on {} and {}, which the CLR's stack types do not mix",
                    a.kind().describe(),
                    b.kind().describe()
                )))
            }
        };
        self.push(out);
        Ok(())
    }

    fn binary_integer<E>(&mut self, op: &str) -> Exec<(), E> {
        let b = self.pop()?;
        let a = self.pop()?;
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
            (Value::NativeInt(x), Value::NativeInt(y)) => Value::NativeInt(match op {
                "and" => x & y,
                "or" => x | y,
                _ => x ^ y,
            }),
            (Value::NativeInt(x), Value::I32(y)) | (Value::I32(y), Value::NativeInt(x)) => {
                let y = i64::from(*y);
                Value::NativeInt(match op {
                    "and" => x & y,
                    "or" => x | y,
                    _ => x ^ y,
                })
            }
            (Value::ByRef(_), _) | (_, Value::ByRef(_)) => return Err(pointer_as_number(op)),
            _ => {
                return Err(ExecError::Invalid(format!(
                    "'{op}' on {} and {}",
                    a.kind().describe(),
                    b.kind().describe()
                )))
            }
        };
        self.push(out);
        Ok(())
    }

    fn shift<E>(&mut self, op: &str) -> Exec<(), E> {
        let amount = self.pop()?;
        let value = self.pop()?;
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
            Value::NativeInt(v) => {
                let s = (shift as u32) & 63;
                Value::NativeInt(match op {
                    "shl" => v.wrapping_shl(s),
                    "shr" => v.wrapping_shr(s),
                    _ => ((v as u64).wrapping_shr(s)) as i64,
                })
            }
            other => {
                return Err(ExecError::Invalid(format!("'{op}' on {}", other.kind().describe())))
            }
        };
        self.push(out);
        Ok(())
    }

    /// Two type handles about to be compared are made one id where they name one type
    /// (`Memory::same_type`), so the comparison below is the identity of the `RuntimeType`
    /// each stands for. `CultureInfo.GetFormat(typeof(DateTimeFormatInfo))` compares its
    /// argument with `typeof(NumberFormatInfo)` and `typeof(DateTimeFormatInfo)` through
    /// `Type.op_Equality`, which every `DateTime.ToString()` reaches; it was refused as
    /// "comparing a type handle with a type handle" (2026-10-20).
    fn settle_type_handles<M: Memory>(&mut self, memory: &mut M) -> Exec<(), M::Error> {
        let stack = &self.top_ref().stack;
        let n = stack.len();
        if n < 2 {
            return Ok(());
        }
        // A `Type` the program holds against one the evaluation names by handle: the object
        // stands in as the handle of the type it names, where the implementation can say
        // which (`Memory::type_object`), and the two handles are settled as any two are.
        // Unknown, it stays an object and the comparison is refused below.
        for (object, handle) in [(n - 2, n - 1), (n - 1, n - 2)] {
            if let (Value::Obj(r), Value::TypeHandle(_)) = (&stack[object], &stack[handle]) {
                if !r.is_null() {
                    let r = *r;
                    if let Some(named) = memory.type_object(r).map_err(ExecError::Memory)? {
                        self.top().stack[object] = Value::TypeHandle(named);
                    }
                }
                break;
            }
        }
        let stack = &self.top_ref().stack;
        if let (Value::TypeHandle(a), Value::TypeHandle(b)) = (&stack[n - 2], &stack[n - 1]) {
            let (a, b) = (*a, *b);
            if a != b && memory.same_type(a, b).map_err(ExecError::Memory)? {
                self.top().stack[n - 1] = Value::TypeHandle(a);
            }
        }
        Ok(())
    }

    fn compare<E>(&mut self, how: Comparison, unsigned: bool) -> Exec<(), E> {
        let result = self.compare_branch(how, unsigned)?;
        self.push(Value::I32(result as i32));
        Ok(())
    }

    fn compare_branch<E>(&mut self, how: Comparison, unsigned: bool) -> Exec<bool, E> {
        let b = self.pop()?;
        let a = self.pop()?;
        let result = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => {
                compare_ints(*x as i64, *y as i64, *x as u32 as u64, *y as u32 as u64, how, unsigned)
            }
            (Value::I64(x), Value::I64(y)) | (Value::NativeInt(x), Value::NativeInt(y)) => {
                compare_ints(*x, *y, *x as u64, *y as u64, how, unsigned)
            }
            // III.1.5: int32 and native int compare, the int32 widened.
            (Value::I32(x), Value::NativeInt(y)) => compare_ints(*x as i64, *y, *x as u32 as u64, *y as u64, how, unsigned),
            (Value::NativeInt(x), Value::I32(y)) => compare_ints(*x, *y as i64, *x as u64, *y as u32 as u64, how, unsigned),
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
            // The same two operations on managed pointers (III.1.5 allows `ceq`, `cgt.un`
            // and the branches on `&`), and on a pointer against the null pointer that
            // `Unsafe.NullRef` is: a `&` is never null, so the answer never needs the
            // implementation.
            // Two pointers into one `localloc` block, string or array are ordered as their
            // offsets are, which is what `p < end` over a buffer asks (2026-11-13,
            // [`Interpreter::compare_pointers`]); every other pair is compared as before.
            (Value::ByRef(x), Value::ByRef(y)) => match self.compare_pointers(x, y, how, unsigned) {
                Some(answer) => answer?,
                None => match (how, unsigned) {
                    (Comparison::Equal, _) => x == y,
                    (Comparison::Greater, true) => x != y,
                    _ => {
                        return Err(ExecError::Invalid(
                            "managed pointers can only be compared for equality".to_string(),
                        ))
                    }
                },
            },
            (Value::ByRef(_), Value::NativeInt(0)) | (Value::NativeInt(0), Value::ByRef(_)) => match (how, unsigned) {
                (Comparison::Equal, _) => false,
                (Comparison::Greater, true) => true,
                _ => {
                    return Err(ExecError::Invalid(
                        "managed pointers can only be compared for equality".to_string(),
                    ))
                }
            },
            // Two objects this evaluation allocated are the same object exactly when they
            // are the same allocation; one of ours is never the same object as anything
            // else -- the debuggee's, null, a string or a box we made.
            (Value::Built(x), Value::Built(y)) => match (how, unsigned) {
                (Comparison::Equal, _) => x == y,
                (Comparison::Greater, true) => x != y,
                _ => {
                    return Err(ExecError::Invalid(
                        "object references can only be compared for equality".to_string(),
                    ))
                }
            },
            // A lambda the expression wrote is an object made before this interpretation began
            // (or never made anywhere), so an allocation of ours -- a delegate interpreted code
            // made, most often -- is never it: the (d) rule's other half.
            (Value::Built(_), Value::Obj(_) | Value::Str(_) | Value::Lambda(_))
            | (Value::Obj(_) | Value::Str(_) | Value::Lambda(_), Value::Built(_)) => match (how, unsigned) {
                (Comparison::Equal, _) => false,
                (Comparison::Greater, true) => true,
                _ => {
                    return Err(ExecError::Invalid(
                        "object references can only be compared for equality".to_string(),
                    ))
                }
            },
            // Two `Type` objects the evaluation names by handle: one `RuntimeType` per type,
            // so the same type is the same object (`settle_type_handles` made one id of
            // two for one type). A handle is never null. A `Type` the program holds arrives
            // here as the handle of the type it names where `Memory::type_object` knows it;
            // otherwise it stays refused: whether that object is this type's is not known.
            (Value::TypeHandle(x), Value::TypeHandle(y)) => match (how, unsigned) {
                (Comparison::Equal, _) => x == y,
                (Comparison::Greater, true) => x != y,
                _ => {
                    return Err(ExecError::Invalid(
                        "object references can only be compared for equality".to_string(),
                    ))
                }
            },
            (Value::TypeHandle(_), Value::Obj(r)) | (Value::Obj(r), Value::TypeHandle(_)) if r.is_null() => match (how, unsigned) {
                (Comparison::Equal, _) => false,
                (Comparison::Greater, true) => true,
                _ => {
                    return Err(ExecError::Invalid(
                        "object references can only be compared for equality".to_string(),
                    ))
                }
            },
            // **A lambda the expression wrote against an object the program holds: never the
            // same object** (decided by the user 2026-10-31, `EVALUATOR.md` section 8 question
            // (d)). The lambda has no object anywhere -- it is not in the program's heap and
            // nothing ever puts it there -- so no reference the program holds can be it.
            // `EnumerableSorter.ComputeKeys` asks exactly this (`keySelector ==
            // IdentityFunction<T>.Instance`) before every `OrderBy(..)` is enumerated. **And
            // against null, the same** (the user's decision of 2026-10-31, second round): a
            // lambda the expression wrote is never null. Two lambdas are not decided and stay
            // refused below -- C# makes a capturing lambda evaluated twice into two delegates,
            // and one index here does not say which.
            (Value::Lambda(_), Value::Obj(_)) | (Value::Obj(_), Value::Lambda(_)) => match (how, unsigned) {
                (Comparison::Equal, _) => false,
                (Comparison::Greater, true) => true,
                _ => {
                    return Err(ExecError::Invalid(
                        "object references can only be compared for equality".to_string(),
                    ))
                }
            },
            // A value this evaluation built -- a string, a box -- is never the same object
            // as anything the debuggee holds, and never null.
            (Value::Str(_), Value::Obj(_)) | (Value::Obj(_), Value::Str(_)) => {
                match (how, unsigned) {
                    (Comparison::Equal, _) => false,
                    (Comparison::Greater, true) => true,
                    _ => {
                        return Err(ExecError::Invalid(
                            "object references can only be compared for equality".to_string(),
                        ))
                    }
                }
            }
            _ => {
                return Err(ExecError::Invalid(format!(
                    "comparing {} with {}",
                    a.kind().describe(),
                    b.kind().describe()
                )))
            }
        };
        Ok(result)
    }
}

/// A read or write that would run past the end of a `localloc` block.
fn outside_block<E>(doing: &str, width: usize, len: usize) -> ExecError<E> {
    ExecError::Refused(format!(
        "a {doing} of {width} byte(s) that runs past the end of the stackalloc block it points into ({len} bytes): what lies there in the program is not the block's"
    ))
}

/// Arithmetic that would need a pointer's address (`(nint)p & 3`, `p * 2`): unverifiable IL
/// may do it to any pointer, and no pointer the interpreter holds is a number.
fn pointer_as_number<E>(op: &str) -> ExecError<E> {
    ExecError::Refused(format!("'{op}' on a pointer the evaluation holds, as though it were a number: it has no address"))
}

/// What a managed pointer points at, for a refusal a person reads.
fn describe_pointer(ptr: &ManagedPtr) -> &'static str {
    match ptr {
        ManagedPtr::Field { .. } | ManagedPtr::BuiltField { .. } | ManagedPtr::FieldOf { .. } => "a field",
        ManagedPtr::Element { .. } => "an element of an array the program holds",
        ManagedPtr::BuiltElement { .. } => "an element of an array this evaluation built",
        ManagedPtr::Local { .. } => "a local",
        ManagedPtr::Argument { .. } => "an argument",
        ManagedPtr::Temp { .. } | ManagedPtr::Pinned(_) => "a value this evaluation holds",
        ManagedPtr::Static { .. } => "a static field",
        ManagedPtr::Unboxed { .. } | ManagedPtr::BuiltBox { .. } => "a boxed value",
        ManagedPtr::Stack { .. } => "stackalloc memory",
        ManagedPtr::StrChar { .. } => "a character of a string",
    }
}

/// The bytes one number is stored as, at the width `stind` or `stobj` names: little-endian,
/// truncated to the width as III.1.6 says a store truncates. Only a number is stored: a
/// reference has no bytes here, and a pointer the evaluation holds has no address to write.
fn scalar_bytes<E>(value: &Value, to: ConvTo) -> Exec<Vec<u8>, E> {
    let width = width_of(to);
    let float = matches!(to, ConvTo::R4 | ConvTo::R8 | ConvTo::RUn);
    match value {
        Value::F(f) if float => Ok(if width == 4 { (*f as f32).to_le_bytes().to_vec() } else { f.to_le_bytes().to_vec() }),
        // An int32 fills one, two or four bytes, or widens to a native int (III.1.6).
        Value::I32(v) if !float && (width <= 4 || matches!(to, ConvTo::I | ConvTo::U)) => Ok(i64::from(*v).to_le_bytes()[..width].to_vec()),
        Value::I64(v) if !float && width == 8 => Ok(v.to_le_bytes().to_vec()),
        Value::NativeInt(v) if !float && width == 8 => Ok(v.to_le_bytes().to_vec()),
        Value::ByRef(_) | Value::Function(_) => Err(ExecError::Refused(
            "storing a pointer the evaluation holds into stackalloc memory: there it would be the bytes of an address, and it has none".to_string(),
        )),
        Value::Obj(_) | Value::Str(_) | Value::Built(_) | Value::Lambda(_) | Value::TypeHandle(_) | Value::FieldHandle(_) => Err(ExecError::Refused(
            "storing an object reference into stackalloc memory: a reference is never bytes the interpreter holds".to_string(),
        )),
        Value::Struct { .. } => Err(ExecError::Refused(
            "storing a value type held by value into stackalloc memory: how it lies in bytes is not known to the interpreter".to_string(),
        )),
        other => Err(ExecError::Invalid(format!("storing {} into {width} byte(s) of stackalloc memory", other.kind().describe()))),
    }
}

fn returned_frame<E>() -> ExecError<E> {
    ExecError::Refused("a managed pointer into a method that has already returned is not followed".to_string())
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
        "div" | "div.un" | "rem" | "rem.un" => {
            // III.3.31/3.55: dividing by zero raises, and it raises in the *program*, so
            // it is a throw rather than this interpreter declining (section 8 question 4).
            if b == 0 {
                return Err(thrown(DIVIDE_BY_ZERO));
            }
            // III.3.31/3.55: `int.MinValue / -1` (and `% -1`) has no representable answer and
            // raises -- `wrapping_div` would have quietly answered MinValue. ECMA names
            // ArithmeticException; the runtime raises its subclass OverflowException, for `rem`
            // as for `div`, on x64 (the `idiv` fault) and on arm64 (the JIT's own check,
            // `SCK_ARITH_EXCPN` -> `CORINFO_HELP_OVERFLOW`; `%` is morphed to `/` first):
            // measured on linux-x64 .NET 10.0.13 and read in the JIT at v10.0.13 (2026-10-31).
            // `div.un`/`rem.un` read the same bits as unsigned, where the pair is ordinary.
            if matches!(op, "div" | "rem") && a == i32::MIN && b == -1 {
                return Err(thrown(OVERFLOW));
            }
            match op {
                "div" => a.wrapping_div(b),
                "rem" => a.wrapping_rem(b),
                "div.un" => ((a as u32) / (b as u32)) as i32,
                _ => ((a as u32) % (b as u32)) as i32,
            }
        }
        _ => unreachable!("binary_numeric names its operation"),
    })
}

fn int_op64<E>(a: i64, b: i64, op: &str) -> Exec<i64, E> {
    Ok(match op {
        "add" => a.wrapping_add(b),
        "sub" => a.wrapping_sub(b),
        "mul" => a.wrapping_mul(b),
        "div" | "div.un" | "rem" | "rem.un" => {
            // The same two rules as `int_op32`, at 64 bits.
            if b == 0 {
                return Err(thrown(DIVIDE_BY_ZERO));
            }
            if matches!(op, "div" | "rem") && a == i64::MIN && b == -1 {
                return Err(thrown(OVERFLOW));
            }
            match op {
                "div" => a.wrapping_div(b),
                "rem" => a.wrapping_rem(b),
                "div.un" => ((a as u64) / (b as u64)) as i64,
                _ => ((a as u64) % (b as u64)) as i64,
            }
        }
        _ => unreachable!("binary_numeric names its operation"),
    })
}

fn checked_i64(a: i64, b: i64, op: &str) -> Option<i64> {
    match op {
        "add" => a.checked_add(b),
        "sub" => a.checked_sub(b),
        _ => a.checked_mul(b),
    }
}

fn checked_u64(a: u64, b: u64, op: &str) -> Option<u64> {
    match op {
        "add" => a.checked_add(b),
        "sub" => a.checked_sub(b),
        _ => a.checked_mul(b),
    }
}

fn float_op(a: f64, b: f64, op: &str) -> f64 {
    match op {
        "add" => a + b,
        "sub" => a - b,
        "mul" => a * b,
        "div" | "div.un" => a / b,
        _ => a % b,
    }
}

/// `conv.*`, unchecked (ECMA-335 III.3.27 and its Table III.8).
///
/// **Widening to 64 bits depends on the target's sign, not the source's.** An `int32` on
/// the stack carries no sign of its own, and `conv.u8` / `conv.u` *zero*-extend it where
/// `conv.i8` / `conv.i` sign-extend; `conv.r.un` reads the integer as unsigned. Until
/// 2026-10-19 all three sign-extended, which is right for every value below 2^31 and wrong
/// for the rest -- and a `uint` hash code is the rest half the time. `Dictionary<string, _>`
/// computes its bucket as `HashHelpers.FastMod(hashCode, (uint)buckets.Length,
/// _fastModMultiplier)`, `(((multiplier * value) >> 32) + 1) * divisor >> 32` over `ulong`s,
/// and with `value` sign-extended the bucket fell outside the array (`dictsi["two"]` "threw
/// IndexOutOfRangeException") or on the wrong chain (`digits["five"]` reaching
/// `KeyNotFoundException`), for exactly the keys whose non-randomized hash has bit 31 set:
/// "two", "five", "six" of the eleven in `nc-evalarraysindexers`.
fn convert<E>(v: Value, to: ConvTo) -> Exec<Value, E> {
    let as_f = v.as_f64();
    let as_i = v.as_i64();
    // The operand read as an unsigned integer of its own width, for the zero-extending
    // forms; a float is not an integer and goes through `narrow` as before.
    let as_u = match v {
        Value::I32(x) => Some(x as u32 as i64),
        _ => as_i,
    };
    Ok(match to {
        ConvTo::I1 => Value::I32(narrow(as_i, as_f)? as i8 as i32),
        ConvTo::I2 => Value::I32(narrow(as_i, as_f)? as i16 as i32),
        ConvTo::I4 => Value::I32(narrow(as_i, as_f)? as i32),
        ConvTo::U1 => Value::I32(narrow(as_i, as_f)? as u8 as i32),
        ConvTo::U2 => Value::I32(narrow(as_i, as_f)? as u16 as i32),
        ConvTo::U4 => Value::I32(narrow(as_i, as_f)? as u32 as i32),
        ConvTo::I8 => Value::I64(narrow(as_i, as_f)?),
        ConvTo::U8 => Value::I64(narrow_unsigned(as_u, as_f)?),
        ConvTo::I => Value::NativeInt(narrow(as_i, as_f)?),
        ConvTo::U => Value::NativeInt(narrow_unsigned(as_u, as_f)?),
        // conv.r4 rounds to float precision and stays on the stack as F: this is the
        // recorded `double d = 310.1f` behaviour, and losing it here would lose it there.
        // An integer is rounded once, straight to float, not through a double first.
        ConvTo::R4 => Value::F(match (as_f, as_i) {
            (Some(f), _) => f as f32 as f64,
            (None, Some(i)) => i as f32 as f64,
            (None, None) => widen(as_i, as_f)?,
        }),
        ConvTo::R8 => Value::F(widen(as_i, as_f)?),
        ConvTo::RUn => Value::F(match (as_f, as_u) {
            (Some(f), _) => f,
            (None, Some(u)) => u as u64 as f64,
            (None, None) => widen(as_i, as_f)?,
        }),
    })
}

/// `narrow` for a target that is unsigned and 64 bits wide: a float in `[2^63, 2^64)` is
/// in range for it and must not saturate at `i64::MAX`.
fn narrow_unsigned<E>(as_u: Option<i64>, as_f: Option<f64>) -> Exec<i64, E> {
    if let Some(i) = as_u {
        return Ok(i);
    }
    if let Some(f) = as_f {
        return Ok(if f >= 0.0 { f as u64 as i64 } else { f as i64 });
    }
    Err(ExecError::Invalid("conv on a value that is not a number".to_string()))
}

/// `conv.ovf.*`: the conversion, or an `OverflowException` where the value does not fit.
/// `unsigned` reads the operand as unsigned first (the `.un` forms).
fn convert_checked<E>(v: Value, to: ConvTo, unsigned: bool) -> Exec<Value, E> {
    let wide: i128 = match &v {
        Value::I32(x) => if unsigned { i128::from(*x as u32) } else { i128::from(*x) },
        Value::I64(x) | Value::NativeInt(x) => if unsigned { i128::from(*x as u64) } else { i128::from(*x) },
        Value::F(f) => {
            if !f.is_finite() {
                return Err(thrown(OVERFLOW));
            }
            f.trunc() as i128
        }
        other => return Err(ExecError::Invalid(format!("conv.ovf on {}", other.kind().describe()))),
    };
    let (lo, hi): (i128, i128) = match to {
        ConvTo::I1 => (i128::from(i8::MIN), i128::from(i8::MAX)),
        ConvTo::I2 => (i128::from(i16::MIN), i128::from(i16::MAX)),
        ConvTo::I4 => (i128::from(i32::MIN), i128::from(i32::MAX)),
        ConvTo::I8 | ConvTo::I => (i128::from(i64::MIN), i128::from(i64::MAX)),
        ConvTo::U1 => (0, i128::from(u8::MAX)),
        ConvTo::U2 => (0, i128::from(u16::MAX)),
        ConvTo::U4 => (0, i128::from(u32::MAX)),
        ConvTo::U8 | ConvTo::U => (0, i128::from(u64::MAX)),
        ConvTo::R4 | ConvTo::R8 | ConvTo::RUn => return convert(v, to),
    };
    if wide < lo || wide > hi {
        return Err(thrown(OVERFLOW));
    }
    Ok(match to {
        ConvTo::I1 | ConvTo::I2 | ConvTo::I4 => Value::I32(wide as i32),
        ConvTo::U1 | ConvTo::U2 | ConvTo::U4 => Value::I32(wide as u32 as i32),
        ConvTo::I8 => Value::I64(wide as i64),
        ConvTo::U8 => Value::I64(wide as u64 as i64),
        ConvTo::I => Value::NativeInt(wide as i64),
        ConvTo::U => Value::NativeInt(wide as u64 as i64),
        ConvTo::R4 | ConvTo::R8 | ConvTo::RUn => unreachable!("handled above"),
    })
}

/// How many bytes an `ldind` of this width reads.
fn width_of(to: ConvTo) -> usize {
    match to {
        ConvTo::I1 | ConvTo::U1 => 1,
        ConvTo::I2 | ConvTo::U2 => 2,
        ConvTo::I4 | ConvTo::U4 | ConvTo::R4 => 4,
        ConvTo::I8 | ConvTo::U8 | ConvTo::R8 | ConvTo::RUn => 8,
        ConvTo::I | ConvTo::U => std::mem::size_of::<usize>(),
    }
}

/// Bytes read from the debuggee as the stack value an `ldind` of this width pushes.
fn from_bytes(bytes: &[u8], to: ConvTo) -> Value {
    let mut buf = [0u8; 8];
    let n = bytes.len().min(8);
    buf[..n].copy_from_slice(&bytes[..n]);
    let raw = u64::from_le_bytes(buf);
    match to {
        ConvTo::I1 => Value::I32(i32::from(raw as u8 as i8)),
        ConvTo::U1 => Value::I32(i32::from(raw as u8)),
        ConvTo::I2 => Value::I32(i32::from(raw as u16 as i16)),
        ConvTo::U2 => Value::I32(i32::from(raw as u16)),
        ConvTo::I4 | ConvTo::U4 => Value::I32(raw as u32 as i32),
        ConvTo::I8 | ConvTo::U8 => Value::I64(raw as i64),
        ConvTo::R4 => Value::F(f64::from(f32::from_bits(raw as u32))),
        ConvTo::R8 | ConvTo::RUn => Value::F(f64::from_bits(raw)),
        ConvTo::I | ConvTo::U => Value::NativeInt(raw as i64),
    }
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
