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

# Servers: BLAST against .NET

`server/` holds the same API twice: in BLAST, and as a .NET minimal API with the
slim builder and generated JSON code. The tool builds both with full
optimisation, checks that they answer the same, and sends requests over
connections that stay open. It needs the .NET 10 SDK and takes about 7 minutes.

```powershell
cargo run -p blast-bench --release --bin blast-bench-server
```

| Task | What it does |
| --- | --- |
| `hello` | Sends back one word: the server itself |
| `one item` | Finds one of 100 items, and sends it as JSON |
| `100 items` | Sends all of them, about 6 KB |
| `send` | Reads and checks JSON, and changes something that everyone shares |

## First measurement, 7 December 2026

Windows 11, 20 cores, .NET 10.0.14. The best of 3 rounds of 4 seconds. The
visitors run on the same computer, so they use a large part of it too.

Requests per second:

| Task | 1 visitor: BLAST | .NET | 64 visitors: BLAST | .NET | 512 visitors: BLAST | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| hello | 36,774 | 25,152 | 359,348 | 272,860 | 344,056 | 221,768 |
| one item | 34,543 | 24,325 | 342,938 | 264,594 | 340,704 | 225,778 |
| 100 items | 11,042 | 17,070 | 117,184 | 175,538 | 124,228 | 149,286 |
| send | 34,261 | 22,688 | 334,995 | 249,362 | 332,505 | 224,547 |

How long a visitor waits for `hello`, in milliseconds:

| Visitors | | half of them | 99% | the longest |
| --- | --- | --- | --- | --- |
| 64 | BLAST | 0.06 | 0.2 | **3,581** |
| 64 | .NET | 0.17 | 1.2 | 39 |
| 512 | BLAST | 0.07 | 0.4 | **1,861** |
| 512 | .NET | 1.5 | 20 | 81 |

BLAST starts in 65 ms and uses 6 to 10 MB; .NET starts in 229 ms and uses 49 to
115 MB.

What this says:

- **Small answers are 1.3 to 1.5x faster than .NET**, with a tenth of the memory.
- **Large answers are slower** (0.65 to 0.83x). An answer copies the list, then
  makes a tree of JSON values from it, and only then the text. Writing the text
  straight from the list skips two of those three.
- **A few visitors wait for seconds** when the computer is completely busy.
  Probably because every connection has its own thread, and Windows decides who
  gets a turn: a busy pair of threads keeps its turn, others wait. .NET shares a
  few threads between all connections. The visitors of this tool are threads
  too, which may make it worse; that is not measured separately yet.
- Not measured: a database, HTTPS, many connections that do nothing (BLAST
  stops at 1024), and Linux.
