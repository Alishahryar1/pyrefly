/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::cmp::Ordering;
use std::convert::Infallible;
use std::fmt;
use std::fmt::Display;
use std::hash::Hash;
use std::hash::Hasher;
use std::mem;
use std::sync::LazyLock;

use dupe::Dupe;
use parse_display::Display;
use pyrefly_derive::TypeEq;
use pyrefly_derive::TypeOrd;
use pyrefly_derive::Visit;
use pyrefly_derive::VisitMut;
use pyrefly_python::module_key::ModuleKey;
use pyrefly_python::qname::QName;
use pyrefly_util::display::DisplayWithCtx;
use pyrefly_util::display::Fmt;
use pyrefly_util::visit::Visit;
use pyrefly_util::visit::VisitMut;
use ruff_python_ast::name::Name;

use crate::class::Class;
use crate::class::ClassDefId;
use crate::class::ClassType;
use crate::declaration::DeclarationId;
use crate::def_path::cmp_defs;
use crate::dimension::gradual_size;
use crate::env::TypeEnv;
use crate::equality::TypeEq;
use crate::function::FuncDefId;
use crate::function::FuncDefIndex;
use crate::heap::TypeHeap;
use crate::shaped_array::IntTuple;
use crate::stdlib::Stdlib;
use crate::type_alias::TypeAliasIndex;
use crate::type_alias::cmp_type_aliases;
use crate::type_ord::TypeOrd;
use crate::type_ord::TypeOrdCtx;
use crate::type_var::FlagDomain;
use crate::type_var::PreInferenceVariance;
use crate::type_var::Restriction;
use crate::type_var::RestrictionKind;
use crate::types::Type;

/// A type parameter declaration: a PEP 695 type parameter, or the assignment of a legacy
/// `TypeVar`, `ParamSpec` or `TypeVarTuple`, named by its module and its id there. The module is
/// identified by its path as well as its name, because two files can have the same module name,
/// and a type can refer to declarations in a file that its own module name does not resolve to.
/// It also records the kind of type parameter it declares, the kind of restriction it writes, and
/// whether it writes a default and a variance, so that a declaration without them needs no lookup,
/// and the shape-extension kinds of restriction need none either.
#[derive(Debug, Clone, Copy, Dupe, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TParamDecl {
    pub module: ModuleKey,
    pub id: DeclarationId,
    pub kind: QuantifiedKind,
    pub restriction_kind: RestrictionKind,
    pub has_default: bool,
    pub has_variance: bool,
}

impl TypeEq for TParamDecl {}
impl TypeOrd for TParamDecl {}

impl TParamDecl {
    /// The variance that the declaration declares, or invariance if it declares none.
    pub(crate) fn variance<E: TypeEnv + ?Sized>(&self, env: &E) -> PreInferenceVariance {
        if self.has_variance {
            env.declared_variance(self)
        } else {
            PreInferenceVariance::Invariant
        }
    }

    /// The bound or constraints that the declaration writes.
    pub(crate) fn restriction<'a, E: TypeEnv + ?Sized>(&'a self, env: &'a E) -> &'a Restriction {
        if self.restriction_kind.is_restricted() {
            env.declared_restriction(self)
        } else {
            Restriction::unrestricted_ref()
        }
    }

    /// The domain of the declaration's `Flag` bound, if it writes a valid one. A declaration
    /// without a `Flag` bound needs no lookup.
    pub(crate) fn flag_domain<E: TypeEnv + ?Sized>(&self, env: &E) -> Option<FlagDomain> {
        if self.restriction_kind == RestrictionKind::Flag {
            self.restriction(env).flag_domain()
        } else {
            None
        }
    }

    /// The default that the declaration writes. A legacy declaration's default names other type
    /// variables as declared.
    pub fn default<'a, E: TypeEnv + ?Sized>(&'a self, env: &'a E) -> Option<&'a Type> {
        self.has_default
            .then(|| env.declared_default(self))
            .flatten()
    }
}

