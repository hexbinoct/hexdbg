//! Values: turn an `ICorDebugValue` into text, a type name, and (if it has any) children.
//!
//! Phase 1 rendering, chosen to match what both oracles already agree on so that the first
//! divergences are about substance (`DESIGN.md` §7): primitives as C# literals, `97 'a'`
//! for a char, strings quoted, `null`, objects as `{Ns.Type}`, arrays as `{int[5]}`, enums
//! by name. No properties and no `ToString()` — func-eval is Phase 3. `DebuggerDisplay`
//! is honoured (Phase 2, `display.rs`): a type that carries one is rendered by it instead
//! of as `{Ns.Type}`.
//!
//! Every value handle here is stop-scoped. They live in a [`ValueTable`] owned by the
//! session's `Stopped` state and are dropped with it (`DESIGN.md` §4).

use icordebug::*;

use crate::browsable::{self, Browsable};
use crate::collections::{self, Layout};
use crate::display;
use crate::funceval;
use crate::metadata::string_value;
use crate::module::{Module, Modules};
use crate::types::{is_primitive, type_name};
use crate::{msg, Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub type_name: String,
    /// 0 when the value has no children.
    pub reference: u32,
    pub named: Option<u32>,
    pub indexed: Option<u32>,
    /// The value was read out of a static whose declaring type has a `.cctor`, and the
    /// storage reads as that type's default. `EVALUATOR.md` section 8 question 3: the
    /// initializer may not have run, or the program may really hold a default there, and
    /// nothing in ICorDebug tells the two apart. DAP's `evaluate` response has nowhere to
    /// put this, which is why it rides on the engine's own type and not on the wire.
    pub may_be_uninitialised: bool,
    /// DAP's `VariablePresentationHint.lazy`: what is shown is not the value but an offer to
    /// get it, and the value is what a `variables` request on `reference` answers -- one
    /// variable. Set where reading the value means running program code (a type
    /// initializer) and the func-eval setting is `onRequest`: the client's expansion is the
    /// user's request (`EVALUATOR.md` section 8 question 3, 2026-10-19).
    pub lazy: bool,
    /// The evaluation threw (`EVALUATOR.md` section 8 question 4): `value` names the
    /// expression and the exception, and this is the exception's type. A surface that
    /// presents values marks it as a failed evaluation (DAP's
    /// `presentationHint.attributes: ["failedEvaluation"]`); it is never an offer.
    pub thrown: Option<String>,
    /// Where the value's bytes are in the debuggee, as of this stop (DAP's
    /// `memoryReference`, `memory.rs`): a reference's target -- an object's start, an
    /// array's first element, a string's first character --, a value type's home, a
    /// pointer's pointee. `None` for null, a value held in a register, and a value the
    /// debugger holds rather than the program.
    pub memory_reference: Option<u64>,
    /// DAP's `valueLocationReference` (`locations.rs`): a delegate's target method's source,
    /// answered by `Request::Location`. `None` for every other value.
    pub value_location: Option<u32>,
    /// DAP's `evaluateName`: an expression this engine's evaluator reads back to this value
    /// at this stop -- VS Code's "Add to Watch" and "Copy as Expression" -- worked out from the
    /// path the value was reached by ([`Source::evaluate_name`]). `None` for a row that has no
    /// C# expression (`Raw View`, `Static members`, a proxy's rows, a qualified base member,
    /// a step's returned value) rather than one that reads something else.
    pub evaluate_name: Option<String>,
}

/// The one message four layers spell out, kept in one place because the chain walk has to
/// recognise its own null reference in order to say more about it than this.
pub const NULL_REFERENCE: &str = "Object reference not set to an instance of an object.";

/// A static field whose storage reads as its type's default, where the declaring type
/// declares a `.cctor`. Named, because the sentence a refusal grows is only worth reading
/// if it says *which* static and *which* type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UninitialisedStatic {
    pub declaring: String,
    pub field: String,
}

impl UninitialisedStatic {
    /// What a null-reference refusal says once it knows where the null came from. It does
    /// not claim the initializer has not run, because nothing in ICorDebug can tell it
    /// that; it says the two readings exist and which one this engine will not resolve by
    /// running code (`EVALUATOR.md` section 8 question 3).
    ///
    /// The last clause is the func-eval setting's (2026-10-19). Under `never` it is the
    /// sentence every archive recorded. Under `onRequest` the refusal does not reach a
    /// reader implicitly -- the session offers the read instead (`session::evaluate`) -- and
    /// under `always` the initializer has been run, or the program has visibly run it, by
    /// the time a refusal is worded, so the default it reports is the program's.
    pub fn sentence(&self) -> String {
        let last = match crate::funceval::mode() {
            crate::settings::FuncEvalMode::Never => {
                " hexdbg reads static storage as it is and will not run a type initializer to find out."
            }
            _ => " The type initializer has been run, or the program has run it, so the default is the program's own.",
        };
        let head = format!(
            concat!(
                "{} '{}' is a static field of '{}', which declares a static constructor, and its ",
                "storage reads as the default: the initializer may not have run yet, or the program may hold a ",
                "default there, and nothing in ICorDebug tells the two apart.",
            ),
            NULL_REFERENCE, self.field, self.declaring
        );
        head + last
    }

    /// Whether a refusal was grown by this doubt ([`Self::sentence`]): the read the user
    /// asked for failed *because* a static read as its default, which `onRequest` offers to
    /// resolve rather than refuse.
    pub fn grew(error: &crate::Error) -> bool {
        error.to_string().contains("which declares a static constructor, and its storage reads as the default")
    }
}

/// A value an identifier resolved to, and what the engine can honestly say about it
/// beyond the value itself. A local resolves with nothing to add; a static may not.
pub struct Resolved {
    pub value: ComPtr<ICorDebugValue>,
    pub may_be_uninitialised: Option<UninitialisedStatic>,
}

/// How a value was reached from the frame, so it can be reached again. mscordbi's
/// `ICorDebugObjectValue` is a snapshot of the object taken when it was created, so a
/// handle kept across a `setVariable` keeps showing the old field value; difftest's
/// self-check (response against read-back) caught exactly that on the first ported run,
/// and it is the stale-tree finding `difftest/README.md` records against netcoredbg.
/// Every node therefore stores its path and the session re-fetches along it for each read.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Local { frame: usize, name: String },
    Expression { frame: usize, expression: String },
    Member { parent: Box<Source>, name: String },
    Element { parent: Box<Source>, indices: Vec<u32> },
    /// The `[DebuggerTypeProxy]` of the value at `parent`, constructed in the program
    /// (`render::make_proxy`): a proxy is made again, through the request's replay, each
    /// time a path through it is read.
    Proxy { parent: Box<Source> },
    /// The exception evaluating `parent` threw (`EVALUATOR.md` section 8 question 4): the
    /// object behind a throw's `variablesReference`. Read again by evaluating `parent`
    /// again and keeping what it throws, as every other path is read again.
    Exception { parent: Box<Source> },
    /// The field `field` followed `steps` times from `parent`: a walked collection view's way
    /// to its element (`collections::Step::Walk`). A linked list's element 900 is `head` then
    /// `next` 900 times, and as nested `Member`s that path would be 900 deep -- resolved,
    /// cloned and dropped by recursion. One node, resolved by a loop.
    Walk { parent: Box<Source>, field: String, steps: u32 },
}

/// The longest walk ([`Source::Walk`]) spelled out as an `evaluateName`: `head.next` that
/// many times. Past it the expression would be longer than anyone reads, and the row gets
/// none; its position in the view is in its name.
const MAX_SPELLED_WALK: u32 = 16;

/// Whether `name` can follow a `.` in C#: an identifier (a verbatim `@` allowed), or one of
/// the debugger's own `$` names.
fn is_member_name(name: &str) -> bool {
    let name = name.strip_prefix('@').or_else(|| name.strip_prefix('$')).unwrap_or(name);
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c == '_' || c.is_alphabetic()) && chars.all(|c| c == '_' || c.is_alphanumeric())
}

impl Source {
    /// DAP's `evaluateName` for the value at this path: the C# expression this engine's
    /// evaluator reads back to it (`Variable::evaluate_name`). A local is its name, an
    /// expression the expression -- parenthesized under a member or an index unless it is a
    /// plain chain --, a member `.name`, an element `[i, j]`, a walk its field that many times.
    /// `None` where some step has no C# spelling: a `[DebuggerTypeProxy]`'s members (the proxy
    /// is an object the program does not hold), the exception a getter threw, a name that is
    /// not an identifier (`<Type>.<Method> returned`), a walk longer than
    /// [`MAX_SPELLED_WALK`]. A view's element is spelled by the route it was read by
    /// (`list._items[2]`), which is the same value at this stop as `list[2]`.
    pub fn evaluate_name(&self) -> Option<String> {
        match self {
            Source::Local { name, .. } => is_member_name(name).then(|| name.clone()),
            Source::Expression { expression, .. } => Some(expression.trim().to_string()).filter(|e| !e.is_empty()),
            // An auto-property's backing field, which a view's walk names (a tree node's
            // `<Left>k__BackingField`), is read by the property it backs.
            Source::Member { parent, name } => {
                let name = display_field_name(name);
                is_member_name(&name).then_some(())?;
                Some(format!("{}.{name}", parent.receiver_name()?))
            }
            Source::Element { parent, indices } => {
                let indices: Vec<String> = indices.iter().map(u32::to_string).collect();
                Some(format!("{}[{}]", parent.receiver_name()?, indices.join(", ")))
            }
            Source::Walk { parent, field, steps } if *steps <= MAX_SPELLED_WALK && is_member_name(field) => {
                Some(format!("{}{}", parent.receiver_name()?, format!(".{field}").repeat(*steps as usize)))
            }
            Source::Walk { .. } | Source::Proxy { .. } | Source::Exception { .. } => None,
        }
    }

    /// [`Self::evaluate_name`] as the receiver of a member or an index: an expression that is
    /// not a plain chain of names, members and indices goes in parentheses (`(a + b).X`).
    fn receiver_name(&self) -> Option<String> {
        let name = self.evaluate_name()?;
        match self {
            Source::Expression { .. } if !name.chars().all(|c| c.is_alphanumeric() || "_$@.[]".contains(c)) => Some(format!("({name})")),
            _ => Some(name),
        }
    }

    /// The frame the path starts from.
    pub fn frame(&self) -> usize {
        match self {
            Source::Local { frame, .. } | Source::Expression { frame, .. } => *frame,
            Source::Member { parent, .. } | Source::Element { parent, .. } | Source::Proxy { parent } | Source::Walk { parent, .. } | Source::Exception { parent } => parent.frame(),
        }
    }

    /// The path as the expression a user would write for it: `byName["unit"]`,
    /// `byName["unit"].Inner`, `local.Field[2]`. A message's subject, and the expression a
    /// throw's answer names (Visual Studio's row for a getter that threw names the row's full
    /// expression, `'raising.Refused' threw an exception of type ...`).
    pub fn text(&self) -> String {
        match self {
            Source::Local { name, .. } => name.clone(),
            Source::Expression { expression, .. } => expression.clone(),
            Source::Member { parent, name } => format!("{}.{name}", parent.text()),
            Source::Element { parent, indices } => {
                let indices: Vec<String> = indices.iter().map(u32::to_string).collect();
                format!("{}[{}]", parent.text(), indices.join(", "))
            }
            Source::Proxy { parent } | Source::Exception { parent } => parent.text(),
            Source::Walk { parent, field, steps } => {
                let mut text = parent.text();
                if *steps <= 4 {
                    (0..*steps).for_each(|_| text.push_str(&format!(".{field}")));
                } else {
                    text.push_str(&format!(".{field}(x{steps})"));
                }
                text
            }
        }
    }
}

/// What a `variablesReference` names.
#[derive(Clone)]
pub enum Node {
    /// The `Locals` scope of a frame; expanded by the session, which owns the frames.
    Locals { frame: usize },
    Object { source: Source, frame: Option<ComPtr<ICorDebugFrame>> },
    Array { source: Source },
    /// The static fields of an object's type, the synthetic `Static members` child.
    Statics { source: Source, frame: Option<ComPtr<ICorDebugFrame>> },
    /// The same object as its `Object` node, expanded *without* its collection view: the
    /// synthetic `Raw View` child a view hides the real fields behind. It resolves along
    /// the same path — this is one value presented two ways, not two values.
    Raw { source: Source, frame: Option<ComPtr<ICorDebugFrame>> },
    /// A value that needs program code run before it can be read, offered rather than
    /// shown (`Variable::lazy`). Expanding it is the request: the session runs the
    /// initializers `pending` names, then reads `source` and answers that one value under
    /// `name`.
    Lazy { source: Source, name: String, pending: Vec<crate::funceval::Pending> },
    /// A frame's `Registers` scope, or one of its groups (`registers.rs`); expanded by the
    /// session, which owns the frames. Holds no handle: the set is read again at each
    /// expansion.
    Registers { frame: usize, group: crate::registers::Group },
}

/// A struct copy the evaluation holds (2026-10-24): an answer of a value type the
/// interpreter read out of the program -- `byName["unit"]`, a `Point` an indexer's body
/// `ldobj`'d from an entry -- for which no live value exists, since nothing in the program
/// holds that copy. Shown read-only, as Visual Studio shows a func-eval's struct result: its
/// type and its fields, each a value the program holds (an object), a computed one (a
/// number, a string), or a struct copy of its own. Its parts cannot be written: a write would
/// change a copy nobody reads, which is C#'s CS1612 (`STRUCT_COPY_WRITE`). Nothing is made in
/// the program for it, in any mode; a node of one re-reads its path, as every node does.
#[derive(Clone)]
pub struct StructCopy {
    pub type_name: String,
    pub fields: Vec<(String, CopyField)>,
    /// Its `[DebuggerDisplay]`, rendered from the copy's own fields where every fragment
    /// names one (`Point`'s `({X}, {Y})`); `None` shows the type in braces.
    pub display: Option<String>,
    /// Its type, as the interpretation held it (`type_name` may be a display's `Type =`).
    pub ty: ComPtr<ICorDebugType>,
    /// The struct itself, as the interpretation held it, in a form any interpretation at
    /// this stop takes back (`DebuggeeMemory::import`): what a getter, a `ToString` or a call
    /// runs against (2026-10-24, the copy's properties, its receiver and argument uses). `Err`
    /// says why it cannot be (a field holds an object the evaluation built, ...). Rebuilt with
    /// the copy, by re-reading its path, so it never outlives a `Continue`.
    pub held: std::result::Result<Held, String>,
    /// A `System.Nullable<T>` (2026-10-26): shown as the value it holds, or `null`, under
    /// its `T?` type -- as a `Nullable<T>` the program holds is (`nullable`), and as Visual
    /// Studio shows a func-eval's `int?` -- never as a struct with `hasValue` and `value`.
    /// `display` carries that text; a member of it (`.Value`, `.HasValue`) is still read from
    /// the copy.
    pub nullable: bool,
}

/// A struct copy's value, independent of the interpretation that read it: the live objects
/// its fields point to (valid until the next `Continue`, as every value of a stop is), its
/// numbers as the evaluation stack held them, and its struct fields as copies of their own.
#[derive(Clone)]
pub struct Held {
    pub ty: ComPtr<ICorDebugType>,
    pub fields: Vec<HeldField>,
}

/// One instance field of a [`Held`] struct, by the class and token that declare it.
#[derive(Clone)]
pub struct HeldField {
    pub module_idx: usize,
    pub class: ComPtr<ICorDebugClass>,
    pub token: u32,
    pub value: HeldValue,
}

#[derive(Clone)]
pub enum HeldValue {
    Number(cil::Value),
    Null,
    /// A string this evaluation built (`cil::Value::Str`).
    Str(String),
    Object(ComPtr<ICorDebugValue>),
    Struct(Held),
    Type(ComPtr<ICorDebugType>),
}

#[derive(Clone)]
pub enum CopyField {
    Live(ComPtr<ICorDebugValue>),
    Computed { value: String, type_name: String },
    Copy(StructCopy),
    /// A field the evaluation cannot show (an object it built itself, ...), and why.
    Unavailable(String),
}

impl std::fmt::Debug for StructCopy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.fields.iter().map(|(n, _)| n.as_str()).collect();
        write!(f, "StructCopy({}: {})", self.type_name, names.join(", "))
    }
}

impl StructCopy {
    /// The fields its expansion lists: all but those the compiler named for itself
    /// (`browsable::hides_generated`), as a live struct's expansion leaves them out. An
    /// auto-property's backing field is already under its property's name here. The hidden
    /// ones stay in `fields`: a getter run against the copy, or a member read of it, still
    /// reaches them.
    pub fn shown_fields(&self) -> impl Iterator<Item = &(String, CopyField)> {
        self.fields.iter().filter(|(name, _)| !browsable::hides_generated(name))
    }

    /// How the copy is shown: its type in braces, as any struct with no presentation is.
    pub fn text(&self) -> String {
        self.display.clone().unwrap_or_else(|| format!("{{{}}}", self.type_name))
    }

    /// A field's text, for a display fragment naming it: `None` where it cannot be shown.
    pub fn field_text(&self, name: &str, nq: bool, modules: &Modules) -> Option<String> {
        match &self.fields.iter().find(|(n, _)| n == name)?.1 {
            CopyField::Computed { value, type_name } if nq && type_name == "string" => {
                Some(value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value).to_string())
            }
            CopyField::Computed { value, .. } => Some(value.clone()),
            CopyField::Live(v) => {
                if nq {
                    if let Ok(Some(text)) = string_text(v) {
                        return Some(text);
                    }
                }
                describe(v, modules, None).ok().map(|d| d.value)
            }
            CopyField::Copy(inner) => Some(inner.text()),
            CopyField::Unavailable(_) => None,
        }
    }

    /// A field of the copy as a value: a live one as it is, a computed one or a nested copy
    /// as the markers the rest of the engine reads them by.
    pub fn field(&self, name: &str) -> Result<ComPtr<ICorDebugValue>> {
        match self.fields.iter().find(|(n, _)| n == name).map(|(_, f)| f) {
            Some(CopyField::Live(v)) => Ok(v.clone()),
            Some(CopyField::Computed { value, type_name }) => Err(crate::Error::Synthetic { value: value.clone(), type_name: type_name.clone() }),
            Some(CopyField::Copy(inner)) => Err(crate::Error::Copy(inner.clone())),
            Some(CopyField::Unavailable(why)) => Err(crate::Error::Message(why.clone())),
            None => Err(crate::Error::Message(format!("'{}' does not contain a definition for '{name}'", self.type_name))),
        }
    }
}

/// C#'s CS1612, for a write into a struct copy: what Visual Studio answers when a field of
/// a func-eval's struct result is edited. `receiver` is the expression the copy came from.
pub fn struct_copy_write(receiver: &str) -> String {
    format!("Cannot modify the return value of '{receiver}' because it is not a variable")
}

/// The row of a struct copy: its text, and a node that expands to its fields and properties
/// by reading `source` again.
///
/// Its text is a presentation as a live value's is (`variable`, step 4): its
/// `[DebuggerDisplay]`, else -- where a presentation may run code -- its `ToString()`
/// override interpreted against the copy (2026-10-24; `KeyValuePair`'s `[a, 1]`), with a call
/// that needs recorded for the request's replay to make, or the row offered by name where the
/// table offers calls; else `{Ns.Type}`. Under `never` nothing runs and the text is the old one.
pub fn copy_variable(name: String, copy: &StructCopy, source: Source, modules: &Modules, table: &mut ValueTable, frame: Option<&ComPtr<ICorDebugFrame>>) -> Variable {
    let evaluate_name = source.evaluate_name();
    let (text, noted, calls) = if funceval::mode() == crate::settings::FuncEvalMode::Never {
        (copy.text(), Vec::new(), Vec::new())
    } else {
        funceval::watch_all(|| funceval::as_rendering(|| copy_text(copy, modules, frame)))
    };
    let missing = noted.iter().any(|p| p.why == funceval::Why::Missing);
    if table.offer_calls && (!calls.is_empty() || missing) {
        let pending: Vec<funceval::Pending> = noted.into_iter().filter(|p| p.why == funceval::Why::Missing).collect();
        let text = if calls.is_empty() { lazy_row_text(&funceval::missing_owner_names(&pending, modules)) } else { lazy_call_text(&calls) };
        let reference = table.add(Node::Lazy { source, name: name.clone(), pending });
        return Variable { name, value: text, type_name: copy.type_name.clone(), reference, named: None, indexed: None, may_be_uninitialised: false, lazy: true, memory_reference: None, value_location: None, evaluate_name: evaluate_name.clone(), thrown: None };
    }
    // A `Nullable<T>` is its value: a struct's expands as that struct, under `S?` (what
    // `nullable` does with a live one); anything else, and `null`, does not expand.
    if copy.nullable {
        let has_value = !matches!(copy.fields.iter().find(|(n, _)| n == "hasValue"), Some((_, CopyField::Computed { value, .. })) if value == "false");
        if let (true, Some((field, CopyField::Copy(inner)))) = (has_value, copy.fields.iter().find(|(n, _)| n == "value")) {
            let inner = StructCopy { type_name: copy.type_name.clone(), ..inner.clone() };
            let child = Source::Member { parent: Box::new(source), name: field.clone() };
            // The row is the nullable's own, shown as what it holds.
            return Variable { evaluate_name, ..copy_variable(name, &inner, child, modules, table, frame) };
        }
        return Variable { name, value: text, type_name: copy.type_name.clone(), reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: evaluate_name.clone(), thrown: None };
    }
    let count = copy.shown_fields().count() + copy_properties(copy, modules).len() + usize::from(static_field_count(&copy.ty, modules) > 0);
    let reference = if count == 0 { 0 } else { table.add(Node::Object { source, frame: None }) };
    let named = (count > 0).then_some(count as u32);
    Variable { name, value: text, type_name: copy.type_name.clone(), reference, named, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: evaluate_name.clone(), thrown: None }
}

