//! `UPDATE`, `DELETE` and `INSERT` whose values and rows come of other tables.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, Keyword, ObjectName, Overriding, Statement, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::plan::PlanOp;
use leaph_gql_planner::{build_statement_plan_with_schema, explain_plan};
use leaph_sql::SqlError;

/// `person(id, name, age, city)`, by default 18, and `city(name, size)`, each keyed by its first
/// column, and the edges `lives_in(since)` from one to the other, by default 2000.
struct Towns;

impl PropertySchema for Towns {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let text = |name: &str| {
            let text = ValueType::String {
                min_length: None,
                max_length: None,
            };
            (name.to_owned(), text, false)
        };
        let int = |name: &str| {
            let keyword = Keyword::new("INT64");
            (name.to_owned(), ValueType::Int64 { keyword }, false)
        };
        match labels {
            [label] if label == "person" => {
                vec![int("id"), text("name"), int("age"), text("city")]
            }
            [label] if label == "city" => vec![text("name"), int("size")],
            [label] if label == "port" => vec![text("name"), int("pier"), int("berth")],
            [label] if label == "note" => {
                let tags = ValueType::List {
                    keyword: Keyword::new("LIST"),
                    element_type: Box::new(int("tag").1),
                    max_length: None,
                };
                let doc = ("doc".to_owned(), ValueType::Json, false);
                vec![int("id"), ("tags".to_owned(), tags, false), doc]
            }
            _ => Vec::new(),
        }
    }

    fn node_property_defaults(&self, labels: &[String]) -> Vec<(String, Expr)> {
        match labels {
            [label] if label == "person" => vec![("age".to_owned(), number(18))],
            [label] if label == "city" => vec![("size".to_owned(), next("sizes"))],
            [label] if label == "port" => {
                let own = |column: &str| (column.to_owned(), next(column));
                vec![own("pier"), own("berth")]
            }
            _ => Vec::new(),
        }
    }

    fn edge_property_defaults(&self, _label: &str) -> Vec<(String, Expr)> {
        vec![("since".to_owned(), number(2000))]
    }

    fn node_labels(&self) -> Vec<String> {
        ["person", "city", "port", "note"]
            .map(str::to_owned)
            .to_vec()
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["lives_in".to_owned()]
    }

    fn node_key(&self, label: &str) -> Option<String> {
        Some(if label == "person" { "id" } else { "name" }.to_owned())
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        let keyword = Keyword::new("INT64");
        vec![("since".to_owned(), ValueType::Int64 { keyword }, false)]
    }

    fn edge_endpoint_types(&self, _label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        vec![(vec!["person".to_owned()], vec!["city".to_owned()])]
    }
}

fn number(value: i64) -> Expr {
    Expr::new(ExprKind::Literal(value.into()))
}

/// The next number of `sequence`.
fn next(sequence: &str) -> Expr {
    let name = Expr::new(ExprKind::Literal(Value::Text(sequence.to_owned())));
    Expr::new(ExprKind::FunctionCall {
        name: ObjectName::simple("nextval"),
        args: vec![Expr::new(ExprKind::ListLiteral(vec![name]))],
        distinct: false,
    })
}

/// The steps of the plan of `statement`, but for where they stand in the text.
fn planned(statement: &Statement) -> String {
    let plan = build_statement_plan_with_schema(statement, None, &Towns).unwrap();
    let said = format!("{:?}", plan.ops());
    let mut parts = said.split("Span { start: ");
    let mut told = parts.next().unwrap().to_owned();
    for part in parts {
        told.push_str(part.split_once('}').unwrap().1);
    }
    // What slot of a row a name is in is kept in no order.
    let mut parts = told.split("{\"");
    let mut settled = parts.next().unwrap().to_owned();
    for part in parts {
        settled.push_str(part.split_once('}').unwrap().1);
    }
    settled
}

