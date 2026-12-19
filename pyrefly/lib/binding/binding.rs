/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::fmt;
use std::fmt::Debug;
use std::fmt::Display;
use std::hash::Hash;
use std::num::NonZeroU32;
use std::sync::Arc;

use dupe::Dupe;
use pyrefly_derive::TypeEq;
use pyrefly_derive::Visit;
use pyrefly_derive::VisitMut;
use pyrefly_graph::index::Idx;
use pyrefly_python::docstring::DocRanges;
use pyrefly_python::dunder;
use pyrefly_python::module::Module;
use pyrefly_python::module_name::ModuleName;
use pyrefly_python::nesting_context::NestingContext;
use pyrefly_python::short_identifier::ShortIdentifier;
use pyrefly_python::symbol_kind::SymbolKind;
use pyrefly_types::annotation::Annotation;
use pyrefly_types::class::AttrsFieldSpecifierKind;
use pyrefly_types::class::Class;
use pyrefly_types::class::ClassDefId;
use pyrefly_types::declaration::DeclarationId;
use pyrefly_types::env::TypeEnv;
use pyrefly_types::equality::TypeEq;
use pyrefly_types::equality::TypeEqCtx;
use pyrefly_types::function::BodyKind;
use pyrefly_types::function::Deprecation;
use pyrefly_types::function::FuncDefIndex;
use pyrefly_types::globals::ImplicitGlobal;
use pyrefly_types::heap::TypeHeap;
use pyrefly_types::quantified::AnchorIndex;
use pyrefly_types::quantified::Quantified;
use pyrefly_types::quantified::QuantifiedAnchor;
use pyrefly_types::quantified::QuantifiedIdentity;
use pyrefly_types::quantified::QuantifiedKind;
use pyrefly_types::quantified::TParamDecl;
use pyrefly_types::sentinel::SentinelName;
use pyrefly_types::special_form::SpecialForm;
use pyrefly_types::stdlib::Stdlib;
use pyrefly_types::type_alias::TypeAlias;
use pyrefly_types::type_alias::TypeAliasIndex;
use pyrefly_types::type_info::JoinStyle;
use pyrefly_types::type_info::TypeInfo;
use pyrefly_types::type_level_dsl::ParsedTypeShapeDslFunction;
use pyrefly_types::type_var::PreInferenceVariance;
use pyrefly_types::type_var::Restriction;
use pyrefly_types::types::AnyStyle;
use pyrefly_types::types::TParams;
use pyrefly_types::types::Type;
use pyrefly_util::assert_bytes;
use pyrefly_util::assert_words;
use pyrefly_util::display::DisplayWith;
use pyrefly_util::display::DisplayWithCtx;
use pyrefly_util::display::intersperse_iter;
use pyrefly_util::visit::Visit;
use pyrefly_util::visit::VisitMut;
use ruff_python_ast::Expr;
use ruff_python_ast::ExprAttribute;
use ruff_python_ast::ExprCall;
use ruff_python_ast::ExprSubscript;
use ruff_python_ast::ExprYield;
use ruff_python_ast::ExprYieldFrom;
use ruff_python_ast::Identifier;
use ruff_python_ast::Keyword;
use ruff_python_ast::Parameters;
use ruff_python_ast::StmtAugAssign;
use ruff_python_ast::StmtClassDef;
use ruff_python_ast::StmtFunctionDef;
use ruff_python_ast::TypeParams;
use ruff_python_ast::name::Name;
use ruff_text_size::Ranged;
use ruff_text_size::TextRange;
use ruff_text_size::TextSize;
use starlark_map::small_map::SmallMap;
use starlark_map::small_set::SmallSet;

use crate::alt::class::class_field::ClassField;
use crate::alt::class::variance_inference::VarianceMap;
use crate::alt::solve::TypeFormContext;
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
use crate::binding::base_class::BaseClass;
use crate::binding::bindings::BindingEntry;
use crate::binding::bindings::BindingTable;
use crate::binding::bindings::Bindings;
use crate::binding::bindings::InitializationStatus;
use crate::binding::bindings::UnsetNodeId;
use crate::binding::classmethod::MethodReceiverKind;
use crate::binding::django::DjangoFieldInfo;
use crate::binding::narrow::NarrowOp;
use crate::binding::narrow::NarrowingSubject;
use crate::binding::pydantic::PydanticConfigDict;
use crate::binding::scope::is_constant_name;
use crate::binding::shape_type::TypeParameterBound;
use crate::binding::table::TableKeyed;
use crate::export::special::SpecialExport;
use crate::state::state::ClassRead;
use crate::state::state::ClassReadLog;
use crate::state::state::ModuleChanges;

assert_words!(Key, 2);
assert_bytes!(KeyExpect, 12);
assert_bytes!(KeyTypeAlias, 8);
assert_bytes!(KeyTParamRestriction, 8);
assert_bytes!(KeyTParamDefault, 8);
assert_bytes!(KeySentinelName, 8);
assert_bytes!(KeyTParamVariance, 8);
assert_bytes!(KeyRead, 8);
assert_words!(KeyExport, 2);
assert_words!(KeyClass, 1);
assert_bytes!(KeyTParams, 8);
assert_bytes!(KeyClassBaseType, 8);
assert_words!(KeyClassField, 3);
assert_bytes!(KeyClassSynthesizedFields, 8);
assert_bytes!(KeyClassChecks, 8);
assert_bytes!(KeyAnnotation, 12);
assert_bytes!(KeyClassMetadata, 8);
assert_bytes!(KeyClassDeprecation, 8);
assert_bytes!(BindingClassDeprecation, 4);
assert_bytes!(KeyDjangoRelations, 0);
assert_bytes!(KeyClassMro, 8);
assert_bytes!(KeyClassDisjointBase, 8);
assert_bytes!(KeyAbstractClassCheck, 8);
assert_words!(KeyLegacyTypeParams, 1);
assert_words!(KeyYield, 1);
assert_words!(KeyYieldFrom, 1);
assert_words!(KeyDecorator, 1);
assert_words!(KeyDecoratedFunction, 1);
assert_words!(KeyUndecoratedFunction, 1);

assert_words!(Binding, 4);
assert_words!(BindingExpect, 8);
assert_words!(BindingTypeAlias, 6);
assert_words!(BindingAnnotation, 11);
assert_words!(BindingClass, 10);
assert_words!(BindingTParams, 6);
assert_words!(BindingClassBaseType, 3);
assert_words!(BindingClassMetadata, 11);
assert_words!(BindingDjangoRelations, 2);
assert_bytes!(BindingClassMro, 4);
assert_bytes!(BindingClassChecks, 4);
assert_bytes!(BindingClassDisjointBase, 4);
assert_bytes!(BindingAbstractClassCheck, 4);
assert_words!(BindingClassField, 11);
assert_words!(BindingClassSynthesizedFields, 2);
assert_bytes!(BindingLegacyTypeParams, 48);
assert_words!(BindingYield, 4);
assert_words!(BindingYieldFrom, 4);
assert_bytes!(ReadEntry, 8);
assert_words!(BindingDecorator, 10);
assert_bytes!(BindingDecoratedFunction, 24);
assert_words!(BindingUndecoratedFunction, 15);

#[derive(Clone, Dupe, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum AnyIdx {
    Key(Idx<Key>),
    KeyExpect(Idx<KeyExpect>),
    KeyTypeAlias(Idx<KeyTypeAlias>),
    KeyTParamRestriction(Idx<KeyTParamRestriction>),
    KeyTParamDefault(Idx<KeyTParamDefault>),
    KeySentinelName(Idx<KeySentinelName>),
    KeyTParamVariance(Idx<KeyTParamVariance>),
    KeyClass(Idx<KeyClass>),
    KeyTParams(Idx<KeyTParams>),
    KeyClassBaseType(Idx<KeyClassBaseType>),
    KeyClassField(Idx<KeyClassField>),
    KeyVariance(Idx<KeyVariance>),
    KeyClassChecks(Idx<KeyClassChecks>),
    KeyClassSynthesizedFields(Idx<KeyClassSynthesizedFields>),
    KeyExport(Idx<KeyExport>),
    KeyDecorator(Idx<KeyDecorator>),
    KeyDecoratedFunction(Idx<KeyDecoratedFunction>),
    KeyUndecoratedFunction(Idx<KeyUndecoratedFunction>),
    KeyAnnotation(Idx<KeyAnnotation>),
    KeyClassMetadata(Idx<KeyClassMetadata>),
    KeyClassDeprecation(Idx<KeyClassDeprecation>),
    KeyDjangoRelations(Idx<KeyDjangoRelations>),
    KeyClassMro(Idx<KeyClassMro>),
    KeyClassDisjointBase(Idx<KeyClassDisjointBase>),
    KeyAbstractClassCheck(Idx<KeyAbstractClassCheck>),
    KeyLegacyTypeParams(Idx<KeyLegacyTypeParams>),
    KeyYield(Idx<KeyYield>),
    KeyYieldFrom(Idx<KeyYieldFrom>),
}

/// Dispatches a method call on `self` based on the variant of an `AnyIdx`.
///
/// This macro reduces boilerplate by generating a match statement that covers all
/// `AnyIdx` variants, extracting the typed index and calling the specified method
/// with the appropriate type parameter.
///
/// # Usage
///
/// ```ignore
/// // For methods that take only the dereferenced idx:
/// dispatch_anyidx!(any_idx, self, check_calculation_written)
///
/// // For methods that take idx and additional arguments:
/// dispatch_anyidx!(any_idx, self, commit_typed, result)
/// ```
///
/// The extracted index is passed to the method, and the method is called with
/// the variant's type as the type parameter.
#[macro_export]
macro_rules! dispatch_anyidx {
    // Pattern for methods that take only the dereferenced idx (*idx)
    ($any_idx:expr, $self:ident, $method:ident) => {
        match $any_idx {
            AnyIdx::Key(idx) => $self.$method::<$crate::binding::binding::Key>(*idx),
            AnyIdx::KeyExpect(idx) => $self.$method::<$crate::binding::binding::KeyExpect>(*idx),
            AnyIdx::KeyTypeAlias(idx) => {
                $self.$method::<$crate::binding::binding::KeyTypeAlias>(*idx)
            }
            AnyIdx::KeyClass(idx) => $self.$method::<$crate::binding::binding::KeyClass>(*idx),
            AnyIdx::KeyTParams(idx) => $self.$method::<$crate::binding::binding::KeyTParams>(*idx),
            AnyIdx::KeyClassBaseType(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassBaseType>(*idx)
            }
            AnyIdx::KeyClassField(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassField>(*idx)
            }
            AnyIdx::KeyVariance(idx) => {
                $self.$method::<$crate::binding::binding::KeyVariance>(*idx)
            }
            AnyIdx::KeyClassSynthesizedFields(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassSynthesizedFields>(*idx)
            }
            AnyIdx::KeyExport(idx) => $self.$method::<$crate::binding::binding::KeyExport>(*idx),
            AnyIdx::KeyDecorator(idx) => {
                $self.$method::<$crate::binding::binding::KeyDecorator>(*idx)
            }
            AnyIdx::KeyDecoratedFunction(idx) => {
                $self.$method::<$crate::binding::binding::KeyDecoratedFunction>(*idx)
            }
            AnyIdx::KeyUndecoratedFunction(idx) => {
                $self.$method::<$crate::binding::binding::KeyUndecoratedFunction>(*idx)
            }
            AnyIdx::KeyAnnotation(idx) => {
                $self.$method::<$crate::binding::binding::KeyAnnotation>(*idx)
            }
            AnyIdx::KeyClassDeprecation(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassDeprecation>(*idx)
            }
            AnyIdx::KeyClassMetadata(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassMetadata>(*idx)
            }
            AnyIdx::KeyDjangoRelations(idx) => {
                $self.$method::<$crate::binding::binding::KeyDjangoRelations>(*idx)
            }
            AnyIdx::KeyClassMro(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassMro>(*idx)
            }
            AnyIdx::KeyClassDisjointBase(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassDisjointBase>(*idx)
            }
            AnyIdx::KeyAbstractClassCheck(idx) => {
                $self.$method::<$crate::binding::binding::KeyAbstractClassCheck>(*idx)
            }
            AnyIdx::KeyLegacyTypeParams(idx) => {
                $self.$method::<$crate::binding::binding::KeyLegacyTypeParams>(*idx)
            }
            AnyIdx::KeyTParamRestriction(idx) => {
                $self.$method::<$crate::binding::binding::KeyTParamRestriction>(*idx)
            }
            AnyIdx::KeyTParamDefault(idx) => {
                $self.$method::<$crate::binding::binding::KeyTParamDefault>(*idx)
            }
            AnyIdx::KeySentinelName(idx) => {
                $self.$method::<$crate::binding::binding::KeySentinelName>(*idx)
            }
            AnyIdx::KeyTParamVariance(idx) => {
                $self.$method::<$crate::binding::binding::KeyTParamVariance>(*idx)
            }
            AnyIdx::KeyYield(idx) => $self.$method::<$crate::binding::binding::KeyYield>(*idx),
            AnyIdx::KeyYieldFrom(idx) => {
                $self.$method::<$crate::binding::binding::KeyYieldFrom>(*idx)
            }
            AnyIdx::KeyClassChecks(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassChecks>(*idx)
            }
        }
    };
    // Pattern for methods that take idx (dereferenced) and additional arguments
    ($any_idx:expr, $self:ident, $method:ident, $($args:expr),+) => {
        match $any_idx {
            AnyIdx::Key(idx) => $self.$method::<$crate::binding::binding::Key>(*idx, $($args),+),
            AnyIdx::KeyExpect(idx) => {
                $self.$method::<$crate::binding::binding::KeyExpect>(*idx, $($args),+)
            }
            AnyIdx::KeyTypeAlias(idx) => {
                $self.$method::<$crate::binding::binding::KeyTypeAlias>(*idx, $($args),+)
            }
            AnyIdx::KeyClass(idx) => {
                $self.$method::<$crate::binding::binding::KeyClass>(*idx, $($args),+)
            }
            AnyIdx::KeyTParams(idx) => {
                $self.$method::<$crate::binding::binding::KeyTParams>(*idx, $($args),+)
            }
            AnyIdx::KeyClassBaseType(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassBaseType>(*idx, $($args),+)
            }
            AnyIdx::KeyClassField(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassField>(*idx, $($args),+)
            }
            AnyIdx::KeyVariance(idx) => {
                $self.$method::<$crate::binding::binding::KeyVariance>(*idx, $($args),+)
            }
            AnyIdx::KeyClassSynthesizedFields(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassSynthesizedFields>(*idx, $($args),+)
            }
            AnyIdx::KeyExport(idx) => {
                $self.$method::<$crate::binding::binding::KeyExport>(*idx, $($args),+)
            }
            AnyIdx::KeyDecorator(idx) => {
                $self.$method::<$crate::binding::binding::KeyDecorator>(*idx, $($args),+)
            }
            AnyIdx::KeyDecoratedFunction(idx) => {
                $self.$method::<$crate::binding::binding::KeyDecoratedFunction>(*idx, $($args),+)
            }
            AnyIdx::KeyUndecoratedFunction(idx) => {
                $self.$method::<$crate::binding::binding::KeyUndecoratedFunction>(*idx, $($args),+)
            }
            AnyIdx::KeyAnnotation(idx) => {
                $self.$method::<$crate::binding::binding::KeyAnnotation>(*idx, $($args),+)
            }
            AnyIdx::KeyClassDeprecation(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassDeprecation>(*idx, $($args),+)
            }
            AnyIdx::KeyClassMetadata(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassMetadata>(*idx, $($args),+)
            }
            AnyIdx::KeyDjangoRelations(idx) => {
                $self.$method::<$crate::binding::binding::KeyDjangoRelations>(*idx, $($args),+)
            }
            AnyIdx::KeyClassMro(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassMro>(*idx, $($args),+)
            }
            AnyIdx::KeyClassDisjointBase(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassDisjointBase>(*idx, $($args),+)
            }
            AnyIdx::KeyAbstractClassCheck(idx) => {
                $self.$method::<$crate::binding::binding::KeyAbstractClassCheck>(*idx, $($args),+)
            }
            AnyIdx::KeyLegacyTypeParams(idx) => {
                $self.$method::<$crate::binding::binding::KeyLegacyTypeParams>(*idx, $($args),+)
            }
            AnyIdx::KeyTParamRestriction(idx) => {
                $self.$method::<$crate::binding::binding::KeyTParamRestriction>(*idx, $($args),+)
            }
            AnyIdx::KeyTParamDefault(idx) => {
                $self.$method::<$crate::binding::binding::KeyTParamDefault>(*idx, $($args),+)
            }
            AnyIdx::KeySentinelName(idx) => {
                $self.$method::<$crate::binding::binding::KeySentinelName>(*idx, $($args),+)
            }
            AnyIdx::KeyTParamVariance(idx) => {
                $self.$method::<$crate::binding::binding::KeyTParamVariance>(*idx, $($args),+)
            }
            AnyIdx::KeyYield(idx) => {
                $self.$method::<$crate::binding::binding::KeyYield>(*idx, $($args),+)
            }
            AnyIdx::KeyYieldFrom(idx) => {
                $self.$method::<$crate::binding::binding::KeyYieldFrom>(*idx, $($args),+)
            }
            AnyIdx::KeyClassChecks(idx) => {
                $self.$method::<$crate::binding::binding::KeyClassChecks>(*idx, $($args),+)
            }
        }
    };
}

