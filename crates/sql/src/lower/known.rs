//! What is known of the type of a value before it is computed.

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, UnaryOp, ValueType};
use leaph_gql::postgres::{PostgresFunction, PostgresResult};
use leaph_gql::spelling;
use leaph_gql::type_check::types::{
    decimal_vt, is_decimal_vt, is_float_vt, is_integer_vt, is_string_vt, of_any_precision,
};

use super::arguments::Arguments;
use super::day::{Dated, clocked, dated, is_clock, lasting, later};
use super::expr::{Scope, dimensions, entry, innermost, is_array, is_quoted, is_whole, nullable};
use super::function::{
    Bits, GROUPING, array_of, float, given, gives_array, gives_one, of_bits, result, text,
    type_given, zoned_datetime,
};
use super::label::OfType;
use super::merge::MERGE_ACTION;
use super::overloaded::{self, of_own_types};
use super::search::of_search;
use super::shown::{Look, wider};
use super::window::Ranked;
use crate::catalog::ColumnType;
use crate::literal::{is_moment, is_wider};
use crate::syntax::ast as sql;

/// What is known of the type of a value.
#[derive(Clone, Default)]
pub(super) struct Known {
    /// The type that it says it is of, without whether it may be null: that of a cast, of a
    /// column, or of a date or a time that is so much earlier or later.
    pub(super) declared: Option<ValueType>,
    /// The type of the integer that it is, if it is one: as wide as the widest that it is made of.
    pub(super) width: Option<ValueType>,
}

impl Known {
    /// That of a value which says that it is `declared`.
    fn of(declared: ValueType) -> Self {
        // What it is used with, or made into, has as many digits of a second as it has.
        let declared = of_any_precision(declared);
        Self {
            width: is_integer_vt(&declared).then(|| declared.clone()),
            declared: Some(declared),
        }
    }

    /// The same where it may say nothing.
    fn said(declared: Option<ValueType>) -> Self {
        declared.map_or_else(Self::default, Self::of)
    }

    /// That of a truth value.
    fn truth() -> Self {
        Self::of(ColumnType::Truth.value_type())
    }

    /// That of the integer `number`.
    fn number(number: i64) -> Self {
        Self::integer(if i32::try_from(number).is_ok() {
            ColumnType::Int4
        } else {
            ColumnType::Int8
        })
    }

    /// That of an integer that is as wide as those of `column`, though nothing declares it.
    fn integer(column: ColumnType) -> Self {
        Self {
            declared: None,
            width: Some(column.value_type()),
        }
    }

    /// The type of the number that it is, if it is one: whatever the length and the number of digits
    /// that is declared.
    pub(super) fn number_type(&self) -> Option<ValueType> {
        if let Some(width) = &self.width {
            return Some(width.clone());
        }
        let declared = self.declared.as_ref()?;
        if is_decimal_vt(declared) {
            return Some(decimal_vt(None));
        }
        is_float_vt(declared).then(|| declared.clone())
    }

    /// The type that a quoted literal beside it is of too.
    pub(super) fn beside(self) -> Option<ValueType> {
        self.declared.or(self.width)
    }

    /// What is known of what an operator of two numbers makes of it and `other`: an integer of two,
    /// as wide as the wider, or else a decimal, unless one of them is a float.
    fn reckoned(&self, other: &Self) -> Self {
        if let (Some(one), Some(other)) = (&self.width, &other.width) {
            return Self {
                declared: None,
                width: wider(one.clone(), other.clone()),
            };
        }
        let both = self.number_type().zip(other.number_type());
        Self::said(both.map(|(one, other)| {
            if is_float_vt(&one) || is_float_vt(&other) {
                float()
            } else {
                decimal_vt(None)
            }
        }))
    }

    /// Whether it says that it is a decimal.
    fn is_exact(&self) -> bool {
        self.declared.as_ref().is_some_and(is_decimal_vt)
    }

    /// Whether it says that it is a date.
    pub(super) fn is_date(&self) -> bool {
        self.declared == Some(ValueType::Date)
    }

    /// Whether it says that it is a truth value.
    pub(super) const fn is_truth(&self) -> bool {
        matches!(self.declared, Some(ValueType::Bool { .. }))
    }
}

/// The type that values of `types` have in common, if each of them says one: of numbers that are not
/// of one, what an operator makes of them, of dates and times the one that the others are too,
/// and of others the first.
pub(super) fn common_type(types: impl IntoIterator<Item = Option<ValueType>>) -> Option<ValueType> {
    let mut types = types.into_iter();
    let first = types.next()??;
    types.try_fold(first, |one, other| {
        let other = other?;
        if one == other {
            return Some(one);
        }
        if is_wider(&other, &one) {
            return Some(other);
        }
        let both = Known::of(one.clone()).reckoned(&Known::of(other));
        Some(both.beside().unwrap_or(one))
    })
}

