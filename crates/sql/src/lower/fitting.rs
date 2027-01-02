//! Refuses an operator that there is none of for the types of its operands, and values that are to
//! be of one type and have none in common, before anything is computed.
//!
//! What says no type of its own, such as a column that nothing declares, fits anywhere: it is told
//! of once it is there.

use std::iter;

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, CmpOp, UnaryOp, ValueType};
use leaph_gql::spelling::Kind;
use leaph_gql_eval::cast::eval_cast_expr;
use leaph_gql_eval::scalar::ExprEvaluationError;

use super::arguments::Arguments;
use super::day::quoted;
use super::expr::{Scope, innermost, is_quoted, nullable};
#[cfg(feature = "cypher")]
use super::function::array_of;
use super::function::{Takes, is_aggregate};
use super::known::{Known, common_type, is_open, known_reckoned, value};
use super::overloaded::of_own_types;
use super::search::of_search;
use super::table::Table;
use super::type_name::type_name;
use crate::Location;
use crate::catalog::ColumnType;
use crate::error::{Among, Miswindow, Position, SqlError};
use crate::label::within;
use crate::literal::{spoken, unbounded};
use crate::syntax::ast as sql;
use crate::syntax::{called, operator};

/// What a value says that it is.
#[derive(Clone)]
struct Said {
    /// Its type.
    value_type: ValueType,
    /// What kind that is of.
    kind: Kind,
}

impl Said {
    /// What a value of the type `value_type` is, if PostgreSQL has one of its kind.
    fn of(value_type: ValueType) -> Option<Self> {
        let kind = Kind::declared(&value_type)?;
        Some(Self { value_type, kind })
    }

    /// The name of its type.
    fn name(&self) -> String {
        type_name(&self.value_type).unwrap_or_else(unknown)
    }

    /// The same of an entry of it, if it is an array.
    fn entry(&self) -> Option<Self> {
        Self::of(innermost(&self.value_type)?)
    }
}

/// Whether there is an `op` between `one` and `other`, of which at least one is no number, if that
/// is known without what it makes.
fn is_scaled(one: &Said, op: BinaryOp, other: &Said) -> bool {
    match op {
        BinaryOp::Mul => {
            let is_of_vectors = one.kind.is_vector() && other.kind.is_vector();
            one.kind.is_number() || other.kind.is_number() || is_of_vectors
        }
        BinaryOp::Div => other.kind.is_number(),
        BinaryOp::Add | BinaryOp::Sub => !one.kind.is_document() && !other.kind.is_document(),
    }
}

/// Whether there is a part called `other` in the document `one` to be left out of it.
fn is_left_out(one: &Said, op: BinaryOp, other: &Said) -> bool {
    let entry = other.entry();
    one.kind.is_document()
        && op == BinaryOp::Sub
        && (other.kind.is_text()
            || other.kind.is_integer()
            || entry.is_some_and(|entry| entry.kind.is_text()))
}

/// The name of the type of what says none.
fn unknown() -> String {
    "unknown".to_owned()
}

/// The name of the type of what says that it is `said`, or of what says nothing.
fn name_of(said: Option<&Said>) -> String {
    said.map_or_else(unknown, Said::name)
}

/// Whether `expr` calls a window function.
const fn is_windowed(expr: &sql::Expr) -> bool {
    matches!(expr.kind, sql::ExprKind::Over(_))
}

/// How a comparison is written.
const fn compared_by(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Eq => "=",
        CmpOp::Ne => "<>",
        CmpOp::Lt => "<",
        CmpOp::Le => "<=",
        CmpOp::Gt => ">",
        CmpOp::Ge => ">=",
    }
}

/// How an operator of numbers is written.
const fn reckoned_by(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
    }
}

/// How `LIKE` or `ILIKE`, or the contrary, is written as an operator.
#[cfg(feature = "cypher")]
const fn liked_by(case: sql::LetterCase, negation: sql::Negation) -> &'static str {
    match (case, negation) {
        (sql::LetterCase::Sensitive, sql::Negation::Plain) => "~~",
        (sql::LetterCase::Sensitive, sql::Negation::Negated) => "!~~",
        (sql::LetterCase::Insensitive, sql::Negation::Plain) => "~~*",
        (sql::LetterCase::Insensitive, sql::Negation::Negated) => "!~~*",
    }
}

/// How a match of a regular expression, or the contrary, is written.
const fn matched_by(case: sql::LetterCase, negation: sql::Negation) -> &'static str {
    match (case, negation) {
        (sql::LetterCase::Sensitive, sql::Negation::Plain) => "~",
        (sql::LetterCase::Sensitive, sql::Negation::Negated) => "!~",
        (sql::LetterCase::Insensitive, sql::Negation::Plain) => "~*",
        (sql::LetterCase::Insensitive, sql::Negation::Negated) => "!~*",
    }
}

