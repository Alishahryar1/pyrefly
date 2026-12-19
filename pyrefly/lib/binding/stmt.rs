/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::mem;

use dupe::Dupe;
use pyrefly_config::error_kind::ErrorKind;
use pyrefly_graph::index::Idx;
use pyrefly_python::ast::Ast;
use pyrefly_python::keywords::is_reserved_keyword;
use pyrefly_python::module_name::ModuleName;
use pyrefly_python::nesting_context::NestingContext;
use pyrefly_python::qname::QName;
use pyrefly_python::short_identifier::ShortIdentifier;
use pyrefly_python::sys_info::SysInfo;
use pyrefly_types::alias::resolve_typeshed_alias;
use pyrefly_types::declaration::DeclarationId;
use pyrefly_types::declaration::DeclarationKind;
use pyrefly_types::declaration::DeclarationRow;
use pyrefly_types::facet::UnresolvedFacetKind;
use pyrefly_types::quantified::QuantifiedAnchor;
use pyrefly_types::quantified::QuantifiedKind;
use pyrefly_types::quantified::TParamDecl;
use pyrefly_types::quantified::TParamOwner;
use pyrefly_types::special_form::SpecialForm;
use pyrefly_types::type_var::RestrictionKind;
use pyrefly_types::types::AnyStyle;
use ruff_python_ast::Arguments;
use ruff_python_ast::AtomicNodeIndex;
use ruff_python_ast::BoolOp;
use ruff_python_ast::Comprehension;
use ruff_python_ast::ExceptHandler;
use ruff_python_ast::Expr;
use ruff_python_ast::ExprCall;
use ruff_python_ast::ExprContext;
use ruff_python_ast::ExprList;
use ruff_python_ast::ExprName;
use ruff_python_ast::ExprNumberLiteral;
use ruff_python_ast::ExprSet;
use ruff_python_ast::ExprStarred;
use ruff_python_ast::ExprTuple;
use ruff_python_ast::ExprUnaryOp;
use ruff_python_ast::Identifier;
use ruff_python_ast::Parameters;
use ruff_python_ast::Pattern;
use ruff_python_ast::Stmt;
use ruff_python_ast::StmtAssign;
use ruff_python_ast::StmtFor;
use ruff_python_ast::StmtImportFrom;
use ruff_python_ast::StmtReturn;
use ruff_python_ast::StmtWhile;
use ruff_python_ast::UnaryOp;
use ruff_python_ast::name::Name;
use ruff_python_ast::visitor::Visitor;
use ruff_python_ast::visitor::walk_except_handler;
use ruff_python_ast::visitor::walk_expr;
use ruff_python_ast::visitor::walk_pattern;
use ruff_python_ast::visitor::walk_stmt;
use ruff_text_size::Ranged;
use ruff_text_size::TextRange;
use ruff_text_size::TextSize;
use starlark_map::small_map::SmallMap;
use starlark_map::small_set::SmallSet;
use starlark_map::unordered_map::UnorderedMap;

use crate::binding::binding::AnnAssignHasValue;
use crate::binding::binding::AnnotationTarget;
use crate::binding::binding::Binding;
use crate::binding::binding::BindingAnnotation;
use crate::binding::binding::BindingExpect;
use crate::binding::binding::BindingSentinelName;
use crate::binding::binding::BindingTParamDefault;
use crate::binding::binding::BindingTParamRestriction;
use crate::binding::binding::BindingTParamVariance;
use crate::binding::binding::BindingTypeAlias;
use crate::binding::binding::BranchEnd;
use crate::binding::binding::BranchSuite;
use crate::binding::binding::BranchTest;
use crate::binding::binding::ExceptClauseCatches;
use crate::binding::binding::ExhaustiveBinding;
use crate::binding::binding::ExhaustivenessKind;
use crate::binding::binding::ExprOrBinding;
use crate::binding::binding::GateCondition;
use crate::binding::binding::ImportAlias;
use crate::binding::binding::ImportBinding;
use crate::binding::binding::ImportFallback;
use crate::binding::binding::IsAsync;
use crate::binding::binding::Key;
use crate::binding::binding::KeyAnnotation;
use crate::binding::binding::KeyExpect;
use crate::binding::binding::KeySentinelName;
use crate::binding::binding::KeyTParamDefault;
use crate::binding::binding::KeyTParamRestriction;
use crate::binding::binding::KeyTParamVariance;
use crate::binding::binding::KeyTypeAlias;
use crate::binding::binding::LegacyTypeParamsSignature;
use crate::binding::binding::LinkedKey;
use crate::binding::binding::ManagerExits;
use crate::binding::binding::ModuleDiagnostic;
use crate::binding::binding::NNModuleRegistrationKind;
use crate::binding::binding::NarrowUseLocation;
use crate::binding::binding::RaisedException;
use crate::binding::binding::SuppressedException;
use crate::binding::binding::TParamRestrictionSyntax;
use crate::binding::binding::TypeAliasBinding;
use crate::binding::binding::TypeAliasParams;
use crate::binding::bindings::BindingsBuilder;
use crate::binding::bindings::CurrentIdx;
use crate::binding::expr::Evaluation;
use crate::binding::expr::StaticUsage;
use crate::binding::expr::TypeExpressionContext;
use crate::binding::expr::Usage;
use crate::binding::narrow::AtomicNarrowOp;
use crate::binding::narrow::NarrowOp;
use crate::binding::narrow::NarrowOps;
use crate::binding::narrow::identifier_and_chain_prefix_for_expr;
use crate::binding::polars::polars_column_mutation;
use crate::binding::raises::Op;
use crate::binding::raises::Raise;
use crate::binding::raises::condition_raises;
use crate::binding::raises::iteration_cannot_raise;
use crate::binding::raises::pattern_may_raise;
use crate::binding::raises::raise_flags;
use crate::binding::scope::FinallyWrites;
use crate::binding::scope::FlowStyle;
use crate::binding::scope::LoopExit;
use crate::binding::scope::Retest;
use crate::binding::scope::Scope;
use crate::binding::scope::SelfAttrAssignTarget;
use crate::binding::scope::TerminationKind;
use crate::binding::scope::TestPath;
use crate::binding::target::Store;
use crate::export::definitions::Definitions;
use crate::export::definitions::MutableCaptureKind;
use crate::export::special::SpecialExport;
use crate::state::loader::FindingOrError;

/// The exception classes that the `builtins` module defines, so that trying an `except` clause
/// that names them cannot raise. Some exist only in some versions or on some platforms, which
/// `Scopes::is_builtins_name` checks.
const BUILTIN_EXCEPTIONS: &[&str] = &[
    "ArithmeticError",
    "AssertionError",
    "AttributeError",
    "BaseException",
    "BaseExceptionGroup",
    "BlockingIOError",
    "BrokenPipeError",
    "BufferError",
    "BytesWarning",
    "ChildProcessError",
    "ConnectionAbortedError",
    "ConnectionError",
    "ConnectionRefusedError",
    "ConnectionResetError",
    "DeprecationWarning",
    "EOFError",
    "EncodingWarning",
    "EnvironmentError",
    "Exception",
    "ExceptionGroup",
    "FileExistsError",
    "FileNotFoundError",
    "FloatingPointError",
    "FutureWarning",
    "GeneratorExit",
    "IOError",
    "ImportError",
    "ImportWarning",
    "IndentationError",
    "IndexError",
    "InterruptedError",
    "IsADirectoryError",
    "KeyError",
    "KeyboardInterrupt",
    "LookupError",
    "MemoryError",
    "ModuleNotFoundError",
    "NameError",
    "NotADirectoryError",
    "NotImplementedError",
    "OSError",
    "OverflowError",
    "PendingDeprecationWarning",
    "PermissionError",
    "ProcessLookupError",
    "PythonFinalizationError",
    "RecursionError",
    "ReferenceError",
    "ResourceWarning",
    "RuntimeError",
    "RuntimeWarning",
    "StopAsyncIteration",
    "StopIteration",
    "SyntaxError",
    "SyntaxWarning",
    "SystemError",
    "SystemExit",
    "TabError",
    "TimeoutError",
    "TypeError",
    "UnboundLocalError",
    "UnicodeDecodeError",
    "UnicodeEncodeError",
    "UnicodeError",
    "UnicodeTranslateError",
    "UnicodeWarning",
    "UserWarning",
    "ValueError",
    "Warning",
    "WindowsError",
    "ZeroDivisionError",
];

/// Special import function names. These are runtime functions that dynamically import
/// thrift types or other Python modules. We recognize them so we can synthesize
/// equivalent import bindings for type checking.
const SPECIAL_IMPORT_FUNCTIONS: &[&str] = &[
    "import_thrift",
    "importThrift",
    "import_python",
    "importPython",
];

/// Returns true if the given name is a special import function.
pub(crate) fn is_special_import_function(name: &str) -> bool {
    SPECIAL_IMPORT_FUNCTIONS.contains(&name)
}

/// The module that the path argument of a special import call names. This is the configerator
/// compiler's Python-safe name for the file, which configs spell in import statements and stubs
/// are laid out under: `/` and `.` both separate components, and a keyword component gets a
/// trailing underscore. A Thrift path also maps `-` to `_`, e.g. `"a/if/b-c.thrift.python"`
/// names `a.if_.b_c.thrift.python`. Other paths keep their hyphens, because the finder locates
/// those files by their real names and unescapes only keywords.
pub(crate) fn special_import_module(path: &str) -> ModuleName {
    let file_name = path
        .rsplit_once('/')
        .map_or(path, |(_, file_name)| file_name);
    let is_thrift = file_name.split('.').skip(1).any(|ext| ext == "thrift");
    let components: Vec<String> = path
        .split(['/', '.'])
        .map(|component| {
            let component = if is_thrift {
                component.replace('-', "_")
            } else {
                component.to_owned()
            };
            if is_reserved_keyword(&component) {
                format!("{component}_")
            } else {
                component
            }
        })
        .collect();
    ModuleName::from_string(components.join("."))
}

