# Lowering to CIL

Part of [SPEC.md](../SPEC.md).

## 10. Lowering to CIL

Implemented by `sabiko_codegen` (textual IL assembled by `ilasm`; decision 3).

### Enums

Enums (decision 57). An enum is a top-level `public sequential ansi sealed` value type like
a struct: a field `Tag` (`Tag_` if a variant is called `Tag`) holding the variant's
discriminant, `int32` unless a discriminant needs `int64`, then one public field per
variant that has fields, named after the variant, of a nested `sequential` value type
`<Variant>Payload` (decision 59) holding the variant's fields (a struct variant's by name, a tuple variant's
as `Item1`, `Item2`, ...). Payloads do not overlap yet (decision 15). An enum without
variants still has its `Tag`. C# reads `Shape::Rect { W, H }` as `s.Tag == 2` and
`s.Rect.W`. A variant value is built in place like a struct literal: `initobj`, the tag,
then each payload field through `ldflda` of the payload; a downcast place `(e as V).F` is
`ldflda E::V` then the field; `discriminant(e)` loads the tag and widens it to `native
int`; a fieldless enum cast with `as` loads the tag of the value and converts it like an
integer of the tag's type. A `switchInt` on a discriminant compares with each target in
turn. Drop glue of an enum with drop glue calls its own `drop` (if any), then one helper
per variant with droppable fields, which returns at once unless the enum holds its
variant and otherwise drops the variant's fields in order, each step protected like a
struct's. Fake borrows (match guards) emit nothing and their temporaries have no local.

### Methods

Methods (decision 53). Every function of a struct's `impl` blocks, method or not, is a
`public static` method of the struct's own value type, its receiver the first parameter:
`&self` is `[in] valuetype P&` with `IsReadOnlyAttribute`, `&mut self` a `valuetype P&`,
`self` a `valuetype P`, as any parameter of those types (decision 32). A call, method
syntax or `P::Name(..)`, is a direct `call ... 'P'::'Name'(..)`. A field and a method of
one name coexist (CLI member names are per kind). `Main` is the entry point only as a free
function.

### Generics and traits