impl DisplayWith<Bindings> for AnyIdx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        match self {
            Self::Key(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyExpect(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyTypeAlias(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyTParamRestriction(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyTParamDefault(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeySentinelName(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyTParamVariance(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyClass(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyTParams(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyClassBaseType(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyClassField(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyVariance(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyClassChecks(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyClassSynthesizedFields(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyExport(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyDecorator(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyDecoratedFunction(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyUndecoratedFunction(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyAnnotation(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyClassMetadata(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyClassDeprecation(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyDjangoRelations(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyClassMro(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyClassDisjointBase(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyAbstractClassCheck(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyLegacyTypeParams(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyYield(idx) => write!(f, "{}", ctx.display(*idx)),
            Self::KeyYieldFrom(idx) => write!(f, "{}", ctx.display(*idx)),
        }
    }
}

/// A type-erased exported key, used for fine-grained dependency tracking.
/// Unlike `AnyIdx`, this stores the key itself rather than an index into a bindings table.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AnyExportedKey {
    KeyTParams(KeyTParams),
    KeyClassBaseType(KeyClassBaseType),
    KeyClassField(KeyClassField),
    KeyClassSynthesizedFields(KeyClassSynthesizedFields),
    KeyVariance(KeyVariance),
    KeyExport(KeyExport),
    KeyClassMetadata(KeyClassMetadata),
    KeyClassDeprecation(KeyClassDeprecation),
    KeyDjangoRelations(KeyDjangoRelations),
    KeyClassMro(KeyClassMro),
    KeyClassDisjointBase(KeyClassDisjointBase),
    KeyAbstractClassCheck(KeyAbstractClassCheck),
    KeyTypeAlias(KeyTypeAlias),
    KeyTParamRestriction(KeyTParamRestriction),
    KeyTParamDefault(KeyTParamDefault),
    KeySentinelName(KeySentinelName),
    KeyTParamVariance(KeyTParamVariance),
}

/// Any key that sets `EXPORTED` to `true` should not include positions
/// Incremental updates depend on knowing when a file's exports changed, which uses equality between exported keys
/// Moving code around should not cause all dependencies to be re-checked
pub(crate) trait Keyed: Hash + Eq + Clone + DisplayWith<Module> + Debug + 'static {
    const EXPORTED: bool = false;
    type Value: Debug + DisplayWith<Bindings>;
    type Answer: Clone
        + Debug
        + for<'e> DisplayWith<dyn TypeEnv + 'e>
        + TypeEq
        + Visit<Type>
        + VisitMut<Type>
        + Send
        + Sync;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx;

    /// Resolve the source range for this key, given access to the bindings.
    /// Keys with a real source position can ignore bindings and return
    /// `self.range()`. Keys without a position should look up their binding.
    fn range_with(idx: Idx<Self>, bindings: &Bindings) -> TextRange
    where
        BindingTable: TableKeyed<Self, Value = BindingEntry<Self>>;

    /// Convert this key to an AnyExportedKey if it is an exported key.
    /// Returns None for non-exported keys.
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        None
    }

    /// Record in `changed` that the answer of this exported key differs between the old and the
    /// new version of its module, where `None` means that the key does not exist in that version.
    fn add_changed_answer(
        &self,
        old: Option<&Self::Answer>,
        new: Option<&Self::Answer>,
        _ctx: &mut TypeEqCtx,
        changed: &mut ModuleChanges,
    ) {
        if let Some(key) = self.try_to_anykey() {
            if old.is_some() && new.is_some() {
                changed.add_key(key);
            } else {
                changed.add_key_existence(key);
            }
        }
    }
}

/// Should be equivalent to Keyed<EXPORTED=true>.
/// Once `associated_const_equality` is stabilised, can switch to that.
pub(crate) trait Exported: Keyed {
    fn to_anykey(&self) -> AnyExportedKey {
        self.try_to_anykey()
            .expect("an exported key converts to an `AnyExportedKey`")
    }
}

/// Implements `Keyed::range_with` with the body of a closure whose parameters name the index of
/// the key and the bindings.
macro_rules! range_with {
    (|$idx:ident, $bindings:ident| $body:expr) => {
        fn range_with($idx: Idx<Self>, $bindings: &Bindings) -> TextRange
        where
            BindingTable: TableKeyed<Self, Value = BindingEntry<Self>>,
        {
            $body
        }
    };
}

impl Keyed for Key {
    type Value = Binding;
    type Answer = TypeInfo;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::Key(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(idx).range());
}
impl Keyed for KeyExpect {
    type Value = BindingExpect;
    type Answer = EmptyAnswer;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyExpect(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(idx).range());
}
impl Keyed for KeyTypeAlias {
    const EXPORTED: bool = true;
    type Value = BindingTypeAlias;
    type Answer = TypeAlias;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyTypeAlias(idx)
    }
    range_with!(|idx, bindings| {
        match bindings.get(idx) {
            BindingTypeAlias::Legacy { range, .. }
            | BindingTypeAlias::Scoped { range, .. }
            | BindingTypeAlias::TypeAliasType { range, .. } => *range,
        }
    });
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyTypeAlias(self.clone()))
    }
}
impl Exported for KeyTypeAlias {}
impl Keyed for KeyClassChecks {
    type Value = BindingClassChecks;
    type Answer = EmptyAnswer;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyClassChecks(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(bindings.get(idx).class_idx).range());
}
impl Keyed for KeyClass {
    type Value = BindingClass;
    type Answer = NoneIfRecursive<Class>;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyClass(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(idx).range());
}
impl Keyed for KeyTParams {
    const EXPORTED: bool = true;
    type Value = BindingTParams;
    type Answer = Arc<TParams>;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyTParams(idx)
    }
    range_with!(|idx, bindings| bindings.get(idx).name.range());
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyTParams(self.clone()))
    }
}
impl Exported for KeyTParams {}
impl Keyed for KeyClassBaseType {
    const EXPORTED: bool = true;
    type Value = BindingClassBaseType;
    type Answer = ClassBases;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyClassBaseType(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(bindings.get(idx).class_idx).range());
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyClassBaseType(self.clone()))
    }
}
impl Exported for KeyClassBaseType {}
impl Keyed for KeyClassField {
    const EXPORTED: bool = true;
    type Value = BindingClassField;
    type Answer = ClassField;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyClassField(idx)
    }
    range_with!(|idx, bindings| bindings.get(idx).range);
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyClassField(self.clone()))
    }
}
impl Exported for KeyClassField {}
impl Keyed for KeyClassSynthesizedFields {
    const EXPORTED: bool = true;
    type Value = BindingClassSynthesizedFields;
    type Answer = ClassSynthesizedFields;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyClassSynthesizedFields(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(bindings.get(idx).class_idx).range());
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyClassSynthesizedFields(self.clone()))
    }
    /// Attribute lookup reads synthesized fields by name (`ModuleDep::SynthesizedField`), so
    /// besides the change to the whole answer, record each name whose field differs.
    fn add_changed_answer(
        &self,
        old: Option<&ClassSynthesizedFields>,
        new: Option<&ClassSynthesizedFields>,
        ctx: &mut TypeEqCtx,
        changed: &mut ModuleChanges,
    ) {
        changed.add_key(self.to_anykey());
        let mut fields = ClassReadLog::default();
        for name in old
            .into_iter()
            .chain(new)
            .flat_map(|fields| fields.fields().map(|(name, _)| name))
        {
            let old_field = old.and_then(|fields| fields.get(name));
            let new_field = new.and_then(|fields| fields.get(name));
            if !old_field.type_eq(&new_field, ctx) {
                fields.push(ClassRead::field(self.0, name));
            }
        }
        changed.0.classes.extend(fields);
    }
}
impl Exported for KeyClassSynthesizedFields {}
impl Keyed for KeyVariance {
    const EXPORTED: bool = true;
    type Value = BindingVariance;
    type Answer = VarianceMap;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyVariance(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(bindings.get(idx).class_key).range());
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyVariance(self.clone()))
    }
}
impl Exported for KeyVariance {}
impl Keyed for KeyExport {
    const EXPORTED: bool = true;
    type Value = BindingExport;
    type Answer = Type;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyExport(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(bindings.get(idx).key_idx()).range());
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyExport(self.clone()))
    }
}
impl Exported for KeyExport {}
impl Keyed for KeyDecorator {
    type Value = BindingDecorator;
    type Answer = Decorator;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyDecorator(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(idx).range());
}
impl Keyed for KeyDecoratedFunction {
    type Value = BindingDecoratedFunction;
    type Answer = Type;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyDecoratedFunction(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(idx).range());
}
impl Keyed for KeyUndecoratedFunction {
    type Value = BindingUndecoratedFunction;
    type Answer = UndecoratedFunction;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyUndecoratedFunction(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(idx).range());
}
impl Keyed for KeyAnnotation {
    type Value = BindingAnnotation;
    type Answer = AnnotationWithTarget;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyAnnotation(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(idx).range());
}
impl Keyed for KeyClassDeprecation {
    const EXPORTED: bool = true;
    type Value = BindingClassDeprecation;
    type Answer = ClassDeprecation;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyClassDeprecation(idx)
    }
    range_with!(|idx, bindings| {
        let metadata = bindings.get(bindings.get(idx).class_metadata_idx);
        bindings.idx_to_key(metadata.class_idx).range()
    });
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyClassDeprecation(self.clone()))
    }
}
impl Exported for KeyClassDeprecation {}

impl Keyed for KeyClassMetadata {
    const EXPORTED: bool = true;
    type Value = BindingClassMetadata;
    type Answer = ClassMetadata;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyClassMetadata(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(bindings.get(idx).class_idx).range());
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyClassMetadata(self.clone()))
    }
}
impl Exported for KeyClassMetadata {}
impl Keyed for KeyDjangoRelations {
    const EXPORTED: bool = true;
    type Value = BindingDjangoRelations;
    type Answer = DjangoReverseRelationIndex;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyDjangoRelations(idx)
    }
    range_with!(|_idx, _bindings| TextRange::default());
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyDjangoRelations(self.clone()))
    }
}
impl Exported for KeyDjangoRelations {}
impl Keyed for KeyClassMro {
    const EXPORTED: bool = true;
    type Value = BindingClassMro;
    type Answer = ClassMro;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyClassMro(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(bindings.get(idx).class_idx).range());
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyClassMro(self.clone()))
    }
}
impl Exported for KeyClassMro {}
impl Keyed for KeyClassDisjointBase {
    const EXPORTED: bool = true;
    type Value = BindingClassDisjointBase;
    type Answer = ClassDisjointBase;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyClassDisjointBase(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(bindings.get(idx).class_idx).range());
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyClassDisjointBase(self.clone()))
    }
}
impl Exported for KeyClassDisjointBase {}
impl Keyed for KeyAbstractClassCheck {
    const EXPORTED: bool = true;
    type Value = BindingAbstractClassCheck;
    type Answer = AbstractClassMembers;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyAbstractClassCheck(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(bindings.get(idx).class_idx).range());
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyAbstractClassCheck(self.clone()))
    }
}
impl Exported for KeyAbstractClassCheck {}
impl Keyed for KeyTParamRestriction {
    const EXPORTED: bool = true;
    type Value = BindingTParamRestriction;
    type Answer = Restriction;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyTParamRestriction(idx)
    }
    range_with!(|idx, bindings| bindings.get(idx).range);
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyTParamRestriction(self.clone()))
    }
}
impl Exported for KeyTParamRestriction {}
impl Keyed for KeyTParamDefault {
    const EXPORTED: bool = true;
    type Value = BindingTParamDefault;
    type Answer = Type;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyTParamDefault(idx)
    }
    range_with!(|idx, bindings| bindings.get(idx).range);
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyTParamDefault(self.clone()))
    }
}
impl Exported for KeyTParamDefault {}
impl Keyed for KeySentinelName {
    const EXPORTED: bool = true;
    type Value = BindingSentinelName;
    type Answer = SentinelName;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeySentinelName(idx)
    }
    range_with!(|idx, bindings| bindings.get(idx).range);
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeySentinelName(self.clone()))
    }
}
impl Exported for KeySentinelName {}
impl Keyed for KeyTParamVariance {
    const EXPORTED: bool = true;
    type Value = BindingTParamVariance;
    type Answer = PreInferenceVariance;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyTParamVariance(idx)
    }
    range_with!(|idx, bindings| bindings.get(idx).range);
    fn try_to_anykey(&self) -> Option<AnyExportedKey> {
        Some(AnyExportedKey::KeyTParamVariance(self.clone()))
    }
}
impl Exported for KeyTParamVariance {}
impl Keyed for KeyLegacyTypeParams {
    type Value = BindingLegacyTypeParams;
    type Answer = LegacyTypeParams;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyLegacyTypeParams(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(idx).range());
}
impl Keyed for KeyYield {
    type Value = BindingYield;
    type Answer = YieldResult;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyYield(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(idx).range());
}
impl Keyed for KeyYieldFrom {
    type Value = BindingYieldFrom;
    type Answer = YieldFromResult;
    fn to_anyidx(idx: Idx<Self>) -> AnyIdx {
        AnyIdx::KeyYieldFrom(idx)
    }
    range_with!(|idx, bindings| bindings.idx_to_key(idx).range());
}

/// Location at which a narrowing operation is used. We've seen the same narrowing operation be
/// used at the same text range up to three times, so we use this enum to mark those three uses
/// as distinct locations to avoid generating duplicate keys. It doesn't really matter whether a
/// particular location is marked as Span, Start, or End as long as we never have duplicates, but
/// generally, Start is used for an operation that happens before the main operation (e.g.,
/// negating the narrows from one branch of an if/else at the start of the next), Span is used
/// for the main operation, and End is used for an operation that happens afterwards (e.g.,
/// merging flow at the end of a fork).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum NarrowUseLocation {
    Span(TextRange),
    Start(TextRange),
    End(TextRange),
}

impl DisplayWith<Module> for NarrowUseLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        match self {
            Self::Span(r) => write!(f, "{}", ctx.display(r)),
            Self::Start(r) => write!(f, "Start({})", ctx.display(r)),
            Self::End(r) => write!(f, "End({}", ctx.display(r)),
        }
    }
}

impl Ranged for NarrowUseLocation {
    fn range(&self) -> TextRange {
        match self {
            Self::Span(r) | Self::Start(r) | Self::End(r) => *r,
        }
    }
}

/// Distinguishes between different kinds of exhaustiveness checking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ExhaustivenessKind {
    Match,
    IfElif,
    /// Coverage of a class pattern's sub-patterns over their matched slot types
    /// (used to decide whether a refutable class pattern still narrows its class away).
    ClassPatternCoverage,
}

/// Keys that refer to a `Type`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    /// I am an `import` at this location with this name.
    /// Used for `import foo.x` (the `foo` might not be literally present with `.` modules),
    /// and `from foo import *` (the names are injected from the exports)
    Import(Box<(Name, TextRange)>),
    /// I am `x` from `import foo as x`, rebound by the `import foo.bar` at this location,
    /// which makes `x.bar` available.
    ModuleAlias(Box<(Name, TextRange)>),
    /// I am an implicit module-level global variable like `__file__` or `__doc__`.
    ImplicitGlobal(Box<Name>),
    /// In the module beneath a partial shape-stub file, I am the partial file's definition of a name
    /// that this module also defines at this location. Reads of the name in this module see me, but
    /// the module still exports its own definition.
    OverlayImport(Box<(Name, TextRange)>),
    /// In a partial shape-stub file, I am a name that the file exports only because the module
    /// beneath it does. Reads of the name in the file don't see me.
    UpstreamExport(Box<Name>),
    /// I am defined in this module at this location.
    Definition(ShortIdentifier),
    /// I am a mutable capture (`global` or `nonlocal`) declared at this location.
    MutableCapture(ShortIdentifier),
    /// I am a name with possible attribute/subscript narrowing coming from an assignment at this location.
    FacetAssign(ShortIdentifier),
    /// A checked attribute write, independent of the other fields its receiver carries.
    AttributeEffect(ShortIdentifier),
    /// I am a name on a path out of the `finally` body of the `try` statement at this location,
    /// which assigned some of its attributes or items: the path that reached the end of the
    /// statement, or the n-th that left it early.
    FinallyFacets(Box<(Name, TextRange, u32)>),
    /// I am the merge of a name at the first location without the phi at the head of the loop at
    /// the second location, which is what the loop's back edge carries to the phi (see
    /// `back_edge_without_head`).
    LoopBackEdge(Box<(Name, TextRange, TextRange)>),
    /// The value of the names that the path entering the loop at this range left unset, which
    /// solves to `Never`.
    LoopUnset(TextRange),
    /// The type at a specific return point.
    ReturnExplicit(TextRange),
    /// The implicit return type of a function, either Type::None or Type::Never.
    ReturnImplicit(ShortIdentifier),
    /// The actual type of the return for a function.
    ReturnType(ShortIdentifier),
    /// I am the value of the read of a name at this location, computed for that read alone
    /// (first-use pinning, a type alias reference, a name found nowhere). The read's entry in
    /// the read table (`KeyRead`) points here; a plain read points at its target instead.
    ComputedRead(ShortIdentifier),
    /// I am the promoted answer of a key (implicit literals widened), shared by every read of a
    /// name that promotes that key: one key per target. Its range is the first such read's, so an
    /// error reported on this key appears there.
    PromotedRead(Box<(Idx<Key>, TextRange)>),
    /// I am an expression that does not have a simple name but needs its type inferred.
    Anon(TextRange),
    /// I am the assigned value for a structurally invalid assignment target.
    InvalidTarget(TextRange),
    /// I am a narrowing operation created by a pattern in a match statement
    PatternNarrow(TextRange),
    /// I am an expression that appears in a statement. The range for this key is the range of the expr itself, which is different than the range of the stmt expr.
    StmtExpr(TextRange),
    /// I am an expression that appears in a `with` context.
    ContextExpr(TextRange),
    /// I am the context manager value for a `with` item without an assignment target.
    ContextValue(TextRange),
    /// I am what the `__exit__` of the context manager at this range, a `with` item's context
    /// expression, returns for an exception, which decides whether the manager may suppress it.
    ContextExit(TextRange),
    /// I am the subject value of a `match` statement.
    MatchSubject(TextRange),
    /// I am the result of joining several branches.
    Phi(Box<(Name, TextRange)>),
    /// I am a checkpoint of a long chain of narrows and merges of a name, after the narrow with
    /// this key and at its range (see `Binding::FlowCheckpoint`).
    FlowCheckpoint(Box<(Idx<Key>, TextRange)>),
    /// I am the result of narrowing a type. The two ranges are the range at which the operation is
    /// defined and the one at which it is used. For example, in:
    ///   if x is None:
    ///       pass
    ///   else:
    ///       pass
    /// The `x is None` operation is defined once in the `if` test but generates two key/binding
    /// pairs, when it is used to narrow `x` in the `if` and the `else`, respectively.
    Narrow(Box<(Name, TextRange, NarrowUseLocation)>),
    /// The binding definition site, anywhere it occurs
    Anywhere(Box<(Name, TextRange)>),
    /// Result of a super() call
    SuperInstance(TextRange),
    /// The intermediate used in an unpacking assignment.
    Unpack(TextRange),
    /// A usage link - a placeholder used for first-usage type inference in statements.
    UsageLink(TextRange),
    /// A yield link - a placeholder used for first-usage type inference specifically for yield expressions.
    YieldLink(TextRange),
    /// A `del` statement.
    ///
    /// Deleting an attribute from a defined root uses this key to propagate the root's `TypeInfo`
    /// after invalidating narrowing for the deleted facet. It also supplies implicit `Any` for
    /// reads of a name defined only by `del`; those reads are errors because the name was never
    /// initialized.
    Delete(TextRange),
    /// Match statement or if/elif chain that needs type-based exhaustiveness checking
    Exhaustive(ExhaustivenessKind, TextRange),
    /// Whether a context manager of the `with` statement at this range may suppress an
    /// exception, which decides whether the code after it runs where its body raised.
    SuppressedException(TextRange),
    /// Whether the end of the body of the `with` statement at this range reaches the code after
    /// it, when the end may be dead: where the end is live, or where no context manager may
    /// suppress an exception, so that the code after the statement is dead and keeps the end's
    /// values.
    WithEnd(TextRange),
    /// Whether the code after the `with` statement at this range runs, when its body may end
    /// dead: where a manager may suppress an exception or the end is live.
    AfterWith(TextRange),
    /// The value, the second key, of a path that the join of the statement at this range takes
    /// only where the path's key, the first, is not `Never` (see `Binding::Gated`).
    Gated(Box<(Idx<Key>, Idx<Key>, TextRange)>),
    /// The termination of a merged flow whose live branches each ended in a statement that
    /// may have type `Never`. Solves to `Never` only if every branch does.
    FlowTermination(TextRange),
    /// The termination of the paths through the body of the loop at this range that delete this
    /// name and go on to the loop's next iteration. Solves to `Never` only if every such path
    /// ends in a statement of type `Never`.
    LoopDeletion(Box<(Name, TextRange)>),
    /// One syntactic exception-class expression from an `except` clause. A clause
    /// listing a tuple of classes has one of these per element.
    ExceptionClass(TextRange),
    /// The test of one `if` or `elif` clause, keyed by the test's range.
    BranchTest(TextRange),
    /// The end of one suite in an `if`/`elif`/`else` chain, keyed by the clause's range. The
    /// fall-through of a chain with no `else` is keyed by the empty range at the chain's start.
    BranchEnd(TextRange),
    /// A module-wide boolean summary of calls that may mutate function wrapping state.
    FunctoolsWrapperMutation(TextRange),
}

impl Ranged for Key {
    fn range(&self) -> TextRange {
        match self {
            Self::Import(x) => x.1,
            Self::ModuleAlias(x) => x.1,
            // ImplicitGlobals (e.g. __file__, __name__) and a partial shape-stub file's names
            // from the module beneath it are synthesized and have no source text.
            // TextRange::default() (0..0) points to the start of the file, which is a valid
            // byte position and can be targeted by suppression comments. Do not copy this
            // pattern for other keys — nearly all keys should carry a real source range.
            Self::ImplicitGlobal(_) | Self::UpstreamExport(_) => TextRange::default(),
            Self::OverlayImport(x) => x.1,
            Self::Definition(x) => x.range(),
            Self::MutableCapture(x) => x.range(),
            Self::FacetAssign(x) | Self::AttributeEffect(x) => x.range(),
            Self::FinallyFacets(x) => x.1,
            Self::LoopBackEdge(x) => x.1,
            Self::LoopUnset(x) => *x,
            Self::ReturnExplicit(r) => *r,
            Self::ReturnImplicit(x) => x.range(),
            Self::ReturnType(x) => x.range(),
            Self::ComputedRead(x) => x.range(),
            Self::PromotedRead(x) => x.1,
            Self::FlowCheckpoint(x) => x.1,
            Self::Anon(r) => *r,
            Self::InvalidTarget(r) => *r,
            Self::StmtExpr(r) => *r,
            Self::ContextExpr(r) => *r,
            Self::ContextValue(r) => *r,
            Self::ContextExit(r) => *r,
            Self::MatchSubject(r) => *r,
            Self::Phi(x) => x.1,
            Self::Narrow(x) => x.1,
            Self::Anywhere(x) => x.1,
            Self::SuperInstance(r) => *r,
            Self::Unpack(r) => *r,
            Self::UsageLink(r) => *r,
            Self::YieldLink(r) => *r,
            Self::Delete(r) => *r,
            Self::PatternNarrow(r) => *r,
            Self::Exhaustive(_, r) => *r,
            Self::SuppressedException(r) | Self::WithEnd(r) | Self::AfterWith(r) => *r,
            Self::Gated(x) => x.2,
            Self::FlowTermination(r) => *r,
            Self::LoopDeletion(x) => x.1,
            Self::ExceptionClass(r) => *r,
            Self::BranchTest(r) => *r,
            Self::BranchEnd(r) | Self::FunctoolsWrapperMutation(r) => *r,
        }
    }
}

/// Displays an identifier in a key with its range.
fn short(ctx: &Module, x: ShortIdentifier) -> String {
    format!("{} {}", ctx.display(&x), ctx.display(&x.range()))
}

