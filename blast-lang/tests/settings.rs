//! `app.settings`, `app.local.settings` and the type `Secret`.

mod common;

use blast_lang::analysis::analyze;
use common::{Running, error_in, files, run};
use std::process::Command;

const APP: &str = "server Shop\nanswer load \"/x\"\nuses: Mail mail\nreturns: Text\n    return url of mail\n";

const SETTINGS: &str = "environments: dev, tst, prd

secrets
    prd = azure \"https://my-vault.vault.azure.net/\"

// How to send mail
settings Mail
    Text url
        dev = \"http://localhost:2525\"
        tst = secret \"mail-url\"
        prd = \"https://api.mail.com\"
    Secret key = secret \"mail-key\"
    Number tries = 3
        prd = -5
    Decimal pause = 1
    Boolean on = true
";

/// The error for this `app.settings`.
fn wrong(settings: &str) -> String {
    error_in(&[("app.blast", APP), ("app.settings", settings)])
}

/// The error for lines below `settings Mail`, with two environments.
fn line(lines: &str) -> String {
    wrong(&format!("environments: dev, prd\nsettings Mail\n    Text url = \"a\"\n{lines}"))
}

#[track_caller]
fn says(said: String, part: &str) {
    assert!(said.contains(part), "{said}");
}

#[test]
fn every_environment_is_in_the_program() {
    let list = files(&[("app.blast", APP), ("app.settings", SETTINGS)]);
    let compiled = blast_lang::compile_app(&list).unwrap();
    for part in [
        r#"new(&["dev", "tst", "prd"], &[None, None, Some("https://my-vault.vault.azure.net")])"#,
        r#""url", &[::blast_server::Setting::Is("http://localhost:2525"), ::blast_server::Setting::Secret("mail-url"), ::blast_server::Setting::Is("https://api.mail.com")]"#,
        r#""tries", &[::blast_server::Setting::Is("3"), ::blast_server::Setting::Is("3"), ::blast_server::Setting::Is("-5")]"#,
    ] {
        assert!(compiled.rust.contains(part), "{part}\n{}", compiled.rust);
    }
    assert!(compiled.secrets);
    assert_eq!(compiled.environment.as_deref(), Some("dev"));
    // Without environments, everything is the same everywhere.
    let one = files(&[("app.blast", APP), ("app.settings", "settings Mail\n    Text url = \"a\"\n")]);
    let compiled = blast_lang::compile_app(&one).unwrap();
    assert!(!compiled.secrets && compiled.environment.is_none());
}

#[test]
fn rules_of_the_file() {
    says(line("    Text other\n        dev = \"a\"\n"), "`other` has no value for prd");
    says(line("    Secret key\n"), "`key` has no value for prd");
    says(wrong("settings Mail\n    Text url\n"), "`url` has no value | write `Text url = \"...\"`");
    says(line("        prod = \"b\"\n"), "there is no environment `prod` | did you mean `prd`?");
    says(line("        prd = \"b\"\n        prd = \"c\"\n"), "`prd` has a value already");
    says(line("        prd \"b\"\n"), "expected `=` here");
    says(line("        dev = \"b\"\n            prd = \"c\"\n"), "this line is indented too far");
    says(line("    Number size = \"5\"\n"), "this is not a Number");
    says(line("    Number size = 5.5\n"), "this is not a Number");
    says(line("    Boolean on = yes\n"), "this is not a Boolean");
    says(line("    Text other = 5\n"), "this is not a Text");
    says(line("    Text other = \"a {b}\"\n"), "nothing can be filled in");
    says(line("    Text other =\n"), "expected a value here");
    says(line("    Text url = \"b\"\n"), "Mail has a setting `url` already");
    says(line("    Id other = 5\n"), "Id is not a type for a setting");
    says(line("    other = 5\n"), "this setting has no type | write `Text other = ...`");
    says(line("    Secret key = \"hunter2\"\n"), "a Secret is never in this file");
    says(line("    Secret key = secret \"mail_key\"\n"), "this cannot be the name of a secret");
    says(line("    Secret key = secret mail\n"), "expected a text in quotes");
    says(wrong("settings Mail\n    Text url = \"a\"\n        prd = \"b\"\n"), "there is no environment `prd` | name them on the first line");
    says(wrong("settings Mail\n"), "settings Mail is empty");
    says(wrong("settings mail\n    Text url = \"a\"\n"), "expected a name with a capital letter");
    says(wrong("setings Mail\n    Text url = \"a\"\n"), "did you mean `settings`?");
    says(wrong("Mail\n"), "this has no meaning in a settings file");
    says(wrong("environments: dev, DEV\n"), "`DEV` is here twice");
    says(wrong("environments dev\n"), "expected `:` here");
    says(wrong("settings Mail\n    Text url = \"a\"\nenvironments: dev\n"), "this must be the first line");
    says(wrong("secrets\n"), "this says nothing about where the secrets are");
    says(wrong("secrets = aws \"x\"\n"), "from Azure only, for now");
    for address in ["http://a.vault.azure.net", "my-vault", "https://a.b/secrets", "https://me@a.b"] {
        says(wrong(&format!("secrets = azure \"{address}\"\n")), "this is not the address of a Key Vault");
    }
    let twice = "settings Mail\n    Text url = \"a\"\n".repeat(2);
    says(wrong(&twice), "the type `Mail` exists already");
}

