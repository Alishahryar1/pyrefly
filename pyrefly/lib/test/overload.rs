/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

// @lint-ignore-every SPELL

use pyrefly_config::error_kind::ErrorKind;
use pyrefly_config::error_kind::Severity;

use crate::test::util::TestEnv;
use crate::testcase;

testcase!(
    test_overlapping_overload_callable_coverage,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from collections.abc import Callable, Hashable
from typing import Any, Literal, Protocol, assert_type, overload

class Unhashable:
    __hash__ = None
    def __call__(self) -> int:
        return 1

@overload
def direct(key: Hashable) -> Literal["scalar"]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def direct(key: Callable[[], int]) -> Literal["callable"]: ...
def direct(key: object) -> Any: ...
assert_type(direct(Unhashable()), Literal["callable"])

@overload
def bounded(key: Hashable) -> Literal["scalar"]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def bounded[T: Callable[[], int]](key: T) -> Literal["callable"]: ...
def bounded(key: object) -> Any: ...
assert_type(bounded(Unhashable()), Literal["callable"])

class Callback(Protocol):
    def __call__(self) -> int: ...

@overload
def covered(key: Callback) -> Literal["protocol"]: ...
@overload
def covered(key: Callable[[], int]) -> Literal["callable"]: ...  # E: Overload 2 is shadowed by overload 1
def covered(key: object) -> Any: ...
"#,
);

testcase!(
    test_overlapping_overload_predicate_union_membership,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Literal, TypeGuard, TypeIs, overload

@overload
def nominal(x: int) -> bool: ...
@overload
def nominal(x: object) -> TypeGuard[int | str]: ...
def nominal(x: object) -> bool: ...

@overload
def literal(x: int) -> bool: ...
@overload
def literal(x: object) -> TypeGuard[int | Literal["a"]]: ...
def literal(x: object) -> bool: ...

@overload
def literal_first(x: int) -> bool: ...
@overload
def literal_first(x: object) -> TypeGuard[Literal["a"] | int]: ...
def literal_first(x: object) -> bool: ...

@overload
def unsafe(x: int | Literal["a"]) -> TypeIs[int]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def unsafe(x: int | None) -> TypeIs[bool]: ...
def unsafe(x: int | str | None) -> bool: ...
"#,
);

testcase!(
    test_overlapping_overload_empty_variadic_classification,
    TestEnv::new()
        .with_error(ErrorKind::OverlappingOverload, Severity::Ignore)
        .with_error(ErrorKind::OverlappingOverloadEmptyVariadic, Severity::Error),
    r#"
from typing import Any, Literal, Protocol, overload

@overload
def args(*values: int) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def args(*values: str) -> str: ...
def args(*values: Any) -> Any: ...

@overload
def keywords(**values: int) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def keywords(**values: str) -> str: ...
def keywords(**values: Any) -> Any: ...

@overload
def axis(*values: int, axis: None, keepdims: Literal[False] = False) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def axis(*values: str, axis: None, keepdims: Literal[False] = False) -> str: ...
def axis(*values: Any, axis: Any, keepdims: Any = False) -> Any: ...

@overload
def named_prefix(x: int = 0, **values: int) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def named_prefix(x: int = 0, **values: str) -> str: ...
def named_prefix(*values: Any, **keywords: Any) -> Any: ...

@overload
def mixed(*values: int) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def mixed(**values: str) -> str: ...
def mixed(*values: Any, **keywords: Any) -> Any: ...

class P(Protocol):
    def p(self) -> None: ...
class Q(Protocol):
    def q(self) -> None: ...
@overload
def structural(*values: P) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def structural(*values: Q) -> str: ...
def structural(*values: Any) -> Any: ...

class A: ...
class B: ...
@overload
def nominal(*values: A) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def nominal(*values: B) -> str: ...
def nominal(*values: Any) -> Any: ...
"#,
);

testcase!(
    test_overlapping_overload_regular_variadic_controls,
    TestEnv::new()
        .with_error(ErrorKind::OverlappingOverload, Severity::Error)
        .with_error(
            ErrorKind::OverlappingOverloadEmptyVariadic,
            Severity::Ignore
        ),
    r#"
from typing import Any, assert_type, overload

@overload
def nonempty(*values: int) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def nonempty(*values: object) -> str: ...
def nonempty(*values: Any) -> Any: ...

@overload
def optional_prefix(x: int = 0, label: str = "", *values: int) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def optional_prefix(x: int = 0, label: str = "", *values: object) -> str: ...
def optional_prefix(*values: Any, **keywords: Any) -> Any: ...

@overload
def defaults(x: None = None, *values: int) -> None: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def defaults(x: bool = False, *values: str) -> bool: ...
def defaults(*values: Any, **keywords: Any) -> Any: ...

@overload
def ordinary(x: None = None) -> None: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def ordinary(x: bool = False) -> bool: ...
def ordinary(x: Any = None) -> Any: ...

class A: ...
class B: ...
class Box[T]:
    @overload
    def put(self, *items: T) -> A: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
    @overload
    def put(self, *items: str) -> B: ...
    def put(self, *items: Any) -> Any: ...
assert_type(Box[str]().put("a"), A)
"#,
);

testcase!(
    test_overlapping_overload_child_enable_with_parent_ignored,
    TestEnv::new()
        .with_error(ErrorKind::OverlappingOverload, Severity::Ignore)
        .with_error(ErrorKind::OverlappingOverloadEmptyVariadic, Severity::Error),
    r#"
from typing import Any, assert_type, overload

@overload
def f(*values: str) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def f(*values: int) -> str: ...
def f(*values: Any) -> Any: ...

assert_type(f("s"), int)
assert_type(f(1), str)
"#,
);

testcase!(
    test_overlapping_overload_variadic_priority,
    TestEnv::new()
        .with_error(ErrorKind::OverlappingOverload, Severity::Error)
        .with_error(
            ErrorKind::OverlappingOverloadEmptyVariadic,
            Severity::Ignore
        ),
    r#"
from typing import Any, overload

@overload
def priority(*values: str) -> str: ...
@overload
def priority(*values: bool) -> float: ...  # E: Overload 2 overlaps overload 3 with an incompatible return type
@overload
def priority(*values: int) -> int: ...
def priority(*values: Any) -> Any: ...
"#,
);

testcase!(
    test_overlapping_overload_protocol_coverage,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from collections.abc import Hashable, Iterable, Mapping
from typing import Any, Literal, Protocol, assert_type, overload

@overload
def get(key: Hashable) -> Literal["scalar"]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def get(key: Iterable[Hashable]) -> Literal["dataset"]: ...
def get(key: object) -> Any: ...
assert_type(get(["a"]), Literal["dataset"])

class DatasetView:
    @overload
    def __getitem__(self, key: Mapping) -> Literal["dataset"]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
    @overload
    def __getitem__(self, key: Hashable) -> Literal["scalar"]: ...  # E: Overload 2 overlaps overload 3 with an incompatible return type
    @overload
    def __getitem__(self, key: Any) -> Literal["dataset"]: ...
    def __getitem__(self, key: object) -> Any: ...
assert_type(DatasetView()[["a"]], Literal["dataset"])

@overload
def object_fallback(key: Hashable) -> Literal["scalar"]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def object_fallback(key: object) -> Literal["dataset"]: ...
def object_fallback(key: object) -> Any: ...
assert_type(object_fallback(["a"]), Literal["dataset"])

class HashableIterable(Iterable[Hashable], Hashable, Protocol): ...

@overload
def covered(key: Hashable) -> Literal["scalar"]: ...
@overload
def covered(key: HashableIterable) -> Literal["dataset"]: ...  # E: Overload 2 is shadowed by overload 1
def covered(key: object) -> Any: ...

# Coverage must not change ordinary assignability or concrete call selection.
def accepts_hashable(key: Hashable) -> None: ...
def assignments(key: Iterable[Hashable], value: object) -> None:
    accepts_hashable(key)
    accepts_hashable(value)
    accepts_hashable(["a"])  # E: Argument `list[str]` is not assignable to parameter `key` with type `Hashable`
"#,
);

testcase!(
    test_overlapping_overload_typeis_common_inputs,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from _typeshed import DataclassInstance
from collections.abc import Hashable, Iterable
from typing import TypeIs, assert_type, overload

@overload
def protocol_safe(x: Iterable[Hashable]) -> TypeIs[Iterable[Hashable]]: ...
@overload
def protocol_safe(x: object) -> TypeIs[Iterable[Hashable] | Hashable]: ...
def protocol_safe(x: object) -> bool: ...

@overload
def safe(x: int) -> TypeIs[int]: ...
@overload
def safe(x: object) -> TypeIs[int | str]: ...
def safe(x: object) -> bool: ...

def probe(x: int | str | bytes) -> None:
    if safe(x):
        assert_type(x, int | str)

@overload
def is_dataclass(x: type) -> TypeIs[type[DataclassInstance]]: ...
@overload
def is_dataclass(x: object) -> TypeIs[DataclassInstance | type[DataclassInstance]]: ...
def is_dataclass(x: object) -> bool: ...

@overload
def unsafe(x: int) -> TypeIs[bool]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def unsafe(x: object) -> TypeIs[int]: ...
def unsafe(x: object) -> bool: ...

@overload
def unsafe_reversed(x: int) -> TypeIs[int]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def unsafe_reversed(x: object) -> TypeIs[bool]: ...
def unsafe_reversed(x: object) -> bool: ...

class Predicates:
    @overload
    def safe(self, x: int) -> TypeIs[int]: ...
    @overload
    def safe(self, x: object) -> TypeIs[int | str]: ...
    def safe(self, x: object) -> bool: ...
    @overload
    def unsafe(self, x: int) -> TypeIs[bool]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
    @overload
    def unsafe(self, x: object) -> TypeIs[int]: ...
    def unsafe(self, x: object) -> bool: ...
"#,
);

testcase!(
    test_overlapping_overload_typeguard_common_inputs,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from collections.abc import Hashable, Iterable
from typing import Any, Callable, Generator, ParamSpec, TypeGuard, overload

@overload
def gradual_input(x: list[Any]) -> bool: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def gradual_input(x: object) -> TypeGuard[list[int]]: ...
def gradual_input(x: object) -> bool: ...

@overload
def protocol_input(x: Iterable[Hashable]) -> bool: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def protocol_input(x: object) -> TypeGuard[Hashable]: ...
def protocol_input(x: object) -> bool: ...

_P = ParamSpec("_P")
@overload
def isgeneratorfunction(obj: Callable[..., Generator[Any, Any, Any]]) -> bool: ...
@overload
def isgeneratorfunction(obj: Callable[_P, Any]) -> TypeGuard[Callable[_P, Generator[Any, Any, Any]]]: ...
@overload
def isgeneratorfunction(obj: object) -> TypeGuard[Callable[..., Generator[Any, Any, Any]]]: ...
def isgeneratorfunction(obj: object) -> bool: ...

@overload
def safe(x: int) -> bool: ...
@overload
def safe(x: object) -> TypeGuard[int]: ...
def safe(x: object) -> bool: ...

@overload
def unsafe(x: int) -> bool: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def unsafe(x: object) -> TypeGuard[bool]: ...
def unsafe(x: object) -> bool: ...

class Predicates:
    @overload
    def safe(self, x: int) -> bool: ...
    @overload
    def safe(self, x: object) -> TypeGuard[int]: ...
    def safe(self, x: object) -> bool: ...
    @overload
    def unsafe(self, x: int) -> bool: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
    @overload
    def unsafe(self, x: object) -> TypeGuard[bool]: ...
    def unsafe(self, x: object) -> bool: ...
"#,
);

testcase!(
    test_overlapping_overload_protocol_union_coverage,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from collections.abc import Hashable, Iterable
from typing import Any, Literal, Protocol, assert_type, overload

@overload
def input_union(key: Hashable) -> Literal["scalar"]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def input_union(key: Iterable[Hashable] | int) -> Literal["dataset"]: ...
def input_union(key: object) -> Any: ...
assert_type(input_union(["a"]), Literal["dataset"])

@overload
def target_union(key: Hashable | float) -> Literal["scalar"]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def target_union(key: Iterable[Hashable]) -> Literal["dataset"]: ...
def target_union(key: object) -> Any: ...
assert_type(target_union(["a"]), Literal["dataset"])

@overload
def rigid(key: Hashable) -> Literal["scalar"]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def rigid[T: Iterable[Hashable]](key: T) -> Literal["dataset"]: ...
def rigid(key: object) -> Any: ...
assert_type(rigid(["a"]), Literal["dataset"])

@overload
def rigid_object(key: Hashable) -> Literal["scalar"]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def rigid_object[T: object](key: T) -> Literal["dataset"]: ...
def rigid_object(key: object) -> Any: ...
assert_type(rigid_object(["a"]), Literal["dataset"])

@overload
def rigid_covered(key: Hashable) -> Literal["scalar"]: ...
@overload
def rigid_covered[T: Hashable](key: T) -> Literal["dataset"]: ...  # E: Overload 2 is shadowed by overload 1
def rigid_covered(key: object) -> Any: ...

class HashableIterable(Iterable[Hashable], Hashable, Protocol): ...
@overload
def covered(key: Hashable | bytes) -> Literal["scalar"]: ...
@overload
def covered(key: HashableIterable | bytes) -> Literal["dataset"]: ...  # E: Overload 2 is shadowed by overload 1
def covered(key: object) -> Any: ...
"#,
);

testcase!(
    test_overlapping_overload_predicate_keyword_binding,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, Literal, TypeGuard, TypeIs, overload

@overload
def guard(x: int, *, y: str) -> bool: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def guard(y: object, *, x: int) -> TypeGuard[int]: ...
def guard(*args: Any, **kwargs: Any) -> bool: ...

@overload
def predicate(x: int, *, y: str) -> TypeIs[int]: ...
@overload
def predicate(y: object, *, x: int) -> TypeIs[str]: ...
def predicate(*args: Any, **kwargs: Any) -> bool: ...

@overload
def promoted(x: int) -> bool: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def promoted(x: object) -> TypeGuard[float]: ...
def promoted(x: object) -> bool: ...

@overload
def booleans(x: bool) -> bool: ...
@overload
def booleans(x: object) -> TypeGuard[int]: ...
def booleans(x: object) -> bool: ...

@overload
def numeric_predicate(x: int) -> TypeIs[float]: ...  # E: Return type `float` must be assignable to the first argument type `int`
@overload
def numeric_predicate(x: object) -> TypeIs[int]: ...
def numeric_predicate(x: object) -> bool: ...

@overload
def literals(x: int) -> TypeIs[Literal[42]]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def literals(x: object) -> TypeIs[Literal[43]]: ...
def literals(x: object) -> bool: ...

@overload
def strings(x: str) -> TypeIs[str]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def strings(x: object) -> TypeIs[bytes]: ...
def strings(x: object) -> bool: ...

class Animal: ...
class Dog(Animal): ...
@overload
def animals(x: Animal) -> TypeIs[Dog]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def animals(x: object) -> TypeIs[Animal]: ...
def animals(x: object) -> bool: ...

@overload
def union(x: int | str) -> TypeIs[int]: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def union(x: object) -> TypeIs[int | str]: ...
def union(x: object) -> bool: ...

@overload
def none(x: None) -> TypeIs[None]: ...
@overload
def none(x: object) -> TypeIs[int | None]: ...
def none(x: object) -> bool: ...

@overload
def literal_safe(x: Literal[42]) -> TypeIs[Literal[42]]: ...
@overload
def literal_safe(x: object) -> TypeIs[int | None]: ...
def literal_safe(x: object) -> bool: ...

class Methods:
    @overload
    @staticmethod
    def static(x: int) -> bool: ...
    @overload
    @staticmethod
    def static(x: object) -> TypeGuard[int]: ...
    @staticmethod
    def static(x: object) -> bool: ...

    @overload
    @classmethod
    def class_method(cls, x: int) -> bool: ...
    @overload
    @classmethod
    def class_method(cls, x: object) -> TypeGuard[int]: ...
    @classmethod
    def class_method(cls, x: object) -> bool: ...
"#,
);

testcase!(
    test_overlapping_overload_non_protocol_coverage,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, assert_type, overload

@overload
def bounded(x: int | str) -> int: ...
@overload
def bounded[T: int | str](x: T) -> str: ...  # E: Overload 2 is shadowed by overload 1
def bounded(x: Any) -> Any: ...
assert_type(bounded("a"), int)

class A: ...
class B: ...
@overload
def classes(x: type[A] | type[B]) -> int: ...
@overload
def classes(x: type[A | B]) -> str: ...  # E: Overload 2 is shadowed by overload 1
def classes(x: Any) -> Any: ...
assert_type(classes(A), int)
"#,
);

testcase!(
    test_overlapping_overload_inferred_protocol_bound,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from collections.abc import Hashable, Iterable
from typing import Any, Literal, assert_type, overload

@overload
def get[T: Hashable](key: T) -> Literal["scalar"]: ...
@overload
def get(key: Iterable[Hashable]) -> Literal["dataset"]: ...
def get(key: object) -> Any: ...
assert_type(get(["a"]), Literal["dataset"])
"#,
);

// Guided by pyright's overloadOverlap samples; call selection follows Pyrefly semantics.
testcase!(
    test_callable_never_keyword_tail_collision,
    r#"
from typing import Never, Protocol, assert_type

type EmptyTail = Never
class NoExtra(Protocol):
    def __call__(self, y: int, /, **kw: Never) -> int: ...
class AliasNoExtra(Protocol):
    def __call__(self, y: int, /, **kw: EmptyTail) -> int: ...

def accepts(x: int, **kw: object) -> int:
    return x

plain: NoExtra = accepts
alias: AliasNoExtra = accepts
empty: dict[str, Never] = {}
assert_type(plain(1), int)
assert_type(plain(1, **empty), int)
assert_type(alias(1, **empty), int)
"#,
);

testcase!(
    test_callable_never_union_keyword_tail_collision,
    r#"
from typing import Never, Protocol

class Inhabited(Protocol):
    def __call__(self, y: int, /, **kw: str | Never) -> int: ...

def accepts(x: int, **kw: object) -> int:
    return x

inhabited: Inhabited = accepts  # E: is not assignable
"#,
);

testcase!(
    test_callable_declared_typed_dict_extra_optional_slot,
    r#"
from typing import Protocol, TypedDict, Unpack

class Extra(TypedDict, extra_items=str): ...
class Keywords(Protocol):
    def __call__(self, **kw: Unpack[Extra]) -> int: ...

def accepts(x: str = "", **kw: Unpack[Extra]) -> int:
    return 0
def rejects(x: int = 0, **kw: Unpack[Extra]) -> int:
    return 0

safe: Keywords = accepts
unsafe: Keywords = rejects  # E: is not assignable
"#,
);

