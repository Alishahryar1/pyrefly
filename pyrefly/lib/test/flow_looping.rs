/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use ruff_text_size::TextSize;

use crate::binding::binding::Binding;
use crate::binding::binding::Key;
use crate::state::require::Require;
use crate::test::util::TestEnv;
use crate::test::util::mk_multi_file_state;
use crate::testcase;

testcase!(
    test_for_trailing_expression_does_not_initialize_local,
    r#"
import time

def f(xs: list[int]) -> int:
    for x in xs:
        y = x
        time.sleep(1)
    return y  # E: `y` may be uninitialized
"#,
);

// A path through a loop's body that deletes a name and goes on to the next iteration leaves the name
// unset at the loop's head, whether `del` deletes it or an `except` clause that binds it ends, and so
// after a loop that may stop there. A path that binds the name again, leaves the loop, or ends in a
// call that never returns does not.
testcase!(
    test_name_deleted_in_loop_may_be_unset_at_head,
    r#"
from typing import NoReturn

def check() -> bool: ...
def stop() -> NoReturn: ...

def deleted_at_end() -> None:
    x = 1
    for _ in range(2):
        print(x)  # E: `x` may be uninitialized
        del x

def deleted_then_raise() -> None:
    x = 1
    while check():
        print(x)  # E: `x` may be uninitialized
        del x
        if check():
            raise ValueError

def handler_name() -> None:
    e: Exception | int = 1
    for _ in range(2):
        print(e)  # E: `e` may be uninitialized
        try:
            check()
        except Exception as e:
            pass

def partially_deleted() -> None:
    x = 2
    while check():
        if check():
            del x  # E: `x` may be uninitialized
    print(x)  # E: `x` may be uninitialized

def partially_deleted_in_for(xs: list[int]) -> None:
    x = 2
    for _ in xs:
        if check():
            del x  # E: `x` may be uninitialized
    print(x)  # E: `x` may be uninitialized

def deleted_in_match(y: int) -> None:
    x = 1
    for _ in range(2):
        print(x)  # E: `x` may be uninitialized
        match y:
            case 0:
                del x
            case _:
                pass

def rebound() -> None:
    x = 1
    for _ in range(2):
        print(x)
        del x
        x = 2

def deleted_then_break() -> None:
    x = 1
    for _ in range(2):
        print(x)
        if check():
            del x
            break

def deleted_then_stop() -> None:
    x = 1
    while check():
        print(x)
        del x
        stop()

def other_name_deleted() -> None:
    x = 1
    for _ in range(2):
        print(x)
        try:
            check()
        except Exception as e:
            pass

def deleted_in_nested_function() -> None:
    x = 1
    for _ in range(2):
        print(x)
        def inner() -> None:
            x = 2
            del x

def header_target() -> None:
    for x in range(2):
        print(x)
        del x
"#,
);

// Each loop has its own deletions, in whatever scope it is: a loop in a function or a class body
// nested in another loop, and a loop around one that deletes the name. A deletion in a nested
// function or class body unbinds that body's name. When back edges delete the name on paths that
// end in calls that may never return, the name is unset at the head only if one of them returns.
testcase!(
    test_name_deleted_in_nested_loop_or_scope,
    r#"
from typing import NoReturn

def check() -> bool: ...
def stop() -> NoReturn: ...
def log() -> None: ...

def loop_in_nested_function() -> None:
    for _ in range(2):
        def f() -> None:
            x = 1
            while check():
                print(x)  # E: `x` may be uninitialized
                del x

def loop_in_nested_class() -> None:
    for _ in range(2):
        class C:
            x = 1
            while check():
                print(x)  # E: `x` may be uninitialized
                del x

def deleted_in_inner_loop() -> None:
    x = 1
    while check():
        print(x)  # E: `x` may be uninitialized
        for _ in range(2):
            del x  # E: `x` may be uninitialized

def deleted_in_nested_class() -> None:
    x = 1
    for _ in range(2):
        print(x)
        class C:
            x = 2
            del x

def deleted_on_paths_that_stop() -> None:
    x = 1
    while check():
        print(x)
        if check():
            del x
            stop()
        elif check():
            del x
            stop()

def deleted_on_paths_one_of_which_returns() -> None:
    x = 1
    while check():
        print(x)  # E: `x` may be uninitialized
        if check():
            del x
            stop()
        elif check():
            del x
            log()

def set_unless_stopped_before_the_loop() -> None:
    if check():
        x = 1
    else:
        stop()
    for _ in range(2):
        print(x)  # E: `x` may be uninitialized
        del x
"#,
);

testcase!(
    test_loop_body_ending_in_never_keeps_local_initialized,
    r#"
from typing import Never

def stop() -> Never: ...
def log() -> None: ...
def c() -> bool: ...

def for_never(xs: list[int]) -> int:
    y = 0
    for x in xs:
        del y
        stop()
    return y

def while_never() -> int:
    y = 0
    while c():
        del y
        stop()
    return y

def for_else_never(xs: list[int]) -> int:
    y = 0
    for x in xs:
        del y
        stop()
    else:
        pass
    return y

def for_returns(xs: list[int]) -> int:
    y = 0
    for x in xs:
        del y  # E: `y` may be uninitialized
        log()
    return y  # E: `y` may be uninitialized

def continue_path(xs: list[int]) -> int:
    y = 0
    for x in xs:
        del y  # E: `y` may be uninitialized
        if c():
            continue
        stop()
    return y  # E: `y` may be uninitialized

def break_path(xs: list[int]) -> int:
    y = 0
    for x in xs:
        del y
        if c():
            break
        stop()
    return y  # E: `y` may be uninitialized
"#,
);

