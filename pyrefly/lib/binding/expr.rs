/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::mem;

use pyrefly_config::error_kind::ErrorKind;
use pyrefly_graph::index::Idx;
use pyrefly_python::ast::Ast;
use pyrefly_python::dunder;
use pyrefly_python::module_path::ModuleStyle;
use pyrefly_python::short_identifier::ShortIdentifier;
use pyrefly_types::callable::unexpected_keyword;
use pyrefly_types::types::AnyStyle;
use pyrefly_util::visit::Visit;
use pyrefly_util::visit::VisitMut;
use ruff_python_ast::AtomicNodeIndex;
use ruff_python_ast::Comprehension;
use ruff_python_ast::Decorator;
use ruff_python_ast::Expr;
use ruff_python_ast::ExprAttribute;
use ruff_python_ast::ExprBinOp;
use ruff_python_ast::ExprBoolOp;
use ruff_python_ast::ExprCall;
use ruff_python_ast::ExprContext;
use ruff_python_ast::ExprLambda;
use ruff_python_ast::ExprName;
use ruff_python_ast::ExprNoneLiteral;
use ruff_python_ast::ExprStringLiteral;
use ruff_python_ast::ExprSubscript;
use ruff_python_ast::ExprYield;
use ruff_python_ast::ExprYieldFrom;
use ruff_python_ast::Identifier;
use ruff_python_ast::Operator;
use ruff_python_ast::StringLiteral;
use ruff_python_ast::name::Name;
use ruff_text_size::Ranged;
use ruff_text_size::TextRange;
use starlark_map::Hashed;
use thin_vec::ThinVec;
use vec1::Vec1;

use crate::binding::binding::Binding;
use crate::binding::binding::BindingDecorator;
use crate::binding::binding::BindingExpect;
use crate::binding::binding::BindingYield;
use crate::binding::binding::BindingYieldFrom;
use crate::binding::binding::ClassBodyUnknownName;
use crate::binding::binding::IsAsync;
use crate::binding::binding::Key;
use crate::binding::binding::KeyDecorator;
use crate::binding::binding::KeyExpect;
use crate::binding::binding::KeyYield;
use crate::binding::binding::KeyYieldFrom;
use crate::binding::binding::LambdaKind;
use crate::binding::binding::LinkedKey;
use crate::binding::binding::NarrowUseLocation;
use crate::binding::binding::PrivateAttributeAccessCheck;
use crate::binding::binding::ReadInitialization;
use crate::binding::binding::SuperStyle;
use crate::binding::bindings::BindingsBuilder;
use crate::binding::bindings::InitializationStatus;
use crate::binding::bindings::NameLookupResult;
use crate::binding::narrow::AtomicNarrowOp;
use crate::binding::narrow::NarrowOps;
use crate::binding::narrow::NarrowSource;
use crate::binding::raises::Op;
use crate::binding::raises::Raise;
use crate::binding::raises::condition_raises;
use crate::binding::raises::iteration_cannot_raise;
use crate::binding::raises::raise_flags;
use crate::binding::scope::FlowIdx;
use crate::binding::scope::FlowStyle;
use crate::binding::scope::NameReadInfo;
use crate::binding::scope::Scope;
use crate::binding::scope::TerminationKind;
use crate::binding::scope::TestPath;
use crate::binding::scope::is_constant_name;
use crate::export::deprecation::parse_deprecation;
use crate::export::special::SpecialExport;

/// Detect assignments to `__class__` in the current lambda scope before binding any reads.
fn assigns_dunder_class(expr: &Expr) -> bool {
    match expr {
        Expr::Named(named) if matches!(&*named.target, Expr::Name(name) if name.id == dunder::CLASS) => {
            true
        }
        // The defaults, but not the body, of a nested lambda execute in this scope.
        Expr::Lambda(lambda) => lambda.parameters.as_ref().is_some_and(|params| {
            params
                .iter_non_variadic_params()
                .filter_map(|param| param.default.as_deref())
                .any(assigns_dunder_class)
        }),
        _ => {
            let mut found = false;
            expr.recurse(&mut |child: &Expr| found = found || assigns_dunder_class(child));
            found
        }
    }
}

/// Match on an expression by name. Should be used only for special names that we essentially treat like keywords,
/// like reveal_type.
fn is_special_name(name: &str) -> bool {
    matches!(name, "reveal_type" | "assert_type")
}

/// Walk a chain of `Expr::Attribute` nodes (e.g. `a.b.c`) and collect the
/// base `ExprName` and attribute identifiers in order. Returns `None` if the
/// chain doesn't bottom out in a Name.
fn chase_static_attr_chain(mut expr: &Expr) -> Option<(ExprName, Vec1<Identifier>)> {
    let mut attrs = Vec::new();
    loop {
        match expr {
            Expr::Attribute(ExprAttribute { value, attr, .. }) => {
                attrs.push(attr.clone());
                expr = value;
            }
            Expr::Name(name) => {
                attrs.reverse();
                return Some((name.clone(), Vec1::try_from_vec(attrs).ok()?));
            }
            _ => return None,
        }
    }
}

/// Looking up names in an expression requires knowing the identity of the binding
/// we are computing for usage tracking.
///
/// There are some cases - particularly in type declaration contexts like annotations,
/// type variable declarations, and match patterns - that we want to skip for usage
/// tracking.
#[derive(Debug, Clone)]
pub(crate) enum Usage {
    /// Normal usage context that may pin partial types.
    /// The idx is the current binding being computed.
    CurrentIdx(Idx<Key>),
    /// Like `CurrentIdx`, but for a condition, such as an `if` test, whose names are narrowed
    /// afterward and so should not pin partial types.
    Condition(Idx<Key>),
    /// A name lookup that no binding owns, such as the argument of `reveal_type`, which observes
    /// a value without pinning its partial types.
    Inspection,
    /// The lookup of the name that a narrow applies to. It is not a read: the test that the narrow
    /// comes from read the name where it is evaluated, and checked its initialization there.
    Narrow,
    /// Static type context that does not pin partial types.
    Static(StaticUsage, Evaluation),
    /// An expression that no binding type-checks, such as an invalid assignment target.
    Unchecked,
}

/// The kind of static context a name is looked up in.
#[derive(Debug, Clone, Copy)]
pub(crate) enum StaticUsage {
    /// A type expression.
    TypeExpression(TypeExpressionContext),
    /// A value expression within a static context, such as the contents of `Literal[...]`.
    Value,
}

/// When a static context is evaluated, relative to the code around it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Evaluation {
    /// Where it appears, such as a legacy type alias value or a `cast` argument.
    Eager,
    /// After the code around it has run, such as a string annotation, any annotation when
    /// annotations are postponed, or a `type` statement value.
    Postponed,
}

/// Where a type expression appears, for the positions that need special handling.
#[derive(Debug, Clone, Copy)]
pub(crate) enum TypeExpressionContext {
    /// The value of a type alias. Names that resolve to type aliases produce
    /// `Binding::TypeAliasRef` instead of `Binding::Forward`.
    TypeAliasValue,
    /// Any other type expression, such as an annotation, a `cast` argument, or a legacy `TypeVar`
    /// argument.
    Other,
}

impl Usage {
    /// The usage for a condition within an expression that has this usage.
    pub(crate) fn as_condition(&self) -> Self {
        match self {
            Self::CurrentIdx(idx) | Self::Condition(idx) => Self::Condition(*idx),
            Self::Inspection | Self::Narrow | Self::Static(..) | Self::Unchecked => self.clone(),
        }
    }

    /// The usage for a type argument, preserving the context of an enclosing type expression.
    pub(crate) fn as_type(&self) -> Self {
        match self {
            Self::Static(StaticUsage::TypeExpression(_), _) => self.clone(),
            _ => Self::Static(
                StaticUsage::TypeExpression(TypeExpressionContext::Other),
                self.evaluation(),
            ),
        }
    }