testcase!(
    test_callable_partial_typed_dict_optional_overlay,
    TestEnv::new().enable_strict_partial_subtyping(),
    r#"
from functools import partial
from typing import Protocol, TypedDict, Unpack

class Options(TypedDict):
    kind: int
    label: str
type OptionsAlias = Options

def configure(**kw: Unpack[OptionsAlias]) -> None: ...
bound = partial(configure, kind=1)

class Remaining(Protocol):
    def __call__(self, *, label: str) -> None: ...
class MissingLabel(Protocol):
    def __call__(self) -> None: ...

remaining: Remaining = bound
missing: MissingLabel = bound  # E: is not assignable
bound(label="s")
"#,
);

testcase!(
    test_overload_open_typed_dict_splat_surface,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import TypedDict, Unpack, assert_type, overload

class Opts(TypedDict):
    name: str
class More(Opts):
    mu: int

@overload
def f(*, name: str) -> int: ...
@overload
def f(**kw: Unpack[Opts]) -> str: ...
def f(**kw: object) -> int | str:
    return "s" if "mu" in kw else 0

def use(d: More) -> None:
    assert_type(f(**d), str)
assert_type(f(name="s"), int)
"#,
);

testcase!(
    test_overload_unpacked_tails_can_reach_later_overload,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import TypedDict, Unpack, assert_type, overload

class Closed(TypedDict, closed=True):
    name: str
class Open(TypedDict):
    name: str
class More(Open):
    extra: int

@overload
def f(**kw: Unpack[Closed]) -> int: ...
@overload
def f(**kw: Unpack[Open]) -> object: ...
def f(**kw: object) -> object: ...

def use(d: More) -> None:
    assert_type(f(**d), object)
assert_type(f(name="s"), int)

@overload
def g() -> int: ...
@overload
def g(*args: *tuple[int, ...]) -> object: ...
def g(*args: int) -> object: ...

assert_type(g(), int)
assert_type(g(1), object)
"#,
);

testcase!(
    test_overlapping_overload_shadowed,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, Never, Protocol, assert_type, overload

@overload
def broad(x: object) -> int: ...
@overload
def broad(x: int) -> str: ...  # E: Overload 2 is shadowed by overload 1
def broad(x: Any) -> Any: ...
assert_type(broad(1), int)

from missing_overload_backend import Result  # E: Cannot find module `missing_overload_backend`

# Return-only recovery does not weaken the input contract.
@overload
def return_only(x: object) -> Result: ...
@overload
def return_only(x: int) -> str: ...  # E: Overload 2 is shadowed by overload 1
def return_only(x: Any) -> Any: ...

@overload
def identical(x: int) -> Never: ...
@overload
def identical(x: int) -> int: ...  # E: Overload 2 is shadowed by overload 1
def identical(x: Any) -> Any: ...

class Stub(Protocol):
    @overload
    def method(self, x: object) -> int: ...
    @overload
    def method(self, x: str) -> str: ...  # E: Overload 2 is shadowed by overload 1
"#,
);

testcase!(
    test_overlapping_overload_shadowed_shapes,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, overload

@overload
def defaults(x: float, y: float = 0, *, label: object = "") -> int: ...
@overload
def defaults(x: int) -> str: ...  # E: Overload 2 is shadowed by overload 1
def defaults(x: Any, y: Any = 0, *, label: Any = "") -> Any: ...

@overload
def variadic(*args: object, **kwargs: object) -> int: ...
@overload
def variadic(x: int, *, label: str) -> str: ...  # E: Overload 2 is shadowed by overload 1
def variadic(*args: Any, **kwargs: Any) -> Any: ...

@overload
def keywords(*, x: object, y: object = 0) -> int: ...
@overload
def keywords(*, y: int, x: int) -> str: ...  # E: Overload 2 is shadowed by overload 1
def keywords(**kwargs: Any) -> Any: ...
"#,
);

testcase!(
    test_overlapping_overload_partial,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, Protocol, overload

@overload
def union(x: int | str) -> int | bytes: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def union(x: str | bytes) -> str | bytes: ...
def union(x: Any) -> Any: ...

@overload
def narrow(x: int) -> str: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def narrow(x: float) -> int: ...
def narrow(x: Any) -> Any: ...

class Stub(Protocol):
    @overload
    def method(self, x: int) -> str: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
    @overload
    def method(self, x: object) -> int: ...
"#,
);

testcase!(
    test_overlapping_overload_partial_shapes,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, overload

@overload
def omitted(x: None = None) -> None: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def omitted(x: bool = False) -> bool: ...
def omitted(x: Any = None) -> Any: ...

@overload
def keywords(*, x: int, mode: None = None) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def keywords(*, x: object, mode: bool = False) -> str: ...
def keywords(**kwargs: Any) -> Any: ...

@overload
def positional(x: int, /) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def positional(y: object, /) -> str: ...
def positional(*args: Any) -> Any: ...

@overload
def variadic(x: int) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def variadic(*args: object, **kwargs: object) -> str: ...
def variadic(*args: Any, **kwargs: Any) -> Any: ...
"#,
);

testcase!(
    test_overlapping_overload_generics,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, assert_type, overload

@overload
def generic[T](x: T) -> T: ...
@overload
def generic(x: int) -> str: ...  # E: Overload 2 is shadowed by overload 1
def generic(x: Any) -> Any: ...
assert_type(generic(1), int)

@overload
def bounded[T: int](x: T) -> T: ...
@overload
def bounded(x: bool) -> str: ...  # E: Overload 2 is shadowed by overload 1
def bounded(x: Any) -> Any: ...

@overload
def fixed_return[T: int](x: T) -> str: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def fixed_return(x: object) -> int: ...
def fixed_return(x: Any) -> Any: ...

class Box[T]:
    @overload
    def method(self: "Box[int]", x: int) -> int: ...
    @overload
    def method(self: "Box[str]", x: int) -> str: ...
    def method(self, x: Any) -> Any: ...

assert_type(Box[int]().method(1), int)
assert_type(Box[str]().method(1), str)
"#,
);

testcase!(
    test_overlapping_overload_valid,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, Never, assert_type, overload

@overload
def safe(x: int) -> int: ...
@overload
def safe(x: object) -> int | str: ...
def safe(x: Any) -> Any: ...
assert_type(safe(1), int)

@overload
def bottom(x: int) -> Never: ...
@overload
def bottom(x: object) -> str: ...
def bottom(x: Any) -> Any: ...

@overload
def fallback(x: int) -> int: ...
@overload
def fallback(x: Any) -> Any: ...
def fallback(x: Any) -> Any: ...

@overload
def nested_any(x: list[int]) -> int: ...
@overload
def nested_any(x: list[Any]) -> Any: ...
def nested_any(x: Any) -> Any: ...

@overload
def arity(x: int, /) -> int: ...
@overload
def arity(x: int, y: int, /) -> str: ...
def arity(*args: Any) -> Any: ...

@overload
def names(*, x: int) -> int: ...
@overload
def names(*, y: int) -> str: ...
def names(**kwargs: Any) -> Any: ...

class A: ...
class B: ...
class AB(A, B): ...
@overload
def unrelated(x: A) -> int: ...
@overload
def unrelated(x: B) -> str: ...
def unrelated(x: Any) -> Any: ...

@overload
def identity(x: int) -> int: ...
@overload
def identity[T](x: T) -> T: ...
def identity(x: Any) -> Any: ...
assert_type(identity("x"), str)

from missing_overload_backend import Array  # E: Cannot find module `missing_overload_backend`

# Import-recovered inputs do not participate in normal overload preference.
@overload
def recovered_shadow(x: Array) -> int: ...
@overload
def recovered_shadow(x: int) -> str: ...
def recovered_shadow(x: Any) -> Any: ...
assert_type(recovered_shadow(1), str)

@overload
def recovered_partial(x: int) -> int: ...
@overload
def recovered_partial(x: Array) -> str: ...
def recovered_partial(x: Any) -> Any: ...
assert_type(recovered_partial(1), int)
"#,
);

testcase!(
    test_callable_overload_input_shape_invariants,
    r#"
from typing import Protocol

class KeywordOnly(Protocol):
    def __call__(self, *, y: int) -> int: ...

def needs_positional(x: int, /, *, y: int) -> int:
    return x

keyword_only: KeywordOnly = needs_positional  # E: is not assignable

class DuplicateKeyword(Protocol):
    def __call__(self, y: int, /, *, x: str) -> int: ...

def consumes_name(x: int, **kwargs: str) -> int:
    return x

duplicate_keyword: DuplicateKeyword = consumes_name  # E: is not assignable

class KeywordTail(Protocol):
    def __call__(self, y: int, /, **kwargs: str) -> int: ...

keyword_tail: KeywordTail = consumes_name  # E: is not assignable

class OptionalKeywordTail(Protocol):
    def __call__(self, **kwargs: str) -> int: ...

def optional_name(x: int = 0, **kwargs: str) -> int:
    return x

optional_keyword_tail: OptionalKeywordTail = optional_name  # E: is not assignable
"#,
);

testcase!(
    test_overlapping_overload_witness_shape_controls,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, Never, assert_type, overload

@overload
def named(x: int, /, *, left: int) -> int: ...
@overload
def named(x: int, /, *, right: int) -> str: ...
def named(x: int, /, **kwargs: Any) -> Any: ...

assert_type(named(1, left=1), int)
assert_type(named(1, right=1), str)

@overload
def mixed(x: int, /, y: int) -> int: ...
@overload
def mixed(x: int, /, *, z: int) -> str: ...
def mixed(x: int, /, *args: Any, **kwargs: Any) -> Any: ...

assert_type(mixed(1, 1), int)
assert_type(mixed(1, z=1), str)

# Omitting optional keywords still supplies a shared finite call.
@overload
def optional(x: int, /, *, left: int = 0) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def optional(x: object, /, *, right: int = 0) -> str: ...
def optional(x: object, /, **kwargs: Any) -> Any: ...

assert_type(optional(1), int)
assert_type(optional("s"), str)

# A comparable union arm and an identical second input establish overlap.
@overload
def shared(x: int | str, /, *, marker: bool) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def shared(x: str | bytes, /, *, marker: bool) -> str: ...
def shared(x: object, /, *, marker: bool) -> Any: ...

assert_type(shared(1, marker=True), int)
assert_type(shared(b"s", marker=True), str)

# An uninhabited input cannot witness overlap, even with an identical second input.
@overload
def bottom(x: Never, /, *, marker: bool) -> int: ...
@overload
def bottom(x: object, /, *, marker: bool) -> str: ...
def bottom(x: object, /, *, marker: bool) -> Any: ...

assert_type(bottom(1, marker=True), str)
"#,
);

testcase!(
    test_overlapping_overload_input_boundaries,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, Callable, assert_type, overload

@overload
def generic(xs: list[object]) -> str: ...
@overload
def generic[T](xs: list[T]) -> int: ...
def generic(xs: Any) -> Any: ...

@overload
def callback(fn: Callable[[object], None]) -> str: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def callback[T](fn: Callable[[T], None]) -> int: ...
def callback(fn: Any) -> Any: ...

@overload
def positional(x: int, /, *, y: int) -> int: ...
@overload
def positional(*, y: object) -> str: ...
def positional(*args: Any, **kwargs: Any) -> Any: ...

@overload
def positional_shadow(x: int, /, *, y: int) -> int: ...
@overload
def positional_shadow(*, y: int) -> str: ...
def positional_shadow(*args: Any, **kwargs: Any) -> Any: ...

@overload
def duplicate(x: int, **kwargs: str) -> int: ...
@overload
def duplicate(y: int, *, x: str) -> str: ...
def duplicate(*args: Any, **kwargs: Any) -> Any: ...

@overload
def reserved_tail(x: int, **kwargs: str) -> int: ...
@overload
def reserved_tail(y: int, /, **kwargs: str) -> int | str: ...
def reserved_tail(*args: Any, **kwargs: Any) -> Any: ...

@overload
def optional_tail(x: int = 0, **kwargs: str) -> int: ...
@overload
def optional_tail(**kwargs: str) -> int | str: ...
def optional_tail(*args: Any, **kwargs: Any) -> Any: ...

def calls(xs: list[int], cb: Callable[[int], None]) -> None:
    assert_type(generic(xs), int)
    assert_type(callback(cb), int)
    assert_type(positional(y=1), str)
    assert_type(positional_shadow(y=1), str)
    assert_type(duplicate(1, x="s"), str)
    assert_type(reserved_tail(1, x="s"), int | str)
    assert_type(optional_tail(x="s"), int | str)
    assert_type(optional_tail(), int)
"#,
);

testcase!(
    test_overlapping_overload_descriptor,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, assert_type, overload

class IntField:
    @overload
    def __get__(self, instance: None, owner: Any) -> "IntField": ...
    @overload
    def __get__(self, instance: object, owner: Any) -> int: ...
    def __get__(self, instance: Any, owner: Any) -> Any: ...

class Owner:
    number = IntField()

assert_type(Owner.number, IntField)
assert_type(Owner().number, int)
"#,
);

testcase!(
    test_callable_gradual_keyword_tail_control,
    r#"
from typing import Any, Protocol

class Constructor(Protocol):
    def __call__(self, name: str, bases: tuple[type[Any], ...], namespace: dict[str, Any], /, **kwargs: Any) -> None: ...

def wrapper(self: Any, *args: Any, **kwargs: Any) -> None:
    pass

constructor: Constructor = wrapper
"#,
);

testcase!(
    test_callable_gradual_keyword_tail_strict_control,
    TestEnv::new().enable_strict_callable_subtyping(),
    r#"
from typing import Any, Protocol

class Interpolator(Protocol):
    def __call__(self, x: Any, /, *args: Any, **kwargs: Any) -> Any: ...

def interpolate(x: Any, *args: Any, **kwargs: Any) -> Any:
    return x

interpolator: Interpolator = interpolate

class Prefix(Protocol):
    def __call__(self, event: str, /, *args: Any, **kwargs: Any) -> None: ...

def callback(event: str, *args: Any, **kwargs: Any) -> None:
    pass

prefix: Prefix = callback

class Constructor(Protocol):
    def __call__(self, name: str, bases: tuple[type[Any], ...], namespace: dict[str, Any], /, **kwargs: Any) -> None: ...

def wrapper(self: Any, *args: Any, **kwargs: Any) -> None:
    pass

constructor: Constructor = wrapper

# Strict mode still validates the retained prefix and its required argument count.
class Empty(Protocol):
    def __call__(self) -> None: ...

empty: Empty = wrapper  # E: is not assignable

class IntPrefix(Protocol):
    def __call__(self, x: int, /, *args: Any, **kwargs: Any) -> None: ...

def string_prefix(x: str, *args: Any, **kwargs: Any) -> None:
    pass

int_prefix: IntPrefix = string_prefix  # E: is not assignable
"#,
);

testcase!(
    test_callable_keyword_collision_unpacked_upper,
    r#"
from typing import Protocol

class Variadic(Protocol):
    def __call__(self, *args: *tuple[int, ...], **kwargs: int) -> int: ...

def named(x: int = 0, *args: int, **kwargs: int) -> int:
    return x

variadic: Variadic = named  # E: is not assignable

# Positional-only names may also be supplied as keyword keys.
def positional_only(x: int = 0, /, *args: int, **kwargs: int) -> int:
    return x

positional_control: Variadic = positional_only
"#,
);

// Gradual parameter bounds are not sufficient evidence for universal overload coverage.
testcase!(
    test_overlapping_overload_materialized_bound_control,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, Generic, TypeVar, assert_type, overload

T_co = TypeVar("T_co", covariant=True)
V_co = TypeVar("V_co", covariant=True)
class Holder(Generic[T_co, V_co]): ...
D_co = TypeVar("D_co", bound=Holder[Any, Any], covariant=True)
class Arr(Generic[D_co]): ...
class A: ...
class B: ...

@overload
def f(x: Arr[Holder[A, int]]) -> int: ...
@overload
def f(x: Arr[Holder[B, Any]]) -> str: ...
def f(x: Any) -> Any: ...

def use(b: Arr[Holder[B, int]]) -> None:
    assert_type(f(b), str)

class Recursive[T: "Recursive[Any]"]: ...
def recursive_bound(x: Recursive[Any]) -> None:
    assert_type(x, Recursive[Any])

def erased_bound(x: Arr[Any]) -> None:
    assert_type(x, Arr[Any])

class StaticCap[T: tuple[str, int]]: ...
def static_cap(x: StaticCap[tuple[Any, int]]) -> None:
    assert_type(x, StaticCap[tuple[Any, int]])
"#,
);

testcase!(
    test_callable_unpacked_keyword_domain,
    r#"
from typing import Any, Protocol, TypedDict, Unpack

class Opts(TypedDict, total=False):
    tol: float

class WantsMu(Protocol):
    def __call__(self, *, mu: int, **kw: Unpack[Opts]) -> None: ...

class WantsExplicitMu(Protocol):
    def __call__(self, *, mu: int) -> None: ...

def only(**kw: Unpack[Opts]) -> None: ...

wants_mu: WantsMu = only
wants_explicit_mu: WantsExplicitMu = only

# Extra fields supplied by a narrower unpacked TypedDict remain supported.
class MoreOpts(Opts):
    mu: int
class WantsPayload(Protocol):
    def __call__(self, **kw: Unpack[MoreOpts]) -> None: ...
wants_payload: WantsPayload = only
"#,
);

testcase!(
    test_overlapping_overload_unpacked_keyword_control,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, TypedDict, Unpack, assert_type, overload
class Opts(TypedDict, total=False):
    tol: float

@overload
def f(**kw: Unpack[Opts]) -> int: ...
@overload
def f(*, mu: int, **kw: Unpack[Opts]) -> str: ...
def f(**kw: Any) -> Any: ...

assert_type(f(mu=1), str)

class N:
    @overload
    def __new__(cls, /, **kw: Unpack[Opts]) -> "N": ...
    @overload
    def __new__(cls, /, *, mu: int, **kw: Unpack[Opts]) -> "N": ...
    def __new__(cls, /, **kw: Any) -> "N": ...

assert_type(N(mu=1), N)
"#,
);

