/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::fmt::Write;

use ruff_text_size::Ranged;

use crate::binding::binding::Binding;
use crate::binding::binding::Key;
use crate::state::ide::find_definition_key_from;
use crate::state::require::Require;
use crate::test::util::TestEnv;
use crate::test::util::mk_multi_file_state;
use crate::testcase;

// Check that we're testing the sparse back edge: the other stores must still have their
// ordinary bindings, but only the final write of each field contributes to the loop head.
#[test]
fn test_loop_projects_only_last_write_per_field() {
    let code = format!(
        "class Foo:\n    a: int = 0\n    b: int = 0\ndef f(x: Foo, flag: bool) -> None:\n    x.a = 7\n    while flag:\n{}",
        "        x.a = 3\n        x.b = 4\n".repeat(100)
    );
    let (handles, state) = mk_multi_file_state(&[("main", &code)], Require::Exports, true);
    let answers = state.transaction().get_answers(&handles["main"]).unwrap();
    let bindings = answers.bindings();
    let mut stores = Vec::new();
    for idx in bindings.keys::<Key>() {
        if let Binding::AssignToAttribute(store) = bindings.get(idx) {
            stores.push(store.effect.is_some());
        }
    }
    assert_eq!(stores.len(), 201);
    assert!(stores[..199].iter().all(|effect| !effect));
    assert_eq!(stores[199..], [true, true]);
}

fn env_loop_field_projection_keeps_intermediate_writes() -> TestEnv {
    let code = format!(
        r#"
from typing import Literal, assert_type
class Foo:
    a: int = 0
    b: int = 0

def f(x: Foo, flag: bool) -> None:
    x.a = 7
    while flag:
        assert_type(x.a, Literal[3, 7])
        assert_type(x.b, int)
{}        x.a = 1
        x.b = x.a
        assert_type(x.b, Literal[1])
        x.b = 'bad'  # E: is not assignable to attribute `b` with type `int`
        x.a = 3
        x.b = 4
        assert_type(x.b, Literal[4])
    assert_type(x.a, Literal[3, 7])
    assert_type(x.b, int)
"#,
        "        x.b = 0\n".repeat(100)
    );
    TestEnv::one("gen", &code)
}

testcase!(
    test_loop_field_projection_keeps_intermediate_writes,
    env_loop_field_projection_keeps_intermediate_writes(),
    r#"
from gen import f
"#,
);

fn env_projected_writes_preserve_context_for_first_use() -> TestEnv {
    let code = format!(
        r#"
from typing import assert_type

class Box[T]:
    value: T

class Foo:
    names: list[str] | None
    values: dict[str, int] | None
    box: Box[int] | None
    count: int

def collect(foo: Foo, rows: list[str]) -> None:
    foo.count = 0
    seen = []
    vals = {{}}
    box = Box()
    for row in rows:
{}        foo.names = seen
        foo.values = vals
        foo.box = box
        foo.count = len(row)
    assert_type(seen, list[str])
    assert_type(vals, dict[str, int])
    assert_type(box, Box[int])
    seen.append(1)  # E: Argument `Literal[1]` is not assignable to parameter `object` with type `str`

def inside(foo: Foo, rows: list[str]) -> None:
    foo.count = 0
    for row in rows:
{}        seen = []
        foo.names = seen
        foo.count = len(row)
        assert_type(seen, list[str])
        seen.append(1)  # E: Argument `Literal[1]` is not assignable to parameter `object` with type `str`
"#,
        "        foo.count = 1\n".repeat(100),
        "        foo.count = 1\n".repeat(100)
    );
    TestEnv::one("gen", &code)
}

testcase!(
    test_projected_writes_preserve_context_for_first_use,
    env_projected_writes_preserve_context_for_first_use(),
    r#"
from gen import collect, inside
"#,
);

// The final store reads a field through a temporary. A later write through the same name must
// not change the value that the temporary saw. A projected read retains its original receiver
// for navigation, not for solving.
#[test]
fn test_loop_projects_reads_of_last_stores() {
    let code = format!(
        r#"
from typing import Literal, assert_type
class Foo:
    a: int = 0
    b: int = 0
    c: int = 0

def f(x: Foo, flag: bool) -> None:
    x.a = 7
    while flag:
        x.b = 1
{}        tmp = x.b
        x.a = tmp
    assert_type(x.a, Literal[1, 7])

def g(x: Foo, flag: bool) -> None:
    x.a = 7
    while flag:
        x.b = 1
        tmp = x.b
{}        x.b = 2
        x.a = tmp
    assert_type(x.a, Literal[1, 7])
"#,
        "        x.c = 0\n".repeat(100),
        "        x.c = 0\n".repeat(100)
    );
    let (handles, state) = mk_multi_file_state(&[("main", &code)], Require::Exports, true);
    let answers = state.transaction().get_answers(&handles["main"]).unwrap();
    let bindings = answers.bindings();
    let mut projected = bindings
        .keys::<Key>()
        .filter(|idx| matches!(bindings.get(*idx), Binding::FieldRead { .. }));
    let read = projected
        .next()
        .expect("the copy of the final store to x.b");
    assert!(projected.next().is_none());
    // The field supplies the type, but the receiver supplies the definition.
    let mut walk = bindings.use_def();
    let key = find_definition_key_from(&mut walk, read).unwrap();
    assert_eq!(
        bindings
            .module()
            .display_pos(key.range().start())
            .to_string(),
        "8:7"
    );
}

// The first writes visit the fields in reverse order. The last writes form a forward copy chain.
// Whichever end is demanded first, the read shortcuts must not bypass the recursion bound.
fn env_loop_of_copied_fields() -> TestEnv {
    const N: usize = 1200;
    let mut code = String::from("from typing import Literal, assert_type\nclass Foo:\n");
    for i in 0..N {
        writeln!(code, "    b{i}: int = 0").unwrap();
    }
    code.push_str("def f(x: Foo, flag: bool) -> None:\n");
    for i in 0..N {
        writeln!(code, "    x.b{i} = 0").unwrap();
    }
    code.push_str("    while flag:\n");
    for i in (0..N).rev() {
        writeln!(code, "        x.b{i} = 2").unwrap();
    }
    code.push_str("        x.b0 = 1\n");
    for i in 1..N {
        writeln!(code, "        x.b{i} = x.b{}", i - 1).unwrap();
    }
    writeln!(code, "    assert_type(x.b{}, Literal[0, 1])", N - 1).unwrap();
    TestEnv::one("gen", &code).with_recursion_depth_limit(500)
}

testcase!(
    test_loop_of_copied_fields,
    env_loop_of_copied_fields(),
    r#"
from gen import f
"#,
);

#[test]
fn test_short_loops_keep_direct_stores() {
    let code = r#"
class Foo:
    a: int = 0
    b: int = 0

def f(x: Foo, values: list[int]) -> int:
    x.a = 0
    x.b = 0
    for n in values:
        x.b = x.a
        x.a = x.b + n
    return x.a
"#;
    let (handles, state) = mk_multi_file_state(&[("main", code)], Require::Exports, true);
    let answers = state.transaction().get_answers(&handles["main"]).unwrap();
    let bindings = answers.bindings();
    assert!(
        !bindings
            .keys::<Key>()
            .any(|idx| matches!(bindings.idx_to_key(idx), Key::AttributeEffect(_)))
    );
}

testcase!(
    test_is,
    r#"
from typing import assert_type
def f(x: str | None):
    if x is None:
        assert_type(x, None)
    assert_type(x, str | None)
    "#,
);

testcase!(
    test_assert_narrow_message,
    r#"
from typing import assert_type
def test(x: str | None):
    assert x is None, x[0]
    assert_type(x, None)
    "#,
);

testcase!(
    test_truthy_falsy,
    r#"
from typing import assert_type, Literal
def f(x: str | None, y: bool):
    if x:
        assert_type(x, str)
    if y:
        assert_type(y, Literal[True])
    else:
        assert_type(y, Literal[False])
    "#,
);

testcase!(
    test_bool_simple,
    r#"
from typing import assert_type
def f(x: str | None):
    if bool(x):
        assert_type(x, str)
    "#,
);

testcase!(
    test_eq,
    r#"
from typing import assert_type
def f(x: str | None):
    if x == None:
        assert_type(x, None)
    "#,
);

testcase!(
    test_neq,
    r#"
from typing import assert_type
def f(x: str | None):
    if x != None:
        assert_type(x, str)
    "#,
);

testcase!(
    test_is_not,
    r#"
from typing import assert_type
def f(x: str | None):
    if x is not None:
        assert_type(x, str)
    "#,
);

testcase!(
    test_is_not_none_type,
    r#"
from typing import assert_type
from types import NoneType
def f(x: str | NoneType):
    if x is not None:
        assert_type(x, str)
    else:
        assert_type(x, None)
    "#,
);

testcase!(
    test_if_else,
    r#"
from typing import assert_type
def f(x: str | None):
    if x is None:
        assert_type(x, None)
    else:
        assert_type(x, str)
    "#,
);

testcase!(
    test_is_subtype,
    r#"
from typing import assert_type
class A: pass
class B(A): pass
def f(x: type[A]):
    if x is B:
        assert_type(x, type[B])
    "#,
);

testcase!(
    test_is_never,
    r#"
from typing import assert_type, Never
def f(x: str):
    if x is None:
        assert_type(x, Never)
    "#,
);

testcase!(
    test_is_not_bool_literal,
    r#"
from typing import assert_type, Literal, Never
def f1(x: bool):
    if x is not True:
        assert_type(x, Literal[False])
def f2(x: Literal[True] | str):
    if x is not True:
        assert_type(x, str)
    "#,
);

testcase!(
    test_is_not_enum_literal,
    r#"
from typing import assert_type, Literal
import enum
class E(enum.Enum):
    X = 1
    Y = 2
def f1(x: Literal[E.X, E.Y]):
    if x is not E.X:
        assert_type(x, Literal[E.Y])
def f2(x: E | int):
    if x is not E.X:
        assert_type(x, Literal[E.Y] | int)
    "#,
);

testcase!(
    test_is_final_enum_literal,
    r#"
from typing import Final, Literal, assert_type, final
import enum

@final
class UnsetType(enum.Enum):
    UNSET = "UNSET"
    def __bool__(self) -> Literal[False]: ...

UNSET: Final = UnsetType.UNSET

assert_type(UNSET, Literal[UnsetType.UNSET])

def f(x: int | UnsetType) -> None:
    if x is UNSET:
        assert_type(x, Literal[UnsetType.UNSET])
    "#,
);

testcase!(
    test_is_not_final_enum,
    r#"
from enum import Enum
from typing import Final, Iterable, assert_type

class EmptyType(Enum):
    EMPTY = 0

Empty: Final = EmptyType.EMPTY

class Bar:
    baz: int | EmptyType = 4

def foo(bar: Bar) -> Iterable[int]:
    if bar.baz is not Empty:
        assert_type(bar.baz, int)
        return [bar.baz]
    return []
    "#,
);

testcase!(
    test_is_not_final_enum_type_alias,
    r#"
from enum import Enum
from typing import Final, Iterable, Literal, TypeAlias

class _EmptyEnum(Enum):
    EMPTY = 0

EmptyType: TypeAlias = Literal[_EmptyEnum.EMPTY]
Empty: Final = _EmptyEnum.EMPTY

class Bar:
    baz: int | EmptyType = 4

def foo(bar: Bar) -> Iterable[int]:
    if bar.baz is not Empty:
        return [bar.baz]
    return []
    "#,
);

testcase!(
    test_ellipsis_is,
    r#"
from typing import assert_type
from types import EllipsisType

def f(x: int | EllipsisType):
    if x is ...:
        assert_type(x, EllipsisType)
    else:
        assert_type(x, int)
    if x is not ...:
        assert_type(x, int)
    else:
        assert_type(x, EllipsisType)
    "#,
);

testcase!(
    test_ellipsis_eq,
    r#"
from typing import assert_type
from types import EllipsisType

def f(x: int | EllipsisType):
    if x == ...:
        assert_type(x, EllipsisType)
    else:
        assert_type(x, int)
    if x != ...:
        assert_type(x, int)
    else:
        assert_type(x, EllipsisType)
    "#,
);

// The value `...` and a `types.EllipsisType` annotation denote the same singleton, so
// they must match, regardless of which representation introduced the type (ref: #4426).
testcase!(
    test_ellipsis_value_is_ellipsis_type,
    r#"
from typing import assert_type
from types import EllipsisType

assert_type(..., EllipsisType)

def f(x: EllipsisType):
    assert_type(x, EllipsisType)
    y: EllipsisType = ...
    assert_type(y, EllipsisType)
    "#,
);

testcase!(
    test_ellipsis_unusual_construction,
    r#"
from types import EllipsisType
from typing import assert_never, assert_type

constructed: EllipsisType = EllipsisType()

def f(x: int | EllipsisType) -> None:
    if x is EllipsisType():
        pass
    else:
        assert_type(x, int)

def g(x: object) -> None:
    if isinstance(x, EllipsisType):
        assert_type(x, EllipsisType)
        if x is ...:
            pass
        else:
            assert_never(x)
    "#,
);

testcase!(
    test_tri_enum,
    r#"
from typing import assert_type, Literal
import enum
class E(enum.Enum):
    X = 1
    Y = 2
    Z = 3
def f(x: E):
    if x is E.X:
       assert_type(x, Literal[E.X])
    elif x is E.Y:
       assert_type(x, Literal[E.Y])
    else:
       assert_type(x, Literal[E.Z])
    "#,
);

testcase!(
    test_is_classdef,
    r#"
from typing import assert_type
class A: pass
class B: pass
def f1(x: type[A] | type[B]):
    if x is A:
        assert_type(x, type[A])
    else:
        # Note that we cannot narrow to `type[B]` here, as `type` is covariant and `x` may be a
        # subtype of `A`.
        assert_type(x, type[A] | type[B])
    "#,
);

testcase!(
    test_and,
    r#"
from typing import assert_type, Literal, Never
def f(x: bool | None):
    if x is True and x is None:  # E: Identity comparison `True is None` is always False
        assert_type(x, Never)
    else:
        assert_type(x, bool | None)
    "#,
);

testcase!(
    test_and_multiple_vars,
    r#"
from typing import assert_type, Literal
def f(x: bool | None, y: bool | None):
    if x is True and y is False:
        assert_type(x, Literal[True])
        assert_type(y, Literal[False])
    "#,
);

testcase!(
    test_or,
    r#"
from typing import assert_type, Literal
def f(x: bool | None):
    if x == True or x is None:
        assert_type(x, Literal[True] | None)
    else:
        assert_type(x, Literal[False])
    "#,
);

testcase!(
    test_or_multiple_vars,
    r#"
from typing import assert_type
def f(x: int | None, y: int | None) -> None:
    if x is None or y is None:
        assert_type(y, int | None)
        assert_type(x, int | None)
    else:
        assert_type(y, int)
        assert_type(x, int)
    "#,
);

testcase!(
    test_or_walrus_multiple_vars,
    r#"
from typing import assert_type
def f(x: None | int, y: None | int) -> None:
    if (z := x is None) or y is None:
        assert_type(x, None | int)
        assert_type(y, None | int)
        assert_type(z, bool)
    "#,
);

testcase!(
    test_elif,
    r#"
from typing import assert_type
def f(x: str | None, y: int | None):
    if x is None:
        assert_type(x, None)
        assert_type(y, int | None)
    elif y is None:
        assert_type(x, str)
        assert_type(y, None)
    else:
        assert_type(x, str)
        assert_type(y, int)
    "#,
);

testcase!(
    test_not,
    r#"
from typing import assert_type, Literal
def f(x: str | None):
    if not x is None:
        assert_type(x, str)
    else:
        assert_type(x, None)
    if not x:
        assert_type(x, None | Literal[""])
    else:
        assert_type(x, str)
    "#,
);

testcase!(
    test_exit,
    r#"
from typing import assert_type
import sys
import os
def test_sys_exit(x: str | None):
    if not x:
        sys.exit(1)
    assert_type(x, str)
def test_exit(x: str | None):
    if not x:
        exit(1)
    assert_type(x, str)
def test_quit(x: str | None):
    if not x:
        quit(1)
    assert_type(x, str)
def test_os_exit(x: str | None):
    if not x:
        os._exit(1)
    assert_type(x, str)
    "#,
);

testcase!(
    test_not_and,
    r#"
from typing import assert_type, Literal
def f(x: bool | None):
    if not (x is True and x is None):  # E: Identity comparison `True is None` is always False
        assert_type(x, Literal[False] | bool | None)
    "#,
);

testcase!(
    test_assert,
    r#"
from typing import assert_type
def f(x: str | None):
    assert x is not None
    assert_type(x, str)
    "#,
);

testcase!(
    test_prod_assert,
    r#"
from typing import assert_type
def prod_assert(x: object, msg: str | None = None): ...

def test_only(x: str | None) -> None:
    prod_assert(x is not None)
    assert_type(x, str)

def test_and_message(x: str | None) -> None:
    prod_assert(x is not None, "x is None")
    assert_type(x, str)
    "#,
);

// The arguments of a call are evaluated before it runs: unlike the message of an `assert`, the
// message of `prod_assert` is evaluated whatever the test found.
testcase!(
    test_prod_assert_message_not_narrowed,
    r#"
from typing import assert_type, reveal_type
def prod_assert(x: object, msg: str | None = None): ...

def test_message(x: str | None) -> None:
    prod_assert(x is not None, f"{assert_type(x, str | None)}")
    assert_type(x, str)

def test_walrus(f: str | None) -> None:
    prod_assert((y := f) is not None and y != "", f"{assert_type(y, str | None)}")
    assert_type(y, str)

def test_walrus_after_short_circuit(c: bool, f: int) -> None:
    prod_assert(c and (y := f) > 0, "the message")
    assert_type(y, int)

def test_walrus_after_short_circuit_in_message(c: bool, f: int) -> None:
    prod_assert(c and (y := f) > 0, f"{y}")  # E: `y` may be uninitialized

def test_walrus_in_message_rebinds_narrowed_name(x: str | None) -> None:
    prod_assert(x is not None, (x := None))
    assert_type(x, None)

def test_walrus_in_message_rebinds_assigned_name(c: bool, msg: str) -> None:
    prod_assert(c and (y := 1) > 0, (y := msg))
    assert_type(y, str)

def test_message_in_try(x: str | None) -> None:
    try:
        prod_assert(x is not None, "the message")
    except AssertionError:
        # Unlike `assert_type`, `reveal_type` fails if the handler is unreachable.
        reveal_type(x)  # E: revealed type: None

def test_assert_message(x: str | None) -> None:
    assert x is not None, f"{assert_type(x, None)}"
    assert_type(x, str)
    "#,
);

testcase!(
    test_while_else,
    r#"
from typing import assert_type
def f() -> str | None: ...
x = f()
while x is None:
    assert_type(x, None)
    x = f()
    assert_type(x, str | None)
else:
    assert_type(x, str)
assert_type(x, str)
    "#,
);

testcase!(
    test_while_break_no_else,
    r#"
from typing import assert_type
def f() -> str | None: ...
x = f()
while x is None:
    break
assert_type(x, str | None)
    "#,
);

testcase!(
    test_while_break_else,
    r#"
from typing import assert_type
def f() -> str | None: ...
x = f()
while x is None:
    if f():
        break
else:
    assert_type(x, str)
assert_type(x, str | None)
    "#,
);

testcase!(
    test_while_overwrite,
    r#"
from typing import assert_type, Literal
def f() -> str | None: ...
x = f()
while x is None:
    if f():
        x = 42
        break
assert_type(x, Literal[42] | str)
    "#,
);

testcase!(
    test_while_narrow,
    r#"
from typing import assert_type, Literal
def test(x: bool, z: bool):
    while x:
        assert_type(x, Literal[True])
    while y := z:
        assert_type(y, Literal[True])
        assert_type(z, Literal[True])
    "#,
);
testcase!(
    test_nested_function,
    r#"
from typing import assert_type
def foo(x: int | None) -> None:
    def include():
        if x is not None:
            assert_type(x, int)
    "#,
);

testcase!(
    test_multiple_is,
    r#"
from typing import assert_type, Never
def f(x: bool | None, y: bool | None):
    if x is None is None:
        assert_type(x, None)
    if y is None is True:  # E: Identity comparison `None is True` is always False
        assert_type(y, Never)
    "#,
);

testcase!(
    test_class_body,
    r#"
from typing import assert_type
def f() -> str | None: ...
x = f()
class C:
    if x is None:
        assert_type(x, None)
    "#,
);

testcase!(
    test_walrus_target,
    r#"
from typing import assert_type
def f() -> str | None:
    pass
if x := f():
    assert_type(x, str)
    "#,
);

testcase!(
    test_walrus_with_rhs_narrowing,
    r#"
from typing import assert_type, Literal
def f(x: None | int) -> int:
    # this is: y := (x is None)
    # `y` being truthy means `x is None` is also true
    if y := x is None:
        assert_type(y, Literal[True])
        x = 1
    return x
    "#,
);

testcase!(
    test_walrus_value,
    r#"
from typing import assert_type
def f(x: int | None):
    if y := x:
        assert_type(x, int)
        assert_type(y, int)
    "#,
);

testcase!(
    test_walrus_comparison,
    r#"
from typing import assert_type
def f() -> str | None:
    pass
if (x := f()) is None:
    assert_type(x, None)
    "#,
);

testcase!(
    test_walrus_comprehension_if_simple,
    r#"
from typing import assert_type
def f(xs: list[int | None]):
    ys = [y111 for x in xs if (y111 := x)]
    assert_type(ys, list[int])
    "#,
);

testcase!(
    test_walrus_comprehension_if_function,
    r#"
from typing import assert_type
def get_y(x: int | None) -> int | None:
    return x
def f(xs: list[int | None]):
    ys = [y111 for x in xs if (y111 := get_y(x))]
    assert_type(ys, list[int])
    "#,
);

testcase!(
    test_walrus_generator_if,
    r#"
from typing import Sequence
def foo(x: int) -> int | None:
    return (x + 5) if x % 2 else None
foos: Sequence[int] = tuple(
    maybe_foo
    for x in range(10)
    if (maybe_foo := foo(x)) is not None
)
    "#,
);

testcase!(
    test_walrus_ternary,
    r#"
from typing import assert_type
def get_y(x: int | None) -> int | None:
    return x
def f(x: int | None):
    val = y if (y := get_y(x)) else 0
    assert_type(val, int)
    "#,
);

testcase!(
    test_match_enum_fallback,
    r#"
from typing import assert_type, Literal
from enum import Enum
class E(Enum):
    X = 1
    Y = 2
    Z = 3
def f(e: E):
    match e:
        case E.X:
            assert_type(e, Literal[E.X])
        case E.Y:
            assert_type(e, Literal[E.Y])
        case _:
            assert_type(e, Literal[E.Z])
    "#,
);

testcase!(
    test_match_enum_self_fallback,
    r#"
from enum import Enum, auto
from typing import assert_never, final

class ExtendableTime(Enum):
    DAY = auto()
    NIGHT = auto()

    def bye(self):
        match self:
            case ExtendableTime.DAY:
                pass
            case ExtendableTime.NIGHT:
                pass
            case _ as unreachable:
                assert_never(unreachable)

@final
class FinalTime(Enum):
    DAY = auto()
    NIGHT = auto()

    def bye(self):
        match self:
            case FinalTime.DAY:
                pass
            case FinalTime.NIGHT:
                pass
            case _ as unreachable:
                assert_never(unreachable)
    "#,
);

testcase!(
    test_match_or,
    r#"
from typing import assert_type, Literal
def f(e: bool | None):
    match e:
        case True | None:
            assert_type(e, Literal[True] | None)
        case _:
            assert_type(e, Literal[False])
    "#,
);

testcase!(
    test_ternary,
    r#"
from typing import assert_type
def f(x: str | None, y: int):
    z = x if x else y
    assert_type(x, str | None)
    assert_type(y, int)
    assert_type(z, str | int)
    "#,
);

testcase!(
    test_ternary_isinstance_with_neutral_boolean,
    r#"
from typing import assert_type

def f(value: type[int] | str):
    assert_type(None if isinstance(value, type) else value, str | None)
    assert_type(None if isinstance(value, type) and True else value, str | None)
    assert_type(None if True and isinstance(value, type) else value, str | None)
    assert_type(None if isinstance(value, type) or False else value, str | None)
    assert_type(None if False or isinstance(value, type) else value, str | None)
    "#,
);

testcase!(
    test_is_supertype,
    r#"
from typing import Literal, assert_type
import enum
class E(enum.Enum):
    X = 1
def f(x: Literal[E.X], y: E):
    if x is y:
        assert_type(x, Literal[E.X])
    "#,
);

testcase!(
    test_is_any,
    r#"
from typing import Any, assert_type

def any_rhs(x: int, y: Any) -> None:
    if x is y:
        assert_type(x, int)

def unknown_rhs(x: int, y) -> None:
    if x is y:
        assert_type(x, int)

def any_lhs(x: int, y: Any) -> None:
    if y is x:
        assert_type(y, int)

def union_rhs(x: int, y: Any | None) -> None:
    if x is y:
        assert_type(x, int)

def generic(xs: list[int], ys: list[Any]) -> None:
    if xs is ys:
        assert_type(xs, list[int])

def union_lhs(xs: list[int] | None, ys: list[Any]) -> None:
    if xs is ys:
        assert_type(xs, list[int])
    "#,
);

