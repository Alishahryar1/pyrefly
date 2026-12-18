/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::mem;

use pyrefly_graph::index::Idx;
use pyrefly_python::ast::Ast;
use pyrefly_python::nesting_context::NestingContext;
use pyrefly_python::short_identifier::ShortIdentifier;
use pyrefly_types::facet::UnresolvedFacetChain;
use pyrefly_types::facet::UnresolvedFacetKind;
use ruff_python_ast::AtomicNodeIndex;
use ruff_python_ast::Expr;
use ruff_python_ast::ExprNumberLiteral;
use ruff_python_ast::ExprStringLiteral;
use ruff_python_ast::Int;
use ruff_python_ast::MappingPatternItem;
use ruff_python_ast::MatchCase;
use ruff_python_ast::Number;
use ruff_python_ast::Pattern;
use ruff_python_ast::PatternKeyword;
use ruff_python_ast::PatternOrKeyword;
use ruff_python_ast::StmtMatch;
use ruff_python_ast::name::Name;
use ruff_text_size::Ranged;
use ruff_text_size::TextRange;
use vec1::Vec1;

use crate::binding::binding::Binding;
use crate::binding::binding::BindingExpect;
use crate::binding::binding::ExhaustiveBinding;
use crate::binding::binding::ExhaustivenessKind;
use crate::binding::binding::Key;
use crate::binding::binding::KeyExpect;
use crate::binding::binding::MatchCaseNegations;
use crate::binding::binding::NarrowUseLocation;
use crate::binding::binding::SizeExpectation;
use crate::binding::binding::UnpackedPosition;
use crate::binding::binding::UnpackedValue;
use crate::binding::bindings::BindingsBuilder;
use crate::binding::expr::Usage;
use crate::binding::narrow::AtomicNarrowOp;
use crate::binding::narrow::FacetOrigin;
use crate::binding::narrow::FacetSubject;
use crate::binding::narrow::NarrowOp;
use crate::binding::narrow::NarrowOps;
use crate::binding::narrow::NarrowSource;
use crate::binding::narrow::NarrowingSubject;
use crate::binding::narrow::expr_to_subjects;
use crate::binding::raises::Op;
use crate::binding::raises::pattern_may_raise;
use crate::binding::scope::FlowIdx;
use crate::binding::scope::FlowStyle;
use crate::binding::scope::TestPath;
use crate::export::special::SpecialExport;

/// Whether `pattern` captures a part of the subject in `name`: anywhere but as the capture, or the
/// `as` name, of the whole pattern or of one of its alternatives, which hold the whole subject.
fn captures_part_as(pattern: &Pattern, name: &Name) -> bool {
    match pattern {
        Pattern::MatchAs(x) => x
            .pattern
            .as_deref()
            .is_some_and(|pattern| captures_part_as(pattern, name)),
        Pattern::MatchOr(x) => x
            .patterns
            .iter()
            .any(|pattern| captures_part_as(pattern, name)),
        _ => {
            let mut captures = false;
            Ast::pattern_lvalue(pattern, &mut |identifier| {
                captures |= identifier.id == *name
            });
            captures
        }
    }
}

/// Whether `pattern` is a capture, or has an `as` name, of the whole subject in `name`, in each of
/// its alternatives.
fn aliases_whole_subject_as(pattern: &Pattern, name: &Name) -> bool {
    match pattern {
        Pattern::MatchAs(x) => x.name.as_ref().is_some_and(|alias| alias.id == *name),
        Pattern::MatchOr(x) => x
            .patterns
            .iter()
            .all(|pattern| aliases_whole_subject_as(pattern, name)),
        _ => false,
    }
}

/// The match statement's subject name, as the pattern of a case sees it.
#[derive(Clone, Copy)]
struct CaseSubjectName<'a> {
    /// The name, if the pattern's narrows of it are not bound (see `bind_pattern`).
    unnarrowed: Option<&'a Name>,
    /// The name and its value where the case starts, if it holds the subject's value there. A class
    /// pattern's coverage check looks the name up there, since the pattern's own captures may
    /// rebind it.
    start: Option<(&'a Name, FlowIdx)>,
}

/// A case always matches only when its pattern is irrefutable for the subject and it has no guard.
pub(crate) fn match_case_always_matches(
    pattern: &Pattern,
    subject: &Expr,
    guard: Option<&Expr>,
) -> bool {
    guard.is_none() && Ast::pattern_is_irrefutable_for_subject(pattern, subject)
}

#[derive(Clone, Debug)]
enum MatchSubject {
    /// No narrowing subject available.
    None,
    /// A single match subject (e.g., `match x:`).
    Single(NarrowingSubject),
    /// A local-only subject for matching non-name expressions (e.g., `match await f():`).
    /// Python evaluates the subject once before matching, so we need a stable internal
    /// subject for branch narrowing while diagnostics still point at the source expression.
    Synthetic { display_subject_range: TextRange },
    /// Per-element subjects from a fixed-arity tuple match (e.g., `match x, y:`).
    /// Each element retains the value binding from its evaluation to detect later writes.
    Tuple {
        elements: Vec<Option<(NarrowingSubject, Idx<Key>)>>,
        alias: Option<NarrowingSubject>,
    },
}

impl MatchSubject {
    /// Extract a single narrowing subject, if available.
    fn as_single(&self) -> Option<&NarrowingSubject> {
        match self {
            MatchSubject::Single(s) => Some(s),
            MatchSubject::Tuple { alias, .. } => alias.as_ref(),
            _ => Option::None,
        }
    }

    fn is_synthetic(&self) -> bool {
        matches!(self, MatchSubject::Synthetic { .. })
    }

    /// Whether narrowing can be stored on the evaluated match subject itself.
    fn has_local_subject(&self) -> bool {
        matches!(
            self,
            MatchSubject::Synthetic { .. } | MatchSubject::Tuple { .. }
        )
    }

    fn subject_narrow_op(&self, op: NarrowOp, range: TextRange) -> PatternNarrowOps {
        let mut narrow_ops = PatternNarrowOps::new();
        if let Some(subject) = self.as_single() {
            narrow_ops
                .scope
                .and_for_subject(subject, op.for_subject(subject), range);
        }
        if self.has_local_subject() {
            narrow_ops.and_subject(Some((op, range)));
        }
        narrow_ops
    }

    fn subject_range(&self, fallback: TextRange) -> TextRange {
        match self {
            MatchSubject::Synthetic {
                display_subject_range,
                ..
            } => *display_subject_range,
            _ => fallback,
        }
    }
}

#[derive(Debug, Default)]
struct PatternNarrowOps {
    scope: NarrowOps,
    subject: Option<(NarrowOp, TextRange)>,
    /// Narrows that apply positively to the case body but are deliberately excluded
    /// from the subject's negation. We use this to exclude any sub-patterns within
    /// a class pattern to avoid poisoning exhaustiveness checks.
    ///
    /// Example: for a class with 2 string fields, `Cls(str(), str())` is an exhaustive pattern
    /// However, the generated narrows include `isinstance(cls.x, str) & isinstance(cls.y, str)`
    /// which negates to `!isinstance(cls.x, str) or !isinstance(cls.y, str)`, causing us to
    /// infer an incorrect remainder type.
    ///
    /// Instead, we use the `ClassCoverageGate` mechanism to consider all sub-patterns of a class
    /// together when determining exhaustiveness.
    body_only: NarrowOps,
    /// The narrows of a capture into the subject's name where the pattern does not narrow that
    /// name (see `bind_pattern`): the capture binds what its sub-pattern matched, so the
    /// sub-pattern's narrows hold for it in the case body, but they say nothing about the subject,
    /// so they are not in its negation.
    capture: NarrowOps,
}

