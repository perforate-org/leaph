//! Views: how they are declared, and the queries that their names stand for.

use std::sync::Arc;

use super::super::ast::{
    DerivedRows, Expr, ExprKind, FromItem, Name, Reach, SelectItem, TableRef, TableSource,
};
use super::query::selected;
use super::{Kind, Parser, Symbol};
use crate::Effect;
use crate::catalog::OWN_SCHEMA;
use crate::error::{Construct, Location, SqlError};
use crate::schema::{CreateView, DropView, OnView};

/// The option of a view that says what is so of every one: it reads what whoever asks it may.
const INVOKER: &str = "security_invoker";

impl Parser<'_> {
    /// Whether `[OR REPLACE] VIEW` comes next, after `CREATE`.
    pub(super) fn at_view(&self) -> bool {
        let after = if self.is_word(0, "or") && self.is_word(1, "replace") {
            2
        } else {
            0
        };
        self.is_word(after, "view")
    }

    /// `[OR REPLACE] VIEW name [(column, …)] [WITH (security_invoker)] AS query`, after `CREATE`.
    pub(super) fn create_view(&mut self) -> Result<CreateView, SqlError> {
        let there = if self.eat("or") {
            self.expect("replace")?;
            OnView::Replace
        } else {
            OnView::Refuse
        };
        self.expect("view")?;
        let name = self.own_name()?.folded;
        let columns = self.column_names()?;
        if self.eat("with") {
            self.view_option()?;
        }
        self.expect("as")?;
        let first = self.next;
        // It is read for what is wrong with it: whoever reads the view reads it again.
        let refused = self.unsupported(Construct::View);
        let is_given = !self.parameters().is_empty();
        let _query = self.query()?;
        let is_of_session = is_given
            || self.effect == Effect::Writes
            || !self.setters.is_empty()
            || !self.locks.is_empty()
            || !self.recalls.is_empty();
        if is_of_session {
            return Err(refused);
        }
        if self.is_word(0, "with") {
            return Err(self.unsupported(Construct::Clause));
        }
        let query = self.written_since(first).unwrap_or_default().to_owned();
        Ok(CreateView {
            name,
            columns: columns.into_iter().map(|column| column.folded).collect(),
            query,
            there,
        })
    }

    /// `( security_invoker [= {true | on}] )`, after `WITH`.
    fn view_option(&mut self) -> Result<(), SqlError> {
        let refused = self.unsupported(Construct::Clause);
        self.expect_symbol(Symbol::Open, "(")?;
        if !self.eat(INVOKER) {
            return Err(refused);
        }
        if self.eat_symbol(Symbol::Eq) && !self.eat("true") && !self.eat("on") {
            return Err(refused);
        }
        self.expect_symbol(Symbol::Close, ")")
    }

    /// `[IF EXISTS] name [CASCADE | RESTRICT]`, after `DROP VIEW`.
    pub(super) fn drop_view(&mut self) -> Result<DropView, SqlError> {
        let missing = self.if_exists()?;
        let name = self.own_name()?.folded;
        if self.is_symbol(Symbol::Comma) {
            return Err(self.unsupported(Construct::Clause));
        }
        Ok(DropView {
            name,
            missing,
            dependents: self.dependents(),
        })
    }

    /// What is read by the `name` of a view of the host, read `at`; `None` when it is of none.
    pub(super) fn viewed(
        &mut self,
        name: &Name,
        at: Location,
    ) -> Result<Option<TableSource>, SqlError> {
        let Some(view) = self.views.view(&name.folded) else {
            let _new = self.mentions.tables.insert(name.folded.clone());
            return Ok(None);
        };
        let (text, columns, known) = view.into_parts();
        let query = self.deeper(|outside| {
            let mut parser = Parser::new(&text, outside.views)?;
            // What it reads counts for the whole, so that views that read each other come to an
            // end.
            parser.depth = outside.depth;
            parser.known = known;
            parser.size = outside.size;
            parser.recursions = outside.recursions;
            let query = parser.query()?;
            if !matches!(parser.kind(0), Kind::End) {
                return Err(parser.trailing());
            }
            outside.source = outside.source.or(parser.source);
            outside.size = parser.size;
            outside.recursions = parser.recursions;
            outside.drawn = outside.drawn.saturating_add(parser.drawn);
            outside.mentions.tables.append(&mut parser.mentions.tables);
            outside.mentions.types.append(&mut parser.mentions.types);
            Ok(query)
        })?;
        let known = self.known.get(&name.folded);
        // One that was made anew since may have more columns.
        let is_whole = known.is_none_or(|known| known.len() >= columns.len());
        let all = columns.iter().map(|column| Name::quoted(column)).collect();
        let all = TableSource::Derived {
            rows: DerivedRows::Query(Arc::from(query)),
            reach: Reach::Alone,
            columns: all,
        };
        if is_whole {
            return Ok(Some(all));
        }
        let items = known.into_iter().flat_map(|known| known.iter());
        let items = items.map(|column| SelectItem::Expr {
            expr: Expr {
                kind: ExprKind::Column {
                    table: None,
                    column: Name::quoted(column),
                },
                at,
            },
            alias: None,
        });
        let first = TableRef {
            at,
            source: all,
            alias: None,
        };
        let joins = Vec::new();
        let query = selected(items.collect(), vec![FromItem { first, joins }], at);
        Ok(Some(TableSource::Derived {
            rows: DerivedRows::Query(Arc::from(query)),
            reach: Reach::Alone,
            columns: Vec::new(),
        }))
    }

    /// The table that a change is of.
    pub(super) fn changed_table(&mut self) -> Result<TableRef, SqlError> {
        let table = self.table_ref()?;
        match (&table.source, &table.alias) {
            (TableSource::Derived { .. }, Some(name)) => Err(SqlError::IntoQuery(name.clone())),
            _ => Ok(table),
        }
    }

    /// The table called `label`, in `graph` if that is said, to which an `INSERT` adds.
    pub(super) fn table_added_to(
        &mut self,
        (graph, label): (Option<String>, Name),
        at: Location,
    ) -> Result<TableSource, SqlError> {
        let is_own = graph.as_ref().is_none_or(|graph| graph == OWN_SCHEMA);
        if is_own && self.viewed(&label, at)?.is_some() {
            return Err(SqlError::IntoQuery(label.folded));
        }
        Ok(TableSource::Named {
            graph,
            label,
            known: None,
        })
    }
}
