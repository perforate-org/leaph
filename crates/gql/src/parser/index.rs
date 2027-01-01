//! `CREATE` and `DROP` of `INDEX` and `CONSTRAINT`.

use crate::Value;
use crate::ast::{
    CreateIndex, DropIndex, EdgePattern, ExprKind, IndexKind, IndexStatement, IndexedElements,
    NodePattern,
};
use crate::error::GqlError;
use crate::token::Token;
use crate::types::{EdgeDirection, LabelExpr};

use super::Parser;

/// Which variables an index is to be told by after its pattern.
struct Bound {
    elements: IndexedElements,
    /// The node whose edges it is of, by itself.
    owner: Option<String>,
    /// The element whose property it is of.
    element: String,
}

impl Parser<'_> {
    /// Whether the next statement makes or drops an index or a constraint.
    pub(super) fn at_index_statement(&self) -> bool {
        let is_change = self.at_keyword("CREATE") || self.at_keyword("DROP");
        let of_index = self.at_keyword_ahead(1, "INDEX") || self.at_keyword_ahead(1, "CONSTRAINT");
        let is_named = self.at_keyword_ahead(1, "TEXT") || self.at_keyword_ahead(1, "VECTOR");
        is_change && (of_index || is_named && self.at_keyword_ahead(2, "INDEX"))
    }

    /// Parses such a statement.
    pub(super) fn parse_index_statement(&mut self) -> Result<IndexStatement, GqlError> {
        let start = self.save();
        let is_new = self.eat_keyword("CREATE");
        if !is_new {
            self.expect_keyword("DROP")?;
        }
        let kind = if self.eat_keyword("CONSTRAINT") {
            IndexKind::Unique
        } else {
            let kind = if self.eat_keyword("TEXT") {
                IndexKind::Text
            } else if self.eat_keyword("VECTOR") {
                IndexKind::Vector
            } else {
                IndexKind::Index
            };
            self.expect_keyword("INDEX")?;
            kind
        };
        let name = self.expect_ident_non_reserved()?;
        Ok(if is_new {
            let if_not_exists = self.parse_if_not_exists()?;
            self.expect_keyword("FOR")?;
            let bound = self.parse_indexed_pattern()?;
            let property = match kind {
                IndexKind::Index => self.parse_index_target(&bound)?,
                IndexKind::Text => {
                    self.refuse_edges(&bound, "a text index is of nodes")?;
                    self.parse_index_target(&bound)?
                }
                IndexKind::Vector => {
                    self.refuse_edges(&bound, "a vector index is of nodes")?;
                    self.parse_index_target(&bound)?
                }
                IndexKind::Unique => self.parse_unique_target(&bound)?,
            };
            let beside = match kind {
                IndexKind::Text | IndexKind::Vector => self.parse_beside(&bound)?,
                IndexKind::Index | IndexKind::Unique => Vec::new(),
            };
            let options = match kind {
                IndexKind::Vector => self.parse_index_options()?,
                IndexKind::Index | IndexKind::Text | IndexKind::Unique => Vec::new(),
            };
            IndexStatement::Create(CreateIndex {
                span: self.span_since(start),
                kind,
                name,
                if_not_exists,
                elements: bound.elements,
                property,
                beside,
                options,
            })
        } else {
            let if_exists = self.parse_if_exists()?;
            IndexStatement::Drop(DropIndex {
                span: self.span_since(start),
                kind,
                name,
                if_exists,
            })
        })
    }

    /// Parses `(n:Label)`, `()-[e:Label]->()` in any direction, or
    /// `(u)-[e:Label]->()` or `(u)<-[e:Label]-()`.
    fn parse_indexed_pattern(&mut self) -> Result<Bound, GqlError> {
        let first = self.parse_node_pattern()?;
        if self.at_keyword("ON") || self.at_keyword("REQUIRE") {
            let (element, label) = self.node_of(first)?;
            return Ok(Bound {
                elements: IndexedElements::Nodes { label },
                owner: None,
                element,
            });
        }
        let edge = self.parse_full_edge_pattern()?;
        let direction = edge.direction;
        let (element, label) = self.edge_of(edge)?;
        let last = self.parse_node_pattern()?;
        if !is_bare(&first) || !is_bare(&last) || last.variable.is_some() {
            return Err(self.error(
                "the nodes of an indexed edge have no label, no property and no condition",
            ));
        }
        let elements = match (&first.variable, direction) {
            (None, direction) => IndexedElements::Edges { label, direction },
            (Some(_), EdgeDirection::PointingRight | EdgeDirection::PointingLeft) => {
                IndexedElements::EdgesOfNode { label, direction }
            }
            (Some(_), _) => {
                return Err(self.error(
                    "the edges that a node has an index of leave it or come to it: write -> or <-",
                ));
            }
        };
        Ok(Bound {
            elements,
            owner: first.variable,
            element,
        })
    }

    /// The variable and the label of `node`, which has nothing else.
    fn node_of(&self, node: NodePattern) -> Result<(String, String), GqlError> {
        let is_plain = node.properties.is_empty() && node.where_clause.is_none();
        match (node.variable, node.label) {
            (Some(variable), Some(LabelExpr::Name(label))) if is_plain => Ok((variable, label)),
            _ => Err(self.error("an indexed node is written (n:Label)")),
        }
    }

    /// The variable and the label of `edge`, which has nothing else.
    fn edge_of(&self, edge: EdgePattern) -> Result<(String, String), GqlError> {
        let is_plain =
            edge.properties.is_empty() && edge.where_clause.is_none() && edge.cost.is_none();
        match (edge.variable, edge.label) {
            (Some(variable), Some(LabelExpr::Name(label))) if is_plain => Ok((variable, label)),
            _ => Err(self.error("an indexed edge is written [e:Label]")),
        }
    }

    /// Parses `ON (n.property)`, or `ON (u, e.property)` where `u` has the edges.
    fn parse_index_target(&mut self, bound: &Bound) -> Result<Vec<String>, GqlError> {
        self.expect_keyword("ON")?;
        self.expect_token(&Token::LParen)?;
        if let Some(owner) = &bound.owner {
            self.expect_variable(owner)?;
            self.expect_token(&Token::Comma)?;
        }
        let property = self.parse_indexed_property(bound)?;
        self.expect_token(&Token::RParen)?;
        Ok(property)
    }

    /// Parses `[WITH [n.property, …]]`.
    fn parse_beside(&mut self, bound: &Bound) -> Result<Vec<Vec<String>>, GqlError> {
        let mut beside = Vec::new();
        if !self.eat_keyword("WITH") {
            return Ok(beside);
        }
        self.expect_token(&Token::LBracket)?;
        loop {
            beside.push(self.parse_indexed_property(bound)?);
            if !self.eat_token(&Token::Comma) {
                break;
            }
        }
        self.expect_token(&Token::RBracket)?;
        Ok(beside)
    }

    /// Parses `[OPTIONS {name: literal, …}]`, each name once.
    fn parse_index_options(&mut self) -> Result<Vec<(String, Value)>, GqlError> {
        let mut options: Vec<(String, Value)> = Vec::new();
        if !self.eat_keyword("OPTIONS") {
            return Ok(options);
        }
        self.expect_token(&Token::LBrace)?;
        while !self.at_token(&Token::RBrace) {
            let name = self.expect_ident()?;
            if options.iter().any(|(other, _)| *other == name) {
                return Err(self.error(format!("the option {name} is given twice")));
            }
            self.expect_token(&Token::Colon)?;
            let ExprKind::Literal(value) = self.parse_expr()?.kind else {
                return Err(self.error(format!("the option {name} is a literal")));
            };
            options.push((name, value));
            if !self.eat_token(&Token::Comma) {
                break;
            }
        }
        self.expect_token(&Token::RBrace)?;
        Ok(options)
    }

    /// Fails with `reason` unless `bound` is of nodes.
    fn refuse_edges(&self, bound: &Bound, reason: &str) -> Result<(), GqlError> {
        match bound.elements {
            IndexedElements::Nodes { .. } => Ok(()),
            IndexedElements::Edges { .. } | IndexedElements::EdgesOfNode { .. } => {
                Err(self.error(reason))
            }
        }
    }

    /// Parses `REQUIRE n.property IS UNIQUE`.
    fn parse_unique_target(&mut self, bound: &Bound) -> Result<Vec<String>, GqlError> {
        self.refuse_edges(bound, "a uniqueness constraint is of nodes")?;
        self.expect_keyword("REQUIRE")?;
        let property = self.parse_indexed_property(bound)?;
        self.expect_keyword("IS")?;
        self.expect_keyword("UNIQUE")?;
        Ok(property)
    }

    /// Parses `n.property`, or a longer path into a record.
    fn parse_indexed_property(&mut self, bound: &Bound) -> Result<Vec<String>, GqlError> {
        self.expect_variable(&bound.element)?;
        self.expect_token(&Token::Dot)?;
        let mut path = vec![self.expect_ident()?];
        while self.eat_token(&Token::Dot) {
            path.push(self.expect_ident()?);
        }
        Ok(path)
    }

    /// Takes the variable `name`, which the pattern bound.
    fn expect_variable(&mut self, name: &str) -> Result<(), GqlError> {
        let start = self.save();
        if self.expect_ident()? == name {
            return Ok(());
        }
        self.restore(start);
        Err(self.expected(&format!("the variable {name}")))
    }
}

