//! `INSERT … ON CONFLICT`: rows that may be there already.
//!
//! All rows are of one GQL `INSERT … ON CONFLICT`, so that none sees what another does: several of
//! `VALUES` are first bound with a `FOR` over records. What a row would have added is the table
//! `excluded` to `DO UPDATE`. A default that is drawn for each row, such as the next number of a
//! sequence, is drawn before the `INSERT` where that reads it, and the row gets the same.
//!
//! Where triggers see a row before it is inserted, whether it is there already goes by what they
//! make of it, and so does `excluded`: the host is called for that before all else, by
//! [`BEFORE_INSERT`], and the `INSERT` is of what it gave.
//!
//! A subquery in `DO UPDATE` is asked before the `INSERT`, as those of an `UPDATE` are, for which
//! the row that is there already is found by its key first.

use leaph_gql::Value;
use leaph_gql::ast::{
    CallProcedureStatement, CmpOp, ConflictAction, ConflictKey, Expr, ExprKind, InsertConflict,
    ObjectName, Overriding, PropertySetting, SetItem, SimpleQueryStatement, ValueType, YieldItem,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::types::is_string_vt;
use leaph_gql::type_check::{Arbiter, PropertySchema};
use leaph_gql_planner::Given;

use super::ddl::Own;
use super::expr::{Scope, compare, nullable};
use super::fresh::Fresh;
use super::returning::Fate;
use super::subquery::Subqueries;
use super::table::{Presence, Table, Written};
use super::window::reads;
use super::{Nest, dml, returning, variable};
use crate::error::{Construct, Position, SqlError};
use crate::literal;
use crate::schema::{BEFORE_INSERT, BEFORE_INSERT_ROW};
use crate::syntax::ast as sql;

/// The variable that several rows are bound to.
const ROW: &str = "__row";

/// The variable that what triggers made of a row is bound to.
const MADE: &str = "__made";

/// The variable that the row which is there already is bound to, where a subquery or `RETURNING old.…`
/// reads it.
const THERE: &str = "__there";

/// What becomes of the rows of `table` that an `INSERT` with this `conflict` returns.
pub(super) fn fate(table: &Table, conflict: Option<&sql::OnConflict>) -> Fate {
    match conflict.map(|conflict| &conflict.action) {
        Some(sql::ConflictAction::Update { .. }) => {
            let mut there = table.bound_to(THERE.to_owned());
            there.may_be_missing();
            Fate::Met(Box::new(there))
        }
        Some(sql::ConflictAction::Nothing) | None => Fate::Added,
    }
}

/// The statements that add `rows`, the values of `columns` of `table`, as `conflict` says.
/// `was` is to read the row that is there before, if there is one.
pub(super) fn upsert(
    table: Table,
    (conflict, overriding, was): (&sql::OnConflict, Overriding, Option<SimpleQueryStatement>),
    (columns, rows): (&[Written], Vec<dml::Given>),
    nest: Nest<'_>,
) -> Result<Vec<SimpleQueryStatement>, SqlError> {
    let schema = nest.schema;
    let refused = || SqlError::unsupported(Construct::Clause, conflict.at);
    let Some(label) = table.vertex_label() else {
        return Err(refused());
    };
    if overriding == Overriding::User {
        // It would be looked for by a value that it is not to have.
        return Err(refused());
    }
    let names = columns.iter().map(own_name).collect::<Option<Vec<_>>>();
    let names = names.ok_or_else(refused)?;
    let key = conflict.key.as_ref();
    let key = key.map(|key| Key::of(&table, label, key, schema));
    let key = key.transpose()?;
    let (bound, given) = one_row(&table, &names, rows).ok_or_else(refused)?;
    let name = label;
    let label = std::slice::from_ref(label);
    let (fresh, defaults) = Fresh::apart(schema.node_property_defaults(label));
    let new = New {
        given,
        fresh,
        overriding,
    };
    let seen = new.seen((&table, name), &defaults, schema);
    let (reacting, new) = seen.ok_or_else(refused)?;
    let New {
        given,
        fresh,
        overriding,
    } = new;
    let all = with_defaults(&given, defaults);
    let all = Given::new(schema, label, all);
    let excluded = excluded(&table, all.values(), unfilled(schema, name));
    let tables = [table, excluded];
    let mut asked = Vec::new();
    let (action, set) = match &conflict.action {
        sql::ConflictAction::Nothing => (ConflictAction::Nothing, Vec::new()),
        sql::ConflictAction::Update {
            assignments,
            filter,
        } => {
            let key = key.as_ref().ok_or_else(refused)?;
            let update = |tables: &[Table; 2], asking: &Subqueries<'_>| {
                let scope = Scope::nested(tables, nest.outer).lowering(asking);
                let [table, _] = tables;
                let set = dml::assigned(table, assignments, scope, schema)?;
                let filter = filter.as_ref();
                let filter = filter.map(|filter| scope.truth(filter, Position::Where));
                let filter = filter.transpose()?;
                Ok::<_, SqlError>((ConflictAction::Update { filter }, set))
            };
            let asking = Subqueries::new(nest);
            let own = update(&tables, &asking)?;
            if asking.is_empty() && was.is_none() {
                own
            } else {
                let [table, excluded] = &tables;
                let there = table.bound_to(THERE.to_owned());
                asked = there.clone().into_match(
                    Some(key.is_met(&given, &all).ok_or_else(refused)?),
                    Presence::Optional,
                );
                let asking = Subqueries::new(nest);
                let update = update(&[there, excluded.clone()], &asking)?;
                asked.extend(asking.into_calls());
                asked.extend(was);
                update
            }
        }
    };
    let [table, _] = tables;
    let condition = match &action {
        ConflictAction::Update { filter } => filter.as_ref(),
        ConflictAction::Nothing => None,
    };
    let read = set.iter().map(|(_, value)| value).chain(condition);
    // One of what is asked before may read it as well.
    let is_read = |variable: &str| {
        let is_it = |name: &str| name == variable;
        !asked.is_empty() || read.clone().any(|value| reads(value, &is_it))
    };
    let (fresh, overriding) =
        Fresh::read(fresh, &given, overriding, is_read).ok_or_else(refused)?;
    let draws: Vec<_> = fresh.iter().map(Fresh::call).collect();
    let values = given.into_iter().chain(fresh.into_iter().map(Fresh::given));
    let properties = values.map(|(name, value)| PropertySetting {
        span: Span::DUMMY,
        name,
        value,
    });
    let set = settings(&table, set);
    let conflict = InsertConflict {
        key: key.map(Key::into_gql),
        action,
        overriding,
    };
    let insert = table.into_upsert(properties.collect(), conflict, set)?;
    let first = bound.into_iter().chain(reacting);
    let first = first.chain(draws).chain(asked);
    Ok(first.chain([insert]).collect())
}

