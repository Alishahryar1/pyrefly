/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Lock-free module computation state.
//!
//! This module defines `ModuleState` (frozen, committed form) and `ModuleStateMut`
//! (lock-free mutable form used during transactions). The lock-free design eliminates
//! read-side contention on the module data state lock during transactions.
//!
//! # Ordering Protocol
//!
//! Only the holder of a module's computing flag computes or cleans its steps; evictions need only
//! a `ReadToken` (see `StepsMut`).
//!
//! Writer (step computation):
//!   1. Fill the step's slot (release)
//!   2. Release-store `current_step`
//!
//! Clean:
//!   1. Reset step data and `current_step`
//!   2. Release-store `checked` epoch (makes everything visible)
//!
//! Reader (with a `ReadToken` for the current epoch):
//!   1. Acquire-load `checked` epoch (synchronizes with clean)
//!   2. Acquire-load `current_step` (synchronizes with writer)
//!   3. Read the slot, announcing itself unless the value cannot be removed meanwhile
//!
//! # Key Invariant: No Epoch Changes During Reads
//!
//! A new epoch is only started by `run_step()`. All read paths
//! (`lookup_answer`, `lookup_export`, `demand`) execute within
//! a single step. Therefore, once a reader observes `checked == now`,
//! this condition remains true for the duration of the read.

use std::sync::Arc;

use dupe::Dupe;
use dupe::OptionDupedExt;
use parking_lot::Condvar;
use parking_lot::Mutex;
use ruff_python_ast::ModModule;

use crate::alt::answers::Answers;
use crate::alt::answers::LookupAnswer;
use crate::alt::answers::Solutions;
use crate::error::collector::ModuleDiagnostics;
use crate::export::exports::Exports;
use crate::export::exports::LookupExport;
use crate::state::dirty::AtomicComputedDirty;
use crate::state::dirty::Dirty;
use crate::state::epoch::Epoch;
use crate::state::epoch::Epochs;
use crate::state::errors::ModuleRanges;
use crate::state::load::Load;
use crate::state::require::AtomicRequire;
use crate::state::require::Require;
use crate::state::state::OldData;
use crate::state::steps::Context;
use crate::state::steps::ParsedModule;
use crate::state::steps::ReadToken;
use crate::state::steps::Step;
use crate::state::steps::Steps;
use crate::state::steps::StepsMut;
use crate::state::steps::StepsWriter;

// ---------------------------------------------------------------------------
// ModuleState — frozen form, stored in committed StateData
// ---------------------------------------------------------------------------

/// Frozen module computation state. Stored in committed `StateData`.
/// Contains plain (non-atomic) values. Created from `ModuleStateMut`
/// via `take_and_freeze`, created into `ModuleStateMut` via `clone_for_mutation`.
#[derive(Debug, Clone)]
pub(crate) struct ModuleState {
    pub(crate) require: Require,
    pub(crate) epochs: Epochs,
    pub(crate) dirty: Dirty,
    pub(crate) steps: Steps,
}

impl ModuleState {
    pub(crate) fn line_count(&self) -> usize {
        self.steps.line_count()
    }

