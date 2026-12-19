/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

// @lint-ignore-every SPELL deliberately testing bad spelling

use pyrefly_python::sys_info::PythonPlatform;

use crate::test::util::TestEnv;
use crate::test::util::testcase_for_macro;
use crate::testcase;

testcase!(
    test_method_cannot_see_class_scope,
    r#"
class C:
    x: int

    def m(self) -> None:
        x  # E: Could not find name `x`
"#,
);

// A declaration such as `x: int` leaves a class body's name unset, as it does a function's, so
// where the class body has set the name on some paths, a later read may find it unset, unless the
// other paths stop. The function is a control.
testcase!(
    test_class_body_read_of_declared_name_set_on_some_paths,
    r#"
from typing import Literal, NoReturn, assert_type

def cond() -> bool: ...
def stop() -> NoReturn: ...

items: list[int] = []

class SetOnOnePath:
    x: int
    if cond():
        x = 1
    assert_type(x, int)  # E: `x` may be uninitialized

class OtherPathStops:
    x: int
    if cond():
        x = 1
    else:
        stop()
    assert_type(x, Literal[1])

class SetInLoop:
    x: int
    for _ in items:
        x = 1
    assert_type(x, int)  # E: `x` may be uninitialized

class SetOnEveryPath:
    x: int
    if cond():
        x = 1
    else:
        x = 2
    assert_type(x, Literal[1, 2])

def in_function() -> None:
    class InFunction:
        x: int
        if cond():
            x = 1
        assert_type(x, int)  # E: `x` may be uninitialized

def function_control() -> None:
    x: int
    if cond():
        x = 1
    assert_type(x, int)  # E: `x` may be uninitialized
"#,
);

// A name that a class body only declares, and only on some paths, is unset on every path, as such a
// name in a function is: a read finds the global, if the module has one, and is reported otherwise.
// The function is a control.
testcase!(
    test_class_body_read_of_name_declared_on_some_paths,
    r#"
from typing import Literal, assert_type

def cond() -> bool: ...

class DeclaredOnOnePath:
    if cond():
        x: int
    x  # E: Could not find name `x`

g = ""

class DeclaredWithGlobal:
    if cond():
        g: int
    assert_type(g, Literal[""])

def function_control() -> None:
    if cond():
        x: int
    x  # E: `x` is uninitialized
"#,
);

// A method's local annotation reads `Literal` from the module, not from a class attribute of the
// same name, so its string argument is a literal string rather than a forward reference.
testcase!(
    test_method_postponed_annotation_skips_class_body,
    r#"
from __future__ import annotations

from typing import Literal, reveal_type

class Holder:
    Literal = list
    def local_annotation(self) -> None:
        v: Literal["Item"] = "Item"
        reveal_type(v)  # E: revealed type: Literal['Item']
"#,
);

testcase!(
    test_method_can_access_dunder_class,
    r#"
from typing import assert_type
class Base:
    x: int
    def test(self):
        return __class__

    def test_nested(self):
        def inner():
            return __class__
        return inner()

assert_type(Base().test(), type[Base])
assert_type(Base().test_nested(), type[Base])
assert_type(Base().test().x, int)

class Child(Base):
    def test2(self):
        return __class__

assert_type(Child().test(), type[Base])
assert_type(Child().test2(), type[Child])
"#,
);

testcase!(
    test_class_body_lambda_captures_dunder_class,
    r#"
from collections.abc import Callable
from typing import assert_type

class Base:
    capture = lambda: __class__
    nested = lambda: lambda: __class__
    parameter: Callable[[int], int] = lambda __class__: __class__

    def through_method(self):
        return lambda: __class__

    class Inner:
        capture = lambda: __class__

class Child(Base): ...

assert_type(Base.capture(), type[Base])
assert_type(Child.capture(), type[Base])
assert_type(Base.nested()(), type[Base])
assert_type(Base().through_method()(), type[Base])
assert_type(Base.Inner.capture(), type[Base.Inner])
assert_type(Base.parameter(42), int)
"#,
);

testcase!(
    test_class_body_lambda_dunder_class_shadowing,
    r#"
class C:
    ordinary_name = 1
    lookup = lambda: ordinary_name  # E: Could not find name `ordinary_name`
    read_before_assignment = lambda: (__class__, (__class__ := int))  # E: `__class__` is uninitialized
    nested_read_before_assignment = lambda: lambda: (__class__, (__class__ := int))  # E: `__class__` is uninitialized
    read_before_nested_default = lambda: (__class__, lambda x=(__class__ := int): x)  # E: `__class__` is uninitialized
    read_before_comprehension_assignment = lambda: (__class__, [(__class__ := int) for _ in [0]])  # E: `__class__` is uninitialized
"#,
);

testcase!(
    test_nested_function_can_access_dunder_class,
    r#"
class Base:
    def show_class(self) -> type:
        def inner() -> type:
            return __class__
        return inner()
"#,
);

testcase!(
    test_nested_function_can_access_implicit_builtins,
    r#"
def outer():
    def inner(x: object) -> list[int]:
        return [len([x])]
    return inner
"#,
);

testcase!(
    test_builtin_use_before_module_shadow,
    r#"
print(len([1]))
len = 5
"#,
);

testcase!(
    test_builtin_class_use_before_module_shadow,
    r#"
class TimeoutError(TimeoutError):
    pass
raise TimeoutError("x")
"#,
);

testcase!(
    test_module_definition_named_like_builtin,
    r#"
def compile(x: int, *, fullgraph: bool) -> int:
    return x

compile(1, fullgraph=True)
"#,
);

testcase!(
    test_builtin_special_form_before_module_shadow,
    r#"
from typing import assert_type
x: tuple[int, str] = (1, "a")
assert_type(x, tuple[int, str])
y: dict[str, int] = {}
assert_type(y, dict[str, int])
tuple = 5
dict = 6
"#,
);

testcase!(
    test_deeply_nested_function_can_access_implicit_builtins,
    r#"
from typing import assert_type
def a():
    def b():
        def c() -> int:
            return len([1, 2])
        return c
    return b
assert_type(a()()(), int)
"#,
);

testcase!(
    test_sibling_nested_functions_materialize_distinct_builtins,
    r#"
from typing import assert_type
def outer():
    def uses_len(xs: list[int]) -> int:
        return len(xs)
    def uses_abs(n: int) -> int:
        return abs(n)
    return uses_len, uses_abs
assert_type(outer()[0]([1]), int)
assert_type(outer()[1](-1), int)
"#,
);

testcase!(
    test_local_shadow_still_reports_uninitialized_after_builtin_use,
    r#"
len([1])

def f(cond: bool) -> int:
    if cond:
        len = 1
    return len  # E: `len` may be uninitialized
"#,
);

testcase!(
    test_unknown_name_suggests_builtin,
    r#"
smax  # E: Did you mean `max`?
"#,
);

testcase!(
    test_unknown_name_suggests_similar,
    r#"
long_variable_name = 1
long_variable_name2 = long_variuble_name  # E: Did you mean `long_variable_name`?
"#,
);

testcase!(
    test_unknown_name_suggests_from_enclosing_scope,
    r#"
outer_value = 10
def f() -> int:
    return outer_vlaue  # E: Did you mean `outer_value`?
"#,
);

testcase!(
    test_unknown_name_no_suggest_from_future_defs,
    r#"
future_value = missing  # E: `missing` is uninitialized  # !E: Did you mean
missing = 1
"#,
);

testcase!(
    test_unknown_name_no_suggest_from_class_scope_in_method,
    r#"
class C:
    x = 1
    def m(self) -> int:
        return x  # E: Could not find name `x`  # !E: Did you mean
"#,
);

testcase!(
    test_unknown_name_suggests_in_class_body,
    r#"
class Foo:
    abc = 42
    y = ab + 42  # E: Did you mean `abc`?
"#,
);

// The flow has bound nothing of a statement while its own right-hand side is
// still being read, so the name it assigns is not a candidate for a reference
// inside it. Pinned in all three scope kinds, because one pass now serves them
// all and the rule has to hold uniformly.
testcase!(
    test_suggest_skips_name_being_assigned_at_module_scope,
    r#"
zzz = 1
aby = ab + 42  # E: Could not find name `ab`  # !E: Did you mean `aby`
"#,
);

testcase!(
    test_suggest_skips_name_being_assigned_in_function,
    r#"
def f() -> int:
    zzz = 1
    aby = ab + 42  # E: Could not find name `ab`  # !E: Did you mean `aby`
    return aby
"#,
);

testcase!(
    test_suggest_skips_name_being_assigned_in_class_body,
    r#"
class Foo:
    zzz = 1
    aby = ab + 42  # E: Could not find name `ab`  # !E: Did you mean `aby`
"#,
);

// Reassignment is the other side of it: an earlier statement already bound the
// name, so the flow has it and it is a real candidate even though this
// statement assigns it too.
testcase!(
    test_suggest_offers_name_bound_by_an_earlier_statement,
    r#"
counter = 0
counter = countr + 1  # E: Did you mean `counter`?
"#,
);

// A walrus binds partway through a statement, so the rest of that statement can
// see it -- including a comprehension's element expression, which runs after
// the `if` clause that bound it.
testcase!(
    test_suggest_offers_name_bound_by_a_walrus,
    r#"
def slow(x: int) -> int:
    return x
if (qqa := slow(1)) > 0 and qqb > 0:  # E: Did you mean `qqa`?
    pass
"#,
);

// A helper defined further down the file is reachable from inside a function,
// because the order the two run in is not known at the point of the reference.
testcase!(
    test_suggest_offers_name_defined_later_in_the_file,
    r#"
def caller() -> int:
    return hepler()  # E: Did you mean `helper`?

def helper() -> int:
    return 1
"#,
);

