//! Rows as one value: the text that SQL shows of one, the document that `to_jsonb(t)` makes of it,
//! and `jsonb_to_record` of a document.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, SortItem, ValueType, WhenClause};
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;
use leaph_gql::value::json::Json;

use super::expr::Scope;
use super::function::{call, json};
use super::shown::{Look, Shown};
use super::subquery::Given;
use super::table::{Column, Table};
use crate::error::{Construct, SqlError};
use crate::label::ranked;
use crate::syntax::ast as sql;

impl<'a> Scope<'a> {
    /// The table whose row `sql` is: `t.*`, or `t` where that is no column.
    pub(super) fn row_of(self, sql: &sql::Expr) -> Result<Option<&'a Table>, SqlError> {
        #[expect(clippy::wildcard_enum_match_arm, reason = "nothing else is a row")]
        match &sql.kind {
            sql::ExprKind::Paren(inner) => self.row_of(inner),
            sql::ExprKind::Row(table) => self.table(table).map(Some),
            sql::ExprKind::Column {
                table: None,
                column,
            } => {
                let is_column = match self.owner(None, column) {
                    Ok(owner) => owner.may_have(column),
                    Err(error) => matches!(error, SqlError::AmbiguousColumn(_)),
                };
                let table = sql::Qualifier {
                    schema: None,
                    table: column.folded.clone(),
                };
                Ok(if is_column {
                    None
                } else {
                    self.table(&table).ok()
                })
            }
            _ => Ok(None),
        }
    }

    /// The object of the columns of a row of `table`, or NULL where a join has found none.
    pub(super) fn document(table: &Table) -> Result<Expr, SqlError> {
        if let Some(value) = table.itself() {
            return Ok(value.read.clone());
        }
        let mut fields = Vec::new();
        for Column { name, read, look } in table.all_columns()? {
            fields.push(Expr::new(ExprKind::Literal(Value::Text(name))));
            fields.push(match look.shown {
                shown @ Shown::Object(_) => shown.of(read),
                Shown::Plain | Shown::Row | Shown::Rows | Shown::Own(_) => read,
            });
        }
        let whole = Expr::new(json(JsonFunction::BuildObject, fields));
        Ok(if_found(table.found(), whole))
    }

    /// `sql`, which is a row or an array of rows, with the object of its columns for each row.
    pub(super) fn documented(self, sql: &sql::Expr) -> Result<Expr, SqlError> {
        let refused = || SqlError::unsupported(Construct::Expression, sql.at);
        if let Some(table) = self.row_of(sql)? {
            return Self::document(table);
        }
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "of nothing else the columns are told apart"
        )]
        Ok(Expr::new(match &sql.kind {
            sql::ExprKind::Paren(inner) => return self.documented(inner),
            sql::ExprKind::Tuple(_) => {
                let Some(Fields::Stated(entries)) = self.fields(sql)? else {
                    return Err(refused());
                };
                return self.document_of(entries);
            }
            sql::ExprKind::Subquery(query) => {
                self.subqueries(sql)?
                    .scalar(query, self, Given::Documents)?
            }
            sql::ExprKind::Rows(query) => {
                self.subqueries(sql)?.array(query, self, Given::Documents)?
            }
            sql::ExprKind::Array(entries) => {
                let entries = entries.iter().map(|entry| self.named(entry));
                ExprKind::ListLiteral(entries.collect::<Result<_, _>>()?)
            }
            sql::ExprKind::Case {
                operand,
                whens,
                otherwise,
            } => self.case(operand.as_deref(), whens, otherwise.as_deref(), |result| {
                self.named(result)
            })?,
            sql::ExprKind::Function(function) => self.function_of_rows(function, sql)?,
            _ => return Err(refused()),
        }))
    }

    /// The object of `entries`, which are the values of a row that has no names for them.
    pub(super) fn document_of(self, entries: &[sql::Expr]) -> Result<Expr, SqlError> {
        let mut fields = Vec::new();
        for (place, entry) in (1_usize..).zip(entries) {
            let name = Value::Text(format!("f{place}"));
            fields.push(Expr::new(ExprKind::Literal(name)));
            fields.push(self.named(entry)?);
        }
        Ok(Expr::new(json(JsonFunction::BuildObject, fields)))
    }

    /// The values of the row that `sql` is, if it is one: of those that it states, or of the
    /// columns of a table.
    pub(super) fn fields(self, sql: &sql::Expr) -> Result<Option<Fields<'_>>, SqlError> {
        if let sql::ExprKind::Paren(inner) = &sql.kind {
            return self.fields(inner);
        }
        if let sql::ExprKind::Tuple(entries) = &sql.kind {
            // `ROW(t.*)` has each of the columns, and not the row as one value.
            if entries
                .iter()
                .any(|one| matches!(one.kind, sql::ExprKind::Row(_)))
            {
                return Err(SqlError::unsupported(Construct::Expression, sql.at));
            }
            return Ok(Some(Fields::Stated(entries)));
        }
        let Some(table) = self.row_of(sql)? else {
            return Ok(None);
        };
        let qualifier = if let sql::ExprKind::Row(qualifier) = &sql.kind {
            qualifier.clone()
        } else if let sql::ExprKind::Column { column, .. } = &sql.kind {
            sql::Qualifier {
                schema: None,
                table: column.folded.clone(),
            }
        } else {
            return Ok(None);
        };
        let columns = table.all_columns()?.into_iter().map(|column| {
            let column = sql::Name {
                folded: column.name.clone(),
                written: column.name,
            };
            let table = Some(qualifier.clone());
            sql::Expr {
                kind: sql::ExprKind::Column { table, column },
                at: sql.at,
            }
        });
        Ok(Some(Fields::Read {
            columns: columns.collect(),
            found: table.found(),
        }))
    }

    /// The text of the row that `sql` is, if it is one, or NULL where a join has found none.
    pub(super) fn record(self, sql: &sql::Expr) -> Result<Option<Expr>, SqlError> {
        let Some(fields) = self.fields(sql)? else {
            return Ok(None);
        };
        let values = fields.all().iter().map(|field| {
            let value = self.expr(field)?;
            let shown = self.shown(field);
            Ok::<_, SqlError>(if shown.is_changed() {
                shown.of(value)
            } else if self.digits(field) > Some(0) {
                self.written(field, value)
            } else {
                value
            })
        });
        let values = values.collect::<Result<_, _>>()?;
        let whole = Expr::new(call(PostgresFunction::Record.name(), values));
        Ok(Some(where_found([fields], whole)))
    }

    /// Whether `sql` is the row of a table.
    pub(super) fn is_row(self, sql: &sql::Expr) -> bool {
        self.row_of(sql).is_ok_and(|table| table.is_some())
    }

    /// Refuses `sql` where it is a row, whose place among others is not that of its text.
    pub(super) fn refuse_row(self, sql: &sql::Expr) -> Result<(), SqlError> {
        if self.shown(sql).is_of_rows() {
            return Err(SqlError::unsupported(Construct::Expression, sql.at));
        }
        Ok(())
    }

    /// What `keys` put others in the order of. The first value of a row that is another decides.
    pub(super) fn sorting(self, keys: &[sql::OrderKey]) -> Result<Vec<SortItem>, SqlError> {
        let mut items = Vec::with_capacity(keys.len());
        for key in keys {
            let fields = self.fields(&key.expr)?;
            let each = match &fields {
                Some(fields) => fields.all(),
                None => std::slice::from_ref(&key.expr),
            };
            for by in each {
                self.refuse_row(by)?;
                let value = self.expr(by)?;
                let value = ranked(value, self.type_of(by).as_ref());
                items.push(sort_item(value, key));
            }
        }
        Ok(items)
    }
}

