# Filter a saved Pyrefly check report

## Setup

The base reports one assignment error. The head moves it and adds another copy and an unknown name.

```scrut
$ mkdir -p "$TMPDIR/filter_errors" && \
> cd "$TMPDIR/filter_errors" && \
> printf 'baseline-matching-mode = "column-ordered"\n' > pyrefly.toml && \
> printf 'x: str = 1\n' > a.py && \
> $PYREFLY check --baseline base.baseline.json --update-baseline --summary=none --output-format=omit-errors 2>/dev/null; \
> $PYREFLY check --output-format=json --output=base.json --summary=none 2>/dev/null; \
> printf '\nx: str = 1\ny: str = 1\nprint(missing)\n' > a.py && \
> $PYREFLY check --output-format=json --output=head.json --summary=none 2>/dev/null; \
> printf 'x: str = 1\n' > a.py
[0]
```

## A live check uses its configured matching mode

```scrut {output_stream: stdout}
$ cd "$TMPDIR/filter_errors" && $PYREFLY filter-errors head.json --against-current-check
ERROR a.py:3:10-11: * [bad-assignment] (glob)
ERROR a.py:4:7-14: * [unknown-name] (glob)
[1]
```

## A baseline uses its recorded matching mode without finding a project config

```scrut {output_stream: stdout}
$ cd "$TMPDIR/filter_errors" && \
> printf 'invalid TOML\n' > pyrefly.toml && \
> $PYREFLY filter-errors head.json --against-baseline base.baseline.json
ERROR a.py:3:10-11: * [bad-assignment] (glob)
ERROR a.py:4:7-14: * [unknown-name] (glob)
[1]
```

## Saved reports use the default mode unless it is overridden

In column mode, the one base row matches both assignment errors. Ordered matching leaves one copy.

```scrut {output_stream: stdout}
$ cd "$TMPDIR/filter_errors" && $PYREFLY filter-errors head.json --against-errors base.json
ERROR a.py:4:7-14: * [unknown-name] (glob)
[1]
```

```scrut {output_stream: stdout}
$ cd "$TMPDIR/filter_errors" && \
> $PYREFLY filter-errors head.json --against-errors base.json --matching-mode column-ordered --output-format json | $JQ -c '[.errors[] | [.line, .name]]'
[[3,"bad-assignment"],[4,"unknown-name"]]
[0]
```

## No remaining errors exits with status 0

```scrut {output_stream: stdout}
$ cd "$TMPDIR/filter_errors" && $PYREFLY filter-errors base.json --against-errors head.json
[0]
```

## Unmatched warnings are printed but do not fail file-based comparisons

```scrut {output_stream: stdout}
$ cd "$TMPDIR/filter_errors" && \
> $JQ '.errors |= (map(select(.name == "unknown-name")) | map(.severity = "warn"))' head.json > warnings.json && \
> $PYREFLY filter-errors warnings.json --against-baseline base.baseline.json --output-format json > filtered.json && \
> $JQ -c '[.errors[].severity]' filtered.json && \
> $PYREFLY filter-errors warnings.json --against-errors base.json --output-format json > filtered.json && \
> $JQ -c '[.errors[].severity]' filtered.json
["warn"]
["warn"]
[0]
```
