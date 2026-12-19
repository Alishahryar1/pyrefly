/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::borrow::Cow;
use std::fmt;
use std::fmt::Display;
use std::mem;
use std::slice;
use std::sync::Arc;

use itertools::Either;
use itertools::Itertools;
use pyrefly_derive::TypeEq;
use pyrefly_derive::Visit;
use pyrefly_derive::VisitMut;
use pyrefly_util::assert_bytes;
use pyrefly_util::display::DisplayWith;
use pyrefly_util::display::Fmt;
use pyrefly_util::visit::Visit;
use pyrefly_util::visit::VisitMut;
use ruff_python_ast::name::Name;
use starlark_map::Hashed;
use starlark_map::small_map::SmallMap;
use starlark_map::small_set::SmallSet;
use starlark_map::smallmap;
use vec1::Vec1;

use crate::display::TypeDisplayContext;
use crate::env::TypeEnv;
use crate::equality::TypeEq;
use crate::equality::TypeEqCtx;
use crate::facet::FacetKind;
use crate::quantified::TypeVarLike;
use crate::type_var::RestrictionKind;
use crate::type_var::TypeVar;
use crate::types::AnyStyle;
use crate::types::Type;

assert_bytes!(TypeInfo, 40);

/// The style of a phi.
///
/// When present, the base may be used to simplify the result and to
/// eliminate narrows that we don't want included (e.g. any narrow of `Any`
/// should be dropped in flow merging).
#[derive(Clone, Debug)]
pub enum JoinStyle<T> {
    // A simple merge (including Anywhere lookup), there's no base flow to compare against.
    SimpleMerge,
    // A merge where the name was already defined in the base flow, but was reassigned.
    ReassignmentOf(T),
    // A merge where the name was already defined in the base flow, and was only narrowed.
    NarrowOf(T),
}

impl<T> JoinStyle<T> {
    fn as_ref(&self) -> JoinStyle<&T> {
        match self {
            JoinStyle::SimpleMerge => JoinStyle::SimpleMerge,
            JoinStyle::ReassignmentOf(x) => JoinStyle::ReassignmentOf(x),
            JoinStyle::NarrowOf(x) => JoinStyle::NarrowOf(x),
        }
    }

    pub fn map<S>(&self, f: impl FnOnce(&T) -> S) -> JoinStyle<S> {
        match self {
            JoinStyle::SimpleMerge => JoinStyle::SimpleMerge,
            JoinStyle::ReassignmentOf(x) => JoinStyle::ReassignmentOf(f(x)),
            JoinStyle::NarrowOf(x) => JoinStyle::NarrowOf(f(x)),
        }
    }
}

/// The flow before a join that has one: its type info, and how to get the type that a facet has in
/// a type info that does not narrow the facet.
pub struct JoinBase<'a> {
    pub info: &'a TypeInfo,
    pub facet_ty: &'a dyn Fn(&TypeInfo, &Vec1<FacetKind>) -> Type,
}

impl JoinBase<'_> {
    /// The type of the facet at the end of `facets` in the base, which does not narrow it.
    fn unnarrowed(&self, facets: &Vec1<FacetKind>) -> Type {
        (self.facet_ty)(self.info, facets)
    }
}

/// The base of the join of the facets at one level of a facet tree: the base's narrows of them, if
/// any, and the base itself.
struct FacetsBase<'a> {
    narrowed: Option<NarrowedFacets>,
    flow: &'a JoinBase<'a>,
}

/// The base of the join of one facet: the base's narrow of it, if any, and the base itself.
struct FacetBase<'a> {
    narrowed: Option<NarrowedFacet>,
    flow: &'a JoinBase<'a>,
}

/// The facets of a join's base that its branches wrote (assigned or deleted) since the base. In a
/// join of narrows of the base (`JoinStyle::NarrowOf`), a written facet joins with the facets
/// below it as a reassignment of the base's facet, the way a reassigned name joins, and the other
/// facets join as narrows of the base's.
#[derive(Debug, Clone, Default)]
pub struct WrittenFacets {
    /// Whether every facet at this level was written.
    all: bool,
    /// Whether every index and key at this level was written, through a subscript whose index is
    /// not known.
    items: bool,
    facets: SmallMap<FacetKind, WrittenFacet>,
}

#[derive(Debug, Clone)]
enum WrittenFacet {
    /// The facet itself was written.
    Whole,
    /// Only facets below the facet were written.
    Below(WrittenFacets),
}

impl WrittenFacets {
    /// Record a write of the facet at the end of the chain `facets`.
    pub fn add(&mut self, facets: &Vec1<FacetKind>) {
        if let Some(written) = self.below_mut(&facets[..facets.len() - 1]) {
            written
                .facets
                .insert(facets.last().clone(), WrittenFacet::Whole);
        }
    }

    /// Record a write of every index and key of the facet at the end of the chain `prefix`, or of
    /// the base itself if `prefix` is empty.
    pub fn add_items(&mut self, prefix: &[FacetKind]) {
        if let Some(written) = self.below_mut(prefix) {
            written.items = true;
        }
    }

    /// Record a write of every facet of the base.
    pub fn add_all(&mut self) {
        self.all = true;
    }

    /// The writes below the facet at the end of the chain `prefix`, or `None` if a write of a facet
    /// on the chain covers them.
    fn below_mut(&mut self, prefix: &[FacetKind]) -> Option<&mut Self> {
        prefix.iter().try_fold(self, |written, facet| {
            match written
                .facets
                .entry(facet.clone())
                .or_insert_with(|| WrittenFacet::Below(Self::default()))
            {
                WrittenFacet::Whole => None,
                WrittenFacet::Below(below) => Some(below),
            }
        })
    }

    /// The style of the join of `facet`, given `style`, the style that the facets at this level
    /// join with, and the writes below `facet`.
    fn at<T>(&self, facet: &FacetKind, style: JoinStyle<T>) -> (JoinStyle<T>, Option<&Self>) {
        match (
            self.facets.get(facet),
            self.all || (self.items && facet.invalidate_on_unknown_assignment()),
        ) {
            (Some(WrittenFacet::Whole), _) | (_, true) => {
                let style = match style {
                    JoinStyle::NarrowOf(base) => JoinStyle::ReassignmentOf(base),
                    style => style,
                };
                (style, None)
            }
            (Some(WrittenFacet::Below(below)), false) => (style, Some(below)),
            (None, false) => (style, None),
        }
    }

    /// Whether the branches wrote `facet` or a facet below it.
    fn writes(&self, facet: &FacetKind) -> bool {
        self.all
            || (self.items && facet.invalidate_on_unknown_assignment())
            || self.facets.contains_key(facet)
    }
}

/// The `TypeInfo` datatype represents type information associated with a
/// name or expression in a control flow context.
///
/// This is distinct from `Type` because expressions and bound names can
/// track, in addition to the type of the top-level value, zero or more
/// facet narrows where we have access to additional control-flow-dependent
/// knowledge about how a chain of facet accesses will resolve.
///
/// For example:
///
/// ```python
/// x: Foo
/// if x.foo is not None x.foo.bar is None and x.baz is None:
///     # here, `x` is still `Foo` but we also can narrow
///     # `x.foo`, `x.foo.bar`, and `x.baz`.
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Visit, VisitMut, TypeEq)]
pub struct TypeInfo {
    ty: Type,
    facets: Option<NarrowedFacets>,
}

impl TypeInfo {
    pub fn of_ty(ty: Type) -> Self {
        Self { ty, facets: None }
    }

    pub fn with_ty(self, ty: Type) -> Self {
        Self {
            ty,
            facets: self.facets,
        }
    }

    pub fn map_ty(self, f: impl FnOnce(Type) -> Type) -> Self {
        Self {
            ty: f(self.ty),
            facets: self.facets,
        }
    }

    pub fn record_key_completion(&mut self, facets: &Vec1<FacetKind>, ty: Option<Type>) {
        if let Some((facet, rest)) = facets.as_slice().split_first() {
            let narrowed = self.facets.get_or_insert_with(NarrowedFacets::default);
            narrowed.ensure_completion_path(facet, rest, ty);
        }
    }

    /// Record that the facet chain `facets` is known to be present, without a narrowed value.
    pub fn record_present(&mut self, facets: &Vec1<FacetKind>) {
        self.facets
            .get_or_insert_with(NarrowedFacets::default)
            .record_present(facets);
    }

    pub fn type_at_facet(&self, facet: &FacetKind) -> Option<&Type> {
        match self.get_at_facet(facet) {
            None | Some(NarrowedFacet::WithoutRoot { .. }) => None,
            Some(NarrowedFacet::Leaf(ty)) | Some(NarrowedFacet::WithRoot(ty, _)) => Some(ty),
        }
    }

    /// Whether `facet` has a presence marker but no narrowed value of its own.
    ///
    /// Value narrows also imply presence, but callers should use the stored value directly instead
    /// of recomputing with presence-specific rules.
    pub fn has_value_less_presence(&self, facet: &FacetKind) -> bool {
        matches!(
            self.get_at_facet(facet),
            Some(NarrowedFacet::WithoutRoot { present: true, .. })
        )
    }

    pub fn at_facet(&self, facet: &FacetKind, fallback: impl Fn() -> Type) -> Self {
        match self.get_at_facet(facet) {
            None => TypeInfo::of_ty(fallback()),
            Some(NarrowedFacet::Leaf(ty)) => Self::of_ty(ty.clone()),
            Some(NarrowedFacet::WithoutRoot { facets, .. }) => Self {
                ty: fallback(),
                facets: Some(facets.clone()),
            },
            Some(NarrowedFacet::WithRoot(ty, narrowed_facets)) => Self {
                ty: ty.clone(),
                facets: Some(narrowed_facets.clone()),
            },
        }
    }

    pub fn with_narrow(&self, facets: &Vec1<FacetKind>, ty: Type) -> Self {
        let mut type_info = self.clone();
        type_info.add_narrow(facets, ty);
        type_info
    }

    /// Join zero or more `TypeInfo`s together:
    /// - We'll take the union of the top-level types
    /// - At facet chains where all branches narrow, take a union of the narrowed types.
    /// - Drop narrowing for facet chains where at least one branch does not narrow
    ///
    /// A branch whose type is `Never` holds on no execution, so it takes no part in the join: it
    /// would otherwise drop the facets that the other branches narrow. With no other branches, we
    /// get `Never` with no narrows.
    ///
    /// `written` holds the facets of the base that the branches wrote since it, if any.
    pub fn join(
        mut branches: Vec<Self>,
        union_types: &impl Fn(Vec<Type>) -> Type,
        is_subset_eq: &impl Fn(&Type, &Type) -> bool,
        env: &dyn TypeEnv,
        join_style: JoinStyle<JoinBase<'_>>,
        written: Option<&WrittenFacets>,
    ) -> Self {
        branches.retain(|branch| !branch.ty.is_never());
        match branches.len() {
            0 => Self::of_ty(Type::never()),
            1 => branches.pop().unwrap(),
            n => {
                let (tys, facets_branches): (Vec<Type>, Vec<Option<NarrowedFacets>>) = branches
                    .into_iter()
                    .map(|TypeInfo { ty, facets }| (ty, facets))
                    .unzip();
                // A join of narrows keeps an unchanged error-derived `Any` rather than adding
                // concrete alternatives to it. The joins of facets do not use this rule.
                let ty = match &join_style {
                    JoinStyle::NarrowOf(base)
                        if matches!(base.info.ty, Type::Any(style) if style.is_error())
                            && tys.iter().any(|ty| ty == &base.info.ty) =>
                    {
                        base.info.ty.clone()
                    }
                    _ => join_types(
                        tys,
                        union_types,
                        is_subset_eq,
                        env,
                        join_style.map(|base| base.info.ty.clone()),
                    ),
                };
                // In a join of narrows whose writes are known, a branch without facets lacks only
                // facets that the base can stand in for (see `NarrowedFacets::join`).
                let branches = if matches!(join_style, JoinStyle::NarrowOf(_)) && written.is_some()
                {
                    facets_branches
                        .into_iter()
                        .map(Option::unwrap_or_default)
                        .collect::<Vec<_>>()
                } else {
                    facets_branches.into_iter().flatten().collect::<Vec<_>>()
                };
                let facets = if branches.len() == n {
                    NarrowedFacets::join(
                        branches,
                        union_types,
                        is_subset_eq,
                        env,
                        join_style.as_ref().map(|base| FacetsBase {
                            narrowed: base.info.facets.clone(),
                            flow: base,
                        }),
                        written,
                        &[],
                    )
                } else {
                    // at least one branch had empty facets, we should drop facets from the join
                    None
                };
                Self { ty, facets }
            }
        }
    }

    /// Add a narrow to the TypeInfo. This is used for narrowing conditions, not assignment - it
    /// only adds a new narrow (possibly overwriting any preexisting narrow), without changing subtrees.
    fn add_narrow(&mut self, facets: &Vec1<FacetKind>, ty: Type) {
        if let Some((facet, more_facets)) = facets.split_first() {
            if let Some(narrowed_facets) = &mut self.facets {
                narrowed_facets.add_narrow(facet, more_facets, ty);
            } else {
                self.facets = Some(NarrowedFacets::of_narrow(facet.clone(), more_facets, ty));
            }
        } else {
            unreachable!(
                "We know the Vec1 will split. But the safe API, split_off_first, is not ref-based."
            )
        }
    }

    /// Update for an assignment. This is different from `add_narrow` for two reasons:
    /// - It invalidates any existing subtree at that facet chain in addition to narrowing.
    /// - There may not be a type available for the assignment (in which case we *just* invalidate)
    pub fn update_for_assignment(&mut self, facets: &Vec1<FacetKind>, ty: Option<Type>) {
        if let Some((facet, more_facets)) = facets.split_first() {
            if let Some(narrowed_facets) = &mut self.facets {
                // If there might be an existing narrow, we need to recurse down the chain of facets and update.
                narrowed_facets.update_for_assignment(facet, more_facets, ty);
            } else if let Some(ty) = ty {
                // If there is no existing narrow and a Type is available, we should create a narrow.
                self.facets = Some(NarrowedFacets::of_narrow(facet.clone(), more_facets, ty));
            } // ... else we have no type nor an existing narrow, nothing to do
        } else {
            unreachable!(
                "We know the Vec1 will split. But the safe API, split_off_first, is not ref-based."
            )
        }
    }

