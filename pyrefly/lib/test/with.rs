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
use crate::test::util::TestEnv;
use crate::testcase;

#[test]
fn test_with_narrow_query_roles_and_entry_sources() {
    let source = r#"
from contextlib import nullcontext, suppress

def suppressing(x: str | bytes) -> None:
    with suppress(AssertionError):
        assert isinstance(x, str)
        print(x)

def non_suppressing(x: str | bytes) -> None:
    with nullcontext():
        assert isinstance(x, str)
        print(x)

def unchanged(x: str | bytes) -> None:
    with suppress(AssertionError):
        pass
"#;
    let (state, handles) = TestEnv::one("main", source).to_state();
    let handle = handles("main");
    state.transaction().ad_hoc_solve(&handle, "with_query_roles", |answers| {
        let bindings = answers.bindings();
        let queries = bindings.keys::<Key>().filter(|idx| matches!(bindings.idx_to_key(*idx), Key::SuppressionNarrow(_))).collect::<Vec<_>>();
        assert_eq!(queries.len(), 2, "unchanged flow adds no suppression narrow query");
        for idx in queries {
            let key = bindings.idx_to_key(idx);
            let Binding::SuppressedException(query) = bindings.get(idx) else { panic!("suppression-only query data") };
            assert!(query.body.is_none());
            let exits: Vec<_> = query.exits.iter().collect();
            assert_eq!(exits.len(), 1);
            let context = exits[0];
            assert!(matches!(bindings.idx_to_key(context), Key::ContextExit(_)), "exit comes from the original manager, not its as value");
            assert!(bindings.idx_to_key(context).range().start() > key.range().start());
            let known_false = bindings.module().code_at(bindings.idx_to_key(context).range()).starts_with("nullcontext");
            assert_eq!(answers.get_idx(idx).ty().is_never(), known_false);
            let completion = bindings.keys::<Key>().find(|candidate| matches!(bindings.idx_to_key(*candidate), Key::SuppressedException(range) if *range == key.range())).expect("normal completion query");
            assert_ne!(completion, idx);
            assert!(!answers.get_idx(completion).ty().is_never(), "normal body completion differs from suppression-only eligibility");
        }
    }).expect("query-role solve");
}

#[test]
fn test_with_narrow_following_loop_views() {
    let source = r#"
from contextlib import suppress

def f(x: str | bytes, again: bool) -> None:
    with suppress(AssertionError):
        assert isinstance(x, str)
    while again:
        if isinstance(x, bytes):
            pass
        again = False
"#;
    for _ in 0..2 {
        let (state, handles) = TestEnv::one("main", source).to_state();
        let handle = handles("main");
        state
            .transaction()
            .ad_hoc_solve(&handle, "with_loop_prior", |answers| {
                let bindings = answers.bindings();
                let mut inspected = false;
                for idx in bindings.keys::<Key>() {
                    if matches!(bindings.idx_to_key(idx), Key::Phi(name) if name.0.as_str() == "x")
                    {
                        let expected = answers.unions(vec![
                            answers.heap.mk_class_type(answers.stdlib.str().clone()),
                            answers.heap.mk_class_type(answers.stdlib.bytes().clone()),
                        ]);
                        assert_eq!(answers.get_idx(idx).ty(), &expected);
                        assert_eq!(
                            answers.get_idx(idx).ty(),
                            &expected,
                            "cached reread preserves the solved view"
                        );
                        inspected = true;
                    }
                }
                assert!(inspected, "source has a following-loop prior for x");
            })
            .expect("loop-prior solve");
    }
}

testcase!(
    test_with_narrow_match_tuple_subject,
    r#"
from contextlib import nullcontext, suppress
from typing import assert_type

def risky() -> None:
    raise ValueError("suppressed before the match")

def suppression(a: str | None) -> None:
    with suppress(ValueError):
        risky()
        match a, 0:
            case str(), _:
                pass
            case _:
                return
    assert_type(a, str | None)
    a.upper()  # E: Object of class `NoneType` has no attribute `upper`

def suppression_alias(a: str | None) -> None:
    with suppress(ValueError):
        risky()
        match a, 0:
            case (str(), _) as pair:
                pass
            case _:
                return
    assert_type(a, str | None)
    a.upper()  # E: Object of class `NoneType` has no attribute `upper`

def no_suppression(a: str | None) -> None:
    with nullcontext():
        match a, 0:
            case str(), _:
                pass
            case _:
                return
    assert_type(a, str)
    a.upper()
"#,
);

testcase!(
    test_with_narrow_match_tuple_multiple_survivors,
    r#"
from contextlib import suppress
from typing import assert_type


def risky() -> None:
    raise ValueError("suppressed before the match")


def multiple_survivors(a: str | None, b: int | None) -> None:
    with suppress(ValueError):
        risky()
        match a, b:
            case None, _:
                return
            case _, None:
                pass
            case _:
                pass
    # Suppression can skip the match, leaving a possibly None.
    assert_type(a, str | None)
    a.upper()  # E: Object of class `NoneType` has no attribute `upper`
"#,
);

testcase!(
    bug = "Hard returns keep the BASE missing-return diagnostic",
    test_with_narrow_hard_return_baseline,
    r#"
from contextlib import suppress

def hard_return() -> int:  # E: paths are missing an explicit `return`
    with suppress(ValueError):
        return 1
    "#,
);

testcase!(
    test_with_narrow_plain,
    r#"
from contextlib import suppress
from typing import Literal, NoReturn

def may_raise() -> None: ...
def never() -> NoReturn:
    raise ValueError()
class TrueExit:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> Literal[True]:
        return True

def true_exit(x: str | bytes) -> str:
    with TrueExit():
        assert isinstance(x, str)
    return x  # E: is not assignable to declared return type

def asserted(x: str | bytes) -> str:
    with suppress(AssertionError):
        assert isinstance(x, str)
    return x  # E: is not assignable to declared return type

def early(x: str | bytes) -> str:
    with suppress(ValueError):
        may_raise()
        assert isinstance(x, str)
    return x  # E: is not assignable to declared return type

def raised(x: str | bytes) -> str:
    with suppress(ValueError):
        if isinstance(x, str):
            pass
        else:
            raise ValueError()
    return x  # E: is not assignable to declared return type

def jump(x: str | bytes) -> str:
    with suppress(AssertionError):
        assert isinstance(x, str)
        return x
    return x  # E: is not assignable to declared return type

def no_return(x: str | bytes) -> str:
    with suppress(ValueError):
        never()
        assert isinstance(x, str)  # E: This code is unreachable
    return x  # E: is not assignable to declared return type

def hard_break() -> int:
    for _ in [1]:
        with suppress(ValueError):
            break
    return 1

def hard_continue() -> int:
    for _ in [1]:
        with suppress(ValueError):
            continue
    return 1

def sibling(x: str | bytes, y: str | bytes) -> str:
    with suppress(AssertionError):
        assert isinstance(x, str)
    return y  # E: is not assignable to declared return type

def prior(x: str | bytes) -> str:
    assert isinstance(x, str)
    with suppress(ValueError):
        may_raise()
    return x
    "#,
);