    /// The usage for a value inside a static context, such as the contents of `Literal[...]`.
    pub(crate) fn as_static_value(&self) -> Self {
        Self::Static(StaticUsage::Value, self.evaluation())
    }

    /// The usage for the contents of a string annotation, a shape string, or a shape comment,
    /// none of which are evaluated where they appear.
    pub(crate) fn as_postponed(&self) -> Self {
        match self {
            Self::Static(kind, _) => Self::Static(*kind, Evaluation::Postponed),
            _ => self.clone(),
        }
    }

    /// The usage for the same read evaluated where it appears.
    pub(crate) fn as_eager(&self) -> Self {
        match self {
            Self::Static(kind, _) => Self::Static(*kind, Evaluation::Eager),
            _ => self.clone(),
        }
    }

    fn evaluation(&self) -> Evaluation {
        match self {
            Self::Static(_, evaluation) => *evaluation,
            Self::CurrentIdx(_)
            | Self::Condition(_)
            | Self::Inspection
            | Self::Narrow
            | Self::Unchecked => Evaluation::Eager,
        }
    }

    /// Whether this usage is in a static context that is evaluated after the code around it.
    pub(crate) fn is_postponed(&self) -> bool {
        matches!(self, Self::Static(_, Evaluation::Postponed))
    }

    /// Get the current binding idx, if any.
    pub(crate) fn current_idx(&self) -> Option<Idx<Key>> {
        match self {
            Usage::CurrentIdx(idx) | Usage::Condition(idx) => Some(*idx),
            Usage::Inspection | Usage::Narrow | Usage::Static(..) | Usage::Unchecked => None,
        }
    }

    /// Whether this usage context may pin partial types.
    pub(crate) fn may_pin_partial_type(&self) -> bool {
        matches!(self, Usage::CurrentIdx(_))
    }

    /// Whether this usage is in a static type.
    pub(crate) fn is_static(&self) -> bool {
        matches!(self, Usage::Static(..))
    }

    pub(crate) fn checks_initialization(&self) -> bool {
        !self.is_static() && !matches!(self, Usage::Narrow | Usage::Unchecked)
    }
}

enum TestAssertion {
    AssertTrue,
    AssertFalse,
    AssertIsNone,
    AssertIsNotNone,
    AssertIsInstance,
    AssertNotIsInstance,
    AssertIs,
    AssertIsNot,
    AssertEqual,
    AssertNotEqual,
    AssertIn,
    AssertNotIn,
}

impl TestAssertion {
    fn symmetric_narrow_ops(
        args: &[Expr],
        make_op: fn(Expr) -> AtomicNarrowOp,
    ) -> Option<NarrowOps> {
        let arg0 = args.first()?;
        let arg1 = args.get(1)?;
        let mut ops = NarrowOps::from_single_narrow_op(arg0, make_op(arg1.clone()), arg0.range());
        ops.and_single_narrow_op(arg1, make_op(arg0.clone()), arg1.range());
        Some(ops)
    }

    fn to_narrow_ops(&self, builder: &BindingsBuilder, args: &[Expr]) -> Option<NarrowOps> {
        match self {
            Self::AssertTrue if let Some(arg0) = args.first() => {
                Some(NarrowOps::from_expr(builder, Some(arg0)))
            }
            Self::AssertFalse if let Some(arg0) = args.first() => {
                Some(NarrowOps::from_expr(builder, Some(arg0)).negate())
            }
            Self::AssertIsNone if let Some(arg0) = args.first() => {
                Some(NarrowOps::from_single_narrow_op(
                    arg0,
                    AtomicNarrowOp::Is(Expr::NoneLiteral(ExprNoneLiteral {
                        node_index: AtomicNodeIndex::default(),
                        range: TextRange::default(),
                    })),
                    arg0.range(),
                ))
            }
            Self::AssertIsNotNone if let Some(arg0) = args.first() => {
                Some(NarrowOps::from_single_narrow_op(
                    arg0,
                    AtomicNarrowOp::IsNot(Expr::NoneLiteral(ExprNoneLiteral {
                        node_index: AtomicNodeIndex::default(),
                        range: TextRange::default(),
                    })),
                    arg0.range(),
                ))
            }
            Self::AssertIsInstance
                if let Some(arg0) = args.first()
                    && let Some(arg1) = args.get(1) =>
            {
                Some(NarrowOps::from_single_narrow_op(
                    arg0,
                    AtomicNarrowOp::IsInstance(arg1.clone(), NarrowSource::Call),
                    arg0.range(),
                ))
            }
            Self::AssertNotIsInstance
                if let Some(arg0) = args.first()
                    && let Some(arg1) = args.get(1) =>
            {
                Some(NarrowOps::from_single_narrow_op(
                    arg0,
                    AtomicNarrowOp::IsNotInstance(arg1.clone(), NarrowSource::Call),
                    arg0.range(),
                ))
            }
            Self::AssertEqual => Self::symmetric_narrow_ops(args, AtomicNarrowOp::Eq),
            Self::AssertNotEqual => Self::symmetric_narrow_ops(args, AtomicNarrowOp::NotEq),
            Self::AssertIs => Self::symmetric_narrow_ops(args, AtomicNarrowOp::Is),
            Self::AssertIsNot => Self::symmetric_narrow_ops(args, AtomicNarrowOp::IsNot),
            Self::AssertIn
                if let Some(arg0) = args.first()
                    && let Some(arg1) = args.get(1) =>
            {
                Some(NarrowOps::from_single_narrow_op(
                    arg0,
                    AtomicNarrowOp::In(arg1.clone()),
                    arg0.range(),
                ))
            }
            Self::AssertNotIn
                if let Some(arg0) = args.first()
                    && let Some(arg1) = args.get(1) =>
            {
                Some(NarrowOps::from_single_narrow_op(
                    arg0,
                    AtomicNarrowOp::NotIn(arg1.clone()),
                    arg0.range(),
                ))
            }
            _ => None,
        }
    }
}

/// What an expression's operation does to the flow once it is evaluated, after its raise point.
enum AfterOperation {
    /// The flow continues.
    Continue,
    /// The flow continues with these narrows, as after a test helper such as `assertIsNotNone`.
    Narrow(NarrowOps, TextRange),
    /// The flow ends, as after `sys.exit()`.
    Terminate(TerminationKind),
}

impl<'a> BindingsBuilder<'a> {
    /// Ensure the name in an `ExprName`. Note that unlike `ensure_expr`, it
    /// does not require a mutable ref.
    pub(crate) fn ensure_expr_name(&mut self, x: &ExprName, usage: &mut Usage) {
        let name = Ast::expr_name_identifier(x.clone());
        self.ensure_name(&name, usage)
    }

    fn ensure_name(&mut self, name: &Identifier, usage: &mut Usage) {
        self.ensure_name_impl(name, usage, false)
    }

