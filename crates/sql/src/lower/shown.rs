//! What SQL shows by another value than the one it is: an object of the system tables by its name.

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, CmpOp, Expr, ExprKind, ObjectName, ValueType, WhenClause};
use leaph_gql::json::{JsonFunction, JsonResult};
use leaph_gql::postgres::{CatalogFunction, PostgresFunction};
use leaph_gql::token::Span;
use leaph_gql::type_check::types::{is_integer_vt, is_string_vt};

use super::day::{after_midnight, is_clock, is_interval, since_midnight};
use super::expr::{Scope, compare, entry};
use super::function::{call, texts};
use super::window::Ranked;
use crate::catalog::ColumnType;
use crate::error::{Construct, Location, SqlError};
use crate::literal;
use crate::syntax::ast as sql;
use crate::syntax::ast::Registry;

/// How SQL shows a value, where that is not what the value is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shown {
    /// As it is.
    Plain,
    /// As it is, the text of a row, whose place among others is not that of the text.
    Row,
    /// As it is, an array of such texts.
    Rows,
    /// The `oid` of an object of this kind, by its name.
    Object(Registry),
    /// As it is, a value of this type: one that only the system has, which the type of the value in
    /// GQL does not tell.
    Own(ColumnType),
}

/// The array and what is added to its end, if that is what `sql` does.
fn added(sql: &sql::Expr) -> Option<[&sql::Expr; 2]> {
    #[expect(clippy::wildcard_enum_match_arm, reason = "nothing else adds to one")]
    match &sql.bare().kind {
        sql::ExprKind::Binary(first, sql::Operator::Concat, more) => Some([first, more]),
        sql::ExprKind::Function(function) => match function.args.as_slice() {
            [sql::Argument::Value(first), sql::Argument::Value(more)] => Some([first, more]),
            _ => None,
        },
        _ => None,
    }
}

/// Whether `name` is that of `function`.
fn is_called(name: &ObjectName, function: PostgresFunction) -> bool {
    matches!(name.parts.as_slice(), [name] if name == function.name())
}

/// The array that `value` adds to the end of, if it does.
fn lengthened(value: &Expr) -> Option<&Expr> {
    let ExprKind::FunctionCall { name, args, .. } = &value.kind else {
        return None;
    };
    let all = [PostgresFunction::Appended, PostgresFunction::Catenated];
    let [array, _] = args.as_slice() else {
        return None;
    };
    let is_one = all.iter().any(|one| is_called(name, *one));
    is_one.then_some(array)
}

/// What is known of the values of a column.
#[derive(Clone, Debug)]
pub(crate) struct Look {
    /// How SQL shows them.
    pub(crate) shown: Shown,
    /// The type that they say they are of.
    pub(crate) value_type: Option<ValueType>,
}

impl Look {
    /// That of values of which nothing is known.
    pub(crate) const PLAIN: Self = Self {
        shown: Shown::Plain,
        value_type: None,
    };
}

/// `name`
const NAME: Shown = Shown::Own(ColumnType::Name);

/// `name[]`
const NAMES: Shown = Shown::Own(ColumnType::Names);

/// The value that `argument` is.
const fn value(argument: &sql::Argument) -> Option<&sql::Expr> {
    match argument {
        sql::Argument::Value(value) => Some(value),
        sql::Argument::Star => None,
    }
}

impl Shown {
    /// The type of the system that values are of, where the type in GQL does not tell.
    pub(crate) const fn own(self) -> Option<ColumnType> {
        match self {
            Self::Own(column) => Some(column),
            Self::Plain | Self::Row | Self::Rows | Self::Object(_) => None,
        }
    }

    /// How it shows an array of what it shows so. One of names is one of `names`.
    const fn of_all(self, names: Self) -> Self {
        match self {
            Self::Row => Self::Rows,
            Self::Own(ColumnType::Name) => names,
            Self::Plain | Self::Rows | Self::Object(_) | Self::Own(_) => Self::Plain,
        }
    }