/// The value that `argument` is.
pub(super) const fn value(argument: &sql::Argument) -> Option<&sql::Expr> {
    match argument {
        sql::Argument::Value(value) => Some(value),
        sql::Argument::Star => None,
    }
}

/// Whether `sql` is `NULL`.
const fn is_null(sql: &sql::Expr) -> bool {
    matches!(sql.kind, sql::ExprKind::Literal(Value::Null))
}

impl Scope<'_> {
    /// The type that `sql` says it is of, as [`Known`] has it.
    pub(super) fn type_of(self, sql: &sql::Expr) -> Option<ValueType> {
        self.known(sql).declared
    }

    /// The type of the integer that `sql` gives, if it gives one, as [`Known`] has it.
    pub(super) fn width(self, sql: &sql::Expr) -> Option<ValueType> {
        self.known(sql).width
    }

    /// What is known of the type of `sql`.
    ///
    /// All of it is looked at at once: were the type and the width each looked for in what `sql` is
    /// made of, one within another would be twice, and so on.
    pub(super) fn known(self, sql: &sql::Expr) -> Known {
        match &sql.kind {
            sql::ExprKind::Paren(inner) => self.known(inner),
            sql::ExprKind::Unary(op, inner) => {
                let known = self.known(inner);
                if *op == UnaryOp::Neg && is_clock(&known) {
                    return Known::of(ValueType::Duration);
                }
                known
            }
            sql::ExprKind::Literal(Value::Int64(number)) => Known::number(*number),
            sql::ExprKind::Literal(Value::Decimal(_)) => Known::of(decimal_vt(None)),
            sql::ExprKind::Literal(Value::Bool(_)) => Known::truth(),
            sql::ExprKind::Literal(Value::Duration(..)) => Known::of(ValueType::Duration),
            sql::ExprKind::Cast(inner, target) => {
                Known::of(self.as_deep(inner, &nullable(&Self::cast_type(target))))
            }
            sql::ExprKind::Column { table, column } => {
                if let Some((owner, field)) = self.part(table.as_ref(), column) {
                    return Known::said(owner.type_of(&field).map(nullable));
                }
                let owner = self.owner(table.as_ref(), column).ok();
                let declared = owner.and_then(|owner| owner.type_of(column).map(nullable));
                Known::said(declared.or_else(|| self.is_row(sql).then(text)))
            }
            sql::ExprKind::Binary(left, op, right) => self.known_by(left, *op, right),
            sql::ExprKind::Array(entries) => {
                let of = self.known_of_any(entries.iter());
                let entry = of.declared.or(of.width).or_else(|| {
                    let is_text = !entries.is_empty() && entries.iter().all(is_quoted);
                    is_text.then(text)
                });
                Known::said(entry.map(array_of))
            }
            sql::ExprKind::Element(array, _) => {
                let of = self.type_of(array);
                Known::said(match of {
                    Some(ValueType::Json) => of,
                    of => of.as_ref().and_then(entry),
                })
            }
            sql::ExprKind::Function(function) => self.known_given_by(function),
            sql::ExprKind::Routine(call) => {
                let way = self.way(call).ok();
                let given = way.and_then(|way| way.routine.returns().value_type());
                Known::said(given.map(nullable))
            }
            sql::ExprKind::Program(program) => Known::said(Some(nullable(&program.returns))),
            sql::ExprKind::Over(over) => match Ranked::named(&over.function.name) {
                Some(ranked) => match ranked.given() {
                    Some(given) => Known::of(given),
                    None => self.known_of_any(ranked.among(&over.function.args)),
                },
                None => self.known_given_by(&over.function),
            },
            sql::ExprKind::Case {
                whens, otherwise, ..
            } => {
                let results = whens.iter().map(|when| &when.result);
                self.known_of_any(results.chain(otherwise.as_deref()))
            }
            sql::ExprKind::Subquery(query) => Known::said(self.look_in(query).value_type),
            sql::ExprKind::Rows(query) => Known::said(self.look_in(query).value_type.map(array_of)),
            sql::ExprKind::Not(_)
            | sql::ExprKind::IsNull(..)
            | sql::ExprKind::IsTruth(..)
            | sql::ExprKind::IsDistinct(..)
            | sql::ExprKind::InList(..)
            | sql::ExprKind::Between { .. }
            | sql::ExprKind::Exists(_)
            | sql::ExprKind::InQuery(..) => Known::truth(),
            #[cfg(feature = "cypher")]
            sql::ExprKind::Quantified { .. } | sql::ExprKind::Like { .. } => Known::truth(),
            sql::ExprKind::Row(_) | sql::ExprKind::Tuple(_) => Known::of(text()),
            sql::ExprKind::Told(..) => Known::of(text()),
            sql::ExprKind::Alike(value, other) => match self.type_of(other) {
                Some(value_type) => Known::of(value_type),
                None => self.known(value),
            },
            sql::ExprKind::Attempt(_)
            | sql::ExprKind::Literal(_)
            | sql::ExprKind::Parameter(_)
            | sql::ExprKind::Raise(_) => Known::default(),
            sql::ExprKind::Given(_, said) => Known::of(said.clone()),
        }
    }

    /// The same of `left op right`.
    pub(super) fn known_by(self, left: &sql::Expr, op: sql::Operator, right: &sql::Expr) -> Known {
        match op {
            sql::Operator::Arithmetic(op) => self.known_chained(left, op, right),
            sql::Operator::Modulo => {
                of_numbers((left, self.known(left)), (right, self.known(right)))
            }
            sql::Operator::Json(function) => Known::said(result(function)),
            sql::Operator::Concat => self.known_joined(left, right),
            sql::Operator::And
            | sql::Operator::Or
            | sql::Operator::Compare(_)
            | sql::Operator::Matches(_) => Known::truth(),
        }
    }

    /// The same of what the arithmetic `op` makes of `left` and `right`. Chains may be long, and are
    /// followed without going deeper.
    fn known_chained(self, left: &sql::Expr, op: BinaryOp, right: &sql::Expr) -> Known {
        let mut links = vec![(left, op, right)];
        let mut first = left;
        while let sql::ExprKind::Binary(left, sql::Operator::Arithmetic(op), right) = &first.kind {
            links.push((left, *op, right));
            first = left;
        }
        let links = links.into_iter().rev();
        links.fold(self.known(first), |known, (left, op, right)| {
            known_reckoned((left, known), op, (right, self.known(right)))
        })
    }

    /// The same of `left || right`, where a chain is followed likewise.
    fn known_joined(self, left: &sql::Expr, right: &sql::Expr) -> Known {
        let mut links = vec![(left, right)];
        let mut first = left;
        while let sql::ExprKind::Binary(left, sql::Operator::Concat, right) = &first.kind {
            links.push((left, right));
            first = left;
        }
        let links = links.into_iter().rev();
        links.fold(self.known(first), |known, (left, right)| {
            known_together((left, known), (right, self.known(right)))
        })
    }

    /// The type that `all` have in common, which the quoted literals and parameters among them are
    /// of too.
    pub(super) fn common_of<'a>(
        self,
        all: impl IntoIterator<Item = &'a sql::Expr>,
    ) -> Option<ValueType> {
        let all = all.into_iter();
        let is_open = |one: &sql::Expr| {
            is_null(one) || is_quoted(one) || matches!(one.kind, sql::ExprKind::Parameter(_))
        };
        let said = all.filter(|one| !is_open(one));
        common_type(said.map(|one| self.look(one).value_type))
    }

    /// What is known of the type of what is one of `all`.
    pub(super) fn known_of_any<'a>(self, all: impl IntoIterator<Item = &'a sql::Expr>) -> Known {
        let said = all.into_iter().filter(|one| !is_open(one));
        common_of_known(said.map(|one| self.known(one)))
    }

    /// What is known of the type of what `function` gives, or of each where it gives several.
    pub(super) fn known_given_by(self, function: &sql::Function) -> Known {
        let name = function.name.as_str();
        let args = Arguments::of(self, function);
        let first = || args.first();
        if let Some(of_type) = OfType::named(name) {
            let declared = args.known().find_map(|known| known.declared.clone());
            return Known::said(declared.map(|declared| of_type.given(declared)));
        }
        if let Some(own) = of_own_types(function, &args) {
            return Known::said(given(own.result()));
        }
        if let Some(own) = of_search(function, &args) {
            return Known::said(own.result());
        }
        match name {
            "min" | "max" | "any_value" | "abs" => first(),
            "nullif" => args.any(),
            "count" => Known::integer(ColumnType::Int8),
            "bool_and" | "bool_or" | "every" => Known::truth(),
            "sum" => summed(&first()),
            "avg" => averaged(&first()),
            "extract" => Known::of(decimal_vt(None)),
            "upper" | "lower" | "trim" | "btrim" | "ltrim" | "rtrim" | "substr" | "substring" => {
                let bytes = |of: &ValueType| matches!(of, ValueType::Bytes { .. });
                Known::of(first().declared.filter(bytes).unwrap_or_else(text))
            }
            "date_part" | "sin" | "cos" | "tan" | "cot" | "asin" | "acos" | "atan" | "atan2"
            | "sinh" | "cosh" | "tanh" | "degrees" | "radians" => Known::of(float()),
            // Of a decimal they are one, with the digits that a float does not have.
            "sqrt" | "exp" | "ln" | "log" | "log10" | "power" | "pow" => {
                let is_exact = args.known().any(Known::is_exact);
                Known::said((!is_exact).then(float))
            }
            "round" | "trunc" if function.args.len() > 1 => Known::of(decimal_vt(None)),
            "ceil" | "ceiling" | "floor" | "round" | "trunc" => {
                let of = first();
                Known::said(if of.is_exact() {
                    Some(decimal_vt(None))
                } else {
                    of.declared.filter(is_float_vt).map(|_| float())
                })
            }
            "mod" => args
                .both()
                .map_or_else(Known::default, |[left, right]| of_numbers(left, right)),
            "length" | "char_length" | "character_length" | "octet_length" | "bit_length" => {
                Known::integer(ColumnType::Int4)
            }
            "array_agg" => Known::said(first().declared.map(array_of)),
            "mode" | "percentile_cont" | "percentile_disc" => {
                Known::said(self.type_in_order(function, first().declared.as_ref()))
            }
            name if gives_array(name) => Known::said(args.array()),
            name if gives_one(name) => args.any(),
            "unnest" => Known::said(first().declared.as_ref().and_then(innermost)),
            MERGE_ACTION => Known::of(text()),
            "generate_subscripts" | GROUPING => Known::of(ColumnType::Int4.value_type()),
            "generate_series" => {
                let of = args.any();
                Known {
                    declared: first().declared.as_ref().map(beginning),
                    width: of.width,
                }
            }
            name => {
                let result = PostgresFunction::in_sql(name).map(PostgresFunction::result);
                let when = |given: fn(&ValueType) -> ValueType| {
                    Known::said(args.type_of(1).as_ref().map(given))
                };
                let known = match result {
                    Some(PostgresResult::Beginning) => when(beginning),
                    Some(PostgresResult::Converted) => when(converted),
                    _ => Known::said(type_given(name)),
                };
                let width = match of_bits(name) {
                    Some(Bits::First) => first().width,
                    Some(Bits::Widest) => args.any().width,
                    Some(Bits::Text) | None => known.width,
                };
                Known { width, ..known }
            }
        }
    }

    /// The type of what `function` finds among the values that it puts in order, by a fraction, or
    /// an array of them, that is of the type `by`.
    fn type_in_order(self, function: &sql::Function, by: Option<&ValueType>) -> Option<ValueType> {
        let key = function.order_by.first();
        let of = key.and_then(|key| self.type_of(&key.expr));
        let of = if function.name == "percentile_cont" {
            of.filter(|of| *of == ValueType::Duration)
                .unwrap_or_else(float)
        } else {
            of?
        };
        let is_several = matches!(by, Some(ValueType::List { .. }));
        Some(if is_several { array_of(of) } else { of })
    }

    /// The type of `sql` as a `target`: a cast to an array leaves it as many dimensions as it has.
    pub(super) fn as_deep(self, sql: &sql::Expr, target: &ValueType) -> ValueType {
        let own = dimensions(target);
        if own == 0 {
            return target.clone();
        }
        if let sql::ExprKind::Literal(literal) = &sql.bare().kind {
            let read = if let Value::Text(spelt) = literal {
                spelling::read(spelt, target)
            } else {
                None
            };
            return spelling::as_deep(target, read.as_ref().unwrap_or(literal));
        }
        let depth = self.type_of(sql).map_or(0, |of| dimensions(&of));
        (own..depth).fold(target.clone(), |of, _| array_of(of))
    }

    /// What is known of the only column of `query`, which is asked within an expression.
    pub(super) fn look_in(self, query: &sql::Query) -> Look {
        // It is of the same type whether it is asked of each row or of each group of them.
        let of_rows = self.inside().looked();
        let asking = of_rows.asking();
        asking.map_or(Look::PLAIN, |asking| asking.look(query, of_rows))
    }
}