    /// Given a name appearing in an expression, record a read of that name at the current
    /// location in the read table. Its target says how to compute the type if we found that
    /// name in scope; if we do not find the name we record an error and fall back to `Any`.
    ///
    /// This function is the core scope lookup logic for binding creation.
    ///
    /// To do the ensure, we need:
    /// - Information about what binding it is being used in, which is used both
    ///   - to track first-use to get deterministic inference of placeholder
    ///     types like empty list
    ///   - to determine when we are in a static typing usage
    /// - The lookup kind, which is used to distinguish between normal lookups,
    ///   which allow uses of nonlocals, versus mutable lookups that do not
    ///   (unless the nonlocal was explicitly mutably captured by a `global`
    ///   or `nonlocal` statement).
    fn ensure_name_impl(
        &mut self,
        name: &Identifier,
        usage: &mut Usage,
        is_runtime_evaluated_annotation: bool,
    ) {
        let short_name = ShortIdentifier::new(name);
        if name.is_empty() {
            // We only get empty identifiers if Ruff has done error correction,
            // so there must be a parse error.
            //
            // Occasionally Ruff might give out the same Identifier twice in an error.
            //
            // We still need to record a read here just to be safe, because other
            // code may rely on all `Identifier`s having reads and we could panic
            // in an IDE setting if we don't ensure this is the case.
            return self.insert_read_overwrite(short_name, Binding::Any(AnyStyle::Error));
        }
        // Names declared by `@shape_vars` are in scope only inside `Shaped` strings.
        if let Some(shape_var) = self.shape_var(&name.id) {
            return self.insert_read(short_name, Binding::Quantified(Box::new(shape_var)));
        }
        let lookup_result = self.lookup_name(Hashed::new(&name.id), usage);
        match lookup_result {
            NameLookupResult::Found {
                idx: lookup_result_idx,
                value_idx,
                initialized: is_initialized,
                is_module_scope,
                class_scope_fallback,
            } => {
                if let Some(fallback) = class_scope_fallback {
                    self.class_scope_fallbacks.insert(name.range, fallback);
                }
                if self.track_classmethod_uses {
                    self.record_classmethod_use(value_idx.unwrap_or(lookup_result_idx));
                }
                // Uninitialized local errors are only reported in usage contexts that check
                // initialization, and never in stubs.
                let checks_initialization =
                    usage.checks_initialization() && !self.module_info.path().is_interface();
                let initialization = if checks_initialization {
                    match &is_initialized {
                        InitializationStatus::Initialized => ReadInitialization::Set,
                        InitializationStatus::PossiblyUninitialized => {
                            ReadInitialization::PossiblyUnset
                        }
                        InitializationStatus::Uninitialized => ReadInitialization::Unset,
                        InitializationStatus::Deferred(_) => ReadInitialization::Deferred,
                    }
                } else {
                    ReadInitialization::NotChecked
                };
                if checks_initialization {
                    if let InitializationStatus::Deferred(unset_nodes) = &is_initialized {
                        // Defer the uninitialized check to solve time.
                        // At solve time, we'll check whether any path on which it is unset reaches here.
                        self.insert_binding(
                            KeyExpect::UninitializedCheck(name.range),
                            BindingExpect::UninitializedCheck {
                                name: name.id.clone(),
                                range: name.range,
                                unset_nodes: unset_nodes.clone(),
                            },
                        );
                    } else if let Some(error_message) = is_initialized.as_error_message(&name.id) {
                        self.error(name.range, ErrorKind::UnboundName, error_message);
                    }
                }
                if is_runtime_evaluated_annotation
                    && !usage.is_postponed()
                    && self.module_info.path().style() == ModuleStyle::Executable
                    && let Some(error_message) = is_initialized.as_error_message(&name.id)
                {
                    self.error(name.range, ErrorKind::UnboundName, error_message);
                }

                // TODO: `global x` reads bypass this (they use Flow, not Anywhere).

                let promote = self.scopes.in_function_scope()
                    && (is_module_scope || self.scopes.is_defined_at_module_scope(&name.id))
                    && !is_constant_name(&name.id)
                    && !self.scopes.is_final_at_module_scope(&name.id);
                if promote {
                    self.promote_ranges.insert(name.range);
                }
                self.defer_bound_name(
                    short_name,
                    lookup_result_idx,
                    value_idx,
                    usage,
                    promote,
                    initialization,
                );
            }
            NameLookupResult::NotFound => {
                if self.scopes.is_definitely_unreachable() {
                    return self.insert_read(short_name, Binding::Any(AnyStyle::Implicit));
                }
                if is_special_name(name.id.as_str()) {
                    self.error(
                        name.range,
                        ErrorKind::UnimportedDirective,
                        format!(
                            "`{}` must be imported from `typing` for runtime usage",
                            name
                        ),
                    );
                    self.insert_read(short_name, Binding::Any(AnyStyle::Error))
                } else if self.scopes.in_class_body()
                    && let Some(cls) = self.scopes.current_class_key()
                {
                    let suggestion = self.suggest_similar_name(&name.id);
                    self.insert_read(
                        short_name,
                        Binding::ClassBodyUnknownName(Box::new(ClassBodyUnknownName {
                            class_key: cls,
                            name: name.clone(),
                            suggestion,
                        })),
                    )
                } else {
                    // Record a type error and fall back to `Any`. Searching the
                    // scope for a near-miss is the expensive part of reporting
                    // this, and it is worth nothing unless the error is kept, so
                    // it waits until the builder knows that.
                    self.error_with_detail_from(
                        name.range,
                        ErrorKind::UnknownName,
                        format!("Could not find name `{name}`"),
                        || {
                            self.suggest_similar_name(&name.id)
                                .map(|suggestion| format!("Did you mean `{suggestion}`?"))
                        },
                    );
                    self.insert_read(short_name, Binding::Any(AnyStyle::Error))
                }
            }
        }
    }

    fn bind_comprehensions(
        &mut self,
        range: TextRange,
        comprehensions: &mut [Comprehension],
        usage: &mut Usage,
    ) {
        for (i, comp) in comprehensions.iter_mut().enumerate() {
            // Resolve the type of the iteration value *before* binding the target of the iteration.
            // This is necessary so that, e.g. `[x for x in x]` correctly uses the outer scope for
            // the `in x` lookup.
            self.ensure_expr(&mut comp.iter, usage);
            // Iterating may raise. A comprehension runs in place, so its raise points are those of
            // the enclosing scope, and so does a generator expression (see
            // `Scopes::raising_scope_index`).
            if !iteration_cannot_raise(comp.is_async, &comp.iter) {
                self.scopes.raise_point(Op::Fetch);
            }
            if i == 0 {
                self.scopes.push(Scope::comprehension(range));
            }
            // Incomplete nested comprehensions can have identical iterators
            // for inner and outer loops. It is safe to overwrite it because it literally the same.
            let iterable_value_idx = self.insert_binding_overwrite(
                Key::Anon(comp.iter.range()),
                Binding::IterableValueComprehension(
                    Box::new(comp.iter.clone()),
                    IsAsync::new(comp.is_async),
                    comp.target.range(),
                    matches!(&comp.target, Expr::Tuple(_) | Expr::List(_)),
                ),
            );
            self.scopes.add_lvalue_to_current_static(&comp.target);
            // A comprehension target cannot be annotated, so it is safe to ignore the
            // annotation (which is None) and just use a `Forward` here.
            self.bind_target_no_expr(&mut comp.target, &|_ann_is_none| {
                Binding::Forward(iterable_value_idx)
            });
            // The rest of the comprehension is evaluated on the path on which each condition is
            // true.
            for x in comp.ifs.iter_mut() {
                let bound = self.bind_test(x, &mut usage.as_condition());
                self.write_test_path(bound.true_path, NarrowUseLocation::Span(comp.range));
            }
        }
    }

    /// Record the raise points of a comprehension's later iterations once its element is evaluated:
    /// each iteration after the first fetches the next item of a clause, stores it in the clause's
    /// target and tests the clause's conditions in the state the one before it leaves. So a clause
    /// records a point there if its fetch, its store or one of its conditions may raise, as a `for`
    /// loop does on a path back to its head.
    fn record_comprehension_retests(&mut self, comprehensions: &[Comprehension]) {
        for comp in comprehensions {
            if !iteration_cannot_raise(comp.is_async, &comp.iter)
                || raise_flags(&comp.target).operation != Raise::Never
                || comp.ifs.iter().any(|test| condition_raises(test).0)
            {
                self.scopes.raise_point(Op::Fetch);
            }
        }
    }