testcase!(
    test_loop_with_generic_pin,
    r#"
from typing import assert_type, Sequence

def condition() -> bool: ...

def f[T](x: T, y: list[T]) -> T: ...
x = 5
y: list[str] = []
while condition():
    x = f(x, y)  # E: Argument `list[str]` is not assignable to parameter `y` with type `list[int | str]` in function `f`
assert_type(x, int | str)

def g[T](x: T, y: Sequence[T]) -> T: ...
z = 5
w: list[str] = []
while condition():
    z = g(z, w)
assert_type(z, int | str)
"#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/683
testcase!(
    test_loop_with_sized_in_inner_iteration,
    r#"
def f(xs: list[list]):
    for x in xs:
        for i in range(len(x)):
            x[i] = 1
"#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/812
testcase!(
    test_loop_with_set_and_len,
    r#"
def f(my_set: set[int]):
    while True:
        start_size = len(my_set)
        my_set.update([])
        if len(my_set) == start_size:
            return
"#,
);

// Regression test: at one point, excessive loop recursion caused the reveal type to be `Unknown`
testcase!(
    test_loop_with_dict_get,
    r#"
from typing import assert_type
def f(keys: list[str]):
    counters: dict[str, int] = {}
    for k in keys:
        counters[k] = assert_type(counters.get(k, 0), int)
"#,
);

testcase!(
    test_while_simple,
    r#"
from typing import assert_type, Literal
def f(condition) -> None:
    x = None
    while condition():
        assert_type(x, Literal["hello world"] | None)
        x = "hello world"
        assert_type(x, Literal["hello world"])
    assert_type(x, Literal["hello world"] | None)
    "#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/1701
testcase!(
    test_while_condition_is_in_loop,
    r#"
def main():
    q = 1
    while q:
        q -= 1
    "#,
);

testcase!(
    test_while_creates_recursive_type,
    r#"
from typing import assert_type, Any, Literal
def f(condition) -> None:
    x = 1
    while condition():  # E: Fixpoint iteration did not converge. Inferred type `Literal[1] | list[int | list[int | list[int | list[int]]]]`. Adding annotations may help
        x = [x]
    "#,
);

testcase!(
    test_while_noop,
    r#"
from typing import assert_type, Literal
def f(condition) -> None:
    x = 1
    while condition():
        pass
    assert_type(x, Literal[1])
    "#,
);

testcase!(
    test_while_fancy_noop,
    r#"
from typing import assert_type, Any, Literal
def f(condition) -> None:
    x = 1
    while condition():
        x = x
    assert_type(x, Literal[1])
    "#,
);

testcase!(
    test_while_if,
    r#"
from typing import assert_type, Any, Literal
def f(condition1, condition2) -> None:
    x = None
    while condition1():
        if condition2():
            x = "hello"
    assert_type(x, Literal['hello'] | None)
    "#,
);

testcase!(
    test_while_two_vars,
    r#"
from typing import assert_type, Any, Literal
def f(cond1, cond2, cond3) -> None:
    x = 1
    y = ""
    while cond1():
        if cond2():
            x = y
        if cond3():
            y = x
    assert_type(x, Literal["", 1])
    assert_type(y, Literal["", 1])
    "#,
);

testcase!(
    test_while_else,
    r#"
from typing import assert_type, Literal
def f(condition) -> None:
    x = None
    while condition():
        x = 1
    else:
        x = ""
    assert_type(x, Literal[""])
    "#,
);

testcase!(
    test_while_break_else,
    r#"
from typing import assert_type, Any, Literal
def f(cond1, cond2) -> None:
    x = None
    while cond1():
        if cond2():
            x = "value"
            break
        else:
            x = "overwritten"
    else:
        assert_type(x, Literal["overwritten"] | None)
        x = "default"
    assert_type(x, Literal["default", "value"])
    "#,
);

testcase!(
    test_while_else_while,
    r#"
while False:
    x = 0  # E: This code is unreachable
else:
    while False:
        x = 1  # E: This code is unreachable
    "#,
);

testcase!(
    test_while_infinite_implicit_return,
    r#"
def f1(b) -> int:
    while True:
        if b():
            return 1

def f2(b) -> int:  # E: Function declared to return `int` but is missing an explicit `return`
    while True:
        if b():
            break
    "#,
);

testcase!(
    test_while_reassignment_with_annotation,
    r#"
from typing import assert_type, Literal
def f(cond):
    x: int = 0
    while cond():
        x: int = 1
    assert_type(x, int)
    "#,
);

testcase!(
    test_for_simple,
    r#"
from typing import assert_type
def f(x: list[int]) -> None:
    for i in x:
        assert_type(i, int)
    assert_type(i, int)
    "#,
);

testcase!(
    test_for_tuple,
    r#"
from typing import assert_type
def f(x: tuple[int, str]) -> None:
    for i in x:
        assert_type(i, int | str)
    "#,
);

testcase!(
    test_for_literal_string,
    r#"
from typing import assert_type, LiteralString
for i in "abcd":
    assert_type(i, LiteralString)
    "#,
);

testcase!(
    test_for_any,
    r#"
from typing import Any, assert_type
def f(x: Any):
    for i in x:
        assert_type(i, Any)
    "#,
);

testcase!(
    test_for_reassign,
    r#"
from typing import assert_type
def f(x: list[int]):
    y = None
    for i in x:
        y = i
    assert_type(y, int | None)
    "#,
);

testcase!(
    test_for_else_reassign,
    r#"
from typing import assert_type, Literal
def f(x: list[int]):
    y = None
    for i in x:
        y = i
    else:
        y = 'done'
    assert_type(y, Literal['done'])
    "#,
);

testcase!(
    test_for_multiple_targets,
    r#"
from typing import assert_type
def f(x: list[tuple[int, str]]) -> None:
    for (i, j) in x:
        assert_type(i, int)
        assert_type(j, str)
    "#,
);

testcase!(
    test_for_scope,
    r#"
from typing import assert_type
def f(x: list[int]) -> None:
    for i in x:
        pass
    assert_type(i, int)
    "#,
);

testcase!(
    test_for_target_annot_compatible,
    r#"
def f(x: list[int]) -> None:
    i: int = 0
    for i in x:
        pass
    "#,
);

testcase!(
    test_for_target_annot_incompatible,
    r#"
def f(x: list[int]) -> None:
    i: str = ""
    for i in x: # E: Cannot use variable `i` with type `str` to iterate over elements of type `int`
        pass
    "#,
);

testcase!(
    test_for_implicit_return,
    r#"
def test1(match: float) -> float:
    for i in range(10):
        if i == match:
            return 3.14
    else:
        msg = "No value found"
        raise ValueError(msg)

def test2(match: float) -> float:  # E: Function declared to return `float` but is missing an explicit `return`
    for i in range(10):
        if i == match:
            break
    else:
        msg = "No value found"
        raise ValueError(msg)
    "#,
);

testcase!(
    test_for_else_return_in_body_else_reachable,
    r#"
def foo(x: list[int]) -> int:
    for _ in x:
        return 1
    else:
        return 2  # No error - reachable when x is empty
"#,
);

testcase!(
    test_for_definitely_runs_return_else_unreachable,
    r#"
def foo() -> int:
    for _ in range(3):
        return 1
    else:
        return 2  # E: This code is unreachable
"#,
);

// Only the first of these provably iterates. `range` is a parameter in the second, and
// `[*xs]` unpacks to nothing when `xs` is empty, so neither may be called dead.
testcase!(
    test_for_definitely_runs_only_when_provably_nonempty,
    r#"
from collections.abc import Callable

def literal_range() -> None:
    for _ in range(3):
        raise RuntimeError
    print("after literal range")  # E: This code is unreachable

def shadowed_range(range: Callable[[int], list[int]]) -> None:
    for _ in range(3):
        raise RuntimeError
    print("after shadowed range")

def starred_iterable(xs: list[int]) -> None:
    for _ in [*xs]:
        raise RuntimeError
    print("after starred iterable")
"#,
);

// A function or a lambda runs when it is called, by which time the module may have rebound a
// builtin's name, so a read of the name there is not the builtin even where the flow at the
// definition says so, and neither is the function's own alias of the name. It is when the function
// binds the name itself, and through an alias that the module binds once, to the builtin, even by
// way of the function's own alias of that alias. A read at the module's top level is, before the
// rebinding.
testcase!(
    test_builtin_name_rebound_later_in_enclosing_scope,
    r#"
from typing import assert_type

alias = range
rebound_alias = range

def counted() -> None:
    for _ in range(1):
        x = 1
    print(x)  # E: `x` may be uninitialized

def local_import() -> None:
    from builtins import range
    for _ in range(1):
        x = 1
    print(x)

def by_alias() -> None:
    for _ in alias(1):
        x = 1
    print(x)

def by_rebound_alias() -> None:
    for _ in rebound_alias(1):
        x = 1
    print(x)  # E: `x` may be uninitialized

def by_local_alias() -> None:
    local = range
    for _ in local(1):
        x = 1
    print(x)  # E: `x` may be uninitialized

def by_local_alias_of_alias() -> None:
    local = alias
    for _ in local(1):
        x = 1
    print(x)

values: tuple[int, ...] = (1,)
check = lambda: assert_type(values, tuple[int, ...]) if len(values) == 1 else None

for _ in range(1):
    y = 1
print(y)
if len(values) == 1:
    assert_type(values, tuple[int])

def other_range(n: int) -> list[int]:
    return []

def other_len(x: object) -> int:
    return 0

range = other_range
len = other_len
rebound_alias = other_range
"#,
);

// A `global` declaration sends a read to the module's bindings of the name, and a `nonlocal` one to
// those of the nearest enclosing function that binds it. The read is the builtin only if that scope
// binds the name to it once, before the definition.
testcase!(
    test_builtin_name_declared_global_or_nonlocal,
    r#"
from builtins import range

def other_range(n: int) -> list[int]:
    return []

def declared_global() -> None:
    global range
    for _ in range(1):
        x = 1
    print(x)  # E: `x` may be uninitialized

def declared_nonlocal_rebound() -> None:
    from builtins import range
    def inner() -> None:
        nonlocal range
        for _ in range(1):
            x = 1
        print(x)  # E: `x` may be uninitialized
    range = other_range

def declared_nonlocal_imported() -> None:
    from builtins import range
    def inner() -> None:
        nonlocal range
        for _ in range(1):
            x = 1
        print(x)

range = other_range
"#,
);

// No scope nested in a class body sees its bindings: a nested class's body reads the builtin, and so
// does a comprehension's element, while the comprehension's first iterable, which the class body
// evaluates, reads the class attribute.
testcase!(
    test_builtin_name_bound_in_class_body_seen_from_nested_scopes,
    r#"
from typing import assert_type, reveal_type

values: tuple[int, ...] = (1,)

class Outer:
    range = 0
    class Inner:
        for _ in range(1):
            z = 1
        print(z)

class Holder:
    len = 0
    narrowed = [assert_type(values, tuple[int]) for _ in [0] if len(values) == 1]
    first = [item for item in [len]]
    assert_type(first, list[int])
    reveal_type = 0
    shown = [reveal_type(item) for item in [1]]  # E: revealed type: int
"#,
);

// The functions in a class body do not see its bindings, so a class attribute named like a builtin
// leaves the builtin alone.
testcase!(
    test_builtin_name_bound_in_class_body,
    r#"
class Holder:
    range = 0
    def run(self) -> None:
        for _ in range(1):
            z = 1
        print(z)
"#,
);

// The same guess drives definite assignment, so over-trusting it also lets an unbound name
// through.
testcase!(
    test_possibly_unbound_after_loop_over_starred_iterable,
    r#"
def starred(xs: list[int]) -> int:
    for _ in [*xs]:
        y = 1
    return y  # E: `y` may be uninitialized

def literal() -> int:
    for _ in [1, 2, 3]:
        z = 1
    return z
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/5566
testcase!(
    test_possibly_unbound_after_loop_with_conditional_break,
    r#"
def f(xs: list[int]) -> int:
    for x in xs:
        y = x
        if y == 0:
            break
    return y  # E: `y` may be uninitialized

def g(xs: list[int]) -> int:
    for x in [1, 2, 3]:
        y = x
        if y == 0:
            break
    return y
"#,
);

testcase!(
    test_for_with_reassign,
    r#"
from typing import assert_type, Literal
for i in range((y := 10)):
    assert_type(i, int)
    assert_type(y, Literal[10] | str)
    i = str()  # This doesn't actually flow back into the next iteration
    y = str()  # But this does
"#,
);

fn loop_export_env() -> TestEnv {
    TestEnv::one(
        "imported",
        r#"
exported = None

for _ in []:
    ignored = 1
"#,
    )
}

testcase!(
    test_loop_export,
    loop_export_env(),
    r#"
import imported
from typing import assert_type

assert_type(imported.exported, None)
"#,
);

testcase!(
    test_loop_increment,
    r#"
from typing import assert_type, Literal

def f(cond: bool):
    n = 1
    while cond:
        n += 1
    assert_type(n, int)
"#,
);

testcase!(
    test_loop_test_and_increment,
    r#"
from typing import assert_type, Literal

def f(cond: bool):
    n = 1
    while n < 10:
        n += 1
    assert_type(n, int)
"#,
);

testcase!(
    test_nested_loop_increment,
    r#"
from typing import assert_type, Literal
def f_toplevel(cond: bool):
    n = "n"
    if cond:
        n = 1
    else:
        n = 1.5
    while cond:
        n += 1
    assert_type(n, float | int)
while True:
    # Make sure we treat a function nested in a loop the same
    # way (i.e. that the loop in a parent scope doesn't affect
    # flow merging in function scope).
    def f_in_loop(cond: bool):
        n = "n"
        if cond:
            n = 1
        else:
            n = 1.5
        while cond:
            n += 1
        assert_type(n, float | int)
"#,
);

testcase!(
    test_loop_test_and_increment_return,
    r#"
from typing import assert_type, Literal

def f(cond: bool):
    n = 1
    while cond:
        n += 1
    return n

assert_type(f(True), int)
"#,
);

testcase!(
    test_nested_loops_simple,
    r#"
def f(cond1: bool, cond2: bool):
    n = 0
    while cond1:
        while cond2:
            n += 1
"#,
);

testcase!(
    test_nested_loops_return,
    r#"
from typing import assert_type, Literal

def f(cond1: bool, cond2: bool):
    n = 0
    while cond1:
        while cond2:
            n += 1
    return n

assert_type(f(True, True), int)
"#,
);

// The phi of an inner loop starts from the value entering that loop, not from the name's value
// above the outer loop, which the outer loop's body overwrites.
testcase!(
    test_inner_loop_starts_from_value_entering_it,
    r#"
from typing import assert_type

def f(xs: list[int], ys: list[str]) -> None:
    n = 0
    for x in xs:
        n = "a"
        for y in ys:
            n = n + y
        assert_type(n, str)
"#,
);

// The value entering the outermost of several nested loops reaches the innermost one in the
// solver's first iteration, so the depth of the nesting does not cost iterations.
testcase!(
    test_deeply_nested_loops_converge,
    r#"
from typing import Callable, assert_type

def f(grid: list[list[list[list[int]]]], step: Callable[[int], bool]) -> None:
    changed = True
    while changed:
        changed = False
        for cube in grid:
            for plane in cube:
                for row in plane:
                    for cell in row:
                        changed = step(cell) or changed
        assert_type(changed, bool)
"#,
);

testcase!(
    test_augassign_in_loop_simple,
    r#"
def f(args, cond):
    n = 0
    for arg in args:
        if cond:
            n += 1
"#,
);

testcase!(
    test_augassign_in_loop_return,
    r#"
from typing import assert_type, Literal

def f(args, cond):
    n = 0
    for arg in args:
        if cond:
            n += 1
    return n

assert_type(f([1, 2, 3], True), int)
"#,
);

testcase!(
    test_loops_and_ifs_galore,
    r#"
from typing import assert_type, Literal

def f(cond1: bool, cond2: bool, cond3: bool, cond4: bool):
    i = 0
    while cond1:
        if cond2:
            if cond3:
                pass
            if cond4:
                i += 1
    return i

assert_type(f(True, True, True, True), int)
"#,
);

testcase!(
    test_loop_defaulting,
    r#"
# From https://github.com/pyrefly-org/pyrefly/issues/104
from typing import assert_type
class Foo:
    pass

def rebase(parent: Foo | int) -> Foo: ...

def test(b: bool, x: Foo) -> None:
    while b:
        x = rebase(x)
    assert_type(x, Foo)
"#,
);

testcase!(
    test_loop_enumerate,
    r#"
# From https://github.com/pyrefly-org/pyrefly/issues/267
def foo() -> list[int]:
    results: list[int] = [1, 2, 3]
    for i, x in enumerate(results):
        results[i] = x * 10
    return results
"#,
);

testcase!(
    test_loop_nested_binding,
    r#"
# This used to fail, thinking the type was Never
def f():
    class X:
        pass

    while True:
        z = "" if True else ""
        break
    else:
        exit(1)  # E: This code is unreachable

    x: X
"#,
);

testcase!(
    test_assign_result_of_call_back_to_argument,
    r#"
class Cursor:
    def finished(self) -> bool:
        ...

class Query:
    def send(self, cursor: Cursor | None) -> Cursor:
        ...

def test(q: Query) -> None:
    cursor = None
    while not cursor or not cursor.finished():
        cursor = q.send(cursor)
"#,
);

testcase!(
    test_reveal_type_in_loop,
    r#"
# This used to get confused by what reveal_type is
from typing import *
x = 1
while True:
    reveal_type(x) # E: revealed type: Literal[1]
    break
else:
    exit(1)  # E: This code is unreachable
"#,
);

// Test for https://github.com/pyrefly-org/pyrefly/issues/726
testcase!(
    test_reassign_literal_str_to_str_in_loop,
    r#"
import os

path = '/'
for x in ['home', 'other']:
    path = os.path.join(path, x)
    "#,
);

// Test for https://github.com/pyrefly-org/pyrefly/issues/747
testcase!(
    test_benign_reassign_and_narrow_in_loop,
    r#"
from typing import assert_type

def test(x: int | None, i: int):
    for _ in []:
        x = x or i
        assert_type(x, int)
"#,
);

testcase!(
    test_expand_loop_recursive_and_match_generic,
    r#"
from typing import assert_type
def f[T](x: list[T]) -> T: ...
def condition() -> bool: ...

good = [1]
while condition():
    good = [f(good)]
assert_type(good, list[int])

bad = [1]
while condition():
    if condition():
        bad = [f(bad)]  # E: Argument `list[int] | list[str]` is not assignable to parameter `x` with type `list[int]` in function `f`
    else:
        bad = [""]
"#,
);

// Test for https://github.com/pyrefly-org/pyrefly/issues/1505
testcase!(
    test_dict_get_self_assignment,
    r#"
d: dict[str, str] = {}
a: str | None = None
for i in range(10):
    a = d.get('x', a)
    "#,
);

// Test for https://github.com/pyrefly-org/pyrefly/issues/1453
testcase!(
    test_against_regression_on_1453,
    r#"
from math import gcd
from typing import assert_type
def remove_common(x: int, g: int) -> int:
    while g > 1:
        assert_type(g, int)
        assert_type(x, int)
        x //= g
        g = gcd(g, x)
        assert_type(g, int)
    return x
    "#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/1565
testcase!(
    test_nested_while_int_assignment,
    r#"
def decode(s: str):
    i = 0
    while i < len(s):
        j = i
        while (
            s[j] != ""
        ):
            j += 1
        i = j + 1
    "#,
);

testcase!(
    test_break_continue_outside_of_loop,
    r#"
def test():
    break # E: `break` outside loop
    continue # E: `continue` outside loop
    "#,
);

testcase!(
    test_for_range_nonzero_literal_defines_variable,
    r#"
from typing import assert_type, Literal
def foo():
    for _ in range(3):
        x = "a"
    assert_type(x, Literal["a"])
    "#,
);

testcase!(
    test_for_range_one_defines_variable,
    r#"
from typing import assert_type, Literal
def foo():
    for _ in range(1):
        x = "a"
    assert_type(x, Literal["a"])
    "#,
);

testcase!(
    test_for_nonempty_list_defines_variable,
    r#"
from typing import assert_type, Literal
def foo():
    for _ in [1, 2, 3]:
        x = "a"
    assert_type(x, Literal["a"])
    "#,
);

testcase!(
    test_for_nonempty_tuple_defines_variable,
    r#"
from typing import assert_type, Literal
def foo():
    for _ in (1, 2, 3):
        x = "a"
    assert_type(x, Literal["a"])
    "#,
);

testcase!(
    test_for_nonempty_set_defines_variable,
    r#"
from typing import assert_type, Literal
def foo():
    for _ in {1, 2, 3}:
        x = "a"
    assert_type(x, Literal["a"])
    "#,
);

// These should still produce errors because the loop may not execute
testcase!(
    test_for_range_zero_may_not_define_variable,
    r#"
from typing import assert_type, Literal
def foo():
    for _ in range(0):
        x = "a"
    assert_type(x, Literal["a"])  # E: `x` may be uninitialized
    "#,
);

testcase!(
    test_for_empty_list_may_not_define_variable,
    r#"
from typing import assert_type, Literal
def foo():
    for _ in []:
        x = "a"
    assert_type(x, Literal["a"])  # E: `x` may be uninitialized
    "#,
);

testcase!(
    test_for_dynamic_range_may_not_define_variable,
    r#"
from typing import assert_type, Literal
def foo(n: int):
    for _ in range(n):
        x = "a"
    assert_type(x, Literal["a"])  # E: `x` may be uninitialized
    "#,
);

testcase!(
    test_for_dynamic_list_may_not_define_variable,
    r#"
from typing import assert_type, Literal
def foo(xs: list[int]):
    for _ in xs:
        x = "a"
    assert_type(x, Literal["a"])  # E: `x` may be uninitialized
    "#,
);

testcase!(
    test_for_nonempty_with_break_may_not_define_variable,
    r#"
from typing import assert_type, Literal
def foo(cond: bool):
    for _ in range(3):
        if cond:
            break
        x = "a"
    assert_type(x, Literal["a"])  # E: `x` may be uninitialized
    "#,
);

testcase!(
    test_while_true_with_break_may_not_define_variable,
    r#"
from typing import assert_type, Literal
def foo(cond: bool):
    while True:
        if cond:
            break
        x = "a"
    assert_type(x, Literal["a"])  # E: `x` may be uninitialized
    "#,
);

testcase!(
    test_for_nonempty_narrow_unbound_variable,
    r#"
from typing import assert_type
def foo(cond: bool):
    for _ in range(3):
        if cond:
            if x is not None:  # E: `x` is uninitialized
                pass
    print(x)  # E: `x` may be uninitialized
    x: int | None = None
    assert_type(x, int | None)
    "#,
);

// A read that may find a name uninitialized counts it as set without assigning it, so a branch
// that reads it assigns nothing: inside a loop, the name keeps the value of the loop's head, and
// the branch's guard implies only that the name is initialized afterwards.
testcase!(
    test_read_in_guarded_branch_in_loop_assigns_nothing,
    r#"
from typing import Literal, assert_type

def read_in_handler(a: bool, items: list[int]) -> None:
    for _ in items:
        try:
            if a:
                y = 9
        except ValueError:
            if a:
                assert_type(y, Literal[9])  # E: `y` may be uninitialized
        if a:
            assert_type(y, Literal[9])

def read_before_assignment(a: bool, items: list[int]) -> None:
    for i in items:
        if a:
            print(z)  # E: `z` may be uninitialized
        if a:
            print(z)
        z = i
"#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/714
testcase!(
    test_loop_variable_type_with_cross_branch_reassignment,
    r#"
lineStart: int | None = None
lineno: int = 0

def needsInt(i: int) -> None:
    ...

for part in ['a', 'b', 'c', 'd']:
    if part == 'a':
        ...
    elif part == 'b':
        lineno = lineStart if lineStart is not None else 0
    elif part == 'c':
        needsInt(lineno)
    elif part == 'd':
        lineStart = lineno
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/1561
testcase!(
    test_divmod_loop_inference,
    r#"
def process(value: int | float):
    for i in range(2):
        (v, value) = divmod(value, 7)
"#,
);

testcase!(
    test_possibly_unresolved_after_loop,
    r#"
items: list[int] = []
for item in items:
    last = item
last  # E: `last` may be uninitialized
"#,
);

testcase!(
    test_unreachable_after_breakless_while_true,
    r#"
def retry(flag: bool) -> None:
    while True:
        if flag:
            return
    raise RuntimeError("unreachable")  # E: This code is unreachable

def spin() -> None:
    while True:
        pass
    raise RuntimeError("unreachable")  # E: This code is unreachable
"#,
);

testcase!(
    test_while_environment_dependent_fallthrough,
    r#"
import sys

def configured_true() -> int:
    while sys.version_info >= (3, 0):
        pass
    return 1

def configured_false() -> int:
    while sys.version_info < (3, 0):
        pass
    return 1
"#,
);

testcase!(
    test_while_true_raise_can_be_suppressed,
    r#"
from contextlib import suppress

def f() -> int:
    with suppress(ValueError):
        while True:
            raise ValueError()
    return 1
"#,
);

// The loop-head phis of nested loops must not forward to each other.
testcase!(
    test_nested_loops_assigning_in_branch_terminate,
    r#"
def foo(bar: list[int]) -> int:
    for x in bar:
        for y in (x,):
            if y:
                z = y
        return z  # E: `z` may be uninitialized
    return 0
"#,
);

testcase!(
    test_walrus_in_and_in_loop_is_assigned_in_body,
    r#"
from typing import assert_type

class Foo:
    bar: str

class Baz:
    meta: Foo | None

def f(xs: list[Baz], k: int) -> str | None:
    for c in xs:
        if k == 1 and (m := c.meta) is not None:
            assert_type(m.bar, str)
            return m.bar
    return None
"#,
);

/// The loop-head phis a module's bindings have, as `name: binding kind`, in source order.
fn loop_head_phis(code: &str) -> Vec<String> {
    let (handles, state) = mk_multi_file_state(&[("main", code)], Require::Exports, true);
    let answers = state
        .transaction()
        .get_answers(handles.get("main").unwrap())
        .unwrap();
    let bindings = answers.bindings();
    let mut phis: Vec<(TextSize, String)> = bindings
        .keys::<Key>()
        .filter_map(|idx| match (bindings.idx_to_key(idx), bindings.get(idx)) {
            (Key::Phi(phi), binding) => {
                let kind = match binding {
                    Binding::LoopPhi(..) => "loop phi",
                    Binding::Forward(..) => "forward",
                    Binding::Phi(..) => "phi",
                    _ => "other",
                };
                Some((
                    phi.1.start(),
                    format!(
                        "{}@{}: {kind}",
                        phi.0,
                        bindings.module().display_pos(phi.1.start())
                    ),
                ))
            }
            _ => None,
        })
        .collect();
    phis.sort();
    phis.into_iter().map(|(_, phi)| phi).collect()
}

// A read in a loop sees what earlier iterations assign, whether or not an unrelated branch merge
// came before the loop.
testcase!(
    test_loop_read_after_unrelated_merge_sees_loop_phi,
    r#"
from typing import assert_type

def foo(flag: bool, xs: list[int]) -> None:
    x = None
    if flag:
        print("bar")
    for i in xs:
        assert_type(x, int | None)
        x = i
"#,
);

// A narrow from before a loop holds only on its first iteration.
testcase!(
    test_loop_head_drops_narrow_of_reassigned_name,
    r#"
from typing import Literal, assert_type

def make() -> int | None: ...

def foo(c: bool) -> None:
    x = make()
    if x is not None:
        while c:
            assert_type(x, int | Literal["foo"])
            x = "foo"
"#,
);

testcase!(
    test_loop_read_of_name_narrowed_before_loop_sees_reassignment,
    r#"
from typing import assert_type

def lookup(s: str) -> int | None: ...

def foo(x: int | None, xs: list[str]) -> None:
    if x is None:
        return
    for s in xs:
        assert_type(x, int | None)
        x = lookup(s)
"#,
);

// The loop-head phi of a name narrowed inside an enclosing loop starts from the narrowed value.
testcase!(
    test_inner_loop_phi_starts_from_narrow_in_outer_loop,
    r#"
from typing import assert_type

def foo(rows: list[list[str]], y: str | None) -> None:
    for row in rows:
        if y is not None:
            for s in row:
                assert_type(y, str)
                y = y + s
"#,
);

#[test]
fn test_loop_head_phis_only_for_names_the_loop_uses() {
    // `unused` is neither read nor changed in the loop, so it gets no phi; `read` is read but not
    // changed, so its phi forwards to its value before the loop; `changed` gets a loop phi.
    let phis = loop_head_phis(
        r#"
def f(xs: list[int]) -> None:
    unused = 0
    read = 0
    changed = 0
    for x in xs:
        changed = read + x
"#,
    );
    assert_eq!(phis, vec!["changed@6:5: loop phi", "read@6:5: forward"]);
}

#[test]
fn test_loop_mentions_cover_nested_scopes() {
    // A name read only inside a function, a lambda, a comprehension or a nested loop in the loop's
    // body is still one the loop mentions, so it gets its phi key when the loop starts.
    let phis = loop_head_phis(
        r#"
def f(xs: list[int]) -> None:
    in_def = 0
    in_lambda = 0
    in_comprehension = 0
    in_nested_loop = 0
    for x in xs:
        def g() -> int:
            return in_def
        h = lambda: in_lambda
        ys = [in_comprehension for _ in xs]
        for y in xs:
            print(in_nested_loop)
"#,
    );
    assert_eq!(
        phis,
        vec![
            "in_comprehension@7:5: forward",
            "in_def@7:5: forward",
            "in_lambda@7:5: forward",
            "in_nested_loop@7:5: forward",
            "xs@7:5: forward",
            "in_nested_loop@12:9: forward",
        ]
    );
}

// A `break` leaves a name the loop does not mention with its value entering the loop, and a narrow
// made before the loop still holds after it.
testcase!(
    test_break_keeps_names_the_loop_does_not_mention,
    r#"
from typing import assert_type

def f(xs: list[int], c: bool, maybe: int | None) -> None:
    plain = len(xs)
    if maybe is not None:
        for x in xs:
            if c:
                break
        assert_type(plain, int)
        assert_type(maybe, int)
"#,
);

// A `return` or `raise` that leaves a loop inside a `try` statement runs the `finally` body after
// the loop, with the values of names the loop does not mention.
testcase!(
    test_finally_after_leaving_loop_keeps_names_the_loop_does_not_mention,
    r#"
from typing import assert_type

def f(xs: list[int], c: bool) -> int:
    plain = len(xs)
    try:
        for x in xs:
            if c:
                return x
            if x:
                raise ValueError()
    finally:
        assert_type(plain, int)
    return 0
"#,
);

testcase!(
    test_narrow_before_loop_only_read,
    r#"
from typing import assert_type
def f(x: int | None, n: int) -> None:
    assert x is not None
    for _ in range(n):
        assert_type(x, int)
    assert_type(x, int)
    while n:
        assert_type(x, int)
        n -= 1
    assert_type(x, int)
"#,
);

// A merge with more than 64 paths inside a cycle. `ident(u)` reads `u`'s loop phi, which reads
// `z`'s phi at the merge of the `if` chain. `w`'s phi joins the `else` path, the merge's 71st,
// whose termination key `ident(v)` reads `v`'s loop phi, which reads `w`'s phi again. `z`'s phi
// has no branch on the paths without `z`, so it reads none of their termination keys.
#[test]
fn test_label_with_many_paths_in_a_cycle() -> anyhow::Result<()> {
    let arms: String = (2..70)
        .map(|i| format!("        elif c == {i}:\n            ident(v)\n"))
        .collect();
    let code = format!(
        r#"
from typing import TypeVar, assert_type
T = TypeVar("T")
def ident(x: T) -> T:
    return x
def f(cs: list[int]) -> None:
    u = len(cs)
    v = len(cs)
    for c in cs:
        ident(u)
        if c == 0:
            z = c
            w = c
            print(c)
        elif c == 1:
            z = c
            w = c + 1
            print(c)
{arms}        else:
            w = c + 70
            ident(v)
        u = z  # E: `z` may be uninitialized
        v = w  # E: `w` may be uninitialized
    assert_type(u, int)
    assert_type(v, int)
"#
    );
    crate::test::util::testcase_for_macro(TestEnv::new(), &code, file!(), line!())
}

// The merge after a loop joins narrows of the value at the loop's head, not of the value the
// name had entering the loop, so it keeps what the loop assigned.
testcase!(
    test_loop_exit_narrows_loop_head_value,
    r#"
from typing import Literal, assert_type

def condition() -> bool: ...

def f(a: int | str) -> None:
    x = a
    while x != 0:
        if condition():
            break
        x = b"bytes"
    assert_type(x, int | str | Literal[b"bytes"])
    "#,
);

// A `return` from loops inside a `try` statement leaves with the values at the loops' heads, which
// include what later iterations assign.
testcase!(
    test_finally_after_leaving_nested_loops_sees_later_iterations,
    r#"
from typing import assert_type

def f(xs: list[int], c: bool) -> None:
    y = len(xs)
    z = len(xs)
    try:
        for x in xs:
            for _ in xs:
                if c:
                    return
            y = str(x)
        z = str(c)
    finally:
        assert_type(y, int | str)
        assert_type(z, int | str)
"#,
);

// Walrus targets in an `elif` or a `while` test, joins against an earlier point of the flow (a
// `with` that may suppress, an `assert` message), and names a loop never mentions, read on its
// way out.
testcase!(
    test_flow_regions,
    r#"
from contextlib import suppress
from typing import Literal, LiteralString, assert_type

def c() -> bool: ...
def g() -> int | None: ...
def h() -> str: ...

def walrus_in_elif(a: int) -> None:
    if a == 0:
        x = 1
    elif (y := g()) is not None:
        x = y
    elif a == 2:
        x = 3
    else:
        x = 4
    assert_type(x, int)
    print(y)  # E: `y` may be uninitialized

def walrus_in_while_with_break() -> None:
    n = 0
    while (m := g()) is not None:
        if c():
            n = None
            break
        n = m
    assert_type(m, int | None)
    assert_type(n, int | None)

def with_after_loop(xs: list[str]) -> None:
    u = g()
    for x in xs:
        if u is None:
            break
    with suppress(ValueError):
        if u is not None:
            u = int(h())
    assert_type(u, int | None)

def assert_message_restores(a: int | None) -> None:
    b = 0
    assert a is not None, (b := "message")
    assert_type(a, int)
    assert_type(b, Literal[0])

def comprehension_walrus_in_loop(xs: list[list[int]]) -> None:
    last = 0
    for row in xs:
        if c():
            _ = [last := v for v in row]
        else:
            continue
    assert_type(last, int)

def unmentioned_in_nested_loops(xs: list[int]) -> None:
    import os
    k = os.sep
    for x in xs:
        for y in xs:
            if c():
                break
        else:
            continue
        break
    assert_type(k, LiteralString)
"#,
);

// A name the loop neither changes nor reads keeps its narrowed entry after the loop, and the next
// loop starts its phi from that entry.
testcase!(
    test_name_untouched_by_loop_keeps_its_entry_after_loop,
    r#"
from typing import assert_type

def foo(xs: list[int], c: int | None) -> None:
    y = c
    if y is None:
        return
    for _ in xs:
        pass
    assert_type(y, int)
    for _ in xs:
        assert_type(y, int | str)
        y = repr(c)
        assert_type(y, str)
    assert_type(y, int | str)

def bar(xs: list[int], ys: list[int], c: int | None) -> None:
    y = c
    for _ in ys:
        if y is None:
            continue
        for _ in xs:
            pass
        assert_type(y, int)
        y = None
    assert_type(y, int | None)
"#,
);

// A tuple that grows on each pass through a loop widens to a tuple of unbounded length at the
// loop's head, so that the loop's types reach a fixpoint.
testcase!(
    test_loop_tuple_grows_by_one,
    r#"
from typing import assert_type
def f(xs: list[int]) -> None:
    acc = (xs[0],)
    for x in xs:
        acc += (x,)
    assert_type(acc, tuple[int, ...])
"#,
);

testcase!(
    test_loop_tuple_grows_by_two,
    r#"
from typing import assert_type
def f(xs: list[int]) -> None:
    acc = (xs[0],)
    for x in xs:
        acc += (x, x)
    assert_type(acc, tuple[int, ...])
"#,
);

testcase!(
    test_loop_tuple_grows_by_concatenation,
    r#"
from typing import assert_type
def f(xs: list[int]) -> None:
    acc = ()
    for x in xs:
        acc = acc + (x,)
    assert_type(acc, tuple[int, ...])
"#,
);

testcase!(
    test_loop_tuple_keeps_one_length,
    r#"
from typing import assert_type
def c() -> bool: ...
def f(xs: list[int]) -> None:
    best = ()
    for x in xs:
        if c():
            best = (x, x)
    assert_type(best, tuple[()] | tuple[int, int])
"#,
);

// Tuples of one length stay apart at a loop's head.
testcase!(
    test_loop_tuples_of_one_length,
    r#"
from typing import assert_type
def c() -> bool: ...
def f(xs: list[int], s: str) -> None:
    pair = (s, s)
    for x in xs:
        if c():
            pair = (s, x)
        elif c():
            pair = (x, x)
    assert_type(pair, tuple[str, str] | tuple[str, int] | tuple[int, int])
"#,
);

// Three lengths at a loop's head widen, even when the loop does not grow the tuple.
testcase!(
    test_loop_tuple_three_lengths,
    r#"
from typing import assert_type
def c() -> bool: ...
def f(xs: list[int]) -> None:
    best = ()
    for x in xs:
        if c():
            best = (x,)
        elif c():
            best = (x, x)
    assert_type(best, tuple[int, ...])
"#,
);

testcase!(
    test_definitely_running_loop_exits_from_its_body,
    r#"
from typing import Literal, assert_type
def f() -> None:
    state = 1
    for _ in [0, 1]:
        state = 4
    assert_type(state, Literal[4])
def g(xs: list[int]) -> None:
    state = 1
    for _ in xs:
        state = 4
    assert_type(state, Literal[1, 4])
def h() -> None:
    state = 1
    for _ in [0, 1]:
        state = 4
    else:
        assert_type(state, Literal[4])
    "#,
);

testcase!(
    test_definitely_running_loop_exits_from_its_back_edges,
    r#"
from typing import Literal, assert_type
def f(cond: bool) -> None:
    state = 1
    for _ in [0, 1]:
        if cond:
            state = 2
            continue
        state = 3
    assert_type(state, Literal[2, 3])
def g(cond: bool) -> None:
    state = 1
    for _ in [0, 1]:
        if cond:
            continue
        state = 3
    # Every iteration may take the `continue`.
    assert_type(state, Literal[1, 3])
def h(cond: bool) -> None:
    state = 1
    for _ in [0, 1]:
        if cond:
            state = 2
            break
        state = 3
    assert_type(state, Literal[2, 3])
def i(cond: bool) -> None:
    state = 1
    for _ in [0, 1]:
        if cond:
            break
        state = 3
    assert_type(state, Literal[1, 3])
    "#,
);

// A `break` leaves with what it carries, which is the value from before the loop when the first
// iteration breaks before any write, and skips the `else` clause.
testcase!(
    test_definitely_running_loop_exit_joins_breaks,
    r#"
from typing import Literal, assert_type
class Foo:
    bar: int | None
def f(cond: bool) -> None:
    state = None
    for _ in [0, 1]:
        state = 1
        if cond:
            break
        state = "foo"
    assert_type(state, Literal["foo", 1])
def g(cond1: bool, cond2: bool) -> None:
    state = None
    for _ in [0, 1]:
        if cond1:
            state = 1
            continue
        if cond2:
            break
        state = "foo"
    assert_type(state, Literal["foo", 1] | None)
def h(cond: bool) -> None:
    state = None
    for _ in [0, 1]:
        for _ in [0, 1]:
            if cond:
                break
            state = 1
    assert_type(state, Literal[1] | None)
def i(cond: bool) -> None:
    state = None
    for _ in [0, 1]:
        if cond:
            break
        state = 1
    else:
        assert_type(state, Literal[1])
    assert_type(state, Literal[1] | None)
def j(foo: Foo, cond: bool) -> None:
    foo.bar = None
    for _ in [0, 1]:
        if cond:
            break
        foo.bar = 1
    else:
        assert_type(foo.bar, Literal[1])
    assert_type(foo.bar, Literal[1] | None)
def k(cond: bool) -> None:
    state = None
    try:
        for _ in [0, 1]:
            if cond:
                break
            state = 1
    finally:
        assert_type(state, Literal[1] | None)
def l(cond: bool) -> None:
    state = None
    for _ in [0, 1]:
        try:
            if cond:
                break
            state = 1
        finally:
            pass
    assert_type(state, Literal[1] | None)
    "#,
);

testcase!(
    test_nested_definitely_running_loops_exit_from_their_bodies,
    r#"
from typing import Literal, assert_type
def f() -> None:
    state = 1
    for _ in [0, 1]:
        for _ in [0, 1]:
            state = 4
    assert_type(state, Literal[4])
def g(xs: list[int]) -> None:
    state = 1
    for _ in xs:
        for _ in [0, 1]:
            state = 4
        assert_type(state, Literal[4])
    assert_type(state, Literal[1, 4])
    "#,
);

testcase!(
    test_definitely_running_loop_exit_narrows,
    r#"
from typing import assert_type
class Foo:
    bar: int | None
def f(x: int | None) -> None:
    if x is None:
        return
    for _ in [0, 1]:
        x = None
    assert_type(x, None)
def g(x: int | None) -> None:
    for _ in [0, 1]:
        assert x is not None
    assert_type(x, int)
def h(foo: Foo) -> None:
    foo.bar = 1
    for _ in [0, 1]:
        foo.bar = None
    assert_type(foo.bar, None)
    "#,
);

testcase!(
    test_definitely_running_loop_after_static_termination,
    r#"
import sys
def f() -> int:
    for x in [1, 2]:
        return x
    return 0  # E: This code is unreachable
if sys.version_info >= (3, 0):
    raise Exception()
for y in [1, 2]:
    pass
z = 1
    "#,
);

// The path out of a `while` loop leaves right after its test, which reads the names in it there,
// so a name that the test read where it may be unset is reported once, whether or not the test
// narrows it.
testcase!(
    test_while_test_reads_count_as_initialized_after_the_loop,
    r#"
def foo() -> bool: ...
def bar(x: object) -> int: ...

def narrowing_test(c: bool, y: int | None) -> None:
    if c:
        x = y
    while x is None:  # E: `x` may be uninitialized
        x = y
    else:
        print(x)
    print(x)

def narrowing_test_with_break(c: bool, y: int | None) -> None:
    if c:
        x = y
    while x is None:  # E: `x` may be uninitialized
        if foo():
            break
        x = y
    print(x)

def call_argument(c: bool, y: int) -> None:
    if c:
        x = y
    while bar(x) == 0:  # E: `x` may be uninitialized
        x = y
    print(x)

def operand(c: bool, y: int) -> None:
    if c:
        x = y
    while x + 1 > 3:  # E: `x` may be uninitialized
        x = y
    print(x)
"#,
);

// A function that writes an attribute of a global it does not declare, between two `break`s,
// leaves the loop on the first `break` with the global's value at the loop's head.
testcase!(
    test_break_leaves_with_head_value_of_global_written_before_another_break,
    r#"
class Foo:
    a: int = 0

foo = Foo()

def f(cond: bool) -> None:
    while cond:
        if cond:
            break
        foo.a += 1
        break

def g(cond: bool) -> None:
    for _ in range(3):
        if cond:
            break
        foo.a += 1
        break
"#,
);

// A loop's joins leave out a branch that does not reach them, such as one that ends in a
// `NoReturn` call or a `case` that cannot match.
testcase!(
    test_loop_join_leaves_out_dead_branches,
    r#"
from typing import Literal, NoReturn, assert_type

class A: ...
class B: ...

def stop() -> NoReturn: ...

def cond() -> bool: ...

def no_return_branch(xs: list[A | B]) -> None:
    y = None
    for x in xs:
        if isinstance(x, A):
            y = x
        else:
            y = 1
            stop()
    assert_type(y, A | None)

def growing_value() -> None:
    y = 0
    while cond():
        if cond():
            y = y + 1
        else:
            y = "s"
            stop()
    assert_type(y, int)

def exhaustive_match(xs: list[A | B]) -> None:
    y = None
    for x in xs:
        match x:
            case A():
                y = 1
            case B():
                y = "s"
    assert_type(y, Literal["s", 1] | None)
    "#,
);

// In a loop, a merge sees a name that has no entry before it as the value an earlier pass through
// the loop left, or unset.
testcase!(
    test_merge_in_loop_sees_carried_value,
    r#"
from typing import Literal, assert_type

def carried(items: list[int], flag: bool) -> None:
    for _ in items:
        if flag:
            state = 1
        assert_type(state, Literal[1, 5])  # E: `state` may be uninitialized
        state = 5
"#,
);

// An `async for` loop, and a loop whose body binds a name through a comprehension's `:=`, carry
// the value of a name that the path entering the loop left unset to the loop's head, as any other
// loop does.
testcase!(
    test_loop_head_carries_value_of_name_unset_entering_async_for_and_comprehension,
    r#"
from typing import AsyncIterator, Literal, assert_type

async def async_for(items: AsyncIterator[int], flag: bool) -> None:
    async for _ in items:
        if flag:
            state = 1
        assert_type(state, Literal[1, 5])  # E: `state` may be uninitialized
        state = 5

def bound_in_comprehension(rows: list[list[int]], flag: bool) -> None:
    for row in rows:
        if flag:
            print(last)  # E: `last` may be uninitialized
        if any((last := item) > 0 for item in row):
            pass
"#,
);

// A `break` leaves a loop with the one value that the loop's back edges carry of a name unset
// entering it, as a loop that ends without a `break` does: an empty container's first use, a stored
// condition and a `TypeVar` declared in the loop work through it after the loop.
testcase!(
    test_break_leaves_with_carried_value_of_name_unset_entering_loop,
    r#"
from typing import TypeVar, assert_type

def for_break(y: int | str) -> None:
    for i in (0, 1):
        if i:
            break
        x = []
        ok = isinstance(y, int)
        T = TypeVar("T")
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])
    if ok:  # E: `ok` may be uninitialized
        assert_type(y, int)
    def ident(z: T) -> T:  # E: `T` may be uninitialized # E: `T` may be uninitialized
        return z
    assert_type(ident(1), int)

def while_else(n: int) -> None:
    while n:
        if n > 3:
            break
        x = []
        n -= 1
    else:
        pass
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])

def continue_only(xs: list[int]) -> None:
    for i in xs:
        if i:
            continue
        x = []
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])
"#,
);

// Where no path goes back to a loop's head, a name that the path entering the loop left unset has
// no value at the head: a `break` before the name's binding leaves the loop with the name unset, as
// it entered the loop, and one after the binding with the binding.
testcase!(
    test_break_before_binding_leaves_name_unset_when_body_ends_in_break,
    r#"
from typing import TypeVar, assert_type

def break_last(xs: list[int], c: bool, y: int | str) -> None:
    for i in xs:
        if c:
            break
        x = []
        ok = isinstance(y, int)
        T = TypeVar("T")
        break
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])
    if ok:  # E: `ok` may be uninitialized
        assert_type(y, int)
    def ident(z: T) -> T:  # E: `T` may be uninitialized # E: `T` may be uninitialized
        return z
    assert_type(ident(1), int)