/// Nothing, if `conflict` may be left out of an `INSERT` of rows of `table`, whose columns are
/// never unique, so that no row is there already.
pub(super) fn never(table: &Table, conflict: &sql::OnConflict) -> Result<(), SqlError> {
    let Some(key) = &conflict.key else {
        return match conflict.action {
            sql::ConflictAction::Nothing => Ok(()),
            sql::ConflictAction::Update { .. } => {
                Err(SqlError::unsupported(Construct::Clause, conflict.at))
            }
        };
    };
    Err(match key {
        sql::ConflictKey::Keys(keys, _) => {
            for key in keys {
                if let sql::IndexKeyDef::Column(name) = key {
                    let _known = table.written(name)?;
                }
            }
            not_unique(table, keys)
        }
        sql::ConflictKey::Constraint(name) => no_constraint(table, name),
    })
}

fn not_unique(table: &Table, keys: &[sql::IndexKeyDef]) -> SqlError {
    let keys = keys.iter().map(|key| match key {
        sql::IndexKeyDef::Column(name) => name.written.clone(),
        sql::IndexKeyDef::Computed(formula) => formula.written.clone(),
    });
    SqlError::NotUnique {
        table: table.name().to_owned(),
        columns: keys.collect(),
    }
}

fn no_constraint(table: &Table, name: &sql::Name) -> SqlError {
    SqlError::NoConstraint {
        table: table.name().to_owned(),
        name: name.written.clone(),
    }
}