    /// How it shows each entry of an array that it shows so.
    const fn of_each(self) -> Self {
        match self {
            Self::Rows => Self::Row,
            Self::Own(ColumnType::Names) => NAME,
            Self::Plain | Self::Row | Self::Object(_) | Self::Own(_) => Self::Plain,
        }
    }

    /// Whether SQL shows a row, or an array of rows.
    pub(super) const fn is_of_rows(self) -> bool {
        matches!(self, Self::Row | Self::Rows)
    }

    /// Whether the type of the value in GQL tells another than SQL has it be of.
    pub(super) const fn is_other(self) -> bool {
        self.is_changed() || self.is_of_rows()
    }

    /// Whether SQL writes another text than of the value itself.
    pub(super) const fn is_changed(self) -> bool {
        match self {
            Self::Plain
            | Self::Row
            | Self::Rows
            | Self::Own(ColumnType::Name | ColumnType::Letter) => false,
            Self::Object(_) | Self::Own(_) => true,
        }
    }

    /// What SQL shows of `value`, which it shows so.
    pub(crate) fn of(self, value: Expr) -> Expr {
        match self {
            Self::Plain
            | Self::Row
            | Self::Rows
            | Self::Own(ColumnType::Name | ColumnType::Letter) => value,
            Self::Object(registry) => Expr::new(call(outward(registry).name(), vec![value])),
            Self::Own(_) => {
                let between = Expr::new(ExprKind::Literal(Value::Text(String::from(" "))));
                let texts = PostgresFunction::ArrayToString.name();
                Expr::new(call(texts, vec![value, between]))
            }
        }
    }

    /// How a column of the system tables is shown.
    pub(crate) const fn column(column: ColumnType) -> Self {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the others are shown as they are"
        )]
        match column {
            ColumnType::Function => Self::Object(Registry::Function),
            ColumnType::Type => Self::Object(Registry::Type),
            ColumnType::Int2Vector
            | ColumnType::ObjectVector
            | ColumnType::Name
            | ColumnType::Names
            | ColumnType::Letter => Self::Own(column),
            _ => Self::Plain,
        }
    }
}

/// The wider of the types of two integers.
pub(super) fn wider(one: ValueType, other: ValueType) -> Option<ValueType> {
    let columns = [ColumnType::Int2, ColumnType::Int4, ColumnType::Int8];
    let columns = columns.map(ColumnType::value_type);
    let place = |of: &ValueType| columns.iter().position(|column| column == of);
    Some(if place(&other)? > place(&one)? {
        other
    } else {
        one
    })
}

