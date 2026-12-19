/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::iter;
use std::mem;
use std::slice;

use dupe::Dupe as _;
use pyrefly_config::base::InferReturnTypes;
use pyrefly_config::error_kind::ErrorKind;
use pyrefly_graph::index::Idx;
use pyrefly_python::ast::AssignmentTargetKind;
use pyrefly_python::ast::Ast;
use pyrefly_python::docstring::Docstring;
use pyrefly_python::docstring::parse_sphinx_param_types;
use pyrefly_python::dunder;
use pyrefly_python::nesting_context::NestingContext;
use pyrefly_python::short_identifier::ShortIdentifier;
use pyrefly_python::sys_info::SysInfo;
use pyrefly_types::function::BodyKind;
use pyrefly_types::function::FuncDefIndex;
use pyrefly_types::function::FuncFacts;
use pyrefly_types::quantified::QuantifiedAnchor;
use pyrefly_types::quantified::TParamOwner;
use pyrefly_types::types::AnyStyle;
use pyrefly_util::prelude::VecExt;
use pyrefly_util::visit::Visit;
use ruff_python_ast::Decorator;
use ruff_python_ast::ExceptHandler;
use ruff_python_ast::Expr;
use ruff_python_ast::ExprCall;
use ruff_python_ast::ExprContext;
use ruff_python_ast::Identifier;
use ruff_python_ast::Keyword;
use ruff_python_ast::Operator;
use ruff_python_ast::Parameters;
use ruff_python_ast::Stmt;
use ruff_python_ast::StmtExpr;
use ruff_python_ast::StmtFunctionDef;
use ruff_python_ast::StmtRaise;
use ruff_python_ast::StmtReturn;
use ruff_python_ast::TypeParam;
use ruff_python_ast::name::Name;
use ruff_python_ast::visitor::source_order::SourceOrderVisitor;
use ruff_python_ast::visitor::source_order::walk_expr;
use ruff_python_ast::visitor::source_order::walk_stmt;
use ruff_text_size::Ranged;
use ruff_text_size::TextRange;
use ruff_text_size::TextSize;
use starlark_map::Hashed;
use starlark_map::small_map::SmallMap;
use starlark_map::small_set::SmallSet;
use thin_vec::ThinVec;

use crate::binding::binding::AnnotationTarget;
use crate::binding::binding::Binding;
use crate::binding::binding::BindingAnnotation;
use crate::binding::binding::BindingDecoratedFunction;
use crate::binding::binding::BindingExpect;
use crate::binding::binding::BindingUndecoratedFunction;
use crate::binding::binding::BindingYield;
use crate::binding::binding::BindingYieldFrom;
use crate::binding::binding::ExprOrBinding;
use crate::binding::binding::FunctionDefData;
use crate::binding::binding::IsAsync;
use crate::binding::binding::Key;
use crate::binding::binding::KeyAnnotation;
use crate::binding::binding::KeyClass;
use crate::binding::binding::KeyDecorator;
use crate::binding::binding::KeyExpect;
use crate::binding::binding::KeyLegacyTypeParams;
use crate::binding::binding::KeyUndecoratedFunction;
use crate::binding::binding::LastStmt;
use crate::binding::binding::LegacyTypeParamsSignature;
use crate::binding::binding::MethodSelfKind;
use crate::binding::binding::NNModuleRegistrations;
use crate::binding::binding::ReturnExplicit;
use crate::binding::binding::ReturnImplicit;
use crate::binding::binding::ReturnType;
use crate::binding::binding::ReturnTypeKind;
use crate::binding::bindings::BindingsBuilder;
use crate::binding::bindings::InitializationStatus;
use crate::binding::classmethod::FunctionDecorators;
use crate::binding::expr::Evaluation;
use crate::binding::expr::StaticUsage;
use crate::binding::expr::TypeExpressionContext;
use crate::binding::expr::Usage;
use crate::binding::pattern::match_case_always_matches;
use crate::binding::raises::Op;
use crate::binding::scope::FlowStyle;
use crate::binding::scope::InstanceAttribute;
use crate::binding::scope::MethodAttribute;
use crate::binding::scope::NameReadInfo;
use crate::binding::scope::Scope;
use crate::binding::scope::UnusedParameter;
use crate::binding::scope::UnusedVariable;
use crate::binding::scope::YieldsAndReturns;
use crate::export::special::SpecialExport;

struct Decorators {
    has_no_type_check: bool,
    is_overload: bool,
    is_abstract_method: bool,
    is_override: bool,
    is_classmethod: bool,
    is_staticmethod: bool,
    decorator_kind: FunctionDecorators,
    decorators: Box<[Idx<KeyDecorator>]>,
}

struct SuperMethodCallFinder<'a> {
    method_name: &'a Name,
    found: bool,
}

impl<'a> SuperMethodCallFinder<'a> {
    fn is_super_call(expr: &Expr) -> bool {
        let Expr::Call(call) = expr else {
            return false;
        };
        let Expr::Name(name) = call.func.as_ref() else {
            return false;
        };
        name.id.as_str() == "super"
    }

    fn is_super_method_call(&self, expr: &Expr) -> bool {
        let Expr::Call(call) = expr else {
            return false;
        };
        let Expr::Attribute(attr) = call.func.as_ref() else {
            return false;
        };
        attr.attr.id == *self.method_name && Self::is_super_call(attr.value.as_ref())
    }

    fn find(method_name: &'a Name, body: &[Stmt]) -> bool {
        // Only the constructor-like dunders ever consult this flag (see
        // `ClassField::requires_super_method_call`), so skip walking the body
        // entirely for every other function.
        if !(method_name == &dunder::INIT
            || method_name == &dunder::NEW
            || method_name == &dunder::INIT_SUBCLASS)
        {
            return false;
        }
        let mut finder = Self {
            method_name,
            found: false,
        };
        for stmt in body {
            finder.visit_stmt(stmt);
            if finder.found {
                return true;
            }
        }
        false
    }
}

impl<'a, 'b> SourceOrderVisitor<'a> for SuperMethodCallFinder<'b> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if self.found {
            return;
        }
        match stmt {
            Stmt::FunctionDef(_) | Stmt::ClassDef(_) => {}
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if self.found {
            return;
        }
        match expr {
            // A lambda body only runs when the lambda is called, so a `super()`
            // call inside it does not count as the enclosing method calling super.
            Expr::Lambda(_) => {}
            _ if self.is_super_method_call(expr) => {
                self.found = true;
            }
            _ => walk_expr(self, expr),
        }
    }
}

pub(crate) struct SelfAssignments {
    pub(crate) method_name: Name,
    pub(crate) instance_attributes: SmallMap<Name, MethodAttribute>,
    pub(crate) nn_module_registrations: NNModuleRegistrations,
}

/// Whether `x` only uses the type syntax that docstrings commonly contain: names, attribute
/// accesses, `None`, `...`, `|` unions, and subscripts of those. Appends each name that `x`
/// reads to `names`.
fn is_simple_type_expr<'a>(x: &'a Expr, names: &mut Vec<&'a Name>) -> bool {
    match x {
        Expr::Name(x) => {
            names.push(&x.id);
            true
        }
        Expr::NoneLiteral(_) | Expr::EllipsisLiteral(_) => true,
        Expr::Attribute(x) => is_simple_type_expr(&x.value, names),
        Expr::BinOp(x) => {
            x.op == Operator::BitOr
                && is_simple_type_expr(&x.left, names)
                && is_simple_type_expr(&x.right, names)
        }
        Expr::Subscript(x) => {
            is_simple_type_expr(&x.value, names)
                && Ast::unpack_slice(&x.slice)
                    .iter()
                    .all(|x| is_simple_type_expr(x, names))
        }
        _ => false,
    }
}

/// Determine whether a function definition is annotated.
/// Used when `check-unannotated-defs = false` to decide whether to skip checking.
fn is_annotated<T>(returns: &Option<T>, params: &Parameters) -> bool {
    if returns.is_some() {
        return true;
    }
    for p in params.iter() {
        if p.annotation().is_some() {
            return true;
        }
    }
    false
}