impl DisplayWith<Module> for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        match self {
            Self::Import(x) => write!(f, "Key::Import({} {})", x.0, ctx.display(&x.1)),
            Self::ModuleAlias(x) => write!(f, "Key::ModuleAlias({} {})", x.0, ctx.display(&x.1)),
            Self::OverlayImport(x) => {
                write!(f, "Key::OverlayImport({} {})", x.0, ctx.display(&x.1))
            }
            Self::ImplicitGlobal(n) => write!(f, "Key::Global({n})"),
            Self::UpstreamExport(n) => write!(f, "Key::UpstreamExport({n})"),
            Self::Definition(x) => write!(f, "Key::Definition({})", short(ctx, *x)),
            Self::MutableCapture(x) => write!(f, "Key::MutableCapture({})", short(ctx, *x)),
            Self::AttributeEffect(x) => write!(f, "Key::AttributeEffect({})", short(ctx, *x)),
            Self::FacetAssign(x) => write!(f, "Key::FacetAssign({})", short(ctx, *x)),
            Self::LoopUnset(x) => write!(f, "Key::LoopUnset({})", ctx.display(x)),
            Self::FinallyFacets(x) => {
                write!(
                    f,
                    "Key::FinallyFacets({} {} {})",
                    x.0,
                    ctx.display(&x.1),
                    x.2
                )
            }
            Self::LoopBackEdge(x) => write!(
                f,
                "Key::LoopBackEdge({} {} {})",
                x.0,
                ctx.display(&x.1),
                ctx.display(&x.2)
            ),
            Self::ComputedRead(x) => write!(f, "Key::ComputedRead({})", short(ctx, *x)),
            Self::PromotedRead(x) => {
                write!(f, "Key::PromotedRead({:?} {})", x.0, ctx.display(&x.1))
            }
            Self::FlowCheckpoint(x) => {
                write!(f, "Key::FlowCheckpoint({:?} {})", x.0, ctx.display(&x.1))
            }
            Self::Anon(r) => write!(f, "Key::Anon({})", ctx.display(r)),
            Self::InvalidTarget(r) => write!(f, "Key::InvalidTarget({})", ctx.display(r)),
            Self::StmtExpr(r) => write!(f, "Key::StmtExpr({})", ctx.display(r)),
            Self::ContextExpr(r) => write!(f, "Key::ContextExpr({})", ctx.display(r)),
            Self::ContextValue(r) => write!(f, "Key::ContextValue({})", ctx.display(r)),
            Self::ContextExit(r) => write!(f, "Key::ContextExit({})", ctx.display(r)),
            Self::MatchSubject(r) => write!(f, "Key::MatchSubject({})", ctx.display(r)),
            Self::Phi(x) => write!(f, "Key::Phi({} {})", x.0, ctx.display(&x.1)),
            Self::Narrow(x) => {
                write!(
                    f,
                    "Key::Narrow({} {} {})",
                    x.0,
                    ctx.display(&x.1),
                    ctx.display(&x.2)
                )
            }
            Self::Anywhere(x) => write!(f, "Key::Anywhere({} {})", x.0, ctx.display(&x.1)),
            Self::ReturnType(x) => write!(f, "Key::Return({})", short(ctx, *x)),
            Self::ReturnExplicit(r) => write!(f, "Key::ReturnExplicit({})", ctx.display(r)),
            Self::ReturnImplicit(x) => write!(f, "Key::ReturnImplicit({})", short(ctx, *x)),
            Self::SuperInstance(r) => write!(f, "Key::SuperInstance({})", ctx.display(r)),
            Self::Unpack(r) => write!(f, "Key::Unpack({})", ctx.display(r)),
            Self::UsageLink(r) => write!(f, "Key::UsageLink({})", ctx.display(r)),
            Self::YieldLink(r) => write!(f, "Key::YieldLink({})", ctx.display(r)),
            Self::Delete(r) => write!(f, "Key::Delete({})", ctx.display(r)),
            Self::PatternNarrow(r) => write!(f, "Key::PatternNarrow({})", ctx.display(r)),
            Self::Exhaustive(kind, r) => {
                write!(f, "Key::Exhaustive({:?}, {})", kind, ctx.display(r))
            }
            Self::SuppressedException(r) => {
                write!(f, "Key::SuppressedException({})", ctx.display(r))
            }
            Self::WithEnd(r) => {
                write!(f, "Key::WithEnd({})", ctx.display(r))
            }
            Self::AfterWith(r) => write!(f, "Key::AfterWith({})", ctx.display(r)),
            Self::Gated(x) => write!(f, "Key::Gated({:?} {:?} {})", x.0, x.1, ctx.display(&x.2)),
            Self::FlowTermination(r) => write!(f, "Key::FlowTermination({})", ctx.display(r)),
            Self::LoopDeletion(x) => {
                write!(f, "Key::LoopDeletion({} {})", x.0, ctx.display(&x.1))
            }
            Self::ExceptionClass(r) => write!(f, "Key::ExceptionClass({})", ctx.display(r)),
            Self::BranchTest(r) => write!(f, "Key::BranchTest({})", ctx.display(r)),
            Self::BranchEnd(r) => write!(f, "Key::BranchEnd({})", ctx.display(r)),
            Self::FunctoolsWrapperMutation(r) => {
                write!(f, "Key::FunctoolsWrapperMutation({})", ctx.display(r))
            }
        }
    }
}

impl DisplayWith<Bindings> for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(f, "{}", ctx.module().display(self))
    }
}

/// An expectation to be checked. For example, that a sequence is of an expected length.
///
/// This is an enum to ensure that different kinds of expectations at the same source
/// location don't collide. Each variant represents a distinct category of expectation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum KeyExpect {
    /// Expression that needs type checking without using the result.
    TypeCheckExpr(TextRange),
    /// Expression in base class list that needs additional checks.
    TypeCheckBaseClassExpr(TextRange),
    /// Expected number of values in an unpacked iterable.
    UnpackedLength(TextRange),
    /// Exception and cause from a raise statement.
    CheckRaisedException(TextRange),
    /// Redefinition check for matching annotations.
    Redefinition(TextRange),
    /// Expression used in a boolean context.
    Bool(TextRange),
    /// Match statement exhaustiveness check.
    MatchExhaustiveness(TextRange),
    /// Match case reachability check.
    MatchCaseReachability(TextRange),
    /// `except` clause reachability check.
    ExceptClauseReachability(TextRange),
    /// Private attribute access validation.
    PrivateAttributeAccess(TextRange),
    /// Deferred uninitialized variable check.
    UninitializedCheck(TextRange),
    /// Check that an attribute declaration is initialized on every control-flow path.
    UninitializedAttributeCheck(TextRange),
    /// Forward reference string literal in union type check.
    ForwardRefUnion(TextRange),
    /// A name used in annotation position that may be an invalid implicit alias.
    ImplicitAliasCheck(TextRange),
    /// Validate an implementation's implicit return against its annotation.
    ValidateImplicitReturn(TextRange),
    /// Check an overload implementation against its overloads.
    OverloadImplementation(TextRange),
    /// Reachability of the code following a `with` whose body ended in a jump.
    GatedSuiteReachability(TextRange),
    /// Reachability of all suites in an `if`/`elif`/`else` chain.
    BranchSuiteReachability(TextRange),
}

impl Ranged for KeyExpect {
    fn range(&self) -> TextRange {
        match self {
            KeyExpect::TypeCheckExpr(range)
            | KeyExpect::TypeCheckBaseClassExpr(range)
            | KeyExpect::UnpackedLength(range)
            | KeyExpect::CheckRaisedException(range)
            | KeyExpect::Redefinition(range)
            | KeyExpect::Bool(range)
            | KeyExpect::MatchExhaustiveness(range)
            | KeyExpect::MatchCaseReachability(range)
            | KeyExpect::ExceptClauseReachability(range)
            | KeyExpect::PrivateAttributeAccess(range)
            | KeyExpect::UninitializedCheck(range)
            | KeyExpect::UninitializedAttributeCheck(range)
            | KeyExpect::ForwardRefUnion(range)
            | KeyExpect::ImplicitAliasCheck(range)
            | KeyExpect::ValidateImplicitReturn(range)
            | KeyExpect::OverloadImplementation(range)
            | KeyExpect::GatedSuiteReachability(range)
            | KeyExpect::BranchSuiteReachability(range) => *range,
        }
    }
}

impl DisplayWith<Module> for KeyExpect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        let (name, range) = match self {
            KeyExpect::TypeCheckExpr(r) => ("TypeCheckExpr", r),
            KeyExpect::TypeCheckBaseClassExpr(r) => ("TypeCheckBaseClassExpr", r),
            KeyExpect::UnpackedLength(r) => ("UnpackedLength", r),
            KeyExpect::CheckRaisedException(r) => ("CheckRaisedException", r),
            KeyExpect::Redefinition(r) => ("Redefinition", r),
            KeyExpect::Bool(r) => ("Bool", r),
            KeyExpect::MatchExhaustiveness(r) => ("MatchExhaustiveness", r),
            KeyExpect::MatchCaseReachability(r) => ("MatchCaseReachability", r),
            KeyExpect::ExceptClauseReachability(r) => ("ExceptClauseReachability", r),
            KeyExpect::PrivateAttributeAccess(r) => ("PrivateAttributeAccess", r),
            KeyExpect::UninitializedCheck(r) => ("UninitializedCheck", r),
            KeyExpect::UninitializedAttributeCheck(r) => ("UninitializedAttributeCheck", r),
            KeyExpect::ForwardRefUnion(r) => ("ForwardRefUnion", r),
            KeyExpect::ImplicitAliasCheck(r) => ("ImplicitAliasCheck", r),
            KeyExpect::ValidateImplicitReturn(r) => ("ValidateImplicitReturn", r),
            KeyExpect::OverloadImplementation(r) => ("OverloadImplementation", r),
            KeyExpect::GatedSuiteReachability(r) => ("GatedSuiteReachability", r),
            KeyExpect::BranchSuiteReachability(r) => ("BranchSuiteReachability", r),
        };
        write!(f, "KeyExpect::{}({})", name, ctx.display(range))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyTypeAlias(pub(crate) TypeAliasIndex);

impl DisplayWith<Module> for KeyTypeAlias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyTypeAlias({})", self.0)
    }
}

/// The bound or constraints of a declared type parameter.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyTParamRestriction(pub(crate) DeclarationId);

impl DisplayWith<Module> for KeyTParamRestriction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyTParamRestriction({})", self.0)
    }
}

/// The default of a declared type parameter.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyTParamDefault(pub(crate) DeclarationId);

impl DisplayWith<Module> for KeyTParamDefault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyTParamDefault({})", self.0)
    }
}

/// The variance that a legacy type variable declaration declares with a variance keyword.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyTParamVariance(pub(crate) DeclarationId);

impl DisplayWith<Module> for KeyTParamVariance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyTParamVariance({})", self.0)
    }
}

/// The arguments of a legacy `TypeVar`, `ParamSpec` or `TypeVarTuple` call that passes a variance
/// keyword, which declare the variable's variance.
#[derive(Clone, Debug)]
pub(crate) struct BindingTParamVariance {
    pub(crate) kind: QuantifiedKind,
    pub(crate) call: Box<ExprCall>,
    pub(crate) range: TextRange,
}

impl DisplayWith<Bindings> for BindingTParamVariance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(
            f,
            "BindingTParamVariance({})",
            ctx.module().display(&self.range)
        )
    }
}

/// The name of a sentinel, which the first argument of its `Sentinel` call gives.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeySentinelName(pub(crate) DeclarationId);

impl DisplayWith<Module> for KeySentinelName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeySentinelName({})", self.0)
    }
}

/// A `Sentinel` call assigned to `assignment_name`, whose arguments give the sentinel's name.
#[derive(Clone, Debug)]
pub(crate) struct BindingSentinelName {
    pub(crate) assignment_name: Name,
    pub(crate) call: Box<ExprCall>,
    pub(crate) range: TextRange,
}

impl DisplayWith<Bindings> for BindingSentinelName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(
            f,
            "BindingSentinelName({})",
            ctx.module().display(&self.call)
        )
    }
}

/// Where a type parameter declaration writes its bound or constraints.
#[derive(Clone, Debug)]
pub(crate) enum TParamRestrictionSyntax {
    /// A PEP 695 type parameter.
    Pep695 {
        bound: Option<TypeParameterBound>,
        constraints: Option<(Vec<Expr>, TextRange)>,
    },
    /// The arguments of a legacy `TypeVar(...)` call.
    Legacy(Box<ExprCall>),
}

/// The syntax of a type parameter's bound or constraints, evaluated behind its own key so
/// that building the parameter does not have to evaluate them.
#[derive(Clone, Debug)]
pub(crate) struct BindingTParamRestriction {
    pub(crate) name: Name,
    pub(crate) kind: QuantifiedKind,
    pub(crate) syntax: TParamRestrictionSyntax,
    /// The declaration this belongs to, which is where its diagnostics are reported.
    pub(crate) range: TextRange,
}

impl DisplayWith<Bindings> for BindingTParamRestriction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Bindings) -> fmt::Result {
        write!(f, "BindingTParamRestriction({})", self.name)
    }
}

/// The syntax of a type parameter's default. Validating it needs the restriction it has to
/// satisfy, so forcing a default forces that parameter's restriction; forcing a restriction
/// does not force the default.
#[derive(Clone, Debug)]
pub(crate) struct BindingTParamDefault {
    pub(crate) name: Name,
    pub(crate) kind: QuantifiedKind,
    pub(crate) default: Expr,
    /// Where an invalid default is reported.
    pub(crate) default_range: TextRange,
    pub(crate) restriction: Option<Idx<KeyTParamRestriction>>,
    /// The definition and position of a PEP 695 parameter, which tell which quantifieds its default
    /// may name: the parameters before it in the same list. `None` for a legacy `TypeVar`,
    /// `ParamSpec` or `TypeVarTuple` call, whose default names other type variables as declared
    /// and accepts fewer special forms.
    pub(crate) pep695_anchor: Option<AnchorIndex>,
    pub(crate) range: TextRange,
}

impl DisplayWith<Bindings> for BindingTParamDefault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Bindings) -> fmt::Result {
        write!(f, "BindingTParamDefault({})", self.name)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum ExprOrBinding {
    Expr(Expr),
    Binding(Binding),
}

#[derive(Clone, Debug)]
pub(crate) struct PrivateAttributeAccessCheck {
    pub(crate) value: Expr,
    pub(crate) attr: Identifier,
    /// Enclosing classes, from innermost to outermost.
    pub(crate) class_idxs: Vec<Idx<KeyClass>>,
}

#[derive(Clone, Debug)]
pub(crate) struct BranchSuite {
    /// This suite's [`Binding::BranchTest`]. An `else` has none.
    pub(crate) test: Option<Idx<Key>>,
    /// The suite's reportable body, if it has one.
    pub(crate) range: Option<TextRange>,
}

/// The test of one `if` or `elif` clause.
#[derive(Clone, Debug)]
pub(crate) struct BranchTest {
    pub(crate) test: Expr,
    /// The [`Binding::BranchTest`] of the closest earlier clause in the same chain, if any.
    pub(crate) previous: Option<Idx<Key>>,
    /// Whether the test's value holds in every environment, so that a false test kills this
    /// suite and a true one kills the suites below it.
    pub(crate) is_environment_independent: bool,
}

/// The end of one suite in an `if`/`elif`/`else` chain, or of the chain's fall-through.
#[derive(Clone, Debug)]
pub(crate) struct BranchEnd {
    /// The [`Binding::BranchTest`] that decides whether the suite runs.
    pub(crate) test: Idx<Key>,
    /// The test value under which the suite runs: `true` for an `if` or `elif` suite, and
    /// `false` for an `else` suite or a fall-through, which run when the last test fails.
    pub(crate) runs_when: bool,
    /// The suite's termination key, if any: usually its last expression statement, and for a
    /// fall-through, the chain's exhaustiveness check.
    pub(crate) last: Option<Idx<Key>>,
}

impl DisplayWith<Bindings> for ExprOrBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        match self {
            Self::Expr(x) => write!(f, "{}", x.display_with(ctx.module())),
            Self::Binding(x) => write!(f, "{}", x.display_with(ctx)),
        }
    }
}

/// What an `except` clause catches, distinguishing the two ways of catching nothing:
/// `except ()`, which lists no classes, and a bare `except`, which lists none but
/// catches everything.
#[derive(Clone, Debug)]
pub(crate) enum ExceptClauseCatches {
    /// The clause's [`Binding::ExceptionClass`] keys, in source order.
    Classes(Box<[Idx<Key>]>),
    /// A bare `except`, which catches `BaseException`.
    Everything,
}

/// The earlier cases' effect on a match subject at the point a later case is checked.
#[derive(Clone, Debug)]
pub(crate) struct MatchCaseNegations {
    /// Negations from earlier unguarded cases, in the same subject coordinates as
    /// the current case's narrow op.
    pub(crate) op: NarrowOp,
    pub(crate) range: TextRange,
    /// The match subject before `op` applies, so diagnostics can name it when
    /// `op` has already reduced the case subject to `Never`.
    pub(crate) declared_subject_idx: Idx<Key>,
}

/// A checkpoint of a long chain of narrows and merges of a name (see `Binding::FlowCheckpoint`).
#[derive(Clone, Debug)]
pub(crate) struct FlowCheckpoint {
    /// The chain's newest narrow, whose answer the checkpoint has.
    pub(crate) target: Idx<Key>,
    /// The checkpoints that the paths back from `target` reach first.
    pub(crate) previous: Box<[Idx<Key>]>,
    /// How far the walk to the binding that a read starts from before narrowing gets from
    /// `target` with the bindings that existed when the binder made the checkpoint (see
    /// `Binding::before_narrowing_step`), which spares walking the chain on every read.
    pub(crate) before_narrowing: Idx<Key>,
}

#[derive(Clone, Debug)]
pub(crate) enum BindingExpect {
    /// An expression where we need to check for type errors, but don't need the result type.
    TypeCheckExpr(Expr),
    /// Same as `TypeCheckExpr` but more checks are needed for expressions that appear in base class list.
    TypeCheckBaseClassExpr(Expr),
    /// The expected number of values in an unpacked iterable expression.
    UnpackedLength(Idx<Key>, TextRange, SizeExpectation),
    /// An exception and its cause from a raise statement.
    CheckRaisedException(RaisedException),
    /// If a name already has an existing definition and we encounter a new definition,
    /// make sure the annotations are equal, with an associated name for error messages.
    Redefinition {
        new: Idx<KeyAnnotation>,
        existing: Idx<KeyAnnotation>,
        name: Name,
    },
    /// Validate a function's return annotation without making the published
    /// return type depend on the function body.
    ValidateImplicitReturn {
        annotation: Idx<KeyAnnotation>,
        implicit_return: Idx<Key>,
        is_async: bool,
        is_generator: bool,
        has_explicit_return: bool,
        diverges_without_exit: bool,
    },
    /// Check that a function that follows `@overload` definitions is consistent with them, if it
    /// is their implementation. This is separate from the function's binding so that the
    /// overloaded type, which is all that callers see, doesn't depend on the implementation's
    /// type, which includes its inferred return type.
    OverloadImplementation {
        implementation: Idx<KeyDecoratedFunction>,
        predecessor: Idx<Key>,
    },
    /// Expression used in a boolean context (`bool()`, `if`, or `while`)
    Bool(Expr),
    /// Expression tested by an assertion.
    Assert(Expr),
    /// A match statement that may be non-exhaustive at runtime.
    /// The solver checks closed subject types by default and all representable subjects when configured.
    MatchExhaustiveness {
        subject_idx: Idx<Key>,
        narrowing_subject: Option<NarrowingSubject>,
        narrow_ops_for_fall_through: Box<(NarrowOp, TextRange)>,
        subject_range: TextRange,
        // Should we show the raw expression of the match subject instead of the name?
        show_subject_expr: bool,
    },
    /// A match case whose pattern may not overlap with the current subject type.
    MatchCaseReachability {
        subject_idx: Idx<Key>,
        narrowing_subject: Option<NarrowingSubject>,
        narrow_ops_for_case: Box<(NarrowOp, TextRange)>,
        /// Negations from earlier unguarded cases in the same match, in the
        /// same subject coordinates as `narrow_ops_for_case`, plus the match
        /// subject before those negations so diagnostics can name it.
        /// Reachability narrows by the current pattern first, then applies
        /// these, so an `Any` subject can first become `bool` and then
        /// subtract `int`.
        prev_case_negations: Option<Box<MatchCaseNegations>>,
        case_range: TextRange,
    },
    /// Code following one or more points in a suite that control passes only conditionally, such
    /// as a `with` whose body ended in a jump or a call that may never return. Each condition is
    /// a solve-time question, so binding leaves the flow reachable and defers the reachability
    /// diagnostic to here.
    GatedSuiteReachability {
        /// The gates the code sits behind, in source order.
        gates: Box<[SuiteGate]>,
        /// End of the region. Any definitely-dead tail is excluded, being reported on its own.
        end: TextSize,
    },
    /// Suites in one `if`/`elif`/`else` chain. A suite is dead when control never evaluates its
    /// test, because an earlier environment-independent test is always true, or when declarations
    /// settle its test against it. Both are known only once the tests are solved, so binding
    /// leaves the flow reachable and defers the diagnostics here.
    ///
    /// Narrowing never makes a suite dead. `if x is None:` on a `str` narrows to `Never` too, but
    /// reporting that would condemn a defensive check that a wrong annotation makes real, and such
    /// checks are everywhere.
    ///
    /// This binding also checks every test that control reaches, including those of the clauses
    /// whose suites binding skips because the configuration decides their tests are false: such a
    /// test still runs, though its suite does not.
    BranchSuiteReachability {
        suites: Box<[BranchSuite]>,
        /// The tests of the clauses whose suites binding skips, which are not in `suites`.
        skipped_tests: Box<[Expr]>,
    },
    /// An `except` clause that earlier clauses in the same `try` statement may already
    /// catch everything for. Only emitted when there is at least one earlier clause.
    ExceptClauseReachability {
        catches: ExceptClauseCatches,
        /// The [`Binding::ExceptionClass`] keys of every earlier clause, in source order.
        preceding: Box<[Idx<Key>]>,
        is_star: bool,
        /// The clause's exception-class expression, or its `except` keyword if it is bare.
        range: TextRange,
    },
    /// Track private attribute accesses that need semantic validation.
    PrivateAttributeAccess(Box<PrivateAttributeAccessCheck>),
    /// Deferred check for uninitialized variables. This is a "dangling" binding
    /// that doesn't affect any other types - it only exists to emit an error at
    /// solve time if some path on which the variable is unset reaches the use.
    UninitializedCheck {
        /// The variable name (for error messages).
        name: Name,
        /// The range of the variable usage (for error location).
        range: TextRange,
        /// The latest merges on the paths on which the variable is unset. If any of those paths
        /// reaches the use, the variable may be uninitialized.
        unset_nodes: Vec<UnsetNodeId>,
    },
    /// Check whether an attribute is initialized on every completing path.
    UninitializedAttributeCheck {
        name: Name,
        range: TextRange,
        class: Idx<KeyClass>,
        /// Instance attributes can also be provided by `__getattr__`.
        is_instance: bool,
        /// The bare class-body annotation that declares the attribute, if any.
        declared_annotation: Option<Idx<KeyAnnotation>>,
        /// Any of these flows can establish initialization.
        initializations: Vec<InitializationStatus>,
    },
    /// Check for forward reference string literal in union type.
    /// At runtime, `type.__or__` cannot handle string literals, so expressions
    /// like `int | "str"` will raise a TypeError.
    ForwardRefUnion {
        /// The left expression of the union.
        left: Box<Expr>,
        /// The right expression of the union.
        right: Box<Expr>,
        /// Whether the left side is a forward reference string literal.
        left_is_forward_ref: bool,
        /// Whether the right side is a forward reference string literal.
        right_is_forward_ref: bool,
        /// The range for error reporting (covers the whole union expression).
        range: TextRange,
    },
    /// A local name used in annotation position whose definition has invalid
    /// annotation syntax. The error is emitted at solve time after checking
    /// semantic exemptions (TypeVar, functional TypedDict, etc.).
    ImplicitAliasCheck {
        name: Name,
        expr: Box<Expr>,
        problem: Box<str>,
    },
}

