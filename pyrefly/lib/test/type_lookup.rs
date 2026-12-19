/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use crate::test::util::TestEnv;
use crate::testcase;

fn lookup_env() -> TestEnv {
    let mut env = TestEnv::one_with_path(
        "lookup",
        "lookup.pyi",
        r#"
from shape_extensions import type_lookup
from typing import overload
from typing_extensions import TypeForm

class Float32: ...
class Float64: ...

@type_lookup
class Promote:
    @overload
    def __class_getitem__(cls, args: tuple[TypeForm[Float32], TypeForm[Float32]], /) -> TypeForm[Float32]: ...
    @overload
    def __class_getitem__(cls, args: tuple[TypeForm[Float32], TypeForm[Float64]], /) -> TypeForm[Float64]: ...
    @overload
    def __class_getitem__(cls, args: tuple[TypeForm[Float64], TypeForm[Float32]], /) -> TypeForm[Float64]: ...
    @overload
    def __class_getitem__(cls, args: tuple[TypeForm[Float64], TypeForm[Float64]], /) -> TypeForm[Float64]: ...

class Array[D]:
    def __add__[E](self, other: Array[E]) -> Array[Promote[D, E]]: ...  # E: Cannot index into `type[Promote]`
"#,
    );
    env.add_with_path(
        "shape_extensions",
        "shape_extensions.pyi",
        "def type_lookup[T: type](cls: T, /) -> T: ...",
    );
    env
}

testcase!(
    bug = "Legacy type parameters are lost in lookup annotations",
    test_type_lookup_legacy_parameter,
    lookup_env(),
    r#"
from typing import Any, TypeVar, assert_type
from lookup import Array, Float32, Float64, Promote

T = TypeVar("T")
def f(x: Array[T]) -> Array[Promote[T, Float64]]: ...  # E: Cannot index into
assert_type(f(Array[Float32]()), Array[Any])
"#,
);

testcase!(
    bug = "Self lookup operands are not specialized per receiver",
    test_type_lookup_self_operand,
    lookup_env(),
    r#"
from __future__ import annotations

from typing import Any, Self, assert_type, overload
from typing_extensions import TypeForm
from shape_extensions import type_lookup

class Family:
    def mapped(self) -> Identity[Self]: ...  # E: Cannot index into

class Variant(Family): ...

@type_lookup
class Identity:
    @overload
    def __class_getitem__(cls, arg: TypeForm[Variant], /) -> TypeForm[Variant]: ...
    @overload
    def __class_getitem__(cls, arg: TypeForm[Family], /) -> TypeForm[Family]: ...
    def __class_getitem__(cls, arg: object, /) -> object:
        return arg

assert_type(Family().mapped(), Any)
assert_type(Variant().mapped(), Any)
"#,
);

testcase!(
    bug = "Bounded lookup operands and callable captures are not deferred",
    test_type_lookup_bound_and_returned_callable,
    lookup_env(),
    r#"
from typing import Any, Callable, assert_type
from lookup import Float32, Float64, Promote

def bounded[T: Float32 | Float64]() -> Promote[T, Float64]: ...  # E: Cannot index into
assert_type(bounded(), Any)

def callback[T](identity: Callable[[T], T]) -> Callable[[T], Promote[T, Float64]]: ...  # E: Cannot index into

def ident[T](x: T) -> T:
    return x

lifted = callback(ident)
assert_type(lifted(Float32()), Any)
assert_type(lifted(Float64()), Any)
"#,
);

testcase!(
    bug = "Mapping returns are not specialized with higher-order overload rows",
    test_type_lookup_overload_rows,
    lookup_env(),
    r#"
from typing import Callable, overload
from lookup import Float32, Float64, Promote

def row_map[A, R](fn: Callable[[A], R]) -> Promote[R, Float64]: ...  # E: Cannot index into

@overload
def rows(x: str) -> Float32: ...
@overload
def rows(x: int) -> bytes: ...
def rows(x: object) -> object: ...

def unsupported(x: int) -> bytes: ...

row_map(rows)
row_map(unsupported)
"#,
);

