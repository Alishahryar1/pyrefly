/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::fmt;
use std::mem;
use std::mem::Discriminant;

use pyrefly_graph::index::Idx;
use pyrefly_python::ast::Ast;
use pyrefly_python::module::Module;
use pyrefly_python::short_identifier::ShortIdentifier;
use pyrefly_types::facet::UnresolvedFacetChain;
use pyrefly_types::facet::UnresolvedFacetKind;
use pyrefly_types::type_info::JoinStyle;
use pyrefly_types::types::Type;
use pyrefly_util::assert_words;
use pyrefly_util::display::DisplayWith;
use pyrefly_util::display::DisplayWithCtx;
use pyrefly_util::display::commas_iter;
use pyrefly_util::prelude::SliceExt;
use ruff_python_ast::Arguments;
use ruff_python_ast::BoolOp;
use ruff_python_ast::CmpOp;
use ruff_python_ast::Expr;
use ruff_python_ast::ExprBoolOp;
use ruff_python_ast::ExprBooleanLiteral;
use ruff_python_ast::ExprCall;
use ruff_python_ast::ExprCompare;
use ruff_python_ast::ExprName;
use ruff_python_ast::ExprNamed;
use ruff_python_ast::ExprNumberLiteral;
use ruff_python_ast::ExprStringLiteral;
use ruff_python_ast::ExprUnaryOp;
use ruff_python_ast::Identifier;
use ruff_python_ast::Number;
use ruff_python_ast::UnaryOp;
use ruff_python_ast::comparable::ComparableExpr;
use ruff_python_ast::name::Name;
use ruff_text_size::Ranged;
use ruff_text_size::TextRange;
use ruff_text_size::TextSize;
use starlark_map::small_map::Entry;
use starlark_map::small_map::SmallMap;
use starlark_map::small_set::SmallSet;
use vec1::Vec1;

use crate::binding::binding::Binding;
use crate::binding::binding::BranchInfo;
use crate::binding::binding::Key;
use crate::binding::bindings::BindingsBuilder;
use crate::binding::polars::PolarsMutationKind;
use crate::binding::scope::FlowIdx;
use crate::export::special::SpecialExport;

assert_words!(AtomicNarrowOp, 9);
assert_words!(NarrowOp, 11);

/// Indicates where an isinstance-style narrow operation originated from.
/// This determines whether validation needs to happen during narrowing.
#[derive(Clone, Copy, Debug)]
pub(crate) enum NarrowSource {
    /// From an isinstance() call - validation already happened in special_calls.rs.
    Call,
    /// From a match pattern - needs validation during narrowing.
    Pattern,
}

#[derive(Clone, Debug)]
pub(crate) enum AtomicNarrowOp {
    Is(Expr),
    IsNot(Expr),
    Eq(Expr),
    NotEq(Expr),
    /// Ordering comparisons. They narrow no types, but let a repeated test guard
    /// initialization. Negating one gives its `Not` form rather than the opposite
    /// comparison, because the two differ for values such as NaN.
    Gt(Expr),
    Gte(Expr),
    Lt(Expr),
    Lte(Expr),
    NotGt(Expr),
    NotGte(Expr),
    NotLt(Expr),
    NotLte(Expr),
    /// The source indicates whether this came from an isinstance() call (already validated)
    /// or a match pattern (needs validation during narrowing).
    IsInstance(Expr, NarrowSource),
    IsNotInstance(Expr, NarrowSource),
    IsSubclass(Expr),
    IsNotSubclass(Expr),
    HasAttr(Name),
    NotHasAttr(Name),
    GetAttr(Name, Option<Box<Expr>>),
    NotGetAttr(Name, Option<Box<Expr>>),
    // In these four ops, the `Type` is the `T` in the call's `TypeGuard[T]` or `TypeIs[T]` return
    // type. Only the solver creates them, when it resolves a `Call` op.
    TypeGuard(Type, Arguments),
    NotTypeGuard(Type, Arguments),
    TypeIs(Type, Arguments),
    NotTypeIs(Type, Arguments),
    // type(x) == y or type(x) is y
    TypeEq(Expr),
    TypeNotEq(Expr),
    In(Expr),
    NotIn(Expr),
    /// Unlike `In`, which models `<value> in <container>`, this tracks a `'key' in <subject>`
    /// guard where `<subject>` is the dict-like name/facet being narrowed.
    HasKey(Name),
    /// The negated version of `HasKey`, representing `'key' not in <subject>`.
    NotHasKey(Name),
    /// Used to narrow tuple types based on length
    LenEq(Expr),
    LenNotEq(Expr),
    LenGt(Expr),
    LenGte(Expr),
    LenLt(Expr),
    LenLte(Expr),
    /// At least one subject element is `None`. Does not narrow when true.
    AnyElementIsNone,
    /// No element of the subject is `None`.
    NoElementIsNone,
    /// Narrow an original variable through an element of the evaluated match subject.
    /// For `match (a, b):`, an anonymous binding `$S` stores the evaluated tuple.
    /// Each case narrows `$S` with its pattern and exclusions from previous cases.
    /// `MatchSubjectElement($S, 1)` narrows the original `b` to that case's `$S[1]` type.
    /// The binding index identifies the narrowed `$S` for the current case.
    MatchSubjectElement(Idx<Key>, usize),
    /// The subject was just assigned by a walrus, and the key is that assignment's binding;
    /// narrows the subject to the assigned type. A walrus in a later operand of a boolean
    /// operation only runs when the earlier operands pass, so the flow merge after the
    /// operation widens the name again. In a position where the whole test is known to have
    /// passed, such as the body of `if u and (u := str(u)):`, this restores the assigned type.
    WalrusValue(Idx<Key>),
    /// Intersect with a branch value only when the original guard has a stable value test.
    GuardedValue {
        guard: Idx<Key>,
        value: Idx<Key>,
    },
    /// Narrowing for sequence pattern matching - confirms the subject is a sequence type
    IsSequence,
    /// Negation of IsSequence - confirms the subject is NOT a sequence type
    IsNotSequence,
    /// Used to narrow to mapping types (types that extend typing.Mapping)
    IsMapping,
    IsNotMapping,
    /// (func, args) for a function call that may narrow the type of its first argument.
    Call(Box<Expr>, Arguments),
    NotCall(Box<Expr>, Arguments),
    /// A narrow op applies to a name; these operations mean we are narrowing to the case
    /// when that name evaluates to a truthy or falsy value.
    IsTruthy,
    IsFalsy,
    /// An unconditional in-place DataFrame schema mutation.
    PolarsColumnMutation(PolarsMutationKind),
    /// An operation that might be true or false, but does not narrow the name
    /// currently under consideration (for example, if we are modeling the
    /// narrowing for name `x` from `x is None or y is None`). We need to
    /// preserve its existence in order to handle control flow and negation
    Placeholder,
    /// `ClassCoverageGate` is a no-op. Its negation `ClassCoverageGateNeg` narrows the class away only
    /// when *every* referenced slot-coverage `Key::Exhaustive` solves to `Never` -- i.e. each
    /// positional sub-pattern exhausts its matched slot. This lets a refutable but exhaustive
    /// nested pattern subtract its class without the unsound blanket subtraction that a bare
    /// `IsInstance` negation would perform.
    ClassCoverageGate(Box<[Idx<Key>]>),
    ClassCoverageGateNeg(Box<[Idx<Key>]>),
}

#[derive(Clone, Debug)]
pub(crate) enum NarrowOp {
    Atomic(Option<FacetSubject>, AtomicNarrowOp),
    And(Vec<NarrowOp>),
    Or(Vec<NarrowOp>),
    /// A narrow that a condition stored in a name makes, read where the name's value is a join
    /// that holds the condition on one of its branches (see `JoinBranchNarrow`).
    JoinBranch(Box<JoinBranchNarrow>),
}

/// The narrow `op` of the condition that the branches of the `Binding::Phi` at `phi` whose values
/// are `branches` hold, which applies only where one of them is live and no other branch of the
/// join is, and narrows nothing otherwise.
#[derive(Clone, Debug)]
pub(crate) struct JoinBranchNarrow {
    pub(crate) phi: Idx<Key>,
    pub(crate) branches: Box<[Idx<Key>]>,
    pub(crate) op: NarrowOp,
}

impl JoinBranchNarrow {
    fn map(&self, f: impl FnOnce(&NarrowOp) -> NarrowOp) -> NarrowOp {
        NarrowOp::JoinBranch(Box::new(Self {
            phi: self.phi,
            branches: self.branches.clone(),
            op: f(&self.op),
        }))
    }
}

impl NarrowOp {
    /// Narrows of the name itself, without facet subjects or mutation operations.
    pub(crate) fn is_plain_root(&self) -> bool {
        match self {
            Self::Atomic(None, op) => matches!(
                op,
                AtomicNarrowOp::Is(_)
                    | AtomicNarrowOp::IsNot(_)
                    | AtomicNarrowOp::Eq(_)
                    | AtomicNarrowOp::NotEq(_)
                    | AtomicNarrowOp::Gt(_)
                    | AtomicNarrowOp::Gte(_)
                    | AtomicNarrowOp::Lt(_)
                    | AtomicNarrowOp::Lte(_)
                    | AtomicNarrowOp::NotGt(_)
                    | AtomicNarrowOp::NotGte(_)
                    | AtomicNarrowOp::NotLt(_)
                    | AtomicNarrowOp::NotLte(_)
                    | AtomicNarrowOp::IsInstance(_, _)
                    | AtomicNarrowOp::IsNotInstance(_, _)
                    | AtomicNarrowOp::IsSubclass(_)
                    | AtomicNarrowOp::IsNotSubclass(_)
                    | AtomicNarrowOp::TypeEq(_)
                    | AtomicNarrowOp::TypeNotEq(_)
                    | AtomicNarrowOp::Call(_, _)
                    | AtomicNarrowOp::NotCall(_, _)
                    | AtomicNarrowOp::IsTruthy
                    | AtomicNarrowOp::IsFalsy
                    | AtomicNarrowOp::MatchSubjectElement(_, _)
                    | AtomicNarrowOp::WalrusValue(_)
                    | AtomicNarrowOp::GuardedValue { .. }
                    | AtomicNarrowOp::Placeholder
            ),
            Self::And(ops) | Self::Or(ops) => ops.iter().all(Self::is_plain_root),
            _ => false,
        }
    }
}

