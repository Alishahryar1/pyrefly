# Tests for `pyrefly filter-errors --against-current-check`

## Setup

The head revision moves the `bad-assignment` of the base down a line, adds a second copy
of it, changes the `bad-return` into an `unknown-name`, and adds a new file with an error.
The head check saves its errors, and the project then goes back to the base revision.

```scrut
$ mkdir -p $TMPDIR/only_introduced && \
> cd $TMPDIR/only_introduced && \
> printf 'baseline-matching-mode = "column-ordered"\n' > pyrefly.toml && \
> printf 'import os\nx: str = 1\ny: str = 1\ndef f() -> int: return undefined\n' > a.py && \
> printf 'z: int = ""\n' > b.py && \
> $PYREFLY check --output-format=json --output=head.json --summary=none 2>/dev/null; \
> printf 'x: str = 1\ndef f() -> int: return ""\n' > a.py && \
> rm b.py
[0]
```

## The ordered mode reports the added copy, the changed kind, and the new file

The moved `bad-assignment` matches the base error, so only the copy on line 3 is new.

```scrut {output_stream: stdout}
$ cd $TMPDIR/only_introduced && \
> $PYREFLY filter-errors head.json --against-current-check
ERROR a.py:3:10-11: * [bad-assignment] (glob)
ERROR a.py:4:24-33: * [unknown-name] (glob)
ERROR b.py:1:10-12: * [bad-assignment] (glob)
[1]
```

## A set-based mode hides the added copy

Under `column`, one base error covers every head error with its key.

```scrut {output_stream: stdout}
$ cd $TMPDIR/only_introduced && \
> printf 'baseline-matching-mode = "column"\n' > pyrefly.toml && \
> $PYREFLY filter-errors head.json --against-current-check
ERROR a.py:4:24-33: * [unknown-name] (glob)
ERROR b.py:1:10-12: * [bad-assignment] (glob)
[1]
```

## The introduced errors can be written as JSON

```scrut {output_stream: stdout}
$ cd $TMPDIR/only_introduced && \
> printf 'baseline-matching-mode = "column-ordered"\n' > pyrefly.toml && \
> $PYREFLY filter-errors head.json --against-current-check --output-format=json | $JQ -c '[.errors[] | [.path, .line, .name]]'
[["a.py",3,"bad-assignment"],["a.py",4,"unknown-name"],["b.py",1,"bad-assignment"]]
[0]
```

## Nothing introduced exits with status 0

```scrut {output_stream: stdout}
$ cd $TMPDIR/only_introduced && \
> $PYREFLY check --output-format=json --output=base.json --summary=none 2>/dev/null; \
> $PYREFLY filter-errors base.json --against-current-check
[0]
```

## An error that a baseline suppressed in both checks still counts once

Both revisions have a checked-in baseline with the `bad-assignment` on line 1, and the
head adds a copy on line 2. Each check leaves out the error the baseline covers, so the
copy is reported.

```scrut {output_stream: stdout}
$ mkdir -p $TMPDIR/only_introduced_baselined && \
> cd $TMPDIR/only_introduced_baselined && \
> printf 'baseline = "baseline.json"\nbaseline-matching-mode = "column-ordered"\n' > pyrefly.toml && \
> printf 'x: str = 1\n' > a.py && \
> $PYREFLY check --update-baseline --summary=none --output-format=omit-errors 2>/dev/null; \
> printf 'x: str = 1\ny: str = 1\n' > a.py && \
> $PYREFLY check --output-format=json --output=head.json --summary=none 2>/dev/null; \
> printf 'x: str = 1\n' > a.py && \
> $PYREFLY filter-errors head.json --against-current-check
ERROR a.py:2:10-11: * [bad-assignment] (glob)
[1]
```
