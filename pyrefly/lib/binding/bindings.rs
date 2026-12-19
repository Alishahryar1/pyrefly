/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::borrow::Cow;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Display;
use std::iter;
use std::mem;
use std::slice;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::OnceLock;

use dupe::Dupe;
use fxhash::FxHashMap;
use pyrefly_config::base::InferReturnTypes;
use pyrefly_config::error_kind::ErrorKind;
use pyrefly_graph::index::Idx;
use pyrefly_graph::index::Index;
use pyrefly_graph::index_map::IndexMap;
use pyrefly_python::ast::Ast;
use pyrefly_python::dunder;
use pyrefly_python::module::Module;
use pyrefly_python::module_name::ModuleName;
use pyrefly_python::nesting_context::NestingContext;
use pyrefly_python::qname::QName;
use pyrefly_python::short_identifier::ShortIdentifier;
use pyrefly_python::sys_info::SysInfo;
use pyrefly_types::class::Class;
use pyrefly_types::class::ClassDefId;
use pyrefly_types::class::ClassFields;
use pyrefly_types::declaration::DeclarationId;
use pyrefly_types::declaration::DeclarationKind;
use pyrefly_types::declaration::DeclarationRow;
use pyrefly_types::def_path::DefPath;
use pyrefly_types::function::FuncDef;
use pyrefly_types::function::FuncDefIndex;
use pyrefly_types::globals::ImplicitGlobal;
use pyrefly_types::quantified::AnchorIndex;
use pyrefly_types::quantified::QuantifiedAnchor;
use pyrefly_types::quantified::QuantifiedIdentity;
use pyrefly_types::quantified::QuantifiedKind;
use pyrefly_types::quantified::QuantifiedOrigin;
use pyrefly_types::quantified::TParamDecl;
use pyrefly_types::quantified::TParamOwner;
use pyrefly_types::special_form::SpecialForm;
use pyrefly_types::type_alias::TypeAliasDef;
use pyrefly_types::type_alias::TypeAliasIndex;
use pyrefly_types::type_info::JoinStyle;
use pyrefly_types::type_var::RestrictionKind;
use pyrefly_types::types::AnyStyle;
use pyrefly_util::display::DisplayWithCtx;
use pyrefly_util::gas::Gas;
use pyrefly_util::suggest::Candidate;
use pyrefly_util::suggest::Search;
use pyrefly_util::visit::Visit;
use ruff_python_ast::AtomicNodeIndex;
use ruff_python_ast::BoolOp;
use ruff_python_ast::Expr;
use ruff_python_ast::ExprAttribute;
use ruff_python_ast::ExprLambda;
use ruff_python_ast::ExprName;
use ruff_python_ast::Identifier;
use ruff_python_ast::ModModule;
use ruff_python_ast::Parameter;
use ruff_python_ast::Parameters;
use ruff_python_ast::Stmt;
use ruff_python_ast::StmtClassDef;
use ruff_python_ast::StmtFunctionDef;
use ruff_python_ast::TypeParam;
use ruff_python_ast::TypeParams;
use ruff_python_ast::name::Name;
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
use crate::binding::binding::BindingClass;
use crate::binding::binding::BindingDjangoRelations;
use crate::binding::binding::BindingExpect;
use crate::binding::binding::BindingExport;
use crate::binding::binding::BindingLegacyTypeParams;
use crate::binding::binding::BindingTParamDefault;
use crate::binding::binding::BindingTParamRestriction;
use crate::binding::binding::BranchInfo;
use crate::binding::binding::DjangoRelationClass;
use crate::binding::binding::ExhaustivenessKind;
use crate::binding::binding::FirstUse;
use crate::binding::binding::FlowCheckpoint;
use crate::binding::binding::FunctionParameter;
use crate::binding::binding::GateCondition;
use crate::binding::binding::ImportBinding;
use crate::binding::binding::IsAsync;
use crate::binding::binding::Key;
use crate::binding::binding::KeyAnnotation;
use crate::binding::binding::KeyClass;
use crate::binding::binding::KeyClassField;
use crate::binding::binding::KeyDecoratedFunction;
use crate::binding::binding::KeyDjangoRelations;
use crate::binding::binding::KeyExpect;
use crate::binding::binding::KeyExport;
use crate::binding::binding::KeyLegacyTypeParams;
use crate::binding::binding::KeyRead;
use crate::binding::binding::KeyTParamDefault;
use crate::binding::binding::KeyTParamRestriction;
use crate::binding::binding::KeyTypeAlias;
use crate::binding::binding::KeyUndecoratedFunction;
use crate::binding::binding::KeyYield;
use crate::binding::binding::KeyYieldFrom;
use crate::binding::binding::Keyed;
use crate::binding::binding::Label;
use crate::binding::binding::LabelId;
use crate::binding::binding::LambdaKind;
use crate::binding::binding::LambdaParamId;
use crate::binding::binding::LastPath;
use crate::binding::binding::LastStmt;
use crate::binding::binding::LegacyTypeParamsSignature;
use crate::binding::binding::NarrowUseLocation;
use crate::binding::binding::ReadEntry;
use crate::binding::binding::ReadInitialization;
use crate::binding::binding::ReadKind;
use crate::binding::binding::SuiteGate;
use crate::binding::binding::TParamRestrictionSyntax;
use crate::binding::binding::TypeAliasParams;
use crate::binding::binding::TypeAliasRefBinding;
use crate::binding::binding::TypeLevelLambdaParameter;
use crate::binding::binding::TypeParameter;
use crate::binding::binding::WrittenFacetsId;
use crate::binding::def_paths::DefPaths;
use crate::binding::expr::Evaluation;
use crate::binding::expr::StaticUsage;
use crate::binding::expr::TypeExpressionContext;
use crate::binding::expr::Usage;
use crate::binding::function::LastPathExpr;
use crate::binding::function::function_last_expressions;
use crate::binding::metadata::BindingsMetadata;
use crate::binding::narrow::NarrowOp;
use crate::binding::narrow::NarrowOps;
use crate::binding::pytest::PytestBindingInfo;
use crate::binding::pytest::is_pytest_fixture_function;
use crate::binding::raises::Op;
use crate::binding::scope::Exportable;
use crate::binding::scope::FlowIdx;
use crate::binding::scope::FlowStyle;
use crate::binding::scope::MutableCaptureError;
use crate::binding::scope::NameReadInfo;
use crate::binding::scope::ScopeTrace;
use crate::binding::scope::Scopes;
use crate::binding::scope::UnusedImport;
use crate::binding::scope::UnusedParameter;
use crate::binding::scope::UnusedVariable;
use crate::binding::scope::fallback_builtin_modules;
use crate::binding::scope::is_constant_name;
use crate::binding::shape_comments::ShapeComments;
use crate::binding::shape_type::ShapeDeclarations;
use crate::binding::shape_type::TypeParameterBound;
use crate::binding::stmt::LoopMentions;
use crate::binding::table::TableKeyed;
use crate::error::collector::ErrorCollector;
use crate::error::collector::ModuleDiagnostics;
use crate::error::style::ErrorStyle;
use crate::export::definitions::Definitions;
use crate::export::definitions::MutableCaptureKind;
use crate::export::exports::Exports;
use crate::export::exports::LookupExport;
use crate::export::special::SpecialExport;
use crate::module::ruff_syntax;
use crate::solver::solver::Solver;
use crate::state::errors::ModuleRanges;
use crate::state::loader::FindError;
use crate::state::loader::FindingOrError;
use crate::table;
use crate::table_for_each;
use crate::table_try_for_each;

/// The result of looking up a name. Similar to `NameReadInfo`, but
/// differs because the `BindingsBuilder` layer is responsible for both
/// intercepting first-usage reads and for wrapping forward-reference `Key`s
/// in `Idx<Key>` by inserting them into the bindings table.
#[derive(Debug)]
pub(crate) enum NameLookupResult {
    /// I am the bound key for this name in the current scope stack.
    /// I might be:
    /// - initialized (either part of the current flow, or an anywhere-style
    ///   lookup across a barrier)
    /// - possibly-initialized (I come from the current flow, but somewhere upstream
    ///   there is branching flow where I was only defined by some branches)
    /// - uninitialized (I am definitely not initialized in a way static analysis
    ///   understands) and this key is either the most recent stale flow key (e.g.
    ///   if I am used after a `del` or is an anywhere-style lookup)
    Found {
        idx: Idx<Key>,
        /// The most recent value binding, before any flow narrowing.
        value_idx: Option<Idx<Key>>,
        initialized: InitializationStatus,
        is_module_scope: bool,
        /// When this name resolves to a member of an enclosing class, the binding that an eager
        /// read finds instead. See `Bindings::class_scope_fallback`.
        class_scope_fallback: Option<Idx<Key>>,
    },
    /// This name is not defined in the current scope stack.
    NotFound,
}

impl NameLookupResult {
    fn found(self) -> Option<Idx<Key>> {
        match self {
            NameLookupResult::Found { idx, .. } => Some(idx),
            NameLookupResult::NotFound => None,
        }
    }
}

/// Identifies an `UnsetNode` in the module's table of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct UnsetNodeId(u32);

/// A merge that paths on which a name is unset pass through. The nodes form a graph rather than a
/// list of paths, so that paths which share their earlier merges share their nodes, and the graph
/// grows by at most one node per value at each merge.
#[derive(Debug, Clone)]
pub(crate) struct UnsetNode {
    /// The termination keys of the branches that carry the paths through this merge. A path
    /// continues past the merge only if one of these keys does not have `Never` type.
    pub(crate) keys: Box<[Idx<Key>]>,
    /// The nodes of the merges the paths passed through before this one, each created before
    /// this node. Empty for the merge at which the name became unset.
    pub(crate) previous: Box<[UnsetNodeId]>,
}

/// The table of `UnsetNode`s for a module, which only grows while binding.
#[derive(Debug, Clone, Default)]
pub(crate) struct UnsetNodes(Vec<UnsetNode>);

impl UnsetNodes {
    /// Add the node for the merge at which a name became unset.
    pub(crate) fn push_start(&mut self, keys: Vec<Idx<Key>>) -> UnsetNodeId {
        self.push(keys, Vec::new())
    }

    /// Add the node for a later merge on paths that already passed through `previous`, which must
    /// be non-empty, since an empty `previous` marks the merge at which the name became unset.
    pub(crate) fn push_merge(
        &mut self,
        keys: Vec<Idx<Key>>,
        previous: Vec<UnsetNodeId>,
    ) -> UnsetNodeId {
        assert!(
            !previous.is_empty(),
            "a later merge must follow earlier nodes"
        );
        self.push(keys, previous)
    }

    fn push(&mut self, keys: Vec<Idx<Key>>, previous: Vec<UnsetNodeId>) -> UnsetNodeId {
        let id = UnsetNodeId(self.0.len() as u32);
        self.0.push(UnsetNode {
            keys: keys.into_boxed_slice(),
            previous: previous.into_boxed_slice(),
        });
        id
    }

    pub(crate) fn get(&self, id: UnsetNodeId) -> &UnsetNode {
        &self.0[id.0 as usize]
    }

    /// Whether some path on which a name is unset continues past every merge it passes through,
    /// through a branch whose termination key is not `Never`. `latest` holds the latest merges
    /// on those paths.
    pub(crate) fn some_path_continues(
        &self,
        latest: &[UnsetNodeId],
        is_never: impl Fn(Idx<Key>) -> bool,
    ) -> bool {
        let mut reachable = SmallSet::new();
        let mut stack = latest.to_vec();
        while let Some(id) = stack.pop() {
            if reachable.insert(id) {
                stack.extend(self.get(id).previous.iter().copied());
            }
        }
        // A path continues past a node if one of the node's keys is not `Never` and the path
        // continued past one of the earlier nodes, unless the name became unset at this node.
        // Earlier nodes have smaller ids, so visiting in id order decides them first.
        let mut ids = reachable.into_iter().collect::<Vec<_>>();
        ids.sort_unstable();
        let mut continuing = SmallSet::new();
        for id in ids {
            let node = self.get(id);
            if (node.previous.is_empty()
                || node
                    .previous
                    .iter()
                    .any(|previous| continuing.contains(previous)))
                && node.keys.iter().any(|key| !is_never(*key))
            {
                continuing.insert(id);
            }
        }
        latest.iter().any(|id| continuing.contains(id))
    }
}

/// Whether a name or attribute is initialized on every path that reaches a point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InitializationStatus {
    /// Every path initializes it.
    Initialized,
    /// Some path reaches this point without initializing it.
    PossiblyUninitialized,
    /// No path initializes it.
    Uninitialized,
    /// Initialization depends on whether termination keys have `Never` type. The nodes are the
    /// latest merges on the paths on which it is unset. If none of those paths reaches this
    /// point, it is initialized. This is decided at solve time.
    Deferred(Vec<UnsetNodeId>),
}

impl InitializationStatus {
    /// Combine the flows that reach a merge, each with the termination key of its last
    /// statement. Flows that miss the assignment start new paths at this merge, and paths that
    /// already miss it continue through the flows that carry them, so every such flow must
    /// end in a `Never` call for the value to be initialized. A flow that reaches the merge
    /// without the value makes the result `PossiblyUninitialized`, even if no flow initializes it.
    pub(crate) fn merge<'a>(
        unset_nodes: &mut UnsetNodes,
        flows: impl IntoIterator<Item = (Option<&'a Self>, Option<Idx<Key>>)>,
    ) -> Self {
        let mut missing_keys = Vec::new();
        // The keys of the flows that carry each set of earlier nodes, or `None` once one of
        // those flows has no key.
        let mut carried: SmallMap<Vec<UnsetNodeId>, Option<Vec<Idx<Key>>>> = SmallMap::new();
        for (initialized, termination_key) in flows {
            match initialized {
                Some(Self::Initialized) => {}
                Some(Self::Deferred(previous)) => {
                    let keys = carried
                        .entry(previous.clone())
                        .or_insert_with(|| Some(Vec::new()));
                    *keys = keys
                        .take()
                        .zip(termination_key)
                        .map(|(mut carried_keys, key)| {
                            carried_keys.push(key);
                            carried_keys
                        });
                }
                None | Some(Self::PossiblyUninitialized | Self::Uninitialized) => {
                    match termination_key {
                        Some(key) => missing_keys.push(key),
                        None => return Self::PossiblyUninitialized,
                    }
                }
            }
        }
        let mut latest = Vec::new();
        if !missing_keys.is_empty() {
            latest.push(unset_nodes.push_start(missing_keys));
        }
        for (previous, keys) in carried {
            match keys {
                Some(keys) => latest.push(unset_nodes.push_merge(keys, previous)),
                // A flow without a key reaches the merge, so its paths continue unconditionally.
                None => latest.extend(previous),
            }
        }
        if latest.is_empty() {
            Self::Initialized
        } else {
            latest.sort_unstable();
            latest.dedup();
            Self::Deferred(latest)
        }
    }

    pub(crate) fn is_initialized(
        &self,
        some_path_continues: impl Fn(&[UnsetNodeId]) -> bool,
    ) -> bool {
        match self {
            Self::Initialized => true,
            Self::PossiblyUninitialized | Self::Uninitialized => false,
            Self::Deferred(nodes) => !some_path_continues(nodes),
        }
    }