    /// When we assign to a facet chain containing an unknown index, we don't know which index changed
    /// and have to invalidate all of them.
    pub fn invalidate_all_indexes_for_assignment(&mut self, facets: &[FacetKind]) {
        if let Some(narrowed_facets) = &mut self.facets {
            narrowed_facets.clear_index_narrows(facets);
        }
    }

    /// Return the known narrowings for dictionary-style key facets at the provided prefix.
    ///
    /// The `prefix` is the sequence of facets (attributes, indexes, and keys) that identify the
    /// container whose keys we are interested in. When the prefix is empty, this inspects the
    /// top-level facets on the `TypeInfo` itself.
    pub fn key_facets_at(&self, prefix: &[FacetKind]) -> Vec<(String, Option<Type>)> {
        fn collect_keys(facets: &NarrowedFacets) -> Vec<(String, Option<Type>)> {
            facets
                .iter()
                .filter_map(|(facet, narrowed)| {
                    if let FacetKind::Key(key) = facet {
                        let ty = match narrowed {
                            NarrowedFacet::Leaf(ty) => Some(ty.clone()),
                            NarrowedFacet::WithRoot(ty, _) => Some(ty.clone()),
                            NarrowedFacet::WithoutRoot { completion_ty, .. } => {
                                completion_ty.clone()
                            }
                        };
                        Some((key.clone(), ty))
                    } else {
                        None
                    }
                })
                .collect()
        }

        fn descend<'a>(
            mut current: &'a NarrowedFacets,
            prefix: &[FacetKind],
        ) -> Option<&'a NarrowedFacets> {
            for facet in prefix {
                let narrowed = current.get(facet)?;
                match narrowed {
                    NarrowedFacet::Leaf(_) => return None,
                    NarrowedFacet::WithRoot(_, nested) => {
                        current = nested;
                    }
                    NarrowedFacet::WithoutRoot { facets, .. } => {
                        current = facets;
                    }
                }
            }
            Some(current)
        }

        match &self.facets {
            Some(facets) => {
                if prefix.is_empty() {
                    collect_keys(facets)
                } else if let Some(target) = descend(facets, prefix) {
                    collect_keys(target)
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        }
    }

    /// Returns true if this TypeInfo has any facet narrows.
    pub fn has_facets(&self) -> bool {
        self.facets.is_some()
    }

    pub fn ty(&self) -> &Type {
        &self.ty
    }

    pub fn into_ty(self) -> Type {
        self.ty
    }

    pub fn arc_clone(self: Arc<Self>) -> Self {
        Arc::unwrap_or_clone(self)
    }

    /// Visit the types that are new in this `TypeInfo`: its type, and the facets in the layers that
    /// were created since the facets it starts from were sealed (see `TypeInfo::seal`).
    pub fn visit_fresh<'a>(&'a self, f: &mut dyn FnMut(&'a Type)) {
        f(&self.ty);
        if let Some(facets) = &self.facets {
            facets.visit_fresh(f);
        }
    }

    /// Like `visit_fresh`, mutably.
    pub fn visit_fresh_mut(&mut self, f: &mut dyn FnMut(&mut Type)) {
        f(&mut self.ty);
        if let Some(facets) = &mut self.facets {
            facets.visit_fresh_mut(f);
        }
    }

    /// Deep-force the types of this `TypeInfo` with `force` and seal them (see `TypeInfo::seal`).
    /// `force` must replace every `Var`, as `Solver::force_mut` does, so forcing a type again leaves
    /// it unchanged. Layers of facets forced this way are shared, not copied and forced again.
    pub fn force_and_seal(&mut self, force: &mut dyn FnMut(&mut Type)) {
        force(&mut self.ty);
        if let Some(facets) = &mut self.facets {
            facets.force_and_seal(force);
        }
    }

    /// Record that the types that `visit_fresh` visits have been processed for an answer: pinned,
    /// expanded and sanitized. A `TypeInfo` that starts from this one visits only what it adds.
    pub fn seal(&mut self) {
        if let Some(facets) = &mut self.facets {
            facets.seal();
        }
    }

    /// Whether a join can keep this field, including a nested narrowing without a root type.
    pub fn has_facet(&self, facet: &FacetKind) -> bool {
        self.get_at_facet(facet).is_some()
    }

    fn get_at_facet(&self, facet: &FacetKind) -> Option<&NarrowedFacet> {
        if let Some(narrowed_facets) = &self.facets {
            narrowed_facets.get(facet)
        } else {
            None
        }
    }

    /// Top-level attribute facets that store a narrowed value.
    pub fn narrowed_attribute_types(&self) -> Vec<(&Name, &Type)> {
        let Some(facets) = &self.facets else {
            return Vec::new();
        };
        facets
            .iter()
            .filter_map(|(kind, _)| match kind {
                FacetKind::Attribute(name) => self.type_at_facet(kind).map(|ty| (name, ty)),
                _ => None,
            })
            .collect()
    }

    /// `ctx` must have been created from every type in this `TypeInfo`.
    pub fn display_with_context<'a>(
        &'a self,
        ctx: &'a TypeDisplayContext<'a>,
    ) -> impl Display + 'a {
        Fmt(move |f| {
            write!(f, "{}", ctx.display(self.ty()))?;
            if let Some(facets) = &self.facets
                && facets.has_displayable_content()
            {
                write!(f, " (")?;
                facets.fmt_with_prefix(&mut Vec::new(), ctx, f)?;
                write!(f, ")")?;
            }
            Ok(())
        })
    }
}

impl<'e> DisplayWith<dyn TypeEnv + 'e> for TypeInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, env: &(dyn TypeEnv + 'e)) -> fmt::Result {
        let mut types = Vec::new();
        self.visit(&mut |ty| types.push(ty));
        let ctx = TypeDisplayContext::new(env, &types);
        self.display_with_context(&ctx).fmt(f)
    }
}

/// The facets one level down.
///
/// A narrow or a write of one facet of a value starts from the facets of the value before it, and
/// every binding's answer holds its own facets. To keep that cheap when a value has many facets,
/// the facets are a chain of layers: a narrow or write of a facet adds a layer that holds only the
/// facets it changes, on top of the layers it starts from, which it shares. A chain with few facets
/// is kept in one layer.
///
/// When a chain is sealed and its top layer has at least [MIN_COMPACTED_DEPTH] layers below it, the
/// top layers of the chain are merged into one while the layer below them has at most twice as many
/// entries as they do together. Layers are never changed once shared, so a merge makes a new sealed
/// layer. It is made once, by the answer that holds the chain, and every later version shares it. A
/// chain that would still get deeper than [MAX_FACET_LAYERS], such as a long run of unsealed
/// layers, is flattened into one layer.
///
/// Consider a chain in which every layer was sealed before the layer above it was added. Each of
/// its layers other than the top one that has at least [MIN_COMPACTED_DEPTH] layers below it has
/// fewer than half as many entries as the layer below it: it is either a merged layer, or a layer
/// that the merge rule left alone. So apart from its lowest [MIN_COMPACTED_DEPTH] layers, which can
/// have any sizes, the chain has fewer than `log2(F) + 2` layers, where `F` is the number of facets
/// that its layers change. Suppose further that no layer removes or replaces a facet that a layer
/// below it has, and that no version gets more than one layer added on top of it. A merge then puts
/// each entry of a lower layer into a layer at least 1.5 times as large, and each entry of the top
/// layer into another layer only once. So apart from the copies made while the chain has at most
/// [SMALL_FACETS] facets or when it is flattened, every entry is copied at most `1 + log1.5(F)`
/// times. A version that gets several layers added on top of it, as at a branch, was merged once,
/// before any of them.
///
/// A layer is sealed once the types in it, including the nested facets of its entries, have been
/// processed as part of an answer (see `TypeInfo::seal`): `TypeInfo::visit_fresh` and
/// `TypeInfo::visit_fresh_mut` visit only the layers above the sealed ones, at every level of
/// nested facets, which are the ones a binding created. It is forced once they have been deep-forced
/// as part of an answer (see `TypeInfo::force_and_seal`), which leaves no `Var` in them.
#[derive(Clone)]
struct NarrowedFacets(Arc<FacetLayer>);

/// A chain with at most this many facets is kept in one layer.
const SMALL_FACETS: usize = 16;

/// A chain is flattened into one layer before it gets deeper than this.
const MAX_FACET_LAYERS: u32 = 32;

/// A sealed chain with fewer layers below its top one than this is not compacted, so that the
/// small layers of short chains are merged a few at a time rather than at almost every change.
const MIN_COMPACTED_DEPTH: u32 = 8;

/// What a layer does to one facet.
#[derive(Clone, Debug)]
enum LayerEntry {
    /// Set the facet, keeping its place if a layer below has it.
    Set(NarrowedFacet),
    /// Remove the facet that a layer below has, then set it again after the facets that remain.
    /// Boxed, since it is rare, so that an entry is no larger than a `NarrowedFacet`.
    Moved(Box<NarrowedFacet>),
    /// Remove the facet that a layer below has.
    Removed,
}

assert_bytes!(NarrowedFacet, 48);
assert_bytes!(LayerEntry, 48);

impl LayerEntry {
    fn value(&self) -> Option<&NarrowedFacet> {
        match self {
            Self::Set(value) => Some(value),
            Self::Moved(value) => Some(value),
            Self::Removed => None,
        }
    }

    fn value_mut(&mut self) -> Option<&mut NarrowedFacet> {
        match self {
            Self::Set(value) => Some(value),
            Self::Moved(value) => Some(value),
            Self::Removed => None,
        }
    }
}

/// How far the types in a layer have been processed. A layer's state is never ahead of the state
/// of the layer below it, so a walk that stops at the first sealed or forced layer has seen every
/// layer that is not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LayerState {
    /// The layer can still be changed in place.
    Fresh,
    /// The types have been processed as part of an answer.
    Sealed,
    /// The types have been deep-forced as part of an answer, so they have no `Var`.
    Forced,
}

#[derive(Clone)]
struct FacetLayer {
    /// The facets this layer changes. The facets it sets, and does not keep in place, come after
    /// the facets below in this order.
    own: SmallMap<FacetKind, LayerEntry>,
    /// The layer below, if any.
    below: Option<NarrowedFacets>,
    /// The number of layers below.
    depth: u32,
    /// The number of facets in this layer and the layers below.
    len: usize,
    /// How far the types in this layer have been processed.
    state: LayerState,
}

impl FacetLayer {
    fn is_sealed(&self) -> bool {
        self.state >= LayerState::Sealed
    }
}

impl Default for NarrowedFacets {
    fn default() -> Self {
        Self::of_entries(SmallMap::new())
    }
}

impl fmt::Debug for NarrowedFacets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entries: SmallMap<_, _> = self.iter().collect();
        f.debug_tuple("NarrowedFacets").field(&entries).finish()
    }
}

impl PartialEq for NarrowedFacets {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
            || (self.len() == other.len()
                && self
                    .iter()
                    .all(|(facet, value)| other.get(facet) == Some(value)))
    }
}

impl Eq for NarrowedFacets {}

/// Like `PartialEq`, ignores the order of the facets, which follows the order in which the bindings
/// that narrow them are solved and depends on how the layers were built.
impl TypeEq for NarrowedFacets {
    fn type_eq(&self, other: &Self, ctx: &mut TypeEqCtx) -> bool {
        self.len() == other.len()
            && self.iter().all(|(facet, value)| {
                other
                    .get(facet)
                    .is_some_and(|other_value| value.type_eq(other_value, ctx))
            })
    }
}

impl NarrowedFacets {
    /// A single unsealed layer with `entries`.
    fn of_entries(entries: SmallMap<FacetKind, NarrowedFacet>) -> Self {
        Self(Arc::new(FacetLayer {
            len: entries.len(),
            own: entries
                .into_iter()
                .map(|(k, v)| (k, LayerEntry::Set(v)))
                .collect(),
            below: None,
            depth: 0,
            state: LayerState::Fresh,
        }))
    }

    fn len(&self) -> usize {
        self.0.len
    }

    fn is_empty(&self) -> bool {
        self.0.len == 0
    }

    fn get(&self, facet: &FacetKind) -> Option<&NarrowedFacet> {
        self.get_hashed(Hashed::new(facet))
    }

    fn get_hashed(&self, facet: Hashed<&FacetKind>) -> Option<&NarrowedFacet> {
        let mut layer = &self.0;
        loop {
            if let Some(entry) = layer.own.get_hashed(facet) {
                return entry.value();
            }
            layer = &layer.below.as_ref()?.0;
        }
    }

    /// The facets, in the order they were added. A facet that was removed and added again comes
    /// after the facets that were not removed since it was added.
    fn iter(&self) -> impl Iterator<Item = (&FacetKind, &NarrowedFacet)> {
        if self.0.below.is_none() {
            return Either::Left(
                self.0
                    .own
                    .iter()
                    .filter_map(|(facet, entry)| Some((facet, entry.value()?))),
            );
        }
        let mut layers = Vec::with_capacity(self.0.depth as usize + 1);
        let mut layer = Some(self);
        while let Some(facets) = layer {
            layers.push(&facets.0);
            layer = facets.0.below.as_ref();
        }
        let mut merged: SmallMap<&FacetKind, &NarrowedFacet> = SmallMap::with_capacity(self.len());
        for layer in layers.into_iter().rev() {
            for (facet, entry) in layer.own.iter_hashed() {
                match entry {
                    LayerEntry::Set(value) => {
                        merged.insert_hashed(facet, value);
                    }
                    LayerEntry::Moved(value) => {
                        merged.shift_remove_hashed(facet);
                        merged.insert_hashed(facet, value);
                    }
                    LayerEntry::Removed => {
                        merged.shift_remove_hashed(facet);
                    }
                }
            }
        }
        Either::Right(merged.into_iter())
    }