impl DisplayWith<Module> for AtomicNarrowOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        match self {
            AtomicNarrowOp::Is(expr) => write!(f, "Is({})", expr.display_with(ctx)),
            AtomicNarrowOp::IsNot(expr) => write!(f, "IsNot({})", expr.display_with(ctx)),
            AtomicNarrowOp::Eq(expr) => write!(f, "Eq({})", expr.display_with(ctx)),
            AtomicNarrowOp::NotEq(expr) => write!(f, "NotEq({})", expr.display_with(ctx)),
            AtomicNarrowOp::Gt(expr) => write!(f, "Gt({})", expr.display_with(ctx)),
            AtomicNarrowOp::Gte(expr) => write!(f, "Gte({})", expr.display_with(ctx)),
            AtomicNarrowOp::Lt(expr) => write!(f, "Lt({})", expr.display_with(ctx)),
            AtomicNarrowOp::Lte(expr) => write!(f, "Lte({})", expr.display_with(ctx)),
            AtomicNarrowOp::NotGt(expr) => write!(f, "NotGt({})", expr.display_with(ctx)),
            AtomicNarrowOp::NotGte(expr) => write!(f, "NotGte({})", expr.display_with(ctx)),
            AtomicNarrowOp::NotLt(expr) => write!(f, "NotLt({})", expr.display_with(ctx)),
            AtomicNarrowOp::NotLte(expr) => write!(f, "NotLte({})", expr.display_with(ctx)),
            AtomicNarrowOp::IsInstance(expr, source) => {
                let source_str = match source {
                    NarrowSource::Call => "Call",
                    NarrowSource::Pattern => "Pattern",
                };
                write!(f, "IsInstance({}, {})", expr.display_with(ctx), source_str)
            }
            AtomicNarrowOp::IsNotInstance(expr, source) => {
                let source_str = match source {
                    NarrowSource::Call => "Call",
                    NarrowSource::Pattern => "Pattern",
                };
                write!(
                    f,
                    "IsNotInstance({}, {})",
                    expr.display_with(ctx),
                    source_str
                )
            }
            AtomicNarrowOp::IsSubclass(expr) => write!(f, "IsSubclass({})", expr.display_with(ctx)),
            AtomicNarrowOp::IsNotSubclass(expr) => {
                write!(f, "IsNotSubclass({})", expr.display_with(ctx))
            }
            AtomicNarrowOp::HasAttr(attr) => {
                write!(f, "HasAttr({attr})")
            }
            AtomicNarrowOp::NotHasAttr(attr) => {
                write!(f, "NotHasAttr({attr})")
            }
            AtomicNarrowOp::GetAttr(attr, Some(default)) => {
                write!(f, "GetAttr({}, {})", attr, default.display_with(ctx))
            }
            AtomicNarrowOp::NotGetAttr(attr, Some(default)) => {
                write!(f, "NotGetAttr({}, {})", attr, default.display_with(ctx))
            }
            AtomicNarrowOp::GetAttr(attr, None) => {
                write!(f, "GetAttr({attr}, None)")
            }
            AtomicNarrowOp::NotGetAttr(attr, None) => {
                write!(f, "NotGetAttr({attr}, None)")
            }
            AtomicNarrowOp::TypeGuard(t, arguments) => {
                write!(f, "TypeGuard({t:?}, {})", arguments.display_with(ctx))
            }
            AtomicNarrowOp::NotTypeGuard(t, arguments) => {
                write!(f, "NotTypeGuard({t:?}, {})", arguments.display_with(ctx))
            }
            AtomicNarrowOp::TypeIs(t, arguments) => {
                write!(f, "TypeIs({t:?}, {})", arguments.display_with(ctx))
            }
            AtomicNarrowOp::NotTypeIs(t, arguments) => {
                write!(f, "NotTypeIs({t:?}, {})", arguments.display_with(ctx))
            }
            AtomicNarrowOp::TypeEq(expr) => write!(f, "TypeEq({})", expr.display_with(ctx)),
            AtomicNarrowOp::TypeNotEq(expr) => write!(f, "TypeNotEq({})", expr.display_with(ctx)),
            AtomicNarrowOp::In(expr) => write!(f, "In({})", expr.display_with(ctx)),
            AtomicNarrowOp::NotIn(expr) => write!(f, "NotIn({})", expr.display_with(ctx)),
            AtomicNarrowOp::HasKey(key) => write!(f, "HasKey({key})"),
            AtomicNarrowOp::NotHasKey(key) => write!(f, "NotHasKey({key})"),
            AtomicNarrowOp::LenEq(expr) => write!(f, "LenEq({})", expr.display_with(ctx)),
            AtomicNarrowOp::LenNotEq(expr) => write!(f, "LenNotEq({})", expr.display_with(ctx)),
            AtomicNarrowOp::LenGt(expr) => write!(f, "LenGt({})", expr.display_with(ctx)),
            AtomicNarrowOp::LenGte(expr) => write!(f, "LenGte({})", expr.display_with(ctx)),
            AtomicNarrowOp::LenLt(expr) => write!(f, "LenLt({})", expr.display_with(ctx)),
            AtomicNarrowOp::LenLte(expr) => write!(f, "LenLte({})", expr.display_with(ctx)),
            AtomicNarrowOp::IsSequence => write!(f, "IsSequence"),
            AtomicNarrowOp::AnyElementIsNone => write!(f, "AnyElementIsNone"),
            AtomicNarrowOp::NoElementIsNone => write!(f, "NoElementIsNone"),
            AtomicNarrowOp::MatchSubjectElement(subject, index) => {
                write!(f, "MatchSubjectElement({subject:?}, {index})")
            }
            AtomicNarrowOp::WalrusValue(value) => write!(f, "WalrusValue({value:?})"),
            AtomicNarrowOp::GuardedValue { guard, value } => {
                write!(f, "GuardedValue({guard:?}, {value:?})")
            }
            AtomicNarrowOp::IsNotSequence => write!(f, "IsNotSequence"),
            AtomicNarrowOp::IsMapping => write!(f, "IsMapping"),
            AtomicNarrowOp::IsNotMapping => write!(f, "IsNotMapping"),
            AtomicNarrowOp::Call(expr, arguments) => write!(
                f,
                "Call({}, {})",
                expr.display_with(ctx),
                arguments.display_with(ctx)
            ),
            AtomicNarrowOp::NotCall(expr, arguments) => write!(
                f,
                "NotCall({}, {})",
                expr.display_with(ctx),
                arguments.display_with(ctx)
            ),
            AtomicNarrowOp::IsTruthy => write!(f, "IsTruthy"),
            AtomicNarrowOp::IsFalsy => write!(f, "IsFalsy"),
            AtomicNarrowOp::PolarsColumnMutation(kind) => {
                write!(f, "PolarsColumnMutation({kind:?})")
            }
            AtomicNarrowOp::Placeholder => write!(f, "Placeholder"),
            AtomicNarrowOp::ClassCoverageGate(ks) => write!(f, "ClassCoverageGate({ks:?})"),
            AtomicNarrowOp::ClassCoverageGateNeg(ks) => write!(f, "ClassCoverageGateNeg({ks:?})"),
        }
    }
}

impl DisplayWith<Module> for NarrowOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        match self {
            Self::Atomic(prop, op) => match prop {
                None => write!(f, "{}", op.display_with(ctx)),
                Some(prop) => write!(f, "[{}] {}", prop.chain, op.display_with(ctx)),
            },
            Self::And(ops) => {
                write!(
                    f,
                    "And({})",
                    commas_iter(|| ops.iter().map(|op| op.display_with(ctx)))
                )
            }
            Self::Or(ops) => {
                write!(
                    f,
                    "Or({})",
                    commas_iter(|| ops.iter().map(|op| op.display_with(ctx)))
                )
            }
            Self::JoinBranch(narrow) => write!(f, "JoinBranch({})", narrow.op.display_with(ctx)),
        }
    }
}

impl AtomicNarrowOp {
    /// Produce a Python-like snippet for hover display.
    ///
    /// `subject` is the name (possibly with facet chain) being narrowed.
    /// `snippet` converts a `TextRange` to a cleaned-up source string; it returns
    /// `None` for empty or unresolvable ranges, which propagates to the output.
    /// Returns `None` for `Placeholder` since it carries no useful information.
    pub(crate) fn as_python_snippet(
        &self,
        subject: &str,
        snippet: &impl Fn(TextRange) -> Option<String>,
    ) -> Option<String> {
        match self {
            Self::Is(expr) => Some(format!("{subject} is {}", snippet(expr.range())?)),
            Self::IsNot(expr) => Some(format!("{subject} is not {}", snippet(expr.range())?)),
            Self::Eq(expr) => Some(format!("{subject} == {}", snippet(expr.range())?)),
            Self::NotEq(expr) => Some(format!("{subject} != {}", snippet(expr.range())?)),
            Self::Gt(expr) => Some(format!("{subject} > {}", snippet(expr.range())?)),
            Self::Gte(expr) => Some(format!("{subject} >= {}", snippet(expr.range())?)),
            Self::Lt(expr) => Some(format!("{subject} < {}", snippet(expr.range())?)),
            Self::Lte(expr) => Some(format!("{subject} <= {}", snippet(expr.range())?)),
            Self::NotGt(expr) => Some(format!("not {subject} > {}", snippet(expr.range())?)),
            Self::NotGte(expr) => Some(format!("not {subject} >= {}", snippet(expr.range())?)),
            Self::NotLt(expr) => Some(format!("not {subject} < {}", snippet(expr.range())?)),
            Self::NotLte(expr) => Some(format!("not {subject} <= {}", snippet(expr.range())?)),
            Self::IsInstance(expr, _) => {
                Some(format!("isinstance({subject}, {})", snippet(expr.range())?))
            }
            Self::IsNotInstance(expr, _) => Some(format!(
                "not isinstance({subject}, {})",
                snippet(expr.range())?
            )),
            Self::IsSubclass(expr) => {
                Some(format!("issubclass({subject}, {})", snippet(expr.range())?))
            }
            Self::IsNotSubclass(expr) => Some(format!(
                "not issubclass({subject}, {})",
                snippet(expr.range())?
            )),
            Self::TypeEq(expr) => Some(format!("type({subject}) == {}", snippet(expr.range())?)),
            Self::TypeNotEq(expr) => Some(format!("type({subject}) != {}", snippet(expr.range())?)),
            Self::In(expr) => Some(format!("{subject} in {}", snippet(expr.range())?)),
            Self::NotIn(expr) => Some(format!("{subject} not in {}", snippet(expr.range())?)),
            Self::HasAttr(attr) => Some(format!("hasattr({subject}, \"{attr}\")")),
            Self::NotHasAttr(attr) => Some(format!("not hasattr({subject}, \"{attr}\")")),
            Self::GetAttr(attr, default) => {
                let default_snippet = default.as_ref().and_then(|e| snippet(e.range()));
                Some(match default_snippet {
                    Some(ds) => format!("getattr({subject}, \"{attr}\", {ds})"),
                    None => format!("getattr({subject}, \"{attr}\")"),
                })
            }
            Self::NotGetAttr(attr, default) => {
                let default_snippet = default.as_ref().and_then(|e| snippet(e.range()));
                Some(match default_snippet {
                    Some(ds) => format!("not getattr({subject}, \"{attr}\", {ds})"),
                    None => format!("not getattr({subject}, \"{attr}\")"),
                })
            }
            Self::HasKey(key) => Some(format!("\"{key}\" in {subject}")),
            Self::NotHasKey(key) => Some(format!("\"{key}\" not in {subject}")),
            Self::LenEq(expr) => Some(format!("len({subject}) == {}", snippet(expr.range())?)),
            Self::LenNotEq(expr) => Some(format!("len({subject}) != {}", snippet(expr.range())?)),
            Self::LenGt(expr) => Some(format!("len({subject}) > {}", snippet(expr.range())?)),
            Self::LenGte(expr) => Some(format!("len({subject}) >= {}", snippet(expr.range())?)),
            Self::LenLt(expr) => Some(format!("len({subject}) < {}", snippet(expr.range())?)),
            Self::LenLte(expr) => Some(format!("len({subject}) <= {}", snippet(expr.range())?)),
            Self::AnyElementIsNone => Some(format!("any(x is None for x in {subject})")),
            Self::NoElementIsNone => Some(format!("not any(x is None for x in {subject})")),
            Self::IsSequence => Some(format!("isinstance({subject}, Sequence)")),
            Self::IsNotSequence => Some(format!("not isinstance({subject}, Sequence)")),
            Self::IsMapping => Some(format!("isinstance({subject}, Mapping)")),
            Self::IsNotMapping => Some(format!("not isinstance({subject}, Mapping)")),
            Self::Call(expr, arguments) => {
                let func = snippet(expr.range())?;
                let args = snippet(arguments.range()).unwrap_or_default();
                Some(format!("{func}{args}"))
            }
            Self::NotCall(expr, arguments) => {
                let func = snippet(expr.range())?;
                let args = snippet(arguments.range()).unwrap_or_default();
                Some(format!("not {func}{args}"))
            }
            Self::IsTruthy => Some(subject.to_owned()),
            Self::IsFalsy => Some(format!("not {subject}")),
            Self::PolarsColumnMutation(_) => None,
            Self::TypeGuard(_, arguments) => Some(format!(
                "TypeGuard{}",
                snippet(arguments.range()).unwrap_or_default()
            )),
            Self::NotTypeGuard(_, arguments) => Some(format!(
                "not TypeGuard{}",
                snippet(arguments.range()).unwrap_or_default()
            )),
            Self::TypeIs(_, arguments) => Some(format!(
                "TypeIs{}",
                snippet(arguments.range()).unwrap_or_default()
            )),
            Self::NotTypeIs(_, arguments) => Some(format!(
                "not TypeIs{}",
                snippet(arguments.range()).unwrap_or_default()
            )),
            Self::Placeholder => None,
            Self::MatchSubjectElement(_, _) => None,
            Self::WalrusValue(_) => None,
            Self::GuardedValue { .. } => None,
            Self::ClassCoverageGate(_) | Self::ClassCoverageGateNeg(_) => None,
        }
    }