    /// The error for reading a name in this state, unless the check is deferred to solve time.
    pub(crate) fn as_error_message(&self, name: &Name) -> Option<String> {
        match self {
            Self::Initialized | Self::Deferred(_) => None,
            Self::PossiblyUninitialized => Some(format!("`{name}` may be uninitialized")),
            Self::Uninitialized => Some(format!("`{name}` is uninitialized")),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum InitializedInClass {
    Yes,
    /// Any of these flows can establish initialization.
    /// Class-body definitions are checked separately and never merge with methods, except for
    /// bare annotations, which the methods that assign them initialize.
    /// An empty list means no flow guarantees initialization.
    IfAny(Vec<InitializationStatus>),
}

impl InitializedInClass {
    /// Combine with another method's initialization using OR.
    pub(crate) fn or(&mut self, other: InitializationStatus) {
        match (&mut *self, other) {
            (Self::Yes, _) => {}
            (_, InitializationStatus::Initialized) => *self = Self::Yes,
            (Self::IfAny(groups), deferred @ InitializationStatus::Deferred(_)) => {
                groups.push(deferred)
            }
            (
                Self::IfAny(_),
                InitializationStatus::PossiblyUninitialized | InitializationStatus::Uninitialized,
            ) => {}
        }
    }
}

impl From<InitializationStatus> for InitializedInClass {
    fn from(initialized: InitializationStatus) -> Self {
        match initialized {
            InitializationStatus::Initialized => Self::Yes,
            InitializationStatus::PossiblyUninitialized | InitializationStatus::Uninitialized => {
                Self::IfAny(Vec::new())
            }
            deferred @ InitializationStatus::Deferred(_) => Self::IfAny(vec![deferred]),
        }
    }
}

pub(crate) type BindingEntry<K> = (Index<K>, IndexMap<K, <K as Keyed>::Value>);

/// The reads of a module's names, by the identifier read. A read's type is the answer of the key
/// its entry points at, so the solver has nothing to solve for a read: reads are data of the
/// bindings, not a binding table.
#[derive(Debug, Clone, Default)]
pub(crate) struct ReadTable {
    keys: Index<KeyRead>,
    entries: IndexMap<KeyRead, ReadEntry>,
}

impl ReadTable {
    fn insert(&mut self, read: ShortIdentifier, entry: ReadEntry) {
        let idx = self.keys.insert(KeyRead(read));
        if let Some(existing) = self.entries.insert(idx, entry) {
            panic!("read {read:?} is already recorded as {existing:?}");
        }
    }

    fn insert_overwrite(&mut self, read: ShortIdentifier, entry: ReadEntry) {
        let idx = self.keys.insert(KeyRead(read));
        self.entries.insert(idx, entry);
    }

    fn get(&self, read: ShortIdentifier) -> Option<&ReadEntry> {
        let idx = self.keys.key_to_idx_hashed(Hashed::new(&KeyRead(read)))?;
        Some(self.entries.get_exists(idx))
    }

    fn iter(&self) -> impl Iterator<Item = (ShortIdentifier, &ReadEntry)> {
        self.entries
            .iter()
            .map(|(idx, entry)| (self.keys.idx_to_key(idx).0, entry))
    }
}

table! {
    #[derive(Debug, Clone, Default)]
    pub(crate) struct BindingTable(pub BindingEntry)
}

/// A literal slot occurrence and the class whose field binding declares it.
#[derive(Debug)]
pub(crate) struct SlotEntry {
    pub(crate) name: Identifier,
    pub(crate) class_idx: Idx<KeyClass>,
}

/// The body of a class or function, from its first statement to its last. The decorators,
/// bases, signature and type parameters of the definition lie outside it.
#[derive(Debug)]
pub(crate) struct BodyScope {
    pub(crate) range: TextRange,
    /// The class whose body this is, or `None` for a function body.
    pub(crate) class: Option<Idx<KeyClass>>,
    /// The legacy type parameters of the definition, if it may have any.
    pub(crate) legacy_tparams: Option<Idx<KeyLegacyTypeParams>>,
    /// The index of the innermost body that contains this one.
    parent: Option<u32>,
}

/// The signature of a definition that may have legacy type parameters: the parameters, return
/// annotation and docstring of a function, the bases of a class, or the value of a type alias. A
/// type variable read there is a type parameter of the definition if the definition declares it,
/// before any enclosing body is consulted.
#[derive(Debug)]
pub(crate) struct SignatureScope {
    pub(crate) range: TextRange,
    pub(crate) legacy_tparams: Idx<KeyLegacyTypeParams>,
    /// Whether this is the parameter list of a function, which sees only the type parameters that
    /// the parameters declare (PEP 612).
    pub(crate) parameters: bool,
}

#[derive(Debug)]
pub(crate) struct Bindings {
    module_info: Module,
    parse_errors: ModuleDiagnostics,
    binding_errors: ModuleDiagnostics,
    sys_info: SysInfo,
    table: BindingTable,
    reads: ReadTable,
    metadata: Arc<BindingsMetadata>,
    /// Multi-line ranges and ignore-all directives, computed with the AST, before it is
    /// evicted from memory. Used for error suppression. Present exactly when the module's
    /// diagnostics are computed.
    module_ranges: Option<Arc<ModuleRanges>>,
    /// Ranges of `Annotated` metadata, sorted and non-overlapping.
    annotated_metadata_ranges: Vec<TextRange>,
    /// Ranges of the types that were read from docstrings, sorted and non-overlapping.
    docstring_type_ranges: Vec<TextRange>,
    /// Ranges of inactive code, sorted and non-overlapping.
    inactive_ranges: Vec<TextRange>,
    /// Each entry records an `__all__` name and its range without string delimiters.
    dunder_all_entries: Vec<Identifier>,
    dunder_slots_entries: Vec<SlotEntry>,
    scope_trace: Option<ScopeTrace>,
    /// Names `del`eted at module scope; retained outside the LSP `scope_trace`.
    module_deletes: SmallSet<Name>,
    /// The merges that paths on which a name is unset pass through, read by deferred
    /// initialization checks.
    unset_nodes: UnsetNodes,
    /// The module's labels, by `LabelId`.
    labels: Box<[Label]>,
    /// The module's lists of writes that phis join as reassignments, by `WrittenFacetsId`.
    written_facets: Box<[Box<[Idx<Key>]>]>,
    /// See `Bindings::first_use_join`.
    first_use_joins: SmallMap<Idx<Key>, Idx<Key>>,
    /// Names that a function or class body declares `global`, and so may rebind or delete.
    global_declarations: SmallSet<Name>,
    /// See `Bindings::environment_definitions`.
    environment_definitions: SmallMap<Idx<Key>, TextRange>,
    /// See `Bindings::environment_names`.
    environment_names: SmallSet<Name>,
    unused_imports: Vec<UnusedImport>,
    unused_variables: Vec<UnusedVariable>,
    pytest_info: Option<PytestBindingInfo>,
    /// Literal setter names and their receiver ranges, retained only for IDE operations.
    setattr_name_literals: Vec<(Identifier, TextRange)>,
    /// See `Bindings::linked_definitions`.
    linked_definitions: SmallMap<TextRange, TextRange>,
    promote_ranges: SmallSet<TextRange>,
    /// See `Bindings::is_forward_ref`.
    forward_ref_ranges: SmallSet<TextRange>,
    /// Immutable module-wide wrapping uncertainty, read as a solver dependency by `inspect.unwrap`.
    functools_wrapper_mutation: Idx<Key>,
    /// Yield and yield-from indices for each lambda that contains yields,
    /// keyed by the lambda's TextRange. Populated at binding time so the
    /// solver can look up yield info without re-walking the AST.
    lambda_yield_keys: Vec<(TextRange, Box<[Idx<KeyYield>]>, Box<[Idx<KeyYieldFrom>]>)>,
    /// For each binding that owns lambdas, the parameters of those lambdas.
    owned_lambda_params: SmallMap<Idx<Key>, Vec<LambdaParamId>>,
    /// Context-dependent parameter reads reached through forwards and narrowing joins.
    lambda_parameter_derived: OnceLock<FxHashMap<Idx<Key>, LambdaParamId>>,
    /// The bodies of every class and of every function that may have legacy type parameters, in
    /// source order (enclosing bodies before nested ones).
    body_scopes: Vec<BodyScope>,
    /// The signatures of the definitions that use possible legacy type variables, sorted by
    /// start. Signatures never nest, so they are disjoint. Each type that an `__init__` reads
    /// from the docstring of its class is an entry of its own.
    signature_scopes: Vec<SignatureScope>,
    /// Call expressions in the base class lists of `class` statements, paired with the classes
    /// they belong to. Call bases never nest, so at most one entry contains a given range.
    call_base_classes: Vec<(TextRange, ClassDefId)>,
    /// Class-body definitions and their owning fields. Other scopes have no entries.
    class_field_definitions: SmallMap<Idx<Key>, KeyClassField>,
    /// See `Bindings::is_parameter_definition`.
    parameter_definitions: SmallSet<Idx<Key>>,
    /// See `Bindings::is_attribute_declaration`.
    attribute_declarations: SmallSet<TextRange>,
    pub(crate) shape_declarations: ShapeDeclarations,
    /// Annotation-only declarations (`x: Final[int]`) that are subsequently
    /// initialized by an assignment that cannot be syntactically merged with
    /// the annotation (tuple unpacking, walrus operator, `with … as`).
    /// The solver uses this to suppress the "must be initialized" error for
    /// these declarations, since the following assignment counts as the
    /// initializer.
    subsequently_initialized: SmallSet<Idx<KeyAnnotation>>,
    /// See `Bindings::class_scope_fallback`.
    class_scope_fallbacks: SmallMap<TextRange, Idx<Key>>,
}

impl Display for Bindings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn go<K: Keyed>(
            items: &BindingEntry<K>,
            me: &Bindings,
            f: &mut fmt::Formatter<'_>,
        ) -> fmt::Result {
            for (idx, k) in items.0.items() {
                writeln!(
                    f,
                    "{} = {}",
                    me.module().display(k),
                    items.1.get_exists(idx).display_with(me)
                )?;
            }
            Ok(())
        }
        table_try_for_each!(self.table, |items| go(items, self, f));
        Ok(())
    }
}

/// A function body's capture of a name that its enclosing scope defines more than once, or
/// reassigns after the function: the key the body's flow starts from, bound once the module is
/// bound. For now it is the name's static binding `static_idx`.
struct DeferredCapture {
    capture: Idx<Key>,
    static_idx: Idx<Key>,
}

/// Information needed to record a read in the read table after AST traversal.
///
/// During traversal, we record the lookup result without creating the binding.
/// After traversal (when all phi nodes are populated), we process these to
/// create the actual bindings and correctly detect first-use opportunities.
#[derive(Debug)]
struct DeferredBoundName {
    /// The result of the name lookup (may be a phi that forwards elsewhere)
    lookup_result_idx: Idx<Key>,
    /// The most recent value binding, before any flow narrowing.
    value_idx: Option<Idx<Key>>,
    /// Information about the usage context where the lookup occurred
    usage: Usage,
    promote: bool,
    /// Whether the read's name is set there, for a read that checks it.
    initialization: ReadInitialization,
}

pub(crate) struct BindingsBuilder<'a> {
    /// The names the loops being bound mention (see `LoopMentions`).
    pub(crate) loop_mentions: LoopMentions,
    pub(crate) module_info: Module,
    /// Ranges of `Annotated` metadata, inside which bindings only report name resolution errors.
    pub(crate) annotated_metadata_ranges: Vec<TextRange>,
    /// Ranges of the types that were read from docstrings.
    pub(crate) docstring_type_ranges: Vec<TextRange>,
    /// Ranges of code that follows an exit taken only because of a test of the environment, e.g.
    /// the code after `if sys.version_info < (3, 13): return`. See `Bindings::in_inactive_code`.
    inactive_ranges: Vec<TextRange>,
    pub(crate) lookup: &'a dyn LookupExport,
    pub(crate) sys_info: SysInfo,
    pub(crate) metadata: BindingsMetadata,
    pub(crate) def_paths: DefPaths,
    /// Each method and the class whose body defines it. The method's `FuncDef::cls` is filled in
    /// once the class's row is complete, after the module is bound.
    function_classes: Vec<(FuncDefIndex, ClassDefId)>,
    errors: ErrorCollector,
    solver: &'a Solver,
    pub(crate) has_docstring: bool,
    pub(crate) scopes: Scopes,
    /// Active only in candidate class bodies, including their parameter-default scopes.
    pub(crate) track_classmethod_uses: bool,
    /// Whether the type expressions being bound are evaluated where they appear (see
    /// `BindingsBuilder::with_evaluated_types`).
    pub(crate) evaluated_types: bool,
    table: BindingTable,
    reads: ReadTable,
    pub(crate) check_unannotated_defs: bool,
    /// When true, unannotated function bodies are still analyzed (creating
    /// bindings for the solver) even when `check_unannotated_defs` is false,
    /// so that IDE features like hover and goto-def work inside them.
    /// In CLI batch-check mode this is false to avoid wasted work.
    pub(crate) analyze_unannotated_for_ide: bool,
    pub(crate) infer_return_types: InferReturnTypes,
    pub(crate) treat_all_caps_as_final: bool,
    pub(crate) infer_param_types_from_docstring: bool,
    unused_imports: Vec<UnusedImport>,
    unused_variables: Vec<UnusedVariable>,
    django_relation_classes: Vec<DjangoRelationClass>,
    pytest_info: Option<crate::binding::pytest::PytestBindingInfo>,
    /// Names that a function or class body declares `global`.
    global_declarations: SmallSet<Name>,
    /// See `Bindings::environment_definitions`.
    environment_definitions: SmallMap<Idx<Key>, TextRange>,
    /// See `Bindings::environment_names`.
    environment_names: SmallSet<Name>,
    /// Reads keyed by source occurrence and finalized in insertion order.
    deferred_bound_names: SmallMap<ShortIdentifier, DeferredBoundName>,
    /// Direct field loads that need only a single earlier store on a loop's back edge.
    pub(super) loop_field_reads: SmallMap<ShortIdentifier, (Idx<Key>, Idx<Key>)>,
    /// The captures of function bodies that see the values their function can see, bound once the
    /// module is (see `BindingsBuilder::bind_deferred_captures`).
    deferred_captures: Vec<DeferredCapture>,
    /// For each boolean operation being bound, innermost last, the names that reads in it checked
    /// for initialization, with the range of the scope of each read.
    pub(crate) checked_reads: Vec<Vec<(TextRange, Name)>>,
    /// The range of the boolean operation whose value was bound last, its operator, and the names
    /// that its path through every operand initializes and the merge after it does not.
    pub(crate) bool_op_initializations: Option<(TextRange, BoolOp, Vec<Name>)>,
    /// For each name assignment whose value assigns names with walruses after reading them, those
    /// names, which a condition stored in the name can no longer narrow by their attributes (see
    /// `NarrowOps::without_stale_tests`).
    pub(crate) condition_writes: SmallMap<Idx<Key>, SmallSet<Name>>,
    /// The targets of the walruses bound so far, in the order they were bound, from which an
    /// assignment takes those its value bound.
    pub(crate) walrus_targets: Vec<Name>,
    /// The `Key::PromotedRead` each promoted key's reads share, by the key it promotes.
    promoted_reads: SmallMap<Idx<Key>, Idx<Key>>,
    /// For each join of the states where a `try` body may raise, which the statement's `except`
    /// clauses or its `finally` body start from, the key of the name's value at the start of the
    /// statement.
    raise_join_starts: SmallMap<Idx<Key>, Idx<Key>>,
    /// See `Bindings::first_use_join`.
    first_use_joins: SmallMap<Idx<Key>, Idx<Key>>,
    /// Yield and yield-from indices for lambdas that contain yields.
    lambda_yield_keys: Vec<(TextRange, Box<[Idx<KeyYield>]>, Box<[Idx<KeyYieldFrom>]>)>,
    /// Lambda parameters, grouped by their lambdas' owners.
    owned_lambda_params: SmallMap<Idx<Key>, Vec<LambdaParamId>>,
    next_lambda_param_id: u32,
    /// See `Bindings::setattr_name_literals`; batch checking does not retain these references.
    pub(crate) setattr_name_literals: Option<Vec<(Identifier, TextRange)>>,
    /// See `Bindings::linked_definitions`; batch checking does not retain these links.
    linked_definitions: Option<SmallMap<TextRange, TextRange>>,
    /// For each `@overload` in a chain, keyed by its name, the first declaration of each
    /// parameter name in the chain up to it. Filled only with `linked_definitions`.
    overload_chain_parameters: SmallMap<TextRange, SmallMap<Name, TextRange>>,
    /// For each class, the first declaration of each parameter name of the `__new__` and
    /// `__init__` in its body, except the receiver. Filled only with `linked_definitions`.
    constructor_parameters: SmallMap<Idx<KeyClass>, SmallMap<Name, TextRange>>,
    /// See `BindingsInner::body_scopes`.
    pub(crate) body_scopes: Vec<BodyScope>,
    /// See `BindingsInner::signature_scopes`. Populated in binding order, sorted when finished.
    pub(crate) signature_scopes: Vec<SignatureScope>,
    /// Call bases of `class` statements, paired with their classes' definition indices.
    pub(crate) call_base_classes: Vec<(TextRange, ClassDefId)>,
    class_field_definitions: SmallMap<Idx<Key>, KeyClassField>,
    parameter_definitions: SmallSet<Idx<Key>>,
    pub(crate) attribute_declarations: SmallSet<TextRange>,
    pub(crate) shape_declarations: ShapeDeclarations,
    pub(crate) shape_comments: ShapeComments,
    /// The annotation whose `Shaped` string or comment payload is being bound.
    pub(crate) shape_string_annotation: Option<TextRange>,
    /// See `Bindings::subsequently_initialized`.
    subsequently_initialized: SmallSet<Idx<KeyAnnotation>>,
    /// See `Bindings::class_scope_fallback`.
    pub(crate) class_scope_fallbacks: SmallMap<TextRange, Idx<Key>>,
    /// Defaults extracted from an adjacent `__new__.__defaults__` assignment,
    /// set by `stmts()` and consumed by namedtuple synthesis in `stmt()`.
    pub(crate) adjacent_namedtuple_defaults: Option<Vec<Expr>>,
    pub(crate) promote_ranges: SmallSet<TextRange>,
    pub(crate) forward_ref_ranges: SmallSet<TextRange>,
    /// Lexical may-mutation summary: branches, loops, and nested bodies cannot clear it.
    pub(crate) has_functools_wrapper_mutation: bool,
    pub(crate) type_checking_depth: usize,
    /// The range of the innermost clause being bound that is at or after the first test of the
    /// environment in its `if`. See `Bindings::environment_definitions`.
    pub(crate) environment_suite: Option<TextRange>,
    /// True while binding the outermost known-unreachable suite. The call that sets this flag
    /// owns resetting it after nested `stmts()` calls, suppressing duplicate diagnostics.
    pub(crate) in_unreachable_suite: bool,
    /// Set while binding a statement that control passes only conditionally, and consumed by
    /// `stmts()` on the next statement, which is the first the condition can strand.
    pub(crate) pending_gate: Option<GateCondition>,
}

/// Sort `ranges` and merge the overlapping ones, so that containment can be checked by binary search.
fn merge_ranges(mut ranges: Vec<TextRange>) -> Vec<TextRange> {
    ranges.sort_by_key(|r| r.start());
    let mut merged: Vec<TextRange> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start() <= last.end() => *last = last.cover(range),
            _ => merged.push(range),
        }
    }
    merged
}

/// Whether `range` lies inside one of `ranges`, which must come from `merge_ranges`.
fn ranges_contain(ranges: &[TextRange], range: TextRange) -> bool {
    let idx = ranges.partition_point(|r| r.start() <= range.start());
    idx > 0 && ranges[idx - 1].contains_range(range)
}

impl Bindings {
    #[expect(dead_code)] // Useful API
    fn len(&self) -> usize {
        let mut res = 0;
        table_for_each!(&self.table, |x: &BindingEntry<_>| res += x.1.len());
        res
    }

