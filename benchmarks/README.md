# Benchmarks: Marteko against Rust and C

Every folder is one task, written three times: in Marteko, in Rust and in C, the
way an experienced programmer would write it. The tool builds generated Marteko
and Rust with `rustc -C opt-level=3`, and C with `-O3`. It checks that all three
print exactly the same, then reports the fastest of five runs. The examples
compare these specific implementations, not languages in general; for example,
the list task uses C's generic `qsort` comparator and Rust's `sort_unstable_by`.

```powershell
cargo run -p marteko-bench --release            # everything
cargo run -p marteko-bench --release -- lists   # one task
```

C needs a C compiler (`cc`, `gcc` or `clang`, or set `CC`). Without one, C is skipped.

## MartekoDB over-memory check on real Azure

This separate check writes more data than MartekoDB's configured database-memory budget, exits the
writer process without dropping the store, and starts a fresh process to verify every row. It is
not part of the .NET speed comparison. It needs a private Blob container and an Entra identity with
`Storage Blob Data Contributor`; log in with `az login`. Use a new database path for every run:

```powershell
$env:MARTEKO_AZURE_TEST_ADDRESS = "https://<account>.blob.core.windows.net/<private-container>"
$env:MARTEKO_AZURE_TEST_DATABASE = "asp27-<unique-run-name>"
cargo test -p marteko-server --release --features own-azure `
  live_blob_larger_than_memory_survives_abrupt_stop -- `
  --ignored --nocapture --test-threads=1
```

The opt-in test uses 72 MiB of row data with a 16 MiB MartekoDB budget (the current minimum),
records write/recovery times, Blob client HTTP method and body-byte counts, and Windows process
working-set peak. The process working set includes the Rust test harness and runtime; it is not the
MartekoDB page-cache budget. The test leaves its data in the container; remove the private test
container after the run. The [13 December 2026 report](reports/azure-blob-over-memory-2026-12-13.md)
records a real Azure run.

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
| `db set below` | Changes three notes with one `from ... where ... set` query |
| `db remove below` | Removes three notes with one `from ... where ... remove` query |

The two bulk-query tasks use five requests per visitor in each measured round.
Each request gets a fresh three-note group, so a delete never turns into a timed
no-op. Their rate is requests divided by the synchronized batch time; it is a
finite-batch result, not the four-second steady loop used by the other tasks.
Before measuring, the harness checks two changed notes, two removed notes and
one untouched neighboring group on both servers.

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
only draws the graphs again and regenerates the data for the site's `/speed` charts.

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

A short run (`QUICK=1`) uses two rounds at 1 and 64 visitors. Set `QUICK_VISITORS=512`
for a focused high-concurrency check, for example when profiling one named workload.
The big one is below. Marteko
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

# The big measurement, 8 December 2026

Everything again, with all databases, on Windows and on Linux. This is what the main README and
the site show.

- One computer: Intel i5-13600KF with 20 threads, Windows 11. Linux is Ubuntu 24.04 in WSL2, a
  virtual machine on that computer. The visitors and the databases run on it too.
- It was not completely quiet: normal programs of a desktop were open.
- The best of 3 rounds of 4 seconds, with 1, 4, 16, 64, 256 and 512 visitors.
- The addresses of Postgres, SQL Server and MongoDB are on the computer itself, without encryption.
  .NET uses Entity Framework Core, and for MongoDB the client of MongoDB itself.

```bash
cargo run -p marteko-bench --release --bin marteko-bench-server
DATABASE=postgres ADDRESS='...' cargo run -p marteko-bench --release --bin marteko-bench-server
```

`DATABASE` can be `marteko`, `postgres`, `sql server` or `mongodb`. Each has its own file: `results.csv` is
SQLite on Windows, and `results-linux-mongodb.csv` is MongoDB on Linux.

