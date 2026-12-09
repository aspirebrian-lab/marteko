//! Tests for the Marteko compiler: programs that must work, and mistakes
//! that must be caught with a helpful message.

use std::process::Command;

/// Compiles Marteko to Rust, builds it with rustc and returns what it prints.
fn run(source: &str) -> String {
    let seen = marteko_lang::analysis::analyze(vec![("test.mko".into(), source.into())]);
    assert_eq!(seen.error, None, "an editor shows an error for:\n{source}");
    assert!(seen.whole);
    let rust = marteko_lang::compile(source, "test.mko")
        .unwrap_or_else(|e| panic!("{}", e.render("test.mko", source)));
    run_rust(&rust, source)
}

fn run_rust(rust: &str, source: &str) -> String {
    let dir = std::env::temp_dir().join(format!("marteko-test-{}", std::process::id()));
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
    let rust = marteko_lang::compile_files(&files).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(marteko_lang::analysis::analyze(files.clone()).error, None);
    let all: String = files.iter().map(|(_, s)| s.as_str()).collect();
    run_rust(&rust, &all)
}

#[test]
fn next_id() {
    let start = "type Item\n    Id id\n    Text name\nList of Item items = empty list\n";
    let out = run(&format!(
        "{start}add new Item with id next id of items, name \"a\" to items\nadd new Item with id 7, name \"b\" to items\nId next = next id of items\nprint next\nfor each Item item in items\n    print id of item\n"
    ));
    assert_eq!(out.lines().collect::<Vec<_>>(), ["8", "1", "7"]);
    assert!(error("List of Text names = empty list\nprint next id of names").contains("a Text has no `Id id`"));
    assert!(error(&format!("{start}Item one = new Item with id 1, name \"a\"\nprint next id of one")).contains("needs a list"));
}

#[test]
fn match_queries_keep_each_pair_and_optional_unmatched_rows() {
    let source = r#"type Customer
    Number id
    Text name

type Order
    Number id
    Number customerId

type OrderMatch
    Number orderId
    optional Customer customer

List of Order orders = list new Order with id 1, customerId 8, new Order with id 2, customerId 9
List of Customer customers = list new Customer with id 8, name "Ada", new Customer with id 8, name "Lin"

List of Text names =
    from orders as order
        match customers as customer where id of customer is customerId of order
        select name of customer
for each Text name in names
    print name

List of OrderMatch rows =
    from orders as order
        match if found customers as customer where id of customer is customerId of order
        select new OrderMatch with orderId id of order, customer customer
for each OrderMatch row in rows
    Customer person = customer of row
        if nothing
            print "unmatched {orderId of row}"
            stop
    print name of person
"#;
    assert_eq!(run(source).lines().collect::<Vec<_>>(), ["Ada", "Lin", "Ada", "Lin", "unmatched 2"]);
}

#[test]
fn match_queries_chain_aliases_and_keep_optional_rows() {
    let source = r#"type Customer
    Number id
    Number region

type ResultRow
    optional Number item
    Text label

List of Number orders = list 8, 9
List of Customer customers = list new Customer with id 8, region 1, new Customer with id 8, region 2
List of Number regions = list 1, 1, 3
List of Text names =
    from orders as order
        match customers as customer where id of customer is order
        match regions as region where region is region of customer
        select "{order}:{region}"
for each Text name in names
    print name

List of ResultRow kept =
    from orders as order
        match if found regions as region where region is order
        match customers as customer where id of customer is order
        select new ResultRow with item region, label "{order}:{region of customer}"
function show_row
input: ResultRow row
    Number number = item of row
        if nothing
            print label of row
            return
    print number
for each ResultRow row in kept
    show_row with row

List of Number empty = empty list
List of Number none =
    from orders as order
        match regions as region where region is 1
        match empty as item where item is region
        select order
print count of none
"#;
    assert_eq!(run(source).lines().collect::<Vec<_>>(), ["8:1", "8:1", "8:1", "8:2", "0"]);
}

#[test]
fn match_steps_report_the_bad_step_and_reused_alias() {
    let start = "List of Number values = list 1\nList of Number result =\n    from values as item\n        match values as other where item is other\n";
    assert!(error(&format!("{start}        where item is 1\n        select item\n"))
        .contains("only match steps go between"));
    assert!(error(&format!("{start}        match values as other where item is other\n        select item\n"))
        .contains("`other` exists already"));
}