testcase!(
    test_unknown_name_no_suggest_single_letter_names,
    r#"
a = 1
b = 2
aa  # E: Could not find name `aa`  # !E: Did you mean
"#,
);

testcase!(
    test_unknown_name_prefers_inner_scope,
    r#"
value = 0
def f() -> int:
    local_value = 1
    return local_valu  # E: Did you mean `local_value`?
"#,
);

testcase!(
    test_unknown_name_ties_prefer_shallower_scope,
    r#"
global_value = 1
def outer() -> int:
    global_value2 = 2
    def inner() -> int:
        globl_value = 3
        return globl_valu  # E: Did you mean `globl_value`?
    return inner()
"#,
);

testcase!(
    test_unknown_name_no_suggestion_when_far,
    r#"
alpha = 1
beta = 2
missing_completely = gamma  # E: Could not find name `gamma`  # !E: Did you mean
"#,
);

// The python compiler enforces static scoping rules in most cases - for example, if a function
// defines a name and we try to read it before we write it, Python will normally not fall back
// to searching in enclosing scopes.
//
// But class body scopes are dynamic - Python just checks the currently-defined
// locals and then keeps looking. This allows Python developers to do things
// like shadow a global in a class body with a simple assignment where the RHS
// uses the name being defined in the LHS.
testcase!(
    test_class_scope_is_dynamic,
    r#"
x: int = 0
z: int = 0
class C:
    z: str = str(z)
    x: str = x # E: `int` is not assignable to `str`
    y: int = x # E: `str` is not assignable to `int`
    # Inside of a method, x refers to the global x: int
    def m(self) -> str:
        return x # E: Returned type `int` is not assignable to declared return type `str`
"#,
);

// In an executable module the annotation-only statement `x: int` does not bind `x`
// at runtime, so reading it later in the same class body is a runtime `NameError`.
testcase!(
    test_annotation_only_class_attr_not_readable_in_module,
    r#"
class C:
    x: int
    y = x  # E: Could not find name `x`
"#,
);

// A stub (`.pyi`) is never executed, so an annotation-only class attribute is a
// declaration that is in scope for the rest of the class body.
testcase!(
    test_annotation_only_class_attr_readable_in_stub,
    TestEnv::one_with_path(
        "foo",
        "foo.pyi",
        r#"
class C:
    x: int
    y = x
"#,
    ),
    r#"
from foo import C
"#,
);

testcase!(
    test_await_outside_async_function_def,
    r#"
async def make_int() -> int:
    return 1
await make_int()  # E: `await` can only be used inside an async function
def test():
    await make_int()  # E: `await` can only be used inside an async function
async def test_async():
    await make_int()  # ok
"#,
);

testcase!(
    test_async_for_outside_async_function_def,
    r#"
import asyncio
class AsyncIterator:
    def __init__(self):
        pass
    def __aiter__(self):
        return self
    async def __anext__(self):
        raise StopAsyncIteration
async for value in AsyncIterator(): pass  # E: `async for` can only be used inside an async function
def test():
    async for value in AsyncIterator(): pass  # E: `async for` can only be used inside an async function
async def test_async():
    async for value in AsyncIterator(): pass  # ok
"#,
);

testcase!(
    test_async_with_outside_async_function_def,
    r#"
import asyncio
class AsyncContextManager:
    async def __aenter__(self):
        print("Entered context")
        return self
    async def __aexit__(self, exc_type, exc, tb):
        print("Exited context")
async with AsyncContextManager(): pass  # E: `async with` can only be used inside an async function
def test():
    async with AsyncContextManager(): pass  # E: `async with` can only be used inside an async function
async def test_async():
    async with AsyncContextManager(): pass  # ok
"#,
);

testcase!(
    test_await_and_async_comprehensions,
    r#"
from typing import Any

# A bare (parenthesized) generator containing an await immediately produces an
# AsyncGenerator[_, _] result. It is legal to use in a synchronous function, although
# it cannot be iterated except in an async function.
#
# Other kinds of comprehensions (list, set, etc) cannot use `await` unless in an async
# function.

def test(xs: Any):
    (await x for x in xs)  # Ok
    [await x for x in xs]  # E:
    {await x for x in xs}  # E:
    {0: await x for x in xs}  # E:
    {await x: 0 for x in xs}  # E:

    (x async for x in xs)  # OK
    [x async for x in xs]  # E:
    {x async for x in xs}  # E:
    {x: 0 async for x in xs}  # E:

    (x for x in await xs)  # E:
    [x for x in await xs]  # E:
    {x for x in await xs}  # E:
    {x: 0 for x in await xs}  # E:

    (await x async for x in (await y async for y in xs))  # Ok
    [await x async for x in (await y async for y in xs)]  # E: `async` # E: `await`
"#,
);

testcase!(
    test_global_simple,
    r#"
x: str = ""
def f():
  global x
  x = "foo"
"#,
);

testcase!(
    test_nonlocal_simple,
    r#"
def f(x: int) -> None:
    def g():
        nonlocal x
        x = 1
"#,
);

testcase!(
    test_global_ref_before_def,
    r#"
def f():
    global x
    x = "foo"
x: str = ""
"#,
);

testcase!(
    test_global_builtin_before_def,
    r#"
from typing import assert_type
def lex():
    global input
    assert_type(input(), str)
    input = 2
"#,
);

testcase!(
    test_global_assign_without_module_definition,
    r#"
def set_workload_id(value: str) -> None:
    global workload_id
    workload_id = value


set_workload_id("test")
assert globals()["workload_id"] == "test"
"#,
);

testcase!(
    test_global_read_without_definition_still_errors,
    r#"
def f() -> None:
    global a  # E: Could not find name `a`
    print(a)
"#,
);

testcase!(
    test_global_assign_nested_in_if,
    r#"
def f(cond: bool) -> None:
    global a
    if cond:
        a = 1


def g(cond: bool) -> None:
    if cond:
        global b
        b = 2
"#,
);

testcase!(
    test_global_del_does_not_define,
    r#"
def f() -> None:
    global z  # E: Could not find name `z`
    del z
"#,
);

testcase!(
    test_global_assign_before_declaration_still_errors,
    r#"
def f() -> None:
    x = 1
    global x  # E: `x` was assigned in the current scope before the global declaration
"#,
);

testcase!(
    test_global_at_module_scope,
    r#"
from typing import assert_type, Literal
global a, f, unbound
a = 1
def f() -> int: ...
assert_type(a, Literal[1])
assert_type(f(), int)
print(unbound)  # E: Could not find name `unbound`
"#,
);

testcase!(
    test_global_at_module_scope_after_assignment,
    r#"
a = 1
global a  # E: `a` was assigned in the current scope before the global declaration
"#,
);

testcase!(
    test_global_assign_in_class_body,
    r#"
from typing import assert_type
class C:
    global cx
    cx = 1
def f() -> None:
    assert_type(cx, int)
"#,
);

// A `global` declaration and a binding in a function or class body, at any depth, bind the name
// in the module. A read in a function sees every value that those bodies bind, and a read at the
// module's top level may run before or after them.
testcase!(
    test_global_bound_only_in_nested_bodies,
    r#"
from typing import assert_type

def f() -> None:
    class C:
        global c
        c = 3
    assert_type(c, int)

def g() -> None:
    class D:
        def m(self) -> None:
            global d
            d = "d"

def h() -> None:
    assert_type(d, str)

def set_w() -> None:
    global w
    w = 1

def set_w_again() -> None:
    global w
    w = "w"

def read_w() -> None:
    assert_type(w, int | str)

if False:
    def unreachable() -> None:  # E: This code is unreachable
        global u
        u = 1

def read_u() -> None:
    print(u)  # E: Could not find name `u`

def binds_only_in_ruled_out_code() -> None:
    global v  # E: Could not find name `v`
    if False:
        v = 1  # E: This code is unreachable

def read_v() -> None:
    print(v)  # E: Could not find name `v`

m = 0

def set_m() -> None:
    global m
    m = "m"

def read_m() -> None:
    assert_type(m, int)

def set_len() -> None:
    global len
    len = 0

def use_len() -> int:
    return len("abc")

print(c)  # E: `c` may be uninitialized
print(w)  # E: `w` may be uninitialized
"#,
);

// In the only body that binds a name through `global`, with no binding in the module's own
// statements, the name is unset where the body has not bound it, unless an earlier run of the body
// bound it. A read in another body is taken to run after the binding body has.
testcase!(
    test_global_read_in_its_only_binding_body,
    r#"
def class_body() -> None:
    class C:
        global x
        print(x)  # E: `x` may be uninitialized
        x = 1
        print(x)

def function_body() -> None:
    global y
    print(y)  # E: `y` may be uninitialized
    y = 1
    print(y)

def conditional_binding(cond: bool) -> None:
    global v
    if cond:
        v = 1
    print(v)  # E: `v` may be uninitialized

def reader() -> None:
    print(y)

def binds_too() -> None:
    global z
    print(z)
    z = 1

def binds_also() -> None:
    global z
    z = 2
"#,
);

testcase!(
    test_nonlocal_not_found,
    r#"
def f() -> None:
    def g() -> None:
        nonlocal a
        a = "foo"
    a: str = ""
"#,
);

testcase!(
    test_global_can_see_past_enclosing_scopes,
    r#"
from typing import assert_type
x: str = ""
def outer():
    x: int = 5
    def f():
        global x
        assert_type(x, str)
"#,
);

testcase!(
    test_nonlocal_finds_global,
    r#"
from typing import Any, assert_type
x: str = ""
def f() -> None:
    nonlocal x  # E: Found `x`, but it is coming from the global scope
def outer():
    x: int = 5
    def middle():
        global x
        assert_type(x, str)
        def inner():
            nonlocal x  # E: Found `x`, but it is coming from the global scope
            assert_type(x, Any)
"#,
);