/// What the second argument of a special import call asks for.
pub(crate) enum SpecialImportForm<'a> {
    /// `"*"`, `""`, or no second argument: `from <module> import *`.
    Wildcard,
    /// A string: `import <module> as <alias>`.
    Alias(&'a str),
    /// A list of strings: `from <module> import <name>, ...`. Each name is paired
    /// with the range of the list element that spells it, so the two phases agree
    /// on a distinct definition site per name.
    Symbols(Vec<(&'a str, TextRange)>),
}

/// Classify a special import call from its arguments. `args[0]` is the module path and
/// is not inspected here.
pub(crate) fn special_import_form(args: &[Expr]) -> SpecialImportForm<'_> {
    match args.get(1) {
        Some(Expr::StringLiteral(lit)) => {
            let s = lit.value.to_str();
            if s == "*" || s.is_empty() {
                SpecialImportForm::Wildcard
            } else {
                SpecialImportForm::Alias(s)
            }
        }
        Some(Expr::List(list)) => SpecialImportForm::Symbols(
            list.elts
                .iter()
                .filter_map(|elt| match elt {
                    Expr::StringLiteral(lit) => Some((lit.value.to_str(), lit.range)),
                    _ => None,
                })
                .collect(),
        ),
        _ => SpecialImportForm::Wildcard,
    }
}

fn special_type_var_kind(special: SpecialExport) -> Option<QuantifiedKind> {
    match special {
        SpecialExport::TypeVar => Some(QuantifiedKind::TypeVar),
        SpecialExport::IntVar => Some(QuantifiedKind::IntVar),
        _ => None,
    }
}

/// Returns true if the module name represents a directory import
/// (`__files__` or `__recursefiles__`).
fn is_directory_import(module_name: ModuleName) -> bool {
    let s = module_name.as_str();
    s.ends_with(".__files__") || s.ends_with(".__recursefiles__")
}

/// Whether evaluating this expression could raise.
///
/// Reading a name or a literal cannot, while a call, attribute access, or subscript can. This is
/// an approximation in both directions, because settling it needs types that binding does not
/// have: an unbound name raises `NameError`, and testing the truthiness of any value invokes
/// `__bool__`. Both of those are answered `false` here, so the approximation is not free — it can
/// leave a suppressible exception unrecorded, and so report live code as unreachable. It is
/// nonetheless the answer the surrounding tests pin, because recording every name read would make
/// a plain `if flag: return` suppressible and cost the narrowing that callers depend on.
fn expr_may_raise(x: &Expr) -> bool {
    !matches!(
        x,
        Expr::Name(_)
            | Expr::NumberLiteral(_)
            | Expr::StringLiteral(_)
            | Expr::BytesLiteral(_)
            | Expr::BooleanLiteral(_)
            | Expr::NoneLiteral(_)
            | Expr::EllipsisLiteral(_)
    )
}

/// The names each loop mentions anywhere in its code (its body and `else`, and for a `while`
/// loop its test): the names it may use or change at its head (see
/// `BindingsBuilder::setup_loop`). One walk of the outermost loop finds them for every loop it
/// contains, each loop's names joining those of the loop enclosing it.
///
/// The walk goes into nested scopes too. Lambdas, comprehensions and class bodies read the
/// enclosing flow when they are bound, and a nested function's captures start from the enclosing
/// flow at its definition, so their reads must be mentioned: `carried_phis` relies on every read
/// in the loop's code going through a key. Names bound inside nested scopes (parameters, locals,
/// comprehension targets, class-level names) are collected as well, which only gives a name of
/// the enclosing scope with the same name an eager key that collapses to a `Forward`. A walrus
/// target in a comprehension binds in the enclosing scope, so it is a real write.
pub(crate) struct LoopMentions {
    sys_info: SysInfo,
    /// The names of the loops being walked, innermost last.
    open: Vec<OpenLoop>,
    /// The names of the loops walked, by loop range.
    walked: UnorderedMap<TextRange, LoopNames>,
    /// How many function, class and lambda bodies the walk is in. A binding or a deletion binds or
    /// unbinds a name of the innermost of them, so it counts only for the loops in that body.
    nested_scopes: usize,
    /// How many comprehensions the walk is in, in the innermost of those bodies or the loop's
    /// own scope.
    comprehensions: usize,
    /// How many pieces of code that the binder skips because of the configuration the walk is in
    /// (see `LoopNames::bound`), whose bindings and deletions do not count.
    ruled_out: usize,
}

/// The names a loop mentions (see `LoopMentions`).
#[derive(Default)]
pub(crate) struct LoopNames {
    pub(crate) mentioned: SmallSet<Name>,
    /// The names that the loop's test or body binds in the loop's own scope: the targets of
    /// assignments, `for` and `with` statements and walruses, and the names of definitions,
    /// imports, `except` clauses and capture patterns, outside the code that never runs under the
    /// configuration, which the binder skips or binds on paths that it does not reach: the suite
    /// of an `if` clause whose test the configuration makes false, the clauses after one whose
    /// test it makes true, the operands of a boolean operation after one whose value it makes
    /// decide the operation, and the branch of a conditional expression that it rules out. The
    /// test of a clause that it rules out still runs. Only such a name may be set on a back edge
    /// to the loop's head, while the path entering the loop left it unset.
    pub(crate) bound: SmallSet<Name>,
    /// The names that the loop's test or body deletes in the loop's own scope, with `del` or as
    /// the name of an `except` clause, which Python deletes when the clause ends, outside the code
    /// that never runs under the configuration (see `bound`). A deletion may reach the loop's back
    /// edge, so such a name may be unset at the loop's head.
    pub(crate) deleted: SmallSet<Name>,
}

/// A loop being walked (see `LoopMentions`).
struct OpenLoop {
    names: LoopNames,
    /// How many function, class and lambda bodies the loop is in.
    nested_scopes: usize,
}

impl LoopMentions {
    pub(crate) fn new(sys_info: SysInfo) -> Self {
        Self {
            sys_info,
            open: Vec::new(),
            walked: UnorderedMap::new(),
            nested_scopes: 0,
            comprehensions: 0,
            ruled_out: 0,
        }
    }

    /// Walk the code of a loop: `body` (its test and body), and then its `else` clause, which runs
    /// once the loop is over, so what it binds does not reach the loop's head.
    fn walk_loop(
        &mut self,
        range: TextRange,
        body: impl FnOnce(&mut Self),
        orelse: impl FnOnce(&mut Self),
    ) {
        let mut names = self.within(body);
        names.mentioned.extend(self.within(orelse).mentioned);
        self.walked.insert(range, names);
    }

    /// The names that `walk` finds, which join those of the loop enclosing it: all the names it
    /// mentions, and the names it binds and deletes if it is in the same scope.
    fn within(&mut self, walk: impl FnOnce(&mut Self)) -> LoopNames {
        self.open.push(OpenLoop {
            names: LoopNames::default(),
            nested_scopes: self.nested_scopes,
        });
        walk(self);
        let open = self.open.pop().unwrap();
        if let Some(enclosing) = self.open.last_mut() {
            enclosing
                .names
                .mentioned
                .extend(open.names.mentioned.iter().cloned());
            if enclosing.nested_scopes == open.nested_scopes {
                enclosing
                    .names
                    .bound
                    .extend(open.names.bound.iter().cloned());
                enclosing
                    .names
                    .deleted
                    .extend(open.names.deleted.iter().cloned());
            }
        }
        open.names
    }

    /// Record a binding of `name` in the scope that the walk is in. The loop mentions every name
    /// that it binds, as it does every name that an expression in it names, also one bound by a
    /// `def`, a `class`, an `import` or a match capture.
    fn bind(&mut self, name: &Name) {
        let Some(open) = self.open.last_mut() else {
            return;
        };
        open.names.mentioned.insert(name.clone());
        if self.ruled_out == 0 && open.nested_scopes == self.nested_scopes {
            open.names.bound.insert(name.clone());
        }
    }

    /// Record a deletion of `name` in the scope that the walk is in.
    fn delete(&mut self, name: &Name) {
        if self.ruled_out == 0
            && let Some(open) = self.open.last_mut()
            && open.nested_scopes == self.nested_scopes
        {
            open.names.deleted.insert(name.clone());
        }
    }

    /// Walk code that the binder skips if `ruled_out` (see `LoopNames::bound`).
    fn ruled_out_if(&mut self, ruled_out: bool, walk: impl FnOnce(&mut Self)) {
        self.ruled_out += usize::from(ruled_out);
        walk(self);
        self.ruled_out -= usize::from(ruled_out);
    }

    /// Walk the body of a function, a class or a lambda, which is a scope of its own.
    fn nested(&mut self, walk: impl FnOnce(&mut Self)) {
        self.nested_scopes += 1;
        walk(self);
        self.nested_scopes -= 1;
    }

    /// Walk a comprehension, whose first iterable the enclosing scope evaluates, and whose
    /// targets, tests and other iterables are in its own scope, with its `elements`.
    fn comprehension(&mut self, generators: &[Comprehension], elements: impl FnOnce(&mut Self)) {
        if let Some(first) = generators.first() {
            self.visit_expr(&first.iter);
        }
        self.comprehensions += 1;
        for (i, generator) in generators.iter().enumerate() {
            if i > 0 {
                self.visit_expr(&generator.iter);
            }
            self.visit_expr(&generator.target);
            for test in &generator.ifs {
                self.visit_expr(test);
            }
        }
        elements(self);
        self.comprehensions -= 1;
    }

    /// The names the loop `range` mentions, walking `walk_loop` for it unless the walk of an
    /// enclosing loop already found them.
    pub(crate) fn take(&mut self, range: TextRange, walk: impl FnOnce(&mut Self)) -> LoopNames {
        if let Some(names) = self.walked.remove(&range) {
            return names;
        }
        walk(self);
        self.walked
            .remove(&range)
            .expect("walking a loop finds its names")
    }

    fn walk_for(&mut self, x: &StmtFor) {
        // The header's names count for the enclosing loops, whose code contains it, but not for
        // this loop. The iterable is evaluated once, before the first iteration, so no iteration
        // changes what it reads. The targets are rebound at the start of every iteration, so
        // they need no loop-head phi: the binder binds them, with every read in the header, in
        // the flow entering the loop, before `setup_loop` opens it, and `setup_loop` leaves them
        // out of its phis.
        self.visit_expr(&x.target);
        self.visit_expr(&x.iter);
        self.walk_loop(
            x.range,
            |this| this.visit_body(&x.body),
            |this| this.visit_body(&x.orelse),
        );
    }

    fn walk_while(&mut self, x: &StmtWhile) {
        // The binder skips the body of a loop whose test the configuration makes false, as it
        // does the suite of such an `if` clause. The test and the `else` clause still run.
        let ruled_out = self.sys_info.evaluate_bool(&x.test) == Some(false);
        self.walk_loop(
            x.range,
            |this| {
                this.visit_expr(&x.test);
                this.ruled_out_if(ruled_out, |walk| walk.visit_body(&x.body));
            },
            |this| this.visit_body(&x.orelse),
        );
    }
}

impl<'a> Visitor<'a> for LoopMentions {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::For(x) => self.walk_for(x),
            Stmt::While(x) => self.walk_while(x),
            Stmt::FunctionDef(x) => {
                self.bind(&x.name.id);
                for decorator in &x.decorator_list {
                    self.visit_decorator(decorator);
                }
                if let Some(type_params) = &x.type_params {
                    self.visit_type_params(type_params);
                }
                self.visit_parameters(&x.parameters);
                if let Some(returns) = &x.returns {
                    self.visit_annotation(returns);
                }
                self.nested(|this| this.visit_body(&x.body));
            }
            Stmt::ClassDef(x) => {
                self.bind(&x.name.id);
                for decorator in &x.decorator_list {
                    self.visit_decorator(decorator);
                }
                if let Some(type_params) = &x.type_params {
                    self.visit_type_params(type_params);
                }
                if let Some(arguments) = &x.arguments {
                    self.visit_arguments(arguments);
                }
                self.nested(|this| this.visit_body(&x.body));
            }
            // `import a.b` binds `a`.
            Stmt::Import(x) => {
                for alias in &x.names {
                    match &alias.asname {
                        Some(asname) => self.bind(&asname.id),
                        None => self.bind(&Name::new(
                            alias
                                .name
                                .split_once('.')
                                .map_or(alias.name.as_str(), |(first, _)| first),
                        )),
                    }
                }
            }
            // A star import binds names that the walk cannot see, and only at a module's top
            // level.
            Stmt::ImportFrom(x) => {
                for alias in &x.names {
                    if alias.name.as_str() != "*" {
                        self.bind(&alias.asname.as_ref().unwrap_or(&alias.name).id);
                    }
                }
            }
            // A special import call binds the names that its arguments ask for, as the binder binds
            // them (see `handle_special_import_call`). A wildcard binds names that the walk cannot
            // see, as a star import does.
            Stmt::Expr(x) => {
                if let Expr::Call(ExprCall {
                    func, arguments, ..
                }) = &*x.value
                    && let Expr::Name(func_name) = &**func
                    && is_special_import_function(&func_name.id)
                    && arguments.keywords.is_empty()
                    && let Some(Expr::StringLiteral(_)) = arguments.args.first()
                {
                    match special_import_form(&arguments.args) {
                        SpecialImportForm::Wildcard => {}
                        SpecialImportForm::Alias(alias) => self.bind(&Name::new(alias)),
                        SpecialImportForm::Symbols(symbols) => {
                            for (symbol, _) in symbols {
                                self.bind(&Name::new(symbol));
                            }
                        }
                    }
                }
                walk_stmt(self, stmt);
            }
            // An annotation alone binds no value.
            Stmt::AnnAssign(x) if x.value.is_none() => {
                self.visit_annotation(&x.annotation);
                match &*x.target {
                    Expr::Name(name) => {
                        if let Some(open) = self.open.last_mut() {
                            open.names.mentioned.insert(name.id.clone());
                        }
                    }
                    target => self.visit_expr(target),
                }
            }
            Stmt::If(x) => {
                // The binder binds each test up to the first one that this configuration makes
                // true, after which no clause is reached, and the suite of each of those clauses
                // whose test it does not make false.
                let mut reached = true;
                for (_, test, body) in Ast::if_branches(x) {
                    let value = if reached {
                        test.map_or(Some(true), |test| self.sys_info.evaluate_bool(test))
                    } else {
                        Some(false)
                    };
                    if let Some(test) = test {
                        self.ruled_out_if(!reached, |walk| walk.visit_expr(test));
                    }
                    self.ruled_out_if(value == Some(false), |walk| walk.visit_body(body));
                    reached &= value != Some(true);
                }
            }
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Name(name) => {
                if let Some(open) = self.open.last_mut() {
                    open.names.mentioned.insert(name.id.clone());
                }
                match name.ctx {
                    ExprContext::Store if self.comprehensions == 0 => self.bind(&name.id),
                    ExprContext::Del => self.delete(&name.id),
                    _ => {}
                }
            }
            // A walrus in a comprehension binds in the scope that contains the comprehension.
            Expr::Named(x) => {
                if let Expr::Name(target) = &*x.target {
                    self.bind(&target.id);
                }
            }
            Expr::Lambda(x) => {
                if let Some(parameters) = &x.parameters {
                    self.visit_parameters(parameters);
                }
                self.nested(|this| this.visit_expr(&x.body));
                return;
            }
            Expr::ListComp(x) => {
                self.comprehension(&x.generators, |this| this.visit_expr(&x.elt));
                return;
            }
            Expr::SetComp(x) => {
                self.comprehension(&x.generators, |this| this.visit_expr(&x.elt));
                return;
            }
            Expr::Generator(x) => {
                self.comprehension(&x.generators, |this| this.visit_expr(&x.elt));
                return;
            }
            Expr::DictComp(x) => {
                self.comprehension(&x.generators, |this| {
                    if let Some(key) = &x.key {
                        this.visit_expr(key);
                    }
                    this.visit_expr(&x.value);
                });
                return;
            }
            // The binder binds the operands after one whose value decides the operation on a path
            // that it does not reach (see `bind_bool_op_operands`).
            Expr::BoolOp(x) => {
                let deciding = match x.op {
                    BoolOp::And => Some(false),
                    BoolOp::Or => Some(true),
                };
                let mut decided = false;
                for value in &x.values {
                    self.ruled_out_if(decided, |walk| walk.visit_expr(value));
                    decided |= self.sys_info.evaluate_bool(value) == deciding;
                }
                return;
            }
            Expr::If(x) => {
                self.visit_expr(&x.test);
                let value = self.sys_info.evaluate_bool_with_sys_info(&x.test);
                self.ruled_out_if(value == Some(false), |walk| walk.visit_expr(&x.body));
                self.ruled_out_if(value == Some(true), |walk| walk.visit_expr(&x.orelse));
                return;
            }
            _ => {}
        }
        walk_expr(self, expr);
    }

    fn visit_except_handler(&mut self, handler: &'a ExceptHandler) {
        let ExceptHandler::ExceptHandler(x) = handler;
        if let Some(name) = &x.name {
            if let Some(open) = self.open.last_mut() {
                open.names.mentioned.insert(name.id.clone());
            }
            // Python deletes the name when the clause ends.
            self.bind(&name.id);
            self.delete(&name.id);
        }
        walk_except_handler(self, handler);
    }

    fn visit_pattern(&mut self, pattern: &'a Pattern) {
        if let Some(name) = pattern.capture_name() {
            self.bind(&name.id);
        }
        walk_pattern(self, pattern);
    }
}

/// Attribute/subscript write targets exclude a root even on a discarded body path.
/// An unidentified write root conservatively prevents narrow repair in this with.
#[derive(Default)]
struct WithFacetRoots {
    names: SmallSet<Name>,
    unknown: bool,
}

impl<'a> Visitor<'a> for WithFacetRoots {
    fn visit_expr(&mut self, expr: &'a Expr) {
        let is_write = match expr {
            Expr::Attribute(attr) => matches!(attr.ctx, ExprContext::Store | ExprContext::Del),
            Expr::Subscript(subscript) => {
                matches!(subscript.ctx, ExprContext::Store | ExprContext::Del)
            }
            _ => false,
        };
        if is_write {
            if let Some((root, _)) = identifier_and_chain_prefix_for_expr(expr) {
                self.names.insert(root.id);
            } else {
                self.unknown = true;
            }
        }
        walk_expr(self, expr);
    }
}

/// The names that walrus operators in a block bind in its scope, in every position where an
/// expression is evaluated, a test that runs on some paths only included. The body of a nested
/// function, class or lambda binds them in its own scope, but its decorators, defaults and bases
/// are evaluated in the block's, and so are its annotations when the module evaluates them eagerly.
struct WalrusTargets {
    names: SmallSet<Name>,
    eager_annotations: bool,
}

impl WalrusTargets {
    fn new(eager_annotations: bool) -> Self {
        Self {
            names: SmallSet::new(),
            eager_annotations,
        }
    }

    fn visit_annotation(&mut self, annotation: &Expr) {
        if self.eager_annotations {
            self.visit_expr(annotation);
        }
    }

    fn visit_parameters(&mut self, parameters: &Parameters) {
        for param in parameters.iter_non_variadic_params() {
            if let Some(default) = &param.default {
                self.visit_expr(default);
            }
        }
        for annotation in parameters.iter().filter_map(|param| param.annotation()) {
            self.visit_annotation(annotation);
        }
    }
}

impl<'a> Visitor<'a> for WalrusTargets {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(x) => {
                for decorator in &x.decorator_list {
                    self.visit_expr(&decorator.expression);
                }
                self.visit_parameters(&x.parameters);
                if let Some(returns) = &x.returns {
                    self.visit_annotation(returns);
                }
            }
            Stmt::ClassDef(x) => {
                for decorator in &x.decorator_list {
                    self.visit_expr(&decorator.expression);
                }
                if let Some(arguments) = &x.arguments {
                    self.visit_arguments(arguments);
                }
            }
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Lambda(lambda) => {
                if let Some(parameters) = &lambda.parameters {
                    for default in parameters
                        .iter_non_variadic_params()
                        .filter_map(|param| param.default.as_deref())
                    {
                        self.visit_expr(default);
                    }
                }
            }
            Expr::Named(named) => {
                if let Expr::Name(name) = &*named.target {
                    self.names.insert(name.id.clone());
                }
                walk_expr(self, expr);
            }
            _ => walk_expr(self, expr),
        }
    }
}

/// The attributes and items assigned through each name, as in [`FinallyWrites::facets`].
#[derive(Default)]
struct FacetWrites(SmallMap<Name, Option<SmallSet<Name>>>);

impl<'a> Visitor<'a> for FacetWrites {
    fn visit_expr(&mut self, expr: &'a Expr) {
        let is_write = match expr {
            Expr::Attribute(attr) => matches!(attr.ctx, ExprContext::Store | ExprContext::Del),
            Expr::Subscript(subscript) => {
                matches!(subscript.ctx, ExprContext::Store | ExprContext::Del)
            }
            _ => false,
        };
        // A write with no root name narrows nothing, so it has nothing to forget.
        if is_write && let Some((root, chain)) = identifier_and_chain_prefix_for_expr(expr) {
            let attributes = self
                .0
                .entry(root.id)
                .or_insert_with(|| Some(SmallSet::new()));
            match (attributes.as_mut(), chain.first()) {
                (Some(names), Some(UnresolvedFacetKind::Attribute(name))) => {
                    names.insert(name.clone());
                }
                _ => *attributes = None,
            }
        }
        walk_expr(self, expr);
    }
}

/// The message of an assertion, by when it is evaluated.
enum AssertMessage {
    /// `assert test, msg`: only where the test is false.
    OnFailure(Expr),
    /// `prod_assert(test, msg)`: an argument of the call, evaluated before the call whatever the
    /// test found.
    Always(Expr),
}

impl<'a> BindingsBuilder<'a> {
    /// Whether iterating this expression definitely performs at least one iteration.
    ///
    /// Both definite-assignment and reachability rely on this, so it must not over-report:
    /// claiming a loop runs when it may not lets an unbound name through, and marks live
    /// code after the loop as dead.
    fn is_definitely_nonempty_iterable(&self, iter: &Expr) -> bool {
        // At least one element that is not an unpacking, which may contribute nothing.
        let has_a_definite_element =
            |elts: &[Expr]| elts.iter().any(|e| !matches!(e, Expr::Starred(_)));
        match iter {
            // `range(n)` for a positive integer literal `n`. Resolved through
            // `as_special_export` rather than by name, so a shadowed `range` does not count.
            Expr::Call(ExprCall {
                func, arguments, ..
            }) if self.as_special_export(func) == Some(SpecialExport::Range)
                && arguments.keywords.is_empty()
                && let [Expr::NumberLiteral(ExprNumberLiteral { value, .. })] =
                    &*arguments.args
                && let Some(n) = value.as_int().and_then(|i| i.as_i64()) =>
            {
                // Only `range(stop)` is handled. A negative literal parses as a unary
                // operation rather than a number, so it falls through to `false`.
                n > 0
            }
            Expr::List(ExprList { elts, .. })
            | Expr::Tuple(ExprTuple { elts, .. })
            | Expr::Set(ExprSet { elts, .. }) => has_a_definite_element(elts),
            _ => false,
        }
    }

    pub(crate) fn insert_bool_condition(&mut self, link: CurrentIdx, test: Expr) {
        let idx = self.insert_binding(KeyExpect::Bool(test.range()), BindingExpect::Bool(test));
        self.insert_binding_current(link, Binding::UsageLink(LinkedKey::Expect(idx)));
    }

