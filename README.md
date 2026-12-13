# Marteko

<img src="website/public/marteko.svg" alt="Marteko, a little monkey with a yellow scarf" width="160">

A readable language that compiles to Rust, for programs, servers and pages. With a fast
frontend framework, a component library, a design system and a command line tool.
A marteko is a little monkey, in the dialect of Ghent.

**[The site, with the docs and examples](https://martekolang.com)**

```kotlin
server Shop

// Say hello
answer load "/api/hello/{name}"
input: Text name
returns: Text
    return "Hello {name}"
```

A server has what .NET needs packages for: services, actions and events, live news, a
database, logging in, settings with secrets from Azure Key Vault, calls to other servers,
checks on what arrives, documentation, a log with OpenTelemetry, and tests with fakes. `marteko publish` makes a small
container of it for any cloud, without Docker.

It uses little code that others made: `rustls` for HTTPS to other servers, SQLite for the
database, and `mimalloc` for memory in a container.

[Benchmarks](#benchmarks) | [Install](#install-the-command-line-tool-once) |
[The language](#the-marteko-language) | [Servers](#servers) | [Create an app](#create-an-app) |
[To the cloud](#to-the-cloud) | [Known limits](#known-limits-01)

| Folder | What |
| --- | --- |
| `marteko/` | The framework: reactivity, rendering, components, the browser bridge |
| `marteko-cli/` | The `marteko` command: `new`, `dev`, `build`, `run`, `test`, `publish`, `check`, `rust`, `lsp` |
| `marteko-lang/` | The Marteko language: a compiler from `.mko` files to Rust |
| `marteko-server/` | What a server in Marteko runs on: HTTP, checks on what arrives, `/docs` |
| `benchmarks/` | Marteko against hand-written Rust and C, and its servers against .NET. See `benchmarks/README.md` |
| `chat-server/` | A chat backend (JSON API + live events). See `chat-server/API.md` |
| `chat-shared/` | Rust types for that API, usable from an app |
| `examples/hello/` | A Marteko program: types, lists, queries, `can fail`, a class |
| `examples/api/` | A Marteko server: the API of a small chat, with services, actions, live news, another server and documentation |
| `examples/chat/` | A Marteko page app: the chat frontend, live on `examples/api` or on `chat-server` |
| `website/` | The site of Marteko, in Marteko: explanation of the language, with examples that the compiler checks |
| `editors/vscode/` | The VS Code extension: colours, errors while you type, hover, go to definition, and completion. Install from the [VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=marteko.marteko-lang). |
| `docs/GUIDE.md` | Everything Marteko can do, with examples |

```powershell
marteko run examples\hello\hello.mko   # a program
marteko run examples\api\api.mko       # an API, on :8080/docs
cd examples\chat; marteko dev          # the chat, on :3000
```

## Benchmarks

The same server twice: in Marteko, and as a .NET 10 minimal API with Entity Framework Core.
Measured on one computer with 20 threads (Intel i5-13600KF). The visitors run on
it too, so they use a large part of it. These are the best of 3 rounds.

### Windows 11 · December 9, 2026

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="benchmarks/graphs/speed-dark.svg">
  <img alt="Six line graphs with requests per second for 1 to 512 visitors on Windows, Marteko and .NET" src="benchmarks/graphs/speed-light.svg">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="benchmarks/graphs/waiting-dark.svg">
  <img alt="Three line graphs with waiting time and memory for 1 to 512 visitors on Windows, Marteko and .NET" src="benchmarks/graphs/waiting-light.svg">
</picture>

Requests per second, with SQLite as the database:

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| One word | 43,841 | 29,730 | 348,710 | 287,948 | 284,814 | 267,867 |
| 100 items as JSON | 28,502 | 19,783 | 261,720 | 205,118 | 226,758 | 182,388 |
| Receive and check JSON | 40,992 | 26,089 | 350,842 | 287,612 | 281,528 | 265,987 |
| Read from the database | 36,500 | 12,493 | 320,272 | 83,499 | 268,807 | 83,003 |
| Store in the database | 13,856 | 6,114 | 18,796 | 7,366 | 18,467 | 8,995 |
| Ask another server | 18,736 | 12,252 | 156,582 | 125,901 | 141,161 | 121,723 |

- At 512 visitors, Marteko handled 3.24x as many single-record reads and 2.05x as many writes per second as .NET with SQLite.
- Marteko started in 36 ms and used 81 MB at 512 visitors. .NET started in 598 ms and used 254 MB.
- The longest request that called another server took 1.23 seconds in Marteko at 512 visitors.

### Linux

Ubuntu 24.04 in WSL2, on the same computer.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="benchmarks/graphs/speed-linux-dark.svg">
  <img alt="Six line graphs with requests per second for 1 to 512 visitors on Linux, Marteko and .NET" src="benchmarks/graphs/speed-linux-light.svg">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="benchmarks/graphs/waiting-linux-dark.svg">
  <img alt="Three line graphs with waiting time and memory for 1 to 512 visitors on Linux, Marteko and .NET" src="benchmarks/graphs/waiting-linux-light.svg">
</picture>

| Task | 1 visitor: Marteko | .NET | 64 visitors: Marteko | .NET | 512 visitors: Marteko | .NET |
| --- | --- | --- | --- | --- | --- | --- |
| One word | 32,144 | 21,330 | 1,509,857 | 496,138 | 1,267,818 | 568,490 |
| 100 items as JSON | 23,818 | 14,703 | 565,915 | 235,650 | 445,077 | 262,758 |
| Receive and check JSON | 32,358 | 18,724 | 1,250,067 | 388,708 | 800,338 | 471,800 |
| Read from the database | 29,110 | 9,868 | 1,051,923 | 71,142 | 932,994 | 75,105 |
| Store in the database | 10,661 | 5,627 | 12,652 | 9,160 | 12,522 | 9,812 |
| Ask another server | 15,684 | 9,427 | 457,662 | 196,412 | 353,973 | 191,292 |

- **With 64 visitors, Marteko is 2.3 to 15x faster, and 1.4x for storing.**
- **The longest wait is worse than in .NET** when it is very busy. With 512 visitors who ask for one
  word it is 130 ms, and 21 ms in .NET. 99% of them wait less in Marteko: 2.5 ms, and 4.7 ms in .NET.
- Writing a log line for every request is level with 512 visitors (0.98x).
- WSL2 is a virtual machine. A real Linux server can give other numbers.

### Other databases

Windows, and the databases run on the same computer, without encryption. For MongoDB, .NET uses the
client of MongoDB itself.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="benchmarks/graphs/databases-dark.svg">
  <img alt="Six line graphs with requests per second for 1 to 512 visitors, reading and storing with Postgres, SQL Server and MongoDB, Marteko and .NET" src="benchmarks/graphs/databases-light.svg">
</picture>

| 64 visitors | Read: Marteko | .NET | Store: Marteko | .NET |
| --- | --- | --- | --- | --- |
| SQLite | 314,106 | 84,573 | 18,675 | 8,582 |
| Postgres | 138,936 | 70,971 | 56,360 | 46,614 |
| SQL Server | 98,730 | 69,221 | 30,536 | 20,826 |
| MongoDB | 93,072 | 30,570 | 14,540 | 6,061 |

[MartekoDB](#martekodb) has its own graph. On Linux, Postgres and SQL Server are not measured.
Not measured at all: HTTPS, a real cloud, and a database on another computer.

### Programs

Against hand-written Rust and C (Ubuntu 24.04 WSL2, 13 December 2026, i5-13600KF, 20 threads):

| Task | Marteko | Rust | C |
| --- | --- | --- | --- |
| 125 million function calls | 68 ms | 67 ms | 38 ms |
| Filter and sort four million numbers | 16 ms | 15 ms | 111 ms |
| Search and sort 524,288 people | 32 ms | 31 ms | 35 ms |
| Pi in 200 million steps | 146 ms | 147 ms | 146 ms |

Each is the fastest of five runs. Rust and generated Marteko use `opt-level=3`; C uses `-O3`.
These are four particular programs, not a general language ranking. In the list task C uses the
standard `qsort` with a comparator, while Rust uses `sort_unstable_by`.

Server measurements are in the `results*.csv` files in [`benchmarks/`](benchmarks). The four program
timings and their exact setup are in the [13 December microbenchmark report](benchmarks/reports/programs-2026-12-13.md).
See [`benchmarks/README.md`](benchmarks/README.md) for the method. Run the program benchmarks with
`cargo run -p marteko-bench --release`; rebuild server graphs with
`cargo run -p marteko-bench --release --bin marteko-bench-server`.

## Install the command line tool (once)

On Windows, run in PowerShell:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/aspirebrian-lab/marteko/main/scripts/install.ps1)))
```

On Linux or macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/aspirebrian-lab/marteko/main/scripts/install.sh | sh
```

The installer downloads the CLI and the SDK. It sets up a minimal Rust
toolchain if needed and adds the WebAssembly target. Open a new terminal,
run `marteko new my-app`, then run `marteko dev` from that folder. Repeat
the same install command to update. [Release downloads](https://github.com/aspirebrian-lab/marteko/releases/latest)

The Linux and macOS bundles support x64 and ARM64. The Windows bundle is
x64 and uses emulation on Windows ARM64. Builds of native programs may also
need your platform's linker or C toolchain.

To build the CLI from a checkout with Rust already installed:

```powershell
cargo install --path marteko-cli
```

`mko` is a short name for `marteko`.

## The Marteko language

A language that reads like sentences and compiles to Rust.

```kotlin
type Channel
    Id id
    Text name

List of Channel channels = list new Channel with id 1, name "general"
for each Channel channel in channels
    print "#{name of channel}"
```

| Command | What it does |
| --- | --- |
| `marteko run hello.mko` | Check, turn into Rust, and run (with every other `.mko` file in the folder) |
| `marteko test` | Run every `test` in this folder; `marteko test examples\api` for another one |
| `marteko publish hello.mko` | Make a container image. See [To the cloud](#to-the-cloud) |
| `marteko data` | See the data of the server in this folder, in your browser. See [Your data](#your-data) |
| `marteko backup to shop.backup` | Copy a whole MartekoDB, also while it runs; `marteko restore shop.backup` puts it back |
| `marteko export to shop-data` | Write every list of any database to a file; `marteko import from shop-data` reads them |
| `marteko check hello.mko` | Only check |
| `marteko rust hello.mko` | Show the Rust code Marteko makes |
| `marteko lsp` | The language server: an editor starts it for errors, hover and go to definition |

The basics: types, functions, `if`, `for each`, lists, `find` with
`if nothing`, texts with `{ }`, `print`, query blocks (`from`, `where`,
`sort by`, `take`, `skip`, `select`, `distinct`, `group by`), `count of ... where`,
`sum of`, `any in`, `all in`, `next id of` (a new id for a list), `can fail` with `if it fails`, `try` and `fail`, and
classes with `input:` and `keep:`. A class goes in its own `.mko` file; only
the start file has loose code.

Pages for the browser: `page`, `show`, `when`, `load`, `post`,
`reload`, `listen to` for live events, `optional` fields, `with class "x" when ...`,
and `+`, `-`, `*` for numbers. See [A page in Marteko](#a-page-in-marteko).

Choice types: `choice Shape` with cases (`Circle` with fields, `Dot` without),
and `check shape` with an `is Circle` block per case; the compiler refuses a
`check` that forgets a case. Inside `is Circle`, `shape` is a Circle. Also
`if shape is a Circle`. They become a Rust `enum` and `match` (programs only,
not yet on pages).

Any type: `type Box of Item`, `choice Answer of Value`, `class Stack of Item`
and `function largest of Item`; two with `type Pair of Left and Right`. You say
what it is where you store it (`Box of Number box`), and a call works it out by
itself. A function that prints, sorts or compares its `Item` only takes types
that can do that. They become Rust generics (programs only, not yet on pages).

### Servers

`server Chat` with an `answer` per address; `marteko run` starts it.

```kotlin
server Shop

List of Text orders = empty list

// Place an order
answer post "/api/orders"
input: Text order
returns: Number
can fail
    if order is empty
        fail "say what you want"
    add order to orders
    return count of orders
```

- What stands at the top is shared by everyone, and in memory: it is gone when
  the server stops. Marteko makes sure two visitors do not change it at once.
- `{channel}` in an address is an input. Other inputs come after the `?`
  (`answer load`) or are what is sent (`answer post`). Marteko checks them first.
- `fail` sends the text back with status 400, for `if it fails` on a page.
- `/docs` shows every address, type and comment, and lets you try them.
  `/openapi.json` is the same for other tools. `MARTEKO_DOCS=off` hides both.
- It listens on this computer only, on port 8080. Set `PORT` and `HOST` to
  change that. Use `settings Https` to serve TLS directly, or put a web server
  in front for high-traffic deployments.

Services: classes that answers use, made by Marteko (dependency injection).

```kotlin
// shop.mko
server Shop
one for everyone: MemoryOrders as OrderStore with orders empty list

// orders.mko
answer post "/api/orders"
input: Text order
uses: OrderStore store
returns: Number
    in store save with order
    return in store size
```

- `contract OrderStore` is an interface: the first lines of its functions. A
  class with `acts as: OrderStore` must have them all.
- `one for everyone:` is a singleton, `one per request:` is scoped, and
  `new every time:` is transient. A class can have `uses:` too.
- The compiler refuses a service that nobody gives, services in a circle, and
  a `one for everyone` that holds a `one per request`.
- Functions that only read can run at the same time; one that changes the
  service runs alone. Other visitors can come in between two calls, so put what
  must happen together in one function of the service.
- `answer` blocks can be in any file of the folder.

Actions and events: what the app can do, apart from the addresses (MediatR).

```kotlin
event OrderPlaced
    Text order

action PlaceOrder
input: Text order
uses: OrderStore store
    in store save with order
    announce new OrderPlaced with order order

when announced OrderPlaced news
    log "New order: {order of news}"

before every action
    log "Start: {action}"

answer post "/api/orders"
input: Text order
    run PlaceOrder with order
```

- `run` works in answers, actions, `when announced` blocks and the functions of
  the server file. The action shares the `one per request` services.
- `announce` runs every block that waits for the event, one after the other, and
  goes on when they are done. Such a block cannot fail.
- `before every action` can have `can fail`: a `fail` there stops the action.
  `after every action` always runs, also when the action failed.
- `new Message from sent with id 1` copies the fields with the same name and
  type (AutoMapper); you give the others.

Live news: the page keeps its connection open, and hears it at once (SignalR).

```kotlin
answer listen "/api/orders/live"
sends: Text
    when announced OrderPlaced news
        send order of news
```

- On a page: `listen to "/api/orders/live" with Text order`. The browser connects
  again by itself. What happened in between is not sent again: use `reload`.
- It goes one way (Server-Sent Events); a page sends with `post`.
- Lines above `when announced` run once, when someone starts to listen. With
  `can fail` they can refuse.
- It works inside one running server: two servers do not hear each other yet.
  At most 16,384 connections are open at the same time, live ones included (1024 on macOS).
  In Linux, 10,000 live ones use 34 MB, and all of them hear the news within 20 ms.

A database: lists that stay when the server stops (Entity Framework Core). It is
SQLite at first, so it is one file and there is nothing to install on Windows; other
systems need the library `sqlite3`. It can also be [MartekoDB](#martekodb),
which is faster, or [Postgres, SQL Server, Azure SQL or MongoDB](#where-the-database-is).

```kotlin
database ShopData
    List of Order orders

action PlaceOrder
input: NewOrder wish
uses: ShopData
returns: Order
    Order order = new Order from wish
    add order to orders
    return order

answer load "/api/customers/{customer}/orders"
input: Id customer
uses: ShopData
returns: List of Order
    List of Order found =
        from orders
        where customer_id is customer
        sort by id, newest first
        take 20
    return found
```

- `uses: ShopData` has no name behind it: use `orders` itself, like any other
  list. It works in answers, actions, `when announced`, classes and tests.
- Every type in it has an `Id id`. Leave it out of `new`: after `add`, it is there.
- The database does `where`, `sort by`, `take`, `skip`, `find`, `count of`, `any` and
  `all` itself. What it cannot do, like `ends with`, Rust does with what is left. What a
  visitor sends is never part of the SQL text.
- `set` or `remove` below `from` and `where` changes everything that fits, without reading it
  first. This works for every list, also outside a database:

  ```kotlin
      from pens
      where colour is "red"
      set sold to true

      from pens
      where sold
      remove
  ```

  Without `where` it is an error. For the whole list, write `where true`. When the new value is
  different for each item (`set price to price * 2`), or the database does not know the `where`
  (`ends with`), the server reads the items first. For more fields, use a
  comma: `set sold to true, price to 0`.
  Builds from source let SQLite, PostgreSQL, SQL Server, MongoDB and MartekoDB execute
  `set price to price * factor` for one Decimal field when the filter can run in the database.
  The compiler fixes the operation and fields, and sends the factor and filter inputs separately
  as typed values. PostgreSQL and SQL Server check numeric limits in the same transaction;
  MongoDB also falls back for missing, non-numeric or out-of-range values. Unsupported filters,
  expressions and other cases use the normal row-by-row path. The direct MartekoDB `/ask` query
  words do not support computed updates; use this operation in compiler-generated app code.
- `group by` makes one item for everything that is the same. The next line is `select`, with
  that field and `group`, the items that are in it:

  ```
  List of ColourCount counts =
      from pens
      group by colour
      select new ColourCount with colour colour, pens count of group, total sum of price
      where pens is more than 1
  ```

  `sum of` a Number or a Decimal and `count of group` are done by the database, also after a
  `where`. With `count of group where ...` Rust does it, with the pens the database gives.
  Builds from source also support comma-separated keys, such as `group by customer, month`.
  Marteko groups the rows after fetching them from the database.
- A query can combine several lists with `from orders as order` and consecutive `match ... as ... where ...` steps before `select`. Later conditions can use earlier aliases. Use `match if found` to keep an incoming row when that step finds nothing. Filter, sort or page the selected rows in a separate query. Builds from source let SQLite, PostgreSQL, SQL Server, MongoDB and MartekoDB match stored lists when each step compares same-type Number or Id fields by equality against an earlier required row. Embedded and standalone MartekoDB use this path when indexes are available. Other cases match in memory.
- The compiler sees which fields you search by with `is`, and makes the indexes.
- There is no `SaveChanges`. An answer or action stores everything when it is done,
  or nothing when it fails. Live news waits until it is stored.
- There are no migrations. A new field gets an empty value in what was stored
  before; a field you remove stays in the database. A field with another type stops
  the server at the start, with what to do about it.
- The file is `ShopData.db`, next to your `.mko` files. Without `marteko run` it is
  in the folder where you start the server. `MARTEKO_DATA` names another folder.
- Every test starts with an empty database in memory.
- To change something that is stored: `set` a field, and then
  `update order in orders`. It takes the place of the one with the same id, and does
  nothing when that is not there. It works for every list of a `type` with `Id id`.
- `List of Order orders = firstOrders` says what is in a list when it is new. Later,
  and in tests, Marteko does not look at it.
- One server has one database.

#### Where the database is

Your code stays the same for every kind of database. Where it is, is in `app.settings`:

```kotlin
environments: dev, prd

secrets
    prd = azure "https://shop-prd.vault.azure.net"

database ShopData
    dev = sqlite
    prd = postgres secret "shop-database"
```

- It can be `sqlite`, `postgres`, `mongodb`, `sql server`, which is also for Azure SQL, or
  `marteko`, which is [below](#martekodb).
  Without environments: `database ShopData = sql server secret "shop-database"`.
- The secret is the address, as a URL (`postgres://me:password@server/shop`) or the way .NET
  and Azure write it (`Server=server,1433;User ID=me;Password=...;Database=shop`). An address without a
  password can be in the file itself. `ShopData__address` from outside goes before both.
- For your own computer: write only `dev = postgres`, and put `ShopData`, with
  `address = "..."` below it, in `app.local.settings`.
- Marteko makes the tables and the indexes. The database itself must be there already.
- The connection is safe (TLS), and the certificate is checked, except on your own computer.
  For Postgres, `sslmode=no-verify` does not check it, and `sslmode=disable` does without TLS.
  For SQL Server that is `TrustServerCertificate=true` and `Encrypt=false`. Then the password
  still goes over TLS.
- 30 connections are open at most, and 100 for MongoDB; `Maximum Pool Size=50` changes that. A connection that
  breaks is made again. At the start, the server waits 30 seconds for the database.
- More copies of the server can use one database. Everything is as if one visitor came after
  the other (`SERIALIZABLE`). When two get in each other's way, Marteko does one of them again.
  You see nothing of that.
- A service that changes what it has in memory cannot ask a database on another computer in
  the same function: everyone would wait. The compiler says so.
- Tests still have an empty database in memory, so they need no server.
- Logging in to them is with a name and a password. Windows and Entra are not there yet.
- Small differences: a text in Postgres cannot have the sign with number 0 in it. SQL Server
  cannot look for a part (`contains`) of more than 4000 letters, and cannot keep a Decimal that
  has no end. In SQL Server, `sort by` a text puts emoji before a few rare letters.

In MongoDB, a list is a collection, and an item is a document. A list or a `type` inside an item
is a real list or document there too, so other programs can read it.

- The address is the one that MongoDB or Atlas gives you, with the name of the database in it:
  `mongodb+srv://me:password@shop.abc.mongodb.net/shop`. `tls=false` does without TLS.
- It needs MongoDB 5 or newer, as a replica set. Atlas is one already. For your own computer:
  start `mongod --replSet rs0`, and run `rs.initiate()` once in `mongosh`.
- An `Id` is still a number, and Marteko gives it.
- Answers that look for something and then store something, like "is this name free?", are
  also safe here. In one list they go one after the other: here that was about 1400 each second. Answers
  that only look with `id is ...` do not wait for each other.
- One thing is less strict than in the others. When an answer finds an item with `id is ...`, and changes
  only something else, that item can change or go in the same moment.

#### MartekoDB

It is made for storing and finding very fast. There is nothing to install, and no database server
to pay for:

```kotlin
environments: dev, prd

database ShopData
    dev = marteko
    prd = marteko azure "https://shop.blob.core.windows.net/data"
```

What is used often is in the memory of your server, so mostly it asks nobody. In a folder, the
rest is on the disk. Every change goes to the end of a log. With 64 visitors (Windows, 9 December
2026):

| Answers each second | MartekoDB | SQLite in Marteko |
| --- | --- | --- |
| Find one note | 356,016 | 320,272 |
| The last 20 of a shelf | 300,796 | 224,406 |
| Store a note | 248,805 | 18,796 |

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="benchmarks/graphs/martekodb-dark.svg">
  <img alt="Three line graphs with requests per second for 1 to 512 visitors, MartekoDB and SQLite, both in Marteko" src="benchmarks/graphs/martekodb-light.svg">
</picture>

These results use the disk-backed version of MartekoDB.

With only `marteko`, it is the folder `ShopData.data`, in the folder `MARTEKO_DATA` or where the server
starts:

- When the program stops, however that happens, nothing is lost. A power cut can take about the last
  second, as with SQLite. It is never half: an answer is stored as a whole, or not at all.
- The data can be much larger than the memory. Ten million notes (708 MB) worked with 104 MB, and
  opened in 31 ms. Finding one by its id took 12 microseconds then, with the files still in the
  memory of Windows. From a slow disk, it takes longer.
- It uses about a quarter of the memory of the computer or container. You can say how much, below
  `marteko`: `memory at most: 500 MB`, or `2 GB`. `MARTEKO_MEMORY=500` in the environment does the
  same, and goes before it. The database budget has a 16 MB minimum and is not the whole process's
  memory use: the runtime, requests and temporary work need memory too. It also keeps a small list
  of where everything is, which grows with the data. With `marteko azure`, the same budget limits
  working data and page cache; the server keeps rebuildable parts in its temporary folder, while
  Azure Blob Storage remains the durable source of truth.
- What you search by with `is` has an index. Everything else reads the whole list, also from
  the disk.
- A folder from an older version is changed when the server starts. An older version cannot read
  it after that.
- One server at a time can use the folder. For a copy, use [a backup](#your-data): a copy of the folder
  itself is only good when the server does not run.

With `azure`, Azure Blob Storage is the durable source of truth. The server uses its temporary
folder for rebuildable parts, so that the whole database does not need to fit in memory:

- Give the managed identity of the server the role "Storage Blob Data Contributor". On your own
  computer, `az login` is enough. An address with a key (SAS) also works: put it in the vault, and
  write `marteko azure secret "shop-data"`. The key must be able to read, write, add, remove and list.
- A visitor only hears that something is stored when Azure has it. Everyone who waits goes together.
  With an Azure that needs 10 ms, that was 95 each second with 1 visitor, and 5,500 with 64.
- `memory at most: 500 MB` (or `2 GB`) limits the working memory here too. The temporary folder
  needs room for the data and extra room while parts are merged. If it is lost, the server can
  rebuild it from Azure. The 16 MB minimum is a database budget, not a cap on total process memory;
  runtime, request bodies and temporary work need additional RAM.
- The server writes a new Azure snapshot after a bounded amount of log data. Larger databases can
  therefore cause larger snapshot writes and higher storage costs.
- More copies of the server can use it. When two change
  something at the same time, one of them does it again. What one copy stores, the others show
  within about a second.
- Best is when one copy stores most of it. When many copies store something all the time, choose
  Postgres or SQL Server.
- When Azure does not answer, visitors can still read. Storing gives an error, until it works again.

##### As a server of its own

When more apps use the same data, or people want to ask something themselves, start MartekoDB as a
server:

```powershell
cargo install --path martekodb --profile server
martekodb
```

At the first start it shows the key of `Owner`, who can do everything. You see it only once.
`martekodb new key` makes another one when it is lost; stop the server first. `martekodb help` shows
what you can set. For a container: `marteko publish martekodb to shop.azurecr.io/shopdata:1`.

In your app, only `app.settings` changes:

```kotlin
database ShopData
    dev = marteko
    tst = marteko secret "shop-database"
    prd = marteko "https://shopdata.example.com?app=00000000-0000-0000-0000-000000000000"
```

- In Azure, the managed identity of your app logs in, so there is no password. `?app=` is the id of
  the app registration of the database. On your own computer, `az login` does the same.
- Elsewhere there is a key in the address, so it belongs in the vault:
  `https://key:mko_...@shopdata.example.com`.

People ask it in the same language, over HTTP. JSON comes back. Values go apart in `with`, so nobody
can change your question with them:

```powershell
curl https://shopdata.example.com/ask -H "Authorization: Bearer mko_..." -d '{ "ask": "from pens\nwhere colour is wanted\ntake 10", "with": { "wanted": "red" } }'
```

| Ask | What comes back |
| --- | --- |
| `from pens`, with `where`, `sort by`, `skip`, `take`, `select` and `group by` below it | A list |
| `find in pens where id is 1` | One item, or `null` |
| `count of pens where sold`, `any in pens where sold` | A number, `true` or `false` |
| `from pens`, and below it `where colour is "red"` and `set sold to true, price to 0`, or `remove` | How many: `{"changed":2}` |
| `add new Pen with colour "red", price 2 to pens` | `{"id":4}` |

`GET /lists` shows which lists there are, and `GET /health` says whether the server is there.

You make users the same way. What is not there is not allowed:

```kotlin
user Website
    identity: "object id of the managed identity"
    can read pens, orders
    can add orders
    can change lists

user Boss
    key
    can read everything
    can make backups
```

- `can make backups` is the right for a copy of everything, so also of what someone cannot read.
- The rights are `can read`, `can add`, `can change` and `can remove`, with lists behind them or
  `everything`. An app makes its own lists when it starts, so it needs `can change lists`.
  `can change users` is for who makes users.
- Send a user again to change it: that replaces all its rights. `remove user Boss` removes it. Both count
  at once. `GET /users` shows everyone, without the keys.
- The log says who changed what, without the texts in it.

With 64 visitors, and everything on one computer (Windows, a short run on 8 December 2026), an app that
asks this server found 152,707 notes each second and stored 131,934. With the database inside the app that
was 351,268 and 230,213. Over a real network it is slower.

For apps in Azure, the database needs an app registration. It is only a name, without a secret:

```powershell
$app = az ad app create --display-name shopdata --query appId -o tsv
az ad app update --id $app --identifier-uris "api://$app"
az ad sp create --id $app
```

Then the database, in Bicep. With `MARTEKO_OWNER`, there is no key in the log:

```bicep
resource shopdata 'Microsoft.App/containerApps@2024-03-01' = {
  name: 'shopdata'
  location: location
  identity: { type: 'UserAssigned', userAssignedIdentities: { '${identity.id}': {} } }
  properties: {
    managedEnvironmentId: environment.id
    configuration: {
      ingress: { external: true, targetPort: 8080 }
      registries: [ { server: 'shop.azurecr.io', identity: identity.id } ]
    }
    template: {
      containers: [ {
        name: 'shopdata'
        image: 'shop.azurecr.io/shopdata:1'
        resources: { cpu: json('0.5'), memory: '1Gi' }
        env: [
          { name: 'MARTEKO_AZURE', value: 'https://shop.blob.core.windows.net/data' }
          { name: 'MARTEKO_TENANT', value: tenant().tenantId }
          { name: 'MARTEKO_APP', value: app }
          // Your own object id: az ad signed-in-user show --query id
          { name: 'MARTEKO_OWNER', value: owner }
          { name: 'AZURE_CLIENT_ID', value: identity.properties.clientId }
        ]
      } ]
      scale: { minReplicas: 1, maxReplicas: 1 }
    }
  }
}
```

What to know:

- Run one copy of this server. Azure Container Apps supplies its own HTTPS front door. An app
  refuses `http://`, except on your own computer, or with `?tls=off`.
- With `MARTEKO_AZURE`, the database can be larger than its working-memory budget. `MARTEKO_MEMORY=500`
  sets that budget in megabytes (16 MB minimum); it is not a cap on total process memory. The server
  needs temporary disk space for rebuildable parts, plus extra room while they merge. Azure Blob
  Storage stays the durable copy.
- Two apps can have the same list, each with its own fields. Give a field that only one of them knows
  `optional`.
- When an app starts with new lists or a new search, everyone waits while the index is made.
- `ends with`, `distinct`, joining lists and a new value that differs for each item are not there yet in `/ask`.
- Tested against real Azure Blob Storage using an Entra token from `az login`. Managed-identity
  authentication still needs its own deployment check.

What to know before you choose MartekoDB:

- Programs that are not in Marteko can only ask the server. Tools for SQL cannot read it.
- In Azure you pay for every write (about 5 euro for a million, in December 2026), and for the memory of
  every copy. So it is cheap for a small app that mostly reads. For a lot of data in Azure, or when something is
  stored all day, choose another one.
- It is new. It is tested by stopping it during writes, and with an Azure emulator that often fails.
  A release-mode check in real Azure stored 72 MiB with a 16 MiB database budget, stopped the writer
  abruptly, and recovered all rows. Azure Monitor confirmed 30 reads, 90 writes and 2 deletes for
  the isolated run; see the [measured report](benchmarks/reports/azure-blob-over-memory-2026-12-13.md).

##### Your data

MartekoDB makes backups itself, and everyone goes on meanwhile. Say so in `app.settings`:

```kotlin
database ShopData = marteko
    backup: every day at 03:00 to "D:/backups"
    keep: 7 days
```

- `to azure "https://shop.blob.core.windows.net/backups"` puts them in a container. Logging in goes
  as with the data itself, also with `to azure secret "shop-backups"`.
- When the server did not run at that time, it makes one when it starts. Without `keep`, they all stay.
- Choose another disk, or Azure. A backup on the same disk is gone together with the data.
- A backup has everything, also what is secret. It is not encrypted, so keep it somewhere safe. Who is
  logged in is not in it.

You can also do it yourself, in the folder of the server. `MARTEKO_ENV` says which environment:

```powershell
marteko backup to shop.backup        # also while the server runs
marteko restore shop.backup          # stop the server first
marteko export to shop-data          # one JSON file for each list; `as csv` for CSV
marteko import from shop-data
marteko data                         # a page in your browser
```

- `restore` checks the whole backup first. The old data stays, under another name. When the data is in
  Azure, stop every copy of the server.
- Where there is only the program, it does the same: `shop backup to shop.backup`.
- `export` and `import` work with every database, so this is also how you move from one to another.
  `import` never changes what is there already, so you can do it again when it stops halfway.
- An export of SQL Server or MongoDB is not of one moment when the app goes on. Stop the app for that.
- `marteko data` shows your lists, and you ask something in the same language as in your program. What
  changes something needs a second click. Only your own computer can open the page. It shows at most
  1000 items.

A server of its own has `martekodb backup to shop.backup` and `martekodb restore shop.backup`. With
`MARTEKO_BACKUP` it makes them itself: that is a folder or the address of a container. `MARTEKO_BACKUP_AT`
is the time (`03:00`), and `MARTEKO_KEEP` is how many days they stay.

Two million items (235 MB) were copied in 0.95 seconds, while others stored 373,456 items. The slowest of
those took 9.2 ms. Putting it back took 3.0 seconds. This was one run, on Windows on 8 December 2026.
Azure Blob Storage also has a separate real-service check; the [report](benchmarks/reports/azure-blob-over-memory-2026-12-13.md)
records its dataset, memory budget, timings and request counts.

Logging in (Identity, cookies and `[Authorize]`):

```kotlin
type User
    Id id
    Text name
    Password password
    Boolean admin

answer post "/api/login"
input: Login sent
uses: ShopData
returns: Me
can fail
    User user = find in users where name is name of sent
        if nothing
            fail "this is not right"
    if password of user is not password of sent
        fail "this is not right"
    log in user
    return new Me from user

answer post "/api/prices"
input: NewPrice sent
needs: User user where admin
    ...
```

- `log in user` is for someone in a list of the database. `log out` ends it. Both
  stand in `answer post`, and happen when the answer works.
- `needs: User user` lets only someone in who is logged in, and gives you `user` as it
  is in the database now. Anyone else gets status 401. When the `where` is not true,
  they get 403.
- `answer listen` looks once, when someone starts to listen.
- A Text becomes a `Password` by itself, with PBKDF2 (SHA-512, 210,000 rounds). You can
  only ask whether a Password `is` a text. The compiler does not let it leave the
  server.
- The browser gets a random token for 30 days, in a cookie that scripts cannot read
  (`HttpOnly`, `SameSite=Lax`). The database only has a hash of it. Behind a web
  server with HTTPS that sends `X-Forwarded-Proto`, the cookie is `Secure` too.
- A page on another website cannot post to your server: it gets status 403.
- How long an answer takes can tell whether a name exists.

Work that starts by itself (`BackgroundService`, Hangfire):

```kotlin
every 5 minutes
uses: ShopData
    log "There are {count of orders} orders"

every day at 03:00
    run CleanUp
```

- `second`, `minute`, `hour` and `day`, with a number in front for more. The first time
  is one turn after the start.
- `at` uses the clock of the computer. When the server is off at that time, that day is
  skipped.
- A block never runs twice at once. A turn that it misses is skipped.
- When something fails, you see it in the window, and the next turn comes. What it
  changed in the database is stored as a whole, or not at all. From the first time it
  uses the database until its end, others wait to store something, so keep it short.
- Every copy of the server runs it.
- To test it, put the work in an action.

Not too often (the rate limiter):

```kotlin
answer post "/api/login"
input: Login sent
at most: 5 per minute
```

- It counts for each visitor (IP address) and each answer, in memory. It can also be
  `per second`, `per hour` or `per day`.
- After that, status 429 comes back, with how long to wait.
- With a web server in front on the same computer, Marteko reads `X-Forwarded-For`. From
  another computer it does not believe that: then everyone behind it is one visitor. In the
  cloud, where there is always one in front, set `MARTEKO_PROXY=on`.

Settings (`appsettings.json`, `IOptions` and Key Vault): in the file `app.settings`, next
to your `.mko` files, with every environment together.

```kotlin
environments: dev, tst, prd

secrets
    tst = azure "https://shop-tst.vault.azure.net"
    prd = azure "https://shop-prd.vault.azure.net"

settings Mail
    Text url
        dev = "http://localhost:2525"
        tst = secret "mail-url"
        prd = "https://api.mail.com"
    Number tries = 3
        prd = 10
    Secret key = secret "mail-key"
```

In an answer, an action, a class or a test: `uses: Mail mail`, and then `url of mail`.

- A value behind the name is for every environment; a line below it is for one. A
  setting without a value somewhere is an error, before anything runs.
- A setting is a Text, a Number, a Decimal, a Boolean or a Secret.
- `secret "mail-key"` is the name in the vault. It can be used for every type.
- A `Secret` cannot be printed, sent or stored. You can only ask whether it `is` a Text,
  like a key that a visitor sends.
- `marteko run` takes the first environment. Anywhere else, `MARTEKO_ENV=prd` says which one
  it is, and without it the server does not start.
- Secrets for your own computer go in `app.local.settings`, with only names and values:
  `Mail`, and below it `key = "..."`. Keep that file out of git. It only counts for
  `marteko run`, in the first environment.
- The environment of the program goes before the file, with the names of .NET:
  `Mail__url`. So what Bicep, Terraform, Pulumi or the Azure portal sets just works.
  `MARTEKO_VAULT` gives the address of another vault.
- All values of `app.settings` are inside the program: there is no file to bring along,
  and one program works in every environment.
- Settings and secrets are read once, at the start. After a change, start the server
  again. When something is wrong, it does not start, and says everything at once.
- Exception: `settings Https` enables HTTPS on the Marteko server itself. Set `Text certificate`
  and `Text key` to PEM file paths. Keep the private key in a protected file, outside Git.
  Marteko reads both at startup, then reloads them for new connections when either file changes.
  A broken replacement leaves the last good certificate active; bad files at startup stop the server.
  The environment can override these paths as `Https__certificate` and `Https__key`.
- On Azure, turn on the managed identity of the server, and give it the role "Key Vault
  Secrets User" on the vault. With more than one identity, `AZURE_CLIENT_ID` says which.
  On your own computer it uses `az login`.
- Tests have the values of the first environment, and nothing from outside. A secret is
  its own name there.

For HTTPS without a separate web server in front, add this group to `app.settings`:

```kotlin
settings Https
    Text certificate = "certs/server-chain.pem"
    Text key = "certs/server-key.pem"
```

The certificate file must contain the PEM certificate chain and the key file a matching PEM
private key. Marteko checks them before it starts listening. Replace the files atomically to
rotate certificates; new TLS connections use the replacement without restarting the server.
Existing connections keep the certificate they negotiated. An invalid replacement is logged
and the last working certificate stays active.

Other servers (`HttpClient`, Refit and Polly): describe one with `api`, in its own file.

```kotlin
api Payments
uses: Pay pay
address: url of pay
header: "Authorization" is "Bearer {key of pay}"

function find
input: Id payment
returns: Payment
    load "/payments/{payment}"

function start
input: NewPayment wanted
returns: Payment
    post wanted to "/payments"
```

An answer, an action or a class uses it like a service, and Marteko makes it:
`uses: Payments payments`, and then `Payment payment = in payments start with wanted`.
Here `Pay` is in `app.settings`, with `Text url` and `Secret key`.

For one call, you do not need an `api`:

```kotlin
Weather weather = load "{url of api}/today?city={city}"
    if it fails
        fail "the weather is not there now"
```

Two calls that do not need each other (`Task.WhenAll`):

```kotlin
at the same time
    Weather weather = load "{url of api}/today"
        if it fails
            fail "no weather"
    News news = in press latest
```

- Below the block, both are there. It takes as long as the slowest line.
- When a line leaves with `fail` or `return`, the others stop. A connection that is being
  made is finished first.
- A line makes a value or calls a function. It cannot use a name from another line, or
  change something that others use: the compiler says so.
- Every line stores in the database on its own. What one line stored stays when another
  one fails.
- It helps when lines wait, for another server. It does not make calculations faster.
- In a test, the lines run one by one, from top to bottom.

There is no `async` or `await`. On Windows, an answer that waits for another server gives
its thread to someone else. On Linux it keeps its thread, and 4096 can wait at the same time.
There, a visitor who is quiet needs no thread.

About all calls:

- `load`, `post ... to`, `put ... to`, `patch ... to` and `delete`. What is sent and what
  comes back is JSON. A Text can also be a page or a plain text.
- A call can always fail, so the compiler asks what to do then: `if it fails`, or
  `can fail`. What comes back is checked against your `type`, with its rules.
- A call takes at most 10 seconds in all. In an `api`, `wait at most: 30 seconds` changes
  that. `load` tries 3 times when the other server is busy or gone. The others try once:
  nobody pays twice.
- A value between `{` and `}` stays one part of the address, whatever is in it.
- A `Secret` can be in a `header:` and in the address. Messages only have the name of the
  `api` or the other computer, never an address. A call with a header, and one that
  sends something, does not follow a redirect.
- `fake Payments payments` works at once. A test never goes to the internet: without a
  `fake`, the test fails and says so.
- Nobody else waits for the other server. The database is free during a call. So what an
  answer stored before the call stays, also when the answer fails later; only what comes
  after it is undone.
- An answer that changes what the server keeps in memory cannot ask another server: the
  compiler says where to keep it instead. An answer that only reads it, sees it as it was
  at the start.
- The certificates of Windows count, and elsewhere the list of Mozilla. `HTTPS_PROXY` in
  the environment works.

The log: what happens on the server (`ILogger`, Serilog and OpenTelemetry).

```kotlin
log "Order {id of order} is paid"
log warning "Only {left} pens left"
log error "The bank says no: {error}"
```

```
14:02:11  info     Order 42 is paid  (POST /orders)
14:02:11  info     POST /orders  200  1.31 ms
```

- Every request is in the log by itself, and so is every bug. `log error` alone shows the
  `error` of `if it fails`.
- `MARTEKO_LOG=warning` shows only warnings and errors. It can also be `error` or `off`.
- `MARTEKO_LOG_FORMAT=json` makes every line JSON, as in a container of `marteko publish`. What
  is between `{` and `}` is then a value of its own, like `"order.id": 42`, so you can search
  for it.
- A `Password` or `Secret` cannot be in the log: the compiler says so. A `Text` can, also
  when there is a password in it.
- In a test, `log` shows nothing. `print` still works, and is for programs.

With `OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318`, everything also goes to a program
that knows OpenTelemetry, such as Grafana, Jaeger or Honeycomb. You write no code for it:

- **Traces**: every request, with its actions, its questions to the database and to other
  servers, and how long each took. A trace goes on in the other server (`traceparent`).
- **Numbers**: how many requests, how long they take and how many fail, for every address.
- **The log**: every line knows its trace.

`OTEL_EXPORTER_OTLP_HEADERS` is for a key, and `OTEL_SERVICE_NAME`,
`OTEL_RESOURCE_ATTRIBUTES` and `OTEL_TRACES_SAMPLER` work too. When the other program is
gone, your server goes on.

Rules on fields: the server checks them when data comes in (FluentValidation).

```kotlin
type NewOrder
    Text name is not empty, is at most 40 letters
    optional Number age is at least 18
    List of Text items is not empty
```

- A wrong value gets status 400 and a text like `` `name` is empty ``. `/docs` and
  `/openapi.json` show the rules.
- Also `is more than`, `is less than`, `contains "@"`, `starts with` and
  `ends with`. A field that is `optional` may be missing.
- `new NewOrder` in your own code is not checked.

Tests: in any file of a program, a page app or a server (xUnit).

```kotlin
test "an order is saved"
uses: OrderStore store
    arrange
        Text order = "a pen"
    act
        run PlaceOrder with order
    assert
        in store size is 1
```

- `arrange` is what you need first, and can be left out. `act` is the one thing
  you test. Every line in `assert` must be true.
- `it fails`, or `it fails with "say what you want"`, checks that `act` failed.
- On a server, every test starts with a new one: new services, and everything
  it keeps as it is at the start. A test can `run` actions and use services.
- `fake` stands in for a contract in the whole test, also inside actions and
  other services (Moq):

  ```kotlin
  arrange
      fake MailSender mail
          waiting gives 3
          send fails with "no internet"
  assert
      send of mail ran once
      send of mail ran with "bo@shop.be"
  ```

  Also `ran 2 times` and `never ran`. A function that gives nothing back does
  nothing; for another one, say what it `gives`.
- A test of a page app can use everything except the page file itself.
- `marteko run` skips tests, but checks that they are written well.

Calculating: `repeat`, `Decimal`, `/` and `round of`. The compiler borrows and moves
instead of copying.

## To the cloud

```powershell
marteko publish shop.mko                                # makes dist\shop.tar
marteko publish shop.mko to shop.azurecr.io/shop:1      # and sends it
```

This makes a container image for Linux, on Windows, Linux or macOS. You do not need Docker.
The image has only your program in it, and no Linux around it: the example API is 2.8 MB.

- The first time takes a few minutes. It gets Rust for Linux, and the C compiler
  [Zig](https://ziglang.org) (at most 100 MB).
- It can go to any registry: Azure, AWS, Google, GitHub, Docker Hub or your own. Marteko uses
  the login of `docker login`, `az`, `aws` or `gcloud`, or `MARTEKO_REGISTRY_USER` and
  `MARTEKO_REGISTRY_PASSWORD`.
- `--arm` makes it for ARM, which is often cheaper.
- The program is not the administrator in its container, and works with a disk that is read-only.
- When the cloud stops it, it first finishes the answers it is working on (25 seconds at most).
- `app.local.settings` is never in the image.

In the container, the environment says what is different there:

| Name | What it does |
| --- | --- |
| `MARTEKO_ENV` | Which environment of `app.settings` this is. Needed when there is more than one |
| `Mail__url` | Another value for a setting |
| `MARTEKO_PROXY=on` | There is always a web server of the cloud in front. Then `at most:` counts every visitor alone. Do not set it when people can reach the container directly |
| `MARTEKO_DOCS=on` | Shows `/docs`, which is off in a container |
| `MARTEKO_LOG=warning` | Only warnings and errors in the log |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Where traces, numbers and the log go |
| `PORT` | Another port than 8080 |
| `TZ` | The clock for `every day at 03:00`, like `CET-1CEST,M3.5.0,M10.5.0/3`. Otherwise it is UTC |

With SQLite or only `marteko`, the database is in `/data`. Keep that folder on a disk that stays, and
run one copy of the server. A network disk such as Azure Files does not go well with it. With
`marteko azure` or another database there is nothing to keep, and you can run more copies. Live news only
reaches the visitors of the same copy, and `every` runs on every copy.

For Azure Container Apps, in Bicep:

```bicep
resource shop 'Microsoft.App/containerApps@2024-03-01' = {
  name: 'shop'
  location: location
  identity: { type: 'UserAssigned', userAssignedIdentities: { '${identity.id}': {} } }
  properties: {
    managedEnvironmentId: environment.id
    configuration: {
      ingress: { external: true, targetPort: 8080 }
      registries: [ { server: 'shop.azurecr.io', identity: identity.id } ]
    }
    template: {
      containers: [ {
        name: 'shop'
        image: 'shop.azurecr.io/shop:1'
        resources: { cpu: json('0.25'), memory: '0.5Gi' }
        env: [
          { name: 'MARTEKO_ENV', value: 'prd' }
          { name: 'MARTEKO_PROXY', value: 'on' }
          // For secrets from Key Vault.
          { name: 'AZURE_CLIENT_ID', value: identity.properties.clientId }
        ]
      } ]
      scale: { minReplicas: 1, maxReplicas: 1 }
    }
  }
}
```

Terraform, Pulumi, Kubernetes, AWS and Google take the same image.

## Scan for secrets

Every push and pull request runs Gitleaks 8.30.0 over the full Git history. CI verifies the
scanner archive with a pinned SHA-256 checksum, redacts findings, and does not save a report
or upload an artifact.

To run the same full-history scan locally, install the same
[Gitleaks release](https://github.com/gitleaks/gitleaks/releases/tag/v8.30.0) and run:

```powershell
gitleaks git --redact=100 --no-banner --log-opts=--all .
```

To scan a specific uncommitted file, use
`gitleaks dir --redact=100 --no-banner path\to\file`.

## Create an app

Go to the folder where your projects live, **not** inside this one:

```powershell
cd $HOME\projects
marteko new my-app
cd my-app
marteko dev
```

Open <http://localhost:3000>. Edit `app.mko` and save: the app is rebuilt and
the page reloads by itself. Errors appear in the browser too.

A new app looks like this:

```
my-app/
  app.mko             your page (more pages can be in folders, like pages/lists.mko)
  Marteko.toml        port, and where /api requests go
  public/index.html   the page around the app; everything in public/ is served as is
  public/styles.css
  .marteko/           the Rust that Marteko makes from your files (do not edit)
```

| Command | What it does |
| --- | --- |
| `marteko dev` | Build, serve on port 3000, rebuild and reload on every save |
| `marteko build` | Optimised build into `dist/`, with an HTML file for every page, ready for any web server |

Prefer to write the app in Rust? `marteko new my-app --rust`.

### A page in Marteko

```kotlin
page Home

Number clicks = 0
List of Channel channels = load "/api/channels"

show
    title "Channels"
    for each Channel channel in channels
        item name of channel
    button "Click me" with style primary
        when clicked
            set clicks to clicks + 1
    paragraph "Clicked {clicks} times"
```

Everything a page keeps is live: change it, and exactly that part of the screen
follows. `load` fills a value from the server and loads again when a value in
its address changes; `post value to "/api/..."` sends something, with
`if it works` and `if it fails` below it; `reload` loads again.

### Charts

Inside `show`, use `line chart of results` with `across visitors` and
`line "Marteko" with marteko` to plot a numeric field. Use `bar chart` and
`bar` for grouped bars. Charts follow the list and include a table of exact
values. See [chart syntax](docs/CHARTS.md).

### More pages, and parts

Every page has its own file and its own address. A part is a component: something that pages
use, with its own values.

```kotlin
// lists.mko
page Lists at "/docs/lists"
about "How lists work in Marteko"

show
    use Menu
    title "Lists"
    use Question with ask "Can it be empty?", answer "Yes."
    code
        List of Text names = empty list
        add "Ann" to names

// question.mko
part Question with Text ask, Text answer

Boolean open = false

show
    button ask
        when clicked
            set open to true
    if open
        paragraph answer

// menu.mko
part Menu

show
    nav
        link "Home" to Home
        link "Lists" to Lists
```

- Without `at`, a page is at `/`. One page must be there. A page at `/404` is for every address
  that does not exist.
- `link ... to Lists` goes to a page, and the compiler checks that it exists. It is shown at once:
  the browser loads nothing. A link to the page where you are has `aria-current="page"`, for your CSS.
- What a part got follows whoever uses it. The part can send an event back with a value.
- `about` is for search engines. The title in the browser is the first `title` of the page, and
  then the `<title>` of `index.html`.
- `marteko build` writes the HTML of every page: `dist/docs/lists/index.html`. So it is there before the
  app has loaded, and search engines can read it. What comes from `load` is not in it.
- `code` shows an example in colours. The compiler checks it: it must be a whole program.
  `code with file "shop.mko"` also shows the name, and files next to each other are one program.
  For other text there is `pre "..."`.

### Events from a part

Declare an event with `sends:` and send its value with `send ... to`.

```text
part PenPicker
sends: Number chosen

show
    button "Choose pen 3"
        when clicked
            send 3 to chosen
```

In the page that keeps `Number selected`, handle the event below `use`:

```text
use PenPicker
    when chosen Number id
        set selected to id
```

Marteko checks the event name and the type on both sides. Each use of a part
has its own handler. A part can also handle events from a part it uses.
If there is no handler, sending the event has no effect on the page.

### Values in page addresses

```text
page PenDetails at "/pens/{id}"
input: Number id

show
    title "Pen details"
    paragraph "Pen {id}"
```

In another page, write `link "View pen 3" to PenDetails with id 3`. Each
placeholder occupies a whole path segment and needs a matching `Number` input.
The compiler checks the link. Fixed addresses take precedence.

`marteko build` still renders fixed pages to HTML. Pages with inputs open in the
browser from `dist/__marteko_route.html`. The generated Azure Static Web Apps
configuration rewrites missing page addresses to that file. If you supply your
own configuration or use another host, add the same fallback, preserving the
requested URL and excluding API and asset requests. The browser shows the
app's not-found view for an invalid address served through the fallback.

[`website/`](website) is the site of Marteko, and it is made like this.

## Talking to a backend

`marteko dev` passes every request to `/api/...` on to your backend
(`api_proxy` in `Marteko.toml`, by default `http://127.0.0.1:8080`). The app and
the API then share one address, like the proxy in Angular or Vite.

To use the chat API in this folder, in a second terminal:

```powershell
marteko run examples\api\api.mko
```

## A first taste

```rust
use marteko::prelude::*;
use marteko::ui::*;

pub fn app() -> View {
    let count = signal(0);
    let double = memo(move || count.get() * 2);

    div().class("counter").child((
        p().child(("Clicked ", count, " times (double: ", double, ")")),
        Button::new("Click me").primary().on_click(move |_| count.update(|n| *n += 1)),
    ))
    .into()
}

marteko::main!(app);
```

More in `docs/GUIDE.md`.

## How Marteko is fast

- **Fine-grained reactivity, no virtual DOM.** A component runs once. Each
  part that can change gets its own small effect, so a change updates exactly
  one text node, attribute or list row.
- **One crossing per event.** DOM changes are written into a command buffer and
  handed to JavaScript in one call per event.
- **Smart lists.** `each` reuses rows by key and moves as few as possible.
- **Nothing that is not visible.** `VirtualList`, lazy dialogs and tabs, `show`.
- **No leaks.** Everything belongs to an owner and is cleaned up with it,
  including timers, live streams and pending requests.

## The design system

Ink on paper, one acid-yellow spark (`--mk-spark`), and controls with a hard
shadow that press in when clicked. Modern CSS: cascade layers, `oklch`,
`light-dark()`, `field-sizing`, `@starting-style`, the native `<dialog>`.
Your own CSS always wins over Marteko's, without `!important`.

## Known limits (0.1)

- On macOS every connection has its own thread, and at most 1024 are open at the same time.
- Direct HTTPS currently uses the thread-per-connection server path on every OS. A local Windows
  release sample of 100 fresh requests measured 0.35 ms/request over HTTP and 2.57 ms/request over
  HTTPS (about 7.3x for this tiny response). This is a smoke measurement, not the full throughput
  benchmark. Prefer a front proxy for high-traffic deployments until TLS uses the optimized
  Windows/Linux acceptors.
- OpenTelemetry goes over HTTP (`http/protobuf`), not over gRPC. On Windows, the last second
  is not sent when the server stops.
- The database is SQLite, MartekoDB, Postgres, SQL Server or MongoDB. Others, like Cosmos DB and
  MySQL, are not there yet. They are tested and measured on one computer, not yet in a real cloud.
- Builds from source support `match`, grouping by several fields, and highest, lowest and
  average values. These steps run in Marteko after fetching the rows.
- MartekoDB can be in a folder or in Azure, not in AWS or Google yet.
- `marteko publish` is tested with Docker and its registry, not yet on a real cloud.
- Elements are builders (`div().class(...)`), not an HTML-like `view!` macro yet.
- Web only; desktop and mobile renderers are future work.
- When `marteko dev` reloads after a save, the current page keeps its local values
  such as text, numbers and lists of records. A change to their names or types
  starts the page with its initial values. Parts start fresh and data from
  `load` is fetched again. A manual refresh starts fresh too.
- `VirtualList` needs a fixed row height.