testcase!(
    test_global_reference_in_nested_function,
    r#"
x: str = ""
def f() -> None:
    global x
    def g() -> str:
        return x
"#,
);

testcase!(
    test_mutable_capture_assign_before_def,
    r#"
def f() -> None:
    a: str = ""
    nonlocal a  # E: `a` was assigned in the current scope before the nonlocal declaration
"#,
);

// Note: the root cause of behavior in this test is that if there is no assignment, we ignore the
// mutable capture entirely (leading to an error saying the mutation is invalid), whereas
// if there is an assignment we incorrectly mark the name as defined in the local scope.
testcase!(
    bug = "We fail to mark a del of a mutable capture as illegal",
    test_mutable_capture_del,
    r#"
def outer():
    x: str = ""
    def f():
        nonlocal x
        x = "foo"
        del x  # not okay: it will work at runtime, but is not statically analyzable
    # A minor variation on f(), relevant to specific implementation bugs in our scope analysis
    def g():
        nonlocal x
        del x
    f()
    f()  # This will crash at runtime!
"#,
);

testcase!(
    bug = "It is not safe to treat nonlocal as a normal flow-sensitive definition",
    test_unannotated_mutable_capture_with_reassignment,
    r#"
from typing import assert_type, Literal
def outer():
    x = "x"
    def f():
        nonlocal x
        x = 42  # Should be a type error, does not respect parent scope typing
        assert_type(x, Literal[42])
    f()
    # This is why allowing reassignment with a different type is unsafe
    assert_type(x, Literal['x'])
"#,
);
testcase!(
    test_mutable_capture_assign_incompatible,
    r#"
def f() -> None:
    a: str = ""
    def g() -> None:
        nonlocal a
        a = 1  # E: `Literal[1]` is not assignable to variable `a` with type `str`
    def h() -> None:
        a = 1  # OK, this is a new a
"#,
);

testcase!(
    test_mutable_capture_multiple_annotations,
    r#"
def f() -> None:
    a: str = ""
    def g() -> None:
        nonlocal a
        a: int = 1  # E: `a` cannot be annotated with `int`, it is already defined with type `str`
"#,
);

testcase!(
    test_mutable_capture_reference_in_nested_function,
    r#"
def f() -> None:
    x: str = ""
    def g() -> None:
        nonlocal x
        def h() -> str:
            return x
"#,
);

