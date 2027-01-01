//! The operators that addresses of the Internet and vectors share with integers, arrays and searches.

use leaph_gql::ast::{BinaryOp, Expr, ExprKind, ValueType};
use leaph_gql::postgres::PostgresFunction;

use super::arguments::Arguments;
use super::expr::Scope;
use super::function::{call, given};
use super::known::{Known, value};
use crate::error::SqlError;
use crate::literal;
use crate::syntax::ast as sql;

/// Whether it is an address or a network that `known` is of.
const fn is_address(known: &Known) -> bool {
    matches!(known.declared, Some(ValueType::Inet | ValueType::Cidr))
}

/// Whether it is a vector that `known` is of.
const fn is_vector(known: &Known) -> bool {
    matches!(known.declared, Some(ValueType::Vector { .. }))
}

/// What the function called `name` is where an argument is an address, if it is another then.
fn named(name: &str) -> Option<PostgresFunction> {
    Some(match name {
        "int8and" => PostgresFunction::AddressAnd,
        "int8or" => PostgresFunction::AddressOr,
        "int8not" => PostgresFunction::AddressInverted,
        "int8shl" => PostgresFunction::IsWithin,
        "int8shr" => PostgresFunction::HasWithin,
        "arrayoverlap" => PostgresFunction::NetworksOverlap,
        _ => return None,
    })
}

/// What `left op right` is where a side is a vector or an address: an address is as far from
/// another, or so many before or after it.
fn between(left: &Known, op: BinaryOp, right: &Known) -> Option<PostgresFunction> {
    let is_open = |known: &Known| known.declared.is_none() && known.width.is_none();
    if is_vector(left) && (is_vector(right) || is_open(right)) || is_open(left) && is_vector(right)
    {
        return match op {
            BinaryOp::Add => Some(PostgresFunction::NumbersAdded),
            BinaryOp::Sub => Some(PostgresFunction::NumbersTaken),
            BinaryOp::Mul => Some(PostgresFunction::NumbersMultiplied),
            BinaryOp::Div => None,
        };
    }
    if !is_address(left) && !is_address(right) {
        return None;
    }
    let has_number = left.width.is_some() || right.width.is_some();
    match op {
        BinaryOp::Add => Some(PostgresFunction::AddressMoved),
        BinaryOp::Sub if has_number => Some(PostgresFunction::AddressMovedBack),
        BinaryOp::Sub => Some(PostgresFunction::AddressesBetween),
        BinaryOp::Mul | BinaryOp::Div => None,
    }
}

/// The type of `left op right`, if a side is an address or a vector.
pub(super) fn type_between(left: &Known, op: BinaryOp, right: &Known) -> Option<ValueType> {
    between(left, op, right).and_then(|function| given(function.result()))
}

/// `left op right`, if a side is an address or a vector.
pub(super) fn reckoned(
    (left, of_left): (&Expr, &Known),
    op: BinaryOp,
    (right, of_right): (&Expr, &Known),
) -> Option<ExprKind> {
    let function = between(of_left, op, of_right)?;
    let is_turned = function == PostgresFunction::AddressMoved && !is_address(of_left);
    let sides = if is_turned {
        [right, left]
    } else {
        [left, right]
    };
    Some(called(function, sides.map(Expr::clone).into()))
}

/// `function` of `values`, of which a quoted literal is of the type that its place wants.
fn called(function: PostgresFunction, values: Vec<Expr>) -> ExprKind {
    let count = values.len();
    let values = values.into_iter().enumerate().map(|(place, value)| {
        let own = function.argument(place, count).and_then(given);
        match own {
            Some(own) => literal::beside(value, &own),
            None => value,
        }
    });
    call(function.name(), values.collect())
}

impl Scope<'_> {
    /// `function`, which is `own` for the types of its arguments.
    pub(super) fn overloaded(
        self,
        function: &sql::Function,
        own: PostgresFunction,
    ) -> Result<ExprKind, SqlError> {
        let values = function.args.iter().filter_map(value);
        let values = values.map(|value| self.expr(value));
        Ok(called(own, values.collect::<Result<_, _>>()?))
    }
}

/// What `function` is, if it is another where an argument is an address or a vector.
pub(super) fn of_own_types(
    function: &sql::Function,
    args: &Arguments<'_, '_>,
) -> Option<PostgresFunction> {
    if function.name == "set_masklen" {
        let is_network = args.type_of(0) == Some(ValueType::Cidr);
        return is_network.then_some(PostgresFunction::NetworkWithin);
    }
    if function.name == "tsquery_phrase" {
        let is_near = args.known().any(is_vector);
        return is_near.then_some(PostgresFunction::Euclidean);
    }
    let own = named(&function.name)?;
    args.known().any(is_address).then_some(own)
}
