/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Where the operations in a `try` body may raise, as the `except` clauses and the `finally` body
//! see the state there.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt::Write;

use crate::binding::raises::Op;
use crate::binding::raises::Raise;
use crate::test::util::TestEnv;
use crate::testcase;

// Storing to an attribute or an item calls `__setattr__` or `__setitem__`, and unpacking checks
// the number of values, so each may raise after the writes before it.
testcase!(
    test_store_and_unpack_may_raise,
    r#"
from typing import Literal, assert_type

class Holder:
    value: int

def attribute(holder: Holder) -> None:
    state = 0
    try:
        state = 1
        holder.value = 2
    except AttributeError:
        assert_type(state, Literal[1])
        state = 2
    assert_type(state, Literal[1, 2])

def item(items: list[int]) -> None:
    state = 0
    try:
        state = 1
        items[0] = 2
    except IndexError:
        assert_type(state, Literal[1])
        state = 2
    assert_type(state, Literal[1, 2])

def unpack(items: list[int]) -> None:
    state = 0
    try:
        state = 1
        first, second = items
    except ValueError:
        assert_type(state, Literal[1])
        state = 2
    assert_type(state, Literal[1, 2])
"#,
);

// A call on the right-hand side raises after the writes before it, whatever the target.
testcase!(
    test_unpack_of_call_may_raise,
    r#"
from typing import Literal, assert_type

def split(line: str) -> None:
    state = 0
    try:
        state = 1
        key, value = line.split("=")
    except ValueError:
        assert_type(state, Literal[1])
"#,
);

// A `def` statement evaluates its defaults and applies its decorators where it runs.
testcase!(
    test_definition_defaults_and_decorators_may_raise,
    r#"
from typing import Callable, Literal, assert_type

def make() -> int: ...

def decorate(f: Callable[[], None]) -> Callable[[], None]: ...

def default() -> None:
    state = 0
    try:
        state = 1
        def inner(x: int = make()) -> None: ...
    except Exception:
        assert_type(state, Literal[1])
        state = 2
    assert_type(state, Literal[1, 2])

def decorator() -> None:
    state = 0
    try:
        state = 1
        @decorate
        def inner() -> None: ...
    except Exception:
        assert_type(state, Literal[1])
        state = 2
    assert_type(state, Literal[1, 2])
"#,
);

// A class body stores its names through the namespace's `__setitem__`, which raises only for a
// namespace that a metaclass's `__prepare__` makes, so a store there, of an assignment, a `def`, a
// bare annotation (into `__annotations__`) or a `for` target, is assumed not to raise.
testcase!(
    test_class_body_stores_are_assumed_not_to_raise,
    r#"
from typing import Literal, assert_type

class WithAssignment:
    state = 0
    try:
        name = 1
    except Exception:
        state = 1
    assert_type(state, Literal[0])

class WithDefinition:
    state = 0
    try:
        def method(self) -> None: ...
    except Exception:
        state = 1
    assert_type(state, Literal[0])

class WithAnnotation:
    state = 0
    try:
        name: int
    except Exception:
        state = 1
    assert_type(state, Literal[0])

class WithLoop:
    state = 0
    try:
        for item in [0, 1]:
            pass
    except Exception:
        state = 1
    assert_type(state, Literal[0])
"#,
);

// Deleting a name that may be unset raises `NameError`; deleting an item calls `__delitem__`.
// Deleting a local that every path has set cannot raise.
testcase!(
    test_delete_may_raise,
    r#"
from typing import Literal, assert_type

def maybe_unset(flag: bool) -> None:
    if flag:
        value = 1
    state = 0
    try:
        state = 1
        del value  # E: `value` may be uninitialized
    except NameError:
        assert_type(state, Literal[1])
        state = 2
    assert_type(state, Literal[1, 2])

def item(items: list[int]) -> None:
    state = 0
    try:
        state = 1
        del items[0]
    except IndexError:
        assert_type(state, Literal[1])

def set_local() -> None:
    value = 1
    state = 0
    try:
        state = 1
        del value
    except NameError:
        state = 2
    assert_type(state, Literal[1])
"#,
);

// The arguments of a special form such as `cast` raise where they run.
testcase!(
    test_special_form_arguments_may_raise,
    r#"
from typing import Literal, assert_type, cast

def make() -> object: ...

def f() -> None:
    state = 0
    try:
        state = 1
        value = cast(int, make())
    except ValueError:
        assert_type(state, Literal[1])
"#,
);

// An augmented assignment calls its operator after evaluating its operand, and a failing
// `assert` raises after evaluating its message: both raise after a walrus in them.
testcase!(
    test_raise_after_walrus_in_operand,
    r#"
from typing import Any, Literal, assert_type

def augmented(total: Any) -> None:
    state = 0
    try:
        total += (state := 1)
    except TypeError:
        assert_type(state, Literal[1])

def assertion(value: int | None) -> None:
    state = 0
    try:
        assert value is not None, (state := 1)
    except AssertionError:
        assert_type(state, Literal[1])
"#,
);

// A `for` loop fetches its first item after evaluating its iterable, and a call runs after its
// arguments, so neither raises before a walrus in them.
testcase!(
    test_no_raise_before_walrus_in_operand,
    r#"
from typing import Literal, assert_type

def consume(value: int) -> int: ...

def iterate() -> None:
    state = 0
    try:
        for item in (state := [1]):
            pass
    except TypeError:
        assert_type(state, list[int])

def call() -> None:
    try:
        _ = consume(value := 1)
    finally:
        assert_type(value, Literal[1])
"#,
);

// An operand after one that always decides a boolean operation never runs, so a call in it raises
// nothing, and a handler does not see the state before it.
testcase!(
    test_operand_after_deciding_operand_does_not_raise,
    r#"
from typing import Literal, assert_type

def check() -> bool: ...

def deciding_and() -> None:
    state = 0
    try:
        state = 1
        _ = False and check()
        state = 2
        check()
    except Exception:
        assert_type(state, Literal[2])

def deciding_or_in_test() -> None:
    state = 0
    try:
        state = 1
        if True or check():
            state = 2
        check()
    except Exception:
        assert_type(state, Literal[2])
"#,
);

// A module-level name that shadows a builtin holds the builtin until the module binds it, so a
// read of it before its definition does not raise. A read of a module-level name that no builtin
// has, or of a function's local before its assignment, raises.
testcase!(
    test_read_before_definition_raises_unless_it_finds_builtin,
    r#"
from typing import Literal, assert_type

def g() -> None: ...

state = 0
try:
    state = 1
    f = open
    state = 2
    g()
except NameError:
    assert_type(state, Literal[2])

def open(path: str) -> None: ...

other = 0
try:
    other = 1
    h = later  # E: `later` is uninitialized
    other = 2
    g()
except NameError:
    assert_type(other, Literal[1, 2])

later = 1

def in_function() -> None:
    local = 0
    try:
        local = 1
        f = len  # E: `len` is uninitialized
        local = 2
        g()
        len = 3
    except NameError:
        assert_type(local, Literal[1, 2])
"#,
);

// Testing the loop's condition again after a pass through the body may raise in the state the
// body leaves. The first test reads a parameter, which is set.
testcase!(
    test_loop_retest_may_raise,
    r#"
from typing import Literal, assert_type

def retest(value: int | None) -> None:
    state = 0
    try:
        while value is not None:  # E: `value` may be uninitialized
            state = 1
            del value
    except NameError:
        assert_type(state, Literal[1])
"#,
);

// Reading a name that a path may leave unset raises in the state of that path, so the `except`
// clauses see the name possibly unset, though the read counts the name as set after it.
testcase!(
    test_read_of_possibly_unset_name_raises_where_unset,
    r#"
def f(flag: bool) -> None:
    if flag:
        value = 1
    try:
        print(value)  # E: `value` may be uninitialized
    except Exception:
        print(value)  # E: `value` may be uninitialized
"#,
);

// A handler that only the read of a name that may be unset reaches sees the path where the read
// raised, so the code after the `try` statement sees the handler's write.
testcase!(
    test_read_of_possibly_unset_name_reaches_handler,
    r#"
from typing import Literal, assert_type

def cond() -> bool: ...

def f() -> None:
    if cond():
        x = 1
    try:
        x  # E: `x` may be uninitialized
    except NameError:
        x = 0
    assert_type(x, Literal[0, 1])
"#,
);

// A `finally` body raises again in the states where an exception entered it, as an `except`
// clause sees them, so a handler that only an attribute read reaches through the body still sees
// a name unset there.
testcase!(
    test_finally_reraises_states_of_assumed_points,
    r#"
from typing import Literal, assert_type

class Holder:
    attr: int

def reraised(h: Holder) -> None:
    try:
        try:
            x = h.attr
        finally:
            pass
    except AttributeError:
        print(x)  # E: `x` is uninitialized

def reraised_twice(h: Holder) -> None:
    try:
        try:
            try:
                x = h.attr
            finally:
                pass
        finally:
            pass
    except AttributeError:
        print(x)  # E: `x` is uninitialized

def written_in_finally(h: Holder) -> None:
    try:
        try:
            x = h.attr
        finally:
            x = 2
    except AttributeError:
        assert_type(x, Literal[2])

def set_before_read(h: Holder) -> None:
    try:
        try:
            x = 1
            y = h.attr
        finally:
            pass
    except AttributeError:
        assert_type(x, Literal[1])
"#,
);