    pub(crate) fn display<K: Keyed>(&self, idx: Idx<K>) -> impl Display + '_
    where
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.module().display(self.idx_to_key(idx))
    }

    pub(crate) fn module(&self) -> &Module {
        &self.module_info
    }

    /// The summary covers the whole module, including calls before a mutator and unrelated functions.
    /// Without object alias tracking, captured wrapped targets cannot be trusted in such a module.
    /// Stored factory applications, arbitrary attribute writes, and cross-module effects are not tracked.
    pub(crate) fn functools_wrapper_mutation(&self) -> Idx<Key> {
        self.functools_wrapper_mutation
    }

    pub(crate) fn parse_errors(&self) -> &ModuleDiagnostics {
        &self.parse_errors
    }

    pub(crate) fn binding_errors(&self) -> &ModuleDiagnostics {
        &self.binding_errors
    }

    pub(crate) fn sys_info(&self) -> &SysInfo {
        &self.sys_info
    }

    pub(crate) fn metadata(&self) -> &Arc<BindingsMetadata> {
        &self.metadata
    }

    pub(crate) fn module_ranges(&self) -> Option<&Arc<ModuleRanges>> {
        self.module_ranges.as_ref()
    }

    /// Whether `range` lies inside `Annotated` metadata. Pyrefly does not type-check metadata, so
    /// bindings created inside it only report name resolution errors. Specialized interpretations
    /// of metadata, like jaxtyping shapes or pydantic's `Field(...)`, report while solving the
    /// annotation.
    pub(crate) fn in_annotated_metadata(&self, range: TextRange) -> bool {
        ranges_contain(&self.annotated_metadata_ranges, range)
    }

    /// Whether `range` lies inside code that the configuration rules out by a test of the
    /// environment, but that is still bound because it follows the test rather than being nested
    /// in it. Like the suites such a test rules out directly, which are not bound at all, the code
    /// is live under another configuration, so it only reports name resolution errors.
    pub(crate) fn in_inactive_code(&self, range: TextRange) -> bool {
        ranges_contain(&self.inactive_ranges, range)
    }

    /// Whether `range` lies inside a type that was read from a docstring. Such a type is not part
    /// of the AST, so IDE features that find references by scanning the AST do not see it.
    pub(crate) fn in_docstring_type(&self, range: TextRange) -> bool {
        ranges_contain(&self.docstring_type_ranges, range)
    }

    /// Look up pre-computed class fields by `ClassDefId`. Returns `None` if the module has no class
    /// with that id (e.g., a stale id after an incremental rebuild).
    pub(crate) fn get_class_fields(&self, idx: ClassDefId) -> Option<&ClassFields> {
        Some(&self.metadata.get_class_checked(idx)?.fields)
    }

    /// The class field owned by a class-body definition, excluding captures from other scopes.
    pub(crate) fn class_field_for_definition(&self, idx: Idx<Key>) -> Option<&KeyClassField> {
        self.class_field_definitions.get(&idx)
    }

    /// Whether a definition binds a parameter name: the parameter itself, a later assignment to
    /// it in the parameter's own function scope, or, with IDE data, an assignment to it through
    /// `nonlocal`.
    pub(crate) fn is_parameter_definition(&self, idx: Idx<Key>) -> bool {
        self.parameter_definitions.contains(&idx)
    }

    /// Whether `range` is the attribute name in the assignment that declares a class field in a
    /// method, like the first `self.x = ...` in `__init__`.
    pub(crate) fn is_attribute_declaration(&self, range: TextRange) -> bool {
        self.attribute_declarations.contains(&range)
    }

    /// Per-module class id for a class definition statement (`ClassDefId`),
    /// used for `KeyClassField` / `ClassFields` lookups.
    pub(crate) fn class_def_index(&self, class_def: &StmtClassDef) -> Option<ClassDefId> {
        let key = KeyClass(ShortIdentifier::new(&class_def.name));
        let idx = self.key_to_idx_hashed_opt(Hashed::new(&key))?;
        match self.get(idx) {
            BindingClass::ClassDef(c) => Some(c.def_index),
            BindingClass::FunctionalClassDef(d, ..) => Some(*d),
        }
    }

    /// The range of the name in the `def` statement that a `FuncDefIndex` of this module refers
    /// to. Indices hash a function's path within its module, so an index from another module can
    /// name an unrelated function here; callers look up a function's index in its own module.
    /// Returns `None` if no function in this module has the index, such as a stale index after an
    /// incremental rebuild.
    pub(crate) fn function_def_range(&self, def_index: FuncDefIndex) -> Option<TextRange> {
        Some(
            self.metadata()
                .get_function_checked(def_index)?
                .qname
                .range(),
        )
    }

    pub(crate) fn unused_imports(&self) -> &[UnusedImport] {
        &self.unused_imports
    }

    pub(crate) fn unused_variables(&self) -> &[UnusedVariable] {
        &self.unused_variables
    }

    pub(crate) fn setattr_name_literals(&self) -> &[(Identifier, TextRange)] {
        &self.setattr_name_literals
    }

    /// Occurrences of a name that stand for a definition of the name, each mapped to the range of
    /// that definition. The IDE treats them as one symbol, but the type checker does not. These
    /// are the parameters of each signature in an `@overload` chain, linked to the first
    /// declaration of that parameter in the chain; the parameters of the `__new__` and `__init__`
    /// in one class body, because a call to the class passes its arguments to both; and the name
    /// in a `global` or `nonlocal` statement and each assignment to it, linked to the captured
    /// definition. Retained only for IDE operations.
    pub(crate) fn linked_definitions(&self) -> &SmallMap<TextRange, TextRange> {
        &self.linked_definitions
    }

    pub(crate) fn pytest_info(&self) -> Option<&PytestBindingInfo> {
        self.pytest_info.as_ref()
    }
    /// Returns the yield and yield-from indices for a lambda at the given range,
    /// or empty slices if the lambda has no yields.
    pub(crate) fn lambda_yield_keys(
        &self,
        range: TextRange,
    ) -> (&[Idx<KeyYield>], &[Idx<KeyYieldFrom>]) {
        self.lambda_yield_keys
            .iter()
            .find(|(r, _, _)| *r == range)
            .map_or((&[], &[]), |(_, yields, yield_froms)| (yields, yield_froms))
    }

    /// The parameters of the lambdas that `owner` owns.
    pub(crate) fn owned_lambda_params(&self, owner: Idx<Key>) -> &[LambdaParamId] {
        self.owned_lambda_params
            .get(&owner)
            .map_or(&[], |params| params.as_slice())
    }

    /// The ordinary lambda parameter reached by a binding's forward/narrowing source chain.
    pub(crate) fn lambda_parameter_origin(&self, idx: Idx<Key>) -> Option<LambdaParamId> {
        // Every ordinary LambdaParameter is registered with its enclosing expression's owner.
        if self.owned_lambda_params.is_empty() {
            return None;
        }
        self.lambda_parameter_derived
            .get_or_init(|| {
                let mut derived = FxHashMap::default();
                let mut path = Vec::new();
                for (idx, _) in self.table.types.1.iter() {
                    let mut source = idx;
                    let parameter = loop {
                        if let Some(parameter) = derived.get(&source) {
                            break *parameter;
                        }
                        // A source chain has one outgoing edge. Marking it before following
                        // that edge makes a cycle terminate without an arbitrary depth cutoff.
                        derived.insert(source, None);
                        path.push(source);
                        match self.table.types.1.get(source) {
                            Some(Binding::LambdaParameter(id, _)) => break Some(*id),
                            Some(
                                Binding::Narrow(parent, ..)
                                | Binding::Phi(JoinStyle::NarrowOf(parent), ..),
                            ) => source = *parent,
                            Some(Binding::PromoteForward(_)) => break None,
                            Some(binding) if let Some(parent) = binding.forward_target() => {
                                source = parent
                            }
                            _ => break None,
                        }
                    };
                    for source in path.drain(..) {
                        derived.insert(source, parameter);
                    }
                }
                derived
                    .into_iter()
                    .filter_map(|(idx, parameter)| parameter.map(|parameter| (idx, parameter)))
                    .collect()
            })
            .get(&idx)
            .copied()
    }

    /// Returns the innermost class whose body range contains `range`, or
    /// `None` if `range` is not inside any class body. Used by the solver
    /// to anchor `typing.Self` references to the enclosing class.
    pub(crate) fn enclosing_class(&self, range: TextRange) -> Option<Idx<KeyClass>> {
        self.body_scopes(range).find_map(|scope| scope.class)
    }

    /// The class and function bodies that contain `range`, innermost first.
    pub(crate) fn body_scopes(&self, range: TextRange) -> impl Iterator<Item = &BodyScope> {
        let range = self.shape_declarations.annotation_range(range);
        // Bodies are recorded in source order and nest, so the last one that starts at or before
        // `range` is the innermost body around it, or a body nested in one of those.
        let scopes = &self.body_scopes;
        let last = scopes
            .partition_point(|scope| scope.range.start() <= range.start())
            .checked_sub(1);
        iter::successors(last, |i| scopes[*i].parent.map(|p| p as usize))
            .map(|i| &scopes[i])
            .filter(move |scope| scope.range.contains_range(range))
    }

    /// The legacy type parameters of the definition whose signature contains `range`, and
    /// whether `range` is in the parameter list of a function.
    pub(crate) fn signature_legacy_tparams(
        &self,
        range: TextRange,
    ) -> Option<(Idx<KeyLegacyTypeParams>, bool)> {
        let range = self.shape_declarations.annotation_range(range);
        let scopes = &self.signature_scopes;
        let scope = scopes[..scopes.partition_point(|scope| scope.range.start() <= range.start())]
            .last()?;
        scope
            .range
            .contains_range(range)
            .then_some((scope.legacy_tparams, scope.parameters))
    }

    /// The binding that the binding at `idx` forwards to, following forwards and narrows of
    /// nothing, with its index.
    pub(crate) fn original_binding(&self, mut idx: Idx<Key>) -> Option<(Idx<Key>, &Binding)> {
        let mut gas = Gas::new(100);
        loop {
            let binding = self.get(idx);
            let next = match binding {
                Binding::Phi(JoinStyle::NarrowOf(next), ..) => *next,
                binding => match binding.forward_target() {
                    Some(next) => next,
                    None => return Some((idx, binding)),
                },
            };
            if gas.stop() {
                return None;
            }
            idx = next;
        }
    }

    /// Whether this module contains any ordinary call-expression bases.
    pub(crate) fn has_call_bases(&self) -> bool {
        !self.call_base_classes.is_empty()
    }

    /// Returns the class whose base class list holds the call expression containing `range`.
    pub(crate) fn call_base_class(&self, range: TextRange) -> Option<ClassDefId> {
        self.call_base_classes
            .iter()
            .find(|(r, _)| r.contains_range(range))
            .map(|(_, idx)| *idx)
    }

    /// Returns `true` if the given annotation-only declaration was subsequently
    /// initialized by a non-annotated assignment (tuple unpacking, walrus, `with … as`).
    pub(crate) fn subsequently_initialized(&self, ann: Idx<KeyAnnotation>) -> bool {
        self.subsequently_initialized.contains(&ann)
    }

    /// For a name read at `range` that resolves to a member of an enclosing class, returns the
    /// binding that an eager read finds instead. A postponed annotation runs after the class body,
    /// so it sees class members that shadow names in enclosing scopes. When such a member is not a
    /// type, the solver reports it and uses this binding, which is usually the intended type.
    pub(crate) fn class_scope_fallback(&self, range: TextRange) -> Option<Idx<Key>> {
        self.class_scope_fallbacks.get(&range).copied()
    }

    /// Names `del`eted at module scope.
    pub(crate) fn module_deletes(&self) -> &SmallSet<Name> {
        &self.module_deletes
    }

    pub(crate) fn unset_nodes(&self) -> &UnsetNodes {
        &self.unset_nodes
    }

    pub(crate) fn label(&self, label: LabelId) -> &Label {
        &self.labels[label.index()]
    }

    /// The writes that the branches of a phi made since its base: each an assignment to or a
    /// `del` of an attribute or item of the phi's name, or a `ClearFacets` of some of them.
    pub(crate) fn written_facets(&self, id: WrittenFacetsId) -> &[Idx<Key>] {
        &self.written_facets[id.index()]
    }

    /// The definition of an empty container that reads of the join `join` may be the first use
    /// of: the join of the states where a `try` body may raise, which the statement's `except`
    /// clauses or its `finally` body start from, holds the definition, the name's value at the
    /// start of the statement.
    pub(crate) fn first_use_join(&self, join: Idx<Key>) -> Option<Idx<Key>> {
        self.first_use_joins.get(&join).copied()
    }

    /// Names that a function or class body declares `global`, and so may rebind or delete.
    pub(crate) fn global_declarations(&self) -> &SmallSet<Name> {
        &self.global_declarations
    }

    /// Definitions in the suites of an `if` from its first test of the environment onward, each
    /// with the range of the innermost such clause, which for an `if` clause is the whole
    /// statement. Another configuration would replace the definitions with another definition or
    /// none, except for a read inside the same clause, which exists exactly when they do.
    pub(crate) fn environment_definitions(&self) -> &SmallMap<Idx<Key>, TextRange> {
        &self.environment_definitions
    }

    /// Names that a suite defines when the configuration rules it out by a test of the
    /// environment. Another configuration may see that definition instead of the bound one.
    pub(crate) fn environment_names(&self) -> &SmallSet<Name> {
        &self.environment_names
    }

    pub(crate) fn available_definitions(&self, position: TextSize) -> SmallSet<Idx<Key>> {
        if let Some(trace) = &self.scope_trace {
            trace.available_definitions(&self.table, position)
        } else {
            SmallSet::new()
        }
    }

    /// Whether a name in `Store` context rebinds a name that an earlier definition in the same
    /// scope binds. Without a scope trace, no definition counts as a redefinition.
    pub(crate) fn is_redefinition(&self, name: &Name, range: TextRange) -> bool {
        self.scope_trace.as_ref().is_some_and(|trace| {
            trace
                .first_definition_range(name, range.start())
                .is_some_and(|first| first != range)
        })
    }

    /// Whether the definition of `name` at `range` rebinds an implicit module global, like
    /// `__package__ = ...` at the top level of a module. The implicit global, which has no source
    /// range, is then the first definition of the name in the scope.
    pub(crate) fn rebinds_implicit_global(&self, name: &str, range: TextRange) -> bool {
        ImplicitGlobal::implicit_globals(false)
            .find(|global| global.name().as_str() == name)
            .is_some_and(|global| {
                self.scope_trace.as_ref().is_some_and(|trace| {
                    trace.first_definition_range(global.name(), range.start())
                        == Some(TextRange::default())
                })
            })
    }

    pub(crate) fn dunder_slots_entries(&self) -> &[SlotEntry] {
        &self.dunder_slots_entries
    }

    pub(crate) fn dunder_slots_entry_at(&self, position: TextSize) -> Option<&SlotEntry> {
        self.dunder_slots_entries
            .iter()
            .find(|entry| entry.name.range.contains_inclusive(position))
    }

    pub(crate) fn dunder_all_entries(&self) -> &[Identifier] {
        &self.dunder_all_entries
    }

    /// Return the final local binding for an export, preserving local import aliases.
    pub(crate) fn dunder_all_binding(&self, name: &Name) -> Option<&Key> {
        let export = self.key_to_idx_hashed_opt(Hashed::new(&KeyExport(name.clone())))?;
        Some(self.idx_to_key(self.get(export).key_idx()))
    }

    /// Within the LSP, check if a key exists.
    /// It may not exist within `if False:` or `if sys.version == 0:` style code.
    pub(crate) fn is_valid_key(&self, k: &Key) -> bool {
        self.table.get::<Key>().0.key_to_idx(k).is_some()
    }

    /// The entry of the read of a name at `read`, if the binder recorded one (it may not have
    /// within `if False:` or `if sys.version == 0:` style code). Every lookup of a read goes
    /// through here or `read_target`.
    pub(crate) fn read(&self, read: ShortIdentifier) -> Option<&ReadEntry> {
        self.reads.get(read)
    }

    /// The key whose answer is the type of the read of a name at `read`.
    pub(crate) fn read_target(&self, read: ShortIdentifier) -> Option<Idx<Key>> {
        self.read(read).map(|entry| entry.target)
    }

    /// The key whose answer is the type of the name at `name`: its read's target, or for a name
    /// that is not read there, its definition.
    pub(crate) fn name_idx(&self, name: ShortIdentifier) -> Option<Idx<Key>> {
        self.read_target(name)
            .or_else(|| self.key_to_idx_hashed_opt(Hashed::new(&Key::Definition(name))))
    }

    /// Every read of a name the binder recorded, with its entry.
    pub(crate) fn reads(&self) -> impl Iterator<Item = (ShortIdentifier, &ReadEntry)> + '_ {
        self.reads.iter()
    }

    pub(crate) fn should_promote_at_range(&self, range: TextRange) -> bool {
        self.promote_ranges.contains(&range)
    }

    /// Whether the string literal at `range` was parsed and bound as a forward reference, such
    /// as `"list[Foo]"` in `x: "list[Foo]"`. Only strings in a type position are.
    pub(crate) fn is_forward_ref(&self, range: TextRange) -> bool {
        self.forward_ref_ranges.contains(&range)
    }

    pub(crate) fn key_to_idx<K: Keyed>(&self, k: &K) -> Idx<K>
    where
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.key_to_idx_hashed(Hashed::new(k))
    }

    pub(crate) fn key_to_idx_hashed_opt<K: Keyed>(&self, k: Hashed<&K>) -> Option<Idx<K>>
    where
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.table.get::<K>().0.key_to_idx_hashed(k)
    }

    pub(crate) fn key_to_idx_hashed<K: Keyed>(&self, k: Hashed<&K>) -> Idx<K>
    where
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.key_to_idx_hashed_opt(k).unwrap_or_else(|| {
            panic!(
                "Internal error: key not found, module `{}`, path `{}`, key {k:?}",
                self.module_info.name(),
                self.module_info.path(),
            )
        })
    }

    pub(crate) fn get<K: Keyed>(&self, idx: Idx<K>) -> &K::Value
    where
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.table.get::<K>().1.get(idx).unwrap_or_else(|| {
            let key = self.idx_to_key(idx);
            panic!(
                "Internal error: key lacking binding, module={}, path={}, key={}, key-debug={key:?}",
                self.module().name(),
                self.module().path(),
                self.module().display(key),
            )
        })
    }

    pub(crate) fn idx_to_key<K: Keyed>(&self, idx: Idx<K>) -> &K
    where
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.table.get::<K>().0.idx_to_key(idx)
    }

    pub(crate) fn keys<K: Keyed>(&self) -> impl ExactSizeIterator<Item = Idx<K>> + '_
    where
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.table.get::<K>().0.items().map(|(k, _)| k)
    }

    pub(crate) fn get_lambda_param_id(&self, name: &Identifier) -> LambdaParamId {
        let b = self.get(self.key_to_idx(&Key::Definition(ShortIdentifier::new(name))));
        match b {
            Binding::LambdaParameter(id, _) | Binding::StaticLambdaParameter(id) => *id,
            Binding::TypeLevelLambdaParameter(parameter) => parameter.id,
            _ => panic!(
                "Internal error: unexpected binding for lambda parameter `{}` @  {:?}: {}, module={}, path={}",
                name.id,
                name.range,
                b.display_with(self),
                self.module().name(),
                self.module().path(),
            ),
        }
    }

    /// The ids of the parameters of `lambda`, including `*args` and `**kwargs`.
    pub(crate) fn lambda_param_ids(
        &self,
        lambda: &ExprLambda,
    ) -> impl Iterator<Item = LambdaParamId> {
        lambda
            .parameters
            .iter()
            .flat_map(|parameters| {
                parameters
                    .iter_non_variadic_params()
                    .map(|param| param.name())
                    .chain(
                        parameters
                            .vararg
                            .iter()
                            .chain(parameters.kwarg.iter())
                            .map(|param| &param.name),
                    )
            })
            .map(|name| self.get_lambda_param_id(name))
    }

    /// Whether `name` is bound as an experimental `MapIntTuples` mapper parameter.
    pub(crate) fn type_level_lambda_parameter(
        &self,
        name: &Identifier,
    ) -> Option<&TypeLevelLambdaParameter> {
        match self.get(self.key_to_idx(&Key::Definition(ShortIdentifier::new(name)))) {
            Binding::TypeLevelLambdaParameter(parameter) => Some(parameter),
            _ => None,
        }
    }

    pub(crate) fn get_function_param(&self, name: &Identifier) -> &FunctionParameter {
        let b = self.get(self.key_to_idx(&Key::Definition(ShortIdentifier::new(name))));
        if let Binding::FunctionParameter(p) = b {
            p.as_ref()
        } else {
            panic!(
                "Internal error: unexpected binding for parameter `{}` @  {:?}: {}, module={}, path={}",
                name.id,
                name.range,
                b.display_with(self),
                self.module().name(),
                self.module().path(),
            )
        }
    }

    pub(crate) fn function_has_return_annotation(&self, name: &Identifier) -> bool {
        let name = ShortIdentifier::new(name);
        let b = self.get(self.key_to_idx(&Key::ReturnType(name)));
        if let Binding::ReturnType(r) = b {
            r.kind.has_return_annotation()
        } else if matches!(b, Binding::Any(_)) {
            // This happens when we have an un-annotated return & the inference behavior is "skip and infer Any"
            false
        } else {
            panic!(
                "Internal error: unexpected binding for return type `{}` @  {:?}: {}, module={}, path={}",
                self.module().display(&name),
                name.range(),
                b.display_with(self),
                self.module().name(),
                self.module().path(),
            )
        }
    }

    pub(crate) fn new(
        x: ModModule,
        module_info: Module,
        parse_errors: ModuleDiagnostics,
        module_ranges: Option<Arc<ModuleRanges>>,
        exports: &Exports,
        solver: &Solver,
        lookup: &dyn LookupExport,
        sys_info: SysInfo,
        error_style: ErrorStyle,
        enable_trace: bool,
        check_unannotated_defs: bool,
        analyze_unannotated_for_ide: bool,
        infer_return_types: InferReturnTypes,
        treat_all_caps_as_final: bool,
        infer_param_types_from_docstring: bool,
        use_shape_comments_and_stubs: bool,
    ) -> Self {
        let dunder_all_entries = exports
            .dunder_all_names()
            .filter_map(|(_, name, content_range)| {
                Some(Identifier::new(name.clone(), content_range?))
            })
            .collect();
        let pytest_info = PytestBindingInfo::from_module(&x);
        let errors = ErrorCollector::new(module_info.dupe(), error_style);
        let shape_comments = if use_shape_comments_and_stubs {
            ShapeComments::new(&x, &module_info, &errors)
        } else {
            ShapeComments::default()
        };
        let mut builder = BindingsBuilder {
            loop_mentions: LoopMentions::new(sys_info),
            module_info: module_info.dupe(),
            annotated_metadata_ranges: Vec::new(),
            docstring_type_ranges: Vec::new(),
            inactive_ranges: Vec::new(),
            lookup,
            sys_info,
            errors,
            solver,
            metadata: BindingsMetadata::new(&module_info),
            def_paths: DefPaths::default(),
            function_classes: Vec::new(),
            has_docstring: Ast::has_docstring(&x),
            scopes: Scopes::module(x.range, enable_trace, module_info.path().is_interface()),
            track_classmethod_uses: false,
            evaluated_types: false,
            table: Default::default(),
            reads: Default::default(),
            check_unannotated_defs,
            analyze_unannotated_for_ide,
            infer_return_types,
            treat_all_caps_as_final,
            infer_param_types_from_docstring,
            unused_imports: Vec::new(),
            unused_variables: Vec::new(),
            django_relation_classes: Vec::new(),
            pytest_info,
            global_declarations: SmallSet::new(),
            environment_definitions: SmallMap::new(),
            environment_names: SmallSet::new(),
            deferred_bound_names: SmallMap::new(),
            loop_field_reads: SmallMap::new(),
            deferred_captures: Vec::new(),
            checked_reads: Vec::new(),
            bool_op_initializations: None,
            condition_writes: SmallMap::new(),
            walrus_targets: Vec::new(),
            promoted_reads: SmallMap::new(),
            raise_join_starts: SmallMap::new(),
            first_use_joins: SmallMap::new(),
            lambda_yield_keys: Vec::new(),
            owned_lambda_params: SmallMap::new(),
            next_lambda_param_id: 0,
            setattr_name_literals: enable_trace.then(Vec::new),
            linked_definitions: enable_trace.then(SmallMap::new),
            overload_chain_parameters: SmallMap::new(),
            constructor_parameters: SmallMap::new(),
            body_scopes: Vec::new(),
            signature_scopes: Vec::new(),
            call_base_classes: Vec::new(),
            class_field_definitions: SmallMap::new(),
            parameter_definitions: SmallSet::new(),
            attribute_declarations: SmallSet::new(),
            shape_declarations: ShapeDeclarations::default(),
            shape_comments,
            shape_string_annotation: None,
            subsequently_initialized: SmallSet::new(),
            class_scope_fallbacks: SmallMap::new(),
            adjacent_namedtuple_defaults: None,
            promote_ranges: SmallSet::new(),
            forward_ref_ranges: SmallSet::new(),
            has_functools_wrapper_mutation: false,
            type_checking_depth: 0,
            environment_suite: None,
            in_unreachable_suite: false,
            pending_gate: None,
        };
        builder.init_static_scope(&x.body, true);
        if module_info.key().overlay().is_some() {
            builder.bind_overlay_imports(exports);
        }
        // The `KeyExport` entries of a partial file's names from the module beneath it are inserted
        // after the exportables loop, which only covers names in scope.
        let upstream_exports = builder.bind_upstream_exports(exports);
        if module_info.name() != ModuleName::builtins() {
            builder.check_builtin_module(ModuleName::builtins(), false);
            if module_info.name() != ModuleName::extra_builtins() {
                builder.check_builtin_module(ModuleName::extra_builtins(), true);
            }
        }
        builder.inject_shadowed_implicit_builtins();
        builder.inject_nested_globals();
        builder.inject_globals();
        builder.stmts(x.body, &NestingContext::toplevel());
        assert_eq!(builder.scopes.loop_depth(), 0);

        builder.bind_deferred_captures();
        builder.process_deferred_bound_names();
        builder.report_circular_annotations();

        // Validate that all entries in __all__ are defined in the module.
        // Synthesize bindings only for nonempty names, so importers resolve to
        // Any(Error) without duplicate diagnostics. Insert their KeyExport entries
        // after the exportables loop to avoid conflicts with wildcard imports.
        let mut invalid_all_exports: Vec<(Name, Idx<Key>)> = Vec::new();
        for (range, name) in exports.invalid_dunder_all_entries(lookup) {
            builder.error(
                range,
                ErrorKind::BadDunderAll,
                format!("Name `{name}` is listed in `__all__` but is not defined in the module"),
            );
            if name.is_empty() {
                continue;
            }
            let key = builder.insert_binding(
                Key::Import(Box::new((name.clone(), range))),
                Binding::Any(AnyStyle::Error),
            );
            invalid_all_exports.push((name, key));
        }

        // Warn if __all__ could not be statically analyzed
        if let Some(range) = exports.unresolvable_dunder_all_range() {
            builder.error(
                range,
                ErrorKind::UnresolvableDunderAll,
                "`__all__` could not be statically analyzed; falling back to module-level definitions for star imports".to_owned(),
            );
        }

        if let Some(exported_names) = exports.explicit_dunder_all_names() {
            builder.record_used_imports_from_dunder_all_names(exported_names.iter());
        }

        let unused_imports = builder.scopes.collect_module_unused_imports();
        builder.record_unused_imports(unused_imports);
        let labels = builder.scopes.take_labels().into_boxed_slice();
        let written_facets = builder.scopes.take_written_facets().into_boxed_slice();
        let (scope_trace, unset_nodes) = builder.scopes.finish();

        let exported = exports.exports(lookup);
        let is_typing_extensions = module_info.name() == ModuleName::typing_extensions();
        let mut exported_names = SmallSet::new();
        for (name, exportable) in scope_trace.exportables().into_iter_hashed() {
            let binding = match exportable {
                Exportable::Initialized(key, Some(ann)) => {
                    BindingExport::AnnotatedForward(ann, key)
                }
                Exportable::Initialized(key, None) => {
                    BindingExport::forward_maybe_promote(key, name.key())
                }
                Exportable::Uninitialized(key) => BindingExport::forward_maybe_promote(
                    builder.table.types.0.insert(key),
                    name.key(),
                ),
            };
            // The runtime `typing_extensions` defines most special forms differently depending
            // on the Python version, e.g. `Self = typing.Self` on 3.11+ and a function decorated
            // with `@_SpecialForm` before, so its definitions do not produce a valid type form.
            // A special form is identified by its qualified name instead, regardless of which
            // `typing_extensions` defines it.
            let binding = if is_typing_extensions
                && let Ok(special) = SpecialForm::from_str(name.key().as_str())
            {
                BindingExport::SpecialForm(special, binding.key_idx())
            } else {
                binding
            };
            if exported.contains_key_hashed(name.as_ref()) {
                let key = name.into_key().clone();
                exported_names.insert(key.clone());
                builder.table.insert(KeyExport(key), binding);
            }
        }
        // Insert KeyExport entries for the names that a partial shape-stub file gets from the module
        // beneath it, and for invalid __all__ names, that weren't already handled by the
        // exportables loop (e.g., a name from builtins can appear in both exportables and
        // invalid_dunder_all_entries).
        for (name, key) in upstream_exports.into_iter().chain(invalid_all_exports) {
            if exported_names.insert(name.clone()) {
                builder.table.insert(
                    KeyExport(name.clone()),
                    BindingExport::forward_maybe_promote(key, &name),
                );
            }
        }
        let module_deletes = scope_trace.module_deletes().clone();
        let functools_wrapper_mutation = builder.table.insert(
            Key::FunctoolsWrapperMutation(x.range),
            Binding::FunctoolsWrapperMutation(builder.has_functools_wrapper_mutation),
        );
        builder.table.insert(
            KeyDjangoRelations,
            BindingDjangoRelations {
                classes: builder.django_relation_classes.into_boxed_slice(),
            },
        );
        let module_key = module_info.key();
        for (function, class) in builder.function_classes {
            let known = builder.metadata.get_class(class).def.known();
            builder.metadata.get_function_mut(function).cls =
                Some(Class::new(module_key, class, known));
        }
        builder.metadata.finish();
        let mut bindings = Self {
            module_info,
            parse_errors,
            binding_errors: builder.errors.finish(),
            sys_info: builder.sys_info,
            table: builder.table,
            reads: builder.reads,
            metadata: Arc::new(builder.metadata),
            module_ranges,
            annotated_metadata_ranges: merge_ranges(builder.annotated_metadata_ranges),
            docstring_type_ranges: merge_ranges(builder.docstring_type_ranges),
            inactive_ranges: merge_ranges(builder.inactive_ranges),
            dunder_all_entries,
            dunder_slots_entries: Vec::new(),
            scope_trace: if enable_trace {
                Some(scope_trace)
            } else {
                None
            },
            module_deletes,
            unset_nodes,
            labels,
            written_facets,
            first_use_joins: builder.first_use_joins,
            global_declarations: builder.global_declarations,
            environment_definitions: builder.environment_definitions,
            environment_names: builder.environment_names,
            unused_imports: builder.unused_imports,
            unused_variables: builder.unused_variables,
            pytest_info: builder.pytest_info,
            setattr_name_literals: builder.setattr_name_literals.unwrap_or_default(),
            linked_definitions: builder.linked_definitions.unwrap_or_default(),
            lambda_yield_keys: builder.lambda_yield_keys,
            owned_lambda_params: builder.owned_lambda_params,
            lambda_parameter_derived: OnceLock::new(),
            body_scopes: builder.body_scopes,
            signature_scopes: {
                let mut signature_scopes = builder.signature_scopes;
                signature_scopes.sort_by_key(|scope| scope.range.start());
                signature_scopes
            },
            call_base_classes: builder.call_base_classes,
            class_field_definitions: builder.class_field_definitions,
            parameter_definitions: builder.parameter_definitions,
            attribute_declarations: builder.attribute_declarations,
            shape_declarations: builder.shape_declarations.finish(),
            subsequently_initialized: builder.subsequently_initialized,
            class_scope_fallbacks: builder.class_scope_fallbacks,
            promote_ranges: builder.promote_ranges,
            forward_ref_ranges: builder.forward_ref_ranges,
            functools_wrapper_mutation,
        };
        bindings.dunder_slots_entries = bindings
            .keys::<KeyClassField>()
            .flat_map(|idx| {
                let field = bindings.get(idx);
                if field.name != *dunder::SLOTS {
                    return Vec::new();
                }
                field
                    .explicit_slots()
                    .into_iter()
                    .flatten()
                    .filter_map(|(name, range)| {
                        Some(SlotEntry {
                            name: Identifier::new(name, range?),
                            class_idx: field.class_idx,
                        })
                    })
                    .collect()
            })
            .collect();
        bindings
    }
}

