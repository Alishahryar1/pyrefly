/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use dupe::Dupe;
use pyrefly_build::handle::Handle;
use pyrefly_graph::index::Idx;
use pyrefly_python::module::Module;
use pyrefly_types::class::Class;
use pyrefly_types::function::FuncDefIndex;
use pyrefly_types::stdlib::Stdlib;
use pyrefly_util::display::DisplayWith;
use ruff_python_ast::AnyNodeRef;
use ruff_python_ast::Arguments;
use ruff_python_ast::Decorator;
use ruff_python_ast::Expr;
use ruff_python_ast::Identifier;
use ruff_python_ast::ModModule;
use ruff_python_ast::name::Name;
use ruff_text_size::TextRange;
use ruff_text_size::TextSize;
use vec1::Vec1;

use crate::alt::answers::Answers;
use crate::alt::answers_solver::AnswersSolver;
use crate::alt::types::decorated_function::UndecoratedFunction;
use crate::binding::binding::KeyDecoratedFunction;
use crate::binding::bindings::Bindings;
use crate::binding::use_def::UseDefWalk;
use crate::report::pysa::PysaSolutions;
use crate::report::pysa::class::ClassId;
use crate::report::pysa::function::FuncDefPosition;
use crate::report::pysa::module::ModuleId;
use crate::report::pysa::module::ModuleIds;
use crate::state::lsp::FindDefinitionItemWithDocstring;
use crate::state::lsp::FindPreference;
use crate::state::state::Transaction;
use crate::state::state::TransactionHandle;
use crate::state::state::TransactionTypeEnv;

/// Wraps `&Transaction` to provide only the cross-module operations that pysa needs.
/// Owns a local cache of resolved PysaSolutions to avoid redundant lookups.
pub(crate) struct PysaResolver<'a> {
    /* private */ transaction: &'a Transaction<'a>,
    /// Reads the definition data of types in this module's answers.
    type_env: TransactionTypeEnv<'a>,
    module_ids: &'a ModuleIds,
    /// Handle of the current module
    current_handle: Handle,
    /// The current module's PysaSolutions, for fast direct access.
    current_module_solutions: Arc<PysaSolutions>,
    /// Cache of resolved PysaSolutions, keyed by ModuleId.
    cache: RefCell<HashMap<ModuleId, Arc<PysaSolutions>>>,
}

impl<'a> PysaResolver<'a> {
    pub(crate) fn new(
        transaction: &'a Transaction<'a>,
        module_ids: &'a ModuleIds,
        current_handle: Handle,
    ) -> Self {
        let current_module_solutions = transaction.resolve_pysa_solutions(&current_handle);
        let mut cache = HashMap::new();
        let module_id = current_module_solutions.module_id;
        cache.insert(module_id, current_module_solutions.clone());
        Self {
            transaction,
            type_env: transaction.type_env(&current_handle),
            module_ids,
            current_handle,
            current_module_solutions,
            cache: RefCell::new(cache),
        }
    }

    /// Construct a resolver for tests, pre-building and caching PysaSolutions
    /// for all handles.
    #[cfg(test)]
    pub(crate) fn new_for_test(
        transaction: &'a Transaction<'a>,
        module_ids: &'a ModuleIds,
        current_handle: Handle,
        handles: &[Handle],
    ) -> Self {
        let mut cache = HashMap::new();
        for handle in handles {
            let module_id = module_ids.get_from_handle(handle);
            let answers_context =
                ModuleAnswersContext::create(handle.clone(), transaction, module_ids);
            cache.insert(
                module_id,
                PysaSolutions::build(&answers_context, &transaction.type_env(handle)),
            );
        }
        let current_module_id = module_ids.get_from_handle(&current_handle);
        let current_module_solutions = cache
            .get(&current_module_id)
            .expect("current_handle must be in handles")
            .dupe();
        Self {
            transaction,
            type_env: transaction.type_env(&current_handle),
            module_ids,
            current_handle,
            current_module_solutions,
            cache: RefCell::new(cache),
        }
    }

