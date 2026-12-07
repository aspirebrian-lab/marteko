//! `log in`, `log out`, `needs:` and `Password`.

mod common;

use blast_lang::analysis::analyze;
use common::{Running, error, files, run};

const TYPES: &str = "type User\n    Id id\n    Text name\n    Password password\n    Boolean admin\n\
    type Login\n    Text name\n    Text password\n\
    type Me\n    Text name\n    Boolean admin\n\
    database ShopData\n    List of User users\n";

fn server(text: &str) -> String {
    format!("server Shop\n{TYPES}{text}")
}

fn says(said: String, part: &str) {
    assert!(said.contains(part), "{said}");
}

#[test]
fn login_rules() {
    let post = |body: &str| error(&server(&format!("answer post \"/x\"\ninput: Login sent\nuses: ShopData\n{body}")));
    says(post("    log in sent\n"), "a Login cannot log in, because it is not in the database");
    says(post("    log in name of sent\n"), "put `List of User users`");
    says(post("    log on sent\n"), "unknown word `log`");
    says(post("    log out sent\n"), "unexpected words at the end");
    let load = |body: &str| error(&server(&format!("answer load \"/x\"\nuses: ShopData\nreturns: Number\n{body}    return 1\n")));
    says(load("    log out\n"), "only `answer post` can log someone in or out");
    says(load("    for each User user in users\n        log in user\n"), "only `answer post`");
    let action = server("action Leave\n    log out\nanswer post \"/x\"\n    run Leave\n");
    says(error(&action), "`log out` belongs in `answer post`");
    says(error("log out\n"), "belongs in `answer post`");
    says(error("server Shop\nanswer post \"/x\"\n    log out\n"), "without a database");
    let two = server("answer post \"/x\"\n    log out\n").replace("users\n", "users\n    List of User staff\n");
    assert!(blast_lang::compile(&two, "app.blast").is_ok());
    let two = two.replace("answer post \"/x\"\n", "answer post \"/x\"\nneeds: User user\n");
    says(error(&two), "so who can log in?");
    // A function can still have this name.
    let own = "function log\ninput: Text text\n    print text\nlog with \"a\"\n";
    assert!(blast_lang::compile(own, "app.blast").is_ok());
}

#[test]
fn needs_rules() {
    let needs = |line: &str| error(&server(&format!("answer post \"/x/{{id}}\"\ninput: Id id\n{line}\n    print id\n")));
    says(needs("needs: User"), "a name for who is logged in");
    says(needs("needs: Usr user"), "did you mean `User`?");
    says(needs("needs: Me me"), "a Me cannot log in");
    says(needs("needs: User id"), "id");
    says(needs("needs: User user where admn"), "did you mean `admin`?");
    says(needs("needs: User user where name"), "this needs a yes/no question");
    says(needs("needs: User user\nneeds: User other"), "has a `needs:` already");
    let kept = server("Number limit = 1\nanswer post \"/x\"\nneeds: User user where id is limit\n    set limit to 2\n");
    says(error(&kept), "unknown name `limit`");
    let path = server("answer post \"/x/{user}\"\nneeds: User user\n    print 1\n");
    says(error(&path), "and not a part of the address");
    let action = server("action Buy\nneeds: User user\n    print 1\nanswer post \"/x\"\n    run Buy\n");
    says(error(&action), "`needs:` belongs to an `answer`");
}

#[test]
fn at_most_rules() {
    let with = |line: &str| error(&format!("server Shop\nanswer post \"/x\"\n{line}\n    print 1\n"));
    for wrong in ["at most: 0 per minute", "at most: -1 per minute", "at most: five per minute", "at most: 1.5 per day", "at most:"] {
        says(with(wrong), "expected a whole number of 1 or more here");
    }
    says(with("at most 5 per minute"), "`:` after the label");
    says(with("at most: 5 a minute"), "write it like `at most: 5 per minute`");
    says(with("at most: 5 per week"), "expected `second`, `minute`, `hour` or `day`");
    says(with("at most: 5 per day each"), "unexpected words at the end");
    says(with("at most: 5 per day\nat most: 1 per second"), "has an `at most:` already");
    says(error("function f\nat most: 5 per day\n    print 1\nf\n"), "`at most:` belongs to an `answer`");
}