// A `continue` in a `try` statement in a loop leaves the statement before the loop's condition is
// tested again, so its `except` clauses do not catch what that test raises, and the `try`
// statements around the loop do.
testcase!(
    test_loop_retest_runs_outside_try_in_loop,
    r#"
from typing import Literal, assert_type

def f(flag: object) -> None:
    state = 0
    while flag:
        state = 1
        try:
            continue
        except Exception:
            assert_type(state, Literal[1])
            state = 2
    assert_type(state, Literal[0, 1])

def g(items: list[int]) -> None:
    state = None
    try:
        for _ in items:
            try:
                state = 1
                continue
            except KeyError:
                pass
    except Exception:
        assert_type(state, Literal[1] | None)
"#,
);

// Iterating a display of literals into a generator whose element cannot raise, and `assert True`,
// cannot raise.
testcase!(
    test_operations_that_cannot_raise_in_try,
    r#"
from typing import Literal, assert_type

def generator() -> None:
    state = 0
    try:
        state = 1
        lazy = (item for item in [0, 1])
        state = 2
    except ValueError:
        pass
    assert_type(state, Literal[2])

def always_true() -> None:
    state = 0
    try:
        state = 1
        assert True
        state = 2
    except AssertionError:
        pass
    assert_type(state, Literal[2])
"#,
);

// `from m import a, b` binds `a` before importing `b` fails, as `import a, b` does.
testcase!(
    test_from_import_binds_earlier_names_before_later_one_fails,
    r#"
try:
    from os import path, sep
except ImportError:
    path  # E: `path` may be uninitialized
    sep  # E: `sep` is uninitialized
    path = sep = None
"#,
);

// A comprehension fetches each item after the one before it is evaluated, so its handler sees
// the assignment expressions of the earlier items, and so does a generator expression, whose body
// is taken to run where the expression is.
testcase!(
    test_comprehension_fetch_raises_after_earlier_items,
    r#"
from typing import Iterator, assert_type

def compute(value: int) -> int: ...
def values() -> Iterator[int]: ...

def comprehension() -> None:
    latest = None
    try:
        [(latest := compute(value)) for value in values()]
    except Exception:
        assert_type(latest, int | None)

def generator() -> None:
    latest = None
    try:
        items = ((latest := compute(value)) for value in values())
    except Exception:
        assert_type(latest, int | None)
"#,
);

// Each iteration of a comprehension after the first stores its item in the target and tests the
// conditions in the state that the iteration before it leaves, so a handler sees the assignment
// expressions of the earlier items when unpacking an item or a condition raises, also where
// fetching the items cannot raise.
testcase!(
    test_comprehension_store_and_condition_raise_after_earlier_items,
    r#"
from typing import Literal, LiteralString, assert_type

def check(value: int) -> bool: ...

def unpacking() -> None:
    latest = None
    try:
        [(latest := first) for first, second in ("ab", "cd")]
    except ValueError:
        assert_type(latest, LiteralString | None)

def unpacking_of_unset_name() -> None:
    try:
        [(latest := first) for first, second in ("ab", "cd")]
    except ValueError:
        print(latest)  # E: `latest` may be uninitialized

def condition() -> None:
    latest = None
    try:
        [(latest := value) for value in (1, 2) if check(value)]
    except ValueError:
        assert_type(latest, Literal[1, 2] | None)

def generator() -> None:
    latest = None
    try:
        list((latest := first) for first, second in ("ab", "cd"))
    except ValueError:
        assert_type(latest, LiteralString | None)
"#,
);

// A generator expression's body runs when the generator is iterated, which the binder takes to be
// where the expression is, so the reads in the body of a generator that is never iterated raise
// there too.
testcase!(
    bug = "The body of a generator that is never iterated raises where it is created",
    test_generator_body_raises_where_created,
    r#"
def cond() -> bool: ...
def use(x: int) -> None: ...

def never_iterated() -> None:
    if cond():
        x = 1
    try:
        items = (x for _ in (1,))  # E: `x` may be uninitialized
        x = 2
    finally:
        use(x)  # E: `x` may be uninitialized
"#,
);

// A context manager's `__exit__` runs on every way out of its body, and may raise in the state
// that way leaves.
testcase!(
    test_with_exit_raises_on_every_way_out,
    r#"
from typing import Literal, assert_type

class Lock:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

def on_break(items: list[int]) -> None:
    state = None
    for _ in items:
        try:
            with Lock():
                state = 1
                break
        except Exception:
            assert_type(state, Literal[1] | None)

def on_return() -> None:
    state = None
    try:
        with Lock():
            state = 1
            return
    except Exception:
        assert_type(state, Literal[1] | None)

def on_return_from_try_in_body() -> None:
    state = None
    try:
        with Lock():
            try:
                state = 1
                return
            except KeyError:
                pass
    except Exception:
        assert_type(state, Literal[1] | None)
"#,
);

// Reading or deleting a name of the scope that no path has set raises for certain, so the handler
// sees the name unset there.
testcase!(
    test_read_of_unset_name_raises,
    r#"
from typing import Literal, assert_type

def read() -> None:
    try:
        value  # E: `value` is uninitialized
    except NameError:
        assert_type(value, Literal[3])  # E: `value` is uninitialized
    value = 3

def delete(flag: bool) -> None:
    try:
        del value  # E: `value` is uninitialized
        value = 1
        print(flag)
    except Exception:
        assert_type(value, Literal[1])  # E: `value` may be uninitialized
"#,
);

// Deleting a name that no path has set raises in every kind of scope: a class body deletes a name
// from its own namespace, though it reads one it has not set from the enclosing scopes.
testcase!(
    test_delete_of_unset_name_raises_in_every_scope,
    r#"
from typing import Literal, assert_type

def function() -> None:
    state = 0
    try:
        del value  # E: `value` is uninitialized
        state = 1
    except NameError:
        state = 2
    assert_type(state, Literal[1, 2])

class Body:
    state = 0
    try:
        del value  # E: `value` is uninitialized
        state = 1
    except NameError:
        state = 2
    assert_type(state, Literal[1, 2])

state = 0
try:
    del value  # E: `value` is uninitialized
    state = 1
except NameError:
    state = 2
assert_type(state, Literal[1, 2])
"#,
);

// A generator expression's body runs when the generator is iterated, which is taken to be where
// the expression is, as for its walrus targets, so a handler around it sees the states in its
// element.
testcase!(
    test_generator_element_raises,
    r#"
from typing import Literal, assert_type

def check(value: int) -> int: ...

def consume(items: list[int]) -> None:
    state = 0
    try:
        list(check((state := 9)) + check((state := 10)) for _ in items)
    except Exception:
        assert_type(state, Literal[0, 9, 10])
"#,
);

// A walrus in a test that runs on some paths of a `finally` body only is still one of the body's
// writes, so the code after the statement sees its target as the body leaves it.
testcase!(
    test_finally_walrus_in_later_test,
    r#"
from typing import Literal, assert_type

def run() -> None: ...

def label() -> str: ...

def in_elif(flag: bool) -> None:
    value = 0
    try:
        run()
    finally:
        if flag:
            pass
        elif (value := label()):
            pass
    assert_type(value, Literal[0] | str)

def in_guard(subject: object) -> None:
    value = 0
    try:
        run()
    finally:
        match subject:
            case int() if (value := label()):
                pass
    assert_type(value, Literal[0] | str)
"#,
);

// A walrus in a nested function's or class's header (a decorator, a default, a base, or an
// annotation the module evaluates eagerly) is evaluated in the `finally` body's scope, so it is one
// of the body's writes, which a `return` through the body leaves with.
testcase!(
    test_finally_walrus_in_decorator,
    r#"
from typing import Any, reveal_type

def keep(f: Any) -> Any: ...

def in_decorator() -> None:
    y = None
    try:
        try:
            return
        finally:
            @(y := keep)
            def f() -> None: ...
    finally:
        reveal_type(y)  # E: revealed type: (f: Any) -> Any
"#,
);

// So is a walrus in a parameter default.
testcase!(
    test_finally_walrus_in_default,
    r#"
from typing import Literal, assert_type

def in_default() -> None:
    y = None
    try:
        try:
            return
        finally:
            def f(a: int = (y := 1)) -> None: ...
    finally:
        assert_type(y, Literal[1])
"#,
);

// So is a walrus in a nested class's base or keyword, or in a nested function's annotation that
// the module evaluates eagerly.
testcase!(
    test_finally_walrus_in_class_header_and_annotation,
    r#"
from typing import Literal, assert_type

class Base: ...

class Flagged:
    def __init_subclass__(cls, flag: int) -> None: ...

def in_base() -> None:
    y = None
    try:
        try:
            return
        finally:
            class C((y := Base)): ...  # E: Invalid expression form for base class
    finally:
        assert_type(y, type[Base])

def in_keyword() -> None:
    y = None
    try:
        try:
            return
        finally:
            class C(Flagged, flag=(y := 3)): ...
    finally:
        assert_type(y, Literal[3])

def in_parameter_annotation() -> None:
    y = None
    try:
        try:
            return
        finally:
            def f(a: (y := int)) -> None: ...
    finally:
        assert_type(y, type[int])

def in_return_annotation() -> None:
    y = None
    try:
        try:
            return
        finally:
            def f() -> (y := int): ...
    finally:
        assert_type(y, type[int])
"#,
);

