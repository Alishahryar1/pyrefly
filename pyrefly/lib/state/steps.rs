/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::AtomicU8;
use std::sync::atomic::Ordering;

use dupe::Dupe;
use dupe::OptionDupedExt;
use enum_iterator::Sequence;
use parse_display::Display;
use paste::paste;
use pyrefly_build::handle::Handle;
use pyrefly_config::base::ClassDecoratorBehavior;
use pyrefly_config::base::InferReturnTypes;
use pyrefly_config::base::RecursionLimitConfig;
use pyrefly_python::ignore::PhysicalLines;
use pyrefly_python::module_key::ModuleKey;
use pyrefly_python::sys_info::SysInfo;
use pyrefly_types::stdlib::Stdlib;
use pyrefly_util::uniques::UniqueFactory;
use ruff_python_ast::ModModule;
use ruff_python_ast::token::Tokens;

use crate::alt::answers::Answers;
use crate::alt::answers::LookupAnswer;
use crate::alt::answers::Solutions;
use crate::binding::bindings::Bindings;
use crate::error::collector::ErrorCollector;
use crate::error::collector::ModuleDiagnostics;
use crate::error::style::ErrorStyle;
use crate::export::exports::Exports;
use crate::export::exports::LookupExport;
use crate::module::parse::module_parse;
use crate::module::partial::check_partial_directives;
use crate::module::partial::resolve_upstream_imports;
use crate::solver::solver::Solver;
use crate::solver::solver::SolverConfig;
use crate::state::epoch::AtomicEpoch;
use crate::state::epoch::Epoch;
use crate::state::errors::ModuleRanges;
use crate::state::load::Load;
use crate::state::memory::MemoryFilesLookup;
use crate::state::require::Require;
use crate::state::state::OldData;
use crate::state::state::TransactionTimingCounters;
use crate::state::step_slot::StepSlot;

/// Context for pysa data extraction during the Solutions step.
pub(crate) struct PysaContext<'a> {
    pub(crate) handle: &'a Handle,
    pub(crate) module_ids: &'a crate::report::pysa::module::ModuleIds,
    pub(crate) stdlib: Arc<Stdlib>,
}

pub(crate) struct Context<'a, Lookup> {
    pub(crate) require: Require,
    pub(crate) key: ModuleKey,
    pub(crate) sys_info: &'a SysInfo,
    pub(crate) memory: &'a MemoryFilesLookup<'a>,
    pub(crate) uniques: &'a UniqueFactory,
    pub(crate) stdlib: &'a Stdlib,
    pub(crate) lookup: &'a Lookup,
    pub(crate) check_unannotated_defs: bool,
    pub(crate) infer_return_types: InferReturnTypes,
    pub(crate) class_decorator_behavior: ClassDecoratorBehavior,
    pub(crate) infer_with_first_use: bool,
    pub(crate) tensor_shapes: bool,
    pub(crate) use_shape_comments_and_stubs: bool,
    pub(crate) strict_callable_subtyping: bool,
    pub(crate) strict_partial_subtyping: bool,
    pub(crate) legacy_overload_expansion: bool,
    pub(crate) legacy_generator_send_type: bool,
    pub(crate) treat_all_caps_as_final: bool,
    pub(crate) infer_param_types_from_docstring: bool,
    pub(crate) reveal_type_qualified_names: bool,
    pub(crate) recursion_limit_config: Option<RecursionLimitConfig>,
    /// Pysa context for building PysaSolutions during the Solutions step.
    pub(crate) pysa_context: Option<PysaContext<'a>>,
    /// Build compact CinderX solutions during the Solutions step.
    pub(crate) cinderx_enabled: bool,
    /// Timing counters for filesystem stat/read latency tracking.
    pub(crate) timing: Option<&'a TransactionTimingCounters>,
}

/// AST and lexer tokens produced by the same parser invocation.
/// Tokens are retained at require level `Everything` (i.e. open files in the
/// LSP) for features such as semantic token highlighting and signature help.
#[derive(Debug, Dupe, Clone)]
pub(crate) struct ParsedModule {
    module: Arc<ModModule>,
    tokens: Option<Arc<Tokens>>,
    errors: ModuleDiagnostics,
    /// Present exactly when the module's diagnostics are computed.
    module_ranges: Option<Arc<ModuleRanges>>,
    /// Whether the module is a partial shape-stub file.
    is_partial: bool,
}

