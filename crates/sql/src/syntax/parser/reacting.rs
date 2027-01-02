//! `CREATE TRIGGER` and `DROP TRIGGER`.

use super::query::Common;
use super::{Kind, Parser, Symbol, Token};
use leaph_gql::ast::ValueType;

use crate::catalog::OWN_SCHEMA;
use crate::error::{Construct, Mistrigger, SqlError};
use crate::routine::{Language, Routine, Row};
use crate::schema::{DropTrigger, Level, OnView, Timing, TriggerEvent, Version};
use crate::syntax::ast::{CreateTrigger, Expr, ExprKind, Fires, Framing, Name};
use crate::views::{Naming, Placed};

/// What a function is told that a trigger calls.
pub(super) struct Frame {
    /// When it is called, and for what.
    pub(super) framing: Framing,
    /// What is done to the row.
    pub(super) event: TriggerEvent,
    /// The columns of the table, if it is known which that is.
    pub(super) columns: Option<Vec<(String, ValueType)>>,
    /// What each of the texts is that it reads by these names.
    pub(super) told: Vec<(&'static str, String)>,
    /// `TG_ARGV`.
    pub(super) arguments: Vec<String>,
}

impl Frame {
    /// That of a function of which no trigger is known.
    pub(super) const fn of_none() -> Self {
        Self {
            framing: Framing {
                timing: Timing::After,
                level: Level::Row,
                tables: [None, None],
            },
            event: TriggerEvent::Update,
            columns: None,
            told: Vec::new(),
            arguments: Vec::new(),
        }
    }
}

/// Whether `kind` is the name of what a function is given that a trigger calls.
pub(super) fn is_argv(kind: &Kind) -> bool {
    matches!(kind, Kind::Word(word) if word == "tg_argv")
}

/// The schema of what the host calls `label`.
fn schema_of(label: &str) -> String {
    let (schema, _) = label.split_once('.').unwrap_or((OWN_SCHEMA, label));
    schema.to_owned()
}

impl Parser<'_> {
    /// Whether `[OR REPLACE] [CONSTRAINT] TRIGGER` comes next, after `CREATE`.
    pub(super) fn at_trigger(&self) -> bool {
        let mut ahead = 0_usize;
        if self.is_word(0, "or") && self.is_word(1, "replace") {
            ahead = 2;
        }
        self.is_word(ahead, "trigger") || self.is_word(ahead, "constraint")
    }

    /// `[OR REPLACE] TRIGGER name {BEFORE | AFTER} event [OR event]… ON table [REFERENCING …]
    /// [FOR [EACH] {ROW | STATEMENT}] [WHEN (…)] EXECUTE {FUNCTION | PROCEDURE} function(…)`,
    /// after `CREATE`.
    pub(super) fn create_trigger(&mut self) -> Result<CreateTrigger, SqlError> {
        let there = if self.eat("or") {
            self.expect("replace")?;
            OnView::Replace
        } else {
            OnView::Refuse
        };
        if self.is_word(0, "constraint") {
            return Err(self.unsupported(Construct::Trigger));
        }
        self.expect("trigger")?;
        let begins = self.at();
        let name = self.catalog_name()?.folded;
        if self.is_word(0, "instead") {
            return Err(self.unsupported(Construct::Trigger));
        }
        let timing = if self.eat("after") {
            Timing::After
        } else {
            self.expect("before")?;
            Timing::Before
        };
        let events = self.events()?;
        self.expect("on")?;
        let begun = self.next;
        let at = self.at();
        let table = self.trigger_table(begun)?;
        if self.views.view(&table.folded).is_some() {
            let name = Placed::name(&table.folded).to_owned();
            let why = Mistrigger::OnView(name);
            return Err(SqlError::Trigger { at, why });
        }
        let framing = self.framing(timing, &events)?;
        if framing.timing == Timing::Before && framing.level == Level::Statement {
            return Err(SqlError::unsupported(Construct::Trigger, begins));
        }
        let when = if self.eat("when") {
            Some(self.formula()?)
        } else {
            None
        };
        self.expect("execute")?;
        if !self.eat("procedure") {
            self.expect("function")?;
        }
        let called = self.at();
        let function = self.host_name(Naming::Called)?.folded;
        let arguments = self.trigger_arguments()?;
        let routines = self.views.routines(&function);
        let _new = self.mentions.routines.insert(function.clone());
        let routine = routines.into_iter().find(|one| one.params().is_empty());
        let columns = self.views.columns(&table.folded);
        let mut fires = Vec::new();
        for (event, of) in events {
            let program = match (&routine, &columns) {
                (Some(routine), Some(columns)) => {
                    let not_one = || SqlError::Trigger {
                        at: called,
                        why: Mistrigger::Other(Placed::name(&function).to_owned()),
                    };
                    let schema = schema_of(&table.folded);
                    let told = [
                        ("tg_name", name.as_str()),
                        ("tg_when", timing.name()),
                        ("tg_level", framing.level.name()),
                        ("tg_op", event.name()),
                        ("tg_table_name", Placed::name(&table.folded)),
                        ("tg_relname", Placed::name(&table.folded)),
                        ("tg_table_schema", schema.as_str()),
                    ];
                    let frame = Frame {
                        framing: framing.clone(),
                        event,
                        columns: Some(columns.clone()),
                        told: told.map(|(name, told)| (name, told.to_owned())).into(),
                        arguments: arguments.clone(),
                    };
                    Some(self.reaction(routine, frame, not_one)?)
                }
                (None, _) | (_, None) => None,
            };
            fires.push(Fires { event, of, program });
        }
        Ok(CreateTrigger {
            name,
            table,
            columns,
            there,
            frame: framing,
            fires,
            when,
            function,
            called,
            arguments,
        })
    }

