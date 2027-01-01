//! `GRANT` and `REVOKE`, by the tables that the schema has.

use leaph_gql::ast::ElementKind;
use leaph_gql::type_check::PropertySchema;

use super::expr::Scope;
use super::table::{Implied, Table};
use crate::error::{Sought, SqlError};
use crate::granting::{Columns, Granting, On, Privilege, Share};
use crate::syntax::ast as sql;

/// Whether a privilege is to read a column or to write it, which the columns that are in every
/// table differ by.
#[derive(Clone, Copy)]
enum Use {
    Read,
    Add,
    Change,
}

/// What `grant` grants or takes back.
pub(crate) fn granting(
    grant: &sql::Grant,
    schema: &dyn PropertySchema,
) -> Result<Granting, SqlError> {
    let on = match &grant.on {
        sql::GrantOn::All => On::All(privileges(
            &grant.privileges,
            &|names, _| match names.first() {
                None => Ok(Columns::All),
                Some(name) => Err(SqlError::UnknownColumn {
                    table: None,
                    column: name.written.clone(),
                    sought: Sought::Alone,
                    at: name.at,
                }),
            },
        )?),
        sql::GrantOn::Tables(tables, condition) => {
            let shares = tables
                .iter()
                .map(|table| share(table, grant, condition.as_ref(), schema));
            On::Tables(shares.collect::<Result<_, _>>()?)
        }
    };
    Ok(Granting {
        action: grant.action,
        on,
        whom: grant.whom.clone(),
    })
}

/// What `grant` is of `named`, whose rows are to meet `condition`.
fn share(
    named: &sql::TableRef,
    grant: &sql::Grant,
    condition: Option<&sql::Expr>,
    schema: &dyn PropertySchema,
) -> Result<Share, SqlError> {
    let table = Table::changed(named, schema)?;
    let label = table.changed_label()?.to_owned();
    let (kind, known) = if table.is_edge() {
        (ElementKind::Edge, schema.edge_labels())
    } else {
        (ElementKind::Node, schema.node_labels())
    };
    if !known.contains(&label) {
        return Err(SqlError::UnknownTable(label));
    }
    let privileges = privileges(&grant.privileges, &|names, used| {
        columns(&table, names, used)
    })?;
    let row = table.bound_by(Share::ROW);
    let condition = condition.map(|condition| Scope::new(&[row]).expr(condition));
    Ok(Share {
        table: label,
        kind,
        privileges,
        condition: condition.transpose()?,
    })
}

/// Those that `defs` are, on the columns that `columns` makes of the names that each has.
fn privileges(
    defs: &[sql::PrivilegeDef],
    columns: &dyn Fn(&[sql::Name], Use) -> Result<Columns, SqlError>,
) -> Result<Vec<Privilege>, SqlError> {
    let select = |names: &[sql::Name]| columns(names, Use::Read).map(Privilege::Select);
    let insert = |names: &[sql::Name]| columns(names, Use::Add).map(Privilege::Insert);
    let update = |names: &[sql::Name]| columns(names, Use::Change).map(Privilege::Update);
    let mut privileges = Vec::with_capacity(defs.len());
    for def in defs {
        match def {
            sql::PrivilegeDef::All(names) => {
                privileges.extend([select(names)?, insert(names)?, update(names)?]);
                if names.is_empty() {
                    // Nothing deletes a column of a row.
                    privileges.push(Privilege::Delete);
                }
            }
            sql::PrivilegeDef::Select(names) => privileges.push(select(names)?),
            sql::PrivilegeDef::Insert(names) => privileges.push(insert(names)?),
            sql::PrivilegeDef::Update(names) => privileges.push(update(names)?),
            sql::PrivilegeDef::Delete => privileges.push(Privilege::Delete),
        }
    }
    Ok(privileges)
}

/// The columns of `table` that `names` are, all without any.
fn columns(table: &Table, names: &[sql::Name], used: Use) -> Result<Columns, SqlError> {
    if names.is_empty() {
        return Ok(Columns::All);
    }
    let mut columns = Vec::with_capacity(names.len());
    for name in names {
        let comes_along = match (table.implied(name), used) {
            (None, _) | (Some(_), Use::Change) | (Some(Implied::Kept), Use::Add) => false,
            (Some(_), Use::Read) | (Some(Implied::End), Use::Add) => true,
        };
        if !comes_along {
            columns.push(table.property(name)?);
        }
    }
    Ok(Columns::These(columns))
}