// A postponed annotation is not evaluated, so a walrus in it is not one of the `finally` body's
// writes. CPython rejects a walrus in an annotation under `from __future__ import annotations` at
// compile time, so this only pins how the binder treats it.
testcase!(
    test_finally_walrus_in_postponed_annotation,
    r#"
from __future__ import annotations
from typing import assert_type

def in_annotation() -> None:
    y = None
    try:
        try:
            return
        finally:
            def f(a: (y := int)) -> None: ...
    finally:
        assert_type(y, None)
"#,
);

// A walrus in a nested function's or lambda's body binds in that body's scope, which runs later,
// so it is not one of the `finally` body's writes.
testcase!(
    test_finally_walrus_in_nested_body,
    r#"
from typing import assert_type

def in_function_body() -> None:
    y = None
    try:
        try:
            return
        finally:
            def f() -> None:
                (y := 1)
    finally:
        assert_type(y, None)

def in_lambda_body() -> None:
    y = None
    try:
        try:
            return
        finally:
            g = lambda: (y := 1)
    finally:
        assert_type(y, None)
"#,
);

// An assumed raise point leaves a name that the statement has not bound yet unset only where no
// certain path sets it. A name that an earlier `del` or partial binding may have left unset stays
// possibly unset there, with the values it has on the other paths.
testcase!(
    test_assumed_point_keeps_set_values,
    r#"
from typing import Literal, assert_type

class Holder:
    value: int

def deleted(holder: Holder, flag: bool) -> None:
    state = 1
    if flag:
        del state
    try:
        holder.value
        state = 5
    finally:
        assert_type(state, Literal[1, 5])  # E: `state` may be uninitialized

def partially_bound(holder: Holder, flag: bool) -> None:
    if flag:
        state = 1
    try:
        holder.value
        state = 5
    finally:
        assert_type(state, Literal[1, 5])  # E: `state` may be uninitialized

def not_bound_yet(holder: Holder) -> None:
    try:
        state = holder.value
    finally:
        assert_type(state, int)

def deleted_before_builtin_read() -> None:
    try:
        state = 31
        del state
        raise ValueError((state := 35))
    except Exception:
        assert_type(state, Literal[35])
"#,
);

// A class body reads a class-local it may not have set from the module's globals on the paths that
// did not set it, as `LOAD_NAME` does, but master's binder reads it as possibly unset there. The
// read's raise point agrees with that error, so a `finally` body sees the name unset where the read
// may raise. Once the binder reads the global there, both errors go, and `y` and `w` are
// `Literal[1, '']`.
testcase!(
    bug = "A class body does not read a possibly unset class-local from the module's globals",
    test_class_body_read_raises_where_the_read_may_be_unset,
    r#"
from typing import Literal, assert_type

def cond() -> bool: ...

x = ""
z = ""

class AtModule:
    if cond():
        x = 1
    try:
        y = x  # E: `x` may be uninitialized
    finally:
        assert_type(y, Literal[1])  # E: `y` may be uninitialized

def in_function() -> None:
    z = 0
    class InFunction:
        if cond():
            z = 1
        try:
            w = z  # E: `z` may be uninitialized
        finally:
            assert_type(w, Literal[1])  # E: `w` may be uninitialized

# Without a global, the read raises `NameError` where the class body did not set the name, so
# both errors are right.
class NoGlobal:
    if cond():
        v = 1
    try:
        u = v  # E: `v` may be uninitialized
    finally:
        assert_type(u, Literal[1])  # E: `u` may be uninitialized
"#,
);

// A certain raise point has the values its path wrote at an earlier, assumed point.
testcase!(
    test_certain_point_after_assumed_point,
    r#"
from typing import Literal, assert_type

class Holder:
    value: int

def run() -> None: ...

def after_write(holder: Holder) -> None:
    state = 0
    try:
        run()
        del state
        other = holder.value
        run()
    except Exception:
        assert_type(state, Literal[0])  # E: `state` may be uninitialized

def after_attribute_delete(holder: Holder) -> None:
    state = 0
    try:
        run()
        del state
        del holder.value
        run()
    except Exception:
        assert_type(state, Literal[0])  # E: `state` may be uninitialized
"#,
);

/// Where a row's statement runs.
#[derive(Clone, Copy)]
enum Body {
    Function,
    /// A class body, which stores its names in the class's namespace.
    Class,
}

/// A statement that runs an operation, after `x = 1` in a `try` body.
struct Row {
    name: &'static str,
    body: Body,
    statement: &'static [&'static str],
    /// The values of `x` where the statement's other operations raise.
    others: &'static [&'static str],
    /// The values of `x` where the operation raises.
    raises: &'static [&'static str],
}

/// Every operation, each of which `rows` gives its rows.
const OPS: &[Op] = &[
    Op::Expression(Raise::Never),
    Op::Expression(Raise::Certain),
    Op::Expression(Raise::Assumed),
    Op::Expression(Raise::IfUnset),
    Op::TruthTest,
    Op::Fetch,
    Op::LoopRetest,
    Op::AttributeStore,
    Op::ItemStore,
    Op::Unpacking,
    Op::DeleteUnsetName,
    Op::AugmentedRead,
    Op::AugmentedOperator,
    Op::ClassNamespaceStore,
    Op::Decorator,
    Op::MetaclassCall,
    Op::SpecialFormCall,
    Op::Import,
    Op::FromImportName,
    Op::WithEnter,
    Op::WithExit,
    Op::Pattern,
    Op::FailingAssert,
    Op::Raise,
    Op::Reraise,
];

/// The rows that run `op`, by an exhaustive match, so that every operation has rows.
fn rows(op: Op) -> &'static [Row] {
    match op {
        Op::Expression(Raise::Never) => &[Row {
            name: "expression_never",
            body: Body::Function,
            statement: &["y = (1, 2)"],
            others: &[],
            raises: &["1"],
        }],
        // Reading a name that a path leaves unset raises in the state of that path.
        Op::Expression(Raise::Certain) => &[
            Row {
                name: "expression_certain",
                body: Body::Function,
                statement: &["y = begin()"],
                others: &[],
                raises: &["1"],
            },
            Row {
                name: "possibly_unset_read",
                body: Body::Function,
                statement: &[
                    "if flag:",
                    "    y = 3",
                    "x = 3",
                    "z = y  # E: `y` may be uninitialized",
                ],
                others: &["1"],
                raises: &["3"],
            },
        ],
        Op::Expression(Raise::Assumed) => &[Row {
            name: "expression_assumed",
            body: Body::Function,
            statement: &["y = holder.value"],
            others: &[],
            raises: &["1"],
        }],
        Op::Expression(Raise::IfUnset) => &[Row {
            name: "expression_if_unset",
            body: Body::Function,
            statement: &["y = x"],
            others: &[],
            raises: &["1"],
        }],
        Op::TruthTest => &[Row {
            name: "truth_test",
            body: Body::Function,
            statement: &["if flag:", "    pass"],
            others: &[],
            raises: &["1"],
        }],
        Op::Fetch => &[Row {
            name: "fetch",
            body: Body::Function,
            statement: &["y = [0 for _ in items]"],
            others: &[],
            raises: &["1"],
        }],
        Op::LoopRetest => &[Row {
            name: "loop_retest",
            body: Body::Function,
            statement: &["while flag:", "    x = 3"],
            others: &["1"],
            raises: &["3"],
        }],
        Op::AttributeStore => &[Row {
            name: "attribute_store",
            body: Body::Function,
            statement: &["holder.value = 3"],
            others: &[],
            raises: &["1"],
        }],
        Op::ItemStore => &[Row {
            name: "item_store",
            body: Body::Function,
            statement: &["items[0] = 3"],
            others: &[],
            raises: &["1"],
        }],
        // Unpacking raises before it stores a target.
        Op::Unpacking => &[Row {
            name: "unpacking",
            body: Body::Function,
            statement: &["x, y = pair"],
            others: &[],
            raises: &["1"],
        }],
        // Deleting a name raises in the state of the paths that leave it unset.
        Op::DeleteUnsetName => &[Row {
            name: "delete_unset_name",
            body: Body::Function,
            statement: &[
                "if flag:",
                "    y = 3",
                "x = 3",
                "del y  # E: `y` may be uninitialized",
            ],
            others: &["1"],
            raises: &["3"],
        }],
        // The read runs before the value, and the operator and the store after it.
        Op::AugmentedRead => &[Row {
            name: "augmented_read",
            body: Body::Function,
            statement: &["items[0] += (x := 3)"],
            others: &["3"],
            raises: &["1"],
        }],
        // The operator raises before the store.
        Op::AugmentedOperator => &[Row {
            name: "augmented_operator",
            body: Body::Function,
            statement: &["x += 3"],
            others: &[],
            raises: &["1"],
        }],
        Op::ClassNamespaceStore => &[Row {
            name: "class_namespace_store",
            body: Body::Class,
            statement: &["y = 3"],
            others: &[],
            raises: &["1"],
        }],
        Op::Decorator => &[Row {
            name: "decorator",
            body: Body::Function,
            statement: &["@identity", "def inner() -> None: ..."],
            others: &[],
            raises: &["1"],
        }],
        Op::MetaclassCall => &[Row {
            name: "metaclass_call",
            body: Body::Function,
            statement: &["class Inner:", "    pass"],
            others: &[],
            raises: &["1"],
        }],
        Op::SpecialFormCall => &[Row {
            name: "special_form_call",
            body: Body::Function,
            statement: &["T = TypeVar(\"T\")"],
            others: &[],
            raises: &["1"],
        }],
        Op::Import => &[Row {
            name: "import",
            body: Body::Function,
            statement: &["import os"],
            others: &[],
            raises: &["1"],
        }],
        // The second name is imported after the first is bound.
        Op::FromImportName => &[Row {
            name: "from_import_name",
            body: Body::Function,
            statement: &["from os import sep as x, path"],
            others: &["1"],
            raises: &["LiteralString"],
        }],
        // Entering raises before the target is bound.
        Op::WithEnter => &[Row {
            name: "with_enter",
            body: Body::Function,
            statement: &["with manager as x:", "    pass"],
            others: &["None"],
            raises: &["1"],
        }],
        Op::WithExit => &[Row {
            name: "with_exit",
            body: Body::Function,
            statement: &["with manager:", "    x = 3"],
            others: &["1"],
            raises: &["3"],
        }],
        Op::Pattern => &[Row {
            name: "pattern",
            body: Body::Function,
            statement: &["match flag:", "    case Holder():", "        pass"],
            others: &[],
            raises: &["1"],
        }],
        // A failing assertion raises after its message, on the path on which its test is false.
        Op::FailingAssert => &[
            Row {
                name: "failing_assert",
                body: Body::Function,
                statement: &["assert flag, (x := 3)"],
                others: &["1"],
                raises: &["3"],
            },
            Row {
                name: "failing_assert_without_message",
                body: Body::Function,
                statement: &["assert not (x := 3) is flag"],
                others: &[],
                raises: &["3"],
            },
        ],
        Op::Raise => &[Row {
            name: "raise",
            body: Body::Function,
            statement: &["if flag:", "    x = 3", "    raise error"],
            others: &["1"],
            raises: &["3"],
        }],
        // A `finally` body that an exception ran raises it again from its end.
        Op::Reraise => &[Row {
            name: "reraise",
            body: Body::Function,
            statement: &["try:", "    begin()", "    x = 3", "finally:", "    x = 4"],
            others: &[],
            raises: &["4"],
        }],
    }
}