/// A copy's presentation: its `[DebuggerDisplay]` where its type has one (rendered from its
/// fields, or the type in braces where it could not be -- an attribute takes precedence over
/// `ToString`, as `displayed` has it), else its `ToString()` override (`render.rs`).
pub(crate) fn copy_text(copy: &StructCopy, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> String {
    if copy.display.is_some() || matches!(display::lookup(&copy.ty, modules), Some((_, Some(_)))) {
        return copy.text();
    }
    crate::render::copy_to_string_text(copy, modules, frame).unwrap_or_else(|| copy.text())
}

/// The properties a copy's expansion lists beside its fields: those its type declares that
/// no field already stands for, as a live struct's expansion lists them (`listed_on`).
fn copy_properties(copy: &StructCopy, modules: &Modules) -> Vec<crate::eval::getter::Listed> {
    let shown: Vec<String> = copy.fields.iter().map(|(n, _)| n.clone()).collect();
    let mut out = Vec::new();
    for (t, _, module_idx, td) in hierarchy(&copy.ty, modules).unwrap_or_default() {
        let Some(module) = modules.get(module_idx) else { continue };
        out.extend(crate::eval::getter::listed_on(module, module_idx, td, &t, &shown, false));
    }
    out
}

/// A struct copy's fields as rows, in metadata order, each under `source`'s path; then its
/// properties, each read by interpreting its getter against the copy (2026-10-24), under the
/// rules a live value's property row is read by (`property_row`): a getter that needs a call
/// has it recorded for the replay (`always`) or is offered by name (`onRequest`).
pub fn copy_children(copy: &StructCopy, source: &Source, modules: &Modules, table: &mut ValueTable, frame: Option<&ComPtr<ICorDebugFrame>>) -> Vec<Variable> {
    let mut out: Vec<Variable> = copy
        .shown_fields()
        .map(|(name, field)| {
            let child = Source::Member { parent: Box::new(source.clone()), name: name.clone() };
            match field {
                CopyField::Live(v) => variable(name.clone(), v, child, modules, table, frame),
                CopyField::Computed { value, type_name } => {
                    Variable { name: name.clone(), value: value.clone(), type_name: type_name.clone(), reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: child.evaluate_name(), thrown: None }
                }
                CopyField::Copy(inner) => copy_variable(name.clone(), inner, child, modules, table, frame),
                CopyField::Unavailable(why) => unavailable_row(name.clone(), why),
            }
        })
        .collect();
    for listed in copy_properties(copy, modules) {
        out.push(match &copy.held {
            Ok(held) => property_row(&listed, &listed.name, crate::eval::getter::This::Copy(held), source, modules, table, frame),
            Err(why) => unavailable_row(listed.name.clone(), &format!("the copy cannot be read back: {why}")),
        });
    }
    // Its type's statics, as a live struct's expansion offers them (`raw_children`): they
    // belong to the type, not to the copy, and are read as any static is.
    let statics = static_field_count(&copy.ty, modules);
    if statics > 0 {
        let reference = table.add(Node::Statics { source: source.clone(), frame: frame.cloned() });
        out.push(Variable { name: "Static members".into(), value: String::new(), type_name: String::new(), reference, named: Some(statics), indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None });
    }
    out
}

/// A static field of a type (or a base) by the name a row shows it under: a row of a struct
/// copy's `Static members` node, read again, as `member` reads a live value's.
pub(crate) fn static_named(ty: &ComPtr<ICorDebugType>, name: &str, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> Option<Result<ComPtr<ICorDebugValue>>> {
    for (t, _, module_idx, token) in hierarchy(ty, modules).ok()? {
        let module = modules.get(module_idx)?;
        for fd in module.metadata.enum_fields(token).ok()? {
            let Ok(f) = module.metadata.field_props(fd) else { continue };
            if f.attrs & fdStatic != 0 && f.attrs & fdLiteral == 0 && display_field_name(&f.name) == name {
                return Some(static_field_value(&t, fd, frame));
            }
        }
    }
    None
}

/// The `Static members` node of a struct copy: its type's statics.
pub fn copy_statics(copy: &StructCopy, source: &Source, modules: &Modules, table: &mut ValueTable, frame: Option<&ComPtr<ICorDebugFrame>>) -> Result<Vec<Variable>> {
    static_children(&copy.ty, source, frame, modules, table)
}

fn unavailable_row(name: String, why: &str) -> Variable {
    Variable { name, value: format!("<unavailable: {why}>"), type_name: String::new(), reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None }
}

pub struct ValueTable {
    generation: u32,
    nodes: Vec<Node>,
    /// Present a static whose read wants a type initializer as a lazy row instead of as
    /// its refusal. The session sets it per request from the func-eval setting: `onRequest`
    /// listing a tree, which is implicit.
    pub(crate) lazy_statics: bool,
    /// The types whose initializer this session has run (or tried), by name: their
    /// statics are read as they are, even where they read as the default.
    pub(crate) initialised: std::collections::HashSet<String>,
    /// Values the user asked for at this stop (a `repl` evaluation, an expanded lazy node)
    /// under `onRequest`: reading one's parts again -- expanding it -- is the same request,
    /// so it may run the calls the value took (section 8 question 10).
    authorised: Vec<Source>,
    /// Offer a value whose presentation or read needs a call in the program as a lazy row,
    /// naming the call (section 8 question 10, step 4): set by the session for an implicit
    /// read under `onRequest`, and under `always` for the last run of a request whose call
    /// budget is spent, so a row still waiting is offered by name rather than shown with the
    /// wall it stopped on.
    pub(crate) offer_calls: bool,
    /// The memory the values shown at this stop occupy (`memory.rs`), for checking a
    /// `writeMemory` against; forgotten when the program runs code for an evaluation.
    regions: Vec<crate::memory::Region>,
    /// Whether the program has run code for an evaluation since the stop began.
    program_ran: bool,
    process5: Option<ComPtr<ICorDebugProcess5>>,
    /// The source locations the values shown at this stop link to (`locations.rs`).
    locations: Vec<crate::locations::SourceLocation>,
}

impl ValueTable {
    pub fn new(generation: u32) -> Self {
        Self {
            generation,
            nodes: Vec::new(),
            lazy_statics: false,
            initialised: Default::default(),
            authorised: Vec::new(),
            offer_calls: false,
            regions: Vec::new(),
            program_ran: false,
            process5: None,
            locations: Vec::new(),
        }
    }

    /// A location a value links to, as a reference in this stop's generation.
    pub(crate) fn add_location(&mut self, location: crate::locations::SourceLocation) -> u32 {
        self.locations.push(location);
        ((self.generation & 0x7FF) << 20) | (self.locations.len() as u32 & 0xF_FFFF)
    }

    /// The location `reference` names, if it is one of this stop's.
    pub fn location(&self, reference: u32) -> Option<&crate::locations::SourceLocation> {
        if reference >> 20 != self.generation & 0x7FF || reference & 0xF_FFFF == 0 {
            return None;
        }
        self.locations.get((reference & 0xF_FFFF) as usize - 1)
    }

    pub(crate) fn note_region(&mut self, region: crate::memory::Region) {
        self.regions.push(region);
    }

    pub(crate) fn regions(&self) -> &[crate::memory::Region] {
        &self.regions
    }

    /// The program is about to run code (a func-eval): every address handed out so far may
    /// stop being what it was, so none of them can be written through any more.
    pub(crate) fn forget_memory(&mut self) {
        self.regions.clear();
        self.program_ran = true;
    }

    pub(crate) fn program_ran(&self) -> bool {
        self.program_ran
    }

    /// The process, for the runtime's type layouts, from any loaded module.
    pub(crate) fn process5(&mut self, modules: &Modules) -> Option<ComPtr<ICorDebugProcess5>> {
        if self.process5.is_none() {
            let (_, module) = modules.iter().next()?;
            let process = com_get!(module.raw, GetProcess => ICorDebugProcess).ok()?;
            self.process5 = process.cast::<ICorDebugProcess5>().ok();
        }
        self.process5.clone()
    }

    /// Remember that the user asked for this value.
    pub(crate) fn authorise(&mut self, source: Source) {
        if !self.authorised.contains(&source) {
            self.authorised.push(source);
        }
    }

    /// Whether `source` is a value the user asked for, or a part of one.
    pub(crate) fn authorised(&self, source: &Source) -> bool {
        let mut current = Some(source);
        while let Some(s) = current {
            if self.authorised.contains(s) {
                return true;
            }
            current = match s {
                Source::Member { parent, .. } | Source::Element { parent, .. } | Source::Proxy { parent } | Source::Walk { parent, .. } | Source::Exception { parent } => Some(parent),
                Source::Local { .. } | Source::Expression { .. } => None,
            };
        }
        false
    }

    /// After a func-eval every `ICorDebugFrame` taken before it is neutered (the process
    /// ran), so the frames the nodes carry for their static reads are replaced by the
    /// re-walked ones, by the frame index their path starts from.
    pub(crate) fn refresh_frames(&mut self, fresh: impl Fn(usize) -> Option<ComPtr<ICorDebugFrame>>) {
        for node in &mut self.nodes {
            match node {
                Node::Object { source, frame } | Node::Statics { source, frame } | Node::Raw { source, frame } => {
                    if let Some(f) = fresh(source.frame()) {
                        *frame = Some(f);
                    }
                }
                Node::Locals { .. } | Node::Array { .. } | Node::Lazy { .. } | Node::Registers { .. } => {}
            }
        }
    }

    /// Register a node and return its reference. References carry the stop's generation so
    /// one from an earlier stop cannot alias a node of this one.
    pub fn add(&mut self, node: Node) -> u32 {
        self.nodes.push(node);
        ((self.generation & 0x7FF) << 20) | (self.nodes.len() as u32 & 0xF_FFFF)
    }

    pub fn get(&self, reference: u32) -> Option<&Node> {
        if reference >> 20 != self.generation & 0x7FF {
            return None;
        }
        let idx = (reference & 0xF_FFFF) as usize;
        if idx == 0 {
            return None;
        }
        self.nodes.get(idx - 1)
    }
}

pub enum Expand {
    No,
    Object,
    Array,
}

pub struct Described {
    pub value: String,
    pub type_name: String,
    pub expand: Expand,
    pub named: Option<u32>,
    pub indexed: Option<u32>,
}

/// Follow references and unbox until a value that can be read.
pub(crate) struct Peeled {
    pub(crate) value: ComPtr<ICorDebugValue>,
    pub(crate) ty: ComPtr<ICorDebugType>,
    pub(crate) is_null: bool,
}

pub(crate) fn exact_type(v: &ComPtr<ICorDebugValue>) -> Result<ComPtr<ICorDebugType>> {
    let v2 = v.cast::<ICorDebugValue2>()?;
    Ok(com_get!(v2, GetExactType => ICorDebugType)?)
}

pub(crate) fn element_type(v: &ComPtr<ICorDebugValue>) -> Result<u32> {
    let mut et = 0u32;
    com_call!(v, GetType, &mut et)?;
    Ok(et)
}

/// A peeled value's element type, with a primitive recognised by its class where the
/// type was built by this engine rather than read off the runtime — see
/// `types::primitive_element_type` for the one way that happens.
pub(crate) fn effective_element_type(peeled: &Peeled, modules: &Modules) -> Result<u32> {
    let mut et = 0u32;
    com_call!(peeled.ty, GetType, &mut et)?;
    if et != ELEMENT_TYPE_VALUETYPE {
        return Ok(et);
    }
    let Ok(class) = com_get!(peeled.ty, GetClass => ICorDebugClass) else { return Ok(et) };
    let Ok((module, token)) = modules.for_class(&class) else { return Ok(et) };
    let Ok(full) = module.metadata.type_def_full_name(token) else { return Ok(et) };
    Ok(crate::types::primitive_element_type(&full).unwrap_or(et))
}

/// The element type a peeled value has *on the evaluation stack*: everything
/// `effective_element_type` says, and an enum as its underlying integer (III.1.1: an enum
/// has no stack type of its own), so `Color == NodeColor.Black` inside a getter compares
/// two int32s. Only the interpreter's `to_stack` asks this; the rendering must not, or
/// `enumUnary` reads `1` where the value column names it -- which it did, for one probe.
pub(crate) fn stack_element_type(peeled: &Peeled, modules: &Modules) -> Result<u32> {
    let et = effective_element_type(peeled, modules)?;
    if et != ELEMENT_TYPE_VALUETYPE {
        return Ok(et);
    }
    let Ok(class) = com_get!(peeled.ty, GetClass => ICorDebugClass) else { return Ok(et) };
    let Ok((module, token)) = modules.for_class(&class) else { return Ok(et) };
    Ok(enum_underlying(module, token).unwrap_or(et))
}

/// The element type an enum's values have on the stack, or `None` where the type is not an
/// enum (or its `value__` is not a primitive, which valid metadata does not do).
///
/// **Both sides of the enum have to agree on this, and for one release they did not.**
/// `stack_element_type` put a live enum on the stack as its underlying integer, while the
/// *zero* side built an enum as a one-field struct `{value__: 0}` -- so `default(E)`,
/// `initobj` on an enum local and a `Nullable<E>`'s default never compared equal to a value
/// the debuggee held. One function, asked from both.
pub(crate) fn enum_underlying(module: &Module, token: u32) -> Option<u32> {
    if !is_enum(module, token).unwrap_or(false) {
        return None;
    }
    enum_underlying_element_type(module, token)
}

/// The element type of an enum's `value__` field: what its values are on the stack.
fn enum_underlying_element_type(module: &Module, token: u32) -> Option<u32> {
    for fd in module.metadata.enum_fields(token).ok()? {
        let f = module.metadata.field_props(fd).ok()?;
        if f.attrs & fdStatic == 0 && f.attrs & fdLiteral == 0 {
            // II.23.2.4: FIELD (0x06), then the type.
            let et = u32::from(*f.signature.get(1)?);
            return crate::types::is_primitive(et).then_some(et);
        }
    }
    None
}

pub(crate) fn peel(original: &ComPtr<ICorDebugValue>) -> Result<Peeled> {
    let mut v = original.clone();
    loop {
        let et = element_type(&v)?;
        let is_ref = matches!(
            et,
            ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY | ELEMENT_TYPE_BYREF | ELEMENT_TYPE_PTR
        );
        if !is_ref {
            break;
        }
        let Ok(r) = v.cast::<ICorDebugReferenceValue>() else { break };
        if et == ELEMENT_TYPE_PTR {
            // A raw pointer is a value in its own right, not something to follow.
            break;
        }
        let mut is_null = 0i32;
        com_call!(r, IsNull, &mut is_null)?;
        if is_null != 0 {
            let ty = exact_type(&v).or_else(|_| exact_type(original))?;
            return Ok(Peeled { value: v, ty, is_null: true });
        }
        v = com_get!(r, Dereference => ICorDebugValue)?;
    }
    if let Ok(boxed) = v.cast::<ICorDebugBoxValue>() {
        let inner = com_get!(boxed, GetObject => ICorDebugObjectValue)?;
        v = inner.cast::<ICorDebugValue>()?;
    }
    let ty = exact_type(&v)?;
    Ok(Peeled { value: v, ty, is_null: false })
}

pub fn describe(original: &ComPtr<ICorDebugValue>, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> Result<Described> {
    describe_nested(original, modules, frame, &mut Vec::new())
}

/// `describe`, carrying the stack of types whose `[DebuggerDisplay]` is being rendered
/// further up so that a display naming a value of its own type terminates (`display.rs`).
pub(crate) fn describe_nested(
    original: &ComPtr<ICorDebugValue>,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    stack: &mut Vec<(usize, u32)>,
) -> Result<Described> {
    let peeled = peel(original)?;
    let tname = type_name(&peeled.ty, modules)?;
    if peeled.is_null {
        // A null of a type with static fields still has a `Static members` child.
        let statics = static_field_count(&peeled.ty, modules);
        return Ok(Described {
            value: "null".into(),
            type_name: tname,
            expand: if statics > 0 { Expand::Object } else { Expand::No },
            named: if statics > 0 { Some(1) } else { None },
            indexed: None,
        });
    }
    let et = effective_element_type(&peeled, modules)?;

    if is_primitive(et) {
        return Ok(Described { value: primitive_text(&peeled.value, et)?, type_name: tname, expand: Expand::No, named: None, indexed: None });
    }
    match et {
        ELEMENT_TYPE_STRING => {
            let s = peeled.value.cast::<ICorDebugStringValue>()?;
            Ok(Described { value: quote(&string_value(&s)?), type_name: tname, expand: Expand::No, named: None, indexed: None })
        }
        ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY => {
            let a = peeled.value.cast::<ICorDebugArrayValue>()?;
            let mut count = 0u32;
            com_call!(a, GetCount, &mut count)?;
            let mut rank = 0u32;
            com_call!(a, GetRank, &mut rank)?;
            let mut dims = vec![0u32; rank.max(1) as usize];
            com_call!(a, GetDimensions, rank, dims.as_mut_ptr())?;
            let element = type_name(&com_get!(peeled.ty, GetFirstTypeParameter => ICorDebugType)?, modules)?;
            let _ = frame;
            let dims_text: Vec<String> = dims.iter().map(|d| d.to_string()).collect();
            // `int[2][]` for a jagged array: the sizes go on the outermost rank, which C#
            // spells first, so they are inserted before the element type's own brackets.
            let text = match element.find('[') {
                Some(i) => format!("{{{}[{}]{}}}", &element[..i], dims_text.join(", "), &element[i..]),
                None => format!("{{{}[{}]}}", element, dims_text.join(", ")),
            };
            Ok(Described {
                value: text,
                type_name: tname,
                expand: if count > 0 { Expand::Array } else { Expand::No },
                named: None,
                indexed: if count > 0 { Some(count) } else { None },
            })
        }
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_VALUETYPE => {
            let class = com_get!(peeled.ty, GetClass => ICorDebugClass)?;
            let (module, token) = modules.for_class(&class)?;
            let full = module.metadata.type_def_full_name(token)?;
            let object = peeled.value.cast::<ICorDebugObjectValue>()?;

            if et == ELEMENT_TYPE_VALUETYPE {
                if let Some(text) = enum_text(&peeled.value, module, token)? {
                    return Ok(Described { value: text, type_name: tname, expand: Expand::No, named: None, indexed: None });
                }
                if full == "System.Decimal" {
                    return Ok(Described { value: decimal_text(&object, module, token)?, type_name: tname, expand: Expand::No, named: None, indexed: None });
                }
                if full == "System.Nullable`1" {
                    return nullable(&object, &peeled.ty, module, token, tname, modules);
                }
            }
            // A known collection reads as its elements, with the real fields kept under a
            // `Raw View` child (`collections.rs`). `Count = N` is the very display CoreLib
            // puts on all of these; the view can render it because it has the count from
            // the fields, where the attribute's own `{Count}` is a property and would need
            // the Phase 3 func-eval. Elements are indexed children and `Raw View` a named
            // one, which is exactly DAP's own split.
            //
            // The summary is the type's `[DebuggerDisplay]`, reproduced from the count only
            // where the attribute is one `collections::summary` knows the meaning of; any
            // other (a subclass's own) is rendered as it is for every other type.
            if let Some(view) = backing(&peeled, modules) {
                let attribute = display::lookup(&peeled.ty, modules).and_then(|(_, spec)| spec);
                let (value, tname) = match collections::summary(&full, attribute.as_ref().map(|s| s.display.as_str()), view.count) {
                    Some(text) => (text, tname),
                    None => displayed(&peeled, tname, modules, frame, stack),
                };
                return Ok(Described {
                    value,
                    type_name: tname,
                    expand: Expand::Object,
                    named: Some(1),
                    indexed: Some(view.count as u32),
                });
            }

            let count = object_child_count(&object, &peeled.ty, modules);
            let (value, tname) = displayed(&peeled, tname, modules, frame, stack);
            // A `[DebuggerTypeProxy]` this setting presents (step 4): what the expansion
            // lists depends on whether the proxy is made, which is not known until it is
            // asked for, so no count is promised.
            if crate::render::has_proxy(&peeled, modules) {
                return Ok(Described { value, type_name: tname, expand: Expand::Object, named: None, indexed: None });
            }
            // An object with nothing to expand is not expandable, and a paging hint of
            // zero on a reference of zero says nothing a client can use.
            Ok(Described {
                value,
                type_name: tname,
                expand: if count > 0 { Expand::Object } else { Expand::No },
                named: if count > 0 { Some(count) } else { None },
                indexed: None,
            })
        }
        // A function pointer is an address as a raw pointer is: the entry point it names.
        ELEMENT_TYPE_PTR | ELEMENT_TYPE_FNPTR => {
            let addr = match peeled.value.cast::<ICorDebugReferenceValue>() {
                Ok(r) => {
                    let mut addr = 0u64;
                    com_call!(r, GetValue, &mut addr)?;
                    addr
                }
                Err(_) => {
                    let bytes = read_generic(&peeled.value)?;
                    let mut wide = [0u8; 8];
                    let n = bytes.len().min(8);
                    wide[..n].copy_from_slice(&bytes[..n]);
                    u64::from_le_bytes(wide)
                }
            };
            Ok(Described { value: format!("0x{addr:016x}"), type_name: tname, expand: Expand::No, named: None, indexed: None })
        }
        _ => Ok(Described { value: format!("{{{tname}}}"), type_name: tname, expand: Expand::No, named: None, indexed: None }),
    }
}

/// How many rows an object's own expansion lists -- its fields and property rows
/// ([`instance_child_count`]) and a `Static members` row where its type has statics -- which
/// is its `namedVariables`.
fn object_child_count(object: &ComPtr<ICorDebugObjectValue>, ty: &ComPtr<ICorDebugType>, modules: &Modules) -> u32 {
    instance_child_count(Some(object), ty, modules, 0).unwrap_or(0) + u32::from(static_field_count(ty, modules) > 0)
}

/// The `namedVariables` of a throw's reference (the user's decision of 2026-10-31): the
/// exception object's expansion counted as [`describe`] counts any object's, without
/// rendering it -- a throw's row shows the throw, not the exception's `ToString()`, so nothing
/// is run for its presentation. `None` where `describe` promises no count (a collection view
/// or a `[DebuggerTypeProxy]`, whose expansion is not the object's own), or nothing is listed.
pub fn thrown_named_count(exception: &ComPtr<ICorDebugValue>, modules: &Modules) -> Option<u32> {
    let peeled = peel(exception).ok()?;
    if peeled.is_null || backing(&peeled, modules).is_some() || crate::render::has_proxy(&peeled, modules) {
        return None;
    }
    let object = peeled.value.cast::<ICorDebugObjectValue>().ok()?;
    let count = object_child_count(&object, &peeled.ty, modules);
    (count > 0).then_some(count)
}

/// The value text and type name for an object, `[DebuggerDisplay]` applied if the type
/// carries one and every fragment of it could be rendered (`display.rs`); `{Ns.Type}` and
/// the real type name otherwise.
fn displayed(
    peeled: &Peeled,
    tname: String,
    modules: &Modules,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    stack: &mut Vec<(usize, u32)>,
) -> (String, String) {
    let default = format!("{{{tname}}}");
    let Some((key, Some(spec))) = display::lookup(&peeled.ty, modules) else {
        // No `[DebuggerDisplay]`: a `ToString()` override, where step 4 runs code for a
        // presentation (`render.rs`), which an attribute would have taken precedence over.
        return match crate::render::to_string_text(&peeled.value, &peeled.ty, modules, frame) {
            Some(text) => (text, tname),
            None => (default, tname),
        };
    };
    if display::re_entered(key, stack) {
        return (default, tname);
    }
    stack.push(key);
    let rendered = display::render(&spec, &peeled.value, modules, frame, stack);
    stack.pop();
    match rendered {
        Some(text) => (text, spec.type_name.unwrap_or(tname)),
        None => (default, tname),
    }
}

/// Whether the value's type declares a property or method of this name: the difference
/// between "that needs func-eval" and "no such member".
/// The walk is over the value's *type* hierarchy, not `class_has_accessor`'s over the
/// metadata `extends` token, because a **generic** base class is a TypeSpec rather than a
/// TypeDef and that walk stops at one. Every collection in `corpus/Views` has a generic
/// base, and getting this wrong is not quiet: a `[DebuggerDisplay("Count = {Count}")]` on
/// a type whose `Count` is inherited reads as "no such member", which puts `<error: ...>`
/// in the value where the rule is to fall back to `{Ns.Type}` and wait for Phase 3.
pub fn has_accessor_named(v: &ComPtr<ICorDebugValue>, name: &str, modules: &Modules) -> bool {
    let Ok(peeled) = peel(v) else { return false };
    let getter = format!("get_{name}");
    let Ok(levels) = hierarchy(&peeled.ty, modules) else { return false };
    levels.into_iter().any(|(_, _, module_idx, token)| {
        modules
            .get(module_idx)
            .is_some_and(|m| m.metadata.has_method(token, name) || m.metadata.has_method(token, &getter))
    })
}

/// Describe and register: the `Variable` a DAP client sees. `source` is how `v` was
/// reached; an expandable value's node keeps it so children are fetched fresh.
///
/// This is where a value is rendered *for a client*, so it is the one place step 4 runs
/// code for a presentation (`render.rs`): a `ToString()` override, a `[DebuggerDisplay]`
/// member with a body. Interpreted first; where that needs a call, the call is recorded for
/// the request's replay to make (`always`, or a request) -- the listing is run again with it
/// answered -- or, where the table offers calls, the row is offered by name and its
/// expansion is the request.
pub fn variable(name: String, v: &ComPtr<ICorDebugValue>, source: Source, modules: &Modules, table: &mut ValueTable, frame: Option<&ComPtr<ICorDebugFrame>>) -> Variable {
    let evaluate_name = source.evaluate_name();
    let (described, noted, calls) = if funceval::mode() == crate::settings::FuncEvalMode::Never {
        (describe(v, modules, frame), Vec::new(), Vec::new())
    } else {
        funceval::watch_all(|| funceval::as_rendering(|| describe(v, modules, frame)))
    };
    // A presentation that needs a call (or a type initializer) the table may not make: the
    // row is offered, naming the call, and expanding it runs the read again as a request.
    let missing = noted.iter().any(|p| p.why == funceval::Why::Missing);
    if table.offer_calls && (!calls.is_empty() || missing) {
        let pending: Vec<funceval::Pending> = noted.into_iter().filter(|p| p.why == funceval::Why::Missing).collect();
        let text = if calls.is_empty() {
            let owners = funceval::missing_owner_names(&pending, modules);
            lazy_row_text(&owners)
        } else {
            lazy_call_text(&calls)
        };
        let type_name = described.as_ref().map(|d| d.type_name.clone()).unwrap_or_default();
        let reference = table.add(Node::Lazy { source, name: name.clone(), pending });
        return Variable { name, value: text, type_name, reference, named: None, indexed: None, may_be_uninitialised: false, lazy: true, memory_reference: None, value_location: None, evaluate_name, thrown: None };
    }
    match described {
        Ok(d) => {
            let reference = match d.expand {
                Expand::No => 0,
                Expand::Object => table.add(Node::Object { source, frame: frame.cloned() }),
                Expand::Array => table.add(Node::Array { source }),
            };
            let memory_reference = crate::memory::locate(v, modules, table);
            let value_location = match d.expand {
                Expand::Object => crate::locations::delegate_target(v, modules).map(|l| table.add_location(l)),
                _ => None,
            };
            Variable { name, value: d.value, type_name: d.type_name, reference, named: d.named, indexed: d.indexed, may_be_uninitialised: false, lazy: false, memory_reference, value_location, evaluate_name, thrown: None }
        }
        Err(e) => Variable { name, value: format!("<error: {e}>"), type_name: String::new(), reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None },
    }
}

/// Children of an object, array or statics node, given the node's freshly resolved
/// value (`resolved`, the session's job). `start`/`count` page an array.
pub fn children(node: &Node, resolved: &ComPtr<ICorDebugValue>, modules: &Modules, table: &mut ValueTable, start: usize, count: Option<usize>) -> Result<Vec<Variable>> {
    match node {
        Node::Locals { .. } | Node::Registers { .. } => Ok(Vec::new()),
        Node::Object { source, frame } => {
            let peeled = peel(resolved)?;
            // A collection is presented as its elements; its fields live under `Raw View`.
            if !peeled.is_null {
                if let Some(view) = backing(&peeled, modules) {
                    return collection_children(&view, source, modules, table, frame.as_ref(), start, count);
                }
            }
            // A proxy's own expansion is its public members (what Visual Studio shows).
            if matches!(source, Source::Proxy { .. }) && !peeled.is_null {
                let object = peeled.value.cast::<ICorDebugObjectValue>()?;
                return object_children(&object, &peeled.ty, source, modules, table, frame.as_ref(), 0, true);
            }
            // A `[DebuggerTypeProxy]` (step 4, `render.rs`): the view the type's author wrote,
            // made in the program; the collection views above stay the primary path.
            if let Some(spec) = crate::render::proxy_for(&peeled, modules) {
                return proxied_children(&spec, resolved, &peeled, source, modules, table, frame.as_ref());
            }
            raw_children(&peeled, source, modules, table, frame.as_ref())
        }
        Node::Raw { source, frame } => {
            let peeled = peel(resolved)?;
            raw_children(&peeled, source, modules, table, frame.as_ref())
        }
        Node::Array { source } => {
            let peeled = peel(resolved)?;
            if peeled.is_null {
                return Ok(Vec::new());
            }
            let array = peeled.value.cast::<ICorDebugArrayValue>()?;
            array_children(&array, source, modules, table, start, count)
        }
        Node::Statics { source, frame } => {
            let peeled = peel(resolved)?;
            static_children(&peeled.ty, source, frame.as_ref(), modules, table)
        }
        // The session answers these itself: expanding one runs program code.
        Node::Lazy { .. } => Ok(Vec::new()),
    }
}

/// An object's own children: its fields, plus `Static members` if its type has any. This
/// is the whole of an ordinary object's expansion and the whole of a collection's
/// `Raw View`, which is the point — a view hides these, it does not replace them.
fn raw_children(peeled: &Peeled, source: &Source, modules: &Modules, table: &mut ValueTable, frame: Option<&ComPtr<ICorDebugFrame>>) -> Result<Vec<Variable>> {
    let mut out = if peeled.is_null {
        Vec::new()
    } else {
        let object = peeled.value.cast::<ICorDebugObjectValue>()?;
        object_children(&object, &peeled.ty, source, modules, table, frame, 0, false)?
    };
    let statics = static_field_count(&peeled.ty, modules);
    if statics > 0 {
        let reference = table.add(Node::Statics { source: source.clone(), frame: frame.cloned() });
        out.push(Variable { name: "Static members".into(), value: String::new(), type_name: String::new(), reference, named: Some(statics), indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None });
    }
    Ok(out)
}

/// An object presented through its `[DebuggerTypeProxy]`. Made: the proxy's public members,
/// read along `Source::Proxy` paths, then `Raw View` -- the object's own members, one
/// expansion away, as for a collection view. Not made: the raw members as before, and one
/// more row, `Proxy View`, which is either the offer (a lazy row naming the constructor;
/// expanding it makes the proxy) or why it was not made (its constructor threw, or the call
/// failed). Under `always` the first round records the construction and lists the raw
/// members with the row waiting; the session makes the call and the listing runs again.
fn proxied_children(
    spec: &crate::render::ProxySpec,
    resolved: &ComPtr<ICorDebugValue>,
    peeled: &Peeled,
    source: &Source,
    modules: &Modules,
    table: &mut ValueTable,
    frame: Option<&ComPtr<ICorDebugFrame>>,
) -> Result<Vec<Variable>> {
    use crate::render::{Proxy, PROXY_ROW};
    let proxy_source = Source::Proxy { parent: Box::new(source.clone()) };
    let made = crate::render::make_proxy(spec, resolved);
    let row = |value: String, reference: u32, lazy: bool| Variable { name: PROXY_ROW.into(), value, type_name: String::new(), reference, named: None, indexed: None, may_be_uninitialised: false, lazy, memory_reference: None, value_location: None, evaluate_name: None, thrown: None };
    let mut out;
    match made {
        Proxy::Made(proxy) => {
            let proxied = peel(&proxy)?;
            let object = proxied.value.cast::<ICorDebugObjectValue>()?;
            out = object_children(&object, &proxied.ty, &proxy_source, modules, table, frame, 0, true)?;
            let raw = instance_child_count(peeled.value.cast::<ICorDebugObjectValue>().ok().as_ref(), &peeled.ty, modules, 0).unwrap_or(0) + u32::from(static_field_count(&peeled.ty, modules) > 0);
            let reference = table.add(Node::Raw { source: source.clone(), frame: frame.cloned() });
            out.push(Variable { name: "Raw View".into(), value: String::new(), type_name: String::new(), reference, named: Some(raw.max(1)), indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None });
            return Ok(out);
        }
        Proxy::Closed => return raw_children(peeled, source, modules, table, frame),
        Proxy::Wanted(_) | Proxy::Failed(_) => out = raw_children(peeled, source, modules, table, frame)?,
    }
    match made {
        Proxy::Wanted(name) if table.offer_calls => {
            let reference = table.add(Node::Lazy { source: proxy_source, name: PROXY_ROW.into(), pending: Vec::new() });
            out.push(row(lazy_call_text(&[name]), reference, true));
        }
        // Recorded: made between this run and the next, which lists the proxy.
        Proxy::Wanted(name) => out.push(row(format!("<not evaluated: this needs a call to '{name}' run in the program>"), 0, false)),
        Proxy::Failed(why) => out.push(row(format!("<unavailable: {why}>"), 0, false)),
        Proxy::Made(_) | Proxy::Closed => {}
    }
    Ok(out)
}

/// A collection view resolved against a value: the layout, the object its elements are
/// actually read out of, and how many there are.
///
/// `hops` is the chain of fields walked to reach that object, empty for everything except
/// a `Delegated` layout — an `ObservableCollection<int>` presents the `List<int>` inside
/// its `items` field. Children rebuild their paths through the same chain, so a child of a
/// view is reached by the route the value was actually reached by and a re-read after a
/// `setVariable` still resolves (the invariant `Source` exists for).
pub(crate) struct Backing {
    pub(crate) layout: Layout,
    pub(crate) object: ComPtr<ICorDebugObjectValue>,
    ty: ComPtr<ICorDebugType>,
    class: ComPtr<ICorDebugClass>,
    module_idx: usize,
    token: u32,
    hops: Vec<&'static str>,
    pub(crate) count: usize,
    /// The elements are `KeyValuePair<K,V>`s presented as a dictionary's are, named by key
    /// (`Layout::Pairs`: a `SortedDictionary`'s tree).
    pub(crate) pairs: bool,
    /// Only one half of each pair is presented, as `[0]`, `[1]`, …: the value read through a
    /// dictionary's `KeyCollection` or `ValueCollection` (`Layout::Projected`).
    pub(crate) project: Option<collections::Part>,
}

impl Backing {
    /// The path to the object the elements come out of.
    fn source(&self, of_value: &Source) -> Source {
        self.hops.iter().fold(of_value.clone(), |acc, f| Source::Member { parent: Box::new(acc), name: (*f).to_string() })
    }

    /// Whether a child is named by its key: a dictionary's, not one half of it.
    pub(crate) fn keyed(&self) -> bool {
        (self.pairs || self.layout.is_keyed()) && self.project.is_none()
    }
}

/// The collection view for a value, or `None` — which is not a failure but the fallback to
/// the raw expansion, for an unknown type and equally for a known one whose fields are not
/// where this expects them (`collections.rs`, "Why this is a table and not a mechanism").
fn backing(peeled: &Peeled, modules: &Modules) -> Option<Backing> {
    let mut object = peeled.value.cast::<ICorDebugObjectValue>().ok()?;
    let mut ty = peeled.ty.clone();
    let mut hops: Vec<&'static str> = Vec::new();
    let mut pairs = false;
    let mut project = None;
    // `Collection<T>` wraps a `List<T>`, and the deepest chain is a `SortedDictionary`'s
    // `KeyCollection` -> the dictionary -> its tree; the cap is so that a future entry
    // pointing at itself cannot spin here.
    for _ in 0..3 {
        let (layout, class, module_idx, token) = layout_of(&ty, modules)?;
        let module = modules.get(module_idx)?;
        // Every field the layout reads is where it expects, or there is no view.
        if collections::refusal(layout, |f| declares_field(module, token, f)).is_some() {
            return None;
        }
        // A projection is only ever of a dictionary's pairs, read as the dictionary's view
        // reads them; anything else under `_dictionary` is not what this expects.
        if project.is_some() && hops.len() == 1 && !matches!(layout, Layout::Entries { key: Some(_), .. } | Layout::Pairs { .. }) {
            return None;
        }
        if let Layout::Projected { field, part } = layout {
            if !hops.is_empty() {
                return None;
            }
            let inner = peel(&field_of(&object, &class, module, token, field).ok()?).ok()?;
            if inner.is_null {
                return None;
            }
            object = inner.value.cast::<ICorDebugObjectValue>().ok()?;
            ty = inner.ty.clone();
            hops.push(field);
            project = Some(part);
            continue;
        }
        if let Layout::Delegated { field } | Layout::Pairs { field } = layout {
            let inner = peel(&field_of(&object, &class, module, token, field).ok()?).ok()?;
            if inner.is_null {
                return None;
            }
            object = inner.value.cast::<ICorDebugObjectValue>().ok()?;
            ty = inner.ty.clone();
            hops.push(field);
            pairs |= matches!(layout, Layout::Pairs { .. });
            continue;
        }
        let count = if layout.is_walked() || matches!(layout, Layout::Window { .. } | Layout::Whole { .. }) {
            crate::walked::count(&object, layout, modules)?
        } else {
            element_count(&object, &class, module, token, layout)?
        };
        return Some(Backing { layout, object, ty, class, module_idx, token, hops, count, pairs, project });
    }
    None
}

/// Whether the type at `token` declares an instance field of this name.
fn declares_field(module: &Module, token: u32, name: &str) -> bool {
    module.metadata.enum_fields(token).is_ok_and(|fields| {
        fields.into_iter().any(|fd| module.metadata.field_props(fd).is_ok_and(|f| f.name == name && f.attrs & fdStatic == 0))
    })
}

/// The first layout in the type's own hierarchy, with the level that declares its fields.
/// The walk is what makes `ObservableCollection<T>` find `Collection<T>`'s. A type on the
/// way up that `collections::refuses_derived` names stops it: no view.
fn layout_of(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Option<(Layout, ComPtr<ICorDebugClass>, usize, u32)> {
    for (_, class, module_idx, token) in hierarchy(ty, modules).ok()? {
        let module = modules.get(module_idx)?;
        let full = module.metadata.type_def_full_name(token).ok()?;
        if collections::refuses_derived(&full) {
            return None;
        }
        if let Some(layout) = collections::layout_for(&full) {
            return Some((layout, class, module_idx, token));
        }
    }
    None
}

/// A field of an object read at the level that declares it. `field_by_name` asks the
/// object's own class, which is right for its own fields and wrong for a base's — and a
/// `Delegated` layout is always reading a base's.
fn field_of(object: &ComPtr<ICorDebugObjectValue>, class: &ComPtr<ICorDebugClass>, module: &Module, token: u32, name: &str) -> Result<ComPtr<ICorDebugValue>> {
    for fd in module.metadata.enum_fields(token)? {
        if module.metadata.field_props(fd)?.name == name {
            return Ok(com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), fd)?);
        }
    }
    msg(format!("no field {name}"))
}

/// An integer field, or `None` when it is missing or is not something an integer can be
/// read out of — either way, no view.
fn int_field(object: &ComPtr<ICorDebugObjectValue>, class: &ComPtr<ICorDebugClass>, module: &Module, token: u32, name: &str) -> Option<i64> {
    let value = field_of(object, class, module, token, name).ok()?;
    Some(le_i64(&read_generic(&value).ok()?))
}

/// How many elements the collection has, cheaply enough for a summary line.
fn element_count(object: &ComPtr<ICorDebugObjectValue>, class: &ComPtr<ICorDebugClass>, module: &Module, token: u32, layout: Layout) -> Option<usize> {
    match layout {
        Layout::Prefix { count, .. } | Layout::Reversed { count, .. } | Layout::Ring { count, .. } | Layout::Parallel { count, .. } => {
            let n = int_field(object, class, module, token, count)?;
            (n >= 0).then_some(n as usize)
        }
        Layout::Entries { used, free, .. } => collections::live_count(
            int_field(object, class, module, token, used)?,
            int_field(object, class, module, token, free)?,
        ),
        // Resolved before this is reached; a chain that never bottoms out has no view.
        Layout::Delegated { .. } | Layout::Pairs { .. } => None,
        // Counted by `walked::count`.
        _ => None,
    }
}

/// The children of a collection view: the elements of the requested window, then the
/// `Raw View` node that keeps the real fields reachable.
fn collection_children(
    view: &Backing,
    source: &Source,
    modules: &Modules,
    table: &mut ValueTable,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    start: usize,
    count: Option<usize>,
) -> Result<Vec<Variable>> {
    let end = count.map_or(view.count, |c| (start + c).min(view.count)).min(view.count);
    let backing_source = view.source(source);
    let Some(module) = modules.get(view.module_idx) else { return Ok(Vec::new()) };
    let mut out = match view.layout {
        Layout::Entries { .. } => entry_children(view, &backing_source, module, modules, table, frame, start, end)?,
        Layout::Parallel { .. } => parallel_children(view, &backing_source, module, modules, table, frame, start, end)?,
        Layout::Prefix { .. } | Layout::Reversed { .. } | Layout::Ring { .. } => sequence_children(view, &backing_source, module, modules, table, frame, start, end)?,
        _ => walked_children(view, &backing_source, modules, table, frame, start, end),
    };
    // The raw expansion, still reachable. Its own path is the value's, because a view and
    // its `Raw View` are one object presented two ways.
    let raw = instance_child_count(Some(&view.object), &view.ty, modules, 0).unwrap_or(0);
    let reference = table.add(Node::Raw { source: source.clone(), frame: frame.cloned() });
    out.push(Variable {
        name: "Raw View".into(),
        value: String::new(),
        type_name: String::new(),
        reference,
        named: Some(raw.max(1)),
        indexed: None,
        may_be_uninitialised: false,
        lazy: false,
        memory_reference: None,
        value_location: None, evaluate_name: None,
        thrown: None,
    });
    Ok(out)
}

/// The children of a walked view and of the two windowed array ones (`walked.rs`): the
/// elements of the window, each listed under the path it was actually reached along, and
/// a position the walk could not reach said in that element's place.
fn walked_children(
    view: &Backing,
    backing_source: &Source,
    modules: &Modules,
    table: &mut ValueTable,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    start: usize,
    end: usize,
) -> Vec<Variable> {
    let keyed = view.keyed();
    crate::walked::elements(view, modules, start, end)
        .into_iter()
        .enumerate()
        .map(|(k, found)| {
            let i = start + k;
            match found {
                Ok(e) => {
                    let name = element_name(i, if keyed { e.key.as_ref() } else { None }, modules, frame);
                    variable(name, &e.value, path_source(backing_source, &e.path), modules, table, frame)
                }
                Err(why) => unreadable(format!("[{i}]"), &why),
            }
        })
        .collect()
}

/// A walked view's child name: `["a"]` by its key where the key renders as a scalar, `[i]`
/// otherwise -- the rule `entry_slots` applies, for the reason it gives.
fn element_name(i: usize, key: Option<&ComPtr<ICorDebugValue>>, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> String {
    key.and_then(|k| describe(k, modules, frame).ok())
        .filter(|d| matches!(d.expand, Expand::No))
        .map(|d| collections::entry_name(&d.value))
        .unwrap_or_else(|| format!("[{i}]"))
}

/// A walk's path to an element, as a `Source` from the object the elements are read out of.
fn path_source(base: &Source, path: &[collections::Step]) -> Source {
    use collections::Step;
    path.iter().fold(base.clone(), |acc, step| match step {
        Step::Field(f) => Source::Member { parent: Box::new(acc), name: (*f).to_string() },
        Step::Index(i) => Source::Element { parent: Box::new(acc), indices: vec![*i] },
        Step::Walk(_, 0) => acc,
        Step::Walk(f, n) => Source::Walk { parent: Box::new(acc), field: (*f).to_string(), steps: *n },
    })
}

/// The path to a walked view's child by name: `[i]` found by position, a keyed child by
/// matching the names the expansion gives, so a write follows a route a read produced.
fn walked_child_source(view: &Backing, backing_source: &Source, name: &str, modules: &Modules) -> Option<Source> {
    let keyed = view.keyed();
    if !keyed {
        let i = name.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')).and_then(|s| s.trim().parse::<usize>().ok())?;
        let found = crate::walked::elements(view, modules, i, i + 1).into_iter().next()?.ok()?;
        return Some(path_source(backing_source, &found.path));
    }
    crate::walked::elements(view, modules, 0, view.count)
        .into_iter()
        .enumerate()
        .find_map(|(i, found)| found.ok().filter(|e| element_name(i, e.key.as_ref(), modules, None) == name))
        .map(|e| path_source(backing_source, &e.path))
}

/// Elements held directly in a backing array: `List<T>`, `Stack<T>`, `Queue<T>`. The three
/// differ only in which slot holds element `i`, which is `collections.rs`'s arithmetic.
fn sequence_children(
    view: &Backing,
    backing_source: &Source,
    module: &Module,
    modules: &Modules,
    table: &mut ValueTable,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    start: usize,
    end: usize,
) -> Result<Vec<Variable>> {
    let (array, head) = match view.layout {
        Layout::Prefix { array, .. } | Layout::Reversed { array, .. } => (array, 0usize),
        Layout::Ring { array, head, .. } => (
            array,
            int_field(&view.object, &view.class, module, view.token, head).filter(|h| *h >= 0).unwrap_or(0) as usize,
        ),
        _ => return Ok(Vec::new()),
    };
    let value = field_of(&view.object, &view.class, module, view.token, array)?;
    let peeled = peel(&value)?;
    if peeled.is_null {
        return Ok(Vec::new());
    }
    let raw = peeled.value.cast::<ICorDebugArrayValue>()?;
    let mut capacity = 0u32;
    com_call!(raw, GetCount, &mut capacity)?;
    let array_source = Source::Member { parent: Box::new(backing_source.clone()), name: array.to_string() };
    let mut out = Vec::new();
    for i in start..end {
        let slot = match view.layout {
            Layout::Reversed { .. } => collections::reversed_index(view.count, i),
            Layout::Ring { .. } => collections::ring_index(head, capacity as usize, i),
            _ => Some(i),
        };
        // A slot outside the array is a layout this does not understand after all: say so
        // in that element's place rather than dropping it and reporting a short collection.
        let Some(slot) = slot.filter(|s| *s < capacity as usize) else {
            out.push(unreadable(format!("[{i}]"), "element is outside the backing array"));
            continue;
        };
        let name = format!("[{i}]");
        let child = Source::Element { parent: Box::new(array_source.clone()), indices: vec![slot as u32] };
        match com_get!(raw, GetElementAtPosition => ICorDebugValue, slot as u32) {
            Ok(v) => out.push(variable(name, &v, child, modules, table, frame)),
            Err(e) => out.push(unreadable(name, &format!("{e}"))),
        }
    }
    Ok(out)
}

/// Elements held in an entry array with holes in it: `HashSet<T>` and `Dictionary<K,V>`.
/// A dictionary's child is *named* by its key and valued by its value, which is what
/// `DebugViewDictionaryItem<K,V>` asks for and what VS shows.
fn entry_children(
    view: &Backing,
    backing_source: &Source,
    module: &Module,
    modules: &Modules,
    table: &mut ValueTable,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    start: usize,
    end: usize,
) -> Result<Vec<Variable>> {
    let Layout::Entries { entries, value, key, .. } = view.layout else {
        return Ok(Vec::new());
    };
    // A `KeyCollection` or `ValueCollection` reads one half of each entry, named by position.
    let value = match (view.project, key) {
        (Some(collections::Part::Keys), Some(key)) => key,
        (Some(collections::Part::Keys), None) => return Ok(Vec::new()),
        _ => value,
    };
    let array_value = field_of(&view.object, &view.class, module, view.token, entries)?;
    let peeled = peel(&array_value)?;
    if peeled.is_null {
        return Ok(Vec::new());
    }
    let raw = peeled.value.cast::<ICorDebugArrayValue>()?;
    let array_source = Source::Member { parent: Box::new(backing_source.clone()), name: entries.to_string() };
    let mut out = Vec::new();
    for (i, (slot, name)) in entry_slots(view, module, modules, frame, Some(end))?.into_iter().enumerate().skip(start).take(end.saturating_sub(start)) {
        let name = if view.project.is_some() { format!("[{i}]") } else { name };
        let entry = com_get!(raw, GetElementAtPosition => ICorDebugValue, slot as u32)?;
        let peeled_entry = peel(&entry)?;
        let class = com_get!(peeled_entry.ty, GetClass => ICorDebugClass)?;
        let (entry_module, entry_token) = modules.for_class(&class)?;
        let object = peeled_entry.value.cast::<ICorDebugObjectValue>()?;
        let entry_source = Source::Element { parent: Box::new(array_source.clone()), indices: vec![slot as u32] };
        let child = Source::Member { parent: Box::new(entry_source), name: value.to_string() };
        match field_of(&object, &class, entry_module, entry_token, value) {
            Ok(v) => out.push(variable(name, &v, child, modules, table, frame)),
            Err(e) => out.push(unreadable(name, &format!("{e}"))),
        }
    }
    Ok(out)
}

/// The live entries of an `Entries` layout in view order: which backing slot each is in,
/// and the name its child is listed under — `[i]` for a set, `["a"]` for a dictionary,
/// whose children are named by their keys.
///
/// Shared by the expansion and by the path lookup a `setVariable` goes through, so a set
/// can only ever follow a route a read actually produced. Only the used prefix is walked,
/// and only here: a summary line gets its count from `_count - _freeCount` and never pays
/// for this.
/// `limit` stops the walk once that many live entries have been found, which is what an
/// expansion wants: serving a fifty-element window out of a thousand-entry dictionary
/// should not read a thousand entries. A lookup by name passes `None`, because the entry it
/// is after may be the last one.
fn entry_slots(view: &Backing, module: &Module, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>, limit: Option<usize>) -> Result<Vec<(usize, String)>> {
    let Layout::Entries { entries, used, next, key, .. } = view.layout else {
        return Ok(Vec::new());
    };
    let used = int_field(&view.object, &view.class, module, view.token, used).filter(|u| *u >= 0).unwrap_or(0) as usize;
    let array_value = field_of(&view.object, &view.class, module, view.token, entries)?;
    let peeled = peel(&array_value)?;
    if peeled.is_null || used == 0 {
        return Ok(Vec::new());
    }
    let raw = peeled.value.cast::<ICorDebugArrayValue>()?;
    let mut capacity = 0u32;
    com_call!(raw, GetCount, &mut capacity)?;
    let used = used.min(capacity as usize);

    let mut nexts = Vec::with_capacity(used);
    let mut keys = Vec::with_capacity(used);
    let mut found = 0usize;
    for slot in 0..used {
        if limit.is_some_and(|l| found >= l) {
            break;
        }
        let entry = com_get!(raw, GetElementAtPosition => ICorDebugValue, slot as u32)?;
        let peeled_entry = peel(&entry)?;
        let class = com_get!(peeled_entry.ty, GetClass => ICorDebugClass)?;
        let (entry_module, entry_token) = modules.for_class(&class)?;
        let object = peeled_entry.value.cast::<ICorDebugObjectValue>()?;
        // A `next` that cannot be read is treated as a live entry: showing a stale element
        // is recoverable, dropping a real one silently is not.
        let link = int_field(&object, &class, entry_module, entry_token, next).unwrap_or(-1) as i32;
        if collections::is_live(link) {
            found += 1;
        }
        nexts.push(link);
        // Named by the key only when the key renders as a scalar -- a primitive, a string,
        // an enum. An object key renders as `{Ns.Type}`, which is the same text for every
        // entry, and DAP addresses a child by name: five children called
        // `[{Ns.MyInt}]` make `setVariable` on the third of them write the first. Falling
        // back to `[i]` there keeps every name unique, and the keys are still exact under
        // `Raw View`. The rule is by key *type*, so a collection does not change how it
        // names its children as its contents change.
        keys.push(match key {
            None => None,
            Some(key) => field_of(&object, &class, entry_module, entry_token, key)
                .ok()
                .and_then(|k| describe(&k, modules, frame).ok())
                .filter(|d| matches!(d.expand, Expand::No))
                .map(|d| d.value),
        });
    }

    Ok(collections::live_entries(&nexts)
        .into_iter()
        .enumerate()
        .map(|(i, slot)| {
            let name = match keys.get(slot).and_then(|k| k.as_deref()) {
                Some(rendered) => collections::entry_name(rendered),
                None => format!("[{i}]"),
            };
            (slot, name)
        })
        .collect())
}

/// The names of a `Parallel` layout's children in view order, `["a"]` by the key when it
/// renders as a scalar and `[i]` otherwise — the same rule, for the same reason, as
/// `entry_slots`. The slot is always `i`, the two arrays being in step, so only the names
/// need computing.
///
/// Only the first `count` keys are read: past `_size` both arrays hold stale slots, a
/// removal having shifted the pairs down and cleared only the reference-typed side, so
/// `values` keeps the shifted-out value there (`collections::parallel_index`). `limit`
/// stops the read once that many names are known, which is what an expansion window wants.
fn parallel_names(view: &Backing, module: &Module, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>, limit: Option<usize>) -> Result<Vec<String>> {
    let Layout::Parallel { keys, .. } = view.layout else {
        return Ok(Vec::new());
    };
    let peeled = peel(&field_of(&view.object, &view.class, module, view.token, keys)?)?;
    if peeled.is_null {
        return Ok(Vec::new());
    }
    let raw = peeled.value.cast::<ICorDebugArrayValue>()?;
    let mut capacity = 0u32;
    com_call!(raw, GetCount, &mut capacity)?;
    let n = view.count.min(capacity as usize).min(limit.unwrap_or(usize::MAX));
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let rendered = com_get!(raw, GetElementAtPosition => ICorDebugValue, i as u32)
            .ok()
            .and_then(|k| describe(&k, modules, frame).ok())
            .filter(|d| matches!(d.expand, Expand::No))
            .map(|d| d.value);
        out.push(match rendered {
            Some(key) => collections::entry_name(&key),
            None => format!("[{i}]"),
        });
    }
    Ok(out)
}

/// Elements held as two arrays in step: `SortedList<K,V>`. Named by key and valued by
/// value, as a dictionary's are, the value read out of `values` at the index the key was
/// read out of `keys`.
fn parallel_children(
    view: &Backing,
    backing_source: &Source,
    module: &Module,
    modules: &Modules,
    table: &mut ValueTable,
    frame: Option<&ComPtr<ICorDebugFrame>>,
    start: usize,
    end: usize,
) -> Result<Vec<Variable>> {
    let Layout::Parallel { values, .. } = view.layout else {
        return Ok(Vec::new());
    };
    let names = parallel_names(view, module, modules, frame, Some(end))?;
    let peeled = peel(&field_of(&view.object, &view.class, module, view.token, values)?)?;
    if peeled.is_null {
        return Ok(Vec::new());
    }
    let raw = peeled.value.cast::<ICorDebugArrayValue>()?;
    let mut capacity = 0u32;
    com_call!(raw, GetCount, &mut capacity)?;
    let array_source = Source::Member { parent: Box::new(backing_source.clone()), name: values.to_string() };
    let mut out = Vec::new();
    for i in start..end {
        let name = names.get(i).cloned().unwrap_or_else(|| format!("[{i}]"));
        // The two arrays are the same length by construction; a `values` shorter than the
        // count is a layout this does not understand after all, said in the element's place.
        let Some(slot) = collections::parallel_index(view.count, i).filter(|s| *s < capacity as usize) else {
            out.push(unreadable(name, "element is outside the backing array"));
            continue;
        };
        let child = Source::Element { parent: Box::new(array_source.clone()), indices: vec![slot as u32] };
        match com_get!(raw, GetElementAtPosition => ICorDebugValue, slot as u32) {
            Ok(v) => out.push(variable(name, &v, child, modules, table, frame)),
            Err(e) => out.push(unreadable(name, &format!("{e}"))),
        }
    }
    Ok(out)
}

/// The path to a named child of a collection view, or `None` when the value has no view
/// and its children really are its fields.
///
/// A view's child is not a member of the value: element `[2]` is a slot of a backing array
/// — not even slot 2, once a queue has wrapped or a stack is read from its top — and a
/// dictionary's `["a"]` is the `value` field of an entry. So a `setVariable` has to follow
/// the route the read came back on. Asking the collection for a field named `[2]` would
/// either fail or, worse, succeed against the wrong thing.
pub fn view_child_source(source: &Source, resolved: &ComPtr<ICorDebugValue>, name: &str, modules: &Modules) -> Result<Option<Source>> {
    let peeled = peel(resolved)?;
    if peeled.is_null {
        return Ok(None);
    }
    let Some(view) = backing(&peeled, modules) else { return Ok(None) };
    // `Raw View` resolves to the value itself; it is the same object without the view.
    if name == "Raw View" {
        return Ok(Some(source.clone()));
    }
    let Some(module) = modules.get(view.module_idx) else { return Ok(None) };
    let backing_source = view.source(source);
    // A key is where its entry was filed: written in place it would sit in the wrong hash
    // bucket, or out of order in the tree, and the program could no longer find it. The
    // program cannot write one through a `KeyCollection` either (`IsReadOnly`).
    if view.project == Some(collections::Part::Keys) {
        return msg(format!("'{name}' is a dictionary's key, which cannot be set: the entry would stay where its old key put it"));
    }
    // The same for an element of the two immutable sets, which is its own key.
    if module.metadata.type_def_full_name(view.token).is_ok_and(|full| collections::elements_are_keys(&full)) {
        return msg(format!("'{name}' is an element of a set, which is filed by its value and cannot be set in place"));
    }
    match view.layout {
        Layout::Entries { entries, value, .. } if view.project.is_some() => {
            let Some(i) = name.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')).and_then(|s| s.trim().parse::<usize>().ok()) else {
                return Ok(None);
            };
            let Some((slot, _)) = entry_slots(&view, module, modules, None, Some(i + 1))?.into_iter().nth(i) else {
                return Ok(None);
            };
            let array = Source::Member { parent: Box::new(backing_source), name: entries.to_string() };
            Ok(Some(Source::Member {
                parent: Box::new(Source::Element { parent: Box::new(array), indices: vec![slot as u32] }),
                name: value.to_string(),
            }))
        }
        Layout::Entries { entries, value, .. } => {
            let Some((slot, _)) = entry_slots(&view, module, modules, None, None)?.into_iter().find(|(_, n)| n == name) else {
                return Ok(None);
            };
            let array = Source::Member { parent: Box::new(backing_source), name: entries.to_string() };
            Ok(Some(Source::Member {
                parent: Box::new(Source::Element { parent: Box::new(array), indices: vec![slot as u32] }),
                name: value.to_string(),
            }))
        }
        Layout::Prefix { array, .. } | Layout::Reversed { array, .. } | Layout::Ring { array, .. } => {
            let Some(i) = name.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')).and_then(|s| s.trim().parse::<usize>().ok()) else {
                return Ok(None);
            };
            if i >= view.count {
                return Ok(None);
            }
            let value = field_of(&view.object, &view.class, module, view.token, array)?;
            let peeled_array = peel(&value)?;
            if peeled_array.is_null {
                return Ok(None);
            }
            let mut capacity = 0u32;
            com_call!(peeled_array.value.cast::<ICorDebugArrayValue>()?, GetCount, &mut capacity)?;
            let slot = match view.layout {
                Layout::Reversed { .. } => collections::reversed_index(view.count, i),
                Layout::Ring { head, .. } => collections::ring_index(
                    int_field(&view.object, &view.class, module, view.token, head).filter(|h| *h >= 0).unwrap_or(0) as usize,
                    capacity as usize,
                    i,
                ),
                _ => Some(i),
            };
            let Some(slot) = slot.filter(|s| *s < capacity as usize) else { return Ok(None) };
            let array = Source::Member { parent: Box::new(backing_source), name: array.to_string() };
            Ok(Some(Source::Element { parent: Box::new(array), indices: vec![slot as u32] }))
        }
        Layout::Parallel { values, .. } => {
            // The child's index is the key's index in `keys`, and the value lives at the
            // same index in `values`; the name is matched, not parsed, since it is a key.
            let Some(i) = parallel_names(&view, module, modules, None, None)?.into_iter().position(|n| n == name) else {
                return Ok(None);
            };
            let array = Source::Member { parent: Box::new(backing_source), name: values.to_string() };
            Ok(Some(Source::Element { parent: Box::new(array), indices: vec![i as u32] }))
        }
        Layout::Delegated { .. } | Layout::Pairs { .. } => Ok(None),
        _ => Ok(walked_child_source(&view, &backing_source, name, modules)),
    }
}

