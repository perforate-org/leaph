//! Defaults that each row has a value of its own of, such as the next number of a sequence: a call
//! draws it, and does so once however often it is read.

use leaph_gql::ast::{
    CallProcedureStatement, Expr, ExprKind, ObjectName, Overriding, SimpleQueryStatement, YieldItem,
};
use leaph_gql::postgres::Drawn;
use leaph_gql::token::Span;

use super::variable;

/// What `value`, the default of a column, calls to draw a value, and by what.
pub(super) fn drawing(value: &Expr) -> Option<(Drawn, &[Expr])> {
    let ExprKind::FunctionCall { name, args, .. } = &value.kind else {
        return None;
    };
    let [name] = name.parts.as_slice() else {
        return None;
    };
    Some((Drawn::named(name)?, args))
}

/// The statement that binds a value that `drawn` gives by `args` to the variable called `value`.
pub(super) fn draw(drawn: Drawn, args: Vec<Expr>, value: String) -> SimpleQueryStatement {
    SimpleQueryStatement::CallProcedure(CallProcedureStatement {
        span: Span::DUMMY,
        optional: false,
        name: ObjectName::simple(drawn.name()),
        args,
        yield_items: Some(vec![YieldItem {
            span: Span::DUMMY,
            name: Drawn::VALUE.to_owned(),
            alias: Some(value),
        }]),
    })
}

/// A column whose default is drawn, and the variable that has what a row gets.
pub(super) struct Fresh {
    column: String,
    variable: String,
    drawn: Drawn,
    args: Vec<Expr>,
}

impl Fresh {
    /// Those of `defaults`, by their columns, that are drawn, and all of `defaults`, where these
    /// are read of their variables.
    pub(super) fn apart(defaults: Vec<(String, Expr)>) -> (Vec<Self>, Vec<(String, Expr)>) {
        let mut fresh = Vec::new();
        let defaults = defaults.into_iter().map(|(column, value)| {
            let Some((drawn, args)) = drawing(&value) else {
                return (column, value);
            };
            let own = Self {
                variable: format!("__own{}", fresh.len()),
                column: column.clone(),
                drawn,
                args: args.to_vec(),
            };
            let value = variable(own.variable.clone());
            fresh.push(own);
            (column, value)
        });
        let defaults = defaults.collect();
        (fresh, defaults)
    }

    /// Those of `fresh` that `given`, what the row says of its columns, leaves out, and whose
    /// variable `is_read`, and how the row that says them says its own numbers. `None` where it
    /// says one itself: whether it may is for the host to say, which would not be asked.
    pub(super) fn read(
        fresh: Vec<Self>,
        given: &[(String, Expr)],
        overriding: Overriding,
        is_read: impl Fn(&str) -> bool,
    ) -> Option<(Vec<Self>, Overriding)> {
        let is_given = |fresh: &Self| given.iter().any(|(column, _)| *column == fresh.column);
        let (said, left): (Vec<_>, Vec<_>) = fresh.into_iter().partition(is_given);
        let is_read = |fresh: &Self| is_read(&fresh.variable);
        let read = left.into_iter().filter(is_read).collect::<Vec<_>>();
        let is_number = |fresh: &Self| fresh.drawn == Drawn::Next;
        if !read.iter().any(is_number) {
            return Some((read, overriding));
        }
        let is_asked = overriding == Overriding::Unsaid && said.iter().any(is_number);
        // The number is of the sequence that the column has, whoever may give it another.
        (!is_asked).then_some((read, Overriding::System))
    }

    /// The statement that draws it for each row.
    pub(super) fn call(&self) -> SimpleQueryStatement {
        draw(self.drawn, self.args.clone(), self.variable.clone())
    }

    /// What the row says of its column.
    pub(super) fn given(self) -> (String, Expr) {
        (self.column, variable(self.variable))
    }
}
