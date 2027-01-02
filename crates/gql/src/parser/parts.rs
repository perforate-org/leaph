//! How many parts a query has.

use std::collections::BTreeSet;

use super::Parser;
use crate::error::GqlError;

/// A part of a query that takes the rows of those before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// What is found beside them: a path pattern or `FOR`.
    ///
    /// Each may be planned within the one before it, and is run so. So many more of them overflow
    /// the stack.
    Joined,
    /// What is done to each of them: a statement, a hop or `LET`.
    ///
    /// Most of them are looked for in all that follow.
    Step,
}

impl Part {
    /// How many of them a query has at most.
    const fn most(self) -> usize {
        match self {
            Self::Joined => 256,
            Self::Step => 1024,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Joined => "path patterns and FOR statements",
            Self::Step => "statements, edge patterns and LET bindings",
        }
    }
}

/// Where the parts of a query begin. One that is parsed again, as another thing than was tried
/// first, is where it was.
#[derive(Debug, Default)]
pub(super) struct Parts {
    joined: BTreeSet<usize>,
    steps: BTreeSet<usize>,
}

/// How many columns are returned, sorted or grouped by at most: as many as `PostgreSQL` allows.
const COLUMNS: usize = 1664;

impl Parser<'_> {
    /// Parses the columns, each with `parse`, of a result or of what it is sorted or grouped by.
    pub(super) fn list_of_columns<T>(
        &mut self,
        parse: impl FnMut(&mut Self) -> Result<T, GqlError>,
    ) -> Result<Vec<T>, GqlError> {
        let columns = self.comma_list(parse)?;
        if columns.len() > COLUMNS {
            return Err(self.error(format!("a list has at most {COLUMNS} columns")));
        }
        Ok(columns)
    }

    /// Counts `part`, which begins with the next token.
    pub(super) fn count(&mut self, part: Part) -> Result<(), GqlError> {
        let at = self.pos();
        let all = match part {
            Part::Joined => &mut self.parts.joined,
            Part::Step => &mut self.parts.steps,
        };
        let _is_new = all.insert(at);
        if all.len() > part.most() {
            return Err(self.error(format!(
                "a query has at most {} {}",
                part.most(),
                part.name()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::error::GqlError;
    use crate::parser::parse;

    /// Nothing, or why `before`, so many of `each` with `between` them, and `after` is no query.
    fn refused(
        (before, each, between, after): (&str, &str, &str, &str),
        count: usize,
    ) -> Option<String> {
        let all = vec![each; count].join(between);
        match parse(&format!("{before}{all}{after}")) {
            Ok(_) => None,
            Err(GqlError::Parse(why)) => Some(why),
            Err(other) => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_query_has_so_many_parts_at_most() {
        for (form, most) in [
            (("", "MATCH (a)", " ", " RETURN 1"), 256),
            (("MATCH ", "(a)", ", ", " RETURN 1"), 256),
            (("", "FOR x IN [1]", " ", " RETURN 1"), 256),
            (("MATCH (a)", "-[:E]->(b)", "", " RETURN 1"), 1022),
            (("MATCH (a)", "-(b)", "", " RETURN 1"), 1022),
            (("", "FILTER TRUE", " ", " RETURN 1"), 1023),
            (("LET ", "x = 1", ", ", " RETURN 1"), 1022),
            (("", "RETURN 1", " UNION ALL ", ""), 1024),
            (("", "RETURN 1", " NEXT ", ""), 1024),
            (("RETURN ", "VALUE {RETURN 1}", ", ", ""), 1023),
            (("RETURN ", "1", ", ", ""), 1664),
            (("RETURN 1 AS x ORDER BY ", "x", ", ", ""), 1664),
        ] {
            assert_eq!(refused(form, most), None, "{form:?}");
            let why = refused(form, most + 1).unwrap_or_default();
            assert!(why.contains(" has at most"), "{form:?}: {why}");
        }
    }

    #[test]
    fn what_is_inserted_is_no_such_part() {
        let form = ("INSERT ", "(:A {b: 1})-[:E]->(:B)", ", ", "");
        assert_eq!(refused(form, 3000), None);
    }
}