impl DisplayWith<Bindings> for BindingExpect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        let m = ctx.module();
        match self {
            Self::TypeCheckExpr(x) => {
                write!(f, "TypeCheckExpr({})", m.display(x))
            }
            Self::TypeCheckBaseClassExpr(x) => {
                write!(f, "TypeCheckBaseClassExpr({})", m.display(x))
            }
            Self::Assert(x) => {
                write!(f, "Assert({})", m.display(x))
            }
            Self::Bool(x) => {
                write!(f, "Bool({})", m.display(x))
            }
            Self::UnpackedLength(x, range, expect) => {
                let expectation = match expect {
                    SizeExpectation::Eq(n) => format!("=={n}"),
                    SizeExpectation::Ge(n) => format!(">={n}"),
                };
                write!(
                    f,
                    "UnpackLength({} {} {})",
                    ctx.display(*x),
                    ctx.module().display(range),
                    expectation,
                )
            }
            Self::CheckRaisedException(RaisedException::WithoutCause(exc)) => {
                write!(f, "RaisedException::WithoutCause({})", m.display(exc))
            }
            Self::CheckRaisedException(RaisedException::WithCause(exc_cause)) => {
                let (exc, cause) = &**exc_cause;
                write!(
                    f,
                    "RaisedException::WithCause({}, {})",
                    m.display(exc),
                    m.display(cause)
                )
            }
            Self::Redefinition {
                new,
                existing,
                name,
            } => write!(
                f,
                "Redefinition({} == {} on {})",
                ctx.display(*new),
                ctx.display(*existing),
                name
            ),
            Self::ValidateImplicitReturn {
                annotation,
                implicit_return,
                ..
            } => write!(
                f,
                "ValidateImplicitReturn({}, {})",
                ctx.display(*annotation),
                ctx.display(*implicit_return),
            ),
            Self::OverloadImplementation {
                implementation,
                predecessor,
            } => write!(
                f,
                "OverloadImplementation({}, {})",
                ctx.display(*implementation),
                ctx.display(*predecessor),
            ),
            Self::PrivateAttributeAccess(expectation) => write!(
                f,
                "PrivateAttributeAccess({}, {}, {})",
                m.display(&expectation.value),
                expectation.attr.id,
                intersperse_iter(", ", || expectation
                    .class_idxs
                    .iter()
                    .map(|idx| ctx.display(*idx)))
            ),
            Self::MatchExhaustiveness {
                subject_idx,
                subject_range: range,
                ..
            } => {
                write!(
                    f,
                    "MatchExhaustiveness({}, {})",
                    ctx.display(*subject_idx),
                    ctx.module().display(range)
                )
            }
            Self::MatchCaseReachability {
                subject_idx,
                case_range,
                ..
            } => {
                write!(
                    f,
                    "MatchCaseReachability({}, {})",
                    ctx.display(*subject_idx),
                    ctx.module().display(case_range)
                )
            }
            Self::GatedSuiteReachability { gates, end } => {
                write!(
                    f,
                    "GatedSuiteReachability({}, {})",
                    gates.len(),
                    ctx.module().display(&TextRange::new(
                        gates.first().map_or(*end, |gate| gate.start),
                        *end
                    ))
                )
            }
            Self::BranchSuiteReachability {
                suites,
                skipped_tests,
            } => {
                write!(
                    f,
                    "BranchSuiteReachability({}, {})",
                    suites.len(),
                    skipped_tests.len()
                )
            }
            Self::ExceptClauseReachability {
                catches,
                preceding,
                is_star,
                range,
            } => {
                match catches {
                    ExceptClauseCatches::Everything => write!(f, "ExceptClauseReachability(bare")?,
                    ExceptClauseCatches::Classes(classes) => {
                        write!(f, "ExceptClauseReachability([")?;
                        for (i, idx) in classes.iter().enumerate() {
                            if i > 0 {
                                write!(f, ", ")?;
                            }
                            write!(f, "{}", ctx.display(*idx))?;
                        }
                        write!(f, "]")?;
                    }
                }
                write!(
                    f,
                    ", {} preceding, {is_star:?}, {})",
                    preceding.len(),
                    ctx.module().display(range)
                )
            }
            Self::UninitializedCheck {
                name,
                range,
                unset_nodes,
            } => {
                write!(
                    f,
                    "UninitializedCheck({}, {}, {:?})",
                    name,
                    ctx.module().display(range),
                    unset_nodes
                )
            }
            Self::UninitializedAttributeCheck {
                name,
                range,
                class,
                is_instance,
                declared_annotation,
                initializations,
            } => {
                write!(
                    f,
                    "UninitializedAttributeCheck({}, {}, {:?}, {}, {:?}, {:?})",
                    name,
                    ctx.module().display(range),
                    class,
                    is_instance,
                    declared_annotation,
                    initializations
                )
            }
            Self::ForwardRefUnion {
                left,
                right,
                left_is_forward_ref,
                right_is_forward_ref,
                range,
            } => {
                write!(
                    f,
                    "ForwardRefUnion({}, {}, {}, {}, {})",
                    m.display(left),
                    m.display(right),
                    left_is_forward_ref,
                    right_is_forward_ref,
                    m.display(range)
                )
            }
            Self::ImplicitAliasCheck { name, problem, .. } => {
                write!(f, "ImplicitAliasCheck({name}, {problem})",)
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum BindingTypeAlias {
    /// Legacy type aliases, like `X = list[int]` or `X: TypeAlias = list[int]`.
    /// Note that type alias bindings are created only for aliases that are detectable in the
    /// bindings phase. Ambiguous assignments like `X = Foo` are treated as regular assignments
    /// until we resolve their RHS in the answers phase.
    Legacy {
        name: Name,
        range: TextRange,
        annotation: Option<(AnnotationStyle, Idx<KeyAnnotation>)>,
        expr: Box<Expr>,
        is_explicit: bool,
    },
    /// Scoped type aliases, like `type X = list[int]`.
    Scoped {
        name: Name,
        range: TextRange,
        expr: Box<Expr>,
        has_type_params: bool,
    },
    /// Calls to TypeAliasType, like `X = TypeAliasType('X', list[int])`.
    TypeAliasType {
        name: Name,
        range: TextRange,
        annotation: Option<Idx<KeyAnnotation>>,
        expr: Option<Box<Expr>>,
    },
}

impl DisplayWith<Bindings> for BindingTypeAlias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Bindings) -> fmt::Result {
        match self {
            Self::Legacy { name, .. } => {
                write!(f, "BindingTypeAlias::Legacy({name})")
            }
            Self::Scoped { name, .. } => write!(f, "BindingTypeAlias::Scoped({name})"),
            Self::TypeAliasType { name, .. } => {
                write!(f, "BindingTypeAlias::TypeAliasType({name})")
            }
        }
    }
}

/// I am a read of a name in this module at this location. Reads have their own table: a read's
/// type is the answer of the key its entry points at (`ReadEntry`), so reads are never solved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyRead(pub(crate) ShortIdentifier);

impl Ranged for KeyRead {
    fn range(&self) -> TextRange {
        self.0.range()
    }
}

impl DisplayWith<Module> for KeyRead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        write!(
            f,
            "KeyRead({} {})",
            ctx.display(&self.0),
            ctx.display(&self.0.range())
        )
    }
}

/// What a read's target is (see `ReadEntry`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadKind {
    /// The value that reaches the read: the definition when exactly one reaches it, otherwise
    /// the phi or narrow that joins or refines what does.
    Plain,
    /// The `Key::PromotedRead` of the value that reaches the read.
    Promoted,
    /// The read's own `Key::ComputedRead`, whose `ForwardToFirstUse` may pin a partial type in
    /// the read's own solver frame.
    FirstUse,
    /// The read's own `Key::ComputedRead`, for any other value computed for the read alone.
    Computed,
}

/// Whether a read's name is set where it is read, as the binder decided it for a read that
/// checks it (see `InitializationStatus`). For `Deferred`, the read's
/// `KeyExpect::UninitializedCheck` holds the paths on which it is unset, which the solver
/// decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadInitialization {
    NotChecked,
    Set,
    PossiblyUnset,
    Unset,
    Deferred,
}

/// The entry of a read in the read table: the key whose answer is the read's type, and whether
/// its name is set there.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ReadEntry {
    pub(crate) target: Idx<Key>,
    pub(crate) kind: ReadKind,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "The use-def queries have no consumer outside their tests yet."
        )
    )]
    pub(crate) initialization: ReadInitialization,
}

impl DisplayWith<Bindings> for ReadEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(f, "Read({:?} {})", self.kind, ctx.display(self.target))
    }
}

#[derive(Debug, Clone, TypeEq, Visit, VisitMut, PartialEq, Eq)]
pub(crate) struct EmptyAnswer;

impl<'e> DisplayWith<dyn TypeEnv + 'e> for EmptyAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _env: &(dyn TypeEnv + 'e)) -> fmt::Result {
        write!(f, "()")
    }
}

#[derive(Debug, Clone, TypeEq, Visit, VisitMut, PartialEq, Eq)]
pub(crate) struct NoneIfRecursive<T>(pub(crate) Option<T>);

impl<'e, T> DisplayWith<dyn TypeEnv + 'e> for NoneIfRecursive<T>
where
    T: DisplayWith<dyn TypeEnv + 'e>,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>, env: &(dyn TypeEnv + 'e)) -> fmt::Result {
        match &self.0 {
            Some(x) => DisplayWith::fmt(x, f, env),
            None => write!(f, "recursive"),
        }
    }
}

/// The binding definition site, at the end of the module (used for export).
/// If it has an annotation, only the annotation will be returned.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyExport(pub(crate) Name);

impl DisplayWith<Module> for KeyExport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _: &Module) -> fmt::Result {
        write!(f, "KeyExport({})", self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyDecorator(pub(crate) TextRange);

impl Ranged for KeyDecorator {
    fn range(&self) -> TextRange {
        self.0
    }
}

impl DisplayWith<Module> for KeyDecorator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        write!(f, "KeyDecorator({})", ctx.display(&self.0))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyDecoratedFunction(pub(crate) ShortIdentifier);

impl Ranged for KeyDecoratedFunction {
    fn range(&self) -> TextRange {
        self.0.range()
    }
}

impl DisplayWith<Module> for KeyDecoratedFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        write!(
            f,
            "KeyDecoratedFunction({} {})",
            ctx.display(&self.0),
            ctx.display(&self.0.range())
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyUndecoratedFunction(pub(crate) ShortIdentifier);

impl Ranged for KeyUndecoratedFunction {
    fn range(&self) -> TextRange {
        self.0.range()
    }
}

impl DisplayWith<Module> for KeyUndecoratedFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        write!(
            f,
            "KeyUndecoratedFunction({} {})",
            ctx.display(&self.0),
            ctx.display(&self.0.range())
        )
    }
}

/// A reference to a class.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyClass(pub(crate) ShortIdentifier);

impl Ranged for KeyClass {
    fn range(&self) -> TextRange {
        self.0.range()
    }
}

impl DisplayWith<Module> for KeyClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        write!(
            f,
            "KeyClass({} {})",
            ctx.display(&self.0),
            ctx.display(&self.0.range())
        )
    }
}

/// A reference to a class.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyTParams(pub(crate) ClassDefId);

impl DisplayWith<Module> for KeyTParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _: &Module) -> fmt::Result {
        write!(f, "KeyTParams({})", self.0)
    }
}

/// A reference to a class.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyClassBaseType(pub(crate) ClassDefId);

impl DisplayWith<Module> for KeyClassBaseType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _: &Module) -> fmt::Result {
        write!(f, "KeyClassBaseType({})", self.0)
    }
}

/// A reference to a field in a class.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyClassField(pub(crate) ClassDefId, pub(crate) Name);

impl DisplayWith<Module> for KeyClassField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyClassField(class{}, {})", self.0, self.1)
    }
}

/// Keys that refer to fields synthesized by a class, such as a dataclass's `__init__` method. This
/// has to be its own key/binding type because of the dependencies between the various pieces of
/// information about a class: ClassDef -> ClassMetadata -> ClassField -> ClassSynthesizedFields.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyClassSynthesizedFields(pub(crate) ClassDefId);

impl DisplayWith<Module> for KeyClassSynthesizedFields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyClassSynthesizedFields(class{})", self.0)
    }
}

// A key that denotes the variance of a type parameter
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyVariance(pub(crate) ClassDefId);

impl DisplayWith<Module> for KeyVariance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyVariance(class{})", self.0)
    }
}

// Side-effect checks for class-level diagnostics that do not produce downstream answers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyClassChecks(pub(crate) ClassDefId);

impl DisplayWith<Module> for KeyClassChecks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyClassChecks(class{})", self.0)
    }
}

/// Keys that refer to an `Annotation`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum KeyAnnotation {
    /// I am the annotation for this instance of a name.
    Annotation(ShortIdentifier),
    /// The return type annotation for a function.
    ReturnAnnotation(ShortIdentifier),
    /// I am the annotation for the attribute at this range.
    AttrAnnotation(TextRange),
    /// The type at this range in a class docstring, which every `__init__` of the class that
    /// reads it shares.
    ClassDocstringType(TextRange),
}

impl Ranged for KeyAnnotation {
    fn range(&self) -> TextRange {
        match self {
            Self::Annotation(x) => x.range(),
            Self::ReturnAnnotation(x) => x.range(),
            Self::AttrAnnotation(r) => *r,
            Self::ClassDocstringType(r) => *r,
        }
    }
}

impl DisplayWith<Module> for KeyAnnotation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        match self {
            Self::Annotation(x) => write!(f, "KeyAnnotation::Annotation({})", short(ctx, *x)),
            Self::ReturnAnnotation(x) => {
                write!(f, "KeyAnnotation::ReturnAnnotation({})", short(ctx, *x))
            }
            Self::AttrAnnotation(r) => {
                write!(f, "KeyAnnotation::AttAnnotation({})", ctx.display(r))
            }
            Self::ClassDocstringType(r) => {
                write!(f, "KeyAnnotation::ClassDocstringType({})", ctx.display(r))
            }
        }
    }
}

/// Keys that refer to a class's `Mro` (which tracks its ancestors, in method
/// resolution order).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyClassMetadata(pub(crate) ClassDefId);

impl DisplayWith<Module> for KeyClassMetadata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyClassMetadata(class{})", self.0)
    }
}

/// Key for Django reverse relationship metadata within a module.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyDjangoRelations;

impl Ranged for KeyDjangoRelations {
    fn range(&self) -> TextRange {
        TextRange::default()
    }
}

impl DisplayWith<Module> for KeyDjangoRelations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyDjangoRelations")
    }
}

/// Class deprecation can be solved without resolving bases or fields.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyClassDeprecation(pub(crate) ClassDefId);

impl DisplayWith<Module> for KeyClassDeprecation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyClassDeprecation(class{})", self.0)
    }
}

/// Keys that refer to a class's `Mro` (which tracks its ancestors, in method
/// resolution order).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyClassMro(pub(crate) ClassDefId);

impl DisplayWith<Module> for KeyClassMro {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyClassMro(class{})", self.0)
    }
}

/// Disjoint-base representative for a class, used for PEP 800 narrowing and
/// downstream inheritance checks. Owned by `KeyClassDisjointBase`, not
/// `KeyClassMro`, so generated dataclass-slot promotion can read the
/// already-solved MRO without a binding cycle.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyClassDisjointBase(pub(crate) ClassDefId);

impl DisplayWith<Module> for KeyClassDisjointBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyClassDisjointBase(class{})", self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyAbstractClassCheck(pub(crate) ClassDefId);

impl DisplayWith<Module> for KeyAbstractClassCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Module) -> fmt::Result {
        write!(f, "KeyAbstractClassCheck(class{})", self.0)
    }
}

/// The legacy type parameters of a class, function or legacy type alias, keyed by the name of the
/// definition.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyLegacyTypeParams(pub(crate) ShortIdentifier);

impl Ranged for KeyLegacyTypeParams {
    fn range(&self) -> TextRange {
        self.0.range()
    }
}

impl DisplayWith<Module> for KeyLegacyTypeParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        write!(
            f,
            "KeyLegacyTypeParams({} {})",
            ctx.display(&self.0),
            ctx.display(&self.0.range()),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyYield(pub(crate) TextRange);

impl Ranged for KeyYield {
    fn range(&self) -> TextRange {
        self.0
    }
}

impl DisplayWith<Module> for KeyYield {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        write!(f, "KeyYield({})", ctx.display(&self.0))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeyYieldFrom(pub(crate) TextRange);

/// A point where paths of a scope's flow join, by its number among the module's labels (see
/// `Bindings::label`). The number is stored plus one, so that a phi branch's `Option<LabelPath>`
/// takes no more room than a `LabelPath`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LabelId(NonZeroU32);

impl LabelId {
    pub(crate) fn new(index: usize) -> Self {
        Self(NonZeroU32::MIN.saturating_add(index as u32))
    }

    pub(crate) fn index(self) -> usize {
        self.0.get() as usize - 1
    }
}

/// The writes to the attributes and items of a name that the branches of a phi made since the
/// phi's base, by their number among the module's lists of such writes (see
/// `Bindings::written_facets`). The number is stored plus one, so that a phi's
/// `Option<WrittenFacetsId>` takes no more room than a `WrittenFacetsId`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct WrittenFacetsId(NonZeroU32);

impl WrittenFacetsId {
    pub(crate) fn new(index: usize) -> Self {
        Self(NonZeroU32::MIN.saturating_add(index as u32))
    }

    pub(crate) fn index(self) -> usize {
        self.0.get() as usize - 1
    }
}

/// A merge of a scope's flow with a termination key on at least one path: for each path, the
/// termination key that decides whether the path reaches the merge (a path without one always
/// does). A path reaches the merge unless its key is `Never` (see
/// `AnswersSolver::label_path_reaches`), which is a function of the keys' answers, so a label
/// has no answer of its own.
#[derive(Clone, Debug)]
pub(crate) struct Label {
    pub(crate) paths: Box<[Option<Idx<Key>>]>,
}

/// A path of a label, which decides whether a phi branch reaches the phi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LabelPath {
    pub(crate) label: LabelId,
    pub(crate) path: u32,
}

impl Ranged for KeyYieldFrom {
    fn range(&self) -> TextRange {
        self.0
    }
}

impl DisplayWith<Module> for KeyYieldFrom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Module) -> fmt::Result {
        write!(f, "KeyYieldFrom({})", ctx.display(&self.0),)
    }
}

/// A target position within an unpacking assignment or sequence pattern. The second
/// `usize` of each index variant is the source length the target list requires: the
/// exact length for `ExactIndex`, or the minimum for `Index`/`ReverseIndex`.
#[derive(Clone, Copy, Dupe, Debug)]
pub(crate) enum UnpackedPosition {
    /// Zero-based index in an unpack with no star.
    ExactIndex(usize, usize),
    /// Zero-based index before a star.
    Index(usize, usize),
    /// A negative index counting from the back (always after a star).
    ReverseIndex(usize, usize),
    /// Slice represented as an index from the front to an index from the back.
    /// Note that even though the second index is conceptually negative, we can
    /// represent it as an usize because it is always negative.
    Slice(usize, usize),
}

#[derive(Clone, Debug)]
pub(crate) enum SizeExpectation {
    Eq(usize),
    Ge(usize),
}