## Windows, SQLite

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| hello | 43,474 | 29,260 | 353,835 | 300,396 | 289,243 | 284,840 |
| log | 37,471 | 26,126 | 335,609 | 277,722 | 283,081 | 270,182 |
| one item | 41,297 | 27,701 | 349,818 | 294,363 | 280,796 | 273,826 |
| 100 items | 27,382 | 19,881 | 259,119 | 198,302 | 233,274 | 193,296 |
| send | 39,434 | 26,097 | 335,891 | 280,572 | 296,063 | 275,412 |
| db one | 35,473 | 12,453 | 314,106 | 84,573 | 286,094 | 83,222 |
| db 20 | 22,464 | 9,904 | 216,093 | 78,976 | 206,740 | 78,752 |
| db store | 13,410 | 5,702 | 18,675 | 8,582 | 18,375 | 9,586 |
| far | 17,614 | 11,816 | 155,635 | 130,272 | 147,730 | 130,406 |
| far slow | 20 | 20 | 1,264 | 1,248 | 10,006 | 9,990 |

- **1.4 to 1.5x with 1 visitor, 1.2 to 1.3x with 64, and 1.0 to 1.2x with 512** without a database.
  `far slow` is level: the other server decides.
- **SQLite is 1.9 to 3.7x faster.**
- Storing: the longest wait of .NET was 1.7 to 5.1 seconds from 4 visitors on. For Marteko it was 59 ms.
- `far` with 512 visitors: the longest wait was 718 ms for Marteko and 45 ms for .NET. Still an open question.
- Three times Windows had no room for connections with 256 or 512 visitors (error 10055, or no free
  port): twice for .NET, once for Marteko. The tool waited 2 minutes and measured again.

## Linux, SQLite

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| hello | 32,144 | 21,330 | 1,509,857 | 496,138 | 1,267,818 | 568,490 |
| log | 24,116 | 14,195 | 683,313 | 396,232 | 472,996 | 482,358 |
| one item | 30,889 | 18,412 | 1,402,455 | 451,777 | 1,128,108 | 542,121 |
| 100 items | 23,818 | 14,703 | 565,915 | 235,650 | 445,077 | 262,758 |
| send | 32,358 | 18,724 | 1,250,067 | 388,708 | 800,338 | 471,800 |
| db one | 29,110 | 9,868 | 1,051,923 | 71,142 | 932,994 | 75,105 |
| db 20 | 21,576 | 8,494 | 500,616 | 64,452 | 385,423 | 66,968 |
| db store | 10,661 | 5,627 | 12,652 | 9,160 | 12,522 | 9,812 |
| far | 15,684 | 9,427 | 457,662 | 196,412 | 353,973 | 191,292 |
| far slow | 20 | 20 | 1,264 | 1,264 | 10,112 | 9,984 |

- **1.5 to 1.7x with 1 visitor, and 1.7 to 3.2x with 64** without a database. `log` with 512 visitors is 0.98x.
- **Reading from SQLite is 7.8 to 15x faster with 64 visitors, storing 1.4x.**
- **The longest waits are worse for Marteko** with 256 and 512 visitors: up to 261 ms without a
  database, and .NET up to 87 ms. For `log` and `far` with 512 visitors, 99% also wait longer: 16 and 12 ms,
  and 4.6 and 7.3 ms for .NET. Marteko does more each second, but shares the turns less fairly.
- Storing is the other way around: the longest wait is 480 ms for Marteko, and 3.2 seconds for .NET.
- From 4 to 16 visitors, `hello` in Marteko becomes 11x faster, which is more than 4x the visitors.
  Probably waking up a sleeping thread is expensive in WSL2, and with 16 visitors nobody sleeps. That is
  not checked. So do not take these numbers for a real Linux server.

## MartekoDB

.NET uses SQLite here, because it has nothing like MartekoDB in the box. Windows:

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| db one | 41,116 | 12,811 | 351,124 | 87,009 | 296,726 | 81,425 |
| db 20 | 37,016 | 9,864 | 322,670 | 78,807 | 272,081 | 76,533 |
| db store | 34,316 | 6,042 | 254,231 | 6,924 | 210,398 | 7,596 |

Linux:

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| db one | 32,437 | 10,587 | 1,369,698 | 70,506 | 1,101,344 | 69,972 |
| db 20 | 29,669 | 8,292 | 1,036,350 | 64,730 | 828,797 | 60,288 |
| db store | 23,404 | 5,860 | 83,714 | 8,351 | 90,217 | 8,844 |

- **Compare it with SQLite in Marteko**, above: then only the database is different. With 64 visitors
  on Windows, finding one is 1.1x, the last 20 is 1.5x, and storing is 14x faster.