/// `sql` does what `gql` does.
fn same(sql: &str, gql: &str) {
    let program = leaph_gql::parser::parse(gql).unwrap();
    let wanted = program.transaction_activity.unwrap().body.unwrap().first;
    let is = planned(&leaph_sql::to_gql(sql, &Towns).unwrap());
    let wanted = planned(&wanted);
    let alike = is
        .bytes()
        .zip(wanted.bytes())
        .take_while(|(is, wanted)| is == wanted);
    let from = alike.count();
    assert!(
        is == wanted,
        "{sql}\n is: {}\n not: {}",
        &is[from..],
        &wanted[from..]
    );
}

/// What `sql` does once its rows are bound.
fn then(sql: &str) -> Vec<String> {
    let told = explain_plan(&leaph_sql::plan(sql, &Towns, None).unwrap());
    let steps = told
        .lines()
        .map(|line| line.trim_start_matches(|c: char| !c.is_alphabetic()));
    let steps = steps.skip_while(|step| !step.starts_with("Window("));
    let steps = steps.take_while(|step| !step.is_empty());
    steps.map(str::to_owned).collect()
}

/// Why `sql` is refused.
fn refused(sql: &str) -> String {
    let error: SqlError = leaph_sql::plan(sql, &Towns, None).unwrap_err();
    error.to_string()
}

#[test]
fn a_row_is_set_once_by_the_first_beside_it() {
    assert_eq!(
        then(
            "UPDATE person SET age = c.size FROM city c WHERE c.name = person.city \
             RETURNING id, c.size, age + c.size AS sum",
        ),
        [
            "Window(__f0 BY [person] ORDER [] FIRST Int64(1) BY ROW_NUMBER)",
            "Filter(__f0 = Int64(1))",
            "Let(__f0_0, __f0_1, __f0_2)",
            "SetProperties(1 item)",
            "Project(3 columns)"
        ]
    );
    assert_eq!(
        then("UPDATE person p SET age = v.n + 1 FROM (VALUES (1, 5)) v(id, n) WHERE p.id = v.id"),
        [
            "Window(__f1 BY [p] ORDER [] FIRST Int64(1) BY ROW_NUMBER)",
            "Filter(__f1 = Int64(1))",
            "Let(__f1_0)",
            "SetProperties(1 item)"
        ]
    );
}

#[test]
fn all_columns_are_those_of_the_table_first() {
    let columns = |sql: &str| {
        let lowered = leaph_sql::lower(sql, &Towns).unwrap();
        let leaph_sql::Lowered::Gql { columns, .. } = lowered else {
            panic!("{lowered:?}");
        };
        columns.join(" ")
    };
    assert_eq!(
        columns("UPDATE person p SET age = 1 FROM city c WHERE c.name = p.city RETURNING *"),
        "id name age city name size"
    );
    assert_eq!(
        columns("DELETE FROM person USING city c RETURNING c.*, id"),
        "name size id"
    );
}

#[test]
fn rows_go_once_by_those_beside_them() {
    assert_eq!(
        then(
            "DELETE FROM lives_in l USING person p, city c \
             WHERE l.src = p.id AND l.dst = c.id AND c.size < 5 RETURNING p.name, since",
        ),
        [
            "Window(__f0 BY [l] ORDER [] FIRST Int64(1) BY ROW_NUMBER)",
            "Filter(__f0 = Int64(1))",
            "Let(__f0_0, __f0_1)",
            "Let(__returned0, __returned1)",
            "DeleteEdge(l)",
            "Project(2 columns)"
        ]
    );
    same(
        "WITH old AS (SELECT size FROM city WHERE size > 9) \
         DELETE FROM lives_in USING old WHERE since = old.size",
        "CALL { MATCH (__src_lives_in)-[lives_in:lives_in]->(__dst_lives_in) \
         CALL { MATCH (__t0_city:city) WHERE __t0_city.size > 9 \
         RETURN __t0_city.size AS __d0_0 } \
         FILTER WHERE lives_in.since = __d0_0 \
         RETURN lives_in AS lives_in GROUP BY lives_in } DELETE lives_in",
    );
}

