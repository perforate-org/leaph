//! The functions that SQL may call, as what GQL has for them.

use leaph_gql::Value;
use leaph_gql::ast::{
    AggregateFunc, BinaryOp, Expr, ExprKind, Keyword, ObjectName, OrderByClause, PairFunc,
    SortItem, StringFoldKind, ValueType,
};
use leaph_gql::dialect::TextShown;
use leaph_gql::json::{JsonFunction, JsonResult};
use leaph_gql::postgres::{CatalogFunction, Drawn, PostgresFunction, PostgresResult};
use leaph_gql::spelling;
use leaph_gql::token::Span;
use leaph_gql::type_check::ProcedureSignature;
use leaph_gql::type_check::types::{decimal_vt, is_temporal_vt};
use leaph_gql_planner::plan::TextMatch;

use super::Kind;
use super::arguments::Arguments;
use super::day::held;
use super::expr::{Scope, dimensions, entry};
use super::known::value;
use super::label::OfType;
use super::merge::MERGE_ACTION;
use super::overloaded::of_own_types;
use super::search::of_search;
use super::shown::Shown;
use super::type_name::TYPE_OF;
use super::window::Ranked;
use crate::catalog::ColumnType;
use crate::error::{Construct, Location, Miswindow, Position, SqlError};
use crate::label::{self, ranked};
use crate::literal;
use crate::locks::LockAct;
use crate::numbering::Asked;
use crate::routine::Rows;
use crate::session::Setting;
use crate::syntax::ast as sql;

/// The functions that give the first or the last of some values.
pub(super) const EXTREMES: &[&str] = &["greatest", "least", "max", "min"];