/// Ordinary synchronous method definitions that survive direct class-body rebindings.
fn class_local_methods(body: &[Stmt]) -> SmallMap<Name, &StmtFunctionDef> {
    let mut methods = SmallMap::new();
    for stmt in body {
        match stmt {
            Stmt::FunctionDef(function) => {
                if !function.is_async && function.decorator_list.is_empty() {
                    methods.insert(function.name.id.clone(), function);
                } else {
                    methods.shift_remove(&function.name.id);
                }
            }
            Stmt::ClassDef(class) => {
                methods.shift_remove(&class.name.id);
            }
            _ => {
                let targets = match stmt {
                    Stmt::Assign(assign) => assign.targets.as_slice(),
                    Stmt::AnnAssign(assign) if assign.value.is_some() => {
                        slice::from_ref(&*assign.target)
                    }
                    Stmt::AugAssign(assign) => slice::from_ref(&*assign.target),
                    Stmt::Delete(delete) => delete.targets.as_slice(),
                    _ => &[],
                };
                for target in targets {
                    Ast::expr_assignment_targets(target, &mut |target| {
                        if let AssignmentTargetKind::Name(name) = target {
                            methods.shift_remove(&name.id);
                        }
                    });
                }
            }
        }
    }
    methods
}

#[derive(Debug, PartialEq, Eq)]
struct SelfAttrWrite {
    range: TextRange,
    has_value: bool,
    defined_in_method_body: bool,
    has_value_in_method_body: bool,
}

/// Receiver writes preserve attribute inference across nested bodies, but only writes in the
/// method's own body establish its initialization coverage.
struct SelfAttrNames<'a> {
    self_name: &'a Name,
    names: SmallMap<Name, SelfAttrWrite>,
    receiver_rebound: bool,
    deleted_in_method_body: SmallSet<Name>,
}

impl<'a> SelfAttrNames<'a> {
    fn expr_lvalue(&mut self, x: &Expr, has_value: bool, in_nested_function: bool) {
        Ast::expr_assignment_targets(x, &mut |target| match target {
            AssignmentTargetKind::Name(name)
                if !in_nested_function && name.id == *self.self_name =>
            {
                self.receiver_rebound = true;
            }
            AssignmentTargetKind::Attribute(x) => {
                if let Some(attr) = Ast::expr_receiver_attr(x, self.self_name) {
                    let write = self.names.entry(attr.id.clone()).or_insert(SelfAttrWrite {
                        range: attr.range(),
                        has_value: false,
                        defined_in_method_body: false,
                        has_value_in_method_body: false,
                    });
                    write.has_value |= has_value;
                    write.defined_in_method_body |= !in_nested_function;
                    write.has_value_in_method_body |= has_value && !in_nested_function;
                }
            }
            _ => {}
        });
    }

    fn stmt(&mut self, x: &Stmt, in_nested_function: bool) {
        match x {
            Stmt::Assign(x) => {
                for e in x.targets.iter() {
                    self.expr_lvalue(e, true, in_nested_function);
                }
            }
            Stmt::AnnAssign(x) => {
                self.expr_lvalue(x.target.as_ref(), x.value.is_some(), in_nested_function);
            }
            // An augmented assignment reads the attribute before writing it.
            Stmt::AugAssign(x) => {
                self.expr_lvalue(x.target.as_ref(), false, in_nested_function);
            }
            Stmt::For(x) => {
                self.expr_lvalue(x.target.as_ref(), true, in_nested_function);
            }
            Stmt::Delete(delete) if !in_nested_function => {
                for target in &delete.targets {
                    Ast::expr_assignment_targets(target, &mut |target| {
                        if let AssignmentTargetKind::Attribute(attribute) = target
                            && let Some(name) = Ast::expr_receiver_attr(attribute, self.self_name)
                        {
                            self.deleted_in_method_body.insert(name.id.clone());
                        }
                    });
                }
            }
            Stmt::With(x) => {
                for item in &x.items {
                    if let Some(optional_vars) = &item.optional_vars {
                        self.expr_lvalue(optional_vars, true, in_nested_function);
                    }
                }
            }
            _ => {}
        }
        let in_nested_function = in_nested_function || matches!(x, Stmt::FunctionDef(_));
        x.recurse(&mut |x| self.stmt(x, in_nested_function))
    }

    fn from_body(self_name: &'a Name, body: &[Stmt]) -> Self {
        let mut finder = SelfAttrNames {
            self_name,
            names: SmallMap::new(),
            receiver_rebound: false,
            deleted_in_method_body: SmallSet::new(),
        };
        for stmt in body {
            finder.stmt(stmt, false);
        }
        finder
    }

    /// Given an unannotated method (it is the caller's responsibility to
    /// check these conditions), traverse the body to find the name and range
    /// of `self.<attr>` assignments.
    fn find(
        func_name: &Identifier,
        parameters: &mut Box<Parameters>,
        body: ThinVec<Stmt>,
    ) -> Option<SelfAssignments> {
        let self_name = &parameters
            .iter_non_variadic_params()
            .next()?
            .parameter
            .name
            .id;
        let finder = SelfAttrNames::from_body(self_name, &body);
        let instance_attributes = finder
            .names
            .into_iter()
            .map(|(n, write)| {
                (
                    n,
                    MethodAttribute {
                        attribute: InstanceAttribute {
                            values: vec![ExprOrBinding::Binding(Binding::Any(AnyStyle::Implicit))],
                            annotation: None,
                            range: write.range,
                            receiver_kind: MethodSelfKind::Instance,
                            has_value: write.has_value,
                            defined_in_method_body: write.defined_in_method_body,
                        },
                        initialized: if write.has_value && !write.has_value_in_method_body {
                            InitializationStatus::PossiblyUninitialized
                        } else {
                            InitializationStatus::Initialized
                        },
                    },
                )
            })
            .collect();
        Some(SelfAssignments {
            method_name: func_name.id.clone(),
            instance_attributes,
            nn_module_registrations: SmallMap::new(),
        })
    }
}

// Match direct calls in the constructor's executable statements, not calls in deferred bodies.
// Keep only plain local definitions whose names aren't rebound in the constructor.
struct LocalInitializerCalls<'a> {
    definitions: SmallMap<&'a Name, &'a StmtFunctionDef>,
    called: SmallSet<&'a Name>,
}

impl<'a> SourceOrderVisitor<'a> for LocalInitializerCalls<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(def) => {
                if self
                    .definitions
                    .get(&def.name.id)
                    .is_some_and(|known| known.range != def.range)
                {
                    self.definitions.shift_remove(&def.name.id);
                }
                return;
            }
            Stmt::ClassDef(def) => {
                self.definitions.shift_remove(&def.name.id);
                return;
            }
            Stmt::Expr(StmtExpr { value, .. }) => {
                if let Expr::Call(call) = &**value
                    && let Expr::Name(callee) = &*call.func
                    && self
                        .definitions
                        .get(&callee.id)
                        .is_some_and(|def| def.range.end() <= stmt.range().start())
                {
                    self.called.insert(&callee.id);
                }
            }
            _ => {}
        }
        walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Name(name) = expr
            && matches!(name.ctx, ExprContext::Store | ExprContext::Del)
        {
            self.definitions.shift_remove(&name.id);
        }
        if let Expr::Attribute(attr) = expr {
            // The receiver can contain a binding, but the attribute label cannot.
            self.visit_expr(&attr.value);
        } else {
            walk_expr(self, expr);
        }
    }

    fn visit_keyword(&mut self, keyword: &'a Keyword) {
        // A keyword label does not bind a local; its value can contain an assignment.
        self.visit_expr(&keyword.value);
    }

    // Conservatively exclude names reused by other syntactic binders.
    fn visit_identifier(&mut self, identifier: &'a Identifier) {
        self.definitions.shift_remove(&identifier.id);
    }
}

fn called_local_initializer_attributes(body: &[Stmt], receiver: &Name) -> SmallSet<Name> {
    let definitions: SmallMap<_, _> = body
        .iter()
        .filter_map(|stmt| match stmt {
            Stmt::FunctionDef(def) if !def.is_async && def.decorator_list.is_empty() => {
                Some((&def.name.id, def))
            }
            _ => None,
        })
        .collect();
    if definitions.is_empty() {
        return SmallSet::new();
    }
    let mut finder = LocalInitializerCalls {
        definitions,
        called: SmallSet::new(),
    };
    finder.visit_body(body);
    finder
        .called
        .into_iter()
        .filter_map(|name| finder.definitions.get(name))
        .filter(|def| {
            !def.parameters
                .iter()
                .any(|param| &param.name().id == receiver)
                && !Ast::body_contains_yield(&def.body)
        })
        .flat_map(|def| {
            let writes = SelfAttrNames::from_body(receiver, &def.body);
            let captures_receiver = !writes.receiver_rebound;
            writes.names.into_iter().filter_map(move |(name, write)| {
                (captures_receiver && write.has_value_in_method_body).then_some(name)
            })
        })
        .collect()
}