def return_after_binding(xs: list[int], c: bool, d: bool) -> None:
    for i in xs:
        if c:
            break
        x = []
        if d:
            return
        break
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])

def continue_after_binding(xs: list[int], c: bool, d: bool) -> None:
    for i in xs:
        if c:
            break
        x = []
        if d:
            continue
        break
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])
"#,
);

// A loop that sets a name on some paths only, from a name unset entering it, carries the values
// that those paths bind, without the head's phi that the others keep: after the loop, an empty
// container's first use, a stored condition and a `TypeVar` declared in the loop work through it.
testcase!(
    test_after_loop_value_of_name_set_on_some_paths_through_loop,
    r#"
from typing import TypeVar, assert_type

def f(xs: list[int], y: int | str, flag: bool) -> None:
    for _ in xs:
        if flag:
            x = []
            ok = isinstance(y, int)
            S = TypeVar("S")
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])
    if ok:  # E: `ok` may be uninitialized
        assert_type(y, int)
    def ident(v: S) -> S:  # E: `S` may be uninitialized # E: `S` may be uninitialized
        return v
    assert_type(ident(1), int)
"#,
);

// A name unset entering a loop that only a loop nested in it binds has, after the nested loop, the
// values that the nested loop's back edges and `break`s carry, inside the enclosing loop and after
// it. A name that the enclosing loop also binds outside the nested loop keeps the enclosing loop's
// values too.
testcase!(
    test_after_nested_loop_value_of_name_unset_entering_enclosing_loop,
    r#"
from typing import TypeVar, assert_type, reveal_type

def nested(xs: list[int], ys: list[int]) -> None:
    for _ in xs:
        for _ in ys:
            x = []
            S = TypeVar("S")
        x.append(1)  # E: `x` may be uninitialized
        assert_type(x, list[int])
        def ident(v: S) -> S:  # E: `S` may be uninitialized # E: `S` may be uninitialized
            return v
        assert_type(ident(1), int)
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])

