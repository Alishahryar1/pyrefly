/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Use-def information: the definitions that reach a name read, and whether the name is set
//! there.
//!
//! The bindings are the use-def graph. A read's entry in the read table points at the key of the
//! value it sees, a phi lists the keys of its branches, and a narrow points at the value it
//! refines. What reaches a read is what a walk back over those keys from the read's entry finds,
//! so nothing is stored for it.

use pyrefly_graph::index::Idx;
#[cfg(test)]
use pyrefly_python::module_name::ModuleName;
use pyrefly_python::short_identifier::ShortIdentifier;
use ruff_python_ast::Expr;
use ruff_text_size::Ranged;
use starlark_map::Hashed;
use starlark_map::small_set::SmallSet;

use crate::binding::binding::Binding;
use crate::binding::binding::BindingExpect;
use crate::binding::binding::Key;
use crate::binding::binding::KeyExpect;
use crate::binding::binding::KeyTypeAlias;
use crate::binding::binding::Keyed;
use crate::binding::binding::ReadInitialization;
use crate::binding::bindings::Bindings;
use crate::binding::bindings::InitializationStatus;
use crate::binding::narrow::identifier_and_chain_prefix_for_expr;

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "The use-def queries have no consumer outside their tests yet."
    )
)]
impl Bindings {
    /// Whether the name read at `read` is set there, for a read whose usage checks initialization:
    /// the answer the binder gave when it bound the read, which typing uses (for `Deferred`, the
    /// read's `KeyExpect::UninitializedCheck` holds the paths the solver decides). A read in a
    /// runtime-evaluated annotation is not covered, although typing may report it as unbound.
    pub(crate) fn initialization(&self, read: ShortIdentifier) -> Option<InitializationStatus> {
        Some(match self.read(read)?.initialization {
            ReadInitialization::NotChecked => return None,
            ReadInitialization::Set => InitializationStatus::Initialized,
            ReadInitialization::PossiblyUnset => InitializationStatus::PossiblyUninitialized,
            ReadInitialization::Unset => InitializationStatus::Uninitialized,
            ReadInitialization::Deferred => {
                let idx = self.key_to_idx(&KeyExpect::UninitializedCheck(read.range()));
                let BindingExpect::UninitializedCheck { unset_nodes, .. } = self.get(idx) else {
                    unreachable!("a deferred read's expectation is its uninitialized check")
                };
                InitializationStatus::Deferred(unset_nodes.clone())
            }
        })
    }