#[test]
fn other_files() {
    let good = "settings Mail\n    Text url = \"a\"\n    Number tries = 1\n";
    let local = |text: &str| {
        error_in(&[("app.blast", APP), ("app.settings", good), ("app.local.settings", text)])
    };
    says(local("Mial\n    url = \"b\"\n"), "did you mean `Mail`?");
    says(local("Mail\n    ulr = \"b\"\n"), "did you mean `url`?");
    says(local("Mail\n    tries = \"b\"\n"), "this is not a Number");
    says(local("Mail\n    Text url = \"b\"\n"), "the type is known already");
    says(local("Mail\n    url = secret \"b\"\n"), "this file has the secret itself");
    says(local("Mail\n    url = \"b\"\n    url = \"c\"\n"), "`url` is here twice");

    let prd = [("app.blast", APP), ("app.prd.settings", good)];
    says(error_in(&prd), "every environment goes in app.settings");
    let hello = [("app.blast", "print 1\n"), ("app.settings", good)];
    says(error_in(&hello), "only a server has settings");
    let page = [("app.blast", "page Home\nshow\n    text \"a\"\n"), ("app.settings", good)];
    says(error_in(&page), "everyone can read what a page has");
    let none = [("app.blast", "server Shop\nanswer load \"/x\"\nreturns: Number\n    return 1\n"), ("app.local.settings", "Mail\n    url = \"b\"\n")];
    says(error_in(&none), "there is no app.settings yet");
    says(error_in(&[("app.blast", "server Shop\nsettings Mail\n    Text url = \"a\"\n")]), "settings have their own file");
}

#[test]
fn using_settings() {
    let with = |code: &str| error_in(&[("app.blast", code), ("app.settings", SETTINGS)]);
    let answer = |uses: &str, returns: &str, code: &str| {
        with(&format!("server Shop\nanswer load \"/x\"\n{uses}returns: {returns}\n    {code}\n"))
    };
    says(answer("uses: Mail\n", "Number", "return 1"), "these settings have no name yet | write `uses: Mail mail`");
    says(answer("uses: Mail mail\n", "Number", "set tries of mail to 2\n    return 1"), "settings stay the same while the server runs");
    says(answer("uses: Mail mail\n", "Text", "return \"{key of mail}\""), "Secret cannot be put in a text");
    says(answer("uses: Mail mail\n", "Number", "print key of mail\n    return 1"), "Secret cannot be printed");
    says(answer("uses: Mail mail\n", "Text", "return key of mail"), "expected a Text, but this is a Secret");
    says(answer("uses: Mail mail\n", "Secret", "return key of mail"), "a Secret stays on the server");
    says(answer("uses: Mail mail\n", "Mail", "return mail"), "a Secret stays on the server, and a Mail has one");
    says(answer("uses: Mail mail\n", "Boolean", "return key of mail is key of mail"), "two Secrets cannot be compared");
    says(answer("uses: Mail mail, Mail mail\n", "Number", "return 1"), "`mail` exists already");
    says(answer("input: Text mail\nuses: Mail mail\n", "Number", "return 1"), "`mail` is the name of settings here already");
    let stored = "server Shop\ntype Key\n    Id id\n    Secret key\ndatabase Data\n    List of Key keys\nanswer load \"/x\"\nreturns: Number\n    return 1\n";
    says(with(stored), "cannot be stored yet, because it holds a Secret");
}

