/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Microbenchmarks for Pyrefly type checking, run with the `criterion` benchmark
//! harness.
//!
//! Each case builds a synthetic Python snippet that stresses one part of the
//! checker (enum member resolution, enum value access, exhaustiveness, protocol
//! structural matching, type-parameter defaults, narrowing, gradual-typing calls,
//! type-variable joins, inferred typed dicts, unions of typed dicts, overload
//! resolution, nested generic
//! construction, the
//! Polars/pandas schema-tracking dispatch chain run against non-DataFrame receivers,
//! comment-heavy source, a cycle of inferred return types, and a module that
//! mixes common patterns)
//! and times a single in-memory check of it. `SHARED_STATE`
//! pre-initializes the stdlib once, so only the snippet's check is measured, and
//! each case asserts its expected error count before it is measured, so a scenario
//! that stops exercising the intended path fails loudly instead of silently
//! measuring nothing.
//!
//! Build mode matters: must be optimized. Buck requires `@fbcode//mode/opt`
//! (or `opt-clang-thinlto` for final numbers); Cargo `cargo bench` builds the
//! optimized bench profile (release-like) by default, `cargo run` needs `--release`.
//!
//! Run with cargo: `cargo bench -p pyrefly --bench micro`
//! Run with buck: `buck run @fbcode//mode/opt fbcode//pyrefly/pyrefly:micro_bench -- --bench`

use std::collections::HashSet;
use std::fmt::Write as _;
use std::hint::black_box;
use std::iter;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;

use criterion::Bencher;
use criterion::Criterion;
use criterion::Throughput;
use criterion::criterion_group;
use criterion::criterion_main;
use dupe::Dupe;
use pyrefly::library::library::library::library::FileContents;
use pyrefly::library::library::library::library::Require;
use pyrefly::library::library::library::library::State;
use pyrefly::library::library::library::library::UseDefBench;
use pyrefly_build::handle::Handle;
use pyrefly_config::config::ConfigFile;
use pyrefly_config::error_kind::ErrorKind;
use pyrefly_config::error_kind::Severity;
use pyrefly_config::finder::ConfigFinder;
use pyrefly_python::module_name::ModuleName;
use pyrefly_python::module_path::ModulePath;
use pyrefly_python::sys_info::PythonPlatform;
use pyrefly_python::sys_info::PythonVersion;
use pyrefly_python::sys_info::SysInfo;
use pyrefly_util::arc_id::ArcId;
use pyrefly_util::suggest::Candidate;
use pyrefly_util::suggest::best_suggestion;
use pyrefly_util::suggest::char_mask;
use pyrefly_util::thread_pool::ThreadCount;
use pyrefly_util::timer::set_timing_enabled;
use ruff_python_ast::name::Name;

const BENCH_FILE: &str = "bench.py";

/// Single-threaded state with stdlib pre-initialized.
static SHARED_STATE: LazyLock<State> = LazyLock::new(|| {
    // Disable the type checker's profiling timers: each `Instant::now()` is a
    // `clock_gettime` syscall under instrumentation and the benchmark doesn't need them.
    set_timing_enabled(false);
    let sys_info = SysInfo::new(PythonVersion::default(), PythonPlatform::default());
    let config = {
        let mut c = ConfigFile::default();
        c.python_environment.python_version = Some(PythonVersion::default());
        c.python_environment.python_platform = Some(PythonPlatform::default());
        // Skip interpreter discovery: `configure()` otherwise spawns `python3` to
        // probe site-packages. The snippets only use stdlib from bundled typeshed.
        c.interpreters.skip_interpreter_query = true;
        c.python_environment.site_package_path = Some(Vec::new());
        c.root
            .errors
            .get_or_insert_default()
            .set_error_severity(ErrorKind::ImplicitAnyLambda, Severity::Error);
        c.configure();
        ArcId::new(c)
    };
    let finder = ConfigFinder::new_constant(config);
    // Inline (no rayon pool): a pooled run would block this thread on a `futex`
    // while a worker does the check. Inline keeps the whole check on this thread.
    let state = State::new(finder, ThreadCount::Inline);
    // Force stdlib init by running an empty module.
    let h = Handle::new(
        ModuleName::from_str("_bench_init"),
        ModulePath::memory(PathBuf::from("_bench_init.py")),
        sys_info,
    );
    let mut t = state.new_committable_transaction(Require::Errors, None);
    t.as_mut().set_memory(vec![(
        PathBuf::from("_bench_init.py"),
        Some(Arc::new(FileContents::from_source(String::new()))),
    )]);
    t.as_mut().run(&[h], Require::Errors, None);
    state.commit_transaction(t, None);
    state
});

fn check_module(code: Arc<FileContents>, module: &str, path: &str) -> usize {
    check_module_at(code, module, path, Require::Errors)
}

/// Check a module at a given require level.
///
/// Below `Require::Errors` the module is loaded with `ErrorStyle::Never`, so
/// every error it produces is discarded. It is still bound: binding is what
/// produces the types a dependent module reads, and binding is also where an
/// unresolved name is noticed. Work done there on behalf of an error is
/// therefore still reachable at this level, and still thrown away.
fn check_module_at(code: Arc<FileContents>, module: &str, path: &str, require: Require) -> usize {
    check_module_error_counts(code, module, path, require).0
}

fn check_module_error_counts(
    code: Arc<FileContents>,
    module: &str,
    path: &str,
    require: Require,
) -> (usize, usize) {
    let sys_info = SysInfo::new(PythonVersion::default(), PythonPlatform::default());
    let h = Handle::new(
        ModuleName::from_str(module),
        ModulePath::memory(PathBuf::from(path)),
        sys_info,
    );
    let mut t = SHARED_STATE.transaction();
    t.set_memory(vec![(PathBuf::from(path), Some(code))]);
    t.run(&[h.dupe()], require, None);
    let errors = t.get_errors([&h]);
    let collected = errors.collect_errors();
    (collected.ordinary.len(), collected.disabled.len())
}

/// Join a range `0..n` into a single string, formatting each index with `f` and
/// separating with `sep`. Most snippet generators are just a few of these joins
/// stitched together with fixed headers.
fn joined(n: usize, sep: &str, mut f: impl FnMut(usize) -> String) -> String {
    let mut out = String::new();
    for i in 0..n {
        if i != 0 {
            out.push_str(sep);
        }
        out.push_str(&f(i));
    }
    out
}

/// Enum with `count` members followed by a read of every member. Exercises enum
/// member resolution; well-typed, so no errors.
fn enum_member_reads(count: usize) -> String {
    let members = joined(count, "\n", |i| format!("    K{i} = {i}"));
    let reads = joined(count, "\n", |i| format!("_ = Palette.K{i}"));
    format!("from enum import Enum\nclass Palette(Enum):\n{members}\n{reads}")
}

/// Enum with `count` members followed by one `.value` access through the enum
/// instance type. The resulting type is the union of all member value literals.
fn enum_value_access_source(count: usize) -> String {
    let members = joined(count, "\n", |i| format!("    K{i} = \"V{i}\""));
    format!(
        "from enum import Enum\nclass Palette(Enum):\n{members}\n\
         def read(member: Palette) -> object:\n    return member.value"
    )
}

/// Exhaustive `match` over a `count`-member enum with `assert_never` in the
/// wildcard arm. Because every member is covered, the wildcard is unreachable
/// and the snippet type checks clean.
fn exhaustive_match(count: usize) -> String {
    let members = joined(count, "\n", |i| format!("    S{i} = {i}"));
    let arms = joined(count, "\n", |i| {
        format!("        case Phase.S{i}:\n            return {i}")
    });
    format!(
        "from enum import Enum\nfrom typing import assert_never\n\
         class Phase(Enum):\n{members}\n\
         def classify(p: Phase) -> int:\n    match p:\n{arms}\n        case _:\n            assert_never(p)"
    )
}

/// `matches` non-exhaustive matches over `int`, each with `arms` literal cases.
/// The open-type diagnostic is disabled by default, so all exhaustiveness work
/// performed for these matches is discarded.
fn disabled_open_match_exhaustiveness(matches: usize, arms: usize) -> String {
    let arms = joined(arms, "\n", |i| {
        format!("        case {i}:\n            return {i}")
    });
    joined(matches, "\n", |i| {
        format!("def classify_{i}(value: int) -> int:\n    match value:\n{arms}\n    return -1\n")
    })
}

/// A `Protocol` with `methods` members and a class implementing all of them with
/// the wrong return type, assigned to the protocol `bindings` times. Each binding
/// is one structural-mismatch error, so the snippet is expected to report
/// exactly `bindings` errors.
fn protocol_binding_mismatch(methods: usize, bindings: usize) -> String {
    let decls = joined(methods, "\n", |i| {
        format!("    def step{i}(self) -> int: ...")
    });
    let wrong = joined(methods, "\n", |i| {
        format!("    def step{i}(self) -> str:\n        return \"\"")
    });
    let uses = joined(bindings, "\n", |i| format!("bound{i}: Runner = Concrete()"));
    format!(
        "from typing import Protocol\n\
         class Runner(Protocol):\n{decls}\n\
         class Concrete:\n{wrong}\n{uses}"
    )
}

/// Union of `count` dataclasses read back through an exhaustive class-pattern
/// `match`. Exercises union construction plus pattern narrowing; no errors.
fn union_pattern_read(count: usize) -> String {
    let classes = joined(count, "\n", |i| {
        format!("@dataclass\nclass Node{i}:\n    weight: int")
    });
    let members = joined(count, " | ", |i| format!("Node{i}"));
    let arms = joined(count, "\n", |i| {
        format!("        case Node{i}():\n            return node.weight")
    });
    format!(
        "from dataclasses import dataclass\n{classes}\n\
         def total(node: {members}) -> int:\n    match node:\n{arms}"
    )
}

/// An `if`/`elif` `isinstance` ladder narrowing a union of `count` classes down
/// to a `str` return. Exercises isinstance-based narrowing; no errors.
fn isinstance_chain(count: usize) -> String {
    let classes = joined(count, "\n", |i| format!("class Tag{i}: ..."));
    let members = joined(count, " | ", |i| format!("Tag{i}"));
    let branches = joined(count, "\n", |i| {
        let kw = if i == 0 { "if" } else { "elif" };
        format!("    {kw} isinstance(value, Tag{i}):\n        return \"Tag{i}\"")
    });
    format!(
        "{classes}\n\
         def name_of(value: {members}) -> str:\n{branches}\n    return \"unknown\""
    )
}

/// `count` repeated `assert x.a is not None` at module scope: a long chain of narrows of one
/// attribute of one name, each read of which looks for where the name's value starts. No errors.
fn repeated_narrows(count: usize) -> String {
    let asserts = joined(count, "\n", |_| "assert x.a is not None".to_owned());
    format!("class Foo:\n    a: int | None = None\nx = Foo()\n{asserts}")
}

/// A function that stores `count` distinct keys of a dict in turn, a long chain of writes whose
/// facets grow with every store, and returns the first and the last key, demanded by an earlier
/// function before the body is checked. No errors.
fn distinct_stores(count: usize) -> String {
    let stores = joined(count, "\n", |i| format!("    x[\"k{i}\"] = 1"));
    format!(
        "def g(x: dict[str, int | None]):\n    return f(x)\n\
         def f(x: dict[str, int | None]):\n{stores}\n    return x[\"k0\"], x[\"k{}\"]",
        count - 1
    )
}