/// Discriminator for the origin of a `Quantified`, making collisions structurally impossible
/// between quantifieds that share the same anchor but have different origins. It also identifies
/// the declaration or the role that determines the quantified's bound and default.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum QuantifiedOrigin {
    /// A legacy type variable declared by the `TParamDecl`, as a type parameter of the definition
    /// that the anchor names.
    ScopedLegacy(TParamDecl),
    /// A legacy type variable declared by the `TParamDecl`, which solving finds in a type, such as
    /// the value of a type alias or a callable annotation, rather than one that binding finds in
    /// its owner's signature or bases.
    InferredLegacy(TParamDecl),
    /// A PEP 695 type parameter declared by the `TParamDecl`.
    Pep695(TParamDecl),
    /// Synthetic quantified created by pyrefly rather than written in source, with no bound and
    /// no default.
    Synthetic,
    /// The `Self` of `__new__` on an instance of the class that the anchor names. Its bound is the
    /// instance's type, which the quantified stores, because it can be any specialization of the
    /// class.
    SelfOf,
    /// Self in an unbound instance method of the class that the anchor names, whose nominal bound,
    /// which the quantified stores, supplies an inference fallback.
    UnboundMethodSelf,
    /// An inferred receiver shared by an instance method and a classmethod wrapper, bounded by
    /// the gradual instance and class object of the method's class, which the quantified stores.
    MethodReceiver,
    /// A dimension or variadic shape declared by a shape declaration on a class or function.
    ShapeDeclaration {
        /// Whether a value must be given for it.
        required: bool,
    },
    /// Synthetic binder for the parameter of an `IntTuples` mapper.
    MapIntTuplesParameter,
    /// De Bruijn sentinel used only while comparing `MapIntTuples` lambdas.
    NormalizedMapIntTuplesParameter,
}

impl QuantifiedOrigin {
    pub fn synthetic() -> Self {
        Self::Synthetic
    }

    /// Whether the quantified is a receiver, whose bound it stores.
    fn is_receiver(&self) -> bool {
        matches!(
            self,
            Self::SelfOf | Self::UnboundMethodSelf | Self::MethodReceiver
        )
    }
}

static UNRESTRICTED: Restriction = Restriction::Unrestricted;
static SHAPE_BOUND: LazyLock<Restriction> =
    LazyLock::new(|| Restriction::Bound(Type::IntTuple(Box::new(IntTuple::shapeless()))));
static MAPPER_BOUND: LazyLock<Restriction> =
    LazyLock::new(|| Restriction::Bound(IntTuple::shapeless().to_shape_arg_type()));
static GRADUAL_SHAPE: LazyLock<Type> =
    LazyLock::new(|| Type::IntTuple(Box::new(IntTuple::shapeless())));
static GRADUAL_SIZE: LazyLock<Type> = LazyLock::new(gradual_size);

impl Restriction {
    /// The restriction of a type parameter that declares none.
    pub fn unrestricted_ref() -> &'static Restriction {
        &UNRESTRICTED
    }
}

/// The definition that a quantified belongs to, named within its module rather than by a source
/// position, so that an edit that only moves code keeps every identity: by the id of the class,
/// function or type alias (see `DefPath`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum QuantifiedAnchor {
    /// A quantified that no definition owns: a synthetic binder whose index alone tells it apart
    /// from the others with the same origin, or a legacy type variable that solving promotes in
    /// a closed `Forall`.
    None,
    Class(ClassDefId),
    Function(FuncDefIndex),
    TypeAlias(TypeAliasIndex),
    /// The parameter of a type-level lambda, by its `LambdaParamId`.
    LambdaParameter(u32),
}

/// A definition that declares PEP 695 type parameters, or that legacy type variables are type
/// parameters of: a class, a function or a type alias.
#[derive(Debug, Clone, Copy, Dupe, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TParamOwner {
    Class(ClassDefId),
    Function(FuncDefIndex),
    TypeAlias(TypeAliasIndex),
}

impl TParamOwner {
    /// The anchor of the quantifieds that the definition owns.
    pub fn anchor(self) -> QuantifiedAnchor {
        match self {
            Self::Class(id) => QuantifiedAnchor::Class(id),
            Self::Function(id) => QuantifiedAnchor::Function(id),
            Self::TypeAlias(id) => QuantifiedAnchor::TypeAlias(id),
        }
    }
}

/// A definition plus an index that disambiguates the quantifieds of the same origin that it owns,
/// such as the position of a type parameter in its definition's list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AnchorIndex {
    pub anchor: QuantifiedAnchor,
    pub index: u32,
}

impl AnchorIndex {
    pub fn new(anchor: QuantifiedAnchor, index: u32) -> Self {
        Self { anchor, index }
    }

    pub fn first(anchor: QuantifiedAnchor) -> Self {
        Self { anchor, index: 0 }
    }
}

