//! What an editor shows for a name, and where it jumps to.

use blast_lang::analysis::{Analysis, analyze};

fn look(files: &[(&str, &str)]) -> Analysis {
    analyze(
        files
            .iter()
            .map(|(n, s)| (n.to_string(), s.to_string()))
            .collect(),
    )
}

/// The place of `|` in `marked`, which is a line of the file without the `|`.
fn spot(a: &Analysis, file: usize, marked: &str) -> (usize, usize, usize) {
    let col = marked.find('|').expect("a | for the mouse");
    let plain = marked.replacen('|', "", 1);
    for (i, line) in a.files[file].1.lines().enumerate() {
        if let Some(at) = line.find(&plain) {
            return (file, i + 1, line[..at + col].chars().count() + 1);
        }
    }
    panic!("no line has `{plain}`");
}

/// "code | note | comment"
fn hover_in(a: &Analysis, file: usize, marked: &str) -> String {
    let (f, l, c) = spot(a, file, marked);
    match a.hover(f, l, c) {
        Some(h) => format!("{} | {} | {}", h.code, h.note, h.comment),
        None => "nothing".into(),
    }
}

fn hover(a: &Analysis, marked: &str) -> String {
    hover_in(a, 0, marked)
}

/// The file and the line a name was made on.
fn jump_in(a: &Analysis, file: usize, marked: &str) -> String {
    let (f, l, c) = spot(a, file, marked);
    match a.definition(f, l, c) {
        Some(p) => {
            let line = a.files[p.file].1.lines().nth(p.line - 1).unwrap();
            let name: String = line.chars().skip(p.col - 1).take(p.len).collect();
            format!("{}: {} -> {name}", a.files[p.file].0, line.trim())
        }
        None => "nowhere".into(),
    }
}

fn jump(a: &Analysis, marked: &str) -> String {
    jump_in(a, 0, marked)
}

const PROGRAM: &str = r#"
// ------- Types -------
// A place to talk.
// One per subject.
type Channel
    Id id
    Text name

    List of Text tags

choice Shape
    Circle
        Decimal radius
    Dot

// The biggest one
function largest of Item
input: List of Item items, Item start
returns: Item
    Item best = start
    for each Item one in items
        if one is more than best
            set best to one
    return best

function check_it
input: Shape shape
can fail
    check shape
        is Circle
            print "é {radius of shape}"
        is Dot
            fail "a dot"

List of Text tags = list "a"
Channel general = new Channel with id 1, name "general", tags tags
List of Channel channels = list general
print "Hi {name of general}"
Channel found = find in channels where name is "general"
    if nothing
        stop
List of Text names =
    from channels
    sort by name
    select name
print in found name
List of Number numbers = list 3, 9
print largest with numbers, 0
repeat 3 times with Number round
    print round
check_it with Dot
    if it fails
        print error
Book book = new Book with owner "Ada"
print in book title with 3
set name of found to "x"
"#;

const BOOK: &str = r#"class Book
input: Text owner
keep: readonly owner

function title
input: Number copy
returns: Text
    return "{owner} {copy}"

function again
returns: Text
    return title with 2
"#;

