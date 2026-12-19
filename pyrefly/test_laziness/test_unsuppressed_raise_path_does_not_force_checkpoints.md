# Unsuppressed raise path does not force checkpoints

Calling `later()`, whose return type is inferred. Its `with` body writes `x.a = slow()` and
then 99 more attributes of `x`, enough for a checkpoint in the body, before a call that may
raise. The context manager's `__exit__` returns `Literal[False]`, so the exception path out of
the body is dead, and `x` is rebound before the body ends. The checkpoint after the `with`
must not solve the checkpoint on the dead path, so module `c`, which only `slow()` needs, has
no solved keys.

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
    def __exit__(self, t: type[BaseException] | None, e: BaseException | None, b: TracebackType | None) -> Literal[False]: return False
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
c: Exports

(82 builtin demands hidden)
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
a -> b::KeyClassMro(ClassDefId(2846146646163701))
a -> b::KeyClassMetadata(ClassDefId(2846146646163701))
a -> b::KeyAbstractClassCheck(ClassDefId(2846146646163701))
a -> b::KeyClassSynthesizedFields(ClassDefId(2846146646163701))
```