/// A function whose loop body makes `count` identical writes to one attribute, then writes
/// another, demanded by an earlier function before its body: the entries of the loop body form one
/// strongly connected component. No errors.
fn loop_of_identical_stores(count: usize) -> String {
    let stores = joined(count, "\n", |_| "        x.b = 1".to_owned());
    format!(
        "class Foo:\n    a: int = 0\n    b: int = 0\n\
         def g(x: Foo, flag: bool):\n    return f(x, flag)\n\
         def f(x: Foo, flag: bool):\n    x.a = 7\n    while flag:\n{stores}\n        x.a = 2\n    return x.a"
    )
}

/// A function whose loop body narrows one attribute `count` times, then writes it, demanded by an
/// earlier function before its body: each read in the loop looks for where the name's value starts,
/// at the loop's head. No errors.
fn loop_of_repeated_narrows(count: usize) -> String {
    let asserts = joined(count, "\n", |_| "        assert x.a is not None".to_owned());
    format!(
        "class Foo:\n    a: int | None = None\n\
         def g(x: Foo, items: list[int]):\n    return f(x, items)\n\
         def f(x: Foo, items: list[int]):\n    for _ in items:\n{asserts}\n        x.a = None\n    return x.a"
    )
}

/// A function made of `count` consecutive copies of `statement`, each of which writes one attribute
/// with the value in place of `{value}`, demanded by an earlier function before its body: each copy
/// joins its paths into the name's chain. With `erroring`, each write assigns a value of the wrong
/// type and is reported.
fn joined_writes(count: usize, statement: &str, erroring: bool) -> String {
    let value = if erroring { "\"\"" } else { "1" };
    let statements = joined(count, "\n", |_| statement.replace("{value}", value));
    format!(
        "from contextlib import nullcontext, suppress\n\
         class Foo:\n    a: int = 0\n\
         def g(x: Foo, c: bool):\n    return f(x, c)\n\
         def f(x: Foo, c: bool):\n{statements}\n    return x.a"
    )
}

/// A `*args: Any` function invoked with `count` positional int literals. Gradual
/// typing accepts the call, so no errors.
fn variadic_any_call(count: usize) -> String {
    let args = joined(count, ", ", |i| i.to_string());
    format!("from typing import Any\ndef accept(*args: Any) -> None: ...\naccept({args})")
}

/// A generic function with `count` `T`-typed parameters called with a rotating
/// mix of literal types, forcing the solver to join them into a single `T`. No
/// errors.
fn typevar_join(count: usize) -> String {
    let params = joined(count, ", ", |i| format!("p{i}: T"));
    let args = joined(count, ", ", |i| match i % 4 {
        0 => i.to_string(),
        1 => format!("\"lit{i}\""),
        2 => format!("{i}.25"),
        _ => "False".to_owned(),
    });
    format!(
        "from typing import TypeVar\nT = TypeVar(\"T\")\ndef unify({params}) -> T: ...\nunify({args})"
    )
}

/// A dict literal with `count` string keys and rotating value types, which
/// Pyrefly infers as an anonymous TypedDict. Exercises that inference; no errors.
fn inferred_typed_dict(count: usize) -> String {
    let entries = joined(count, ", ", |i| {
        let value = match i % 4 {
            0 => i.to_string(),
            1 => format!("\"val{i}\""),
            2 => "True".to_owned(),
            _ => "None".to_owned(),
        };
        format!("\"field{i}\": {value}")
    });
    format!("mapping = {{{entries}}}")
}

/// A union of `members` TypedDicts whose fields refer back to the union, followed by
/// `body`. Libraries that describe a schema this way make checks against the union
/// expensive if they scale with the number of members times the size of each
/// member's fields.
fn typed_dict_union(members: usize, body: &str) -> String {
    let classes = joined(members, "\n", |i| {
        format!(
            "class Foo{i}(TypedDict):\n    kind: Literal['k{i}']\n    child: NotRequired[Node]\n    maybe: NotRequired[Node | None]\n    children: NotRequired[list[Node]]"
        )
    });
    let names = joined(members, ", ", |i| format!("Foo{i}"));
    format!(
        "from __future__ import annotations\nfrom typing import Literal, NotRequired, TypedDict, Union\n{classes}\nNode = Union[{names}]\n{body}"
    )
}

/// A generic class whose six legacy type parameters all have defaults, two of which name other
/// parameters, two aliases that specialize it with some arguments left to their defaults, and
/// `functions` functions with parameters of types built from the aliases. With `errors`, each
/// function assigns six values, of the class and of standard library classes with defaulted
/// parameters, to `int`, so every error displays types whose trailing arguments equal their
/// defaults. Otherwise each function passes its parameters to eight functions that take
/// protocols, which compares and hashes the types.
fn defaulted_type_params(functions: usize, errors: bool) -> String {
    let header = "from collections.abc import AsyncGenerator, Collection, Generator, Iterable, Mapping, Sized\n\
         from contextlib import AbstractContextManager\n\
         from typing import Generic, TypeVar\n\
         A = TypeVar(\"A\", default=int)\n\
         B = TypeVar(\"B\", default=str)\n\
         C = TypeVar(\"C\", default=bytes)\n\
         D = TypeVar(\"D\", default=list[A])\n\
         E = TypeVar(\"E\", default=dict[B, C])\n\
         F = TypeVar(\"F\", default=None)\n\
         class Foo(Generic[A, B, C, D, E, F]): ...\n\
         Bar = Foo[int]\n\
         Baz = Foo[Foo[int]]\n\
         def gen() -> Generator[int, None, None]: ...\n\
         def agen() -> AsyncGenerator[str, None]: ...\n\
         def cm() -> AbstractContextManager[bytes]: ...\n\
         def items(x: Iterable[Bar]) -> None: ...\n\
         def table(x: Mapping[str, Bar]) -> None: ...\n\
         def size(x: Sized) -> None: ...\n\
         def coll(x: Collection[Baz]) -> None: ...\n";
    let body = if errors {
        "    x: int = a\n    x = b\n    x = c\n    x = gen()\n    x = agen()\n    x = cm()\n"
    } else {
        "    items(a)\n    items(b.values())\n    items(d)\n    table(b)\n    size(a)\n    size(b)\n    size(c)\n    coll(c)\n"
    };
    let functions = joined(functions, "", |i| {
        format!(
            "def f{i}(a: list[Bar], b: dict[str, Bar], c: set[Baz], d: tuple[Bar, ...]) -> None:\n{body}"
        )
    });
    format!("{header}{functions}")
}

/// `overloads` `@overload` signatures, each with a distinct parameter type, plus
/// `calls` calls that rotate through matching argument literals so every branch
/// is resolved. Exercises overload dispatch; one error, because the `bool` signature is shadowed
/// by the `int` signature.
fn overload_resolution(overloads: usize, calls: usize) -> String {
    const TYPES: [&str; 10] = [
        "int",
        "str",
        "float",
        "bool",
        "bytes",
        "list[int]",
        "None",
        "tuple[int, ...]",
        "dict[str, int]",
        "set[int]",
    ];
    const ARGS: [&str; 10] = [
        "7",
        "\"a\"",
        "1.5",
        "False",
        "b\"z\"",
        "[9]",
        "None",
        "(4, 5)",
        "{\"k\": 6}",
        "{1, 3}",
    ];
    let mut src = String::from("from typing import overload\n");
    for i in 0..overloads {
        let ty = TYPES[i % TYPES.len()];
        let _ = write!(src, "@overload\ndef choose(x: {ty}) -> {ty}: ...\n");
    }
    src.push_str("def choose(x): return x\n");
    for i in 0..calls {
        let _ = write!(src, "r{i} = choose({})\n", ARGS[i % ARGS.len()]);
    }
    src
}

/// Each layer pushes `Base[object]` inward. Treating the leaf's soft diagnostic as
/// a failed contextual attempt makes every layer retry, producing exponential work.
fn nested_generic_constructor_soft_error(depth: usize) -> String {
    let mut expression = "Leaf(lambda x: 0)".to_owned();
    for _ in 0..depth {
        expression = format!("Box({expression})");
    }
    format!(
        r#"
from typing import Generic, TypeVar

T = TypeVar("T", covariant=True)

class Base(Generic[T]): ...

class Box(Base[T], Generic[T]):
    def __init__(self, value: Base[T]) -> None: ...

class Leaf(Base[T], Generic[T]):
    def __init__(self, value: T) -> None: ...

result: Base[object] = {expression}
"#
    )
}

/// Repeated contextual attempts check each child against the same union hint.
fn nested_init_only_constructor_hints(depth: usize, value_type: &str, callbacks: bool) -> String {
    let callback = if callbacks { "lambda arg: None, " } else { "" };
    let callback_parameter = if callbacks {
        "cb: Callable[[T], None], "
    } else {
        ""
    };
    let mut expression = format!("Node({callback}value)");
    for _ in 1..depth {
        expression = format!("Node({callback}value, {expression})");
    }
    format!(
        r#"
from typing import Callable

class Node[T]:
    def __init__(self, {callback_parameter}value: T, child: "Node[int] | Node[str] | None" = None) -> None: ...

def f(value: {value_type}) -> None:
    root: Node[int] | Node[str] = {expression}
"#
    )
}

/// Models nested trees whose return annotation is a wide union.
/// Each layer should be checked only once.
fn nested_nongeneric_constructor_union_hint(depth: usize) -> String {
    let mut expression = "Z()".to_owned();
    for _ in 0..depth {
        expression = format!("Z({expression})");
    }
    format!(
        r#"
class A: ...
class B: ...
class C: ...
class D: ...
class E: ...
class F: ...

class Z:
    def __init__(self, child: "Renderable | None" = None) -> None: ...

type Renderable = A | B | C | D | E | F | Z | None

def render() -> Renderable:
    return {expression}
"#
    )
}

/// `count` reassignments through a user method returning its own class. Every call walks the Polars
/// dispatch chain but falls through on a `ClassType` receiver, the primary gate that schema tracking
/// costs ordinary method calls nothing.
fn user_method_calls(count: usize) -> String {
    let calls = joined(count, "\n", |_| "c = c.m()".to_owned());
    format!("class C:\n    def m(self) -> \"C\":\n        return self\nc = C()\n{calls}")
}

/// `count` reassignments through builtin `str` methods, exercising the same dispatch chain on a
/// builtin receiver with no errors.
fn builtin_method_calls(count: usize) -> String {
    const METHODS: [&str; 4] = ["upper", "lower", "strip", "title"];
    let calls = joined(count, "\n", |i| {
        format!("s = s.{}()", METHODS[i % METHODS.len()])
    });
    format!("s = \"x\"\n{calls}")
}

/// A class whose method names collide with Polars DataFrame methods, called `count` times. The
/// receiver is a `ClassType`, never a `DataFrame`, so every Polars guard returns `None`.
fn method_name_collision_calls(count: usize) -> String {
    let methods = joined(4, "\n", |i| {
        let name = ["select", "filter", "agg", "group_by"][i];
        format!("    def {name}(self, x: str) -> \"Fake\": return self")
    });
    let calls = joined(count, "\n", |i| match i % 3 {
        0 => "f = f.select(\"a\")".to_owned(),
        1 => "f = f.filter(\"a\")".to_owned(),
        _ => "f = f.group_by(\"a\").agg(\"b\")".to_owned(),
    });
    format!("class Fake:\n{methods}\nf = Fake()\n{calls}")
}

