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
        // Match Marteko's majority acknowledgement so the benchmark compares the same durability.
        notes = db.GetCollection<Note>("notes").WithWriteConcern(WriteConcern.WMajority);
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
            var next = await Take(91_000);
            var regular = from shelf in Enumerable.Range(1, 200)
                          from n in Enumerable.Range(1, 50)
                          select new Note { Id = next++, Shelf = shelf, Text = $"note {n}" };
            var batches = from shelf in Enumerable.Range(1_001, 27_000)
                          from n in Enumerable.Range(1, 3)
                          select new Note { Id = next++, Shelf = shelf, Text = $"candidate {n}" };
            // Fixture loading is outside the measured requests. Keep it as two
            // ordinary bulk inserts so a long setup does not need a large transaction.
            await notes.InsertManyAsync(regular);
            await notes.InsertManyAsync(batches);
            return TypedResults.NoContent();
        });

        app.MapPost("/db-set/{wanted}", async Task<IResult> (long wanted) =>
        {
            await notes.UpdateManyAsync(n => n.Shelf == wanted,
                Builders<Note>.Update.Set(n => n.Text, "benchmark changed"));
            return TypedResults.Ok("ok");
        });

        app.MapPost("/db-remove/{wanted}", async Task<IResult> (long wanted) =>
        {
            await notes.DeleteManyAsync(n => n.Shelf == wanted);
            return TypedResults.Ok("ok");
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