def nested_break(xs: list[int], y: int | str) -> None:
    for _ in [1]:
        for _ in xs:
            ok = isinstance(y, int)
            break
        if ok:  # E: `ok` may be uninitialized
            assert_type(y, int)

def three_deep(xs: list[int]) -> None:
    for _ in xs:
        for _ in xs:
            for _ in xs:
                x = []
            x.append(1)  # E: `x` may be uninitialized
            assert_type(x, list[int])

def bound_outside_nested_loop(xs: list[int], ys: list[int]) -> None:
    for _ in xs:
        for _ in ys:
            x = ""
        reveal_type(x)  # E: revealed type: Literal['', 1] # E: `x` may be uninitialized
        x = 1

def break_before_binding(xs: list[int], c: bool) -> None:
    for _ in [1]:
        for _ in xs:
            if c:
                break
            x = []
        x.append(1)  # E: `x` may be uninitialized
        assert_type(x, list[int])

def dead_bindings(xs: list[int]) -> None:
    for _ in [1]:
        for _ in xs:
            x = []
            return
        x.append(1)  # E: `x` is uninitialized
    for _ in [1]:
        for _ in xs:
            break
            y = []  # E: This code is unreachable
        y.append(1)  # E: `y` is uninitialized

def bound_under_if_read_after_enclosing_loop(xs: list[int], c: bool) -> None:
    for _ in [1, 2]:
        for _ in xs:
            if c:
                x = []
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])

