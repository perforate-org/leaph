//! Functions that do something to a table and are called by another, or by a statement.
//!
//! What one does is there between what is before the call and what is after it, with fields of its
//! own for its variables. So a call is no stage itself, however deep it is.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind};
use leaph_gql::type_check::PropertySchema;

use super::{GIVEN, Made, OWN, Shared, Steps, WITHIN, is_fixed, variables};
use crate::error::{Construct, Location, SqlError};
use crate::lower::expr::{Scope, nullable};
use crate::lower::shown::Look;
use crate::lower::steps::Names;
use crate::lower::subquery::Subqueries;
use crate::lower::table::{Column, Table};
use crate::lower::trigger::either;
use crate::lower::{routine, variable};
use crate::routine::OnNull;
use crate::syntax::ast as sql;

/// What is put down before what a function does that is called.
#[derive(Default)]
struct Given {
    fields: Vec<(String, Expr)>,
}

impl Given {
    /// What reads `value` from then on, which the field `name` has unless it is always the same.
    fn put(&mut self, name: String, value: Expr) -> Expr {
        // The names of what calls it are what they are for as long as it goes on.
        if is_fixed(&value) || matches!(value.kind, ExprKind::Variable(_)) {
            return value;
        }
        let read = variable(name.clone());
        self.fields.push((name, value));
        read
    }
}

/// Nothing, as the value of what is not called.
fn nothing() -> Expr {
    Expr::new(ExprKind::Literal(Value::Null))
}

/// Refuses what `program`, whose text begins `at` this place, does if a call of it could come to
/// nothing: `given` has what it is given.
pub(in crate::lower) fn check(
    (program, at): (&sql::Program, Location),
    given: [Table; 2],
    schema: &dyn PropertySchema,
) -> Result<(), SqlError> {
    let shared = Shared::new(schema, Vec::new(), Construct::Function);
    let is_called = Expr::new(ExprKind::Literal(Value::Bool(true)));
    let outer = Scope::new(&given);
    let nothing = sql::Expr {
        kind: sql::ExprKind::Literal(Value::Null),
        at,
    };
    let mut names = Names::new(
        &program.name,
        vec![variables(program, Some(is_called))],
        Some(&outer),
    );
    if let Some(rows) = &program.rows {
        names = names.giving(rows.clone());
    }
    let mut steps = Steps {
        shared: &shared,
        sql: &nothing,
        program,
        prefix: OWN.to_owned(),
        names,
        made: Vec::new(),
    };
    let last = (&program.value, steps.own(sql::ROW_NUMBER));
    let _value = steps.all(&program.steps, Some(last), &[])?;
    Ok(())
}

impl Shared<'_> {
    /// What the fields begin with of the function that is called next.
    fn within(&self) -> String {
        let nth = self.calls.get().saturating_add(1);
        self.calls.set(nth);
        format!("{WITHIN}{nth}.")
    }
}

impl Steps<'_> {
    /// Does what `call` does where `path` is true, or wherever this is if there is none, and has what
    /// it `gives` from then on.
    pub(super) fn call(
        &mut self,
        call: &sql::Called,
        path: Option<&String>,
        gives: &sql::Gains,
    ) -> Result<(), SqlError> {
        let at = call.function.at;
        let refused = || SqlError::unsupported(Construct::Function, at);
        let prefix = self.shared.within();
        let path = path.map(|path| self.names.column(None, path)).transpose()?;
        let path = path.map(|path| path.read);
        let asking = Subqueries::new(self.shared.nest(None));
        let scope = self.names.scope(Some(&asking));
        let way = scope.way(call)?;
        let Some(program) = way.program().filter(|program| program.changes()) else {
            let of = way.routine.returns().value_type().ok_or_else(refused)?;
            let sql::Gains::Value(name) = gives else {
                return Err(refused());
            };
            let mut value = Expr::new(scope.called(call, self.sql)?);
            if let Some(path) = path {
                value = either(path, value, nothing());
            }
            let mut given = Given::default();
            let read = given.put(self.own(name), value);
            self.made.push(Made::of(asking, given.fields));
            return self.have(name, read, of);
        };
        let mut given = Given::default();
        let mut reads = Vec::new();
        for (place, (value, _)) in scope.given(call, way)?.into_iter().enumerate() {
            let value = match &path {
                // What is given may be an error where nothing is called.
                Some(path) if !routine::is_read(&value) => either(path.clone(), value, nothing()),
                Some(_) | None => value,
            };
            reads.push(given.put(format!("{prefix}{GIVEN}{place}"), value));
        }
        self.made.push(Made::of(asking, given.fields));
        let is_called = self.is_called((way, &reads), path, &prefix);
        let tables = routine::tables(&way.routine, &reads);
        let outer = Scope::new(&tables);
        let mut names = Names::new(
            &program.name,
            vec![variables(program, Some(is_called))],
            Some(&outer),
        );
        if let Some(rows) = &program.rows {
            names = names.giving(rows.clone());
        }
        let reads = program.reads.iter().cloned();
        self.shared.looks_at.borrow_mut().extend(reads);
        let mut steps = Steps {
            shared: self.shared,
            sql: self.sql,
            program,
            prefix,
            names,
            made: std::mem::take(&mut self.made),
        };
        let field = match gives {
            sql::Gains::Value(name) => self.own(name),
            sql::Gains::Rows(_) => steps.own(sql::ROW_NUMBER),
        };
        // That it is one is told even where nobody asks for it.
        let _new = self.shared.told.borrow_mut().insert(field.clone());
        let value = steps.all(&program.steps, Some((&program.value, field)), &[])?;
        let list = program.list.as_ref();
        let list = list
            .map(|list| steps.names.column(None, list))
            .transpose()?;
        self.made = steps.made;
        match (gives, &program.rows, list) {
            (sql::Gains::Value(name), None, _) => {
                let value = value.ok_or_else(refused)?;
                self.have(name, value, &program.returns)
            }
            (sql::Gains::Rows(name), Some(columns), Some(list)) => {
                self.names.have_list((name, list.read), columns)
            }
            (sql::Gains::Value(_) | sql::Gains::Rows(_), _, _) => Err(refused()),
        }
    }

    /// Has the variable `name` be what `read` reads, which is of the type `of`.
    fn have(
        &mut self,
        name: &str,
        read: Expr,
        of: &leaph_gql::ast::ValueType,
    ) -> Result<(), SqlError> {
        let look = Look {
            value_type: Some(nullable(of)),
            ..Look::PLAIN
        };
        let name = name.to_owned();
        self.names.give(None, vec![Column { name, read, look }])
    }

    /// Whether `way` does anything that `reads` read what it is given, where `path` is true if that
    /// is said: not where it is strict and one of those is null.
    fn is_called(
        &mut self,
        (way, reads): (&sql::Way, &[Expr]),
        path: Option<Expr>,
        prefix: &str,
    ) -> Expr {
        let mut all: Vec<_> = path.into_iter().collect();
        let is_strict = way.routine.on_null() == OnNull::Null;
        for read in reads.iter().filter(|_| is_strict) {
            let missing = Expr::new(ExprKind::IsNull(Box::new(read.clone())));
            all.push(Expr::new(ExprKind::Not(Box::new(missing))));
        }
        let all = super::super::all(all);
        let all = all.unwrap_or_else(|| Expr::new(ExprKind::Literal(Value::Bool(true))));
        if matches!(all.kind, ExprKind::Variable(_)) {
            return all;
        }
        let mut given = Given::default();
        let read = given.put(format!("{prefix}{GIVEN}"), all);
        self.made.push(Made::Reckon(Vec::new(), given.fields));
        read
    }
}