impl Scope<'_> {
    /// What is known of what `sql` gives.
    pub(crate) fn look(self, sql: &sql::Expr) -> Look {
        let known = self.known(sql);
        Look {
            shown: self.shown(sql),
            value_type: known.width.or_else(|| {
                // Another branch of it may be wider.
                let declared = known.declared?;
                let is_short =
                    matches!(declared, ValueType::Int16 { .. } | ValueType::Int32 { .. });
                Some(if is_short {
                    ColumnType::Int8.value_type()
                } else {
                    declared
                })
            }),
        }
    }

    /// What is known of what `function` gives, or of each where it gives several.
    pub(super) fn look_of(self, function: &sql::Function, shown: Shown) -> Look {
        let known = self.known_given_by(function);
        Look {
            shown,
            value_type: known.width.or(known.declared),
        }
    }

    /// How SQL shows what `sql` gives.
    pub(crate) fn shown(self, sql: &sql::Expr) -> Shown {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "what is computed is shown as it is"
        )]
        match &sql.kind {
            sql::ExprKind::Paren(inner) => self.shown(inner),
            sql::ExprKind::Cast(_, sql::Type::Object(registry)) => Shown::Object(*registry),
            sql::ExprKind::Row(_) | sql::ExprKind::Tuple(_) => Shown::Row,
            sql::ExprKind::Column { table, column } => match self.part(table.as_ref(), column) {
                Some((owner, field)) => owner.shown(&field),
                None => match self.owner(table.as_ref(), column) {
                    Ok(owner) if owner.may_have(column) => owner.shown(column),
                    Ok(_) | Err(_) if self.is_row(sql) => Shown::Row,
                    Ok(_) | Err(_) => Shown::Plain,
                },
            },
            sql::ExprKind::Case {
                whens, otherwise, ..
            } => {
                let results = whens.iter().map(|when| &when.result);
                self.shown_of_any(results.chain(otherwise.as_deref()))
            }
            sql::ExprKind::Element(array, _) => self.shown(array).of_each(),
            sql::ExprKind::Array(entries) => self.shown_of_any(entries.iter()).of_all(Shown::Plain),
            sql::ExprKind::Rows(query) => self.look_in(query).shown.of_all(Shown::Plain),
            sql::ExprKind::Function(function) => self.shown_of(function),
            sql::ExprKind::Over(over) => match Ranked::named(&over.function.name) {
                Some(ranked) => self.shown_of_any(ranked.among(&over.function.args)),
                None => self.shown_of(&over.function),
            },
            sql::ExprKind::Subquery(query) => self.look_in(query).shown,
            _ => Shown::Plain,
        }
    }

    /// How SQL shows what `function` gives.
    pub(super) fn shown_of(self, function: &sql::Function) -> Shown {
        match (function.name.as_str(), function.args.first()) {
            ("to_regclass", _) => Shown::Object(Registry::Class),
            ("to_regtype", _) => Shown::Object(Registry::Type),
            ("to_regproc", _) => Shown::Object(Registry::Function),
            ("to_regprocedure", _) => Shown::Object(Registry::Procedure),
            ("coalesce", _) => self.shown_of_any(function.args.iter().filter_map(value)),
            ("array_agg", Some(sql::Argument::Value(each))) => self.shown(each).of_all(NAMES),
            ("unnest", Some(sql::Argument::Value(array))) => self.shown(array).of_each(),
            _ => Shown::Plain,
        }
    }

    /// How SQL shows what is one of `all`, where one of them is a row or an array of rows.
    pub(super) fn shown_of_rows<'a>(self, all: impl Iterator<Item = &'a sql::Expr>) -> Shown {
        let mut all = all.map(|one| self.shown(one));
        all.find(|shown| shown.is_of_rows()).unwrap_or(Shown::Plain)
    }

    /// How SQL shows what is one of `all`: as the first, where that is another value; or else by
    /// the type that all but literals are of.
    fn shown_of_any<'a>(self, all: impl Iterator<Item = &'a sql::Expr>) -> Shown {
        let mut all = all.filter(|one| !matches!(one.kind, sql::ExprKind::Literal(_)));
        let first = all.next().map_or(Shown::Plain, |one| self.shown(one));
        let is_so = matches!(first, Shown::Object(_)) || all.all(|one| self.shown(one) == first);
        if is_so { first } else { Shown::Plain }
    }

    /// `sql` for a document to be made of: the name of the object that it is, or the object of the
    /// columns of the row that it is.
    pub(super) fn named(self, sql: &sql::Expr) -> Result<Expr, SqlError> {
        let shown = self.shown(sql);
        if shown.is_of_rows() {
            return self.documented(sql);
        }
        let value = self.expr(sql)?;
        Ok(match shown {
            Shown::Object(_) => shown.of(value),
            Shown::Plain | Shown::Row | Shown::Rows | Shown::Own(_) => value,
        })
    }

    /// Whether `sql` is an array whose places are counted from 0, which a cast leaves so.
    pub(super) fn is_vector(self, sql: &sql::Expr) -> bool {
        if let sql::ExprKind::Paren(inner)
        | sql::ExprKind::Cast(inner, sql::Type::Value(ValueType::List { .. })) = &sql.kind
        {
            return self.is_vector(inner);
        }
        matches!(
            self.shown(sql),
            Shown::Own(ColumnType::Int2Vector | ColumnType::ObjectVector)
        )
    }

    /// `inner` as a `target`.
    pub(super) fn cast(
        self,
        inner: &sql::Expr,
        target: &sql::Type,
        at: Location,
    ) -> Result<ExprKind, SqlError> {
        match target {
            sql::Type::Value(target) => {
                let shown = self.shown(inner);
                let mut value = self.expr(inner)?;
                if self.is_added_to(inner, &value, target) {
                    self.add_as(inner, &mut value, target);
                    return Ok(value.kind);
                }
                if shown.is_changed() && matches!(target, ValueType::String { .. }) {
                    return Ok(shown.of(value).kind);
                }
                let value = if is_string_vt(target) && !is_stated(inner) {
                    self.written(inner, value)
                } else {
                    value
                };
                if matches!(target, ValueType::String { .. }) && is_written(&value) {
                    return Ok(value.kind);
                }
                let is_number = |sql| self.width(sql).is_some();
                if matches!(target, ValueType::Bool { .. }) && is_number(inner) {
                    let none = Expr::new(ExprKind::Literal(Value::Int64(0)));
                    return Ok(compare(value, CmpOp::Ne, none).kind);
                }
                if *target == ValueType::Duration && is_clock(&self.known(inner)) {
                    return Ok(since_midnight(value).kind);
                }
                let is_time = matches!(target, ValueType::Time | ValueType::LocalTime { .. });
                if is_time && is_interval(&self.known(inner)) {
                    return Ok(after_midnight(value).kind);
                }
                let is_counted = matches!(target, ValueType::Int32 { .. });
                let value = if is_counted && self.known(inner).is_truth() {
                    counted(value)
                } else if is_of_integers(target) && self.may_have_fraction(inner) {
                    nearest(value)
                } else {
                    value
                };
                Ok(literal::cast(value, self.as_deep(inner, target)).kind)
            }
            sql::Type::Domain(of) => self.of_domain(inner, of, at),
            sql::Type::Object(registry) => {
                let is_object = self.type_of(inner) == Some(ColumnType::Object.value_type());
                let value = self.expr(inner)?;
                if is_object {
                    return Ok(value.kind);
                }
                Ok(object(value, *registry).kind)
            }
            sql::Type::Objects(registry) => {
                let value = literal::said(self.expr(inner)?, &texts());
                let names = if let ExprKind::ListLiteral(names) = value.kind {
                    names
                } else if let ExprKind::Literal(Value::List(names)) = value.kind {
                    let names = names.into_iter().map(ExprKind::Literal);
                    names.map(Expr::new).collect()
                } else {
                    return Err(SqlError::unsupported(Construct::Expression, at));
                };
                let names = names.into_iter().map(|name| object(name, *registry));
                Ok(ExprKind::ListLiteral(names.collect()))
            }
        }
    }

    /// `value`, which is `sql`, as the text that SQL has of it. GQL's `CAST` gives the same of an
    /// integer and of what is a text already.
    pub(super) fn written(self, sql: &sql::Expr, value: Expr) -> Expr {
        let declared = self.type_of(sql);
        let is_same = matches!(
            value.kind,
            ExprKind::Literal(Value::Text(_) | Value::Null) | ExprKind::Parameter(_)
        ) || self.is_text(sql)
            || declared.is_some_and(|declared| {
                is_integer_vt(&declared)
                    || matches!(
                        declared,
                        ValueType::Bool { .. }
                            | ValueType::Date
                            | ValueType::Uuid
                            | ValueType::Json
                    )
            });
        if is_same {
            return value;
        }
        let digits = self.digits(sql).filter(|digits| *digits > 0);
        let digits = digits.map(|digits| Expr::new(ExprKind::Literal(Value::Int64(digits))));
        let mut arguments = vec![value];
        arguments.extend(digits);
        Expr::new(call(PostgresFunction::Written.name(), arguments))
    }

    /// How many digits after the point `sql` is shown with, if it is a decimal, or an array of
    /// such, that says so.
    pub(super) fn digits(self, sql: &sql::Expr) -> Option<i64> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "what else is computed has as many as it takes"
        )]
        match &sql.kind {
            sql::ExprKind::Paren(inner) | sql::ExprKind::Unary(_, inner) => self.digits(inner),
            sql::ExprKind::Literal(Value::Int64(_)) => Some(0),
            sql::ExprKind::Literal(Value::Decimal(number)) => Some(i64::from(number.scale())),
            sql::ExprKind::Binary(left, sql::Operator::Arithmetic(op), right) => {
                let (left, right) = self.digits(left).zip(self.digits(right))?;
                match op {
                    BinaryOp::Add | BinaryOp::Sub => Some(left.max(right)),
                    BinaryOp::Mul => left.checked_add(right),
                    BinaryOp::Div => None,
                }
            }
            sql::ExprKind::Function(function) => self.digits_of(function),
            sql::ExprKind::Over(over) => match Ranked::named(&over.function.name) {
                Some(ranked) => self.digits(ranked.among(&over.function.args).next()?),
                None => self.digits_of(&over.function),
            },
            sql::ExprKind::Column { .. } | sql::ExprKind::Cast(..) => {
                declared_digits(&self.type_of(sql)?)
            }
            sql::ExprKind::Array(entries) => {
                let mut entries = entries.iter().map(|entry| self.digits(entry));
                let first = entries.next()??;
                entries.all(|entry| entry == Some(first)).then_some(first)
            }
            _ => None,
        }
    }

    /// The same of what `function` gives.
    fn digits_of(self, function: &sql::Function) -> Option<i64> {
        let mut arguments = function.args.iter().filter_map(value);
        match function.name.as_str() {
            "round" | "trunc" => match arguments.nth(1).map(|places| &places.kind) {
                Some(sql::ExprKind::Literal(Value::Int64(places))) => Some(*places),
                _ => None,
            },
            "sum" | "min" | "max" | "abs" | "coalesce" | "nullif" => self.digits(arguments.next()?),
            _ => None,
        }
    }

    /// Whether `sql` may be a number that is not an integer, or an array of them.
    fn may_have_fraction(self, sql: &sql::Expr) -> bool {
        let known = self.known(sql);
        let is_other = |declared: &ValueType| {
            is_of_integers(declared)
                || is_string_vt(declared)
                || matches!(declared, ValueType::Bool { .. } | ValueType::Bytes { .. })
        };
        known.width.is_none() && !known.declared.as_ref().is_some_and(is_other) && !is_stated(sql)
    }

    /// Whether `sql`, which `value` is, is an array of the type `target` with more after it.
    fn is_added_to(self, mut sql: &sql::Expr, mut value: &Expr, target: &ValueType) -> bool {
        while let (Some([first, _]), Some(array)) = (added(sql), lengthened(value)) {
            (sql, value) = (first, array);
            if matches!(sql.bare().kind, sql::ExprKind::Column { .. }) {
                return self.type_of(sql).as_ref() == Some(target);
            }
        }
        false
    }

    /// Has all be of the type `target` that is added to an array of it in `value`, which is `sql`:
    /// what is in that already is, however long it is.
    fn add_as(self, mut sql: &sql::Expr, mut value: &mut Expr, target: &ValueType) {
        while let Some([first, more]) = added(sql)
            && let ExprKind::FunctionCall { name, args, .. } = &mut value.kind
            && let [array, added] = args.as_mut_slice()
        {
            let is_entry = is_called(name, PostgresFunction::Appended);
            let target = match entry(target).filter(|_| is_entry) {
                Some(entry) => entry,
                None => self.as_deep(more, target),
            };
            let none = Expr::new(ExprKind::Literal(Value::Null));
            *added = literal::cast(std::mem::replace(added, none), target);
            (sql, value) = (first, array);
        }
    }

    /// `value` as one of the type of `other`, if that is known, which is there in any case.
    pub(super) fn alike(
        self,
        value: &sql::Expr,
        other: &sql::Expr,
        at: Location,
    ) -> Result<ExprKind, SqlError> {
        let _there = self.expr(other)?;
        match self.type_of(other) {
            Some(target) => self.cast(value, &sql::Type::Value(target), at),
            None => Ok(self.expr(value)?.kind),
        }
    }

    /// The type of what a cast to `target` gives.
    pub(super) fn cast_type(target: &sql::Type) -> ValueType {
        match target {
            sql::Type::Value(target) => target.clone(),
            sql::Type::Domain(of) => of.domain().value_type().clone(),
            sql::Type::Object(_) => ColumnType::Object.value_type(),
            sql::Type::Objects(_) => ColumnType::Objects.value_type(),
        }
    }

    /// `value`, which is compared with what is shown as `shown`: the object of that kind which it
    /// names, where it is a text.
    pub(super) fn beside_shown(value: Expr, shown: Shown) -> Expr {
        match (&value.kind, shown) {
            (ExprKind::Literal(Value::Text(_)), Shown::Object(registry)) => object(value, registry),
            _ => value,
        }
    }
}