    fn assert(&mut self, assert_range: TextRange, mut test: Expr, msg: Option<AssertMessage>) {
        let test_link = self.declare_current_idx(Key::UsageLink(test.range()));
        let bound = self.bind_test(&mut test, &mut Usage::Condition(test_link.idx()));
        let static_test = self.sys_info.evaluate_bool(&test);
        if let Some(false) = static_test {
            // Cleanup sees the exceptional exit, not the narrowing from a successful assert.
            self.scopes.record_try_exit(true);
        }
        let idx = self.insert_binding(KeyExpect::Bool(test.range()), BindingExpect::Assert(test));
        self.insert_binding_current(test_link, Binding::UsageLink(LinkedKey::Expect(idx)));
        // A message that is an argument of the call is evaluated after the test whatever it
        // found, before the call checks it, so what the message assigns holds on both paths.
        let (bound, msg_on_failure) = match msg {
            Some(AssertMessage::OnFailure(msg_expr)) => (bound, Some(msg_expr)),
            Some(AssertMessage::Always(msg_expr)) => {
                self.write_test_paths_merged(&bound, assert_range);
                let msg_start = self.scopes.checkpoint();
                self.bind_assert_message(msg_expr);
                let assigned = self.scopes.assigned_since(msg_start);
                (self.scopes.without_assigned(bound, &assigned), None)
            }
            None => (bound, None),
        };
        // A message evaluated only on failure is evaluated on the path on which the test is
        // false, and a failing assertion raises there after it, unless the test is statically
        // true. The assertion continues on the path on which the test is true.
        let checkpoint = self.scopes.checkpoint();
        let on_false_path = match msg_on_failure {
            Some(msg_expr) => {
                self.write_test_path(bound.false_path, NarrowUseLocation::Span(msg_expr.range()));
                self.bind_assert_message(msg_expr);
                true
            }
            // Without such a message, the path on which the test is false is written only for
            // the raise point, inside a `try` statement.
            None if static_test != Some(true) && self.scopes.in_raise_region() => {
                self.write_test_path(bound.false_path, NarrowUseLocation::End(assert_range));
                true
            }
            None => false,
        };
        if on_false_path && static_test != Some(true) {
            self.scopes.raise_point(Op::FailingAssert);
        }
        self.scopes.restore(checkpoint);
        self.write_test_path(bound.true_path, NarrowUseLocation::Span(assert_range));
        if let Some(false) = static_test {
            self.scopes
                .mark_flow_termination(TerminationKind::StaticTest);
        }
    }

    fn bind_assert_message(&mut self, mut msg_expr: Expr) {
        let mut msg = self.declare_current_idx(Key::UsageLink(msg_expr.range()));
        self.ensure_expr(&mut msg_expr, msg.usage());
        let idx = self.insert_binding(
            KeyExpect::TypeCheckExpr(msg_expr.range()),
            BindingExpect::TypeCheckExpr(msg_expr),
        );
        self.insert_binding_current(msg, Binding::UsageLink(LinkedKey::Expect(idx)));
    }

    /// Handle a special import function call by synthesizing equivalent import bindings.
    /// `import_thrift("path/to/file.thrift", "*")` becomes `from path.to.file.thrift import *`,
    /// `import_thrift("path/to/file.thrift", "alias")` becomes `import path.to.file.thrift as alias`,
    /// and `import_thrift("path/to/file.thrift", ["A", "B"])` becomes
    /// `from path.to.file.thrift import A, B`.
    ///
    /// `func_name_range` is the range of the function name (e.g. `import_thrift`) in the source.
    /// For the alias case, we use this range to create `Key::Definition` that matches the
    /// definitions phase, which also uses the function name range. The symbol-list case
    /// instead anchors each name at its own list element, so the names get distinct keys.
    fn handle_special_import_call(&mut self, func_name_range: TextRange, args: &mut [Expr]) {
        // The arguments are only read for their string values, so bind them here.
        for arg in args.iter_mut() {
            self.bind_unread_argument(arg);
        }
        // Extract the module path from the first string argument.
        let module_path = match &args[0] {
            Expr::StringLiteral(lit) => lit.value.to_str(),
            _ => return,
        };

        let m = special_import_module(module_path);

        let module_found = matches!(self.lookup.module_exists(m), FindingOrError::Finding(_));

        match special_import_form(args) {
            SpecialImportForm::Wildcard => {
                // Equivalent to `from <module> import *`.
                if module_found && let Some(wildcards) = self.lookup.get_wildcard(m) {
                    for name in wildcards.iter_hashed() {
                        let key = Key::Import(Box::new((name.into_key().clone(), func_name_range)));
                        let val = if self.lookup.export_exists(m, &name) {
                            Binding::synthetic_import(m, name.into_key().clone())
                        } else {
                            Binding::Any(AnyStyle::Error)
                        };
                        let key = self.insert_binding(key, val);
                        self.scopes.register_import_with_star(&Identifier {
                            node_index: AtomicNodeIndex::default(),
                            id: name.into_key().clone(),
                            range: func_name_range,
                        });
                        self.bind_name(
                            name.key(),
                            key,
                            FlowStyle::Import(m, name.into_key().clone()),
                        );
                    }
                }
                // If the module doesn't exist, silently ignore — the thrift/python module
                // may not be available to the type checker.
            }
            SpecialImportForm::Alias(alias_str) => {
                // Equivalent to `import <module> as <alias>`.
                let val = if module_found {
                    Binding::Module(Box::new((m, m.components().into_boxed_slice(), None, None)))
                } else {
                    // Module not found — bind as Any to suppress downstream errors.
                    Binding::Any(AnyStyle::Implicit)
                };
                let alias_ident = Identifier {
                    node_index: AtomicNodeIndex::default(),
                    id: Name::new(alias_str),
                    range: func_name_range,
                };
                self.scopes.register_import(&alias_ident);
                // Must use bind_definition (not Key::Import) to create Key::Definition,
                // matching the definitions phase (export/definitions.rs) which uses
                // DefinitionStyle::Import → StaticStyle::SingleDef → Key::Definition.
                self.bind_definition(&alias_ident, val, FlowStyle::Other);
            }
            SpecialImportForm::Symbols(symbols) => {
                // Equivalent to `from <module> import <name>, ...`.
                for (symbol, range) in symbols {
                    let name = Name::new(symbol);
                    let val = if module_found {
                        Binding::Import(Box::new(ImportBinding {
                            module: m,
                            name: name.clone(),
                            alias: ImportAlias::NoAlias,
                            check_deprecated: Some(range),
                            fallback: Some(self.import_fallback(range, &name, false)),
                        }))
                    } else {
                        Binding::Any(AnyStyle::Implicit)
                    };
                    let ident = Identifier {
                        node_index: AtomicNodeIndex::default(),
                        id: name.clone(),
                        range,
                    };
                    self.scopes.register_import(&ident);
                    self.bind_definition(&ident, val, FlowStyle::Import(m, name));
                }
            }
        }
    }

    fn bind_unimportable_names(&mut self, x: &StmtImportFrom, as_error: bool) {
        let style = if as_error {
            AnyStyle::Error
        } else {
            AnyStyle::Implicit
        };
        for x in &x.names {
            if &x.name != "*" {
                let asname = x.asname.as_ref().unwrap_or(&x.name);
                // We pass None as imported_from, since we are really faking up a local error definition
                self.bind_definition(asname, Binding::Any(style), FlowStyle::Other);
            }
        }
    }

    /// Bind a special assignment where we do not want the usage tracking or placeholder var pinning
    /// used for normal assignments.
    ///
    /// Used for legacy type variables, `_Alias()` assignments in `typing`, and sentinels, which
    /// we redirect to hard-coded alternative bindings.
    fn bind_static_assignment(
        &mut self,
        name: &ExprName,
        make_binding: impl FnOnce(Option<Idx<KeyAnnotation>>) -> Binding,
    ) {
        if Ast::is_synthesized_empty_name(name) {
            return;
        }
        let assigned = self.declare_current_idx(Key::Definition(ShortIdentifier::expr_name(name)));
        let ann = self.bind_current(&name.id, &assigned, FlowStyle::Other);
        let binding = make_binding(ann);
        self.insert_binding_current(assigned, binding);
    }

    /// Handle multi-target assignments like `a = b = NamedTuple("X", ...)`.
    ///
    /// Synthesizes the class once and binds each target to the result, avoiding
    /// the conflict that would occur if `bind_targets_with_value` called
    /// `ensure_expr` (which triggers inline NamedTuple synthesis at the same
    /// `Key::Anon` range).
    fn bind_multi_target_named_tuple(
        &mut self,
        targets: &mut [Expr],
        call: &mut ExprCall,
        kind: SpecialExport,
    ) {
        let Some(rhs_idx) = self.bind_inline_functional_named_tuple(call, kind) else {
            return;
        };
        for target in targets.iter_mut() {
            let range = target.range();
            self.bind_target_no_expr(target, &|ann| {
                Binding::MultiTargetAssign(ann, rhs_idx, range, None)
            });
        }
    }

    /// Infer the callee of a special form like `typing.TypeVar(...)` or `typing.NamedTuple(...)`.
    /// The special form's own binding solves the call without inferring the callee, so without
    /// this the callee has no type for IDE features such as hover and semantic tokens.
    fn infer_special_export_callee(&mut self, callee: &Expr) {
        self.insert_binding(
            KeyExpect::TypeCheckExpr(callee.range()),
            BindingExpect::TypeCheckExpr(callee.clone()),
        );
    }

    fn assign_type_var(&mut self, name: &ExprName, call: &mut ExprCall, kind: QuantifiedKind) {
        // Type var declarations are static types only; skip them for first-usage type inference.
        let static_type_usage = &mut Usage::Static(StaticUsage::Value, Evaluation::Eager);
        self.ensure_expr(&mut call.func, static_type_usage);
        let mut iargs = call.arguments.args.iter_mut();
        if let Some(expr) = iargs.next() {
            self.ensure_expr(expr, static_type_usage);
        }
        // The constraints (i.e., any positional arguments after the first)
        // and some keyword arguments are types.
        for arg in iargs {
            if self.as_special_export(arg) == Some(SpecialExport::IntVar) {
                self.error(
                    arg.range(),
                    ErrorKind::InvalidTypeVar,
                    "`IntVar` cannot be used as a TypeVar constraint".to_owned(),
                );
                self.ensure_expr(arg, static_type_usage);
                continue;
            }
            self.ensure_type(arg, Evaluation::Eager);
        }
        for kw in call.arguments.keywords.iter_mut() {
            if let Some(id) = &kw.arg
                && (id.id == "bound" || id.id == "default")
            {
                if self.as_special_export(&kw.value) == Some(SpecialExport::IntVar) {
                    let role = if id.id == "bound" { "bound" } else { "default" };
                    self.error(
                        kw.value.range(),
                        ErrorKind::InvalidTypeVar,
                        format!("`IntVar` cannot be used as a TypeVar {role}"),
                    );
                    self.ensure_expr(&mut kw.value, static_type_usage);
                    continue;
                }
                self.ensure_type(&mut kw.value, Evaluation::Eager);
            } else {
                self.ensure_expr(&mut kw.value, static_type_usage);
            }
        }
        let decl = self.legacy_tparam_decl(name, call, kind);
        self.bind_static_assignment(name, |ann| {
            Binding::TypeVar(Box::new((
                ann,
                Ast::expr_name_identifier(name.clone()),
                Box::new(call.clone()),
                kind,
                decl,
            )))
        })
    }

    /// The declaration of the legacy type variable declared by `name = call`. Its bound or
    /// constraints and its default are bound to their own keys, so that they are evaluated only
    /// when something asks for them.
    fn legacy_tparam_decl(
        &mut self,
        name: &ExprName,
        call: &ExprCall,
        kind: QuantifiedKind,
    ) -> TParamDecl {
        let has_keyword = |id: &str| {
            call.arguments
                .keywords
                .iter()
                .any(|kw| kw.arg.as_ref().is_some_and(|arg| arg.id == id))
        };
        let restriction_kind = if matches!(kind, QuantifiedKind::TypeVar | QuantifiedKind::IntVar)
            && (call.arguments.args.len() > 1 || has_keyword("bound"))
        {
            RestrictionKind::Ordinary
        } else {
            RestrictionKind::Unrestricted
        };
        let has_default = has_keyword("default");
        let has_variance = ["covariant", "contravariant", "invariant", "infer_variance"]
            .into_iter()
            .any(has_keyword);
        let qname = QName::new(
            Ast::expr_name_identifier(name.clone()),
            self.scopes.nesting_context(&self.def_paths),
            self.module_info.dupe(),
        );
        let declaration_kind = DeclarationKind::TypeParameter {
            kind,
            restriction_kind,
            has_default,
            has_variance,
        };
        let decl = TParamDecl {
            module: self.module_info.key(),
            id: self.push_declaration(name, qname, declaration_kind),
            kind,
            restriction_kind,
            has_default,
            has_variance,
        };
        if has_variance {
            self.insert_binding(
                KeyTParamVariance(decl.id),
                BindingTParamVariance {
                    kind,
                    call: Box::new(call.clone()),
                    range: name.range,
                },
            );
        }
        let restriction = decl.restriction_kind.is_restricted().then(|| {
            self.insert_binding(
                KeyTParamRestriction(decl.id),
                BindingTParamRestriction {
                    name: name.id.clone(),
                    kind,
                    syntax: TParamRestrictionSyntax::Legacy(Box::new(call.clone())),
                    range: name.range,
                },
            )
        });
        if let Some(default) = call
            .arguments
            .keywords
            .iter()
            .find(|kw| kw.arg.as_ref().is_some_and(|arg| arg.id == "default"))
        {
            self.insert_binding(
                KeyTParamDefault(decl.id),
                BindingTParamDefault {
                    name: name.id.clone(),
                    kind,
                    default: default.value.clone(),
                    default_range: default.value.range(),
                    restriction,
                    pep695_anchor: None,
                    range: name.range,
                },
            );
        }
        decl
    }

    fn ensure_type_var_tuple_and_param_spec_args(&mut self, call: &mut ExprCall) {
        // Type var declarations are static types only; skip them for first-usage type inference.
        let static_type_usage = &mut Usage::Static(StaticUsage::Value, Evaluation::Eager);
        self.ensure_expr(&mut call.func, static_type_usage);
        for arg in call.arguments.args.iter_mut() {
            self.ensure_expr(arg, static_type_usage);
        }
        for kw in call.arguments.keywords.iter_mut() {
            if let Some(id) = &kw.arg
                && id.id == "default"
            {
                self.ensure_type(&mut kw.value, Evaluation::Eager);
            } else {
                self.ensure_expr(&mut kw.value, static_type_usage);
            }
        }
    }

    /// Record the declaration of the variable `name` in the current scope, with its qualified name
    /// and what it declares.
    fn push_declaration(
        &mut self,
        name: &ExprName,
        qname: QName,
        kind: DeclarationKind,
    ) -> DeclarationId {
        let (path, path_index) = self.def_path(&Ast::expr_name_identifier(name.clone()));
        let row = DeclarationRow {
            qname,
            path_index,
            kind,
        };
        self.metadata
            .push_declaration(DeclarationId::new(path), row)
    }

    fn assign_param_spec(&mut self, name: &ExprName, call: &mut ExprCall) {
        self.ensure_type_var_tuple_and_param_spec_args(call);
        let decl = self.legacy_tparam_decl(name, call, QuantifiedKind::ParamSpec);
        self.bind_static_assignment(name, |ann| {
            Binding::ParamSpec(Box::new((
                ann,
                Ast::expr_name_identifier(name.clone()),
                Box::new(call.clone()),
                decl,
            )))
        })
    }

    fn assign_type_var_tuple(&mut self, name: &ExprName, call: &mut ExprCall) {
        self.ensure_type_var_tuple_and_param_spec_args(call);
        let decl = self.legacy_tparam_decl(name, call, QuantifiedKind::TypeVarTuple);
        self.bind_static_assignment(name, |ann| {
            Binding::TypeVarTuple(Box::new((
                ann,
                Ast::expr_name_identifier(name.clone()),
                Box::new(call.clone()),
                decl,
            )))
        })
    }

    fn assign_sentinel(&mut self, name: &ExprName, call: &mut ExprCall) {
        // Sentinels are static types only; skip them for first-usage type inference.
        let static_type_usage = &mut Usage::Static(StaticUsage::Value, Evaluation::Eager);
        self.ensure_expr(&mut call.func, static_type_usage);
        for expr in call.arguments.args.iter_mut() {
            self.ensure_expr(expr, static_type_usage);
        }
        for kw in call.arguments.keywords.iter_mut() {
            self.ensure_expr(&mut kw.value, static_type_usage);
        }
        let nesting_context = self.scopes.nesting_context(&self.def_paths);
        // A sentinel is at the string literal that gives its name, or else at the assigned name.
        let range = match call.arguments.args.first() {
            Some(arg @ Expr::StringLiteral(_)) => arg.range(),
            _ => name.range,
        };
        let qname = QName::new(
            Identifier::new(name.id.clone(), range),
            nesting_context,
            self.module_info.dupe(),
        );
        let declaration = self.push_declaration(name, qname, DeclarationKind::Sentinel);
        self.insert_binding(
            KeySentinelName(declaration),
            BindingSentinelName {
                assignment_name: name.id.clone(),
                call: Box::new(call.clone()),
                range: name.range,
            },
        );
        // Like legacy type var, Sentinel can only be created with a single Sentinel binding to a
        // single variable (https://peps.python.org/pep-0661/#typing). Thus we bind it in the same
        // way legacy type vars are bound.
        let call_range = call.range();
        self.bind_static_assignment(name, |ann| {
            Binding::Sentinel(Box::new((ann, call_range, declaration)))
        })
    }