/// Whether `node` is `()` or `(n)`.
fn is_bare(node: &NodePattern) -> bool {
    node.label.is_none() && node.properties.is_empty() && node.where_clause.is_none()
}

#[cfg(test)]
mod tests {
    use crate::Value;
    use crate::ast::{CreateIndex, IndexKind, IndexStatement, IndexedElements};
    use crate::parser::parse_index_statements;
    use crate::types::EdgeDirection;

    fn one(text: &str) -> IndexStatement {
        let mut statements = parse_index_statements(text).unwrap().unwrap();
        assert_eq!(statements.len(), 1, "{text}");
        statements.remove(0)
    }

    fn created(text: &str) -> CreateIndex {
        match one(text) {
            IndexStatement::Create(create) => create,
            IndexStatement::Drop(drop) => panic!("{drop:?}"),
        }
    }

    #[test]
    fn an_index_is_of_nodes_of_edges_or_of_the_edges_of_each_node() {
        let label = || "L".to_owned();
        let edges = |direction| IndexedElements::Edges {
            label: label(),
            direction,
        };
        for (text, elements, property) in [
            (
                "CREATE INDEX i FOR (n:L) ON (n.p)",
                IndexedElements::Nodes { label: label() },
                vec!["p"],
            ),
            (
                "create index i for ()-[e:L]->() on (e.p.q)",
                edges(EdgeDirection::PointingRight),
                vec!["p", "q"],
            ),
            (
                "CREATE INDEX i /* both */ FOR ()<-[e:L]-() ON (e.p)",
                edges(EdgeDirection::PointingLeft),
                vec!["p"],
            ),
            (
                "CREATE INDEX i FOR ()~[e:L]~() ON (e.p)",
                edges(EdgeDirection::Undirected),
                vec!["p"],
            ),
            (
                "CREATE INDEX i FOR (u)-[e:L]->() ON (u, e.p)",
                IndexedElements::EdgesOfNode {
                    label: label(),
                    direction: EdgeDirection::PointingRight,
                },
                vec!["p"],
            ),
            (
                "CREATE INDEX i FOR (u)<-[e:L]-() ON (u, e.p)",
                IndexedElements::EdgesOfNode {
                    label: label(),
                    direction: EdgeDirection::PointingLeft,
                },
                vec!["p"],
            ),
        ] {
            let create = created(text);
            assert_eq!(create.elements, elements, "{text}");
            assert_eq!(create.property, property, "{text}");
            assert_eq!((create.kind, create.name.as_str()), (IndexKind::Index, "i"));
            assert!(!create.if_not_exists, "{text}");
        }
        let quoted = created("CREATE INDEX `my index` IF NOT EXISTS FOR (n:`a b`) ON (n.`c d`)");
        assert_eq!(quoted.name, "my index");
        assert!(quoted.if_not_exists);
        assert_eq!(quoted.property, ["c d"]);
    }