/// Value writes in ordinary helpers reached by direct calls from the constructor.
/// Coverage is syntactic; the existing constructor flow analysis remains independent.
pub(crate) fn constructor_helper_attributes(body: &[Stmt]) -> SmallSet<Name> {
    let Some(init) = body.iter().rev().find_map(|stmt| match stmt {
        Stmt::FunctionDef(function) if function.name.id == dunder::INIT => Some(function),
        _ => None,
    }) else {
        return SmallSet::new();
    };
    if init.is_async || !init.decorator_list.is_empty() {
        return SmallSet::new();
    }
    let Some(receiver) = init.parameters.iter_non_variadic_params().next() else {
        return SmallSet::new();
    };
    let receiver = &receiver.parameter.name.id;
    let mut pending: Vec<_> = direct_receiver_calls(&init.body, receiver).collect();
    let mut initialized = called_local_initializer_attributes(&init.body, receiver);
    if pending.is_empty() && initialized.is_empty() {
        return SmallSet::new();
    }
    let root_writes = SelfAttrNames::from_body(receiver, &init.body);
    if root_writes.receiver_rebound {
        return SmallSet::new();
    }
    let methods = class_local_methods(body);
    if !methods.contains_key(&dunder::INIT) {
        return SmallSet::new();
    }
    let mut visited = SmallSet::new();
    visited.insert(dunder::INIT.clone());
    while let Some(name) = pending.pop() {
        if !visited.insert(name.clone())
            || root_writes
                .names
                .get(name)
                .is_some_and(|write| write.has_value_in_method_body)
        {
            continue;
        }
        let Some(method) = methods.get(name) else {
            continue;
        };
        if Ast::body_contains_yield(&method.body) {
            continue;
        }
        let Some(receiver) = method.parameters.iter_non_variadic_params().next() else {
            continue;
        };
        let receiver = &receiver.parameter.name.id;
        let writes = SelfAttrNames::from_body(receiver, &method.body);
        if writes.receiver_rebound {
            continue;
        }
        pending.extend(
            direct_receiver_calls(&method.body, receiver).filter(|name| {
                !writes
                    .names
                    .get(*name)
                    .is_some_and(|write| write.has_value_in_method_body)
            }),
        );
        initialized.extend(
            writes
                .names
                .into_iter()
                .filter_map(|(name, write)| write.has_value_in_method_body.then_some(name)),
        );
    }
    // Direct constructor writes and deletions retain their existing control-flow checks.
    initialized.retain(|name| {
        !root_writes.deleted_in_method_body.contains(name)
            && !root_writes
                .names
                .get(name)
                .is_some_and(|write| write.has_value_in_method_body)
    });
    initialized
}

fn direct_receiver_calls<'a>(
    body: &'a [Stmt],
    receiver: &'a Name,
) -> impl Iterator<Item = &'a Name> {
    body.iter().filter_map(move |stmt| {
        let Stmt::Expr(statement) = stmt else {
            return None;
        };
        let Expr::Call(call) = &*statement.value else {
            return None;
        };
        let Expr::Attribute(attribute) = &*call.func else {
            return None;
        };
        Ast::expr_receiver_attr(attribute, receiver).map(|name| &name.id)
    })
}

impl<'a> BindingsBuilder<'a> {
    fn parameters(
        &mut self,
        x: &mut Parameters,
        undecorated_idx: Idx<KeyUndecoratedFunction>,
        class_key: Option<Idx<KeyClass>>,
        method_self_kind: MethodSelfKind,
        has_receiver: bool,
        is_sync_init: bool,
        override_func: Option<Idx<KeyUndecoratedFunction>>,
        ignore_annotations: bool,
    ) {
        let has_positional = !x.posonlyargs.is_empty() || !x.args.is_empty();
        let mut self_name = None;
        for x in x.iter_non_variadic_params() {
            let is_first = has_receiver && self_name.is_none();
            if is_first {
                self_name = Some(x.parameter.name.clone());
            }
            let name = x.parameter.name.id.clone();
            let target = if is_first
                && has_positional
                && is_sync_init
                && method_self_kind == MethodSelfKind::Instance
                && x.parameter.annotation.is_some()
            {
                AnnotationTarget::InitReceiver(name)
            } else {
                AnnotationTarget::Param(name)
            };
            self.bind_function_param(
                target,
                &x.parameter,
                undecorated_idx,
                class_key,
                false,
                override_func,
                ignore_annotations,
            );
        }
        if let Some(args) = &x.vararg {
            self.bind_function_param(
                AnnotationTarget::ArgsParam(args.name.id.clone()),
                args,
                undecorated_idx,
                class_key,
                true,
                override_func,
                ignore_annotations,
            );
        }
        if let Some(kwargs) = &x.kwarg {
            self.bind_function_param(
                AnnotationTarget::KwargsParam(kwargs.name.id.clone()),
                kwargs,
                undecorated_idx,
                class_key,
                true,
                override_func,
                ignore_annotations,
            );
        }
        self.scopes
            .set_self_name_if_applicable(self_name, method_self_kind);
    }

    /// Binds the types that the docstring declares, with Sphinx `:param <type> <name>:` and
    /// `:type <name>: <type>` fields, for parameters that have no annotation. This must run
    /// in the scope of the annotations, before the parameter names are bound.
    ///
    /// The docstring of the class is also consulted for `__init__`, because that is where
    /// Sphinx documents the constructor parameters. The docstring of the method itself wins.
    ///
    /// A declared type is only a hint for the parameter, so a docstring type that cannot be
    /// understood is skipped instead of reported.
    ///
    /// Legacy type variables in a docstring type become type parameters of the function, like
    /// those in annotations. Returns the annotations that hold the docstring types, for deciding
    /// the type parameters. A type that `__init__` reads from the class docstring is bound once
    /// for the class, and every `__init__` that reads it shares it.
    fn bind_docstring_param_types(
        &mut self,
        x: &StmtFunctionDef,
        func_name: &Identifier,
        class_docstring_range: Option<TextRange>,
    ) -> Vec<Idx<KeyAnnotation>> {
        let mut types = Vec::new();
        if !self.infer_param_types_from_docstring {
            return types;
        }
        let docstring_ranges = Docstring::range_from_stmts(&x.body)
            .into_iter()
            .chain(class_docstring_range.filter(|_| x.name.id == dunder::INIT))
            .collect::<Vec<_>>();
        let docstrings = docstring_ranges
            .iter()
            .map(|range| self.module_info.code_at(*range).to_owned())
            .collect::<Vec<_>>();
        let declared_types = docstrings
            .iter()
            .map(|docstring| parse_sphinx_param_types(docstring))
            .collect::<Vec<_>>();
        let mut bound_types: SmallMap<TextSize, Expr> = SmallMap::new();
        for param in x.parameters.iter_non_variadic_params() {
            let name = &param.parameter.name;
            if param.parameter.annotation.is_some() {
                continue;
            }
            let Some((range, declared)) = docstring_ranges
                .iter()
                .zip(&declared_types)
                .find_map(|(range, types)| Some((range, types.get(name.id.as_str())?)))
            else {
                continue;
            };
            let start = range.start() + TextSize::new(declared.offset as u32);
            let in_class_docstring = Some(*range) == class_docstring_range;
            // Parameters can share one declaration, as in NumPy's `x, y : int`, and the
            // `__init__`s of a class share the class docstring. The type is bound once, because
            // binding an expression creates keys that are unique to it.
            let shared_key = |expr: &Expr| KeyAnnotation::ClassDocstringType(expr.range());
            let expr = if let Some(expr) = bound_types.get(&start) {
                expr.clone()
            } else {
                let Ok(mut expr) = Ast::parse_expr(declared.type_text, start) else {
                    continue;
                };
                if !(in_class_docstring && self.promised_idx(&shared_key(&expr)).is_some()) {
                    let mut names = Vec::new();
                    let usage = Usage::Static(
                        StaticUsage::TypeExpression(TypeExpressionContext::Other),
                        Evaluation::Eager,
                    );
                    if !is_simple_type_expr(&expr, &mut names)
                        || names.into_iter().any(|x| {
                            matches!(
                                self.look_up_name_for_read(Hashed::new(x), &usage),
                                NameReadInfo::NotFound
                            )
                        })
                    {
                        continue;
                    }
                    self.ensure_type(&mut expr, Evaluation::Eager);
                    self.docstring_type_ranges.push(expr.range());
                }
                bound_types.insert(start, expr.clone());
                expr
            };
            let key = KeyAnnotation::Annotation(ShortIdentifier::new(name));
            if in_class_docstring {
                let shared = match self.promised_idx(&shared_key(&expr)) {
                    Some(shared) => shared,
                    None => self.insert_binding(
                        shared_key(&expr),
                        BindingAnnotation::DocstringParam(name.id.clone(), expr),
                    ),
                };
                // The function's legacy type parameters are bound once its whole signature is.
                let legacy_tparams =
                    self.idx_for_promise(KeyLegacyTypeParams(ShortIdentifier::new(func_name)));
                self.insert_binding(
                    key,
                    BindingAnnotation::ClassDocstringParam(name.id.clone(), shared, legacy_tparams),
                );
                types.push(shared);
            } else {
                types.push(self.insert_binding(
                    key,
                    BindingAnnotation::DocstringParam(name.id.clone(), expr),
                ));
            }
        }
        types
    }