#[test]
fn what_a_name_is() {
    let a = look(&[("app.blast", PROGRAM), ("book.blast", BOOK)]);
    assert_eq!(a.error, None);

    // Types show their description and the comment above them.
    let channel = "type Channel\n    Id id\n    Text name\n    List of Text tags |  | A place to talk.\nOne per subject.";
    assert_eq!(hover(&a, "Cha|nnel general = new"), channel);
    assert_eq!(hover(&a, "general = new Cha|nnel with"), channel);
    assert_eq!(hover(&a, "List of |Channel channels"), channel);
    assert_eq!(hover(&a, "L|ist of Channel channels"), "List | many values of one type, in order: `List of Text` | ");
    assert_eq!(hover(&a, "is Cir|cle"), "Circle\n    Decimal radius | case of Shape | ");
    assert_eq!(hover(&a, "check_it with D|ot"), "Dot | case of Shape | ");

    // Functions show how to call them, and what `Item` is in this call.
    assert_eq!(
        hover(&a, "print lar|gest with"),
        "function largest of Item\ninput: List of Item items, Item start\nreturns: Item | `Item` is Number here | The biggest one"
    );
    assert_eq!(hover(&a, "List of |Item items"), "Item | stands for any type: decided where `largest` is used | ");

    // Values show their type.
    assert_eq!(hover(&a, "list gen|eral"), "Channel general |  | ");
    assert_eq!(hover(&a, "name of gene|ral}"), "Channel general |  | ");
    assert_eq!(hover(&a, "na|me of general}"), "Text name | field of Channel | ");
    assert_eq!(hover(&a, "where na|me is"), "Text name | field of Channel | ");
    assert_eq!(hover(&a, "with id 1, na|me"), "Text name | field of Channel | ");
    assert_eq!(hover(&a, "sort by na|me"), "Text name | field of Channel | ");
    assert_eq!(hover(&a, "set best| to"), "Item best |  | ");
    assert_eq!(hover(&a, "is more than be|st"), "Item best |  | ");
    assert_eq!(hover(&a, "= st|art"), "Item start | input of `largest` | ");
    assert_eq!(hover(&a, "    print ro|und"), "Number round | the counter of `repeat`: 1, 2, 3, ... | ");
    assert_eq!(hover(&a, "print er|ror"), "Text error | what went wrong | ");
    // Inside `is Circle`, it is a Circle. And é is one letter.
    assert_eq!(hover(&a, "radius of sha|pe}"), "Circle shape | input of `check_it` | ");
    assert_eq!(hover(&a, "{rad|ius of"), "Decimal radius | field of Circle | ");

    // Classes, in another file.
    assert_eq!(
        hover(&a, "Bo|ok book"),
        "class Book\ninput: Text owner\nkeep: readonly owner\nfunction title\nfunction again |  | "
    );
    assert_eq!(
        hover(&a, "in book ti|tle"),
        "function title\ninput: Number copy\nreturns: Text | function of Book | "
    );
    assert_eq!(hover_in(&a, 1, "{own|er}".trim_matches('"')), "Text owner | kept by Book | ");
    assert_eq!(hover(&a, "with ow|ner"), "Text owner | kept by Book | ");

    // Words of the language, and texts, are not names.
    assert_eq!(hover(&a, "pri|nt error"), "nothing");
    assert_eq!(hover(&a, "fail \"a d|ot"), "nothing");
}

#[test]
fn where_a_name_was_made() {
    let a = look(&[("app.blast", PROGRAM), ("book.blast", BOOK)]);
    assert_eq!(jump(&a, "List of Chan|nel channels"), "app.blast: type Channel -> Channel");
    assert_eq!(jump(&a, "na|me of general}"), "app.blast: Text name -> name");
    assert_eq!(jump(&a, "where na|me is"), "app.blast: Text name -> name");
    assert_eq!(jump(&a, "tags ta|gs"), "app.blast: List of Text tags = list \"a\" -> tags");
    assert_eq!(jump(&a, "\", ta|gs tags"), "app.blast: List of Text tags -> tags");
    assert_eq!(jump(&a, "set best to o|ne"), "app.blast: for each Item one in items -> one");
    assert_eq!(jump(&a, "numbers| ="), "app.blast: List of Number numbers = list 3, 9 -> numbers");
    assert_eq!(jump(&a, "print lar|gest"), "app.blast: function largest of Item -> largest");
    assert_eq!(jump(&a, "It|em best"), "app.blast: function largest of Item -> Item");
    assert_eq!(jump(&a, "Number ro|und"), "app.blast: repeat 3 times with Number round -> round");
    assert_eq!(jump(&a, "is D|ot"), "app.blast: Dot -> Dot");
    assert_eq!(jump(&a, "print er|ror"), "nowhere");
    assert_eq!(jump(&a, "Num|ber round"), "nowhere");
    // To another file and inside it.
    assert_eq!(jump(&a, "in book ti|tle"), "book.blast: function title -> title");
    assert_eq!(jump_in(&a, 1, "return ti|tle"), "book.blast: function title -> title");
    assert_eq!(jump_in(&a, 1, "readonly ow|ner"), "book.blast: input: Text owner -> owner");
    assert_eq!(jump_in(&a, 1, "{own|er}"), "book.blast: input: Text owner -> owner");
}