impl SizeExpectation {
    pub(crate) fn message(&self) -> String {
        match self {
            SizeExpectation::Eq(n) => match n {
                1 => format!("{n} value"),
                _ => format!("{n} values"),
            },
            SizeExpectation::Ge(n) => {
                format!("{n}+ values")
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum RaisedException {
    WithoutCause(Expr),
    WithCause(Box<(Expr, Expr)>),
}

#[derive(Clone, Dupe, Copy, Debug, Eq, PartialEq)]
pub(crate) enum IsAsync {
    Sync,
    Async,
}

impl IsAsync {
    pub(crate) fn new(is_async: bool) -> Self {
        if is_async { Self::Async } else { Self::Sync }
    }

    pub(crate) fn is_async(self) -> bool {
        matches!(self, Self::Async)
    }

    pub(crate) fn context_exit_dunder(self) -> Name {
        match self {
            Self::Sync => dunder::EXIT,
            Self::Async => dunder::AEXIT,
        }
    }
}

/// A function parameter, either annotated or unannotated.
/// Unannotated function params must be resolved to a type before they are used, when
/// solving UndecoratedFunction, and will never resolve to a type based on their use.
#[derive(Clone, Debug)]
pub(crate) enum FunctionParameter {
    Annotated(Idx<KeyAnnotation>),
    /// The final field is the type that the docstring declares for the parameter, if any.
    Unannotated(
        Idx<KeyUndecoratedFunction>,
        AnnotationTarget,
        Name,
        Option<Idx<KeyAnnotation>>,
    ),
}

#[derive(Clone, Debug)]
pub(crate) struct BindingDecorator {
    pub(crate) expr: Expr,
    pub(crate) trailing_name: Option<Name>,
    pub(crate) deprecation: Option<Box<Deprecation>>,
}

impl DisplayWith<Bindings> for BindingDecorator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(f, "BindingDecorator({})", ctx.module().display(&self.expr))
    }
}

/// Stores fields from `StmtFunctionDef` that are needed during solving.
#[derive(Clone, Debug)]
pub(crate) struct FunctionDefData {
    pub(crate) name: Identifier,
    pub(crate) parameters: Box<Parameters>,
    pub(crate) type_params: Option<Box<TypeParams>>,
    pub(crate) is_async: bool,
    pub(crate) method_receiver: MethodReceiverKind,
    pub(crate) range: TextRange,
}

impl FunctionDefData {
    pub(crate) fn new(def: StmtFunctionDef) -> Self {
        Self {
            name: def.name,
            parameters: def.parameters,
            type_params: def.type_params,
            is_async: def.is_async,
            method_receiver: MethodReceiverKind::None,
            range: def.range,
        }
    }
}

/// Stores fields from `StmtClassDef` that are needed during solving.
#[derive(Clone, Debug)]
pub(crate) struct ClassDefData {
    pub(crate) name: Identifier,
    pub(crate) range: TextRange,
}

impl ClassDefData {
    pub(crate) fn new(def: StmtClassDef) -> Self {
        Self {
            name: def.name,
            range: def.range,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct BindingDecoratedFunction {
    pub(crate) undecorated_idx: Idx<KeyUndecoratedFunction>,
    pub(crate) successor: Option<Idx<KeyDecoratedFunction>>,
    /// Only the docstring: the `Doc` ranges of the parameters are read from the undecorated
    /// function's parameters when needed, which keeps this binding small.
    pub(crate) docstring_range: Option<TextRange>,
    /// Whether this function definition is contiguous with its predecessor.
    /// Used to enforce that `@overload` signatures are immediately followed by
    /// another `@overload` or the implementation.
    pub(crate) is_contiguous: bool,
}

impl DisplayWith<Bindings> for BindingDecoratedFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        let undecorated = ctx.get(self.undecorated_idx);
        write!(f, "BindingDecoratedFunction({})", undecorated.def.name.id)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct BindingUndecoratedFunction {
    pub(crate) def_index: FuncDefIndex,
    pub(crate) def: FunctionDefData,
    /// Whether the function is defined in an `if TYPE_CHECKING:` block.
    pub(crate) is_in_type_checking_block: bool,
    /// The shape of the function body.
    pub(crate) body_kind: BodyKind,
    /// `true` when the return type has no user-supplied annotation and will be
    /// inferred from the body (i.e. the corresponding `ReturnType` binding will
    /// use `ReturnTypeKind::ShouldInferType`).
    pub(crate) is_return_inferred: bool,
    /// `true` when the body directly calls `super(...).<this function>(...)`.
    pub(crate) calls_super_method: bool,
    pub(crate) class_key: Option<Idx<KeyClass>>,
    /// The legacy type parameters, if the function has annotations that could use any.
    pub(crate) legacy_tparams: Option<Idx<KeyLegacyTypeParams>>,
    pub(crate) decorators: Box<[Idx<KeyDecorator>]>,
    pub(crate) parent: NestingContext,
    /// Parsed source for a user-defined type-level shape DSL function.
    pub(crate) type_shape_dsl_def: Option<Arc<ParsedTypeShapeDslFunction>>,
}

impl DisplayWith<Bindings> for BindingUndecoratedFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Bindings) -> fmt::Result {
        write!(f, "BindingUndecoratedFunction({})", self.def.name.id)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ClassBinding {
    pub(crate) def: ClassDefData,
    pub(crate) def_index: ClassDefId,
    pub(crate) parent: NestingContext,
    /// Whether the class declares any type parameters, decided from syntax alone. A class that
    /// does has a `KeyTParams` / `BindingTParams` pair, which computes them.
    pub(crate) has_tparams: bool,
    pub(crate) doc_ranges: DocRanges,
}

#[derive(Clone, Debug)]
pub(crate) struct ReturnExplicit {
    pub(crate) annot: Option<Idx<KeyAnnotation>>,
    pub(crate) expr: Option<Box<Expr>>,
    pub(crate) is_generator: bool,
    pub(crate) is_async: bool,
    pub(crate) range: TextRange,
    pub(crate) is_unreachable: bool,
    /// The parameters of the enclosing function that are narrowed at this return.
    pub(crate) narrowed_params: Box<[Idx<Key>]>,
}

#[derive(Clone, Debug)]
pub(crate) enum ReturnTypeKind {
    /// The published return type comes from an explicit annotation. Checks against
    /// the implementation are modeled as separate expectation bindings.
    ShouldTrustAnnotation {
        annotation: Idx<KeyAnnotation>,
        is_generator: bool,
    },
    /// We don't have an explicit return annotation, and we should just act as if the return is annotated as `Any`
    ShouldReturnAny { is_generator: bool },
    /// We don't have an explicit return annotation, and we should do our best to infer the return type
    ShouldInferType {
        /// The returns from the function.
        returns: Box<[Idx<Key>]>,
        implicit_return: Idx<Key>,
        /// The `yield`s and `yield from`s that are bound.
        yields: Box<[Idx<KeyYield>]>,
        yield_froms: Box<[Idx<KeyYieldFrom>]>,
        /// Whether the function is a generator. Python decides this from the syntax, so a
        /// `yield` in a suite that the binder skips makes it one even with no `yields` bound.
        is_generator: bool,
    },
}

impl ReturnTypeKind {
    pub(crate) fn has_return_annotation(&self) -> bool {
        match self {
            Self::ShouldTrustAnnotation { .. } => true,
            Self::ShouldReturnAny { .. } => false,
            Self::ShouldInferType { .. } => false,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ReturnType {
    pub(crate) kind: ReturnTypeKind,
    pub(crate) is_async: bool,
    /// Per the constructor typing spec, an unannotated `__new__` is assumed to
    /// return `Self`. We track that here so `Key::ReturnType` can expose the
    /// effective return type without pretending the function was explicitly
    /// annotated.
    pub(crate) implicit_dunder_new_self: Option<Idx<KeyClass>>,
}

#[derive(Clone, Debug)]
pub(crate) enum LastStmt {
    /// The last statement is an expression
    Expr,
    /// The last statement is a `with`, with the following context,
    /// which might (if exit is true) catch an exception
    With(IsAsync),
    /// The last statement is a `match` that may be type-exhaustive.
    /// Contains the statement range to look up exhaustiveness at solve time.
    Exhaustive(TextRange),
    /// The last statement is an `if` chain, and one of its suites, or its fall-through, may
    /// reach the end. Contains the range that keys the suite's `Binding::BranchEnd`.
    BranchEnd(TextRange),
}

#[derive(Clone, Debug)]
pub(crate) struct ReturnImplicit {
    /// Terminal path sets for whether the function has an implicit `None` return.
    ///
    /// - `None`: every path falls off the end, so the implicit return is `None`.
    /// - `Some(clauses)`: DNF over path endings. The implicit return is `Never` if any
    ///   clause fully diverges (each clause is an AND of endings; an empty clause means
    ///   that alternative never falls through). A single flat list of endings is one
    ///   clause. `try`/`finally` uses two clauses because fall-through requires both the
    ///   `try` path and the `finally` path to fall through. An ending diverges if it ends in
    ///   `Never` or lies inside a suite that its test makes dead.
    pub(crate) last_exprs: Option<Box<[Box<[LastPath]>]>>,
}

/// A path that may fall off the end of a body.
#[derive(Clone, Debug)]
pub(crate) struct LastPath {
    pub(crate) last: LastStmt,
    /// The binding that `last` describes.
    pub(crate) key: Idx<Key>,
    /// The `Binding::BranchEnd`s of the `if` suites enclosing the path. The path never reaches
    /// the end if any of those suites is dead by its test.
    pub(crate) guards: Box<[Idx<Key>]>,
}

#[derive(Clone, Debug)]
pub(crate) enum SuperStyle {
    /// A `super(cls, obj)` call. The keys are the arguments.
    ExplicitArgs(Idx<Key>, Idx<Key>),
    /// A no-argument `super()` call. The key is the `Self` type of the class we are in.
    /// The name is the method we are in.
    ImplicitArgs(Idx<KeyClass>, Identifier),
    /// `super(Any, Any)`. Useful when we encounter an error.
    Any,
}

#[derive(Clone, Debug, Copy, Dupe, PartialEq, Eq)]
pub(crate) enum AnnotationStyle {
    /// Annotated assignment: `x: MyType = my_value`
    Direct,
    /// Assignment or reassignment of an already-declared annotated variable:
    /// for example, `x: MyType` then `x = value`.
    /// Expression type takes precedence; annotation is an upper-bound hint.
    Forwarded,
}

#[derive(Clone, Debug)]
pub(crate) struct TypeParameter {
    pub(crate) name: Name,
    pub(crate) identity: QuantifiedIdentity,
    pub(crate) kind: QuantifiedKind,
    pub(crate) owner: Option<Name>,
}

/// Represents an `Idx<K>` for some `K: Keyed` other than `Key`
/// that we want to track for first-usage type inference.
#[derive(Clone, Debug)]
pub(crate) enum LinkedKey {
    Yield(Idx<KeyYield>),
    YieldFrom(Idx<KeyYieldFrom>),
    Expect(Idx<KeyExpect>),
}

#[derive(Clone, Debug)]
pub(crate) enum FirstUse {
    /// We are still awaiting a first use
    Undetermined,
    /// We encountered the first use, and it does not pin the type (so we should force
    /// all placeholder variables to default values).
    DoesNotPin,
    /// This binding is the first use, we should calculate it to get first-use based
    /// inference.
    UsedBy(Idx<Key>),
}

/// A phi node for a name defined above a loop that the loop may reassign.
#[derive(Clone, Debug)]
pub(crate) struct LoopPhi {
    /// On a back edge consisting solely of direct attribute stores, the last write to each field.
    pub(crate) effects: Option<Box<[(Name, Idx<Key>)]>>,
    /// The type from above the loop.
    pub(crate) prior: Idx<Key>,
    /// The value entering the loop, one of `branches`, which the solver starts from when the
    /// phi is part of a cycle.
    pub(crate) entering: Idx<Key>,
    /// The values that reach the loop's head: the one entering it and those its back edges
    /// carry.
    pub(crate) branches: SmallSet<Idx<Key>>,
    /// The writes to the name's attributes and items that the back edges made, when every back
    /// edge holds the value entering the loop and only its facets changed: the phi then joins as
    /// a narrow of the entering value, with the facets the writes wrote as reassignments, the way
    /// a `Phi` of narrows joins.
    pub(crate) written_facets: Option<WrittenFacetsId>,
}

/// Information about a branch in a Phi node.
#[derive(Clone, Debug)]
pub(crate) struct BranchInfo {
    /// The type key from this branch.
    pub(crate) value_key: Idx<Key>,
    /// The path of the merge's label the branch arrives by, if the branch may not reach the
    /// merge: the path's termination key solves to `Never` when control cannot leave the branch
    /// normally, in which case the branch is left out of the join.
    pub(crate) reach: Option<LabelPath>,
}

#[derive(Clone, Debug)]
pub(crate) enum TypeAliasParams {
    /// The legacy type parameters of an alias that binding knows to be one. An assignment that
    /// solving recognizes as an implicit alias has none, and collects them from its value.
    Legacy(Option<Idx<KeyLegacyTypeParams>>),
    Scoped(Option<TypeParams>),
    /// Type parameters for a type alias created via a `TypeAliasType` call
    /// `declared_params` are the params declared via the `type_params` keyword.
    /// `legacy_params` are the legacy type variables that the alias's value uses.
    TypeAliasType {
        declared_params: Vec<Expr>,
        legacy_params: Idx<KeyLegacyTypeParams>,
    },
}

/// attrs specifier info for a class-body assignment whose RHS is a `field()` / `attr.ib()` call.
/// The in-body value is typed `Any` so `@<field>.default`/`.validator`/`.converter` accesses resolve.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AttrsSpecifier {
    /// Legacy `attr.ib` accepts a positional `default`; kw-only `field` does not.
    pub(crate) kind: AttrsFieldSpecifierKind,
    /// The enclosing class, so solving can look up whether the field has a `@<field>.converter`
    /// decorator (which intercepts the `default=` value, exempting it from the field-type check).
    pub(crate) class_def_index: ClassDefId,
}

/// Data for a name assignment binding.
#[derive(Clone, Debug)]
pub(crate) struct NameAssign {
    pub(crate) name: Name,
    /// The assignment target, which can be on a different line from the value.
    pub(crate) name_range: TextRange,
    pub(crate) annotation: Option<(AnnotationStyle, Idx<KeyAnnotation>)>,
    pub(crate) expr: Box<Expr>,
    pub(crate) is_in_function_scope: bool,
    /// Known global/nonlocal writes outside module scope cannot take inline annotations.
    pub(crate) is_mutable_capture: bool,
    /// The class whose body directly contains this assignment, if any.
    pub(crate) class_key: Option<Idx<KeyClass>>,
    pub(crate) first_use: FirstUse,
    /// The Definition idx for this NameAssign, if infer_with_first_use is enabled.
    /// Used at solve time for inline first-use pinning and partial answer storage.
    pub(crate) def_idx: Option<Idx<Key>>,
    /// If `Some`, this assignment has an implicit receiver derived from
    /// flow state (currently: a same-scope `class` definition for the same
    /// name). The receiver provides contextual typing for the RHS and acts
    /// like an implicit annotation: incompatible writes do not change the
    /// visible binding, and the receiver type is preserved across same-scope
    /// rebinds.
    ///
    /// The idx points at the canonical class-object binding of the original
    /// class. The receiver-constrained semantics live entirely in the solver;
    /// the textual assignment is still bound as a real `NameAssign` so the
    /// RHS remains available for its own diagnostics and bookkeeping.
    pub(crate) receiver_idx: Option<Idx<Key>>,
    /// `Some` if the RHS is an attrs field specifier call (`field()` / `attr.ib()`).
    pub(crate) attrs_field_specifier: Option<AttrsSpecifier>,
    /// If this name was redefined or narrowed prior to this assignment, the previous definition or narrow.
    pub(crate) last_value_or_narrow: Option<Idx<Key>>,
    /// For an annotated assignment, the parameters of the enclosing function that are narrowed
    /// at this assignment.
    pub(crate) narrowed_params: Box<[Idx<Key>]>,
}

impl NameAssign {
    /// True if the visible binding is pinned by an external constraint —
    /// either an explicit annotation or an implicit class receiver. Pinned
    /// assignments skip implicit-type-alias wrapping and inlay-hint
    /// suggestions, since the pinning constraint already authoritatively
    /// describes the variable's type.
    pub(crate) fn is_pinned(&self) -> bool {
        self.annotation.is_some() || self.receiver_idx.is_some()
    }
}

/// Carries the canonical class identity for a receiver-constrained class
/// rebind through `MultiTargetAssign` and `UnpackedValue` bindings. The `name`
/// is the LHS being assigned to, and `idx` points at the canonical class-object
/// binding of the original `class` definition. Invariants and semantics match
/// `NameAssign::receiver_idx`.
#[derive(Clone, Debug)]
pub(crate) struct MultiTargetReceiver {
    pub(crate) name: Name,
    pub(crate) idx: Idx<Key>,
}

/// Data for a value at a specific position in an unpacked iterable expression.
#[derive(Clone, Debug)]
pub(crate) struct UnpackedValue {
    pub(crate) annotation: Option<Idx<KeyAnnotation>>,
    pub(crate) source: Idx<Key>,
    pub(crate) range: TextRange,
    pub(crate) position: UnpackedPosition,
    pub(crate) receiver: Option<Box<MultiTargetReceiver>>,
    /// Whether the unpacking is in a class body, where the target defines a class attribute.
    pub(crate) in_class_body: bool,
}

/// Data for a type alias binding.
#[derive(Clone, Debug)]
pub(crate) struct TypeAliasBinding {
    pub(crate) name: Name,
    pub(crate) tparams: TypeAliasParams,
    pub(crate) key_type_alias: Idx<KeyTypeAlias>,
    pub(crate) range: TextRange,
}

/// Data for a type alias reference binding.
#[derive(Clone, Debug)]
pub(crate) struct TypeAliasRefBinding {
    pub(crate) name: Name,
    pub(crate) key_type_alias: Idx<KeyTypeAlias>,
    pub(crate) tparams: TypeAliasParams,
}

/// Data for assigning to an attribute.
#[derive(Clone, Debug)]
pub(crate) struct AssignToAttribute {
    /// When the write contributes independently to a loop head, share its check with the head.
    pub(crate) effect: Option<Idx<Key>>,
    pub(crate) attr: ExprAttribute,
    pub(crate) value: Box<ExprOrBinding>,
    /// `Final` fields may be assigned inside `__init__`
    pub(crate) allow_assign_to_final: bool,
}

/// Data for an exhaustiveness check binding.
///
/// Contains multiple narrow entries `(Idx<Key>, Box<NarrowOp>, TextRange)`. At solve time,
/// if ANY entry narrows to `Never`, the construct is exhaustive. This enables multi-subject
/// and isinstance-based exhaustiveness without complex subject-extraction logic.
#[derive(Clone, Debug)]
pub(crate) struct ExhaustiveBinding {
    pub(crate) kind: ExhaustivenessKind,
    pub(crate) narrow_entries: Vec<(Idx<Key>, Box<NarrowOp>, TextRange)>,
}

/// A point in a suite that control passes only under a condition binding cannot settle.
///
/// Consecutive gates chain: a statement runs only if *every* gate before it was passed, which
/// makes the suite dead from the first gate that cannot be.
#[derive(Clone, Debug)]
pub(crate) struct SuiteGate {
    pub(crate) condition: GateCondition,
    /// Where this gate's dead region would begin: the first statement following it that is not a
    /// `raise` or a failing `assert`.
    pub(crate) start: TextSize,
    /// The expression statement at `start`, if that is what the region begins with. One of type
    /// `Never` is a divergence marker like a `raise`, the shape `assert_never` takes, and is not
    /// reported even when the gate is closed. The gate that statement opens covers whatever
    /// follows it.
    pub(crate) expr_at_start: Option<Idx<Key>>,
}

/// What must hold for control to pass a [`SuiteGate`].
#[derive(Clone, Debug)]
pub(crate) enum GateCondition {
    /// A `with` whose body ended in a jump. Control continues past it only if one of these
    /// managers suppresses the exception that reached it, so the code after is dead when every
    /// one of them is known not to.
    ManagerSuppresses { exits: ManagerExits },
    /// An expression statement. Control continues past it only if evaluating it returned, so
    /// the code after is dead when its type is `Never`.
    ExpressionReturns { result: Idx<Key> },
    /// A compound statement whose fall-through is a DNF of path endings (same shape as
    /// `ReturnImplicit`). Control continues past it only if every clause can fall through, so
    /// the code after is dead when any clause fully diverges.
    SomePathReturns { last_exprs: Box<[Box<[LastPath]>]> },
}

/// The `Key::ContextExit` of the context managers of a `with` statement that may suppress what a
/// gate asks about, the first `len` of the statement's managers, outermost first. The gates of one
/// statement share the list of its managers' exits.
#[derive(Clone, Debug)]
pub(crate) struct ManagerExits {
    exits: Arc<[Idx<Key>]>,
    len: usize,
}

impl ManagerExits {
    pub(crate) fn new(exits: Box<[Idx<Key>]>) -> Self {
        let len = exits.len();
        Self {
            exits: exits.into(),
            len,
        }
    }

    /// The exits of the first `len` of these managers.
    pub(crate) fn prefix(&self, len: usize) -> Self {
        debug_assert!(len <= self.len, "a prefix of the managers");
        Self {
            exits: self.exits.dupe(),
            len,
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = Idx<Key>> + '_ {
        self.exits[..self.len].iter().copied()
    }
}

/// Whether the code after a `with` statement sees the states where its body may raise, or the end
/// of its body. With `when_suppressed`, this solves to `Never` unless a manager may suppress an
/// exception or `end` is live: the code after the statement runs. Without it, this solves to
/// `Never` unless `end` is live or no manager may suppress an exception: the end's values reach
/// the code after the statement, which is dead in the second case and keeps them.
#[derive(Clone, Debug)]
pub(crate) struct SuppressedException {
    /// The managers that may suppress the exception. Any one of them suppressing it is enough for
    /// control flow to resume.
    pub(crate) exits: ManagerExits,
    pub(crate) when_suppressed: bool,
    /// The termination key of the end of the statement's body, which is live unless it solves to
    /// `Never`, or `None` where the end is dead.
    pub(crate) end: Option<Idx<Key>>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct LambdaParamId(pub(crate) u32);

/// Which rule a lambda's parameters follow, decided while its enclosing expression is bound.
#[derive(Copy, Clone, Debug)]
pub(crate) enum LambdaKind {
    Ordinary,
    /// A lambda whose parameter denotes a type rather than a runtime value.
    TypeLevel,
}

/// Binding data for a parameter introduced by a type-level lambda.
#[derive(Clone, Debug)]
pub(crate) struct TypeLevelLambdaParameter {
    /// Retained because the lambda expression can still pass through ordinary callable inference.
    /// With `identifier`, it determines the synthetic type binder independently of solve order.
    pub(crate) id: LambdaParamId,
    pub(crate) identifier: Identifier,
}

/// How `from m import x` names `x` in the importing module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImportAlias {
    /// `from m import x`.
    NoAlias,
    /// `from m import x as x`, an explicit re-export that does not rename `x`. Holds the range of
    /// the first `x`.
    SameName(TextRange),
    /// `from m import x as y`. Holds the range of `x`.
    Renamed(TextRange),
}

impl ImportAlias {
    /// The range of the original name `x` in `from m import x as ...`.
    pub(crate) fn original_name_range(self) -> Option<TextRange> {
        match self {
            Self::NoAlias => None,
            Self::SameName(range) | Self::Renamed(range) => Some(range),
        }
    }
}

/// Data for `Binding::Import`. Carries the `(module, name)` of an imported
/// symbol, plus metadata for downstream consumers.
#[derive(Clone, Debug)]
pub(crate) struct ImportBinding {
    /// The module being imported from.
    pub(crate) module: ModuleName,
    /// The name being imported.
    pub(crate) name: Name,
    /// Whether the import has an `as` clause, and whether it renames the name.
    pub(crate) alias: ImportAlias,
    /// `Some(range)` for user-written explicit `from X import Y` forms,
    /// where a deprecation warning should fire at solve time, attached
    /// to `range`. `None` for implicit synthetic imports (builtins
    /// wildcard injection, `typing.List` → `builtins.list` legacy
    /// aliases, and `from X import *` wildcards) where emitting
    /// per-name deprecation would be noise.
    pub(crate) check_deprecated: Option<TextRange>,
    /// If `Some`, the caller did NOT verify the name exists at bind
    /// time (so that the target module's Exports were not forced). At
    /// solve time, if the name is missing from the module's Exports,
    /// the solver falls back to the submodule / `__getattr__` /
    /// missing-attribute cascade. If `None`, the caller verified
    /// existence (wildcards, builtins injection, legacy typing aliases)
    /// and the solver may safely assume the export exists.
    pub(crate) fallback: Option<ImportFallback>,
}

/// Information required by the solve-time fallback cascade for
/// [`ImportBinding::fallback`].
#[derive(Clone, Debug)]
pub(crate) struct ImportFallback {
    /// Diagnostic context for the imported name. Its range is the per-name
    /// range (the `Alias` range, e.g. just `Y` or `Y as Z`), which anchors a
    /// `MissingModuleAttribute` error if the name can't be resolved inside an
    /// existing module, or a find error for the submodule the name refers to.
    /// The missing-module error for the module itself is handled by a separate
    /// per-statement `Binding::Module`.
    pub(crate) diagnostic: ModuleDiagnostic,
}

/// Data for a name in a class body that wasn't found in the static scope.
#[derive(Clone, Debug)]
pub(crate) struct ClassBodyUnknownName {
    pub(crate) class_key: Idx<KeyClass>,
    pub(crate) name: Identifier,
    pub(crate) suggestion: Option<Name>,
}

/// Where and how to report a `FindError` for the module of a `Binding::Module`.
#[derive(Clone, Debug)]
pub(crate) struct ModuleDiagnostic {
    pub(crate) range: TextRange,
    /// The names bound by the import have a fallback in an `except` clause, so only a module
    /// found without type information is reported.
    pub(crate) is_optional_import: bool,
    /// The import is inside an `if TYPE_CHECKING:` block and never runs, so a module found
    /// without its source is not reported.
    pub(crate) is_in_type_checking_block: bool,
    /// The import is relative (`from .x import y`). Its module name comes from the importing
    /// file's own package, so finding it on the fallback search path is not reported.
    pub(crate) is_relative_import: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum Binding {
    /// An expression, optionally with a Key saying what the type must be.
    /// The Key must be a type of types, e.g. `Type::Type`.
    Expr(Option<Idx<KeyAnnotation>>, Box<Expr>),
    // This binding is created specifically for stand-alone `Stmt::Expr` statements.
    // Unlike the general `Expr` binding above, this separate binding allows us to
    // perform additional checks that are only relevant for expressions in `Stmt::Expr`,
    // such as verifying for unused awaitables.
    // The boolean is whether the expression is a call to something defined as a `SpecialExport`
    StmtExpr(Box<Expr>, Option<SpecialExport>),
    /// Propagate a type to a new binding. Takes an optional annotation to
    /// check against (which will override the computed type if they disagree).
    /// The optional `MultiTargetReceiver` carries the canonical class identity
    /// when this is a receiver-constrained class rebind (`Other = Real = Dummy`),
    /// so the solver can apply the same checks as a single-target rebind.
    MultiTargetAssign(
        Option<Idx<KeyAnnotation>>,
        Idx<Key>,
        TextRange,
        Option<Box<MultiTargetReceiver>>,
    ),
    /// TypeVar or IntVar
    TypeVar(
        Box<(
            Option<Idx<KeyAnnotation>>,
            Identifier,
            Box<ExprCall>,
            QuantifiedKind,
            TParamDecl,
        )>,
    ),
    ParamSpec(
        Box<(
            Option<Idx<KeyAnnotation>>,
            Identifier,
            Box<ExprCall>,
            TParamDecl,
        )>,
    ),
    TypeVarTuple(
        Box<(
            Option<Idx<KeyAnnotation>>,
            Identifier,
            Box<ExprCall>,
            TParamDecl,
        )>,
    ),
    /// An expression returned from a function.
    ReturnExplicit(Box<ReturnExplicit>),
    /// The implicit return from a function.
    ReturnImplicit(ReturnImplicit),
    /// The return type of a function.
    ReturnType(Box<ReturnType>),
    /// A value in an iterable expression from a comprehension.
    /// The `TextRange` is the position of the comprehension target, used for go-to-def.
    /// The boolean indicates whether the target unpacks the iteration value.
    IterableValueComprehension(Box<Expr>, IsAsync, TextRange, bool),
    /// A value in an iterable expression from a for-loop,
    /// e.g. `for x in items`. Keeps the optional annotation from the loop target.
    /// The fourth argument indicates whether the target unpacks the iteration value.
    /// The last argument is whether the loop is in a class body, where the target defines a
    /// class attribute.
    IterableValueLoop(Option<Idx<KeyAnnotation>>, Box<Expr>, IsAsync, bool, bool),
    /// A value produced by entering a context manager.
    /// The second argument is the expression of the context manager and its range.
    /// The fourth argument indicates whether the context manager is async or not.
    /// The last argument is whether the `with` is in a class body, where the target defines a
    /// class attribute.
    ContextValue(
        Option<Idx<KeyAnnotation>>,
        Idx<Key>,
        TextRange,
        IsAsync,
        bool,
    ),
    /// What the `__exit__` (`__aexit__` if async) of a `with` item's context manager, the
    /// expression's key, returns when called with an exception. Every check of whether the item
    /// may suppress an exception reads it, so the call is solved once per item.
    ContextExit(Idx<Key>, IsAsync),
    /// A value at a specific position in an unpacked iterable expression.
    /// Example: UnpackedValue(('a', 'b')), 1) represents 'b'.
    /// The optional `MultiTargetReceiver` carries the canonical class identity
    /// when this is a receiver-constrained class rebind (`Real, _ = (Dummy, 0)`),
    /// so the solver can apply the same checks as a single-target rebind.
    UnpackedValue(Box<UnpackedValue>),
    /// A type where we have an annotation, but also a type we computed.
    /// If the annotation has a type inside it (e.g. `int` then use the annotation).
    /// If the annotation doesn't (e.g. it's `Final`), then use the binding.
    AnnotatedType(Idx<KeyAnnotation>, Box<Binding>),
    /// A record of an "augmented assignment" statement like `x -= _`
    /// or `a.b *= _`. These desugar to special method calls.
    AugAssign(Option<Idx<KeyAnnotation>>, Box<StmtAugAssign>),
    /// The None type, constructed lazily with TypeHeap during solving.
    None,
    /// An Any type with a specific style, constructed lazily with TypeHeap during solving.
    Any(AnyStyle),
    /// A global variable.
    Global(ImplicitGlobal),
    /// A type parameter.
    TypeParameter(Box<TypeParameter>),
    /// A type variable whose identity is fixed while binding, such as a name
    /// declared by `@shape_vars` and referenced inside a `Shaped` shape string.
    Quantified(Box<Quantified>),
    /// The type of a function.
    Function {
        /// A reference to the KeyDecoratedFunction that points to the def.
        decorated_idx: Idx<KeyDecoratedFunction>,
        /// An optional reference to any previous function in the same flow by the same name;
        /// this is needed to fold `@overload` decorated defs into a single type.
        pred_idx: Option<Idx<Key>>,
        /// Whether the function is defined within a class scope.
        in_class: bool,
    },
    /// An import statement, typically with `Self::Import`.
    Import(Box<ImportBinding>),
    /// A class definition, points to a BindingClass and any decorators.
    ClassDef(Idx<KeyClass>, Box<[Idx<KeyDecorator>]>),
    /// A forward reference to another binding.
    Forward(Idx<Key>),
    /// A checkpoint of a long chain of narrows and merges of a name: a forward reference to the
    /// chain's newest narrow. Solving it solves the checkpoints it names first, so that solving the
    /// end of a long chain recurses through at most one stretch of narrows and merges at a time
    /// (see `MAX_FLOW_NARROW_DEPTH`).
    FlowCheckpoint(Box<FlowCheckpoint>),
    /// A definition boundary for a capture pattern. It forwards type information during solving,
    /// but origin and definition lookups must not follow it through to the matched subject.
    PatternCapture(Idx<Key>),
    /// Like Forward, but widens implicit literals.
    PromoteForward(Idx<Key>),
    /// A forward reference produced during first-use resolution of a partial type.
    /// Behaves identically to `Forward` but marks that this indirection came from
    /// the partial-type / first-use machinery. It forwards to the partial type's `NameAssign`,
    /// or to a join that holds it (see `Bindings::first_use_join`).
    ForwardToFirstUse(Idx<Key>),
    /// A phi node, representing the union of several alternative keys.
    /// Each BranchInfo contains the value key and, if it may not reach the merge, the label path
    /// from one branch. A join of narrows of a base (`JoinStyle::NarrowOf`) also names the writes
    /// to the attributes and items of the name that the branches made since the base, if any.
    Phi(
        JoinStyle<Idx<Key>>,
        Box<[BranchInfo]>,
        Option<WrittenFacetsId>,
    ),
    /// A phi node for a name that was defined above a loop. This can involve recursion
    /// due to reassingment in the loop, so we provide a prior idx of the type from above
    /// the loop, which can be used if the resulting Var is forced.
    LoopPhi(Box<LoopPhi>),
    /// A narrowed type.
    Narrow(Idx<Key>, Box<NarrowOp>, NarrowUseLocation),
    /// An import of a module.
    /// Also contains the path along the module to bind, optionally a key
    /// with the previous import to this binding (in which case merge the
    /// modules), and optionally a `ModuleDiagnostic` describing where and
    /// whether to emit a missing-module diagnostic if `module_exists` returns
    /// a `FindError` at solve time. It is `Some` for top-level `import X`
    /// statements and `None` when the binding is constructed
    /// internally — for example by `solve_import`'s submodule fallback,
    /// where the cascade is responsible for any missing-module
    /// diagnostic.
    Module(
        Box<(
            ModuleName,
            Box<[Name]>,
            Option<Idx<Key>>,
            Option<ModuleDiagnostic>,
        )>,
    ),
    /// An assignment to a name.
    NameAssign(Box<NameAssign>),
    /// A type alias (legacy, scoped, or `TypeAliasType` call).
    /// Note that ambiguous assignments like `X = Foo` are handled via `NameAssign` bindings, which
    /// are possibly converted to type aliases in the answers phase. Only assignments that we can
    /// unambiguously determine are type aliases without type info get `TypeAlias` bindings.
    TypeAlias(Box<TypeAliasBinding>),
    /// A reference to a type alias, produced when a name in a type alias RHS
    /// resolves to another type alias definition. Directly produces a
    /// `Forallable::TypeAlias(TypeAliasData::Ref(...))` at solve time.
    TypeAliasRef(Box<TypeAliasRefBinding>),
    /// An entry in a MatchMapping. The Key looks up the value being matched, the Expr is the key we're extracting.
    PatternMatchMapping(Box<Expr>, Idx<Key>),
    /// The `**rest` capture of a MatchMapping, a new `dict` of the entries that the pattern does
    /// not extract. The Key looks up the value being matched.
    PatternMatchMappingRest(Idx<Key>),
    /// An entry in a MatchClass. The Key looks up the value being matched, the Expr is the class name.
    /// Positional patterns index into __match_args__, and keyword patterns match an attribute name.
    PatternMatchClassPositional(Box<(Box<Expr>, usize, Idx<Key>, TextRange)>),
    PatternMatchClassKeyword(Box<(Box<Expr>, Identifier, Idx<Key>)>),
    /// Binding for one exception-class expression in an `except` clause, producing the
    /// instance type it catches. A single expression can still yield a union, because a
    /// non-literal tuple (`except errors:`) is only decomposed at solve time.
    /// The boolean flag distinguishes `except*` from `except`.
    ExceptionClass(Box<Expr>, bool),
    /// Binding for an `except` (if the boolean flag is false) or `except*` (if the boolean
    /// flag is true) clause, producing the type of the name it binds. The keys are its
    /// [`Binding::ExceptionClass`] elements, in source order; the list is empty only for
    /// `except ()`, which catches nothing. The range covers the clause's exception-class
    /// expression, and is where clause-level (as opposed to class-level) errors go.
    ExceptionHandler(Box<[Idx<Key>]>, bool, TextRange),
    /// Binding for an ordinary lambda parameter.
    /// The owner is the binding whose expression contains this lambda. Solving the owner installs
    /// the parameter's contextual type in thread-local state, so the parameter forces the owner
    /// to solve first, which makes its type independent of solve order.
    LambdaParameter(LambdaParamId, Idx<Key>),
    /// Parameter of a lambda without an owner binding: one in static type information, such as
    /// `Annotated` metadata, which is not type-checked, or in a decorator of a definition dropped
    /// by parse-error recovery. The parameter is always an implicit `Any`.
    StaticLambdaParameter(LambdaParamId),
    /// Parameter of a type-level lambda. It denotes a deterministic synthetic type binder rather
    /// than a contextual value type. The experimental `shape_extensions.MapIntTuples` operation
    /// is currently the only syntax that creates this binding.
    TypeLevelLambdaParameter(Box<TypeLevelLambdaParameter>),
    /// Binding for a function parameter. We either have an annotation, or we will determine the
    /// parameter type when solving the function type.
    FunctionParameter(Box<FunctionParameter>),
    /// The result of a `super()` call.
    SuperInstance(Box<(SuperStyle, TextRange)>),
    /// The result of assigning to an attribute. This operation cannot change the *type* of the
    /// name to which we are assigning, but it *can* change the live attribute narrows.
    AssignToAttribute(Box<AssignToAttribute>),
    /// The store and its receiver before the loop. Only the single assigned field is returned.
    AttributeEffect(Idx<Key>, Idx<Key>),
    /// The receiver of a single attribute load. Solve the field's source, but follow
    /// the actual receiver for navigation and other walks to the name's definition.
    FieldRead {
        source: Idx<Key>,
        receiver: Idx<Key>,
    },
    /// The result of assigning to a subscript, used for narrowing.
    AssignToSubscript(Box<(ExprSubscript, Box<ExprOrBinding>)>),
    /// A placeholder binding, used to force the solving of some other `K::Value` (for
    /// example, forcing a `BindingExpect` to be solved) in the context of first-usage-based
    /// inference of partial types.
    UsageLink(LinkedKey),
    /// `del` statement
    Delete(Box<Expr>),
    /// A name with the narrows of these attributes forgotten, or of all its attributes and items
    /// if `None`.
    ClearFacets(Box<(Idx<Key>, Option<Box<[Name]>>)>),
    /// A name in the class body that wasn't found in the static scope
    /// It could either be an unbound name or a reference to an inherited attribute
    /// We'll find out which when we solve the class. The boolean records whether a postponed or
    /// quoted annotation may also resolve an attribute declared later in the same class body.
    ClassBodyUnknownName(Box<ClassBodyUnknownName>),
    /// A match statement or if/elif chain that may be type-exhaustive.
    /// Resolves to Never if ANY narrow entry narrows to Never, None otherwise.
    Exhaustive(Box<ExhaustiveBinding>),
    /// The code following a `with` statement whose body terminated. An exception
    /// raised in the body may be suppressed by the context manager, in which case
    /// control flow resumes after the `with`.
    /// Resolves to `Never` if the body terminates and no context manager suppresses.
    SuppressedException(Box<SuppressedException>),
    /// The answer of the second key where the first, a gate, is not `Never`, and `Never` where it
    /// is, without solving the second key, so that a join that takes the second key only where the
    /// gate is live does not depend on it where the gate is dead.
    Gated(Box<(Idx<Key>, Idx<Key>)>),
    /// Resolves to `Never` when control never evaluates the test, because an earlier test in
    /// the chain is always true. Otherwise resolves to `Literal[True]` or `Literal[False]` when
    /// declarations settle the test's value in every environment, and to `bool` when they don't.
    BranchTest(Box<BranchTest>),
    /// Resolves to `Never` when control cannot leave the suite normally: either its test makes
    /// it dead, or its `last` termination key is `Never`. Resolves to `None` otherwise.
    BranchEnd(Box<BranchEnd>),
    /// Whether the module mutates a `functools` wrapper, solved as a `bool` literal.
    FunctoolsWrapperMutation(bool),
    /// A sentinel, with the annotation of its variable, the range of its `Sentinel` call and its
    /// declaration. Its name is the answer of `KeySentinelName`.
    Sentinel(Box<(Option<Idx<KeyAnnotation>>, TextRange, DeclarationId)>),
}

impl DisplayWith<Bindings> for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        let m = ctx.module();
        let ann = |k: &Option<Idx<KeyAnnotation>>| match k {
            None => "None".to_owned(),
            Some(k) => ctx.display(*k).to_string(),
        };
        match self {
            Self::Expr(a, x) => write!(f, "Expr({}, {})", ann(a), m.display(x)),
            Self::Quantified(q) => write!(f, "Quantified({})", q.name()),
            Self::StmtExpr(x, _) => write!(f, "StmtExpr({})", m.display(x)),
            Self::MultiTargetAssign(a, idx, range, receiver) => {
                write!(
                    f,
                    "MultiTargetAssign({}, {}, {}",
                    ann(a),
                    ctx.display(*idx),
                    m.display(range),
                )?;
                if let Some(receiver) = receiver {
                    write!(
                        f,
                        ", receiver={}@{}",
                        receiver.name,
                        ctx.display(receiver.idx)
                    )?;
                }
                write!(f, ")")
            }
            Self::TypeVar(x) => {
                let (a, name, call, kind, _) = x.as_ref();
                write!(f, "{kind}({}, {name}, {})", ann(a), m.display(call))
            }
            Self::ParamSpec(x) => {
                let (a, name, call, _) = x.as_ref();
                write!(f, "ParamSpec({}, {name}, {})", ann(a), m.display(call))
            }
            Self::TypeVarTuple(x) => {
                let (a, name, call, _) = x.as_ref();
                write!(f, "TypeVarTuple({}, {name}, {})", ann(a), m.display(call))
            }
            Self::Sentinel(x) => {
                let (a, range, declaration) = x.as_ref();
                write!(
                    f,
                    "sentinel({}, {declaration}, {})",
                    ann(a),
                    m.display(range)
                )
            }
            Self::FunctoolsWrapperMutation(b) => write!(f, "FunctoolsWrapperMutation({b})"),
            Self::ReturnExplicit(x) => {
                write!(f, "ReturnExplicit({}, ", ann(&x.annot))?;
                match &x.expr {
                    None => write!(f, "None")?,
                    Some(x) => write!(f, "{}", m.display(x))?,
                }
                if x.is_generator {
                    write!(f, ", is_generator")?;
                }
                if x.is_async {
                    write!(f, ", is_async")?;
                }
                write!(f, ")")
            }
            Self::ReturnImplicit(_) => write!(f, "ReturnImplicit(_)"),
            Self::ReturnType(_) => write!(f, "ReturnType(_)"),
            Self::IterableValueComprehension(x, sync, _, _) => {
                write!(f, "IterableValueComprehension({}, {sync:?})", m.display(x))
            }
            Self::IterableValueLoop(a, x, sync, _, _) => {
                write!(
                    f,
                    "IterableValueLoop({}, {}, {sync:?})",
                    ann(a),
                    m.display(x)
                )
            }
            Self::ExceptionClass(x, b) => write!(f, "ExceptionClass({}, {b:?})", m.display(x)),
            Self::ExceptionHandler(xs, b, r) => {
                write!(f, "ExceptionHandler([")?;
                for (i, idx) in xs.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", ctx.display(*idx))?;
                }
                write!(f, "], {b:?}, {})", m.display(r))
            }
            Self::ContextValue(a, x, _, kind, _) => {
                write!(f, "ContextValue({}, {}, {kind:?})", ann(a), ctx.display(*x))
            }
            Self::ContextExit(x, kind) => write!(f, "ContextExit({}, {kind:?})", ctx.display(*x)),
            Self::UnpackedValue(value) => {
                let pos = match &value.position {
                    UnpackedPosition::ExactIndex(i, _) | UnpackedPosition::Index(i, _) => {
                        i.to_string()
                    }
                    UnpackedPosition::ReverseIndex(i, _) => format!("-{i}"),
                    UnpackedPosition::Slice(i, j) => {
                        let end = match j {
                            0 => "".to_owned(),
                            _ => format!("-{j}"),
                        };
                        format!("{i}:{end}")
                    }
                };
                write!(
                    f,
                    "UnpackedValue({}, {}, {}, {}",
                    ann(&value.annotation),
                    ctx.display(value.source),
                    m.display(&value.range),
                    pos
                )?;
                if let Some(receiver) = &value.receiver {
                    write!(
                        f,
                        ", receiver={}@{}",
                        receiver.name,
                        ctx.display(receiver.idx)
                    )?;
                }
                write!(f, ")")
            }
            Self::Function { decorated_idx, .. } => {
                write!(f, "Function({})", ctx.display(*decorated_idx))
            }
            Self::Import(x) => {
                write!(
                    f,
                    "Import({}, {}, {:?}, check_dep={:?}, fallback={})",
                    x.module,
                    x.name,
                    x.alias,
                    x.check_deprecated,
                    x.fallback.is_some()
                )
            }
            Self::ClassDef(x, _) => write!(f, "ClassDef({})", ctx.display(*x)),
            Self::Forward(k) => write!(f, "Forward({})", ctx.display(*k)),
            Self::FlowCheckpoint(checkpoint) => {
                write!(f, "FlowCheckpoint({}", ctx.display(checkpoint.target))?;
                for (i, previous) in checkpoint.previous.iter().enumerate() {
                    let separator = if i == 0 { " after " } else { ", " };
                    write!(f, "{separator}{}", ctx.display(*previous))?;
                }
                write!(f, ")")
            }
            Self::PatternCapture(k) => write!(f, "PatternCapture({})", ctx.display(*k)),
            Self::PromoteForward(k) => write!(f, "PromoteForward({})", ctx.display(*k)),
            Self::ForwardToFirstUse(k) => {
                write!(f, "ForwardToFirstUse({})", ctx.display(*k))
            }
            Self::AugAssign(a, s) => write!(f, "AugAssign({}, {})", ann(a), m.display(s)),
            Self::None => write!(f, "None"),
            Self::Any(style) => write!(f, "Any({style:?})"),
            Self::Global(g) => write!(f, "Global({})", g.name()),
            Self::TypeParameter(tp) => {
                write!(f, "TypeParameter({}, {}, ..)", tp.identity, tp.kind)
            }
            Self::AnnotatedType(k1, k2) => {
                write!(
                    f,
                    "AnnotatedType({}, {})",
                    ctx.display(*k1),
                    k2.display_with(ctx)
                )
            }
            Self::Module(x) => {
                let (m, path, key, _) = x.as_ref();
                write!(
                    f,
                    "Module({m}, {}, {})",
                    path.join("."),
                    match key {
                        None => "None".to_owned(),
                        Some(k) => ctx.display(*k).to_string(),
                    }
                )
            }
            Self::Phi(style, branches, _) => {
                write!(
                    f,
                    "Phi({style:?}, {})",
                    intersperse_iter("; ", || branches
                        .iter()
                        .map(|branch| ctx.display(branch.value_key))),
                )
            }
            Self::LoopPhi(phi) => {
                write!(
                    f,
                    "LoopPhi({}, {})",
                    ctx.display(phi.prior),
                    intersperse_iter("; ", || phi.branches.iter().map(|x| ctx.display(*x)))
                )
            }
            Self::Narrow(k, op, _) => {
                write!(
                    f,
                    "Narrow({}, {})",
                    ctx.display(*k),
                    op.display_with(ctx.module())
                )
            }
            Self::NameAssign(x) if x.annotation.is_none() => {
                write!(f, "NameAssign({}, None, {})", x.name, m.display(&x.expr))
            }
            Self::NameAssign(x) => {
                let (style, annot) = x.annotation.as_ref().unwrap();
                write!(
                    f,
                    "NameAssign({}, {style:?}, {}, {})",
                    x.name,
                    ctx.display(*annot),
                    m.display(&x.expr)
                )
            }
            Self::TypeAlias(x) => write!(f, "TypeAlias({})", x.name),
            Self::TypeAliasRef(x) => write!(f, "TypeAliasRef({})", x.name),
            Self::PatternMatchMapping(mapping_key, binding_key) => {
                write!(
                    f,
                    "PatternMatchMapping({}, {})",
                    m.display(mapping_key),
                    ctx.display(*binding_key),
                )
            }
            Self::PatternMatchMappingRest(k) => {
                write!(f, "PatternMatchMappingRest({})", ctx.display(*k))
            }
            Self::PatternMatchClassPositional(pattern) => {
                let (class, idx, key, range) = pattern.as_ref();
                write!(
                    f,
                    "PatternMatchClassPositional({}, {idx}, {}, {})",
                    m.display(class),
                    ctx.display(*key),
                    m.display(range),
                )
            }
            Self::PatternMatchClassKeyword(x) => {
                let (class, attr, key) = x.as_ref();
                write!(
                    f,
                    "PatternMatchClassKeyword({}, {attr}, {})",
                    m.display(class),
                    ctx.display(*key),
                )
            }
            Self::LambdaParameter(id, owner) => {
                write!(f, "LambdaParameter(id={id:?}, owner={owner:?})")
            }
            Self::StaticLambdaParameter(id) => write!(f, "StaticLambdaParameter(id={id:?})"),
            Self::TypeLevelLambdaParameter(parameter) => {
                write!(f, "TypeLevelLambdaParameter({parameter:?})")
            }
            Self::FunctionParameter(x) => write!(
                f,
                "FunctionParameter({})",
                match x.as_ref() {
                    FunctionParameter::Annotated(k) => ctx.display(*k).to_string(),
                    FunctionParameter::Unannotated(k, _, _, _) => ctx.display(*k).to_string(),
                }
            ),
            Self::SuperInstance(x) => match &x.0 {
                SuperStyle::ExplicitArgs(cls, obj) => {
                    write!(
                        f,
                        "SuperInstance::Explicit({}, {})",
                        ctx.display(*cls),
                        ctx.display(*obj)
                    )
                }
                SuperStyle::ImplicitArgs(k, v) => {
                    write!(f, "SuperInstance::Implicit({}, {v})", ctx.display(*k))
                }
                SuperStyle::Any => write!(f, "SuperInstance::Any"),
            },
            Self::FieldRead { source, receiver } => write!(
                f,
                "FieldRead({}, {})",
                ctx.display(*source),
                ctx.display(*receiver)
            ),
            Self::AttributeEffect(store, receiver) => write!(
                f,
                "AttributeEffect({}, {})",
                ctx.display(*store),
                ctx.display(*receiver)
            ),
            Self::AssignToAttribute(x) => {
                write!(
                    f,
                    "AssignToAttribute({}, {}, {}, allow_assign_to_final={})",
                    m.display(&x.attr.value),
                    x.attr.attr,
                    x.value.display_with(ctx),
                    x.allow_assign_to_final
                )
            }
            Self::AssignToSubscript(x) => {
                let (subscript, val) = x.as_ref();
                write!(
                    f,
                    "AssignToSubscript({}, {}, {})",
                    m.display(subscript.value.as_ref()),
                    m.display(subscript.slice.as_ref()),
                    val.display_with(ctx)
                )
            }
            Self::UsageLink(usage_key) => {
                write!(f, "UsageLink(")?;
                match usage_key {
                    LinkedKey::Yield(idx) => write!(f, "{}", m.display(ctx.idx_to_key(*idx)))?,
                    LinkedKey::YieldFrom(idx) => write!(f, "{}", m.display(ctx.idx_to_key(*idx)))?,
                    LinkedKey::Expect(idx) => write!(f, "{}", m.display(ctx.idx_to_key(*idx)))?,
                }
                write!(f, ")")
            }
            Self::Delete(x) => write!(f, "Delete({})", m.display(x)),
            Self::ClearFacets(x) => write!(f, "ClearFacets({}, {:?})", ctx.display(x.0), x.1),
            Self::ClassBodyUnknownName(x) => {
                let ClassBodyUnknownName {
                    class_key,
                    name,
                    suggestion,
                } = x.as_ref();
                write!(
                    f,
                    "ClassBodyUnknownName({}, {}",
                    m.display(ctx.idx_to_key(*class_key)),
                    name,
                )?;
                if let Some(suggestion) = suggestion {
                    write!(f, ", {suggestion}")?;
                }
                write!(f, ")")
            }
            Self::Exhaustive(x) => {
                write!(f, "Exhaustive({:?}, [", x.kind)?;
                for (i, (idx, op, range)) in x.narrow_entries.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(
                        f,
                        "({}, {}, {})",
                        ctx.display(*idx),
                        m.display(op),
                        m.display(range)
                    )?;
                }
                write!(f, "])")
            }
            Self::Gated(x) => write!(f, "Gated({}, {})", ctx.display(x.0), ctx.display(x.1)),
            Self::SuppressedException(x) => {
                write!(f, "SuppressedException([")?;
                for (i, idx) in x.exits.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", ctx.display(idx))?;
                }
                write!(f, "], {}", x.when_suppressed)?;
                if let Some(end) = x.end {
                    write!(f, ", {}", ctx.display(end))?;
                }
                write!(f, ")")
            }
            Self::BranchTest(x) => {
                write!(f, "BranchTest({}, ", m.display(&x.test))?;
                match x.previous {
                    Some(previous) => write!(f, "{})", ctx.display(previous)),
                    None => write!(f, "first)"),
                }
            }
            Self::BranchEnd(x) => {
                write!(f, "BranchEnd({}, {}, ", ctx.display(x.test), x.runs_when)?;
                match x.last {
                    Some(last) => write!(f, "{})", ctx.display(last)),
                    None => write!(f, "none)"),
                }
            }
        }
    }
}

impl Binding {
    /// An implicit synthetic import of `name` from `module`, which exists there.
    pub(crate) fn synthetic_import(module: ModuleName, name: Name) -> Self {
        Self::Import(Box::new(ImportBinding {
            module,
            name,
            alias: ImportAlias::NoAlias,
            check_deprecated: None,
            fallback: None,
        }))
    }

    /// The next step of the walk from a read to the binding it starts from before narrowing: the
    /// binding that a narrow, or a join of narrows of one base, narrows; the key a forward takes its
    /// value from; and from a checkpoint, as far as the binder walked when it made it. The binder's
    /// and the solver's walks share it, so they agree on where a read starts.
    pub(crate) fn before_narrowing_step(&self) -> Option<Idx<Key>> {
        match self {
            Binding::FlowCheckpoint(checkpoint) => Some(checkpoint.before_narrowing),
            Binding::Narrow(next, ..) | Binding::Phi(JoinStyle::NarrowOf(next), ..) => Some(*next),
            binding => binding.forward_target(),
        }
    }

    /// The key that this binding takes its value from, if it forwards one. A `Forward` and a
    /// `FlowCheckpoint` have that key's answer, a `PromoteForward` has it with implicit literals
    /// promoted, and a `ForwardToFirstUse` has it once the first use has pinned it, and the
    /// provisional answer before. Walkers that look for where a value comes from follow it, so
    /// that they all see through every kind of forward. A `PatternCapture` is not one: origin and
    /// definition lookups stop at it.
    pub(crate) fn forward_target(&self) -> Option<Idx<Key>> {
        match self {
            Binding::Forward(target)
            | Binding::PromoteForward(target)
            | Binding::ForwardToFirstUse(target) => Some(*target),
            Binding::FlowCheckpoint(checkpoint) => Some(checkpoint.target),
            Binding::FieldRead { receiver, .. } => Some(*receiver),
            Binding::Expr(..)
            | Binding::StmtExpr(..)
            | Binding::MultiTargetAssign(..)
            | Binding::TypeVar(..)
            | Binding::ParamSpec(..)
            | Binding::TypeVarTuple(..)
            | Binding::ReturnExplicit(..)
            | Binding::ReturnImplicit(..)
            | Binding::ReturnType(..)
            | Binding::IterableValueComprehension(..)
            | Binding::IterableValueLoop(..)
            | Binding::ContextValue(..)
            | Binding::ContextExit(..)
            | Binding::UnpackedValue(..)
            | Binding::AnnotatedType(..)
            | Binding::AugAssign(..)
            | Binding::None
            | Binding::Any(..)
            | Binding::Global(..)
            | Binding::TypeParameter(..)
            | Binding::Quantified(..)
            | Binding::Function { .. }
            | Binding::Import(..)
            | Binding::ClassDef(..)
            | Binding::PatternCapture(..)
            | Binding::Phi(..)
            | Binding::LoopPhi(..)
            | Binding::Gated(..)
            | Binding::Narrow(..)
            | Binding::Module(..)
            | Binding::NameAssign(..)
            | Binding::TypeAlias(..)
            | Binding::TypeAliasRef(..)
            | Binding::PatternMatchMapping(..)
            | Binding::PatternMatchMappingRest(..)
            | Binding::PatternMatchClassPositional(..)
            | Binding::PatternMatchClassKeyword(..)
            | Binding::ExceptionClass(..)
            | Binding::ExceptionHandler(..)
            | Binding::LambdaParameter(..)
            | Binding::StaticLambdaParameter(..)
            | Binding::TypeLevelLambdaParameter(..)
            | Binding::FunctionParameter(..)
            | Binding::SuperInstance(..)
            | Binding::AttributeEffect(..)
            | Binding::AssignToAttribute(..)
            | Binding::AssignToSubscript(..)
            | Binding::UsageLink(..)
            | Binding::Delete(..)
            | Binding::ClearFacets(..)
            | Binding::ClassBodyUnknownName(..)
            | Binding::Exhaustive(..)
            | Binding::SuppressedException(..)
            | Binding::BranchTest(..)
            | Binding::BranchEnd(..)
            | Binding::FunctoolsWrapperMutation(..)
            | Binding::Sentinel(..) => None,
        }
    }

    /// Return the best guess for the kind of a symbol X, if this binding is pointed to by
    /// a definition key of X.
    pub(crate) fn symbol_kind(&self) -> Option<SymbolKind> {
        match self {
            Binding::TypeVar(_)
            | Binding::ParamSpec(_)
            | Binding::TypeVarTuple(_)
            | Binding::TypeParameter(_)
            | Binding::Quantified(_) => Some(SymbolKind::TypeParameter),
            Binding::Global(_) => Some(SymbolKind::Variable),
            Binding::Function { in_class, .. } => {
                if *in_class {
                    Some(SymbolKind::Method)
                } else {
                    Some(SymbolKind::Function)
                }
            }
            Binding::Import(_) => {
                // TODO: maybe we can resolve it to see its symbol kind
                Some(SymbolKind::Variable)
            }
            Binding::ClassDef(_, _) => Some(SymbolKind::Class),
            Binding::Module(_) => Some(SymbolKind::Module),
            Binding::TypeAlias(_) => Some(SymbolKind::TypeAlias),
            Binding::TypeAliasRef(_) => Some(SymbolKind::TypeAlias),
            // A receiver-constrained class assignment is class-shaped (the
            // visible result is whichever class the receiver-compatibility
            // decision chose), so present it as a class in IDE metadata
            // rather than a constant/variable assignment.
            Binding::NameAssign(x) if x.receiver_idx.is_some() => Some(SymbolKind::Class),
            Binding::NameAssign(x) if is_constant_name(&x.name) => Some(SymbolKind::Constant),
            Binding::Sentinel(_) => Some(SymbolKind::Constant),
            Binding::NameAssign(_) => Some(SymbolKind::Variable),
            Binding::LambdaParameter(..)
            | Binding::StaticLambdaParameter(_)
            | Binding::TypeLevelLambdaParameter(_)
            | Binding::FunctionParameter(_) => Some(SymbolKind::Parameter),
            Binding::PatternCapture(_) | Binding::PatternMatchMappingRest(_) => {
                Some(SymbolKind::Variable)
            }
            Binding::IterableValueComprehension(..) | Binding::IterableValueLoop(..) => {
                Some(SymbolKind::Variable)
            }
            Binding::ContextValue(_, _, _, _, _) | Binding::ExceptionHandler(_, _, _) => {
                Some(SymbolKind::Variable)
            }
            // Receiver-constrained multi-target / unpacked rebinds are
            // class-shaped — match the `NameAssign` path above.
            Binding::MultiTargetAssign(_, _, _, Some(_)) => Some(SymbolKind::Class),
            Binding::UnpackedValue(value) if value.receiver.is_some() => Some(SymbolKind::Class),
            Binding::UnpackedValue(_) => Some(SymbolKind::Variable),
            Binding::AugAssign(_, _)
            | Binding::Expr(_, _)
            | Binding::MultiTargetAssign(_, _, _, None)
            | Binding::AnnotatedType(_, _) => Some(SymbolKind::Variable),
            Binding::StmtExpr(_, _)
            | Binding::ReturnExplicit(_)
            | Binding::ReturnImplicit(_)
            | Binding::ReturnType(_)
            | Binding::None
            | Binding::Any(_)
            | Binding::Forward(_)
            | Binding::FlowCheckpoint(..)
            | Binding::PromoteForward(_)
            | Binding::ForwardToFirstUse(_)
            | Binding::Phi(..)
            | Binding::LoopPhi(_)
            | Binding::Narrow(_, _, _)
            | Binding::PatternMatchMapping(_, _)
            | Binding::PatternMatchClassPositional(_)
            | Binding::PatternMatchClassKeyword(_)
            | Binding::SuperInstance(_)
            | Binding::FieldRead { .. }
            | Binding::AttributeEffect(..)
            | Binding::AssignToAttribute(_)
            | Binding::UsageLink(_)
            | Binding::AssignToSubscript(_)
            | Binding::Delete(_)
            | Binding::ClearFacets(_)
            | Binding::ClassBodyUnknownName(_)
            | Binding::Exhaustive(_)
            | Binding::ExceptionClass(_, _)
            | Binding::SuppressedException(_)
            | Binding::Gated(_)
            | Binding::ContextExit(..)
            | Binding::BranchTest(_)
            | Binding::BranchEnd(_)
            | Binding::FunctoolsWrapperMutation(_) => None,
        }
    }
}

/// An export binding. Every export is a forward reference to a `Key`, optionally
/// with an annotation, except for a special form exported by `typing_extensions`.
#[derive(Clone, Debug)]
pub(crate) enum BindingExport {
    Forward(Idx<Key>),
    PromoteForward(Idx<Key>),
    AnnotatedForward(Idx<KeyAnnotation>, Idx<Key>),
    /// A special form exported by `typing_extensions`, whose type comes from its name
    /// rather than from its definition at the `Key`.
    SpecialForm(SpecialForm, Idx<Key>),
}

impl BindingExport {
    pub(crate) fn forward_maybe_promote(idx: Idx<Key>, name: &Name) -> Self {
        if is_constant_name(name) {
            Self::Forward(idx)
        } else {
            Self::PromoteForward(idx)
        }
    }

    /// The forwarded key index that this export points to.
    pub(crate) fn key_idx(&self) -> Idx<Key> {
        match self {
            Self::Forward(idx)
            | Self::PromoteForward(idx)
            | Self::AnnotatedForward(_, idx)
            | Self::SpecialForm(_, idx) => *idx,
        }
    }
}

impl DisplayWith<Bindings> for BindingExport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        match self {
            Self::Forward(idx) => write!(f, "BindingExport::Forward({})", ctx.display(*idx)),
            Self::PromoteForward(idx) => {
                write!(f, "BindingExport::PromoteForward({})", ctx.display(*idx))
            }
            Self::AnnotatedForward(ann, idx) => {
                write!(
                    f,
                    "BindingExport::AnnotatedForward({}, {})",
                    ctx.display(*ann),
                    ctx.display(*idx)
                )
            }
            Self::SpecialForm(special, idx) => {
                write!(
                    f,
                    "BindingExport::SpecialForm({special}, {})",
                    ctx.display(*idx)
                )
            }
        }
    }
}

/// Does an AnnAssign defining an Annotation have a value? Used to validate
/// some qualifiers like `Final` that require an initial value.
#[derive(Debug, Clone, Copy, Visit, VisitMut, TypeEq, PartialEq, Eq)]
pub(crate) enum AnnAssignHasValue {
    Yes,
    No,
}

#[derive(Debug, Clone, Visit, VisitMut, TypeEq, PartialEq, Eq)]
pub(crate) struct AnnotationWithTarget {
    pub(crate) target: AnnotationTarget,
    pub(crate) annotation: Annotation,
}

impl AnnotationWithTarget {
    pub(crate) fn ty(&self, heap: &TypeHeap, stdlib: &Stdlib) -> Option<Type> {
        let annotation_ty = self.annotation.ty.as_ref()?;
        match self.target {
            AnnotationTarget::ArgsParam(_) => {
                if let Type::Unpack(unpacked, ..) = annotation_ty {
                    Some(Type::unpacked_tuple(
                        Vec::new(),
                        (**unpacked).clone(),
                        Vec::new(),
                    ))
                } else if matches!(annotation_ty, Type::Args(_)) {
                    Some(annotation_ty.clone())
                } else {
                    Some(Type::unbounded_tuple(annotation_ty.clone()))
                }
            }
            AnnotationTarget::KwargsParam(_) => {
                if let Type::Unpack(unpacked, ..) = annotation_ty {
                    Some((**unpacked).clone())
                } else if matches!(annotation_ty, Type::Kwargs(_) | Type::Unpack(..)) {
                    Some(annotation_ty.clone())
                } else {
                    Some(heap.mk_class_type(stdlib.dict(
                        heap.mk_class_type(stdlib.str().clone()),
                        annotation_ty.clone(),
                    )))
                }
            }
            _ => Some(annotation_ty.clone()),
        }
    }
}

impl<'e> DisplayWith<dyn TypeEnv + 'e> for AnnotationWithTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, env: &(dyn TypeEnv + 'e)) -> fmt::Result {
        write!(f, "{}: {}", self.target, self.annotation.display_with(env))
    }
}

#[derive(Debug, Clone, Visit, VisitMut, TypeEq, PartialEq, Eq)]
pub(crate) enum AnnotationTarget {
    /// A function parameter with a type annotation
    Param(Name),
    /// The first positional parameter of an instance `__init__` method.
    InitReceiver(Name),
    ArgsParam(Name),
    KwargsParam(Name),
    /// A return type annotation on a function. The name is that of the function
    Return(Name),
    /// An annotated assignment. For attribute assignments, the name is the attribute name ("attr" in "x.attr")
    /// Does the annotated assignment have an initial value?
    Assign(Name, AnnAssignHasValue),
    /// An annotated attribute assignment. The name is the attribute name ("attr" in "x.attr").
    AttrAssign(Name),
    /// A member of a class
    ClassMember(Name),
}

impl Display for AnnotationTarget {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Param(name) | Self::InitReceiver(name) => write!(f, "parameter `{name}`"),
            Self::ArgsParam(name) => write!(f, "args `{name}`"),
            Self::KwargsParam(name) => write!(f, "kwargs `{name}`"),
            Self::Return(name) => write!(f, "`{name}` return"),
            Self::Assign(name, _initialized) => write!(f, "variable `{name}`"),
            Self::AttrAssign(name) => write!(f, "attribute `{name}`"),
            Self::ClassMember(name) => write!(f, "attribute `{name}`"),
        }
    }
}

