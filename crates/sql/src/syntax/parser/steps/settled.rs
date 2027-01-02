//! What of a function is never reached where a trigger calls it.
//!
//! One function often serves several tables and events, and tells them apart by `TG_OP` and its
//! like. What it does for others is nothing here: it may be of columns that this table lacks, and
//! nothing has to be ready for it.

use std::collections::BTreeMap;

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;

use crate::syntax::ast::{Expr, ExprKind, Negation, Operator};

/// The texts that are known before the function is called, by the names that it reads them by.
#[derive(Default)]
pub(super) struct Told(BTreeMap<String, String>);

impl Told {
    /// Has `name` be `text`, if that is known, and nothing that is otherwise.
    pub(super) fn tell(&mut self, name: &str, text: Option<String>) {
        let _before = match text {
            Some(text) => self.0.insert(name.to_owned(), text),
            None => self.0.remove(name),
        };
    }

    /// The text that `expr` is, if that is known.
    pub(super) fn text<'a>(&'a self, expr: &'a Expr) -> Option<&'a str> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "what else there is comes to something that is not known before"
        )]
        match &expr.kind {
            ExprKind::Literal(Value::Text(text)) => Some(text),
            ExprKind::Column {
                table: None,
                column,
            } => self.0.get(&column.folded).map(String::as_str),
            ExprKind::Paren(inner) => self.text(inner),
            _ => None,
        }
    }

    /// Whether `holds` does, if that is known.
    pub(super) fn truth(&self, holds: &Expr) -> Option<bool> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "what else there is comes to something that is not known before"
        )]
        match &holds.kind {
            ExprKind::Paren(inner) => self.truth(inner),
            ExprKind::Not(inner) => self.truth(inner).map(|is_so| !is_so),
            ExprKind::Binary(left, Operator::And, right) => {
                match (self.truth(left), self.truth(right)) {
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ => None,
                }
            }
            ExprKind::Binary(left, Operator::Or, right) => {
                match (self.truth(left), self.truth(right)) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    _ => None,
                }
            }
            ExprKind::Binary(left, Operator::Compare(how), right) => {
                let is_same = self.text(left)? == self.text(right)?;
                match how {
                    CmpOp::Eq => Some(is_same),
                    CmpOp::Ne => Some(!is_same),
                    _ => None,
                }
            }
            ExprKind::InList(expr, list, negation) => {
                let text = self.text(expr)?;
                let all = list.iter().map(|one| self.text(one));
                let all = all.collect::<Option<Vec<_>>>()?;
                Some(all.contains(&text) == matches!(negation, Negation::Plain))
            }
            _ => None,
        }
    }
}