Generic code is monomorphised in the compiler (decision 82); no .NET generic type or method
is emitted for it. Each instance that `Main` or another non-generic function reaches is
lowered with its arguments substituted and named after them: a generic type is a value type
of its own (`'Pair<i32, bool>'`, the prelude's `'core::Option<u8>'`), a generic function a
static method in the class of its function (`'Id<i32>'`). A trait has no representation
either. A function of a trait `impl` block is a static method of the module class, named
after the type and the trait (`'<i32 as T>::G'`; `drop` is the exception, see Drops), and
every trait call is a direct `call` to it.

### Assembly and module layout

Assembly and module layout. One source file is one assembly and one module, named after
the file stem; the assembly references `System.Runtime` and `Sabiko.Runtime`. Each `struct`
is a top-level `public sequential ansi sealed` value type extending `System.ValueType`
with one public field per Sabiko field in declaration order (an empty struct gets
`.size 1`). Functions are `public static` methods of one `public abstract sealed` class
named after the module in PascalCase (`hello.sabi` gives `Hello`; `Module` is appended if a
struct has that name). `const` items have no representation: their values are inlined,
except arrays, which are static fields (below, decision 124).
Every user identifier is quoted in the IL. ilasm takes a class, field or method name of at
most 1023 bytes: a longer one, an instance's (`D<((i32, i32), (i32, i32))>` grows fast) or
an identifier's own, is written as its first 200 bytes, `~` and the 128-bit FNV-1a hash of
the whole name in hex, the same on every build and platform; C# sees it by that name
(decision 119). An executable additionally has a private
`<EntryPoint>` method (§7) that calls `Main`, which must take no parameters and return
`()` (E0501).

### Types

Types. `i8 i16 i32 i64 isize` are `int8 int16 int32 int64 native int`; `u8 u16 u32 u64
usize` are `uint8 uint16 uint32 uint64 native uint`; `i128`/`u128` are the value types
`System.Int128`/`System.UInt128` (decision 42); `f32`/`f64` are `float32`/`float64`;
`bool` is `bool`; `char` is `char` (a UTF-16 code unit, decision 31); a struct is
`valuetype Name`. `&T` and `&mut T` are managed pointers `T&`; in signatures an `&T`
parameter is `[in]` and an `&T` return carries
`modreq(System.Runtime.InteropServices.InAttribute)`, and the parameter (or the return
value) has the `IsReadOnlyAttribute` custom attribute, so C# sees `in T` and `ref readonly
T`, as C# itself emits them for a non-virtual method (decision 59);
`&mut T` is a plain `ref T`. An enum (decisions 15 and 57, names by decision 59) is a
`sequential` value type with a `Tag` field (`int32`, or `int64` when a discriminant needs
it; `Tag_` when a variant is called `Tag`) holding the discriminant, then one field per
variant with fields, named after the variant, of a nested value type `<Variant>Payload`
(`_` appended while that names another member) holding a struct variant's fields by name
and a tuple variant's as `Item1`, `Item2`, ...; C# reads `Shape::Rect { W, H }` as
`s.Tag` and `s.Rect.W` (`tests/interop/enum_layout`). `&str` is `System.ReadOnlySpan<char>` by value. A tuple
(decision 52) is a `System.ValueTuple` instantiation, as in C#: arities 1 to 7 hold their
elements in `Item1`..`Item7`, a longer tuple is the eight-parameter `ValueTuple` whose
`Rest` holds the tuple of the remaining elements (`t.7` is `t.Rest.Item1`); a tuple with a
reference anywhere among its elements (also `&str`, or a nested tuple holding one) cannot
be a generic argument and is instead a `ref struct` (`IsByRefLikeAttribute`) generated
into the module, named after the Sabiko type (`'(&mut i64, &i64)'`), with fields
`Item1`..`ItemN` and a constructor taking the elements. `()` is `void` as a return type;
where a `()` value must be stored (a parameter, a struct field, a tuple element) it is a
`Sabiko.Runtime.Unit`, an empty struct; locals and temporaries of type `()`, `!`, a
reference to `!` (`&!`, `&&!`, ...) or a tuple with such an element have no storage
(decisions 32, 44 and 52), and assignments to them are dropped. No `()` value is ever
loaded or stored; a call or tuple-constructor argument of type `()` loads a zero-initialised
`Unit` local instead. A reference to `()` (`&()`, `&mut ()`, `&&()`, ...) is lowered
exactly as `()` is (decision 64): it has one observable value, so it has no storage in a
local, is a `Unit` as a parameter or tuple element and `void` as a return type, and a read
through it reads nothing. `!` and references to it are lowered the same way where a
generic instance needs storage for one (decision 103): the `Some` payload of an
`Option<&!>` or `Option<!>`, the `Err` payload of a `Result<i32, !>`, a field of a user
`W<!>` and a parameter of `F::<!>` are `Unit`s nothing writes or reads. A tuple or array
with an uninhabited element keeps its layout there (`(i32, !)` is
``ValueTuple`2<int32, Unit>``, `[!; 2]` an inline array of `Unit`). Code that reads a value
of an uninhabited type never runs, and a block ends at the first such read (MIR, after
copy forwarding): the read becomes a mention of the indexed places read up to it, so their
bounds checks still run (`e[i]` for `e: [!; 0]` panics, as in rustc), then `unreachable`.
That covers the arm of a match on a `!` payload (`Some(x) => PrintLine(x)` on an
`Option<!>`) and the code an instance at `!` holds for a value that cannot exist
(`Some(v) => Consume((1, v))`); no argument or operand of an uninhabited type reaches
code generation (a call whose result is `!` still does), which the MIR validator checks
after the pass. A part with a value of an uninhabited place without storage (`p.0` for a
local `p: (i32, !)`, `r.0` for `r: &(i32, !)`, `a.len()` for `a: [!; 2]`) is reached
through a scratch local of the place's type; it never runs either.

### References to references