/// The type of a value of `x` in `values`, which are integer literals and type names.
fn type_of(values: &[&str]) -> String {
    let mut literals: Vec<u8> = values
        .iter()
        .filter_map(|value| value.parse::<u8>().ok())
        .collect();
    literals.sort_unstable();
    literals.dedup();
    let literals: Vec<String> = literals.iter().map(|value| value.to_string()).collect();
    let mut parts = vec![format!("Literal[{}]", literals.join(", "))];
    parts.extend(
        ["LiteralString", "None"]
            .into_iter()
            .filter(|name| values.contains(name))
            .map(str::to_owned),
    );
    parts.join(" | ")
}

// Every operation in a `try` body, after `x = 1` and after a call that raises before it: the
// `except` clause sees `x` where the operation raises if `Op::records` records it, and where the
// statement's other operations raise. A function per row, named after it.
fn env_operation_raise_points() -> TestEnv {
    let mut code = String::from(
        "from typing import Callable, Literal, LiteralString, TypeVar, assert_type\n\nclass Holder:\n    value: int\n\nclass Manager:\n    def __enter__(self) -> None: ...\n    def __exit__(self, *args: object) -> None: ...\n\ndef begin() -> None: ...\n\ndef identity(f: Callable[[], None]) -> Callable[[], None]: ...\n",
    );
    for op in OPS {
        for row in rows(*op) {
            let mut values = vec!["0"];
            values.extend(row.others);
            if op.records() {
                values.extend(row.raises);
            }
            writeln!(
                code,
                "\ndef op_{}(items: list[int], flag: object, holder: Holder, pair: tuple[int, int], error: Exception, manager: Manager) -> None:",
                row.name
            )
            .unwrap();
            let indent = match row.body {
                Body::Function => 4,
                Body::Class => {
                    code.push_str("    class Namespace:\n");
                    8
                }
            };
            writeln!(
                code,
                "{:indent$}x = 0\n{:indent$}try:\n{:indent$}    begin()\n{:indent$}    x = 1",
                "", "", "", ""
            )
            .unwrap();
            for line in row.statement {
                writeln!(code, "{:indent$}    {line}", "").unwrap();
            }
            writeln!(
                code,
                "{:indent$}    x = 2\n{:indent$}except Exception:\n{:indent$}    assert_type(x, {})",
                "",
                "",
                "",
                type_of(&values)
            )
            .unwrap();
        }
    }
    TestEnv::one("operations", &code)
}

testcase!(
    test_operation_raise_points,
    env_operation_raise_points(),
    r#"
import operations
"#,
);

// A class statement evaluates its decorators, then its bases and keywords, and only then runs its
// body and calls its metaclass, so those raise in the state its header's assignment expressions
// leave. A `def` statement evaluates its decorators, defaults and annotations before its
// decorators are applied.
testcase!(
    test_definition_raises_after_its_header,
    r#"
from typing import Callable, Literal, assert_type

class Meta(type): ...

class Flagged:
    def __init_subclass__(cls, flag: int) -> None: ...

class Base: ...

def keep(c: type) -> type: ...

def identity(f: Callable[..., None]) -> Callable[..., None]: ...

def make() -> int: ...

def metaclass_keyword() -> None:
    try:
        class C(metaclass=(m := Meta)): ...
    except Exception:
        assert_type(m, type[Meta])

def metaclass_keyword_after_value() -> None:
    m = None
    try:
        class C(metaclass=(m := Meta)): ...
    except Exception:
        assert_type(m, type[Meta])

def decorated_class() -> None:
    m = None
    try:
        @keep
        class C(metaclass=(m := Meta)): ...
    except Exception:
        assert_type(m, type[Meta])

def keyword() -> None:
    n = None
    try:
        class C(Flagged, flag=(n := 3)): ...
    except Exception:
        assert_type(n, Literal[3])

def base() -> None:
    b = None
    try:
        class C((b := Base)): ...  # E: Invalid expression form for base class
    except Exception:
        assert_type(b, type[Base])

def default() -> None:
    x = None
    try:
        def f(a: int = (x := 1), b: int = make()) -> None: ...
    except Exception:
        assert_type(x, Literal[1])

def decorated_function() -> None:
    x = None
    try:
        @identity
        def f(a: int = (x := 1)) -> None: ...
    except Exception:
        assert_type(x, Literal[1])
"#,
);

// The bases of a class statement and the annotations of a `def` statement, unless they are
// postponed, are evaluated where they appear, so reading a name, reading an attribute and
// subscripting a type there raise before the header's later assignment expressions run.
testcase!(
    test_definition_type_expressions_raise,
    r#"
from typing import Literal, assert_type

class Flagged:
    def __init_subclass__(cls, flag: int) -> None: ...

class Types:
    Base = Flagged
    Item = int

def g() -> None: ...

def base_attribute() -> None:
    n = 0
    try:
        class C(Types.Base, flag=(n := 3)): ...
    except Exception:
        assert_type(n, Literal[0, 3])

def base_name(present: bool) -> None:
    n = 0
    if present:
        Base = Flagged
    try:
        class C(Base, flag=(n := 3)): ...
    except Exception:
        assert_type(n, Literal[0, 3])

def parameter_annotation() -> None:
    x = 0
    try:
        def f(a: Types.Item = (x := 1)) -> None: ...
        x = 2
        g()
    except Exception:
        assert_type(x, Literal[1, 2])

def return_annotation() -> None:
    x = 0
    try:
        def f(a: int = (x := 1)) -> list[int]: ...
        x = 2
        g()
    except Exception:
        assert_type(x, Literal[1, 2])
"#,
);

// Postponed annotations are not evaluated where they appear, so they raise nothing there. A class
// statement's bases are evaluated where they appear even then.
testcase!(
    test_postponed_annotations_do_not_raise,
    r#"
from __future__ import annotations
from typing import Literal, assert_type

class Flagged:
    def __init_subclass__(cls, flag: int) -> None: ...

class Types:
    Base = Flagged
    Item = int

def g() -> None: ...

def annotation() -> None:
    x = 0
    try:
        def f(a: Types.Item = (x := 1)) -> list[Types.Item]: ...
        x = 2
        g()
    except Exception:
        assert_type(x, Literal[2])

def base_attribute() -> None:
    n = 0
    try:
        class C(Types.Base, flag=(n := 3)): ...
    except Exception:
        assert_type(n, Literal[0, 3])
"#,
);

// Leaving an `except ... as e` clause deletes `e`, also when the clause raises, so the `finally`
// body or the enclosing handler that the clause's exception reaches sees `e` unset. A `finally`
// body inside the clause runs before the deletion.
testcase!(
    test_exception_name_is_deleted_where_its_clause_raises,
    r#"
def may_fail() -> None: ...
def log(error: Exception) -> None: ...

def to_finally() -> None:
    try:
        may_fail()
    except Exception as e:
        log(e)
    finally:
        print(e)  # E: `e` is uninitialized

def to_enclosing_handler() -> None:
    try:
        try:
            may_fail()
        except ValueError as e:
            raise RuntimeError(e)
    except RuntimeError:
        print(e)  # E: `e` is uninitialized

def finally_in_clause() -> None:
    try:
        may_fail()
    except Exception as e:
        try:
            log(e)
        finally:
            print(e)
"#,
);

/// A construct between a write and an enclosing `except` clause.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Construct {
    /// A `try` statement whose `except` clause catches some exceptions.
    Except,
    /// A `try` statement with a `finally` body.
    Finally,
    /// A `with` statement, whose context manager's `__enter__` and `__exit__` may raise.
    With,
    /// A `for` loop, whose fetch of an item may raise.
    Loop,
}