/// Deterministic identity for a `Quantified`, derived from the definition that owns it. Two
/// quantifieds are the same iff their identity is the same.
///
/// Globally unique because `module` distinguishes cross-module collisions, `anchor` pins the
/// owning definition and index, and `origin` prevents collisions between quantifieds of different
/// kinds at the same anchor. The module is named by its key, its name and path, because two files
/// can have the same module name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuantifiedIdentity {
    pub module: ModuleKey,
    pub anchor: AnchorIndex,
    pub origin: QuantifiedOrigin,
}

impl PartialOrd for QuantifiedIdentity {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QuantifiedIdentity {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.module
            .cmp(&other.module)
            .then_with(|| self.anchor.cmp(&other.anchor))
            .then_with(|| self.origin.cmp(&other.origin))
    }
}

/// Hashes the module, the anchor and which origin the identity has, with a declared origin
/// represented by its declaration's id alone: the rest of a `TParamDecl`, its module and what it
/// writes, is fixed by the declaration. Every type argument hashes its parameter's identity, so
/// hashing only what tells identities apart keeps hashing a type with type arguments cheap.
impl Hash for QuantifiedIdentity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.module.hash(state);
        self.anchor.hash(state);
        match &self.origin {
            QuantifiedOrigin::ScopedLegacy(decl)
            | QuantifiedOrigin::InferredLegacy(decl)
            | QuantifiedOrigin::Pep695(decl) => decl.id.hash(state),
            origin => mem::discriminant(origin).hash(state),
        }
    }
}

impl QuantifiedIdentity {
    pub fn new(module: ModuleKey, anchor: AnchorIndex, origin: QuantifiedOrigin) -> Self {
        Self {
            module,
            anchor,
            origin,
        }
    }
}

// These types are visit leaves. An origin can hold a type that determines a bound, which a visit
// of the quantified does not reach, as it does not reach the bound.
impl<To> Visit<To> for QuantifiedOrigin {
    const RECURSE_CONTAINS: bool = false;
    fn recurse<'a>(&'a self, _: &mut dyn FnMut(&'a To)) {}
}
impl<To> VisitMut<To> for QuantifiedOrigin {
    const RECURSE_CONTAINS: bool = false;
    fn recurse_mut(&mut self, _: &mut dyn FnMut(&mut To)) {}
}
impl<To> Visit<To> for AnchorIndex {
    const RECURSE_CONTAINS: bool = false;
    fn recurse<'a>(&'a self, _: &mut dyn FnMut(&'a To)) {}
}
impl<To> VisitMut<To> for AnchorIndex {
    const RECURSE_CONTAINS: bool = false;
    fn recurse_mut(&mut self, _: &mut dyn FnMut(&mut To)) {}
}
impl<To> Visit<To> for QuantifiedIdentity {
    const RECURSE_CONTAINS: bool = false;
    fn recurse<'a>(&'a self, _: &mut dyn FnMut(&'a To)) {}
}
impl<To> VisitMut<To> for QuantifiedIdentity {
    const RECURSE_CONTAINS: bool = false;
    fn recurse_mut(&mut self, _: &mut dyn FnMut(&mut To)) {}
}

#[derive(Debug, Clone, Eq)]
#[derive(Visit, VisitMut, TypeEq)]
pub struct Quantified {
    /// Deterministic identity based on source location.
    identity: QuantifiedIdentity,
    pub name: Name,
    pub kind: QuantifiedKind,
    /// The bound of a receiver (`SelfOf`, `UnboundMethodSelf` or `MethodReceiver`). It is the type
    /// of the receiver rather than something a declaration determines: it can be any
    /// specialization of the receiver's class and can contain solver variables, so it is part of
    /// this type, which visits it, but not of the identity. `None` for every other origin.
    receiver_bound: Option<Box<Restriction>>,
    /// The *declared* variance of this type parameter, as specified by the user.
    /// For function type parameters, variance has no meaning.
    /// We store it here for convenience of our variance inference and checking
    /// infrastructure so it can directly read it from the type.
    variance: PreInferenceVariance,
    /// Qualified owner, e.g. `"mod.func"`, set for function type params to enable
    /// disambiguation in display (e.g. `T@mod.func`).
    pub(crate) owner: Option<Name>,
    /// Set when this must either be declared by an enclosing callable or replaced with its
    /// gradual fallback at a type boundary.
    pub(crate) needs_finalization: bool,
}

impl Quantified {
    /// Clear the boundary-finalization marker and report whether it was set.
    pub fn take_finalization_marker(&mut self) -> bool {
        mem::take(&mut self.needs_finalization)
    }