const CODE: &str = "server Shop
one for everyone: Mailer
answer load \"/mail\"
uses: Mailer mailer
returns: Text
    return in mailer about
answer load \"/fits\"
input: Text key
uses: Mail mail
returns: Boolean
    return key of mail is key
answer load \"/big\"
uses: Mail mail
returns: Number
    List of Number numbers = list 1, 2, 3, 4
    return count of numbers where item is at least tries of mail
";

const MAILER: &str = "class Mailer
uses: Mail mail
function about
returns: Text
    return \"{url of mail} {tries of mail} {pause of mail} {on of mail}\"
test \"a test has the values of the first environment\"
uses: Mailer mailer, Mail mail
    act
        Text about = in mailer about
    assert
        about is \"http://localhost:2525 3 1 true\"
        key of mail is \"mail-key\"
        key of mail is not \"other\"
";

#[test]
fn one_program_for_every_environment() {
    let list = files(&[
        ("app.blast", CODE),
        ("mailer.blast", MAILER),
        ("app.settings", SETTINGS),
        ("app.local.settings", "Mail\n    key = \"hunter2\"\n    tries = 4\n"),
    ]);
    let compiled = blast_lang::compile_app(&list).unwrap();
    let own = [("Mail__key", "hunter2"), ("Mail__tries", "4")].map(|(n, v)| (n.to_string(), v.to_string()));
    assert_eq!(compiled.local_settings, own);
    assert!(!compiled.rust.contains("hunter2"));

    let exe = Running::build("settings", &list);
    let data = std::env::temp_dir();
    let dev = Running::launch_with(&exe, &data, &[("BLAST_ENV", "dev"), ("Mail__key", "abc")]);
    assert_eq!(dev.ask("GET", "/mail", ""), "200 \"http://localhost:2525 3 1 true\"");
    assert_eq!(dev.ask("GET", "/fits?key=abc", ""), "200 true");
    assert_eq!(dev.ask("GET", "/fits?key=abd", ""), "200 false");
    assert_eq!(dev.ask("GET", "/big", ""), "200 2");
    let outside = [("BLAST_ENV", "prd"), ("Mail__key", "abc"), ("MAIL__PAUSE", "2.5")];
    let prd = Running::launch_with(&exe, &data, &outside);
    assert_eq!(prd.ask("GET", "/mail", ""), "200 \"https://api.mail.com -5 2.5 true\"");

    let out = Command::new(&exe).env("BLAST_ENV", "tst").env("Mail__tries", "x").output().unwrap();
    let said = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1));
    // Everything that is wrong, at once.
    for part in ["url of Mail: there is no vault for tst", "key of Mail", "what is in Mail__tries is not a Number"] {
        assert!(said.contains(part), "{said}");
    }
}

#[test]
fn in_a_test() {
    let (said, code) = run("settings", &[("app.blast", CODE), ("mailer.blast", MAILER), ("app.settings", SETTINGS)]);
    assert_eq!(code, 0, "{said}");
}

#[test]
fn names_and_half_typed() {
    let local = "Mail\n    key = \"a\"\n    tries = -4\n";
    let all = [("app.blast", APP), ("app.settings", SETTINGS), ("app.local.settings", local)];
    let seen = analyze(files(&all));
    assert_eq!(seen.error, None);
    // `url of mail` and `Mail mail`
    let url = seen.hover(0, 5, 13).unwrap();
    assert_eq!((url.code.as_str(), url.note.as_str()), ("Text url", "field of Mail"));
    assert_eq!(seen.definition(0, 5, 13).map(|p| (p.file, p.line)), Some((1, 8)));
    let mail = seen.hover(0, 3, 8).unwrap();
    assert!(mail.code.starts_with("settings Mail\n    Text url"), "{}", mail.code);
    assert_eq!(mail.comment, "How to send mail");

    for (i, (_, text)) in all.iter().enumerate().skip(1) {
        for end in 0..text.len() {
            for broken in [text[..end].to_string(), format!("{}{}", &text[..end], &text[end + 1..])] {
                let mut list = files(&all);
                list[i].1 = broken;
                let error = blast_lang::compile_files(&list).err();
                assert_eq!(analyze(list).error, error);
            }
        }
    }
}
