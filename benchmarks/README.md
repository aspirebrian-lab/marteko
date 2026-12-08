# Benchmarks: Marteko against Rust and C

Every folder is one task, written three times: in Marteko, in Rust and in C, the
way an experienced programmer would write it. The tool builds all three with
full optimisation, checks that they print exactly the same, and measures them.

```powershell
cargo run -p marteko-bench --release            # everything
cargo run -p marteko-bench --release -- lists   # one task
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

| Task | Marteko | Rust | C | Marteko vs Rust |
| --- | --- | --- | --- | --- |
| fib | 98 ms | 86 ms | 53 ms | about as fast (10 to 15% slower) |
| lists | 105 ms | 22 ms | 150 ms | 4.8x slower |
| records | 122 ms | 55 ms | 54 ms | 2.2x slower |

Where the time goes, from the Rust that Marteko generates (`target/bench/<task>/marteko.rs`):

- **Copies.** Every value Marteko reads is copied (`.clone()`). In `lists`, `grow`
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

| Task | Marteko before | Marteko now | Rust | C | Marteko vs Rust |
| --- | --- | --- | --- | --- | --- |
| fib | 98 ms | 86 ms | 86 ms | 53 ms | as fast |
| lists | 105 ms | 66 to 78 ms | 27 ms | 160 ms | 2.5x slower |
| records | 122 ms | 62 ms | 58 ms | 58 ms | as fast |

What is left in `lists` is not the compiler copying: the query takes 13 ms. The
other 50 ms are `grow`, which builds the list by recursion because Marteko has no
counting loop yet. Every round makes a new list, and all of them stay in memory
until the end. With a loop, the Marteko code would do what the Rust code does.

## Third measurement: a counting loop, 6 December 2026

Marteko got `repeat 1000 times with Number n`, so `lists` and `records` build
their lists the way the Rust and C versions do. And a query whose list is not
used afterwards now takes that list over and filters it in place, like Rust's
`into_iter().filter().collect()`.

| Task | First | Second | Now | Rust | C |
| --- | --- | --- | --- | --- | --- |
| fib | 98 ms | 86 ms | 85 ms | 86 ms | 53 ms |
| lists | 105 ms | 70 ms | 27 ms | 28 ms | 167 ms |
| records | 122 ms | 62 ms | 60 ms | 58 ms | 57 ms |

On all three tasks Marteko is now as fast as hand-written Rust. C wins `fib`
(gcc unrolls that recursion better than LLVM) and loses `lists` (its `qsort`
calls a function for every comparison).

## Fourth measurement: decimals, 6 December 2026

Marteko got `Decimal`, `/` and `round of`. A new task, `pi`, is all floating point.

| Task | Marteko | Rust | C |
| --- | --- | --- | --- |
| pi | 208 ms | 208 ms | 206 ms |

The other three stay level with Rust. `lists` is short enough (about 20 ms) that
single runs jump by several milliseconds on this machine; compare a few runs.

# Servers: Marteko against .NET

`server/` holds the same API twice: in Marteko, and as a .NET minimal API with the
slim builder and generated JSON code. The tool builds both with full
optimisation, checks that they answer the same, and sends requests over
connections that stay open. It needs the .NET 10 SDK, gets
Entity Framework Core from NuGet, and takes roughly 25 minutes.

```powershell
cargo run -p marteko-bench --release --bin marteko-bench-server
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

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| hello | 36,774 | 25,152 | 359,348 | 272,860 | 344,056 | 221,768 |
| one item | 34,543 | 24,325 | 342,938 | 264,594 | 340,704 | 225,778 |
| 100 items | 11,042 | 17,070 | 117,184 | 175,538 | 124,228 | 149,286 |
| send | 34,261 | 22,688 | 334,995 | 249,362 | 332,505 | 224,547 |

How long a visitor waits for `hello`, in milliseconds:

| Visitors | | half of them | 99% | the longest |
| --- | --- | --- | --- | --- |
| 64 | Marteko | 0.06 | 0.2 | **3,581** |
| 64 | .NET | 0.17 | 1.2 | 39 |
| 512 | Marteko | 0.07 | 0.4 | **1,861** |
| 512 | .NET | 1.5 | 20 | 81 |

Marteko starts in 65 ms and uses 6 to 10 MB; .NET starts in 229 ms and uses 49 to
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
- Not measured: a database, HTTPS, many connections that do nothing (Marteko
  stopped at 1024), and Linux.

## Second measurement: a turn for everyone, and JSON in one go, 7 December 2026

Two changes in Marteko:

- **Everyone gets a turn.** Windows lets a thread that just woke up go first. The
  busy visitors kept waking each other up, and others waited until Windows
  stepped in, after seconds. Marteko now turns that off for its own program.
- **JSON is written straight from your types**, without a tree of values first.

The measuring tool had the same problem with its own threads, so it turns it off
too. That makes the first measurement too kind for Marteko with many visitors:
a few busy ones did most of the asking. Compare Marteko with .NET inside one
measurement, not between the two.