/// How control leaves the innermost body after the write.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Jump {
    Break,
    Continue,
    Return,
    Raise,
    FallThrough,
}

/// What the `finally` bodies of a case do to the name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FinallyBody {
    Pass,
    Write,
    Delete,
}

/// The value of the name on a path: what it holds, or held before a `finally` body deleted it,
/// which Pyrefly keeps as its type.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct State {
    /// `None`, or the literal integer.
    value: Option<u8>,
    deleted: bool,
}

type States = BTreeSet<State>;

/// The states in which code completes, jumps out and raises.
#[derive(Default)]
struct Outcome {
    completes: States,
    jumps: BTreeMap<Jump, States>,
    raises: States,
}

impl Outcome {
    fn leaving(&self) -> States {
        let mut states = self.completes.clone();
        states.extend(self.raises.iter().copied());
        self.jumps
            .values()
            .for_each(|jumped| states.extend(jumped.iter().copied()));
        states
    }
}

struct Case<'a> {
    jump: Jump,
    stack: &'a [Construct],
    finally_body: FinallyBody,
}

impl Case<'_> {
    /// How the code from the `i`-th construct on, entered in `entry`, completes, jumps out and
    /// raises, by what Python runs: the write and the jump; a `try` statement's `except` clause,
    /// which may catch what its body raises; its `finally` body, on every way out of the body; a
    /// context manager's `__enter__`, then its `__exit__` on every way out of the body, either of
    /// which may raise; and a loop's fetch of each item, which may raise, until a `break`. A
    /// `finally` body runs once, on the join of the states it runs in. `finally_runs` gets the
    /// states each `finally` body runs in, by construct.
    fn outcome(&self, i: usize, entry: &States, finally_runs: &mut [States]) -> Outcome {
        let Some(construct) = self.stack.get(i) else {
            let written = States::from([State {
                value: Some(1),
                deleted: false,
            }]);
            let mut outcome = Outcome::default();
            match self.jump {
                Jump::FallThrough => outcome.completes = written,
                Jump::Raise => outcome.raises = written,
                jump => {
                    outcome.jumps.insert(jump, written);
                }
            }
            return outcome;
        };
        match construct {
            Construct::Except => {
                let mut outcome = self.outcome(i + 1, entry, finally_runs);
                outcome.completes.extend(outcome.raises.iter().copied());
                outcome
            }
            Construct::Finally => {
                let body = self.outcome(i + 1, entry, finally_runs);
                let runs = body.leaving();
                let after = |states: &States| -> States {
                    if states.is_empty() {
                        return States::new();
                    }
                    match self.finally_body {
                        FinallyBody::Pass => states.clone(),
                        FinallyBody::Write => States::from([State {
                            value: Some(2),
                            deleted: false,
                        }]),
                        FinallyBody::Delete => runs
                            .iter()
                            .map(|state| State {
                                deleted: true,
                                ..*state
                            })
                            .collect(),
                    }
                };
                let mut raises = after(&body.raises);
                // Deleting a name that is unset raises.
                if self.finally_body == FinallyBody::Delete {
                    raises.extend(runs.iter().filter(|state| state.deleted).copied());
                }
                finally_runs[i].extend(runs.iter().copied());
                Outcome {
                    completes: after(&body.completes),
                    jumps: body
                        .jumps
                        .iter()
                        .map(|(jump, states)| (*jump, after(states)))
                        .collect(),
                    raises,
                }
            }
            Construct::With => {
                let mut outcome = self.outcome(i + 1, entry, finally_runs);
                let exits = outcome.leaving();
                outcome.raises.extend(entry.iter().copied());
                outcome.raises.extend(exits);
                outcome
            }
            Construct::Loop => {
                // The states at the loop's head, until they stop growing.
                let mut head = entry.clone();
                loop {
                    let mut runs = vec![States::new(); self.stack.len()];
                    let body = self.outcome(i + 1, &head, &mut runs);
                    let mut back = body.completes.clone();
                    back.extend(
                        body.jumps
                            .get(&Jump::Continue)
                            .into_iter()
                            .flatten()
                            .copied(),
                    );
                    let next: States = entry.union(&back).copied().collect();
                    if next != head {
                        head = next;
                        continue;
                    }
                    for (all, run) in finally_runs.iter_mut().zip(runs) {
                        all.extend(run);
                    }
                    let mut completes = head;
                    completes.extend(body.jumps.get(&Jump::Break).into_iter().flatten().copied());
                    let mut raises = entry.clone();
                    raises.extend(body.raises.iter().copied());
                    raises.extend(back);
                    return Outcome {
                        completes,
                        jumps: body
                            .jumps
                            .into_iter()
                            .filter(|(jump, _)| !matches!(jump, Jump::Break | Jump::Continue))
                            .collect(),
                        raises,
                    };
                }
            }
        }
    }
}

/// The error Pyrefly reports for a read or a deletion of the name in `states`, if it may be unset.
fn unset_error(states: &States) -> &'static str {
    if states.iter().all(|state| state.deleted) {
        "  # E: `x` is uninitialized"
    } else if states.iter().any(|state| state.deleted) {
        "  # E: `x` may be uninitialized"
    } else {
        ""
    }
}

// Every way control leaves a body after a write, across every construct between the write and an
// enclosing `except` clause, one or two deep, with `finally` bodies that do nothing, write the name
// or delete it. The clause sees the name in every state in which something that may raise and
// reach it runs (see `Case::outcome`). A function per case, named after its jump, its constructs
// from the outermost one and what its `finally` bodies do.
fn env_writes_before_jumps() -> TestEnv {
    let mut code = String::from(
        "from typing import Literal, assert_type\n\nclass Manager:\n    def __enter__(self) -> None: ...\n    def __exit__(self, *args: object) -> None: ...\n\ndef begin() -> None: ...\n",
    );
    let constructs = [
        (Construct::Except, "except"),
        (Construct::Finally, "finally"),
        (Construct::With, "with"),
        (Construct::Loop, "loop"),
    ];
    let jumps = [
        (Jump::Break, "break"),
        (Jump::Continue, "continue"),
        (Jump::Return, "return"),
        (Jump::Raise, "raise"),
        (Jump::FallThrough, "fall_through"),
    ];
    let finally_bodies = [
        (FinallyBody::Pass, "pass", ""),
        (FinallyBody::Write, "x = 2", "_write"),
        (FinallyBody::Delete, "del x", "_delete"),
    ];
    let stacks = constructs.iter().map(|construct| vec![*construct]).chain(
        constructs
            .iter()
            .flat_map(|outer| constructs.iter().map(move |inner| vec![*outer, *inner])),
    );
    for stack in stacks {
        let kinds: Vec<Construct> = stack.iter().map(|(construct, _)| *construct).collect();
        for (jump, jump_name) in jumps {
            if matches!(jump, Jump::Break | Jump::Continue) && !kinds.contains(&Construct::Loop) {
                continue;
            }
            for (finally_body, statement, suffix) in finally_bodies {
                if finally_body != FinallyBody::Pass && !kinds.contains(&Construct::Finally) {
                    continue;
                }
                let case = Case {
                    jump,
                    stack: &kinds,
                    finally_body,
                };
                let mut finally_runs = vec![States::new(); kinds.len()];
                let begun = States::from([State {
                    value: None,
                    deleted: false,
                }]);
                let mut seen = case.outcome(0, &begun, &mut finally_runs).raises;
                // `begin` may raise before anything else runs.
                seen.extend(begun);
                let names: Vec<&str> = stack.iter().map(|(_, name)| *name).collect();
                writeln!(
                    code,
                    "\ndef {jump_name}_{}{suffix}(items: list[int], error: Exception) -> None:\n    x = None\n    try:\n        begin()",
                    names.join("_")
                )
                .unwrap();
                let mut indent = 8;
                for construct in &kinds {
                    let header = match construct {
                        Construct::Except | Construct::Finally => "try:",
                        Construct::With => "with Manager():",
                        Construct::Loop => "for _ in items:",
                    };
                    writeln!(code, "{:indent$}{header}", "").unwrap();
                    indent += 4;
                }
                writeln!(code, "{:indent$}x = 1", "").unwrap();
                match jump {
                    Jump::Break | Jump::Continue | Jump::Return => {
                        writeln!(code, "{:indent$}{jump_name}", "").unwrap()
                    }
                    Jump::Raise => writeln!(code, "{:indent$}raise error", "").unwrap(),
                    Jump::FallThrough => {}
                }
                for (i, construct) in kinds.iter().enumerate().rev() {
                    indent -= 4;
                    match construct {
                        Construct::Except => writeln!(
                            code,
                            "{:indent$}except KeyError:\n{:indent$}    pass",
                            "", ""
                        )
                        .unwrap(),
                        Construct::Finally => {
                            let error = if finally_body == FinallyBody::Delete {
                                unset_error(&finally_runs[i])
                            } else {
                                ""
                            };
                            writeln!(
                                code,
                                "{:indent$}finally:\n{:indent$}    {statement}{error}",
                                "", ""
                            )
                            .unwrap()
                        }
                        Construct::With | Construct::Loop => {}
                    }
                }
                let literals: Vec<String> = seen
                    .iter()
                    .filter_map(|state| state.value)
                    .collect::<BTreeSet<u8>>()
                    .iter()
                    .map(|value| value.to_string())
                    .collect();
                let expected = if literals.is_empty() {
                    "None".to_owned()
                } else {
                    format!("Literal[{}] | None", literals.join(", "))
                };
                writeln!(
                    code,
                    "    except Exception:\n        assert_type(x, {expected}){}",
                    unset_error(&seen)
                )
                .unwrap();
            }
        }
    }
    TestEnv::one("cases", &code)
}

