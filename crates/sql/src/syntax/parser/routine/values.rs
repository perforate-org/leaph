//! What a routine takes and what it gives, as a statement says it that declares one.

use leaph_gql::ast::ValueType;

use super::{NO_ROW, TypeOr};
use crate::error::{Construct, Location, Misroutine, SqlError};
use crate::lower::spelt;
use crate::routine::{Param, Passing, Returns, RoutineKind, Row, Rows, unnamed};
use crate::syntax::ast::{Expr, FormulaDef};
use crate::syntax::parser::{Kind, Parser, Symbol};

/// What is between the parentheses of a routine that is declared.
#[derive(Default)]
pub(super) struct Said {
    /// What it takes.
    pub(super) params: Vec<Param>,
    /// What each of those is by default.
    pub(super) defaults: Vec<Option<Expr>>,
    /// Which way each goes, if it gives one.
    pub(super) passing: Vec<Passing>,
    /// What it gives.
    outs: Vec<(Option<String>, ValueType)>,
}

impl Said {
    /// What it gives of `rows`, of which each is what it gives: nothing if it gives none.
    fn row(&self, rows: Rows) -> Option<Returns> {
        let row = match self.outs.as_slice() {
            [] => return None,
            [(None, value_type)] => Row::Value(value_type.clone()),
            outs => {
                let outs = (1_usize..).zip(outs).map(|(place, (name, value_type))| {
                    let name = name.clone().unwrap_or_else(|| unnamed(place));
                    (name, value_type.clone())
                });
                Row::Columns(outs.collect())
            }
        };
        Some(Returns::new(row, rows))
    }
}

impl Parser<'_> {
    /// `( [{IN | OUT | INOUT}] [name] type [{DEFAULT | =} value], … )`: what a routine takes and
    /// gives, and what each is by default.
    pub(super) fn passed_values(&mut self) -> Result<Said, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let mut said = Said::default();
        if self.eat_symbol(Symbol::Close) {
            return Ok(said);
        }
        let mut names: Vec<String> = Vec::new();
        loop {
            let at = self.at();
            if self.is_word(0, "variadic") {
                return Err(self.unsupported(Construct::Function));
            }
            let passing = self.goes();
            let name = if self.is_type_alone() {
                None
            } else {
                Some(self.catalog_name()?.folded)
            };
            if let Some(name) = &name {
                if names.contains(name) {
                    let why = Misroutine::Named(name.clone());
                    return Err(SqlError::Routine { at, why });
                }
                names.push(name.clone());
            }
            let value_type = self.type_of_value()?;
            said.passing.push(passing);
            if passing != Passing::In {
                said.outs.push((name.clone(), value_type.clone()));
            }
            if passing != Passing::Out {
                self.value_taken(&mut said, Param::new(name, value_type), at)?;
            }
            if !self.eat_symbol(Symbol::Comma) {
                break;
            }
        }
        self.expect_symbol(Symbol::Close, ")")?;
        if said.outs.is_empty() {
            said.passing.clear();
        }
        Ok(said)
    }

    /// `IN`, `OUT`, `INOUT` or nothing.
    fn goes(&mut self) -> Passing {
        if self.eat("out") {
            Passing::Out
        } else if self.eat("inout") || (self.eat("in") && self.eat("out")) {
            Passing::InOut
        } else {
            Passing::In
        }
    }

    /// `[{DEFAULT | =} value]` of `param`, which is one that `said` has from then on.
    fn value_taken(&mut self, said: &mut Said, param: Param, at: Location) -> Result<(), SqlError> {
        if self.eat("default") || self.eat_symbol(Symbol::Eq) {
            let FormulaDef { value, written } = self.written(Self::expr)?;
            said.params.push(param.or(written));
            said.defaults.push(Some(value));
        } else if said.defaults.last().is_some_and(Option::is_some) {
            let why = Misroutine::Needed;
            return Err(SqlError::Routine { at, why });
        } else {
            said.params.push(param);
            said.defaults.push(None);
        }
        Ok(())
    }

    /// What a routine of this `kind` gives, whose name is `at` this place: what is `OUT` in what is
    /// `said`, which `RETURNS` may say again.
    pub(super) fn result(
        &mut self,
        kind: RoutineKind,
        said: &Said,
        at: Location,
    ) -> Result<Returns, SqlError> {
        let refused = |why| SqlError::Routine { at, why };
        if kind == RoutineKind::Procedure {
            let none = || Returns::new(Row::Void, Rows::First);
            return Ok(said.row(Rows::First).unwrap_or_else(none));
        }
        if !self.eat("returns") {
            let given = said.row(Rows::First);
            return given.ok_or_else(|| refused(Misroutine::NoResult));
        }
        let Some(one) = said.row(Rows::First) else {
            let returns = self.returns()?;
            if let Row::Columns(columns) = returns.row() {
                let is_taken = |name: &String| {
                    let mut params = said.params.iter();
                    params.any(|param| param.name() == Some(name))
                };
                if let Some((name, _)) = columns.iter().find(|(name, _)| is_taken(name)) {
                    return Err(refused(Misroutine::Named(name.clone())));
                }
            }
            return Ok(returns);
        };
        let rows = if self.eat("setof") {
            Rows::All
        } else {
            Rows::First
        };
        let is_it = if let Some(value_type) = one.value_type() {
            !self.is_any(NO_ROW) && self.type_of_value()? == *value_type
        } else {
            self.eat("record")
        };
        if !is_it {
            let of = one.value_type().map_or_else(|| "record".to_owned(), spelt);
            return Err(refused(Misroutine::Result(of)));
        }
        Ok(Returns::new(one.row().clone(), rows))
    }

    /// `type`, `SETOF type` or `TABLE ( name type, … )`: what a function gives.
    fn returns(&mut self) -> Result<Returns, SqlError> {
        if self.is_word(0, "table") && matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
            self.bump();
            self.bump();
            let mut columns: Vec<(String, ValueType)> = Vec::new();
            loop {
                let at = self.at();
                let name = self.catalog_name()?.folded;
                if columns.iter().any(|(column, _)| *column == name) {
                    let why = Misroutine::Named(name);
                    return Err(SqlError::Routine { at, why });
                }
                columns.push((name, self.type_of_value()?));
                if !self.eat_symbol(Symbol::Comma) {
                    break;
                }
            }
            self.expect_symbol(Symbol::Close, ")")?;
            return Ok(Returns::new(Row::Columns(columns), Rows::All));
        }
        let rows = if self.eat("setof") {
            Rows::All
        } else {
            Rows::First
        };
        if self.is_any(NO_ROW) || rows == Rows::All && self.is_any(&["trigger", "void"]) {
            return Err(self.unsupported(Construct::Function));
        }
        if self.eat("trigger") {
            return Ok(Returns::new(Row::Trigger, rows));
        }
        if self.eat("void") {
            return Ok(Returns::new(Row::Void, rows));
        }
        let row = match self.type_or_table()? {
            TypeOr::Value(value_type) => Row::Value(value_type),
            TypeOr::Table(table) => {
                let _new = self.mentions.tables.insert(table.clone());
                Row::Table(table)
            }
        };
        Ok(Returns::new(row, rows))
    }
}
