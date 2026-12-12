# Marteko release notes

## Unreleased

## 0.2.1 · December 12, 2026

- Improve chained database matches on PostgreSQL and SQL Server with indexed join keys that preserve Marteko's missing-number behavior. PostgreSQL also reuses prepared match statements.
- Fix the benchmark fixtures and use an asynchronous MongoDB cursor in the .NET baseline so the high-load comparisons can finish.
- Publish Windows and WSL2 measurements for chained matches. PostgreSQL leads at all measured loads. SQL Server still trails on Windows at 64–512 visitors, and MongoDB trails slightly at 1–4 visitors on both platforms. [Measurements](https://martekolang.com/speed)

## 0.2.0 · December 11, 2026

This release adds project architecture rules, a full-stack starter, more database query features, an OpenUI adapter and database write improvements.

### Build complete applications
- **Project boundaries.** Add an `architecture.mko` file to choose Clean, Layered, Modular or custom rules. The compiler checks references, exports and cycles. See [Project boundaries](https://martekolang.com/docs/architecture).
- **Full-stack starter.** `marteko new` can create a project board with pages, forms, an API and local MartekoDB.
- **Direct HTTPS.** Configure a certificate chain and key in app settings. Certificate replacement is checked without restarting. Direct HTTPS uses one thread per connection; high-traffic services should use a front proxy for now.

### Query and store data
- Group by several fields, calculate highest, lowest or average, and match two lists using named rows.
- PostgreSQL, SQL Server and MongoDB perform supported grouping and highest/lowest operations in the database.
- SQLite and PostgreSQL can multiply a Decimal field in a filtered bulk update with a typed factor. PostgreSQL uses its row-by-row path outside the safe range.
- Batch remote inserts when code does not need generated IDs. Final atomic updates and deletes avoid Marteko’s wider list turn where supported.

### Interfaces and integrations
- Render completed OpenUI Lang responses with registered, typed Marteko parts. The docs include a sample chat with fixed fake responses; it needs no AI service or provider key. Streaming and model-driven actions are not supported.
- **VS Code extension 0.1.3** is available separately in the Marketplace, with live diagnostics and soft indentation guides. Its version is independent of the CLI release.

### Database performance measurements
The December 11 full benchmark covered Windows 11 and Ubuntu 24.04 in WSL2, with local databases and a .NET 10 baseline. After the MongoDB fix, its four bulk set/remove profiles were rerun with the same six visitor levels, three rounds, 3-second warmup and 4-second measured rounds. At 512 visitors, the 24 database set/remove comparisons ranged from 0.97× to 83.12× Marteko throughput; the lowest was Linux SQL Server set at 0.97×. These are measurements from one development machine, not Azure or production results. [Full report](https://github.com/aspirebrian-lab/marteko/blob/main/benchmarks/reports/big-bench-2026-12-11.md) · [Measured data](https://github.com/aspirebrian-lab/marteko/blob/main/benchmarks/results-big-bench.csv)

### Validation limits
The Linux MartekoDB profile logged transient SQLite/EF Core locking errors in the .NET comparison; read that comparison cautiously. Full Azure validation of the example API with Key Vault and Azure SQL remains open. See [ASP-19](https://linear.app/aspirebrian-lab/issue/ASP-19/try-servers-and-databases-on-the-real-azure).

[GitHub release and downloads](https://github.com/aspirebrian-lab/marteko/releases/tag/v0.2.0)

## 0.1.2 · December 9, 2026

The first published GitHub release is an early preview of the language, its web tools and MartekoDB.

- **Install with one command.** Prebuilt CLI and SDK bundles for Windows x64, Linux x64 and ARM64, and macOS Intel and Apple Silicon. The installer provisions Rust and the WebAssembly target when needed. The workflow checks `marteko new` and `marteko dev` on all five targets. [ASP-15](https://linear.app/aspirebrian-lab/issue/ASP-15/install-marteko-without-rust-and-without-the-code)
- **Build pages and charts.** Typed page addresses, typed events, reactive line and bar charts, compatible development reloads and Azure Static Web Apps routing. [ASP-17](https://linear.app/aspirebrian-lab/issue/ASP-17/pages-with-a-value-in-the-address-like-pens3) · [ASP-18](https://linear.app/aspirebrian-lab/issue/ASP-18/a-part-that-tells-something-to-its-page) · [ASP-7](https://linear.app/aspirebrian-lab/issue/ASP-7/charts-in-the-language-line-chart-and-bar-chart) · [ASP-23](https://linear.app/aspirebrian-lab/issue/ASP-23/marteko-dev-keeps-what-you-typed-after-a-change)
- **Query and manage data.** `group by`, `sum of`, disk-backed MartekoDB with an in-memory cache, a standalone server, backup/restore, a local data browser, JSON and CSV import/export. [ASP-26](https://linear.app/aspirebrian-lab/issue/ASP-26/group-by-and-sum-of-in-queries) · [ASP-25](https://linear.app/aspirebrian-lab/issue/ASP-25/martekodb-backups-export-and-a-way-to-look-at-your-data)

MartekoDB read and wrote test records on Azure Container Apps using managed identity; a scheduled Azure Blob backup was restored locally. The end-to-end example API with Key Vault and Azure SQL writes still needs Azure validation.

The VS Code extension is versioned separately. [Marteko for VS Code 0.1.3](https://marketplace.visualstudio.com/items?itemName=marteko.marteko-lang) is in the Marketplace.