/// What tells apart the rows that an `ON CONFLICT` goes by.
enum Key {
    /// All rows, by these columns.
    Columns(Vec<String>),
    /// Those that this says, by what it says.
    Arbiter(Arbiter),
}

impl Key {
    /// The one of `table`, whose rows are the vertices with `label`, that `stated` asks for.
    fn of(
        table: &Table,
        label: &str,
        stated: &sql::ConflictKey,
        schema: &dyn PropertySchema,
    ) -> Result<Self, SqlError> {
        let (keys, among) = match stated {
            sql::ConflictKey::Keys(keys, among) => (keys, among),
            sql::ConflictKey::Constraint(name) => {
                if let Some(columns) = schema.node_constraint(label, &name.folded) {
                    return Ok(Self::Columns(columns));
                }
                let mut arbiters = schema.node_arbiters(label).into_iter();
                let arbiter = arbiters.find(|arbiter| arbiter.name == name.folded);
                let arbiter = arbiter.ok_or_else(|| no_constraint(table, name));
                return arbiter.map(Self::Arbiter);
            }
        };
        let own = Own::of(label, schema);
        let parts = keys.iter().map(|key| match key {
            sql::IndexKeyDef::Column(name) => Ok(variable(table.property(name)?)),
            sql::IndexKeyDef::Computed(formula) => Ok(own
                .formula(formula, (Position::IndexKey, formula.value.at))?
                .value),
        });
        let parts = parts.collect::<Result<Vec<_>, SqlError>>()?;
        let columns = parts.iter().map(|part| {
            let ExprKind::Variable(column) = &part.kind else {
                return None;
            };
            Some(column.clone())
        });
        let columns = columns.collect::<Option<Vec<_>>>();
        if let Some(key) = columns.and_then(|columns| schema.node_unique_key(label, &columns)) {
            return Ok(Self::Columns(key));
        }
        let among = among.as_ref();
        let among =
            among.map(|among| own.formula(among, (Position::IndexPredicate, among.value.at)));
        let among = among.transpose()?.map(|among| among.value);
        let arbiter = schema.node_arbiter(label, &parts, among.as_ref());
        let arbiter = arbiter.ok_or_else(|| not_unique(table, keys));
        arbiter.map(Self::Arbiter)
    }

    /// Whether a row bound to [`THERE`] is the one that this does not tell from a new one, of which
    /// the statement gives the values `given` and all are `all`; `None` if one that is needed is
    /// left to its default.
    fn is_met(&self, given: &[(String, Expr)], all: &Given) -> Option<Expr> {
        let key = match self {
            Self::Columns(key) => key,
            Self::Arbiter(arbiter) => return all.conflicts(arbiter, THERE),
        };
        let same = key.iter().map(|column| {
            let is_known = given.iter().any(|(name, _)| name == column) || all.is_computed(column);
            let value = all.value(column).filter(|_| is_known)?;
            let own = Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(variable(THERE.to_owned())),
                property: column.clone(),
            });
            Some(compare(own, CmpOp::Eq, value.clone()))
        });
        let same = same.collect::<Option<Vec<_>>>()?.into_iter();
        same.reduce(|all, next| Expr::new(ExprKind::And(Box::new(all), Box::new(next))))
    }

    /// As GQL states it.
    fn into_gql(self) -> ConflictKey {
        match self {
            Self::Columns(columns) => ConflictKey::Properties(columns),
            Self::Arbiter(arbiter) => ConflictKey::Constraint(arbiter.name),
        }
    }
}