/// Refuses the operator `sign` at `at` between `left` and `right`, as there is none for these.
fn no_operator(
    left: Option<&Said>,
    (sign, at): (&str, Location),
    right: Option<&Said>,
) -> SqlError {
    SqlError::NoOperator {
        left: Some(name_of(left)),
        sign: sign.to_owned(),
        right: name_of(right),
        at,
    }
}

/// Whether there are comparisons of `one` and `other`.
fn is_compared(one: &Said, other: &Said) -> bool {
    // A time of day is so long after midnight beside how long something lasts.
    let is_since = |one: &Said, other: &Said| {
        matches!(
            one.value_type,
            ValueType::LocalTime { .. } | ValueType::Time
        ) && other.value_type == ValueType::Duration
    };
    one.kind.is_alike(other.kind) || is_since(one, other) || is_since(other, one)
}

/// Refuses the comparison `sign` at `at` of two that say what they are and do not compare.
fn fit_compared(
    left: Option<&Said>,
    sign: (&str, Location),
    right: Option<&Said>,
) -> Result<(), SqlError> {
    match (left, right) {
        (Some(one), Some(other)) if !is_compared(one, other) => Err(no_operator(left, sign, right)),
        _ => Ok(()),
    }
}

/// Refuses the operator `sign` at `at` between two of which one says that it is no text.
fn fit_texts(
    left: Option<&Said>,
    sign: (&str, Location),
    right: Option<&Said>,
) -> Result<(), SqlError> {
    let is_other = |one: &&Said| !one.kind.is_text();
    if left
        .filter(is_other)
        .or_else(|| right.filter(is_other))
        .is_some()
    {
        return Err(no_operator(left, sign, right));
    }
    Ok(())
}

/// Refuses values that are of types which have none in common, each given with where it begins.
pub(super) fn fit_together(
    among: Among,
    all: impl IntoIterator<Item = (Option<ValueType>, Option<Location>)>,
) -> Result<(), SqlError> {
    let all = all.into_iter();
    let said = all.filter_map(|(own, at)| Some((Said::of(own?)?, at)));
    let said: Vec<_> = said.collect();
    let mut rest = said.iter();
    let Some((mut one, _)) = rest.next().cloned() else {
        return Ok(());
    };
    for (other, at) in rest {
        if one.kind.is_alike(other.kind) {
            let both = [&one, other].map(|said| Some(said.value_type.clone()));
            one = common_type(both).and_then(Said::of).unwrap_or(one);
        } else if !one.kind.is_related(other.kind) {
            return Err(SqlError::Unmatched {
                among,
                one: one.name(),
                other: other.name(),
                at: *at,
            });
        }
    }
    let other = said
        .iter()
        .find(|(other, _)| !one.kind.is_alike(other.kind));
    other.map_or(Ok(()), |(other, at)| {
        Err(SqlError::Unmade {
            among,
            of: other.name(),
            target: one.name(),
            at: *at,
        })
    })
}

/// Refuses a value of the type `own`, which begins at `at`, for the `column` of `table`, which
/// keeps nothing of that.
pub(super) fn fit_column(
    (table, column): (&Table, &str),
    own: Option<ValueType>,
    at: Option<Location>,
) -> Result<(), SqlError> {
    let declared = table.type_of_property(column).map(nullable);
    let Some((said, declared)) = own.and_then(Said::of).zip(declared.and_then(Said::of)) else {
        return Ok(());
    };
    if said.kind.is_assigned_to(declared.kind) {
        return Ok(());
    }
    Err(SqlError::Misassigned {
        column: column.to_owned(),
        declared: declared.name(),
        of: said.name(),
        at,
    })
}

/// Refuses `value`, the default of the column `name`, which is of the type `value_type` and keeps
/// nothing of that.
pub(super) fn fit_default(
    name: &str,
    value: &sql::Expr,
    value_type: &ValueType,
) -> Result<(), SqlError> {
    let scope = Scope::new(&[]);
    let value_type = nullable(value_type);
    let declared = Said::of(value_type.clone());
    if let Some((said, declared)) = scope.said(value).zip(declared)
        && !said.kind.is_assigned_to(declared.kind)
    {
        return Err(SqlError::Misdefaulted {
            column: name.to_owned(),
            declared: declared.name(),
            of: said.name(),
        });
    }
    fit_quoted(value, &value_type)
}