testcase!(
    test_overlapping_overload_typed_dict_payload_surface,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, TypedDict, Unpack, assert_type, overload

class Opts(TypedDict, total=False):
    tol: float
class OptsWithMu(Opts):
    mu: int

@overload
def width(**kw: Unpack[Opts]) -> int: ...
@overload
def width(**kw: Unpack[OptsWithMu]) -> str: ...
def width(**kw: Any) -> Any: ...

assert_type(width(mu=1), str)

class Concrete(TypedDict):
    x: int
class Gradual(TypedDict):
    x: Any

@overload
def field(**kw: Unpack[Concrete]) -> int: ...
@overload
def field(**kw: Unpack[Gradual]) -> str: ...
def field(**kw: Any) -> Any: ...

assert_type(field(x="s"), str)
"#,
);

testcase!(
    test_callable_declared_typed_dict_keyword_tail,
    r#"
from typing import Protocol, TypedDict, Unpack

class Extra(TypedDict, extra_items=str): ...
class Positional(Protocol):
    def __call__(self, y: int, /, **kw: Unpack[Extra]) -> int: ...
class Empty(Protocol):
    def __call__(self, **kw: Unpack[Extra]) -> int: ...
class ExcludesX(Protocol):
    def __call__(self, x: int, **kw: Unpack[Extra]) -> int: ...

def named(x: int, **kw: Unpack[Extra]) -> int:
    return x

def optional(x: int = 0, **kw: Unpack[Extra]) -> int:
    return x

positional: Positional = named  # E: is not assignable
empty: Empty = optional  # E: is not assignable
excluded: ExcludesX = named

def positional_only(x: int, /, **kw: Unpack[Extra]) -> int:
    return x
positional_control: Positional = positional_only
"#,
);

testcase!(
    test_overlapping_overload_declared_typed_dict_tail,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, TypedDict, Unpack, assert_type, overload
class Extra(TypedDict, extra_items=str): ...

@overload
def f(x: int, **kw: Unpack[Extra]) -> int: ...
@overload
def f(y: int, /, **kw: Unpack[Extra]) -> int | str: ...
def f(*args: Any, **kw: Any) -> Any: ...

@overload
def g(x: int = 0, **kw: Unpack[Extra]) -> int: ...
@overload
def g(**kw: Unpack[Extra]) -> int | str: ...
def g(*args: Any, **kw: Any) -> Any: ...

assert_type(f(1, x="s"), int | str)
assert_type(g(x="s"), int | str)
"#,
);

testcase!(
    test_overlapping_overload_declared_any_keyword_tail,
    TestEnv::new()
        .enable_strict_callable_subtyping()
        .enable_overlapping_overload_error(),
    r#"
from typing import Any, Protocol, TypedDict, Unpack, assert_type, overload

class Extra(TypedDict, extra_items=Any): ...

@overload
def g(x: int = 0, *args: Any, **kw: Any) -> int: ...
@overload
def g(**kw: Unpack[Extra]) -> int | str: ...
def g(*args: Any, **kw: Any) -> Any: ...

@overload
def f(x: Any = 0, *args: Any, **kw: Any) -> int: ...
@overload
def f(y: int, /, **kw: Unpack[Extra]) -> int | str: ...
def f(*args: Any, **kw: Any) -> Any: ...

assert_type(g(x="s"), int | str)
assert_type(f(1, x="s"), int | str)

# Ordinary paired-Any compatibility does not establish coverage of all literal calls.
class Callback(Protocol):
    def __call__(self, **kw: Unpack[Extra]) -> int: ...

def gradual(x: int = 0, *args: Any, **kw: Any) -> int:
    return x

callback: Callback = gradual
"#,
);

testcase!(
    test_overlapping_overload_deferred_alias_input,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import Any, Generic, TypeVar, assert_type, overload

T_co = TypeVar("T_co", covariant=True)
class Box(Generic[T_co]): ...
type Loose = list[Any]
type Wrap[S] = Box[S]
type WrappedLoose = Wrap[Loose]

@overload
def f(x: Box[list[int]]) -> int: ...  # E: Overload 1 overlaps overload 2 with an incompatible return type
@overload
def f(x: WrappedLoose) -> str: ...
def f(x: Any) -> Any: ...

def use(b: Box[list[str]], w: WrappedLoose) -> None:
    assert_type(f(b), str)
    assert_type(w, WrappedLoose)
    # Ordinary alias assignability remains gradual.
    ok: Box[list[int]] = w
"#,
);

testcase!(
    test_materialization_inference_gradual_bound_control,
    r#"
from typing import Any, Generic, TypeVar, assert_type, overload

Shape_co = TypeVar("Shape_co", bound=tuple[Any, ...], covariant=True)
Scalar_co = TypeVar("Scalar_co", covariant=True)
class Array(Generic[Shape_co, Scalar_co]): ...

@overload
def solve(x: Array[tuple[int, int], int]) -> Array[tuple[int], int]: ...
@overload
def solve(x: Array[tuple[Any, ...], int]) -> Array[tuple[Any, ...], int | Any]: ...
def solve(x: Any) -> Any: ...

def calls(x: Array[tuple[Any, ...], int], known: Array[tuple[int, int], int]) -> None:
    assert_type(solve(x), Array[tuple[int], int])
    assert_type(solve(known), Array[tuple[int], int])

T = TypeVar("T")
def merge(first: T, second: T) -> T:
    return first

def bounds(first: Array[tuple[int], int], gradual: Array[tuple[Any, ...], int]) -> None:
    assert_type(merge(first, gradual), Array[tuple[int], int])
"#,
);

testcase!(
    test_callable_varargs_matched_keyword_collision,
    r#"
from typing import Protocol

class Want(Protocol):
    def __call__(self, y: int, /, x: int) -> int: ...

def source(x: int, *args: int, **kwargs: int) -> int:
    return x

p: Want = source  # E: is not assignable

# Positional-only names remain valid keyword keys.
def positional_only(x: int, /, *args: int, **kwargs: int) -> int:
    return x

positional_control: Want = positional_only
"#,
);

testcase!(
    test_overlapping_overload_varargs_matched_keyword,
    TestEnv::new().enable_overlapping_overload_error(),
    r#"
from typing import assert_type, overload

@overload
def f(x: int, *args: int, **kwargs: int) -> int: ...
@overload
def f(y: int, /, x: int) -> int | str: ...
def f(*args: int, **kwargs: int) -> int | str: ...

assert_type(f(1, x=2), int | str)
"#,
);

testcase!(
    test_overload_error_keeps_non_lambda_input_types,
    r#"
from typing import overload

@overload
def consume(items: list[str], *, label: int) -> None: ...
@overload
def consume(items: list[bytes], *, label: str) -> None: ...
def consume(items, *, label): ...

consume([], label=None)  # E: called with arguments: (list[@_], label=None)
consume([1], label=None)  # E: called with arguments: (list[int], label=None)
consume({"value": 1}, label=None)  # E: called with arguments: (dict[str, int], label=None)
consume(list[int](), label=None)  # E: called with arguments: (list[int], label=None)
"#,
);

testcase!(
    test_signature_unresolved_import_constructor_details,
    r#"
from missing_backend import Array, Other  # E: Cannot find module `missing_backend`

class Model:
    def __new__(cls, array: Array, other: Other) -> "Model":
        return super().__new__(cls)

    def __init__(self, array: Array, other: Other) -> None:
        pass

def construct(array: Array, other: Other) -> Model:
    return Model(array, other)
"#,
);

testcase!(
    test_signature_unresolved_import_overload,
    r#"
from typing import Any, assert_type, overload
from missing_backend import Array  # E: Cannot find module `missing_backend`

@overload
def transform(x: Array[int]) -> Array[str]: ...
@overload
def transform(x: int) -> str: ...
def transform(x: Any) -> Any: ...

assert_type(transform(1), str)
"#,
);

// Return-only recovery does not affect the input contract used for overload preference.
testcase!(
    test_signature_unresolved_import_return_only,
    r#"
from typing import Any, assert_type, overload
from missing_backend import Array  # E: Cannot find module `missing_backend`

@overload
def transform(x: int) -> Array: ...
@overload
def transform(x: int) -> str: ...
def transform(x: Any) -> Any: ...

assert_type(transform(1), Any)
"#,
);

testcase!(
    test_signature_unresolved_import_call,
    r#"
from typing import Any, assert_type
from missing_backend import Array, Other  # E: Cannot find module `missing_backend`
import another_missing_backend as backend  # E: Cannot find module `another_missing_backend`

def transform(x: Array, y: Other) -> backend.Array[int]:
    return x

assert_type(transform(1, 2), Any)
"#,
);

testcase!(
    test_signature_unresolved_import_nested,
    r#"
from typing import Any, Callable, assert_type
from missing_backend import Array, Other  # E: Cannot find module `missing_backend`

def transform(
    x: list[Array], callback: Callable[[Other], Array]
) -> list[Array]:
    return x

assert_type(transform([], lambda x: x), list[Any])
"#,
);

testcase!(
    test_signature_unresolved_import_alias,
    r#"
from typing import Any, assert_type
from missing_backend import Array  # E: Cannot find module `missing_backend`

Alias = Array[int]
def transform(x: Alias) -> Alias:
    return x

assert_type(transform(1), Any)
"#,
);

testcase!(
    test_signature_unresolved_import_controls,
    r#"
from typing import Any, assert_type, overload
from missing_backend import Array  # E: Cannot find module `missing_backend`

@overload
def explicit_any(x: Any) -> Any: ...
@overload
def explicit_any(x: int) -> str: ...
def explicit_any(x: Any) -> Any: ...
assert_type(explicit_any(1), Any)

def other_error(x: Undefined) -> Undefined:  # E: Could not find name `Undefined`  # E: Could not find name `Undefined`
    return x
assert_type(other_error(1), Any)

# A missing argument is not a missing type in the declared signature.
def identity[T](x: T) -> T:
    return x
assert_type(identity(Array()), Any)

# Missing-import recovery remains gradual for ordinary assignments.
x: Array = 1
s: str = x
x = s
"#,
);

testcase!(
    test_signature_unresolved_import_missing_export,
    TestEnv::one("backend", ""),
    r#"
from typing import Any, assert_type, overload
from backend import Array  # E: Could not import `Array` from `backend`

@overload
def transform(x: Array) -> Any: ...
@overload
def transform(x: int) -> str: ...
def transform(x: Any) -> Any: ...
assert_type(transform(1), str)
"#,
);

testcase!(
    test_signature_unresolved_import_contextual_return,
    r#"
from typing import assert_type
from missing_backend import Array  # E: Cannot find module `missing_backend`

def transform[T](x: Array) -> list[T]:
    raise RuntimeError

result: list[str] = transform(1)
assert_type(result, list[str])
"#,
);

testcase!(
    test_signature_unresolved_import_operator,
    r#"
from typing import assert_type
from missing_backend import Array  # E: Cannot find module `missing_backend`

class Left:
    def __add__(self, other: Array) -> str:
        return "left"

class Right:
    def __radd__(self, other: object) -> int:
        return 0

assert_type(Left() + Right(), str)
"#,
);

testcase!(
    test_signature_unresolved_import_generic_class,
    r#"
from typing import Any, Callable, assert_type
from missing_backend import Array  # E: Cannot find module `missing_backend`

def identity[**P, R](f: Callable[P, R]) -> Callable[P, R]:
    return f

class Box[T]:
    @identity
    def get(self) -> T:
        raise RuntimeError

def exercise(box: Box[Array], values: list[Array]) -> None:
    # Receiver substitution does not make these defined generic contracts unavailable.
    assert_type(box.get(), Any)
    values.append(1)
    assert_type(values.pop(), Any)
    assert_type(values[0], Any)
    assert_type(values + [1], list[Any])
"#,
);

testcase!(
    test_signature_unresolved_import_dataclass,
    r#"
from dataclasses import dataclass
from typing import assert_type
from missing_backend import Array, Other  # E: Cannot find module `missing_backend`

@dataclass
class Model:
    array: Array
    other: Other

assert_type(Model(1, 2), Model)

@dataclass
class GenericModel[T]:
    value: T

def exercise(model: type[GenericModel[Array]]) -> None:
    assert_type(model(1), GenericModel[Array])
"#,
);

testcase!(
    test_signature_unresolved_import_all_overloads,
    r#"
from typing import Any, assert_type, overload
from missing_backend import Array, Other  # E: Cannot find module `missing_backend`

@overload
def transform(x: Array) -> int: ...
@overload
def transform(x: Other, y: Other) -> str: ...
def transform(x: Any, y: Any = None) -> Any: ...

assert_type(transform(1), int)
assert_type(transform(1, 2), str)

@overload
def ambiguous(x: Array) -> int: ...
@overload
def ambiguous(x: Other) -> str: ...
def ambiguous(x: Any) -> Any: ...

assert_type(ambiguous(1), int)
"#,
);

testcase!(
    test_signature_unresolved_import_callable_alias,
    r#"
from typing import Any, Callable, assert_type
from missing_backend import Array  # E: Cannot find module `missing_backend`

def exercise(transform: Callable[[Array], Array]) -> None:
    assert_type(transform(1), Any)
"#,
);

testcase!(
    test_signature_unresolved_import_usable_union,
    r#"
from typing import Any, Literal, assert_type, overload
from missing_backend import Array  # E: Cannot find module `missing_backend`

@overload
def repeat(value: int | Array, *, eager: Literal[True]) -> list[int]: ...
@overload
def repeat(value: int | Array, *, eager: Literal[False] = False) -> tuple[int, ...]: ...
def repeat(value: Any, *, eager: bool = False) -> Any: ...

assert_type(repeat(7, eager=True), list[int])
assert_type(repeat(7), tuple[int, ...])

def scalar(value: int | Array) -> int:
    return 0

assert_type(scalar(7), int)
assert_type(scalar("bad"), int)
"#,
);

testcase!(
    test_signature_unresolved_import_optional_input,
    r#"
from typing import assert_type
from missing_backend import Array  # E: Cannot find module `missing_backend`

def optional(value: int, extra: Array | None = None) -> int:
    return value

assert_type(optional(7), int)
assert_type(optional(7, None), int)
assert_type(optional(7, object()), int)
extra = object()
assert_type(optional(7, extra), int)
"#,
);

testcase!(
    test_signature_unresolved_import_argument_errors,
    r#"
from missing_backend import Array  # E: Cannot find module `missing_backend`

def mixed(value: int | Array, count: int) -> str:
    return "result"

mixed(7, "bad")  # E: Argument
"#,
);

testcase!(
    test_signature_unresolved_import_callable_input,
    r#"
from typing import Callable, assert_type
from missing_backend import Array  # E: Cannot find module `missing_backend`

def consume(callback: Callable[[], int | Array]) -> int:
    return 0

def callback() -> int:
    return 7

assert_type(consume(callback), int)
"#,
);

testcase!(
    test_signature_unresolved_import_any_argument,
    r#"
from typing import Any, assert_type, overload
from missing_backend import Array  # E: Cannot find module `missing_backend`

@overload
def choose(value: Array) -> str: ...
@overload
def choose(value: int) -> bool: ...
def choose(value: Any) -> Any: ...

def exercise(value: Any) -> None:
    assert_type(choose(value), str)
"#,
);

testcase!(
    test_signature_unresolved_import_bound_input,
    r#"
from typing import Any, assert_type, overload
from missing_backend import Array  # E: Cannot find module `missing_backend`

@overload
def choose[T: int](value: list[T] | Array) -> str: ...
@overload
def choose(value: list[str]) -> bool: ...
def choose(value: Any) -> Any: ...

values: list[str] = ["bad"]
assert_type(choose(values), bool)
"#,
);

testcase!(
    test_signature_unresolved_import_lambda_context,
    r#"
from typing import Any, Callable, assert_type
from missing_backend import Array  # E: Cannot find module `missing_backend`

def consume(callback: Callable[[Array], int]) -> int:
    return 0

consume(lambda value: assert_type(value, Any) or 0)
"#,
);

testcase!(
    test_signature_unresolved_import_contextual_binding,
    TestEnv::new().enable_implicit_any_lambda_error(),
    r#"
from typing import Callable
from missing_backend import Array  # E: Cannot find module `missing_backend`

def use(callback: Callable[[int], int], extra: Array | None = None) -> None:
    pass

def exercise(flag: bool) -> None:
    use((lambda value: value) if flag else (lambda value: value))
"#,
);

// Reproductions from https://github.com/pyrefly-org/pyrefly/issues/5634.
testcase!(
    test_missing_import_overload_fallback,
    r#"
from collections.abc import Callable
from typing import Any, Literal, TypeVar, assert_type, overload
from missing_backend import Tensor, Order, foo  # E: Cannot find module `missing_backend`

@overload
def compare(a: Tensor, kind: Literal["equal"], b: Tensor) -> bool: ...
@overload
def compare(a: Tensor, kind: str, b: Tensor) -> Tensor: ...
def compare(a: Tensor, kind: str, b: Tensor) -> bool | Tensor:
    return a == b

def exercise(x: Tensor, y: Tensor) -> None:
    assert_type(compare(x, "equal", y), bool)
    compare(x, 1, y)  # E: No matching overload found

def plain(a: int, order: Order = "K") -> int:
    return a

@overload
def ones_like(a: int, order: Order = "K") -> int: ...
@overload
def ones_like(a: str, order: Order = "K") -> str: ...
def ones_like(a: int | str, order: Order = "K") -> int | str:
    return a

assert_type(plain(1), int)
assert_type(ones_like(1), int)
assert_type(ones_like("x"), str)

R = TypeVar("R")
def ident(x: R) -> Callable[[R], R]:
    raise RuntimeError

assert_type(ident(foo)(1), Any)
"#,
);

testcase!(
    test_missing_import_overload_order,
    r#"
from typing import Any, assert_type, overload
from missing_backend import Array  # E: Cannot find module `missing_backend`

@overload
def missing_first(value: Array, other: Any) -> Array: ...
@overload
def missing_first(value: int, other: Any) -> str: ...
def missing_first(value: Any, other: Any) -> Any: ...

@overload
def known_first(value: int, other: Any) -> str: ...
@overload
def known_first(value: Array, other: Any) -> Array: ...
def known_first(value: Any, other: Any) -> Any: ...

def exercise(other: Any) -> None:
    assert_type(missing_first(1, other), str)
    assert_type(known_first(1, other), str)
"#,
);

testcase!(
    test_missing_import_overload_gradual_argument,
    r#"
from typing import Any, assert_type, overload
from missing_backend import Array  # E: Cannot find module `missing_backend`

@overload
def alpha(cutoff: float) -> float: ...
@overload
def alpha(cutoff: Array) -> Array: ...
def alpha(cutoff: Any) -> Any:
    return cutoff

def exercise(value: Any) -> None:
    assert_type(alpha(value), Any)
    assert_type(alpha(cutoff=value), Any)
    assert_type(alpha(1.0), float)

# Unannotated arguments must retain the same gradual behavior.
def unannotated(value) -> None:
    alpha(value)[:, None]
"#,
);