def statically_dead_nested_loop() -> None:
    for _ in [True, False]:
        if True:
            continue
        for _ in [True, False]:  # E: This code is unreachable
            x = 1
            if True:
                break
            del x
    print(x)  # E: `x` is uninitialized

def header_target_of_nested_loop(n: int, d: dict[int, int]) -> None:
    for _ in range(n):
        for x in range(n):
            if d[x] == 1:
                break
        print(x)

def header_target_read_after_enclosing_loop(rows: list[list[int]]) -> None:
    found = None
    for row in rows:
        for item in row:
            if item:
                found = item
                continue
            return
    if found is not None:
        print(item)  # E: `item` may be uninitialized

def break_value_reaches_next_pass(xs: list[int], ys: list[int], c: bool) -> None:
    for _ in xs:
        for _ in ys:
            print(x)  # E: `x` may be uninitialized
            reveal_type(x)  # E: revealed type: Literal['', 1]
            if c:
                x = 1
                break
            x = ""
"#,
);

// A path that reads a name before binding it, where the name may be unset, holds the head's phi
// as the name's value afterwards, alone or in a merge. The flow after the loop sees that path as
// one that carries no value, so it still has the value that the other paths carry.
testcase!(
    test_after_loop_value_where_a_path_reads_the_name_before_binding_it,
    r#"
from typing import assert_type

def read_at_end_of_body(xs: list[int], c: bool) -> None:
    for _ in xs:
        if c:
            x = []
            continue
        print(x)  # E: `x` may be uninitialized
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])