impl Scope<'_> {
    /// A function call: an aggregate, a scalar function, or one that gives several rows.
    pub(super) fn function(
        self,
        function: &sql::Function,
        call: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let outer = is_aggregate(&function.name).then(|| self.aggregating(function));
        match outer.flatten() {
            Some(outer) => outer.aggregated(function, call),
            None => self.function_here(function, call),
        }
    }

    /// The same of the rows here, where it is an aggregate.
    pub(super) fn function_here(
        self,
        function: &sql::Function,
        call: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        if let Some(of_type) = OfType::named(&function.name) {
            return self.labels(of_type, function, call);
        }
        let args = Arguments::of(self, function);
        if let Some(own) = of_own_types(function, &args) {
            return self.overloaded(function, own);
        }
        if let Some(own) = of_search(function, &args) {
            return self.searched(function, own);
        }
        let mut made = self.function_made(function, call)?;
        // The others make no greater integer than they are given.
        if matches!(function.name.as_str(), "abs" | "gcd" | "lcm") {
            made = held(Expr::new(made), &self.known(call)).kind;
        }
        // What the longest integers come to is a decimal, also to what goes on with it.
        if function.name == "sum" && args.first().width == Some(ColumnType::Int8.value_type()) {
            made = literal::cast(Expr::new(made), decimal_vt(None)).kind;
        }
        Ok(match self.extreme_of(function) {
            Some(of) => label::at_place(made, &of),
            None => made,
        })
    }

    /// The same, but the place of a label where it is the least or the greatest of some.
    fn function_made(
        self,
        function: &sql::Function,
        call: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let refused = || SqlError::unsupported(Construct::Function, call.at);
        let called = match Called::named(&function.name) {
            Some(called) => called,
            None if function.name == GROUPING => {
                if self.rows() == Kind::Rows {
                    return Err(SqlError::Grouping);
                }
                let keys = self.values(function, call.at)?;
                return Ok(self::call(GROUPING, keys));
            }
            None if function.name == MERGE_ACTION && function.args.is_empty() => {
                return self.merge_action().ok_or(SqlError::MergeAction);
            }
            None if function.name == TYPE_OF => return self.type_name(function, call),
            None if Ranked::named(&function.name).is_some() => {
                let why = Miswindow::NoOver(function.name.clone());
                return Err(SqlError::Window { at: call.at, why });
            }
            None => return Err(self.misapplied(function)),
        };
        if EXTREMES.contains(&function.name.as_str()) {
            for argument in &function.args {
                if let sql::Argument::Value(value) = argument {
                    self.refuse_row(value)?;
                }
            }
        }
        // An aggregate has its order in the one place or in the other.
        if matches!(called, Called::Ordered(_)) != (function.ordering == sql::Ordering::Group) {
            return Err(refused());
        }
        match called {
            Called::Aggregate(AggregateFunc::Count)
                if matches!(function.args.as_slice(), [sql::Argument::Star]) =>
            {
                self.inside()
                    .aggregate(function, AggregateFunc::CountStar, Folded::Rows)
            }
            Called::Aggregate(func) => {
                let inside = self.inside();
                if func.takes_two() {
                    let [value, second] = inside.arguments(function, call)?;
                    return inside.aggregate(function, func, Folded::Two(value, second));
                }
                inside.refuse_sum(func, function)?;
                let value = if let Some(row) = inside.counted(func, function)? {
                    row
                } else {
                    let [value] = inside.arguments(function, call)?;
                    value
                };
                inside.aggregate(function, func, Folded::One(value))
            }
            Called::Gathering(gathering) => self.inside().gathered(gathering, function, call),
            Called::Ordered(ordered) => self.ordered(ordered, function, call),
            Called::Scalar(_) | Called::Several(_) | Called::Drawn(_) if !is_simple(function) => {
                Err(refused())
            }
            Called::Drawn(drawn) => {
                let given = ProcedureSignature::from(drawn).params.len();
                let args = function.exprs().map(|arg| self.asked(arg));
                let args = args.collect::<Result<Vec<_>, _>>()?;
                let draws = self.subqueries(call).map_err(|_| refused())?;
                if args.len() != given || function.args.len() != given {
                    return Err(self.misapplied(function));
                }
                draws.drawn(drawn, args)
            }
            Called::Scalar(Scalar::Postgres(
                place @ (PostgresFunction::ArrayUpper | PostgresFunction::ArrayLower),
            )) if self.is_of_vector(function) => {
                let values = self.values(function, call.at)?;
                Ok(before(super::function::call(place.name(), values)))
            }
            // Its places are counted from another than those of an array, and a document has no
            // part of an array.
            Called::Scalar(Scalar::Postgres(PostgresFunction::Slice))
                if self.is_of_vector(function) || self.is_of_document(function) =>
            {
                Err(refused())
            }
            Called::Scalar(scalar) => {
                let values = self.values(function, call.at)?;
                scalar
                    .apply(values)
                    .ok_or_else(|| self.misapplied(function))
            }
            Called::Several(Several::Json(function)) if result(function).is_none() => {
                Err(refused())
            }
            Called::Several(_) => {
                let array = self.several(function, call.at)?.ok_or_else(refused)?;
                let rows = self.subqueries(call).map_err(|_| refused())?;
                rows.row(array, call.at)
            }
        }
    }

    /// What `func` counts of the rows of a table, if `function` is of those: `count(t)`; or of
    /// several values at once: `count(DISTINCT (a, b))`.
    fn counted(
        self,
        func: AggregateFunc,
        function: &sql::Function,
    ) -> Result<Option<Expr>, SqlError> {
        let ([sql::Argument::Value(row)], AggregateFunc::Count) = (function.args.as_slice(), func)
        else {
            return Ok(None);
        };
        if let sql::ExprKind::Tuple(entries) = &row.kind {
            // It is no NULL, whatever is in it.
            let entries = entries.iter().map(|entry| self.expr(entry));
            let entries = entries.collect::<Result<_, _>>()?;
            return Ok(Some(Expr::new(ExprKind::ListLiteral(entries))));
        }
        let Some(table) = self.row_of(row)? else {
            return Ok(None);
        };
        Ok(Some(match function.duplicates {
            sql::Duplicates::Distinct => Self::document(table)?,
            sql::Duplicates::All => table
                .found()
                .unwrap_or_else(|| Expr::new(ExprKind::Literal(Value::Bool(true)))),
        }))
    }

    /// The array with an entry for each row that `function` gives, if it is one that gives
    /// several.
    pub(super) fn several(
        self,
        function: &sql::Function,
        at: Location,
    ) -> Result<Option<Expr>, SqlError> {
        let refused = || SqlError::unsupported(Construct::Function, at);
        let Some(Called::Several(several)) = Called::named(&function.name) else {
            return Ok(None);
        };
        if !is_simple(function) {
            return Err(refused());
        }
        self.fit_given(function)?;
        let mut values = Vec::with_capacity(function.args.len());
        // The steps from one time to another are of the time that they begin with.
        let when = function.args.first().and_then(|first| match first {
            sql::Argument::Value(first) => self.type_of(first).filter(is_temporal_vt),
            sql::Argument::Star => None,
        });
        let all = function.args.iter().filter_map(value);
        let number = self.known_of_any(all).number_type();
        for (place, argument) in function.args.iter().enumerate() {
            let sql::Argument::Value(value) = argument else {
                return Err(refused());
            };
            let value = self.expr(value)?;
            values.push(match (several, &when, place) {
                (Several::Made(PostgresFunction::Series), Some(when), 1) => {
                    literal::beside(value, when)
                }
                (Several::Made(PostgresFunction::Series), Some(_), 2) => {
                    literal::beside(value, &ValueType::Duration)
                }
                (Several::Made(PostgresFunction::Series), None, _) => match &number {
                    Some(number) => literal::beside(value, number),
                    None => value,
                },
                _ => value,
            });
        }
        let array = match several {
            Several::Entries => {
                let [array] = <[Expr; 1]>::try_from(values).map_err(|_| refused())?;
                // A parameter may be an array of anything.
                let array = literal::said(array, &texts());
                let of = function.args.first().and_then(value);
                let of = of.and_then(|of| self.type_of(of));
                in_one(array, of.as_ref())
            }
            Several::Made(PostgresFunction::Subscripts) if self.is_of_vector(function) => {
                let last = call(PostgresFunction::ArrayUpper.name(), values);
                let first = Expr::new(ExprKind::Literal(Value::Int64(0)));
                let places = vec![first, Expr::new(before(last))];
                Expr::new(call(PostgresFunction::Series.name(), places))
            }
            Several::Made(made) if !made.takes(values.len()) => {
                return Err(self.misapplied(function));
            }
            Several::Made(function) => Expr::new(call(function.name(), values)),
            Several::Known(function) => Expr::new(call(function.name(), values)),
            Several::Json(function) => Expr::new(json(function, values)),
        };
        Ok(Some(array))
    }

    /// The one value of `function`, which gives no more, and how SQL shows it.
    pub(super) fn alone(self, function: &sql::Function) -> Result<(Expr, Shown), SqlError> {
        let refused = || SqlError::unsupported(Construct::Function, function.at);
        let scalar = match Called::named(&function.name) {
            Some(Called::Scalar(scalar)) => scalar,
            None if !is_there(&function.name) => return Err(self.misapplied(function)),
            Some(_) | None => return Err(refused()),
        };
        if !is_simple(function) {
            return Err(refused());
        }
        if let Some(own) = of_search(function, &Arguments::of(self, function)) {
            let value = Expr::new(self.searched(function, own)?);
            return Ok((value, self.shown_of(function)));
        }
        let values = self.values(function, function.at)?;
        let value = scalar.apply(values);
        let value = value.ok_or_else(|| self.misapplied(function))?;
        Ok((Expr::new(value), self.shown_of(function)))
    }

    /// Whether `function` is of an array whose places are counted from 0.
    fn is_of_vector(self, function: &sql::Function) -> bool {
        let first = function.args.first();
        matches!(first, Some(sql::Argument::Value(array)) if self.is_vector(array))
    }

    /// Whether the first argument of `function` is a document.
    fn is_of_document(self, function: &sql::Function) -> bool {
        let Some(sql::Argument::Value(first)) = function.args.first() else {
            return false;
        };
        matches!(self.type_of(first), Some(ValueType::Json))
    }

    /// The arguments of `function`, which are values. What SQL shows by a name is one where a
    /// document is made of it.
    fn values(self, function: &sql::Function, at: Location) -> Result<Vec<Expr>, SqlError> {
        let called = Called::named(&function.name);
        let is_concat = matches!(
            called,
            Some(Called::Scalar(Scalar::Postgres(
                PostgresFunction::Concat
                    | PostgresFunction::ConcatBetween
                    | PostgresFunction::Format
                    | PostgresFunction::QuoteLiteral
                    | PostgresFunction::QuoteNullable
            )))
        );
        let makes_text = is_concat
            || matches!(
                called,
                Some(
                    Called::Gathering(Gathering::Json | Gathering::JsonObject)
                        | Called::Scalar(Scalar::Json(_))
                )
            );
        let is_of_bits = matches!(of_bits(&function.name), Some(Bits::First | Bits::Text));
        let common = self.common(function);
        let args = match function.args.as_slice() {
            // Whether a document has lines of its own is of its text, which is not kept.
            [
                whole,
                sql::Argument::Value(sql::Expr {
                    kind: sql::ExprKind::Literal(Value::Bool(_)),
                    ..
                }),
            ] if matches!(function.name.as_str(), "row_to_json" | "array_to_json") => {
                std::slice::from_ref(whole)
            }
            all => all,
        };
        let ranks = self.extreme_of(function).map(ValueType::Enumerated);
        let values = args.iter().enumerate();
        let values = values.map(|(place, argument)| match argument {
            sql::Argument::Star => Err(SqlError::unsupported(Construct::Function, at)),
            sql::Argument::Value(value) if is_concat && self.shown(value) == Shown::Row => {
                self.expr(value)
            }
            sql::Argument::Value(value) if is_concat && self.digits(value) > Some(0) => {
                self.expr(value).map(|shown| self.written(value, shown))
            }
            sql::Argument::Value(value) if makes_text => self.named(value),
            // How many bits it has goes by its type.
            sql::Argument::Value(value) if is_of_bits => {
                let number = self.expr(value)?;
                Ok(match self.width(value) {
                    Some(target) => Expr::new(ExprKind::Cast {
                        expr: Box::new(number),
                        target,
                    }),
                    None => wanted(function, place)
                        .map_or(number.clone(), |own| literal::beside(number, &own)),
                })
            }
            sql::Argument::Value(value) => {
                if is_of_one(function) {
                    let value = self.of_common(value, common.as_ref())?;
                    return Ok(ranked(value, ranks.as_ref()));
                }
                let value = self.expr(value)?;
                Ok(match common.clone().or_else(|| wanted(function, place)) {
                    // No guess tells which of two functions it is of.
                    Some(common)
                        if function.name == "substr"
                            && matches!(value.kind, ExprKind::Parameter(_)) =>
                    {
                        literal::cast(value, common)
                    }
                    Some(common) => literal::beside(value, &common),
                    None => ranked(value, ranks.as_ref()),
                })
            }
        });
        values.collect()
    }

    /// What a quoted literal at the `place` among the arguments of `function` is taken for, if that
    /// is no text.
    pub(super) fn of_argument(self, function: &sql::Function, place: usize) -> Option<ValueType> {
        let argument = |place: usize| function.args.get(place).and_then(value);
        let beside = |place: usize| self.known(argument(place)?).beside();
        let when = || beside(0).filter(is_temporal_vt);
        match (function.name.as_str(), place) {
            ("generate_series", 1) if when().is_some() => when(),
            ("generate_series", 2) if when().is_some() => Some(ValueType::Duration),
            ("generate_series", _) => {
                let all = function.args.iter().filter_map(value);
                self.known_of_any(all).number_type()
            }
            ("lag" | "lead", 2) => beside(0),
            ("round" | "trunc", 0) if function.args.len() == 2 => given(PostgresResult::Decimal),
            _ => match of_own_types(function, &Arguments::of(self, function)) {
                Some(own) => given(own.argument(place, function.args.len())?),
                None => self.common(function).or_else(|| wanted(function, place)),
            },
        }
    }

    /// The type of the arguments of a function that gives one of them, which a quoted literal
    /// among them is of too.
    fn common(self, function: &sql::Function) -> Option<ValueType> {
        if let Some(wanted) = array_wanted(&function.name) {
            let array = Arguments::of(self, function).array()?;
            return match wanted {
                Wanted::Array => Some(array),
                Wanted::Entry => entry(&array),
            };
        }
        let mut own = function.args.iter().filter_map(|argument| match argument {
            sql::Argument::Value(value) => self.known(value).beside(),
            sql::Argument::Star => None,
        });
        if function.name == PostgresFunction::Overlaps.name() {
            return own.find(|own| *own != ValueType::Duration);
        }
        if PostgresFunction::in_sql(&function.name) == Some(PostgresFunction::Age) {
            // That of a day began as the clocks of the session show it.
            let own = own.next().filter(|own| *own != ValueType::Date);
            return own.or_else(|| Some(zoned_datetime()));
        }
        let is_alike = |of: PostgresFunction| {
            of.argument(0, function.args.len()) == Some(PostgresResult::Common)
        };
        if !is_of_one(function)
            && (function.name == "mod"
                || PostgresFunction::in_sql(&function.name).is_some_and(is_alike))
        {
            return own.next();
        }
        if !is_of_one(function) {
            return None;
        }
        self.known_given_by(function).beside()
    }

    /// The arguments of `function`, of which there are to be `N`.
    fn arguments<const N: usize>(
        self,
        function: &sql::Function,
        call: &sql::Expr,
    ) -> Result<[Expr; N], SqlError> {
        let values = self.values(function, call.at)?;
        values.try_into().map_err(|_| self.misapplied(function))
    }

    /// `function`, which gives a row or an array of rows, with the object of its columns for each
    /// row.
    pub(super) fn function_of_rows(
        self,
        function: &sql::Function,
        call: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let refused = || SqlError::unsupported(Construct::Function, call.at);
        let documents = |scope: Self| {
            let each = function.args.iter().map(|argument| match argument {
                sql::Argument::Value(value) => scope.named(value),
                sql::Argument::Star => Err(refused()),
            });
            each.collect::<Result<Vec<_>, _>>()
        };
        match Called::named(&function.name) {
            Some(Called::Gathering(Gathering::Array)) => {
                let inside = self.inside();
                let one = documents(inside)?.try_into().map_err(|_| refused())?;
                inside.gathered_in_array(function, one, Vec::new())
            }
            Some(Called::Scalar(Scalar::Coalesce)) if is_simple(function) => {
                Ok(ExprKind::Coalesce(documents(self)?))
            }
            _ => Err(refused()),
        }
    }

    /// The array of `each` of what `function` collects, which is one value, by `keys` where those
    /// are put [in their own order](by_own).
    fn gathered_in_array(
        self,
        function: &sql::Function,
        each: [Expr; 1],
        keys: Vec<Expr>,
    ) -> Result<ExprKind, SqlError> {
        let each = Folded::One(Expr::new(ExprKind::ListLiteral(each.into())));
        let all = self.aggregate(function, AggregateFunc::Collect, each)?;
        Ok(call(
            PostgresFunction::Gathered.name(),
            vec![Expr::new(by_own(all, keys))],
        ))
    }

    /// What puts the distinct values of `function` in their own order, which is that of `values`
    /// but for the rows of a table: PostgreSQL sorts them to tell which are distinct.
    fn own_order(self, function: &sql::Function, values: &[Expr]) -> Vec<Expr> {
        let args = || function.args.iter().filter_map(value);
        let has_row = args().any(|value| self.shown(value).is_of_rows());
        match function.duplicates {
            sql::Duplicates::Distinct if !has_row => {
                let values = values.iter().cloned().zip(args());
                values
                    .map(|(value, sql)| ranked(value, self.type_of(sql).as_ref()))
                    .collect()
            }
            sql::Duplicates::Distinct | sql::Duplicates::All => Vec::new(),
        }
    }

    /// What `gathering` makes of what `function` collects.
    ///
    /// GQL collects no null, so that where one counts each value is collected in a list or a
    /// document of its own.
    fn gathered(
        self,
        gathering: Gathering,
        function: &sql::Function,
        call: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let collected = |each: ExprKind, keys: Vec<Expr>| {
            let each = Folded::One(Expr::new(each));
            let all = self.aggregate(function, AggregateFunc::Collect, each)?;
            Ok::<_, SqlError>(Expr::new(by_own(all, keys)))
        };
        Ok(match gathering {
            Gathering::Array => {
                let one: [Expr; 1] = self.arguments(function, call)?;
                let keys = self.own_order(function, &one);
                self.gathered_in_array(function, one, keys)?
            }
            Gathering::Text => {
                let [text, between] = self.arguments(function, call)?;
                let keys = self.own_order(function, std::slice::from_ref(&text));
                let all = collected(text.kind, keys)?;
                super::function::call(PostgresFunction::Joined.name(), vec![all, between])
            }
            Gathering::Json => {
                let one: [Expr; 1] = self.arguments(function, call)?;
                let keys = self.own_order(function, &one);
                let all = collected(json(JsonFunction::OrNull, one.into()), keys)?;
                json(JsonFunction::Aggregated, vec![all])
            }
            Gathering::JsonObject => {
                let pair: [Expr; 2] = self.arguments(function, call)?;
                let keys = self.own_order(function, &pair);
                let all = collected(json(JsonFunction::BuildArray, pair.into()), keys)?;
                json(JsonFunction::AggregatedPairs, vec![all])
            }
        })
    }

    /// `ordered` of the values that `function` puts in order.
    fn ordered(
        self,
        ordered: PostgresFunction,
        function: &sql::Function,
        call: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let refused = || SqlError::unsupported(Construct::Function, call.at);
        let [key] = function.order_by.as_slice() else {
            return Err(refused());
        };
        let mut fraction = self.values(function, call.at)?;
        // What it is of is the array of all.
        let count = fraction.len().saturating_add(1);
        if let [one] = fraction.as_mut_slice()
            && let Some(own) = ordered.argument(1, count).and_then(given)
        {
            *one = literal::beside(one.clone(), &own);
        }
        let is_whole = matches!(function.duplicates, sql::Duplicates::All);
        if !is_whole || !ordered.takes(count) {
            return Err(refused());
        }
        let inside = self.inside();
        let value = Folded::One(inside.expr(&key.expr)?);
        let all = inside.aggregate(function, AggregateFunc::Collect, value)?;
        let values = std::iter::once(Expr::new(all)).chain(fraction).collect();
        Ok(super::function::call(ordered.name(), values))
    }

    /// Refuses `func` of what `function`, which `call` is of, has when that is known to be nothing
    /// that can be added.
    fn refuse_sum(self, func: AggregateFunc, function: &sql::Function) -> Result<(), SqlError> {
        if !matches!(func, AggregateFunc::Sum | AggregateFunc::Avg) {
            return Ok(());
        }
        let Some(arg) = function.exprs().next() else {
            return Ok(());
        };
        // A quoted literal is of no type of its own.
        let is_open = matches!(arg.kind, sql::ExprKind::Literal(Value::Text(_)));
        if is_open || self.known(arg).beside().as_ref().is_some_and(is_no_number) {
            return Err(self.misapplied(function));
        }
        Ok(())
    }

    /// `func` of `value`, over the rows and the values and in the order that `function` says.
    fn aggregate(
        self,
        function: &sql::Function,
        func: AggregateFunc,
        folded: Folded,
    ) -> Result<ExprKind, SqlError> {
        let filter = function.filter.as_deref();
        let filter = filter.map(|filter| {
            self.fit_rows(filter, Position::Filter)?;
            self.truth(filter, Position::Filter)
        });
        let filter = filter.transpose()?;
        let items = self.sorting(&function.order_by)?;
        // Nothing but what is collected is another by the order that it comes in.
        let is_ordered = func == AggregateFunc::Collect && !items.is_empty();
        let (first, second) = match folded {
            Folded::Rows => (None, None),
            Folded::One(value) => (Some(value), None),
            Folded::Two(value, second) => (Some(value), Some(second)),
        };
        Ok(ExprKind::Aggregate {
            func,
            expr: first.map(Box::new),
            expr2: second.map(Box::new),
            distinct: matches!(function.duplicates, sql::Duplicates::Distinct),
            order_by: is_ordered.then_some(OrderByClause {
                span: Span::DUMMY,
                items,
            }),
            filter: filter.map(Box::new),
        })
    }
}