    pub fn with_needs_finalization(self) -> Self {
        Self {
            needs_finalization: true,
            ..self
        }
    }
}

impl PartialEq for Quantified {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity
    }
}

impl Hash for Quantified {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.identity.hash(state);
    }
}

impl Ord for Quantified {
    fn cmp(&self, other: &Self) -> Ordering {
        // Identity is fully deterministic, so sort on it directly. Unions order their members by
        // `TypeOrd` instead, which compares owners by their definitions rather than their ids.
        self.identity.cmp(&other.identity)
    }
}

/// Quantifieds order by module, then by the definitions that own them, then by their indices in
/// those definitions and their origins. Owners that are classes, functions or type aliases compare
/// as `TypeOrd` compares them.
impl TypeOrd for Quantified {
    fn type_cmp(&self, other: &Self, ctx: &TypeOrdCtx) -> Ordering {
        if self == other {
            return Ordering::Equal;
        }
        let (x, y) = (&self.identity, &other.identity);
        x.module
            .cmp(&y.module)
            .then_with(|| match (x.anchor.anchor, y.anchor.anchor) {
                // The module is the same, and which known class a class is does not change which
                // definition it reads.
                (QuantifiedAnchor::Class(x_class), QuantifiedAnchor::Class(y_class)) => {
                    Class::new(x.module, x_class, None)
                        .type_cmp(&Class::new(y.module, y_class, None), ctx)
                }
                (
                    QuantifiedAnchor::Function(x_function),
                    QuantifiedAnchor::Function(y_function),
                ) => FuncDefId::new(x.module, x_function)
                    .type_cmp(&FuncDefId::new(y.module, y_function), ctx),
                (QuantifiedAnchor::TypeAlias(x_alias), QuantifiedAnchor::TypeAlias(y_alias)) => {
                    cmp_type_aliases(ctx.env(), (x.module, x_alias), (y.module, y_alias))
                }
                (x_anchor, y_anchor) => x_anchor.cmp(&y_anchor),
            })
            .then_with(|| x.anchor.index.cmp(&y.anchor.index))
            .then_with(|| x.origin.cmp(&y.origin))
    }
}

impl PartialOrd for Quantified {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(
    Debug, Clone, Copy, Dupe, PartialEq, Eq, PartialOrd, Ord, Hash, Display
)]
#[derive(Visit, VisitMut, TypeEq, TypeOrd)]
pub enum QuantifiedKind {
    TypeVar,
    IntVar,
    ParamSpec,
    TypeVarTuple,
}

impl QuantifiedKind {
    /// The gradual form of a type parameter of this kind that has no default.
    pub fn empty_value(self) -> Type {
        match self {
            QuantifiedKind::TypeVar => Type::any_implicit(),
            QuantifiedKind::IntVar => gradual_size(),
            QuantifiedKind::ParamSpec => Type::Ellipsis,
            QuantifiedKind::TypeVarTuple => Type::any_tuple(),
        }
    }

    fn class_type(self, stdlib: &Stdlib) -> &ClassType {
        match self {
            QuantifiedKind::TypeVar | QuantifiedKind::IntVar => stdlib.type_var(),
            QuantifiedKind::ParamSpec => stdlib.param_spec(),
            QuantifiedKind::TypeVarTuple => stdlib.type_var_tuple(),
        }
    }
}

impl Display for QuantifiedIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}@{:?}[{}]:{:?}",
            self.module.name(),
            self.anchor.anchor,
            self.anchor.index,
            self.origin,
        )
    }
}

/// A legacy type variable, declared with `TypeVar(...)`, `ParamSpec(...)`, or `TypeVarTuple(...)`.
/// Type variables order as classes do: by name, then by module, then by the path of their
/// declarations (see `cmp_defs`), and two copies of one declaration by kind. Ids are not
/// compared.
pub(crate) fn cmp_type_var_likes(
    x: &dyn TypeVarLike,
    y: &dyn TypeVarLike,
    env: &dyn TypeEnv,
) -> Ordering {
    let (x_decl, y_decl) = (x.decl(), y.decl());
    if (x_decl.module, x_decl.id) == (y_decl.module, y_decl.id) {
        return x.kind().cmp(&y.kind());
    }
    let x_row = env.declaration(x_decl.module, x_decl.id);
    let y_row = env.declaration(y_decl.module, y_decl.id);
    cmp_defs(
        (x_decl.module, &x_row.qname, x_row.path_index),
        (y_decl.module, &y_row.qname, y_row.path_index),
    )
}