    /// Create a mutable version for use during a transaction.
    pub(crate) fn clone_for_mutation(&self) -> ModuleStateMut {
        ModuleStateMut {
            steps: StepsMut::from_frozen(&self.steps, self.epochs.checked),
            computed_dirty: AtomicComputedDirty::new(self.epochs.computed, self.dirty),
            require: AtomicRequire::new(self.require),
            computing: Mutex::new(false),
            computing_condvar: Condvar::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// ModuleStateMut — lock-free mutable form used during transactions
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(crate) struct ModuleStateMut {
    steps: StepsMut,
    computed_dirty: AtomicComputedDirty,
    require: AtomicRequire,
    /// True when a thread is computing or cleaning this module.
    computing: Mutex<bool>,
    /// Signaled when `computing` becomes false.
    computing_condvar: Condvar,
}

impl ModuleStateMut {
    pub(crate) fn new(require: Require, now: Epoch) -> Self {
        Self {
            steps: StepsMut::new(now),
            computed_dirty: AtomicComputedDirty::new(now, Dirty::default()),
            require: AtomicRequire::new(require),
            computing: Mutex::new(false),
            computing_condvar: Condvar::new(),
        }
    }

    // --- Read API ---

    pub(crate) fn is_checked(&self, now: Epoch) -> bool {
        self.steps.is_checked(now)
    }

    pub(crate) fn next_step(&self) -> Option<Step> {
        self.steps.next_step()
    }

    pub(crate) fn last_step(&self) -> Option<Step> {
        self.steps.last_step()
    }

    pub(crate) fn require(&self) -> Require {
        self.require.load()
    }

    pub(crate) fn get_load(&self, token: ReadToken<'_>) -> Option<Arc<Load>> {
        self.steps.get_load(token)
    }

    pub(crate) fn get_ast(&self, token: ReadToken<'_>) -> Option<Arc<ModModule>> {
        self.steps.get_ast(token).map(|parsed| parsed.module())
    }

    pub(crate) fn get_parsed_module(&self, token: ReadToken<'_>) -> Option<Arc<ParsedModule>> {
        self.steps.get_ast(token)
    }

    pub(crate) fn get_exports(&self, token: ReadToken<'_>) -> Option<Arc<Exports>> {
        self.steps.get_exports(token)
    }

    pub(crate) fn get_answers(&self, token: ReadToken<'_>) -> Option<Arc<Answers>> {
        self.steps.get_answers(token)
    }

    pub(crate) fn with_answers<R>(
        &self,
        token: ReadToken<'_>,
        f: impl for<'a> FnOnce(Option<&'a Answers>) -> R,
    ) -> R {
        self.steps.with_answers(token, f)
    }

    pub(crate) fn get_solutions(&self, token: ReadToken<'_>) -> Option<Arc<Solutions>> {
        self.steps.get_solutions(token)
    }

    pub(crate) fn with_solutions<R>(
        &self,
        token: ReadToken<'_>,
        f: impl for<'a> FnOnce(Option<&'a Solutions>) -> R,
    ) -> R {
        self.steps.with_solutions(token, f)
    }

    pub(crate) fn line_count(&self, token: ReadToken<'_>) -> usize {
        self.steps.line_count(token)
    }

    // --- Compute Guards ---

    /// Blocks until `needed` is computed or this thread should make progress
    /// toward computing it. Before it first blocks, it calls `waiting`, and it drops what
    /// `waiting` returned when it stops blocking.
    ///
    /// Returns `None` when `needed` is already computed.
    /// Returns `Some(guard)` when this thread should compute the next step.
    pub(crate) fn try_start_compute<W>(
        &self,
        needed: Step,
        waiting: impl FnOnce() -> W,
    ) -> Option<ComputeGuard<'_>> {
        let mut computing = self.computing.lock();
        let mut waiting = Some(waiting);
        let mut _waited = None;
        loop {
            if let Some(todo) = self.steps.next_step()
                && todo <= needed
            {
                if !*computing {
                    *computing = true;
                    return Some(ComputeGuard {
                        state: self,
                        todo,
                        _computing: ComputingFlag { state: self },
                    });
                }
            } else {
                return None;
            }
            if let Some(waiting) = waiting.take() {
                _waited = Some(waiting());
            }
            self.computing_condvar.wait(&mut computing);
        }
    }