/// `collected`, in the order of `keys` where it is stated in none.
fn by_own(mut collected: ExprKind, keys: Vec<Expr>) -> ExprKind {
    if let ExprKind::Aggregate { order_by, .. } = &mut collected
        && order_by.is_none()
        && !keys.is_empty()
    {
        let items = keys.into_iter().map(|expr| SortItem {
            span: Span::DUMMY,
            expr,
            direction: None,
            null_order: None,
        });
        *order_by = Some(OrderByClause {
            span: Span::DUMMY,
            items: items.collect(),
        });
    }
    collected
}

/// Whether `function` is called with arguments and no more, as one that is no aggregate is.
fn is_simple(function: &sql::Function) -> bool {
    function.filter.is_none()
        && function.order_by.is_empty()
        && matches!(function.duplicates, sql::Duplicates::All)
}

/// Whether there is a function called `name` that is none of the host's.
pub(crate) fn is_there(name: &str) -> bool {
    Called::named(name).is_some()
        || [GROUPING, MERGE_ACTION, TYPE_OF].contains(&name)
        || Ranked::named(name).is_some()
}

/// Whether the function called `name` gives one of its arguments.
pub(super) fn gives_one(name: &str) -> bool {
    matches!(
        Called::named(name),
        Some(Called::Scalar(
            Scalar::Coalesce
                | Scalar::Postgres(
                    PostgresFunction::Greatest
                        | PostgresFunction::Least
                        | PostgresFunction::CommonDivisor
                        | PostgresFunction::CommonMultiple
                )
        ))
    )
}

