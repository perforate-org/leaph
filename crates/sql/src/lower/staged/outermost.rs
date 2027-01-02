//! A query that is a statement of its own and calls functions which do something to a table.

use std::collections::BTreeMap;

use leaph_gql::ast::ValueType;
use leaph_gql::type_check::PropertySchema;
use leaph_gql::type_check::types::Type;

use super::{OWN, Shared, Steps, ask, kept, variables};
use crate::calls::{Calls, Given};
use crate::error::{Construct, SqlError};
use crate::lower::expr::{Scope, nullable};
use crate::lower::shown::Look;
use crate::lower::steps::Names;
use crate::lower::table::{Column, Table};
use crate::lower::{Called, Heading, Stated, query_in, variable};
use crate::schema::Act;
use crate::syntax::ast as sql;
use crate::{Lowered, Source, inferred};

/// The name of the table of what the functions are given that no item of the query gives.
const BESIDE: &str = "\u{1}beside";

/// The type of the values that are `inferred` to be of it, if it is one.
fn known(inferred: Type) -> Option<ValueType> {
    match inferred {
        Type::Scalar(of) => Some(nullable(&of)),
        Type::NonNull(inner) => known(*inner),
        Type::Union(_)
        | Type::TypedList(_)
        | Type::Unknown
        | Type::Never
        | Type::Node(_)
        | Type::Edge(_)
        | Type::Path(_)
        | Type::Record(_) => None,
    }
}

/// What was `stated` of what is given: it, and what has each of its columns by a name.
fn given(stated: Stated, schema: &dyn PropertySchema) -> Result<(Given, Vec<Table>), SqlError> {
    let Stated { lowered, headings } = stated;
    let Lowered::Gql {
        statement, source, ..
    } = lowered
    else {
        return Err(SqlError::SchemaStatement);
    };
    let (_, types) = inferred(statement.clone(), (schema, &source), BTreeMap::new());
    let mut types = types.into_iter();
    let (mut fields, mut tables) = (Vec::new(), BTreeMap::<String, Vec<Column>>::new());
    for (place, Heading { name, look, item }) in headings.into_iter().enumerate() {
        let field = format!("{OWN}\u{1}g{place}");
        let inferred = types.next().and_then(known);
        let value_type = look.value_type.or(inferred);
        let column = Column {
            read: variable(field.clone()),
            look: Look { value_type, ..look },
            name,
        };
        // What no item of the query is has a name that no text can say.
        let of = if column.name.starts_with('\u{1}') {
            BESIDE.to_owned()
        } else {
            sql::Calls::item(item)
        };
        tables.entry(of).or_default().push(column);
        fields.push(field);
    }
    let tables = tables.into_iter();
    let tables = tables.map(|(name, columns)| Table::of_columns(name, columns));
    let given = Given {
        statement,
        fields,
        source,
    };
    Ok((given, tables.collect()))
}

/// What `calls` does, where this was `stated` of what it reads before.
pub(in crate::lower) fn calls(
    calls: &sql::Calls,
    stated: Option<Stated>,
    schema: &dyn PropertySchema,
) -> Result<Stated, SqlError> {
    let (given, tables) = match stated {
        Some(stated) => {
            let (given, tables) = given(stated, schema)?;
            (Some(given), tables)
        }
        None => (None, Vec::new()),
    };
    let program = &calls.program;
    let shared = Shared::new(schema, Vec::new(), Construct::Function);
    let outer = Scope::new(&tables);
    let own = vec![variables(program, None)];
    let mut steps = Steps {
        shared: &shared,
        sql: &program.value,
        program,
        prefix: OWN.to_owned(),
        names: Names::new(&program.name, own, Some(&outer)),
        made: Vec::new(),
    };
    let _nothing = steps.all(&program.steps, None, &[])?;
    let scope = steps.names.scope(None);
    let nest = shared.nest(Some(&scope));
    let answer = query_in(&calls.answer, nest, Called::AsWritten)?;
    let answer_of = ask(answer.body.left.parts, answer.body.left.result, Act::Look);
    if shared.tally.clone().into_source() != Source::Own {
        return Err(SqlError::unsupported(Construct::Function, calls.answer.at));
    }
    let mut read = shared.told.take();
    read.extend(answer_of.reads.iter().cloned());
    let stages = kept(steps.made, &mut read);
    let mut looks_at = shared.looks_at.take();
    looks_at.extend(program.reads.iter().cloned());
    let headings = answer.headings;
    let columns = headings.iter().map(|heading| heading.name.clone());
    let calls = Calls {
        given,
        stages,
        looks_at,
        answer: answer_of,
        columns: columns.collect(),
    };
    Ok(Stated {
        lowered: Lowered::Calls(Box::new(calls)),
        headings,
    })
}
