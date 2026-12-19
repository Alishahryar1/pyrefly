/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use crate::test::util::TestEnv;
use crate::testcase;

fn popen_env() -> TestEnv {
    // https://discuss.python.org/t/typemap-generalizing-overload-semantics/105440
    // The fixture models PIPE vs. no redirection and two known nonempty mode options.
    // An arbitrary int does not prove that a stream is not piped.
    let mut env = TestEnv::one_with_path(
        "popen_model",
        "popen_model.pyi",
        r#"
from typing import Final, IO, Literal, overload
from typing_extensions import TypeForm
from shape_extensions import type_lookup

PIPE: Final[Literal[-1]] = -1

type _Pipe = Literal[-1]
type _RedirectArg = _Pipe | None
type _On = Literal[True] | None
type _Off = Literal[False] | None
type _Utf8 = Literal["utf-8"]
type _Strict = Literal["strict"]

@type_lookup
class ModeOf:
    # A single tuple type carries all four mode inputs.
    @overload
    def __class_getitem__(cls, opts: TypeForm[tuple[_Off, _Off, None, None]], /) -> TypeForm[bytes]: ...
    @overload
    def __class_getitem__(cls, opts: TypeForm[tuple[Literal[True], _On, _Utf8 | None, _Strict | None]], /) -> TypeForm[str]: ...
    @overload
    def __class_getitem__(cls, opts: TypeForm[tuple[_On, Literal[True], _Utf8 | None, _Strict | None]], /) -> TypeForm[str]: ...
    @overload
    def __class_getitem__(cls, opts: TypeForm[tuple[_Off, _Off, _Utf8, _Strict | None]], /) -> TypeForm[str]: ...
    @overload
    def __class_getitem__(cls, opts: TypeForm[tuple[_Off, _Off, _Utf8 | None, _Strict]], /) -> TypeForm[str]: ...

@type_lookup
class StreamOf:
    @overload
    def __class_getitem__(cls, opts: tuple[TypeForm[_Pipe], TypeForm[str]], /) -> TypeForm[IO[str]]: ...
    @overload
    def __class_getitem__(cls, opts: tuple[TypeForm[_Pipe], TypeForm[bytes]], /) -> TypeForm[IO[bytes]]: ...
    @overload
    def __class_getitem__(cls, opts: tuple[TypeForm[None], TypeForm[str | bytes]], /) -> TypeForm[None]: ...

class Popen[Mode, InStream, OutStream, ErrStream]:
    stdin: InStream
    stdout: OutStream
    stderr: ErrStream
    def communicate(self) -> tuple[Mode | None, Mode | None]: ...

    def __init__[
        Text: (Literal[True], Literal[False], None) = None,
        Newlines: (Literal[True], Literal[False], None) = None,
        Encoding: (_Utf8, None) = None,
        Errors: (_Strict, None) = None,
        In: _RedirectArg = None, Out: _RedirectArg = None, Err: _RedirectArg = None,
    ](
        receiver: Popen[
            ModeOf[tuple[Text, Newlines, Encoding, Errors]],
            StreamOf[In, ModeOf[tuple[Text, Newlines, Encoding, Errors]]],
            StreamOf[Out, ModeOf[tuple[Text, Newlines, Encoding, Errors]]],
            StreamOf[Err, ModeOf[tuple[Text, Newlines, Encoding, Errors]]],
        ],
        args: list[str], /, *, text: Text = ..., universal_newlines: Newlines = ...,
        encoding: Encoding = ..., errors: Errors = ...,
        stdin: In = ..., stdout: Out = ..., stderr: Err = ...,
    ) -> None: ...

def __init__(receiver: ModeOf[tuple[None, None, None, None]], /) -> None: ...  # E: Type lookups are only allowed in return annotations

class ReceiverScope:
    def __init__(self, mode: ModeOf[tuple[None, None, None, None]], /) -> None: ...  # E: Type lookups are only allowed in return annotations
    def method(self: ModeOf[tuple[None, None, None, None]], /) -> None: ...  # E: Type lookups are only allowed in return annotations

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
    test_type_lookup_popen_constructor,
    popen_env(),
    r#"
from typing import IO, assert_type
from popen_model import PIPE, Popen

cmd = ["example"]
plain = Popen(cmd)
assert_type(plain, Popen[bytes, None, None, None])
binary = Popen(cmd, stdin=PIPE, text=False)
assert_type(binary.stdin, IO[bytes])
assert_type(binary.stdout, None)
assert_type(binary.communicate(), tuple[bytes | None, bytes | None])
text = Popen(cmd, text=True, stdin=PIPE, stderr=PIPE)
assert_type(text.stdin, IO[str])
assert_type(text.stdout, None)
assert_type(text.stderr, IO[str])
encoded = Popen(cmd, text=False, encoding="utf-8", stdout=PIPE)
assert_type(encoded.stdout, IO[str])
assert_type(Popen(cmd, errors="strict", stderr=PIPE).stderr, IO[str])
assert_type(Popen(cmd, universal_newlines=True, stdin=PIPE).stdin, IO[str])

Popen(cmd, text=False, universal_newlines=True)  # E: Cannot evaluate type lookup

def dynamic(text: bool, fd: int) -> None:
    Popen(cmd, text=text)  # E: not assignable to any of constraints  # E: Cannot evaluate type lookup
    Popen(cmd, stdin=fd)  # E: not assignable  # E: Cannot evaluate type lookup

hinted: Popen[str, IO[str], None, None] = Popen(cmd, text=True, stdin=PIPE)
assert_type(hinted.stdin, IO[str])
# An expected type must not select text mode when no mode argument was supplied.
wrong: Popen[str, None, None, None] = Popen(cmd)  # E: not assignable
"#,
);