    pub(crate) fn bind_lambda(
        &mut self,
        lambda: &mut ExprLambda,
        usage: &mut Usage,
        kind: LambdaKind,
    ) {
        // Process default values in the enclosing scope before pushing the lambda scope,
        // because default values are evaluated at function definition time.
        if let Some(parameters) = &mut lambda.parameters {
            for x in parameters
                .posonlyargs
                .iter_mut()
                .chain(parameters.args.iter_mut())
                .chain(parameters.kwonlyargs.iter_mut())
            {
                if let Some(default) = x.default.as_deref_mut() {
                    self.ensure_expr(default, usage);
                }
            }
        }
        let directly_in_class_body = self.scopes.in_class_body();
        let enclosing_class = if matches!(kind, LambdaKind::Ordinary) {
            self.scopes.enclosing_class_object_idx()
        } else {
            None
        };
        let name = Identifier::new("<lambda>", lambda.range);
        self.def_path(&name);
        self.scopes.push(Scope::lambda(lambda.range, name));
        if let Some(parameters) = &lambda.parameters {
            for x in parameters {
                self.bind_lambda_param(x.name(), kind, usage);
            }
        }
        if let Some(class_object_idx) = enclosing_class
            && !self.scopes.current_static_contains(&dunder::CLASS)
        {
            // A local assignment shadows the cell even before the assignment executes.
            if assigns_dunder_class(&lambda.body) {
                self.bind_dunder_class(lambda.range, None);
            } else if directly_in_class_body {
                self.bind_dunder_class(lambda.range, Some(class_object_idx));
            }
        }
        self.ensure_expr(&mut lambda.body, usage);
        let (yields_and_returns, _, _, _) = self.scopes.pop_function_scope();
        let mut yield_keys = Vec::new();
        for (idx, y, is_unreachable) in yields_and_returns.yields {
            yield_keys.push(idx);
            self.insert_binding_idx(
                idx,
                if is_unreachable {
                    BindingYield::Unreachable(y)
                } else {
                    BindingYield::Yield {
                        annot: None,
                        infer_send: false,
                        expr: y,
                    }
                },
            );
        }
        let mut yield_from_keys = Vec::new();
        for (idx, y, is_unreachable) in yields_and_returns.yield_froms {
            yield_from_keys.push(idx);
            self.insert_binding_idx(
                idx,
                if is_unreachable {
                    BindingYieldFrom::Unreachable(y)
                } else {
                    // Lambdas cannot be async in Python, so this is always false.
                    BindingYieldFrom::YieldFrom(None, IsAsync::new(false), y)
                },
            );
        }
        if !yield_keys.is_empty() || !yield_from_keys.is_empty() {
            self.record_lambda_yield_keys(
                lambda.range,
                yield_keys.into_boxed_slice(),
                yield_from_keys.into_boxed_slice(),
            );
        }
    }

    // We want to special-case `self.assertXXX()` methods in unit tests.
    // The logic is intentionally syntax-based as we want to avoid checking whether the base type
    // is `unittest.TestCase` on every single method invocation.
    fn as_assert_in_test(&self, func: &Expr) -> Option<TestAssertion> {
        // Match the call first: it is cheap, and few calls are `self.assertXXX()`, so the class
        // name is searched only for those.
        let Expr::Attribute(ExprAttribute { value, attr, .. }) = func else {
            return None;
        };
        let Expr::Name(base_name) = &**value else {
            return None;
        };
        if base_name.id.as_str() != "self" {
            return None;
        }
        let assertion = match attr.id.as_str() {
            "assertTrue" => TestAssertion::AssertTrue,
            "assertFalse" => TestAssertion::AssertFalse,
            "assertIsNone" => TestAssertion::AssertIsNone,
            "assertIsNotNone" => TestAssertion::AssertIsNotNone,
            "assertIsInstance" => TestAssertion::AssertIsInstance,
            "assertNotIsInstance" => TestAssertion::AssertNotIsInstance,
            "assertIs" => TestAssertion::AssertIs,
            "assertIsNot" => TestAssertion::AssertIsNot,
            "assertEqual" => TestAssertion::AssertEqual,
            "assertNotEqual" => TestAssertion::AssertNotEqual,
            "assertIn" => TestAssertion::AssertIn,
            "assertNotIn" => TestAssertion::AssertNotIn,
            _ => return None,
        };
        let class_name = self.scopes.enclosing_class_name()?.as_str();
        (class_name.contains("test") || class_name.contains("Test")).then_some(assertion)
    }

    /// Synthesize a NamedTuple class from a functional call like `NamedTuple("X", ...)`
    /// and insert an anonymous `ClassDef` binding for it. Returns the binding index.
    pub(crate) fn bind_inline_functional_named_tuple(
        &mut self,
        call: &mut ExprCall,
        kind: SpecialExport,
    ) -> Option<Idx<Key>> {
        let Some(Expr::StringLiteral(name)) = call.arguments.args.first() else {
            return None;
        };
        let class_name = Identifier::new(Name::new(name.value.to_str()), name.range());
        let parent = self.scopes.nesting_context(&self.def_paths);
        let (_arg_name, members) = call
            .arguments
            .args
            .split_first_mut()
            .expect("caller guarantees at least one arg");
        let class_idx = match kind {
            SpecialExport::CollectionsNamedTuple => self.synthesize_collections_named_tuple_def(
                class_name,
                &parent,
                &mut call.func,
                members,
                &mut call.arguments.keywords,
                false,
                None,
            ),
            SpecialExport::TypingNamedTuple => self.synthesize_typing_named_tuple_def(
                class_name,
                &parent,
                &mut call.func,
                members,
                false,
                None,
                &mut call.arguments.keywords,
            ),
            _ => unreachable!("caller only passes CollectionsNamedTuple or TypingNamedTuple"),
        };
        Some(self.insert_binding(
            Key::Anon(call.range()),
            Binding::ClassDef(class_idx, Box::new([])),
        ))
    }

    /// Continue with `path` for evaluating `branch`, an operand of a conditional expression. A
    /// missing expression from parse-error recovery reads no names, so it needs no narrows, and
    /// two of them can share one empty range, which would give their narrows the same key.
    fn write_test_path_for_branch(&mut self, path: TestPath, branch: &Expr) {
        if path.narrows().is_some()
            && matches!(branch, Expr::Name(name) if Ast::is_synthesized_empty_name(name))
        {
            return;
        }
        self.write_test_path(path, NarrowUseLocation::Span(branch.range()));
    }

    fn record_yield(&mut self, mut x: ExprYield) {
        let mut yield_link = self.declare_current_idx(Key::YieldLink(x.range));
        let idx = self.idx_for_promise(KeyYield(x.range));
        self.ensure_expr_opt(x.value.as_deref_mut(), yield_link.usage());
        if let Err(oops_top_level) =
            self.scopes
                .record_or_reject_yield(idx, x, self.scopes.is_definitely_unreachable())
        {
            self.insert_binding_idx(idx, BindingYield::Invalid(oops_top_level));
        }
        self.insert_binding_current(yield_link, Binding::UsageLink(LinkedKey::Yield(idx)));
    }

    fn record_yield_from(&mut self, mut x: ExprYieldFrom) {
        let mut yield_from_link = self.declare_current_idx(Key::YieldLink(x.range));
        let idx = self.idx_for_promise(KeyYieldFrom(x.range));
        self.ensure_expr(&mut x.value, yield_from_link.usage());
        if let Err(oops_top_level) =
            self.scopes
                .record_or_reject_yield_from(idx, x, self.scopes.is_definitely_unreachable())
        {
            self.insert_binding_idx(idx, BindingYieldFrom::Invalid(oops_top_level));
        }
        self.insert_binding_current(
            yield_from_link,
            Binding::UsageLink(LinkedKey::YieldFrom(idx)),
        );
    }

    /// Bind the metadata items of an `Annotated[...]` type form. Names in them still resolve, but
    /// the metadata is not type-checked, so their ranges are recorded and bindings created inside
    /// them only report name resolution errors.
    fn bind_annotated_metadata(&mut self, metadata: &mut [Expr], usage: &Usage) {
        for e in metadata {
            self.ensure_expr(e, &mut usage.as_static_value());
            self.annotated_metadata_ranges.push(e.range());
        }
    }

