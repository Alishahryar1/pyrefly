# Copyright (c) Meta Platforms, Inc. and affiliates.
#
# This source code is licensed under the MIT license found in the
# LICENSE file in the root directory of this source tree.

# Deleting an attribute leaves the object bound: every use of `self` and `foo` refers to the
# parameter.


class Foo:
    a = 1
    b = 2


class Bar(Foo):
    def baz(self):
        del self.a
        return self

    def qux(self):
        del self.a, self.b
        return self


def quux(foo):
    del foo.attr
    return foo