testcase!(
    test_missing_import_return_only_fallback,
    r#"
from typing import Any, Literal, TypedDict, assert_type, overload
from missing_backend import Frame  # E: Cannot find module `missing_backend`

class Row(TypedDict):
    frame: Frame

class OptionalRow(TypedDict, total=False):
    frame: Frame

@overload
def to(value: int, backend: Literal["torch"]) -> Frame: ...
@overload
def to(value: int, backend: str) -> int: ...
def to(value: int, backend: str) -> Any:
    raise RuntimeError

def exercise(row: Row, optional: OptionalRow) -> None:
    assert_type(row.get("frame"), Any)
    assert_type(optional.get("frame"), Any | None)
    row.get("frame").head()
    assert_type(to(1, "torch"), Any)
    to(1, "torch").cpu()
"#,
);

testcase!(
    test_missing_import_input_preference_boundary,
    r#"
from typing import Any, assert_type, overload
from missing_backend import Array, Device  # E: Cannot find module `missing_backend`

@overload
def known_arm(value: int | Array) -> list[int]: ...
@overload
def known_arm(value: object) -> object: ...
def known_arm(value: Any) -> Any:
    raise RuntimeError

@overload
def omitted(value: int, device: Device | None = None) -> list[int]: ...
@overload
def omitted(value: object) -> object: ...
def omitted(value: Any, device: Any = None) -> Any:
    raise RuntimeError

# Input-wide preference includes known union arms and omitted optional annotations.
assert_type(known_arm(7), object)
assert_type(omitted(7), object)
"#,
);

testcase!(
    test_overload_expansion_keeps_lambda_context,
    TestEnv::new().enable_implicit_any_lambda_error(),
    r#"
from typing import Callable, overload, assert_type

@overload
def f(callback: Callable[[int], None], value: int) -> int: ...
@overload
def f(callback: Callable[[str], None], value: str) -> str: ...
def f(callback, value) -> int | str: ...

def g(value: int | str) -> None:
    assert_type(f(lambda arg: None, value), int | str)
    assert_type(f(value=value, callback=lambda arg: None), int | str)
"#,
);

testcase!(
    test_py,
    r#"
from typing import overload, assert_type

@overload
def f(x: int) -> int: ...

@overload
def f(x: str) -> str: ...

def f(x):
    return x

assert_type(f(1), int)

def anywhere():
    assert_type(f(1), int)
    "#,
);

testcase!(
    test_useless_overload_body,
    r#"
from typing import overload

# should warn

@overload
def returns_expr(x: int) -> int:  # E: `@overload` bodies should not contain executable logic
    return x + 1

@overload
def returns_expr(x: str) -> str:
    ...

def returns_expr(x: int | str) -> int | str:
    return x

@overload
def raises_other(x: int) -> int:  # E: `@overload` bodies should not contain executable logic
    raise ValueError("bad")

@overload
def raises_other(x: str) -> str:
    ...

def raises_other(x: int | str) -> int | str:
    return x

@overload
def has_assignment(x: int) -> int:  # E: `@overload` bodies should not contain executable logic
    x = 1
    return x

@overload
def has_assignment(x: str) -> str:
    ...

def has_assignment(x: int | str) -> int | str:
    return x

@overload
def has_multiple_stmts(x: int) -> int:  # E: `@overload` bodies should not contain executable logic
    print("side effect")
    return x

@overload
def has_multiple_stmts(x: str) -> str:
    ...

def has_multiple_stmts(x: int | str) -> int | str:
    return x

# should not warn 

@overload
def body_pass(x: int) -> int:
    pass

@overload
def body_pass(x: str) -> str:
    ...

def body_pass(x: int | str) -> int | str:
    return x

@overload
def body_ellipsis(x: int) -> int:
    ...

@overload
def body_ellipsis(x: str) -> str:
    ...

def body_ellipsis(x: int | str) -> int | str:
    return x

@overload
def body_docstring_only(x: int) -> int:
    """This is fine."""

@overload
def body_docstring_only(x: str) -> str:
    ...

def body_docstring_only(x: int | str) -> int | str:
    return x

@overload
def body_raise_not_impl(x: int) -> int:
    raise NotImplementedError

@overload
def body_raise_not_impl(x: str) -> str:
    ...

def body_raise_not_impl(x: int | str) -> int | str:
    return x

@overload
def body_raise_not_impl_msg(x: int) -> int:
    raise NotImplementedError("not done")

@overload
def body_raise_not_impl_msg(x: str) -> str:
    ...

def body_raise_not_impl_msg(x: int | str) -> int | str:
    return x

@overload
def body_return_not_impl(x: int) -> int:
    return NotImplemented

@overload
def body_return_not_impl(x: str) -> str:
    ...

def body_return_not_impl(x: int | str) -> int | str:
    return x

@overload
def body_docstring_then_pass(x: int) -> int:
    """docstring stripped first, then pass is trivial."""
    pass

@overload
def body_docstring_then_pass(x: str) -> str:
    ...

def body_docstring_then_pass(x: int | str) -> int | str:
    return x
    "#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/2867
testcase!(
    test_urlunparse_prefers_string_overload_for_parse_result,
    r#"
from typing import assert_type
from urllib.parse import urlparse, urlunparse

def sanitize_url(url: str) -> str:
    parsed = urlparse(url)
    assert_type(urlunparse(parsed), str)
    sanitized = parsed._replace(netloc="example.com")
    assert_type(urlunparse(sanitized), str)
    return urlunparse(sanitized)
    "#,
);

testcase!(
    test_branches,
    r#"
from typing import assert_type, overload
def test(x: bool):
    if x:
        def f(x: str) -> bytes: ...
    else:
        @overload
        def f(x: int) -> int: ...
        @overload
        def f(x: str) -> str: ...
        def f(x: int | str) -> int | str:
            return x
    def g(x: str):
        assert_type(f(x), bytes | str)
    "#,
);

// A join of bound methods of an overload without an implementation keeps them.
testcase!(
    test_join_bound_overload_after_loop_with_break,
    r#"
from typing import Protocol, assert_type, overload

class Matcher(Protocol):
    @overload
    def match(self, s: str) -> str: ...
    @overload
    def match(self, s: bytes) -> bytes: ...

def make() -> Matcher: ...

match = make().match

def f(n: int) -> None:
    while n:
        if match("x"):
            break
        n -= 1
    assert_type(match("x"), str)
    "#,
);

testcase!(
    test_join_bound_overload_in_loop_after_loop_with_break,
    r#"
from typing import Protocol, assert_type, overload

class Matcher(Protocol):
    @overload
    def match(self, s: str) -> str: ...
    @overload
    def match(self, s: bytes) -> bytes: ...

def make() -> Matcher: ...

match = make().match

def f(n: int) -> None:
    while n:
        if match("x"):
            break
        n -= 1
    while n:
        assert_type(match("x"), str)
        n -= 1
    "#,
);

testcase!(
    test_join_bound_overload_after_if,
    r#"
from typing import Protocol, assert_type, overload

class Matcher(Protocol):
    @overload
    def match(self, s: str) -> str: ...
    @overload
    def match(self, s: bytes) -> bytes: ...

def make() -> Matcher: ...

def f(b: bool) -> None:
    if b:
        match = make().match
    else:
        match = make().match
    assert_type(match("x"), str)
    "#,
);

testcase!(
    test_join_bound_overload_rebound_in_loop,
    r#"
from typing import Protocol, assert_type, overload

class Matcher(Protocol):
    @overload
    def match(self, s: str) -> str: ...
    @overload
    def match(self, s: bytes) -> bytes: ...

def make() -> Matcher: ...

def f(n: int) -> None:
    match = make().match
    while n:
        assert_type(match("x"), str)
        match = make().match
        n -= 1
    assert_type(match("x"), str)
    "#,
);

fn env_with_stub() -> TestEnv {
    let mut t = TestEnv::new();
    t.add_with_path(
        "foo",
        "foo.pyi",
        r#"
from typing import overload

@overload
def f(x: int) -> int: ...

@overload
def f(x: str) -> str: ...
    "#,
    );
    t
}

testcase!(
    test_pyi,
    env_with_stub(),
    r#"
from typing import assert_type
import foo
assert_type(foo.f(1), int)
    "#,
);

testcase!(
    test_protocol,
    r#"
from typing import Protocol, assert_type, overload

class P(Protocol):
    @overload
    def m(self, x: int) -> int: ...
    @overload
    def m(self, x: str) -> str: ...

def test(o: P):
    assert_type(o.m(1), int)
    "#,
);

testcase!(
    test_method,
    r#"
from typing import assert_type, overload

class C:
    @overload
    def m(self, x: int) -> int: ...
    @overload
    def m(self, x: str) -> str: ...
    def m(self, x: int | str) -> int | str:
        return x

def test(o: C):
    assert_type(o.m(1), int)
    "#,
);

testcase!(
    test_overload_method_name_matches_class,
    r#"
from typing import assert_type, overload

class A:
    @overload
    def B(self, x: int) -> B: ...  # E: `B` is uninitialized
    @overload
    def B(self, x: str) -> B: ...  # E: Expected a type form, got instance of `(self: Self@A, x: int) -> B`
    def B(self, x):
        return B()

class B:
    x: int
    "#,
);

// With postponed annotations, every `-> B` refers to the method `B`, not the class.
testcase!(
    test_overload_method_name_matches_class_postponed,
    r#"
from __future__ import annotations
from typing import assert_type, overload

class A:
    @overload
    def B(self, x: int) -> B: ...  # E: Expected a type form, got class attribute `B` of type `Overload[
    @overload
    def B(self, x: str) -> B: ...  # E: Expected a type form, got instance of `(self: Self@A, x: int) -> B`
    def B(self, x):
        return B()

class B:
    x: int
    "#,
);

testcase!(
    test_overload_arg_errors,
    r#"
from typing import overload, assert_type

@overload
def f(x: int) -> int: ...
@overload
def f(x: str) -> str: ...
def f(x: int | str) -> int | str: ...

def g(x: str) -> int: ...
def h(x: str) -> str: ...

assert_type(f(g(0)), int) # E: Argument `Literal[0]` is not assignable to parameter `x` with type `str`
assert_type(f(h(0)), str) # E: Argument `Literal[0]` is not assignable to parameter `x` with type `str`
"#,
);

testcase!(
    test_overload_default_incompatible,
    r#"
from typing import Literal, overload

@overload
def foo(a: Literal[True] = ...) -> None: ...  # E: Default `Literal[False]` from implementation is not assignable to overload parameter `a` with type `Literal[True]`
@overload
def foo(a: Literal[False]) -> int: ...
def foo(a: bool = False) -> None | int:
    return 1 if not a else None
"#,
);

testcase!(
    test_overload_default_matches_one_signature,
    r#"
from typing import overload

@overload
def f(x: int = ..., y: None = ...) -> None: ...

# In this situation, we're forced to write `y: int = ...` to avoid a
# "parameter without a default follows parameter with a default" syntax error,
# even though any call that omits `y` will match the first overload above.
# So we should not error here even though `y`'s `None` default is not an `int`.
@overload
def f(x: int = ..., y: int = ...) -> int: ...

def f(x: int = 0, y: int | None = None):
    if y is None:
        return None
    return x + y

# Make sure using a `None` default instead of `...` in the overload works as well.
@overload
def g(x: int = ..., y: None = None) -> None: ...
@overload
def g(x: int = ..., y: int = ...) -> int: ...
def g(x: int = 0, y: int | None = None):
    if y is None:
        return None
    return x + y
"#,
);

testcase!(
    test_overload_default_does_not_match_second_signature,
    r#"
from typing import overload

@overload
def f(x: int, y: None = ...) -> str: ...

# False negative: an `f()` call (no args) matches this overload, but `y`'s default of `None` is
# inconsistent with its type of `int` in the signature. We allow this in order to avoid a false
# positive in test_overload_default_matches_one_signature.
@overload
def f(x: int = ..., y: int = ...) -> int: ...

def f(x: int = 0, y: int | None = None) -> str | int: ...
"#,
);

// See `dataclasses_transform_field.py` in the conformance test suite.
// This pattern is used to indicate that the value of one parameter is implicitly specified by
// another, which is useful for expressing dataclass transforms.
testcase!(
    test_overload_default_do_not_check_non_ellipsis,
    r#"
from typing import Literal, overload

@overload
def f(x: int, y: Literal[True] = True): ...
@overload
def f(x: None, y: Literal[False] = False): ...
def f(x: int | None, y: bool = False): ...
    "#,
);

testcase!(
    test_overload_missing_implementation,
    r#"
from typing import overload, assert_type

@overload
def f(x: int) -> int: ... # E: Overloaded function must have an implementation
@overload
def f(x: str) -> str: ...

# still behaves like an overload
assert_type(f(0), int)
assert_type(f(""), str)
"#,
);

testcase!(
    test_overload_static_config,
    r#"
from typing import overload, assert_type
import sys

@overload
def f(x: int) -> int: ... # E: Overloaded function must have an implementation

if sys.version_info >= (3, 11):
    @overload
    def f(x: str) -> str: ...
else:
    @overload
    def f(x: int, int) -> bool: ...

if sys.version_info >= (3, 12):
    @overload
    def f() -> None: ...

assert_type(f(0), int)
assert_type(f(""), str)
assert_type(f(), None)
f(0, 0) # E: No matching overload found
"#,
);

testcase!(
    test_only_one_overload,
    r#"
from typing import overload, Protocol

@overload
def f(x: int) -> int: ...  # E: Overloaded function needs at least two @overload declarations
def f(x: int) -> int:
    return x

@overload
def g(x: int) -> int: ...  # E: Overloaded function must have an implementation  # E: Overloaded function needs at least two @overload declarations

class P(Protocol):
    @overload
    def m(x: int) -> int: ...  # E: Overloaded function needs at least two @overload declarations
"#,
);

testcase!(
    test_overload_ignore,
    r#"
from typing import Never, overload, assert_type

@overload
def f(x: int) -> int: ...
@overload
def f(x: str) -> str: ...
def f(x: int | str) -> int | str:
    return x

x = f("foo") # type: ignore
# intentionally blank: make sure we don't ignore the assert_type below
assert_type(x, str)
"#,
);

testcase!(
    test_typeguard,
    r#"
from typing import assert_type, overload, TypeGuard

class Animal: ...
class Mammal(Animal): ...
class Cat(Mammal): ...
class Bird(Animal): ...
class Robin(Bird): ...

@overload
def f(x: Mammal) -> TypeGuard[Cat]: ...
@overload
def f(x: Bird) -> TypeGuard[Robin]: ...
def f(x: Animal) -> bool: ...

class A:
    @overload
    def f(self, x: Mammal) -> TypeGuard[Cat]: ...
    @overload
    def f(self, x: Bird) -> TypeGuard[Robin]: ...
    def f(self, x: Animal) -> bool: ...

def g(meow: Mammal, chirp: Bird):
    if f(meow):
        assert_type(meow, Cat)
    if A().f(chirp):
        assert_type(chirp, Robin)
    "#,
);

testcase!(
    test_classmethod,
    r#"
from typing import assert_type, overload
class A:
    @overload
    @classmethod
    def f(cls, x: int) -> int: ...

    @overload
    @classmethod
    def f(cls, x: str) -> str: ...

    @classmethod
    def f(cls, x: int | str) -> int | str:
        return x

assert_type(A().f(1), int)
    "#,
);

testcase!(
    test_invalid_decoration,
    r#"
from typing import overload

def decorate(f) -> float:
    return 0

@overload
def f(x: str) -> str: ...

@decorate
@overload
def f(x: int) -> int: ...  # E: `f` has type `float` after decorator application, which is not callable

def f(x: str | int) -> str | int:
    return x
    "#,
);

testcase!(
    test_decoration,
    r#"
from typing import Callable, assert_type, overload

def decorate(f) -> Callable[[int], int]:
    return lambda x: x

@overload
@decorate
def f(x: bytes) -> bytes: ...

@overload
def f(x: str) -> str: ...

def f(x: object) -> object:
    return x

assert_type(f(0), int)
f(b"")  # E: No matching overload found for function `f`
    "#,
);

testcase!(
    test_overload_assignable_to_overloaded_callback_protocol,
    r#"
from typing import Protocol, overload

class Decorator(Protocol):
    @overload
    def __call__(self, fn: int) -> int: ...
    @overload
    def __call__(self, fn: str) -> str: ...

def good() -> Decorator:
    @overload
    def decorator(fn: int) -> int: ...
    @overload
    def decorator(fn: str) -> str: ...
    def decorator(fn: int | str) -> int | str:
        return fn
    return decorator

def bad() -> Decorator:
    @overload
    def decorator(fn: int) -> int: ...
    @overload
    def decorator(fn: bytes) -> bytes: ...
    def decorator(fn: int | bytes) -> int | bytes:
        return fn
    return decorator  # E: not assignable

def takes(p: Decorator) -> None: ...

def use_good() -> None:
    @overload
    def decorator(fn: int) -> int: ...
    @overload
    def decorator(fn: str) -> str: ...
    def decorator(fn: int | str) -> int | str:
        return fn
    takes(decorator)

def use_bad() -> None:
    @overload
    def decorator(fn: int) -> int: ...
    @overload
    def decorator(fn: bytes) -> bytes: ...
    def decorator(fn: int | bytes) -> int | bytes:
        return fn
    takes(decorator)  # E: not assignable
    "#,
);

testcase!(
    test_overload_assignable_to_callable_union,
    r#"
from typing import Callable, overload

@overload
def foo(x: int) -> str: ...
@overload
def foo(x: str) -> str: ...
def foo(x: int | str) -> str:
    return str(x)

bar: Callable[[int | str], str] = foo
baz: Callable[[int | str | bytes], str] = foo  # E: not assignable
    "#,
);

testcase!(
    test_overload_assignable_to_callable_union_multi_param,
    r#"
from typing import Callable, overload

@overload
def foo(x: int, y: bytes) -> int: ...
@overload
def foo(x: int, y: str) -> int: ...
def foo(x: int, y: bytes | str) -> int:
    return 0

bar: Callable[[int, bytes | str], int] = foo
    "#,
);

testcase!(
    test_overload_assignable_to_callable_return_supertype,
    r#"
from typing import Callable, overload

@overload
def foo(x: int) -> bool: ...
@overload
def foo(x: str) -> bool: ...
def foo(x: int | str) -> bool:
    return False

bar: Callable[[int | str], int] = foo
baz: Callable[[int | str], str] = foo  # E: not assignable
    "#,
);

testcase!(
    test_overload_assignable_to_callable_return_union,
    r#"
from typing import Callable, overload

@overload
def foo(x: int) -> int: ...
@overload
def foo(x: str) -> str: ...
def foo(x: int | str) -> int | str:
    return x

bar: Callable[[int | str], int | str] = foo
baz: Callable[[int | str], int | str | bytes] = foo
qux: Callable[[int | str], int] = foo  # E: not assignable
    "#,
);

testcase!(
    test_final_decoration_on_top_level_function,
    r#"
from typing import assert_type, final, overload

@overload
def f(x: int) -> int: ...
@overload
def f(x: str) -> str: ...
@final  # E: `@final` can only be used on methods
def f(x: int | str) -> int | str:
    return x

assert_type(f(0), int)
    "#,
);

testcase!(
    test_overload_inconsistent_override_final,
    r#"
from typing import overload, override, Any, final

class Base:
    def f(x: Any) -> Any: pass
    def f2(x: Any) -> Any: pass

class C(Base):
    # OK
    @override
    @overload
    def f(x: int) -> int: ...  # E: Overloaded function must have an implementation
    @overload
    def f(x: str) -> str: ...

    # not on the first overload
    @overload
    def f2(x: int) -> int: ...  # E: Overloaded function must have an implementation
    @overload
    @override
    def f2(x: str) -> str: ...  # E: `@override` should be applied to the first overload only.

    # OK
    @overload
    def f3(x: int) -> int: ...
    @overload
    def f3(x: str) -> str: ...
    @final
    def f3(x: int | str):
        return x

    # not on the implementation
    @final
    @overload
    def f3(x: int) -> int: ...  # E: `@final` should only be applied to the implementation of an overloaded function
    @overload
    def f3(x: str) -> str: ...
    def f3(x: int | str):
        return x
    "#,
);

testcase!(
    test_overload_inconsistent_staticmethod_classmethod,
    r#"
from typing import overload

class C:
    # missing from an overload
    @overload
    def f(x: int) -> int: ...  # E: Overloaded function must have an implementation  # E: If `@staticmethod` is present on one overload, all overloads must have that decorator
    @staticmethod
    @overload
    def f(x: str) -> str: ...

    # OK
    @staticmethod
    @overload
    def f2(x: int) -> int: ...  # E: Overloaded function must have an implementation
    @staticmethod
    @overload
    def f2(x: str) -> str: ...

    # OK
    @classmethod
    @overload
    def f3(x: int) -> int: ...
    @classmethod
    @overload
    def f3(x: str) -> str: ...
    @classmethod
    def f3(x: int | str):  # E: `f3` method cls type `int | str` is not a valid `type[...]` annotation
        return x

    # missing from implementation
    @classmethod
    @overload
    def f4(x: int) -> int: ...
    @classmethod
    @overload
    def f4(x: str) -> str: ...
    def f4(x: int | str):  # E: If `@classmethod` is present on any overload or the implementation, it should be on every overload and the implementation
        return x

    # missing from an overload
    @classmethod
    @overload
    def f5(x: int) -> int: ...
    @overload
    def f5(x: str) -> str: ...  # E: If `@classmethod` is present on any overload or the implementation, it should be on every overload and the implementation
    @classmethod
    def f5(x: int | str):  # E: `f5` method cls type `int | str` is not a valid `type[...]` annotation
        return x
    "#,
);

testcase!(
    test_defaultdict_constructor_overload_1,
    r#"
from collections import defaultdict
from typing import DefaultDict
x: DefaultDict[int, list[int]] = defaultdict(list)
    "#,
);

testcase!(
    test_defaultdict_constructor_overload_2,
    r#"
from collections import defaultdict
x: dict[int, int] = defaultdict(int)
    "#,
);

testcase!(
    test_defaultdict_constructor_overload_3,
    r#"
import collections
std_aggs: dict[int, tuple[list[str], list[str]]] = collections.defaultdict(
    lambda: ([], [])
)
std_aggs[0][1].append('foo')
    "#,
);

testcase!(
    test_constructor_overload_with_hint,
    r#"
from typing import Callable, overload
class defaulty[K, V]:
    @overload
    def __init__(self: "defaulty[str, V]", **kwargs: V) -> None: ... # E: `__init__` method self type cannot reference class type parameter `V`
    @overload
    def __init__(self, default_factory: Callable[[], V] | None, /) -> None: ...
    def __init__(self, *args, **kwargs) -> None:
        return None
badge: defaulty[bool, list[str]] = defaulty(list)
    "#,
);

testcase!(
    test_pass_generic_class_to_overload,
    r#"
from typing import Iterable, Iterator, Literal, overload, Self
from _typeshed import SupportsAdd

@overload
def f(x: Iterable[Literal[1]]) -> None: ...
@overload
def f(x: Iterable[SupportsAdd]) -> None: ...
def f(x) -> None: ...

class C[T](Iterable[T]):
    def __new__(cls, x: T) -> Self: ...
    def __iter__(self) -> Iterator[T]: ...

def g(x: int):
    f(C(x))
    "#,
);

testcase!(
    test_overload_type_form_inference,
    r#"
from typing import assert_type, overload

class C: ...

@overload
def foo[T](x: type[T]) -> T: ...  # E: Overloaded function must have an implementation
@overload
def foo(x: int) -> int: ...

def bar[T](x: type[T]) -> T: ...

assert_type(foo(C), C)
assert_type(bar(C), C)
    "#,
);

testcase!(
    test_overload_exponential,
    r#"
# This used to take an exponential amount of time to type check

from typing import overload, Any
class X: ...

@overload
def f(a: int) -> X: ...
@overload
def f(a: str) -> X: ...
def f(a: Any) -> X: return X()

def exponential() -> Any:
    f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(f(X())))))))))))))))))))))))) # E: # E: # E: # E: # E: # E: # E: # E: # E: # E: # E: # E:
"#,
);

testcase!(
    test_implementation_with_overload,
    r#"
from typing import overload

@overload
def f(x: int) -> int: ...

@overload
def f(x: str) -> str: ...

@overload
def f(x: int | str) -> int | str: # E: @overload decorator should not be used on function implementation  # E: `@overload` bodies should not contain executable logic
    return x
    "#,
);

testcase!(
    test_implementation_before_overload,
    r#"
from typing import overload

def f(x: int | str) -> int | str: # E: @overload declarations must come before function implementation
    return x

@overload
def f(x: int) -> int: ...

@overload
def f(x: str) -> str: ...
    "#,
);

testcase!(
    test_overload_with_docstring,
    r#"
from typing import overload, Any

@overload
def foo(a: int) -> int: ...
@overload
def foo(a: str) -> str:
    """Docstring"""
def foo(*args, **kwargs) -> Any:
    pass
    "#,
);

testcase!(
    test_overload_with_docstring2,
    r#"
from typing import overload, Any

@overload
def foo(a: int) -> int: ...
@overload
def foo(a: str) -> str:  # E: `@overload` bodies should not contain executable logic
    """Docstring"""
    return 123             # E: Returned type `Literal[123]` is not assignable to declared return type `str`
def foo(*args, **kwargs) -> Any:
    pass
    "#,
);

testcase!(
    test_overload_with_docstring3,
    r#"
def foo() -> int: # E: Function declared to return `int` but is missing an explicit `return`
    """hello"""
    "#,
);

testcase!(
    test_return_consistency_explicit_return,
    r#"
from typing import overload

@overload
def f1(x: int) -> int: ...
@overload
def f1(x: str) -> str: ...  # E: Overload return type `str` is not assignable to implementation return type `int`
def f1(x: int | str) -> int:
    return int(x)

@overload
def f2(x: int) -> int: ...
@overload
def f2(x: str) -> str: ...
def f2(x: int | str) -> int | str:
    return x
    "#,
);

testcase!(
    test_return_consistency_inferred_return,
    r#"
from typing import overload

@overload
def f1(a: int) -> int: ...
@overload
def f1(a: str) -> str: ...  # E: Overload return type `str` is not assignable to implementation return type `int`
def f1(a):
    return 1

@overload
def f2(a: int) -> int: ...
@overload
def f2(a: str) -> str: ...
def f2(a):
    return 1 if a else ""
    "#,
);

testcase!(
    test_generic_overloads_are_consistent,
    r#"
from typing import Any, overload

@overload
def f(a: int, b: Any) -> float: ...
@overload
def f[T](a: float, b: T) -> T: ...
def f[T](a: float, b: T) -> T: ...
    "#,
);

testcase!(
    test_overloads_are_consistent_with_generic_impl,
    r#"
from typing import overload

@overload
def f(x: int) -> int: ...
@overload
def f(x: str) -> str: ...
def f[T](x: T) -> T:
    return x
    "#,
);

testcase!(
    test_overloaded_async_iterator_impl,
    r#"
from collections.abc import AsyncIterator
from typing import Literal, assert_type, overload

class Patch:
    pass

class FullState(Patch):
    pass

@overload
def astream(*, diff: Literal[True] = ...) -> AsyncIterator[Patch]: ...
@overload
def astream(*, diff: Literal[False]) -> AsyncIterator[FullState]: ...
async def astream(*, diff: bool = True) -> AsyncIterator[Patch] | AsyncIterator[FullState]:
    if diff:
        yield Patch()
    else:
        yield FullState()

assert_type(astream(), AsyncIterator[Patch])
assert_type(astream(diff=True), AsyncIterator[Patch])
assert_type(astream(diff=False), AsyncIterator[FullState])
    "#,
);

testcase!(
    test_overloaded_async_iterator_coroutine_factory,
    r#"
from collections.abc import AsyncIterator
from types import CoroutineType
from typing import Any, assert_type, overload

async def stream[T](value: T) -> AsyncIterator[T]:
    yield value

async def make_stream[T](value: T) -> AsyncIterator[T]:
    return stream(value)

@overload
async def factory(value: int) -> AsyncIterator[int]: ...
@overload
async def factory(value: str) -> AsyncIterator[str]: ...
def factory(value: int | str) -> Any:
    return make_stream(value)

async def check() -> None:
    result = assert_type(factory(1), CoroutineType[Any, Any, AsyncIterator[int]])
    assert_type(await result, AsyncIterator[int])
    assert_type(await factory("value"), AsyncIterator[str])
    "#,
);

testcase!(
    test_overloaded_async_iterator_explicit_coroutine,
    r#"
from collections.abc import AsyncIterator, Coroutine
from typing import Any, assert_type, overload

async def stream[T](value: T) -> AsyncIterator[T]:
    yield value

async def make_stream[T](value: T) -> AsyncIterator[T]:
    return stream(value)

@overload
def factory(value: int) -> Coroutine[Any, Any, AsyncIterator[int]]: ...
@overload
def factory(value: str) -> Coroutine[Any, Any, AsyncIterator[str]]: ...
def factory(value: int | str) -> Any:
    return make_stream(value)

async def check() -> None:
    result = assert_type(factory(1), Coroutine[Any, Any, AsyncIterator[int]])
    assert_type(await result, AsyncIterator[int])
    assert_type(await factory("value"), AsyncIterator[str])
    "#,
);

testcase!(
    test_overloaded_async_iterator_inconsistent_impl,
    r#"
from collections.abc import AsyncIterator
from types import CoroutineType
from typing import Any, Protocol, assert_type, overload

class StreamFactory(Protocol):
    @overload
    async def stream(self, value: int) -> AsyncIterator[int]: ...
    @overload
    async def stream(self, value: str) -> AsyncIterator[str]: ...

@overload
async def stream(value: int) -> AsyncIterator[int]: ...  # E: is not assignable to implementation return type
@overload
async def stream(value: str) -> AsyncIterator[str]: ...  # E: is not assignable to implementation return type
async def stream(value: int | str) -> AsyncIterator[int | str]:
    yield value

async def check(factory: StreamFactory) -> None:
    result = assert_type(stream(1), CoroutineType[Any, Any, AsyncIterator[int]])
    assert_type(await result, AsyncIterator[int])
    assert_type(await stream("value"), AsyncIterator[str])
    result_from_protocol = assert_type(factory.stream(1), CoroutineType[Any, Any, AsyncIterator[int]])
    assert_type(await result_from_protocol, AsyncIterator[int])
    assert_type(await factory.stream("value"), AsyncIterator[str])
    "#,
);

testcase!(
    test_param_consistency,
    r#"
from typing import overload

@overload
def f(x: int) -> int: ...
@overload
def f(x: str) -> int: ...  # E: Implementation signature `(x: int) -> int` does not accept all arguments that overload signature `(x: str) -> int` accepts
def f(x: int) -> int:
    return x
    "#,
);

testcase!(
    test_typevar_bound_consistency,
    r#"
from typing import overload

@overload
def f[T: str](x: T) -> T: ...  # E: `str` is not assignable to upper bound `bytes` of type variable `T`
@overload
def f[T: bytes](x: T) -> T: ...
def f[T: bytes](x: T) -> T:
    return x
    "#,
);

testcase!(
    test_generic_implementation_multiple_typevars,
    r#"
from typing import overload

@overload
def f(x: int, y: str) -> tuple[str, int]: ...
@overload
def f(x: bool, y: float) -> tuple[float, bool]: ...
def f[T1, T2](x: T1, y: T2) -> tuple[T2, T1]:
    return (y, x)

@overload
def g(x: int, y: str) -> tuple[str, int]: ...  # E: `tuple[str, int]` is not assignable to implementation return type `tuple[int, str]`
@overload
def g(x: bool, y: float) -> tuple[float, bool]: ...  # E: `tuple[float, bool]` is not assignable to implementation return type `tuple[bool, float]`
def g[T1, T2](x: T1, y: T2) -> tuple[T1, T2]:
    return (x, y)
    "#,
);

testcase!(
    test_generic_overload_nongeneric_impl,
    r#"
from typing import Any, overload

@overload
def f[T](x: T, y=None) -> T: ...  # E: does not accept all arguments  # E: not assignable to implementation return type
@overload
def f(x, y) -> Any: ...
def f(x: int, y=None) -> int:
    return x

@overload
def g[T: int](x: T, y=None) -> T: ...
@overload
def g(x, y) -> Any: ...
def g(x: int, y=None) -> int:
    return x
    "#,
);

testcase!(
    test_overload_typeddict_errors,
    r#"
from typing import Any, TypedDict, overload, assert_type

class TD(TypedDict):
    x: int

@overload
def foo(d: TD) -> None: ...
@overload
def foo(d: int) -> None: ...
def foo(d: TD | int) -> None: ...

assert_type(foo({ "x": "foo" }), Any) # E: No matching overload found for function `foo`
    "#,
);

testcase!(
    test_generic_impl_input_inconsistent,
    r#"
from typing import overload, TypeVar
T = TypeVar("T")
S = TypeVar("S")

# The implementation signature is intentionally inconsistent with this overload signature
# (`exception` is kw-only in the implementation) so that we can test how legacy TypeVars are
# printed in the error message.
@overload
def catch(exception: T) -> T: ...  # E: Implementation signature `(f: S | None = None, *, exception: T) -> S | T` does not accept all arguments that overload signature `(exception: T) -> T` accepts

@overload
def catch(f: S, *, exception: T) -> S | T: ...

def catch(f: S | None = None, *, exception: T) -> S | T: ...
    "#,
);

testcase!(
    test_abstract,
    r#"
from abc import ABC, abstractmethod
from typing import Literal, overload

class Derp(ABC):
    @overload
    @abstractmethod
    def f(self, m: Literal["x"] = "x") -> int: ...
    @overload
    @abstractmethod
    def f(self, m: str) -> str: ...
    @abstractmethod
    def f(self, m: str = "x") -> int | str: ...

def test(x: Derp, m: Literal["y"] = "y") -> str:
    return x.f(m)
    "#,
);

testcase!(
    test_expand_union,
    r#"
from typing import assert_type, overload
@overload
def f(x: int) -> int: ...
@overload
def f(x: str) -> str: ...
def f(x: int | str) -> int | str:
    return x

def g(x: int | str):
    y = f(x)
    assert_type(y, int | str)
    "#,
);

testcase!(
    test_expand_second_arg,
    r#"
from typing import assert_type, overload

@overload
def f(x: int, y: int) -> int: ...
@overload
def f(x: int, y: str) -> str: ...
def f(x: int, y: int | str) -> int | str:
    return y

def g(y: int | str):
    assert_type(f(0, y), int | str)
    "#,
);

testcase!(
    test_expand_twice,
    r#"
from typing import assert_type, overload

@overload
def f(x: int, y: int) -> int: ...
@overload
def f(x: int, y: str) -> int: ...
@overload
def f(x: str, y: int) -> str: ...
@overload
def f(x: str, y: str) -> str: ...
def f(x: int | str, y: int | str) -> int | str:
    return x

def g(x: int | str, y: int | str):
    assert_type(f(x, y), int | str)
    "#,
);

testcase!(
    test_expand_bool,
    r#"
from typing import assert_type, overload, Literal

@overload
def f(x: Literal[True]) -> Literal['True']: ...
@overload
def f(x: Literal[False]) -> Literal['False']: ...
def f(x: bool) -> str:
    return str(x)

def g(x: bool):
    assert_type(f(x), Literal['True', 'False'])
    "#,
);

testcase!(
    test_expand_enum,
    r#"
from enum import Enum
from typing import assert_type, overload, Literal

class E(Enum):
    X = 1
    Y = 2

@overload
def f(x: Literal[E.X]) -> Literal['X']: ...
@overload
def f(x: Literal[E.Y]) -> Literal['Y']: ...
def f(x: E) -> str:
    return x.name

def g(x: E):
    assert_type(f(x), Literal['X', 'Y'])
    "#,
);

testcase!(
    test_do_not_expand_flag_arguments,
    r#"
from enum import Flag, IntFlag
from typing import Literal, assert_type, overload

class BaseFlag(Flag):
    pass

class Bits(BaseFlag):
    A = 1
    B = 2

class IntBits(IntFlag):
    A = 1
    B = 2

@overload
def choose(value: Literal[Bits.A]) -> Literal["A"]: ...
@overload
def choose(value: Literal[Bits.B]) -> Literal["B"]: ...
def choose(value: Bits) -> str:
    return value.name or ""

@overload
def choose_int(value: Literal[IntBits.A]) -> Literal["A"]: ...
@overload
def choose_int(value: Literal[IntBits.B]) -> Literal["B"]: ...
def choose_int(value: IntBits) -> str:
    return value.name or ""

def check(value: Bits, int_value: IntBits) -> None:
    choose(value)  # E: No matching overload found for function `choose`
    choose_int(int_value)  # E: No matching overload found for function `choose_int`

def check_members(value: Literal[Bits.A, Bits.B], int_value: Literal[IntBits.A, IntBits.B]) -> None:
    assert_type(choose(value), Literal["A", "B"])
    assert_type(choose_int(int_value), Literal["A", "B"])
"#,
);