    /// The definitions that reach the name read `read`, in source order, or `None` if `read` is
    /// not a name read of this module.
    ///
    /// The walk starts at the key whose answer is the read's type and passes:
    /// - forwards to another value, by a phi, a mutable capture or a key computed for reads;
    /// - narrows, to the value they refine, and a value after `finally` with the narrows of the
    ///   attributes or items the `finally` body assigns forgotten, to that value;
    /// - phis, to their branches: for a loop's phi, the value entering the loop and those its back
    ///   edges carry. A join of a name's definitions anywhere in its scope (what a deferred read
    ///   sees) and the merge that a loop's back edge carries without the loop's phi are phis too,
    ///   and so is the empty join that a name unset entering a loop has there, which reaches
    ///   nothing;
    /// - a value that a join takes only where its path's gate is not `Never`, to the value;
    /// - an assignment to an attribute or item of the name, and a deletion of an attribute, to the
    ///   value of the name that it writes into, which the read of the name in its target sees;
    /// - a reference to a type alias, to the alias's definition, and a reference to a class in its
    ///   own decorators, to the class's definition.
    ///
    /// Any other key ends the walk: a definition (a `del` of the name included), or, for a name
    /// with no definition (one found nowhere, or read in unreachable code), the value computed in
    /// place of one, for the read alone or for a `global` or `nonlocal` declaration of the name.
    ///
    /// The walk follows every branch of a phi and every gated value without consulting whether the
    /// path reaches the merge, which only the solver's answers for termination keys decide.
    pub(crate) fn reaching_definitions(&self, read: ShortIdentifier) -> Option<Vec<Idx<Key>>> {
        let mut definitions = Vec::new();
        let mut seen = SmallSet::new();
        let mut pending = vec![self.read(read)?.target];
        while let Some(idx) = pending.pop() {
            if !seen.insert(idx) {
                continue;
            }
            let key = self.idx_to_key(idx);
            match self.get(idx) {
                // A definition that takes its value from another key, such as the target of a
                // comprehension, is still where the name is set.
                Binding::Forward(target)
                | Binding::PromoteForward(target)
                | Binding::ForwardToFirstUse(target)
                    if !matches!(key, Key::Definition(_)) =>
                {
                    pending.push(*target)
                }
                Binding::Narrow(target, ..) => pending.push(*target),
                Binding::Gated(gated) => pending.push(gated.1),
                Binding::ClearFacets(cleared) => pending.push(cleared.0),
                Binding::Phi(_, branches, _) => {
                    pending.extend(branches.iter().map(|branch| branch.value_key))
                }
                Binding::LoopPhi(phi) => pending.extend(phi.branches.iter()),
                Binding::AssignToAttribute(..) | Binding::AssignToSubscript(..)
                    if let Key::FacetAssign(root) = key
                        && let Some(read) = self.read_target(*root) =>
                {
                    pending.push(read)
                }
                Binding::Delete(target)
                    if let Expr::Attribute(_) = &**target
                        && let Some((root, _)) = identifier_and_chain_prefix_for_expr(target)
                        && let Some(read) = self.read_target(ShortIdentifier::new(&root)) =>
                {
                    pending.push(read)
                }
                Binding::TypeAliasRef(alias)
                    if let Some(definition) = self.key_to_idx_hashed_opt(Hashed::new(
                        &Key::Definition(ShortIdentifier::from_text_range(
                            KeyTypeAlias::range_with(alias.key_type_alias, self),
                        )),
                    )) =>
                {
                    pending.push(definition)
                }
                Binding::ClassDef(class, _)
                    if matches!(key, Key::ComputedRead(_))
                        && let Some(definition) = self.key_to_idx_hashed_opt(Hashed::new(
                            &Key::Definition(self.idx_to_key(*class).0),
                        )) =>
                {
                    pending.push(definition)
                }
                // A definition, or the value computed in place of one for a name with no
                // definition, ends the walk. The other bindings here are never the value of a name.
                Binding::Forward(_)
                | Binding::PromoteForward(_)
                | Binding::ForwardToFirstUse(_)
                | Binding::AssignToAttribute(..)
                | Binding::AssignToSubscript(..)
                | Binding::Delete(_)
                | Binding::TypeAliasRef(_)
                | Binding::ClassDef(..)
                | Binding::Expr(..)
                | Binding::MultiTargetAssign(..)
                | Binding::TypeVar(..)
                | Binding::ParamSpec(..)
                | Binding::TypeVarTuple(..)
                | Binding::IterableValueLoop(..)
                | Binding::ContextValue(..)
                | Binding::UnpackedValue(..)
                | Binding::AnnotatedType(..)
                | Binding::AugAssign(..)
                | Binding::Global(..)
                | Binding::TypeParameter(..)
                | Binding::Function { .. }
                | Binding::Import(..)
                | Binding::PatternCapture(..)
                | Binding::PatternMatchMappingRest(..)
                | Binding::Module(..)
                | Binding::NameAssign(..)
                | Binding::TypeAlias(..)
                | Binding::ExceptionHandler(..)
                | Binding::LambdaParameter(..)
                | Binding::StaticLambdaParameter(..)
                | Binding::TypeLevelLambdaParameter(..)
                | Binding::FunctionParameter(..)
                | Binding::Sentinel(..)
                | Binding::Any(..)
                | Binding::Quantified(..)
                | Binding::ClassBodyUnknownName(..)
                | Binding::StmtExpr(..)
                | Binding::None
                | Binding::ReturnExplicit(..)
                | Binding::ReturnImplicit(..)
                | Binding::ReturnType(..)
                | Binding::IterableValueComprehension(..)
                | Binding::ContextExit(..)
                | Binding::SuperInstance(..)
                | Binding::PatternMatchMapping(..)
                | Binding::PatternMatchClassPositional(..)
                | Binding::PatternMatchClassKeyword(..)
                | Binding::ExceptionClass(..)
                | Binding::UsageLink(..)
                | Binding::Exhaustive(..)
                | Binding::SuppressedException(..)
                | Binding::BranchTest(..)
                | Binding::BranchEnd(..)
                | Binding::FunctoolsWrapperMutation(..) => {
                    debug_assert!(
                        matches!(
                            key,
                            Key::Definition(_)
                                | Key::Import(_)
                                | Key::ModuleAlias(_)
                                | Key::OverlayImport(_)
                                | Key::ImplicitGlobal(_)
                                | Key::Delete(_)
                                | Key::MutableCapture(_)
                                | Key::ComputedRead(_)
                        ),
                        "the walk ends only at a definition or at the value computed in place of one, not at {key:?}"
                    );
                    definitions.push(idx)
                }
            }
        }
        definitions.sort_by_key(|idx| {
            let range = self.idx_to_key(*idx).range();
            (range.start(), range.end(), *idx)
        });
        Some(definitions)
    }