    fn ensure_type_alias_type_args(&mut self, call: &mut ExprCall) {
        // Type var declarations are static types only; skip them for first-usage type inference.
        let static_type_usage = &mut Usage::Static(StaticUsage::Value, Evaluation::Eager);
        self.ensure_expr(&mut call.func, static_type_usage);
        let mut iargs = call.arguments.args.iter_mut();
        // The first argument is the name
        if let Some(expr) = iargs.next() {
            self.ensure_expr(expr, static_type_usage);
        }
        // The second argument is the type
        if let Some(expr) = iargs.next() {
            self.ensure_type_with_usage(
                expr,
                &mut Usage::Static(
                    StaticUsage::TypeExpression(TypeExpressionContext::TypeAliasValue),
                    Evaluation::Eager,
                ),
            );
        }
        // There shouldn't be any other positional arguments
        for arg in iargs {
            self.ensure_expr(arg, static_type_usage);
        }
        for kw in call.arguments.keywords.iter_mut() {
            if let Some(id) = &kw.arg
                && id.id == "type_params"
                && let Expr::Tuple(type_params) = &mut kw.value
            {
                for type_param in type_params.elts.iter_mut() {
                    self.ensure_type(type_param, Evaluation::Eager);
                }
            } else if let Some(id) = &kw.arg
                && id.id == "value"
            {
                self.ensure_type_with_usage(
                    &mut kw.value,
                    &mut Usage::Static(
                        StaticUsage::TypeExpression(TypeExpressionContext::TypeAliasValue),
                        Evaluation::Eager,
                    ),
                );
            } else {
                self.ensure_expr(&mut kw.value, static_type_usage);
            }
        }
    }

    fn typealiastype_from_call(&self, name: &Name, x: &ExprCall) -> (Option<Expr>, Vec<Expr>) {
        let mut arg_name = false;
        let mut value = None;
        let mut type_params = None;
        let check_name_arg = |arg: &Expr| {
            if let Expr::StringLiteral(lit) = arg {
                if lit.value.to_str() != name.as_str() {
                    self.error(
                        x.range(),
                        ErrorKind::InvalidTypeAlias,
                        format!(
                            "TypeAliasType must be assigned to a variable named `{}`",
                            lit.value.to_str()
                        ),
                    );
                }
            } else {
                self.error(
                    arg.range(),
                    ErrorKind::InvalidTypeAlias,
                    "Expected first argument of `TypeAliasType` to be a string literal".to_owned(),
                );
            }
        };
        if let Some(arg) = x.arguments.args.first() {
            check_name_arg(arg);
            arg_name = true;
        }
        if let Some(arg) = x.arguments.args.get(1) {
            value = Some(arg.clone());
        }
        if let Some(arg) = x.arguments.args.get(2) {
            self.error(
                arg.range(),
                ErrorKind::InvalidTypeAlias,
                "Unexpected positional argument to `TypeAliasType`".to_owned(),
            );
        }
        for kw in &x.arguments.keywords {
            match &kw.arg {
                Some(id) => match id.id.as_str() {
                    "name" => {
                        if arg_name {
                            self.error(
                                kw.range,
                                ErrorKind::InvalidTypeAlias,
                                "Multiple values for argument `name`".to_owned(),
                            );
                        } else {
                            check_name_arg(&kw.value);
                            arg_name = true;
                        }
                    }
                    "value" => {
                        if value.is_some() {
                            self.error(
                                kw.range,
                                ErrorKind::InvalidTypeAlias,
                                "Multiple values for argument `value`".to_owned(),
                            );
                        } else {
                            value = Some(kw.value.clone());
                        }
                    }
                    "type_params" => {
                        if let Expr::Tuple(tuple) = &kw.value {
                            type_params = Some(tuple.elts.clone());
                        } else {
                            self.error(
                                kw.range,
                                ErrorKind::InvalidTypeAlias,
                                "Value for argument `type_params` must be a tuple literal"
                                    .to_owned(),
                            );
                        }
                    }
                    _ => {
                        self.error(
                            kw.range,
                            ErrorKind::InvalidTypeAlias,
                            format!("Unexpected keyword argument `{}` to `TypeAliasType`", id.id),
                        );
                    }
                },
                _ => {
                    self.error(
                        kw.range,
                        ErrorKind::InvalidTypeAlias,
                        "Cannot pass unpacked keyword arguments to `TypeAliasType`".to_owned(),
                    );
                }
            }
        }
        if !arg_name {
            self.error(
                x.range(),
                ErrorKind::InvalidTypeAlias,
                "Missing `name` argument".to_owned(),
            );
        }
        if let Some(value) = value {
            (Some(value), type_params.unwrap_or_default())
        } else {
            self.error(
                x.range(),
                ErrorKind::InvalidTypeAlias,
                "Missing `value` argument".to_owned(),
            );
            (None, type_params.unwrap_or_default())
        }
    }

    fn assign_type_alias_type(&mut self, name: &ExprName, call: &mut ExprCall) {
        let identifier = Ast::expr_name_identifier(name.clone());
        let type_alias_index = self.type_alias_index(&identifier);
        self.ensure_type_alias_type_args(call);
        let assigned = self.declare_current_idx(Key::Definition(ShortIdentifier::expr_name(name)));
        let ann = self.bind_current(&name.id, &assigned, FlowStyle::Other);
        let (value, type_params) = self.typealiastype_from_call(&name.id, call);
        let value_range = value.as_ref().map(|value| value.range());
        let key_type_alias = KeyTypeAlias(type_alias_index);
        let binding_type_alias = BindingTypeAlias::TypeAliasType {
            name: name.id.clone(),
            range: name.range,
            annotation: ann,
            expr: value.map(Box::new),
        };
        let idx_type_alias = self.insert_binding(key_type_alias, binding_type_alias);
        let legacy_params = self.bind_legacy_type_params(
            &identifier,
            QuantifiedAnchor::TypeAlias(type_alias_index),
            false,
            LegacyTypeParamsSignature::TypeAlias(idx_type_alias),
        );
        if let Some(value_range) = value_range {
            self.record_signature_scope(value_range, legacy_params, false);
        }
        let binding = Binding::TypeAlias(Box::new(TypeAliasBinding {
            name: name.id.clone(),
            tparams: TypeAliasParams::TypeAliasType {
                declared_params: type_params,
                legacy_params,
            },
            key_type_alias: idx_type_alias,
            range: call.range(),
        }));
        self.insert_binding_current(assigned, binding);
    }

    /// Bind the annotation in an `AnnAssign`
    fn bind_annotation(
        &mut self,
        name: &Identifier,
        annotation: &mut Expr,
        is_initialized: AnnAssignHasValue,
    ) -> Idx<KeyAnnotation> {
        let ann_key = KeyAnnotation::Annotation(ShortIdentifier::new(name));
        self.ensure_type(annotation, self.annotation_evaluation());
        self.check_final_in_loop(annotation);
        let ann_val = if let Some(special) = SpecialForm::new(&name.id, annotation) {
            // Special case `_: SpecialForm` declarations (this mainly affects some names declared in `typing.pyi`)
            BindingAnnotation::SpecialForm(
                AnnotationTarget::Assign(name.id.clone(), AnnAssignHasValue::Yes),
                special,
            )
        } else {
            BindingAnnotation::AnnotateExpr(
                if self.scopes.in_class_body() {
                    AnnotationTarget::ClassMember(name.id.clone())
                } else {
                    AnnotationTarget::Assign(name.id.clone(), is_initialized)
                },
                annotation.clone(),
                None,
                None,
            )
        };
        self.insert_binding(ann_key, ann_val)
    }

    /// Record a return statement for later analysis if we are in a function body, and mark
    /// that the flow has terminated.
    ///
    /// If this is the top level, report a type error about the invalid return
    /// and also create a binding to ensure we type check the expression.
    fn record_return(&mut self, mut x: StmtReturn, previous_stmt_expr: Option<Idx<Key>>) {
        // PEP 765: Disallow return in finally block (Python 3.14+)
        if self.sys_info.version().at_least(3, 14) && self.scopes.in_finally() {
            self.error(
                x.range(),
                ErrorKind::InvalidSyntax,
                "`return` in a `finally` block will silence exceptions".to_owned(),
            );
        }
        let mut ret = self.declare_current_idx(Key::ReturnExplicit(x.range()));
        self.ensure_expr_opt(x.value.as_deref_mut(), ret.usage());
        if let Err((ret, oops_top_level)) = self.scopes.record_or_reject_return(
            ret,
            x,
            self.scopes.is_definitely_unreachable(),
            previous_stmt_expr,
        ) {
            // Keep binding the expression on a top-level return so it is still type checked.
            match oops_top_level.value {
                Some(v) => self.insert_binding_current(ret, Binding::Expr(None, v)),
                None => self.insert_binding_current(ret, Binding::None),
            };
        }
        self.scopes.record_try_exit(false);
        self.scopes.mark_flow_termination(TerminationKind::Jump);
    }

    /// Bind the exception classes of an `except` clause, one binding per class, so that
    /// later analysis can reason about them individually. A tuple literal contributes one
    /// binding per element; any other expression contributes a single binding, and is only
    /// decomposed into individual classes at solve time.
    fn bind_exception_classes(&mut self, type_: Expr, is_star: bool) -> Box<[Idx<Key>]> {
        let classes = match type_ {
            Expr::Tuple(tuple) => tuple.elts,
            other => vec![other],
        };
        classes
            .into_iter()
            .map(|mut class| {
                let mut current = self.declare_current_idx(Key::ExceptionClass(class.range()));
                self.ensure_expr(&mut class, current.usage());
                self.insert_binding_current(
                    current,
                    Binding::ExceptionClass(Box::new(class), is_star),
                )
            })
            .collect()
    }

    /// Report a `Final` annotation in a loop body of the current scope. Call after `ensure_type`
    /// has parsed quoted annotations.
    fn check_final_in_loop(&self, annotation: &Expr) {
        if self.scopes.loop_depth() == 0 {
            return;
        }
        let mut qualifier = annotation;
        while let Expr::Subscript(subscript) = qualifier {
            qualifier = match &*subscript.slice {
                Expr::Tuple(args)
                    if self.as_special_export(&subscript.value)
                        == Some(SpecialExport::Annotated)
                        && let Some(first) = args.elts.first() =>
                {
                    first
                }
                _ => &subscript.value,
            };
        }
        if self.as_special_export(qualifier) == Some(SpecialExport::Final) {
            self.error(
                annotation.range(),
                ErrorKind::InvalidAnnotation,
                "`Final` cannot be used inside a loop".to_owned(),
            );
        }
    }

    /// Evaluate the statements and update the bindings.
    /// Every statement should end up in the bindings, perhaps with a location that is never used.
    pub(crate) fn stmt(&mut self, x: Stmt, parent: &NestingContext) {
        // A statement header is evaluated before any branch can jump, so it may raise even when
        // every branch terminates the flow and the postlude below is therefore ignored. A bare
        // `return`/`break`/`continue` evaluates nothing, which is what keeps it unsuppressible.
        let header_may_raise = match &x {
            Stmt::Return(x) => x.value.is_some(),
            // An `elif` test lives in `elif_else_clauses` rather than in `test`, and each one is
            // evaluated before its own branch runs.
            Stmt::If(x) => {
                expr_may_raise(&x.test)
                    || x.elif_else_clauses
                        .iter()
                        .any(|clause| clause.test.as_ref().is_some_and(expr_may_raise))
            }
            Stmt::Match(x) => {
                expr_may_raise(&x.subject)
                    || x.cases.iter().any(|case| {
                        pattern_may_raise(&case.pattern)
                            || case.guard.as_deref().is_some_and(expr_may_raise)
                    })
            }
            _ => false,
        };
        if header_may_raise {
            self.scopes.record_may_raise_in_with();
        }
        let may_raise_if_completed = !matches!(
            &x,
            Stmt::Break(_) | Stmt::Continue(_) | Stmt::Pass(_) | Stmt::Return(_)
        );
        self.stmt_impl(x, parent);
        // Recorded here rather than at the end of `stmt_impl`, which returns early on a
        // dozen paths. `record_may_raise_in_with` ignores a flow that has already
        // terminated, so a statement that was dead to begin with is not counted.
        if may_raise_if_completed {
            self.scopes.record_may_raise_in_with();
        }
    }

