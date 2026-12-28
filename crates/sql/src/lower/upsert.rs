//! `INSERT … ON CONFLICT`: rows that may be there already.
//!
//! All rows are of one GQL `INSERT … ON CONFLICT`, so that none sees what another does: several of
//! `VALUES` are first bound with a `FOR` over records. What a row would have added is the table
//! `excluded` to `DO UPDATE`.
//!
//! A subquery in `DO UPDATE` is asked before the `INSERT`, as those of an `UPDATE` are, for which
//! the row that is there already is found by its key first.

use leaph_gql::ast::{
    CmpOp, ConflictAction, Expr, ExprKind, InsertConflict, Overriding, PropertySetting, SetItem,
    SimpleQueryStatement, ValueType,
};
use leaph_gql::token::Span;

use super::expr::{Scope, compare};
use super::subquery::Subqueries;
use super::table::{Presence, Table, Written};
use super::{Nest, dml, returning, variable};
use crate::error::{Construct, SqlError};
use crate::syntax::ast as sql;

/// The variable that several rows are bound to.
const ROW: &str = "__row";

/// The variable that the row which is there already is bound to, where a subquery reads it.
const THERE: &str = "__there";

/// The statements that add `rows`, the values of `columns` of `table`, as `conflict` says.
pub(super) fn upsert(
    table: Table,
    (conflict, overriding): (&sql::OnConflict, Overriding),
    (columns, rows): (&[Written], Vec<dml::Given>),
    nest: Nest<'_>,
) -> Result<Vec<SimpleQueryStatement>, SqlError> {
    let schema = nest.schema;
    let refused = || SqlError::unsupported(Construct::Clause, conflict.at);
    let Some(label) = table.vertex_label() else {
        return Err(refused());
    };
    if overriding == Overriding::User {
        // It would be looked for by a value that it is not to have.
        return Err(refused());
    }
    let names = columns.iter().map(|column| match column {
        Written::Property(name) => Ok(name.clone()),
        Written::Id | Written::Src | Written::Dst => Err(refused()),
    });
    let names = names.collect::<Result<Vec<_>, _>>()?;
    let key = conflict.key.as_ref().map(|key| {
        let columns = match key {
            sql::ConflictKey::Columns(columns) => columns,
            sql::ConflictKey::Constraint(name) => {
                let key = schema.node_constraint(label, &name.folded);
                return key.ok_or_else(|| SqlError::NoConstraint {
                    table: table.name().to_owned(),
                    name: name.written.clone(),
                });
            }
        };
        let columns = columns.iter().map(|name| table.property(name));
        let columns = columns.collect::<Result<Vec<_>, _>>()?;
        let key = schema.node_unique_key(label, &columns);
        key.ok_or_else(|| SqlError::NotUnique {
            table: table.name().to_owned(),
            columns,
        })
    });
    let key = key.transpose()?;
    let (bound, given) = one_row(&table, &names, rows).ok_or_else(refused)?;
    let excluded = with_defaults(
        &given,
        schema.node_property_defaults(std::slice::from_ref(label)),
    );
    let tables = [table, Table::bound("excluded".to_owned(), excluded)];
    let mut asked = Vec::new();
    let (action, set) = match &conflict.action {
        sql::ConflictAction::Nothing => (ConflictAction::Nothing, Vec::new()),
        sql::ConflictAction::Update {
            assignments,
            filter,
        } => {
            let key = key.as_ref().ok_or_else(refused)?;
            let update = |tables: &[Table; 2], asking: &Subqueries<'_>| {
                let scope = Scope::new(tables).lowering(asking);
                let [table, _] = tables;
                let set = dml::assigned(table, assignments, scope, schema)?;
                let filter = filter.as_ref().map(|filter| scope.expr(filter));
                let filter = filter.transpose()?;
                Ok::<_, SqlError>((ConflictAction::Update { filter }, set))
            };
            let asking = Subqueries::new(nest);
            let own = update(&tables, &asking)?;
            if asking.is_empty() {
                own
            } else {
                let [table, excluded] = &tables;
                let there = table.bound_to(THERE.to_owned());
                asked = there.clone().into_match(
                    Some(by_key(key, &given).ok_or_else(refused)?),
                    Presence::Optional,
                );
                let asking = Subqueries::new(nest);
                let update = update(&[there, excluded.clone()], &asking)?;
                asked.extend(asking.into_calls());
                update
            }
        }
    };
    let [table, _] = tables;
    let properties = given.into_iter().map(|(name, value)| PropertySetting {
        span: Span::DUMMY,
        name,
        value,
    });
    let of_table = table.variable().to_owned();
    let set = set.into_iter().map(|(property, value)| SetItem::Property {
        span: Span::DUMMY,
        variable: of_table.clone(),
        property,
        value,
    });
    let conflict = InsertConflict {
        key,
        action,
        overriding,
    };
    let insert = table.into_upsert(properties.collect(), conflict, set.collect())?;
    let first = bound.into_iter().chain(asked);
    Ok(first.chain([insert]).collect())
}