    /// The layers of this chain above `base`, which must be a layer of it, or all of them if
    /// `base` is `None`, merged into one layer on top of `base`, with `state`, which must not be ahead
    /// of the state of any of the merged layers.
    fn merged(&self, base: Option<&Self>, state: LayerState) -> Self {
        let is_base = |facets: &Self| base.is_some_and(|base| Arc::ptr_eq(&facets.0, &base.0));
        let mut layers = Vec::with_capacity(self.0.depth as usize + 1);
        let mut layer = Some(self);
        while let Some(facets) = layer
            && !is_base(facets)
        {
            layers.push(&facets.0);
            layer = facets.0.below.as_ref();
        }
        let base_has =
            |facet: Hashed<&FacetKind>| base.is_some_and(|base| base.get_hashed(facet).is_some());
        let entries = layers.iter().map(|layer| layer.own.len()).sum::<usize>();
        let mut own: SmallMap<FacetKind, LayerEntry> =
            SmallMap::with_capacity(entries.min(self.len()));
        let only_sets = layers.iter().all(|layer| {
            layer
                .own
                .values()
                .all(|entry| matches!(entry, LayerEntry::Set(_)))
        });
        if only_sets {
            // Without moves or removals, every facet keeps the place of its lowest entry.
            for layer in layers.into_iter().rev() {
                for (facet, entry) in layer.own.iter_hashed() {
                    match own.get_mut_hashed(facet) {
                        Some(old) => *old = entry.clone(),
                        None => {
                            own.insert_hashed(facet.cloned(), entry.clone());
                        }
                    }
                }
            }
        } else {
            // The merged entries in order, and the place of the latest entry of each facet. An
            // entry that moves to the end or is dropped leaves a hole instead of shifting the
            // entries after it, so the merge is linear in the entries of the merged layers.
            let mut merged: Vec<Option<(Hashed<&FacetKind>, LayerEntry)>> =
                Vec::with_capacity(entries);
            let mut places: SmallMap<&FacetKind, usize> = SmallMap::with_capacity(entries);
            for layer in layers.into_iter().rev() {
                for (facet, entry) in layer.own.iter_hashed() {
                    let place = places
                        .get_hashed(facet)
                        .copied()
                        .filter(|place| merged[*place].is_some());
                    let current = place.and_then(|place| Some(&mut merged[place].as_mut()?.1));
                    let new = match (entry, current) {
                        (LayerEntry::Set(value), Some(LayerEntry::Set(old))) => {
                            *old = value.clone();
                            continue;
                        }
                        (LayerEntry::Set(value), Some(LayerEntry::Moved(old))) => {
                            **old = value.clone();
                            continue;
                        }
                        // Within the merged layers, a facet that a lower one removed is set again
                        // after the others.
                        (LayerEntry::Set(value), Some(LayerEntry::Removed)) => {
                            Some(LayerEntry::Moved(Box::new(value.clone())))
                        }
                        (LayerEntry::Set(_), None) => Some(entry.clone()),
                        (LayerEntry::Moved(value), _) if base_has(facet) => {
                            Some(LayerEntry::Moved(value.clone()))
                        }
                        (LayerEntry::Moved(value), _) => Some(LayerEntry::Set((**value).clone())),
                        (LayerEntry::Removed, Some(current)) if base_has(facet) => {
                            *current = LayerEntry::Removed;
                            continue;
                        }
                        (LayerEntry::Removed, None) if base_has(facet) => Some(LayerEntry::Removed),
                        (LayerEntry::Removed, _) => None,
                    };
                    if let Some(place) = place {
                        merged[place] = None;
                    }
                    if let Some(new) = new {
                        places.insert_hashed(facet, merged.len());
                        merged.push(Some((facet, new)));
                    }
                }
            }
            for (facet, entry) in merged.into_iter().flatten() {
                own.insert_hashed_unique_unchecked(facet.cloned(), entry);
            }
        }
        Self(Arc::new(FacetLayer {
            own,
            depth: base.map_or(0, |base| base.0.depth + 1),
            len: self.len(),
            below: base.cloned(),
            state,
        }))
    }

    /// Merge the top layers of this chain as described on [NarrowedFacets].
    fn compact(&mut self) {
        if !self.0.is_sealed() || self.0.depth < MIN_COMPACTED_DEPTH {
            return;
        }
        let mut entries = self.0.own.len();
        let mut base = self.0.below.as_ref();
        let mut merges = 0;
        while let Some(below) = base
            && below.0.own.len() <= 2 * entries
        {
            entries += below.0.own.len();
            base = below.0.below.as_ref();
            merges += 1;
        }
        if merges > 0 {
            *self = self.merged(base, self.0.state);
        }
    }

    /// A layer that a change can be made in: the top layer if it is unsealed and not shared, or else
    /// a new one, on top of this chain or of a flattened copy of it.
    fn top_mut(&mut self) -> &mut FacetLayer {
        let reuse = !self.0.is_sealed() && Arc::get_mut(&mut self.0).is_some();
        if !reuse {
            let len = self.len();
            *self = if len <= SMALL_FACETS && self.0.below.is_none() {
                let mut layer = (*self.0).clone();
                layer.state = LayerState::Fresh;
                Self(Arc::new(layer))
            } else if len <= SMALL_FACETS {
                self.merged(None, LayerState::Fresh)
            } else {
                let below = if self.0.depth + 1 >= MAX_FACET_LAYERS {
                    self.merged(None, self.0.state)
                } else {
                    self.clone()
                };
                Self(Arc::new(FacetLayer {
                    own: SmallMap::new(),
                    depth: below.0.depth + 1,
                    len,
                    below: Some(below),
                    state: LayerState::Fresh,
                }))
            };
        }
        Arc::get_mut(&mut self.0).expect("the top layer is not shared")
    }

    /// Change the entry of `facet` to what `update` returns given its current entry, if any. Every
    /// change to the facets goes through here.
    fn update(
        &mut self,
        facet: &FacetKind,
        update: impl FnOnce(Option<NarrowedFacet>) -> Option<NarrowedFacet>,
    ) {
        // When the top layer can be changed in place and holds the entry, take the entry out of it
        // rather than copy it, so that the entry's nested facets are not shared with a copy and can
        // change in place too. The layer holds a removal until the new entry replaces it.
        let taken = match Arc::get_mut(&mut self.0) {
            Some(layer) if !layer.is_sealed() => layer
                .own
                .get_mut(facet)
                .map(|entry| mem::replace(entry, LayerEntry::Removed)),
            _ => None,
        };
        // Whether a new entry goes after the facets below even if a layer below has the facet:
        // this layer moved it, or removed it and sets it again.
        let (current, moved) = match taken {
            Some(LayerEntry::Set(value)) => (Some(value), false),
            Some(LayerEntry::Moved(value)) => (Some(*value), true),
            Some(LayerEntry::Removed) => (None, true),
            None => (self.get(facet).cloned(), false),
        };
        let existed = current.is_some();
        let new = update(current);
        if !existed && new.is_none() {
            return;
        }
        let exists = new.is_some();
        let layer = self.top_mut();
        let below_has = layer
            .below
            .as_ref()
            .is_some_and(|below| below.get(facet).is_some());
        match new {
            Some(value) => {
                let entry = if moved {
                    LayerEntry::Moved(Box::new(value))
                } else {
                    LayerEntry::Set(value)
                };
                // A facet that did not exist goes after the others, even if this layer removed it.
                if !existed {
                    layer.own.shift_remove(facet);
                }
                layer.own.insert(facet.clone(), entry);
            }
            None if below_has => {
                layer.own.insert(facet.clone(), LayerEntry::Removed);
            }
            None => {
                layer.own.shift_remove(facet);
            }
        }
        layer.len = layer.len + usize::from(exists) - usize::from(existed);
    }

    /// Mark the layers created since the last seal as processed, together with the nested facets of
    /// their entries. Only sealed layers lie below a sealed layer, so the unsealed layers are sealed
    /// from the bottom up, and none of them is sealed if one of them is shared. Then compact the
    /// chain, so that every version that starts from it shares the merged layers.
    fn seal(&mut self) {
        self.seal_layers();
        self.compact();
    }

    /// The walk of `seal`, without compacting the chains below the top one.
    fn seal_layers(&mut self) {
        if self.0.is_sealed() {
            return;
        }
        let Some(layer) = Arc::get_mut(&mut self.0) else {
            return;
        };
        if let Some(below) = &mut layer.below {
            below.seal_layers();
            if !below.0.is_sealed() {
                return;
            }
        }
        for entry in layer.own.values_mut().filter_map(LayerEntry::value_mut) {
            entry.seal();
        }
        layer.state = LayerState::Sealed;
    }

    /// Deep-force the types in the layers above the forced ones, and in the same way the nested
    /// facets of their entries, then mark those layers forced. The walk stops at the first forced
    /// layer, since only forced layers lie below it. A layer that is shared, with another answer or
    /// with a sealed chain that was not forced, is copied before it is forced, so a layer is only
    /// marked forced once its own types have been forced; the forced layers below it stay shared.
    /// Then compact the chain, as `seal` does.
    fn force_and_seal(&mut self, force: &mut dyn FnMut(&mut Type)) {
        self.force_and_seal_layers(force);
        self.compact();
    }

    /// The walk of `force_and_seal`, without compacting the chains below the top one.
    fn force_and_seal_layers(&mut self, force: &mut dyn FnMut(&mut Type)) {
        if self.0.state == LayerState::Forced {
            return;
        }
        let layer = Arc::make_mut(&mut self.0);
        for entry in layer.own.values_mut().filter_map(LayerEntry::value_mut) {
            entry.force_and_seal(force);
        }
        if let Some(below) = &mut layer.below {
            below.force_and_seal_layers(force);
        }
        layer.state = LayerState::Forced;
    }

    /// Visit the types in the layers above the sealed ones, and in the same way the nested facets of
    /// their entries.
    fn visit_fresh<'a>(&'a self, f: &mut dyn FnMut(&'a Type)) {
        let mut layer = Some(self);
        while let Some(facets) = layer
            && !facets.0.is_sealed()
        {
            for entry in facets.0.own.values().filter_map(LayerEntry::value) {
                entry.visit_fresh(f);
            }
            layer = facets.0.below.as_ref();
        }
    }

    /// Like `visit_fresh`, mutably.
    fn visit_fresh_mut(&mut self, f: &mut dyn FnMut(&mut Type)) {
        if self.0.is_sealed() {
            return;
        }
        let layer = Arc::make_mut(&mut self.0);
        for entry in layer.own.values_mut().filter_map(LayerEntry::value_mut) {
            entry.visit_fresh_mut(f);
        }
        if let Some(below) = &mut layer.below {
            below.visit_fresh_mut(f);
        }
    }

    /// Returns true if this facets structure has any content that would be displayed.
    /// Empty `WithoutRoot` entries don't contribute to display output.
    fn has_displayable_content(&self) -> bool {
        self.iter().any(|(_, value)| match value {
            NarrowedFacet::Leaf(_) | NarrowedFacet::WithRoot(_, _) => true,
            NarrowedFacet::WithoutRoot { facets, .. } => facets.has_displayable_content(),
        })
    }

    fn add_narrow(&mut self, facet: &FacetKind, more_facets: &[FacetKind], ty: Type) {
        self.update(facet, |current| {
            Some(match current {
                Some(narrowed_facet) => narrowed_facet.with_narrow(more_facets, ty),
                None => NarrowedFacet::new(more_facets, ty),
            })
        });
    }

    fn record_present(&mut self, facets: &Vec1<FacetKind>) {
        let Some((facet, rest)) = facets.split_first() else {
            unreachable!("facets is non-empty");
        };
        self.record_present_at(facet, rest);
    }

    fn record_present_at(&mut self, facet: &FacetKind, rest: &[FacetKind]) {
        self.update(facet, |current| {
            let narrowed_facet = current.unwrap_or(NarrowedFacet::WithoutRoot {
                completion_ty: None,
                facets: NarrowedFacets::default(),
                present: false,
            });
            Some(narrowed_facet.with_present(rest))
        });
    }

    fn clear_index_narrows(&mut self, facets: &[FacetKind]) {
        match facets {
            [] => {
                let cleared = self
                    .iter()
                    .filter(|(facet, _)| facet.invalidate_on_unknown_assignment())
                    .map(|(facet, _)| facet.clone())
                    .collect::<Vec<_>>();
                for facet in cleared {
                    self.update(&facet, |_| None);
                }
            }
            [facet, more_facets @ ..] => {
                if self.get(facet).is_some() {
                    self.update(facet, |current| {
                        current.map(|mut narrowed_facet| {
                            narrowed_facet.clear_index_narrows(more_facets);
                            narrowed_facet
                        })
                    })
                }
            }
        }
    }

    fn update_for_assignment(
        &mut self,
        facet: &FacetKind,
        more_facets: &[FacetKind],
        ty: Option<Type>,
    ) {
        match more_facets {
            [] => self.update(facet, |_| ty.map(|ty| NarrowedFacet::new(more_facets, ty))),
            [next_facet, remaining_facets @ ..] => {
                self.update(facet, |mut current| match current {
                    Some(narrowed_facet @ NarrowedFacet::Leaf(..)) => Some(match ty {
                        Some(ty) => narrowed_facet.with_narrow(more_facets, ty),
                        None => narrowed_facet,
                    }),
                    Some(
                        NarrowedFacet::WithoutRoot { ref mut facets, .. }
                        | NarrowedFacet::WithRoot(_, ref mut facets),
                    ) => {
                        facets.update_for_assignment(next_facet, remaining_facets, ty);
                        current
                    }
                    // There is no existing narrow and no narrow type, so do nothing.
                    None => ty.map(|ty| NarrowedFacet::new(more_facets, ty)),
                })
            }
        }
    }

    fn of_narrow(facet: FacetKind, more_facets: &[FacetKind], ty: Type) -> Self {
        Self::of_entries(smallmap! {facet => NarrowedFacet::new(more_facets, ty)})
    }