#[test]
fn names_after_a_mistake() {
    let a = look(&[(
        "app.blast",
        "function one\nreturns: Number\n    return \"x\"\n\nfunction two\nreturns: Number\n    Number n = 2\n    return n\n\nNumber wrong = \"text\"\nNumber right = two\nprint wrong + right\nprint unknown\nprint right\n",
    )]);
    // Only the first mistake is an error, but the rest is known.
    let e = a.error.as_ref().unwrap();
    assert_eq!((e.line, e.file.as_deref()), (3, Some("app.blast")));
    assert!(a.whole);
    assert_eq!(hover(&a, "return |n"), "Number n |  | ");
    assert_eq!(hover(&a, "print wr|ong"), "Number wrong |  | ");
    assert_eq!(hover(&a, "print ri|ght"), "Number right |  | ");
    assert_eq!(hover(&a, "print unk|nown"), "nothing");

    // A line that cannot be read at all: nothing is known.
    let a = look(&[("app.blast", "Number n = 1\nprint n.x\n")]);
    assert!(a.error.is_some() && !a.whole);
}

#[test]
fn names_on_a_page() {
    let page = r#"page Home
type Message
    Id id
    Text text
    optional Text topic
type Event
    Message message

Text draft = ""
List of Message messages = load "/api/messages"

listen to "/api/events" with Event event
    add message of event to messages

function clear
    set draft to ""

show
    for each Message message in messages
        text "{text of message}"
        button "Use"
            when clicked
                set draft to text of message
    if draft is empty
        text "Nothing yet"
    form
        input draft
        button "Send"
        when sent
            post draft to "/api/messages"
                if it works
                    reload messages
                    clear
"#;
    let a = look(&[("app.blast", page)]);
    assert_eq!(a.error, None);
    let draft = "Text draft | kept by the page | ";
    for spot in ["Text dr|aft", "set dr|aft to \"\"", "if dr|aft is", "input dr|aft", "post dr|aft", "set dr|aft to text"] {
        assert_eq!(hover(&a, spot), draft, "{spot}");
        assert_eq!(jump(&a, spot), "app.blast: Text draft = \"\" -> draft", "{spot}");
    }
    assert_eq!(jump(&a, "reload mess|ages"), "app.blast: List of Message messages = load \"/api/messages\" -> messages");
    assert_eq!(hover(&a, "text of mess|age}"), "Message message |  | ");
    assert_eq!(hover(&a, "set draft to text of mess|age"), "Message message |  | ");
    assert_eq!(hover(&a, "optional Text to|pic"), "optional Text topic | field of Message | ");
    assert_eq!(jump(&a, "message of ev|ent"), "app.blast: listen to \"/api/events\" with Event event -> event");
    assert_eq!(jump(&a, "                    cl|ear"), "app.blast: function clear -> clear");
}

/// While you type, a program is broken in every possible way. The server may
/// not stop, and must show the same error as a normal compile.
#[test]
fn half_typed_programs() {
    let read = |p: &str| {
        std::fs::read_to_string(format!("{}/../examples/{p}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    };
    let programs = [
        vec![("app.blast", PROGRAM.to_string()), ("book.blast", BOOK.to_string())],
        vec![
            ("app.blast", read("chat/app.blast")),
            ("channel.blast", read("chat/channel.blast")),
            ("message.blast", read("chat/message.blast")),
        ],
        [
            "api", "channels", "messages", "stores", "savedmessages", "rules", "savedchannels",
            "start", "types", "data", "accounts", "login", "cleanup",
        ]
        .map(|n| (n, read(&format!("api/{n}.blast"))))
        .into_iter()
        .chain([("app.settings", read("api/app.settings"))])
        .collect(),
    ];
    for files in programs {
        for (i, (_, text)) in files.iter().enumerate() {
            let spaces: Vec<usize> = text
                .match_indices([' ', '\n'])
                .map(|(at, _)| at)
                .collect();
            for pair in spaces.windows(2) {
                let line_end = text[pair[0] + 1..].find('\n').map_or(text.len(), |n| pair[0] + 1 + n);
                for broken in [
                    format!("{}{}", &text[..pair[0]], &text[pair[1]..]), // a word is missing
                    format!("{}{}", &text[..pair[0]], &text[line_end..]), // half a line
                    text[..pair[0]].to_string(),                         // half a program
                ] {
                    let mut files: Vec<(String, String)> =
                        files.iter().map(|(n, t)| (n.to_string(), t.clone())).collect();
                    files[i].1 = broken;
                    let error = blast_lang::compile_files(&files).err();
                    let seen = analyze(files);
                    assert_eq!(seen.error, error, "{}", seen.files[i].1);
                }
            }
        }
    }
}