/// Whether `one` is of the type of those beside it: it is `NULL` or a quoted literal.
pub(super) fn is_open(one: &sql::Expr) -> bool {
    is_null(one) || is_quoted(one)
}

/// What is known of the type of what is one of those of which `all` is known.
pub(super) fn common_of_known(mut all: impl Iterator<Item = Known>) -> Known {
    let Some(first) = all.next() else {
        return Known::default();
    };
    all.fold(first, |known, one| {
        let is_integer = known.width.is_some() && one.width.is_some();
        let is_number = known.number_type().is_some() && one.number_type().is_some();
        if is_number && !is_integer && known.declared != one.declared {
            return known.reckoned(&one);
        }
        let is_later = match (&known.declared, &one.declared) {
            (Some(known), Some(one)) => is_wider(one, known),
            (None, _) | (_, None) => false,
        };
        Known {
            declared: if is_later {
                one.declared
            } else {
                known.declared.or(one.declared)
            },
            width: known
                .width
                .zip(one.width)
                .and_then(|(widest, one)| wider(widest, one)),
        }
    })
}

/// What is known of `left || right`, by what is of each.
fn known_together((left, one): (&sql::Expr, Known), (right, other): (&sql::Expr, Known)) -> Known {
    let is_array = is_array(left, &one) || is_array(right, &other);
    let mut both = [one.declared, other.declared].into_iter().flatten();
    if is_array {
        return Known::said(both.find(|of| matches!(of, ValueType::List { .. })));
    }
    if both.clone().any(|of| is_string_vt(&of)) {
        return Known::of(text());
    }
    let is_text = is_quoted(left) || is_quoted(right);
    Known::said(both.find(is_whole).or_else(|| is_text.then(text)))
}