testcase!(
    test_with_narrow_read_exclusions,
    r#"
from contextlib import suppress

class C:
    value: int

def factory() -> C: ...

def subject_read(x: str | bytes) -> str:
    with suppress(AssertionError):
        assert isinstance(x, str)
        print(x.upper())
    return x  # E: is not assignable to declared return type

def unknown_read(x: str | bytes, path: str) -> str:
    with suppress(AssertionError, OSError):
        assert isinstance(x, str)
        print(open(path).read())
        print("".join([x]))
        print(factory().value)
        print([1][0])
    return x  # E: is not assignable to declared return type

def nested_read(x: str | bytes) -> str:
    with suppress(AssertionError):
        assert isinstance(x, str)
        def read() -> None:
            print(factory().value)
    return x  # E: is not assignable to declared return type
    "#,
);

testcase!(
    test_with_narrow_write_target_controls,
    r#"
from contextlib import nullcontext, suppress

class C:
    value: int | str

def factory() -> C: ...
def throw() -> None:
    raise ValueError()

def assigned(obj: C) -> str:
    assert isinstance(obj.value, str)
    with suppress(ValueError):
        obj.value = 1
        throw()
    return obj.value  # E: is not assignable to declared return type

def subscript(items: list[int | str]) -> str:
    assert isinstance(items[0], str)
    with suppress(ValueError):
        items[0] = 1
        throw()
    return items[0]  # E: is not assignable to declared return type

def discarded(obj: C, choose: bool) -> str:
    assert isinstance(obj.value, str)
    with suppress(ValueError):
        if choose:
            obj.value = 1
            throw()
            return ""
        else:
            obj.value = 2
    return obj.value  # E: is not assignable to declared return type

def unknown_write(x: str | bytes) -> str:
    with suppress(AssertionError):
        assert isinstance(x, str)
        factory().value = 1
    # The failing assertion may be suppressed.
    return x  # E: is not assignable to declared return type

def target_forms(obj: C, table: list[int | str]) -> None:
    with suppress(ValueError):
        obj.value: int | str = 1  # E: Cannot annotate non-self attribute
        obj.value += 1
        table[0] += 1  # E: `+=` is not supported between `str` and
        del obj.value
        del table[0]
        for obj.value in [1]:
            pass
        with nullcontext(1) as table[0]:
            pass
    "#,
);

testcase!(
    bug = "A body that may end in a statement of type `Never` does not join where it raised",
    test_with_narrow_skipped_baseline,
    r#"
from contextlib import suppress

class C:
    value: int | str

def branchy(x: int | str | bytes, c: bool) -> str | bytes:
    with suppress(AssertionError):
        if c:
            assert isinstance(x, str)
        else:
            assert isinstance(x, bytes)
    # With x=1, either failing assertion is suppressed, so this returns an int.
    return x
bad: str | bytes = branchy(1, True)

def facet(obj: C) -> str:
    with suppress(AssertionError):
        assert isinstance(obj.value, str)
    return obj.value  # E: is not assignable to declared return type

def implicit_capture() -> str:
    with suppress(AssertionError):
        assert isinstance(global_value, str)
    return global_value  # E: is not assignable to declared return type
global_value: str | bytes = b""

def outer(x: str | bytes) -> str:
    def inner() -> str:
        nonlocal x
        with suppress(AssertionError):
            assert isinstance(x, str)
        return x  # E: is not assignable to declared return type
    return inner()
    "#,
);

testcase!(
    test_with_narrow_written_state_baseline,
    r#"
from contextlib import suppress

def throw() -> None:
    raise ValueError()

class EnterFail:
    def __init__(self, value: str) -> None: ...
    def __enter__(self) -> None:
        raise ValueError()
    def __exit__(self, *args: object) -> None: ...

class C:
    value: int | str

def middle() -> int:
    v = 0
    with suppress(ValueError):
        v = "middle"
        throw()
        v = 0
    return v  # E: is not assignable to declared return type

def try_middle() -> int:
    v = 0
    try:
        v = "middle"
        throw()
        v = 0
    except ValueError:
        pass
    return v  # E: is not assignable to declared return type

def prefix_return() -> int:
    v = 0
    with suppress(ValueError):
        v = "middle"
        throw()
        return 0
    return v  # E: is not assignable to declared return type

def header_write() -> int:
    v = 0
    with suppress(ValueError), EnterFail(v := "header"):
        v = 0
    return v  # E: is not assignable to declared return type

def missing() -> int:
    with suppress(ValueError):
        throw()
        w = 1
    return w  # E: `w` may be uninitialized

def rebound(x: int | str | bytes) -> str:
    assert isinstance(x, str)
    with suppress(ValueError):
        x = 1
        throw()
    return x  # E: is not assignable to declared return type

def deleted(x: str) -> str:
    with suppress(ValueError):
        del x
        throw()
    return x  # E: `x`

def invalidated(obj: C) -> str:
    assert isinstance(obj.value, str)
    with suppress(ValueError):
        obj.value = 1
        throw()
    return obj.value  # E: is not assignable to declared return type
    "#,
);

testcase!(
    test_with_narrow_exit_policy_controls,
    r#"
from contextlib import contextmanager
from collections.abc import Generator
from typing import Any, Literal

class FalseExit:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> Literal[False]:
        return False
class NoneExit:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...
class OptionalExit:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> bool | None:
        return True
class AnyExit:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> Any:
        return True
class GenericExit[T: (bool, None)]:
    def __init__(self, value: T) -> None:
        self.value: T = value
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> T:
        return self.value
@contextmanager
def manager() -> Generator[None]:
    yield None

def false_exit(x: str | bytes) -> str:
    with FalseExit():
        assert isinstance(x, str)
    return x

def none_exit(x: str | bytes) -> str:
    with NoneExit():
        assert isinstance(x, str)
    return x

# These exits preserve the ordinary BASE policy, not a non-suppression proof.
def optional_exit(x: str | bytes) -> str:
    with OptionalExit():
        assert isinstance(x, str)
    return x

def any_exit(x: str | bytes) -> str:
    with AnyExit():
        assert isinstance(x, str)
    return x

def generated_exit(x: str | bytes) -> str:
    with manager():
        assert isinstance(x, str)
    return x

def generic_exit[T: (bool, None)](x: T, y: T) -> None:
    with GenericExit(y):
        assert not isinstance(x, bool)
    return x
    "#,
);

testcase!(
    test_with_narrow_manager_and_loop,
    r#"
from contextlib import nullcontext, suppress
from unittest import TestCase

class AsyncExit:
    async def __aenter__(self) -> None: ...
    async def __aexit__(self, *args: object) -> bool:
        return True

class T(TestCase):
    def test_as_target(self) -> None:
        with self.assertRaises(ValueError) as cm:
            raise ValueError()
        expected: BaseException = cm.exception

def first_as() -> int:
    with nullcontext(3) as value:
        pass
    return value

def combined(x: str | bytes, path: str) -> str:
    with suppress(OSError), open(path) as f:
        assert isinstance(x, str)
    # Opening the file may raise `OSError`, which the first manager suppresses.
    f.close()  # E: `f` may be uninitialized
    return x  # E: is not assignable to declared return type

def nested(x: str | bytes) -> str:
    with suppress(AssertionError):
        with suppress(AssertionError):
            assert isinstance(x, str)
    return x  # E: is not assignable to declared return type

async def async_root(x: str | bytes) -> str:
    async with AsyncExit():
        assert isinstance(x, str)
    return x  # E: is not assignable to declared return type

def in_loop(x: str | bytes, again: bool) -> None:
    while again:
        with suppress(AssertionError):
            assert isinstance(x, str)
        text: str = x  # E: `bytes | str` is not assignable to `str`
        again = False

def following_loop(x: str | bytes, again: bool) -> str:
    with suppress(AssertionError):
        assert isinstance(x, str)
    while again:
        if isinstance(x, bytes):
            pass
        again = False
    return x  # E: is not assignable to declared return type
    "#,
);

