/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Recognition and forward evaluation of marked type lookups.

use std::mem;

use pyrefly_config::error_kind::ErrorKind;
use pyrefly_python::dunder;
use pyrefly_types::callable::Param;
use pyrefly_types::callable::Params;
use pyrefly_types::callable::Required;
use pyrefly_types::class::Class;
use pyrefly_types::function::Function;
use pyrefly_types::known_class::KnownClass;
use pyrefly_types::quantified::Quantified;
use pyrefly_types::simplify::intersect;
use pyrefly_types::simplify::simplify_tuples_and_distribute_unpacking;
use pyrefly_types::simplify::unions;
use pyrefly_types::tuple::Tuple;
use pyrefly_types::type_lookup::TypeLookupApplication;
use pyrefly_types::type_lookup::TypeLookupArgs;
use pyrefly_types::types::OverloadType;
use pyrefly_types::types::Type;
use pyrefly_util::visit::VisitMut;
use ruff_python_ast::Expr;
use ruff_python_ast::ExprSubscript;
use ruff_text_size::Ranged;
use ruff_text_size::TextRange;
use thiserror::Error as ThisError;

use crate::alt::answers::LookupAnswer;
use crate::alt::answers_solver::AnswersSolver;
use crate::alt::callable::CallArg;
use crate::alt::solve::TypeFormContext;
use crate::error::collector::ErrorCollector;
use crate::error::error::Error;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct TypeLookupError {
    application: Type,
    cause: TypeLookupFailure,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum TypeLookupFailure {
    Call(Vec<Error>),
    LegacyTypeParameter,
    // Recovery from an unfinished declaration query can lack the validated TypeForm wrapper.
    InvalidResult,
}

#[derive(Debug, ThisError)]
enum InvalidTypeLookup {
    #[error("the lookup class must not be generic")]
    GenericClass,
    #[error("the lookup class cannot have a base other than `object` or a custom metaclass")]
    ClassHierarchy,
    #[error("the lookup class must define `__class_getitem__`")]
    MissingMethod,
    #[error("the lookup class cannot define members other than `__class_getitem__`")]
    ExtraMembers,
    #[error("`__class_getitem__` must be a class method")]
    NotClassMethod,
    #[error("`__class_getitem__` must have a function or overload signature")]
    NotFunction,
    #[error("lookup signatures must not be generic")]
    GenericArm,
    #[error("lookup signatures must be synchronous")]
    AsyncArm,
    #[error("a lookup signature must accept one required positional argument after `cls`")]
    Parameters,
    #[error("the lookup argument must be `TypeForm[...]` or a pair of type forms")]
    InputType,
    #[error("a lookup signature must declare a `TypeForm[...]` return type")]
    ReturnType,
    #[error("lookup signatures cannot refer to `Self` or contain lookup applications")]
    DependentArm,
    #[error("all lookup signatures must use the same argument shape")]
    MixedArity,
}

fn annotation_root(mut context: TypeFormContext<'_>) -> TypeFormContext<'_> {
    while let TypeFormContext::TypeArgument(parent)
    | TypeFormContext::ShapeTypeArgument(parent)
    | TypeFormContext::TypeArgumentForType(parent)
    | TypeFormContext::TypeArgumentCallableReturn(parent)
    | TypeFormContext::TupleElement(parent)
    | TypeFormContext::TupleOrCallableParam(parent)
    | TypeFormContext::UnionMember(parent) = context
    {
        context = *parent;
    }
    context
}

fn lookup_arm_arity(arm: &Function) -> Result<usize, InvalidTypeLookup> {
    if arm.metadata.flags.is_async {
        return Err(InvalidTypeLookup::AsyncArm);
    }
    let Params::List(params) = &arm.signature.params else {
        return Err(InvalidTypeLookup::Parameters);
    };
    let [
        Param::PosOnly(_, _, Required::Required) | Param::Pos(_, _, Required::Required),
        Param::PosOnly(_, arg, Required::Required) | Param::Pos(_, arg, Required::Required),
    ] = params.items()
    else {
        return Err(InvalidTypeLookup::Parameters);
    };
    let arity = match arg {
        Type::TypeForm(_) => 1,
        Type::Tuple(Tuple::Concrete(items))
            if matches!(items.as_slice(), [Type::TypeForm(_), Type::TypeForm(_)]) =>
        {
            2
        }
        _ => return Err(InvalidTypeLookup::InputType),
    };
    if arm.metadata.flags.is_return_inferred || !matches!(arm.signature.ret, Type::TypeForm(_)) {
        return Err(InvalidTypeLookup::ReturnType);
    }
    if [arg, &arm.signature.ret]
        .into_iter()
        .any(|ty| ty.any(|ty| matches!(ty, Type::TypeLookupApplication(_) | Type::SelfType(_))))
    {
        return Err(InvalidTypeLookup::DependentArm);
    }
    Ok(arity)
}

impl<'ctx, 'answer, Ans: LookupAnswer> AnswersSolver<'ctx, 'answer, Ans> {
    pub(crate) fn has_type_lookup_marker(&self, class: &Class) -> bool {
        // Builtin subscriptions cannot be user-defined lookups. Don't demand
        // their class definitions solely to look for a decorator.
        class.module_name().as_str() != "builtins"
            && class.has_decorators(self)
            && self.get_metadata_for_class(class).has_type_lookup_marker()
    }

    fn type_lookup_arity(&self, class: &Class) -> Result<usize, InvalidTypeLookup> {
        if self
            .get_class_tparams(class)
            .is_some_and(|params| !params.is_empty())
        {
            return Err(InvalidTypeLookup::GenericClass);
        }
        let metadata = self.get_metadata_for_class(class);
        if metadata.has_base_any()
            || metadata.has_generic_base_class()
            || metadata
                .base_class_objects()
                .iter()
                .any(|base| !base.is(KnownClass::Object))
            || metadata.custom_metaclass().is_some()
        {
            return Err(InvalidTypeLookup::ClassHierarchy);
        }
        let fields = self
            .get_class_fields(class)
            .ok_or(InvalidTypeLookup::MissingMethod)?;
        if fields.names().any(|name| name != &dunder::CLASS_GETITEM) {
            return Err(InvalidTypeLookup::ExtraMembers);
        }
        if !fields.is_field_def(&dunder::CLASS_GETITEM) {
            return Err(InvalidTypeLookup::MissingMethod);
        }
        let field = self
            .get_non_synthesized_field_from_current_class_only(class, &dunder::CLASS_GETITEM)
            .ok_or(InvalidTypeLookup::MissingMethod)?;
        if !field.is_classmethod() || field.is_staticmethod() {
            return Err(InvalidTypeLookup::NotClassMethod);
        }
        match field.ty() {
            Type::Function(arm) => lookup_arm_arity(&arm),
            Type::Overload(overload) => {
                let arity = |sig: &OverloadType| match sig {
                    OverloadType::Function(arm) => lookup_arm_arity(arm),
                    OverloadType::Forall(_) => Err(InvalidTypeLookup::GenericArm),
                };
                let first = arity(overload.signatures.first())?;
                for arm in overload.signatures.iter().skip(1) {
                    if arity(arm)? != first {
                        return Err(InvalidTypeLookup::MixedArity);
                    }
                }
                Ok(first)
            }
            Type::Forall(_) => Err(InvalidTypeLookup::GenericArm),
            _ => Err(InvalidTypeLookup::NotFunction),
        }
    }

    pub(crate) fn validate_type_lookup_class(
        &self,
        class: &Class,
        range: TextRange,
        errors: &ErrorCollector,
    ) {
        if self.has_type_lookup_marker(class)
            && let Err(reason) = self.type_lookup_arity(class)
        {
            self.error(
                errors,
                range,
                ErrorKind::BadClassDefinition,
                format!("Invalid type lookup `{}`: {reason}", class.name(self)),
            );
        }
    }

    pub(crate) fn try_type_lookup_subscript(
        &self,
        class: Class,
        subscript: &ExprSubscript,
        context: TypeFormContext<'_>,
        errors: &ErrorCollector,
    ) -> Option<Type> {
        if !self.has_type_lookup_marker(&class) {
            return None;
        }
        let range = subscript.range();
        let root = annotation_root(context);
        if !matches!(
            root,
            TypeFormContext::ReturnAnnotation | TypeFormContext::InitReceiverAnnotation
        ) {
            let message = if root == TypeFormContext::TypeLookupDefinition {
                "Lookup signatures cannot contain lookup applications"
            } else {
                "Type lookups are only allowed in return annotations or the receiver of `__init__`"
            };
            return Some(self.error(
                errors,
                range,
                ErrorKind::InvalidAnnotation,
                message.to_owned(),
            ));
        }
        let arity = match self.type_lookup_arity(&class) {
            Ok(arity) => arity,
            Err(reason) => {
                return Some(self.error(
                    errors,
                    range,
                    ErrorKind::InvalidAnnotation,
                    format!("Invalid type lookup `{}`: {reason}", class.name(self)),
                ));
            }
        };
        let arg_context = TypeFormContext::TypeArgument(&context);
        let operand_errors = self.error_collector();
        let parse = |expr: &Expr| self.expr_untype(expr, arg_context, &operand_errors);
        let args = match (arity, subscript.slice.as_ref()) {
            (1, expr) if !matches!(expr, Expr::Tuple(_) | Expr::Starred(_)) => {
                Some(TypeLookupArgs::Unary(parse(expr)))
            }
            (2, Expr::Tuple(tuple)) if !tuple.parenthesized => match tuple.elts.as_slice() {
                [left, right]
                    if !matches!(left, Expr::Starred(_)) && !matches!(right, Expr::Starred(_)) =>
                {
                    Some(TypeLookupArgs::Binary(parse(left), parse(right)))
                }
                _ => None,
            },
            _ => None,
        };
        let Some(args) = args else {
            return Some(self.error(
                errors,
                range,
                ErrorKind::InvalidAnnotation,
                format!(
                    "Type lookup `{}` requires {arity} unstarred type argument(s)",
                    class.name(self)
                ),
            ));
        };
        let operand_failed = operand_errors.has_hard();
        errors.extend(operand_errors);
        if operand_failed {
            return Some(self.heap.mk_any_error());
        }
        if args.iter().any(|arg| {
            arg.is_kind_param_spec()
                || arg.is_kind_type_var_tuple()
                || matches!(arg, Type::Unpack(..))
        }) {
            return Some(self.error(
                errors,
                range,
                ErrorKind::InvalidAnnotation,
                "Type lookup arguments must be ordinary types, not parameter packs".to_owned(),
            ));
        }
        let mut ty = Type::TypeLookupApplication(Box::new(TypeLookupApplication { class, args }));
        // Annotation queries can still contain recursive placeholders; do not approximate them.
        for error in self.normalize_lookup_applications(&mut ty, range, false) {
            self.report_type_lookup_error(&error, range, errors);
        }
        Some(self.heap.mk_type_of(ty))
    }

    /// Approximate unsolved operands in the return type only, without pinning
    /// first-use inference in the caller. This can lose correlation with a sibling.
    pub(crate) fn prepare_type_lookups(&self, ty: &mut Type) {
        fn visit<Ans: LookupAnswer>(
            solver: &AnswersSolver<'_, '_, Ans>,
            ty: &mut Type,
            in_scope: &mut Vec<Quantified>,
            in_operand: bool,
        ) -> bool {
            let mut changed = false;
            if in_operand {
                match ty {
                    Type::Var(_) => {
                        *ty = Type::any_implicit();
                        return true;
                    }
                    Type::Quantified(q) => {
                        if !q.take_finalization_marker() {
                            return false;
                        }
                        if in_scope.contains(q.as_ref()) {
                            return true;
                        }
                        *ty = q.as_gradual_type(solver);
                        changed = true;
                    }
                    _ => {}
                }
            }
            let in_operand = in_operand || matches!(ty, Type::TypeLookupApplication(_));
            ty.recurse_with_type_parameter_scopes_mut(in_scope, &mut |child, scope| {
                changed |= visit(solver, child, scope, in_operand);
            });
            if changed {
                solver.canonicalize_lookup_container(ty);
            }
            changed
        }
        visit(self, ty, &mut Vec::new(), false);
    }

    fn canonicalize_lookup_container(&self, ty: &mut Type) {
        match ty {
            Type::Union(union) => {
                let mut merged = unions(mem::take(&mut union.members), self, self.heap);
                if let Type::Union(merged) = &mut merged {
                    merged.display_name.0 = union.display_name.0.take();
                }
                *ty = merged;
            }
            Type::Intersect(parts) => {
                *ty = intersect(mem::take(&mut parts.0), parts.1.clone(), self, self.heap);
            }
            Type::Tuple(tuple) => {
                *ty = simplify_tuples_and_distribute_unpacking(mem::take(tuple), self.heap, self);
            }
            _ => {}
        }
    }

    /// Reduce ready lookups inside out after removing the overload row's temporary answers.
    pub(crate) fn normalize_type_lookups(
        &self,
        ty: &mut Type,
        range: TextRange,
    ) -> Vec<TypeLookupError> {
        self.normalize_lookup_applications(ty, range, true)
    }

    fn normalize_lookup_applications(
        &self,
        ty: &mut Type,
        range: TextRange,
        reject_unbound_legacy: bool,
    ) -> Vec<TypeLookupError> {
        #[derive(Default)]
        struct Rewritten {
            changed: bool,
            failed: bool,
        }
        fn visit<Ans: LookupAnswer>(
            solver: &AnswersSolver<'_, '_, Ans>,
            ty: &mut Type,
            range: TextRange,
            reject_unbound_legacy: bool,
            errors: &mut Vec<TypeLookupError>,
        ) -> Rewritten {
            let mut state = Rewritten::default();
            ty.recurse_mut(&mut |child: &mut Type| {
                let child = visit(solver, child, range, reject_unbound_legacy, errors);
                state.changed |= child.changed;
                state.failed |= child.failed;
            });
            let Type::TypeLookupApplication(lookup) = ty else {
                if state.changed {
                    solver.canonicalize_lookup_container(ty);
                }
                return state;
            };
            if !state.failed {
                match solver.evaluate_ready_lookup(lookup, range, reject_unbound_legacy) {
                    Ok(Some(result)) => {
                        *ty = result;
                        return Rewritten {
                            changed: true,
                            failed: false,
                        };
                    }
                    Ok(None) => return state,
                    Err(cause) => errors.push(TypeLookupError {
                        application: ty.clone(),
                        cause,
                    }),
                }
            }
            // The failed child or current application already produced the diagnostic.
            *ty = Type::any_error();
            Rewritten {
                changed: true,
                failed: true,
            }
        }
        let mut errors = Vec::new();
        visit(self, ty, range, reject_unbound_legacy, &mut errors);
        errors
    }

    fn evaluate_ready_lookup(
        &self,
        lookup: &TypeLookupApplication,
        range: TextRange,
        reject_unbound_legacy: bool,
    ) -> Result<Option<Type>, TypeLookupFailure> {
        let mut ready = true;
        for arg in lookup.args.iter() {
            if arg.any(|ty| {
                matches!(
                    ty,
                    Type::TypeVar(_) | Type::ParamSpec(_) | Type::TypeVarTuple(_)
                )
            }) {
                // Callable annotations may bind these after parsing finishes.
                if reject_unbound_legacy {
                    return Err(TypeLookupFailure::LegacyTypeParameter);
                }
                ready = false;
            }
            arg.for_each_free_quantified(&mut |_| ready = false);
            ready &= !arg.any(|ty| {
                matches!(
                    ty,
                    Type::Var(_) | Type::SelfType(_) | Type::TypeLookupApplication(_)
                )
            });
        }
        if !ready {
            return Ok(None);
        }
        let form = |ty: &Type| self.heap.mk_typeform(ty.clone());
        let argument = match &lookup.args {
            TypeLookupArgs::Unary(arg) => form(arg),
            TypeLookupArgs::Binary(left, right) => {
                self.heap.mk_concrete_tuple(vec![form(left), form(right)])
            }
        };
        let errors = self.error_collector();
        // This synthetic call must not replace the user's call or subscription trace.
        let (result, _) = self.trace_state().defer_traces(|| {
            self.call_method_or_error(
                &Type::ClassDef(lookup.class),
                &dunder::CLASS_GETITEM,
                range,
                &[CallArg::ty(&argument, range)],
                &[],
                &errors,
                None,
            )
        });
        if errors.has_hard() {
            return Err(TypeLookupFailure::Call(
                errors.finish().iter().cloned().collect(),
            ));
        }
        fn unwrap_result(result: Type, union: &impl Fn(Vec<Type>) -> Type) -> Option<Type> {
            match result {
                Type::TypeForm(inner) => Some(*inner),
                result @ Type::Any(_) => Some(result),
                Type::Union(result) => result
                    .members
                    .into_iter()
                    .map(|ty| unwrap_result(ty, union))
                    .collect::<Option<Vec<_>>>()
                    .map(union),
                _ => None,
            }
        }
        unwrap_result(result, &|members| self.unions(members))
            .map(Some)
            .ok_or(TypeLookupFailure::InvalidResult)
    }

    pub(crate) fn report_type_lookup_error(
        &self,
        error: &TypeLookupError,
        range: TextRange,
        errors: &ErrorCollector,
    ) {
        let application = self.display(error.application.clone());
        match &error.cause {
            TypeLookupFailure::Call(details) => {
                let mut builder = errors.error_builder(
                    range,
                    ErrorKind::NoMatchingOverload,
                    format!("Cannot evaluate type lookup `{application}`"),
                );
                for detail in details {
                    builder = builder.with_detail(detail.msg_header().to_owned());
                    if let Some(message) = detail.msg_details() {
                        builder = builder.with_detail(message.trim_start().to_owned());
                    }
                }
                builder.emit();
            }
            TypeLookupFailure::LegacyTypeParameter => {
                errors
                    .error_builder(
                        range,
                        ErrorKind::InvalidAnnotation,
                        format!(
                            "Type lookup `{application}` contains an unbound legacy type parameter"
                        ),
                    )
                    .emit();
            }
            TypeLookupFailure::InvalidResult => {
                errors
                    .error_builder(
                        range,
                        ErrorKind::InvalidAnnotation,
                        format!("Type lookup `{application}` did not resolve to `TypeForm[...]`"),
                    )
                    .emit();
            }
        }
    }
}