/// `count` instantiations of a trivial class, exercising the constructor-call dispatch in `call.rs`
/// with no errors.
fn constructor_calls(count: usize) -> String {
    let calls = joined(count, "\n", |_| "k = K()".to_owned());
    format!("class K: ...\n{calls}")
}

/// `count` comment-only lines followed by one statement, so that splitting the source into lines and
/// reading its suppression comments dominate the check. Well-typed, so no errors.
fn comment_lines(count: usize) -> String {
    let comments = joined(count, "\n", |i| format!("# comment {i}"));
    format!("{comments}\nx: int = 1\n")
}

fn pandas_method_calls(count: usize) -> String {
    const METHODS: [&str; 4] = ["head", "drop", "rename", "copy"];
    let calls = joined(count, "\n", |i| {
        format!("df.{}()", METHODS[i % METHODS.len()])
    });
    format!(
        "class DataFrame:\n    def __init__(self, data: object = None) -> None: ...\n    def head(self) -> \"DataFrame\": ...\n    def drop(self) -> \"DataFrame\": ...\n    def rename(self) -> \"DataFrame\": ...\n    def copy(self) -> \"DataFrame\": ...\n\ndf = DataFrame({{\"a\": [1]}})\n{calls}"
    )
}

/// `count` functions without return annotations, each returning a call to the next and the last
/// returning a call to the first. Their return types form one cycle that the solver resolves
/// together, so most of the check goes to tracking which calculations are in progress; no errors.
fn return_inference_cycle(count: usize) -> String {
    joined(count, "\n", |i| {
        format!("def f{i}(x):\n    return f{}(x)", (i + 1) % count)
    })
}

/// `count` functions in the style of a numeric library, each mixing patterns that ordinary code
/// combines: ordering comparisons of attributes and subscripts, one of which guards an
/// initialization, dict and set literals with literal keys, calls to an overloaded function, a
/// generic class whose legacy type parameters have defaults, and a call into a cycle of functions
/// without return annotations. Each function makes two bad assignments whose errors display that
/// class, so `2 * count` errors.
fn numeric_library_module(count: usize) -> String {
    let functions = joined(count, "\n", |i| {
        let keys = joined(8, ", ", |j| format!("\"k{i}_{j}\": {j}"));
        format!(
            r#"
def norm{i}(a, depth):
    return norm{next}(a, depth) if depth else a

def clip{i}(a: Array, b: Array[int], c: Array) -> float:
    if a.lo < a.hi and a.data[0] <= a.data[1]:
        lo = a.lo
    elif b.lo >= b.hi or a[0] > b[1] > {i}:
        lo = b.hi
    else:
        lo = scale(a.lo, 2.0)
    if lo < {i}:
        result = scale(a, lo)
    table = {{{keys}, {i}: "n", ({i}, "t"): None}}
    names = {{"lo", "hi", "name{i}", {i}}}
    wrong: Array[str] = scale(b, 2.0)
    other: Array[bytes] = c
    if lo < {i}:
        return result.hi
    return norm{i}(lo, {i})
"#,
            next = (i + 1) % count
        )
    });
    format!(
        r#"
from typing import Generic, TypeVar, overload

T = TypeVar("T", default=float)
S = TypeVar("S", default=T)

class Array(Generic[T, S]):
    lo: float
    hi: float
    data: list[float]
    def __getitem__(self, i: int) -> float: ...

@overload
def scale(x: int, f: int) -> int: ...
@overload
def scale(x: float, f: float) -> float: ...
@overload
def scale(x: Array[T, S], f: float) -> Array[T, S]: ...
def scale(x, f): return x
{functions}"#
    )
}

/// Register a criterion benchmark that repeats a check of `source`, after asserting
/// once that the check produces `expected_errors`. The assertion guards against a
/// scenario silently drifting to a different error count (and therefore measuring
/// something other than intended).
fn measure(c: &mut Criterion, name: &str, source: String, expected_errors: usize) {
    measure_module(c, name, source, expected_errors, "bench", BENCH_FILE);
}

fn measure_module(
    c: &mut Criterion,
    name: &str,
    source: String,
    expected_errors: usize,
    module: &str,
    path: &str,
) {
    let code = Arc::new(FileContents::from_source(source));
    c.bench_function(
        name,
        checked(
            || {
                assert_eq!(
                    check_module(code.dupe(), module, path),
                    expected_errors,
                    "benchmark `{name}` produced an unexpected error count"
                )
            },
            || check_module(code.dupe(), module, path),
        ),
    );
}

/// Run `check` on the benchmark's first run, then measure `routine`.
///
/// CodSpeed runs each benchmark in its own copy of this process, and every copy
/// registers every benchmark, so a check made when a benchmark is registered would
/// run once for every benchmark in the suite.
fn checked<O>(check: impl FnOnce(), mut routine: impl FnMut() -> O) -> impl FnMut(&mut Bencher) {
    let mut check = Some(check);
    move |b| {
        if let Some(check) = check.take() {
            check();
        }
        b.iter(&mut routine);
    }
}

#[derive(Clone, Copy)]
enum AttributeInitializationShape {
    Branches,
    Loops,
    Returns,
}

impl AttributeInitializationShape {
    fn name(self) -> &'static str {
        match self {
            Self::Branches => "branches",
            Self::Loops => "loops",
            Self::Returns => "returns",
        }
    }
}

/// Attribute initialization must track branches without constructing unused type joins.
fn attribute_initialization(c: &mut Criterion) {
    let mut group = c.benchmark_group("attribute_initialization");
    for (attributes, joins) in [(16, 16), (64, 16), (16, 64), (64, 64)] {
        for shape in [
            AttributeInitializationShape::Branches,
            AttributeInitializationShape::Loops,
            AttributeInitializationShape::Returns,
        ] {
            let mut source = String::from(
                "class C:\n    def __init__(self, flag: bool, values: list[int]) -> None:\n",
            );
            for i in 0..attributes {
                let _ = writeln!(source, "        self.attribute_{i}: int = 0");
            }
            for i in 0..joins {
                let attribute = i % attributes;
                match shape {
                    AttributeInitializationShape::Branches => {
                        let _ = writeln!(
                            source,
                            "        if flag:\n            self.attribute_{attribute} = {i}\n        else:\n            self.attribute_{attribute} = -{i}"
                        );
                    }
                    AttributeInitializationShape::Loops => {
                        let _ = writeln!(
                            source,
                            "        for value in values:\n            self.attribute_{attribute} = value"
                        );
                    }
                    AttributeInitializationShape::Returns => {
                        let _ = writeln!(source, "        if flag:\n            return");
                    }
                }
            }
            let name = format!("{}_{attributes}_attributes_{joins}_joins", shape.name());
            let code = Arc::new(FileContents::from_source(source));
            group.bench_function(
                &name,
                checked(
                    || assert_eq!(check_module(code.dupe(), "bench", BENCH_FILE), 0, "{name}"),
                    || check_module(code.dupe(), "bench", BENCH_FILE),
                ),
            );
        }
    }
    group.finish();
}

fn comment_heavy_module(c: &mut Criterion) {
    measure(c, "comment_lines_20000", comment_lines(20_000), 0);
}

/// Smoke benchmark validating the harness end-to-end.
fn smoke(c: &mut Criterion) {
    measure(c, "smoke", "x: int = 1".to_owned(), 0);
}

/// A function that initializes `count` names, each under its own test of one guard, as in
/// `if mode == 3: w3 = 3`. Every such test adds a fact that a later merge carries. With
/// `reads`, each name is then read under the same test, which the facts prove initialized.
fn guarded_initializations(count: usize, reads: bool) -> String {
    let writes = joined(count, "\n", |i| {
        format!("    if mode == {i}:\n        w{i} = {i}")
    });
    let reads = if reads {
        joined(count, "\n", |i| {
            format!("    if mode == {i}:\n        print(w{i})")
        })
    } else {
        String::new()
    };
    format!("def handle(mode: int) -> None:\n{writes}\n{reads}")
}

/// A function that initializes `count` names in one branch under a single test of one guard,
/// as in `if n is not None: w3 = 3`. The merge after the branch adds a fact for every name.
fn assignments_under_one_guard(count: usize) -> String {
    let writes = joined(count, "\n", |i| format!("        w{i} = {i}"));
    format!("def handle(n: int | None) -> None:\n    if n is not None:\n{writes}\n")
}

/// Merges must not get slower as a function accumulates guarded initializations.
fn guarded_initialization(c: &mut Criterion) {
    let mut group = c.benchmark_group("guarded_initialization");
    for (name, source) in [
        ("writes_750", guarded_initializations(750, false)),
        ("writes_and_reads_460", guarded_initializations(460, true)),
        (
            "assignments_under_one_guard_5k",
            assignments_under_one_guard(5000),
        ),
    ] {
        let code = Arc::new(FileContents::from_source(source));
        group.bench_function(
            name,
            checked(
                || assert_eq!(check_module(code.dupe(), "bench", BENCH_FILE), 0, "{name}"),
                || check_module(code.dupe(), "bench", BENCH_FILE),
            ),
        );
    }
    group.finish();
}

/// Each `with` joins two assignments of the same condition. Following both paths back to
/// `b0` at each link would make the final test exponential in the length of the chain. The
/// erroring cases call `g` wrongly at the first or middle link, or misuse the narrowed value at
/// the end.
fn stored_condition_chain(c: &mut Criterion) {
    for depth in [8, 16, 24, 64] {
        for (case, bad_call, ty) in [
            ("ok", None, "int"),
            ("error_inner", Some(0), "int"),
            ("error_middle", Some(depth / 2), "int"),
            ("error_outer", None, "str"),
        ] {
            let body = joined(depth, "\n", |i| {
                let assign = format!("b{} = not b{i}", i + 1);
                let call = if bad_call == Some(i) { "g(1)" } else { "g()" };
                format!("    {assign}\n    with Lock():\n        {call}\n        {assign}")
            });
            let source = format!(
                r#"class Lock:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

def g() -> None: ...

def f(x: int | None) -> None:
    b0 = x is not None
{body}
    if b{depth}:
        y: {ty} = x
"#
            );
            measure(
                c,
                &format!("stored_condition_chain/{case}_{depth}"),
                source,
                usize::from(case != "ok"),
            );
        }
    }
}

/// `depth` nested `with` statements, each of whose bodies assigns a new literal to one name and calls
/// `g`, and the innermost of which ends in a `return`, so that each statement's body may end dead.
/// The erroring cases call `g` wrongly at the innermost, middle or outermost statement.
fn nested_with_dead_end(c: &mut Criterion) {
    for suppress in [true, false] {
        for depth in [25, 100] {
            for (case, bad_call) in [
                ("ok", None),
                ("error_inner", Some(depth - 1)),
                ("error_middle", Some(depth / 2)),
                ("error_outer", Some(0)),
            ] {
                let body = joined(depth, "\n", |i| {
                    let indent = "    ".repeat(i + 2);
                    let call = if bad_call == Some(i) { "g(1)" } else { "g()" };
                    format!(
                        "{}with c:\n{indent}x = {}\n{indent}{call}",
                        "    ".repeat(i + 1),
                        i + 1
                    )
                });
                let exit = if suppress { "bool" } else { "None" };
                let source = format!(
                    r#"class C:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> {exit}: ...

def g() -> None: ...

def f(c: C) -> None:
    x = 0
{body}
{}return
    print(x)
"#,
                    "    ".repeat(depth + 1)
                );
                let manager = if suppress {
                    "suppressing"
                } else {
                    "not_suppressing"
                };
                measure(
                    c,
                    &format!("nested_with_dead_end/{manager}_{case}_{depth}"),
                    source,
                    usize::from(bad_call.is_some()),
                );
            }
        }
    }
}