    /// `[REFERENCING {OLD | NEW} TABLE [AS] name …] [FOR [EACH] {ROW | STATEMENT}]` of a trigger
    /// that is called at this time on these `events`.
    fn framing(
        &mut self,
        timing: Timing,
        events: &[(TriggerEvent, Vec<Name>)],
    ) -> Result<Framing, SqlError> {
        if self.is_any(&["from", "not", "deferrable", "initially"]) {
            return Err(self.unsupported(Construct::Trigger));
        }
        let at = self.at();
        let mut tables = [None, None];
        if self.eat("referencing") {
            while let Some(version) = self.record() {
                self.bump();
                let refused = |why| Err(SqlError::Trigger { at, why });
                if self.is_word(0, "row") {
                    return refused(Mistrigger::NoRowNamed);
                }
                self.expect("table")?;
                let _said = self.eat("as");
                let name = self.name()?;
                let [old, new] = &mut tables;
                let own = match version {
                    Version::Old => old,
                    Version::New => new,
                };
                if own.replace(name).is_some() {
                    return refused(Mistrigger::TableTwice(version));
                }
                if timing == Timing::Before {
                    return refused(Mistrigger::TableBefore);
                }
                match events {
                    [(event, of)] if event.has(version) => {
                        if !of.is_empty() {
                            return refused(Mistrigger::TableOfColumns);
                        }
                    }
                    [_] => return refused(Mistrigger::TableAbsent(version)),
                    _ => return refused(Mistrigger::TableOfSeveral),
                }
            }
            if let [Some(old), Some(new)] = &tables
                && old == new
            {
                let why = Mistrigger::TablesAlike;
                return Err(SqlError::Trigger { at, why });
            }
        }
        let mut level = Level::Statement;
        if self.eat("for") {
            let _said = self.eat("each");
            if !self.eat("statement") {
                self.expect("row")?;
                level = Level::Row;
            }
        }
        Ok(Framing {
            timing,
            level,
            tables,
        })
    }

    /// What `routine` does where a trigger calls it in this `frame`.
    fn reaction(
        &mut self,
        routine: &Routine,
        frame: Frame,
        not_one: impl FnOnce() -> SqlError,
    ) -> Result<Expr, SqlError> {
        if *routine.returns().row() != Row::Trigger || routine.language() != Language::Plpgsql {
            return Err(not_one());
        }
        let name = Placed::name(routine.name());
        self.inside(routine.query(), |parser| {
            let at = parser.at();
            let tables = frame.framing.tables.iter().cloned().enumerate();
            let tables = tables.filter_map(|(place, name)| Some(Common::there(name?, place)));
            parser.named.extend(tables);
            let program = parser.reacting(name, frame)?;
            let kind = ExprKind::Program(Box::new(program));
            Ok(Expr { kind, at })
        })
    }

