//! `DO`: the statements of a block, and what is done where one fails.

use leaph_sql::{Block, Construct, Level, Session, SqlError, Step};

fn read(body: &str) -> Block {
    match Session::of(&format!("DO $do$ {body} $do$")) {
        Ok(Some(Session::Do(block))) => block,
        other => panic!("{body}: {other:?}"),
    }
}

fn refused(body: &str) -> SqlError {
    match Session::of(&format!("DO $do$ {body} $do$")) {
        Err(error) => error,
        Ok(read) => panic!("{body}: {read:?}"),
    }
}

fn run(sql: &str) -> Step {
    Step::Run(sql.to_owned())
}

#[test]
fn a_type_is_made_unless_it_is_there() {
    let block = read(
        "BEGIN
           CREATE TYPE \"role\" AS ENUM ('a;b', 'c'); -- one
         EXCEPTION
           WHEN duplicate_object THEN null;
         END",
    );
    assert_eq!(
        block.steps(),
        [run("CREATE TYPE \"role\" AS ENUM ('a;b', 'c')")]
    );
    let [handler] = block.handlers() else {
        panic!("one handler: {block:?}");
    };
    assert!(handler.steps().is_empty());
    assert!(handler.is_for("42710"));
    assert!(!handler.is_for("42P07"));
}