    /// Blocks until this module is checked for `now` or this thread should clean it. Like
    /// `try_start_compute`, it calls `waiting` before it first blocks.
    ///
    /// Returns `None` when the module is already checked for this epoch.
    /// Returns `Some(guard)` when this thread should clean the module.
    pub(crate) fn try_start_clean<W>(
        &self,
        now: Epoch,
        waiting: impl FnOnce() -> W,
    ) -> Option<CleanGuard<'_>> {
        let mut computing = self.computing.lock();
        let mut waiting = Some(waiting);
        let mut _waited = None;
        loop {
            if self.is_checked(now) {
                return None;
            }
            if !*computing {
                *computing = true;
                return Some(CleanGuard {
                    state: self,
                    _computing: ComputingFlag { state: self },
                });
            }
            if let Some(waiting) = waiting.take() {
                _waited = Some(waiting());
            }
            self.computing_condvar.wait(&mut computing);
        }
    }

    // --- Dirty Marking ---

    /// Set the LOAD dirty flag.
    pub(crate) fn set_dirty_load(&self) {
        self.computed_dirty.set_load();
    }

    /// Set the FIND dirty flag.
    pub(crate) fn set_dirty_find(&self) {
        self.computed_dirty.set_find();
    }

    /// Set the DEPS dirty flag.
    pub(crate) fn set_dirty_deps(&self) {
        self.computed_dirty.set_deps();
    }

    /// Try to mark this module's deps as dirty.
    /// Returns true if we were the one to set the flag (CAS succeeded),
    /// meaning the caller should add this module to the dirty set.
    pub(crate) fn try_mark_deps_dirty(&self, now: Epoch) -> bool {
        self.computed_dirty.try_mark_deps_dirty(now)
    }

    /// Increase the require level and set dirty.require if increased.
    /// Returns true if require was actually increased.
    pub(crate) fn increase_require(&self, require: Require) -> bool {
        let dirty_require = self.require.increase(require);
        if dirty_require {
            self.computed_dirty.set_require();
        }
        dirty_require
    }

    /// Consume and produce a frozen `ModuleState`.
    pub(crate) fn take_and_freeze(self) -> ModuleState {
        let (computed, dirty) = self.computed_dirty.load();
        ModuleState {
            require: self.require(),
            epochs: Epochs {
                checked: self.steps.checked(),
                computed,
            },
            dirty,
            steps: self.steps.take_and_freeze(),
        }
    }
}

// ---------------------------------------------------------------------------
// ComputingFlag — RAII handle for the `computing` flag
// ---------------------------------------------------------------------------

/// Clears the `computing` flag and notifies waiters on drop.
struct ComputingFlag<'a> {
    state: &'a ModuleStateMut,
}

impl Drop for ComputingFlag<'_> {
    fn drop(&mut self) {
        let mut computing = self.state.computing.lock();
        *computing = false;
        self.state.computing_condvar.notify_all();
    }
}

// ---------------------------------------------------------------------------
// ComputeGuard — held while computing a step
// ---------------------------------------------------------------------------

/// Guard held while computing a step. The `computing` flag is set while
/// this guard is alive via the `ComputingFlag`.
pub(crate) struct ComputeGuard<'a> {
    state: &'a ModuleStateMut,
    /// The next step to compute, determined atomically with the lock
    /// acquisition in `try_start_compute`.
    todo: Step,
    _computing: ComputingFlag<'a>,
}

impl<'a> ComputeGuard<'a> {
    /// The step to compute, determined when the guard was acquired.
    pub(crate) fn todo(&self) -> Step {
        self.todo
    }

    pub(crate) fn require(&self) -> Require {
        self.state.require()
    }

    /// Compute and publish the step, then release the computing flag and notify waiters.
    /// `evictable` says whether its data may be evicted later. Returns a `PostComputeGuard` for
    /// post-compute work (diffing, eviction).
    pub(crate) fn compute<Lookup: LookupExport + LookupAnswer>(
        self,
        ctx: &Context<Lookup>,
        evictable: bool,
    ) -> PostComputeGuard<'a> {
        let ComputeGuard {
            state,
            todo,
            _computing,
        } = self;
        // SAFETY: `_computing` holds the computing flag.
        unsafe { state.steps.writer() }.compute(todo, ctx, evictable);
        drop(_computing);
        PostComputeGuard { state }
    }
}

// ---------------------------------------------------------------------------
// PostComputeGuard — held after computing, lock released
// ---------------------------------------------------------------------------

/// Guard returned by `ComputeGuard::compute()`. The computing flag has been
/// released, so other threads can proceed. Provides the evictions that follow
/// the step, which need no exclusion (see `StepsMut::evict_ast`).
pub(crate) struct PostComputeGuard<'a> {
    state: &'a ModuleStateMut,
}

impl PostComputeGuard<'_> {
    /// Evict the AST after computing answers (if not needed for retention).
    pub(crate) fn evict_ast(&self, token: ReadToken<'_>) {
        self.state.steps.evict_ast(token);
    }

    /// Evict answers after computing solutions (if not needed for retention).
    pub(crate) fn evict_answers(&self, token: ReadToken<'_>) {
        self.state.steps.evict_answers(token);
    }
}

