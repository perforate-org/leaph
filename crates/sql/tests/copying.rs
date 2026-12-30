//! `COPY`: which rows go which way, how they are written, and the statements that see to them.

use leaph_gql::type_check::NoSchema;
use leaph_sql::{
    CopyColumns, CopyHeader, CopyLayout, CopyMarks, CopyQuotes, CopyStatement, CopyWay, Parsed,
    SqlError,
};

fn read(sql: &str) -> CopyStatement {
    let read = CopyStatement::of(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
    read.unwrap_or_else(|| panic!("{sql}: another statement"))
}

fn marks(sql: &str) -> CopyMarks {
    let layout = read(sql).layout().clone();
    let (CopyLayout::Text(marks) | CopyLayout::Csv(marks, _)) = layout else {
        panic!("{sql}: {layout:?}");
    };
    marks
}

fn quotes(sql: &str) -> CopyQuotes {
    let layout = read(sql).layout().clone();
    let CopyLayout::Csv(_, quotes) = layout else {
        panic!("{sql}: {layout:?}");
    };
    quotes
}

fn refused(sql: &str) -> String {
    match CopyStatement::of(sql) {
        Err(error) => error.to_string(),
        Ok(read) => panic!("{sql}: {read:?}"),
    }
}

#[test]
fn another_statement_is_none() {
    for sql in ["", "SELECT 1", "copies", "\"copy\" t FROM STDIN"] {
        assert_eq!(CopyStatement::of(sql).unwrap(), None, "{sql}");
    }
}

#[test]
fn rows_go_in_and_out() {
    for sql in [
        "COPY t FROM STDIN",
        "copy t from stdin;",
        "COPY t FROM STDOUT",
    ] {
        assert_eq!(read(sql).way(), CopyWay::In, "{sql}");
    }
    assert_eq!(read("COPY t TO STDOUT").way(), CopyWay::Out);
    assert_eq!(read("COPY t TO STDIN").way(), CopyWay::Out);
    assert_eq!(read("COPY (SELECT 1) TO STDOUT").way(), CopyWay::Out);
}

#[test]
fn the_rows_are_those_of_a_query() {
    for (sql, query) in [
        ("COPY t TO STDOUT", "SELECT * FROM t"),
        ("COPY public.\"T\" TO STDOUT", "SELECT * FROM public.\"T\""),
        (
            "COPY t (a, \"b\"\"c\") TO STDOUT",
            "SELECT \"a\", \"b\"\"c\" FROM t",
        ),
        ("COPY t(a) FROM STDIN", "SELECT \"a\" FROM t"),
        (
            "COPY ( SELECT (1) AS a, ')' AS b ) TO STDOUT",
            "SELECT (1) AS a, ')' AS b",
        ),
    ] {
        assert_eq!(read(sql).query(), query, "{sql}");
    }
}

#[test]
fn the_rows_of_a_client_are_added() {
    let columns = ["a".to_owned(), "b \"c\"".to_owned()];
    let added = |sql: &str| read(sql).insert(&columns);
    for (sql, insert) in [
        (
            "COPY t FROM STDIN",
            "INSERT INTO t (\"a\", \"b \"\"c\"\"\") OVERRIDING SYSTEM VALUE \
             SELECT * FROM unnest($1, $2) AS \"t\"(\"a\", \"b \"\"c\"\"\")",
        ),
        (
            "COPY public.t (a) FROM STDIN CSV WHERE a > 3 AND t.a < 9;",
            "INSERT INTO public.t (\"a\", \"b \"\"c\"\"\") OVERRIDING SYSTEM VALUE \
             SELECT * FROM unnest($1, $2) AS \"t\"(\"a\", \"b \"\"c\"\"\") \
             WHERE a > 3 AND t.a < 9",
        ),
    ] {
        let added = added(sql).unwrap();
        assert_eq!(added, insert, "{sql}");
        let lowered = Parsed::of(&added).and_then(|parsed| parsed.lower(&NoSchema));
        assert!(lowered.is_ok(), "{added}: {lowered:?}");
    }
    assert_eq!(added("COPY t TO STDOUT"), None);
    assert_eq!(added("COPY (SELECT 1) TO STDOUT"), None);
}

#[test]
fn text_has_its_marks() {
    let usual = marks("COPY t FROM STDIN");
    assert_eq!((usual.delimiter, usual.null.as_str()), (b'\t', "\\N"));
    assert_eq!(usual.header, CopyHeader::Absent);
    assert!(matches!(
        read("COPY t FROM STDIN (FORMAT text)").layout(),
        CopyLayout::Text(_)
    ));
    for sql in [
        "COPY t FROM STDIN (DELIMITER '|', NULL '', HEADER)",
        "COPY t FROM STDIN WITH (NULL '', HEADER true, DELIMITER '|')",
        "COPY t FROM STDIN WITH DELIMITER AS '|' NULL AS '' HEADER",
        "COPY t FROM STDIN USING DELIMITERS '|' WITH NULL '' HEADER",
        "COPY t FROM STDIN DELIMITERS '|' NULL '' HEADER",
        "COPY t FROM STDIN (FREEZE, ENCODING 'UTF-8', FORMAT 'text', NULL '', HEADER on, DELIMITER '|')",
        "COPY t FROM STDIN FREEZE ENCODING 'utf8' DELIMITER '|' NULL '' HEADER",
    ] {
        let marks = marks(sql);
        assert_eq!((marks.delimiter, marks.null.as_str()), (b'|', ""), "{sql}");
        assert_eq!(marks.header, CopyHeader::Present, "{sql}");
    }
    let matching = marks("COPY t FROM STDIN (HEADER match)");
    assert_eq!(matching.header, CopyHeader::Matching);
    for no in ["false", "off", "0", "'FALSE'"] {
        let marks = marks(&format!("COPY t TO STDOUT (HEADER {no})"));
        assert_eq!(marks.header, CopyHeader::Absent, "{no}");
    }
}

#[test]
fn csv_has_quotes_too() {
    let usual = marks("COPY t FROM STDIN (FORMAT csv)");
    assert_eq!((usual.delimiter, usual.null.as_str()), (b',', ""));
    let usual = quotes("COPY t FROM STDIN CSV");
    assert_eq!((usual.quote, usual.escape), (b'"', b'"'));
    assert_eq!(usual.always, CopyColumns::None);
    let quoted = quotes("COPY t TO STDOUT (FORMAT csv, QUOTE '''')");
    assert_eq!((quoted.quote, quoted.escape), (b'\'', b'\''));
    let these = || CopyColumns::These(vec!["a".to_owned(), "B".to_owned()]);
    for sql in [
        "COPY t TO STDOUT (FORMAT csv, ESCAPE '\\', FORCE_QUOTE (a, \"B\"))",
        "COPY t TO STDOUT CSV ESCAPE AS '\\' FORCE QUOTE a, \"B\"",
    ] {
        let quotes = quotes(sql);
        assert_eq!((quotes.quote, quotes.escape), (b'"', b'\\'), "{sql}");
        assert_eq!(quotes.always, these(), "{sql}");
    }
    for sql in [
        "COPY t FROM STDIN (FORMAT csv, FORCE_NOT_NULL (a, \"B\"), FORCE_NULL *)",
        "COPY t FROM STDIN CSV FORCE NOT NULL a, \"B\" FORCE NULL *",
    ] {
        let quotes = quotes(sql);
        assert_eq!(quotes.never_null, these(), "{sql}");
        assert_eq!(quotes.null_too, CopyColumns::All, "{sql}");
    }
    assert_eq!(
        quotes("COPY t TO STDOUT (FORMAT csv, FORCE_QUOTE *)").always,
        CopyColumns::All
    );
}

#[test]
fn binary_has_no_marks() {
    for sql in [
        "COPY t FROM STDIN (FORMAT binary)",
        "COPY t FROM STDIN BINARY",
        "COPY t FROM STDIN WITH BINARY",
        "COPY BINARY t FROM STDIN",
        "COPY (SELECT 1) TO STDOUT (FORMAT 'binary')",
    ] {
        assert_eq!(read(sql).layout(), &CopyLayout::Binary, "{sql}");
    }
    // It may be a table's name all the same.
    assert_eq!(
        read("COPY binary TO STDOUT").query(),
        "SELECT * FROM binary"
    );
    let into = read("COPY binary FROM STDIN");
    assert_eq!(into.query(), "SELECT * FROM binary");
}

/// Options that do not go together, and what is said of them.
const WRONG: &[(&str, &str)] = &[
    (
        "FROM STDIN (FORMAT csv, FORMAT csv)",
        "conflicting or redundant options",
    ),
    (
        "FROM STDIN (HEADER, HEADER off)",
        "conflicting or redundant options",
    ),
    ("FROM STDIN CSV BINARY", "conflicting or redundant options"),
    (
        "FROM STDIN (FORMAT xml)",
        "COPY format \"xml\" not recognized",
    ),
    ("FROM STDIN (speed 3)", "option \"speed\" not recognized"),
    (
        "FROM STDIN (HEADER perhaps)",
        "header requires a Boolean value",
    ),
    (
        "FROM STDIN (ENCODING 'latin1')",
        "encoding \"latin1\" is not supported: every text is UTF8",
    ),
    (
        "FROM STDIN (FORMAT binary, DELIMITER ',')",
        "cannot specify DELIMITER in BINARY mode",
    ),
    (
        "FROM STDIN (FORMAT binary, NULL '')",
        "cannot specify NULL in BINARY mode",
    ),
    (
        "FROM STDIN (FORMAT binary, HEADER)",
        "cannot specify HEADER in BINARY mode",
    ),
    ("FROM STDIN (QUOTE '''')", "COPY QUOTE requires CSV mode"),
    (
        "FROM STDIN (FORMAT binary, ESCAPE '''')",
        "COPY ESCAPE requires CSV mode",
    ),
    (
        "TO STDOUT (FORCE_QUOTE *)",
        "COPY FORCE_QUOTE requires CSV mode",
    ),
    (
        "FROM STDIN (FORMAT csv, FORCE_QUOTE *)",
        "COPY FORCE_QUOTE cannot be used with COPY FROM",
    ),
    (
        "TO STDOUT (FORMAT csv, FORCE_NOT_NULL *)",
        "COPY FORCE_NOT_NULL cannot be used with COPY TO",
    ),
    (
        "TO STDOUT (FORMAT csv, FORCE_NULL *)",
        "COPY FORCE_NULL cannot be used with COPY TO",
    ),
    (
        "TO STDOUT (HEADER match)",
        "cannot use \"match\" with HEADER in COPY TO",
    ),
    (
        "FROM STDIN (DELIMITER 'ab')",
        "COPY delimiter must be a single one-byte character",
    ),
    (
        "FROM STDIN (DELIMITER 'é')",
        "COPY delimiter must be a single one-byte character",
    ),
    (
        "FROM STDIN CSV QUOTE ''",
        "COPY quote must be a single one-byte character",
    ),
    (
        "FROM STDIN CSV ESCAPE 'ab'",
        "COPY escape must be a single one-byte character",
    ),
    (
        "FROM STDIN (DELIMITER E'\\n')",
        "COPY delimiter cannot be newline or carriage return",
    ),
    (
        "FROM STDIN (DELIMITER E'\\r')",
        "COPY delimiter cannot be newline or carriage return",
    ),
    (
        "FROM STDIN (NULL E'a\\n')",
        "COPY null representation cannot use newline or carriage return",
    ),
    (
        "FROM STDIN (NULL E'\\r')",
        "COPY null representation cannot use newline or carriage return",
    ),
    (
        "FROM STDIN (DELIMITER 'a')",
        "COPY delimiter cannot be \"a\"",
    ),
    (
        "FROM STDIN (DELIMITER '.')",
        "COPY delimiter cannot be \".\"",
    ),
    (
        "FROM STDIN (DELIMITER '\\')",
        "COPY delimiter cannot be \"\\\"",
    ),
    (
        "FROM STDIN (NULL 'a|', DELIMITER '|')",
        "COPY delimiter character must not appear in the NULL specification",
    ),
    (
        "FROM STDIN CSV DELIMITER '\"'",
        "COPY delimiter and quote must be different",
    ),
    (
        "FROM STDIN CSV NULL '\"\"'",
        "CSV quote character must not appear in the NULL specification",
    ),
    (
        "FROM '/etc/passwd'",
        "COPY reads and writes no files of the server: use STDIN or STDOUT",
    ),
    (
        "TO PROGRAM 'gzip'",
        "COPY reads and writes no files of the server: use STDIN or STDOUT",
    ),
];

#[test]
fn options_that_do_not_go_together_are_refused() {
    for (options, said) in WRONG {
        assert_eq!(refused(&format!("COPY t {options}")), *said, "{options}");
    }
    // A letter parts values that are quoted if they have it.
    assert_eq!(marks("COPY t FROM STDIN CSV DELIMITER 'a'").delimiter, b'a');
}

#[test]
fn what_is_no_copy_is_refused() {
    for sql in [
        "COPY",
        "COPY t",
        "COPY t FROM",
        "COPY t () FROM STDIN",
        "COPY t (a FROM STDIN",
        "COPY (SELECT 1 TO STDOUT",
        "COPY (SELECT 1) FROM STDIN",
        "COPY t FROM STDIN (FORMAT)",
        "COPY t FROM STDIN (FORMAT csv",
        "COPY t FROM STDIN CSV FORCE QUOTES a",
        "COPY t FROM STDIN (FORMAT csv, FORCE_NULL a)",
        "COPY t FROM STDIN WHERE",
        "COPY t TO STDOUT; SELECT 1",
    ] {
        let read = CopyStatement::of(sql);
        assert!(
            matches!(read, Err(SqlError::Syntax { .. })),
            "{sql}: {read:?}"
        );
    }
    for sql in [
        "COPY t TO STDOUT WHERE a > 3",
        "COPY t FROM STDIN (DEFAULT 'x')",
        "COPY t FROM STDIN (ON_ERROR ignore)",
        "COPY t FROM STDIN (3)",
    ] {
        let read = CopyStatement::of(sql);
        assert!(
            matches!(
                read,
                Err(SqlError::Unsupported { .. } | SqlError::Syntax { .. })
            ),
            "{sql}: {read:?}"
        );
    }
}

#[test]
fn a_row_of_its_own_tells_the_types_of_the_values() {
    let columns = ["a".to_owned(), "B".to_owned()];
    let one = |sql: &str| {
        CopyStatement::of(sql)
            .unwrap()
            .unwrap()
            .insert_one(&columns)
    };
    assert_eq!(
        one("COPY s.t (a, \"B\") FROM STDIN WHERE a > 3").as_deref(),
        Some("INSERT INTO s.t (\"a\", \"B\") OVERRIDING SYSTEM VALUE VALUES ($1, $2)"),
        "whatever is left out",
    );
    assert_eq!(one("COPY t TO STDOUT"), None);
    assert_eq!(one("COPY (SELECT 1 AS a, 2 AS \"B\") TO STDOUT"), None);
}

#[test]
fn the_table_is_known_by_its_name() {
    let table = |sql: &str| {
        let copy = CopyStatement::of(sql).unwrap().unwrap();
        copy.table().map(str::to_owned)
    };
    assert_eq!(table("COPY \"T\" FROM STDIN").as_deref(), Some("T"));
    assert_eq!(table("COPY s.t TO STDOUT").as_deref(), Some("t"));
    assert_eq!(table("COPY (TABLE t) TO STDOUT"), None);
}

#[test]
fn a_host_says_which_columns_are_all_of_a_table() {
    let of = |sql: &str| {
        let copy = CopyStatement::of(sql).unwrap().unwrap();
        copy.of_columns(vec!["a".to_owned(), "B".to_owned()])
            .query()
    };
    assert_eq!(of("COPY s.t TO STDOUT"), "SELECT \"a\", \"B\" FROM s.t");
    assert_eq!(of("COPY t FROM STDIN"), "SELECT \"a\", \"B\" FROM t");
    assert_eq!(of("COPY t (c) TO STDOUT"), "SELECT \"c\" FROM t");
    assert_eq!(of("COPY (TABLE t) TO STDOUT"), "TABLE t");
}