testcase!(
    test_simple_with,
    r#"
from typing import assert_type
from types import TracebackType
class Foo:
    def __enter__(self) -> int:
        ...
    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
        /
    ) -> None:
        ...

with Foo() as foo:
    assert_type(foo, int)

bar: str = "abc"
with Foo() as bar: # E: `int` is not assignable to variable `bar` with type `str`
    assert_type(bar, str)
    "#,
);

testcase!(
    test_simple_async_with,
    r#"
from typing import assert_type
from types import TracebackType
class Foo:
    async def __aenter__(self) -> int:
        ...
    async def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
        /
    ) -> None:
        ...

async def test() -> None:
    async with Foo() as foo:
        assert_type(foo, int)
    "#,
);

testcase!(
    test_simple_with_error,
    r#"
def test_sync() -> None:
    with 42 as foo:  # E: Cannot use `Literal[42]` as a context manager\n  Object of class `int` has no attribute `__enter__`\n  Did you mean `__new__`?
        pass

async def test_async() -> None:
    async with "abc" as bar:  # E: Cannot use `Literal['abc']` as a context manager\n  Object of class `str` has no attribute `__aenter__`\n  Did you mean `__iter__`?
        pass
    "#,
);

// An async context manager used in a sync `with` breaks both protocol halves at
// the same range; only one `bad-context-manager` error should be reported.
testcase!(
    test_async_context_manager_in_sync_with,
    r#"
from contextlib import asynccontextmanager

@asynccontextmanager
async def async_context():
    yield

with async_context():  # E: Cannot use `_AsyncGeneratorContextManager[None]` as a context manager\n  Object of class `_AsyncGeneratorContextManager` has no attribute `__enter__`\n  Did you mean `__aenter__`?
    pass
    "#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/5548
testcase!(
    test_exit_error_reported_for_unparameterized_generic,
    r#"
from typing import Generic, TypeVar

T = TypeVar("T")

class Envoy(Generic[T]):
    def __enter__(self) -> None: ...
    def __exit__(self) -> None: ...

def use(e: Envoy) -> None:
    with e:  # E: `__exit__` must be callable with the argument types (type[BaseException], BaseException, TracebackType)\n  `__exit__` must be callable with the argument types (None, None, None)
        pass
    "#,
);

// A body that ends in a `raise` makes the binder ask whether the manager may suppress the
// exception, which calls `__exit__` again: its errors are still reported once, at the manager.
testcase!(
    test_exit_error_reported_once_when_suppression_is_checked,
    r#"
class Bad:
    def __enter__(self) -> None: ...
    def __exit__(self) -> bool: ...

def use(b: Bad) -> None:
    with b:  # E: Cannot use `Bad` as a context manager\n  Expected 0 positional arguments, got 3 in function `Bad.__exit__`
        raise ValueError
    "#,
);

testcase!(
    test_simple_with_wrong_enter_type,
    r#"
from types import TracebackType
class Foo:
    __enter__: int = 42
    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
        /
    ) -> None:
        ...

with Foo() as foo:  # E: Expected `__enter__` to be a callable, got `int`
    pass
    "#,
);

testcase!(
    test_with_combines_enter_exit_and_return_errors,
    r#"
class Foo:
    __enter__: int = 42
    def __exit__(self, exc_type: int, exc_value: int, traceback: int) -> str:
        return ""

with Foo():  # E: Cannot use `Foo` as a context manager\n  Expected `__enter__` to be a callable, got `int`\n  `__exit__` must be callable with the argument types (type[BaseException], BaseException, TracebackType)\n  `__exit__` must be callable with the argument types (None, None, None)\n  Return type `str` of function `Foo.__exit__` is not assignable to expected return type `bool | None`
    pass
    "#,
);

testcase!(
    test_with_preserves_exit_deprecation_when_enter_fails,
    r#"
from types import TracebackType
from typing_extensions import deprecated

class Foo:
    __enter__: int = 42
    @deprecated("Exit is deprecated")
    def __exit__(self, exc_type: type[BaseException] | None, exc_value: BaseException | None, traceback: TracebackType | None) -> None:
        pass

with Foo():  # E: Expected `__enter__` to be a callable, got `int` # E: Exit is deprecated
    pass
    "#,
);

testcase!(
    test_with_wrong_exit_attribute_type,
    r#"
from types import TracebackType
class Foo:
    def __enter__(self) -> int: ...
    __exit__: int = 42

with Foo() as foo:  # E: Expected `__exit__` to be a callable, got `int`
    pass
    "#,
);

testcase!(
    test_with_wrong_exit_argument_count,
    r#"
from typing import assert_type
class Foo:
    def __enter__(self) -> int:
        ...
    def __exit__(self) -> None:
        ...

with Foo() as foo:  # E: Expected 0 positional arguments, got 3
    pass
    "#,
);

testcase!(
    test_with_wrong_exit_argument_type,
    r#"
from typing import assert_type
class Foo:
    def __enter__(self) -> int:
        ...
    def __exit__(self, exc_type: int, exc_value: int, traceback: int) -> None:
        ...

with Foo() as foo: # E: `__exit__` must be callable with the argument types (type[BaseException], BaseException, TracebackType)\n  `__exit__` must be callable with the argument types (None, None, None)
    pass
    "#,
);

testcase!(
    test_with_wrong_return_type,
    r#"
from typing import assert_type
from types import TracebackType
class Foo:
    def __enter__(self) -> int:
        ...
    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
        /
    ) -> str:
        ...

with Foo() as foo:  # E: Cannot use `Foo` as a context manager\n  Return type `str` of function `Foo.__exit__` is not assignable to expected return type `bool | None`
    pass
    "#,
);

testcase!(
    test_async_with_dunder_aenter_not_async,
    r#"
from types import TracebackType
class Foo:
    def __aenter__(self) -> int:
        ...
    async def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
        /
    ) -> None:
        ...

async def test() -> None:
    async with Foo() as foo: # E: Expected `__aenter__` to be async
        ...
"#,
);

testcase!(
    test_async_with_dunder_aexit_not_async,
    r#"
from types import TracebackType
class Foo:
    async def __aenter__(self) -> int:
        ...
    def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
        /
    ) -> None:
        ...

async def test() -> None:
    async with Foo() as foo: # E: Expected `__aexit__` to be async
        ...
"#,
);

testcase!(
    test_with_return_bool,
    r#"
class CM:
  def __enter__(self) -> None:
    pass

  def __exit__(self, *args) -> bool:
    return False

def f() -> int:  # E: missing an explicit `return`
  with CM():
    return 1
"#,
);

testcase!(
    test_with_return_true,
    r#"
from typing import Literal

class CM:
  def __enter__(self) -> None:
    pass

  def __exit__(self, *args) -> Literal[True]:
    return True

def f() -> int:  # E: missing an explicit `return`
  with CM():
    return 1
"#,
);

// The code after a statement whose managers cannot suppress sees what the end of the body made of
// a value's attributes and items, so a later loop's writes to them still reach its head.
testcase!(
    test_with_join_keeps_facets_for_later_loop,
    r#"
from typing import Literal, assert_type

class Box:
    val: int | None

class Lock:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

def g() -> None: ...

def narrowed(box: Box, xs: list[int]) -> None:
    with Lock():
        g()
        assert box.val is not None
    for _ in xs:
        assert_type(box.val, int | None)
        box.val = None

def assigned(box: Box, xs: list[int]) -> None:
    with Lock():
        g()
        box.val = 1
    for _ in xs:
        assert_type(box.val, Literal[1] | None)
        box.val = None
"#,
);

