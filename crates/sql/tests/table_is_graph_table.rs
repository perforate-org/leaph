//! Reading a label as a table means the same as reading it through `GRAPH_TABLE`.
//!
//! leaph has no executor, so "the same results" is checked as the stronger "the same plan": any
//! host that runs one plan runs the other identically.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::explain_plan;
use proptest::prelude::*;

/// `person(name, age, email, city)`.
struct People;

impl PropertySchema for People {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels != ["person"] {
            return Vec::new();
        }
        COLUMNS
            .iter()
            .map(|column| {
                let ty = match column.kind {
                    Kind::Text => ValueType::String {
                        min_length: None,
                        max_length: None,
                    },
                    Kind::Int => ValueType::Int64 {
                        keyword: Keyword::new("INT64"),
                    },
                };
                (column.name.to_owned(), ty, false)
            })
            .collect()
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Text,
    Int,
}

#[derive(Debug)]
struct Column {
    name: &'static str,
    kind: Kind,
}

const COLUMNS: [Column; 4] = [
    Column {
        name: "name",
        kind: Kind::Text,
    },
    Column {
        name: "age",
        kind: Kind::Int,
    },
    Column {
        name: "email",
        kind: Kind::Text,
    },
    Column {
        name: "city",
        kind: Kind::Text,
    },
];

/// How a column is named in each form: `p.age` in the table form, `age` outside `GRAPH_TABLE`.
#[derive(Clone, Copy)]
enum Form {
    Table,
    GraphTable,
}

impl Form {
    fn column(self, column: &Column) -> String {
        match self {
            Self::Table => format!("p.{}", column.name),
            Self::GraphTable => column.name.to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
enum Predicate {
    Compare {
        column: usize,
        op: &'static str,
        value: i64,
    },
    Null {
        column: usize,
        negation: bool,
    },
    Not(Box<Predicate>),
    And(Box<Predicate>, Box<Predicate>),
    Or(Box<Predicate>, Box<Predicate>),
}

impl Predicate {
    fn render(&self, form: Form) -> String {
        match self {
            Self::Compare { column, op, value } => {
                let column = COLUMNS.get(*column).unwrap();
                let value = match column.kind {
                    Kind::Int => value.to_string(),
                    Kind::Text => format!("'v{value}'"),
                };
                format!("{} {op} {value}", form.column(column))
            }
            Self::Null { column, negation } => {
                let not = if *negation { " NOT" } else { "" };
                format!(
                    "{} IS{not} NULL",
                    form.column(COLUMNS.get(*column).unwrap())
                )
            }
            Self::Not(inner) => format!("NOT ({})", inner.render(form)),
            Self::And(left, right) => {
                format!("({}) AND ({})", left.render(form), right.render(form))
            }
            Self::Or(left, right) => format!("({}) OR ({})", left.render(form), right.render(form)),
        }
    }
}

fn predicate() -> impl Strategy<Value = Predicate> {
    let leaf = prop_oneof![
        (
            0..COLUMNS.len(),
            prop::sample::select(vec!["=", "<>", "<", "<=", ">", ">="]),
            -5_i64..50,
        )
            .prop_map(|(column, op, value)| Predicate::Compare { column, op, value }),
        (0..COLUMNS.len(), any::<bool>())
            .prop_map(|(column, negation)| Predicate::Null { column, negation }),
    ];
    leaf.prop_recursive(3, 12, 2, |inner| {
        prop_oneof![
            inner.clone().prop_map(|p| Predicate::Not(Box::new(p))),
            (inner.clone(), inner.clone())
                .prop_map(|(l, r)| Predicate::And(Box::new(l), Box::new(r))),
            (inner.clone(), inner).prop_map(|(l, r)| Predicate::Or(Box::new(l), Box::new(r))),
        ]
    })
}

#[derive(Debug)]
struct Query {
    /// Selected columns, each with an optional alias.
    select: Vec<(usize, Option<usize>)>,
    filter: Option<Predicate>,
    /// Index into `select`, descending or not.
    order: Option<(usize, bool)>,
    limit: Option<u8>,
}

impl Query {
    fn output(&self, at: usize) -> String {
        let (column, alias) = *self.select.get(at).unwrap();
        alias.map_or_else(
            || COLUMNS.get(column).unwrap().name.to_owned(),
            |alias| format!("c{alias}"),
        )
    }

    fn render(&self, form: Form) -> String {
        let select = self
            .select
            .iter()
            .map(|&(column, alias)| {
                let column = form.column(COLUMNS.get(column).unwrap());
                alias.map_or(column.clone(), |alias| format!("{column} AS c{alias}"))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let from = match form {
            Form::Table => "person AS p".to_owned(),
            Form::GraphTable => {
                let columns = COLUMNS
                    .iter()
                    .map(|column| format!("p.{}", column.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("GRAPH_TABLE (MATCH (p:person) COLUMNS ({columns}))")
            }
        };
        let mut clauses = vec![format!("SELECT {select} FROM {from}")];
        if let Some(filter) = &self.filter {
            clauses.push(format!("WHERE {}", filter.render(form)));
        }
        if let Some((at, descending)) = self.order {
            let direction = if descending { "DESC" } else { "ASC" };
            clauses.push(format!("ORDER BY {} {direction}", self.output(at)));
        }
        if let Some(limit) = self.limit {
            clauses.push(format!("LIMIT {limit}"));
        }
        clauses.join(" ")
    }
}

fn query() -> impl Strategy<Value = Query> {
    let select = prop::collection::vec((0..COLUMNS.len(), prop::option::of(0_usize..3)), 1..4)
        .prop_map(|mut select| {
            // Output names must be distinct.
            let mut seen = Vec::new();
            select.retain(|&(column, alias)| {
                let name = alias.map_or(column, |alias| 100 + alias);
                let fresh = !seen.contains(&name);
                seen.push(name);
                fresh
            });
            select
        });
    (
        select,
        prop::option::of(predicate()),
        prop::option::of((0_usize..3, any::<bool>())),
        prop::option::of(any::<u8>()),
    )
        .prop_map(|(select, filter, order, limit)| {
            let order = order.map(|(at, descending)| (at % select.len(), descending));
            Query {
                select,
                filter,
                order,
                limit,
            }
        })
}

/// Drops the source spans of diagnostics: the table form lowers into expressions without GQL
/// source text, so its warnings carry an empty span where `GRAPH_TABLE` keeps the pattern's.
fn without_spans(explained: &str) -> String {
    explained
        .lines()
        .map(|line| match line.split_once(" at ") {
            Some((head, tail)) if line.starts_with("Type warning") => {
                let rest = tail.split_once(": ").map_or("", |(_, rest)| rest);
                format!("{head}: {rest}")
            }
            _ => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

proptest! {
    #[test]
    fn table_and_graph_table_plan_alike(query in query()) {
        let table = query.render(Form::Table);
        let graph_table = query.render(Form::GraphTable);
        let from_table = leaph_sql::plan(&table, &People, None).unwrap();
        let from_graph_table = leaph_sql::plan(&graph_table, &People, None).unwrap();
        prop_assert_eq!(
            without_spans(&explain_plan(&from_table)),
            without_spans(&explain_plan(&from_graph_table)),
            "\n{}\n{}",
            table,
            graph_table
        );
    }
}