impl PatternNarrowOps {
    fn new() -> Self {
        Self::default()
    }

    fn from_scope(scope: NarrowOps) -> Self {
        Self {
            scope,
            subject: None,
            body_only: NarrowOps::new(),
            capture: NarrowOps::new(),
        }
    }

    fn and_subject(&mut self, other: Option<(NarrowOp, TextRange)>) {
        match (&mut self.subject, other) {
            (Some((op, range)), Some((other_op, other_range))) => {
                *op = NarrowOp::And(vec![op.clone(), other_op]);
                // Cover both operands so the merged range is independent of operand order.
                *range = range.cover(other_range);
            }
            (None, Some(other)) => self.subject = Some(other),
            _ => {}
        }
    }

    fn and_all(&mut self, other: Self) {
        self.scope.and_all(other.scope);
        self.body_only.and_all(other.body_only);
        self.capture.and_all(other.capture);
        self.and_subject(other.subject);
    }

    fn or_all(&mut self, other: Self) {
        self.scope.or_all(other.scope);
        self.body_only.or_all(other.body_only);
        self.capture.or_all(other.capture);
        self.subject = match (self.subject.take(), other.subject) {
            (Some((op, range)), Some((other_op, other_range))) => {
                // Cover both operands so the merged range is independent of subpattern order.
                Some((NarrowOp::Or(vec![op, other_op]), range.cover(other_range)))
            }
            _ => None,
        };
    }

    fn negate(&self) -> Self {
        Self {
            scope: self.scope.negate(),
            subject: self
                .subject
                .as_ref()
                .map(|(op, range)| (op.negate(), *range)),
            // Body-only and capture narrows are intentionally dropped from the negation.
            body_only: NarrowOps::new(),
            capture: NarrowOps::new(),
        }
    }
}

impl<'a> BindingsBuilder<'a> {
    /// Project the narrowed tuple before pattern captures can rebind its original names.
    fn narrow_tuple_match_subject(
        &mut self,
        match_subject: &MatchSubject,
        subject_idx: Idx<Key>,
        range: TextRange,
    ) {
        if let MatchSubject::Tuple {
            elements: subjects, ..
        } = match_subject
        {
            let mut ops = NarrowOps::new();
            for (index, subject) in subjects.iter().enumerate() {
                if let Some((subject, value_idx)) = subject
                    && self
                        .scopes
                        .binding_idx_for_name(subject.name())
                        .is_some_and(|(idx, _)| self.flow_idx_is(subject.name(), idx, *value_idx))
                {
                    let op = NarrowOp::Atomic(
                        None,
                        AtomicNarrowOp::MatchSubjectElement(subject_idx, index),
                    );
                    ops.and_for_subject(subject, op.for_subject(subject), range);
                }
            }
            self.bind_narrow_ops(&ops, NarrowUseLocation::Span(range));
        }
    }

    /// The narrow op a sub-pattern imposes on its sequence element, expressed on `facet`, if any.
    ///
    /// Used to build a subject narrowed by every sibling element constraint, so non-narrowing
    /// element captures in a sequence pattern see the narrowed parent type after applying narrowing
    /// from other elements of the sequence.
    fn sequence_element_narrow_op(pattern: &Pattern, facet: &FacetSubject) -> Option<NarrowOp> {
        let atomic = match pattern {
            Pattern::MatchClass(x) => {
                AtomicNarrowOp::IsInstance((*x.cls).clone(), NarrowSource::Pattern)
            }
            Pattern::MatchValue(p) => AtomicNarrowOp::Eq((*p.value).clone()),
            Pattern::MatchSingleton(p) => {
                AtomicNarrowOp::Is(Ast::pattern_match_singleton_to_expr(p))
            }
            Pattern::MatchAs(p) => {
                return p
                    .pattern
                    .as_deref()
                    .and_then(|p| Self::sequence_element_narrow_op(p, facet));
            }
            Pattern::MatchOr(x) => {
                return x
                    .patterns
                    .iter()
                    .map(|p| Self::sequence_element_narrow_op(p, facet))
                    .collect::<Option<Vec<_>>>()
                    .map(NarrowOp::Or);
            }
            _ => return None,
        };
        Some(NarrowOp::Atomic(Some(facet.clone()), atomic))
    }

    /// Whether a sequence element sub-pattern's refutability is fully captured by
    /// `sequence_element_narrow_op`, or it is irrefutable. Only when every element is
    /// fully characterized is it sound to strip the spurious capture `Placeholder`s and let
    /// the arm's negation subtract its covered union member for subsequent cases & exhaustiveness checks.
    /// This behavior is conservative; a refutable element we can't fully express (nested patterns, class pattern with refutable sub-patterns)
    /// keeps its `Placeholder`.
    fn sequence_element_fully_characterized(pattern: &Pattern) -> bool {
        match pattern {
            Pattern::MatchAs(p) => p
                .pattern
                .as_deref()
                .is_none_or(Self::sequence_element_fully_characterized),
            // With only irrefutable arguments (captures and wildcards), a class pattern matches
            // exactly the instances of the class.
            Pattern::MatchClass(x) => x
                .arguments
                .items
                .iter()
                .map(PatternOrKeyword::pattern)
                .all(|p| p.is_irrefutable() || p.is_wildcard()),
            Pattern::MatchOr(x) => x
                .patterns
                .iter()
                .all(Self::sequence_element_fully_characterized),
            Pattern::MatchValue(_) | Pattern::MatchSingleton(_) | Pattern::MatchStar(_) => true,
            _ => false,
        }
    }

    fn accumulate_class_pattern_subpattern(
        &mut self,
        match_subject: &MatchSubject,
        class_narrow_op: &AtomicNarrowOp,
        cls_range: TextRange,
        sub_ops: PatternNarrowOps,
        probe_range: TextRange,
        is_irrefutable: bool,
        coverage_check: bool,
        subject_start: Option<(&Name, FlowIdx)>,
        coverage_keys: &mut Vec<Idx<Key>>,
        narrow_ops: &mut PatternNarrowOps,
    ) {
        if coverage_check {
            if !is_irrefutable {
                // Build this slot's coverage probe: narrow the subject to this class
                // first (so other union members don't pollute the slot), then require
                // the type excluded by the subpattern to be `Never`. Irrefutable slots are
                // already exhausted, so only refutable slots need solve-time probes.
                let mut coverage_scope = match_subject
                    .subject_narrow_op(NarrowOp::Atomic(None, class_narrow_op.clone()), cls_range)
                    .scope;
                coverage_scope.and_all(sub_ops.scope.negate());
                let mut narrow_entries = Vec::new();
                if let Some((name, idx)) = subject_start
                    && let Some((op, range)) = coverage_scope.0.shift_remove(name)
                {
                    narrow_entries.push((self.flow_idx_key(name, idx), Box::new(op), range));
                }
                narrow_entries.extend(self.build_narrow_entries(&coverage_scope));
                coverage_keys.push(self.insert_binding(
                    Key::Exhaustive(ExhaustivenessKind::ClassPatternCoverage, probe_range),
                    Binding::Exhaustive(Box::new(ExhaustiveBinding {
                        kind: ExhaustivenessKind::ClassPatternCoverage,
                        narrow_entries,
                    })),
                ));
            }
            narrow_ops.body_only.and_all(sub_ops.scope);
            narrow_ops.body_only.and_all(sub_ops.body_only);
            narrow_ops.capture.and_all(sub_ops.capture);
        } else {
            narrow_ops.and_all(sub_ops);
        }
    }

