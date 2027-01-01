//! What the names in a Cypher query stand for.
//!
//! GQL has a name that two patterns give to things of two kinds stand for nothing, which is a
//! query without rows. Cypher has it that such a query is wrong, and so is one that creates what is
//! there already.

use std::collections::BTreeMap;

use crate::ast::{
    ExprKind, InsertElement, InsertPathPattern, LinearQueryStatement, MatchStatement,
    PathPatternExpr, PathPrimary, ReturnBody, ReturnItem, SimpleQueryStatement,
};
use crate::error::GqlError;

/// What a name stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Node,
    Edge,
    /// The list of the edges of a repetition.
    Edges,
    Path,
    /// A value that is no part of a graph.
    Value,
    /// What the text alone does not tell.
    Untold,
}

impl Kind {
    const fn describe(self) -> &'static str {
        match self {
            Self::Node => "a node",
            Self::Edge => "a relationship",
            Self::Edges => "a list of relationships",
            Self::Path => "a path",
            Self::Value => "a value",
            Self::Untold => "something else",
        }
    }

    /// Whether what this is could be met as a `wanted`.
    fn can_be(self, wanted: Self) -> bool {
        // A list that is written out may be one of relationships.
        self == wanted || self == Self::Untold || (self, wanted) == (Self::Value, Self::Edges)
    }

    /// What `item` stands for, by what `names` do.
    fn of(item: &ReturnItem, names: &Names) -> Self {
        match &item.expr.kind {
            ExprKind::Variable(name) => names.0.get(name).copied().unwrap_or(Self::Untold),
            ExprKind::ListLiteral(_) | ExprKind::RecordLiteral(_) => Self::Value,
            ExprKind::Literal(value) if *value != crate::Value::Null => Self::Value,
            _ => Self::Untold,
        }
    }
}

/// What each name so far stands for.
#[derive(Default)]
struct Names(BTreeMap<String, Kind>);

/// Refuses `parts`, those of one query in Cypher, if a name stands for two things in it.
///
/// # Errors
///
/// [`GqlError::Validation`] with the name.
pub(super) fn check(parts: &[LinearQueryStatement]) -> Result<(), GqlError> {
    let mut names = Names::default();
    for part in parts {
        for clause in &part.parts {
            names.clause(clause)?;
        }
        names.project(part);
    }
    Ok(())
}