// A narrow from a test in the body of a statement whose managers cannot suppress holds in a
// function nested after it, as it does after any test.
testcase!(
    test_with_join_keeps_narrow_for_nested_function,
    r#"
from typing import assert_type

class Lock:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

def g() -> None: ...

def outer(x: int | None) -> int:
    with Lock():
        assert x is not None
    def inner() -> int:
        assert_type(x, int)
        return x
    return inner()

def after_raise_point(x: int | None) -> int:
    with Lock():
        g()
        assert x is not None
    def inner() -> int:
        assert_type(x, int)
        return x
    return inner()
"#,
);

// The same test of the same values, assigned before the statement and again in its body, is one
// condition after the join of the two assignments.
testcase!(
    test_with_join_keeps_stored_condition_assigned_twice,
    r#"
from typing import assert_type
from typing_extensions import TypeIs

class Lock:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

def g() -> None: ...
def is_int(v: object) -> TypeIs[int]: ...

def same_test(x: int | None) -> None:
    ready = x is not None
    with Lock():
        g()
        ready = x is not None
    if ready:
        assert_type(x, int)

def same_call(x: int | str) -> None:
    ready = isinstance(x, int)
    with Lock():
        g()
        ready = isinstance(x, int)
    if ready:
        assert_type(x, int)

def same_type_guard(x: int | str) -> None:
    ready = is_int(x)
    with Lock():
        g()
        ready = is_int(x)
    if ready:
        assert_type(x, int)

def same_conjunction(x: int | str, y: int | None, flag: bool) -> None:
    ready = is_int(x) and y is not None and flag
    with Lock():
        g()
        ready = is_int(x) and y is not None and flag
    if ready:
        assert_type(x, int)
        assert_type(y, int)

def same_disjunction(x: int | str, y: int | None) -> None:
    ready = not (isinstance(x, str) or y is None)
    with Lock():
        g()
        ready = not (isinstance(x, str) or y is None)
    if ready:
        assert_type(x, int)
        assert_type(y, int)
"#,
);

// A test of an attribute, an item or a call's result is not the same test where it is assigned
// again: the operand can change between the two, as a write to an attribute of a name does
// without changing the name's value. The join of the two conditions then narrows nothing.
testcase!(
    test_with_join_keeps_apart_stored_conditions_whose_operands_may_change,
    r#"
from typing import Literal, TypeVar, assert_type

T = TypeVar("T")

class Box:
    ty: type[int] | type[str] = int

class Plain:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

class Swallow:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> Literal[True]: ...

def g() -> None: ...
def ident(v: T) -> T: ...

def attribute(x: int | str, box: Box) -> None:
    box.ty = int
    ready = isinstance(x, box.ty)
    with Plain():
        g()
        box.ty = str
        ready = isinstance(x, box.ty)
    if ready:
        assert_type(x, int | str)

def attribute_under_suppressing_manager(x: int | str, box: Box) -> None:
    box.ty = int
    ready = isinstance(x, box.ty)
    with Swallow():
        g()
        box.ty = str
        ready = isinstance(x, box.ty)
    if ready:
        assert_type(x, int | str)

def item(x: int | str, tys: list[type[int] | type[str]]) -> None:
    tys[0] = int
    ready = isinstance(x, tys[0])
    with Plain():
        g()
        tys[0] = str
        ready = isinstance(x, tys[0])
    if ready:
        assert_type(x, int | str)

def call_result(x: int | str, box: Box) -> None:
    box.ty = int
    ready = isinstance(x, ident(box.ty))
    with Plain():
        g()
        box.ty = str
        ready = isinstance(x, ident(box.ty))
    if ready:
        assert_type(x, int | str)
"#,
);

// A bare `except` clause handles every exception that its `try` statement's body raises, so a
// manager outside never sees one of them, while it sees what the clause itself raises.
testcase!(
    test_with_join_skips_raises_that_a_bare_except_handles,
    r#"
from typing import Literal, assert_type

class Swallow:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> Literal[True]: ...

def g() -> None: ...

def handled() -> None:
    x = "before"
    with Swallow():
        try:
            g()
        except:
            pass
        x = 1
    assert_type(x, Literal[1])

def handled_by_one_clause(e: type[Exception]) -> None:
    x = "before"
    with Swallow():
        try:
            g()
        except e:
            pass
        x = 1
    assert_type(x, Literal["before", 1])

def raised_in_clause() -> None:
    x = "before"
    with Swallow():
        try:
            g()
        except:
            g()
        x = 1
    assert_type(x, Literal["before", 1])
"#,
);

// A `with` statement that the parser recovered without a context manager runs its body alone.
testcase!(
    test_with_without_context_manager,
    r#"
from typing import Literal, assert_type

def f() -> None:
    with :  # E: Parse error: Expected the start of an expression after `with` keyword
        x = 1
    assert_type(x, Literal[1])

async def g() -> None:
    async with :  # E: Parse error: Expected the start of an expression after `with` keyword
        pass

with  # E: Parse error: Expected the start of an expression after `with` keyword
"#,
);

// A `return`, `break` or `continue` that leaves a body runs the later managers' exits, which an
// earlier manager may suppress what they raise, even where the body's end is live.
testcase!(
    test_with_jump_runs_exit_that_earlier_manager_may_suppress,
    r#"
from typing import Literal, assert_type

class Swallow:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> Literal[True]: ...

class ExitRaises:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None:
        raise ValueError()

def returns(flag: bool) -> None:
    x = 0
    with Swallow(), ExitRaises():
        if flag is True:
            x = 2
            return
        pass
    assert_type(x, Literal[0, 2])

def breaks(flag: bool, xs: list[int]) -> None:
    for _ in xs:
        x = 0
        with Swallow(), ExitRaises():
            if flag is True:
                x = 2
                break
            pass
        assert_type(x, Literal[0, 2])

def continues(flag: bool, xs: list[int]) -> None:
    for _ in xs:
        x = 0
        with Swallow(), ExitRaises():
            if flag is True:
                x = 2
                continue
            pass
        assert_type(x, Literal[0, 2])
"#,
);

testcase!(
    test_with_return_false,
    r#"
# From https://github.com/pyrefly-org/pyrefly/issues/24

from typing import Literal

class CM:
  def __enter__(self) -> None:
    pass

  def __exit__(self, *args) -> Literal[False]:
    return False

def f() -> int:
  with CM():
    return 1
"#,
);

testcase!(
    test_with_return_any,
    r#"
# From https://github.com/pyrefly-org/pyrefly/issues/24

from typing import Any

def f(x: Any) -> int:
  with x:
    return 1
"#,
);

testcase!(
    test_with_contextmanager,
    r#"
import contextlib
from typing import Generator

@contextlib.contextmanager
def f() -> Generator[str, None, None]:
    yield ""

def g() -> bool:
    with f():
        return True
    "#,
);

testcase!(
    test_overloaded_exit_with,
    r#"
from typing import assert_type, overload
from types import TracebackType
class Foo:
    def __enter__(self) -> int:
        ...
    @overload
    def __exit__(
        self,
        exc_type: type[BaseException],
        exc_value: BaseException,
        traceback: TracebackType,
        /
    ) -> None:
        ...
    @overload
    def __exit__(
        self,
        exc_type: None,
        exc_value: None,
        traceback: None,
        /
    ) -> None:
        ...
    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
        /
    ) -> None:
        ...

