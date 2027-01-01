//! What a function in PL/pgSQL comes to: each of its steps reads what those before it gave.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, LetBinding};
use leaph_gql::token::Span;

use super::expr::{Scope, nullable};
use super::function::gives_rows;
use super::routine::{is_read, of_literal};
use super::shown::Look;
use super::subquery::{Subqueries, is_aggregated};
use super::table::{Column, Table};
use super::trigger::either;
use super::variable;
use crate::error::{Construct, SqlError};
use crate::schema::Version;
use crate::syntax::ast as sql;

/// How many functions may be around each other whose values are told apart: more than an
/// expression has levels.
const MOST_AROUND: usize = 1 << 12;

/// Where the values of the steps are bound that are computed once.
enum Bound<'a> {
    /// Where the value is that they come to.
    Here(Vec<LetBinding>),
    /// Among what is asked for before the row is there that reads it.
    Before(&'a Subqueries<'a>),
}

impl Bound<'_> {
    fn push(&mut self, binding: LetBinding) {
        match self {
            Self::Here(bindings) => bindings.push(binding),
            Self::Before(asking) => asking.bind(binding),
        }
    }
}

/// Refuses `value` if it is one of several rows, which there are none of.
fn fit(value: &sql::Expr) -> Result<(), SqlError> {
    let of_rows = value.find(&|one| {
        is_aggregated(one) || gives_rows(one) || matches!(one.kind, sql::ExprKind::Over(_))
    });
    match of_rows {
        Some(one) => Err(SqlError::unsupported(Construct::Function, one.at)),
        None => Ok(()),
    }
}

impl Scope<'_> {
    /// What `program` comes to, which is the expression `sql`.
    pub(super) fn program(
        self,
        program: &sql::Program,
        sql: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let (mut bound, prefix) = if program.has_call() {
            let asking = self.subqueries(sql)?;
            (Bound::Before(asking), asking.name())
        } else {
            let prefixes = (0..MOST_AROUND).map(|nth| format!("__f{nth}_"));
            let mut free = prefixes.filter(|prefix| !self.reads(&|name| name.starts_with(prefix)));
            (Bound::Here(Vec::new()), free.next().unwrap_or_default())
        };
        let own = Table::of_columns(program.name.clone(), Vec::new());
        let mut tables = vec![own];
        for (place, step) in program.steps.iter().enumerate() {
            let inside = Scope::nested(&tables, Some(&self)).asking_as(self);
            let (of, found) = match step {
                sql::Step::Bind {
                    record,
                    name,
                    value_type,
                    value,
                } => {
                    fit(value)?;
                    let own = value_type.as_ref().map(nullable);
                    let own = own.or_else(|| inside.said_type(value));
                    let look = Look {
                        value_type: own.or_else(|| of_literal(value)),
                        ..Look::PLAIN
                    };
                    let mut read = inside.expr(value)?;
                    if !is_read(&read) {
                        let name = format!("{prefix}s{place}");
                        let value = variable(name.clone());
                        bound.push(LetBinding {
                            span: Span::DUMMY,
                            variable: name,
                            value: std::mem::replace(&mut read, value),
                        });
                    }
                    let name = name.clone();
                    (*record, vec![Column { name, read, look }])
                }
                sql::Step::Fetch { names, query } => {
                    let row = inside
                        .subqueries(sql)?
                        .looked_row(query, names.len(), inside)?;
                    let columns = names.iter().cloned().zip(row);
                    let columns = columns.map(|(name, (read, look))| Column { name, read, look });
                    (None, columns.collect())
                }
            };
            let of = of.as_ref().map_or(program.name.as_str(), |of| of.name());
            match tables.iter_mut().find(|table| table.name() == of) {
                Some(table) => table.give(found),
                None => {
                    // The row that a trigger is for is another from here on.
                    let record = sql::Qualifier::implied(of);
                    let mut record = self.table(&record)?.clone();
                    record.give(found);
                    tables.push(record);
                }
            }
        }
        fit(&program.value)?;
        let inside = Scope::nested(&tables, Some(&self)).asking_as(self);
        let mut value = inside.expr(&program.value)?;
        if let Some(gives) = &program.gives {
            let record = sql::Qualifier::implied(Version::New.name());
            let fields = gives.iter().map(|name| {
                let (read, _) = inside.column(Some(&record), &sql::Name::quoted(name))?;
                Ok((name.clone(), read))
            });
            let fields = ExprKind::RecordLiteral(fields.collect::<Result<_, SqlError>>()?);
            let nothing = Expr::new(ExprKind::Literal(Value::Null));
            value = either(value, Expr::new(fields), nothing);
        }
        Ok(match bound {
            Bound::Here(bindings) if !bindings.is_empty() => ExprKind::LetIn {
                bindings,
                expr: Box::new(value),
            },
            Bound::Here(_) | Bound::Before(_) => value.kind,
        })
    }
}
