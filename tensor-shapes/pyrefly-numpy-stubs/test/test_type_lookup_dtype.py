# Copyright (c) Meta Platforms, Inc. and affiliates.
#
# This source code is licensed under the MIT license found in the
# LICENSE file in the root directory of this source tree.

"""Paired static and runtime tests for isolated NumPy binary dtype promotion."""

from __future__ import annotations

from typing import Any, assert_type, TYPE_CHECKING

import numpy as np
from _dtype_promotion_helper import add, before_add, before_sub, keep, sub
from shape_extensions import assert_shape

if TYPE_CHECKING:
    from _dtype_promotion_helper import PromoteDType


def _assert_runtime_pair(
    lhs: np.ndarray[Any, Any],
    rhs: np.ndarray[Any, Any],
    res_add: np.ndarray[Any, Any],
    res_sub: np.ndarray[Any, Any],
    expected_scalar: type[np.generic],
) -> None:
    expected = np.dtype(expected_scalar)
    assert np.result_type(lhs.dtype, rhs.dtype) == expected
    assert res_add.dtype == expected
    assert res_sub.dtype == expected


def test_int32_dtype_pairs() -> None:
    i32_l = np.zeros((2, 1), dtype=np.int32)
    i32_r = np.zeros((1, 3), dtype=np.int32)
    i64_r = np.zeros((1, 3), dtype=np.int64)
    f32_r = np.zeros((1, 3), dtype=np.float32)
    f64_r = np.zeros((1, 3), dtype=np.float64)
    a_i32_i32 = add(i32_l, i32_r)
    s_i32_i32 = sub(i32_l, i32_r)
    assert_type(a_i32_i32, np.ndarray[[2, 3], np.dtype[np.int32]])
    assert_type(s_i32_i32, np.ndarray[[2, 3], np.dtype[np.int32]])
    assert_shape(a_i32_i32.shape, (2, 3))
    assert_shape(s_i32_i32.shape, (2, 3))
    _assert_runtime_pair(i32_l, i32_r, a_i32_i32, s_i32_i32, np.int32)

    a_i32_i64 = add(i32_l, i64_r)
    s_i32_i64 = sub(i32_l, i64_r)
    assert_type(a_i32_i64, np.ndarray[[2, 3], np.dtype[np.int64]])
    assert_type(s_i32_i64, np.ndarray[[2, 3], np.dtype[np.int64]])
    assert_shape(a_i32_i64.shape, (2, 3))
    assert_shape(s_i32_i64.shape, (2, 3))
    _assert_runtime_pair(i32_l, i64_r, a_i32_i64, s_i32_i64, np.int64)

    a_i32_f32 = add(i32_l, f32_r)
    s_i32_f32 = sub(i32_l, f32_r)
    assert_type(a_i32_f32, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(s_i32_f32, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(a_i32_f32.shape, (2, 3))
    assert_shape(s_i32_f32.shape, (2, 3))
    _assert_runtime_pair(i32_l, f32_r, a_i32_f32, s_i32_f32, np.float64)

    a_i32_f64 = add(i32_l, f64_r)
    s_i32_f64 = sub(i32_l, f64_r)
    assert_type(a_i32_f64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(s_i32_f64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(a_i32_f64.shape, (2, 3))
    assert_shape(s_i32_f64.shape, (2, 3))
    _assert_runtime_pair(i32_l, f64_r, a_i32_f64, s_i32_f64, np.float64)


def test_int64_dtype_pairs() -> None:
    i64_l = np.zeros((2, 1), dtype=np.int64)
    i32_r = np.zeros((1, 3), dtype=np.int32)
    i64_r = np.zeros((1, 3), dtype=np.int64)
    f32_r = np.zeros((1, 3), dtype=np.float32)
    f64_r = np.zeros((1, 3), dtype=np.float64)
    a_i64_i32 = add(i64_l, i32_r)
    s_i64_i32 = sub(i64_l, i32_r)
    assert_type(a_i64_i32, np.ndarray[[2, 3], np.dtype[np.int64]])
    assert_type(s_i64_i32, np.ndarray[[2, 3], np.dtype[np.int64]])
    assert_shape(a_i64_i32.shape, (2, 3))
    assert_shape(s_i64_i32.shape, (2, 3))
    _assert_runtime_pair(i64_l, i32_r, a_i64_i32, s_i64_i32, np.int64)

    a_i64_i64 = add(i64_l, i64_r)
    s_i64_i64 = sub(i64_l, i64_r)
    assert_type(a_i64_i64, np.ndarray[[2, 3], np.dtype[np.int64]])
    assert_type(s_i64_i64, np.ndarray[[2, 3], np.dtype[np.int64]])
    assert_shape(a_i64_i64.shape, (2, 3))
    assert_shape(s_i64_i64.shape, (2, 3))
    _assert_runtime_pair(i64_l, i64_r, a_i64_i64, s_i64_i64, np.int64)

    a_i64_f32 = add(i64_l, f32_r)
    s_i64_f32 = sub(i64_l, f32_r)
    assert_type(a_i64_f32, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(s_i64_f32, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(a_i64_f32.shape, (2, 3))
    assert_shape(s_i64_f32.shape, (2, 3))
    _assert_runtime_pair(i64_l, f32_r, a_i64_f32, s_i64_f32, np.float64)

    a_i64_f64 = add(i64_l, f64_r)
    s_i64_f64 = sub(i64_l, f64_r)
    assert_type(a_i64_f64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(s_i64_f64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(a_i64_f64.shape, (2, 3))
    assert_shape(s_i64_f64.shape, (2, 3))
    _assert_runtime_pair(i64_l, f64_r, a_i64_f64, s_i64_f64, np.float64)


def test_float32_dtype_pairs() -> None:
    f32_l = np.zeros((2, 1), dtype=np.float32)
    i32_r = np.zeros((1, 3), dtype=np.int32)
    i64_r = np.zeros((1, 3), dtype=np.int64)
    f32_r = np.zeros((1, 3), dtype=np.float32)
    f64_r = np.zeros((1, 3), dtype=np.float64)
    a_f32_i32 = add(f32_l, i32_r)
    s_f32_i32 = sub(f32_l, i32_r)
    assert_type(a_f32_i32, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(s_f32_i32, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(a_f32_i32.shape, (2, 3))
    assert_shape(s_f32_i32.shape, (2, 3))
    _assert_runtime_pair(f32_l, i32_r, a_f32_i32, s_f32_i32, np.float64)

    a_f32_i64 = add(f32_l, i64_r)
    s_f32_i64 = sub(f32_l, i64_r)
    assert_type(a_f32_i64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(s_f32_i64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(a_f32_i64.shape, (2, 3))
    assert_shape(s_f32_i64.shape, (2, 3))
    _assert_runtime_pair(f32_l, i64_r, a_f32_i64, s_f32_i64, np.float64)

    a_f32_f32 = add(f32_l, f32_r)
    s_f32_f32 = sub(f32_l, f32_r)
    assert_type(a_f32_f32, np.ndarray[[2, 3], np.dtype[np.float32]])
    assert_type(s_f32_f32, np.ndarray[[2, 3], np.dtype[np.float32]])
    assert_shape(a_f32_f32.shape, (2, 3))
    assert_shape(s_f32_f32.shape, (2, 3))
    _assert_runtime_pair(f32_l, f32_r, a_f32_f32, s_f32_f32, np.float32)

    a_f32_f64 = add(f32_l, f64_r)
    s_f32_f64 = sub(f32_l, f64_r)
    assert_type(a_f32_f64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(s_f32_f64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(a_f32_f64.shape, (2, 3))
    assert_shape(s_f32_f64.shape, (2, 3))
    _assert_runtime_pair(f32_l, f64_r, a_f32_f64, s_f32_f64, np.float64)


def test_float64_dtype_pairs() -> None:
    f64_l = np.zeros((2, 1), dtype=np.float64)
    i32_r = np.zeros((1, 3), dtype=np.int32)
    i64_r = np.zeros((1, 3), dtype=np.int64)
    f32_r = np.zeros((1, 3), dtype=np.float32)
    f64_r = np.zeros((1, 3), dtype=np.float64)
    a_f64_i32 = add(f64_l, i32_r)
    s_f64_i32 = sub(f64_l, i32_r)
    assert_type(a_f64_i32, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(s_f64_i32, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(a_f64_i32.shape, (2, 3))
    assert_shape(s_f64_i32.shape, (2, 3))
    _assert_runtime_pair(f64_l, i32_r, a_f64_i32, s_f64_i32, np.float64)

    a_f64_i64 = add(f64_l, i64_r)
    s_f64_i64 = sub(f64_l, i64_r)
    assert_type(a_f64_i64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(s_f64_i64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(a_f64_i64.shape, (2, 3))
    assert_shape(s_f64_i64.shape, (2, 3))
    _assert_runtime_pair(f64_l, i64_r, a_f64_i64, s_f64_i64, np.float64)

    a_f64_f32 = add(f64_l, f32_r)
    s_f64_f32 = sub(f64_l, f32_r)
    assert_type(a_f64_f32, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(s_f64_f32, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(a_f64_f32.shape, (2, 3))
    assert_shape(s_f64_f32.shape, (2, 3))
    _assert_runtime_pair(f64_l, f32_r, a_f64_f32, s_f64_f32, np.float64)

    a_f64_f64 = add(f64_l, f64_r)
    s_f64_f64 = sub(f64_l, f64_r)
    assert_type(a_f64_f64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(s_f64_f64, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(a_f64_f64.shape, (2, 3))
    assert_shape(s_f64_f64.shape, (2, 3))
    _assert_runtime_pair(f64_l, f64_r, a_f64_f64, s_f64_f64, np.float64)


def propagate_add[D1, D2](
    x: np.ndarray[[2, 1], D1],
    y: np.ndarray[[1, 3], D2],
) -> np.ndarray[[2, 3], PromoteDType[D1, D2]]:
    # Local `raw` and `kept` have no annotations; `keep` solves `D := PromoteDType[D1, D2]`.
    raw = add(x, y)
    kept = keep(raw)
    return kept


def propagate_sub[D1, D2](
    x: np.ndarray[[2, 1], D1],
    y: np.ndarray[[1, 3], D2],
) -> np.ndarray[[2, 3], PromoteDType[D1, D2]]:
    return keep(sub(x, y))


def unannotated_keep_add[D1, D2](
    x: np.ndarray[[2, 1], D1],
    y: np.ndarray[[1, 3], D2],
):
    # No return annotation or contextual hint anywhere in the wrapper.
    return keep(add(x, y))


def test_generic_keep_propagation_without_contextual_hint() -> None:
    i32 = np.zeros((2, 1), dtype=np.int32)
    f32 = np.zeros((1, 3), dtype=np.float32)
    i64 = np.zeros((1, 3), dtype=np.int64)

    res_add = propagate_add(i32, f32)
    assert_type(res_add, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(res_add.shape, (2, 3))
    assert res_add.dtype == np.result_type(i32.dtype, f32.dtype) == np.dtype(np.float64)

    res_sub = propagate_sub(i32, i64)
    assert_type(res_sub, np.ndarray[[2, 3], np.dtype[np.int64]])
    assert_shape(res_sub.shape, (2, 3))
    assert res_sub.dtype == np.result_type(i32.dtype, i64.dtype) == np.dtype(np.int64)

    res_inferred = unannotated_keep_add(i32, f32)
    assert_type(res_inferred, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(res_inferred.shape, (2, 3))
    assert res_inferred.dtype == np.dtype(np.float64)


def test_before_after_comparison_two_ops() -> None:
    i32 = np.zeros((2, 1), dtype=np.int32)
    f32 = np.zeros((1, 3), dtype=np.float32)
    f64 = np.zeros((2, 1), dtype=np.float64)

    # Illustrative lossy signatures keep only `D1`, disagreeing with NumPy on both ops.
    old_add = before_add(i32, f32)
    old_sub = before_sub(f32, f64)
    assert_type(old_add, np.ndarray[[2, 3], np.dtype[np.int32]])
    assert_type(old_sub, np.ndarray[[2, 3], np.dtype[np.float32]])
    assert_shape(old_add.shape, (2, 3))
    assert_shape(old_sub.shape, (2, 3))
    assert old_add.dtype == np.dtype(np.float64)
    assert old_sub.dtype == np.dtype(np.float64)

    # After: one `PromoteDType` table reused by `add` and `sub` matches runtime.
    new_add = add(i32, f32)
    new_sub = sub(f32, f64)
    assert_type(new_add, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_type(new_sub, np.ndarray[[2, 3], np.dtype[np.float64]])
    assert_shape(new_add.shape, (2, 3))
    assert_shape(new_sub.shape, (2, 3))
    assert new_add.dtype == np.result_type(i32.dtype, f32.dtype) == np.dtype(np.float64)
    assert new_sub.dtype == np.result_type(f32.dtype, f64.dtype) == np.dtype(np.float64)


def check_gradual_any_and_untyped_dtype(
    dyn_any: np.ndarray[[2], Any],
    dyn_dtype: np.ndarray[[2], np.dtype[Any]],
    f32: np.ndarray[[2], np.dtype[np.float32]],
    f64: np.ndarray[[2], np.dtype[np.float64]],
) -> None:
    # `Any` + `float64` matches only arms returning `dtype[float64]`.
    assert_type(add(dyn_any, f64), np.ndarray[[2], np.dtype[np.float64]])
    assert_type(add(dyn_dtype, f64), np.ndarray[[2], np.dtype[np.float64]])
    # `Any` + `float32` matches arms returning differing dtypes (`float32` vs `float64`).
    assert_type(add(dyn_any, f32), np.ndarray[[2], Any])
    assert_type(add(dyn_dtype, f32), np.ndarray[[2], Any])


def check_any_with_symbolic_defers[D](
    dyn_any: np.ndarray[[2], Any],
    sym: np.ndarray[[2], D],
) -> np.ndarray[[2], PromoteDType[Any, D]]:
    return keep(add(dyn_any, sym))


def check_union_and_unsupported_inputs(
    scalar_union: np.ndarray[[2], np.dtype[np.int32 | np.int64]],
    mixed_float_union: np.ndarray[[2], np.dtype[np.float32] | np.dtype[np.float64]],
    int_dtype_union: np.ndarray[[2], np.dtype[np.int32] | np.dtype[np.int64]],
    i32: np.ndarray[[2], np.dtype[np.int32]],
    i64: np.ndarray[[2], np.dtype[np.int64]],
    f32: np.ndarray[[2], np.dtype[np.float32]],
    strings: np.ndarray[[2], np.dtype[np.str_]],
) -> None:
    # An explicit arm can accept both descriptor alternatives without splitting them.
    assert_type(add(int_dtype_union, f32), np.ndarray[[2], np.dtype[np.float64]])
    assert_type(add(int_dtype_union, i64), np.ndarray[[2], np.dtype[np.int64]])
    # Neither a union inside a descriptor nor a union spanning different arms matches.
    add(scalar_union, f32)  # E: Cannot evaluate type lookup
    add(mixed_float_union, f32)  # E: Cannot evaluate type lookup
    add(int_dtype_union, i32)  # E: Cannot evaluate type lookup
    add(strings, f32)  # E: Cannot evaluate type lookup


def check_nested_and_partial_reduction[D1, D2, D3](
    x: np.ndarray[[2], D1],
    y: np.ndarray[[2], D2],
    z: np.ndarray[[2], D3],
) -> np.ndarray[[2], PromoteDType[PromoteDType[D1, D2], D3]]:
    return add(add(x, y), z)


def check_nested_call_specialization[D3](
    i32: np.ndarray[[2], np.dtype[np.int32]],
    f32: np.ndarray[[2], np.dtype[np.float32]],
    z: np.ndarray[[2], D3],
) -> np.ndarray[[2], PromoteDType[np.dtype[np.float64], D3]]:
    # Inner `PromoteDType[dtype[int32], dtype[float32]]` reduces to `dtype[float64]`,
    # while the outer application stays deferred on `D3`.
    return check_nested_and_partial_reduction(i32, f32, z)


def check_swapped_symbolic_rejected[D1, D2](
    x: np.ndarray[[2], D1],
    y: np.ndarray[[2], D2],
) -> np.ndarray[[2], PromoteDType[D1, D2]]:
    # Opaque identity does not assume commutativity.
    return add(y, x)  # E: is not assignable