with Foo() as foo:
    assert_type(foo, int)
    "#,
);

testcase!(
    test_context_manager_exception_suppression_conformance,
    r#"
from typing import Any, Literal, assert_type

class CMBase:
    def __enter__(self) -> None:
        pass

class Suppress1(CMBase):
    def __exit__(self, exc_type, exc_value, traceback) -> bool:
        return True

class Suppress2(CMBase):
    def __exit__(self, exc_type, exc_value, traceback) -> Literal[True]:
        return True

class NoSuppress1(CMBase):
    def __exit__(self, exc_type, exc_value, traceback) -> None:
        return None

class NoSuppress2(CMBase):
    def __exit__(self, exc_type, exc_value, traceback) -> Literal[False]:
        return False

class NoSuppress3(CMBase):
    def __exit__(self, exc_type, exc_value, traceback) -> Any:
        return False

class NoSuppress4(CMBase):
    def __exit__(self, exc_type, exc_value, traceback) -> None | bool:
        return None

def suppress1(x: int | str) -> None:
    if isinstance(x, int):
        with Suppress1():
            raise ValueError
    assert_type(x, int | str)

def suppress2(x: int | str) -> None:
    if isinstance(x, int):
        with Suppress2():
            raise ValueError
    assert_type(x, int | str)

def no_suppress1(x: int | str) -> None:
    if isinstance(x, int):
        with NoSuppress1():
            raise ValueError
    assert_type(x, str)

def no_suppress2(x: int | str) -> None:
    if isinstance(x, int):
        with NoSuppress2():
            raise ValueError
    assert_type(x, str)

def no_suppress3(x: int | str) -> None:
    if isinstance(x, int):
        with NoSuppress3():
            raise ValueError
    assert_type(x, str)

def no_suppress4(x: int | str) -> None:
    if isinstance(x, int):
        with NoSuppress4():
            raise ValueError
    assert_type(x, str)
"#,
);

testcase!(
    test_with_suppression_multiple_items,
    r#"
from typing import assert_type

class Suppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

def outer_suppresses(x: int | str) -> None:
    if isinstance(x, int):
        with Suppress(), NoSuppress():
            raise ValueError
    assert_type(x, int | str)

def neither_suppresses(x: int | str) -> None:
    if isinstance(x, int):
        with NoSuppress(), NoSuppress():
            raise ValueError
    assert_type(x, str)
"#,
);

testcase!(
    test_with_suppression_async,
    r#"
from typing import assert_type

class Suppress:
    async def __aenter__(self) -> None: ...
    async def __aexit__(self, exc_type, exc_value, traceback) -> bool: ...

async def f(x: int | str) -> None:
    if isinstance(x, int):
        async with Suppress():
            raise ValueError
    assert_type(x, int | str)
"#,
);

testcase!(
    test_with_suppression_no_return_call,
    r#"
from typing import NoReturn, assert_type

def fail() -> NoReturn: ...

class Suppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

def suppressed(x: int | str) -> None:
    if isinstance(x, int):
        with Suppress():
            fail()
    assert_type(x, int | str)

def not_suppressed(x: int | str) -> None:
    if isinstance(x, int):
        with NoSuppress():
            fail()
    assert_type(x, str)
"#,
);

testcase!(
    test_with_suppression_uninitialized,
    r#"
class Suppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

def suppressed(c: bool) -> int:
    if c:
        y = 1
    else:
        with Suppress():
            raise ValueError
    return y  # E: `y` may be uninitialized

def not_suppressed(c: bool) -> int:
    if c:
        y = 1
    else:
        with NoSuppress():
            raise ValueError
    return y
"#,
);

// `__exit__` runs for `return`/`break`/`continue`, but its return value is only
// consulted when an exception is in flight, so a suppressing context manager cannot
// cancel them the way it cancels a `raise`.
testcase!(
    test_with_terminators_are_not_suppressible,
    r#"
from typing import assert_type

class Suppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

def ret(x: int | str) -> None:
    if isinstance(x, int):
        with Suppress():
            return
    assert_type(x, str)

def brk(x: int | str) -> None:
    for _ in range(3):
        if isinstance(x, int):
            with Suppress():
                break
        assert_type(x, str)

def cont(x: int | str) -> None:
    for _ in range(3):
        if isinstance(x, int):
            with Suppress():
                continue
        assert_type(x, str)

def raises(x: int | str) -> None:
    if isinstance(x, int):
        with Suppress():
            raise ValueError
    assert_type(x, int | str)

def sys_exit(x: int | str) -> None:
    import sys
    if isinstance(x, int):
        with Suppress():
            sys.exit(1)
    assert_type(x, int | str)

def os_exit(x: int | str) -> None:
    import os
    if isinstance(x, int):
        with Suppress():
            os._exit(1)
    assert_type(x, str)

def ret_or_raise(c: bool, x: int | str) -> None:
    if isinstance(x, int):
        with Suppress():
            if c:
                return
            else:
                raise ValueError
    assert_type(x, int | str)

def ret_or_ret(c: bool, x: int | str) -> None:
    if isinstance(x, int):
        with Suppress():
            if c:
                return
            else:
                return
    assert_type(x, str)

# Entering the inner manager happens inside the outer's extent, so an exception from it can
# be suppressed and the `return` never reached, leaving this branch able to fall through.
def nested_ret(x: int | str) -> None:
    if isinstance(x, int):
        with Suppress():
            with Suppress():
                return
    assert_type(x, int | str)

def nested_raise(x: int | str) -> None:
    if isinstance(x, int):
        with Suppress():
            with Suppress():
                raise ValueError
    assert_type(x, int | str)
"#,
);

// An operation before a jump may raise. If the context manager suppresses that
// exception, the jump is never executed and control resumes after the `with`.
testcase!(
    test_with_exception_before_terminator_may_be_suppressed,
    r#"
from typing import TypeVar, assert_type

class Suppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

class Exploding:
    def __enter__(self) -> None:
        raise RuntimeError
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

def may_raise() -> None: ...

def brk(x: int | str) -> None:
    for _ in range(3):
        if isinstance(x, int):
            with Suppress():
                may_raise()
                break
        assert_type(x, int | str)

def cont(x: int | str) -> None:
    for _ in range(3):
        if isinstance(x, int):
            with Suppress():
                may_raise()
                continue
        assert_type(x, int | str)

def unreachable_in_with() -> None:
    with Suppress():
        return
        print("dead")  # E: This code is unreachable

def no_suppression(x: int | str) -> None:
    for _ in range(3):
        if isinstance(x, int):
            with NoSuppress():
                may_raise()
                break
        assert_type(x, str)

def fallback_after_suppressed_continue() -> None:
    while True:
        with Suppress():
            may_raise()
            continue
        print("the exception bypassed continue")
        break

def fallback_after_suppressed_break() -> None:
    while True:
        with Suppress():
            may_raise()
            break
        print("the exception bypassed break")

def no_operation_before_continue() -> None:
    while True:
        with Suppress():
            continue
        print("continue always executes")  # E: This code is unreachable

def raise_inside_a_special_export_assignment() -> None:
    # `TypeVar(...)` is bound by an early-returning arm of `stmt`; it may still raise.
    while True:
        with Suppress():
            T = TypeVar("T")
            break
        print("the exception bypassed the break")

def bare_return_always_executes() -> None:
    # A bare `return` evaluates nothing, so it cannot be bypassed, matching `break`.
    with Suppress():
        return
    print("return always executes")  # E: This code is unreachable

def no_operation_before_break() -> None:
    while True:
        with Suppress():
            break
        print("break always executes")  # E: This code is unreachable

def exploding_with() -> None:
    with Suppress(), Exploding():
        return
    print("reachable")

def exception_in_finally() -> None:
    with Suppress():
        try:
            return
        finally:
            may_raise()
    print("reachable")
"#,
);