pub trait TypeVarLike {
    /// The declaration of the variable.
    fn decl(&self) -> &TParamDecl;
    /// The variable's qualified name and position, which its declaration's row holds.
    fn qname<'a>(&self, env: &'a dyn TypeEnv) -> &'a QName {
        &env.declaration(self.decl().module, self.decl().id).qname
    }
    /// The variable's name.
    fn name<'a>(&self, env: &'a dyn TypeEnv) -> &'a Name {
        self.qname(env).id()
    }

    fn kind(&self) -> QuantifiedKind;
    /// The default of the variable, which its declaration's answer holds.
    fn default<'a>(&'a self, env: &'a dyn TypeEnv) -> Option<&'a Type> {
        self.decl().default(env)
    }
    /// The gradual form of the variable: its default with every type variable in it replaced by
    /// its own gradual form, stopping at this variable, as `Quantified::as_gradual_type` does.
    fn as_gradual_type(&self, env: &dyn TypeEnv) -> Type {
        Quantified::gradual_type_of_default(
            self.kind(),
            self.default(env),
            &mut vec![*self.decl()],
            env,
        )
    }
    /// The bound or constraints of the variable, which its declaration's answer holds.
    fn restriction<'a>(&'a self, env: &'a dyn TypeEnv) -> &'a Restriction {
        self.decl().restriction(env)
    }
    /// The kind of restriction that the variable's declaration writes, which needs no lookup.
    fn restriction_kind(&self) -> RestrictionKind {
        self.decl().restriction_kind
    }
    /// The domain of the variable's `Flag` bound, if it has a valid one.
    fn flag_domain(&self, env: &dyn TypeEnv) -> Option<FlagDomain> {
        self.decl().flag_domain(env)
    }
    /// The variance of the variable, which its declaration's answer holds if it declares one.
    fn variance(&self, env: &dyn TypeEnv) -> PreInferenceVariance {
        self.decl().variance(env)
    }
}

impl Quantified {
    pub fn new(
        identity: QuantifiedIdentity,
        name: Name,
        kind: QuantifiedKind,
        variance: PreInferenceVariance,
    ) -> Self {
        debug_assert!(
            !identity.origin.is_receiver(),
            "a receiver is created with its bound by `Quantified::receiver`"
        );
        Quantified {
            identity,
            name,
            kind,
            receiver_bound: None,
            variance,
            owner: None,
            needs_finalization: false,
        }
    }

    /// A receiver type parameter (see `QuantifiedOrigin::is_receiver`), bounded by `bound`.
    pub fn receiver(identity: QuantifiedIdentity, name: Name, bound: Type) -> Self {
        debug_assert!(identity.origin.is_receiver());
        Quantified {
            identity,
            name,
            kind: QuantifiedKind::TypeVar,
            receiver_bound: Some(Box::new(Restriction::Bound(bound))),
            variance: PreInferenceVariance::Undefined,
            owner: None,
            needs_finalization: false,
        }
    }

    pub fn with_owner(mut self, owner: Name) -> Self {
        self.owner = Some(owner);
        self
    }

    pub fn type_var(
        name: Name,
        identity: QuantifiedIdentity,
        variance: PreInferenceVariance,
    ) -> Self {
        Self::new(identity, name, QuantifiedKind::TypeVar, variance)
    }

    pub fn from_type_var_like(
        x: &dyn TypeVarLike,
        identity: QuantifiedIdentity,
        env: &dyn TypeEnv,
    ) -> Self {
        Self::new(identity, x.name(env).clone(), x.kind(), x.variance(env))
    }

    pub fn to_type(self, heap: &TypeHeap) -> Type {
        heap.mk_quantified(self)
    }

    pub fn to_value(self) -> Type {
        Type::QuantifiedValue(Box::new(self))
    }

