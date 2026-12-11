// The same API as ../server.mko, as a minimal API with everything that makes
// .NET fast here: the slim builder, generated JSON code and no request logging.
using System.Text.Json.Serialization;
using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Storage;

// Where the database is. Without this it is SQLite.
var kind = Environment.GetEnvironmentVariable("BENCH_DATABASE");
var address = Environment.GetEnvironmentVariable("BENCH_ADDRESS");
void Choose(DbContextOptionsBuilder o) => _ = kind switch
{
    "postgres" => o.UseNpgsql(address),
    "sql server" => o.UseSqlServer(address),
    _ => o.UseSqlite("Data Source=dotnet.db").AddInterceptors(new Sync()),
};

#if MONGODB
var mongo = new MongoNotes(address!);
if (args is ["empty" or "count"])
{
    if (args is ["empty"])
        mongo.Empty();
    return;
}
#endif

// `Bench empty`: only makes an empty database. `Bench count`: the database looks at what
// is in it, so it chooses the right index. It does that by itself too, but minutes later.
if (args is ["empty" or "count"])
{
    var options = new DbContextOptionsBuilder<BenchData>();
    Choose(options);
    using var old = new BenchData(options.Options);
    if (args is ["count"])
    {
        old.Database.ExecuteSqlRaw(kind == "postgres" ? "ANALYZE" : "EXEC sp_updatestats");
        return;
    }
    old.Database.EnsureDeleted();
    old.GetService<IRelationalDatabaseCreator>().Create();
    return;
}

var builder = WebApplication.CreateSlimBuilder(args);
builder.Logging.ClearProviders().SetMinimumLevel(LogLevel.Warning).AddJsonConsole();
builder.Services.ConfigureHttpJsonOptions(o =>
    o.SerializerOptions.TypeInfoResolverChain.Insert(0, BenchJson.Default));
// The fast way to use Entity Framework Core: contexts that are used again, queries
// that are read once, and nothing that keeps track of what was found.
builder.Services.AddDbContextPool<BenchData>(Choose);
// One client with its own connections for everyone: the fast way.
builder.Services.AddSingleton(new HttpClient());
var app = builder.Build();
#if !MONGODB
using (var scope = app.Services.CreateScope())
{
    var db = scope.ServiceProvider.GetRequiredService<BenchData>().Database;
    db.EnsureCreated();
    if (kind is null)
        db.ExecuteSqlRaw("PRAGMA journal_mode = WAL");
}
#endif

var items = Enumerable.Range(1, 100)
    .Select(n => new Item((ulong)n, $"item {n}", 2.5, false))
    .ToList();
var sent = 0L;

app.MapGet("/hello", () => TypedResults.Json("hello", BenchJson.Default.String));

app.MapGet("/log/{left}", (long left, ILogger<BenchData> log) =>
{
    Lines.Left(log, left);
    return TypedResults.Json("hello", BenchJson.Default.String);
});

app.MapGet("/items/{wanted}", IResult (ulong wanted) =>
    items.Find(i => i.Id == wanted) is { } found
        ? TypedResults.Ok(found)
        : TypedResults.BadRequest(new Problem($"there is no item {wanted}")));

app.MapGet("/items", () => TypedResults.Ok(items));

app.MapPost("/items", IResult (NewItem wish) =>
{
    if (string.IsNullOrEmpty(wish.Name))
        return TypedResults.BadRequest(new Problem("give it a name"));
    Interlocked.Increment(ref sent);
    return TypedResults.Ok(new Item(1, wish.Name, wish.Price, false));
});

#if MONGODB
mongo.Map(app);
#else
app.MapPost("/fill", async (BenchData db) =>
{
    db.Notes.AddRange(
        from shelf in Enumerable.Range(1, 200)
        from n in Enumerable.Range(1, 50)
        select new Note { Shelf = shelf, Text = $"note {n}" });
    db.Notes.AddRange(
        from partition in Enumerable.Range(1_001, 27_000)
        from n in Enumerable.Range(1, 3)
        select new Note { Shelf = partition, Text = $"candidate {n}" });
    db.MatchRegions.AddRange(Enumerable.Range(1, 100)
        .Select(regionNumber => new MatchRegion { Id = regionNumber, RegionNumber = regionNumber, Label = $"region {regionNumber}" }));
    db.MatchCustomers.AddRange(from regionNumber in Enumerable.Range(1, 100)
                               from suffix in Enumerable.Range(1, 100)
                               let customerNumber = (regionNumber - 1) * 100 + suffix
                               select new MatchCustomer
                               {
                                   Id = customerNumber,
                                   CustomerNumber = customerNumber,
                                   RegionNumber = regionNumber,
                                   Name = $"customer {customerNumber}"
                               });
    db.MatchOrders.AddRange(from _ in Enumerable.Range(1, 500)
                            select new MatchOrder { CustomerNumber = 5000 });
    await db.SaveChangesAsync();
    return TypedResults.NoContent();
});

app.MapGet("/db-match", async (BenchData db) =>
{
    var found = await (from order in db.MatchOrders.AsNoTracking()
                       where order.CustomerNumber == 5000
                       join customer in db.MatchCustomers.AsNoTracking()
                           on order.CustomerNumber equals customer.CustomerNumber
                       join region in db.MatchRegions.AsNoTracking()
                           on customer.RegionNumber equals region.RegionNumber
                       select new MatchResult(order.Id, customer.Name, region.Label)).ToListAsync();
    return TypedResults.Ok(found);
});