Requests per second:

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| hello | 36,441 | 24,361 | 298,154 | 247,103 | 212,218 | 258,374 |
| one item | 34,454 | 22,956 | 288,582 | 250,423 | 211,600 | 247,261 |
| 100 items | 23,559 | 16,356 | 215,037 | 170,998 | 176,336 | 160,223 |
| send | 32,822 | 21,015 | 294,170 | 258,080 | 202,188 | 232,826 |

How long a visitor waits for `hello`, in milliseconds:

| Visitors | | half of them | 99% | the longest |
| --- | --- | --- | --- | --- |
| 64 | Marteko | 0.2 | 0.6 | 4 |
| 64 | .NET | 0.2 | 0.9 | 10 |
| 512 | Marteko | 2.4 | 4.4 | 72 |
| 512 | .NET | 1.4 | 13 | 52 |

- **The wait of seconds is gone.** The longest of all tasks was 130 ms for Marteko
  and 240 ms for .NET.
- **`100 items` went from 0.65x to 1.3 to 1.4x** of .NET with 1 and 64 visitors.
- **With 512 busy visitors, .NET is ahead on small answers** (Marteko does 0.82 to
  0.87x). One thread per connection means that the computer switches between
  hundreds of threads. Sharing a few threads is the way to fix that, and also to
  go past 1024 connections.

## Third measurement: shared threads, 7 December 2026

On Windows a few threads now share all connections (an I/O completion port, which
is also what .NET uses). A quiet connection costs no thread, so 16,384 can be
open instead of 1024. Other systems still have a thread per connection.

Requests per second:

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| hello | 29,688 | 17,738 | 326,570 | 263,026 | 267,621 | 254,364 |
| one item | 28,236 | 17,227 | 311,216 | 263,115 | 262,200 | 249,064 |
| 100 items | 18,269 | 12,809 | 223,075 | 172,905 | 198,551 | 163,682 |
| send | 27,674 | 16,561 | 306,968 | 256,567 | 275,850 | 232,074 |

(The computer was slower for both in the part with 1 visitor than the time before.)

- **Marteko is ahead on every task**: 1.4 to 1.7x with 1 visitor, 1.2 to 1.3x with 64.
- **With 512 visitors it is 1.0 to 1.2x**. In a second run `hello`, `one item` and
  `send` were level (1.00 to 1.03x). The 512 visitors use much of the same
  computer, so this says little about a server of its own.
- **99% of 512 visitors** wait at most 3 to 8 ms with Marteko, and 11 to 25 ms with
  .NET. The single longest wait jumps around for both, up to 470 ms for Marteko and
  160 ms for .NET. Part of it came from this tool: see the last
  measurement.
- Memory: 7 to 12 MB for Marteko, 49 to 113 MB for .NET.

## With a database, 7 December 2026

Three more tasks, against Entity Framework Core 10 with SQLite. .NET gets contexts
that are used again, compiled queries and no tracking. Both databases have 10,000
notes, an index on the shelf, a log next to the file (WAL) and
`synchronous = NORMAL`. `marteko-bench-server db` runs only these.

| Task | What it does |
| --- | --- |
| `db one` | Finds one note by its id |
| `db 20` | The last 20 notes of a shelf |
| `db store` | Stores a note, and sends it back with its id |

Requests per second:

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| db one | 23,784 | 6,942 | 282,270 | 76,092 | 252,591 | 72,952 |
| db 20 | 15,114 | 6,307 | 190,714 | 69,514 | 174,824 | 67,335 |
| db store | 9,662 | 4,260 | 13,155 | 5,887 | 12,578 | 7,618 |

- **Reading is 2.4 to 3.7x faster than .NET, storing 1.7 to 2.3x.**
- **The longest wait with 512 readers** is up to 580 ms for Marteko and 36 ms for
  .NET. It is the same open question as without a database.
- **Storing with 64 visitors**: 99% wait at most 19 ms with Marteko and 14 ms with .NET.
  The longest wait is 41 ms for Marteko and 4.5 seconds for .NET.
- Storing does not get much faster with more visitors: SQLite lets one in at a time.
- SQLite counts its memory with one lock for all threads. With that on, `db 20` with
  64 visitors was only 18,510 per second, so Marteko turns it off.
- 10,000 notes in one answer: 8 ms for Marteko, 662 ms for .NET.
- Memory: 23 to 28 MB for Marteko, 134 to 202 MB for .NET.
- Two things happened once in earlier runs and are not explained: .NET gave an error
  500 while warming up, and a run stopped at 512 visitors because Windows had no room
  left for connections (error 10055).
- Not measured: SQLite from .NET without Entity Framework Core, and Linux.

## Asking another server, 7 December 2026

Two more tasks, against one shared `HttpClient` with generated JSON code. The answer asks
another server for an item, checks it, and passes it on. `marteko-bench-server far` runs
only these.

| Task | What it does |
| --- | --- |
| `far` | The other server answers at once |
| `far slow` | The other server takes 50 ms, like one on the internet |