    /// The handle of `module` as the current module imports it, which can be a copy of `module`
    /// checked in the current module's Python environment.
    pub(crate) fn imported_handle(&self, module: &Module) -> Handle {
        self.transaction
            .imported_handle(&self.current_handle, module.key())
    }

    /// Resolve pysa solutions for a given module, demanding it to Solutions
    /// if needed. Caches the result for subsequent lookups by ModuleId.
    pub(crate) fn resolve_pysa_solutions(&self, module: &Module) -> Arc<PysaSolutions> {
        let handle = self.imported_handle(module);
        let module_id = self.module_ids.get_from_handle(&handle);
        if let Some(cached) = self.cache.borrow().get(&module_id) {
            return cached.clone();
        }
        let solutions = self.transaction.resolve_pysa_solutions(&handle);
        self.cache.borrow_mut().insert(module_id, solutions.dupe());
        solutions
    }

    /// The id of `class`, which may be defined in another module. The class's module is looked up
    /// as the current module imports it, which can be a copy checked in the current module's
    /// Python environment.
    pub(crate) fn class_id(&self, class: &Class) -> ClassId {
        let handle = self
            .transaction
            .imported_handle(&self.current_handle, class.module_key());
        let metadata = self
            .transaction
            .get_bindings_metadata(&handle)
            .expect("the module of a class that Pysa exports is loaded");
        ClassId::from_class(class, &metadata)
    }

    /// Look up cached pysa solutions by ModuleId. The module must have been
    /// previously resolved via `resolve_pysa_solutions`.
    pub(crate) fn get_cached_solutions(&self, module_id: ModuleId) -> Arc<PysaSolutions> {
        self.cache
            .borrow()
            .get(&module_id)
            .expect("PysaSolutions must be resolved before lookup by ModuleId")
            .clone()
    }

    pub(crate) fn with_solver<R: Sized>(
        &self,
        label: &'static str,
        f: impl FnOnce(AnswersSolver<TransactionHandle>) -> R,
    ) -> Option<R> {
        self.transaction
            .ad_hoc_solve(&self.current_handle, label, f)
    }

    pub(crate) fn find_definition(
        &self,
        position: TextSize,
        preference: FindPreference,
    ) -> Vec<FindDefinitionItemWithDocstring> {
        self.transaction
            .find_definition(&self.current_handle, position, preference)
            .map(Vec1::into_vec)
            .unwrap_or_default()
    }

    /// The definition of the name use `name` in the current module, by `walk`, a walk over the
    /// module's bindings.
    pub(crate) fn find_definition_for_name_use(
        &self,
        walk: &mut UseDefWalk<'_>,
        name: &Identifier,
        preference: FindPreference,
    ) -> Option<FindDefinitionItemWithDocstring> {
        self.transaction
            .find_definition_for_name_use_with_walk(walk, &self.current_handle, name, preference)
            .unwrap_or(None)
    }

    pub(crate) fn find_definition_for_attribute(
        &self,
        base_range: TextRange,
        name: &Name,
        preference: FindPreference,
    ) -> Vec<FindDefinitionItemWithDocstring> {
        self.transaction
            .find_definition_for_attribute(&self.current_handle, base_range, name, preference)
            .map(Vec1::into_vec)
            .unwrap_or_default()
    }

    pub(crate) fn current_module_solutions(&self) -> &PysaSolutions {
        &self.current_module_solutions
    }

    pub(crate) fn module_ids(&self) -> &ModuleIds {
        self.module_ids
    }

    pub(crate) fn type_env(&self) -> &TransactionTypeEnv<'a> {
        &self.type_env
    }

    #[cfg(test)]
    pub(crate) fn transaction_for_tests(&self) -> &Transaction<'_> {
        self.transaction
    }
}