/// What is known of what the arithmetic `op` makes of `left` and `right`, of which this is known.
pub(super) fn known_reckoned(
    (left, of_left): (&sql::Expr, Known),
    op: BinaryOp,
    (right, of_right): (&sql::Expr, Known),
) -> Known {
    if let Some(of) = overloaded::type_between(&of_left, op, &of_right) {
        return Known::of(of);
    }
    let clocked = clocked(&of_left, op, &of_right);
    let (of_left, of_right) = lasting(clocked, of_left, of_right);
    match dated((left, &of_left), op, (right, &of_right)) {
        Some(Dated::Between) => return Known::of(ColumnType::Int4.value_type()),
        Some(Dated::Moved | Dated::MovedRight) => return Known::of(ValueType::Date),
        None => {}
    }
    let numbers = of_numbers((left, of_left.clone()), (right, of_right.clone()));
    if numbers.number_type().is_some() {
        return numbers;
    }
    Known::said(later((left, of_left), op, (right, of_right)))
}

/// What is known of what an operator of two numbers makes of `left` and `right`: a quoted literal is
/// of the type of the other, and so is `NULL`.
fn of_numbers(
    (left, of_left): (&sql::Expr, Known),
    (right, of_right): (&sql::Expr, Known),
) -> Known {
    let is_open = |side| is_null(side) || is_quoted(side);
    if is_open(left) {
        of_right.reckoned(&of_right)
    } else if is_open(right) {
        of_left.reckoned(&of_left)
    } else {
        of_left.reckoned(&of_right)
    }
}