testcase!(
    test_expand_one_member_enum,
    r#"
from enum import Enum
from typing import assert_type, overload, Literal

class E(Enum):
    X = 1

@overload
def f(x: Literal[E.X]) -> Literal['X']: ...
@overload
def f(x: str) -> str: ...
def f(x: E | str) -> str:
    return str(x)

def g(x: E):
    assert_type(f(x), Literal['X'])
    "#,
);

testcase!(
    test_expand_type_union,
    r#"
from typing import assert_type, overload

class A: ...
class B: ...

@overload
def f(x: type[A]) -> A: ...
@overload
def f(x: type[B]) -> B: ...
def f(x: type[A | B]) -> A | B:
    return x()

def g(x: type[A | B]):
    assert_type(f(x), A | B)
    "#,
);

testcase!(
    test_expand_tuple,
    r#"
from typing import assert_type, overload, Literal

@overload
def f(x: tuple[int, Literal[True]]) -> str: ...
@overload
def f(x: tuple[int, Literal[False]]) -> int: ...
def f(x: tuple[int, bool]) -> int | str:
    return str(x[0]) if x[1] else x[0]

def g(x: tuple[int, bool]):
    assert_type(f(x), str | int)
    "#,
);

testcase!(
    test_expand_refines_generic_match_dropping_never,
    TestEnv::new().enable_legacy_overload_expansion(),
    r#"
from typing import assert_type, overload, NoReturn, TypeVar
T = TypeVar("T")

@overload
def not_none(x: None) -> NoReturn: ...
@overload
def not_none(x: T) -> T: ...
def not_none(x: T | None) -> T:
    raise NotImplementedError

def g(x: int | None):
    assert_type(not_none(x), int)
    "#,
);

testcase!(
    test_no_refine_matched_overload_by_default,
    r#"
from typing import assert_type, overload, NoReturn, TypeVar
T = TypeVar("T")

@overload
def not_none(x: None) -> NoReturn: ...
@overload
def not_none(x: T) -> T: ...
def not_none(x: T | None) -> T:
    raise NotImplementedError

def g(x: int | None):
    assert_type(not_none(x), int | None)
    "#,
);

testcase!(
    test_expand_refines_when_unrelated_arg_expands_first,
    TestEnv::new().enable_legacy_overload_expansion(),
    r#"
from typing import assert_type, Never, overload, TypeVar
T = TypeVar("T")
@overload
def f(x: object, y: None) -> Never: ...
@overload
def f(x: object, y: T) -> T: ...
def f(x: object, y: T | None) -> T:
    if y is None:
        raise AssertionError
    return y
def test(x: int | str, y: int | None) -> None:
    # `x` expands first without dropping an arm; refinement must keep going to `y`.
    assert_type(f(x, y), int)
    "#,
);

testcase!(
    test_expand_refine_only_does_not_broaden,
    TestEnv::new().enable_legacy_overload_expansion(),
    r#"
from typing import assert_type, overload

@overload
def f(x: int) -> bytes: ...
@overload
def f(x: object) -> str: ...
def f(x: object) -> bytes | str:
    raise NotImplementedError

def g(x: int | str):
    assert_type(f(x), str)
    "#,
);

testcase!(
    test_expand_no_refine_without_uninhabited_arm,
    TestEnv::new().enable_legacy_overload_expansion(),
    r#"
from typing import assert_type

def f(a: list[int] | list[str], b: list[bytes]):
    assert_type(zip(a, b), zip[tuple[int | str, bytes]])
    "#,
);

testcase!(
    test_wrong_arity,
    r#"
from typing import overload

@overload
def f(x: int) -> int: ...
@overload
def f(x: int, y: int) -> int: ...
def f(x: int, y: int = 0) -> int:
    return x + y

f(0, 1, 2)  # E: (x: int, y: int) -> int [closest match]\n  Expected at most 2 arguments, got 3
    "#,
);

testcase!(
    test_wrong_method_arity,
    r#"
from typing import overload

class A:
    @overload
    def f(self, x: int, y: str = ..., /, *, z: float = ...) -> int: ...
    @overload
    def f(self, x: str, y: int = ..., /, *, z: float = ...) -> str: ...
    def f(self, x: int | str, y: int | str = "", /, *, z: float = 0.0) -> int | str: ...

A().f()  # E: Expected at least 1 argument, got 0
A().f(0, "1", 0.0)  # E: Expected at most 2 positional arguments, got 3
A().f(0, y="1", z=0.0)  # E: Expected at most 1 keyword argument, got 2
    "#,
);

testcase!(
    test_unpack_nothing,
    r#"
from typing import assert_type, overload

@overload
def f(x: int, y: int) -> int: ...
@overload
def f(x: str) -> str: ...
@overload
def f(x: float) -> float: ...
def f(x, y=0) -> int | str | float: ...

assert_type(f("", *()), str)
assert_type(f(0.0, **{}), float)
    "#,
);

testcase!(
    test_unpack_required,
    r#"
from typing import assert_type, overload

@overload
def f(x: str, /) -> str: ...
@overload
def f(x: int, y: int, /) -> int: ...
def f(x, y=0) -> str | int: ...

def g(*args: int):
    assert_type(f(0, *args), int)
    "#,
);

testcase!(
    test_select_using_args,
    r#"
from typing import assert_type, overload

@overload
def f(x: int) -> int: ...
@overload
def f(x: int, *args: int) -> str: ...
def f(x: int, *args: int) -> int | str: ...

def g(x: int, y: tuple[()], z: tuple[int, ...]):
    assert_type(f(x, *y), int)
    assert_type(f(x, *z), str)
    "#,
);

testcase!(
    test_select_using_kwargs,
    r#"
from typing import assert_type, overload, TypedDict

@overload
def f(x: int) -> int: ...
@overload
def f(x: int, **kwargs: int) -> str: ...
def f(x: int, **kwargs: int) -> int | str: ...

class Empty(TypedDict):
    pass

def g(x: int, y: Empty, z: dict[str, int]):
    assert_type(f(x, **y), int)
    assert_type(f(x, **z), str)
    "#,
);

testcase!(
    test_materialization_eliminates_overload,
    r#"
from typing import Any, assert_type, overload

@overload
def f(x: list[Any]) -> int: ...
@overload
def f(x: list[str]) -> str: ...
def f(x: list[Any]) -> int | str: ...

def g(x: list[Any]):
    # Because all materializations of `list[Any]` (the argument) are assignable to `list[Any]` (the
    # type of parameter `x` in the first overload), we can eliminate the second overload, leaving
    # us with the first overload with return type `int`.
    assert_type(f(x), int)
    "#,
);

testcase!(
    test_materialization_does_not_eliminate_overload,
    r#"
from typing import Any, assert_type, overload

@overload
def f(x: list[int]) -> int: ...
@overload
def f(x: list[str]) -> str: ...
def f(x: Any) -> int | str: ...

def g(x: list[Any]):
    # There's no overload for which all materializations of `list[Any]` are assignable to the
    # parameter type, so we keep all overloads. Their return types are not equivalent, so we fall
    # back to `Any`.
    assert_type(f(x), Any)

    "#,
);

testcase!(
    test_callable_param_materialization,
    r#"
from typing import Any, assert_type, Callable, Never, overload

@overload
def f1(x: Callable[[int], None]) -> int: ...
@overload
def f1(x: Callable[[str], None]) -> str: ...
def f1(x: Any) -> int | str: ...

@overload
def f2(x: Callable[[Any], None]) -> int: ...
@overload
def f2(x: Callable[[str], None]) -> str: ...
def f2(x: Any) -> int | str: ...

@overload
def f3(x: Callable[[Never], None]) -> int: ...
@overload
def f3(x: Callable[[str], None]) -> str: ...
def f3(x: Any) -> int | str: ...

def g(x: Callable[[Any], None]):
    assert_type(f1(x), Any)
    assert_type(f2(x), int)
    assert_type(f3(x), int)
    "#,
);

testcase!(
    test_callable_ellipsis_materialization,
    r#"
from typing import Any, assert_type, Callable, overload, Protocol

class EverythingCallback(Protocol):
    def __call__(self, *args, **kwargs) -> None: ...

@overload
def f1(x: EverythingCallback) -> int: ...
@overload
def f1(x: Callable[[], None]) -> str: ...
def f1(x: Any) -> int | str: ...

@overload
def f2(x: Callable[[EverythingCallback], None]) -> int: ...
@overload
def f2(x: Callable[[Callable[[], None]], None]) -> str: ...
def f2(x: Any) -> int | str: ...

@overload
def f3(x: Callable[..., None]) -> int: ...
@overload
def f3(x: Callable[[], None]) -> str: ...
def f3(x: Any) -> int | str: ...

def g(x: Callable[..., None], y: Callable[[Callable[..., None]], None]):
    assert_type(f1(x), int)
    assert_type(f2(y), int)
    assert_type(f3(x), int)
    "#,
);

testcase!(
    test_list_vs_sequence_materialization,
    r#"
from typing import Any, assert_type, overload, Sequence

@overload
def f1(x: list[object]) -> int: ...
@overload
def f1(x: list[Any]) -> str: ...
def f1(x: Any) -> int | str: ...

@overload
def f2(x: Sequence[object]) -> int: ...
@overload
def f2(x: Sequence[Any]) -> str: ...
def f2(x: Any) -> int | str: ...

def g(x: list[Any]):
    assert_type(f1(x), Any)
    assert_type(f2(x), int)
    "#,
);

testcase!(
    test_tuple_materialization,
    r#"
from typing import Any, assert_type, overload

@overload
def f1(x: tuple[Any, ...]) -> int: ...
@overload
def f1(x: tuple[()]) -> str: ...
def f1(x: Any) -> int | str: ...

@overload
def f2(x: tuple[int, ...]) -> int: ...
@overload
def f2(x: tuple[str, ...]) -> str: ...
def f2(x: Any) -> int | str: ...

def g(x: tuple[Any, ...]):
    assert_type(f1(x), int)
    assert_type(f2(x), Any)
    "#,
);

testcase!(
    test_materialization_respects_type_parameter_bound,
    r#"
from typing import Any, Generic, TypeVar, assert_type, overload

T = TypeVar("T", bound=tuple[int, ...])

class A(Generic[T]): ...

@overload
def f(x: A[T]) -> A[T]: ...
@overload
def f(x: object) -> None: ...
def f(x: object) -> Any: ...

def g(x1: A[Any], x2: A[tuple[Any, ...]]):
    assert_type(f(x1), A[Any])
    assert_type(f(x2), A[tuple[Any, ...]])
    "#,
);

testcase!(
    test_abstractmethod_does_not_need_implementation,
    r#"
from typing import overload
from abc import ABC, abstractmethod

class A(ABC):
    @overload
    @abstractmethod
    def f(self, x: int) -> int: ...
    @overload
    @abstractmethod
    def f(self, x: str) -> str: ...

class B(ABC):
    @abstractmethod
    @overload
    def f(self, x: int) -> int: ...
    @abstractmethod
    @overload
    def f(self, x: str) -> str: ...
    "#,
);

