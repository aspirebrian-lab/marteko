//! Tests for the BLAST compiler: programs that must work, and mistakes
//! that must be caught with a helpful message.

use std::process::Command;

/// Compiles BLAST to Rust, builds it with rustc and returns what it prints.
fn run(source: &str) -> String {
    let rust = blast_lang::compile(source, "test.blast")
        .unwrap_or_else(|e| panic!("{}", e.render("test.blast", source)));
    run_rust(&rust, source)
}

fn run_rust(rust: &str, source: &str) -> String {
    let dir = std::env::temp_dir().join(format!("blast-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let id = format!(
        "{:x}",
        source.len() * 31 + source.bytes().map(|b| b as usize).sum::<usize>()
    );
    let src = dir.join(format!("p{id}.rs"));
    let bin = dir.join(format!("p{id}"));
    std::fs::write(&src, rust).unwrap();
    let out = Command::new("rustc")
        .args(["--edition", "2024", "-o"])
        .arg(&bin)
        .arg(&src)
        .output()
        .expect("rustc");
    assert!(
        out.status.success(),
        "generated Rust does not compile:\n{}\n{rust}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(&bin).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

/// Compiles several files and runs them; the first file is the start file.
fn run_files(files: &[(&str, &str)]) -> String {
    let files: Vec<(String, String)> = files
        .iter()
        .map(|(n, s)| (n.to_string(), s.to_string()))
        .collect();
    let rust = blast_lang::compile_files(&files).unwrap_or_else(|e| panic!("{e:?}"));
    let all: String = files.iter().map(|(_, s)| s.as_str()).collect();
    run_rust(&rust, &all)
}

/// Compiles and expects an error; returns "message | help".
fn error(source: &str) -> String {
    match blast_lang::compile(source, "test.blast") {
        Ok(_) => panic!("expected an error for:\n{source}"),
        Err(e) => format!("{} | {}", e.message, e.help.unwrap_or_default()),
    }
}

const CHANNELS: &str = "
type Channel
    Id id
    Text name
    Text topic

Channel general = new Channel with id 1, name \"general\", topic \"Say hi\"
Channel rust = new Channel with id 2, name \"rust\", topic \"Ownership\"
List of Channel channels = empty list
add general, rust to channels
";

#[test]
fn the_first_hello() {
    let out = run(&format!(
        "{CHANNELS}
for each Channel channel in channels
    if in channel name is \"general\"
        print \"hihi\"
    print in channel name

Channel found = find in channels where name is \"rust\"
    if nothing
        print \"not found\"
        stop
print \"Found {{name of found}}, about {{topic of found}}\"
"
    ));
    assert_eq!(out, "hihi\ngeneral\nrust\nFound rust, about Ownership\n");
}

#[test]
fn functions_conditions_and_lists() {
    let out = run("
function describe
input: Number count
returns: Text
    if count is 0
        return \"no messages\"
    else if count is 1
        return \"one message\"
    else
        return \"{count} messages\"

function shout
input: Text word
    print \"{word}!\"

List of Number counts = list 0, 1, 5
for each Number n in counts
    Text label = describe with n
    print label

shout with \"hello\"

List of Text names = list \"Ada\", \"Grace\"
add \"Linus\" to names
remove \"Ada\" from names
print count of names
if names contains \"Grace\" and not names has no items
    print \"Grace is here\"
Text first = first of names
    if nothing
        stop
if first starts with \"Gr\"
    print \"first is {first}\"
Number total = 10
set total to 12
if total is at least 12 and total is less than 13
    print \"total ok\"
");
    assert_eq!(
        out,
        "no messages\none message\n5 messages\nhello!\n2\nGrace is here\nfirst is Grace\ntotal ok\n"
    );
}

#[test]
fn fields_can_be_changed() {
    let out = run(&format!(
        "{CHANNELS}\nset topic of general to \"Be kind\"\nprint in general topic\nset in rust name to \"rustaceans\"\nprint name of rust\n"
    ));
    assert_eq!(out, "Be kind\nrustaceans\n");
}

#[test]
fn typos_get_suggestions() {
    assert_eq!(
        error("foreach Text t in names\n    print t"),
        "unknown word `foreach` | did you mean `for each`?"
    );
    assert_eq!(
        error("pirnt \"hi\""),
        "unknown word `pirnt` | did you mean `print`?"
    );
    assert!(
        error(&format!("{CHANNELS}\nprint name of genral")).contains("did you mean `general`?")
    );
    assert!(
        error(&format!("{CHANNELS}\nprint tpoic of general")).contains("did you mean `topic`?")
    );
    assert!(error("Txt name = \"x\"").contains("did you mean `Text`?"));
}

#[test]
fn nothing_must_be_handled() {
    let missing = error(&format!(
        "{CHANNELS}\nChannel c = find in channels where name is \"x\"\nprint name of c"
    ));
    assert!(missing.contains("can find nothing"), "{missing}");
    let falls_through = error(&format!(
        "{CHANNELS}\nChannel c = find in channels where name is \"x\"\n    if nothing\n        print \"no\"\nprint name of c"
    ));
    assert!(
        falls_through.contains("would have no value"),
        "{falls_through}"
    );
}

#[test]
fn types_are_checked() {
    assert!(error("Number n = \"five\"").contains("expected a Number, but this is a Text"));
    assert!(error("Text t = \"a\"\nif t is 3\n    stop").contains("cannot be compared"));
    assert!(error(&format!("{CHANNELS}\nprint general")).contains("cannot be printed as a whole"));
    assert!(error("if 5\n    stop").contains("yes/no question"));
    assert!(
        error("type Point\n    Number x\n    Number y\nPoint p = new Point with x 1")
            .contains("needs a value for: y")
    );
    assert!(error("Number n = 1\nNumber n = 2").contains("exists already"));
    assert!(error("count = 3").contains("needs a type in front"));
}

#[test]
fn functions_must_return() {
    let e = error(
        "function f\ninput: Number n\nreturns: Text\n    if n is 0\n        return \"zero\"\n",
    );
    assert!(e.contains("does not always return"), "{e}");
    assert!(error("return 5").contains("only for functions"));
}

#[test]
fn signs_are_explained() {
    assert!(error("print user.name").contains("BLAST uses words instead of dots"));
    assert!(error("if a > 3\n    stop").contains("is more than"));
}

const MESSAGES: &str = "
type Message
    Id id
    Text author
    Text text

List of Message messages = list new Message with id 3, author \"Ada\", text \"hi\", new Message with id 1, author \"Bot\", text \"beep\", new Message with id 2, author \"Grace\", text \"hello\", new Message with id 4, author \"Ada\", text \"bye\"
";

#[test]
fn queries() {
    let out = run(&format!(
        "{MESSAGES}
List of Text latest =
    from messages
    where author is not \"Bot\"
    sort by id, newest first
    take 2
    select text
for each Text t in latest
    print t
List of Text authors =
    from messages
    sort by author, a to z
    select author
    distinct
    skip 1
for each Text a in authors
    print a
print count of messages where author is \"Ada\"
if any in messages where text contains \"ee\"
    print \"someone beeped\"
if not all in messages where author is \"Ada\"
    print \"not only Ada\"
"
    ));
    assert_eq!(
        out,
        "bye\nhi\nBot\nGrace\n2\nsomeone beeped\nnot only Ada\n"
    );
}

#[test]
fn query_mistakes() {
    let q = |steps: &str| {
        error(&format!(
            "{MESSAGES}\nList of Text t =\n    from messages\n{steps}"
        ))
    };
    assert!(
        q("    select author\n    sort by item, newest first")
            .contains("a Text cannot be sorted `newest first`")
    );
    assert!(q("    sort by author, z to b").contains("not a way to sort"));
    assert!(q("    where author is \"Ada\"").contains("add a `select` step"));
    assert!(q("    selct author").contains("did you mean `select`?"));
    assert!(q("    group by author").contains("not built yet"));
    assert!(
        error(&format!("{MESSAGES}\nList of Text t =\n    where id is 1"))
            .contains("starts with `from`")
    );
}

const BOOK: &str = "
class Book
input: List of Text pages, Text owner
keep: pages, readonly owner

function write
input: Text page
    add page to pages

function size
returns: Number
    return count of pages

function pageWith
input: Text word
returns: Text
can fail
    Text found = find in pages where item contains word
        if nothing
            fail \"{owner} has no page with {word}\"
    return found
";

#[test]
fn failures_and_classes() {
    let out = run_files(&[
        (
            "main.blast",
            "
function half
input: Number n
returns: Number
can fail
    if n is less than 0
        fail \"negative\"
    return n

function twice
input: Number n
returns: Number
can fail
    Number h = half with n
    return h

List of Text pages = list \"one\"
Book book = new Book with pages pages, owner \"Ada\"
in book write with \"two\"
print in book size
Text p = in book pageWith with \"tw\"
    if it fails
        stop
print p
Text q = in book pageWith with \"zzz\"
    if it fails
        print error
        Number zero = 0
        print zero
        stop
print \"not reached\"
",
        ),
        ("book.blast", BOOK),
    ]);
    assert_eq!(out, "2\ntwo\nAda has no page with zzz\n0\n");

    let out = run_files(&[
        (
            "main.blast",
            "
Book book = new Book with pages empty list, owner \"Ada\"
try
    Text a = in book pageWith with \"x\"
    print \"no\"
if it fails
    print \"caught: {error}\"
print \"after\"
try
    in book write with \"x\"
    Text b = in book pageWith with \"x\"
    print b
if it fails
    stop
print \"end {b}\"
",
        ),
        ("book.blast", BOOK),
    ]);
    assert_eq!(out, "caught: Ada has no page with x\nafter\nx\nend x\n");
}

#[test]
fn failures_must_be_handled() {
    let f = "function risky\nreturns: Number\ncan fail\n    fail \"no\"\n";
    assert!(
        error(&format!("{f}Number n = risky"))
            .contains("`risky` can fail, and that is not handled")
    );
    assert!(
        error(&format!("{f}Number n = 3\n    if it fails\n        stop"))
            .contains("this line cannot fail")
    );
    assert!(
        error(&format!(
            "{f}Number n = risky\n    if it fails\n        print \"x\""
        ))
        .contains("would have no value")
    );
    assert!(
        error("try\n    print 1\nif it fails\n    stop")
            .contains("nothing in this `try` block can fail")
    );
    assert!(error("try\n    print 1").contains("needs an `if it fails` block"));
    assert!(error("fail \"x\"").contains("`fail` is for functions marked `can fail`"));
    assert!(error("function f\n    fail \"x\"").contains("add a line `can fail`"));
    assert!(error("function f\ncan fail\n    fail").contains("only works inside `if it fails`"));
    assert!(error("if it fails\n    stop").contains("does not belong to anything"));
    let in_function = error(&format!("{f}function g\n    Number n = risky\n"));
    assert!(
        in_function.contains("mark this function `can fail`"),
        "{in_function}"
    );
    assert!(error(&format!("{f}type T\n    Number n\nList of T ts = empty list\nNumber c = count of ts where n is risky")).contains("cannot be used inside `where`"));
}

#[test]
fn class_rules() {
    let book = |main: &str| match blast_lang::compile_files(&[
        ("main.blast".into(), main.into()),
        ("book.blast".into(), BOOK.into()),
    ]) {
        Ok(_) => panic!("expected an error"),
        Err(e) => format!(
            "{} | {} | {}",
            e.message,
            e.help.unwrap_or_default(),
            e.file.unwrap_or_default()
        ),
    };
    let make = "Book b = new Book with pages empty list, owner \"Ada\"\n";
    assert!(book(&format!("{make}print in b owner")).contains("what a Book keeps is private"));
    assert!(book(&format!("{make}print in b sise")).contains("did you mean `size`?"));
    assert!(
        book(&format!("{make}in b write with 3")).contains("expected a Text, but this is a Number")
    );
    assert!(book(&format!("{make}in b size")).contains("not used"));
    assert!(book("Book b = new Book with pages empty list").contains("needs a value for: owner"));
    assert!(
        book("Book b = new Book with pages list \"a\", owner \"b\"")
            .contains("must be made on its own line first")
    );
    let two = blast_lang::compile_files(&[
        ("main.blast".into(), "print 1".into()),
        ("other.blast".into(), "print 2".into()),
    ])
    .unwrap_err();
    assert!(two.message.contains("only one file can contain code"));
    assert_eq!(two.file.as_deref(), Some("other.blast"));
    assert!(two.help.unwrap().contains("main.blast"));
    let readonly = error(&BOOK.replace("    add page to pages", "    set owner to page"));
    assert!(readonly.contains("`owner` is readonly"), "{readonly}");
    assert!(
        error("class A\ninput: Text a, Text b\nkeep: a\n").contains("the input `b` is never kept")
    );
    assert!(error("class A\ninput: Text a\nkeep: a, c\n").contains("`c` is not an input"));
    assert!(error("class A\nfunction f\n    print 1\nprint 2").contains("inside class A"));
    assert!(
        error("type T\n    Number n\nT t = new T with n 1\nin t go with 1")
            .contains("is data, and has no functions")
    );
}

/// Borrowing and moving must never change what a program means: a copy is
/// still a copy, and a value that is used later is still there.
#[test]
fn values_stay_values() {
    let out = run("
function total
input: List of Number numbers
returns: Number
    Number sum = 0
    for each Number n in numbers
        set sum to sum + n
    return sum

function grown
input: List of Number numbers
returns: List of Number
    add 4 to numbers
    return numbers

List of Number a = list 1, 2, 3
List of Number b = a
add 9 to b
print count of a
print count of b
print total with a
List of Number c = grown with a
print count of a
print count of c
for each Number n in a
    if n is 2
        add 7 to a
print count of a
Number x = 5
Number y = x + 1
set x to 10
print y
Text name = \"Ada\"
List of Text names = empty list
add name to names
print name
try
    Number kept = three
    print kept
if it fails
    stop
print kept

function three
returns: Number
can fail
    return 3
");
    assert_eq!(out, "3\n4\n6\n3\n4\n4\n6\nAda\n3\n3\n");
}

#[test]
fn copies_are_avoided() {
    let rust = blast_lang::compile(
        "
function total
input: List of Number numbers
returns: Number
    Number sum = 0
    for each Number n in numbers
        set sum to sum + n
    return sum

List of Number a = list 1, 2, 3
Number t = total with a
print t
List of Text names = list \"b\", \"a\"
List of Text sorted =
    from names
    where item is not \"x\"
    sort by item, a to z
print count of sorted
print count of names
List of Number numbers = list 3, 1, 2
List of Number big =
    from numbers
    where item is more than 1
print count of big
",
        "t.blast",
    )
    .unwrap();
    // The list is borrowed by the function and by its loop.
    assert!(rust.contains("fn total(numbers: &Vec<i64>)"), "{rust}");
    assert!(rust.contains("for n in numbers.iter()"), "{rust}");
    assert!(rust.contains("total(&a)"), "{rust}");
    // The query sorts references and compares texts without copying them.
    assert!(rust.contains("Vec<&String>"), "{rust}");
    assert!(rust.contains("as_str() != \"x\""), "{rust}");
    assert!(!rust.contains("sort_by_key"), "{rust}");
    // A list that is not used after its query is taken over and filtered in place.
    assert!(rust.contains("let __src = numbers;"), "{rust}");
    assert!(rust.contains("__src.into_iter().filter("), "{rust}");
}

#[test]
fn repeat_counts() {
    let out = run("
repeat 2 times
    print \"hi\"
Number total = 0
repeat 4 times with Number round
    set total to total + round
print total
List of Number squares = empty list
repeat 3 times with Number n
    Number square = n * n
    add square to squares
for each Number s in squares
    print s
repeat 0 times
    print \"never\"
");
    assert_eq!(out, "hi\nhi\n10\n1\n4\n9\n");
    assert!(error("repeat 3 times with Number n\n    set n to 5").contains("counter of `repeat`"));
    assert!(error("repeat 3 times with Text n\n    print n").contains("is a Number, not a Text"));
    assert!(error("repeat \"x\" times\n    stop").contains("expected a Number"));
    assert!(error("repeat 3\n    stop").contains("expected `times`"));
    assert!(error("List of Number l = empty list\nadd 2 * 2 to l").contains("not a calculation"));
}

#[test]
fn decimals_and_dividing() {
    let out = run("
Decimal price = 2.5
Number count = 4
Decimal total = price * count
print total
Decimal half = 7 / 2
print half
Decimal zero = 0
Decimal endless = 1 / zero
print endless
print round of 2.5
print round down of 2.7
print round up of 2.1
print round of -2.5
Decimal small = -0.75
if small is less than 0 and total is more than 9
    print \"both\"
if count is less than 4.5
    print \"mixed\"
type Product
    Text name
    Decimal price
List of Product products = list new Product with name \"b\", price 3.5, new Product with name \"a\", price 1.25
List of Text cheap =
    from products
    sort by price
    select name
for each Text name in cheap
    print name
Number whole = round of total
print whole
");
    assert_eq!(out, "10\n3.5\ninf\n3\n2\n3\n-3\nboth\nmixed\na\nb\n10\n");
    assert!(error("Number n = 7 / 2").contains("expected a Number, but this is a Decimal"));
    assert!(
        error("Decimal d = 1.5\nNumber n = d").contains("expected a Number, but this is a Decimal")
    );
    assert!(
        error("Text t = \"a\"\nNumber n = round of t").contains("only a number can be rounded")
    );
    assert!(error("print 3.").contains("`.` has no meaning"));
}

// ----------------------------------------------------------------------
// Choice types (decision 18)
// ----------------------------------------------------------------------

const SHAPES: &str = "
choice Shape
    Circle
        Decimal radius
    Square
        Decimal side
    Dot
";

#[test]
fn choice_types_and_check() {
    let out = run(&format!(
        "{SHAPES}
function area
input: Shape shape
returns: Decimal
    check shape
        is Circle
            return radius of shape * radius of shape * 3
        is Square
            return side of shape * side of shape
        is Dot
            return 0

Shape round = new Circle with radius 2
List of Shape shapes = list round, new Square with side 3, Dot
for each Shape shape in shapes
    Decimal size = area with shape
    print size
    check shape
        is Circle
            print \"circle with radius {{radius of shape}}\"
        is Square or Dot
            print \"not round\"
    if shape is a Dot
        print \"just a dot\"
    if shape is not a Circle
        print \"no circle\"
Number circles = count of shapes where item is a Circle
print circles
"
    ));
    assert_eq!(
        out,
        "12\ncircle with radius 2\n9\nnot round\nno circle\n0\nnot round\njust a dot\nno circle\n1\n"
    );
}

#[test]
fn choices_without_fields_and_changes_in_a_check() {
    let out = run(&format!(
        "{SHAPES}
choice Status
    Online
    Away
    Offline

Status me = Online
if me is Online
    print \"online\"
set me to Away
if me is not Online
    print \"not online\"
check me
    is Online
        print \"here\"
    otherwise
        print \"gone\"

Shape shape = new Circle with radius 1
check shape
    is Circle
        set radius of shape to 5
        print radius of shape
    is Square or Dot
        stop
check shape
    is Circle
        Decimal old = radius of shape
        set shape to new Square with side old
    otherwise
        print \"no circle\"
check shape
    is Square
        print \"square {{side of shape}}\"
    otherwise
        stop
"
    ));
    assert_eq!(out, "online\nnot online\ngone\n5\nsquare 5\n");
}

#[test]
fn choice_type_mistakes() {
    let missing = error(&format!(
        "{SHAPES}
Shape s = Dot
check s
    is Circle
        print 1
    is Dot
        print 2
"
    ));
    assert!(missing.contains("`s` can also be a Square"), "{missing}");
    assert!(missing.contains("is Square"), "{missing}");

    let typo = error(&format!("{SHAPES}\nShape s = Dot\ncheck s\n    is Circel\n        print 1\n    otherwise\n        print 2\n"));
    assert!(typo.contains("did you mean `Circle`?"), "{typo}");

    let useless = error(&format!("{SHAPES}\nShape s = Dot\ncheck s\n    is Circle\n        print 1\n    is Square or Dot\n        print 2\n    otherwise\n        print 3\n"));
    assert!(useless.contains("every case is handled already"), "{useless}");

    let twice = error(&format!("{SHAPES}\nShape s = Dot\ncheck s\n    is Circle\n        print 1\n    is Circle or Square or Dot\n        print 2\n"));
    assert!(twice.contains("`Circle` is handled twice"), "{twice}");

    let as_type = error(&format!("{SHAPES}\nCircle c = new Circle with radius 1\n"));
    assert!(as_type.contains("`Circle` is one case of Shape"), "{as_type}");
    assert!(as_type.contains("Shape shape = ..."), "{as_type}");

    let field = error(&format!("{SHAPES}\nShape s = Dot\nprint radius of s\n"));
    assert!(field.contains("a Shape can be a Circle, a Square or a Dot"), "{field}");
    assert!(field.contains("check s"), "{field}");

    let new_dot = error(&format!("{SHAPES}\nShape s = new Dot\n"));
    assert!(new_dot.contains("write `Dot` without `new`"), "{new_dot}");

    let bare = error(&format!("{SHAPES}\nShape s = Circle\n"));
    assert!(bare.contains("new Circle with radius"), "{bare}");

    let new_choice = error(&format!("{SHAPES}\nShape s = new Shape\n"));
    assert!(new_choice.contains("new Circle with"), "{new_choice}");

    let not_choice = error("Number n = 1\ncheck n\n    is One\n        print 1\n");
    assert!(not_choice.contains("`check` is for choice types"), "{not_choice}");

    let not_name = error(&format!("{SHAPES}\ncheck new Circle with radius 1\n    is Circle\n        print 1\n    otherwise\n        print 2\n"));
    assert!(not_name.contains("store it first"), "{not_name}");

    let same_case = error(&format!("{SHAPES}\nchoice Mark\n    Dot\n    Cross\n"));
    assert!(same_case.contains("`Dot` exists already"), "{same_case}");

    let one_case = error("choice Only\n    One\n");
    assert!(one_case.contains("at least two cases"), "{one_case}");

    let endless = error("choice Tree\n    Leaf\n    Branch\n        Tree left\n");
    assert!(endless.contains("cannot hold a Tree directly"), "{endless}");
    assert!(endless.contains("List of Tree"), "{endless}");

    let bad_line = error(&format!("{SHAPES}\nShape s = Dot\ncheck s\n    print 1\n"));
    assert!(bad_line.contains("starts with `is`"), "{bad_line}");

    let after_set = error(&format!(
        "{SHAPES}\nShape s = new Circle with radius 1\ncheck s\n    is Circle\n        set s to Dot\n        print radius of s\n    otherwise\n        stop\n"
    ));
    assert!(after_set.contains("a Shape can be"), "{after_set}");

    let in_loop = error(&format!(
        "{SHAPES}\nShape s = new Circle with radius 1\ncheck s\n    is Circle\n        repeat 2 times\n            set s to Dot\n    otherwise\n        stop\n"
    ));
    assert!(in_loop.contains("inside a loop"), "{in_loop}");

    let rust_name = error("choice Answer\n    Some\n    Nothing\n");
    assert!(rust_name.contains("`Some`"), "{rust_name}");
}

#[test]
fn a_checked_value_is_still_its_choice() {
    let out = run(&format!(
        "{SHAPES}
function describe
input: Shape shape
returns: Text
    check shape
        is Circle
            return \"circle of {{radius of shape}}\"
        otherwise
            return \"something else\"

Shape s = new Circle with radius 1.5
check s
    is Circle
        Text d = describe with s
        print d
        Shape copy = s
        List of Shape both = list s, copy
        print count of both
    otherwise
        stop
"
    ));
    assert_eq!(out, "circle of 1.5\n2\n");
}