/// Refuses the operator `sign` between two of which one says that it is nothing that it is of.
fn fit_infix([left, right]: [Option<Said>; 2], sign: (&str, Location)) -> Result<(), SqlError> {
    let all = |is_of: fn(&Said) -> bool| {
        let both = [&left, &right];
        both.into_iter().flatten().all(is_of)
    };
    let is_alike = || {
        let both = left.as_ref().zip(right.as_ref());
        both.is_none_or(|(one, other)| one.kind.is_alike(other.kind))
    };
    let is_searched = |said: &Said| {
        said.kind.is_text() || matches!(said.value_type, ValueType::TsVector | ValueType::TsQuery)
    };
    let is_document = left.as_ref().is_none_or(|left| left.kind.is_document());
    let is_there = match sign.0 {
        "->" | "->>" | "#>" | "#>>" | "#-" | "?" | "?|" | "?&" | "@?" => is_document,
        "@@" => is_document || all(is_searched),
        "@>" | "<@" | "&&" => {
            is_alike()
                && all(|said| {
                    let kind = said.kind;
                    let is_query = said.value_type == ValueType::TsQuery;
                    kind.is_array() || kind.is_document() || kind.is_address() || is_query
                })
        }
        "&" | "|" | "#" | "<<" | ">>" => {
            all(|said| said.kind.is_integer())
                || all(|said| said.kind.is_address())
                || all(|said| said.kind.is_integer() || said.kind.is_address())
        }
        "<=>" | "<#>" | "<+>" => all(|said| said.kind.is_vector()),
        "<->" => {
            all(|said| said.kind.is_vector()) || all(|said| said.value_type == ValueType::TsQuery)
        }
        "<<=" | ">>=" => all(|said| said.kind.is_address()),
        "^@" => all(|said| said.kind.is_text()),
        _ => true,
    };
    if is_there {
        Ok(())
    } else {
        Err(no_operator(left.as_ref(), sign, right.as_ref()))
    }
}

/// Why `spelt`, a quoted literal, says no `target`, if it does not.
pub(super) fn unread(spelt: &str, target: &ValueType) -> Option<ExprEvaluationError> {
    if spoken(spelt, target).is_some() {
        return None;
    }
    let is_text = || Said::of(target.clone()).is_none_or(|of| of.kind.is_text());
    if within(target).is_none() && is_text() {
        return None;
    }
    let read = eval_cast_expr(Value::Text(spelt.to_owned()), target);
    // Whether it fits is another matter, and seen when it is computed.
    read.err().filter(|why| {
        matches!(
            why,
            ExprEvaluationError::Misspelt(_)
                | ExprEvaluationError::Unknown(_)
                | ExprEvaluationError::Undefined(_)
        )
    })
}

/// Refuses `sql` if it is a quoted literal that says no `target`.
pub(super) fn fit_quoted(sql: &sql::Expr, target: &ValueType) -> Result<(), SqlError> {
    let sql = sql.bare();
    let sql::ExprKind::Literal(Value::Text(spelt)) = &sql.kind else {
        return Ok(());
    };
    unread(spelt, target).map_or(Ok(()), |why| Err(SqlError::Unread { why, at: sql.at }))
}

/// The same of `sql` beside what says that it is `other`.
fn fit_beside(sql: &sql::Expr, other: Option<&Said>) -> Result<(), SqlError> {
    other.map_or(Ok(()), |other| {
        fit_quoted(sql, &unbounded(&other.value_type))
    })
}

/// Refuses `sql` if it is a quoted literal that says nothing of the type which it has as it is
/// reckoned with by `op` and what this is known of, the `other`.
fn fit_part(sql: &sql::Expr, op: BinaryOp, other: &Known) -> Result<(), SqlError> {
    let target = if op == BinaryOp::Sub && other.is_date() {
        Some(ValueType::Date)
    } else {
        quoted(sql, op, other)
    };
    target.map_or(Ok(()), |target| fit_quoted(sql, &target))
}

/// Whether a value of the type `own` is kept as one of the type `wanted` without being told to be.
pub(super) fn is_kept_as(own: &ValueType, wanted: &ValueType) -> bool {
    let both = Said::of(own.clone()).zip(Said::of(nullable(wanted)));
    both.is_none_or(|(own, wanted)| own.kind.is_assigned_to(wanted.kind))
}