    fn to_return_annotation_with_range(
        &mut self,
        mut x: Expr,
        func_name: &Identifier,
        class_key: Option<Idx<KeyClass>>,
        override_func: Option<Idx<KeyUndecoratedFunction>>,
    ) -> (TextRange, Idx<KeyAnnotation>) {
        let evaluation = self.annotation_evaluation();
        self.with_evaluated_types(|this| this.ensure_type(&mut x, evaluation));
        (
            x.range(),
            self.insert_binding(
                KeyAnnotation::ReturnAnnotation(ShortIdentifier::new(func_name)),
                BindingAnnotation::AnnotateExpr(
                    AnnotationTarget::Return(func_name.id.clone()),
                    x,
                    class_key,
                    override_func,
                ),
            ),
        )
    }

    fn function_header(
        &mut self,
        x: &mut StmtFunctionDef,
        func_name: &Identifier,
        class_key: Option<Idx<KeyClass>>,
        class_docstring_range: Option<TextRange>,
        override_func: Option<Idx<KeyUndecoratedFunction>>,
        parent: &NestingContext,
        def_index: FuncDefIndex,
        ignore_annotations: bool,
    ) -> (
        Option<(TextRange, Idx<KeyAnnotation>)>,
        Option<Idx<KeyLegacyTypeParams>>,
    ) {
        if let Some(tparams) = x.type_params.as_mut() {
            if ignore_annotations {
                // Type parameter names can appear in the body, but their bounds, constraints,
                // and type defaults are part of the ignored signature.
                for param in &mut tparams.type_params {
                    match param {
                        TypeParam::TypeVar(param) => {
                            param.bound = None;
                            param.default = None;
                        }
                        TypeParam::ParamSpec(param) => param.default = None,
                        TypeParam::TypeVarTuple(param) => param.default = None,
                    }
                }
            }
            let owner = parent.owner_path(&self.module_info, func_name.id.as_str());
            self.type_params(
                tparams,
                TParamOwner::Function(def_index),
                func_name.range,
                owner,
            );
        }

        // We need to bind all the parameters expressions _after_ the type params, but before the parameter names,
        // which might shadow some types.
        let mut parameter_annotations = Vec::new();
        for (param, _) in Ast::parameters_iter_mut(&mut x.parameters) {
            if !ignore_annotations && let Some(annotation) = param.annotation.as_deref_mut() {
                let evaluation = self.annotation_evaluation();
                self.with_evaluated_types(|this| this.ensure_type(annotation, evaluation));
                // `bind_function_param` binds the annotation under this key.
                parameter_annotations.push(
                    self.idx_for_promise(KeyAnnotation::Annotation(ShortIdentifier::new(
                        &param.name,
                    ))),
                );
            }
        }

        // Types in the docstring are parameter types, so they are bound with the parameters.
        if !ignore_annotations {
            let types = self.bind_docstring_param_types(x, func_name, class_docstring_range);
            parameter_annotations.extend(types);
        }

        let return_ann_with_range = mem::take(&mut x.returns)
            .filter(|_| !ignore_annotations)
            .map(|e| self.to_return_annotation_with_range(*e, func_name, class_key, override_func));

        // Only a function with annotations can have legacy type parameters. Solving resolves
        // them in the signature and the body from its key. A body without them needs no entry,
        // because only a class body hides the type parameters of an enclosing definition. The
        // parameters see only the type parameters that the parameters and docstring types
        // declare, so `P.args` needs a parameter that binds `P` (PEP 612). The rest of the
        // signature, up to the body, sees all of them: the return annotation, comments on it and
        // the docstring. A type that `__init__` reads from the class docstring is shared by the
        // class's `__init__`s, so it keeps the type variables that are not in scope in the class
        // body, and each `__init__` replaces them with its own type parameters.
        let legacy_tparams = (!parameter_annotations.is_empty() || return_ann_with_range.is_some())
            .then(|| {
                self.bind_legacy_type_params(
                    func_name,
                    QuantifiedAnchor::Function(def_index),
                    x.type_params.is_some(),
                    LegacyTypeParamsSignature::Function {
                        parameters: parameter_annotations.into_boxed_slice(),
                        returns: return_ann_with_range.map(|(_, idx)| idx),
                    },
                )
            });
        if let Some(legacy_tparams) = legacy_tparams {
            let docstring_len = usize::from(Docstring::range_from_stmts(&x.body).is_some());
            let body = &x.body[docstring_len..];
            let signature_end = body
                .first()
                .map_or(x.range.end(), |stmt| stmt.range().start());
            self.record_signature_scope(x.parameters.range, legacy_tparams, true);
            self.record_signature_scope(
                TextRange::new(x.parameters.range.end(), signature_end),
                legacy_tparams,
                false,
            );
            self.record_body_scope(body, None, Some(legacy_tparams));
        }
        (return_ann_with_range, legacy_tparams)
    }

    /// Seed the class cell, or an uninitialized lambda local that shadows it.
    pub(crate) fn bind_dunder_class(
        &mut self,
        range: TextRange,
        class_object_idx: Option<Idx<Key>>,
    ) {
        let name = Identifier::new(dunder::CLASS.clone(), TextRange::empty(range.start()));
        let (binding, style) = match class_object_idx {
            Some(idx) => (Binding::Forward(idx), FlowStyle::Other),
            None => (Binding::Any(AnyStyle::Error), FlowStyle::Uninitialized),
        };
        self.scopes.add_name_to_current_static(&name);
        let idx = self.insert_binding(Key::Definition(ShortIdentifier::new(&name)), binding);
        self.bind_name(&name.id, idx, style);
    }

    /// Handle creating a scope and binding the function body.
    ///
    /// Note that are some aspects of function analysis (such as implicit return analysis) that also depend on the
    /// function body but are not handled here.
    fn function_body_scope(
        &mut self,
        parameters: &mut Box<Parameters>,
        body: ThinVec<Stmt>,
        range: TextRange,
        func_name: &Identifier,
        parent: &NestingContext,
        undecorated_idx: Idx<KeyUndecoratedFunction>,
        class_key: Option<Idx<KeyClass>>,
        method_self_kind: MethodSelfKind,
        has_receiver: bool,
        is_sync_init: bool,
        override_func: Option<Idx<KeyUndecoratedFunction>>,
    ) -> (
        YieldsAndReturns,
        Option<SelfAssignments>,
        Vec<UnusedParameter>,
        Vec<UnusedVariable>,
    ) {
        self.scopes
            .push_function_scope(range, func_name, class_key.is_some());
        self.parameters(
            parameters,
            undecorated_idx,
            class_key,
            method_self_kind,
            has_receiver,
            is_sync_init,
            override_func,
            false,
        );
        self.init_static_scope(&body, false);
        self.seed_captured_variables();
        if class_key.is_some() && !self.scopes.current_static_contains(&dunder::CLASS) {
            let class_object_idx = self.scopes.enclosing_class_object_idx().unwrap();
            self.bind_dunder_class(range, Some(class_object_idx));
        }
        let (_, index) = self
            .def_paths
            .get(func_name.range)
            .expect("a function gets its path before its body is bound");
        self.stmts(
            body,
            &NestingContext::function(ShortIdentifier::new(func_name), index, parent.dupe()),
        );
        let (yields_and_returns, self_assignments, unused_parameters, unused_variables) =
            self.scopes.pop_function_scope();
        (
            yields_and_returns,
            self_assignments,
            unused_parameters,
            unused_variables,
        )
    }