#[test]
fn numeric_aggregates_on_lists_and_groups() {
    let source = r#"type Sale
    Text day
    Number price
type Daily
    Text day
    optional Decimal mean

List of Number scores = list -4, 1, 3
Number high = highest of scores
    if nothing
        stop
Number low = lowest of scores
    if nothing
        stop
Decimal mean = average of scores
    if nothing
        stop
print "{high}, {low}, {mean}"
List of Sale sales = list new Sale with day "Monday", price 2, new Sale with day "Monday", price 5
Decimal overall = average of price in sales
    if nothing
        stop
print overall
List of Daily daily =
    from sales
    group by day
    select new Daily with day day, mean average of price in group
for each Daily row in daily
    Decimal value = mean of row
        if nothing
            stop
    print value
List of Decimal emptyScores = empty list
Decimal missing = lowest of emptyScores
    if nothing
        print "empty"
        stop
print missing
"#;
    let output = run(source);
    let lines: Vec<_> = output.lines().collect();
    assert_eq!(lines, ["3, -4, 0", "3.5", "3.5", "empty"]);
}

#[test]
fn groups_by_the_combination_of_fields() {
    let source = r#"type Sale
    Text customer
    Decimal month
    Number price
List of Sale sales = list new Sale with customer "Ada", month -0.0, price 2, new Sale with customer "Lin", month 0.0, price 3, new Sale with customer "Ada", month 1.0, price 4, new Sale with customer "Ada", month 0.0, price 5
List of Text totals =
    from sales
    group by customer, month
    select "{customer}: {sum of price}"
for each Text total in totals
    print total
"#;
    assert_eq!(run(source).lines().collect::<Vec<_>>(), ["Ada: 7", "Lin: 3", "Ada: 4"]);
}

