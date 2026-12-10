# Benchmark follow-ups — 10 December 2026

This is preliminary evidence for ASP-39, ASP-40 and ASP-41. All numbers below are short
functional checks (`QUICK=1`, two one-second rounds), not Big Benchmark results. Do not copy them
to the public performance graphs.

## ASP-39: bulk set and remove

The harness now measures `from notes where shelf is wanted set ...` and `... remove` against
Marteko and the corresponding EF Core or MongoDB bulk operation. Each visitor gets five fresh
three-note groups per round. Preflight checks changed notes, deleted notes and an untouched
neighbor group. This avoids measuring a delete that has already become a no-op.

At 64 visitors, short-run request rates (Marteko / .NET) were:

| Backend | `set below` | `remove below` |
| --- | ---: | ---: |
| PostgreSQL | 1,693 / 12,510 per second | 6,312 / 12,524 per second |
| SQL Server | 2,258 / 4,232 per second | 1,814 / 2,749 per second |
| MongoDB | 1,818 / 5,067 per second | 1,918 / 5,301 per second |

These are only signals for the full run. In particular, Marteko's set/remove tail latency is
high on PostgreSQL and SQL Server at 64 visitors. The checked-in benchmark page and CSVs remain
unchanged until a full run produces comparable measurements for all six visitor levels.

## ASP-40: databases local to WSL

Added `benchmarks/linux-databases.sh` to run PostgreSQL 17, SQL Server 2022 and MongoDB 9 in
Podman. Published ports bind to WSL loopback; MongoDB binds to `127.0.0.1`; credentials and its
replica-set key live in a mode-600/mode-400 WSL state directory outside Git. The script only
removes containers carrying its ASP-40 label. It adds no firewall rule.

The `db one`, `db 20`, `db store`, `db set below` and `db remove below` quick checks passed on
all three backends at 1 and 64 visitors, including data-isolation preflight. The full six-level
profile and archive are still due. SQL Server exposed a setup timeout: seeding 91,000 fixture
rows took about 16.6 seconds in Marteko, over the former 10-second client timeout. The harness
now gives only fixture loading 120 seconds; measured requests retain the 10-second timeout.

## ASP-41: Linux `far` tail latency

Two untraced, focused 512-visitor runs reported:

| Run | Marteko requests/s | Marteko p99 / max | .NET requests/s | .NET p99 / max |
| --- | ---: | ---: | ---: | ---: |
| 1 | 259,991 | 14.35 / 168.17 ms | 97,258 | 12.50 / 79.61 ms |
| 2 | 270,648 | 14.53 / 101.76 ms | 94,571 | 13.86 / 68.81 ms |

The p99 gap was small in these quick runs; maximum wait stayed higher for Marteko and varied
between runs. That supports the existing finding that tail spikes are not fully explained by a
steady per-request slowdown.

Linux `perf` is unavailable for the running WSL kernel (`6.18.58.1-microsoft-standard-WSL2`).
A targeted `strace` attach to the two Marteko processes saw about 67% of traced syscall time in
`futex`, 28% in `recvfrom`, 4% in `sendto`, and very little in `epoll_wait`. It attached to more
than 1,200 threads and changed timing substantially, so those percentages are diagnostic only,
not evidence that a specific syscall caused the latency. Source inspection shows Linux uses the
`Crew` worker threads for busy requests and epoll watchers for quiet connections. Thread wakeups
and waiting on downstream socket reads are plausible contributors; the trace does not prove
which one dominates.

Next useful evidence: run the full untraced `far` profile overnight, then profile the same case
on native Linux or with kernel-compatible sampling. If the high tail repeats, compare a
bounded/cooperative outbound-I/O path against the current blocking `far` request before changing
Linux scheduling. No server behavior was changed in this follow-up.

## Rerun commands

Start the local backends with `bash benchmarks/linux-databases.sh up`, then load
`/root/.local/state/marteko-bench-linux/addresses.sh` in WSL. For example:

```bash
DATABASE=postgres ADDRESS="$BENCH_POSTGRES_ADDRESS" QUICK=1 \
  cargo run --release --bin marteko-bench-server -- db
DATABASE=sql\ server ADDRESS="$BENCH_SQLSERVER_ADDRESS" QUICK=1 \
  cargo run --release --bin marteko-bench-server -- db
DATABASE=mongodb ADDRESS="$BENCH_MONGODB_ADDRESS" QUICK=1 \
  cargo run --release --bin marteko-bench-server -- db
DATABASE=postgres ADDRESS="$BENCH_POSTGRES_ADDRESS" QUICK=1 QUICK_VISITORS=512 \
  cargo run --release --bin marteko-bench-server -- far
```

Stop and remove only these local backend containers with `bash benchmarks/linux-databases.sh down`.