/// The value that each of `names` has in any of `rows`, and the statement that binds the rows if
/// they are several; a name that is left to its default has none. `None` if some of the rows leave
/// it to that and others do not.
fn one_row(
    table: &Table,
    names: &[String],
    rows: Vec<dml::Given>,
) -> Option<(Option<SimpleQueryStatement>, Vec<(String, Expr)>)> {
    let stored = |row: dml::Given| {
        let values = names.iter().zip(row);
        let values = values.filter_map(|(name, value)| Some((name, table.stored(name, value?))));
        let values = values.map(|(name, value)| {
            let value = spelt(value, table.type_of_property(name));
            (name.clone(), value)
        });
        values.collect::<Vec<_>>()
    };
    let mut rows: Vec<_> = rows.into_iter().map(stored).collect();
    if rows.len() <= 1 {
        return Some((None, rows.pop().unwrap_or_default()));
    }
    let named = |row: &[(String, Expr)]| row.iter().map(|(name, _)| name.clone()).collect();
    let first: Vec<String> = named(rows.first()?);
    if rows.iter().any(|row| {
        let names: Vec<String> = named(row);
        names != first
    }) {
        return None;
    }
    let entry = |row: Vec<(String, Expr)>| {
        let fields = row.into_iter().map(|(name, value)| {
            let value = typed(value, table.type_of_property(&name));
            (name, value)
        });
        Expr::new(ExprKind::RecordLiteral(fields.collect()))
    };
    let bound = returning::each(ROW.to_owned(), rows.into_iter().map(entry).collect());
    let reads = first.into_iter().map(|name| {
        let read = ExprKind::PropertyAccess {
            expr: Box::new(variable(ROW.to_owned())),
            property: name.clone(),
        };
        (name, Expr::new(read))
    });
    Some((Some(bound), reads.collect()))
}

/// The name of `column`, if it was declared.
fn own_name(column: &Written) -> Option<String> {
    match column {
        Written::Property(name) => Some(name.clone()),
        Written::Id | Written::Src | Written::Dst => None,
    }
}

/// What sets the columns of a row of `table` that `set` has to what it says of them.
fn settings(table: &Table, set: Vec<(String, Expr)>) -> Vec<SetItem> {
    let set = set.into_iter().map(|(property, value)| SetItem::Property {
        span: Span::DUMMY,
        variable: table.variable().to_owned(),
        property,
        value,
    });
    set.collect()
}

/// The columns of the vertices with `label` that are NULL where nothing is said of them.
fn unfilled(schema: &dyn PropertySchema, label: &str) -> Vec<(String, Expr)> {
    let nothing = |name| (name, Expr::new(ExprKind::Literal(Value::Null)));
    let unfilled = schema.node_unfilled_properties(label).into_iter();
    unfilled.map(nothing).collect()
}

/// What a row to insert says.
struct New {
    /// Of its columns.
    given: Vec<(String, Expr)>,
    /// Of the others, what is drawn.
    fresh: Vec<Fresh>,
    overriding: Overriding,
}

impl New {
    /// It, a row of `table`, the vertices with `label`, as the triggers have it that there are of
    /// those, and the statements that ask that: none where there is no trigger. `defaults` are
    /// those of its columns that are not drawn. `None` as for [`Self::reacted`].
    fn seen(
        self,
        (table, label): (&Table, &str),
        defaults: &[(String, Expr)],
        schema: &dyn PropertySchema,
    ) -> Option<(Vec<SimpleQueryStatement>, Self)> {
        if !schema.node_reacts_to_insert(label) {
            return Some((Vec::new(), self));
        }
        let steady = schema.node_steady_defaults(&[label.to_owned()]);
        let unsaid = defaults.iter().cloned().chain(steady);
        let unsaid = unsaid.chain(unfilled(schema, label)).collect();
        self.reacted((table, label), unsaid)
    }