/// Nothing, if `conflict` may be left out of an `INSERT` of rows of `table`, whose columns are
/// never unique, so that no row is there already.
pub(super) fn never(table: &Table, conflict: &sql::OnConflict) -> Result<(), SqlError> {
    let Some(key) = &conflict.key else {
        return match conflict.action {
            sql::ConflictAction::Nothing => Ok(()),
            sql::ConflictAction::Update { .. } => {
                Err(SqlError::unsupported(Construct::Clause, conflict.at))
            }
        };
    };
    let columns = match key {
        sql::ConflictKey::Columns(columns) => columns.iter(),
        sql::ConflictKey::Constraint(name) => {
            return Err(SqlError::NoConstraint {
                table: table.name().to_owned(),
                name: name.written.clone(),
            });
        }
    };
    let columns = columns.map(|name| Ok(table.written(name)?.name().to_owned()));
    Err(SqlError::NotUnique {
        table: table.name().to_owned(),
        columns: columns.collect::<Result<_, SqlError>>()?,
    })
}

/// Whether a row bound to [`THERE`] has the values of the columns `key` that `given` says; `None` if
/// one is left to its default.
fn by_key(key: &[String], given: &[(String, Expr)]) -> Option<Expr> {
    let same = key.iter().map(|column| {
        let (_, value) = given.iter().find(|(name, _)| name == column)?;
        let own = Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(variable(THERE.to_owned())),
            property: column.clone(),
        });
        Some(compare(own, CmpOp::Eq, value.clone()))
    });
    let same = same.collect::<Option<Vec<_>>>()?.into_iter();
    same.reduce(|all, next| Expr::new(ExprKind::And(Box::new(all), Box::new(next))))
}

/// The value that each of `names` has in any of `rows`, and the statement that binds the rows if
/// they are several; a name that is left to its default has none. `None` if some of the rows leave
/// it to that and others do not.
fn one_row(
    table: &Table,
    names: &[String],
    rows: Vec<dml::Given>,
) -> Option<(Option<SimpleQueryStatement>, Vec<(String, Expr)>)> {
    let stored = |row: dml::Given| {
        let values = names.iter().zip(row);
        let values = values.filter_map(|(name, value)| Some((name, table.stored(name, value?))));
        let values = values.map(|(name, value)| (name.clone(), value));
        values.collect::<Vec<_>>()
    };
    let mut rows: Vec<_> = rows.into_iter().map(stored).collect();
    if rows.len() <= 1 {
        return Some((None, rows.pop().unwrap_or_default()));
    }
    let named = |row: &[(String, Expr)]| row.iter().map(|(name, _)| name.clone()).collect();
    let first: Vec<String> = named(rows.first()?);
    if rows.iter().any(|row| {
        let names: Vec<String> = named(row);
        names != first
    }) {
        return None;
    }
    let entry = |row: Vec<(String, Expr)>| {
        let fields = row.into_iter().map(|(name, value)| {
            let value = typed(value, table.type_of_property(&name));
            (name, value)
        });
        Expr::new(ExprKind::RecordLiteral(fields.collect()))
    };
    let bound = returning::each(ROW.to_owned(), rows.into_iter().map(entry).collect());
    let reads = first.into_iter().map(|name| {
        let read = ExprKind::PropertyAccess {
            expr: Box::new(variable(ROW.to_owned())),
            property: name.clone(),
        };
        (name, Expr::new(read))
    });
    Some((Some(bound), reads.collect()))
}

/// `value` with the type `declared` of the column it is for, if nothing else tells that a
/// parameter has it.
fn typed(value: Expr, declared: Option<&ValueType>) -> Expr {
    let Some(target) = declared.filter(|_| matches!(value.kind, ExprKind::Parameter(_))) else {
        return value;
    };
    let target = if let ValueType::NotNull(inner) = target {
        inner.as_ref()
    } else {
        target
    };
    Expr::new(ExprKind::Cast {
        expr: Box::new(value),
        target: target.clone(),
    })
}

/// `given`, and the `defaults` of the columns that it says nothing of.
fn with_defaults(given: &[(String, Expr)], defaults: Vec<(String, Expr)>) -> Vec<(String, Expr)> {
    let is_left = |(name, _): &(String, Expr)| !given.iter().any(|(taken, _)| taken == name);
    let left = defaults.into_iter().filter(is_left);
    given.iter().cloned().chain(left).collect()
}