/// `expr`, as `key` puts it in an order.
pub(super) const fn sort_item(expr: Expr, key: &sql::OrderKey) -> SortItem {
    SortItem {
        span: Span::DUMMY,
        expr,
        direction: key.direction,
        null_order: key.nulls,
    }
}

/// The values of a row.
pub(super) enum Fields<'a> {
    /// `(a, b, …)`
    Stated(&'a [sql::Expr]),
    /// Of a table.
    Read {
        /// The columns that it has.
        columns: Vec<sql::Expr>,
        /// What is NULL where a join has found no row, if one may find none.
        found: Option<Expr>,
    },
}

impl Fields<'_> {
    /// Whether they are the columns of a table.
    pub(super) const fn is_read(&self) -> bool {
        matches!(self, Self::Read { .. })
    }

    /// Each of them.
    pub(super) fn all(&self) -> &[sql::Expr] {
        match self {
            Self::Stated(all) => all,
            Self::Read { columns, .. } => columns,
        }
    }
}

/// `whole`, which is of `rows`, or NULL where a join has not found one of them.
pub(super) fn where_found<const N: usize>(rows: [Fields<'_>; N], whole: Expr) -> Expr {
    rows.into_iter().fold(whole, |whole, row| match row {
        Fields::Stated(_) => whole,
        Fields::Read { found, .. } => if_found(found, whole),
    })
}

/// `whole`, or NULL where what a join may not find, `found`, is.
fn if_found(found: Option<Expr>, whole: Expr) -> Expr {
    match found {
        None => whole,
        Some(found) => Expr::new(ExprKind::CaseSearched {
            when_clauses: vec![WhenClause {
                span: Span::DUMMY,
                condition: Expr::new(ExprKind::IsNotNull(Box::new(found))),
                result: whole,
            }],
            else_clause: None,
        }),
    }
}

/// The column `name` of type `value_type` of the object `row`.
pub(super) fn field(row: Expr, name: &sql::Name, value_type: &ValueType) -> Column {
    let key = Expr::new(ExprKind::Literal(Value::Text(name.folded.clone())));
    let value = |function| Expr::new(json(function, vec![row, key]));
    let cast = |value| {
        Expr::new(ExprKind::Cast {
            expr: Box::new(value),
            target: value_type.clone(),
        })
    };
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a column of any other type is read as a text"
    )]
    let read = match value_type {
        ValueType::Json => {
            let null = Expr::new(ExprKind::Literal(Value::Json(Json::null())));
            let part = value(JsonFunction::Get);
            Expr::new(ExprKind::NullIf(Box::new(part), Box::new(null)))
        }
        ValueType::List { .. } => cast(value(JsonFunction::FieldEntries)),
        _ => cast(value(JsonFunction::GetText)),
    };
    Column {
        name: name.folded.clone(),
        read,
        look: Look {
            value_type: Some(value_type.clone()),
            ..Look::PLAIN
        },
    }
}
