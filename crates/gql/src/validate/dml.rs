use crate::ast::*;
use rapidhash::RapidHashSet;

use super::expr::validate_expr;
use super::{VResult, verr};

/// Checks `ins` and adds the variables it binds to `scope`.
///
/// A node whose variable is bound already, be it by the same statement, is that node and no new
/// one: it may only be named. An edge is always new.
pub(super) fn validate_insert(
    ins: &InsertStatement,
    scope: &mut RapidHashSet<String>,
    graph_scope: &RapidHashSet<String>,
) -> VResult {
    if ins.patterns.is_empty() {
        return Err(verr("INSERT must have at least one pattern"));
    }
    for path in &ins.patterns {
        for element in &path.elements {
            let InsertElement::Node(node) = element else {
                continue;
            };
            validate_property_settings(&node.properties, scope, graph_scope)?;
            bind_node("INSERT", node, scope)?;
        }
        for element in &path.elements {
            let InsertElement::Edge(edge) = element else {
                continue;
            };
            validate_property_settings(&edge.properties, scope, graph_scope)?;
            if let Some(variable) = &edge.variable
                && !scope.insert(variable.clone())
            {
                return Err(verr(&format!(
                    "INSERT edge variable '{variable}' is bound already"
                )));
            }
        }
    }
    Ok(())
}

/// Binds the variable of `node`, which `statement` inserts if it is new. One that is bound
/// already is an endpoint, and what the statement says of it more would be lost.
fn bind_node(
    statement: &str,
    node: &InsertNodePattern,
    scope: &mut RapidHashSet<String>,
) -> VResult {
    if let Some(variable) = &node.variable
        && !scope.insert(variable.clone())
        && !(node.labels.is_empty() && node.properties.is_empty())
    {
        return Err(verr(&format!(
            "{statement} gives labels or properties to '{variable}', which is bound already"
        )));
    }
    Ok(())
}

/// Validates a `MERGE`. Its pattern either matches or is inserted as a whole, so a property in it
/// reads the incoming row alone; its actions read the variables of the pattern too.
#[cfg(feature = "cypher")]
pub(super) fn validate_merge(
    merge: &MergeStatement,
    scope: &mut RapidHashSet<String>,
    graph_scope: &RapidHashSet<String>,
) -> VResult {
    let incoming = scope.clone();
    if let MergeBy::Conflict(conflict) = &merge.by {
        validate_conflict(merge, conflict, &incoming)?;
    }
    for element in &merge.pattern.elements {
        match element {
            InsertElement::Node(node) => {
                validate_property_settings(&node.properties, &incoming, graph_scope)?;
                bind_node("MERGE", node, scope)?;
            }
            InsertElement::Edge(edge) => {
                validate_property_settings(&edge.properties, &incoming, graph_scope)?;
                if let Some(variable) = &edge.variable
                    && !scope.insert(variable.clone())
                {
                    return Err(verr(&format!(
                        "MERGE edge variable '{variable}' is bound already"
                    )));
                }
            }
        }
    }
    for items in [&merge.on_match, &merge.on_create] {
        // An action it does not have sets nothing.
        if !items.is_empty() {
            validate_set_vars(items, scope, graph_scope)?;
        }
    }
    merge
        .filter()
        .map_or(Ok(()), |filter| validate_expr(filter, scope, graph_scope))
}

/// Validates what `merge`, an `INSERT … ON CONFLICT`, inserts, where `incoming` is bound: one new
/// node with a label. What it updates is that node.
#[cfg(feature = "cypher")]
fn validate_conflict(
    merge: &MergeStatement,
    conflict: &InsertConflict,
    incoming: &RapidHashSet<String>,
) -> VResult {
    let [InsertElement::Node(node)] = merge.pattern.elements.as_slice() else {
        return Err(verr("INSERT … ON CONFLICT inserts one node"));
    };
    let is_new = |variable: &String| !incoming.contains(variable);
    if node.labels.is_empty() || !node.variable.as_ref().is_none_or(is_new) {
        return Err(verr("INSERT … ON CONFLICT inserts a new node with a label"));
    }
    if matches!(conflict.action, ConflictAction::Update { .. }) && conflict.key.is_none() {
        return Err(verr("ON CONFLICT DO UPDATE goes by one key"));
    }
    let is_of_node = |item: &SetItem| {
        let (SetItem::Property { variable, .. }
        | SetItem::AllProperties { variable, .. }
        | SetItem::Label { variable, .. }) = item;
        node.variable.as_ref() == Some(variable)
    };
    if !merge.on_match.iter().all(is_of_node) {
        return Err(verr("ON CONFLICT DO UPDATE sets the node that is there"));
    }
    Ok(())
}

