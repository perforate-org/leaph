//! `MERGE`.
//!
//! It is read as what it comes to: a query that joins the source with the table and says of each
//! row, by the first `WHEN` that is so of it, what is done to it; and a change of the table for each
//! of these, which is made for the rows that the query says it of.

use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::{CmpOp, Overriding};

use super::super::ast::{
    Aside, Assignment, Branch, Change, Delete, DerivedRows, Expr, ExprKind, FromItem, Insert,
    InsertRows, Join, JoinCondition, JoinKind, MERGED_ARM, MERGED_ROW, MERGED_SOURCE, Meeting,
    Merge, MergeAction, Name, Negation, Operator, Qualifier, Query, Reach, Returned, SelectItem,
    TableRef, TableSource, Update,
};
use super::query::{selected, whole};
use super::{Parser, Symbol};
use crate::error::{Construct, Location, SqlError};

/// Of which tables there is a row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Met {
    /// Of both: `WHEN MATCHED`.
    Both,
    /// Of the source alone: `WHEN NOT MATCHED [BY TARGET]`.
    Source,
    /// Of the table alone: `WHEN NOT MATCHED BY SOURCE`.
    Target,
}

/// `WHEN … [AND condition] THEN …`
struct When {
    /// The rows that it is of.
    met: Met,
    /// Which of them.
    condition: Option<Expr>,
    /// What is done to them: nothing by `DO NOTHING`.
    done: Option<Done>,
}

/// What is done to a row.
enum Done {
    /// `INSERT [(column, …)] [OVERRIDING …] {VALUES (…) | DEFAULT VALUES}`
    Insert(Vec<Name>, Overriding, Vec<Option<Expr>>),
    /// `UPDATE SET …`
    Update(Vec<Assignment>),
    /// `DELETE`
    Delete,
}

impl Done {
    /// How `merge_action()` calls it.
    const fn action(&self) -> MergeAction {
        match self {
            Self::Insert(..) => MergeAction::Insert,
            Self::Update(_) => MergeAction::Update,
            Self::Delete => MergeAction::Delete,
        }
    }
}

/// The tables of a `MERGE`.
struct Sides {
    /// Where it begins.
    at: Location,
    /// What it calls the table that it changes.
    table: String,
    /// What it calls the source.
    source: String,
    /// Which rows are asked for.
    kind: JoinKind,
}

impl Sides {
    /// An expression of its own.
    const fn expr(&self, kind: ExprKind) -> Expr {
        Expr { kind, at: self.at }
    }

    /// The `column` of what is called `table`.
    fn column(&self, table: &str, column: &str) -> Expr {
        self.expr(ExprKind::Column {
            table: Some(Qualifier::implied(table)),
            column: Name::quoted(column),
        })
    }

    /// The id of the row of the table, null where there is none.
    fn id(&self) -> Expr {
        self.column(&self.table, "_id")
    }

    /// Whether there is a row by this `column` of it.
    fn is_there(&self, column: Expr, negation: Negation) -> Expr {
        self.expr(ExprKind::IsNull(Box::new(column), negation))
    }

    /// `left op right`
    fn binary(&self, left: Expr, op: Operator, right: Expr) -> Expr {
        self.expr(ExprKind::Binary(Box::new(left), op, Box::new(right)))
    }

    /// `left = right`
    fn equal(&self, left: Expr, right: Expr) -> Expr {
        self.binary(left, Operator::Compare(CmpOp::Eq), right)
    }

    /// Whether a row of the join is of the tables that `met` says.
    fn is_of(&self, met: Met) -> Expr {
        let marked = |negation| self.is_there(self.column(&self.source, MERGED_SOURCE), negation);
        match met {
            Met::Source => self.is_there(self.id(), Negation::Plain),
            Met::Target => marked(Negation::Plain),
            Met::Both => {
                let there = self.is_there(self.id(), Negation::Negated);
                if self.keeps_table() {
                    self.binary(there, Operator::And, marked(Negation::Negated))
                } else {
                    there
                }
            }
        }
    }

    /// Whether the rows of the table are asked for that the source has none for.
    const fn keeps_table(&self) -> bool {
        matches!(self.kind, JoinKind::Right | JoinKind::Full)
    }

    /// The number of the arm `n`, the `n`th of those that do something to a row that `met` says.
    fn number(&self, met: Met, n: i64) -> Expr {
        let n = if met == Met::Both {
            n.saturating_neg()
        } else {
            n
        };
        self.expr(ExprKind::Literal(Value::Int64(n)))
    }

    /// What is `result` where `test` holds.
    const fn branch(&self, test: Expr, result: Expr) -> Branch {
        Branch {
            at: self.at,
            test,
            result,
        }
    }