    /// Execute through the expr, ensuring every name has a binding.
    /// Bind the expression `x`, and record the raise point of its own operation (see
    /// `operation_raise`). An annotation whose evaluation is postponed raises nothing here.
    pub(crate) fn ensure_expr(&mut self, x: &mut Expr, usage: &mut Usage) {
        let raise = if usage.is_postponed() {
            Raise::Never
        } else {
            self.operation_raise(x)
        };
        // A name's read raises in the state where the name is unset, before its lookup marks it
        // set. Every other operation raises once its operands are evaluated.
        let is_name = matches!(x, Expr::Name(_));
        if is_name {
            self.scopes.raise_point(Op::Expression(raise));
        }
        let after = self.ensure_expr_and_operands(x, usage);
        if !is_name {
            self.scopes.raise_point(Op::Expression(raise));
        }
        match after {
            AfterOperation::Continue => {}
            AfterOperation::Narrow(ops, range) => {
                self.bind_narrow_ops(&ops, NarrowUseLocation::Span(range))
            }
            AfterOperation::Terminate(kind) => self.scopes.mark_flow_termination(kind),
        }
    }

    /// Bind the expression `x` and the expressions in it, returning what its operation does to
    /// the flow once it is evaluated.
    fn ensure_expr_and_operands(&mut self, x: &mut Expr, usage: &mut Usage) -> AfterOperation {
        match x {
            Expr::Attribute(attr) => {
                self.ensure_expr(&mut attr.value, usage);
                self.check_private_attribute_usage(attr);
            }
            Expr::Subscript(ExprSubscript { value, slice, .. }) => {
                // Some subscripts are (or contain) type expressions even when they appear in a
                // value context, e.g. `list["A | B"]([x])`. Ensure the slice is bound as a type so
                // forward-reference strings are parsed and names inside are bound.
                //
                // Be careful about attribute access: `dict.__dict__` is an attribute on the class
                // `dict` (not a module), and `dict.__dict__["fromkeys"]` is a runtime mappingproxy
                // key lookup. Avoid treating those as "type-like subscripts".
                let special_export = match &**value {
                    Expr::Name(_) => self.as_special_export(value),
                    Expr::Attribute(ExprAttribute { value: base, .. })
                        if let Expr::Name(base_name) = &**base
                            && matches!(
                                self.scopes.flow_style_for_name(&base_name.id),
                                Some(FlowStyle::MergeableImport(_) | FlowStyle::ImportAs(_))
                            ) =>
                    {
                        self.as_special_export(value)
                    }
                    _ => None,
                };

                if self.is_map_int_tuples_with_provenance(value, special_export) {
                    self.ensure_expr(&mut *value, usage);
                    self.bind_map_int_tuples_arguments(&mut *slice, false, &mut usage.as_type());
                } else if let Some(special_export) = special_export
                    && special_export.is_static_type_subscript()
                {
                    self.ensure_expr(&mut *value, usage);
                    let mut type_usage = usage.as_type();
                    if matches!(
                        special_export,
                        SpecialExport::Annotated | SpecialExport::Shaped
                    ) && let Expr::Tuple(tup) = &mut **slice
                        && !tup.is_empty()
                    {
                        // Only the first argument to Annotated[...] is a type; the rest are metadata.
                        self.ensure_type_impl(&mut tup.elts[0], false, &mut type_usage, false);
                        self.bind_annotated_metadata(&mut tup.elts[1..], &type_usage);
                    } else {
                        self.ensure_type_impl(&mut *slice, false, &mut type_usage, false);
                    }
                } else if matches!(self.annotation_evaluation(), Evaluation::Postponed)
                    && let Expr::Name(name) = &**value
                    && let Some((FlowIdx::Key(class_object_idx), FlowStyle::ClassDef { .. })) =
                        self.scopes.binding_idx_for_name(&name.id)
                    && self.class_object_is_generic(class_object_idx)
                    && !matches!(
                        &**slice,
                        // String-keyed class subscripts, such as Enum member lookup, are runtime
                        // expressions even when future annotations are active.
                        Expr::StringLiteral(_)
                    )
                {
                    self.ensure_expr(&mut *value, usage);
                    self.ensure_type_impl(&mut *slice, false, &mut usage.as_type(), false);
                } else {
                    self.ensure_expr(&mut *value, usage);
                    self.ensure_expr(&mut *slice, usage);
                }
            }
            Expr::If(x) => {
                // Ternary operation: the body is evaluated on the path on which the test is true,
                // and the `orelse` on the one on which it is false. The test is bound before
                // forking so walrus-defined names are in the base flow and visible to both
                // branches.
                let bound = self.bind_test(&mut x.test, &mut usage.as_condition());
                let static_test = self.sys_info.evaluate_bool_with_sys_info(&x.test);
                self.start_fork_and_branch(x.range);
                match static_test {
                    Some(true) => {
                        // Skip the `orelse` branch - it typically means a check (e.g. a sys
                        // version, platform, or TYPE_CHECKING check) where the branch is not
                        // statically analyzable. However, we still need to check for
                        // `yield`/`yield from` in the skipped branch, because Python
                        // determines generator status syntactically at compile time,
                        // regardless of reachability.
                        if Ast::expr_contains_yield(&x.orelse) {
                            self.scopes.mark_has_yield_in_dead_code();
                        }
                        self.write_test_path_for_branch(bound.true_path, &x.body);
                        self.ensure_expr(&mut x.body, usage);
                        self.finish_branch();
                    }
                    Some(false) => {
                        if Ast::expr_contains_yield(&x.body) {
                            self.scopes.mark_has_yield_in_dead_code();
                        }
                        self.abandon_branch();
                        self.start_branch();
                        self.write_test_path_for_branch(bound.false_path, &x.orelse);
                        self.ensure_expr(&mut x.orelse, usage);
                        self.finish_branch();
                    }
                    None => {
                        self.write_test_path_for_branch(bound.true_path, &x.body);
                        self.ensure_expr(&mut x.body, usage);
                        self.next_branch();
                        self.write_test_path_for_branch(bound.false_path, &x.orelse);
                        self.ensure_expr(&mut x.orelse, usage);
                        self.finish_branch();
                    }
                }
                self.finish_exhaustive_fork();
            }
            Expr::BoolOp(ExprBoolOp {
                node_index: _,
                range,
                op,
                values,
            }) => {
                self.bind_bool_op_value(*op, values, *range, usage);
            }
            Expr::Call(call) => {
                // The `as_special_export` call is load-bearing for
                // binding-variant choice — it drives a demand edge to
                // `target::Exports`.
                let special = self.as_special_export(&call.func);
                // Factory creation (`wraps(f)`, including `@wraps(f)`) does not mutate a function.
                // Applying the factory or calling `update_wrapper` may mutate aliased objects;
                // argument splats and invalid calls are conservatively included in the summary.
                if !self.has_functools_wrapper_mutation
                    && (special == Some(SpecialExport::FunctoolsUpdateWrapper)
                        || matches!(call.func.as_ref(), Expr::Call(factory)
                            if self.as_special_export(&factory.func)
                                == Some(SpecialExport::FunctoolsWraps)))
                {
                    self.has_functools_wrapper_mutation = true;
                }
                let call_range = call.range();
                match special {
                    Some(
                        SpecialExport::CollectionsNamedTuple | SpecialExport::TypingNamedTuple,
                    ) if matches!(call.arguments.args.first(), Some(Expr::StringLiteral(_))) => {
                        let kind = special.expect("guard already matched");
                        self.bind_inline_functional_named_tuple(call, kind);
                        return AfterOperation::Continue;
                    }
                    Some(SpecialExport::AssertType) if call.arguments.args.len() > 1 => {
                        // Forward-reference support in the second argument to an `assert_type` call.
                        self.ensure_expr(&mut call.func, usage);
                        for (i, arg) in call.arguments.args.iter_mut().enumerate() {
                            if i == 1 {
                                self.ensure_type(arg, Evaluation::Eager);
                            } else {
                                self.ensure_expr(arg, usage);
                            }
                        }
                        for kw in call.arguments.keywords.iter_mut() {
                            self.ensure_expr(&mut kw.value, usage);
                        }
                        return AfterOperation::Continue;
                    }
                    Some(SpecialExport::Cast) if !call.arguments.is_empty() => {
                        // Forward-reference support in the first argument to a `cast` call.
                        self.ensure_expr(&mut call.func, usage);
                        if let Some(arg) = call.arguments.args.first_mut() {
                            self.ensure_type(arg, Evaluation::Eager)
                        }
                        for arg in call.arguments.args.iter_mut().skip(1) {
                            self.ensure_expr(arg, usage);
                        }
                        for kw in call.arguments.keywords.iter_mut() {
                            if let Some(id) = &kw.arg
                                && id.as_str() == "typ"
                            {
                                self.ensure_type(&mut kw.value, Evaluation::Eager);
                            } else {
                                self.ensure_expr(&mut kw.value, usage);
                            }
                        }
                        return AfterOperation::Continue;
                    }
                    Some(SpecialExport::TypeForm) if !call.arguments.is_empty() => {
                        // `TypeForm(expr)` — treat the argument as a type expression.
                        self.ensure_expr(&mut call.func, usage);
                        if let Some(arg) = call.arguments.args.first_mut() {
                            self.ensure_type(arg, Evaluation::Eager)
                        }
                        for arg in call.arguments.args.iter_mut().skip(1) {
                            self.ensure_expr(arg, usage);
                        }
                        for kw in call.arguments.keywords.iter_mut() {
                            self.ensure_expr(&mut kw.value, usage);
                        }
                        return AfterOperation::Continue;
                    }
                    Some(SpecialExport::Super) => {
                        self.ensure_expr(&mut call.func, usage);
                        for kw in call.arguments.keywords.iter_mut() {
                            self.ensure_expr(&mut kw.value, usage);
                            unexpected_keyword(
                                &|msg| self.error(call_range, ErrorKind::UnexpectedKeyword, msg),
                                "super",
                                kw,
                            );
                        }
                        let nargs = call.arguments.args.len();
                        let style = if nargs == 0 {
                            match self.scopes.current_method_and_class() {
                                Some((method, class_idx)) => {
                                    SuperStyle::ImplicitArgs(class_idx, method)
                                }
                                None => {
                                    self.error(
                                        call_range,
                                        ErrorKind::InvalidSuperCall,
                                        "`super` call with no arguments is valid only inside a method"
                                            .to_owned(),
                                    );
                                    SuperStyle::Any
                                }
                            }
                        } else if nargs == 2 {
                            let mut bind = |expr: &mut Expr| {
                                self.ensure_expr(expr, usage);
                                self.insert_binding(
                                    Key::Anon(expr.range()),
                                    Binding::Expr(None, Box::new(expr.clone())),
                                )
                            };
                            let cls_key = bind(&mut call.arguments.args[0]);
                            let obj_key = bind(&mut call.arguments.args[1]);
                            SuperStyle::ExplicitArgs(cls_key, obj_key)
                        } else {
                            if nargs != 1 {
                                // Calling super() with one argument is technically legal:
                                // https://stackoverflow.com/a/30190341.
                                // This is a very niche use case, and we don't support it aside from not erroring.
                                self.error(
                                    call_range,
                                    ErrorKind::InvalidSuperCall,
                                    format!("`super` takes at most 2 arguments, got {nargs}"),
                                );
                            }
                            for arg in call.arguments.args.iter_mut() {
                                self.ensure_expr(arg, usage);
                            }
                            SuperStyle::Any
                        };
                        self.insert_binding(
                            Key::SuperInstance(call_range),
                            Binding::SuperInstance(Box::new((style, call_range))),
                        );
                        return AfterOperation::Continue;
                    }
                    _ => {}
                }
                // `reveal_type` observes a value without pinning partial types.
                // It fires both when imported (`SpecialExport::RevealType`) and when
                // used as a bare unimported name, which resolves to `special.is_none()`;
                // the latter can't be a `match special` arm, so it's handled here.
                let is_unimported_reveal_type = match &*call.func {
                    Expr::Name(name) if special.is_none() && name.id.as_str() == "reveal_type" => {
                        self.scopes.binding_idx_for_name(&name.id).is_none()
                    }
                    _ => false,
                };
                if special == Some(SpecialExport::RevealType) || is_unimported_reveal_type {
                    self.ensure_expr(&mut call.func, usage);
                    let args = call.arguments.args.split_first_mut();
                    if let Some((first_arg, remaining_args)) = args {
                        // `reveal_type` observes its first positional argument.
                        // Extra arguments are analyzed normally.
                        if matches!(first_arg, Expr::Name(_)) {
                            self.ensure_expr(first_arg, &mut Usage::Inspection);
                        } else {
                            self.ensure_expr(first_arg, usage);
                        }
                        for arg in remaining_args {
                            self.ensure_expr(arg, usage);
                        }
                    }
                    for kw in call.arguments.keywords.iter_mut() {
                        self.ensure_expr(&mut kw.value, usage);
                    }
                    return AfterOperation::Continue;
                }
                // `as_assert_in_test` is *not* a SpecialExport — it is a
                // different classification of the callee. Its relative
                // order with respect to the Exit/Quit/OsExit branch is
                // preserved from the pre-refactor match.
                if let Some(test_assert) = self.as_assert_in_test(&call.func)
                    && let Some(narrow_op) = test_assert.to_narrow_ops(self, &call.arguments.args)
                {
                    self.ensure_expr(&mut call.func, usage);
                    for arg in call.arguments.args.iter_mut() {
                        self.ensure_expr(arg, &mut usage.as_condition());
                    }
                    for kw in call.arguments.keywords.iter_mut() {
                        self.ensure_expr(&mut kw.value, usage);
                    }
                    return AfterOperation::Narrow(narrow_op, call_range);
                }
                if matches!(
                    special,
                    Some(SpecialExport::Exit | SpecialExport::Quit | SpecialExport::OsExit)
                ) {
                    x.recurse_mut(&mut |x| self.ensure_expr(x, usage));
                    // Control flow doesn't proceed after sys.exit(),
                    // exit(), quit(), or os._exit(). The first three raise `SystemExit`,
                    // which an enclosing `with` can swallow; `os._exit()` does not.
                    return AfterOperation::Terminate(if special == Some(SpecialExport::OsExit) {
                        TerminationKind::Jump
                    } else {
                        TerminationKind::Raise
                    });
                }
                // Default: recurse into children as for any other expr.
                x.recurse_mut(&mut |x| self.ensure_expr(x, usage));
            }
            Expr::Named(x) => {
                // For scopes defined in terms of Definitions, we should normally already have the name in Static, but
                // we still need this for comprehensions, whose scope is defined on-the-fly.
                self.scopes.add_lvalue_to_current_static(&x.target);
                self.bind_target_with_expr(&mut x.target, &mut x.value, &|expr, ann| {
                    Binding::Expr(ann, Box::new(expr.clone()))
                });
                if let Expr::Name(name) = &*x.target {
                    self.walrus_targets.push(name.id.clone());
                }
                // PEP 572: walrus operators inside comprehensions bind to
                // the enclosing (non-comprehension) scope.
                if self.scopes.in_comprehension()
                    && let Expr::Name(name) = &*x.target
                    && let Some(idx) = self.scopes.get_current_flow_idx(&name.id)
                {
                    let idx = self.flow_idx_key(&name.id, idx);
                    self.bind_name_in_enclosing_non_comprehension_scope(&name.id, idx);
                }
            }
            Expr::Lambda(x) => {
                self.bind_lambda(x, usage, LambdaKind::Ordinary);
            }
            Expr::ListComp(x) => {
                self.bind_comprehensions(x.range, &mut x.generators, usage);
                self.ensure_expr(&mut x.elt, usage);
                self.record_comprehension_retests(&x.generators);
                self.scopes.pop();
            }
            Expr::SetComp(x) => {
                self.bind_comprehensions(x.range, &mut x.generators, usage);
                self.ensure_expr(&mut x.elt, usage);
                self.record_comprehension_retests(&x.generators);
                self.scopes.pop();
            }
            Expr::DictComp(x) => {
                self.bind_comprehensions(x.range, &mut x.generators, usage);
                if let Some(key) = &mut x.key {
                    self.ensure_expr(key, usage);
                }
                self.ensure_expr(&mut x.value, usage);
                self.record_comprehension_retests(&x.generators);
                self.scopes.pop();
            }
            Expr::Generator(x) => {
                self.bind_comprehensions(x.range, &mut x.generators, usage);
                self.ensure_expr(&mut x.elt, usage);
                self.record_comprehension_retests(&x.generators);
                self.scopes.pop();
            }
            Expr::Name(x) => {
                let name = Ast::expr_name_identifier(x.clone());
                self.ensure_name(&name, usage);
            }
            Expr::Yield(x) => {
                self.record_yield(x.clone());
            }
            Expr::YieldFrom(x) => {
                self.record_yield_from(x.clone());
            }
            _ => {
                x.recurse_mut(&mut |x| self.ensure_expr(x, usage));
            }
        }
        AfterOperation::Continue
    }