/// The type of when a part of what is of the type `when` began: that of a day is a moment.
fn beginning(when: &ValueType) -> ValueType {
    if *when == ValueType::Date {
        return zoned_datetime();
    }
    when.clone()
}

/// The type of what is of the type `when` as the clocks of a zone show it, or of the moment when
/// they do, where it has no zone.
fn converted(when: &ValueType) -> ValueType {
    if is_moment(when) {
        return ValueType::Timestamp;
    }
    zoned_datetime()
}

/// What is known of the sum of values of which `of` is known: that of integers is wider.
fn summed(of: &Known) -> Known {
    if let Some(width) = &of.width {
        let is_short = *width != ColumnType::Int8.value_type();
        return if is_short {
            Known::integer(ColumnType::Int8)
        } else {
            Known::of(decimal_vt(None))
        };
    }
    of.number_type().map_or_else(
        || Known::said(of.declared.clone().filter(is_added)),
        Known::of,
    )
}

/// The same of their mean, which is no integer.
fn averaged(of: &Known) -> Known {
    if of.declared.as_ref().is_some_and(is_float_vt) {
        return Known::of(float());
    }
    if of.width.is_some() {
        return Known::of(decimal_vt(None));
    }
    summed(of)
}

/// Whether what is `declared` is no number and added up all the same.
const fn is_added(declared: &ValueType) -> bool {
    matches!(declared, ValueType::Duration | ValueType::Vector { .. })
}