impl ParsedModule {
    pub(crate) fn new(
        module: ModModule,
        tokens: Option<Tokens>,
        errors: ModuleDiagnostics,
        module_ranges: Option<Arc<ModuleRanges>>,
        is_partial: bool,
    ) -> Self {
        Self {
            module: Arc::new(module),
            tokens: tokens.map(Arc::new),
            errors,
            module_ranges,
            is_partial,
        }
    }

    pub(crate) fn module(&self) -> Arc<ModModule> {
        self.module.dupe()
    }

    pub(crate) fn tokens(&self) -> Option<Arc<Tokens>> {
        self.tokens.dupe()
    }

    pub(crate) fn errors(&self) -> &ModuleDiagnostics {
        &self.errors
    }

    pub(crate) fn module_ranges(&self) -> Option<&Arc<ModuleRanges>> {
        self.module_ranges.as_ref()
    }
}

impl Deref for ParsedModule {
    type Target = ModModule;

    fn deref(&self) -> &Self::Target {
        self.module.as_ref()
    }
}

#[derive(Debug, Default, Dupe, Clone)]
pub(crate) struct Steps {
    /// The last step that was computed.
    /// None means no steps have been computed yet.
    pub(crate) last_step: Option<Step>,
    pub(crate) load: Option<Arc<Load>>,
    pub(crate) ast: Option<Arc<ParsedModule>>,
    pub(crate) exports: Option<Arc<Exports>>,
    pub(crate) answers: Option<Arc<Answers>>,
    pub(crate) solutions: Option<Arc<Solutions>>,
}

impl Steps {
    pub(crate) fn line_count(&self) -> usize {
        self.load
            .as_ref()
            .map_or(0, |load| load.module_info.line_count())
    }
}

const STEP_LOAD: u8 = 0;
const STEP_AST: u8 = 1;
const STEP_EXPORTS: u8 = 2;
const STEP_ANSWERS: u8 = 3;
const STEP_SOLUTIONS: u8 = 4;

/// Sentinel value representing no step computed.
const STEP_NONE: u8 = 0xFF;

#[derive(Debug, Clone, Copy, Dupe, Eq, PartialEq, PartialOrd, Ord)]
#[derive(Display, Sequence)]
pub enum Step {
    Load = STEP_LOAD as isize,
    Ast = STEP_AST as isize,
    Exports = STEP_EXPORTS as isize,
    Answers = STEP_ANSWERS as isize,
    Solutions = STEP_SOLUTIONS as isize,
}

impl Step {
    /// Variant name as a static string. Used by demand-tree consumers
    /// (`pyrefly check --report-demand-tree` and the laziness test
    /// framework) so the label survives across crates without forcing
    /// callers to format through `Display`.
    pub fn label(self) -> &'static str {
        match self {
            Step::Load => "Load",
            Step::Ast => "Ast",
            Step::Exports => "Exports",
            Step::Answers => "Answers",
            Step::Solutions => "Solutions",
        }
    }

    /// Encode a step as a u8 for atomic storage.
    fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decode a u8 back to a Step. Panics on invalid values.
    fn from_u8(v: u8) -> Self {
        match v {
            STEP_LOAD => Step::Load,
            STEP_AST => Step::Ast,
            STEP_EXPORTS => Step::Exports,
            STEP_ANSWERS => Step::Answers,
            STEP_SOLUTIONS => Step::Solutions,
            _ => panic!("Invalid Step encoding: {v}"),
        }
    }
}

/// Atomic storage for `Option<Step>`, using `AtomicU8` with a sentinel
/// for `None`. Encapsulates the `Step` <-> `u8` encoding.
#[derive(Debug)]
struct AtomicStep(AtomicU8);

impl AtomicStep {
    pub(crate) fn new(step: Option<Step>) -> Self {
        Self(AtomicU8::new(Self::encode(step)))
    }

