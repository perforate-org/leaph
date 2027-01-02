//! `CALL` and `DO`: statements that do what a procedure does.
//!
//! Each is the query that calls a function of the same: what does something to a table is lifted
//! out of that as out of any other.

use super::Body;
use crate::error::{Construct, Misroutine, SqlError};
use crate::routine::{Language, OnNull, Returns, Routine, RoutineKind, Row, Rows};
use crate::syntax::ast::{
    Answers, Called, DerivedRows, Expr, ExprKind, Function, Invocation, Invoked, Query, Reach,
    SelectItem, Spelling, Statement, TableRef, TableSource, Way,
};
use crate::syntax::parser::query::{every_row_of, selected};
use crate::syntax::parser::steps::is_query;
use crate::syntax::parser::{Kind, Parser, Symbol};
use crate::views::Naming;

/// What PostgreSQL calls what `DO` does.
const BLOCK: &str = "inline_code_block";

impl Parser<'_> {
    /// `CALL [schema.]name ( [name =>] value, … )`
    pub(in crate::syntax::parser) fn calls_procedure(&mut self) -> Result<Statement, SqlError> {
        let called = self.procedure()?;
        let of = Invoked::Procedure;
        let gives = if called.gives_nothing() {
            Answers::Nothing
        } else {
            Answers::Row
        };
        let does = Statement::Query(Self::query_of(called));
        Ok(Statement::Invoke(Box::new(Invocation { of, does, gives })))
    }

    /// The call that `CALL …` is, which comes next.
    pub(in crate::syntax::parser) fn procedure(&mut self) -> Result<Called, SqlError> {
        self.expect("call")?;
        let (at, begun) = (self.at(), self.next);
        let (schema, name) = self.graph_and_label()?;
        let mut routines = Vec::new();
        if let Some((label, own)) = self.placed(schema.as_deref(), &name, Naming::Called) {
            routines = self.views.routines(&label.folded);
            let _new = self.mentions.routines.insert(label.folded);
            if schema.is_none() && !routines.is_empty() {
                self.is_bare(begun, own);
            }
        }
        self.expect_symbol(Symbol::Open, "(")?;
        let given = self.arguments()?;
        if let Some(asking) = given.1.iter().find(|value| value.any(&is_query)) {
            let (at, why) = (asking.at, Misroutine::Asking);
            return Err(SqlError::Routine { at, why });
        }
        let kind = RoutineKind::Procedure;
        self.called_of(routines, (schema.as_deref(), &name, at), kind, given)
    }

    /// The query that does what `called` does, and has a column for each value that it gives.
    pub(in crate::syntax::parser) fn query_of(called: Called) -> Box<Query> {
        let at = called.function.at;
        let way = called.ways.first();
        let alias = match way.map(|way| way.routine.returns().row()) {
            Some(Row::Columns(columns)) => match &**columns {
                [(name, _)] => Some(Some(name.clone())),
                _ => None,
            },
            Some(Row::Void) => Some(None),
            Some(Row::Value(_) | Row::Table(_) | Row::Trigger) | None => None,
        };
        if let Some(alias) = alias {
            // A value, or nothing, needs no table.
            let kind = ExprKind::Routine(Box::new(called));
            let expr = Expr { kind, at };
            let item = SelectItem::Expr { expr, alias };
            return selected(vec![item], Vec::new(), at);
        }
        let name = called.function.name.clone();
        let rows = DerivedRows::Routine(Box::new(called));
        let source = TableSource::Derived {
            rows,
            reach: Reach::Lateral,
            columns: Vec::new(),
        };
        let alias = Some(name);
        every_row_of(TableRef { at, source, alias }, at)
    }

    /// `[LANGUAGE plpgsql] 'block' [LANGUAGE plpgsql]`, after `DO`.
    pub(in crate::syntax::parser) fn does_block(&mut self) -> Result<Statement, SqlError> {
        let at = self.at();
        self.block_language()?;
        let token = self.tokens.get(self.next).cloned();
        let token = token.filter(|token| matches!(token.kind, Kind::Text(_)));
        let token = token.ok_or_else(|| self.error("the text of a block"))?;
        self.bump();
        self.block_language()?;
        let returns = Returns::new(Row::Void, Rows::First);
        let routine = Routine::new(
            BLOCK.to_owned(),
            Vec::new(),
            returns,
            OnNull::Called,
            String::new(),
        );
        let routine = routine.written_in(Language::Plpgsql);
        let Body { query, .. } = self.body_of(&token, |parser| parser.body(&routine))?;
        let kind = routine.kind();
        let called = Called {
            function: Function::plain(at, Spelling::Call, BLOCK, Vec::new()),
            ways: vec![Way {
                routine,
                given: Vec::new(),
                query,
                outs: Vec::new(),
            }],
            kind,
            other: None,
        };
        let does = Statement::Query(Self::query_of(called));
        let (of, gives) = (Invoked::Block, Answers::Nothing);
        Ok(Statement::Invoke(Box::new(Invocation { of, does, gives })))
    }

    /// `LANGUAGE plpgsql` or nothing.
    pub(in crate::syntax::parser) fn block_language(&mut self) -> Result<(), SqlError> {
        if !self.eat("language") {
            return Ok(());
        }
        if !matches!(self.kind(0), Kind::Word(name) | Kind::Quoted(name) | Kind::Text(name) if name == "plpgsql")
        {
            return Err(self.unsupported(Construct::Clause));
        }
        self.bump();
        Ok(())
    }
}