/// A child that exists but could not be read. It is listed rather than dropped so that the
/// count a client was given still matches what it gets back.
fn unreadable(name: String, why: &str) -> Variable {
    Variable { name, value: format!("<unavailable: {why}>"), type_name: String::new(), reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None }
}

/// How many static, non-constant fields the type (bases included) declares.
fn static_field_count(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> u32 {
    let Ok(chain) = hierarchy(ty, modules) else { return 0 };
    let mut n = 0;
    for (t, _, module_idx, token) in chain {
        let module = modules.get(module_idx).unwrap();
        let Ok(fields) = module.metadata.enum_fields(token) else { continue };
        let mut shown: Vec<String> = Vec::new();
        for fd in fields {
            if let Ok(f) = module.metadata.field_props(fd) {
                if f.attrs & fdStatic != 0
                    && f.attrs & fdLiteral == 0
                    && browsable::for_field(module, token, fd, &display_field_name(&f.name), &f.name) != Some(Browsable::Never)
                {
                    shown.push(display_field_name(&f.name));
                    n += 1;
                }
            }
        }
        n += crate::eval::getter::listed_on(module, module_idx, token, &t, &shown, true).len() as u32;
    }
    n
}

pub(crate) fn static_field_value(ty: &ComPtr<ICorDebugType>, fd: u32, frame: Option<&ComPtr<ICorDebugFrame>>) -> Result<ComPtr<ICorDebugValue>> {
    let frame_ptr = frame.map_or(std::ptr::null_mut(), |f| f.as_raw());
    let read = com_get!(ty, GetStaticFieldValue => ICorDebugValue, fd, frame_ptr);
    note_static_read(|| funceval::Owner::Type(ty.clone()), &read);
    read.map_err(static_read_error)
}

/// Tell an open func-eval watch what a static read found (`funceval.rs`): a failure a type
/// initializer could answer, or a default it could change. Only the HRESULT is looked at
/// here; whether the type declares a `.cctor` is the session's question, asked once per
/// type rather than once per read.
fn note_static_read(owner: impl FnOnce() -> funceval::Owner, read: &std::result::Result<ComPtr<ICorDebugValue>, icordebug::ComError>) {
    if !funceval::watching() {
        return;
    }
    match read {
        Err(e) if funceval::wants_initializer(e.hr) => funceval::note(owner(), funceval::Why::Missing),
        Ok(v) if reads_as_default(v) => funceval::note_read(owner(), funceval::Why::Default, is_null_reference(v)),
        _ => {}
    }
}

/// A static read fails in one way that deserves words: the type has never been touched
/// by the running program, so its statics have no storage yet. Both oracles answer that
/// by allocating an instance without a constructor to force the type initializer (a
/// func-eval with side effects: the initializer runs, an object is allocated); hexdbg
/// says what it will not do until Phase 3. A type that *is* loaded but whose initializer
/// has not run yet reads as zeroes, and nothing in ICorDebug says which case that is.
///
/// **One of the three HRESULTs says that. The other two were made to say it.** Until item
/// 12 all three were mapped onto the confident sentence, and it was false for two of them:
///
/// * `CORDBG_E_CLASS_NOT_LOADED` does mean the class is not loaded, and keeps the sentence.
///   Measured on Windows: `System.SR.s_usingResourceKeys` and `nc-evaluate`'s
///   `test_nested_3`, both types the program never touches.
/// * `CORDBG_E_STATIC_VAR_NOT_AVAILABLE` means only that the static's address came back
///   null. coreclr returns it at one site (`debug/di/rsclass.cpp`,
///   `CordbClass::GetStaticFieldValue2`) whose own comment reads "type **probably** wasn't
///   loaded yet" — the runtime hedges where this engine did not. Measured on Windows it is
///   what `System.IntPtr.Zero` answers, on `nint`, a type the debuggee cannot avoid having
///   loaded: `public static readonly nint Zero;` is never written and `System.IntPtr`
///   declares no `.cctor`, so no storage is ever allocated for it. "The type has not been
///   loaded" was plainly false on ten rows of `nc-evaluate`.
/// * A bare `E_FAIL` says nothing at all. It was mapped here because macOS/arm64 answers it
///   for a type the program never touches where Windows answers `CORDBG_E_CLASS_NOT_LOADED`
///   (`nc-evaluate`'s `test_nested_3`), and that reading is still the likely one — but the
///   same E_FAIL comes back for `EqualityComparer<int>.<Default>k__BackingField` while the
///   program is using `Dictionary<int, string>`.
///
/// The hedge is item 11's, for item 11's reason: say the readings that exist, say which one
/// this engine will not resolve by running code, and do not choose between them on evidence
/// that cannot choose. Each arm names its HRESULT, so a refusal is attributable without the
/// throwaway patch that diagnosed this one.
///
/// `GetStaticFieldValue` is the only call this maps, so a generic failure elsewhere still
/// names itself.
///
/// **Since 2026-10-19 the sentences depend on the func-eval setting** (`settings.rs`):
/// under `never` they are the ones above, word for word; under `onRequest` and `always` the
/// clause that said hexdbg will not run an initializer is replaced, since it now does when
/// the setting allows, and the session offers or runs it (`funceval.rs`) before a reader
/// sees this text at all -- what is left is a read that still fails afterwards.
fn static_read_error(e: icordebug::ComError) -> crate::Error {
    // Under `never` the sentences are exactly the ones every archive recorded before the
    // setting existed. Under the other two the debugger *does* run a type initializer when
    // the setting allows it, so the clause that said it never would is replaced by one that
    // is true whether or not it has run yet: the session offers the read (`onRequest`) or
    // has already run the initializer and is reporting a read that still fails.
    let never = funceval::mode() == crate::settings::FuncEvalMode::Never;
    match e.hr {
        icordebug::com::CORDBG_E_CLASS_NOT_LOADED if never => crate::Error::Unsupported(
            "the runtime answered CORDBG_E_CLASS_NOT_LOADED: the type has not been loaded, so its static \
             fields have no storage yet; reading them means running its type initializer, a func-eval, \
             which is Phase 3"
                .into(),
        ),
        icordebug::com::CORDBG_E_CLASS_NOT_LOADED => crate::Error::Unsupported(
            "the runtime answered CORDBG_E_CLASS_NOT_LOADED: the type has not been loaded, so its static \
             fields have no storage until its type initializer runs"
                .into(),
        ),
        icordebug::com::CORDBG_E_STATIC_VAR_NOT_AVAILABLE if never => crate::Error::Unsupported(
            "the runtime answered CORDBG_E_STATIC_VAR_NOT_AVAILABLE: it has no storage for this static, \
             which is not the same as the type not being loaded. The type initializer may not have run \
             yet, or this may be a field the runtime never allocates storage for, and the HRESULT does \
             not say which. hexdbg reads static storage as it is and will not run a type initializer to \
             find out."
                .into(),
        ),
        icordebug::com::CORDBG_E_STATIC_VAR_NOT_AVAILABLE => crate::Error::Unsupported(
            "the runtime answered CORDBG_E_STATIC_VAR_NOT_AVAILABLE: it has no storage for this static, \
             which is not the same as the type not being loaded. The type initializer may not have run \
             yet, or this may be a field the runtime never allocates storage for; a read that still \
             fails after the initializer has run is the second."
                .into(),
        ),
        icordebug::com::E_FAIL if never => crate::Error::Unsupported(
            "the runtime answered a bare E_FAIL, which says nothing about why. The type may not have been \
             loaded, in which case reading it means running its type initializer, a func-eval, which is \
             Phase 3, but the same E_FAIL comes back for types the program is demonstrably using, and \
             nothing in ICorDebug tells the two apart. hexdbg reads static storage as it is and will not \
             run a type initializer to find out."
                .into(),
        ),
        icordebug::com::E_FAIL => crate::Error::Unsupported(
            "the runtime answered a bare E_FAIL, which says nothing about why. The type may not have been \
             loaded, in which case reading it means running its type initializer, but the same E_FAIL \
             comes back for types the program is demonstrably using, and nothing in ICorDebug tells the \
             two apart; a read that still fails after the initializer has run is not about the \
             initializer."
                .into(),
        ),
        _ => e.into(),
    }
}

/// What a lazy row shows in place of a static that needs its type initializer run. It
/// says "may": two of the three HRESULTs behind it do not prove the initializer is what is
/// missing (`static_read_error`), and expanding the row is how to find out.
pub(crate) fn lazy_static_text(owner: &str, declared: bool) -> String {
    format!("<not read: this static may need {} first; expand to run it>", funceval::missing_phrase(&[(owner.to_string(), declared)]))
}

/// What a lazy property row shows: its getter reached a static that may need a type
/// initializer run first.
pub(crate) fn lazy_row_text(owners: &[(String, bool)]) -> String {
    format!("<not read: this may need {} first; expand to run it>", funceval::missing_phrase(owners))
}

/// What a lazy row or result shows when the value is a call in the program away: a JIT
/// placeholder or a method with no IL body that the interpretation reached
/// (`EVALUATOR.md` section 8 question 10). Expanding it replays the read with the calls made.
pub(crate) fn lazy_call_text(calls: &[String]) -> String {
    format!("<not evaluated: this needs {} run in the program; expand to run it>", funceval::calls_phrase(calls))
}

/// What a lazy row or result shows for a static that reads as its type's default where the
/// type's initializer may not have run: the reading, and the offer.
pub(crate) fn lazy_default_text(reads: &str, owners: &[String]) -> String {
    format!("<reads {reads}, but {} may not have run yet; expand to run it>", funceval::initializers_phrase(owners))
}

/// Whether a type declares a static constructor. `.cctor` is a name the compiler reserves,
/// so the name is the whole test; a type without one has no initializer to have not run.
pub(crate) fn declares_cctor(module: &Module, token: u32) -> bool {
    let Ok(methods) = module.metadata.enum_methods(token) else { return false };
    methods.iter().any(|md| module.metadata.method_props(*md).map(|p| p.name == ".cctor").unwrap_or(false))
}

/// Whether a value reads as its type's default: null for a reference, all-zero storage
/// for a value type.
///
/// The reference case is answered on the value **as it was handed over**, not on
/// [`peel`]'s result, because `peel` unboxes: a static `object` holding a boxed `0` would
/// otherwise read as all zeroes and be called a default, when the default for that static
/// is null and a reference is a thing the program put there.
///
/// **A struct-typed static is the exception, and it is how a reference arrives.** The
/// runtime keeps a static of a non-primitive value type (`decimal`, `DateTime`, a user
/// struct; not one at an RVA, not a thread static) in a box behind a handle, and
/// `GetStaticFieldValue` hands it over as a *reference to that box*, element type
/// `ELEMENT_TYPE_CLASS` (`debug/di/rsclass.cpp`, `CordbClass::GetStaticFieldValue2`, its
/// `fIsBoxed`). Read as a reference, the box exists before the type initializer has filled
/// it, so a `decimal.One` the initializer has never written read as "not a default" and the
/// doubt was never noted: under `always` no initializer ran, under `onRequest` nothing was
/// offered, and `d + 1` answered `d` (measured 2026-10-19, `nc-evaluate`'s
/// `mcTest3.Calc1(1.0M)`: the reference's own element type 18, its exact type 17, sixteen
/// zero bytes behind it). The reference's *exact* type says which it is: the struct's own
/// type for the box of a struct static, `object` (or the declared reference type) for a
/// reference static that holds a box. Only the first is judged by its bytes.
pub(crate) fn reads_as_default(v: &ComPtr<ICorDebugValue>) -> bool {
    let Ok(et) = element_type(v) else { return false };
    let is_reference = matches!(
        et,
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY
    );
    if is_reference && !is_boxed_struct_static(v) {
        return is_null_reference(v);
    }
    let Ok(peeled) = peel(v) else { return false };
    // A struct static whose box was never allocated has no bytes at all: the default too.
    if peeled.is_null {
        return true;
    }
    read_generic(&peeled.value).map(|bytes| bytes.iter().all(|b| *b == 0)).unwrap_or(false)
}

/// Whether a reference is the runtime's handle to the box a struct-typed static lives in
/// ([`reads_as_default`]): a reference whose own exact type is a value type.
fn is_boxed_struct_static(v: &ComPtr<ICorDebugValue>) -> bool {
    let Ok(ty) = exact_type(v) else { return false };
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et).is_ok() && et == ELEMENT_TYPE_VALUETYPE
}