testcase!(
    test_writes_before_jumps,
    env_writes_before_jumps(),
    r#"
import cases
"#,
);

// In a loop, a handler sees a name that has no entry where its `try` statement starts as the value
// an earlier pass through the loop left, or unset. Where only an attribute read raises with the
// name unset, and a certain raise point sets it, the handler sees the earlier values without the
// unset.
testcase!(
    test_raise_point_in_loop_sees_carried_value,
    r#"
from typing import Literal, assert_type

class Holder:
    value: int
    def record(self, value: int) -> None: ...

def run() -> None: ...

def nested_loop(items: list[int], others: list[int]) -> None:
    for _ in items:
        try:
            for _ in others:
                state = 1
            state = 5
        except Exception:
            assert_type(state, Literal[1, 5])  # E: `state` may be uninitialized

def augmented(items: list[int], holder: Holder) -> None:
    for _ in items:
        try:
            holder.value += (state := 1)
            state = 5
        except Exception:
            assert_type(state, Literal[1, 5])

def attribute_read_first(items: list[int], holder: Holder) -> None:
    for _ in items:
        try:
            holder.record((state := 1))
        except Exception:
            assert_type(state, Literal[1, 21])
        state = 21
"#,
);

// Where the head phi of a name is one value, the flow after the loop and the raise points in it have
// that value: the one that the back edges carry of a name that the path entering the loop left
// unset, and the value entering the loop of a name that the loop does not write. So an empty
// container's first use, a stored condition and a `TypeVar` declared in the loop work after the
// loop and after a `try` statement around it.
testcase!(
    test_after_loop_value_of_name_unset_entering_loop,
    r#"
from typing import TypeVar, assert_type

def g() -> None: ...

def in_try_except(xs: list[int], y: int | str) -> None:
    try:
        for _ in xs:
            g()
            x = []
            ok = isinstance(y, int)
            S = TypeVar("S")
        x.append(1)  # E: `x` may be uninitialized
        assert_type(x, list[int])
        if ok:  # E: `ok` may be uninitialized
            assert_type(y, int)
        def id_fn(v: S) -> S:  # E: `S` may be uninitialized # E: `S` may be uninitialized
            return v
        assert_type(id_fn(1), int)
    except ValueError:
        pass

def in_try_finally(xs: list[int], y: int | str) -> None:
    try:
        for _ in xs:
            g()
            x = []
            ok = isinstance(y, int)
            S = TypeVar("S")
    finally:
        pass
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])
    if ok:  # E: `ok` may be uninitialized
        assert_type(y, int)
    def id_fn(v: S) -> S:  # E: `S` may be uninitialized # E: `S` may be uninitialized
        return v
    assert_type(id_fn(1), int)

def without_try(xs: list[int], y: int | str) -> None:
    for _ in xs:
        g()
        x = []
        ok = isinstance(y, int)
        S = TypeVar("S")
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])
    if ok:  # E: `ok` may be uninitialized
        assert_type(y, int)
    def id_fn(v: S) -> S:  # E: `S` may be uninitialized # E: `S` may be uninitialized
        return v
    assert_type(id_fn(1), int)

def read_in_loop(xs: list[int], c: bool) -> None:
    for _ in xs:
        if c:
            print(x)  # E: `x` may be uninitialized
        x = []
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])
def after_try_except(xs: list[int], y: int | str) -> None:
    try:
        for _ in xs:
            g()
            x = []
            ok = isinstance(y, int)
            S = TypeVar("S")
    except ValueError:
        pass
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])
    if ok:  # E: `ok` may be uninitialized
        assert_type(y, int)
    def id_fn(v: S) -> S:  # E: `S` may be uninitialized # E: `S` may be uninitialized
        return v
    assert_type(id_fn(1), int)

# A name that the loop only deletes stays unset after it.
def deleted_only_in_loop(c1: bool, c2: bool, xs: list[int]) -> None:
    if c1:
        x = 2
        return
    for _ in xs:
        if c2:
            # The deletion is what leaves the loop no value of `x` to carry; what it reports itself
            # depends on what a deletion knows about the loop's head, which this case does not check.
            del x  # pyrefly: ignore[unbound-name]
    print(x)  # E: `x` is uninitialized
"#,
);

// The head phis of a name in nested loops, whose `while` loops have `else` clauses and a `break`,
// can forward to each other; resolving them for the raise points ends where the chain comes back.
testcase!(
    test_head_phis_forwarding_to_each_other_resolve,
    r#"
from typing import Any

def f(y: Any, w1: Any, p: Any, q: Any, W: Any) -> None:
    try:
        for v in y:
            while w1:
                if y[(x := 19)].m((p if q else (x := 20))):
                    pass
                else:
                    if p:
                        break
            else:
                w2 = W(1)
                while w2:
                    pass
                else:
                    raise ValueError(p)
    except ValueError:
        pass
"#,
);

// The raise points in loops nested three deep inside a `try` statement hold the head phis of the
// loops around them, which resolve to the one value that the outer loop's back edges carry: after
// the statement, an empty container's first use, a stored condition and a `TypeVar` declared in the
// outer loop work through them.
testcase!(
    test_head_phis_of_three_nested_loops_resolve_for_raise_points,
    r#"
from typing import TypeVar, assert_type

def g() -> None: ...

def f(rows: list[list[int]], a: bool, b: bool, y: int | str) -> None:
    try:
        for row in rows:
            while a:
                g()
                while b:
                    g()
                    if row:
                        break
                    continue
                else:
                    g()
                    break
                break
            else:
                g()
            x = []
            ok = isinstance(y, int)
            T = TypeVar("T")
    except ValueError:
        pass
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])
    if ok:  # E: `ok` may be uninitialized
        assert_type(y, int)
    def ident(z: T) -> T:  # E: `T` may be uninitialized # E: `T` may be uninitialized
        return z
    assert_type(ident(1), int)
"#,
);

// A `return` that leaves a loop for the `finally` body of a `try` statement around it takes the one
// value that the loop's back edges carry of a name unset entering the loop.
testcase!(
    test_return_into_finally_sees_carried_value_of_name_unset_entering_loop,
    r#"
from typing import assert_type

def f(items: list[int], flag: bool) -> None:
    try:
        for _ in items:
            if flag:
                return
            x = []
    finally:
        x.append(1)  # E: `x` may be uninitialized
        assert_type(x, list[int])
"#,
);

// Only the paths that go back to a loop's head carry a value there, so a body that ends in a
// `break` or a `return` carries none, and a raise point or a `break` in the loop does not take the
// value of a name that only such a body binds.
testcase!(
    test_body_that_ends_dead_carries_no_value_to_loop_head,
    r#"
from typing import reveal_type

def boom() -> None: ...

def break_after_binding(items: list[int]) -> None:
    try:
        for _ in items:
            boom()
            x = 1
            break
        x = "outside"
    except ValueError:
        reveal_type(x)  # E: revealed type: Literal['outside', 1] # E: `x` is uninitialized

def returning_body(xs: list[int], flag: bool, flag2: bool) -> None:
    if flag2:
        x = 1
        return
    try:
        for _ in xs:
            boom()
            if flag:
                continue
            x = []
            return
    except ValueError:
        pass
    x.append(1)  # E: `x` is uninitialized # E: Object of class `int` has no attribute `append`
    reveal_type(x)  # E: revealed type: Literal[1] | list[Unknown]

def returning_body_with_break(xs: list[int], flag: bool, flag2: bool) -> None:
    for _ in xs:
        if flag2:
            break
        if flag:
            x = []
            continue
        x = "dead"
        return
    x.append(1)  # E: `x` may be uninitialized
    reveal_type(x)  # E: revealed type: list[int]

def break_before_dead_binding(xs: list[int]) -> None:
    for i in xs:
        break
        x = []  # E: This code is unreachable
    x.append(1)  # E: `x` is uninitialized
    reveal_type(x)  # E: revealed type: list[int]

def conditional_break_then_return(xs: list[int], c: bool) -> None:
    for i in xs:
        if c:
            break
        x = []
        return
    x.append(1)  # E: `x` is uninitialized
    reveal_type(x)  # E: revealed type: list[int]
"#,
);

// A loop leaves unset a name that it may set but whose back edges carry no value, such as one set
// only before a `break`, and reads it as unset from the scope the loop is in: here the loops of a
// nested function and of the module inside a `try` statement.
testcase!(
    test_loop_in_nested_scope_inside_try_reads_its_own_unset_local,
    r#"
def g() -> None: ...

def outer(items: list[int], c: bool) -> None:
    try:
        def inner() -> None:
            for _ in items:
                print(state)  # E: `state` may be uninitialized
                if c:
                    state = 1
                    break
        g()
    except ValueError:
        pass

def flag() -> bool: ...

try:
    for _ in [1, 2]:
        print(count)  # E: `count` may be uninitialized
        if flag():
            count = 1
            break
    g()
except ValueError:
    pass
"#,
);