/// Whether the arguments of `function` are of the type that they have in common.
fn is_of_one(function: &sql::Function) -> bool {
    function.name == "nullif" || gives_one(&function.name)
}

/// How wide what a function gives of the bits of integers is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Bits {
    /// As the widest of its arguments.
    Widest,
    /// As the first, whose width what it is goes by.
    First,
    /// It is a text, which goes by the width of its argument.
    Text,
}

/// How wide what the function called `name` gives is, if it is one of the bits of integers.
pub(super) fn of_bits(name: &str) -> Option<Bits> {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the others are of something else"
    )]
    match PostgresFunction::in_sql(name)? {
        PostgresFunction::BitAnd
        | PostgresFunction::BitOr
        | PostgresFunction::BitXor
        | PostgresFunction::BitNot => Some(Bits::Widest),
        PostgresFunction::ShiftedLeft | PostgresFunction::ShiftedRight => Some(Bits::First),
        PostgresFunction::Hexadecimal => Some(Bits::Text),
        _ => None,
    }
}

/// The type of a quoted literal at the `place` among the arguments of `function`, where it is no
/// text and that does not go by the others.
fn wanted(function: &sql::Function, place: usize) -> Option<ValueType> {
    if let Some(known) = PostgresFunction::in_sql(&function.name) {
        // `substring(text, pattern)` is another function.
        if (function.name.as_str(), place) == ("substr", 1) {
            return Some(ColumnType::Int4.value_type());
        }
        return given(known.argument(place, function.args.len())?);
    }
    match Called::named(&function.name) {
        Some(Called::Scalar(Scalar::Unary(make))) if is_of_number(make) => Some(float()),
        Some(Called::Scalar(Scalar::Log)) if function.args.len() == 1 => Some(float()),
        // How long it may be.
        Some(Called::Scalar(Scalar::Shown(_))) if place == 2 => Some(ColumnType::Int4.value_type()),
        _ => None,
    }
}

/// Whether what `make` makes is of a number.
fn is_of_number(make: fn(Box<Expr>) -> ExprKind) -> bool {
    let nothing = Box::new(Expr::new(ExprKind::Literal(Value::Null)));
    matches!(
        make(nothing),
        ExprKind::Abs(_)
            | ExprKind::Ceil(_)
            | ExprKind::Floor(_)
            | ExprKind::Sqrt(_)
            | ExprKind::Exp(_)
            | ExprKind::Ln(_)
            | ExprKind::Log10(_)
            | ExprKind::Sin(_)
            | ExprKind::Cos(_)
            | ExprKind::Tan(_)
            | ExprKind::Cot(_)
            | ExprKind::Asin(_)
            | ExprKind::Acos(_)
            | ExprKind::Atan(_)
            | ExprKind::Sinh(_)
            | ExprKind::Cosh(_)
            | ExprKind::Tanh(_)
            | ExprKind::Degrees(_)
            | ExprKind::Radians(_)
    )
}

/// What a function of an array takes beside it.
#[derive(Clone, Copy)]
enum Wanted {
    Array,
    Entry,
}

/// What the function called `name` takes beside an array, if it is one that does.
fn array_wanted(name: &str) -> Option<Wanted> {
    let Some(Called::Scalar(Scalar::Postgres(function))) = Called::named(name) else {
        return None;
    };
    if matches!(
        function,
        PostgresFunction::Catenated
            | PostgresFunction::Overlap
            | PostgresFunction::Contains
            | PostgresFunction::Contained
    ) {
        return Some(Wanted::Array);
    }
    matches!(
        function,
        PostgresFunction::Appended
            | PostgresFunction::Prepended
            | PostgresFunction::Without
            | PostgresFunction::EntryReplaced
            | PostgresFunction::PlaceOf
            | PostgresFunction::PlacesOf
    )
    .then_some(Wanted::Entry)
}

/// Whether the function called `name` gives an array as the one that it is of.
pub(super) fn gives_array(name: &str) -> bool {
    matches!(
        Called::named(name),
        Some(Called::Scalar(Scalar::Postgres(function)))
            if function.result() == PostgresResult::Array
    )
}

/// Whether the function called `name` gives an array, whatever that is of.
pub(super) fn makes_array(name: &str) -> bool {
    gives_array(name)
        || matches!(
            Called::named(name),
            Some(Called::Gathering(Gathering::Array))
        )
}

/// The place before `place`.
fn before(place: ExprKind) -> ExprKind {
    ExprKind::BinaryOp {
        left: Box::new(Expr::new(place)),
        op: BinaryOp::Sub,
        right: Box::new(Expr::new(ExprKind::Literal(Value::Int64(1)))),
    }
}

/// Whether `expr` is a call that gives several rows.
pub(crate) fn gives_rows(expr: &sql::Expr) -> bool {
    matches!(
        &expr.kind,
        sql::ExprKind::Function(function)
            if matches!(Called::named(&function.name), Some(Called::Several(_)))
    ) || matches!(
        &expr.kind,
        sql::ExprKind::Routine(call)
            if call.ways.iter().any(|way| way.routine.returns().rows() == Rows::All)
    )
}