/// `EVALUATOR.md` section 8 question 3, as a predicate. Both halves are needed: a type
/// with no `.cctor` has nothing to be waiting on, and a static holding a value the program
/// put there is not in doubt however lazy its type is.
pub(crate) fn uninitialised_static(
    module: &Module,
    token: u32,
    field: &str,
    value: &ComPtr<ICorDebugValue>,
) -> Option<UninitialisedStatic> {
    if !reads_as_default(value) || !declares_cctor(module, token) {
        return None;
    }
    Some(UninitialisedStatic {
        declaring: module.metadata.type_def_full_name(token).unwrap_or_else(|_| String::from("<unknown type>")),
        field: field.to_string(),
    })
}

fn static_children(ty: &ComPtr<ICorDebugType>, source: &Source, frame: Option<&ComPtr<ICorDebugFrame>>, modules: &Modules, table: &mut ValueTable) -> Result<Vec<Variable>> {
    let mut out = Vec::new();
    for (t, _, module_idx, token) in hierarchy(ty, modules)? {
        let module = modules.get(module_idx).unwrap();
        // Once per type, not once per field: the answer is the same for every static this
        // type declares and the lookup enumerates all of its methods.
        let has_cctor = declares_cctor(module, token);
        // Asked at most once per type, and only if a row would be offered: whether the
        // program has visibly run the initializer (`funceval::initialised_by_evidence`), in
        // which case a static that reads as its default is the program's value.
        let mut proven: Option<bool> = None;
        let mut shown: Vec<String> = Vec::new();
        for fd in module.metadata.enum_fields(token)? {
            let f = module.metadata.field_props(fd)?;
            if f.attrs & fdStatic == 0 || f.attrs & fdLiteral != 0 {
                continue;
            }
            let name = display_field_name(&f.name);
            if browsable::for_field(module, token, fd, &name, &f.name) == Some(Browsable::Never) {
                continue;
            }
            let child = Source::Member { parent: Box::new(source.clone()), name: name.clone() };
            // A static is read through its type, not through an instance of it (CS0176).
            let evaluate_name = is_member_name(&name).then(|| type_name(&t, modules).ok().map(|ty| format!("{ty}.{name}"))).flatten();
            shown.push(name.clone());
            let (read, noted) = funceval::watch(|| static_field_value(&t, fd, frame));
            match read {
                // `onRequest`, and the read is the section 8 question 3 doubt: storage that
                // reads as the default of a type with an initializer that may not have run.
                // Offered with what it reads; expanding runs the initializer and reads again.
                Ok(v) if table.lazy_statics
                    && has_cctor
                    && reads_as_default(&v)
                    && !table.initialised.contains(&type_name(&t, modules).unwrap_or_default())
                    && !*proven.get_or_insert_with(|| funceval::initialised_by_evidence(&funceval::Owner::Type(t.clone()), modules)) =>
                {
                    let owner = type_name(&t, modules).unwrap_or_else(|_| "<unknown type>".into());
                    let row = variable(name.clone(), &v, child.clone(), modules, table, frame);
                    let reference = table.add(Node::Lazy { source: child, name: name.clone(), pending: noted });
                    out.push(Variable { name, value: lazy_default_text(&row.value, &[owner]), type_name: row.type_name, reference, named: None, indexed: None, may_be_uninitialised: true, lazy: true, memory_reference: None, value_location: None, evaluate_name: evaluate_name.clone(), thrown: None });
                }
                Ok(v) => {
                    let mut row = variable(name.clone(), &v, child, modules, table, frame);
                    row.evaluate_name = evaluate_name;
                    row.may_be_uninitialised = has_cctor && reads_as_default(&v);
                    out.push(row);
                }
                // `onRequest`: a read the type initializer could answer is offered, not
                // refused; the client's expansion of it is the request that runs it.
                Err(_) if table.lazy_statics && noted.iter().any(|p| p.why == funceval::Why::Missing) => {
                    let owner = type_name(&t, modules).unwrap_or_else(|_| "<unknown type>".into());
                    let reference = table.add(Node::Lazy { source: child, name: name.clone(), pending: noted });
                    out.push(Variable { name, value: lazy_static_text(&owner, has_cctor), type_name: String::new(), reference, named: None, indexed: None, may_be_uninitialised: false, lazy: true, memory_reference: None, value_location: None, evaluate_name, thrown: None });
                }
                Err(e) => out.push(Variable { name, value: format!("<unavailable: {e}>"), type_name: String::new(), reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None }),
            }
        }
        // A static property has no receiver, so its getter is run with none. The unrun
        // `.cctor` case lives entirely underneath this: the getter reads the storage as it
        // is, and `read_static` never forces an initializer to make the number look right.
        for listed in crate::eval::getter::listed_on(module, module_idx, token, &t, &shown, true) {
            let name = listed.name.clone();
            out.push(property_row(&listed, &name, crate::eval::getter::This::None, source, modules, table, frame));
        }
    }
    Ok(out)
}