    /// The table that a trigger is of, whose name is the token of index `begun`.
    fn trigger_table(&mut self, begun: usize) -> Result<Name, SqlError> {
        let named = self.graph_and_label()?;
        let refused = SqlError::unsupported(Construct::Trigger, self.at());
        let is_bare = named.0.is_none();
        let table = self.placed_table(named)?;
        if table.graph.is_some() && table.schema.is_none() {
            return Err(refused);
        }
        if let Some(schema) = table.schema.filter(|_| is_bare) {
            self.is_bare(begun, schema);
        }
        let _new = self.mentions.tables.insert(table.label.folded.clone());
        let _new = self.aims.names.insert(table.label.folded.clone());
        Ok(table.label)
    }

    /// `event [OR event]…`: each that a trigger sees to, and the columns that it is about.
    fn events(&mut self) -> Result<Vec<(TriggerEvent, Vec<Name>)>, SqlError> {
        let mut events: Vec<(TriggerEvent, Vec<Name>)> = Vec::new();
        loop {
            let at = self.at();
            let mut of = Vec::new();
            let event = if self.eat("insert") {
                TriggerEvent::Insert
            } else if self.eat("delete") {
                TriggerEvent::Delete
            } else if self.is_word(0, "truncate") {
                return Err(self.unsupported(Construct::Trigger));
            } else {
                self.expect("update")?;
                if self.eat("of") {
                    of = self.list(Self::catalog_name)?;
                }
                TriggerEvent::Update
            };
            if events.iter().any(|(other, _)| *other == event) {
                let why = Mistrigger::Twice;
                return Err(SqlError::Trigger { at, why });
            }
            events.push((event, of));
            if !self.eat("or") {
                return Ok(events);
            }
        }
    }

    /// `( [argument, …] )`: each is a text, whatever it is written as.
    fn trigger_arguments(&mut self) -> Result<Vec<String>, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        if self.eat_symbol(Symbol::Close) {
            return Ok(Vec::new());
        }
        let arguments = self.list(|parser| {
            let first = parser.next;
            let (Kind::Word(text) | Kind::Quoted(text) | Kind::Text(text)) = parser.kind(0).clone()
            else {
                let Kind::Number(_) = parser.kind(0) else {
                    return Err(parser.error("an argument"));
                };
                parser.bump();
                return Ok(parser.written_since(first).unwrap_or_default().to_owned());
            };
            parser.bump();
            Ok(text)
        })?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(arguments)
    }

    /// `[IF EXISTS] name ON table [CASCADE | RESTRICT]`, after `DROP TRIGGER`.
    pub(super) fn drop_trigger(&mut self) -> Result<DropTrigger, SqlError> {
        let missing = self.if_exists();
        let name = self.catalog_name()?.folded;
        self.expect("on")?;
        let begun = self.next;
        Ok(DropTrigger {
            name,
            table: self.trigger_table(begun)?.folded,
            missing,
            dependents: self.dependents(),
        })
    }

    /// Has each `TG_ARGV[n]` that is left read the next one: those begin with 0, and the places of
    /// any other array with 1.
    pub(super) fn count_arguments_from_one(&mut self) {
        let mut tokens = Vec::with_capacity(self.tokens.len());
        let mut left = std::mem::take(&mut self.tokens).into_iter().peekable();
        while let Some(token) = left.next() {
            let is_it = is_argv(&token.kind);
            tokens.push(token);
            let opened =
                left.next_if(|next| is_it && matches!(next.kind, Kind::Symbol(Symbol::OpenArray)));
            if let Some(opened) = opened {
                let like = |kind| Token {
                    kind,
                    ..opened.clone()
                };
                let more = [
                    like(Kind::Number("1".to_owned())),
                    like(Kind::Symbol(Symbol::Plus)),
                ];
                tokens.push(opened);
                tokens.extend(more);
            }
        }
        self.tokens = tokens;
    }
}
