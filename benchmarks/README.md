# Benchmarks: BLAST against Rust and C

Every folder is one task, written three times: in BLAST, in Rust and in C, the
way an experienced programmer would write it. The tool builds all three with
full optimisation, checks that they print exactly the same, and measures them.

```powershell
cargo run -p blast-bench --release            # everything
cargo run -p blast-bench --release -- lists   # one task
```

C needs a C compiler (`cc`, `gcc` or `clang`, or set `CC`). Without one, C is skipped.

| Task | What it does |
| --- | --- |
| `fib` | Recursive Fibonacci of 38: about 125 million function calls, pure arithmetic |
| `lists` | Builds four million numbers, then filters, sorts and transforms them |
| `records` | 524,288 people with a name: search by name, count, sort by name |
| `pi` | Pi from the Leibniz series: 200 million steps with decimals |

## First measurement, 6 December 2026

Linux, 2 cores. The fastest of 5 runs.

| Task | BLAST | Rust | C | BLAST vs Rust |
| --- | --- | --- | --- | --- |
| fib | 98 ms | 86 ms | 53 ms | about as fast (10 to 15% slower) |
| lists | 105 ms | 22 ms | 150 ms | 4.8x slower |
| records | 122 ms | 55 ms | 54 ms | 2.2x slower |

Where the time goes, from the Rust that BLAST generates (`target/bench/<task>/blast.rs`):

- **Copies.** Every value BLAST reads is copied (`.clone()`). In `lists`, `grow`
  copies the whole list four times per round; a query copies its source list first.
- **Sorting by text** copies the text for every comparison (`sort_by_key` with a
  cloned key), so `records` makes millions of small allocations.
- **Pure arithmetic is fine:** `fib` compiles to nearly the same machine code as
  Rust. C is faster there because gcc optimises this recursion more cleverly than LLVM.

## Second measurement: borrowing and moving, 6 December 2026

The compiler now borrows and moves instead of copying, where the meaning stays the same:

- a function borrows an input it never changes (`&Vec` instead of a copy);
- `for each` borrows its list when the loop changes neither the list nor the item;
- a query works with references, and only copies what is left at the end;
  numbers are filtered while collecting, and sorted as themselves;
- texts are compared where they are (`name.as_str() == "x"`), never copied;
- the last use of a name moves it instead of copying it;
- a calculated number used once is put where it is used (`fib(n - 2)`), so it
  is not kept across a function call.

| Task | BLAST before | BLAST now | Rust | C | BLAST vs Rust |
| --- | --- | --- | --- | --- | --- |
| fib | 98 ms | 86 ms | 86 ms | 53 ms | as fast |
| lists | 105 ms | 66 to 78 ms | 27 ms | 160 ms | 2.5x slower |
| records | 122 ms | 62 ms | 58 ms | 58 ms | as fast |

What is left in `lists` is not the compiler copying: the query takes 13 ms. The
other 50 ms are `grow`, which builds the list by recursion because BLAST has no
counting loop yet. Every round makes a new list, and all of them stay in memory
until the end. With a loop, the BLAST code would do what the Rust code does.

## Third measurement: a counting loop, 6 December 2026

BLAST got `repeat 1000 times with Number n`, so `lists` and `records` build
their lists the way the Rust and C versions do. And a query whose list is not
used afterwards now takes that list over and filters it in place, like Rust's
`into_iter().filter().collect()`.

| Task | First | Second | Now | Rust | C |
| --- | --- | --- | --- | --- | --- |
| fib | 98 ms | 86 ms | 85 ms | 86 ms | 53 ms |
| lists | 105 ms | 70 ms | 27 ms | 28 ms | 167 ms |
| records | 122 ms | 62 ms | 60 ms | 58 ms | 57 ms |

On all three tasks BLAST is now as fast as hand-written Rust. C wins `fib`
(gcc unrolls that recursion better than LLVM) and loses `lists` (its `qsort`
calls a function for every comparison).

## Fourth measurement: decimals, 6 December 2026

BLAST got `Decimal`, `/` and `round of`. A new task, `pi`, is all floating point.

| Task | BLAST | Rust | C |
| --- | --- | --- | --- |
| pi | 208 ms | 208 ms | 206 ms |

The other three stay level with Rust. `lists` is short enough (about 20 ms) that
single runs jump by several milliseconds on this machine; compare a few runs.