pub(crate) fn read_generic(v: &ComPtr<ICorDebugValue>) -> Result<Vec<u8>> {
    let g = v.cast::<ICorDebugGenericValue>()?;
    let mut size = 0u32;
    com_call!(v, GetSize, &mut size)?;
    let mut buf = vec![0u8; size as usize];
    com_call!(g, GetValue, buf.as_mut_ptr() as *mut _)?;
    Ok(buf)
}

pub(crate) fn le_u64(b: &[u8]) -> u64 {
    let mut a = [0u8; 8];
    a[..b.len().min(8)].copy_from_slice(&b[..b.len().min(8)]);
    u64::from_le_bytes(a)
}

pub(crate) fn le_i64(b: &[u8]) -> i64 {
    let raw = le_u64(b);
    let bits = (b.len().min(8) * 8) as u32;
    if bits == 64 {
        raw as i64
    } else {
        let shift = 64 - bits;
        ((raw << shift) as i64) >> shift
    }
}

pub(crate) fn primitive_text(v: &ComPtr<ICorDebugValue>, et: u32) -> Result<String> {
    let b = read_generic(v)?;
    Ok(match et {
        ELEMENT_TYPE_BOOLEAN => if b.first().copied().unwrap_or(0) != 0 { "true".into() } else { "false".into() },
        ELEMENT_TYPE_CHAR => char_text(le_u64(&b) as u16),
        ELEMENT_TYPE_I1 | ELEMENT_TYPE_I2 | ELEMENT_TYPE_I4 | ELEMENT_TYPE_I8 | ELEMENT_TYPE_I => le_i64(&b).to_string(),
        ELEMENT_TYPE_U1 | ELEMENT_TYPE_U2 | ELEMENT_TYPE_U4 | ELEMENT_TYPE_U8 | ELEMENT_TYPE_U => le_u64(&b).to_string(),
        ELEMENT_TYPE_R4 => float_text(f32::from_le_bytes(b[..4].try_into().unwrap()) as f64, true),
        ELEMENT_TYPE_R8 => float_text(f64::from_le_bytes(b[..8].try_into().unwrap()), false),
        _ => format!("<0x{et:x}>"),
    })
}

/// A `char`, as the value layer shows one: the code point, then the character quoted.
/// Shared with the evaluator so a computed char and a read one are rendered by the same
/// code rather than by two that agree until one of them is edited.
pub(crate) fn char_text(code: u16) -> String {
    let ch = char::from_u32(u32::from(code)).unwrap_or('\u{FFFD}');
    format!("{code} '{}'", escape_char(ch, '\''))
}

/// C#'s default `ToString()` since .NET Core 3.0: the shortest digits that round-trip,
/// laid out as CoreLib's `Number.FormatGeneral` lays them out. The float is formatted at
/// its own width so `9.9f` prints `9.9`, not the double expansion `9.899999618530273`.
///
/// Rust's `{:e}` produces the same shortest digits (both are Grisu with a Dragon fallback),
/// but Rust's `{}` never switches to an exponent, so `double.MaxValue` came out as 309
/// digits where C# writes `1.7976931348623157E+308`. The switch is CoreLib's
/// (`Number.Formatting.cs`, the `precision == -1` branch): with the decimal point at
/// `digPos` digits from the left, scientific notation when `digPos > max(digits,
/// MaxRoundTripDigits)` -- 17 for a double, 9 for a float -- or `digPos < -3`; the
/// exponent is signed and at least two digits (`1E-05`, `5E-324`). So `1e16` is
/// `10000000000000000` and `1e17` is `1E+17`; the Roslyn corpus in `tests/primitives.rs`
/// is the oracle for every case.
pub fn float_text(x: f64, single: bool) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "∞".into() } else { "-∞".into() };
    }
    let (shortest, max_round_trip) = if single { (format!("{:e}", x as f32), 9) } else { (format!("{x:e}"), 17) };
    let (mantissa, exponent) = shortest.split_once('e').expect("Rust's {:e} always writes an exponent");
    let exponent: i32 = exponent.parse().expect("a decimal exponent");
    let (negative, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, mantissa),
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let mut out = String::with_capacity(digits.len() + 8);
    if negative {
        out.push('-');
    }
    if digits == "0" {
        // `0` and `-0`; the latter has printed its sign since .NET Core 3.0.
        out.push('0');
        return out;
    }
    // CoreLib's `number.Scale`: how many of the digits sit before the decimal point.
    let dig_pos = exponent + 1;
    let max_digits = (digits.len() as i32).max(max_round_trip);
    if dig_pos > max_digits || dig_pos < -3 {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('E');
        out.push(if exponent < 0 { '-' } else { '+' });
        out.push_str(&format!("{:02}", exponent.abs()));
    } else if dig_pos <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-dig_pos) as usize));
        out.push_str(&digits);
    } else {
        let point = dig_pos as usize;
        if digits.len() <= point {
            out.push_str(&digits);
            out.extend(std::iter::repeat_n('0', point - digits.len()));
        } else {
            out.push_str(&digits[..point]);
            out.push('.');
            out.push_str(&digits[point..]);
        }
    }
    out
}

fn escape_char(c: char, quote: char) -> String {
    match c {
        '\\' => "\\\\".into(),
        '\n' => "\\n".into(),
        '\r' => "\\r".into(),
        '\t' => "\\t".into(),
        '\0' => "\\0".into(),
        '\u{7}' => "\\a".into(),
        '\u{8}' => "\\b".into(),
        '\u{c}' => "\\f".into(),
        '\u{b}' => "\\v".into(),
        c if c == quote => format!("\\{quote}"),
        c if c.is_control() => format!("\\u{:04x}", c as u32),
        c => c.to_string(),
    }
}

pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        out.push_str(&escape_char(c, '"'));
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------- enums

pub(crate) fn is_enum(module: &Module, token: u32) -> Result<bool> {
    let props = module.metadata.type_def_props(token)?;
    let base = match props.extends >> 24 {
        0x01 => module.metadata.type_ref_full_name(props.extends)?,
        0x02 => module.metadata.type_def_full_name(props.extends)?,
        _ => return Ok(false),
    };
    Ok(base == "System.Enum")
}

/// An enum value by name (`Red`, `Read | Write`), or `None` if the type is not an enum.
fn enum_text(v: &ComPtr<ICorDebugValue>, module: &Module, token: u32) -> Result<Option<String>> {
    if !is_enum(module, token)? {
        return Ok(None);
    }
    enum_text_of(&read_generic(v)?, module, token).map(Some)
}

/// An enum value from its bytes (the underlying integer, at its width), by name.
pub(crate) fn enum_text_of(raw: &[u8], module: &Module, token: u32) -> Result<String> {
    let raw = raw.to_vec();
    let value = le_u64(&raw);
    let signed = |bytes: &[u8]| le_i64(bytes);
    let mut names: Vec<(u64, String)> = Vec::new();
    for fd in module.metadata.enum_fields(token)? {
        let f = module.metadata.field_props(fd)?;
        if f.attrs & fdLiteral == 0 {
            continue;
        }
        if let Some((_, bytes)) = f.constant {
            names.push((le_u64(&bytes) & mask(raw.len()), f.name));
        }
    }
    let masked = value & mask(raw.len());
    if let Some((_, name)) = names.iter().find(|(v, _)| *v == masked) {
        return Ok(name.clone());
    }
    let flags = module.metadata.custom_attribute(token, "System.FlagsAttribute").is_some();
    if flags && masked != 0 {
        if let Some(text) = flags_text(masked, &names) {
            return Ok(text);
        }
    }
    Ok(signed(&raw).to_string())
}

/// A `[Flags]` value as its members, the way `Enum.ToString` composes it: members are
/// taken by value, largest first, so a combined member (`ReadWrite = 3`) wins over the
/// bits it covers, and the text lists them ascending, so `read | write | append` no
/// matter what order the source declares them in (`nc-enum` declares them descending).
/// `None` if some bit has no member; the caller falls back to the number.
fn flags_text(value: u64, names: &[(u64, String)]) -> Option<String> {
    let mut members: Vec<&(u64, String)> = names.iter().filter(|(v, _)| *v != 0).collect();
    members.sort_by_key(|(v, _)| *v);
    let mut rest = value;
    let mut parts = Vec::new();
    for (v, name) in members.iter().rev() {
        if rest & v == *v {
            parts.push(name.as_str());
            rest &= !v;
        }
    }
    if rest != 0 || parts.is_empty() {
        return None;
    }
    parts.reverse();
    Some(parts.join(" | "))
}

fn mask(bytes: usize) -> u64 {
    if bytes >= 8 { u64::MAX } else { (1u64 << (bytes * 8)) - 1 }
}

// ---------------------------------------------------------------- structs with a spelling

fn field_by_name(object: &ComPtr<ICorDebugObjectValue>, module: &Module, token: u32, name: &str) -> Result<ComPtr<ICorDebugValue>> {
    let class = com_get!(object, GetClass => ICorDebugClass)?;
    for fd in module.metadata.enum_fields(token)? {
        let f = module.metadata.field_props(fd)?;
        if f.name == name {
            return Ok(com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), fd)?);
        }
    }
    msg(format!("no field {name}"))
}

fn decimal_text(object: &ComPtr<ICorDebugObjectValue>, module: &Module, token: u32) -> Result<String> {
    // System.Decimal: int _flags; uint _hi32; ulong _lo64 (or lo/mid in older layouts).
    let flags = le_u64(&read_generic(&field_by_name(object, module, token, "_flags")?)?) as u32;
    let hi = le_u64(&read_generic(&field_by_name(object, module, token, "_hi32")?)?) as u32;
    let lo = le_u64(&read_generic(&field_by_name(object, module, token, "_lo64")?)?);
    let negative = flags & 0x8000_0000 != 0;
    let scale = ((flags >> 16) & 0xFF) as usize;
    let magnitude = ((hi as u128) << 64) | lo as u128;
    let mut digits = magnitude.to_string();
    if scale > 0 {
        while digits.len() <= scale {
            digits.insert(0, '0');
        }
        digits.insert(digits.len() - scale, '.');
    }
    Ok(format!("{}{}", if negative { "-" } else { "" }, digits))
}

fn nullable(object: &ComPtr<ICorDebugObjectValue>, ty: &ComPtr<ICorDebugType>, module: &Module, token: u32, tname: String, modules: &Modules) -> Result<Described> {
    let has = le_u64(&read_generic(&field_by_name(object, module, token, "hasValue")?)?) != 0;
    if !has {
        return Ok(Described { value: "null".into(), type_name: tname, expand: Expand::No, named: None, indexed: None });
    }
    let inner = field_by_name(object, module, token, "value")?;
    let mut d = describe(&inner, modules, None)?;
    let _ = ty;
    d.type_name = tname;
    Ok(d)
}

// ---------------------------------------------------------------- children

pub(crate) fn hierarchy(ty: &ComPtr<ICorDebugType>, modules: &Modules) -> Result<Vec<(ComPtr<ICorDebugType>, ComPtr<ICorDebugClass>, usize, u32)>> {
    let mut out = Vec::new();
    let mut current = Some(ty.clone());
    while let Some(t) = current {
        let mut et = 0u32;
        com_call!(t, GetType, &mut et)?;
        if et != ELEMENT_TYPE_CLASS && et != ELEMENT_TYPE_VALUETYPE {
            break;
        }
        let class = com_get!(t, GetClass => ICorDebugClass)?;
        let (module, token) = modules.for_class(&class)?;
        let full = module.metadata.type_def_full_name(token)?;
        if matches!(full.as_str(), "System.Object" | "System.ValueType" | "System.Enum") {
            break;
        }
        let module_idx = modules.iter().find(|(_, m)| std::ptr::eq(*m, module)).map(|(i, _)| i).unwrap_or(0);
        out.push((t.clone(), class, module_idx, token));
        current = com_get!(t, GetBase => ICorDebugType).ok();
    }
    Ok(out)
}

/// How many children an object will list: the walk `object_children` does, counting rather
/// than reading, so `namedVariables` matches what a client gets back. A `Never` member is
/// not counted and a `RootHidden` one counts as its own children, which is why this needs
/// the value and not only the type.
fn instance_child_count(object: Option<&ComPtr<ICorDebugObjectValue>>, ty: &ComPtr<ICorDebugType>, modules: &Modules, depth: usize) -> Result<u32> {
    let mut n = 0u32;
    for (t, class, module_idx, token) in hierarchy(ty, modules)? {
        let module = modules.get(module_idx).unwrap();
        let mut shown: Vec<String> = Vec::new();
        for fd in module.metadata.enum_fields(token)? {
            let f = module.metadata.field_props(fd)?;
            if f.attrs & fdStatic != 0 || f.attrs & fdLiteral != 0 {
                continue;
            }
            let state = browsable::for_field(module, token, fd, &display_field_name(&f.name), &f.name);
            if state == Some(Browsable::Never) {
                continue;
            }
            shown.push(display_field_name(&f.name));
            if state == Some(Browsable::RootHidden) && depth < MAX_LIFT {
                if let Some(object) = object {
                    if let Ok(v) = com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), fd) {
                        if let Some(lifted) = lift_count(&v, modules, depth)? {
                            n += lifted;
                            continue;
                        }
                    }
                }
            }
            n += 1;
        }
        // The property rows, counted the same way they are built. **This walk reads no
        // getter**: which rows exist is a metadata question, and only their values are not.
        // That is what keeps `namedVariables` honest without an expansion costing an
        // interpretation of every property on the type just to produce a number.
        n += crate::eval::getter::listed_on(module, module_idx, token, &t, &shown, false).len() as u32;
    }
    Ok(n)
}

fn lift_count(value: &ComPtr<ICorDebugValue>, modules: &Modules, depth: usize) -> Result<Option<u32>> {
    let peeled = peel(value)?;
    if peeled.is_null {
        return Ok(None);
    }
    if let Ok(array) = peeled.value.cast::<ICorDebugArrayValue>() {
        let mut count = 0u32;
        com_call!(array, GetCount, &mut count)?;
        return Ok(Some(count));
    }
    let mut et = 0u32;
    com_call!(peeled.ty, GetType, &mut et)?;
    if et != ELEMENT_TYPE_CLASS && et != ELEMENT_TYPE_VALUETYPE {
        return Ok(None);
    }
    let Ok(object) = peeled.value.cast::<ICorDebugObjectValue>() else { return Ok(None) };
    Ok(Some(instance_child_count(Some(&object), &peeled.ty, modules, depth + 1)?))
}

/// How deep a chain of `RootHidden` members may be lifted before the member is shown as
/// itself. A field marked `RootHidden` whose type has one too is legal and can cycle.
const MAX_LIFT: usize = 4;

fn object_children(object: &ComPtr<ICorDebugObjectValue>, ty: &ComPtr<ICorDebugType>, source: &Source, modules: &Modules, table: &mut ValueTable, frame: Option<&ComPtr<ICorDebugFrame>>, depth: usize, public_only: bool) -> Result<Vec<Variable>> {
    let mut out = Vec::new();
    let peeled_receiver = object.cast::<ICorDebugValue>()?;
    // Every row name emitted so far, across the whole hierarchy, so a property a base type
    // re-declares can be told apart from the one already listed.
    let mut emitted: Vec<String> = Vec::new();
    for (t, class, module_idx, token) in hierarchy(ty, modules)? {
        let module = modules.get(module_idx).unwrap();
        let mut shown: Vec<String> = Vec::new();
        for fd in module.metadata.enum_fields(token)? {
            let f = module.metadata.field_props(fd)?;
            if f.attrs & fdStatic != 0 || f.attrs & fdLiteral != 0 {
                continue;
            }
            let name = display_field_name(&f.name);
            let state = browsable::for_field(module, token, fd, &name, &f.name);
            if state == Some(Browsable::Never) {
                continue;
            }
            shown.push(name.clone());
            // A proxy shows its public members only (Visual Studio's rule, and sharpdbg's):
            // its private state is how it computes the view, not the view. An
            // auto-property's backing field is as public as the property it stands for.
            if public_only {
                let public = if f.name.ends_with(">k__BackingField") {
                    crate::eval::getter::property_is_public(module, token, &name)
                } else {
                    f.attrs & fdFieldAccessMask == fdPublic
                };
                if !public {
                    continue;
                }
            }
            // A base's field hidden by a derived one of the same name: `x.name` reads the other.
            let hidden = emitted.contains(&name);
            emitted.push(name.clone());
            let child = Source::Member { parent: Box::new(source.clone()), name: name.clone() };
            let value = match com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), fd) {
                Ok(v) => v,
                Err(e) => {
                    out.push(Variable { name, value: format!("<unavailable: {e}>"), type_name: String::new(), reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None });
                    continue;
                }
            };
            // RootHidden: the member's children belong to the parent and the member itself
            // is not listed. One with nothing to give -- a primitive, a null -- is shown as
            // itself, which is what sharpdbg does and the only answer that keeps the value.
            if state == Some(Browsable::RootHidden) && depth < MAX_LIFT {
                if let Some(lifted) = lift(&value, &child, modules, table, frame, depth)? {
                    out.extend(lifted);
                    continue;
                }
            }
            let row = variable(name, &value, child, modules, table, frame);
            out.push(if hidden { Variable { evaluate_name: None, ..row } } else { row });
        }
        // Then the properties this type declares that no field above already stands for.
        // Running a getter is the last thing done for a type, after every field of it, so
        // the cheap rows are built even if an expensive one refuses.
        for listed in crate::eval::getter::listed_on(module, module_idx, token, &t, &shown, false) {
            if public_only && !crate::eval::getter::property_is_public(module, token, &listed.name) {
                continue;
            }
            // `System.MulticastDelegate` and `System.Delegate` both declare
            // `HasSingleTarget`, so a delegate's expansion would otherwise carry two rows
            // with the same name and no way for a reader -- or a client keying on it -- to
            // tell which is which. The base one is qualified by its declaring type, which
            // is the convention netcoredbg and Visual Studio both use.
            let name = if emitted.contains(&listed.name) {
                format!("{} ({})", listed.name, listed.declaring)
            } else {
                listed.name.clone()
            };
            emitted.push(name.clone());
            out.push(property_row(&listed, &name, crate::eval::getter::This::Live(&peeled_receiver), source, modules, table, frame));
        }
    }
    Ok(out)
}