testcase!(
    bug = "Symbolic lookup operands do not contribute invariant variance evidence",
    test_type_lookup_operand_variance,
    lookup_env(),
    r#"
from typing import Generic, TypeVar
from lookup import Float32, Float64, Promote

T_co = TypeVar("T_co", covariant=True)

class Declared(Generic[T_co]):
    def result(self) -> Promote[T_co, Float64]: ...  # E: Cannot index into

class Small(Float32): ...

class Inferred[T]:
    def identity(self) -> T: ...
    def result(self) -> Promote[T, Float64]: ...  # E: Cannot index into

def widen(x: Inferred[Small]) -> Inferred[Float32]:
    return x
"#,
);

testcase!(
    bug = "A lookup application in a lookup signature is not rejected explicitly",
    test_type_lookup_in_arm_and_bare_receiver,
    lookup_env(),
    r#"
from typing import Any, assert_type
from typing_extensions import TypeForm
from shape_extensions import type_lookup
from lookup import Array, Float32, Float64, Promote

@type_lookup
class Dependent:
    def __class_getitem__(cls, arg: TypeForm[object], /) -> TypeForm[Promote[Float32, Float64]]:  # E: Expected a type form
        return Float64

assert_type(Array() + Array[Float64](), Array[Any])
"#,
);

testcase!(
    test_type_lookup_value_subscription,
    lookup_env(),
    r#"
from typing import Any, assert_type
from typing_extensions import TypeForm
from lookup import Float32, Float64, Promote

assert_type(Promote[Float32, Float32], TypeForm[Float32])
assert_type(Promote[Float32, Float64], TypeForm[Float64])
assert_type(Promote[Float64, Float32], TypeForm[Float64])
assert_type(Promote[Float64, Float64], TypeForm[Float64])

class Small(Float32): ...
assert_type(Promote[Small, Float64], TypeForm[Float64])

Alias = Float32
assert_type(Promote[Alias, Float64], TypeForm[Float64])
assert_type(Promote[Any, Float64], TypeForm[Float64])
assert_type(Promote[Any, Float32], TypeForm[Float32])

def typed_arguments(
    a: tuple[TypeForm[Any], TypeForm[Float32]],
    b: tuple[TypeForm[Any], TypeForm[Float64]],
) -> None:
    assert_type(Promote.__class_getitem__(a), Any)
    assert_type(Promote.__class_getitem__(b), TypeForm[Float64])
"#,
);

testcase!(
    bug = "TypeForm subscription results are not annotation types",
    test_type_lookup_concrete_return,
    lookup_env(),
    r#"
from typing import Any, assert_type
from lookup import Float32, Float64, Promote

def promoted() -> Promote[Float32, Float64]: ...  # E: Expected a type form, got instance of `TypeForm[Float64]`
assert_type(promoted(), Any)
"#,
);

testcase!(
    bug = "Mapping inputs are evaluated before generic specialization",
    test_type_lookup_receiver_and_propagation,
    lookup_env(),
    r#"
from typing import Any, assert_type
from lookup import Array, Float32, Float64, Promote

def keep[T](x: Array[T]) -> Array[T]:
    return x

def use[D1, D2](x: Array[D1], y: Array[D2]) -> Array[Promote[D1, D2]]:  # E: Cannot index into `type[Promote]`
    z = keep(x + y)
    return z

def check(x: Array[Float32], y: Array[Float64]) -> None:
    assert_type(x + y, Array[Any])
    assert_type(use(x, y), Array[Any])
"#,
);