Requests per second:

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| far | 9,339 | 7,021 | 123,232 | 122,046 | 109,659 | 120,440 |
| far slow | 20 | 20 | 1,256 | 1,253 | 10,003 | 9,984 |

- **1.3x with 1 visitor, level with 64, and 0.91x with 512** when the other server answers
  at once. All of them run on one computer here.
- **With a slow server it is level**: the other one decides how long it takes.
- 99% of 512 visitors wait at most 6 ms with Marteko and 19 ms with .NET for `far`. The
  single longest wait was 1 second for Marteko and 55 ms for .NET. Why is not known yet.
- Memory with 512 visitors: 67 MB for Marteko, 219 MB for .NET.
- The first version did 0.17x: the library looked up the address of the other server at
  every call, and all calls waited for one list of connections.
- Not measured: HTTPS, and Linux.

## Waiting without a thread, 7 December 2026

On Windows, an answer that waits for another server now gives its thread to someone else.
Marteko also has its own HTTP client, and copies what the server keeps only after a change.
Measuring showed that those last two made it faster with 512 visitors; the first one helps
when thousands wait. The tool has a new column, `work`: the processor time for one request.

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| far | 16,815 | 11,363 | 149,045 | 125,804 | 131,164 | 122,391 |
| far slow | 20 | 20 | 1,264 | 1,251 | 9,997 | 9,988 |

- **1.48x with 1 visitor, 1.18x with 64, and 1.07x with 512.** It was 0.91x with 512.
- **2000 visitors and a slow server**: 34,449 for Marteko and 30,365 for .NET, in one round.
  Before, Marteko did 19,804.
- 99% of 512 visitors wait at most 10 ms with Marteko and 25 ms with .NET for `far`.
- **The single longest wait is still an open question**: about 1 second for Marteko in most
  runs with 512 visitors, and 30 to 36 ms in others. For .NET it is 50 to 120 ms. Room for
  4096 visitors at the door (it was 128) did not end it, and neither did more priority for
  the thread that makes a connection.
- For `hello`, the long wait came from this tool: it counted time before a visitor had its
  first turn. Now it is 21 ms for Marteko and 43 ms for .NET.
- Memory with 512 visitors: 55 MB for Marteko, 222 MB for .NET.
- Some runs stopped at 512 visitors with a network error of Windows (10054 or 10055), for
  Marteko and for .NET. Why is not known.

## Everything again, 7 December 2026

With more steps between 1 and 512 visitors, for the graphs in the main README. The tool now
writes `results.csv` and `graphs/` when it measures everything. `marteko-bench-server graphs`
only draws the graphs again.

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| hello | 39,994 | 22,651 | 326,861 | 283,420 | 259,259 | 267,354 |
| one item | 38,218 | 25,734 | 319,133 | 266,346 | 254,974 | 254,664 |
| 100 items | 24,427 | 16,178 | 224,800 | 174,561 | 210,524 | 169,151 |
| send | 35,753 | 21,701 | 313,634 | 256,475 | 270,212 | 242,350 |
| db one | 28,896 | 9,097 | 279,590 | 81,077 | 251,451 | 78,618 |
| db 20 | 15,015 | 6,719 | 201,124 | 71,956 | 182,028 | 71,350 |
| db store | 9,128 | 3,971 | 12,848 | 4,606 | 12,635 | 5,723 |
| far | 16,452 | 10,379 | 144,367 | 119,680 | 130,676 | 112,435 |
| far slow | 20 | 20 | 1,264 | 1,248 | 9,993 | 9,962 |

- **With 512 visitors, `hello` is 0.97x and `one item` is level.** The others are 1.1 to
  3.2x, and `far slow` is level.
- The longest wait for `far` with 512 visitors was 42 ms for Marteko this time, and 106 ms for
  .NET. In other runs it was about a second for Marteko.
- Storing with 64 visitors: .NET lets one wait for 4.8 seconds, Marteko 47 ms.
- Windows gave a network error twice with 512 visitors, and the tool tried again after 2
  minutes: once for Marteko (`send`, 10055), once for .NET (`far slow`, no free port).
- Memory is after all tasks with that many visitors.

## MartekoDB, 8 December 2026

A short run (`QUICK=1`) on Windows, with few rounds. The official one still has to come. Marteko
uses its own database, and .NET uses SQLite, because .NET has nothing like it in the box:

```bash
QUICK=1 DATABASE=marteko cargo run -p marteko-bench --release --bin marteko-bench-server
```

| Task, in Marteko | 1 visitor | 64 visitors | 512 visitors | Against .NET with 64 |
| --- | --- | --- | --- | --- |
| db one | 26,953 | 317,116 | 246,967 | 4.9x |
| db 20 | 24,633 | 288,403 | 222,267 | 4.5x |
| db store | 21,521 | 218,358 | 186,122 | 92x |

- **Most of the 92x is the other kind of database**, not the language. SQLite in Marteko stores
  12,848 each second with 64 visitors, so the own database is 17x faster than that.
- Neither of them waits for the disk at every store: a power cut can take the last moment.
- .NET gave one error (500) in an earlier short run. It did not come back, and why is not known.