impl BindingTable {
    pub(crate) fn insert<K: Keyed>(&mut self, key: K, value: K::Value) -> Idx<K>
    where
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        let entry = self.get_mut::<K>();
        let idx = entry.0.insert(key);
        self.insert_idx(idx, value)
    }

    fn insert_idx<K: Keyed>(&mut self, idx: Idx<K>, value: K::Value) -> Idx<K>
    where
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        let entry = self.get_mut::<K>();
        let existing = entry.1.insert(idx, value);
        if let Some(existing) = existing {
            panic!(
                "Key {:?} already exists with value {:?}, cannot insert new value {:?}",
                entry.0.idx_to_key(idx),
                existing,
                entry.1.get_exists(idx)
            );
        }
        idx
    }

    fn insert_overwrite(&mut self, key: Key, value: Binding) -> Idx<Key> {
        let idx = self.types.0.insert(key);
        self.types.1.insert(idx, value);
        idx
    }

    /// The binding of the Anywhere of `name` at `range`, which takes the phi of all values bound
    /// at different points, inserting it with no values if necessary.
    fn anywhere_binding(&mut self, name: Name, range: TextRange) -> &mut Binding {
        let phi_idx = self.types.0.insert(Key::Anywhere(Box::new((name, range))));
        self.types.1.insert_if_missing(phi_idx, || {
            Binding::Phi(JoinStyle::SimpleMerge, Box::new([]), None)
        })
    }

    /// Record the binding of a value to a variable in an Anywhere binding (see
    /// `anywhere_binding`).
    fn record_bind_in_anywhere(&mut self, name: Name, range: TextRange, idx: Idx<Key>) {
        let new_branch = BranchInfo {
            value_key: idx,
            reach: None,
        };
        match self.anywhere_binding(name, range) {
            Binding::Phi(_, branches, _) => {
                let mut v = std::mem::take(branches).into_vec();
                v.push(new_branch);
                *branches = v.into_boxed_slice();
            }
            _ => unreachable!(),
        }
    }

    fn link_predecessor_function(
        &mut self,
        pred_function_idx: Idx<KeyDecoratedFunction>,
        function_idx: Idx<KeyDecoratedFunction>,
    ) {
        let pred_binding = self
            .decorated_functions
            .1
            .get_mut(pred_function_idx)
            .unwrap();
        pred_binding.successor = Some(function_idx);
    }
}

/// An abstraction representing the `Idx<Key>` for a binding that we
/// are currently constructing, which can be used as a factory to create
/// usage values for `ensure_expr`.
///
/// Note that while it wraps a `Usage`, that usage is always `Usage::CurrentIdx`,
/// never some other variant.
///
/// The first_use_of tracking has been removed since deferred read processing
/// now handles all first-use detection after AST traversal.
#[derive(Debug)]
pub(crate) struct CurrentIdx(Usage);

impl CurrentIdx {
    pub(crate) fn new(idx: Idx<Key>) -> Self {
        // Create a CurrentIdx usage without first_use_of tracking.
        // Deferred read processing will build the first-use graph.
        Self(Usage::CurrentIdx(idx))
    }

    pub(crate) fn usage(&mut self) -> &mut Usage {
        &mut self.0
    }

    pub(crate) fn idx(&self) -> Idx<Key> {
        match self.0 {
            Usage::CurrentIdx(idx) => idx,
            _ => unreachable!(),
        }
    }

    pub(crate) fn into_idx(self) -> Idx<Key> {
        self.idx()
    }
}

fn extract_new_defaults(stmt: &Stmt, name: &str) -> Option<Vec<Expr>> {
    if let Stmt::Assign(assign) = stmt
        && let [Expr::Attribute(outer)] = assign.targets.as_slice()
        && outer.attr.id == dunder::DEFAULTS
        && let Expr::Attribute(inner) = outer.value.as_ref()
        && inner.attr.id == dunder::NEW
        && let Expr::Name(target_name) = inner.value.as_ref()
        && target_name.id == name
    {
        match assign.value.as_ref() {
            Expr::Tuple(tuple) => Some(tuple.elts.clone()),
            Expr::NoneLiteral(_) => Some(vec![]),
            _ => None,
        }
    } else {
        None
    }
}

/// A `yield` or `yield from` used as a whole statement, with or without a value.
///
/// A dead region that begins with these is how a generator that never yields is written:
/// the `yield` is unreachable on purpose and load-bearing, because Python decides
/// generator-ness syntactically rather than by reachability. Reporting therefore starts at
/// the first dead statement that is not one, so the idiom is never itself blamed, and a
/// region made up entirely of them is not reported at all.
fn is_empty_generator_yield(x: &Stmt) -> bool {
    matches!(x, Stmt::Expr(x) if matches!(&*x.value, Expr::Yield(_) | Expr::YieldFrom(_)))
}

/// A statement that diverges by its own syntax: a `raise`, or an `assert` whose test is
/// statically false.
///
/// The typing spec's `assert_never` idiom puts a diverging statement after one the author believes
/// control never passes, so that the checker proves the belief and the runtime enforces it. These
/// are the same idiom in its plain form, and a gated region never begins with one. An expression
/// of type `Never` is the third form, which only the solver can recognize; see
/// `SuiteGate::expr_at_start`.
fn is_divergence_marker(x: &Stmt, sys_info: SysInfo) -> bool {
    match x {
        Stmt::Raise(_) => true,
        Stmt::Assert(x) => sys_info.evaluate_bool(&x.test) == Some(false),
        _ => false,
    }
}

impl<'a> BindingsBuilder<'a> {
    /// Whether to infer empty container types and unsolved type variables based on first use.
    pub(crate) fn infer_with_first_use(&self) -> bool {
        self.solver.config.infer_with_first_use
    }

