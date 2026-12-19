# Suppressed raise path forces checkpoints

As `test_unsuppressed_raise_path_does_not_force_checkpoints`, but the context manager's
`__exit__` returns `Literal[True]`, so the exception path out of the body is live: its
attribute writes reach the return, and module `c` is solved for `slow()`.

## Files

`a.py`:
```python
from b import Foo, later
x = later(Foo(), Foo())
```

`b.py`:
```python
from types import TracebackType
from typing import Literal, Self
from c import slow
class Manager:
    def __enter__(self) -> Self: return self
    def __exit__(self, t: type[BaseException] | None, e: BaseException | None, b: TracebackType | None) -> Literal[True]: return True
class Foo:
    a: int = 0
    b: int = 0
def boom() -> None: ...
def later(x: Foo, y: Foo):
    with Manager():
        x.a = slow()
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        x.b = 0
        boom()
        x = y
    return x.a
```

`c.py`:
```python
def slow() -> int:
    return 1
```

## Check `a.py`

```expected
a: Solutions
b: Answers
c: Answers

(211 builtin demands hidden)
a -> b::Exports(is_special_export)
a -> b::Load(module_exists)
a -> b::Exports(export_exists)
a -> b::Exports(is_implicit_reexport)
a -> b::Exports(get_deprecated)
a -> b::KeyExport(Name("Foo"))
  b -> c::Exports(is_special_export)
a -> b::KeyExport(Name("later"))
  b -> types::Exports(export_exists)
  b -> types::Exports(is_implicit_reexport)
  b -> types::Exports(get_deprecated)
  b -> types::KeyExport(Name("TracebackType"))
  b -> types::KeyClassDeprecation(ClassDefId(1333113786835294))
  b -> c::Exports(export_exists)
  b -> c::Exports(is_implicit_reexport)
  b -> c::Exports(get_deprecated)
  b -> c::KeyExport(Name("slow"))
a -> b::KeyClassMro(ClassDefId(2846146646163701))
a -> b::KeyClassMetadata(ClassDefId(2846146646163701))
a -> b::KeyAbstractClassCheck(ClassDefId(2846146646163701))
a -> b::KeyClassSynthesizedFields(ClassDefId(2846146646163701))
```