/// How many digits after the point a value that is `declared` has, or each entry of an array.
fn declared_digits(declared: &ValueType) -> Option<i64> {
    #[expect(clippy::wildcard_enum_match_arm, reason = "nothing else has any")]
    match declared {
        ValueType::NotNull(inner) => declared_digits(inner),
        ValueType::List { element_type, .. } => declared_digits(element_type),
        ValueType::Decimal { scale, .. } => i64::try_from((*scale)?).ok(),
        declared => is_integer_vt(declared).then_some(0),
    }
}

/// Whether what is `declared` is an integer, or an array of them.
pub(super) fn is_of_integers(declared: &ValueType) -> bool {
    if let ValueType::NotNull(inner)
    | ValueType::List {
        element_type: inner,
        ..
    } = declared
    {
        return is_of_integers(inner);
    }
    is_integer_vt(declared)
}

/// `value`, which becomes an integer: the nearest one, where GQL would drop its fraction.
pub(super) fn nearest(value: Expr) -> Expr {
    let is_as_it_is = matches!(
        &value.kind,
        ExprKind::Literal(
            Value::Null | Value::Text(_) | Value::Bool(_) | Value::Int64(_) | Value::List(_)
        ) | ExprKind::Parameter(_)
    );
    if is_as_it_is {
        return value;
    }
    Expr::new(call(PostgresFunction::Nearest.name(), vec![value]))
}