#[test]
fn subqueries_say_which_rows_are_changed() {
    same(
        "DELETE FROM lives_in WHERE dst IN (SELECT name FROM city WHERE size = 0)",
        "MATCH (__src_lives_in)-[lives_in:lives_in]->(__dst_lives_in) \
         CALL { MATCH (__t0_city:city) WHERE __t0_city.size = 0 \
         AND __t0_city.name = __dst_lives_in.name LIMIT 1 RETURN count(*) AS __q0 } \
         FILTER WHERE __q0 > 0 DELETE lives_in",
    );
    same(
        "UPDATE person SET age = (SELECT max(size) FROM city) WHERE id = 1 RETURNING age",
        "MATCH (person:person) WHERE person.id = 1 \
         OPTIONAL CALL { MATCH (__t0_city:city) RETURN max(__t0_city.size) AS __q0_0 } \
         SET person.age = numeric_nearest(__q0_0) RETURN person.age AS age",
    );
    same(
        "INSERT INTO city VALUES ('Oslo', (SELECT count(*) FROM person))",
        "OPTIONAL CALL { MATCH (__t0_person:person) RETURN count(*) AS __q0_0 } \
         INSERT (:city {name: 'Oslo', size: numeric_nearest(__q0_0)})",
    );
}

#[test]
fn a_part_of_a_column_is_set() {
    for (set, value) in [
        ("tags[1] = 5", "tags = array_assigned(note.tags, 1, 5)"),
        (
            "tags[id] = '5'",
            "tags = array_assigned(note.tags, note.id, CAST('5' AS INT64))",
        ),
        (
            "tags[1] = 5, tags[2] = 6",
            "tags = array_assigned(array_assigned(note.tags, 1, 5), 2, 6)",
        ),
        (
            "tags[1:2] = tags",
            "tags = array_range_assigned(note.tags, 1, 2, note.tags)",
        ),
        (
            "tags[:] = NULL",
            "tags = array_range_assigned(note.tags, 1, 2147483647, NULL)",
        ),
        (
            "doc['a'][0] = to_jsonb(id)",
            "doc = jsonb_assigned(note.doc, to_jsonb(note.id), 'a', 0)",
        ),
        (
            "doc['a'] = '5'",
            "doc = jsonb_assigned(note.doc, CAST('5' AS JSON), 'a')",
        ),
    ] {
        same(
            &format!("UPDATE note SET {set}"),
            &format!("MATCH (note:note) SET note.{value}"),
        );
    }
    let refused = |set: &str| {
        let sql = format!("UPDATE note SET {set}");
        leaph_sql::to_gql(&sql, &Towns).expect_err(set)
    };
    for set in [
        "tags[1][1] = 5",
        "tags[1] = DEFAULT",
        "id[1] = 5",
        "doc['a'] = 5",
        "doc['a'] = id",
        "doc[1.5] = '5'",
        "doc['a'][1:2] = '5'",
    ] {
        let error = refused(set);
        assert!(
            matches!(error, SqlError::Unsupported { .. }),
            "{set}: {error}"
        );
    }
    let twice = refused("tags[1] = 5, tags = NULL");
    assert!(matches!(twice, SqlError::AssignedTwice(column) if column == "tags"));
}