    /// Given a `key: K = impl Keyed`, get an `Idx<K>` for it. The intended use case
    /// is when creating a complex binding where the process of creating the binding
    /// requires being able to identify what we are binding.
    pub(crate) fn idx_for_promise<K>(&mut self, key: K) -> Idx<K>
    where
        K: Keyed,
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.table.get_mut::<K>().0.insert(key)
    }

    /// The `Idx` of `key`, if a promise for it has already been made, otherwise `None`.
    /// Lets a caller distinguish a key that some existing binding may already refer to
    /// from one that nothing can possibly refer to yet.
    pub(crate) fn promised_idx<K>(&self, key: &K) -> Option<Idx<K>>
    where
        K: Keyed,
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.table.get::<K>().0.key_to_idx(key)
    }

    pub(crate) fn idx_to_key<K>(&self, idx: Idx<K>) -> &K
    where
        K: Keyed,
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.table.get::<K>().0.idx_to_key(idx)
    }

    pub(crate) fn idx_to_binding<K>(&self, idx: Idx<K>) -> Option<&K::Value>
    where
        K: Keyed,
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.table.get::<K>().1.get(idx)
    }

    pub(crate) fn binding_is_class_def(&self, idx: Idx<Key>) -> bool {
        matches!(self.idx_to_binding(idx), Some(Binding::ClassDef(..)))
    }

    pub(crate) fn idx_to_binding_mut<K>(&mut self, idx: Idx<K>) -> Option<&mut K::Value>
    where
        K: Keyed,
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.table.get_mut::<K>().1.get_mut(idx)
    }

    /// Declare a `Key` as a usage, which can be used for name lookups. Like `idx_for_promise`,
    /// this is a promise to later provide a `Binding` corresponding this key.
    pub(crate) fn declare_current_idx(&mut self, key: Key) -> CurrentIdx {
        CurrentIdx::new(self.idx_for_promise(key))
    }

    /// Insert a binding into the bindings table immediately, given a `key`
    pub(crate) fn insert_binding<K: Keyed>(&mut self, key: K, value: K::Value) -> Idx<K>
    where
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.table.insert(key, value)
    }

    /// Like `insert_binding` but will overwrite any existing binding.
    /// Should only be used in exceptional cases.
    pub(crate) fn insert_binding_overwrite(&mut self, key: Key, value: Binding) -> Idx<Key> {
        self.table.insert_overwrite(key, value)
    }

    /// Insert a binding into the bindings table, given the `idx` of a key that we obtained previously.
    pub(crate) fn insert_binding_idx<K: Keyed>(&mut self, idx: Idx<K>, value: K::Value) -> Idx<K>
    where
        BindingTable: TableKeyed<K, Value = BindingEntry<K>>,
    {
        self.table.insert_idx(idx, value)
    }

    pub(crate) fn record_unused_parameters(&self, unused: Vec<UnusedParameter>) {
        for parameter in unused {
            self.error(
                parameter.range,
                ErrorKind::UnusedParameter,
                format!("Parameter `{}` is unused", parameter.name),
            );
        }
    }

    fn record_unused_imports(&mut self, unused: Vec<UnusedImport>) {
        for import in &unused {
            self.error(
                import.range,
                ErrorKind::UnusedImport,
                format!("Import `{}` may be unused", import.name),
            );
        }
        self.unused_imports.extend(unused);
    }

    pub(crate) fn record_unused_variables(&mut self, unused: Vec<UnusedVariable>) {
        for variable in &unused {
            if !Ast::is_intentionally_unused(variable.name.as_str()) {
                self.error(
                    variable.range,
                    ErrorKind::UnusedVariable,
                    format!("Variable `{}` is unused", variable.name),
                );
            }
        }
        self.unused_variables.extend(unused);
    }

    /// Record the yield and yield-from binding indices for a lambda expression.
    pub(crate) fn record_lambda_yield_keys(
        &mut self,
        range: TextRange,
        yield_keys: Box<[Idx<KeyYield>]>,
        yield_from_keys: Box<[Idx<KeyYieldFrom>]>,
    ) {
        self.lambda_yield_keys
            .push((range, yield_keys, yield_from_keys));
    }

    fn record_used_imports_from_dunder_all_names<T>(&mut self, dunder_all_names: T)
    where
        T: Iterator<Item = &'a Name>,
    {
        for name in dunder_all_names {
            if self.scopes.has_import_name(name) {
                self.scopes.mark_import_used(name);
            }
        }
    }

    fn insert_implicit_import_binding(&mut self, idx: Idx<Key>, module: ModuleName, name: &Name) {
        if self.idx_to_binding(idx).is_none() {
            self.insert_binding_idx(idx, Binding::synthetic_import(module, name.clone()));
        }
    }

    pub(crate) fn suggest_similar_name(&self, missing: &Name) -> Option<Name> {
        // Hold the wildcard sets so their names can be borrowed for the search;
        // only the chosen suggestion is cloned, not every builtin candidate.
        let wildcards: Vec<_> = fallback_builtin_modules(self.module_info.name())
            .filter_map(|module| self.lookup.get_wildcard(module))
            .collect();
        // Builtins are the outermost scope there is, so they are searched in the
        // same pass and lose every tie to a name that is actually in scope.
        // Sharing one pass also lets a close match found anywhere tighten the
        // bound for everything after it.
        let builtins = wildcards
            .iter()
            .flat_map(|wildcard| wildcard.iter())
            .map(|candidate| Candidate::measured(candidate, usize::MAX));
        let mut search = Search::new(missing);
        self.scopes
            .fold_suggestion_candidates(&mut search, builtins);
        search.finish()
    }

    /// Materialize a lazily-discovered implicit builtin as an entry in the module's static
    /// scope, returning the idx of its (import) binding.
    ///
    /// We deliberately do NOT cache the builtin in any flow. The module static entry is enough
    /// to resolve later reads (via `NameReadInfo::Anywhere`), and keeping builtins out of the
    /// flow avoids them being lifted into a fork base and merged into a degenerate Phi (which
    /// would silently break later uses, e.g. an `isinstance` call that stops narrowing).
    fn materialize_implicit_import(&mut self, name: &Name, module: ModuleName) -> Idx<Key> {
        let key = self
            .scopes
            .add_implicit_import_to_module_static(Hashed::new(name), module);
        let idx = self.idx_for_promise(key);
        self.insert_implicit_import_binding(idx, module, name);
        idx
    }

    /// Look up a name for reading, returning the `NameReadInfo` including the `ImplicitImport`
    /// fallback. Thin wrapper over `Scopes::look_up_name_for_read` that supplies the builtin
    /// context (the `lookup` and current module) so call sites don't repeat it.
    pub(crate) fn look_up_name_for_read(&self, name: Hashed<&Name>, usage: &Usage) -> NameReadInfo {
        self.scopes
            .look_up_name_for_read(name, usage, self.lookup, self.module_info.name())
    }

    /// In the module beneath a partial shape-stub file, make reads of each name that the file also
    /// defines see the file's definition, which this module refers to by the name they share.
    fn bind_overlay_imports(&mut self, exports: &Exports) {
        let module = self.module_info.name();
        for name in self.lookup.defined_names(module).into_iter().flatten() {
            let Some(range) = exports.definition_range(&name) else {
                continue;
            };
            let idx = self.insert_binding(
                Key::OverlayImport(Box::new((name.clone(), range))),
                Binding::synthetic_import(module, name.clone()),
            );
            self.scopes.add_overlay_import(name, idx);
        }
    }

    /// In a partial shape-stub file, bind each name that the file exports only because the module
    /// beneath it does. Returns the bindings, which the file exports. They aren't in any scope, so
    /// the file's own code must import an upstream name to use it.
    fn bind_upstream_exports(&mut self, exports: &Exports) -> Vec<(Name, Idx<Key>)> {
        let Some(upstream) = exports.upstream() else {
            return Vec::new();
        };
        let names: Vec<Name> = exports
            .exports(self.lookup)
            .keys()
            .filter(|name| exports.upstream_of(name, self.lookup).is_some())
            .cloned()
            .collect();
        names
            .into_iter()
            .map(|name| {
                let key = self.insert_binding(
                    Key::UpstreamExport(Box::new(name.clone())),
                    Binding::synthetic_import(upstream, name.clone()),
                );
                (name, key)
            })
            .collect()
    }

    fn inject_shadowed_implicit_builtins(&mut self) {
        for (name, module) in self.scopes.module_shadowed_implicit_builtins() {
            let range = TextRange::default();
            let idx = self.idx_for_promise(Key::Import(Box::new((name.clone(), range))));
            self.insert_implicit_import_binding(idx, module, &name);
            self.bind_name(&name, idx, FlowStyle::Import(module, name.clone()));
        }
    }

    /// Bind the Anywhere of each name of the module that only function or class bodies bind,
    /// through `global`, so that a read of it has a binding even if no such body is bound, as in
    /// unreachable code. Each binding in such a body joins it (see `record_bind_in_anywhere`).
    fn inject_nested_globals(&mut self) {
        for (name, range) in self.scopes.module_nested_globals() {
            self.table.anywhere_binding(name, range);
        }
    }

    pub(crate) fn record_django_relation_class(
        &mut self,
        class_idx: Idx<KeyClass>,
        fields: Vec<Idx<KeyClassField>>,
    ) {
        if !fields.is_empty() {
            self.django_relation_classes.push(DjangoRelationClass {
                class_idx,
                fields: fields.into_boxed_slice(),
            });
        }
    }

    /// Insert a binding into the bindings table using the current idx from a `CurrentIdx` wrapper.
    pub(crate) fn insert_binding_current(
        &mut self,
        current: CurrentIdx,
        value: Binding,
    ) -> Idx<Key> {
        self.insert_binding_idx(current.into_idx(), value)
    }

    /// Record the names that a suite defines, or star-imports, when the configuration rules the
    /// suite out by a test of the environment, without binding the suite. Names are recorded for
    /// the whole module, whatever scope the suite is in, which can only keep more tests from
    /// settling.
    pub(crate) fn record_environment_names(&mut self, body: &[Stmt]) {
        let definitions = Definitions::new(
            body,
            self.module_info.name(),
            self.module_info.path().is_init(),
            self.scopes.in_module_scope(),
            self.sys_info.dupe(),
        );
        // The scan rules out nested suites by the configuration too, and records what they define.
        self.environment_names.extend(
            definitions
                .definitions
                .into_keys()
                .chain(definitions.environment_names),
        );
        for module in definitions
            .import_all
            .into_keys()
            .chain(definitions.environment_import_all)
        {
            if let Some(wildcard) = self.lookup.get_wildcard(module) {
                self.environment_names.extend(wildcard.iter().cloned());
            }
        }
    }

    /// Links `range`, an occurrence of a `global` or `nonlocal` name, to the captured definition,
    /// or to the definition that the captured definition links to, so that a link target has no
    /// link of its own.
    fn link_captured_definition(&mut self, range: TextRange, name: &Name) {
        if let Some(links) = &mut self.linked_definitions
            && let Some(captured) = self.scopes.captured_definition_range(name)
        {
            let target = links.get(&captured).copied().unwrap_or(captured);
            links.insert(range, target);
        }
    }

    /// Record that an annotation-only declaration was subsequently initialized by a non-annotated assignment.
    pub(crate) fn insert_subsequently_initialized(&mut self, ann_idx: Idx<KeyAnnotation>) {
        self.subsequently_initialized.insert(ann_idx);
    }

    /// The `Key::ContextExit` of the `with` item whose context expression is at `range`, bound
    /// the first time something asks whether the item may suppress an exception.
    pub(crate) fn context_exit(&mut self, range: TextRange, kind: IsAsync) -> Idx<Key> {
        let key = Key::ContextExit(range);
        if let Some(idx) = self.promised_idx(&key) {
            return idx;
        }
        let context = self.idx_for_promise(Key::ContextExpr(range));
        self.insert_binding(key, Binding::ContextExit(context, kind))
    }

    /// The `Key::ContextExit` of the `with` items whose context expressions are at `ranges`.
    pub(crate) fn context_exits(&mut self, ranges: &[TextRange], kind: IsAsync) -> Box<[Idx<Key>]> {
        ranges
            .iter()
            .map(|range| self.context_exit(*range, kind))
            .collect()
    }

    /// Allow access to the keys of a path coming from a scan of a function body or of a statement.
    /// These indices will not be dangling under two assumptions:
    /// - we bind the function body (note that this isn't true for, e.g. a `@no_type_check` function!)
    /// - our scan of the function body is consistent with our traversal when binding
    pub(crate) fn last_path(&mut self, path: LastPathExpr) -> LastPath {
        let key = match path.last {
            LastStmt::Expr => self.idx_for_promise(Key::StmtExpr(path.expr.range())),
            LastStmt::With(kind) => self.context_exit(path.expr.range(), kind),
            LastStmt::Exhaustive(range) => {
                self.idx_for_promise(Key::Exhaustive(ExhaustivenessKind::Match, range))
            }
            LastStmt::BranchEnd(range) => self.idx_for_promise(Key::BranchEnd(range)),
        };
        let guards = path
            .guards
            .iter()
            .map(|range| self.idx_for_promise(Key::BranchEnd(*range)))
            .collect();
        LastPath {
            last: path.last,
            key,
            guards,
        }
    }

    /// Given the name of a function def, return a new `Idx<KeyDecoratedFunction>` at which
    /// we will store the result of binding it along with an optional `Idx<Key>` at which
    /// we have the binding for the TypeInfo of any preceding function def of the same name.
    ///
    /// An invariant is that the caller must store a binding for the returned
    /// `Idx<KeyDecoratedFunction>`; failure to do so will lead to a dangling Idx and
    /// a panic at solve time.
    ///
    /// Function bindings are unusual because the `@overload` decorator causes bindings
    /// that would normally be unrelated in control flow to become tied together.
    ///
    /// As a result, when we create a Idx<KeyDecoratedFunction> for binding a function def, we
    /// will want to track any pre-existing binding associated with the same name and
    /// link the bindings together.
    pub(crate) fn create_function_index(
        &mut self,
        function_identifier: &Identifier,
    ) -> (Idx<KeyDecoratedFunction>, Option<Idx<Key>>, bool) {
        // Get information for the preceding function definition, if any
        let (pred_idx, pred_function_idx, is_contiguous) = match self
            .scopes
            .function_predecessor_info(&function_identifier.id)
        {
            Some((pred_idx, pred_function_idx, pred_is_overload)) => {
                let is_contiguous = if pred_is_overload {
                    match self.scopes.last_func_def() {
                        Some((name, is_overload)) => {
                            *name == function_identifier.id && *is_overload
                        }
                        None => false,
                    }
                } else {
                    true
                };
                let pred_idx = self.flow_idx_key(&function_identifier.id, pred_idx);
                (Some(pred_idx), Some(pred_function_idx), is_contiguous)
            }
            None => (None, None, true),
        };
        // Create the Idx<KeyDecoratedFunction> at which we'll store the def we are ready to bind now.
        // The caller *must* eventually store a binding for it.
        let function_idx = self.idx_for_promise(KeyDecoratedFunction(ShortIdentifier::new(
            function_identifier,
        )));
        // If we found a previous def, we store a forward reference inside its `BindingDecoratedFunction`.
        if let Some(pred_function_idx) = pred_function_idx {
            self.table
                .link_predecessor_function(pred_function_idx, function_idx);
        }
        (function_idx, pred_idx, is_contiguous)
    }

    /// Links each parameter of a function that continues an `@overload` chain to the first
    /// declaration of that parameter in the chain. A `__new__` or `__init__` in a class body
    /// continues the chain of the other one, because a call to the class passes its arguments
    /// to both. Only parameters that a caller can pass by keyword are linked. `pred_idx` and
    /// `is_contiguous` come from `create_function_index`.
    pub(crate) fn link_shared_parameters(
        &mut self,
        name: &Identifier,
        parameters: &Parameters,
        pred_idx: Option<Idx<Key>>,
        is_contiguous: bool,
        is_overload: bool,
    ) {
        let Some(links) = &mut self.linked_definitions else {
            return;
        };
        let constructor_class = self
            .scopes
            .current_class_key()
            .filter(|_| name.id == dunder::NEW || name.id == dunder::INIT);
        // Only an `@overload` records its chain, so a predecessor with a chain is an overload.
        let mut chain = pred_idx
            .filter(|_| is_contiguous)
            .and_then(|pred| {
                let pred_range = self.table.get::<Key>().0.idx_to_key(pred).range();
                self.overload_chain_parameters.get(&pred_range)
            })
            .or_else(|| self.constructor_parameters.get(&constructor_class?))
            .map_or_else(SmallMap::new, Clone::clone);
        for parameter in parameters.args.iter().chain(&parameters.kwonlyargs) {
            let parameter = parameter.name();
            match chain.get(&parameter.id) {
                Some(first) => {
                    links.insert(parameter.range, *first);
                }
                None => {
                    chain.insert(parameter.id.clone(), parameter.range);
                }
            }
        }
        if let Some(cls) = constructor_class {
            let receiver = parameters
                .iter_non_variadic_params()
                .next()
                .map(|parameter| &parameter.name().id);
            let shared = self.constructor_parameters.entry(cls).or_default();
            for (parameter, first) in &chain {
                if Some(parameter) != receiver {
                    shared.entry(parameter.clone()).or_insert(*first);
                }
            }
        }
        if is_overload {
            self.overload_chain_parameters.insert(name.range, chain);
        }
    }

    pub(crate) fn init_static_scope(&mut self, x: &[Stmt], top_level: bool) {
        let unreachable_locals = self.scopes.init_current_static(
            x,
            &self.module_info,
            top_level,
            self.lookup,
            self.sys_info,
            &mut |x| {
                self.table
                    .annotations
                    .0
                    .insert(KeyAnnotation::Annotation(x))
            },
        );
        // A local that only unreachable code binds has no value: a read raises.
        for (name, range) in unreachable_locals {
            let identifier = Identifier {
                node_index: AtomicNodeIndex::default(),
                id: name,
                range,
            };
            self.insert_binding(
                Key::Definition(ShortIdentifier::new(&identifier)),
                Binding::Any(AnyStyle::Implicit),
            );
        }
    }

    /// The range to blame when this body turns out to be dead, or `None` when there is nothing to
    /// blame: the body is already inside a reported region, or consists only of leading `yield`s,
    /// which are load-bearing. See `is_empty_generator_yield`.
    pub(crate) fn unreachable_body_range(&self, body: &[Stmt]) -> Option<TextRange> {
        if self.in_unreachable_suite {
            return None;
        }
        let first = body.iter().find(|x| !is_empty_generator_yield(x))?;
        let last = body.last()?;
        Some(TextRange::new(first.range().start(), last.range().end()))
    }

    pub(crate) fn report_unreachable_body(&self, body: &[Stmt]) {
        if let Some(range) = self.unreachable_body_range(body) {
            self.error(
                range,
                ErrorKind::Unreachable,
                "This code is unreachable".to_owned(),
            );
        }
    }

    /// Report a body that the configuration rules out by a test of the environment. The body is
    /// not bound, so nothing in it is checked.
    pub(crate) fn report_inactive_body(&self, body: &[Stmt]) {
        if let Some(range) = self.unreachable_body_range(body) {
            self.error(
                range,
                ErrorKind::InactiveCode,
                "This code is inactive for the current type-checking configuration".to_owned(),
            );
        }
    }

    /// Skip a suite that the configuration rules out, without binding it. `unreachable` says
    /// whether it is ruled out under every configuration. Python decides from the syntax of a
    /// body whether it is a generator and which names it declares `global` or `nonlocal`, so a
    /// `yield` in the suite still makes a function a generator, and the declarations in it apply
    /// to the whole body: the binder makes them here, as it would at a reachable declaration.
    pub(crate) fn skip_suite(&mut self, body: &[Stmt], unreachable: bool) {
        if unreachable {
            self.report_unreachable_body(body);
        } else {
            self.report_inactive_body(body);
            self.record_environment_names(body);
        }
        if Ast::body_contains_yield(body) {
            self.scopes.mark_has_yield_in_dead_code();
        }
        self.declare_skipped_captures(body);
    }

    /// Declare the names of every `global` and `nonlocal` statement in `body`, including those in
    /// nested suites but not those in nested functions and classes, which have scopes of their own.
    fn declare_skipped_captures(&mut self, body: &[Stmt]) {
        for x in body {
            match x {
                Stmt::Global(x) => {
                    for name in &x.names {
                        self.declare_mutable_capture(name, MutableCaptureKind::Global);
                    }
                }
                // At module scope, `nonlocal` is a syntax error, which the syntax check reports
                // wherever it is, and the definitions of the module do not include the names
                // that a skipped suite declares `nonlocal`.
                Stmt::Nonlocal(_) if self.scopes.in_module_scope() => {}
                Stmt::Nonlocal(x) => {
                    for name in &x.names {
                        self.declare_mutable_capture(name, MutableCaptureKind::Nonlocal);
                    }
                }
                Stmt::FunctionDef(_) | Stmt::ClassDef(_) => {}
                _ => x.recurse(&mut |x| self.declare_skipped_captures(slice::from_ref(x))),
            }
        }
    }

    pub(crate) fn stmts(&mut self, xs: ThinVec<Stmt>, parent: &NestingContext) {
        let suite_end = xs.last().map(|x| x.range().end());
        // A suite has at most two dead regions, and the certain one is always last: nothing after
        // a definite exit is live, so no gate can open past it. They are kept disjoint so the
        // same code is never blamed twice.
        let mut gates: Vec<SuiteGate> = Vec::new();
        let mut gated_end = None;
        let mut certain_start = None;
        let mut inactive_start = None;
        let mut prev_end = None;
        let mut iter = xs.into_iter().peekable();
        while let Some(x) = iter.next() {
            // The flow stays terminated once a test of the environment ends it, so everything from
            // here to the end of the suite is inactive.
            if inactive_start.is_none() && self.scopes.is_unreachable_from_static_test() {
                inactive_start = Some(x.range().start());
            }
            // A leading `yield` is load-bearing and never blamed, so a region starts past it.
            // See `is_empty_generator_yield`.
            let is_yield = is_empty_generator_yield(&x);
            let can_open_region =
                !is_yield && !self.in_unreachable_suite && certain_start.is_none();
            // A statement that begins the certain region cannot also begin a gated one: the
            // gated region ends where the certain one starts, so it would be empty.
            let starts_certain_region = can_open_region && self.scopes.is_definitely_unreachable();
            // Set while binding an earlier statement that control passes only conditionally.
            // This statement begins that gate's region; a leading `yield` leaves the value
            // pending so the region starts past it too.
            //
            // A statement that itself diverges, a `raise` or a failing `assert`, is a divergence
            // marker: the defensive form of `assert_never`, placed after a statement the author
            // believes nothing passes. Reporting it would condemn the idiom, so the gate holds
            // until the first statement that is not one; a `raise` leaves nothing for it to
            // describe, since the certain region takes over right after.
            let is_marker = is_divergence_marker(&x, self.sys_info);
            if !is_yield
                && !is_marker
                && let Some(condition) = self.pending_gate.take()
                && can_open_region
                && !starts_certain_region
            {
                // An expression of type `Never` is the other divergence marker, and whether it
                // is one needs its solved type, so the solver gets the key to ask.
                let expr_at_start = match &x {
                    Stmt::Expr(e) => Some(self.idx_for_promise(Key::StmtExpr(e.value.range()))),
                    _ => None,
                };
                gates.push(SuiteGate {
                    condition,
                    start: x.range().start(),
                    expr_at_start,
                });
            }
            if starts_certain_region {
                certain_start = Some(x.range().start());
                // The gated region stops where the certain one takes over, so the two abut
                // rather than overlap.
                gated_end = prev_end;
                self.in_unreachable_suite = true;
            }
            if let Stmt::Assign(assign) = &x
                && let [Expr::Name(name)] = assign.targets.as_slice()
                && let Expr::Call(call) = assign.value.as_ref()
                && let Some(defaults) = iter
                    .peek()
                    .and_then(|next| extract_new_defaults(next, &name.id))
                && let Some(special) = self.as_special_export(&call.func)
                && matches!(
                    special,
                    SpecialExport::TypingNamedTuple | SpecialExport::CollectionsNamedTuple
                )
            {
                iter.next();
                self.adjacent_namedtuple_defaults = Some(defaults);
            }
            prev_end = Some(x.range().end());
            // A `with` body can leave `last_stmt_expr` set, and the `with` arm already gates on
            // it, so only an expression statement of this suite opens a divergence gate.
            let is_expr_stmt = matches!(&x, Stmt::Expr(_));
            // Every path through a compound statement may end in an expression, which makes the
            // statement itself a gate. The keys are promised before binding, and the walker
            // prunes the same statically-dead branches the binder abandons, so each one is
            // fulfilled by binding `x` below. An empty list means every path terminates
            // syntactically, which the flow already knows.
            //
            // A gate opened by the last statement of a suite is dropped unread, so finding one
            // is wasted work. It is worth skipping rather than discarding: the walk covers the
            // whole region reachable along `x`'s last statement, and binding descends into that
            // same region and walks it again for each statement nested inside, so a suite whose
            // last statement is a deep nest of compound statements is rescanned once per level.
            let paths = (!is_expr_stmt && iter.peek().is_some())
                .then(|| function_last_expressions(slice::from_ref(&x), self.sys_info, false))
                .flatten()
                // An answer the environment decided holds for this configuration only, and a
                // suite dead under one configuration is live under another. An exhaustive
                // `match` path is kept: its deadness comes from narrowing, which `assert_never`
                // relies on, but that statement is a divergence marker, and the gate skips those
                // rather than refusing the proof. An `if` chain's fall-through counts as dead
                // code only when its test settles it.
                .filter(|paths| {
                    !paths.decided_by_environment
                        && !paths.clauses.is_empty()
                        && paths.clauses.iter().any(|c| !c.is_empty())
                })
                .map(|paths| {
                    paths
                        .clauses
                        .into_iter()
                        .map(|clause| {
                            clause
                                .into_iter()
                                .map(|path| self.last_path(path))
                                .collect::<Box<[_]>>()
                        })
                        .collect::<Box<[_]>>()
                });
            self.stmt(x, parent);
            // A gate still pending was skipped by the `yield` or marker carve-out above and must
            // survive to the statement that carve-out is holding it for. Neither a `yield` nor a
            // marker opens a gate of its own anyway.
            if self.pending_gate.is_none() {
                if is_expr_stmt && let Some(result) = self.scopes.last_stmt_expr() {
                    self.pending_gate = Some(GateCondition::ExpressionReturns { result });
                } else if let Some(last_exprs) = paths {
                    self.pending_gate = Some(GateCondition::SomePathReturns { last_exprs });
                }
            }
            self.adjacent_namedtuple_defaults = None;
        }
        // A gate in the final position has no following code to judge.
        self.pending_gate = None;
        // Without a certain region the gated one runs to the end of the suite; with one it stops
        // where that takes over, since the certain region is reported on its own.
        let gated_end = if certain_start.is_some() {
            gated_end
        } else {
            suite_end
        };
        // Every gate must open before the region ends, or it describes nothing. Construction
        // above upholds that; dropping any that do not keeps the range handed to the solver
        // well formed rather than relying on it.
        if let Some(end) = gated_end {
            gates.retain(|gate| gate.start < end);
        }
        if let Some(first) = gates.first()
            && let Some(end) = gated_end
        {
            self.insert_binding(
                KeyExpect::GatedSuiteReachability(TextRange::new(first.start, end)),
                BindingExpect::GatedSuiteReachability {
                    gates: gates.into_boxed_slice(),
                    end,
                },
            );
        }
        if let (Some(start), Some(end)) = (certain_start, suite_end) {
            self.error(
                TextRange::new(start, end),
                ErrorKind::Unreachable,
                "This code is unreachable".to_owned(),
            );
        }
        if certain_start.is_some() {
            self.in_unreachable_suite = false;
        }
        if let (Some(start), Some(end)) = (inactive_start, suite_end) {
            self.inactive_ranges.push(TextRange::new(start, end));
        }
    }

    fn inject_globals(&mut self) {
        for global in ImplicitGlobal::implicit_globals(self.has_docstring) {
            let key = Key::ImplicitGlobal(Box::new(global.name().clone()));
            let idx = self.insert_binding(key, Binding::Global(global.clone()));
            self.bind_name(global.name(), idx, FlowStyle::Other);
        }
    }

    fn check_builtin_module(&mut self, builtins_module: ModuleName, ignore_if_missing: bool) {
        match self.lookup.module_exists(builtins_module) {
            FindingOrError::Error(err @ FindError::MissingImport(..)) if !ignore_if_missing => {
                let (_, msg) = err.display();
                let (header, _) = msg.split_off_first();
                self.errors.internal_error(TextRange::default(), header);
            }
            FindingOrError::Error(_) => {}
            FindingOrError::Finding(_) => {
                // Keep the immutable builtin wildcard set shared without inserting
                // per-file bindings for each name.
                let _ = self.lookup.get_wildcard(builtins_module);
            }
        }
    }

    /// Recognize a special export referenced by a name or a single module attribute.
    /// Recorded reads use their original bindings; an unresolved recorded read never falls
    /// back to the current scope. Reads not yet bound are resolved from the current scope.
    pub(crate) fn as_special_export(&self, e: &Expr) -> Option<SpecialExport> {
        let mut visited_names: SmallSet<Name> = SmallSet::new();
        let mut visited_keys: SmallSet<Idx<Key>> = SmallSet::new();
        let mut resolved = SmallMap::new();
        let special =
            self.as_special_export_inner(e, &mut visited_names, &mut visited_keys, &mut resolved)?;
        // A read here of a name that resolves to a builtin may see another value of the name by the
        // time it runs.
        static BUILTINS: LazyLock<ModuleName> = LazyLock::new(ModuleName::builtins);
        if let Expr::Name(name) = e
            && special.defined_in(*BUILTINS)
            && self.scopes.may_read_enclosing_binding(&name.id)
        {
            return None;
        }
        Some(special)
    }

    pub(crate) fn class_object_is_generic(&self, idx: Idx<Key>) -> bool {
        let Some(Binding::ClassDef(class_idx, _)) = self.idx_to_binding(idx) else {
            return false;
        };
        match self.idx_to_binding(*class_idx) {
            Some(BindingClass::ClassDef(class)) => class.has_tparams,
            Some(BindingClass::FunctionalClassDef(..)) | None => false,
        }
    }

    fn as_special_export_inner(
        &self,
        e: &Expr,
        visited_names: &mut SmallSet<Name>,
        visited_keys: &mut SmallSet<Idx<Key>>,
        resolved: &mut SmallMap<Idx<Key>, SpecialExport>,
    ) -> Option<SpecialExport> {
        match e {
            Expr::Name(name) => {
                if let Some(idx) = self.binding_idx_at_name_read(ShortIdentifier::expr_name(name)) {
                    // Recorded reads retain their original value even when the name is rebound.
                    // Binding keys, rather than symbolic names, identify cycles on this path.
                    return self.special_export_from_binding_idx(
                        idx,
                        visited_names,
                        visited_keys,
                        resolved,
                    );
                }
                if !visited_names.insert(name.id.clone()) {
                    return None;
                }
                self.scopes
                    .as_special_export(&name.id, None, self.module_info.name(), self.lookup)
                    .or_else(|| {
                        self.special_export_via_alias(
                            &name.id,
                            visited_names,
                            visited_keys,
                            resolved,
                        )
                    })
            }
            Expr::Attribute(ExprAttribute {
                value, attr: name, ..
            }) if let Expr::Name(base_name) = &**value => {
                if let Some(idx) =
                    self.binding_idx_at_name_read(ShortIdentifier::expr_name(base_name))
                {
                    let mut idx = idx;
                    for _ in 0..16 {
                        let (_, Some(binding)) = self.get_original_binding(idx)? else {
                            return None;
                        };
                        if let Some(parent) = self.special_export_identity_parent(binding) {
                            idx = parent;
                            continue;
                        }
                        match binding {
                            Binding::Module(module) => {
                                return self.lookup.is_special_export(
                                    ModuleName::from_parts(module.1.iter()),
                                    &name.id,
                                );
                            }
                            Binding::Import(import) => {
                                return self.lookup.is_special_export(
                                    self.from_import_submodule(import)?,
                                    &name.id,
                                );
                            }
                            _ => return None,
                        }
                    }
                    return None;
                }
                self.scopes.as_special_export(
                    &name.id,
                    Some(&base_name.id),
                    self.module_info.name(),
                    self.lookup,
                )
            }
            _ => None,
        }
    }

    /// Return the fallback submodule using the solver's export-first import precedence.
    /// Imports whose names were already verified are exports, not fallback submodules.
    fn from_import_submodule(&self, import: &ImportBinding) -> Option<ModuleName> {
        if import.fallback.is_none()
            || (import.module != self.module_info.name()
                && self.lookup.export_exists(import.module, &import.name))
        {
            return None;
        }
        let module = import.module.append(&import.name);
        self.lookup.module_exists(module).finding()?;
        Some(module)
    }

    /// Return an available parent binding when a wrapper preserves runtime identity.
    fn special_export_identity_parent(&self, binding: &Binding) -> Option<Idx<Key>> {
        match binding {
            Binding::Narrow(idx, ..) | Binding::Phi(JoinStyle::NarrowOf(idx), ..) => Some(*idx),
            binding if let Some(idx) = binding.forward_target() => Some(idx),
            _ => None,
        }
    }

    fn special_export_via_alias(
        &self,
        name: &Name,
        visited_names: &mut SmallSet<Name>,
        visited_keys: &mut SmallSet<Idx<Key>>,
        resolved: &mut SmallMap<Idx<Key>, SpecialExport>,
    ) -> Option<SpecialExport> {
        let (idx, style) = self.scopes.binding_idx_for_name(name)?;
        // A loop-head phi has no binding until its loop ends.
        let FlowIdx::Key(idx) = idx else {
            return None;
        };
        match style {
            FlowStyle::Other
            | FlowStyle::ClassField { .. }
            | FlowStyle::PossiblyUninitialized
            | FlowStyle::MaybeInitialized(_)
            | FlowStyle::Uninitialized => {
                self.special_export_from_binding_idx(idx, visited_names, visited_keys, resolved)
            }
            FlowStyle::MergeableImport(_)
            | FlowStyle::Import(..)
            | FlowStyle::ImportAs(_)
            | FlowStyle::FunctionDef { .. }
            // A non-pristine `ClassDef` (a same-scope reassignment of a name
            // originally introduced by a class definition) still binds the
            // name to a class-shaped value, so it is not itself a
            // special-export alias for typing constructs like `TypeVar`.
            | FlowStyle::ClassDef { .. }
            | FlowStyle::LoopRecursion => None,
        }
    }

    fn special_export_from_binding_idx(
        &self,
        mut idx: Idx<Key>,
        visited_names: &mut SmallSet<Name>,
        visited_keys: &mut SmallSet<Idx<Key>>,
        resolved: &mut SmallMap<Idx<Key>, SpecialExport>,
    ) -> Option<SpecialExport> {
        for _ in 0..16 {
            if !visited_keys.insert(idx) {
                return None;
            }
            let binding = self.idx_to_binding(idx)?;
            if let Some(parent) = self.special_export_identity_parent(binding) {
                idx = parent;
                continue;
            }
            match binding {
                Binding::NameAssign(x) => {
                    // Receiver-constrained class assignments rebind a
                    // class-shaped name; the receiver semantics keep the
                    // visible identity, so a rebind RHS like `Optional`
                    // does not alias this name to the special export.
                    if x.receiver_idx.is_some() {
                        return None;
                    }
                    return self.as_special_export_inner(
                        &x.expr,
                        visited_names,
                        visited_keys,
                        resolved,
                    );
                }
                Binding::Import(x) => {
                    return self.lookup.is_special_export(x.module, &x.name);
                }
                Binding::AnnotatedType(ann, _) => {
                    let BindingAnnotation::SpecialForm(AnnotationTarget::Assign(name, _), _) =
                        self.idx_to_binding(*ann)?
                    else {
                        return None;
                    };
                    return SpecialExport::new(name);
                }
                Binding::Phi(_, branches, _) => {
                    // Every branch must resolve to the same special export (e.g. try/except
                    // importing Literal from typing vs typing_extensions). A branch that is
                    // not a special export means the name may be an ordinary object.
                    let mut result = None;
                    for branch in branches {
                        let branch_result = if let Some(export) = resolved.get(&branch.value_key) {
                            *export
                        } else {
                            // Siblings may share ancestors without forming a cycle. Each branch
                            // inherits only the bindings and names on the current traversal path.
                            let mut branch_names = visited_names.clone();
                            let mut branch_keys = visited_keys.clone();
                            let export = self.special_export_from_binding_idx(
                                branch.value_key,
                                &mut branch_names,
                                &mut branch_keys,
                                resolved,
                            )?;
                            // Only successful resolutions are reusable: failures can depend on
                            // the current path, whereas a resolved branch has checked every leaf.
                            resolved.insert(branch.value_key, export);
                            export
                        };
                        match result {
                            None => result = Some(branch_result),
                            Some(expected) if expected == branch_result => {}
                            Some(_) => return None,
                        }
                    }
                    return result;
                }
                _ => return None,
            }
        }
        None
    }

    pub(crate) fn check_decoded_annotation(&self, expr: &Expr) {
        ruff_syntax::source::check_decoded_annotation(expr, self.sys_info.version(), &self.errors);
    }

    pub(crate) fn error(&self, range: TextRange, kind: ErrorKind, msg: String) {
        self.errors.error_builder(range, kind, msg).emit();
    }

    /// Report an error with a detail that costs something
    /// to work out. Modules loaded below `Require::Errors` discard everything
    /// they collect, so for them the detail is never computed at all.
    pub(crate) fn error_with_detail_from(
        &self,
        range: TextRange,
        kind: ErrorKind,
        header: String,
        detail: impl FnOnce() -> Option<String>,
    ) {
        self.errors
            .error_builder(range, kind, header)
            .with_detail_from(detail)
            .emit();
    }

    pub(crate) fn declare_mutable_capture(&mut self, name: &Identifier, kind: MutableCaptureKind) {
        let in_module_scope = self.scopes.in_module_scope();
        // At module scope, `global` changes nothing.
        if matches!(kind, MutableCaptureKind::Global) && !in_module_scope {
            self.global_declarations.insert(name.id.clone());
        }
        self.link_captured_definition(name.range, &name.id);
        // Record any errors finding the identity of the mutable capture, and get a binding
        // that provides the type coming from the parent scope.
        let binding = match self
            .scopes
            .validate_mutable_capture_and_get_key(Hashed::new(&name.id), kind)
        {
            Ok((key, implicit_import_module)) => {
                let idx = self.idx_for_promise(key);
                if let Some(module) = implicit_import_module {
                    self.insert_implicit_import_binding(idx, module, &name.id);
                }
                Binding::Forward(idx)
            }
            // The module scope records no capture for `global`, so there is nothing to bind. An
            // assignment before the declaration is still an error, as it is in CPython.
            Err(MutableCaptureError::NotFound)
                if matches!(kind, MutableCaptureKind::Global) && in_module_scope =>
            {
                return;
            }
            Err(error) => {
                let should_suppress =
                    matches!(kind, MutableCaptureKind::Nonlocal) && in_module_scope;
                if !should_suppress {
                    self.error(name.range, ErrorKind::UnknownName, error.message(name));
                }
                Binding::Any(AnyStyle::Error)
            }
        };
        // Insert that type into the current flow. A `nonlocal` capture of a local that never has
        // a value has none either. A name that only this body binds, through this declaration, is
        // unset here unless an earlier run of the body bound it, so it may be unset until the body
        // binds it.
        let idx = self.insert_binding(Key::MutableCapture(ShortIdentifier::new(name)), binding);
        let style = if matches!(kind, MutableCaptureKind::Nonlocal)
            && self.scopes.nonlocal_target_never_bound(&name.id)
        {
            FlowStyle::Uninitialized
        } else if self.scopes.binds_nested_global_alone(&name.id) {
            FlowStyle::PossiblyUninitialized
        } else {
            FlowStyle::Other
        };
        // Such a capture, like `x: int`, declares a name that nothing has bound yet.
        let declares_unbound = !matches!(style, FlowStyle::Other);
        self.bind_name(&name.id, idx, style);
        if declares_unbound {
            self.scopes.record_declaration(&name.id);
        }
    }

    /// For names that are read but not locally-defined (implicit captures),
    /// this method creates flow entries pointing to the outer scope's binding.
    ///
    /// When the outer scope has a current value binding for the captured
    /// variable and the variable is not reassigned after this function
    /// definition, we seed the nested scope from that value. If the outer scope
    /// also has an active type-guard narrow, we layer that narrow on top.
    pub(crate) fn seed_captured_variables(&mut self) {
        let captures = self.scopes.implicit_capture_names();
        let inner_fn_range = self.scopes.current_scope_range();
        for name in captures.into_iter() {
            let hashed_name = Hashed::new(&name);
            let name_read_info = self.look_up_name_for_read(hashed_name, &Usage::Inspection);
            // We only seed captures that resolve to an enclosing static entry (`Anywhere`), which
            // includes already-materialized builtins. A not-yet-materialized builtin
            // (`ImplicitImport`), a flow value, or a missing name are resolved when the inner
            // function actually reads the name, so there is nothing to seed here.
            // A capture of a local that never has a value is not seeded, so a read reports it.
            if let NameReadInfo::Anywhere {
                key,
                implicit_import_module,
                initialized: InitializationStatus::Initialized,
                ..
            } = name_read_info
            {
                let capture_info = self.scopes.outer_capture_info(hashed_name, inner_fn_range);
                let idx = match capture_info.value_idx {
                    Some(idx) => self.flow_idx_key(&name, idx),
                    None => {
                        // A name defined more than once, or a parameter (or other value) the
                        // enclosing scope reassigns after this function, is captured with the
                        // values the body can see (see `DeferredCapture`).
                        let several = matches!(key, Key::Anywhere(_));
                        let deferred = implicit_import_module.is_none()
                            && (several
                                || (capture_info.reassigned_after
                                    && matches!(key, Key::Definition(_))));
                        let idx = self.idx_for_promise(key);
                        if let Some(module) = implicit_import_module {
                            self.insert_implicit_import_binding(idx, module, &name);
                        }
                        // A builtin that the module's definitions shadow is not a value the
                        // module gives the name.
                        let seen = capture_info
                            .def_value
                            .filter(|_| deferred)
                            .map(|value| self.flow_idx_key(&name, value))
                            .filter(|value| {
                                !matches!(self.idx_to_key(*value), Key::Import(import) if import.1 == TextRange::default())
                            });
                        match seen {
                            Some(_) => {
                                // Until the module is bound, the capture forwards to the static
                                // binding, which is what the binder inspects in the meantime. Its
                                // key sits at the start of the function, before every read in
                                // the body, so a narrow through an aliased condition in the body,
                                // which holds only for a key that ends before the condition, is
                                // kept. The static binding's range is the name's preferred-style
                                // definition, which may come after the function.
                                let capture = self.insert_binding(
                                    Key::Phi(Box::new((
                                        name.clone(),
                                        TextRange::empty(inner_fn_range.start()),
                                    ))),
                                    Binding::Forward(idx),
                                );
                                self.deferred_captures.push(DeferredCapture {
                                    capture,
                                    static_idx: idx,
                                });
                                capture
                            }
                            None => idx,
                        }
                    }
                };
                let style = implicit_import_module
                    .map(|module| FlowStyle::Import(module, name.clone()))
                    .or_else(|| {
                        self.scopes
                            .flow_style_for_name(&name)
                            .map(FlowStyle::assume_initialized)
                    })
                    .unwrap_or(FlowStyle::Other);
                self.scopes.define_in_current_flow(hashed_name, idx, style);
                if let Some(narrow_idx) = capture_info.narrow_idx
                    && let narrow_idx = self.flow_idx_key(&name, narrow_idx)
                    && self.narrows_by_type_guards(narrow_idx)
                {
                    self.narrow_in_current_flow(hashed_name, narrow_idx);
                }
            }
        }
    }

    /// Bind each deferred capture to the values its function body can see.
    fn bind_deferred_captures(&mut self) {
        for DeferredCapture {
            capture,
            static_idx,
        } in mem::take(&mut self.deferred_captures)
        {
            *self
                .idx_to_binding_mut(capture)
                .expect("a deferred capture is bound when it is made") =
                Binding::Forward(static_idx);
        }
    }

    /// Look up a name in scope, marking it as used, but without first-use detection.
    ///
    /// This is the primary lookup method for deferred reads.
    /// First-use detection happens later in `process_deferred_bound_names`
    /// when all phi nodes are populated.
    pub(crate) fn lookup_name(
        &mut self,
        name: Hashed<&Name>,
        usage: &mut Usage,
    ) -> NameLookupResult {
        let name_read_info = self.look_up_name_for_read(name, usage);
        match name_read_info {
            NameReadInfo::Flow {
                idx,
                value_idx,
                initialized,
            } => {
                // Mark as used (this must happen during traversal for unused-variable detection)
                self.scopes.mark_parameter_used(name.key());
                self.scopes.mark_import_used(name.key());
                self.scopes.mark_variable_used(name.key(), value_idx);
                let idx = self.flow_idx_key(name.key(), idx);
                let value_idx = value_idx.map(|value_idx| self.flow_idx_key(name.key(), value_idx));
                if usage.checks_initialization() && initialized != InitializationStatus::Initialized
                {
                    // When we use a variable, we mark it as initialized
                    // If the variable was uninitialized before, this will
                    // prevent us from emitting errors for every subsequent usage
                    let style = self
                        .scopes
                        .flow_style_for_name(name.key())
                        .map(FlowStyle::assume_initialized)
                        .unwrap_or(FlowStyle::Other);
                    self.scopes.define_in_current_flow(name, idx, style);
                    if let Some(checked) = self.checked_reads.last_mut() {
                        checked.push((self.scopes.current_scope_range(), (*name.key()).clone()));
                    }
                }
                NameLookupResult::Found {
                    idx,
                    value_idx,
                    initialized,
                    is_module_scope: false,
                    class_scope_fallback: None,
                }
            }
            NameReadInfo::Anywhere {
                key,
                initialized,
                is_module_scope,
                is_class_scope,
                implicit_import_module,
            } => {
                self.scopes.mark_parameter_used(name.key());
                self.scopes.mark_import_used(name.key());
                self.scopes.mark_variable_used(name.key(), None);
                let idx = self.idx_for_promise(key);
                if let Some(module) = implicit_import_module {
                    self.insert_implicit_import_binding(idx, module, name.key());
                }
                // NameReadInfo::Anywhere can only be Initialized or Uninitialized
                if usage.checks_initialization()
                    && initialized == InitializationStatus::Uninitialized
                {
                    // When we use a variable, we mark it as initialized
                    // If the variable was uninitialized before, this will
                    // prevent us from emitting errors for every subsequent usage
                    self.scopes
                        .define_in_current_flow(name, idx, FlowStyle::Other);
                }
                // An eager read does not see class members, so it finds the name in an enclosing
                // scope.
                let class_scope_fallback = if is_class_scope {
                    self.lookup_name(name, &mut usage.as_eager()).found()
                } else {
                    None
                };
                NameLookupResult::Found {
                    idx,
                    value_idx: None,
                    initialized,
                    is_module_scope,
                    class_scope_fallback,
                }
            }
            NameReadInfo::ImplicitImport { module } => {
                let idx = self.materialize_implicit_import(name.key(), module);
                NameLookupResult::Found {
                    idx,
                    value_idx: None,
                    initialized: InitializationStatus::Initialized,
                    is_module_scope: true,
                    class_scope_fallback: None,
                }
            }
            NameReadInfo::NotFound => NameLookupResult::NotFound,
        }
    }

    /// Build narrow entries for exhaustiveness checking by resolving each
    /// narrowed name to its variable binding at the fork base. Using the
    /// fork base preserves narrowing from enclosing scopes; a regular
    /// lookup would fall back to the un-narrowed static binding.
    pub(crate) fn build_narrow_entries(
        &mut self,
        negated_prev_ops: &NarrowOps,
    ) -> Vec<(Idx<Key>, Box<NarrowOp>, TextRange)> {
        let mut narrow_entries = Vec::new();
        for (name, (op, range)) in negated_prev_ops.0.iter() {
            let idx = if let Some(idx) = self.scopes.current_fork_base_idx(name) {
                self.flow_idx_key(name, idx)
            } else if let NameLookupResult::Found { idx, .. } =
                self.lookup_name(Hashed::new(name), &mut Usage::Narrow)
            {
                idx
            } else {
                continue;
            };
            narrow_entries.push((idx, Box::new(op.clone()), *range));
        }
        narrow_entries
    }

    /// Defer recording a read until after AST traversal.
    ///
    /// This stores the lookup result along with usage context. The read is recorded later by
    /// `process_deferred_bound_names` when all phi nodes are populated.
    pub(crate) fn defer_bound_name(
        &mut self,
        name: ShortIdentifier,
        lookup_result_idx: Idx<Key>,
        value_idx: Option<Idx<Key>>,
        usage: &Usage,
        promote: bool,
        initialization: ReadInitialization,
    ) {
        assert!(
            self.deferred_bound_names
                .insert(
                    name,
                    DeferredBoundName {
                        lookup_result_idx,
                        value_idx,
                        usage: usage.clone(),
                        promote,
                        initialization,
                    },
                )
                .is_none(),
            "a read is deferred only once"
        );
    }

    /// Return the binding captured for an already-bound read.
    /// Static and implicit-builtin reads use their lookup binding when no flow value was recorded.
    fn binding_idx_at_name_read(&self, name: ShortIdentifier) -> Option<Idx<Key>> {
        self.deferred_bound_names
            .get(&name)
            .map(|read| read.value_idx.unwrap_or(read.lookup_result_idx))
    }

    /// The keys that this exact name read found: the narrowed value that it reads, and the
    /// unnarrowed value, if they differ.
    pub(crate) fn keys_at_name_read(
        &self,
        name: ShortIdentifier,
    ) -> Option<(Idx<Key>, Option<Idx<Key>>)> {
        self.deferred_bound_names
            .get(&name)
            .map(|read| (read.lookup_result_idx, read.value_idx))
    }

    /// Return the unnarrowed value binding captured for this exact name read.
    pub(crate) fn value_idx_at_name_read(&self, name: ShortIdentifier) -> Option<Idx<Key>> {
        self.deferred_bound_names
            .get(&name)
            .and_then(|deferred| deferred.value_idx)
    }

    /// Record all deferred reads after AST traversal.
    ///
    /// At this point, all phi nodes are populated, so we can correctly
    /// follow Forward chains and detect first-use opportunities.
    fn process_deferred_bound_names(&mut self) {
        // Take the deferred bindings to avoid borrow issues
        let deferred = std::mem::take(&mut self.deferred_bound_names);

        // Process each deferred binding.
        for (read, deferred_binding) in deferred {
            self.finalize_bound_name(read, deferred_binding);
        }
    }

    /// Record the read `read`, whose value `binding` computes. A binding that only forwards to
    /// a key makes that key the read's target, so the read needs no key in the main table. A
    /// promotion targets the `Key::PromotedRead` that every read promoting the same key shares,
    /// since promotion depends only on that key's answer. Any other binding is computed for the
    /// read alone, by the read's own `Key::ComputedRead`.
    pub(crate) fn insert_read(&mut self, read: ShortIdentifier, binding: Binding) {
        self.insert_checked_read(read, binding, ReadInitialization::NotChecked);
    }

    /// `insert_read` for a read whose name the binder decided is set (or not) there.
    fn insert_checked_read(
        &mut self,
        read: ShortIdentifier,
        binding: Binding,
        initialization: ReadInitialization,
    ) {
        let entry = match binding {
            Binding::Forward(target) => ReadEntry {
                target,
                kind: ReadKind::Plain,
                initialization,
            },
            Binding::PromoteForward(target) => {
                let promoted = match self.promoted_reads.get(&target) {
                    Some(promoted) => *promoted,
                    None => {
                        let promoted = self.insert_binding(
                            Key::PromotedRead(Box::new((target, read.range()))),
                            Binding::PromoteForward(target),
                        );
                        self.promoted_reads.insert(target, promoted);
                        promoted
                    }
                };
                ReadEntry {
                    target: promoted,
                    kind: ReadKind::Promoted,
                    initialization,
                }
            }
            binding => {
                let kind = if matches!(binding, Binding::ForwardToFirstUse(_)) {
                    ReadKind::FirstUse
                } else {
                    ReadKind::Computed
                };
                ReadEntry {
                    target: self.insert_binding(Key::ComputedRead(read), binding),
                    kind,
                    initialization,
                }
            }
        };
        self.reads.insert(read, entry);
    }

    /// Record the read `read` as a value that only it computes, replacing any earlier record of
    /// it (the parser can give out an identifier twice after error recovery).
    pub(crate) fn insert_read_overwrite(&mut self, read: ShortIdentifier, binding: Binding) {
        let target = self
            .table
            .insert_overwrite(Key::ComputedRead(read), binding);
        self.reads.insert_overwrite(
            read,
            ReadEntry {
                target,
                kind: ReadKind::Computed,
                initialization: ReadInitialization::NotChecked,
            },
        );
    }

    /// Finalize a single deferred read.
    fn finalize_bound_name(&mut self, read: ShortIdentifier, deferred: DeferredBoundName) {
        let read_range = read.range();
        // For a type alias value, check if the name resolves to a type
        // alias and produce a TypeAliasRef binding. This covers both
        // self-references and cross-references to other aliases in the
        // same module. The expansion step in wrap_type_alias inlines
        // non-recursive Refs at solve time.
        if matches!(
            deferred.usage,
            Usage::Static(
                StaticUsage::TypeExpression(TypeExpressionContext::TypeAliasValue),
                _
            )
        ) && let Some((name, key_type_alias, tparams)) =
            self.follow_to_type_alias(deferred.lookup_result_idx)
        {
            self.insert_checked_read(
                read,
                Binding::TypeAliasRef(Box::new(TypeAliasRefBinding {
                    name,
                    key_type_alias,
                    tparams,
                })),
                deferred.initialization,
            );
            return;
        }

        // Follow Forward chains to find any partial type.
        let (chain_end_idx, partial_type_info) =
            self.follow_to_partial_type(deferred.lookup_result_idx);

        let (target_idx, forward_to_first_use) =
            if let Some((def_idx, first_use)) = partial_type_info {
                // Determine side effects based on usage and first_use state.
                if deferred.usage.is_static() {
                    self.mark_does_not_pin_if_first_use(def_idx);
                } else if deferred.usage.may_pin_partial_type() {
                    // Normal reads: if this is the first use, mark it.
                    if matches!(first_use, FirstUse::Undetermined)
                        && let Some(current_idx) = deferred.usage.current_idx()
                    {
                        // Partial answers are visible in the frame that checks the RHS. The
                        // receiver itself is still read in the original assignment's frame.
                        let owner = match self.idx_to_binding(current_idx) {
                            Some(Binding::AssignToAttribute(store))
                                if let Some(effect) = store.effect
                                    && !store.attr.value.range().contains_range(read_range) =>
                            {
                                effect
                            }
                            _ => current_idx,
                        };
                        self.mark_first_use(def_idx, owner);
                    }
                }
                // Non-pinning reads leave first_use as Undetermined so that the next
                // semantic read can still become the first use for pinning.
                // A partial type read forwards to the NameAssign, or to the join it reads the
                // NameAssign through, whose definition the solver looks up.
                if chain_end_idx != def_idx {
                    self.first_use_joins.insert(chain_end_idx, def_idx);
                }
                (chain_end_idx, true)
            } else {
                // A read's target is the end of its lookup's forward chain, but not past a
                // definition: one whose binding takes its value from another key, such as a
                // comprehension's target, is still where the name is set.
                let mut target = deferred.lookup_result_idx;
                while target != chain_end_idx
                    && !matches!(self.idx_to_key(target), Key::Definition(_))
                    && let Some(next) = self
                        .idx_to_binding(target)
                        .and_then(Binding::forward_target)
                {
                    target = next;
                }
                (target, false)
            };

        let binding = if forward_to_first_use {
            Binding::ForwardToFirstUse(target_idx)
        } else if deferred.usage.is_static()
            && let Some(Binding::ClassDef(class_idx, decorators)) =
                self.idx_to_binding(chain_end_idx)
            && decorators.iter().any(|decorator| {
                self.idx_to_key(*decorator)
                    .range()
                    .contains_range(read_range)
            })
        {
            // Self-references in decorator expressions use the undecorated class to avoid cycles.
            Binding::ClassDef(*class_idx, Box::new([]))
        } else if deferred.promote
            && !matches!(
                self.idx_to_binding(chain_end_idx),
                Some(
                    Binding::LambdaParameter(..)
                        | Binding::StaticLambdaParameter(_)
                        | Binding::TypeLevelLambdaParameter(_)
                )
            )
        {
            // A lambda parameter is never promoted: `Key::check_shortcut` gives a read of its
            // definition the parameter's type.
            Binding::PromoteForward(target_idx)
        } else if !self.loop_field_reads.is_empty()
            && let Some(&(receiver, source)) = self.loop_field_reads.get(&read)
            && receiver == target_idx
        {
            Binding::FieldRead { source, receiver }
        } else {
            Binding::Forward(target_idx)
        };
        self.insert_checked_read(read, binding, deferred.initialization);

        if matches!(
            deferred.usage,
            Usage::Static(StaticUsage::TypeExpression(_), _)
        ) {
            // A narrow keeps the value that an assignment gave the name, so a read that sees a
            // narrow is checked against that assignment too.
            self.maybe_insert_implicit_alias_check(
                read_range,
                deferred.value_idx.unwrap_or(deferred.lookup_result_idx),
            );
        }
    }

    /// Check whether a name used in annotation position, whose value is `value_idx`, resolves
    /// to a NameAssign with invalid annotation syntax. If so, insert a
    /// `KeyExpect::ImplicitAliasCheck` binding.
    fn maybe_insert_implicit_alias_check(
        &mut self,
        bound_name_range: TextRange,
        value_idx: Idx<Key>,
    ) {
        if let Some((_, Some(Binding::NameAssign(na)))) = self.get_original_binding(value_idx) {
            if na.annotation.is_some() || na.is_in_function_scope {
                return;
            }
            if let Some(problem) = Ast::annotation_syntax_problem(&na.expr) {
                self.insert_binding(
                    KeyExpect::ImplicitAliasCheck(bound_name_range),
                    BindingExpect::ImplicitAliasCheck {
                        name: na.name.clone(),
                        expr: na.expr.clone(),
                        problem: problem.into(),
                    },
                );
            }
        }
    }

    /// See `BindingsBuilder::raise_join_starts`.
    pub(crate) fn record_raise_join_start(&mut self, join: Idx<Key>, start: Idx<Key>) {
        self.raise_join_starts.insert(join, start);
    }

    /// Follow Forward chains to find a NameAssign with partial type support.
    ///
    /// Returns (target_idx, Some((def_idx, first_use))) if a NameAssign with
    /// `def_idx.is_some()` is found, where `target_idx` is the key a read of it forwards to, or
    /// (default_idx, None) otherwise.
    fn follow_to_partial_type(
        &self,
        start_idx: Idx<Key>,
    ) -> (Idx<Key>, Option<(Idx<Key>, FirstUse)>) {
        let mut current = start_idx;
        let mut seen = SmallSet::new();
        // The default target is the first checkpoint on the way, if any, rather than a binding past
        // it: solving a checkpoint solves its chain's previous checkpoint first, which bounds the
        // recursion through the chain (see `MAX_FLOW_NARROW_DEPTH`).
        let mut checkpoint = None;

        loop {
            if seen.contains(&current) {
                return (start_idx, None);
            }
            seen.insert(current);

            match self.idx_to_binding(current) {
                Some(Binding::NameAssign(na)) if na.def_idx.is_some() => {
                    return (current, Some((current, na.first_use.clone())));
                }
                // The head of a loop whose back edges only wrote facets of the value entering the
                // loop holds that value, so a read there is a use of it, as it is of a head that
                // joins no back edge.
                Some(Binding::LoopPhi(phi)) if phi.written_facets.is_some() => {
                    return match self.follow_to_partial_type(phi.entering) {
                        (def_idx, Some(partial)) => (def_idx, Some(partial)),
                        (_, None) => (checkpoint.unwrap_or(current), None),
                    };
                }
                Some(binding) if let Some(target) = binding.forward_target() => {
                    if matches!(binding, Binding::FlowCheckpoint(..)) {
                        checkpoint.get_or_insert(current);
                    }
                    current = target;
                }
                // An `except` clause or a `finally` body sees a value that its `try` statement
                // held at its start through the join of the states where the body may raise, so
                // a read there is a use of the value too, but it reads the join.
                Some(Binding::Phi(_, branches, _))
                    if let Some(&start) = self.raise_join_starts.get(&current)
                        && branches.iter().any(|branch| branch.value_key == start) =>
                {
                    return (
                        checkpoint.unwrap_or(current),
                        self.follow_to_partial_type(start).1,
                    );
                }
                _ => {
                    return (checkpoint.unwrap_or(current), None);
                }
            }
        }
    }

    /// Follow Forward chains to find a TypeAlias binding.
    /// Returns `Some((name, key_type_alias, tparams))` if the chain ends at
    /// a `Binding::TypeAlias`, or `None` otherwise.
    fn follow_to_type_alias(
        &self,
        start_idx: Idx<Key>,
    ) -> Option<(Name, Idx<KeyTypeAlias>, TypeAliasParams)> {
        let (_, orig_binding) = self.get_original_binding(start_idx)?;
        match orig_binding? {
            Binding::TypeAlias(x) => Some((x.name.clone(), x.key_type_alias, x.tparams.clone())),
            _ => None,
        }
    }

    /// Report annotations that depend on themselves, which the solver would otherwise resolve to
    /// `Unknown` without an error. A name in an annotation depends on the annotation of the
    /// variable it resolves to, because the variable's type is computed from it. A function that
    /// depends on its own signature needs no check, because the solver resolves it to a callable,
    /// which is reported as not a type.
    fn report_circular_annotations(&mut self) {
        let mut circular = Vec::new();
        for (start, binding) in self.table.get::<KeyAnnotation>().1.iter() {
            if let BindingAnnotation::AnnotateExpr(_, expr, ..) = binding
                && let Some(name) = self.circular_reference(start, expr)
            {
                circular.push((name.id.clone(), name.range));
            }
        }
        for (name, range) in circular {
            self.error(
                range,
                ErrorKind::InvalidAnnotation,
                format!("Circular reference to `{name}` in annotation"),
            );
        }
    }

    /// The first name in `expr`, the expression of the annotation `start`, through which `start`
    /// depends on itself.
    fn circular_reference<'b>(
        &self,
        start: Idx<KeyAnnotation>,
        expr: &'b Expr,
    ) -> Option<&'b ExprName> {
        fn names<'b>(expr: &'b Expr, out: &mut Vec<&'b ExprName>) {
            if let Expr::Name(name) = expr {
                out.push(name);
            }
            expr.recurse(&mut |e| names(e, out));
        }
        let key = |name: &ExprName| {
            self.reads
                .get(ShortIdentifier::expr_name(name))
                .map(|entry| entry.target)
        };
        let mut start_names = Vec::new();
        names(expr, &mut start_names);
        // A binding or annotation that a previous name reaches without reaching `start` cannot
        // reach it through a later name either.
        let mut visited_keys = SmallSet::new();
        let mut visited_annotations = SmallSet::new();
        start_names.into_iter().find(|name| {
            let mut pending: Vec<Idx<Key>> = key(name).into_iter().collect();
            while let Some(idx) = pending.pop() {
                if !visited_keys.insert(idx) {
                    continue;
                }
                // A variable's type is computed from its annotation, or from the bindings that
                // flow into it.
                let annotation = match self.get_original_binding(idx) {
                    Some((_, Some(Binding::NameAssign(x)))) => {
                        x.annotation.as_ref().map(|(_, annotation)| *annotation)
                    }
                    Some((_, Some(Binding::AnnotatedType(annotation, _)))) => Some(*annotation),
                    Some((_, Some(Binding::Phi(_, branches, _)))) => {
                        pending.extend(branches.iter().map(|branch| branch.value_key));
                        None
                    }
                    Some((_, Some(Binding::LoopPhi(phi)))) => {
                        pending.push(phi.prior);
                        pending.extend(phi.branches.iter().copied());
                        None
                    }
                    Some((_, Some(Binding::Narrow(narrowed, ..)))) => {
                        pending.push(*narrowed);
                        None
                    }
                    _ => None,
                };
                let Some(annotation) = annotation else {
                    continue;
                };
                if annotation == start {
                    return true;
                }
                if visited_annotations.insert(annotation)
                    && let Some(BindingAnnotation::AnnotateExpr(_, expr, ..)) =
                        self.idx_to_binding(annotation)
                {
                    let mut dependency_names = Vec::new();
                    names(expr, &mut dependency_names);
                    pending.extend(dependency_names.into_iter().filter_map(key));
                }
            }
            false
        })
    }

    /// Mark a NameAssign as used by a specific binding for first-use pinning.
    fn mark_first_use(&mut self, def_idx: Idx<Key>, user_idx: Idx<Key>) {
        if let Some(Binding::NameAssign(na)) = self.idx_to_binding_mut(def_idx) {
            na.first_use = FirstUse::UsedBy(user_idx);
        }
    }

    /// Mark a NameAssign as DoesNotPin if it's still Undetermined.
    ///
    /// This is used when looking up names in static type contexts or for narrowing,
    /// where we don't want to pin partial types. Should be called after `lookup_name`.
    fn mark_does_not_pin_if_first_use(&mut self, def_idx: Idx<Key>) {
        if let Some(Binding::NameAssign(na)) = self.idx_to_binding_mut(def_idx)
            && matches!(na.first_use, FirstUse::Undetermined)
        {
            na.first_use = FirstUse::DoesNotPin;
        }
    }

    pub(crate) fn bind_definition(
        &mut self,
        name: &Identifier,
        binding: Binding,
        style: FlowStyle,
    ) -> Option<Idx<KeyAnnotation>> {
        // Ignore imports and other items from unused variable detection
        if matches!(style, FlowStyle::Other) {
            self.scopes.register_variable(name);
        }
        let idx = self.insert_binding(Key::Definition(ShortIdentifier::new(name)), binding);
        self.bind_name(&name.id, idx, style)
    }

    /// Bind a name in scope to the idx of `current`, inserting `binding` as the binding.
    pub(crate) fn bind_current_as(
        &mut self,
        name: &Identifier,
        current: CurrentIdx,
        binding: Binding,
        style: FlowStyle,
    ) -> Option<Idx<KeyAnnotation>> {
        let idx = self.insert_binding_current(current, binding);
        self.bind_name(&name.id, idx, style)
    }

    /// Bind a name in scope to the idx of `current`, without inserting a binding.
    ///
    /// Returns the same data as `bind_name`, which a caller might use to produce the binding
    /// for `current` (which they are responsible for inserting later).
    pub(crate) fn bind_current(
        &mut self,
        name: &Name,
        current: &CurrentIdx,
        style: FlowStyle,
    ) -> Option<Idx<KeyAnnotation>> {
        self.bind_name(name, current.idx(), style)
    }

    /// Bind a name in the current flow. Panics if the name is not in the current static scope.
    ///
    /// Return the first annotation for this variable, if one exists, which the binding we
    /// eventually produce for `idx` will often use to verify we don't assign an incompatible type.
    pub(crate) fn bind_name(
        &mut self,
        name: &Name,
        idx: Idx<Key>,
        style: FlowStyle,
    ) -> Option<Idx<KeyAnnotation>> {
        // Empty names arise from parser error recovery on invalid syntax.
        // `Static::upsert` skips them, so they are never in the static scope.
        if name.is_empty() {
            return None;
        }
        if let Some(class_index) = self.scopes.current_class_field_owner(name)
            && matches!(self.idx_to_key(idx), Key::Definition(_))
        {
            self.class_field_definitions
                .insert(idx, KeyClassField(class_index, name.clone()));
        }
        if self.scopes.is_current_scope_parameter(name)
            && matches!(self.idx_to_key(idx), Key::Definition(_))
        {
            self.parameter_definitions.insert(idx);
        }
        // Suppress the ALL_CAPS check when a more specific check already reported
        // on this reassignment, to avoid emitting two overlapping errors. Both
        // checks are always run so their own diagnostics are unaffected.
        let type_alias_reported = self.check_for_type_alias_redefinition(name, idx);
        let imported_final_reported = self.check_for_imported_final_reassignment(name, idx);
        if !type_alias_reported && !imported_final_reported {
            self.check_for_all_caps_final_reassignment(name, idx);
        }
        if let Some(suite) = self.environment_suite {
            self.environment_definitions.insert(idx, suite);
        }
        if self.linked_definitions.is_some()
            && let Key::Definition(definition) = self.table.get::<Key>().0.idx_to_key(idx)
            && self.scopes.is_mutable_capture(name)
        {
            self.link_captured_definition(definition.range(), name);
            if let Some(captured) = self.scopes.captured_definition_range(name)
                && let Some(captured_idx) = self
                    .table
                    .get::<Key>()
                    .0
                    .key_to_idx(&Key::Definition(ShortIdentifier::from_text_range(captured)))
                && self.parameter_definitions.contains(&captured_idx)
            {
                self.parameter_definitions.insert(idx);
            }
        }
        // A class body stores the name in its namespace, whose `__setitem__` may raise.
        if self.scopes.in_class_body() {
            self.scopes.raise_point(Op::ClassNamespaceStore);
        }
        let name = Hashed::new(name);
        let write_info = self
            .scopes
            .define_in_current_flow(name, idx, style)
            .unwrap_or_else(|| {
                panic!(
                    "Name `{name}` not found in static scope of module `{}`.",
                    self.module_info.name(),
                )
            });
        // A `global` declaration binds the name to the module's value of it, which is not a value
        // that the declaring body gives the name.
        if let Some(range) = write_info.anywhere_range
            && !matches!(self.idx_to_key(idx), Key::MutableCapture(_))
        {
            self.table
                .record_bind_in_anywhere(name.into_key().clone(), range, idx);
        }
        write_info.annotation
    }

    /// Like `bind_name`, but for a walrus target inside a comprehension: the write goes to the
    /// nearest enclosing non-comprehension scope, and is recorded in that scope's `Anywhere`.
    pub(crate) fn bind_name_in_enclosing_non_comprehension_scope(
        &mut self,
        name: &Name,
        idx: Idx<Key>,
    ) {
        let write_info = self.scopes.define_in_enclosing_non_comprehension_scope(
            Hashed::new(name),
            idx,
            FlowStyle::Other,
        );
        if let Some(range) = write_info.and_then(|w| w.anywhere_range) {
            self.table.record_bind_in_anywhere(name.clone(), range, idx);
        }
    }

    /// Returns `true` if an error was reported for this reassignment.
    fn check_for_type_alias_redefinition(&self, name: &Name, idx: Idx<Key>) -> bool {
        // A loop-head phi has no binding until its loop ends.
        let Some(FlowIdx::Key(prev_idx)) = self.scopes.current_flow_idx(name) else {
            return false;
        };
        if matches!(
            self.idx_to_binding(prev_idx),
            Some(Binding::TypeAlias(..) | Binding::TypeAliasRef(..))
        ) {
            self.error(
                self.idx_to_key(idx).range(),
                ErrorKind::Redefinition,
                format!("Cannot redefine existing type alias `{name}`"),
            );
            return true;
        }
        if matches!(
            self.idx_to_binding(idx),
            Some(Binding::TypeAlias(..) | Binding::TypeAliasRef(..))
        ) {
            self.error(
                self.idx_to_key(idx).range(),
                ErrorKind::Redefinition,
                format!("Cannot redefine existing name `{name}` as a type alias"),
            );
            return true;
        }
        false
    }

    /// Returns `true` if an error was reported for this reassignment.
    fn check_for_imported_final_reassignment(&self, name: &Name, idx: Idx<Key>) -> bool {
        let prev_idx = self.scopes.current_flow_idx(name);
        // A loop-head phi has no binding until its loop ends.
        if let Some(FlowIdx::Key(prev_idx)) = prev_idx
            && let Some(Binding::Import(prev)) = self.idx_to_binding(prev_idx)
        {
            // Fast path: exact duplicate import needs no cross-module lookup.
            // This avoids forcing `Step::Exports` for repeated `from X import Y`
            // blocks common in `if TYPE_CHECKING:` and method-local imports.
            if let Some(Binding::Import(cur)) = self.idx_to_binding(idx)
                && cur.module == prev.module
                && cur.name == prev.name
            {
                return false;
            }
            let prev_origin = self.lookup.export_origin(prev.module, &prev.name);
            if prev_origin.is_final {
                // Both are imports but from different modules.
                // Compare origins to check if they trace back to the same definition.
                if let Some(Binding::Import(cur)) = self.idx_to_binding(idx)
                    && self.lookup.export_origin(cur.module, &cur.name).origin == prev_origin.origin
                {
                    return false;
                }
                self.error(
                    self.idx_to_key(idx).range(),
                    ErrorKind::BadAssignment,
                    format!("Cannot assign to `{name}` because it is imported as final"),
                );
                return true;
            }
        }
        false
    }

    fn check_for_all_caps_final_reassignment(&self, name: &Name, idx: Idx<Key>) {
        if !self.treat_all_caps_as_final
            || !is_constant_name(name)
            || self.scopes.is_final_in_current_scope(name)
        {
            return;
        }
        // Only bindings that count as a value reassignment should fire. Imports
        // are included, so re-imports of a constant fire; type parameters
        // (`class C[T, T]`) and function/class definitions (including overload
        // chains) are not. Those non-assignment bindings are inserted before
        // `bind_name`, so they are visible here and skipped. A plain assignment's
        // `NameAssign` is inserted *after* `bind_name` (it needs the annotation
        // this returns), so it shows up as `None` and correctly falls through.
        if let Some(binding) = self.idx_to_binding(idx)
            && !matches!(
                binding,
                Binding::NameAssign(..)
                    | Binding::MultiTargetAssign(..)
                    | Binding::UnpackedValue(..)
                    | Binding::AugAssign(..)
                    | Binding::AnnotatedType(..)
                    | Binding::IterableValueLoop(..)
                    | Binding::ContextValue(..)
                    | Binding::ExceptionHandler(..)
                    | Binding::Import(..)
            )
        {
            return;
        }
        // A prior *initialized* value must already exist for this to be a
        // reassignment. This runs before `define_in_current_flow`, so
        // `current_flow_style` reflects the entry from before this binding. A
        // bare annotation (`FOO: int`) leaves an uninitialized entry whose first
        // real assignment is not a reassignment.
        match self.scopes.current_flow_style(name) {
            None
            | Some(
                FlowStyle::Uninitialized
                | FlowStyle::PossiblyUninitialized
                | FlowStyle::MaybeInitialized(_),
            ) => return,
            Some(_) => {}
        }
        self.error(
            self.idx_to_key(idx).range(),
            ErrorKind::BadAssignment,
            format!(
                "Cannot assign to variable `{name}` because it is marked final due to `treat-all-caps-as-final`"
            ),
        );
    }

    /// Bind the PEP 695 type parameters of `owner`, whose name is at `owner_name`.
    /// `display_owner` is the qualified name that displays of the parameters show, if any.
    pub(crate) fn type_params(
        &mut self,
        x: &mut TypeParams,
        owner: TParamOwner,
        owner_name: TextRange,
        display_owner: Option<Name>,
    ) {
        for (index, x) in x.type_params.iter_mut().enumerate() {
            let name = x.name().clone();

            // Check for shadowing of type parameters in enclosing Annotation scopes
            if self
                .scopes
                .name_shadows_enclosing_annotation_scope(&name.id)
            {
                self.error(
                    name.range,
                    ErrorKind::InvalidTypeVar,
                    format!(
                        "Type parameter `{}` shadows a type parameter of the same name from an enclosing scope",
                        name.id
                    ),
                );
            }

            let mut default = None;
            let mut bound = None;
            let mut constraints = None;
            let mut usage = Usage::Static(StaticUsage::Value, Evaluation::Postponed);
            let mut type_usage = Usage::Static(
                StaticUsage::TypeExpression(TypeExpressionContext::Other),
                Evaluation::Postponed,
            );
            let kind = match x {
                TypeParam::TypeVar(tv) => {
                    let mut kind = QuantifiedKind::TypeVar;
                    if let Some(bound_expr) = &mut tv.bound {
                        if let Expr::Tuple(tuple) = &mut **bound_expr {
                            let mut invalid_intvar_constraint = false;
                            let mut constraint_exprs = Vec::new();
                            for constraint in &mut tuple.elts {
                                if self.as_special_export(constraint) == Some(SpecialExport::IntVar)
                                {
                                    self.error(
                                        constraint.range(),
                                        ErrorKind::InvalidTypeVar,
                                        "`IntVar` cannot be used as a TypeVar constraint"
                                            .to_owned(),
                                    );
                                    invalid_intvar_constraint = true;
                                    self.ensure_expr(constraint, &mut usage);
                                } else {
                                    self.ensure_type_with_usage(constraint, &mut type_usage);
                                    constraint_exprs.push(constraint.clone());
                                }
                            }
                            if !invalid_intvar_constraint {
                                constraints = Some((constraint_exprs, bound_expr.range()))
                            }
                        } else if self.as_special_export(bound_expr) == Some(SpecialExport::IntVar)
                        {
                            self.ensure_expr(bound_expr, &mut usage);
                            kind = QuantifiedKind::IntVar;
                        } else {
                            bound =
                                Some(self.record_type_parameter_bound(bound_expr, &mut type_usage));
                        }
                    }
                    if let Some(default_expr) = &mut tv.default {
                        if bound
                            .as_ref()
                            .is_some_and(TypeParameterBound::infer_default_as_value)
                        {
                            self.ensure_expr(default_expr, &mut usage);
                        } else {
                            self.ensure_type_with_usage(default_expr, &mut type_usage);
                        }
                        default = Some((**default_expr).clone());
                    }
                    kind
                }
                TypeParam::ParamSpec(x) => {
                    if let Some(default_expr) = &mut x.default {
                        self.ensure_type_with_usage(default_expr, &mut type_usage);
                        default = Some((**default_expr).clone());
                    }
                    QuantifiedKind::ParamSpec
                }
                TypeParam::TypeVarTuple(x) => {
                    if let Some(default_expr) = &mut x.default {
                        self.ensure_type_with_usage(default_expr, &mut type_usage);
                        default = Some((**default_expr).clone());
                    }
                    QuantifiedKind::TypeVarTuple
                }
            };
            self.scopes.add_name_to_current_static(&name);
            // The bound and the default each get their own key, so that building this
            // parameter does not evaluate either of them. A parameter with neither allocates
            // no key at all, which is the common case.
            let anchor = AnchorIndex::new(owner.anchor(), index as u32);
            let restriction_kind = match &bound {
                Some(bound) => bound.restriction_kind(),
                None if constraints.is_some() => RestrictionKind::Ordinary,
                None => RestrictionKind::Unrestricted,
            };
            let has_default = default.is_some();
            let declaration_kind = DeclarationKind::TypeParameter {
                kind,
                restriction_kind,
                has_default,
                has_variance: false,
            };
            let decl = TParamDecl {
                module: self.module_info.key(),
                id: self.type_parameter_declaration(owner_name, &name, declaration_kind),
                kind,
                restriction_kind,
                has_default,
                has_variance: false,
            };
            let restriction = decl.restriction_kind.is_restricted().then(|| {
                self.insert_binding(
                    KeyTParamRestriction(decl.id),
                    BindingTParamRestriction {
                        name: name.id.clone(),
                        kind,
                        syntax: TParamRestrictionSyntax::Pep695 { bound, constraints },
                        range: name.range,
                    },
                )
            });
            if let Some(default) = default {
                self.insert_binding(
                    KeyTParamDefault(decl.id),
                    BindingTParamDefault {
                        name: name.id.clone(),
                        kind,
                        default_range: default.range(),
                        default,
                        restriction,
                        pep695_anchor: Some(anchor),
                        range: name.range,
                    },
                );
            }
            let identity = QuantifiedIdentity::new(
                self.module_info.key(),
                anchor,
                QuantifiedOrigin::Pep695(decl),
            );
            self.bind_definition(
                &name,
                Binding::TypeParameter(Box::new(TypeParameter {
                    name: name.id.clone(),
                    identity,
                    kind,
                    owner: display_owner.clone(),
                })),
                FlowStyle::Other,
            );
        }
    }

    pub(crate) fn bind_narrow_ops(
        &mut self,
        narrow_ops: &NarrowOps,
        use_location: NarrowUseLocation,
    ) {
        let implied = self.scopes.implied_none_narrows(narrow_ops);
        let guarded = self.scopes.apply_guarded_initializations(narrow_ops);
        let mut combined = Cow::Borrowed(narrow_ops);
        for (name, (op, range)) in guarded.0 {
            // An implied None narrow already has a separate binding for this name.
            if !implied.0.contains_key(&name) {
                combined.to_mut().and(name, op, range);
            }
        }
        for (name, (op, op_range)) in combined.0.iter_hashed().chain(implied.0.iter_hashed()) {
            // Narrowing operations should not pin partial types, but they also
            // should not permanently block pinning. Leave the first-use state
            // as Undetermined so a subsequent non-narrowing read can still pin.
            if let Some(initial_idx) = self.lookup_name(name, &mut Usage::Narrow).found() {
                let narrowed_idx = self.insert_binding(
                    Key::Narrow(Box::new((name.into_key().clone(), *op_range, use_location))),
                    Binding::Narrow(initial_idx, Box::new(op.clone()), use_location),
                );
                self.narrow_in_current_flow(name, narrowed_idx);
            }
        }
    }

    /// Paths that merge into the same entry share its checkpoint and the links to the
    /// preceding checkpoints (see `MAX_FLOW_NARROW_DEPTH`).
    #[expect(
        dead_code,
        reason = "The binder emits checkpoints in a separate change"
    )]
    pub(crate) fn insert_checkpoint(
        &mut self,
        end: Idx<Key>,
        previous: ThinVec<Idx<Key>>,
    ) -> Idx<Key> {
        let key = Key::FlowCheckpoint(Box::new((end, self.idx_to_key(end).range())));
        if let Some(idx) = self.table.get::<Key>().0.key_to_idx(&key) {
            return idx;
        }
        // The walk to where a read starts before narrowing goes as far as the bindings made so far
        // let it: it stops at a key whose binding comes later, such as the phi at the head of a
        // loop the chain is in, where the solver continues. The checkpoints on the way record
        // their own walks, so this walks at most one stretch of a long chain.
        let mut before_narrowing = end;
        while let Some(next) = self
            .idx_to_binding(before_narrowing)
            .and_then(Binding::before_narrowing_step)
        {
            before_narrowing = next;
        }
        self.insert_binding(
            key,
            Binding::FlowCheckpoint(Box::new(FlowCheckpoint {
                target: end,
                previous: previous.into_iter().collect(),
                before_narrowing,
            })),
        )
    }

    /// A contextual lambda must be solved and published by its original owner.
    pub(super) fn owns_lambda_parameters(&self, owner: Idx<Key>) -> bool {
        self.owned_lambda_params.contains_key(&owner)
    }

    pub(crate) fn bind_lambda_param(&mut self, name: &Identifier, kind: LambdaKind, usage: &Usage) {
        let id = LambdaParamId(self.next_lambda_param_id);
        self.next_lambda_param_id += 1;
        let binding = match kind {
            // Every value context and condition provides a current binding. The remaining
            // contexts, such as static type information and unchecked expressions, are not
            // type-checked.
            LambdaKind::Ordinary => match usage.current_idx() {
                Some(owner) => {
                    self.owned_lambda_params.entry(owner).or_default().push(id);
                    Binding::LambdaParameter(id, owner)
                }
                None => Binding::StaticLambdaParameter(id),
            },
            LambdaKind::TypeLevel => {
                Binding::TypeLevelLambdaParameter(Box::new(TypeLevelLambdaParameter {
                    id,
                    identifier: name.clone(),
                }))
            }
        };
        let idx = self.insert_binding(Key::Definition(ShortIdentifier::new(name)), binding);
        self.scopes.add_parameter_to_current_static(name, None);
        self.bind_name(&name.id, idx, FlowStyle::Other);
    }

    pub(crate) fn bind_function_param(
        &mut self,
        target: AnnotationTarget,
        x: &Parameter,
        undecorated_idx: Idx<KeyUndecoratedFunction>,
        class_key: Option<Idx<KeyClass>>,
        is_variadic: bool,
        override_func: Option<Idx<KeyUndecoratedFunction>>,
        ignore_annotation: bool,
    ) {
        let name = x.name();
        let allow_unused = name.id.as_str().starts_with('_')
            || matches!(name.id.as_str(), "self" | "cls")
            || is_variadic;
        let annot = if ignore_annotation {
            None
        } else {
            x.annotation().map(|x| {
                self.insert_binding(
                    KeyAnnotation::Annotation(ShortIdentifier::new(name)),
                    BindingAnnotation::AnnotateExpr(
                        target.clone(),
                        x.clone(),
                        class_key,
                        override_func,
                    ),
                )
            })
        };
        // `bind_docstring_param_types` binds the docstring type under the key that an explicit
        // annotation would use, so only an unannotated parameter can find one here.
        let docstring_annot = if annot.is_none() && !ignore_annotation {
            self.promised_idx(&KeyAnnotation::Annotation(ShortIdentifier::new(name)))
        } else {
            None
        };
        let key = self.insert_binding(
            Key::Definition(ShortIdentifier::new(name)),
            Binding::FunctionParameter(Box::new(match annot {
                Some(annot) => FunctionParameter::Annotated(annot),
                None => FunctionParameter::Unannotated(
                    undecorated_idx,
                    target,
                    name.id.clone(),
                    docstring_annot,
                ),
            })),
        );
        self.scopes.add_parameter_to_current_static(name, annot);
        self.scopes.register_parameter(name, allow_unused);
        self.bind_name(&name.id, key, FlowStyle::Other);
    }
}