/// A class body whose `with` statement, under a manager that may suppress, writes `fields` fields,
/// each before a call that may raise, so that the join of the states where its body raises keeps
/// the end's value of every field at every call. The erroring cases call `g` wrongly at the first,
/// middle or last field.
fn class_fields_in_with(c: &mut Criterion) {
    for fields in [1200, 4800] {
        for (case, bad_call) in [
            ("ok", None),
            ("error_first", Some(0)),
            ("error_middle", Some(fields / 2)),
            ("error_last", Some(fields - 1)),
        ] {
            let body = joined(fields, "\n", |i| {
                let call = if bad_call == Some(i) { "g(1)" } else { "g()" };
                format!("        a{i} = {i}\n        {call}")
            });
            let source = format!(
                r#"from contextlib import suppress

def g() -> None: ...

class C:
    with suppress(Exception):
{body}
        end = 0
"#
            );
            measure(
                c,
                &format!("class_fields_in_with/{case}_{fields}"),
                source,
                usize::from(bad_call.is_some()),
            );
        }
    }
}

/// `functions` functions, each with `depth` nested `for` loops around `calls` calls in the
/// innermost loop. With `errors`, every call passes an argument of the wrong type.
fn nested_loops_with_calls(functions: usize, depth: usize, calls: usize, errors: bool) -> String {
    let argument = if errors { "\"\"" } else { "0" };
    let indent = "    ".repeat(depth + 1);
    let body = joined(calls, "\n", |_| format!("{indent}use({argument})"));
    let loops = joined(depth, "\n", |d| {
        format!("{}for _ in items:", "    ".repeat(d + 1))
    });
    let functions = joined(functions, "\n", |f| {
        format!("def f{f}(items: list[int]) -> None:\n{loops}\n{body}\n")
    });
    format!("def use(x: int) -> None: ...\n\n{functions}")
}

/// Finding the names that a loop mentions and binds must not get slower per loop as loops nest.
fn nested_loops(c: &mut Criterion) {
    let mut group = c.benchmark_group("nested_loops");
    for depth in [1, 10, 40] {
        for errors in [false, true] {
            let name = format!("depth_{depth}{}", if errors { "_erroring" } else { "" });
            let expected = if errors { 90 * 140 } else { 0 };
            let code = Arc::new(FileContents::from_source(nested_loops_with_calls(
                90, depth, 140, errors,
            )));
            group.bench_function(
                &name,
                checked(
                    || {
                        assert_eq!(
                            check_module(code.dupe(), "bench", BENCH_FILE),
                            expected,
                            "{name}"
                        )
                    },
                    || check_module(code.dupe(), "bench", BENCH_FILE),
                ),
            );
        }
    }
    group.finish();
}

/// A function whose `try` body reads an attribute, which may raise, and then makes `writes`
/// assignments, each followed by a call, with an `except` clause or a `finally` body that reads the
/// last name. With `errors`, every call passes an argument of the wrong type.
fn try_with_attribute_read(writes: usize, finally: bool, errors: bool) -> String {
    let argument = if errors { "\"\"" } else { "" };
    let body = joined(writes, "\n", |i| {
        format!("        a{i} = {i}\n        g({argument})")
    });
    let clause = if finally {
        "finally:"
    } else {
        "except Exception:"
    };
    let last = writes - 1;
    format!(
        "class Box:\n    value: int\n\ndef g(x: int = 0) -> None: ...\ndef use(x: int) -> None: ...\n\n\
         def f(box: Box) -> None:\n    try:\n        box.value\n{body}\n    {clause}\n        use(a{last})\n"
    )
}

/// Joining the states where a `try` statement may raise must take time linear in its raise points
/// when one of them may raise only if an attribute is missing.
fn try_join(c: &mut Criterion) {
    let mut group = c.benchmark_group("try_join");
    for writes in [1200, 2400, 4800] {
        for finally in [false, true] {
            for errors in [false, true] {
                let name = format!(
                    "{}_{writes}{}",
                    if finally { "finally" } else { "except" },
                    if errors { "_erroring" } else { "" }
                );
                // The clause's read of the last name, which the body may not have bound yet, and
                // each erroring call.
                let expected = 1 + if errors { writes } else { 0 };
                let code = Arc::new(FileContents::from_source(try_with_attribute_read(
                    writes, finally, errors,
                )));
                group.bench_function(
                    &name,
                    checked(
                        || {
                            assert_eq!(
                                check_module(code.dupe(), "bench", BENCH_FILE),
                                expected,
                                "{name}"
                            )
                        },
                        || check_module(code.dupe(), "bench", BENCH_FILE),
                    ),
                );
            }
        }
    }
    group.finish();
}

/// The statements that `overwrites_with_calls` puts the writes in.
#[derive(Clone, Copy)]
enum RaisingStatement {
    TryExcept,
    TryFinally,
    With,
}

impl RaisingStatement {
    fn name(self) -> &'static str {
        match self {
            Self::TryExcept => "except",
            Self::TryFinally => "finally",
            Self::With => "with",
        }
    }
}

/// A function whose `try` body, or whose `with` body under a manager that does not suppress, binds
/// `writes` names and then assigns one name `writes` times, each followed by a call, with an
/// `except` clause or a `finally` body that reads that name, or a read of it after the `with`
/// statement. With `errors`, every call passes an argument of the wrong type.
fn overwrites_with_calls(writes: usize, statement: RaisingStatement, errors: bool) -> String {
    let argument = if errors { "\"\"" } else { "" };
    let names = joined(writes, "\n", |i| format!("        a{i} = {i}"));
    let overwrites = joined(writes, "\n", |i| {
        format!("        x = {i}\n        g({argument})")
    });
    let (header, after) = match statement {
        RaisingStatement::TryExcept => ("try:", "    except Exception:\n        use(x)"),
        RaisingStatement::TryFinally => ("try:", "    finally:\n        use(x)"),
        RaisingStatement::With => ("with Plain():", "    use(x)"),
    };
    format!(
        "class Plain:\n    def __enter__(self) -> None: ...\n    def __exit__(self, *args: object) -> None: ...\n\n\
         def g(x: int = 0) -> None: ...\ndef use(x: int) -> None: ...\n\n\
         def f() -> None:\n    {header}\n{names}\n{overwrites}\n{after}\n"
    )
}

/// Joining the states where a `try` or `with` statement may raise must take time linear in its
/// raise points when a name has a value of its own at each of them.
fn repeated_overwrites(c: &mut Criterion) {
    let mut group = c.benchmark_group("repeated_overwrites");
    group.sample_size(10);
    for writes in [1200, 4800, 19200] {
        for statement in [
            RaisingStatement::TryExcept,
            RaisingStatement::TryFinally,
            RaisingStatement::With,
        ] {
            for errors in [false, true] {
                let name = format!(
                    "{}_{writes}{}",
                    statement.name(),
                    if errors { "_erroring" } else { "" }
                );
                // Each erroring call.
                let expected = if errors { writes } else { 0 };
                let code = Arc::new(FileContents::from_source(overwrites_with_calls(
                    writes, statement, errors,
                )));
                group.bench_function(
                    &name,
                    checked(
                        || {
                            assert_eq!(
                                check_module(code.dupe(), "bench", BENCH_FILE),
                                expected,
                                "{name}"
                            )
                        },
                        || check_module(code.dupe(), "bench", BENCH_FILE),
                    ),
                );
            }
        }
    }
    group.finish();
}

/// `functions` functions that each write `writes` distinct attributes of one object, or one of
/// two attributes in each branch of a test with `branches`, then read the first and last. With
/// `bad`, each function writes a `str` to that attribute instead.
fn attribute_writes(functions: usize, writes: usize, branches: bool, bad: Option<usize>) -> String {
    let attributes = joined(writes, "\n", |i| format!("    a{i}: int"));
    let body = joined(writes, "\n", |i| {
        let value = if bad == Some(i) {
            "'x'".to_owned()
        } else {
            i.to_string()
        };
        if branches {
            let other = (i + 1) % writes;
            format!("    if flag:\n        o.a{i} = {value}\n    else:\n        o.a{other} = {i}")
        } else {
            format!("    o.a{i} = {value}")
        }
    });
    let last = writes - 1;
    let functions = joined(functions, "\n", |j| {
        format!("def f{j}(o: C, flag: bool) -> None:\n{body}\n    print(o.a0, o.a{last})\n")
    });
    format!("class C:\n{attributes}\n\n{functions}")
}

/// `functions` functions that each write `writes` distinct attributes of one object, with a test
/// after every fourth write whose branches write that attribute again and the next one, then read
/// the first and last. With `bad`, each function writes a `str` to that attribute instead.
fn attribute_writes_with_joins(functions: usize, writes: usize, bad: Option<usize>) -> String {
    let attributes = joined(writes + 1, "\n", |i| format!("    a{i}: int"));
    let body = joined(writes, "\n", |i| {
        let value = if bad == Some(i) {
            "'x'".to_owned()
        } else {
            i.to_string()
        };
        let join = if i % 4 == 3 {
            format!(
                "\n    if flag:\n        o.a{i} = 0\n    else:\n        o.a{} = 0",
                i + 1
            )
        } else {
            String::new()
        };
        format!("    o.a{i} = {value}{join}")
    });
    let last = writes - 1;
    let functions = joined(functions, "\n", |j| {
        format!("def f{j}(o: C, flag: bool) -> None:\n{body}\n    print(o.a0, o.a{last})\n")
    });
    format!("class C:\n{attributes}\n\n{functions}")
}

/// One function that narrows `count` attributes of one object, then deletes each attribute and
/// narrows it again, then reads the first and last. With `bad`, it also writes a `str` to that
/// attribute after narrowing it again.
fn delete_and_narrow_again(count: usize, bad: Option<usize>) -> String {
    let attributes = joined(count, "\n", |i| format!("    a{i}: int | None"));
    let narrows = joined(count, "\n", |i| format!("    assert o.a{i} is not None"));
    let again = joined(count, "\n", |i| {
        let write = if bad == Some(i) {
            format!("\n    o.a{i} = 'x'")
        } else {
            String::new()
        };
        format!("    del o.a{i}\n    assert o.a{i} is not None{write}")
    });
    let last = count - 1;
    let function =
        format!("def f(o: C) -> None:\n{narrows}\n{again}\n    print(o.a0, o.a{last})\n");
    format!("class C:\n{attributes}\n\n{function}")
}

