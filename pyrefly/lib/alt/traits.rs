/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::sync::Arc;

use pyrefly_graph::index::Idx;
use pyrefly_types::annotation::Annotation;
use pyrefly_types::heap::TypeHeap;
use pyrefly_types::sentinel::SentinelName;
use pyrefly_types::type_alias::TypeAlias;
use pyrefly_types::type_info::JoinStyle;
use pyrefly_types::type_info::TypeInfo;
use pyrefly_types::type_var::PreInferenceVariance;
use pyrefly_types::type_var::Restriction;
use pyrefly_types::types::TParams;
use pyrefly_types::types::Type;
use pyrefly_types::types::Var;
use pyrefly_util::visit::Visit;
use pyrefly_util::visit::VisitMut;
use ruff_python_ast::name::Name;
use ruff_text_size::TextRange;

use crate::alt::answers::LookupAnswer;
use crate::alt::answers_solver::AnswersSolver;
use crate::alt::class::class_field::ClassField;
use crate::alt::class::variance_inference::VarianceMap;
use crate::alt::types::abstract_class::AbstractClassMembers;
use crate::alt::types::class_bases::ClassBases;
use crate::alt::types::class_metadata::ClassDeprecation;
use crate::alt::types::class_metadata::ClassDisjointBase;
use crate::alt::types::class_metadata::ClassMetadata;
use crate::alt::types::class_metadata::ClassMro;
use crate::alt::types::class_metadata::ClassSynthesizedFields;
use crate::alt::types::class_metadata::DjangoReverseRelationIndex;
use crate::alt::types::decorated_function::Decorator;
use crate::alt::types::decorated_function::UndecoratedFunction;
use crate::alt::types::legacy_lookup::LegacyTypeParams;
use crate::alt::types::yields::YieldFromResult;
use crate::alt::types::yields::YieldResult;
use crate::binding::binding::AnnAssignHasValue;
use crate::binding::binding::AnnotationTarget;
use crate::binding::binding::AnnotationWithTarget;
use crate::binding::binding::Binding;
use crate::binding::binding::BindingAbstractClassCheck;
use crate::binding::binding::BindingAnnotation;
use crate::binding::binding::BindingClass;
use crate::binding::binding::BindingClassBaseType;
use crate::binding::binding::BindingClassChecks;
use crate::binding::binding::BindingClassDeprecation;
use crate::binding::binding::BindingClassDisjointBase;
use crate::binding::binding::BindingClassField;
use crate::binding::binding::BindingClassMetadata;
use crate::binding::binding::BindingClassMro;
use crate::binding::binding::BindingClassSynthesizedFields;
use crate::binding::binding::BindingDecoratedFunction;
use crate::binding::binding::BindingDecorator;
use crate::binding::binding::BindingDjangoRelations;
use crate::binding::binding::BindingExpect;
use crate::binding::binding::BindingExport;
use crate::binding::binding::BindingLegacyTypeParams;
use crate::binding::binding::BindingSentinelName;
use crate::binding::binding::BindingTParamDefault;
use crate::binding::binding::BindingTParamRestriction;
use crate::binding::binding::BindingTParamVariance;
use crate::binding::binding::BindingTParams;
use crate::binding::binding::BindingTypeAlias;
use crate::binding::binding::BindingUndecoratedFunction;
use crate::binding::binding::BindingVariance;
use crate::binding::binding::BindingYield;
use crate::binding::binding::BindingYieldFrom;
use crate::binding::binding::EmptyAnswer;
use crate::binding::binding::Key;
use crate::binding::binding::KeyAbstractClassCheck;
use crate::binding::binding::KeyAnnotation;
use crate::binding::binding::KeyClass;
use crate::binding::binding::KeyClassBaseType;
use crate::binding::binding::KeyClassChecks;
use crate::binding::binding::KeyClassDeprecation;
use crate::binding::binding::KeyClassDisjointBase;
use crate::binding::binding::KeyClassField;
use crate::binding::binding::KeyClassMetadata;
use crate::binding::binding::KeyClassMro;
use crate::binding::binding::KeyClassSynthesizedFields;
use crate::binding::binding::KeyDecoratedFunction;
use crate::binding::binding::KeyDecorator;
use crate::binding::binding::KeyDjangoRelations;
use crate::binding::binding::KeyExpect;
use crate::binding::binding::KeyExport;
use crate::binding::binding::KeyLegacyTypeParams;
use crate::binding::binding::KeySentinelName;
use crate::binding::binding::KeyTParamDefault;
use crate::binding::binding::KeyTParamRestriction;
use crate::binding::binding::KeyTParamVariance;
use crate::binding::binding::KeyTParams;
use crate::binding::binding::KeyTypeAlias;
use crate::binding::binding::KeyUndecoratedFunction;
use crate::binding::binding::KeyVariance;
use crate::binding::binding::KeyYield;
use crate::binding::binding::KeyYieldFrom;
use crate::binding::binding::Keyed;
use crate::binding::binding::NoneIfRecursive;
use crate::error::collector::ErrorCollector;