// A statement that terminates the flow has still evaluated its header by then, so an
// enclosing context manager may suppress an exception from that header and skip the jump.
// Recording the header separately keeps this distinct from a bare `return`/`break`/`continue`,
// which evaluates nothing and stays unsuppressible per
// `test_with_terminators_are_not_suppressible`.
testcase!(
    test_with_exception_in_a_terminating_test_expression,
    r#"
class Suppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

def may_raise_bool() -> bool: ...

def f() -> None:
    while True:
        with Suppress():
            if may_raise_bool():
                break
            else:
                break
        print("the exception bypassed both breaks")
"#,
);

// Entering a manager after the first can raise and be suppressed by an earlier one, so
// binding leaves the flow reachable after a `with` that enters more than one. The
// `__exit__` types settle whether any of them really suppresses, so the diagnostic is
// deferred to solving.
testcase!(
    test_dead_code_after_multi_manager_with,
    r#"
class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

def combined() -> None:
    with NoSuppress(), NoSuppress():
        return
    print("dead")  # E: This code is unreachable

def nested() -> None:
    with NoSuppress():
        with NoSuppress():
            return
    print("dead")  # E: This code is unreachable
"#,
);

// One suppressing manager anywhere in the chain is enough to keep the fall-through alive.
testcase!(
    test_live_code_after_multi_manager_with,
    r#"
class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

class Suppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

def outer_suppresses() -> None:
    with Suppress(), NoSuppress():
        return
    print("reachable")

def inner_suppresses() -> None:
    with NoSuppress(), Suppress():
        return
    print("reachable")
"#,
);

// Each terminating `with` in a suite is its own gate, and a statement runs only if every gate
// before it was passed. So a run of them is dead from the first `with` that cannot suppress,
// even when an earlier one could have.
testcase!(
    test_dead_code_after_a_run_of_withs,
    r#"
class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

class Suppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

def later_gate_is_closed() -> None:
    with Suppress(), NoSuppress():
        return
    with NoSuppress(), NoSuppress():
        return
    print("dead")  # E: This code is unreachable

def first_gate_is_closed() -> None:
    with NoSuppress(), NoSuppress():
        return
    with Suppress(), NoSuppress():  # E: This code is unreachable
        return
    print("dead")

def every_gate_is_open() -> None:
    with Suppress(), NoSuppress():
        return
    with NoSuppress(), Suppress():
        return
    print("reachable")
"#,
);

// A gated region that runs into definitely-dead code stops where the certain diagnostic takes
// over, so the two abut and neither swallows the other.
testcase!(
    test_gated_region_abuts_a_definitely_dead_one,
    r#"
class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

def f() -> None:
    with NoSuppress(), NoSuppress():
        return
    print("a")  # E: This code is unreachable
    return
    print("b")  # E: This code is unreachable
"#,
);

// A `with` whose body exits under a static test must not make the following code dead: the
// exit only happens on other configurations. This is why the check is gated on the definite
// termination flag rather than on `has_terminated`, which a static test also sets.
testcase!(
    test_no_report_after_with_exited_by_static_test,
    r#"
import sys

class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

def asserted() -> None:
    with NoSuppress():
        assert sys.version_info >= (3, 20)
    print("runs on a new enough Python")

def gated_return() -> None:
    with NoSuppress(), NoSuppress():
        if sys.version_info < (3, 20):
            return
    print("runs on a new enough Python")
"#,
);

// Claiming code is dead requires knowing that no manager suppresses, which is stronger than
// failing to prove that one does. A manager we cannot read might suppress at runtime.
testcase!(
    test_no_report_after_with_when_suppression_is_unknown,
    r#"
import contextlib
from typing import Any

class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

def anything() -> Any: ...

def gradual() -> None:
    with anything():
        raise ValueError()
    print("an `Any` manager might suppress")

def bool_or_none() -> None:
    with contextlib.ExitStack(), NoSuppress():
        return
    print("`__exit__` returning `bool | None` might suppress")
"#,
);

// A `yield` is what makes a function a generator, so one in dead code is load-bearing and
// must not be blamed, exactly as in a definitely-dead region.
testcase!(
    test_no_report_of_generator_yield_after_with,
    r#"
from typing import Iterator

class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

def never_yields() -> Iterator[int]:
    with NoSuppress(), NoSuppress():
        return
    yield 1

def reports_past_the_yields() -> Iterator[int]:
    with NoSuppress(), NoSuppress():
        return
    yield 1
    print("dead")  # E: This code is unreachable
"#,
);

// An `elif` test and a `case` guard are evaluated before their branch runs, exactly like the
// leading `if` test, so an exception from one is suppressible too. Spelling the same logic as
// `else: if ...` must not change the answer.
testcase!(
    test_with_exception_in_a_branch_header,
    r#"
class Suppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

def may_raise_bool() -> bool: ...

def elif_test(flag: bool) -> None:
    while True:
        with Suppress():
            if flag:
                break
            elif may_raise_bool():
                break
            else:
                break
        print("reachable")

def match_guard(n: int) -> None:
    while True:
        with Suppress():
            match n:
                case 1 if may_raise_bool():
                    break
                case _:
                    break
        print("reachable")

def match_pattern(n: object) -> None:
    while True:
        with Suppress():
            match n:
                case [1, 2]:
                    break
                case _:
                    break
        print("reachable")
"#,
);

// Recognizing that a manager suppresses is not confined to the reachability diagnostic: the
// same predicate decides whether a function can fall off the end of a `with`.
testcase!(
    test_with_overloaded_exit_affects_implicit_return,
    r#"
from types import TracebackType
from typing import overload

class Suppressing:
    def __enter__(self) -> None: ...
    @overload
    def __exit__(self, t: None, v: None, tb: None) -> None: ...
    @overload
    def __exit__(self, t: type[BaseException], v: BaseException, tb: TracebackType) -> bool: ...
    def __exit__(self, t, v, tb) -> bool | None: ...

class NotSuppressing:
    def __enter__(self) -> None: ...
    @overload
    def __exit__(self, t: None, v: None, tb: None) -> bool: ...
    @overload
    def __exit__(self, t: type[BaseException], v: BaseException, tb: TracebackType) -> None: ...
    def __exit__(self, t, v, tb) -> bool | None: ...

def falls_off_the_end() -> int:  # E: missing an explicit `return`
    with Suppressing():
        return 1

def cannot_fall_off_the_end() -> int:
    with NotSuppressing():
        return 1

# Only the overload taking exception arguments decides suppression, so the code after a `with`
# on the reversed manager really is dead.
def dead_after_reversed(x: int) -> None:
    with NotSuppressing():
        raise ValueError
    print("dead")  # E: This code is unreachable
"#,
);

