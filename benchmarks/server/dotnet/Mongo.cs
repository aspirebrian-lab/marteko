// The notes of Program.cs in MongoDB, with its own client: what most people use there.
// Marteko gives every note a number, so this does too.
using MongoDB.Bson.Serialization.Attributes;
using MongoDB.Driver;

class Numbers
{
    [BsonId] public required string List { get; set; }
    public long Last { get; set; }
}

class MongoNotes
{
    readonly IMongoDatabase db;
    readonly IMongoCollection<Note> notes;
    readonly IMongoCollection<Numbers> numbers;

    public MongoNotes(string address)
    {
        var url = new MongoUrl(address);
        db = new MongoClient(url).GetDatabase(url.DatabaseName);
        notes = db.GetCollection<Note>("notes");
        // It goes along with the note to the other servers.
        numbers = db.GetCollection<Numbers>("numbers").WithWriteConcern(WriteConcern.W1);
    }

    public void Empty() => db.Client.DropDatabase(db.DatabaseNamespace.DatabaseName);

    async Task<long> Take(long count)
    {
        var all = await numbers.FindOneAndUpdateAsync<Numbers>(
            n => n.List == "notes",
            Builders<Numbers>.Update.Inc(n => n.Last, count),
            new() { IsUpsert = true, ReturnDocument = ReturnDocument.After });
        return all.Last - count + 1;
    }

    public void Map(WebApplication app)
    {
        notes.Indexes.CreateOne(new CreateIndexModel<Note>(
            Builders<Note>.IndexKeys.Ascending(n => n.Shelf).Ascending(n => n.Id)));

        app.MapPost("/fill", async () =>
        {
            var next = await Take(10_000);
            var all = from shelf in Enumerable.Range(1, 200)
                      from n in Enumerable.Range(1, 50)
                      select new Note { Id = next++, Shelf = shelf, Text = $"note {n}" };
            using var session = await db.Client.StartSessionAsync();
            await session.WithTransactionAsync(async (s, stop) =>
            {
                await notes.InsertManyAsync(s, all, null, stop);
                return true;
            });
            return TypedResults.NoContent();
        });

        app.MapGet("/notes/{wanted}", async Task<IResult> (long wanted) =>
            await notes.Find(n => n.Id == wanted).FirstOrDefaultAsync() is { } found
                ? TypedResults.Ok(found)
                : TypedResults.BadRequest(new Problem($"there is no note {wanted}")));

        app.MapGet("/shelves/{wanted}", async (long wanted) =>
            TypedResults.Ok(await notes.Find(n => n.Shelf == wanted).SortByDescending(n => n.Id).Limit(20).ToListAsync()));

        app.MapPost("/notes", async (NewNote sent) =>
        {
            var note = new Note { Id = await Take(1), Shelf = sent.Shelf, Text = sent.Text };
            await notes.InsertOneAsync(note);
            return TypedResults.Ok(note);
        });
    }
}