testcase!(
    test_type_lookup_does_not_make_typeform_values_types,
    r#"
from typing_extensions import TypeForm

class Ineligible:
    extra: int
    def __class_getitem__(cls, arg: TypeForm[int], /) -> TypeForm[str]:
        return str

form: TypeForm[int] = int

def invalid_value() -> form: ...  # E: Expected a type form, got instance of `TypeForm[int]`
def invalid_subscription() -> Ineligible[int]: ...  # E: Expected a type form, got instance of `TypeForm[str]`
"#,
);

testcase!(
    bug = "Mapping returns are not evaluated as type expressions",
    test_type_lookup_gradual_and_nested_returns,
    lookup_env(),
    r#"
from typing import Any, assert_type, reveal_type
from lookup import Array, Float32, Float64, Promote

class Small(Float32): ...
Alias = Float32

def subclass_and_alias() -> Promote[Small, Alias]: ...  # E: Expected a type form
assert_type(subclass_and_alias(), Any)

def common_any_return() -> Promote[Any, Float64]: ...  # E: Expected a type form
assert_type(common_any_return(), Any)

def ambiguous_any_return() -> Promote[Any, Float32]: ...  # E: Expected a type form
assert_type(ambiguous_any_return(), Any)

def union_operand() -> Promote[Float32 | Float64, Float32]: ...  # E: Expected a type form

def canonical_union[D](x: Array[D]) -> Promote[D, Float64] | Float64: ...  # E: Cannot index into

def compose[D1, D2](x: Array[D1], y: Array[D2]) -> Array[Promote[Promote[D1, D2], D1]]:  # E: Cannot index into # E: Cannot index into
    return (x + y) + x

def check(x: Array[Float32], y: Array[Float64]) -> None:
    reveal_type(canonical_union(x))  # E: revealed type: Float64 | Unknown
    assert_type(compose(x, y), Array[Any])
"#,
);

testcase!(
    bug = "Lookup operands are not preserved through call specialization",
    test_type_lookup_defaults_and_first_use,
    lookup_env(),
    r#"
from typing import Any, assert_type
from lookup import Float32, Promote

def with_default[T = Float32]() -> Promote[T, Float32]: ...  # E: Cannot index into
assert_type(with_default(), Any)

def with_partial[T]() -> tuple[list[T], Promote[T, Float32]]: ...  # E: Cannot index into

def check() -> None:
    items, mapped = with_partial()
    items.append("kept")
    assert_type(items, list[Any])
    assert_type(mapped, Any)
"#,
);

testcase!(
    bug = "Mapping results are not recognized in return annotations",
    test_type_lookup_opaque_body,
    lookup_env(),
    r#"
from typing import Any, assert_type
from lookup import Array, Float64, Promote

def reversed_inputs[D1, D2](x: Array[D1], y: Array[D2]) -> Array[Promote[D2, D1]]:  # E: Cannot index into
    return x + y

class Bounded[T: Float64]: ...

def bounded[D](x: Array[D]) -> Bounded[Promote[D, Float64]]: ...  # E: Cannot index into

def concrete_bad(x: Array[str], y: Array[int]) -> None:
    assert_type(x + y, Array[Any])
"#,
);

testcase!(
    bug = "Marked lookup classes are not validated or scoped",
    test_type_lookup_scope_and_declaration,
    lookup_env(),
    r#"
from typing import Any, assert_type
from typing_extensions import TypeForm
from shape_extensions import type_lookup as lookup_marker
from lookup import Float32, Float64, Promote

@lookup_marker
class Invalid:
    extra: int
    def __class_getitem__(cls, arg: TypeForm[object], /) -> TypeForm[str]:
        return str

@lookup_marker
class ToString:
    def __class_getitem__(cls, arg: TypeForm[object], /) -> TypeForm[str]:
        return str

assert_type(ToString[int], TypeForm[str])
def mapped() -> ToString[int]: ...  # E: Expected a type form
assert_type(mapped(), Any)

def parameter(x: Promote[Float32, Float64]) -> None: ...  # E: Expected a type form
"#,
);