/// The legacy-tparams-specific logic is in a second impl because that lets us define it
/// just under where the key data structures live.
impl<'a> BindingsBuilder<'a> {
    /// Whether the narrow `idx` comes only from tests such as `isinstance` or `is not None`: such a
    /// narrow holds wherever a nested function reads the name, as long as the name is not
    /// reassigned. The narrow must reach a test on every path back to the name's value, through
    /// forwards, merges of narrows (whose branches each carry the merge's base unchanged or are
    /// such narrows themselves) and the values that reach a loop's head. Below a test, no write
    /// to an attribute or subscript of the name, nor a `del` or a `finally` that clears its
    /// narrows, may lie on any path to the value: through forwards, the bases of narrows, every
    /// branch of a merge and the base of a merge of narrows, and the values that reach a loop's
    /// head. Writes narrow the name too, but a nested function may run after the attribute
    /// changes. A binding not created yet, such as the head of a loop still being bound, does not
    /// qualify; a cycle does.
    fn narrows_by_type_guards(&self, idx: Idx<Key>) -> bool {
        // `true` for a binding that must be a narrow from a test, `false` for one below a test.
        let mut visited = SmallSet::new();
        let mut pending = vec![(idx, true)];
        while let Some((idx, test)) = pending.pop() {
            if !visited.insert((idx, test)) {
                continue;
            }
            match self.idx_to_binding(idx) {
                None
                | Some(
                    Binding::AssignToAttribute(_)
                    | Binding::AssignToSubscript(_)
                    | Binding::Delete(_)
                    | Binding::ClearFacets(_),
                ) => return false,
                Some(binding) if let Some(next) = binding.forward_target() => {
                    pending.push((next, test))
                }
                Some(Binding::Narrow(base, ..)) => pending.push((*base, false)),
                Some(Binding::Phi(JoinStyle::NarrowOf(base), branches, _)) => {
                    pending.push((*base, false));
                    // A branch carries the base unchanged if it is the base, or the base gated.
                    let carries_base = |key: Idx<Key>| {
                        key == *base
                            || matches!(
                                self.idx_to_binding(key),
                                Some(Binding::Gated(x)) if x.1 == *base
                            )
                    };
                    pending.extend(
                        branches
                            .iter()
                            .filter(|branch| !test || !carries_base(branch.value_key))
                            .map(|branch| (branch.value_key, test)),
                    );
                }
                Some(Binding::Gated(x)) => pending.push((x.1, test)),
                Some(Binding::Phi(_, branches, _)) if !test => {
                    pending.extend(branches.iter().map(|branch| (branch.value_key, false)));
                }
                Some(Binding::LoopPhi(phi)) => {
                    pending.extend(phi.branches.iter().map(|branch| (*branch, test)));
                }
                Some(_) if test => return false,
                Some(_) => {}
            }
        }
        true
    }