    fn ensure_completion_path(
        &mut self,
        facet: &FacetKind,
        rest: &[FacetKind],
        completion_ty: Option<Type>,
    ) {
        self.update(facet, |current| {
            let mut entry = current.unwrap_or(NarrowedFacet::WithoutRoot {
                completion_ty: None,
                facets: NarrowedFacets::default(),
                present: false,
            });
            match rest.split_first() {
                Some((next, tail)) => entry.ensure_completion_child(next, tail, completion_ty),
                None => entry.set_completion_ty(completion_ty),
            }
            Some(entry)
        });
    }

    /// The facets that `branches` may have changed since `base`, if every branch shares a layer
    /// with `base`: the facets that the layers of the branch and of `base` above that layer change,
    /// in the order the first branch changed them. Compaction can merge layers of `base` into the
    /// layers of a branch, so `base` itself need not be a layer of the branch.
    fn changed_since(branches: &[Self], base: &Self) -> Option<Vec<FacetKind>> {
        let mut base_layers = Vec::with_capacity(base.0.depth as usize + 1);
        let mut layer = Some(base);
        while let Some(facets) = layer {
            base_layers.push(facets);
            layer = facets.0.below.as_ref();
        }
        let mut changed: SmallSet<FacetKind> = SmallSet::new();
        for branch in branches {
            let mut layer = branch;
            let mut layers = Vec::new();
            let shared = loop {
                if let Some(shared) = base_layers
                    .iter()
                    .position(|base_layer| Arc::ptr_eq(&layer.0, &base_layer.0))
                {
                    break shared;
                }
                layers.push(layer);
                layer = layer.0.below.as_ref()?;
            };
            for layer in layers
                .into_iter()
                .rev()
                .chain(base_layers[..shared].iter().copied())
            {
                changed.extend(layer.0.own.keys().cloned());
            }
        }
        Some(changed.into_iter().collect())
    }

    fn join(
        mut branches: Vec<Self>,
        union_types: &impl Fn(Vec<Type>) -> Type,
        is_subset_eq: &impl Fn(&Type, &Type) -> bool,
        env: &dyn TypeEnv,
        join_style: JoinStyle<FacetsBase<'_>>,
        written: Option<&WrittenFacets>,
        prefix: &[FacetKind],
    ) -> Option<Self> {
        let n = branches.len();
        match n {
            0 => return None,
            1 => return branches.pop(),
            _ => {}
        }
        // In a join of narrows of a base whose writes are known, a branch that lacks a facet of the
        // base that no branch wrote holds the base's facet, since the branches only narrowed it. A
        // branch can lack it when its value comes from an answer that a cycle computed before the
        // facet was known, such as the first answer of a loop's head.
        let stand_in = match (&join_style, written) {
            (
                JoinStyle::NarrowOf(FacetsBase {
                    narrowed: Some(base),
                    ..
                }),
                Some(written),
            ) => Some((base, written)),
            _ => None,
        };
        // The join of `facet`. If a branch lacks it and the base cannot stand in for it, the join
        // drops it. In a join of narrows, a facet that every branch has as the base has it is the
        // base's, borrowed: no branch changed it, so it is not joined.
        let join_facet = |facet: &FacetKind| -> Option<Cow<NarrowedFacet>> {
            let stand_in_facet = stand_in.and_then(|(base, written)| {
                if written.writes(facet) {
                    None
                } else {
                    base.get(facet)
                }
            });
            let facet_branches = branches
                .iter()
                .map(|facets| facets.get(facet).or(stand_in_facet))
                .collect::<Option<Vec<_>>>()?;
            let base_facet = match &join_style {
                JoinStyle::NarrowOf(base) => base.narrowed.as_ref().and_then(|f| f.get(facet)),
                _ => None,
            };
            if let Some(base_facet) = base_facet
                && facet_branches.iter().all(|branch| *branch == base_facet)
            {
                return Some(Cow::Borrowed(base_facet));
            }
            let facet_style = join_style.map(|base| FacetBase {
                narrowed: base.narrowed.as_ref().and_then(|f| f.get(facet)).cloned(),
                flow: base.flow,
            });
            let (facet_style, written) = match written {
                Some(written) => written.at(facet, facet_style),
                None => (facet_style, None),
            };
            NarrowedFacet::join(
                facet_branches.into_iter().cloned().collect(),
                union_types,
                is_subset_eq,
                env,
                facet_style,
                written,
                Vec1::from_vec_push(prefix.to_vec(), facet.clone()),
            )
            .map(Cow::Owned)
        };
        // When every branch starts from the base's facets, the facets that no branch changed are the
        // base's in every branch, so only the changed ones need joining.
        if let JoinStyle::NarrowOf(FacetsBase {
            narrowed: Some(base),
            ..
        }) = &join_style
            && base.len() > SMALL_FACETS
            && let Some(changed) = Self::changed_since(&branches, base)
        {
            let mut result = base.clone();
            for facet in changed {
                // The result already has the base's facet, so writing it again would only copy it
                // into the result's top layer. The facets that the branches changed include every
                // facet of the base's layers that compaction merged into a branch.
                match join_facet(&facet) {
                    Some(Cow::Borrowed(_)) => {}
                    joined => result.update(&facet, |_| joined.map(Cow::into_owned)),
                }
            }
            return if result.is_empty() {
                None
            } else {
                Some(result)
            };
        }
        let first = &branches[0];
        let facets: SmallMap<_, _> = first
            .iter()
            .map(|(facet, _)| facet)
            .chain(stand_in.iter().flat_map(|(base, _)| {
                base.iter()
                    .map(|(facet, _)| facet)
                    .filter(|facet| first.get(facet).is_none())
            }))
            .filter_map(|facet| Some((facet.clone(), join_facet(facet)?.into_owned())))
            .collect();
        if facets.is_empty() {
            None
        } else {
            Some(Self::of_entries(facets))
        }
    }

    fn fmt_with_prefix(
        &self,
        prefix: &mut Vec<FacetKind>,
        ctx: &TypeDisplayContext,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        let mut first = true;
        for (facet, value) in self.iter() {
            // Skip WithoutRoot entries with no displayable content
            if matches!(value, NarrowedFacet::WithoutRoot { facets, .. } if !facets.has_displayable_content())
            {
                continue;
            }
            if first {
                first = false
            } else {
                write!(f, ", ")?;
            }
            match value {
                NarrowedFacet::Leaf(ty) => Self::fmt_type_with_label(prefix, facet, ty, ctx, f),
                NarrowedFacet::WithRoot(ty, facets) => {
                    Self::fmt_type_with_label(prefix, facet, ty, ctx, f)?;
                    if facets.has_displayable_content() {
                        write!(f, ", ")?;
                        facets.fmt_with_prefix_and_facet(prefix, facet, ctx, f)?;
                    }
                    Ok(())
                }
                NarrowedFacet::WithoutRoot { facets, .. } => {
                    facets.fmt_with_prefix_and_facet(prefix, facet, ctx, f)
                }
            }?;
        }
        Ok(())
    }

    fn fmt_with_prefix_and_facet<'a>(
        &self,
        prefix: &mut Vec<FacetKind>,
        facet: &'a FacetKind,
        ctx: &TypeDisplayContext,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        prefix.push(facet.clone());
        self.fmt_with_prefix(prefix, ctx, f)?;
        prefix.pop();
        Ok(())
    }

    fn fmt_type_with_label(
        prefix: &[FacetKind],
        facet: &FacetKind,
        ty: &Type,
        ctx: &TypeDisplayContext,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        write!(
            f,
            "_{}{}: {}",
            prefix.iter().join(""),
            facet,
            ctx.display(ty)
        )
    }
}

impl Visit<Type> for NarrowedFacets {
    fn recurse<'a>(&'a self, f: &mut dyn FnMut(&'a Type)) {
        for (_, value) in self.iter() {
            value.visit(f);
        }
    }
}

impl VisitMut<Type> for NarrowedFacets {
    fn recurse_mut(&mut self, f: &mut dyn FnMut(&mut Type)) {
        if self.0.below.is_some() {
            *self = self.merged(None, LayerState::Fresh);
        }
        let layer = Arc::make_mut(&mut self.0);
        layer.state = LayerState::Fresh;
        for value in layer.own.values_mut().filter_map(LayerEntry::value_mut) {
            value.visit_mut(f);
        }
    }
}

/// A `NarrowedFacet` represents a single facet within a tree of narrowed
/// facets. The facet itself may or may not be narrowed, and it may or
/// may not have any sub-facets (but at least one must be the case, or it
/// wouldn't be in the tree at all)
#[derive(Debug, Clone, Visit, VisitMut, PartialEq, Eq, TypeEq)]
enum NarrowedFacet {
    /// This facet is narrowed, and has no narrowed sub-facet (Leaf)
    Leaf(Type),
    /// This facet is narrowed, and has one or more narrowed sub-facet (WithRoot)
    WithRoot(Type, NarrowedFacets),
    /// This facet has no narrowed value, but carries auxiliary facet state.
    WithoutRoot {
        completion_ty: Option<Type>,
        facets: NarrowedFacets,
        present: bool,
    },
}

impl NarrowedFacet {
    fn new(facets: &[FacetKind], ty: Type) -> Self {
        match facets {
            [] => Self::Leaf(ty),
            [facet, more_facets @ ..] => Self::WithoutRoot {
                completion_ty: None,
                facets: NarrowedFacets::of_narrow((*facet).clone(), more_facets, ty),
                present: false,
            },
        }
    }

    fn with_present(self, facets: &[FacetKind]) -> Self {
        match facets {
            [] => match self {
                Self::WithoutRoot {
                    completion_ty,
                    facets,
                    ..
                } => Self::WithoutRoot {
                    completion_ty,
                    facets,
                    present: true,
                },
                Self::Leaf(_) | Self::WithRoot(_, _) => self,
            },
            [facet, more_facets @ ..] => match self {
                Self::WithRoot(root_ty, mut nested) => {
                    nested.record_present_at(facet, more_facets);
                    Self::WithRoot(root_ty, nested)
                }
                Self::WithoutRoot {
                    completion_ty,
                    mut facets,
                    present,
                } => {
                    facets.record_present_at(facet, more_facets);
                    Self::WithoutRoot {
                        completion_ty,
                        facets,
                        present,
                    }
                }
                Self::Leaf(root_ty) => {
                    let mut nested = NarrowedFacets::default();
                    nested.record_present_at(facet, more_facets);
                    Self::WithRoot(root_ty, nested)
                }
            },
        }
    }

    /// Deep-force this facet's own types, and the nested facets in their layers above the forced
    /// ones (see `NarrowedFacets::force_and_seal`).
    fn force_and_seal(&mut self, force: &mut dyn FnMut(&mut Type)) {
        match self {
            Self::Leaf(ty) => force(ty),
            Self::WithRoot(ty, facets) => {
                force(ty);
                facets.force_and_seal(force);
            }
            Self::WithoutRoot {
                completion_ty,
                facets,
                ..
            } => {
                if let Some(ty) = completion_ty {
                    force(ty);
                }
                facets.force_and_seal(force);
            }
        }
    }

    /// Seal the nested facets (see `NarrowedFacets::seal`).
    fn seal(&mut self) {
        match self {
            Self::Leaf(_) => {}
            Self::WithRoot(_, facets) | Self::WithoutRoot { facets, .. } => facets.seal(),
        }
    }

    /// Visit this facet's own types, and the nested facets in their layers above the sealed ones.
    fn visit_fresh<'a>(&'a self, f: &mut dyn FnMut(&'a Type)) {
        match self {
            Self::Leaf(ty) => f(ty),
            Self::WithRoot(ty, facets) => {
                f(ty);
                facets.visit_fresh(f);
            }
            Self::WithoutRoot {
                completion_ty,
                facets,
                ..
            } => {
                if let Some(ty) = completion_ty {
                    f(ty);
                }
                facets.visit_fresh(f);
            }
        }
    }

    /// Like `visit_fresh`, mutably.
    fn visit_fresh_mut(&mut self, f: &mut dyn FnMut(&mut Type)) {
        match self {
            Self::Leaf(ty) => f(ty),
            Self::WithRoot(ty, facets) => {
                f(ty);
                facets.visit_fresh_mut(f);
            }
            Self::WithoutRoot {
                completion_ty,
                facets,
                ..
            } => {
                if let Some(ty) = completion_ty {
                    f(ty);
                }
                facets.visit_fresh_mut(f);
            }
        }
    }

    fn implies_presence(&self) -> bool {
        matches!(
            self,
            Self::Leaf(_) | Self::WithRoot(..) | Self::WithoutRoot { present: true, .. }
        )
    }

    fn clear_index_narrows(&mut self, facets: &[FacetKind]) {
        match self {
            Self::Leaf(_) => {}
            Self::WithRoot(_, narrowed_facets)
            | Self::WithoutRoot {
                facets: narrowed_facets,
                ..
            } => narrowed_facets.clear_index_narrows(facets),
        }
    }

    fn with_narrow(self, facets: &[FacetKind], narrowed_ty: Type) -> Self {
        match facets {
            [] => match self {
                Self::Leaf(_) => Self::Leaf(narrowed_ty),
                Self::WithRoot(_, narrowed_facets)
                | Self::WithoutRoot {
                    facets: narrowed_facets,
                    ..
                } => Self::WithRoot(narrowed_ty, narrowed_facets),
            },
            [facet, more_facets @ ..] => match self {
                Self::Leaf(root_ty) => {
                    let narrowed_facets =
                        NarrowedFacets::of_narrow((*facet).clone(), more_facets, narrowed_ty);
                    Self::WithRoot(root_ty, narrowed_facets)
                }
                Self::WithoutRoot {
                    mut facets,
                    present,
                    ..
                } => {
                    facets.add_narrow(facet, more_facets, narrowed_ty);
                    Self::WithoutRoot {
                        completion_ty: None,
                        facets,
                        present,
                    }
                }
                Self::WithRoot(root_ty, mut narrowed_facets) => {
                    narrowed_facets.add_narrow(facet, more_facets, narrowed_ty);
                    Self::WithRoot(root_ty, narrowed_facets)
                }
            },
        }
    }

