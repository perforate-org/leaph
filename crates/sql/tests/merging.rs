//! `MERGE`.

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::explain_plan;
use leaph_sql::{Effect, Verb};

/// `item(sku, stock, seen)` and `delivery(sku, count)`, each keyed by its first column.
struct Shop;

impl PropertySchema for Shop {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let int = |name: &str| {
            let keyword = Keyword::new("INT64");
            (name.to_owned(), ValueType::Int64 { keyword }, false)
        };
        match labels {
            [label] if label == "item" => vec![int("sku"), int("stock"), int("seen")],
            [label] if label == "delivery" => vec![int("sku"), int("count")],
            _ => Vec::new(),
        }
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["item".to_owned(), "delivery".to_owned()]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn node_key(&self, _label: &str) -> Option<String> {
        Some("sku".to_owned())
    }
}

/// The steps of what `sql` does.
fn steps(sql: &str) -> Vec<String> {
    let plan = leaph_sql::plan(sql, &Shop, None);
    let plan = plan.unwrap_or_else(|error| panic!("{sql}: {error}"));
    let told = explain_plan(&plan);
    let steps = told
        .lines()
        .skip(1)
        .take_while(|line| !line.is_empty())
        .map(|line| line.trim_start_matches(|c: char| !c.is_alphabetic()));
    steps.map(str::to_owned).collect()
}

/// Why `sql` is refused.
fn refused(sql: &str) -> String {
    match leaph_sql::plan(sql, &Shop, None) {
        Ok(_) => panic!("{sql} is planned"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn rows_are_met_once_and_then_changed_by_each_arm() {
    let steps = steps(
        "MERGE INTO item t USING delivery d ON t.sku = d.sku \
         WHEN MATCHED THEN UPDATE SET stock = t.stock + d.count \
         WHEN NOT MATCHED THEN INSERT (sku, stock) VALUES (d.sku, d.count)",
    );
    let [met, once, updated, inserted, _, _] = steps.as_slice() else {
        panic!("{steps:?}");
    };
    // The table is joined with the source, and the rows are kept.
    assert!(met.contains("OptionalMatch"), "{met}");
    assert!(
        once.contains("Aggregate(GROUP BY [], [Collect()])"),
        "{once}"
    );
    assert!(updated.contains("= Int64(-1)"), "{updated}");
    assert!(updated.contains("SetProperties(1 item)"), "{updated}");
    assert!(inserted.contains("= Int64(2)"), "{inserted}");
    assert!(
        inserted.contains("InsertVertex(t, labels=[item], 2 props)"),
        "{inserted}"
    );
    // Each row is there once, so the first of several is not looked for.
    assert!(!updated.contains("Window"), "{updated}");
}

#[test]
fn no_more_rows_are_joined_than_something_is_done_to() {
    let first = |whens: &str| {
        let sql = format!("MERGE INTO item t USING delivery d ON t.sku = d.sku {whens}");
        steps(&sql).swap_remove(0)
    };
    let inner = first("WHEN MATCHED THEN DELETE WHEN NOT MATCHED THEN DO NOTHING");
    assert!(!inner.contains("OptionalMatch"), "{inner}");
    assert!(!inner.contains("UNION"), "{inner}");
    // What is said of rows that there are none of is as if it were not there.
    let none = first("WHEN MATCHED THEN DELETE WHEN NOT MATCHED BY SOURCE THEN DO NOTHING");
    assert!(!none.contains("UNION"), "{none}");
    let full = first(
        "WHEN NOT MATCHED BY SOURCE THEN DELETE \
         WHEN NOT MATCHED BY TARGET THEN INSERT DEFAULT VALUES",
    );
    assert!(full.contains("UNION ALL"), "{full}");
}

#[test]
fn only_rows_that_the_source_has_may_be_met_twice() {
    let asides = |whens: &str| {
        let steps = steps(&format!(
            "MERGE INTO item t USING delivery d ON t.sku = d.sku {whens}"
        ));
        let steps = steps.iter();
        steps.filter(|step| step.contains("Collect()")).count()
    };
    assert_eq!(asides("WHEN MATCHED THEN DELETE"), 1);
    assert_eq!(asides("WHEN NOT MATCHED THEN INSERT DEFAULT VALUES"), 0);
    assert_eq!(asides("WHEN NOT MATCHED BY SOURCE THEN DELETE"), 0);
    assert_eq!(asides("WHEN MATCHED THEN DO NOTHING"), 0);
}

#[test]
fn what_is_returned_is_of_each_arm() {
    let sql = "MERGE INTO item t USING delivery d ON t.sku = d.sku \
               WHEN MATCHED THEN DELETE \
               WHEN NOT MATCHED THEN INSERT (sku) VALUES (d.sku) \
               RETURNING merge_action() AS done, d.count, t.stock";
    let parsed = leaph_sql::Parsed::of(sql);
    let parsed = parsed.unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(parsed.verb(), Verb::Merge);
    assert_eq!(parsed.verb().to_string(), "MERGE");
    assert!(matches!(parsed.effect(), Effect::Writes));
    let last = steps(sql).pop();
    assert_eq!(last.as_deref(), Some("Project(3 columns)"));
}

#[test]
fn what_no_merge_can_do_is_refused() {
    let of = |rest: &str| {
        refused(&format!(
            "MERGE INTO item t USING delivery d ON t.sku = d.sku {rest}"
        ))
    };
    assert_eq!(
        of("WHEN MATCHED THEN DELETE WHEN MATCHED AND t.stock = 0 THEN DO NOTHING"),
        "unreachable WHEN clause specified after unconditional WHEN clause"
    );
    for rest in [
        "",
        "WHEN MATCHED THEN INSERT DEFAULT VALUES",
        "WHEN NOT MATCHED THEN UPDATE SET stock = 1",
        "WHEN NOT MATCHED THEN DELETE",
        "WHEN NOT MATCHED BY SOURCE THEN INSERT DEFAULT VALUES",
    ] {
        let why = of(rest);
        assert!(why.starts_with("syntax error at "), "{rest}: {why}");
    }
    assert_eq!(
        of("WHEN NOT MATCHED THEN INSERT (sku) VALUES (1, 2)"),
        refused("INSERT INTO item (sku) VALUES (1, 2)")
    );
    assert_eq!(
        refused("DELETE FROM item RETURNING merge_action()"),
        "MERGE_ACTION() can only be used in the RETURNING list of a MERGE command"
    );
    let joined = "MERGE INTO item t USING (delivery a CROSS JOIN delivery b) ON a.sku = t.sku \
                  WHEN MATCHED THEN DELETE";
    assert!(refused(joined).contains("a join"), "{}", refused(joined));
}
