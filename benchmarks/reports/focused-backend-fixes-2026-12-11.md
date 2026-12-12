# Focused backend fix benchmarks — 11 December 2026

These are short checks of the recent PostgreSQL, SQL Server and MongoDB write changes. They are
not Big Benchmark results and must not replace the published CSVs or graphs.

## Method

- Ubuntu 24.04 WSL2; local PostgreSQL 17, SQL Server 2022 and MongoDB 9 containers, bound to WSL
  loopback. Containers and temporary credentials were removed after the runs.
- `QUICK=1`, two one-second rounds, best throughput reported at 64 and 512 visitors.
- MongoDB .NET uses `WriteConcern.WMajority`, matching Marteko's durable writes.
- Each run loads 91,000 fixture notes first. The harness preflights the bulk set/remove changes.

## Request throughput

Requests per second; ratio is Marteko divided by .NET.

| Backend | Task | 64 visitors M / .NET (ratio) | 512 visitors M / .NET (ratio) |
| --- | --- | ---: | ---: |
| PostgreSQL | store | 13,569 / 11,178 (1.21x) | 21,894 / 14,236 (1.54x) |
| PostgreSQL | set below | 11,732 / 9,571 (1.23x) | 19,033 / 11,629 (1.64x) |
| PostgreSQL | remove below | 13,104 / 9,786 (1.34x) | 21,290 / 12,662 (1.68x) |
| SQL Server | store | 3,343 / 3,137 (1.07x) | 4,299 / 3,582 (1.20x) |
| SQL Server | set below | 3,617 / 2,267 (1.60x) | 4,870 / 4,879 (1.00x) |
| SQL Server | remove below | 3,194 / 1,744 (1.83x) | 4,216 / 4,337 (0.97x) |
| MongoDB | store | 6,291 / 5,007 (1.26x) | 9,600 / 4,828 (1.99x) |

## Fixture load time

Time to add 91,000 notes before measured requests:

| Backend | Marteko | .NET |
| --- | ---: | ---: |
| PostgreSQL | 1.47–1.49 s | 4.84–4.99 s |
| SQL Server | 1.61–1.79 s | 4.04–4.29 s |
| MongoDB | 0.65 s | 0.72 s |
| SQLite | 0.06 s | 2.56 s |
| MartekoDB local | 0.05 s | 2.76 s |
| MartekoDB server | 0.12 s | 2.84 s |

The queued no-ID insert path improves PostgreSQL and SQL Server fixture loading substantially.
SQLite and MartekoDB already avoid the same per-row network wait and were left unchanged. SQL
Server's bulk set/remove are near parity at 512, so the short run does not establish a stable win
at that load. Repeat with the full benchmark before publishing figures.