    /// Lightweight alternative to `function_body_scope`: creates parameter
    /// bindings but does not analyze the body statements.  Used when
    /// `check_unannotated_defs = false` (in CLI/batch mode) or
    /// `@no_type_check` to avoid wasted work.
    fn unchecked_function_body_scope(
        &mut self,
        parameters: &mut Box<Parameters>,
        body: ThinVec<Stmt>,
        range: TextRange,
        func_name: &Identifier,
        undecorated_idx: Idx<KeyUndecoratedFunction>,
        class_key: Option<Idx<KeyClass>>,
        method_self_kind: MethodSelfKind,
        has_receiver: bool,
        is_sync_init: bool,
        override_func: Option<Idx<KeyUndecoratedFunction>>,
        ignore_annotations: bool,
    ) -> Option<SelfAssignments> {
        // Push a scope to create the parameter keys (but do nothing else with it).
        self.scopes
            .push_function_scope(range, func_name, class_key.is_some());
        self.parameters(
            parameters,
            undecorated_idx,
            class_key,
            method_self_kind,
            has_receiver,
            is_sync_init,
            override_func,
            ignore_annotations,
        );
        self.scopes.pop();
        // Receiver methods use a simple visitor to find `self.<attr>` assignments.
        if has_receiver {
            SelfAttrNames::find(func_name, parameters, body)
        } else {
            None
        }
    }

    /// Compute a `Key::ReturnImplicit` / `Binding::ReturnImplicit` for the given function body.
    ///
    /// This function must not be called unless the function body statements will be bound;
    /// it relies on that binding to ensure we don't have a dangling `Idx<Key>` (which could lead
    /// to a panic).
    fn implicit_return(&mut self, body: &[Stmt], func_name: &Identifier) -> Idx<Key> {
        let last_exprs = function_last_expressions(body, self.sys_info, false).map(|x| {
            x.clauses
                .into_map(|clause| {
                    clause
                        .into_map(|path| self.last_path(path))
                        .into_boxed_slice()
                })
                .into_boxed_slice()
        });
        self.insert_binding(
            Key::ReturnImplicit(ShortIdentifier::new(func_name)),
            Binding::ReturnImplicit(ReturnImplicit { last_exprs }),
        )
    }

    /// Handles both checking yield / return expressions and binding the return type.
    fn analyze_return_type(
        &mut self,
        func_name: &Identifier,
        class_key: Option<Idx<KeyClass>>,
        is_async: bool,
        yields_and_returns: YieldsAndReturns,
        return_ann_with_range: Option<(TextRange, Idx<KeyAnnotation>)>,
        implicit_return: Option<Idx<Key>>,
        should_infer_return_type: bool,
        is_stub: bool,
        diverges_without_exit: bool,
    ) {
        let is_generator = yields_and_returns.is_generator;
        let return_ann = return_ann_with_range.as_ref().map(|(_, key)| *key);
        let implicit_dunder_new_self =
            if func_name.id == dunder::NEW && return_ann_with_range.is_none() {
                class_key
            } else {
                None
            };
        // Collect the keys of explicit returns.
        let return_keys = yields_and_returns
            .returns
            .into_map(|(idx, x, is_unreachable, narrowed_params)| {
                self.insert_binding_idx(
                    idx,
                    Binding::ReturnExplicit(Box::new(ReturnExplicit {
                        annot: return_ann,
                        expr: x.value,
                        is_generator,
                        is_async,
                        range: x.range,
                        is_unreachable,
                        narrowed_params,
                    })),
                )
            })
            .into_boxed_slice();

        let infer_send =
            return_ann.is_none() && should_infer_return_type && implicit_return.is_some();
        // Collect the keys of yield expressions.
        let yield_keys = yields_and_returns
            .yields
            .into_map(|(idx, x, is_unreachable)| {
                self.insert_binding_idx(
                    idx,
                    if is_unreachable {
                        BindingYield::Unreachable(x)
                    } else {
                        BindingYield::Yield {
                            annot: return_ann,
                            infer_send,
                            expr: x,
                        }
                    },
                )
            })
            .into_boxed_slice();
        let yield_from_keys = yields_and_returns
            .yield_froms
            .into_map(|(idx, x, is_unreachable)| {
                self.insert_binding_idx(
                    idx,
                    if is_unreachable {
                        BindingYieldFrom::Unreachable(x)
                    } else {
                        BindingYieldFrom::YieldFrom(return_ann, IsAsync::new(is_async), x)
                    },
                )
            })
            .into_boxed_slice();

        let return_type_binding = {
            let kind = match (return_ann_with_range, implicit_return, is_stub) {
                (Some((range, annotation)), Some(implicit_return), false) => {
                    self.insert_binding(
                        KeyExpect::ValidateImplicitReturn(range),
                        BindingExpect::ValidateImplicitReturn {
                            annotation,
                            implicit_return,
                            is_async,
                            is_generator,
                            has_explicit_return: !return_keys.is_empty(),
                            diverges_without_exit,
                        },
                    );
                    ReturnTypeKind::ShouldTrustAnnotation {
                        annotation,
                        is_generator,
                    }
                }
                // We have an explicit return annotation on a stub function, so we just trust it, ignoring the implicit return.
                (Some((_, annotation)), Some(_), true)
                // We have an explicit return annotation and no implicit return.
                | (Some((_, annotation)), None, _) => {
                    ReturnTypeKind::ShouldTrustAnnotation {
                        annotation,
                        is_generator,
                    }
                }
                (None, Some(implicit_return), _) if should_infer_return_type => {
                    // We don't have an explicit return annotation, but we want to infer it.
                    ReturnTypeKind::ShouldInferType {
                        returns: return_keys,
                        implicit_return,
                        yields: yield_keys,
                        yield_froms: yield_from_keys,
                        is_generator,
                    }
                }
                (None, _, _) => {
                    // We don't have an explicit return annotation, or we don't want to infer return type.
                    // Just treat the return type as `Any`.
                    ReturnTypeKind::ShouldReturnAny {
                        is_generator,
                    }
                }
            };
            Binding::ReturnType(Box::new(ReturnType {
                kind,
                is_async,
                implicit_dunder_new_self,
            }))
        };
        self.insert_binding(
            Key::ReturnType(ShortIdentifier::new(func_name)),
            return_type_binding,
        );
    }

    fn mark_as_returns_any(
        &mut self,
        func_name: &Identifier,
        class_key: Option<Idx<KeyClass>>,
        is_async: bool,
    ) {
        // Even when body analysis is skipped, an unannotated __new__ still defaults to Self.
        if func_name.id == dunder::NEW
            && let Some(class_key) = class_key
        {
            self.insert_binding(
                Key::ReturnType(ShortIdentifier::new(func_name)),
                Binding::ReturnType(Box::new(ReturnType {
                    kind: ReturnTypeKind::ShouldReturnAny {
                        is_generator: false,
                    },
                    is_async,
                    implicit_dunder_new_self: Some(class_key),
                })),
            );
            return;
        }
        self.insert_binding(
            Key::ReturnType(ShortIdentifier::new(func_name)),
            // TODO(grievejia): traverse the function body and calculate the `is_generator` flag, then
            // use ReturnTypeKind::ShouldReturnAny to get more precision here.
            Binding::Any(AnyStyle::Implicit),
        );
    }

    fn decorators(&mut self, decorator_list: ThinVec<Decorator>, usage: &mut Usage) -> Decorators {
        let mut is_overload = false;
        let mut is_override = false;
        let mut has_no_type_check = false;
        let mut is_abstract_method = false;
        let mut is_classmethod = false;
        let mut is_staticmethod = false;
        let mut decorator_kind = FunctionDecorators::Undecorated;
        let mut all_receiver_overload = true;
        for d in &decorator_list {
            let special_export = self.as_special_export(&d.expression);
            let receiver_special = if self.track_classmethod_uses {
                self.as_receiver_special_export(&d.expression)
            } else {
                None
            };
            all_receiver_overload &= receiver_special == Some(SpecialExport::Overload);
            decorator_kind = if decorator_list.len() == 1 {
                FunctionDecorators::single(receiver_special)
            } else {
                FunctionDecorators::Other
            };
            is_overload = is_overload || matches!(special_export, Some(SpecialExport::Overload));
            is_override = is_override || matches!(special_export, Some(SpecialExport::Override));
            is_abstract_method = is_abstract_method
                || matches!(
                    special_export,
                    Some(SpecialExport::AbstractMethod | SpecialExport::AbstractClassMethod)
                );
            has_no_type_check =
                has_no_type_check || matches!(special_export, Some(SpecialExport::NoTypeCheck));
            is_classmethod = is_classmethod
                || matches!(
                    special_export,
                    Some(SpecialExport::ClassMethod | SpecialExport::AbstractClassMethod)
                );
            is_staticmethod =
                is_staticmethod || matches!(special_export, Some(SpecialExport::StaticMethod));
        }
        if is_overload {
            decorator_kind = if all_receiver_overload {
                FunctionDecorators::Overload
            } else {
                FunctionDecorators::OverloadWithOther
            };
        }
        let decorators = self
            .ensure_and_bind_decorators(decorator_list, usage)
            .into_boxed_slice();
        Decorators {
            has_no_type_check,
            is_overload,
            is_abstract_method,
            is_override,
            is_classmethod,
            is_staticmethod,
            decorator_kind,
            decorators,
        }
    }