/// Each write of an attribute adds a layer of facets on top of the facets that the previous
/// answer holds, so these measure keeping a long chain of layers short.
fn facet_layers(c: &mut Criterion) {
    let (functions, writes) = (64, 96);
    for (name, branches, bad) in [
        ("distinct", false, None),
        ("distinct_error_first", false, Some(0)),
        ("distinct_error_middle", false, Some(writes / 2)),
        ("distinct_error_last", false, Some(writes - 1)),
        ("branches", true, None),
        ("branches_error_middle", true, Some(writes / 2)),
    ] {
        let expected = if bad.is_some() { functions } else { 0 };
        measure(
            c,
            &format!("facet_layers/{name}_{writes}"),
            attribute_writes(functions, writes, branches, bad),
            expected,
        );
    }
    for (name, bad) in [("", None), ("_error_middle", Some(20))] {
        measure(
            c,
            &format!("facet_layers/joins_every_4_of_40{name}"),
            attribute_writes_with_joins(500, 40, bad),
            if bad.is_some() { 500 } else { 0 },
        );
    }
    let count = 4000;
    for (name, bad) in [
        ("", None),
        ("_error_first", Some(0)),
        ("_error_middle", Some(count / 2)),
        ("_error_last", Some(count - 1)),
    ] {
        measure(
            c,
            &format!("facet_layers/delete_and_narrow_again_{count}{name}"),
            delete_and_narrow_again(count, bad),
            usize::from(bad.is_some()),
        );
    }
}

fn enum_members(c: &mut Criterion) {
    measure(c, "enum_member_reads_512", enum_member_reads(512), 0);
}

fn enum_value_access(c: &mut Criterion) {
    for count in [1, 10, 100, 1000] {
        measure(
            c,
            &format!("enum_value_access_{count}"),
            enum_value_access_source(count),
            0,
        );
    }
}

fn enum_exhaustiveness(c: &mut Criterion) {
    measure(c, "exhaustive_match_48", exhaustive_match(48), 0);
}

fn disabled_open_match_exhaustiveness_check(c: &mut Criterion) {
    const MATCHES: usize = 256;
    let code = Arc::new(FileContents::from_source(
        disabled_open_match_exhaustiveness(MATCHES, 8),
    ));
    c.bench_function(
        "disabled_open_match_exhaustiveness_256x8",
        checked(
            || {
                assert_eq!(
                    check_module_error_counts(code.dupe(), "bench", BENCH_FILE, Require::Errors),
                    (0, MATCHES),
                    "benchmark should produce one disabled open-type diagnostic per match"
                )
            },
            || check_module(code.dupe(), "bench", BENCH_FILE),
        ),
    );
}

fn protocol_mismatch(c: &mut Criterion) {
    // 10 bindings each assign a structurally-incompatible impl, so 10 errors.
    measure(
        c,
        "protocol_binding_mismatch_100x10",
        protocol_binding_mismatch(100, 10),
        10,
    );
}

/// Reading a type parameter's default or bound must stay cheap: displaying a type compares each
/// argument with its parameter's default, and hashing a type hashes its parameters' identities.
fn type_parameter_defaults(c: &mut Criterion) {
    let mut group = c.benchmark_group("type_parameter_defaults");
    for (name, errors, expected_errors) in [
        ("displayed_errors_300", true, 1800),
        ("protocol_checks_300", false, 0),
    ] {
        let code = Arc::new(FileContents::from_source(defaulted_type_params(
            300, errors,
        )));
        group.bench_function(
            name,
            checked(
                || {
                    assert_eq!(
                        check_module(code.dupe(), "bench", BENCH_FILE),
                        expected_errors,
                        "{name}"
                    )
                },
                || check_module(code.dupe(), "bench", BENCH_FILE),
            ),
        );
    }
    group.finish();
}

fn union_narrowing(c: &mut Criterion) {
    measure(c, "union_pattern_read_32", union_pattern_read(32), 0);
}

fn isinstance_narrowing(c: &mut Criterion) {
    measure(c, "isinstance_chain_64", isinstance_chain(64), 0);
}

fn narrow_chains(c: &mut Criterion) {
    measure(c, "repeated_narrows_4000", repeated_narrows(4000), 0);
    measure(c, "distinct_stores_5000", distinct_stores(5000), 0);
    for (label, statement, writes) in [
        (
            "with_nullcontext",
            "    with nullcontext():\n        x.a = {value}",
            1,
        ),
        (
            "with_suppress",
            "    with suppress(Exception):\n        x.a = {value}",
            1,
        ),
        (
            "if_else",
            "    if c:\n        x.a = {value}\n    else:\n        x.a = {value}",
            2,
        ),
    ] {
        measure(
            c,
            &format!("{label}_writes_2000"),
            joined_writes(2000, statement, false),
            0,
        );
        measure(
            c,
            &format!("{label}_writes_2000_erroring"),
            joined_writes(2000, statement, true),
            2000 * writes,
        );
    }
    for count in [5000, 10000, 40000] {
        measure(
            c,
            &format!("loop_of_identical_stores_{count}"),
            loop_of_identical_stores(count),
            0,
        );
        measure(
            c,
            &format!("loop_of_repeated_narrows_{count}"),
            loop_of_repeated_narrows(count),
            0,
        );
    }
}

fn vararg_call(c: &mut Criterion) {
    measure(c, "variadic_any_call_256", variadic_any_call(256), 0);
}

fn typevar_mapping(c: &mut Criterion) {
    measure(c, "typevar_join_256", typevar_join(256), 0);
}