    /// How the operation `x` performs once its operands are evaluated may raise here, with a
    /// read or deletion of a name resolved by whether the name may be unset (see
    /// `Scopes::unset_name_raise`), which must be decided before the name's lookup marks it set.
    /// `Raise::Never` outside a `try` statement whose blocks see the states where it may raise.
    #[inline]
    pub(crate) fn operation_raise(&self, x: &Expr) -> Raise {
        if !self.scopes.in_raise_region() {
            return Raise::Never;
        }
        match raise_flags(x).operation {
            Raise::IfUnset => match x {
                Expr::Name(x) => match self.scopes.unset_name_raise(&x.id, x.ctx) {
                    // A read that finds a builtin raises only where something deleted the name
                    // from `builtins`, so it raises no more than a read of a bound global does. An
                    // earlier read of the builtin adds it to the module's names, where later reads
                    // find it.
                    Raise::Assumed
                        if x.ctx == ExprContext::Load
                            && matches!(
                                self.look_up_name_for_read(Hashed::new(&x.id), &Usage::Inspection),
                                NameReadInfo::ImplicitImport { .. }
                                    | NameReadInfo::Anywhere {
                                        implicit_import_module: Some(_),
                                        ..
                                    }
                            ) =>
                    {
                        Raise::Never
                    }
                    raise => raise,
                },
                _ => unreachable!("only reading or deleting a name raises if the name is unset"),
            },
            raise => raise,
        }
    }