/// One property row on an expansion.
///
/// A getter that refuses produces a row saying so rather than no row at all. The member
/// exists on the type either way, and `<unavailable: ...>` is the shape this file already
/// uses for a field it cannot read -- a user learns the property is there and why it is
/// not shown, which is the whole difference between a refusal and a silence.
fn property_row(
    listed: &crate::eval::getter::Listed,
    name: &str,
    receiver: crate::eval::getter::This<'_>,
    source: &Source,
    modules: &Modules,
    table: &mut ValueTable,
    frame: Option<&ComPtr<ICorDebugFrame>>,
) -> Variable {
    let name = name.to_string();
    // The *source* keeps the plain property name even where the row is qualified: a source
    // is how a value is re-read after a write, and `Link.Name (System.Object)` is not a
    // member path anything can follow.
    let child = Source::Member { parent: Box::new(source.clone()), name: listed.name.clone() };
    // Only an instance row on a live receiver is read again by its path (`Session::resolve`
    // on a `Member`), so only there can a throw's exception be opened by re-reading it.
    let reread = matches!(receiver, crate::eval::getter::This::Live(_)) && !listed.is_static;
    // A row qualified by its declaring type (`HasSingleTarget (System.Delegate)`) has no
    // expression: `x.HasSingleTarget` reads the other one. A static is read through its type.
    let evaluate_name = if name != listed.name {
        None
    } else if listed.is_static {
        Some(format!("{}.{}", listed.declaring, listed.name))
    } else {
        child.evaluate_name()
    };
    let (read, noted, calls) = funceval::watch_all(|| funceval::with_calls(|| crate::eval::getter::read_listed(listed, modules, frame, receiver)));
    // `onRequest`: a static the getter read as its default, in a type whose initializer may
    // not have run -- the answer it computed from that is in the same doubt as the static
    // itself, and is offered with what it reads (the evaluate path's rule, 2026-10-19).
    let doubts = if table.lazy_statics { funceval::doubts(&noted, modules, &table.initialised) } else { Vec::new() };
    let doubted = |table: &mut ValueTable, reads: &str, type_name: String, doubts: Vec<funceval::Pending>| {
        let owners = doubts.iter().filter_map(|p| funceval::owner_identity(&p.owner, modules)).map(|(n, _)| n).collect::<Vec<_>>();
        let reference = table.add(Node::Lazy { source: child.clone(), name: name.clone(), pending: doubts });
        Variable { name: name.clone(), value: lazy_default_text(reads, &owners), type_name, reference, named: None, indexed: None, may_be_uninitialised: true, lazy: true, memory_reference: None, value_location: None, evaluate_name: evaluate_name.clone(), thrown: None }
    };
    match read {
        Ok(value) if !doubts.is_empty() => {
            let row = variable(name.clone(), &value, child.clone(), modules, table, frame);
            doubted(table, &row.value, row.type_name, doubts)
        }
        Ok(value) => Variable { evaluate_name, ..variable(name, &value, child, modules, table, frame) },
        // `onRequest`: the getter, interpreted, reached a static whose type initializer may
        // not have run (`$exception.Message` reaching `System.SR`'s resource switch). The
        // row is offered; expanding it runs the initializer and reads the getter again.
        Err(_) if table.lazy_statics && noted.iter().any(|p| p.why == funceval::Why::Missing) => {
            let owners = funceval::missing_owner_names(&noted, modules);
            let reference = table.add(Node::Lazy { source: child, name: name.clone(), pending: noted });
            Variable { name, value: lazy_row_text(&owners), type_name: String::new(), reference, named: None, indexed: None, may_be_uninitialised: false, lazy: true, memory_reference: None, value_location: None, evaluate_name: evaluate_name.clone(), thrown: None }
        }
        // `onRequest`: the getter, interpreted, reached a call it cannot make (a JIT
        // placeholder, a method with no IL body). Offered; expanding it reads the getter
        // again as a replay with the calls made (section 8 question 10).
        Err(_) if (table.lazy_statics || table.offer_calls) && !calls.is_empty() => {
            let reference = table.add(Node::Lazy { source: child, name: name.clone(), pending: Vec::new() });
            Variable { name, value: lazy_call_text(&calls), type_name: String::new(), reference, named: None, indexed: None, may_be_uninitialised: false, lazy: true, memory_reference: None, value_location: None, evaluate_name: evaluate_name.clone(), thrown: None }
        }
        Err(crate::Error::Synthetic { value, type_name }) if !doubts.is_empty() => doubted(table, &value, type_name, doubts),
        // A computed primitive arrives as `Error::Synthetic`, the same marker `array.Length`
        // uses, and carries its own rendering and type.
        Err(crate::Error::Synthetic { value, type_name }) => {
            Variable { name, value, type_name, reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: evaluate_name.clone(), thrown: None }
        }
        // A struct copy a getter computed: shown with its fields, read-only.
        Err(crate::Error::Copy(copy)) => Variable { evaluate_name, ..copy_variable(name, &copy, child, modules, table, frame) },
        // `onRequest`: a throw computed from a static read as its default, where that type's
        // initializer may not have run, may be the default's throw and not the program's --
        // doubted as a value is, and offered (the `evaluate` path's rule, section 8 question 4).
        Err(crate::Error::Thrown(_)) if !doubts.is_empty() => {
            let owners = doubts.iter().filter_map(|p| funceval::owner_identity(&p.owner, modules)).collect::<Vec<_>>();
            let reference = table.add(Node::Lazy { source: child, name: name.clone(), pending: doubts });
            Variable { name, value: lazy_row_text(&owners), type_name: String::new(), reference, named: None, indexed: None, may_be_uninitialised: true, lazy: true, memory_reference: None, value_location: None, evaluate_name: evaluate_name.clone(), thrown: None }
        }
        // The getter ran and threw (section 8 question 4, 2026-10-26): the row is answered as
        // Visual Studio answers one -- the row's full expression and the exception's type,
        // `'raising.Refused' threw an exception of type 'System.InvalidOperationException'`
        // (Roslyn's `ResultProvider`, `Resources.ExceptionThrown` over the row's full name),
        // a failed evaluation, and the exception behind the reference where the program holds
        // one. After the offers above: a getter a call or an initializer away stays offered
        // under `onRequest`. A getter the interpreter runs to its end runs no program code, so
        // what it raised is the row's answer in every mode, as its value would have been.
        Err(crate::Error::Thrown(thrown)) => {
            let full = if listed.is_static { format!("{}.{}", listed.declaring, listed.name) } else { child.text() };
            let (reference, named) = match &thrown.exception {
                Some(exception) if reread => {
                    (table.add(Node::Object { source: Source::Exception { parent: Box::new(child) }, frame: frame.cloned() }), thrown_named_count(exception, modules))
                }
                _ => (0, None),
            };
            // Visual Studio's `declared {thrown}`: the property's type, then the exception's
            // (the user's decision of 2026-10-31; `Thrown::type_text`).
            let type_name = thrown.type_text(listed.declared_type_name(modules).as_deref());
            Variable { name, value: thrown.result_text(&full), type_name, reference, named, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: evaluate_name.clone(), thrown: Some(thrown.type_name) }
        }
        Err(e) => Variable {
            name,
            value: format!("<unavailable: {e}>"),
            type_name: String::new(),
            reference: 0,
            named: None,
            indexed: None,
            may_be_uninitialised: false,
            lazy: false,
            memory_reference: None,
            value_location: None, evaluate_name: None,
            thrown: None,
        },
    }
}

/// The children a `RootHidden` member contributes to its parent, or `None` when it has
/// none to give. Their sources still run through the hidden member, so a re-read after a
/// `setVariable` follows the path the value was actually reached by.
fn lift(value: &ComPtr<ICorDebugValue>, source: &Source, modules: &Modules, table: &mut ValueTable, frame: Option<&ComPtr<ICorDebugFrame>>, depth: usize) -> Result<Option<Vec<Variable>>> {
    let peeled = peel(value)?;
    if peeled.is_null {
        return Ok(None);
    }
    if let Ok(array) = peeled.value.cast::<ICorDebugArrayValue>() {
        return Ok(Some(array_children(&array, source, modules, table, 0, None)?));
    }
    let mut et = 0u32;
    com_call!(peeled.ty, GetType, &mut et)?;
    if et != ELEMENT_TYPE_CLASS && et != ELEMENT_TYPE_VALUETYPE {
        return Ok(None);
    }
    let Ok(object) = peeled.value.cast::<ICorDebugObjectValue>() else { return Ok(None) };
    Ok(Some(object_children(&object, &peeled.ty, source, modules, table, frame, depth + 1, false)?))
}

fn array_children(array: &ComPtr<ICorDebugArrayValue>, source: &Source, modules: &Modules, table: &mut ValueTable, start: usize, count: Option<usize>) -> Result<Vec<Variable>> {
    let mut total = 0u32;
    com_call!(array, GetCount, &mut total)?;
    let mut rank = 0u32;
    com_call!(array, GetRank, &mut rank)?;
    let mut dims = vec![0u32; rank.max(1) as usize];
    com_call!(array, GetDimensions, rank, dims.as_mut_ptr())?;
    let mut has_base = 0i32;
    let _ = com_call!(array, HasBaseIndicies, &mut has_base);
    let mut bases = vec![0u32; rank.max(1) as usize];
    if has_base != 0 {
        let _ = com_call!(array, GetBaseIndicies, rank, bases.as_mut_ptr());
    }
    let end = count.map_or(total as usize, |c| (start + c).min(total as usize));
    let mut out = Vec::new();
    for position in start..end {
        // Row-major position -> per-dimension indices.
        let mut rem = position;
        let mut idx = vec![0usize; dims.len()];
        for d in (0..dims.len()).rev() {
            let size = dims[d].max(1) as usize;
            idx[d] = rem % size;
            rem /= size;
        }
        let indices: Vec<u32> = idx.iter().zip(&bases).map(|(i, b)| *i as u32 + *b).collect();
        let name = format!("[{}]", indices.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", "));
        let child = Source::Element { parent: Box::new(source.clone()), indices };
        match com_get!(array, GetElementAtPosition => ICorDebugValue, position as u32) {
            Ok(v) => out.push(variable(name, &v, child, modules, table, None)),
            Err(e) => out.push(Variable { name, value: format!("<unavailable: {e}>"), type_name: String::new(), reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None }),
        }
    }
    Ok(out)
}

/// The element count of an array value, for `.Length`.
/// The text of a string value; `None` for a null reference. The raw characters, not the
/// quoted and escaped rendering `describe` gives a variables pane.
pub fn string_text(v: &ComPtr<ICorDebugValue>) -> Result<Option<String>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return Ok(None);
    }
    let s = peeled.value.cast::<ICorDebugStringValue>()?;
    Ok(Some(string_value(&s)?))
}

/// The program's `IndexOutOfRangeException`: an element outside an array's bounds is a
/// throw the program's own `ldelem` would have raised (`EVALUATOR.md` section 8 question 4),
/// not a refusal.
fn index_out_of_range<T>() -> Result<T> {
    Err(Error::thrown("System.IndexOutOfRangeException", "Index was outside the bounds of the array.", None))
}

/// Whether a reference value is null (a non-reference value is not).
pub fn is_null_reference(v: &ComPtr<ICorDebugValue>) -> bool {
    peel(v).map(|p| p.is_null).unwrap_or(false)
}

pub fn array_length(v: &ComPtr<ICorDebugValue>) -> Result<Option<u32>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return Err(Error::null_reference());
    }
    let Ok(a) = peeled.value.cast::<ICorDebugArrayValue>() else { return Ok(None) };
    let mut n = 0u32;
    com_call!(a, GetCount, &mut n)?;
    Ok(Some(n))
}

/// Why `[]` cannot be applied to a value that is not an array: a string or a type with
/// an indexer (`get_Item`, a property) is Phase 3 and says so; anything else is C#'s
/// CS0021.
fn not_indexable(peeled: &Peeled, modules: &Modules) -> crate::Error {
    let tname = type_name(&peeled.ty, modules).unwrap_or_default();
    let mut et = 0u32;
    let _ = com_call!(peeled.ty, GetType, &mut et);
    let has_indexer = et == ELEMENT_TYPE_STRING
        || ((et == ELEMENT_TYPE_CLASS || et == ELEMENT_TYPE_VALUETYPE)
            && com_get!(peeled.ty, GetClass => ICorDebugClass).map(|c| class_has_accessor(&c, "Item", modules)).unwrap_or(false));
    if has_indexer {
        crate::Error::Unsupported(format!(
            "indexing a '{tname}' goes through its indexer, a property (get_Item), which is a func-eval and Phase 3"
        ))
    } else {
        crate::Error::Message(format!("Cannot apply indexing with [] to an expression of type '{tname}'"))
    }
}

/// How many elements a viewed collection has, or `None` when the value has no view.
///
/// This is what lets the evaluator answer `list.Count` without a func-eval: `Count` is a
/// property, so Phase 1 refuses it in general, but for a collection the view has already
/// read the number out of the fields. Every layout in the table has a `Count` property, so
/// this applies to all of them — unlike positional indexing, which does not
/// (`collections::indexes_by_position`).
pub fn view_count(v: &ComPtr<ICorDebugValue>, modules: &Modules) -> Option<usize> {
    let peeled = peel(v).ok()?;
    if peeled.is_null {
        return None;
    }
    backing(&peeled, modules).filter(|view| collections::has_count_property(view.layout)).map(|view| view.count)
}

/// Element `index` of a viewed collection whose indexer is positional, or `None` when the
/// value has no view or has one that C# does not index by position — in which case the
/// caller refuses as it did before, because a wrong answer here would be a plausible one.
pub fn view_element(v: &ComPtr<ICorDebugValue>, index: u32, modules: &Modules) -> Result<Option<ComPtr<ICorDebugValue>>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return Ok(None);
    }
    let Some(view) = backing(&peeled, modules) else { return Ok(None) };
    if !collections::indexes_by_position(view.layout) {
        return Ok(None);
    }
    // The walked and windowed views (2026-10-25): element `i` is the view's own element `i`
    // -- read the way the expansion reads it, so `seg[0]` and the `[0]` row are one read --
    // and past the end the indexer's own exception. Every type here is sealed or a struct,
    // so no subclass can have declared an indexer of its own over it.
    if let Some((exception, message)) = collections::out_of_range(view.layout) {
        if index as usize >= view.count {
            return Err(crate::walked::threw(exception, message));
        }
        return match crate::walked::elements(&view, modules, index as usize, index as usize + 1).into_iter().next() {
            Some(Ok(element)) => Ok(Some(element.value)),
            Some(Err(why)) => msg(format!("element {index} could not be read: {why}")),
            None => msg(format!("element {index} could not be read")),
        };
    }
    let Layout::Prefix { array, .. } = view.layout else { return Ok(None) };
    // `List<T>`'s indexer, the one `Prefix` layout, throws `ArgumentOutOfRangeException`
    // past `Count` -- both oracles' answer for `lists[5]` in `nc-evalarraysindexers`. The
    // sentence is the one this read has always given.
    if index as usize >= view.count {
        return Err(Error::thrown("System.ArgumentOutOfRangeException", "Index was outside the bounds of the array.", None));
    }
    let Some(module) = modules.get(view.module_idx) else { return Ok(None) };
    let peeled_array = peel(&field_of(&view.object, &view.class, module, view.token, array)?)?;
    if peeled_array.is_null {
        return Ok(None);
    }
    let raw = peeled_array.value.cast::<ICorDebugArrayValue>()?;
    let mut capacity = 0u32;
    com_call!(raw, GetCount, &mut capacity)?;
    if index >= capacity {
        return msg("Index was outside the bounds of the array.");
    }
    Ok(Some(com_get!(raw, GetElementAtPosition => ICorDebugValue, index)?))
}

/// An element by *position*: an array of any rank, or a view that knows where element `i`
/// lives (`List<T>`). `None` where the receiver does not index by position at all -- which
/// is C#'s *indexer*, a property that takes arguments, and needs its getter run (M4).
///
/// A null receiver is answered here rather than handed on: `sinull[0]` is a
/// NullReferenceException whatever `sinull` was declared as, and running an indexer on it
/// would be the wrong question. A negative index is answered here too, for the same shape
/// of reason: an array rejects it, and falling through to a `get_Item` the type may not
/// have would report the wrong thing about it.
pub fn element_by_position(
    v: &ComPtr<ICorDebugValue>,
    indices: &[i64],
    modules: &Modules,
) -> Result<Option<ComPtr<ICorDebugValue>>> {
    let peeled = peel(v)?;
    // A default `ImmutableArray<T>` has no array and so no view, and its indexer is
    // `array![index]`: a NullReferenceException whatever the index (2026-10-25).
    if !peeled.is_null && is_default_immutable_array(&peeled, modules) {
        return Err(Error::null_reference());
    }
    let view = if peeled.is_null { None } else { backing(&peeled, modules).filter(|view| collections::indexes_by_position(view.layout)) };
    // A view's indexer takes one index; any other count is the indexer's overload question.
    let positional = peeled.is_null || peeled.value.cast::<ICorDebugArrayValue>().is_ok() || (view.is_some() && indices.len() == 1);
    if !positional {
        return Ok(None);
    }
    let mut flat = Vec::with_capacity(indices.len());
    for i in indices {
        match u32::try_from(*i) {
            Ok(u) => flat.push(u),
            Err(_) if peeled.is_null => return Err(Error::null_reference()),
            // A negative position: the walked and windowed views' indexers throw their own.
            Err(_) => match view.as_ref().and_then(|view| collections::out_of_range(view.layout)) {
                Some((exception, message)) => return Err(crate::walked::threw(exception, message)),
                None => return index_out_of_range(),
            },
        }
    }
    if let [index] = flat[..] {
        if let Some(element) = view_element(v, index, modules)? {
            return Ok(Some(element));
        }
        return Ok(Some(array_element(v, index, modules)?));
    }
    Ok(Some(array_element_at(v, &flat, modules)?))
}

/// The value's own type (not a base's): its metadata name, as the layout table names it.
fn own_type_name(peeled: &Peeled, modules: &Modules) -> Option<String> {
    let class = com_get!(peeled.ty, GetClass => ICorDebugClass).ok()?;
    let (module, token) = modules.for_class(&class).ok()?;
    module.metadata.type_def_full_name(token).ok()
}

/// A default `ImmutableArray<T>`: the struct with a null `array`.
fn is_default_immutable_array(peeled: &Peeled, modules: &Modules) -> bool {
    own_type_name(peeled, modules).as_deref() == Some("System.Collections.Immutable.ImmutableArray`1")
        && member(&peeled.value, "array", modules, None).is_ok_and(|a| is_null_reference(&a))
}

/// The C# key type a lookup by rendering can be exact for, from a dictionary's `TKey`.
fn key_type(ty: &ComPtr<ICorDebugType>) -> Option<collections::KeyType> {
    use collections::{Integral, KeyType};
    let mut et = 0u32;
    com_call!(ty, GetType, &mut et).ok()?;
    Some(match et {
        ELEMENT_TYPE_STRING => KeyType::String,
        ELEMENT_TYPE_BOOLEAN => KeyType::Bool,
        ELEMENT_TYPE_CHAR => KeyType::Char,
        ELEMENT_TYPE_I1 => KeyType::Integral(Integral::SByte),
        ELEMENT_TYPE_U1 => KeyType::Integral(Integral::Byte),
        ELEMENT_TYPE_I2 => KeyType::Integral(Integral::Short),
        ELEMENT_TYPE_U2 => KeyType::Integral(Integral::UShort),
        ELEMENT_TYPE_I4 => KeyType::Integral(Integral::Int),
        ELEMENT_TYPE_U4 => KeyType::Integral(Integral::UInt),
        ELEMENT_TYPE_I8 => KeyType::Integral(Integral::Long),
        ELEMENT_TYPE_U8 => KeyType::Integral(Integral::ULong),
        _ => return None,
    })
}

/// A key rendered the way `describe` renders a key of that type, so it can be matched
/// against the names the view gives its children.
fn key_rendering(key: &collections::KeyArg) -> String {
    use collections::KeyArg;
    match key {
        KeyArg::Integral { value, .. } => value.to_string(),
        KeyArg::Char(c) => char_text(*c),
        KeyArg::Bool(b) => if *b { "true".into() } else { "false".into() },
        KeyArg::String(s) => quote(s),
    }
}

/// The runtime type of an object field's value, by metadata name; `None` for null.
fn runtime_type_of(v: &ComPtr<ICorDebugValue>, modules: &Modules) -> Option<Option<String>> {
    let peeled = peel(v).ok()?;
    if peeled.is_null {
        return Some(None);
    }
    Some(Some(own_type_name(&peeled, modules)?))
}

/// The comparer a keyed view's lookup would run, by runtime type (`collections::lookup_rule`
/// says which are exact): `ConcurrentDictionary`'s `_tables._comparer`, `SortedDictionary`'s
/// `_set.comparer.keyComparer`. `None` when it cannot be read, which is no answer.
fn lookup_comparer(v: &ComPtr<ICorDebugValue>, outer: Layout, modules: &Modules) -> Option<Option<String>> {
    match outer {
        Layout::Buckets { tables } => runtime_type_of(&member(&member(v, tables, modules, None).ok()?, "_comparer", modules, None).ok()?, modules),
        Layout::Pairs { field } => {
            let pair_comparer = member(&member(v, field, modules, None).ok()?, "comparer", modules, None).ok()?;
            if runtime_type_of(&pair_comparer, modules)?.as_deref() != Some("System.Collections.Generic.SortedDictionary`2.KeyValuePairComparer") {
                return None;
            }
            runtime_type_of(&member(&pair_comparer, "keyComparer", modules, None).ok()?, modules)
        }
        _ => None,
    }
}