References to references (#11, decision 64). The CLR has no pointer to a managed pointer,
and a managed pointer can be neither a generic argument nor a field of anything but a
`ref struct`. A reference that something else points at, or that a tuple holds, is
therefore kept in a wrapper generated into the module: `Ref<T>` (`'Ref`1'`) for a shared
reference and `RefMut<T>` (`'RefMut`1'`) for a mutable one, each a `readonly ref struct`
with one `initonly` field `Value`, a managed pointer to `T` (`ref readonly T` and `ref T`
to C#, the former marked with `IsReadOnlyAttribute`), and a constructor taking that
pointer. The type parameter is `byreflike` (C#'s `allows ref struct`), so wrappers nest:
`T` is the referent's own storage type, itself a wrapper for `&&&i32`
(`Ref<Ref<int32>>`). The wrapper is the storage of a reference place in three cases: a
local holding a reference that some borrow (not a guard's fake borrow) takes the address
of (`let rr = &r;`, `&mut r`, also a two-phase borrow), which is declared as the wrapper;
a parameter likewise borrowed, which keeps its `T&` (`[in] T&`) type in the signature and
is copied into a wrapper local on entry (`ldarg; newobj; stloc`); and every tuple element
of reference type, so a tuple with references (decision 52) has `Ref<T>`/`RefMut<T>`
fields while its constructor still takes the managed pointers and wraps them. A reference
to a reference is then a managed pointer to a wrapper (`&&i32` is `Ref<int32>&`, `[in]` as
a parameter like any `&T`), and the place it points to is a wrapper. Reading a reference
from a wrapper place loads the wrapper's address (`ldloca`, `ldflda`, or the outer
pointer) and its `Value` (`ldfld !0& valuetype 'Ref`1'<int32>::'Value'`); writing one
builds a new wrapper (`newobj`) and stores it whole over the old one (`stloc`, `stfld`,
`stobj`), so nothing writes `Value` after construction. Other reference locals and
parameters stay plain managed pointers. `&str` and `&[T]` are span values, not pointers, so
`&&str` is a managed pointer to a `ReadOnlySpan<char>` and needs no wrapper (a wrapper
appears at `&&&str`). An array or slice element of reference type is held in its wrapper
too (decision 77, below).

### Arrays and slices

Arrays and slices (#9, decision 61). An array type `[T; N]` is a value type generated into
the module and named after the Sabiko type (`'[i32; 3]'`): for `N > 0` a `sequential`
struct with one field `Element` of type `T` and `[InlineArray(N)]`, which makes the
runtime lay out `N` elements (C# 12's inline arrays; the same layout as C#'s fixed-size
buffers); for `N = 0` an empty struct (the runtime rejects an inline array of length 0).
A reference to an array is a managed pointer to that struct (`'[i32; 3]'&`, `[in]` when
shared, as for any `&T`). `&[T]` is `System.ReadOnlySpan<T>` and `&mut [T]` is
`System.Span<T>`, by value, as for `&str`. An element is reached through a span over the
array's elements, `MemoryMarshal.CreateSpan(ref a.Element, N)`, or over the slice itself,
and the span's `get_Item`; before that, the index (a `native uint`) is compared, unsigned,
with the length widened by `conv.i` (the shape after which RyuJIT drops the span's own
check in a `while i < s.len()` loop), and a failure calls
`Sabiko.Runtime.Checks::IndexOutOfBounds(native uint len, native uint index, string
location)`, which panics with rustc's `index out of bounds: the len is {len} but the index
is {index}` at the indexing expression's location, in release builds too. An element a
slice pattern matches (decision 123) is reached without a check: the pattern's length test,
`Length` compared with the number of elements it asks for, precedes it (an array needs
none). It is `Unsafe.Add(ref a.Element, i)` in an array and `get_Item` in a slice, at
`Length - i` when counted from the end; `rest @ ..` of a slice is the span's `Slice`, and of
an array a `[T; M]` in place, `Unsafe.As<T, '[T; M]'>` of its first element. Every use of an
element place checks its indices: reads, writes, borrows and `let _ = a[i];`. An array
literal is built in a scratch local through a span; `[x; N]` reads `x` once and fills the
elements with `Span<T>.Fill`, or is `initobj` for a zero constant. Unsizing (`&[T; N]` to
`&[T]`) is `CreateReadOnlySpan`/`CreateSpan` over the array's elements; `&mut [T]` to
`&[T]` is `Span<T>`'s implicit conversion. `.len()` of an array is the constant `N`, of a
slice the span's `Length`. A constant of array type is a static field `Value` of a class of
its own (`'const N'`), filled by its static constructor from the method `Build`; equal
constants from one source share it. A use loads the field, or its address where the value is
only read, so `T[i]` copies nothing. An array holding strings cannot be in a static field:
`Build` is called at each use (decision 124). An array with drop glue gets glue that drops its elements first
to last, each in a protected region whose `fault` handler drops the remaining ones. Not
lowered yet (E0500): arrays longer than `int32::MAX`, which the CLR cannot count (an
inline array's length and a span's are an `int32`). The type is accepted by every check,
as in rustc, and reported where code generation lowers it, once at each place: a
parameter, a local, an expression of the type, an indexed or sliced place, and for a
drop the declaration of the dropped variable. Where that
place is in an instance (a field of `Option<[T; N]>` or of the program's own generic
type, a local of a generic function or of a prelude method), the error also labels the
program's code that needed the instance, "instantiated here" (decision 112). In an
instance of the prelude's code it is reported once for that code of the program, not once
for each place of the prelude's source, and only when the program's code there is not
reported itself.

### Arrays and slices of references

Arrays and slices of references (#43, decision 77). An element type that holds a reference
(a reference, `&str`, `&[T]`, a tuple or array with references) is stored as a reference
place is: a reference lowered to a managed pointer in its `Ref<T>`/`RefMut<T>` wrapper
(decision 64), a span or a generated `ref struct` as it is. An array of such elements is
the same inline array marked `IsByRefLike`, a `ref struct` (`'[&i32; 2]'` has an `Element`
of type `Ref<int32>`, `'[&str; 2]'` one of `ReadOnlySpan<char>`). `Span<T>` and
`ReadOnlySpan<T>` cannot hold a `ref struct`, so a slice of such elements, `&[&T]` or
`&mut [&mut T]`, is a generated view instead: ``'Slice`1'<byreflike T>`` (shared) or
``'SliceMut`1'<byreflike T>`` (mutable), a `ref struct` with a managed pointer to the first
element and an `int32` length, whose members mirror the span's (`get_Length`, `get_Item`
returning `ref readonly T` or `ref T`, `Slice(start, length)`, `Fill`, and the mutable
view's conversion to the shared one), reaching the elements through `Unsafe.Add`, whose
parameter allows `ref struct`s. Elements are read and written as wrapper places: loading
`a[i]` of type `&i32` loads the element's address and the wrapper's `Value`, storing one
builds a new wrapper over the old, and `&a[i]` is a pointer to the wrapper (a `&&i32`). A
dereference of an element (`*a[i]`) checks the index first at the element's own span, where
rustc locates the panic, then reads through the wrapper.
Unsizing builds the view from the array's first element and length; everything else
(bounds checks and their panics, sub-slicing, `.len()`) is the span path unchanged.

### Strings and range slicing

Strings and range slicing (#10, decision 62). A `str` place is reached like a `[char]`
one, through its `ReadOnlySpan<char>`; `.len()` is the span's `Length`. MIR lowers `e[a..b]`
as rustc lowers its `Index::index` (`IndexMut::index_mut` where the place is written,
borrowed `&mut` or bound `ref mut`) call: the base is borrowed first (an array's borrow
unsized to a span), then the bounds are evaluated, then `Subslice(base, a..b)` makes the
sub-slice, a reference of the base's type that borrows what the base does; the place is
the sub-slice behind it. The backend loads the span, compares the bounds unsigned with its
length and each other in rustc's order (`b <= len`, `b < len` for `..=b`, then `a <= b`,
`a <= b + 1` for `..=b`), and calls the span's `Slice(start, length)`; a failure calls
`Sabiko.Runtime.Checks::StrSliceFail` or `SliceFail(native uint start, native uint end,
bool inclusive, native uint len, string location)`, which pick rustc's message (`start
byte index 7 is out of bounds for string of length 5`, `end byte index ...`, `byte range
starts at 3 but ends at 1`; for slices `range start index 7 out of range for slice of
length 5`, `range end index ...`, `slice index starts at 3 but ends at 1`), located at the
`[`, where rustc locates a panic of the `Index` call, in release builds too. `&s[..]` is
the span itself. A comparison of two `&str` calls `Sabiko.Runtime.Str::Equal` (`==`,
`!=`) or `Str::Compare` (the orderings), `MemoryExtensions.SequenceEqual` and
`SequenceCompareTo` underneath; a string literal pattern is such a comparison. A string
literal holding a NUL is a `ldstr bytearray (...)`, since `ilasm` ends a quoted string at
an escaped NUL.

### Statements and expressions

Statements and expressions. After borrow checking, copy forwarding (decision 51,
`sabiko_mir::forward`) replaces a compiler temporary that holds a copy of a place
(`_t = copy p`, which MIR building makes for every operand, decision 36) by the place
itself at its single use when that use is later in the same block and nothing in between
can write the memory the place reads: no assignment to `p`'s local, `p`'s local never
borrowed, and, for a place read through a reference, no assignment through a reference or
to a borrowed local in between; calls end blocks, so none can run in between. Under the
same conditions a shared reference read through once becomes a read of its referent:
`copy (*_t).F` is `copy p.F` after `_t = &p` and `copy (*r).F` after `_t = copy r`. A place
with an index is left alone, as its check stays where it is. A constant goes into its one
use, and the length of an array is one. Copies, constants and shared borrows that
nothing reads are deleted. `--emit=mir` prints the MIR before this pass, as the borrow
checker sees it; `--emit=mir-elaborated` after drop elaboration (decision 55), the pass
before it. The backend then walks the MIR (§11); every statement and terminator
becomes an instruction sequence. MIR locals become IL locals (`.locals init`, listing only
the locals the code uses) and MIR arguments IL arguments, except that a user local or
temporary assigned once (not by a struct literal; a tuple is fine) and read once by a whole-local operand,
never borrowed or projected, keeps its value on the evaluation stack when the statement
that reads it starts by loading it (decision 51): the `stloc`/`ldloc` pair is dropped.
Otherwise the value is stored after all (`stloc`, or `dup; stloc` when the reader loads it
twice, as a division's checks do). Values waiting on the stack are taken last-in
first-out, so `F(a) + G(b)` keeps both results there; the stack is otherwise empty between
statements and at block labels, except that values may stay on it into a block entered
only by falling through from its single predecessor (a call's continuation). An assignment
to the return place followed only by the return leaves its value for the `ret`. Nothing is
computed or read at a different time than without these steps. Blocks are emitted in
reverse postorder of a depth-first walk from `bb0` (a `switchInt`'s `otherwise` successor
falling through), so the only backward branches are loop back edges: the JIT compiles a
method with a backward branch as a loop (instrumented Tier0, OSR). A jump to a block that
only returns is emitted as `ldloc; ret` in place. A `nop` separates a conditional branch from
its target when nothing else does and two or more `.try` blocks start there: .NET's JIT
crashes the process otherwise (#334). A place is accessed through its address: `ldloca`/`ldarga` for a local or
argument, `ldflda` for a field (a tuple element past the seventh first goes through
`ldflda Rest`), the pointer value itself for `*r`; the final load or store is
`ldloc`/`stloc`, `ldfld`/`stfld` or `ldind.*`/`stind.*` (`ldobj`/`stobj` for structs and
tuples). The fields of a `ValueTuple` instantiation are referenced by their generic
declaration, as C# does (`ldfld !1` of `Item2`, whose declared type is the second type
parameter).
`&place` is that address; `&mut *r` is `r` itself. A struct literal is built in its
destination local with `initobj` and one `stfld` per field (none for a `()` field), or
staged through a temporary when the destination is a projection or is read by one of the
fields. A tuple is built on the stack, as Roslyn builds one: its elements are pushed left
to right and `newobj` calls the tuple type's constructor (an eight-parameter `ValueTuple`
first builds its `Rest` the same way); every element is read before the tuple is stored,
so `p = (p.1, p.0)` reads both elements first. Calls are `call`
with the callee's full signature; `Print`/`PrintLine` select the runtime overload by the
argument's type (an argument behind references is dereferenced to its value first) and `Panic` calls `Sabiko.Runtime.Panic::Fail`; a call that cannot return,
and `unreachable`, are followed by `call Sabiko.Runtime.Checks::Unreachable()`, `ldnull`,
`throw`. `if` is `brfalse`, other `switchInt`s a `beq`
chain; `return` loads the return local and `ret`.

### Arithmetic

Arithmetic follows Rust. In release builds `+`, `-`, `*` are the plain opcodes and
values narrower than `int32` (`i8 i16 u8 u16`), which compute at `int32` width, are
truncated after every operation with `conv.*`; negation is `neg`. In debug builds every
`+`, `-`, `*` and unary `-` (as `0 - x`) is checked explicitly (decision 43; a negated
integer literal is one constant already in MIR, as in rustc, while `-C` for a constant
`C` holding the type's minimum panics like any other negation): narrow types
compute exactly at `int32` width and `i32`/`u32` at `int64` width (operands widened with
`conv.i8`/`conv.u8`), and the result must equal its own truncation to the type (`dup; dup;
conv.i1; beq`, with `conv.i8` after the truncation for the 32-bit types); `i64`, `u64`,
`isize`, `usize`, `i128` and `u128` call `Sabiko.Runtime.Arithmetic::AddOverflows`,
`SubOverflows` or `MulOverflows`, which return whether the exact result overflowed and
store the wrapped one through a `T&` to a scratch local. A failed check, here and for
division, remainder and shifts below, loads its location and calls the check's throw
helper in `Sabiko.Runtime.Checks` (`AddOverflow`, `SubtractOverflow`, `MultiplyOverflow`,
`ExponentiateOverflow` for a multiplication inside an integer's `pow`, `NegateOverflow`, `DivideByZero`, `DivideOverflow`, `RemainderByZero`,
`RemainderOverflow`, `ShiftLeftOverflow`, `ShiftRightOverflow`, each `(string location)`),
which throws `PanicException(message, location)` with Rust's message; the call is
followed by `ldnull; throw`, never reached, which ends the block for the verifier and
marks it cold for the JIT (`ldstr`, `call`, `ldnull`, `throw`: 12 bytes, decision 51). No
`.ovf` opcode is emitted. Division and remainder are `div`/`rem` (`.un` for unsigned) preceded by
explicit checks that throw a `PanicException` with Rust's message: a zero divisor, and for
signed types `MIN` divided by `-1`; a check is dropped when a constant operand rules it out
(`x % 7` needs none). The checks run in release builds too, as in Rust, and are needed
because the CLR computes narrow types at `int32` width, where `i8::MIN % -1` is 0. `!` on `bool` is `ceq 0`, on integers `not` followed by
re-narrowing for unsigned types. Shifts convert the amount to `int32`; debug builds first
compare it unsigned against the left operand's bit width and throw a `PanicException`
("attempt to shift left with overflow") when it is not smaller, release builds mask it with
`bits - 1`; `>>` is `shr` for signed and `shr.un` for unsigned left operands, and `<<` on a
narrow type truncates. Comparisons are `ceq`/`clt`/`cgt` with the `.un` forms for unsigned
integers, `bool` and `char`; `!=`, `<=` and `>=` negate the opposite comparison, using the
unordered forms on floats so that any comparison with NaN but `!=` is false. A comparison of
references is the comparison of the referents: MIR building evaluates each operand to a
shared reference temporary (a place operand is reborrowed, `&*r`, so a `&mut` is not
moved), and the comparison reads `*l` and `*r` (`ldind.*`) after both operands ran, as
rustc's `PartialEq::eq(&l, &r)` does. The referents therefore stay borrowed while the right
operand runs (`r == { *r = 3; s }` is E0410, rustc E0506). rustc also borrows the left
operand's reference *itself* (`&r`), so a left place operand gets a shallow fake borrow
(`&fake shallow r`, decision 63) kept live until the comparison: assigning, moving or
mutably borrowing `r` (or a prefix of it: `t = ..` for `t.0`, `a[j] = ..` for `a[i]`) in
the right operand is a conflict, as in rustc (`r == { r = &y; r }` is E0410, rustc E0506),
and so is reassigning a compared `&str` place (`s == { s = "b"; s }`), which is copied
rather than reborrowed. A conflict both borrows see is reported once, as the reborrow's.
The fake borrow emits no code and does not count as borrowing `r` for copy forwarding, so a
comparison compiles to the same IL as without it. Casts: integer
to integer `conv.*` chosen by the target, with sign extension decided by the source
(`conv.i8` from signed, `conv.u8` from unsigned sources); integer to float `conv.r4`/`conv.r8`
preceded by `conv.r.un` for unsigned sources; float to `i32`/`i64`/`isize` and their
unsigned counterparts rely on the CLR's saturating conversions (NaN gives 0); float to a
narrow type clamps with `System.Math.Clamp` first, because the CLR only saturates to 32
bits. Constants are `ldc.i4`/`ldc.i8` (with `conv.i`/`conv.u` for the native widths),
`ldc.r4`/`ldc.r8` (non-finite values by bit pattern), and `ldstr` converted with
`String::op_Implicit` for `&str`. `.maxstack` is computed exactly.

### 128-bit integers

128-bit integers (decision 42). An `i128`/`u128` constant is `newobj
Int128::.ctor(uint64 upper, uint64 lower)`. Every operator is a `call` to the operator
method of `System.Int128`/`System.UInt128`: `op_Addition`, `op_Subtraction`,
`op_Multiply` and `op_UnaryNegation` in release builds (debug builds check them with the
`Sabiko.Runtime.Arithmetic` helpers, as for 64-bit integers);
`op_Division`/`op_Modulus` behind the same explicit zero and `MIN / -1` checks as the other
widths (comparing with `op_Inequality`); `op_BitwiseAnd`, `op_BitwiseOr`, `op_ExclusiveOr`,
`op_OnesComplement`; the six comparison operators. Shifts check (debug) or mask (release)
the amount as for the other widths, a 128-bit amount being compared as `u128` before it is
truncated to `int32`, then call `op_LeftShift`/`op_RightShift` (arithmetic for `Int128`,
logical for `UInt128`). Casts call `op_Implicit` (a widening that cannot lose information:
any integer into `Int128`, unsigned ones into `UInt128`) or `op_Explicit` (signed into
`UInt128`, which sign-extends; 128-bit to a narrower type, which truncates; `i128` to and
from `u128`, which reinterprets; floats into 128-bit, which saturates with NaN as 0).
128-bit to `f32`/`f64` calls `Sabiko.Runtime.Arithmetic::ToSingle`/`ToDouble`, which
round once to nearest-even (the BCL's `Int128` to `float` goes through `double` and can
round twice). `bool` and `char` convert as `uint8` and `char`.

### Drops

Drops (decisions 55, 56). A struct's `drop` is the static method `'Drop.drop'` of its
type, taking the receiver as `S&` like any `&mut self` method. A type whose drop does more
than call its own `drop` gets drop glue, a static method `'<Drop>T'(T&)` of the module
class, emitted on first use: it calls the struct's `drop` (if any), then each field's
glue in declaration order, every step but the last inside a `.try` whose `fault` handler
runs the steps after it. A MIR `Drop` loads the place's address and calls the glue (or
`'Drop.drop'`). Drop flags are `bool` locals. Each MIR cleanup scope with something to
drop is a protected region: its blocks are laid out contiguously, in reverse postorder
with the region's entry first, inside `.try { .. } fault { .. }`, nested as the scopes
nest; the handler calls `Sabiko.Runtime.Panic::BeginCleanup()` and then drops the scope's
places, each behind its flag. Control leaves a region only by `leave` (a conditional
branch out of one goes to a `leave` trampoline, and a `return` inside one is a `leave` to
the return block), and no value waits on the evaluation stack across a region boundary.
A function that drops nothing on a panic path has no exception handling at all. An
executable's entry point catches through a filter, `Panic::Filter`, which runs before any
handler: it records the panic and accepts it, or aborts when the thread is already
cleaning up after one.

### Verifiability

Verifiability. Every emitted assembly passes ILVerify with `ReturnPtrToStack` ignored
(decision 30): ECMA-335 has no rule that lets a function return a managed pointer it
received, so that error fires for every `fn ... -> &T`; the borrow checker (§11.4) ensures
such a function only returns a pointer into its parameter's referent. The run-pass tests
verify every assembly they run; a verification error is a compiler bug.
