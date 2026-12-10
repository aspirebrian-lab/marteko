use super::*;
use crate::question::Column;

const CHANNEL: Column = Column { name: "channel", kind: ColumnKind::Whole, optional: false };
const TEXT: Column = Column { name: "text", kind: ColumnKind::Text, optional: false };
const DONE: Column = Column { name: "done", kind: ColumnKind::Boolean, optional: false };
const RATE: Column = Column { name: "rate", kind: ColumnKind::Decimal, optional: false };
static NOTES: Table = Table { name: "notes", columns: &[CHANNEL, TEXT, DONE, RATE], indexes: &[], searched: false, start: None };
static SEARCHED: Table = Table { name: "notes", columns: &[TEXT], indexes: &[&["text"]], searched: false, start: None };

/// The same question for SQLite, Postgres and SQL Server, with plain names.
fn all(q: &Question) -> [String; 3] {
    [Sqlite, Postgres, SqlServer].map(|d| d.words(q, false).text.replace(['"', '[', ']'], ""))
}

fn test(how: Compare, field: &'static str, kind: ColumnKind) -> [String; 3] {
    let tests = Box::leak(Box::new([Test::Compare(how, Side::Field(field), Side::Given, kind)]));
    let found = all(&Question { tests, ..Question::new(What::Count, &NOTES) });
    found.map(|sql| sql.split_once(" WHERE ").unwrap().1.to_string())
}

#[test]
fn items_with_everything() {
    const Q: Question = Question {
        tests: &[
            Test::Compare(Compare::Is, Side::Field("channel"), Side::Given, ColumnKind::Whole),
            Test::Or(&Test::Is("done"), &Test::Compare(Compare::Is, Side::Field("done"), Side::Boolean(false), ColumnKind::Boolean)),
        ],
        sort: Some(("channel", true)),
        most: Most::Given,
        skip: true,
        ..Question::new(What::Items, &NOTES)
    };

    let [sqlite, postgres, sql_server] = all(&Q);

    const START: &str = "SELECT id, channel, text, done, rate FROM notes WHERE (channel = ";
    assert_eq!(sqlite, format!("{START}?1) AND ((done <> 0) OR (done = 0)) ORDER BY channel DESC, id LIMIT ?2 OFFSET ?3"));
    assert_eq!(postgres, format!("{START}$1) AND (done OR (done = false)) ORDER BY channel DESC, id LIMIT $2 OFFSET $3"));
    assert_eq!(sql_server, format!("{START}@p1) AND ((done <> 0) OR (done = 0)) ORDER BY channel DESC, id OFFSET @p3 ROWS FETCH NEXT @p2 ROWS ONLY"));
    assert_eq!(Postgres.words(&Q, false).kinds, [ColumnKind::Whole; 3]);
}

#[test]
fn texts_are_the_same_when_their_letters_are() {
    assert_eq!(
        test(Compare::Is, "text", ColumnKind::Text),
        ["(text = ?1)", "(text = $1)", "(text = @p1 COLLATE Latin1_General_100_BIN2 AND DATALENGTH(text) = DATALENGTH(@p1))"]
    );
    assert_eq!(test(Compare::LessThan, "text", ColumnKind::Text)[..2], ["(text < ?1)", "(text < $1 COLLATE C)"]);
    assert_eq!(test(Compare::Contains, "text", ColumnKind::Text)[..2], ["(instr(text, ?1) > 0)", "(strpos(text, $1) > 0)"]);

    // With an index, it looks for the hash.
    const Q: Question = Question {
        tests: &[Test::Compare(Compare::Is, Side::Given, Side::Field("text"), ColumnKind::Text)],
        ..Question::new(What::Any, &SEARCHED)
    };
    assert_eq!(
        all(&Q),
        [
            "SELECT EXISTS(SELECT 1 FROM notes WHERE (?1 = text))",
            "SELECT CASE WHEN EXISTS(SELECT 1 FROM notes WHERE (hashtextextended(text, 0) = hashtextextended($1, 0) AND text = $1)) THEN 1 ELSE 0 END",
            "SELECT CASE WHEN EXISTS(SELECT 1 FROM notes WHERE (marteko:hash:text = HASHBYTES('SHA2_256', @p1))) THEN 1 ELSE 0 END",
        ]
    );
}