testcase!(
    test_mutable_capture_class_body,
    r#"
from typing import assert_type
x = 5
class C:
    global x
    x = 7
C().x  # E: `C` has no attribute `x`
"#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/1210
testcase!(
    test_mutable_capture_with_annotation_class_body,
    r#"
x = 5
class C:
    global x
    x: int
"#,
);

testcase!(
    bug = "We allow mutable captures to mutate in ways that invalidate through-barrier types on globals and nonlocals",
    test_mutable_capture_incompatible_assign,
    r#"
from typing import reveal_type
x = 5
def f():
    global x
    reveal_type(x)  # E: revealed type: Literal['str', 5]
    x = b'bytes'  # This ought to be an error (unless the reveal_type above were to account for the mutation)
x = "str"
"#,
);

testcase!(
    bug = "We detect the error (we didn't at one point) but the error message is not very good",
    test_mutable_capture_read_before_declared,
    r#"
x = 42
def f():
    # We should really be producing an error more like the compiler's, which says you can't use `x` before the declaration
    print(x)  # E: `x` is uninitialized
    global x  # E: `x` was assigned in the current scope before the global declaration
"#,
);

// Regression test against a panic in the presence of parser error recovery:
// https://github.com/pyrefly-org/pyrefly/issues/1203
testcase!(
    test_mutable_capture_syntax_error,
    r#"
def f():
    be be:  # E: `be` is uninitialized  # E: Parse error  # E: Parse error
    global be   # E: `be` was assigned in the current scope before the global declaration
"#,
);

testcase!(
    test_del_name,
    r#"
x: int
x + 1  # E: `x` is uninitialized
x = 1
x + 1  # OK
del x
x + 1  # E: `x` is uninitialized

y = 1
y + 1  # OK
del y
y + 1  # E: `y` is uninitialized

# check that we don't fall back to Any when the variable is annotated
z: int
z = str(z)  # E: `z` is uninitialized  # E: `str` is not assignable to variable `z` with type `int`
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/5177
// Inside a function, deleting a name from a target list must make the name local
// to that function, the way `del e` does.
testcase!(
    test_del_target_list,
    r#"
a = 1
b = 2
del (a, b)
a + b  # E: `a` is uninitialized  # E: `b` is uninitialized
c = 3
d = 4
del [c, d]
c + d  # E: `c` is uninitialized  # E: `d` is uninitialized
g = h = i = 6
del (g, [h, i])
g + h + i  # E: `g` is uninitialized  # E: `h` is uninitialized  # E: `i` is uninitialized
e = 5
def f():
    del (e,)  # E: `e` is uninitialized
"#,
);

testcase!(
    test_del_starred_target_in_function,
    r#"
def f():
    del *h  # E: Parse error: Invalid delete target  # E: `h` is uninitialized
    del (*e,)  # E: Parse error: Invalid delete target  # E: `e` is uninitialized
"#,
);

testcase!(
    test_del_empty_target_list,
    r#"
del ()
del []
"#,
);

testcase!(
    test_del_target_list_attributes_and_items,
    r#"
from typing import Literal, NotRequired, TypedDict, assert_type
class A:
    x: int | None
class TD(TypedDict):
    k: int
    opt: NotRequired[int]
def f(a: A, b: A, td: TD, l: list[int]) -> None:
    a.x = 1
    b.x = 2
    assert_type(a.x, Literal[1])
    del (a.x, [b.x])
    assert_type(a.x, int | None)
    assert_type(b.x, int | None)
    del (td["opt"], l[0])
    del (td["k"],)  # E: Key `k` in TypedDict `TD` may not be deleted
"#,
);

testcase!(
    test_uninitialized_when_shadowing,
    r#"
from typing import assert_type
x: int = 5
def f():
    assert_type(x, str)  # E: `x` is uninitialized
    x: str = "foo"
    "#,
);

testcase!(
    test_uninitialized_merge_flow,
    r#"
def test(cond: bool):
    if cond:
        a: int
    else:
        a = 1
    a  # E: `a` may be uninitialized
    if cond:
        b: int
    else:
        b = 1
        del b
    b  # E: `b` is uninitialized
    if cond:
        c: int
    else:
        c: int = 1
    c  # E: `c` may be uninitialized
    if cond:
        d = 1
    else:
        d = 1
        del d
    d  # E: `d` may be uninitialized
    if cond:
        e = 1
    else:
        e: int
    e  # E: `e` may be uninitialized
    if cond:
        f = 1
        del f
    else:
        f: int
    f  # E: `f` is uninitialized
    if cond:
        g = 1
        del g
    else:
        g = 1
    g  # E: `g` may be uninitialized
    if cond:
        h = 1
        del h
    else:
        h = 1
        del h
    h  # E: `h` is uninitialized
"#,
);

// A branch that ends in an expression statement may still define the name, so its termination
// key says nothing about a different branch that does not.
testcase!(
    test_uninitialized_branch_not_covered_by_another_branch_termination,
    r#"
def f(c: bool, l: list[int]) -> None:
    if c:
        n = 1
        l.append(1)
    else:
        pass
    print(n)  # E: `n` may be uninitialized
"#,
);

// A boolean operation merges flows in which `x` is still possibly uninitialized, which must not
// make it initialized.
testcase!(
    test_uninitialized_survives_boolean_operation,
    r#"
def from_if(b: bool, c: bool, d: bool) -> int:
    if b:
        pass
    else:
        x = 1
    y = c and d
    return x  # E: `x` may be uninitialized

def from_loop(xs: list[int], c: bool, d: bool) -> int:
    for i in xs:
        x = i
    y = c and d
    return x  # E: `x` may be uninitialized

def g() -> int: ...

def from_try(c: bool, d: bool) -> int:
    try:
        x = g()
    except Exception:
        pass
    y = c or d
    return x  # E: `x` may be uninitialized
"#,
);

// A loop that may run zero times leaves `x` possibly uninitialized. Only the branch that ends in
// a call that never returns is decided by its termination key, so the doubt from the other branch
// remains.
testcase!(
    test_uninitialized_keeps_doubt_of_branch_without_termination_key,
    r#"
from typing import NoReturn

def stop() -> NoReturn: ...

def after_match(xs: list[int], n: int) -> None:
    for i in xs:
        x = i
    match n:
        case 1:
            stop()
        case _:
            pass
    print(x)  # E: `x` may be uninitialized

def after_try(xs: list[int]) -> None:
    for i in xs:
        x = i
    try:
        pass
    except ValueError:
        stop()
    print(x)  # E: `x` may be uninitialized

def after_loop(xs: list[int], ys: list[int]) -> None:
    for i in xs:
        x = i
    for y in ys:
        stop()
    print(x)  # E: `x` may be uninitialized
"#,
);

// The first `if` leaves `x` unset in both branches. The fall-through of the exhaustive chain
// below never runs, so its own termination key decides that branch, whatever keys the first
// `if` had.
testcase!(
    test_uninitialized_later_merge_decided_by_own_termination_key,
    r#"
def f(n: int, r: bool) -> None:
    x: int
    if n in (1, 2):
        if r:
            print(0)
        if n == 1:
            x = 1
        elif n == 2:
            x = 2
        print(x)
"#,
);

// The loop may have set `x`, and only the `if` suite deletes it, so `x` is still bound when the
// loop ran and `c` is false.
testcase!(
    test_uninitialized_possibly_set_branch_is_not_unassigned,
    r#"
def g(xs: list[int], c: bool) -> None:
    for i in xs:
        x = i
    if c:
        del x  # E: `x` may be uninitialized
        print("a")
    else:
        print("b")
    print(x)  # E: `x` may be uninitialized
"#,
);

// No branch assigns `x`, so it is unset on every path that reaches the merge, even though each
// branch ends in a call that might never return. When every branch ends in a call that never
// returns, the read is dead and still reads a name no path assigns.
testcase!(
    test_uninitialized_when_no_branch_assigns,
    r#"
import sys
def f() -> None: ...
def g(c: bool) -> None:
    x: int
    if c:
        f()
    else:
        f()
    print(x)  # E: `x` is uninitialized
def h(c: bool) -> None:
    x: int
    if c:
        sys.exit(1)
    else:
        sys.exit(2)
    print(x)  # E: This code is unreachable  # E: `x` is uninitialized
"#,
);

// A loop that may run zero times leaves `path` possibly uninitialized. The `else` carries that
// value, but it never reaches the merge, so it must not make `path` possibly uninitialized after it.
testcase!(
    test_uninitialized_ignores_possibly_unset_branch_that_diverges,
    r#"
from typing import Literal, assert_never

def f(location: Literal["build", "install"], items: list[int]) -> None:
    for i in items:
        path = i
        print(path)
    if location == "build":
        path = 1
    elif location == "install":
        path = 2
    else:
        assert_never(location)
    print(path)
"#,
);

testcase!(
    test_initialize_on_usage,
    r#"
def test1(cond: bool) -> None:
    if cond:
        x: int
    else:
        x = 1
    print(x)  # E: `x` may be uninitialized
    print(x)

def test2(cond: bool) -> None:
    x: int
    if cond:
        print(x)  # E: `x` is uninitialized
    else:
        print(x)  # E: `x` is uninitialized
    print(x)

def test3(cond: bool) -> None:
    if cond:
        x: int
        print(x)  # E: `x` is uninitialized
    else:
        x = 1
    print(x)

def test4(cond: bool) -> None:
    x: int
    if cond:
        print(x)  # E: `x` is uninitialized
    else:
        x = 1
    print(x)
"#,
);

testcase!(
    test_local_defined_by_mutation_no_shadowing,
    r#"
def f() -> None:
    x += 1  # E: `x` is uninitialized
    del y  # E: `y` is uninitialized
"#,
);

testcase!(
    test_local_defined_by_mutation_with_shadowing,
    r#"
x: int = 0
y: int = 0
def f() -> None:
    x += 1  # E: `x` is uninitialized
    del y  # E: `y` is uninitialized
"#,
);

testcase!(
    test_comprehension_shadows_variable,
    r#"
from typing import assert_type
x: list[int] = [1, 2, 3]
y = [x for x in x]
assert_type(y, list[int])
"#,
);

testcase!(
    test_walrus_behaviors,
    r#"
from typing import assert_type

def f(arg: int) -> None:
    x = (y := arg)
    assert_type(y, int)
    w = [z for x in [arg, arg] if (z := x) > 1]
    assert_type(z, int)
    assert_type(w, list[int])
    lambd = lambda x: (z2 := x) + 1
    z2  # E: Could not find name `z2`
"#,
);

testcase!(
    test_walrus_in_comprehension_outer_scope,
    r#"
from typing import assert_type

def f() -> None:
    var = 33
    my_list = [var := str("some_str") for _ in [123]]
    assert_type(var, str)
    assert_type(my_list, list[str])

def g(xs: list[str]) -> None:
    last = ""
    results = [last := x for x in xs]
    assert_type(last, str)
    assert_type(results, list[str])

def h(matrix: list[list[int]]) -> None:
    result = [[y := x for x in row] for row in matrix]
    assert_type(y, int)
"#,
);

testcase!(
    test_forward_reference_ok,
    r#"
def foo():
    x = y

y = 42
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/246
testcase!(
    test_declare_after_write_no_error,
    r#"
def foo():
    x = 42
    x: int
    y = x

def bar():
    x = 42
    x: int = -x
    y = x
"#,
);

testcase!(
    test_exception_not_in_scope,
    r#"
def try_except():
    try:
        1 / 0 # E: Cannot divide by zero
    except Exception as e1:
        pass

    e1 # E: `e1` is uninitialized

def try_except_finally():
    try:
        1 / 0 # E: Cannot divide by zero
    except Exception as e2:
        pass
    finally:
        e2 # E: `e2` is uninitialized

    e2 # E: `e2` is uninitialized

def try_except_twice():
    try:
        1 / 0 # E: Cannot divide by zero
    except OSError as e3:
        pass
    except Exception:
        e3 # E: `e3` is uninitialized

    e3 # E: `e3` may be uninitialized

def try_except_multiple_finally():
    try:
        1 / 0 # E: Cannot divide by zero
    except OSError as e4:
        pass
    except Exception:
        pass
    except OSError as e5:  # E: This `except` clause is unreachable, because an earlier clause already catches `OSError`
        e4 # E: `e4` is uninitialized
    finally:
        e4 # E: `e4` may be uninitialized
        e5 # E: `e5` is uninitialized

    e4 # E: `e4` may be uninitialized
    e5 # E: `e5` is uninitialized

def try_except_else():
    try:
        1 / 0 # E: Cannot divide by zero
    except OSError as e6:
        pass
    except Exception:
        pass
    else:
        e6 # E: `e6` is uninitialized

    e6 # E: `e6` may be uninitialized

def try_except_else_finally():
    try:
        1 / 0 # E: Cannot divide by zero
    except OSError as e7:
        pass
    except Exception:
        pass
    else:
        e7 # E: `e7` is uninitialized
    finally:
        e7 # E: `e7` may be uninitialized

    e7 # E: `e7` may be uninitialized
"#,
);

// Python deletes the name an `except ... as e` clause binds however control leaves the clause,
// so the code that a `return`, a `raise`, a `break` or a `continue` in the clause reaches sees
// `e` unset. A `finally` body inside the clause runs before the deletion.
testcase!(
    test_exception_name_is_deleted_however_its_clause_is_left,
    r#"
def may_fail() -> None: ...
def log(error: Exception) -> None: ...

def return_through_finally(flag: bool) -> None:
    try:
        may_fail()
    except Exception as e:
        if flag:
            return
        log(e)
    finally:
        print(e)  # E: `e` is uninitialized

def raise_through_finally() -> None:
    try:
        may_fail()
    except Exception as e:
        raise RuntimeError(e)
    finally:
        print(e)  # E: `e` is uninitialized

def break_out_of_loop(items: list[int]) -> None:
    for _ in items:
        try:
            may_fail()
        except Exception as e:
            break
    print(e)  # E: `e` is uninitialized

def continue_in_loop(items: list[int]) -> None:
    for _ in items:
        try:
            may_fail()
        except Exception as e:
            continue
    print(e)  # E: `e` is uninitialized

def finally_in_clause(flag: bool) -> None:
    try:
        may_fail()
    except Exception as e:
        try:
            if flag:
                return
        finally:
            print(e)
    finally:
        print(e)  # E: `e` is uninitialized
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/959
testcase!(
    test_lambda_captures_narrowed_variable,
    r#"
class A:
    shape: int = 0

def check[T](new: T, old: T) -> None:
    if isinstance(new, A):
        assert isinstance(old, A)
        lambda: old.shape
"#,
);

testcase!(
    test_dunder_all_mutated_without_def,
    r#"
__all__ += []  # E: `__all__` is uninitialized
"#,
);

testcase!(
    test_dunder_all_duplicate_augassign,
    r#"
__all__ += ["A"]  # E: `__all__` is uninitialized  # E: Name `A` is listed in `__all__` but is not defined in the module
__all__ += ["A"]  # E: Name `A` is listed in `__all__` but is not defined in the module
"#,
);

testcase!(
    test_aug_assign_lookup_inconsistencies,
    r#"
from typing import assert_type, Any
def f():
    assert_type(x, Any)  # E: `x` is uninitialized
    x += 5
    assert_type(x, Any)
"#,
);

testcase!(
    test_del_defines_a_local,
    r#"
from typing import Any, assert_type
x = 5
def f():
    assert_type(y, Any)  # E: `y` is uninitialized
    assert_type(x, Any)  # E: `x` is uninitialized
    del y
    del x
f()
"#,
);

testcase!(
    test_parameter_is_only_deleted_by_body,
    r#"
def fun(arg):
    def inner():
        arg  # The capture here makes sure we don't panic on a bad key lookup
    del arg
    return inner
    "#,
);

testcase!(
    test_parameter_is_declared_as_mutable_capture,
    r#"
x = 42
def fun(x):
    def inner():
        x  # The capture here makes sure we don't panic on a bad key lookup
    global x  # E: `x` was assigned in the current scope before the global declaration
    return inner
    "#,
);

testcase!(
    test_type_statement_scope,
    r#"
from typing import assert_type
class A: pass
type X[A] = list[A]
assert_type(A, type[A])
    "#,
);

// This does come up in practice - see https://github.com/pyrefly-org/pyrefly/issues/1146
testcase!(
    test_class_scope_annotation_shadows_global,
    r#"
class A: pass
class B:
    # This sets `A` in `__annotations__`, but because class scopes are dynamic,
    # `A` still refers to the global.
    A: A
    x: A = A()
class C:
    # The use of `del` is more of an edge case, but our implementation has to
    # define the behavior and we should test it. It behaves the same.
    A = A()
    del A
    y: A = A()
"#,
);

testcase!(
    test_class_scope_annotation_shadows_function,
    r#"
class D:
    def int(self) -> None:
        ...
    y: int = 0  # E: Expected a type form
"#,
);

// Nested scopes - except for parameter scopes - cannot see a containing class
// body. This applies not only to methods but also other scopes like lambda, inner
// class bodies, and comprehensions. See https://github.com/pyrefly-org/pyrefly/issues/264
testcase!(
    test_class_scope_lookups_when_skip,
    r#"
from typing import assert_type, Literal
x = 'string'
class A:
    x = 42
    def f(self):
        assert_type(x, str)
    lambda_f = lambda: assert_type(x, str)
    class B:
        assert_type(x, Literal['string'])
    [assert_type(x, Literal['string']) for _ in range(1)]
"#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/1073 and
// https://github.com/pyrefly-org/pyrefly/issues/1074
testcase!(
    test_class_scope_lookups_when_permitted,
    r#"
# There are some cases where we want to be sure class body lookup is permitted:
# - Comprehension iterators are evaluated in the parent scope, not the comprehension
#   scope, so it is legal to use class body vars.
# - Method parameters are defined in a scope that *can* see the class body,
#   so parameter defaults may use class body vars.
class C:
    X = "X"
    x_chars = [char for char in X]
    def __init__(self, x: str = X):
        self.x = x
    "#,
);

// A method body cannot see a class-body name, even one that its signature mentions.
testcase!(
    test_class_scope_name_in_signature_is_not_visible_in_body,
    r#"
from typing import TypeVar
class A:
    import collections
    def f(self, x: collections.OrderedDict) -> None:
        collections  # E: Could not find name `collections`
class B:
    T = TypeVar("T")
    def f(self, x: T) -> T:
        T  # E: Could not find name `T`
        return x
    "#,
);

testcase!(
    test_class_scope_edge_cases,
    r#"
from typing import assert_type, Any

# The leftmost iterator of a comprehension evaluates in the parent scope, but
# other iterators evaluate in the comprehension scope. This behavior is only really
# evident in class bodies - this test checks that we get it exactly right.
class A:
    xs = [1, 2, 3]
    ys = [(a, b) for a in xs for b in ["a", "b"]]
    zs = [(a, b) for a in ["a", "b"] for b in xs]  # E: Could not find name `xs`
assert_type(A.ys, list[tuple[int, str]])
assert_type(A.zs, list[tuple[str, Any]])

# The visibility rules should cover all elements of the class scope (at one point
# implementation detatils made it depend on the flow style, so that we only
# caught cases involving assignment but not other kinds of definitions).
class B:
    @staticmethod
    def f(): pass
    cb = lambda _: f()  # E: Could not find name `f`

# The visibility rules should understand scope layering - an annotation scope
# can only see the containing class body, not any class body further up the scope stack
class C:
    x = 5
    class Inner:
        def g(self, z = x):  # E: Could not find name `x`
            pass
    "#,
);

testcase!(
    test_global_in_inner_function,
    r#"
from typing import assert_type

x: int = 1

def outer():
    x: str = ""

    def inner():
        global x
        assert_type(x, int)
    "#,
);

testcase!(
    test_global_with_same_name_as_local,
    r#"
from typing import assert_type, Literal

x = 42

def f():
    global x
    assert_type(x, Literal[42])
    x = "foo"
    "#,
);

testcase!(
    test_captured_var_in_nested_function_with_flow_merge,
    r#"
def test_annotated():
    x: dict[int, int]
    x = {}
    def nested(a: int, bs: list[int]):
        if not x[0]:
            return None
        for b in bs:
            break
        return x
def test_unannotated():
    x = {}
    def nested(a: int, bs: list[int]):
        if not x[0]:
            return None
        for b in bs:
            break
        return x
def test_walrus():
    x = {}
    def nested(a: int, bs: list[int]):
        if not (y := x)[0]:
            return None
        for b in bs:
            break
        return (z := x)
"#,
);

testcase!(
    test_captured_var_pins_outer,
    r#"
from typing import assert_type, Any

def test():
    x = []
    def nested():
        x.append(1)
    x.append("")  # E: Argument `Literal['']` is not assignable to parameter `object` with type `int` in function `list.append`

def test2():
    x = []
    def nested():
        x.append(1)
    assert_type(x[0], int)
"#,
);

testcase!(
    test_captured_var_narrow,
    r#"
from typing import assert_type
def test():
    x: int | None = 1
    def nested() -> int:
        if x is not None:
            assert_type(x, int)
            return x
        else:
            assert_type(x, None)
            return 0
"#,
);

testcase!(
    test_no_capture_class_var,
    r#"
# We should not capture variables from the class body
from typing import assert_type
x: int
class C:
    x: str
    def test(self):
        assert_type(x, int)
"#,
);

testcase!(
    test_captured_var_no_uninitialized_error,
    r#"
# If a variable is captured from outside, we should not give an error that it's uninitialized, even if it is not
def test():
    x: int
    def nested() -> int:
        return x
"#,
);

testcase!(
    test_capture_var_preserves_import_flow_style,
    r#"
from typing import assert_type
x: object = 1
def test(y: object):
    while True:
        z: object = 1
        if hasattr(x, "foo"):
            x.foo
        if hasattr(y, "foo"):
            y.foo
        if hasattr(z, "foo"):
            z.foo
"#,
);

// #1804: is not None guard, not reassigned
testcase!(
    test_narrow_capture_is_not_none,
    r#"
from typing_extensions import assert_type
def f(x: int | None) -> None:
    if x is not None:
        assert_type(x, int)
        def g() -> int:
            assert_type(x, int)
            return x + 1
        g()
"#,
);

// A nested function that reads a name only inside a lambda, a comprehension or an `except` type
// sees the same narrowed value as a direct read.
testcase!(
    test_narrow_capture_read_in_nested_scope_or_except_type,
    r#"
from typing import Callable
from typing_extensions import assert_type
def f(x: int | None, e: type[Exception] | None) -> None:
    if x is not None and e is not None:
        def by_lambda() -> None:
            g = lambda: assert_type(x, int)
        def by_list(ys: list[str]) -> None:
            [assert_type(x, int) for y in ys]
        def by_set(ys: list[str]) -> None:
            {assert_type(x, int) for y in ys}
        def by_dict(ys: list[str]) -> None:
            {y: assert_type(x, int) for y in ys}
        def by_generator(ys: list[str]) -> None:
            list(assert_type(x, int) for y in ys)
        def by_except() -> None:
            try:
                pass
            except assert_type(e, type[Exception]):
                pass
        def shadowed(ys: list[str]) -> None:
            g: Callable[[str], str] = lambda x: assert_type(x, str)
            [assert_type(x, str) for x in ys]
"#,
);

// A nested function that reads a name only in a later test of an `if` statement, in a `case`
// guard or in an augmented assignment's target sees the same narrowed value as a direct read.
testcase!(
    test_narrow_capture_read_in_later_test_guard_or_augmented_target,
    r#"
from typing_extensions import assert_type
def f(x: int | None) -> None:
    if x is not None:
        def by_later_test(flag: bool) -> None:
            if flag:
                pass
            elif assert_type(x, int):
                pass
        def by_guard(subject: object) -> None:
            match subject:
                case str() if assert_type(x, int):
                    pass
        def by_augmented_target(items: dict[int, int]) -> None:
            items[assert_type(x, int)] += 1
"#,
);

// A nested function that reads a name only in the default of a function it defines, or in a
// keyword of a class it defines, reads it where it defines them, and sees the same narrowed value
// as a direct read.
testcase!(
    test_narrow_capture_read_in_default_or_class_keyword,
    r#"
from typing_extensions import assert_type
class Meta(type): ...
def f(x: int | None, m: type[Meta] | None) -> None:
    if x is not None and m is not None:
        def by_default() -> None:
            def g(a: int = assert_type(x, int)) -> None: ...
        def by_class_keyword() -> None:
            class C(metaclass=assert_type(m, type[Meta])): ...
"#,
);

// #1804: x is reassigned so the narrow does NOT propagate
testcase!(
    test_narrow_capture_reassigned_after,
    r#"
def f_reassigned(x: int | None) -> None:
    if x is not None:
        def g() -> int:
            return x + 1  # E: `+` is not supported between `None` and `Literal[1]`
        x = None
        g()
"#,
);

// #2394: Callable | None narrowing in nested scope
testcase!(
    test_narrow_capture_callable,
    r#"
from typing import Callable
from typing_extensions import assert_type
def process(key: Callable[[str], str] | None) -> None:
    if key is not None:
        assert_type(key, Callable[[str], str])
        def inner() -> str:
            assert_type(key, Callable[[str], str])
            return key("value")
        inner()
"#,
);

// #2513: Early-return guard
testcase!(
    test_narrow_capture_early_return,
    r#"
from typing_extensions import assert_type
def process_name(name: str) -> None: ...
def handle_request(name: str | None, use_callback: bool) -> None:
    if name is None:
        return
    assert_type(name, str)
    def callback() -> None:
        assert_type(name, str)
        process_name(name)
    if use_callback:
        callback()
"#,
);

// #919: isinstance narrowing in nested function
testcase!(
    test_narrow_capture_isinstance,
    r#"
from typing_extensions import assert_type
class A:
    def foo(self) -> None: pass
def get_a() -> object:
    return A()
def bar() -> None:
    a: object = get_a()
    assert isinstance(a, A)
    assert_type(a, A)
    a.foo()
    def foobar() -> None:
        assert_type(a, A)
        a.foo()
"#,
);

// #768: assert is not None after loop (needs last_range check)
testcase!(
    test_narrow_capture_assert_after_loop,
    r#"
from typing_extensions import assert_type
def f(rows: list[int]) -> int:
    table_start: int | None = None
    for r in rows:
        if table_start is None:
            table_start = r
    assert table_start is not None
    assert_type(table_start, int)
    def inner() -> int:
        assert_type(table_start, int)
        return table_start - 1
    return inner()
"#,
);

// #2739: reassignment before nested function definition should preserve the reassigned type
testcase!(
    test_narrow_capture_reassigned_before_nested_def,
    r#"
from typing import Callable
from typing_extensions import assert_type

class Connection:
    def __init__(self, host: str) -> None:
        self.host = host

    def clone(self) -> "Connection":
        return Connection(self.host)

def get_connection() -> Connection | None:
    return Connection("localhost")

def make_query_func() -> Callable[[], str]:
    conn = get_connection()
    assert conn is not None
    conn = conn.clone()
    assert_type(conn, Connection)

    def query() -> str:
        assert_type(conn, Connection)
        return conn.host

    return query
"#,
);

// #2408: isinstance narrowing with derived variable
testcase!(
    test_narrow_capture_isinstance_derived,
    r#"
import copy
from typing_extensions import assert_type
def run(code: str | bytes) -> None:
    if isinstance(code, str):
        string = copy.copy(code)
        assert_type(code, str)
        assert_type(string, str)
        def run_code1() -> None:
            assert_type(code, str)
            exec(code)
        def run_code2() -> None:
            assert_type(string, str)
            exec(string)
"#,
);

// #765: Lambda captures already see outer narrows
testcase!(
    test_narrow_capture_lambda,
    r#"
from typing import Callable
from typing_extensions import assert_type
def foo(obj: str | None) -> Callable[[], str]:
    if obj is None:
        return lambda: "default"
    assert_type(obj, str)
    return lambda: obj + "bar"
"#,
);

// #1800: Final variable narrowing at module level
testcase!(
    test_narrow_capture_final_module_level,
    r#"
from typing import Final
from typing_extensions import assert_type
param: Final[str | None] = ""
if param is None:
    raise ValueError()
assert_type(param, str)
def foo() -> None:
    assert_type(param, str)
"#,
);

// #40: Walrus operator narrowing in nested function
testcase!(
    test_narrow_capture_walrus,
    r#"
from typing import Callable
from typing_extensions import assert_type
class Foo:
    _window_function: Callable[[str], int] | None
    def foo(self) -> None:
        if (window_function := self._window_function):
            assert_type(window_function, Callable[[str], int])
            def bar() -> None:
                assert_type(window_function, Callable[[str], int])
                window_function("foo")
            bar()
"#,
);

// Adapted from https://github.com/pypa/pip/blob/main/src/pip/_vendor/pygments/console.py
testcase!(
    test_narrow_capture_regression_1,
    r#"
esc = "\x1b["
codes = {}
codes[""] = ""
codes["bold"] = esc + "01m"
codes["white"] = codes["bold"]

def ansiformat(attr, text):
    result = []
    if attr[:1] == attr[-1:] == '*':
        result.append(codes['bold'])
        attr = attr[1:-1]
    result.append(codes[attr])
    result.append(text) # false positive: str not assignable to LiteralString
    result.append(codes['reset'])
    return ''.join(result)
"#,
);

// Adapted from https://github.com/home-assistant/core/blob/dev/homeassistant/components/plex/server.py
testcase!(
    test_narrow_capture_control_flow_narrow,
    r#"
from typing import Literal, assert_type
def test_1(cond: bool, x: int):
    active_session = x if cond else None
    if not active_session:
        return
    def update_with_new_media():
        assert_type(active_session, int)
def test_2(cond: bool):
    active_session: int | None = 1 if cond else None
    if not active_session:
        return
    def update_with_new_media():
        assert_type(active_session, int)
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/2930
testcase!(
    test_del_in_dead_code_makes_local,
    r#"
x = 1

def f():
    # Even though the del is in unreachable code, Python's compiler
    # still marks x as local in f's scope.
    print(x)  # E: `x` is uninitialized
    if False:
        del x  # E: This code is unreachable
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/4318
testcase!(
    test_conditionally_defined_class_member,
    TestEnv::new().enable_possibly_uninitialized_attribute_error(),
    r#"
from typing import Any, Never

def coin() -> bool:
    return True

def stop() -> Never:
    raise Exception()

class Config:
    name: str = "default"
    if coin():
        debug = True  # E: Attribute `debug` may be uninitialized

class Complete:
    if coin():
        value = 1
    else:
        value = 2

class Child(Config):
    pass

class Instance:
    def __init__(self) -> None:
        if coin():
            self.complete = 1
        else:
            self.complete = 2
        if coin():
            self.partial = 1  # E: Attribute `partial` may be uninitialized

class DynamicInstance:
    if coin():
        class_value = 1  # E: Attribute `class_value` may be uninitialized

    def __getattr__(self, name: str) -> Any: ...

    def __init__(self) -> None:
        if coin():
            self.value = 1

class CompleteWithReturn:
    def __init__(self) -> None:
        if coin():
            self.value = 1
            return
        self.value = 2

class PartialWithReturn:
    def __init__(self) -> None:
        if coin():
            return
        self.value = 1  # E: Attribute `value` may be uninitialized

class BareAnnotation:
    def __init__(self) -> None:
        self.value: int  # E: Attribute `value` may be uninitialized

class CompleteWithNever:
    def __init__(self) -> None:
        if coin():
            self.value = 1
        else:
            stop()

Config.name
Config.debug
Config().debug
Child.debug
Child().debug
Complete.value
Instance().complete
Instance().partial
CompleteWithReturn().value
PartialWithReturn().value
BareAnnotation().value
CompleteWithNever().value
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/3398
testcase!(
    test_walrus_in_comprehension_reads_enclosing_scope_param,
    r#"
def demo(text: str) -> None:
    [text := text.replace(s, f"\\{s}") for s in "&#" if s in text]
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/3670
testcase!(
    test_walrus_in_comprehension_read_before_write_multiple_defs,
    r#"
def f(xs: list[int]) -> None:
    [(c := 1) for _ in xs if c]  # E: `c` is uninitialized
    [(c := "") for _ in xs]
"#,
);

testcase!(
    test_walrus_in_comprehension_multiple_defs_read_from_nested_function,
    r#"
from typing import assert_type
xs = [1]
[(c := 1) for _ in xs]
[(c := "") for _ in xs]
def g() -> None:
    assert_type(c, int | str)
"#,
);

testcase!(
    test_walrus_in_comprehension_inside_lambda,
    r#"
xs = [1]
f = lambda: [(c := 1) for _ in xs]
"#,
);

// Walrus target read on the RHS should not resolve through a class scope.
// Python raises UnboundLocalError here because comprehensions can't see class
// scopes; we should not silently resolve `text` to the class's `str`.
testcase!(
    test_walrus_in_comprehension_skips_class_scope,
    r#"
class C:
    text: str = "hello"
    def method(self) -> None:
        result = [text := text.replace("a", "b") for _ in [1]]  # E: `text` is uninitialized
"#,
);

// A `global`/`nonlocal` name assigned and then annotated in a class body leaves
// a class field whose declaration lives in another scope, so it has no
// annotation of its own to describe it with.
testcase!(
    test_annotated_global_in_class_body,
    r#"
x = 1
class C:
    global x
    (x := 1)
    x: int
"#,
);

testcase!(
    test_annotated_nonlocal_in_class_body,
    r#"
def f():
    y = 1
    class C:
        nonlocal y
        (y := 1)
        y: int
"#,
);

testcase!(
    test_circular_ref_is_illegal,
    r#"
class A:
    str: "str" = ""  # E: Circular reference to `str` in annotation
    "#,
);

testcase!(
    test_indirect_circular_ref_is_illegal,
    r#"
x: "y" = 1  # E: Circular reference to `y` in annotation
y: "x" = 2  # E: Circular reference to `x` in annotation
    "#,
);

testcase!(
    test_circular_ref_through_loop,
    r#"
y = 0
for _ in range(3):
    y: "x" = 1  # E: Circular reference to `x` in annotation
x: "y" = 2  # E: Circular reference to `y` in annotation
    "#,
);

testcase!(
    test_circular_ref_through_narrow,
    r#"
y: "x" = 1  # E: Circular reference to `x` in annotation
if isinstance(y, int):
    pass
else:
    def y() -> None: ...
x: y = 2  # E: Circular reference to `y` in annotation  # E: Expected a type form, got instance of `(() -> None) | int`
    "#,
);

testcase!(
    test_circular_ref_through_function,
    r#"
from __future__ import annotations
def A() -> A: ...  # E: Expected a type form, got instance of `() -> Unknown`
    "#,
);

testcase!(
    test_circular_ref_through_property,
    r#"
from __future__ import annotations
class A:
    x: type[int]
class B:
    @property
    def A(self) -> A.x: ...  # E: Expected a type form, got class attribute `A`
    "#,
);

testcase!(
    test_forward_reference_to_shadowing_method,
    r#"
from typing import assert_type
class A:
    x: "int"  # E: Expected a type form, got class attribute `int` of type `(self: Self@A) -> None`\n  Note: falling back to `builtins.int` from an enclosing scope
    def int(self) -> None: ...
assert_type(A().x, int)
    "#,
);

// A method body cannot see the class scope, even when the method's postponed annotations can.
testcase!(
    test_method_body_ignores_class_scope_name_in_own_annotation,
    r#"
from __future__ import annotations
class C:
    def list(self) -> list[str]:  # E: falling back to `builtins.list` from an enclosing scope
        return list({"a": 1}.keys())
    "#,
);

testcase!(
    test_method_body_ignores_class_scope_name_in_annotations,
    r#"
from __future__ import annotations
from typing import assert_type
class C:
    def f(self, x: str, y: object) -> None:  # E: falling back to `builtins.str` from an enclosing scope
        if isinstance(y, str):
            assert_type(y, str)
        assert_type(str(1), str)
    str = 1
    "#,
);

testcase!(
    test_class_scope_non_type_without_fallback,
    r#"
from __future__ import annotations
class C:
    def f(self) -> g: ...  # E: Expected a type form, got instance of `(self: Self@C) -> None`
    def g(self) -> None: ...
    "#,
);

testcase!(
    test_class_scope_module_is_not_replaced_by_fallback,
    r#"
from __future__ import annotations
import collections.abc as abc
class C:
    def f(self) -> abc.Any: ...
    import typing as abc
    "#,
);

testcase!(
    bug = "`ns.T` should resolve to `C.ns.T`, which is `str`, without an error",
    test_class_scope_fallback_for_attribute_base,
    r#"
from __future__ import annotations
from typing import assert_type, TypeAlias
class Namespace1:
    T: TypeAlias = int
ns = Namespace1()
class Namespace2:
    T: TypeAlias = str
class C:
    x: ns.T  # E: Expected a type form, got class attribute `ns` of type `Namespace2`
    ns = Namespace2()
assert_type(C.x, str)  # E: assert_type(int, str) failed
    "#,
);

// A type alias value is evaluated where it appears, even when annotations are postponed.
testcase!(
    test_alias_value_in_class_body_is_not_postponed,
    r#"
from __future__ import annotations
from typing import TypeAlias
class C:
    X: TypeAlias = Y  # E: Could not find name `Y`
    Y = int
    "#,
);

fn class_scope_in_stub_file_env() -> TestEnv {
    TestEnv::one_with_path(
        "foo",
        "foo.pyi",
        r#"
class A:
    x: type[int]  # E: Expected a type form, got class attribute `type`
    def type(self) -> int: ...
    "#,
    )
}

// See `class_scope_in_stub_file_env` - test checks `foo.pyi` for expected error
testcase!(
    test_class_scope_in_stub_file,
    class_scope_in_stub_file_env(),
    "import foo",
);

// CPython checks `global` and `nonlocal` using lexical scopes, even in code
// Pyrefly prunes. This test records the current gaps. We defer adding that
// analysis until a user reports a bug that needs it.
testcase!(
    bug = "Pruning hides lexical capture information",
    test_lexical_captures_in_pruned_code,
    r#"
import sys

x = 0
module_name = 0

# Directive order, including reads that belong to a different scope.
def directive_order():
    x = 0
    if sys.version_info < (3, 0):
        def read_before_global():
            print(x)
            global x
        def read_before_nonlocal():
            print(x)
            nonlocal x
        def conflicting_directives():
            global x
            nonlocal x
        def reverse_conflict():
            nonlocal x
            global x
        def after_read():
            global x
            print(x)
            global x
        def unrelated_scope():
            def inner():
                global x
            nonlocal x
        def comprehension_scope():
            [x for _ in ()]
            global x
        def comprehension_first_iterable():
            [item for item in x]
            global x

# Assignments and declarations can be pruned independently.
def assignments_before_directives():
    y = 0
    def global_after_dead_assignment():
        if False:
            x = 1  # E: This code is unreachable
        global x
    def nonlocal_after_dead_assignment():
        if False:
            y = 1  # E: This code is unreachable
        nonlocal y
    if False:
        def entirely_dead():  # E: This code is unreachable
            x = 1
            global x
    def dead_declaration():
        x = 1
        while False:
            global x  # E: This code is unreachable  # E: `x` was assigned in the current scope before the global declaration

# A pruned declaration can lack a valid enclosing target.
def missing_nonlocal_targets():
    if False:
        def missing():  # E: This code is unreachable
            nonlocal absent
        def module_only():
            nonlocal module_name
        class C:
            class_name = 0
            def class_only(self):
                nonlocal class_name
    def inner():
        if False:
            nonlocal absent  # E: This code is unreachable  # E: Could not find name `absent`

# A pruned binding can still satisfy a nonlocal declaration in CPython.
def pruned_nonlocal_target():
    if False:
        value = 1  # E: This code is unreachable
    def inner():
        nonlocal value

# Valid captures remain valid, including in pruned code.
def valid_captures(value):
    class C:
        value = 1
        def method(self):
            nonlocal value
    def inner():
        nonlocal value
        value = 2
    def global_assignment():
        global x
        x = 1
    if False:
        def dead_valid():  # E: This code is unreachable
            nonlocal value
            global no_runtime_value
"#,
);

// The implicit alias check applies to a class-body name whenever the class-scope fallback does
// not report it.
testcase!(
    test_class_scope_implicit_alias_check_without_fallback,
    r#"
from __future__ import annotations
X = int
class C:
    x: X  # E: `X` is not a valid type alias
    X = int if True else str
    "#,
);

// Python decides a function's locals from every binding in its body, so a name that only an `if`
// suite this configuration rules out binds is still local: reading it raises instead of reading the
// enclosing scope's value.
testcase!(
    test_unreachable_binding_makes_local,
    r#"
import sys
from typing import TYPE_CHECKING, Literal, assert_type

def outer() -> None:
    x = 1
    def if_false() -> None:
        print(x)  # E: `x` is uninitialized
        if False:
            x = 2  # E: This code is unreachable
    def version_guard() -> None:
        print(x)  # E: `x` is uninitialized
        if sys.version_info < (3, 0):
            x = 3
    def else_of_true_guard() -> None:
        if sys.version_info >= (3, 0):
            pass
        else:
            x = 4
        print(x)  # E: `x` is uninitialized
    def after_return() -> None:
        print(x)  # E: `x` is uninitialized
        return
        x = 5  # E: This code is unreachable
    def no_binding() -> None:
        assert_type(x, Literal[1])
    def parameter(x: str) -> None:
        if False:
            x = 6  # E: This code is unreachable
        assert_type(x, str)
    def reachable_binding() -> None:
        if False:
            x = 7  # E: This code is unreachable
        x = 8
        assert_type(x, Literal[8])
    # `TYPE_CHECKING` is false at runtime, so the suites it rules out run there, unless a suite
    # that never runs encloses them.
    def runtime_only() -> None:
        if not TYPE_CHECKING:
            x = 9
        assert_type(x, Literal[1])
    def type_checking_else() -> None:
        if TYPE_CHECKING:
            pass
        else:
            x = 10
        assert_type(x, Literal[1])
    # A nested scope's read of such a local raises too, since nothing ever binds it, as in the
    # idiom `if False: cell = None` followed by `(lambda: cell).__closure__`.
    def closure() -> None:
        if False:
            x = 11  # E: This code is unreachable
        def inner() -> None:
            print(x)  # E: `x` is uninitialized
        print(lambda: x)  # E: `x` is uninitialized
    # A nested function that declares it `nonlocal` and binds it may give it a value.
    def nonlocal_writer() -> None:
        if False:
            x = 12  # E: This code is unreachable
        def writer() -> None:
            nonlocal x
            x = 13
        def reader() -> None:
            print(x)
    def nonlocal_without_binding() -> None:
        if False:
            x = 14  # E: This code is unreachable
        def declares() -> None:
            nonlocal x
            print(x)  # E: `x` is uninitialized
        def reader() -> None:
            print(x)  # E: `x` is uninitialized
    def nonlocal_read_then_write() -> None:
        if False:
            x = 15  # E: This code is unreachable
        def declares() -> None:
            nonlocal x
            print(x)
            x = 16
        def reader() -> None:
            print(x)
"#,
);

// Whether a name is local, and whether anything ever binds it, follows nested suites and scopes.
testcase!(
    test_unreachable_binding_nested,
    r#"
from typing import TYPE_CHECKING

def outer() -> None:
    x = 1
    # A suite inside one that never runs never runs either, whatever its test reads.
    def type_checking_in_if_false() -> None:
        if False:
            if TYPE_CHECKING:  # E: This code is unreachable
                pass
            else:
                x = 2
        print(x)  # E: `x` is uninitialized
    def if_false_in_runtime_only() -> None:
        if not TYPE_CHECKING:
            if False:
                x = 3
        print(x)  # E: `x` is uninitialized
    def runtime_only_in_if_false() -> None:
        if False:
            if not TYPE_CHECKING:  # E: This code is unreachable
                x = 4
        print(x)  # E: `x` is uninitialized
    # A `nonlocal` declaration refers to the nearest enclosing function that has the name as a
    # local, so a deeper scope's write gives a value to an intermediate function's local.
    def deeper_write_to_intermediate_local() -> None:
        if False:
            x = 4  # E: This code is unreachable
        def middle() -> None:
            x = 5
            def inner() -> None:
                nonlocal x
                x = 6
        def reader() -> None:
            print(x)  # E: `x` is uninitialized
    # A local that only a ruled-out binding creates counts when resolving a `nonlocal` declaration.
    def deeper_write_to_intermediate_ruled_out_local() -> None:
        if False:
            x = 18  # E: This code is unreachable
        def middle() -> None:
            if False:
                x = 19  # E: This code is unreachable
            def inner() -> None:
                nonlocal x
                x = 20
            def middle_reader() -> None:
                print(x)
        def reader() -> None:
            print(x)  # E: `x` is uninitialized
    def deeper_write_past_intermediate() -> None:
        if False:
            x = 21  # E: This code is unreachable
        def middle() -> None:
            def inner() -> None:
                nonlocal x
                x = 22
        def reader() -> None:
            print(x)
    def chained_write_to_intermediate_ruled_out_local() -> None:
        if False:
            x = 23  # E: This code is unreachable
        def middle() -> None:
            if False:
                x = 24  # E: This code is unreachable
            def inner() -> None:
                nonlocal x
                def innermost() -> None:
                    nonlocal x
                    x = 25
            def middle_reader() -> None:
                print(x)
        def reader() -> None:
            print(x)  # E: `x` is uninitialized
    # A `nonlocal` declaration in a ruled-out suite applies to the whole body.
    def ruled_out_nonlocal_writer() -> None:
        if False:
            x = 26  # E: This code is unreachable
        def writer() -> None:
            if False:
                nonlocal x  # E: This code is unreachable
            x = 27
        def reader() -> None:
            print(x)
    def ruled_out_nonlocal_without_write() -> None:
        if False:
            x = 28  # E: This code is unreachable
        def writer() -> None:
            if False:
                nonlocal x  # E: This code is unreachable
                x = 29
        def reader() -> None:
            print(x)  # E: `x` is uninitialized
    def deeper_write_to_intermediate_parameter() -> None:
        if False:
            x = 7  # E: This code is unreachable
        def middle(x: int) -> None:
            def inner() -> None:
                nonlocal x
                x = 8
        def reader() -> None:
            print(x)  # E: `x` is uninitialized
    def deeper_write_through_nonlocal() -> None:
        if False:
            x = 9  # E: This code is unreachable
        def middle() -> None:
            nonlocal x
            def inner() -> None:
                nonlocal x
                x = 10
        def reader() -> None:
            print(x)
    def deeper_write_through_class() -> None:
        if False:
            x = 11  # E: This code is unreachable
        class Foo:
            x = 12
            def method(self) -> None:
                nonlocal x
                x = 13
        def reader() -> None:
            print(x)
    def chained_nonlocal_read() -> None:
        if False:
            x = 14  # E: This code is unreachable
        def middle() -> None:
            nonlocal x
            def inner() -> None:
                nonlocal x
                print(x)  # E: `x` is uninitialized
    # A read from a scope nested in a function that declares the name `nonlocal` refers to the
    # same local.
    def read_under_nonlocal() -> None:
        if False:
            x = 15  # E: This code is unreachable
        def middle() -> None:
            nonlocal x
            def inner() -> None:
                print(x)  # E: `x` is uninitialized
                def innermost() -> None:
                    print(x)  # E: `x` is uninitialized
    def read_under_nonlocal_writer() -> None:
        if False:
            x = 16  # E: This code is unreachable
        def middle() -> None:
            nonlocal x
            def inner() -> None:
                print(x)
            x = 17
"#,
);

// Only a function's locals come from every binding in its body: module and class bodies look names
// up as they run.
testcase!(
    test_unreachable_binding_module_and_class,
    r#"
from typing import Literal, assert_type

x = 1
if False:
    x = 2  # E: This code is unreachable
assert_type(x, Literal[1])

class Foo:
    y = 1
    if False:
        y = 2  # E: This code is unreachable
    assert_type(y, Literal[1])
"#,
);

// Python applies a `global` or `nonlocal` declaration to the whole body, even in a suite the
// configuration rules out, so a binding in another ruled-out suite does not make the name local.
testcase!(
    test_unreachable_binding_declared,
    TestEnv::new_with_platform(PythonPlatform::linux()),
    r#"
import sys
from typing import Literal, assert_type

x = 1

def declared_in_sibling() -> None:
    if sys.platform == "win32":
        global x
    elif sys.platform == "darwin":
        x = 2
    assert_type(x, Literal[1])

def declared_in_nested_suite() -> None:
    if sys.platform == "win32":
        if sys.version_info >= (3, 0):
            global x
    if sys.platform == "darwin":
        x = 3
    assert_type(x, Literal[1])

def declared_reachably() -> None:
    global x
    if sys.platform == "win32":
        x = 4
    print(x)

def not_declared() -> None:
    if sys.platform == "win32":
        x = 5
    print(x)  # E: `x` is uninitialized

def declared_nonlocal_in_nested_function() -> None:
    if sys.platform == "win32":
        x = 6
    def writer() -> None:
        if sys.platform == "win32":
            nonlocal x
        x = 7
    def reader() -> None:
        print(x)

def outer() -> None:
    y = "foo"
    def declared_nonlocal() -> None:
        if sys.platform == "win32":
            nonlocal y
        elif sys.platform == "darwin":
            y = "bar"
        assert_type(y, Literal["foo"])
"#,
);

// Python decides a body's scopes at compile time, so a `global` or `nonlocal` declaration in a suite
// that never runs applies to the whole body, as a reachable one does, and the same errors apply.
testcase!(
    test_ruled_out_declaration_applies,
    r#"
import sys
from typing import TYPE_CHECKING, Literal, assert_type

x = 1

def if_false() -> None:
    if False:
        global x  # E: This code is unreachable
    assert_type(x, Literal[1])
    x = 2

def version() -> None:
    if sys.version_info < (3, 0):
        global x
    assert_type(x, Literal[1])
    x = 2

def runtime_only() -> None:
    if not TYPE_CHECKING:
        global x
    assert_type(x, Literal[1])
    x = 2

def elif_suite(cond: bool) -> None:
    if cond:
        pass
    elif False:
        global x  # E: This code is unreachable
    x = 2

def after_chosen_suite() -> None:
    if sys.version_info >= (3, 0):
        pass
    elif sys.platform == "win32":
        global x
    else:
        global foo
    assert_type(x, Literal[1])
    x = 2
    foo = 3

def after_return() -> None:
    return
    global bar  # E: This code is unreachable
    bar = 4

def reads() -> None:
    assert_type(foo, int)
    assert_type(bar, int)

def bound_and_declared() -> None:
    if False:
        global x  # E: This code is unreachable
        x = 5
    assert_type(x, Literal[1])

def assigned_before() -> None:
    x = 6
    if False:
        global x  # E: This code is unreachable  # E: `x` was assigned in the current scope before the global declaration

def read_before() -> None:
    print(x)  # E: `x` is uninitialized
    if False:
        global x  # E: This code is unreachable  # E: `x` was assigned in the current scope before the global declaration

def outer() -> None:
    y = "foo"
    def inner() -> None:
        if False:
            nonlocal y  # E: This code is unreachable
        assert_type(y, Literal["foo"])
        y = "bar"
    def missing() -> None:
        if False:
            nonlocal baz  # E: This code is unreachable  # E: Could not find name `baz`

class Foo:
    if False:
        global x  # E: This code is unreachable
    x = 7

Foo.x  # E: Class `Foo` has no class attribute `x`

class Bar:
    x = 9
    if False:
        global x  # E: This code is unreachable  # E: `x` was assigned in the current scope before the global declaration

if False:
    global qux  # E: This code is unreachable
qux = 8
assert_type(qux, Literal[8])
if False:
    global qux  # E: This code is unreachable  # E: `qux` was assigned in the current scope before the global declaration
"#,
);

// A read that may find a name uninitialized counts the name as initialized from then on and
// A read in a class body skips the body's entry for a name that is unset there, and a read that
// finds the enclosing name possibly unset counts it as set with the enclosing value, which later
// reads in the body see. A read that finds the body's own entry keeps it.
testcase!(
    test_class_body_read_past_unset_name_sees_enclosing_value,
    r#"
import random
from typing import Literal, assert_type
if random.random() > 0.5:
    x = 1
    y = 1
class C:
    x = "a"
    del x
    print(x)  # E: `x` may be uninitialized
    assert_type(x, Literal[1])
    try:
        raise ValueError()
    except ValueError as y:
        pass
    print(y)  # E: `y` may be uninitialized
    assert_type(y, Literal[1])
    if random.random() > 0.5:
        z = "a"
    print(z)  # E: `z` may be uninitialized
    assert_type(z, Literal["a"])
"#,
);

// changes nothing else: the name keeps its value, its narrows, the narrows and writes of its
// attributes, and the facts about it.
testcase!(
    test_read_that_may_find_a_name_uninitialized_keeps_its_flow,
    r#"
from typing import Literal, assert_type

class A:
    a: int | None = None

def foo() -> None: ...
def flag() -> bool: ...

def keeps_narrow(c: bool, y: int | None) -> None:
    if c:
        x = y
        assert x is not None
    else:
        foo()
    assert_type(x, int)  # E: `x` may be uninitialized
    assert_type(x, int)

def keeps_attribute_narrow(c: bool) -> None:
    if c:
        x = A()
        x.a = 1
    else:
        foo()
    assert_type(x.a, Literal[1])  # E: `x` may be uninitialized
    assert_type(x.a, Literal[1])

def keeps_attribute_writes(c: bool, d: bool) -> None:
    if c:
        x = A()
        x.a = 1
    else:
        foo()
    print(x)  # E: `x` may be uninitialized
    if d:
        x.a = None
    assert_type(x.a, Literal[1] | None)

def keeps_loop_prior(c: bool, ys: list[int]) -> None:
    if c:
        n = 0
    else:
        foo()
    print(n)  # E: `n` may be uninitialized
    for y in ys:
        n += y
    assert_type(n, int)

def keeps_excluded_none_pair(c: bool, y: int | None, z: int | None) -> None:
    if c:
        x = y
    if x is None and z is None:  # E: `x` may be uninitialized
        return
    if x is None:
        assert_type(z, int)

def keeps_guarded_initialization(c: bool) -> None:
    if c:
        g = flag()
    if g:  # E: `g` may be uninitialized
        x = 1
    if g:
        print(x)
"#,
);

// A read that may find a name uninitialized keeps the name's narrows, so the narrows after it
// continue their chain, which keeps them all through its checkpoints.
#[test]
fn test_narrow_chain_continues_through_a_read_that_may_find_its_name_uninitialized()
-> anyhow::Result<()> {
    let narrows = "    assert x is not None\n".repeat(150);
    let contents = format!(
        r#"
from typing import assert_type
def f(c: bool, y: int | None) -> None:
    if c:
        x = y
        assert x is not None
    print(x)  # E: `x` may be uninitialized
{narrows}    assert_type(x, int)
"#
    );
    testcase_for_macro(TestEnv::new(), &contents, file!(), line!())
}
