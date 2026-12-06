// The same API as ../server.blast, as a minimal API with everything that makes
// .NET fast here: the slim builder, generated JSON code and no request logging.
using System.Text.Json.Serialization;

var builder = WebApplication.CreateSlimBuilder(args);
builder.Logging.ClearProviders();
builder.Services.ConfigureHttpJsonOptions(o =>
    o.SerializerOptions.TypeInfoResolverChain.Insert(0, BenchJson.Default));
var app = builder.Build();

var items = Enumerable.Range(1, 100)
    .Select(n => new Item((ulong)n, $"item {n}", 2.5, false))
    .ToList();
var sent = 0L;

app.MapGet("/hello", () => TypedResults.Json("hello", BenchJson.Default.String));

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

app.Run();

record Item(ulong Id, string Name, double Price, bool Sold);
record NewItem(string Name, double Price);
record Problem(string Error);

[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase)]
[JsonSerializable(typeof(string))]
[JsonSerializable(typeof(Item))]
[JsonSerializable(typeof(List<Item>))]
[JsonSerializable(typeof(NewItem))]
[JsonSerializable(typeof(Problem))]
partial class BenchJson : JsonSerializerContext;