/// The type of what the function called `name` gives, where it says so whatever it is of.
pub(super) fn type_given(name: &str) -> Option<ValueType> {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "what the others give goes by their arguments"
    )]
    match Called::named(name)? {
        Called::Scalar(Scalar::Said(say)) => match say() {
            ExprKind::Cast { target, .. } => Some(target),
            _ => None,
        },
        Called::Scalar(Scalar::Setting(asked)) => Some(asked.value_type()),
        Called::Scalar(Scalar::Locked(act)) => Some(come(act)),
        Called::Scalar(Scalar::Recalled) => Some(ColumnType::Int8.value_type()),
        Called::Scalar(Scalar::Fit) => given(PostgresResult::Float),
        Called::Scalar(Scalar::Shown(_)) => result(JsonFunction::ToJson),
        Called::Scalar(Scalar::Json(function)) | Called::Several(Several::Json(function)) => {
            result(function)
        }
        Called::Scalar(Scalar::Postgres(function)) => given(function.result()),
        Called::Scalar(Scalar::Catalog(function)) => given(function.result()),
        Called::Gathering(Gathering::Json | Gathering::JsonObject) => Some(ValueType::Json),
        Called::Gathering(Gathering::Text) => Some(text()),
        Called::Drawn(drawn) => Some(drawn.into()),
        Called::Aggregate(AggregateFunc::OfPairs(PairFunc::Count)) => {
            Some(ColumnType::Int8.value_type())
        }
        Called::Aggregate(AggregateFunc::OfPairs(_)) => Some(float()),
        _ => None,
    }
}

/// Whether what is of `value_type` cannot be added to another.
const fn is_no_number(value_type: &ValueType) -> bool {
    matches!(
        value_type,
        ValueType::String { .. }
            | ValueType::Varchar { .. }
            | ValueType::Char { .. }
            | ValueType::Bool { .. }
            | ValueType::Bytes { .. }
            | ValueType::Uuid
            | ValueType::Json
            | ValueType::Date
            | ValueType::LocalDateTime { .. }
            | ValueType::ZonedDateTime { .. }
            | ValueType::Enumerated(_)
            | ValueType::List { .. }
    )
}

/// The name of what tells by which of its arguments the rows of a group were grouped.
pub(super) const GROUPING: &str = "grouping";

/// Whether the function called `name` (already folded) is an aggregate.
pub(crate) fn is_aggregate(name: &str) -> bool {
    matches!(
        Called::named(name),
        Some(Called::Aggregate(_) | Called::Gathering(_) | Called::Ordered(_))
    )
}

/// What a function takes as an argument, whatever it is called with.
pub(super) enum Takes {
    /// A text.
    Text,
    /// A text, bytes, or the words of a document, which have a length.
    Measured,
    /// A number.
    Number,
    /// A number, or an array of some.
    Numbers,
    /// A number that is kept to its last digit.
    Exact,
    /// A time, or how long something lasts.
    When,
    /// A number, a time, or how long something lasts.
    Written,
    /// An array.
    Array,
    /// A JSON document.
    Document,
    /// A truth value.
    Truth,
    /// What there is a least of.
    Ordered,
    /// What goes as a value of this type.
    Like(ValueType),
}

impl Takes {
    /// What `function`, which is called by its name, takes at the `place` among its arguments, if
    /// that is known.
    pub(super) fn of(function: &sql::Function, place: usize) -> Option<Self> {
        if function.spelling != sql::Spelling::Call {
            return None;
        }
        if matches!(function.name.as_str(), "round" | "trunc") && function.args.len() == 2 {
            return Some(Self::Exact);
        }
        if let Some(takes) = Self::named(&function.name, place) {
            return Some(takes);
        }
        let called = Called::named(&function.name)?;
        Some(match (called, place) {
            (Called::Scalar(Scalar::Upper | Scalar::Lower), _) => Self::Text,
            (Called::Scalar(Scalar::Trimmed(_)), _)
            | (Called::Gathering(Gathering::Text), 0 | 1) => Self::Measured,
            (Called::Scalar(Scalar::Log), _) => Self::Number,
            (Called::Scalar(Scalar::Unary(make)), _) if is_of_number(make) => Self::Number,
            (Called::Aggregate(func), _) if is_of_numbers(func) => Self::Number,
            // A time of day is shown in another zone too.
            (Called::Scalar(Scalar::Postgres(PostgresFunction::InZone)), _) => return None,
            _ => Self::Like(wanted(function, place)?),
        })
    }

    /// What the function called `name` takes at the `place` among its arguments, of those that are
    /// called with more than one type, or with a text.
    fn named(name: &str, place: usize) -> Option<Self> {
        Some(match (name, place) {
            ("bool_and" | "bool_or" | "every", _) => Self::Truth,
            ("min" | "max", _) => Self::Ordered,
            ("mod", _) | ("ntile", 0) | ("lag" | "lead" | "nth_value", 1) => Self::Exact,
            ("gcd" | "lcm" | "power" | "pow", _) => Self::Number,
            ("percentile_cont", 0) => Self::Numbers,
            (
                "array_length" | "array_lower" | "array_ndims" | "array_to_string" | "array_upper"
                | "cardinality",
                0,
            ) => Self::Array,
            (
                "json_array_elements"
                | "json_array_elements_text"
                | "json_array_length"
                | "json_each"
                | "json_each_text"
                | "json_extract_path"
                | "json_extract_path_text"
                | "json_object_keys"
                | "json_strip_nulls"
                | "json_typeof"
                | "jsonb_array_elements"
                | "jsonb_array_elements_text"
                | "jsonb_array_length"
                | "jsonb_each"
                | "jsonb_each_text"
                | "jsonb_extract_path"
                | "jsonb_extract_path_text"
                | "jsonb_insert"
                | "jsonb_object_keys"
                | "jsonb_path_exists"
                | "jsonb_path_match"
                | "jsonb_path_query"
                | "jsonb_path_query_array"
                | "jsonb_path_query_first"
                | "jsonb_pretty"
                | "jsonb_set"
                | "jsonb_set_lax"
                | "jsonb_strip_nulls"
                | "jsonb_typeof",
                0,
            )
            | ("jsonb_insert" | "jsonb_set" | "jsonb_set_lax", 2) => Self::Document,
            ("date_part" | "date_trunc" | "extract", 1) => Self::When,
            ("to_char", 0) => Self::Written,
            (
                "length" | "char_length" | "character_length" | "octet_length" | "bit_length"
                | "substring" | "substr" | "reverse" | "md5",
                0,
            ) => Self::Measured,
            (
                "ascii" | "date_part" | "date_trunc" | "extract" | "initcap" | "left" | "lpad"
                | "quote_ident" | "repeat" | "right" | "rpad",
                0,
            )
            | ("lpad" | "rpad", 2)
            | ("to_char", 1)
            | (
                "regexp_count"
                | "regexp_instr"
                | "regexp_like"
                | "regexp_match"
                | "regexp_matches"
                | "regexp_split_to_array"
                | "regexp_split_to_table"
                | "regexp_substr"
                | "split_part"
                | "starts_with"
                | "string_to_array"
                | "string_to_table"
                | "strpos"
                | "to_date"
                | "to_number",
                0 | 1,
            )
            | ("regexp_replace" | "replace" | "translate", 0..=2) => Self::Text,
            _ => return None,
        })
    }

    /// Whether that may be a value of the type `own`, which is of `kind`.
    pub(super) fn has(&self, own: &ValueType, kind: spelling::Kind) -> bool {
        match self {
            Self::Text => kind.is_text(),
            Self::Measured => {
                kind.is_text() || matches!(own, ValueType::Bytes { .. } | ValueType::TsVector)
            }
            Self::Number => kind.is_number(),
            Self::Numbers => kind.is_number() || kind.is_array(),
            Self::Exact => kind.is_exact(),
            Self::When => kind.is_time() || *own == ValueType::Duration,
            Self::Written => kind.is_number() || kind.is_time() || *own == ValueType::Duration,
            Self::Array => kind.is_array(),
            Self::Document => kind.is_document(),
            Self::Truth => kind.is_truth(),
            Self::Ordered => !kind.is_truth() && !kind.is_document(),
            Self::Like(wanted) => {
                spelling::Kind::declared(wanted).is_none_or(|wanted| wanted.is_alike(kind))
            }
        }
    }
}