// A loop carries the value of a name that a statement binds without an expression for it, as a
// `def`, a `class`, an `import` or a match capture does, as it carries one that an assignment
// binds: a raise point on a later pass sees the value that an earlier pass bound, not only the
// one entering the loop, even where nothing in the loop reads the name, and also where the name is
// bound in the loop before the raise point and again after it.
testcase!(
    test_raise_point_in_loop_sees_carried_value_of_name_bound_by_statement,
    r#"
from typing import reveal_type

def g() -> None: ...

def defined() -> None:
    h = None
    try:
        for _ in [1, 2]:
            g()
            def h() -> None: ...
    except ValueError:
        reveal_type(h)  # E: revealed type: (() -> None) | None

def class_defined() -> None:
    C = None
    try:
        for _ in [1, 2]:
            g()
            class C: ...
    except ValueError:
        reveal_type(C)  # E: revealed type: type[class_defined.C] | None

def imported() -> None:
    j = None
    try:
        for _ in [1, 2]:
            g()
            import json as j
    except ValueError:
        reveal_type(j)  # E: revealed type: Module[json] | None

def captured(value: str) -> None:
    m = 0
    try:
        for _ in [1, 2]:
            g()
            match value:
                case m:
                    pass
    except ValueError:
        reveal_type(m)  # E: revealed type: Literal[0] | str

def rebound_def(c: bool) -> None:
    try:
        for _ in [1, 2]:
            if c:
                def h() -> int: ...
            g()
            def h() -> str: ...
    except ValueError:
        reveal_type(h)  # E: revealed type: (() -> int) | (() -> str) # E: `h` may be uninitialized

def rebound_class(c: bool) -> None:
    try:
        for _ in [1, 2]:
            if c:
                class C:
                    x: int = 0
            g()
            class C:
                x: str = ""
    except ValueError:
        reveal_type(C.x)  # E: revealed type: int | str # E: `C` may be uninitialized

def rebound_capture(c: bool, v: int, w: str) -> None:
    try:
        for _ in [1, 2]:
            if c:
                match v:
                    case m:
                        pass
            g()
            match w:
                case m:
                    pass
    except ValueError:
        reveal_type(m)  # E: revealed type: int | str # E: `m` may be uninitialized
"#,
);

// In a loop, a `finally` body sees a name that has no entry where its statement starts as the
// value an earlier pass through the loop left, or unset.
testcase!(
    test_finally_in_loop_sees_carried_value,
    r#"
from typing import Literal, assert_type

def run() -> None: ...

def carried(items: list[int]) -> None:
    for _ in items:
        try:
            run()
            state = 2
        finally:
            assert_type(state, Literal[2, 7])  # E: `state` may be uninitialized
        state = 7
"#,
);

// A read of a builtin's name raises only where something deleted the name from `builtins`, so it
// is not a raise point, as a read of a bound global or local is not.
testcase!(
    test_builtin_read_does_not_raise,
    r#"
from typing import Literal, assert_type

def run() -> None: ...

G = ValueError

def builtin_read() -> None:
    try:
        x = 1
        print
        x = 2
        run()
    except Exception:
        assert_type(x, Literal[2])

def global_read() -> None:
    try:
        x = 1
        G
        x = 2
        run()
    except Exception:
        assert_type(x, Literal[2])

def local_read(y: int) -> None:
    try:
        x = 1
        y
        x = 2
        run()
    except Exception:
        assert_type(x, Literal[2])

def builtin_call() -> None:
    try:
        x = 1
        print("a")
        x = 2
        run()
    except Exception:
        assert_type(x, Literal[1, 2])

def builtin_read_again() -> None:
    print
    try:
        x = 1
        print
        x = 2
        run()
    except Exception:
        assert_type(x, Literal[2])
"#,
);

// A handler in a loop sees the value that the loop's back edges carry for a name that the path
// entering the loop left unset, whether no path set it or it was deleted. A deleted name keeps the
// type of its value before the deletion, and stays possibly unset where an attribute read raises
// on the first pass.
testcase!(
    test_raise_point_in_loop_sees_carried_value_of_name_unset_entering_loop,
    r#"
from typing import Literal, assert_type

class Holder:
    def record(self, value: int) -> None: ...

def set_before_loop_on_another_path(items: list[int], flag: bool, holder: Holder) -> None:
    match flag:
        case True:
            state = 1
        case _:
            for _ in items:
                try:
                    holder.record((state := 8))
                except Exception:
                    assert_type(state, Literal[8, 9])
                state = 9

def deleted_before_loop(items: list[int], holder: Holder) -> None:
    state = 0
    del state
    for _ in items:
        try:
            holder.record((state := 8))
        except Exception:
            assert_type(state, Literal[0, 8, 19])  # E: `state` may be uninitialized
        state = 19
"#,
);

// A class body's loop has, at its head, the value that the loop's back edges carry for a name that
// the path entering the loop left unset, as a function's loop does, so a raise point in the loop
// sees that value on the paths that have not set the name yet. The loops' tests cannot raise, so no
// raise point follows the last assignment. The functions at the end are controls.
testcase!(
    test_class_body_raise_point_in_loop_sees_carried_value,
    r#"
from typing import Literal, assert_type

def ready() -> int | None: ...
def run() -> None: ...

class FinallyAfterLoop:
    flag = ready()
    try:
        while flag is not None:
            run()
            x = 99
        x = 50
    finally:
        assert_type(x, Literal[50, 99])  # E: `x` may be uninitialized

class HandlerOfEndlessLoop:
    try:
        while True:
            run()
            x = 99
    except Exception:
        assert_type(x, Literal[99])  # E: `x` may be uninitialized

class NestedLoops:
    flag = ready()
    try:
        while flag is not None:
            while flag is not None:
                run()
                x = 1
            x = 2
    except Exception:
        assert_type(x, Literal[1, 2])  # E: `x` may be uninitialized

class TryInLoop:
    while True:
        try:
            run()
            x = 1
        except Exception:
            assert_type(x, Literal[2])  # E: `x` may be uninitialized
        x = 2

def in_function() -> None:
    class InFunction:
        try:
            while True:
                run()
                x = 99
        except Exception:
            assert_type(x, Literal[99])  # E: `x` may be uninitialized

def finally_after_loop(flag: int | None) -> None:
    try:
        while flag is not None:
            run()
            x = 99
        x = 50
    finally:
        assert_type(x, Literal[50, 99])  # E: `x` may be uninitialized

def handler_of_endless_loop() -> None:
    try:
        while True:
            run()
            x = 99
    except Exception:
        assert_type(x, Literal[99])  # E: `x` may be uninitialized

def nested_loops(flag: int | None) -> None:
    try:
        while flag is not None:
            while flag is not None:
                run()
                x = 1
            x = 2
    except Exception:
        assert_type(x, Literal[1, 2])  # E: `x` may be uninitialized
"#,
);

