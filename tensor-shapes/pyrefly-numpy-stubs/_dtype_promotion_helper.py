# Copyright (c) Meta Platforms, Inc. and affiliates.
#
# This source code is licensed under the MIT license found in the
# LICENSE file in the root directory of this source tree.

"""Runtime helpers for the isolated NumPy binary dtype-promotion example."""

from __future__ import annotations

from typing import Any


def add(x: Any, y: Any) -> Any:
    return x + y


def sub(x: Any, y: Any) -> Any:
    return x - y


def keep(x: Any) -> Any:
    return x


def before_add(x: Any, y: Any) -> Any:
    return x + y


def before_sub(x: Any, y: Any) -> Any:
    return x - y