/// 1 for what is true and 0 for what is false, which GQL casts to no number.
fn counted(truth: Expr) -> Expr {
    let literal = |value| Expr::new(ExprKind::Literal(value));
    let when = |truth, number| WhenClause {
        span: Span::DUMMY,
        condition: literal(Value::Bool(truth)),
        result: literal(Value::Int64(number)),
    };
    Expr::new(ExprKind::CaseSimple {
        operand: Box::new(truth),
        when_clauses: vec![when(true, 1), when(false, 0)],
        else_clause: None,
    })
}

/// Whether `sql` is a value of a type that one of its arguments spells, which a cast only repeats.
fn is_stated(sql: &sql::Expr) -> bool {
    let sql::ExprKind::Function(function) = &sql.kind else {
        return false;
    };
    let function = JsonFunction::named(&function.name);
    function.is_some_and(|function| function.result() == JsonResult::Stated)
}

/// Whether `value` is a text that [`Scope::written`] made.
pub(super) fn is_written(value: &Expr) -> bool {
    matches!(
        &value.kind,
        ExprKind::FunctionCall { name, .. }
            if matches!(name.parts.as_slice(), [name] if name == PostgresFunction::Written.name())
    )
}

/// The `oid` of the object of the kind of `registry` that `name` names.
pub(super) fn object(name: Expr, registry: Registry) -> Expr {
    let function = match registry {
        Registry::Class => CatalogFunction::ClassNamed,
        Registry::Type => CatalogFunction::TypeNamed,
        Registry::Namespace => CatalogFunction::NamespaceNamed,
        Registry::Function => CatalogFunction::FunctionNamed,
        Registry::Procedure => CatalogFunction::SignatureNamed,
    };
    Expr::new(call(function.name(), vec![name]))
}

/// What gives the name of an object of the kind of `registry`.
const fn outward(registry: Registry) -> CatalogFunction {
    match registry {
        Registry::Class => CatalogFunction::ClassName,
        Registry::Type => CatalogFunction::TypeName,
        Registry::Namespace => CatalogFunction::NamespaceName,
        Registry::Function => CatalogFunction::FunctionName,
        Registry::Procedure => CatalogFunction::SignatureName,
    }
}