// A declaration such as `state: int` annotates a name without binding it, so a name that only
// declarations have given an entry is unset at an assumed raise point only because nothing has
// bound it yet, as a name with no entry is. A `del`, a partial binding or an `except ... as`
// clause leaves the name unset, so an assumed raise point keeps that unset.
testcase!(
    test_assumed_raise_point_with_declared_name,
    r#"
from typing import assert_type

class Holder:
    value: int

def risky() -> None: ...

def declared(holder: Holder) -> None:
    state: int
    try:
        state = holder.value
    finally:
        assert_type(state, int)

def declared_before_loop(holder: Holder, items: list[int]) -> None:
    state: int
    for _ in items:
        try:
            state = holder.value
        finally:
            assert_type(state, int)

def declared_before_while(holder: Holder, n: int) -> None:
    state: int
    while n:
        n -= 1
        try:
            state = holder.value
        finally:
            assert_type(state, int)

def declared_in_loop(holder: Holder, items: list[int]) -> None:
    for _ in items:
        state: int
        try:
            state = holder.value
        finally:
            assert_type(state, int)

def deleted(holder: Holder) -> None:
    state: int
    state = 0
    del state
    try:
        state = holder.value
    finally:
        print(state)  # E: `state` may be uninitialized

def partially_bound_then_declared(holder: Holder, c: bool) -> None:
    if c:
        state = 0
    state: int
    try:
        state = holder.value
    finally:
        print(state)  # E: `state` may be uninitialized

def handler_name(holder: Holder) -> None:
    try:
        risky()
    except Exception as state:
        pass
    try:
        state = holder.value
    finally:
        print(state)  # E: `state` may be uninitialized

def declared_read_in_loop(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` may be uninitialized
        state = 1

# Deliberately optimistic (see `RaiseValues::into_paths`): on a later pass, the name is unset
# because of the `del`, but the head's entry counts as not bound yet, with or without the
# declaration.
def declared_deleted_in_loop(holder: Holder, items: list[int]) -> None:
    state: int
    for _ in items:
        try:
            state = holder.value
        finally:
            assert_type(state, int)
        del state

def deleted_in_loop(holder: Holder, items: list[int]) -> None:
    for _ in items:
        try:
            state = holder.value
        finally:
            assert_type(state, int)
        del state
"#,
);

// A `nonlocal` capture of a local that has no value, and a `global` declaration of a name that
// only this body binds, declare a name that nothing has bound yet, as `state: int` does.
testcase!(
    test_assumed_raise_point_with_captured_unbound_name,
    r#"
import sys
from typing import assert_type

class Holder:
    value: int

def outer(holder: Holder) -> None:
    if sys.version_info < (3, 0):
        state = 0
    def inner() -> None:
        nonlocal state
        try:
            state = holder.value
        finally:
            print(state)
    inner()

def setup(holder: Holder) -> None:
    global cache
    try:
        cache = holder.value
    finally:
        assert_type(cache, int)

def setup_in_loop(holder: Holder, items: list[int]) -> None:
    global cache_in_loop
    for _ in items:
        try:
            cache_in_loop = holder.value
        finally:
            assert_type(cache_in_loop, int)

def setup_in_while(holder: Holder, n: int) -> None:
    global cache_in_while
    while n:
        try:
            cache_in_while = holder.value
        finally:
            assert_type(cache_in_while, int)
        n -= 1

def outer_with_loop(holder: Holder, items: list[int]) -> None:
    if sys.version_info < (3, 0):
        state = 0
    def inner() -> None:
        nonlocal state
        for _ in items:
            try:
                state = holder.value
            finally:
                print(state)
    inner()
"#,
);

// A call in an `except` clause that cannot run, because nothing in its `try` body may raise,
// raises nothing that the `finally` body sees.
testcase!(
    test_call_in_dead_handler_does_not_reach_finally,
    r#"
from typing import Literal, assert_type

def run() -> None: ...

def f() -> None:
    state = 0
    try:
        state = 1
    except Exception:
        state = 2
        run()
    finally:
        assert_type(state, Literal[1])
"#,
);

// A name that a `finally` body deletes is unset after the statement, on every path that reaches
// its end.
testcase!(
    test_name_deleted_in_finally_is_unset_after_statement,
    r#"
def run() -> None: ...

def f() -> None:
    state = 1
    try:
        run()
    except ValueError:
        pass
    finally:
        del state
    print(state)  # E: `state` is uninitialized
"#,
);

// Raising an attribute's value reads the attribute and then raises, in the same state, so the
// point raises for certain for the `except` clauses, which see a name that the `try` body has not
// bound yet as unset there.
testcase!(
    test_raise_of_attribute_raises_for_certain,
    r#"
class Failing:
    error: Exception

def run() -> None: ...

def f(failing: Failing, value: int | None) -> None:
    try:
        if value is None:
            raise failing.error
        state = 1
        run()
    except Exception:
        print(state)  # E: `state` may be uninitialized
"#,
);

// The same holds for a declaration at module level and in a class body.
testcase!(
    test_assumed_raise_point_with_declared_name_outside_function,
    r#"
from typing import assert_type

class Holder:
    value: int

holder = Holder()

state: int
try:
    state = holder.value
finally:
    assert_type(state, int)

class Fields:
    field: int
    try:
        field = holder.value
    finally:
        assert_type(field, int)
"#,
);

// An `except` clause starts from the states where the body may raise, so a narrow that a guard
// implies for the value assigned under it later in the body does not reach the clause: here the
// body may raise before and after it assigns `x` under `a`, so where `a` holds the clause sees both
// that value and the one from before the statement.
testcase!(
    test_guarded_narrow_does_not_reach_handler_from_later_state,
    r#"
from typing import Literal, assert_type

def g() -> None: ...

def f(a: bool) -> None:
    x: int | None = None
    if a:
        x = 6
    if not a:
        x = 29
    try:
        g()
        if a:
            x = 5
        g()
    except ValueError:
        if a:
            assert_type(x, Literal[5, 6, 29])
"#,
);

// A bare `except` clause handles every exception that its `try` statement's body raises, so the
// handlers of an enclosing `try` statement do not see the states there.
testcase!(
    test_bare_except_hides_body_raises_from_enclosing_handlers,
    r#"
from typing import Literal, assert_type

def g() -> None: ...

def f() -> None:
    x = 0
    try:
        try:
            g()
        except:
            pass
        x = 1
        g()
    except ValueError:
        assert_type(x, Literal[1])
"#,
);

// So does an `except` clause for the builtin `BaseException`, while one for `Exception` does not,
// since `SystemExit` and `KeyboardInterrupt` are not `Exception`s, and neither does a tuple, whose
// matching raises `TypeError` when one of its entries is not an exception class.
testcase!(
    test_base_exception_hides_body_raises_from_enclosing_handlers,
    r#"
from typing import Literal, assert_type

def g() -> None: ...

def base_exception() -> None:
    x = 0
    try:
        try:
            g()
        except BaseException:
            pass
        x = 1
        g()
    except ValueError:
        assert_type(x, Literal[1])

def base_exception_as_name() -> None:
    x = 0
    try:
        try:
            g()
        except BaseException as e:
            pass
        x = 1
        g()
    except ValueError:
        assert_type(x, Literal[1])

def base_exception_in_tuple() -> None:
    x = 0
    try:
        try:
            g()
        except (ValueError, BaseException):
            pass
        x = 1
        g()
    except ValueError:
        assert_type(x, Literal[0, 1])

def exception() -> None:
    x = 0
    try:
        try:
            g()
        except Exception:
            pass
        x = 1
        g()
    except ValueError:
        assert_type(x, Literal[0, 1])
"#,
);

// Trying an `except` clause raises where evaluating its expression raises or gives something other
// than exception classes, and that exception leaves the statement before the later clauses are
// tried. So a later clause that handles every exception does not handle what the body raises,
// unless the clauses before it name builtin exception classes. Where evaluating the expression
// raises, as for an unset name or an attribute, that is a raise point with the body's states.
testcase!(
    test_catch_all_after_clause_that_may_raise_does_not_hide_body_raises,
    r#"
from typing import Literal, assert_type

def g() -> None: ...

class Errors:
    custom: type[Exception]

not_a_class = 1

def tuple_with_non_class() -> None:
    x = 0
    try:
        try:
            g()
        except (ValueError, 1):  # E: Expected a type form, got instance of `Literal[1]`
            pass
        except:
            pass
        x = 1
        g()
    except TypeError:
        assert_type(x, Literal[0, 1])

def unset_name() -> None:
    x = 0
    try:
        try:
            g()
        except Missing:  # E: Could not find name `Missing`
            pass
        except:
            pass
        x = 1
        g()
    except NameError:
        assert_type(x, Literal[0, 1])

def attribute(errors: Errors) -> None:
    x = 0
    try:
        try:
            g()
        except errors.custom:
            pass
        except:
            pass
        x = 1
        g()
    except AttributeError:
        assert_type(x, Literal[0, 1])

def class_parameter(kind: type[Exception]) -> None:
    x = 0
    try:
        try:
            g()
        except kind:
            pass
        except:
            pass
        x = 1
        g()
    except TypeError:
        assert_type(x, Literal[0, 1])

def name_of_non_class() -> None:
    x = 0
    try:
        try:
            g()
        except not_a_class:  # E: Expected a type form, got instance of `int`
            pass
        except BaseException:
            pass
        x = 1
        g()
    except TypeError:
        assert_type(x, Literal[0, 1])

def builtin_classes_first() -> None:
    x = 0
    try:
        try:
            g()
        except ValueError:
            pass
        except (KeyError, TypeError):
            pass
        except:
            pass
        x = 1
        g()
    except ValueError:
        assert_type(x, Literal[1])
"#,
);

// A name `BaseException` that the module binds is not the builtin, so its clause is an ordinary
// handler.
testcase!(
    test_shadowed_base_exception_does_not_hide_body_raises,
    r#"
from typing import Literal, assert_type

class BaseException(Exception): ...

def g() -> None: ...

def f() -> None:
    x = 0
    try:
        try:
            g()
        except BaseException:
            pass
        x = 1
        g()
    except ValueError:
        assert_type(x, Literal[0, 1])
"#,
);

// A function that declares `BaseException` `global` may bind it in the module, so the name is not
// known to be the builtin, and its clause is an ordinary handler.
testcase!(
    test_base_exception_that_a_function_rebinds_does_not_hide_body_raises,
    r#"
from typing import Literal, assert_type

def g() -> None: ...

def install() -> None:
    global BaseException
    BaseException = RuntimeError

def f() -> None:
    x = 0
    try:
        try:
            g()
        except BaseException:
            pass
        x = 1
        g()
    except ValueError:
        assert_type(x, Literal[0, 1])
"#,
);

// A raise point after a body whose raise points a bare `except` clause hides has the names that
// the body wrote before them, which no point that the enclosing handlers see records otherwise.
testcase!(
    test_raise_point_after_hidden_raise_points_has_their_writes,
    r#"
from typing import Literal, assert_type

def g() -> None: ...

def in_else() -> None:
    x = 0
    try:
        try:
            x = 1
            g()
        except:
            pass
        else:
            g()
    except ValueError:
        assert_type(x, Literal[1])

def after_try() -> None:
    x = 0
    try:
        x = 1
        try:
            g()
        except:
            pass
        g()
    except ValueError:
        assert_type(x, Literal[1])
"#,
);

// The test of a loop whose body always ends in `break` reads a name that only the body binds, so
// no back edge reaches the loop's head and its phi is one value. The read reports the name and
// counts it as set from then on, but its raise point still holds the name unset, so the handler and
// the `finally` body that it reaches find the name possibly unset.
testcase!(
    test_raise_point_of_loop_test_read_whose_body_always_breaks,
    r#"
def get() -> int: ...

def in_handler() -> None:
    try:
        while g:  # E: `g` may be uninitialized
            g = get()
            break
        else:
            print(1)
    except NameError:
        print(g)  # E: `g` may be uninitialized

def in_finally() -> None:
    try:
        while h:  # E: `h` may be uninitialized
            break
            h = get()  # E: This code is unreachable
    except NameError:
        pass
    finally:
        print(h)  # E: `h` may be uninitialized
    print(h)  # E: `h` may be uninitialized
"#,
);
