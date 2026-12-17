/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use pyrefly_python::ignore::TypeIgnoreUnknownTagBehavior as UnknownTagBehavior;

use crate::state::require::Require;
use crate::test::util::TestEnv;
use crate::testcase;

testcase!(
    test_invalid_ignore_syntax_collection,
    r#"
x: int = ""  # pyrefly: ignoree  # E: is not assignable  # E: Invalid ignore comment
x = 1  # pyrefly: ignore[]  # E: Empty error-code list
x = 1  # pyrefly: ignore[,]  # E: Empty error-code list
x = 1  # pyrefly: ignore[bad-assignment  # E: Unterminated
"#,
);

testcase!(
    test_ignore_prefix_type_alias_comments,
    r#"
ignore1 = int
ignoree = int
ignored_type = int
x = 1  # type:ignore1
x = 1  # type: ignoree
x = 1  # type: ignored_type
"#,
);

testcase!(
    test_invalid_ignore_disabled_tool_preserves_unknown,
    TestEnv::new().enable_unknown_from_error_error(),
    r#"
from _no_such_module import f  # E: Cannot find module
x = f(  # E: unknown because it comes from an error
    # pyright: ignoree
)
"#,
);

testcase!(
    test_pyrefly_suppression,
    r#"
def foo() -> str:
  # pyrefly: ignore
  return 1
"#,
);

testcase!(
    test_pyrefly_suppression_pass_comment,
    r#"
def foo() -> str:
  # pyrefly: ignore
  # some explanation about the ignore
  # some other explanation about the ignore
  return 1
"#,
);

testcase!(
    test_pyrefly_suppression_stop_at_empty_line,
    r#"
def foo() -> str:
  # pyrefly: ignore

  return 1  # E: not assignable
"#,
);

testcase!(
    test_pyrefly_top_level_ignore,
    r#"
# pyrefly: ignore-errors
3 + "3"
3 + "3"
"#,
);

testcase!(
    test_pyrefly_top_level_ignore_typed,
    r#"
# pyrefly: ignore-errors[bad-assignment]
x: int = "x"
3 + "3"  # E:
"#,
);

// A typed file-level directive is only honored in the preamble; placed after code
// it is inert (the error on the following line is still reported) and additionally
// flagged with a `misplaced-ignore` warning on the directive line.
testcase!(
    test_pyrefly_top_level_ignore_typed_not_at_top,
    r#"
x: int = "x"  # E:
# pyrefly: ignore-errors[bad-assignment]  # E: has no effect here
y: int = "y"  # E:
"#,
);

// A blanket file-level directive after code is inert and flagged as misplaced.
testcase!(
    test_pyrefly_misplaced_ignore_errors_blanket,
    r#"
x: int = "x"  # E:
# pyrefly: ignore-errors  # E: has no effect here
y: int = "y"  # E:
"#,
);

// A correctly-placed top-of-file directive suppresses everything and produces
// no `misplaced-ignore` warning.
testcase!(
    test_pyrefly_misplaced_ignore_errors_top_of_file_ok,
    r#"
# pyrefly: ignore-errors
x: int = "x"
y: int = "y"
"#,
);

// A file-level directive may carry an explanatory comment.
testcase!(
    test_pyrefly_ignore_errors_with_trailing_comment,
    r#"
# pyrefly: ignore-errors  # This module predates type annotations.
x: int = "x"
"#,
);

// A directive after the module docstring is still at the top of the file, whatever the
// docstring's quotes.
testcase!(
    test_pyrefly_ignore_errors_after_one_line_docstring,
    r#"
"Docstring."
# pyrefly: ignore-errors
x: int = "x"
"#,
);

// Only the first statement is the docstring, so a directive after a second string is misplaced.
testcase!(
    test_pyrefly_misplaced_ignore_errors_after_second_string,
    r#"
"Docstring."
"Not a docstring."
# pyrefly: ignore-errors  # E: has no effect here
x: int = "x"  # E:
"#,
);

testcase!(
    test_pyrefly_top_level_ignore_wrong_same_line,
    r#"
3 + "3" # pyrefly: ignore-errors # E:
3 + "3" # E:
"#,
);