    pub(crate) fn get_original_binding(
        &'a self,
        mut original_idx: Idx<Key>,
    ) -> Option<(Idx<Key>, Option<&'a Binding>)> {
        // Follow Forwards to get to the actual original binding.
        // Short circuit if there are too many forwards - it may mean there's a cycle.
        let mut original_binding = self.idx_to_binding(original_idx);
        let mut gas = Gas::new(100);
        while let Some(binding) = original_binding
            && let Some(fwd_idx) = match binding {
                Binding::Phi(JoinStyle::NarrowOf(fwd_idx), ..) => Some(*fwd_idx),
                binding => binding.forward_target(),
            }
        {
            if gas.stop() {
                return None;
            } else {
                original_idx = fwd_idx;
                original_binding = self.idx_to_binding(original_idx);
            }
        }
        Some((original_idx, original_binding))
    }

    /// Bind the key that decides the legacy type parameters of a definition from the type
    /// expressions in `signature`.
    pub(crate) fn bind_legacy_type_params(
        &mut self,
        name: &Identifier,
        anchor: QuantifiedAnchor,
        has_scoped_tparams: bool,
        signature: LegacyTypeParamsSignature,
    ) -> Idx<KeyLegacyTypeParams> {
        self.insert_binding(
            KeyLegacyTypeParams(ShortIdentifier::new(name)),
            BindingLegacyTypeParams {
                anchor,
                has_scoped_tparams,
                signature,
            },
        )
    }

