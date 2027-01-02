//! What a function is made that gives rows.
//!
//! Each step that gives some is a part of the whole, which is all of them in their order. In a loop
//! they come to the end of a list instead, which the loop gives once it is done: what one in another
//! gives comes to the list of that.

use leaph_gql::ast::ValueType;

use super::{Around, Path, Writing, made, read};
use crate::error::{Giver, Location};
use crate::routine::{Returns, Row, Rows};
use crate::syntax::ast::{Expr, Query, Step, Yield};

/// What rows a function gives.
pub(in crate::syntax::parser) struct Gives {
    /// Their columns, in order.
    columns: Vec<(String, ValueType)>,
    of: Of,
    rows: Rows,
}

/// What the rows are of that a function gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Of {
    /// A value each.
    Values,
    /// Columns that the function has as variables.
    Variables,
    /// The type of a table.
    Table,
}

impl Gives {
    /// What `returns` says, where the rows of the table that it may name have these `columns`:
    /// nothing if that is a value.
    pub(in crate::syntax::parser) fn new(
        returns: &Returns,
        columns: Vec<(String, ValueType)>,
    ) -> Option<Self> {
        let (columns, of) = match returns.row() {
            Row::Value(value_type) => (vec![(String::new(), value_type.clone())], Of::Values),
            Row::Columns(columns) => (columns.clone(), Of::Variables),
            Row::Table(_) => (columns, Of::Table),
            Row::Void | Row::Trigger => return None,
        };
        let is_value = of == Of::Values && returns.rows() == Rows::First;
        (!is_value).then(|| Self {
            columns,
            of,
            rows: returns.rows(),
        })
    }

    /// What they are of.
    pub(in super::super) const fn of(&self) -> Of {
        self.of
    }

    /// How many there may be.
    pub(in super::super) const fn rows(&self) -> Rows {
        self.rows
    }

    /// Their columns.
    pub(in super::super) const fn columns(&self) -> &Vec<(String, ValueType)> {
        &self.columns
    }

    pub(super) fn into_columns(self) -> Vec<(String, ValueType)> {
        self.columns
    }
}

impl Writing {
    /// Has it give these rows, where it comes to no value. `at` is where its text begins.
    pub(in super::super) fn give_rows(&mut self, gives: Gives, at: Location) {
        if gives.of == Of::Variables {
            for (name, value_type) in gives.columns.clone() {
                if self.variable(&name).is_some() {
                    // It is given as well (`INOUT`).
                    continue;
                }
                let nothing = made(super::null(at), &value_type);
                self.begin(name, value_type, nothing);
            }
        }
        self.gives = Some(gives);
    }

    /// What rows it gives, if it gives rows.
    pub(in super::super) const fn gives(&self) -> Option<&Gives> {
        self.gives.as_ref()
    }

    /// Whether it gives one row, which is that of what is `OUT`.
    pub(super) fn gives_out(&self) -> Option<()> {
        let gives = self.gives.as_ref()?;
        (gives.of == Of::Variables && gives.rows == Rows::First).then_some(())
    }

    /// Whether it gives as many rows as it likes.
    pub(super) fn gives_any_number(&self) -> bool {
        let gives = self.gives.as_ref();
        gives.is_some_and(|gives| gives.rows == Rows::All)
    }

    /// The name of the list that the rows come to which are given here, if they come to one: that
    /// of the innermost loop, or that of the whole.
    fn list(&mut self) -> Option<String> {
        let name = self.name();
        let mut around = self.around.iter_mut().rev();
        let turning = around.find_map(|around| match around {
            Around::Loop(turning) => Some(turning),
            Around::Block { .. } | Around::Guarded(_) => None,
        });
        match turning {
            Some(turning) => Some(turning.list.get_or_insert(name).clone()),
            None => self.list.clone(),
        }
    }

    /// Gives `rows`, as the step `by` says, where the path leads.
    pub(in super::super) fn give_by(&mut self, by: (Giver, Location), rows: Yield) {
        let path = match &self.path {
            Path::Never => return,
            Path::Always => None,
            Path::Where(path) => Some(path.clone()),
        };
        let into = self.list();
        self.steps.push(Step::Give {
            by,
            into,
            path,
            rows,
        });
    }

    /// Gives one row of these `values`, which are of the types of its columns.
    pub(in super::super) fn give_values(&mut self, by: (Giver, Location), values: Vec<Expr>) {
        let types = self.gives.as_ref().map(|gives| gives.columns.clone());
        let types = types.unwrap_or_default().into_iter();
        let values = values.into_iter().zip(types).map(|(value, (_, of))| {
            let value = self.shortened(&of, value);
            let at = value.at;
            read(&self.once(value), at)
        });
        let values = values.collect();
        self.give_by(by, Yield::Values(values));
    }

    /// Gives the rows of `query`.
    pub(in super::super) fn give_query(&mut self, at: Location, query: Box<Query>) {
        let by = (Giver::Query, at);
        let is_asked = self.is_telling_rows() || self.asks.is_some();
        if self.path == Path::Never {
            return;
        }
        if is_asked {
            let rows = self.perform_all(query);
            self.give_by(by, Yield::Rows(rows));
        } else if self.is_turning() || self.list.is_some() {
            let rows = self.collect(query);
            self.give_by(by, Yield::Rows(rows));
        } else {
            self.give_by(by, Yield::Query(query));
        }
    }

    /// Gives those of the list called `name`, which a loop leaves that is done.
    pub(super) fn give_list(&mut self, name: String, at: Location) {
        let into = self.list();
        self.steps.push(Step::Give {
            by: (Giver::Next, at),
            into,
            path: None,
            rows: Yield::Rows(name),
        });
    }
}