testcase!(
    test_overload_error_shows_argument_types,
    r#"
from typing import overload

@overload
def f(x: int) -> int: ...
@overload
def f(x: str) -> str: ...
def f(x): return x

# Test with wrong type - should show argument type in error
f(3.14)  # E: No matching overload found for function `f` called with arguments: (float)

# Test with keyword argument
f(x=3.14)  # E: No matching overload found for function `f` called with arguments: (x=float)

# Test with multiple arguments (Pyrefly infers literal types for constants)
@overload
def g(x: int, y: int) -> int: ...
@overload
def g(x: str, y: str) -> str: ...
def g(x, y): return x

g(1, "hello")  # E: No matching overload found for function `g` called with arguments: (Literal[1], Literal['hello'])
g(x=1, y="hello")  # E: No matching overload found for function `g` called with arguments: (x=Literal[1], y=Literal['hello'])
    "#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/5074
testcase!(
    test_overload_error_shows_lambda_argument_types,
    r#"
from typing import Callable, overload

class Key:
    # Returning `object` keeps `Key` from satisfying `SupportsRichComparison`.
    def __lt__(self, other: object) -> object:
        return object()

def sort_values(values: list[Key]) -> None:
    values.sort(key=lambda value: value)  # E: No matching overload found for function `list.sort` called with arguments: (key=(value: Key) -> Key)

class C:
    @overload
    def m(self, callback: Callable[[int], int], y: int) -> None: ...
    @overload
    def m(self, callback: Callable[[str], str], y: str) -> None: ...
    def m(self, callback, y): ...

# The lambda returns `None`, so like the one above it fails its check against the closest overload.
C().m(lambda v: None, 1.5)  # E: No matching overload found for function `C.m` called with arguments: ((v: int) -> None, float)

@overload
def va(*args: Callable[[int], int]) -> None: ...
@overload
def va(*args: Callable[[str], str]) -> None: ...
def va(*args): ...

va(lambda v: None)  # E: No matching overload found for function `va` called with arguments: ((v: int) -> None)
    "#,
);

testcase!(
    test_overload_error_shows_call_error,
    r#"
from typing import overload

@overload
def f(x: int) -> int: ...
@overload
def f(x: str) -> str: ...
def f(x): return x

f(3.14)  # E: `float` is not assignable to parameter `x` with type `int`
    "#,
);

// Regression test for https://github.com/facebook/pyrefly/issues/5217
testcase!(
    test_overload_error_bad_self_argument,
    r#"
from typing import assert_type, overload

class A:
    @overload
    def meth(self, a: int) -> int: ...
    @overload
    def meth(self, a: str) -> str: ...
    def meth(self, a: int | str) -> int | str: ...

class B:
    meth = A.meth

class C[T]:
    @overload
    def f(self: "C[int]", x: int) -> int: ...
    @overload
    def f(self: "C[str]", x: str) -> str: ...
    def f(self, x: int | str) -> int | str: ...

def test(b: B, c: C[str], d: C[bytes]):
    # No overload accepts `b`, so it is reported once, and the arguments are still matched.
    assert_type(b.meth(1), int)  # E: Argument `B` is not assignable to parameter `self` with type `A` in function `A.meth`
    b.meth(1.5)  # E: Argument `B` is not assignable to parameter `self`  # E: No matching overload found for function `A.meth` called with arguments: (float)
    # Only the overload whose `self` accepts `c` is matched.
    c.f(1)  # E: Argument `Literal[1]` is not assignable to parameter `x` with type `str`
    d.f(1)  # E: Argument `C[bytes]` is not assignable to parameter `self` with type `C[int]`
    "#,
);

testcase!(
    test_varargs_materialization,
    r#"
from typing import Any, assert_type, overload

@overload
def f1(*args: int) -> int: ...
@overload
def f1(*args: str) -> str: ...
def f1(*args) -> int | str: ...

@overload
def f2(*args: Any) -> int: ...
@overload
def f2(*args: str) -> str: ...
def f2(*args) -> int | str: ...

def g(*args):
    # ambiguous whether this matches `f1`'s first or second overload, so fall back to return type Any
    assert_type(f1(*args), Any)
    # this matches `f2`'s first overload via https://typing.python.org/en/latest/spec/overload.html#step-5
    assert_type(f2(*args), int)

def h(args: Any):
    # make sure the entire iterable being `Any` works
    assert_type(f1(*args), Any)
    assert_type(f2(*args), int)
    "#,
);

testcase!(
    test_kwargs_materialization,
    r#"
from typing import Any, assert_type, overload

@overload
def f1(**kwargs: int) -> int: ...
@overload
def f1(**kwargs: str) -> str: ...
def f1(**kwargs) -> int | str: ...

@overload
def f2(**kwargs: Any) -> int: ...
@overload
def f2(**kwargs: str) -> str: ...
def f2(**kwargs) -> int | str: ...

def g(**kwargs):
    # ambiguous whether this matches `f1`'s first or second overload, so fall back to return type Any
    assert_type(f1(**kwargs), Any)
    # this matches `f2`'s first overload via https://typing.python.org/en/latest/spec/overload.html#step-5
    assert_type(f2(**kwargs), int)

def h(kwargs: Any):
    # make sure the entire mapping being `Any` works
    assert_type(f1(**kwargs), Any)
    assert_type(f2(**kwargs), int)
    "#,
);

testcase!(
    test_unsolved_typevar,
    r#"
from typing import overload
class Foo[T]:
    @overload
    def test(self, obj: None, cls: type[T]) -> str: ...
    @overload
    def test(self, obj: T, cls: type[T]) -> int: ...
    def test(self, obj: T | None, cls: type[T]) -> str | int: ...
    "#,
);

testcase!(
    test_literal_selection,
    r#"
import contextlib
import os
from typing import AnyStr, IO, Generator, Literal, assert_type, overload

@overload
@contextlib.contextmanager
def atomic_file(
    dest: str | os.PathLike[str], mode: Literal["wb", "w+b"] = ..., **kwargs
) -> Generator[IO[bytes], None, None]: ...
@overload
@contextlib.contextmanager
def atomic_file(
    dest: str | os.PathLike[str], mode: Literal["w", "w+", "wt", "w+t"], **kwargs
) -> Generator[IO[str], None, None]: ...
@overload
@contextlib.contextmanager
def atomic_file(
    dest: str | os.PathLike[str], mode: str, **kwargs
) -> Generator[IO[AnyStr], None, None]: ...

@contextlib.contextmanager
def atomic_file(
    dest: str | os.PathLike[str], mode: str = "w+b", **kwargs
) -> Generator[IO, None, None]:
    ...

with atomic_file("foo", "w") as f:
    assert_type(f, IO[str])
    "#,
);

testcase!(
    test_literalstring_or_str_overloads,
    r#"
from typing import Any, LiteralString, overload

class PathLike[T]: ...

def normpath[T](path: PathLike[T]) -> T: ...

@overload
def relpath(path: LiteralString) -> LiteralString: ...
@overload
def relpath(path: str) -> str: ...
def relpath(path) -> Any: ...

def f(path: Any, data: Any) -> dict[str, Any]:
    outputs = {}
    relative_normalized_path = relpath(normpath(path))
    outputs[relative_normalized_path] = data
    return outputs
    "#,
);

testcase!(
    test_one_overload_is_typeis,
    r#"
from typing import TypeIs, assert_type, overload

@overload
def f(x: str) -> str: ...
@overload
def f(x: int) -> TypeIs[bool]: ...
def f(x):
    if isinstance(x, str):
        return x
    else:
        return isinstance(x, bool)

def g(x: str, y: int):
    assert_type(f(x), str)
    assert_type(f(y), bool)
    if f(x):
        assert_type(x, str)
    if f(y):
        assert_type(y, bool)
    "#,
);

testcase!(
    test_filter_selects_typeis_overload,
    r#"
import ast
from typing import TypeIs, assert_type

type IsDef = ast.FunctionDef | ast.ClassDef

def is_def(n: object) -> TypeIs[IsDef]:
    return isinstance(n, ast.FunctionDef | ast.ClassDef)

def f(node: ast.ClassDef):
    for child in filter(is_def, node.body):
        assert_type(child, ast.ClassDef | ast.FunctionDef)
    "#,
);

testcase!(
    test_tuple_any_with_tuple_ambigious_overload,
    r#"
from typing import Any, Literal, Never, overload, assert_type

@overload
def ndim(shape: tuple[Never, ...]) -> int: ...
@overload
def ndim(shape: tuple[int]) -> Literal[1]: ...
@overload
def ndim(shape: tuple[int, int]) -> Literal[2]: ...
@overload
def ndim(shape: tuple[int, ...]) -> int: ...
def ndim(shape: tuple[int, ...]) -> int:
    return len(shape)

def demo_gradual(s: tuple[Any, ...]):
    assert_type(ndim(s), Any)

def demo_one(s: tuple[int]):
    assert_type(ndim(s), Literal[1])

def demo_two(s: tuple[int, int]):
    assert_type(ndim(s), Literal[2])

def demo_variadic(s: tuple[int, ...]):
    assert_type(ndim(s), int)
    "#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/2600.
testcase!(
    test_materialization_does_not_leak_into_partial_contained,
    r#"
def f(x: None):
    config = {}
    # Intentionally introduce Error types.
    for k, v in x:  # E: Type `None` is not iterable
        config.setdefault(k, v)
    for k in config:
        if k == "hello":
            pass
    "#,
);

testcase!(
    test_resolve_ambiguous_precise,
    r#"
from typing import Any, overload, assert_type

class A[T]:  # covariant
    def get(self) -> T: ...

@overload
def op(l: A[None], r: A[None]) -> A[None]: ...
@overload
def op(l: A[None], r: A[Any]) -> A[None]: ...
@overload
def op(l: A[Any], r: A[None]) -> A[None]: ...
@overload
def op(l: A[Any], r: A[Any]) -> A[Any]: ...
def op(l, r) -> A[None | Any]: ...

def test(x: A[None], y: A[Any]) -> None:
    assert_type(op(x, x), A[None])
    assert_type(op(x, y), A[None])
    assert_type(op(y, x), A[None])
    assert_type(op(y, y), A[Any])
    "#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/2043
testcase!(
    test_overload_paramspec_unify_with_ellipsis_callable,
    r#"
from collections.abc import Callable
from typing import ParamSpec, TypeVar, overload

P = ParamSpec("P")
R = TypeVar("R")

@overload
def foo(func: Callable[P, R]) -> Callable[P, R]: ...
@overload
def foo() -> None: ...

def foo(func: None | Callable[..., R] = None) -> None | Callable[..., R]:
    return func
    "#,
);

// Even though argument `x` has an unknown type, `f1(x)` and `f2(x)` are not considered ambiguous
// because parameter `x` has the same type in all candidate overloads.
testcase!(
    test_eliminate_non_ambiguous,
    r#"
from typing import assert_type, overload

@overload
def f1(x: str) -> str: ...
@overload
def f1(x: str, *args) -> int: ...
def f1(x, *args) -> str | int: ...

@overload
def f2(x: str) -> str: ...
@overload
def f2(x: str, **kwargs) -> int: ...
def f2(x, **kwargs) -> str | int: ...

def g(x):
    assert_type(f1(x), str)
    assert_type(f2(x), str)
    "#,
);

testcase!(
    test_do_not_eliminate_variadic,
    r#"
from typing import Any, assert_type, overload

@overload
def f(x: str) -> str: ...
@overload
def f(x: str | bytes, *args: int) -> int: ...
def f(x: str | bytes, *args: int) -> str | int:
    return 0

def g(x):
    assert_type(f(x), Any)
    "#,
);

testcase!(
    test_eliminate_overload_using_argument_count_even_with_error,
    r#"
from typing import assert_type, overload

@overload
def f(x: int) -> int: ...
@overload
def f(x: int, y: str) -> str: ...
def f(x, y="") -> int | str: ...

def g(x: int | None):
    # We should report the mismatch between `int` and `int | None` rather than "No matching overload",
    # since we know only the first overload can match based on argument count.
    e = f(x)  # E: `int | None` is not assignable to parameter `x` with type `int`
    # Even though the call failed, we know that the second overload cannot match based on argument
    # count, so we should use the return type from the first overload.
    assert_type(e, int)
    "#,
);

testcase!(
    test_match_overload_using_literal_arg,
    r#"
from typing import Any, assert_type, Literal, overload

@overload
def f(x: int, y: Literal['y']) -> int: ...
@overload
def f(x: int, y: Literal['n']) -> str: ...
@overload
def f(x: int, y: str) -> int | str: ...
def f(x, y) -> int | str: ...

def g(x: Any):
    assert_type(f(x, 'y'), int)
    "#,
);

testcase!(
    test_nested_call_to_generic_overload,
    r#"
from typing import Literal, overload

def check[T](actual: T) -> T: ...

class Kitten: ...
class Puppy: ...

@overload
def read_csv[S](
    filepath_or_buffer: str,
    *,
    iterator: Literal[True],
) -> Puppy: ...
@overload
def read_csv(
    filepath_or_buffer: str,
    *,
    iterator: Literal[False],
) -> Kitten: ...
def read_csv(*args, **kwargs) -> Puppy | Kitten: ...

def test_types_csv(path: str) -> None:
    check(read_csv(path, iterator=False))
    "#,
);

testcase!(
    test_partial_inference_through_overload,
    r#"
from typing import assert_type, overload
x = []
y = "y"
@overload
def f(x: list[int], y: int): ...
@overload
def f(x: list[str], y: str): ...
def f(x, y): ...
f(x, y)
assert_type(x, list[str])
    "#,
);

testcase!(
    test_round_after_narrow,
    r#"
def test(value: int | float | None) -> str:
    if value is None:
        return ''
    value = round(value, 4)
    i = int(value)
    return str(i)
    "#,
);

testcase!(
    test_match_overload_with_unknown_type_from_missing_import,
    r#"
from typing import Any, assert_type, overload, TypeVar, TypeAliasType
from collections.abc import Sequence
import nonexistent as nmod  # type: ignore

T = TypeVar("T")

Opaque = TypeAliasType("Opaque", nmod.Foo[T], type_params=(T,))
MyType = TypeAliasType("MyType", Opaque[T] | Sequence[T], type_params=(T,))

class Inexact: ...
S = TypeVar("S", bound=Inexact)

@overload
def f(a: MyType[S]) -> S: ...
@overload
def f(a: MyType[int]) -> float: ...
def f(a: object) -> object: ...

x: list[int] = []
# This agrees with pyright and ty. (Mypy says `Never`.)
# Because of `Opaque`, we should match the first overload with `S` unsolved.
assert_type(f(x), Any)
    "#,
);

// Regression test for https://github.com/pyrefly-org/pyrefly/issues/3161
testcase!(
    test_overload_unpacked_tuple_varargs,
    r#"
from typing import overload, assert_type

@overload
def f(*args: *tuple[int]) -> int: ...
@overload
def f(*args: *tuple[int, int]) -> tuple[int, int]: ...
def f(*args) -> int | tuple[int, int]:
    return 1

assert_type(f(1), int)
assert_type(f(1, 2), tuple[int, int])
    "#,
);

testcase!(
    test_reject_overload_with_specialization_error,
    r#"
from typing import overload

@overload
def f[T: str](x: T) -> T: ...
@overload
def f(x: int) -> int: ...
def f(x):
    return x

def g(x: float):
    f(x)  # E: No matching overload
    "#,
);

testcase!(
    test_callback_protocol_with_overloads_and_bounded_typevar,
    r#"
from typing import Callable, Protocol, overload

class Base: ...

class HasCall(Protocol):
    @overload
    def __call__[T: Base](self, arg: T) -> T: ...
    @overload
    def __call__(self, arg: float) -> float: ...

def takes(f: Callable[[float], float]) -> None: ...

def repro(p: HasCall):
    takes(p)
    "#,
);

testcase!(
    test_overload_unpack_kwargs_can_bind_named_parameter,
    r#"
from typing import TypedDict, Unpack, overload

class Foo(TypedDict, total=False):
    a: int

@overload
def foo(asdf: int, **kwargs: Unpack[Foo]) -> None: ...
@overload
# E: `Foo` is an open TypedDict, so an undeclared keyword `asdf` can bind to parameter `asdf`,
#    but its value type `object` is not assignable to `int`
def foo(**kwargs: Unpack[Foo]) -> None: ...
def foo(asdf: int = 1, **kwargs: Unpack[Foo]) -> None: ...

class ClosedFoo(TypedDict, total=False, closed=True):
    a: int

@overload
def closed(asdf: int, **kwargs: Unpack[ClosedFoo]) -> None: ...
@overload
def closed(**kwargs: Unpack[ClosedFoo]) -> None: ...
def closed(asdf: int = 1, **kwargs: Unpack[ClosedFoo]) -> None: ...

@overload
def positional(asdf: int, /, **kwargs: Unpack[Foo]) -> None: ...
@overload
def positional(**kwargs: Unpack[Foo]) -> None: ...
def positional(asdf: int = 1, /, **kwargs: Unpack[Foo]) -> None: ...
    "#,
);

testcase!(
    test_extra_items_parameter_binding_with_nested_protocol_mismatch,
    r#"
from typing import Protocol, TypedDict, Unpack, cast, overload

class Payload(Protocol):
    def parse(self) -> int: ...

class Expected(Protocol):
    def payload(self) -> Payload: ...

class Value:
    def payload(self) -> object: ...

class Kwargs(TypedDict, extra_items=Value):
    pass

@overload
def nested(*, token: Expected, **kwargs: Unpack[Kwargs]) -> None: ...
@overload
# E: Protocol `Payload` requires attribute `parse`
def nested(**kwargs: Unpack[Kwargs]) -> None: ...
def nested(*, token: Expected = cast(Expected, None), **kwargs: Unpack[Kwargs]) -> None: ...
    "#,
);

testcase!(
    test_overload_unpack_kwargs_with_explicit_impl_params,
    r#"
from typing import Literal, Protocol, Required, TypedDict, TypeVar, Unpack, overload

class A: ...
class B: ...
class C(Protocol):
    def member(self) -> str: ...

T = TypeVar("T")

class ExcludeC(TypedDict, closed=True, total=False):
    pass_through: bool
    only_a: bool
    only_c: Literal[False]
    include_c: Literal[False] | None

class OnlyC(TypedDict, closed=True, total=False):
    pass_through: bool
    only_a: bool
    only_c: Required[Literal[True]]
    include_c: bool | None

class IncludeC(TypedDict, closed=True, total=False):
    pass_through: bool
    only_a: bool
    only_c: Literal[False]
    include_c: Required[Literal[True]]

class IncludeB(TypedDict, closed=True, total=False):
    pass_through: bool
    only_a: Literal[False]
    only_c: Literal[False]
    include_c: bool | None

class IncludeABC(TypedDict, closed=True, total=False):
    pass_through: bool
    only_a: Literal[False]
    only_c: Literal[False]
    include_c: Required[Literal[True]]

class PassThrough(TypedDict, closed=True, total=False):
    pass_through: Required[Literal[True]]
    only_a: bool
    only_c: bool
    include_c: bool | None

# This typed dict is open, so it may contain unknown keys and is not safe to match
# against an implementation signature without **kwargs
class PassThroughOpen(TypedDict, total=False):
    pass_through: Required[Literal[True]]
    only_a: bool
    only_c: bool
    include_c: bool | None

@overload
def func(obj: A, **kwds: Unpack[ExcludeC]) -> A: ...
@overload
def func(obj: C, **kwds: Unpack[OnlyC]) -> C: ...
@overload
def func(obj: C, **kwds: Unpack[IncludeC]) -> C: ...
@overload
def func(obj: B, **kwds: Unpack[IncludeB]) -> B: ...
@overload
def func(obj: A | C, **kwds: Unpack[IncludeC]) -> A | C: ...
@overload
def func(obj: A | B | C, **kwds: Unpack[IncludeABC]) -> A | B | C: ...
@overload
def func(obj: T, **kwds: Unpack[PassThrough]) -> T: ...
@overload
def func(obj: T, **kwds: Unpack[PassThroughOpen]) -> T: ... # E:
def func(
    obj: A | B | C | T,
    *,
    pass_through: bool = False,
    only_a: bool = False,
    only_c: bool = False,
    include_c: bool | None = None,
) -> A | B | C | T:
    raise NotImplementedError
    "#,
);

testcase!(
    test_overload_error_shows_relevant_signature_part,
    r#"
from typing import overload

@overload
def f(*args: int, **kwargs: str) -> int: ...
@overload
def f(*args: str, **kwargs: int) -> str: ...
def f(*args, **kwargs):
    return args[0]

f(4.2)  # E: (*args: int, ...) -> int [closest match]\n    (*args: str, ...) -> str
f(x=4.2)  # E: (..., **kwargs: str) -> int [closest match]\n    (..., **kwargs: int) -> str

# When any arguments are unpacked, we conservatively fall back to showing full signatures
f(*[4.2])  # E: (*args: int, **kwargs: str) -> int [closest match]\n    (*args: str, **kwargs: int) -> str
f(**{"x": 4.2})  # E: (*args: int, **kwargs: str) -> int [closest match]\n    (*args: str, **kwargs: int) -> str
    "#,
);

testcase!(
    test_overload_error_shows_unpacked_kwargs,
    r#"
from typing import overload, TypedDict, Unpack

class TD(TypedDict):
    y: int

@overload
def f(x: int = ..., **kwargs: Unpack[TD]) -> int: ...
@overload
def f(x: str = ..., **kwargs: Unpack[TD]) -> str: ...
def f(x=0, **kwargs):
    return x

f(y=4.2)  # E: (..., **kwargs: Unpack[TD]) -> int [closest match]\n    (..., **kwargs: Unpack[TD]) -> str
    "#,
);

testcase!(
    test_overload_error_does_not_truncate_on_different_param_names,
    r#"
from typing import overload

@overload
def f(x: int, /) -> int: ...
@overload
def f(y: str, /) -> str: ...
def f(x, /): return x

# Make sure we show 'y' in the second overload even though 'x' was matched in the first overload
f(4.2)  # E: (x: int, /) -> int [closest match]\n    (y: str, /) -> str
    "#,
);

testcase!(
    test_overload_error_truncates_method_signatures,
    r#"
from typing import overload

class A:
    @overload
    def f(self, x: str, y: int = ...) -> str: ...
    @overload
    def f(self, x: int, y: str = ...) -> int: ...
    def f(self, x, y=0): return x

A().f(4.2)  # E: (x: str, ...) -> str [closest match]\n    (x: int, ...) -> int
    "#,
);

testcase!(
    test_overload_error_shows_missing_parameter,
    r#"
from typing import Any, overload

@overload
def f(x: int, y: str = ..., z: float = ...) -> int: ...
@overload
def f(x: str, y: int = ..., z: float = ...) -> str: ...
def f(x, y="", z=0.0): return x

y: Any = ...
f(y=y)  # E: (x: int, y: str = ..., ...) -> int [closest match]\n    (x: str, y: int = ..., ...) -> str
    "#,
);

testcase!(
    test_overload_closest_match_keeps_nested_details,
    r#"
from enum import StrEnum
from typing import overload

class T(StrEnum):
    A = "a"

@overload
def f(t: T) -> int: ...
@overload
def f(t: bytes) -> str: ...
def f(t: T | bytes) -> int | str:
    raise NotImplementedError

# E: Argument `Literal['a']` is not assignable to parameter `t` with type `T`
#    in function `f`\n    Did you mean `T.A`?
f("a")
    "#,
);

testcase!(
    test_arg_error_isolation,
    r#"
from typing import Callable, Literal, assert_type, overload
@overload
def f(tag: Literal[1], xs: list[Callable[[int], str]]) -> int: ...
@overload
def f(tag: Literal[2], xs: list[Callable[[str], str]]) -> str: ...
def f(tag: Literal[1, 2], xs: list[Callable[..., str]]) -> int | str:
    return 0 if tag == 1 else ""
assert_type(f(2, [lambda value: value + "x"]), str)
    "#,
);

testcase!(
    test_overload_constrained_typevar_arg,
    r#"
from typing import overload, assert_type
class A: ...
class B: ...
@overload
def g(x: A) -> A: ...
@overload
def g(x: B) -> B: ...
def g(x: A | B) -> A | B: ...
def f[T: (A, B)](x: T) -> None:
    g(x)  # constrained typevar expands to its constraints; each matches an overload
def h[T: (A, B)](x: T) -> A | B:
    return g(x)
assert_type(g(A()), A)
assert_type(g(B()), B)
"#,
);

testcase!(
    test_overload_constrained_typevar_arg_no_match,
    r#"
from typing import overload
class A: ...
class B: ...
class C: ...
@overload
def g(x: A) -> A: ...
@overload
def g(x: C) -> C: ...
def g(x: A | C) -> A | C: ...
def f[T: (A, B)](x: T) -> None:
    g(x)  # E: No matching overload found for function `g`
"#,
);

testcase!(
    test_overloaded_function_does_not_need_impl_in_type_checking_block,
    r#"
from typing import TYPE_CHECKING, overload
if TYPE_CHECKING:
    @overload
    def f(a: int): ...
    @overload
    def f(a: str): ...
    "#,
);

testcase!(
    test_union_with_any_ambiguity,
    r#"
from typing import Any, assert_type, overload

@overload
def f(x: int) -> float | Any: ...
@overload
def f(x: str) -> Any: ...
def f(x) -> Any: ...

def g(x: Any):
    assert_type(f(x), Any)
    "#,
);

testcase!(
    bug = "`int` should not be considered a subtype of `float`",
    test_int_float_ambiguity,
    r#"
from typing import Any, assert_type, overload

@overload
def f(x: int) -> int | Any: ...
@overload
def f(x: str) -> float: ...
def f(x) -> Any: ...

def g(x: Any):
    # This is technically wrong: pyrefly permits operations like `.hex()` on values typed as
    # `float`, which `int` does not permit. This is weirdness related to how we implement
    # the `int`/`float`/`complex` special case in the spec and not specific to overloads. One way
    # to make it correct would be to implement https://github.com/python/typing-council/issues/46
    # and treat `float` as meaning `int | float` in type expressions.
    assert_type(f(x), int | Any)
    "#,
);

testcase!(
    test_ambiguous_list_addition,
    r#"
from typing import Any, assert_type
class A: ...
def f(x: list[Any]):
    assert_type([A()] + x, list[A | Any])
    "#,
);

testcase!(
    test_flatten_list_str,
    r#"
from itertools import chain
from typing import assert_type

def flatten(values: list[str]):
    x = "".join(chain.from_iterable(zip(values, values)))
    assert_type(x, str)
    "#,
);

testcase!(
    test_parameter_filter_in_descriptor,
    r#"
from typing import Any, assert_type, overload

class Pandas: ...

class D:
    @overload
    def __get__(self, instance: "Frame[Any]", owner: "type[Frame[Pandas]]") -> int: ...
    @overload
    def __get__(self, instance: object, owner: "type[Frame[Pandas]]") -> str: ...
    def __get__(self, instance: Any, owner: Any) -> Any: ...

class Frame[T]:
    x: T
    impl: D = D()

def f(any_frame: Frame[Any], owner: type[Frame[Any]]) -> None:
    # We should avoid materialization for `owner` because it has the same type in both overloads.
    assert_type(D().__get__(any_frame, owner), int)
    assert_type(any_frame.impl, int)
    "#,
);

testcase!(
    test_overloaded_call_in_self_annotation,
    r#"
from typing import Callable, Protocol, assert_type, overload

class CallP[T, R](Protocol):
    def __call__(self, other: T, /) -> R: ...

def apply[A, B](f: Callable[[A], B], y: A) -> B: ...

class C[T]:
    @overload
    def __call__(self: "C[int]", other: int) -> "C[int]": ...
    @overload
    def __call__(self: "C[float]", other: float) -> "C[float]": ...
    def __call__(self, other: object) -> object: ...
    def radd[X, Y](self: CallP[X, Y], other: X) -> Y: ...

def f(c: C[int]):
    assert_type(apply(c.radd, 1), C[int])
    "#,
);

// A captured branch that violates `B`'s bound fails the call. For `d: D[Any]`, the later overload
// that only applies to `D[str]` must not be chosen in place of the first one.
testcase!(
    test_overloaded_argument_bound_violation,
    r#"
from typing import Any, Callable, Never, overload

def add[A, B: int](f: Callable[[A], B], y: A) -> B: ...

@overload
def g(x: int) -> str: ...
@overload
def g(x: bytes) -> bytes: ...
def g(x: object) -> object: ...

class D[T]:
    @overload
    def m(self, other: int) -> str: ...
    @overload
    def m(self: "D[str]", other: float) -> Never: ...
    def m(self, other: object) -> object: ...

def f(d: D[Any]):
    add(g, 1)  # E: While checking parameter `f`: `str` is not assignable to upper bound `int` of type variable `B`
    add(d.m, 1)  # E: While checking parameter `f`: `str` is not assignable to upper bound `int` of type variable `B`
    "#,
);

testcase!(
    test_overloaded_protocol_method_against_unsolved_vars,
    r#"
from typing import assert_type, overload

class RHS: ...

class LHS:
    @overload
    def __divmod__(self, other: RHS) -> tuple[RHS, RHS]: ...
    @overload
    def __divmod__(self, other: object) -> "tuple[LHS, LHS]": ...
    def __divmod__(self, other: object) -> tuple[object, object]: ...

def f(lhs: LHS, rhs: RHS):
    assert_type(divmod(lhs, 1), tuple[LHS, LHS])
    assert_type(divmod(lhs, rhs), tuple[RHS, RHS])
    "#,
);

// `str.__iter__` is overloaded on `self: LiteralString`. The call's var appears only in the return
// type of `Iterable.__iter__`, so the first matching overload applies rather than a union of all
// matching overloads.
testcase!(
    test_overloaded_protocol_method_with_vars_only_in_return,
    r#"
from typing import Iterable, LiteralString, assert_type

def first[T](x: Iterable[T]) -> T: ...

def f(s: str, ls: LiteralString):
    assert_type(first(s), str)
    assert_type(first(ls), LiteralString)
    "#,
);

// `D.__radd__` matches `int` with its first overload, so a later overload that only applies to
// `D[str]` must not be chosen in its place when the first one violates `B`'s bound.
testcase!(
    test_overloaded_protocol_method_bound_violation,
    r#"
from typing import Any, Never, Protocol, overload

class SupportsRAdd[T, R](Protocol):
    def __radd__(self, other: T, /) -> R: ...

def add[A, B: int](x: SupportsRAdd[A, B], y: A) -> B: ...

class C:
    @overload
    def __radd__(self, other: int) -> str: ...
    @overload
    def __radd__(self, other: bytes) -> bytes: ...
    def __radd__(self, other: object) -> object: ...

class D[T]:
    @overload
    def __radd__(self, other: int) -> str: ...
    @overload
    def __radd__(self: "D[str]", other: float) -> Never: ...
    def __radd__(self, other: object) -> object: ...

def f(c: C, d: D[Any]):
    add(c, 1)  # E: While checking parameter `x`: `str` is not assignable to upper bound `int` of type variable `B`
    add(d, 1)  # E: While checking parameter `x`: `str` is not assignable to upper bound `int` of type variable `B`
    "#,
);

// Binding `self` for `C.__radd__` solves the method's own type parameters on the spot, so the
// choice of `_proto_radd` overload cannot be deferred to the enclosing call.
testcase!(
    test_overloaded_protocol_method_in_self_annotation,
    r#"
from typing import Protocol, assert_type, overload

class SupportsRAdd[T, R](Protocol):
    def __radd__(self, other: T, /) -> R: ...

class ProtoRAdd[T, R](Protocol):
    def _proto_radd(self, other: T, /) -> R: ...

def radd[A, B](x: SupportsRAdd[A, B], y: A) -> B: ...

class C[T]:
    @overload
    def _proto_radd(self: "C[int]", other: int) -> "C[int]": ...
    @overload
    def _proto_radd(self: "C[float]", other: float) -> "C[float]": ...
    def _proto_radd(self, other: object) -> object: ...
    def __radd__[X, Y](self: ProtoRAdd[X, Y], other: X) -> Y: ...

def f(c: C[int]):
    assert_type(radd(c, 1), C[int])
    "#,
);

testcase!(
    test_overloaded_protocol_method_against_constructor_hint,
    r#"
from typing import Protocol, assert_type, overload

class SupportsDivMod[T, R](Protocol):
    def __divmod__(self, other: T, /) -> R: ...

def my_divmod[T, R](x: SupportsDivMod[T, R], y: T, /) -> R: ...

class RHS: ...

class LHS:
    @overload
    def __divmod__(self, other: RHS) -> tuple[RHS, RHS]: ...
    @overload
    def __divmod__(self, other: object) -> "tuple[LHS, LHS]": ...
    def __divmod__(self, other: object) -> tuple[object, object]: ...

assert_type(my_divmod(LHS(), 1), tuple[LHS, LHS])
assert_type(my_divmod(LHS(), RHS()), tuple[RHS, RHS])
    "#,
);

// `R` appears only in the return type of `SupportsF.f`, but `Box` is invariant, so matching each
// overload pins `R` from both sides. Once `y` solves `T`, the first matching overload applies.
testcase!(
    test_overloaded_protocol_method_with_invariant_return_var,
    r#"
from typing import Protocol, assert_type, overload

class Box[T]:
    x: T

class SupportsF[T, R](Protocol):
    def f(self, other: T, /) -> Box[R]: ...

def call[T, R](x: SupportsF[T, R], y: T) -> R: ...

def call_box[T, R](x: SupportsF[T, R], y: T) -> Box[R]: ...

class A:
    @overload
    def f(self, other: int) -> Box[int]: ...
    @overload
    def f(self, other: float) -> Box[float]: ...
    @overload
    def f(self, other: complex) -> Box[complex]: ...
    def f(self, other: complex) -> Box[int] | Box[float] | Box[complex]: ...

def g(a: A, i: int, fl: float):
    assert_type(call(a, i), int)
    assert_type(call(a, fl), float)
    assert_type(call_box(a, i), Box[int])
    assert_type(call_box(a, fl), Box[float])
    "#,
);

// When several overloads match and an argument type contains `Any`, choosing between them
// materializes the arguments. A lambda argument must not be re-inferred without its parameter
// type as a hint there, or its parameter is reported as unknown although the hint types it.
testcase!(
    test_overload_materialization_does_not_report_unhinted_lambda,
    TestEnv::new()
        .enable_implicit_any_lambda_error()
        .enable_unknown_attribute_access_error(),
    r#"
from typing import Any, Callable, Generic, TypeVar, overload

T = TypeVar("T")

class Box(Generic[T]):
    @overload
    def then(self, f: Callable[[T], int]) -> int: ...
    @overload
    def then(self, f: Callable[[T], str]) -> str: ...
    def then(self, f: Callable[[T], Any]) -> Any: ...

def f(box: Box[Any]) -> None:
    box.then(lambda r: r.name)
    g = lambda r: r.name  # E: Type of lambda parameter `r` is unknown  # E: The type of attribute `name` is unknown
"#,
);

testcase!(
    bug = "Overload disambiguation drops the agreed contextual type of an inline lambda",
    test_overload_materialization_agreed_lambda_type,
    r#"
from typing import Any, Callable, assert_type, overload

@overload
def choose(f: Callable[[int], int]) -> int: ...
@overload
def choose(f: Callable[[int], object]) -> object: ...
def choose(f: Callable[[int], object]) -> object:
    return f(1)

def identity(x: int) -> int:
    return x

assert_type(choose(identity), int)
assert_type(choose(lambda x: x), Any)
assert_type(choose(f=lambda x: x), Any)
assert_type(choose(lambda _: 123), Any)

@overload
def pair[A, B](a: Callable[[int], A], b: Callable[[int], B], /) -> tuple[A, B]: ...
@overload
def pair[R](*funcs: Callable[[int], R]) -> tuple[R, ...]: ...
def pair(*funcs: Callable[[int], object]) -> tuple[object, ...]:
    return tuple(f(1) for f in funcs)

def to_str(x: int) -> str:
    return str(x)

assert_type(pair(lambda x: x, to_str), Any)
"#,
);

testcase!(
    test_overload_materialization_lambda_ambiguity,
    r#"
from typing import Any, Callable, assert_type, overload

@overload
def different_inputs(f: Callable[[int], int]) -> int: ...
@overload
def different_inputs(f: Callable[[str], str]) -> str: ...
def different_inputs(f: Callable[[int], int] | Callable[[str], str]) -> int | str: ...

assert_type(different_inputs(lambda x: x), Any)

@overload
def different_returns(f: Callable[[int], int]) -> int: ...
@overload
def different_returns(f: Callable[[int], str]) -> str: ...
def different_returns(f: Callable[[int], int | str]) -> int | str:
    return f(1)

def genuinely_gradual(value: Any) -> None:
    assert_type(different_returns(lambda _: value), Any)
"#,
);

// https://github.com/pyrefly-org/pyrefly/issues/5396
testcase!(
    test_overload_lambda_parameter_after_boolop,
    TestEnv::new().enable_unknown_attribute_access_error(),
    r#"
from collections.abc import Callable
from dataclasses import dataclass
from typing import assert_type

@dataclass
class D:
    a: str | None
    b: str

def apply(f: Callable[[D], object]) -> None: ...

def check(ds: list[D]) -> None:
    sorted(ds, key=lambda d: (d.a or "", assert_type(d.b, str)))
    ds.sort(key=lambda d: (d.a or "", assert_type(d.b, str)))
    sorted(ds, key=lambda d: (d.a, assert_type(d.b, str)))
    sorted(ds, key=lambda d: (assert_type(d.b, str), d.a or ""))
    apply(lambda d: (d.a or "", assert_type(d.b, str)))
    sorted(ds, key=lambda d: (d.a and assert_type(d.a, str), assert_type(d.b, str)))
    sorted(ds, key=lambda d: (assert_type(d.a, str) if d.a else "", assert_type(d.b, str)))
    sorted(ds, key=lambda d: (d.a or "", d.a or "", assert_type(d.b, str)))
    sorted(ds, key=lambda d: (
        d.a or "",
        sorted(ds, key=lambda inner: (
            inner.a or "", assert_type(inner.b, str), assert_type(d.b, str),
        )),
    ))
"#,
);

testcase!(
    test_overload_lambda_narrowing_with_different_parameter_hints,
    r#"
from typing import Any, Callable, assert_type, overload

@overload
def choose(f: Callable[[int | None], int]) -> int: ...
@overload
def choose(f: Callable[[str | None], str]) -> str: ...
def choose(f: Any) -> Any: ...

assert_type(choose(lambda x: (x or "", x.upper() if x else "")[1]), str)
assert_type(choose(lambda x: (x or 0, x + 1 if x else 0)[1]), int)
"#,
);

// Sequential boolean expressions form a DAG of narrowed reads of the same parameter.
testcase!(
    test_overload_lambda_narrowing_chain,
    r#"
from typing import Callable, assert_type

class D:
    a: str | None
    b: str

def apply(f: Callable[[D], object]) -> None: ...

def check(ds: list[D]) -> None:
    apply(lambda d: (
        d.a or "", d.a or "", d.a or "", d.a or "",
        d.a or "", d.a or "", d.a or "", d.a or "",
        d.a or "", d.a or "", d.a or "", d.a or "",
        d.a or "", d.a or "", d.a or "", d.a or "",
        d.a or "", d.a or "", d.a or "", d.a or "",
        d.a or "", d.a or "", d.a or "", d.a or "",
        d.a or "", d.a or "", d.a or "", d.a or "",
        d.a or "", d.a or "", d.a or "", d.a or "",
        assert_type(d.b, str),
    ))
"#,
);

testcase!(
    test_overload_lambda_nested_parameter_hints,
    r#"
from typing import Any, Callable, assert_type, overload

@overload
def choose(f: Callable[[int | None], int]) -> int: ...
@overload
def choose(f: Callable[[str | None], str]) -> str: ...
def choose(f: Any) -> Any: ...

def apply(f: Callable[[str | None], object]) -> None: ...

assert_type(choose(lambda x: (
    x or "",
    apply(lambda y: (y or "", x or "", y.upper() if y else "")),
    x.upper() if x else "",
)[2]), str)
assert_type(choose(lambda x: (
    x or 0,
    apply(lambda y: (y or "", x or 0, y.upper() if y else "")),
    x + 1 if x else 0,
)[2]), int)

@overload
def pair(f: Callable[[int | None, str | None], int]) -> int: ...
@overload
def pair(f: Callable[[str | None, int | None], str]) -> str: ...
def pair(f: Any) -> Any: ...

assert_type(pair(lambda x, y: (
    x or "", y or 0, y + 1 if y else 0, x.upper() if x else "",
)[3]), str)
"#,
);

testcase!(
    test_overload_lambda_replayed_predicate,
    r#"
from typing import Callable, assert_type

def apply(f: Callable[[str | None], object]) -> None: ...

apply(lambda x: (
    x if x == (lambda y="": y)() else x,
    x if x == (lambda y="": y)() else x,
    x if x == (lambda y="": y)() else x,
    x if x == (lambda y="": y)() else x,
    x if x == (lambda y="": y)() else x,
    x if x == (lambda y="": y)() else x,
    x if x == (lambda y="": y)() else x,
    x if x == (lambda y="": y)() else x,
    x if x == (lambda y="": y)() else x,
    x if x == (lambda y="": y)() else x,
    x if x == (lambda y="": y)() else x,
    x if x == (lambda y="": y)() else x,
    assert_type(x, str | None),
))
"#,
);

testcase!(
    test_overload_lambda_replayed_unsolved_default,
    r#"
from typing import Callable, assert_type

def apply(f: Callable[[list[str] | None], object]) -> None: ...

apply(lambda x: (
    x if x == (lambda y=[]: y)() else x,
    x if x == (lambda y=[]: y)() else x,
    x if x == (lambda y=[]: y)() else x,
    x if x == (lambda y=[]: y)() else x,
    x if x == (lambda y=[]: y)() else x,
    x if x == (lambda y=[]: y)() else x,
    x if x == (lambda y=[]: y)() else x,
    x if x == (lambda y=[]: y)() else x,
    x if x == (lambda y=[]: y)() else x,
    x if x == (lambda y=[]: y)() else x,
    x if x == (lambda y=[]: y)() else x,
    x if x == (lambda y=[]: y)() else x,
    assert_type(x, list[str] | None),
))
"#,
);

testcase!(
    test_overload_lambda_replayed_capture,
    r#"
from typing import Callable, assert_type

def apply(f: Callable[[str | None], object]) -> None: ...

apply(lambda x: (
    x if x == (lambda: x)() else x,
    x if x == (lambda: x)() else x,
    x if x == (lambda: x)() else x,
    x if x == (lambda: x)() else x,
    x if x == (lambda: x)() else x,
    x if x == (lambda: x)() else x,
    x if x == (lambda: x)() else x,
    x if x == (lambda: x)() else x,
    x if x == (lambda: x)() else x,
    x if x == (lambda: x)() else x,
    x if x == (lambda: x)() else x,
    x if x == (lambda: x)() else x,
    assert_type(x, str | None),
))
"#,
);

testcase!(
    test_overload_intervening_statement_before_implementation,
    r#"
from typing import overload

@overload
def fn(value: int) -> str: ...
@overload
def fn(value: str) -> int: ...

def asdf(): ...

def fn(value: str | int) -> int | str:  # E: @overload signatures must be immediately followed by another @overload or the implementation
    return 0
"#,
);

testcase!(
    test_overload_intervening_statement_between_signatures,
    r#"
from typing import overload

@overload
def fn(value: int) -> str: ...

x = 1

@overload
def fn(value: str) -> int: ...  # E: @overload signatures must be immediately followed by another @overload or the implementation

def fn(value: str | int) -> int | str:
    return 0
"#,
);

testcase!(
    test_overload_in_class_intervening_statement,
    r#"
from typing import overload

class A:
    @overload
    def m(self, x: int) -> int: ...

    field: int = 1

    @overload
    def m(self, x: str) -> str: ...  # E: @overload signatures must be immediately followed by another @overload or the implementation

    def m(self, x: int | str) -> int | str:
        return x
"#,
);