/// Pyrefly information about a single module.
///
/// This is available when building `PysaSolutions`, which includes all the
/// information we will need about a module.
#[derive(Clone, Dupe)]
pub(crate) struct ModuleAnswersContext {
    pub(crate) module_id: ModuleId,
    pub(crate) module_info: Module,
    pub(crate) stdlib: Arc<Stdlib>,
    pub(crate) ast: Arc<ModModule>,
    pub(crate) answers: Arc<Answers>,
}

impl ModuleAnswersContext {
    pub(crate) fn bindings(&self) -> &Bindings {
        self.answers.bindings()
    }

    /// The id of `class`, which this module defines.
    pub(crate) fn class_id(&self, class: &Class) -> ClassId {
        ClassId::from_class(class, self.bindings().metadata())
    }

    /// The position of the function with `def_index`, which this module defines.
    pub(crate) fn func_def_position(&self, def_index: FuncDefIndex) -> FuncDefPosition {
        let position = self
            .bindings()
            .metadata()
            .function_position(def_index)
            .expect("the binding records every function of its module");
        FuncDefPosition(position as u32)
    }

    pub(crate) fn undecorated_function(
        &self,
        idx: Idx<KeyDecoratedFunction>,
    ) -> &UndecoratedFunction {
        let binding = self.bindings().get(idx);
        self.answers
            .get_idx(binding.undecorated_idx)
            .expect("undecorated function must be solved before building Pysa solutions")
    }
}

/// Pyrefly information about a module.
///
/// This includes the `resolver` which allows access to cross-module information.
pub(crate) struct ModuleContext<'a> {
    pub(crate) answers_context: ModuleAnswersContext,
    pub(crate) resolver: &'a PysaResolver<'a>,
}

impl ModuleAnswersContext {
    pub(crate) fn create(
        handle: Handle,
        transaction: &Transaction,
        module_ids: &ModuleIds,
    ) -> ModuleAnswersContext {
        let answers = transaction
            .get_answers(&handle)
            .expect("answers should be available for handle");
        let stdlib = transaction.get_stdlib(&handle);
        let ast = transaction
            .get_ast(&handle)
            .expect("AST should be available for handle");
        let module_info = transaction
            .get_module_info(&handle)
            .expect("module info should be available for handle");
        let module_id = module_ids.get_from_handle(&handle);
        ModuleAnswersContext {
            module_id,
            module_info,
            stdlib,
            ast,
            answers,
        }
    }
}

impl ModuleContext<'_> {
    /// Convenience accessor for module_ids.
    pub(crate) fn module_ids(&self) -> &ModuleIds {
        self.resolver.module_ids()
    }

    /// The id of `class`, which may be defined in another module.
    pub(crate) fn class_id(&self, class: &Class) -> ClassId {
        self.resolver.class_id(class)
    }
}

impl<'a, T: DisplayWith<ModuleContext<'a>>> DisplayWith<ModuleContext<'a>> for Option<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, context: &ModuleContext<'a>) -> fmt::Result {
        match self {
            Some(value) => pyrefly_util::display::DisplayWith::fmt(&value, f, context),
            None => write!(f, "Option::None"),
        }
    }
}

impl DisplayWith<ModuleContext<'_>> for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, context: &ModuleContext) -> fmt::Result {
        pyrefly_util::display::DisplayWith::fmt(&self, f, &context.answers_context.module_info)
    }
}

impl DisplayWith<ModuleContext<'_>> for AnyNodeRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, context: &ModuleContext) -> fmt::Result {
        pyrefly_util::display::DisplayWith::fmt(&self, f, &context.answers_context.module_info)
    }
}

impl DisplayWith<ModuleContext<'_>> for Arguments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, context: &ModuleContext) -> fmt::Result {
        pyrefly_util::display::DisplayWith::fmt(&self, f, &context.answers_context.module_info)
    }
}

impl DisplayWith<ModuleContext<'_>> for Decorator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>, context: &ModuleContext) -> fmt::Result {
        pyrefly_util::display::DisplayWith::fmt(&self, f, &context.answers_context.module_info)
    }
}