    /// Acquire-load the current step.
    pub(crate) fn load(&self) -> Option<Step> {
        Self::decode(self.0.load(Ordering::Acquire))
    }

    /// Store a step with the given ordering.
    pub(crate) fn store(&self, step: Option<Step>, order: Ordering) {
        self.0.store(Self::encode(step), order);
    }

    /// Store a specific completed step with release ordering.
    /// This is the synchronization point: readers seeing this value
    /// are guaranteed to see the step data stored before this call.
    fn store_completed(&self, step: Step) {
        self.0.store(step.to_u8(), Ordering::Release);
    }

    fn encode(step: Option<Step>) -> u8 {
        match step {
            None => STEP_NONE,
            Some(s) => s.to_u8(),
        }
    }

    fn decode(v: u8) -> Option<Step> {
        if v == STEP_NONE {
            None
        } else {
            Some(Step::from_u8(v))
        }
    }
}

// ---------------------------------------------------------------------------
// StepsMut — lock-free step data storage
// ---------------------------------------------------------------------------

/// For each step:
///   1. Gets inputs from `StepsMut` fields via `clone_arc().unwrap()`
///      (or `clone_arc()` for inputs suffixed with `?`, yielding `Option`)
///   2. Calls `Step::step_$output(ctx, inputs...)`
///   3. Stores the result via ArcSwap
macro_rules! compute_step {
    // Entry point: parse comma-separated inputs, then delegate to @exec.
    ($steps:ident, $ctx:ident, $output:ident = $($rest:tt)*) => {{
        compute_step!(@exec $steps, $ctx, $output, [] $($rest)*);
    }};
    // Base case: all inputs consumed, emit the step call.
    (@exec $steps:ident, $ctx:ident, $output:ident, [$($input:ident)*]) => {{
        let res = paste! { Step::[<step_ $output>] }($ctx, $($input,)*);
        $steps.$output.store(Some(res));
    }};
    // Optional input (name?): load as Option (no unwrap).
    (@exec $steps:ident, $ctx:ident, $output:ident, [$($acc:ident)*] $input:ident ? $(, $($rest:tt)*)?) => {{
        let $input = $steps.$input.clone_arc();
        compute_step!(@exec $steps, $ctx, $output, [$($acc)* $input] $($($rest)*)?);
    }};
    // Some steps need the parser-owned diagnostics as well as the AST.
    (@exec $steps:ident, $ctx:ident, $output:ident, [$($acc:ident)*] parsed_ast $(, $($rest:tt)*)?) => {{
        let parsed_ast = $steps
            .ast
            .clone_arc()
            .expect("parsed module must exist after the AST step");
        compute_step!(@exec $steps, $ctx, $output, [$($acc)* parsed_ast] $($($rest)*)?);
    }};
    // Required input (name): load and unwrap.
    (@exec $steps:ident, $ctx:ident, $output:ident, [$($acc:ident)*] $input:ident $(, $($rest:tt)*)?) => {{
        let $input = $steps.$input.clone_arc().unwrap();
        compute_step!(@exec $steps, $ctx, $output, [$($acc)* $input] $($($rest)*)?);
    }};
}

/// Lock-free storage for step computation results.
///
/// Each slot is an `ArcSwapOption`, allowing concurrent readers to atomically
/// load `Arc` references while writers store new values. `current_step` is the
/// synchronization point between writers and readers: a reader seeing
/// `current_step >= X` is guaranteed that the data for step X has been stored.
///
/// Also usable standalone (outside `ModuleStateMut`) for isolated step
/// computation, e.g. in `report_timings`.
///
/// The slots are private so every borrowed read goes through [`StepSlot::with`],
/// which holds the debt-bearing ArcSwap guard only while its callback runs, so
/// no guard outlives a borrow of the slot. This invariant lets [`StepSlot::into_inner`] skip the debt
/// handoff. Do not make these fields public.
#[derive(Debug)]
pub(crate) struct StepsMut {
    /// The epoch the module was last cleaned in.
    checked: AtomicEpoch,
    current_step: AtomicStep,
    load: StepSlot<Load>,
    ast: StepSlot<ParsedModule>,
    exports: StepSlot<Exports>,
    answers: StepSlot<Answers>,
    solutions: StepSlot<Solutions>,
}