impl AnnotationTarget {
    pub(crate) fn type_form_context(&self) -> TypeFormContext<'static> {
        match self {
            Self::Param(_) => TypeFormContext::ParameterAnnotation,
            Self::InitReceiver(_) => TypeFormContext::InitReceiverAnnotation,
            Self::ArgsParam(_) => TypeFormContext::ParameterArgsAnnotation,
            Self::KwargsParam(_) => TypeFormContext::ParameterKwargsAnnotation,
            Self::Return(_) => TypeFormContext::ReturnAnnotation,
            Self::Assign(_, is_initialized) => TypeFormContext::VarAnnotation(*is_initialized),
            Self::AttrAssign(_) => TypeFormContext::ClassVarAnnotation,
            Self::ClassMember(_) => TypeFormContext::ClassVarAnnotation,
        }
    }
}

/// Values that return an annotation.
#[derive(Clone, Debug)]
pub(crate) enum BindingAnnotation {
    /// The type is annotated to be this key, will have the outer type removed.
    /// Optionally occurring within a class, in which case Self refers to this class.
    /// For a parameter/return annotation of an `@override` method, the final field
    /// identifies the method itself, so the solver can compare against the base
    /// signature (e.g. to exempt dictated annotations from `explicit-any`); `None`
    /// otherwise. This implies the class field is `Some`. Name, async-ness and
    /// parameter shape are read from the function binding, not duplicated here.
    AnnotateExpr(
        AnnotationTarget,
        Expr,
        Option<Idx<KeyClass>>,
        Option<Idx<KeyUndecoratedFunction>>,
    ),
    /// The type that a docstring declares for the unannotated parameter with this name.
    /// Docstrings are informal, so a type that does not check is dropped without an error.
    DocstringParam(Name, Expr),
    /// The type that the class docstring declares for the unannotated parameter with this name of
    /// an `__init__`: the shared type of the class docstring, whose type variables that are not
    /// in scope there become the type parameters of this `__init__`.
    ClassDocstringParam(Name, Idx<KeyAnnotation>, Idx<KeyLegacyTypeParams>),
    /// A special form declaration like `Literal: _SpecialForm`.
    SpecialForm(AnnotationTarget, SpecialForm),
}