testcase!(
    test_pyrefly_top_level_ignore_wrong_own_line,
    r#"
3 + "3" # E:
# pyrefly: ignore-errors # E: has no effect here
3 + "3" # E:
"#,
);

testcase!(
    test_pyrefly_suppression_typed,
    r#"
def foo() -> str:
  # pyrefly: ignore[bad-return]
  return 1
"#,
);

testcase!(
    test_pyrefly_suppression_typed_inline,
    r#"
def foo() -> str:
  return 1  # pyrefly: ignore[bad-return]
"#,
);

testcase!(
    test_pyrefly_suppression_after_multiline_fstring_expression,
    r#"
_ = f'start{"""message
"""}end'
y: int = "hello"  # pyrefly: ignore[bad-assignment]
z: int = "world"  # E: not assignable
"#,
);

testcase!(
    test_pyrefly_suppression_typed_wrong_type,
    r#"
def foo() -> str:
  # pyrefly: ignore[bad-assignment]
  return 1 # E: Returned type `Literal[1]` is not assignable to declared return type `str`
"#,
);

testcase!(
    test_pyrefly_suppression_typed_inline_wrong_type,
    r#"
def foo() -> str:
  return 1  # pyrefly: ignore[bad-assignment]  # E: Returned type `Literal[1]` is not assignable to declared return type `str`
"#,
);

testcase!(
    test_pyrefly_suppression_typed_bad_type,
    r#"
def foo() -> str:
  # pyrefly: ignore[bad-]
  return 1 # E: Returned type `Literal[1]` is not assignable to declared return type `str`
"#,
);

testcase!(
    test_pyrefly_suppression_typed_empty,
    r#"
def foo() -> str:
  # pyrefly: ignore[]  # E: Empty error-code list
  return 1 # E: Returned type `Literal[1]` is not assignable to declared return type `str`
"#,
);

testcase!(
    test_pyrefly_suppression_typed_whitespace_variation,
    r#"
def foo() -> str:
  #   pyrefly:    ignore   [  bad-return  ]
  return 1
"#,
);

testcase!(
    test_pyrefly_suppression_typed_multiple_codes,
    r#"
def foo() -> str:
  # pyrefly: ignore[bad-return, bad-assignment]
  return 1
"#,
);

testcase!(
    test_pyrefly_suppression_typed_multiple_valid_codes,
    r#"
def foo() -> str:
  # pyrefly: ignore[bad-return]
  # pyrefly: ignore[bad-argument-type]
  return len(1)
"#,
);

testcase!(
    test_pyrefly_suppression_typed_multiple_codes_line,
    r#"
def foo() -> str:
  # pyrefly: ignore[bad-return] # pyrefly: ignore[bad-argument-type]
  return len(1)
"#,
);

testcase!(
    test_ignore_whitespace,
    r#"
x0: int = "hello" #type:ignore
x1: int = "hello" # type:ignore
x2: int = "hello" #type: ignore
x3: int = "hello" # type: ignore
x4: int = "hello" # type:  ignore
x5: int = "hello" #  type:  ignore    # more
"#,
);

testcase!(
    test_ignore,
    r#"
x: int = "1"  # type: ignore

# type: ignore
y: int = "2"

z: int = "3"  # E: `Literal['3']` is not assignable to `int`
"#,
);

testcase!(
    test_type_ignore_unrecognized_code_does_not_suppress,
    TestEnv::new().with_type_ignore_unknown_tag_behavior(UnknownTagBehavior::NoEffect),
    r#"
def func(x: int) -> None:
    pass

func(x="hello")  # type: ignore[this-is-not-a-real-error]  # E: Argument `Literal['hello']` is not assignable to parameter `x` with type `int`
"#,
);

testcase!(
    test_type_ignore_unprefixed_pyrefly_code_does_not_suppress,
    TestEnv::new().with_type_ignore_unknown_tag_behavior(UnknownTagBehavior::NoEffect),
    r#"
def func(x: int) -> None:
    pass

func(x="hello")  # type: ignore[bad-argument-type]  # E: Argument `Literal['hello']` is not assignable to parameter `x` with type `int`
"#,
);

testcase!(
    test_type_ignore_pyrefly_prefixed_code_suppresses,
    r#"
def func(x: int) -> None:
    pass

func(x="hello")  # type: ignore[pyrefly:bad-argument-type]
"#,
);

testcase!(
    test_type_ignore_mixed_tool_codes_suppresses_pyrefly_code,
    r#"
def func(x: int) -> None:
    pass

func(x="hello")  # type: ignore[arg-type, pyrefly:bad-argument-type]
"#,
);

testcase!(
    test_type_ignore_unknown_tag_downgrades_to_warning,
    TestEnv::new().with_type_ignore_unknown_tag_behavior(UnknownTagBehavior::DowngradeToWarning),
    r#"
def func(x: int) -> None:
    pass

func(x="hello")  # type: ignore[arg-type]  # E: Argument `Literal['hello']` is not assignable to parameter `x` with type `int`
"#,
);

testcase!(
    test_type_ignore_unknown_tag_suppresses_by_default,
    r#"
def func(x: int) -> None:
    pass

func(x="hello")  # type: ignore[arg-type]
"#,
);

testcase!(
    test_type_ignore_mismatched_pyrefly_tag_is_not_affected_by_unknown_tag_behavior,
    TestEnv::new().with_type_ignore_unknown_tag_behavior(UnknownTagBehavior::Suppress),
    r#"
def func(x: int) -> None:
    pass

func(x="hello")  # type: ignore[pyrefly:bad-return]  # E: Argument `Literal['hello']` is not assignable to parameter `x` with type `int`
"#,
);

testcase!(
    test_ignore_attachment,
    r#"
# type: ignore
w: int = "0"

x: int = "1"  # type: ignore
y: int = "2"  # E: is not assignable
"#,
);

testcase!(
    test_pyrefly_suppression_fstring_above,
    r#"
def foo() -> str:
  # pyrefly: ignore
  return f"""
result: {1 + "a"}
"""
"#,
);

testcase!(
    test_pyrefly_suppression_fstring_inline_end,
    r#"
def foo() -> str:
  return f"""
result: {1 + "a"}
"""  # pyrefly: ignore
"#,
);

testcase!(
    test_pyrefly_suppression_fstring_typed,
    r#"
def foo() -> str:
  # pyrefly: ignore[unsupported-operation]
  return f"""
result: {1 + "a"}
"""
"#,
);

testcase!(
    test_pyrefly_suppression_nested_fstring_single_line_inner,
    r#"
def foo() -> str:
  # pyrefly: ignore
  return f"""
result: {f"{1 + 'a'}"}
"""
"#,
);

testcase!(
    test_pyrefly_suppression_nested_fstring_multi_line_inner,
    r#"
def foo() -> str:
  # pyrefly: ignore
  return f"""
result: {f'''
{1 + "a"}
'''}
"""
"#,
);

testcase!(
    test_pyrefly_suppression_consecutive_fstrings_above_first,
    r#"
def foo():
  # pyrefly: ignore
  f"""hello"""
  f"result: {1 + "a"}"  # E: is not supported
"#,
);

testcase!(
    test_pyrefly_suppression_consecutive_fstrings_above_second,
    r#"
def foo():
  f"""hello"""
  # pyrefly: ignore
  f"result: {1 + "a"}"
"#,
);

testcase!(
    test_pyrefly_suppression_fstring_embedded_comment,
    r#"
def foo() -> str:
  return f"""
# pyrefly: ignore
result: {1 + "a"}  # E: is not supported
"""
"#,
);

testcase!(
    test_pyrefly_suppression_backslash_continuation_above,
    r#"
# pyrefly: ignore
x: str = 1 + \
    "a"
"#,
);

testcase!(
    test_pyrefly_suppression_backslash_continuation_middle_line,
    r#"
# pyrefly: ignore
x: int = \
    "a" + \
    2
"#,
);

testcase!(
    test_pyrefly_suppression_implicit_string_concat,
    TestEnv::new().with_run_require(Require::Errors),
    r#"
from typing import Any

def test(d: dict[str, Any] | str) -> None:
    x = (
        # pyrefly: ignore [bad-index]
        f"{d['foo']}\n"
        f"{d['bar']}"
    )
"#,
);

testcase!(
    test_pyrefly_top_level_ignore_after_docstring,
    r#"
"""Module docstring."""
# pyrefly: ignore-errors
3 + "3"
3 + "3"
"#,
);

testcase!(
    test_pyrefly_top_level_ignore_after_multiline_docstring,
    r#"
"""
Module docstring.
"""
# pyrefly: ignore-errors
3 + "3"
3 + "3"
"#,
);

testcase!(
    test_inner_line_ignore_in_dead_suite,
    TestEnv::new().enable_inactive_code_error(),
    r#"
from typing import TYPE_CHECKING

if not TYPE_CHECKING:
    print(1)  # E: This code is inactive
    print(2)  # pyrefly: ignore[inactive-code]
    print(3)

def f() -> None:
    return
    print(1)  # E: This code is unreachable
    print(2)  # pyrefly: ignore[unreachable]
    print(3)
"#,
);

// These closing-line ignores work in mypy, pyright, and ty.
testcase!(
    bug = "A suppression is honored only on a diagnostic's first line",
    test_pyrefly_suppression_on_last_line_of_diagnostic,
    r#"
def f(a: str, b: str) -> None: ...
f(  # E: Missing argument `b` in function `f`
    "x",
)  # pyrefly: ignore

class C: ...

w = (  # E: Object of class `C` has no attribute `nope`
    C()
).nope  # type: ignore
"#,
);

testcase!(
    bug = "An ignore on the member line does not cover a multiline receiver span",
    test_multiline_missing_member_ignore,
    TestEnv::new().enable_unused_ignore_errors(),
    r#"
class C:
    def __init__(self, value: int) -> None: ...

C(  # E: has no attribute `missing`
    "wrong",  # type: ignore
).missing

C(  # E: has no attribute `missing`
    0,  # type: ignore
).missing

C(  # E: has no attribute `missing`
    0,
).missing  # type: ignore
"#,
);

testcase!(
    bug = "An ignore on the ParamSpec annotation does not cover the function diagnostic",
    test_multiline_paramspec_ignore,
    r#"
from typing import Callable, ParamSpec
P = ParamSpec("P")
Q = ParamSpec("Q")

def only_args(  # E: `ParamSpec` *args and **kwargs must be used together
    callback: Callable[P, int],
    *args: P.args,
) -> None:
    value: int = "wrong"  # type: ignore

def only_kwargs(  # E: `ParamSpec` *args and **kwargs must be used together
    callback: Callable[P, int],
    **kwargs: P.kwargs,  # type: ignore
) -> None: ...

def mismatched(  # E: *args and **kwargs must come from the same `ParamSpec`
    a: Callable[P, int],
    b: Callable[Q, int],
    *args: P.args,
    **kwargs: Q.kwargs,
) -> None:
    value: int = "wrong"  # type: ignore
"#,
);

// A comment past the end of the diagnostic's range is not a suppression for it, which
// is what mypy and ty do as well.
testcase!(
    test_pyrefly_suppression_below_diagnostic_range,
    r#"
z = (
    1  # E: `+` is not supported between `Literal[1]` and `Literal['a']`
    + "a"
)  # pyrefly: ignore
"#,
);

// Pyrefly and mypy report a dict display's mismatches per entry, so a diagnostic's
// range covers only the entry's own line and a comment below the display is outside
// it; neither suppresses here. pyright and ty report one diagnostic for the whole
// display, whose range reaches the closing brace, which is why a comment there works
// for them. Moving such a comment onto the entry it is meant for is a migration step
// when porting suppressions from those checkers, not a difference in where a comment
// attaches.
testcase!(
    test_pyrefly_suppression_below_multiline_dict_display,
    r#"
x: dict[str, str] = {
    1: 2,  # E: `Literal[1]` is not assignable to dict key type `str`  # E: `Literal[2]` is not assignable to dict value type `str`
}  # type: ignore
"#,
);