impl Names {
    fn clause(&mut self, clause: &SimpleQueryStatement) -> Result<(), GqlError> {
        match clause {
            SimpleQueryStatement::Match(matched) => self.matched(matched),
            SimpleQueryStatement::Insert(insert) => {
                insert.patterns.iter().try_for_each(|path| self.made(path))
            }
            SimpleQueryStatement::Merge(merge) => self.made(&merge.pattern),
            SimpleQueryStatement::For(each) => {
                self.fresh(&each.variable, Kind::Untold);
                Ok(())
            }
            SimpleQueryStatement::Let(bound) => {
                for binding in &bound.bindings {
                    let is_path = matches!(binding.value.kind, ExprKind::PathConstructor { .. });
                    if is_path {
                        self.path(&binding.variable)?;
                    } else {
                        self.fresh(&binding.variable, Kind::Untold);
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Has `name` stand for a `kind` from here on, whatever it did.
    fn fresh(&mut self, name: &str, kind: Kind) {
        let _before = self.0.insert(name.to_owned(), kind);
    }

    /// Has `name` stand for a `wanted`, or go on to.
    fn meet(&mut self, name: Option<&String>, wanted: Kind) -> Result<(), GqlError> {
        let Some(name) = name else {
            return Ok(());
        };
        match self.0.get(name) {
            Some(kind) if kind.can_be(wanted) => {}
            Some(kind) => {
                let (is, wanted) = (kind.describe(), wanted.describe());
                let why = format!("`{name}` is {is} and not {wanted}");
                return Err(GqlError::Validation(why));
            }
            None => self.fresh(name, wanted),
        }
        Ok(())
    }

    /// Has `name` stand for a path, which no name does twice.
    fn path(&mut self, name: &String) -> Result<(), GqlError> {
        if self.0.contains_key(name) {
            return Err(bound(name));
        }
        self.fresh(name, Kind::Path);
        Ok(())
    }

    fn matched(&mut self, matched: &MatchStatement) -> Result<(), GqlError> {
        for path in &matched.pattern.paths {
            path.variable
                .iter()
                .try_for_each(|variable| self.path(variable))?;
            self.within(&path.expr)?;
        }
        Ok(())
    }

    fn within(&mut self, path: &PathPatternExpr) -> Result<(), GqlError> {
        let terms = match path {
            PathPatternExpr::Term(term) => std::slice::from_ref(term),
            PathPatternExpr::MultisetAlternation(terms) | PathPatternExpr::PatternUnion(terms) => {
                terms
            }
        };
        for factor in terms.iter().flat_map(|term| &term.factors) {
            match &factor.primary {
                PathPrimary::Node(node) => self.meet(node.variable.as_ref(), Kind::Node)?,
                PathPrimary::Edge(edge) => {
                    let wanted = factor
                        .quantifier
                        .as_ref()
                        .map_or(Kind::Edge, |_| Kind::Edges);
                    self.meet(edge.variable.as_ref(), wanted)?;
                }
                // What is repeated in parentheses has names for lists, which Cypher lets nobody
                // meet again.
                PathPrimary::Parenthesized { expr, .. } if factor.quantifier.is_none() => {
                    self.within(expr)?;
                }
                PathPrimary::Parenthesized { .. } | PathPrimary::Simplified(_) => {}
            }
        }
        Ok(())
    }

    /// Takes in what `path` creates, or may: a node that is there already is none by itself.
    fn made(&mut self, path: &InsertPathPattern) -> Result<(), GqlError> {
        if let [InsertElement::Node(node)] = path.elements.as_slice()
            && let Some(name) = &node.variable
            && self.0.contains_key(name)
        {
            return Err(bound(name));
        }
        path.elements.iter().try_for_each(|element| match element {
            InsertElement::Node(node) => self.meet(node.variable.as_ref(), Kind::Node),
            InsertElement::Edge(edge) => self.meet(edge.variable.as_ref(), Kind::Edge),
        })
    }

    /// Goes on with the names that the `WITH` at the end of `part` gives.
    fn project(&mut self, part: &LinearQueryStatement) {
        let Some(crate::ast::ResultStatement::Return(result)) = &part.result else {
            return;
        };
        if let ReturnBody::Items { items, .. } = &result.body {
            let named = items.iter().filter_map(|item| {
                let name = match (&item.alias, &item.expr.kind) {
                    (Some(alias), _) => alias,
                    (None, ExprKind::Variable(name)) => name,
                    (None, _) => return None,
                };
                Some((name.clone(), Kind::of(item, self)))
            });
            self.0 = named.collect();
        }
    }
}

fn bound(name: &str) -> GqlError {
    GqlError::Validation(format!("`{name}` is already bound"))
}

#[cfg(test)]
mod tests {
    use crate::parser::parse_cypher;

    fn wrong(text: &str) -> String {
        match parse_cypher(text) {
            Ok(_) => panic!("{text} is read"),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn a_name_stands_for_things_of_one_kind() {
        for (text, why) in [
            (
                "MATCH ()-[r]-() MATCH (r) RETURN r",
                "`r` is a relationship and not a node",
            ),
            (
                "MATCH (r)-[r]-() RETURN r",
                "`r` is a node and not a relationship",
            ),
            (
                "MATCH (r)-[r*]-() RETURN r",
                "`r` is a node and not a list of relationships",
            ),
            (
                "MATCH (a)-[r*]-(b) MATCH (r) RETURN r",
                "`r` is a list of relationships and not a node",
            ),
            (
                "MATCH r = ()--() MATCH (r) RETURN r",
                "`r` is a path and not a node",
            ),
            (
                "WITH true AS n MATCH (n) RETURN n",
                "`n` is a value and not a node",
            ),
            (
                "MATCH (n) WITH [n] AS m MATCH (m) RETURN m",
                "`m` is a value and not a node",
            ),
            (
                "MATCH (n) WITH n AS m MATCH ()-[m]-() RETURN m",
                "`m` is a node and not a relationship",
            ),
            (
                "MATCH (p) MATCH p = ()--() RETURN p",
                "`p` is already bound",
            ),
            ("MATCH p = (p)--() RETURN p", "`p` is a path and not a node"),
            ("MATCH (p) CREATE p = (a)-[:R]->(b)", "`p` is already bound"),
            ("MATCH (a) CREATE (a)", "`a` is already bound"),
            ("MATCH (a) MERGE (a)", "`a` is already bound"),
            (
                "MATCH ()-[a]-() CREATE (a)-[:R]->(b)",
                "`a` is a relationship and not a node",
            ),
        ] {
            let said = wrong(text);
            assert!(said.ends_with(why), "{text}: {said}");
        }
    }

    #[test]
    fn a_name_may_come_again() {
        for text in [
            "MATCH (a)-[r]-(b) MATCH (b)-[r]-(a) RETURN r",
            "MATCH (a)-[r]-(b) WITH a AS r MATCH (r) RETURN r",
            "MATCH (a)-[r]-(b) WITH * MATCH (a)-[q]-(b) RETURN r",
            "MATCH (a), (b) CREATE (a)-[r:R]->(b)",
            "MATCH (a), (b) CREATE p = (a)-[r:R]->(b) RETURN p",
            "WITH null AS n OPTIONAL MATCH (n) RETURN n",
            "UNWIND [1] AS n WITH n AS m MATCH (n) RETURN n",
            "MATCH ()-[r]-() WITH [r] AS rs MATCH ()-[rs*]-() RETURN rs",
            "MATCH (n) WITH collect(n) AS all UNWIND all AS n MATCH (n)--(m) RETURN m",
        ] {
            assert!(parse_cypher(text).is_ok(), "{text}");
        }
    }
}
