//! What a query does that calls functions which do something to tables.

use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::ast::Statement;
use leaph_gql::type_check::PropertySchema;
use leaph_gql::type_check::types::Type;

use crate::schema::{Ask, Stage};
use crate::{Source, inferred, lower};

/// A query that calls functions which do something to tables, as steps for a host to take in one
/// transaction: it asks what is [`given`](Self::given), takes the [`stages`](Self::stages) for
/// each row of that, and then asks for the [`answer`](Self::answer).
///
/// What is known of a row is a record, as in a [`Series`](crate::schema::Series) of a trigger.
/// Each stage sees what the one before it did, and what SQL means is that all of them are done for
/// a row before the next row has its turn, in the order in which those are given.
#[derive(Clone, Debug)]
pub struct Calls {
    pub(crate) given: Option<Given>,
    pub(crate) stages: Vec<Stage>,
    pub(crate) looks_at: BTreeSet<String>,
    pub(crate) answer: Ask,
    pub(crate) columns: Vec<String>,
}

impl Calls {
    /// What is asked before anything is done, each row of which is a record. Without that there is
    /// one record, of nothing.
    #[must_use]
    pub const fn given(&self) -> Option<&Given> {
        self.given.as_ref()
    }

    /// What is done for each record.
    #[must_use]
    pub fn stages(&self) -> &[Stage] {
        &self.stages
    }

    /// The tables that the stages read, and those of which they change rows that are there.
    #[must_use]
    pub const fn looks_at(&self) -> &BTreeSet<String> {
        &self.looks_at
    }

    /// What gives the rows of the answer, in order, of all the records in theirs. It gives no field.
    #[must_use]
    pub const fn answer(&self) -> &Ask {
        &self.answer
    }

    /// What SQL calls each column of the answer, which may be several the same.
    #[must_use]
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// The types of the parameters that any of it has, where those are `told` which are known.
    pub(crate) fn parameters(
        &self,
        schema: &dyn PropertySchema,
        mut told: BTreeMap<String, Type>,
    ) -> BTreeMap<String, Type> {
        let mut statements = Vec::new();
        statements.extend(
            self.given
                .iter()
                .map(|given| (given.statement.clone(), &given.source)),
        );
        let mut add = |statement| statements.push((statement, &Source::Own));
        each(&self.stages, &mut add);
        add(self.answer.statement.clone());
        for (statement, source) in statements {
            let (found, _) = inferred(statement, (schema, source), told.clone());
            // What one says nothing of another may.
            let found = found.into_iter().filter(|(_, of)| *of != Type::Unknown);
            told.extend(found);
        }
        told
    }
}

/// Has `add` every statement of `stages`, where what is computed is returned by one.
fn each(stages: &[Stage], add: &mut impl FnMut(Statement)) {
    for stage in stages {
        match stage {
            Stage::Reckon(reckoning) => add(lower::returned_alone(reckoning.value.clone())),
            Stage::Ask(ask) => add(ask.statement.clone()),
            Stage::Loop(turns) => each(&turns.stages, add),
        }
    }
}

/// What a query reads before it calls a function that does something.
#[derive(Clone, Debug)]
pub struct Given {
    pub(crate) statement: Statement,
    pub(crate) fields: Vec<String>,
    pub(crate) source: Source,
}

impl Given {
    /// The statement that gives the rows.
    #[must_use]
    pub const fn statement(&self) -> &Statement {
        &self.statement
    }

    /// The field of a record that each of its columns is, in order.
    #[must_use]
    pub fn fields(&self) -> &[String] {
        &self.fields
    }

    /// Whose tables it reads.
    #[must_use]
    pub const fn source(&self) -> &Source {
        &self.source
    }
}