- Storing on Linux is 3x slower than on Windows (84,000 and 254,000 with 64 visitors). Why is not known yet.
- This was before the data went to the disk (later on 8 December 2026).
- Everything is in memory, and the notes of this test stay. At the end the server used 2.7 GB on
  Windows and 1.2 GB on Linux, with millions of notes.
- Neither of them waits for the disk at every store: a power cut can take the last moment.

## Postgres, Windows

Postgres 17, with its normal settings and room for 300 connections.

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| db one | 16,111 | 4,674 | 138,936 | 70,971 | 92,052 | 63,324 |
| db 20 | 14,643 | 4,019 | 96,653 | 57,693 | 81,975 | 54,396 |
| db store | 5,899 | 2,970 | 56,360 | 46,614 | 55,951 | 43,816 |

- **Reading is 1.4 to 3.6x faster, storing 1.2 to 2.0x.**
- With 64 visitors, the longest wait for reading was 323 to 407 ms for Marteko, and 50 ms for .NET. With 256 and
  512 visitors it was 7 to 24 ms, and 105 to 181 ms for .NET.

## SQL Server, Windows

SQL Server Express.

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| db one | 11,858 | 6,644 | 98,730 | 69,221 | 83,703 | 59,626 |
| db 20 | 9,000 | 4,929 | 72,963 | 51,782 | 68,532 | 46,096 |
| db store | 5,986 | 3,440 | 30,536 | 20,826 | 28,675 | 18,853 |

- **Reading is 1.4 to 1.8x faster, storing 1.2 to 1.7x.**
- Storing 10,000 notes in one go is slower: 706 ms for Marteko, and 557 ms for .NET.

## MongoDB

MongoDB as a set of one, with 1 GB of cache. Windows:

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| db one | 9,524 | 2,672 | 93,072 | 30,570 | 70,501 | 31,572 |
| db 20 | 5,678 | 2,185 | 59,594 | 24,730 | 49,576 | 23,670 |
| db store | 315 | 285 | 14,540 | 6,061 | 20,740 | 5,832 |

Linux:

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| db one | 11,541 | 2,710 | 206,972 | 26,334 | 158,009 | 26,644 |
| db 20 | 7,514 | 2,132 | 101,984 | 23,659 | 88,090 | 24,517 |
| db store | 299 | 260 | 7,360 | 5,968 | 11,171 | 7,181 |

- **Reading is 2.1 to 3.6x faster on Windows, and 2.8 to 7.9x on Linux.**
- Storing with few visitors is about level (1.1x): MongoDB waits for the disk.

## Programs

The fastest of 5 runs. Windows had no C compiler.

| Task | Linux: Marteko | Rust | C | Windows: Marteko | Rust |
| --- | --- | --- | --- | --- | --- |
| fib | 74.8 ms | 75.0 ms | 41.4 ms | 70.1 ms | 70.4 ms |
| lists | 16.5 ms | 17.0 ms | 122.9 ms | 25.1 ms | 25.9 ms |
| pi | 162.6 ms | 162.2 ms | 162.5 ms | 170.2 ms | 170.1 ms |
| records | 35.6 ms | 34.5 ms | 39.8 ms | 49.5 ms | 48.4 ms |

## Not measured

- Postgres and SQL Server on Linux.
- HTTPS, and a database with encryption.
- A real Linux server, and visitors or a database on another computer.
- Azure Blob Storage is tested separately; it is not part of this .NET comparison. See the
  [Azure over-memory report](reports/azure-blob-over-memory-2026-12-13.md).
- Anything else than .NET: no Go, Java or Node. macOS is measured from 15 December 2026, below.

## Full database and server profile, 10 December 2026

This rerun supersedes the older partial database results and the preliminary follow-up status
above. All 62 Big Bench scenarios completed: six database setups on each of Windows 11 and
Ubuntu 24.04 in WSL2, five database workloads at 1, 4, 16, 64, 256 and 512 visitors, and both
`far` workloads at those same visitor levels. The database workloads include single reads,
20-item reads, stores, bulk `set below` and bulk `remove below`. The checked-in
[`results-big-bench.csv`](results-big-bench.csv) contains 384 final measured records, with
throughput, waits, CPU, memory, rounds, source patch and run logs. The graphs and per-platform
CSV files in this folder are generated from these final measurements.

