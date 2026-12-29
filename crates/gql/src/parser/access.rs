//! `EXPLAIN ACCESS`.

use crate::ast::ExplainAccess;
use crate::error::GqlError;

use super::Parser;

impl Parser<'_> {
    /// Whether the text asks what someone may see.
    pub(super) fn at_explain_access(&self) -> bool {
        self.at_keyword("EXPLAIN") && self.at_keyword_ahead(1, "ACCESS")
    }

    /// Parses such a text, all of it.
    pub(super) fn parse_explain_access(&mut self) -> Result<ExplainAccess, GqlError> {
        let start = self.save();
        self.expect_keyword("EXPLAIN")?;
        self.expect_keyword("ACCESS")?;
        self.expect_keyword("FOR")?;
        let subject = self.parse_grant_subject_literal()?;
        let query = self.save();
        let is_whole = self.at_end();
        while !self.at_end() {
            self.advance();
        }
        Ok(ExplainAccess {
            span: self.span_since(start),
            subject,
            query: (!is_whole).then(|| self.span_since(query)),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::GrantSubjectLiteral;
    use crate::parser::parse_explain_access;

    #[test]
    fn a_query_follows_whoever_is_asked_about() {
        let text = "explain access for principal 'w7x7r-cok77-xa'\n MATCH (n) -- all\n RETURN n";
        let asked = parse_explain_access(text).unwrap().unwrap();
        let whom = GrantSubjectLiteral::Principal("w7x7r-cok77-xa".to_owned());
        assert_eq!(asked.subject, whom);
        let query = asked.query.unwrap();
        assert_eq!(&text[query.start..query.end], "MATCH (n) -- all\n RETURN n");
        assert_eq!((asked.span.start, asked.span.end), (0, text.len()));
    }

    #[test]
    fn it_may_be_about_the_whole_graph() {
        let asked = parse_explain_access("EXPLAIN ACCESS FOR PUBLIC")
            .unwrap()
            .unwrap();
        assert_eq!(asked.subject, GrantSubjectLiteral::Public);
        assert_eq!(asked.query, None);
    }

    #[test]
    fn it_says_who_it_is_about() {
        for text in [
            "EXPLAIN ACCESS",
            "EXPLAIN ACCESS FOR",
            "EXPLAIN ACCESS FOR PRINCIPAL",
            "EXPLAIN ACCESS FOR PRINCIPAL 1",
            "EXPLAIN ACCESS MATCH (n) RETURN n",
        ] {
            assert!(parse_explain_access(text).unwrap().is_err(), "{text}");
        }
    }

    #[test]
    fn another_text_is_for_parse() {
        for text in [
            "MATCH (n) RETURN n",
            "EXPLAIN MATCH (n) RETURN n",
            "ACCESS",
            "",
        ] {
            assert!(parse_explain_access(text).is_none(), "{text}");
        }
    }
}