/// Whether `func` is of numbers alone.
const fn is_of_numbers(func: AggregateFunc) -> bool {
    matches!(
        func,
        AggregateFunc::OfPairs(_)
            | AggregateFunc::StddevSamp
            | AggregateFunc::StddevPop
            | AggregateFunc::VarSamp
            | AggregateFunc::VarPop
    )
}

/// What an aggregate is of.
enum Folded {
    /// The rows themselves.
    Rows,
    /// A value of each.
    One(Expr),
    /// Two of each.
    Two(Expr, Expr),
}

/// A function this front end lowers.
#[derive(Clone, Copy)]
enum Called {
    /// An aggregate.
    Aggregate(AggregateFunc),
    /// An aggregate that collects.
    Gathering(Gathering),
    /// An aggregate of values in their order, which makes this of all that it has collected.
    Ordered(PostgresFunction),
    /// A scalar function.
    Scalar(Scalar),
    /// A function that gives several rows.
    Several(Several),
    /// A function that gives each row a value of its own.
    Drawn(Drawn),
}

/// An aggregate that makes one value of all that it has collected.
#[derive(Clone, Copy)]
enum Gathering {
    /// `array_agg(value)`
    Array,
    /// `string_agg(text, between)`
    Text,
    /// `jsonb_agg(value)`
    Json,
    /// `jsonb_object_agg(key, value)`
    JsonObject,
}

/// A function that gives several rows, each an entry of an array.
#[derive(Clone, Copy)]
enum Several {
    /// `unnest(array)`
    Entries,
    /// A function that makes the array.
    Made(PostgresFunction),
    /// The same of the tables of the system.
    Known(CatalogFunction),
    /// A function that makes it of a JSON document.
    Json(JsonFunction),
}

/// A scalar function GQL has under the same name.
#[derive(Clone, Copy)]
enum Scalar {
    /// `upper(text)`
    Upper,
    /// `lower(text)`
    Lower,
    /// `coalesce(value, …)`
    Coalesce,
    /// `nullif(value, value)`
    NullIf,
    /// `btrim(text [, letters])` and its like.
    Trimmed(StringFoldKind),
    /// What the session or the clock says.
    Said(fn() -> ExprKind),
    /// What the host says of the connection.
    Setting(Setting),
    /// What came of something done with a lock.
    Locked(LockAct),
    /// A number that a sequence gave to the connection.
    Recalled,
    /// A function of one value.
    Unary(fn(Box<Expr>) -> ExprKind),
    /// `log(number)` to the base 10, or `log(base, number)`
    Log,
    /// How well the text of a column goes with some words, `text_score(column, words)`, which a
    /// host has an index for.
    Fit,
    /// Where a text has some words, which a host tells, as a document.
    Shown(TextShown),
    /// A function of two numbers.
    Binary(fn(Box<Expr>, Box<Expr>) -> ExprKind),
    /// A function of JSON documents.
    Json(JsonFunction),
    /// A function that PostgreSQL has and GQL does not.
    Postgres(PostgresFunction),
    /// A function of the tables of the system.
    Catalog(CatalogFunction),
}

impl Called {
    /// The function called `name` (already folded).
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "count" => Self::Aggregate(AggregateFunc::Count),
            "sum" => Self::Aggregate(AggregateFunc::Sum),
            "avg" => Self::Aggregate(AggregateFunc::Avg),
            // Any of the values may be the one, and the least is what two shards agree on.
            "min" | "bool_and" | "every" | "any_value" => Self::Aggregate(AggregateFunc::Min),
            "max" | "bool_or" => Self::Aggregate(AggregateFunc::Max),
            "stddev" | "stddev_samp" => Self::Aggregate(AggregateFunc::StddevSamp),
            "stddev_pop" => Self::Aggregate(AggregateFunc::StddevPop),
            "variance" | "var_samp" => Self::Aggregate(AggregateFunc::VarSamp),
            "var_pop" => Self::Aggregate(AggregateFunc::VarPop),
            "bit_and" => Self::Aggregate(AggregateFunc::BitAnd),
            "bit_or" => Self::Aggregate(AggregateFunc::BitOr),
            "bit_xor" => Self::Aggregate(AggregateFunc::BitXor),