impl StepsMut {
    /// Create from frozen `Steps`, checked in epoch `checked`.
    pub(crate) fn from_frozen(steps: &Steps, checked: Epoch) -> Self {
        Self {
            checked: AtomicEpoch::new(checked),
            current_step: AtomicStep::new(steps.last_step),
            load: StepSlot::new(steps.load.dupe()),
            ast: StepSlot::new(steps.ast.dupe()),
            exports: StepSlot::new(steps.exports.dupe()),
            answers: StepSlot::new(steps.answers.dupe()),
            solutions: StepSlot::new(steps.solutions.dupe()),
        }
    }

    /// Create an empty `StepsMut` with no steps computed, checked in epoch `checked`.
    pub(crate) fn new(checked: Epoch) -> Self {
        Self::from_frozen(&Steps::default(), checked)
    }

    /// Create a `StepsMut` with pre-computed load data, marking the Load
    /// step as completed. Used by `report_timings` to re-run subsequent
    /// steps without re-doing I/O.
    pub(crate) fn new_loaded(load: Arc<Load>) -> Self {
        Self::from_frozen(
            &Steps {
                last_step: Some(Step::Load),
                load: Some(load),
                ..Steps::default()
            },
            Epoch::zero(),
        )
    }

    pub(crate) fn is_checked(&self, now: Epoch) -> bool {
        self.checked.load() == now
    }

    pub(crate) fn checked(&self) -> Epoch {
        self.checked.load()
    }

    /// Release-store `checked`: a reader that acquire-loads `now` sees every write before this.
    pub(crate) fn set_checked(&self, now: Epoch) {
        self.checked.store(now);
    }

    /// The next step to compute, if any.
    pub(crate) fn next_step(&self) -> Option<Step> {
        match self.current_step.load() {
            None => Some(Step::first()),
            Some(last) => last.next(),
        }
    }

    pub(crate) fn line_count(&self) -> usize {
        self.load
            .with(|load| load.map_or(0, |load| load.module_info.line_count()))
    }

    /// Compute a step.
    ///
    /// This method:
    /// 1. Reads inputs from slots (via ArcSwap)
    /// 2. Calls the appropriate `Step::step_*` function
    /// 3. Stores the result via ArcSwap
    /// 4. Release-stores `current_step`
    ///
    /// Old data for diffing is stored in `old_*` fields by `reset_for_rebuild()`,
    /// not captured here.
    pub(crate) fn compute<Lookup: LookupExport + LookupAnswer>(
        &self,
        step: Step,
        ctx: &Context<Lookup>,
    ) {
        match step {
            Step::Load => compute_step!(self, ctx, load =),
            Step::Ast => compute_step!(self, ctx, ast = load),
            Step::Exports => compute_step!(self, ctx, exports = load, ast),
            Step::Answers => compute_step!(self, ctx, answers = load, parsed_ast, exports),
            Step::Solutions => compute_step!(self, ctx, solutions = load, ast?, answers),
        }
        // Release-store current_step: readers seeing this value are guaranteed
        // to see the step data stored above.
        self.current_step.store_completed(step);
    }

    /// Reset steps for recomputation. Optionally clears AST, always clears
    /// exports/answers/solutions (returning them as `OldData` for later diffing).
    /// Uses relaxed ordering — caller is responsible for a subsequent release-store
    /// on another variable (e.g. `checked` epoch) to make these writes visible.
    pub(crate) fn reset_for_rebuild(&self, clear_ast: bool, old: &mut OldData) {
        if clear_ast {
            self.ast.store(None);
        }

        // Determine the new last_step value based on what data remains.
        // This must be computed AFTER clearing/storing data above.
        let new_last_step = if clear_ast || self.ast.is_none() {
            if self.load.is_some() {
                Some(Step::Load)
            } else {
                None
            }
        } else {
            Some(Step::Ast)
        };

        // Take and clear exports/answers/solutions, saving for diffing at Solutions step.
        old.exports = self.exports.swap(None);
        old.answers = self.answers.swap(None);
        old.solutions = self.solutions.swap(None);

        // Relaxed is fine here because the caller will release-store on `checked`,
        // which synchronizes all these writes with readers.
        self.current_step.store(new_last_step, Ordering::Relaxed);
    }