    fn set_completion_ty(&mut self, ty: Option<Type>) {
        if let NarrowedFacet::WithoutRoot { completion_ty, .. } = self {
            *completion_ty = ty;
        }
    }

    fn ensure_completion_child(
        &mut self,
        facet: &FacetKind,
        rest: &[FacetKind],
        completion_ty: Option<Type>,
    ) {
        match self {
            Self::Leaf(root_ty) => {
                let mut nested = NarrowedFacets::default();
                nested.ensure_completion_path(facet, rest, completion_ty);
                *self = Self::WithRoot(root_ty.clone(), nested);
            }
            Self::WithRoot(_, nested) => {
                nested.ensure_completion_path(facet, rest, completion_ty);
            }
            Self::WithoutRoot { facets, .. } => {
                facets.ensure_completion_path(facet, rest, completion_ty);
            }
        }
    }

    fn join(
        branches: Vec<Self>,
        union_types: &impl Fn(Vec<Type>) -> Type,
        is_subset_eq: &impl Fn(&Type, &Type) -> bool,
        env: &dyn TypeEnv,
        join_style: JoinStyle<FacetBase<'_>>,
        written: Option<&WrittenFacets>,
        path: Vec1<FacetKind>,
    ) -> Option<Self> {
        fn monadic_push_option<T>(acc: &mut Option<Vec<T>>, item: Option<T>) {
            match item {
                None => *acc = None,
                Some(item) => {
                    if let Some(acc) = acc {
                        acc.push(item)
                    }
                }
            }
        }
        let all_present = branches.iter().all(Self::implies_presence);
        let mut ty_branches = Some(Vec::with_capacity(branches.len()));
        let mut facets_branches = Some(Vec::with_capacity(branches.len()));
        for branch in branches {
            let (ty, facets) = match branch {
                Self::WithRoot(ty, facets) => (Some(ty), Some(facets)),
                Self::Leaf(ty) => (Some(ty), None),
                Self::WithoutRoot { facets, .. } => (None, Some(facets)),
            };
            monadic_push_option(&mut ty_branches, ty);
            monadic_push_option(&mut facets_branches, facets);
            if !all_present && matches!((&ty_branches, &facets_branches), (None, None)) {
                return None;
            }
        }
        let ty = ty_branches.map(|tys| {
            // Where the base does not narrow the facet, the facet's own type in the base is what
            // the branches narrowed, so the join simplifies against it as a join of a name does.
            let join_style = join_style.map(|base| match &base.narrowed {
                Some(NarrowedFacet::WithRoot(ty, _) | NarrowedFacet::Leaf(ty)) => ty.clone(),
                Some(NarrowedFacet::WithoutRoot { .. }) | None => base.flow.unnarrowed(&path),
            });
            join_types(tys, union_types, is_subset_eq, env, join_style)
        });
        let facets = facets_branches.and_then(|branches| {
            NarrowedFacets::join(
                branches,
                union_types,
                is_subset_eq,
                env,
                join_style.map(|base| FacetsBase {
                    narrowed: base.narrowed.as_ref().and_then(|facet| match facet {
                        NarrowedFacet::WithRoot(_, facets)
                        | NarrowedFacet::WithoutRoot { facets, .. } => Some(facets.clone()),
                        NarrowedFacet::Leaf(_) => None,
                    }),
                    flow: base.flow,
                }),
                written,
                &path,
            )
        });
        match (ty, facets) {
            (None, None) if all_present => Some(Self::WithoutRoot {
                completion_ty: None,
                facets: NarrowedFacets::default(),
                present: true,
            }),
            (None, None) => None,
            (Some(ty), None) => Some(Self::Leaf(ty)),
            (Some(ty), Some(facets)) => Some(Self::WithRoot(ty, facets)),
            (None, Some(facets)) => Some(Self::WithoutRoot {
                completion_ty: None,
                facets,
                present: all_present,
            }),
        }
    }
}

/// Join types. The result is typically a union, but if we have a base type available (which
/// occurs when the join is from control flow and there was a type before the branch), we
/// may be able to get a better result.
fn join_types(
    types: Vec<Type>,
    union_types: &impl Fn(Vec<Type>) -> Type,
    is_subset_eq: &impl Fn(&Type, &Type) -> bool,
    env: &dyn TypeEnv,
    join_style: JoinStyle<Type>,
) -> Type {
    match join_style {
        JoinStyle::SimpleMerge => union_types(dedup_compatible_type_vars(types, env)),
        JoinStyle::NarrowOf(base_ty) => {
            join_types_impl(types, base_ty, true, union_types, is_subset_eq, env)
        }
        JoinStyle::ReassignmentOf(base_ty) => {
            join_types_impl(types, base_ty, false, union_types, is_subset_eq, env)
        }
    }
}

/// Given a base flow type and a naive join of control flow branches, try to simplify
/// the join.
/// - If the base type is `Any`, and `Any` is still present in the join, just use `Any`.
///   This avoids creating union types like `Any | int` on gradual code that assigns or
///   narrows a gradually-typed variable. We only do this for explicit and implicit any;
///   `TypeInfo::join` handles unchanged error-derived Any in whole-name narrow-only joins.
/// - If the merge involves only narrows of base *and* the base type is a subset
///   of the resulting union, simplify the union. This would not be needed if we
///   had general union simplification, but it is useful today because:
///   - general union simplification is quadratic given our current architecture
///   - but this particular simplification is linear, since we have an initial guess
///   - the simplified join types are much more readable and performant downstream
fn join_types_impl(
    types: Vec<Type>,
    base_ty: Type,
    is_narrow: bool,
    union_types: &impl Fn(Vec<Type>) -> Type,
    is_subset_eq: &impl Fn(&Type, &Type) -> bool,
    env: &dyn TypeEnv,
) -> Type {
    if matches!(base_ty, Type::Any(AnyStyle::Explicit | AnyStyle::Implicit))
        && types.iter().any(|t| t.is_any())
    {
        base_ty
    } else if is_narrow && !base_ty.is_any() {
        // Check for the case where `base_ty` is directly in the merge before doing
        // a subset check. We do this to avoid the possibility of pinning a `Var` to
        // itself inside the join (which at one point caused a stack overflow).
        if types.iter().any(|t| t == &base_ty) {
            base_ty
        } else {
            let joined_ty = union_types(types);
            // If `base_ty` is a subset of a single member of the join, that member is at least
            // as precise, so keep the join. This matters when the subset check is vacuous:
            // `type[object]` is assignable to `type[C]` if `C` extends `Any`. It doesn't hold
            // for a join containing `Any`, which every type is a subset of.
            let within_one_member = || {
                !joined_ty.any(Type::is_any)
                    && match &joined_ty {
                        Type::Union(u) => u.members.iter().any(|ty| is_subset_eq(&base_ty, ty)),
                        _ => true,
                    }
            };
            // `Any` is a subset of every type, and every type is a subset of `Any`, so a member
            // that is `Any` on either side matches only `Any`: with `x: Unknown | None`, branches
            // that all narrow `x` to `Unknown` join to `Unknown`, not to the base.
            let is_subset = if base_ty.any(Type::is_any) || joined_ty.any(Type::is_any) {
                fn members(ty: &Type) -> &[Type] {
                    match ty {
                        Type::Union(u) => &u.members,
                        _ => slice::from_ref(ty),
                    }
                }
                members(&base_ty).iter().all(|base| {
                    members(&joined_ty).iter().any(|joined| {
                        if base.is_any() || joined.is_any() {
                            base.is_any() && joined.is_any()
                        } else {
                            is_subset_eq(base, joined)
                        }
                    })
                })
            } else {
                is_subset_eq(&base_ty, &joined_ty)
            };
            if is_subset && !within_one_member() {
                base_ty
            } else {
                joined_ty
            }
        }
    } else {
        union_types(dedup_compatible_type_vars(types, env))
    }
}