    #[test]
    fn a_constraint_is_of_nodes() {
        let text = "CREATE CONSTRAINT c IF NOT EXISTS FOR (n:L) REQUIRE n.p IS UNIQUE";
        let create = created(text);
        assert_eq!(create.kind, IndexKind::Unique);
        assert!(create.if_not_exists);
        assert_eq!(create.property, ["p"]);
        assert_eq!((create.span.start, create.span.end), (0, text.len()));
    }

    #[test]
    fn a_text_index_is_of_nodes() {
        let create = created("create text index t if not exists for (n:L) on (n.p)");
        assert_eq!((create.kind, create.name.as_str()), (IndexKind::Text, "t"));
        assert!(create.if_not_exists);
        let label = "L".to_owned();
        assert_eq!(create.elements, IndexedElements::Nodes { label });
        assert_eq!(create.property, ["p"]);
        assert_eq!(created("CREATE INDEX text FOR (n:L) ON (n.p)").name, "text");
    }

    #[test]
    fn a_vector_index_says_what_it_keeps_and_how() {
        let create = created("CREATE VECTOR INDEX v FOR (n:L) ON (n.p)");
        assert_eq!(
            (create.kind, create.name.as_str()),
            (IndexKind::Vector, "v")
        );
        assert_eq!(create.property, ["p"]);
        assert!(create.beside.is_empty() && create.options.is_empty());
        let create = created(
            "create vector index v if not exists for (n:L) on (n.p) with [n.a, n.b.c] \
             options {dimensions: 3, similarity: 'dot'}",
        );
        assert!(create.if_not_exists);
        assert_eq!(create.beside, [vec!["a"], vec!["b", "c"]]);
        let options: Vec<_> = create.options.iter().map(|(name, _)| name).collect();
        assert_eq!(options, ["dimensions", "similarity"]);
        assert_eq!(create.options[1].1, Value::Text("dot".into()));
        assert!(
            created("CREATE VECTOR INDEX v FOR (n:L) ON (n.p) OPTIONS {}")
                .options
                .is_empty()
        );
        let text = created("CREATE TEXT INDEX t FOR (n:L) ON (n.p) WITH [n.a]");
        assert_eq!(text.beside, [vec!["a"]]);
        assert_eq!(
            created("CREATE INDEX vector FOR (n:L) ON (n.p)").name,
            "vector"
        );
    }