    /// Returns the body kind, whether the body statements were bound, whether the return
    /// type is inferred, and the `self` assignments.
    fn function_body(
        &mut self,
        parameters: &mut Box<Parameters>,
        body: ThinVec<Stmt>,
        decorators: &Decorators,
        range: TextRange,
        is_async: bool,
        return_ann_with_range: Option<(TextRange, Idx<KeyAnnotation>)>,
        func_name: &Identifier,
        parent: &NestingContext,
        undecorated_idx: Idx<KeyUndecoratedFunction>,
        class_key: Option<Idx<KeyClass>>,
    ) -> (BodyKind, bool, bool, Option<SelfAssignments>) {
        // If the first statement in the body is a docstring, remove it
        let body_no_docstring = if let Some(s) = body.first()
            && is_docstring(s)
        {
            &body.as_slice()[1..]
        } else {
            body.as_slice()
        };
        let body_kind = match body_no_docstring {
            // raise NotImplementedError(...)
            [Stmt::Raise(StmtRaise { exc: Some(exc), .. })]
                if self.as_special_export(match &**exc {
                    Expr::Call(ExprCall { func, .. }) => func,
                    other => other,
                }) == Some(SpecialExport::NotImplementedError) =>
            {
                BodyKind::RaiseNotImplementedError
            }
            // return NotImplemented
            [
                Stmt::Return(StmtReturn {
                    value: Some(val), ..
                }),
            ] if self.as_special_export(val) == Some(SpecialExport::NotImplemented) => {
                BodyKind::ReturnNotImplemented
            }
            // ...
            [Stmt::Expr(StmtExpr { value, .. })] if value.is_ellipsis_literal_expr() => {
                BodyKind::Ellipsis
            }
            [] | [Stmt::Pass(_)] => BodyKind::Trivial,
            _ => BodyKind::Other,
        };
        if decorators.is_overload && !body_kind.is_placeholder_or_trivial() {
            self.error(
                func_name.range(),
                ErrorKind::UselessOverloadBody,
                "`@overload` bodies should not contain executable logic".to_owned(),
            );
        }
        let facts = FuncFacts {
            body_kind,
            is_in_protocol_class: self.scopes.is_in_protocol_class(),
            is_abstract_method: decorators.is_abstract_method,
            is_overload: decorators.is_overload,
            is_in_type_checking_block: self.type_checking_depth > 0,
        };
        let diverges_without_exit = function_last_expressions(&body, self.sys_info, true)
            .is_some_and(|paths| {
                !paths.decided_by_environment && paths.clauses.iter().any(Vec::is_empty)
            });
        let ignore_unused_parameters = body_kind.is_placeholder_or_trivial()
            || decorators.is_overload
            || decorators.is_override
            || decorators.is_abstract_method;
        // `__new__` receives the class even when explicitly decorated as a staticmethod.
        let has_receiver =
            class_key.is_some() && (!decorators.is_staticmethod || func_name.id == dunder::NEW);
        let method_self_kind = if class_key.is_some()
            && (decorators.is_classmethod
                || func_name.id == dunder::INIT_SUBCLASS
                || func_name.id == dunder::NEW)
        {
            MethodSelfKind::Class
        } else {
            MethodSelfKind::Instance
        };

        let is_unannotated =
            !self.check_unannotated_defs && !is_annotated(&return_ann_with_range, parameters);
        let skips_body =
            decorators.has_no_type_check || (is_unannotated && !self.analyze_unannotated_for_ide);
        let override_func =
            (decorators.is_override && class_key.is_some()).then_some(undecorated_idx);
        debug_assert!(override_func.is_none() || class_key.is_some());
        let is_sync_init = !is_async && func_name.id == dunder::INIT;
        let (is_return_inferred, self_assignments) = if skips_body {
            self.mark_as_returns_any(func_name, class_key, is_async);
            let self_assignments = self.unchecked_function_body_scope(
                parameters,
                body,
                range,
                func_name,
                undecorated_idx,
                class_key,
                method_self_kind,
                has_receiver,
                is_sync_init,
                override_func,
                decorators.has_no_type_check,
            );
            (false, self_assignments)
        } else if is_unannotated {
            let implicit_return = Some(self.implicit_return(&body, func_name));
            let (yields_and_returns, self_assignments, _, _) = self.function_body_scope(
                parameters,
                body,
                range,
                func_name,
                parent,
                undecorated_idx,
                class_key,
                method_self_kind,
                has_receiver,
                is_sync_init,
                override_func,
            );
            self.analyze_return_type(
                func_name,
                class_key,
                is_async,
                yields_and_returns,
                return_ann_with_range,
                implicit_return,
                false,
                facts.is_stub(),
                diverges_without_exit,
            );
            (false, self_assignments)
        } else {
            // Compute implicit_return: in this branch the body is always fully analyzed,
            // so we can always determine whether there's an implicit return.
            let implicit_return = Some(self.implicit_return(&body, func_name));
            let (yields_and_returns, self_assignments, unused_parameters, unused_variables) = self
                .function_body_scope(
                    parameters,
                    body,
                    range,
                    func_name,
                    parent,
                    undecorated_idx,
                    class_key,
                    method_self_kind,
                    has_receiver,
                    is_sync_init,
                    override_func,
                );
            if !ignore_unused_parameters {
                self.record_unused_parameters(unused_parameters);
            }
            self.record_unused_variables(unused_variables);
            let should_infer = match self.infer_return_types {
                InferReturnTypes::Checked => true,
                InferReturnTypes::Annotated => is_annotated(&return_ann_with_range, parameters),
                InferReturnTypes::Never => false,
            };
            self.analyze_return_type(
                func_name,
                class_key,
                is_async,
                yields_and_returns,
                return_ann_with_range,
                implicit_return,
                should_infer,
                facts.is_stub(),
                diverges_without_exit,
            );
            // Mirror the `ReturnTypeKind::ShouldInferType` arm in `analyze_return_type`:
            // we infer iff there's no return annotation and inference was requested.
            // `implicit_return` is always `Some` in this branch. We additionally
            // exclude unannotated `__new__`, whose effective return type is
            // overridden to `Self` at solve time (see `implicit_dunder_new_self`),
            // not the body-inferred type — so callers should not treat the
            // visible return as derived from the body.
            let is_implicit_dunder_new = func_name.id == dunder::NEW && class_key.is_some();
            let is_return_inferred =
                should_infer && return_ann_with_range.is_none() && !is_implicit_dunder_new;
            (is_return_inferred, self_assignments)
        };

        (body_kind, !skips_body, is_return_inferred, self_assignments)
    }