impl Scope<'_> {
    /// The type that `sql` says it is of, unless it goes by what it is used with.
    pub(super) fn said_type(self, sql: &sql::Expr) -> Option<ValueType> {
        self.said(sql).map(|said| said.value_type)
    }

    /// What `sql` says that it is, if it says so and is shown as what it is.
    fn said(self, sql: &sql::Expr) -> Option<Said> {
        let sql = sql.bare();
        let is_row = matches!(sql.kind, sql::ExprKind::Row(_) | sql::ExprKind::Tuple(_));
        if is_row || is_open(sql) || self.shown(sql).is_other() {
            return None;
        }
        Said::of(self.known(sql).beside()?)
    }

    /// Refuses `sql` where it says that it is no truth value, or makes one value of rows that are
    /// not all there yet, as `place` has no use for it.
    pub(super) fn fit_truth(self, sql: &sql::Expr, place: Position) -> Result<(), SqlError> {
        if let Some(said) = self.said(sql)
            && !said.kind.is_truth()
        {
            return Err(SqlError::Mistyped {
                place,
                of: said.name(),
                at: sql.start(),
            });
        }
        fit_quoted(sql, &ColumnType::Truth.value_type())
    }

    /// Refuses an aggregate of the rows here, or a window function of them, in `sql`, which is of
    /// the clause `place`.
    pub(super) fn fit_rows(self, sql: &sql::Expr, place: Position) -> Result<(), SqlError> {
        let found = sql.find(&|expr| is_windowed(expr) || self.is_aggregated(expr));
        found.map_or(Ok(()), |found| {
            let at = found.at;
            Err(if is_windowed(found) {
                let why = Miswindow::Place(Some(place));
                SqlError::Window { at, why }
            } else {
                SqlError::EarlyAggregate { place, at }
            })
        })
    }

    /// Refuses a window function in `sql`, which is of the clause `place` that is asked of groups.
    pub(super) fn fit_groups(sql: &sql::Expr, place: Position) -> Result<(), SqlError> {
        let found = sql.find(&is_windowed);
        found.map_or(Ok(()), |found| {
            let (at, why) = (found.at, Miswindow::Place(Some(place)));
            Err(SqlError::Window { at, why })
        })
    }

    /// Refuses `sql`, a number of rows, where it says that it is no number.
    pub(super) fn fit_count(self, sql: &sql::Expr, place: Position) -> Result<(), SqlError> {
        if let Some(said) = self.said(sql)
            && !said.kind.is_number()
        {
            return Err(SqlError::Mistyped {
                place,
                of: said.name(),
                at: sql.start(),
            });
        }
        let own = self.of_own();
        let varies = sql.find(&|expr| {
            matches!(
                expr.kind,
                sql::ExprKind::Column { .. } | sql::ExprKind::Row(_)
            ) && own.expr(expr).is_ok()
        });
        if let Some(varies) = varies {
            let at = varies.at;
            return Err(SqlError::Varying { place, at });
        }
        fit_quoted(sql, &ColumnType::Int8.value_type())
    }

    /// Refuses `sql` where what it is made of, without going deeper than that, does not go
    /// together.
    pub(super) fn fit(self, sql: &sql::Expr) -> Result<(), SqlError> {
        match &sql.kind {
            sql::ExprKind::Not(inner) => self.fit_contrary(sql, inner),
            sql::ExprKind::Unary(op, inner) => self.fit_sign(*op, inner, sql.at),
            sql::ExprKind::Binary(left, op, right) => self.fit_operator(sql, (left, *op, right)),
            sql::ExprKind::IsDistinct(left, right, _) => self.fit_pair(left, ("=", sql.at), right),
            sql::ExprKind::InList(inner, list, negation) => {
                let sign = match negation {
                    sql::Negation::Plain => "=",
                    sql::Negation::Negated => "<>",
                };
                let mut all = list.iter();
                if let sql::ExprKind::Tuple(_) = inner.bare().kind {
                    return all.try_for_each(|one| self.fit_pair(inner, (sign, sql.at), one));
                }
                let said = self.said(inner);
                all.try_for_each(|one| {
                    fit_compared(said.as_ref(), (sign, sql.at), self.said(one).as_ref())
                })?;
                self.fit_common(iter::once(&**inner).chain(list))
            }
            sql::ExprKind::InQuery(left, op, query, negation) => {
                self.fit_in_query(left, (*op, *negation, sql.at), query)
            }
            sql::ExprKind::Between {
                expr,
                low,
                high,
                negation,
                ..
            } => {
                let signs = match negation {
                    sql::Negation::Plain => [">=", "<="],
                    sql::Negation::Negated => ["<", ">"],
                };
                let one = self.said(expr);
                let mut ends = signs.into_iter().zip([low, high]);
                ends.try_for_each(|(sign, end)| {
                    let said = self.said(end);
                    fit_compared(one.as_ref(), (sign, sql.at), said.as_ref())?;
                    fit_beside(end, one.as_ref())?;
                    fit_beside(expr, said.as_ref())
                })
            }
            sql::ExprKind::Case {
                operand,
                whens,
                otherwise,
            } => self.fit_case(operand.as_deref(), whens, otherwise.as_deref()),
            sql::ExprKind::Array(entries) => self.fit_all(Among::Array, entries),
            sql::ExprKind::Function(function) => self.fit_call(function),
            sql::ExprKind::Over(over) => self.fit_given(&over.function),
            sql::ExprKind::Alike(value, other) => match self.type_of(other) {
                Some(target) => self.fit_cast(value, (&target, sql.at)),
                None => Ok(()),
            },
            sql::ExprKind::Cast(inner, sql::Type::Value(target)) => {
                self.fit_cast(inner, (target, sql.at))
            }
            #[cfg(feature = "cypher")]
            sql::ExprKind::Quantified {
                left, test, array, ..
            } => self.fit_quantified((left, *test), array, sql.at),
            #[cfg(feature = "cypher")]
            sql::ExprKind::Like {
                expr,
                pattern,
                case,
                negation,
                ..
            } => {
                let (expr, pattern) = (self.said(expr), self.said(pattern));
                let sign = (liked_by(*case, *negation), sql.at);
                fit_texts(expr.as_ref(), sign, pattern.as_ref())
            }
            _ => Ok(()),
        }
    }

    /// Refuses the `test` at `at` of `left` and each entry of `array` where there is none of it.
    #[cfg(feature = "cypher")]
    fn fit_quantified(
        self,
        (left, test): (&sql::Expr, sql::Test),
        array: &sql::Expr,
        at: Location,
    ) -> Result<(), SqlError> {
        if let sql::Test::Compare(_) = test
            && let Some(one) = self.said(left)
        {
            fit_quoted(array, &array_of(unbounded(&one.value_type)))?;
        }
        let Some(array) = self.said(array) else {
            return Ok(());
        };
        if !array.kind.is_array() {
            return Err(SqlError::NoArray { at });
        }
        let (said, entry) = (self.said(left), array.entry());
        if let sql::Test::Compare(_) = test {
            fit_beside(left, entry.as_ref())?;
        }
        let (left, entry) = (said.as_ref(), entry.as_ref());
        match test {
            sql::Test::Compare(op) => fit_compared(left, (compared_by(op), at), entry),
            sql::Test::Like(case, negation) => {
                fit_texts(left, (liked_by(case, negation), at), entry)
            }
        }
    }

    /// Refuses the comparison `op` at `at` of `left` and each value of `query`, or the contrary of
    /// it, where they do not compare.
    fn fit_in_query(
        self,
        left: &sql::Expr,
        (op, negation, at): (CmpOp, sql::Negation, Location),
        query: &sql::Query,
    ) -> Result<(), SqlError> {
        let value = self.said(left);
        let is_told = value.is_some() || is_quoted(left);
        let found = is_told.then(|| self.look_in(query)).and_then(|of| {
            let of_type = of.value_type.filter(|_| !of.shown.is_other());
            Said::of(of_type?)
        });
        fit_beside(left, found.as_ref())?;
        // `op ALL (…)` is kept as no contrary of it.
        let op = match negation {
            sql::Negation::Negated if op != CmpOp::Eq => sql::contrary(op),
            sql::Negation::Plain | sql::Negation::Negated => op,
        };
        fit_compared(value.as_ref(), (compared_by(op), at), found.as_ref())
    }

    /// Refuses a `CASE` whose tests do not compare with its `operand`, or whose results are not of
    /// one type.
    fn fit_case(
        self,
        operand: Option<&sql::Expr>,
        whens: &[sql::Branch],
        otherwise: Option<&sql::Expr>,
    ) -> Result<(), SqlError> {
        if let Some(operand) = operand.and_then(|operand| self.said(operand)) {
            for when in whens {
                let said = self.said(&when.test);
                fit_compared(Some(&operand), ("=", when.at), said.as_ref())?;
                fit_beside(&when.test, Some(&operand))?;
            }
        }
        let results = whens.iter().map(|when| &when.result);
        self.fit_all(Among::Case, otherwise.into_iter().chain(results))
    }

    /// Refuses the comparison `sign` of `left` and `right` where they do not compare.
    fn fit_pair(
        self,
        left: &sql::Expr,
        sign: (&str, Location),
        right: &sql::Expr,
    ) -> Result<(), SqlError> {
        if let (sql::ExprKind::Tuple(ours), sql::ExprKind::Tuple(theirs)) =
            (&left.bare().kind, &right.bare().kind)
        {
            let mut all = ours.iter().zip(theirs);
            return all.try_for_each(|(ours, theirs)| self.fit_pair(ours, sign, theirs));
        }
        let (ours, theirs) = (self.said(left), self.said(right));
        fit_compared(ours.as_ref(), sign, theirs.as_ref())?;
        fit_beside(left, theirs.as_ref())?;
        fit_beside(right, ours.as_ref())
    }

    /// Refuses `all`, which are `among` what is to be of one type, where they have none.
    pub(super) fn fit_all<'e>(
        self,
        among: Among,
        all: impl IntoIterator<Item = &'e sql::Expr, IntoIter: Clone>,
    ) -> Result<(), SqlError> {
        let all = all.into_iter();
        let types = all.clone().map(|one| {
            let own = self.said(one).map(|said| said.value_type);
            (own, Some(one.start()))
        });
        fit_together(among, types)?;
        self.fit_common(all)
    }

    /// Refuses a quoted literal among `all` that says nothing of the type which they have in
    /// common.
    fn fit_common<'e>(
        self,
        all: impl Iterator<Item = &'e sql::Expr> + Clone,
    ) -> Result<(), SqlError> {
        if !all.clone().any(is_quoted) {
            return Ok(());
        }
        let Some(common) = self.common_of(all.clone()) else {
            return Ok(());
        };
        let common = unbounded(&common);
        let mut all = all;
        all.try_for_each(|one| fit_quoted(one, &common))
    }

    /// The same of `NOT inner`, which `sql` is: one that the operator itself says, as `!~` does.
    fn fit_contrary(self, sql: &sql::Expr, inner: &sql::Expr) -> Result<(), SqlError> {
        if sql.at == inner.at
            && let sql::ExprKind::Binary(left, sql::Operator::Matches(case), right) = &inner.kind
        {
            let sign = matched_by(*case, sql::Negation::Negated);
            return fit_texts(
                self.said(left).as_ref(),
                (sign, sql.at),
                self.said(right).as_ref(),
            );
        }
        Ok(())
    }

    /// The same of `op inner`, a sign before a value.
    fn fit_sign(self, op: UnaryOp, inner: &sql::Expr, at: Location) -> Result<(), SqlError> {
        let Some(said) = self.said(inner) else {
            return Ok(());
        };
        let is_long = op == UnaryOp::Neg
            && matches!(
                said.value_type,
                ValueType::Duration | ValueType::LocalTime { .. } | ValueType::Time
            );
        if said.kind.is_number() || is_long {
            return Ok(());
        }
        let sign = match op {
            UnaryOp::Neg => "-",
            UnaryOp::Pos => "+",
        };
        Err(SqlError::NoOperator {
            left: None,
            sign: sign.to_owned(),
            right: said.name(),
            at,
        })
    }

    /// The same of `left op right`, which `sql` is.
    fn fit_operator(
        self,
        sql: &sql::Expr,
        (left, op, right): (&sql::Expr, sql::Operator, &sql::Expr),
    ) -> Result<(), SqlError> {
        match op {
            sql::Operator::Compare(op) => self.fit_pair(left, (compared_by(op), sql.at), right),
            sql::Operator::Arithmetic(_) => self.fit_reckoned(sql),
            sql::Operator::Modulo => {
                let both = (self.said(left), self.said(right));
                match &both {
                    (Some(one), Some(other)) if !one.kind.is_exact() || !other.kind.is_exact() => {
                        Err(no_operator(Some(one), ("%", sql.at), Some(other)))
                    }
                    (one, other) => {
                        fit_beside(right, one.as_ref())?;
                        fit_beside(left, other.as_ref())
                    }
                }
            }
            sql::Operator::Matches(case) => {
                let sign = matched_by(case, sql::Negation::Plain);
                let (left, right) = (self.said(left), self.said(right));
                fit_texts(left.as_ref(), (sign, sql.at), right.as_ref())
            }
            sql::Operator::Concat => match (self.said(left), self.said(right)) {
                (Some(one), Some(other)) if !one.kind.is_joined(other.kind) => {
                    Err(no_operator(Some(&one), ("||", sql.at), Some(&other)))
                }
                (Some(array), None) if array.kind.is_array() => fit_beside(right, Some(&array)),
                (None, Some(array)) if array.kind.is_array() => fit_beside(left, Some(&array)),
                _ => Ok(()),
            },
            sql::Operator::Json(function) => {
                let both = [self.said(left), self.said(right)];
                fit_infix(both, (operator(function), sql.at))
            }
            sql::Operator::And | sql::Operator::Or => Ok(()),
        }
    }

    /// The same of `sql`, which is arithmetic. Chains may be long, and are followed without going
    /// deeper.
    fn fit_reckoned(self, sql: &sql::Expr) -> Result<(), SqlError> {
        let mut links = Vec::new();
        let mut first = sql;
        while let sql::ExprKind::Binary(left, sql::Operator::Arithmetic(op), right) = &first.kind {
            links.push((&**left, *op, &**right, first.at));
            first = left;
            // What is divided is lowered, and looked at, on its own.
            if *op == BinaryOp::Div {
                break;
            }
        }
        let mut known = self.known(first);
        for (left, op, right, at) in links.into_iter().rev() {
            let of_right = self.known(right);
            fit_part(left, op, &of_right)?;
            fit_part(right, op, &known)?;
            let both = known_reckoned((left, known.clone()), op, (right, of_right.clone()));
            let is_known = |known: &Known| known.declared.is_some() || known.width.is_some();
            let one = self.reckoned_of(left, known);
            let other = self.reckoned_of(right, of_right);
            if let Some(one) = one
                && let Some(other) = other
                && !is_left_out(&one, op, &other)
                && !(is_known(&both) && is_scaled(&one, op, &other))
            {
                let sign = (reckoned_by(op), at);
                return Err(no_operator(Some(&one), sign, Some(&other)));
            }
            known = both;
        }
        Ok(())
    }

    /// What `sql`, of which this is `known`, says that it is where it is reckoned with.
    fn reckoned_of(self, sql: &sql::Expr, known: Known) -> Option<Said> {
        if is_open(sql.bare()) || self.shown(sql).is_other() {
            return None;
        }
        Said::of(known.beside()?)
    }

    /// The same of the arguments of `function`, and of an aggregate among those of another.
    fn fit_call(self, function: &sql::Function) -> Result<(), SqlError> {
        let args = || function.args.iter().filter_map(value);
        let among = match function.name.as_str() {
            "coalesce" => Among::Coalesce,
            "greatest" => Among::Greatest,
            "least" => Among::Least,
            "nullif" => {
                let both = args().collect::<Vec<_>>();
                return match both.as_slice() {
                    [left, right] => self.fit_pair(left, ("=", function.at), right),
                    _ => Ok(()),
                };
            }
            _ => return self.fit_arguments(function),
        };
        self.fit_all(among, args())
    }

    /// Refuses `function` where it takes no value of the type of one of its arguments.
    fn fit_arguments(self, function: &sql::Function) -> Result<(), SqlError> {
        if function.spelling == sql::Spelling::Operator
            && let [sql::Argument::Value(left), sql::Argument::Value(right)] =
                function.args.as_slice()
        {
            let sign = (called(&function.name), function.at);
            fit_infix([self.said(left), self.said(right)], sign)?;
            return self.fit_literals(function);
        }
        if is_aggregate(&function.name) {
            let inside = self.inside();
            if let Some(filter) = &function.filter {
                inside.fit_rows(filter, Position::Filter)?;
            }
            let nested = function.exprs().find_map(|expr| {
                expr.find(&|inner| is_windowed(inner) || inside.is_aggregated(inner))
            });
            if let Some(nested) = nested {
                let at = nested.at;
                return Err(if is_windowed(nested) {
                    let why = Miswindow::Summed;
                    SqlError::Window { at, why }
                } else {
                    SqlError::NestedAggregate { at }
                });
            }
            return inside.fit_given(function);
        }
        self.fit_given(function)
    }

    /// Refuses `function` where it takes no value of the type of one of its arguments, whatever
    /// else is made of them.
    pub(super) fn fit_given(self, function: &sql::Function) -> Result<(), SqlError> {
        if !self.is_searched(function) || !self.is_ordered(function) {
            return Err(self.misapplied(function));
        }
        let args = Arguments::of(self, function);
        if of_own_types(function, &args).is_some() || of_search(function, &args).is_some() {
            return Ok(());
        }
        let args = function.args.iter().enumerate();
        for (place, argument) in args {
            let Some(takes) = Takes::of(function, place) else {
                continue;
            };
            let said = value(argument).and_then(|argument| self.said(argument));
            if let Some(said) = said
                && !takes.has(&said.value_type, said.kind)
            {
                return Err(self.misapplied(function));
            }
        }
        if self.goes_together(function) {
            self.fit_literals(function)
        } else {
            Err(self.misapplied(function))
        }
    }

    /// Refuses a quoted literal among the arguments of `function` that says nothing of the type
    /// which is taken there.
    fn fit_literals(self, function: &sql::Function) -> Result<(), SqlError> {
        let args = function.args.iter().enumerate();
        let mut quoted = args.filter_map(|(place, argument)| {
            let argument = value(argument).filter(|argument| is_quoted(argument))?;
            Some((argument, self.of_argument(function, place)?))
        });
        quoted.try_for_each(|(argument, target)| fit_quoted(argument, &unbounded(&target)))
    }

    /// Whether what `function` makes the words of a search of, if it does, may have any.
    fn is_searched(self, function: &sql::Function) -> bool {
        let may_be_document = match function.name.as_str() {
            "to_tsvector" => true,
            "to_tsquery" | "plainto_tsquery" | "phraseto_tsquery" | "websearch_to_tsquery" => false,
            _ => return true,
        };
        let searched = function.args.last().and_then(value);
        let searched = searched.and_then(|searched| self.said(searched));
        searched
            .is_none_or(|said| said.kind.is_text() || (may_be_document && said.kind.is_document()))
    }

    /// Whether `function` has what it is of in an order that there is something between two of,
    /// if it looks for that.
    fn is_ordered(self, function: &sql::Function) -> bool {
        let first = function.order_by.first();
        let first = first.filter(|_| function.name == "percentile_cont");
        let said = first.and_then(|key| self.said(&key.expr));
        said.is_none_or(|said| said.kind.is_number() || said.value_type == ValueType::Duration)
    }

    /// Whether the arguments of `function` that are to be of one type may be.
    fn goes_together(self, function: &sql::Function) -> bool {
        let said = |place: usize| {
            let argument = function.args.get(place).and_then(value)?;
            self.said(argument)
        };
        let is_entry = |array: Option<Said>, entry: Option<Said>| {
            let Some(array) = array else { return true };
            let of = array.kind.is_array().then(|| array.entry());
            let Some(of) = of else { return false };
            of.zip(entry)
                .is_none_or(|(of, entry)| of.kind.is_alike(entry.kind))
        };
        match function.name.as_str() {
            "array_append" | "array_position" | "array_positions" | "array_remove" => {
                is_entry(said(0), said(1))
            }
            "array_prepend" => is_entry(said(1), said(0)),
            "array_replace" => is_entry(said(0), said(1)) && is_entry(said(0), said(2)),
            "generate_series" => {
                let ends = said(0).zip(said(1));
                ends.is_none_or(|(first, last)| first.kind.is_alike(last.kind))
            }
            "lag" | "lead" => {
                let both = said(0).zip(said(2));
                both.is_none_or(|(own, other)| own.kind.is_alike(other.kind))
            }
            _ => true,
        }
    }

    /// Refuses to make a `target` of `inner` at `at` where nothing does.
    fn fit_cast(
        self,
        inner: &sql::Expr,
        (target, at): (&ValueType, Location),
    ) -> Result<(), SqlError> {
        fit_quoted(inner, target)?;
        let Some((said, target)) = self.said(inner).zip(Said::of(target.clone())) else {
            return Ok(());
        };
        if said.kind.is_cast_to(target.kind) {
            return Ok(());
        }
        Err(SqlError::Uncastable {
            of: said.name(),
            target: target.name(),
            at,
        })
    }

    /// Refuses `value` for the `column` of `table`, which keeps nothing of its type.
    pub(super) fn fit_stored(
        self,
        (table, column): (&Table, &str),
        value: &sql::Expr,
    ) -> Result<(), SqlError> {
        let own = self.said(value).map(|said| said.value_type);
        fit_column((table, column), own, Some(value.start()))?;
        let declared = table.type_of_property(column).map(nullable);
        declared.map_or(Ok(()), |declared| fit_quoted(value, &declared))
    }

    /// That there is no `function` of what it is given.
    pub(super) fn misapplied(self, function: &sql::Function) -> SqlError {
        let args = function.args.iter();
        let of = args.filter_map(|argument| match argument {
            sql::Argument::Star => None,
            sql::Argument::Value(value) => Some(value),
        });
        let is_ordered = function.ordering == sql::Ordering::Group;
        let keys = function.order_by.iter().filter(|_| is_ordered);
        let of = of.chain(keys.map(|key| &key.expr));
        let of = of.map(|value| name_of(self.said(value).as_ref()));
        // What is called in words of its own goes by all of its name.
        let schema = match function.name.as_str() {
            "extract" => "pg_catalog.",
            _ => "",
        };
        SqlError::Misapplied {
            name: format!("{schema}{}", function.name),
            of: of.collect::<Vec<_>>().join(", "),
            at: function.at,
        }
    }
}