    #[test]
    fn one_goes_by_its_name() {
        for (text, kind, if_exists) in [
            ("DROP INDEX i", IndexKind::Index, false),
            ("DROP INDEX i IF EXISTS", IndexKind::Index, true),
            ("DROP CONSTRAINT i", IndexKind::Unique, false),
            ("DROP TEXT INDEX i IF EXISTS", IndexKind::Text, true),
            ("DROP VECTOR INDEX i", IndexKind::Vector, false),
        ] {
            let IndexStatement::Drop(drop) = one(text) else {
                panic!("{text}")
            };
            assert_eq!((drop.kind, drop.if_exists), (kind, if_exists), "{text}");
            assert_eq!(drop.name, "i");
        }
    }

    #[test]
    fn several_follow_one_another() {
        let text = "DROP INDEX i NEXT CREATE INDEX i FOR (n:L) ON (n.p) NEXT DROP CONSTRAINT c";
        assert_eq!(parse_index_statements(text).unwrap().unwrap().len(), 3);
    }

    #[test]
    fn other_texts_are_none() {
        for text in [
            "MATCH (n) RETURN n",
            "CREATE GRAPH g ANY",
            "DROP GRAPH index",
            "CREATE TEXT",
            "CREATE VECTOR",
            "DROP GRAPH text",
            "TEXT INDEX i",
            "CREATE",
            "",
            "'",
        ] {
            assert!(parse_index_statements(text).is_none(), "{text}");
        }
    }