    fn check_private_attribute_usage(&mut self, attr: &ExprAttribute) {
        if !Ast::is_mangled_attr(&attr.attr.id) && !Ast::is_protected_attr(&attr.attr.id) {
            return;
        }
        let expect = PrivateAttributeAccessCheck {
            value: (*attr.value).clone(),
            attr: attr.attr.clone(),
            class_idxs: self.scopes.enclosing_class_keys(),
        };
        self.insert_binding(
            KeyExpect::PrivateAttributeAccess(attr.attr.range()),
            BindingExpect::PrivateAttributeAccess(Box::new(expect)),
        );
    }

    /// Execute through the expr, ensuring every name has a binding.
    pub(crate) fn ensure_expr_opt(&mut self, x: Option<&mut Expr>, usage: &mut Usage) {
        if let Some(x) = x {
            self.ensure_expr(x, usage);
        }
    }

    /// Execute through the expr, ensuring every name has a binding.
    pub(crate) fn ensure_type(&mut self, x: &mut Expr, evaluation: Evaluation) {
        self.ensure_type_with_usage(
            x,
            &mut Usage::Static(
                StaticUsage::TypeExpression(TypeExpressionContext::Other),
                evaluation,
            ),
        );
    }

    /// Like `ensure_type`, but with a specific usage context. Used by type alias
    /// construction sites to pass `TypeExpressionContext::TypeAliasValue`.
    pub(crate) fn ensure_type_with_usage(&mut self, x: &mut Expr, usage: &mut Usage) {
        let written_range = x.range();
        self.ensure_type_impl(x, false, usage, false);
        self.bind_shape_comment(x, written_range, usage);
    }

    /// Run `bind` on type expressions that Python evaluates where they appear, as it does a
    /// class's bases and a function's annotations, so that their operations record where they
    /// may raise unless they are postponed (see `ensure_type_impl`).
    pub(crate) fn with_evaluated_types<R>(&mut self, bind: impl FnOnce(&mut Self) -> R) -> R {
        let evaluated = mem::replace(&mut self.evaluated_types, true);
        let result = bind(self);
        self.evaluated_types = evaluated;
        result
    }