#[test]
fn the_newest_of_one_kind() {
    static TABLE: Table = Table { name: "notes", columns: &[CHANNEL], indexes: &[&["channel"]], searched: false, start: None };
    const NEWEST: Question = Question {
        tests: &[Test::Compare(Compare::Is, Side::Field("channel"), Side::Given, ColumnKind::Whole)],
        sort: Some(("id", true)),
        most: Most::Given,
        ..Question::new(What::Items, &TABLE)
    };

    let newest = all(&NEWEST);
    let everything = all(&Question { most: Most::All, ..NEWEST });

    assert_eq!(newest[2], "SELECT TOP (@p2) id, channel FROM notes WITH (FORCESEEK) WHERE (channel = @p1) ORDER BY id DESC");
    assert!(!newest[1].contains("FORCESEEK") && !everything[2].contains("FORCESEEK"));
}

#[test]
fn a_decimal_that_is_not_a_number() {
    assert_eq!(
        test(Compare::IsNot, "rate", ColumnKind::Decimal),
        ["ifnull(rate <> ?1, 1)", "coalesce(rate <> $1, true)", "(CASE WHEN rate = @p1 THEN 0 ELSE 1 END = 1)"]
    );
}

#[test]
fn changes() {
    let of = |what| all(&Question::new(what, &NOTES));

    let [sqlite, postgres, sql_server] = of(What::Add);
    assert_eq!(sqlite, "INSERT INTO notes (id, channel, text, done, rate) VALUES (?1, ?2, ?3, ?4, ?5)");
    assert_eq!(postgres, "INSERT INTO notes (channel, text, done, rate) VALUES ($2, $3, $4, $5) RETURNING id");
    assert_eq!(sql_server, "INSERT INTO notes (channel, text, done, rate) OUTPUT INSERTED.id VALUES (@p2, @p3, @p4, @p5)");
    assert_eq!(of(What::Update)[0], "UPDATE notes SET channel = ?2, text = ?3, done = ?4, rate = ?5 WHERE id = ?1");
    assert_eq!(of(What::Remove)[1], "DELETE FROM notes WHERE id = $1");
    assert_eq!(name_of(&Question::new(What::Remove, &NOTES)), "DELETE notes");
}

#[test]
fn who_is_logged_in() {
    const Q: Question = Question { tests: &[Test::LoggedIn], most: Most::One, ..Question::new(What::Items, &SEARCHED) };

    assert_eq!(
        all(&Q)[0],
        "SELECT id, text FROM notes WHERE id = (SELECT user FROM marteko:logins WHERE token = ?1 AND list = 'notes' AND until > ?2) ORDER BY id LIMIT 1"
    );
}