    #[test]
    fn what_is_no_index_is_refused() {
        for text in [
            "CREATE INDEX FOR (n:L) ON (n.p)",
            "CREATE INDEX i FOR (n) ON (n.p)",
            "CREATE INDEX i FOR (:L) ON (n.p)",
            "CREATE INDEX i FOR (n:L|M) ON (n.p)",
            "CREATE INDEX i FOR (n:L {a: 1}) ON (n.p)",
            "CREATE INDEX i FOR (n:L WHERE n.a = 1) ON (n.p)",
            "CREATE INDEX i FOR (n:L) ON (m.p)",
            "CREATE INDEX i FOR (n:L) ON (n)",
            "CREATE INDEX i FOR (n:L) ON (n.p, n.q)",
            "CREATE INDEX i FOR (n:L) REQUIRE n.p IS UNIQUE",
            "CREATE INDEX i FOR (:M)-[e:L]->() ON (e.p)",
            "CREATE INDEX i FOR ()-[e:L]->(v) ON (e.p)",
            "CREATE INDEX i FOR ()-[e]->() ON (e.p)",
            "CREATE INDEX i FOR (u)-[e:L]-() ON (u, e.p)",
            "CREATE INDEX i FOR (u)-[e:L]->() ON (e.p)",
            "CREATE INDEX i FOR (n:L) ON (n.p) RETURN 1",
            "CREATE INDEX i FOR (n:L) ON (n.p) DROP INDEX j",
            "CREATE CONSTRAINT c FOR ()-[e:L]->() REQUIRE e.p IS UNIQUE",
            "CREATE CONSTRAINT c FOR (n:L) ON (n.p)",
            "DROP INDEX i NEXT MATCH (n) RETURN n",
            "DROP INDEX",
            "DROP TEXT INDEX",
            "CREATE TEXT INDEX t FOR ()-[e:L]->() ON (e.p)",
            "CREATE TEXT INDEX t FOR (u)-[e:L]->() ON (u, e.p)",
            "CREATE TEXT INDEX t FOR (n:L) REQUIRE n.p IS UNIQUE",
            "CREATE TEXT INDEX t FOR (n:L) ON (n.p) OPTIONS {a: 1}",
            "CREATE INDEX i FOR (n:L) ON (n.p) WITH [n.a]",
            "CREATE VECTOR INDEX v FOR ()-[e:L]->() ON (e.p)",
            "CREATE VECTOR INDEX v FOR (n:L) ON (n.p) WITH []",
            "CREATE VECTOR INDEX v FOR (n:L) ON (n.p) WITH [m.a]",
            "CREATE VECTOR INDEX v FOR (n:L) ON (n.p) OPTIONS {a: 1, a: 2}",
            "CREATE VECTOR INDEX v FOR (n:L) ON (n.p) OPTIONS {a: $b}",
            "CREATE VECTOR INDEX v FOR (n:L) ON (n.p) OPTIONS {a: 1} WITH [n.a]",
        ] {
            let parsed = parse_index_statements(text);
            assert!(matches!(parsed, Some(Err(_))), "{text}: {parsed:?}");
        }
    }
}