    /// Record the body of a class or function, unless it is empty.
    pub(crate) fn record_body_scope(
        &mut self,
        body: &[Stmt],
        class: Option<Idx<KeyClass>>,
        legacy_tparams: Option<Idx<KeyLegacyTypeParams>>,
    ) {
        if let (Some(first), Some(last)) = (body.first(), body.last()) {
            let range = first.range().cover(last.range());
            let scopes = &self.body_scopes;
            debug_assert!(
                scopes
                    .last()
                    .is_none_or(|scope| scope.range.start() <= range.start()),
                "bodies are recorded in source order"
            );
            let parent = iter::successors(scopes.len().checked_sub(1), |i| {
                scopes[*i].parent.map(|p| p as usize)
            })
            .find(|i| scopes[*i].range.contains_range(range))
            .map(|i| i as u32);
            self.body_scopes.push(BodyScope {
                range,
                class,
                legacy_tparams,
                parent,
            });
        }
    }

    /// Record the signature of a definition that may have legacy type parameters.
    pub(crate) fn record_signature_scope(
        &mut self,
        range: TextRange,
        legacy_tparams: Idx<KeyLegacyTypeParams>,
        parameters: bool,
    ) {
        self.signature_scopes.push(SignatureScope {
            range,
            legacy_tparams,
            parameters,
        });
    }

    /// The path of the next definition named `name` in the current scope, and which of the
    /// definitions with that name in the scope it is. Every class, function and lambda gets its
    /// path before its body is bound, so the definitions in the body extend it.
    pub(crate) fn def_path(&mut self, name: &Identifier) -> (DefPath, u32) {
        let scope = self
            .scopes
            .enclosing_definition()
            .map_or(DefPath::top_level(), |name| {
                self.def_paths
                    .get(name)
                    .expect("a class, function or lambda gets its path before its body is bound")
                    .0
            });
        self.def_paths.next(scope, name)
    }

    /// Record the declaration of the PEP 695 type parameter `name` of the definition whose name is
    /// at `owner_name`, which declares `kind`. The parameter's path extends the definition's path, and the parameters are
    /// bound before the definition's body, so they come first among the definitions with their
    /// names in its scope: definitions outside the owner never change their ids, and definitions
    /// in its body never share them.
    fn type_parameter_declaration(
        &mut self,
        owner_name: TextRange,
        name: &Identifier,
        kind: DeclarationKind,
    ) -> DeclarationId {
        let (owner_path, _) = self.def_paths.get(owner_name).expect(
            "a class, function or type alias gets its path before its type parameters are bound",
        );
        let (path, path_index) = self.def_paths.next(owner_path, name);
        let row = DeclarationRow {
            qname: QName::new(
                name.clone(),
                NestingContext::toplevel(),
                self.module_info.dupe(),
            ),
            path_index,
            kind,
        };
        self.metadata
            .push_declaration(DeclarationId::new(path), row)
    }

    /// Record the definition of the type alias `name` in the current scope and return its id, told
    /// apart from the earlier type aliases of the module with the same hash (see
    /// `TypeAliasIndex::disambiguate`).
    pub(crate) fn type_alias_index(&mut self, name: &Identifier) -> TypeAliasIndex {
        let parent = self.scopes.nesting_context(&self.def_paths);
        let (path, path_index) = self.def_path(name);
        let def = TypeAliasDef {
            qname: QName::new(name.clone(), parent, self.module_info.dupe()),
            path_index,
        };
        self.metadata
            .push_type_alias(TypeAliasIndex::new(path), def)
    }

    /// Record the definition of the function `name` in the current scope, whose enclosing scopes
    /// are `parent`, and return its id, told apart from the earlier functions of the module with
    /// the same hash (see `FuncDefIndex::disambiguate`).
    pub(crate) fn func_def_index(
        &mut self,
        name: &Identifier,
        parent: &NestingContext,
    ) -> FuncDefIndex {
        let (path, index) = self.def_path(name);
        let def = FuncDef {
            qname: QName::new(name.clone(), parent.dupe(), self.module_info.dupe()),
            cls: None,
            path_index: index,
        };
        let id = self.metadata.push_function(FuncDefIndex::new(path), def);
        if let Some(class) = self.scopes.current_class_def_index() {
            self.function_classes.push((id, class));
        }
        id
    }
}

impl BindingsBuilder<'_> {
    /// If this function is decorated as a pytest fixture, record its name and return type key.
    ///
    /// Later phases use this binding-time index to type injected fixture parameters and to power
    /// LSP navigation without reparsing imports or re-resolving pytest decorator aliases.
    pub(crate) fn maybe_record_pytest_fixture_definition(
        &mut self,
        def: &StmtFunctionDef,
        class_key: Option<Idx<KeyClass>>,
    ) {
        let Some(pytest_info) = self.pytest_info.as_mut() else {
            return;
        };
        if !is_pytest_fixture_function(def, pytest_info.aliases()) {
            return;
        }
        pytest_info.add_fixture_definition(
            def.name.id.clone(),
            ShortIdentifier::new(&def.name),
            class_key,
        );
    }
}

#[cfg(test)]
mod initialization_tests {
    use pyrefly_graph::index::Idx;

    use crate::binding::bindings::InitializationStatus;
    use crate::binding::bindings::UnsetNodes;
    use crate::binding::expr::Usage;

    fn is_initialized(
        unset_nodes: &UnsetNodes,
        status: &InitializationStatus,
        never: &[usize],
    ) -> bool {
        status.is_initialized(|latest| {
            unset_nodes.some_path_continues(latest, |key| never.contains(&key.idx()))
        })
    }

    // Binding a narrow looks up the name it narrows. The lookup is not a read, so it must not
    // check the name's initialization, which would also mark the name initialized.
    #[test]
    fn test_narrow_lookup_does_not_check_initialization() {
        assert!(!Usage::Narrow.checks_initialization());
        assert!(Usage::Inspection.checks_initialization());
    }

    #[test]
    fn test_attribute_initialization_merge_without_deferral() {
        let mut nodes = UnsetNodes::default();
        let initialized = InitializationStatus::Initialized;
        assert!(matches!(
            InitializationStatus::merge(&mut nodes, [(Some(&initialized), None)]),
            InitializationStatus::Initialized
        ));
        assert!(matches!(
            InitializationStatus::merge(&mut nodes, [(Some(&initialized), None), (None, None)]),
            InitializationStatus::PossiblyUninitialized
        ));
    }

    // Paths that share their earlier merges share one node per merge, so the state stays one
    // node and every key on the path is still checked exactly.
    #[test]
    fn test_attribute_initialization_merge_is_exact_through_many_joins() {
        let mut nodes = UnsetNodes::default();
        let mut status = InitializationStatus::merge(&mut nodes, [(None, Some(Idx::new(0)))]);
        for join in 0..1000 {
            status = InitializationStatus::merge(
                &mut nodes,
                [
                    (Some(&status), Some(Idx::new(2 * join + 1))),
                    (Some(&status), Some(Idx::new(2 * join + 2))),
                ],
            );
            let InitializationStatus::Deferred(latest) = &status else {
                panic!("conditional paths must remain deferred");
            };
            assert_eq!(latest.len(), 1);
        }
        assert!(!is_initialized(&nodes, &status, &[]));
        assert!(
            is_initialized(&nodes, &status, &[0]),
            "the start is cut off"
        );
        assert!(
            is_initialized(&nodes, &status, &[1001, 1002]),
            "both flows of one join are cut off"
        );
        assert!(
            !is_initialized(&nodes, &status, &[1001]),
            "one flow of a join still continues"
        );
    }

    #[test]
    fn test_attribute_initialization_merge_keeps_flows_apart() {
        let mut nodes = UnsetNodes::default();
        let first = InitializationStatus::merge(&mut nodes, [(None, Some(Idx::new(0)))]);
        let second = InitializationStatus::merge(&mut nodes, [(None, Some(Idx::new(1)))]);
        let merged = InitializationStatus::merge(
            &mut nodes,
            [
                (Some(&first), Some(Idx::new(2))),
                (Some(&second), Some(Idx::new(3))),
            ],
        );
        assert!(is_initialized(&nodes, &merged, &[0, 3]));
        assert!(is_initialized(&nodes, &merged, &[2, 1]));
        assert!(
            !is_initialized(&nodes, &merged, &[0, 2]),
            "the second start continues through its own flow"
        );

        // A flow without a key reaches the merge, so only earlier keys can cut its paths off.
        let passed = InitializationStatus::merge(&mut nodes, [(Some(&first), None)]);
        assert!(is_initialized(&nodes, &passed, &[0]));
        assert!(!is_initialized(&nodes, &passed, &[]));
    }
}
