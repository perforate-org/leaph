//! Views: how they are declared, and the queries that their names stand for.

use std::sync::Arc;

use super::super::ast::{
    DerivedRows, Expr, ExprKind, FromItem, Name, Reach, SelectItem, TableRef, TableSource,
};
use super::query::selected;
use super::{Kind, Names, Parser, Symbol};
use crate::Effect;
use crate::error::{Construct, Location, SqlError};
use crate::schema::{CreateView, FillTable, Filling, OnView, RefreshView};
use crate::views::{Naming, Place};

/// The option of a view that says what is so of every one: it reads what whoever asks it may.
const INVOKER: &str = "security_invoker";

/// A table that a statement names.
pub(super) struct PlacedTable {
    /// The graph that it says, or the schema where the label does not.
    pub(super) graph: Option<String>,
    /// What the host calls it.
    pub(super) label: Name,
    /// What the statement calls it, where that is something else.
    pub(super) alias: Option<String>,
    /// The schema of the host that it is of, if it is of one.
    pub(super) schema: Option<String>,
}

impl PlacedTable {
    /// The same, named `at` that place.
    pub(super) fn named(self, at: Location) -> TableRef {
        let source = TableSource::Named {
            graph: self.graph,
            label: self.label,
            known: None,
        };
        TableRef {
            at,
            source,
            alias: self.alias,
        }
    }
}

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
        let name = self.new_name()?.folded;
        let columns = self.column_names()?;
        if self.eat("with") {
            self.view_option()?;
        }
        self.expect("as")?;
        let query = self.kept_query()?;
        if self.is_word(0, "with") {
            return Err(self.unsupported(Construct::Clause));
        }
        Ok(CreateView {
            name,
            columns: columns.into_iter().map(|column| column.folded).collect(),
            query,
            there,
        })
    }

    /// `VIEW [IF NOT EXISTS] name [(column, …)] AS query [WITH [NO] DATA]`, after `CREATE
    /// MATERIALIZED`.
    pub(super) fn kept_view(&mut self) -> Result<FillTable, SqlError> {
        self.expect("view")?;
        let existing = self.if_not_exists()?;
        let (at, first) = (self.at(), self.next);
        let name = self.new_name()?.folded;
        let written = self.written_since(first).unwrap_or_default().to_owned();
        let columns = self.column_names()?;
        let columns: Vec<_> = columns.into_iter().map(|column| column.folded).collect();
        self.expect("as")?;
        let start = self.next;
        let kept = self.kept_query()?;
        let query = self.written_since(start).unwrap_or_default().to_owned();
        let view = CreateView {
            name: name.clone(),
            columns: columns.clone(),
            query: kept,
            there: OnView::Refuse,
        };
        Ok(FillTable {
            name,
            written,
            existing,
            columns,
            query,
            rows: self.filling()?,
            view: Some(view),
            at,
        })
    }

    /// `MATERIALIZED VIEW [CONCURRENTLY] name [WITH [NO] DATA]`, after `REFRESH`.
    pub(super) fn refresh_view(&mut self) -> Result<RefreshView, SqlError> {
        self.expect("materialized")?;
        self.expect("view")?;
        let is_beside = self.eat("concurrently");
        let first = self.next;
        let name = self.own_name()?.folded;
        let written = self.written_since(first).unwrap_or_default().to_owned();
        let refused = self.unsupported(Construct::Clause);
        let rows = self.filling()?;
        if is_beside && rows == Filling::Nothing {
            return Err(refused);
        }
        Ok(RefreshView {
            name,
            written,
            rows,
        })
    }

    /// The query of a view that comes next, for the host to keep.
    fn kept_query(&mut self) -> Result<String, SqlError> {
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
        Ok(self.kept_since(first))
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
            parser.names = Names::Kept;
            parser.size = outside.size;
            parser.recursions = outside.recursions;
            let query = parser.query()?;
            if !matches!(parser.kind(0), Kind::End) {
                return Err(parser.trailing());
            }
            outside.source = outside.source.take().or(parser.source);
            outside.size = parser.size;
            outside.recursions = parser.recursions;
            outside.drawn = outside.drawn.saturating_add(parser.drawn);
            outside.mentions.tables.append(&mut parser.mentions.tables);
            outside.mentions.types.append(&mut parser.mentions.types);
            let fields = &mut outside.mentions.fields;
            fields.append(&mut parser.mentions.fields);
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
        if let TableSource::Named { label, .. } = &table.source {
            let _new = self.aims.names.insert(label.folded.clone());
        }
        match (&table.source, &table.alias) {
            (TableSource::Derived { .. }, Some(name)) => Err(SqlError::IntoQuery(name.clone())),
            _ => Ok(table),
        }
    }

    /// The table called `label`, in `graph` if that is said, to which an `INSERT` adds.
    pub(super) fn table_added_to(
        &mut self,
        said: (Option<String>, Name),
        at: Location,
    ) -> Result<TableRef, SqlError> {
        let table = self.placed_table(said)?;
        if table.schema.is_some() && self.viewed(&table.label, at)?.is_some() {
            return Err(SqlError::IntoQuery(table.label.folded));
        }
        let _new = self.aims.names.insert(table.label.folded.clone());
        Ok(table.named(at))
    }

    /// The table that is called `label`, in `graph` if that is said.
    pub(super) fn placed_table(
        &self,
        (graph, label): (Option<String>, Name),
    ) -> Result<PlacedTable, SqlError> {
        if self.place(graph.as_deref(), &label, Naming::There) == Place::Nowhere {
            let said = graph.into_iter().chain([label.folded]).collect::<Vec<_>>();
            return Err(SqlError::UnknownTable(said.join(".")));
        }
        Ok(match self.placed(graph.as_deref(), &label, Naming::There) {
            Some((own, schema)) if own.folded != label.folded => PlacedTable {
                graph: None,
                label: own,
                alias: Some(label.folded),
                schema: Some(schema),
            },
            placed => PlacedTable {
                graph,
                label,
                alias: None,
                schema: placed.map(|(_, schema)| schema),
            },
        })
    }
}