    pub(crate) fn function_def(&mut self, mut x: StmtFunctionDef, parent: &NestingContext) {
        // Parse-error recovery produces a nameless function (e.g. a `def` with no
        // name, or a decorator with no definition after it). It defines nothing,
        // but its decorators are still expressions that the static definitions pass
        // has walked, so they need bindings for anything they define.
        if x.name.id.is_empty() {
            self.ensure_and_bind_decorators(
                mem::take(&mut x.decorator_list),
                &mut Usage::Unchecked,
            );
            return;
        }
        let func_name = x.name.clone();
        let mut def_idx =
            self.declare_current_idx(Key::Definition(ShortIdentifier::new(&func_name)));

        let func_def_index = self.func_def_index(&func_name, parent);

        let undecorated_idx =
            self.idx_for_promise(KeyUndecoratedFunction(ShortIdentifier::new(&func_name)));

        // Get preceding function definition, if any. Used for building an overload type.
        let (function_idx, pred_idx, is_contiguous) = self.create_function_index(&func_name);

        let class_key = self.scopes.current_class_key();
        let class_docstring_range = self.scopes.current_class_docstring_range();
        let enclosing_class = class_key.or_else(|| self.scopes.current_method_context());
        let shape_metadata = self.record_shape_function_metadata(
            &x,
            class_key.is_none() && !parent.has_function_ancestor(),
            enclosing_class,
            func_def_index,
        );

        self.maybe_record_pytest_fixture_definition(&x, class_key);

        let receiver_uses = self.classmethod_receiver_uses(&x);
        let decorators = self.decorators(mem::take(&mut x.decorator_list), def_idx.usage());
        self.link_shared_parameters(
            &func_name,
            &x.parameters,
            pred_idx,
            is_contiguous,
            decorators.is_overload,
        );
        // A function can only be an abstract method if a decorator makes it one, if it continues
        // an overload chain, or if it is a protocol member.
        let may_be_abstract = !decorators.decorators.is_empty()
            || pred_idx.is_some()
            || self.scopes.is_in_protocol_class();
        // Method annotations of an `@override` method may be dictated by the base
        // signature; stamping the method lets the solver exempt them.
        let override_func =
            (decorators.is_override && class_key.is_some()).then_some(undecorated_idx);
        debug_assert!(override_func.is_none() || class_key.is_some());

        // Python evaluates a function's defaults in the scope around it, after its decorators and
        // before its annotations, and its annotations there too when they are evaluated eagerly and
        // the function has no type parameters. So those are bound before the annotation scope is
        // entered, as the expressions of a statement there are.
        for (_, default) in Ast::parameters_iter_mut(&mut x.parameters) {
            if let Some(default) = default {
                self.ensure_expr_opt(default.as_deref_mut(), def_idx.usage());
            }
        }
        let header_in_annotation_scope =
            x.type_params.is_some() || !matches!(self.annotation_evaluation(), Evaluation::Eager);
        if header_in_annotation_scope {
            self.scopes.push(Scope::annotation(x.range));
        }
        let (return_ann_with_range, legacy_tparams) = self.function_header(
            &mut x,
            &func_name,
            class_key,
            class_docstring_range,
            override_func,
            parent,
            func_def_index,
            decorators.has_no_type_check,
        );
        if !header_in_annotation_scope {
            self.scopes.push(Scope::annotation(x.range));
        }

        let docstring_range = Docstring::range_from_stmts(x.body.as_slice());
        let calls_super_method = SuperMethodCallFinder::find(&func_name.id, &x.body);
        let previous_tracking = mem::replace(&mut self.track_classmethod_uses, false);
        let (body_kind, is_body_bound, is_return_inferred, self_assignments) = self.function_body(
            &mut x.parameters,
            mem::take(&mut x.body),
            &decorators,
            x.range,
            x.is_async,
            return_ann_with_range,
            &func_name,
            parent,
            undecorated_idx,
            class_key,
        );

        self.track_classmethod_uses = previous_tracking;
        // Pop the annotation scope to get back to the parent scope, and handle this
        // case where we need to track assignments to `self` from methods.
        self.scopes.pop();
        self.scopes
            .record_self_assignments_if_applicable(self_assignments);
        self.record_classmethod_function(undecorated_idx, decorators.decorator_kind, receiver_uses);
        let is_decorated = !decorators.decorators.is_empty();
        let undecorated_idx = self.insert_binding_idx(
            undecorated_idx,
            BindingUndecoratedFunction {
                def_index: func_def_index,
                def: FunctionDefData::new(x),
                is_in_type_checking_block: self.type_checking_depth > 0,
                body_kind,
                is_return_inferred,
                calls_super_method,
                class_key,
                decorators: decorators.decorators,
                legacy_tparams,
                parent: parent.dupe(),
                // The solver validates a type-level DSL function by inferring expressions in
                // its body, which only have bindings if the body was bound.
                type_shape_dsl_def: shape_metadata.type_shape_dsl_def.filter(|_| is_body_bound),
            },
        );

        self.insert_binding_idx(
            function_idx,
            BindingDecoratedFunction {
                undecorated_idx,
                successor: None,
                docstring_range,
                is_contiguous,
            },
        );
        if let Some(predecessor) = pred_idx {
            self.insert_binding(
                KeyExpect::OverloadImplementation(func_name.range),
                BindingExpect::OverloadImplementation {
                    implementation: function_idx,
                    predecessor,
                },
            );
        }

        // The decorators are applied once the function is created, before its name is bound.
        if is_decorated {
            self.scopes.raise_point(Op::Decorator);
        }
        self.bind_current_as(
            &func_name,
            def_idx,
            Binding::Function {
                decorated_idx: function_idx,
                pred_idx,
                in_class: class_key.is_some(),
            },
            FlowStyle::FunctionDef {
                function_idx,
                has_return_annotation: return_ann_with_range.is_some(),
                is_overload: decorators.is_overload,
                may_be_abstract,
            },
        );

        self.scopes
            .set_last_func_def(Some((func_name.id.clone(), decorators.is_overload)));
    }
}

/// A path that may fall off the end of a body: its last statement, the expression that keys
/// it, and the ranges of the `if` suites enclosing it whose test may make it dead.
#[derive(Clone)]
pub(crate) struct LastPathExpr<'a> {
    pub(crate) last: LastStmt,
    pub(crate) expr: &'a Expr,
    pub(crate) guards: Box<[TextRange]>,
}

/// Path endings as a DNF: the region diverges if any clause fully diverges.
/// Each clause is an AND of endings (every path in that alternative must be Never /
/// non-fallthrough). An empty clause means that alternative never falls through.
pub(crate) struct LastExpressions<'a> {
    pub(crate) clauses: Vec<Vec<LastPathExpr<'a>>>,
    /// Set when the configured environment decided which paths exist, by pruning a branch or
    /// settling an assertion. The answer then holds for that configuration only, which suits
    /// inferring a return type but not reporting code as dead.
    pub(crate) decided_by_environment: bool,
}

fn or_dnf<'a>(
    a: Option<Vec<Vec<LastPathExpr<'a>>>>,
    b: Option<Vec<Vec<LastPathExpr<'a>>>>,
) -> Option<Vec<Vec<LastPathExpr<'a>>>> {
    match (a, b) {
        (None, None) => None,
        (Some(x), None) | (None, Some(x)) => Some(x),
        (Some(mut x), Some(y)) => {
            x.extend(y);
            Some(x)
        }
    }
}

fn and_dnf<'a>(
    a: Option<Vec<Vec<LastPathExpr<'a>>>>,
    b: Option<Vec<Vec<LastPathExpr<'a>>>>,
) -> Option<Vec<Vec<LastPathExpr<'a>>>> {
    match (a, b) {
        (None, _) | (_, None) => None,
        (Some(a), Some(b)) => {
            let mut out = Vec::with_capacity(a.len() * b.len());
            for ca in &a {
                for cb in &b {
                    let mut clause = ca.clone();
                    clause.extend(cb.iter().cloned());
                    out.push(clause);
                }
            }
            Some(out)
        }
    }
}