#[cfg(feature = "cypher")]
#[test]
fn a_row_that_may_be_there_is_looked_for_before_it_changes() {
    let insert = "INSERT INTO city VALUES ('Oslo', '1') ON CONFLICT (name) DO UPDATE";
    let returned = format!("{insert} SET size = excluded.size + 1 RETURNING old.size AS was, size");
    let found = planned(&leaph_sql::to_gql(&returned, &Towns).unwrap());
    let wanted = "OPTIONAL MATCH (__there:city) WHERE __there.name = 'Oslo' \
                  LET __was_1 = __there.size RETURN __was_1 AS was";
    let program = leaph_gql::parser::parse(wanted).unwrap();
    let wanted = planned(&program.transaction_activity.unwrap().body.unwrap().first);
    let (looked_for, _) = wanted.rsplit_once(", Project").unwrap();
    assert!(found.starts_with(looked_for), "{found}");
    assert!(found.contains(r#"Variable("__was_1") }, alias: Some("was")"#));
}

#[test]
fn a_row_is_given_back_as_it_was_and_as_it_is() {
    same(
        "UPDATE person SET age = 1 RETURNING old.age AS was, new.age, age AS own",
        "MATCH (person:person) LET __was_2 = person.age SET person.age = 1 \
         RETURN __was_2 AS was, person.age AS age, person.age AS own",
    );
    same(
        "UPDATE person SET age = 1 RETURNING WITH (OLD AS o, NEW AS n) o.age, n.age AS now",
        "MATCH (person:person) LET __was_2 = person.age SET person.age = 1 \
         RETURN __was_2 AS age, person.age AS now",
    );
    same(
        "INSERT INTO city VALUES ('Oslo', 1) RETURNING old.size AS was, new.size",
        "INSERT (city:city {name: 'Oslo', size: 1}) RETURN NULL AS was, city.size AS size",
    );
    // What is not read is not kept.
    same(
        "UPDATE person SET age = 1 RETURNING new.age",
        "MATCH (person:person) SET person.age = 1 RETURN person.age AS age",
    );
    // A table is meant before a side.
    same(
        "UPDATE person AS old SET age = 1 RETURNING old.age",
        "MATCH (old:person) SET old.age = 1 RETURN old.age AS age",
    );
    let refused = |sql: &str| leaph_sql::to_gql(sql, &Towns).unwrap_err();
    for (with, twice) in [("OLD AS person", "person"), ("OLD AS o, NEW AS o", "o")] {
        let sql = format!("UPDATE person SET age = 1 RETURNING WITH ({with}) age");
        let error = refused(&sql);
        assert!(matches!(error, SqlError::DuplicateTable(name) if name == twice));
    }
    for with in ["OLD AS o, OLD AS p", "age AS o", "OLD o", ""] {
        let sql = format!("UPDATE person SET age = 1 RETURNING WITH ({with}) age");
        assert!(matches!(refused(&sql), SqlError::Syntax { .. }), "{with}");
    }
    let renamed = "UPDATE person SET age = 1 RETURNING WITH (OLD AS o) old.age";
    assert!(matches!(refused(renamed), SqlError::NoTable { name, .. } if name == "old"));
}

#[test]
fn several_columns_are_set_by_one_row() {
    let by_two = "MATCH (person:person) LET __set_name = 'Ann', __set_age = CAST(person.age + 1 AS INT64) \
                  SET person.name = __set_name, person.age = __set_age";
    same("UPDATE person SET (name, age) = ('Ann', age + 1)", by_two);
    same(
        "UPDATE person SET (name, age) = ROW('Ann', age + 1)",
        by_two,
    );
    same(
        "UPDATE person SET (age) = ROW(1)",
        "MATCH (person:person) SET person.age = 1",
    );
    same(
        "UPDATE person SET (city, age) = (SELECT max(name), max(size) FROM city)",
        "MATCH (person:person) OPTIONAL CALL { MATCH (__t0_city:city) \
         RETURN max(__t0_city.name) AS __q0_0, max(__t0_city.size) AS __q0_1 } \
         LET __set_city = __q0_0, __set_age = numeric_nearest(__q0_1) \
         SET person.city = __set_city, person.age = __set_age",
    );
    same(
        "UPDATE person SET (city, age) = (SELECT name, size FROM city WHERE size = id)",
        "MATCH (person:person) CALL { CALL { MATCH (__t0_city:city) \
         WHERE __t0_city.size = person.id \
         RETURN __t0_city.name AS __q0_0, __t0_city.size AS __q0_1 } LIMIT 2 \
         RETURN array_agg_finalfn(collect_list([{__q0_0: __q0_0, __q0_1: __q0_1}])) AS __q0 } \
         LET __set_city = array_only(__q0).__q0_0, \
         __set_age = numeric_nearest(array_only(__q0).__q0_1) \
         SET person.city = __set_city, person.age = __set_age",
    );
}

#[test]
fn a_column_is_set_to_its_default() {
    same(
        "UPDATE person SET age = DEFAULT, name = DEFAULT",
        "MATCH (person:person) LET __set_age = 18, __set_name = NULL \
         SET person.age = __set_age, person.name = __set_name",
    );
    same(
        "UPDATE lives_in SET since = DEFAULT",
        "MATCH (__src_lives_in)-[lives_in:lives_in]->(__dst_lives_in) \
         SET lives_in.since = 2000",
    );
    // Each row is given one of its own.
    same(
        "UPDATE city SET size = DEFAULT WHERE name = 'Oslo'",
        "MATCH (city:city) WHERE city.name = 'Oslo' CALL nextval(['sizes']) YIELD value AS __q0 \
         SET city.size = __q0",
    );
}

#[test]
fn what_sets_no_row_is_refused() {
    for (sql, why) in [
        ("UPDATE person SET (name, age) = ('Ann')", "not supported"),
        ("UPDATE person SET (age) = (1)", "not supported"),
        (
            "UPDATE person SET (name, age) = ('Ann', 1, 2)",
            "number of values",
        ),
        (
            "UPDATE person SET (name, age) = (SELECT 1)",
            "number of values",
        ),
        ("UPDATE person SET (age, age) = (1, 2)", "age"),
        ("UPDATE person SET age = 1 FROM person", "person"),
        ("DELETE FROM person USING city, person", "person"),
        ("UPDATE person SET age = size FROM city, city c", "size"),
        ("UPDATE person SET height = 1 FROM city", "height"),
        // A table that is changed is not there for those that it is joined with.
        (
            "UPDATE person SET age = 1 FROM LATERAL (SELECT person.age) x",
            "person",
        ),
    ] {
        let error = refused(sql);
        assert!(error.contains(why), "{sql}: {error}");
    }
}

/// The steps of the plan of `sql`, each without its number.
fn steps(sql: &str) -> Vec<String> {
    let told = explain_plan(&leaph_sql::plan(sql, &Towns, None).unwrap());
    let steps = told.lines().filter_map(|line| line.trim().split_once(". "));
    steps.map(|(_, step)| step.to_owned()).collect()
}

#[test]
fn what_is_asked_beside_the_rows_is_asked_of_what_the_change_returned() {
    let asked = steps(
        "UPDATE person SET age = 1 \
         RETURNING age, (SELECT size FROM city WHERE city.name = person.city)",
    );
    let [change, each, bound, ask, answer] = asked.as_slice() else {
        panic!("{asked:?}");
    };
    // Only what is read of a row is returned of it.
    assert_eq!(
        change,
        "Aside __w0 [NodeScan(person, label=person) -> SetProperties(1 item) -> \
         Project(2 columns)]"
    );
    assert_eq!(
        (each.as_str(), bound.as_str()),
        ("For(__d0)", "Let(__k0_2, __k0_3)")
    );
    assert!(
        ask.contains("InlineProcedureCall [NodeScan(__t1_city"),
        "{ask}"
    );
    assert_eq!(answer, "Project(2 columns)");
}

#[test]
fn a_row_of_which_nothing_is_read_is_still_one() {
    for change in [
        "INSERT INTO city (name) VALUES ('Bern')",
        "UPDATE city SET size = 1",
        "DELETE FROM city",
    ] {
        let drawn = steps(&format!("{change} RETURNING random()"));
        assert!(drawn[0].ends_with("Project(1 column)]"), "{drawn:?}");
        assert_eq!(drawn[1..3], ["For(__d0)", "Let(__k0_)"], "{change}");
    }
}

#[test]
fn a_change_that_asks_nothing_is_not_done_aside() {
    let plain = steps("UPDATE city SET size = 1 RETURNING size + 1");
    assert!(plain[0].starts_with("NodeScan("), "{plain:?}");
}

#[test]
fn a_change_that_with_names_asks_before_what_reads_it() {
    let asides = steps(
        "WITH gone AS (DELETE FROM lives_in RETURNING since, (SELECT count(*) FROM city) AS n) \
         SELECT since + n AS both FROM gone",
    );
    assert!(asides[0].contains("DeleteEdge(lives_in)"), "{asides:?}");
    assert!(asides[1].starts_with("Aside __w0 [For("), "{asides:?}");
    assert_eq!(asides[2..], ["For(__d3)", "Project(1 column)"]);
}

#[test]
fn the_columns_that_no_table_declares_are_read_of_what_was_returned() {
    for returned in [
        "_id, id, _src, src, _dst, dst, since",
        "lives_in.id, p._id, p.id AS person, _src, c.size, to_jsonb(c) AS town, p.name",
    ] {
        let from = "DELETE FROM lives_in USING person p LEFT JOIN city c ON c.name = p.city";
        let from = if returned.contains("p.") {
            from
        } else {
            "DELETE FROM lives_in"
        };
        let _plan = steps(&format!("{from} RETURNING {returned}, (SELECT 1) AS one"));
    }
    // The `id` that a table declares is meant before one that none does.
    let own = steps("UPDATE city SET size = 1 FROM person RETURNING id, (SELECT 1) AS one");
    assert!(own[0].contains("props=[id]"), "{own:?}");
    // `*` leaves the others out.
    let all = steps("UPDATE city SET size = 1 RETURNING *, (SELECT 1) AS one");
    assert_eq!(all.last().unwrap(), "Project(3 columns)");
}

#[test]
fn what_is_asked_beside_the_rows_is_refused_as_what_is_read_of_them_is() {
    for (returned, why) in [
        ("count(*), (SELECT 1)", "not allowed in RETURNING"),
        ("height, (SELECT 1)", "height"),
        ("(SELECT height)", "height"),
        ("name, (SELECT 1)", "ambiguous"),
    ] {
        let sql = format!("UPDATE person SET age = 1 FROM city RETURNING {returned}");
        let error = refused(&sql);
        assert!(error.contains(why), "{sql}: {error}");
    }
}

#[test]
fn a_column_of_integers_takes_the_nearest() {
    for (value, set) in [
        ("1.5", "numeric_nearest(1.5M)"),
        ("2", "2"),
        ("age + 1", "CAST(person.age + 1 AS INT64)"),
        ("age * 1.5", "numeric_nearest(person.age * 1.5M)"),
        (
            "(age * 1.5)::int",
            "CAST(numeric_nearest(person.age * 1.5M) AS INT32)",
        ),
        (
            "(age * 1.5)::float8",
            "numeric_nearest(CAST(person.age * 1.5M AS FLOAT64))",
        ),
    ] {
        same(
            &format!("UPDATE person SET age = {value}"),
            &format!("MATCH (person:person) SET person.age = {set}"),
        );
    }
}

/// What becomes of the numbers that the rows of `sql` give, one for each that it adds.
fn overridings(sql: &str) -> Vec<Overriding> {
    let plan = leaph_sql::plan(sql, &Towns, None).unwrap();
    let merged = plan.ops().iter().flat_map(|op| {
        let is_merge = matches!(op, PlanOp::Merge { .. });
        let inner = if let PlanOp::Merge { on_create, .. } = op {
            on_create.as_slice()
        } else {
            &[]
        };
        inner.iter().chain((!is_merge).then_some(op))
    });
    let said = merged.filter_map(|op| {
        if let PlanOp::InsertVertex { overriding, .. } | PlanOp::InsertEdge { overriding, .. } = op
        {
            Some(*overriding)
        } else {
            None
        }
    });
    said.collect()
}

#[test]
fn a_row_may_have_the_number_that_it_gives() {
    let ways = [
        ("", Overriding::Unsaid),
        ("OVERRIDING SYSTEM VALUE", Overriding::System),
        ("overriding user value", Overriding::User),
    ];
    for (said, overriding) in ways {
        for (into, rows, count) in [
            ("person (id, name)", "VALUES (1, 'a'), (2, 'b')", 1),
            ("person (id, name)", "VALUES (1, 'a'), (2, DEFAULT)", 2),
            ("person", "SELECT 1, 'a', 2, 'Oslo'", 1),
            ("person", "DEFAULT VALUES", 1),
            ("lives_in (src, dst, since)", "VALUES (1, 'Oslo', 3)", 1),
        ] {
            let sql = format!("INSERT INTO {into} {said} {rows}");
            assert_eq!(overridings(&sql), vec![overriding; count], "{sql}");
        }
    }
}

#[test]
#[cfg(feature = "cypher")]
fn a_row_that_may_be_there_may_have_the_number_that_it_gives() {
    let upsert = |said: &str| {
        format!("INSERT INTO person (id) {said} VALUES (1) ON CONFLICT (id) DO NOTHING")
    };
    assert_eq!(overridings(&upsert("")), [Overriding::Unsaid]);
    let kept = upsert("OVERRIDING SYSTEM VALUE");
    assert_eq!(overridings(&kept), [Overriding::System]);
    // It would be looked for by what it is not to have.
    let dropped = refused(&upsert("OVERRIDING USER VALUE"));
    assert!(dropped.contains("not supported"), "{dropped}");
}

#[test]
fn what_overrides_is_a_value_of_the_system_or_the_user() {
    for said in [
        "OVERRIDING VALUE",
        "OVERRIDING ANY VALUE",
        "OVERRIDING SYSTEM",
        "OVERRIDING USER",
    ] {
        refused(&format!("INSERT INTO person (id) {said} VALUES (1)"));
    }
}

#[cfg(feature = "cypher")]
#[test]
fn a_default_that_is_drawn_is_drawn_once_where_a_conflict_reads_it() {
    let plan = |sql: &str| {
        let plan = leaph_sql::plan(sql, &Towns, None).unwrap();
        format!("{:?}", plan.ops())
    };
    let insert = "INSERT INTO city (name) VALUES ('Oslo') ON CONFLICT (name)";
    // What the row that is there gets is what the new one would have.
    let read = plan(&format!("{insert} DO UPDATE SET size = excluded.size"));
    let calls = read.matches("nextval").count();
    assert_eq!(calls, 1, "{read}");
    assert_eq!(read.matches("__own0").count(), 3, "{read}");
    assert!(read.contains("overriding: System"), "{read}");
    let filtered = plan(&format!(
        "{insert} DO UPDATE SET name = 'Rome' WHERE city.size < excluded.size"
    ));
    assert_eq!(filtered.matches("nextval").count(), 1, "{filtered}");
    let asked = plan(&format!(
        "{insert} DO UPDATE SET name = (SELECT max(p.name) FROM person p WHERE p.id < excluded.size)"
    ));
    assert_eq!(asked.matches("nextval").count(), 1, "{asked}");
    // Where nothing reads it, it is left to the row that is new.
    for left in [
        "DO NOTHING",
        "DO UPDATE SET size = 3",
        "DO UPDATE SET name = excluded.name",
    ] {
        let left = plan(&format!("{insert} {left}"));
        assert!(!left.contains("__own0"), "{left}");
        assert!(left.contains("overriding: Unsaid"), "{left}");
    }
    // What the row says is no default.
    let said = "INSERT INTO city (name, size) VALUES ('Oslo', 7) ON CONFLICT (name) \
                DO UPDATE SET size = excluded.size";
    let said = plan(said);
    assert!(
        !said.contains("nextval") && !said.contains("__own0"),
        "{said}"
    );

    // Whether the pier may be given is for the host to say, and so is not said with the berth.
    let port = |given: &str| {
        let sql = format!(
            "INSERT INTO port (name, pier) {given} ('Oslo', 7) ON CONFLICT (name) \
             DO UPDATE SET berth = excluded.berth"
        );
        leaph_sql::plan(&sql, &Towns, None).map(|plan| format!("{:?}", plan.ops()))
    };
    let err = port("VALUES").unwrap_err();
    assert!(matches!(err, SqlError::Unsupported { .. }), "{err}");
    let system = port("OVERRIDING SYSTEM VALUE VALUES").unwrap();
    assert_eq!(system.matches("nextval").count(), 1, "{system}");
}
