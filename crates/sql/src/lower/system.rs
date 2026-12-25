//! Which statements read the tables of the system, and which of them.

use leaph_gql::type_check::PropertySchema;

use crate::catalog::{self, Namespace, SystemTable};
use crate::error::SqlError;
use crate::syntax::ast as sql;

/// The table of the system that `label` names, in `graph` when the statement says so, if it names
/// one: the tables that `schema` declares go before those of `pg_catalog`.
pub(super) fn named(
    graph: Option<&str>,
    label: &sql::Name,
    schema: &dyn PropertySchema,
) -> Result<Option<&'static SystemTable>, SqlError> {
    let Some(graph) = graph else {
        let is_named = |known: String| label.names(&known);
        let is_own = schema.node_labels().into_iter().any(is_named)
            || schema.edge_labels().into_iter().any(is_named);
        let found = catalog::named(Namespace::System, &label.folded);
        return Ok(found.filter(|_| !is_own));
    };
    let Some(namespace) = Namespace::named(graph) else {
        return Ok(None);
    };
    match catalog::named(namespace, &label.folded) {
        Some(table) => Ok(Some(table)),
        None => Err(SqlError::UnknownTable(label.written.clone())),
    }
}