impl DisplayWith<Bindings> for BindingAnnotation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        match self {
            Self::AnnotateExpr(target, x, class_key, override_func) => write!(
                f,
                "AnnotateExpr({target}, {}, {}, {})",
                ctx.module().display(x),
                match class_key {
                    None => "None".to_owned(),
                    Some(t) => ctx.display(*t).to_string(),
                },
                match override_func {
                    None => "None".to_owned(),
                    Some(t) => ctx.get(*t).def.name.id.to_string(),
                },
            ),
            Self::DocstringParam(name, x) => {
                write!(f, "DocstringParam({name}, {})", ctx.module().display(x))
            }
            Self::ClassDocstringParam(name, shared, _) => {
                write!(f, "ClassDocstringParam({name}, {})", ctx.display(*shared))
            }
            Self::SpecialForm(target, sf) => write!(f, "SpecialForm({target}, {sf})"),
        }
    }
}

/// Binding for a class.
#[derive(Clone, Debug)]
pub(crate) enum BindingClass {
    ClassDef(ClassBinding),
    FunctionalClassDef(ClassDefId, Identifier),
}

impl DisplayWith<Bindings> for BindingClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Bindings) -> fmt::Result {
        match self {
            Self::ClassDef(c) => write!(f, "ClassDef({})", c.def.name),
            Self::FunctionalClassDef(_, id) => write!(f, "FunctionalClassDef({id})"),
        }
    }
}