// ---------------------------------------------------------------------------
// CleanGuard — held while cleaning a module
// ---------------------------------------------------------------------------

/// Guard held while cleaning a module. The `computing` flag is set while
/// this guard is alive, preventing concurrent computation from starting.
pub(crate) struct CleanGuard<'a> {
    state: &'a ModuleStateMut,
    _computing: ComputingFlag<'a>,
}

impl CleanGuard<'_> {
    /// Atomically read and clear all dirty flags in a single operation.
    /// Any flag set after this operation remains set for the next clean cycle.
    pub(crate) fn take_dirty(&self) -> Dirty {
        self.state.computed_dirty.take_dirty()
    }

    fn writer(&self) -> StepsWriter<'_> {
        // SAFETY: `_computing` holds the computing flag.
        unsafe { self.state.steps.writer() }
    }

    /// Read load data (under exclusive, for comparison during clean).
    pub(crate) fn get_load(&self) -> Option<Arc<Load>> {
        self.writer().get_load()
    }

    /// Replace the load data. Used during clean to store a new load
    /// before calling `rebuild`.
    pub(crate) fn store_load(&self, token: ReadToken<'_>, load: Option<Arc<Load>>) {
        self.writer().store_load(token, load);
    }

    /// Rebuild: reset steps for recomputation, update epochs.
    ///
    /// Uses relaxed writes for `current_step` and step data (not yet visible),
    /// then release-stores `checked = now` (making everything visible).
    /// This works because readers must acquire-load `checked` BEFORE reading
    /// `current_step`.
    ///
    /// `clear_ast`: if true, also clear the AST (e.g., load contents changed).
    pub(crate) fn rebuild(&self, clear_ast: bool, token: ReadToken<'_>, old: &mut OldData) {
        let now = token.now();
        self.writer().reset_for_rebuild(token, clear_ast, old);

        // Atomically set computed = now and clear all dirty flags.
        //
        // This closes a race window between `take_dirty()` at the start of
        // `clean` and this `rebuild` call: another thread computing our
        // dependency's Solutions step can call `try_mark_deps_dirty`, which
        // checks `computed != now` and sets the DEPS flag. Without clearing
        // here, that DEPS flag would persist and cause a redundant recheck
        // in the next epoch.
        //
        // Clearing DEPS is safe because we are rebuilding: the module will
        // re-demand all its dependencies and get fresh data, making any
        // concurrent DEPS notification redundant.
        //
        // Clearing LOAD, FIND, and REQUIRE is safe because those flags are
        // only set during invalidation (set_memory, config changes, etc.),
        // which happens before transactions run and never races with clean.
        self.state
            .computed_dirty
            .store_computed_and_clear_dirty_relaxed(now);

        // Release-store checked: this is the synchronization point.
        // Any reader that subsequently observes `checked == now` via
        // acquire-load is guaranteed to see all the writes above.
        self.writer().set_checked(token);
    }

    /// Finish clean without rebuild: module was not actually dirty.
    /// Release-stores `checked = now`. Dirty flags were already atomically
    /// consumed via `take_dirty_*` by the caller.
    pub(crate) fn finish_clean(&self, token: ReadToken<'_>) {
        // Release-store checked: synchronization point for readers.
        self.writer().set_checked(token);
    }
}

// ---------------------------------------------------------------------------
// ModuleStateReader trait — unified read access
// ---------------------------------------------------------------------------

