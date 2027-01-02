//! SQL/PGQ `GRAPH_TABLE` operand parsing.

use crate::ast::GraphTable;
use crate::error::GqlError;
use crate::token::Token;

use super::Parser;

impl Parser<'_> {
    /// Parses the operand of `GRAPH_TABLE ( … )`, without the surrounding parentheses:
    /// `[graph [,]] MATCH <graph pattern> [SEARCH …] COLUMNS ( <item> [AS <name>], … )`, where
    /// the `SEARCH` (Gleaph dialect) is the same clause GQL writes after `MATCH`.
    pub fn parse_graph_table(&mut self) -> Result<GraphTable, GqlError> {
        let start = self.save();
        let graph = if self.at_keyword("MATCH") {
            None
        } else {
            let graph = self.parse_object_name()?;
            self.eat_token(&Token::Comma);
            Some(graph)
        };
        self.expect_keyword("MATCH")?;
        let pattern = self.parse_graph_pattern()?;
        #[cfg(feature = "gleaph")]
        let search = if self.at_keyword("SEARCH") {
            Some(self.parse_search_statement()?)
        } else {
            None
        };
        self.expect_keyword("COLUMNS")?;
        self.expect_token(&Token::LParen)?;
        let columns = self.list_of_columns(Self::parse_return_item)?;
        self.expect_token(&Token::RParen)?;
        Ok(GraphTable {
            span: self.span_since(start),
            graph,
            pattern,
            #[cfg(feature = "gleaph")]
            search,
            columns,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::{Expr, ExprKind, ObjectName};
    use crate::parser::parse_graph_table;

    #[test]
    fn named_graph_pattern_where_and_columns() {
        let table = parse_graph_table(
            "social MATCH (a:person)-[k:knows]->(b:person) WHERE a.age > 30 \
             COLUMNS (a.name AS who, b.name)",
        )
        .unwrap();
        assert_eq!(table.graph, Some(ObjectName::simple("social")));
        assert_eq!(table.pattern.paths.len(), 1);
        assert!(table.pattern.where_clause.is_some());
        let aliases: Vec<_> = table.columns.iter().map(|c| c.alias.as_deref()).collect();
        assert_eq!(aliases, [Some("who"), None]);
    }

    #[test]
    fn comma_form_and_default_graph() {
        let comma = parse_graph_table("g, MATCH (n) COLUMNS (n.x AS x)").unwrap();
        assert_eq!(comma.graph, Some(ObjectName::simple("g")));
        let default = parse_graph_table("MATCH (n) COLUMNS (n AS n)").unwrap();
        assert!(default.graph.is_none());
        assert!(matches!(
            default.columns.first().map(|c| &c.expr),
            Some(Expr { kind: ExprKind::Variable(name), .. }) if name == "n"
        ));
    }

    #[cfg(feature = "gleaph")]
    #[test]
    fn search_between_pattern_and_columns() {
        let table = parse_graph_table(
            "MATCH (d:Document) WHERE d.is_public = TRUE \
             SEARCH d IN (VECTOR INDEX document_embedding FOR $query LIMIT 5) SCORE AS similarity \
             COLUMNS (d.title AS title, similarity)",
        )
        .unwrap();
        let search = table.search.expect("a SEARCH");
        assert_eq!(search.binding, "d");
        assert_eq!(search.output.alias, "similarity");
        assert!(table.pattern.where_clause.is_some());
        assert_eq!(table.columns.len(), 2);
        assert!(parse_graph_table("MATCH (d) COLUMNS (d AS d) SEARCH").is_err());
    }

    #[test]
    fn refuses_missing_columns_and_trailing_tokens() {
        assert!(parse_graph_table("g MATCH (n)").is_err());
        assert!(parse_graph_table("g MATCH (n) COLUMNS (n AS n) extra").is_err());
    }
}
