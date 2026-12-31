//! What is known of the arguments of a function.

use std::cell::OnceCell;

use leaph_gql::ast::ValueType;

use super::expr::{Scope, dimensions};
use super::known::{Known, common_of_known, is_open, value};
use crate::syntax::ast as sql;

/// The arguments of a function that are values, and what is known of each.
///
/// Each is looked at once at most, however many ask of it: were it twice, those of a function
/// within a function would be four times, and so on.
pub(super) struct Arguments<'s, 'e> {
    /// Where they are read.
    scope: Scope<'s>,
    /// Each, with what is known of it once that has been asked for.
    values: Vec<(&'e sql::Expr, OnceCell<Known>)>,
}

impl<'s, 'e> Arguments<'s, 'e> {
    /// Those of `function`, which is read in `scope`.
    pub(super) fn of(scope: Scope<'s>, function: &'e sql::Function) -> Self {
        let values = function.args.iter().filter_map(value);
        Self {
            scope,
            values: values.map(|value| (value, OnceCell::new())).collect(),
        }
    }

    /// How many they are.
    pub(super) const fn count(&self) -> usize {
        self.values.len()
    }

    /// What is known of each, in order.
    pub(super) fn known(&self) -> impl DoubleEndedIterator<Item = &Known> {
        self.values.iter().map(|one| self.look(one))
    }

    /// What is known of the first.
    pub(super) fn first(&self) -> Known {
        self.known().next().cloned().unwrap_or_default()
    }

    /// The type that the one at the `place` says it is of.
    pub(super) fn type_of(&self, place: usize) -> Option<ValueType> {
        let one = self.values.get(place)?;
        self.look(one).declared.clone()
    }

    /// What is known of what is one of them.
    pub(super) fn any(&self) -> Known {
        let said = self.values.iter().filter(|(value, _)| !is_open(value));
        common_of_known(said.map(|one| self.look(one).clone()))
    }

    /// The type of the array among them, the first of the most dimensions.
    pub(super) fn array(&self) -> Option<ValueType> {
        let own = self.known().filter_map(|known| known.declared.as_ref());
        let arrays = own.filter(|own| matches!(own, ValueType::List { .. }));
        arrays.rev().max_by_key(|own| dimensions(own)).cloned()
    }

    /// The two of them, if they are two.
    pub(super) fn both(&self) -> Option<[(&'e sql::Expr, Known); 2]> {
        let [left, right] = self.values.as_slice() else {
            return None;
        };
        Some([left, right].map(|one| (one.0, self.look(one).clone())))
    }

    /// What is known of `one`.
    fn look<'a>(&self, (value, known): &'a (&'e sql::Expr, OnceCell<Known>)) -> &'a Known {
        known.get_or_init(|| self.scope.known(value))
    }
}