Linux PostgreSQL 17, SQL Server 2022 and MongoDB 9 ran in local WSL containers. Their ports were
loopback-only and no Windows firewall rule was added. The first attempts failed because the
Windows-hosted database ports could not be reached from WSL. After using local WSL containers,
PostgreSQL also needed a higher local `max_connections` setting. MongoDB needed the working
WSL-to-Windows loopback port, and the Windows `far` rerun needed the full `far` filter rather
than only `far slow`. These were setup and selection failures, not remaining blocked scenarios.

At 512 visitors, average read/read-20/store throughput ratios ranged from 1.05x to 15.75x on
Windows and 1.11x to 41.01x on Linux for Marteko setups. Those averages cover each backend's
three separate task ratios; individual tasks can be slower, particularly database writes or
bulk changes with the external databases. The page lists every setup and task separately.
Results describe one computer and this benchmark harness; they are not cloud, production, or
cross-machine measurements. See [`reports/big-bench-2026-12-10.md`](reports/big-bench-2026-12-10.md)
for the rerun summary and fixes.

## macOS, SQLite, 15 December 2026

Another computer: an Apple M4 Pro laptop with 14 cores (10 fast, 4 slow) and 24 GB, macOS 27.2.
So compare Marteko with .NET here, not with the Windows and Linux numbers above. Same tool, same
rounds: the best of 3 rounds of 4 seconds. Not so for `db set below` and `db remove below`: each
visitor sends 5 of them, and the speed comes from how long those took. The file is `results-macos.csv`.

```bash
sudo sysctl -w kern.ipc.somaxconn=1024   # until the next restart
cargo run -p marteko-bench --release --bin marteko-bench-server
```

macOS keeps at most 128 connections waiting by default (`kern.ipc.somaxconn`). With 512 visitors that
is too few: connections were reset, for both servers. Marteko and the slow test server ask for 4096,
but macOS gives no more than `somaxconn`. `CORES` does not work here: macOS has no `taskset`.

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| hello | 64,488 | 33,177 | 172,305 | 119,632 | 175,257 | 124,086 |
| log | 50,709 | 27,534 | 158,005 | 121,353 | 158,851 | 130,399 |
| one item | 61,592 | 32,392 | 170,614 | 120,467 | 174,137 | 125,240 |
| 100 items | 40,174 | 25,212 | 158,408 | 128,370 | 159,663 | 125,824 |
| send | 62,787 | 31,253 | 170,152 | 124,716 | 173,658 | 127,113 |
| db one | 55,332 | 22,293 | 163,651 | 83,632 | 163,538 | 82,792 |
| db 20 | 34,433 | 17,814 | 150,587 | 77,943 | 151,744 | 77,259 |
| db match chain | 3,322 | 3,042 | 31,496 | 25,304 | 32,898 | 24,374 |
| db store | 32,640 | 14,629 | 46,368 | 18,076 | 43,129 | 17,635 |
| db set below | 33,195 | 9,038 | 29,645 | 124 | 56,866 | 1,059 |
| db remove below | 25,445 | 10,494 | 27,142 | 88 | 45,750 | 770 |
| far | 26,980 | 15,270 | 82,192 | 62,030 | 81,605 | 60,322 |
| far slow | 18 | 18 | 1,183 | 1,184 | 9,293 | 9,238 |

- **1.6 to 2.0x with 1 visitor, and 1.2 to 1.4x with 64 or 512** without a database. `far slow` is level.
- **Reading and storing with SQLite is 1.9 to 2.6x faster** with 64 or 512 visitors. A chain of
  matches (`db match chain`) is 1.2 to 1.4x, and changing many rows at once 54 to 59x with 512 visitors.
- **Here Marteko also waits less.** With 512 visitors, 99% wait at most 3.7 ms for `hello` (.NET 5.1 ms)
  and 7.6 ms for `far` (11.7 ms). The longest wait for `far` is 11 ms, and 20 ms for .NET. Storing:
  99% within 25 ms, and 181 ms for .NET, whose longest wait was 3.3 seconds.
- Memory with 512 visitors: 165 MB for Marteko, 428 MB for .NET.
- From 1 to 4 visitors a build ran on the same laptop for a short while, so those numbers can be a
  little low. From 16 visitors on it was quiet, apart from normal desktop programs.
- Not measured on macOS: MartekoDB, Postgres, SQL Server and MongoDB.