fn validate_property_settings(
    settings: &[PropertySetting],
    scope: &RapidHashSet<String>,
    graph_scope: &RapidHashSet<String>,
) -> VResult {
    settings
        .iter()
        .try_for_each(|setting| validate_expr(&setting.value, scope, graph_scope))
}

/// Whether `value` is sure to be a map.
fn is_map(value: &Expr) -> bool {
    #[cfg(feature = "cypher")]
    if let ExprKind::FunctionCall { name, distinct, .. } = &value.kind {
        return CypherFunction::of_call(name, *distinct) == Some(CypherFunction::Properties);
    }
    matches!(
        value.kind,
        ExprKind::RecordLiteral(_) | ExprKind::RecordConstructor(_)
    )
}

pub(super) fn validate_set_items(items: &[SetItem]) -> VResult {
    if items.is_empty() {
        return Err(verr("SET must have at least one item"));
    }
    Ok(())
}

pub(super) fn validate_set_vars(
    items: &[SetItem],
    scope: &RapidHashSet<String>,
    graph_scope: &RapidHashSet<String>,
) -> VResult {
    validate_set_items(items)?;
    for item in items {
        match item {
            SetItem::Property {
                variable, value, ..
            } => {
                if !scope.contains(variable) {
                    return Err(verr(&format!(
                        "SET target variable '{variable}' is not bound in scope"
                    )));
                }
                validate_expr(value, scope, graph_scope)?;
            }
            SetItem::AllProperties {
                variable,
                value,
                write,
                ..
            } => {
                // ISO/IEC 39075:2024 13.3: a `<set all properties item>` is
                // `= <left brace> [ <property key value pair list> ] <right brace>`, i.e. a property
                // map literal, not an arbitrary value expression. The Cypher `+=` merge takes any
                // map value, such as a parameter, and a replacement what Cypher's `properties` gives.
                if *write == PropertyMapWrite::Replace && !is_map(value) {
                    return Err(verr(
                        "SET: replacing all properties requires a property map '{ … }' after '='",
                    ));
                }
                if !scope.contains(variable) {
                    return Err(verr(&format!(
                        "SET target variable '{variable}' is not bound in scope"
                    )));
                }
                validate_expr(value, scope, graph_scope)?;
            }
            SetItem::Label { variable, .. } => {
                if !scope.contains(variable) {
                    return Err(verr(&format!(
                        "SET target variable '{variable}' is not bound in scope"
                    )));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn validate_remove_items(items: &[RemoveItem]) -> VResult {
    if items.is_empty() {
        return Err(verr("REMOVE must have at least one item"));
    }
    Ok(())
}

pub(super) fn validate_remove_vars(items: &[RemoveItem], scope: &RapidHashSet<String>) -> VResult {
    validate_remove_items(items)?;
    for item in items {
        let variable = match item {
            RemoveItem::Property { variable, .. } => variable,
            RemoveItem::Label { variable, .. } => variable,
        };
        if !scope.contains(variable) {
            return Err(verr(&format!(
                "REMOVE target variable '{variable}' is not bound in scope"
            )));
        }
    }
    Ok(())
}

pub(super) fn validate_delete(del: &DeleteStatement) -> VResult {
    if del.items.is_empty() {
        return Err(verr("DELETE must have at least one target"));
    }
    Ok(())
}

pub(super) fn validate_delete_vars(
    del: &DeleteStatement,
    scope: &RapidHashSet<String>,
    graph_scope: &RapidHashSet<String>,
) -> VResult {
    validate_delete(del)?;
    for item in &del.items {
        validate_expr(item, scope, graph_scope)?;
    }
    for item in &del.items {
        let ExprKind::Variable(var) = &item.kind else {
            return Err(verr("DELETE takes the variable of a node or an edge"));
        };
        if !scope.contains(var) {
            return Err(verr(&format!(
                "DELETE target variable '{var}' is not bound in scope"
            )));
        }
    }
    Ok(())
}