#[test]
fn not_too_often() {
    let source = "server Shop\nanswer load \"/a\"\nat most: 2 per second\nreturns: Number\n    return 1\n\
        answer post \"/a\"\ninput: Number n\nat most: 1 per day\n    print n\nanswer load \"/b\"\nreturns: Number\n    return 2\n";
    let server = Running::start("at-most", &files(&[("app.blast", source)]));
    let me = |who: &str| server.ask_with(&format!("X-Forwarded-For: {who}\r\n"), "GET", "/a", "").0;
    assert_eq!([me("1.1.1.1"), me("1.1.1.1")], ["200 1", "200 1"]);
    // At most a tenth longer than a second, in whole seconds.
    assert!(me("1.1.1.1").starts_with("429 {\"error\":\"this is too often; wait "));
    assert_eq!(me("2.2.2.2"), "200 1");
    std::thread::sleep(std::time::Duration::from_millis(1200));
    assert_eq!(me("1.1.1.1"), "200 1");
    // Something that is not right counts too, and every answer counts on its own.
    assert!(server.ask("POST", "/a", "x").starts_with("400 "));
    assert!(server.ask("POST", "/a", "1").starts_with("429 "));
    assert_eq!([server.ask("GET", "/a", ""), server.ask("GET", "/b", "")], ["200 1", "200 2"]);
    let docs = server.ask("GET", "/openapi.json", "");
    assert!(docs.contains("\"x-blast-at-most\":\"1 per day\"") && docs.contains("\"429\""));
}

#[test]
fn password_rules() {
    let sends = |line: &str| error(&server(&format!("answer post \"/x\"\n{line}\nuses: ShopData\ncan fail\n    fail \"no\"\n")));
    says(sends("returns: User"), "a Password stays on the server, and a User has one");
    says(sends("returns: List of User"), "a Password stays on the server");
    says(sends("returns: Password"), "a Password stays on the server |");
    says(sends("input: User user"), "write `Text password` in what comes in");
    let body = |line: &str| {
        error(&server(&format!(
            "answer post \"/x\"\ninput: Login sent\nuses: ShopData\n    User user = new User with name \"a\", password \"b\", admin false\n    {line}\n"
        )))
    };
    says(body("print password of user"), "cannot be printed");
    says(body("print \"{password of user}\""), "Password");
    says(body("print password of user is password of user"), "two Passwords cannot be compared");
    says(body("print password of user is 5"), "a Password cannot be compared with a Number");
    says(body("print password of user is more than \"a\""), "you can only ask whether");
    says(body("print password of user contains \"a\""), "Password");
    says(body("print password of user starts with \"a\""), "Password");
    says(body("print password of user is empty"), "Password");
    says(body("Text text = password of user"), "expected a Text, but this is a Password");
    says(body("List of User sorted =\n        from users\n        sort by password"), "Password");
    says(error("type User\n    Password password\nprint 1\n"), "only a server keeps a Password");
    let inside = server("answer post \"/x\"\n    print 1\n")
        .replace("type Login", "type Box\n    Password password\ntype Login")
        .replace("    Boolean admin\ntype Box", "    Box box\ntype Box");
    assert!(error(&inside).contains("a Password inside something else"));
}