/// Each pair adds bounds to the same key and value variables in the dict constructor.
fn dict_from_pairs(c: &mut Criterion) {
    for count in [500, 1000, 2000] {
        let pairs = joined(count, ",\n", |i| {
            let extra = if i % 3 == 0 { ", C" } else { "" };
            format!(r#"("k{i}", ("v{i}", A, B{extra}))"#)
        });
        measure(
            c,
            &format!("dict_from_pairs_{count}"),
            format!("A = 1\nB = 2\nC = 3\nx = dict([\n{pairs}\n])"),
            0,
        );
    }
}

fn anon_typed_dict(c: &mut Criterion) {
    measure(c, "inferred_typed_dict_64", inferred_typed_dict(64), 0);
}

fn typed_dict_unions(c: &mut Criterion) {
    // Assigning the union to a larger union that contains it.
    measure(
        c,
        "typed_dict_union_widen_60",
        typed_dict_union(60, "def widen(n: Node) -> Node | None:\n    return n\n"),
        0,
    );
    // Contextually typing a nested dict literal against the union. The literal matches the last
    // members, so every other member is tried first.
    measure(
        c,
        "typed_dict_union_literal_60",
        typed_dict_union(
            60,
            "def nested() -> Node:\n    return {'kind': 'k59', 'child': {'kind': 'k58', 'maybe': None}}\n",
        ),
        0,
    );
    // `get` with a default on the union: one overload per field, for every member.
    measure(
        c,
        "typed_dict_union_get_default_60",
        typed_dict_union(
            60,
            "def get_child(n: Node) -> object:\n    return n.get('child', {})\n",
        ),
        0,
    );
}

fn overloads(c: &mut Criterion) {
    measure(
        c,
        "overload_resolution_10x20",
        overload_resolution(10, 20),
        1,
    );
}

fn nested_generic_constructor(c: &mut Criterion) {
    for count in [3200, 6400] {
        let calls = "A(lambda x: None), ".repeat(count);
        measure(
            c,
            &format!("sibling_constructor_lambdas_{count}"),
            format!(
                r#"
from typing import Callable
class A[T]:
    def __init__(self, cb: Callable[[T], None]) -> None: ...
items: list[A[int]] = [{calls}]
"#,
            ),
            0,
        );
    }
    for count in [800, 1600] {
        let calls = "A(lambda x: None, value), ".repeat(count);
        measure(
            c,
            &format!("sibling_distributed_constructor_lambdas_{count}"),
            format!(
                r#"
from typing import Callable
class A[T]:
    def __init__(self, cb: Callable[[T], None], value: T) -> None: ...
def f(value: int | str) -> None:
    items: list[A[int] | A[str]] = [{calls}]
"#,
            ),
            0,
        );
    }
    measure(
        c,
        "nested_generic_constructor_soft_error_12",
        nested_generic_constructor_soft_error(12),
        1,
    );
    for depth in [8, 12] {
        measure(
            c,
            &format!("nested_init_only_constructor_hints_{depth}"),
            nested_init_only_constructor_hints(depth, "str", false),
            0,
        );
    }
    for depth in [8, 12] {
        measure(
            c,
            &format!("nested_init_only_constructor_union_distribution_{depth}"),
            nested_init_only_constructor_hints(depth, "int | str", false),
            depth,
        );
    }
    // Nested argument distribution is disabled inside a constructor probe.
    for depth in [3, 4, 6, 8] {
        measure(
            c,
            &format!("nested_contextual_constructor_union_{depth}"),
            nested_init_only_constructor_hints(depth, "int | str", true),
            depth,
        );
    }
    for depth in [4, 6, 8] {
        measure(
            c,
            &format!("nested_rejected_constructor_union_{depth}"),
            nested_init_only_constructor_hints(depth, "int | str | bytes", false),
            depth,
        );
    }
}

fn nested_nongeneric_constructor(c: &mut Criterion) {
    measure(
        c,
        "nested_nongeneric_constructor_union_hint_5",
        nested_nongeneric_constructor_union_hint(5),
        0,
    );
}

/// Measure nested `getattr` arguments, including calls that retain builtin fallback typing.
fn nested_getattr(c: &mut Criterion) {
    for (attr, expected) in [("child", "C"), ("missing", "Any")] {
        for depth in [10, 20, 40] {
            for position in ["receiver", "default"] {
                let mut expr = String::from("c");
                for _ in 0..depth {
                    expr = if position == "receiver" {
                        format!("getattr({expr}, {attr:?})")
                    } else {
                        format!("getattr(c, {attr:?}, {expr})")
                    };
                }
                let expected = if position == "default" {
                    format!("{expected} | C")
                } else {
                    expected.to_owned()
                };
                measure(
                    c,
                    &format!("getattr_{attr}_{position}_{depth}"),
                    format!(
                        "from typing import Any, assert_type\nclass C:\n    child: \"C\"\ndef test(c: C) -> None:\n    assert_type({expr}, {expected})\n",
                    ),
                    0,
                );
            }
        }
    }
}

fn user_method_dispatch(c: &mut Criterion) {
    measure(c, "user_method_calls_256", user_method_calls(256), 0);
}

fn builtin_method_dispatch(c: &mut Criterion) {
    measure(c, "builtin_method_calls_256", builtin_method_calls(256), 0);
}

fn method_name_collision(c: &mut Criterion) {
    measure(
        c,
        "method_name_collision_calls_256",
        method_name_collision_calls(256),
        0,
    );
}

fn constructor_dispatch(c: &mut Criterion) {
    measure(c, "constructor_calls_256", constructor_calls(256), 0);
    for (name, argument) in [
        ("constructor_literal_arguments_256", "1"),
        ("constructor_factory_arguments_256", "make()"),
    ] {
        let calls = joined(256, "\n", |_| format!("k = K({argument})"));
        measure(
            c,
            name,
            format!(
                "class K:\n    def __init__(self, value: int) -> None: ...\ndef make() -> int: ...\n{calls}"
            ),
            0,
        );
    }
    let calls = joined(256, "\n", |i| format!("box{i}: Box[int] = Box(make())"));
    measure(
        c,
        "constructor_single_hint_factory_arguments_256",
        format!(
            "class Box[T]:\n    def __init__(self, value: T) -> None: ...\ndef make() -> int: ...\n{calls}"
        ),
        0,
    );
}

/// Returning a field assigned from another field should not put every intervening write
/// in the cycle, whether the copy goes through a local or not.
fn loop_field_reads(c: &mut Criterion) {
    let count = 5_000;
    let fields = joined(100, "\n", |i| format!("    b{i}: int = 0"));
    for errors in [false, true] {
        let stores = joined(count, "\n", |i| {
            let value = if errors && (i == 0 || i == count / 2 || i == count - 1) {
                "'s'"
            } else {
                "1"
            };
            format!("        x.b{} = {value}", i % 100)
        });
        for (label, copy) in [
            ("direct", "x.a = x.b1"),
            ("local", "y = x.b1\n        x.a = y"),
        ] {
            let suffix = if errors { "_erroring" } else { "" };
            measure(
                c,
                &format!("loop_field_reads/{label}_{count}{suffix}"),
                format!(
                    "class Foo:\n    a: int = 0\n{fields}\n\
                 def g(x: Foo, flag: bool):\n    return f(x, flag)\n\
                 def f(x: Foo, flag: bool):\n    x.a = 7\n    while flag:\n{stores}\n        {copy}\n    return x.a"
                ),
                if errors { 3 } else { 0 },
            );
        }
    }
}

/// The fields depend on one another, so splitting the stores would only add work.
fn loop_carried(c: &mut Criterion) {
    for errors in [false, true] {
        let operand = if errors { "'s'" } else { "n" };
        let functions = joined(500, "\n", |i| {
            format!(
                "def f{i}(x: Foo, values: list[int]) -> int:\n    x.a = 0\n    x.b = 0\n    for n in values:\n        x.b = x.a\n        x.a = x.b + {operand}\n    return x.a\n"
            )
        });
        measure(
            c,
            if errors {
                "loop_carried_erroring"
            } else {
                "loop_carried"
            },
            format!("class Foo:\n    a: int = 0\n    b: int = 0\n{functions}"),
            if errors { 500 } else { 0 },
        );
    }
}

/// Write `fields` attributes in turn. An augmented assignment keeps the stores in the
/// cycle so the benchmark exercises forcing even when plain writes can be projected.
/// With `errors`, every tenth store assigns a value of the wrong type.
fn loop_of_field_stores(count: usize, fields: usize, errors: bool) -> String {
    let declarations = joined(fields, "\n", |i| format!("    b{i}: int = 0"));
    let stores = joined(count, "\n", |i| {
        let value = if errors && i % 10 == 9 { "'s'" } else { "1" };
        format!("        x.b{} = {value}", i % fields)
    });
    format!(
        "class Foo:\n    a: int = 0\n{declarations}\n\
         def g(x: Foo, flag: bool):\n    return f(x, flag)\n\
         def f(x: Foo, flag: bool):\n    x.a = 7\n    while flag:\n        x.b0 += 0\n{stores}\n        x.a = 2\n    return x.a"
    )
}

fn loop_field_stores(c: &mut Criterion) {
    let count = 5000;
    for fields in [2, 100, 1000] {
        for errors in [false, true] {
            let suffix = if errors { "_erroring" } else { "" };
            measure(
                c,
                &format!("loop_field_stores/{fields}_fields_{count}{suffix}"),
                loop_of_field_stores(count, fields, errors),
                if errors { count / 10 } else { 0 },
            );
        }
    }
}

/// At the loop head, `x.a` settles before the stores that carry it through the body.
/// They all use the current value on the last pass, including any ill-typed stores.
fn loop_convergence(c: &mut Criterion) {
    for errors in [false, true] {
        let functions = joined(100, "\n", |i| {
            let stores = joined(60, "\n", |j| {
                let value = if errors && matches!(j, 0 | 30 | 59) {
                    "'s'"
                } else {
                    "1"
                };
                format!("        x.b = {value}")
            });
            format!(
                "def f{i}(x: Foo, flag: bool) -> int:\n    x.a = 7\n    while flag:\n{stores}\n        x.a = 2\n    return x.a\n"
            )
        });
        measure(
            c,
            if errors {
                "loop_convergence_erroring"
            } else {
                "loop_convergence"
            },
            format!("class Foo:\n    a: int = 0\n    b: int = 0\n{functions}"),
            if errors { 300 } else { 0 },
        );
    }
}

fn return_inference(c: &mut Criterion) {
    measure(
        c,
        "return_inference_cycle_300",
        return_inference_cycle(300),
        0,
    );
}

fn numeric_library(c: &mut Criterion) {
    measure(
        c,
        "numeric_library_module_40",
        numeric_library_module(40),
        80,
    );
}

fn pandas_method_dispatch(c: &mut Criterion) {
    measure_module(
        c,
        "pandas_method_calls_256",
        pandas_method_calls(256),
        0,
        "pandas.core.frame",
        "pandas/core/frame.py",
    );
}
// ---------------------------------------------------------------------------
// Unknown-name suggestion search
// ---------------------------------------------------------------------------

/// The name every case searches for. Twelve characters, matching the real
/// unresolved names in the Configerator config that motivated this: they are
/// short thrift type names like `ColumnSchema` and `Int64ColumnType`.
const MISSING: &str = "ColumnSchema";

/// Names visible in the scope the missing name is looked up against.
///
/// `Spread` varies their length the way ordinary source does. `Long` makes
/// every one far longer than the missing name, which is the production shape:
/// a Thrift IDL wildcard-imported ~94,000 generated enum members, all around
/// forty characters, into a module scope. `SameLength` makes every one exactly
/// as long as the missing name, so no candidate can be rejected on length and
/// every single one reaches the distance computation.
enum ScopeShape {
    Spread,
    Long,
    SameLength,
}

/// One name of the given shape. Kept separate from `scope_names` so that the
/// whole-file cases below do not have to follow it as later commits change what
/// the direct cases need alongside each name.
fn scope_name(i: usize, shape: &ScopeShape) -> String {
    match shape {
        ScopeShape::Spread => format!("Cand{}{i:07}", "Q".repeat(i % 37)),
        ScopeShape::Long => format!("Cand{}{i:07}", "Q".repeat(29)),
        // Four, plus eight digits, is the length of `MISSING`.
        ScopeShape::SameLength => format!("Cand{i:08}"),
    }
}

/// Paired with each name's character length, the way the static scope records
/// it, so the benchmark measures the same work the binder does.
fn scope_names(count: usize, shape: &ScopeShape) -> Vec<(Name, u32, u32)> {
    (0..count)
        .map(|i| {
            let name = Name::new(scope_name(i, shape));
            let (char_len, mask) = name.as_str().chars().fold((0u32, 0u32), |(len, mask), c| {
                (len + 1, mask | char_mask(c))
            });
            (name, char_len, mask)
        })
        .collect()
}

/// Stand-in for the builtins wildcard, which every lookup searches after the
/// enclosing scopes. Typeshed's `builtins.pyi` exports a few hundred names and,
/// unlike generated scope names, they are short and varied.
fn builtin_names() -> Vec<Name> {
    (0..250)
        .map(|i| Name::new(format!("bltn_{}{i:03}", "z".repeat(i % 11))))
        .collect()
}

/// One `best_suggestion` call shaped like the real one: the names in scope
/// innermost first with their lengths already known, then the builtins at a
/// priority no scope can reach.
fn search(missing: &Name, scope: &[(Name, u32, u32)], builtins: &[Name]) -> Option<Name> {
    best_suggestion(
        missing,
        scope
            .iter()
            .enumerate()
            .map(|(i, (name, char_len, mask))| {
                Candidate::new(name, *char_len as usize, *mask, i % 4)
            })
            .chain(builtins.iter().map(|n| Candidate::measured(n, usize::MAX))),
    )
}

/// A whole file: `scope` names in scope, then `missing` references to a name
/// that is not.
///
/// The cases above call `best_suggestion` directly, which measures the search
/// itself. These reach it the way the binder does, so they also cover walking
/// the scopes to collect candidates and deciding whether the error is worth
/// reporting -- work that a direct call cannot see.
fn unresolved_names(scope: usize, missing: usize, shape: &ScopeShape) -> String {
    let mut source = String::new();
    for i in 0..scope {
        source.push_str(&format!("{} = 1\n", scope_name(i, shape)));
    }
    for i in 0..missing {
        source.push_str(&format!("_r{i} = {MISSING}\n"));
    }
    source
}

fn suggestion_whole_file(c: &mut Criterion) {
    let mut group = c.benchmark_group("suggestion_whole_file");
    for (shape, label) in [
        (ScopeShape::Long, "unresolved_long"),
        (ScopeShape::Spread, "unresolved_spread"),
        (ScopeShape::SameLength, "unresolved_same_length"),
    ] {
        let name = format!("{label}_1k_scope_100_missing");
        let code = Arc::new(FileContents::from_source(unresolved_names(
            1000, 100, &shape,
        )));
        group.bench_function(
            &name,
            checked(
                || {
                    assert_eq!(
                        check_module(code.dupe(), "bench", BENCH_FILE),
                        100,
                        "benchmark `{name}` produced an unexpected error count"
                    )
                },
                || check_module(code.dupe(), "bench", BENCH_FILE),
            ),
        );
    }
    group.finish();
}

/// The same shape as `unresolved_names`, except that the names bound to the
/// unresolved one are module-level exports rather than private.
///
/// A module below `Require::Errors` still solves its exported keys, so making
/// these exports is what guarantees the unresolved name is actually looked up
/// rather than left for a solve that never happens.
fn exported_unresolved_names(scope: usize, missing: usize, shape: &ScopeShape) -> String {
    let mut source = String::new();
    for i in 0..scope {
        let _ = writeln!(source, "{} = 1", scope_name(i, shape));
    }
    for i in 0..missing {
        let _ = writeln!(source, "r{i} = {MISSING}");
    }
    source
}

/// A file loaded below `Require::Errors`, where every error it produces is
/// discarded.
///
/// This is what a module pulled in behind the file the user is editing looks
/// like: bound, because something needs its types, but silenced. An unresolved
/// name in one is still noticed while binding, so working out what the author
/// might have meant is pure waste -- the answer has nowhere to go. The
/// benchmark is that waste, and it should cost almost nothing.
fn suggestion_discarded_errors(c: &mut Criterion) {
    let code = Arc::new(FileContents::from_source(exported_unresolved_names(
        1000,
        100,
        &ScopeShape::Long,
    )));
    let mut group = c.benchmark_group("suggestion_whole_file");
    group.bench_function(
        "discarded_errors_1k_scope_100_missing",
        checked(
            || {
                // Checked, the same source has to produce one error per unresolved name, or
                // it no longer holds the names whose lookup this is here to measure.
                assert_eq!(
                    check_module(code.dupe(), "bench", BENCH_FILE),
                    100,
                    "the source should hold one unresolved name per error"
                );
                assert_eq!(
                    check_module_at(code.dupe(), "bench", BENCH_FILE, Require::Exports),
                    0,
                    "a module below `Require::Errors` should report nothing"
                );
            },
            || check_module_at(code.dupe(), "bench", BENCH_FILE, Require::Exports),
        ),
    );
    group.finish();
}

fn suggestion_search(c: &mut Criterion) {
    let builtins = builtin_names();
    let absent = Name::new(MISSING);

    // What almost every real lookup looks like: a handful of names in scope and
    // the builtins behind them. Worth measuring separately because the builtin
    // tail is a fixed cost paid on every unresolved name, however small the
    // file.
    let small = scope_names(200, &ScopeShape::Spread);
    c.bench_function("suggestion_small_scope", |b| {
        b.iter(|| black_box(search(black_box(&absent), &small, &builtins)))
    });

    // A genuine typo, so a match is found early and tightens the bound for
    // every candidate after it. The names are built when the benchmark runs, so
    // that the process CodSpeed starts for each other benchmark does not build
    // them.
    let names = LazyLock::new(|| scope_names(100_000, &ScopeShape::Spread));
    let typo = Name::new(format!("Cand{}0000123", "Q".repeat(12)));
    c.bench_function("suggestion_typo_100k", |b| {
        let names = &*names;
        b.iter(|| black_box(search(black_box(&typo), names, &builtins)))
    });
}

// ---------------------------------------------------------------------------
// Suggestion search: real identifiers
// ---------------------------------------------------------------------------

/// Collect the identifiers in `source`, which needs no parser: the search only
/// ever sees names, and every name is an ASCII identifier run.
fn push_identifiers(source: &str, out: &mut HashSet<String>) {
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            // The search skips one-character candidates, so they are noise here.
            if i - start > 1 {
                out.insert(source[start..i].to_owned());
            }
        } else {
            i += 1;
        }
    }
}