/// Deduplicate TypeVars that have the same short name, restriction, variance, and default.
/// When duplicates are found, the first TypeVar encountered is kept.
fn dedup_compatible_type_vars(mut types: Vec<Type>, env: &dyn TypeEnv) -> Vec<Type> {
    let mut seen_type_vars: Vec<TypeVar> = Vec::new();
    types.retain(|ty| {
        if let Type::TypeVar(tv) = ty {
            // Two declarations that both leave out a bound, a default or a variance agree on it
            // without solving it.
            if seen_type_vars.iter().any(|seen| {
                let (seen_decl, decl) = (seen.decl(), tv.decl());
                seen.name(env) == tv.name(env)
                    && (!(seen_decl.has_variance || decl.has_variance)
                        || seen.variance(env) == tv.variance(env))
                    && (seen_decl.restriction_kind == RestrictionKind::Unrestricted
                        && decl.restriction_kind == RestrictionKind::Unrestricted
                        || seen.restriction(env) == tv.restriction(env))
                    && (!(seen_decl.has_default || decl.has_default)
                        || seen.default(env) == tv.default(env))
            }) {
                return false;
            }
            seen_type_vars.push(*tv);
        }
        true
    });
    types
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pyrefly_util::display::DisplayWithCtx;
    use pyrefly_util::visit::Visit;
    use ruff_python_ast::name::Name;
    use starlark_map::small_map::SmallMap;
    use starlark_map::small_set::SmallSet;
    use vec1::Vec1;

    use crate::class::ClassType;
    use crate::display::tests::fake_class;
    use crate::equality::TypeEq;
    use crate::equality::TypeEqCtx;
    use crate::facet::FacetKind;
    use crate::test_type_env::TestTypeEnv;
    use crate::type_info::FacetLayer;
    use crate::type_info::JoinBase;
    use crate::type_info::JoinStyle;
    use crate::type_info::LayerEntry;
    use crate::type_info::LayerState;
    use crate::type_info::MAX_FACET_LAYERS;
    use crate::type_info::MIN_COMPACTED_DEPTH;
    use crate::type_info::NarrowedFacet;
    use crate::type_info::NarrowedFacets;
    use crate::type_info::SMALL_FACETS;
    use crate::type_info::TypeInfo;
    use crate::type_info::WrittenFacets;
    use crate::types::TArgs;
    use crate::types::Type;

    fn fake_class_type(env: &TestTypeEnv, class_name: &str) -> Type {
        Type::ClassType(ClassType::new(
            fake_class(env, class_name, "class_defs_module", 5),
            TArgs::default(),
        ))
    }

    #[test]
    fn test_type_eq_ignores_facet_order() {
        let env = TestTypeEnv::new();
        let x = || FacetKind::Attribute(Name::new_static("x"));
        let y = || FacetKind::Attribute(Name::new_static("y"));
        let z = || FacetKind::Attribute(Name::new_static("z"));
        let narrowed = |order: &[Vec1<FacetKind>]| {
            order.iter().fold(
                TypeInfo::of_ty(fake_class_type(&env, "Foo")),
                |info, facets| info.with_narrow(facets, fake_class_type(&env, "Bar")),
            )
        };
        let xy = Vec1::from_vec_push(vec![x()], y());
        let xz = Vec1::from_vec_push(vec![x()], z());
        let one = narrowed(&[Vec1::new(x()), Vec1::new(y()), xy.clone(), xz.clone()]);
        let other = narrowed(&[Vec1::new(y()), xz, Vec1::new(x()), xy]);
        assert_ne!(
            one.display_with(&env).to_string(),
            other.display_with(&env).to_string(),
            "the facets should be kept in different orders, at the top level and one level down"
        );
        assert!(
            one.type_eq(&other, &mut TypeEqCtx::default()),
            "the same facets in different orders should be equal"
        );
        let fewer = narrowed(&[Vec1::new(y()), Vec1::new(x())]);
        assert!(
            !one.type_eq(&fewer, &mut TypeEqCtx::default()),
            "facets that differ should not be equal"
        );
        // The order also depends on how the layers were built: after a removal and a new narrow,
        // and in a join that takes the fast path and one that does not.
        let type_eq =
            |a: &TypeInfo, b: &TypeInfo| a == b && a.type_eq(b, &mut TypeEqCtx::default());
        for prefix in [vec![], vec![FacetKind::Attribute(Name::new_static("foo"))]] {
            let at = |facet: FacetKind| Vec1::from_vec_push(prefix.clone(), facet);
            let index = at(FacetKind::Index(0));
            let x = at(FacetKind::Attribute(Name::new_static("x")));
            let mut fresh = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
            fresh.add_narrow(&index, fake_class_type(&env, "Bar"));
            fresh.add_narrow(&x, fake_class_type(&env, "Baz"));
            // An assignment through an unknown index removes the narrow of `[0]`, and a new narrow
            // of it comes after the narrow of `x`.
            let mut reinserted = fresh.clone();
            reinserted.invalidate_all_indexes_for_assignment(&prefix);
            reinserted.add_narrow(&index, fake_class_type(&env, "Bar"));
            assert!(type_eq(&fresh, &reinserted), "{prefix:?}");
        }
        // A join of branches that share the base's layers, against a join of copies of them, where
        // the first branch moved a facet to the end.
        let mut base = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        base.add_narrow(
            &Vec1::new(FacetKind::Index(0)),
            fake_class_type(&env, "Bar"),
        );
        for i in 0..40 {
            base.add_narrow(&attribute(i), fake_class_type(&env, "Bar"));
        }
        base.seal();
        let mut moved = base.clone();
        moved.invalidate_all_indexes_for_assignment(&[]);
        moved.seal();
        moved.add_narrow(
            &Vec1::new(FacetKind::Index(0)),
            fake_class_type(&env, "Baz"),
        );
        moved.seal();
        let mut other = base.clone();
        other.add_narrow(&attribute(5), fake_class_type(&env, "Qux"));
        other.seal();
        let copy = |type_info: &TypeInfo| TypeInfo {
            ty: type_info.ty.clone(),
            facets: type_info
                .facets
                .as_ref()
                .map(|facets| facets.merged(None, LayerState::Sealed)),
        };
        let join = |branches: Vec<TypeInfo>| {
            TypeInfo::join(
                branches,
                &|ts| Type::union(ts),
                &|_, _| true,
                &env,
                JoinStyle::NarrowOf(JoinBase {
                    info: &base,
                    facet_ty: &|_, _| fake_class_type(&env, "Unnarrowed"),
                }),
                Some(&WrittenFacets::default()),
            )
        };
        let shared = join(vec![moved.clone(), other.clone()]);
        let copied = join(vec![copy(&moved), copy(&other)]);
        assert!(type_eq(&shared, &copied));
    }

    fn join_narrows(
        env: &TestTypeEnv,
        branches: Vec<TypeInfo>,
        base: &TypeInfo,
        written: &WrittenFacets,
    ) -> String {
        TypeInfo::join(
            branches,
            &|ts| Type::union(ts),
            &|_, _| true,
            env,
            JoinStyle::NarrowOf(JoinBase {
                info: base,
                facet_ty: &|_, _| fake_class_type(env, "Unnarrowed"),
            }),
            Some(written),
        )
        .display_with(env)
        .to_string()
    }

    #[test]
    fn test_type_info_one_level_only() {
        let env = TestTypeEnv::new();
        let x = || FacetKind::Attribute(Name::new_static("x"));
        let y = || FacetKind::Attribute(Name::new_static("y"));
        let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        assert_eq!(type_info.display_with(&env).to_string(), "Foo");
        type_info.add_narrow(&Vec1::new(x()), fake_class_type(&env, "Bar"));
        assert_eq!(type_info.display_with(&env).to_string(), "Foo (_.x: Bar)");
        type_info.add_narrow(&Vec1::new(y()), fake_class_type(&env, "Baz"));
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x: Bar, _.y: Baz)"
        );
    }

    #[test]
    fn test_type_info_adding_sub_facets() {
        let env = TestTypeEnv::new();
        let x = || FacetKind::Attribute(Name::new_static("x"));
        let y = || FacetKind::Attribute(Name::new_static("y"));
        let z = || FacetKind::Attribute(Name::new_static("z"));
        let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        type_info.add_narrow(&Vec1::new(x()), fake_class_type(&env, "Bar"));
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x()], y()),
            fake_class_type(&env, "Baz"),
        );
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x: Bar, _.x.y: Baz)"
        );
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x()], z()),
            fake_class_type(&env, "Qux"),
        );
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x: Bar, _.x.y: Baz, _.x.z: Qux)"
        );
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x(), y()], x()),
            fake_class_type(&env, "Foo"),
        );
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x: Bar, _.x.y: Baz, _.x.y.x: Foo, _.x.z: Qux)"
        );
    }

    #[test]
    fn test_type_info_creating_subtrees_and_narrowing_roots() {
        let env = TestTypeEnv::new();
        let x = || FacetKind::Attribute(Name::new_static("x"));
        let y = || FacetKind::Attribute(Name::new_static("y"));
        let z = || FacetKind::Attribute(Name::new_static("z"));
        let w = || FacetKind::Attribute(Name::new_static("w"));
        let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x(), y()], z()),
            fake_class_type(&env, "Bar"),
        );
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x.y.z: Bar)"
        );
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x(), y()], w()),
            fake_class_type(&env, "Baz"),
        );
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x.y.z: Bar, _.x.y.w: Baz)"
        );
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x()], y()),
            fake_class_type(&env, "Qux"),
        );
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x.y: Qux, _.x.y.z: Bar, _.x.y.w: Baz)"
        );
    }

    #[test]
    fn test_type_info_overwiting_existing_narrows() {
        let env = TestTypeEnv::new();
        let x = || FacetKind::Attribute(Name::new_static("x"));
        let y = || FacetKind::Attribute(Name::new_static("y"));
        let z = || FacetKind::Attribute(Name::new_static("z"));
        let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x(), y()], z()),
            fake_class_type(&env, "Bar"),
        );
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x()], y()),
            fake_class_type(&env, "Qux"),
        );
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x.y: Qux, _.x.y.z: Bar)"
        );
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x()], y()),
            fake_class_type(&env, "Qux1"),
        );
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x.y: Qux1, _.x.y.z: Bar)"
        );
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x(), y()], z()),
            fake_class_type(&env, "Bar1"),
        );
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x.y: Qux1, _.x.y.z: Bar1)"
        );
    }

    #[test]
    fn test_type_info_empty_join() {
        let env = TestTypeEnv::new();
        let type_info = TypeInfo::join(
            Vec::new(),
            &|ts| {
                if ts.is_empty() {
                    fake_class_type(&env, "Never")
                } else {
                    fake_class_type(&env, "FakeUnionType")
                }
            },
            &|_, _| false,
            &env,
            JoinStyle::SimpleMerge,
            None,
        );
        assert_eq!(type_info.display_with(&env).to_string(), "Never");
    }

    #[test]
    fn test_type_info_invalidating_prefix() {
        let env = TestTypeEnv::new();
        let x = || FacetKind::Attribute(Name::new_static("x"));
        let y = || FacetKind::Attribute(Name::new_static("y"));
        let idx0 = || FacetKind::Index(0);
        let idx1 = || FacetKind::Index(1);
        let z = || FacetKind::Attribute(Name::new_static("z"));
        let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x()], y()),
            fake_class_type(&env, "Bar"),
        );
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x(), y(), idx0()], z()),
            fake_class_type(&env, "Bar"),
        );
        type_info.add_narrow(
            &Vec1::from_vec_push(vec![x(), y(), idx1()], z()),
            fake_class_type(&env, "Bar"),
        );
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x.y: Bar, _.x.y[0].z: Bar, _.x.y[1].z: Bar)"
        );
        // x has no narrowed indexes, so do nothing
        type_info.invalidate_all_indexes_for_assignment(&[x()]);
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x.y: Bar, _.x.y[0].z: Bar, _.x.y[1].z: Bar)"
        );
        // this path doesn't have any narrowing, so do nothing
        type_info.invalidate_all_indexes_for_assignment(&[x(), z()]);
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x.y: Bar, _.x.y[0].z: Bar, _.x.y[1].z: Bar)"
        );
        // this clears the narrowing for both x.y[0] and x.y[1], but not x.y
        type_info.invalidate_all_indexes_for_assignment(&[x(), y()]);
        assert_eq!(type_info.display_with(&env).to_string(), "Foo (_.x.y: Bar)");
    }

    #[test]
    fn test_type_info_do_not_invalidate_parent() {
        let env = TestTypeEnv::new();
        let x = || FacetKind::Attribute(Name::new_static("x"));
        let y = || FacetKind::Key("y".to_owned());
        let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        type_info.add_narrow(
            &Vec1::from_vec_push(Vec::new(), x()),
            fake_class_type(&env, "Bar"),
        );
        assert_eq!(type_info.display_with(&env).to_string(), "Foo (_.x: Bar)");
        type_info.update_for_assignment(
            &Vec1::from_vec_push(vec![x()], y()),
            Some(fake_class_type(&env, "Baz")),
        );
        assert_eq!(
            type_info.display_with(&env).to_string(),
            "Foo (_.x: Bar, _.x[\"y\"]: Baz)"
        );
    }

    /// Join `branches` as narrows of `base`, with the facets in `written` written since it. Every
    /// type counts as a subset of every other, so that only the join style decides whether the join
    /// of a facet simplifies to the base's facet. A facet that `base` does not narrow has the type
    /// `Unnarrowed` there.
    fn attribute(i: usize) -> Vec1<FacetKind> {
        Vec1::new(FacetKind::Attribute(Name::new(format!("x{i}"))))
    }

    /// The attribute `x{i}` of the attribute `foo`.
    fn nested_attribute(i: usize) -> Vec1<FacetKind> {
        Vec1::from_vec_push(
            vec![FacetKind::Attribute(Name::new_static("foo"))],
            FacetKind::Attribute(Name::new(format!("x{i}"))),
        )
    }

    /// `Foo` with its attributes `x0` to `x39` narrowed to `Bar`, sealed as an answer is, so that
    /// a type info that starts from it shares its layers.
    fn many_narrows(env: &TestTypeEnv) -> TypeInfo {
        let mut type_info = TypeInfo::of_ty(fake_class_type(env, "Foo"));
        for i in 0..40 {
            type_info.add_narrow(&attribute(i), fake_class_type(env, "Bar"));
        }
        type_info.seal();
        type_info
    }

    #[test]
    fn test_type_info_shared_layers_join_as_copies() {
        let env = TestTypeEnv::new();
        let base = many_narrows(&env);
        let branch = |i: usize, class_name: &str| {
            let mut branch = base.clone();
            branch.add_narrow(&attribute(i), fake_class_type(&env, class_name));
            branch.seal();
            branch
        };
        // The same facets in one layer of their own, which share nothing with the base.
        let copy = |type_info: &TypeInfo| TypeInfo {
            ty: type_info.ty.clone(),
            facets: type_info
                .facets
                .as_ref()
                .map(|facets| facets.merged(None, LayerState::Sealed)),
        };
        let mut written = WrittenFacets::default();
        written.add(&attribute(3));
        let branches = vec![branch(3, "Baz"), branch(5, "Qux")];
        let shared = join_narrows(&env, branches.clone(), &base, &written);
        let copied = join_narrows(&env, branches.iter().map(copy).collect(), &base, &written);
        assert_eq!(shared, copied);
        assert!(
            shared.contains("_.x3: Baz | Bar, _.x4: Bar, _.x5: Bar,"),
            "{shared}"
        );
    }

    /// A join whose branches share the base's layers writes only the facets that it changes, at
    /// every level: a facet that one branch narrows again to the type the base has, and the other
    /// branch leaves alone, stays in the base's layers.
    #[test]
    fn test_type_info_join_writes_only_changed_facets() {
        let env = TestTypeEnv::new();
        let mut base = many_narrows(&env);
        for i in 0..40 {
            base.add_narrow(&nested_attribute(i), fake_class_type(&env, "Bar"));
        }
        base.seal();
        let branch = |i: usize, class_name: &str| {
            let mut branch = base.clone();
            branch.add_narrow(&attribute(i), fake_class_type(&env, class_name));
            branch.add_narrow(&nested_attribute(i), fake_class_type(&env, class_name));
            branch.seal();
            branch
        };
        // The second branch writes the attributes `x5`, so that their join is a union.
        let mut written = WrittenFacets::default();
        written.add(&attribute(5));
        written.add(&nested_attribute(5));
        let joined = TypeInfo::join(
            vec![branch(3, "Bar"), branch(5, "Baz")],
            &|ts| Type::union(ts),
            &|_, _| false,
            &env,
            JoinStyle::NarrowOf(JoinBase {
                info: &base,
                facet_ty: &|_, _| fake_class_type(&env, "Unnarrowed"),
            }),
            Some(&written),
        );
        let shown = joined.display_with(&env).to_string();
        assert!(
            shown.contains("_.x3: Bar, _.x4: Bar, _.x5: Bar | Baz,"),
            "{shown}"
        );
        assert!(
            shown.contains("_.foo.x3: Bar, _.foo.x4: Bar, _.foo.x5: Bar | Baz,"),
            "{shown}"
        );
        let foo = FacetKind::Attribute(Name::new_static("foo"));
        let base_facets = base.facets.as_ref().unwrap();
        let top = &joined.facets.as_ref().unwrap().0;
        assert!(Arc::ptr_eq(&top.below.as_ref().unwrap().0, &base_facets.0));
        assert_eq!(
            top.own.keys().collect::<Vec<_>>(),
            vec![&foo, attribute(5).first()]
        );
        let (
            Some(NarrowedFacet::WithoutRoot { facets, .. }),
            Some(NarrowedFacet::WithoutRoot {
                facets: base_nested,
                ..
            }),
        ) = (
            joined.facets.as_ref().unwrap().get(&foo),
            base_facets.get(&foo),
        )
        else {
            unreachable!("`foo` has only narrowed attributes");
        };
        assert!(Arc::ptr_eq(
            &facets.0.below.as_ref().unwrap().0,
            &base_nested.0
        ));
        assert_eq!(
            facets.0.own.keys().collect::<Vec<_>>(),
            vec![nested_attribute(5).last()]
        );
    }

    #[test]
    fn test_type_info_visit_fresh_skips_sealed_layers() {
        let env = TestTypeEnv::new();
        let mut type_info = many_narrows(&env);
        type_info.add_narrow(&attribute(40), fake_class_type(&env, "Baz"));
        let mut visited = Vec::new();
        type_info.visit_fresh(&mut |ty| visited.push(ty.clone()));
        assert_eq!(
            visited,
            vec![fake_class_type(&env, "Foo"), fake_class_type(&env, "Baz")]
        );
        // Every type is still visited by a plain visit.
        let mut count = 0;
        type_info.visit(&mut |_| count += 1);
        assert_eq!(count, 42);
    }

    #[test]
    fn test_type_info_visit_fresh_skips_sealed_nested_layers() {
        let env = TestTypeEnv::new();
        // Narrow the attributes `x0` to `x39` of the attribute `foo`, sealing after each narrow as
        // an answer is sealed, so that each narrow starts from the sealed layers of the one before.
        let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        for i in 0..40 {
            type_info.add_narrow(&nested_attribute(i), fake_class_type(&env, "Bar"));
            type_info.seal();
        }
        type_info.add_narrow(&nested_attribute(40), fake_class_type(&env, "Baz"));
        let mut visited = Vec::new();
        type_info.visit_fresh(&mut |ty| visited.push(ty.clone()));
        assert_eq!(
            visited,
            vec![fake_class_type(&env, "Foo"), fake_class_type(&env, "Baz")]
        );
        let mut count = 0;
        type_info.visit_fresh_mut(&mut |_| count += 1);
        assert_eq!(count, 2);
        // Every type is still visited by a plain visit.
        let mut count = 0;
        type_info.visit(&mut |_| count += 1);
        assert_eq!(count, 42);
    }

    #[test]
    fn test_type_info_force_and_seal_skips_forced_layers() {
        let env = TestTypeEnv::new();
        // Sealed but not forced, as an answer outside a cycle is: forcing visits every type, in
        // place.
        let mut base = many_narrows(&env);
        let mut count = 0;
        base.force_and_seal(&mut |_| count += 1);
        assert_eq!(count, 41);
        let base_facets = base.facets.clone().unwrap();
        assert_eq!(base_facets.0.state, LayerState::Forced);
        // An answer that starts from it forces only its own type and the narrow it adds, and keeps
        // sharing the forced layers.
        let mut type_info = base.clone();
        type_info.add_narrow(&attribute(40), fake_class_type(&env, "Baz"));
        let mut visited = Vec::new();
        type_info.force_and_seal(&mut |ty| visited.push(ty.clone()));
        assert_eq!(
            visited,
            vec![fake_class_type(&env, "Foo"), fake_class_type(&env, "Baz")]
        );
        let facets = type_info.facets.as_ref().unwrap();
        let below = facets
            .0
            .below
            .as_ref()
            .expect("the narrow should add a layer");
        assert!(
            Arc::ptr_eq(&below.0, &base_facets.0),
            "forcing should not copy the forced layers"
        );
        // Forcing it again visits only its type, sealing it changes nothing, and a plain visit
        // still visits every type.
        let mut count = 0;
        type_info.force_and_seal(&mut |_| count += 1);
        assert_eq!(count, 1);
        type_info.seal();
        assert_eq!(
            type_info.facets.as_ref().unwrap().0.state,
            LayerState::Forced
        );
        let mut count = 0;
        type_info.visit(&mut |_| count += 1);
        assert_eq!(count, 42);
    }

    #[test]
    fn test_type_info_force_and_seal_copies_shared_unforced_layers() {
        let env = TestTypeEnv::new();
        // A forced answer, then one that starts from it and is only sealed, as an answer outside a
        // cycle is, then one that starts from that and is forced: the sealed layer, which the second
        // answer still holds, is forced in a copy, and the forced layer below it stays shared.
        let mut base = many_narrows(&env);
        base.force_and_seal(&mut |_| {});
        let base_facets = base.facets.clone().unwrap();
        let mut sealed = base.clone();
        sealed.add_narrow(&attribute(40), fake_class_type(&env, "Baz"));
        sealed.seal();
        let mut type_info = sealed.clone();
        type_info.add_narrow(&attribute(41), fake_class_type(&env, "Qux"));
        let mut visited = Vec::new();
        type_info.force_and_seal(&mut |ty| visited.push(ty.clone()));
        assert_eq!(
            visited,
            vec![
                fake_class_type(&env, "Foo"),
                fake_class_type(&env, "Qux"),
                fake_class_type(&env, "Baz")
            ]
        );
        let sealed_facets = sealed.facets.as_ref().unwrap();
        assert_eq!(
            sealed_facets.0.state,
            LayerState::Sealed,
            "the other answer's layer should not be marked forced"
        );
        let facets = type_info.facets.as_ref().unwrap();
        let copied = facets.0.below.as_ref().unwrap();
        assert!(!Arc::ptr_eq(&copied.0, &sealed_facets.0));
        assert_eq!(copied.0.state, LayerState::Forced);
        assert!(Arc::ptr_eq(
            &copied.0.below.as_ref().unwrap().0,
            &base_facets.0
        ));
    }

    #[test]
    fn test_type_info_force_and_seal_skips_forced_nested_layers() {
        let env = TestTypeEnv::new();
        // Narrow the attributes `x0` to `x39` of the attribute `foo`, forcing after each narrow as
        // an answer in a cycle is forced.
        let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        for i in 0..40 {
            type_info.add_narrow(&nested_attribute(i), fake_class_type(&env, "Bar"));
            type_info.force_and_seal(&mut |_| {});
        }
        type_info.add_narrow(&nested_attribute(40), fake_class_type(&env, "Baz"));
        let mut visited = Vec::new();
        type_info.force_and_seal(&mut |ty| visited.push(ty.clone()));
        assert_eq!(
            visited,
            vec![fake_class_type(&env, "Foo"), fake_class_type(&env, "Baz")]
        );
    }

    #[test]
    fn test_type_info_seals_layers_stacked_by_one_answer() {
        let env = TestTypeEnv::new();
        // Each answer narrows two or three attributes of the attribute `foo` before it is sealed, so
        // each of its narrows after the first stacks a layer on the unsealed layer before it.
        let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        let mut i = 0;
        for narrows in [2, 3].into_iter().cycle().take(16) {
            for _ in 0..narrows {
                type_info.add_narrow(&nested_attribute(i), fake_class_type(&env, "Bar"));
                i += 1;
            }
            type_info.seal();
        }
        type_info.add_narrow(&nested_attribute(i), fake_class_type(&env, "Baz"));
        let mut visited = Vec::new();
        type_info.visit_fresh(&mut |ty| visited.push(ty.clone()));
        assert_eq!(
            visited,
            vec![fake_class_type(&env, "Foo"), fake_class_type(&env, "Baz")]
        );
    }

    #[test]
    fn test_type_info_one_answer_changes_nested_facets_in_place() {
        let env = TestTypeEnv::new();
        // One answer narrows the attributes `x0` to `x39` of the attribute `foo`, as a dict literal
        // records its keys.
        let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        for i in 0..40 {
            type_info.add_narrow(&nested_attribute(i), fake_class_type(&env, "Bar"));
        }
        let facets = type_info.facets.as_ref().expect("`foo` is narrowed");
        let Some(NarrowedFacet::WithoutRoot { facets: nested, .. }) =
            facets.get(&FacetKind::Attribute(Name::new_static("foo")))
        else {
            panic!("`foo` has nested facets and no narrow of its own");
        };
        // All its narrows go to one layer, at every level.
        assert_eq!((facets.0.depth, nested.0.depth, nested.len()), (0, 0, 40));
    }

    #[test]
    fn test_type_info_join_facet_unnarrowed_in_base() {
        let env = TestTypeEnv::new();
        let x = || FacetKind::Attribute(Name::new_static("x"));
        let narrowed = |class_name: &str| {
            let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
            type_info.add_narrow(&Vec1::new(x()), fake_class_type(&env, class_name));
            type_info
        };
        let base = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        let branches = || vec![narrowed("Bar"), narrowed("Unnarrowed")];
        // A facet the base does not narrow joins as a narrow of its type in the base, which a
        // branch that leaves the facet as it was keeps.
        assert_eq!(
            join_narrows(&env, branches(), &base, &WrittenFacets::default()),
            "Foo (_.x: Unnarrowed)"
        );
        // A written facet joins as a reassignment of its type in the base.
        let mut written = WrittenFacets::default();
        written.add(&Vec1::new(x()));
        assert_eq!(
            join_narrows(&env, branches(), &base, &written),
            "Foo (_.x: Bar | Unnarrowed)"
        );
    }

    #[test]
    fn test_type_info_join_written_facet() {
        let env = TestTypeEnv::new();
        let x = || FacetKind::Attribute(Name::new_static("x"));
        let y = || FacetKind::Attribute(Name::new_static("y"));
        let narrowed = |class_name: &str| {
            let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
            type_info.add_narrow(&Vec1::new(x()), fake_class_type(&env, class_name));
            type_info
        };
        let base = narrowed("Bar");
        let branches = || vec![narrowed("Bar"), narrowed("Baz")];
        // A facet the branches only narrowed joins as a narrow of the base's facet.
        assert_eq!(
            join_narrows(&env, branches(), &base, &WrittenFacets::default()),
            "Foo (_.x: Bar)"
        );
        // A written facet joins as a reassignment of the base's facet.
        let mut written = WrittenFacets::default();
        written.add(&Vec1::new(x()));
        assert_eq!(
            join_narrows(&env, branches(), &base, &written),
            "Foo (_.x: Bar | Baz)"
        );
        // A write below a facet leaves the facet itself a narrow.
        let mut written = WrittenFacets::default();
        written.add(&Vec1::from_vec_push(vec![x()], y()));
        assert_eq!(
            join_narrows(&env, branches(), &base, &written),
            "Foo (_.x: Bar)"
        );
    }

    #[test]
    fn test_type_info_join_written_items() {
        let env = TestTypeEnv::new();
        let x = || FacetKind::Attribute(Name::new_static("x"));
        let idx0 = || FacetKind::Index(0);
        let narrowed = |class_name: &str| {
            let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
            type_info.add_narrow(&Vec1::new(x()), fake_class_type(&env, class_name));
            type_info.add_narrow(&Vec1::new(idx0()), fake_class_type(&env, class_name));
            type_info
        };
        let base = narrowed("Bar");
        let branches = || vec![narrowed("Bar"), narrowed("Baz")];
        // A write through an unknown index covers every index, but no attribute.
        let mut written = WrittenFacets::default();
        written.add_items(&[]);
        assert_eq!(
            join_narrows(&env, branches(), &base, &written),
            "Foo (_.x: Bar, _[0]: Bar | Baz)"
        );
        let mut written = WrittenFacets::default();
        written.add_all();
        assert_eq!(
            join_narrows(&env, branches(), &base, &written),
            "Foo (_.x: Bar | Baz, _[0]: Bar | Baz)"
        );
    }

    #[test]
    fn test_type_info_join_after_compaction_merged_base() {
        let env = TestTypeEnv::new();
        let mut base = many_narrows(&env);
        for i in 0..MIN_COMPACTED_DEPTH as usize {
            base.add_narrow(&attribute(50 + i), fake_class_type(&env, "Bar"));
            base.seal();
        }
        let base_facets = base.facets.clone().unwrap();
        let has_base_layer = |type_info: &TypeInfo| {
            let mut layer = type_info.facets.as_ref();
            while let Some(facets) = layer {
                if Arc::ptr_eq(&facets.0, &base_facets.0) {
                    return true;
                }
                layer = facets.0.below.as_ref();
            }
            false
        };
        // Answers that each add one narrow, until sealing one merges the base's top layer with the
        // branch's layers, so that the base is no longer a layer of the branch; then one more.
        let branch = |class_name: &str| {
            let mut branch = base.clone();
            let mut i = 0;
            while has_base_layer(&branch) {
                branch.add_narrow(&attribute(60 + i), fake_class_type(&env, "Bar"));
                branch.seal();
                i += 1;
                assert!(i <= 64);
            }
            branch.add_narrow(&attribute(3), fake_class_type(&env, class_name));
            branch.seal();
            branch
        };
        let copy = |type_info: &TypeInfo| TypeInfo {
            ty: type_info.ty.clone(),
            facets: type_info
                .facets
                .as_ref()
                .map(|facets| facets.merged(None, LayerState::Sealed)),
        };
        let branches = vec![branch("Baz"), branch("Qux")];
        let branch_facets: Vec<_> = branches
            .iter()
            .map(|branch| branch.facets.clone().unwrap())
            .collect();
        assert!(NarrowedFacets::changed_since(&branch_facets, &base_facets).is_some());
        let mut written = WrittenFacets::default();
        written.add(&attribute(3));
        let shared = join_narrows(&env, branches.clone(), &base, &written);
        let copied = join_narrows(&env, branches.iter().map(copy).collect(), &base, &written);
        assert_eq!(shared, copied);
        assert!(shared.contains("_.x3: Baz | Qux,"), "{shared}");
    }

    /// Sealing an answer compacts its chain, so the branches that start from it, and their join,
    /// add their layers on top of it instead of each merging its top layers again.
    #[test]
    fn test_type_info_branches_share_compacted_base() {
        let env = TestTypeEnv::new();
        let mut base = many_narrows(&env);
        for i in 0..MIN_COMPACTED_DEPTH as usize {
            base.add_narrow(&attribute(50 + i), fake_class_type(&env, "Bar"));
            base.seal();
        }
        let base_facets = base.facets.clone().unwrap();
        let below_is_base = |type_info: &TypeInfo| {
            let below = type_info.facets.as_ref().unwrap().0.below.as_ref().unwrap();
            Arc::ptr_eq(&below.0, &base_facets.0)
        };
        let branch = |i: usize, class_name: &str| {
            let mut branch = base.clone();
            branch.add_narrow(&attribute(i), fake_class_type(&env, class_name));
            branch.seal();
            assert!(below_is_base(&branch));
            branch
        };
        let mut written = WrittenFacets::default();
        written.add(&attribute(3));
        written.add(&attribute(5));
        let joined = TypeInfo::join(
            vec![branch(3, "Baz"), branch(5, "Qux")],
            &|ts| Type::union(ts),
            &|_, _| false,
            &env,
            JoinStyle::NarrowOf(JoinBase {
                info: &base,
                facet_ty: &|_, _| fake_class_type(&env, "Unnarrowed"),
            }),
            Some(&written),
        );
        assert!(below_is_base(&joined));
    }

    /// Each step joins two answers that narrow the same new key differently, as the arms of an
    /// `if`/`else` that both write do, and every answer is kept. Compaction in a branch merges the
    /// base's top layers into a layer of the branch, so the facets that the join finds changed
    /// include all of theirs; the join must not copy the ones that no branch changed.
    #[test]
    fn test_type_info_joins_after_compaction_retain_few_entries() {
        let env = TestTypeEnv::new();
        let n: usize = 4096;
        let log_n = n.ilog2() as usize;
        let mut base = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        let mut versions = Vec::new();
        for i in 0..n {
            let facets = Vec1::new(key(i));
            let branch = |class_name: &str| {
                let mut branch = base.clone();
                branch.add_narrow(&facets, fake_class_type(&env, class_name));
                branch.seal();
                branch
            };
            let branches = vec![branch("Bar"), branch("Baz")];
            let mut written = WrittenFacets::default();
            written.add(&facets);
            let mut joined = TypeInfo::join(
                branches.clone(),
                &|ts| Type::union(ts),
                &|_, _| false,
                &env,
                JoinStyle::NarrowOf(JoinBase {
                    info: &base,
                    facet_ty: &|_, _| fake_class_type(&env, "Unnarrowed"),
                }),
                Some(&written),
            );
            joined.seal();
            versions.extend(
                branches
                    .into_iter()
                    .chain([joined.clone()])
                    .filter_map(|v| v.facets),
            );
            base = joined;
        }
        let facets = base.facets.as_ref().unwrap();
        assert_eq!(facets.len(), n);
        let joined = NarrowedFacet::Leaf(Type::union(vec![
            fake_class_type(&env, "Bar"),
            fake_class_type(&env, "Baz"),
        ]));
        assert!((0..n).all(|i| facets.get(&key(i)) == Some(&joined)));
        // The two branches and the join each merge the base's layers separately. Copying the
        // unchanged facets of the merged layers at every join retains more than `3 * n * log_n`.
        let entries = retained_entries(&versions);
        assert!(entries <= 2 * n * log_n, "{entries} entries");
    }

    /// A small deterministic pseudo-random number generator (xorshift).
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    fn key(i: usize) -> FacetKind {
        FacetKind::Key(format!("k{i}"))
    }

    fn check_flat(facets: &NarrowedFacets, flat: &SmallMap<FacetKind, NarrowedFacet>, keys: usize) {
        assert_eq!(
            facets.iter().collect::<Vec<_>>(),
            flat.iter().collect::<Vec<_>>()
        );
        assert_eq!(facets.len(), flat.len());
        for i in 0..keys {
            assert_eq!(facets.get(&key(i)), flat.get(&key(i)), "k{i}");
        }
    }

    /// A facet that is removed and set again comes after the others, whether one answer or two
    /// make the changes, and after compaction merges the layers that made them. A facet that is
    /// only set again keeps its place.
    #[test]
    fn test_narrowed_facets_removed_and_set_again_comes_last() {
        let env = TestTypeEnv::new();
        let value = NarrowedFacet::Leaf(fake_class_type(&env, "Foo"));
        let other = NarrowedFacet::Leaf(fake_class_type(&env, "Bar"));
        let order = |facets: &NarrowedFacets| {
            facets
                .iter()
                .map(|(facet, _)| facet.clone())
                .collect::<Vec<_>>()
        };
        // More than `SMALL_FACETS` facets, so that every answer adds a layer.
        let n = SMALL_FACETS + 2;
        let mut base = NarrowedFacets::default();
        for i in 0..n {
            base.update(&key(i), |_| Some(value.clone()));
        }
        base.seal();
        let in_place: Vec<_> = (0..n).map(key).collect();
        let last: Vec<_> = (1..n).chain([0]).map(key).collect();

        let mut set_again = base.clone();
        set_again.update(&key(0), |_| Some(other.clone()));
        assert_eq!(order(&set_again), in_place);
        assert_eq!(set_again.get(&key(0)), Some(&other));

        let mut one_answer = base.clone();
        one_answer.update(&key(0), |_| None);
        one_answer.update(&key(0), |_| Some(other.clone()));
        assert_eq!(order(&one_answer), last);
        assert_eq!(one_answer.get(&key(0)), Some(&other));

        let mut two_answers = base.clone();
        two_answers.update(&key(0), |_| None);
        two_answers.seal();
        two_answers.update(&key(0), |_| Some(other.clone()));
        two_answers.seal();
        assert_eq!(order(&two_answers), last);
        assert_eq!(two_answers.0.depth, 2);

        // Once the chain is deep enough, sealing an answer merges the removal and the new entry,
        // with the layers above them, into one layer on top of `base`.
        let (removal, readdition) = (&two_answers.0.below.as_ref().unwrap().0, &two_answers.0);
        let has_layer = |facets: &NarrowedFacets, layer: &Arc<FacetLayer>| {
            let mut facets = Some(facets);
            while let Some(current) = facets {
                if Arc::ptr_eq(&current.0, layer) {
                    return true;
                }
                facets = current.0.below.as_ref();
            }
            false
        };
        let mut merged = two_answers.clone();
        let mut expected = last.clone();
        while has_layer(&merged, readdition) {
            let facet = key(n + expected.len() - last.len());
            merged.update(&facet, |_| Some(value.clone()));
            merged.seal();
            expected.push(facet);
            assert!(expected.len() - last.len() <= MIN_COMPACTED_DEPTH as usize);
        }
        assert!(!has_layer(&merged, removal));
        assert!(Arc::ptr_eq(&merged.0.below.as_ref().unwrap().0, &base.0));
        assert!(matches!(
            merged.0.own.get(&key(0)),
            Some(LayerEntry::Moved(_))
        ));
        assert_eq!(order(&merged), expected);
        assert_eq!(order(&merged.merged(None, LayerState::Sealed)), expected);
        assert_eq!(merged.get(&key(0)), Some(&other));
    }

    /// Merging layers that remove facets, set them again and move them keeps the order of a flat
    /// map, where a facet that is removed and set again comes last, and keeps a removal or a move
    /// only for a facet that the chain below the merged layers has.
    #[test]
    fn test_narrowed_facets_merge_with_removals() {
        let env = TestTypeEnv::new();
        let value = |class_name: &str| NarrowedFacet::Leaf(fake_class_type(&env, class_name));
        let n = SMALL_FACETS + 4;
        let mut base = NarrowedFacets::default();
        let mut flat = SmallMap::new();
        for i in 0..n {
            base.update(&key(i), |_| Some(value("Foo")));
            flat.insert(key(i), value("Foo"));
        }
        base.seal();
        // One answer for each group of changes, each in a layer of its own.
        let answers: [&[(usize, Option<&str>)]; 4] = [
            &[(0, None), (n, Some("Bar")), (n + 1, Some("Bar"))],
            &[(0, Some("Baz")), (n, None), (1, Some("Baz"))],
            &[
                (n + 1, None),
                (n + 1, Some("Qux")),
                (2, None),
                (n, Some("Qux")),
            ],
            &[(2, Some("Bar")), (0, Some("Qux"))],
        ];
        let mut facets = base.clone();
        for changes in answers {
            for (i, class_name) in changes {
                let new = class_name.map(value);
                facets.update(&key(*i), |_| new.clone());
                match new {
                    Some(new) => {
                        flat.insert(key(*i), new);
                    }
                    None => {
                        flat.shift_remove(&key(*i));
                    }
                }
            }
            facets.seal();
        }
        assert_eq!(facets.0.depth, answers.len() as u32);
        let order = |facets: &NarrowedFacets| {
            facets
                .iter()
                .map(|(facet, _)| facet.clone())
                .collect::<Vec<_>>()
        };
        let expected: Vec<_> = [1]
            .into_iter()
            .chain(3..n)
            .chain([0, n + 1, n, 2])
            .map(key)
            .collect();
        assert_eq!(order(&facets), expected);
        let merged = facets.merged(Some(&base), LayerState::Sealed);
        assert!(Arc::ptr_eq(&merged.0.below.as_ref().unwrap().0, &base.0));
        let entries: Vec<_> = merged
            .0
            .own
            .iter()
            .map(|(facet, entry)| {
                let kind = match entry {
                    LayerEntry::Set(_) => "set",
                    LayerEntry::Moved(_) => "moved",
                    LayerEntry::Removed => "removed",
                };
                (facet.clone(), kind)
            })
            .collect();
        assert_eq!(
            entries,
            vec![
                (key(0), "moved"),
                (key(1), "set"),
                (key(n + 1), "set"),
                (key(n), "set"),
                (key(2), "moved"),
            ]
        );
        for facets in [merged, facets.merged(None, LayerState::Sealed)] {
            check_flat(&facets, &flat, n + 2);
        }
    }

    /// An attribute of an attribute that is deleted and narrowed again in every answer comes last
    /// in the nested facets, also once compaction merges the layers that deleted it.
    #[test]
    fn test_type_info_nested_delete_and_narrow_again() {
        let env = TestTypeEnv::new();
        let mut type_info = TypeInfo::of_ty(fake_class_type(&env, "Foo"));
        let mut flat = SmallMap::new();
        let n = SMALL_FACETS + 4 * MIN_COMPACTED_DEPTH as usize;
        for i in 0..n {
            type_info.add_narrow(&nested_attribute(i), fake_class_type(&env, "Bar"));
            type_info.seal();
            flat.insert(nested_attribute(i), "Bar");
        }
        for i in 0..n {
            let narrowed = if i % 2 == 0 { "Baz" } else { "Qux" };
            type_info.update_for_assignment(&nested_attribute(i), None);
            type_info.add_narrow(&nested_attribute(i), fake_class_type(&env, narrowed));
            type_info.seal();
            flat.shift_remove(&nested_attribute(i));
            flat.insert(nested_attribute(i), narrowed);
            if i % 3 == 0 {
                type_info.update_for_assignment(&nested_attribute(i), None);
                type_info.seal();
                flat.shift_remove(&nested_attribute(i));
            }
        }
        let foo = FacetKind::Attribute(Name::new_static("foo"));
        let Some(NarrowedFacet::WithoutRoot { facets, .. }) =
            type_info.facets.as_ref().unwrap().get(&foo)
        else {
            unreachable!("`foo` has only narrowed attributes");
        };
        let expected: Vec<_> = flat
            .iter()
            .map(|(facets, class_name)| {
                (
                    facets.last().clone(),
                    NarrowedFacet::Leaf(fake_class_type(&env, class_name)),
                )
            })
            .collect();
        let actual: Vec<_> = facets
            .iter()
            .map(|(facet, value)| (facet.clone(), value.clone()))
            .collect();
        assert_eq!(actual, expected);
        assert_eq!(
            facets.merged(None, LayerState::Sealed).iter().count(),
            expected.len()
        );
    }

    /// Random versions, each made from an earlier one by a few writes and removals of new keys,
    /// recent keys, keys this version already changed and the first keys, behave exactly like a
    /// flat map, in insertion order, where a key that is removed and set again comes last.
    #[test]
    fn test_narrowed_facets_match_flat_map() {
        let env = TestTypeEnv::new();
        let values: Vec<NarrowedFacet> = (0..4)
            .map(|i| NarrowedFacet::Leaf(fake_class_type(&env, &format!("C{i}"))))
            .collect();
        let mut rng = Rng(0x9e3779b97f4a7c15);
        // Every version with the flat map it must equal, and whether it is sealed.
        let mut versions = vec![(NarrowedFacets::default(), SmallMap::new(), true)];
        let mut latest_sealed = 0;
        let mut keys: usize = 0;
        for _ in 0..3000 {
            // Mostly continue from the latest sealed version, as the next answer does, and
            // sometimes from any earlier version, as a branch does.
            let from = if rng.below(4) == 0 {
                rng.below(versions.len())
            } else {
                latest_sealed
            };
            let (mut facets, mut flat, from_sealed) = versions[from].clone();
            let exact_fresh = from_sealed && flat.len() > 2 * SMALL_FACETS;
            let mut fresh = SmallMap::new();
            let mut last = None;
            for _ in 0..1 + rng.below(4) {
                // A new key, a recent key, the last key of this version or one of the first keys.
                let i = match (rng.below(8), last) {
                    (0..=3, _) => {
                        keys += 1;
                        keys - 1
                    }
                    (4, Some(last)) => last,
                    (4 | 5, _) => keys.saturating_sub(1 + rng.below(40)),
                    _ => rng.below(8),
                };
                last = Some(i);
                let facet = key(i);
                if rng.below(4) == 0 {
                    facets.update(&facet, |_| None);
                    flat.shift_remove(&facet);
                    fresh.shift_remove(&facet);
                } else {
                    let value = values[rng.below(values.len())].clone();
                    facets.update(&facet, |_| Some(value.clone()));
                    flat.insert(facet.clone(), value.clone());
                    fresh.insert(facet, value);
                }
            }
            check_flat(&facets, &flat, keys.max(8));
            let mut visited = Vec::new();
            facets.visit_fresh(&mut |ty| visited.push(ty.clone()));
            let mut visited_mut = 0;
            facets.clone().visit_fresh_mut(&mut |_| visited_mut += 1);
            assert_eq!(visited.len(), visited_mut);
            if exact_fresh {
                // Only the layer that this version made is fresh.
                let mut expected: Vec<Type> = fresh
                    .values()
                    .map(|value| match value {
                        NarrowedFacet::Leaf(ty) => ty.clone(),
                        _ => unreachable!("the test writes leaves"),
                    })
                    .collect();
                for ty in visited {
                    let i = expected.iter().position(|e| *e == ty).unwrap();
                    expected.swap_remove(i);
                }
                assert!(expected.is_empty());
            }
            let sealed = from_sealed && rng.below(10) != 0;
            if sealed {
                facets.seal();
                let mut visited = 0;
                facets.visit_fresh(&mut |_| visited += 1);
                assert_eq!(visited, 0);
                latest_sealed = versions.len();
            }
            assert!(facets.0.depth < MAX_FACET_LAYERS);
            versions.push((facets, flat, sealed));
        }
        // No version changed when later versions were made from it.
        for (facets, flat, _) in &versions {
            check_flat(facets, flat, keys);
        }
    }

    /// The number of entries in the layers that `versions` hold, counting a shared layer once.
    fn retained_entries(versions: &[NarrowedFacets]) -> usize {
        let mut seen = SmallSet::new();
        let mut entries = 0;
        for version in versions {
            let mut layer = Some(version);
            while let Some(facets) = layer
                && seen.insert(Arc::as_ptr(&facets.0))
            {
                entries += facets.0.own.len();
                layer = facets.0.below.as_ref();
            }
        }
        entries
    }

    /// Every answer writes one key, and every answer is kept: with only distinct keys, and with
    /// distinct keys alternating with a few repeated ones. Flattening the whole chain every few
    /// layers would keep a quadratic number of entries, about `n * n / 64`.
    #[test]
    fn test_narrowed_facets_retain_few_entries() {
        let n: usize = 4096;
        let log_n = n.ilog2() as usize;
        let value = NarrowedFacet::Leaf(Type::None);
        for repeated in [false, true] {
            let mut facets = NarrowedFacets::default();
            let mut versions = Vec::new();
            for i in 0..n {
                let facet = if repeated && i % 2 == 1 {
                    key(i % 7)
                } else {
                    key(n + i)
                };
                facets.update(&facet, |_| Some(value.clone()));
                facets.seal();
                versions.push(facets.clone());
            }
            let depth = versions.iter().map(|v| v.0.depth as usize).max().unwrap();
            assert!(
                depth < MIN_COMPACTED_DEPTH as usize + log_n + 2,
                "depth {depth}"
            );
            let entries = retained_entries(&versions);
            assert!(entries <= n * log_n, "{entries} entries");
        }
    }
}
