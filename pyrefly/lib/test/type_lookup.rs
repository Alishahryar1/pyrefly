/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use crate::test::util::TestEnv;
use crate::testcase;

fn lookup_env() -> TestEnv {
    TestEnv::one_with_path(
        "lookup",
        "lookup.pyi",
        r#"
from typing import overload
from typing_extensions import TypeForm

class Float32: ...
class Float64: ...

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
    )
}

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