#[test]
fn the_language_may_be_said_on_either_side() {
    for sql in [
        "DO LANGUAGE plpgsql 'BEGIN NULL; END'",
        "do 'begin end;' language 'plpgsql'",
        "DO $$BEGIN END$$ LANGUAGE \"plpgsql\";",
    ] {
        let read = Session::of(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
        let Some(Session::Do(block)) = read else {
            panic!("{sql}: {read:?}");
        };
        assert!(block.steps().is_empty(), "{sql}");
        assert!(block.handlers().is_empty(), "{sql}");
    }
    let other = Session::of("DO LANGUAGE plpython3u 'pass'");
    assert!(matches!(other, Ok(None)));
    assert!(Session::of("DO BEGIN END").is_err());
}

#[test]
fn steps_are_done_where_something_holds() {
    let block = read(
        "BEGIN
           IF NOT EXISTS (SELECT 1 FROM t WHERE CASE WHEN a THEN b ELSE c END) THEN
             CREATE TABLE a (b int);
             INSERT INTO a VALUES (1);
           ELSIF CASE WHEN 1 = 1 THEN true END THEN
             PERFORM f(1), 2;
           ELSEIF x[1] THEN
           ELSE
             EXECUTE 'DROP TABLE ' || quote_ident('a');
             BEGIN
               DELETE FROM a;
             END;
           END IF;
         END",
    );
    let arms = vec![
        (
            "SELECT (NOT EXISTS (SELECT 1 FROM t WHERE CASE WHEN a THEN b ELSE c END))".to_owned(),
            vec![
                run("CREATE TABLE a (b int)"),
                run("INSERT INTO a VALUES (1)"),
            ],
        ),
        (
            "SELECT (CASE WHEN 1 = 1 THEN true END)".to_owned(),
            vec![run("SELECT f(1), 2")],
        ),
        ("SELECT (x[1])".to_owned(), Vec::new()),
    ];
    let otherwise = vec![
        Step::Execute("SELECT ('DROP TABLE ' || quote_ident('a'))::text".to_owned()),
        Step::Block(read("BEGIN DELETE FROM a; END")),
    ];
    assert_eq!(block.steps(), [Step::If { arms, otherwise }]);
}

#[test]
fn something_is_said() {
    let said = |raised: &str| match read(&format!("BEGIN RAISE {raised}; END")).steps() {
        [Step::Raise(level, message)] => (*level, message.clone()),
        other => panic!("{raised}: {other:?}"),
    };
    let text = |of: &str| format!("SELECT {of}");
    assert_eq!(said("'no'"), (Level::Exception, text("'no'")));
    assert_eq!(
        said("EXCEPTION 'it''s'"),
        (Level::Exception, text("'it''s'"))
    );
    let one = |of: &str| format!("coalesce(({of})::text, '<NULL>')");
    let both = format!(
        "'' || {} || ' of ' || '%' || '' || {} || ''",
        one("f(1, 2)"),
        one("b")
    );
    assert_eq!(
        said("NOTICE '% of %%%', f(1, 2), b"),
        (Level::Notice, text(&both))
    );
    for (word, level) in [
        ("WARNING", Level::Warning),
        ("INFO", Level::Info),
        ("LOG", Level::Log),
        ("DEBUG", Level::Debug),
    ] {
        assert_eq!(said(&format!("{word} 'a'")).0, level, "{word}");
    }
    for wrong in ["NOTICE '%'", "NOTICE 'a', 1", "NOTICE '% %', 1"] {
        let error = refused(&format!("BEGIN RAISE {wrong}; END"));
        assert!(matches!(error, SqlError::Syntax { .. }), "{wrong}: {error}");
    }
}

#[test]
fn a_handler_is_for_what_it_names() {
    let block = read(
        "BEGIN NULL;
         EXCEPTION
           WHEN unique_violation OR SQLSTATE '22012' THEN RAISE NOTICE 'one';
           WHEN data_exception THEN NULL;
           WHEN OTHERS THEN RAISE NOTICE 'others';
         END",
    );
    let first = |state: &str| {
        let mut handlers = block.handlers().iter();
        handlers.position(|handler| handler.is_for(state))
    };
    assert_eq!(first("23505"), Some(0));
    assert_eq!(first("22012"), Some(0));
    assert_eq!(first("22P02"), Some(1), "all of the class");
    assert_eq!(first("23503"), Some(2));
    assert_eq!(first("57014"), None, "to be told to stop");
    assert_eq!(first("P0004"), None);
    let steps: Vec<_> = block
        .handlers()
        .iter()
        .map(|one| one.steps().len())
        .collect();
    assert_eq!(steps, [1, 0, 1]);
    let unknown = refused("BEGIN NULL; EXCEPTION WHEN nothing_such THEN NULL; END");
    assert!(matches!(unknown, SqlError::NoCondition(name) if name == "nothing_such"));
}

#[test]
fn what_has_variables_is_no_statement_of_a_session() {
    for body in [
        "DECLARE a int; BEGIN NULL; END",
        "BEGIN FOR a IN SELECT 1 LOOP NULL; END LOOP; END",
        "BEGIN RETURN; END",
        "BEGIN EXECUTE 'a' USING 1; END",
        "BEGIN EXECUTE 'a' INTO b; END",
        "BEGIN RAISE; END",
        "BEGIN RAISE 'a' USING ERRCODE = '22012'; END",
    ] {
        // It is a statement like any other, which `tests/routines/procedures.rs` reads.
        let read = Session::of(&format!("DO $do$ {body} $do$"));
        assert!(matches!(read, Ok(None)), "{body}: {read:?}");
    }
    for body in [
        "",
        "BEGIN",
        "BEGIN NULL END",
        "BEGIN ; END",
        "BEGIN IF THEN NULL; END IF; END",
        "BEGIN IF true THEN NULL; END; END",
        "BEGIN IF true NULL; END IF; END",
        "BEGIN NULL; EXCEPTION END",
        "BEGIN NULL; EXCEPTION WHEN SQLSTATE THEN NULL; END",
        "BEGIN NULL; END; NULL;",
        "BEGIN NULL;",
    ] {
        let error = refused(body);
        assert!(matches!(error, SqlError::Syntax { .. }), "{body}: {error}");
    }
    let deep = |levels: usize| {
        let body = [
            "BEGIN ".repeat(levels),
            "NULL; ".to_owned(),
            "END; ".repeat(levels),
        ]
        .concat();
        Session::of(&format!("DO '{body}'"))
    };
    assert!(deep(8).is_ok());
    assert!(matches!(deep(1000), Err(SqlError::TooDeep { .. })));
}

#[test]
fn what_postgresql_has_in_an_extension_may_be_asked_for() {
    for sql in [
        "CREATE EXTENSION \"uuid-ossp\"",
        "CREATE EXTENSION IF NOT EXISTS \"uuid-ossp\" WITH SCHEMA public CASCADE;",
        "create extension if not exists \"uuid-ossp\" schema x",
    ] {
        let name = "uuid-ossp".to_owned();
        let read = Session::of(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
        assert_eq!(read, Some(Session::Extend(name)), "{sql}");
    }
    let of_a_version = Session::of("CREATE EXTENSION a VERSION '1'");
    let is_refused = matches!(
        of_a_version,
        Err(SqlError::Unsupported {
            construct: Construct::Clause,
            ..
        })
    );
    assert!(is_refused, "{of_a_version:?}");
    let table = Session::of("CREATE TABLE extension (a int)");
    assert_eq!(table.expect("a table"), None);
}