const ANSWERS: &str = "answer post \"/join\"\ninput: Login sent\nuses: ShopData\nreturns: Me\ncan fail\n\
    \x20   User user = new User from sent with admin false\n    if any in users where name is name of sent\n        fail \"this name is taken\"\n\
    \x20   if users has no items\n        set admin of user to true\n    add user to users\n    log in user\n    return new Me from user\n\
    answer post \"/login\"\ninput: Login sent\nuses: ShopData\nreturns: Me\ncan fail\n\
    \x20   User user = find in users where name is name of sent and password is password of sent\n        if nothing\n            fail \"this is not right\"\n\
    \x20   log in user\n    return new Me from user\n\
    answer post \"/half\"\nuses: ShopData\ncan fail\n    User user = first of users\n        if nothing\n            fail \"nobody\"\n    log in user\n    fail \"no\"\n\
    answer post \"/logout\"\n    log out\n\
    answer load \"/me\"\nneeds: User user\nreturns: Me\n    return new Me from user\n\
    answer post \"/down\"\nneeds: User user where admin and name is not \"Eve\"\nuses: ShopData\n    set admin of user to false\n    update user in users\n\
    answer post \"/gone/{id}\"\ninput: Id id\nneeds: User user\nuses: ShopData\n    for each User one in users\n        if id of one is id\n            remove one from users\n\
    event Said\n    Text text\n\
    answer post \"/say\"\ninput: Text text\nneeds: User user\n    announce new Said with text \"{name of user}: {text}\"\n\
    answer listen \"/live\"\nneeds: User user\nsends: Text\n    when announced Said news\n        send \"{name of user} hears {text of news}\"\n";