    /// The rows of the join of `source` and `target` where `on` holds that something is done to:
    /// by the first of `whens` that is so of each, which give the number of what that is.
    fn rows(
        &self,
        (source, target, on): (TableRef, TableRef, Expr),
        whens: Vec<Branch>,
    ) -> Box<Query> {
        let named = |expr, alias: &str| SelectItem::Expr {
            expr,
            alias: Some(alias.to_owned()),
        };
        let first = if self.keeps_table() {
            let there = self.expr(ExprKind::Literal(Value::Bool(true)));
            let items = vec![SelectItem::Star, named(there, MERGED_SOURCE)];
            let at = source.at;
            let joins = Vec::new();
            let first = source;
            let marked = selected(items, vec![FromItem { first, joins }], at);
            derived(at, DerivedRows::Query(Arc::from(marked)), &self.source)
        } else {
            source
        };
        let join = Join {
            kind: self.kind,
            table: target,
            condition: JoinCondition::On(on),
        };
        let arm = self.expr(ExprKind::Case {
            operand: None,
            whens,
            otherwise: None,
        });
        let items = vec![
            SelectItem::TableStar(Qualifier::implied(&self.source)),
            named(self.id(), MERGED_ROW),
            named(arm, MERGED_ARM),
        ];
        let joins = vec![join];
        let all = selected(items, vec![FromItem { first, joins }], self.at);
        let mut rows = whole(DerivedRows::Query(Arc::from(all)), self.at);
        let arm = self.expr(ExprKind::Column {
            table: None,
            column: Name::quoted(MERGED_ARM),
        });
        rows.filter = Some(self.is_there(arm, Negation::Negated));
        rows
    }

    /// The change that `done` is of `target`, for the rows of the arm of this `number`.
    fn arm(&self, target: TableRef, done: Done, number: Expr) -> Change {
        let is_of_arm = self.equal(self.column(&self.source, MERGED_ARM), number);
        let rows = FromItem {
            first: derived(self.at, DerivedRows::Merged(done.action()), &self.source),
            joins: Vec::new(),
        };
        let returning = Returned::default();
        let is_its = || {
            let row = self.column(&self.source, MERGED_ROW);
            self.equal(self.id(), row)
        };
        match done {
            Done::Insert(columns, overriding, values) => {
                let mut each = selected(Vec::new(), vec![rows], self.at);
                each.filter = Some(is_of_arm);
                Change::Insert(Insert {
                    table: target,
                    columns,
                    overriding,
                    rows: InsertRows::Each(each, values),
                    #[cfg(feature = "cypher")]
                    conflict: None,
                    returning,
                })
            }
            Done::Update(assignments) => Change::Update(Update {
                table: target,
                assignments,
                from: vec![rows],
                filter: Some(self.binary(is_of_arm, Operator::And, is_its())),
                returning,
            }),
            Done::Delete => Change::Delete(Delete {
                table: target,
                using: vec![rows],
                filter: Some(self.binary(is_of_arm, Operator::And, is_its())),
                returning,
            }),
        }
    }
}

/// `rows`, read `at` this place by the name `alias`.
fn derived(at: Location, rows: DerivedRows, alias: &str) -> TableRef {
    TableRef {
        at,
        source: TableSource::Derived {
            rows,
            reach: Reach::Alone,
            columns: Vec::new(),
        },
        alias: Some(alias.to_owned()),
    }
}

/// `table`, which is called what the statement calls it from then on; and that.
fn called(table: &mut TableRef) -> String {
    let label = if let TableSource::Named { label, .. } = &table.source {
        Some(label.folded.as_str())
    } else {
        None
    };
    let label = label.unwrap_or(MERGED_SOURCE);
    table.alias.get_or_insert_with(|| label.to_owned()).clone()
}

/// The join that has the rows that something is done to by `whens`, and no more than it takes.
fn join_for(whens: &[When]) -> JoinKind {
    let asks = |met: Met| {
        let mut whens = whens.iter();
        whens.any(|when| when.met == met && when.done.is_some())
    };
    match (asks(Met::Source), asks(Met::Target)) {
        (false, false) => JoinKind::Inner,
        (true, false) => JoinKind::Left,
        (false, true) => JoinKind::Right,
        (true, true) => JoinKind::Full,
    }
}