pub(crate) enum SolveResult<K: Keyed> {
    Answer(K::Answer),
    /// The same answer as another binding, whose result slot already holds it.
    /// Constructing this variant requires having observed that publication, so
    /// the answer can be shared instead of copied.
    Alias(Idx<K>),
}

impl<K: Keyed> SolveResult<K> {
    pub(crate) fn into_answer(self, resolve_alias: impl FnOnce(Idx<K>) -> K::Answer) -> K::Answer {
        match self {
            Self::Answer(answer) => answer,
            Self::Alias(target) => resolve_alias(target),
        }
    }
}

pub(crate) trait Solve<Ans: LookupAnswer>: Keyed {
    /// Solve the binding.
    /// Note that the key (`Self`) is not provided, as the result of a binding should
    /// not depend on the key it was bound to.
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &Self::Value,
        range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self>;

    /// We have reached a recursive solve of this binding.
    /// Create a sentinel value to store information about it.
    fn create_recursive(_answers: &AnswersSolver<Ans>, _binding: &Self::Value) -> Var {
        Var::ZERO
    }

    /// We hit a recursive case, so promote the recursive value into an answer that needs to be
    /// sufficient for now.
    fn promote_recursive(heap: &TypeHeap, x: Var) -> Self::Answer;

    /// The answer that a cold iteration of a cycle gives back for this binding while it is being
    /// solved, when part of its answer is known without the cycle; otherwise the cycle gives back
    /// a recursive placeholder.
    fn cold_placeholder(
        _answers: &AnswersSolver<Ans>,
        _binding: &Self::Value,
    ) -> Option<Self::Answer> {
        None
    }

    /// We solved a binding, but during its execution we gave some people back a recursive value.
    /// Record that recursive value along with the answer.
    fn record_recursive(
        _answers: &AnswersSolver<Ans>,
        answer: Self::Answer,
        _recursive: Var,
    ) -> Self::Answer {
        answer
    }

    /// Check for a shortcut answer that bypasses CalcStack push and caching.
    /// Called in `get_idx` before pushing to the CalcStack. If this returns `Some`,
    /// the answer is returned directly without pushing, solving, or caching.
    ///
    /// Used by `Key` to intercept `ForwardToFirstUse` bindings during inline
    /// first-use pinning: returns the stored partial answer so that the raw
    /// (unpinned) type is visible to the first-use expression without being
    /// written to the shared answer cache.
    fn check_shortcut(
        _answers: &AnswersSolver<Ans>,
        _idx: Idx<Self>,
        _binding: &Self::Value,
    ) -> Option<Self::Answer> {
        None
    }

    /// Called after the current solve has computed the answer for `idx`, before recording it.
    fn before_record(_answers: &AnswersSolver<Ans>, _idx: Idx<Self>) {}

    /// Visit the types in `answer` whose type variables need sanitizing: all of them, unless the
    /// answer shares some with answers that were sanitized already.
    fn visit_unsanitized<'a>(answer: &'a Self::Answer, f: &mut dyn FnMut(&'a Type)) {
        answer.visit(f);
    }

    /// Record that the types of `answer` have been processed, before recording it.
    fn seal(_answer: &mut Self::Answer) {}