    pub fn class_type<'a>(&self, stdlib: &'a Stdlib) -> &'a ClassType {
        self.kind.class_type(stdlib)
    }

    pub fn name(&self) -> &Name {
        &self.name
    }

    pub fn kind(&self) -> QuantifiedKind {
        self.kind
    }

    /// Display this type parameter name with the `*`/`**` kind prefix
    /// (e.g. `*Ts` for TypeVarTuple, `**P` for ParamSpec).
    pub fn display_name_with_prefix(&self) -> impl Display + '_ {
        Fmt(move |f| {
            if self.is_param_spec() {
                write!(f, "**")?;
            } else if self.is_type_var_tuple() {
                write!(f, "*")?;
            }
            write!(f, "{}", self.name)
        })
    }

    /// Display this type parameter with its bounds/constraints and `default`, in the format used
    /// for type parameter lists (e.g. `T: int = str`).
    pub(crate) fn display_with_bounds<'a>(
        &'a self,
        default: Option<&'a Type>,
        env: &'a dyn TypeEnv,
    ) -> impl Display + 'a {
        Fmt(move |f| {
            write!(f, "{}", self.display_name_with_prefix())?;
            match self.restriction(env) {
                Restriction::Bound(t) => write!(f, ": {}", t.display_with(env))?,
                Restriction::Constraints(ts) => {
                    write!(f, ": (")?;
                    for (i, t) in ts.iter().enumerate() {
                        if i > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{}", t.display_with(env))?;
                    }
                    write!(f, ")")?;
                }
                Restriction::ShapeExtension(extension) => write!(f, ": {extension}")?,
                Restriction::Unrestricted => {}
            }
            if let Some(default) = default {
                write!(f, " = {}", default.display_with(env))?;
            }
            Ok(())
        })
    }

    pub fn variance(&self) -> PreInferenceVariance {
        self.variance
    }

    /// The bound or constraints of this type parameter.
    pub fn restriction<'a, E: TypeEnv + ?Sized>(&'a self, env: &'a E) -> &'a Restriction {
        match &self.identity.origin {
            QuantifiedOrigin::Pep695(decl)
            | QuantifiedOrigin::ScopedLegacy(decl)
            | QuantifiedOrigin::InferredLegacy(decl) => decl.restriction(env),
            QuantifiedOrigin::ShapeDeclaration { .. } if self.kind == QuantifiedKind::TypeVar => {
                &SHAPE_BOUND
            }
            QuantifiedOrigin::MapIntTuplesParameter => &MAPPER_BOUND,
            QuantifiedOrigin::SelfOf
            | QuantifiedOrigin::UnboundMethodSelf
            | QuantifiedOrigin::MethodReceiver => self
                .receiver_bound
                .as_deref()
                .expect("`Quantified::receiver` stores a receiver's bound"),
            QuantifiedOrigin::ShapeDeclaration { .. }
            | QuantifiedOrigin::Synthetic
            | QuantifiedOrigin::NormalizedMapIntTuplesParameter => &UNRESTRICTED,
        }
    }

    /// The kind of this quantified's restriction, which needs no lookup.
    pub fn restriction_kind(&self) -> RestrictionKind {
        match &self.identity.origin {
            QuantifiedOrigin::Pep695(decl)
            | QuantifiedOrigin::ScopedLegacy(decl)
            | QuantifiedOrigin::InferredLegacy(decl) => decl.restriction_kind,
            QuantifiedOrigin::SelfOf
            | QuantifiedOrigin::UnboundMethodSelf
            | QuantifiedOrigin::MethodReceiver
            | QuantifiedOrigin::MapIntTuplesParameter => RestrictionKind::Ordinary,
            QuantifiedOrigin::ShapeDeclaration { .. } if self.kind == QuantifiedKind::TypeVar => {
                RestrictionKind::Ordinary
            }
            QuantifiedOrigin::ShapeDeclaration { .. }
            | QuantifiedOrigin::Synthetic
            | QuantifiedOrigin::NormalizedMapIntTuplesParameter => RestrictionKind::Unrestricted,
        }
    }

    /// The domain of this quantified's `Flag` bound, if it has a valid one. A quantified without
    /// a `Flag` bound needs no lookup.
    pub fn flag_domain<E: TypeEnv + ?Sized>(&self, env: &E) -> Option<FlagDomain> {
        if self.restriction_kind() == RestrictionKind::Flag {
            self.restriction(env).flag_domain()
        } else {
            None
        }
    }

    /// Whether this quantified needs one direct runtime parameter as its specialization source
    /// (see `Restriction::uses_direct_value_source`). A quantified without a shape-extension
    /// bound needs no lookup.
    pub fn uses_direct_value_source<E: TypeEnv + ?Sized>(&self, env: &E) -> bool {
        match self.restriction_kind() {
            RestrictionKind::Unrestricted | RestrictionKind::Ordinary => false,
            RestrictionKind::Flag | RestrictionKind::Index | RestrictionKind::NamedInts => {
                self.restriction(env).uses_direct_value_source()
            }
        }
    }

    /// Whether this type parameter declares a default, which needs no lookup.
    pub fn has_default(&self) -> bool {
        match &self.identity.origin {
            QuantifiedOrigin::Pep695(decl)
            | QuantifiedOrigin::ScopedLegacy(decl)
            | QuantifiedOrigin::InferredLegacy(decl) => decl.has_default,
            QuantifiedOrigin::ShapeDeclaration { required } => !required,
            QuantifiedOrigin::SelfOf
            | QuantifiedOrigin::UnboundMethodSelf
            | QuantifiedOrigin::MethodReceiver
            | QuantifiedOrigin::Synthetic
            | QuantifiedOrigin::MapIntTuplesParameter
            | QuantifiedOrigin::NormalizedMapIntTuplesParameter => false,
        }
    }

    /// The default of this type parameter, if it declares one. The default of a legacy type
    /// variable names other type variables as declared; `TParams::default_in_scope` gives it in
    /// terms of the other type parameters of a definition.
    pub fn default<'a, E: TypeEnv + ?Sized>(&'a self, env: &'a E) -> Option<&'a Type> {
        match &self.identity.origin {
            QuantifiedOrigin::Pep695(decl)
            | QuantifiedOrigin::ScopedLegacy(decl)
            | QuantifiedOrigin::InferredLegacy(decl) => decl.default(env),
            QuantifiedOrigin::ShapeDeclaration { required: false } => match self.kind {
                QuantifiedKind::TypeVar => Some(&GRADUAL_SHAPE),
                _ => Some(&GRADUAL_SIZE),
            },
            QuantifiedOrigin::ShapeDeclaration { required: true }
            | QuantifiedOrigin::SelfOf
            | QuantifiedOrigin::UnboundMethodSelf
            | QuantifiedOrigin::MethodReceiver
            | QuantifiedOrigin::Synthetic
            | QuantifiedOrigin::MapIntTuplesParameter
            | QuantifiedOrigin::NormalizedMapIntTuplesParameter => None,
        }
    }

    pub fn is_type_var(&self) -> bool {
        matches!(self.kind, QuantifiedKind::TypeVar | QuantifiedKind::IntVar)
    }

    pub fn is_param_spec(&self) -> bool {
        matches!(self.kind, QuantifiedKind::ParamSpec)
    }

    pub fn is_type_var_tuple(&self) -> bool {
        matches!(self.kind, QuantifiedKind::TypeVarTuple)
    }

    pub fn identity(&self) -> &QuantifiedIdentity {
        &self.identity
    }

    pub(crate) fn normalized_map_int_tuples_parameter_depth(&self) -> Option<u32> {
        (self.identity.origin == QuantifiedOrigin::NormalizedMapIntTuplesParameter)
            .then_some(self.identity.anchor.index)
    }

    /// The gradual form of a type parameter of kind `kind` whose default is `default`: the default
    /// with every type variable in it replaced by its own gradual form.
    pub fn as_gradual_type_helper<E: TypeEnv + ?Sized>(
        kind: QuantifiedKind,
        default: Option<&Type>,
        env: &E,
    ) -> Type {
        Self::gradual_type_of_default(kind, default, &mut Vec::new(), env)
    }

    /// Like `as_gradual_type_helper`, where `expanding` holds the declarations whose defaults are
    /// being replaced. A legacy default can name its own type variable or one whose default names
    /// it back (`T = TypeVar("T", default=list["T"])`), so a type variable whose default is being
    /// replaced gets the gradual form of its kind rather than its default again.
    fn gradual_type_of_default<E: TypeEnv + ?Sized>(
        kind: QuantifiedKind,
        default: Option<&Type>,
        expanding: &mut Vec<TParamDecl>,
        env: &E,
    ) -> Type {
        Self::try_gradual_type_of_default(kind, default, expanding, env, 0, &mut |_, depth| {
            Ok::<_, Infallible>(depth)
        })
        .unwrap_or_else(|never| match never {})
    }

    fn try_gradual_type_of_default<E: TypeEnv + ?Sized, Limit>(
        kind: QuantifiedKind,
        default: Option<&Type>,
        expanding: &mut Vec<TParamDecl>,
        env: &E,
        depth: usize,
        before_copy: &mut impl FnMut(Option<&Type>, usize) -> Result<usize, Limit>,
    ) -> Result<Type, Limit> {
        let child_depth = before_copy(default, depth)? + 1;
        let Some(default) = default else {
            return Ok(kind.empty_value());
        };
        let mut result = Ok(());
        let ty = default.clone().transform(&mut |ty| {
            if result.is_err() {
                return;
            }
            let (kind, decl) = match ty {
                Type::TypeVar(t) => (QuantifiedKind::TypeVar, *t.decl()),
                Type::TypeVarTuple(t) => (QuantifiedKind::TypeVarTuple, *t.decl()),
                Type::ParamSpec(p) => (QuantifiedKind::ParamSpec, *p.decl()),
                // A declared type parameter shares `expanding` with type variables, since a cycle
                // can pass through both.
                Type::Quantified(q) => match &q.identity.origin {
                    QuantifiedOrigin::Pep695(decl)
                    | QuantifiedOrigin::ScopedLegacy(decl)
                    | QuantifiedOrigin::InferredLegacy(decl) => (q.kind(), *decl),
                    _ => {
                        match q.try_as_gradual_type_at_depth(env, child_depth, before_copy) {
                            Ok(gradual) => *ty = gradual,
                            Err(limit) => result = Err(limit),
                        }
                        return;
                    }
                },
                _ => return,
            };
            let replacement = if expanding.contains(&decl) {
                before_copy(None, child_depth).map(|_| kind.empty_value())
            } else {
                expanding.push(decl);
                let gradual = Self::try_gradual_type_of_default(
                    kind,
                    decl.default(env),
                    expanding,
                    env,
                    child_depth,
                    before_copy,
                );
                expanding.pop();
                gradual
            };
            match replacement {
                Ok(gradual) => *ty = gradual,
                Err(limit) => result = Err(limit),
            }
        });
        result.map(|()| ty)
    }

    pub fn as_gradual_type<E: TypeEnv + ?Sized>(&self, env: &E) -> Type {
        self.try_as_gradual_type(env, &mut |_, depth| Ok::<_, Infallible>(depth))
            .unwrap_or_else(|never| match never {})
    }

    /// The gradual form of the quantified, as `as_gradual_type` computes it, if it has a default.
    /// The default is read once.
    pub fn gradual_default<E: TypeEnv + ?Sized>(&self, env: &E) -> Option<Type> {
        let default = self.default(env)?;
        Some(
            self.try_gradual_type_of(Some(default), env, 0, &mut |_, depth| {
                Ok::<_, Infallible>(depth)
            })
            .unwrap_or_else(|never| match never {}),
        )
    }

    /// Compute the ordinary gradual argument, giving the caller a chance to
    /// bound every borrowed default before it is copied. `before_copy` returns
    /// the deepest position in the copied default for checking nested defaults.
    pub fn try_as_gradual_type<E: TypeEnv + ?Sized, Limit>(
        &self,
        env: &E,
        before_copy: &mut impl FnMut(Option<&Type>, usize) -> Result<usize, Limit>,
    ) -> Result<Type, Limit> {
        self.try_as_gradual_type_at_depth(env, 0, before_copy)
    }

    fn try_as_gradual_type_at_depth<E: TypeEnv + ?Sized, Limit>(
        &self,
        env: &E,
        depth: usize,
        before_copy: &mut impl FnMut(Option<&Type>, usize) -> Result<usize, Limit>,
    ) -> Result<Type, Limit> {
        self.try_gradual_type_of(self.default(env), env, depth, before_copy)
    }

    /// The gradual form of the quantified given its default, `default`.
    fn try_gradual_type_of<E: TypeEnv + ?Sized, Limit>(
        &self,
        default: Option<&Type>,
        env: &E,
        depth: usize,
        before_copy: &mut impl FnMut(Option<&Type>, usize) -> Result<usize, Limit>,
    ) -> Result<Type, Limit> {
        let mut expanding = match &self.identity.origin {
            QuantifiedOrigin::Pep695(decl)
            | QuantifiedOrigin::ScopedLegacy(decl)
            | QuantifiedOrigin::InferredLegacy(decl) => vec![*decl],
            _ => Vec::new(),
        };
        Self::try_gradual_type_of_default(
            self.kind(),
            default,
            &mut expanding,
            env,
            depth,
            before_copy,
        )
    }
}
