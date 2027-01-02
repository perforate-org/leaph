//! Several rows of `VALUES`, as one.
//!
//! They are bound with a `FOR` over records, and what is said of them is said of each once. A
//! statement for each row would be as long a plan as there are rows, and what reads a plan goes
//! through all that is in it more than once.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, SimpleQueryStatement, ValueType};
use leaph_gql::type_check::types::is_string_vt;

use super::expr::nullable;
use super::table::{Table, Written};
use super::{dml, returning, variable};
use crate::literal;

/// The variable that several rows are bound to.
const ROW: &str = "__row";

/// The values of `columns` of `table` that each of `rows` has, as those of a single row, and the
/// statement that binds the rows if they are several. They are left as they are where some leave a
/// column to its default and others do not.
pub(super) fn as_one(
    table: &Table,
    columns: &[(&Written, Option<ValueType>)],
    rows: Vec<dml::Given>,
) -> (Option<SimpleQueryStatement>, Vec<dml::Given>) {
    let is_alike = |pair: &[dml::Given]| match pair {
        [one, next] => one
            .iter()
            .map(Option::is_some)
            .eq(next.iter().map(Option::is_some)),
        _ => true,
    };
    if rows.len() <= 1 || !rows.windows(2).all(is_alike) {
        return (None, rows);
    }
    let reads = columns.iter().zip(rows.first().into_iter().flatten());
    let reads = reads.map(|((column, _), value)| {
        let read = |_: &Expr| ExprKind::PropertyAccess {
            expr: Box::new(variable(ROW.to_owned())),
            property: field(table, column),
        };
        value.as_ref().map(read).map(Expr::new)
    });
    let reads = reads.collect();
    let entry = |row: dml::Given| {
        let fields = columns
            .iter()
            .zip(row)
            .filter_map(|((column, declared), value)| {
                let declared = declared.as_ref();
                let value = typed(spelt(value?, declared), declared);
                Some((field(table, column), value))
            });
        Expr::new(ExprKind::RecordLiteral(fields.collect()))
    };
    let bound = returning::each(ROW.to_owned(), rows.into_iter().map(entry).collect());
    (Some(bound), vec![reads])
}

/// What the value of `column` of `table` is called in the record of a row: as the column is, unless
/// a property of the edges is called so as well.
fn field(table: &Table, column: &Written) -> String {
    let name = column.name();
    match column {
        Written::Property(_) => name.to_owned(),
        Written::Id | Written::Src | Written::Dst => {
            let is_taken = table
                .declared_properties()
                .iter()
                .any(|taken| taken == name);
            format!("{}{name}", if is_taken { "__" } else { "" })
        }
    }
}

/// `value`, or what it says as the type `declared` of the column it is for if it is a quoted literal
/// yet: whoever keeps it reads it, but not what looks for it or reads it before.
pub(super) fn spelt(value: Expr, declared: Option<&ValueType>) -> Expr {
    match declared.map(nullable).filter(|held| !is_string_vt(held)) {
        Some(declared) if matches!(value.kind, ExprKind::Literal(Value::Text(_))) => {
            literal::told(value, declared)
        }
        Some(_) | None => value,
    }
}

/// `value` with the type `declared` of the column it is for, if nothing else tells that a
/// parameter has it.
pub(super) fn typed(value: Expr, declared: Option<&ValueType>) -> Expr {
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