/// `c[key]` answered out of a keyed view (2026-10-25): `ConcurrentDictionary<K,V>` and
/// `SortedDictionary<K,V>`, by finding the child the view names by that key. `Ok(None)`
/// wherever that would not be the program's own lookup, and the caller asks the indexer as
/// it did before: a subclass (which may declare its own indexer), a key type whose
/// rendering is not exact, a comparer the program chose (`collections::lookup_rule`), a key
/// that does not convert to `TKey`, and a key not found under a comparer that might call a
/// differently spelt key equal. A key not found where the rule is exact is the indexer's
/// `KeyNotFoundException`; a walk that ends early is said, not taken for "not there".
pub fn view_lookup(v: &ComPtr<ICorDebugValue>, key: &collections::KeyArg, modules: &Modules) -> Result<Option<ComPtr<ICorDebugValue>>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return Ok(None);
    }
    let Some(outer) = own_type_name(&peeled, modules).and_then(|full| collections::layout_for(&full)) else { return Ok(None) };
    if !collections::looks_up_by_key(outer) {
        return Ok(None);
    }
    let Some(key_type) = crate::types::type_parameters(&peeled.ty).ok().and_then(|args| args.first().and_then(key_type)) else { return Ok(None) };
    let Some(comparer) = lookup_comparer(v, outer, modules) else { return Ok(None) };
    let Some(rule) = collections::lookup_rule(outer, key_type, comparer.as_deref()) else { return Ok(None) };
    let Some(key) = collections::convert_key(key, key_type) else { return Ok(None) };
    let target = key_rendering(&key);
    // A string read out of the program with a lone surrogate in it renders with U+FFFD, so
    // a target that has one could be any of several keys.
    if target.contains('\u{FFFD}') {
        return Ok(None);
    }
    let Some(view) = backing(&peeled, modules) else { return Ok(None) };
    let mut stopped = None;
    for found in crate::walked::elements(&view, modules, 0, view.count) {
        let element = match found {
            Ok(element) => element,
            Err(why) => {
                stopped.get_or_insert(why);
                continue;
            }
        };
        let rendered = element.key.as_ref().and_then(|k| describe(k, modules, None).ok()).filter(|d| matches!(d.expand, Expand::No)).map(|d| d.value);
        match rendered {
            Some(text) if text == target => return Ok(Some(element.value)),
            Some(_) => {}
            None => {
                stopped.get_or_insert_with(|| "a key could not be read".to_string());
            }
        }
    }
    if let Some(why) = stopped {
        return msg(format!("the key {target} was not found among the entries that could be read, and the rest could not be: {why}"));
    }
    match rule {
        collections::LookupRule::Exact => {
            let (exception, message) = collections::key_not_found(&key);
            Err(crate::walked::threw(exception, &message))
        }
        collections::LookupRule::FoundOnly => Ok(None),
    }
}

/// An element of an array value by flat position.
pub fn array_element(v: &ComPtr<ICorDebugValue>, index: u32, modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return Err(Error::null_reference());
    }
    let a = peeled.value.cast::<ICorDebugArrayValue>().map_err(|_| not_indexable(&peeled, modules))?;
    let mut n = 0u32;
    com_call!(a, GetCount, &mut n)?;
    if index >= n {
        return index_out_of_range();
    }
    Ok(com_get!(a, GetElementAtPosition => ICorDebugValue, index)?)
}

/// A member of a value by name: an instance field (an auto-property through its backing
/// field, `Nullable<T>`'s HasValue/Value through its fields), else a static field of the
/// value's type, searching the hierarchy. `frame` resolves thread- and context-relative
/// statics.
pub fn member(v: &ComPtr<ICorDebugValue>, name: &str, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> Result<ComPtr<ICorDebugValue>> {
    let peeled = peel(v)?;
    let mut et = 0u32;
    com_call!(peeled.ty, GetType, &mut et)?;
    if et == ELEMENT_TYPE_SZARRAY || et == ELEMENT_TYPE_ARRAY {
        return msg(format!("'{name}' is not a field of an array; only Length is supported in Phase 1"));
    }
    if et != ELEMENT_TYPE_CLASS && et != ELEMENT_TYPE_VALUETYPE && et != ELEMENT_TYPE_OBJECT {
        return msg(format!("'{name}': a value of type '{}' has no members", type_name(&peeled.ty, modules).unwrap_or_default()));
    }
    let backing = format!("<{name}>k__BackingField");
    let nullable_field = match name {
        "HasValue" => Some("hasValue"),
        "Value" => Some("value"),
        _ => None,
    };
    let object = if peeled.is_null { None } else { peeled.value.cast::<ICorDebugObjectValue>().ok() };
    let mut is_nullable = false;
    for (t, class, module_idx, token) in hierarchy(&peeled.ty, modules)? {
        let module = modules.get(module_idx).unwrap();
        if module.metadata.type_def_full_name(token).map(|n| n == "System.Nullable`1").unwrap_or(false) {
            is_nullable = true;
        }
        for fd in module.metadata.enum_fields(token)? {
            let f = module.metadata.field_props(fd)?;
            if f.attrs & fdLiteral != 0 {
                continue;
            }
            let wanted = f.name == name || f.name == backing || (is_nullable && nullable_field == Some(f.name.as_str()));
            if !wanted {
                continue;
            }
            if f.attrs & fdStatic != 0 {
                return static_field_value(&t, fd, frame);
            }
            let Some(object) = &object else {
                return Err(Error::null_reference());
            };
            // `Nullable<T>.Value` is its getter, not its field: with no value it throws the
            // runtime's InvalidOperationException (CoreLib `Nullable.cs`, `get_Value`), where
            // the field holds `T`'s zero. Until 2026-10-31 `noneInt.Value` answered that zero.
            if is_nullable && name == "Value" && f.name == "value" && le_u64(&read_generic(&field_by_name(object, module, token, "hasValue")?)?) == 0 {
                return Err(Error::no_value());
            }
            return Ok(com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), fd)?);
        }
    }
    let tname = type_name(&peeled.ty, modules).unwrap_or_default();
    msg(format!("'{tname}' does not contain a field named '{name}' (properties and methods are not evaluated in Phase 1)"))
}

/// A static field of a class by name, for an identifier that is neither a local nor a
/// member of `this` (a static method's own statics). Generic instantiations need an
/// `ICorDebugType`, which `ICorDebugClass2::GetParameterizedType` cannot give without the
/// arguments, so those fail with a message until the evaluator knows the frame's type.
pub fn static_of_class(class: &ComPtr<ICorDebugClass>, name: &str, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> Result<Option<Resolved>> {
    // C# lets a base class's static be named through a derived type (`Child.ParentStatic`),
    // so the search walks `extends`. A base in another module is a TypeRef, which this does
    // not resolve yet; the walk stops there.
    let mut class = class.clone();
    loop {
        let (module, token) = modules.for_class(&class)?;
        for fd in module.metadata.enum_fields(token)? {
            let f = module.metadata.field_props(fd)?;
            if f.attrs & fdStatic != 0 && f.attrs & fdLiteral == 0 && (f.name == name || display_field_name(&f.name) == name) {
                let frame_ptr = frame.map_or(std::ptr::null_mut(), |f| f.as_raw());
                let read = com_get!(class, GetStaticFieldValue => ICorDebugValue, fd, frame_ptr);
                note_static_read(|| funceval::Owner::Class(class.clone()), &read);
                let value = read.map_err(static_read_error)?;
                let may_be_uninitialised = uninitialised_static(module, token, &display_field_name(&f.name), &value);
                return Ok(Some(Resolved { value, may_be_uninitialised }));
            }
        }
        let extends = module.metadata.type_def_props(token)?.extends;
        if extends >> 24 != 0x02 || extends & 0x00ff_ffff == 0 {
            return Ok(None);
        }
        class = com_get!(module.raw, GetClassFromToken => ICorDebugClass, extends)?;
    }
}

/// A static field of an *instantiated* type, read through the type rather than the class:
/// `ICorDebugType::GetStaticFieldValue` is the generic-aware call, and
/// `TestGeneric<int, string>.static_i1` has no storage under the open class at all.
/// Bases come from `GetBase`, already instantiated, so the walk crosses a `TypeSpec` base
/// and an assembly boundary where `static_of_class`'s `extends` walk stops.
///
/// Answered with what the engine can say about it beyond the value, as
/// [`static_of_class`] answers: a static that reads as its default where the declaring type
/// declares a `.cctor` carries that doubt (`EVALUATOR.md` section 8 question 3), so a chain
/// through a type's static (`MethodCallTest2.member1.Calc2()`) grows a null dereference
/// into the doubt's sentence exactly as a chain through a bare static name does.
pub fn static_of_type(ty: &ComPtr<ICorDebugType>, name: &str, modules: &Modules, frame: Option<&ComPtr<ICorDebugFrame>>) -> Result<Option<Resolved>> {
    let mut current = Some(ty.clone());
    while let Some(t) = current {
        let Ok(class) = com_get!(t, GetClass => ICorDebugClass) else { return Ok(None) };
        let (module, token) = modules.for_class(&class)?;
        for fd in module.metadata.enum_fields(token)? {
            let f = module.metadata.field_props(fd)?;
            if f.attrs & fdStatic != 0 && f.attrs & fdLiteral == 0 && (f.name == name || display_field_name(&f.name) == name) {
                let value = static_field_value(&t, fd, frame)?;
                let may_be_uninitialised = uninitialised_static(module, token, &display_field_name(&f.name), &value);
                return Ok(Some(Resolved { value, may_be_uninitialised }));
            }
        }
        current = com_get!(t, GetBase => ICorDebugType).ok();
    }
    Ok(None)
}

/// Whether a type (or a base of it in the same module) declares a property or method of
/// this name: the difference between "that is Phase 3" and "no such name".
pub fn class_has_accessor(class: &ComPtr<ICorDebugClass>, name: &str, modules: &Modules) -> bool {
    let getter = format!("get_{name}");
    let mut class = class.clone();
    loop {
        let Ok((module, token)) = modules.for_class(&class) else { return false };
        if module.metadata.has_method(token, name) || module.metadata.has_method(token, &getter) {
            return true;
        }
        let Ok(props) = module.metadata.type_def_props(token) else { return false };
        if props.extends >> 24 != 0x02 || props.extends & 0x00ff_ffff == 0 {
            return false;
        }
        let Ok(base) = com_get!(module.raw, GetClassFromToken => ICorDebugClass, props.extends) else { return false };
        class = base;
    }
}

/// Every instance field of an object value, base classes included, with its value handle.
/// The compiler's own fields are included, under their raw names (an auto-property's
/// backing field under its property's): `frames.rs` reads a state machine's and a display
/// class's this way, to present `<>4__this` as `this` and a hoisted `<i>5__1` as `i`. The
/// variables tree's expansion of an object is `object_children`, which hides them.
pub fn instance_fields(v: &ComPtr<ICorDebugValue>, modules: &Modules) -> Result<Vec<(String, ComPtr<ICorDebugValue>)>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return Ok(Vec::new());
    }
    let Ok(object) = peeled.value.cast::<ICorDebugObjectValue>() else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for (_, class, module_idx, token) in hierarchy(&peeled.ty, modules)? {
        let module = modules.get(module_idx).unwrap();
        for fd in module.metadata.enum_fields(token)? {
            let f = module.metadata.field_props(fd)?;
            if f.attrs & fdStatic != 0 || f.attrs & fdLiteral != 0 {
                continue;
            }
            if let Ok(value) = com_get!(object, GetFieldValue => ICorDebugValue, class.as_raw(), fd) {
                out.push((display_field_name(&f.name), value));
            }
        }
    }
    Ok(out)
}

/// What Roslyn made a value's type for, when it made it for a lambda.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Closure {
    /// `<>c__DisplayClassN_M`: the environment a lambda captured. Its fields are the
    /// user's captured locals (by their own names), `<>4__this` for a captured `this`,
    /// and `CS$<>8__localsN` for an outer scope's environment.
    DisplayClass,
    /// `<>c`: the singleton that holds lambdas capturing nothing. No user state at all.
    LambdaCache,
}

/// Whether a value is a compiler-generated closure environment, by its type's name.
pub fn closure_kind(v: &ComPtr<ICorDebugValue>, modules: &Modules) -> Option<Closure> {
    let peeled = peel(v).ok()?;
    let mut et = 0u32;
    com_call!(peeled.ty, GetType, &mut et).ok()?;
    if et != ELEMENT_TYPE_CLASS && et != ELEMENT_TYPE_VALUETYPE {
        return None;
    }
    let class = com_get!(peeled.ty, GetClass => ICorDebugClass).ok()?;
    let (module, token) = modules.for_class(&class).ok()?;
    let name = module.metadata.type_def_props(token).ok()?.name;
    if name.starts_with("<>c__DisplayClass") {
        Some(Closure::DisplayClass)
    } else if name == "<>c" {
        Some(Closure::LambdaCache)
    } else {
        None
    }
}

/// `<Amount>k__BackingField` is how the compiler stores the auto-property `Amount`; show it
/// under the name the source uses. Every other name is its own.
pub fn display_field_name(name: &str) -> String {
    match name.strip_prefix('<').and_then(|r| r.strip_suffix(">k__BackingField")) {
        Some(prop) => prop.to_string(),
        None => name.to_string(),
    }
}

/// An element of an array by per-dimension indices (`grid[1, 2]`).
pub fn array_element_at(v: &ComPtr<ICorDebugValue>, indices: &[u32], modules: &Modules) -> Result<ComPtr<ICorDebugValue>> {
    let peeled = peel(v)?;
    if peeled.is_null {
        return Err(Error::null_reference());
    }
    let a = peeled.value.cast::<ICorDebugArrayValue>().map_err(|_| not_indexable(&peeled, modules))?;
    let mut rank = 0u32;
    com_call!(a, GetRank, &mut rank)?;
    if rank as usize != indices.len() {
        return msg(format!("Wrong number of indices inside []; expected {rank}"));
    }
    let mut dims = vec![0u32; rank as usize];
    com_call!(a, GetDimensions, rank, dims.as_mut_ptr())?;
    let mut has_base = 0i32;
    let _ = com_call!(a, HasBaseIndicies, &mut has_base);
    let mut bases = vec![0u32; rank as usize];
    if has_base != 0 {
        let _ = com_call!(a, GetBaseIndicies, rank, bases.as_mut_ptr());
    }
    for ((i, d), b) in indices.iter().zip(&dims).zip(&bases) {
        if *i < *b || *i - *b >= *d {
            return index_out_of_range();
        }
    }
    Ok(com_get!(a, GetElement => ICorDebugValue, rank, indices.as_ptr())?)
}

// ---------------------------------------------------------------- assignment

/// Whether a write target holds a string -- a `string`, or an `object` a string converts to
/// -- so that assigning a string the program does not hold makes one first (step 5).
pub(crate) fn holds_string(target: &ComPtr<ICorDebugValue>) -> bool {
    let mut et = 0u32;
    com_call!(target, GetType, &mut et).is_ok() && matches!(et, ELEMENT_TYPE_STRING | ELEMENT_TYPE_OBJECT)
}

/// Point a reference at an object the request made in the program (step 5: a new string),
/// the way `assign` writes `null`: `ICorDebugReferenceValue::SetValue` with its address.
pub(crate) fn assign_object(target: &ComPtr<ICorDebugValue>, object: &ComPtr<ICorDebugHandleValue>) -> Result<()> {
    let reference = target.cast::<ICorDebugReferenceValue>().map_err(|_| crate::Error::Message("the target is not an assignable reference".into()))?;
    let made = object.cast::<ICorDebugReferenceValue>()?;
    let mut address = 0u64;
    com_call!(made, GetValue, &mut address)?;
    Ok(com_call!(reference, SetValue, address)?)
}

/// Assign `text` (a C# literal) to a value in place. Primitives, enums, `Nullable<T>` and
/// `null` are written with `ICorDebugGenericValue::SetValue` / `ICorDebugReferenceValue::
/// SetValue`. A string needs a new object in the debuggee (`ICorDebugEval::NewString`, a
/// func-eval) and an object reference needs an expression evaluator; both are refused with
/// that reason until Phase 3. Every refusal says why: an empty `message` is the failure
/// `difftest/README.md` records against netcoredbg on this surface.
pub fn assign(v: &ComPtr<ICorDebugValue>, text: &str, modules: &Modules) -> Result<()> {
    let text = text.trim();
    let peeled = peel(v)?;
    // A primitive by its class as well as by its element type: a static of
    // `TestGeneric<int, string>` reached through the type this engine built arrives typed
    // `VALUETYPE` of `System.Int32`, and refusing to assign `777` to it as "a struct" was
    // the recorded wrong answer. Enums stay enums here: `enum_literal_bytes` wants the
    // names, so the underlying-type mapping is left to the interpreter's path.
    let mut et = 0u32;
    com_call!(peeled.ty, GetType, &mut et)?;
    if et == ELEMENT_TYPE_VALUETYPE {
        if let Ok(class) = com_get!(peeled.ty, GetClass => ICorDebugClass) {
            if let Ok((module, token)) = modules.for_class(&class) {
                if let Ok(full) = module.metadata.type_def_full_name(token) {
                    if let Some(primitive) = crate::types::primitive_element_type(&full) {
                        et = primitive;
                    }
                }
            }
        }
    }
    let tname = type_name(&peeled.ty, modules).unwrap_or_default();

    if is_primitive(et) {
        let mut size = 0u32;
        com_call!(peeled.value, GetSize, &mut size)?;
        let bytes = literal_bytes(text, et, size as usize, &tname)?;
        return write_generic(&peeled.value, &bytes);
    }
    match et {
        ELEMENT_TYPE_STRING if text.starts_with('"') => Err(crate::Error::Unsupported(
            "assigning a string needs a new string object in the debuggee (ICorDebugEval::NewString, a func-eval), which is Phase 3; only null can be assigned to a string yet".into(),
        )),
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY if text != "null" && !text.starts_with('"') => {
            Err(crate::Error::Message(format!("cannot convert '{text}' to '{tname}'")))
        }
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY => {
            let reference = v.cast::<ICorDebugReferenceValue>().map_err(|_| crate::Error::Message(format!("'{tname}' is not an assignable reference")))?;
            if text == "null" {
                return Ok(com_call!(reference, SetValue, 0)?);
            }
            if et == ELEMENT_TYPE_STRING {
                return Err(crate::Error::Unsupported(
                    "assigning a string needs a new string object in the debuggee (ICorDebugEval::NewString, a func-eval), which is Phase 3; only null can be assigned to a string yet".into(),
                ));
            }
            Err(crate::Error::Unsupported(format!(
                "assigning to a '{tname}' reference needs an expression evaluator to produce the new object (Phase 3); only null can be assigned yet"
            )))
        }
        ELEMENT_TYPE_VALUETYPE => {
            let class = com_get!(peeled.ty, GetClass => ICorDebugClass)?;
            let (module, token) = modules.for_class(&class)?;
            let full = module.metadata.type_def_full_name(token)?;
            if is_enum(module, token)? {
                let raw = read_generic(&peeled.value)?;
                let bytes = enum_literal_bytes(text, module, token, raw.len())?;
                return write_generic(&peeled.value, &bytes);
            }
            if full == "System.Decimal" {
                let object = peeled.value.cast::<ICorDebugObjectValue>()?;
                return decimal_assign(&object, module, token, text);
            }
            if full == "System.Nullable`1" {
                let object = peeled.value.cast::<ICorDebugObjectValue>()?;
                let has = field_by_name(&object, module, token, "hasValue")?;
                if text == "null" {
                    return write_generic(&has, &[0]);
                }
                let inner = field_by_name(&object, module, token, "value")?;
                assign(&inner, text, modules)?;
                return write_generic(&has, &[1]);
            }
            Err(crate::Error::Unsupported(format!("'{tname}' is a struct; assign its fields individually (whole-struct assignment is Phase 3)")))
        }
        _ => Err(crate::Error::Unsupported(format!("a value of type '{tname}' cannot be assigned"))),
    }
}

fn write_generic(v: &ComPtr<ICorDebugValue>, bytes: &[u8]) -> Result<()> {
    let g = v.cast::<ICorDebugGenericValue>()?;
    let mut size = 0u32;
    com_call!(v, GetSize, &mut size)?;
    let mut buf = vec![0u8; size as usize];
    let n = bytes.len().min(buf.len());
    buf[..n].copy_from_slice(&bytes[..n]);
    Ok(com_call!(g, SetValue, buf.as_mut_ptr() as *mut _)?)
}

#[allow(dead_code)]
fn strip_numeric_suffix(text: &str) -> &str {
    let mut end = text.len();
    while end > 0 && matches!(text.as_bytes()[end - 1], b'u' | b'U' | b'l' | b'L' | b'f' | b'F' | b'd' | b'D' | b'm' | b'M') {
        end -= 1;
    }
    // A bare `0x...` hex literal ending in d/f is a digit, not a suffix.
    let head = &text[..end];
    if head.starts_with("0x") || head.starts_with("0X") || head.starts_with("-0x") {
        return text.trim_end_matches(['u', 'U', 'l', 'L']);
    }
    head
}

fn parse_integer(text: &str) -> Option<i128> {
    let t = strip_numeric_suffix(text).replace('_', "");
    let (neg, body) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.as_str()),
    };
    let value = if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        i128::from_str_radix(hex, 16).ok()?
    } else if let Some(bin) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B")) {
        i128::from_str_radix(bin, 2).ok()?
    } else {
        body.parse::<i128>().ok()?
    };
    Some(if neg { -value } else { value })
}

fn parse_char(text: &str) -> Option<char> {
    let inner = text.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut chars = inner.chars();
    let first = chars.next()?;
    if first != '\\' {
        return if chars.next().is_none() { Some(first) } else { None };
    }
    let rest: String = chars.collect();
    Some(match rest.as_str() {
        "n" => '\n',
        "r" => '\r',
        "t" => '\t',
        "0" => '\0',
        "\\" => '\\',
        "'" => '\'',
        "\"" => '"',
        "a" => '\u{7}',
        "b" => '\u{8}',
        "f" => '\u{c}',
        "v" => '\u{b}',
        s if s.starts_with('u') && s.len() == 5 => char::from_u32(u32::from_str_radix(&s[1..], 16).ok()?)?,
        s if s.starts_with('x') => char::from_u32(u32::from_str_radix(&s[1..], 16).ok()?)?,
        _ => return None,
    })
}

/// A C# literal, classified the way the compiler classifies it, so that assignment can
/// follow the language's implicit conversions instead of accepting anything that parses.
/// The type C# gives an integer literal: `305` is an int (or long if it does not fit),
/// `305u` a uint, `305L` a long, `305ul` a ulong. It decides where the constant may go.
#[derive(Clone, Copy, PartialEq)]
enum IntKind {
    Plain,
    U,
    L,
    UL,
}

enum Literal {
    Int(i128, IntKind),
    Float(f64),
    Double(f64),
    Decimal,
    Char(char),
    Bool(bool),
    Str,
    Null,
    Unknown,
}

fn classify_literal(text: &str) -> Literal {
    match text {
        "true" => return Literal::Bool(true),
        "false" => return Literal::Bool(false),
        "null" => return Literal::Null,
        _ => {}
    }
    if text.starts_with('"') {
        return Literal::Str;
    }
    if text.starts_with('\'') {
        return parse_char(text).map_or(Literal::Unknown, Literal::Char);
    }
    let lower = text.to_ascii_lowercase();
    let hex = lower.starts_with("0x") || lower.starts_with("-0x");
    if !hex {
        if lower.ends_with('m') {
            return Literal::Decimal;
        }
        if lower.ends_with('f') {
            return lower[..lower.len() - 1].parse::<f32>().map_or(Literal::Unknown, |f| Literal::Float(f as f64));
        }
        if lower.ends_with('d') {
            return lower[..lower.len() - 1].parse::<f64>().map_or(Literal::Unknown, Literal::Double);
        }
        if lower.contains('.') || lower.contains('e') {
            return lower.parse::<f64>().map_or(Literal::Unknown, Literal::Double);
        }
    }
    // The trailing letters are the suffix; in a hex literal only `u`/`l` can be one,
    // since the digits themselves may be letters.
    let suffix: String = lower
        .chars()
        .rev()
        .take_while(|c| if hex { *c == 'u' || *c == 'l' } else { c.is_ascii_alphabetic() })
        .collect::<Vec<char>>()
        .into_iter()
        .rev()
        .collect();
    let kind = match suffix.as_str() {
        "" => IntKind::Plain,
        "u" => IntKind::U,
        "l" => IntKind::L,
        "ul" | "lu" => IntKind::UL,
        _ => return Literal::Unknown,
    };
    parse_integer(text).map_or(Literal::Unknown, |v| Literal::Int(v, kind))
}