            "upper" => Self::Scalar(Scalar::Upper),
            "lower" => Self::Scalar(Scalar::Lower),
            "coalesce" => Self::Scalar(Scalar::Coalesce),
            "nullif" => Self::Scalar(Scalar::NullIf),
            // The parser gives it all that may be.
            "current_schemas" => Self::Scalar(Scalar::Postgres(PostgresFunction::Without)),
            // What says so is a copy that follows another server.
            "pg_is_in_recovery" => {
                Self::Scalar(Scalar::Said(|| ExprKind::Literal(Value::Bool(false))))
            }
            // Every text is in it.
            "getdatabaseencoding" => Self::Scalar(Scalar::Said(|| {
                said(ExprKind::Literal(Value::Text("UTF8".into())), text())
            })),
            "current_user" | "current_role" | "session_user" | "user" => {
                Self::Scalar(Scalar::Said(|| ExprKind::SessionUser))
            }
            "now"
            | "current_timestamp"
            | "transaction_timestamp"
            | "statement_timestamp"
            | "clock_timestamp" => Self::Scalar(Scalar::Said(|| {
                said(ExprKind::CurrentTimestamp, zoned_datetime())
            })),
            "localtimestamp" => Self::Scalar(Scalar::Said(|| {
                said(ExprKind::CurrentLocalTimestamp, ValueType::Timestamp)
            })),
            "current_date" => Self::Scalar(Scalar::Said(|| {
                said(ExprKind::CurrentDate, ValueType::Date)
            })),
            "current_time" => {
                Self::Scalar(Scalar::Said(|| said(ExprKind::CurrentTime, zoned_time())))
            }
            "localtime" => Self::Scalar(Scalar::Said(|| {
                said(ExprKind::CurrentLocalTime, local_time())
            })),
            "length" | "char_length" | "character_length" => {
                Self::Scalar(Scalar::Unary(char_length))
            }
            "octet_length" => Self::Scalar(Scalar::Unary(byte_length)),
            "bit_length" => Self::Scalar(Scalar::Unary(bit_length)),
            "btrim" => Self::Scalar(Scalar::Trimmed(StringFoldKind::BTrim)),
            "ltrim" => Self::Scalar(Scalar::Trimmed(StringFoldKind::LTrim)),
            "rtrim" => Self::Scalar(Scalar::Trimmed(StringFoldKind::RTrim)),
            "abs" => Self::Scalar(Scalar::Unary(ExprKind::Abs)),
            "ceil" | "ceiling" => Self::Scalar(Scalar::Unary(ExprKind::Ceil)),
            "floor" => Self::Scalar(Scalar::Unary(ExprKind::Floor)),
            "sqrt" => Self::Scalar(Scalar::Unary(ExprKind::Sqrt)),
            "exp" => Self::Scalar(Scalar::Unary(ExprKind::Exp)),
            "ln" => Self::Scalar(Scalar::Unary(ExprKind::Ln)),
            "log10" => Self::Scalar(Scalar::Unary(ExprKind::Log10)),
            "log" => Self::Scalar(Scalar::Log),
            "sin" => Self::Scalar(Scalar::Unary(ExprKind::Sin)),
            "cos" => Self::Scalar(Scalar::Unary(ExprKind::Cos)),
            "tan" => Self::Scalar(Scalar::Unary(ExprKind::Tan)),
            "cot" => Self::Scalar(Scalar::Unary(ExprKind::Cot)),
            "asin" => Self::Scalar(Scalar::Unary(ExprKind::Asin)),
            "acos" => Self::Scalar(Scalar::Unary(ExprKind::Acos)),
            "atan" => Self::Scalar(Scalar::Unary(ExprKind::Atan)),
            "sinh" => Self::Scalar(Scalar::Unary(ExprKind::Sinh)),
            "cosh" => Self::Scalar(Scalar::Unary(ExprKind::Cosh)),
            "tanh" => Self::Scalar(Scalar::Unary(ExprKind::Tanh)),
            "degrees" => Self::Scalar(Scalar::Unary(ExprKind::Degrees)),
            "radians" => Self::Scalar(Scalar::Unary(ExprKind::Radians)),
            "pi" => Self::Scalar(Scalar::Said(|| {
                let pi = Value::Float64(std::f64::consts::PI);
                said(ExprKind::Literal(pi), float())
            })),
            name if name == TextMatch::Terms.function_name() => Self::Scalar(Scalar::Fit),
            "mod" => Self::Scalar(Scalar::Binary(ExprKind::Mod)),
            "jsonb_agg" | "json_agg" => Self::Gathering(Gathering::Json),
            "jsonb_object_agg" | "json_object_agg" => Self::Gathering(Gathering::JsonObject),
            "array_agg" => Self::Gathering(Gathering::Array),
            "string_agg" => Self::Gathering(Gathering::Text),
            "mode" => Self::Ordered(PostgresFunction::MostFrequent),
            "percentile_cont" => Self::Ordered(PostgresFunction::PercentileContinuous),
            "percentile_disc" => Self::Ordered(PostgresFunction::PercentileDiscrete),
            "unnest" => Self::Several(Several::Entries),
            "string_to_table" => Self::Several(Several::Made(PostgresFunction::Split)),
            "regexp_split_to_table" => Self::Several(Several::Made(PostgresFunction::SplitByMatch)),
            name => return Self::of_value(name),
        })
    }

    /// The function called `name` that a host evaluates by that name.
    fn of_value(name: &str) -> Option<Self> {
        if let Some(drawn) = Drawn::named(name) {
            return Some(Self::Drawn(drawn));
        }
        if let Some(asked) = Setting::named(name) {
            return Some(Self::Scalar(Scalar::Setting(asked)));
        }
        if let Some(act) = LockAct::named(name) {
            return Some(Self::Scalar(Scalar::Locked(act)));
        }
        if matches!(Asked::named(name), Some(Asked::Current | Asked::Last)) {
            return Some(Self::Scalar(Scalar::Recalled));
        }
        if let Some(shown) = TextShown::named(name) {
            return Some(Self::Scalar(Scalar::Shown(shown)));
        }
        if let Some(func) = PairFunc::named(name) {
            return Some(Self::Aggregate(AggregateFunc::OfPairs(func)));
        }
        if let Some(function) = JsonFunction::named(name) {
            return Some(match function.result() {
                JsonResult::Document
                | JsonResult::Text
                | JsonResult::Truth
                | JsonResult::Count
                | JsonResult::Entries
                | JsonResult::Stated => Self::Scalar(Scalar::Json(function)),
                JsonResult::Documents
                | JsonResult::Texts
                | JsonResult::Fields
                | JsonResult::FieldTexts
                | JsonResult::Records => Self::Several(Several::Json(function)),
            });
        }
        if let Some(function) = PostgresFunction::in_sql(name) {
            let is_several = matches!(
                function.result(),
                PostgresResult::Integers | PostgresResult::Steps | PostgresResult::TextLists
            );
            return Some(if is_several {
                Self::Several(Several::Made(function))
            } else {
                Self::Scalar(Scalar::Postgres(function))
            });
        }
        let function = CatalogFunction::named(name)?;
        Some(if function.result() == PostgresResult::Objects {
            Self::Several(Several::Known(function))
        } else {
            Self::Scalar(Scalar::Catalog(function))
        })
    }
}

impl Scalar {
    /// The call with `values`, or `None` when the count of arguments does not fit.
    fn apply(self, values: Vec<Expr>) -> Option<ExprKind> {
        match self {
            Self::Coalesce if !values.is_empty() => Some(ExprKind::Coalesce(values)),
            Self::Said(say) => values.is_empty().then(say),
            Self::Setting(asked) => values.is_empty().then(|| setting(asked)),
            Self::Coalesce => None,
            Self::Fit => {
                (values.len() == 2).then(|| call(TextMatch::Terms.function_name(), values))
            }
            Self::Shown(shown) => shown.takes(values.len()).then(|| {
                let told = Expr::new(call(shown.name(), values));
                json(JsonFunction::ToJson, vec![told])
            }),
            Self::Json(function) => Some(json(function, values)),
            Self::Postgres(PostgresFunction::Age) if values.len() == 1 => {
                // How long ago it was when the day began.
                let today = Expr::new(said(ExprKind::CurrentDate, ValueType::Date));
                let values = [vec![today], values].concat();
                Some(call(PostgresFunction::Age.name(), values))
            }
            Self::Postgres(function) => function
                .takes(values.len())
                .then(|| call(function.name(), values)),
            Self::Catalog(function) => Some(call(function.name(), values)),
            Self::Upper
            | Self::Lower
            | Self::NullIf
            | Self::Trimmed(_)
            | Self::Locked(_)
            | Self::Recalled
            | Self::Unary(_)
            | Self::Log
            | Self::Binary(_) => {
                let mut values = values.into_iter();
                let first = Box::new(values.next()?);
                let second = values.next();
                match (self, second, values.next()) {
                    (Self::Upper, None, None) => Some(ExprKind::Upper(first)),
                    (Self::Lower, None, None) => Some(ExprKind::Lower(first)),
                    (Self::NullIf, Some(second), None) => {
                        Some(ExprKind::NullIf(first, Box::new(second)))
                    }
                    (Self::Trimmed(kind), chars, None) => Some(ExprKind::FoldString {
                        kind,
                        expr: first,
                        chars: chars.map(Box::new),
                    }),
                    (Self::Locked(act), None, None) => Some(ExprKind::Cast {
                        expr: first,
                        target: come(act),
                    }),
                    (Self::Recalled, None, None) => Some(ExprKind::Cast {
                        expr: first,
                        target: ColumnType::Int8.value_type(),
                    }),
                    (Self::Unary(make), None, None) => Some(make(first)),
                    (Self::Log, None, None) => Some(ExprKind::Log10(first)),
                    (Self::Log, Some(number), None) => Some(ExprKind::Log(first, Box::new(number))),
                    (Self::Binary(make), Some(second), None) => Some(make(first, Box::new(second))),
                    _ => None,
                }
            }
        }
    }
}

/// `function` of `arguments`, of which a quoted literal is a list of texts, `{a,b}`, where only
/// that is wanted.
pub(super) fn json(function: JsonFunction, arguments: Vec<Expr>) -> ExprKind {
    let has_path = matches!(
        function,
        JsonFunction::ExistsAny
            | JsonFunction::ExistsAll
            | JsonFunction::DeletePath
            | JsonFunction::Set
            | JsonFunction::Insert
    );
    let is_of_texts = function == JsonFunction::OfTexts;
    let arguments = arguments.into_iter().enumerate();
    let args = arguments.map(|(place, argument)| {
        if is_of_texts || has_path && place == 1 {
            let is_of_lists = is_of_texts && is_of_lists(&argument);
            let lists = if is_of_lists {
                array_of(texts())
            } else {
                texts()
            };
            literal::listed(argument, &lists)
        } else {
            argument
        }
    });
    call(function.name(), args.collect())
}

/// Whether `argument` is a quoted literal of an array of arrays, `{{a,b},{c,d}}`.
fn is_of_lists(argument: &Expr) -> bool {
    let ExprKind::Literal(Value::Text(written)) = &argument.kind else {
        return false;
    };
    let entries = written.trim_start().strip_prefix('{');
    entries.is_some_and(|entries| entries.trim_start().starts_with('{'))
}

