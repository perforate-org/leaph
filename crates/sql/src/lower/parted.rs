//! The fields of a column of a derived table that is a row: `(t.c).x`.
//!
//! Such a column is the text of the row. What the statement reads of the fields is given beside it,
//! as columns that nobody else can name.

use std::collections::BTreeSet;

use leaph_gql::ast::Expr;

use super::expr::Scope;
use super::shown::Look;
use super::table::{Column, Table};
use super::variable;
use crate::error::SqlError;
use crate::syntax::ast as sql;

/// What is between the name of a column and that of a field of it: no name has one.
const WITHIN: char = '\0';

/// A field of a column, where a query gives it.
pub(super) struct Field {
    /// The place of the column.
    of: usize,
    /// The name of the field.
    name: String,
    /// What gives it.
    read: Expr,
    /// What is known of it.
    look: Look,
}

impl Field {
    /// It, read by the variable that it is `bound` to, where the query gives `columns`.
    pub(super) fn bound(self, bound: String, columns: &[Column]) -> Option<Column> {
        let column = columns.get(self.of)?;
        Some(Column {
            name: format!("{}{WITHIN}{}", column.name, self.name),
            read: variable(bound),
            look: self.look,
        })
    }

    /// What gives it.
    pub(super) fn read(&self) -> Expr {
        self.read.clone()
    }
}

impl Table {
    /// The fields of the column that `read` reads, each with its name.
    fn parts(&self, read: &Expr) -> impl Iterator<Item = (&str, &Column)> {
        let columns = self.computed().unwrap_or_default().iter();
        let of = columns.filter(|column| column.read == *read);
        of.flat_map(|column| self.parts_of(&column.name))
    }

    /// The fields of the column called `column`, each with its name.
    fn parts_of(&self, column: &str) -> impl Iterator<Item = (&str, &Column)> {
        self.hidden().iter().filter_map(move |hidden| {
            let (of, name) = hidden.name.split_once(WITHIN)?;
            of.eq_ignore_ascii_case(column).then_some((name, hidden))
        })
    }
}

impl<'a> Scope<'a> {
    /// The table that has the column which `row` names as if that were a table, and what this calls
    /// the field `name` of it, if one has.
    pub(super) fn part(
        self,
        row: Option<&sql::Qualifier>,
        name: &sql::Name,
    ) -> Option<(&'a Table, sql::Name)> {
        let row = row.filter(|row| self.table(row).is_err())?;
        let table = row.schema.clone().map(|table| sql::Qualifier {
            schema: None,
            table,
        });
        let field = sql::Name::quoted(&format!("{}{WITHIN}{}", row.table, name.folded));
        let owner = self.owner(table.as_ref(), &field).ok()?;
        let mut hidden = owner.hidden().iter();
        hidden
            .any(|hidden| field.names(&hidden.name))
            .then_some((owner, field))
    }

    /// All fields of the column that `row` names as if that were a table, each with its name.
    pub(super) fn parts(self, row: &sql::Qualifier) -> Vec<Column> {
        let of = |table: &Table| {
            let is_it = row.schema.as_ref().is_none_or(|own| own == table.name());
            let parts = is_it.then(|| table.parts_of(&row.table)).into_iter();
            let parts = parts.flatten().map(|(name, column)| Column {
                name: name.to_owned(),
                ..column.clone()
            });
            parts.collect::<Vec<_>>()
        };
        self.tables().iter().flat_map(of).collect()
    }

    /// Of the row that `sql`, which is the item `of` of a query and which `read` gives, may be: the
    /// fields of it that are among those `wanted`, or all of them where `*` is.
    pub(super) fn parted(
        self,
        of: usize,
        (sql, read): (Option<&sql::Expr>, &Expr),
        wanted: &BTreeSet<String>,
    ) -> Result<Vec<Field>, SqlError> {
        let stated = sql.map(|sql| self.fields(sql)).transpose()?.flatten();
        let is_wanted = |name: &str| wanted.contains("*") || wanted.contains(name);
        let mut parts = Vec::new();
        if let Some(fields) = stated {
            for (place, field) in (1_usize..).zip(fields.all()) {
                let name = if let sql::ExprKind::Column { column, .. } = &field.kind
                    && fields.is_read()
                {
                    column.folded.clone()
                } else {
                    format!("f{place}")
                };
                if !is_wanted(&name) {
                    continue;
                }
                parts.push(Field {
                    of,
                    read: self.expr(field)?,
                    look: self.look(field),
                    name,
                });
            }
            return Ok(parts);
        }
        for table in self.tables() {
            let fields = table.parts(read).filter(|(name, _)| is_wanted(name));
            parts.extend(fields.map(|(name, column)| Field {
                of,
                name: name.to_owned(),
                read: column.read.clone(),
                look: column.look.clone(),
            }));
        }
        Ok(parts)
    }
}