    /// Consume and produce frozen `Steps` without ArcSwap's debt handoff.
    ///
    /// Every borrowed read is callback-scoped by [`StepSlot::with`], so all
    /// debt-bearing guards have been dropped before `self` can be consumed.
    pub(crate) fn take_and_freeze(self) -> Steps {
        Steps {
            last_step: self.current_step.load(),
            load: self.load.into_inner(),
            ast: self.ast.into_inner(),
            exports: self.exports.into_inner(),
            answers: self.answers.into_inner(),
            solutions: self.solutions.into_inner(),
        }
    }

    /// The last step that completed, if any.
    pub(crate) fn last_step(&self) -> Option<Step> {
        self.current_step.load()
    }

    pub(crate) fn get_load(&self) -> Option<Arc<Load>> {
        self.load.clone_arc()
    }

    pub(crate) fn get_ast(&self) -> Option<Arc<ParsedModule>> {
        self.ast.clone_arc()
    }

    pub(crate) fn get_exports(&self) -> Option<Arc<Exports>> {
        self.exports.clone_arc()
    }

    pub(crate) fn get_answers(&self) -> Option<Arc<Answers>> {
        self.answers.clone_arc()
    }

    pub(crate) fn get_solutions(&self) -> Option<Arc<Solutions>> {
        self.solutions.clone_arc()
    }

    pub(crate) fn store_load(&self, load: Option<Arc<Load>>) {
        self.load.store(load);
    }

    pub(crate) fn clear_ast(&self) {
        self.ast.store(None);
    }

    pub(crate) fn clear_answers(&self) {
        self.answers.store(None);
    }

    pub(crate) fn with_answers<R>(&self, f: impl for<'a> FnOnce(Option<&'a Answers>) -> R) -> R {
        self.answers.with(f)
    }

    pub(crate) fn with_solutions<R>(
        &self,
        f: impl for<'a> FnOnce(Option<&'a Solutions>) -> R,
    ) -> R {
        self.solutions.with(f)
    }
}

// ---------------------------------------------------------------------------
// Step computation functions
// ---------------------------------------------------------------------------

// The steps within this module are all marked `inline(never)` and given
// globally unique names, so they are much easier to find in the profile.
impl Step {
    pub(crate) fn first() -> Self {
        Sequence::first().unwrap()
    }

    pub(crate) fn last() -> Self {
        Sequence::last().unwrap()
    }

    #[inline(never)]
    fn step_load<Lookup>(ctx: &Context<Lookup>) -> Arc<Load> {
        let error_style = if ctx.require.compute_errors() {
            ErrorStyle::Delayed
        } else {
            ErrorStyle::Never
        };
        let (file_contents, self_error) =
            Load::load_from_path(ctx.key.path(), ctx.memory, ctx.timing);
        Arc::new(Load::load_from_data(
            ctx.key,
            error_style,
            file_contents,
            self_error,
        ))
    }

    #[inline(never)]
    fn step_ast<Lookup>(ctx: &Context<Lookup>, load: Arc<Load>) -> Arc<ParsedModule> {
        let errors = ErrorCollector::new(load.module_info.dupe(), load.error_style);
        let lines = PhysicalLines::new(load.module_info.contents());
        let (mut module, tokens, ignore) = module_parse(
            &lines,
            ctx.sys_info.version(),
            load.module_info.source_type(),
            &errors,
            ctx.require.keep_ast(),
        );
        load.module_info.initialize_ignore(ignore);
        let is_partial = check_partial_directives(&module.body, &load.module_info, &errors);
        if is_partial {
            resolve_upstream_imports(&mut module, load.module_info.name(), &errors);
        }
        // The ranges serve only to collate the module's diagnostics, so a module whose
        // diagnostics are not computed, such as a dependency, skips the work.
        let module_ranges = (load.error_style != ErrorStyle::Never).then(|| {
            let module_ranges = ModuleRanges::compute(&module, &load.module_info, &lines);
            errors.add_misplaced_ignores(&module_ranges.misplaced_ignore_all);
            errors.add_invalid_ignores();
            errors.add_ignore_without_code();
            Arc::new(module_ranges)
        });
        Arc::new(ParsedModule::new(
            module,
            tokens,
            errors.finish(),
            module_ranges,
            is_partial,
        ))
    }

