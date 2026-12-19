# Copyright (c) Meta Platforms, Inc. and affiliates.
#
# This source code is licensed under the MIT license found in the
# LICENSE file in the root directory of this source tree.

"""Isolated NumPy binary dtype-promotion stub using `@type_lookup`.

Maps whole `np.dtype[...]` operand types directly into `ndarray`'s unbounded
second type parameter. Shape broadcasting stays independent.

Array promotion rules: https://numpy.org/doc/2.2/reference/arrays.promotion.html
"""

from typing import Any, overload

import numpy as np
from shape_extensions import broadcast as _broadcast_shape, IntTuple, type_lookup
from typing_extensions import TypeForm

type _Int32 = np.dtype[np.int32]
type _Int64 = np.dtype[np.int64]
type _Float32 = np.dtype[np.float32]
type _Float64 = np.dtype[np.float64]
type _Int = _Int32 | _Int64
type _NonFloat64 = _Int | _Float32
type _Numeric = _NonFloat64 | _Float64

# Eight cases cover the 16 named pairs of {int32, int64, float32, float64},
# with no broad fallback. Precise union behavior belongs to explicit arms.
@type_lookup
class PromoteDType:
    @overload
    def __class_getitem__(
        cls, args: tuple[TypeForm[_Int32], TypeForm[_Int32]], /
    ) -> TypeForm[_Int32]: ...
    @overload
    def __class_getitem__(
        cls, args: tuple[TypeForm[_Int], TypeForm[_Int64]], /
    ) -> TypeForm[_Int64]: ...
    @overload
    def __class_getitem__(
        cls, args: tuple[TypeForm[_Int64], TypeForm[_Int32]], /
    ) -> TypeForm[_Int64]: ...
    @overload
    def __class_getitem__(
        cls, args: tuple[TypeForm[_Float32], TypeForm[_Float32]], /
    ) -> TypeForm[_Float32]: ...
    @overload
    def __class_getitem__(
        cls, args: tuple[TypeForm[_Int], TypeForm[_Float32]], /
    ) -> TypeForm[_Float64]: ...
    @overload
    def __class_getitem__(
        cls, args: tuple[TypeForm[_Float32], TypeForm[_Int]], /
    ) -> TypeForm[_Float64]: ...
    @overload
    def __class_getitem__(
        cls, args: tuple[TypeForm[_Float64], TypeForm[_Numeric]], /
    ) -> TypeForm[_Float64]: ...
    @overload
    def __class_getitem__(
        cls, args: tuple[TypeForm[_NonFloat64], TypeForm[_Float64]], /
    ) -> TypeForm[_Float64]: ...

# After: define `PromoteDType` once and reuse it across two binary ops.
def add[S1: IntTuple, S2: IntTuple, D1, D2](
    x: np.ndarray[S1, D1],
    y: np.ndarray[S2, D2],
) -> np.ndarray[_broadcast_shape(S1, S2), PromoteDType[D1, D2]]: ...
def sub[S1: IntTuple, S2: IntTuple, D1, D2](
    x: np.ndarray[S1, D1],
    y: np.ndarray[S2, D2],
) -> np.ndarray[_broadcast_shape(S1, S2), PromoteDType[D1, D2]]: ...
def keep[S: IntTuple, D](x: np.ndarray[S, D]) -> np.ndarray[S, D]: ...

# Before: intentionally lossy illustrative signatures that retain only `D1`.
def before_add[S1: IntTuple, S2: IntTuple, D1](
    x: np.ndarray[S1, D1],
    y: np.ndarray[S2, Any],
) -> np.ndarray[_broadcast_shape(S1, S2), D1]: ...
def before_sub[S1: IntTuple, S2: IntTuple, D1](
    x: np.ndarray[S1, D1],
    y: np.ndarray[S2, Any],
) -> np.ndarray[_broadcast_shape(S1, S2), D1]: ...