    fn stmt_impl(&mut self, x: Stmt, parent: &NestingContext) {
        let previous_stmt_expr = self.scopes.last_stmt_expr();
        // Clear last_stmt_expr at the start - will be set again if this is a StmtExpr
        self.scopes.set_last_stmt_expr(None);

        if !matches!(
            x,
            Stmt::FunctionDef(_)
                | Stmt::If(_)
                | Stmt::Match(_)
                | Stmt::While(_)
                | Stmt::For(_)
                | Stmt::With(_)
                | Stmt::Try(_)
        ) {
            self.scopes.set_last_func_def(None);
        }

        match x {
            Stmt::FunctionDef(x) => {
                self.function_def(x, parent);
            }
            Stmt::ClassDef(x) => self.class_def(x, parent),
            Stmt::Return(x) => {
                self.record_return(x, previous_stmt_expr);
            }
            Stmt::Delete(x) => {
                let mut targets = x.targets;
                // `targets` is used as a stack, so it is reversed to pop the targets
                // from left to right.
                targets.reverse();
                while let Some(target) = targets.pop() {
                    let mut target = match target {
                        Expr::Tuple(ExprTuple { elts, .. }) | Expr::List(ExprList { elts, .. }) => {
                            // The elements are pushed in reverse so that the leftmost one
                            // is popped next.
                            targets.extend(elts.into_iter().rev());
                            continue;
                        }
                        // The export pass records every name `Ast::expr_lvalue` finds as deleted,
                        // and each of those names needs a `Key::Delete` binding here.
                        Expr::Starred(ExprStarred { value, .. }) => {
                            targets.push(*value);
                            continue;
                        }
                        target => target,
                    };
                    let mut delete_idx = self.declare_current_idx(Key::Delete(target.range()));
                    if let Expr::Name(name) = &target {
                        let raise = self.operation_raise(&target);
                        self.scopes.raise_point(Op::Expression(raise));
                        self.ensure_expr_name(name, delete_idx.usage());
                        self.scopes.mark_as_deleted(&name.id);
                    } else {
                        self.ensure_expr(&mut target, delete_idx.usage());
                    }
                    let idx = self.insert_binding_current(
                        delete_idx,
                        Binding::Delete(Box::new(target.clone())),
                    );
                    if let Expr::Attribute(attribute) = &target {
                        self.scopes.record_self_attr_delete(attribute);
                        if let Some((identifier, _)) = identifier_and_chain_prefix_for_expr(&target)
                        {
                            self.write_facet_if_name_is_defined(identifier, idx);
                        }
                    }
                }
            }
            Stmt::Assign(ref x)
                if let [Expr::Name(name)] = x.targets.as_slice()
                    && let Some((module, forward)) =
                        resolve_typeshed_alias(self.module_info.name(), &name.id, &x.value) =>
            {
                // This hook is used to treat certain names defined in `typing.pyi` as `_Alias()`
                // assignments "as if" they were imports of the aliased name.
                //
                // For example, we treat `typing.List` as if it were an import of `builtins.list`.
                self.bind_static_assignment(name, |_| Binding::synthetic_import(module, forward))
            }
            Stmt::Assign(mut x) => {
                if let [Expr::Name(name)] = x.targets.as_slice() {
                    if let Expr::Call(call) = &mut *x.value
                        && let Some(special) = self.as_special_export(&call.func)
                    {
                        self.infer_special_export_callee(&call.func);
                        // A special form's own binder binds its call, whose arguments are literals
                        // and types, so the call raises in the state before them.
                        self.scopes.raise_point(Op::SpecialFormCall);
                        let Expr::Call(call) = &mut *x.value else {
                            unreachable!("the value is the call matched above")
                        };
                        if let Some(kind) = special_type_var_kind(special) {
                            self.assign_type_var(name, call, kind);
                            return;
                        }
                        if special == SpecialExport::ClassMethod
                            && self.scopes.in_unconditional_class_body()
                            && call.arguments.keywords.is_empty()
                            && let [Expr::Name(argument)] = &*call.arguments.args
                            && argument.id == name.id
                            && self.as_receiver_special_export(&call.func)
                                == Some(SpecialExport::ClassMethod)
                        {
                            self.infer_classmethod_receiver(&name.id);
                        }
                        match special {
                            SpecialExport::ParamSpec => {
                                self.assign_param_spec(name, call);
                                return;
                            }
                            SpecialExport::TypeAliasType => {
                                self.assign_type_alias_type(name, call);
                                return;
                            }
                            SpecialExport::TypeVarTuple => {
                                self.assign_type_var_tuple(name, call);
                                return;
                            }
                            SpecialExport::Sentinel | SpecialExport::BuiltinsSentinel => {
                                self.assign_sentinel(name, call);
                                return;
                            }
                            SpecialExport::Enum
                            | SpecialExport::IntEnum
                            | SpecialExport::StrEnum => {
                                if let Some((arg_name, members)) =
                                    call.arguments.args.split_first_mut()
                                {
                                    self.synthesize_enum_def(
                                        name,
                                        parent,
                                        &mut call.func,
                                        arg_name,
                                        members,
                                        &mut call.arguments.keywords,
                                    );
                                    return;
                                }
                            }
                            SpecialExport::TypedDict => {
                                if let Some((arg_name, members)) =
                                    call.arguments.args.split_first_mut()
                                {
                                    self.synthesize_typed_dict_def(
                                        name,
                                        parent,
                                        &mut call.func,
                                        arg_name,
                                        members,
                                        &mut call.arguments.keywords,
                                    );
                                    return;
                                }
                            }
                            SpecialExport::TypingNamedTuple => {
                                if let Some((arg_name, members)) =
                                    call.arguments.args.split_first_mut()
                                {
                                    self.check_functional_definition_name(
                                        &name.id,
                                        arg_name,
                                        ErrorKind::NameMismatch,
                                    );
                                    self.bind_unread_argument(arg_name);
                                    let adjacent_defaults =
                                        self.adjacent_namedtuple_defaults.take();
                                    self.synthesize_typing_named_tuple_def(
                                        Ast::expr_name_identifier(name.clone()),
                                        parent,
                                        &mut call.func,
                                        members,
                                        true,
                                        adjacent_defaults,
                                        &mut call.arguments.keywords,
                                    );
                                    return;
                                }
                            }
                            SpecialExport::CollectionsNamedTuple => {
                                if let Some((arg_name, members)) =
                                    call.arguments.args.split_first_mut()
                                {
                                    self.check_functional_definition_name(
                                        &name.id,
                                        arg_name,
                                        ErrorKind::NameMismatch,
                                    );
                                    self.bind_unread_argument(arg_name);
                                    let adjacent_defaults =
                                        self.adjacent_namedtuple_defaults.take();
                                    self.synthesize_collections_named_tuple_def(
                                        Ast::expr_name_identifier(name.clone()),
                                        parent,
                                        &mut call.func,
                                        members,
                                        &mut call.arguments.keywords,
                                        true,
                                        adjacent_defaults,
                                    );
                                    return;
                                }
                            }
                            SpecialExport::NewType => {
                                if let [new_type_name, base] = &mut *call.arguments.args {
                                    self.synthesize_typing_new_type(
                                        name,
                                        parent,
                                        &mut call.func,
                                        new_type_name,
                                        base,
                                        &mut call.arguments.keywords,
                                    );
                                    return;
                                }
                            }
                            _ => {}
                        }
                    }
                    self.scopes.record_new_instance_name(&name.id, &x.value);
                    self.bind_single_name_assign(
                        &Ast::expr_name_identifier(name.clone()),
                        x.value,
                        None,
                        true,
                    );
                } else if let Expr::Call(call) = &mut *x.value
                    && matches!(call.arguments.args.first(), Some(Expr::StringLiteral(_)))
                    && let Some(
                        special @ (SpecialExport::TypingNamedTuple
                        | SpecialExport::CollectionsNamedTuple),
                    ) = self.as_special_export(&call.func)
                {
                    self.bind_multi_target_named_tuple(&mut x.targets, call, special);
                } else {
                    self.bind_targets_with_value(&mut x.targets, &mut x.value);
                }
            }
            Stmt::AnnAssign(mut x) => match *x.target {
                Expr::Name(name) => {
                    if Ast::is_synthesized_empty_name(&name) {
                        self.ensure_type(&mut x.annotation, self.annotation_evaluation());
                        if let Some(value) = x.value {
                            self.bind_single_name_assign(
                                &Ast::expr_name_identifier(name),
                                value,
                                None,
                                true,
                            );
                        }
                        return;
                    }
                    // Handle annotated legacy TypeVar creation T: TypeVar = TypeVar("T")
                    if let Some(ref mut value) = x.value
                        && let Expr::Call(call) = value.as_mut()
                        && let Some(special) = self.as_special_export(&call.func)
                    {
                        self.infer_special_export_callee(&call.func);
                        match special {
                            SpecialExport::TypeVar
                            | SpecialExport::IntVar
                            | SpecialExport::ParamSpec
                            | SpecialExport::TypeVarTuple
                            | SpecialExport::Sentinel
                            | SpecialExport::BuiltinsSentinel => {
                                // See the matching comment for an assignment without annotation.
                                self.scopes.raise_point(Op::SpecialFormCall);
                            }
                            _ => {}
                        }
                        match special {
                            SpecialExport::TypeVar
                            | SpecialExport::IntVar
                            | SpecialExport::ParamSpec
                            | SpecialExport::TypeVarTuple => {
                                let ident = Ast::expr_name_identifier(name.clone());
                                self.bind_annotation(
                                    &ident,
                                    &mut x.annotation,
                                    AnnAssignHasValue::Yes,
                                );
                                if let Some(kind) = special_type_var_kind(special) {
                                    self.assign_type_var(&name, call, kind);
                                } else {
                                    match special {
                                        SpecialExport::ParamSpec => {
                                            self.assign_param_spec(&name, call);
                                        }
                                        SpecialExport::TypeVarTuple => {
                                            self.assign_type_var_tuple(&name, call);
                                        }
                                        _ => unreachable!("filtered by outer match"),
                                    }
                                }
                                return;
                            }
                            // Only bare qualifiers (`Final`, `ClassVar`) leave the type to the
                            // sentinel itself, so that it can be used in type expressions.
                            SpecialExport::Sentinel | SpecialExport::BuiltinsSentinel
                                if matches!(
                                    self.as_special_export(&x.annotation),
                                    Some(SpecialExport::Final | SpecialExport::ClassVar)
                                ) =>
                            {
                                let ident = Ast::expr_name_identifier(name.clone());
                                self.bind_annotation(
                                    &ident,
                                    &mut x.annotation,
                                    AnnAssignHasValue::Yes,
                                );
                                self.assign_sentinel(&name, call);
                                return;
                            }
                            _ => {}
                        }
                    }
                    let name = Ast::expr_name_identifier(name);
                    // We have to handle the value carefully because the annotation, class field, and
                    // binding do not all treat `...` exactly the same:
                    // - an annotation key and a class field treat `...` as initializing, but only in stub files
                    // - we skip the `NameAssign` if we are in a stub and the value is `...`
                    let (value, maybe_ellipses) = if let Some(value) = x.value {
                        // Treat a name as initialized, but skip actually checking the value, if we are assigning `...` in a stub.
                        if self.module_info.path().is_interface()
                            && matches!(&*value, Expr::EllipsisLiteral(_))
                        {
                            (None, Some(*value))
                        } else {
                            (Some(value), None)
                        }
                    } else {
                        (None, None)
                    };
                    let ann_idx = self.bind_annotation(
                        &name,
                        &mut x.annotation,
                        match (&value, &maybe_ellipses) {
                            (None, None) => AnnAssignHasValue::No,
                            _ => AnnAssignHasValue::Yes,
                        },
                    );
                    let canonical_ann_idx = match value {
                        Some(value) => self.bind_single_name_assign(
                            &name,
                            value,
                            Some((&x.annotation, ann_idx)),
                            true,
                        ),
                        None => {
                            let not_bound_yet = self.scopes.is_not_bound_yet(&name.id);
                            let canonical_ann_idx = self.bind_definition(
                                &name,
                                Binding::AnnotatedType(
                                    ann_idx,
                                    Box::new(Binding::Any(AnyStyle::Implicit)),
                                ),
                                if self.scopes.in_class_body() {
                                    FlowStyle::ClassField {
                                        initial_value: maybe_ellipses,
                                    }
                                } else {
                                    // A flow style might be already set for the name, e.g. if it was defined
                                    // already. Otherwise it is uninitialized.
                                    self.scopes
                                        .current_flow_style(&name.id)
                                        .unwrap_or(FlowStyle::Uninitialized)
                                },
                            );
                            if not_bound_yet {
                                self.scopes.record_declaration(&name.id);
                            }
                            canonical_ann_idx
                        }
                    };
                    // This assignment gets checked with the provided annotation. But if there exists a prior
                    // annotation, we might be invalidating it unless the annotations are the same. Insert a
                    // check that in that case the annotations match.
                    if let Some(ann) = canonical_ann_idx {
                        self.insert_binding(
                            KeyExpect::Redefinition(name.range),
                            BindingExpect::Redefinition {
                                new: ann_idx,
                                existing: ann,
                                name: name.id.clone(),
                            },
                        );
                    }
                }
                Expr::Attribute(attr) => {
                    let mut attr = attr;
                    let attr_name = attr.attr.id.clone();
                    self.ensure_type(&mut x.annotation, self.annotation_evaluation());
                    self.check_final_in_loop(&x.annotation);
                    let ann_key = self.insert_binding(
                        KeyAnnotation::AttrAnnotation(x.annotation.range()),
                        BindingAnnotation::AnnotateExpr(
                            AnnotationTarget::AttrAssign(attr_name.clone()),
                            *x.annotation,
                            None,
                            None,
                        ),
                    );
                    let has_value = x.value.is_some();
                    let value = match x.value {
                        Some(mut assigned) => self.bind_attr_assign(
                            attr.clone(),
                            &mut assigned,
                            |_attr, value, _| ExprOrBinding::Expr(value.clone()),
                            Store::Plain,
                        ),
                        _ => {
                            self.ensure_expr(&mut attr.value, &mut Usage::Unchecked);
                            ExprOrBinding::Binding(Binding::Any(AnyStyle::Implicit))
                        }
                    };
                    if !self.scopes.record_self_attr_assign(
                        &attr,
                        value.clone(),
                        Some(ann_key),
                        has_value,
                    ) {
                        self.error(
                            x.range,
                            ErrorKind::BadAssignment,
                            format!(
                                "Cannot annotate non-self attribute `{}.{}`",
                                self.module_info.display(&attr.value),
                                attr_name,
                            ),
                        );
                    }
                }
                mut target => {
                    if matches!(&target, Expr::Subscript(..)) {
                        // Note that for Expr::Subscript Python won't fail at runtime,
                        // but Mypy and Pyright both error here, so let's do the same.
                        self.error(
                            x.annotation.range(),
                            ErrorKind::InvalidSyntax,
                            "Subscripts should not be annotated".to_owned(),
                        );
                    }
                    // Try and continue as much as we can, by throwing away the type or just binding to error
                    match x.value {
                        Some(value) => self.stmt(
                            Stmt::Assign(StmtAssign {
                                node_index: AtomicNodeIndex::default(),
                                range: x.range,
                                targets: vec![target],
                                value,
                            }),
                            parent,
                        ),
                        None => {
                            self.bind_target_no_expr(&mut target, &|_| {
                                Binding::Any(AnyStyle::Error)
                            });
                        }
                    }
                }
            },
            Stmt::AugAssign(mut x) => {
                match x.target.as_ref() {
                    Expr::Name(name) => {
                        let mut assigned = self
                            .declare_current_idx(Key::Definition(ShortIdentifier::expr_name(name)));
                        // Make sure the name is already initialized - it's current value is part of AugAssign semantics.
                        let read = self.operation_raise(&Expr::Name(ExprName {
                            ctx: ExprContext::Load,
                            ..name.clone()
                        }));
                        self.scopes.raise_point(Op::Expression(read));
                        self.ensure_expr_name(name, assigned.usage());
                        self.ensure_expr(&mut x.value, assigned.usage());
                        // The operator runs once the value is evaluated.
                        self.scopes.raise_point(Op::AugmentedOperator);
                        let ann = self.bind_current(&name.id, &assigned, FlowStyle::Other);
                        let binding = Binding::AugAssign(ann, Box::new(x.clone()));
                        self.insert_binding_current(assigned, binding);
                    }
                    Expr::Attribute(attr) => {
                        let mut x_cloned = x.clone();
                        self.bind_attr_assign(
                            attr.clone(),
                            &mut x.value,
                            move |attr, value, ann| {
                                *x_cloned.target = Expr::Attribute(attr.clone());
                                *x_cloned.value = value.clone();
                                ExprOrBinding::Binding(Binding::AugAssign(ann, Box::new(x_cloned)))
                            },
                            Store::Augmented,
                        );
                    }
                    Expr::Subscript(subscr) => {
                        let mut x_cloned = x.clone();
                        self.bind_subscript_assign(
                            subscr.clone(),
                            &mut x.value,
                            move |subscr, value, ann| {
                                *x_cloned.target = Expr::Subscript(subscr.clone());
                                *x_cloned.value = value.clone();
                                ExprOrBinding::Binding(Binding::AugAssign(ann, Box::new(x_cloned)))
                            },
                            Store::Augmented,
                        );
                    }
                    illegal_target => {
                        // Most structurally invalid targets become errors in the parser, which we propagate so there
                        // is no need for duplicate errors. But we do want to catch unbound names (which the parser
                        // will not catch)
                        //
                        // We don't track first-usage in this context, since we won't analyze the usage anyway.
                        let mut e = illegal_target.clone();
                        self.ensure_expr(&mut e, &mut Usage::Unchecked);
                        // Even though the assignment target is invalid, we still need to analyze the RHS so errors
                        // (like invalid walrus targets) are reported.
                        self.ensure_expr(&mut x.value, &mut Usage::Unchecked);
                    }
                }
            }
            Stmt::TypeAlias(mut x) => {
                if !self.scopes.in_module_or_class_top_level() {
                    self.error(
                        x.range,
                        ErrorKind::InvalidSyntax,
                        "`type` statement is not allowed in this context".to_owned(),
                    );
                }
                if let Expr::Name(name) = *x.name {
                    // Create a new scope for the type alias type parameters
                    let type_alias_index =
                        self.type_alias_index(&Ast::expr_name_identifier(name.clone()));
                    self.scopes.push(Scope::type_alias(x.range));
                    if let Some(params) = &mut x.type_params {
                        self.type_params(
                            params,
                            TParamOwner::TypeAlias(type_alias_index),
                            name.range,
                            None,
                        );
                    }
                    self.ensure_type_with_usage(
                        &mut x.value,
                        &mut Usage::Static(
                            StaticUsage::TypeExpression(TypeExpressionContext::TypeAliasValue),
                            Evaluation::Postponed,
                        ),
                    );
                    // Pop the type alias scope before binding the definition
                    self.scopes.pop();
                    let range = x.value.range();
                    let key_type_alias = KeyTypeAlias(type_alias_index);
                    let binding_type_alias = BindingTypeAlias::Scoped {
                        name: name.id.clone(),
                        range: name.range,
                        expr: x.value,
                        has_type_params: x.type_params.is_some(),
                    };
                    let idx_type_alias = self.insert_binding(key_type_alias, binding_type_alias);
                    let binding = Binding::TypeAlias(Box::new(TypeAliasBinding {
                        name: name.id.clone(),
                        tparams: TypeAliasParams::Scoped(x.type_params.map(|x| *x)),
                        key_type_alias: idx_type_alias,
                        range,
                    }));
                    self.bind_definition(
                        &Ast::expr_name_identifier(name),
                        binding,
                        FlowStyle::Other,
                    );
                } else {
                    self.error(
                        x.range,
                        ErrorKind::InvalidSyntax,
                        "Invalid assignment target".to_owned(),
                    );
                }
            }
            Stmt::For(mut x) => {
                let mut loop_header_targets = SmallSet::new();
                Ast::expr_lvalue(&x.target, &mut |name| {
                    loop_header_targets.insert(name.id.clone());
                });
                // Check if the iterable is definitely non-empty before binding
                // (must be done before x.iter is moved)
                let loop_definitely_runs = self.is_definitely_nonempty_iterable(&x.iter);
                let is_unpacking = matches!(&*x.target, Expr::Tuple(_) | Expr::List(_));
                let in_class_body = self.scopes.in_class_body();
                // Fetching an item may raise before the target is stored, the first time and on
                // every path back to the loop's head, and so may storing it.
                let iteration_may_raise = !iteration_cannot_raise(x.is_async, &x.iter);
                let store_may_raise = raise_flags(&x.target).operation != Raise::Never;
                self.bind_loop_target(
                    &mut x.target,
                    &mut x.iter,
                    &|expr, ann| {
                        Binding::IterableValueLoop(
                            ann,
                            Box::new(expr.clone()),
                            IsAsync::new(x.is_async),
                            is_unpacking,
                            in_class_body,
                        )
                    },
                    iteration_may_raise,
                );
                // Note that we set up the loop *after* the header is fully bound, because the
                // loop iterator is only evaluated once before the loop begins. But the loop header
                // targets - which get re-bound each iteration - are excluded from the loop Phi logic.
                let names = self
                    .loop_mentions
                    .take(x.range, |mentions| mentions.walk_for(&x));
                self.setup_loop(
                    x.range,
                    &loop_header_targets,
                    &names,
                    Retest {
                        may_raise: iteration_may_raise || store_may_raise,
                        names: Vec::new(),
                    },
                );
                self.stmts(x.body, parent);
                self.teardown_loop(x.range, x.orelse, parent, false, loop_definitely_runs);
            }
            Stmt::While(mut x) => {
                let was_unreachable = self.scopes.is_definitely_unreachable();
                let static_test = self.sys_info.evaluate_bool(&x.test);
                let test_is_environment_independent = !SysInfo::depends_on_sys_info(&x.test);
                // A body that the test rules out is skipped like an `if` suite that its test
                // rules out. It is skipped before the loop starts, so that its declarations hold
                // on the path past the loop.
                if static_test == Some(false) {
                    self.skip_suite(&x.body, test_is_environment_independent);
                }
                let names = self
                    .loop_mentions
                    .take(x.range, |mentions| mentions.walk_while(&x));
                // The test is evaluated again after each pass through the body.
                let (may_raise, retested) = condition_raises(&x.test);
                self.setup_loop(
                    x.range,
                    &SmallSet::new(),
                    &names,
                    Retest {
                        may_raise,
                        names: retested,
                    },
                );
                // Note that it is important we ensure *after* we set up the loop, so that both the
                // narrowing and type checking are aware that the test might be impacted by changes
                // made in the loop (e.g. if we reassign the test variable).
                // Typecheck the test condition during solving.
                // The body runs on the path on which the test is true, and the path out of the
                // loop follows the one on which it is false.
                self.scopes.start_loop_test();
                let test_link = self.declare_current_idx(Key::UsageLink(x.test.range()));
                self.checked_reads.push(Vec::new());
                let bound = self.bind_test(&mut x.test, &mut Usage::Condition(test_link.idx()));
                let checked = self.pop_checked_reads();
                self.scopes.record_loop_test(bound.false_path, checked);
                let is_while_true = static_test == Some(true);
                self.insert_bool_condition(test_link, *x.test);
                if static_test != Some(false) {
                    self.write_test_path(bound.true_path, NarrowUseLocation::Span(x.range));
                    self.stmts(x.body, parent);
                }
                // For while True: loops, the loop body definitely runs at least once
                self.teardown_loop(x.range, x.orelse, parent, is_while_true, is_while_true);
                if is_while_true
                    && !test_is_environment_independent
                    && self.scopes.has_terminated()
                    && !was_unreachable
                {
                    // Another Python environment can skip the loop.
                    self.scopes.set_definitely_unreachable(false);
                    self.scopes
                        .mark_flow_termination(TerminationKind::StaticTest);
                }
            }
            Stmt::If(mut x) => {
                let is_definitely_unreachable = self.scopes.is_definitely_unreachable();
                let mut exhaustive = false;
                let if_range = x.range;
                // Every test is checked by one `BranchSuiteReachability` binding, which is
                // reserved here so that a link to it can own the lambdas in the tests.
                let reachability_idx =
                    self.idx_for_promise(KeyExpect::BranchSuiteReachability(if_range));
                let tests_link = self.declare_current_idx(Key::UsageLink(if_range));
                let tests_usage = Usage::Condition(tests_link.idx());
                // The first test is bound before forking, so that walrus-defined names are in the
                // base flow and visible after the if-statement, as for a ternary expression.
                let mut first_test = Some(self.bind_test(&mut x.test, &mut tests_usage.clone()));
                self.start_clauses_fork(if_range);
                // Each clause runs on the path on which its test is true, and the next clause, or
                // the path past the statement, on the one on which it is false.
                let mut negated_prev_ops = NarrowOps::new();
                // The path on which the latest test is false, which the path past its clause
                // continues on.
                let mut latest_false_path = TestPath::default();
                let mut branch_suites = Vec::new();
                let mut skipped_tests = Vec::new();
                // The `BranchTest` of the latest clause bound so far, which decides whether
                // control reaches the next clause.
                let mut previous_test = None;
                let mut guarded_initializations = Vec::new();
                // The negated narrows of the first test, if an `else` directly after it runs
                // exactly when they hold.
                let mut first_test_negated_ops = None;
                let mut contains_environment_test_with_no_else = false;
                let mut following_runtime_only_branch = false;
                // Under another configuration, a test of the environment may choose another suite
                // from its own clause onward, so the definitions in those suites settle no test
                // outside the suite, and those of the suites the configuration rules out settle
                // none at all.
                let mut after_environment_test = false;
                let mut branches = Ast::if_branches_owned(x);
                while let Some((range, mut test, body)) = branches.next() {
                    // A later clause's test runs on the path where every test before it was false,
                    // and whatever it writes stays on that path.
                    let bound = match first_test.take() {
                        Some(bound) => Some(bound),
                        None => {
                            self.write_test_path(
                                mem::take(&mut latest_false_path),
                                NarrowUseLocation::Start(range),
                            );
                            let test_start = self.scopes.checkpoint();
                            let bound = test
                                .as_mut()
                                .map(|test| self.bind_test(test, &mut tests_usage.clone()));
                            // The negations of the tests before this one narrow the values those
                            // tests saw, so they do not hold for a name this test assigns.
                            let mut assigned = self.scopes.assigned_since(test_start);
                            if let Some(bound) = &bound {
                                assigned.extend(self.scopes.assigned_by(bound));
                            }
                            for name in assigned {
                                negated_prev_ops.0.shift_remove(&name);
                            }
                            bound
                        }
                    };
                    self.start_branch();
                    // If there is no test, it's an `else` clause and `this_branch_chosen` will be true.
                    let this_branch_chosen = match &test {
                        None => {
                            contains_environment_test_with_no_else = false;
                            Some(true)
                        }
                        Some(x) => self.sys_info.evaluate_bool(x),
                    };
                    after_environment_test |=
                        test.as_ref().is_some_and(SysInfo::depends_on_sys_info);
                    let later_branches_are_type_checking = test
                        .as_ref()
                        .is_some_and(SysInfo::is_not_type_checking_guard);
                    // A suite is only dead everywhere if its test never consults the runtime
                    // environment. A `sys.version_info`, `sys.platform`, `os.name`, or
                    // `TYPE_CHECKING` guard is dead under this configuration alone, and the
                    // suite is live under another, so reporting it as unreachable would be a
                    // false positive.
                    // An `else` has no test of its own and inherits the ones above it.
                    let test_is_environment_independent = test
                        .as_ref()
                        .is_none_or(|test| !SysInfo::depends_on_sys_info(test));
                    let is_type_checking_branch = (test.is_none() && following_runtime_only_branch)
                        || test.as_ref().is_some_and(SysInfo::is_type_checking_guard);
                    // Record this before any early `continue`: a `not TYPE_CHECKING` guard
                    // always evaluates statically to `false`, so its branch is skipped below,
                    // yet the following `else` branch must still be treated as type-checking-only.
                    following_runtime_only_branch |= later_branches_are_type_checking;
                    let paths = if this_branch_chosen == Some(false) {
                        // Skip the body in this case - it typically means a check (e.g. a sys version,
                        // platform, or TYPE_CHECKING check) where the body is not statically analyzable.
                        // The test itself still runs, so it is checked with the others, and control
                        // continues past it on the path on which it is false, which keeps what it
                        // assigned, and the declarations of the skipped body.
                        skipped_tests.push(test.expect("an `else` clause is always chosen"));
                        latest_false_path = bound.unwrap_or_default().false_path;
                        self.abandon_branch();
                        self.skip_suite(&body, test_is_environment_independent);
                        continue;
                    } else {
                        bound.unwrap_or_default()
                    };
                    // The narrows of the whole test, which the exhaustiveness check negates: for a
                    // boolean operation, one op over the whole test.
                    let test_ops = match paths.true_path.narrows() {
                        Some(ops) => ops.clone(),
                        None => NarrowOps::from_expr(self, test.as_ref()),
                    };
                    negated_prev_ops.and_all(test_ops.negate());
                    // The narrows that hold exactly when this suite runs, if there are any. A stored
                    // condition, or its negation, decides the suite through its own name: the narrows
                    // it carries for other names follow from that name's test.
                    let guard_ops = match &test {
                        Some(test) if previous_test.is_none() => {
                            let mut false_ops = test_ops.negate();
                            let mut true_ops = test_ops;
                            let stored_condition = match test {
                                Expr::Name(name) => Some(name),
                                Expr::UnaryOp(ExprUnaryOp {
                                    op: UnaryOp::Not,
                                    operand,
                                    ..
                                }) => match &**operand {
                                    Expr::Name(name) => Some(name),
                                    _ => None,
                                },
                                _ => None,
                            };
                            if let Some(name) = stored_condition {
                                true_ops.0.retain(|subject, _| *subject == name.id);
                                false_ops.0.retain(|subject, _| *subject == name.id);
                            }
                            first_test_negated_ops = Some(false_ops);
                            Some(true_ops)
                        }
                        Some(_) => {
                            first_test_negated_ops = None;
                            None
                        }
                        None => first_test_negated_ops.take(),
                    };
                    // The solver decides from the declarations in each test whether this suite is
                    // dead. An environment-independent test that is always true also makes every
                    // suite below it dead.
                    let this_test = test.map(|test| {
                        self.insert_binding(
                            Key::BranchTest(test.range()),
                            Binding::BranchTest(Box::new(BranchTest {
                                test,
                                previous: previous_test,
                                is_environment_independent: test_is_environment_independent,
                            })),
                        )
                    });
                    branch_suites.push(BranchSuite {
                        range: self.unreachable_body_range(&body),
                        test: this_test,
                    });
                    // An `if` or `elif` suite runs when its own test is true, and an `else`
                    // suite when the latest test is false.
                    let decided_by = this_test
                        .map(|test| (test, true))
                        .or(previous_test.map(|test| (test, false)));
                    previous_test = this_test.or(previous_test);
                    self.write_test_path(paths.true_path, NarrowUseLocation::Span(range));
                    latest_false_path = paths.false_path;
                    let outer_environment_suite = self.environment_suite;
                    if after_environment_test {
                        self.environment_suite = Some(range);
                    }
                    if is_type_checking_branch {
                        self.type_checking_depth += 1;
                        self.stmts(body, parent);
                        self.type_checking_depth -= 1;
                    } else {
                        self.stmts(body, parent);
                    }
                    self.environment_suite = outer_environment_suite;
                    if let Some((test, runs_when)) = decided_by {
                        let end = self.insert_binding(
                            Key::BranchEnd(range),
                            Binding::BranchEnd(Box::new(BranchEnd {
                                test,
                                runs_when,
                                last: self.scopes.last_stmt_expr(),
                            })),
                        );
                        self.scopes.set_last_stmt_expr(Some(end));
                    }
                    if this_branch_chosen == Some(true)
                        && !test_is_environment_independent
                        && self.scopes.has_terminated()
                    {
                        contains_environment_test_with_no_else = true;
                    }
                    if let Some(guard_ops) = &guard_ops {
                        guarded_initializations.extend(
                            self.scopes
                                .guarded_initializations_for_current_branch(guard_ops),
                        );
                    }
                    if this_branch_chosen == Some(true) {
                        // Choosing an environment-independent branch kills every later suite
                        // in every environment. Choosing an environment-dependent one only
                        // kills those we can rule out without consulting the environment. They
                        // are skipped on this suite's path, the only one past the statement, so
                        // that their declarations hold there.
                        let mut report_all_remaining = test_is_environment_independent;
                        for (_, remaining_test, body) in branches.by_ref() {
                            // `Some(false)`: this suite is dead everywhere. `Some(true)`: this
                            // branch is taken wherever it is reached, so every suite after it
                            // is dead everywhere, even though this one is live where the
                            // branch is chosen. `None`: the answer depends on the environment.
                            let unconditional = remaining_test.as_ref().and_then(|test| {
                                if SysInfo::depends_on_sys_info(test) {
                                    None
                                } else {
                                    self.sys_info.evaluate_bool(test)
                                }
                            });
                            self.skip_suite(
                                &body,
                                report_all_remaining || unconditional == Some(false),
                            );
                            report_all_remaining |= unconditional == Some(true);
                        }
                    }
                    self.finish_branch();
                    if this_branch_chosen == Some(true) {
                        exhaustive = true;
                        break; // We definitely picked this branch if we got here, nothing below is reachable.
                    }
                }
                self.insert_binding_idx(
                    reachability_idx,
                    BindingExpect::BranchSuiteReachability {
                        suites: branch_suites.into_boxed_slice(),
                        skipped_tests: skipped_tests.into_boxed_slice(),
                    },
                );
                self.insert_binding_current(
                    tests_link,
                    Binding::UsageLink(LinkedKey::Expect(reachability_idx)),
                );
                // Create Exhaustive binding for type-based exhaustiveness checking.
                // This is done BEFORE finish_*_fork() so the binding exists in the right scope.
                // Only do this when there's no else clause (not syntactically exhaustive). The
                // check reads the path past the statement, on which the latest test is false, so
                // it sees what that test's negation narrows, such as a name it rules out through
                // a relation between two names.
                let exhaustive_key = if !exhaustive {
                    self.write_test_path(
                        mem::take(&mut latest_false_path),
                        NarrowUseLocation::End(if_range),
                    );
                    let narrow_entries = self.build_narrow_entries(&negated_prev_ops);
                    Some(self.insert_binding(
                        Key::Exhaustive(ExhaustivenessKind::IfElif, if_range),
                        Binding::Exhaustive(Box::new(ExhaustiveBinding {
                            kind: ExhaustivenessKind::IfElif,
                            narrow_entries,
                        })),
                    ))
                } else {
                    None
                };
                if exhaustive {
                    self.finish_exhaustive_fork();
                } else {
                    // The fall-through runs when the latest test is false.
                    let fall_through_key = match previous_test {
                        Some(test) => Some(self.insert_binding(
                            Key::BranchEnd(TextRange::empty(if_range.start())),
                            Binding::BranchEnd(Box::new(BranchEnd {
                                test,
                                runs_when: false,
                                last: exhaustive_key,
                            })),
                        )),
                        None => exhaustive_key,
                    };
                    self.finish_non_exhaustive_fork(&NarrowOps::new(), fall_through_key);
                }
                self.add_guarded_initializations(guarded_initializations);
                // Preserve the configured-environment termination without treating it as
                // universally unreachable. This keeps later bindings out of a dead branch
                // while suppressing diagnostics that only apply to code live in this config.
                if contains_environment_test_with_no_else
                    && !is_definitely_unreachable
                    && self.scopes.has_terminated()
                {
                    self.scopes
                        .mark_flow_termination(TerminationKind::StaticTest);
                    self.scopes.set_definitely_unreachable(false);
                }
            }
            // A `with` statement that the parser recovered without a context manager, such as
            // `with :`, runs its body alone.
            Stmt::With(x) if x.items.is_empty() => self.stmts(x.body, parent),
            Stmt::With(x) => {
                let kind = IsAsync::new(x.is_async);
                let with_range = x.range();
                // Whether the `with` itself is reachable, which we must record before
                // visiting the body: a terminator in the body marks the flow dead, and
                // we must not resurrect a flow that was already dead beforehand.
                let reachable = !self.scopes.is_definitely_unreachable();
                let mut facet_roots = WithFacetRoots::default();
                facet_roots.visit_body(&x.body);
                for item in &x.items {
                    facet_roots.visit_expr(&item.context_expr);
                    if let Some(target) = &item.optional_vars {
                        facet_roots.visit_expr(target);
                    }
                }
                let mut entry = None;
                let mut narrow_entry = None;
                let mut context_ranges = Vec::with_capacity(x.items.len());
                let mut item_ranges = Vec::with_capacity(x.items.len());
                let in_class_body = self.scopes.in_class_body();
                for mut item in x.items {
                    let item_range = item.range();
                    let expr_range = item.context_expr.range();
                    context_ranges.push(expr_range);
                    let mut context = self.declare_current_idx(Key::ContextExpr(expr_range));
                    self.ensure_expr(&mut item.context_expr, context.usage());
                    let context_idx = self.insert_binding_current(
                        context,
                        Binding::Expr(None, Box::new(item.context_expr)),
                    );
                    // Entering the manager may raise before its target is bound.
                    self.scopes.raise_point(Op::WithEnter);
                    // A manager cannot suppress its own failed entry, but it may suppress what
                    // assigning its target raises: that, evaluating, entering and assigning the
                    // later managers, and the body run inside its extent, so it starts a region of
                    // the statement's raise points once it is entered.
                    match &entry {
                        Some(entry) => self.scopes.enter_with_raise_region(entry),
                        None => {
                            let checkpoint = self.scopes.checkpoint();
                            self.scopes.enter_with_raise_region(&checkpoint);
                            entry = Some(checkpoint);
                        }
                    }
                    if let Some(mut opts) = item.optional_vars {
                        let make_binding = |ann| {
                            Binding::ContextValue(ann, context_idx, expr_range, kind, in_class_body)
                        };
                        self.bind_target_no_expr(&mut opts, &make_binding);
                    } else {
                        self.insert_binding(
                            Key::ContextValue(item_range),
                            Binding::ContextValue(
                                None,
                                context_idx,
                                expr_range,
                                kind,
                                in_class_body,
                            ),
                        );
                    }
                    if narrow_entry.is_none() {
                        // This manager cannot suppress its own failed entry; its as target
                        // exists on every continuation that this with can resume.
                        narrow_entry = Some(self.scopes.checkpoint());
                    }
                    item_ranges.push(item_range);
                }
                let entry = entry.expect("a `with` statement has a context manager");
                let managers = context_ranges.len();
                // Evaluating and entering these managers happens inside the extent of any
                // enclosing `with`, so an exception here is suppressible by those — which is
                // what makes the code after `with A(): with B(): return` reachable. Recorded
                // before pushing this statement's own frame, which cannot suppress its own
                // entry.
                self.scopes.record_may_raise_in_with();
                self.scopes.enter_with(managers);
                self.stmts(x.body, parent);
                let body_may_raise = self.scopes.exit_with();
                let raises = self.scopes.exit_with_raise_regions(managers);
                // The `k`-th region's points are those of assigning the `k`-th manager's target, of
                // evaluating, entering and exiting the next manager, and, for the last, of the
                // body: the managers up to the `k`-th may suppress them.
                let raises = raises
                    .into_iter()
                    .enumerate()
                    .map(|(k, raises)| {
                        let key_range = if k + 1 < managers {
                            item_ranges[k + 1]
                        } else {
                            with_range
                        };
                        (raises, key_range)
                    })
                    .collect();
                if body_may_raise || context_ranges.len() > 1 {
                    // Suppression can bypass guards after an earlier write or exception.
                    self.scopes.clear_relational_facts();
                }
                // An exception raised in the body may be suppressed by the context
                // manager, in which case control flow resumes after the `with`. That
                // depends on the type of `__exit__`, so defer the decision to solving.
                // A `return`/`break`/`continue` itself cannot be suppressed, but an
                // earlier exception may prevent the jump from executing.
                let terminated = self.scopes.has_terminated();
                // `has_terminated` also covers an exit taken under a static test, such as a
                // `sys.version_info` guard, which stays reportable-as-live by design. Only a
                // definite exit can make the code after this `with` dead, so the diagnostic
                // below uses the stronger flag. Read it before `resume_after_with` clears it.
                let definitely_terminated = self.scopes.is_definitely_unreachable();
                // A body that did not terminate syntactically may still end in a `Never`
                // expression, e.g. a `NoReturn` call, which raises or diverges.
                let body = if terminated {
                    None
                } else {
                    self.scopes.last_stmt_expr()
                };
                // `with A(), B():` enters B inside A's dynamic extent, so an exception from
                // evaluating or entering any manager after the first can be suppressed by an
                // earlier one, leaving the body — and its jump — unexecuted.
                let entering_may_raise = context_ranges.len() > 1;
                let suppressible = if terminated {
                    self.scopes.terminated_by_raise() || body_may_raise || entering_may_raise
                } else {
                    body.is_some()
                };
                // Where the body raises, the code after the statement runs if a manager suppresses
                // the exception, which depends on the type of `__exit__`: a body whose end is live
                // joins those states, and leaves that to solving. A class body takes the definitions
                // of its fields from the flow at its end, which the join would change even for a
                // manager that cannot suppress, so it does not join them.
                let joined = reachable && !terminated && body.is_none() && !in_class_body;
                // The managers' exits, which the gates below share, built where one needs them.
                let mut exits: Option<ManagerExits> = None;
                if let Some(narrow_entry) = narrow_entry {
                    if reachable
                        && !joined
                        && (self.scopes.terminated_by_raise()
                            || body_may_raise
                            || entering_may_raise)
                        && !facet_roots.unknown
                    {
                        let exits = exits.get_or_insert_with(|| {
                            ManagerExits::new(self.context_exits(&context_ranges, kind))
                        });
                        self.merge_with_narrows(
                            &narrow_entry,
                            &facet_roots.names,
                            with_range,
                            SuppressedException {
                                exits: exits.clone(),
                                body: None,
                            },
                        );
                    }
                    self.scopes.release(narrow_entry);
                }
                if joined {
                    self.join_suppressed_raises(&entry, raises, &context_ranges, kind, with_range);
                }
                self.scopes.release(entry);
                if reachable && suppressible {
                    let exits = exits.unwrap_or_else(|| {
                        ManagerExits::new(self.context_exits(&context_ranges, kind))
                    });
                    let key = self.insert_binding(
                        Key::SuppressedException(with_range),
                        Binding::SuppressedException(Box::new(SuppressedException {
                            exits: exits.clone(),
                            body,
                        })),
                    );
                    self.scopes.resume_after_with(key);
                    if definitely_terminated {
                        // The flow is now live again, but only conditionally. Let `stmts()`
                        // ask the solver whether the code that follows can really run.
                        self.pending_gate = Some(GateCondition::ManagerSuppresses { exits });
                    }
                }
            }
            Stmt::Match(x) => {
                self.stmt_match(x, parent);
            }
            Stmt::Raise(x) => {
                if let Some(mut exc) = x.exc {
                    let mut current = self.declare_current_idx(Key::UsageLink(x.range));
                    self.ensure_expr(&mut exc, current.usage());
                    let raised = if let Some(mut cause) = x.cause {
                        self.ensure_expr(&mut cause, current.usage());
                        RaisedException::WithCause(Box::new((*exc, *cause)))
                    } else {
                        RaisedException::WithoutCause(*exc)
                    };
                    let idx = self.insert_binding(
                        KeyExpect::CheckRaisedException(x.range),
                        BindingExpect::CheckRaisedException(raised),
                    );
                    self.insert_binding_current(
                        current,
                        Binding::UsageLink(LinkedKey::Expect(idx)),
                    );
                } else {
                    // If there's no exception raised, don't bother checking the cause.
                }
                self.scopes.raise_point(Op::Raise);
                self.scopes.record_try_exit(true);
                self.scopes.mark_flow_termination(TerminationKind::Raise);
            }
            Stmt::Try(x) => {
                self.scopes.enter_try();
                // Handlers can observe writes made before an exception, not just entry values.
                self.scopes.clear_relational_facts();
                // A `finally` body that assigns attributes directly initializes them on the paths
                // of the `return`s inside the statement too.
                let before_try = self.scopes.finally_return_statuses(&x.finalbody);
                let has_finally = !x.finalbody.is_empty();
                if has_finally {
                    self.scopes.enter_try_with_finally();
                }
                self.start_fork_and_branch(x.range);
                // A bare `except:` clause handles every exception that the body raises, and so
                // does one for the builtin `BaseException`. `except Exception:` lets through what
                // is not an `Exception`, such as the `SystemExit` that `sys.exit()` raises, so it
                // handles only some, and so, here, does a tuple. The clauses are tried in order,
                // and trying one raises where evaluating its expression raises or gives something
                // other than exception classes, which leaves the statement before the later
                // clauses are tried. So a clause handles every exception only after clauses that
                // name builtin exception classes, alone or in tuples.
                let is_builtin_exception = |ty: &Expr| {
                    matches!(ty, Expr::Name(name) if BUILTIN_EXCEPTIONS.contains(&name.id.as_str())
                        && self.scopes.is_builtins_name(&name.id, self.lookup, self.module_info.name()))
                };
                let catches_all = !x.is_star
                    && x.handlers
                        .iter()
                        .map(|ExceptHandler::ExceptHandler(handler)| handler.type_.as_deref())
                        .take_while(|ty| {
                            ty.is_none_or(|ty| match ty {
                                Expr::Tuple(tuple) => tuple.elts.iter().all(is_builtin_exception),
                                _ => is_builtin_exception(ty),
                            })
                        })
                        .any(|ty| {
                            ty.is_none_or(
                                |ty| matches!(ty, Expr::Name(name) if name.id == "BaseException"),
                            )
                        });
                self.scopes.enter_raise_region(has_finally, catches_all);

                // We branch before the body, conservatively assuming that any statement can fail
                // entry -> try -> else -> finally
                //   |                     ^
                //   ----> handler --------|

                // A name has a fallback only if every `except` clause binds it, because any of
                // them may be the one that handles the failed import. A `try` statement without
                // `except` clauses can't handle it, so its body doesn't count as a `try` body.
                let fallbacks = x
                    .handlers
                    .iter()
                    .map(|ExceptHandler::ExceptHandler(h)| {
                        Definitions::new(
                            &h.body,
                            self.module_info.name(),
                            self.module_info.path().is_init(),
                            self.scopes.in_module_scope(),
                            self.sys_info.dupe(),
                        )
                        .definitions
                        .into_iter()
                        .filter_map(|(name, d)| d.sites.binds_value().then_some(name))
                        .collect::<SmallSet<_>>()
                    })
                    .reduce(|all, next| {
                        all.into_iter().filter(|name| next.contains(name)).collect()
                    });
                let has_handlers = fallbacks.is_some();
                if let Some(fallbacks) = fallbacks {
                    self.scopes.enter_try_body(fallbacks);
                }
                self.stmts(x.body, parent);
                self.scopes.finish_raise_region_body();
                if has_handlers {
                    self.scopes.exit_try_body();
                }
                self.stmts(x.orelse, parent);
                self.finish_branch();
                // The `except` clauses see the states where the body may raise.
                let handler_start = x.handlers.first().map(|first| {
                    self.join_raise_points_for_handlers(TextRange::empty(first.start()))
                });

                // The exception classes of the clauses seen so far, which decide whether a
                // later clause can still be reached.
                let mut preceding: Vec<Idx<Key>> = Vec::new();
                for h in x.handlers {
                    self.start_branch();
                    if let Some(start) = &handler_start {
                        self.scopes.start_handler(start);
                    }
                    let range = h.range();
                    let h = h.except_handler().unwrap(); // Only one variant for now
                    let catches = match (&h.name, h.type_) {
                        (Some(name), Some(type_)) => {
                            let type_range = type_.range();
                            let classes = self.bind_exception_classes(*type_, x.is_star);
                            let handler = self
                                .declare_current_idx(Key::Definition(ShortIdentifier::new(name)));
                            self.bind_current_as(
                                name,
                                handler,
                                Binding::ExceptionHandler(classes.clone(), x.is_star, type_range),
                                FlowStyle::Other,
                            );
                            Some((ExceptClauseCatches::Classes(classes), type_range))
                        }
                        (None, Some(type_)) => {
                            let type_range = type_.range();
                            let classes = self.bind_exception_classes(*type_, x.is_star);
                            let handler = self.declare_current_idx(Key::Anon(range));
                            self.insert_binding_current(
                                handler,
                                Binding::ExceptionHandler(classes.clone(), x.is_star, type_range),
                            );
                            Some((ExceptClauseCatches::Classes(classes), type_range))
                        }
                        (Some(name), None) => {
                            // Must be a syntax error. But make sure we bind name to something.
                            let handler = self
                                .declare_current_idx(Key::Definition(ShortIdentifier::new(name)));
                            self.bind_current_as(
                                name,
                                handler,
                                Binding::Any(AnyStyle::Error),
                                FlowStyle::Other,
                            );
                            None
                        }
                        // A bare `except`, whose only source range is its keyword.
                        (None, None) => Some((
                            ExceptClauseCatches::Everything,
                            TextRange::at(range.start(), TextSize::of("except")),
                        )),
                    };
                    if let Some((catches, catches_range)) = catches {
                        // With no earlier clause and a single class, there is nothing that
                        // could already have been caught.
                        let could_be_caught_already = !preceding.is_empty()
                            || matches!(&catches, ExceptClauseCatches::Classes(cs) if cs.len() > 1);
                        if could_be_caught_already {
                            self.insert_binding(
                                KeyExpect::ExceptClauseReachability(catches_range),
                                BindingExpect::ExceptClauseReachability {
                                    catches: catches.clone(),
                                    preceding: preceding.clone().into_boxed_slice(),
                                    is_star: x.is_star,
                                    range: catches_range,
                                },
                            );
                        }
                        if let ExceptClauseCatches::Classes(classes) = catches {
                            preceding.extend(classes);
                        }
                    }

                    let exits_start = self.scopes.handler_exits_start();
                    self.stmts(h.body, parent);

                    if let Some(name) = &h.name {
                        // Handle the implicit delete Python performs when control leaves the
                        // `except` clause.
                        //
                        // Note that because there is no scoping, even if the name was defined above the
                        // try/except, it will be unbound below whenever that name was used for a handler.
                        //
                        // https://docs.python.org/3/reference/compound_stmts.html#except-clause
                        self.scopes.delete_handler_name(exits_start, &name.id);
                    }

                    self.finish_branch();
                }
                // The `finally` body also sees the states where the body, the `else` clause or an
                // `except` clause may raise.
                let raises = has_finally.then(|| self.scopes.finally_raise_paths());
                self.scopes.exit_raise_region();

                let finally_start = if let Some(raises) = raises {
                    self.finish_try_fork_with_finally(raises)
                } else {
                    self.finish_exhaustive_fork();
                    None
                };
                // What the `finally` body assigns matters only when a flow left the statement early.
                let finally_writes = finally_start.as_ref().map(|_| {
                    let mut facets = FacetWrites::default();
                    facets.visit_body(&x.finalbody);
                    let mut walrus_targets = WalrusTargets::new(matches!(
                        self.annotation_evaluation(),
                        Evaluation::Eager
                    ));
                    walrus_targets.visit_body(&x.finalbody);
                    FinallyWrites {
                        names: Definitions::new(
                            &x.finalbody,
                            self.module_info.name(),
                            self.module_info.path().is_init(),
                            self.scopes.in_module_scope(),
                            self.sys_info.dupe(),
                        )
                        .definitions
                        .into_keys()
                        .chain(walrus_targets.names)
                        .collect(),
                        facets: facets.0,
                    }
                });
                self.scopes.enter_finally();
                // A finally suite executes before control leaves a terminating try/except,
                // so bind it as reachable and put the termination back afterwards. Leave a
                // flow that did not terminate alone, so that a `finally` which itself
                // terminates keeps its own termination.
                let termination = if self.scopes.is_definitely_unreachable() {
                    Some(self.scopes.take_termination())
                } else {
                    None
                };
                // The `finally` body also runs when the last statement before it raises, so a
                // leading `return` must not take that statement's termination key.
                if has_finally {
                    self.scopes.set_last_stmt_expr(None);
                }
                let returns =
                    before_try.map(|before_try| (before_try, self.scopes.take_method_returns()));
                self.stmts(x.finalbody, parent);
                if let Some((finally_start, finally_writes)) = finally_start.zip(finally_writes) {
                    self.finish_finally(finally_start, &finally_writes, x.range);
                }
                if let Some((before_try, returns)) = returns {
                    self.scopes.finish_try_returns(before_try, returns);
                }
                if let Some(termination) = termination {
                    self.scopes.restore_termination(termination);
                }
                self.scopes.exit_finally();
                self.scopes.exit_try();
            }
            Stmt::Assert(x) => {
                self.assert(
                    x.range(),
                    *x.test,
                    x.msg.map(|m| AssertMessage::OnFailure(*m)),
                );
            }
            Stmt::Import(x) => {
                for x in x.names {
                    // Each module is imported after the names before it are bound.
                    self.scopes.raise_point(Op::Import);
                    let m = ModuleName::from_name(&x.name.id);
                    let bound_name = x
                        .asname
                        .as_ref()
                        .map_or_else(|| m.first_component(), |asname| asname.id.clone());
                    let is_optional_import = self.scopes.has_try_fallback(&bound_name);
                    // A `__files__`/`__recursefiles__` directory import names a directory
                    // rather than a module on disk, so it has no missing-module diagnostic.
                    // Every import still binds a name, which the static definitions
                    // pass has already declared; skipping the binding would leave that
                    // declaration without one.
                    let diagnostic = self.module_diagnostic(m, x.range, is_optional_import, false);

                    match x.asname {
                        Some(asname) => {
                            // `import X as X` is an explicit re-export per Python typing spec.
                            // Don't flag it as unused.
                            if asname.id == x.name.id {
                                self.scopes.register_reexport_import(&asname);
                            } else {
                                self.scopes.register_import(&asname);
                            }
                            // `import foo as f` also sees the submodules already imported
                            // through the name `foo`. A dotted `import foo.bar as fb` binds
                            // `foo.bar` itself, so it has nothing to inherit.
                            let module_key = if m.as_str().contains('.') {
                                None
                            } else {
                                self.scopes
                                    .existing_module_import_at(&m.first_component())
                                    .map(|idx| self.flow_idx_key(&m.first_component(), idx))
                            };
                            self.bind_definition(
                                &asname,
                                Binding::Module(Box::new((
                                    m,
                                    m.components().into_boxed_slice(),
                                    module_key,
                                    diagnostic,
                                ))),
                                FlowStyle::ImportAs(m),
                            );
                        }
                        None => {
                            let first = m.first_component();
                            let root = ModuleName::from_name(&first);
                            // A plain `import foo` adds no submodule, so aliases of `foo` keep
                            // their current binding.
                            if m.as_str().contains('.') {
                                for (alias, alias_key) in self.scopes.module_aliases_at(root) {
                                    let alias_key = self.flow_idx_key(&alias, alias_key);
                                    let key = self.insert_binding(
                                        Key::ModuleAlias(Box::new((alias.clone(), x.name.range))),
                                        Binding::Module(Box::new((
                                            m,
                                            Box::new([first.clone()]),
                                            Some(alias_key),
                                            None,
                                        ))),
                                    );
                                    self.bind_name(&alias, key, FlowStyle::ImportAs(root));
                                }
                            }
                            let module_key = self
                                .scopes
                                .existing_module_import_at(&first)
                                .map(|idx| self.flow_idx_key(&first, idx));
                            let key = self.insert_binding(
                                Key::Import(Box::new((first.clone(), x.name.range))),
                                Binding::Module(Box::new((
                                    m,
                                    Box::new([first.clone()]),
                                    module_key,
                                    diagnostic,
                                ))),
                            );
                            // Register the import using the first component (e.g., "os" from "os.path")
                            // since that's the name that gets bound and used in code
                            self.scopes.register_import(&Identifier {
                                node_index: x.name.node_index.clone(),
                                id: first.clone(),
                                range: x.name.range,
                            });
                            self.bind_name(&first, key, FlowStyle::MergeableImport(m));
                        }
                    }
                }
            }
            Stmt::ImportFrom(x) => {
                self.scopes.raise_point(Op::Import);
                if let Some(m) = self.module_info.name().new_maybe_relative(
                    self.module_info.path().is_init(),
                    x.level,
                    x.module.as_ref().map(|x| &x.id),
                ) {
                    self.bind_module_exports(x, m);
                } else {
                    self.error(
                        x.range,
                        ErrorKind::MissingImport,
                        format!(
                            "Could not resolve relative import `{}`",
                            ".".repeat(x.level as usize)
                        ),
                    );
                    self.bind_unimportable_names(&x, true);
                }
            }
            Stmt::Global(x) => {
                for name in x.names {
                    self.declare_mutable_capture(&name, MutableCaptureKind::Global);
                }
            }
            Stmt::Nonlocal(x) => {
                for name in x.names {
                    self.declare_mutable_capture(&name, MutableCaptureKind::Nonlocal);
                }
            }
            // Handle special import function calls. These are statement-level calls like:
            //   import_thrift("path/to/file.thrift", "*")  → from path.to.file.thrift import *
            //   import_thrift("path/to/file.thrift", "mod") → import path.to.file.thrift as mod
            //   import_python("path/to/module.cinc", "*")  → from path.to.module.cinc import *
            Stmt::Expr(stmt_expr)
                if matches!(&*stmt_expr.value,
                    Expr::Call(ExprCall { func, arguments: Arguments { args, keywords, .. }, .. })
                    if matches!(&**func, Expr::Name(name) if is_special_import_function(&name.id))
                    && keywords.is_empty()
                    && !args.is_empty()
                ) =>
            {
                let expr_range = stmt_expr.range;
                let Expr::Call(mut call) = *stmt_expr.value else {
                    unreachable!("guarded by matches! above")
                };
                let Expr::Name(name) = &*call.func else {
                    unreachable!("guarded by matches! above")
                };
                self.insert_binding(Key::StmtExpr(expr_range), Binding::None);
                // Pass name.range (the range of `import_thrift`), not expr_range
                // (the range of the full call expression). The definitions phase
                // uses the function name range for DefinitionStyle::Import, so
                // the binding phase must use the same range to produce matching keys.
                let name_range = name.range;
                self.handle_special_import_call(name_range, &mut call.arguments.args);
            }
            Stmt::Expr(stmt_expr)
                if matches!(&*stmt_expr.value,
                    Expr::Call(ExprCall { func, arguments: Arguments { args, .. }, .. })
                    if matches!(&**func, Expr::Name(name) if name.id.as_str() == "prod_assert")
                    && (args.len() == 1 || args.len() == 2)
                ) =>
            {
                // Destructure in body; the guard already verified the shape.
                let expr_range = stmt_expr.range;
                let Expr::Call(call) = *stmt_expr.value else {
                    unreachable!("guarded by matches! above")
                };
                let call_range = call.range();
                let args = call.arguments.args;
                let (test, msg) = if args.len() == 1 {
                    (args[0].clone(), None)
                } else if args.len() == 2 {
                    (args[0].clone(), Some(args[1].clone()))
                } else {
                    unreachable!("args.len() can only be 1 or 2")
                };
                self.insert_binding(Key::StmtExpr(expr_range), Binding::None);
                self.assert(call_range, test, msg.map(AssertMessage::Always));
            }
            Stmt::Expr(mut x) => {
                let mut current = self.declare_current_idx(Key::StmtExpr(x.value.range()));
                self.ensure_expr(&mut x.value, current.usage());
                let special_export = if let Expr::Call(ExprCall { func, .. }) = &*x.value {
                    self.as_special_export(func)
                } else {
                    None
                };
                // Rebind bare-name receivers after in-place column mutations.
                let mutated_receiver = if let Expr::Call(call) = &*x.value
                    && let Expr::Attribute(func) = &*call.func
                    && let Expr::Name(receiver) = &*func.value
                    && let Some(kind) =
                        polars_column_mutation(func.attr.id.as_str(), &call.arguments)
                {
                    Some((receiver.id.clone(), func.attr.range, kind))
                } else {
                    None
                };
                // PyTorch nn.Module registers buffers and parameters as instance attributes.
                // Collect literal-name candidates now; solving later verifies nn.Module ancestry.
                if let Expr::Call(call) = x.value.as_ref()
                    && let Expr::Attribute(func) = call.func.as_ref()
                    && let Some(kind) =
                        NNModuleRegistrationKind::from_method_name(func.attr.id.as_str())
                {
                    let value_keyword = kind.value_parameter_name();
                    let name = call.arguments.args.first().or_else(|| {
                        call.arguments.keywords.iter().find_map(|keyword| {
                            (keyword
                                .arg
                                .as_ref()
                                .is_some_and(|arg| arg.as_str() == "name"))
                            .then_some(&keyword.value)
                        })
                    });
                    let value = call.arguments.args.get(1).or_else(|| {
                        call.arguments.keywords.iter().find_map(|keyword| {
                            (keyword
                                .arg
                                .as_ref()
                                .is_some_and(|arg| arg.as_str() == value_keyword))
                            .then_some(&keyword.value)
                        })
                    });
                    if let (Some(Expr::StringLiteral(name)), Some(value)) = (name, value) {
                        self.scopes.record_nn_module_registration(
                            &func.value,
                            Name::new(name.value.to_str()),
                            kind,
                            value.clone(),
                        );
                    }
                }
                // `object.__setattr__(self, "attr", value)` and `setattr(self, "attr", value)`
                // initialize instance attributes the same way `self.attr = value` does.
                // Frozen dataclasses commonly use this pattern in `__init__`.
                if let Expr::Call(call) = x.value.as_ref()
                    && call.arguments.keywords.is_empty()
                    && let [
                        receiver @ Expr::Name(_),
                        Expr::StringLiteral(attr_name),
                        value,
                    ] = &*call.arguments.args
                    && !value.is_starred_expr()
                {
                    let is_object_setattr = matches!(
                        call.func.as_ref(),
                        Expr::Attribute(func)
                            if func.attr.id.as_str() == "__setattr__"
                                && self.as_special_export(&func.value)
                                    == Some(SpecialExport::BuiltinsObject)
                    );
                    let is_builtin_setattr = special_export == Some(SpecialExport::SetAttr);
                    // A field definition must spell the runtime name as an unchanged source identifier.
                    if (is_object_setattr || is_builtin_setattr)
                        && let Some(literal) = attr_name.as_single_part_string()
                        && self.module_info.code_at(literal.content_range())
                            == literal.value.as_ref()
                        && let Ok(Expr::Name(name)) =
                            Ast::parse_expr(literal.value.as_ref(), TextSize::new(0))
                        && name.id.as_str() == literal.value.as_ref()
                        && !Ast::is_mangled_attr(&name.id)
                    {
                        let name = Identifier::new(name.id, literal.content_range());
                        if self.scopes.record_self_attr_assign_named(
                            SelfAttrAssignTarget {
                                receiver,
                                name: &name,
                                instance_only: is_object_setattr,
                            },
                            ExprOrBinding::Expr(value.clone()),
                            None,
                            true,
                        ) && let Some(literals) = &mut self.setattr_name_literals
                        {
                            literals.push((name, receiver.range()));
                        }
                    }
                }
                let key = self
                    .insert_binding_current(current, Binding::StmtExpr(x.value, special_export));
                // Track this StmtExpr as the trailing statement for type-based termination
                self.scopes.set_last_stmt_expr(Some(key));
                if let Some((name, range, kind)) = mutated_receiver {
                    let mut narrow_ops = NarrowOps::new();
                    narrow_ops.0.insert(
                        name,
                        (
                            NarrowOp::Atomic(None, AtomicNarrowOp::PolarsColumnMutation(kind)),
                            range,
                        ),
                    );
                    self.bind_narrow_ops(&narrow_ops, NarrowUseLocation::Span(range));
                }
            }
            Stmt::Pass(_) => { /* no-op */ }
            Stmt::Break(x) => {
                // PEP 765: Disallow break in finally block if not inside a nested loop
                if self.sys_info.version().at_least(3, 14)
                    && self.scopes.in_finally()
                    && !self.scopes.loop_protects_from_finally_exit()
                {
                    self.error(
                        x.range,
                        ErrorKind::InvalidSyntax,
                        "`break` in a `finally` block will silence exceptions".to_owned(),
                    );
                }
                self.add_loop_exitpoint(LoopExit::Break);
            }
            Stmt::Continue(x) => {
                // PEP 765: Disallow continue in finally block if not inside a nested loop
                if self.sys_info.version().at_least(3, 14)
                    && self.scopes.in_finally()
                    && !self.scopes.loop_protects_from_finally_exit()
                {
                    self.error(
                        x.range,
                        ErrorKind::InvalidSyntax,
                        "`continue` in a `finally` block will silence exceptions".to_owned(),
                    );
                }
                self.add_loop_exitpoint(LoopExit::Continue);
            }
            Stmt::IpyEscapeCommand(x) => {
                if self.module_info.is_notebook() {
                    // No-op
                } else {
                    self.error(
                        x.range,
                        ErrorKind::Unsupported,
                        "IPython escapes are not supported".to_owned(),
                    )
                }
            }
        }
    }