// Overloads are the only way to spell "suppresses, but returns `None` on the normal path".
// Suppression is decided by the call made with exception arguments, so the overload selected
// there settles it; a plain `-> bool | None` remains non-suppressing (see `NoSuppress4`).
testcase!(
    test_with_suppression_overloaded_exit,
    r#"
from types import TracebackType
from typing import assert_type, overload

class CM:
    def __enter__(self) -> None: ...
    @overload
    def __exit__(self, t: None, v: None, tb: None) -> None: ...
    @overload
    def __exit__(self, t: type[BaseException], v: BaseException, tb: TracebackType) -> bool: ...
    def __exit__(self, t, v, tb) -> bool | None: ...

def f(x: int | str) -> None:
    if isinstance(x, int):
        with CM():
            raise ValueError
    assert_type(x, int | str)
"#,
);

// The code after a `with` statement whose context manager suppresses exceptions also runs where
// the body, or entering a later manager, raised, so it sees the states there. A manager does not
// suppress what entering or exiting it raises.
testcase!(
    test_with_suppression_sees_states_where_body_raises,
    r#"
from typing import Literal, assert_type

class Suppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

def g() -> None: ...

def value_before_call() -> None:
    x = 0
    with Suppress():
        g()
        x = 4
    assert_type(x, Literal[0, 4])

def value_not_suppressed() -> None:
    x = 0
    with NoSuppress():
        g()
        x = 4
    assert_type(x, Literal[4])

def set_in_body() -> None:
    with Suppress():
        g()
        y = 1
    print(y)  # E: `y` may be uninitialized

def set_in_body_not_suppressed() -> None:
    with NoSuppress():
        g()
        y = 1
    print(y)

def narrowed_in_body(v: int | None) -> None:
    with Suppress():
        g()
        assert v is not None
    assert_type(v, int | None)

def later_manager_entered() -> None:
    x = 0
    with Suppress(), NoSuppress():
        x = 1
    assert_type(x, Literal[0, 1])

def later_manager_does_not_suppress_its_own_entry() -> None:
    with NoSuppress(), Suppress() as value:
        pass
    print(value)

def nothing_raises() -> None:
    x = 0
    with Suppress():
        x = 1
    assert_type(x, Literal[1])
"#,
);

// Whether a name is initialized is decided when the flow is bound, where a manager's suppression is
// not known yet. So a name that a body leaves deleted after a point where it may raise is only
// possibly uninitialized after the statement, even under a manager that never suppresses.
testcase!(
    bug = "A deletion under a manager that cannot suppress leaves the name only possibly unset",
    test_with_deletion_after_raise_point_is_possibly_uninitialized,
    r#"
class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

def g() -> None: ...

def deleted() -> None:
    x = 1
    with NoSuppress():
        g()
        del x
    print(x)  # E: `x` may be uninitialized
"#,
);

// A manager may suppress what assigning its own `as` target raises, since the assignment runs
// after its `__enter__` returns.
testcase!(
    test_with_suppression_sees_states_where_target_assignment_raises,
    r#"
from typing import Literal, assert_type

class SuppressPair:
    def __enter__(self) -> tuple[int, int]: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

class NoSuppressPair:
    def __enter__(self) -> tuple[int, int]: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

class Holder:
    pair: tuple[int, int]

def unpacking(values: list[int]) -> None:
    x = 0
    with SuppressPair() as (a, b):
        x = 1
    assert_type(x, Literal[0, 1])

def attribute(holder: Holder) -> None:
    x = 0
    with SuppressPair() as holder.pair:
        x = 1
    assert_type(x, Literal[0, 1])

def subscript(pairs: list[tuple[int, int]]) -> None:
    x = 0
    with SuppressPair() as pairs[0]:
        x = 1
    assert_type(x, Literal[0, 1])

def later_manager(holder: Holder) -> None:
    x = 0
    with NoSuppressPair() as holder.pair, SuppressPair() as (a, b):
        x = 1
    assert_type(x, Literal[0, 1])

def not_suppressed(holder: Holder) -> None:
    x = 0
    with NoSuppressPair() as holder.pair:
        x = 1
    assert_type(x, Literal[1])
"#,
);

// A class body takes the definitions of its fields from the flow at its end, and joins only the
// narrows of the values it shares with the states where its body may raise.
testcase!(
    test_with_in_class_body_joins_narrows_where_body_raises,
    r#"
from typing import Literal, assert_type

class Suppress:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> bool: ...

class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

def maybe() -> int | None: ...

class Narrowed:
    x = maybe()
    with Suppress():
        assert x is not None
    assert_type(x, int | None)
    y: int | str = 1
    with Suppress():
        assert isinstance(y, str)
    assert_type(y, int | str)
    z = maybe()
    with NoSuppress():
        assert z is not None
    assert_type(z, int)

class Fields:
    with Suppress():
        a = 1
        b = maybe()
    assert_type(a, Literal[1])
    assert_type(b, int | None)

class Redefined:
    x = maybe()
    x = maybe()
    with Suppress():
        assert x is not None
    assert_type(x, int | None)
"#,
);

// A class body joins only the narrows of the states where a `with` statement's body raises, not
// their values, since its fields take their definitions from the flow at its end, which a join of
// values would change even for a manager that cannot suppress. So a field read after a suppressing
// `with` has only the body's value.
testcase!(
    bug = "A class body does not see the values where a suppressing `with` body raises",
    test_with_in_class_body_does_not_join_values_where_body_raises,
    r#"
from contextlib import suppress
from typing import Literal, assert_type

def make() -> int: ...

class Config:
    value = 0
    with suppress(ValueError):
        make()
        value = 1
    assert_type(value, Literal[1])
"#,
);

// A class body keeps the definitions of its fields from the end of a `with` statement's body, so a
// manager that cannot suppress an exception changes nothing about them.
testcase!(
    test_with_in_class_body_keeps_field_definitions,
    r#"
from typing import assert_type

class Base:
    value: object = None

class NoSuppress:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

def make() -> int: ...

class Derived(Base):
    with NoSuppress():
        value = make()
    assert_type(value, int)
"#,
);

// A context manager suppresses only what is raised once it is entered: the targets of the managers
// before it are bound by then, and so is its own unless its store raises, while the targets of the
// managers after it may be unset after the statement.
testcase!(
    test_with_suppressing_manager_sees_earlier_targets,
    r#"
from typing import Literal, assert_type

class Plain:
    def __enter__(self) -> int: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

class One:
    def __enter__(self) -> Literal[1]: ...
    def __exit__(self, exc_type, exc_value, traceback) -> None: ...

class Swallow:
    def __enter__(self) -> str: ...
    def __exit__(self, exc_type, exc_value, traceback) -> bool: ...

def g() -> None: ...

def swallowing_second() -> None:
    with Plain() as x, Swallow():
        g()
    assert_type(x, int)

def earlier_target_replaces_prior_value() -> None:
    t = 0
    with One() as t, Swallow(), Plain():
        t = 4
    assert_type(t, Literal[1, 4])

def earlier_target_without_prior_value() -> None:
    with One() as t, Swallow(), Plain():
        t = 4
    assert_type(t, Literal[1, 4])

def swallowing_manager_own_target() -> None:
    with Swallow() as t, Plain():
        g()
    assert_type(t, str)
"#,
);