    pub(crate) fn ensure_type_impl(
        &mut self,
        x: &mut Expr,
        in_shape_string: bool,
        usage: &mut Usage,
        allow_proxy_method: bool,
    ) {
        // A string in a type expression is a forward reference, even inside another string. A
        // string in a shape string is a tensor dimension, so it is not a forward reference.
        fn as_forward_ref<'b>(
            literal: &'b ExprStringLiteral,
            in_shape_string: bool,
        ) -> Option<&'b StringLiteral> {
            if in_shape_string {
                None
            } else {
                literal.as_single_part_string()
            }
        }
        let expr_range = x.range();
        let mut type_usage = usage.as_type();
        let invalid_proxy_method_use = !allow_proxy_method
            && matches!(
                usage,
                Usage::Static(
                    StaticUsage::TypeExpression(TypeExpressionContext::TypeAliasValue),
                    _
                )
            )
            && self.type_expr_is_proxy_method_node(x);
        let allow_proxy_method = allow_proxy_method || invalid_proxy_method_use;
        if invalid_proxy_method_use {
            self.error(
                expr_range,
                ErrorKind::InvalidAnnotation,
                "`ProxyMethod` is only valid as a direct class member annotation".to_owned(),
            );
        }
        // An evaluated type expression raises where a value would (see `ensure_expr`): a name's
        // read before its lookup marks the name set, and any other operation once its operands
        // are evaluated. Reading an attribute, subscripting a type or joining two types raises
        // only for a broken type, so it is assumed not to.
        let evaluated = self.evaluated_types && !usage.is_postponed();
        let raise = match x {
            _ if !evaluated => Raise::Never,
            Expr::Name(_) => self.operation_raise(x),
            Expr::Attribute(_) | Expr::Subscript(_) | Expr::BinOp(_)
                if self.scopes.in_raise_region() =>
            {
                Raise::Assumed
            }
            _ => Raise::Never,
        };
        let is_name = matches!(x, Expr::Name(_));
        if is_name {
            self.scopes.raise_point(Op::Expression(raise));
        }
        match x {
            Expr::Name(x) => {
                let name = Ast::expr_name_identifier(x.clone());
                self.ensure_name_impl(&name, usage, true);
            }
            Expr::Subscript(ExprSubscript { value, .. })
                if self.as_special_export(value) == Some(SpecialExport::Literal) =>
            {
                // Don't go inside a literal, since you might find strings which are really strings, not string-types
                self.ensure_expr(x, &mut usage.as_static_value());
            }
            Expr::Subscript(ExprSubscript { value, slice, .. })
                if self.as_special_export(value) == Some(SpecialExport::ProxyMethod) =>
            {
                self.ensure_type_impl(&mut *value, in_shape_string, usage, true);
                self.ensure_expr(&mut *slice, &mut usage.as_static_value());
            }
            Expr::Subscript(ExprSubscript {
                value,
                slice,
                range,
                ..
            }) if let Some(special @ (SpecialExport::Annotated | SpecialExport::Shaped)) =
                self.as_special_export(value)
                && matches!(&**slice, Expr::Tuple(tup) if !tup.is_empty()) =>
            {
                // Only go inside the first argument to `Annotated`. The rest are
                // non-type metadata, except the string of a `Shaped`, which Pyrefly
                // reads as a shape.
                self.ensure_type_impl(&mut *value, in_shape_string, usage, allow_proxy_method);
                // We can't destructure a mutable Box in the guard, so force unwrapping it here
                let tup = slice.as_tuple_expr_mut().unwrap();
                self.ensure_type_impl(
                    &mut tup.elts[0],
                    in_shape_string,
                    &mut type_usage,
                    allow_proxy_method,
                );
                let bound_as_shape = special == SpecialExport::Shaped
                    && self.bind_shape_string(*range, tup, &mut type_usage);
                if !bound_as_shape {
                    self.bind_annotated_metadata(&mut tup.elts[1..], usage);
                }
            }
            Expr::Subscript(ExprSubscript { value, slice, .. })
                if self.is_map_int_tuples(value) =>
            {
                self.ensure_type_impl(&mut *value, in_shape_string, usage, allow_proxy_method);
                self.bind_map_int_tuples_arguments(&mut *slice, in_shape_string, &mut type_usage);
            }
            Expr::Subscript(ExprSubscript { value, slice, .. }) => {
                self.ensure_type_impl(&mut *value, in_shape_string, usage, allow_proxy_method);
                self.ensure_type_impl(
                    &mut *slice,
                    in_shape_string,
                    &mut type_usage,
                    allow_proxy_method,
                );
            }
            Expr::StringLiteral(expr_literal)
                if let Some(literal) = as_forward_ref(expr_literal, in_shape_string) =>
            {
                if literal.flags.prefix().is_raw() {
                    self.error(
                        literal.range(),
                        ErrorKind::InvalidAnnotation,
                        "Raw string literals are not allowed in type expressions".to_owned(),
                    );
                }
                match Ast::parse_type_literal(expr_literal, self.module_info.contents()) {
                    Ok(expr) => {
                        self.check_decoded_annotation(&expr);
                        self.forward_ref_ranges.insert(expr_range);
                        *x = expr;
                        self.ensure_type_impl(
                            x,
                            in_shape_string,
                            &mut usage.as_postponed(),
                            allow_proxy_method,
                        );
                    }
                    Err(_) => {
                        // We don't need to emit errors here, because the solving logic expects the expression to resolve to a type, and it will fail.
                    }
                }
            }
            // Bind the lambda so we don't crash on undefined parameter names, and comprehensions
            // so that their targets are bound in a scope of their own. Neither is a valid type.
            Expr::Lambda(_)
            | Expr::ListComp(_)
            | Expr::SetComp(_)
            | Expr::DictComp(_)
            | Expr::Generator(_) => self.ensure_expr(x, &mut usage.as_static_value()),
            // Bind the call so we generate all expected bindings. See
            // test::class_super::test_super_in_base_classes for an example of a SuperInstance
            // binding that we crash looking for if we don't do this.
            Expr::Call(_) => self.ensure_expr(x, &mut usage.as_static_value()),
            // Bind walrus so we don't crash when looking up the assigned name later.
            Expr::Named(_) => self.ensure_expr(x, &mut usage.as_static_value()),
            // Bind a boolean operation and a conditional expression, neither a valid type, as
            // expressions, so that a walrus in one of their branches assigns only on its paths.
            Expr::BoolOp(_) | Expr::If(_) => self.ensure_expr(x, &mut usage.as_static_value()),
            // Bind yield and yield from so we don't crash when checking return type later.
            Expr::Yield(_) => {
                self.ensure_expr(x, &mut usage.as_static_value());
            }
            Expr::YieldFrom(_) => {
                self.ensure_expr(x, &mut usage.as_static_value());
            }
            Expr::Attribute(..) if let Some((base, _)) = chase_static_attr_chain(x) => {
                // The value part of an attribute access is a module/object reference,
                // not a type annotation. For example, in `x: pd.DataFrame`, `pd` is a
                // module access — not a type reference — so it should not trigger
                // implicit alias validation. We use `StaticUsage::Value` to prevent
                // `ImplicitAliasCheck` from being inserted for the value name.
                let mut attr_value_usage = match *usage {
                    Usage::Static(..) => usage.as_static_value(),
                    ref u => u.clone(),
                };
                if evaluated {
                    let read = self.operation_raise(&Expr::Name(base.clone()));
                    self.scopes.raise_point(Op::Expression(read));
                }
                self.ensure_name(&Ast::expr_name_identifier(base), &mut attr_value_usage);
            }
            Expr::BinOp(ExprBinOp {
                left,
                op: Operator::BitOr,
                right,
                range,
                ..
            }) => {
                // Check if either side is a string literal BEFORE recursing,
                // since ensure_type_impl will parse and replace them.
                let left_is_forward_ref = matches!(&**left, Expr::StringLiteral(s) if as_forward_ref(s, in_shape_string).is_some());
                let right_is_forward_ref = matches!(&**right, Expr::StringLiteral(s) if as_forward_ref(s, in_shape_string).is_some());

                // Recurse into children to handle string literal parsing
                self.ensure_type_impl(left, in_shape_string, usage, allow_proxy_method);
                self.ensure_type_impl(right, in_shape_string, usage, allow_proxy_method);

                // Only create the check if we're in an executable file, at least one side
                // is a forward ref, and the union is evaluated where it appears (a postponed
                // union avoids the runtime error)
                if self.module_info.path().style() == ModuleStyle::Executable
                    && (left_is_forward_ref || right_is_forward_ref)
                    && matches!(usage.evaluation(), Evaluation::Eager)
                {
                    self.insert_binding(
                        KeyExpect::ForwardRefUnion(*range),
                        BindingExpect::ForwardRefUnion {
                            left: Box::new((**left).clone()),
                            right: Box::new((**right).clone()),
                            left_is_forward_ref,
                            right_is_forward_ref,
                            range: *range,
                        },
                    );
                }
            }
            // A dictionary in a type position, as in the inline `TypedDict[{"x": int}]`, maps
            // field names to types. A key is a field name, not a forward reference.
            Expr::Dict(dict) => {
                for item in &mut dict.items {
                    if let Some(key) = &mut item.key {
                        self.ensure_expr(key, &mut usage.as_static_value());
                    }
                    self.ensure_type_impl(
                        &mut item.value,
                        in_shape_string,
                        usage,
                        allow_proxy_method,
                    );
                }
            }
            _ => x.recurse_mut(&mut |x| {
                self.ensure_type_impl(x, in_shape_string, usage, allow_proxy_method)
            }),
        }
        if !is_name {
            self.scopes.raise_point(Op::Expression(raise));
        }
    }

    fn type_expr_is_proxy_method_node(&self, x: &Expr) -> bool {
        match x {
            Expr::Name(_) | Expr::Attribute(_) => {
                self.as_special_export(x) == Some(SpecialExport::ProxyMethod)
            }
            Expr::Subscript(subscript) => {
                self.as_special_export(&subscript.value) == Some(SpecialExport::ProxyMethod)
            }
            _ => false,
        }
    }

    pub(crate) fn ensure_and_bind_decorators(
        &mut self,
        decorators: ThinVec<Decorator>,
        usage: &mut Usage,
    ) -> Vec<Idx<KeyDecorator>> {
        let mut decorator_keys = Vec::with_capacity(decorators.len());
        for mut x in decorators {
            self.ensure_expr(&mut x.expression, usage);
            let trailing_name = Ast::decorator_trailing_name(&x.expression).map(Name::new);
            let deprecation = parse_deprecation(&x.expression, |func| {
                self.as_special_export(func) == Some(SpecialExport::Deprecated)
                    || SpecialExport::from_syntax(func) == Some(SpecialExport::Deprecated)
            })
            .map(Box::new);
            let k = self.insert_binding(
                KeyDecorator(x.range),
                BindingDecorator {
                    expr: x.expression,
                    trailing_name,
                    deprecation,
                },
            );
            decorator_keys.push(k);
        }
        decorator_keys
    }
}