/// Compiles and expects an error; returns "message | help".
fn error(source: &str) -> String {
    match marteko_lang::compile(source, "test.mko") {
        Ok(_) => panic!("expected an error for:\n{source}"),
        Err(e) => {
            // An editor goes on after an error, but must show the same one.
            let seen = marteko_lang::analysis::analyze(vec![("test.mko".into(), source.into())]);
            assert_eq!(seen.error.as_ref(), Some(&e), "{source}");
            format!("{} | {}", e.message, e.help.unwrap_or_default())
        }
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
    assert!(error("print user.name").contains("Marteko uses words instead of dots"));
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

const PENS: &str = "
type Pen
    Text colour
    Decimal price
    Number amount
    Boolean sold

type ColourCount
    Text colour
    Number pens
    Decimal total

List of Pen pens = empty list
add new Pen with colour \"red\", price 2.5, amount 2, sold true to pens
add new Pen with colour \"blue\", price 1.25, amount 1, sold false to pens
add new Pen with colour \"red\", price 0.5, amount 4, sold false to pens
";

#[test]
fn groups() {
    let out = run(&format!(
        "{PENS}
List of ColourCount counts =
    from pens
    group by colour
    select new ColourCount with colour colour, pens count of group, total sum of price
for each ColourCount c in counts
    print \"{{colour of c}} {{pens of c}} {{total of c}}\"
List of ColourCount most =
    from pens
    where price is more than 1
    sort by price
    group by colour
    select new ColourCount with colour colour, pens count of group where sold, total sum of price
    where total is more than 2
    sort by total, highest first
    take 1
for each ColourCount c in most
    print \"{{colour of c}} {{pens of c}} {{total of c}}\"
List of Number amounts =
    from pens
    group by sold
    select sum of amount
print sum of amounts
print first of amounts with 1
"
    ).replace("print first of amounts with 1\n", "for each Number n in amounts\n    print n\n"));
    assert_eq!(out, "red 2 3\nblue 1 1.25\nred 1 2.5\n7\n2\n5\n");
}

#[test]
fn groups_of_other_things() {
    let out = run(&format!(
        "{PENS}
type Shelf
    Text colour
    List of Pen pens
List of Shelf shelves =
    from pens
    group by colour
    select new Shelf with colour colour, pens group
for each Shelf s in shelves
    print \"{{colour of s}} {{count of pens of s}}\"
List of Text words = list \"a\", \"b\", \"a\"
List of Text twice =
    from words
    group by item
    select \"{{item}}{{count of group}}\"
for each Text t in twice
    print t
List of Decimal prices = list 0.5, 2, 0.5
List of Number same =
    from prices
    group by item
    select count of group
for each Number n in same
    print n
List of Number none = empty list
print sum of none
print sum of prices
List of Boolean any_sold =
    from pens
    group by colour
    select any in group where sold
for each Boolean b in any_sold
    print b
"
    ));
    assert_eq!(out, "red 2\nblue 1\na2\nb1\n2\n1\n0\n3\ntrue\nfalse\n");
}

/// All new values come from what was there before.
#[test]
fn set_more_fields() {
    let out = run(&format!(
        "{PENS}
from pens
where colour is \"red\"
set amount to amount + 1, sold to amount is 2, colour to \"{{colour}} {{amount}}\"
for each Pen p in pens
    print \"{{colour of p}}, {{amount of p}}, {{sold of p}}\"
"
    ));
    assert_eq!(out, "red 2, 3, true\nblue, 1, false\nred 4, 5, false\n");
}

/// `set` and `remove` below `from`.
#[test]
fn change_everything_that_fits() {
    let out = run(&format!(
        "{PENS}
function tell
input: List of Pen pens
    for each Pen p in pens
        print \"{{colour of p}} {{price of p}} {{amount of p}} {{sold of p}}\"

from pens
where colour is \"red\"
where not sold
set sold to true
tell with pens
Number amount = 10
from pens
where amount is at most 2
set amount to amount * 2 + count of pens
tell with pens
Text best = \"green\"
from pens
where true
set colour to best
print best
if any in pens where colour is \"green\"
    from pens
    where price is more than 1 and count of pens is 3
    remove
tell with pens
List of Text words = list \"a\", \"b\", \"a\"
from words
where item is \"a\"
remove
print count of words
from words
where item is \"x\"
remove
print count of words
"
    ));
    let first = "red 2.5 2 true\nblue 1.25 1 false\nred 0.5 4 true\n";
    let second = "red 2.5 7 true\nblue 1.25 5 false\nred 0.5 4 true\n";
    assert_eq!(out, format!("{first}{second}green\ngreen 0.5 4 true\n1\n1\n"));
}

#[test]
fn change_everything_in_a_class() {
    const SHOP: &str = "type Pen
    Text colour
    Number size

class Shop
input: List of Pen pens
keep: pens

function fill
    add new Pen with colour \"red\", size 1 to pens
    add new Pen with colour \"blue\", size 1 to pens

function clean
    from pens
    where colour is \"red\"
    set size to 4
    from pens
    where size is not 4
    remove

function left
returns: Number
    return sizes with pens

function sizes
input: List of Pen all
returns: Number
    return count of all where size is 4
";
    let out = run_files(&[("app.mko", "Shop shop = new Shop with pens empty list\nin shop fill\nin shop clean\nprint in shop left\n"), ("shop.mko", SHOP)]);
    assert_eq!(out, "1\n");
}

#[test]
fn mistakes_with_changes() {
    let q = |lines: &str| error(&format!("{PENS}\nfrom pens\n{lines}\nprint 1\n"));
    let says = |lines: &str, part: &str| assert!(q(lines).contains(part), "{}", q(lines));
    says("remove", "for everything in the list, write `where true`");
    says("set sold to true", "which ones must it change?");
    says("where sold", "nothing happens with what this finds");
    says("sort by price\nremove", "`sort` does not go together");
    says("where sold\ntake 1\nremove", "`take` does not go together");
    says("where sold\nremove pen from pens", "`remove` is alone on its line here");
    says("where sold\nset solld to true", "did you mean `sold`?");
    says("where sold\nset sold to 5", "Boolean");
    says("where sold\nset sold of pens to true", "expected a field of the items here");
    says("where price\nremove", "yes/no question");
    says("where sold\nset sold to true, sold to false", "`sold` is here twice");
    says("where sold\nset sold to true,", "expected");
    assert!(error("Number n = 1\nfrom n\nwhere true\nremove\n").contains("needs a list"));
    assert!(error("List of Text words = empty list\nfrom words\nwhere true\nset size to 1\n").contains("has no fields"));
}

/// A field can still have the name `sum`.
#[test]
fn a_field_called_sum() {
    let out = run("type Bill\n    Number sum\nBill bill = new Bill with sum 3\nset sum of bill to 4\nprint sum of bill\nNumber sum = 5\nprint sum\n");
    assert_eq!(out, "4\n5\n");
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
    assert!(q("    group by author").contains("the next line is a `select`"));
    assert!(q("    group by author\n    take 2\n    select author").contains("the next line is a `select`"));
    assert!(q("    group by author, author\n    select author").contains("already in this group by"));
    assert!(q("    group by authr\n    select author").contains("did you mean `author`?"));
    assert!(q("    group by \"x\"\n    select author").contains("needs a field"));
    assert!(q("    group by author\n    select text").contains("`text` can be different for everything in the group"));
    assert!(q("    group by author\n    select sum of text").contains("`text` can be different"));
    assert!(q("    sort by id\n    select group").contains("unknown name `group`"));
    assert!(error(&format!("{MESSAGES}\nprint sum of messages")).contains("`sum of` needs numbers"));
    assert!(error("type Box\n    List of Text names\n    Number size\nList of Box boxes = empty list\nList of Number t =\n    from boxes\n    group by names\n    select count of group").contains("cannot be grouped by"));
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
            "main.mko",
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
        ("book.mko", BOOK),
    ]);
    assert_eq!(out, "2\ntwo\nAda has no page with zzz\n0\n");

    let out = run_files(&[
        (
            "main.mko",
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
        ("book.mko", BOOK),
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
    let book = |main: &str| match marteko_lang::compile_files(&[
        ("main.mko".into(), main.into()),
        ("book.mko".into(), BOOK.into()),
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
    let two = marteko_lang::compile_files(&[
        ("main.mko".into(), "print 1".into()),
        ("other.mko".into(), "print 2".into()),
    ])
    .unwrap_err();
    assert!(two.message.contains("only one file can contain code"));
    assert_eq!(two.file.as_deref(), Some("other.mko"));
    assert!(two.help.unwrap().contains("main.mko"));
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
    let rust = marteko_lang::compile(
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
        "t.mko",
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

// ----------------------------------------------------------------------
// Types and functions for any type (decision 19)
// ----------------------------------------------------------------------

const BOXES: &str = "
type Box of Item
    Text label
    Item value

type Pair of Left and Right
    Left left
    Right right

function firstOr of Item
input: List of Item items, Item fallback
returns: Item
    for each Item one in items
        return one
    return fallback
";

#[test]
fn types_and_functions_for_any_type() {
    let out = run(&format!(
        "{BOXES}
function swap of Left and Right
input: Pair of Left and Right pair
returns: Pair of Right and Left
    return new Pair with left right of pair, right left of pair

function boxed of Item
input: Item value
returns: Box of Item
    return new Box with label \"made\", value value

Box of Number age = new Box with label \"age\", value 30
print \"{{label of age}} {{value of age}}\"
set value of age to value of age + 1
print value of age

List of Number numbers = list 4, 5
Number n = firstOr with numbers, 0
print n
List of Text none = empty list
print firstOr with none, \"nobody\"
Id id = firstOr with empty list, 7
print id
Decimal d = firstOr with numbers, 0
print d

Pair of Text and Number pair = new Pair with left \"a\", right 1
Pair of Number and Text other = swap with pair
print \"{{left of other}}{{right of other}}\"

Box of Text deep = new Box with label \"l\", value \"deep\"
Pair of Box of Text and Number nested = new Pair with left deep, right 2
print in nested left value
print right of nested

Box of Decimal price = new Box with label \"price\", value 3
print value of price / 2
Box of List of Number many = boxed with numbers
print count of value of many
List of Pair of Text and Number pairs = list pair, new Pair with left \"b\", right 2
List of Text lefts =
    from pairs
    where right is more than 1
    select left
for each Text left in lefts
    print left
if age is not new Box with label \"age\", value 30
    print \"changed\"
"
    ));
    assert_eq!(
        out,
        "age 30\n31\n4\nnobody\n7\n4\n1a\ndeep\n2\n1.5\n2\nb\nchanged\n"
    );
}

#[test]
fn what_a_function_needs_from_any_type() {
    let program = "
type Channel
    Text name

function largest of Item
input: List of Item items, Item start
returns: Item
    Item best = start
    for each Item one in items
        if one is more than best
            set best to one
    return best

function sorted of Thing
input: List of Thing things
returns: List of Thing
    List of Thing result =
        from things
        sort by item
    return result

function down of Item
input: List of Item items
returns: List of Item
    List of Item result =
        from items
        sort by item, highest first
    return result

function showAll of Item
input: List of Item items
    for each Item one in items
        print one

function showSorted of Item
input: List of Item items
    List of Item all = sorted with items
    showAll with all
    print \"first: {firstOf with all, all}\"

function firstOf of Item
input: List of Item items, List of Item more
returns: Number
    return count of items
";
    let out = run(&format!(
        "{program}
List of Number numbers = list 3, 9, 2
print largest with numbers, 0
List of Decimal decimals = list 2.5, 1
print largest with decimals, 0
showSorted with numbers
showSorted with decimals
showSorted with list \"b\", \"a\"
List of Number high = down with numbers
showAll with high
showAll with list true, false
"
    ));
    assert_eq!(
        out,
        "9\n2.5\n2\n3\n9\nfirst: 3\n1\n2.5\nfirst: 2\na\nb\nfirst: 2\n9\n3\n2\ntrue\nfalse\n"
    );

    let channels = "List of Channel channels = list new Channel with name \"a\"\n";
    let e = error(&format!("{program}{channels}showAll with channels\n"));
    assert!(e.contains("`showAll` prints `Item`, and here that is a Channel"), "{e}");
    // Through another function.
    let e = error(&format!("{program}{channels}showSorted with channels\n"));
    assert!(e.contains("`showSorted`") && e.contains("a Channel"), "{e}");
    let e = error(&format!("{program}print largest with list \"a\", \"b\"\n"));
    assert!(e.contains("inputs are: List of Item items, Item start"), "{e}");
    let e = error(&format!("{program}List of Text t = list \"a\"\nprint largest with t, \"b\"\n"));
    assert!(e.contains("here that is a Text, which is not a number"), "{e}");
    let e = error(&format!("{program}List of Text t = list \"a\"\nList of Text u = down with t\n"));
    assert!(e.contains("is not a number"), "{e}");
}

#[test]
fn choices_and_classes_for_any_type() {
    let out = run_files(&[
        (
            "app.mko",
            "
choice Answer of Value
    Found
        Value value
    Wrong
        Text reason
    Missing

choice Either of Left and Right
    One
        Left one
    Other
        Right other

type Tree of Item
    Item value
    List of Tree of Item children

function size of Item
input: Tree of Item tree
returns: Number
    Number total = 1
    for each Tree of Item child in children of tree
        Number below = size with child
        set total to total + below
    return total

function search of Item
input: List of Item items, Item wanted
returns: Answer of Item
    if items is empty
        return new Wrong with reason \"no items\"
    if items contains wanted
        return new Found with value wanted
    return Missing

function orElse of Value
input: Answer of Value answer, Value fallback
returns: Value
    check answer
        is Found
            return value of answer
        is Wrong or Missing
            return fallback

List of Text names = list \"ada\", \"bob\"
Answer of Text answer = search with names, \"bob\"
check answer
    is Found
        print \"found {value of answer}\"
        print orElse with answer, \"x\"
    is Wrong
        print reason of answer
    is Missing
        print \"missing\"
Answer of Text gone = search with names, \"zed\"
if gone is Missing
    print orElse with gone, \"nobody\"
print orElse with Missing, 5
Either of Number and Text either = new Other with other \"right\"
if either is a Other
    print \"other\"
set either to new One with one 3
check either
    is One
        print one of either + 1
    is Other
        print other of either

Tree of Text leaf = new Tree with value \"leaf\", children empty list
List of Tree of Text leaves = list leaf, leaf
Tree of Text tree = new Tree with value \"root\", children leaves
print size with tree

Stack of Number stack = new Stack with items empty list
in stack push with 1
in stack push with 2
print in stack size
print in stack top with 0
in stack show
Pair of Number and Text tagged = in stack tagTop with \"tag\", 0
print \"{left of tagged} {right of tagged}\"
type Pair of Left and Right
    Left left
    Right right
",
        ),
        (
            "stack.mko",
            "
class Stack of Item
input: List of Item items
keep: items

function push
input: Item one
    add one to items

function size
returns: Number
    return count of items

function top
input: Item fallback
returns: Item
    Item found = last of items
        if nothing
            return fallback
    return found

function show
    for each Item one in items
        print \"- {one}\"

function tagTop of Tag
input: Tag tag, Item fallback
returns: Pair of Item and Tag
    Item best = top with fallback
    return new Pair with left best, right tag
",
        ),
    ]);
    assert_eq!(
        out,
        "found bob\nbob\nnobody\n5\nother\n4\n3\n2\n2\n- 1\n- 2\n2 tag\n"
    );
}

#[test]
fn mistakes_with_any_type() {
    let cases: &[(&str, &[&str])] = &[
        ("Box b = new Box with label \"a\", value 1", &["`Box` needs to know what `Item` is", "Box of Text"]),
        ("Pair of Text p = new Pair with left \"a\", right 1", &["needs to know what `Right` is", "Pair of Text and Number"]),
        ("Box of Text and Number b = new Box with label \"a\", value \"b\"", &["`Number` is one type too many"]),
        ("Text of Number t = \"a\"", &["a Text is not made of another type"]),
        ("Box of Text b = new Box with label \"a\", value 1", &["expected a Text, but this is a Number", "`Item` is Text here"]),
        ("Box of Number b = new Box with label \"a\"", &["needs a value for: value"]),
        ("List of Text t = empty list\nprint firstOr with t, 3", &["expected a Text, but this is a Number", "`Item` is Text here"]),
        ("Number n = 1\nprint firstOr with n, 3", &["expected a List of Item, but this is a Number"]),
        ("print count of firstOr with empty list, empty list", &["cannot tell what `Item` is"]),
        ("type Text2 of Box\n    Box b", &["`Box` exists already"]),
        ("type Two of A and A\n    A a", &["named twice"]),
        ("type Empty of Item\n    Text name", &["Empty never holds a value of type `Item`"]),
        ("type Loop of Item\n    List of Loop of Item more", &["never holds a value of type `Item`"]),
        ("type Grow of Item\n    Item one\n    List of Grow of List of Item more", &["would never end"]),
        ("type Node\n    Box of Node inner", &["a Node cannot hold a Node directly"]),
        ("function f of Item\nreturns: Number\n    return 1", &["no input of `f` uses `Item`"]),
        ("function f of Item\ninput: Item one\nreturns: Item\n    return one + 1", &["`+` works on numbers", "can be any type"]),
        ("function f of Item\ninput: Item one\n    print name of one", &["has no fields", "can be any type"]),
        ("function f of Item\ninput: Item one\nreturns: Item\n    return 1", &["expected an Item, but this is a Number"]),
        ("function f of Item\ninput: Item one\n    List of Item l = list one\n    f with l", &["would never end"]),
        ("function f of Item\ninput: List of Item l\n    List of Item s =\n        from l\n        sort by item, a to z", &["not always a text"]),
        ("function f of item\ninput: Number n\n    print n", &["stands for any type"]),
    ];
    for (code, expected) in cases {
        let e = error(&format!("{BOXES}\n{code}\n"));
        for part in *expected {
            assert!(e.contains(part), "{code}\n{e}");
        }
    }
}

#[test]
fn any_type_together_with_the_rest() {
    let out = run("
choice Shape
    Circle
        Decimal radius
    Dot

type Slot of Item
    Number place
    optional Item value

function unique of Item
input: List of Item items, Item without
returns: List of Item
    List of Item copy = items
    remove without from copy
    List of Item result =
        from copy
        where item is not without
        distinct
    return result

function need of Item
input: List of Item items, Item wanted
returns: Item
can fail
    Item found = find in items where item is wanted
        if nothing
            fail \"not there\"
    return found

function valueOf of Item
input: Slot of Item slot, Item fallback
returns: Item
    Item value = value of slot
        if nothing
            return fallback
    return value

function keep of Item
input: Item one
returns: List of Item
    List of Item result = list one, one
    return result

function bigger of Item
input: Item a, Item b
returns: Item
    if a is more than b
        return a
    return again with b, a

function again of Item
input: Item a, Item b
returns: Item
    if a is b
        return a
    return bigger with a, b

function sortSlots of Key
input: List of Slot of Key slots, List of Pair of Key and Text pairs
returns: List of Text
    List of Text result =
        from pairs
        sort by key
        select name
    return result

type Pair of Key and Name
    Key key
    Name name

List of Number numbers = list 1, 2, 2, 3, 3
List of Number few = unique with numbers, 1
print count of few
Number two = need with numbers, 2
    if it fails
        stop
print two
Number nine = need with numbers, 9
    if it fails
        print error
        set two to 5
        Slot of Number full = new Slot with place 1, value 8
        Slot of Text none = new Slot with place 2
        print valueOf with full, 0
        print valueOf with none, \"-\"
        Shape shape = new Circle with radius 1
        check shape
            is Circle
                List of Shape twice = keep with shape
                print count of twice
            is Dot
                stop
        print bigger with 3, 4
        print bigger with 2, 1.5
        List of Pair of Text and Text pairs = list new Pair with key \"b\", name \"B\", new Pair with key \"a\", name \"A\"
        List of Text names = sortSlots with empty list, pairs
        for each Text name in names
            print name
        stop
print nine
");
    assert_eq!(out, "2\n2\nnot there\n8\n-\n2\n4\n2\nA\nB\n");
}
