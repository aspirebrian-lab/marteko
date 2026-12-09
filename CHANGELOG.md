# Marteko release notes

## Unreleased

- SQLite and PostgreSQL can multiply a Decimal field in a filtered bulk update with a typed factor. PostgreSQL uses the existing row-by-row path for values outside the safe range. [ASP-29](https://linear.app/aspirebrian-lab/issue/ASP-29/more-in-queries-two-lists-in-one-question-and-highest-lowest-and)

- Group by several fields in one query, such as `group by customer, month`. Each combination gets its own group. [ASP-29](https://linear.app/aspirebrian-lab/issue/ASP-29/more-in-queries-two-lists-in-one-question-and-highest-lowest-and)

- Match two lists with named rows and a condition. Use `match if found` to keep rows that have no partner. [ASP-29](https://linear.app/aspirebrian-lab/issue/ASP-29/more-in-queries-two-lists-in-one-question-and-highest-lowest-and)
- Get the highest, lowest or average value from a numeric list or a field in a group. Empty input gives `nothing`. [ASP-29](https://linear.app/aspirebrian-lab/issue/ASP-29/more-in-queries-two-lists-in-one-question-and-highest-lowest-and)

- Render completed OpenUI Lang responses with registered, typed Marteko parts. The adapter supports references, data arguments and a stack layout. [ASP-31](https://linear.app/aspirebrian-lab/issue/ASP-31/render-openui-responses-with-marteko-parts)
- Try a summary, chart or list of daily totals in the [OpenUI demo](https://martekolang.com/docs/pages/#openui). It uses sample data in the browser. Streaming and model-driven actions are outside this first version.

## 0.1.2 · December 9, 2026

The first published GitHub release is an early preview of the language, its web tools and MartekoDB.

- **Install with one command.** Prebuilt CLI and SDK bundles for Windows x64, Linux x64 and ARM64, and macOS Intel and Apple Silicon. The installer provisions Rust and the WebAssembly target when needed. The release workflow checks `marteko new` and `marteko dev` on all five targets. [ASP-15](https://linear.app/aspirebrian-lab/issue/ASP-15/install-marteko-without-rust-and-without-the-code)
- **Build pages and charts.** Typed page addresses, typed events from a part to its parent, reactive line and bar charts, and development reloads that preserve compatible page values. `marteko build` generates routing configuration for Azure Static Web Apps. [ASP-17](https://linear.app/aspirebrian-lab/issue/ASP-17/pages-with-a-value-in-the-address-like-pens3) · [ASP-18](https://linear.app/aspirebrian-lab/issue/ASP-18/a-part-that-tells-something-to-its-page) · [ASP-7](https://linear.app/aspirebrian-lab/issue/ASP-7/charts-in-the-language-line-chart-and-bar-chart) · [ASP-23](https://linear.app/aspirebrian-lab/issue/ASP-23/marteko-dev-keeps-what-you-typed-after-a-change)
- **Query and manage data.** Use `group by` and `sum of` in queries. MartekoDB supports disk-backed storage with an in-memory cache, a standalone server, backup and restore, and a local data browser. The CLI imports and exports JSON and CSV. [ASP-26](https://linear.app/aspirebrian-lab/issue/ASP-26/group-by-and-sum-of-in-queries) · [ASP-25](https://linear.app/aspirebrian-lab/issue/ASP-25/martekodb-backups-export-and-a-way-to-look-at-your-data)

### VS Code

The extension is versioned separately. **Marteko for VS Code 0.1.3** is available in the Marketplace, with live diagnostics and muted indentation guides in Marteko Dark. Installation from the Marketplace was verified on Windows. [Marketplace](https://marketplace.visualstudio.com/items?itemName=marteko.marteko-lang) · [ASP-16](https://linear.app/aspirebrian-lab/issue/ASP-16/the-vs-code-extension-in-the-marketplace)

### Validation still open

MartekoDB read and wrote test records on Azure Container Apps using managed identity. A scheduled Azure Blob backup was restored locally. The end-to-end example API with Key Vault and Azure SQL writes still needs Azure validation. Live SQL Server aggregation also remains to be verified. [ASP-19](https://linear.app/aspirebrian-lab/issue/ASP-19/try-servers-and-databases-on-the-real-azure) · [ASP-26](https://linear.app/aspirebrian-lab/issue/ASP-26/group-by-and-sum-of-in-queries)

[GitHub release and downloads](https://github.com/aspirebrian-lab/marteko/releases/tag/v0.1.2)