    /// Deep-force the types of `answer` with `force`, which replaces every `Var`, and record that
    /// they have been processed, before recording it.
    fn force_and_seal(answer: &mut Self::Answer, force: &mut dyn FnMut(&mut Type)) {
        answer.visit_mut(force);
        Self::seal(answer);
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for Key {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &Binding,
        range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        answers.solve_binding_result(binding, range, errors)
    }

    fn create_recursive(answers: &AnswersSolver<Ans>, binding: &Self::Value) -> Var {
        if matches!(binding, Binding::Function { .. }) {
            // Function-definition SCCs grow from `Never`, so they do not need a recursive
            // variable. A variable nested in the callable's return type cannot be simplified
            // by `record_recursive` and would remain `Unknown` in the inferred return.
            Var::ZERO
        } else {
            answers.create_recursive(binding)
        }
    }

    fn cold_placeholder(answers: &AnswersSolver<Ans>, binding: &Binding) -> Option<TypeInfo> {
        answers.cold_placeholder_of_store(binding)
    }

    fn promote_recursive(heap: &TypeHeap, x: Var) -> Self::Answer {
        TypeInfo::of_ty(if x == Var::ZERO {
            heap.mk_never()
        } else {
            Type::Var(x)
        })
    }

    fn record_recursive(
        answers: &AnswersSolver<Ans>,
        answer: TypeInfo,
        recursive: Var,
    ) -> TypeInfo {
        if recursive == Var::ZERO {
            // The `Never` function-definition seed does not occur in the computed answer.
            return answer;
        }
        answer.map_ty(|ty| answers.record_recursive(ty, recursive))
    }

    fn check_shortcut(
        answers: &AnswersSolver<Ans>,
        idx: Idx<Self>,
        binding: &Binding,
    ) -> Option<TypeInfo> {
        match binding {
            Binding::ForwardToFirstUse(fwd) => {
                let def_idx = answers.def_idx_for_forward_to_first_use(*fwd)?;
                answers
                    .check_partial_answer(def_idx)
                    .map(|answer| answer.as_ref().clone())
            }
            Binding::LambdaParameter(id, owner) => {
                let ty = answers.resolve_lambda_param_type(*id, *owner);
                Some(TypeInfo::of_ty(ty))
            }
            Binding::StaticLambdaParameter(_) => {
                Some(TypeInfo::of_ty(answers.heap.mk_any_implicit()))
            }
            Binding::TypeLevelLambdaParameter(parameter) => {
                let ty = answers.resolve_map_int_tuples_mapper_parameter(parameter);
                Some(TypeInfo::of_ty(ty))
            }
            // A promoted read is solved as one, even of a narrowed lambda parameter.
            Binding::PromoteForward(_) => None,
            Binding::Narrow(..) | Binding::Phi(JoinStyle::NarrowOf(_), ..) => {
                answers.lambda_binding_answer(idx, binding)
            }
            binding if binding.forward_target().is_some() => {
                answers.lambda_binding_answer(idx, binding)
            }
            _ => None,
        }
    }

    fn before_record(answers: &AnswersSolver<Ans>, idx: Idx<Self>) {
        answers.publish_owned_lambda_param_types(idx);
    }

    fn visit_unsanitized<'a>(answer: &'a TypeInfo, f: &mut dyn FnMut(&'a Type)) {
        answer.visit_fresh(f);
    }

    fn seal(answer: &mut TypeInfo) {
        answer.seal();
    }

    fn force_and_seal(answer: &mut TypeInfo, force: &mut dyn FnMut(&mut Type)) {
        answer.force_and_seal(force);
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyExpect {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingExpect,
        range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_expectation(binding, range, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        EmptyAnswer
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyTypeAlias {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingTypeAlias,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_type_alias(binding, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        TypeAlias::unknown(Name::new("recursive"))
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyClassChecks {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingClassChecks,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_class_checks(binding, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        EmptyAnswer
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyExport {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingExport,
        range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        let inner = match binding {
            BindingExport::Forward(idx) => Binding::Forward(*idx),
            BindingExport::PromoteForward(idx) => Binding::PromoteForward(*idx),
            BindingExport::AnnotatedForward(ann, idx) => {
                Binding::AnnotatedType(*ann, Box::new(Binding::Forward(*idx)))
            }
            BindingExport::SpecialForm(special, _) => {
                return SolveResult::Answer(special.to_type(answers.heap));
            }
        };
        SolveResult::Answer(answers.solve_binding(&inner, range, errors).into_ty())
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        // KeyExport delegates to the underlying Key via solve_binding, so the
        // Key handles its own recursion-breaking with a Var in the correct
        // module's solver. KeyExport does not need its own placeholder Var;
        // returning Unknown here avoids leaking a Var across module boundaries
        // in iterative-fixpoint SCC solving (where cross-module back-edges on
        // KeyExport would otherwise return a Type::Var from a foreign solver).
        Type::any_implicit()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyDecorator {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingDecorator,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_decorator(binding, errors))
    }

    fn promote_recursive(heap: &TypeHeap, _: Var) -> Self::Answer {
        Decorator {
            ty: heap.mk_any_implicit(),
            deprecation: None,
        }
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyDecoratedFunction {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingDecoratedFunction,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_decorated_function(binding, errors))
    }

    fn promote_recursive(heap: &TypeHeap, _: Var) -> Self::Answer {
        // TODO(samgoldman) I'm not sure this really makes sense. These bindings should never
        // be recursive, but this definition is required.
        heap.mk_any_implicit()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyUndecoratedFunction {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingUndecoratedFunction,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_undecorated_function(binding, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        // This shouldn't happen
        UndecoratedFunction::recursive()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyClass {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingClass,
        _range: TextRange,
        _errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_class(binding))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        NoneIfRecursive(None)
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyTParams {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingTParams,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(Arc::new(answers.solve_tparams(binding, errors)))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        Arc::new(TParams::default())
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyClassBaseType {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingClassBaseType,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_class_base_type(binding, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        ClassBases::default()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyClassField {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingClassField,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_class_field(binding, errors))
    }

    fn promote_recursive(heap: &TypeHeap, _: Var) -> Self::Answer {
        // TODO(stroxler) Revisit the recursive handling, which needs changes in the plumbing
        // to work correctly; what we have here is a fallback to permissive gradual typing.
        ClassField::recursive(heap)
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyClassSynthesizedFields {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingClassSynthesizedFields,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_class_synthesized_fields(errors, binding))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        ClassSynthesizedFields::default()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyDjangoRelations {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingDjangoRelations,
        range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_django_reverse_relations(binding, range, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        DjangoReverseRelationIndex::default()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyVariance {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingVariance,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_variance_binding(binding, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        VarianceMap::default()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyAnnotation {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingAnnotation,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_annotation(binding, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        AnnotationWithTarget {
            target: AnnotationTarget::Assign(Name::default(), AnnAssignHasValue::Yes),
            annotation: Annotation::default(),
        }
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyClassDeprecation {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingClassDeprecation,
        _range: TextRange,
        _errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        let metadata = answers.bindings().get(binding.class_metadata_idx);
        let deprecation = metadata
            .decorators
            .iter()
            .find_map(|idx| answers.get_idx(*idx).deprecation.clone());
        SolveResult::Answer(ClassDeprecation(deprecation))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        ClassDeprecation(None)
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyClassMetadata {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingClassMetadata,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_class_metadata(binding, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        ClassMetadata::recursive().clone()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyClassMro {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingClassMro,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_class_mro(binding, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        ClassMro::recursive().clone()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyClassDisjointBase {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingClassDisjointBase,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_class_disjoint_base(binding, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        ClassDisjointBase::recursive().clone()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyAbstractClassCheck {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingAbstractClassCheck,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        let answer = if let Some(cls) = &answers.get_idx(binding.class_idx).0 {
            answers.solve_abstract_members(cls, errors)
        } else {
            AbstractClassMembers::recursive().clone()
        };
        SolveResult::Answer(answer)
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        AbstractClassMembers::recursive().clone()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyTParamRestriction {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingTParamRestriction,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_tparam_restriction(binding, errors))
    }

    /// A bound that refers back to the parameter it constrains has no answer that is both
    /// well-founded and informative. Treating it as unrestricted is user-visible, but it is
    /// the only choice that keeps the rest of the parameter usable.
    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        Restriction::Unrestricted
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyTParamDefault {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingTParamDefault,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_tparam_default(binding, errors))
    }

    fn promote_recursive(heap: &TypeHeap, _: Var) -> Self::Answer {
        heap.mk_any_implicit()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyTParamVariance {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingTParamVariance,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.legacy_type_var_variance(&binding.call, binding.kind, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        PreInferenceVariance::Invariant
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeySentinelName {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingSentinelName,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_sentinel_name(binding, errors))
    }

    /// Only a `Sentinel` call that names the sentinel by an expression that reads the sentinel
    /// itself can depend on its own name; the variable's name is the best guess.
    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        SentinelName(Name::new_static("<recursive>"))
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyLegacyTypeParams {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingLegacyTypeParams,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_legacy_type_params(binding, errors))
    }

    fn promote_recursive(_heap: &TypeHeap, _: Var) -> Self::Answer {
        LegacyTypeParams::default()
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyYield {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingYield,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_yield(binding, errors))
    }

    fn promote_recursive(heap: &TypeHeap, _: Var) -> Self::Answer {
        // In practice, we should never have recursive bindings with yield.
        YieldResult::recursive(heap)
    }
}

impl<Ans: LookupAnswer> Solve<Ans> for KeyYieldFrom {
    fn solve(
        answers: &AnswersSolver<Ans>,
        binding: &BindingYieldFrom,
        _range: TextRange,
        errors: &ErrorCollector,
    ) -> SolveResult<Self> {
        SolveResult::Answer(answers.solve_yield_from(binding, errors))
    }

    fn promote_recursive(heap: &TypeHeap, _: Var) -> Self::Answer {
        // In practice, we should never have recursive bindings with yield from.
        YieldFromResult::recursive(heap)
    }
}