/// The C# type of a literal (2.4.4) and, for an `int` constant, its value (10.2.11 converts
/// one to a narrower integral type it fits in). An unsuffixed integer is the first of `int`,
/// `uint`, `long`, `ulong` that holds it; `u` the first of `uint`, `ulong`; `l` of `long`,
/// `ulong`. `None` for `null` and anything that is not a literal.
pub(crate) fn literal_type(text: &str) -> Option<(&'static str, Option<i128>)> {
    let fits = |v: i128, lo: i128, hi: i128| (lo..=hi).contains(&v);
    Some(match classify_literal(text.trim()) {
        Literal::Int(v, kind) => {
            let name = match kind {
                IntKind::Plain if fits(v, i32::MIN.into(), i32::MAX.into()) => return Some(("int", Some(v))),
                IntKind::Plain | IntKind::U if fits(v, 0, u32::MAX.into()) => "uint",
                IntKind::Plain | IntKind::L if fits(v, i64::MIN.into(), i64::MAX.into()) => "long",
                _ => "ulong",
            };
            (name, None)
        }
        Literal::Float(_) => ("float", None),
        Literal::Double(_) => ("double", None),
        Literal::Decimal => ("decimal", None),
        Literal::Char(_) => ("char", None),
        Literal::Bool(_) => ("bool", None),
        Literal::Str => ("string", None),
        Literal::Null | Literal::Unknown => return None,
    })
}

/// Write a `decimal` literal (or an integer or char one, which converts implicitly) into a
/// boxed `System.Decimal` the program made: the box's struct, `ICorDebugBoxValue::GetObject`.
pub(crate) fn decimal_into_box(boxed: &ComPtr<ICorDebugValue>, text: &str, modules: &Modules) -> Result<()> {
    let peeled = peel(boxed)?;
    let class = com_get!(peeled.ty, GetClass => ICorDebugClass)?;
    let (module, token) = modules.for_class(&class)?;
    let object = peeled.value.cast::<ICorDebugObjectValue>()?;
    decimal_assign(&object, module, token, text)
}

/// Can an integer literal of `kind` and value `v` be assigned to an integral type whose
/// range is `[min, max]` and which is `signed`? C# 10.2.3 and 10.2.11: an int constant
/// converts to any integral type it fits in; a uint to long/ulong (and uint); a long to
/// long, and to ulong when not negative; a ulong only to ulong.
fn int_literal_fits(v: i128, kind: IntKind, min: i128, max: i128, signed: bool, bits: u32) -> bool {
    if v < min || v > max {
        return false;
    }
    match kind {
        IntKind::Plain => true,
        IntKind::U => bits >= 64 || (bits == 32 && !signed),
        IntKind::L => bits >= 64 && (signed || v >= 0),
        IntKind::UL => bits >= 64 && !signed,
    }
}

/// The little-endian bytes of a C# literal for a primitive of the given element type,
/// under C#'s implicit conversions: an integer constant converts to any integral type it
/// fits in and to any real type; a char converts to ushort and wider (not to byte, sbyte or
/// short); a float converts to double; a double or decimal converts to nothing narrower.
fn literal_bytes(text: &str, et: u32, size: usize, tname: &str) -> Result<Vec<u8>> {
    let lit = classify_literal(text);
    let bad = || crate::Error::Message(format!("cannot convert '{text}' to '{tname}'"));
    let range = |v: i128, min: i128, max: i128| -> Result<i128> {
        if v < min || v > max {
            Err(crate::Error::Message(format!("'{text}' is outside the range of '{tname}'")))
        } else {
            Ok(v)
        }
    };
    // An integral target: an integer constant whose own type converts and whose value is
    // in range, or (for ushort and wider) a char.
    let integral = |min: i128, max: i128, char_ok: bool, signed: bool, bits: u32| -> Result<i128> {
        match lit {
            Literal::Int(v, kind) => {
                if int_literal_fits(v, kind, min, max, signed, bits) {
                    Ok(v)
                } else if v < min || v > max {
                    range(v, min, max)
                } else {
                    Err(bad())
                }
            }
            Literal::Char(c) if char_ok => range(c as i128, min, max),
            _ => Err(bad()),
        }
    };
    Ok(match et {
        ELEMENT_TYPE_BOOLEAN => match lit {
            Literal::Bool(b) => vec![u8::from(b)],
            _ => return Err(bad()),
        },
        ELEMENT_TYPE_CHAR => match lit {
            Literal::Char(c) => (c as u32 as u16).to_le_bytes().to_vec(),
            _ => return Err(bad()),
        },
        ELEMENT_TYPE_I1 => (integral(i8::MIN as i128, i8::MAX as i128, false, true, 8)? as i8).to_le_bytes().to_vec(),
        ELEMENT_TYPE_U1 => (integral(0, u8::MAX as i128, false, false, 8)? as u8).to_le_bytes().to_vec(),
        ELEMENT_TYPE_I2 => (integral(i16::MIN as i128, i16::MAX as i128, false, true, 16)? as i16).to_le_bytes().to_vec(),
        ELEMENT_TYPE_U2 => (integral(0, u16::MAX as i128, true, false, 16)? as u16).to_le_bytes().to_vec(),
        ELEMENT_TYPE_I4 => (integral(i32::MIN as i128, i32::MAX as i128, true, true, 32)? as i32).to_le_bytes().to_vec(),
        ELEMENT_TYPE_U4 => (integral(0, u32::MAX as i128, true, false, 32)? as u32).to_le_bytes().to_vec(),
        ELEMENT_TYPE_I8 => (integral(i64::MIN as i128, i64::MAX as i128, true, true, 64)? as i64).to_le_bytes().to_vec(),
        ELEMENT_TYPE_U8 => (integral(0, u64::MAX as i128, true, false, 64)? as u64).to_le_bytes().to_vec(),
        ELEMENT_TYPE_I => {
            let v = if size == 4 { integral(i32::MIN as i128, i32::MAX as i128, true, true, 32)? } else { integral(i64::MIN as i128, i64::MAX as i128, true, true, 64)? };
            (v as i64).to_le_bytes()[..size].to_vec()
        }
        ELEMENT_TYPE_U => {
            let v = if size == 4 { integral(0, u32::MAX as i128, true, false, 32)? } else { integral(0, u64::MAX as i128, true, false, 64)? };
            (v as u64).to_le_bytes()[..size].to_vec()
        }
        ELEMENT_TYPE_R4 => match lit {
            Literal::Int(v, _) => (v as f32).to_le_bytes().to_vec(),
            Literal::Char(c) => (c as u32 as f32).to_le_bytes().to_vec(),
            Literal::Float(f) => (f as f32).to_le_bytes().to_vec(),
            _ => return Err(bad()),
        },
        ELEMENT_TYPE_R8 => match lit {
            Literal::Int(v, _) => (v as f64).to_le_bytes().to_vec(),
            Literal::Char(c) => (c as u32 as f64).to_le_bytes().to_vec(),
            Literal::Float(f) | Literal::Double(f) => f.to_le_bytes().to_vec(),
            _ => return Err(bad()),
        },
        _ => return Err(bad()),
    })
}

/// `System.Decimal` from an integer or decimal literal (the only implicit conversions to
/// decimal a constant has): `_flags` carries the sign and scale, `_hi32` and `_lo64` the
/// 96-bit magnitude.
fn decimal_assign(object: &ComPtr<ICorDebugObjectValue>, module: &Module, token: u32, text: &str) -> Result<()> {
    let bad = || crate::Error::Message(format!("cannot convert '{text}' to 'decimal'"));
    let owned;
    let body: &str = match classify_literal(text.trim()) {
        Literal::Int(v, _) => {
            owned = v.to_string();
            &owned
        }
        Literal::Char(c) => {
            owned = (c as u32).to_string();
            &owned
        }
        Literal::Decimal => text.trim().trim_end_matches(['m', 'M']),
        _ => return Err(bad()),
    };
    let (negative, digits) = match body.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, body),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit() || c == '.') || digits.matches('.').count() > 1 {
        return Err(bad());
    }
    let scale = digits.find('.').map_or(0, |i| digits.len() - i - 1);
    let magnitude: u128 = digits.replace('.', "").parse().map_err(|_| bad())?;
    if scale > 28 || magnitude >= 1u128 << 96 {
        return Err(bad());
    }
    let flags: u32 = ((scale as u32) << 16) | if negative { 0x8000_0000 } else { 0 };
    write_generic(&field_by_name(object, module, token, "_flags")?, &flags.to_le_bytes())?;
    write_generic(&field_by_name(object, module, token, "_hi32")?, &((magnitude >> 64) as u32).to_le_bytes())?;
    write_generic(&field_by_name(object, module, token, "_lo64")?, &(magnitude as u64).to_le_bytes())
}

/// An enum literal: a member name, `A | B`, or a number, as the underlying integer.
fn enum_literal_bytes(text: &str, module: &Module, token: u32, size: usize) -> Result<Vec<u8>> {
    let mut names: Vec<(u64, String)> = Vec::new();
    for fd in module.metadata.enum_fields(token)? {
        let f = module.metadata.field_props(fd)?;
        if f.attrs & fdLiteral != 0 {
            if let Some((_, bytes)) = f.constant {
                names.push((le_u64(&bytes) & mask(size), f.name));
            }
        }
    }
    let mut value: u64 = 0;
    for part in text.split('|').map(str::trim) {
        let part = part.rsplit('.').next().unwrap_or(part);
        if let Some((v, _)) = names.iter().find(|(_, n)| n == part) {
            value |= v;
        } else if let Some(n) = parse_integer(part) {
            value |= (n as u64) & mask(size);
        } else {
            let tname = module.metadata.type_def_full_name(token).unwrap_or_default();
            return msg(format!("'{part}' is not a member of '{tname}'"));
        }
    }
    Ok(value.to_le_bytes()[..size.min(8)].to_vec())
}



/// Is `text` a C# literal (or `null`)? Anything else is an expression to evaluate.
pub fn is_literal(text: &str) -> bool {
    !matches!(classify_literal(text.trim()), Literal::Unknown)
}

/// Assign the value of another variable or expression: a primitive is converted under the
/// implicit numeric conversions and written; an object reference is retargeted (the type
/// must be the target's, or the target `object`); a struct is refused until Phase 3.
pub fn assign_from(target: &ComPtr<ICorDebugValue>, source: &ComPtr<ICorDebugValue>, modules: &Modules) -> Result<()> {
    let t = peel(target)?;
    let s = peel(source)?;
    let mut tet = 0u32;
    com_call!(t.ty, GetType, &mut tet)?;
    let mut set = 0u32;
    com_call!(s.ty, GetType, &mut set)?;
    let tname = type_name(&t.ty, modules).unwrap_or_default();
    let sname = type_name(&s.ty, modules).unwrap_or_default();
    let bad = || crate::Error::Message(format!("cannot convert '{sname}' to '{tname}'"));

    if is_primitive(tet) {
        if !is_primitive(set) || !implicit_numeric(set, tet) {
            return Err(bad());
        }
        if tet == set {
            return write_generic(&t.value, &read_generic(&s.value)?);
        }
        // Widening, by value: an integral source is exact in the wider type; a float
        // source widens to double as the float's own value.
        let raw = read_generic(&s.value)?;
        let mut size = 0u32;
        com_call!(t.value, GetSize, &mut size)?;
        let size = size as usize;
        let bytes: Vec<u8> = match (set, tet) {
            (ELEMENT_TYPE_R4, ELEMENT_TYPE_R8) => (f32::from_le_bytes(raw[..4].try_into().unwrap()) as f64).to_le_bytes().to_vec(),
            (_, ELEMENT_TYPE_R4) => (integral_value(&raw, set) as f32).to_le_bytes().to_vec(),
            (_, ELEMENT_TYPE_R8) => (integral_value(&raw, set) as f64).to_le_bytes().to_vec(),
            _ => {
                let v = integral_value(&raw, set);
                (v as i128).to_le_bytes()[..size].to_vec()
            }
        };
        return write_generic(&t.value, &bytes);
    }
    match tet {
        ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY => {
            let target_ref = target.cast::<ICorDebugReferenceValue>().map_err(|_| crate::Error::Message(format!("'{tname}' is not an assignable reference")))?;
            if s.is_null {
                return Ok(com_call!(target_ref, SetValue, 0)?);
            }
            let source_ref = source.cast::<ICorDebugReferenceValue>().map_err(|_| bad())?;
            if tet != ELEMENT_TYPE_OBJECT && tname != sname {
                return Err(bad());
            }
            let mut address = 0u64;
            com_call!(source_ref, GetValue, &mut address)?;
            Ok(com_call!(target_ref, SetValue, address)?)
        }
        ELEMENT_TYPE_VALUETYPE if tname == sname => {
            // Same struct type: copy the bytes.
            let bytes = read_generic(&s.value)?;
            write_generic(&t.value, &bytes)
        }
        ELEMENT_TYPE_VALUETYPE if tname == "decimal" && is_primitive(set) && !matches!(set, ELEMENT_TYPE_R4 | ELEMENT_TYPE_R8 | ELEMENT_TYPE_BOOLEAN) => {
            // An integral or char variable converts to decimal implicitly.
            let class = com_get!(t.ty, GetClass => ICorDebugClass)?;
            let (module, token) = modules.for_class(&class)?;
            let object = t.value.cast::<ICorDebugObjectValue>()?;
            let text = match primitive_text(&s.value, set)? {
                v if set == ELEMENT_TYPE_CHAR => v.split_once(' ').map_or(v.clone(), |(n, _)| n.to_string()),
                v => v,
            };
            decimal_assign(&object, module, token, &text)
        }
        ELEMENT_TYPE_VALUETYPE if tname.ends_with('?') => {
            // Nullable<T>: a null clears it; anything else is an implicit conversion to T,
            // lifted (C# 10.2.6).
            let class = com_get!(t.ty, GetClass => ICorDebugClass)?;
            let (module, token) = modules.for_class(&class)?;
            let object = t.value.cast::<ICorDebugObjectValue>()?;
            let has = field_by_name(&object, module, token, "hasValue")?;
            if s.is_null {
                return write_generic(&has, &[0]);
            }
            let inner = field_by_name(&object, module, token, "value")?;
            assign_from(&inner, source, modules)?;
            write_generic(&has, &[1])
        }
        _ => Err(crate::Error::Unsupported(format!("assigning a '{sname}' to a '{tname}' needs an expression evaluator (Phase 3)"))),
    }
}

/// C# 10.2.3, the implicit numeric conversions between primitive types (plus identity).
pub(crate) fn implicit_numeric(from: u32, to: u32) -> bool {
    use icordebug::*;
    if from == to {
        return true;
    }
    let ok: &[u32] = match from {
        ELEMENT_TYPE_I1 => &[ELEMENT_TYPE_I2, ELEMENT_TYPE_I4, ELEMENT_TYPE_I8, ELEMENT_TYPE_R4, ELEMENT_TYPE_R8, ELEMENT_TYPE_I],
        ELEMENT_TYPE_U1 => &[ELEMENT_TYPE_I2, ELEMENT_TYPE_U2, ELEMENT_TYPE_I4, ELEMENT_TYPE_U4, ELEMENT_TYPE_I8, ELEMENT_TYPE_U8, ELEMENT_TYPE_R4, ELEMENT_TYPE_R8, ELEMENT_TYPE_I, ELEMENT_TYPE_U],
        ELEMENT_TYPE_I2 => &[ELEMENT_TYPE_I4, ELEMENT_TYPE_I8, ELEMENT_TYPE_R4, ELEMENT_TYPE_R8, ELEMENT_TYPE_I],
        ELEMENT_TYPE_U2 => &[ELEMENT_TYPE_I4, ELEMENT_TYPE_U4, ELEMENT_TYPE_I8, ELEMENT_TYPE_U8, ELEMENT_TYPE_R4, ELEMENT_TYPE_R8, ELEMENT_TYPE_I, ELEMENT_TYPE_U],
        ELEMENT_TYPE_I4 => &[ELEMENT_TYPE_I8, ELEMENT_TYPE_R4, ELEMENT_TYPE_R8, ELEMENT_TYPE_I],
        ELEMENT_TYPE_U4 => &[ELEMENT_TYPE_I8, ELEMENT_TYPE_U8, ELEMENT_TYPE_R4, ELEMENT_TYPE_R8, ELEMENT_TYPE_U],
        ELEMENT_TYPE_I8 => &[ELEMENT_TYPE_R4, ELEMENT_TYPE_R8],
        ELEMENT_TYPE_U8 => &[ELEMENT_TYPE_R4, ELEMENT_TYPE_R8],
        ELEMENT_TYPE_CHAR => &[ELEMENT_TYPE_U2, ELEMENT_TYPE_I4, ELEMENT_TYPE_U4, ELEMENT_TYPE_I8, ELEMENT_TYPE_U8, ELEMENT_TYPE_R4, ELEMENT_TYPE_R8, ELEMENT_TYPE_I, ELEMENT_TYPE_U],
        ELEMENT_TYPE_R4 => &[ELEMENT_TYPE_R8],
        ELEMENT_TYPE_I => &[ELEMENT_TYPE_I8, ELEMENT_TYPE_R4, ELEMENT_TYPE_R8],
        ELEMENT_TYPE_U => &[ELEMENT_TYPE_U8, ELEMENT_TYPE_R4, ELEMENT_TYPE_R8],
        _ => &[],
    };
    ok.contains(&to)
}

/// The numeric value of an integral or char primitive, sign-extended where signed.
fn integral_value(raw: &[u8], et: u32) -> i128 {
    match et {
        ELEMENT_TYPE_I1 | ELEMENT_TYPE_I2 | ELEMENT_TYPE_I4 | ELEMENT_TYPE_I8 | ELEMENT_TYPE_I => le_i64(raw) as i128,
        _ => le_u64(raw) as i128,
    }
}

#[cfg(test)]
mod tests {
    /// The layout rule, case by case; `tests/primitives.rs` checks the same function
    /// against Roslyn's text for every float and double constant in its corpus.
    #[test]
    fn float_text_lays_digits_out_as_corelib_does() {
        let d = |x: f64| super::float_text(x, false);
        let f = |x: f32| super::float_text(f64::from(x), true);
        // The two that were found wrong: hundreds of digits where C# writes an exponent.
        assert_eq!(d(f64::MAX), "1.7976931348623157E+308");
        assert_eq!(d(f64::MIN), "-1.7976931348623157E+308");
        assert_eq!(d(4.9E-324), "5E-324");
        assert_eq!(d(1e300), "1E+300");
        // The switch is at 17 digits before the point for a double, not 15 as in .NET
        // Framework: `Math.Max(number.DigitsCount, MaxRoundTripDigits)`.
        assert_eq!(d(1e15), "1000000000000000");
        assert_eq!(d(1e16), "10000000000000000");
        assert_eq!(d(1e17), "1E+17");
        assert_eq!(d(12345678901234567.0), "12345678901234568");
        assert_eq!(d(123456789012345678.0), "1.2345678901234568E+17");
        assert_eq!(d(9223372036854775807.0), "9.223372036854776E+18");
        // Small: three leading zeros after the point are written, four are not.
        assert_eq!(d(1e-4), "0.0001");
        assert_eq!(d(0.00012345), "0.00012345");
        assert_eq!(d(1e-5), "1E-05");
        assert_eq!(d(0.000012345), "1.2345E-05");
        // Ordinary values are unchanged.
        assert_eq!(d(1.5), "1.5");
        assert_eq!(d(100.0), "100");
        assert_eq!(d(-60.0), "-60");
        assert_eq!(d(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(d(0.0), "0");
        assert_eq!(d(-0.0), "-0");
        assert_eq!(d(f64::NAN), "NaN");
        assert_eq!(d(f64::INFINITY), "∞");
        assert_eq!(d(f64::NEG_INFINITY), "-∞");
        // A float switches at 9 digits and keeps its own shortest digits.
        assert_eq!(f(1e8), "100000000");
        assert_eq!(f(1e9), "1E+09");
        assert_eq!(f(2147483647.0), "2.1474836E+09");
        assert_eq!(f(4000000000.0), "4E+09");
        assert_eq!(f(f32::MAX), "3.4028235E+38");
        assert_eq!(f(f32::EPSILON), "1.1920929E-07");
        assert_eq!(f(9.9), "9.9");
        assert_eq!(f(310.1), "310.1");
        assert_eq!(f(1e-5), "1E-05");
    }

    #[test]
    fn flags_text_orders_by_value_and_prefers_combined_members() {
        let n = |v: u64, s: &str| (v, s.to_string());
        // nc-enum's enum3: declared append, write, read; rendered ascending.
        let e3 = [n(4, "append"), n(2, "write"), n(1, "read")];
        assert_eq!(super::flags_text(7, &e3).as_deref(), Some("read | write | append"));
        assert_eq!(super::flags_text(5, &e3).as_deref(), Some("read | append"));
        assert_eq!(super::flags_text(8, &e3), None);
        assert_eq!(super::flags_text(9, &e3), None);
        // A combined member covers its bits, as Enum.ToString has it.
        let rw = [n(1, "Read"), n(2, "Write"), n(3, "ReadWrite"), n(4, "Exec")];
        assert_eq!(super::flags_text(3, &rw).as_deref(), Some("ReadWrite"));
        assert_eq!(super::flags_text(7, &rw).as_deref(), Some("ReadWrite | Exec"));
        assert_eq!(super::flags_text(5, &rw).as_deref(), Some("Read | Exec"));
    }

    #[test]
    fn a_path_is_spelled_as_csharp_or_not_at_all() {
        use super::Source;
        let local = |name: &str| Source::Local { frame: 0, name: name.into() };
        let member = |parent: Source, name: &str| Source::Member { parent: Box::new(parent), name: name.into() };
        let element = |parent: Source, indices: Vec<u32>| Source::Element { parent: Box::new(parent), indices };
        assert_eq!(local("count").evaluate_name().as_deref(), Some("count"));
        assert_eq!(local("$exception").evaluate_name().as_deref(), Some("$exception"));
        assert_eq!(local("Program.Twice returned").evaluate_name(), None);
        assert_eq!(member(local("point"), "X").evaluate_name().as_deref(), Some("point.X"));
        assert_eq!(element(member(local("list"), "_items"), vec![2]).evaluate_name().as_deref(), Some("list._items[2]"));
        assert_eq!(element(local("grid"), vec![1, 2]).evaluate_name().as_deref(), Some("grid[1, 2]"));
        let sum = Source::Expression { frame: 0, expression: "a + b".into() };
        assert_eq!(member(sum, "X").evaluate_name().as_deref(), Some("(a + b).X"));
        let chain = Source::Expression { frame: 0, expression: "a.b[1]".into() };
        assert_eq!(member(chain, "X").evaluate_name().as_deref(), Some("a.b[1].X"));
        let proxied = Source::Proxy { parent: Box::new(local("bag")) };
        assert_eq!(member(proxied, "Items").evaluate_name(), None);
        let walk = |steps| Source::Walk { parent: Box::new(member(local("linked"), "head")), field: "next".into(), steps };
        assert_eq!(member(walk(2), "item").evaluate_name().as_deref(), Some("linked.head.next.next.item"));
        assert_eq!(member(walk(super::MAX_SPELLED_WALK + 1), "item").evaluate_name(), None);
        assert_eq!(member(local("x"), "<i>5__1").evaluate_name(), None);
        assert_eq!(member(local("node"), "<Left>k__BackingField").evaluate_name().as_deref(), Some("node.Left"));
    }
}