impl Parser<'_> {
    /// `MERGE INTO table [[AS] alias] USING source ON condition WHEN … [RETURNING …]`.
    pub(super) fn merge(&mut self) -> Result<Merge, SqlError> {
        let at = self.at();
        self.expect("merge")?;
        self.expect("into")?;
        let mut target = self.changed_table()?;
        let table = called(&mut target);
        self.expect("using")?;
        let before = self.tables();
        let mut source = self.table_ref()?;
        let of_source = self.tables().saturating_sub(before);
        if matches!(source.source, TableSource::Joined(_)) || !self.is_word(0, "on") {
            return Err(self.unsupported(Construct::Join));
        }
        self.expect("on")?;
        let source_name = called(&mut source);
        let on = self.deeper(Self::expr)?;
        let whens = self.whens()?;
        // Any column of the source may be read later.
        self.mentions.all = Some(());
        let before = self.tables();
        let mut returning = self.returning()?;
        let sides = Sides {
            at,
            table,
            source: source_name,
            kind: join_for(&whens),
        };
        let items = returning.items.into_iter();
        returning.items = items.flat_map(|item| sides.every(item)).collect();
        // Each arm returns the same; and either side is read again for the rows that only the
        // other has.
        let again = self.tables().saturating_sub(before).saturating_add(1);
        self.count_tables(again.saturating_mul(whens.len()), at)?;
        if matches!(sides.kind, JoinKind::Full) {
            self.count_tables(of_source.saturating_add(1), at)?;
        }
        sides.merge((source, target, on), whens, returning)
    }

    /// `WHEN … THEN …`, once or more.
    fn whens(&mut self) -> Result<Vec<When>, SqlError> {
        let mut whens: Vec<When> = Vec::new();
        while whens.is_empty() || self.is_word(0, "when") {
            let when = self.when()?;
            let mut before = whens.iter();
            if before.any(|before| before.met == when.met && before.condition.is_none()) {
                return Err(SqlError::Unreachable);
            }
            whens.push(when);
        }
        Ok(whens)
    }

    /// `WHEN {MATCHED | NOT MATCHED [BY {TARGET | SOURCE}]} [AND condition] THEN …`
    fn when(&mut self) -> Result<When, SqlError> {
        self.expect("when")?;
        let is_missing = self.eat("not");
        self.expect("matched")?;
        let met = if !is_missing {
            Met::Both
        } else if !self.eat("by") || self.eat("target") {
            Met::Source
        } else {
            self.expect("source")?;
            Met::Target
        };
        let condition = self.eat("and").then(|| self.deeper(Self::expr));
        let condition = condition.transpose()?;
        self.expect("then")?;
        let done = if self.eat("do") {
            self.expect("nothing")?;
            None
        } else if met == Met::Source {
            Some(self.merged_insert()?)
        } else if self.eat("delete") {
            Some(Done::Delete)
        } else {
            self.expect("update")?;
            self.expect("set")?;
            Some(Done::Update(self.list(Self::assignment)?))
        };
        Ok(When {
            met,
            condition,
            done,
        })
    }

    /// `INSERT [(column, …)] [OVERRIDING …] {VALUES (…) | DEFAULT VALUES}`
    fn merged_insert(&mut self) -> Result<Done, SqlError> {
        self.expect("insert")?;
        let columns = self.column_names()?;
        let overriding = self.overriding()?;
        if columns.is_empty() && self.eat("default") {
            self.expect("values")?;
            return Ok(Done::Insert(columns, overriding, Vec::new()));
        }
        self.expect("values")?;
        self.expect_symbol(Symbol::Open, "(")?;
        let values = self.list(Self::or_default)?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(Done::Insert(columns, overriding, values))
    }
}

impl Sides {
    /// `item`, where it is `*` as the columns of the source and then those of the table.
    fn every(&self, item: SelectItem) -> Vec<SelectItem> {
        if !matches!(item, SelectItem::Star) {
            return vec![item];
        }
        let of = |table: &String| SelectItem::TableStar(Qualifier::implied(table));
        vec![of(&self.source), of(&self.table)]
    }

    /// The `MERGE` of these tables that does `whens` where `on` holds, and returns `returning`.
    fn merge(
        &self,
        (source, target, on): (TableRef, TableRef, Expr),
        whens: Vec<When>,
        returning: Returned,
    ) -> Result<Merge, SqlError> {
        let refused = || SqlError::unsupported(Construct::TableFactor, target.at);
        let mut arms = Vec::new();
        let mut cases = Vec::new();
        let mut meeting = Meeting::Once;
        // Of what the table alone has there are no rows where nothing is done to them.
        let whens = whens.into_iter();
        let whens = whens.filter(|when| when.met != Met::Target || self.keeps_table());
        for (
            n,
            When {
                met,
                condition,
                done,
            },
        ) in (1_i64..).zip(whens)
        {
            let is_so = match condition {
                Some(condition) => self.binary(self.is_of(met), Operator::And, condition),
                None => self.is_of(met),
            };
            let Some(done) = done else {
                cases.push(self.branch(is_so, self.expr(ExprKind::Literal(Value::Null))));
                continue;
            };
            if met == Met::Both {
                meeting = Meeting::Again;
            }
            cases.push(self.branch(is_so, self.number(met, n)));
            let table = target.again().ok_or_else(refused)?;
            arms.push(self.arm(table, done, self.number(met, n)));
        }
        if arms.is_empty() {
            // It still says what it would return.
            let table = target.again().ok_or_else(refused)?;
            arms.push(self.arm(table, Done::Delete, self.number(Met::Target, 0)));
        }
        Ok(Merge {
            rows: Aside::Query(self.rows((source, target, on), cases)),
            meeting,
            arms,
            returning,
        })
    }
}