    #[inline(never)]
    fn step_exports<Lookup>(
        ctx: &Context<Lookup>,
        load: Arc<Load>,
        ast: Arc<ParsedModule>,
    ) -> Arc<Exports> {
        let build_symbols =
            ctx.require.keep_index() && load.module_info.path().is_first_party_for_indexing();
        Arc::new(Exports::new(
            &ast.body,
            &load.module_info,
            ast.is_partial,
            *ctx.sys_info,
            build_symbols,
        ))
    }

    #[inline(never)]
    fn step_answers<Lookup: LookupExport + LookupAnswer>(
        ctx: &Context<Lookup>,
        load: Arc<Load>,
        parsed_ast: Arc<ParsedModule>,
        exports: Arc<Exports>,
    ) -> Arc<Answers> {
        let solver = Solver::new(SolverConfig {
            class_decorator_behavior: ctx.class_decorator_behavior,
            infer_with_first_use: ctx.infer_with_first_use,
            tensor_shapes: ctx.tensor_shapes,
            strict_callable_subtyping: ctx.strict_callable_subtyping,
            strict_partial_subtyping: ctx.strict_partial_subtyping,
            legacy_overload_expansion: ctx.legacy_overload_expansion,
            legacy_generator_send_type: ctx.legacy_generator_send_type,
            reveal_type_qualified_names: ctx.reveal_type_qualified_names,
        });
        let enable_index = ctx.require.keep_index();
        let enable_trace =
            ctx.require.keep_answers_trace() || ctx.pysa_context.is_some() || ctx.cinderx_enabled;
        let bindings = Bindings::new(
            Arc::unwrap_or_clone(parsed_ast.module()),
            load.module_info.dupe(),
            parsed_ast.errors().dupe(),
            parsed_ast.module_ranges().duped(),
            &exports,
            &solver,
            ctx.lookup,
            *ctx.sys_info,
            load.error_style,
            enable_trace,
            ctx.check_unannotated_defs,
            ctx.require.keep_index(),
            ctx.infer_return_types,
            ctx.treat_all_caps_as_final,
            ctx.infer_param_types_from_docstring,
            ctx.use_shape_comments_and_stubs,
        );
        Arc::new(Answers::new(
            bindings,
            solver,
            enable_index,
            enable_trace,
            load.error_style,
            load.error_style != ErrorStyle::Never
                && ctx.lookup.error_display_config().overload_check_required(),
        ))
    }

    #[inline(never)]
    fn step_solutions<Lookup: LookupExport + LookupAnswer>(
        ctx: &Context<Lookup>,
        load: Arc<Load>,
        ast: Option<Arc<ParsedModule>>,
        answers: Arc<Answers>,
    ) -> Arc<Solutions> {
        let pysa_context = ctx.pysa_context.as_ref().map(|pysa_context| {
            crate::report::pysa::context::ModuleAnswersContext {
                module_id: pysa_context.module_ids.get_from_handle(pysa_context.handle),
                module_info: load.module_info.dupe(),
                stdlib: pysa_context.stdlib.dupe(),
                ast: ast
                    .expect("AST must be available when pysa is enabled")
                    .module(),
                answers: answers.dupe(),
            }
        });

        let solutions = answers.solve(
            ctx.lookup,
            ctx.lookup,
            answers.errors(),
            ctx.stdlib,
            ctx.uniques,
            ctx.require.compute_errors()
                || ctx.require.keep_answers_trace()
                || ctx.require.keep_answers()
                || ctx.pysa_context.is_some()
                || ctx.cinderx_enabled,
            ctx.recursion_limit_config,
            pysa_context.as_ref(),
            ctx.cinderx_enabled,
        );

        Arc::new(solutions)
    }
}