def read_on_one_path(xs: list[int], c: bool, d: bool) -> None:
    for _ in xs:
        if c:
            x = []
            continue
        if d:
            print(x)  # E: `x` may be uninitialized
    x.append(1)  # E: `x` may be uninitialized
    assert_type(x, list[int])
"#,
);

// An `Any` value assigned in a loop nested in one that a name enters unset is checked against the
// name's annotation as on the first pass, when the name has no value.
testcase!(
    test_any_assignment_in_nested_loop_keeps_annotation_of_name_unset_entering_loop,
    r#"
from typing import Any, assert_type

def f(items: list[int], others: list[Any], flag: bool) -> None:
    for _ in items:
        for item in others:
            if flag:
                value: int | None = 1
            else:
                value = item
                assert_type(value, int | None)
"#,
);

// A name that the path entering a loop left unset holds, at the loop's head, the value that the
// loop's back edges carry, and is unset on the first pass. Merges and reads in the loop see that
// value, as they see the head's value of any other name.
testcase!(
    test_loop_head_carries_value_of_name_unset_entering_loop,
    r#"
from typing import Literal, assert_type

def nested(items: list[int], others: list[int], flag: bool) -> None:
    for _ in items:
        for _ in others:
            if flag:
                state = 1
            assert_type(state, Literal[1, 5])  # E: `state` may be uninitialized
        state = 5

def while_loop(count: int, flag: bool) -> None:
    while count > 0:
        if flag:
            state = 1
        assert_type(state, Literal[1, 5])  # E: `state` may be uninitialized
        state = 5
        count -= 1

def narrowed(items: list[int], flag: bool, value: int | None) -> None:
    for _ in items:
        if flag:
            state = value
            assert state is not None
        assert_type(state, int | None)  # E: `state` may be uninitialized
        state = None

def other_branch(items: list[int], flag: bool) -> None:
    for _ in items:
        if flag:
            state = 1
        else:
            pass
        assert_type(state, Literal["done", 1])  # E: `state` may be uninitialized
        state = "done"

def read_first(items: list[int]) -> None:
    for _ in items:
        assert_type(state, Literal[5])  # E: `state` may be uninitialized
        state = 5

def set_after_loop(items: list[int]) -> None:
    for _ in items:
        print(state)  # E: `state` is uninitialized
    state = 1

def set_before_loop_on_another_path(items: list[int], flag: bool) -> None:
    match flag:
        case True:
            state = 1
        case _:
            for _ in items:
                if flag:
                    state = 2
                assert_type(state, Literal[2, 9])  # E: `state` may be uninitialized
                state = 9

def deleted_before_loop(items: list[int]) -> None:
    state = 0
    del state
    for _ in items:
        print(state)  # E: `state` may be uninitialized
        state = 5

def declared_before_loop(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` may be uninitialized
        state = 5

def deleted_and_not_set_in_loop(items: list[int]) -> None:
    state = 0
    del state
    for _ in items:
        print(state)  # E: `state` is uninitialized
"#,
);

// A class body's loop has, at its head, the value that the loop's back edges carry for a name that
// the path entering the loop left unset, as a function's loop does: merges and reads in the loop
// see that value. A name only declared or deleted before the loop is unset entering it.
testcase!(
    test_class_body_loop_head_carries_value_of_name_unset_entering_loop,
    r#"
from typing import Literal, assert_type

def cond() -> bool: ...

class Merge:
    while cond():
        if cond():
            x = 1
        assert_type(x, Literal[1, 5])  # E: `x` may be uninitialized
        x = 5

class ReadFirst:
    while cond():
        assert_type(x, Literal[5])  # E: `x` may be uninitialized
        x = 5

class Declared:
    x: int
    while cond():
        assert_type(x, int)  # E: `x` may be uninitialized
        x = 5

class Deleted:
    x = 0
    del x
    while cond():
        assert_type(x, Literal[0, 5])  # E: `x` may be uninitialized
        x = 5

def in_function() -> None:
    class InFunction:
        while cond():
            assert_type(x, Literal[5])  # E: `x` may be uninitialized
            x = 5
"#,
);

// A name that the path entering a loop leaves unset is unset at the loop's head unless the loop's
// test or body binds it in the loop's own scope, so that a back edge may carry a value of it (see
// `test_name_bound_only_after_loop_is_unset_in_loop`). A binding in its `else` clause, in a nested
// scope, as a comprehension's target, or in code that never runs under the configuration does not
// count: a suite that the configuration rules out, an `if` clause after one whose test it makes
// true, an operand of a boolean operation after one whose value decides the operation, and the
// branch of a conditional expression that it rules out.
// A read in the loop that reports the name gives the back edges no value of it, so the name is also
// unset after the loop, even one that always runs.
testcase!(
    test_name_unset_entering_loop_and_not_bound_in_it,
    r#"
import sys

def bound_in_nested_function(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` is uninitialized
        def inner() -> None:
            state = 1
    state = 2

def bound_in_else_clause(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` is uninitialized
    else:
        state = 1

def bound_as_comprehension_target(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` is uninitialized
        print([state for state in items])
    state = 1

def bound_in_ruled_out_suite(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` is uninitialized
        if sys.version_info < (3, 0):
            state = 1
    state = 2

def bound_in_test_after_chosen_clause(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` is uninitialized
        if sys.version_info >= (3, 0):
            pass
        elif (state := len(items)) > 0:
            pass
    state = 2

def bound_after_deciding_operand(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` is uninitialized
        print(False and (state := len(items)))
        if sys.version_info < (3, 0) and (state := len(items)):
            pass
        if sys.version_info >= (3, 0) or (state := len(items)):
            pass
        if (False and (state := len(items))) or len(items):
            pass
    state = 2

def bound_in_ruled_out_branch(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` is uninitialized
        print((state := len(items)) if sys.version_info < (3, 0) else 0)
    state = 2

def returned_before_loop(flag: bool, items: list[int]) -> None:
    if flag:
        state = 1
        return
    for _ in items:
        print(state)  # E: `state` is uninitialized
    print(state)  # E: `state` is uninitialized

def returned_before_loop_that_runs(flag: bool) -> None:
    if flag:
        state = 1
        return
    for _ in range(3):
        print(state)  # E: `state` is uninitialized
    print(state)  # E: `state` is uninitialized
"#,
);

// A name that a loop's test or body binds may be set at the loop's head on a back edge, whatever
// binds it: a walrus in the loop's test or in a comprehension, a definition or an import. The test
// of an `if` clause whose suite the configuration rules out still runs, and so does an operand of a
// boolean operation up to one whose value decides the operation.
testcase!(
    test_name_unset_entering_loop_and_bound_in_it,
    r#"
import sys

def check(value: int) -> bool: ...

def walrus_in_loop_test(items: list[int], flag: bool) -> None:
    state: int
    while (flag and check(state)) or (state := len(items)) > 0:  # E: `state` may be uninitialized
        pass

def walrus_in_comprehension(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` may be uninitialized
        print([(state := item) for item in items])

def definition(items: list[int]) -> None:
    def state() -> None: ...
    del state
    for _ in items:
        print(state)  # E: `state` may be uninitialized
        def state() -> None: ...

def imported(items: list[int]) -> None:
    os: int
    for _ in items:
        print(os)  # E: `os` may be uninitialized
        import os

def walrus_in_ruled_out_test(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` may be uninitialized
        if (state := len(items)) and sys.version_info < (3, 0):
            pass

def walrus_in_ruled_out_test_without_entry(flag: bool, items: list[int]) -> None:
    if flag:
        state = 1
        return
    for _ in items:
        print(state)  # E: `state` may be uninitialized
        if check(0):
            pass
        elif (state := len(items)) and sys.version_info < (3, 0):
            pass

def walrus_before_deciding_operand(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` may be uninitialized
        if (check(0) and (state := len(items))) or True:
            pass

def walrus_in_chosen_branch(items: list[int]) -> None:
    state: int
    for _ in items:
        print(state)  # E: `state` may be uninitialized
        print(0 if sys.version_info < (3, 0) else (state := len(items)))
"#,
);

// A name set on some paths before a loop enters it with that value: its head joins the value with
// what the back edges carry, and an `Any` assignment checks the annotation against the head.
testcase!(
    test_loop_head_of_name_set_on_some_paths_before_loop,
    r#"
from typing import Any, Literal, assert_type

def annotated(items: list[Any], flag: bool) -> None:
    if flag:
        value: int | None = 1
    for item in items:
        if flag:
            value = 2
        else:
            value = item
            assert_type(value, int | None)

def merged(items: list[int], flag: bool) -> None:
    if flag:
        state = 1
    for _ in items:
        if flag:
            state = 2
        assert_type(state, Literal[1, 2, 3])  # E: `state` may be uninitialized
        state = 3
"#,
);

// Assigning an `Any` value to an annotated name keeps the annotation when the name had no value
// before the loop, as on the loop's first pass, although a later pass carries one.
testcase!(
    test_any_assignment_in_loop_keeps_annotation_of_name_unset_entering_loop,
    r#"
from typing import Any, assert_type

def f(items: list[Any], flag: bool) -> None:
    for item in items:
        if flag:
            value: int | None = 1
        else:
            value = item
            assert_type(value, int | None)
"#,
);

// A name that no path entering a loop sets, and that no path through the loop gives a value, is
// unset at each read in the loop, since the loop does not bind it, and on every path after the
// loop, also when the loop runs at least once, and also through a back edge that still holds the
// head's entry, as a `continue` before any write, or a read that reports the name and then a
// deletion, does. Where a back edge gives it a value, it may be unset.
testcase!(
    test_name_no_path_sets_is_unset_after_loop,
    r#"
from typing import Literal, assert_type

def returning(flag: bool, other: bool) -> None:
    if not flag:
        x = 2
        return
    for _ in range(1):
        if flag:
            continue
        assert_type(x, Literal[2])  # E: `x` is uninitialized
        if other:
            del x
    assert_type(x, Literal[2])  # E: `x` is uninitialized

def without_continue(flag: bool, other: bool) -> None:
    if not flag:
        x = 2
        return
    for _ in range(1):
        assert_type(x, Literal[2])  # E: `x` is uninitialized
        if other:
            del x
    assert_type(x, Literal[2])  # E: `x` is uninitialized

def raising(flag: bool, other: bool) -> None:
    if not flag:
        x = 2
        raise ValueError
    for _ in range(1):
        if flag:
            continue
        assert_type(x, Literal[2])  # E: `x` is uninitialized
        if other:
            del x
    assert_type(x, Literal[2])  # E: `x` is uninitialized

def bound_after_loop(flag: bool, other: bool) -> None:
    for _ in range(1):
        if flag:
            continue
        assert_type(x, Literal[2])  # E: `x` is uninitialized
        if other:
            del x
    assert_type(x, Literal[2])  # E: `x` is uninitialized
    if not flag:
        x = 2

def may_run_zero_times(flag: bool, other: bool, items: list[int]) -> None:
    if not flag:
        x = 2
        return
    for _ in items:
        if flag:
            continue
        assert_type(x, Literal[2])  # E: `x` is uninitialized
        if other:
            del x
    assert_type(x, Literal[2])  # E: `x` is uninitialized

def one_back_edge_sets(flag: bool, other: bool) -> None:
    if not flag:
        x = 2
        return
    for _ in range(1):
        if other:
            continue
        x = 5
    assert_type(x, Literal[5])  # E: `x` may be uninitialized
"#,
);

// A name that the path entering a loop leaves unset, and that is bound only after the loop, is
// unset at every read in the loop.
testcase!(
    test_name_bound_only_after_loop_is_unset_in_loop,
    r#"
def declared(items: list[int]) -> None:
    x: int
    for _ in items:
        print(x)  # E: `x` is uninitialized
    x = 1

def deleted(items: list[int]) -> None:
    x = 0
    del x
    for _ in items:
        print(x)  # E: `x` is uninitialized
    x = 1
"#,
);

// A name only declared before a loop that sets it after a read may be set at that read on a
// later pass.
testcase!(
    test_declared_name_set_after_read_in_loop,
    r#"
def f(items: list[int]) -> None:
    x: int
    for _ in items:
        print(x)  # E: `x` may be uninitialized
        x = 1
"#,
);

// A name that a loop sets only on paths that leave the loop is unset at every read in the loop.
testcase!(
    bug = "No pass through the loop sets `state` and goes on, so it is always unset here",
    test_name_set_only_before_break_is_unset_in_loop,
    r#"
from typing import Literal, assert_type

def f(items: list[int], flag: bool) -> None:
    for _ in items:
        assert_type(state, Literal[1])  # E: `state` may be uninitialized
        if flag:
            state = 1
            break
"#,
);

// A name that a path leaving the function sets before a loop enters the loop unset, whatever the
// order in which the function's names first appear, so a read in the loop before the loop sets it
// may find it unset.
testcase!(
    test_name_set_only_on_returning_path_is_unset_entering_loop,
    r#"
def f(flag: bool, items: list[int]) -> None:
    first = 1
    if flag:
        state = 0
        return
    later = 2
    for _ in items:
        print(state)  # E: `state` may be uninitialized
        state = 1
    print(first, later)
"#,
);

// The walk that finds the names a loop deletes counts a deletion where it finds the loop's
// bindings: in the loop's test and body, not its `else` clause, in the loop's own scope, and
// outside code that the configuration rules out. A nested function's deletion unbinds its own
// local, which may be unset at the head of the function's own loop. A deletion that the walk
// counts but that no path to the next pass runs leaves the name set.
testcase!(
    test_loop_deletions_where_the_walk_finds_bindings,
    r#"
import sys

def ruled_out(items: list[int]) -> None:
    x = 1
    for _ in items:
        print(x)
        if sys.version_info < (3, 0):
            del x

def nested_function_deletes(items: list[int]) -> None:
    x = 1
    for _ in items:
        print(x)
        def inner() -> None:
            x = 2
            for _ in items:
                print(x)  # E: `x` may be uninitialized
                del x

def walrus_and_del(items: list[int]) -> None:
    x = 1
    for item in items:
        print(x)  # E: `x` may be uninitialized
        if (x := item):
            del x

def else_clause(items: list[int]) -> None:
    x = 1
    for _ in items:
        print(x)
    else:
        del x
"#,
);