/// Unified read access for both frozen (`ModuleState`) and mutable
/// (`ModuleStateMut`) module state. Allows `with_module_inner` to work
/// with both committed and in-transaction modules.
pub(crate) trait ModuleStateReader {
    fn get_load(&self, token: ReadToken<'_>) -> Option<Arc<Load>>;
    fn get_ast(&self, token: ReadToken<'_>) -> Option<Arc<ModModule>>;
    fn get_parsed_module(&self, token: ReadToken<'_>) -> Option<Arc<ParsedModule>>;
    fn get_answers(&self, token: ReadToken<'_>) -> Option<Arc<Answers>>;
    fn get_solutions(&self, token: ReadToken<'_>) -> Option<Arc<Solutions>>;
    fn parse_errors(&self, token: ReadToken<'_>) -> Option<ModuleDiagnostics> {
        self.get_parsed_module(token)
            .map(|parsed| parsed.errors().dupe())
            .or_else(|| {
                self.get_answers(token)
                    .map(|answers| answers.bindings().parse_errors().dupe())
            })
            .or_else(|| {
                self.get_solutions(token)
                    .map(|solutions| solutions.parse_errors().dupe())
            })
    }
    fn binding_errors(&self, token: ReadToken<'_>) -> Option<ModuleDiagnostics> {
        self.get_answers(token)
            .map(|answers| answers.bindings().binding_errors().dupe())
            .or_else(|| {
                self.get_solutions(token)
                    .map(|solutions| solutions.binding_errors().dupe())
            })
    }
    fn solve_errors(&self, token: ReadToken<'_>) -> Option<ModuleDiagnostics> {
        self.get_solutions(token)
            .map(|solutions| solutions.solve_errors().dupe())
    }
    fn module_ranges(&self, token: ReadToken<'_>) -> Option<Arc<ModuleRanges>>;
}

impl ModuleStateReader for ModuleState {
    fn get_load(&self, _token: ReadToken<'_>) -> Option<Arc<Load>> {
        self.steps.load.dupe()
    }

    fn get_ast(&self, _token: ReadToken<'_>) -> Option<Arc<ModModule>> {
        self.steps.ast.as_ref().map(|parsed| parsed.module())
    }

    fn get_parsed_module(&self, _token: ReadToken<'_>) -> Option<Arc<ParsedModule>> {
        self.steps.ast.dupe()
    }

    fn get_answers(&self, _token: ReadToken<'_>) -> Option<Arc<Answers>> {
        self.steps.answers.dupe()
    }

    fn get_solutions(&self, _token: ReadToken<'_>) -> Option<Arc<Solutions>> {
        self.steps.solutions.dupe()
    }

    fn module_ranges(&self, _token: ReadToken<'_>) -> Option<Arc<ModuleRanges>> {
        if let Some(answers) = self.steps.answers.as_ref() {
            answers.bindings().module_ranges().duped()
        } else {
            self.steps
                .solutions
                .as_ref()
                .and_then(|s| s.module_ranges().duped())
        }
    }
}

impl ModuleStateReader for ModuleStateMut {
    fn get_load(&self, token: ReadToken<'_>) -> Option<Arc<Load>> {
        self.get_load(token)
    }

    fn get_ast(&self, token: ReadToken<'_>) -> Option<Arc<ModModule>> {
        self.get_ast(token)
    }

    fn get_parsed_module(&self, token: ReadToken<'_>) -> Option<Arc<ParsedModule>> {
        self.get_parsed_module(token)
    }

    fn get_answers(&self, token: ReadToken<'_>) -> Option<Arc<Answers>> {
        self.get_answers(token)
    }

    fn get_solutions(&self, token: ReadToken<'_>) -> Option<Arc<Solutions>> {
        self.get_solutions(token)
    }

    fn module_ranges(&self, token: ReadToken<'_>) -> Option<Arc<ModuleRanges>> {
        self.with_answers(token, |answers| {
            answers.map(|answers| answers.bindings().module_ranges().duped())
        })
        .unwrap_or_else(|| {
            self.with_solutions(token, |solutions| {
                solutions.and_then(|solutions| solutions.module_ranges().duped())
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;
    use std::thread;

    use super::*;

    #[test]
    fn test_try_start_compute_calls_waiting_only_when_blocking() {
        let state = ModuleStateMut::new(Require::Exports, Epoch::zero());
        let guard = state
            .try_start_compute(Step::Load, || panic!("no other thread computes the module"))
            .unwrap();
        let waited = AtomicBool::new(false);
        thread::scope(|s| {
            let waiter = s.spawn(|| {
                state
                    .try_start_compute(Step::Load, || waited.store(true, Ordering::Relaxed))
                    .is_some()
            });
            // The other thread cannot compute until the guard is dropped, so it waits.
            while !waited.load(Ordering::Relaxed) {
                thread::yield_now();
            }
            drop(guard);
            assert!(waiter.join().unwrap());
        });
    }
}