/// Binding for a class.
#[derive(Clone, Debug)]
pub(crate) struct BindingTParams {
    pub(crate) name: Identifier,
    pub(crate) scoped_type_params: Option<Box<TypeParams>>,
    /// The bases, whose `Generic` and `Protocol` bases list type parameters.
    pub(crate) bases: Idx<KeyClassBaseType>,
    pub(crate) legacy_tparams: Option<Idx<KeyLegacyTypeParams>>,
}

impl DisplayWith<Bindings> for BindingTParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _: &Bindings) -> fmt::Result {
        write!(f, "BindingTParams({})", self.name)
    }
}

/// Binding for the base class types of a class.
#[derive(Clone, Debug)]
pub(crate) struct BindingClassBaseType {
    pub(crate) class_idx: Idx<KeyClass>,
    /// The base class list, as expressions.
    pub(crate) bases: Arc<[BaseClass]>,
    pub(crate) is_new_type: bool,
}

impl DisplayWith<Bindings> for BindingClassBaseType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, bindings: &Bindings) -> fmt::Result {
        write!(
            f,
            "BindingClassBaseType({})",
            bindings.display(self.class_idx)
        )
    }
}

/// Represents everything we know about a class field definition at binding time.
#[derive(Clone, Debug)]
pub(crate) enum ClassFieldDefinition {
    /// Declared by an annotation, with no assignment.
    /// `initialized_in_recognized_method` is true if the field is assigned in a recognized
    /// instance attribute-defining method (e.g., `__init__`), meaning a Final field
    /// declared here is legally initialized even without a class-body value.
    /// `initialized_in_method` is true if any method of the class assigns the field.
    /// `initialized_on_new_instance` is true if `__new__` assigns the field on the instance
    /// it creates.
    DeclaredByAnnotation {
        annotation: Idx<KeyAnnotation>,
        initialized_in_recognized_method: bool,
        /// A definition site outside deferred nested functions. Final compatibility uses the
        /// broader constructor-scope flag above; the ordinary uninitialized check uses this one.
        defined_in_recognized_method_body: bool,
        /// Syntactic initialization coverage from constructor helpers, independent of
        /// constructor-only annotation and descriptor policy.
        initialized_by_constructor_helper: bool,
        initialized_in_method: bool,
        initialized_on_new_instance: bool,
    },
    /// Declared with no annotation or assignment (this is impossible
    /// in a normal class, but can happen with some synthesized classes).
    DeclaredWithoutAnnotation,
    /// Defined via assignment, possibly with an annotation.
    /// `alias_of` is set when the value is a simple name referring to another
    /// field in the same class (used for enum alias detection).
    AssignedInBody {
        value: Box<ExprOrBinding>,
        annotation: Option<Idx<KeyAnnotation>>,
        alias_of: Option<Name>,
    },
    /// Defined by a `def` form. Because of decorators it may not
    /// actually *be* a method, hence the name `MethodLike`.
    /// `may_be_abstract` is false if the definition alone shows that the field is not an
    /// abstract method.
    MethodLike {
        definition: Idx<Key>,
        has_return_annotation: bool,
        may_be_abstract: bool,
        annotation: Option<Idx<KeyAnnotation>>,
    },
    /// A nested class definition within the class body.
    /// The definition field stores the Idx<Key> that points to the class binding.
    NestedClass { definition: Idx<Key> },
    /// Defined in some way other than assignment or a `def` form,
    /// for example a name imported into a class body, or a sentinel assigned
    /// under a bare `Final` or `ClassVar` annotation, whose qualifiers
    /// must still apply to the field.
    DefinedWithoutAssign {
        definition: Idx<Key>,
        annotation: Option<Idx<KeyAnnotation>>,
    },
    /// Implicitly defined in a method, without any explicit reference
    /// in the class body.
    DefinedInMethod {
        values: Vec<ExprOrBinding>,
        annotation: Option<Idx<KeyAnnotation>>,
        // Refers to the first method in which the attribute was assigned.
        // We prioritize recognized constructors over normal methods; if there are multiple
        // constructors, this refers to the first constructor processed.
        method: MethodThatSetsAttr,
        // The combined receiver kind of this class field (upgraded to Class if any constructor
        // assigns to it via `cls.`). We track this separately from `method` to avoid mutating
        // the method descriptor's own metadata (e.g. keeping `__init__` as an instance method).
        receiver_kind: MethodSelfKind,
        // Whether any method assigns this attribute through an instance receiver (`self.x = ...`).
        // `__slots__` only limits instance attributes, so a field written only through `cls`
        // is not checked against it.
        has_instance_write: bool,
        /// Initialization coverage does not change the defining method's classification.
        initialized_by_constructor_helper: bool,
    },
}

impl DisplayWith<Bindings> for ClassFieldDefinition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        match self {
            Self::DeclaredByAnnotation {
                annotation,
                initialized_in_recognized_method,
                defined_in_recognized_method_body,
                initialized_by_constructor_helper,
                initialized_in_method,
                initialized_on_new_instance,
            } => {
                write!(
                    f,
                    "ClassFieldDefinition::DeclaredByAnnotation({}, initialized_in_recognized_method={}, defined_in_recognized_method_body={}, initialized_by_constructor_helper={}, initialized_in_method={}, initialized_on_new_instance={})",
                    ctx.display(*annotation),
                    initialized_in_recognized_method,
                    defined_in_recognized_method_body,
                    initialized_by_constructor_helper,
                    initialized_in_method,
                    initialized_on_new_instance,
                )
            }
            Self::DeclaredWithoutAnnotation => {
                write!(f, "ClassFieldDefinition::DeclaredWithoutAnnotation",)
            }
            Self::AssignedInBody { value, .. } => {
                write!(
                    f,
                    "ClassFieldDefinition::AssignedInBody({}, ..)",
                    value.display_with(ctx),
                )
            }
            Self::MethodLike { definition, .. } => {
                write!(
                    f,
                    "ClassFieldDefinition::MethodLike({}, ..)",
                    ctx.display(*definition)
                )
            }
            Self::NestedClass { definition } => {
                write!(
                    f,
                    "ClassFieldDefinition::NestedClass({})",
                    ctx.display(*definition)
                )
            }
            Self::DefinedWithoutAssign { definition, .. } => {
                write!(
                    f,
                    "ClassFieldDefinition::DefinedWithoutAssign({})",
                    ctx.display(*definition),
                )
            }
            Self::DefinedInMethod { values, .. } => {
                write!(f, "ClassFieldDefinition::DefinedInMethod([")?;
                for (i, v) in values.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", v.display_with(ctx))?;
                }
                write!(f, "], ..)")
            }
        }
    }
}

/// Binding for a class field, which is any attribute (including methods) of a class defined in
/// either the class body or in method (like `__init__`) that we recognize as
/// defining instance attributes.
#[derive(Clone, Debug)]
pub(crate) struct BindingClassField {
    pub(crate) class_idx: Idx<KeyClass>,
    pub(crate) name: Name,
    pub(crate) range: TextRange,
    pub(crate) definition: ClassFieldDefinition,
}

impl BindingClassField {
    /// Extract literal slot names and their editable content ranges from the checked field.
    pub(crate) fn explicit_slots(&self) -> Option<Vec<(Name, Option<TextRange>)>> {
        let ClassFieldDefinition::AssignedInBody { value, .. } = &self.definition else {
            return None;
        };
        let ExprOrBinding::Expr(expr) = value.as_ref() else {
            return None;
        };
        let name_of = |expr: &Expr| match expr {
            Expr::StringLiteral(literal) => Some((
                Name::new(literal.value.to_str()),
                literal
                    .as_single_part_string()
                    .map(|part| part.content_range()),
            )),
            _ => None,
        };
        match expr {
            Expr::Tuple(tuple) => tuple.elts.iter().map(name_of).collect(),
            Expr::List(list) => list.elts.iter().map(name_of).collect(),
            Expr::Dict(dict) => dict
                .items
                .iter()
                .map(|item| item.key.as_ref().and_then(name_of))
                .collect(),
            Expr::StringLiteral(_) => Some(vec![name_of(expr)?]),
            _ => None,
        }
    }
}

impl DisplayWith<Bindings> for BindingClassField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(
            f,
            "BindingClassField({}, {}, {})",
            ctx.display(self.class_idx),
            self.name,
            self.definition.display_with(ctx),
        )
    }
}

/// The method where an attribute was defined implicitly by assignment to `self.<attr_name>`
///
/// We track whether this method is recognized as a valid attribute-defining
/// method (e.g. a constructor); if an attribute is inferred only from assignments
/// in non-recognized methods, we will infer its type but also produce a type error.
#[derive(Clone, Debug)]
pub(crate) struct MethodThatSetsAttr {
    pub(crate) method_name: Name,
    pub(crate) recognized_attribute_defining_method: bool,
    pub(crate) instance_or_class: MethodSelfKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MethodSelfKind {
    Instance,
    Class,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum NNModuleRegistrationKind {
    Buffer,
    Parameter,
}

impl NNModuleRegistrationKind {
    const ALL: [Self; 2] = [Self::Buffer, Self::Parameter];

    pub(crate) fn from_method_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.method_name() == name)
    }

    pub(crate) fn method_name(self) -> &'static str {
        match self {
            Self::Buffer => "register_buffer",
            Self::Parameter => "register_parameter",
        }
    }

    pub(crate) fn value_parameter_name(self) -> &'static str {
        match self {
            Self::Buffer => "tensor",
            Self::Parameter => "param",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct NNModuleRegistration {
    pub(crate) kind: NNModuleRegistrationKind,
    pub(crate) value: Expr,
}

pub(crate) type NNModuleRegistrations = SmallMap<Name, Vec<NNModuleRegistration>>;

/// Bindings for fields synthesized by a class, such as a dataclass's `__init__` method. This
/// has to be its own key/binding type because of the dependencies between the various pieces of
/// information about a class: ClassDef -> ClassMetadata -> ClassField -> ClassSynthesizedFields.
#[derive(Clone, Debug)]
pub(crate) struct BindingClassSynthesizedFields {
    pub(crate) class_idx: Idx<KeyClass>,
    pub(crate) nn_module_registrations: Option<Box<NNModuleRegistrations>>,
}

impl DisplayWith<Bindings> for BindingClassSynthesizedFields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(
            f,
            "BindingClassSynthesizedFields({})",
            ctx.display(self.class_idx)
        )
    }
}

#[derive(Clone, Debug)]
pub(crate) struct BindingVariance {
    pub(crate) class_key: Idx<KeyClass>,
}

impl DisplayWith<Bindings> for BindingVariance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(f, "BindingVariance({})", ctx.display(self.class_key))
    }
}

/// Class-level diagnostics grouped behind one `EmptyAnswer` key.
///
/// Checks that produce answers used by downstream lookups should remain separate keys.
#[derive(Clone, Debug)]
pub(crate) struct BindingClassChecks {
    pub(crate) class_idx: Idx<KeyClass>,
}

impl DisplayWith<Bindings> for BindingClassChecks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(f, "BindingClassChecks({})", ctx.display(self.class_idx))
    }
}

/// Class decorators are read independently of the class's bases and fields.
#[derive(Clone, Debug)]
pub(crate) struct BindingClassDeprecation {
    pub(crate) class_metadata_idx: Idx<KeyClassMetadata>,
}

impl DisplayWith<Bindings> for BindingClassDeprecation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(
            f,
            "ClassDeprecation({})",
            ctx.display(self.class_metadata_idx)
        )
    }
}

/// Binding for the class's metadata (anything obtained directly from base classes,
/// except for the MRO which is kept separate to avoid cycles).
#[derive(Clone, Debug)]
pub(crate) struct BindingClassMetadata {
    pub(crate) class_idx: Idx<KeyClass>,
    /// The base class list, as expressions.
    pub(crate) bases: Arc<[BaseClass]>,
    /// The class keywords (these are keyword args that appear in the base class list, the
    /// Python runtime will dispatch most of them to the metaclass, but the metaclass
    /// itself can also potentially be one of these).
    pub(crate) keywords: Box<[Keyword]>,
    /// The class decorators.
    pub(crate) decorators: Box<[Idx<KeyDecorator>]>,
    /// Is this a new type? True only for synthesized classes created from a `NewType` call.
    pub(crate) is_new_type: bool,
    pub(crate) pydantic_config_dict: PydanticConfigDict,
    /// Field names targeted by `@field_validator(..., mode='before'|'plain')` decorators.
    /// These fields accept `Any` in `__init__` because the validator can transform arbitrary input.
    pub(crate) pydantic_before_validator_fields: Box<[Name]>,
    /// Django-specific field information.
    pub(crate) django_field_info: Box<DjangoFieldInfo>,
}

impl DisplayWith<Bindings> for BindingClassMetadata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(
            f,
            "BindingClassMetadata({}, ..)",
            ctx.display(self.class_idx)
        )
    }
}

/// Binding for Django relations in a module, used to synthesize reverse relationships.
#[derive(Clone, Debug)]
pub(crate) struct BindingDjangoRelations {
    pub(crate) classes: Box<[DjangoRelationClass]>,
}

#[derive(Clone, Debug)]
pub(crate) struct DjangoRelationClass {
    pub(crate) class_idx: Idx<KeyClass>,
    pub(crate) fields: Box<[Idx<KeyClassField>]>,
}

impl DisplayWith<Bindings> for BindingDjangoRelations {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Bindings) -> fmt::Result {
        write!(f, "BindingDjangoRelations(len={})", self.classes.len())
    }
}

/// Binding for the class's MRO
/// This requires base classes; these should match what `BindingClassMetadata` has.
#[derive(Clone, Debug)]
pub(crate) struct BindingClassMro {
    pub(crate) class_idx: Idx<KeyClass>,
}

impl DisplayWith<Bindings> for BindingClassMro {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(f, "BindingClassMro({}, ..)", ctx.display(self.class_idx))
    }
}

/// Binding for the class's disjoint-base representative. The solver reads
/// both metadata and MRO for `class_idx`; both must be available, so this
/// binding must be inserted everywhere `BindingClassMro` is.
#[derive(Clone, Debug)]
pub(crate) struct BindingClassDisjointBase {
    pub(crate) class_idx: Idx<KeyClass>,
}

impl DisplayWith<Bindings> for BindingClassDisjointBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(
            f,
            "BindingClassDisjointBase({})",
            ctx.display(self.class_idx)
        )
    }
}

#[derive(Clone, Debug)]
pub(crate) struct BindingAbstractClassCheck {
    pub(crate) class_idx: Idx<KeyClass>,
}

impl DisplayWith<Bindings> for BindingAbstractClassCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        write!(
            f,
            "BindingAbstractClassCheck({})",
            ctx.display(self.class_idx)
        )
    }
}

/// The type expressions of a definition whose type variables may be legacy type parameters of
/// it: the parameter and return annotations of a function, the bases of a class, or the value of
/// a legacy type alias. Solving resolves the names in them, without interpreting them as types,
/// to find the type variables (see `AnswersSolver::solve_legacy_type_params`). The expressions
/// belong to the bindings that interpret them, which this binding refers to.
#[derive(Clone, Debug)]
pub(crate) struct BindingLegacyTypeParams {
    /// The definition, which identifies its type parameters with their positions.
    pub(crate) anchor: QuantifiedAnchor,
    /// Whether the definition also has scoped type parameters, which legacy ones must not be
    /// mixed with.
    pub(crate) has_scoped_tparams: bool,
    pub(crate) signature: LegacyTypeParamsSignature,
}

#[derive(Clone, Debug)]
pub(crate) enum LegacyTypeParamsSignature {
    /// The annotations of the parameters, including types read from docstrings, and the return
    /// annotation. Only the parameters bind a `ParamSpec` that `P.args` and `P.kwargs` refer to
    /// (PEP 612).
    Function {
        parameters: Box<[Idx<KeyAnnotation>]>,
        returns: Option<Idx<KeyAnnotation>>,
    },
    /// The bases of a class, and its `extra_items` keyword.
    Class {
        bases: Idx<KeyClassBaseType>,
        metadata: Idx<KeyClassMetadata>,
    },
    /// The value of a legacy type alias.
    TypeAlias(Idx<KeyTypeAlias>),
}

impl DisplayWith<Bindings> for BindingLegacyTypeParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, _ctx: &Bindings) -> fmt::Result {
        write!(f, "BindingLegacyTypeParams({:?})", self.anchor)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum BindingYield {
    Yield {
        annot: Option<Idx<KeyAnnotation>>,
        infer_send: bool,
        expr: ExprYield,
    },
    Invalid(ExprYield),
    Unreachable(ExprYield),
}

impl BindingYield {
    fn expr(&self) -> &ExprYield {
        match self {
            Self::Yield { expr, .. } => expr,
            Self::Invalid(x) => x,
            Self::Unreachable(x) => x,
        }
    }
}

impl DisplayWith<Bindings> for BindingYield {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        let m = ctx.module();
        write!(f, "BindingYield({})", m.display(&self.expr()))
    }
}

#[derive(Clone, Debug)]
pub(crate) enum BindingYieldFrom {
    YieldFrom(Option<Idx<KeyAnnotation>>, IsAsync, ExprYieldFrom),
    Invalid(ExprYieldFrom),
    Unreachable(ExprYieldFrom),
}

impl BindingYieldFrom {
    fn expr(&self) -> &ExprYieldFrom {
        match self {
            Self::YieldFrom(_, _, x) => x,
            Self::Invalid(x) => x,
            Self::Unreachable(x) => x,
        }
    }
}

impl DisplayWith<Bindings> for BindingYieldFrom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, ctx: &Bindings) -> fmt::Result {
        let m = ctx.module();
        write!(f, "BindingYieldFrom({})", m.display(&self.expr()))
    }
}