#[test]
fn someone_logs_in() {
    let list = files(&[("app.blast", &server(ANSWERS))]);
    let data = std::env::temp_dir().join(format!("blast-login-{}", std::process::id()));
    std::fs::create_dir_all(&data).unwrap();
    let exe = Running::build("login", &list);
    let server = Running::launch(&exe, &data);
    let as_ = |server: &Running, cookie: &str, method: &str, path: &str, body: &str| {
        server.ask_with(&format!("Cookie: other=1; {cookie}\r\n"), method, path, body)
    };
    let login = |name: &str, password: &str| format!("{{\"name\":{name:?},\"password\":{password:?}}}");
    let token = |cookie: &str| cookie.split(';').next().unwrap().to_string();

    let no = "401 {\"error\":\"log in first\"}";
    assert_eq!(server.ask("GET", "/me", ""), no);
    // A stranger does not hear that the input is wrong.
    assert_eq!(server.ask("POST", "/say", ""), no);
    assert_eq!(server.ask("GET", "/live", ""), no);

    let (said, cookie) = as_(&server, "", "POST", "/join", &login("Bo", "geheim"));
    assert_eq!(said, "200 {\"name\":\"Bo\",\"admin\":true}");
    let cookie = cookie.unwrap();
    assert!(cookie.starts_with("shop_login=") && cookie.ends_with("; Path=/; Max-Age=2592000; HttpOnly; SameSite=Lax"), "{cookie}");
    let bo = token(&cookie);
    assert_eq!(bo.len(), "shop_login=".len() + 64);
    assert_eq!(as_(&server, &bo, "GET", "/me", ""), ("200 {\"name\":\"Bo\",\"admin\":true}".into(), None));
    for wrong in ["shop_login=", "shop_login=x", "x=y", &bo[..bo.len() - 1], &bo.replace("shop", "other")] {
        assert_eq!(as_(&server, wrong, "GET", "/me", "").0, no, "{wrong}");
    }

    let (said, cookie) = as_(&server, "", "POST", "/join", &login("Al", "x"));
    assert_eq!(said, "200 {\"name\":\"Al\",\"admin\":false}");
    let al = token(&cookie.unwrap());
    assert_eq!(as_(&server, &al, "POST", "/down", "").0, "403 {\"error\":\"you are not allowed to do this\"}");
    assert_eq!(as_(&server, "", "POST", "/join", &login("Al", "y")), ("400 {\"error\":\"this name is taken\"}".into(), None));
    for (name, password) in [("Bo", "x"), ("Bo", ""), ("Cy", "geheim")] {
        assert_eq!(as_(&server, "", "POST", "/login", &login(name, password)), ("400 {\"error\":\"this is not right\"}".into(), None));
    }
    let elsewhere = server.ask_with("Sec-Fetch-Site: cross-site\r\n", "POST", "/login", &login("Bo", "geheim"));
    assert_eq!(elsewhere, ("403 {\"error\":\"a page on another website cannot post here\"}".into(), None));
    // Who fails after `log in` is not logged in.
    assert_eq!(as_(&server, "", "POST", "/half", ""), ("400 {\"error\":\"no\"}".into(), None));
    assert_eq!(as_(&server, "", "POST", "/logout", "").1.unwrap(), "shop_login=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax");

    let mut live = server.listen_with("/live", &format!("Cookie: {al}\r\n"));
    assert_eq!(as_(&server, &bo, "POST", "/say", "\"hi\"").0, "204 ");
    assert_eq!(live.next(), "\"Al hears Bo: hi\"");
    drop(live);

    // The database holds no password and no token.
    drop(server);
    let mut stored = Vec::new();
    for file in std::fs::read_dir(&data).unwrap() {
        stored.extend(std::fs::read(file.unwrap().path()).unwrap());
    }
    let has = |text: &str| stored.windows(text.len()).any(|w| w == text.as_bytes());
    assert!(has("pbkdf2-sha512$") && !has("geheim") && !has(&bo["shop_login=".len()..]));

    // Who was logged in still is. What is in the list now counts.
    let server = Running::launch(&exe, &data);
    assert_eq!(as_(&server, &bo, "POST", "/down", "").0, "204 ");
    assert!(as_(&server, &bo, "POST", "/down", "").0.starts_with("403 "));
    // Behind HTTPS the cookie only goes over HTTPS, and the old token is gone.
    let https = format!("X-Forwarded-Proto: https\r\nCookie: {bo}\r\n");
    let (said, cookie) = server.ask_with(&https, "POST", "/login", &login("Bo", "geheim"));
    assert_eq!(said, "200 {\"name\":\"Bo\",\"admin\":false}");
    let cookie = cookie.unwrap();
    assert!(cookie.ends_with("; SameSite=Lax; Secure"), "{cookie}");
    assert_eq!(as_(&server, &bo, "GET", "/me", "").0, no);
    let bo = token(&cookie);
    assert!(as_(&server, &bo, "GET", "/me", "").0.starts_with("200 "));
    assert_eq!(as_(&server, &bo, "POST", "/gone/2", "").0, "204 ");
    assert_eq!(as_(&server, &al, "GET", "/me", "").0, no);
    assert_eq!(as_(&server, &bo, "POST", "/logout", "").0, "204 ");
    assert_eq!(as_(&server, &bo, "GET", "/me", "").0, no);
    let docs = server.ask("GET", "/openapi.json", "");
    assert!(docs.contains("\"name\":\"shop_login\"") && docs.contains("\"security\":[{\"login\":[]}]") && docs.contains("\"401\""));
    drop(server);
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn passwords_in_tests() {
    let start = server(&format!(
        "action Change\ninput: Text name, Text old, Text new_one\nuses: ShopData\ncan fail\n\
         \x20   User user = find in users where name is name\n        if nothing\n            fail \"nobody\"\n\
         \x20   if password of user is not old\n        fail \"wrong\"\n    set password of user to new_one\n    update user in users\n{ANSWERS}"
    ))
    .replace("input: Text name, Text old", "input: Text who, Text old")
    .replace("where name is name\n", "where name is who\n");
    let tests = "test \"the old one must be right\"\nuses: ShopData\n    arrange\n        add new User with name \"Bo\", password \"a\", admin false to users\n    act\n        run Change with \"Bo\", \"b\", \"c\"\n    assert\n        it fails with \"wrong\"\n\
        test \"it changes\"\nuses: ShopData\n    arrange\n        User user = new User with name \"Bo\", password \"a\", admin false\n        add user to users\n        Password other = \"z\"\n    act\n        run Change with \"Bo\", \"a\", \"c\"\n    assert\n        any in users where password is \"c\"\n        password of user is \"a\"\n        \"z\" is other\n        password of user is not \"c\"\n";
    let (said, code) = run("passwords", &[("app.blast", &start), ("tests.blast", tests)]);
    assert_eq!((said.contains("2 tests, all good"), code), (true, 0), "{said}");
}

#[test]
fn half_typed() {
    let source = server(ANSWERS);
    let seen = analyze(files(&[("app.blast", &source)]));
    assert_eq!(seen.error, None);
    let start = source.find("answer load \"/me\"").unwrap();
    for end in start..source.find("event Said").unwrap() {
        analyze(files(&[("app.blast", &source[..end])]));
        analyze(files(&[("app.blast", &format!("{}{}", &source[..end], &source[end + 1..]))]));
    }
}