    /// A listing of every name read of the module, in source order, with the definitions that
    /// reach it (`Bindings::reaching_definitions`), for tests. Reads that only builtins reach
    /// are left out.
    #[cfg(test)]
    pub(crate) fn debug_use_def(&self) -> String {
        let module = self.module();
        let pos = |idx: Idx<Key>| module.display_pos(self.idx_to_key(idx).range().start());
        let mut reads: Vec<ShortIdentifier> = self.reads().map(|(read, _)| read).collect();
        reads.sort_by_key(|read| read.range().start());
        let mut out = String::new();
        for read in reads {
            let describe = |idx: Idx<Key>| -> Option<String> {
                let at = pos(idx);
                let described = match (self.idx_to_key(idx), self.get(idx)) {
                    (Key::Import(_), Binding::Import(import))
                        if import.module == ModuleName::builtins() =>
                    {
                        return None;
                    }
                    (Key::Import(_) | Key::ModuleAlias(_) | Key::OverlayImport(_), _) => {
                        format!("import {at}")
                    }
                    (Key::Definition(_), Binding::FunctionParameter(_)) => {
                        format!("parameter {at}")
                    }
                    (Key::Definition(_), Binding::Import(_) | Binding::Module(..)) => {
                        format!("import {at}")
                    }
                    (Key::Definition(_), Binding::LambdaParameter(..)) => {
                        "lambda parameter".to_owned()
                    }
                    (Key::Definition(_), _) => at.to_string(),
                    (Key::Delete(_), _) => format!("del {at}"),
                    (Key::ImplicitGlobal(_), _) => "module attribute".to_owned(),
                    (Key::ComputedRead(_), _) | (Key::MutableCapture(_), Binding::Any(_)) => {
                        "no definition".to_owned()
                    }
                    (key, _) => module.display(key).to_string(),
                };
                Some(described)
            };
            let definitions: Vec<String> = self
                .reaching_definitions(read)
                .expect("a read of the module")
                .into_iter()
                .filter_map(describe)
                .collect();
            if definitions.is_empty() {
                continue;
            }
            out.push_str(&format!(
                "{} {}: {}\n",
                module.display_pos(read.range().start()),
                module.code_at(read.range()),
                definitions.join(", ")
            ));
        }
        out
    }
}