/// Every identifier in the bundled stubs, ordered so the corpus is stable.
///
/// The generated shapes above differ only in a filler run and a digit tail, so
/// each one holds nearly the same characters as the next. That makes them an
/// honest test of the length filter and a misleading one for the character
/// mask, which rejects on precisely the variety they lack: measured against
/// these stubs a real name reaches the distance computation 6.6% of the time,
/// against the generated ones 58%. Only real names put that filter under the
/// pressure it sees in production.
static REAL_IDENTIFIERS: LazyLock<Vec<Name>> = LazyLock::new(|| {
    let mut set = HashSet::new();
    for contents in pyrefly_bundled::bundled_typeshed()
        .expect("bundled typeshed should extract")
        .values()
    {
        push_identifiers(contents, &mut set);
    }
    for contents in pyrefly_bundled::bundled_third_party_stubs()
        .expect("bundled typeshed third-party stubs should extract")
        .values()
    {
        push_identifiers(contents, &mut set);
    }
    for contents in pyrefly_bundled::bundled_third_party()
        .expect("bundled third-party stubs should extract")
        .values()
    {
        push_identifiers(contents, &mut set);
    }
    let mut names: Vec<String> = set.into_iter().collect();
    names.sort();
    names.into_iter().map(Name::new).collect()
});

/// `count` identifiers spread across the whole corpus. Striding rather than
/// taking a prefix keeps the sample from being all names beginning with `_`.
fn real_scope(count: usize) -> Vec<(Name, u32, u32)> {
    let stride = (REAL_IDENTIFIERS.len() / count).max(1);
    REAL_IDENTIFIERS
        .iter()
        .step_by(stride)
        .take(count)
        .map(|name| {
            let (char_len, mask) = name.as_str().chars().fold((0u32, 0u32), |(len, mask), c| {
                (len + 1, mask | char_mask(c))
            });
            (name.clone(), char_len, mask)
        })
        .collect()
}

/// The real builtins wildcard, which every lookup searches after the enclosing
/// scopes. The stand-in above is uniform where these are short and varied, and
/// this tail is paid on every unresolved name, so its character spread matters.
fn real_builtins() -> Vec<Name> {
    let files = pyrefly_bundled::bundled_typeshed().expect("bundled typeshed should extract");
    let contents = files
        .get(Path::new("builtins.pyi"))
        .expect("bundled typeshed should contain builtins.pyi");
    let mut set = HashSet::new();
    push_identifiers(contents, &mut set);
    let mut names: Vec<String> = set.into_iter().collect();
    names.sort();
    names.into_iter().map(Name::new).collect()
}

/// `name` with one character replaced, the way a real misspelling arrives.
fn misspell(name: &Name) -> Name {
    let chars: Vec<char> = name.as_str().chars().collect();
    let at = chars.len() / 2;
    let replacement = if chars[at] == 'x' { 'q' } else { 'x' };
    Name::new(
        chars
            .iter()
            .enumerate()
            .map(|(i, c)| if i == at { replacement } else { *c })
            .collect::<String>(),
    )
}

fn suggestion_real(c: &mut Criterion) {
    // Built when a benchmark first runs, so that the process CodSpeed starts for
    // each other benchmark does not read every bundled stub.
    let corpus = LazyLock::new(|| (real_builtins(), real_scope(100_000)));

    // No candidate is close, so every one has to be rejected. This is the shape
    // production hits on a file full of names from an import that failed.
    let unknown = Name::new("Zqxjkvwmpfghbd");
    c.bench_function("suggestion_real_unknown", |b| {
        let (builtins, scope) = &*corpus;
        assert!(
            search(&unknown, scope, builtins).is_none(),
            "`suggestion_real_unknown` found a match, so it no longer measures the rejection path"
        );
        b.iter(|| black_box(search(black_box(&unknown), scope, builtins)))
    });

    // An ordinary typo: the name it was meant to be is in scope, one edit away.
    c.bench_function("suggestion_real_typo", |b| {
        let (builtins, scope) = &*corpus;
        let target = &scope[scope.len() / 2].0;
        let typo = misspell(target);
        assert_eq!(
            search(&typo, scope, builtins).as_ref(),
            Some(target),
            "`suggestion_real_typo` should recover the name it misspells"
        );
        b.iter(|| black_box(search(black_box(&typo), scope, builtins)))
    });

    // The same, but misspelling one of the long generated names, which select a
    // wider distance tier and survive the length filter against more candidates.
    c.bench_function("suggestion_real_long_typo", |b| {
        let (builtins, scope) = &*corpus;
        let longest = &scope
            .iter()
            .max_by_key(|(name, _, _)| name.as_str().len())
            .expect("scope is not empty")
            .0;
        let long_typo = misspell(longest);
        assert_eq!(
            search(&long_typo, scope, builtins).as_ref(),
            Some(longest),
            "`suggestion_real_long_typo` should recover the name it misspells"
        );
        b.iter(|| black_box(search(black_box(&long_typo), scope, builtins)))
    });
}

/// A file whose unresolved references sit at the bottom of `depth` nested
/// scopes, so each lookup walks every enclosing scope rather than just the
/// module. Every fourth level is a class, whose names the code blocks nested
/// inside it cannot see, so the walk also has to do its skipping.
fn nested_scopes(depth: usize, per_scope: usize, missing: usize) -> String {
    let mut source = String::new();
    for level in 0..depth {
        let pad = "    ".repeat(level);
        if level % 4 == 3 && level + 1 < depth {
            let _ = writeln!(source, "{pad}class C{level}:");
        } else if level > 0 && (level - 1) % 4 == 3 {
            // Directly under a class inserted above: take `self` so the
            // missing-receiver check does not inflate the expected error count.
            let _ = writeln!(source, "{pad}def f{level}(self):");
        } else {
            let _ = writeln!(source, "{pad}def f{level}():");
        }
        let inner = "    ".repeat(level + 1);
        for i in 0..per_scope {
            let _ = writeln!(source, "{inner}n{level}_{i} = 1");
        }
    }
    let inner = "    ".repeat(depth);
    for i in 0..missing {
        let _ = writeln!(source, "{inner}_r{i} = {MISSING}");
    }
    source
}

fn suggestion_nested(c: &mut Criterion) {
    let code = Arc::new(FileContents::from_source(nested_scopes(16, 60, 20)));
    let mut group = c.benchmark_group("suggestion_whole_file");
    group.bench_function(
        "nested_scopes_16_deep",
        checked(
            || {
                assert_eq!(
                    check_module(code.dupe(), "bench", BENCH_FILE),
                    20,
                    "benchmark `suggestion_whole_file/nested_scopes` produced an unexpected error count"
                )
            },
            || check_module(code.dupe(), "bench", BENCH_FILE),
        ),
    );
    group.finish();
}

/// A function with `names` locals and a long body of the given statements, for the cost of
/// following names through merges.
fn long_function(names: usize, body: impl Iterator<Item = String>) -> String {
    let mut source = String::from("def f(c: int, n: int) -> int:\n");
    for i in 0..names {
        let _ = writeln!(source, "    v{i} = {i}");
    }
    for statement in body {
        source.push_str(&statement);
    }
    source.push_str("    return v0\n");
    source
}

/// A function whose body is one `try` statement, with the body `body` and the clauses `clauses`.
fn try_function(body: impl Iterator<Item = String>, clauses: &str) -> String {
    let mut source = String::from(
        "def g() -> None: ...\n\ndef h() -> bool: ...\n\ndef f() -> None:\n    try:\n",
    );
    for statement in body {
        source.push_str(&statement);
    }
    source.push_str(clauses);
    source
}

/// A function whose body is one `with` statement over `items` context managers that cannot
/// suppress an exception, with the body `body`.
fn with_function(items: usize, body: impl Iterator<Item = String>) -> String {
    let mut source = format!(
        "class Lock:\n    def __enter__(self) -> None: ...\n    def __exit__(self, *args: object) -> None: ...\n\nclass Box:\n    value: int\n\ndef g() -> None: ...\n\ndef f(box: Box) -> None:\n    with {}:\n",
        joined(items, ", ", |k| format!("Lock() as t{k}"))
    );
    for statement in body {
        source.push_str(&statement);
    }
    source
}

