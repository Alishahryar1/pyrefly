/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

mod flow;

use std::borrow::Cow;
use std::cmp::Reverse;
use std::cmp::max;
use std::fmt::Debug;
use std::iter;
use std::mem;
use std::mem::Discriminant;
use std::num::NonZeroU32;
use std::slice;

use itertools::Either;
use itertools::Itertools;
use parse_display::Display;
use pyrefly_graph::index::Idx;
use pyrefly_python::ast::Ast;
use pyrefly_python::dunder;
use pyrefly_python::module::Module;
use pyrefly_python::module_name::ModuleName;
use pyrefly_python::nesting_context::NestingContext;
use pyrefly_python::short_identifier::ShortIdentifier;
use pyrefly_python::sys_info::SysInfo;
use pyrefly_types::class::ClassDefId;
use pyrefly_types::type_info::JoinStyle;
use pyrefly_util::suggest::Candidate;
use pyrefly_util::suggest::Search;
use pyrefly_util::suggest::char_mask;
use ruff_python_ast::AtomicNodeIndex;
use ruff_python_ast::BoolOp;
use ruff_python_ast::Expr;
use ruff_python_ast::ExprAttribute;
use ruff_python_ast::ExprBoolOp;
use ruff_python_ast::ExprContext;
use ruff_python_ast::ExprName;
use ruff_python_ast::ExprUnaryOp;
use ruff_python_ast::ExprYield;
use ruff_python_ast::ExprYieldFrom;
use ruff_python_ast::Identifier;
use ruff_python_ast::Parameters;
use ruff_python_ast::Stmt;
use ruff_python_ast::StmtReturn;
use ruff_python_ast::UnaryOp;
use ruff_python_ast::comparable::ComparableExpr;
use ruff_python_ast::name::Name;
use ruff_python_ast::visitor::Visitor;
use ruff_python_ast::visitor::walk_stmt;
use ruff_text_size::Ranged;
use ruff_text_size::TextRange;
use ruff_text_size::TextSize;
use starlark_map::Hashed;
use starlark_map::small_map::Entry;
use starlark_map::small_map::SmallMap;
use starlark_map::small_set::SmallSet;
use thin_vec::ThinVec;
use vec1::Vec1;

use crate::binding::binding::Binding;
use crate::binding::binding::BranchInfo;
use crate::binding::binding::ClassFieldDefinition;
use crate::binding::binding::ExprOrBinding;
use crate::binding::binding::IsAsync;
use crate::binding::binding::Key;
use crate::binding::binding::KeyAbstractClassCheck;
use crate::binding::binding::KeyAnnotation;
use crate::binding::binding::KeyClass;
use crate::binding::binding::KeyClassBaseType;
use crate::binding::binding::KeyClassChecks;
use crate::binding::binding::KeyClassDisjointBase;
use crate::binding::binding::KeyClassMetadata;
use crate::binding::binding::KeyClassMro;
use crate::binding::binding::KeyClassSynthesizedFields;
use crate::binding::binding::KeyDecoratedFunction;
use crate::binding::binding::KeyVariance;
use crate::binding::binding::KeyYield;
use crate::binding::binding::KeyYieldFrom;
use crate::binding::binding::Label;
use crate::binding::binding::LabelId;
use crate::binding::binding::LabelPath;
use crate::binding::binding::LoopPhi;
use crate::binding::binding::ManagerExits;
use crate::binding::binding::MethodSelfKind;
use crate::binding::binding::MethodThatSetsAttr;
use crate::binding::binding::NNModuleRegistration;
use crate::binding::binding::NNModuleRegistrationKind;
use crate::binding::binding::NNModuleRegistrations;
use crate::binding::binding::NarrowUseLocation;
use crate::binding::binding::SuppressedException;
use crate::binding::binding::WrittenFacetsId;
use crate::binding::bindings::BindingTable;
use crate::binding::bindings::BindingsBuilder;
use crate::binding::bindings::CurrentIdx;
use crate::binding::bindings::InitializationStatus;
use crate::binding::bindings::InitializedInClass;
use crate::binding::bindings::UnsetNodeId;
use crate::binding::bindings::UnsetNodes;
use crate::binding::classmethod::ClassmethodReceiverState;
use crate::binding::def_paths::DefPaths;
use crate::binding::expr::Evaluation;
use crate::binding::expr::Usage;
use crate::binding::function::SelfAssignments;
use crate::binding::narrow::AtomicNarrowOp;
use crate::binding::narrow::ExcludedNonePair;
use crate::binding::narrow::ExcludedNonePairs;
use crate::binding::narrow::NarrowOp;
use crate::binding::narrow::NarrowOps;
use crate::binding::raises::Op;
use crate::binding::raises::Raise;
use crate::binding::raises::raise_flags;
use crate::binding::scope::flow::Delta;
use crate::binding::scope::flow::Mark;
use crate::binding::scope::flow::NameId;
use crate::binding::scope::flow::PathFacts;
use crate::binding::scope::flow::RaiseKind;
use crate::binding::scope::flow::RaisePoint;
use crate::binding::scope::flow::ScopeFlow;
use crate::binding::stmt::LoopNames;
use crate::export::definitions::Definition;
use crate::export::definitions::DefinitionSites;
use crate::export::definitions::DefinitionStyle;
use crate::export::definitions::Definitions;
use crate::export::definitions::MutableCaptureKind;
use crate::export::exports::LookupExport;
use crate::export::special::SpecialExport;

/// The result of looking up a name in the current scope stack for a read
/// operation.
#[derive(Debug)]
pub(crate) enum NameReadInfo {
    /// A normal key bound in the current flow. The key is always already in the bindings table.
    ///
    /// I may be "possibly uninitialized", meaning there is some upstream branching control
    /// flow such that I am not defined in at least one branch.
    Flow {
        idx: FlowIdx,
        /// The most recent value binding, before any flow narrowing.
        value_idx: Option<FlowIdx>,
        initialized: InitializationStatus,
    },
    /// The name is an anywhere-style lookup. If it came from a non-barrier scope
    /// relative to the current one, this means it is uninitialized; otherwise we
    /// assume delayed evaluation (e.g. inside a function you may call functions defined
    /// below it) and treat the read as initialized.
    Anywhere {
        key: Key,
        initialized: InitializationStatus,
        is_module_scope: bool,
        /// Whether the name is a member of an enclosing class. Only a postponed read finds a
        /// class member this way.
        is_class_scope: bool,
        implicit_import_module: Option<ModuleName>,
    },
    /// No such name is defined in the current scope stack, but it resolves to an implicit import
    /// of a builtin defined by `module` (e.g. `len` from `builtins`). The binding has not been
    /// materialized yet; a caller that wants to use it must do so explicitly (see
    /// `BindingsBuilder::materialize_implicit_import`). Callers that only care about
    /// lexically-defined names should treat this the same as `NotFound`.
    ImplicitImport { module: ModuleName },
    /// No such name is defined in the current scope stack, and it is not a builtin.
    NotFound,
}

/// The modules consulted, in priority order, when a name is absent from lexical scope.
///
/// The user-provided `__builtins__` (extra builtins) shadows the stdlib `builtins`,
/// matching the rule "user customization overrides the default". The `builtins` module
/// itself has no fallback (it defines the builtins), and a module never falls back to
/// itself. This is the single source of truth for builtin-fallback precedence; every
/// site that resolves an implicit builtin (name resolution, special-export detection,
/// explicit global capture, and did-you-mean suggestions) must consult it so they agree
/// by construction.
pub(crate) fn fallback_builtin_modules(
    current_module: ModuleName,
) -> impl Iterator<Item = ModuleName> {
    let has_fallback = current_module != ModuleName::builtins();
    [ModuleName::extra_builtins(), ModuleName::builtins()]
        .into_iter()
        .filter(move |module| has_fallback && *module != current_module)
}

/// The builtin module, if any, that defines `name` as a fallback for the module
/// `current_module`. Follows `fallback_builtin_modules` precedence.
pub(crate) fn builtin_module_for_name(
    lookup: &dyn LookupExport,
    current_module: ModuleName,
    name: &Name,
) -> Option<ModuleName> {
    fallback_builtin_modules(current_module).find(|module| {
        lookup
            .get_wildcard(*module)
            .is_some_and(|wildcard| wildcard.contains(name))
    })
}

/// The result of a successful lookup of a name for a write operation.
#[derive(Debug)]
pub(crate) struct NameWriteInfo {
    /// The annotation associated with this name in the current scope stack, if
    /// any. Used both for contextual typing and because write operations must
    /// have values assignable to the annotated type.
    pub(crate) annotation: Option<Idx<KeyAnnotation>>,
    /// If this name has multiple assignments - in which case we need to create an
    /// `Anywhere` binding and record each assignment in it's Phi binding - this is
    /// the text range used for the `Anywhere`.
    ///
    /// If this name only has one assignment, we will skip the `Anywhere` as
    /// an optimization, and this field will be `None`.
    pub(crate) anywhere_range: Option<TextRange>,
}

#[derive(Clone, Debug)]
pub(crate) enum MutableCaptureError {
    /// We can't find the name at all
    NotFound,
    /// We expected the name to be in an enclosing, non-global scope, but it's not
    NonlocalScope,
    /// This variable was assigned before the nonlocal declaration
    AssignedBeforeNonlocal,
    /// This variable was assigned before the global declaration
    AssignedBeforeGlobal,
}

impl MutableCaptureError {
    pub(crate) fn message(&self, name: &Identifier) -> String {
        match self {
            Self::NotFound => format!("Could not find name `{name}`"),
            Self::NonlocalScope => {
                format!("Found `{name}`, but it is coming from the global scope")
            }
            Self::AssignedBeforeNonlocal => {
                format!(
                    "`{name}` was assigned in the current scope before the nonlocal declaration"
                )
            }
            Self::AssignedBeforeGlobal => {
                format!("`{name}` was assigned in the current scope before the global declaration")
            }
        }
    }
}

/// Value and narrow information for a captured variable from an outer scope.
/// Returned by `Scopes::outer_capture_info`.
#[derive(Default)]
pub(crate) struct OuterCaptureInfo {
    /// The flow value idx from the nearest enclosing local scope, if the
    /// variable is not reassigned after the function definition.
    pub(crate) value_idx: Option<FlowIdx>,
    /// The narrow idx, if the outer scope has an active type-guard narrow
    /// and the variable is not reassigned after the function definition.
    pub(crate) narrow_idx: Option<FlowIdx>,
    /// The variable's value (without narrows) in the nearest enclosing scope that has one, at the
    /// function definition, whether or not the variable is reassigned after it.
    pub(crate) def_value: Option<FlowIdx>,
    /// Whether the variable is assigned in that scope after the function definition.
    pub(crate) reassigned_after: bool,
}

/// A name defined in a module, which needs to be convertible to an export.
#[derive(Debug)]
pub(crate) enum Exportable {
    /// The typical case: this name has key `Key` in the flow at the end of
    /// the module, and may or may not be annotated.
    Initialized(Idx<Key>, Option<Idx<KeyAnnotation>>),
    /// This case occurs if a name is missing from the flow at the end of the
    /// module - for example it might be a name defined only in a branch that
    /// raises.
    ///
    /// We still need export behavior to be well-defined so we use an
    /// anywhere-style lookup for this case.
    Uninitialized(Key),
}

/// Many names may map to the same TextRange (e.g. from foo import *).
/// But no other static will point at the same TextRange.
#[derive(Default, Clone, Debug)]
struct Static(SmallMap<Name, StaticInfo>);

#[derive(Clone, Debug)]
struct StaticInfo {
    range: TextRange,
    style: StaticStyle,
    /// The range of the textually first definition of this name. `range` follows the preferred
    /// definition style instead, so it is not the first definition when a name has definitions
    /// of different kinds, like a `def` and an assignment.
    first_range: TextRange,
    /// The range of the textually last assignment to this name. Used to check
    /// whether a captured variable is reassigned after a nested function definition.
    last_range: TextRange,
    /// What the "did you mean" search needs in order to reject this name
    /// without reading it: its length in characters and its
    /// [`char_mask`](pyrefly_util::suggest::char_mask). Recorded here because
    /// that search scans every name in scope once per unresolved name, so
    /// computing either at the point of use would repeat it thousands of times.
    /// Both fit in padding `StaticInfo` already had, so they cost nothing.
    char_len: u32,
    char_mask: u32,
    /// Whether the definition sites bind a value.
    sites: DefinitionSites,
}

#[derive(Clone, Debug)]
enum StaticStyle {
    /// I have multiple definitions, lookups should be anywhere-style.
    ///
    /// If I have annotations, this is the first one.
    Anywhere(Option<Idx<KeyAnnotation>>),
    /// I am a mutable capture of a name defined in some enclosing scope.
    MutableCapture(MutableCapture),
    /// I have a single definition, possibly annotated.
    SingleDef(Option<Idx<KeyAnnotation>>),
    /// I am an ImplicitGlobal definition.
    ImplicitGlobal,
    /// I am defined only by delete statements, with no other definitions.
    Delete,
    /// I am either a module import, like `import foo`, or a name defined by a wildcard import
    MergeableImport,
    /// I am an implicit fallback import from `builtins` or `__builtins__`.
    ImplicitImport(ModuleName),
    /// I am a name of the module that the module's own statements do not define, but that a
    /// function or class body declares `global` and binds (see `Definitions::nested_globals`).
    /// Lookups are anywhere-style, and the `Anywhere` joins every value that those bodies bind.
    /// `one_body` says whether only one body binds me.
    NestedGlobal { one_body: bool },
}

/// Information about a mutable capture.
///
/// We track:
/// - The kind of the mutable capture
/// - The original definition, if any was found, otherwise an error from searching
///
/// TODO(stroxler): At the moment, if any actual assignments occur we will
/// get `Multiple` and the annotation will instead come from local code.
#[derive(Clone, Debug)]
struct MutableCapture {
    kind: MutableCaptureKind,
    original: Result<Box<StaticInfo>, MutableCaptureError>,
    /// Is the captured name an enclosing function's local that never has a value (see
    /// `Scope::unbound_locals`)?
    target_never_bound: bool,
}

impl MutableCapture {
    fn annotation(&self) -> Option<Idx<KeyAnnotation>> {
        match &self.original {
            Result::Ok(static_info) => static_info.annotation(),
            Result::Err(_) => None,
        }
    }

    fn key_or_error(
        &self,
        name: &Name,
        kind: MutableCaptureKind,
    ) -> Result<Key, MutableCaptureError> {
        match &self.original {
            Result::Ok(static_info) => {
                if self.kind == kind {
                    Ok(static_info.as_key(name))
                } else {
                    // TODO(stroxler): this error isn't quite right but preserves existing behavior
                    Err(MutableCaptureError::AssignedBeforeNonlocal)
                }
            }
            Result::Err(e) => Err(e.clone()),
        }
    }
}

impl StaticStyle {
    fn annotation(&self) -> Option<Idx<KeyAnnotation>> {
        match self {
            Self::MutableCapture(capture) => capture.annotation(),
            Self::Anywhere(ann) | Self::SingleDef(ann) => *ann,
            Self::Delete
            | Self::ImplicitGlobal
            | Self::MergeableImport
            | Self::ImplicitImport(_)
            | Self::NestedGlobal { .. } => None,
        }
    }

    fn of_definition(
        name: Hashed<&Name>,
        definition: Definition,
        scopes: Option<&Scopes>,
        lookup: &dyn LookupExport,
        current_module: ModuleName,
        get_annotation_idx: &mut impl FnMut(ShortIdentifier) -> Idx<KeyAnnotation>,
    ) -> Self {
        if definition.needs_anywhere {
            Self::Anywhere(definition.annotation().map(get_annotation_idx))
        } else {
            match &definition.style {
                DefinitionStyle::Delete => Self::Delete,
                DefinitionStyle::MutableCapture(kind) => {
                    let (original, target_never_bound) = scopes.map_or(
                        (Result::Err(MutableCaptureError::NotFound), false),
                        |scopes| {
                            scopes.look_up_name_for_mutable_capture(
                                name,
                                *kind,
                                lookup,
                                current_module,
                            )
                        },
                    );
                    Self::MutableCapture(MutableCapture {
                        kind: *kind,
                        original,
                        target_never_bound,
                    })
                }
                DefinitionStyle::Annotated(.., ann) => {
                    Self::SingleDef(Some(get_annotation_idx(*ann)))
                }
                DefinitionStyle::ImplicitGlobal => Self::ImplicitGlobal,
                DefinitionStyle::ImportModule(..) => Self::MergeableImport,
                DefinitionStyle::Unannotated(..)
                | DefinitionStyle::ImportAs(..)
                | DefinitionStyle::ImportModuleAs(..)
                | DefinitionStyle::Import(..)
                | DefinitionStyle::ImportAsEq(..)
                | DefinitionStyle::ImportInvalidRelative => Self::SingleDef(None),
            }
        }
    }
}

impl StaticInfo {
    fn annotation(&self) -> Option<Idx<KeyAnnotation>> {
        self.style.annotation()
    }

    fn as_key(&self, name: &Name) -> Key {
        let short_identifier = || {
            ShortIdentifier::new(&Identifier {
                node_index: AtomicNodeIndex::default(),
                id: name.clone(),
                range: self.range,
            })
        };
        match self.style {
            StaticStyle::Anywhere(..) | StaticStyle::NestedGlobal { .. } => {
                Key::Anywhere(Box::new((name.clone(), self.range)))
            }
            StaticStyle::Delete => Key::Delete(self.range),
            StaticStyle::MutableCapture(..) => Key::MutableCapture(short_identifier()),
            StaticStyle::MergeableImport | StaticStyle::ImplicitImport(_) => {
                Key::Import(Box::new((name.clone(), self.range)))
            }
            StaticStyle::ImplicitGlobal => Key::ImplicitGlobal(Box::new(name.clone())),
            StaticStyle::SingleDef(..) => Key::Definition(short_identifier()),
        }
    }

    fn implicit_import_module(&self) -> Option<ModuleName> {
        match self.style {
            StaticStyle::ImplicitImport(module) => Some(module),
            _ => None,
        }
    }

    fn as_name_write_info(&self) -> NameWriteInfo {
        NameWriteInfo {
            annotation: self.annotation(),
            anywhere_range: match &self.style {
                StaticStyle::Anywhere(..) => Some(self.range),
                // A body that declares a name of the module `global` binds it in the module.
                StaticStyle::MutableCapture(MutableCapture {
                    kind: MutableCaptureKind::Global,
                    original: Ok(original),
                    ..
                }) if matches!(original.style, StaticStyle::NestedGlobal { .. }) => {
                    Some(original.range)
                }
                _ => None,
            },
        }
    }
}
/// ALL_CAPS names preserve their literal types (matching pyright).
pub(crate) fn is_constant_name(name: &Name) -> bool {
    let s = name.as_str();
    !s.is_empty()
        && s.chars().any(|c| c.is_alphabetic())
        && s.chars()
            .all(|c| c.is_uppercase() || c == '_' || c.is_ascii_digit())
}

/// One pass over the name for both values the suggestion search filters on.
///
/// The length saturates so it can stay narrow. A name long enough to saturate is
/// far past any suggestible edit distance, so clamping only ever makes the length
/// filter reject it, which is the right answer.
fn suggestion_keys(name: &Name) -> (u32, u32) {
    let (len, mask) = name.as_str().chars().fold((0u32, 0u32), |(len, mask), c| {
        (len.saturating_add(1), mask | char_mask(c))
    });
    (len, mask)
}

impl Static {
    fn upsert(
        &mut self,
        name: Hashed<Name>,
        range: TextRange,
        style: StaticStyle,
        first_range: TextRange,
        last_range: TextRange,
        sites: DefinitionSites,
    ) {
        // Parse recovery produces empty names, such as a nameless type parameter. The
        // static scope never holds them, because `bind_name` never binds them.
        if name.key().is_empty() {
            return;
        }
        let (char_len, char_mask) = suggestion_keys(name.key());
        match self.0.entry_hashed(name) {
            Entry::Vacant(e) => {
                e.insert(StaticInfo {
                    range,
                    style,
                    first_range,
                    last_range,
                    char_len,
                    char_mask,
                    sites,
                });
            }
            Entry::Occupied(mut e) => {
                let found = e.get_mut();
                // Track the textually first and last definition sites.
                if first_range.start() < found.first_range.start() {
                    found.first_range = first_range;
                }
                if last_range.start() > found.last_range.start() {
                    found.last_range = last_range;
                }
                found.sites = found.sites.merge(sites);
                let annotation = found.annotation().or_else(|| style.annotation());
                // This logic is hit when a name is a parameter
                //
                // We try to handle parameters that are also bound by the body in the same way that `Definitions`
                // would have handled an assignment that preceded all other definitions:
                // - A parameter that only gets deleted is similar to a single-assignment name.
                // - A mutable capture that is also a parameter is illegal, but for consistency
                //   we treat it like a mutable capture.
                match &style {
                    StaticStyle::Delete => {}
                    StaticStyle::MutableCapture(..) => {
                        found.style = style;
                        found.range = range;
                    }
                    _ => {
                        found.style = StaticStyle::Anywhere(annotation);
                    }
                }
            }
        }
    }

    /// Populate static definitions from a list of statements.
    /// Returns the set of implicit captures (names read but not locally defined),
    /// the fallback builtins shadowed by module definitions, the set of all Final
    /// names, Final string values, and the last statement containing finally or a class scope.
    ///
    /// For a function body, `unreachable_locals` collects the names that only the suites
    /// this configuration rules out bind, with the range of a definition and whether they never
    /// have a value: they are local, but have no binding, and unless a nested function declares
    /// them `nonlocal`, nothing ever gives them a value, so a read reports them as uninitialized.
    fn stmts(
        &mut self,
        x: &[Stmt],
        module_info: &Module,
        top_level: bool,
        lookup: &dyn LookupExport,
        sys_info: SysInfo,
        get_annotation_idx: &mut impl FnMut(ShortIdentifier) -> Idx<KeyAnnotation>,
        scopes: Option<&Scopes>,
        unreachable_locals: Option<&mut Vec<(Name, TextRange, bool)>>,
    ) -> (
        SmallSet<Name>,
        SmallMap<Name, ModuleName>,
        SmallSet<Name>,
        SmallMap<Name, String>,
        Option<TextRange>,
    ) {
        // Only a function body that runs has locals that only ruled-out code binds.
        let mut d = if unreachable_locals.is_some() && !module_info.path().is_interface() {
            Definitions::new_function_body(
                x,
                module_info.name(),
                module_info.path().is_init(),
                sys_info,
            )
        } else {
            Definitions::new(
                x,
                module_info.name(),
                module_info.path().is_init(),
                top_level,
                sys_info,
            )
        };
        if top_level {
            d.inject_implicit_globals();
        }

        let mut implicit_captures = d.implicit_captures();
        let mut shadowed_implicit_builtins = SmallMap::new();

        let mut all_wildcards = Vec::with_capacity(d.import_all.len());
        for (m, range) in d.import_all {
            if let Some(wildcards) = lookup.get_wildcard(m) {
                all_wildcards.push((m, range, wildcards))
            }
        }

        // Try and avoid rehashing while we insert, with a little bit of spare space
        let capacity_guess =
            d.definitions.len() + all_wildcards.iter().map(|x| x.2.len()).sum::<usize>();
        self.0.reserve(((capacity_guess * 5) / 4) + 25);

        for (name, definition) in d.definitions.into_iter_hashed() {
            if top_level
                && let Some(module) =
                    builtin_module_for_name(lookup, module_info.name(), name.key())
            {
                shadowed_implicit_builtins.insert(name.key().clone(), module);
            }
            // Note that this really is an upsert: there might already be a parameter of the
            // same name in this scope.
            let range = definition.range;
            let first_range = definition.first_range;
            let last_range = definition.last_range;
            let sites = definition.sites;
            let style = StaticStyle::of_definition(
                name.as_ref(),
                definition,
                scopes,
                lookup,
                module_info.name(),
                get_annotation_idx,
            );
            self.upsert(name, range, style, first_range, last_range, sites);
        }
        if let Some(unreachable_locals) = unreachable_locals
            && let Some(ruled_out) = d.ruled_out
            && !ruled_out.unreachable_names.is_empty()
        {
            // A nested function that declares the name `nonlocal` and binds it may give it a
            // value.
            let nonlocal_names = nested_nonlocal_writes(x, module_info, sys_info);
            for (name, range) in ruled_out.unreachable_names {
                let name = Hashed::new(name);
                // A parameter or a reachable definition already makes the name local.
                if self.0.get_hashed(name.as_ref()).is_some() {
                    continue;
                }
                implicit_captures.shift_remove(name.key());
                let never_bound = !nonlocal_names.contains(name.key());
                unreachable_locals.push((name.key().clone(), range, never_bound));
                self.upsert(
                    name,
                    range,
                    StaticStyle::SingleDef(None),
                    range,
                    range,
                    DefinitionSites::NoValue,
                );
            }
        }
        for (module, range, wildcard) in all_wildcards {
            // Builtins are a fallback, so they should never shadow an existing definition.
            let skip_existing =
                module == ModuleName::builtins() || module == ModuleName::extra_builtins();
            for name in wildcard.iter_hashed() {
                // TODO: semantics of import * and global var with same name
                if skip_existing && self.0.get_hashed(name).is_some() {
                    continue;
                }
                self.upsert(
                    name.cloned(),
                    range,
                    StaticStyle::MergeableImport,
                    range,
                    range,
                    DefinitionSites::SomeValue,
                )
            }
        }
        if top_level {
            for (name, (range, one_body)) in Definitions::nested_globals(
                x,
                module_info.name(),
                module_info.path().is_init(),
                sys_info,
            ) {
                // A builtin needs no definition to exist.
                if !self.0.contains_key(&name)
                    && builtin_module_for_name(lookup, module_info.name(), &name).is_none()
                {
                    self.upsert(
                        Hashed::new(name),
                        range,
                        StaticStyle::NestedGlobal { one_body },
                        range,
                        range,
                        DefinitionSites::SomeValue,
                    );
                }
            }
        }
        let final_names = d.final_names.keys().cloned().collect();
        let final_string_values = d
            .final_names
            .into_iter()
            .filter_map(|(name, final_name)| final_name.string_value.map(|v| (name, v)))
            .collect();
        (
            implicit_captures,
            shadowed_implicit_builtins,
            final_names,
            final_string_values,
            d.last_finally_or_class,
        )
    }

    fn expr_lvalue(&mut self, x: &Expr) {
        let mut add = |name: &ExprName| {
            self.upsert(
                Hashed::new(name.id.clone()),
                name.range,
                StaticStyle::SingleDef(None),
                name.range,
                name.range,
                DefinitionSites::SomeValue,
            )
        };
        Ast::expr_lvalue(x, &mut add);
    }
}

/// The names of `body`'s scope that a function or a class nested in it may give a value: those it
/// declares `nonlocal` and binds, directly or through a scope nested in it.
fn nested_nonlocal_writes(
    body: &[Stmt],
    module_info: &Module,
    sys_info: SysInfo,
) -> SmallSet<Name> {
    /// The bodies of the functions and classes nested directly in a body, with the parameters
    /// of each function.
    #[derive(Default)]
    struct ScopeFinder<'a> {
        scopes: Vec<(&'a [Stmt], Option<&'a Parameters>)>,
    }
    impl<'a> Visitor<'a> for ScopeFinder<'a> {
        fn visit_stmt(&mut self, stmt: &'a Stmt) {
            match stmt {
                Stmt::FunctionDef(x) => self.scopes.push((&x.body, Some(&x.parameters))),
                Stmt::ClassDef(x) => self.scopes.push((&x.body, None)),
                _ => walk_stmt(self, stmt),
            }
        }

        // Only a statement declares a name `nonlocal`.
        fn visit_expr(&mut self, _: &'a Expr) {}
    }
    let mut finder = ScopeFinder::default();
    finder.visit_body(body);
    let mut writes = SmallSet::new();
    for (scope_body, parameters) in finder.scopes {
        // A body's declarations include those in the suites the configuration rules out, and a
        // function's locals include the names that only such a suite binds.
        let Definitions {
            definitions,
            ruled_out,
            ..
        } = if parameters.is_some() {
            Definitions::new_function_body(
                scope_body,
                module_info.name(),
                module_info.path().is_init(),
                sys_info,
            )
        } else {
            Definitions::new(
                scope_body,
                module_info.name(),
                module_info.path().is_init(),
                false,
                sys_info,
            )
        };
        let declares_nonlocal = |name: &Name| {
            definitions.get(name).is_some_and(|definition| {
                matches!(
                    definition.style,
                    DefinitionStyle::MutableCapture(MutableCaptureKind::Nonlocal)
                )
            })
        };
        writes.extend(
            definitions
                .iter()
                .filter(|(name, definition)| {
                    declares_nonlocal(name) && definition.sites.binds_value()
                })
                .map(|(name, _)| name.clone()),
        );
        // A deeper `nonlocal` declaration refers to this scope's name if this scope is a function
        // that has the name as a local; a class scope is skipped.
        writes.extend(
            nested_nonlocal_writes(scope_body, module_info, sys_info)
                .into_iter()
                .filter(|name| {
                    parameters.is_none_or(|parameters| {
                        !parameters.includes(name.as_str())
                            && (declares_nonlocal(name)
                                || !(definitions.contains_key(name)
                                    || ruled_out.as_ref().is_some_and(|ruled_out| {
                                        ruled_out.unreachable_names.contains_key(name)
                                    })))
                    })
                }),
        );
    }
    writes
}

/// How control flow left a point in the program. Only an exception can be swallowed
/// by an enclosing `with`: `__exit__` also runs for `return`/`break`/`continue`, but
/// its return value is ignored, so those always leave the `with`.
#[derive(Copy, Clone, Debug)]
pub(crate) enum TerminationKind {
    /// A `raise`, or a call that raises (e.g. `sys.exit()`).
    Raise,
    /// A `return`, `break`, or `continue`.
    Jump,
    /// A statically-failing test, e.g. `assert sys.version_info >= (3, 12)`. It
    /// raises, but the code after it runs in other environments, so it is not
    /// unreachable in all cases.
    StaticTest,
}

impl TerminationKind {
    fn raises(self) -> bool {
        matches!(self, Self::Raise | Self::StaticTest)
    }
}

/// Bound names can accumulate long chains of narrows, such as the writes to the items of a huge
/// literal dictionary, and of merges of them. Each narrow's answer starts from the one before, and
/// each merge's from its branches, so solving the end of a chain first recurses through the whole
/// chain, which can overflow the stack.
///
/// Once solving a name's entry may recurse through this many narrows and merges, the binder
/// inserts a checkpoint (`Binding::FlowCheckpoint`) after the name's next narrow, which lookups see
/// instead of the narrow. A checkpoint names the checkpoints that the paths back from it reach
/// first, and solving it solves those first, in a loop, so no narrow is lost. Within an
/// uninterrupted chain, solving an entry can recurse through the tail up to its nearest
/// checkpoint, and through one more stretch while solving an earlier checkpoint. A gate
/// (`Binding::Gated`) cuts the chain: no work behind it is scheduled until the gate opens, so the
/// bound applies on each side separately. A checkpoint that the current iteration of an SCC has
/// already started is left to the cycle solver.
const MAX_FLOW_NARROW_DEPTH: usize = 100;

/// How deep a loop's back edge is searched through nested merges for the loop-head phi.
const MAX_BACK_EDGE_MERGE_DEPTH: usize = 4;

/// The narrows and merges that solving a name's entry may recurse through, back to the binding
/// of its value or to the checkpoints that the paths back from it reach first (see
/// `MAX_FLOW_NARROW_DEPTH`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct NarrowChain {
    /// How many narrows and merges the longest of those paths goes through.
    depth: usize,
    /// The checkpoints that those paths reach first.
    checkpoints: ThinVec<Idx<Key>>,
}

impl NarrowChain {
    /// A join is one step past its deepest branch and depends on each branch's checkpoints.
    fn include_branch(&mut self, branch: &Self) {
        self.depth = self.depth.max(branch.depth + 1);
        for checkpoint in &branch.checkpoints {
            if !self.checkpoints.contains(checkpoint) {
                self.checkpoints.push(*checkpoint);
            }
        }
    }
}

/// Flow information about a name. At least one of `narrow` and `value` will always
/// be non-None (although in some cases the value may have FlowStyle::Uninitialized,
/// meaning we track a type but are aware that the name is not bound at this point,
/// e.g. after a `del`)
#[derive(Debug, Clone, PartialEq)]
struct FlowInfo {
    /// The most recent value bound to this name, if any.
    value: Option<FlowValue>,
    /// The most recent narrow for this name, if any. Always set to `None` when
    /// `value` is re-bound.
    narrow: Option<FlowNarrow>,
    /// The consecutive narrows since the last value assignment or merge.
    chain: NarrowChain,
    /// An idx used to wrap loop Phi with our guess at the type above the loop.
    /// - Always set to our current inferred type when a flow info is created
    /// - Updated whenever we update the inferred type outside of all loops, but not inside
    loop_prior: FlowIdx,
    /// The newest write to an attribute or item of the value on this path since the value was
    /// bound, if any (see `FacetWrites`).
    facet_writes: Option<FacetWriteId>,
}

/// An assignment to an attribute or item of a name's value, or a `del` of one: the binding of the
/// write, and the write before it on the same path since the value was bound.
#[derive(Debug, Clone)]
struct FacetWrite {
    write: Idx<Key>,
    older: Option<FacetWriteId>,
}

/// A write in `FacetWrites`, by its position plus one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FacetWriteId(NonZeroU32);

/// The writes to the attributes and items of the module's names, which only grow. The writes on a
/// path since a name's value was bound are a list, newest first, which the name's entries on the
/// path share. A path continues the list at its start, so the writes a branch made since its
/// merge's base are the ones in front of the base's list.
#[derive(Debug, Clone, Default)]
struct FacetWrites(Vec<FacetWrite>);

impl FacetWrites {
    fn push(&mut self, write: Idx<Key>, older: Option<FacetWriteId>) -> FacetWriteId {
        self.0.push(FacetWrite { write, older });
        FacetWriteId(NonZeroU32::new(self.0.len() as u32).expect("the list has a write"))
    }

    fn get(&self, id: FacetWriteId) -> &FacetWrite {
        &self.0[id.0.get() as usize - 1]
    }

    /// The list `older` continued with `writes`.
    fn extend(
        &mut self,
        older: Option<FacetWriteId>,
        writes: impl IntoIterator<Item = Idx<Key>>,
    ) -> Option<FacetWriteId> {
        writes
            .into_iter()
            .fold(older, |older, write| Some(self.push(write, older)))
    }

    /// The writes from `newest` back to `base`, which `newest` continues, newest first.
    fn since(
        &self,
        newest: Option<FacetWriteId>,
        base: Option<FacetWriteId>,
    ) -> impl Iterator<Item = Idx<Key>> + '_ {
        iter::successors(newest, |id| self.get(*id).older)
            .take_while(move |id| Some(*id) != base)
            .map(|id| self.get(id).write)
    }
}

/// `name` is initialized whenever `test` holds for `guard`, as long as `guard` still has
/// the value `guard_value`.
#[derive(Debug, Clone)]
pub(crate) struct GuardedInitialization {
    guard: Name,
    test: AtomicNarrowOp,
    guard_value: FlowIdx,
    name: Name,
    /// The branch value, if this fact also justifies type narrowing.
    value: Option<GuardedValue>,
    /// Whether a narrow has guaranteed `test` on every path to this point in the flow.
    active: bool,
}

/// A branch value and the guard and merged assignment to which it applies.
#[derive(Debug, Clone, PartialEq)]
struct GuardedValue {
    guard: Idx<Key>,
    value: Idx<Key>,
    merged_value: FlowIdx,
}

/// Assignments selected by a branch, before its siblings have been merged.
pub(crate) struct GuardedBranch {
    guard: Name,
    test: AtomicNarrowOp,
    guard_value: FlowIdx,
    /// The names that the branch initializes, each with the value the branch assigns it, if it
    /// assigns one.
    values: Vec<(Name, Option<Idx<Key>>)>,
}

/// Compares facts regardless of whether they are active. The cheap fields come first, so
/// facts that differ in them never build their tests' keys.
impl PartialEq for GuardedInitialization {
    fn eq(&self, other: &Self) -> bool {
        self.guard == other.guard
            && self.guard_value == other.guard_value
            && self.name == other.name
            && self.test.is_same_value_test(&other.test)
    }
}

impl GuardedInitialization {
    /// What identifies the fact, regardless of whether it is active.
    fn key(&self) -> GuardedInitializationKey<'_> {
        (
            &self.guard,
            self.guard_value,
            &self.name,
            self.test
                .value_test_key()
                .expect("a guarded initialization's test is a value test"),
        )
    }
}

type GuardedInitializationKey<'a> = (
    &'a Name,
    FlowIdx,
    &'a Name,
    (Discriminant<AtomicNarrowOp>, Option<ComparableExpr<'a>>),
);

/// The most recent value for a name. Used in several cases:
/// - Actual runtime assignments
/// - Certain cases where we track a type for unbound locals, such as after a bare
///   annotation like `x: int` or `del x` - these cases use `FlowStyle::Uninitialized`
/// - Loop recursion bindings in cases where a name was narrowed above a loop; we
///   don't know whether the name might be assigned in the loop so we have to assume
///   so; in that case we use `FlowStyle::LoopRecursion`
///
/// Invariant for the class-bearing style: `idx` is always the most recent
/// binding key for the name (used to look up the current visible value),
/// while `FlowStyle::ClassDef { class_idx, .. }` carries the canonical class
/// identity that future same-scope writes should treat as their implicit
/// receiver. The two idxs may differ: for example, after `class Real: ...`
/// followed by `Real = Dummy`, the value `idx` points at the `Real = Dummy`
/// assignment binding, but `class_idx` still points at the original
/// `class Real` definition so subsequent writes are still checked against it.
/// The `pristine` bit on that style records whether `idx` is still the
/// original class definition (`true`) or a reassignment of the name
/// (`false`).
#[derive(Debug, Clone, PartialEq)]
struct FlowValue {
    idx: FlowIdx,
    style: FlowStyle,
}

/// A loop, whose head every name entering it shares (see `FlowIdx::LoopHead`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct LoopHeadId(u32);

/// The head of a loop: its range, and the keys of the phis made there so far, by name, until the
/// loop is torn down.
#[derive(Debug, Clone)]
struct LoopHead {
    range: TextRange,
    phis: Option<SmallMap<Name, Idx<Key>>>,
}

impl LoopHead {
    fn phis(&self) -> &SmallMap<Name, Idx<Key>> {
        self.phis
            .as_ref()
            .expect("a loop head is not used after its loop is torn down")
    }

    fn phis_mut(&mut self) -> &mut SmallMap<Name, Idx<Key>> {
        self.phis
            .as_mut()
            .expect("a loop head is not used after its loop is torn down")
    }
}

/// The value of a name in a flow: the key of the binding that computes it, or, for a name that
/// entered a loop that is still open, the loop-head phi (`Key::Phi(name, loop range)`), which
/// joins the value entering the loop with the values its iterations leave. The phi's key is made
/// only when something uses the value (`BindingsBuilder::flow_idx_key`), and bound when the loop
/// ends, so a name the loop body neither uses nor changes costs no key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FlowIdx {
    Key(Idx<Key>),
    LoopHead(LoopHeadId),
}

impl FlowIdx {
    /// The key of a value that cannot be a loop head: a flow has a loop-head value only while
    /// its loop is open, so the flows that outlive binding have none.
    fn after_loops(self) -> Idx<Key> {
        match self {
            Self::Key(idx) => idx,
            Self::LoopHead(_) => unreachable!("a loop-head value outlived its loop"),
        }
    }
}

/// The most recent narrow for a name.
#[derive(Debug, Clone, PartialEq)]
struct FlowNarrow {
    idx: FlowIdx,
}

impl FlowInfo {
    /// Assume the value initialized, as a read does after checking whether it is initialized.
    fn assume_initialized(&mut self) {
        if let Some(value) = &mut self.value {
            value.style = mem::replace(&mut value.style, FlowStyle::Other).assume_initialized();
        }
    }

    fn new_value(idx: Idx<Key>, style: FlowStyle) -> Self {
        Self {
            value: Some(FlowValue {
                idx: FlowIdx::Key(idx),
                style,
            }),
            narrow: None,
            chain: NarrowChain::default(),
            loop_prior: FlowIdx::Key(idx),
            facet_writes: None,
        }
    }

    /// The entry at a loop's head of a name that the path entering the loop left unset: the value
    /// the loop's back edges carry, if any, and unset on the first iteration.
    /// `unset` is the name's value entering the loop, which solves to `Never`: the phi starts from
    /// it. `bound` says whether the loop binds the name. If it does not, no back edge carries a
    /// value of it, so it is unset at the head, as it was entering the loop.
    fn unset_at_head(head: FlowIdx, unset: Idx<Key>, bound: bool) -> Self {
        Self {
            value: Some(FlowValue {
                idx: head,
                style: if bound {
                    FlowStyle::PossiblyUninitialized
                } else {
                    FlowStyle::Uninitialized
                },
            }),
            narrow: None,
            chain: NarrowChain::default(),
            loop_prior: FlowIdx::Key(unset),
            facet_writes: None,
        }
    }

    /// Whether this is the entry that `unset_at_head` made at the head of one of the open
    /// `loops`, for a name that the path entering the loop left unset.
    fn is_unset_at_head(&self, loops: &[Loop]) -> bool {
        let Some(FlowValue {
            idx: FlowIdx::LoopHead(head),
            ..
        }) = &self.value
        else {
            return false;
        };
        self.narrow.is_none()
            && loops.iter().any(|open| {
                open.head == *head
                    && open
                        .unset
                        .is_some_and(|unset| self.loop_prior == FlowIdx::Key(unset))
            })
    }

    /// Whether this is the entry of `name`, which the path entering one of the open `loops` left
    /// unset, and which nothing has written or narrowed since: the entry `unset_at_head` made at
    /// that loop's head, or the head entry that it gave a loop nested in that one. Either has that
    /// loop's unset value as its prior, and the value of an open loop's head.
    fn left_unset_entering(&self, name: &Name, loops: &[Loop], loop_heads: &[LoopHead]) -> bool {
        self.narrow.is_none()
            && loops.iter().any(|open| {
                open.unset
                    .is_some_and(|unset| self.loop_prior == FlowIdx::Key(unset))
            })
            && self.value.as_ref().is_some_and(|value| {
                loops.iter().any(|open| match value.idx {
                    FlowIdx::LoopHead(head) => head == open.head,
                    FlowIdx::Key(idx) => {
                        loop_heads[open.head.0 as usize].phis().get(name) == Some(&idx)
                    }
                })
            })
    }

    fn new_narrow(idx: Idx<Key>) -> Self {
        Self {
            value: None,
            narrow: Some(FlowNarrow {
                idx: FlowIdx::Key(idx),
            }),
            chain: NarrowChain {
                depth: 1,
                checkpoints: ThinVec::new(),
            },
            loop_prior: FlowIdx::Key(idx),
            facet_writes: None,
        }
    }

    fn updated_value(&self, idx: Idx<Key>, style: FlowStyle, in_loop: bool) -> Self {
        Self {
            value: Some(FlowValue {
                idx: FlowIdx::Key(idx),
                style,
            }),
            // Note that any existing narrow is wiped when a new value is bound.
            narrow: None,
            chain: NarrowChain::default(),
            loop_prior: if in_loop {
                self.loop_prior
            } else {
                FlowIdx::Key(idx)
            },
            facet_writes: None,
        }
    }

    fn updated_narrow(&self, idx: Idx<Key>, in_loop: bool) -> Self {
        Self {
            value: self.value.clone(),
            narrow: Some(FlowNarrow {
                idx: FlowIdx::Key(idx),
            }),
            chain: NarrowChain {
                depth: self.chain.depth + 1,
                checkpoints: self.chain.checkpoints.clone(),
            },
            loop_prior: if in_loop {
                self.loop_prior
            } else {
                FlowIdx::Key(idx)
            },
            facet_writes: self.facet_writes,
        }
    }

    /// The entry with the checkpoint `idx` of its chain, which lookups see instead of the chain's
    /// newest narrow.
    fn after_checkpoint(self, idx: Idx<Key>, in_loop: bool) -> Self {
        Self {
            narrow: Some(FlowNarrow {
                idx: FlowIdx::Key(idx),
            }),
            chain: NarrowChain {
                depth: 0,
                checkpoints: ThinVec::from([idx]),
            },
            loop_prior: if in_loop {
                self.loop_prior
            } else {
                FlowIdx::Key(idx)
            },
            ..self
        }
    }

    fn idx(&self) -> FlowIdx {
        match (&self.narrow, &self.value) {
            (Some(FlowNarrow { idx, .. }), _) => *idx,
            (None, Some(FlowValue { idx, .. })) => *idx,
            (None, None) => unreachable!("A FlowInfo always has at least one of a narrow or value"),
        }
    }

    fn value(&self) -> Option<&FlowValue> {
        self.value.as_ref()
    }

    /// Whether this is `base`, unchanged.
    fn is_unchanged_from(&self, base: &FlowInfo) -> bool {
        self == base
    }

    /// Whether `initialized` is `Initialized`, without building the status.
    fn is_settled(&self) -> bool {
        self.value().is_none_or(|v| {
            !matches!(
                v.style,
                FlowStyle::MaybeInitialized(_)
                    | FlowStyle::Uninitialized
                    | FlowStyle::ClassField {
                        initial_value: None
                    }
                    | FlowStyle::PossiblyUninitialized
            )
        })
    }

    fn initialized(&self) -> InitializationStatus {
        self.value()
            .map_or(InitializationStatus::Initialized, |v| match &v.style {
                FlowStyle::MaybeInitialized(nodes) => InitializationStatus::Deferred(nodes.clone()),
                FlowStyle::Uninitialized
                | FlowStyle::ClassField {
                    initial_value: None,
                } => InitializationStatus::Uninitialized,
                FlowStyle::PossiblyUninitialized => InitializationStatus::PossiblyUninitialized,
                _ => InitializationStatus::Initialized,
            })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FlowStyle {
    /// Not one of the styles below.
    Other,
    /// I am a name defined by an Assign or AnnAssign in a class body.
    /// - If `initial_value` is `None`, then I am defined by an `AnnAssign`
    ///   with no value (in other words, I am an instance attribute annotation)
    /// - If `initial_value` is `Some(_)`, then I am defined by an assignment,
    ///   and the initial value may be needed later (if I turn out to be a dataclass
    ///   field, which requires inspecting the actual expression).
    ClassField { initial_value: Option<Expr> },
    /// Am I the result of an import (which needs merging).
    /// E.g. `import foo.bar` and `import foo.baz` need merging.
    /// The `ModuleName` will be the most recent entry.
    MergeableImport(ModuleName),
    /// Was I imported from somewhere (and if so, where)
    /// E.g. Both `from foo import bar` and
    /// `from foo import bar as baz` would get `(foo, bar)`.
    Import(ModuleName, Name),
    /// Am I an alias for a module import, `import foo.bar as baz`
    /// would get `foo.bar` here.
    ImportAs(ModuleName),
    /// Am I a function definition? Used to chain overload definitions.
    /// Track whether the return type has an explicit annotation, whether this
    /// definition is marked as an overload, and whether it may be an abstract method.
    FunctionDef {
        function_idx: Idx<KeyDecoratedFunction>,
        has_return_annotation: bool,
        is_overload: bool,
        may_be_abstract: bool,
    },
    /// Am I a name carrying class identity? `class_idx` is the `Idx<Key>` of
    /// the class's `class_object` binding — the canonical class identity that
    /// future same-scope writes to this name should use as their implicit
    /// receiver.
    ///
    /// `pristine` records whether the visible binding (i.e. the `idx` on the
    /// surrounding `FlowValue`) is the original `Binding::ClassDef` itself:
    /// - `true`: the visible binding is the original class definition.
    /// - `false`: the name has been reassigned in the same scope; the visible
    ///   binding is a `Binding::NameAssign` that was checked against
    ///   `class_idx` as its receiver. The style is sticky across both
    ///   compatible writes (where the visible type may refine to the RHS
    ///   class) and incompatible writes (where the visible type falls back
    ///   to the receiver), so subsequent writes keep checking against the
    ///   original receiver.
    ClassDef { class_idx: Idx<Key>, pristine: bool },
    /// The name is possibly uninitialized (perhaps due to merging branches)
    PossiblyUninitialized,
    /// The name may or may not be initialized depending on whether certain branches
    /// terminate (have `Never` type). The nodes are the latest merges on the paths on which the
    /// name is unset, in increasing order. Their keys are checked at solve time, and if no path
    /// reaches here, the name is considered initialized. This is used when some branches don't
    /// define a variable but end with a NoReturn call.
    MaybeInitialized(Vec<UnsetNodeId>),
    /// The name was in an annotated declaration like `x: int` but not initialized
    Uninitialized,
    /// I'm a speculative binding for a name that was narrowed but not assigned above
    /// a loop. Because we don't yet know whether the name will be assigned, we have
    /// to assume it might be, so the loop recursion binding is treated as a `FlowValue`
    /// with this style.
    LoopRecursion,
}

impl FlowStyle {
    /// Whether a name with this style is unset: deleted, or declared without a value, which in a
    /// class body has the style of a class field without one.
    fn leaves_unset(&self) -> bool {
        matches!(
            self,
            FlowStyle::Uninitialized
                | FlowStyle::ClassField {
                    initial_value: None
                }
        )
    }

    fn merged(
        defined_in_all_branches: bool,
        mut styles: impl Iterator<Item = FlowStyle>,
    ) -> FlowStyle {
        let mut merged = styles.next().unwrap_or(FlowStyle::Other);
        for x in styles {
            match (&mut merged, x) {
                // If they're identical, keep it
                (l, ref r) if *l == *r => {}
                // Uninitialized-like branches merge into PossiblyUninitialized.
                // Must come before MaybeInitialized catch-all to avoid masking
                // valid uninitialized paths.
                (FlowStyle::Uninitialized | FlowStyle::PossiblyUninitialized, _)
                | (_, FlowStyle::Uninitialized | FlowStyle::PossiblyUninitialized) => {
                    return FlowStyle::PossiblyUninitialized;
                }
                // Two MaybeInitialized: the name is unset on the paths of either branch.
                (FlowStyle::MaybeInitialized(nodes), FlowStyle::MaybeInitialized(other_nodes)) => {
                    nodes.extend(other_nodes);
                    nodes.sort_unstable();
                    nodes.dedup();
                }
                // Class-bearing styles stay sticky only when their canonical
                // class identity matches. The `pristine` bit AND-merges: if
                // any reachable branch saw a reassignment, the merged value
                // is no longer pristine. Differing `class_idx` payloads fall
                // back to `Other`: two genuinely distinct classes cannot be
                // merged into a single canonical identity.
                (
                    FlowStyle::ClassDef {
                        class_idx: l_idx,
                        pristine: l_pristine,
                    },
                    FlowStyle::ClassDef {
                        class_idx: r_idx,
                        pristine: r_pristine,
                    },
                ) if *l_idx == r_idx => {
                    *l_pristine = *l_pristine && r_pristine;
                }
                // MaybeInitialized + a fully initialized style: keep the MaybeInitialized
                // nodes since they still need verification at solve time.
                (FlowStyle::MaybeInitialized(nodes), _) => {
                    merged = FlowStyle::MaybeInitialized(nodes.clone());
                }
                (_, FlowStyle::MaybeInitialized(nodes)) => {
                    merged = FlowStyle::MaybeInitialized(nodes);
                }
                // Unclear how to merge, default to None
                _ => {
                    merged = FlowStyle::Other;
                }
            }
        }
        if defined_in_all_branches {
            merged
        } else {
            // If the name is missing in some flows, then it must be uninitialized in at
            // least some of them.
            match merged {
                FlowStyle::Uninitialized => FlowStyle::Uninitialized,
                FlowStyle::ClassField {
                    initial_value: None,
                } => merged,
                _ => FlowStyle::PossiblyUninitialized,
            }
        }
    }

    // Transform uninitialized flow styles to FlowStyle::Other
    // This lets us assume captured variables exist in nested scopes
    pub(crate) fn assume_initialized(self) -> Self {
        match self {
            FlowStyle::Import(..)
            | FlowStyle::ImportAs(_)
            | FlowStyle::MergeableImport(_)
            | FlowStyle::FunctionDef { .. }
            | FlowStyle::ClassDef { .. }
            | FlowStyle::ClassField { .. }
            | FlowStyle::LoopRecursion
            | FlowStyle::Other => self,
            FlowStyle::Uninitialized
            | FlowStyle::PossiblyUninitialized
            | FlowStyle::MaybeInitialized { .. } => FlowStyle::Other,
        }
    }

    /// Returns the canonical class-object idx for a flow style that should
    /// behave as if it has an implicit class-typed receiver, or `None` if the
    /// style is not class-bearing.
    ///
    /// This is the entry point for deciding whether a same-scope assignment
    /// should be bound as a receiver-constrained `NameAssign`.
    pub(crate) fn canonical_class_receiver_idx(&self) -> Option<Idx<Key>> {
        match self {
            FlowStyle::ClassDef { class_idx, .. } => Some(*class_idx),
            _ => None,
        }
    }
}

/// Because of complications related both to recursion in the binding graph and to
/// the need for efficient representations, Pyrefly relies on multiple different integer
/// indexes used to refer to classes and retrieve different kinds of binding information.
///
/// This struct type captures the requirement that a class must always have all of these
/// indexes available, and provides a convenient way to pass them.
///
/// This is used in bindings code, but the solver depends on the invariant that all these
/// indexes, which get stored in various Binding nodes, must be valid.
#[derive(Debug, Clone)]
pub(crate) struct ClassIndices {
    pub(crate) def_index: ClassDefId,
    /// Which of the classes with the same path the class is, in source order.
    pub(crate) path_index: u32,
    pub(crate) class_idx: Idx<KeyClass>,
    pub(crate) class_object_idx: Idx<Key>,
    pub(crate) base_type_idx: Idx<KeyClassBaseType>,
    pub(crate) metadata_idx: Idx<KeyClassMetadata>,
    pub(crate) mro_idx: Idx<KeyClassMro>,
    pub(crate) disjoint_base_idx: Idx<KeyClassDisjointBase>,
    pub(crate) synthesized_fields_idx: Idx<KeyClassSynthesizedFields>,
    pub(crate) variance_idx: Idx<KeyVariance>,
    pub(crate) class_checks_idx: Idx<KeyClassChecks>,
    pub(crate) abstract_class_check_idx: Idx<KeyAbstractClassCheck>,
}

#[derive(Clone, Debug)]
struct ScopeClass {
    name: Identifier,
    indices: ClassIndices,
    attributes_from_recognized_methods: SmallMap<Name, SmallMap<Name, MethodAttribute>>,
    attributes_from_other_methods: SmallMap<Name, SmallMap<Name, MethodAttribute>>,
    classmethod_receivers: Option<Box<ClassmethodReceiverState>>,
    /// Attributes that `__new__` assigns on the instance it creates.
    attributes_set_on_new_instance: SmallSet<Name>,
    nn_module_registrations: NNModuleRegistrations,
    has_protocol_base: bool,
    docstring_range: Option<TextRange>,
}

impl ScopeClass {
    pub(crate) fn new(
        name: Identifier,
        indices: ClassIndices,
        has_protocol_base: bool,
        docstring_range: Option<TextRange>,
    ) -> Self {
        Self {
            name,
            indices,
            attributes_from_recognized_methods: SmallMap::new(),
            attributes_from_other_methods: SmallMap::new(),
            classmethod_receivers: None,
            attributes_set_on_new_instance: SmallSet::new(),
            nn_module_registrations: SmallMap::new(),
            has_protocol_base,
            docstring_range,
        }
    }

    fn add_attributes_defined_by_method(
        &mut self,
        method_name: Name,
        attributes: SmallMap<Name, MethodAttribute>,
        nn_module_registrations: NNModuleRegistrations,
    ) {
        if is_attribute_defining_method(&method_name, &self.name.id) {
            self.attributes_from_recognized_methods
                .insert(method_name.clone(), attributes);
            if method_name == dunder::INIT || method_name == dunder::POST_INIT {
                for (name, registrations) in nn_module_registrations {
                    self.nn_module_registrations
                        .entry(name)
                        .or_default()
                        .extend(registrations);
                }
            }
        } else {
            self.attributes_from_other_methods
                .insert(method_name, attributes);
        }
    }

    /// Produces triples (hashed_attr_name, MethodThatSetsAttr, attribute) for all assignments
    /// to `self.<attr_name>` in methods.
    ///
    /// We iterate recognized methods first, which ensures constructor prioritization is
    /// established before unrecognized helper methods are processed. This ensures both
    /// that we don't produce unnecessary errors about attributes implicitly defined in
    /// unrecognized methods, and that constructors take precedence.
    fn method_defined_attributes(
        self,
    ) -> impl Iterator<Item = (Hashed<Name>, MethodThatSetsAttr, MethodAttribute)> {
        Self::iter_attributes(self.attributes_from_recognized_methods, true).chain(
            Self::iter_attributes(self.attributes_from_other_methods, false),
        )
    }

    fn iter_attributes(
        attrs: SmallMap<Name, SmallMap<Name, MethodAttribute>>,
        recognized_attribute_defining_method: bool,
    ) -> impl Iterator<Item = (Hashed<Name>, MethodThatSetsAttr, MethodAttribute)> {
        {
            attrs.into_iter().flat_map(move |(method_name, attrs)| {
                attrs.into_iter_hashed().map(move |(name, attribute)| {
                    (
                        name,
                        MethodThatSetsAttr {
                            method_name: method_name.clone(),
                            recognized_attribute_defining_method,
                            instance_or_class: attribute.attribute.receiver_kind,
                        },
                        attribute,
                    )
                })
            })
        }
    }
}

fn is_attribute_defining_method(method_name: &Name, class_name: &Name) -> bool {
    if method_name == &dunder::INIT
        || method_name == &dunder::INIT_SUBCLASS
        || method_name == &dunder::NEW
        || method_name == &dunder::POST_INIT
    {
        true
    } else {
        // The method name is cheaper to check than the class name is to search.
        is_test_setup_method(method_name)
            && (class_name.contains("Test") || class_name.contains("test"))
    }
}

fn is_test_setup_method(method_name: &Name) -> bool {
    match method_name.as_str() {
        "asyncSetUp" | "async_setUp" | "setUp" | "_setup" | "_async_setup"
        | "async_with_context" | "with_context" | "setUpClass" => true,
        _ => false,
    }
}

/// Things we collect from inside a function.
/// The boolean flag is set when we know for sure the statement is definitely unreachable.
#[derive(Default, Clone, Debug)]
pub(crate) struct YieldsAndReturns {
    /// Each return's key, statement, reachability, and narrowed parameters.
    pub(crate) returns: Vec<(Idx<Key>, StmtReturn, bool, Box<[Idx<Key>]>)>,
    pub(crate) yields: Vec<(Idx<KeyYield>, ExprYield, bool)>,
    pub(crate) yield_froms: Vec<(Idx<KeyYieldFrom>, ExprYieldFrom, bool)>,
    /// Whether this function syntactically contains `yield` or `yield from`.
    /// Python determines generator status at compile time regardless of
    /// reachability, so this is set even for yields inside dead code like
    /// `if False:`. The `yields`/`yield_froms` vectors may be empty when this
    /// is true, because dead-code branches are not traversed during binding.
    pub(crate) is_generator: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct InstanceAttribute {
    pub(crate) values: Vec<ExprOrBinding>,
    pub(crate) annotation: Option<Idx<KeyAnnotation>>,
    pub(crate) range: TextRange,
    pub(crate) receiver_kind: MethodSelfKind,
    /// Whether some write assigns a value, rather than only annotating the attribute.
    pub(crate) has_value: bool,
    /// A definition in the method's own body, rather than in a nested function body.
    pub(crate) defined_in_method_body: bool,
}

/// An attribute assigned in a method, with its initialization at the end of the method.
#[derive(Clone, Debug)]
pub(crate) struct MethodAttribute {
    pub(crate) attribute: InstanceAttribute,
    pub(crate) initialized: InitializationStatus,
}

/// Attribute initialization combined over the reachable `return`s of a method.
#[derive(Clone, Debug)]
pub(crate) struct ReturnAttributeInitialization {
    attributes: SmallMap<Name, InitializationStatus>,
    /// The status of every attribute absent from `attributes`.
    unlisted: InitializationStatus,
}

impl ReturnAttributeInitialization {
    fn get(&self, name: &Name) -> &InitializationStatus {
        self.attributes.get(name).unwrap_or(&self.unlisted)
    }

    /// Whether every attribute is initialized at every `return` so far, as when there is none.
    fn initializes_everything(&self) -> bool {
        self.attributes.is_empty() && self.unlisted == InitializationStatus::Initialized
    }

    /// Combine the `return`s of another part of the method into these.
    fn combine(&mut self, other: Self, unset_nodes: &mut UnsetNodes) {
        if other.initializes_everything() {
            return;
        }
        if self.initializes_everything() {
            *self = other;
            return;
        }
        let unlisted = InitializationStatus::merge(
            unset_nodes,
            [(Some(&self.unlisted), None), (Some(&other.unlisted), None)],
        );
        // List the attributes that only `other` lists, unless being unlisted here already makes
        // them uninitialized.
        if !matches!(
            self.unlisted,
            InitializationStatus::PossiblyUninitialized | InitializationStatus::Uninitialized
        ) {
            for name in other.attributes.keys() {
                if !self.attributes.contains_key(name) {
                    self.attributes.insert(name.clone(), self.unlisted.clone());
                }
            }
        }
        self.attributes.retain(|name, status| {
            *status = InitializationStatus::merge(
                unset_nodes,
                [(Some(&*status), None), (Some(other.get(name)), None)],
            );
            *status != unlisted
        });
        self.unlisted = unlisted;
    }
}

impl Default for ReturnAttributeInitialization {
    /// With no `return` yet, no `return` misses an attribute.
    fn default() -> Self {
        Self {
            attributes: SmallMap::new(),
            unlisted: InitializationStatus::Initialized,
        }
    }
}

#[derive(Clone, Debug)]
struct ScopeMethod {
    name: Identifier,
    self_name: Option<Identifier>,
    /// In `__new__`, the locals bound to the result of a `__new__` call, such as
    /// `result = super().__new__(cls)`.
    new_instance_names: SmallSet<Name>,
    instance_attributes: SmallMap<Name, InstanceAttribute>,
    nn_module_registrations: NNModuleRegistrations,
    /// Attribute initialization combined over the reachable `return`s so far.
    return_attribute_initialization: ReturnAttributeInitialization,
    parameters: SmallMap<Name, ParameterUsage>,
    yields_and_returns: YieldsAndReturns,
    receiver_kind: MethodSelfKind,
}

#[derive(Clone, Debug)]
struct ScopeFunction {
    name: Identifier,
    parameters: SmallMap<Name, ParameterUsage>,
    yields_and_returns: YieldsAndReturns,
}

#[derive(Clone, Debug)]
struct ParameterUsage {
    range: TextRange,
    used: bool,
    allow_unused: bool,
}

#[derive(Clone, Debug)]
struct ImportUsage {
    range: TextRange,
    used: bool,
    /// Skip reporting this import as unused. This is true for star imports
    /// and __future__ imports, which have side effects even if not explicitly used.
    skip_unused_check: bool,
}

#[derive(Clone, Debug)]
struct VariableUsage {
    range: TextRange,
    used: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct UnusedParameter {
    pub(crate) name: Name,
    pub(crate) range: TextRange,
}

#[derive(Clone, Debug)]
pub(crate) struct UnusedImport {
    pub(crate) name: Name,
    pub(crate) range: TextRange,
}

#[derive(Clone, Debug)]
pub(crate) struct UnusedVariable {
    pub(crate) name: Name,
    pub(crate) range: TextRange,
}

impl ScopeFunction {
    fn new(name: Identifier) -> Self {
        Self {
            name,
            parameters: SmallMap::new(),
            yields_and_returns: Default::default(),
        }
    }
}

impl ScopeMethod {
    fn new(name: Identifier) -> Self {
        Self {
            name,
            self_name: None,
            new_instance_names: SmallSet::new(),
            instance_attributes: SmallMap::new(),
            nn_module_registrations: SmallMap::new(),
            return_attribute_initialization: Default::default(),
            parameters: SmallMap::new(),
            yields_and_returns: Default::default(),
            receiver_kind: MethodSelfKind::Instance,
        }
    }
}

#[derive(Clone, Debug)]
enum ScopeKind {
    /// Scope wrapping the type parameters + (for classes) base list of a class or function
    /// definition.
    Annotation,
    Class(ScopeClass),
    Comprehension,
    Function(ScopeFunction),
    Method(ScopeMethod),
    Module,
    TypeAlias,
}

#[derive(Clone, Debug, Display, Copy)]
pub(crate) enum LoopExit {
    #[display("break")]
    Break,
    #[display("continue")]
    Continue,
}

/// How a flow leaves the statements it is in early.
#[derive(Clone, Copy, Debug)]
enum Jump {
    Return,
    Raise,
    Loop(LoopExit),
}

/// How the path out of a `while` loop takes a name from the false path of the loop's test.
#[derive(Clone, Debug)]
enum TestExit {
    /// The test assigned the name, which leaves with the entry the test gave it.
    Assigned(FlowInfo),
    /// The test only narrowed the name, which leaves with its merged entry narrowed this way.
    Narrowed(Option<FlowNarrow>, NarrowChain),
}

/// Flow snapshots for all possible exitpoints from a loop.
#[derive(Clone, Debug)]
struct Loop {
    /// The mark at the loop's start. The flow there is the flow entering the loop.
    mark: Mark,
    /// The facts of the path entering the loop.
    base: PathFacts,
    /// The head every name entering the loop shares (see `FlowIdx::LoopHead`).
    head: LoopHeadId,
    range: TextRange,
    /// The end of the loop's body, where its `else` clause starts, set when the loop is torn down.
    body_end: TextSize,
    /// The targets of a `for` loop's header, which every iteration rebinds, so they need no
    /// loop-head phi.
    header_targets: SmallSet<Name>,
    /// The names the loop deletes (see `LoopNames::deleted`) that are set when it starts, each
    /// with the node of the merge at its head at which it becomes unset, on the paths through the
    /// body that delete it and go on to the next iteration, and the key of those paths'
    /// termination (`Key::LoopDeletion`), which is bound when the loop ends.
    deleted: SmallMap<Name, (UnsetNodeId, Idx<Key>)>,
    exits: Vec<(LoopExit, Delta)>,
    /// The entries at the head of the names the loop mentions, by id.
    head_entries: Vec<(NameId, FlowInfo)>,
    /// How the path out of a `while` loop that does not `break` takes each name the loop's
    /// test changed on its false path: every such path leaves right after the test.
    test_exit: Vec<(NameId, TestExit)>,
    /// The narrows of the test's false path, if it is a single test, which the path out of the
    /// loop binds after the names the test assigned.
    test_exit_narrows: NarrowOps,
    /// The relations the test's false path established.
    test_exit_pairs: ExcludedNonePairs,
    /// The names the test read where they may be unset. The test reads them again on the path
    /// out of the loop, which leaves right after it, so that path counts them as initialized.
    test_exit_checked: Vec<Name>,
    /// The mark at the start of the loop's test, while it is being bound.
    test_start: Option<Mark>,
    /// For PEP 765: The depth of finally-blocks that this loop was created in
    finally_depth: usize,
    /// How many of the scope's `finally_exits` this loop is inside. A `break` or `continue`
    /// stays inside them and leaves the others.
    finally_exits_depth: usize,
    /// Phi keys that this loop's back edge can reach: its own loop-head phis, and the phis of
    /// nested loops whose entering value is one of them. A loop-head value without a key is
    /// never among them: the loop's code does not mention its name, so neither does the code of
    /// any loop it encloses, which is all a read in these loops can be.
    carried_phis: SmallSet<Idx<Key>>,
    /// Names read through a key in `carried_phis`. A plain assignment to one of them inside
    /// this loop may be read on the next iteration.
    carried_reads: SmallSet<Name>,
    /// The names that the loop's body or one of its `continue`s writes, the paths back to its
    /// head, set when the loop is torn down. The loop-head phi of any other name joins only its
    /// entering entry, so a `break` that does not write such a name leaves with that entry.
    back_edge_writes: SmallSet<NameId>,
    /// The value, which solves to `Never`, that the names the path entering the loop left unset
    /// enter the loop with, if there are any.
    unset: Option<Idx<Key>>,
    /// The names that the loop may set, which enter it with an entry that only a declaration made
    /// (see `Scope::is_only_declared`).
    declared_entering: SmallSet<NameId>,
    /// The first raise point recorded in the loop, whose head values are keyed when the loop is
    /// torn down.
    first_raise_point: u32,
    /// The value at the head of each name that the path entering the loop left unset, where the
    /// back edges determine it, set when the loop is torn down (see
    /// `BindingsBuilder::head_values`).
    head_values: SmallMap<NameId, Option<FlowIdx>>,
    /// What testing the loop's condition again, or fetching its next item, may raise on a path
    /// back to its head.
    retest: Retest,
    /// The number of the scope's `raise_regions` open when the loop started. The retest runs at
    /// the loop's head, outside any `try` statement in the loop.
    raise_regions_depth: usize,
    /// The number of the scope's `with` bodies open when the loop started. A `break` or a
    /// `continue` leaves the ones opened since.
    with_depth: usize,
}

/// What testing a loop's condition again, or fetching its next item, may raise on a path back to
/// its head (see `Scopes::record_retest`).
#[derive(Clone, Debug)]
pub(crate) struct Retest {
    /// Whether an operation of the test or the fetch may raise, or testing the truth of the
    /// condition may.
    pub(crate) may_raise: bool,
    /// The names the condition reads, which raise when they are unset on the path.
    pub(crate) names: Vec<Name>,
}

impl Loop {
    /// The position in `head_entries` of the entry of the name `id`, if the loop's head has one.
    /// `setup_loop` sorts the entries by id once it has made them all.
    fn head_entry_index(&self, id: NameId) -> Option<usize> {
        debug_assert!(
            self.head_entries.is_sorted_by_key(|(head_id, _)| *head_id),
            "a loop's head entries are sorted by id"
        );
        self.head_entries
            .binary_search_by_key(&id, |(head_id, _)| *head_id)
            .ok()
    }

    /// A name's entry in the flow entering the loop, as the loop's merges see it: the loop-head
    /// phi of a narrowed name starts from its narrow. This applies to every narrowed entry by
    /// design, including names that get no loop-head phi.
    fn entering(mut info: FlowInfo) -> FlowInfo {
        if info.value.is_some()
            && let Some(FlowNarrow { idx }) = &info.narrow
        {
            info.loop_prior = *idx;
        }
        info
    }

    /// A name's entry at the loop's head, given its entry entering the loop: `value`, which is the
    /// loop-head phi, unless the name is a header target or an import no write in the loop
    /// changes. A name that the loop deletes may be unset at the head as the loop's back edges
    /// reach it, as well as when the flow entering the loop has not set it.
    fn head_entry(&self, info: FlowInfo, name: &Name, stat: &Static, value: FlowIdx) -> FlowInfo {
        let mut info = Self::entering(info);
        if self.header_targets.contains(name) || is_stable_import(&info, name, stat, self.range) {
            return info;
        }
        // Where the loop's back edges reach the head, a name the loop deletes is unset on the paths
        // that deleted it, besides any on which it was unset when the loop started.
        let unset_nodes = match (self.deleted.get(name), info.initialized()) {
            (Some((node, _)), InitializationStatus::Initialized) => Some(vec![*node]),
            (Some((node, _)), InitializationStatus::Deferred(mut nodes)) => {
                nodes.push(*node);
                Some(nodes)
            }
            _ => None,
        };
        match &mut info.value {
            Some(v) => {
                v.idx = value;
                if let Some(unset_nodes) = unset_nodes {
                    v.style = FlowStyle::MaybeInitialized(unset_nodes);
                }
                // A narrow from before the loop holds only on the first iteration; the phi
                // joins it, as the value entering the loop, with what the back edges carry.
                info.narrow = None;
            }
            None => {
                // Because we don't yet know whether the name might be assigned, we have to
                // treat the phi as a value rather than a narrow here.
                info.value = Some(FlowValue {
                    idx: value,
                    style: FlowStyle::LoopRecursion,
                });
                info.narrow = None;
            }
        }
        info.chain.depth += 1;
        info
    }
}

/// Whether a name's entry is an import identity with no local write across the loop `range`,
/// which needs no speculative value join at the loop's head.
fn is_stable_import(info: &FlowInfo, name: &Name, stat: &Static, range: TextRange) -> bool {
    info.value.as_ref().is_some_and(|value| {
        matches!(
            value.style,
            FlowStyle::Import(..) | FlowStyle::ImportAs(_) | FlowStyle::MergeableImport(_)
        ) && stat.0.get(name).is_none_or(|decl| {
            let eligible = match decl.style {
                StaticStyle::SingleDef(_) | StaticStyle::ImplicitImport(_) => true,
                // Wildcard symbols also have this static style, but their declaration
                // ranges can collapse multiple imports. Only real module values qualify.
                StaticStyle::MergeableImport => {
                    matches!(value.style, FlowStyle::MergeableImport(_))
                }
                _ => false,
            };
            eligible && decl.last_range.end() <= range.start()
        })
    })
}

/// Represents forks in control flow that contain branches. Used to
/// control how the final flow from merging branches behaves.
#[derive(Clone, Debug)]
struct Fork {
    /// The mark at the top of the fork. The flow there is the fork's base.
    mark: Mark,
    /// The facts of the base.
    base: PathFacts,
    /// What each finished branch changed since the mark.
    branches: Vec<Delta>,
    /// Whether the fork's branches are the clauses of an `if` statement. Then the current flow
    /// between clauses is the path on which every test so far was false: a clause starts where
    /// its test was evaluated, on that path, and the path continues past it.
    clauses: bool,
    /// For a clause being bound, the mark where it starts and the facts of the path past it.
    clause: Option<(Mark, PathFacts)>,
    /// Fork operations involve non type-safe invariants around calling `start_branch` that are
    /// used to minimize flow clones.
    ///
    /// This bit allows us to panic instead of producing buggy analysis if a caller messes them up.
    branch_started: bool,
    /// A text range for the fork - used as part of the key construction when we merge the fork.
    range: TextRange,
}

/// A flow that leaves a `try` statement with a `finally` body early.
#[derive(Clone, Debug)]
struct FinallyExit {
    /// How the flow leaves.
    jump: Jump,
    /// What the flow changed since the statement's mark.
    delta: Delta,
}

/// A `try` statement whose body, `else` clause or `except` clauses we're in, whose `except` and
/// `finally` blocks see the states where those may raise, or a `with` statement whose body we're
/// in (see `RaisePoint`).
#[derive(Clone, Debug)]
struct RaiseRegion {
    /// The mark at the start of the statement's fork, and the facts of the path there.
    mark: Mark,
    facts: PathFacts,
    /// The length of the undo log when the outermost open statement started.
    start: usize,
    /// The first raise point recorded in the statement.
    first: u32,
    /// The first raise point recorded after the statement's body, once the body is bound.
    body_end: Option<u32>,
    has_finally: bool,
    /// Whether an `except` clause of the `try` statement handles every exception its body raises,
    /// so the statements outside see none of them.
    catches_all: bool,
    /// Whether this is a `with` statement, rather than a `try` statement: the code after the
    /// statement sees the states where it may raise, if a context manager suppresses the
    /// exception.
    with_body: bool,
    /// For the region of a later context manager of a `with` statement, which starts once that
    /// manager is entered, the entries of the names the statement wrote since `mark` before then,
    /// such as the targets of the earlier managers: every point of the region has them unless its
    /// path wrote them again. Empty for any other region.
    prefix: Vec<(NameId, Option<FlowInfo>)>,
}

/// The state the `except` clauses of a `try` statement start from (see
/// `BindingsBuilder::join_raise_points_for_handlers`): the join of the states where the body may
/// raise, as a delta from the start of the fork. `None` if nothing in the body may raise, so the
/// clauses run only on an asynchronous exception: they are dead for types, from the start of the
/// statement, but not reported as unreachable.
pub(crate) struct HandlerStart(Option<Delta>);

/// The values of the names where a `try` statement with a `finally` body may raise (see
/// `Scopes::raise_values`).
pub(crate) struct FinallyRaises(Option<RaiseValues>);

/// Which raise points of the innermost statement with raise points a join sees.
#[derive(Clone, Copy)]
enum RaisesOf {
    /// The `except` clauses of a `try` statement: the points of its body.
    Handlers,
    /// The `finally` body of a `try` statement: all of them but those of `raise` statements.
    Finally,
    /// The code after a `with` statement, for one of its regions, the innermost of those open,
    /// which end at `own_end` (see `Scopes::exit_with_raise_regions`): the points whose innermost
    /// region of the statement it is.
    With { own_end: u32 },
}

/// The values of the names where the later context managers and the body of a `with` statement
/// may raise, which the code after the statement sees if a manager suppresses the exception (see
/// `BindingsBuilder::join_suppressed_raises`).
pub(crate) struct SuppressedRaises(Option<RaiseValues>);

/// The values of the names at the raise points of a `try` statement, each with whether a certain
/// raise point has it (see `RaiseKind`), and their entries at the start of its fork.
#[derive(Clone)]
struct RaiseValues {
    names: SmallMap<NameId, (Vec<(Option<FlowInfo>, bool)>, Option<FlowInfo>)>,
    /// Names no point's path wrote, which only assumed points leave unset from the start, with
    /// their entries there.
    unwritten: Vec<(NameId, Option<FlowInfo>)>,
    /// The facts at the start of the statement.
    facts: PathFacts,
}

/// Which values the certain raise points of a `try` statement see, when some of its points are
/// assumed (see `Scopes::raise_values`). A certain point sees, for each name, the value that the
/// latest point on its path whose delta has the name gave it, at the point itself or before it, or
/// the name's value at the start when no point on its path has it.
///
/// The names whose value from above a point some certain point at or below it sees are all names
/// but those that every path from the point to such a certain point writes. One pass from the last
/// point to the first finds those names for every point, from those of the points below it, so
/// this costs time linear in the points and their deltas rather than in the points times the names.
struct CertainSight {
    /// The writes of assumed points, by position in the points and name, that a certain point below
    /// them sees.
    seen_writes: SmallSet<(usize, NameId)>,
    /// The names whose value at the start no certain point sees, or `None` if no point is certain.
    hidden_start: Option<SmallSet<NameId>>,
}

impl CertainSight {
    /// `points` are in order, from the raise points `first` to `end`, and each point's parent is an
    /// earlier one. A point whose parent is not in `points` starts a path, as one with no parent
    /// does.
    fn new(points: &[(u32, &RaisePoint, RaiseKind)], first: u32, end: u32) -> Self {
        let mut positions = vec![None; (end - first) as usize];
        for (position, (i, _, _)) in points.iter().enumerate() {
            positions[(i - first) as usize] = Some(position);
        }
        // For each point, the names that every path from below it to a certain point writes, or
        // `None` if no certain point is below it.
        let mut hidden_below: Vec<Option<SmallSet<NameId>>> = vec![None; points.len()];
        let mut hidden_start = None;
        let mut seen_writes = SmallSet::new();
        for (position, (_, point, kind)) in points.iter().enumerate().rev() {
            let written = point.delta.iter().map(|(id, _)| *id);
            // The names that every path from the point to a certain point writes, or `None` if no
            // certain point is at or below it.
            let hidden = if kind.is_certain() {
                Some(written.collect())
            } else {
                hidden_below[position].take().map(|mut hidden| {
                    for id in written {
                        if !hidden.contains(&id) {
                            seen_writes.insert((position, id));
                        }
                        hidden.insert(id);
                    }
                    hidden
                })
            };
            let Some(hidden) = hidden else {
                continue;
            };
            let above = match point
                .parent
                .filter(|parent| *parent >= first)
                .and_then(|parent| positions[(parent - first) as usize])
            {
                Some(parent) => &mut hidden_below[parent],
                None => &mut hidden_start,
            };
            *above = Some(match above.take() {
                None => hidden,
                Some(other) => Self::intersect(other, hidden),
            });
        }
        Self {
            seen_writes,
            hidden_start,
        }
    }

    fn intersect(a: SmallSet<NameId>, b: SmallSet<NameId>) -> SmallSet<NameId> {
        let (small, large) = if a.len() <= b.len() { (a, b) } else { (b, a) };
        small.into_iter().filter(|id| large.contains(id)).collect()
    }

    /// Whether a certain point at or below the assumed point at `position` sees the value it gives
    /// `id`, which its delta has.
    fn sees_write(&self, position: usize, id: NameId) -> bool {
        self.seen_writes.contains(&(position, id))
    }

    /// Whether a certain point sees the value of `id` at the start.
    fn sees_start(&self, id: NameId) -> bool {
        self.hidden_start
            .as_ref()
            .is_some_and(|hidden| !hidden.contains(&id))
    }
}

/// The distinct entries of a name at the raise points of a `try` statement, each with whether a
/// certain raise point has it (see `RaiseValues`). Past `KEYED_PAST` of them, the first entry with
/// each value and narrow is kept by those keys as well, so that adding one takes constant time
/// however many the name has, as when a body assigns the name before each of many raise points.
#[derive(Default)]
struct PointValues {
    infos: Vec<(Option<FlowInfo>, bool)>,
    by_keys: SmallMap<Option<(Option<FlowIdx>, Option<FlowIdx>)>, usize>,
}

/// The number of entries up to which finding one among them all costs less than keeping them by
/// their keys.
const KEYED_PAST: usize = 8;

impl PointValues {
    fn keys(info: &Option<FlowInfo>) -> Option<(Option<FlowIdx>, Option<FlowIdx>)> {
        info.as_ref().map(|info| {
            (
                info.value.as_ref().map(|value| value.idx),
                info.narrow.as_ref().map(|narrow| narrow.idx),
            )
        })
    }

    fn add(&mut self, info: &Option<FlowInfo>, certain: bool) {
        let found = if self.by_keys.is_empty() {
            self.infos.iter().position(|(seen, _)| seen == info)
        } else {
            match self.by_keys.get(&Self::keys(info)) {
                Some(&first) if self.infos[first].0 == *info => Some(first),
                // Entries with the same value and narrow but another style are rare.
                Some(_) => self.infos.iter().position(|(seen, _)| seen == info),
                None => None,
            }
        };
        if let Some(i) = found {
            self.infos[i].1 |= certain;
            return;
        }
        self.infos.push((info.clone(), certain));
        if !self.by_keys.is_empty() {
            self.by_keys
                .entry(Self::keys(info))
                .or_insert(self.infos.len() - 1);
        } else if self.infos.len() > KEYED_PAST {
            for (i, (seen, _)) in self.infos.iter().enumerate() {
                self.by_keys.entry(Self::keys(seen)).or_insert(i);
            }
        }
    }
}

impl RaiseValues {
    /// The value `info` gives a name on the paths that set it, if some path does.
    fn set_part(info: &Option<FlowInfo>) -> Option<Option<FlowInfo>> {
        let info = info.as_ref()?;
        if info
            .value
            .as_ref()
            .is_none_or(|value| value.style.leaves_unset())
        {
            return None;
        }
        let mut info = info.clone();
        info.assume_initialized();
        Some(Some(info))
    }

    /// The paths, from the start of the statement's fork, that stand for the values: in the
    /// `k`-th, each name takes its `k`-th value, or its last if it has fewer. The paths that a
    /// value leaves a name unset on, only at assumed raise points, are left out when the name is
    /// set at every certain raise point and on every path of `others`, which go from the same
    /// mark, and at least one of those exists.
    ///
    /// This is deliberately optimistic: a path that exists only because an assumed point raised
    /// leaves a name unset only where something other than the statement not having bound it yet
    /// does, an earlier `del` or partial binding (see `Scopes::raise_values`). Keeping the unset of
    /// a name the statement has not bound yet needs an attribute read to raise, which is rare, and
    /// reports `finally` bodies that restore a value read from an attribute or a global as
    /// possibly uninitialized: 12 in the standard library, 3 in 13 packages and 4 in mypy_primer.
    /// In a loop, the entry the loop's head gives a name that is unset or only declared entering
    /// the loop counts as not bound yet even when the loop's body deletes the name, so that a back
    /// edge may carry the unset a `del` leaves: no loop in the standard library, the 13 packages,
    /// mypy_primer or Instagram deletes a name that a `try` statement in it binds and its `finally`
    /// body or handlers read, where nothing binds the name before the loop.
    fn into_paths(self, others: &[&Delta]) -> RaisePaths {
        let is_set = |info: &Option<FlowInfo>| info.as_ref().is_some_and(FlowInfo::is_settled);
        // For each name that the paths of `others` write, how many of them write it and how many
        // set it, and its entry on the first of them.
        let mut on_others: SmallMap<NameId, (usize, usize)> = SmallMap::new();
        for delta in others {
            for (id, info) in &delta.entries {
                let (written, set) = on_others.entry(*id).or_default();
                *written += 1;
                *set += usize::from(is_set(info));
            }
        }
        let on_first: SmallMap<NameId, &Option<FlowInfo>> = others
            .first()
            .map(|delta| delta.entries.iter().map(|(id, info)| (*id, info)).collect())
            .unwrap_or_default();
        let mut names: Vec<(NameId, Vec<Option<FlowInfo>>)> = self
            .names
            .into_iter()
            .map(|(id, (infos, start))| {
                // A path of `others` that does not write the name has its start's entry.
                let (written, set) = on_others.get(&id).copied().unwrap_or_default();
                let set_on_others = set == written && (written == others.len() || is_set(&start));
                let settle = (!others.is_empty() || infos.iter().any(|(_, certain)| *certain))
                    && set_on_others
                    && infos
                        .iter()
                        .filter(|(_, certain)| *certain)
                        .all(|(info, _)| is_set(info));
                let mut kept: Vec<Option<FlowInfo>> = infos
                    .iter()
                    .filter_map(|(info, certain)| {
                        if *certain || !settle || is_set(info) {
                            Some(info.clone())
                        } else {
                            Self::set_part(info)
                        }
                    })
                    .collect();
                if kept.is_empty() {
                    // Every value was left out, so the paths take one the others have.
                    kept.push(on_first.get(&id).map_or(&start, |info| *info).clone());
                }
                (id, kept)
            })
            .collect();
        // A name no point's path wrote has its start's value at every point, which the paths
        // keep by leaving it out; when the paths into the join all set it, they take the start's
        // value on the paths that set it, or its value on one of them if none does.
        for (id, start) in self.unwritten {
            if let Some(info) = on_first.get(&id)
                && on_others
                    .get(&id)
                    .is_some_and(|(_, set)| *set == others.len())
            {
                names.push((id, vec![Self::set_part(&start).unwrap_or((*info).clone())]));
            }
        }
        RaisePaths {
            names,
            facts: self.facts,
        }
    }
}

/// The states where a statement may raise, which all have the facts `facts`: each name takes each
/// of its values on one of them.
#[derive(Clone)]
struct RaisePaths {
    names: Vec<(NameId, Vec<Option<FlowInfo>>)>,
    facts: PathFacts,
}

impl RaisePaths {
    /// The states as one path of a merge, which joins every value of each name. Since the states
    /// share their facts, it joins them as it would join a path for each of them, without making
    /// a delta of every name for each.
    fn into_merge_path(self) -> MergePath {
        let mut more = SmallMap::new();
        let entries = self
            .names
            .into_iter()
            .map(|(id, infos)| {
                let mut infos = infos.into_iter();
                let first = infos
                    .next()
                    .expect("a name at the raise points has a value there");
                let rest: Vec<Option<FlowInfo>> = infos.collect();
                if !rest.is_empty() {
                    more.insert(id, rest);
                }
                (id, first)
            })
            .collect();
        MergePath {
            delta: Delta {
                entries,
                facts: self.facts,
            },
            unwritten: Unwritten::AtMark,
            more,
        }
    }
}

/// A `try` statement with a `finally` body whose body, `else` clause or `except` clauses we're
/// in.
#[derive(Clone, Debug)]
struct FinallyExits {
    /// The mark at the start of the statement, which stays open until its `finally` body ends.
    mark: Mark,
    /// How many loops were open at the start of the statement.
    loops_depth: usize,
    /// How many `with` bodies were open at the start of the statement. A flow that leaves the
    /// ones opened since exits their context managers before the `finally` body runs.
    with_depth: usize,
    exits: Vec<FinallyExit>,
}

/// Forget the facts of a path that depend on `name`, which the path deletes.
fn forget_facts_about_deleted(facts: &mut PathFacts, name: &Name) {
    facts.excluded_none_pairs.invalidate(name);
    facts
        .guarded_initializations
        .retain(|fact| fact.name != *name && (fact.active || fact.guard != *name));
}

/// How many flows had left the innermost loop and the innermost `try` statement with a `finally`
/// body, and how many raise points were recorded, when an `except ... as name` clause started,
/// so that its end can delete the name in the flows that left the clause (see
/// `Scopes::delete_handler_name`).
pub(crate) struct HandlerExitsStart {
    loop_exits: usize,
    finally_exits: usize,
    raise_points: u32,
}

/// The flows at the start of a `finally` body whose `try` statement has flows that left it
/// early. See [`BindingsBuilder::finish_finally`].
pub(crate) struct FinallyStart {
    /// The mark at the start of the `try` statement.
    mark: Mark,
    /// The mark at the start of the `finally` body, whose flow merges the flow that reached the
    /// end of the statement with the flows that left it early.
    start: Mark,
    /// The facts at the start of the `finally` body.
    start_facts: PathFacts,
    /// What the flow that reached the end of the statement changed since `mark`.
    normal: Delta,
    /// The flows that left the statement early.
    exits: Vec<FinallyExit>,
    /// The states, from `mark`, in which the body also runs because the statement raised, which
    /// it then raises again from its end: those of its `raise` statements, and those where it may
    /// raise.
    raised: Vec<Delta>,
    raise_points: Option<RaisePaths>,
}

/// What a `finally` body assigns, which decides what the code after its `try` statement takes
/// from the end of that body.
pub(crate) struct FinallyWrites {
    /// The names it assigns.
    pub(crate) names: SmallSet<Name>,
    /// The names whose attributes or items it assigns, with those attributes, or `None` if it
    /// assigns an item of the name.
    pub(crate) facets: SmallMap<Name, Option<SmallSet<Name>>>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum FlowBarrier {
    /// Allow flow information from containing scopes, and check for name initialization errors.
    AllowFlowChecked,
    /// Allow flow information from containing scopes, and skip checks for name initialization errors.
    AllowFlowUnchecked,
    BlockFlow,
}

/// View of a scope for `visit_scopes`
#[derive(Clone, Debug)]
struct ScopeView<'a> {
    lookup_depth: usize,
    scope: &'a Scope,
    flow_barrier: FlowBarrier,
}

/// The scopes a name lookup should consider, innermost first, each paired with
/// the barriers that have accumulated between it and the current scope.
///
/// Python's scoping rules are applied here rather than by callers. From
/// <https://docs.python.org/3/reference/executionmodel.html#resolution-of-names>:
/// the scope of names defined in a class block is limited to that block and
/// does not extend to the code blocks of methods, including comprehensions and
/// generator expressions. Annotation scopes and PEP 695 type alias scopes are
/// the exception and can see their enclosing class scope.
struct ScopeViews<I> {
    scopes: I,
    flow_barrier: FlowBarrier,
    /// Whether the scope the lookup starts from is one of the two kinds that
    /// can see an enclosing class body.
    from_annotation_like_scope: bool,
}

impl<'a, I: Iterator<Item = (usize, &'a Scope)>> Iterator for ScopeViews<I> {
    type Item = ScopeView<'a>;

    fn next(&mut self) -> Option<ScopeView<'a>> {
        loop {
            let (lookup_depth, scope) = self.scopes.next()?;
            if matches!(scope.kind, ScopeKind::Class(_))
                && !(lookup_depth == 0 || (self.from_annotation_like_scope && lookup_depth == 1))
            {
                // Class body scopes always have `flow_barrier =
                // AllowFlowChecked`, so skipping the update below is harmless.
                continue;
            }
            let view = ScopeView {
                lookup_depth,
                scope,
                flow_barrier: self.flow_barrier,
            };
            // The barrier describes what lies between the *next* scope and the
            // current one, so it is advanced after the view is built.
            self.flow_barrier = max(self.flow_barrier, scope.flow_barrier);
            return Some(view);
        }
    }
}

/// Collect names exposed to writes by global or nonlocal declarations, including nested scopes.
fn captured_writes(body: &[Stmt]) -> SmallSet<Name> {
    struct CapturedWrites(SmallSet<Name>);
    impl<'a> Visitor<'a> for CapturedWrites {
        fn visit_stmt(&mut self, stmt: &'a Stmt) {
            match stmt {
                Stmt::Global(x) => self.0.extend(x.names.iter().map(|name| name.id.clone())),
                Stmt::Nonlocal(x) => self.0.extend(x.names.iter().map(|name| name.id.clone())),
                _ => walk_stmt(self, stmt),
            }
        }
        fn visit_expr(&mut self, _: &'a Expr) {}
    }
    let mut visitor = CapturedWrites(SmallSet::new());
    visitor.visit_body(body);
    visitor.0
}

/// An active `with` body.
#[derive(Clone, Debug)]
struct WithBlock {
    /// Whether the body has encountered a live statement that may raise.
    may_raise: bool,
    /// The number of the scope's `raise_regions` open when the statement's first manager was
    /// entered, before the statement's own regions.
    raise_regions_depth: usize,
    /// The number of the statement's managers, each with a region.
    managers: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct Scope {
    range: TextRange,
    /// Things that are defined in this scope, statically, e.g. `x = 1` or `def f():`.
    /// Populated at the beginning before entering the scope.
    stat: Static,
    /// Things that are defined in this scope as they are reached.
    /// Initially starts out empty, but is populated as statements are encountered.
    /// Updated if there are multiple assignments. E.g. `x = 1; x = 2` would update the `x` binding twice.
    /// All flow bindings will have a static binding, _usually_ in this scope, but occasionally
    /// in a parent scope (e.g. for narrowing operations).
    flow: ScopeFlow,
    /// Are Flow types from containing scopes unreachable from this scope?
    ///
    /// Set when we enter a scope like a function body with deferred evaluation, where the
    /// values we might see from containing scopes may not match their current values.
    flow_barrier: FlowBarrier,
    /// What kind of scope is this? Used for a few purposes, including propagating
    /// information down from scopes (e.g. to figure out when we're in a class) and
    /// storing data from the current AST traversal for later analysis, especially
    /// self-attribute-assignments in methods.
    kind: ScopeKind,
    /// Stack of for/while loops we're in. Does not include comprehensions, which
    /// define a new scope.
    loops: Vec<Loop>,
    /// Stack of branches we're in. Branches occur anywhere that we split and later
    /// merge flows, including boolean ops, ternary operators, if and match statements,
    /// and exception handlers
    forks: Vec<Fork>,
    /// Tracking imports in the current scope (module-level only)
    imports: SmallMap<Name, ImportUsage>,
    /// Whether `from __future__ import annotations` is present (module-level only)
    has_future_annotations: bool,
    /// Tracking variables in the current scope (module, function, and method scopes)
    variables: SmallMap<Name, VariableUsage>,
    /// Depth of finally blocks we're in. Resets in new function scopes (PEP 765).
    finally_depth: usize,
    /// Depth of `try` statements we're in, counting their `except`, `else`, and `finally`
    /// clauses. Resets in a new scope, as CPython's check for `lazy` imports does (PEP 810).
    try_depth: usize,
    /// The first source position where relations cannot feed future cleanup or eager scopes.
    relations_start: TextSize,
    /// Stack of active `with` bodies. Resets in new function scopes.
    with_blocks: Vec<WithBlock>,
    /// Stack of active `try` bodies, recording the names bound by each one's `except`
    /// clauses. Resets in a new scope.
    try_fallbacks: Vec<SmallSet<Name>>,
    /// Stack of the `try` statements with `finally` bodies whose body, `else` clause or
    /// `except` clauses we're in. Each one records the flows that leave it early, which its
    /// `finally` body also runs on. Resets in a new scope.
    finally_exits: Vec<FinallyExits>,
    /// The `try` statements we're in whose blocks see the states where they may raise, innermost
    /// last. Resets in a new scope.
    raise_regions: Vec<RaiseRegion>,
    /// Names that are read but not locally defined in this scope — implicit captures
    /// from enclosing scopes. Populated during `init_current_static` from the
    /// `Definitions` phase. Used to seed flow entries for captured variables.
    implicit_captures: SmallSet<Name>,
    /// Names exposed to writes through `global` or `nonlocal` declarations in this body.
    /// This includes nested scopes, even when their definitions occur after a guard.
    captured_writes: SmallSet<Name>,
    /// Module definitions whose names overlap fallback builtins. These start in flow as implicit
    /// builtin imports, matching eager builtin injection without changing their static style.
    shadowed_implicit_builtins: SmallMap<Name, ModuleName>,
    /// All names marked `Final` in this scope. Used to prevent literal
    /// promotion so that `Final` variables preserve their literal types.
    final_names: SmallSet<Name>,
    /// Names marked `Final` with string literal values, e.g. `X: Final = "x"`.
    /// Used to resolve Final variable references in synthesized class field names.
    final_string_values: SmallMap<Name, String>,
    /// Names removed by a `del NAME` statement in this scope.
    deleted_names: SmallSet<Name>,
    /// For a function, its locals that only the `if` suites the configuration rules out bind
    /// and no nested function declares `nonlocal` (see `Static::stmts`), which never have a value,
    /// if it has any.
    unbound_locals: Option<Box<SmallSet<Name>>>,
    /// The values of the declarations of names that nothing has bound yet: annotations such as
    /// `x: int` (see `Scopes::is_not_bound_yet`), and `nonlocal` or `global` captures of names
    /// that have no value in the enclosing scope.
    declarations: SmallSet<Idx<Key>>,
}

impl Scope {
    /// How initialized a read finds `name`, which this scope owns as `static_info` and has no
    /// value of on the read's path, when the read is in this scope or across `flow_barrier`.
    ///
    /// A local that nothing reachable binds has no value, even for a nested scope that reads it
    /// later, and nor does a `nonlocal` capture of one. Otherwise, a read across a barrier, from a
    /// function or a class body in one, is deferred: it is taken to run after the module has been
    /// initialized, so it finds the names that the module binds, and likewise after some body that
    /// binds a `NestedGlobal` has run, which Pyrefly cannot know. A class-scope entry is only found
    /// by a postponed read, which runs after the class body. A read that is not deferred finds the
    /// name unset, as no path has bound it yet.
    fn static_initialization(
        &self,
        name: Hashed<&Name>,
        static_info: &StaticInfo,
        flow_barrier: FlowBarrier,
    ) -> InitializationStatus {
        if self
            .unbound_locals
            .as_ref()
            .is_some_and(|locals| locals.contains_hashed(name))
            || matches!(
                static_info.style,
                StaticStyle::MutableCapture(MutableCapture {
                    kind: MutableCaptureKind::Nonlocal,
                    target_never_bound: true,
                    ..
                })
            )
        {
            InitializationStatus::Uninitialized
        } else if static_info.implicit_import_module().is_some()
            || matches!(self.kind, ScopeKind::Class(_))
            || flow_barrier > FlowBarrier::AllowFlowChecked
        {
            InitializationStatus::Initialized
        } else if matches!(static_info.style, StaticStyle::NestedGlobal { .. }) {
            InitializationStatus::PossiblyUninitialized
        } else {
            InitializationStatus::Uninitialized
        }
    }

    fn new(range: TextRange, flow_barrier: FlowBarrier, kind: ScopeKind) -> Self {
        Self {
            range,
            stat: Default::default(),
            flow: Default::default(),
            flow_barrier,
            kind,
            loops: Default::default(),
            forks: Default::default(),
            imports: SmallMap::new(),
            has_future_annotations: false,
            variables: SmallMap::new(),
            finally_depth: 0,
            try_depth: 0,
            relations_start: TextSize::new(0),
            with_blocks: Vec::new(),
            try_fallbacks: Vec::new(),
            finally_exits: Vec::new(),
            raise_regions: Vec::new(),
            implicit_captures: SmallSet::new(),
            captured_writes: SmallSet::new(),
            shadowed_implicit_builtins: SmallMap::new(),
            final_names: SmallSet::new(),
            final_string_values: SmallMap::new(),
            deleted_names: SmallSet::new(),
            unbound_locals: None,
            declarations: SmallSet::new(),
        }
    }

    /// Whether only a declaration such as `x: int`, which annotates the name `id` without binding
    /// it, made its entry `info`: the entry of a declaration of the name while nothing had bound it
    /// yet, or, unchanged, the entry at the head of an open loop that the name entered with one. A
    /// `del` of the name keeps its value, so the entry of a name the scope has deleted is not only
    /// declared.
    fn is_only_declared(&self, id: NameId, info: &FlowInfo) -> bool {
        if self.deleted_names.contains(self.flow.name(id)) {
            return false;
        }
        info.value.as_ref().is_some_and(
            |value| matches!(value.idx, FlowIdx::Key(idx) if self.declarations.contains(&idx)),
        ) || self.loops.iter().any(|open| {
            open.declared_entering.contains(&id)
                && open
                    .head_entry_index(id)
                    .is_some_and(|i| info.is_unchanged_from(&open.head_entries[i].1))
        })
    }

    /// What the current path changed since `mark`, an open mark taken while `loops_depth` loops
    /// were open, as a read on the path sees each name: the names written since the mark or,
    /// while a loop opened since is still open, every name, since that loop's head may change
    /// any entry.
    fn entries_since(&self, mark: Mark, loops_depth: usize) -> Vec<(NameId, Option<FlowInfo>)> {
        if self.loops.len() == loops_depth {
            // Every open loop started before the mark, so no entry written since it is stale.
            return self.flow.snapshot_since(mark);
        }
        let deleted = self
            .flow
            .written_since(mark)
            .filter(|id| self.flow.get(*id).is_none())
            .map(|id| (id, None));
        self.flow
            .ids()
            .filter_map(|id| {
                let (info, stamp) = self.flow.get(id)?;
                Some((id, Some(self.seen(id, info, stamp).into_owned())))
            })
            .chain(deleted)
            .collect()
    }

    /// Record that the current path leaves the innermost `try` statement in `finally_exits`
    /// through `jump`, so that its `finally` body runs on it. That body continues the path when
    /// it finishes (see `Scopes::unwind`). A `raise` is recorded even inside a `try` body with
    /// `except` clauses or a `with` body within the statement: the clauses may not catch it, and
    /// the context manager may not suppress it.
    fn record_finally_exit(&mut self, jump: Jump) {
        let innermost = self
            .finally_exits
            .last()
            .expect("a `finally` body runs on the path");
        let facts = &self.flow.facts;
        if facts.has_terminated || facts.is_definitely_unreachable {
            return;
        }
        let delta = Delta {
            entries: self.entries_since(innermost.mark, innermost.loops_depth),
            facts: facts.clone(),
        };
        self.finally_exits
            .last_mut()
            .expect("the innermost statement is still open")
            .exits
            .push(FinallyExit { jump, delta });
    }

    pub(crate) fn annotation(range: TextRange) -> Self {
        Self::new(range, FlowBarrier::AllowFlowChecked, ScopeKind::Annotation)
    }

    pub(crate) fn type_alias(range: TextRange) -> Self {
        Self::new(range, FlowBarrier::AllowFlowChecked, ScopeKind::TypeAlias)
    }

    pub(crate) fn class_body(
        range: TextRange,
        indices: ClassIndices,
        name: Identifier,
        has_protocol_base: bool,
        docstring_range: Option<TextRange>,
    ) -> Self {
        Self::new(
            range,
            FlowBarrier::AllowFlowChecked,
            ScopeKind::Class(ScopeClass::new(
                name,
                indices,
                has_protocol_base,
                docstring_range,
            )),
        )
    }

    pub(crate) fn comprehension(range: TextRange) -> Self {
        Self::new(
            range,
            FlowBarrier::AllowFlowChecked,
            ScopeKind::Comprehension,
        )
    }

    pub(crate) fn function(range: TextRange, name: Identifier) -> Self {
        Self::new(
            range,
            FlowBarrier::BlockFlow,
            ScopeKind::Function(ScopeFunction::new(name)),
        )
    }
    pub(crate) fn lambda(range: TextRange, name: Identifier) -> Self {
        Self::new(
            range,
            FlowBarrier::AllowFlowUnchecked,
            ScopeKind::Function(ScopeFunction::new(name)),
        )
    }

    pub(crate) fn method(range: TextRange, name: Identifier) -> Self {
        Self::new(
            range,
            FlowBarrier::BlockFlow,
            ScopeKind::Method(ScopeMethod::new(name)),
        )
    }

    fn module(range: TextRange) -> Self {
        Self::new(range, FlowBarrier::AllowFlowChecked, ScopeKind::Module)
    }

    /// The flow keys of this function's parameters that are currently narrowed.
    fn narrowed_parameters(&self) -> Box<[Idx<Key>]> {
        let parameters = match &self.kind {
            ScopeKind::Function(scope) => &scope.parameters,
            ScopeKind::Method(scope) => &scope.parameters,
            _ => return Box::new([]),
        };
        parameters
            .keys()
            .filter_map(|name| match self.flow_info(Hashed::new(name))?.narrow {
                Some(FlowNarrow {
                    idx: FlowIdx::Key(idx),
                }) => Some(idx),
                _ => None,
            })
            .collect()
    }

    fn parameters_mut(&mut self) -> Option<&mut SmallMap<Name, ParameterUsage>> {
        match &mut self.kind {
            ScopeKind::Function(scope) => Some(&mut scope.parameters),
            ScopeKind::Method(scope) => Some(&mut scope.parameters),
            _ => None,
        }
    }

    fn class_key(&self) -> Option<Idx<KeyClass>> {
        match &self.kind {
            ScopeKind::Class(class_scope) => Some(class_scope.indices.class_idx),
            _ => None,
        }
    }

    fn class_docstring_range(&self) -> Option<TextRange> {
        match &self.kind {
            ScopeKind::Class(class_scope) => class_scope.docstring_range,
            _ => None,
        }
    }

    fn class_object_idx(&self) -> Option<Idx<Key>> {
        match &self.kind {
            ScopeKind::Class(class_scope) => Some(class_scope.indices.class_object_idx),
            _ => None,
        }
    }
}

impl Scope {
    /// A name's entry on the current path.
    fn flow_info(&self, name: Hashed<&Name>) -> Option<Cow<'_, FlowInfo>> {
        self.flow_info_of(self.flow.id(name)?)
    }

    fn flow_info_of(&self, id: NameId) -> Option<Cow<'_, FlowInfo>> {
        let (info, stamp) = self.flow.get(id)?;
        Some(self.seen(id, info, stamp))
    }

    /// An entry written at `stamp`, as a read on the current path sees it: through the head of
    /// every open loop that started after the write.
    fn seen<'a>(&'a self, id: NameId, info: &'a FlowInfo, stamp: u32) -> Cow<'a, FlowInfo> {
        if !self.flow.is_stale(stamp) {
            return Cow::Borrowed(info);
        }
        // The entry predates the innermost open loop, so at least that loop's head applies.
        let name = self.flow.name(id);
        let entered = self.loops.iter().filter(|l| stamp <= l.mark.time());
        Cow::Owned(entered.fold(info.clone(), |info, l| {
            l.head_entry(info, name, &self.stat, FlowIdx::LoopHead(l.head))
        }))
    }

    /// An entry the flow had at `mark`, written at `stamp`, as a read at the mark sees it. That is
    /// what a read now sees only while no loop that started after the mark is open, so that the
    /// open loops are the ones open at the mark.
    fn seen_at<'a>(
        &'a self,
        mark: Mark,
        id: NameId,
        info: &'a FlowInfo,
        stamp: u32,
    ) -> Cow<'a, FlowInfo> {
        debug_assert!(
            self.loops
                .last()
                .is_none_or(|l| l.mark.time() <= mark.time()),
            "no loop that started after the mark is open"
        );
        self.seen(id, info, stamp)
    }

    fn flow_value(&self, name: Hashed<&Name>) -> Option<FlowValue> {
        self.flow_info(name)?.value.clone()
    }

    /// Write a name's entry, computed from its current one.
    fn update_flow(
        &mut self,
        name: Hashed<&Name>,
        update: impl FnOnce(Option<Cow<FlowInfo>>) -> Option<FlowInfo>,
    ) {
        let id = self.flow.intern(name);
        if let Some(info) = update(self.flow_info_of(id)) {
            self.flow.write(id, Some(info));
        }
    }

    /// Assume `name` initialized on `path`, which continues from the live flow.
    fn assume_initialized_on_path(&self, path: &mut Delta, name: &Name) {
        let Some(id) = self.flow.id(Hashed::new(name)) else {
            return;
        };
        match path.entries.iter_mut().find(|(entry, _)| *entry == id) {
            Some((_, Some(info))) => info.assume_initialized(),
            Some((_, None)) => {}
            None => {
                if let Some(info) = self.flow_info_of(id) {
                    let mut info = info.into_owned();
                    info.assume_initialized();
                    path.entries.push((id, Some(info)));
                }
            }
        }
    }

    /// Replace a value and invalidate all relationships that depend on its previous value.
    fn define_value(&mut self, name: Hashed<&Name>, idx: Idx<Key>, style: FlowStyle) {
        let in_loop = !self.loops.is_empty();
        self.flow.facts.excluded_none_pairs.invalidate(name.key());
        // Reassigning a guarded name keeps it initialized, so only a guard write invalidates.
        // An active fact stays true because its name is initialized on this path.
        self.flow
            .facts
            .guarded_initializations
            .retain(|fact| fact.active || fact.guard != **name.key());
        self.update_flow(name, |info| {
            Some(match info {
                None => FlowInfo::new_value(idx, style),
                Some(info) => info.updated_value(idx, style, in_loop),
            })
        });
    }

    /// Take the live path since `start`, whose mark is the innermost open mark, returning the
    /// flow to that point.
    fn take_path(&mut self, start: &TestStart) -> Delta {
        Delta {
            entries: self.flow.take_since(start.mark),
            facts: mem::replace(&mut self.flow.facts, start.facts.clone()),
        }
    }

    /// Continue the live flow with `path`, which a path changed since the flow's current point.
    fn write_path(&mut self, path: Delta) {
        for (id, info) in path.entries {
            self.flow.write(id, info);
        }
        self.flow.facts = path.facts;
    }

    fn set_loop_floor(&mut self) {
        let floor = self.loops.last().map_or(0, |l| l.mark.time());
        self.flow.set_loop_floor(floor);
    }

    /// Write again the entry of a name a loop's test assigned, which invalidates the facts about
    /// the name again and gives the entry the loop prior, as `define_value` does here.
    fn replay_write(&mut self, id: NameId, mut info: FlowInfo) {
        info.loop_prior = if self.loops.is_empty() {
            info.idx()
        } else {
            self.flow_info_of(id)
                .map_or(info.loop_prior, |current| current.loop_prior)
        };
        let name = self.flow.name(id).clone();
        self.flow.facts.excluded_none_pairs.invalidate(&name);
        self.flow
            .facts
            .guarded_initializations
            .retain(|fact| fact.active || fact.guard != name);
        self.flow.write(id, Some(info));
    }
}

#[derive(Clone, Debug)]
struct ScopeTreeNode {
    scope: Scope,
    children: Vec<ScopeTreeNode>,
}

/// Determines if a range contains a position, inclusive on both ends.
fn contains_inclusive(range: TextRange, position: TextSize) -> bool {
    range.start() <= position && position <= range.end()
}

impl ScopeTreeNode {
    /// Return any flow barrier we hit in a child scope
    fn visit_available_definitions(
        &self,
        table: &BindingTable,
        position: TextSize,
        visitor: &mut impl FnMut(Idx<Key>),
    ) -> FlowBarrier {
        if !contains_inclusive(self.scope.range, position) {
            return FlowBarrier::AllowFlowChecked;
        }
        let mut flow_barrier = FlowBarrier::AllowFlowChecked;
        for node in &self.children {
            let hit_barrier = node.visit_available_definitions(table, position, visitor);
            flow_barrier = max(flow_barrier, hit_barrier);
        }
        if flow_barrier < FlowBarrier::BlockFlow {
            for (_, info) in self.scope.flow.final_entries() {
                if let Some(value) = info.value() {
                    visitor(value.idx.after_loops());
                }
            }
        }
        for (name, info) in &self.scope.stat.0 {
            if let Some(key) = table.types.0.key_to_idx(&info.as_key(name)) {
                visitor(key);
            }
        }
        max(flow_barrier, self.scope.flow_barrier)
    }

    fn collect_available_definitions(
        &self,
        table: &BindingTable,
        position: TextSize,
        collector: &mut SmallSet<Idx<Key>>,
    ) {
        self.visit_available_definitions(table, position, &mut |key| {
            collector.insert(key);
        });
    }

    /// The first definition range of `name` in the innermost scope that contains `position` and
    /// binds `name`. A scope's static table records the first definition of each name it binds.
    fn first_definition_range(&self, name: &Name, position: TextSize) -> Option<TextRange> {
        if !contains_inclusive(self.scope.range, position) {
            return None;
        }
        self.children
            .iter()
            .find_map(|node| node.first_definition_range(name, position))
            .or_else(|| self.scope.stat.0.get(name).map(|info| info.first_range))
    }
}

/// The receiver, source identifier and receiver policy of a method attribute assignment.
pub(crate) struct SelfAttrAssignTarget<'a> {
    pub(crate) receiver: &'a Expr,
    pub(crate) name: &'a Identifier,
    pub(crate) instance_only: bool,
}

/// Scopes keep track of the current stack of the scopes we are in.
#[derive(Clone, Debug)]
pub(crate) struct Scopes {
    scopes: Vec1<ScopeTreeNode>,
    /// When `keep_scope_tree` flag is on, the stack will maintain a tree of all the scopes
    /// throughout the program, even if the scope has already been popped. This is useful
    /// for autocomplete purposes.
    keep_scope_tree: bool,
    /// True when the module is a stub (`.pyi`).
    is_interface: bool,
    unset_nodes: UnsetNodes,
    /// Each loop's head (see `FlowIdx::LoopHead`).
    loop_heads: Vec<LoopHead>,
    /// The head of the loop being torn down, for the merge at its head.
    closing_loop_head: Option<LoopHeadId>,
    /// The values that the merge at the head of the loop being closed gave the flow after the
    /// loop in place of a head phi (see `BindingsBuilder::merge_names`).
    head_phi_values: SmallMap<Idx<Key>, FlowIdx>,
    /// The module's labels so far, by `LabelId` (see `BindingsBuilder::new_label`); they move to
    /// the bindings when binding ends.
    labels: Vec<Label>,
    facet_writes: FacetWrites,
    /// The module's lists of writes that phis join as reassignments so far, by `WrittenFacetsId`;
    /// they move to the bindings when binding ends.
    written_facets: Vec<Box<[Idx<Key>]>>,
    /// In the module beneath a partial shape-stub file, the names that the file also defines, with
    /// the bindings of the file's definitions, which reads of the names from module scope see.
    overlay_imports: SmallMap<Name, Idx<Key>>,
    /// The number of `try` statements with raise points open in any scope, so that code outside
    /// them skips looking for one.
    open_raise_regions: usize,
}

impl Scopes {
    pub(crate) fn module(range: TextRange, keep_scope_tree: bool, is_interface: bool) -> Self {
        let module_scope = Scope::module(range);
        Self {
            scopes: Vec1::new(ScopeTreeNode {
                scope: module_scope,
                children: Vec::new(),
            }),
            keep_scope_tree,
            is_interface,
            unset_nodes: UnsetNodes::default(),
            loop_heads: Vec::new(),
            closing_loop_head: None,
            head_phi_values: SmallMap::new(),
            labels: Vec::new(),
            facet_writes: FacetWrites::default(),
            written_facets: Vec::new(),
            overlay_imports: SmallMap::new(),
            open_raise_regions: 0,
        }
    }

    /// Make reads of `name` from module scope see `idx`, the partial shape-stub file's definition
    /// of `name`, rather than this module's.
    pub(crate) fn add_overlay_import(&mut self, name: Name, idx: Idx<Key>) {
        self.overlay_imports.insert(name, idx);
    }

    /// Whether the partial shape-stub file above this module defines `name`.
    pub(crate) fn has_overlay_import(&self, name: &Name) -> bool {
        self.overlay_imports.contains_key(name)
    }

    /// The module's labels, for the bindings.
    pub(crate) fn take_labels(&mut self) -> Vec<Label> {
        mem::take(&mut self.labels)
    }

    /// The module's lists of writes that phis join as reassignments, for the bindings.
    pub(crate) fn take_written_facets(&mut self) -> Vec<Box<[Idx<Key>]>> {
        mem::take(&mut self.written_facets)
    }

    fn current(&self) -> &Scope {
        &self.scopes.last().scope
    }

    fn new_loop_head(&mut self, range: TextRange) -> LoopHeadId {
        self.loop_heads.push(LoopHead {
            range,
            phis: Some(SmallMap::new()),
        });
        LoopHeadId((self.loop_heads.len() - 1) as u32)
    }

    /// Take a checkpoint of the current path, to restore or compare against. It must be
    /// restored or released before any fork or loop started earlier ends.
    pub(crate) fn checkpoint(&mut self) -> Checkpoint {
        let flow = &mut self.current_mut().flow;
        Checkpoint {
            mark: flow.mark(),
            facts: flow.facts.clone(),
        }
    }

    /// Return the current path to a checkpoint, and release it.
    pub(crate) fn restore(&mut self, checkpoint: Checkpoint) {
        let flow = &mut self.current_mut().flow;
        flow.roll_back(checkpoint.mark);
        flow.facts = checkpoint.facts;
        flow.release(checkpoint.mark);
    }

    /// Release a checkpoint without returning to it.
    pub(crate) fn release(&mut self, checkpoint: Checkpoint) {
        self.current_mut().flow.release(checkpoint.mark);
    }

    /// The names whose value changed since a checkpoint, which this releases: the names that
    /// the code bound since then assigned, such as a walrus target in a test.
    pub(crate) fn assigned_since(&mut self, checkpoint: Checkpoint) -> Vec<Name> {
        let value = |info: Option<&FlowInfo>| info.and_then(|info| Some(info.value.as_ref()?.idx));
        let scope = self.current();
        let assigned = scope
            .flow
            .entries_at(checkpoint.mark)
            .into_iter()
            .filter(|(id, before)| {
                let before =
                    before.map(|(info, stamp)| scope.seen_at(checkpoint.mark, *id, info, stamp));
                value(before.as_deref()) != value(scope.flow_info_of(*id).as_deref())
            })
            .map(|(id, _)| scope.flow.name(id).clone())
            .collect();
        self.release(checkpoint);
        assigned
    }

    /// The names that a boolean operation's paths, which start at the current point of the flow,
    /// assign, such as a walrus target in one of its operands.
    pub(crate) fn assigned_by(&self, bound: &BoundTest) -> Vec<Name> {
        let value = |info: Option<&FlowInfo>| info.and_then(|info| Some(info.value.as_ref()?.idx));
        let scope = self.current();
        [&bound.true_path, &bound.false_path]
            .into_iter()
            .filter_map(|TestPath(path)| match path {
                PathChange::Narrows(_) => None,
                PathChange::Delta(delta) => Some(delta),
            })
            .flat_map(|delta| &delta.entries)
            .filter(|(id, info)| value(info.as_ref()) != value(scope.flow_info_of(*id).as_deref()))
            .map(|(id, _)| scope.flow.name(*id).clone())
            .collect()
    }

    /// `bound`, the paths through a test, continued after code that ran after the test whatever
    /// it found and assigned `assigned`, such as a walrus target in the message of `prod_assert`.
    /// The paths' narrows and entries of those names describe the values the test saw, so the
    /// names keep the values that code gave them.
    pub(crate) fn without_assigned(&self, bound: BoundTest, assigned: &[Name]) -> BoundTest {
        let flow = &self.current().flow;
        let ids: SmallSet<NameId> = assigned
            .iter()
            .filter_map(|name| flow.id(Hashed::new(name)))
            .collect();
        let without = |TestPath(path): TestPath| {
            TestPath(match path {
                PathChange::Narrows(mut ops) => {
                    ops.0.retain(|name, _| !assigned.contains(name));
                    PathChange::Narrows(ops)
                }
                PathChange::Delta(mut delta) => {
                    delta.entries.retain(|(id, _)| !ids.contains(id));
                    for name in assigned {
                        delta.facts.excluded_none_pairs.invalidate(name);
                        delta
                            .facts
                            .guarded_initializations
                            .retain(|fact| fact.active || fact.guard != *name);
                    }
                    PathChange::Delta(delta)
                }
            })
        };
        BoundTest {
            true_path: without(bound.true_path),
            false_path: without(bound.false_path),
        }
    }

    /// Returns names that are implicit captures in the current scope:
    /// read in the body but not locally defined (not in static definitions).
    /// Parameters are excluded because they are in static definitions.
    pub(crate) fn implicit_capture_names(&self) -> SmallSet<Name> {
        let scope = self.current();
        scope
            .implicit_captures
            .iter()
            .filter(|name| scope.stat.0.get_hashed(Hashed::new(*name)).is_none())
            .cloned()
            .collect()
    }

    /// True if the first non-class scope defining this name is the module scope.
    pub(crate) fn is_defined_at_module_scope(&self, name: &Name) -> bool {
        for node in self.scopes.iter().rev() {
            let scope = &node.scope;
            if matches!(scope.kind, ScopeKind::Class(_)) {
                continue;
            }
            if scope.stat.0.contains_key(name) {
                return matches!(scope.kind, ScopeKind::Module);
            }
        }
        false
    }

    /// The range of the current (innermost) scope.
    pub(crate) fn current_scope_range(&self) -> TextRange {
        self.current().range
    }

    fn outer_capture_not_reassigned_after(
        scope: &Scope,
        name: Hashed<&Name>,
        inner_fn_range: TextRange,
    ) -> bool {
        scope
            .stat
            .0
            .get_hashed(name)
            .map(|s| s.last_range.start() < inner_fn_range.start())
            .unwrap_or(true)
    }

    /// Gather the outer scope's value and narrow idx for a captured variable.
    ///
    /// Walks outer scopes (skipping current and class scopes) to find the
    /// nearest scope with a flow entry for `name`. When the variable is
    /// not reassigned after `inner_fn_range`:
    /// - `value_idx`: the flow's current value binding (preserves rebindings
    ///   like `x = x.clone()` that happen before the nested definition).
    ///   Only propagated from local (non-module) scopes so that conditional
    ///   top-level shadowing keeps its existing behavior (the caller falls
    ///   back to the static binding via `idx_for_promise`).
    /// - `narrow_idx`: the narrow's idx, if the outer scope has an active
    ///   type-guard narrow (isinstance, is not None, etc.). Propagated from
    ///   any scope, including module scope, so that module-level guards like
    ///   `if x is None: raise` are visible inside nested functions.
    pub(crate) fn outer_capture_info(
        &self,
        name: Hashed<&Name>,
        inner_fn_range: TextRange,
    ) -> OuterCaptureInfo {
        for scope in self.iter_rev().skip(1) {
            if matches!(scope.kind, ScopeKind::Class(_)) {
                continue;
            }
            let is_module = matches!(scope.kind, ScopeKind::Module);
            if let Some(flow_info) = scope.flow_info(name) {
                let def_value = flow_info.value().map(|value| value.idx);
                if Self::outer_capture_not_reassigned_after(scope, name, inner_fn_range) {
                    return OuterCaptureInfo {
                        // Don't propagate value bindings from module scope.
                        value_idx: if is_module { None } else { def_value },
                        narrow_idx: flow_info.narrow.as_ref().map(|_| flow_info.idx()),
                        def_value,
                        reassigned_after: false,
                    };
                }
                return OuterCaptureInfo {
                    def_value,
                    reassigned_after: true,
                    ..OuterCaptureInfo::default()
                };
            }
            // Name is in stat but not flow — possibly uninitialized, don't propagate.
            if scope.stat.0.get_hashed(name).is_some() {
                return OuterCaptureInfo::default();
            }
        }
        OuterCaptureInfo::default()
    }

    pub(crate) fn in_module_scope(&self) -> bool {
        matches!(self.current().kind, ScopeKind::Module)
    }

    pub(crate) fn in_class_body(&self) -> bool {
        match self.current().kind {
            ScopeKind::Class(_) => true,
            _ => false,
        }
    }

    /// Receiver inference must not mutate a definition shared with another control-flow path.
    pub(crate) fn in_unconditional_class_body(&self) -> bool {
        self.in_class_body()
            && self.current().forks.is_empty()
            && self.current().loops.is_empty()
            && self.current().with_blocks.is_empty()
            && self.current().finally_depth == 0
    }

    /// Annotation-like scopes preserve eager class receiver bookkeeping. Function
    /// and comprehension bodies are barriers, just as they are for class-name lookup.
    pub(crate) fn classmethod_receivers(&self) -> Option<&ClassmethodReceiverState> {
        for scope in self.iter_rev() {
            match &scope.kind {
                ScopeKind::Class(class) => return class.classmethod_receivers.as_deref(),
                ScopeKind::Annotation | ScopeKind::TypeAlias => {}
                _ => return None,
            }
        }
        None
    }

    pub(crate) fn classmethod_receivers_mut(
        &mut self,
    ) -> Option<&mut Option<Box<ClassmethodReceiverState>>> {
        for scope in self.iter_rev_mut() {
            match &mut scope.kind {
                ScopeKind::Class(class) => return Some(&mut class.classmethod_receivers),
                ScopeKind::Annotation | ScopeKind::TypeAlias => {}
                _ => return None,
            }
        }
        None
    }

    pub(crate) fn mark_method_as_classmethod(
        &mut self,
        method_name: &Name,
        method_range: TextRange,
    ) {
        let ScopeKind::Class(class_scope) = &mut self.current_mut().kind else {
            unreachable!("a reassigned classmethod is only marked in a class body")
        };
        for attributes in [
            &mut class_scope.attributes_from_recognized_methods,
            &mut class_scope.attributes_from_other_methods,
        ] {
            if let Some(attributes) = attributes.get_mut(method_name) {
                for MethodAttribute { attribute, .. } in attributes.values_mut() {
                    if method_range.contains_range(attribute.range) {
                        attribute.receiver_kind = MethodSelfKind::Class;
                    }
                }
            }
        }
    }

    /// The `ClassDefId` of the current class body, if the innermost scope is one.
    pub(crate) fn current_class_def_index(&self) -> Option<ClassDefId> {
        match &self.current().kind {
            ScopeKind::Class(c) => Some(c.indices.def_index),
            _ => None,
        }
    }

    /// The `ClassDefId` that owns a bare name written in the current class body.
    /// Global and nonlocal captures belong to another scope, not to this class.
    pub(crate) fn current_class_field_owner(&self, name: &Name) -> Option<ClassDefId> {
        let class_index = self.current_class_def_index()?;
        (!self.is_mutable_capture(name)).then_some(class_index)
    }

    /// The flow keys of the current function's parameters that are currently narrowed.
    pub(crate) fn narrowed_parameters(&self) -> Box<[Idx<Key>]> {
        self.current().narrowed_parameters()
    }

    pub(crate) fn in_function_scope(&self) -> bool {
        self.iter_rev()
            .any(|scope| matches!(scope.kind, ScopeKind::Function(_) | ScopeKind::Method(_)))
    }

    /// Reconstruct the current `NestingContext` from the scope stack, with the indices that
    /// `def_paths` gave the classes and functions.
    pub(crate) fn nesting_context(&self, def_paths: &DefPaths) -> NestingContext {
        let index = |name: &Identifier| {
            def_paths
                .get(name.range)
                .expect("a class, function or lambda gets its path before its body is bound")
                .1
        };
        let mut ctx = NestingContext::toplevel();
        for node in self.scopes.iter() {
            match &node.scope.kind {
                ScopeKind::Class(c) => {
                    ctx = NestingContext::class(ShortIdentifier::new(&c.name), index(&c.name), ctx);
                }
                ScopeKind::Function(f) => {
                    ctx = NestingContext::function(
                        ShortIdentifier::new(&f.name),
                        index(&f.name),
                        ctx,
                    );
                }
                ScopeKind::Method(m) => {
                    ctx = NestingContext::function(
                        ShortIdentifier::new(&m.name),
                        index(&m.name),
                        ctx,
                    );
                }
                _ => {}
            }
        }
        ctx
    }

    pub(crate) fn current_static_contains(&self, name: &Name) -> bool {
        self.current().stat.0.contains_key(name)
    }

    /// Enter a with block.
    pub(crate) fn enter_with(&mut self, managers: usize) {
        let scope = self.current_mut();
        let raise_regions_depth = scope.raise_regions.len() - managers;
        debug_assert!(
            scope.raise_regions[raise_regions_depth..]
                .iter()
                .all(|region| region.with_body),
            "a `with` body starts inside its statement's regions"
        );
        scope.with_blocks.push(WithBlock {
            may_raise: false,
            raise_regions_depth,
            managers,
        });
    }

    /// Exit a with block, whose managers' exits run once its body is done, innermost first, and
    /// return whether an operation in its body may have raised. The managers before one may
    /// suppress what its exit raises, so the exits raise in all of the statement's regions but
    /// the last, which is its last manager's.
    pub(crate) fn exit_with(&mut self) -> bool {
        let block = self
            .current_mut()
            .with_blocks
            .pop()
            .expect("exit_with must match an active with body");
        self.raise_point_after_jump(Op::WithExit, block.raise_regions_depth + block.managers - 1);
        block.may_raise
    }

    /// Record a live statement that may raise in every active `with` body. An exception
    /// propagates through nested context managers until one of them suppresses it.
    pub(crate) fn record_may_raise_in_with(&mut self) {
        if self.current().flow.facts.has_terminated {
            return;
        }
        for block in &mut self.current_mut().with_blocks {
            block.may_raise = true;
        }
    }

    /// Enter a finally block (PEP 765).
    pub(crate) fn enter_finally(&mut self) {
        self.current_mut().finally_depth += 1;
    }

    /// Exit a finally block (PEP 765).
    pub(crate) fn exit_finally(&mut self) {
        self.current_mut().finally_depth -= 1;
    }

    /// Enter a `try` statement, including its `except`, `else`, and `finally` clauses.
    pub(crate) fn enter_try(&mut self) {
        self.current_mut().try_depth += 1;
    }

    /// Exit a `try` statement.
    pub(crate) fn exit_try(&mut self) {
        self.current_mut().try_depth -= 1;
    }

    /// Enter the body of a `try` statement with a `finally` body.
    pub(crate) fn enter_try_with_finally(&mut self) {
        let scope = self.current_mut();
        let loops_depth = scope.loops.len();
        let with_depth = scope.with_blocks.len();
        let mark = scope.flow.mark();
        scope.finally_exits.push(FinallyExits {
            mark,
            loops_depth,
            with_depth,
            exits: Vec::new(),
        });
    }

    /// Record that the current flow leaves every `try` statement and `with` body it is in,
    /// through a `return` or, if `is_raise`, an exception.
    pub(crate) fn record_try_exit(&mut self, is_raise: bool) {
        self.unwind(if is_raise { Jump::Raise } else { Jump::Return });
    }

    /// Record what a flow that leaves through `jump` passes on its way out, innermost first, up
    /// to the next `finally` body that runs on it: the exits of the context managers of the
    /// `with` bodies it leaves, then that `finally` body, which continues the flow from its end
    /// (see `BindingsBuilder::finish_finally`). Past the last `finally` body before its target, a
    /// `break` or a `continue` reaches its loop, and a `continue` tests the loop's condition again
    /// or fetches its next item.
    fn unwind(&mut self, jump: Jump) {
        let scope = self.current();
        let (finally_depth, with_depth) = match jump {
            Jump::Return | Jump::Raise => (0, 0),
            Jump::Loop(_) => {
                let innermost = scope
                    .loops
                    .last()
                    .expect("a `break` or a `continue` leaves an open loop");
                (innermost.finally_exits_depth, innermost.with_depth)
            }
        };
        // The context managers inside the statement of the next `finally` body exit before it
        // runs.
        let next_finally = scope
            .finally_exits
            .get(finally_depth..)
            .and_then(|statements| statements.last())
            .map(|statement| statement.with_depth);
        self.record_with_exits(next_finally.unwrap_or(with_depth));
        if next_finally.is_some() {
            self.current_mut().record_finally_exit(jump);
        } else if let Jump::Loop(exit) = jump {
            let scope = self.current_mut();
            let innermost = scope
                .loops
                .last_mut()
                .expect("a `break` or a `continue` leaves an open loop");
            let delta = Delta {
                entries: scope.flow.snapshot_since(innermost.mark),
                facts: scope.flow.facts.clone(),
            };
            innermost.exits.push((exit, delta));
            if matches!(exit, LoopExit::Continue) {
                self.record_retest();
            }
        }
    }

    /// Start keeping the raise points of a `try` statement whose fork has just started.
    pub(crate) fn enter_raise_region(&mut self, has_finally: bool, catches_all: bool) {
        let scope = self.current_mut();
        let fork = scope
            .forks
            .last()
            .expect("the fork of the `try` statement is open");
        let mark = fork.mark;
        let facts = fork.base.clone();
        let start = match scope.raise_regions.first() {
            Some(outermost) => outermost.start,
            None => scope.flow.start_raise_points(mark),
        };
        let first = scope.flow.raise_point_count();
        self.open_raise_regions += 1;
        let scope = self.current_mut();
        scope.raise_regions.push(RaiseRegion {
            mark,
            facts,
            start,
            first,
            body_end: None,
            has_finally,
            catches_all,
            with_body: false,
            prefix: Vec::new(),
        });
    }

    /// Start keeping the raise points of a `with` statement at `entry`, where its first context
    /// manager is entered: the later managers and the body run inside it, and the code after the
    /// statement runs after them if a manager suppresses the exception.
    pub(crate) fn enter_with_raise_region(&mut self, entry: &Checkpoint) {
        let scope = self.current_mut();
        let mark = entry.mark;
        let facts = entry.facts.clone();
        let start = match scope.raise_regions.first() {
            Some(outermost) => outermost.start,
            None => scope.flow.start_raise_points(mark),
        };
        let first = scope.flow.raise_point_count();
        let prefix = scope.flow.snapshot_since(mark);
        self.open_raise_regions += 1;
        self.current_mut().raise_regions.push(RaiseRegion {
            mark,
            facts,
            start,
            first,
            body_end: None,
            has_finally: false,
            catches_all: false,
            with_body: true,
            prefix,
        });
    }

    /// Note that the body of the innermost `try` statement with raise points is bound: its
    /// `except` clauses do not catch what its `else` and `except` clauses raise.
    pub(crate) fn finish_raise_region_body(&mut self) {
        let scope = self.current_mut();
        let count = scope.flow.raise_point_count();
        scope
            .raise_regions
            .last_mut()
            .expect("`finish_raise_region_body` must match `enter_raise_region`")
            .body_end = Some(count);
    }

    /// Stop keeping the raise points of the innermost `with` statement, whose body and exits are
    /// bound. Each of its `managers` started a region once it was entered, which has the points of
    /// assigning its target, of evaluating, entering and assigning the managers after it, of the
    /// body and of the exits of the managers after it: the managers up to that one may suppress
    /// them. A point belongs to the innermost of the statement's regions it reaches. Return their
    /// values, the first manager's first.
    pub(crate) fn exit_with_raise_regions(&mut self, managers: usize) -> Vec<SuppressedRaises> {
        let own_end = self.current().raise_regions.len() as u32;
        let mut raises: Vec<SuppressedRaises> = (0..managers)
            .map(|_| {
                let values = self.raise_values(RaisesOf::With { own_end });
                self.exit_raise_region();
                SuppressedRaises(values)
            })
            .collect();
        raises.reverse();
        raises
    }

    /// Stop keeping the raise points of the innermost statement with raise points.
    pub(crate) fn exit_raise_region(&mut self) {
        self.open_raise_regions -= 1;
        let scope = self.current_mut();
        scope
            .raise_regions
            .pop()
            .expect("`exit_raise_region` must match `enter_raise_region`");
        if scope.raise_regions.is_empty() {
            scope.flow.clear_raise_points();
        }
    }

    /// The values of the names at the raise points of the innermost statement with raise points
    /// that `of` names. `None` if no raise point reaches them.
    ///
    /// A name has the value of each point whose delta has it. A point's delta has every name its
    /// path wrote since the nearest earlier point of the statement, or since its start for the
    /// first point on a path, a root. So a name keeps its value from the start at some point
    /// exactly when some root's delta lacks it. Which of those values a certain point sees, when
    /// some point is assumed, takes one pass over the points (see `CertainSight`), so the join is
    /// linear in the points and their deltas.
    fn raise_values(&self, of: RaisesOf) -> Option<RaiseValues> {
        let scope = self.current();
        let depth = (scope.raise_regions.len() - 1) as u32;
        let region = scope
            .raise_regions
            .last()
            .expect("`raise_values` must be called in a `try` statement with raise points");
        let end = match of {
            RaisesOf::Handlers => region
                .body_end
                .expect("the clauses start once the body is bound"),
            RaisesOf::Finally | RaisesOf::With { .. } => scope.flow.raise_point_count(),
        };
        // The points that reach the clauses or body, with the kind they see each as. A `raise`
        // statement ends its path, so no point descends from one that is left out.
        let points: Vec<(u32, &RaisePoint, RaiseKind)> = scope
            .flow
            .raise_points(region.first, end)
            .iter()
            .zip(region.first..)
            .filter(|(point, _)| {
                point.reach.contains(&depth)
                    && match of {
                        RaisesOf::With { own_end } => point.reach.end.min(own_end) == depth + 1,
                        RaisesOf::Handlers | RaisesOf::Finally => true,
                    }
            })
            .filter_map(|(point, i)| {
                let kind = match of {
                    RaisesOf::Finally => point.kind.reaches_finally(),
                    RaisesOf::Handlers | RaisesOf::With { .. } => Some(point.kind),
                };
                Some((i, point, kind?))
            })
            .collect();
        if points.is_empty() {
            return None;
        }
        let is_root = |point: &RaisePoint| point.parent.is_none_or(|parent| parent < region.first);
        let roots = points.iter().filter(|(_, point, _)| is_root(point)).count();
        let any_certain = points.iter().any(|(_, _, kind)| kind.is_certain());
        let any_assumed = points.iter().any(|(_, _, kind)| !kind.is_certain());
        // A name that an earlier `del` or partial binding may have left unset is unset at a point
        // whether or not the point raises, so even an assumed point keeps it unset, as a certain
        // one does. A name with no entry, one whose entry only a declaration made, or one whose
        // entry a loop's head has only because the path entering the loop left it unset, is unset
        // there only because the statement has not bound it yet.
        let unset_elsewhere = |id: NameId, info: &Option<FlowInfo>| {
            info.as_ref().is_some_and(|info| {
                !info.is_settled()
                    && !info.is_unset_at_head(&scope.loops)
                    && !scope.is_only_declared(id, info)
            })
        };
        // A certain point has the values its path wrote last, at its own point or an earlier one.
        // That matters only for a value that leaves the name unset, and only when some point is
        // assumed.
        let sight = any_assumed.then(|| CertainSight::new(&points, region.first, end));
        // For each name, its values at the points, and the number of roots that have it.
        let mut values: SmallMap<NameId, (PointValues, usize)> = SmallMap::new();
        for (position, (_, point, kind)) in points.iter().enumerate() {
            let certain = kind.is_certain();
            for (id, info) in &point.delta {
                let (infos, rooted) = values.entry(*id).or_default();
                *rooted += usize::from(is_root(point));
                let seen = sight
                    .as_ref()
                    .is_some_and(|sight| sight.sees_write(position, *id));
                infos.add(info, certain || seen || unset_elsewhere(*id, info));
            }
        }
        // The entries at the start of the names written since then, found in one pass over the
        // writes where many names need theirs, as at the end of a `with` statement's body, whose
        // join runs before the flow goes back to the start.
        let written_at_start: Option<SmallMap<NameId, Option<(&FlowInfo, u32)>>> = (values.len()
            > KEYED_PAST)
            .then(|| scope.flow.entries_at(region.mark).into_iter().collect());
        let start_of = |id: NameId| match region.prefix.iter().find(|(written, _)| *written == id) {
            Some((_, info)) => info.clone(),
            None => {
                let at_start = match written_at_start
                    .as_ref()
                    .and_then(|written| written.get(&id))
                {
                    Some(entry) => *entry,
                    None => scope.flow.get_at(region.mark, id),
                };
                at_start
                    .map(|(info, stamp)| scope.seen_at(region.mark, id, info, stamp).into_owned())
            }
        };
        let mut names: SmallMap<NameId, (Vec<(Option<FlowInfo>, bool)>, Option<FlowInfo>)> = values
            .into_iter()
            .map(|(id, (mut infos, rooted))| {
                let start = start_of(id);
                if rooted < roots {
                    // A point whose path wrote the name nowhere since the start has the start's
                    // value.
                    let certain = sight.as_ref().is_none_or(|sight| sight.sees_start(id))
                        || start.as_ref().is_some_and(FlowInfo::is_settled)
                        || unset_elsewhere(id, &start);
                    infos.add(&start, certain);
                }
                (id, (infos.infos, start))
            })
            .collect();
        // Every point of the region has what the statement wrote before the region started, where
        // its path did not write it again.
        for (id, info) in &region.prefix {
            if !names.contains_key(id) {
                names.insert(*id, (vec![(info.clone(), true)], info.clone()));
            }
        }
        // The names the statement's paths wrote, which no point's path did: every point has their
        // values from the start. Those unset there only at assumed points may be set by the
        // paths into the join (see `RaiseValues::into_paths`).
        let mut unwritten = Vec::new();
        if !any_certain {
            // A `with` body's only path into the join is its own end.
            let written: Vec<NameId> = if region.with_body {
                scope.flow.written_since(region.mark).collect()
            } else {
                let fork = scope
                    .forks
                    .last()
                    .expect("the fork of the `try` statement is open");
                fork.branches
                    .iter()
                    .chain(
                        scope
                            .finally_exits
                            .last()
                            .into_iter()
                            .flat_map(|exits| exits.exits.iter().map(|exit| &exit.delta)),
                    )
                    .flat_map(|delta| delta.entries.iter().map(|(id, _)| *id))
                    .collect()
            };
            for id in written {
                let start = start_of(id);
                if !names.contains_key(&id)
                    && !unwritten.iter().any(|(seen, _)| *seen == id)
                    && !start.as_ref().is_some_and(FlowInfo::is_settled)
                    && !unset_elsewhere(id, &start)
                {
                    unwritten.push((id, start));
                }
            }
        }
        Some(RaiseValues {
            names,
            unwritten,
            facts: region.facts.clone(),
        })
    }

    /// The states where the innermost `try` statement with raise points may raise, which its
    /// `finally` body joins (see `raise_values`).
    pub(crate) fn finally_raise_paths(&self) -> FinallyRaises {
        FinallyRaises(self.raise_values(RaisesOf::Finally))
    }

    /// Start an `except` clause from the state `start`, at the start of its statement's fork,
    /// where the current flow is.
    pub(crate) fn start_handler(&mut self, start: &HandlerStart) {
        let flow = &mut self.current_mut().flow;
        match &start.0 {
            Some(delta) => {
                for (id, info) in &delta.entries {
                    flow.write(*id, info.clone());
                }
            }
            None => flow.facts.has_terminated = true,
        }
    }

    /// The index of the scope whose flow an exception raised here leaves: the current one or, for
    /// code that runs in place in a scope of its own, the nearest enclosing scope that is not such
    /// a scope. A comprehension runs in place, and so do the defaults of a `def` statement and the
    /// keywords of a `class` statement in their annotation scope. The body of a generator
    /// expression runs when the generator is iterated, which is taken to be where the expression
    /// is, as its walrus targets are.
    fn raising_scope_index(&self) -> usize {
        (0..self.scopes.len())
            .rev()
            .find(|i| match self.scopes[*i].scope.kind {
                ScopeKind::Comprehension | ScopeKind::Annotation => false,
                ScopeKind::Class(_)
                | ScopeKind::Function(_)
                | ScopeKind::Method(_)
                | ScopeKind::Module
                | ScopeKind::TypeAlias => true,
            })
            .expect("the module scope encloses every scope that runs in place")
    }

    /// The scope whose flow an exception raised here leaves (see `raising_scope_index`).
    fn raising_scope(&self) -> &Scope {
        &self.scopes[self.raising_scope_index()].scope
    }

    /// Whether an exception raised here reaches a `try` statement whose blocks see the states
    /// where it may raise.
    #[inline]
    pub(crate) fn in_raise_region(&self) -> bool {
        self.open_raise_regions > 0 && !self.raising_scope().raise_regions.is_empty()
    }

    /// Record the raise point of `op` where it runs, if it records one (see `Op::records`). Only
    /// `except` clauses see the point of a `raise` statement, which reaches a `finally` body as a
    /// flow that leaves the statement early instead (see `record_try_exit`): that knows when an
    /// `except` clause or a context manager catches it first. Reading an attribute or a name that
    /// may be missing is an assumed raise (see `RaiseKind::Assumed`).
    pub(crate) fn raise_point(&mut self, op: Op) {
        if self.open_raise_regions > 0 && op.records() {
            self.record_raise_point(None, Self::raise_kind(op));
        }
    }

    /// Record the raise point of `op`, which runs after a jump leaves the `try` statements open
    /// from depth `depth` on: only the ones outside it see it (see `raise_point`).
    fn raise_point_after_jump(&mut self, op: Op, depth: usize) {
        if op.records() {
            self.record_raise_point(Some(depth), Self::raise_kind(op));
        }
    }

    /// The kind of raise point that `op` records (see `raise_point`).
    fn raise_kind(op: Op) -> RaiseKind {
        if op == Op::Raise {
            RaiseKind::Raise
        } else if op == Op::Expression(Raise::Assumed) {
            RaiseKind::Assumed
        } else {
            RaiseKind::Certain
        }
    }

    /// How reading or deleting (`ctx`) `name` in the current scope may raise, which it does
    /// exactly when the name is unset. A name of the scope that every path has set cannot raise.
    /// One that a path may leave unset raises in the state of that path, so the raise is certain,
    /// even though the read is then counted as setting the name, and so is that of a name of the
    /// scope that no path has set. A class body reads a name it has not set from the enclosing
    /// scopes, but deletes it from its own namespace. A name of an enclosing scope or the builtins
    /// may be missing when the read runs, and so may one a star import or a `nonlocal` declaration
    /// brings in: its raise is assumed.
    pub(crate) fn unset_name_raise(&self, name: &Name, ctx: ExprContext) -> Raise {
        let scope = self.current();
        let is_own = match scope.stat.0.get(name) {
            Some(info)
                if matches!(
                    info.style,
                    StaticStyle::MutableCapture(_)
                        | StaticStyle::MergeableImport
                        | StaticStyle::ImplicitImport(_)
                ) =>
            {
                return Raise::Assumed;
            }
            Some(_) => {
                !matches!(scope.kind, ScopeKind::Class(_)) || matches!(ctx, ExprContext::Del)
            }
            None => false,
        };
        let info = scope.flow_info(Hashed::new(name));
        // The test of a loop reads a name that the loop's body deletes, and that is set entering
        // the loop, as the loop's head has it: unset only on the paths back to the head. Testing
        // the condition again raises on those paths (see `Retest`), and the first test does not.
        if ctx == ExprContext::Load
            && let Some(open) = scope.loops.last()
            && open.test_start.is_some()
            && let Some((node, _)) = open.deleted.get(name)
            && let Some(info) = &info
            && let Some(FlowValue {
                style: FlowStyle::MaybeInitialized(nodes),
                ..
            }) = &info.value
            && nodes.as_slice() == [*node]
        {
            return Raise::Never;
        }
        match info {
            Some(info) if info.is_settled() => Raise::Never,
            Some(_) => Raise::Certain,
            None if is_own => Raise::Certain,
            None => Raise::Assumed,
        }
    }

    /// Record a point of `kind` where an exception may be raised, for the enclosing `try`
    /// statements whose blocks see the state there (see `RaisePoint`): all of them, or those open
    /// outside depth `jump_depth` for an operation that runs once a jump has left the ones from
    /// there on. Unreachable code raises nothing.
    fn record_raise_point(&mut self, jump_depth: Option<usize>, kind: RaiseKind) {
        let i = self.raising_scope_index();
        let scope = &mut self.scopes[i].scope;
        let open = scope.raise_regions.len();
        let reach_end = jump_depth.unwrap_or(open);
        let regions = &scope.raise_regions[..reach_end];
        let (Some(outermost), Some(innermost)) = (regions.first(), regions.last()) else {
            return;
        };
        let facts = &scope.flow.facts;
        if facts.has_terminated || facts.is_definitely_unreachable {
            return;
        }
        let start = outermost.start;
        let first = innermost.first;
        // The exception passes the `finally` bodies of the statements it reaches, and not those
        // of the statements the jump left, which ran before it. One that a `try` statement's body
        // raises under a bare `except` clause reaches no statement outside.
        let reach = regions
            .iter()
            .rposition(|region| {
                region.has_finally || (region.catches_all && region.body_end.is_none())
            })
            .unwrap_or(0) as u32;
        scope.flow.record_raise_point(
            start,
            first,
            reach..reach_end as u32,
            reach_end < open,
            kind,
        );
    }

    /// Record the raise point of testing the innermost loop's condition again, or fetching its
    /// next item, on a path back to its head: the end of its body, or a `continue`. The retest
    /// runs at the loop's head, so only the `try` statements outside the loop see it. It reads the
    /// names in the condition again, which raise where they are unset (see `unset_name_raise`).
    fn record_retest(&mut self) {
        if !self.in_raise_region() {
            return;
        }
        let scope = self.current();
        let Some(innermost) = scope.loops.last() else {
            return;
        };
        let depth = innermost.raise_regions_depth;
        let retest = innermost.retest.clone();
        let name_raises: Vec<Raise> = retest
            .names
            .iter()
            .map(|name| self.unset_name_raise(name, ExprContext::Load))
            .collect();
        if retest.may_raise || name_raises.contains(&Raise::Certain) {
            self.raise_point_after_jump(Op::LoopRetest, depth);
        } else if name_raises.contains(&Raise::Assumed) && Op::LoopRetest.records() {
            self.record_raise_point(Some(depth), RaiseKind::Assumed);
        }
    }

    /// Record the raise point of exiting the context managers of the `with` bodies from `depth`
    /// on, which a flow leaving through a `return`, a `raise`, a `break` or a `continue` passes:
    /// their `__exit__` runs in the state the flow leaves. Only the `try` statements outside the
    /// innermost of those bodies see the innermost manager's exit, and the outer managers exit
    /// in the same state for fewer of them.
    fn record_with_exits(&mut self, depth: usize) {
        if let Some(innermost) = self
            .current()
            .with_blocks
            .get(depth..)
            .and_then(|blocks| blocks.last())
        {
            // The exits run innermost first, and the managers before one may suppress what its
            // exit raises (see `exit_with`).
            let depth = innermost.raise_regions_depth + innermost.managers - 1;
            self.raise_point_after_jump(Op::WithExit, depth);
        }
    }

    /// Enter the body of a `try` statement whose `except` clauses bind `fallbacks`.
    pub(crate) fn enter_try_body(&mut self, fallbacks: SmallSet<Name>) {
        self.current_mut().try_fallbacks.push(fallbacks);
    }

    /// Exit the body of a `try` statement.
    pub(crate) fn exit_try_body(&mut self) {
        self.current_mut()
            .try_fallbacks
            .pop()
            .expect("exit_try_body must match an active try body");
    }

    /// Check if the `except` clauses of the innermost `try` statement with `except` clauses
    /// whose body we're in bind `name`, so that an import of `name` there is an optional import.
    /// Only the innermost one counts, because its clauses are the ones that handle the failed
    /// import.
    pub(crate) fn has_try_fallback(&self, name: &Name) -> bool {
        self.current()
            .try_fallbacks
            .last()
            .is_some_and(|fallbacks| fallbacks.contains(name))
    }

    /// Check if we're in a finally block at the current scope level.
    /// This resets when entering a new function scope, so nested functions are OK.
    pub(crate) fn in_finally(&self) -> bool {
        self.current().finally_depth > 0
    }

    fn finally_depth(&self) -> usize {
        self.current().finally_depth
    }

    /// Check if we're inside a loop that was started inside the inner-most finally block
    pub(crate) fn loop_protects_from_finally_exit(&self) -> bool {
        self.current()
            .loops
            .last()
            .is_some_and(|l| l.finally_depth == self.current().finally_depth)
    }

    /// The range of the name of the innermost class, function or lambda whose body we are in.
    pub(crate) fn enclosing_definition(&self) -> Option<TextRange> {
        self.iter_rev().find_map(|scope| match &scope.kind {
            ScopeKind::Class(c) => Some(c.name.range),
            ScopeKind::Function(f) => Some(f.name.range),
            ScopeKind::Method(m) => Some(m.name.range),
            _ => None,
        })
    }

    /// Are we currently in a class body. If so, return the key for the class.
    pub(crate) fn current_class_key(&self) -> Option<Idx<KeyClass>> {
        self.current().class_key()
    }

    /// Return enclosing classes from innermost to outermost.
    pub(crate) fn enclosing_class_keys(&self) -> Vec<Idx<KeyClass>> {
        self.iter_rev().filter_map(Scope::class_key).collect()
    }

    /// The range of the docstring of the class whose body we are directly in, if it has one.
    pub(crate) fn current_class_docstring_range(&self) -> Option<TextRange> {
        self.current().class_docstring_range()
    }

    /// Are we anywhere inside a class? If so, return the class object idx.
    /// This function looks at enclosing scopes.
    pub(crate) fn enclosing_class_object_idx(&self) -> Option<Idx<Key>> {
        for scope in self.iter_rev() {
            if let Some(class_object_idx) = scope.class_object_idx() {
                return Some(class_object_idx);
            }
        }
        None
    }

    /// Check if we're directly in the body of a class with `Protocol` in its base class list
    pub(crate) fn is_in_protocol_class(&self) -> bool {
        for scope in self.iter_rev() {
            match &scope.kind {
                ScopeKind::Class(class_scope) => return class_scope.has_protocol_base,
                ScopeKind::Function(_) | ScopeKind::Method(_) => return false,
                _ => {}
            }
        }
        false
    }

    /// Check if a name is defined as a type parameter in any enclosing Annotation scope.
    pub(crate) fn name_shadows_enclosing_annotation_scope(&self, name: &Name) -> bool {
        // Skip the current scope, which we know isn't relevant to the check.
        for scope in self.iter_rev().skip(1) {
            if matches!(scope.kind, ScopeKind::Annotation) && scope.stat.0.get(name).is_some() {
                return true;
            }
        }
        false
    }

    pub(crate) fn function_predecessor_info(
        &self,
        name: &Name,
    ) -> Option<(FlowIdx, Idx<KeyDecoratedFunction>, bool)> {
        if let Some(value) = self.current().flow_value(Hashed::new(name))
            && let FlowStyle::FunctionDef {
                function_idx: fidx,
                is_overload,
                ..
            } = value.style
        {
            return Some((value.idx, fidx, is_overload));
        }
        None
    }

    pub(crate) fn last_func_def(&self) -> Option<&(Name, bool)> {
        self.current().flow.facts.last_func_def.as_ref()
    }

    pub(crate) fn set_last_func_def(&mut self, val: Option<(Name, bool)>) {
        self.current_mut().flow.facts.last_func_def = val;
    }

    fn current_mut(&mut self) -> &mut Scope {
        &mut self.current_mut_node().scope
    }

    fn current_mut_node(&mut self) -> &mut ScopeTreeNode {
        self.scopes.last_mut()
    }

    /// There is only one scope remaining, return it.
    pub(crate) fn finish(self) -> (ScopeTrace, UnsetNodes) {
        let (a, b) = self.scopes.split_off_last();
        assert_eq!(a.len(), 0);
        (ScopeTrace(b), self.unset_nodes)
    }

    pub(crate) fn has_import_name(&self, name: &Name) -> bool {
        let module_scope = self.scopes.first();

        match module_scope.scope.kind {
            ScopeKind::Module => module_scope.scope.imports.contains_key(name),
            _ => false,
        }
    }

    pub(crate) fn collect_module_unused_imports(&self) -> Vec<UnusedImport> {
        let module_scope = self.scopes.first();
        if !matches!(module_scope.scope.kind, ScopeKind::Module) {
            return Vec::new();
        }
        Self::collect_unused_imports(module_scope.scope.imports.clone())
    }

    /// Initialize the current scope's static definitions from its statements, returning the
    /// names that are local to a function body but have no binding, with the range of a
    /// definition (see `Static::stmts`).
    pub(crate) fn init_current_static(
        &mut self,
        x: &[Stmt],
        module_info: &Module,
        top_level: bool,
        lookup: &dyn LookupExport,
        sys_info: SysInfo,
        get_annotation_idx: &mut impl FnMut(ShortIdentifier) -> Idx<KeyAnnotation>,
    ) -> Vec<(Name, TextRange)> {
        let mut unreachable_locals = Vec::new();
        let mut initialize = |scope: &mut Scope, myself: Option<&Self>| {
            let is_function = matches!(scope.kind, ScopeKind::Function(_) | ScopeKind::Method(_));
            let (
                implicit_captures,
                shadowed_implicit_builtins,
                final_names,
                final_string_values,
                last_finally_or_class,
            ) = scope.stat.stmts(
                x,
                module_info,
                top_level,
                lookup,
                sys_info,
                get_annotation_idx,
                myself,
                is_function.then_some(&mut unreachable_locals),
            );
            let unbound_locals: SmallSet<Name> = unreachable_locals
                .iter()
                .filter(|(_, _, never_bound)| *never_bound)
                .map(|(name, _, _)| name.clone())
                .collect();
            scope.unbound_locals = (!unbound_locals.is_empty()).then(|| Box::new(unbound_locals));
            scope.implicit_captures = implicit_captures;
            scope.captured_writes = captured_writes(x);
            scope.shadowed_implicit_builtins = shadowed_implicit_builtins;
            scope.final_names = final_names;
            scope.final_string_values = final_string_values;
            scope.relations_start =
                last_finally_or_class.map_or(TextSize::new(0), |range| range.end());
            // Presize the flow, as its likely to need as much space as static.
            scope.flow.reserve(scope.stat.0.len());
        };
        if top_level {
            // In the top-level scope, `global` does nothing and `nonlocal` always fails, so we can
            // pass `None` to `initialize`
            let current = self.current_mut();
            initialize(current, None);
        } else {
            // If we are in any other scope, we want to pass `self` to `initialize`. To satisfy
            // the borrow checker, we pop the current scope first and then push it back after.
            // The scope is not finished, so it bypasses `pop`, which records it in the scope tree.
            let mut current = self
                .scopes
                .pop()
                .expect("a non-top-level scope has an enclosing scope");
            initialize(&mut current.scope, Some(self));
            self.scopes.push(current);
        }
        unreachable_locals
            .into_iter()
            .map(|(name, range, _)| (name, range))
            .collect()
    }

    /// Check if a name is declared as `Final` at module scope.
    pub(crate) fn is_final_at_module_scope(&self, name: &Name) -> bool {
        self.scopes.first().scope.final_names.contains(name)
    }

    /// Check if a name is declared as `Final` in the current (innermost) scope.
    pub(crate) fn is_final_in_current_scope(&self, name: &Name) -> bool {
        self.current().final_names.contains(name)
    }

    /// Look up a Final variable's string literal value in the current scope stack.
    /// Searches from the innermost scope outward, stopping at the first scope
    /// that binds the name, even if it's not Final.
    pub(crate) fn lookup_final_string_value(&self, name: &Name) -> Option<&str> {
        for node in self.scopes.iter().rev() {
            if let Some(value) = node.scope.final_string_values.get(name) {
                return Some(value.as_str());
            }
            if node.scope.stat.0.contains_key(name) {
                return None;
            }
        }
        None
    }

    pub(crate) fn push(&mut self, scope: Scope) {
        self.scopes.push(ScopeTreeNode {
            scope,
            children: Vec::new(),
        });
    }

    pub(crate) fn pop(&mut self) -> Scope {
        let ScopeTreeNode { scope, children } = self.scopes.pop().unwrap();
        debug_assert!(
            !scope.flow.has_open_marks(),
            "every mark taken in a scope is released before the scope ends"
        );
        if self.keep_scope_tree {
            self.current_mut_node().children.push(ScopeTreeNode {
                scope: scope.clone(),
                children,
            });
        }
        scope
    }

    pub(crate) fn push_function_scope(
        &mut self,
        range: TextRange,
        name: &Identifier,
        in_class: bool,
    ) {
        if in_class {
            self.push(Scope::method(range, name.clone()));
        } else {
            self.push(Scope::function(range, name.clone()));
        }
    }

    fn collect_unused_parameters(
        parameters: SmallMap<Name, ParameterUsage>,
    ) -> Vec<UnusedParameter> {
        parameters
            .into_iter()
            .filter_map(|(name, usage)| {
                if usage.used || usage.allow_unused {
                    None
                } else {
                    Some(UnusedParameter {
                        name,
                        range: usage.range,
                    })
                }
            })
            .collect()
    }

    fn collect_unused_imports(imports: SmallMap<Name, ImportUsage>) -> Vec<UnusedImport> {
        imports
            .into_iter()
            .filter_map(|(name, usage)| {
                if usage.used || usage.skip_unused_check {
                    None
                } else {
                    Some(UnusedImport {
                        name,
                        range: usage.range,
                    })
                }
            })
            .collect()
    }

    fn collect_unused_variables(variables: SmallMap<Name, VariableUsage>) -> Vec<UnusedVariable> {
        variables
            .into_iter()
            .filter_map(|(name, usage)| {
                if usage.used {
                    None
                } else {
                    Some(UnusedVariable {
                        name,
                        range: usage.range,
                    })
                }
            })
            .collect()
    }

    pub(crate) fn pop_function_scope(
        &mut self,
    ) -> (
        YieldsAndReturns,
        Option<SelfAssignments>,
        Vec<UnusedParameter>,
        Vec<UnusedVariable>,
    ) {
        let scope = self.pop();
        let unused_variables = Self::collect_unused_variables(scope.variables.clone());
        match scope.kind {
            ScopeKind::Method(method_scope) => {
                let instance_attributes = method_scope
                    .instance_attributes
                    .into_iter()
                    .map(|(name, attribute)| {
                        let final_flow = (!scope.flow.facts.has_terminated
                            && !scope.flow.facts.is_definitely_unreachable)
                            .then_some(&scope.flow);
                        let initialized = InitializationStatus::merge(
                            &mut self.unset_nodes,
                            final_flow
                                .into_iter()
                                .map(|flow| {
                                    (
                                        flow.facts.instance_attribute_initialization.get(&name),
                                        flow.facts.last_stmt_expr,
                                    )
                                })
                                .chain([(
                                    Some(method_scope.return_attribute_initialization.get(&name)),
                                    None,
                                )]),
                        );
                        (
                            name,
                            MethodAttribute {
                                attribute,
                                initialized,
                            },
                        )
                    })
                    .collect();
                (
                    method_scope.yields_and_returns,
                    Some(SelfAssignments {
                        method_name: method_scope.name.id,
                        instance_attributes,
                        nn_module_registrations: method_scope.nn_module_registrations,
                    }),
                    Self::collect_unused_parameters(method_scope.parameters),
                    unused_variables,
                )
            }
            ScopeKind::Function(function_scope) => (
                function_scope.yields_and_returns,
                None,
                Self::collect_unused_parameters(function_scope.parameters),
                unused_variables,
            ),
            unexpected => unreachable!("Tried to pop a function scope, but got {unexpected:?}"),
        }
    }

    fn iter_rev(&self) -> impl ExactSizeIterator<Item = &Scope> {
        self.scopes.iter().map(|node| &node.scope).rev()
    }

    /// Whether `name` here is the builtin that the `builtins` module defines: the innermost scope
    /// whose static table has the name holds it as that builtin, or no scope has it and the
    /// module that the builtins come from is `builtins`, and no body in the module declares the
    /// name `global`, which may bind it in the module.
    pub(crate) fn is_builtins_name(
        &self,
        name: &Name,
        lookup: &dyn LookupExport,
        current_module: ModuleName,
    ) -> bool {
        let module = match self.iter_rev().find_map(|scope| scope.stat.0.get(name)) {
            Some(static_info) => static_info.implicit_import_module(),
            None => builtin_module_for_name(lookup, current_module, name),
        };
        module == Some(ModuleName::builtins())
            && !self.scopes.first().scope.captured_writes.contains(name)
    }

    fn iter_rev_mut(&mut self) -> impl ExactSizeIterator<Item = &mut Scope> {
        self.scopes.iter_mut().map(|node| &mut node.scope).rev()
    }

    /// Finds the method scope in `self.scopes` that owns `receiver` as its receiver parameter.
    /// Returns `Some((method_index, crossed_method))` where:
    /// - `method_index` is the index in `self.scopes` of the `ScopeKind::Method`.
    /// - `crossed_method` is true if the receiver was reached across a nested method boundary
    ///   (plain closures do not count).
    ///
    /// Returns `None` if `receiver` is not attributed to any method's receiver (including when
    /// shadowed by a local variable or non-receiver parameter in an inner scope).
    fn find_receiver_method_index(&self, receiver: &Name) -> Option<(usize, bool)> {
        let mut crossed_method = false;
        for (i, node) in self.scopes.iter().enumerate().rev() {
            let scope = &node.scope;
            // Only function-like scopes provide receiver bindings. A `nonlocal` capture
            // refers to the enclosing binding instead of shadowing it.
            let binds_receiver = matches!(
                &scope.kind,
                ScopeKind::Method(_) | ScopeKind::Function(_) | ScopeKind::Comprehension
            ) && scope.stat.0.get(receiver).is_some_and(|info| {
                !matches!(
                    info.style,
                    StaticStyle::MutableCapture(MutableCapture {
                        kind: MutableCaptureKind::Nonlocal,
                        ..
                    })
                )
            });
            match &scope.kind {
                // Class bodies see local values, but enclosed functions skip the class namespace.
                ScopeKind::Class(_)
                    if i + 1 == self.scopes.len()
                        && scope.flow_info(Hashed::new(receiver)).is_some_and(|info| {
                            info.value().is_some()
                                && info.initialized() != InitializationStatus::Uninitialized
                        }) =>
                {
                    return None;
                }
                ScopeKind::Class(_) | ScopeKind::Annotation | ScopeKind::TypeAlias => {
                    // Intervening class namespaces and annotation/typealias scopes do not shadow
                    // lexical receiver variables in enclosed methods.
                }
                ScopeKind::Method(method_scope) if binds_receiver => {
                    // The receiver is a parameter, and every parameter is in the method's static
                    // scope, so a method's own receiver only matches here. Any other binding (e.g.
                    // a staticmethod parameter named `self`, or a secondary parameter) shadows
                    // outer receivers.
                    return method_scope
                        .self_name
                        .as_ref()
                        .is_some_and(|name| &name.id == receiver)
                        .then_some((i, crossed_method));
                }
                ScopeKind::Function(_) | ScopeKind::Comprehension if binds_receiver => {
                    return None;
                }
                ScopeKind::Function(_) | ScopeKind::Comprehension => {
                    // A plain closure is not a method boundary: it keeps the enclosing
                    // method's permissions (e.g. assigning `Final` fields from a helper
                    // defined inside `__init__`, which mypy also allows).
                }
                ScopeKind::Method(_) => {
                    crossed_method = true;
                }
                ScopeKind::Module => {
                    return None;
                }
            }
        }
        None
    }

    /// Record a receiver-attribute assignment inside its owning method scope.
    /// Returns whether the target was a receiver attribute.
    ///
    /// Repeated assignments accumulate values and retain the first annotation.
    /// Every method participates; field merging prioritizes recognized initializer
    /// methods and downstream checks diagnose unsupported implicit definitions.
    pub(crate) fn record_self_attr_assign(
        &mut self,
        x: &ExprAttribute,
        value: ExprOrBinding,
        annotation: Option<Idx<KeyAnnotation>>,
        has_value: bool,
    ) -> bool {
        self.record_self_attr_assign_named(
            SelfAttrAssignTarget {
                receiver: &x.value,
                name: &x.attr,
                instance_only: false,
            },
            value,
            annotation,
            has_value,
        )
    }

    /// Accumulate assignments to a matching method receiver, retaining the first annotation
    /// and definition range. Instance-only targets exclude classmethod receivers.
    /// Returns whether the assignment was recorded.
    pub(crate) fn record_self_attr_assign_named(
        &mut self,
        target: SelfAttrAssignTarget<'_>,
        value: ExprOrBinding,
        annotation: Option<Idx<KeyAnnotation>>,
        has_value: bool,
    ) -> bool {
        let SelfAttrAssignTarget {
            receiver,
            name,
            instance_only,
        } = target;
        let Expr::Name(receiver_name) = receiver else {
            return false;
        };
        let Some((method_idx, _)) = self.find_receiver_method_index(&receiver_name.id) else {
            return false;
        };
        let in_nested_function = self.scopes.iter().skip(method_idx + 1).any(|node| {
            matches!(
                node.scope.kind,
                ScopeKind::Function(_) | ScopeKind::Method(_)
            )
        });
        let scope = &mut self.scopes[method_idx].scope;
        let ScopeKind::Method(method_scope) = &mut scope.kind else {
            unreachable!("`find_receiver_method_index` returns the index of a method scope");
        };
        if instance_only && method_scope.receiver_kind != MethodSelfKind::Instance {
            return false;
        }
        if has_value && !in_nested_function {
            scope
                .flow
                .facts
                .instance_attribute_initialization
                .insert(name.id.clone(), InitializationStatus::Initialized);
        }
        if let Some(attr) = method_scope.instance_attributes.get_mut(&name.id) {
            // Accumulate subsequent assignments in the method.
            attr.values.push(value);
            attr.has_value |= has_value;
            attr.defined_in_method_body |= !in_nested_function;
            // Keep the first type annotation encountered in the method.
            if attr.annotation.is_none() {
                attr.annotation = annotation;
            }
        } else {
            // First time seeing this attribute in this method: record it.
            method_scope.instance_attributes.insert(
                name.id.clone(),
                InstanceAttribute {
                    values: vec![value],
                    annotation,
                    range: name.range,
                    receiver_kind: method_scope.receiver_kind,
                    has_value,
                    defined_in_method_body: !in_nested_function,
                },
            );
        }
        true
    }

    /// Record a local bound to the result of a `__new__` call inside `__new__`, such as
    /// `result = super().__new__(cls)`, so that attributes assigned on it count as
    /// initializing the new instance.
    pub(crate) fn record_new_instance_name(&mut self, name: &Name, value: &Expr) {
        if let ScopeKind::Method(method_scope) = &mut self.current_mut().kind
            && method_scope.name.id == dunder::NEW
            && let Expr::Call(call) = value
            && let Expr::Attribute(func) = &*call.func
            && func.attr.id == dunder::NEW
        {
            method_scope.new_instance_names.insert(name.clone());
        }
    }

    /// Record an attribute assignment on a local recorded by `record_new_instance_name`
    /// on the enclosing class.
    pub(crate) fn record_new_instance_attr_assign(&mut self, x: &ExprAttribute) {
        let Expr::Name(receiver) = &*x.value else {
            return;
        };
        let mut on_new_instance = false;
        for scope in self.iter_rev_mut() {
            match &mut scope.kind {
                ScopeKind::Method(method_scope) if !on_new_instance => {
                    if !method_scope.new_instance_names.contains(&receiver.id) {
                        return;
                    }
                    on_new_instance = true;
                }
                ScopeKind::Class(class_scope) if on_new_instance => {
                    class_scope
                        .attributes_set_on_new_instance
                        .insert(x.attr.id.clone());
                    return;
                }
                _ => {}
            }
        }
    }

    /// A deletion in the method body removes its initialization guarantee.
    pub(crate) fn record_self_attr_delete(&mut self, x: &ExprAttribute) {
        for scope in self.iter_rev_mut() {
            match &scope.kind {
                ScopeKind::Function(_) => return,
                ScopeKind::Method(method) => {
                    if method.self_name.as_ref().is_some_and(|self_name| {
                        matches!(&*x.value, Expr::Name(name) if name.id == self_name.id)
                    }) {
                        scope.flow.facts.instance_attribute_initialization.insert(
                            x.attr.id.clone(),
                            InitializationStatus::Uninitialized,
                        );
                    }
                    return;
                }
                _ => {}
            }
        }
    }

    /// Record the value of `self.register_buffer(...)` or `self.register_parameter(...)`.
    /// The enclosing class is checked for `torch.nn.Module` ancestry during solving.
    pub(crate) fn record_nn_module_registration(
        &mut self,
        receiver: &Expr,
        name: Name,
        kind: NNModuleRegistrationKind,
        value: Expr,
    ) {
        for scope in self.iter_rev_mut() {
            match &mut scope.kind {
                ScopeKind::Method(method_scope) => {
                    if let Some(self_name) = &method_scope.self_name
                        && matches!(receiver, Expr::Name(receiver_name) if receiver_name.id == self_name.id)
                    {
                        method_scope
                            .nn_module_registrations
                            .entry(name)
                            .or_default()
                            .push(NNModuleRegistration { kind, value });
                    }
                    return;
                }
                ScopeKind::Function(_) => return,
                _ => {}
            }
        }
    }

    /// Whether an assignment to `x` in an attribute-defining instance method may initialize a
    /// `Final` attribute, which it may until every path has initialized it. Assignments in a nested
    /// function or class are not checked against the method's flow.
    pub(crate) fn may_initialize_final_attr(&self, x: &ExprAttribute) -> bool {
        let Expr::Name(receiver) = &*x.value else {
            return false;
        };
        let Some((method_idx, crossed_method)) = self.find_receiver_method_index(&receiver.id)
        else {
            return false;
        };
        if crossed_method {
            // Permissions to write Final fields must not cross a nested-method boundary.
            return false;
        }
        let scope = &self.scopes[method_idx].scope;
        let ScopeKind::Method(method_scope) = &scope.kind else {
            unreachable!("`find_receiver_method_index` returns the index of a method scope");
        };
        let in_nested_scope = self.scopes.iter().skip(method_idx + 1).any(|node| {
            matches!(
                node.scope.kind,
                ScopeKind::Function(_) | ScopeKind::Method(_) | ScopeKind::Class(_)
            )
        });
        method_scope.receiver_kind == MethodSelfKind::Instance
            && (in_nested_scope
                || scope
                    .flow
                    .facts
                    .instance_attribute_initialization
                    .get(&x.attr.id)
                    != Some(&InitializationStatus::Initialized))
            && self.scopes[..method_idx]
                .iter()
                .rev()
                .find_map(|node| match &node.scope.kind {
                    ScopeKind::Class(class_scope) => Some(&class_scope.name.id),
                    _ => None,
                })
                .is_some_and(|class_name| {
                    is_attribute_defining_method(&method_scope.name.id, class_name)
                })
    }

    pub(crate) fn loop_depth(&self) -> usize {
        self.current().loops.len()
    }

    /// Check if we're currently in a comprehension scope (not a generator expression).
    pub(crate) fn in_comprehension(&self) -> bool {
        matches!(self.current().kind, ScopeKind::Comprehension)
    }

    /// The entry of `name` in the current flow after its narrow `idx`. A narrow should result from
    /// an operation that only narrows an existing value, not one that assigns a new value at
    /// runtime.
    fn narrowed_entry(&self, name: Hashed<&Name>, idx: Idx<Key>) -> FlowInfo {
        match self.current().flow_info(name) {
            None => FlowInfo::new_narrow(idx),
            Some(info) => info.updated_narrow(idx, self.loop_depth() != 0),
        }
    }

    /// The entry of `name` in the current flow after a write `idx` to one of its attributes or
    /// items: an assignment, a `del`, or a binding that forgets the narrows of some of them. The
    /// write narrows the name to its binding and joins the name's facet writes.
    fn facet_written_entry(&mut self, name: Hashed<&Name>, idx: Idx<Key>) -> FlowInfo {
        let mut info = self.narrowed_entry(name, idx);
        info.facet_writes = Some(self.facet_writes.push(idx, info.facet_writes));
        info
    }

    /// Build additional operations from relationships valid at their creation sites.
    pub(crate) fn implied_none_narrows(&self, narrow_ops: &NarrowOps) -> NarrowOps {
        self.current()
            .flow
            .facts
            .excluded_none_pairs
            .implied_narrows(narrow_ops)
    }

    /// Discard sequential relationships across paths with unknown intervening writes.
    pub(crate) fn clear_relational_facts(&mut self) {
        let flow = &mut self.current_mut().flow;
        flow.facts.excluded_none_pairs = ExcludedNonePairs::default();
        flow.facts.guarded_initializations.clear();
    }

    /// Track the binding from assigning a name in the current flow. Here "define" means:
    /// - any operation that actually binds a value at runtime (e.g. `x = 5`,
    ///   `x := 5`, `for x in ...`)
    /// - annotated assignment `x: int` which we model in the flow (but we remember
    ///   that `x` is uninitialized)
    ///
    /// A caller of this function promises to create a binding for `idx`.
    ///
    /// Returns a `NameWriteInfo` with information that bindings code may need,
    /// e.g. to validate against annotations and/or keep track of `Anywhere` bindings.
    pub(crate) fn define_in_current_flow(
        &mut self,
        name: Hashed<&Name>,
        idx: Idx<Key>,
        style: FlowStyle,
    ) -> Option<NameWriteInfo> {
        self.current_mut().define_value(name, idx, style);
        let static_info = self.current().stat.0.get_hashed(name)?;
        Some(static_info.as_name_write_info())
    }

    /// The module that a name absent from lexical scope implicitly imports, if any.
    fn implicit_module_for_name(
        &self,
        lookup: &dyn LookupExport,
        current_module: ModuleName,
        name: &Name,
    ) -> Option<ModuleName> {
        builtin_module_for_name(lookup, current_module, name)
    }

    /// Add a lazily-discovered builtin to the module's static scope.
    ///
    /// The binding is represented as an import so post-binding consumers that
    /// only inspect bindings can resolve it, but the implicit style lets export
    /// collection distinguish fallback builtins from real module definitions.
    pub(crate) fn add_implicit_import_to_module_static(
        &mut self,
        name: Hashed<&Name>,
        module: ModuleName,
    ) -> Key {
        let range = TextRange::default();
        let module_scope = &mut self.scopes.first_mut().scope;
        assert!(matches!(module_scope.kind, ScopeKind::Module));
        module_scope.stat.upsert(
            name.cloned(),
            range,
            StaticStyle::ImplicitImport(module),
            range,
            range,
            DefinitionSites::SomeValue,
        );
        Key::Import(Box::new((name.into_key().clone(), range)))
    }

    pub(crate) fn module_shadowed_implicit_builtins(&self) -> Vec<(Name, ModuleName)> {
        let module_scope = self.scopes.first();
        assert!(matches!(module_scope.scope.kind, ScopeKind::Module));
        module_scope
            .scope
            .shadowed_implicit_builtins
            .iter()
            .map(|(name, module)| (name.clone(), *module))
            .collect()
    }

    /// Whether the current scope declares `name` `global` and is the only body that binds it, with
    /// no binding of it in the module's own statements (see `StaticStyle::NestedGlobal`).
    pub(crate) fn binds_nested_global_alone(&self, name: &Name) -> bool {
        self.current().stat.0.get(name).is_some_and(|info| {
            info.sites.binds_value()
                && matches!(
                    &info.style,
                    StaticStyle::MutableCapture(MutableCapture {
                        kind: MutableCaptureKind::Global,
                        original: Ok(original),
                        ..
                    }) if matches!(original.style, StaticStyle::NestedGlobal { one_body: true })
                )
        })
    }

    /// The names of the module and the ranges of their `Anywhere` keys whose only bindings are in
    /// function or class bodies that declare them `global` (see `StaticStyle::NestedGlobal`).
    pub(crate) fn module_nested_globals(&self) -> Vec<(Name, TextRange)> {
        let module_scope = self.scopes.first();
        assert!(matches!(module_scope.scope.kind, ScopeKind::Module));
        module_scope
            .scope
            .stat
            .0
            .iter()
            .filter(|(_, info)| matches!(info.style, StaticStyle::NestedGlobal { .. }))
            .map(|(name, info)| (name.clone(), info.range))
            .collect()
    }

    pub(crate) fn get_current_flow_idx(&self, name: &Name) -> Option<FlowIdx> {
        self.current().flow_value(Hashed::new(name)).map(|v| v.idx)
    }

    /// PEP 572: walrus operators inside comprehensions bind to the enclosing
    /// non-comprehension scope. This method updates the flow of the nearest
    /// enclosing non-comprehension scope with the given name and binding idx.
    pub(crate) fn define_in_enclosing_non_comprehension_scope(
        &mut self,
        name: Hashed<&Name>,
        idx: Idx<Key>,
        style: FlowStyle,
    ) -> Option<NameWriteInfo> {
        let len = self.scopes.len();
        for i in (0..len - 1).rev() {
            if !matches!(self.scopes[i].scope.kind, ScopeKind::Comprehension) {
                self.scopes[i].scope.define_value(name, idx, style);
                // The enclosing scope's static table can lack the name, for example in a
                // lambda (its static table holds only its parameters) or a parameter
                // default. Then there is no write info.
                let static_info = self.scopes[i].scope.stat.0.get_hashed(name)?;
                return Some(static_info.as_name_write_info());
            }
        }
        unreachable!("the module scope encloses every comprehension")
    }

    /// Assume `name` initialized in the current flow.
    pub(crate) fn assume_initialized(&mut self, name: &Name) {
        self.current_mut().update_flow(Hashed::new(name), |info| {
            let mut info = info?.into_owned();
            info.assume_initialized();
            Some(info)
        });
    }

    /// Whether nothing has bound `name` yet on the current path: it has no entry, or one that leaves
    /// it unset only because nothing has bound it yet, the entry a loop's head gives a name the
    /// path entering the loop left unset or one that only a declaration made.
    pub(crate) fn is_not_bound_yet(&self, name: &Name) -> bool {
        let scope = self.current();
        let Some(id) = scope.flow.id(Hashed::new(name)) else {
            return true;
        };
        scope.flow_info_of(id).is_none_or(|info| {
            info.is_unset_at_head(&scope.loops) || scope.is_only_declared(id, &info)
        })
    }

    /// Record that the current entry of `name` is that of a declaration, such as `x: int` or a
    /// capture of a name with no value, of a name nothing has bound yet.
    pub(crate) fn record_declaration(&mut self, name: &Name) {
        let scope = self.current_mut();
        if let Some(FlowIdx::Key(idx)) = scope
            .flow
            .id(Hashed::new(name))
            .and_then(|id| scope.flow_info_of(id))
            .and_then(|info| info.value.as_ref().map(|value| value.idx))
        {
            scope.declarations.insert(idx);
        }
    }

    /// Count `name` as initialized on the rest of the current path after a read that checked
    /// whether it is and found `found`, which is `idx`. The read assigns nothing: if it found the
    /// name's entry in the current scope's flow, the entry keeps its value, its narrows and the
    /// facts about it, and only its initialization changes. A read that found the name elsewhere,
    /// in an enclosing scope or past a class body's entry for a name that is unset there, gives
    /// the current scope an entry whose value is `idx`, as an assignment would, and so does a read
    /// of an entry whose value is still a loop's head: the end of the loop may resolve the head to
    /// one value in the loop's raise points (see `resolve_head_phis`), and a handler that joins
    /// them would then lose the raise point of the read itself, where the name is unset.
    pub(crate) fn mark_initialized_after_read(
        &mut self,
        name: Hashed<&Name>,
        found: FlowIdx,
        idx: Idx<Key>,
    ) {
        if self.current().flow_info(name).is_some_and(|info| {
            info.idx() == found
                && matches!(info.value().map(|value| value.idx), Some(FlowIdx::Key(_)))
        }) {
            self.assume_initialized(name.key());
        } else {
            let style = self
                .flow_style_for_name(name.key())
                .map(FlowStyle::assume_initialized)
                .unwrap_or(FlowStyle::Other);
            self.define_in_current_flow(name, idx, style);
        }
    }

    /// Handle a delete operation by marking a name as uninitialized in this flow.
    ///
    /// Don't change the type if one is present - downstream we'll emit
    /// uninitialized local errors but keep using our best guess for the type.
    pub(crate) fn mark_as_deleted(&mut self, name: &Name) {
        let scope = self.current_mut();
        forget_facts_about_deleted(&mut scope.flow.facts, name);
        scope.update_flow(Hashed::new(name), |info| {
            let mut info = info?.into_owned();
            info.value.as_mut()?.style = FlowStyle::Uninitialized;
            Some(info)
        });
        scope.deleted_names.insert(name.clone());
    }

    /// Count the flows that have left the innermost loop and the innermost `try` statement with
    /// a `finally` body so far, and the raise points recorded, at the start of an
    /// `except ... as name` clause.
    pub(crate) fn handler_exits_start(&self) -> HandlerExitsStart {
        let scope = self.current();
        HandlerExitsStart {
            loop_exits: scope
                .loops
                .last()
                .map_or(0, |innermost| innermost.exits.len()),
            finally_exits: scope
                .finally_exits
                .last()
                .map_or(0, |innermost| innermost.exits.len()),
            raise_points: scope.flow.raise_point_count(),
        }
    }

    /// Delete `name` when control leaves the `except ... as name` clause that started at
    /// `start`, as Python does however it leaves: at the clause's end, in the flows that left it
    /// through `return`, `raise`, `break` or `continue`, and at the raise points recorded in it.
    /// The flows are the newest exits of the innermost loop and the innermost `try` statement
    /// with a `finally` body, the same ones as at the clause's start, since the clause closed
    /// any it opened. A `finally` body inside the clause has already joined its raise points.
    pub(crate) fn delete_handler_name(&mut self, start: HandlerExitsStart, name: &Name) {
        self.mark_as_deleted(name);
        let scope = self.current_mut();
        let Some(id) = scope.flow.id(Hashed::new(name)) else {
            return;
        };
        let loop_exits = scope
            .loops
            .last_mut()
            .into_iter()
            .flat_map(|innermost| &mut innermost.exits[start.loop_exits..])
            .map(|(_, delta)| delta);
        let finally_exits = scope
            .finally_exits
            .last_mut()
            .into_iter()
            .flat_map(|innermost| &mut innermost.exits[start.finally_exits..])
            .map(|exit| &mut exit.delta);
        let delete_in = |entries: &mut Vec<(NameId, Option<FlowInfo>)>| {
            for (entry_id, info) in entries {
                if *entry_id == id
                    && let Some(value) = info.as_mut().and_then(|info| info.value.as_mut())
                {
                    value.style = FlowStyle::Uninitialized;
                }
            }
        };
        for delta in loop_exits.chain(finally_exits) {
            forget_facts_about_deleted(&mut delta.facts, name);
            delete_in(&mut delta.entries);
        }
        for point in scope.flow.raise_points_from_mut(start.raise_points) {
            delete_in(&mut point.delta);
        }
    }

    /// The flow entry of `name` in the nearest scope where a read here sees it, by the same rules
    /// as reads (see `ScopeViews`): the scopes nested in a class body do not see the class body's
    /// names.
    fn get_flow_info(&self, name: &Name) -> Option<Cow<'_, FlowInfo>> {
        let name = Hashed::new(name);
        self.visit_scopes(|view| view.scope.flow_info(name))
    }

    /// Get the flow style for `name` in the current scope.
    ///
    /// Returns `None` if there is no current flow (which may mean the
    /// name is uninitialized in the current scope, or is not in scope at all).
    pub(crate) fn current_flow_style(&self, name: &Name) -> Option<FlowStyle> {
        Some(self.current().flow_value(Hashed::new(name))?.style.clone())
    }

    /// Get the flow idx for `name` in the current scope.
    ///
    /// Returns `None` if there is no current flow (which may mean the
    /// name is uninitialized in the current scope, or is not in scope at all).
    pub(crate) fn current_flow_idx(&self, name: &Name) -> Option<FlowIdx> {
        Some(self.current().flow_value(Hashed::new(name))?.idx)
    }

    /// Get the flow idx for `name` where the current fork's tests have all run: for the clauses
    /// of an `if` statement, the current path, which continues past every test; for any other
    /// fork, the flow at the fork's start.
    ///
    /// This is used to look up names for exhaustiveness bindings, which narrow by the negations
    /// of the fork's tests.
    ///
    /// Returns `None` if there is no active fork or the name has no entry there.
    pub(crate) fn current_fork_base_idx(&self, name: &Name) -> Option<FlowIdx> {
        let scope = self.current();
        let fork = scope.forks.last()?;
        let id = scope.flow.id(Hashed::new(name))?;
        if fork.clauses {
            return Some(scope.flow_info_of(id)?.idx());
        }
        let (info, stamp) = scope.flow.get_at(fork.mark, id)?;
        let base = scope.seen_at(fork.mark, id, info, stamp);
        // A name that the branch bound since the fork's start, such as a capture of the pattern
        // being bound, is looked up as it is now, as one with no entry at the start is.
        if let Some(current) = scope.flow_info_of(id)
            && current.value.as_ref().map(|value| value.idx)
                != base.value.as_ref().map(|value| value.idx)
        {
            return None;
        }
        Some(base.idx())
    }

    /// Record initialized names that the current branch assigns, given the narrows that
    /// decide whether the branch runs.
    pub(crate) fn guarded_initializations_for_current_branch(
        &self,
        narrow_ops: &NarrowOps,
    ) -> Option<GuardedBranch> {
        let (guard, test) = narrow_ops.as_value_test()?;
        let scope = self.current();
        let fork = scope
            .forks
            .last()
            .expect("guarded initialization requires an active fork");
        if scope.flow.facts.has_terminated || fork.range.start() < scope.relations_start {
            return None;
        }
        let guard_id = scope.flow.id(Hashed::new(guard))?;
        let (info, stamp) = scope.flow.get_at(fork.mark, guard_id)?;
        let base_value = scope
            .seen_at(fork.mark, guard_id, info, stamp)
            .value
            .clone()?;
        if Some(base_value.idx) != scope.flow_value(Hashed::new(guard)).map(|value| value.idx) {
            return None;
        }

        // A name the branch did not write has its entry at the fork.
        let mut written = scope.flow.entries_at(fork.mark);
        written.sort_unstable_by_key(|(id, _)| *id);
        let values: Vec<_> = written
            .into_iter()
            .filter_map(|(id, at_fork)| {
                let info = scope.flow_info_of(id)?;
                if info.initialized() == InitializationStatus::Initialized
                    && info.value().is_some()
                    && !at_fork.is_some_and(|(base, stamp)| {
                        let base = scope.seen_at(fork.mark, id, base, stamp);
                        base.initialized() == InitializationStatus::Initialized
                            && base.value().map(|value| value.idx)
                                == info.value().map(|value| value.idx)
                    })
                {
                    // A read that found the name possibly uninitialized marks it initialized
                    // without assigning it (see `mark_initialized_after_read`), so its value is
                    // the one at the fork, which may be a loop's head, and the branch assigns
                    // nothing. An assignment in this branch has a concrete key, even inside a loop.
                    let assigned = !at_fork.is_some_and(|(base, stamp)| {
                        scope
                            .seen_at(fork.mark, id, base, stamp)
                            .value()
                            .map(|value| value.idx)
                            == info.value().map(|value| value.idx)
                    });
                    Some((
                        scope.flow.name(id).clone(),
                        assigned.then(|| info.idx().after_loops()),
                    ))
                } else {
                    None
                }
            })
            .collect();
        if values.is_empty() {
            return None;
        }
        Some(GuardedBranch {
            guard: guard.clone(),
            test: test.clone(),
            guard_value: base_value.idx,
            values,
        })
    }

    /// Record that `names` are initialized wherever `guard`, just assigned a value at `range`, has
    /// passed `test`.
    pub(crate) fn guard_initializations_by_value(
        &mut self,
        guard: &Name,
        test: AtomicNarrowOp,
        names: Vec<Name>,
        range: TextRange,
    ) {
        let scope = self.current_mut();
        if scope.flow.facts.has_terminated || range.start() < scope.relations_start {
            return;
        }
        let Some(guard_value) = scope.flow_value(Hashed::new(guard)).map(|value| value.idx) else {
            return;
        };
        for name in names {
            let fact = GuardedInitialization {
                guard: guard.clone(),
                test: test.clone(),
                guard_value,
                name,
                value: None,
                active: false,
            };
            if fact.name != *guard && !scope.flow.facts.guarded_initializations.contains(&fact) {
                scope.flow.facts.guarded_initializations.push(fact);
            }
        }
    }

    /// Activate initialization facts and narrow unchanged assignments to their branch values.
    pub(crate) fn apply_guarded_initializations(&mut self, narrow_ops: &NarrowOps) -> NarrowOps {
        let scope = self.current_mut();
        let mut facts = mem::take(&mut scope.flow.facts.guarded_initializations);
        let mut implied = NarrowOps::new();
        for fact in &mut facts {
            if let Some((op, range)) = narrow_ops.0.get(&fact.guard)
                && op.implies(&fact.test)
            {
                // Calls can replace captured names without changing their flow bindings.
                if [&fact.guard, &fact.name]
                    .into_iter()
                    .any(|name| scope.captured_writes.contains(name))
                {
                    continue;
                }
                fact.active = true;
                // Read-only captures can establish initialization.
                // Type narrows require local values.
                if [&fact.guard, &fact.name].into_iter().any(|name| {
                    scope
                        .stat
                        .0
                        .get(name)
                        .is_none_or(|info| matches!(info.style, StaticStyle::MutableCapture(_)))
                }) {
                    continue;
                }
                if let Some(value) = &fact.value
                    && scope
                        .flow_value(Hashed::new(&fact.name))
                        .is_some_and(|current| current.idx == value.merged_value)
                {
                    implied.and(
                        fact.name.clone(),
                        NarrowOp::Atomic(
                            None,
                            AtomicNarrowOp::GuardedValue {
                                guard: value.guard,
                                value: value.value,
                            },
                        ),
                        *range,
                    );
                }
            }
        }
        scope.flow.facts.guarded_initializations = facts;
        implied
    }

    /// Return the current binding index and flow style for `name`, if it exists
    /// in any enclosing scope.
    pub(crate) fn binding_idx_for_name(&self, name: &Name) -> Option<(FlowIdx, FlowStyle)> {
        let info = self.get_flow_info(name)?;
        let value = info.value()?;
        Some((value.idx, value.style.clone()))
    }

    /// The latest binding of `name`: its most recent narrow, or else its value.
    pub(crate) fn current_idx_for_name(&self, name: &Name) -> Option<FlowIdx> {
        Some(self.get_flow_info(name)?.idx())
    }

    /// True when the currently visible binding is the module scope's binding.
    pub(crate) fn current_binding_is_module_binding(&self, name: &Name) -> bool {
        let Some((current_idx, _)) = self.binding_idx_for_name(name) else {
            return false;
        };
        let module_scope = self.scopes.first();
        assert!(matches!(module_scope.scope.kind, ScopeKind::Module));
        module_scope
            .scope
            .flow_value(Hashed::new(name))
            .map(|value| value.idx)
            == Some(current_idx)
    }

    /// Look up the FlowStyle for `name`, skipping class body scopes
    pub(crate) fn flow_style_for_name(&self, name: &Name) -> Option<FlowStyle> {
        let hashed = Hashed::new(name);
        self.visit_scopes(|view| Some(view.scope.flow_value(hashed)?.style.clone()))
    }

    /// The style with which an eager read of `name` in the current scope, which does not own the
    /// name, finds it in an enclosing scope, as `look_up_name_for_read` resolves the read: the
    /// style of the first value of the name that the read can see, or, in the scope that owns the
    /// name and has no value of it yet, the style of its initialization there (see
    /// `Scope::static_initialization`).
    fn enclosing_flow_style(&self, name: &Name) -> Option<FlowStyle> {
        let hashed = Hashed::new(name);
        self.visit_scopes(
            |ScopeView {
                 lookup_depth: _,
                 scope,
                 flow_barrier,
             }| {
                let is_class = matches!(scope.kind, ScopeKind::Class(_));
                if flow_barrier < FlowBarrier::BlockFlow
                    && let Some(value) = scope.flow_value(hashed)
                {
                    // An eager read skips a class body's name that is definitely unset.
                    if is_class
                        && !self.is_interface
                        && matches!(value.style, FlowStyle::Uninitialized)
                    {
                        return None;
                    }
                    return Some(value.style.clone());
                }
                if is_class || matches!(scope.kind, ScopeKind::Comprehension) {
                    return None;
                }
                let static_info = scope.stat.0.get_hashed(hashed)?;
                Some(
                    match scope.static_initialization(hashed, static_info, flow_barrier) {
                        InitializationStatus::Initialized => FlowStyle::Other,
                        InitializationStatus::PossiblyUninitialized => {
                            FlowStyle::PossiblyUninitialized
                        }
                        InitializationStatus::Uninitialized => FlowStyle::Uninitialized,
                        InitializationStatus::Deferred(nodes) => FlowStyle::MaybeInitialized(nodes),
                    },
                )
            },
        )
    }

    /// Whether a read of `name` here may see a value of it other than the one the flow shows. A read
    /// in the function or lambda that binds the name, or at a module's top level, is flow-sensitive.
    /// A read of a name that the reading function does not bind runs when the function is called,
    /// and finds the name in the nearest enclosing scope other than a class body that binds it, or
    /// in the builtins if none does. A `global` declaration sends the read to the module instead,
    /// and a `nonlocal` one to the nearest enclosing function that binds the name. By then, that
    /// scope may have run any of its bindings of the name, so the flow where it defines the
    /// function shows the value the read sees only if the scope binds the name once, before that
    /// definition.
    pub(crate) fn may_read_enclosing_binding(&self, name: &Name) -> bool {
        if !self.in_function_scope() {
            return false;
        }
        let name = Hashed::new(name);
        // Where the scope reached so far defines the function or lambda that contains the read.
        let mut defined_at = None;
        // Whether a `global` declaration sends the read past the enclosing functions.
        let mut global = false;
        for (depth, scope) in self.iter_rev().enumerate() {
            if depth > 0 && matches!(scope.kind, ScopeKind::Class(_)) {
                continue;
            }
            if let Some(info) = scope.stat.0.get_hashed(name)
                && info.implicit_import_module().is_none()
                && (!global || matches!(scope.kind, ScopeKind::Module))
            {
                match &info.style {
                    StaticStyle::MutableCapture(capture) => {
                        global = capture.kind == MutableCaptureKind::Global;
                    }
                    style => {
                        return defined_at.is_some_and(|defined_at| {
                            !(matches!(style, StaticStyle::SingleDef(_))
                                && info.range.end() <= defined_at)
                        });
                    }
                }
            }
            if matches!(scope.kind, ScopeKind::Function(_) | ScopeKind::Method(_)) {
                defined_at = Some(scope.range.start());
            }
        }
        false
    }

    /// Look up either `name` or `base_name.name` in the current scope, assuming we are
    /// in the module with name `module_name`. If it is a `SpecialExport`, return it (otherwise None)
    pub(crate) fn as_special_export(
        &self,
        name: &Name,
        base_name: Option<&Name>,
        current_module: ModuleName,
        lookup: &dyn LookupExport,
    ) -> Option<SpecialExport> {
        if let Some(base_name) = base_name {
            // Check to see whether there's an imported module `base_name` such that `base_name.name`
            // is a special export.
            let info = self.get_flow_info(base_name)?;
            match &info.value()?.style {
                FlowStyle::MergeableImport(m) => {
                    // For dotted imports like `import collections.abc`, the base module `collections`
                    // is also implicitly imported, so we should check that too.
                    let base_module = ModuleName::from_name(base_name);
                    lookup
                        .is_special_export(*m, name)
                        .or_else(|| lookup.is_special_export(base_module, name))
                }
                FlowStyle::ImportAs(m) => lookup.is_special_export(*m, name),
                FlowStyle::Import(m, upstream_name) => {
                    lookup.is_special_export(m.append(upstream_name), name)
                }
                _ => None,
            }
        } else if let Some(flow_info) = self.get_flow_info(name) {
            // `name` is in local flow. A narrow-only entry (no value binding) is not a special
            // export: it was never bound here, so we must not let it fall through to the implicit
            // builtin lookup below (which would treat e.g. a narrowed `len` as the builtin `len`).
            let value = flow_info.value()?;
            match &value.style {
                FlowStyle::MergeableImport(m) | FlowStyle::ImportAs(m) => {
                    lookup.is_special_export(*m, name)
                }
                FlowStyle::Import(m, upstream_name) => lookup.is_special_export(*m, upstream_name),
                _ => SpecialExport::new(name).filter(|special| special.defined_in(current_module)),
            }
        } else {
            // `name` is absent from lexical scope, so it may resolve to an implicit builtin.
            match self.look_up_name_for_read(
                Hashed::new(name),
                &Usage::Inspection,
                lookup,
                current_module,
            ) {
                // An already-materialized builtin, or a fresh builtin fallback: check whether the
                // resolving builtin module makes it a special export.
                NameReadInfo::Anywhere {
                    implicit_import_module: Some(module),
                    ..
                }
                | NameReadInfo::ImplicitImport { module } => lookup.is_special_export(module, name),
                NameReadInfo::Flow { .. }
                | NameReadInfo::Anywhere { .. }
                | NameReadInfo::NotFound => None,
            }
        }
    }

    fn add_to_current_static(&mut self, name: &Identifier, style: StaticStyle) {
        self.current_mut().stat.upsert(
            Hashed::new(name.id.clone()),
            name.range,
            style,
            name.range,
            name.range,
            DefinitionSites::SomeValue,
        )
    }

    /// Add a parameter to the current static.
    ///
    /// Callers must always define the name via a `Key::Definition` immediately
    /// afterward or downstream lookups may panic.
    pub(crate) fn add_parameter_to_current_static(
        &mut self,
        name: &Identifier,
        ann: Option<Idx<KeyAnnotation>>,
    ) {
        self.add_to_current_static(name, StaticStyle::SingleDef(ann))
    }

    /// Add a name to the current static scope.
    ///
    /// Callers must always define the name via a `Key::Definition` immediately
    /// afterward or downstream lookups may panic.
    pub(crate) fn add_name_to_current_static(&mut self, name: &Identifier) {
        self.add_to_current_static(name, StaticStyle::SingleDef(None))
    }

    /// Add an adhoc name - if it does not already exist - to the current static
    /// scope. If the name already exists, nothing happens.
    ///
    /// Callers must always define the name via a `Key::Definition` immediately
    /// afterward or downstream lookups may panic.
    ///
    /// Used to bind names in comprehension and lambda scopes, where we
    /// don't have `Definitions` to work from so we discover the names during
    /// the main AST traversal in bindings.
    pub(crate) fn add_lvalue_to_current_static(&mut self, x: &Expr) {
        self.current_mut().stat.expr_lvalue(x);
    }

    pub(crate) fn register_parameter(&mut self, name: &Identifier, allow_unused: bool) {
        if let Some(parameters) = self.current_mut().parameters_mut() {
            parameters.insert(
                name.id.clone(),
                ParameterUsage {
                    range: name.range,
                    used: false,
                    allow_unused,
                },
            );
        }
    }

    pub(crate) fn mark_parameter_used(&mut self, name: &Name) {
        for scope in self.iter_rev_mut() {
            if let Some(parameters) = scope.parameters_mut()
                && let Some(info) = parameters.get_mut(name)
            {
                info.used = true;
                break;
            }
        }
    }

    fn is_parameter_used(&self, name: &Name) -> bool {
        match &self.current().kind {
            ScopeKind::Function(scope) => {
                scope.parameters.get(name).is_some_and(|usage| usage.used)
            }
            ScopeKind::Method(scope) => scope.parameters.get(name).is_some_and(|usage| usage.used),
            _ => false,
        }
    }

    /// Check if a name is a parameter of the current scope.
    pub(crate) fn is_current_scope_parameter(&self, name: &Name) -> bool {
        match &self.current().kind {
            ScopeKind::Function(scope) => scope.parameters.contains_key(name),
            ScopeKind::Method(scope) => scope.parameters.contains_key(name),
            _ => false,
        }
    }

    /// The range of the definition that a `global` or `nonlocal` capture of `name` in the current
    /// scope refers to. `None` if `name` is not captured, or the captured name has no definition.
    pub(crate) fn captured_definition_range(&self, name: &Name) -> Option<TextRange> {
        match &self.current().stat.0.get(name)?.style {
            StaticStyle::MutableCapture(MutableCapture {
                original: Ok(original),
                ..
            }) if matches!(
                original.style,
                StaticStyle::Anywhere(_)
                    | StaticStyle::SingleDef(_)
                    | StaticStyle::NestedGlobal { .. }
            ) =>
            {
                Some(original.range)
            }
            _ => None,
        }
    }

    /// Check if a name is declared as `global` or `nonlocal` in the current scope.
    pub(crate) fn is_mutable_capture(&self, name: &Name) -> bool {
        self.current()
            .stat
            .0
            .get(name)
            .is_some_and(|info| matches!(info.style, StaticStyle::MutableCapture(_)))
    }

    pub(crate) fn register_import(&mut self, name: &Identifier) {
        self.register_import_internal(name, false);
    }

    pub(crate) fn register_import_with_star(&mut self, name: &Identifier) {
        self.register_import_internal(name, true);
    }

    pub(crate) fn register_future_import(&mut self, name: &Identifier) {
        self.register_import_internal(name, true);
    }

    pub(crate) fn set_has_future_annotations(&mut self) {
        // Only set on module scope, similar to register_import_internal
        if matches!(self.current().kind, ScopeKind::Module) {
            self.current_mut().has_future_annotations = true;
        }
    }

    /// Does the module have `from __future__ import annotations`?
    /// Most callers should use `BindingsBuilder::annotation_evaluation`.
    fn has_future_annotations(&self) -> bool {
        // Look up through scopes to find the module scope's flag
        for scope in self.iter_rev() {
            if matches!(scope.kind, ScopeKind::Module) {
                return scope.has_future_annotations;
            }
        }
        false
    }

    /// Register an import that uses the `X as X` pattern (e.g., `import os as os`
    /// or `from math import tau as tau`). Per the Python typing spec, this is an
    /// explicit re-export and should not be flagged as unused.
    /// See: https://typing.python.org/en/latest/spec/distributing.html#import-conventions
    pub(crate) fn register_reexport_import(&mut self, name: &Identifier) {
        self.register_import_internal(name, true);
    }

    fn register_import_internal(&mut self, name: &Identifier, skip_unused_check: bool) {
        if matches!(self.current().kind, ScopeKind::Module) {
            self.current_mut().imports.insert(
                name.id.clone(),
                ImportUsage {
                    range: name.range,
                    used: false,
                    skip_unused_check,
                },
            );
        }
    }

    pub(crate) fn mark_import_used(&mut self, name: &Name) {
        for scope in self.iter_rev_mut() {
            if let Some(info) = scope.imports.get_mut(name) {
                info.used = true;
                break;
            }
        }
    }

    pub(crate) fn register_variable(&mut self, name: &Identifier) {
        // Track variables in Module, Function, and Method scopes.
        // Module-level variables won't be reported as unused since they can be imported
        // by other modules, but function/method-level variables will be reported.
        if matches!(
            self.current().kind,
            ScopeKind::Module | ScopeKind::Function(_) | ScopeKind::Method(_)
        ) {
            // Don't track variables declared as `global` or `nonlocal` — they are
            // visible to other scopes and can't be considered locally unused.
            if self.is_mutable_capture(&name.id) {
                return;
            }
            // Preserve the `used` flag if the variable was already marked as used.
            // This handles cases like `foo = foo + 1` in loops where the variable
            // is read before being reassigned
            let was_used = self
                .current()
                .variables
                .get(&name.id)
                .is_some_and(|usage| usage.used)
                || self.is_parameter_used(&name.id)
                || self
                    .current()
                    .loops
                    .iter()
                    .any(|active| active.carried_reads.contains(&name.id));
            self.current_mut().variables.insert(
                name.id.clone(),
                VariableUsage {
                    range: name.range,
                    used: was_used,
                },
            );
        }
    }

    /// `value_idx` is the value the read resolved to in the current flow, if any.
    pub(crate) fn mark_variable_used(&mut self, name: &Name, value_idx: Option<FlowIdx>) {
        for scope in self.iter_rev_mut() {
            if let Some(info) = scope.variables.get_mut(name) {
                info.used = true;
                break;
            }
            if let Some(FlowIdx::Key(idx)) = value_idx {
                for active in scope.loops.iter_mut() {
                    if active.carried_phis.contains(&idx) {
                        active.carried_reads.insert(name.clone());
                    }
                }
            }
        }
    }

    /// Mark the start of the innermost loop's test.
    pub(crate) fn start_loop_test(&mut self) {
        let scope = self.current_mut();
        let start = scope.flow.mark();
        scope
            .loops
            .last_mut()
            .expect("a loop test belongs to an open loop")
            .test_start = Some(start);
    }

    /// Record the innermost loop's test's false path, which the path out of the loop follows.
    /// A name the test assigned leaves with the entry the test gave it. A name the test only
    /// narrowed leaves with its entry after the loop's merge, narrowed the same way: that entry's
    /// value is the loop-head value the test's narrows were made from.
    pub(crate) fn record_loop_test(&mut self, TestPath(false_path): TestPath, checked: Vec<Name>) {
        let scope = self.current_mut();
        let start = scope
            .loops
            .last_mut()
            .expect("a loop test belongs to an open loop")
            .test_start
            .take()
            .expect("the loop's test has started");
        let value = |info: Option<&FlowInfo>| info.and_then(|info| Some(info.value.as_ref()?.idx));
        let (exit, narrows, pairs) = match false_path {
            // A single test's own writes are on the live flow, and its false path narrows them.
            PathChange::Narrows(narrows) => {
                let assigned = scope
                    .flow
                    .entries_at(start)
                    .into_iter()
                    .filter_map(|(id, before)| {
                        let before =
                            before.map(|(info, stamp)| scope.seen_at(start, id, info, stamp));
                        let after = scope.flow_info_of(id)?;
                        (value(before.as_deref()) != value(Some(&after)))
                            .then(|| (id, TestExit::Assigned(after.into_owned())))
                    })
                    .collect();
                (assigned, narrows, ExcludedNonePairs::default())
            }
            PathChange::Delta(path) => {
                let exit = path
                    .entries
                    .into_iter()
                    .filter_map(|(id, info)| {
                        let info = info?;
                        let before = scope.flow.get_at(start, id).map(|(before, stamp)| {
                            scope.seen_at(start, id, before, stamp).into_owned()
                        });
                        let exit = if value(before.as_ref()) != value(Some(&info)) {
                            TestExit::Assigned(info)
                        } else {
                            TestExit::Narrowed(info.narrow, info.chain)
                        };
                        Some((id, exit))
                    })
                    .collect();
                (exit, NarrowOps::new(), path.facts.excluded_none_pairs)
            }
        };
        scope.flow.release(start);
        let innermost = scope
            .loops
            .last_mut()
            .expect("a loop test belongs to an open loop");
        innermost.test_exit = exit;
        innermost.test_exit_narrows = narrows;
        innermost.test_exit_pairs = pairs;
        innermost.test_exit_checked = checked;
    }

    /// Leave the innermost loop through `exit` from the current flow, which reaches the loop once
    /// it has run the `finally` bodies of the statements it leaves (see `unwind`).
    ///
    /// Return a bool indicating whether we were in a loop (if we weren't, we do nothing).
    fn add_loop_exit(&mut self, exit: LoopExit) -> bool {
        if self.current().loops.is_empty() {
            return false;
        }
        // The flow leaves the constructs opened in the loop, whose `finally` bodies run on it,
        // on its way to the loop's head or out of the loop.
        self.unwind(Jump::Loop(exit));
        let scope = self.current_mut();
        scope.flow.facts.has_terminated = true;
        scope.flow.facts.terminated_by_raise = false;
        scope.flow.facts.is_definitely_unreachable = true;
        true
    }

    fn finish_loop(&mut self) -> Loop {
        assert!(self.loop_depth() > 0);
        let scope = self.current_mut();
        let finished = scope.loops.pop().unwrap();
        scope.set_loop_floor();
        finished
    }

    pub(crate) fn mark_flow_termination(&mut self, kind: TerminationKind) {
        let flow = &mut self.current_mut().flow;
        flow.facts.has_terminated = true;
        flow.facts.terminated_by_raise = kind.raises();
        if !matches!(kind, TerminationKind::StaticTest) {
            flow.facts.is_definitely_unreachable = true;
        }
    }

    pub(crate) fn set_definitely_unreachable(&mut self, is_definitely_unreachable: bool) {
        self.current_mut().flow.facts.is_definitely_unreachable = is_definitely_unreachable;
    }

    /// Snapshot the current flow's termination state, leaving it unchanged. Pass the
    /// result back to [`Self::restore_termination`].
    ///
    /// Both flags must move together: `is_unreachable_from_static_test` is defined as
    /// terminated-but-not-definitely-unreachable, so restoring only one of them puts the
    /// flow in a state that suppresses diagnostics meant for version-gated code.
    fn save_termination(&self) -> (bool, bool) {
        let flow = &self.current().flow;
        (
            flow.facts.has_terminated,
            flow.facts.is_definitely_unreachable,
        )
    }

    /// [`Self::save_termination`], then mark the flow as not terminated.
    pub(crate) fn take_termination(&mut self) -> (bool, bool) {
        let saved = self.save_termination();
        let flow = &mut self.current_mut().flow;
        flow.facts.has_terminated = false;
        flow.facts.is_definitely_unreachable = false;
        saved
    }

    pub(crate) fn restore_termination(
        &mut self,
        (has_terminated, is_definitely_unreachable): (bool, bool),
    ) {
        let flow = &mut self.current_mut().flow;
        flow.facts.has_terminated = has_terminated;
        flow.facts.is_definitely_unreachable = is_definitely_unreachable;
    }

    /// Check if the current flow has definitely terminated (e.g., after a return, raise, break, or continue)
    pub(crate) fn is_definitely_unreachable(&self) -> bool {
        self.current().flow.facts.is_definitely_unreachable
    }

    /// Check if the current flow is unreachable due to a statically-evaluated test
    /// (e.g., `if sys.platform != "darwin": return 0` on linux). In this state,
    /// `has_terminated` is true but `is_definitely_unreachable` is false because the
    /// code may be reachable in other environments.
    pub(crate) fn is_unreachable_from_static_test(&self) -> bool {
        self.current().flow.facts.has_terminated
            && !self.current().flow.facts.is_definitely_unreachable
    }

    /// Set or clear the last statement expression key for the current flow.
    ///
    /// This is used for type-based termination (accounting for flows that
    /// ended in a `Never` or `NoReturn` value) in Phi-nodes when merging flows.
    ///
    /// Should be set to Some(key) for StmtExpr and for the `BranchEnd` of an `if` suite, and None
    /// for other statements.
    pub(crate) fn set_last_stmt_expr(&mut self, key: Option<Idx<Key>>) {
        self.current_mut().flow.facts.last_stmt_expr = key;
    }

    pub(crate) fn last_stmt_expr(&self) -> Option<Idx<Key>> {
        self.current().flow.facts.last_stmt_expr
    }

    pub(crate) fn has_terminated(&self) -> bool {
        self.current().flow.facts.has_terminated
    }

    /// Whether the current flow terminated by raising, as opposed to `return`/`break`/
    /// `continue`. Only a raise can be swallowed by an enclosing `with`.
    pub(crate) fn terminated_by_raise(&self) -> bool {
        self.current().flow.facts.terminated_by_raise
    }

    /// Control flow leaving a `with` body may resume after the `with` if the context
    /// manager suppresses the exception, which we only know once we know the type of
    /// `__exit__`. Make the flow live again, deferring termination calculation to
    /// the solving stage.
    pub(crate) fn resume_after_with(&mut self, last_statement_key: Idx<Key>) {
        let flow = &mut self.current_mut().flow;
        flow.facts.has_terminated = false;
        flow.facts.terminated_by_raise = false;
        flow.facts.is_definitely_unreachable = false;
        flow.facts.last_stmt_expr = Some(last_statement_key);
    }

    /// Whenever we enter the scope of a method *and* we see a matching
    /// parameter, we record the name of it so that we can detect `self` assignments
    /// that might define class fields.
    pub(crate) fn set_self_name_if_applicable(
        &mut self,
        self_name: Option<Identifier>,
        receiver_kind: MethodSelfKind,
    ) {
        if let Scope {
            kind: ScopeKind::Method(method_scope),
            ..
        } = self.current_mut()
        {
            method_scope.self_name = self_name;
            method_scope.receiver_kind = receiver_kind;
        }
    }

    /// Whenever we exit a function definition scope that was a method where we accumulated
    /// assignments to `self`, we need to record those assignments on the parent class scope;
    /// they may later be used to define class fields.
    pub(crate) fn record_self_assignments_if_applicable(
        &mut self,
        self_assignments: Option<SelfAssignments>,
    ) {
        if let Some(self_assignments) = self_assignments
            && let ScopeKind::Class(class_scope) = &mut self.current_mut().kind
        {
            class_scope.add_attributes_defined_by_method(
                self_assignments.method_name,
                self_assignments.instance_attributes,
                self_assignments.nn_module_registrations,
            );
        }
    }

    fn current_yields_and_returns_mut(&mut self) -> Option<&mut YieldsAndReturns> {
        for scope in self.iter_rev_mut() {
            match &mut scope.kind {
                ScopeKind::Function(scope) => return Some(&mut scope.yields_and_returns),
                ScopeKind::Method(scope) => return Some(&mut scope.yields_and_returns),
                _ => {}
            }
        }
        None
    }

    /// The attributes of the current method's receiver that a `finally` body assigns directly,
    /// outside any nested block, with their status over the method's `return`s so far. `None` if
    /// it assigns none.
    pub(crate) fn finally_return_statuses(
        &self,
        finally: &[Stmt],
    ) -> Option<SmallMap<Name, InitializationStatus>> {
        let ScopeKind::Method(ScopeMethod {
            self_name: Some(self_name),
            return_attribute_initialization: returns,
            ..
        }) = &self.current().kind
        else {
            return None;
        };
        let mut targets: Vec<&Expr> = finally
            .iter()
            .flat_map(|stmt| match stmt {
                Stmt::Assign(x) => x.targets.as_slice(),
                Stmt::AnnAssign(x) if x.value.is_some() => slice::from_ref(&*x.target),
                _ => &[],
            })
            .collect();
        let mut statuses = SmallMap::new();
        while let Some(target) = targets.pop() {
            match target {
                Expr::Tuple(x) => targets.extend(&x.elts),
                Expr::List(x) => targets.extend(&x.elts),
                Expr::Starred(x) => targets.push(&x.value),
                Expr::Attribute(x) => {
                    if matches!(&*x.value, Expr::Name(name) if name.id == self_name.id) {
                        statuses.insert(x.attr.id.clone(), returns.get(&x.attr.id).clone());
                    }
                }
                _ => {}
            }
        }
        (!statuses.is_empty()).then_some(statuses)
    }

    /// Take the combined `return` state of the current method, so that the `return`s of a
    /// `finally` body that assigns attributes directly can be collected separately.
    pub(crate) fn take_method_returns(&mut self) -> ReturnAttributeInitialization {
        let ScopeKind::Method(method) = &mut self.current_mut().kind else {
            unreachable!("only a method's `finally` body assigns attributes directly");
        };
        mem::take(&mut method.return_attribute_initialization)
    }

    /// Finish a `try` statement whose `finally` body assigns attributes directly.
    /// `before_try` holds their status over the `return`s before the statement, and `returns`
    /// combines those with the `return`s before the `finally` body, which runs after them. An
    /// attribute that is still initialized after the `finally` body is initialized on the
    /// `return` paths inside the statement, so its status is the one from before the statement.
    pub(crate) fn finish_try_returns(
        &mut self,
        before_try: SmallMap<Name, InitializationStatus>,
        mut returns: ReturnAttributeInitialization,
    ) {
        let unset_nodes = &mut self.unset_nodes;
        let scope = &mut self.scopes.last_mut().scope;
        let ScopeKind::Method(method) = &mut scope.kind else {
            unreachable!("only a method's `finally` body assigns attributes directly");
        };
        for (name, status) in before_try {
            if scope
                .flow
                .facts
                .instance_attribute_initialization
                .get(&name)
                != Some(&InitializationStatus::Initialized)
            {
                continue;
            }
            if status == returns.unlisted {
                returns.attributes.shift_remove(&name);
            } else {
                returns.attributes.insert(name, status);
            }
        }
        let finally_returns = mem::take(&mut method.return_attribute_initialization);
        returns.combine(finally_returns, unset_nodes);
        method.return_attribute_initialization = returns;
    }

    /// Record a return in the enclosing function body there is one. `previous_stmt_expr` is the
    /// termination key of the statement before the `return`.
    ///
    /// Return `None` if this succeeded and Some(rejected_return) if we are at the top-level
    pub(crate) fn record_or_reject_return(
        &mut self,
        ret: CurrentIdx,
        x: StmtReturn,
        is_unreachable: bool,
        previous_stmt_expr: Option<Idx<Key>>,
    ) -> Result<(), (CurrentIdx, StmtReturn)> {
        let unset_nodes = &mut self.unset_nodes;
        for scope in self.scopes.iter_mut().map(|node| &mut node.scope).rev() {
            let narrowed_params = scope.narrowed_parameters();
            match &mut scope.kind {
                ScopeKind::Function(function) => {
                    function.yields_and_returns.returns.push((
                        ret.into_idx(),
                        x,
                        is_unreachable,
                        narrowed_params,
                    ));
                    return Ok(());
                }
                ScopeKind::Method(method) => {
                    if !is_unreachable {
                        let current = &scope.flow.facts.instance_attribute_initialization;
                        let returns = &mut method.return_attribute_initialization;
                        // The status at this `return` of an attribute the flow has not assigned.
                        let missing =
                            InitializationStatus::merge(unset_nodes, [(None, previous_stmt_expr)]);
                        let unlisted = InitializationStatus::merge(
                            unset_nodes,
                            [(Some(&returns.unlisted), None), (Some(&missing), None)],
                        );
                        // List the attributes this flow assigns, unless being unlisted already
                        // makes them uninitialized.
                        if !matches!(
                            returns.unlisted,
                            InitializationStatus::PossiblyUninitialized
                                | InitializationStatus::Uninitialized
                        ) {
                            for name in current.keys() {
                                if !returns.attributes.contains_key(name) {
                                    returns
                                        .attributes
                                        .insert(name.clone(), returns.unlisted.clone());
                                }
                            }
                        }
                        returns.attributes.retain(|name, status| {
                            let here = match current.get(name) {
                                None
                                | Some(
                                    InitializationStatus::PossiblyUninitialized
                                    | InitializationStatus::Uninitialized,
                                ) => (Some(&missing), None),
                                here => (here, previous_stmt_expr),
                            };
                            *status = InitializationStatus::merge(
                                unset_nodes,
                                [(Some(&*status), None), here],
                            );
                            *status != unlisted
                        });
                        returns.unlisted = unlisted;
                    }
                    method.yields_and_returns.returns.push((
                        ret.into_idx(),
                        x,
                        is_unreachable,
                        narrowed_params,
                    ));
                    return Ok(());
                }
                _ => {}
            }
        }
        Err((ret, x))
    }

    /// Record a yield in the enclosing function body there is one.
    ///
    /// Return `None` if this succeeded and Some(rejected_yield) if we are at the top-level
    pub(crate) fn record_or_reject_yield(
        &mut self,
        idx: Idx<KeyYield>,
        x: ExprYield,
        is_unreachable: bool,
    ) -> Result<(), ExprYield> {
        match self.current_yields_and_returns_mut() {
            Some(yields_and_returns) => {
                yields_and_returns.is_generator = true;
                yields_and_returns.yields.push((idx, x, is_unreachable));
                Ok(())
            }
            None => Err(x),
        }
    }

    /// Record a yield in the enclosing function body there is one.
    ///
    /// Return `None` if this succeeded and Some(rejected_yield) if we are at the top-level
    pub(crate) fn record_or_reject_yield_from(
        &mut self,
        idx: Idx<KeyYieldFrom>,
        x: ExprYieldFrom,
        is_unreachable: bool,
    ) -> Result<(), ExprYieldFrom> {
        match self.current_yields_and_returns_mut() {
            Some(yields_and_returns) => {
                yields_and_returns.is_generator = true;
                yields_and_returns
                    .yield_froms
                    .push((idx, x, is_unreachable));
                Ok(())
            }
            None => Err(x),
        }
    }

    /// Mark that the enclosing function contains `yield` or `yield from` in a
    /// statically-dead branch that was not traversed during binding.
    pub(crate) fn mark_has_yield_in_dead_code(&mut self) {
        if let Some(yields_and_returns) = self.current_yields_and_returns_mut() {
            yields_and_returns.is_generator = true;
        }
    }

    /// Finish traversing a class body: pop both the class body scope and the annotation scope
    /// that wraps it, and extract the class field definitions.
    ///
    /// The resulting map of field definitions:
    /// - Includes both fields defined in the class body and implicit definitions
    ///   coming from self-assignment in methods. If both occur, only the class body
    ///   definition is tracked.
    /// - Panics if the current scope is not a class body.
    pub(crate) fn finish_class_and_get_field_definitions(
        &mut self,
    ) -> (
        SmallMap<Name, (ClassFieldDefinition, TextRange, InitializedInClass)>,
        NNModuleRegistrations,
        Vec<(Name, Idx<KeyAnnotation>, Idx<KeyAnnotation>)>,
    ) {
        let mut field_definitions = SmallMap::new();
        let class_body = self.pop();
        let mut class_scope = {
            if let ScopeKind::Class(class_scope) = class_body.kind {
                class_scope
            } else {
                unreachable!("Expected class body scope, got {:?}", class_body.kind)
            }
        };
        self.pop(); // Also pop the annotation scope that wrapped the class body.

        // Collect method-defined attributes up front so we can compute which class-body fields
        // are initialized in a recognized instance method (e.g. `__init__`) before building
        // field definitions — a Final field is legally uninitialized in the class body if it
        // appears in such a method.
        let nn_module_registrations = mem::take(&mut class_scope.nn_module_registrations);
        let attributes_set_on_new_instance =
            mem::take(&mut class_scope.attributes_set_on_new_instance);
        let method_attrs: Vec<_> = class_scope.method_defined_attributes().collect();
        // Preserve Final's constructor-scope policy separately from direct definition sites.
        let mut recognized_instance_attrs = SmallMap::new();
        for (name, method, attribute) in &method_attrs {
            if method.recognized_attribute_defining_method
                && matches!(method.instance_or_class, MethodSelfKind::Instance)
            {
                *recognized_instance_attrs
                    .entry(name.key().clone())
                    .or_insert(false) |= attribute.attribute.defined_in_method_body;
            }
        }

        class_body
            .stat
            .0
            .iter_hashed()
            .for_each(|(name, static_info)| {
                if matches!(static_info.style, StaticStyle::MutableCapture(..)) {
                    // Mutable captures are not actually owned by the class scope, and do not become attributes.
                } else if let Some(value) = class_body
                    .flow
                    .final_entry(name)
                    .and_then(|flow| flow.value())
                {
                    let definition = match &value.style {
                        FlowStyle::FunctionDef {
                            has_return_annotation,
                            may_be_abstract,
                            ..
                        } => ClassFieldDefinition::MethodLike {
                            definition: value.idx.after_loops(),
                            has_return_annotation: *has_return_annotation,
                            may_be_abstract: *may_be_abstract,
                            annotation: static_info.annotation(),
                        },
                        // Only treat pristine class definitions as nested classes.
                        // A non-pristine `ClassDef` carries the class identity for
                        // receiver checking but its visible binding is a
                        // `Binding::NameAssign`, so it must not become a nested
                        // class. (This case is unreachable in current code because
                        // class-body assignments always produce `ClassField`, but
                        // the pattern is restricted here so that lifting that
                        // restriction in a follow-up does not silently promote
                        // rebound names to nested-class semantics.)
                        FlowStyle::ClassDef { pristine: true, .. } => {
                            ClassFieldDefinition::NestedClass {
                                definition: value.idx.after_loops(),
                            }
                        }
                        FlowStyle::ClassField {
                            initial_value: Some(e),
                        } => {
                            // Detect if this is an alias (value is a simple name referring to another field
                            // that was defined before this one in source order).
                            let mut alias_of = None;
                            if let Expr::Name(name_expr) = &e {
                                let target_name = &name_expr.id;
                                // Check if this name is another field in the class defined before this one.
                                // We use source order (target ends before this field starts) to ensure
                                // deterministic behavior regardless of hash map iteration order.
                                if let Some(target_info) = class_body.stat.0.get(target_name)
                                    && target_info.range.end() <= static_info.range.start()
                                {
                                    alias_of = Some(target_name.clone());
                                }
                            }
                            ClassFieldDefinition::AssignedInBody {
                                value: Box::new(ExprOrBinding::Expr(e.clone())),
                                annotation: static_info.annotation(),
                                alias_of,
                            }
                        }
                        FlowStyle::ClassField {
                            initial_value: None,
                        } => match static_info.annotation() {
                            Some(annotation) => {
                                let recognized_site =
                                    recognized_instance_attrs.get(name.key().as_str());
                                ClassFieldDefinition::DeclaredByAnnotation {
                                    annotation,
                                    initialized_in_recognized_method: recognized_site.is_some(),
                                    defined_in_recognized_method_body: recognized_site
                                        .copied()
                                        .unwrap_or(false),
                                    // Set below for each method that assigns the field.
                                    initialized_in_method: false,
                                    initialized_by_constructor_helper: false,
                                    initialized_on_new_instance: attributes_set_on_new_instance
                                        .contains(name.key().as_str()),
                                }
                            }
                            // A `global` or `nonlocal` declaration makes the name a mutable
                            // capture of a binding in another scope, which carries no
                            // annotation of its own. Python rejects annotating such a name,
                            // but we still have to describe the field it leaves behind.
                            None => ClassFieldDefinition::DeclaredWithoutAnnotation,
                        },
                        _ => ClassFieldDefinition::DefinedWithoutAssign {
                            definition: value.idx.after_loops(),
                            annotation: static_info.annotation(),
                        },
                    };
                    let initialized = match &value.style {
                        // A bare annotation is initialized by the methods that assign it, which
                        // are merged below. If no recognized method assigns it,
                        // `uninitialized-instance-variable` reports it instead. Any assignment
                        // to the instance created in `__new__` counts as initializing it.
                        _ if matches!(
                            definition,
                            ClassFieldDefinition::DeclaredByAnnotation {
                                initialized_in_recognized_method: true,
                                initialized_on_new_instance: false,
                                ..
                            }
                        ) =>
                        {
                            InitializationStatus::Uninitialized
                        }
                        _ if static_info.sites == DefinitionSites::OnlyDefOrClass => {
                            InitializationStatus::Initialized
                        }
                        FlowStyle::PossiblyUninitialized => {
                            InitializationStatus::PossiblyUninitialized
                        }
                        FlowStyle::MaybeInitialized(nodes) => {
                            InitializationStatus::Deferred(nodes.clone())
                        }
                        _ => InitializationStatus::Initialized,
                    };
                    field_definitions.insert_hashed(
                        name.owned(),
                        (
                            definition,
                            static_info.range,
                            InitializedInClass::from(initialized),
                        ),
                    );
                }
            });
        // Merge assignments from different methods.
        // `method_attrs` yields attributes from recognized constructor methods first (e.g. __init__),
        // followed by other helper methods.
        let mut redefinitions = Vec::new();
        method_attrs.into_iter().for_each(
            |(
                name,
                method,
                MethodAttribute {
                    attribute:
                        InstanceAttribute {
                            values,
                            annotation,
                            range,
                            receiver_kind,
                            has_value,
                            ..
                        },
                    initialized,
                },
            )| {
                if let Some((
                    ClassFieldDefinition::DefinedInMethod {
                        values: existing_values,
                        annotation: existing_annot,
                        method: existing_method,
                        receiver_kind: existing_receiver,
                        has_instance_write: existing_instance_write,
                        ..
                    },
                    _,
                    existing_initialized,
                )) = field_definitions.get_mut(name.key())
                {
                    if matches!(receiver_kind, MethodSelfKind::Instance) {
                        *existing_instance_write = true;
                    }
                    if let (Some(new_ann), Some(existing_ann)) = (annotation, *existing_annot) {
                        redefinitions.push((name.key().clone(), new_ann, existing_ann));
                    }
                    if existing_method.recognized_attribute_defining_method
                        && !method.recognized_attribute_defining_method
                    {
                        // The constructor determines the attribute type, so the helper's values,
                        // annotation, and receiver kind do not affect the definition.
                    } else {
                        // Merge: Either both are constructors (e.g. __new__ and __init__), or both are
                        // helper methods. We combine all their assignments.
                        existing_values.extend(values);
                        if existing_annot.is_none() {
                            *existing_annot = annotation;
                        }
                        // If any constructor is a class method (e.g. __new__), the attribute is visible
                        // on the class object. Upgrade the receiver kind to Class.
                        if matches!(receiver_kind, MethodSelfKind::Class) {
                            *existing_receiver = MethodSelfKind::Class;
                        }
                    }
                    // Initialization is merged independently of definition priority.
                    // Any method can establish initialization, so combine their requirements with OR.
                    existing_initialized.or(initialized);
                } else if let Some((
                    ClassFieldDefinition::DeclaredByAnnotation {
                        annotation: existing_ann,
                        initialized_in_method,
                        ..
                    },
                    _,
                    existing_initialized,
                )) = field_definitions.get_mut(name.key())
                {
                    if let Some(new_ann) = annotation {
                        redefinitions.push((name.key().clone(), new_ann, *existing_ann));
                    }
                    // Methods initialize a bare class-body annotation without changing its definition.
                    *initialized_in_method |= has_value;
                    existing_initialized.or(initialized);
                } else if !field_definitions.contains_key_hashed(name.as_ref()) {
                    field_definitions.insert_hashed(
                        name,
                        (
                            ClassFieldDefinition::DefinedInMethod {
                                values,
                                annotation,
                                method,
                                receiver_kind,
                                has_instance_write: matches!(
                                    receiver_kind,
                                    MethodSelfKind::Instance
                                ),
                                initialized_by_constructor_helper: false,
                            },
                            range,
                            initialized.into(),
                        ),
                    );
                }
            },
        );
        (field_definitions, nn_module_registrations, redefinitions)
    }

    /// Return a pair Some((method_name, class_key)) if we are currently in a method
    /// (if we are in nested classes, we'll get the innermost).
    ///
    /// Used to resolve `super()` behaviors.
    pub(crate) fn current_method_and_class(&self) -> Option<(Identifier, Idx<KeyClass>)> {
        let mut method_name = None;
        let mut class_key = None;
        for scope in self.iter_rev() {
            match &scope.kind {
                ScopeKind::Method(method_scope) => {
                    method_name = Some(method_scope.name.clone());
                }
                ScopeKind::Class(class_scope) if method_name.is_some() => {
                    class_key = Some(class_scope.indices.class_idx);
                    break;
                }
                _ => {}
            }
        }
        match (method_name, class_key) {
            (Some(method_name), Some(class_key)) => Some((method_name, class_key)),
            _ => None,
        }
    }

    pub(crate) fn current_method_context(&self) -> Option<Idx<KeyClass>> {
        let mut in_method_scope = false;
        for scope in self.iter_rev() {
            match &scope.kind {
                ScopeKind::Method(_) => {
                    in_method_scope = true;
                }
                ScopeKind::Class(class_scope) if in_method_scope => {
                    return Some(class_scope.indices.class_idx);
                }
                _ => {}
            }
        }
        None
    }

    /// Get the name of the (innermost) enclosing class, if any.
    pub(crate) fn enclosing_class_name(&self) -> Option<&Identifier> {
        for scope in self.iter_rev() {
            if let ScopeKind::Class(ScopeClass { name, .. }) = &scope.kind {
                return Some(name);
            }
        }
        None
    }

    pub(crate) fn in_module_or_class_top_level(&self) -> bool {
        matches!(self.current().kind, ScopeKind::Module | ScopeKind::Class(_))
    }

    /// Check whether the current flow has a module import at a given name.
    ///
    /// Used when binding imports, because the semantics of multiple imports from
    /// the same root (like `import foo.bar; import foo.baz`) are that the sub-modules
    /// will be added as attributes of `foo`.
    pub(crate) fn existing_module_import_at(&self, module_name: &Name) -> Option<FlowIdx> {
        match self.current().flow_value(Hashed::new(module_name)) {
            Some(value) if matches!(value.style, FlowStyle::MergeableImport(..)) => Some(value.idx),
            _ => None,
        }
    }

    /// Names defined in the current scope that are currently bound by
    /// `import <module> as <alias>`.
    ///
    /// Used when binding `import foo.bar`, which also makes `bar` available as an
    /// attribute of every alias of `foo`.
    pub(crate) fn module_aliases_at(&self, module: ModuleName) -> Vec<(Name, FlowIdx)> {
        let scope = self.current();
        scope
            .flow
            .ids()
            .filter_map(|id| {
                let info = scope.flow_info_of(id)?;
                let value = info.value()?;
                let name = scope.flow.name(id);
                (matches!(value.style, FlowStyle::ImportAs(m) if m == module)
                    && scope.stat.0.contains_key(name))
                .then(|| (name.clone(), value.idx))
            })
            .collect()
    }

    /// Helper for iterating over scopes in a way that respects class body visibility rules.
    fn scope_views(&self) -> impl Iterator<Item = ScopeView<'_>> {
        ScopeViews {
            scopes: self.iter_rev().enumerate(),
            flow_barrier: FlowBarrier::AllowFlowChecked,
            from_annotation_like_scope: matches!(
                self.current().kind,
                ScopeKind::Annotation | ScopeKind::TypeAlias
            ),
        }
    }

    fn visit_scopes<'a, T>(&'a self, visitor: impl FnMut(ScopeView<'a>) -> Option<T>) -> Option<T> {
        self.scope_views().find_map(visitor)
    }

    /// Fold every name that could be what `search` is looking for into it,
    /// innermost scope first so that a nearer name wins a tie, and `trailing`
    /// last -- the builtins are the outermost scope there is, so they are
    /// searched in the same pass and lose every tie to a name actually in
    /// scope.
    ///
    /// Every scope kind is treated the same way: take the names it declares,
    /// and where the flow is still being walked, keep only the ones it has
    /// bound. Across a function boundary the order of execution is unknowable,
    /// so everything the scope declares counts.
    ///
    /// The search is asked about each candidate before the flow is, because the
    /// bound it holds has been narrowed by everything already matched and
    /// dismisses nearly every candidate for the cost of a comparison. A probe
    /// of the flow map is only worth making for what survives that.
    pub(crate) fn fold_suggestion_candidates<'b>(
        &self,
        search: &mut Search,
        trailing: impl Iterator<Item = Candidate<'b>>,
    ) {
        self.visit_scopes(
            |ScopeView {
                 lookup_depth,
                 scope,
                 flow_barrier,
             }| {
                let flow_checked = flow_barrier == FlowBarrier::AllowFlowChecked;
                for (name, static_info) in scope.stat.0.iter_hashed() {
                    // Ask the two keys the static map recorded first, against
                    // a bound anything already matched has tightened. The name
                    // itself is never read to decide this, and nearly every
                    // candidate in a large scope dies here. Asking the flow is
                    // the expensive part, so it goes behind them: `offer_if`
                    // only consults it for a candidate still in the running,
                    // and the static map hands back the hash it stored, so that
                    // costs a probe rather than a rehash of the name.
                    search.offer_if(
                        Candidate::new(
                            name.into_key(),
                            static_info.char_len as usize,
                            static_info.char_mask,
                            lookup_depth,
                        ),
                        || !flow_checked || scope.flow.contains(name),
                    );
                }
                None::<()>
            },
        );
        for candidate in trailing {
            search.offer(candidate);
        }
    }

    /// Look up the information needed to create a binding for a read of a name
    /// in the current scope stack.
    ///
    /// When the name is not found in any lexical scope, this falls back to implicit builtins and
    /// reports `NameReadInfo::ImplicitImport` (the builtin is not materialized here; the caller
    /// decides what to do with it). This is the single name-read entry point: callers match on
    /// the returned `NameReadInfo` and must consider the `ImplicitImport` case explicitly, so a
    /// new read site cannot silently forget builtins.
    pub(crate) fn look_up_name_for_read(
        &self,
        name: Hashed<&Name>,
        usage: &Usage,
        lookup: &dyn LookupExport,
        current_module: ModuleName,
    ) -> NameReadInfo {
        self.visit_scopes(
            |ScopeView {
                 lookup_depth: _,
                 scope,
                 flow_barrier,
             }| {
                if matches!(scope.kind, ScopeKind::Module)
                    && let Some(idx) = self.overlay_imports.get_hashed(name)
                {
                    return Some(NameReadInfo::Flow {
                        idx: FlowIdx::Key(*idx),
                        value_idx: None,
                        initialized: InitializationStatus::Initialized,
                    });
                }
                let is_class = matches!(scope.kind, ScopeKind::Class(_));
                // Class body scopes are dynamic, not static, so if an eager read doesn't find a
                // name in the current flow we keep looking. A postponed read happens after the
                // class body has run, so it sees every name the body binds. In every other kind
                // of scope, anything the Python compiler has identified as local shadows
                // enclosing scopes, so we should prefer inner static lookups to outer flow lookups.
                let static_info = scope.stat.0.get_hashed(name).filter(|static_info| {
                    !is_class || (usage.is_postponed() && static_info.sites.binds_value())
                });

                let flow_info = scope.flow_info(name);
                if let Some(flow_info) = &flow_info
                    && flow_barrier < FlowBarrier::BlockFlow
                {
                    let initialized = if flow_barrier == FlowBarrier::AllowFlowUnchecked
                        || scope
                            .flow
                            .facts
                            .guarded_initializations
                            .iter()
                            .any(|fact| fact.active && fact.name == **name.key())
                    {
                        // Just assume the name is initialized without checking.
                        InitializationStatus::Initialized
                    } else {
                        flow_info.initialized()
                    };
                    // Because class body scopes are dynamic, if we're in a non-stub file
                    // and we know that the name is definitely not initialized, we should skip it.
                    if is_class && initialized == InitializationStatus::Uninitialized {
                        if self.is_interface {
                            return Some(NameReadInfo::Flow {
                                idx: flow_info.idx(),
                                value_idx: flow_info.value().map(|value| value.idx),
                                initialized: InitializationStatus::Initialized,
                            });
                        }
                        return None;
                    }
                    return Some(NameReadInfo::Flow {
                        idx: flow_info.idx(),
                        value_idx: flow_info.value().map(|value| value.idx),
                        initialized,
                    });
                }
                if let Some(static_info) = static_info {
                    // A walrus operator's target is added to the comprehension's
                    // static scope (via `add_lvalue_to_current_static`) before the
                    // walrus write adds it to flow. When reading the name before
                    // that write, skip this scope so visit_scopes continues to the
                    // enclosing scope — which correctly handles class-scope-skipping
                    // and flow barriers.
                    if matches!(scope.kind, ScopeKind::Comprehension) && flow_info.is_none() {
                        return None;
                    }

                    let forward_ref_key = static_info.as_key(name.into_key());
                    return Some(NameReadInfo::Anywhere {
                        key: forward_ref_key,
                        initialized: scope.static_initialization(name, static_info, flow_barrier),
                        is_module_scope: matches!(scope.kind, ScopeKind::Module),
                        is_class_scope: is_class,
                        implicit_import_module: static_info.implicit_import_module(),
                    });
                }
                None
            },
        )
        .unwrap_or_else(|| {
            match self.implicit_module_for_name(lookup, current_module, name.key()) {
                Some(module) => NameReadInfo::ImplicitImport { module },
                None => NameReadInfo::NotFound,
            }
        })
    }

    /// Look up a name for a mutable capture during initialization of static scope.
    ///
    /// Returns either a `StaticInfo` that we found, or an error indicating why we
    /// failed to find a match.
    /// The definition that a `global` or `nonlocal` declaration of `name` refers to, and whether
    /// it is an enclosing function's local that never has a value.
    fn look_up_name_for_mutable_capture(
        &self,
        name: Hashed<&Name>,
        kind: MutableCaptureKind,
        lookup: &dyn LookupExport,
        current_module: ModuleName,
    ) -> (Result<Box<StaticInfo>, MutableCaptureError>, bool) {
        let found = match kind {
            MutableCaptureKind::Global => self
                .scopes
                .first()
                .scope
                .stat
                .0
                .get_hashed(name)
                .map_or_else(
                    || {
                        self.implicit_module_for_name(lookup, current_module, name.key())
                            .map(|module| {
                                let (char_len, char_mask) = suggestion_keys(name.key());
                                Ok(Box::new(StaticInfo {
                                    range: TextRange::default(),
                                    style: StaticStyle::ImplicitImport(module),
                                    first_range: TextRange::default(),
                                    last_range: TextRange::default(),
                                    char_len,
                                    char_mask,
                                    sites: DefinitionSites::SomeValue,
                                }))
                            })
                    },
                    |static_info| Some(Ok(Box::new(static_info.clone()))),
                )
                .map(|found| (found, false)),
            MutableCaptureKind::Nonlocal => self.iter_rev().find_map(|scope| {
                if matches!(scope.kind, ScopeKind::Class(..)) {
                    None
                } else {
                    scope
                        .stat
                        .0
                        .get_hashed(name)
                        .map(|static_info| match &static_info.style {
                            // If the enclosing name is a capture, look through it and also catch
                            // any mismatches between `nonlocal` and `global`.
                            StaticStyle::MutableCapture(MutableCapture {
                                kind,
                                original,
                                target_never_bound,
                            }) => match kind {
                                MutableCaptureKind::Nonlocal => {
                                    (original.clone(), *target_never_bound)
                                }
                                MutableCaptureKind::Global => {
                                    (Result::Err(MutableCaptureError::NonlocalScope), false)
                                }
                            },
                            // Otherwise, the enclosing name *is* the original, but we need
                            // to check whether we fell all the way back to the global scope.
                            _ => match scope.kind {
                                ScopeKind::Module => {
                                    (Result::Err(MutableCaptureError::NonlocalScope), false)
                                }
                                _ => (
                                    Result::Ok(Box::new(static_info.clone())),
                                    scope
                                        .unbound_locals
                                        .as_ref()
                                        .is_some_and(|locals| locals.contains_hashed(name)),
                                ),
                            },
                        })
                }
            }),
        };
        found.unwrap_or((Result::Err(MutableCaptureError::NotFound), false))
    }

    pub(crate) fn validate_mutable_capture_and_get_key(
        &self,
        name: Hashed<&Name>,
        kind: MutableCaptureKind,
    ) -> Result<(Key, Option<ModuleName>), MutableCaptureError> {
        if self.current().flow.contains(name) {
            return match kind {
                MutableCaptureKind::Global => Err(MutableCaptureError::AssignedBeforeGlobal),
                MutableCaptureKind::Nonlocal => Err(MutableCaptureError::AssignedBeforeNonlocal),
            };
        }
        match self.current().stat.0.get_hashed(name) {
            Some(StaticInfo {
                style: StaticStyle::MutableCapture(capture),
                ..
            }) => {
                let key = capture.key_or_error(name.into_key(), kind)?;
                let implicit_import_module = capture
                    .original
                    .as_ref()
                    .ok()
                    .and_then(|static_info| static_info.implicit_import_module());
                Ok((key, implicit_import_module))
            }
            Some(_) | None => Err(MutableCaptureError::NotFound),
        }
    }

    /// Whether a `nonlocal` declaration of `name` in the current scope refers to an enclosing
    /// function's local that never has a value (see `Scope::unbound_locals`).
    pub(crate) fn nonlocal_target_never_bound(&self, name: &Name) -> bool {
        matches!(
            self.current().stat.0.get(name),
            Some(StaticInfo {
                style: StaticStyle::MutableCapture(MutableCapture {
                    kind: MutableCaptureKind::Nonlocal,
                    target_never_bound: true,
                    ..
                }),
                ..
            })
        )
    }

    pub(crate) fn last_value_or_narrow_for(&self, name: &Name) -> Option<FlowIdx> {
        let (scope, flow) = self
            .iter_rev()
            .find_map(|scope| Some((scope, scope.flow_info(Hashed::new(name))?)))?;
        // A name that the path entering a loop left unset had no value before the loop's first
        // iteration, which is what an assignment to it there, or in a loop nested in it, compares
        // its annotation with.
        if flow.left_unset_entering(name, &scope.loops, &self.loop_heads) {
            return None;
        }
        if flow.narrow.is_some() {
            flow.narrow.as_ref().map(|narrow| narrow.idx)
        } else {
            flow.value.as_ref().map(|value| value.idx)
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ScopeTrace(ScopeTreeNode);

impl ScopeTrace {
    fn toplevel_scope(&self) -> &Scope {
        &self.0.scope
    }

    /// Names `del`eted at module scope.
    pub(crate) fn module_deletes(&self) -> &SmallSet<Name> {
        &self.0.scope.deleted_names
    }

    pub(crate) fn exportables(&self) -> SmallMap<Name, Exportable> {
        let mut exportables = SmallMap::new();
        let scope = self.toplevel_scope();
        for (name, static_info) in scope.stat.0.iter_hashed() {
            // Definitions with empty names are not actually accessible and should not be considered
            // as exported. They are likely syntax errors, which are handled elsewhere.
            if name.as_str() == "" {
                continue;
            }
            if static_info.implicit_import_module().is_some() {
                continue;
            }

            let exportable = match scope.flow.final_entry(name).and_then(|info| info.value()) {
                Some(FlowValue { idx: key, .. }) => {
                    if let Some(ann) = static_info.annotation() {
                        Exportable::Initialized(key.after_loops(), Some(ann))
                    } else {
                        Exportable::Initialized(key.after_loops(), None)
                    }
                }
                None => Exportable::Uninitialized(static_info.as_key(name.into_key())),
            };
            exportables.insert_hashed(name.owned(), exportable);
        }
        exportables
    }

    pub(crate) fn available_definitions(
        &self,
        table: &BindingTable,
        position: TextSize,
    ) -> SmallSet<Idx<Key>> {
        let mut collector = SmallSet::new();
        self.0
            .collect_available_definitions(table, position, &mut collector);
        collector
    }

    pub(crate) fn first_definition_range(
        &self,
        name: &Name,
        position: TextSize,
    ) -> Option<TextRange> {
        self.0.first_definition_range(name, position)
    }
}

/// What kind of merge are we performing? Most logic is shared across all merges,
/// but a few details diverge for different kinds of merges.
#[derive(Debug, Clone, Copy)]
enum MergeStyle {
    /// This is a loopback merge for the top of a loop; the base flow is part of the
    /// merge.
    Loop,
    /// This is a loopback merge for a loop that definitely runs at least once
    /// (e.g., `for _ in range(3)` or `for _ in [1, 2, 3]`). The base flow is NOT
    /// counted as a branch for the purpose of determining if names are always defined,
    /// since the loop body will always execute at least once.
    LoopDefinitelyRuns,
    /// This is a fork in which the current flow should be discarded - for example
    /// the end of an `if` statement with an `else` branch.
    ///
    /// The base flow is not part of the merge.
    Exclusive,
    /// This is a fork in which the current flow is part of the merge - for example
    /// after an `if` statement with no `else`, typically the current flow is
    /// the base flow after applying negated branch conditions.
    ///
    /// The base flow is not part of the merge.
    Inclusive,
}

impl MergeStyle {
    fn is_loop(self) -> bool {
        matches!(self, MergeStyle::Loop | MergeStyle::LoopDefinitelyRuns)
    }
}

/// The result of analyzing whether a variable is defined after merging branches.
/// This enum captures the three distinct states:
/// - `Defined`: Variable is defined in all non-terminating branches
/// - `DeferredCheck`: Some branches don't define the variable, but they may terminate
///   (have `Never` type). The check is deferred to solve time.
/// - `NotDefined`: Variable is not defined in some branches that may not terminate
enum DefinitionStatus {
    /// Variable is defined in all non-terminating branches.
    Defined,
    /// Variable may be defined if branches with these keys terminate (have `Never` type).
    /// The keys start a path on which the variable is unset, which is decided at solve time
    /// together with the later merges the path passes through.
    DeferredCheck(Vec<Idx<Key>>),
    /// Variable is not defined in some branches that may not terminate.
    NotDefined,
}

/// Determines the definition status of a variable after a merge.
///
/// For `LoopDefinitelyRuns`, the base having a value is also sufficient, since the
/// loop body runs at least once.
fn determine_definition_status(
    merge_style: MergeStyle,
    base_has_value: bool,
    n_values: usize,
    n_possibly_set_branches: usize,
    n_branches: usize,
    n_unterminated_missing_branches: usize,
    missing_branch_termination_keys: Vec<Idx<Key>>,
) -> DefinitionStatus {
    match merge_style {
        MergeStyle::LoopDefinitelyRuns if base_has_value => DefinitionStatus::Defined,
        _ if n_values == n_branches => DefinitionStatus::Defined,
        // With no branch that defines the name or may have set it, the name is unset on every
        // path that reaches the merge, whichever branches turn out to terminate.
        _ if n_values == 0 && n_possibly_set_branches == 0 => DefinitionStatus::NotDefined,
        // Every branch that leaves the name unset may still never reach the merge, which only
        // its own termination key can tell.
        _ if n_unterminated_missing_branches == 0 => {
            if missing_branch_termination_keys.is_empty() {
                DefinitionStatus::Defined
            } else {
                DefinitionStatus::DeferredCheck(missing_branch_termination_keys)
            }
        }
        _ => DefinitionStatus::NotDefined,
    }
}

/// Information about a single branch being merged, including both the flow info
/// for a specific name (if present) and the termination key from the flow this branch came from.
struct MergeBranchEntry {
    /// The flow info for this name in this branch, or None if the branch doesn't have this name.
    flow_info: Option<FlowInfo>,
    /// The `last_stmt_expr` of the flow this branch came from, if any.
    /// Used for type-based termination checking at solve time.
    termination_key: Option<Idx<Key>>,
    /// The branch's path in the merge's label.
    path: u32,
}

struct MergeItem {
    base: Option<FlowInfo>,
    /// Dense representation: always has exactly n_branches entries, one per branch.
    /// If a branch doesn't have this name, its entry has flow_info = None.
    branches: Vec<MergeBranchEntry>,
}

/// What a merged path holds for a name its delta lacks.
#[derive(Clone, Copy, Debug)]
enum Unwritten {
    /// The name's entry at the merge's mark: a fork's branches, and the path that falls off a
    /// loop, for the merge of the loop's `break`s, whose mark is the loop's.
    AtMark,
    /// The name's entry at the head of the loop being closed: its `continue`s and the path
    /// through its body.
    AtHead,
    /// The same, with the head's value replaced by its key: the loop's `break`s. A name no back
    /// edge writes is at the head as it entered the loop, so a `break` holds its entry at the
    /// mark.
    AtHeadKeyed,
}

/// A path into a merge: what it changed since the merge's mark, and what it holds for a name its
/// delta lacks. A path that stands for all the states where a statement may raise also gives each
/// name in `more` those other values (see `RaisePaths`).
struct MergePath {
    delta: Delta,
    unwritten: Unwritten,
    more: SmallMap<NameId, Vec<Option<FlowInfo>>>,
}

impl MergePath {
    fn new(delta: Delta, unwritten: Unwritten) -> Self {
        Self {
            delta,
            unwritten,
            more: SmallMap::new(),
        }
    }
}

/// A point on the current path of the current scope, with the path's facts there.
#[must_use]
pub(crate) struct Checkpoint {
    mark: Mark,
    facts: PathFacts,
}

/// A path through a test (see `BindingsBuilder::write_test_path`).
pub(crate) struct TestPath(PathChange);

/// What a path through a test makes of the flow where the test started.
enum PathChange {
    /// The narrows that hold on the path through a single test. A construct binds them where it
    /// continues on the path, so a path that nothing continues on binds nothing.
    Narrows(NarrowOps),
    /// What the path changed since the test started: a path through a boolean operation, whose
    /// operands are bound as tests from the paths on which evaluation reaches them.
    Delta(Delta),
}

impl Default for TestPath {
    fn default() -> Self {
        Self(PathChange::Narrows(NarrowOps::new()))
    }
}

impl TestPath {
    /// The narrows of a path through a single test.
    pub(crate) fn narrows(&self) -> Option<&NarrowOps> {
        match &self.0 {
            PathChange::Narrows(ops) => Some(ops),
            PathChange::Delta(_) => None,
        }
    }
}

/// The point where a boolean operation or one of its operands started: an open mark and the facts
/// of the path there.
#[must_use]
pub(crate) struct TestStart {
    mark: Mark,
    /// The facts at the mark, without `last_stmt_expr`: a path through a boolean operation ends in
    /// no statement, so the merges inside it check no termination keys.
    facts: PathFacts,
    /// The `last_stmt_expr` of the path where the boolean operation started, which `finish_test`
    /// restores.
    last_stmt_expr: Option<Idx<Key>>,
}

/// The paths through a test (see `BindingsBuilder::bind_test`).
#[derive(Default)]
pub(crate) struct BoundTest {
    /// The path on which the test is true.
    pub(crate) true_path: TestPath,
    /// The path on which the test is false.
    pub(crate) false_path: TestPath,
}

/// The key a flow merge will bind, if it turns out to need a binding at all.
///
/// A loop promises its phi keys up front (see `insert_phi_keys`) so that flows
/// inside the loop body can refer to them, which is what `promised` records. A
/// promise obliges us to produce a binding even when the merge collapses to a
/// single branch. Without a promise nothing can refer to the phi, so a merge
/// that collapses to a single branch introduces no key at all.
struct PhiKey {
    /// The range of the merge, which with the name makes the phi's key (`Key::Phi`).
    range: TextRange,
    promised: Option<Idx<Key>>,
    /// For the merge at a loop's head, that head, whose value (`FlowIdx::LoopHead`) is the phi
    /// itself.
    loop_head: Option<LoopHeadId>,
}

impl PhiKey {
    fn is_phi(&self, idx: FlowIdx) -> bool {
        Some(idx) == self.loop_head.map(FlowIdx::LoopHead)
            || Some(idx) == self.promised.map(FlowIdx::Key)
    }
}

impl<'a> BindingsBuilder<'a> {
    /// Track the narrow `idx` of `name` in the current flow (see `Scopes::narrowed_entry`). A
    /// caller promises to create a binding for `idx`.
    pub(crate) fn narrow_in_current_flow(&mut self, name: Hashed<&Name>, idx: Idx<Key>) {
        let info = self.scopes.narrowed_entry(name, idx);
        self.write_chain_entry(name, info);
    }

    /// Track the write `idx` to an attribute or item of `name` in the current flow (see
    /// `Scopes::facet_written_entry`). A caller promises to create a binding for `idx`.
    pub(crate) fn write_facet_in_current_flow(&mut self, name: Hashed<&Name>, idx: Idx<Key>) {
        let info = self.scopes.facet_written_entry(name, idx);
        self.write_chain_entry(name, info);
    }

    /// Write `info`, the entry of `name` after a narrow, a write to an attribute or item, or a
    /// merge, to the current flow. Where the name's chain is due for a checkpoint after that step
    /// (see `MAX_FLOW_NARROW_DEPTH`), the checkpoint is made first and the entry holds it.
    fn write_chain_entry(&mut self, name: Hashed<&Name>, mut info: FlowInfo) {
        if info.chain.depth >= MAX_FLOW_NARROW_DEPTH {
            let end = self.flow_idx_key(name.key(), info.idx());
            let previous = mem::take(&mut info.chain.checkpoints);
            let checkpoint = self.insert_checkpoint(end, previous);
            info = info.after_checkpoint(checkpoint, self.scopes.loop_depth() != 0);
        }
        let flow = &mut self.scopes.current_mut().flow;
        let id = flow.intern(name);
        flow.write(id, Some(info));
    }

    /// Build initialization facts once the branches and their assignments have been merged.
    pub(crate) fn add_guarded_initializations(&mut self, branches: Vec<GuardedBranch>) {
        for branch in branches {
            // A sibling branch can change the guard before control reaches the merge.
            if !self
                .scopes
                .current()
                .flow_value(Hashed::new(&branch.guard))
                .is_some_and(|value| value.idx == branch.guard_value)
            {
                continue;
            }
            let guard_key = self.flow_idx_key(&branch.guard, branch.guard_value);
            let scope = self.scopes.current_mut();
            for (name, value) in branch.values {
                let value = value.map(|value| GuardedValue {
                    guard: guard_key,
                    value,
                    merged_value: scope
                        .flow_value(Hashed::new(&name))
                        .expect("a merged branch assignment has a value")
                        .idx,
                });
                let fact = GuardedInitialization {
                    guard: branch.guard.clone(),
                    test: branch.test.clone(),
                    guard_value: branch.guard_value,
                    name,
                    value,
                    active: false,
                };
                if let Some(existing) = scope
                    .flow
                    .facts
                    .guarded_initializations
                    .iter_mut()
                    .find(|existing| **existing == fact)
                {
                    // A branch that only reads the name keeps the value an earlier one assigned.
                    if fact.value.is_some() {
                        existing.value = fact.value;
                    }
                } else {
                    scope.flow.facts.guarded_initializations.push(fact);
                }
            }
        }
    }

    /// A label with its paths' termination keys, at least one of which is present.
    fn new_label(&mut self, paths: Box<[Option<Idx<Key>>]>) -> LabelId {
        let labels = &mut self.scopes.labels;
        labels.push(Label { paths });
        LabelId::new(labels.len() - 1)
    }

    /// Whether a name's value in a flow is the binding `idx`.
    pub(crate) fn flow_idx_is(&self, name: &Name, flow_idx: FlowIdx, idx: Idx<Key>) -> bool {
        match flow_idx {
            FlowIdx::Key(flow_idx) => flow_idx == idx,
            FlowIdx::LoopHead(head) => {
                self.scopes.loop_heads[head.0 as usize].phis().get(name) == Some(&idx)
            }
        }
    }

    /// The key a read of `name` would find in the scopes enclosing the current one, which has no
    /// entry for it.
    fn enclosing_read_idx(&mut self, name: &Name) -> Option<Idx<Key>> {
        match self.look_up_name_for_read(Hashed::new(name), &Usage::Inspection) {
            NameReadInfo::Flow { idx, .. } => Some(self.flow_idx_key(name, idx)),
            NameReadInfo::Anywhere {
                key,
                implicit_import_module: None,
                ..
            } => Some(self.idx_for_promise(key)),
            _ => None,
        }
    }

    /// The value `idx` forwards to, through the phis that a merge or a loop's head collapsed.
    fn forwarded(&self, mut idx: FlowIdx) -> FlowIdx {
        while let FlowIdx::Key(key) = idx
            && let Some(Binding::Forward(target)) = self.idx_to_binding(key)
        {
            idx = FlowIdx::Key(*target);
        }
        idx
    }

    /// Give each name of the paths `paths` the value `reference` gives it, where the path holds
    /// another key of that value. A point inside a loop that a statement's body closed holds the
    /// key of the loop's head for a name that the loop did not change, which forwards to the
    /// name's value entering the loop. So the join of the paths with the ones that hold the value
    /// makes no phi of two keys of one value, which a loop around the statement would carry back
    /// to its head, hiding the first use of an empty container assigned before the loop.
    fn reuse_equal_values(
        &self,
        paths: &mut RaisePaths,
        reference: impl Fn(NameId) -> Option<FlowValue>,
    ) {
        for (id, infos) in &mut paths.names {
            let Some(reference) = reference(*id) else {
                continue;
            };
            for info in infos.iter_mut().flatten() {
                if let Some(value) = &info.value
                    && value.idx != reference.idx
                    && value.style == reference.style
                    && self.forwarded(value.idx) == self.forwarded(reference.idx)
                {
                    info.value = Some(reference.clone());
                }
            }
        }
    }

    /// The key of a name's value in a flow, making the key of a loop-head phi the first time it
    /// is needed.
    pub(crate) fn flow_idx_key(&mut self, name: &Name, idx: FlowIdx) -> Idx<Key> {
        match idx {
            FlowIdx::Key(idx) => idx,
            FlowIdx::LoopHead(head) => self.loop_head_phi(name, head),
        }
    }

    /// Replace the loop head `head` as a value or narrow in a path's entries, which only the entry
    /// of a name that the path entering the loop left unset holds (see `FlowInfo::unset_at_head`),
    /// with the one value that the back edges carry of the name (`head_values`), as the flow after
    /// the loop has it, and with the head's phi key elsewhere. Where no back edge writes the name,
    /// the head has it unset on every pass, so the path has no entry for the name, as the flow
    /// entering the loop had none.
    fn key_head_values(
        &mut self,
        entries: &mut [(NameId, Option<FlowInfo>)],
        head: LoopHeadId,
        head_values: &SmallMap<NameId, Option<FlowIdx>>,
    ) {
        for (id, entry) in entries {
            let value = head_values.get(id).copied();
            if value == Some(None)
                && entry
                    .as_ref()
                    .and_then(|info| info.value.as_ref())
                    .is_some_and(|value| value.idx == FlowIdx::LoopHead(head))
            {
                *entry = None;
                continue;
            }
            let Some(info) = entry else { continue };
            let idxs = info
                .value
                .iter_mut()
                .map(|value| &mut value.idx)
                .chain(info.narrow.iter_mut().map(|narrow| &mut narrow.idx));
            for idx in idxs {
                if *idx == FlowIdx::LoopHead(head) {
                    *idx = match value {
                        Some(Some(value)) => value,
                        _ => {
                            let name = self.scopes.current().flow.name(*id).clone();
                            FlowIdx::Key(self.loop_head_phi(&name, head))
                        }
                    };
                }
            }
        }
    }

    /// The value at the head of the loop `closing` of each name that the path entering the loop
    /// left unset, where the paths back to the head determine it (see `merge_names`): the one
    /// value that they carry, or `None` where none of them writes the name.
    fn head_values<'d>(
        &self,
        closing: &Loop,
        paths: impl Iterator<Item = &'d Delta>,
    ) -> SmallMap<NameId, Option<FlowIdx>> {
        let head = FlowIdx::LoopHead(closing.head);
        // The head entries that `FlowInfo::unset_at_head` made.
        let unset_at_head = |entry: &FlowInfo| {
            entry.narrow.is_none()
                && entry.value.as_ref().is_some_and(|value| value.idx == head)
                && closing
                    .unset
                    .is_some_and(|unset| entry.loop_prior == FlowIdx::Key(unset))
        };
        // `None` for a name that the paths carry more than one value of.
        let mut carried: SmallMap<NameId, Option<FlowIdx>> = SmallMap::new();
        for (id, info) in paths.flat_map(|delta| delta.entries.iter()) {
            let Some(i) = closing.head_entry_index(*id) else {
                continue;
            };
            if !unset_at_head(&closing.head_entries[i].1) {
                continue;
            }
            let Some(info) = info else { continue };
            if info.value.as_ref().is_some_and(|value| value.idx == head) {
                continue;
            }
            let idx = info.idx();
            match carried.get_mut(id) {
                Some(value) if *value != Some(idx) => *value = None,
                Some(_) => {}
                None => {
                    carried.insert(*id, Some(idx));
                }
            }
        }
        closing
            .head_entries
            .iter()
            .filter(|(_, entry)| unset_at_head(entry))
            .filter_map(|(id, _)| match carried.get(id) {
                Some(Some(value)) => Some((*id, Some(*value))),
                Some(None) => None,
                None => Some((*id, None)),
            })
            .collect()
    }

    /// Replace the head phis that a path's entries hold with the value at the head where the
    /// phi is one value: `head_phi_values`, or the key that the phi forwards to.
    fn resolve_head_phis(
        &self,
        entries: &mut [(NameId, Option<FlowInfo>)],
        head_phi_values: &SmallMap<Idx<Key>, FlowIdx>,
    ) {
        for (_, info) in entries {
            let Some(info) = info else { continue };
            let idxs = info
                .value
                .iter_mut()
                .map(|value| &mut value.idx)
                .chain(info.narrow.iter_mut().map(|narrow| &mut narrow.idx));
            for idx in idxs {
                // A chain of such phis ends where it comes back to a key it passed.
                let mut passed = Vec::new();
                while let FlowIdx::Key(key) = *idx {
                    let next = match head_phi_values.get(&key) {
                        Some(value) => *value,
                        None => match self.idx_to_binding(key) {
                            Some(Binding::Forward(target))
                                if matches!(self.idx_to_key(key), Key::Phi(_)) =>
                            {
                                FlowIdx::Key(*target)
                            }
                            _ => break,
                        },
                    };
                    if passed.contains(&key) {
                        break;
                    }
                    passed.push(key);
                    *idx = next;
                }
            }
        }
    }

    /// Whether the type information at `idx`, an entry of `name`, may have facets: narrows and
    /// writes of attributes and items make them, and a join keeps only those that every branch
    /// has. So the head of a loop has no facets that the entry entering the loop lacks.
    fn may_have_facets(&self, name: &Name, idx: FlowIdx, depth: usize) -> bool {
        if depth > MAX_FLOW_NARROW_DEPTH {
            return true;
        }
        let head = match idx {
            FlowIdx::LoopHead(head) => head,
            FlowIdx::Key(mut idx) => loop {
                match self.idx_to_binding(idx) {
                    Some(binding) if let Some(next) = binding.forward_target() => idx = next,
                    // A gated value has its value's facets where its path is live, and is `Never`
                    // elsewhere.
                    Some(Binding::Gated(x)) => idx = x.1,
                    // Solving drops a branch whose termination key is `Never`, so the join keeps
                    // the facets that every branch without one has, or, if every branch has one,
                    // those of any of them.
                    Some(Binding::Phi(_, branches, _)) => {
                        let may_have = |branch: &BranchInfo| {
                            self.may_have_facets(name, FlowIdx::Key(branch.value_key), depth + 1)
                        };
                        let mut kept = branches.iter().filter(|branch| branch.reach.is_none());
                        return match kept.next() {
                            Some(first) => may_have(first) && kept.all(may_have),
                            None => branches.iter().any(may_have),
                        };
                    }
                    Some(Binding::LoopPhi(phi)) => {
                        return self.may_have_facets(name, FlowIdx::Key(phi.entering), depth + 1);
                    }
                    Some(
                        Binding::Narrow(..)
                        | Binding::AssignToAttribute(_)
                        | Binding::AssignToSubscript(_)
                        | Binding::Delete(_)
                        | Binding::ClearFacets(_),
                    ) => return true,
                    Some(_) => return false,
                    // A key without a binding yet is the head phi of an open loop, which the loop
                    // binds when it closes, or a key whose binding we cannot see yet.
                    None => {
                        match self.scopes.current().loops.iter().find(|open| {
                            self.scopes.loop_heads[open.head.0 as usize]
                                .phis()
                                .get(name)
                                .is_some_and(|phi| *phi == idx)
                        }) {
                            Some(open) => break open.head,
                            None => return true,
                        }
                    }
                }
            },
        };
        let scope = self.scopes.current();
        let entering = scope
            .loops
            .iter()
            .find(|open| open.head == head)
            .and_then(|open| {
                let id = scope.flow.id(Hashed::new(name))?;
                Some(scope.flow.get_at(open.mark, id)?.0.idx())
            });
        entering.is_some_and(|entering| self.may_have_facets(name, entering, depth + 1))
    }

    /// What a loop's back edge with the value `idx` carries to the loop-head phi `head`, if `idx`
    /// is a plain merge that has `head` among its operands, directly or through other plain merges:
    /// the merge without `head`, which is `None` when nothing else is left. The phi joins itself
    /// anyway, so it has the same least fixpoint with the merge without `head`, which does not
    /// depend on it. The copy keeps the conditions under which each other operand reaches the merge.
    fn back_edge_without_head(
        &mut self,
        name: &Name,
        idx: Idx<Key>,
        head: Idx<Key>,
        depth: usize,
    ) -> Option<Option<Idx<Key>>> {
        if idx == head {
            return Some(None);
        }
        if depth >= MAX_BACK_EDGE_MERGE_DEPTH {
            return None;
        }
        // A checkpoint after a merge has the merge's value.
        if let Some(Binding::FlowCheckpoint(checkpoint)) = self.idx_to_binding(idx) {
            return self.back_edge_without_head(name, checkpoint.target, head, depth);
        }
        let Some(Binding::Phi(JoinStyle::SimpleMerge, branches, None)) = self.idx_to_binding(idx)
        else {
            return None;
        };
        let branches = branches.clone();
        let mut changed = false;
        let mut kept = Vec::with_capacity(branches.len());
        for branch in branches {
            match self.back_edge_without_head(name, branch.value_key, head, depth + 1) {
                None => kept.push(branch),
                Some(None) => changed = true,
                Some(Some(value_key)) => {
                    changed = true;
                    kept.push(BranchInfo {
                        value_key,
                        reach: branch.reach,
                    });
                }
            }
        }
        if !changed {
            return None;
        }
        match kept.as_slice() {
            [] => Some(None),
            [only] if only.reach.is_none() => Some(Some(only.value_key)),
            _ => {
                let key = Key::LoopBackEdge(Box::new((
                    name.clone(),
                    self.idx_to_key(idx).range(),
                    self.idx_to_key(head).range(),
                )));
                // Every back edge that carries the merge carries the same copy.
                let copy = self.idx_for_promise(key);
                if self.idx_to_binding(copy).is_none() {
                    self.insert_binding_idx(
                        copy,
                        Binding::Phi(JoinStyle::SimpleMerge, kept.into_boxed_slice(), None),
                    );
                }
                Some(Some(copy))
            }
        }
    }

    /// Whether the name `id`, with the entry `entering` entering the loop `closing` (or its entry
    /// at the head, which keeps the same prior), is one that the path entering an enclosing loop
    /// left unset and that the scope binds only in `closing`'s body. The name then enters
    /// `closing` with the enclosing loop's head phi, which joins the unset value with the values
    /// that `closing` leaves the name with on earlier passes of the enclosing loop. Each of those
    /// is a value that `closing`'s back edges or `break`s carry, so the flow leaving `closing` at
    /// its head needs only the back edges' values, as for a name that enters unset, and a `break`
    /// that has not written the name since the head needs none.
    fn is_nested_unset(&self, id: NameId, entering: &FlowInfo, closing: &Loop) -> bool {
        let scope = self.scopes.current();
        let name = scope.flow.name(id);
        entering.left_unset_entering(name, &scope.loops, &self.scopes.loop_heads)
            && !closing.header_targets.contains(name)
            && scope.stat.0.get(name).is_some_and(|info| {
                closing.range.start() <= info.first_range.start()
                    && info.last_range.end() <= closing.body_end
            })
    }

    /// `info`, unset: a read of it reports the name as uninitialized.
    fn uninitialized(mut info: FlowInfo) -> FlowInfo {
        if let Some(value) = &mut info.value {
            value.style = FlowStyle::Uninitialized;
        }
        info
    }

    /// Whether `idx`, a value of `name`, is the head of the loop `head`, before or after its key
    /// is made.
    fn flow_idx_is_head(&self, name: &Name, idx: FlowIdx, head: LoopHeadId) -> bool {
        match idx {
            FlowIdx::LoopHead(other) => other == head,
            FlowIdx::Key(idx) => {
                self.scopes.loop_heads[head.0 as usize].phis().get(name) == Some(&idx)
            }
        }
    }

    /// The key a read of the local `name` finds where it is unset.
    fn unset_read_idx(&mut self, name: &Name) -> Idx<Key> {
        let key = self
            .scopes
            .current()
            .stat
            .0
            .get(name)
            .expect("a name the loop leaves unset is a local of the scope")
            .as_key(name);
        self.idx_for_promise(key)
    }

    /// The key of a name's phi at a loop's head, made the first time it is needed.
    fn loop_head_phi(&mut self, name: &Name, head: LoopHeadId) -> Idx<Key> {
        let loop_head = &self.scopes.loop_heads[head.0 as usize];
        if let Some(idx) = loop_head.phis().get(name) {
            return *idx;
        }
        let idx = self.idx_for_promise(Key::Phi(Box::new((name.clone(), loop_head.range))));
        self.scopes.loop_heads[head.0 as usize]
            .phis_mut()
            .insert(name.clone(), idx);
        idx
    }

    /// Join the end of a `with` statement's body, which is live, with the states where its later
    /// context managers and its body may raise, which the code after the statement runs in if a
    /// manager suppresses the exception. `raises` has the states of each region (see
    /// `exit_with_raise_regions`), the first manager's first, with the range of its key: the
    /// managers up to its own, whose context expressions are at `contexts`, may suppress them, so
    /// those paths end at the key, which solves to `Never` if none of them can suppress an
    /// exception, and the join drops them then. `entry`, where the first manager was entered, is
    /// the innermost open checkpoint.
    pub(crate) fn join_suppressed_raises(
        &mut self,
        entry: &Checkpoint,
        raises: Vec<(SuppressedRaises, TextRange)>,
        contexts: &[TextRange],
        kind: IsAsync,
        range: TextRange,
    ) {
        if raises.iter().all(|(raises, _)| raises.0.is_none()) {
            return;
        }
        // A statement that wrote nothing, on its way to its end or to any point where it may raise,
        // may raise only in the state it started in, which its end has too, so the join would
        // change nothing.
        if self
            .scopes
            .current()
            .flow
            .written_since(entry.mark)
            .next()
            .is_none()
            && raises.iter().all(|(raises, _)| {
                raises
                    .0
                    .as_ref()
                    .is_none_or(|values| values.names.is_empty() && values.unwritten.is_empty())
            })
        {
            return;
        }
        let exits = ManagerExits::new(self.context_exits(contexts, kind));
        let suppression = |k: usize| SuppressedException {
            exits: exits.prefix(k + 1),
            body: None,
        };
        let raises: Vec<(RaiseValues, TextRange, SuppressedException)> = raises
            .into_iter()
            .enumerate()
            .filter_map(|(k, (raises, key_range))| Some((raises.0?, key_range, suppression(k))))
            .collect();
        let Some((first, _, _)) = raises.first() else {
            return;
        };
        // Every region starts where the first manager was entered.
        let base = first.facts.clone();
        let scope = self.scopes.current_mut();
        let end = Delta {
            entries: scope.flow.take_since(entry.mark),
            facts: mem::take(&mut scope.flow.facts),
        };
        let mut raised = Vec::new();
        for (values, key_range, suppression) in raises {
            let suppresses = self.insert_binding(
                Key::SuppressedException(key_range),
                Binding::SuppressedException(Box::new(suppression)),
            );
            let mut paths = values.into_paths(&[&end]);
            paths.facts.last_stmt_expr = Some(suppresses);
            raised.push(paths);
        }
        // A path takes the end's key for a value that it holds under another key.
        let flow = &self.scopes.current().flow;
        let end_index: SmallMap<NameId, usize> = end
            .entries
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (*id, i))
            .collect();
        let at_end = |id: NameId| match end_index.get(&id) {
            Some(i) => end.entries[*i].1.as_ref(),
            None => flow.get(id).map(|(info, _)| info),
        };
        for paths in &mut raised {
            self.reuse_equal_values(paths, |id| at_end(id).and_then(|info| info.value.clone()));
        }
        // A class body takes the definitions of its fields from the flow at its end, so a path
        // where the body may raise keeps the end's entries: only the narrows of the values that it
        // shares with the end join.
        if self.scopes.in_class_body() {
            let value = |info: &FlowInfo| info.value.as_ref().map(|value| value.idx);
            let shares_value = |id: NameId, info: &Option<FlowInfo>| {
                info.as_ref().is_some_and(|info| {
                    at_end(id).is_some_and(|at_end| value(at_end) == value(info))
                })
            };
            for paths in &mut raised {
                let own: SmallMap<NameId, Vec<Option<FlowInfo>>> =
                    mem::take(&mut paths.names).into_iter().collect();
                // A name the end writes takes the end's entry where a state gives it another
                // value, and the state's entry where it does not. A state that the paths did not
                // write the name in has its entry where the statement started. The projection
                // can introduce duplicates of the end's entry only.
                let mut names: Vec<(NameId, Vec<Option<FlowInfo>>)> = end
                    .entries
                    .iter()
                    .map(|(id, end_info)| {
                        let start;
                        let states: &[Option<FlowInfo>] = match own.get(id) {
                            Some(states) => states,
                            None => {
                                start = [flow.get(*id).map(|(info, _)| info.clone())];
                                &start
                            }
                        };
                        let mut infos: Vec<Option<FlowInfo>> = Vec::with_capacity(states.len());
                        let mut has_end = false;
                        for info in states {
                            let info = if shares_value(*id, info) {
                                info
                            } else {
                                end_info
                            };
                            if info == end_info {
                                if has_end {
                                    continue;
                                }
                                has_end = true;
                            }
                            infos.push(info.clone());
                        }
                        (*id, infos)
                    })
                    .collect();
                // Another name keeps only the entries that have its value at the end.
                names.extend(
                    own.into_iter()
                        .filter(|(id, _)| !end_index.contains_key(id))
                        .filter_map(|(id, infos)| {
                            let infos: Vec<Option<FlowInfo>> = infos
                                .into_iter()
                                .filter(|info| shares_value(id, info))
                                .collect();
                            (!infos.is_empty()).then_some((id, infos))
                        }),
                );
                paths.names = names;
            }
        }
        // Where no manager may suppress an exception, the paths where the body may raise are dead,
        // and the join must not depend on their values, which can hold a loop's head and its
        // narrows and so bring them into the loop's fixpoint: each value of a name on such a path
        // that differs from the end's joins through its path's key (see `Binding::Gated`).
        let to_gate: Vec<(usize, usize, usize, Idx<Key>, Name, FlowIdx)> = raised
            .iter()
            .enumerate()
            .flat_map(|(path, paths)| {
                let gate = paths
                    .facts
                    .last_stmt_expr
                    .expect("the states where the body may raise end at their key");
                paths
                    .names
                    .iter()
                    .enumerate()
                    .flat_map(move |(name, (id, infos))| {
                        let at_end = at_end(*id);
                        infos.iter().enumerate().filter_map(move |(value, info)| {
                            let info = info.as_ref()?;
                            at_end
                                .is_none_or(|at_end| at_end.idx() != info.idx())
                                .then(|| {
                                    (path, name, value, gate, flow.name(*id).clone(), info.idx())
                                })
                        })
                    })
            })
            .collect();
        let mut gated = SmallMap::new();
        for (path, name, value, gate, name_of, idx) in to_gate {
            let gated_value = self.flow_idx_key(&name_of, idx);
            let key = *gated.entry((gate, gated_value)).or_insert_with(|| {
                self.insert_binding(
                    Key::Gated(Box::new((gate, gated_value, range))),
                    Binding::Gated(Box::new((gate, gated_value))),
                )
            });
            let info = raised[path].names[name].1[value]
                .as_mut()
                .expect("a value to gate is on the path");
            info.narrow = Some(FlowNarrow {
                idx: FlowIdx::Key(key),
            });
            // The gate decides whether the path's value is solved at all, so the checkpoints on
            // the path stay behind it: a checkpoint after the merge does not name them. Solving the
            // path once the gate lets it through reaches them within the depth counted here.
            info.chain = NarrowChain {
                depth: info.chain.depth + 1,
                checkpoints: ThinVec::new(),
            };
        }
        let paths = iter::once(MergePath::new(end, Unwritten::AtMark))
            .chain(raised.into_iter().map(RaisePaths::into_merge_path))
            .collect();
        self.merge_flow(base, paths, range, MergeStyle::Exclusive, None);
    }

    /// Join only new plain narrows of unchanged local values with the suppression baseline.
    /// Assignments, facets, initialization, and continuation state are left untouched.
    pub(crate) fn merge_with_narrows(
        &mut self,
        entry: &Checkpoint,
        excluded: &SmallSet<Name>,
        range: TextRange,
        suppression: SuppressedException,
    ) {
        let plain_chain = |mut idx, value| {
            for _ in 0..MAX_FLOW_NARROW_DEPTH {
                if idx == value {
                    return true;
                }
                match self.idx_to_binding(idx) {
                    Some(Binding::Narrow(prior, op, _)) if op.is_plain_root() => idx = *prior,
                    _ => return false,
                }
            }
            idx == value
        };
        let scope = self.scopes.current();
        // A name the body did not write has the same entry before and after it.
        let candidates: Vec<_> = scope
            .flow
            .entries_at(entry.mark)
            .into_iter()
            .filter_map(|(id, before)| {
                let name = scope.flow.name(id);
                if excluded.contains(name)
                    || !matches!(
                        scope.stat.0.get(name).map(|info| &info.style),
                        Some(StaticStyle::SingleDef(_))
                    )
                {
                    return None;
                }
                let (before, stamp) = before?;
                let before = scope.seen_at(entry.mark, id, before, stamp);
                let after = scope.flow_info_of(id)?;
                let (before_value, after_value) = (before.value()?, after.value()?);
                // A loop-head value is a phi, not a parameter or an assignment.
                let (
                    FlowIdx::Key(before_idx),
                    FlowIdx::Key(after_idx),
                    FlowIdx::Key(before_value_idx),
                ) = (before.idx(), after.idx(), before_value.idx)
                else {
                    return None;
                };
                if before_value.idx != after_value.idx
                    || before_value.style != after_value.style
                    || before.initialized() != InitializationStatus::Initialized
                    || after.initialized() != InitializationStatus::Initialized
                    || !matches!(
                        self.idx_to_binding(before_value_idx),
                        Some(Binding::FunctionParameter(_) | Binding::NameAssign(_))
                    )
                    || before_idx == after_idx
                    || !plain_chain(before_idx, before_value_idx)
                    || !plain_chain(after_idx, before_value_idx)
                {
                    return None;
                }
                Some((name.clone(), before_idx, after_idx, before_value_idx))
            })
            .collect();
        if candidates.is_empty() {
            return;
        }
        let suppresses = self.insert_binding(
            Key::SuppressionNarrow(range),
            Binding::SuppressedException(Box::new(suppression)),
        );
        // The join's label: the path after the body always reaches it, and the path from the
        // `with` statement's entry does when the context manager may suppress an exception.
        let label = Some(self.new_label(Box::new([None, Some(suppresses)])));
        for (name, before, after, value) in candidates {
            // Only this boundary creates ordinary name Phi keys at the with-statement range.
            // Nested if/try/loop merges use their own distinct statement ranges.
            let merged = self.merge_idxs(
                &name,
                [FlowIdx::Key(before), FlowIdx::Key(after)]
                    .into_iter()
                    .collect(),
                PhiKey {
                    range,
                    promised: None,
                    loop_head: None,
                },
                None,
                JoinStyle::NarrowOf(FlowIdx::Key(value)),
                &SmallSet::new(),
                vec![(FlowIdx::Key(after), None), (FlowIdx::Key(before), Some(1))],
                label,
            );
            let merged = self.flow_idx_key(&name, merged);
            self.narrow_in_current_flow(Hashed::new(&name), merged);
        }
    }

    /// If a back edge changes only fields, each field is determined by its last store. Follow
    /// the actual receiver reads so a merge, rebinding or narrow stops the projection.
    fn loop_attribute_effects(
        &mut self,
        name: &Name,
        head: Idx<Key>,
        entering: Idx<Key>,
        branches: &SmallSet<Idx<Key>>,
        writes: &SmallSet<Idx<Key>>,
    ) -> Option<Box<[(Name, Idx<Key>)]>> {
        // Short chains already fit in one stretch. Splitting each of their fields into a
        // separate calculation can be pure overhead when the writes read each other.
        if writes.len() < MAX_FLOW_NARROW_DEPTH
            || branches.len() != 2
            || !branches.contains(&entering)
        {
            return None;
        }
        let mut cursor = *branches.iter().find(|idx| **idx != entering)?;
        let mut last = SmallMap::new();
        let mut count = 0;
        let mut first = SmallMap::new();
        while cursor != head {
            match self.idx_to_binding(cursor)? {
                Binding::FlowCheckpoint(checkpoint) => cursor = checkpoint.target,
                Binding::AssignToAttribute(store)
                    if writes.contains(&cursor) && store.effect.is_none() =>
                {
                    let Expr::Name(base) = store.attr.value.as_ref() else {
                        return None;
                    };
                    let ExprOrBinding::Expr(_) = &*store.value else {
                        return None;
                    };
                    if base.id != *name || count == writes.len() {
                        return None;
                    }
                    count += 1;
                    let read = ShortIdentifier::expr_name(base);
                    first.insert(store.attr.attr.id.clone(), count);
                    if !last.contains_key(&store.attr.attr.id) {
                        if self.owns_lambda_parameters(cursor) {
                            return None;
                        }
                        last.insert(store.attr.attr.id.clone(), (read, cursor, count));
                    }
                    cursor = self.keys_at_name_read(read)?.0;
                }
                _ => return None,
            }
        }
        // The reads must account for the entire back edge. In particular, do not project
        // across a restart that discarded a prefix of the chain.
        if count != writes.len() {
            return None;
        }
        // Process final stores in execution order, so a read's source, when known, has
        // already been checked for the length of the dependency chain it would introduce.
        let mut effects = SmallMap::new();
        for (field, (read, idx, position)) in last.into_iter().rev() {
            let mut depth = 1;
            if let Some((load, attr, receiver)) = self.copied_field(idx, read, name) {
                let input = if let Some(&(source, previous_depth)) = effects.get(&attr) {
                    Some((source, previous_depth))
                } else if first.get(&attr).is_none_or(|first| *first <= position) {
                    // Positions count backwards from the end. The first write is this
                    // store or a later one, so the read still sees the head's field.
                    Some((head, 0))
                } else {
                    // An intermediate write, not the final one. Read the full receiver.
                    None
                };
                if let Some((source, previous_depth)) = input
                    && previous_depth < MAX_FLOW_NARROW_DEPTH
                    && source != receiver
                {
                    self.loop_field_reads.insert(load, (receiver, source));
                    depth += previous_depth;
                }
            }
            let key = self.insert_binding(
                Key::AttributeEffect(read),
                Binding::AttributeEffect(idx, entering),
            );
            let Some(Binding::AssignToAttribute(store)) = self.idx_to_binding_mut(idx) else {
                unreachable!("only direct attribute stores contribute effects")
            };
            store.effect = Some(key);
            effects.insert(field, (key, depth));
        }
        Some(
            effects
                .into_iter()
                .map(|(field, (idx, _))| (field, idx))
                .collect(),
        )
    }

    /// A direct field copy, possibly through a local. Check that the read saw the exact
    /// receiver the store sees, so a write between a temporary and its use cannot leak back.
    fn copied_field(
        &self,
        idx: Idx<Key>,
        target: ShortIdentifier,
        name: &Name,
    ) -> Option<(ShortIdentifier, Name, Idx<Key>)> {
        let Binding::AssignToAttribute(store) = self.idx_to_binding(idx)? else {
            return None;
        };
        let ExprOrBinding::Expr(value) = &*store.value else {
            return None;
        };
        let value = if let Expr::Name(local) = value {
            let (idx, _) = self.keys_at_name_read(ShortIdentifier::expr_name(local))?;
            let Binding::NameAssign(assign) = self.idx_to_binding(idx)? else {
                return None;
            };
            &assign.expr
        } else {
            value
        };
        let Expr::Attribute(attr) = value else {
            return None;
        };
        let Expr::Name(base) = &*attr.value else {
            return None;
        };
        let read = ShortIdentifier::expr_name(base);
        let (receiver, _) = self.keys_at_name_read(read)?;
        (base.id == *name && self.keys_at_name_read(target)?.0 == receiver)
            .then(|| (read, attr.attr.id.clone(), receiver))
    }

    /// The idx holding the merged type, given the idxs of the branch types, the writes to the
    /// name's attributes and items that the branches made since the merge's base, for each branch,
    /// its idx and its path in the merge's label `label`, and, for a loop's merge, the loop prior
    /// and the value entering the loop.
    fn merge_idxs(
        &mut self,
        name: &Name,
        branch_idxs: SmallSet<FlowIdx>,
        phi_key: PhiKey,
        loop_phi: Option<(FlowIdx, FlowIdx)>,
        join_style: JoinStyle<FlowIdx>,
        facet_writes: &SmallSet<Idx<Key>>,
        branch_infos: Vec<(FlowIdx, Option<u32>)>,
        label: Option<LabelId>,
    ) -> FlowIdx {
        if branch_idxs.len() == 1 {
            // We hit this case if any of these are true:
            // - the name was defined in the base flow and no branch modified it
            // - we're in a loop and there were only narrows
            // - the name was defined in only one branch
            // In all three cases the merged flow is just the one idx, so the phi is
            // needed only to honour a promise something in the loop already made.
            let idx = *branch_idxs.first().unwrap();
            if let Some(phi_idx) = phi_key.promised {
                let idx = self.flow_idx_key(name, idx);
                self.insert_binding_idx(phi_idx, Binding::Forward(idx));
            }
            idx
        } else {
            let phi_idx = match (phi_key.promised, phi_key.loop_head) {
                (Some(phi_idx), _) => phi_idx,
                (None, Some(head)) => self.loop_head_phi(name, head),
                (None, None) => {
                    self.idx_for_promise(Key::Phi(Box::new((name.clone(), phi_key.range))))
                }
            };
            // Only a join of narrows of a base needs the writes, which it joins as reassignments of
            // the base's attributes and items. At a loop's head, that is a join of back edges that
            // keep the value entering the loop and wrote some of its facets.
            let written_facets = (matches!(join_style, JoinStyle::NarrowOf(_))
                && !facet_writes.is_empty())
            .then(|| {
                self.scopes
                    .written_facets
                    .push(facet_writes.iter().copied().collect());
                WrittenFacetsId::new(self.scopes.written_facets.len() - 1)
            });
            let binding = match loop_phi {
                Some((prior, entering)) => {
                    let prior = self.flow_idx_key(name, prior);
                    let branches = branch_idxs
                        .into_iter()
                        .map(|idx| self.flow_idx_key(name, idx))
                        .collect();
                    let entering = self.flow_idx_key(name, entering);
                    let effects = written_facets.and_then(|_| {
                        self.loop_attribute_effects(
                            name,
                            phi_idx,
                            entering,
                            &branches,
                            facet_writes,
                        )
                    });
                    Binding::LoopPhi(Box::new(LoopPhi {
                        effects,
                        prior,
                        entering,
                        branches,
                        written_facets,
                    }))
                }
                None => Binding::Phi(
                    join_style.map(|idx| self.flow_idx_key(name, *idx)),
                    branch_infos
                        .into_iter()
                        .map(|(idx, path)| BranchInfo {
                            value_key: self.flow_idx_key(name, idx),
                            reach: path.map(|path| LabelPath {
                                label: label.expect("a path with a termination key has a label"),
                                path,
                            }),
                        })
                        .collect(),
                    written_facets,
                ),
            };
            self.insert_binding_idx(phi_idx, binding);
            FlowIdx::Key(phi_idx)
        }
    }

    /// Get the flow info for an item in the merged flow, which combines the idx
    /// holding the merged type information with the merged flow styles.
    ///
    /// That idx is the phi whenever the merge produces one — a Phi, or a LoopPhi
    /// if the merge is from a loop — and otherwise the single branch the merge
    /// collapsed to. A collapsed merge binds a Forward under the phi key only to
    /// honour a promise a loop already made.
    ///
    /// The default value will depend on whether we are still in a loop after the
    /// current merge. If so, we preserve the existing default; if not, the
    /// merged phi is the new default used for downstream loops.
    fn merged_flow_info(
        &mut self,
        name: &Name,
        merge_item: MergeItem,
        phi_key: PhiKey,
        merge_style: MergeStyle,
        n_branches: usize,
        label: Option<LabelId>,
    ) -> FlowInfo {
        // A name that the path entering a loop left unset joins its value at the loop's head as a
        // merge joins a name with no entry before it, so the join does not depend on the head.
        let base_idx = merge_item
            .base
            .as_ref()
            .filter(|base| {
                !base.left_unset_entering(
                    name,
                    &self.scopes.current().loops,
                    &self.scopes.loop_heads,
                )
            })
            .map(|base| base.idx());
        let base_value = merge_item
            .base
            .as_ref()
            .and_then(|base| Some(base.value.as_ref()?.idx));
        let base_facet_writes = merge_item.base.as_ref().and_then(|base| base.facet_writes);
        let base_entry_idx = merge_item.base.as_ref().map(FlowInfo::idx);
        let base_chain = merge_item.base.as_ref().map(|base| base.chain.clone());
        let mut merge_branches = merge_item.branches;
        // Track if base has a value for this name (for LoopDefinitelyRuns init check)
        let base_has_value = merge_item.base.as_ref().is_some_and(|b| b.value.is_some());
        // If this is a loop, we want to use the current default in any phis we produce,
        // and the base flow is part of the merge for type inference purposes.
        // Track whether we added base so we can correctly count total branches later.
        let (loop_phi, added_base_to_merge) = if merge_style.is_loop()
            && let Some(base) = merge_item.base
        {
            // The phi starts from the base's loop prior, and the base holds the value entering
            // the loop.
            let loop_phi = (base.loop_prior, base.idx());
            // The path entering the loop has no termination key, so its number is never read.
            let path = merge_branches.len() as u32;
            merge_branches.push(MergeBranchEntry {
                flow_info: Some(base),
                termination_key: None,
                path,
            });
            (Some(loop_phi), true)
        } else {
            (None, false)
        };
        let contained_in_loop = self.scopes.loop_depth() > 0;
        let merged_loop_prior = |merged_idx| {
            if contained_in_loop && let Some((prior, _)) = loop_phi {
                prior
            } else {
                merged_idx
            }
        };
        // Collect the idxs.
        //
        // Skip over all branches whose value is the phi, unless they wrote to its attributes or
        // items - this is only possible in loops, and it benefits us by:
        // - Allowing us to skip over branches that either don't change the binding
        //   at all or only perform narrow operations. In many cases, this can
        //   allow us to avoid the loop recursion altogether.
        // - Ensuring that even if we cannot eliminate the Phi, it won't be directly
        //   recursive in itself (which just makes more work in the solver).
        //
        // Note that because the flow above the loop flows into the Phi, this
        // can never result in empty `branch_idxs`.
        //
        // We keep track separately of `value_idxs` and `branch_idxs` so that
        // we know whether to treat the Phi binding as a value or a narrow - it's
        // a narrow only when all the value idxs are the same.
        let mut value_idxs = SmallSet::with_capacity(merge_branches.len());
        let mut branch_idxs = SmallSet::with_capacity(merge_branches.len());
        let mut branch_facet_writes = Vec::with_capacity(merge_branches.len());
        let mut branch_infos = Vec::with_capacity(merge_branches.len());
        // The chains of the branches that the merge joins.
        let mut chain = NarrowChain::default();
        let mut styles = Vec::with_capacity(merge_branches.len());
        // For each distinct value and style, the value, the position of its style, and the
        // termination keys of the branches that carry it, or `None` once one of them has no key.
        let mut styled_values: Vec<(FlowIdx, usize, Option<Vec<Idx<Key>>>)> =
            Vec::with_capacity(merge_branches.len());
        // Past `KEYED_PAST` of `styled_values`, the first with each value, so that finding one
        // takes constant time however many branches the merge has.
        let mut styled_by_value: SmallMap<FlowIdx, usize> = SmallMap::new();
        let n_merge_branches = merge_branches.len();
        let mut n_values = 0;
        let mut n_possibly_set_branches = 0;
        // Collect termination keys from branches that don't define the variable.
        // These will be used for deferred uninitialized checks at solve time.
        let mut missing_branch_termination_keys = Vec::new();
        // A plain loop's base is a path past the loop even when the name is absent from it, in
        // which case the base is not among the merged branches.
        let mut n_unterminated_missing_branches =
            usize::from(matches!(merge_style, MergeStyle::Loop) && !added_base_to_merge);
        // The base is merged last, and only for loops. A loop that definitely runs never
        // reaches the merge from its base, so the base does not count as a missing branch.
        let base_position = (added_base_to_merge
            && matches!(merge_style, MergeStyle::LoopDefinitelyRuns))
        .then(|| merge_branches.len() - 1);
        // A scope that does not own a name, such as a comprehension reading a name of the function
        // around it, sees the enclosing scope's value of the name wherever it holds no value of its
        // own. A branch without a value of its own then leaves the name as initialized as a read
        // there finds it in the enclosing scopes (see `Scopes::enclosing_flow_style`), rather than
        // unset.
        let enclosing_style = if merge_branches.iter().any(|branch| {
            branch
                .flow_info
                .as_ref()
                .is_some_and(|info| info.value.is_none())
        }) && merge_branches.iter().any(|branch| {
            branch
                .flow_info
                .as_ref()
                .is_some_and(|info| info.value.is_some())
        }) && !self.scopes.current_static_contains(name)
        {
            self.scopes.enclosing_flow_style(name)
        } else {
            None
        };
        for (position, merge_branch) in merge_branches.into_iter().enumerate() {
            let style =
                merge_branch
                    .flow_info
                    .as_ref()
                    .and_then(|flow_info| match &flow_info.value {
                        Some(v) => Some(&v.style),
                        None => enclosing_style.as_ref(),
                    });
            // A branch that may have left the name unset, such as one carrying what a loop that
            // may run zero times left behind, leaves it unset at the merge only if the branch
            // reaches it. With a termination key, that is decided at solve time like a missing
            // branch, and its style does not count. Without one, its style carries the doubt.
            let unset_unless_terminated = matches!(style, Some(FlowStyle::PossiblyUninitialized))
                && merge_branch.termination_key.is_some();
            n_possibly_set_branches += usize::from(unset_unless_terminated);
            // A branch with FlowStyle::Uninitialized (e.g., after exception variable
            // unbinding via mark_as_deleted) does not define the variable, and nor does a class
            // body's declaration without a value, which has the style of a class field without one.
            let defines =
                style.is_some_and(|style| !style.leaves_unset()) && !unset_unless_terminated;
            if !defines && Some(position) != base_position {
                match merge_branch.termination_key {
                    Some(termination_key) => missing_branch_termination_keys.push(termination_key),
                    None => n_unterminated_missing_branches += 1,
                }
            }
            let Some(flow_info) = merge_branch.flow_info else {
                continue;
            };
            let branch_idx = flow_info.idx();
            branch_facet_writes.push(flow_info.facet_writes);
            // A back edge whose value is a plain merge with the loop-head phi among its operands
            // carries the merge without the phi instead, so the phi and the merge make no cycle.
            let without_head = if merge_style.is_loop()
                && let Some(head) = phi_key.promised
                && let Some(FlowValue {
                    idx: FlowIdx::Key(value),
                    ..
                }) = &flow_info.value
                // A checkpoint after the value has the value's answer.
                && flow_info.narrow.as_ref().is_none_or(|narrow| {
                    matches!(narrow.idx, FlowIdx::Key(idx)
                        if matches!(self.idx_to_binding(idx),
                            Some(Binding::FlowCheckpoint(checkpoint)) if checkpoint.target == *value))
                }) {
                self.back_edge_without_head(name, *value, head, 0)
            } else {
                None
            };
            let reach = merge_branch.termination_key.map(|_| merge_branch.path);

            // The BranchInfo always sees the branch_idx, which will be
            // a narrow if one exists, otherwise the value. Each branch may have a
            // termination key, which potentially causes us to ignore it in the Phi based
            // on Never/NoReturn type information.
            let branch_idx = match without_head {
                Some(Some(value)) => FlowIdx::Key(value),
                // The merge has nothing but the phi, so the back edge keeps the head's value.
                Some(None) => phi_key.promised.map_or(branch_idx, FlowIdx::Key),
                None => branch_idx,
            };
            if !phi_key.is_phi(branch_idx) {
                branch_infos.push((branch_idx, reach));
            }

            let (carried, keeps_phi) = match flow_info.value {
                Some(v) => {
                    // A branch that does not define the name still contributes its idx to type
                    // inference.
                    if defines {
                        n_values += 1;
                    }
                    let value_idx = match without_head {
                        Some(Some(value)) => FlowIdx::Key(value),
                        Some(None) => phi_key.promised.map_or(v.idx, FlowIdx::Key),
                        None => v.idx,
                    };
                    let keeps_phi = phi_key.is_phi(value_idx);
                    if keeps_phi {
                        // A back edge that keeps the loop-head value adds nothing to the phi if it
                        // only narrowed the value. Writes to the value's attributes and items are
                        // not narrows, so a back edge that made one joins the phi, unless the entry
                        // entering the loop has no facets that the writes could change: the join
                        // keeps only the facets that every branch has.
                        if self
                            .scopes
                            .facet_writes
                            .since(flow_info.facet_writes, base_facet_writes)
                            .next()
                            .is_some()
                            && base_entry_idx.is_some_and(|idx| self.may_have_facets(name, idx, 0))
                        {
                            branch_idxs.insert(branch_idx);
                            chain.include_branch(&flow_info.chain);
                        }
                        // Such a back edge may still have left the name unset on some of its
                        // paths, as when it deleted the name on one of them, so its style joins
                        // the merge.
                        if unset_unless_terminated
                            || !matches!(
                                v.style,
                                FlowStyle::PossiblyUninitialized | FlowStyle::MaybeInitialized(_)
                            )
                        {
                            continue;
                        }
                    } else {
                        value_idxs.insert(value_idx);
                    }
                    (Some((v.idx, v.style)), keeps_phi)
                }
                // The enclosing scope's value joins no phi of this scope, and only its style counts.
                None => (
                    enclosing_style.clone().map(|style| {
                        if defines {
                            n_values += 1;
                        }
                        (branch_idx, style)
                    }),
                    false,
                ),
            };
            // Branches can share a value with different styles, such as a `break` that assigned it
            // and the fall-through of a loop that may not have run, so a value is deduplicated
            // only together with its style.
            if let Some((idx, style)) = carried
                && !unset_unless_terminated
            {
                let find = |styled_values: &[(FlowIdx, usize, _)]| {
                    styled_values
                        .iter()
                        .position(|(seen, position, _)| *seen == idx && styles[*position] == style)
                };
                let found = if styled_by_value.is_empty() {
                    find(&styled_values)
                } else {
                    match styled_by_value.get(&idx) {
                        Some(&first) if styles[styled_values[first].1] == style => Some(first),
                        // A value with another style is rare.
                        Some(_) => find(&styled_values),
                        None => None,
                    }
                };
                if let Some((_, _, keys)) = found.map(|i| &mut styled_values[i]) {
                    *keys = keys
                        .take()
                        .zip(merge_branch.termination_key)
                        .map(|(mut keys, key)| {
                            keys.push(key);
                            keys
                        });
                } else {
                    styled_values.push((
                        idx,
                        styles.len(),
                        merge_branch.termination_key.map(|key| vec![key]),
                    ));
                    styles.push(style);
                    if !styled_by_value.is_empty() {
                        styled_by_value
                            .entry(idx)
                            .or_insert(styled_values.len() - 1);
                    } else if styled_values.len() > KEYED_PAST {
                        for (i, (seen, _, _)) in styled_values.iter().enumerate() {
                            styled_by_value.entry(*seen).or_insert(i);
                        }
                    }
                }
            }
            if keeps_phi {
                continue;
            }
            branch_idxs.insert(branch_idx);
            chain.include_branch(&flow_info.chain);
        }

        // A path on which the name is unset reaches this merge only through the branches that
        // carry its value, so it continues only if one of their termination keys is not `Never`.
        // Those branches share one node for the merge. When every branch carries the value,
        // reaching the merge is enough, so the paths need no new node.
        for (_, position, keys) in styled_values {
            if let FlowStyle::MaybeInitialized(nodes) = &mut styles[position]
                && let Some(keys) = keys
                && keys.len() < n_merge_branches
            {
                *nodes = vec![self.scopes.unset_nodes.push_merge(keys, mem::take(nodes))];
            }
        }

        let definition_status = determine_definition_status(
            merge_style,
            base_has_value,
            n_values,
            n_possibly_set_branches,
            n_branches,
            n_unterminated_missing_branches,
            missing_branch_termination_keys,
        );
        // The branches that leave the name unset start a path at this merge.
        let unset_here = match &definition_status {
            DefinitionStatus::DeferredCheck(keys) => {
                Some(self.scopes.unset_nodes.push_start(keys.clone()))
            }
            DefinitionStatus::Defined | DefinitionStatus::NotDefined => None,
        };

        // A join that is the base's own entry, as where no branch changed the name, is no step of
        // the name's chain, which stays as the base has it, so the merge leaves the entry as it
        // was (see `FlowInfo::is_unchanged_from`).
        let merged_chain = |idx: FlowIdx, reassigned: bool| {
            if !reassigned
                && base_entry_idx == Some(idx)
                && let Some(base) = base_chain
            {
                return base;
            }
            chain.depth = chain.depth.max(1);
            chain
        };

        // Helper to compute the final FlowStyle based on definition status.
        let compute_final_style = |styles: Vec<FlowStyle>| -> FlowStyle {
            match &definition_status {
                // Every branch that leaves the name unset has a key, so the keys decide those
                // branches. A branch that may hold the name without a key keeps its doubt.
                DefinitionStatus::DeferredCheck(_) => FlowStyle::merged(
                    true,
                    styles
                        .into_iter()
                        .filter(|style| !style.leaves_unset())
                        .chain(unset_here.map(|node| FlowStyle::MaybeInitialized(vec![node]))),
                ),
                DefinitionStatus::Defined => FlowStyle::merged(true, styles.into_iter()),
                DefinitionStatus::NotDefined => FlowStyle::merged(false, styles.into_iter()),
            }
        };

        // A join of narrows (of one value, or of none) needs the writes to the name's attributes and
        // items that the branches made since the base: the writes in front of the base's, or, on
        // a branch whose value is newer than the base, which is then the join's base, all of the
        // branch's writes.
        let facet_writes: SmallSet<Idx<Key>> = if value_idxs.len() <= 1 {
            branch_facet_writes
                .into_iter()
                .flat_map(|newest| self.scopes.facet_writes.since(newest, base_facet_writes))
                .collect()
        } else {
            SmallSet::new()
        };
        match value_idxs.len() {
            // If there are no values, then this name isn't assigned at all
            // and is only narrowed (it's most likely a capture, but could be
            // a local if the code we're analyzing is buggy)
            0 => {
                let merged_idx = self.merge_idxs(
                    name,
                    branch_idxs,
                    phi_key,
                    loop_phi,
                    base_idx.map_or(JoinStyle::SimpleMerge, JoinStyle::NarrowOf),
                    &facet_writes,
                    branch_infos.clone(),
                    label,
                );
                FlowInfo {
                    value: None,
                    narrow: Some(FlowNarrow { idx: merged_idx }),
                    chain: merged_chain(merged_idx, false),
                    loop_prior: merged_loop_prior(merged_idx),
                    facet_writes: self
                        .scopes
                        .facet_writes
                        .extend(base_facet_writes, facet_writes),
                }
            }
            // If there is exactly one value (after discarding the phi itself,
            // for a loop), then the phi should be treated as a narrow, not a
            // value, and the value should continue to point at upstream.
            1 => {
                let value = *value_idxs.first().unwrap();
                // The branches narrow their shared value, which need not be the base's: every
                // path out of a loop carries the value at the loop's head, while the merge's base
                // is the flow entering the loop.
                let narrowed = match (base_idx, base_value) {
                    (Some(_), base_value) if base_value != Some(value) => Some(value),
                    _ => base_idx,
                };
                let merged_idx = self.merge_idxs(
                    name,
                    branch_idxs,
                    phi_key,
                    loop_phi,
                    narrowed.map_or(JoinStyle::SimpleMerge, JoinStyle::NarrowOf),
                    &facet_writes,
                    branch_infos.clone(),
                    label,
                );
                FlowInfo {
                    value: Some(FlowValue {
                        idx: value,
                        style: compute_final_style(styles),
                    }),
                    narrow: Some(FlowNarrow { idx: merged_idx }),
                    chain: merged_chain(merged_idx, false),
                    loop_prior: merged_loop_prior(merged_idx),
                    facet_writes: self
                        .scopes
                        .facet_writes
                        .extend(base_facet_writes, facet_writes),
                }
            }
            // If there are multiple values, then the phi should be treated
            // as a value (it may still include narrowed type information,
            // but it is not reducible to just narrows).
            _ => {
                let merged_idx = self.merge_idxs(
                    name,
                    branch_idxs,
                    phi_key,
                    loop_phi,
                    base_idx.map_or(JoinStyle::SimpleMerge, JoinStyle::ReassignmentOf),
                    &facet_writes,
                    branch_infos,
                    label,
                );
                // The phi is a new value, whose facet writes start here.
                FlowInfo {
                    value: Some(FlowValue {
                        idx: merged_idx,
                        style: compute_final_style(styles),
                    }),
                    narrow: None,
                    chain: merged_chain(merged_idx, true),
                    loop_prior: merged_loop_prior(merged_idx),
                    facet_writes: None,
                }
            }
        }
    }

    /// The entry a merged path holds for a name its delta lacks, given the name's entry `v` at the
    /// merge's mark.
    fn unwritten_entry(
        &mut self,
        id: NameId,
        v: Option<&FlowInfo>,
        unwritten: Unwritten,
        closing: Option<&Loop>,
    ) -> Option<FlowInfo> {
        let v = v?;
        if matches!(unwritten, Unwritten::AtMark) {
            return Some(v.clone());
        }
        let closing = closing.expect("only the paths of a loop being closed start at its head");
        if matches!(unwritten, Unwritten::AtHeadKeyed) && !closing.back_edge_writes.contains(&id) {
            return Some(v.clone());
        }
        let head = FlowIdx::LoopHead(closing.head);
        let (name, mut info) = {
            let scope = self.scopes.current();
            let name = scope.flow.name(id).clone();
            let info = closing.head_entry(v.clone(), &name, &scope.stat, head);
            (name, info)
        };
        if matches!(unwritten, Unwritten::AtHeadKeyed) {
            let idxs = info
                .value
                .iter_mut()
                .map(|value| &mut value.idx)
                .chain(info.narrow.iter_mut().map(|narrow| &mut narrow.idx));
            for idx in idxs {
                if *idx == head {
                    *idx = FlowIdx::Key(self.flow_idx_key(&name, head));
                }
            }
        }
        Some(info)
    }

    /// Make a merge's only path the current flow, which is the flow at the merge's mark.
    fn adopt(&mut self, delta: Delta, unwritten: Unwritten, closing: Option<&Loop>) {
        if !matches!(unwritten, Unwritten::AtMark) {
            // Only a loop's only `break` gets here: the paths through a loop's body meet at its
            // head, which always merges. Its entry for a name no back edge writes is the one at
            // the mark, which the flow already holds.
            let closing = closing.expect("only the paths of a loop being closed start at its head");
            let scope = self.scopes.current();
            let written: SmallSet<NameId> = delta.entries.iter().map(|(id, _)| *id).collect();
            let unwritten_ids: Vec<NameId> = closing
                .back_edge_writes
                .iter()
                .copied()
                .filter(|id| !written.contains(id) && scope.flow.get(*id).is_some())
                .collect();
            for id in unwritten_ids {
                let v = self.scopes.current().flow_info_of(id).map(Cow::into_owned);
                let info = self.unwritten_entry(id, v.as_ref(), unwritten, Some(closing));
                if let (Some(v), Some(info)) = (&v, &info)
                    && info.is_unchanged_from(v)
                {
                    continue;
                }
                self.scopes.current_mut().flow.write(id, info);
            }
        }
        let flow = &mut self.scopes.current_mut().flow;
        for (id, info) in delta.entries {
            flow.write(id, info);
        }
        flow.facts = delta.facts;
    }

    /// Merge paths into the current flow, which is the flow at their mark: `base` holds the facts
    /// there, and each path is what it changed since.
    fn merge_flow(
        &mut self,
        base: PathFacts,
        branches: Vec<MergePath>,
        range: TextRange,
        merge_style: MergeStyle,
        closing: Option<&Loop>,
    ) {
        // Short circuit when there is only one flow. Note that we can never short
        // circuit for loops, because (a) we need to merge with the base flow, and
        // (b) we have already promised the phi keys so we'll panic if we short-circuit.
        if !merge_style.is_loop() && branches.len() == 1 && branches[0].more.is_empty() {
            let path = branches.into_iter().next().unwrap();
            self.adopt(path.delta, path.unwritten, closing);
            return;
        }

        // We normally only merge the live branches (where control flow is not
        // known to terminate), but if nothing is live we still need to fill in
        // the Phi keys and potentially analyze downstream code, so in that case
        // we'll use the terminated branches.
        let (terminated_branches, live_branches): (Vec<_>, Vec<_>) = branches
            .into_iter()
            .partition(|path| path.delta.facts.has_terminated);
        let has_terminated = live_branches.is_empty() && !merge_style.is_loop();
        // An enclosing `with` can only resume the merged flow if at least one of the
        // paths that terminated it raised.
        let any_terminated_by_raise = terminated_branches
            .iter()
            .any(|path| path.delta.facts.terminated_by_raise);
        // A plain `Loop` may skip its body entirely, so the pre-loop flow stays a possible
        // path past it. `LoopDefinitelyRuns` means the body runs at least once, so it does
        // not. When no branch is live, the terminated ones decide: a branch that terminated
        // at a static test, such as a platform check, is not definitely unreachable.
        let all_are_unreachable = (!matches!(merge_style, MergeStyle::Loop)
            || base.is_definitely_unreachable)
            && if live_branches.is_empty() {
                &terminated_branches
            } else {
                &live_branches
            }
            .iter()
            .all(|path| path.delta.facts.is_definitely_unreachable);
        let flows = if has_terminated {
            terminated_branches
        } else {
            live_branches
        };
        let mut guarded_initializations = Vec::new();
        if !merge_style.is_loop()
            && let Some((first, rest)) = flows.split_first()
        {
            guarded_initializations = first.delta.facts.guarded_initializations.clone();
            for flow in rest.iter().map(|path| &path.delta) {
                // A fact is kept only if every path has it, so a path without facts leaves none.
                if flow.facts.guarded_initializations.is_empty() {
                    guarded_initializations.clear();
                }
                if guarded_initializations.is_empty() {
                    break;
                }
                // Keep facts on every path, active only if they are active on every path.
                let facts_by_key: SmallMap<_, &GuardedInitialization> = flow
                    .facts
                    .guarded_initializations
                    .iter()
                    .map(|other| (other.key(), other))
                    .collect();
                guarded_initializations.retain_mut(|fact| {
                    let Some(&other) = facts_by_key.get(&fact.key()) else {
                        return false;
                    };
                    fact.active &= other.active;
                    if fact.value != other.value {
                        fact.value = None;
                    }
                    true
                });
            }
        }
        // For a regular loop, we merge the base so there's one extra branch being merged.
        // For LoopDefinitelyRuns, we don't count the base as an extra branch because we
        // know the loop body will definitely execute at least once.
        let n_branches = flows.len()
            + if matches!(merge_style, MergeStyle::Loop) {
                1
            } else {
                0
            };

        // Collect all termination keys from flows (for building dense MergeItems)
        let all_termination_keys: Vec<Option<Idx<Key>>> = flows
            .iter()
            .map(|path| path.delta.facts.last_stmt_expr)
            .collect();
        // The merge's label, through which every phi at the merge finds the termination keys of
        // its branches' paths. A loop's last path is the one entering it. A merge none of whose
        // paths has a termination key needs no label, since every path reaches it.
        let label = all_termination_keys.iter().any(Option::is_some).then(|| {
            let paths = all_termination_keys
                .iter()
                .copied()
                .chain(merge_style.is_loop().then_some(None))
                .collect();
            self.new_label(paths)
        });

        let first_last_func_def = flows
            .first()
            .and_then(|path| path.delta.facts.last_func_def.clone());
        let last_func_def = if flows
            .iter()
            .all(|path| path.delta.facts.last_func_def == first_last_func_def)
        {
            first_last_func_def
        } else {
            None
        };

        // A branch that did not terminate syntactically may still end in a statement whose
        // type is only known to be `Never` at solve time, such as a `NoReturn` call or the
        // fall-through of a type-exhaustive `match`. If every live branch ends that way, the
        // merged flow is itself only conditionally live, so it carries a termination key of
        // its own for an enclosing merge to check. A loop always keeps the pre-loop path
        // live, so its merge never terminates this way.
        let last_stmt_expr = if has_terminated || merge_style.is_loop() {
            None
        } else {
            all_termination_keys
                .iter()
                .copied()
                .collect::<Option<SmallSet<Idx<Key>>>>()
                .map(|keys| {
                    if keys.len() == 1 {
                        *keys.first().unwrap()
                    } else {
                        // Each key is also its own termination key, so the join drops every
                        // branch that solves to `Never` and is `Never` only if all of them are.
                        let label = self.new_label(keys.iter().map(|key| Some(*key)).collect());
                        let branches = keys
                            .into_iter()
                            .enumerate()
                            .map(|(path, key)| BranchInfo {
                                value_key: key,
                                reach: Some(LabelPath {
                                    label,
                                    path: path as u32,
                                }),
                            })
                            .collect();
                        self.insert_binding(
                            Key::FlowTermination(range),
                            Binding::Phi(JoinStyle::SimpleMerge, branches, None),
                        )
                    }
                })
        };

        // Each reachable path must initialize an attribute. A missing assignment can
        // instead be justified by a Never-returning call on that path. Ordinary loops
        // include the pre-loop path because their bodies may execute zero times. A loop
        // that definitely runs keeps the pre-loop state only if no loop path survives, as
        // the local flow does.
        let include_base = match merge_style {
            MergeStyle::Loop => true,
            MergeStyle::LoopDefinitelyRuns => flows.is_empty(),
            MergeStyle::Exclusive | MergeStyle::Inclusive => false,
        };
        // A flow can be definitely unreachable without having terminated, such as after a loop
        // that always runs and always exits through `return`.
        let attribute_flows = flows
            .iter()
            .filter(|path| !path.delta.facts.is_definitely_unreachable)
            .map(|path| (&path.delta.facts, path.delta.facts.last_stmt_expr))
            .chain(include_base.then_some((&base, None)));
        let mut attribute_names = SmallSet::new();
        for (facts, _) in attribute_flows.clone() {
            for name in facts.instance_attribute_initialization.keys() {
                attribute_names.insert(name.clone());
            }
        }
        let mut instance_attribute_initialization = SmallMap::with_capacity(attribute_names.len());
        for name in attribute_names {
            let initialized = InitializationStatus::merge(
                &mut self.scopes.unset_nodes,
                attribute_flows.clone().map(|(facts, termination_key)| {
                    (
                        facts.instance_attribute_initialization.get(&name),
                        termination_key,
                    )
                }),
            );
            instance_attribute_initialization.insert(name, initialized);
        }

        let excluded_none_pairs = ExcludedNonePairs::intersection(
            flows
                .iter()
                .map(|path| &path.delta.facts.excluded_none_pairs)
                .chain(
                    matches!(merge_style, MergeStyle::Loop).then_some(&base.excluded_none_pairs),
                ),
        );

        let unwritten: Vec<Unwritten> = flows.iter().map(|path| path.unwritten).collect();
        let mut more = Vec::new();
        let deltas = flows
            .into_iter()
            .enumerate()
            .map(|(j, path)| {
                if !path.more.is_empty() {
                    more.push((j, path.more));
                }
                path.delta.entries
            })
            .collect();
        self.merge_names(
            deltas,
            &more,
            &unwritten,
            &all_termination_keys,
            range,
            merge_style,
            n_branches,
            label,
            closing,
        );

        // The resulting flow has terminated only if all branches had terminated.
        self.scopes.current_mut().flow.facts = PathFacts {
            excluded_none_pairs,
            instance_attribute_initialization,
            guarded_initializations,
            has_terminated,
            terminated_by_raise: has_terminated && any_terminated_by_raise,
            is_definitely_unreachable: all_are_unreachable,
            last_stmt_expr,
            last_func_def,
        };
    }

    /// Write the merged entries of the names the paths `deltas` may disagree on into the current
    /// flow, which is the flow at their mark: the names they wrote; for the merge at a loop's
    /// head, also the names whose phi has a key; and for the merge of a loop's `break`s, every
    /// name. A path that did not write a name holds the entry `unwritten` gives it, and a path
    /// in `more` gives the names there their other values too. The phis find their paths'
    /// termination keys through the merge's `label`.
    fn merge_names(
        &mut self,
        deltas: Vec<Vec<(NameId, Option<FlowInfo>)>>,
        more: &[(usize, SmallMap<NameId, Vec<Option<FlowInfo>>>)],
        unwritten: &[Unwritten],
        termination_keys: &[Option<Idx<Key>>],
        range: TextRange,
        merge_style: MergeStyle,
        n_branches: usize,
        label: Option<LabelId>,
        closing: Option<&Loop>,
    ) {
        let n_flows = deltas.len();
        let loop_head = if merge_style.is_loop() {
            self.scopes.closing_loop_head.take()
        } else {
            None
        };
        // The names whose phi at the closing loop's head has a key, which the merge there binds.
        let made: Vec<NameId> = match loop_head {
            Some(head) => {
                let flow = &self.scopes.current().flow;
                self.scopes.loop_heads[head.0 as usize]
                    .phis()
                    .keys()
                    .filter_map(|name| flow.id(Hashed::new(name)))
                    .collect()
            }
            None => Vec::new(),
        };
        // A `break` leaves with the head's value of a name a back edge writes, so the merge of a
        // loop's `break`s visits every name.
        let all_names = closing.is_some() && !merge_style.is_loop();
        let (candidates, mut table) = self
            .scopes
            .current_mut()
            .flow
            .merge_table(deltas, &made, all_names);
        for (i, id) in candidates.into_iter().enumerate() {
            let entries = &mut table[i * n_flows..(i + 1) * n_flows];
            let mut v = self.merge_base_entry(id);
            // The paths' entries of a name whose head phi joins the back edges with an unset value,
            // for the flow after the loop.
            let mut after_loop_entries = None;
            // A name that the path entering an enclosing loop left unset and that the scope binds
            // only in this loop's body (see `is_nested_unset`).
            let nested_unset = loop_head.is_some()
                && closing
                    .zip(v.as_ref())
                    .is_some_and(|(closing, entering)| self.is_nested_unset(id, entering, closing));
            if nested_unset {
                after_loop_entries = Some(entries.to_vec());
            }
            // A name that the path entering a loop left unset is unset at the loop's head on the
            // first iteration. If no back edge sets it, it stays unset, and a read in the loop that
            // saw the head's value reads it as unset. Otherwise, if something in the loop read the
            // head's value, the head's phi joins the back edges with an unset value, which solving
            // starts from when the phi is part of a cycle.
            if let Some(head) = loop_head
                && v.is_none()
                && let Some(closing) = closing
                && closing.head_entry_index(id).is_some()
            {
                let name = self.scopes.current().flow.name(id).clone();
                let carried = entries.iter().any(|entry| {
                    entry.as_ref().is_some_and(|info| {
                        info.as_ref()
                            .and_then(|info| info.value.as_ref())
                            .is_some_and(|value| !self.flow_idx_is_head(&name, value.idx, head))
                    })
                });
                let phi = self.scopes.loop_heads[head.0 as usize]
                    .phis()
                    .get(&name)
                    .copied();
                if !carried {
                    if let Some(phi) = phi {
                        let unset = self.unset_read_idx(&name);
                        self.insert_binding_idx(phi, Binding::Forward(unset));
                    }
                    continue;
                }
                if phi.is_some() {
                    let unset = closing
                        .unset
                        .expect("a name with a head entry and no entering entry enters unset");
                    after_loop_entries = Some(entries.to_vec());
                    v = Some(FlowInfo {
                        value: Some(FlowValue {
                            idx: FlowIdx::Key(unset),
                            style: FlowStyle::Uninitialized,
                        }),
                        narrow: None,
                        chain: NarrowChain::default(),
                        loop_prior: FlowIdx::Key(unset),
                        facet_writes: None,
                    });
                }
            }
            // A loop's merge leaves alone a name the loop leaves alone: one that every path
            // through the loop leaves with its entry at the head. It keeps the entry it had
            // entering the loop, and its phi, if it has a key, is that entry's value.
            if let Some(head) = loop_head
                && let Some(closing) = closing
                && let Some(v) = &v
                && self.leaves_alone(closing, id, v, entries)
            {
                let name = self.scopes.current().flow.name(id).clone();
                if let Some(phi) = self.scopes.loop_heads[head.0 as usize]
                    .phis()
                    .get(&name)
                    .copied()
                {
                    let value = self.flow_idx_key(&name, v.idx());
                    self.insert_binding_idx(phi, Binding::Forward(value));
                }
                // A nested loop's paths back to its head carry no value of the name, so the flow
                // leaving it at its head has it unset (see `is_nested_unset`): its `break`s carry
                // every value that it has there. The entry keeps the enclosing loop's head value,
                // so a read that reports the name and then takes it as set leaves the enclosing
                // loop's back edges with no new value.
                if nested_unset {
                    let unset = Self::uninitialized(v.clone());
                    self.scopes.current_mut().flow.write(id, Some(unset));
                }
                continue;
            }
            // The merges of a loop being closed see the flow entering it as the loop does.
            let entering = closing.and_then(|_| v.clone().map(Loop::entering));
            let base = entering.as_ref().or(v.as_ref());
            let mut branches = Vec::with_capacity(n_flows);
            for (j, entry) in entries.iter_mut().enumerate() {
                let flow_info = match entry.take() {
                    Some(info) => info,
                    None => self.unwritten_entry(id, v.as_ref(), unwritten[j], closing),
                };
                branches.push(MergeBranchEntry {
                    flow_info,
                    termination_key: termination_keys[j],
                    path: j as u32,
                });
                // A path that stands for several states gives the name its other values there.
                let others = more
                    .iter()
                    .filter(|(path, _)| *path == j)
                    .filter_map(|(_, values)| values.get(&id))
                    .flatten();
                for flow_info in others {
                    branches.push(MergeBranchEntry {
                        flow_info: flow_info.clone(),
                        termination_key: termination_keys[j],
                        path: j as u32,
                    });
                }
            }
            let n_branches = n_branches + branches.len() - n_flows;
            // A name that no branch gives an entry is unset after the merge: with no entry if it
            // had none before, and otherwise with the entry it had, uninitialized.
            if !merge_style.is_loop() && branches.iter().all(|branch| branch.flow_info.is_none()) {
                if let Some(base) = base {
                    let unset = Self::uninitialized(base.clone());
                    self.scopes.current_mut().flow.write(id, Some(unset));
                }
                continue;
            }
            // A name every branch leaves as it was keeps its flow info: a branch merge changes
            // only what some branch changed, even for a name that may be unset.
            if !merge_style.is_loop()
                && let Some(base) = base
                && branches.iter().all(|branch| {
                    branch
                        .flow_info
                        .as_ref()
                        .is_some_and(|info| info.is_unchanged_from(base))
                })
            {
                if entering.is_some() && !v.as_ref().is_some_and(|v| base.is_unchanged_from(v)) {
                    self.scopes.current_mut().flow.write(id, Some(base.clone()));
                }
                continue;
            }
            let name = self.scopes.current().flow.name(id).clone();
            // Only a loop's head promises phi keys, so only the merge there can find one.
            let promised = loop_head.and_then(|head| {
                self.scopes.loop_heads[head.0 as usize]
                    .phis()
                    .get(&name)
                    .copied()
            });
            let phi_key = PhiKey {
                range,
                promised,
                loop_head,
            };
            // The phi of a name that the path entering the loop left unset joins the back edges with
            // that unset value for the reads and the raise points in the loop. Where the back edges
            // carry one value, the flow after the loop has it, as when nothing in the loop reads
            // the head's value, so that what finds an assignment through its value, such as an
            // empty container's first use, a stored condition or a `TypeVar`'s declaration, finds
            // it after the loop too.
            let after_loop = match after_loop_entries {
                Some(entries) => {
                    let head = FlowIdx::LoopHead(loop_head.expect("only a loop's head has a phi"));
                    let mut branches = Vec::with_capacity(entries.len());
                    for (j, entry) in entries.into_iter().enumerate() {
                        let mut flow_info = entry.flatten();
                        // A path whose value is a plain merge with the head's phi among its
                        // operands carries the merge without the phi, as in the phi.
                        if let Some(phi) = promised
                            && let Some(info) = &mut flow_info
                            && info.narrow.is_none()
                            && let Some(value) = &mut info.value
                            && let FlowIdx::Key(key) = value.idx
                            && let Some(without) = self.back_edge_without_head(&name, key, phi, 0)
                        {
                            // A copy with one operand left is that operand after the loop, which
                            // the copy reaches only on the paths on which the operand does.
                            let without = without.map(|copy| match self.idx_to_binding(copy) {
                                Some(Binding::Phi(JoinStyle::SimpleMerge, branches, None))
                                    if let [only] = &**branches =>
                                {
                                    only.value_key
                                }
                                _ => copy,
                            });
                            value.idx = without.map_or(head, FlowIdx::Key);
                        }
                        branches.push(MergeBranchEntry {
                            flow_info,
                            termination_key: termination_keys[j],
                            path: j as u32,
                        });
                    }
                    let carried: SmallSet<FlowIdx> = branches
                        .iter()
                        .filter_map(|branch| branch.flow_info.as_ref())
                        .filter(|info| info.value.as_ref().is_none_or(|value| value.idx != head))
                        .map(FlowInfo::idx)
                        .collect();
                    match carried.len() {
                        1 => Some(Some(branches)),
                        // A nested loop's back edges that carry no value leave the name unset at
                        // the head as far as the flow after the loop goes: its `break`s carry
                        // every value that it has there.
                        0 if nested_unset => Some(None),
                        _ => None,
                    }
                }
                None => None,
            };
            let merged = self.merged_flow_info(
                &name,
                MergeItem {
                    base: base.cloned(),
                    branches,
                },
                phi_key,
                merge_style,
                n_branches,
                label,
            );
            let merged = match after_loop {
                Some(None) => {
                    let entering = v
                        .clone()
                        .expect("a nested loop's name enters with an entry");
                    let unset = Self::uninitialized(entering);
                    self.scopes.current_mut().flow.write(id, Some(unset));
                    continue;
                }
                Some(Some(branches)) => {
                    let mut after_loop = self.merged_flow_info(
                        &name,
                        MergeItem {
                            base: None,
                            branches,
                        },
                        PhiKey {
                            range,
                            promised: None,
                            loop_head,
                        },
                        merge_style,
                        n_branches,
                        label,
                    );
                    // Whether the name is set after the loop is as the phi has it.
                    if let Some(value) = &mut after_loop.value
                        && let Some(phi_value) = &merged.value
                    {
                        value.style = phi_value.style.clone();
                    }
                    // In a nested loop, the phi also joins the values that the loop left the name
                    // with on earlier passes of the enclosing loop, so it is not this one value.
                    if let Some(phi) = promised
                        && !nested_unset
                    {
                        self.scopes.head_phi_values.insert(phi, after_loop.idx());
                    }
                    after_loop
                }
                None => merged,
            };
            if !v.as_ref().is_some_and(|v| merged.is_unchanged_from(v)) {
                // A merge is a step of the name's chain too (see `MAX_FLOW_NARROW_DEPTH`).
                self.write_chain_entry(Hashed::new(&name), merged);
            }
        }
    }

    /// Whether every path through the loop `closing` leaves a name with its entry at the head,
    /// given its entry `v` entering the loop and the paths' entries for it (`None` for a path
    /// that did not write it, which leaves it at the head).
    fn leaves_alone(
        &self,
        closing: &Loop,
        id: NameId,
        v: &FlowInfo,
        entries: &[Option<Option<FlowInfo>>],
    ) -> bool {
        let head = self.entry_at_head(closing, id, v);
        entries.iter().all(|entry| match entry {
            None => true,
            Some(info) => info
                .as_ref()
                .is_some_and(|info| info.is_unchanged_from(&head)),
        })
    }

    /// A name's entry at the head of the loop `closing`, given its entry `v` entering the loop.
    fn entry_at_head<'l>(&self, closing: &'l Loop, id: NameId, v: &FlowInfo) -> Cow<'l, FlowInfo> {
        match closing.head_entry_index(id) {
            Some(i) => Cow::Borrowed(&closing.head_entries[i].1),
            None => {
                let scope = self.scopes.current();
                Cow::Owned(closing.head_entry(
                    v.clone(),
                    scope.flow.name(id),
                    &scope.stat,
                    FlowIdx::LoopHead(closing.head),
                ))
            }
        }
    }

    /// The back edges of the loop `closing` that reach its head, the end of its body and its
    /// `continue`s among `back_edges`, each with the entries in which it leaves the head and its
    /// termination key. The flow is the one entering the loop.
    fn back_edge_changes<'d>(
        &self,
        closing: &Loop,
        back_edges: impl Iterator<Item = &'d Delta>,
    ) -> Vec<(Vec<(NameId, Option<FlowInfo>)>, Option<Idx<Key>>)> {
        let scope = self.scopes.current();
        back_edges
            .filter(|delta| !delta.facts.has_terminated)
            .map(|delta| {
                let changes = delta
                    .entries
                    .iter()
                    .filter(|(id, info)| {
                        !scope.flow_info_of(*id).is_some_and(|v| {
                            info.as_ref().is_some_and(|info| {
                                info.is_unchanged_from(&self.entry_at_head(closing, *id, &v))
                            })
                        })
                    })
                    .cloned()
                    .collect();
                (changes, delta.facts.last_stmt_expr)
            })
            .collect()
    }

    /// Make the paths that leave a `for` loop that definitely runs the current flow, which is at
    /// the loop's head, `head`: its back edges, with their changes from `back_edge_changes`.
    /// Such a loop leaves normally only at the end of an iteration, while the phis at its head
    /// also join the flow entering it. A back edge holds the head's entry for a name it did not
    /// change, and the head's value for a value it did not change, so that a name it only
    /// narrowed keeps the value the merge at the head gave it.
    fn merge_back_edges(
        &mut self,
        head: LoopHeadId,
        back_edges: Vec<(Vec<(NameId, Option<FlowInfo>)>, Option<Idx<Key>>)>,
        range: TextRange,
    ) {
        let n_branches = back_edges.len();
        if n_branches == 0 {
            return;
        }
        let (mut deltas, termination_keys): (Vec<_>, Vec<_>) = back_edges.into_iter().unzip();
        let scope = self.scopes.current();
        let phis = self.scopes.loop_heads[head.0 as usize].phis();
        for entries in &mut deltas {
            entries.retain_mut(|(id, info)| {
                let Some(info) = info else {
                    return true;
                };
                let name = scope.flow.name(*id);
                if let Some(value) = &mut info.value
                    && (value.idx == FlowIdx::LoopHead(head)
                        || phis.get(name).map(|phi| FlowIdx::Key(*phi)) == Some(value.idx))
                {
                    match scope.flow_info_of(*id) {
                        // The merge at the head left the name without an entry: no path gives it
                        // a value, so this one leaves it unset, whatever it narrowed.
                        None => return false,
                        Some(merged) => match merged.value.as_ref() {
                            Some(merged) => value.idx = merged.idx,
                            None => info.value = None,
                        },
                    }
                }
                info.value.is_some() || info.narrow.is_some()
            });
        }
        // With one back edge, the merge needs no phi, so it needs no label either.
        let label = (n_branches > 1 && termination_keys.iter().any(Option::is_some))
            .then(|| self.new_label(termination_keys.iter().copied().collect()));
        // The merge's phis need a range of their own, and no other merge's range starts within
        // the loop's first keyword.
        self.merge_names(
            deltas,
            &[],
            &vec![Unwritten::AtMark; n_branches],
            &termination_keys,
            TextRange::at(range.start(), TextSize::of("for")),
            MergeStyle::Exclusive,
            n_branches,
            label,
            None,
        );
    }

    /// Set up a loop: open it at the current point of the flow, which becomes the flow entering
    /// it, and give the names the loop mentions their entries at its head, with their phi keys.
    /// Every other name reads its head entry through the loop (see `Scope::seen`) and gets its
    /// phi key only if something uses it. A name that the loop deletes may be unset at its head
    /// (see `Loop::deleted`).
    ///
    /// Names in `loop_header_targets` will not get phi keys - this is used for loop
    /// variables that are unconditionally reassigned in `for` loop headers
    /// Start a loop whose condition test or item fetch on a path back to its head may raise as
    /// `retest` says.
    pub(crate) fn setup_loop(
        &mut self,
        range: TextRange,
        loop_header_targets: &SmallSet<Name>,
        names: &LoopNames,
        retest: Retest,
    ) {
        let finally_depth = self.scopes.finally_depth();
        let head = self.scopes.new_loop_head(range);
        let scope = self.scopes.current_mut();
        let finally_exits_depth = scope.finally_exits.len();
        scope.flow.facts.guarded_initializations.clear();
        let base = scope.flow.facts.clone();
        // Sequential facts do not establish invariants across loop backedges.
        scope.flow.facts.excluded_none_pairs = ExcludedNonePairs::default();
        let entering: Vec<(NameId, FlowInfo)> = names
            .mentioned
            .iter()
            .filter_map(|name| {
                let id = scope.flow.id(Hashed::new(name))?;
                Some((id, scope.flow_info_of(id)?.into_owned()))
            })
            .collect();
        // A local that the path entering the loop left unset may be set at the loop's head if the
        // loop's test or body binds it: the back edges may carry a value of it to the next
        // iteration, while the first iteration has it unset. A local that the loop does not bind
        // stays unset at the head, since no back edge carries a value of it (see
        // `LoopNames::bound`). Where a class body has set such a name on no path, a read in it
        // skips the class body (see `look_up_name_for_read`).
        let is_local = |name: &Name| {
            scope.stat.0.get(name).is_some_and(|info| {
                matches!(
                    info.style,
                    StaticStyle::Anywhere(_) | StaticStyle::SingleDef(_)
                )
            })
        };
        let may_set = |name: &Name| is_local(name) && names.bound.contains(name);
        // A name deleted, or only declared, before the loop has an entry that leaves it unset.
        let deleted_entering: SmallSet<NameId> = entering
            .iter()
            .filter(|(id, info)| {
                info.value
                    .as_ref()
                    .is_some_and(|value| value.style.leaves_unset())
                    && may_set(scope.flow.name(*id))
            })
            .map(|(id, _)| *id)
            .collect();
        // A name only declared before the loop, which the loop binds, is not bound yet where the
        // loop's head leaves it unset (see `Scope::is_only_declared`), whether it is a local or a
        // name that a `global` or `nonlocal` declaration captures. Only a declaration, or the head
        // of an enclosing loop that one entered, makes a name only declared.
        let any_declared = !scope.declarations.is_empty()
            || scope
                .loops
                .iter()
                .any(|open| !open.declared_entering.is_empty());
        let is_class = matches!(scope.kind, ScopeKind::Class(_));
        let declared_entering: SmallSet<NameId> = entering
            .iter()
            .filter(|(id, info)| {
                any_declared
                    && !is_class
                    && names.bound.contains(scope.flow.name(*id))
                    && scope.is_only_declared(*id, info)
            })
            .map(|(id, _)| *id)
            .collect();
        let unset: Vec<(Name, bool)> = names
            .mentioned
            .iter()
            .filter(|name| {
                scope
                    .flow
                    .id(Hashed::new(name))
                    .is_none_or(|id| scope.flow_info_of(id).is_none())
                    && is_local(name)
            })
            .map(|name| (name.clone(), may_set(name)))
            .collect();
        let unset_entering: Vec<(NameId, bool)> = unset
            .iter()
            .map(|(name, bound)| (scope.flow.intern(Hashed::new(name)), *bound))
            .collect();
        let deleted: Vec<Name> = entering
            .iter()
            .filter(|(id, info)| {
                names.deleted.contains(scope.flow.name(*id))
                    && info.initialized() != InitializationStatus::Uninitialized
            })
            .map(|(id, _)| scope.flow.name(*id).clone())
            .collect();
        let deleted = deleted
            .into_iter()
            .map(|name| {
                let key = self.idx_for_promise(Key::LoopDeletion(Box::new((name.clone(), range))));
                (name, (self.scopes.unset_nodes.push_start(vec![key]), key))
            })
            .collect();
        let scope = self.scopes.current_mut();
        let mark = scope.flow.mark();
        let first_raise_point = scope.flow.raise_point_count();
        scope.loops.push(Loop {
            mark,
            base,
            head,
            range,
            body_end: range.end(),
            header_targets: loop_header_targets.clone(),
            deleted,
            exits: Vec::new(),
            head_entries: Vec::new(),
            test_exit: Vec::new(),
            test_exit_narrows: NarrowOps::new(),
            test_exit_pairs: ExcludedNonePairs::default(),
            test_exit_checked: Vec::new(),
            test_start: None,
            finally_depth,
            finally_exits_depth,
            carried_phis: SmallSet::new(),
            carried_reads: SmallSet::new(),
            back_edge_writes: SmallSet::new(),
            unset: None,
            declared_entering,
            first_raise_point,
            retest,
            raise_regions_depth: scope.raise_regions.len(),
            head_values: SmallMap::new(),
            with_depth: scope.with_blocks.len(),
        });
        scope.set_loop_floor();
        let mut phis = SmallSet::new();
        for (id, info) in entering {
            let name = &self.scopes.current().flow.name(id).clone();
            let keeps_entry = loop_header_targets.contains(name)
                || is_stable_import(&info, name, &self.scopes.current().stat, range);
            // The name's value is now the loop-head phi, bound when the loop ends.
            let value = if !keeps_entry {
                let phi_idx = self.loop_head_phi(name, head);
                // An enclosing loop's back edge also reaches this phi when it reaches the value
                // entering this loop.
                if let Some(FlowValue {
                    idx: FlowIdx::Key(value),
                    ..
                }) = &info.value
                {
                    let loops = &mut self.scopes.current_mut().loops;
                    let (_, enclosing) = loops.split_last_mut().expect("the loop is open");
                    for enclosing in enclosing {
                        if enclosing.carried_phis.contains(value) {
                            enclosing.carried_phis.insert(phi_idx);
                        }
                    }
                }
                phis.insert(phi_idx);
                FlowIdx::Key(phi_idx)
            } else {
                FlowIdx::LoopHead(head)
            };
            let scope = self.scopes.current_mut();
            let new_loop = scope.loops.last_mut().expect("the loop is open");
            let mut entry = new_loop.head_entry(info, name, &scope.stat, value);
            // The back edges may carry a value of a name deleted or only declared before the loop,
            // so it may be set at the head.
            if deleted_entering.contains(&id)
                && let Some(value) = &mut entry.value
                && value.style.leaves_unset()
            {
                value.style = FlowStyle::PossiblyUninitialized;
            }
            new_loop.head_entries.push((id, entry.clone()));
            scope.flow.write(id, Some(entry));
        }
        if !unset_entering.is_empty() {
            let unset = self.insert_binding(
                Key::LoopUnset(range),
                Binding::Phi(JoinStyle::SimpleMerge, Box::new([]), None),
            );
            let scope = self.scopes.current_mut();
            let new_loop = scope.loops.last_mut().expect("the loop is open");
            new_loop.unset = Some(unset);
            for (id, bound) in unset_entering {
                let entry = FlowInfo::unset_at_head(FlowIdx::LoopHead(head), unset, bound);
                new_loop.head_entries.push((id, entry.clone()));
                scope.flow.write(id, Some(entry));
            }
        }
        let new_loop = self
            .scopes
            .current_mut()
            .loops
            .last_mut()
            .expect("the loop is open");
        new_loop.carried_phis = phis;
        new_loop.head_entries.sort_unstable_by_key(|(id, _)| *id);
    }

    /// Bind `key`, the termination of the paths through a loop's body that delete `name` and go
    /// on to the next iteration by `back_edges`, where `node` is the merge at the loop's head at
    /// which the name becomes unset on those paths (see `Loop::deleted`).
    fn bind_loop_deletion<'d>(
        &mut self,
        key: Idx<Key>,
        node: UnsetNodeId,
        name: &Name,
        back_edges: impl Iterator<Item = &'d Delta>,
    ) {
        let id = self.scopes.current().flow.id(Hashed::new(name));
        // The keys that decide whether the name is unset where each back edge reaches the head:
        // the back edge's termination key, or `None` if it has none, where it leaves the name
        // unset; and where it leaves the name unset only on paths through earlier merges, the
        // keys of the latest of those merges, which leaves out the conditions of the earlier ones.
        let mut keys = Some(SmallSet::new());
        for delta in back_edges {
            if delta.facts.has_terminated || delta.facts.is_definitely_unreachable {
                continue;
            }
            for (_, info) in delta.entries.iter().filter(|(entry, _)| Some(*entry) == id) {
                match info.as_ref().map(|info| info.initialized()) {
                    Some(InitializationStatus::Initialized) => {}
                    // A path that carries the name unset from the head through the body deletes
                    // nothing on its way.
                    Some(InitializationStatus::Deferred(nodes)) => {
                        if let Some(keys) = &mut keys {
                            for previous in nodes.into_iter().filter(|previous| *previous != node) {
                                keys.extend(
                                    self.scopes.unset_nodes.get(previous).keys.iter().copied(),
                                );
                            }
                        }
                    }
                    Some(
                        InitializationStatus::PossiblyUninitialized
                        | InitializationStatus::Uninitialized,
                    )
                    | None => match (&mut keys, delta.facts.last_stmt_expr) {
                        (Some(keys), Some(key)) => {
                            keys.insert(key);
                        }
                        // A path that does not end in a statement that may have type `Never`
                        // deletes the name whenever it runs.
                        _ => keys = None,
                    },
                }
            }
        }
        let binding = match keys {
            None => Binding::None,
            Some(keys) if keys.is_empty() => {
                Binding::Phi(JoinStyle::SimpleMerge, Box::new([]), None)
            }
            Some(keys) if keys.len() == 1 => Binding::Forward(*keys.first().unwrap()),
            Some(keys) => {
                // Each key is also its own termination key, so the join drops every path that
                // solves to `Never`.
                let label = self.new_label(keys.iter().map(|key| Some(*key)).collect());
                let branches = keys
                    .into_iter()
                    .enumerate()
                    .map(|(path, key)| BranchInfo {
                        value_key: key,
                        reach: Some(LabelPath {
                            label,
                            path: path as u32,
                        }),
                    })
                    .collect();
                Binding::Phi(JoinStyle::SimpleMerge, branches, None)
            }
        };
        self.insert_binding_idx(key, binding);
    }

    pub(crate) fn teardown_loop(
        &mut self,
        range: TextRange,
        orelse: ThinVec<Stmt>,
        parent: &NestingContext,
        is_while_true: bool,
        loop_definitely_runs: bool,
    ) {
        // The end of the body goes back to the loop's head.
        self.scopes.record_retest();
        let loop_raises = self.scopes.terminated_by_raise();
        let mut finished = self.scopes.finish_loop();
        finished.body_end = orelse
            .first()
            .map_or(range.end(), |stmt| stmt.range().start());
        let test_exit = mem::take(&mut finished.test_exit);
        let test_exit_narrows = mem::take(&mut finished.test_exit_narrows);
        let test_exit_pairs = mem::take(&mut finished.test_exit_pairs);
        let test_exit_checked = mem::take(&mut finished.test_exit_checked);
        let scope = self.scopes.current_mut();
        let body = Delta {
            entries: scope.flow.take_since(finished.mark),
            facts: mem::take(&mut scope.flow.facts),
        };
        let (mut breaks, continues): (Vec<Delta>, Vec<Delta>) = mem::take(&mut finished.exits)
            .into_iter()
            .partition_map(|(exit, delta)| match exit {
                LoopExit::Break => Either::Left(delta),
                LoopExit::Continue => Either::Right(delta),
            });
        // Only the paths that go back to the head carry a value there: a body that ended in a
        // `return`, a `raise` or a `break` does not.
        finished.head_values = self.head_values(
            &finished,
            continues
                .iter()
                .chain([&body])
                .filter(|delta| !delta.facts.has_terminated),
        );
        finished.back_edge_writes = continues
            .iter()
            .chain([&body])
            .flat_map(|delta| delta.entries.iter().map(|(id, _)| *id))
            .collect();
        for (name, (node, key)) in &finished.deleted {
            self.bind_loop_deletion(*key, *node, name, continues.iter().chain([&body]));
        }
        // A `break` leaves with the head's values of the names a back edge writes, which the
        // merge at the head binds only for the phis something has used; the others need theirs
        // too. So does a flow that left the loop for a `finally` body outside it.
        if !breaks.is_empty() {
            self.make_break_keys(&finished, &mut breaks);
        }
        let mut finally_exits = mem::take(&mut self.scopes.current_mut().finally_exits);
        for exit in finally_exits[..finished.finally_exits_depth]
            .iter_mut()
            .flat_map(|exits| exits.exits.iter_mut())
        {
            self.key_head_values(
                &mut exit.delta.entries,
                finished.head,
                &finished.head_values,
            );
        }
        self.scopes.current_mut().finally_exits = finally_exits;
        // So does an exception raised in the loop, for a `try` statement outside it.
        let mut deltas: Vec<_> = self
            .scopes
            .current_mut()
            .flow
            .raise_points_from_mut(finished.first_raise_point)
            .iter_mut()
            .map(|point| mem::take(&mut point.delta))
            .collect();
        for delta in &mut deltas {
            self.key_head_values(delta, finished.head, &finished.head_values);
        }
        for (point, delta) in self
            .scopes
            .current_mut()
            .flow
            .raise_points_from_mut(finished.first_raise_point)
            .iter_mut()
            .zip(deltas)
        {
            point.delta = delta;
        }
        // We associate a range to the non-`break` exits from the loop; it doesn't matter much what
        // it is as long as it's different from the loop's range.
        let other_range = TextRange::new(range.start(), range.start());
        // Create the loopback merge, which is the flow at the top of the loop.
        let merge_style = if loop_definitely_runs {
            MergeStyle::LoopDefinitelyRuns
        } else {
            MergeStyle::Loop
        };
        // A `while` loop that definitely runs has a statically true test, so it leaves only
        // through a `break`.
        let back_edges = if loop_definitely_runs && !is_while_true {
            self.back_edge_changes(&finished, continues.iter().chain([&body]))
        } else {
            Vec::new()
        };
        if breaks.is_empty() {
            self.scopes.current_mut().flow.release(finished.mark);
        }
        self.scopes.closing_loop_head = Some(finished.head);
        let paths = continues
            .into_iter()
            .chain([body])
            .map(|delta| MergePath::new(delta, Unwritten::AtHead))
            .collect();
        self.merge_flow(
            finished.base.clone(),
            paths,
            range,
            merge_style,
            Some(&finished),
        );
        self.merge_back_edges(finished.head, back_edges, range);
        // The raise points in the loop and the flows that left it for a `finally` body outside it
        // hold the value at the head of a name whose head phi turned out to be one value, as the
        // flow after the loop does.
        let head_phi_values = mem::take(&mut self.scopes.head_phi_values);
        let mut deltas: Vec<_> = self
            .scopes
            .current_mut()
            .flow
            .raise_points_from_mut(finished.first_raise_point)
            .iter_mut()
            .map(|point| mem::take(&mut point.delta))
            .collect();
        for delta in &mut deltas {
            self.resolve_head_phis(delta, &head_phi_values);
        }
        for (point, delta) in self
            .scopes
            .current_mut()
            .flow
            .raise_points_from_mut(finished.first_raise_point)
            .iter_mut()
            .zip(deltas)
        {
            point.delta = delta;
        }
        let mut finally_exits = mem::take(&mut self.scopes.current_mut().finally_exits);
        for exit in finally_exits[..finished.finally_exits_depth]
            .iter_mut()
            .flat_map(|exits| exits.exits.iter_mut())
        {
            self.resolve_head_phis(&mut exit.delta.entries, &head_phi_values);
        }
        self.scopes.current_mut().finally_exits = finally_exits;
        // When control falls off the end of a loop (either the `while` test is false or the loop
        // finishes), we're at the loopback flow followed by the test's false path.
        let scope = self.scopes.current_mut();
        for (id, exit) in test_exit {
            match exit {
                TestExit::Assigned(info) => scope.replay_write(id, info),
                TestExit::Narrowed(narrow, chain) => {
                    if let Some(info) = scope.flow_info_of(id) {
                        let info = FlowInfo {
                            narrow,
                            chain,
                            ..info.into_owned()
                        };
                        scope.flow.write(id, Some(info));
                    }
                }
            }
        }
        scope
            .flow
            .facts
            .excluded_none_pairs
            .insert_all(test_exit_pairs);
        for name in &test_exit_checked {
            self.scopes.assume_initialized(name);
        }
        self.bind_narrow_ops(&test_exit_narrows, NarrowUseLocation::Span(other_range));
        self.stmts(orelse, parent);
        // Exiting from a break skips past any `else`, so we merge them after, and the
        // test is not negated in flows coming from breaks.
        //
        // If this is a `while` loop with a statically true test like `while true`, then we
        // also know that breaks are the only way to exit, so we drop the current flow,
        // which is actually unreachable.
        //
        if is_while_true && breaks.is_empty() {
            self.scopes.mark_flow_termination(if loop_raises {
                TerminationKind::Raise
            } else {
                TerminationKind::Jump
            });
        }
        if !breaks.is_empty() {
            // The `break` merge's base is the flow entering the loop, at the loop's mark.
            let scope = self.scopes.current_mut();
            let mut fall_off = Delta {
                entries: scope.flow.take_since(finished.mark),
                facts: mem::take(&mut scope.flow.facts),
            };
            // A nested loop leaves at its head a name that its paths back to the head carry no
            // value of unset (see `is_nested_unset`). Where a `break` carries one, the path that
            // falls off the loop adds no value: the `break`s carry every value that the name has.
            for (id, entry) in &mut fall_off.entries {
                if let Some(info) = entry
                    && let Some(value) = &info.value
                    && matches!(value.style, FlowStyle::Uninitialized)
                    && breaks.iter().any(|delta| {
                        !delta.facts.has_terminated
                            && !delta.facts.is_definitely_unreachable
                            && delta
                                .entries
                                .iter()
                                .any(|(written, info)| written == id && info.is_some())
                    })
                    && let Some(entering) = self.scopes.current().flow_info_of(*id)
                    && entering.value.as_ref().map(|value| value.idx) == Some(value.idx)
                    && self.is_nested_unset(*id, &entering, &finished)
                {
                    *entry = None;
                }
            }
            self.scopes.current_mut().flow.release(finished.mark);
            let mut paths: Vec<MergePath> = breaks
                .into_iter()
                .map(|delta| MergePath::new(delta, Unwritten::AtHeadKeyed))
                .collect();
            let style = if is_while_true {
                MergeStyle::Exclusive
            } else {
                paths.push(MergePath::new(fall_off, Unwritten::AtMark));
                MergeStyle::Inclusive
            };
            let base = mem::take(&mut finished.base);
            self.merge_flow(base, paths, other_range, style, Some(&finished));
        }
        // No flow holds the loop's head any more, so nothing looks up its phis.
        self.scopes.loop_heads[finished.head.0 as usize].phis = None;
    }

    /// A name's entry in the flow at a merge's mark, which a path that did not write the name
    /// still holds. A scope that reads a name from an enclosing scope without seeding it (a
    /// comprehension, a lambda, a class body, or a function reading a global) has no entry for it
    /// on a path that did not narrow it, and such a path holds the enclosing value. It joins the
    /// paths that narrowed the name as that value, like them a narrow of it. A read falls through
    /// to the enclosing scope exactly when the name has no entry here and the scope does not own
    /// it: an eager read in a class body falls through even for a name the body binds later, as
    /// `look_up_name_for_read` does.
    fn merge_base_entry(&mut self, id: NameId) -> Option<FlowInfo> {
        if let Some(info) = self.scopes.current().flow_info_of(id) {
            return Some(info.into_owned());
        }
        let name = self.scopes.current().flow.name(id).clone();
        if self.scopes.in_class_body() || !self.scopes.current_static_contains(&name) {
            self.enclosing_read_idx(&name).map(FlowInfo::new_narrow)
        } else {
            None
        }
    }

    /// Make the head's key for every name a `break` leaves with the head's value, and put it in
    /// place of that value in the `break`s' deltas. A `break` that did not write a name leaves
    /// with the name's head entry, whose value is the head's only if a back edge writes the name.
    /// The keys are made before the merge at the head, which binds every key made by then, so
    /// they cover each name the merge of the `break`s finds, including a name read from an
    /// enclosing scope.
    fn make_break_keys(&mut self, closing: &Loop, breaks: &mut [Delta]) {
        let head = FlowIdx::LoopHead(closing.head);
        let mut in_breaks: SmallMap<NameId, usize> = SmallMap::new();
        for delta in breaks.iter_mut() {
            for (id, _) in &delta.entries {
                *in_breaks.entry(*id).or_insert(0) += 1;
            }
            self.key_head_values(&mut delta.entries, closing.head, &closing.head_values);
            // A nested loop's `break` that has not written a name since the head (see
            // `is_nested_unset`) has no entry for it: the loop's other paths carry every value
            // that the head has.
            for (id, entry) in &mut delta.entries {
                if let Some(info) = entry
                    && info.narrow.is_none()
                    && let Some(i) = closing.head_entry_index(*id)
                    && info.value.as_ref().map(|value| value.idx)
                        == closing.head_entries[i]
                            .1
                            .value
                            .as_ref()
                            .map(|value| value.idx)
                    && let Some(entering) = self.scopes.current().flow_info_of(*id)
                    && self.is_nested_unset(*id, &entering, closing)
                {
                    *entry = None;
                }
            }
        }
        let n_breaks = breaks.len();
        let mut ids: Vec<NameId> = closing
            .back_edge_writes
            .iter()
            .copied()
            .filter(|id| in_breaks.get(id).is_none_or(|n| *n < n_breaks))
            .collect();
        ids.sort_unstable();
        for id in ids {
            let Some(info) = self.merge_base_entry(id) else {
                continue;
            };
            let scope = self.scopes.current();
            let name = scope.flow.name(id).clone();
            let entry = closing.head_entry(info, &name, &scope.stat, head);
            if entry.value.as_ref().is_some_and(|value| value.idx == head)
                || entry
                    .narrow
                    .as_ref()
                    .is_some_and(|narrow| narrow.idx == head)
            {
                self.flow_idx_key(&name, head);
            }
        }
    }

    pub(crate) fn add_loop_exitpoint(&mut self, exit: LoopExit) {
        self.scopes.add_loop_exit(exit);
    }

    /// Start a new fork in control flow (e.g. an if/else, match statement, etc)
    ///
    /// The end state of this is involves an empty flow not initialized for
    /// analyzing a branch, callers must call `start_branch` before proceeding
    /// with analysis.
    pub(crate) fn start_fork(&mut self, range: TextRange) {
        let flow = &mut self.scopes.current_mut().flow;
        let base = mem::take(&mut flow.facts);
        let mark = flow.mark();
        self.scopes.current_mut().forks.push(Fork {
            mark,
            base,
            branches: Default::default(),
            clauses: false,
            clause: None,
            branch_started: false,
            range,
        })
    }

    /// Start the fork of an `if` statement's clauses (see `Fork::clauses`). The current flow
    /// stays the path on which every test so far was false.
    pub(crate) fn start_clauses_fork(&mut self, range: TextRange) {
        let flow = &mut self.scopes.current_mut().flow;
        let base = flow.facts.clone();
        let mark = flow.mark();
        self.scopes.current_mut().forks.push(Fork {
            mark,
            base,
            branches: Default::default(),
            clauses: true,
            clause: None,
            branch_started: false,
            range,
        })
    }

    /// Set the current flow to the current Fork's base so we can analyze a branch.
    /// Panics if no flow is active.
    pub(crate) fn start_branch(&mut self) {
        let scope = self.scopes.current_mut();
        let fork = scope.forks.last_mut().unwrap();
        fork.branch_started = true;
        if fork.clauses {
            // The clause starts here, on the path past the clauses before it.
            fork.clause = Some((scope.flow.mark(), scope.flow.facts.clone()));
            scope.flow.facts.last_stmt_expr = None;
            return;
        }
        debug_assert!(
            scope.flow.written_since(fork.mark).next().is_none(),
            "nothing writes the flow between a fork's branches"
        );
        scope.flow.facts = fork.base.clone();
        // Clear last_stmt_expr so this branch tracks only its own terminal statement
        scope.flow.facts.last_stmt_expr = None;
    }

    /// Abandon a branch we began without including it in the merge. Used for a few cases
    /// where we need to analyze a test, but we then determine statically that the branch
    /// is unreachable in a way that should not be analyzed (e.g. python version and platform
    /// gates).
    pub(crate) fn abandon_branch(&mut self) {
        let scope = self.scopes.current_mut();
        let fork = scope.forks.last_mut().unwrap();
        if let Some((mark, facts)) = fork.clause.take() {
            scope.flow.roll_back(mark);
            scope.flow.release(mark);
            scope.flow.facts = facts;
        } else {
            scope.flow.roll_back(fork.mark);
            scope.flow.facts = PathFacts::default();
        }
        fork.branch_started = false;
    }

    /// Finish a branch in the current fork: save what it changed, and return the flow to `base`.
    /// Panics if called when no fork is active.
    ///
    /// The end state of this is involves an empty flow not initialized for
    /// analyzing a branch, callers must call `start_branch` before proceeding
    /// with analysis.
    ///
    /// Panics if `start_branch` was not used to initialize the flow since
    /// `start_fork` / `finish_branch`.
    pub(crate) fn finish_branch(&mut self) {
        let scope = self.scopes.current_mut();
        let fork = scope.forks.last_mut().unwrap();
        assert!(
            fork.branch_started,
            "No branch started - did you forget to call `start_branch`?"
        );
        if let Some((mark, facts)) = fork.clause.take() {
            // The clause's path holds everything since the fork's mark; the path past the
            // clause continues from where it started.
            fork.branches.push(Delta {
                entries: scope.flow.snapshot_since(fork.mark),
                facts: mem::replace(&mut scope.flow.facts, facts),
            });
            scope.flow.roll_back(mark);
            scope.flow.release(mark);
        } else {
            fork.branches.push(Delta {
                entries: scope.flow.take_since(fork.mark),
                facts: mem::take(&mut scope.flow.facts),
            });
        }
        fork.branch_started = false;
    }

    fn finish_fork_impl(
        &mut self,
        negated_prev_ops_if_nonexhaustive: Option<&NarrowOps>,
        base_termination_key: Option<Idx<Key>>,
    ) {
        let fork = self.scopes.current_mut().forks.pop().unwrap();
        assert!(
            !fork.branch_started,
            "A branch is started - did you forget to call `finish_branch`?"
        );
        debug_assert!(
            fork.clauses
                || self
                    .scopes
                    .current()
                    .flow
                    .written_since(fork.mark)
                    .next()
                    .is_none(),
            "nothing writes the flow between a fork's branches"
        );
        let mut branches = fork.branches;
        if let Some(negated_prev_ops) = negated_prev_ops_if_nonexhaustive {
            // The fall-through is the path past the clauses, or the base.
            if !fork.clauses {
                self.scopes.current_mut().flow.facts = fork.base.clone();
            }
            self.bind_narrow_ops(
                negated_prev_ops,
                // Generate a range that is distinct from other use_ranges of the same narrow.
                NarrowUseLocation::End(fork.range),
            );
            let flow = &mut self.scopes.current_mut().flow;
            if let Some(key) = base_termination_key {
                flow.facts.last_stmt_expr = Some(key);
            }
            branches.push(Delta {
                entries: flow.take_since(fork.mark),
                facts: mem::take(&mut flow.facts),
            });
            flow.release(fork.mark);
            let branches = branches
                .into_iter()
                .map(|delta| MergePath::new(delta, Unwritten::AtMark))
                .collect();
            self.merge_flow(fork.base, branches, fork.range, MergeStyle::Inclusive, None);
        } else {
            let flow = &mut self.scopes.current_mut().flow;
            if fork.clauses {
                // No path continues past the last clause.
                flow.roll_back(fork.mark);
                flow.facts = fork.base.clone();
            }
            flow.release(fork.mark);
            let branches = branches
                .into_iter()
                .map(|delta| MergePath::new(delta, Unwritten::AtMark))
                .collect();
            self.merge_flow(fork.base, branches, fork.range, MergeStyle::Exclusive, None);
        }
    }

    /// Record the value at `mark`, the start of the innermost `try` statement, of each name in
    /// `entries` whose entry is a phi of the join keyed by `range`, which an `except` clause or the
    /// `finally` body starts from: a read there is a use of that value (see
    /// `BindingsBuilder::follow_to_partial_type`).
    fn record_raise_join_starts(
        &mut self,
        entries: &[(NameId, Option<FlowInfo>)],
        mark: Mark,
        range: TextRange,
    ) {
        for (id, info) in entries {
            let scope = self.scopes.current();
            if let Some(info) = info
                && let FlowIdx::Key(join) = info.idx()
                && matches!(self.idx_to_key(join), Key::Phi(phi) if phi.1 == range)
                && let Some((start, stamp)) = scope.flow.get_at(mark, *id)
            {
                let start = scope.seen_at(mark, *id, start, stamp).idx();
                let name = scope.flow.name(*id).clone();
                let start = self.flow_idx_key(&name, start);
                self.record_raise_join_start(join, start);
            }
        }
    }

    /// The state the `except` clauses of the innermost `try` statement with raise points start
    /// from: the join of the states where its body may raise, keyed by `range`, as a delta from
    /// the start of the statement's fork, where the current flow is.
    pub(crate) fn join_raise_points_for_handlers(&mut self, range: TextRange) -> HandlerStart {
        let Some(values) = self.scopes.raise_values(RaisesOf::Handlers) else {
            return HandlerStart(None);
        };
        let base = values.facts.clone();
        let mut paths = values.into_paths(&[]);
        // A path takes the key of the value that a name had at the start of the statement, for that
        // value under another key.
        let scope = self.scopes.current();
        self.reuse_equal_values(&mut paths, |id| {
            scope.flow_info_of(id).and_then(|info| info.value.clone())
        });
        let paths = vec![paths.into_merge_path()];
        self.merge_flow(base, paths, range, MergeStyle::Exclusive, None);
        let scope = self.scopes.current_mut();
        let mark = scope
            .forks
            .last()
            .expect("the fork of the `try` statement is open")
            .mark;
        let entries = scope.flow.take_since(mark);
        let facts = mem::take(&mut scope.flow.facts);
        self.record_raise_join_starts(&entries, mark, range);
        HandlerStart(Some(Delta { entries, facts }))
    }

    /// Finish an exhaustive fork (one that does not include the base flow),
    /// popping it and setting flow to the merge result.
    ///
    /// Panics if called when no fork is active, or if a branch is started (which
    /// means the caller forgot to call `finish_branch` and is always a bug).
    pub(crate) fn finish_exhaustive_fork(&mut self) {
        self.finish_fork_impl(None, None)
    }

    /// Finish the exhaustive fork of a `try` statement with a `finally` body, then merge the
    /// flows that left the statement early and the states where it may raise, `raises`, into the
    /// result, because the `finally` body runs on them too. Return `None` if no flow left early
    /// and nothing may raise.
    pub(crate) fn finish_try_fork_with_finally(
        &mut self,
        FinallyRaises(raises): FinallyRaises,
    ) -> Option<FinallyStart> {
        let FinallyExits { mark, exits, .. } = self
            .scopes
            .current_mut()
            .finally_exits
            .pop()
            .expect("`finish_try_fork_with_finally` must match `enter_try_with_finally`");
        if exits.is_empty() && raises.is_none() {
            self.finish_exhaustive_fork();
            self.scopes.current_mut().flow.release(mark);
            return None;
        }
        let fork = self
            .scopes
            .current()
            .forks
            .last()
            .expect("the fork of the `try` statement is still open");
        let base = fork.base.clone();
        // The merge of the fork itself keys its phis by the whole range.
        let range = TextRange::empty(fork.range.start());
        self.finish_exhaustive_fork();
        // The merge's base is the flow at the start of the statement, and its paths are the
        // exits, the states where the statement may raise, and the flow that reached the end of
        // the statement. Nothing writes the flow between the statement's mark and its fork's, so
        // the paths from the fork's mark start from the statement's too.
        let flow = &mut self.scopes.current_mut().flow;
        let normal = Delta {
            entries: flow.take_since(mark),
            facts: mem::take(&mut flow.facts),
        };
        // The body raises again from its end in the states where the statement raised, and in
        // those of its `raise` statements.
        let mut raise_points = None;
        let raised: Vec<Delta> = exits
            .iter()
            .filter(|exit| matches!(exit.jump, Jump::Raise))
            .map(|exit| exit.delta.clone())
            .collect();
        // The exits continue from the end of the `finally` body.
        let mut paths: Vec<MergePath> = exits
            .iter()
            .map(|exit| MergePath::new(exit.delta.clone(), Unwritten::AtMark))
            .collect();
        if let Some(raises) = raises {
            // The body raises again in the states where an exception entered it, as an `except`
            // clause sees them: a name that only assumed points leave unset stays unset there,
            // though the other paths into the body set it.
            raise_points = Some(raises.clone().into_paths(&[]));
            let others: Vec<&Delta> = paths
                .iter()
                .map(|path| &path.delta)
                .chain([&normal])
                .collect();
            let raises = raises.into_paths(&others).into_merge_path();
            paths.push(raises);
        }
        paths.push(MergePath::new(normal.clone(), Unwritten::AtMark));
        self.merge_flow(base, paths, range, MergeStyle::Inclusive, None);
        let entries = self.scopes.current().flow.snapshot_since(mark);
        self.record_raise_join_starts(&entries, mark, range);
        let flow = &mut self.scopes.current_mut().flow;
        Some(FinallyStart {
            mark,
            start: flow.mark(),
            start_facts: flow.facts.clone(),
            normal,
            exits,
            raised,
            raise_points,
        })
    }

    /// Run `record` on the path `delta` from the start of a `try` statement, where the current
    /// flow is, as it leaves the statement's `finally` body, which `changed` some values: the
    /// path takes them as the code after the statement does (see `take_finally_changes`). The
    /// path is the `path`-th that leaves the body early.
    fn after_finally(
        &mut self,
        delta: Delta,
        changed: &[(NameId, FlowInfo)],
        writes: &FinallyWrites,
        range: TextRange,
        path: u32,
        record: impl FnOnce(&mut Scopes),
    ) {
        let checkpoint = self.scopes.checkpoint();
        let scope = self.scopes.current_mut();
        for (id, info) in delta.entries {
            scope.flow.write(id, info);
        }
        scope.flow.facts = delta.facts;
        let cleared = self.take_finally_changes(changed, writes, range, path);
        for (name, idx) in cleared {
            self.write_facet_in_current_flow(Hashed::new(&name), idx);
        }
        record(&mut self.scopes);
        self.scopes.restore(checkpoint);
    }

    /// Give the current flow, a path that leaves the `finally` body of the `try` statement at
    /// `range`, the values that the body `changed`: the entries at the body's end of the names it
    /// assigns. A name whose attributes or items it assigns keeps the path's own value, whose
    /// narrows of those attributes or items it forgets, and the returned bindings, one per name,
    /// write them, once the path's facts are in place. The path is the `path`-th through the body,
    /// counting the one that reached the end of the statement first.
    fn take_finally_changes(
        &mut self,
        changed: &[(NameId, FlowInfo)],
        writes: &FinallyWrites,
        range: TextRange,
        path: u32,
    ) -> Vec<(Name, Idx<Key>)> {
        let mut cleared = Vec::new();
        for (id, end_info) in changed {
            let name = self.scopes.current().flow.name(*id).clone();
            if writes.names.contains(&name) {
                self.scopes
                    .current_mut()
                    .flow
                    .write(*id, Some(end_info.clone()));
            } else if let Some(own_idx) = self
                .scopes
                .current()
                .flow_info_of(*id)
                .map(|info| info.idx())
            {
                let attributes = writes.facets.get(&name).expect(
                    "a changed name that the `finally` body does not assign has facet writes",
                );
                let own_idx = self.flow_idx_key(&name, own_idx);
                let idx = self.insert_binding(
                    Key::FinallyFacets(Box::new((name.clone(), range, path))),
                    Binding::ClearFacets(Box::new((
                        own_idx,
                        attributes
                            .as_ref()
                            .map(|attributes| attributes.iter().cloned().collect()),
                    ))),
                );
                cleared.push((name, idx));
            }
        }
        cleared
    }

    /// Finish a `finally` body that also ran on flows that left its `try` statement early.
    /// Those flows continue to the next enclosing `finally` body, if any, and not to the code
    /// after the statement, whose range is `range`. That code continues from the flow that
    /// reached the end of the statement, with the values that the `finally` body changed for
    /// the names it assigns. For a name whose attributes or items it assigns, that code keeps
    /// the name's narrow but forgets the narrows of those attributes or items.
    pub(crate) fn finish_finally(
        &mut self,
        FinallyStart {
            mark,
            start,
            start_facts,
            normal,
            exits,
            raised,
            raise_points,
        }: FinallyStart,
        writes: &FinallyWrites,
        range: TextRange,
    ) {
        let end = mem::take(&mut self.scopes.current_mut().flow.facts);
        // The names the `finally` body assigns whose value or narrow it changed, with their
        // entries at its end. Only a name written since `start` can have changed.
        let mut changed: Vec<(NameId, FlowInfo)> = {
            let scope = self.scopes.current();
            scope
                .flow
                .entries_at(start)
                .into_iter()
                .filter_map(|(id, start_info)| {
                    let name = scope.flow.name(id);
                    if !writes.names.contains(name) && !writes.facets.contains_key(name) {
                        return None;
                    }
                    let (end_info, _) = scope.flow.get(id)?;
                    let start_info =
                        start_info.map(|(info, stamp)| scope.seen_at(start, id, info, stamp));
                    let start_value = start_info.as_ref().and_then(|info| info.value.as_ref());
                    let start_narrow = start_info.as_ref().and_then(|info| info.narrow.as_ref());
                    let end_value = end_info.value.as_ref();
                    (start_value.map(|v| (v.idx, &v.style)) != end_value.map(|v| (v.idx, &v.style))
                        || start_narrow.map(|n| n.idx) != end_info.narrow.as_ref().map(|n| n.idx))
                    .then(|| (id, end_info.clone()))
                })
                .collect()
        };
        changed.sort_unstable_by_key(|(id, _)| *id);
        // Return to the flow at the start of the statement.
        let flow = &mut self.scopes.current_mut().flow;
        flow.roll_back(start);
        flow.release(start);
        flow.roll_back(mark);
        if !end.has_terminated && !end.is_definitely_unreachable {
            let mut path = 0;
            for FinallyExit { jump, delta } in exits {
                path += 1;
                self.after_finally(delta, &changed, writes, range, path, |scopes| {
                    scopes.unwind(jump)
                });
            }
            // An exception that ran the body raises again from its end, in the state it leaves,
            // for an enclosing `try` statement to see.
            for delta in raised {
                path += 1;
                self.after_finally(delta, &changed, writes, range, path, |scopes| {
                    scopes.raise_point(Op::Reraise)
                });
            }
            // The states where the statement may raise share their facts, so each raises again
            // from where the one before left the flow, writing only the names it gives another
            // value, and those whose attributes or items the body assigns, which take the state's
            // own value (see `take_finally_changes`).
            if let Some(states) = raise_points {
                let checkpoint = self.scopes.checkpoint();
                let flow = &mut self.scopes.current_mut().flow;
                flow.facts = states.facts;
                let mut by_count: Vec<&(NameId, Vec<Option<FlowInfo>>)> =
                    states.names.iter().collect();
                by_count.sort_by_key(|(_, infos)| Reverse(infos.len()));
                let refaceted: Vec<(NameId, Vec<Option<FlowInfo>>)> = writes
                    .facets
                    .keys()
                    .filter_map(|name| {
                        let id = flow.id(Hashed::new(name))?;
                        let infos = match states.names.iter().find(|(written, _)| *written == id) {
                            Some((_, infos)) => infos.clone(),
                            None => vec![flow.get(id).map(|(info, _)| info.clone())],
                        };
                        Some((id, infos))
                    })
                    .collect();
                let width = by_count.first().map_or(1, |(_, infos)| infos.len());
                for k in 0..width {
                    path += 1;
                    let flow = &mut self.scopes.current_mut().flow;
                    for (id, infos) in by_count.iter().take_while(|(_, infos)| infos.len() > k) {
                        flow.write(*id, infos[k].clone());
                    }
                    for (id, infos) in &refaceted {
                        flow.write(*id, infos[k.min(infos.len() - 1)].clone());
                    }
                    let cleared = self.take_finally_changes(&changed, writes, range, path);
                    for (name, idx) in cleared {
                        self.write_facet_in_current_flow(Hashed::new(&name), idx);
                    }
                    self.scopes.raise_point(Op::Reraise);
                }
                self.scopes.restore(checkpoint);
            }
        }
        let flow = &mut self.scopes.current_mut().flow;
        for (id, info) in normal.entries {
            flow.write(id, info);
        }
        let cleared = self.take_finally_changes(&changed, writes, range, 0);
        let mut instance_attribute_initialization = normal.facts.instance_attribute_initialization;
        for (name, status) in end.instance_attribute_initialization {
            if start_facts.instance_attribute_initialization.get(&name) != Some(&status) {
                instance_attribute_initialization.insert(name, status);
            }
        }
        let flow = &mut self.scopes.current_mut().flow;
        flow.facts = PathFacts {
            instance_attribute_initialization,
            has_terminated: end.has_terminated || normal.facts.has_terminated,
            terminated_by_raise: if end.has_terminated {
                end.terminated_by_raise
            } else {
                normal.facts.terminated_by_raise
            },
            is_definitely_unreachable: end.is_definitely_unreachable
                || normal.facts.is_definitely_unreachable,
            ..end
        };
        flow.release(mark);
        for (name, idx) in cleared {
            self.write_facet_in_current_flow(Hashed::new(&name), idx);
        }
    }

    /// Finish a non-exhaustive fork in which the base flow is part of the merge. It negates
    /// the branch-choosing narrows by applying `negated_prev_ops` to base before merging, which
    /// is important so that we can preserve any cases where a termanating branch has permanently
    /// narrowed the type (e.g. an early return when an optional variable is None).
    ///
    /// Panics if called when no fork is active, or if a branch is started (which
    /// means the caller forgot to call `finish_branch` and is always a bug).
    pub(crate) fn finish_non_exhaustive_fork(
        &mut self,
        negated_prev_ops: &NarrowOps,
        base_termination_key: Option<Idx<Key>>,
    ) {
        self.finish_fork_impl(Some(negated_prev_ops), base_termination_key)
    }

    /// Finish a `MatchOr`, which behaves like an exhaustive fork except that we know
    /// only some of the base flow cases will get here, which means we should preserve
    /// all narrows.
    pub(crate) fn finish_match_or_fork(&mut self) {
        // TODO(stroxler): At the moment these are the same, but once we start eliminating
        // narrows aggressively we will need to handle this case differently
        self.finish_exhaustive_fork();
    }

    /// Bind `test` on the current path, with the raise points of evaluating it and testing its
    /// truth, and return the paths on which it is true and false, for the construct to continue
    /// on. A single test's own reads and writes, which both of its paths share, stay on the
    /// current path. A boolean operation's operands are bound as tests from the paths on which
    /// evaluation reaches them, and the current path is back where it started.
    pub(crate) fn bind_test(&mut self, test: &mut Expr, usage: &mut Usage) -> BoundTest {
        match test {
            // A negation's paths are its operand's, swapped.
            Expr::UnaryOp(ExprUnaryOp {
                op: UnaryOp::Not,
                operand,
                ..
            }) => {
                let BoundTest {
                    true_path,
                    false_path,
                } = self.bind_test(operand, usage);
                BoundTest {
                    true_path: false_path,
                    false_path: true_path,
                }
            }
            Expr::BoolOp(_) => {
                let start = self.start_test();
                let (mut false_path, _) = self.bind_test_from(test, usage, &start, true);
                let mut true_path = self.scopes.current_mut().take_path(&start);
                let checked = self.finish_test(start);
                let scope = self.scopes.current();
                for name in &checked {
                    scope.assume_initialized_on_path(&mut true_path, name);
                    scope.assume_initialized_on_path(&mut false_path, name);
                }
                BoundTest {
                    true_path: TestPath(PathChange::Delta(true_path)),
                    false_path: TestPath(PathChange::Delta(false_path)),
                }
            }
            _ => {
                self.ensure_expr(test, usage);
                if self.scopes.in_raise_region() && raise_flags(test).truth_test {
                    self.scopes.raise_point(Op::TruthTest);
                }
                let ops = NarrowOps::from_expr(self, Some(test));
                BoundTest {
                    false_path: TestPath(PathChange::Narrows(ops.negate())),
                    true_path: TestPath(PathChange::Narrows(ops)),
                }
            }
        }
    }

    /// Continue the current path with `path`, which starts where its test started. A single
    /// test's narrows are bound at `location`.
    pub(crate) fn write_test_path(
        &mut self,
        TestPath(path): TestPath,
        location: NarrowUseLocation,
    ) {
        match path {
            PathChange::Narrows(ops) => self.bind_narrow_ops(&ops, location),
            PathChange::Delta(delta) => {
                let scope = self.scopes.current_mut();
                let last_stmt_expr = scope.flow.facts.last_stmt_expr;
                scope.write_path(delta);
                scope.flow.facts.last_stmt_expr = last_stmt_expr;
            }
        }
    }

    /// Continue the current path with the flow after a test whatever it found: the merge, at
    /// `range`, of the paths `bound` through it. The paths through a single test only narrow it,
    /// and its own reads and writes are on the current path already.
    pub(crate) fn write_test_paths_merged(&mut self, bound: &BoundTest, range: TextRange) {
        match (&bound.true_path.0, &bound.false_path.0) {
            (PathChange::Narrows(_), PathChange::Narrows(_)) => {}
            (PathChange::Delta(true_path), PathChange::Delta(false_path)) => {
                self.start_fork(range);
                for path in [true_path, false_path] {
                    self.start_branch();
                    self.scopes.current_mut().write_path(path.clone());
                    self.finish_branch();
                }
                self.finish_exhaustive_fork();
            }
            _ => unreachable!("the paths through a test both narrow it or both are deltas"),
        }
    }

    /// Start binding a test with several paths through it, such as a boolean operation, at the
    /// current point of the flow.
    pub(crate) fn start_test(&mut self) -> TestStart {
        self.checked_reads.push(Vec::new());
        let flow = &mut self.scopes.current_mut().flow;
        let last_stmt_expr = flow.facts.last_stmt_expr.take();
        TestStart {
            mark: flow.mark(),
            facts: flow.facts.clone(),
            last_stmt_expr,
        }
    }

    /// Finish binding the boolean operation that started at `start`. Returns the names in the
    /// current scope that reads in the operation checked for initialization. A read assumes the
    /// name initialized afterwards on its own path, so that the name is reported once, and the
    /// caller does so on every path through the operation, which only some paths read on.
    fn finish_test(&mut self, start: TestStart) -> Vec<Name> {
        let flow = &mut self.scopes.current_mut().flow;
        flow.facts.last_stmt_expr = start.last_stmt_expr;
        flow.release(start.mark);
        self.pop_checked_reads()
    }

    /// Finish binding a `match` case's test, which started at `start`: its pattern, which matched
    /// on the live flow, and its guard, if it has one, whose paths start there. As for
    /// `pattern and guard`, the case runs on the path on which the guard is true, and control goes
    /// on to the next case from a merge of the path on which the guard is false and the one on
    /// which the pattern did not match, if it can fail, which starts at `start` and holds
    /// `failed`. A pattern that does not match may have bound some of its captures, but nothing
    /// may rely on them. Returns both paths, and the live flow is back at `start`.
    pub(crate) fn finish_match_case_test(
        &mut self,
        start: TestStart,
        failed: Option<&NarrowOps>,
        guard: Option<(BoundTest, TextRange)>,
        range: TextRange,
    ) -> BoundTest {
        let guard_false_path = guard.map(|(bound, guard_range)| {
            let flow = &mut self.scopes.current_mut().flow;
            let facts = flow.facts.clone();
            let mark = flow.mark();
            self.write_test_path(bound.false_path, NarrowUseLocation::Start(guard_range));
            let flow = &mut self.scopes.current_mut().flow;
            let false_path = Delta {
                entries: flow.snapshot_since(start.mark),
                facts: mem::replace(&mut flow.facts, facts),
            };
            flow.roll_back(mark);
            flow.release(mark);
            self.write_test_path(bound.true_path, NarrowUseLocation::Span(guard_range));
            false_path
        });
        let mut true_path = self.scopes.current_mut().take_path(&start);
        let pattern_failed_path = failed.map(|failed| {
            self.bind_narrow_ops(failed, NarrowUseLocation::Start(range));
            self.scopes.current_mut().take_path(&start)
        });
        let mut false_path = match (pattern_failed_path, guard_false_path) {
            (Some(pattern_failed_path), Some(guard_false_path)) => {
                self.merge_test_paths(&start, vec![pattern_failed_path, guard_false_path], range);
                self.scopes.current_mut().take_path(&start)
            }
            (Some(path), None) | (None, Some(path)) => path,
            // Python only accepts a pattern that always matches, with no guard, in the last case.
            (None, None) => self.scopes.current_mut().take_path(&start),
        };
        let checked = self.finish_test(start);
        let scope = self.scopes.current();
        for name in &checked {
            scope.assume_initialized_on_path(&mut true_path, name);
            scope.assume_initialized_on_path(&mut false_path, name);
        }
        BoundTest {
            true_path: TestPath(PathChange::Delta(true_path)),
            false_path: TestPath(PathChange::Delta(false_path)),
        }
    }

    /// Stop collecting the reads that check initialization, which a `checked_reads.push` started.
    /// Returns the names in the current scope that they checked, and hands every read on to the
    /// enclosing collection, if there is one.
    pub(crate) fn pop_checked_reads(&mut self) -> Vec<Name> {
        let checked = self
            .checked_reads
            .pop()
            .expect("checked reads are collected from a push");
        if let Some(enclosing) = self.checked_reads.last_mut() {
            enclosing.extend(checked.iter().cloned());
        }
        let scope_range = self.scopes.current_scope_range();
        checked
            .into_iter()
            .filter(|(range, _)| *range == scope_range)
            .map(|(_, name)| name)
            .collect()
    }

    /// Bind `test`, an operand of a boolean operation, from the live flow, a path that has
    /// continued from `start`, whose mark is the innermost open mark. Afterwards the live flow is
    /// the path on which `test` is true, and `start`'s mark is the innermost open mark again.
    /// Returns what the path on which `test` is false changed since `start`, and the narrows of
    /// `test` if it is a single test. `tested` says whether the operation tests the truth of
    /// `test`'s value, which the last operand of a boolean operation whose value is used leaves to
    /// the code that uses it.
    fn bind_test_from(
        &mut self,
        test: &mut Expr,
        usage: &mut Usage,
        start: &TestStart,
        tested: bool,
    ) -> (Delta, Option<NarrowOps>) {
        if !matches!(
            test,
            Expr::BoolOp(_)
                | Expr::UnaryOp(ExprUnaryOp {
                    op: UnaryOp::Not,
                    ..
                })
        ) {
            return self.bind_atomic_test(test, usage, start, tested);
        }
        // A boolean operation or a negation merges or swaps its paths at its own start: what its
        // operands narrow is the flow there, which a merge of their paths takes as its base.
        let flow = &mut self.scopes.current_mut().flow;
        let before = flow.snapshot_since(start.mark);
        let own = TestStart {
            mark: flow.mark(),
            facts: flow.facts.clone(),
            last_stmt_expr: None,
        };
        let (mut false_path, ops) = match test {
            Expr::BoolOp(ExprBoolOp {
                op, values, range, ..
            }) => {
                let (op, range) = (*op, *range);
                let (decided, excluded) =
                    self.bind_bool_op_operands(op, values, usage, &own, tested);
                let false_path = match op {
                    // The live flow is the path on which every operand was true.
                    BoolOp::And => {
                        let scope = self.scopes.current_mut();
                        let true_path = scope.take_path(&own);
                        self.merge_test_paths(&own, decided, range);
                        let scope = self.scopes.current_mut();
                        let mut false_path = scope.take_path(&own);
                        scope.write_path(true_path);
                        // A relation recorded before `relations_start` could be materialized as
                        // a narrow in a cleanup or eager nested scope. Blocking the enclosing
                        // statement also covers loop back edges.
                        if let Some(pair) = excluded
                            && range.start() >= scope.relations_start
                        {
                            false_path.facts.excluded_none_pairs.insert(pair);
                        }
                        false_path
                    }
                    // The live flow is the path on which every operand was false.
                    BoolOp::Or => {
                        let false_path = self.scopes.current_mut().take_path(&own);
                        self.merge_test_paths(&own, decided, range);
                        false_path
                    }
                };
                (false_path, None)
            }
            // A negation tests the truth of its operand.
            Expr::UnaryOp(ExprUnaryOp { operand, .. }) => {
                let (negated, ops) = self.bind_test_from(operand, usage, &own, true);
                let scope = self.scopes.current_mut();
                let true_path = scope.take_path(&own);
                scope.write_path(negated);
                (true_path, ops.map(|ops| ops.negate()))
            }
            _ => unreachable!("only a boolean operation or a negation gets here"),
        };
        self.scopes.current_mut().flow.release(own.mark);
        // Relative to `start`, the false path also holds what the path changed before `test`.
        let changed: SmallSet<NameId> = false_path.entries.iter().map(|(id, _)| *id).collect();
        false_path.entries.splice(
            0..0,
            before.into_iter().filter(|(id, _)| !changed.contains(id)),
        );
        (false_path, ops)
    }

    /// Bind a test that is neither a boolean operation nor a negation from the live flow, as for
    /// `bind_test_from`: its own reads and writes, which both of its paths share, the raise point
    /// of testing its truth if `tested`, then its narrows on each path.
    fn bind_atomic_test(
        &mut self,
        test: &mut Expr,
        usage: &mut Usage,
        start: &TestStart,
        tested: bool,
    ) -> (Delta, Option<NarrowOps>) {
        self.ensure_expr(test, usage);
        if tested && self.scopes.in_raise_region() && raise_flags(test).truth_test {
            self.scopes.raise_point(Op::TruthTest);
        }
        // A missing expression from parse-error recovery shares its empty range with others,
        // which would give their narrows the same key, and reads no names anyway.
        let ops = if matches!(test, Expr::Name(name) if Ast::is_synthesized_empty_name(name)) {
            NarrowOps::new()
        } else {
            NarrowOps::from_expr(self, Some(test))
        };
        let range = test.range();
        let flow = &mut self.scopes.current_mut().flow;
        let facts = flow.facts.clone();
        let mark = flow.mark();
        self.bind_narrow_ops(&ops.negate(), NarrowUseLocation::Start(range));
        let flow = &mut self.scopes.current_mut().flow;
        let false_path = Delta {
            entries: flow.snapshot_since(start.mark),
            facts: mem::replace(&mut flow.facts, facts),
        };
        flow.roll_back(mark);
        flow.release(mark);
        self.bind_narrow_ops(&ops, NarrowUseLocation::Span(range));
        (false_path, Some(ops))
    }

    /// Bind the operands of a boolean operation as tests, each from the path on which the ones
    /// before it let evaluation continue. Returns the paths on which an operand decided the
    /// operation, which are the false paths of an `and` and the true paths of an `or`, and,
    /// for an `and` of two `is None` tests of distinct names, the relation its false path
    /// establishes. The live flow is the path on which the last operand let evaluation continue.
    /// The operation tests the truth of every operand but the last, and of the last if
    /// `last_tested`.
    fn bind_bool_op_operands(
        &mut self,
        op: BoolOp,
        values: &mut [Expr],
        usage: &mut Usage,
        start: &TestStart,
        last_tested: bool,
    ) -> (Vec<Delta>, Option<ExcludedNonePair>) {
        let short_circuit = match op {
            BoolOp::And => Some(false),
            BoolOp::Or => Some(true),
        };
        // Each operand's path that decides the operation, and whether the operand's static value
        // rules that path out.
        let mut decided = Vec::with_capacity(values.len());
        let mut atomic_ops = Vec::with_capacity(values.len());
        // Whether an earlier operand always decides the operation, so that evaluation never
        // reaches this one.
        let mut decided_earlier = false;
        let last = values.len().saturating_sub(1);
        for (i, value) in values.iter_mut().enumerate() {
            let tested = i < last || last_tested;
            let (false_path, ops) =
                self.bind_test_from(value, &mut usage.as_condition(), start, tested);
            atomic_ops.push(ops);
            let static_value = self.sys_info.evaluate_bool(value);
            let ruled_out =
                decided_earlier || (static_value.is_some() && static_value != short_circuit);
            match op {
                BoolOp::And => decided.push((false_path, ruled_out)),
                BoolOp::Or => {
                    let scope = self.scopes.current_mut();
                    decided.push((scope.take_path(start), ruled_out));
                    scope.write_path(false_path);
                }
            }
            // An operand that always decides the operation makes the rest of it unreachable.
            if static_value == short_circuit {
                self.scopes.set_definitely_unreachable(true);
                decided_earlier = true;
            }
        }
        let decided = if decided.iter().all(|(_, ruled_out)| *ruled_out) {
            decided.into_iter().map(|(path, _)| path).collect()
        } else {
            decided
                .into_iter()
                .filter_map(|(path, ruled_out)| (!ruled_out).then_some(path))
                .collect()
        };
        let excluded = match (op, atomic_ops.as_slice()) {
            (BoolOp::And, [Some(first), Some(second)]) => {
                ExcludedNonePair::from_none_tests(first, second)
            }
            _ => None,
        };
        (decided, excluded)
    }

    /// Bind a boolean operation whose value is used: every path through it continues past it.
    pub(crate) fn bind_bool_op_value(
        &mut self,
        op: BoolOp,
        values: &mut [Expr],
        range: TextRange,
        usage: &mut Usage,
    ) {
        let start = self.start_test();
        // The code that uses the value tests the truth of the last operand, if anything does.
        let (mut paths, _) = self.bind_bool_op_operands(op, values, usage, &start, false);
        let through_every_operand = self.scopes.current_mut().take_path(&start);
        let initialized: Vec<NameId> = through_every_operand
            .entries
            .iter()
            .filter(|(_, info)| {
                info.as_ref()
                    .is_some_and(|info| info.initialized() == InitializationStatus::Initialized)
            })
            .map(|(id, _)| *id)
            .collect();
        paths.push(through_every_operand);
        self.merge_test_paths(&start, paths, range);
        for name in self.finish_test(start) {
            self.scopes.assume_initialized(&name);
        }
        // The value is true for `and`, or false for `or`, only on the path through every operand,
        // so the names that path initializes, and the merge leaves uninitialized, are initialized
        // wherever a name assigned the value has passed that test.
        let scope = self.scopes.current();
        let names: Vec<Name> = initialized
            .into_iter()
            .filter(|id| {
                scope
                    .flow_info_of(*id)
                    .is_some_and(|info| info.initialized() != InitializationStatus::Initialized)
            })
            .map(|id| scope.flow.name(id).clone())
            .collect();
        self.bool_op_initializations = (!names.is_empty()).then_some((range, op, names));
    }

    /// Merge `paths`, each what a path changed since `start`, into the live flow, which must be
    /// back at `start`.
    fn merge_test_paths(&mut self, start: &TestStart, paths: Vec<Delta>, range: TextRange) {
        let paths = paths
            .into_iter()
            .map(|path| MergePath::new(path, Unwritten::AtMark))
            .collect();
        self.merge_flow(
            start.facts.clone(),
            paths,
            range,
            MergeStyle::Exclusive,
            None,
        );
    }

    pub(crate) fn start_fork_and_branch(&mut self, range: TextRange) {
        self.start_fork(range);
        self.start_branch();
    }

    pub(crate) fn next_branch(&mut self) {
        self.finish_branch();
        self.start_branch();
    }

    /// When annotations in this module are evaluated.
    pub(crate) fn annotation_evaluation(&self) -> Evaluation {
        if self.scopes.has_future_annotations()
            || self.sys_info.version().at_least(3, 14)
            || self.module_info.path().is_interface()
        {
            Evaluation::Postponed
        } else {
            Evaluation::Eager
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A read assigns nothing, so marking a name initialized after a read that checked it keeps the
    // name's value and narrow.
    #[test]
    fn read_marks_a_name_initialized_without_reassigning_it() {
        let mut scopes = Scopes::module(TextRange::default(), false, false);
        let name = Name::new_static("x");
        let (value, narrow) = (Idx::new(0), Idx::new(1));
        scopes.define_in_current_flow(Hashed::new(&name), value, FlowStyle::PossiblyUninitialized);
        let narrowed = scopes.narrowed_entry(Hashed::new(&name), narrow);
        scopes
            .current_mut()
            .update_flow(Hashed::new(&name), |_| Some(narrowed));
        scopes.mark_initialized_after_read(Hashed::new(&name), FlowIdx::Key(narrow), narrow);
        let info = scopes.get_flow_info(&name).expect("the name has an entry");
        assert_eq!(
            info.value().expect("the name has a value").idx,
            FlowIdx::Key(value),
            "the read keeps the value"
        );
        assert_eq!(
            info.idx(),
            FlowIdx::Key(narrow),
            "the read keeps the narrow"
        );
        assert_eq!(
            info.initialized(),
            InitializationStatus::Initialized,
            "later reads are not reported"
        );
    }

    #[test]
    fn narrow_update_keeps_the_value_and_loop_prior() {
        let value = Idx::new(0);
        let entry = Idx::new(1);
        let body = Idx::new(2);
        let merged = Idx::new(3);
        let original = FlowInfo::new_value(value, FlowStyle::Other).updated_narrow(entry, false);
        let inside = original
            .updated_narrow(body, true)
            .updated_narrow(merged, true);
        assert_eq!(
            inside.value().expect("initialized value").idx,
            FlowIdx::Key(value)
        );
        assert_eq!(
            inside.loop_prior,
            FlowIdx::Key(entry),
            "loop body must retain its entry prior"
        );
        assert_eq!(inside.chain.depth, 3);
        let outside = original.updated_narrow(merged, false);
        assert_eq!(
            outside.value().expect("initialized value").idx,
            FlowIdx::Key(value)
        );
        assert_eq!(
            outside.loop_prior,
            FlowIdx::Key(merged),
            "a following loop must use the merged view"
        );
        assert_eq!(outside.chain.depth, 2);
    }

    #[test]
    fn a_merge_counts_one_more_than_its_deepest_branch() {
        let shallow = NarrowChain {
            depth: 3,
            checkpoints: ThinVec::from([Idx::new(0)]),
        };
        let deep = NarrowChain {
            depth: 98,
            checkpoints: ThinVec::from([Idx::new(1), Idx::new(0)]),
        };
        let mut joined = NarrowChain::default();
        joined.include_branch(&shallow);
        joined.include_branch(&deep);
        assert_eq!(joined.depth, 99);
        assert_eq!(
            joined.checkpoints,
            ThinVec::from([Idx::new(0), Idx::new(1)]),
            "the merge joins the branches' checkpoints, each once"
        );
    }
}
