//! `INSERT`, `UPDATE` and `DELETE`.

use super::Parser;
use leaph_gql::ast::Overriding;

use crate::error::{Construct, SqlError};
use crate::syntax::ast::{
    Assignment, Delete, Expr, FromItem, Insert, InsertRows, Returned, Update,
};
#[cfg(feature = "cypher")]
use crate::syntax::ast::{ConflictAction, ConflictKey, OnConflict};
use crate::syntax::lexer::Symbol;

impl Parser<'_> {
    /// `INSERT INTO [graph.]label [AS alias] [(columns)] [OVERRIDING {SYSTEM | USER} VALUE]
    /// VALUES (…), … | SELECT … [RETURNING …]`.
    pub(super) fn insert(&mut self) -> Result<Insert, SqlError> {
        let begins = self.next;
        self.expect("insert")?;
        self.expect("into")?;
        let at = self.at();
        let first = self.catalog_name()?;
        let (graph, label) = if self.eat_symbol(Symbol::Dot) {
            (Some(first.folded), self.catalog_name()?)
        } else {
            (None, first)
        };
        let mut table = self.table_added_to((graph, label), at)?;
        if self.eat("as") {
            table.alias = Some(self.name()?);
        }
        let is_query = self.is_symbol(Symbol::Open) && self.at_query();
        let columns = if !is_query && self.eat_symbol(Symbol::Open) {
            let columns = self.list(Self::catalog_name)?;
            self.expect_symbol(Symbol::Close, ")")?;
            columns
        } else {
            Vec::new()
        };
        let overriding = self.overriding()?;
        let first = self.next;
        let rows = if !self.is_word(0, "values") && self.at_query() {
            InsertRows::Query(self.query()?)
        } else if columns.is_empty() && self.eat("default") {
            self.expect("values")?;
            InsertRows::Values(vec![Vec::new()])
        } else {
            self.expect("values")?;
            InsertRows::Values(self.rows(Self::or_default)?)
        };
        let added = [begins, first, self.next];
        #[cfg(feature = "cypher")]
        let conflict = self
            .is_word(0, "on")
            .then(|| self.conflict().map(Box::new))
            .transpose()?;
        let returning = self.returning()?;
        // One that is read on the way comes before.
        self.added = Some(added);
        Ok(Insert {
            table,
            columns,
            overriding,
            rows,
            #[cfg(feature = "cypher")]
            conflict,
            returning,
        })
    }

    /// `[OVERRIDING {SYSTEM | USER} VALUE]`.
    pub(super) fn overriding(&mut self) -> Result<Overriding, SqlError> {
        if !self.eat("overriding") {
            return Ok(Overriding::Unsaid);
        }
        let overriding = if self.eat("user") {
            Overriding::User
        } else {
            self.expect("system")?;
            Overriding::System
        };
        self.expect("value")?;
        Ok(overriding)
    }

    /// `UPDATE table SET column = value, … [FROM …] [WHERE …] [RETURNING …]`.
    pub(super) fn update(&mut self) -> Result<Update, SqlError> {
        self.expect("update")?;
        let table = self.changed_table()?;
        self.expect("set")?;
        let assignments = self.list(Self::assignment)?;
        let from = self.beside_target("from")?;
        let filter = self.eat("where").then(|| self.expr()).transpose()?;
        Ok(Update {
            table,
            assignments,
            from,
            filter,
            returning: self.returning()?,
        })
    }

    /// `word table, …`: what the rows of the table that is changed are joined with, if it comes next.
    fn beside_target(&mut self, word: &str) -> Result<Vec<FromItem>, SqlError> {
        if self.eat(word) {
            self.list(Self::joined_tables)
        } else {
            Ok(Vec::new())
        }
    }

    /// `column = {value | DEFAULT}`, or several columns by one row: `(column, …) = [ROW] (value,
    /// …)` or `(column, …) = (SELECT …)`.
    pub(super) fn assignment(&mut self) -> Result<Assignment, SqlError> {
        if self.is_symbol(Symbol::Open) {
            return self.row_assignment();
        }
        let column = self.catalog_name()?;
        if self.is_symbol(Symbol::Dot) {
            return Err(self.unsupported(Construct::Clause));
        }
        let mut places = Vec::new();
        while self.eat_symbol(Symbol::OpenArray) {
            places.push(self.part()?);
        }
        self.expect_symbol(Symbol::Eq, "=")?;
        if places.is_empty() {
            return Ok(Assignment::Values(vec![(column, self.or_default()?)]));
        }
        if self.is_word(0, "default") {
            // A part has none of its own.
            return Err(self.unsupported(Construct::Clause));
        }
        let value = self.expr()?;
        Ok(Assignment::Part {
            column,
            places,
            value,
        })
    }

    /// `(column, …) = …`
    fn row_assignment(&mut self) -> Result<Assignment, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let columns = self.list(Self::catalog_name)?;
        self.expect_symbol(Symbol::Close, ")")?;
        self.expect_symbol(Symbol::Eq, "=")?;
        let at = self.at();
        let is_row = self.eat("row");
        self.expect_symbol(Symbol::Open, "(")?;
        if !is_row && self.at_query() {
            let mut query = self.deeper(Self::subquery)?;
            query.at = at;
            return Ok(Assignment::Row(columns, query));
        }
        let values = self.list(Self::or_default)?;
        self.expect_symbol(Symbol::Close, ")")?;
        if !is_row && values.len() == 1 {
            // It is no row, but a value in parentheses.
            return Err(SqlError::unsupported(Construct::Clause, at));
        }
        if values.len() != columns.len() {
            return Err(SqlError::AssignedArity {
                columns: columns.len(),
                values: values.len(),
                at,
            });
        }
        Ok(Assignment::Values(
            columns.into_iter().zip(values).collect(),
        ))
    }

    /// `DEFAULT`, which is `None`, or a value.
    pub(super) fn or_default(&mut self) -> Result<Option<Expr>, SqlError> {
        let is_given = !self.eat("default");
        is_given.then(|| self.expr()).transpose()
    }

    /// `ON CONFLICT [(key, …) [WHERE condition] | ON CONSTRAINT name] DO {NOTHING | UPDATE SET
    /// column = value, … [WHERE …]}`.
    #[cfg(feature = "cypher")]
    fn conflict(&mut self) -> Result<OnConflict, SqlError> {
        let at = self.at();
        self.expect("on")?;
        self.expect("conflict")?;
        let mut key = None;
        if self.eat_symbol(Symbol::Open) {
            let keys = self.list(Self::index_key)?;
            if !self.eat_symbol(Symbol::Close) {
                return Err(self.unsupported(Construct::Clause));
            }
            let among = self.eat("where").then(|| self.written(Self::expr));
            let among = among.transpose()?;
            key = Some(ConflictKey::Keys(keys, among));
        } else if self.eat("on") {
            self.expect("constraint")?;
            key = Some(ConflictKey::Constraint(self.catalog_name()?));
        }
        if !self.eat("do") {
            return Err(self.unsupported(Construct::Clause));
        }
        let action = if self.eat("nothing") {
            ConflictAction::Nothing
        } else {
            self.expect("update")?;
            self.expect("set")?;
            ConflictAction::Update {
                assignments: self.list(Self::assignment)?,
                filter: self.eat("where").then(|| self.expr()).transpose()?,
            }
        };
        Ok(OnConflict { at, key, action })
    }

    /// `RETURNING item, …`, if it comes next.
    pub(super) fn returning(&mut self) -> Result<Returned, SqlError> {
        if !self.eat("returning") {
            return Ok(Returned::default());
        }
        let (old, new) = if self.eat("with") {
            self.sides()?
        } else {
            (None, None)
        };
        let before = self.recalls.len();
        let items = self.list(Self::select_item)?;
        // The numbers of the rows that it returns are not among those that the host knows of.
        match self.recalls.get(before) {
            Some((at, _)) => Err(SqlError::unsupported(Construct::Function, *at)),
            None => Ok(Returned { items, old, new }),
        }
    }

    /// `(OLD AS name, NEW AS name)`, each at most once.
    fn sides(&mut self) -> Result<(Option<String>, Option<String>), SqlError> {
        let (mut old, mut new) = (None, None);
        self.expect_symbol(Symbol::Open, "(")?;
        loop {
            let side = if self.is_word(0, "old") && old.is_none() {
                &mut old
            } else if self.is_word(0, "new") && new.is_none() {
                &mut new
            } else {
                return Err(self.error("OLD or NEW, each once"));
            };
            self.bump();
            self.expect("as")?;
            *side = Some(self.own_name()?.folded);
            if !self.eat_symbol(Symbol::Comma) {
                break;
            }
        }
        self.expect_symbol(Symbol::Close, ")")?;
        Ok((old, new))
    }

    /// `DELETE FROM table [USING …] [WHERE …] [RETURNING …]`.
    pub(super) fn delete(&mut self) -> Result<Delete, SqlError> {
        self.expect("delete")?;
        self.expect("from")?;
        let table = self.changed_table()?;
        let using = self.beside_target("using")?;
        let filter = self.eat("where").then(|| self.expr()).transpose()?;
        Ok(Delete {
            table,
            using,
            filter,
            returning: self.returning()?,
        })
    }
}