// A manager that cannot suppress leaves the narrows before the statement and those its body makes
// in place after it, whatever the body's last statement is. The relations between names that may
// be `None` go, as they do after any `with` statement whose body may raise.
testcase!(
    test_with_non_suppressing_manager_keeps_narrows,
    r#"
from contextlib import contextmanager
from typing import Generator, Iterator, Literal, NoReturn, assert_type

@contextmanager  # E: Call to deprecated overload `contextlib.contextmanager`
def plain() -> Iterator[None]:
    yield

@contextmanager
def generated() -> Generator[None, None, None]:
    yield

class Lock:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

class Swallow:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> bool: ...

class Box:
    value: int | None

def f() -> None: ...

def stop() -> NoReturn: ...

def narrowed_before(x: int | None) -> None:
    assert x is not None
    with plain():
        f()
    assert_type(x, int)
    with generated():
        f()
    assert_type(x, int)

def narrowed_in_body(x: int | None, y: int | None) -> None:
    with plain():
        assert x is not None
        f()
    assert_type(x, int)
    with generated():
        assert y is not None
        f()
    assert_type(y, int)

def narrowed_by_raise_in_body(x: int | None, y: int | None) -> None:
    with generated():
        if x is None:
            raise ValueError
    assert_type(x, int)
    with plain():
        if y is None:
            raise ValueError
        f()
    assert_type(y, int)

def attribute_narrowed_in_body(b: Box, c: Box) -> None:
    with plain():
        assert b.value is not None
        f()
    assert_type(b.value, int)
    with generated():
        if c.value is None:
            return
    assert_type(c.value, int)

def class_manager(x: int | None) -> None:
    with Lock():
        assert x is not None
        f()
    assert_type(x, int)

def none_relation(x: int | None, y: int | None) -> None:
    if x is None and y is None:
        raise ValueError
    with generated():
        pass
    if x is None:
        assert_type(y, int)
    with plain():
        f()
    if x is None:
        assert_type(y, int | None)

def ends_in_noreturn(x: int | None) -> None:
    with plain():
        assert x is not None
        y = 1
        stop()
    print(y, x.bit_length())
"#,
);

// A loop in the body that does not change a name leaves the points in it holding the key of the
// loop's head, which forwards to the name's value. The join keeps that value, so an empty
// container's first use in the loop still decides its type.
testcase!(
    test_with_join_keeps_first_use_of_empty_container,
    r#"
import threading
from typing import assert_type

def f() -> None: ...

def appended_in_nested_loop(lock: threading.Lock, items: list[int]) -> None:
    result = []
    for _ in range(2):
        with lock:
            for i in items:
                if i:
                    result.append(i)
    assert_type(result, list[int])

def item_assigned_in_nested_loop(lock: threading.Lock, items: list[int]) -> None:
    result = {}
    for _ in range(2):
        with lock:
            for i in items:
                result[i] = i
    assert_type(result, dict[int, int])

def written_after_raise_point(lock: threading.Lock, items: list[int]) -> None:
    result = []
    with lock:
        f()
        other = [0]
        for i in items:
            result.append(i)
    assert_type(result, list[int])

def reassigned_in_body(lock: threading.Lock, items: list[int]) -> None:
    result = [0]
    for _ in range(2):
        with lock:
            result = []
            for i in items:
                result.append(i)
    assert_type(result, list[int])
    "#,
);

// Where no manager may suppress an exception, a loop's fixpoint does not run through the states
// where the body may raise, so it converges as it does without them, whatever the body narrows
// the names that the loop carries by.
testcase!(
    test_with_in_loop_converges_without_suppression,
    r#"
from typing import assert_type

class Lock:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

def cond() -> bool: ...
def use(x: object) -> None: ...

def literal_narrow() -> None:
    lo = 0
    hi = 10
    while cond():
        with Lock():
            if hi < 20:
                use(hi - lo)
            lo = hi
            hi = hi + 10
    assert_type(lo, int)
    assert_type(hi, int)

def literal_narrow_in_for(xs: list[int]) -> None:
    lo = 0
    hi = 10
    for _ in xs:
        with Lock():
            if hi < 20:
                use(hi - lo)
            lo = hi
            hi = hi + 10
    assert_type(lo, int)
    assert_type(hi, int)

def isinstance_narrow(xs: list[int]) -> None:
    lo = 0
    hi = 10
    for _ in xs:
        with Lock():
            if isinstance(hi, int):
                use(hi - lo)
            lo = hi
            hi = hi + 10
    assert_type(lo, int)
    assert_type(hi, int)
"#,
);

// Where a manager may suppress an exception, a loop's fixpoint runs through the states where the
// body may raise, as it does through those of a `try` statement's body.
testcase!(
    bug = "Like a `try` in a loop, this fixpoint does not widen the literals it narrows",
    test_with_in_loop_converges_with_suppression,
    r#"
from typing import assert_type

class Swallow:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> bool: ...

def cond() -> bool: ...
def use(x: object) -> None: ...

def literal_narrow() -> None:
    lo = 0
    hi = 10
    while cond():  # E: Fixpoint iteration did not converge
        with Swallow():
            if hi < 20:
                use(hi - lo)
            lo = hi
            hi = hi + 10
    assert_type(lo, int)
    assert_type(hi, int)
"#,
);

fn env_with_statements(manager: &str, nested: bool) -> TestEnv {
    const NUM_STATEMENTS: usize = 1000;
    const NUM_NESTED: usize = 100;
    let mut code = String::from(
        r#"
class Lock:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> None: ...

class Swallow:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> bool: ...

def use(x: object) -> None: ...

def f() -> None:
    x = 0
"#,
    );
    let mut indent = String::from("    ");
    for i in 0..if nested { NUM_NESTED } else { NUM_STATEMENTS } {
        writeln!(code, "{indent}with {manager}():").unwrap();
        writeln!(code, "{indent}    use(x)").unwrap();
        writeln!(code, "{indent}    x = {i}").unwrap();
        if nested {
            indent.push_str("    ");
        }
    }
    code.push_str("    use(x)\n");
    TestEnv::one("gen", &code)
}

// Regression tests for the depth of solving the joins after many `with` statements, one after
// another or nested, each of whose bodies may raise and writes a name.
testcase!(
    test_many_with_statements_without_suppression,
    env_with_statements("Lock", false),
    r#"
from gen import f
"#,
);

testcase!(
    test_many_with_statements_with_suppression,
    env_with_statements("Swallow", false),
    r#"
from gen import f
"#,
);

testcase!(
    test_nested_with_statements_without_suppression,
    env_with_statements("Lock", true),
    r#"
from gen import f
"#,
);

testcase!(
    test_nested_with_statements_with_suppression,
    env_with_statements("Swallow", true),
    r#"
from gen import f
"#,
);

// The code after a `with` statement whose manager may suppress sees the states where the body may
// raise, so a relationship that holds only at the end of the body does not reach it. Here the
// body's two complementary tests leave `x` set on every path that reaches its end, but the body
// may raise before it assigns `x` under `a`.
testcase!(
    bug = "A body that may end in a statement of type `Never` does not join where it raised",
    test_with_relationship_at_body_end_does_not_reach_code_after_suppression,
    r#"
from typing import Literal, assert_type

class Swallow:
    def __enter__(self) -> None: ...
    def __exit__(self, *args: object) -> bool: ...

def g() -> None: ...

def body_ends_live(a: bool) -> None:
    x: int | None = None
    with Swallow():
        if a:
            g()
            x = 5
        if not a:
            x = 29
        y = 0
    if a:
        assert_type(x, int | None)

# Solving may decide the test of an `if` statement, so a body that ends in one may end in a
# statement of type `Never`.
def body_ends_in_if(a: bool) -> None:
    x: int | None = None
    with Swallow():
        if a:
            g()
            x = 5
        if not a:
            x = 29
    if a:
        assert_type(x, Literal[5, 29])
"#,
);