    /// Traverse a pattern and bind all the names; key is the reference for
    /// the value that's being matched on.
    /// `subject_name.unnarrowed` is the subject's name if it does not hold the subject's value on
    /// the path on which the pattern matches, because a previous case's capture or guard may have
    /// rebound it, or the pattern captures a part of the subject in it: then the pattern's narrows
    /// of it are not bound.
    fn bind_pattern(
        &mut self,
        match_subject: MatchSubject,
        pattern: Pattern,
        subject_idx: Idx<Key>,
        subject_name: CaseSubjectName,
    ) -> PatternNarrowOps {
        // In typical code, match patterns are more like static types than normal values, so
        // we ignore match patterns for first-usage tracking.
        let narrowing_usage = &mut Usage::Inspection;
        match pattern {
            Pattern::MatchValue(mut p) => {
                self.ensure_expr(&mut p.value, narrowing_usage);
                match_subject.subject_narrow_op(
                    NarrowOp::Atomic(None, AtomicNarrowOp::Eq((*p.value).clone())),
                    p.range(),
                )
            }
            Pattern::MatchSingleton(p) => {
                let value = Ast::pattern_match_singleton_to_expr(&p);
                match_subject
                    .subject_narrow_op(NarrowOp::Atomic(None, AtomicNarrowOp::Is(value)), p.range())
            }
            Pattern::MatchAs(p) => {
                self.narrow_tuple_match_subject(&match_subject, subject_idx, p.range());
                // An alias needs its own narrows. Tuple elements also retain their original subjects.
                let original_subject = match_subject.clone();
                let alias_name = p
                    .name
                    .as_ref()
                    .filter(|name| !Ast::is_synthesized_empty_identifier(name))
                    .map(|name| name.id.clone());
                // A capture into the subject's name where the pattern does not narrow that name
                // binds what its sub-pattern matched, which the sub-pattern's narrows describe.
                let captures_unnarrowed_name =
                    alias_name.is_some() && subject_name.unnarrowed == alias_name.as_ref();
                let mut subject = match_subject;
                if let Some(name) = &p.name
                    && !Ast::is_synthesized_empty_identifier(name)
                {
                    self.bind_definition(
                        name,
                        Binding::PatternCapture(subject_idx),
                        FlowStyle::Other,
                    );
                    let alias_subject = NarrowingSubject::Name(name.id.clone());
                    if let MatchSubject::Tuple { alias, .. } = &mut subject {
                        *alias = Some(alias_subject);
                    } else {
                        subject = MatchSubject::Single(alias_subject);
                    }
                };
                if let Some(pattern) = p.pattern {
                    // An alias holds the whole subject, so the subject's narrows hold for it.
                    let subject_name = CaseSubjectName {
                        unnarrowed: subject_name
                            .unnarrowed
                            .filter(|name| alias_name.as_ref() != Some(*name)),
                        ..subject_name
                    };
                    let mut narrow_ops =
                        self.bind_pattern(subject, *pattern, subject_idx, subject_name);
                    if let Some(alias_name) = &alias_name {
                        let alias_subject = NarrowingSubject::Name(alias_name.clone());
                        if matches!(original_subject, MatchSubject::Tuple { .. })
                            && let Some((op, range)) = narrow_ops.subject.clone()
                        {
                            narrow_ops.scope.and_for_subject(&alias_subject, op, range);
                        }
                        // The alias's own narrows. A capture into the subject's name where the
                        // pattern does not narrow that name keeps them for itself.
                        let own_ops =
                            [&mut narrow_ops.scope, &mut narrow_ops.body_only].map(|ops| {
                                if captures_unnarrowed_name {
                                    ops.0.shift_remove(alias_name)
                                } else {
                                    ops.0.get(alias_name).cloned()
                                }
                            });
                        for (ops, own_op) in [&mut narrow_ops.scope, &mut narrow_ops.body_only]
                            .into_iter()
                            .zip(own_ops.clone())
                        {
                            let Some((alias_op, range)) = own_op else {
                                continue;
                            };
                            if let MatchSubject::Tuple { elements, .. } = &original_subject {
                                // Rebase alias facets onto each original element that is still live.
                                for (index, element) in elements.iter().enumerate() {
                                    if let Some((subject, value_idx)) = element
                                        && self
                                            .scopes
                                            .binding_idx_for_name(subject.name())
                                            .is_some_and(|(idx, _)| {
                                                self.flow_idx_is(subject.name(), idx, *value_idx)
                                            })
                                        && let Some(op) = alias_op.rebase_onto_subject(
                                            &NarrowingSubject::Name(alias_name.clone()).with_facet(
                                                UnresolvedFacetKind::Index(index as i64),
                                            ),
                                        )
                                    {
                                        ops.and_for_subject(
                                            subject,
                                            op.for_subject(subject),
                                            range,
                                        );
                                    }
                                }
                            }
                            // The alias holds what the original subject held, so its narrows hold for
                            // the original subject too, unless the original subject is the alias's
                            // own name. A part of the subject whose name the alias rebinds, such as
                            // `x[1]` for `str() as x`, still takes them.
                            if let Some(original_subject) = original_subject.as_single()
                                && !matches!(original_subject, NarrowingSubject::Name(name) if name == alias_name)
                            {
                                ops.and_for_subject(
                                    original_subject,
                                    alias_op.for_subject(original_subject),
                                    range,
                                );
                            }
                        }
                        if original_subject.is_synthetic()
                            && let Some((alias_op, range)) = own_ops[0].clone()
                        {
                            narrow_ops.and_subject(Some((alias_op, range)));
                        }
                        if captures_unnarrowed_name {
                            for (op, range) in own_ops.into_iter().flatten() {
                                narrow_ops
                                    .capture
                                    .and_for_subject(&alias_subject, op, range);
                            }
                        }
                    }
                    narrow_ops
                } else {
                    PatternNarrowOps::new()
                }
            }
            Pattern::MatchSequence(x) => {
                let mut narrow_ops = PatternNarrowOps::new();
                let num_patterns = x.patterns.len();
                let num_non_star_patterns = x
                    .patterns
                    .iter()
                    .filter(|x| !matches!(x, Pattern::MatchStar(_)))
                    .count();
                // If every sub-pattern is irrefutable -- i.e., patterns that always match
                // like wildcards (`_`), bare names (e.g., `x`), or `*rest` -- the structural
                // `IsSequence + LenEq/LenGte` narrow on the subject fully captures what the
                // pattern proves. A star is irrefutable only within a sequence, so Ruff does
                // not classify it as irrefutable on its own. Spurious Placeholders added by
                // `and_all` for empty sub-pattern narrow ops would otherwise block negative
                // narrowing (see equivalent fix in MatchClass below).
                let all_subpatterns_irrefutable = x.patterns.iter().all(|p| {
                    matches!(p, Pattern::MatchStar(_)) || p.is_irrefutable() || p.is_wildcard()
                });
                let sequence_fully_characterized = num_patterns == num_non_star_patterns
                    && x.patterns
                        .iter()
                        .all(Self::sequence_element_fully_characterized);
                let mut subject_idx = subject_idx;
                let synthesized_len = Expr::NumberLiteral(ExprNumberLiteral {
                    node_index: AtomicNodeIndex::default(),
                    range: x.range,
                    value: Number::Int(Int::from(num_non_star_patterns as u64)),
                });

                // Narrow the match subject by:
                // 1. IsSequence - confirms the subject is a sequence type
                // 2. Length - confirms the sequence has the right length
                let len_narrow_op = if num_patterns == num_non_star_patterns {
                    AtomicNarrowOp::LenEq(synthesized_len)
                } else {
                    AtomicNarrowOp::LenGte(synthesized_len)
                };
                let combined_narrow_op = NarrowOp::And(vec![
                    NarrowOp::Atomic(None, AtomicNarrowOp::IsSequence),
                    NarrowOp::Atomic(None, len_narrow_op.clone()),
                ]);
                let element_facet_ops: Vec<NarrowOp> = if num_patterns == num_non_star_patterns {
                    let facet_origin = if matches!(match_subject, MatchSubject::Tuple { .. }) {
                        FacetOrigin::MatchSubject
                    } else {
                        FacetOrigin::Direct
                    };
                    x.patterns
                        .iter()
                        .enumerate()
                        .filter_map(|(i, p)| {
                            let facet = FacetSubject {
                                chain: UnresolvedFacetChain::new(Vec1::new(
                                    UnresolvedFacetKind::Index(i as i64),
                                )),
                                origin: facet_origin,
                                allow_never_collapse: false,
                            };
                            Self::sequence_element_narrow_op(p, &facet)
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let subject_narrow_op = if element_facet_ops.is_empty() {
                    combined_narrow_op.clone()
                } else {
                    let mut ops = vec![
                        NarrowOp::Atomic(None, AtomicNarrowOp::IsSequence),
                        NarrowOp::Atomic(None, len_narrow_op.clone()),
                    ];
                    ops.extend(element_facet_ops.iter().cloned());
                    NarrowOp::And(ops)
                };
                subject_idx = self.insert_binding(
                    Key::PatternNarrow(x.range()),
                    Binding::Narrow(
                        subject_idx,
                        Box::new(subject_narrow_op),
                        NarrowUseLocation::Span(x.range()),
                    ),
                );
                self.narrow_tuple_match_subject(&match_subject, subject_idx, x.range());
                if let Some(subject) = match_subject.as_single() {
                    // Add the combined narrow op to the returned narrow_ops for
                    // scope-level narrowing propagation across cases.
                    let (name, facet) = match subject {
                        NarrowingSubject::Name(name) => (name.clone(), None),
                        NarrowingSubject::Facets(name, facets) => {
                            (name.clone(), Some(facets.clone()))
                        }
                    };
                    let scope_narrow_op = NarrowOp::And(vec![
                        NarrowOp::Atomic(facet.clone(), AtomicNarrowOp::IsSequence),
                        NarrowOp::Atomic(facet, len_narrow_op.clone()),
                    ]);
                    narrow_ops.scope.0.insert(name, (scope_narrow_op, x.range));
                }
                if match_subject.has_local_subject() {
                    let subject_op = if all_subpatterns_irrefutable {
                        combined_narrow_op
                    } else if sequence_fully_characterized {
                        let mut ops = vec![
                            NarrowOp::Atomic(None, AtomicNarrowOp::IsSequence),
                            NarrowOp::Atomic(None, len_narrow_op.clone()),
                        ];
                        ops.extend(element_facet_ops.iter().cloned());
                        NarrowOp::And(ops)
                    } else {
                        NarrowOp::And(vec![
                            combined_narrow_op,
                            NarrowOp::Atomic(None, AtomicNarrowOp::Placeholder),
                        ])
                    };
                    narrow_ops.and_subject(Some((subject_op, x.range)));
                }
                // Without a star sub-pattern the sequence length is pinned exactly;
                // with one it is only a lower bound.
                let has_star = num_patterns != num_non_star_patterns;
                let mut seen_star = false;
                let in_class_body = self.scopes.in_class_body();
                for (i, x) in x.patterns.into_iter().enumerate() {
                    // Process each sub-pattern in the sequence pattern
                    match x {
                        Pattern::MatchStar(p) => {
                            if let Some(name) = &p.name
                                && !Ast::is_synthesized_empty_identifier(name)
                            {
                                let position = UnpackedPosition::Slice(i, num_patterns - i - 1);
                                // Bind the star capture directly to its `UnpackedValue`. Unlike the
                                // `Forward`-based captures, `UnpackedValue` is its own definition, so
                                // `follow_to_partial_type` does not collapse a use past it and
                                // go-to-def resolves to the capture without a `PatternCapture` wrapper.
                                self.bind_definition(
                                    name,
                                    Binding::UnpackedValue(Box::new(UnpackedValue {
                                        annotation: None,
                                        source: subject_idx,
                                        range: p.range,
                                        position,
                                        receiver: None,
                                        in_class_body,
                                    })),
                                    FlowStyle::Other,
                                );
                            }
                            seen_star = true;
                        }
                        _ => {
                            let position = if !has_star {
                                UnpackedPosition::ExactIndex(i, num_non_star_patterns)
                            } else if seen_star {
                                UnpackedPosition::ReverseIndex(
                                    num_patterns - i,
                                    num_non_star_patterns,
                                )
                            } else {
                                UnpackedPosition::Index(i, num_non_star_patterns)
                            };
                            let key_for_subpattern = self.insert_binding(
                                Key::Anon(x.range()),
                                Binding::UnpackedValue(Box::new(UnpackedValue {
                                    annotation: None,
                                    source: subject_idx,
                                    range: x.range(),
                                    position,
                                    receiver: None,
                                    in_class_body,
                                })),
                            );
                            let subject_for_subpattern = match &match_subject {
                                // For tuple subjects, map pattern index to the
                                // correct tuple element. After a star, index from
                                // the end since the star absorbs variable elements.
                                MatchSubject::Tuple {
                                    elements: subjects,
                                    alias,
                                } => {
                                    let tuple_idx = if seen_star {
                                        match subjects.len().checked_sub(num_patterns - i) {
                                            Some(idx) => idx,
                                            Option::None => {
                                                // More patterns than tuple elements, skip narrowing
                                                narrow_ops.and_all(self.bind_pattern(
                                                    MatchSubject::None,
                                                    x,
                                                    key_for_subpattern,
                                                    subject_name,
                                                ));
                                                continue;
                                            }
                                        }
                                    } else {
                                        i
                                    };
                                    if let Some(alias) = alias {
                                        MatchSubject::Single(alias.with_facet(
                                            UnresolvedFacetKind::Index(tuple_idx as i64),
                                        ))
                                    } else {
                                        match subjects.get(tuple_idx) {
                                            Some(Some((s, value_idx)))
                                                if self
                                                    .scopes
                                                    .binding_idx_for_name(s.name())
                                                    .is_some_and(|(idx, _)| {
                                                        self.flow_idx_is(s.name(), idx, *value_idx)
                                                    }) =>
                                            {
                                                MatchSubject::Single(s.clone())
                                            }
                                            _ => MatchSubject::None,
                                        }
                                    }
                                }
                                MatchSubject::Single(subject) if !seen_star => {
                                    MatchSubject::Single(
                                        subject
                                            .clone()
                                            .with_facet(UnresolvedFacetKind::Index(i as i64)),
                                    )
                                }
                                _ => MatchSubject::None,
                            };
                            narrow_ops.and_all(self.bind_pattern(
                                subject_for_subpattern,
                                x,
                                key_for_subpattern,
                                subject_name,
                            ));
                        }
                    }
                }
                let expect = if has_star {
                    SizeExpectation::Ge(num_non_star_patterns)
                } else {
                    SizeExpectation::Eq(num_patterns)
                };
                self.insert_binding(
                    KeyExpect::UnpackedLength(x.range),
                    BindingExpect::UnpackedLength(subject_idx, x.range, expect),
                );
                if (all_subpatterns_irrefutable || sequence_fully_characterized)
                    && let Some(subject) = match_subject.as_single()
                    && let Some((op, _)) = narrow_ops.scope.0.get_mut(subject.name())
                {
                    op.strip_placeholders();
                }
                narrow_ops
            }
            Pattern::MatchMapping(x) => {
                let mut narrow_ops = PatternNarrowOps::new();
                let matches_all_mappings = x.key_pattern_pairs().next().is_none();
                let mut subject_idx = subject_idx;
                let narrow_op = AtomicNarrowOp::IsMapping;
                subject_idx = self.insert_binding(
                    Key::PatternNarrow(x.range()),
                    Binding::Narrow(
                        subject_idx,
                        Box::new(NarrowOp::Atomic(None, narrow_op.clone())),
                        NarrowUseLocation::Span(x.range()),
                    ),
                );
                let subject_op = if match_subject.has_local_subject() && !matches_all_mappings {
                    NarrowOp::And(vec![
                        NarrowOp::Atomic(None, narrow_op),
                        NarrowOp::Atomic(None, AtomicNarrowOp::Placeholder),
                    ])
                } else {
                    NarrowOp::Atomic(None, narrow_op)
                };
                narrow_ops.and_all(match_subject.subject_narrow_op(subject_op, x.range));
                let rest = x.find_rest().cloned();
                x.items
                    .into_iter()
                    .filter_map(|item| match item {
                        MappingPatternItem::KeyPatternPair { key, pattern } => Some((key, pattern)),
                        MappingPatternItem::Rest(_) => None,
                    })
                    .for_each(|(mut match_key_expr, pattern)| {
                        let mut match_key =
                            self.declare_current_idx(Key::Anon(match_key_expr.range()));
                        let key_name = match &match_key_expr {
                            Expr::StringLiteral(ExprStringLiteral { value: key, .. }) => {
                                Some(key.to_string())
                            }
                            _ => {
                                self.ensure_expr(&mut match_key_expr, match_key.usage());
                                None
                            }
                        };
                        let match_key_idx = self.insert_binding_current(
                            match_key,
                            Binding::PatternMatchMapping(Box::new(match_key_expr), subject_idx),
                        );
                        let subject_at_key = if let (Some(key), Some(subject)) =
                            (key_name, match_subject.as_single())
                        {
                            MatchSubject::Single(
                                subject.clone().with_facet(UnresolvedFacetKind::Key(key)),
                            )
                        } else {
                            MatchSubject::None
                        };
                        narrow_ops.and_all(self.bind_pattern(
                            subject_at_key,
                            pattern,
                            match_key_idx,
                            subject_name,
                        ))
                    });
                if matches_all_mappings
                    && let Some(subject) = match_subject.as_single()
                    && let Some((op, _)) = narrow_ops.scope.0.get_mut(subject.name())
                {
                    op.strip_placeholders();
                }
                if let Some(rest) = rest
                    && !Ast::is_synthesized_empty_identifier(&rest)
                {
                    self.bind_definition(
                        &rest,
                        Binding::PatternMatchMappingRest(subject_idx),
                        FlowStyle::Other,
                    );
                }
                narrow_ops
            }
            Pattern::MatchClass(mut x) => {
                self.ensure_expr(&mut x.cls, narrowing_usage);
                let narrow_op = AtomicNarrowOp::IsInstance((*x.cls).clone(), NarrowSource::Pattern);
                // Redefining subject_idx to apply the class level narrowing,
                // which is used for additional narrowing for attributes below.
                let subject_idx = self.insert_binding(
                    Key::PatternNarrow(x.range()),
                    Binding::Narrow(
                        subject_idx,
                        Box::new(NarrowOp::Atomic(None, narrow_op.clone())),
                        NarrowUseLocation::Span(x.cls.range()),
                    ),
                );

                // Check if this is a single-positional-slot builtin type
                // These types (bool, bytearray, bytes, dict, float, frozenset, int, list, set, str, tuple)
                // bind the entire narrowed value when used with a single positional pattern
                let is_single_slot_builtin = if let Expr::Name(name) = x.cls.as_ref() {
                    SpecialExport::new(&name.id)
                        .map(|se| se.is_single_positional_slot_builtin())
                        .unwrap_or(false)
                } else {
                    false
                };

                // For single-slot builtins with exactly one positional arg, the pattern matches
                // all instances of the type, so we don't need a placeholder
                let is_exhaustive_single_slot = is_single_slot_builtin
                    && matches!(x.arguments.items.as_ref(), [PatternOrKeyword::Pattern(_)]);

                // Check whether all sub-patterns are irrefutable (e.g. wildcards like `_`).
                // If so, the class pattern matches all instances, so we don't need a
                // Placeholder that would block negative narrowing.
                let all_args_irrefutable = x
                    .arguments
                    .items
                    .iter()
                    .map(PatternOrKeyword::pattern)
                    .all(|p| p.is_irrefutable() || p.is_wildcard());
                // Class patterns with at least one refutable sub-pattern use a solve-time coverage check;
                // the class is narrowed away when every sub-pattern exhausts its slot.
                // The coverage check narrows the subject's name where the pattern does not match,
                // so it needs the name to hold the subject's value where the case starts, or an
                // alias of the whole subject to bind it again.
                let coverage_check = !x.arguments.items.is_empty()
                    && !all_args_irrefutable
                    && !is_exhaustive_single_slot
                    && match_subject.as_single().is_some_and(|subject| {
                        subject_name.unnarrowed != Some(subject.name())
                            || subject_name
                                .start
                                .is_some_and(|(name, _)| name == subject.name())
                    });

                let mut narrow_ops = match_subject
                    .subject_narrow_op(NarrowOp::Atomic(None, narrow_op.clone()), x.cls.range());
                if !x.arguments.items.is_empty()
                    && !is_exhaustive_single_slot
                    && !all_args_irrefutable
                    && !coverage_check
                {
                    narrow_ops.and_all(match_subject.subject_narrow_op(
                        NarrowOp::Atomic(None, AtomicNarrowOp::Placeholder),
                        x.cls.range(),
                    ));
                }

                // Handle positional patterns
                if is_exhaustive_single_slot {
                    // For single-positional-slot builtins with exactly one positional pattern,
                    // bind the pattern directly to the narrowed subject (like MatchAs)
                    let pattern = x.arguments.items[0].pattern().clone();
                    let inner_narrow_ops = self.bind_pattern(
                        match_subject.clone(),
                        pattern,
                        subject_idx,
                        subject_name,
                    );
                    // Only combine if the inner pattern produced narrow ops.
                    // If it's empty (e.g., a simple MatchAs like `value`), we don't want
                    // and_all to add Placeholders that would invalidate our outer narrow.
                    if !inner_narrow_ops.scope.0.is_empty() || inner_narrow_ops.subject.is_some() {
                        narrow_ops.and_all(inner_narrow_ops);
                    }
                    return narrow_ops;
                }
                // Normal MatchClass handling
                // TODO: narrow class type vars based on pattern arguments
                let mut coverage_keys: Vec<Idx<Key>> = Vec::new();
                let mut positionals = Vec::new();
                let mut keywords = Vec::new();
                for item in x.arguments.items.into_vec() {
                    match item {
                        PatternOrKeyword::Pattern(pattern) => positionals.push(pattern),
                        PatternOrKeyword::Keyword(keyword) => keywords.push(keyword),
                    }
                }
                for (idx, pattern) in positionals.into_iter().enumerate() {
                    let attr_key = self.insert_binding(
                        Key::Anon(pattern.range()),
                        Binding::PatternMatchClassPositional(Box::new((
                            x.cls.clone(),
                            idx,
                            subject_idx,
                            pattern.range(),
                        ))),
                    );
                    // Narrow the matched attribute (`__match_args__[idx]`) as a facet
                    // of the subject, so sub-pattern narrowing flows to the parent.
                    let subject_for_slot = if let Some(subject) = match_subject.as_single() {
                        MatchSubject::Single(subject.clone().with_facet(
                            UnresolvedFacetKind::MatchArg {
                                class: x.cls.clone(),
                                index: idx,
                            },
                        ))
                    } else {
                        MatchSubject::None
                    };
                    let pattern_range = pattern.range();
                    let is_irrefutable = pattern.is_irrefutable();
                    let sub_ops = self.bind_pattern(
                        subject_for_slot,
                        pattern.clone(),
                        attr_key,
                        subject_name,
                    );
                    self.accumulate_class_pattern_subpattern(
                        &match_subject,
                        &narrow_op,
                        x.cls.range(),
                        sub_ops,
                        pattern_range,
                        is_irrefutable,
                        coverage_check,
                        subject_name.start,
                        &mut coverage_keys,
                        &mut narrow_ops,
                    );
                }
                for PatternKeyword {
                    node_index: _,
                    range: _,
                    attr,
                    pattern,
                } in keywords
                {
                    let subject_for_attr = if let Some(subject) = match_subject.as_single() {
                        MatchSubject::Single(
                            subject
                                .clone()
                                .with_facet(UnresolvedFacetKind::Attribute(attr.id.clone())),
                        )
                    } else {
                        MatchSubject::None
                    };
                    let pattern_range = pattern.range();
                    let is_irrefutable = pattern.is_irrefutable();
                    let attr_key = self.insert_binding(
                        Key::Anon(attr.range()),
                        Binding::PatternMatchClassKeyword(Box::new((
                            x.cls.clone(),
                            attr,
                            subject_idx,
                        ))),
                    );
                    let sub_ops =
                        self.bind_pattern(subject_for_attr, pattern, attr_key, subject_name);
                    self.accumulate_class_pattern_subpattern(
                        &match_subject,
                        &narrow_op,
                        x.cls.range(),
                        sub_ops,
                        pattern_range,
                        is_irrefutable,
                        coverage_check,
                        subject_name.start,
                        &mut coverage_keys,
                        &mut narrow_ops,
                    );
                }
                if coverage_check {
                    // The class is subtracted from later cases only when every refutable slot
                    // probe resolves to `Never` (checked by `ClassCoverageGateNeg` at solve time).
                    narrow_ops.and_all(match_subject.subject_narrow_op(
                        NarrowOp::Atomic(
                            None,
                            AtomicNarrowOp::ClassCoverageGate(coverage_keys.into()),
                        ),
                        x.cls.range(),
                    ));
                }
                // When all sub-patterns are irrefutable, strip Placeholders that `and_all`
                // added for unmerged names. These Placeholders would incorrectly block
                // negative narrowing (preventing the class from being narrowed away in
                // subsequent match cases).
                if all_args_irrefutable
                    && let Some(subject) = match_subject.as_single()
                    && let Some((op, _)) = narrow_ops.scope.0.get_mut(subject.name())
                {
                    op.strip_placeholders();
                }
                narrow_ops
            }
            Pattern::MatchOr(x) => {
                let mut narrow_ops: Option<PatternNarrowOps> = None;
                self.start_fork(x.range);
                for pattern in x.patterns {
                    self.start_branch();
                    let range = pattern.range();
                    let new_narrow_ops = self.bind_pattern(
                        match_subject.clone(),
                        pattern,
                        subject_idx,
                        subject_name,
                    );
                    // Narrow each alternative's captures before merging their bindings.
                    self.bind_matched_narrows(&new_narrow_ops, subject_name.unnarrowed, range);
                    if let Some(ref mut ops) = narrow_ops {
                        ops.or_all(new_narrow_ops)
                    } else {
                        narrow_ops = Some(new_narrow_ops);
                    }
                    self.finish_branch();
                }
                self.finish_match_or_fork();
                narrow_ops.unwrap_or_default()
            }
            Pattern::MatchStar(p) => {
                if let Some(name) = &p.name
                    && !Ast::is_synthesized_empty_identifier(name)
                {
                    self.bind_definition(
                        name,
                        Binding::PatternCapture(subject_idx),
                        FlowStyle::Other,
                    );
                }
                PatternNarrowOps::new()
            }
        }
    }

    /// Bind the narrows of a pattern that matched, except those of `unnarrowed` (see
    /// `bind_pattern`) other than a capture's into it. Body-only and capture narrows (e.g.
    /// sub-pattern facet narrows) apply positively to the case body but are excluded from the
    /// negation the next case takes.
    fn bind_matched_narrows(
        &mut self,
        narrow_ops: &PatternNarrowOps,
        unnarrowed: Option<&Name>,
        range: TextRange,
    ) {
        for ops in [&narrow_ops.scope, &narrow_ops.body_only] {
            match unnarrowed {
                None => self.bind_narrow_ops(ops, NarrowUseLocation::Span(range)),
                Some(name) => {
                    let mut ops = ops.clone();
                    ops.0.shift_remove(name);
                    self.bind_narrow_ops(&ops, NarrowUseLocation::Span(range));
                }
            }
        }
        self.bind_narrow_ops(&narrow_ops.capture, NarrowUseLocation::Span(range));
    }

    pub(crate) fn stmt_match(&mut self, mut x: StmtMatch, parent: &NestingContext) {
        let mut subject = self.declare_current_idx(Key::MatchSubject(x.subject.range()));
        self.ensure_expr(&mut x.subject, subject.usage());
        let subject_expr = x.subject.clone();
        let subject_idx =
            self.insert_binding_current(subject, Binding::Expr(None, Box::new(*x.subject.clone())));
        // When the match subject is a fixed-arity tuple (e.g., `match x, y:`), extract
        // per-element narrowing subjects so sequence patterns can narrow each element individually.
        let match_subject = if let Expr::Tuple(ref tuple_expr) = *x.subject
            && tuple_expr
                .elts
                .iter()
                .all(|elt| !matches!(elt, Expr::Starred(_)))
        {
            MatchSubject::Tuple {
                elements: tuple_expr
                    .elts
                    .iter()
                    .map(|elt| {
                        let subject = expr_to_subjects(elt).into_iter().next()?;
                        let mut base = elt;
                        let value_idx = loop {
                            match base {
                                Expr::Name(name) => {
                                    break self
                                        .value_idx_at_name_read(ShortIdentifier::expr_name(name));
                                }
                                Expr::Named(named) => {
                                    let Expr::Name(name) = &*named.target else {
                                        break None;
                                    };
                                    break self.promised_idx(&Key::Definition(
                                        ShortIdentifier::expr_name(name),
                                    ));
                                }
                                Expr::Attribute(attr) => base = &attr.value,
                                Expr::Subscript(subscript) => base = &subscript.value,
                                Expr::Call(call) => base = &call.func,
                                _ => break None,
                            }
                        }?;
                        Some((subject, value_idx))
                    })
                    .collect(),
                alias: None,
            }
        } else {
            match expr_to_subjects(&x.subject).first() {
                Some(s) => MatchSubject::Single(s.clone()),
                None => MatchSubject::Synthetic {
                    display_subject_range: x.subject.range(),
                },
            }
        };
        let mut exhaustive = false;
        self.start_clauses_fork(x.range);
        // The negations of the cases narrow the value that the subject's name has when the
        // statement starts, which a case's capture or guard may rebind.
        let subject_start_idx = match_subject
            .as_single()
            .and_then(|subject| self.scopes.current_fork_base_idx(subject.name()));
        let subject_value = |this: &Self| {
            match_subject
                .as_single()
                .and_then(|subject| this.scopes.binding_idx_for_name(subject.name()))
                .map(|(idx, _)| idx)
        };
        let subject_start_value = subject_value(self);
        // The negations of the cases so far, which narrow the subject of the next case and decide
        // its reachability and the statement's exhaustiveness. For example, in:
        //   match x:
        //     case None:
        //       pass
        //     case _:
        //       pass
        // x is bound to Narrow(x, Eq(None)) in the first case, and the negation, Narrow(x, NotEq(None)),
        // is carried over to the fallback case.
        let mut negated_prev_ops = NarrowOps::new();
        let mut negated_prev_subject: Option<(NarrowOp, TextRange)> = None;
        let is_subject = |name: &Name| match_subject.as_single().is_some_and(|s| name == s.name());
        // The path on which no case so far matched, which the next case, or the path past the
        // statement, continues on.
        let mut latest_false_path = TestPath::default();
        for case in x.cases {
            let MatchCase {
                pattern,
                guard,
                body,
                range: case_range,
                ..
            } = case;
            self.write_test_path(
                mem::take(&mut latest_false_path),
                NarrowUseLocation::Start(case_range),
            );
            // The pattern tests the subject's value, so it narrows the subject's name only if no
            // previous case's capture or guard may have rebound the name, and, on the path on
            // which it matches, only if it does not capture a part of the subject in the name.
            let narrows_subject_name = subject_value(self) == subject_start_value;
            let subject_name = match_subject
                .as_single()
                .map(|subject| subject.name().clone());
            // An alias, or a capture, of the whole subject in the name makes it hold the
            // subject's value again.
            let unnarrowed = subject_name.as_ref().filter(|name| {
                captures_part_as(&pattern, name)
                    || !narrows_subject_name && !aliases_whole_subject_as(&pattern, name)
            });
            let case_subject_name = CaseSubjectName {
                unnarrowed,
                start: subject_name
                    .as_ref()
                    .filter(|_| narrows_subject_name)
                    .and_then(|name| Some((name, self.scopes.current_fork_base_idx(name)?))),
            };
            let pattern_always_matches =
                Ast::pattern_is_irrefutable_for_subject(&pattern, &subject_expr);
            if match_case_always_matches(&pattern, &subject_expr, guard.as_deref()) {
                exhaustive = true;
            }
            if pattern_may_raise(&pattern) {
                self.scopes.raise_point(Op::Pattern);
            }
            // First try to project previous narrows directly onto the already-evaluated
            // match subject. This is required for cases like `match self.a`, where the
            // carried narrow is stored as a facet on `self` but the branch-local subject
            // is already the projected `self.a` expression.
            // The negations passed to the reachability check are unprojected, to match the
            // coordinates of `narrow_ops_for_case`.
            let prev_narrow = if let Some(narrowing_subject) = match_subject.as_single()
                && let Some((narrow_op, op_range)) =
                    negated_prev_ops.0.get(narrowing_subject.name())
                && let Some(projected_narrow_op) = narrow_op.rebase_onto_subject(narrowing_subject)
            {
                Some((projected_narrow_op, (narrow_op.clone(), *op_range)))
            } else {
                negated_prev_subject
                    .as_ref()
                    .map(|negations| (negations.0.clone(), negations.clone()))
            };
            let (case_subject_idx, prev_case_negations) = match prev_narrow {
                Some((binding_op, negations)) => (
                    self.insert_binding(
                        Key::PatternNarrow(case_range),
                        Binding::Narrow(
                            subject_idx,
                            Box::new(binding_op),
                            NarrowUseLocation::Start(negations.1),
                        ),
                    ),
                    Some(Box::new(MatchCaseNegations {
                        op: negations.0,
                        range: negations.1,
                        declared_subject_idx: subject_idx,
                    })),
                ),
                None if match_subject.as_single().is_some() && !negated_prev_ops.0.is_empty() => (
                    self.insert_binding(
                        Key::PatternNarrow(case_range),
                        Binding::Expr(None, Box::new(*subject_expr.clone())),
                    ),
                    None,
                ),
                None => (subject_idx, None),
            };
            let test_start = self.start_test();
            let mut new_narrow_ops = self.bind_pattern(
                match_subject.clone(),
                pattern,
                case_subject_idx,
                case_subject_name,
            );
            self.bind_matched_narrows(&new_narrow_ops, unnarrowed, case_range);
            // Reachability is checked before the guard is bound (below). This is
            // intentional: if the pattern itself can never match the subject type,
            // the case is unreachable regardless of any guard condition.
            let reachability = match match_subject.as_single() {
                Some(narrowing_subject) => new_narrow_ops
                    .scope
                    .0
                    .get(narrowing_subject.name())
                    .map(|(op, range)| (Some(narrowing_subject.clone()), op.clone(), *range)),
                None if match_subject.is_synthetic() => new_narrow_ops
                    .subject
                    .as_ref()
                    .map(|(op, range)| (None, op.clone(), *range)),
                None => None,
            };
            if let Some((narrowing_subject, op, range)) = reachability {
                self.insert_binding(
                    KeyExpect::MatchCaseReachability(case_range),
                    BindingExpect::MatchCaseReachability {
                        subject_idx: case_subject_idx,
                        narrowing_subject,
                        narrow_ops_for_case: Box::new((op, range)),
                        prev_case_negations,
                        case_range,
                    },
                );
            }
            // Only negate narrows for the match subject. Alias names
            // from MatchAs were already copied to the subject via
            // and_for_subject and would create spurious entries if they
            // shadow outer variables. When there is no narrowing subject
            // (e.g. `match make_color():`), drop all narrows so that alias
            // names don't resolve against unrelated outer variables.
            new_narrow_ops.scope.0.retain(|name, _| is_subject(name));
            // A pattern that does not match subtracts the members it covers, which may soundly
            // reduce a non-union subject to `Never`.
            let mut failed = if narrows_subject_name {
                new_narrow_ops.scope.negate()
            } else {
                NarrowOps::new()
            };
            failed.set_allow_never_collapse();
            let has_guard = guard.is_some();
            let guard = guard.map(|mut guard| {
                let guard_link = self.declare_current_idx(Key::UsageLink(guard.range()));
                let guard_start = self.scopes.checkpoint();
                let bound = self.bind_test(&mut guard, &mut Usage::Condition(guard_link.idx()));
                // The subject's narrows in later cases take the guard's narrows as one op.
                let mut guard_narrow_ops = match bound.true_path.narrows() {
                    Some(ops) => ops.clone(),
                    None => NarrowOps::from_expr(self, Some(guard.as_ref())),
                };
                // The guard's narrows of the subject's name describe the subject only if the name
                // holds the subject's value and the guard does not assign it: a walrus narrows the
                // name's new value, which later cases see on the path on which the guard is false.
                let mut assigned = self.scopes.assigned_since(guard_start);
                assigned.extend(self.scopes.assigned_by(&bound));
                guard_narrow_ops.0.retain(|name, _| {
                    is_subject(name) && unnarrowed.is_none() && !assigned.contains(name)
                });
                new_narrow_ops.and_all(PatternNarrowOps::from_scope(guard_narrow_ops));
                let guard_range = guard.range();
                // Route the guard through `BindingExpect::Bool` (like `if`/`while`) so it
                // receives the same condition checks, e.g. `implicit-bool`.
                self.insert_bool_condition(guard_link, *guard);
                (bound, guard_range)
            });
            // The body runs on the path on which the guard is true, and the next case on the one
            // on which the pattern did not match or the guard is false.
            let bound = self.finish_match_case_test(
                test_start,
                (!pattern_always_matches).then_some(&failed),
                guard,
                case_range,
            );
            if has_guard && match_subject.has_local_subject() {
                new_narrow_ops.and_subject(Some((
                    NarrowOp::Atomic(None, AtomicNarrowOp::Placeholder),
                    case_range,
                )));
            }
            let mut negated_new_narrow_ops = new_narrow_ops.negate();
            // The negation of an unguarded match arm subtracts the members it covered;
            // when the arm fully characterizes its member, this subtraction may soundly
            // reduce a non-union subject to `Never` (needed for exhaustiveness across cases).
            if !has_guard {
                negated_new_narrow_ops.scope.set_allow_never_collapse();
                if let Some((op, _)) = negated_new_narrow_ops.subject.as_mut() {
                    op.set_allow_never_collapse();
                }
            }
            negated_prev_ops.and_all(negated_new_narrow_ops.scope);
            if let Some((new_op, new_range)) = negated_new_narrow_ops.subject {
                negated_prev_subject = Some(match negated_prev_subject {
                    Some((prev_op, prev_range)) => (
                        NarrowOp::And(vec![prev_op, new_op]),
                        new_range.cover(prev_range),
                    ),
                    None => (new_op, new_range),
                });
            }
            latest_false_path = bound.false_path;
            self.start_branch();
            self.write_test_path(bound.true_path, NarrowUseLocation::Span(case_range));
            self.stmts(body, parent);
            self.finish_branch();
        }
        if exhaustive {
            self.finish_exhaustive_fork();
        } else {
            self.write_test_path(
                mem::take(&mut latest_false_path),
                NarrowUseLocation::End(x.range),
            );
            let narrow_entries = if match_subject.has_local_subject()
                && let Some((op, range)) = &negated_prev_subject
            {
                vec![(subject_idx, Box::new(op.clone()), *range)]
            } else if let Some(subject) = match_subject.as_single()
                && let Some(idx) = subject_start_idx
                && let Some((op, range)) = negated_prev_ops.0.get(subject.name())
            {
                let idx = self.flow_idx_key(subject.name(), idx);
                vec![(idx, Box::new(op.clone()), *range)]
            } else {
                self.build_narrow_entries(&negated_prev_ops)
            };
            let fallthrough = match match_subject.as_single() {
                Some(narrowing_subject) => negated_prev_ops
                    .0
                    .get(narrowing_subject.name())
                    .map(|(op, range)| (Some(narrowing_subject.clone()), op.clone(), *range)),
                None if match_subject.is_synthetic() => negated_prev_subject
                    .as_ref()
                    .map(|(op, range)| (None, op.clone(), *range)),
                None => None,
            };
            if let Some((narrowing_subject, op, range)) = fallthrough {
                self.insert_binding(
                    KeyExpect::MatchExhaustiveness(x.range),
                    BindingExpect::MatchExhaustiveness {
                        subject_idx,
                        narrowing_subject,
                        narrow_ops_for_fall_through: Box::new((op, range)),
                        subject_range: match_subject.subject_range(x.subject.range()),
                        show_subject_expr: match_subject.is_synthetic(),
                    },
                );
            }
            // Always create Key::Exhaustive binding for return analysis and control-flow checks.
            let exhaustive_key = self.insert_binding(
                Key::Exhaustive(ExhaustivenessKind::Match, x.range),
                Binding::Exhaustive(Box::new(ExhaustiveBinding {
                    kind: ExhaustivenessKind::Match,
                    narrow_entries,
                })),
            );
            self.finish_non_exhaustive_fork(&NarrowOps::new(), Some(exhaustive_key));
        }
    }
}