testcase!(
    test_isinstance,
    r#"
from typing import assert_type
def f(x: str | int):
    if isinstance(x, str):
        assert_type(x, str)
    else:
        assert_type(x, int)
    "#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/5826.
// Reveal numeric unions because numeric assignability can make assert_type accept different members.
testcase!(
    test_isinstance_numeric_classes,
    r#"
from typing import Literal, Never, assert_type, reveal_type

def explicit_union(cell: float | int | str) -> str:
    if isinstance(cell, float):
        reveal_type(cell)  # E: revealed type: float
        return f"{cell:.2f}"
    assert_type(cell, int | str)
    cell.upper()  # E: Object of class `int` has no attribute `upper`
    return str(cell)

def tuple_target(cell: float | int | str) -> None:
    if isinstance(cell, (float, str)):
        reveal_type(cell)  # E: revealed type: float | str
    else:
        assert_type(cell, int)

def union_target(cell: complex | float | int | str) -> None:
    if not isinstance(cell, complex | str):
        reveal_type(cell)  # E: revealed type: float | int

def class_pattern(cell: float | int | str) -> None:
    match cell:
        case float():
            reveal_type(cell)  # E: revealed type: float
        case _:
            assert_type(cell, int | str)

def negated(cell: float | int | str) -> None:
    if not isinstance(cell, float):
        assert_type(cell, int | str)

def literal(cell: Literal[1, True] | str) -> None:
    if isinstance(cell, float):
        assert_type(cell, Never)
    else:
        assert_type(cell, Literal[1, True] | str)

class MyInt(int): pass
class MyFloat(float): pass

def subclasses(cell: complex | MyFloat | MyInt | str) -> None:
    if isinstance(cell, complex):
        assert_type(cell, complex)
    elif isinstance(cell, float):
        assert_type(cell, MyFloat)
    else:
        assert_type(cell, MyInt | str)
    "#,
);

testcase!(
    test_isinstance_numeric_class_values,
    r#"
from typing import assert_type

def classify(cls: type[float], x: int) -> str:
    if isinstance(x, cls):
        assert_type(x, int)
        return x + 1  # E: Returned type `int` is not assignable to declared return type `str`
    return "missed"

def call(cls: type[int]) -> str:
    return classify(cls, 1)

def complex_target(cls: type[complex], x: float) -> str:
    if isinstance(x, cls):
        assert_type(x, float)
        return x + 1  # E: Returned type `float` is not assignable to declared return type `str`
    return "missed"

def tuple_target(cls: type[float], x: int | str) -> None:
    if isinstance(x, (cls, str)):
        assert_type(x, int | str)

call(int)
complex_target(float, 1.0)
tuple_target(int, 1)
    "#,
);

testcase!(
    test_isinstance_overloaded_union_operator,
    r#"
from typing import assert_type

class Selector:
    def __or__(self, other: object, /) -> type[str]:
        return str

def inline(selector: Selector, x: int | str) -> str:
    if isinstance(x, selector | int):
        assert_type(x, str)
        return x.upper()
    return ""

def assigned(selector: Selector, x: int | str) -> str:
    classinfo = selector | int
    if isinstance(x, classinfo):
        assert_type(x, str)
        return x.upper()
    return ""
    "#,
);

testcase!(
    test_isinstance_any_union_consumed,
    r#"
from typing import Any, assert_type

def test_any_union_consumed(x: int | Any) -> None:
    if isinstance(x, str):
        assert_type(x, str)

def test_any_union_multiple_targets_consumed(x: int | Any) -> None:
    if isinstance(x, (int, str)):
        assert_type(x, int | str)
    "#,
);

testcase!(
    test_isinstance_any_union_tuple_target_consumed,
    r#"
from typing import Any, assert_type

def test_any_union_tuple_target_consumed(x: tuple[int, str] | Any) -> None:
    if isinstance(x, tuple):
        assert_type(x, tuple[int, str] | tuple[Any, ...])
    "#,
);

testcase!(
    test_isinstance_alias_hiding_any_consumed,
    r#"
from typing import Any, assert_type

type Alias = int | Any

def test_alias_hiding_any_consumed(x: Alias) -> None:
    if isinstance(x, str):
        assert_type(x, str)
    "#,
);

testcase!(
    test_isinstance_dynamic_classinfo_narrows_to_any,
    r#"
from typing import Any, assert_type, reveal_type

class A: ...
class B: ...

def test_dynamic_classinfo_narrows_to_any(x: A, cls: Any) -> None:
    if isinstance(x, cls):
        assert_type(x, Any)
        if isinstance(x, B):
            reveal_type(x)  # E: revealed type: B
    else:
        assert_type(x, A)

def test_type_any_classinfo_narrows_to_any(x: A, cls: type[Any]) -> None:
    if isinstance(x, cls):
        assert_type(x, Any)
        if isinstance(x, B):
            reveal_type(x)  # E: revealed type: B
    else:
        assert_type(x, A)
    "#,
);

testcase!(
    test_isinstance_any_union_entry_points,
    r#"
from typing import Any, assert_type

def test_type_eq_and_class_pattern_any_union_consumed(x: int | Any) -> None:
    if type(x) is str:
        assert_type(x, str)
    if type(x) == str:
        assert_type(x, str)

    match x:
        case str():
            assert_type(x, str)
    "#,
);

testcase!(
    test_dunder_bool_truthy_narrow,
    r#"
from typing import assert_type, Literal
class Falsey:
    def __bool__(self) -> Literal[False]:
        return False
class Truthy:
    def __bool__(self) -> Literal[True]:
        return True
def f(x: Falsey | Truthy):
    if x:
        assert_type(x, Truthy)
    else:
        assert_type(x, Falsey)
    "#,
);

testcase!(
    test_type_eq,
    r#"
from typing import assert_type
def f(x: str | int):
    if type(x) == str:
        assert_type(x, str)
    else:
        # x can still be a subclass of str
        assert_type(x, str | int)
    if type(x) is str:
        assert_type(x, str)
    else:
        # x can still be a subclass of str
        assert_type(x, str | int)

def verify_type(input: int):
    pass

def foo(x: int | None) -> None:
    assert type(x) is int
    verify_type(x)
    "#,
);

testcase!(
    test_type_eq_excludes_subclasses,
    r#"
import datetime
from enum import Enum
from typing import Literal, reveal_type

class A: ...
class B(A): ...
class C(B): ...

def exact(x: A | B | C):
    if type(x) is B:
        reveal_type(x)  # E: revealed type: B
    else:
        reveal_type(x)  # E: revealed type: A | B | C
    if type(x) == A:
        reveal_type(x)  # E: revealed type: A

def from_supertype(x: object):
    if type(x) is B:
        reveal_type(x)  # E: revealed type: B

def stdlib(x: datetime.datetime | datetime.date):
    if type(x) is datetime.date:
        reveal_type(x)  # E: revealed type: date

def bool_is_not_int(x: Literal[True] | bool | int | str):
    if type(x) is int:
        reveal_type(x)  # E: revealed type: int

class Color(Enum):
    RED = 1

def enum_literal(x: Literal[Color.RED] | int):
    if type(x) is Color:
        reveal_type(x)  # E: revealed type: Color

class MyList[T](list[T]): ...

def generic(x: MyList[int] | list[int]):
    if type(x) is list:
        reveal_type(x)  # E: revealed type: list[int]
    "#,
);

testcase!(
    test_type_eq_keeps_subclasses_when_unsure,
    r#"
from typing import NewType, Protocol, reveal_type, runtime_checkable

class A: ...
class B(A): ...

def class_object(x: A | B, cls: type[A]):
    # `cls` may hold `B` at runtime.
    if type(x) is cls:
        reveal_type(x)  # E: revealed type: A | B

UserId = NewType("UserId", int)

def new_type(x: UserId | str):
    # At runtime, `type(UserId(1))` is `int`.
    if type(x) is int:
        reveal_type(x)  # E: revealed type: UserId

@runtime_checkable
class P(Protocol): ...
class Q(P, Protocol): ...
class Impl(P): ...

def protocols(x: Q | Impl | int):
    # Protocols are structural, so we leave these to `isinstance` narrowing.
    if type(x) is P:
        reveal_type(x)  # E: revealed type: Impl | P | int
    "#,
);

testcase!(
    test_type_not_eq_final,
    r#"
from typing import assert_type
def f(x: str | int | bool):
    # bool is final, so we can narrow it away
    if type(x) != bool:
        assert_type(x, str | int)
    else:
        assert_type(x, bool)
    # str is not final, so we can't narrow it away (subclasses of str are possible)
    if type(x) != str:
        assert_type(x, str | int | bool)
    else:
        assert_type(x, str)
    "#,
);

testcase!(
    test_isinstance_union,
    r#"
from typing import assert_type
def f(x: str | int | None):
    if isinstance(x, str | int):
        assert_type(x, str | int)
    else:
        assert_type(x, None)
    "#,
);

testcase!(
    test_isinstance_union_with_type,
    r#"
from typing import assert_type
def f(x: object):
    if isinstance(x, type | int):
        assert_type(x, type | int)
    isinstance(x, type | int)
    "#,
);

testcase!(
    test_issubclass_union_with_type,
    r#"
def f(cls: type):
    issubclass(cls, type | int)
    "#,
);

testcase!(
    test_isinstance_of_tuple,
    r#"
from typing import assert_type
def f(x):
    if isinstance(x, tuple | int):
        assert_type(x, tuple | int)
        if isinstance(x, tuple):
            assert_type(x, tuple)
        else:
            assert_type(x, int)
"#,
);

testcase!(
    test_isinstance_tuple_union_multiple,
    r#"
from typing import assert_type

def make_it() -> int | tuple[int, str] | tuple[bool] | tuple[str]:
    assert False

def test():
    c = make_it()
    if isinstance(c, tuple):
        assert_type(c, tuple[int, str] | tuple[bool] | tuple[str])
    else:
        assert_type(c, int)

def test_negative():
    c = make_it()
    if not isinstance(c, tuple):
        assert_type(c, int)
    else:
        assert_type(c, tuple[int, str] | tuple[bool] | tuple[str])
"#,
);

testcase!(
    test_isinstance_list_union_multiple,
    r#"
from typing import assert_type

def make_it() -> int | list[int] | list[bool] | list[str]:
    assert False

def test():
    c = make_it()
    if isinstance(c, list):
        assert_type(c, list[int] | list[bool] | list[str])
    else:
        assert_type(c, int)

def test_negative():
    c = make_it()
    if not isinstance(c, list):
        assert_type(c, int)
    else:
        assert_type(c, list[int] | list[bool] | list[str])
"#,
);

testcase!(
    test_isinstance_bare_generic_ignores_default,
    r#"
from typing import assert_type, reveal_type

class Defaulted[T = int]: ...

def unknown(x):
    if isinstance(x, Defaulted):
        reveal_type(x)  # E: Defaulted[Unknown]

def known(x: Defaulted[str] | None):
    if isinstance(x, Defaulted):
        assert_type(x, Defaulted[str])
"#,
);

testcase!(
    test_isinstance_and_len_narrow,
    r#"
from typing import assert_type

def test(x: str | tuple[int, str] | tuple[int, str, str]):
    if isinstance(x, tuple) and len(x) == 3:
        assert_type(x, tuple[int, str, str])

def test2(x: str | tuple[int, str] | tuple[int, str, str]) -> str:
    if (not isinstance(x, tuple)) or len(x) != 3:
        assert_type(x, str | tuple[int, str])
        return "nope"
    assert_type(x, tuple[int, str, str])
    _, _, s = x
    return s
"#,
);

testcase!(
    test_isinstance_protocol_keeps_only_matching_union_members,
    r#"
from os import PathLike
from pathlib import Path
from typing import IO, assert_type
def f(path: Path | IO[bytes], name: str | IO[bytes]) -> None:
    if isinstance(path, PathLike):
        assert_type(path, Path)
    if isinstance(name, (str, PathLike)):
        assert_type(name, str)
"#,
);

testcase!(
    test_isinstance_iterable_union_multiple,
    r#"
from typing import assert_type, Iterable

def make_it() -> int | tuple[int, str] | list[bool] | list[str]:
    assert False

def test():
    c = make_it()
    if isinstance(c, Iterable):
        assert_type(c, list[bool] | list[str] | tuple[int, str])
    else:
        assert_type(c, int)

def test_negative():
    c = make_it()
    if not isinstance(c, Iterable):
        assert_type(c, int)
    else:
        assert_type(c, list[bool] | list[str] | tuple[int, str])
"#,
);

testcase!(
    test_isinstance_mapping_list,
    r#"
from typing import Mapping, assert_type
def test(
    response: Mapping[str, object] | list[Mapping[str, object]],
) -> dict[str, object]:
    if isinstance(response, list):
        assert_type(response, list[Mapping[str, object]])
        return {
            "result": [
                {
                    "node_id": item["id"],
                    "node": item,
                }
                for item in response
            ]
        }
    else:
        assert_type(response, Mapping[str, object])
        return {
            "result": [
                {
                    "node_id": response["id"],
                    "node": response,
                }
            ]
        }
"#,
);

testcase!(
    test_isinstance_of_none,
    r#"
from typing import assert_type
def f(x):
    if isinstance(x, None | int):
        assert_type(x, None | int)
        if isinstance(x, int):
            assert_type(x, int)
        else:
            assert_type(x, None)

def g(x):
    isinstance(x, None) # E: `None` is not assignable to parameter
"#,
);

testcase!(
    test_isinstance_final_intersection,
    r#"
from typing import assert_never, final

@final
class A: ...
class B: ...

def f(x: A):
    if isinstance(x, B):
        assert_never(x)
    "#,
);

testcase!(
    test_isinstance_enum_intersection,
    r#"
from enum import Enum
from typing import assert_never, reveal_type

class E1(Enum):
    pass

class E2(Enum):
    X = 1

class A: ...

def f(x: A):
    if isinstance(x, E1):
        reveal_type(x) # E: A & E1
    if isinstance(x, E2):
        assert_never(x)
    "#,
);

testcase!(
    test_final_intersect_typevar,
    r#"
from typing import assert_type, Callable, final

@final
class C:
    x: int

def f[R](g: Callable[[], R]) -> R:
    x = g()
    if isinstance(x, C):
        assert_type(x.x, int)
    return x
    "#,
);

testcase!(
    test_isinstance_tuple,
    r#"
from typing import assert_type
def f(x: str | int | None):
    if isinstance(x, (str, int)):
        assert_type(x, str | int)
    else:
        assert_type(x, None)
    "#,
);

testcase!(
    test_isinstance_tuple_negative_with_overlap,
    r#"
from typing import Any, Iterable, assert_type

# `Iterable[Any]` overlaps with both `str` and `bytes` (both are iterable).
# In the negative branch of `isinstance(a, (str, bytes))` we should still
# remove the `str` and `bytes` alternatives from the remaining union.
# Regression test for pyrefly-org/pyrefly#3412.
def f(a: float | str | bytes | Iterable[Any]) -> None:
    if isinstance(a, (str, bytes)):
        pass
    else:
        assert_type(a, float | Iterable[Any])
    "#,
);

testcase!(
    test_isinstance_unbounded_tuple,
    r#"
from typing import assert_type

def test(x, y: tuple[type[int], ...]):
    if isinstance(x, y):
        assert_type(x, int)
"#,
);

testcase!(
    test_isinstance_type,
    r#"
from typing import assert_type, Any

def f(x: object, y: type[str]) -> None:
    if isinstance(x, y):
        assert_type(x, str)

def g(x: object, y: type[Any]) -> None:
    if isinstance(x, y):
        assert_type(x, Any)
"#,
);

testcase!(
    test_isinstance_type_negative_no_narrow,
    r#"
from typing import assert_type

def f(cls: type[int], x: int | str) -> None:
    if isinstance(x, cls):
        assert_type(x, int)
    else:
        # cls might be a subclass of int, so x can still be an int here
        assert_type(x, int | str)
"#,
);

testcase!(
    test_isinstance_type_negative_partial_narrow,
    r#"
from typing import assert_type

def f(cls: type[int], x: int | str | bytes) -> None:
    if isinstance(x, (cls, str)):
        assert_type(x, int | str)
    else:
        # cls might be a subclass of int, so x can still be an int here
        assert_type(x, int | bytes)

def g(cls: type[int], x: int | str | bytes) -> None:
    if isinstance(x, cls | str):
        assert_type(x, int | str)
    else:
        # cls might be a subclass of int, so x can still be an int here
        assert_type(x, int | bytes)
"#,
);

testcase!(
    test_is_not_instance_no_narrow,
    r#"
from typing import assert_type

def f(cls: type[int], x: int | str) -> None:
    if not isinstance(x, cls):
        # cls might be a subclass of int, so x can still be an int here
        assert_type(x, int | str)
    "#,
);

testcase!(
    test_is_not_instance_gradual_intersection,
    r#"
from typing import Any, reveal_type

def f(found: list[Any]) -> None:
    value = min(found, key=len)
    reveal_type(value)  # E: revealed type: Sized & Any
    if isinstance(value, str):
        return
    reveal_type(value)  # E: revealed type: Sized & Any
    "#,
);

testcase!(
    test_is_not_instance_gradual_base,
    r#"
from typing import Any, Self, TypedDict, assert_type

def make_base() -> Any:
    return object

class Mul: ...

class FloorDiv(make_base()):
    def check(self) -> None:
        if not isinstance(self, Mul):
            assert_type(self, Self)

class Inherited(FloorDiv): ...

class Data(TypedDict):
    value: int

def gradual_left(x: FloorDiv) -> None:
    if not isinstance(x, Mul):
        assert_type(x, FloorDiv)

def gradual_right(x: str) -> None:
    if not isinstance(x, FloorDiv):
        assert_type(x, str)

def inherited_base(x: Inherited) -> None:
    if not isinstance(x, Mul):
        assert_type(x, Inherited)

def union_member(x: FloorDiv | Mul) -> None:
    if not isinstance(x, Mul):
        assert_type(x, FloorDiv)

def typed_dict(x: Data) -> None:
    if not isinstance(x, FloorDiv):
        assert_type(x, Data)

# An Any type argument does not make the runtime class uncertain.
def generic_argument(x: list[Any] | int) -> None:
    if not isinstance(x, list):
        assert_type(x, int)
"#,
);

testcase!(
    test_is_not_instance_alias,
    r#"
from typing import TypeAlias, assert_type

X1 = int
def f(x: int | str) -> None:
    if not isinstance(x, X1):
        assert_type(x, str)

X2: TypeAlias = int
def g(x: int | str) -> None:
    if not isinstance(x, X2):
        assert_type(x, str)
    "#,
);

testcase!(
    test_is_not_instance_of_final_class,
    r#"
from typing import assert_type, final
@final
class C: ...
def f(cls: type[C], x: C | int):
    if not isinstance(x, cls):
        # Because `C` is final, we can assume that `cls` is exactly `C` and has been narrowed away
        assert_type(x, int)
    "#,
);

testcase!(
    test_not_issubclass_no_narrow,
    r#"
from typing import assert_type

def f(cls: type[int], x: type[int] | type[str]):
    if not issubclass(x, cls):
        # cls might be a subclass of int, so x can still be int here
        assert_type(x, type[int] | type[str])
    "#,
);

testcase!(
    test_not_issubclass_never_stays_never,
    r#"
from typing import Never, assert_type

def f(x: Never) -> None:
    if issubclass(x, dict):
        assert_type(x, Never)
    else:
        assert_type(x, Never)
    issubclass(x, set)
    "#,
);

testcase!(
    test_not_issubclass_preserves_non_class_members,
    r#"
from typing import Any, Iterable, Never, assert_type

def f(x: type[int] | str) -> None:
    if not issubclass(x, dict):  # E: Argument `str | type[int]` is not assignable to parameter `cls` with type `type`
        assert_type(x, type[int] | str)

def g(x: type[int] | type[str] | bytes) -> None:
    if not issubclass(x, str):  # E: Argument `bytes | type[int | str]` is not assignable to parameter `cls` with type `type`
        assert_type(x, type[int] | bytes)

def h(x: int | str) -> None:
    if issubclass(x, dict):  # E: Argument `int | str` is not assignable to parameter `cls` with type `type`
        return
    assert_type(x, int | str)

def k(cls: type[int], x: type[int] | str) -> None:
    # `cls` may be a subclass of `int`, so the class objects cannot be narrowed either.
    if not issubclass(x, cls):  # E: Argument `str | type[int]` is not assignable to parameter `cls` with type `type`
        assert_type(x, type[int] | str)

def m(x: type[int]) -> None:
    if issubclass(x, str):
        if not issubclass(x, bytes):
            assert_type(x, Never)

def n(x: type[int] | type[str], y: type[int] | bytes) -> None:
    # An empty tuple of classes subtracts nothing, so the subject is unchanged.
    if not issubclass(x, ()):
        assert_type(x, type[int] | type[str])
    if not issubclass(y, ()):  # E: Argument `bytes | type[int]` is not assignable to parameter `cls` with type `type`
        assert_type(y, type[int] | bytes)

def p(x: None, y: type[int] | None) -> None:
    # The value `None` is not a class object, so it is preserved rather than read as `type[None]`.
    if not issubclass(x, dict):  # E: Argument `None` is not assignable to parameter `cls` with type `type`
        assert_type(x, None)
    if not issubclass(y, dict):  # E: Argument `type[int] | None` is not assignable to parameter `cls` with type `type`
        assert_type(y, type[int] | None)

class A:
    choices: Iterable[Any] | None

def q(a: A) -> None:
    if isinstance(a.choices, type) and issubclass(a.choices, dict):
        assert_type(a.choices, Never)
    else:
        assert_type(a.choices, Iterable[Any] | None)
    "#,
);

testcase!(
    test_issubclass_union,
    r#"
from typing import assert_type
class A: ...
class B: ...
class C: ...
def f(x: type[A | B | C]):
    if issubclass(x, A | B):
        assert_type(x, type[A] | type[B])
    else:
        assert_type(x, type[C])
    "#,
);

testcase!(
    test_issubclass_tuple,
    r#"
from typing import assert_type
class A: ...
class B: ...
class C: ...
def f(x: type[A | B | C]):
    if issubclass(x, (A, B)):
        assert_type(x, type[A] | type[B])
    else:
        assert_type(x, type[C])
    "#,
);

testcase!(
    test_isinstance_type_and_issubclass_alignment,
    r#"
from typing import assert_type, final

class A: ...
class B: ...
class C: ...
def f(obj: A | B | C, cls_obj: type[A | B | C], cls: type[A] | type[B]) -> None:
    if isinstance(obj, cls):
        assert_type(obj, A | B)
    if issubclass(cls_obj, cls):
        assert_type(cls_obj, type[A] | type[B])

class Base: ...
class Child(Base): ...
@final
class Other: ...
def g(obj: Child | Other, cls_obj: type[Child] | type[Other], cls: type[Base]) -> None:
    if isinstance(obj, cls):
        assert_type(obj, Child)
    if issubclass(cls_obj, cls):
        assert_type(cls_obj, type[Child])

def h(obj: tuple[int, str] | int, cls_obj: type[tuple[int, str]] | type[int]) -> None:
    if isinstance(obj, tuple):
        assert_type(obj, tuple[int, str])
    if issubclass(cls_obj, tuple):
        assert_type(cls_obj, type[tuple[int, str]])
    "#,
);

testcase!(
    test_isinstance_alias,
    r#"
from typing import assert_type
X = int
def f(x: str | int):
    if isinstance(x, X):
        assert_type(x, int)
    "#,
);

testcase!(
    test_isinstance_alias_of_union,
    r#"
class A: ...
class B(A): ...
class C(A): ...

X = B | C

def f(x: A) -> X:
    if isinstance(x, X):
        return x
    raise ValueError()
    "#,
);

// Using scoped type aliases with isinstance is a runtime error.
testcase!(
    test_isinstance_alias_error,
    r#"
type X = int
type Y = int | str
isinstance(1, X)  # E: Expected class object
isinstance(1, Y)  # E: Expected class object
    "#,
);

testcase!(
    test_isinstance_old_style_alias_error,
    r#"
from typing import TypeAlias
X: TypeAlias = list[int]
Y = list[int]
isinstance(1, X) # E: Expected class object, got parameterized generic type: `type[list[int]]`
isinstance(1, Y) # E: Expected class object, got parameterized generic type: `type[list[int]]`
issubclass(list, X) # E: Expected class object, got parameterized generic type: `type[list[int]]`
    "#,
);

testcase!(
    bug = "y[0] may be a plain class object at runtime, so this call is legal",
    test_isinstance_subscript_of_class_objects,
    r#"
def f(x, y: list[type[list[int]]]):
    return isinstance(x, y[0]) # E: Expected class object, got parameterized generic type: `type[list[int]]`
    "#,
);

testcase!(
    test_isinstance_error,
    r#"
from typing import assert_type
def f(x: int | list[int]):
    if isinstance(x, list[int]):  # E: Expected class object
        # Either `int | list[int]` or `list[int]` is acceptable for the narrowed type.
        assert_type(x, list[int])
    "#,
);

testcase!(
    test_isinstance_parameterized_type,
    r#"
from typing import assert_type
def f(x: int | list[int], y: type[list[int]]):
    # Note that a literal `list[int]` as the second argument is illegal, but this is ok because
    # `y` may be a class object at runtime.
    if isinstance(x, y):
        assert_type(x, list[int])
    "#,
);

testcase!(
    bug = "We mistakenly think y[0] is a parameterized type because of the square brackets",
    test_isinstance_subscript_bug,
    r#"
def f(x, y: list[type[list[int]]]):
    return isinstance(x, y[0])  # E: Expected class object
    "#,
);

testcase!(
    test_isinstance_aliased,
    r#"
from typing import assert_type
istype = isinstance
def f(x: int | str):
    if istype(x, int):
        assert_type(x, int)
    "#,
);

testcase!(
    test_guarded_attribute_access_and,
    r#"
class A:
    x: str
class B:
    pass
def f(x: A | B):
    return isinstance(x, A) and x.x
    "#,
);

testcase!(
    test_guarded_attribute_access_or,
    r#"
class A:
    x: str
def f(x: A | None):
    return x is None or x.x
    "#,
);

testcase!(
    test_and_chain_with_walrus,
    r#"
from typing import assert_type, Literal

class A: ...
class B: ...

def test(x: A | B):
    y = isinstance(x, A) and (z := True)
    assert_type(x, A | B)
    # `(z := True)` runs only when `x` is an `A`.
    assert_type(z, Literal[True])  # E: `z` may be uninitialized
    "#,
);

testcase!(
    test_typeguard_basic,
    r#"
from typing import TypeGuard, assert_type
class Cat:
    color: str
class Dog:
    pass
def is_black_cat(x: Cat | Dog) -> TypeGuard[Cat]:
    return isinstance(x, Cat) and x.color == "black"
def f(x: Cat | Dog):
    if is_black_cat(x):
        assert_type(x, Cat)
    else:
        assert_type(x, Cat | Dog)
    is_black_cat(1)  # E: Argument `Literal[1]` is not assignable to parameter `x` with type `Cat | Dog` in function `is_black_cat`
    "#,
);

testcase!(
    test_typeis,
    r#"
from typing import TypeIs, assert_type
class Cat:
    color: str
class Dog:
    pass
def is_cat(x: Cat | Dog) -> TypeIs[Cat]:
    return isinstance(x, Cat)
def f(x: Cat | Dog):
    if is_cat(x):
        assert_type(x, Cat)
    else:
        assert_type(x, Dog)
    "#,
);

testcase!(
    test_typeis_union,
    r#"
from typing import TypeIs, assert_type
class A: ...
class B: ...
class C: ...
def is_a_or_b(x: object) -> TypeIs[A | B]:
    return isinstance(x, A) or isinstance(x, B)
def f(x:  A | B | C, y: A | C):
    if is_a_or_b(x):
        assert_type(x, A | B)
    else:
        assert_type(x, C)
    if is_a_or_b(y):
        assert_type(y, A)
    else:
        assert_type(y, C)
    "#,
);

testcase!(
    test_typeis_type_intersection,
    r#"
from typing import TypeIs, assert_type, final
class Struct: ...
class Point(Struct): ...
@final
class Other: ...
def is_struct_type(tp: object) -> TypeIs[type[Struct]]: ...
def f(tp: type[Point] | type[Other]) -> None:
    if is_struct_type(tp):
        assert_type(tp, type[Point])
    else:
        assert_type(tp, type[Other])
    "#,
);

testcase!(
    test_typeis_any_keeps_definite_members,
    r#"
from typing import Any, TypeIs, assert_type, reveal_type

class A: ...
class B: ...

def is_any(x: object) -> TypeIs[Any]: ...

def f(x: A) -> None:
    if is_any(x):
        if isinstance(x, B):
            reveal_type(x)  # E: revealed type: A & B
    else:
        assert_type(x, A)
    "#,
);

// https://github.com/pyrefly-org/pyrefly/issues/5963
testcase!(
    test_typeis_keeps_type_arguments_over_any,
    r#"
from collections.abc import Awaitable
from typing import Any, TypeIs, assert_type, reveal_type

def isawaitable(x: object) -> TypeIs[Awaitable[Any]]: ...

def f(x: Awaitable[int] | int) -> None:
    if isawaitable(x):
        reveal_type(x)  # E: revealed type: Awaitable[int]
    else:
        assert_type(x, int)
    "#,
);

testcase!(
    test_typeis_union_keeps_typevar_member,
    r#"
from collections.abc import Awaitable
from typing import Any, TypeIs, reveal_type

def isawaitable(x: object) -> TypeIs[Awaitable[Any]]: ...

def f[V](x: Awaitable[V] | V) -> None:
    if isawaitable(x):
        reveal_type(x)  # E: revealed type: (Awaitable[Any] & V) | Awaitable[V]

def g[B: int](x: int | B) -> None:
    if isawaitable(x):
        reveal_type(x)  # E: revealed type: Awaitable[Any] & B
    "#,
);

testcase!(
    test_narrow_and,
    r#"
from typing import assert_type
foo: dict[str, str] = {}
if "foo" in foo and foo["foo"] is not "as":
    val = foo["foo"]
    assert_type(val, str)
"#,
);

testcase!(
    test_issubclass,
    r#"
from typing import assert_type, reveal_type
class A: ...
class B(A): ...
def f(x: type[B] | type[int]):
    if issubclass(x, A):
        reveal_type(x)  # E: type[(A & int) | B]
    else:
        assert_type(x, type[int])
    "#,
);

testcase!(
    test_issubclass_nondisjoint_classes,
    r#"
from typing import reveal_type

class A: ...
class B: ...

def f(x: type[A]):
    if issubclass(x, B):
        reveal_type(x)  # E: type[A & B]
    "#,
);

testcase!(
    test_issubclass_disjoint_classes,
    r#"
from typing import assert_type, Never
def f(x: type[int]):
    if issubclass(x, str):
        assert_type(x, Never)
    "#,
);

testcase!(
    test_call_after_issubclass,
    r#"
class A: ...
class B: ...
def f(x: type[A]):
    if issubclass(x, B):
        return x()
    "#,
);

testcase!(
    test_attribute_access_after_issubclass,
    r#"
from typing import assert_type
class A: ...
class B:
    b: int
def f(x: type[A]):
    if issubclass(x, B):
        assert_type(x.b, int)
    "#,
);

testcase!(
    test_issubclass_error,
    r#"
def f(x: int):
    if issubclass(x, int):  # E: Argument `int` is not assignable to parameter `cls` with type `type`
        return True
    "#,
);

testcase!(
    test_issubclass_bare_type,
    r#"
from typing import assert_type, Any

class Foo: ...

def test_bare_type(x: type) -> None:
    # `type` is equivalent to `type[Any]`, so issubclass can narrow it
    if issubclass(x, Foo):
        assert_type(x, type[Foo])

def test_type_any(x: type[Any]) -> None:
    if issubclass(x, Foo):
        assert_type(x, type[Foo])

def test_isinstance_then_issubclass(x: object) -> None:
    # Common pattern: check if x is a class, then check if it's a subclass of Foo
    if isinstance(x, type) and issubclass(x, Foo):
        assert_type(x, type[Foo])
    "#,
);

testcase!(
    test_issubclass_with_metaclass_instance,
    r#"
class ModelBase(type):
    pass

class Model(metaclass=ModelBase):
    pass

def validate_force_insert(cls: type, force_insert: tuple[object, ...]) -> None:
    for member in force_insert:
        if not isinstance(member, ModelBase):
            raise TypeError("not a model class")
        if not issubclass(cls, member):
            raise TypeError("not a base")
    "#,
);

testcase!(
    test_issubclass_typevar_object,
    r#"
from typing import TypeVar

class Foo:
    @classmethod
    def check(cls) -> None:
        ...

T = TypeVar("T", bound=type[object])

def needs_foo(cls: type[Foo]) -> None:
    cls.check()

def check(t: T) -> T:
    if issubclass(t, Foo):
        needs_foo(t)
        t.check()
        return t
    return t
    "#,
);

testcase!(
    test_isinstance_typevar_intersection,
    r#"
def test[T: int | str](value: T) -> T:
    if isinstance(value, int):
        return value
    else:
        return value
    "#,
);

testcase!(
    test_issubclass_typevar_nondisjoint_classes,
    r#"
from typing import reveal_type

class A: ...
class B: ...

def f[T: type[A]](x: T) -> T:
    if issubclass(x, B):
        reveal_type(x)  # E: type[B] & T
    return x
    "#,
);

testcase!(
    test_issubclass_typevar_disjoint_classes,
    r#"
from typing import assert_type, Never
def f[T: type[int]](x: T) -> T:
    if issubclass(x, str):
        assert_type(x, Never)
    return x
    "#,
);

testcase!(
    test_issubclass_typevar_union,
    r#"
from typing import assert_type, Never
def f1[T: type[str]](x: T | type[bytes]) -> T | type[bytes]:
    if issubclass(x, int):
        assert_type(x, Never)
    return x

def f2[T: type[str] | type[bytes]](x: T) -> T:
    if issubclass(x, int):
        assert_type(x, Never)
    return x
    "#,
);

testcase!(
    test_typeguard_instance_method,
    r#"
from typing import TypeGuard, assert_type
class C:
    def is_positive_int(self, x: object) -> TypeGuard[int]:
        return isinstance(x, int) and x > 0
def f(c: C, x: int | str):
    if c.is_positive_int(x):
        assert_type(x, int)
    "#,
);

testcase!(
    test_typeguard_generic_function,
    r#"
from typing import TypeGuard, assert_type
def f[T](x: object, y: T, z: T) -> TypeGuard[int]: ...
def f2[T](x: object, y: T) -> TypeGuard[T]: ...
def g(x: int | str):
    if f(x, 0, 0):
        assert_type(x, int)
    if f2(x, ""):
        assert_type(x, str)
    "#,
);

testcase!(
    test_typeguard_callable_object,
    r#"
from typing import TypeGuard, assert_type

class IsInt:
    def __call__(self, value: object) -> TypeGuard[int]:
        return isinstance(value, int)

is_int = IsInt()

def f(value: object):
    if is_int(value):
        assert_type(value, int)
    else:
        assert_type(value, object)

def g(value: int | str):
    if not is_int(value):
        assert_type(value, int | str)
    else:
        assert_type(value, int)
    "#,
);

testcase!(
    test_typeis_callable_object,
    r#"
from typing import TypeIs, assert_type

class IsInt:
    def __call__(self, value: object) -> TypeIs[int]:
        return isinstance(value, int)

is_int = IsInt()

def f(value: object):
    if is_int(value):
        assert_type(value, int)

def g(value: int | str):
    if not is_int(value):
        assert_type(value, str)
    else:
        assert_type(value, int)
    "#,
);

testcase!(
    test_callable_object_generic_predicates,
    r#"
from typing import Protocol, TypeGuard, TypeIs, assert_type

class IsInstance[T]:
    def __call__(self, value: object) -> TypeIs[T]: ...

class IsInt(IsInstance[int]):
    pass

class Predicate[T](Protocol):
    def __call__(self, value: object) -> TypeGuard[T]: ...

def f(value: int | str, is_str: Predicate[str]):
    if IsInt()(value):
        assert_type(value, int)
    else:
        assert_type(value, str)
    if is_str(value):
        assert_type(value, str)
    else:
        assert_type(value, int | str)
    "#,
);

testcase!(
    test_callable_object_overloaded_typeis,
    r#"
from typing import TypeIs, assert_type, overload

class IsInstance:
    @overload
    def __call__(self, value: object, kind: type[int]) -> TypeIs[int]: ...
    @overload
    def __call__(self, value: object, kind: type[str]) -> TypeIs[str]: ...
    def __call__(self, value: object, kind: type) -> bool:
        return isinstance(value, kind)

def f(value: int | str, is_instance: IsInstance):
    if is_instance(value, int):
        assert_type(value, int)
    else:
        assert_type(value, str)
    if is_instance(value, str):
        assert_type(value, str)
    else:
        assert_type(value, int)
    "#,
);

testcase!(
    test_callable_object_generic_self,
    r#"
from typing import Self, TypeIs, assert_type

class IsInstance:
    def __call__[T](self, value: object, kind: type[T]) -> TypeIs[T]:
        return isinstance(value, kind)

    def check(self: Self, value: int | str):
        if self(value, int):
            assert_type(value, int)
        else:
            assert_type(value, str)
    "#,
);

testcase!(
    test_typeis_bound_typevar_callable_object,
    r#"
from typing import TypeIs, assert_type

class IsInt:
    def __call__(self, value: object) -> TypeIs[int]: ...

def f[T: IsInt](is_int: T, value: int | str):
    if is_int(value):
        assert_type(value, int)
    else:
        assert_type(value, str)
    "#,
);

testcase!(
    test_typeis_union_of_callable_objects,
    r#"
from typing import TypeIs, assert_type

class IsInt1:
    def __call__(self, value: object) -> TypeIs[int]: ...

class IsInt2:
    def __call__(self, value: object) -> TypeIs[int]: ...

def f(is_int: IsInt1 | IsInt2, value: int | str):
    if is_int(value):
        assert_type(value, int)
    else:
        assert_type(value, str)
    "#,
);

testcase!(
    test_overload_mixing_typeis_and_typeguard,
    r#"
from typing import TypeGuard, TypeIs, assert_type, overload

@overload
def check(value: object, kind: type[int]) -> TypeIs[int]: ...
@overload
def check(value: object, kind: type[str]) -> TypeGuard[str]: ...
def check(value: object, kind: type) -> bool: ...

def f(value: int | str):
    if check(value, str):
        assert_type(value, str)
    else:
        assert_type(value, int | str)
    if check(value, int):
        assert_type(value, int)
    else:
        assert_type(value, str)
    "#,
);

testcase!(
    test_implicit_else,
    r#"
from typing import assert_type
def f(x: int | None):
    if not x:
        return
    assert_type(x, int)
    "#,
);

testcase!(
    test_narrowed_elif_test,
    r#"
def f(x: int | None, y: bool):
    if not x:
        pass
    elif x > 42:
        pass
"#,
);

testcase!(
    test_narrow_comprehension,
    r#"
from typing import assert_type
def f(xs: list[int | None]):
    ys = [x for x in xs if x]
    assert_type(ys, list[int])
"#,
);

// Note: the narrowing code isn't actually what's giving us this behavior,
// it comes from flow-aware type information taking precedence over static
// annotations. But the end result is narrowing behavior.
testcase!(
    test_assignment_and_narrowing,
    r#"
from typing import assert_type, Literal
def foo(x: int | str):
    y: int | str = x
    assert_type(x, int | str)
    assert_type(y, int | str)
    x = 42
    y = 42
    assert_type(x, Literal[42])
    assert_type(y, Literal[42])
    "#,
);

testcase!(
    test_bad_typeguard_return,
    r#"
from typing import TypeGuard
def f(x) -> TypeGuard[str]:
    return "oops"  # E: Returned type `Literal['oops']` is not assignable to expected return type `bool` of type guard functions
def g(x) -> TypeGuard[str]:  # E: Function declared to return `TypeGuard[str]` but is missing an explicit `return`
    pass
    "#,
);

testcase!(
    test_isinstance_any_second,
    r#"
from typing import Any
def f(x: int | str, y: Any):
    if isinstance(x, y):
        pass
    "#,
);

testcase!(
    test_isinstance_any_literally,
    r#"
from typing import Any
def f(x: int | str):
    if isinstance(x, Any): # E: Expected class object, got `Any`
        pass
    "#,
);

testcase!(
    test_isinstance_any_first,
    r#"
from typing import Any, assert_type
def f(x: Any):
    if isinstance(x, bool):
        assert_type(x, bool)
    else:
        assert_type(x, Any)
"#,
);

testcase!(
    test_listcomp_if_control_flow,
    r#"
class C: pass
class D(C): pass
def accepts_d(x: D) -> None: pass
def f(x: list[C], z: C):
    if accepts_d(z) and isinstance(z, D):  # E: Argument `C` is not assignable to parameter `x` with type `D`
        pass  # E: This code is unreachable
    [y for y in x if (accepts_d(y) and isinstance(y, D))]  # E: Argument `C` is not assignable to parameter `x` with type `D` in function `accepts_d`
    [None for y in x if C.error]  # E: Class `C` has no class attribute `error`
    "#,
);

testcase!(
    test_unittest_assert,
    r#"
from typing import assert_type
from unittest import TestCase
def foo() -> int | None: ...
class MyTest(TestCase):
    def test_true(self) -> None:
        x = foo()
        self.assertTrue(x is not None)
        assert_type(x, int)

    def test_false(self) -> None:
        x = foo()
        self.assertFalse(x is None)
        assert_type(x, int)
"#,
);

testcase!(
    test_unittest_assert_none,
    r#"
from typing import assert_type
from unittest import TestCase
def foo() -> int | None: ...
class MyTest(TestCase):
    def test_is_none(self) -> None:
        x = foo()
        self.assertIsNone(x)
        assert_type(x, None)

    def test_is_not_none(self) -> None:
        x = foo()
        self.assertIsNotNone(x)
        assert_type(x, int)
"#,
);

testcase!(
    test_unittest_assert_isinstance,
    r#"
from typing import assert_type
from unittest import TestCase
def foo() -> int | None: ...
class MyTest(TestCase):
    def test_is_instance(self) -> None:
        x = foo()
        self.assertIsInstance(x, int)
        assert_type(x, int)

    def test_is_not_instance(self) -> None:
        x = foo()
        self.assertNotIsInstance(x, int)
        assert_type(x, None)
"#,
);

testcase!(
    test_unittest_assert_equal,
    r#"
from typing import assert_type, Literal
from unittest import TestCase
def foo() -> Literal[0, 1]: ...
class MyTest(TestCase):
    def test_equal_left(self) -> None:
        x = foo()
        self.assertEqual(x, 0)
        assert_type(x, Literal[0])

    def test_equal_right(self) -> None:
        x = foo()
        self.assertEqual(0, x)
        assert_type(x, Literal[0])

    def test_not_equal_left(self) -> None:
        x = foo()
        self.assertNotEqual(x, 0)
        assert_type(x, Literal[1])

    def test_not_equal_right(self) -> None:
        x = foo()
        self.assertNotEqual(0, x)
        assert_type(x, Literal[1])
"#,
);

testcase!(
    test_unittest_assert_is,
    r#"
from typing import assert_type, Literal
from unittest import TestCase
def foo() -> bool: ...
class MyTest(TestCase):
    def test_is_left(self) -> None:
        x = foo()
        self.assertIs(x, True)
        assert_type(x, Literal[True])

    def test_is_right(self) -> None:
        x = foo()
        self.assertIs(True, x)
        assert_type(x, Literal[True])

    def test_is_not_left(self) -> None:
        x = foo()
        self.assertIsNot(x, True)
        assert_type(x, Literal[False])

    def test_is_not_right(self) -> None:
        x = foo()
        self.assertIsNot(True, x)
        assert_type(x, Literal[False])
"#,
);

testcase!(
    test_unittest_assert_in,
    r#"
from typing import assert_type, Literal
from unittest import TestCase
def foo() -> Literal[1, 2, 3]: ...
class MyTest(TestCase):
    def test_in(self) -> None:
        x = foo()
        self.assertIn(x, [1, 2])
        assert_type(x, Literal[1, 2])

    def test_not_in(self) -> None:
        x = foo()
        self.assertNotIn(x, [1, 2])
        assert_type(x, Literal[3])
"#,
);

testcase!(
    test_in_mapping_narrows_key,
    r#"
from typing import assert_type

def parse_resource_id() -> tuple[str, str] | tuple[None, None]: ...

def lookup_resource(registry: dict[str, str]) -> str | None:
    kind, _obj_id = parse_resource_id()
    if kind not in registry:
        return None
    assert_type(kind, str)
    return registry[kind]
"#,
);

testcase!(
    test_in_mapping_preserves_operand_type,
    r#"
from typing import Any, Generic, Literal, Mapping, TypeVar, assert_type

T = TypeVar("T")

class Task(Generic[T]):
    pass

def test_any(x: Literal[1] | str, values: dict[Any, int], mapping: Mapping[Any, int]) -> None:
    if x in values:
        assert_type(x, Literal[1] | str)
    if x in mapping:
        assert_type(x, Literal[1] | str)

def test_object(x: str | None, values: dict[object, int], mapping: Mapping[object, int]) -> None:
    if x in values:
        assert_type(x, str | None)
    if x in mapping:
        assert_type(x, str | None)

def test_any_union(x: Literal[1] | bytes, values: dict[Any | str, int], mapping: Mapping[Any | str, int]) -> None:
    if x in values:
        assert_type(x, Literal[1] | bytes)
    if x in mapping:
        assert_type(x, Literal[1] | bytes)

def test_nested_any(x: Task[int], values: dict[Task[Any], int], mapping: Mapping[Task[Any], int]) -> None:
    if x in values:
        assert_type(x, Task[int])
    if x in mapping:
        assert_type(x, Task[int])

def test_gradual_operand(x: Task[Any], values: dict[Task[int], int], mapping: Mapping[Task[int], int]) -> None:
    if x in values:
        assert_type(x, Task[Any])
    if x in mapping:
        assert_type(x, Task[Any])

def test_key_narrowing(x: str | None, values: dict[str, int], mapping: Mapping[str, int]) -> None:
    if x in values:
        assert_type(x, str)
        assert_type(values[x], int)
    if x not in mapping:
        return
    assert_type(x, str)
    assert_type(mapping[x], int)
"#,
);

testcase!(
    test_in_mapping_preserves_any_operand,
    r#"
from typing import Any, Mapping, assert_type

def test_explicit_any(x: Any, values: dict[str, int], mapping: Mapping[str, int]) -> None:
    if x in values:
        assert_type(x, Any)
    if x in mapping:
        assert_type(x, Any)
    if x not in values:
        return
    assert_type(x, Any)

def test_implicit_any(x, values: dict[str, int], mapping: Mapping[str, int]) -> None:
    if x in values:
        assert_type(x, Any)
    if x in mapping:
        assert_type(x, Any)
    if x not in mapping:
        return
    assert_type(x, Any)
"#,
);

testcase!(
    bug = "Mapping membership does not preserve numeric equality",
    test_in_mapping_numeric_equality,
    r#"
from typing import Mapping, assert_type

def test(x: float | None, values: dict[int, str], mapping: Mapping[int, str]) -> None:
    # A float can equal an integer key. For example, 1.0 in {1: ""} is true.
    if x in values:
        assert_type(x, int)
    if x in mapping:
        assert_type(x, int)
"#,
);

testcase!(
    test_in_named_builtin_container_narrows_element_type,
    r#"
from collections import deque
from typing import assert_type

def test_set(x: str | None, values: set[str]) -> None:
    if x in values:
        assert_type(x, str)

def test_frozenset(x: str | None, values: frozenset[str]) -> None:
    if x in values:
        assert_type(x, str)

def test_list(x: str | None, values: list[str]) -> None:
    if x in values:
        assert_type(x, str)

def test_deque(x: str | None, values: deque[str]) -> None:
    if x in values:
        assert_type(x, str)
"#,
);

testcase!(
    test_in_arbitrary_contains_preserves_input_type,
    r#"
from collections.abc import Container, Iterable, Iterator, Sequence, Set as AbstractSet
from typing import assert_type

class StringContainer(Container[str]):
    def __contains__(self, value: object) -> bool:
        return True

class StringIterable(Iterable[str]):
    def __iter__(self) -> Iterator[str]: ...

    def __contains__(self, value: object) -> bool:
        return True

def test_sequence(x: str | None, values: Sequence[str]) -> None:
    if x in values:
        assert_type(x, str | None)

def test_abstract_set(x: str | None, values: AbstractSet[str]) -> None:
    if x in values:
        assert_type(x, str | None)

def test_custom_iterable(x: str | None, values: StringIterable) -> None:
    if x in values:
        assert_type(x, str | None)

def test_custom_container(x: str | None, values: StringContainer) -> None:
    if x in values:
        assert_type(x, str | None)
"#,
);

testcase!(
    test_in_bytes_preserves_supported_operand_types,
    r#"
from typing import assert_type

def test_bytes(x: bytes | int, values: bytes) -> None:
    if x in values:
        assert_type(x, bytes | int)
"#,
);

testcase!(
    test_in_named_mapping_and_tuple_narrowing,
    r#"
from typing import assert_type

def test_mapping_control(x: str | None, values: dict[str, int]) -> None:
    if x in values:
        assert_type(x, str)

def test_tuple_control(x: str | None, values: tuple[str, ...]) -> None:
    if x in values:
        assert_type(x, str)
"#,
);

testcase!(
    test_in_named_container_control_flow,
    r#"
from collections.abc import Container
from typing import assert_type

def test_not_in(x: str | None, values: set[str]) -> None:
    # not in does not narrow because x could simply be absent from values.
    if x not in values:
        assert_type(x, str | None)
    else:
        assert_type(x, str)

def test_union_element(x: str | int | None, values: set[str | int]) -> None:
    if x in values:
        assert_type(x, int | str)

def test_nullable_element(x: str | None, values: Container[str | None]) -> None:
    if x in values:
        assert_type(x, str | None)
"#,
);

// assert_type treats gradual Any alternatives as equivalent.
testcase!(
    test_in_named_container_preserves_gradual_types,
    r#"
from collections.abc import Container
from typing import Any, Generic, TypeVar, assert_type, reveal_type

T = TypeVar("T")

class Task(Generic[T]):
    def result(self) -> T: ...

def test_any_element(x: str | None, values: Container[Any]) -> None:
    if x in values:
        assert_type(x, str | None)

def test_nested_any(event_task: Task[Any], bool_task: Task[bool]) -> None:
    done = {event_task, bool_task}
    if event_task not in done:
        return
    reveal_type(event_task)  # E: Task[Any]
"#,
);

// Equality can hold across disjoint numeric or bytes-like types, so narrowing
// keeps the wider operand instead of the element type.
testcase!(
    test_in_named_container_respects_equality,
    r#"
from typing import Generic, Literal, LiteralString, NewType, TypeVar, assert_type

ObjectId = NewType("ObjectId", bytes)
T = TypeVar("T")

class GenericId(int, Generic[T]):
    pass

class User:
    pass

def test_newtype(x: bytes | None, values: set[ObjectId]) -> None:
    if x in values:
        assert_type(x, bytes)

def test_builtin_subclass(x: int | None, values: set[GenericId[User]]) -> None:
    if x in values:
        assert_type(x, int)

def test_numeric(x: float | None, values: set[int]) -> None:
    if x in values:
        assert_type(x, float)

def test_bool(x: bool | None, values: set[int]) -> None:
    if x in values:
        assert_type(x, bool)

def test_literal(x: str | None, values: set[Literal["x"]]) -> None:
    if x in values:
        assert_type(x, Literal["x"])

def test_literal_string(x: str | None, values: set[LiteralString]) -> None:
    if x in values:
        assert_type(x, LiteralString)
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/5178
testcase!(
    test_positive_equality_non_literal,
    r#"
from datetime import date
from typing import Any, assert_type

def test_assert(x: date | None) -> None:
    assert x == date(2024, 1, 3)
    assert_type(x, date)

def test_branch(x: date | None, y: date) -> None:
    if x == y:
        assert_type(x, date)
    else:
        assert_type(x, date | None)

def test_not_equal(x: date | None, y: date) -> None:
    if x != y:
        assert_type(x, date | None)
    else:
        assert_type(x, date)

def test_optional(x: date | None, y: date | None) -> None:
    if x == y:
        assert_type(x, date | None)

def test_any(x: date | None, y: Any) -> None:
    if x == y:
        assert_type(x, date | None)

def test_object(x: date | None, y: object) -> None:
    if x == y:
        assert_type(x, date | None)

def test_numeric(x: float | None, y: int) -> None:
    if x == y:
        assert_type(x, float)

def test_bytes_like(x: bytearray | None, y: bytes) -> None:
    if x == y:
        assert_type(x, bytearray)

class EqualToInt:
    def __eq__(self, other: object) -> bool:
        return isinstance(other, int)

def test_custom_equality(x: EqualToInt | int | None, y: int) -> None:
    if x == y:
        assert_type(x, EqualToInt | int)

class Event:
    when: date | None

def test_attribute(event: Event) -> None:
    assert event.when == date(2024, 1, 3)
    assert_type(event.when, date)
"#,
);

testcase!(
    test_positive_equality_preserves_any_base,
    r#"
from typing import Any, reveal_type
from unresolved_lib import Base  # type: ignore

class C(Base): ...
class ExplicitAny(Any): ...

def test_unresolved_base(x: C, y: int) -> None:
    if x == y:
        reveal_type(x)  # E: revealed type: C

def test_explicit_any_base(x: ExplicitAny, y: int) -> None:
    if x == y:
        reveal_type(x)  # E: revealed type: ExplicitAny

def test_optional_any_base(x: C | None, y: int) -> None:
    if x == y:
        reveal_type(x)  # E: revealed type: C
"#,
);

testcase!(
    test_positive_equality_typevar,
    r#"
from typing import TypeVar, assert_type

T = TypeVar("T")

def test_unbound(x: int | None, y: T) -> T:
    if x == y:
        assert_type(x, int | None)
    return y

def test_union(x: int | None, y: T | str) -> T | str:
    if x == y:
        assert_type(x, int | None)
    return y

def test_bound[T: int | None](x: int | None, y: T) -> T:
    if x == y:
        assert_type(x, int | None)
    return y

def test_constraints[T: (int, None)](x: int | None, y: T) -> T:
    if x == y:
        assert_type(x, int | None)
    return y

def test_non_optional_bound[T: int](x: int | None, y: T) -> T:
    if x == y:
        assert_type(x, int)
    return y

def test_non_optional_constraints[T: (int, str)](x: int | None, y: T) -> T:
    if x == y:
        assert_type(x, int)
    return y

def test_typevar_subject(x: T, y: int) -> T:
    if x == y:
        assert_type(x, T)
    return x
"#,
);

testcase!(
    test_positive_equality_preserves_compatible_disjoint_types,
    r#"
from enum import IntEnum
from typing import Literal, NewType, assert_type

UserId = NewType("UserId", str)

class Number(IntEnum):
    ONE = 1

class StrSubclass(str):
    pass

def test_numeric(x: float | None) -> None:
    if x == 1:
        assert_type(x, float)

def test_bool(x: bool | None) -> None:
    if x == 1:
        assert_type(x, bool)

def test_incompatible_groups(x: Literal["x"] | int) -> None:
    if x == 1:
        assert_type(x, Literal[1])

def test_bytes_like(x: bytearray | None) -> None:
    if x == b"x":
        assert_type(x, bytearray)

def test_literal(x: str | None) -> None:
    if x == "x":
        assert_type(x, Literal["x"])

def test_str_subclass(x: StrSubclass | None) -> None:
    if x == "x":
        assert_type(x, StrSubclass)

def test_newtype(x: UserId | None) -> None:
    if x == "admin":
        assert_type(x, UserId)

def test_int_enum(x: Literal[Number.ONE] | None) -> None:
    if x == 1:
        assert_type(x, Literal[Number.ONE])

def test_int_enum_reverse(x: int | None) -> None:
    if x == Number.ONE:
        assert_type(x, int)
"#,
);

testcase!(
    bug = "Integer equality narrowing drops equal bool literals",
    test_positive_equality_int_literal_drops_bool,
    r#"
from typing import Literal, assert_type

def f(x: int) -> None:
    if x == 1:
        assert_type(x, Literal[1])
"#,
);

// Make sure we catch illegal arguments to isinstance and issubclass even when we aren't narrowing.
testcase!(
    test_validate_class_object_no_narrow,
    r#"
def f(x):
    return isinstance(x, list[int])  # E: Expected class object
def g(x):
    return issubclass(x, list[int])  # E: Expected class object
    "#,
);

testcase!(
    test_isinstance_type_typevar,
    r#"
from typing import assert_type
def f[T](x, y: type[T]) -> T:
    if isinstance(x, y):
        return x
    raise ValueError()
    "#,
);

testcase!(
    test_isinstance_type_self,
    r#"
from typing import Self, TypeGuard
class A:
    def f(self, x) -> TypeGuard[Self]:
        return isinstance(x, type(self))
    "#,
);

testcase!(
    test_or_negation,
    r#"
from typing import assert_type
def f(x: int | None, y: int | None):
    if x is None or y is None:
        pass
    else:
        assert_type(x, int)
        assert_type(y, int)
"#,
);

testcase!(
    test_narrow_to_anonymous_intersection,
    r#"
from typing import reveal_type
class A: pass
class B: pass
class C(A, B): pass  # not used, but demonstrates why the narrow is not Never
def f(x: A):
    if isinstance(x, B):
        reveal_type(x)  # E: A & B
"#,
);

testcase!(
    test_narrow_to_anonymous_intersection2,
    r#"
from typing import assert_type
class A:
    x: int
class B:
    y: str
def f(x: A) -> A:
    assert isinstance(x, B)
    assert_type(x.x, int)
    assert_type(x.y, str)
    return x
    "#,
);

testcase!(
    test_keep_anonymous_intersection_after_flow_merge,
    r#"
from typing import reveal_type
class A: ...
class B: ...
def f(a: A):
    assert isinstance(a, B)
    if hasattr(a, "value") and a.value is None:
        raise ValueError()
    reveal_type(a) # E: A & B
    "#,
);

testcase!(
    test_anonymous_intersection_with_union,
    r#"
class A: ...
class B: ...
class C: ...
def f(a: A | B):
    assert isinstance(a, C)
    g(a)
def g(a: A | B): ...
    "#,
);

testcase!(
    test_typed_dict_and_dict,
    r#"
from typing import TypedDict
class A(TypedDict):
    x: int
def f(a: A | list[int]):
    if isinstance(a, dict):
        return a["x"]
    "#,
);

testcase!(
    test_nested_or_with_multiple_vars,
    r#"
from typing import assert_type
class Foo: pass
class Bar(Foo): pass
def f(x: object, y: object) -> None:
    if isinstance(x, Bar) or (isinstance(y, Foo) and isinstance(x, Foo)):
        assert_type(x, Bar | Foo)
        assert_type(y, Foo | object)
    else:
        assert_type(x, object)
        assert_type(y, object)
"#,
);

testcase!(
    test_narrow_in,
    r#"
from typing import Literal, assert_type, Never
from enum import Enum
class Color(Enum):
    RED = 1
    GREEN = 2
    BLUE = 3
def test(x: Literal["foo", 1] | Color | bool | None, y: object, z: Literal["f", "g"]) -> None:
    if x in (1, Color.RED, True):
        assert_type(x, Literal[1, Color.RED, True])
    else:
        assert_type(x, Literal["foo", Color.BLUE, Color.GREEN, False] | None)
    if x in [1, 2, 3, 4]:
        assert_type(x, Literal[1])
    if x in [2, 3, 4]:
        assert_type(x, Never)
    if x in [y, 1]:
        # we only narrow if the list only contains literals
        assert_type(x, Literal["foo", 1, Color.BLUE, Color.GREEN, Color.RED] | bool | None)
    if z in "foo":
        # we only narrow if the RHS is a list, set, tuple literal
        assert_type(z, Literal["f", "g"])
    if y in {1, Color.RED, True}:
        assert_type(y, Literal[1, Color.RED, True])
    else:
        assert_type(y, object)

def test_type_objects(x: type[object]) -> None:
    if x in (int, float):
        assert_type(x, type[int] | type[float])

def test_type_objects_not_in(x: type[int] | type[float] | type[str]) -> None:
    if x not in (int, float):
        assert_type(x, type[int] | type[float] | type[str])
    else:
        assert_type(x, type[int] | type[float])

def test_type_objects_in_union(x: type[int] | type[float] | type[str]) -> None:
    if x in (int, float):
        assert_type(x, type[int] | type[float])
    else:
        assert_type(x, type[int] | type[float] | type[str])

def test_type_objects_mixed_with_literals(x: type[int] | type[float] | None, y: Literal[1] | type[int] | type[str]) -> None:
    if x in (int, None):
        assert_type(x, type[int] | None)
    else:
        assert_type(x, type[int] | type[float])
    if y in (1, int):
        assert_type(y, Literal[1] | type[int])
    else:
        assert_type(y, type[int] | type[str])

def test_tuple_of_literal_alias(severity: str) -> None:
    from typing import cast, get_args

    SeverityLevel = Literal["light", "minor", "major"]
    SEVERITY_LEVELS = cast(tuple[SeverityLevel, ...], get_args(SeverityLevel))
    if severity in SEVERITY_LEVELS:
        assert_type(severity, SeverityLevel)
"#,
);

testcase!(
    test_narrow_in_with_metaclass,
    r#"
class FruitMeta(type):
    ...

class Fruit(metaclass=FruitMeta):
    ...

class Banana(Fruit):
    ...

class Grape(Fruit):
    ...

def foo(_a: FruitMeta) -> None:
    return None

def main(a: type[Fruit]) -> None:
    if a in (Banana,):
        foo(a)
    if a in (Grape, Banana):
        foo(a)
"#,
);

testcase!(
    test_narrow_in_with_starred,
    r#"
from typing import Literal, assert_type

def test(x: Literal["a", "b", "c", "d"]) -> None:
    y = ["a", "b"]
    # Starred expressions in `in` checks should not cause type errors,
    # and should not narrow (since we can't know all values at compile time)
    if x in [*y, "c"]:
        assert_type(x, Literal["a", "b", "c", "d"])
    if x not in [*y, "c"]:
        assert_type(x, Literal["a", "b", "c", "d"])

    # Also test in ternary expression
    z = "yes" if x in [*y, "c"] else "no"
    assert_type(z, Literal["yes", "no"])
"#,
);

testcase!(
    test_narrow_in_frozenset_literal_iterable,
    r#"
from typing import assert_type, Literal, Never, TypedDict

VALUES = dict(
    autoremove="The following packages will be REMOVED",
    autoclean="Del ",
)

def cleanup(operation: str | None = None) -> bool:
    if operation not in frozenset(["autoremove", "autoclean"]):
        raise AssertionError(f"Bad operation: {operation}")
    return VALUES[operation] in "some output"

def positive_narrowing(x: int | str) -> None:
    if x in frozenset([1, 2]):
        assert_type(x, Literal[1, 2])

def tuple_arg(x: int | str) -> None:
    if x in frozenset((1, 2)):
        assert_type(x, Literal[1, 2])

def set_arg(x: int | str) -> None:
    if x in frozenset({1, 2}):
        assert_type(x, Literal[1, 2])

def set_constructor(x: int | str) -> None:
    if x in set([1, 2]):
        assert_type(x, Literal[1, 2])

def list_constructor(x: int | str) -> None:
    if x in list((1, 2)):
        assert_type(x, Literal[1, 2])

def tuple_constructor(x: int | str) -> None:
    if x in tuple([1, 2]):
        assert_type(x, Literal[1, 2])

def empty_frozenset(x: int | str) -> None:
    if x in frozenset():
        assert_type(x, Never)

def qualified_builtins_frozenset(x: int | str) -> None:
    import builtins
    if x in builtins.frozenset([1, 2]):
        assert_type(x, Literal[1, 2])

def non_literal_arg(x: int | str) -> None:
    y = [1, 2]
    if x in frozenset(y):
        # frozenset(y) still has type frozenset[int], so x narrows to int.
        assert_type(x, int)
"#,
);

testcase!(
    test_narrow_len,
    r#"
from typing import assert_type, Never, NamedTuple
class NT(NamedTuple):
    x: int
    y: int
def test(x: tuple[int, int], y: tuple[int, *tuple[int, ...], int], z: tuple[int, ...], nt: NT) -> None:
    if len(x) == 2:
        assert_type(x, tuple[int, int])
    else:
        assert_type(x, Never)
    if len(x) == 1:
        assert_type(x, Never)
    else:
        assert_type(x, tuple[int, int])
    if len(x) != 1:
        assert_type(x, tuple[int, int])
    if len(x) == x[0]:
        # only narrow if RHS is a literal
        assert_type(x, tuple[int, int])
    if len(y) == 2:
        assert_type(y, tuple[int, int])
    else:
        assert_type(y, tuple[int, *tuple[int, ...], int])
    if len(y) == 3:
        assert_type(y, tuple[int, int, int])
    if len(y) == 1:
        # this can never be true, since y has 2 concrete elements in the prefix/suffix
        assert_type(y, Never)
    if len(z) == 1:
        assert_type(z, tuple[int])
    else:
        assert_type(z, tuple[int, ...])
    if len(z) == 3:
        assert_type(z, tuple[int, int, int])
    if len(z) == 2 or len(z) == 3:
        assert_type(z, tuple[int, int] | tuple[int, int, int])
    if len(nt) == 2:
        assert_type(nt, NT)
    else:
        assert_type(nt, Never)
    if len(nt) == 1:
        assert_type(nt, Never)
    else:
        assert_type(nt, NT)
    u: tuple[int, int] | tuple[int, *tuple[int, ...], int] | tuple[int, ...] = tuple(x)
    if len(u) > 1:
        assert_type(u, tuple[int, int] | tuple[int, *tuple[int, ...], int] | tuple[int, ...])
    else:
        assert_type(u, tuple[int, ...])
    if len(u) >= 1:
        assert_type(u, tuple[int, int] | tuple[int, *tuple[int, ...], int] | tuple[int, ...])
    else:
        assert_type(u, tuple[int, ...])
    if len(u) >= 0:
        assert_type(u, tuple[int, int] | tuple[int, *tuple[int, ...], int] | tuple[int, ...])
    else:
        assert_type(u, Never)
    if len(u) > 0:
        assert_type(u, tuple[int, int] | tuple[int, *tuple[int, ...], int] | tuple[int, ...])
    else:
        assert_type(u, tuple[int, ...])
    if len(u) < 1:
        assert_type(u, tuple[int, ...])
    else:
        assert_type(u, tuple[int, int] | tuple[int, *tuple[int, ...], int] | tuple[int, ...])
    if len(u) <= 1:
        assert_type(u, tuple[int, ...])
    else:
        assert_type(u, tuple[int, int] | tuple[int, *tuple[int, ...], int] | tuple[int, ...])
    if len(u) <= 0:
        assert_type(u, tuple[int, ...])
    else:
        assert_type(u, tuple[int, int] | tuple[int, *tuple[int, ...], int] | tuple[int, ...])
    if len(u) < 0:
        assert_type(u, Never)
    else:
        assert_type(u, tuple[int, int] | tuple[int, *tuple[int, ...], int] | tuple[int, ...])
"#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/1616
testcase!(
    test_dict_literal_key_isinstance_narrowing,
    r#"
from typing import Literal, assert_type
def get_value(x: dict[Literal["value"], int] | int) -> int | None:
    if isinstance(x, dict):
        return x.get("value")
    assert_type(x, int)
    return x
    "#,
);

testcase!(
    test_isinstance_loop,
    r#"
from typing import assert_type, Any

def f(x: Any, ty: type[str], xs: Any):
    for _ in xs:
        if isinstance(x, ty):
            assert_type(x, str)
"#,
);

testcase!(
    test_isinstance_tuple_object,
    r#"
from typing import assert_type

def f(expr):
    tys = {str: "test", int: 1}
    if isinstance(expr, tuple(tys.keys())):
        assert_type(expr, int | str)
"#,
);

testcase!(
    test_issubclass_unknown_type,
    r#"
def f(a_type, handlers, type2):
    for _ in handlers:
        if issubclass(a_type, type2):
            pass
    "#,
);

testcase!(
    test_isinstance_uniontype,
    r#"
import types

def f(x, y: types.UnionType):
    isinstance(x, y)
"#,
);

testcase!(
    test_isinstance_selftype,
    r#"
from typing import reveal_type

class Foo:
    @classmethod
    def foo(cls, x):
        if isinstance(x, cls):
            reveal_type(x) # E: revealed type: Self@Foo
"#,
);

testcase!(
    test_isinstance_unpacked_tuple,
    r#"
from typing import assert_type

def f(x, y):
    isinstance(x, (str, *y))

def g(x, y: tuple[type[int], type[str]]):
    if isinstance(x, (bool, *y)):
        assert_type(x, bool | int | str)
"#,
);

testcase!(
    test_isinstance_dict_narrows_typed_dict,
    r#"
from typing import TypedDict
class Config[T](TypedDict): pass
def initialize[T](spec: T | type[T] | Config[T], /) -> T:
    if isinstance(spec, type):
        raise NotImplementedError
    if isinstance(spec, dict):
        raise NotImplementedError
    return spec
"#,
);

testcase!(
    test_isinstance_dict_narrows_typed_dict_branches,
    r#"
from typing import TypedDict, assert_type
class Config(TypedDict): pass
def f(spec: int | Config) -> None:
    if isinstance(spec, dict):
        assert_type(spec, Config)
    else:
        assert_type(spec, int)
"#,
);

testcase!(
    test_isinstance_typed_dict_mutablemapping_and_mapping,
    r#"
from typing import TypedDict, Mapping, MutableMapping, assert_type
class Config(TypedDict): pass
def f(spec: int | Config) -> None:
    if isinstance(spec, MutableMapping):
        assert_type(spec, Config)
    else:
        assert_type(spec, int)
def g(spec: int | Config) -> None:
    # Mapping already worked (a TypedDict is assignable to read-only Mapping);
    # this is the no-regression check.
    if isinstance(spec, Mapping):
        assert_type(spec, Config)
    else:
        assert_type(spec, int)
"#,
);

testcase!(
    test_isinstance_typed_dict_unrelated_class_does_not_narrow,
    r#"
from typing import TypedDict, assert_type, Never
class Config(TypedDict): pass
def f(spec: Config) -> None:
    # A TypedDict is not an int at runtime, so the positive branch is Never
    # and the negative branch keeps the full TypedDict.
    if isinstance(spec, int):
        assert_type(spec, Never)
    else:
        assert_type(spec, Config)
"#,
);

testcase!(
    test_isinstance_dict_non_typeddict_unchanged,
    r#"
from typing import assert_type, Never
def f(x: int | str) -> None:
    # Guards against an over-broad change: non-TypedDict narrowing is untouched.
    if isinstance(x, dict):
        assert_type(x, Never)
    else:
        assert_type(x, int | str)
"#,
);

testcase!(
    test_isinstance_typed_dict_runtime_checkable_protocol,
    r#"
from typing import TypedDict, Protocol, runtime_checkable, Iterable, assert_type
@runtime_checkable
class HasKeys(Protocol):
    def keys(self) -> Iterable[str]: ...
class Config(TypedDict): pass
def f(spec: int | Config) -> None:
    # A TypedDict structurally satisfies a method protocol it implements (dict has
    # `keys()`), so the `dict`-runtime-class shortcut must NOT fire for protocol
    # targets: it defers to structural narrowing, which keeps Config positive.
    if isinstance(spec, HasKeys):
        assert_type(spec, Config)
    else:
        assert_type(spec, int)
"#,
);

testcase!(
    test_typeguard_argument_number,
    r#"
from typing import TypeGuard

def guard_no_arg() -> TypeGuard[int]: # E: Type guard functions must accept at least one positional argument
    return True

def guard_one_arg(x) -> TypeGuard[int]:
    return True

def guard_two_args(x, y) -> TypeGuard[int]:
    return True

def guard_kw_arg(*, x) -> TypeGuard[int]: # E: Type guard functions must accept at least one positional argument
    return True

class C:
    def guard_no_arg(self) -> TypeGuard[int]: # E: Type guard functions must accept at least one positional argument
        return True

    def guard_one_arg(self, x) -> TypeGuard[int]:
        return True

    def guard_two_args(self, x, y) -> TypeGuard[int]:
        return True

    def guard_kw_arg(self, *, x) -> TypeGuard[int]: # E: Type guard functions must accept at least one positional argument
        return True

    @classmethod
    def guard_no_arg_cls(cls) -> TypeGuard[int]: # E: Type guard functions must accept at least one positional argument
        return True

    @classmethod
    def guard_one_arg_cls(cls, x) -> TypeGuard[int]:
        return True

    @classmethod
    def guard_two_args_cls(cls, x, y) -> TypeGuard[int]:
        return True

    @classmethod
    def guard_kw_arg_cls(cls, *, x) -> TypeGuard[int]: # E: Type guard functions must accept at least one positional argument
        return True

    @staticmethod
    def guard_no_arg_static() -> TypeGuard[int]: # E: Type guard functions must accept at least one positional argument
        return True

    @staticmethod
    def guard_one_arg_static(x) -> TypeGuard[int]:
        return True

    @staticmethod
    def guard_two_args_static(x, y) -> TypeGuard[int]:
        return True

    @staticmethod
    def guard_kw_arg_static(*, x) -> TypeGuard[int]: # E: Type guard functions must accept at least one positional argument
        return True

class D:
    def guard_missing_self() -> TypeGuard[int]: # E: Type guard functions must accept at least one positional argument  # E: Instance method `guard_missing_self` must accept the instance as its first positional parameter
        return True
"#,
);

testcase!(
    test_typeis_argument_number,
    r#"
from typing import TypeIs

def guard_no_arg() -> TypeIs[int]: # E: Type guard functions must accept at least one positional argument
    return True

def guard_one_arg(x) -> TypeIs[int]:
    return True

def guard_two_args(x, y) -> TypeIs[int]:
    return True

def guard_kw_arg(*, x) -> TypeIs[int]: # E: Type guard functions must accept at least one positional argument
    return True

class C:
    def guard_no_arg(self) -> TypeIs[int]: # E: Type guard functions must accept at least one positional argument
        return True

    def guard_one_arg(self, x) -> TypeIs[int]:
        return True

    def guard_two_args(self, x, y) -> TypeIs[int]:
        return True

    def guard_kw_arg(self, *, x) -> TypeIs[int]: # E: Type guard functions must accept at least one positional argument
        return True

    @classmethod
    def guard_no_arg_cls(cls) -> TypeIs[int]: # E: Type guard functions must accept at least one positional argument
        return True

    @classmethod
    def guard_one_arg_cls(cls, x) -> TypeIs[int]:
        return True

    @classmethod
    def guard_two_args_cls(cls, x, y) -> TypeIs[int]:
        return True

    @classmethod
    def guard_kw_arg_cls(cls, *, x) -> TypeIs[int]: # E: Type guard functions must accept at least one positional argument
        return True

    @staticmethod
    def guard_no_arg_static() -> TypeIs[int]: # E: Type guard functions must accept at least one positional argument
        return True

    @staticmethod
    def guard_one_arg_static(x) -> TypeIs[int]:
        return True

    @staticmethod
    def guard_two_args_static(x, y) -> TypeIs[int]:
        return True

    @staticmethod
    def guard_kw_arg_static(*, x) -> TypeIs[int]: # E: Type guard functions must accept at least one positional argument
        return True

class D:
    def guard_missing_self() -> TypeIs[int]: # E: Type guard functions must accept at least one positional argument  # E: Instance method `guard_missing_self` must accept the instance as its first positional parameter
        return True
"#,
);

testcase!(
    test_typeis_subtyping,
    r#"
from typing import TypeIs

def bad_typeis(x: str) -> TypeIs[int]: # E: Return type `int` must be assignable to the first argument type `str`
    return isinstance(x, int)

# From the conformance tests
def also_bad_typeis(x: list[object]) -> TypeIs[list[int]]: # E: Return type `list[int]` must be assignable to the first argument type `list[object]`
    return all(isinstance(i, int) for i in x)

class C:
    def is_int(self, x: str) -> TypeIs[int]: # E: Return type `int` must be assignable to the first argument type `str`
        return isinstance(x, int)

    @classmethod
    def is_int_cls(cls, x: str) -> TypeIs[int]: # E: Return type `int` must be assignable to the first argument type `str`
        return isinstance(x, int)

    @staticmethod
    def is_int_static(x: str) -> TypeIs[int]: # E: Return type `int` must be assignable to the first argument type `str`
        return isinstance(x, int)
"#,
);

testcase!(
    test_while_try_except,
    r#"
from typing import assert_type
class Test:
    x: dict[str, str] | None
    def test(self) -> None:
        assert self.x is not None
        while True:
            try:
                assert_type(self.x, dict[str, str])
                x = self.x.get("asdf")
            except:
                pass
    "#,
);

testcase!(
    test_discriminated_union_key,
    r#"
from typing import TypedDict, assert_type, Literal

class UserDict(TypedDict):
    kind: Literal["user"]
    is_admin: Literal[False]

class AdminDict(TypedDict):
    kind: Literal["admin"]
    is_admin: Literal[True]

def test(x: UserDict | AdminDict):
    if x["kind"] == "user":
        assert_type(x, UserDict)
    else:
        assert_type(x, AdminDict)
    if x["is_admin"] is True:
        assert_type(x, AdminDict)
    else:
        assert_type(x, UserDict)
    "#,
);

testcase!(
    test_discriminated_union_key_in_tuple_1,
    r#"
from typing import Literal, TypedDict, assert_type

class InstantEvent(TypedDict):
    name: str
    ph: Literal["I"]
    s: Literal["p"]

class PauseEvent(TypedDict):
    name: str
    cat: str
    ph: Literal["X"]
    ts: int

class CounterEvent(TypedDict):
    name: str
    ph: Literal["C"]
    ts: int

class ProcessMeta(TypedDict):
    name: Literal["process_name"]
    ph: Literal["M"]

TraceEvent = PauseEvent | CounterEvent | ProcessMeta | InstantEvent
TimedEvent = PauseEvent | CounterEvent | InstantEvent

def test_in(events: list[TraceEvent]) -> None:
    timed: list[TimedEvent] = []
    for event in events:
        if event["ph"] in ("X", "C", "I"):
            assert_type(event, TimedEvent)
            timed.append(event)
        else:
            assert_type(event, ProcessMeta)

def test_not_in(event: TraceEvent) -> None:
    if event["ph"] not in ("M",):
        assert_type(event, TimedEvent)
    else:
        assert_type(event, ProcessMeta)
    "#,
);

testcase!(
    test_discriminated_union_key_in_non_literal_container,
    r#"
from typing import Literal, TypedDict, assert_type

class XEvent(TypedDict):
    ph: Literal["X"]

class MEvent(TypedDict):
    ph: Literal["M"]

Event = XEvent | MEvent

def test(event: Event, keys: list[str]) -> None:
    # `keys` is not a statically-enumerable container, so membership cannot
    # eliminate any union member: both branches keep the full union.
    if event["ph"] in keys:
        assert_type(event, Event)
    else:
        assert_type(event, Event)
    "#,
);

testcase!(
    test_non_discriminated_union_key_in_tuple,
    r#"
from typing import Literal, TypedDict, assert_type

class XEvent(TypedDict):
    ph: Literal["X"]

class AnyPhEvent(TypedDict):
    ph: str

Event = XEvent | AnyPhEvent

def test(event: Event) -> None:
    if event["ph"] in ("X",):
        # AnyPhEvent's `str` discriminant might be "X", so it cannot be dropped.
        assert_type(event, Event)
    else:
        # XEvent's "X" is excluded; AnyPhEvent survives (its `str` might not be "X").
        assert_type(event, AnyPhEvent)
    "#,
);

testcase!(
    test_discriminated_union_key_in_tuple_2,
    r#"
from typing import Literal, Never, TypedDict, assert_type

class XEvent(TypedDict):
    ph: Literal["X"]

class MEvent(TypedDict):
    ph: Literal["M"]

Event = XEvent | MEvent

def test(event: Event) -> None:
    if event["ph"] in ("X", "M"):
        # Every member's discriminant is covered, so nothing is eliminated.
        assert_type(event, Event)
    else:
        # The complement is empty: this branch is unreachable.
        assert_type(event, Never)

    if event["ph"] in ("X",):
        assert_type(event, XEvent)
    else:
        assert_type(event, MEvent)
    "#,
);

testcase!(
    test_discriminated_union_key_in_tuple_enum,
    r#"
from typing import Literal, TypedDict, assert_type
from enum import Enum

class Phase(Enum):
    X = "x"
    C = "c"
    M = "m"

class PauseEvent(TypedDict):
    ph: Literal[Phase.X]

class CounterEvent(TypedDict):
    ph: Literal[Phase.C]

class ProcessMeta(TypedDict):
    ph: Literal[Phase.M]

Event = PauseEvent | CounterEvent | ProcessMeta

def test(event: Event) -> None:
    if event["ph"] in (Phase.X, Phase.C):
        assert_type(event, PauseEvent | CounterEvent)
    else:
        assert_type(event, ProcessMeta)
    "#,
);

testcase!(
    test_field_in_mapping_disjoint,
    r#"
from typing import assert_type, Never

class C:
    key: bytes

def test(c: C, d: dict[str, int]) -> None:
    if c.key in d:  # E: Membership test `in` is always False
        assert_type(c, C)
        assert_type(c.key, Never)
    "#,
);

testcase!(
    test_discriminated_union_attr,
    r#"
from typing import assert_type, Literal

class User:
    kind: Literal["user"]
    is_admin: Literal[False]

class Admin:
    kind: Literal["admin"]
    is_admin: Literal[True]

def test(x: User | Admin):
    if x.kind == "user":
        assert_type(x, User)
    elif x.kind == "admin":
        assert_type(x, Admin)

    if x.is_admin is True:
        assert_type(x, Admin)
    else:
        assert_type(x, User)
    "#,
);

testcase!(
    test_discriminated_union_truthy_property,
    r#"
from typing import assert_type, Literal

class User:
    @property
    def is_authenticated(self) -> Literal[True]:
        return True

class Anonymous:
    @property
    def is_authenticated(self) -> Literal[False]:
        return False

class Request:
    user: User | Anonymous

def check(request: Request, user: User | Anonymous) -> None:
    if user.is_authenticated:
        assert_type(user, User)
    else:
        assert_type(user, Anonymous)
    if not request.user.is_authenticated:
        assert_type(request.user, Anonymous)
    else:
        assert_type(request.user, User)
    assert request.user.is_authenticated
    assert_type(request.user, User)
"#,
);

testcase!(
    test_discriminated_union_index,
    r#"
from typing import assert_type, Literal

def test(x: tuple[Literal["user"], Literal[None]] | tuple[Literal["admin"], int]):
    if x[0] == "user":
        assert_type(x, tuple[Literal["user"], Literal[None]])
    else:
        assert_type(x, tuple[Literal["admin"], int])

    if x[1] is None:
        assert_type(x, tuple[Literal["user"], Literal[None]])
    else:
        assert_type(x, tuple[Literal["admin"], int])

    if x[1] is not None:
        assert_type(x, tuple[Literal["admin"], int])
    else:
        assert_type(x, tuple[Literal["user"], Literal[None]])
    "#,
);

testcase!(
    test_narrow_and_placeholder,
    r#"
from typing import assert_type

class A: pass
class B: pass

def test1(flag: bool, x: A | B) -> None:
    if isinstance(x, A) and flag:
        pass
    else:
        assert_type(x, A | B)

def test2(flag: bool, x: A | B) -> None:
    if flag and isinstance(x, A):
        pass
    else:
        assert_type(x, A | B)

def test3(x: A | B, y: A | B):
    if isinstance(x, A) and isinstance(y, B):
        pass
    else:
        assert_type(x, A | B)

def foo() -> bool: ...
def test4(x: int | None) -> None:
    if x is not None and foo():
        return
    assert_type(x, int | None)
    "#,
);

testcase!(
    test_truthy_falsy_builtins,
    r#"
from typing import assert_type, Literal
def test(a: int, b: str, c: bytes):
    if not a:
        assert_type(a, Literal[0])
    else:
        assert_type(a, int)
    assert_type(a, int)

    if not b:
        assert_type(b, Literal[""])
    else:
        assert_type(b, str)
    assert_type(b, str)

    if not c:
        assert_type(c, Literal[b""])
    else:
        assert_type(c, bytes)
    assert_type(c, bytes)

    if a:
        assert_type(a, int)
    else:
        assert_type(a, Literal[0])

    if b:
        assert_type(b, str)
    else:
        assert_type(b, Literal[""])

    if c:
        assert_type(c, bytes)
    else:
        assert_type(c, Literal[b""])
    "#,
);

testcase!(
    test_do_not_narrow_class_name,
    r#"
assert issubclass(list, object)
x: list[int] = [1]
    "#,
);

testcase!(
    test_disjoint_bases,
    r#"
from typing import assert_never
def f(x: int):
    if isinstance(x, str):
        # `int` and `str` are disjoint bases that cannot be multiply inherited from by the same class.
        assert_never(x)
    "#,
);

// https://github.com/pyrefly-org/pyrefly/issues/1592
testcase!(
    test_disjoint_bases_subclasses,
    r#"
from typing import assert_never
class A(str):
    pass
class B(int):
    pass
def f(a: A):
    if isinstance(a, B):
        assert_never(a)
"#,
);

testcase!(
    test_disjoint_bases_custom_propagation,
    r#"
from typing import assert_never
from typing_extensions import disjoint_base

@disjoint_base
class Left: ...

class LeftChild(Left): ...

@disjoint_base
class Right: ...

def f(x: LeftChild) -> None:
    if isinstance(x, Right):
        assert_never(x)
"#,
);

testcase!(
    test_disjoint_bases_self_type,
    r#"
from typing import Self, assert_never
from typing_extensions import disjoint_base

@disjoint_base
class Left:
    def f(self, x: Self) -> None:
        if isinstance(x, Right):
            assert_never(x)

@disjoint_base
class Right: ...
"#,
);

testcase!(
    test_disjoint_bases_bounded_typevar,
    r#"
from typing import assert_never
from typing_extensions import disjoint_base

@disjoint_base
class Left: ...

@disjoint_base
class Right: ...

def f[T: Left](x: T) -> None:
    if isinstance(x, Right):
        assert_never(x)
"#,
);

// Slotted analogue of `test_disjoint_bases_custom_propagation`.
testcase!(
    test_disjoint_bases_slots_propagation,
    r#"
from typing import assert_never

class Left:
    __slots__ = ("x",)

class LeftChild(Left):
    pass

class LeftGrandchild(LeftChild):
    pass

class Right:
    __slots__ = ("y",)

def f(x: LeftGrandchild) -> None:
    if isinstance(x, Right):
        assert_never(x)
"#,
);

// Dataclass-slotted analogue of `test_disjoint_bases_slots_propagation`.
testcase!(
    test_disjoint_bases_dataclass_slots_propagation,
    r#"
from dataclasses import dataclass
from typing import assert_never

@dataclass(slots=True)
class Left:
    x: int

class LeftChild(Left):
    pass

@dataclass(slots=True)
class Right:
    y: int

def f(x: LeftChild) -> None:
    if isinstance(x, Right):
        assert_never(x)
"#,
);

testcase!(
    test_literals_are_disjoint,
    r#"
from typing import Literal, LiteralString, assert_never
class A: ...
def f1(a: None):
    if isinstance(a, A):
        assert_never(a)
def f2(a: Literal[1]):
    if isinstance(a, A):
        assert_never(a)
def f3(a: LiteralString):
    if isinstance(a, A):
        assert_never(a)
    "#,
);

testcase!(
    test_callable,
    r#"
from typing import Callable
def f(x: int | Callable[[], int]) -> int:
    if callable(x):
        return x()
    else:
        return x
    "#,
);

testcase!(
    test_isinstance_local_var,
    r#"
from typing import assert_type, Literal
def f(x: int | str):
    isint = isinstance(x, int)
    if isint:
        assert_type(x, int)
        assert_type(isint, Literal[True])
    else:
        assert_type(x, str)
        assert_type(isint, Literal[False])
    "#,
);

testcase!(
    test_truthy_local_var,
    r#"
from typing import assert_type
def f(x: int | None):
    y = x
    if y:
        assert_type(x, int)
        assert_type(y, int)
    "#,
);

testcase!(
    test_reuse_local_var,
    r#"
from typing import assert_type
def f(x: int | str):
    isint = isinstance(x, int)
    if isint:
        assert_type(x, int)
    if isint:
        assert_type(x, int)
    "#,
);

testcase!(
    test_reuse_local_var_after_early_return,
    r#"
from typing import assert_type
def f(x: str | None, flag: bool) -> None:
    has_x = x is not None
    if not has_x and flag:
        return
    assert_type(x, str | None)
    if has_x:
        assert_type(x, str)
    else:
        assert_type(x, None)

def negated(x: str | None, flag: bool) -> None:
    missing_x = x is None
    if missing_x and flag:
        return
    if not missing_x:
        assert_type(x, str)
    else:
        assert_type(x, None)

def repeated(x: int | str, flag: bool) -> None:
    isint = isinstance(x, int)
    if not isint and flag:
        return
    if not isint and flag:
        return
    if isint:
        assert_type(x, int)
    else:
        assert_type(x, str)
    "#,
);

testcase!(
    test_reuse_local_var_after_early_return_reassignment,
    r#"
from typing import assert_type
def reassign_subject(x: str | None, y: str | None, flag: bool) -> None:
    has_x = x is not None
    if not has_x and flag:
        return
    x = y
    if has_x:
        assert_type(x, str | None)

def reassign_condition(x: str | None, flag: bool) -> None:
    has_x = x is not None
    if not has_x and flag:
        return
    has_x = flag
    if has_x:
        assert_type(x, str | None)

def reassign_intermediate_condition(
    x: str | None, y: str | None, flag: bool
) -> None:
    b = x is not None
    a = b
    b = y is not None
    if not a and flag:
        return
    if a:
        assert_type(x, str)
        assert_type(y, str | None)
    "#,
);

// In a nested function, a stored condition narrows a captured name as it does where the function
// is defined, as long as neither the condition nor the name is assigned after the definition. In
// the scope of the condition itself, a name read through all of its definitions keeps the narrow.
testcase!(
    test_stored_condition_in_nested_function,
    r#"
from typing import assert_type
def get() -> int | None: ...
G: int | None = get()
def name(x: int | None) -> None:
    ok = x is not None
    def inner() -> None:
        if ok:
            assert_type(x, int)
def condition_reassigned(x: int | None) -> None:
    ok = x is not None
    def inner() -> None:
        if ok:
            assert_type(x, int | None)
    ok = True
def subject_reassigned() -> None:
    x = get()
    ok = x is not None
    def inner() -> None:
        if ok:
            assert_type(x, int | None)
    x = None
def same_scope() -> None:
    ok = G is not None
    if ok:
        assert_type(G, int)
G = get()
"#,
);

// An `if` whose test is a stored condition guards an initialization through the condition's own
// name: the narrows the condition carries for its subject follow from that name's test.
testcase!(
    test_stored_condition_guards_initialization,
    r#"
def f(x: int | None) -> None:
    ok = x is not None
    if ok:
        y = 1
    if ok:
        print(y)
class Box:
    flag: bool
def cond() -> bool: ...
def attribute(b: Box) -> None:
    ok = b.flag or cond()
    if ok:
        y = 1
    if ok:
        print(y)
def negated_attribute(b: Box) -> None:
    ok = isinstance(b.flag, bool)
    if not ok:
        y = 1
    if ok:
        return
    print(y)
"#,
);

// A guard applies wherever a path's narrows imply its test, which includes the path through each
// operand of an `and`, but not the path where either operand of an `or` holds.
testcase!(
    test_stored_condition_guards_initialization_under_compound_tests,
    r#"
from typing import Callable
def f(x: int | None, cond: Callable[[], bool], e: bool) -> None:
    ok = x is not None
    if ok:
        y = 1
    if ok and cond():
        print(y)
    if cond() and ok:
        print(y)
    if ok and e and cond():
        print(y)
    if ok or cond():
        print(y)  # E: `y` may be uninitialized
    if not ok:
        pass
    else:
        print(y)
def g(cond: Callable[[], bool], e: bool, ok: bool) -> None:
    if ok:
        y = 1
    if ok and cond():
        print(y)
    if cond() and ok:
        print(y)
    if ok and e and cond():
        print(y)
    if ok or cond():
        print(y)  # E: `y` may be uninitialized
    if not ok:
        pass
    else:
        print(y)
"#,
);

// A test in a stored condition that may no longer hold where the condition is tested becomes the
// unknown test, so the other tests still narrow on the paths where they hold.
testcase!(
    test_stored_condition_with_stale_test,
    r#"
from typing import assert_type
def conjunction(x: int | None, xs: list[int]) -> None:
    ok = x is not None and x in xs
    if ok:
        assert_type(x, int)
    else:
        assert_type(x, int | None)
def disjunction(x: int | None, xs: list[int]) -> None:
    ok = x is None or x in xs
    if ok:
        assert_type(x, int | None)
    else:
        assert_type(x, int)
"#,
);

// A stored condition narrows an attribute of a name as long as neither it nor the attributes before
// it are written after the test, inside the condition or after it. It does not narrow an item,
// which `del` can remove without binding the name again.
testcase!(
    test_stored_condition_narrows_attribute,
    r#"
from typing import assert_type
class Box:
    item: int | None
    items: dict[str, int | None]
class Crate:
    box: Box
def make() -> Box: ...
def make_crate() -> Crate: ...
def other() -> bool: ...
def use(x: Box) -> bool: ...
def attribute(b: Box) -> None:
    ok = b.item is not None and other()
    if ok:
        assert_type(b.item, int)
def attribute_written(b: Box) -> None:
    ok = b.item is not None
    b.item = None
    if ok:
        assert_type(b.item, None)
def base_reassigned(b: Box, c: Box) -> None:
    ok = b.item is not None
    b = c
    if ok:
        assert_type(b.item, int | None)
def stale_test(b: Box, xs: list[int]) -> None:
    ok = b.item is not None and b.item in xs
    if ok:
        assert_type(b.item, int)
    else:
        assert_type(b.item, int | None)
def item(b: Box) -> None:
    ok = b.items["k"] is not None
    del b.items["k"]
    if ok:
        assert_type(b.items["k"], int | None)
def nested(b: Box) -> None:
    ok = b.item is not None
    def inner() -> None:
        if ok:
            assert_type(b.item, int)
def nested_base_reassigned(b: Box, c: Box) -> None:
    ok = b.item is not None
    def inner() -> None:
        if ok:
            assert_type(b.item, int | None)
    b = c
def base_reassigned_after_test(b: Box) -> None:
    ok = b.item is not None and (b := make())
    if ok:
        assert_type(b.item, int | None)
def base_reassigned_before_test(b: Box) -> None:
    ok = (b := make()) and b.item is not None
    if ok:
        assert_type(b.item, int)
def base_reassigned_in_test(b: Box) -> None:
    ok = (b := make()).item is not None
    if ok:
        assert_type(b.item, int | None)
def base_reassigned_in_comprehension_after_test(b: Box) -> None:
    ok = b.item is not None and [(b := make()) for _ in range(1)]
    if ok:
        assert_type(b.item, int | None)
def base_reassigned_in_lambda_default_after_test(b: Box) -> None:
    ok = b.item is not None and (lambda x=(b := make()): x)
    if ok:
        assert_type(b.item, int | None)
def base_reassigned_in_lambda_body(b: Box) -> None:
    ok = b.item is not None and (lambda: (b := make()))
    if ok:
        assert_type(b.item, int)
def base_reassigned_in_lambda_default_in_comprehension(b: Box) -> None:
    ok = b.item is not None and [(lambda x=(b := make()): x) for _ in range(1)]
    if ok:
        assert_type(b.item, int | None)
def base_reassigned_in_f_string(b: Box) -> None:
    ok = b.item is not None and f"{(b := make())}"
    if ok:
        assert_type(b.item, int | None)
def base_reassigned_in_keyword_argument(b: Box) -> None:
    ok = b.item is not None and use(x=(b := make()))
    if ok:
        assert_type(b.item, int | None)
def prefix_reassigned_after_test(c: Crate) -> None:
    ok = c.box.item is not None and (c := make_crate())
    if ok:
        assert_type(c.box.item, int | None)
def prefix_written(c: Crate, b: Box) -> None:
    ok = c.box.item is not None
    c.box = b
    if ok:
        assert_type(c.box.item, int | None)
"#,
);

testcase!(
    test_local_var_in_complex_expression,
    r#"
from typing import assert_type, Literal
def f(x: int | str, y: int | str, z: int | str):
    x_or_y_is_int = isinstance(x, int) or isinstance(y, int)
    if not x_or_y_is_int and isinstance(z, str):
        assert_type(x, str)
        assert_type(y, str)
        assert_type(z, str)
        assert_type(x_or_y_is_int, Literal[False])
    "#,
);

testcase!(
    test_circular_reference_to_name,
    r#"
from typing import assert_type, Literal
def f(x, y: bool, force: bool = True):
    force = force or y
    if not force and x:
        assert_type(force, Literal[False])
    "#,
);

testcase!(
    test_local_var_redefinition,
    r#"
from typing import assert_type
def f1(x: int | str):
    check = isinstance(x, int)
    check = isinstance(x, str)
    if check:
        assert_type(x, str)
def f2(x: int | str, y: int):
    check = isinstance(x, int)
    check += y  # truthiness is unknown now
    if check:
        assert_type(x, int | str)
    "#,
);

testcase!(
    test_change_expression_after_test,
    r#"
from typing import assert_type, Literal
def f1(x: int | str, y: int | str):
    isint = isinstance(x, int)
    x = y
    if isint:
        assert_type(x, int | str)
        assert_type(isint, Literal[True])
def f2(x: dict[str, int]):
    val = x.get("k")
    del x["k"]
    if val:
        assert_type(x.get("k"), int | None)
    "#,
);

// Regression test for a case that used to crash pyrefly due to duplicate narrow ranges
testcase!(
    test_redundant_elif,
    r#"
class A:
    x: int | None
def f(a: A, common: list[int]) -> None:
    prefer_device_type = a.x
    if prefer_device_type is not None:
        common_has_preferred = prefer_device_type in common
        if not common_has_preferred:
            return
        elif common_has_preferred:
            return
    "#,
);

// Regression test for a case that used to crash pyrefly due to duplicate narrow ranges
testcase!(
    test_nested_if,
    r#"
def f(other):
    f_other = isinstance(other, (float, str))
    if f_other:
        if not f_other:
            other = 3.14
    return other
    "#,
);

// Parse-error recovery leaves the missing right operand of `and` (or `or`) and the
// missing `else` branch at the same zero-width location, which must not give two
// narrows of `x` the same key.
testcase!(
    test_narrow_at_missing_expressions,
    r#"
def f(x: int | None) -> None:
    0 if x and  # E: Parse error: Expected an expression
    0 if x or  # E: Parse error: Expected an expression
    "#,
);

// Both ternaries reuse the same aliased narrow at the inner expression's range.
testcase!(
    test_nested_ternaries_reuse_narrow,
    r#"
from typing import assert_type

def f(value: int | None) -> int:
    present = value is not None
    result = (value if present else 0) if present else 1
    assert_type(result, int)
    return result
    "#,
);

testcase!(
    test_property,
    r#"
class A:
    x: int
class B:
    @property
    def a(self) -> A | None: ...
def f(b: B) -> int:
    a = b.a
    return a.x if a else 0
    "#,
);

testcase!(
    test_dict_get,
    r#"
def f(x: dict[str, int]) -> int:
    v = x.get("k")
    if v:
        return v
    else:
        return 0
    "#,
);

testcase!(
    test_chained_isinstance,
    r#"
from typing import reveal_type
class A: ...
class B: ...
class C: ...
def f(x: A):
    if isinstance(x, B) and isinstance(x, C):
        reveal_type(x) # E: A & B & C
    "#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/1642
testcase!(
    test_typed_dict_truthiness_narrowing,
    r#"
from typing import TypedDict, assert_type, NotRequired, reveal_type
class RequiredDict(TypedDict):
    val: int
class EmptyDict(TypedDict):
    val: NotRequired[int]
def test_narrowing(x: RequiredDict | None, y: EmptyDict | None):
    xval = x and x['val']
    assert_type(xval, int | None)
    yval = y and y.get('val')
    reveal_type(yval)  # E: revealed type: (EmptyDict & Falsy) | int | None
"#,
);

testcase!(
    test_typevar_intersection,
    r#"
from collections.abc import Mapping, Sequence

def identity_on_mapping[M: Mapping](m: M) -> M: return m

def test_isinstance[T: Mapping[str, int] | Sequence[int]](arg: T) -> T:
    if isinstance(arg, Mapping):
        return identity_on_mapping(arg)
    return arg
    "#,
);

testcase!(
    test_match_intersection_against_constrained_typevar,
    r#"
class A: ...
class B: ...
class C: ...

def f[T: (A, B)](x: T) -> T:
    return x

def g(x: C):
    if isinstance(x, A):
        f(x)
    "#,
);

testcase!(
    test_len_gt_empty_string,
    r#"
def test(unknown):
    s = ""
    if unknown:
        s = unknown.foo
    if len(s) > 0:
      s[0]
    "#,
);

testcase!(
    test_typeis_narrow_to_intersection_not_never,
    r#"
from typing import TypeIs, reveal_type

class A: ...

def f(x: object) -> TypeIs[A]:
    return True

class B: ...

def g(b: B):
    if f(b):
        reveal_type(b)  # E: A & B
    "#,
);

testcase!(
    test_typeguard_return_without_annotation,
    r#"
from typing import TypeGuard

def is_int(x: int | str) -> TypeGuard[int]:
    return isinstance(x, int)

class X:
    def __init__(self, param: int | str) -> None:
        self.param = param

    # This function returns a TypeGuard value but does not have a TypeGuard annotation,
    # so it should not be validated as a TypeGuard function.
    # No "Type guard functions must accept at least one positional argument" error expected.
    def has_int(self):
        return is_int(self.param)
    "#,
);

testcase!(
    test_typeis_return_without_annotation,
    r#"
from typing import TypeIs

def is_int(x: int | str) -> TypeIs[int]:
    return isinstance(x, int)

class X:
    def __init__(self, param: int | str) -> None:
        self.param = param

    # This function returns a TypeIs value but does not have a TypeIs annotation,
    # so it should not be validated as a TypeIs function.
    # No "Type guard functions must accept at least one positional argument" error expected.
    def has_int(self):
        return is_int(self.param)
    "#,
);

testcase!(
    test_typeis_return_type,
    r#"
from typing import TypeIs, assert_type

def is_bool(x: int) -> TypeIs[bool]:
    return isinstance(x, bool)

assert_type(is_bool(0), bool)
    "#,
);

testcase!(
    test_typeguard_return_type,
    r#"
from typing import TypeGuard, assert_type

def is_str(x: object) -> TypeGuard[str]:
    return isinstance(x, str)

assert_type(is_str("hello"), bool)
    "#,
);

testcase!(
    test_typeguard_bad_specialization_no_duplicate,
    r#"
from typing import TypeGuard

def f[T: str](x: T) -> TypeGuard[T]:
    return True

def g(x: int | str):
    if f(x):  # E: While checking parameter `x`: `int | str` is not assignable to upper bound `str` of type variable `T`
        pass
    "#,
);

testcase!(
    test_isinstance_invalid_special_form,
    r#"
from typing import Final

def f(x: object):
    isinstance(x, Final)  # E: Expected class object, got special form `Final`
    "#,
);

testcase!(
    test_isinstance_valid_special_form,
    r#"
from typing import Protocol

def f(x: object):
    if isinstance(x, Protocol):
        pass  # No error - Protocol is valid for isinstance
    "#,
);

testcase!(
    test_narrow_to_unknown_name,
    r#"
class C:
    # expected error, leading to Unknown type
    x: XXX | None  # E: Could not find name `XXX`

def f(o: C):
    if o.x is not None:
        o.x.foo
    "#,
);

testcase!(
    test_narrow_to_intersection_of_mapping_and_iterable,
    r#"
from collections.abc import Iterable, Mapping
from typing import Any, assert_type

def test1(arg: Mapping[str, int] | Iterable[tuple[str, int]]) -> None:
    if isinstance(arg, Mapping):
        assert_type(arg, Mapping[str, int] | Mapping[tuple[str, int], Any])
    else:
        assert_type(arg, Iterable[tuple[str, int]])

def test2(arg: Mapping[str, int] | Iterable[tuple[str, int]]) -> None:
    if not isinstance(arg, Mapping):
        assert_type(arg, Iterable[tuple[str, int]])
    else:
        assert_type(arg, Mapping[str, int] | Mapping[tuple[str, int], Any])
    "#,
);

testcase!(
    test_narrow_sequence_to_tuple,
    r#"
from typing import Any, Sequence, assert_type

def f(inputs: Sequence[int]):
    assert isinstance(inputs, tuple)
    for x in inputs:
        assert_type(x, int)
    "#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/1570
testcase!(
    test_narrow_not_in_dict,
    r#"
def example(variable: str | None) -> str:
    str_dict = {"key": "value"}

    if variable not in str_dict:
        return "Not Found"

    return variable
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/1575
testcase!(
    test_typevar_isinstance_narrow_else,
    r#"
from typing import TypeVar, assert_type, reveal_type

T = TypeVar("T", int, str, float)

def test(x: T) -> T:
    if isinstance(x, (int, float)):
        reveal_type(x)  # E: revealed type: (float & T) | (int & T)
        return x
    else:
        reveal_type(x)  # E: revealed type: str & T
        return x

# Single constraint subtraction
U = TypeVar("U", int, str)

def test2(x: U) -> U:
    if isinstance(x, int):
        reveal_type(x)  # E: revealed type: int & U
        return x
    else:
        reveal_type(x)  # E: revealed type: str & U
        return x

# All constraints matched - else branch is Never
from typing import Never
V = TypeVar("V", int, str)

def test3(x: V) -> V:
    if isinstance(x, (int, str)):
        assert_type(x, V)
        return x
    else:
        assert_type(x, Never)
        return x
"#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/5188
testcase!(
    test_typevar_issubclass_narrow_else,
    r#"
def f[T: (int, str)](t: type[T]) -> T:
    if issubclass(t, int):
        return t()
    elif issubclass(t, str):
        return t()
"#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/2607
testcase!(
    test_narrow_sequence_to_tuple_return,
    r#"
from typing import Sequence

def f(x: Sequence[int]) -> tuple[int, ...]:
    if isinstance(x, tuple):
        return x
    return tuple(x)
"#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/2607
testcase!(
    test_narrow_sequence_to_tuple_assert_type,
    r#"
from typing import Sequence, assert_type

def seq_int(x: Sequence[int]):
    if isinstance(x, tuple):
        assert_type(x, tuple[int, ...])

def seq_str(x: Sequence[str]):
    if isinstance(x, tuple):
        assert_type(x, tuple[str, ...])
"#,
);

testcase!(
    test_narrow_to_named_tuple,
    r#"
from typing import NamedTuple, Sequence, assert_type

class Point(NamedTuple):
    x: int
    y: str

def f(x: Sequence[int]) -> Point:
    if isinstance(x, Point):
        return x
    raise ValueError

def g(x: object):
    if isinstance(x, Point):
        assert_type(x, Point)
        assert_type(x.x, int)
        assert_type(x.y, str)
"#,
);

testcase!(
    test_narrow_concrete_tuple_to_tuple,
    r#"
from typing import assert_type

def f(x: tuple[int, str] | int):
    if isinstance(x, tuple):
        assert_type(x, tuple[int, str])
"#,
);

testcase!(
    test_isinstance_type_preserves_type_arg,
    r#"
from typing import reveal_type
def f(value: type[int] | str):
    if isinstance(value, type):
        reveal_type(value)  # E: revealed type: type[int]
"#,
);

testcase!(
    test_narrow_preserved_in_nested_def_after_branch_merge,
    r#"
from typing import assert_type

def f() -> int | None:
    return 1

def a():
    val = f()
    if val is not None:
        if val:
            assert_type(val, int)
        assert_type(val, int)
        def inner() -> None:
            assert_type(val, int)

def b():
    val = f()
    if val is not None:
        def inner() -> None:
            assert_type(val, int)
"#,
);

// The narrows that a merge joins still hold in a nested function, as long as the name is not
// reassigned.
testcase!(
    test_narrow_preserved_in_nested_def_after_merge_of_narrows,
    r#"
from typing import assert_type

def f(x: object | None) -> None:
    if x is None:
        pass
    elif isinstance(x, str):
        pass
    else:
        raise ValueError()
    assert_type(x, str | None)
    def inner() -> None:
        assert_type(x, str | None)
"#,
);

// A write to an attribute does not reach a nested function, even when a merge joins it with a
// narrow from a test.
testcase!(
    test_attribute_write_not_preserved_in_nested_def_after_merge_with_narrow,
    r#"
from typing import assert_type

class A:
    y: int | None = None

def f(a: A, c: bool) -> None:
    a.y = 1
    if c:
        assert isinstance(a, A)
    def inner() -> None:
        assert_type(a.y, int | None)
"#,
);

// The same holds for a write to a subscript, for writes on every path after a test, for a merge
// nested in another, and for a merge whose branches all narrow a write.
testcase!(
    test_facet_writes_not_preserved_in_nested_def_after_merges,
    r#"
from typing import assert_type

class A:
    y: int | None = None

def subscript(d: dict[str, int | None], c: bool) -> None:
    d["k"] = 1
    if c:
        assert isinstance(d, dict)
    def inner() -> None:
        assert_type(d["k"], int | None)

def one_branch(a: A, c: bool) -> None:
    if c:
        a.y = 1
    else:
        assert isinstance(a, A)
    def inner() -> None:
        assert_type(a.y, int | None)

def every_branch_after_test(a: A, c: bool) -> None:
    assert isinstance(a, A)
    if c:
        a.y = 1
    else:
        a.y = 2
    def inner() -> None:
        assert_type(a.y, int | None)

def nested(a: A, c: bool, d: bool) -> None:
    a.y = 1
    if c:
        if d:
            assert isinstance(a, A)
    def inner() -> None:
        assert_type(a.y, int | None)

class B:
    y: int | None = None

def every_branch_narrows(a: A | B, c: bool) -> None:
    a.y = 1
    if c:
        assert isinstance(a, A)
    else:
        assert isinstance(a, B)
    def inner() -> None:
        assert_type(a.y, int | None)

def every_branch_narrows_subscript(d: dict[str, int | None], c: bool) -> None:
    d["k"] = 1
    if c:
        assert isinstance(d, dict)
    else:
        assert d
    def inner() -> None:
        assert_type(d["k"], int | None)
"#,
);

// A nested function sees an enclosing narrow only if no write to an attribute or subscript of the
// name lies on any path from the narrow back to the name's value: every base that writes, under
// every shape of merge after it.
testcase!(
    test_facet_write_on_any_path_hides_narrows_from_nested_def,
    r#"
from typing import assert_type

class A:
    y: int | None = None

def write__every_branch_narrows(a: A, c0: bool, c1: bool) -> None:
    a.y = 1
    if c1:
        assert isinstance(a, A)
    else:
        assert a
    def inner() -> None:
        assert_type(a.y, int | None)

def write__narrow_and_base(a: A, c0: bool, c1: bool) -> None:
    a.y = 1
    if c1:
        assert isinstance(a, A)
    def inner() -> None:
        assert_type(a.y, int | None)

def write__write_in_branch(a: A, c0: bool, c1: bool) -> None:
    a.y = 1
    if c1:
        a.y = 3
    else:
        assert isinstance(a, A)
    def inner() -> None:
        assert_type(a.y, int | None)

def merged_writes__every_branch_narrows(a: A, c0: bool, c1: bool) -> None:
    if c0:
        a.y = 1
    else:
        a.y = 2
    if c1:
        assert isinstance(a, A)
    else:
        assert a
    def inner() -> None:
        assert_type(a.y, int | None)

def merged_writes__narrow_and_base(a: A, c0: bool, c1: bool) -> None:
    if c0:
        a.y = 1
    else:
        a.y = 2
    if c1:
        assert isinstance(a, A)
    def inner() -> None:
        assert_type(a.y, int | None)

def merged_writes__write_in_branch(a: A, c0: bool, c1: bool) -> None:
    if c0:
        a.y = 1
    else:
        a.y = 2
    if c1:
        a.y = 3
    else:
        assert isinstance(a, A)
    def inner() -> None:
        assert_type(a.y, int | None)

def narrow_over_write__every_branch_narrows(a: A, c0: bool, c1: bool) -> None:
    a.y = 1
    assert isinstance(a, A)
    if c1:
        assert isinstance(a, A)
    else:
        assert a
    def inner() -> None:
        assert_type(a.y, int | None)

def narrow_over_write__narrow_and_base(a: A, c0: bool, c1: bool) -> None:
    a.y = 1
    assert isinstance(a, A)
    if c1:
        assert isinstance(a, A)
    def inner() -> None:
        assert_type(a.y, int | None)

def narrow_over_write__write_in_branch(a: A, c0: bool, c1: bool) -> None:
    a.y = 1
    assert isinstance(a, A)
    if c1:
        a.y = 3
    else:
        assert isinstance(a, A)
    def inner() -> None:
        assert_type(a.y, int | None)

def merged_narrows_over_write__every_branch_narrows(a: A, c0: bool, c1: bool) -> None:
    a.y = 1
    if c0:
        assert isinstance(a, A)
    else:
        assert a
    if c1:
        assert isinstance(a, A)
    else:
        assert a
    def inner() -> None:
        assert_type(a.y, int | None)

def merged_narrows_over_write__narrow_and_base(a: A, c0: bool, c1: bool) -> None:
    a.y = 1
    if c0:
        assert isinstance(a, A)
    else:
        assert a
    if c1:
        assert isinstance(a, A)
    def inner() -> None:
        assert_type(a.y, int | None)

def merged_narrows_over_write__write_in_branch(a: A, c0: bool, c1: bool) -> None:
    a.y = 1
    if c0:
        assert isinstance(a, A)
    else:
        assert a
    if c1:
        a.y = 3
    else:
        assert isinstance(a, A)
    def inner() -> None:
        assert_type(a.y, int | None)

def tests_only(x: object, c0: bool, c1: bool) -> None:
    if c0:
        assert isinstance(x, int)
    else:
        assert isinstance(x, str)
    if c1:
        assert x
    def inner() -> None:
        assert_type(x, int | str)
"#,
);

// A merge that narrows nothing, such as a `try` whose handler raises, is not a narrow from a test,
// so a nested function still sees the name's later binding.
testcase!(
    test_nested_def_sees_rebinding_after_try_with_raising_handler,
    r#"
from typing import reveal_type
try:
    from os import sep as Foo
except ImportError:
    raise

class Foo:
    def m(self) -> None:
        reveal_type(Foo)  # E: revealed type: LiteralString | type[Foo]
"#,
);

// The path past a test that `and` or `or` decides joins the operands' paths, and the narrows it
// joins still hold in a nested function.
testcase!(
    test_narrow_preserved_in_nested_def_after_bool_op_test,
    r#"
from typing import assert_type

def a(x: object | None) -> None:
    if x is not None and not isinstance(x, str):
        raise ValueError()
    assert_type(x, str | None)
    def inner() -> None:
        assert_type(x, str | None)

def b(x: int | str | None) -> None:
    if x is None or isinstance(x, int):
        return
    def inner() -> None:
        assert_type(x, str)
"#,
);

// A `not` inside an `and` or an `or` leaves its operand's paths, swapped, so the relation that the
// false path of `t is None and s is None` establishes holds where the `not` is true.
testcase!(
    test_not_inside_bool_op_test_keeps_operand_paths,
    r#"
from typing import assert_type
def f(t: int | None, s: int | None, flag: bool) -> None:
    if flag and not (t is None and s is None):
        if t is None:
            assert_type(s, int)
"#,
);

// A facet narrow joins with the paths that leave the facet alone as a name's narrow does: the
// facet's own type absorbs the narrow when it is `Any`.
testcase!(
    test_facet_narrow_join_keeps_unknown_facet,
    r#"
from typing import Any, assert_type
class Foo:
    x: int | None
def f(foo, bar: Any, baz: Foo) -> None:
    if foo.x is None:
        pass
    assert_type(foo.x, Any)
    if bar.x is None:
        pass
    assert_type(bar.x, Any)
    if foo.y is None:
        foo.y = 1
    assert_type(foo.y, Any)
    if baz.x is None:
        pass
    assert_type(baz.x, int | None)
"#,
);

// A join of narrows simplifies to the type before them only when that type contains no `Any`,
// which would be a subset of the join whatever the branches narrowed.
testcase!(
    test_narrow_join_keeps_narrows_of_unknown_union,
    r#"
from typing import assert_type, Any
from missing_module import Foo  # E: Cannot find module `missing_module`
def f(x: Foo | None, flag: bool) -> None:
    if flag:
        assert x is not None
    else:
        assert x is not None
    assert_type(x, Any)
class Bar:
    foo: Foo | None
    async def setup(self) -> None: ...
    async def g(self) -> None:
        if self.foo is None:
            await self.setup()
            assert self.foo is not None
        assert_type(self.foo, Any)
"#,
);

testcase!(
    test_isclass_typeform_class_info,
    r#"
from inspect import isclass
from typing import TypeVar
from typing_extensions import TypeForm

T = TypeVar("T")

def matches(value: object, hint: TypeForm[T]) -> bool:
    if isclass(hint):
        return isinstance(value, hint)
    return False
"#,
);

testcase!(
    test_isinstance_type_then_issubclass_typeform,
    r#"
from typing import reveal_type
from typing_extensions import TypeForm
def f(value: TypeForm[object]):
    if isinstance(value, type) and issubclass(value, int):
        reveal_type(value)  # E: revealed type: type[int]
"#,
);

testcase!(
    test_isinstance_custom_metaclass_preserved,
    r#"
from typing import assert_type
class Meta(type):
    meta_attr: int
def f(value: object):
    if isinstance(value, Meta):
        assert_type(value, Meta)
        assert_type(value.meta_attr, int)
"#,
);

testcase!(
    test_isinstance_type_else_keeps_non_class,
    r#"
from typing import assert_type
def f(value: type[int] | str):
    if isinstance(value, type):
        assert_type(value, type[int])
    else:
        assert_type(value, str)
"#,
);

testcase!(
    test_isinstance_type_union_of_type_forms,
    r#"
from typing import reveal_type
def f(value: type[int] | type[str] | bytes):
    if isinstance(value, type):
        reveal_type(value)  # E: revealed type: type[int | str]
"#,
);

testcase!(
    test_isinstance_type_preserves_subclass_arg,
    r#"
from typing import reveal_type
def f(value: type[bool] | str):
    if isinstance(value, type):
        reveal_type(value)  # E: revealed type: type[bool]
"#,
);

testcase!(
    test_isinstance_type_tuple_with_class,
    r#"
from typing import reveal_type
def f(value: type[int] | str | int):
    if isinstance(value, (type, int)):
        reveal_type(value)  # E: revealed type: int | type[int]
"#,
);

testcase!(
    test_isinstance_bare_type_member,
    r#"
from typing import reveal_type
def f(value: type | str):
    if isinstance(value, type):
        reveal_type(value)  # E: revealed type: type[Any]
"#,
);

testcase!(
    test_isinstance_type_keeps_gradual_inputs,
    r#"
from typing import Any, reveal_type
def from_object(value: object) -> None:
    if isinstance(value, type):
        reveal_type(value)  # E: revealed type: type
        value(1, 2, 3)
def from_type_any(value: type[Any]) -> None:
    if isinstance(value, type):
        reveal_type(value)  # E: revealed type: type[Any]
        value(1, 2, 3)
"#,
);

testcase!(
    test_isinstance_on_bounded_typevar,
    r#"
from typing import reveal_type
def f[T: int | str](x: T) -> T:
    if isinstance(x, int):
        reveal_type(x)  # E: revealed type: int & T
        return x
    else:
        reveal_type(x)  # E: revealed type: str & T
        return x
    "#,
);

testcase!(
    test_isinstance_on_unrestricted_typevar,
    r#"
from typing import reveal_type
def f[T](x: T) -> T:
    if isinstance(x, int):
        reveal_type(x)  # E: revealed type: int & T
        return x
    else:
        reveal_type(x)  # E: revealed type: T
        return x
    "#,
);

testcase!(
    test_narrow_after_method_call_on_typevar,
    r#"
from typing import reveal_type, Self
class A:
    def lower(self) -> Self: ...
class B:
    def lower(self) -> Self: ...
def f[T: A | B](x: T):
    x = x.lower()
    if isinstance(x, A):
        reveal_type(x)  # E: revealed type: A & T
    else:
        reveal_type(x)  # E: revealed type: B & T
    "#,
);

testcase!(
    test_narrow_typevar_multiple_times,
    r#"
class A:
    def __add__(self, other) -> "A": ...
    def f(self) -> "A": ...

class B:
    def __add__(self, other) -> "B": ...
    def f(self) -> "B": ...

def f[T: (A, B)](x: T, y: T) -> T | None:
    if isinstance(x, A):
        if isinstance(x, B):
            return x + y

def g[T: (A, B)](x: T) -> T | None:
    if isinstance(x, A):
        if isinstance(x, B):
            return x.f()
    "#,
);

testcase!(
    test_sentinel_type_narrow_to_boolean,
    r#"
from typing_extensions import Sentinel
from typing import Literal, assert_type

MISSING = Sentinel("MISSING")
def f(x: bool | MISSING):
    if x is MISSING:
        assert_type(x, MISSING)
    else:
        assert_type(x, bool)
    if x is not MISSING:
        assert_type(x, bool)
    else:
        assert_type(x, MISSING)
    "#,
);

testcase!(
    test_sentinel_type_narrow_to_boolean_eq,
    r#"
from typing_extensions import Sentinel
from typing import Literal, assert_type

MISSING = Sentinel("MISSING")
def f(x: bool | MISSING):
    if x == MISSING:
        assert_type(x, MISSING)
    else:
        assert_type(x, bool)
    if x != MISSING:
        assert_type(x, bool)
    else:
        assert_type(x, MISSING)
    "#,
);

testcase!(
    sentinel_narrow_from_union,
    r#"
from typing_extensions import Sentinel
from typing import Literal, assert_type

MISSING = Sentinel("MISSING")
def f(x: int | bool | MISSING):
    if x is MISSING:
        assert_type(x, MISSING)
    else:
        assert_type(x, int | bool)
    if x is not MISSING:
        assert_type(x, int | bool)
    else:
        assert_type(x, MISSING)
    "#,
);

testcase!(
    sentinel_narrow_with_type_param,
    r#"
from typing_extensions import Sentinel

MIS = Sentinel("MIS", repr="MISSING")

def a[T](x: T | MIS) -> T:
    if x is not MIS:
        return x
    else:
        raise ValueError("a")
    "#,
);

testcase!(
    narrow_after_sibling_branch_narrows_other_var_module_level,
    r#"
from typing import assert_type
def go() -> object: ...
def gv() -> int | str: ...
cond: bool = True
other = go()
value = gv()
if cond:
    pass
elif isinstance(other, int):  # isinstance first materialized while the module scope is mid-fork
    raise Exception()
else:
    raise Exception()
if isinstance(value, int):
    assert_type(value, int)
"#,
);

testcase!(
    test_issubclass_type_keeps_subclass_semantics,
    r#"
from typing import assert_type
def f(x: type[int] | type[type]) -> None:
    # issubclass(x, type) asks whether x subclasses builtins.type (is a metaclass),
    # so type[int] is excluded and only type[type] survives.
    if issubclass(x, type):
        assert_type(x, type[type])
    else:
        assert_type(x, type[int])
"#,
);

testcase!(
    test_isinstance_type_preserves_typevar,
    r#"
from typing import assert_type
class Foo: ...
def initialize[F: Foo](cls: type[F]) -> F:
    # isinstance(_, type) must not erase the TypeVar: type[F] & type == type[F].
    assert isinstance(cls, type)
    assert_type(cls, type[F])
    # issubclass(_, Foo) must not erase it either: every F is a Foo, so type[F] & type[Foo] == type[F].
    assert issubclass(cls, Foo)
    assert_type(cls, type[F])
    return cls()
"#,
);

testcase!(
    narrow_after_sibling_branch_narrows_other_var,
    r#"
from typing import assert_type
def f(cond: bool, other: object, value: int | str) -> None:
    if cond:
        pass
    elif isinstance(other, int):
        return
    else:
        return
    assert_type(value, int | str)
    if isinstance(value, int):
        assert_type(value, int)
    "#,
);

testcase!(
    narrow_after_sibling_branch_narrows_other_var_user_class,
    r#"
from typing import assert_type
class C: pass
def f(cond: bool, other: object, value: int | str) -> None:
    if cond:
        pass
    elif isinstance(other, C):  # narrows `other` via a builtin (isinstance) first used here
        return
    else:
        return
    if isinstance(value, int):
        assert_type(value, int)
    "#,
);

testcase!(
    test_narrow_attribute_facet_isinstance_filters_union,
    r#"
from typing import assert_type
class A:
    tag: str
class B:
    tag: int
class C:
    tag: bytes
def f(x: A | B | C) -> None:
    if isinstance(x.tag, str):
        assert_type(x, A)
    elif isinstance(x.tag, int):
        assert_type(x, B)
    else:
        assert_type(x, C)
def g(x: A | B | C) -> None:
    if not isinstance(x.tag, str):
        assert_type(x, B | C)
    else:
        assert_type(x, A)
"#,
);

testcase!(
    test_class_may_be_falsy,
    r#"
from typing import reveal_type

class MyClass:
    name: str

def myfn(x: MyClass | None):
    # `x` could be a falsy instance of a subclass of `MyClass`
    reveal_type(x and x.name)  # E: (MyClass & Falsy) | str | None
    "#,
);

testcase!(
    test_final_class_is_truthy,
    r#"
from typing import assert_type, final

@final
class MyClass:
    name: str

def myfn(x: MyClass | None):
    assert_type(x and x.name, str | None)
    "#,
);

testcase!(
    test_class_with_bool_may_be_falsy,
    r#"
from typing import reveal_type, final

@final
class MyClass:
    name: str
    def __bool__(self) -> bool: ...

def myfn(x: MyClass | None):
    reveal_type(x and x.name)  # E: (MyClass & Falsy) | str | None
    "#,
);

testcase!(
    test_enum_with_members_is_truthy,
    r#"
from enum import Enum
from typing import assert_type

class MyClass(Enum):
    X = 1

def myfn(x: MyClass | None):
    assert_type(x and x.name, str | None)
    "#,
);

testcase!(
    test_attribute_lookup_on_intersection,
    r#"
from typing import reveal_type
class A: ...
class B: ...
class C:
    x: A
class D:
    x: B
def f(c: C):
    if isinstance(c, D):
        reveal_type(c.x)  # E: A & B
    "#,
);

testcase!(
    test_impossible_facet_narrow,
    r#"
from typing import Never, assert_type
class Container: pass
class Env:
    def __init__(self) -> None:
        self.domains: Container = Container()
    def setup(self) -> None:
        if self.domains is None:
            assert_type(self, Never)
            # `Never` accepts all attribute writes, so this is technically valid. However,
            # this is often indicative of a bug, so we emit a warning.
            self.domains = Container()  # E: Assigning to attribute `domains` on an object with type `Never`
    "#,
);

// A handler sees the states where the `try` body may raise: assigning a literal cannot raise, so
// `may_raise()` is the only point that reaches the handler, after `created = True`.
testcase!(
    test_except_handler_sees_state_where_body_raises,
    r#"
from typing import Literal, assert_type

def may_raise() -> None:
    raise RuntimeError

def f() -> None:
    created = False
    try:
        created = True
        may_raise()
    except RuntimeError:
        assert_type(created, Literal[True])
    "#,
);

testcase!(
    test_never_container,
    r#"
from typing import assert_type, Never
def test_set(x: set[str] | set[Never]):
    if x:
        assert_type(x, set[str])
    else:
        assert_type(x, set[str] | set[Never])

def test_frozenset(x: frozenset[str] | frozenset[Never]):
    if x:
        assert_type(x, frozenset[str])
    else:
        assert_type(x, frozenset[str] | frozenset[Never])

def test_list(x: list[int] | list[Never]):
    if x:
        assert_type(x, list[int])
    else:
        assert_type(x, list[int] | list[Never])

def test_dict(x: dict[str, object] | dict[Never, object]):
    if x:
        assert_type(x, dict[str, object])
    else:
        assert_type(x, dict[str, object] | dict[Never, object])

    "#,
);

// https://github.com/pyrefly-org/pyrefly/issues/5159
testcase!(
    test_truthiness_narrow_typevar,
    r#"
from typing import reveal_type

def f[T: (float, float | None)](value: T) -> T:
    if value:
        reveal_type(value)  # E: revealed type: float & T
        return value / 100.0
    return value

def g[T: float | None](value: T) -> float:
    if value:
        reveal_type(value)  # E: revealed type: float & T
        return value / 100.0
    return 0.0

def h[T: (int, str, None)](value: T) -> T:
    if value:
        reveal_type(value)  # E: revealed type: (int & T) | (str & T)
        return value
    return value

def k[T: int | None](value: T) -> T:
    if value:
        reveal_type(value)  # E: revealed type: int & T
        return value
    reveal_type(value)  # E: revealed type: (Literal[0] & T) | (T & None)
    return value

def chained[T: int | str | None](value: T) -> int:
    if not isinstance(value, str):
        if value:
            reveal_type(value)  # E: revealed type: int & T
            return value
    return 0
"#,
);

// Primitive truthiness narrowing assumes builtin boolean behavior. Overrides on
// primitive subclasses are outside that model, including through TypeVar bounds.
testcase!(
    test_truthiness_primitive_override_out_of_scope,
    r#"
from typing import Literal, Never, assert_type

class FalsyInt(int):
    def __bool__(self) -> bool:
        return False

class FalsyStr(str):
    def __bool__(self) -> bool:
        return False

class FalsyBytes(bytes):
    def __bool__(self) -> bool:
        return False

def zero[T: int](value: T) -> Literal[0]:
    if not value:
        return value
    return 0

def empty_str[T: str](value: T) -> Literal[""]:
    if not value:
        return value
    return ""

def empty_bytes[T: bytes](value: T) -> Literal[b""]:
    if not value:
        return value
    return b""

# These calls can return nonzero or nonempty values at runtime. The static types
# record the supported primitive-truthiness model, not the custom overrides.
assert_type(zero(FalsyInt(1)), Literal[0])
assert_type(empty_str(FalsyStr("nonempty")), Literal[""])
assert_type(empty_bytes(FalsyBytes(b"nonempty")), Literal[b""])

# Custom boolean behavior on nonprimitive classes remains supported.
class Falsy:
    def __bool__(self) -> Literal[False]:
        return False

def custom[T: Falsy](value: T) -> T:
    if value:
        assert_type(value, Never)  # E: This code is unreachable
    return value
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/5544
testcase!(
    test_narrow_error_any_join,
    r#"
import missing_module  # pyrefly: ignore[missing-import]
from typing import Any, assert_type, reveal_type

def not_none() -> None:
    value = missing_module.get()
    if value is not None:
        pass
    assert_type(value, Any)
    reveal_type(value)  # E: revealed type: Unknown
    value[0]

def is_none() -> None:
    value = missing_module.get()
    if value is None:
        pass
    assert_type(value, Any)
    value[0]

def instance() -> None:
    value = missing_module.get()
    if isinstance(value, int):
        pass
    assert_type(value, Any)
    value[0]

def alternatives() -> None:
    value = missing_module.get()
    if isinstance(value, int) or isinstance(value, str):
        assert_type(value, int | str)
    assert_type(value, Any)
"#,
);

testcase!(
    test_narrow_any_join_boundaries,
    r#"
import missing_module  # pyrefly: ignore[missing-import]
from typing import Any, assert_type, reveal_type

def explicit(value: Any) -> None:
    if value is not None:
        pass
    assert_type(value, Any)
    if isinstance(value, int) or isinstance(value, str):
        assert_type(value, int | str)
    assert_type(value, Any)

def implicit(value) -> None:
    if value is not None:
        pass
    assert_type(value, Any)
    value[0]

def reassigned(flag: bool) -> None:
    value = missing_module.get()
    if flag:
        value = None
    reveal_type(value)  # E: revealed type: Unknown | None
    value[0]  # E: `None` is not subscriptable

class Box:
    value: object

def facet_reassigned(box: Box, flag: bool) -> None:
    box.value = missing_module.get()
    if flag:
        box.value = None
    reveal_type(box.value)  # E: revealed type: Unknown | None
    box.value[0]  # E: `None` is not subscriptable

def annotated(value: Any | None) -> None:
    assert_type(value, Any | None)
    value[0]  # E: `None` is not subscriptable

def terminated() -> None:
    value = missing_module.get()
    if value is not None:
        return
    assert_type(value, None)
    value[0]  # E: `None` is not subscriptable
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/5255
testcase!(
    test_narrow_or_placeholder_gradual,
    r#"
from typing import Any, assert_type

class A:
    val: int | None

class B(A):
    pass

def nested_flag_and(x, flag: bool) -> int:
    flag = flag and x is not None
    if x is not None:
        if flag:
            return 0
        else:
            assert_type(x, Any)
            return x - 1
    return 0

def get_vmap_pattern(ref_dim, idx_is_batched: bool) -> int:
    will_add_int_batcher = ref_dim is not None and idx_is_batched
    if ref_dim is not None:
        if will_add_int_batcher:
            return 0
        else:
            assert_type(ref_dim, Any)
            return ref_dim - 1
    return 0

def swap_vmap_pattern(ref_dim, val_dim, indexers: bool) -> int:
    ref_is_batched = ref_dim is not None
    val_is_batched = val_dim is not None
    if not ref_is_batched:
        raise ValueError()
    if not indexers:
        if ref_is_batched and not val_is_batched:
            return 0
        else:
            assert_type(ref_dim, Any)
            return ref_dim - 1
    return 0

def non_literal_eq_branch(x, y: int) -> None:
    if x is not None and x != y:
        pass
    else:
        assert_type(x, Any)

def preserve_facets_and_subtypes(x: A, flag: bool) -> None:
    if x.val is not None:
        if x is not None and flag:
            pass
        else:
            assert_type(x.val, int)
    if not isinstance(x, B) and flag:
        pass
    else:
        assert_type(x, A)
    "#,
);

// https://github.com/pyrefly-org/pyrefly/issues/5546
testcase!(
    test_narrow_or_to_class_extending_any,
    r#"
from typing import Any, TypeGuard, reveal_type

class C(Any):
    pass

def has(cls: type) -> TypeGuard[type[C]]:
    return hasattr(cls, "tag")

def has2(cls: type) -> TypeGuard[type[C]]:
    return hasattr(cls, "tag")

def is_c(x: object) -> TypeGuard[C]:
    return True

def repeated_guard(t: type[object]) -> None:
    if has(t) or has(t):
        reveal_type(t)  # E: revealed type: type[C]
        t.tag

def different_guards(t: type[object]) -> None:
    if has(t) or has2(t):
        reveal_type(t)  # E: revealed type: type[C]

def instance_guard(x: object) -> None:
    if is_c(x) or is_c(x):
        reveal_type(x)  # E: revealed type: C

def one_branch_does_not_narrow(t: type[object]) -> None:
    if has(t) or isinstance(t, type):
        reveal_type(t)  # E: revealed type: type[object]

def gradual_base(x) -> None:
    if isinstance(x, int) or isinstance(x, str):
        reveal_type(x)  # E: revealed type: int | str

class Holder:
    t: type[object]

def attribute(o: Holder) -> None:
    if has(o.t) or has(o.t):
        reveal_type(o.t)  # E: revealed type: type[C]

def control_flow_merge(t: type[object], flag: bool) -> None:
    if flag:
        if not has(t):
            return
    else:
        if not has2(t):
            return
    reveal_type(t)  # E: revealed type: type[C]

def covering_branches(x: bool) -> None:
    # The branches are `Literal[True]` and `Literal[False]`, which together cover `bool`.
    if x or not x:
        reveal_type(x)  # E: revealed type: bool

blocked: list[str] = []

def takes_int(x: int) -> None: ...

def base_contains_any(x: int | Any | None) -> None:
    if x is None or x in blocked:
        return
    takes_int(x)
    "#,
);

// https://github.com/pyrefly-org/pyrefly/issues/5147
testcase!(
    test_isinstance_union_with_typevar_classinfo,
    r#"
from typing import assert_type, reveal_type

def f[T](value: int | str, cls: type[T]) -> None:
    if isinstance(value, cls):
        reveal_type(value)  # E: revealed type: (int & T) | (str & T)
    else:
        assert_type(value, int | str)

def g[T: int](value: int | str, cls: type[T]) -> None:
    if isinstance(value, cls):
        assert_type(value, T)

def h[T](value: int, cls: type[T]) -> None:
    if isinstance(value, cls):
        reveal_type(value)  # E: revealed type: int & T

def checked_cast[T](value: int | str, cls: type[T]) -> T:
    if isinstance(value, cls):
        return value
    raise TypeError()
    "#,
);

testcase!(
    test_isinstance_union_with_typevar_member,
    r#"
from collections.abc import Awaitable
from typing import reveal_type

def f[V](x: int | V) -> None:
    if isinstance(x, Awaitable):
        reveal_type(x)  # E: revealed type: Awaitable[Unknown] & V
    "#,
);

testcase!(
    test_isinstance_typevar_disjoint_from_final_class,
    r#"
from re import Pattern
from typing import assert_type, reveal_type

def f[S: (str, bytes)](x: S | Pattern[S]) -> None:
    if isinstance(x, Pattern):
        assert_type(x, Pattern[S])

def g[T: str](x: T) -> None:
    if isinstance(x, Pattern):
        reveal_type(x)  # E: revealed type: Never
    "#,
);

testcase!(
    test_issubclass_narrows_union,
    r#"
from typing import assert_type
class A: ...
def f(x: int | type[A]):
    if isinstance(x, type) and issubclass(x, A):
        assert_type(x, type[A])
    else:
        assert_type(x, int)
    "#,
);

testcase!(
    test_eq_narrow_user_defined_eq,
    r#"
from typing import Literal, assert_type

class C:
    def __eq__(self, other: object) -> bool:
        return True

class A:
    c: C
    y: int | None

def f(c: C, x: int | C, a: A) -> None:
    if c == 3:
        assert_type(c, C)
    if x == 3:
        assert_type(x, Literal[3] | C)
    if a.c == 3 or a.y is not None:
        assert_type(a.y, int | None)
    "#,
);

testcase!(
    test_eq_narrow_stdlib_cross_class_equality,
    r#"
from collections import UserString
from fractions import Fraction
from typing import assert_type

def f(a: Fraction | str, b: UserString | int) -> None:
    if a == 1:
        assert_type(a, Fraction)
    if b == "x":
        assert_type(b, UserString)
    "#,
);

testcase!(
    test_narrow_tuple_elements_any_is_none,
    r#"
from typing import assert_type

def f(a: int | None, b: str | None):
    values = (a, b)
    if any(v is None for v in values):
        assert_type(values, tuple[int | None, str | None])
        raise ValueError()
    assert_type(values, tuple[int, str])

def g(a: int | None, b: str | None):
    values = (a, b)
    if all(v is not None for v in values):
        assert_type(values, tuple[int, str])
    else:
        assert_type(values, tuple[int | None, str | None])

def h(a: int | None, b: str | None):
    values = (a, b)
    if any(v is None for v in values if v != 0):
        raise ValueError()
    assert_type(values, tuple[int | None, str | None])
    "#,
);

testcase!(
    test_narrow_tuple_elements_none_check_drops_impossible_members,
    r#"
from typing import assert_type

def f(values: tuple[None, str] | tuple[int, int] | tuple[int | None]):
    if any(v is None for v in values):
        raise ValueError()
    assert_type(values, tuple[int, int] | tuple[int])

def g(values: tuple[None, str] | tuple[int, int] | tuple[int | None]):
    if all(v is not None for v in values):
        assert_type(values, tuple[int, int] | tuple[int])
    "#,
);

testcase!(
    test_narrow_tuple_elements_none_check_alias_and_shadowing,
    r#"
from typing import Iterable, assert_type

def mixed_any(values: tuple[int | None, str | None], use_builtin: bool):
    if use_builtin:
        check = any
    else:
        def check(it: Iterable[bool]) -> bool:
            return False
    if check(v is None for v in values):
        raise ValueError()
    assert_type(values, tuple[int | None, str | None])

def mixed_all(values: tuple[int | None, str | None], use_builtin: bool):
    if use_builtin:
        check = all
    else:
        def check(it: Iterable[bool]) -> bool:
            return True
    if check(v is not None for v in values):
        assert_type(values, tuple[int | None, str | None])

def shadowed(values: tuple[int | None, str | None]):
    def any(it: Iterable[bool]) -> bool:
        return False
    if any(v is None for v in values):
        raise ValueError()
    assert_type(values, tuple[int | None, str | None])
    "#,
);

testcase!(
    test_narrow_tuple_elements_none_check_through_variable,
    r#"
from typing import assert_type

def f(a: int | None, b: str | None):
    values = (a, b)
    ok = all(v is not None for v in values)
    if ok:
        assert_type(values, tuple[int, str])
    "#,
);

// Every branch refers to the same builtin, including through shared alias bindings.
testcase!(
    test_special_export_phi_shared_ancestors,
    r#"
from typing import Any, assert_type, cast

def merged_len(values: tuple[int] | tuple[int, int], flag: bool):
    if flag:
        size = len
    else:
        size = len
    if size(values) == 1:
        assert_type(values, tuple[int])

def conditional_len(values: tuple[int] | tuple[int, int], flag: bool):
    size = len
    if flag:
        size = len
    if size(values) == 1:
        assert_type(values, tuple[int])

def nested_len(values: tuple[int] | tuple[int, int], a: bool, b: bool):
    size = len
    if a:
        if b:
            size = len
    if size(values) == 1:
        assert_type(values, tuple[int])

def merged_cast(value: Any, flag: bool):
    if flag:
        convert = cast
    else:
        convert = cast
    assert_type(convert("str", value), str)

def merged_all(values: tuple[int | None, str | None], flag: bool):
    if flag:
        check = all
    else:
        check = all
    if check(v is not None for v in values):
        assert_type(values, tuple[int, str])
    "#,
);

testcase!(
    test_special_export_historical_callees,
    r#"
from typing import Any, Callable, Iterable, assert_type

class Checks:
    def all(self, it: Iterable[bool]) -> bool:
        return True

def custom_all_alias(values: tuple[int | None], fake: Callable[[Iterable[bool]], bool]):
    check = fake
    saved = check
    check = all
    if saved(v is not None for v in values):
        assert_type(values, tuple[int | None])
        return values[0] + 1  # E: `+` is not supported between `None` and `Literal[1]`

def custom_any_alias(values: tuple[int | None], fake: Callable[[Iterable[bool]], bool]):
    check = fake
    saved = check
    check = any
    if saved(v is None for v in values):
        raise ValueError()
    assert_type(values, tuple[int | None])
    return values[0] + 1  # E: `+` is not supported between `None` and `Literal[1]`

def custom_all_saved(values: tuple[int | None], fake: Callable[[Iterable[bool]], bool]):
    check = fake
    ok = check(v is not None for v in values)
    check = all
    if ok:
        assert_type(values, tuple[int | None])
        return values[0] + 1  # E: `+` is not supported between `None` and `Literal[1]`

def custom_any_saved(values: tuple[int | None], fake: Callable[[Iterable[bool]], bool]):
    check = fake
    missing = check(v is None for v in values)
    check = any
    if missing:
        raise ValueError()
    assert_type(values, tuple[int | None])
    return values[0] + 1  # E: `+` is not supported between `None` and `Literal[1]`

def builtin_all_alias(values: tuple[int | None], fake: Callable[[Iterable[bool]], bool]):
    from builtins import all as check
    saved = check
    check = fake
    if saved(v is not None for v in values):
        assert_type(values, tuple[int])

def builtin_all_saved(values: tuple[int | None], fake: Callable[[Iterable[bool]], bool]):
    from builtins import all as check
    ok = check(v is not None for v in values)
    check = fake
    if ok:
        assert_type(values, tuple[int])

def repeated_name(values: tuple[int | None]):
    check = all
    saved = check
    check = saved
    if check(v is not None for v in values):
        assert_type(values, tuple[int])

def qualified_custom_saved(values: tuple[int | None], fake: Checks):
    b = fake
    ok = b.all(v is not None for v in values)
    import builtins as b
    if ok:
        assert_type(values, tuple[int | None])
        return values[0] + 1  # E: `+` is not supported between `None` and `Literal[1]`

def qualified_builtin_saved(values: tuple[int | None], fake: Checks):
    import builtins as b
    ok = b.all(v is not None for v in values)
    b = fake
    if ok:
        assert_type(values, tuple[int])

def qualified_cast(value: Any):
    import typing as t
    saved = t.cast
    t = value
    assert_type(saved("int", value), int)
    "#,
);

testcase!(
    test_special_export_loop_import_identity,
    r#"
import builtins as b
from builtins import hasattr as has
from typing import assert_type

class Base:
    pass

def cold_hasattr(xs: list[Base]):
    for x in xs:
        if hasattr(x, "attr"):
            return x.attr

def warm_hasattr(xs: list[Base]):
    for x in xs:
        if hasattr(x, "attr"):
            return x.attr

def warm_while(xs: list[Base]):
    while xs:
        x = xs.pop()
        if hasattr(x, "attr"):
            return x.attr

def cold_type(parts: list[int | str]):
    for part in parts:
        if type(part) is int:
            assert_type(part, int)

def warm_type(parts: list[int | str]):
    for part in parts:
        if type(part) is int:
            assert_type(part, int)

def qualified_capture(xs: list[Base]):
    for x in xs:
        if b.hasattr(x, "attr"):
            return x.attr

def imported_capture(xs: list[Base]):
    for x in xs:
        if has(x, "attr"):
            return x.attr

def qualified_local(xs: list[Base]):
    import builtins as local_b
    for x in xs:
        if local_b.hasattr(x, "attr"):
            return x.attr

def plain_module(xs: list[Base]):
    import builtins
    for x in xs:
        if builtins.hasattr(x, "attr"):
            return x.attr

def nested_loops(xs: list[Base], ys: list[int]):
    import builtins as local_b
    for x in xs:
        for y in ys:
            if local_b.hasattr(x, "attr"):
                return x.attr
            if y:
                continue
            break

def tuple_guard(values: tuple[int | None], xs: list[int]):
    for _ in xs:
        if any(v is None for v in values):
            raise ValueError()
        assert_type(values, tuple[int])

def saved_tuple_guard(values: tuple[int | None], xs: list[int]):
    for _ in xs:
        ok = all(v is not None for v in values)
        if ok:
            assert_type(values, tuple[int | None])
    "#,
);

testcase!(
    test_special_export_loop_rebinding,
    r#"
from typing import Iterable, assert_type

def fake(it: Iterable[bool]) -> bool:
    return True

def reassigned(values: tuple[int | None], xs: list[int]):
    from builtins import all as check
    for _ in xs:
        if check(v is not None for v in values):
            assert_type(values, tuple[int | None])
        check = fake

def conditional(values: tuple[int | None], xs: list[int], flag: bool):
    from builtins import all as check
    for _ in xs:
        if check(v is not None for v in values):
            assert_type(values, tuple[int | None])
        if flag:
            check = fake

def walrus(values: tuple[int | None], xs: list[int]):
    from builtins import all as check
    for _ in xs:
        if check(v is not None for v in values):
            assert_type(values, tuple[int | None])
        _ = (check := fake)

def loop_target(values: tuple[int | None]):
    from builtins import all as check
    for check in [fake]:
        if check(v is not None for v in values):
            assert_type(values, tuple[int | None])
    "#,
);

testcase!(
    test_tuple_none_check_matching_and_invalidation,
    r#"
from typing import AsyncIterable, assert_type

def unsupported_predicates(values: tuple[int | None], other: int | None):
    if any(v is not None for v in values):
        assert_type(values, tuple[int | None])
    if all(v is None for v in values):
        assert_type(values, tuple[int | None])
    if any(other is None for v in values):
        raise ValueError()
    assert_type(values, tuple[int | None])

def filtered_all(values: tuple[int | None], flag: bool):
    if all(v is not None for v in values if flag):
        assert_type(values, tuple[int | None])

def multiple_generators(values: tuple[int | None]):
    if all(v is not None for row in [values] for v in row):
        assert_type(values, tuple[int | None])

async def asynchronous_generator(values: tuple[int | None] | AsyncIterable[int | None]):
    if all(v is not None async for v in values):  # E: not assignable to parameter `iterable` # E: not an async iterable
        assert_type(values, tuple[int | None] | AsyncIterable[int | None])

def reassigned_subject(values: tuple[int | None], replacement: tuple[int | None]):
    ok = all(v is not None for v in values)
    values = replacement
    if ok:
        assert_type(values, tuple[int | None])

def conditional_reassignment(values: tuple[int | None], replacement: tuple[int | None], flag: bool):
    ok = all(v is not None for v in values)
    if flag:
        values = replacement
    if ok:
        assert_type(values, tuple[int | None])

def shadowed_all(values: tuple[int | None]):
    def all(it) -> bool:
        return True
    if all(v is not None for v in values):
        assert_type(values, tuple[int | None])

def different_builtins(values: tuple[int | None], flag: bool):
    if flag:
        check = any
    else:
        check = all
    if check(v is not None for v in values):
        assert_type(values, tuple[int | None])

def empty_tuple(values: tuple[()] | tuple[None]):
    if any(v is None for v in values):
        raise ValueError()
    assert_type(values, tuple[()])

def asserted_all(values: tuple[int | None]):
    assert all(v is not None for v in values)
    assert_type(values, tuple[int])

def negated_saved_any(values: tuple[int | None]):
    missing = any(v is None for v in values)
    if not missing:
        assert_type(values, tuple[int])

def unchanged_mutable(values: list[int | None]):
    ok = all(v is not None for v in values)
    values.append(None)
    if ok:
        assert_type(values, list[int | None])
    "#,
);

testcase!(
    test_tuple_none_check_keywords,
    r#"
from typing import assert_type

def any_keywords(values: tuple[int | None]):
    if any((v is None for v in values), unexpected=True):  # E: Unexpected keyword
        raise ValueError()
    assert_type(values, tuple[int | None])

def all_keywords(values: tuple[int | None]):
    if all((v is not None for v in values), unexpected=True):  # E: Unexpected keyword
        assert_type(values, tuple[int | None])
    "#,
);

testcase!(
    test_aliased_condition_narrows_captured_name_defined_twice,
    r#"
from typing import assert_type
import random
x: int | None = None
if random.random() > 0.5:
    x = 1
def f() -> int:
    ok = x is not None
    if ok:
        assert_type(x, int)
        return x
    return 0
    "#,
);

// The annotated definition after the function is the name's static binding; the narrow through
// the aliased condition still holds in the body.
testcase!(
    test_aliased_condition_narrows_captured_name_annotated_after_function,
    r#"
from typing import assert_type
x = None
def f() -> int:
    ok = x is not None
    if ok:
        assert_type(x, int)
        return x
    return 0
x: int | None = 1
    "#,
);

testcase!(
    test_operator_truth_type_narrowing,
    r#"
from typing import assert_type
import operator
def f(x: str | None):
    if operator.truth(x):
        assert_type(x, str)
    "#,
);

// A class body that reads a name from an enclosing scope keeps the enclosing value on the paths
// of a merge that do not narrow the name.
testcase!(
    test_class_body_merge_keeps_enclosing_value,
    r#"
from typing import assert_type
def get() -> int | None: ...
def cond() -> bool: ...
x: int | None = get()
class C:
    if cond():
        assert x is not None
    assert_type(x, int | None)
def f(y: int | None) -> None:
    class D:
        if cond():
            assert y is not None
        assert_type(y, int | None)
def g(z: int | None) -> None:
    class E:
        if cond():
            assert z is not None
        w = z
        assert_type(w, int | None)
        z = 1
"#,
);

// A scope that reads a name from an enclosing scope (a comprehension, a lambda, a class body)
// keeps the enclosing value on the paths of a boolean operation that do not narrow the name.
testcase!(
    test_bool_op_paths_in_nested_scope_keep_enclosing_value,
    r#"
from typing import assert_type

class Box:
    flag: bool | None

def f(xs: list[float], flag: bool | None, box: Box) -> None:
    a = [(x < 0 or flag) and assert_type(flag, bool | None) for x in xs]
    b = [x for x in xs if (x < 0 or flag) and assert_type(flag, bool | None)]
    c = [assert_type(flag, bool | None) if (x < 0 or flag) else 0 for x in xs]
    d = lambda x: (x < 0 or flag) and assert_type(flag, bool | None)
    def g(x: float) -> None:
        (x < 0 or flag) and assert_type(flag, bool | None)
    (xs[0] < 0 or flag) and assert_type(flag, bool | None)
    e = [(not flag or x < 0) and assert_type(flag, bool | None) for x in xs]
    h = [[(x < 0 or flag) and assert_type(flag, bool | None) for y in xs] for x in xs]
    i = [(x < 0 or box.flag) and assert_type(box.flag, bool | None) for x in xs]
    class Inner:
        (xs[0] < 0 or flag) and assert_type(flag, bool | None)
"#,
);

// `a < b < c` is `a < b and b < c`, so each comparison narrows its own left operand, and the
// earlier operands that `is`, or `is` and `==`, chain to it are the same object, or equal to it.
testcase!(
    test_chained_comparison_narrows_each_left_operand,
    r#"
from typing import Literal, assert_type
def length(t: tuple[()] | tuple[int], n: Literal[0, 1]) -> None:
    if len(t) <= n != 0:
        assert_type(t, tuple[()] | tuple[int])
        assert_type(n, Literal[1])
def length_in_middle(t: tuple[()] | tuple[int] | tuple[int, int]) -> None:
    if 0 < len(t) <= 1:
        assert_type(t, tuple[()] | tuple[int])
def is_not(x: bool | None, y: Literal[True]) -> None:
    if x is not None is not y:  # E: Identity comparison `None is not True` is always True
        assert_type(x, bool)
    else:
        assert_type(x, bool | None)
def literals(x: Literal[1, 2], y: Literal[1, 2]) -> None:
    if x < y == 2:
        assert_type(x, Literal[1, 2])
        assert_type(y, Literal[2])
def not_equal(x: Literal["a", "b"], y: Literal["a", "b"]) -> None:
    if x != y == "a":
        assert_type(x, Literal["a", "b"])
        assert_type(y, Literal["a"])
def identity(x: int | None, y: int | None) -> None:
    if x is y is None:
        assert_type(x, None)
        assert_type(y, None)
def equality(x: Literal[1, 2], y: Literal[1, 2]) -> None:
    if x == y == 2:
        assert_type(x, Literal[2])
        assert_type(y, Literal[2])
def equal_then_identical(x: int | None, y: int | None) -> None:
    if x == y is None:
        assert_type(x, int | None)
        assert_type(y, None)
    "#,
);

// A condition stored in a name narrows where the name's value is a join of the stored condition
// and values whose branches are dead at solve time, as when they end in a `NoReturn` call. Where
// another value is live, or the narrowed name is rebound after the condition, nothing narrows.
testcase!(
    test_stored_condition_through_join_with_dead_branches,
    r#"
from typing import NoReturn, TypeGuard, assert_type

class A:
    def a_only(self) -> None: ...

class B: ...

def stop() -> NoReturn: ...

def is_a(x: object) -> TypeGuard[A]: ...

def isinstance_condition(c: A | B, flag: bool) -> None:
    ok = False
    if flag:
        ok = isinstance(c, A)
    else:
        ok = True
        stop()
    if ok:
        c.a_only()
        assert_type(c, A)
    if not ok:
        assert_type(c, B)

def negated_condition(c: A | B, flag: bool) -> None:
    ok = True
    if flag:
        ok = not isinstance(c, A)
    else:
        stop()
    if ok:
        assert_type(c, B)

def none_condition(c: A | None, flag: bool) -> None:
    ok = False
    if flag:
        ok = c is not None
    else:
        stop()
    if ok:
        assert_type(c, A)

def type_guard_condition(c: A | B, flag: bool) -> None:
    ok = False
    if flag:
        ok = is_a(c)
    else:
        stop()
    if ok:
        assert_type(c, A)

def live_branch(c: A | B, flag: bool) -> None:
    ok = True
    if flag:
        ok = isinstance(c, A)
    if ok:
        assert_type(c, A | B)

def self_reference(c: A | None, flag: bool, ok: bool) -> None:
    if flag:
        ok = c is not None
    else:
        ok = not ok
        stop()
    if ok:
        assert_type(c, A)
    else:
        assert_type(c, None)

def subject_rebound(c: A | B, d: A | B, flag: bool) -> None:
    ok = False
    if flag:
        ok = isinstance(c, A)
        c = d
    else:
        stop()
    if ok:
        assert_type(c, A | B)
    "#,
);

// In code that is dead only at solve time, a stored condition read through a join whose other
// branch is dead narrows as the condition stored directly does, which can leave a name `Never`.
testcase!(
    test_stored_condition_through_join_in_dead_code,
    r#"
from typing import Literal, NoReturn

class T:
    a: "T"
    def __bool__(self) -> Literal[True]: ...

def make() -> T: ...

def stop() -> NoReturn: ...

def direct(p: T) -> None:
    y = p
    if (x := 14):  # E: Integer literal used as condition
        return
    elif (x := 16):  # E: Integer literal used as condition
        assert (y or (x := 17)) is y  # E: This code is unreachable
    p.a = p  # E: Assigning to attribute `a` on an object with type `Never` # E: This code is unreachable

def through_join(p: T, flag: bool) -> None:
    y = p
    if flag:
        y = make()
        stop()
    if (x := 14):  # E: Integer literal used as condition
        return
    elif (x := 16):  # E: Integer literal used as condition
        assert (y or (x := 17)) is y  # E: This code is unreachable
    p.a = p  # E: Assigning to attribute `a` on an object with type `Never` # E: This code is unreachable
    "#,
);

// A method that writes many attributes of `self` keeps the narrows of all of them, so the narrow of
// an attribute written after the others holds where it is read.
fn env_narrow_after_many_attribute_writes() -> TestEnv {
    const N: usize = 60;
    let mut code = String::from(
        "from typing import assert_type\n\nclass Foo:\n    def __init__(self, x: str | None) -> None:\n",
    );
    for i in 0..N {
        writeln!(code, "        self.a{i} = {i}").unwrap();
    }
    code.push_str("        self.x = x\n        if self.x is not None:\n");
    code.push_str("            assert_type(self.x, str)\n            self.y = int(self.x)\n");
    TestEnv::one("gen", &code)
}

testcase!(
    test_narrow_after_many_attribute_writes,
    env_narrow_after_many_attribute_writes(),
    r#"
from gen import Foo
"#,
);

// A dict with more than 50 keys keeps the narrows of the keys written after them.
fn env_dict_with_many_keys_keeps_key_narrows() -> TestEnv {
    const N: usize = 60;
    let mut code = String::from(
        "from typing import assert_type\n\nclass Foo: ...\nclass Bar: ...\n\ndef f() -> None:\n    mapping: dict[str, list[Foo] | list[Bar]] = {",
    );
    for i in 0..N {
        write!(code, "\"k{i}\": [Foo()], ").unwrap();
    }
    code.push_str(
        "}\n    mapping[\"foo\"] = [Foo()]\n    assert_type(mapping[\"foo\"], list[Foo])\n",
    );
    TestEnv::one("gen", &code)
}

testcase!(
    test_dict_with_many_keys_keeps_key_narrows,
    env_dict_with_many_keys_keeps_key_narrows(),
    r#"
from gen import f
"#,
);

// A join keeps the entry of a facet that no branch changed, such as the entry that a key of a dict
// literal records for completions, so a later narrow of that key keeps the key's place.
testcase!(
    test_join_keeps_facet_that_no_branch_changed,
    r#"
from typing import reveal_type
def f(cond: bool) -> None:
    d = {"a": 1, "b": 2}
    d["c"] = 3
    if cond:
        d["c"] = 4
    d["b"] = 5
    reveal_type(d)  # E: revealed type: dict[str, int] (_["b"]: Literal[5], _["c"]: Literal[3, 4])
"#,
);

// A loop whose body reassigns a name and writes many of its attributes makes the loop's head, the
// reassignment and the writes one cycle, whose answers carry the attributes' narrows from one
// iteration of the cycle to the next.
fn env_cycle_with_many_attribute_narrows() -> TestEnv {
    const N: usize = 40;
    let mut code = String::from(
        "from typing import Literal, assert_type\n\nclass Node:\n    next: \"Node\"\n",
    );
    for i in 0..N {
        writeln!(code, "    a{i}: int | None").unwrap();
    }
    code.push_str("\ndef f(x: Node, n: int) -> None:\n");
    for i in 0..N {
        writeln!(code, "    x.a{i} = 0").unwrap();
    }
    code.push_str("    while n > 0:\n        n -= 1\n        assert_type(x.a0, Literal[0, 1])\n");
    code.push_str("        x = x.next\n");
    for i in 0..N {
        writeln!(code, "        x.a{i} = 1").unwrap();
    }
    writeln!(code, "    assert_type(x.a{}, Literal[0, 1])", N - 1).unwrap();
    TestEnv::one("gen", &code)
}

testcase!(
    test_cycle_with_many_attribute_narrows,
    env_cycle_with_many_attribute_narrows(),
    r#"
from gen import f
"#,
);

// A long chain of writes to the attributes of one name, as generated bindings to a native library
// make, keeps the name's narrow and the narrows of all the attributes it writes.
fn env_long_chain_of_writes_keeps_narrows() -> TestEnv {
    const N: usize = 300;
    let mut code = String::from(
        "from typing import Literal, assert_type\n\nclass Function:\n    restype: object\n\n\
         class Library:\n    def __getattr__(self, name: str) -> Function: ...\n\n\
         def load() -> Library | None: ...\n\nlib = load()\nif lib is None:\n    raise ImportError()\n",
    );
    for i in 0..N {
        writeln!(code, "lib.f{i}.restype = {i}").unwrap();
    }
    code.push_str("assert_type(lib, Library)\n");
    code.push_str("assert_type(lib.f49.restype, Literal[49])\n");
    writeln!(code, "assert_type(lib.f{0}.restype, Literal[{0}])", N - 1).unwrap();
    TestEnv::one("gen", &code)
}

testcase!(
    test_long_chain_of_writes_keeps_narrows,
    env_long_chain_of_writes_keeps_narrows(),
    r#"
from gen import lib
"#,
);

// Solving the end of a very long chain of narrows first, as a function's inferred return type does,
// must not exhaust the solver's stack.
fn env_long_chain_solved_from_its_end() -> TestEnv {
    const N: usize = 5000;
    let mut code = String::from("class Foo:\n    a: int | None = None\n\ndef f(foo: Foo):\n");
    for i in 0..N {
        writeln!(code, "    foo.a = {i}").unwrap();
    }
    code.push_str("    return foo.a\n");
    TestEnv::one("gen", &code)
}

testcase!(
    test_long_chain_solved_from_its_end,
    env_long_chain_solved_from_its_end(),
    r#"
from typing import Literal, assert_type
from gen import f, Foo
assert_type(f(Foo()), Literal[4999])
"#,
);

// Each `with` statement, each `try` statement with an `except` clause and each `if`/`else` joins its
// paths into the chain of the names that it writes, so a function made of many of them builds a
// long chain of merges. Solving its inferred return type from the end must not exhaust the stack,
// whichever kind of statement makes the chain.
fn env_long_chain_of_joining_statements() -> TestEnv {
    const N: usize = 2000;
    let mut code = String::from(
        "from contextlib import nullcontext, suppress\n\nclass Foo:\n    a: int = 0\n\ndef f(x: Foo):\n",
    );
    code.push_str(&"    with nullcontext():\n        x.a = 1\n".repeat(N));
    code.push_str("    return x.a\n\ndef g(x: Foo):\n");
    code.push_str(&"    with suppress(Exception):\n        x.a = 1\n".repeat(N));
    code.push_str("    return x.a\n\ndef h(x: Foo):\n");
    code.push_str(&"    try:\n        x.a = 1\n    except Exception:\n        pass\n".repeat(N));
    code.push_str("    return x.a\n\ndef k(x: Foo, c: bool):\n");
    code.push_str(&"    if c:\n        x.a = 1\n    else:\n        x.a = 2\n".repeat(N));
    code.push_str("    return x.a\n");
    TestEnv::one("gen", &code)
}

testcase!(
    test_long_chain_of_joining_statements_solved_from_its_end,
    env_long_chain_of_joining_statements(),
    r#"
from typing import Literal, assert_type
from gen import f, g, h, k, Foo
assert_type(f(Foo()), Literal[1])
assert_type(g(Foo()), int)
assert_type(h(Foo()), int)
assert_type(k(Foo(), True), Literal[1, 2])
"#,
);

// A merge whose join is the entry it started from leaves the entry as it was. In a class body,
// whose names are unset entering its loop, a `for` loop that definitely runs then carries no entry
// of its own for a name past its back edges, even where the loop's head is all an inner loop left.
testcase!(
    test_class_body_loop_head_left_by_inner_loop,
    r#"
from typing import Literal, assert_type

def more() -> bool: ...

x = 1

class InFor:
    for _e in [1, 2]:
        for _f in []:
            print(x)  # E: `x` may be uninitialized
        try:
            pass
        except ValueError as x:
            pass
    if _e:
        del x

class InFinally:
    for _e in [1, 2]:
        for _f in []:
            print(x)  # E: `x` may be uninitialized
        try:
            pass
        finally:
            for x in []:
                pass
    if _e:
        del x

class InWhile:
    for _e in [1, 2]:
        while more():
            print(x)  # E: `x` may be uninitialized
        try:
            pass
        except ValueError as x:
            pass
    if _e:
        del x

class Nested:
    for _e in [1, 2]:
        for _g in [1, 2]:
            for _f in []:
                print(x)  # E: `x` may be uninitialized
            try:
                pass
            except ValueError as x:
                pass
    if _e:
        del x

def control() -> None:
    x = 1
    for _e in [1, 2]:
        for _f in []:
            print(x)
        try:
            pass
        except ValueError as x:
            pass
    if _e:
        del x
"#,
);

// A loop's head joins the writes that its back edges make to the attributes of the entry entering
// the loop, also where that entry is a checkpoint of a long chain, as it is after 100 or 200
// updates of the name: the write in the loop's body reaches the reads in the loop and after it.
fn env_loop_entered_at_checkpoint() -> TestEnv {
    let mut code = String::from(
        "from typing import Literal, assert_type\n\nclass Foo:\n    a: int | str = 0\n    b: int = 0\n\n\
         class Bar:\n    a: int | None = None\n    b: int | None = None\n",
    );
    for updates in [99, 100, 101, 199, 200, 201] {
        writeln!(
            code,
            "\ndef writes_{updates}(x: Foo, flag: bool) -> None:\n    x.a = 1"
        )
        .unwrap();
        for _ in 1..updates {
            code.push_str("    x.b = 0\n");
        }
        code.push_str(
            "    while flag:\n        assert_type(x.a, Literal[1, \"s\"])\n        x.a = \"s\"\n    \
             assert_type(x.a, Literal[1, \"s\"])\n",
        );
        writeln!(
            code,
            "\ndef narrows_{updates}(x: Bar, flag: bool) -> None:\n    assert x.a is not None"
        )
        .unwrap();
        for _ in 1..updates {
            code.push_str("    assert x.b is not None\n");
        }
        code.push_str(
            "    while flag:\n        assert_type(x.a, int | None)\n        x.a = None\n    \
             assert_type(x.a, int | None)\n",
        );
    }
    TestEnv::one("gen", &code)
}

testcase!(
    test_loop_entered_at_checkpoint_joins_back_edge_writes,
    env_loop_entered_at_checkpoint(),
    r#"
from gen import Foo
"#,
);

// A loop whose body makes a long chain of writes before it writes an attribute again: the
// attribute's narrow before the loop and the body's write both reach the code after the loop.
fn env_loop_body_with_long_chain() -> TestEnv {
    let mut code = String::from(
        "from typing import Literal, assert_type\n\nclass Foo:\n    a: str = \"\"\n    b: int = 0\n\n\
         def f(x: Foo, k: int) -> None:\n    x.a = \"p\"\n",
    );
    for _ in 0..98 {
        code.push_str("    x.b = 0\n");
    }
    code.push_str("    while k > 0:\n");
    for _ in 0..99 {
        code.push_str("        x.b = 1\n");
    }
    code.push_str(
        "        x.a = \"s\"\n        k -= 1\n    assert_type(x.a, Literal[\"p\", \"s\"])\n",
    );
    TestEnv::one("gen", &code)
}

testcase!(
    test_loop_body_with_long_chain_keeps_both_values,
    env_loop_body_with_long_chain(),
    r#"
from gen import f
"#,
);

// Solving the end of a chain of merges, as a function's inferred return type does, recurses through
// a bounded part of the chain, whether its branches make long chains of writes, just short of a
// checkpoint or just long enough for one, or a single write each.
fn env_long_chain_of_merges_solved_from_its_end() -> TestEnv {
    let mut code = String::from(
        "class Foo:\n    a: int | None = None\n    b: int | None = None\n\n\
         def write_one(x: Foo, flag: bool):\n    x.b = 0\n",
    );
    for _ in 0..400 {
        code.push_str("    if flag:\n        x.a = 1\n");
    }
    code.push_str("    return x.a\n");
    for writes in [98, 99] {
        writeln!(
            code,
            "\ndef write_{writes}(x: Foo, flag: bool):\n    x.b = 0"
        )
        .unwrap();
        for _ in 0..5 {
            code.push_str("    if flag:\n");
            for _ in 0..writes {
                code.push_str("        x.a = 1\n");
            }
            code.push_str("    else:\n");
            for _ in 0..writes {
                code.push_str("        x.a = 2\n");
            }
        }
        code.push_str("    return x.a\n");
    }
    TestEnv::one("gen", &code).with_recursion_depth_limit(350)
}

testcase!(
    test_long_chain_of_merges_solved_from_its_end,
    env_long_chain_of_merges_solved_from_its_end(),
    r#"
from typing import Literal, assert_type
from gen import Foo, write_one, write_98, write_99
assert_type(write_one(Foo(), True), int | None)
assert_type(write_98(Foo(), True), Literal[1, 2])
assert_type(write_99(Foo(), True), Literal[1, 2])
"#,
);

// A name that is unset entering a loop and written in a `finally` body that a `return` leaves the
// loop through: its chain reaches a checkpoint after the loop, in the `finally` bodies around it.
fn env_checkpoint_after_finally_leaves_loop() -> TestEnv {
    let mut code =
        String::from("class C:\n    a: int | None = None\n\ndef f(flag: bool) -> None:\n");
    for i in 0..99 {
        writeln!(code, "{}try:", "    ".repeat(i + 1)).unwrap();
    }
    let indent = "    ".repeat(100);
    writeln!(
        code,
        "{indent}while flag:\n{indent}    try:\n{indent}        return"
    )
    .unwrap();
    writeln!(code, "{indent}    finally:").unwrap();
    writeln!(
        code,
        "{indent}        x.a = 1  # E: `x` may be uninitialized"
    )
    .unwrap();
    writeln!(code, "{indent}    x = C()  # E: This code is unreachable").unwrap();
    for i in (0..99).rev() {
        writeln!(code, "{}finally:", "    ".repeat(i + 1)).unwrap();
        writeln!(
            code,
            "{}x.a = 1  # E: `x` may be uninitialized",
            "    ".repeat(i + 2)
        )
        .unwrap();
    }
    TestEnv::one("gen", &code)
}

testcase!(
    test_checkpoint_after_finally_leaves_loop,
    env_checkpoint_after_finally_leaves_loop(),
    r#"
from gen import f
"#,
);

// Solving the end of a chain of 30,000 writes solves its 300 checkpoints oldest first, in a loop,
// so the recursion stays within two stretches between checkpoints, whatever the chain's length.
fn env_long_chain_of_checkpoints_within_recursion_limit() -> TestEnv {
    let mut code = String::from("class Foo:\n    a: int = 0\n\ndef f(foo: Foo):\n");
    for _ in 0..30_000 {
        code.push_str("    foo.a = 1\n");
    }
    code.push_str("    return foo.a\n");
    TestEnv::one("gen", &code).with_recursion_depth_limit(250)
}

testcase!(
    test_long_chain_of_checkpoints_within_recursion_limit,
    env_long_chain_of_checkpoints_within_recursion_limit(),
    r#"
from typing import Literal, assert_type
from gen import f, Foo
assert_type(f(Foo()), Literal[1])
"#,
);

// A name narrowed 150 times in a loop: the chain since the loop's head bottoms out at the head's
// phi, which the binder binds only after the loop, and a condition on the name still finds the
// binding before narrowing past the checkpoints.
fn env_condition_after_long_chain_in_loop() -> TestEnv {
    let mut code = String::from(
        "def f(x: int | None, flag: bool) -> None:\n    while flag:\n        if x is None:\n",
    );
    for _ in 0..150 {
        code.push_str("            assert x is None\n");
    }
    code.push_str(
        "            if x:  # E: `None` used as condition. It's equivalent to `False`\n                pass\n        x = 1\n",
    );
    TestEnv::one("gen", &code)
}

testcase!(
    test_condition_after_long_chain_in_loop,
    env_condition_after_long_chain_in_loop(),
    r#"
from gen import f
"#,
);