app.MapPost("/db-set/{wanted}", async Task<IResult> (long wanted, BenchData db) =>
{
    await db.Notes.Where(n => n.Shelf == wanted)
        .ExecuteUpdateAsync(setters => setters.SetProperty(n => n.Text, "benchmark changed"));
    return TypedResults.Ok("ok");
});

app.MapPost("/db-remove/{wanted}", async Task<IResult> (long wanted, BenchData db) =>
{
    await db.Notes.Where(n => n.Shelf == wanted).ExecuteDeleteAsync();
    return TypedResults.Ok("ok");
});

app.MapGet("/notes/{wanted}", async Task<IResult> (long wanted, BenchData db) =>
    await BenchData.One(db, wanted) is { } found
        ? TypedResults.Ok(found)
        : TypedResults.BadRequest(new Problem($"there is no note {wanted}")));

app.MapGet("/shelves/{wanted}", async (long wanted, BenchData db) =>
{
    var found = new List<Note>(20);
    await foreach (var note in BenchData.Shelf(db, wanted))
        found.Add(note);
    return TypedResults.Ok(found);
});

app.MapPost("/notes", async (NewNote sent, BenchData db) =>
{
    var note = new Note { Shelf = sent.Shelf, Text = sent.Text };
    db.Notes.Add(note);
    await db.SaveChangesAsync();
    return TypedResults.Ok(note);
});
#endif

app.MapGet("/far/{wanted}", async (ulong wanted, HttpClient http) =>
    TypedResults.Ok(await http.GetFromJsonAsync($"http://127.0.0.1:8193/items/{wanted}", BenchJson.Default.Item)));

app.MapGet("/slow", async (HttpClient http) =>
    TypedResults.Ok(await http.GetFromJsonAsync("http://127.0.0.1:8194/item", BenchJson.Default.Item)));

app.Run();

// The fast way to write to the log.
static partial class Lines
{
    [LoggerMessage(Level = LogLevel.Warning, Message = "Only {Left} pens left")]
    public static partial void Left(ILogger log, long left);
}

class Note
{
    public long Id { get; set; }
    public long Shelf { get; set; }
    public required string Text { get; set; }
}

class MatchOrder
{
    public long Id { get; set; }
    public int CustomerNumber { get; set; }
}

class MatchCustomer
{
    public long Id { get; set; }
    public int CustomerNumber { get; set; }
    public int RegionNumber { get; set; }
    public required string Name { get; set; }
}

class MatchRegion
{
    public long Id { get; set; }
    public int RegionNumber { get; set; }
    public required string Label { get; set; }
}

record MatchResult(long OrderId, string CustomerName, string RegionLabel);

record NewNote(long Shelf, string Text);

class BenchData(DbContextOptions<BenchData> options) : DbContext(options)
{
    public DbSet<Note> Notes => Set<Note>();
    public DbSet<MatchOrder> MatchOrders => Set<MatchOrder>();
    public DbSet<MatchCustomer> MatchCustomers => Set<MatchCustomer>();
    public DbSet<MatchRegion> MatchRegions => Set<MatchRegion>();

    public static readonly Func<BenchData, long, Task<Note?>> One = EF.CompileAsyncQuery(
        (BenchData db, long id) => db.Notes.AsNoTracking().FirstOrDefault(n => n.Id == id));

    public static readonly Func<BenchData, long, IAsyncEnumerable<Note>> Shelf = EF.CompileAsyncQuery(
        (BenchData db, long shelf) =>
            db.Notes.AsNoTracking().Where(n => n.Shelf == shelf).OrderByDescending(n => n.Id).Take(20));

    protected override void OnModelCreating(ModelBuilder model)
    {
        model.Entity<Note>().HasIndex(n => n.Shelf);
        model.Entity<MatchCustomer>().HasIndex(n => n.CustomerNumber);
        model.Entity<MatchCustomer>().HasIndex(n => n.RegionNumber);
        model.Entity<MatchRegion>().HasIndex(n => n.RegionNumber);
    }
}

// Like Marteko: after a power cut the last changes can be gone. Connections are used
// again, so each one hears this only the first time.
class Sync : Microsoft.EntityFrameworkCore.Diagnostics.DbConnectionInterceptor
{
    static readonly System.Runtime.CompilerServices.ConditionalWeakTable<object, object> Done = [];

    public override void ConnectionOpened(
        System.Data.Common.DbConnection connection,
        Microsoft.EntityFrameworkCore.Diagnostics.ConnectionEndEventData data)
    {
        if (!Done.TryAdd(((Microsoft.Data.Sqlite.SqliteConnection)connection).Handle!, Done))
            return;
        using var command = connection.CreateCommand();
        command.CommandText = "PRAGMA synchronous = NORMAL";
        command.ExecuteNonQuery();
    }

    public override Task ConnectionOpenedAsync(
        System.Data.Common.DbConnection connection,
        Microsoft.EntityFrameworkCore.Diagnostics.ConnectionEndEventData data,
        CancellationToken stop = default)
    {
        ConnectionOpened(connection, data);
        return Task.CompletedTask;
    }
}

record Item(ulong Id, string Name, double Price, bool Sold);
record NewItem(string Name, double Price);
record Problem(string Error);

[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase)]
[JsonSerializable(typeof(string))]
[JsonSerializable(typeof(Item))]
[JsonSerializable(typeof(List<Item>))]
[JsonSerializable(typeof(NewItem))]
[JsonSerializable(typeof(Problem))]
[JsonSerializable(typeof(MatchResult))]
[JsonSerializable(typeof(List<MatchResult>))]
[JsonSerializable(typeof(Note))]
[JsonSerializable(typeof(List<Note>))]
[JsonSerializable(typeof(NewNote))]
partial class BenchJson : JsonSerializerContext;