/// How many characters `text` has.
fn char_length(text: Box<Expr>) -> ExprKind {
    ExprKind::CharLength {
        keyword: Keyword::new("CHAR_LENGTH"),
        expr: text,
    }
}

/// How many bytes `text` has.
fn byte_length(text: Box<Expr>) -> ExprKind {
    ExprKind::ByteLength {
        keyword: Keyword::new("OCTET_LENGTH"),
        expr: text,
    }
}

/// How many bits `text` has.
fn bit_length(text: Box<Expr>) -> ExprKind {
    let bits = ExprKind::BinaryOp {
        left: Box::new(Expr::new(byte_length(text))),
        op: BinaryOp::Mul,
        right: Box::new(Expr::new(ExprKind::Literal(Value::Int64(8)))),
    };
    said(bits, ColumnType::Int4.value_type())
}

/// The function called `name` of `arguments`.
pub(super) fn call(name: &str, arguments: Vec<Expr>) -> ExprKind {
    ExprKind::FunctionCall {
        name: ObjectName::simple(name),
        args: arguments,
        distinct: false,
    }
}

/// The type of what `function` gives, or of each entry of a list that it gives, if that is one.
pub(super) fn result(function: JsonFunction) -> Option<ValueType> {
    match function.result() {
        JsonResult::Document | JsonResult::Documents => Some(ValueType::Json),
        JsonResult::Text | JsonResult::Texts => Some(text()),
        JsonResult::Truth => Some(ValueType::Bool {
            keyword: Keyword::new("BOOL"),
        }),
        JsonResult::Count => Some(ValueType::Int32 {
            keyword: Keyword::new("INT32"),
        }),
        JsonResult::Fields
        | JsonResult::FieldTexts
        | JsonResult::Records
        | JsonResult::Entries
        | JsonResult::Stated => None,
    }
}

/// The columns of the rows that the function called `name` gives, by the name and the type of each,
/// where they have names of their own.
pub(super) fn named_columns(name: &str) -> Vec<(&'static str, ValueType)> {
    let Some(function) = JsonFunction::named(name) else {
        return Vec::new();
    };
    match function.result() {
        JsonResult::Documents if function == JsonFunction::PathQuery => Vec::new(),
        JsonResult::Documents => vec![("value", ValueType::Json)],
        JsonResult::Texts if function == JsonFunction::ElementTexts => vec![("value", text())],
        JsonResult::Fields => vec![("key", text()), ("value", ValueType::Json)],
        JsonResult::FieldTexts => vec![("key", text()), ("value", text())],
        JsonResult::Document
        | JsonResult::Text
        | JsonResult::Texts
        | JsonResult::Truth
        | JsonResult::Count
        | JsonResult::Records
        | JsonResult::Entries
        | JsonResult::Stated => Vec::new(),
    }
}

/// The type of what a function of PostgreSQL gives, or of each where it gives several rows, where
/// that does not go by its arguments.
pub(super) fn given(result: PostgresResult) -> Option<ValueType> {
    let column = match result {
        PostgresResult::Text => ColumnType::Text,
        PostgresResult::Truth => ColumnType::Truth,
        PostgresResult::Count => ColumnType::Int4,
        PostgresResult::Integer => ColumnType::Int8,
        PostgresResult::Object => ColumnType::Object,
        PostgresResult::Objects => ColumnType::Objects,
        PostgresResult::Date => return Some(ValueType::Date),
        PostgresResult::Time => return Some(local_time()),
        PostgresResult::Float => return Some(float()),
        PostgresResult::Decimal => {
            return Some(ValueType::Decimal {
                keyword: Keyword::new("DECIMAL"),
                precision: None,
                scale: None,
            });
        }
        PostgresResult::Timestamp => return Some(ValueType::Timestamp),
        PostgresResult::Interval => return Some(ValueType::Duration),
        PostgresResult::Inet => return Some(ValueType::Inet),
        PostgresResult::Cidr => return Some(ValueType::Cidr),
        PostgresResult::TsVector => return Some(ValueType::TsVector),
        PostgresResult::Vector => return Some(ValueType::Vector { dimensions: None }),
        PostgresResult::TsQuery => return Some(ValueType::TsQuery),
        PostgresResult::Document => return Some(ValueType::Json),
        PostgresResult::Real => ColumnType::Float4,
        PostgresResult::Reals => return Some(array_of(ColumnType::Float4.value_type())),
        PostgresResult::Moment => return Some(zoned_datetime()),
        PostgresResult::Texts | PostgresResult::TextLists => return Some(texts()),
        PostgresResult::Bytes => ColumnType::Bytes,
        PostgresResult::Whole => {
            return Some(ValueType::Decimal {
                keyword: Keyword::new("DECIMAL"),
                precision: Some(38),
                scale: Some(0),
            });
        }
        PostgresResult::Counts => return Some(array_of(ColumnType::Int4.value_type())),
        PostgresResult::Integers
        | PostgresResult::Steps
        | PostgresResult::Array
        | PostgresResult::Entries
        | PostgresResult::Filled
        | PostgresResult::Element
        | PostgresResult::Quotient
        | PostgresResult::Rounded
        | PostgresResult::Common
        | PostgresResult::Beginning
        | PostgresResult::Converted
        | PostgresResult::Field
        | PostgresResult::Any => return None,
    };
    Some(column.value_type())
}

/// `array`, which is `declared`, as one of one dimension.
pub(super) fn in_one(array: Expr, declared: Option<&ValueType>) -> Expr {
    if declared.is_none_or(|declared| dimensions(declared) < 2) {
        return array;
    }
    Expr::new(call(PostgresFunction::Flattened.name(), vec![array]))
}

/// `text`
pub(super) const fn text() -> ValueType {
    ValueType::String {
        min_length: None,
        max_length: None,
    }
}

/// `text[]`
pub(super) fn texts() -> ValueType {
    array_of(text())
}

/// The type of an array of `entries`.
pub(super) fn array_of(entries: ValueType) -> ValueType {
    ValueType::List {
        keyword: Keyword::new("LIST"),
        element_type: Box::new(entries),
        max_length: None,
    }
}

/// `kind`, which the clock or the session says, as SQL has it: a `target`.
fn said(kind: ExprKind, target: ValueType) -> ExprKind {
    ExprKind::Cast {
        expr: Box::new(Expr::new(kind)),
        target,
    }
}

/// What the host says of `setting`.
pub(super) fn setting(setting: Setting) -> ExprKind {
    said(
        ExprKind::Parameter(setting.parameter().to_owned()),
        setting.value_type(),
    )
}

/// What `act` on a lock comes to: whether it was done, or nothing, which is an empty text.
fn come(act: LockAct) -> ValueType {
    if act.tells() {
        ValueType::Bool {
            keyword: Keyword::new("BOOL"),
        }
    } else {
        text()
    }
}

/// `DOUBLE PRECISION`
pub(super) fn float() -> ValueType {
    ValueType::Float64 {
        keyword: Keyword::new("FLOAT64"),
    }
}

/// `TIMESTAMP WITH TIME ZONE`
pub(super) fn zoned_datetime() -> ValueType {
    ValueType::ZonedDateTime {
        keyword: Keyword::new("TIMESTAMP WITH TIME ZONE"),
        precision: None,
    }
}

/// `TIME WITH TIME ZONE`
fn zoned_time() -> ValueType {
    ValueType::ZonedTime {
        keyword: Keyword::new("TIME WITH TIME ZONE"),
        precision: None,
    }
}

/// `TIME WITHOUT TIME ZONE`
fn local_time() -> ValueType {
    ValueType::LocalTime {
        keyword: Keyword::new("TIME WITHOUT TIME ZONE"),
        precision: None,
    }
}
