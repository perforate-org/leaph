//! What a trigger makes of a row before it is written, as one expression of its columns.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType, WhenClause};
use leaph_gql::token::Span;
use leaph_gql_planner::collect_expr_variables;

use leaph_gql::type_check::PropertySchema;

use super::ddl::fit_kept;
use super::expr::Scope;
use super::shown::Look;
use super::staged::series;
use super::table::{Column, Presence, Table};
use super::variable;
use crate::error::{Construct, Mistrigger, Position, Sought, SqlError, Unreadable};
use crate::schema::{CreateTrigger, Does, Firing, Level, Reaction, Timing, TriggerEvent, Version};
use crate::syntax::ast as sql;
use crate::views::Placed;

/// The row `version` of a table with these `columns`, when `event` is done to it, if that is so for
/// each row.
fn row(
    version: Version,
    columns: &[(String, ValueType)],
    (level, event): (Level, TriggerEvent),
) -> Table {
    let is_there = level == Level::Row && event.has(version);
    let columns = columns.iter().map(|(name, value_type)| {
        let read = if is_there {
            variable(Reaction::variable(version, name))
        } else {
            Expr::new(ExprKind::Literal(Value::Null))
        };
        Column {
            name: name.clone(),
            read,
            look: Look {
                value_type: Some(value_type.clone()),
                ..Look::PLAIN
            },
        }
    });
    let table = Table::of_columns(version.name().to_owned(), columns.collect());
    table.listed(if is_there {
        Presence::Required
    } else {
        Presence::Optional
    })
}

/// `then` where `holds` does, and `otherwise` elsewhere.
pub(super) fn either(holds: Expr, then: Expr, otherwise: Expr) -> Expr {
    if let ExprKind::Literal(Value::Bool(holds)) = holds.kind {
        return if holds { then } else { otherwise };
    }
    Expr::new(ExprKind::CaseSearched {
        when_clauses: vec![WhenClause {
            span: Span::DUMMY,
            condition: holds,
            result: then,
        }],
        else_clause: Some(Box::new(otherwise)),
    })
}

/// Whether `expr` reads the row `version`.
fn reads(expr: &sql::Expr, version: Version) -> bool {
    #[expect(clippy::wildcard_enum_match_arm, reason = "nothing else names a row")]
    match &expr.kind {
        sql::ExprKind::Column {
            table: Some(table), ..
        }
        | sql::ExprKind::Row(table) => table.table == version.name(),
        sql::ExprKind::Column {
            table: None,
            column,
        } => column.folded == version.name(),
        _ => false,
    }
}

/// `why`, which is told of the row that a name was sought in if that is one of a trigger's.
fn of_record(why: SqlError) -> SqlError {
    let SqlError::UnknownColumn {
        table: Some(table),
        column,
        at: Some(at),
        ..
    } = &why
    else {
        return why;
    };
    let mut versions = Version::ALL.into_iter();
    let Some(record) = versions.find(|version| version.name() == table) else {
        return why;
    };
    let field = column.clone();
    let why = Mistrigger::NoField { record, field };
    SqlError::Trigger { at: *at, why }
}

/// The condition `when` of a row that `scope` has, to which `event` is done.
fn condition(
    when: &sql::FormulaDef,
    (level, event): (Level, TriggerEvent),
    scope: Scope<'_>,
) -> Result<Expr, SqlError> {
    let value = &when.value;
    if level == Level::Statement
        && let Some(found) = value.find(&|one| Version::ALL.iter().any(|row| reads(one, *row)))
    {
        let why = Mistrigger::AbsentAtAll;
        return Err(SqlError::Trigger { at: found.at, why });
    }
    let mut absent = Version::ALL.into_iter().filter(|one| !event.has(*one));
    let read = absent.find_map(|record| Some((record, value.find(&|one| reads(one, record))?)));
    if let Some((record, found)) = read {
        let why = Mistrigger::Absent { event, record };
        return Err(SqlError::Trigger { at: found.at, why });
    }
    scope.fit_rows(value, Position::TriggerWhen)?;
    fit_kept(value, (Unreadable::Subquery, Position::TriggerWhen))?;
    if let Some(found) = value.find(&sql::Expr::has_call) {
        return Err(SqlError::unsupported(Construct::Trigger, found.at));
    }
    scope.truth(value, Position::TriggerWhen)
}

/// What `fires` does to a row of the table of `create`, which has these `columns`.
fn firing(
    create: &sql::CreateTrigger,
    columns: &[(String, ValueType)],
    fires: &sql::Fires,
    schema: &dyn PropertySchema,
) -> Result<Firing, SqlError> {
    let event = fires.event;
    let sql::Framing { timing, level, .. } = create.frame;
    let mut of: Vec<String> = Vec::new();
    for name in &fires.of {
        let found = columns.iter().find(|(column, _)| name.names(column));
        let (column, _) = found.ok_or_else(|| SqlError::UnknownColumn {
            table: Some(Placed::name(&create.table.folded).to_owned()),
            column: name.written.clone(),
            sought: Sought::Within,
            at: name.at,
        })?;
        if of.contains(column) {
            return Err(super::ddl::again(name));
        }
        of.push(column.clone());
    }
    let Some(program) = &fires.program else {
        return Err(SqlError::Misapplied {
            name: Placed::name(&create.function).to_owned(),
            of: String::new(),
            at: create.called,
        });
    };
    let rows = Version::ALL.map(|version| row(version, columns, (level, event)));
    let scope = Scope::new(&rows);
    let when = create.when.as_ref();
    let when = when.map(|when| condition(when, (level, event), scope));
    let when = when.transpose()?;
    if timing == Timing::After {
        let does = series((program, when), (columns, rows), schema).map_err(of_record)?;
        return Ok(Firing {
            event,
            columns: of,
            does: Does::Series(Box::new(does)),
        });
    }
    if program.has_call() {
        return Err(SqlError::unsupported(Construct::Trigger, program.at));
    }
    let mut value = scope.expr(program).map_err(of_record)?;
    if let Some(holds) = when {
        let as_it_is = Expr::new(ExprKind::RecordLiteral(Vec::new()));
        value = either(holds, value, as_it_is);
    }
    let read = collect_expr_variables(&value);
    let all = Version::ALL.into_iter().flat_map(|version| {
        let names = columns.iter().map(|(name, _)| name);
        names.map(move |name| (version, name.clone()))
    });
    let reads = all.filter(|(version, name)| read.contains(&Reaction::variable(*version, name)));
    Ok(Firing {
        event,
        columns: of,
        does: Does::Row(Reaction {
            reads: reads.collect(),
            value,
        }),
    })
}

/// The schema change that `CREATE TRIGGER` makes.
pub(crate) fn create(
    create: &sql::CreateTrigger,
    schema: &dyn PropertySchema,
) -> Result<CreateTrigger, SqlError> {
    let Some(columns) = &create.columns else {
        let table = Placed::name(&create.table.folded).to_owned();
        return Err(SqlError::UnknownTable(table));
    };
    let firings = create.fires.iter();
    let firings = firings.map(|fires| firing(create, columns, fires, schema));
    Ok(CreateTrigger {
        name: create.name.clone(),
        table: create.table.folded.clone(),
        timing: create.frame.timing,
        level: create.frame.level,
        tables: create.frame.tables.clone(),
        firings: firings.collect::<Result<_, _>>()?,
        when: create.when.as_ref().map(|when| when.written.clone()),
        function: create.function.clone(),
        arguments: create.arguments.clone(),
        there: create.there,
    })
}