    pub(crate) fn negate(&self) -> Self {
        match self {
            Self::Is(v) => Self::IsNot(v.clone()),
            Self::IsNot(v) => Self::Is(v.clone()),
            Self::IsInstance(v, source) => Self::IsNotInstance(v.clone(), *source),
            Self::IsNotInstance(v, source) => Self::IsInstance(v.clone(), *source),
            Self::IsSubclass(v) => Self::IsNotSubclass(v.clone()),
            Self::IsNotSubclass(v) => Self::IsSubclass(v.clone()),
            Self::HasAttr(attr) => Self::NotHasAttr(attr.clone()),
            Self::NotHasAttr(attr) => Self::HasAttr(attr.clone()),
            Self::GetAttr(attr, default) => Self::NotGetAttr(attr.clone(), default.clone()),
            Self::NotGetAttr(attr, default) => Self::GetAttr(attr.clone(), default.clone()),
            Self::Eq(v) => Self::NotEq(v.clone()),
            Self::NotEq(v) => Self::Eq(v.clone()),
            Self::Gt(v) => Self::NotGt(v.clone()),
            Self::NotGt(v) => Self::Gt(v.clone()),
            Self::Gte(v) => Self::NotGte(v.clone()),
            Self::NotGte(v) => Self::Gte(v.clone()),
            Self::Lt(v) => Self::NotLt(v.clone()),
            Self::NotLt(v) => Self::Lt(v.clone()),
            Self::Lte(v) => Self::NotLte(v.clone()),
            Self::NotLte(v) => Self::Lte(v.clone()),
            Self::In(v) => Self::NotIn(v.clone()),
            Self::NotIn(v) => Self::In(v.clone()),
            Self::HasKey(k) => Self::NotHasKey(k.clone()),
            Self::NotHasKey(k) => Self::HasKey(k.clone()),
            Self::LenEq(v) => Self::LenNotEq(v.clone()),
            Self::LenGt(v) => Self::LenLte(v.clone()),
            Self::LenGte(v) => Self::LenLt(v.clone()),
            Self::LenLte(v) => Self::LenGt(v.clone()),
            Self::LenLt(v) => Self::LenGte(v.clone()),
            Self::LenNotEq(v) => Self::LenEq(v.clone()),
            Self::AnyElementIsNone => Self::NoElementIsNone,
            Self::NoElementIsNone => Self::AnyElementIsNone,
            Self::IsSequence => Self::IsNotSequence,
            Self::IsNotSequence => Self::IsSequence,
            Self::IsMapping => Self::IsNotMapping,
            Self::IsNotMapping => Self::IsMapping,
            Self::TypeGuard(ty, args) => Self::NotTypeGuard(ty.clone(), args.clone()),
            Self::NotTypeGuard(ty, args) => Self::TypeGuard(ty.clone(), args.clone()),
            Self::TypeIs(ty, args) => Self::NotTypeIs(ty.clone(), args.clone()),
            Self::NotTypeIs(ty, args) => Self::TypeIs(ty.clone(), args.clone()),
            Self::TypeEq(v) => Self::TypeNotEq(v.clone()),
            Self::TypeNotEq(v) => Self::TypeEq(v.clone()),
            Self::Call(f, args) => Self::NotCall(f.clone(), args.clone()),
            Self::NotCall(f, args) => Self::Call(f.clone(), args.clone()),
            Self::IsTruthy => Self::IsFalsy,
            Self::IsFalsy => Self::IsTruthy,
            Self::PolarsColumnMutation(kind) => Self::PolarsColumnMutation(kind.clone()),
            Self::Placeholder => Self::Placeholder,
            // Element projections apply only within the current case.
            Self::MatchSubjectElement(_, _) => Self::Placeholder,
            Self::GuardedValue { .. } => Self::Placeholder,
            // Whether the test passed or failed, an evaluated walrus has assigned its value.
            Self::WalrusValue(value) => Self::WalrusValue(*value),
            Self::ClassCoverageGate(ks) => Self::ClassCoverageGateNeg(ks.clone()),
            Self::ClassCoverageGateNeg(ks) => Self::ClassCoverageGate(ks.clone()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FacetOrigin {
    // This facet is a direct access, like `x.y`, `x[0]`, `x["key"]`
    Direct,
    // This facet came from a call to a `get` method, like `x.get("key")`
    GetMethod,
    // This facet belongs to the evaluated tuple in a multi-subject match.
    MatchSubject,
}

#[derive(Clone, Debug)]
pub(crate) struct FacetSubject {
    pub(crate) chain: UnresolvedFacetChain,
    pub(crate) origin: FacetOrigin,
    /// When true, narrowing this facet may collapse a non-union base to `Never`.
    /// Set only for match-pattern subtraction (the negation of a fully-characterized
    /// arm), where subtracting a fully-matched member is sound.
    pub(crate) allow_never_collapse: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum NarrowingSubject {
    Name(Name),
    Facets(Name, FacetSubject),
}

impl NarrowingSubject {
    pub(crate) fn name(&self) -> &Name {
        match self {
            Self::Name(name) | Self::Facets(name, _) => name,
        }
    }

    pub(crate) fn with_facet(&self, prop: UnresolvedFacetKind) -> Self {
        match self {
            Self::Name(name) => Self::Facets(
                name.clone(),
                FacetSubject {
                    chain: UnresolvedFacetChain::new(Vec1::new(prop)),
                    origin: FacetOrigin::Direct,
                    allow_never_collapse: false,
                },
            ),
            Self::Facets(name, facets) => {
                let props = Vec1::from_vec_push(facets.chain.facets().to_vec(), prop);
                Self::Facets(
                    name.clone(),
                    FacetSubject {
                        chain: UnresolvedFacetChain::new(props),
                        origin: facets.origin,
                        allow_never_collapse: facets.allow_never_collapse,
                    },
                )
            }
        }
    }
}

impl NarrowOp {
    /// Return a `None` expression if this operation proves the bare name is `None`.
    fn is_none_expr(&self) -> Option<&Expr> {
        match self {
            Self::Atomic(None, AtomicNarrowOp::Is(expr))
                if matches!(expr, Expr::NoneLiteral(_)) =>
            {
                Some(expr)
            }
            Self::And(ops) => ops.iter().find_map(Self::is_none_expr),
            _ => None,
        }
    }

    /// Produce a Python-like snippet for hover display.
    ///
    /// `base_name` is the variable being narrowed. `snippet` converts a
    /// `TextRange` to a cleaned-up source string.
    pub(crate) fn as_python_snippet(
        &self,
        base_name: &Name,
        snippet: &impl Fn(TextRange) -> Option<String>,
    ) -> Option<String> {
        match self {
            Self::Atomic(facet, atomic) => {
                let subject = match facet {
                    Some(f) => format!("{base_name}{}", f.chain),
                    None => base_name.to_string(),
                };
                atomic.as_python_snippet(&subject, snippet)
            }
            Self::And(ops) => {
                let parts: Vec<_> = ops
                    .iter()
                    .filter_map(|op| op.as_python_snippet(base_name, snippet))
                    .collect();
                if parts.is_empty() {
                    None
                } else {
                    Some(parts.join(" and "))
                }
            }
            Self::Or(ops) => {
                let parts: Vec<_> = ops
                    .iter()
                    .filter_map(|op| op.as_python_snippet(base_name, snippet))
                    .collect();
                if parts.is_empty() {
                    None
                } else {
                    Some(parts.join(" or "))
                }
            }
            Self::JoinBranch(narrow) => narrow.op.as_python_snippet(base_name, snippet),
        }
    }

    pub(crate) fn negate(&self) -> Self {
        match self {
            Self::Atomic(attr, op) => Self::Atomic(attr.clone(), op.negate()),
            // A walrus assigns its value whether or not the test passes, so that fact stays
            // in front of the negation; only the conditions on the value are negated.
            Self::And(ops)
                if let [
                    fact @ Self::Atomic(None, AtomicNarrowOp::WalrusValue(_)),
                    conditions @ ..,
                ] = ops.as_slice() =>
            {
                Self::And(vec![fact.clone(), Self::And(conditions.to_vec()).negate()])
            }
            Self::And(ops) => Self::Or(ops.map(|op| op.negate())),
            Self::Or(ops) => Self::And(ops.map(|op| op.negate())),
            Self::JoinBranch(narrow) => narrow.map(Self::negate),
        }
    }

    /// Mark every facet subject in this op tree as allowed to collapse a non-union
    /// base to `Never`. Used on the negation of a match arm so that subtracting a
    /// fully-matched member soundly reduces the subject (see `FacetSubject`).
    pub(crate) fn set_allow_never_collapse(&mut self) {
        match self {
            Self::Atomic(Some(facet_subject), _) => facet_subject.allow_never_collapse = true,
            Self::Atomic(None, _) => {}
            Self::JoinBranch(narrow) => narrow.op.set_allow_never_collapse(),
            Self::And(ops) | Self::Or(ops) => {
                for op in ops.iter_mut() {
                    op.set_allow_never_collapse();
                }
            }
        }
    }

    /// Whether this operation imposes no narrowing constraint (for example, an `Or`
    /// where at least one branch is an unconstrained `Placeholder`).
    pub(crate) fn is_placeholder(&self) -> bool {
        match self {
            Self::Atomic(_, AtomicNarrowOp::Placeholder) => true,
            Self::Atomic(..) => false,
            Self::JoinBranch(narrow) => narrow.op.is_placeholder(),
            Self::And(ops) => ops.iter().all(Self::is_placeholder),
            Self::Or(ops) => ops.iter().any(Self::is_placeholder),
        }
    }

    fn and(&mut self, other: Self) {
        match self {
            Self::And(ops) => ops.push(other),
            _ => *self = Self::And(vec![self.clone(), other]),
        }
    }

    /// Removes all `Placeholder` operations from this narrow op tree.
    /// Used when all sub-patterns of a class pattern are irrefutable, meaning the
    /// Placeholders (added by `and_all` for unmerged names) are spurious and would
    /// incorrectly block negative narrowing.
    pub(crate) fn strip_placeholders(&mut self) {
        match self {
            Self::Atomic(_, AtomicNarrowOp::Placeholder) => {
                // Replace standalone Placeholder with nothing — caller handles this case
            }
            Self::And(ops) => {
                ops.retain(|op| !matches!(op, Self::Atomic(_, AtomicNarrowOp::Placeholder)));
                for op in ops.iter_mut() {
                    op.strip_placeholders();
                }
                // If only one op remains, unwrap the And
                if ops.len() == 1 {
                    *self = ops.pop().unwrap();
                }
            }
            Self::Or(ops) => {
                for op in ops.iter_mut() {
                    op.strip_placeholders();
                }
            }
            _ => {}
        }
    }

    fn or(&mut self, other: Self) {
        match self {
            Self::Or(ops) => ops.push(other),
            _ => *self = Self::Or(vec![self.clone(), other]),
        }
    }

    /// Transforms this narrowing operation to apply to a different subject.
    ///
    /// Used when a match pattern creates an alias (e.g., `case Foo() as x:`) and we need
    /// to mirror the narrowing from the alias back to the original match subject. The
    /// transformation merges facet chains: if the new subject has facets (e.g., `obj.attr`)
    /// and this operation has facets, they are concatenated.
    pub(crate) fn for_subject(&self, subject: &NarrowingSubject) -> Self {
        fn merge_facet_subjects(base: &FacetSubject, extra: &FacetSubject) -> FacetSubject {
            let mut chain = base.chain.facets().clone();
            chain.extend(extra.chain.facets().clone());
            let origin = match (base.origin, extra.origin) {
                (FacetOrigin::GetMethod, _) | (_, FacetOrigin::GetMethod) => FacetOrigin::GetMethod,
                (FacetOrigin::MatchSubject, _) | (_, FacetOrigin::MatchSubject) => {
                    FacetOrigin::MatchSubject
                }
                _ => FacetOrigin::Direct,
            };
            FacetSubject {
                chain: UnresolvedFacetChain::new(chain),
                origin,
                // Unlike `rebase_facet_subject`, this operation composes 2 narrows so we
                // conservatively set the flag if either narrow does
                allow_never_collapse: base.allow_never_collapse || extra.allow_never_collapse,
            }
        }

        fn for_facet_subject(
            subject: &NarrowingSubject,
            prop: Option<&FacetSubject>,
        ) -> Option<FacetSubject> {
            match (subject, prop) {
                (NarrowingSubject::Name(_), None) => None,
                (NarrowingSubject::Name(_), Some(facet)) => Some(facet.clone()),
                (NarrowingSubject::Facets(_, base_facet), None) => Some(base_facet.clone()),
                (NarrowingSubject::Facets(_, base_facet), Some(facet)) => {
                    Some(merge_facet_subjects(base_facet, facet))
                }
            }
        }

        match self {
            Self::Atomic(prop, op) => {
                Self::Atomic(for_facet_subject(subject, prop.as_ref()), op.clone())
            }
            Self::And(ops) => Self::And(ops.map(|op| op.for_subject(subject))),
            Self::Or(ops) => Self::Or(ops.map(|op| op.for_subject(subject))),
            Self::JoinBranch(narrow) => narrow.map(|op| op.for_subject(subject)),
        }
    }

    /// Rebase a narrowing operation onto an expression that is already the subject.
    ///
    /// For example, if we are matching on `self.a` and have a carry-over narrow for
    /// `self.a != "A"`, the projected subject binding should apply `NotEq("A")`
    /// directly, not try to look up `.a` again on the type of `self.a`.
    ///
    /// One reason we need this is to allow negation to work properly against a facet
    /// chain, which is important when a pattern match subject is a facet chain
    /// because we might need to actually bind the projection if one of the match
    /// cases binds the name, as in
    /// ```python
    /// match self.a
    ///    case "foo": pass
    ///    case self_a:  # here, we need to get the projected negated narrow, just narrowing
    ///        pass      # `self` with a facet is not sufficient to bind `self_a`
    /// ```
    ///
    /// This projection is intentionally conservative: if part of the operation does not
    /// directly constrain the subject expression, we drop it rather than risk producing
    /// an unsound narrow.
    /// - We keep all narrows of an `And` that *can* be projected onto the narrowing
    ///   subject, while dropping any that cannot be.
    /// - We produce no answer from an `Or` unless *all* of the components can be
    ///   rebased (because if any part of an `Or` is not about a subject, then this
    ///   means that at negation time we don't know anything about that subject).
    pub(crate) fn rebase_onto_subject(&self, subject: &NarrowingSubject) -> Option<Self> {
        fn rebase_facet_subject(
            base: &FacetSubject,
            extra: &FacetSubject,
        ) -> Option<Option<FacetSubject>> {
            let base_chain = base.chain.facets().as_slice();
            let extra_chain = extra.chain.facets().as_slice();
            if extra_chain.len() < base_chain.len()
                || !extra_chain
                    .iter()
                    .zip(base_chain.iter())
                    .all(|(extra, base)| extra == base)
            {
                return None;
            }
            let remainder = extra_chain
                .iter()
                .skip(base_chain.len())
                .cloned()
                .collect::<Vec<_>>();
            if let Ok(chain) = Vec1::try_from_vec(remainder) {
                Some(Some(FacetSubject {
                    chain: UnresolvedFacetChain::new(chain),
                    origin: extra.origin,
                    // Base's facet chain is the prefix we are stripping from extra's facet chain;
                    // the resulting op is the same as `extra` just w/o the prefix, so we take
                    // the `allow_never_collapse` from `extra` only.
                    allow_never_collapse: extra.allow_never_collapse,
                }))
            } else {
                Some(None)
            }
        }
        match self {
            Self::Atomic(prop, op) => match subject {
                NarrowingSubject::Name(_) => Some(Self::Atomic(prop.clone(), op.clone())),
                NarrowingSubject::Facets(_, base_facet) => match prop {
                    None => None,
                    Some(prop) => rebase_facet_subject(base_facet, prop)
                        .map(|prop| Self::Atomic(prop, op.clone())),
                },
            },
            Self::JoinBranch(narrow) => {
                let op = narrow.op.rebase_onto_subject(subject)?;
                Some(narrow.map(|_| op))
            }
            Self::And(ops) => {
                // Note that for `And`, we drop any operations not relevant to the subject
                // but keep the remainder.
                let projected = ops
                    .iter()
                    .filter_map(|op| op.rebase_onto_subject(subject))
                    .collect::<Vec<_>>();
                match projected.as_slice() {
                    [] => None,
                    [op] => Some(op.clone()),
                    _ => Some(Self::And(projected)),
                }
            }
            Self::Or(ops) => {
                // Note that `projected` produces no result unless *all* of the ops can be
                // rebased onto the subject.
                let projected = ops
                    .iter()
                    .map(|op| op.rebase_onto_subject(subject))
                    .collect::<Option<Vec<_>>>()?;
                match projected.as_slice() {
                    [] => None,
                    [op] => Some(op.clone()),
                    _ => Some(Self::Or(projected)),
                }
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct NarrowOps(pub(crate) SmallMap<Name, (NarrowOp, TextRange)>);

/// The names already followed on this path. When choosing a branch of a join, we only
/// need to know whether the test narrows anything, not what its names stand for.
#[derive(Clone)]
enum StoredConditions<'a> {
    Expand(SmallSet<&'a Name>),
    Probe(&'a SmallSet<&'a Name>),
}

impl AtomicNarrowOp {
    /// A key that two ops share exactly when they are the same truthiness test or the same
    /// comparison against a literal, so that they agree while the tested name is not
    /// reassigned. Other ops have no key.
    pub(crate) fn value_test_key(
        &self,
    ) -> Option<(Discriminant<Self>, Option<ComparableExpr<'_>>)> {
        let literal = match self {
            Self::IsTruthy | Self::IsFalsy => None,
            Self::Is(x)
            | Self::IsNot(x)
            | Self::Eq(x)
            | Self::NotEq(x)
            | Self::Gt(x)
            | Self::Gte(x)
            | Self::Lt(x)
            | Self::Lte(x)
            | Self::NotGt(x)
            | Self::NotGte(x)
            | Self::NotLt(x)
            | Self::NotLte(x)
                if matches!(
                    x,
                    Expr::NoneLiteral(_)
                        | Expr::BooleanLiteral(_)
                        | Expr::NumberLiteral(_)
                        | Expr::StringLiteral(_)
                        | Expr::BytesLiteral(_)
                ) =>
            {
                Some(ComparableExpr::from(x))
            }
            _ => return None,
        };
        Some((mem::discriminant(self), literal))
    }

    /// Whether both ops are the same truthiness test or the same comparison against a
    /// literal, so that they agree while the tested name is not reassigned.
    pub(crate) fn is_same_value_test(&self, other: &Self) -> bool {
        self.value_test_key()
            .is_some_and(|key| other.value_test_key() == Some(key))
    }
}

impl NarrowOp {
    /// Whether this op guarantees the value test `test`.
    pub(crate) fn implies(&self, test: &AtomicNarrowOp) -> bool {
        match self {
            Self::Atomic(None, op) => op.is_same_value_test(test),
            Self::Atomic(Some(_), _) => false,
            // The branch may not be the only live one, where the op narrows nothing.
            Self::JoinBranch(_) => false,
            Self::And(ops) => ops.iter().any(|op| op.implies(test)),
            Self::Or(ops) => !ops.is_empty() && ops.iter().all(|op| op.implies(test)),
        }
    }
}

impl NarrowOps {
    /// The name and value test that these ops consist of, if they are a single value test.
    pub(crate) fn as_value_test(&self) -> Option<(&Name, &AtomicNarrowOp)> {
        if self.0.len() != 1 {
            return None;
        }
        let (name, (NarrowOp::Atomic(None, op), _)) = self.0.iter().next()? else {
            return None;
        };
        // A value test is the same test as itself.
        op.is_same_value_test(op).then_some((name, op))
    }
}

/// A canonical pair of distinct names that cannot both be `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExcludedNonePair([Name; 2]);

impl ExcludedNonePair {
    /// The relationship implied when `first and second` is false, for tests whose narrows
    /// are `x is None` and `y is None` for distinct names `x` and `y`.
    pub(crate) fn from_none_tests(first: &NarrowOps, second: &NarrowOps) -> Option<Self> {
        let none_name = |ops: &NarrowOps| {
            let mut ops = ops.0.iter();
            match (ops.next(), ops.next()) {
                (
                    Some((
                        name,
                        (NarrowOp::Atomic(None, AtomicNarrowOp::Is(Expr::NoneLiteral(_))), _),
                    )),
                    None,
                ) => Some(name.clone()),
                _ => None,
            }
        };
        let mut names = [none_name(first)?, none_name(second)?];
        names.sort_unstable();
        (names[0] != names[1]).then_some(Self(names))
    }
}

/// Relations apply to the current sequential values of their names. Writes invalidate
/// affected pairs, and merges intersect incoming paths. The scope delays creation until
/// enclosing finally suites and eager class scopes have completed, and discards pairs at
/// loop and exception boundaries. Materialized narrows share ordinary exception-flow limits.
#[derive(Clone, Debug, Default)]
pub(crate) struct ExcludedNonePairs(Vec<ExcludedNonePair>);

impl ExcludedNonePairs {
    /// Record a pair without duplicating an existing relationship.
    pub(crate) fn insert(&mut self, pair: ExcludedNonePair) {
        if !self.0.contains(&pair) {
            self.0.push(pair);
        }
    }

    /// Record every pair of `other`.
    pub(crate) fn insert_all(&mut self, other: Self) {
        for pair in other.0 {
            self.insert(pair);
        }
    }

    /// Remove relationships that depend on the previous value of `name`.
    pub(crate) fn invalidate(&mut self, name: &Name) {
        self.0.retain(|pair| !pair.0.contains(name));
    }

    /// Retain only the relationships that hold on every incoming path.
    pub(crate) fn intersection<'a>(mut paths: impl Iterator<Item = &'a Self>) -> Self {
        let Some(first) = paths.next() else {
            return Self::default();
        };
        let mut result = first.clone();
        for path in paths {
            result.0.retain(|pair| path.0.contains(pair));
        }
        result
    }

    /// Build only additional operations implied by existing pairs and `None` narrows.
    pub(crate) fn implied_narrows(&self, narrow_ops: &NarrowOps) -> NarrowOps {
        let mut implied = NarrowOps::new();
        if self.0.is_empty() {
            return implied;
        }
        for (name, (op, range)) in narrow_ops.0.iter() {
            let Some(none_expr) = op.is_none_expr() else {
                continue;
            };
            for ExcludedNonePair([first, second]) in &self.0 {
                let peer = if first == name {
                    second
                } else if second == name {
                    first
                } else {
                    continue;
                };
                if !narrow_ops.0.contains_key(peer) {
                    implied.0.entry(peer.clone()).or_insert_with(|| {
                        (
                            NarrowOp::Atomic(None, AtomicNarrowOp::IsNot(none_expr.clone())),
                            *range,
                        )
                    });
                }
            }
        }
        implied
    }
}

impl NarrowOps {
    pub(crate) fn new() -> Self {
        Self(SmallMap::new())
    }

    /// Adds or merges a narrowing operation for the given subject.
    ///
    /// If the subject's name already has a narrowing operation, combines them with AND.
    /// Otherwise, inserts a new entry. Used when rebasing alias narrowing operations
    /// back onto the original match subject.
    pub(crate) fn and_for_subject(
        &mut self,
        subject: &NarrowingSubject,
        op: NarrowOp,
        range: TextRange,
    ) {
        let name = subject.name().clone();
        match self.0.entry(name) {
            Entry::Occupied(mut entry) => {
                entry.get_mut().0.and(op);
                entry.get_mut().1 = range;
            }
            Entry::Vacant(entry) => {
                entry.insert((op, range));
            }
        }
    }

    pub(crate) fn negate(&self) -> Self {
        Self(
            self.0
                .iter()
                .map(|(name, (op, range))| (name.clone(), (op.negate(), *range)))
                .collect(),
        )
    }

    pub(crate) fn set_allow_never_collapse(&mut self) {
        for (op, _) in self.0.values_mut() {
            op.set_allow_never_collapse();
        }
    }

    fn get_or_placeholder(&mut self, name: Name, range: TextRange) -> &mut NarrowOp {
        &mut self
            .0
            .entry(name)
            .or_insert((NarrowOp::Atomic(None, AtomicNarrowOp::Placeholder), range))
            .0
    }

    pub(crate) fn and(&mut self, name: Name, op: NarrowOp, range: TextRange) {
        let existing_op = self.get_or_placeholder(name, range);
        existing_op.and(op)
    }

    pub(crate) fn and_all(&mut self, other: Self) {
        let mut seen = SmallSet::new();
        for (name, (op, range)) in other.0 {
            seen.insert(name.clone());
            self.and(name, op, range);
        }
        // For names present in `self` but not `other`, `And` their narrows with a placeholder.
        // This ensures that if a sub-pattern can't prove something, we don't claim we proved it.
        let unmerged_names: Vec<_> = self
            .0
            .keys()
            .filter_map(|name| {
                if seen.contains(name) {
                    None
                } else {
                    Some(name.clone())
                }
            })
            .collect();
        for name in unmerged_names {
            if let Entry::Occupied(mut entry) = self.0.entry(name) {
                entry
                    .get_mut()
                    .0
                    .and(NarrowOp::Atomic(None, AtomicNarrowOp::Placeholder));
            }
        }
    }

    fn or(&mut self, name: Name, op: NarrowOp, range: TextRange) {
        let existing_op = self.get_or_placeholder(name, range);
        existing_op.or(op)
    }

    pub(crate) fn or_all(&mut self, other: Self) {
        let mut seen = SmallSet::new();
        for (name, (op, range)) in other.0 {
            seen.insert(name.clone());
            self.or(name, op, range);
        }
        // For names present in `self` but not `other`, `Or` their narrows with a placeholder
        let unmerged_names: Vec<_> = self
            .0
            .keys()
            .filter_map(|name| {
                if seen.contains(name) {
                    None
                } else {
                    Some(name.clone())
                }
            })
            .collect();
        for name in unmerged_names {
            if let Entry::Occupied(mut entry) = self.0.entry(name) {
                entry
                    .get_mut()
                    .0
                    .or(NarrowOp::Atomic(None, AtomicNarrowOp::Placeholder));
            }
        }
    }

    /// Adds the atomic `op` on `subject`, which narrows the facets of the subject if it has any,
    /// combined with `and` with any operation already on the name of the subject.
    fn and_atomic_for_subject(
        &mut self,
        subject: NarrowingSubject,
        op: AtomicNarrowOp,
        range: TextRange,
    ) {
        let (name, prop) = match subject {
            NarrowingSubject::Name(name) => (name, None),
            NarrowingSubject::Facets(name, facets) => (name, Some(facets)),
        };
        if let Some((existing, _)) = self.0.get_mut(&name) {
            existing.and(NarrowOp::Atomic(prop, op));
        } else {
            self.0.insert(name, (NarrowOp::Atomic(prop, op), range));
        }
    }

    pub(crate) fn and_single_narrow_op(
        &mut self,
        expr: &Expr,
        op: AtomicNarrowOp,
        range: TextRange,
    ) {
        for subject in expr_to_subjects(expr) {
            self.and_atomic_for_subject(subject, op.clone(), range);
        }
    }

    pub(crate) fn from_single_narrow_op(left: &Expr, op: AtomicNarrowOp, range: TextRange) -> Self {
        let mut narrow_ops = Self::new();
        narrow_ops.and_single_narrow_op(left, op, range);
        narrow_ops
    }

    pub(crate) fn from_expr(builder: &BindingsBuilder, test: Option<&Expr>) -> Self {
        Self::from_expr_helper(builder, test, StoredConditions::Expand(SmallSet::new()))
    }

    /// The narrows of one comparison, `left cmp_op right`: of `left`, or of the argument of a
    /// `len()`, `type()` or `getattr()` call in `left`, and, for a string literal `in` a mapping,
    /// of the mapping.
    fn from_comparison(
        builder: &BindingsBuilder,
        left: &Expr,
        cmp_op: CmpOp,
        right: &Expr,
    ) -> Self {
        let mut left = left;
        // If the left expression is a call to `getattr()` we store attribute name and default
        let mut getattr_name = None;
        let mut special_export = None;
        // If the left expression is a call to `len()` or `type()`, we're narrowing the first argument
        if let Expr::Call(ExprCall {
            func, arguments, ..
        }) = left
            && arguments.args.len() == 1
            && arguments.keywords.is_empty()
        {
            special_export = builder.as_special_export(func);
            if matches!(
                special_export,
                Some(SpecialExport::Len | SpecialExport::BuiltinsType)
            ) {
                left = &arguments.args[0];
            }
        }
        // If we have something like `getattr(x, "attr") != None` or `getattr(x, "attr", None) is not None`
        // we can perform a `hasattr(x, "attr")` narrow.
        if let Expr::Call(ExprCall {
            func, arguments, ..
        }) = left
            && arguments.keywords.is_empty()
            && (arguments.args.len() == 2
                || (arguments.args.len() == 3 && matches!(arguments.args[2], Expr::NoneLiteral(_))))
            && let Expr::StringLiteral(ExprStringLiteral { value, .. }) = &arguments.args[1]
        {
            special_export = builder.as_special_export(func);
            if matches!(special_export, Some(SpecialExport::GetAttr)) {
                left = &arguments.args[0];
                getattr_name = Some(Name::new(value.to_string()));
            }
        }
        let range = right.range();
        let op = match (cmp_op, special_export) {
            (CmpOp::Is | CmpOp::Eq, Some(SpecialExport::BuiltinsType)) => {
                AtomicNarrowOp::TypeEq(right.clone())
            }
            (CmpOp::IsNot | CmpOp::NotEq, Some(SpecialExport::BuiltinsType)) => {
                AtomicNarrowOp::TypeNotEq(right.clone())
            }
            (CmpOp::IsNot | CmpOp::NotEq, Some(SpecialExport::GetAttr))
                if matches!(right, Expr::NoneLiteral(_))
                    && let Some(attr) = &getattr_name =>
            {
                AtomicNarrowOp::HasAttr(attr.clone())
            }
            (_, Some(SpecialExport::GetAttr)) => return Self::new(),
            (CmpOp::Is, None) => AtomicNarrowOp::Is(right.clone()),
            (CmpOp::IsNot, None) => AtomicNarrowOp::IsNot(right.clone()),
            (CmpOp::Eq, Some(SpecialExport::Len)) => AtomicNarrowOp::LenEq(right.clone()),
            (CmpOp::NotEq, Some(SpecialExport::Len)) => AtomicNarrowOp::LenNotEq(right.clone()),
            (CmpOp::Gt, Some(SpecialExport::Len)) => AtomicNarrowOp::LenGt(right.clone()),
            (CmpOp::GtE, Some(SpecialExport::Len)) => AtomicNarrowOp::LenGte(right.clone()),
            (CmpOp::Lt, Some(SpecialExport::Len)) => AtomicNarrowOp::LenLt(right.clone()),
            (CmpOp::LtE, Some(SpecialExport::Len)) => AtomicNarrowOp::LenLte(right.clone()),
            (CmpOp::Eq, _) => AtomicNarrowOp::Eq(right.clone()),
            (CmpOp::NotEq, _) => AtomicNarrowOp::NotEq(right.clone()),
            (CmpOp::Gt, None) => AtomicNarrowOp::Gt(right.clone()),
            (CmpOp::GtE, None) => AtomicNarrowOp::Gte(right.clone()),
            (CmpOp::Lt, None) => AtomicNarrowOp::Lt(right.clone()),
            (CmpOp::LtE, None) => AtomicNarrowOp::Lte(right.clone()),
            (CmpOp::In | CmpOp::NotIn, None)
                if let Expr::StringLiteral(ExprStringLiteral { value: key, .. }) = left =>
            {
                let key = Name::new(key.to_string());
                let op = if cmp_op == CmpOp::In {
                    AtomicNarrowOp::HasKey(key)
                } else {
                    AtomicNarrowOp::NotHasKey(key)
                };
                return Self::from_single_narrow_op(right, op, range);
            }
            (CmpOp::In, None) => AtomicNarrowOp::In(right.clone()),
            (CmpOp::NotIn, None) => AtomicNarrowOp::NotIn(right.clone()),
            _ => return Self::new(),
        };
        Self::from_single_narrow_op(left, op, range)
    }

    fn from_expr_helper<'a>(
        builder: &BindingsBuilder,
        test: Option<&'a Expr>,
        seen: StoredConditions<'a>,
    ) -> Self {
        let Some(test) = test else {
            return Self::new();
        };
        match test {
            Expr::Compare(ExprCompare {
                node_index: _,
                range: _,
                ops: cmp_ops,
                operands,
            }) => {
                // `a < b < c` is `a < b and b < c`, with `b` evaluated once, so each comparison
                // narrows its own left operand. A comparison that narrows nothing is still a test
                // that may fail, which `and_all` records for the names the others narrow.
                let mut comparisons = cmp_ops.iter().enumerate().map(|(i, cmp_op)| {
                    let right = &operands[i + 1];
                    let mut narrow_ops =
                        Self::from_comparison(builder, &operands[i], *cmp_op, right);
                    // An earlier operand that `is` chains to the left operand is the same object,
                    // and one that `is` or `==` chains to it is equal to it, so `left is right`, or
                    // `left == right`, holds for it too: `a is b is None` narrows `a` to `None`.
                    if matches!(cmp_op, CmpOp::Is | CmpOp::Eq) {
                        for j in (0..i).rev() {
                            match cmp_ops[j] {
                                CmpOp::Is => {}
                                CmpOp::Eq if *cmp_op == CmpOp::Eq => {}
                                _ => break,
                            }
                            narrow_ops.and_all(Self::from_comparison(
                                builder,
                                &operands[j],
                                *cmp_op,
                                right,
                            ));
                        }
                    }
                    narrow_ops
                });
                let mut narrow_ops = comparisons
                    .next()
                    .expect("a comparison has at least one operator");
                for comparison in comparisons {
                    narrow_ops.and_all(comparison);
                }
                narrow_ops
            }
            Expr::BoolOp(ExprBoolOp {
                node_index: _,
                range: _,
                op,
                values,
            }) => {
                let extend = match op {
                    BoolOp::And => NarrowOps::and_all,
                    BoolOp::Or => NarrowOps::or_all,
                };
                let mut exprs = values.iter().filter(|expr| {
                    !matches!(
                        (op, expr),
                        (
                            BoolOp::And,
                            Expr::BooleanLiteral(ExprBooleanLiteral { value: true, .. })
                        ) | (
                            BoolOp::Or,
                            Expr::BooleanLiteral(ExprBooleanLiteral { value: false, .. })
                        )
                    )
                });
                let mut narrow_ops = Self::from_expr_helper(builder, exprs.next(), seen.clone());
                for next_val in exprs {
                    extend(
                        &mut narrow_ops,
                        Self::from_expr_helper(builder, Some(next_val), seen.clone()),
                    )
                }
                narrow_ops
            }
            Expr::UnaryOp(ExprUnaryOp {
                node_index: _,
                range: _,
                op: UnaryOp::Not,
                operand: e,
            }) => Self::from_expr_helper(builder, Some(e), seen).negate(),
            Expr::Call(
                test @ ExprCall {
                    node_index: _,
                    range_start: _,
                    func,
                    arguments,
                },
            ) if matches!(
                builder.as_special_export(func),
                Some(SpecialExport::Bool | SpecialExport::OperatorTruth)
            ) && arguments.args.len() == 1
                && arguments.keywords.is_empty() =>
            {
                Self::from_single_narrow_op(
                    &arguments.args[0],
                    AtomicNarrowOp::IsTruthy,
                    test.range(),
                )
            }
            Expr::Call(
                test @ ExprCall {
                    node_index: _,
                    range_start: _,
                    func,
                    arguments,
                },
            ) if let Some((iterable, op)) = Self::element_none_check(builder, func, arguments) => {
                Self::from_single_narrow_op(iterable, op, test.range())
            }
            Expr::Call(
                test @ ExprCall {
                    node_index: _,
                    range_start: _,
                    func,
                    arguments,
                },
            ) if builder.as_special_export(func) == Some(SpecialExport::HasAttr)
                && arguments.args.len() == 2
                && arguments.keywords.is_empty()
                && let Expr::StringLiteral(ExprStringLiteral { value, .. }) =
                    &arguments.args[1] =>
            {
                Self::from_single_narrow_op(
                    &arguments.args[0],
                    AtomicNarrowOp::HasAttr(Name::new(value.to_string())),
                    test.range(),
                )
            }
            Expr::Call(
                test @ ExprCall {
                    node_index: _,
                    range_start: _,
                    func,
                    arguments,
                },
            ) if builder.as_special_export(func) == Some(SpecialExport::GetAttr)
                && (arguments.args.len() == 2 || arguments.args.len() == 3)
                && arguments.keywords.is_empty()
                && let Expr::StringLiteral(ExprStringLiteral { value, .. }) =
                    &arguments.args[1] =>
            {
                Self::from_single_narrow_op(
                    &arguments.args[0],
                    AtomicNarrowOp::GetAttr(
                        Name::new(value.to_string()),
                        if arguments.args.len() == 2 {
                            None
                        } else {
                            Some(Box::new(arguments.args[2].clone()))
                        },
                    ),
                    test.range(),
                )
            }
            e @ Expr::Call(call) if dict_get_subject_for_call_expr(call).is_some() => {
                // When the guard is something like `x.get("key")`, we narrow it like `x["key"]` if `x` resolves to a dict
                // in the answers step.
                // This cannot be a TypeGuard/TypeIs function call, since the first argument is a string literal
                Self::from_single_narrow_op(e, AtomicNarrowOp::IsTruthy, e.range())
            }
            Expr::Call(
                test @ ExprCall {
                    node_index: _,
                    range_start: _,
                    func,
                    arguments: args @ Arguments { args: posargs, .. },
                },
            ) if !posargs.is_empty() => {
                // This may be a function call that narrows the type of its first argument. Record
                // it as a possible narrowing operation that we'll resolve in the answers phase.
                Self::from_single_narrow_op(
                    &posargs[0],
                    AtomicNarrowOp::Call(Box::new((**func).clone()), args.clone()),
                    test.range(),
                )
            }
            Expr::Named(named) => {
                let mut target_narrow = Self::from_single_narrow_op(
                    &named.target,
                    AtomicNarrowOp::IsTruthy,
                    named.target.range(),
                );
                // Where this test is known to have passed, the target holds the assigned value,
                // even if the walrus sits in a later operand of a boolean operation and the
                // flow after the operation merges it with the earlier value of the name.
                if let Expr::Name(name) = &*named.target
                    && let Some(value) =
                        builder.promised_idx(&Key::Definition(ShortIdentifier::expr_name(name)))
                {
                    for (op, _) in target_narrow.0.values_mut() {
                        let is_truthy = mem::replace(
                            op,
                            NarrowOp::Atomic(None, AtomicNarrowOp::WalrusValue(value)),
                        );
                        op.and(is_truthy);
                    }
                }
                let value_narrow =
                    Self::from_expr_helper(builder, Some(*named.value.clone()).as_ref(), seen);
                // Merge the entries from the two `NarrowOps`
                // We don't use `and_all` because it always generates placeholders when the entry is not present.
                // This causes `Or` ops to be generated when the narrowing is negated, which is correct for
                // unrelated narrows but undesirable here because we know these two narrows are either both true or both false.
                for (name, (op, range)) in value_narrow.0 {
                    let existing_entry = target_narrow.0.entry(name);
                    match existing_entry {
                        Entry::Occupied(mut entry) => {
                            entry.get_mut().0.and(op.clone());
                        }
                        Entry::Vacant(entry) => {
                            entry.insert((op, range));
                        }
                    };
                }
                target_narrow
            }
            e @ Expr::Name(name) => {
                let mut seen = match seen {
                    StoredConditions::Expand(seen) => seen,
                    StoredConditions::Probe(seen) if seen.contains(name.id()) => {
                        return Self::new();
                    }
                    // An unseen name always contributes its own truthiness test. Probing its
                    // definition too would expand the chain twice at every join.
                    StoredConditions::Probe(_) => {
                        return Self::from_single_narrow_op(e, AtomicNarrowOp::IsTruthy, e.range());
                    }
                };
                if !seen.insert(name.id()) {
                    Self::new()
                } else {
                    // Look up the definition of `name`, or the branch of a join of its values that
                    // holds a condition (see `JoinBranchNarrow`).
                    let (original_idx, original_expr, join_branch) =
                        match Self::get_original_binding(builder, name) {
                            Some((idx, Some(Binding::NameAssign(name_assign)))) => {
                                (Some(idx), Some(&*name_assign.expr), None)
                            }
                            Some((phi, Some(Binding::Phi(_, branches, _)))) => {
                                match Self::condition_branches(builder, branches, &seen) {
                                    Some((holding, idx, expr)) => {
                                        (Some(idx), Some(expr), Some((phi, holding)))
                                    }
                                    None => (None, None, None),
                                }
                            }
                            _ => (None, None, None),
                        };
                    let condition_end =
                        original_expr.map_or(TextSize::default(), |e| e.range().end());
                    let written_after_read =
                        original_idx.and_then(|idx| builder.condition_writes.get(&idx));
                    let mut ops = Self::from_expr_helper(
                        builder,
                        original_expr,
                        StoredConditions::Expand(seen),
                    );
                    ops.0 = ops
                        .0
                        .into_iter()
                        .filter_map(|(name, (op, op_range))| {
                            let op = Self::without_stale_tests(
                                builder,
                                &name,
                                op,
                                op_range,
                                condition_end,
                                written_after_read.is_some_and(|names| names.contains(&name)),
                            )?;
                            let op = match &join_branch {
                                Some((phi, branches)) => {
                                    NarrowOp::JoinBranch(Box::new(JoinBranchNarrow {
                                        phi: *phi,
                                        branches: branches.clone(),
                                        op,
                                    }))
                                }
                                None => op,
                            };
                            Some((name, (op, op_range)))
                        })
                        .collect();
                    // Merge the narrow ops from the original definition with IsTruthy(name).
                    ops.0.insert(
                        name.id.clone(),
                        (NarrowOp::Atomic(None, AtomicNarrowOp::IsTruthy), e.range()),
                    );
                    ops
                }
            }
            e => Self::from_single_narrow_op(e, AtomicNarrowOp::IsTruthy, e.range()),
        }
    }

    /// Matches `any(x is None for x in S)` and `all(x is not None for x in S)`, where the
    /// callee is the builtin and the generator is single, unconditional and synchronous.
    /// Returns `S` and the op describing the call being true.
    fn element_none_check<'a>(
        builder: &BindingsBuilder,
        func: &Expr,
        arguments: &'a Arguments,
    ) -> Option<(&'a Expr, AtomicNarrowOp)> {
        if !arguments.keywords.is_empty() {
            return None;
        }
        let [Expr::Generator(generator)] = &*arguments.args else {
            return None;
        };
        let [comprehension] = &*generator.generators else {
            return None;
        };
        let Expr::Compare(ExprCompare { ops, operands, .. }) = &*generator.elt else {
            return None;
        };
        let ([op], [Expr::Name(elt), Expr::NoneLiteral(_)], Expr::Name(target)) =
            (&**ops, &**operands, &comprehension.target)
        else {
            return None;
        };
        if elt.id != target.id || !comprehension.ifs.is_empty() || comprehension.is_async {
            return None;
        }
        let op = match (builder.as_special_export(func)?, op) {
            (SpecialExport::Any, CmpOp::Is) => AtomicNarrowOp::AnyElementIsNone,
            (SpecialExport::All, CmpOp::IsNot) => AtomicNarrowOp::NoElementIsNone,
            _ => return None,
        };
        Some((&comprehension.iter, op))
    }

    /// The values of the branches of a join of a name's values that hold the only stored condition
    /// among them that narrows, with that condition's binding and expression, if there is one. Two
    /// assignments of the same test of the same values are one condition, the earlier one: its
    /// tests hold wherever the later one's do, unless a value changes after it, which makes them
    /// stale (see `without_stale_tests`).
    fn condition_branches<'a>(
        builder: &'a BindingsBuilder,
        branches: &[BranchInfo],
        seen: &SmallSet<&'a Name>,
    ) -> Option<(Box<[Idx<Key>]>, Idx<Key>, &'a Expr)> {
        #[cfg(test)]
        if builder.module_info.name().as_str() == "main" {
            tests::CONDITION_JOINS.set(tests::CONDITION_JOINS.get() + 1);
        }
        let mut found: Option<(Idx<Key>, &'a Expr)> = None;
        let mut holding = Vec::new();
        for branch in branches {
            let Some((idx, Some(Binding::NameAssign(name_assign)))) =
                Self::original_binding(builder, branch.value_key)
            else {
                continue;
            };
            let expr = &*name_assign.expr;
            match found {
                Some((condition, _)) if condition == idx => {}
                Some((_, earlier)) if Self::same_test(builder, earlier, expr) => {
                    if expr.range().start() < earlier.range().start() {
                        found = Some((idx, expr));
                    }
                }
                _ => {
                    if Self::from_expr_helper(builder, Some(expr), StoredConditions::Probe(seen))
                        .0
                        .is_empty()
                    {
                        continue;
                    }
                    if found.is_some() {
                        return None;
                    }
                    found = Some((idx, expr));
                }
            }
            holding.push(branch.value_key);
        }
        let (idx, expr) = found?;
        Some((holding.into_boxed_slice(), idx, expr))
    }

    /// Whether two conditions are the same test of the same values: equal expressions that test
    /// literals and names, combined by comparisons, `and`, `or`, `not` and calls of a name, where
    /// each name's read finds the same value and narrow in both. An attribute, an item or a call's
    /// result can change between the two, even where the name it starts from keeps its value and
    /// narrow, so a test of one is not the same test.
    fn same_test(builder: &BindingsBuilder, a: &Expr, b: &Expr) -> bool {
        /// An operand of a test: a literal, a name, or a tuple of them.
        fn operand<'a>(expr: &'a Expr, names: &mut Vec<&'a ExprName>) -> bool {
            match expr {
                Expr::Name(name) => {
                    names.push(name);
                    true
                }
                Expr::Tuple(x) => x.elts.iter().all(|elt| operand(elt, names)),
                Expr::UnaryOp(x) => operand(&x.operand, names),
                e => Ast::is_literal(e),
            }
        }
        fn test<'a>(expr: &'a Expr, names: &mut Vec<&'a ExprName>) -> bool {
            match expr {
                Expr::BoolOp(x) => x.values.iter().all(|value| test(value, names)),
                Expr::UnaryOp(ExprUnaryOp {
                    op: UnaryOp::Not,
                    operand,
                    ..
                }) => test(operand, names),
                Expr::Compare(x) => x.operands.iter().all(|other| operand(other, names)),
                Expr::Call(x) => {
                    matches!(&*x.func, Expr::Name(_))
                        && operand(&x.func, names)
                        && x.arguments.args.iter().all(|arg| operand(arg, names))
                        && x.arguments
                            .keywords
                            .iter()
                            .all(|keyword| operand(&keyword.value, names))
                }
                e => operand(e, names),
            }
        }
        if ComparableExpr::from(a) != ComparableExpr::from(b) {
            return false;
        }
        let (mut in_a, mut in_b) = (Vec::new(), Vec::new());
        if !test(a, &mut in_a) || !test(b, &mut in_b) {
            return false;
        }
        // The narrows that evaluating either condition makes, for its later operands and for the
        // code after it, which joins its short-circuit paths again, are the same in both: the
        // name's narrow from before them is what decides its type.
        let made_by_a_test = |idx: Idx<Key>| {
            let range = builder.idx_to_key(idx).range();
            a.range().contains_range(range) || b.range().contains_range(range)
        };
        let before_tests = |mut idx: Idx<Key>| {
            while made_by_a_test(idx) {
                match builder.idx_to_binding(idx) {
                    Some(
                        Binding::Narrow(base, ..) | Binding::Phi(JoinStyle::NarrowOf(base), ..),
                    ) => idx = *base,
                    _ => break,
                }
            }
            idx
        };
        in_a.iter().zip(&in_b).all(|(a, b)| {
            let read = |name: &ExprName| {
                builder
                    .keys_at_name_read(ShortIdentifier::expr_name(name))
                    .map(|(narrowed, value)| (before_tests(narrowed), value))
            };
            read(a).is_some() && read(a) == read(b)
        })
    }

    /// The binding that defines the value `idx`, through forwards and the gates of the values
    /// that a join takes only where their paths are live (see `Binding::Gated`).
    fn original_binding<'a>(
        builder: &'a BindingsBuilder,
        mut idx: Idx<Key>,
    ) -> Option<(Idx<Key>, Option<&'a Binding>)> {
        loop {
            match builder.get_original_binding(idx)? {
                (_, Some(Binding::Gated(x))) => idx = x.1,
                found => return Some(found),
            }
        }
    }

    fn get_original_binding<'a>(
        builder: &'a BindingsBuilder,
        name: &ExprName,
    ) -> Option<(Idx<Key>, Option<&'a Binding>)> {
        let name = ShortIdentifier::expr_name(name);
        Self::original_binding(builder, builder.value_idx_at_name_read(name)?)
    }

    /// `op`, a narrow of `name` that a stored condition made, with each test that may no longer
    /// hold where the condition is read replaced with the unknown test (`Placeholder`), as for an
    /// operand of an `and` that narrows nothing. Both paths of the condition stay sound: after
    /// `ok = x is not None and x in xs`, `ok` narrows `x` where it is true and nothing where it is
    /// false. Returns `None` if no test still holds. The condition that made `op` ends at
    /// `condition_end`, and `written_in_condition` says whether it assigns `name` after reading it.
    fn without_stale_tests(
        builder: &BindingsBuilder,
        name: &Name,
        op: NarrowOp,
        op_range: TextRange,
        condition_end: TextSize,
        written_in_condition: bool,
    ) -> Option<NarrowOp> {
        let without_stale_subtests = |ops: Vec<NarrowOp>| {
            let mut any_holds = false;
            let ops = ops
                .into_iter()
                .map(|op| {
                    match Self::without_stale_tests(
                        builder,
                        name,
                        op,
                        op_range,
                        condition_end,
                        written_in_condition,
                    ) {
                        Some(op) => {
                            any_holds = true;
                            op
                        }
                        None => NarrowOp::Atomic(None, AtomicNarrowOp::Placeholder),
                    }
                })
                .collect();
            any_holds.then_some(ops)
        };
        match op {
            NarrowOp::And(ops) => without_stale_subtests(ops).map(NarrowOp::And),
            NarrowOp::Or(ops) => without_stale_subtests(ops).map(NarrowOp::Or),
            NarrowOp::JoinBranch(narrow) => Self::without_stale_tests(
                builder,
                name,
                narrow.op.clone(),
                op_range,
                condition_end,
                written_in_condition,
            )
            .map(|op| narrow.map(|_| op)),
            // Writing or deleting an attribute of `name` binds `name` again, which the check sees,
            // but deleting an item does not, so a facet is checked only if it is a chain of
            // attributes.
            NarrowOp::Atomic(Some(ref facet), _)
                if !matches!(facet.origin, FacetOrigin::Direct)
                    || facet
                        .chain
                        .facets()
                        .iter()
                        .any(|kind| !matches!(kind, UnresolvedFacetKind::Attribute(_))) =>
            {
                None
            }
            NarrowOp::Atomic(ref facet, ref atomic) => {
                let holds = Self::op_is_still_valid(
                    builder,
                    name,
                    facet.is_some(),
                    atomic,
                    op_range,
                    condition_end,
                    written_in_condition,
                );
                holds.then_some(op)
            }
        }
    }

    fn op_is_still_valid(
        builder: &BindingsBuilder,
        name: &Name,
        is_facet: bool,
        op: &AtomicNarrowOp,
        op_range: TextRange,
        condition_end: TextSize,
        written_in_condition: bool,
    ) -> bool {
        // Check (1) if `op` checks a property of `name` that can't be invalidated without
        // reassigning `name` and (2) whether `name` is reassigned after `op` is computed.
        match op {
            AtomicNarrowOp::Is(..)
            | AtomicNarrowOp::IsNot(..)
            | AtomicNarrowOp::Eq(..)
            | AtomicNarrowOp::NotEq(..)
            | AtomicNarrowOp::Gt(..)
            | AtomicNarrowOp::Gte(..)
            | AtomicNarrowOp::Lt(..)
            | AtomicNarrowOp::Lte(..)
            | AtomicNarrowOp::NotGt(..)
            | AtomicNarrowOp::NotGte(..)
            | AtomicNarrowOp::NotLt(..)
            | AtomicNarrowOp::NotLte(..)
            // Technically the `__class__` attribute can be mutated, but code that does that
            // probably isn't statically analyzable anyway.
            | AtomicNarrowOp::IsInstance(..)
            | AtomicNarrowOp::IsNotInstance(..)
            | AtomicNarrowOp::IsSubclass(..)
            | AtomicNarrowOp::IsNotSubclass(..)
            | AtomicNarrowOp::TypeEq(..)
            | AtomicNarrowOp::TypeNotEq(..)
            // The len ops are only applied to tuples, which are immutable.
            | AtomicNarrowOp::LenEq(..)
            | AtomicNarrowOp::LenNotEq(..)
            | AtomicNarrowOp::LenGt(..)
            | AtomicNarrowOp::LenGte(..)
            | AtomicNarrowOp::LenLt(..)
            | AtomicNarrowOp::LenLte(..)
            // Non-concrete union members are unchanged, and concrete tuple elements cannot
            // become `None` without reassigning the subject.
            | AtomicNarrowOp::AnyElementIsNone
            | AtomicNarrowOp::NoElementIsNone
            // This is technically unsafe, because it marks arbitrary TypeGuard/TypeIs results
            // as still valid, but we need to allow this for `isinstance` and friends to work.
            | AtomicNarrowOp::Call(..)
            | AtomicNarrowOp::NotCall(..)
            // The only objects that have different truthy and falsy types
            // (True vs. False, empty vs. non-empty tuple, etc.) are immutable.
            | AtomicNarrowOp::IsTruthy
            | AtomicNarrowOp::IsFalsy
            | AtomicNarrowOp::Placeholder
            | AtomicNarrowOp::ClassCoverageGate(..)
            | AtomicNarrowOp::ClassCoverageGateNeg(..) => {
                // Make sure the last definition of `name` is before the narrowing operation, so
                // we know `name` hasn't been redefined post-narrowing. A name read through all of
                // its definitions in an enclosing scope (`Anywhere`) may be assigned after a
                // condition outside this scope, such as one before the definition of a nested
                // function.
                let is_before = |idx: Option<FlowIdx>, end: TextSize| match idx {
                    Some(FlowIdx::Key(idx)) => {
                        let key = builder.idx_to_key(idx);
                        key.range().end() <= end
                            && !(matches!(key, Key::Anywhere(..))
                                && !builder
                                    .scopes
                                    .current_scope_range()
                                    .contains_range(op_range))
                    }
                    // The loop the narrow is in may redefine the name.
                    Some(FlowIdx::LoopHead(_)) => false,
                    None => true,
                };
                if !is_facet {
                    return is_before(
                        builder.scopes.binding_idx_for_name(name).map(|(idx, _)| idx),
                        op_range.start(),
                    );
                }
                // A test of an attribute of `name` is stale once `name`, the attribute, or an
                // attribute before it in the chain is written after the test. Within the condition
                // the only writes are walruses, which assign names, and the binder records which
                // names the condition writes after first reading them (`condition_writes`): the
                // condition's own merges and narrows of `name` bind after the test without writing
                // it, so its bindings alone cannot tell. After the condition, an attribute is
                // written through a narrow of `name`, so its latest narrow, as well as its value,
                // must come before the condition ends.
                !written_in_condition
                    && is_before(builder.scopes.current_idx_for_name(name), condition_end)
            }
            _ => false,
        }
    }
}

/// Extract an integer index from a subscript slice expression.
/// Handles both positive literals like `0` and negative literals like `-1`
/// (which the AST represents as `UnaryOp(USub, NumberLiteral)`).
pub(crate) fn int_from_slice(slice: &Expr) -> Option<i64> {
    match slice {
        Expr::NumberLiteral(ExprNumberLiteral {
            value: Number::Int(idx),
            ..
        }) => idx.as_i64(),
        Expr::UnaryOp(ExprUnaryOp {
            op: UnaryOp::USub,
            operand,
            ..
        }) => {
            if let Expr::NumberLiteral(ExprNumberLiteral {
                value: Number::Int(idx),
                ..
            }) = &**operand
            {
                idx.as_i64().and_then(|i| i.checked_neg())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn facet_kind_for_slice(slice: &Expr) -> Option<UnresolvedFacetKind> {
    if let Some(idx) = int_from_slice(slice) {
        Some(UnresolvedFacetKind::Index(idx))
    } else if let Expr::Name(var) = slice {
        Some(UnresolvedFacetKind::VariableSubscript(var.clone()))
    } else if let Expr::StringLiteral(ExprStringLiteral { value: key, .. }) = slice {
        Some(UnresolvedFacetKind::Key(key.to_string()))
    } else {
        None
    }
}

fn parse_identifier_chain_inner(
    expr: &Expr,
    rev_chain: &mut Vec<UnresolvedFacetKind>,
    truncate_on_unknown_subscript: bool,
) -> Option<Identifier> {
    match expr {
        Expr::Name(name) => Some(Ast::expr_name_identifier(name.clone())),
        Expr::Attribute(attr) => {
            rev_chain.push(UnresolvedFacetKind::Attribute(attr.attr.id.clone()));
            parse_identifier_chain_inner(&attr.value, rev_chain, truncate_on_unknown_subscript)
        }
        Expr::Subscript(subscript) => {
            if let Some(kind) = facet_kind_for_slice(&subscript.slice) {
                rev_chain.push(kind);
                parse_identifier_chain_inner(
                    &subscript.value,
                    rev_chain,
                    truncate_on_unknown_subscript,
                )
            } else if truncate_on_unknown_subscript {
                rev_chain.clear();
                parse_identifier_chain_inner(
                    &subscript.value,
                    rev_chain,
                    truncate_on_unknown_subscript,
                )
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Given an expression, determine whether it is a chain of properties (attribute/concrete index) rooted at a name,
/// and if so, return the name and the chain of properties.
/// For example: x.y.[0].z
pub(crate) fn identifier_and_chain_for_expr(
    expr: &Expr,
) -> Option<(Identifier, UnresolvedFacetChain)> {
    let mut rev_chain = Vec::new();
    let id = parse_identifier_chain_inner(expr, &mut rev_chain, false)?;
    let mut chain = Vec1::try_from_vec(rev_chain).ok()?;
    chain.reverse();
    Some((id, UnresolvedFacetChain::new(chain)))
}

/// Similar to identifier_and_chain_for_expr, except if we encounter a non-concrete subscript in the chain
/// we only return the prefix before that location.
/// For example: w.x[y].z -> w.x
pub(crate) fn identifier_and_chain_prefix_for_expr(
    expr: &Expr,
) -> Option<(Identifier, Vec<UnresolvedFacetKind>)> {
    if matches!(expr, Expr::Name(_)) {
        return None;
    }
    let mut rev_chain = Vec::new();
    let id = parse_identifier_chain_inner(expr, &mut rev_chain, true)?;
    rev_chain.reverse();
    Some((id, rev_chain))
}

// Handle narrowing on `dict.get("key")`. During solving, if the resolved
// type of the object is not a subtype of `dict`, we will not perform any narrowing.
fn dict_get_subject_for_call_expr(call_expr: &ExprCall) -> Option<NarrowingSubject> {
    let func = &call_expr.func;
    let arguments = &call_expr.arguments;
    if arguments.keywords.is_empty()
        && arguments.args.len() == 1
        && let Some(first_arg) = arguments.args.first()
        && let Expr::Attribute(attr) = &**func
        && attr.attr.id.as_str() == "get"
        && let Expr::StringLiteral(ExprStringLiteral { value, .. }) = first_arg
    {
        let key = value.to_string();
        if let Some((identifier, facets)) = identifier_and_chain_for_expr(&attr.value) {
            // x.y.z.get("key")
            let props = Vec1::from_vec_push(
                facets.facets().to_vec(),
                UnresolvedFacetKind::Key(key.clone()),
            );
            return Some(NarrowingSubject::Facets(
                identifier.id,
                FacetSubject {
                    chain: UnresolvedFacetChain::new(props),
                    origin: FacetOrigin::GetMethod,
                    allow_never_collapse: false,
                },
            ));
        } else if let Expr::Name(name) = &*attr.value {
            // x.get("key")
            return Some(NarrowingSubject::Facets(
                name.id.clone(),
                FacetSubject {
                    chain: UnresolvedFacetChain::new(Vec1::new(UnresolvedFacetKind::Key(key))),
                    origin: FacetOrigin::GetMethod,
                    allow_never_collapse: false,
                },
            ));
        }
    }
    None
}

pub(crate) fn expr_to_subjects(expr: &Expr) -> Vec<NarrowingSubject> {
    fn f(expr: &Expr, res: &mut Vec<NarrowingSubject>) {
        match expr {
            Expr::Name(name) => res.push(NarrowingSubject::Name(name.id.clone())),
            Expr::Attribute(_) | Expr::Subscript(_) => {
                if let Some((identifier, facets)) = identifier_and_chain_for_expr(expr) {
                    res.push(NarrowingSubject::Facets(
                        identifier.id,
                        FacetSubject {
                            chain: facets,
                            origin: FacetOrigin::Direct,
                            allow_never_collapse: false,
                        },
                    ));
                }
            }
            Expr::Call(call) => {
                if let Some(subject) = dict_get_subject_for_call_expr(call) {
                    res.push(subject);
                }
            }
            Expr::Named(ExprNamed { target, value, .. }) => {
                f(target, res);
                f(value, res);
            }
            _ => {}
        }
    }
    let mut res = Vec::new();
    f(expr, &mut res);
    res
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fmt::Write;

    use pyrefly_util::thread_pool::ThreadCount;

    use crate::test::util::TestEnv;
    use crate::test::util::testcase_for_macro;

    thread_local! {
        pub(super) static CONDITION_JOINS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn test_stored_condition_chain() -> anyhow::Result<()> {
        let mut source = String::from(
            r#"
from typing import assert_type

class Lock:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

def g() -> None: ...

def f(x: int | None) -> None:
    b0 = x is not None
"#,
        );
        let depth = 8;
        for i in 0..depth {
            let assign = format!("b{} = not b{i}", i + 1);
            writeln!(
                source,
                "    {assign}\n    with Lock():\n        g()\n        {assign}"
            )?;
        }
        writeln!(
            source,
            "    if b{depth}:\n        assert_type(x, int)\n    else:\n        assert_type(x, None)"
        )?;
        CONDITION_JOINS.set(0);
        testcase_for_macro(
            TestEnv::new().with_thread_count(ThreadCount::Inline),
            &source,
            file!(),
            line!(),
        )?;
        assert_eq!(CONDITION_JOINS.get(), depth);
        Ok(())
    }
}