fn flow_merges(c: &mut Criterion) {
    let cases = [
        (
            "many_branches_2k",
            long_function(
                200,
                (0..2000).map(|k| {
                    format!(
                        "    if c == {k}:\n        v{} = v{} + 1\n",
                        k % 200,
                        (k * 7) % 200
                    )
                }),
            ),
        ),
        (
            "many_loops_2k",
            long_function(
                100,
                (0..2000).map(|k| {
                    format!(
                        "    for i in range(n):\n        v{} = v{} + 1\n",
                        k % 100,
                        (k * 3) % 100
                    )
                }),
            ),
        ),
        (
            "new_names_in_branches_2k",
            long_function(
                1,
                (0..2000).map(|k| format!("    if c - {k}:\n        w{k} = {k}\n")),
            ),
        ),
        // A branch that a test of a value guards, assigning many names.
        (
            "value_guarded_branch_5k",
            long_function(
                1,
                iter::once("    if n is not None:\n".to_owned())
                    .chain((0..5000).map(|k| format!("        w{k} = {k}\n"))),
            ),
        ),
        // Early exits from a `try` statement, each of which its `finally` body runs on.
        (
            "returns_through_finally_1k",
            long_function(
                200,
                iter::once("    try:\n".to_owned())
                    .chain((0..1000).map(|k| {
                        format!("        if c == {k}:\n            return v{}\n", k % 200)
                    }))
                    .chain(iter::once("    finally:\n        v0 = 0\n".to_owned())),
            ),
        ),
        (
            "nested_branches_and_loops_100",
            long_function(50, {
                let mut indent = String::from("    ");
                (0..100).map(move |k| {
                    let header = if k % 2 == 0 {
                        "if c:".to_owned()
                    } else {
                        format!("for i{k} in range(n):")
                    };
                    let statement = format!("{indent}{header}\n{indent}    v{} = {k}\n", k % 50);
                    indent.push_str("    ");
                    statement
                })
            }),
        ),
        // The body of a `with` statement that may raise after each of many writes, whose join
        // sees the states there: many names written before many writes of one name, and many
        // names each written before one, after a point that may or may not raise.
        (
            "with_body_writes_then_raise_points_1k",
            with_function(
                1,
                (0..1000)
                    .map(|k| format!("        a{k} = {k}\n"))
                    .chain((0..1000).map(|k| format!("        x = {k}\n        g()\n"))),
            ),
        ),
        (
            "with_body_raise_points_after_writes_3k",
            with_function(
                1,
                iter::once("        box.value\n".to_owned())
                    .chain((0..3000).map(|k| format!("        x{k} = {k}\n        g()\n"))),
            ),
        ),
        // A `with` statement over many context managers, each of which may suppress what the
        // later ones raise.
        (
            "with_many_items_200",
            with_function(200, iter::once("        pass\n".to_owned())),
        ),
        (
            "many_loops_in_one_loop_10k",
            long_function(
                100,
                iter::once("    for j in range(n):\n".to_owned()).chain(
                    (0..10000).map(|_| "        for i in range(n):\n            pass\n".to_owned()),
                ),
            ),
        ),
    ];
    let mut group = c.benchmark_group("flow_merges");
    for (name, source) in cases {
        let code = Arc::new(FileContents::from_source(source));
        group.bench_function(
            name,
            checked(
                || {
                    assert_eq!(
                        check_module(code.dupe(), "bench", BENCH_FILE),
                        0,
                        "benchmark `flow_merges/{name}` produced errors"
                    )
                },
                || check_module(code.dupe(), "bench", BENCH_FILE),
            ),
        );
    }
    // The body of a `try` statement that writes many names and then many values of one name, with
    // a call after each that may raise, and that errors where the call has an argument; under a
    // `finally` body, also with a `return` after each.
    let except = "    except ValueError:\n        pass\n";
    let finally = "    finally:\n        pass\n";
    let returning = "\n        if h():\n            return";
    for (name, call, clauses, expected_errors) in [
        ("try_body_writes_then_raise_points_2k", "g()", except, 0),
        (
            "try_body_writes_then_erroring_raise_points_2k",
            "g(1)",
            except,
            2000,
        ),
        ("try_finally_writes_then_raise_points_2k", "g()", finally, 0),
        (
            "try_finally_writes_then_returns_2k",
            &format!("g(){returning}"),
            finally,
            0,
        ),
        (
            "try_finally_writes_then_erroring_returns_2k",
            &format!("g(1){returning}"),
            finally,
            2000,
        ),
    ] {
        let code = Arc::new(FileContents::from_source(try_function(
            (0..2000)
                .map(|k| format!("        a{k} = {k}\n"))
                .chain((0..2000).map(|k| format!("        x = {k}\n        {call}\n"))),
            clauses,
        )));
        group.bench_function(
            name,
            checked(
                || {
                    assert_eq!(
                        check_module(code.dupe(), "bench", BENCH_FILE),
                        expected_errors,
                        "benchmark `flow_merges/{name}`"
                    )
                },
                || check_module(code.dupe(), "bench", BENCH_FILE),
            ),
        );
    }
    group.finish();
}

/// A module whose function `f` has `body`, with the names that the use-def shapes read.
fn use_def_module(body: &str) -> String {
    format!(
        "from contextlib import nullcontext\n\
         class C:\n    a: int = 0\n\
         def g() -> int | None: ...\n\
         def f(c: int, xs: list[int]) -> None:\n{body}"
    )
}

/// The shapes that `use_def_walk` measures, each with its number of repetitions.
fn use_def_shapes() -> Vec<(String, String)> {
    let shape = |name: &str, n: usize, head: &str, each: &dyn Fn(usize) -> String| {
        let mut body = head.to_owned();
        for i in 0..n {
            body.push_str(&each(i));
        }
        (format!("{name}_{n}"), use_def_module(&body))
    };
    let mut shapes = vec![
        // A chain of assignments, each read seeing one definition.
        shape("straight_line", 5000, "    x0 = c\n", &|i| {
            format!("    x{} = x{i}\n", i + 1)
        }),
        // Joins of two definitions, under `if` statements that each narrow `c`.
        shape("branches", 5000, "", &|i| {
            format!("    if c:\n        x{i} = 1\n    else:\n        x{i} = 2\n    print(x{i})\n")
        }),
        // Names that a loop sets, read in the loop where the path entering it leaves them unset.
        shape("loops", 5000, "", &|i| {
            format!("    for v in xs:\n        if v:\n            y{i} = v\n        print(y{i})\n")
        }),
        // The joins after `with` statements whose bodies write an attribute of the name.
        shape("with_writes", 2000, "    x = C()\n", &|_| {
            "    with nullcontext():\n        x.a = 1\n    print(x)\n".to_owned()
        }),
        // Erroring code: names found nowhere, reads after a `del`, reads after a `del` of an
        // attribute, and reads in unreachable code.
        shape("unbound", 5000, "", &|i| format!("    print(missing{i})\n")),
        shape("deletes", 5000, "", &|i| {
            format!("    x{i} = 1\n    del x{i}\n    print(x{i})\n")
        }),
        shape("attribute_deletes", 5000, "    x = C()\n", &|_| {
            "    del x.a\n    print(x)\n".to_owned()
        }),
        shape("unreachable", 5000, "    x = c\n    return\n", &|_| {
            "    print(x)\n".to_owned()
        }),
    ];
    // Chains that each read may walk back through, at three sizes, to show whether the cost of a
    // read grows with the chain.
    for n in [1000, 5000, 10000] {
        shapes.push(shape("narrows", n, "    x = g()\n", &|_| {
            "    if x is not None:\n        pass\n    print(x)\n".to_owned()
        }));
        shapes.push(shape("attribute_writes", n, "    x = C()\n", &|i| {
            format!("    x.a = {i}\n    print(x)\n")
        }));
        shapes.push(shape("item_writes", n, "    x = {}\n", &|i| {
            format!("    x[{i}] = {i}\n    print(x)\n")
        }));
        shapes.push(shape(
            "elif_chain",
            n,
            "    if c == -1:\n        x = -1\n",
            &|i| format!("    elif c == {i}:\n        x = {i}\n"),
        ));
    }
    // A chain of narrows above a join of 16 definitions, with a read after each narrow.
    let wide_join: String = iter::once("    if c == 0:\n        x = 0\n".to_owned())
        .chain((1..15).map(|i| format!("    elif c == {i}:\n        x = {i}\n")))
        .chain(iter::once("    else:\n        x = 15\n".to_owned()))
        .collect();
    shapes.push(shape(
        "narrows_above_a_wide_join",
        10000,
        &wide_join,
        &|_| "    if x is not None:\n        pass\n    print(x)\n".to_owned(),
    ));
    // The assignment in each `if` reaches every later read, so the cost of a read grows with the
    // number of `if` statements before it, here with and without 8 narrows after each `if`.
    for n in [250, 500, 1000] {
        shapes.push(shape("sequential_ifs", n, "    x = 0\n", &|i| {
            format!("    if c:\n        x = {i}\n    print(x)\n")
        }));
        shapes.push(shape("ifs_between_narrows", n, "    x = g()\n", &|i| {
            format!(
                "    if c:\n        x = {i}\n{}    print(x)\n",
                "    if x is not None:\n        pass\n".repeat(8)
            )
        }));
    }
    shapes
}

/// Finding the definition that go-to-definition takes for every name read of a module, as
/// references and the reports do, with one walk for all of the module's reads or a new walk for
/// each, on chains that each read may walk back through, at three sizes. The module is bound once,
/// before the measurement, without solving it, and the throughput is in reads.
fn definition_lookup(c: &mut Criterion) {
    let mut group = c.benchmark_group("definition_lookup");
    group.sample_size(10);
    let narrows = "    if x is not None:\n        pass\n    print(x)\n";
    for n in [1000, 5000, 10000] {
        let shapes = [
            ("narrows", format!("    x = g()\n{}", narrows.repeat(n))),
            (
                "attribute_writes",
                format!(
                    "    x = C()\n{}",
                    (0..n)
                        .map(|i| format!("    x.a = {i}\n    print(x)\n"))
                        .collect::<String>()
                ),
            ),
            // Erroring code on the same chains: a name found nowhere, a name read after its
            // `del`, and deletions of an attribute between the narrows.
            ("unbound_narrows", narrows.repeat(n)),
            (
                "deleted_narrows",
                format!("    x = g()\n    del x\n{}", narrows.repeat(n)),
            ),
            (
                "attribute_deletes_between_narrows",
                format!(
                    "    x = C()\n{}",
                    "    if x is not None:\n        pass\n    del x.a\n    print(x)\n".repeat(n)
                ),
            ),
        ];
        for (name, body) in shapes {
            let walk = UseDefBench::new(&use_def_module(&body));
            group.throughput(Throughput::Elements(walk.reads() as u64));
            group.bench_function(format!("{name}_{n}_one_walk"), |b| {
                b.iter(|| black_box(walk.find_every_definition(true)))
            });
            // A walk for each read takes time quadratic in the length of a chain, seconds for
            // each iteration at 10,000 reads.
            if n < 10000 {
                group.bench_function(format!("{name}_{n}_a_walk_each"), |b| {
                    b.iter(|| black_box(walk.find_every_definition(false)))
                });
            }
        }
    }
    group.finish();
}

/// Walking every name read of a module to the definitions that reach it, over generated modules
/// that each stress one shape of the bindings. The module is bound once, before the measurement,
/// without solving it, and the throughput is in reads.
fn use_def_walk(c: &mut Criterion) {
    let mut group = c.benchmark_group("use_def_walk");
    for (name, source) in use_def_shapes() {
        let walk = UseDefBench::new(&source);
        group.throughput(Throughput::Elements(walk.reads() as u64));
        group.bench_function(name, |b| b.iter(|| black_box(walk.walk_every_read())));
    }
    group.finish();
}

criterion_group!(
    benches,
    attribute_initialization,
    smoke,
    guarded_initialization,
    stored_condition_chain,
    class_fields_in_with,
    nested_with_dead_end,
    nested_loops,
    try_join,
    repeated_overwrites,
    facet_layers,
    enum_members,
    enum_value_access,
    enum_exhaustiveness,
    disabled_open_match_exhaustiveness_check,
    protocol_mismatch,
    type_parameter_defaults,
    union_narrowing,
    isinstance_narrowing,
    narrow_chains,
    vararg_call,
    typevar_mapping,
    dict_from_pairs,
    anon_typed_dict,
    typed_dict_unions,
    overloads,
    nested_generic_constructor,
    nested_nongeneric_constructor,
    nested_getattr,
    user_method_dispatch,
    builtin_method_dispatch,
    method_name_collision,
    constructor_dispatch,
    pandas_method_dispatch,
    loop_field_reads,
    loop_carried,
    loop_convergence,
    loop_field_stores,
    return_inference,
    numeric_library,
    comment_heavy_module,
    suggestion_search,
    suggestion_whole_file,
    suggestion_real,
    suggestion_nested,
    suggestion_discarded_errors,
    flow_merges,
    use_def_walk,
    definition_lookup,
);
criterion_main!(benches);