/// Given the body of a function, what are the potential expressions that
/// could be the last ones to be executed, where the function then falls off the end.
///
/// * Return None to say there are branches that fall off the end always.
/// * Return Some with an empty clause to say that we can never reach the end (e.g. always return, raise)
/// * Return Some(clauses) as DNF over endings that may be the last expression.
///
/// When `exits_fall_through` is true, a suite ending in return, raise, or a failing assert counts as
/// falling off the end.
pub(crate) fn function_last_expressions<'a>(
    x: &'a [Stmt],
    sys_info: SysInfo,
    exits_fall_through: bool,
) -> Option<LastExpressions<'a>> {
    fn f<'a>(
        sys_info: SysInfo,
        x: &'a [Stmt],
        guards: &mut Vec<TextRange>,
        environment: &mut bool,
        exits_fall_through: bool,
    ) -> Option<Vec<Vec<LastPathExpr<'a>>>> {
        fn loop_body_has_break_statement(statement: &Stmt, has_break: &mut bool) {
            match statement {
                Stmt::Break(_) => {
                    *has_break = true;
                }
                Stmt::While(_) | Stmt::For(_) => {}
                _ => statement
                    .recurse(&mut |statement| loop_body_has_break_statement(statement, has_break)),
            }
        }

        match x.last()? {
            Stmt::Expr(x) => Some(vec![vec![LastPathExpr {
                last: LastStmt::Expr,
                expr: &x.value,
                guards: guards.as_slice().into(),
            }]]),
            Stmt::Return(_) | Stmt::Raise(_) | Stmt::Assert(_) if exits_fall_through => None,
            Stmt::Return(_) | Stmt::Raise(_) => Some(vec![vec![]]),
            Stmt::Assert(x) if sys_info.evaluate_bool(&x.test) == Some(false) => {
                *environment |= SysInfo::depends_on_sys_info(&x.test);
                Some(vec![vec![]])
            }
            Stmt::With(x) => {
                let kind = IsAsync::new(x.is_async);
                let mut with_clause = Vec::new();
                for y in &x.items {
                    with_clause.push(LastPathExpr {
                        last: LastStmt::With(kind),
                        expr: &y.context_expr,
                        guards: guards.as_slice().into(),
                    });
                }
                let body = f(sys_info, &x.body, guards, environment, exits_fall_through)?;
                and_dnf(Some(vec![with_clause]), Some(body))
            }
            Stmt::While(x) => {
                let test_value = sys_info.evaluate_bool(&x.test);
                *environment |= SysInfo::depends_on_sys_info(&x.test);
                let mut has_break = false;
                if test_value != Some(false) {
                    x.body
                        .visit(&mut |stmt| loop_body_has_break_statement(stmt, &mut has_break));
                }
                if test_value == Some(true) && !has_break {
                    Some(vec![vec![]])
                } else if has_break || x.orelse.is_empty() {
                    None
                } else {
                    f(sys_info, &x.orelse, guards, environment, exits_fall_through)
                }
            }
            Stmt::For(x) => {
                let mut has_break = false;
                x.body
                    .visit(&mut |stmt| loop_body_has_break_statement(stmt, &mut has_break));
                if has_break || x.orelse.is_empty() {
                    None
                } else {
                    f(sys_info, &x.orelse, guards, environment, exits_fall_through)
                }
            }
            Stmt::If(x) => {
                *environment |= iter::once(Some(&*x.test))
                    .chain(x.elif_else_clauses.iter().map(|c| c.test.as_ref()))
                    .any(|t| t.is_some_and(SysInfo::depends_on_sys_info));
                let mut last_test = None;
                let mut any_branch_processed = false;
                // AND-identity for diverge formulas: always diverges.
                let mut acc: Option<Vec<Vec<LastPathExpr<'a>>>> = Some(vec![vec![]]);
                for (index, (range, test, body)) in sys_info.pruned_if_branches(x).enumerate() {
                    any_branch_processed = true;
                    last_test = test;
                    // A suite whose test makes it dead never reaches its end, whichever paths it
                    // has, so its `BranchEnd` guards them, and stands for the suite when it falls
                    // off its end. The binder gives one to every suite with a test of its own or
                    // a test above it. In this pruned view, that is every suite but a first one
                    // without a test: a clause whose test `SysInfo` evaluates as true, which runs
                    // whenever the statement does, or an `else` after clauses whose tests it
                    // evaluates as false.
                    // Neither can be dead by its test, so it needs no guard.
                    let branch = if index == 0 && test.is_none() {
                        f(sys_info, body, guards, environment, exits_fall_through)?
                    } else {
                        guards.push(range);
                        let branch = f(sys_info, body, guards, environment, exits_fall_through);
                        guards.pop();
                        branch.unwrap_or_else(|| {
                            vec![vec![LastPathExpr {
                                last: LastStmt::BranchEnd(range),
                                expr: &x.test,
                                guards: guards.as_slice().into(),
                            }]]
                        })
                    };
                    acc = and_dnf(acc, Some(branch));
                }
                if !any_branch_processed {
                    return None;
                }
                if last_test.is_some() {
                    // The chain has no `else`, so control may fall through it. The fall-through's
                    // `BranchEnd` decides whether it is dead, either because its test settles it
                    // or because the chain is type-exhaustive. We use the test expression as a
                    // placeholder; the key is found by the range.
                    let fall_through = vec![LastPathExpr {
                        last: LastStmt::BranchEnd(TextRange::empty(x.range.start())),
                        expr: &x.test,
                        guards: guards.as_slice().into(),
                    }];
                    acc = and_dnf(acc, Some(vec![fall_through]));
                }
                acc
            }
            Stmt::Try(x) => {
                // Fall-through after try/finally requires both the try path and the finally
                // path to fall through, so the try diverges if either side diverges (OR).
                let body_paths = {
                    let mut body_acc: Option<Vec<Vec<LastPathExpr<'a>>>> = Some(vec![vec![]]);
                    let body_suite = if x.orelse.is_empty() {
                        &x.body
                    } else {
                        &x.orelse
                    };
                    match f(
                        sys_info,
                        body_suite,
                        guards,
                        environment,
                        exits_fall_through,
                    ) {
                        None => body_acc = None,
                        Some(p) => body_acc = and_dnf(body_acc, Some(p)),
                    }
                    if body_acc.is_some() {
                        for handler in &x.handlers {
                            match handler {
                                ExceptHandler::ExceptHandler(h) => {
                                    match f(
                                        sys_info,
                                        &h.body,
                                        guards,
                                        environment,
                                        exits_fall_through,
                                    ) {
                                        None => {
                                            body_acc = None;
                                            break;
                                        }
                                        Some(p) => body_acc = and_dnf(body_acc, Some(p)),
                                    }
                                }
                            }
                        }
                    }
                    body_acc
                };
                if x.finalbody.is_empty() {
                    body_paths
                } else {
                    let finally_paths = f(
                        sys_info,
                        &x.finalbody,
                        guards,
                        environment,
                        exits_fall_through,
                    );
                    or_dnf(finally_paths, body_paths)
                }
            }
            Stmt::Match(x) => {
                let mut syntactically_exhaustive = false;
                let mut acc: Option<Vec<Vec<LastPathExpr<'a>>>> = Some(vec![vec![]]);
                for case in x.cases.iter() {
                    let branch = f(
                        sys_info,
                        &case.body,
                        guards,
                        environment,
                        exits_fall_through,
                    )?;
                    acc = and_dnf(acc, Some(branch));
                    if match_case_always_matches(&case.pattern, &x.subject, case.guard.as_deref()) {
                        syntactically_exhaustive = true;
                        break;
                    }
                }
                if !syntactically_exhaustive {
                    let exhaustive = vec![LastPathExpr {
                        last: LastStmt::Exhaustive(x.range),
                        expr: x.subject.as_ref(),
                        guards: guards.as_slice().into(),
                    }];
                    acc = and_dnf(acc, Some(vec![exhaustive]));
                }
                acc
            }
            _ => None,
        }
    }

    let mut environment = false;
    let clauses = f(
        sys_info,
        x,
        &mut Vec::new(),
        &mut environment,
        exits_fall_through,
    )?;
    Some(LastExpressions {
        clauses,
        decided_by_environment: environment,
    })
}

fn is_docstring(x: &Stmt) -> bool {
    match x {
        Stmt::Expr(StmtExpr { value, .. }) => value.is_string_literal_expr(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use pyrefly_python::ast::Ast;
    use ruff_python_ast::Expr;
    use ruff_python_ast::PySourceType;
    use ruff_python_ast::Stmt;
    use ruff_python_ast::name::Name;
    use ruff_text_size::TextRange;
    use ruff_text_size::TextSize;

    use crate::binding::function::SelfAttrNames;
    use crate::binding::function::SelfAttrWrite;

    #[test]
    fn self_attr_names_expr_lvalue_preserves_supported_targets() {
        let source = "(self.tuple_attr, [self.list_attr, *self.starred_attr, name, items[0], other.attr, self.child.attr, self.repeated, self.repeated])";
        let (module, errors, _) = Ast::parse(source, PySourceType::Python);
        assert!(errors.is_empty(), "unexpected parse errors: {errors:?}");
        let expr = match module.body.into_iter().next() {
            Some(Stmt::Expr(stmt)) => *stmt.value,
            other => panic!("expected an expression statement, got {other:?}"),
        };
        let Expr::Tuple(_) = &expr else {
            panic!("expected a tuple expression");
        };

        let self_name = Name::new_static("self");
        let mut finder = SelfAttrNames {
            self_name: &self_name,
            names: Default::default(),
            receiver_rebound: false,
            deleted_in_method_body: Default::default(),
        };
        finder.expr_lvalue(&expr, true, false);

        assert_eq!(
            finder
                .names
                .keys()
                .map(|name| name.as_str())
                .collect::<Vec<_>>(),
            vec!["tuple_attr", "list_attr", "starred_attr", "repeated"]
        );
        let repeated_start = source
            .find("self.repeated")
            .expect("test source should contain a repeated attribute")
            + "self.".len();
        assert_eq!(
            finder.names.get(&Name::new_static("repeated")),
            Some(&SelfAttrWrite {
                range: TextRange::at(
                    TextSize::new(repeated_start as u32),
                    TextSize::new("repeated".len() as u32),
                ),
                has_value: true,
                defined_in_method_body: true,
                has_value_in_method_body: true,
            })
        );
    }
}