#[test]
fn many_at_once() {
    const TESTS: &[Test] = &[Test::Is("done"), Test::Compare(Compare::MoreThan, Side::Field("channel"), Side::Given, ColumnKind::Whole)];
    const SET: Question = Question { tests: TESTS, set: &["rate", "done"], ..Question::new(What::UpdateAll, &NOTES) };
    let [sqlite, postgres, sql_server] = all(&SET);
    assert_eq!(sqlite, "UPDATE notes SET rate = ?1, done = ?2 WHERE (done <> 0) AND (channel > ?3)");
    assert_eq!(postgres, "UPDATE notes SET rate = $1, done = $2 WHERE done AND (channel > $3)");
    assert_eq!(sql_server, "UPDATE notes SET rate = @p1, done = @p2 WHERE (done <> 0) AND (channel > @p3)");
    const SCALE: Question = Question { tests: TESTS, set: &["rate"], scale: true, ..Question::new(What::UpdateAll, &NOTES) };
    assert_eq!(all(&SCALE), [
        "UPDATE notes SET rate = rate * ?1 WHERE (done <> 0) AND (channel > ?2)",
        "UPDATE notes SET rate = rate * $1 WHERE done AND (channel > $2)",
        "UPDATE notes SET rate = rate * @p1 WHERE (done <> 0) AND (channel > @p2)",
    ]);
    const CHECK: Question = Question { what: What::Any, ..SCALE };
    assert_eq!(all(&CHECK), [
        "SELECT EXISTS(SELECT 1 FROM notes WHERE (done <> 0) AND (channel > ?1) AND (abs(rate) > 1e100 OR (abs(rate) < 1e-100 AND rate <> 0)))",
        "SELECT CASE WHEN EXISTS(SELECT 1 FROM notes WHERE done AND (channel > $1) AND (abs(rate) > 1e100 OR (abs(rate) < 1e-100 AND rate <> 0))) THEN 1 ELSE 0 END",
        "SELECT CASE WHEN EXISTS(SELECT 1 FROM notes WHERE (done <> 0) AND (channel > @p1) AND (abs(rate) > 1e100 OR (abs(rate) < 1e-100 AND rate <> 0))) THEN 1 ELSE 0 END",
    ]);
    const GONE: Question = Question { tests: TESTS, ..Question::new(What::RemoveAll, &NOTES) };
    let [sqlite, postgres, _] = all(&GONE);
    assert_eq!(sqlite, "DELETE FROM notes WHERE (done <> 0) AND (channel > ?1)");
    assert_eq!(postgres, "DELETE FROM notes WHERE done AND (channel > $1)");
    const ALL: Question = Question::new(What::RemoveAll, &NOTES);
    assert_eq!(all(&ALL)[0], "DELETE FROM notes");
}

#[test]
fn groups() {
    const Q: Question = Question { tests: &[Test::Is("done")], by: "text", sums: &["channel", "rate"], ..Question::new(What::Groups, &NOTES) };
    let [sqlite, postgres, sql_server] = all(&Q);
    assert_eq!(sqlite, "SELECT COALESCE(text, ''), COUNT(*), SUM(channel), SUM(rate) FROM notes WHERE (done <> 0) GROUP BY COALESCE(text, '') ORDER BY MIN(id)");
    assert_eq!(postgres, "SELECT COALESCE(text, ''), COUNT(*), SUM(channel)::bigint, SUM(rate) FROM notes WHERE done GROUP BY COALESCE(text, '') ORDER BY MIN(id)");
    assert_eq!(sql_server, "SELECT COALESCE(text, ''), COUNT_BIG(*), SUM(channel), SUM(rate) FROM notes WHERE (done <> 0) GROUP BY COALESCE(text, ''), DATALENGTH(COALESCE(text, '')) ORDER BY MIN(id)");
}

#[test]
fn groups_by_several_fields_with_extrema() {
    const Q: Question = Question {
        keys: &["text", "channel"],
        sums: &["rate"],
        extrema: &[("channel", Extremum::Highest), ("channel", Extremum::Lowest)],
        ..Question::new(What::Groups, &NOTES)
    };
    let [sqlite, postgres, sql_server] = all(&Q);
    assert_eq!(sqlite, "SELECT COALESCE(text, ''), COALESCE(channel, 0), COUNT(*), SUM(rate), MAX(COALESCE(channel, 0)), MIN(COALESCE(channel, 0)) FROM notes GROUP BY COALESCE(text, ''), COALESCE(channel, 0) ORDER BY MIN(id)");
    assert_eq!(postgres, "SELECT COALESCE(text, ''), COALESCE(channel, 0), COUNT(*), SUM(rate), MAX(COALESCE(channel, 0)), MIN(COALESCE(channel, 0)) FROM notes GROUP BY COALESCE(text, ''), COALESCE(channel, 0) ORDER BY MIN(id)");
    assert_eq!(sql_server, "SELECT COALESCE(text, ''), COALESCE(channel, 0), COUNT_BIG(*), SUM(rate), MAX(COALESCE(channel, 0)), MIN(COALESCE(channel, 0)) FROM notes GROUP BY COALESCE(text, ''), COALESCE(channel, 0), DATALENGTH(COALESCE(text, '')) ORDER BY MIN(id)");
}