    /// The statements that ask what triggers make of it, a row of `table`, the vertices with
    /// `label`, that has `unsaid` where it says nothing, and what the row says then: all that they
    /// saw. `None` if it says itself what may have to be drawn.
    fn reacted(
        self,
        (table, label): (&Table, &str),
        unsaid: Vec<(String, Expr)>,
    ) -> Option<(Vec<SimpleQueryStatement>, Self)> {
        let (fresh, overriding) = Fresh::read(self.fresh, &self.given, self.overriding, |_| true)?;
        let values = with_defaults(&self.given, unsaid).into_iter();
        let values = values.map(|(name, value)| {
            let declared = table.type_of_property(&name);
            let value = typed(spelt(value, declared), declared);
            (name, value)
        });
        let values: Vec<_> = values.collect();
        let of_made = |(name, _): &(String, Expr)| {
            let read = ExprKind::PropertyAccess {
                expr: Box::new(variable(MADE.to_owned())),
                property: name.clone(),
            };
            (name.clone(), Expr::new(read))
        };
        let given = values.iter().map(of_made).collect();
        let label = Expr::new(ExprKind::Literal(Value::Text(label.to_owned())));
        let call = SimpleQueryStatement::CallProcedure(CallProcedureStatement {
            span: Span::DUMMY,
            optional: false,
            name: ObjectName::simple(BEFORE_INSERT),
            args: vec![label, Expr::new(ExprKind::RecordLiteral(values))],
            yield_items: Some(vec![YieldItem {
                span: Span::DUMMY,
                name: BEFORE_INSERT_ROW.to_owned(),
                alias: Some(MADE.to_owned()),
            }]),
        });
        let draws = fresh.iter().map(Fresh::call);
        let made = Self {
            given,
            fresh: Vec::new(),
            overriding,
        };
        Some((draws.chain([call]).collect(), made))
    }
}

/// The row that would have been added to `table`, which has `values` and is NULL where it is
/// `unfilled`.
fn excluded(table: &Table, values: &[(String, Expr)], unfilled: Vec<(String, Expr)>) -> Table {
    let values = with_defaults(values, unfilled).into_iter();
    let values = values.map(|(name, value)| {
        let value = spelt(value, table.type_of_property(&name));
        (name, value)
    });
    table.bound("excluded".to_owned(), values.collect())
}

/// `value`, or what it says as the type `declared` of the column it is for if it is a quoted literal
/// yet: whoever keeps it reads it, but not what looks for it or reads it before.
fn spelt(value: Expr, declared: Option<&ValueType>) -> Expr {
    match declared.map(nullable).filter(|held| !is_string_vt(held)) {
        Some(declared) if matches!(value.kind, ExprKind::Literal(Value::Text(_))) => {
            literal::told(value, declared)
        }
        Some(_) | None => value,
    }
}

/// `value` with the type `declared` of the column it is for, if nothing else tells that a
/// parameter has it.
fn typed(value: Expr, declared: Option<&ValueType>) -> Expr {
    let Some(target) = declared.filter(|_| matches!(value.kind, ExprKind::Parameter(_))) else {
        return value;
    };
    let target = if let ValueType::NotNull(inner) = target {
        inner.as_ref()
    } else {
        target
    };
    Expr::new(ExprKind::Cast {
        expr: Box::new(value),
        target: target.clone(),
    })
}

/// `given`, and the `defaults` of the columns that it says nothing of.
fn with_defaults(given: &[(String, Expr)], defaults: Vec<(String, Expr)>) -> Vec<(String, Expr)> {
    let is_left = |(name, _): &(String, Expr)| !given.iter().any(|(taken, _)| taken == name);
    let left = defaults.into_iter().filter(is_left);
    given.iter().cloned().chain(left).collect()
}