    fn module_diagnostic(
        &self,
        module_name: ModuleName,
        range: TextRange,
        is_optional_import: bool,
        is_relative_import: bool,
    ) -> Option<ModuleDiagnostic> {
        if is_directory_import(module_name) {
            None
        } else {
            Some(ModuleDiagnostic {
                range,
                is_optional_import,
                is_in_type_checking_block: self.type_checking_depth > 0,
                is_relative_import,
            })
        }
    }

    fn import_fallback(
        &self,
        range: TextRange,
        bound_name: &Name,
        is_relative_import: bool,
    ) -> ImportFallback {
        ImportFallback {
            diagnostic: ModuleDiagnostic {
                range,
                is_optional_import: self.scopes.has_try_fallback(bound_name),
                is_in_type_checking_block: self.type_checking_depth > 0,
                is_relative_import,
            },
        }
    }

    fn bind_module_exports(&mut self, x: StmtImportFrom, m: ModuleName) {
        let module_range = x.range;
        let is_relative_import = x.level > 0;
        // A statement with no names failed to parse, so it has no fallback to check.
        let is_optional_import = !x.names.is_empty()
            && x.names.iter().all(|a| {
                self.scopes
                    .has_try_fallback(&a.asname.as_ref().unwrap_or(&a.name).id)
            });
        // Single solve-time module-existence check per `from X import …`
        // statement. Surfaces a `MissingImport` (or other find-error)
        // diagnostic for `X` without firing bind-time `module_exists`,
        // and covers all shapes uniformly: named imports, wildcards
        // (where the bind-time `get_wildcard` may have silently returned
        // `None` because `X` doesn't exist), and parse-failed forms with
        // no names. Nothing consumes the resulting module type — the
        // binding exists only so its solver emits the diagnostic.
        self.insert_binding(
            Key::Import(Box::new((m.first_component(), module_range))),
            Binding::Module(Box::new((
                m,
                m.components().into_boxed_slice(),
                None,
                self.module_diagnostic(m, module_range, is_optional_import, is_relative_import),
            ))),
        );
        for (i, x) in x.names.into_iter().enumerate() {
            // The module is imported before any name is bound, and each name after the ones
            // before it.
            if i > 0 {
                self.scopes.raise_point(Op::FromImportName);
            }
            if &x.name == "*" {
                let Some(wildcards) = self.lookup.get_wildcard(m) else {
                    continue;
                };
                for name in wildcards.iter_hashed() {
                    let key = Key::Import(Box::new((name.into_key().clone(), x.range)));
                    let val = if self.lookup.export_exists(m, &name) {
                        Binding::synthetic_import(m, name.into_key().clone())
                    } else {
                        if !self.scopes.is_unreachable_from_static_test() {
                            self.error(
                                x.range,
                                ErrorKind::MissingModuleAttribute,
                                format!("Could not import `{name}` from `{m}`"),
                            );
                        }
                        Binding::Any(AnyStyle::Error)
                    };
                    let key = self.insert_binding(key, val);
                    // Register the imported name from wildcard imports
                    self.scopes.register_import_with_star(&Identifier {
                        node_index: AtomicNodeIndex::default(),
                        id: name.into_key().clone(),
                        range: x.range,
                    });
                    self.bind_name(
                        name.key(),
                        key,
                        FlowStyle::Import(m, name.into_key().clone()),
                    );
                }
            } else {
                // `from X import Y as Y` is an explicit re-export per Python typing spec.
                // Check this before consuming x.asname.
                let alias = match &x.asname {
                    None => ImportAlias::NoAlias,
                    Some(asname) if asname.id == x.name.id => ImportAlias::SameName(x.name.range),
                    Some(_) => ImportAlias::Renamed(x.name.range),
                };
                let asname = x.asname.unwrap_or_else(|| x.name.clone());
                let val = Binding::Import(Box::new(ImportBinding {
                    module: m,
                    name: x.name.id.clone(),
                    alias,
                    check_deprecated: Some(x.range),
                    fallback: Some(self.import_fallback(x.range, &asname.id, is_relative_import)),
                }));
                // __future__ imports have side effects even if not explicitly used,
                // so we skip the unused import check for them.
                // See: https://typing.python.org/en/latest/spec/distributing.html#import-conventions
                if m == ModuleName::future() {
                    self.scopes.register_future_import(&asname);
                    if x.name.id.as_str() == "annotations" {
                        self.scopes.set_has_future_annotations();
                    }
                } else if matches!(alias, ImportAlias::SameName(_)) {
                    self.scopes.register_reexport_import(&asname);
                } else {
                    self.scopes.register_import(&asname);
                }
                self.bind_definition(&asname, val, FlowStyle::Import(m, x.name.id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ruff_python_ast::PySourceType;

    use super::*;

    #[test]
    fn with_facet_roots_track_targets_not_reads() {
        let (ast, errors, _) = Ast::parse(
            "print(obj.value, factory().value, table[0], [1][0])\ndef read():\n    print(factory().value)\n",
            PySourceType::Python,
        );
        assert!(errors.is_empty());
        let mut roots = WithFacetRoots::default();
        roots.visit_body(&ast.body);
        assert!(roots.names.is_empty());
        assert!(
            !roots.unknown,
            "unknown load roots do not block narrow repair"
        );

        for source in [
            "obj.value = 1",
            "obj.value: int = 1",
            "obj.value += 1",
            "del obj.value",
            "for obj.value in [1]:\n    pass",
            "with manager() as obj.value:\n    pass",
            "(obj.value, local) = (1, 2)",
            "[1 for obj.value in [1]]",
            "def write():\n    obj.value = 1",
        ] {
            let (ast, errors, _) = Ast::parse(source, PySourceType::Python);
            assert!(errors.is_empty(), "{source}");
            let mut roots = WithFacetRoots::default();
            roots.visit_body(&ast.body);
            assert_eq!(roots.names.len(), 1, "{source}");
            assert!(roots.names.contains(&Name::new_static("obj")), "{source}");
            assert!(!roots.unknown, "{source}");
        }
        for source in [
            "table[0] = 1",
            "table[0] += 1",
            "del table[0]",
            "with manager() as table[0]:\n    pass",
        ] {
            let (ast, errors, _) = Ast::parse(source, PySourceType::Python);
            assert!(errors.is_empty(), "{source}");
            let mut roots = WithFacetRoots::default();
            roots.visit_body(&ast.body);
            assert!(roots.names.contains(&Name::new_static("table")), "{source}");
            assert!(!roots.unknown, "{source}");
        }
        let (ast, errors, _) = Ast::parse("factory().value = 1", PySourceType::Python);
        assert!(errors.is_empty());
        let mut roots = WithFacetRoots::default();
        roots.visit_body(&ast.body);
        assert!(
            roots.unknown,
            "unknown write roots conservatively block narrow repair"
        );
    }
}
