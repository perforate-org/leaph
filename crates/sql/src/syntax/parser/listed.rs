//! What gives rows of several columns in a select list: the calls of functions there, and the
//! fields of the rows that values are.

use std::sync::Arc;

use leaph_gql::json::{JsonFunction, JsonResult};

use super::super::ast::{
    DerivedRows, Expr, ExprKind, FromItem, Function, Name, Ordinality, Qualifier, Reach, Spelling,
    TableRef, TableSource,
};
use super::query::every_row_of;
use super::{Parser, Symbol, row_in_parentheses};
use crate::catalog::Namespace;
use crate::error::{Construct, Location, SqlError};

/// The function that tells options apart, as `pg_class.reloptions` has them.
pub(super) const OPTIONS: &str = "pg_options_to_table";

/// The function of `information_schema` that gives each entry of an array and its place.
pub(super) const EXPANDING: &str = "_pg_expandarray";

/// Whether `schema.function` is that one.
pub(super) fn is_expanding(schema: &str, function: &str) -> bool {
    schema == Namespace::Information.name() && function == EXPANDING
}

/// A call in a select list that gives rows of several columns.
///
/// Each row of the tables is there once for each of those, as if the call were the last item of
/// `FROM`: what filters the rows does so before.
#[derive(Debug)]
pub(super) struct Listed {
    /// The function.
    function: String,
    /// Its arguments, as they are written.
    arguments: String,
    /// The rows, by a name that nobody writes.
    rows: TableRef,
}

impl Listed {
    /// The name that reads its rows.
    fn name(&self) -> &str {
        self.rows.alias.as_deref().unwrap_or_default()
    }
}

impl Parser<'_> {
    /// What `read` makes of a select list, and what the call in it gives that gives rows of
    /// several columns, if one does. Several calls that are written alike are one.
    pub(super) fn listing<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, SqlError>,
    ) -> Result<(T, Option<FromItem>), SqlError> {
        let around = self.listed.replace(Vec::new());
        let items = read(self);
        let listed = std::mem::replace(&mut self.listed, around);
        let items = items?;
        let mut listed = listed.into_iter().flatten();
        let first = listed.next();
        if let Some(second) = listed.next() {
            // The rows of both would be side by side.
            return Err(SqlError::unsupported(Construct::Function, second.rows.at));
        }
        let item = first.map(|listed| FromItem {
            first: listed.rows,
            joins: Vec::new(),
        });
        Ok((items, item))
    }

    /// The row that the call of `name` gives, whose `(` comes next, if it is one in a select list
    /// that gives rows of several columns.
    pub(super) fn listed(&mut self, name: &str, at: Location) -> Result<Option<Expr>, SqlError> {
        let is_of_fields = || {
            let json = JsonFunction::named(name).map(JsonFunction::result);
            matches!(json, Some(JsonResult::Fields | JsonResult::FieldTexts))
        };
        let is_ours = name == OPTIONS || name == EXPANDING || is_of_fields();
        if self.listed.is_none() || !is_ours {
            return Ok(None);
        }
        let begun = self.next;
        // What is in its arguments is in no select list.
        let around = self.listed.take();
        let rows = self.function_rows(name.to_owned(), at);
        self.listed = around;
        let rows = rows?;
        let arguments = self.written_since(begun).unwrap_or_default().to_owned();
        let row = |table: &str| Expr {
            kind: ExprKind::Row(Qualifier {
                schema: None,
                table: table.to_owned(),
            }),
            at,
        };
        let mut before = self.listed.iter().flatten();
        let same = before.find(|one| one.function == name && one.arguments == arguments);
        if let Some(same) = same {
            return Ok(Some(row(same.name())));
        }
        self.count_tables(1, at)?;
        let alias = format!("__s{begun}");
        let expr = row(&alias);
        let listed = Listed {
            function: name.to_owned(),
            arguments,
            rows: TableRef {
                at,
                source: TableSource::Derived {
                    rows,
                    reach: Reach::Listed,
                    columns: Vec::new(),
                },
                alias: Some(alias),
            },
        };
        self.listed.get_or_insert_default().push(listed);
        Ok(Some(expr))
    }

    /// What a column is called that is the whole row that a call in the select list gives, if
    /// `expr` is one: as the function.
    pub(super) fn name_of_listed(&self, expr: &Expr) -> Option<String> {
        let ExprKind::Row(row) = &expr.bare().kind else {
            return None;
        };
        let mut listed = self.listed.iter().flatten();
        let listed = listed.find(|listed| listed.name() == row.table)?;
        Some(listed.function.clone())
    }

    /// `(array)` after [`EXPANDING`]: each entry of it as `x`, and its place as `n`.
    pub(super) fn numbered(&mut self, at: Location) -> Result<DerivedRows, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let array = self.expr()?;
        self.expect_symbol(Symbol::Close, ")")?;
        let each = Function::plain(at, Spelling::Call, "unnest", vec![array]);
        let rows = DerivedRows::Functions(vec![each], Ordinality::Numbered);
        let first = TableRef {
            at,
            source: TableSource::Derived {
                rows,
                reach: Reach::Lateral,
                columns: ["x", "n"].map(Name::quoted).into(),
            },
            alias: Some(String::from("each")),
        };
        let query = every_row_of(first, at);
        Ok(DerivedRows::Query(Arc::from(query)))
    }

    /// The field that comes next, after a `.`, of `row`, which is in parentheses.
    pub(super) fn field_of(&mut self, row: Expr) -> Result<ExprKind, SqlError> {
        let at = row.at;
        let name = self.catalog_name()?;
        if let Some(table) = row_in_parentheses(&row) {
            let _new = self.mentions.fields.insert(name.folded.clone());
            return Ok(ExprKind::Column {
                table: Some(table),
                column: name,
            });
        }
        let mut row = row;
        while let ExprKind::Paren(inner) = row.kind {
            row = *inner;
        }
        let place = name.folded.strip_prefix('f');
        let place = place.and_then(|place| place.parse::<usize>().ok());
        if let ExprKind::Tuple(entries) = row.kind
            && let Some(entry) = place
                .and_then(|place| place.checked_sub(1))
                .and_then(|place| entries.into_iter().nth(place))
        {
            return Ok(ExprKind::Paren(Box::new(entry)));
        }
        Err(SqlError::unsupported(Construct::Expression, at))
    }
}
