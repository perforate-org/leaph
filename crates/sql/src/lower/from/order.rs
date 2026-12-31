//! The order in which the tables of a `FROM` are bound.
//!
//! Each is looked for once for every row of those before it, so an order is as good as it leaves
//! few rows and finds the next table by what they have. Nobody has counted the rows here, and an
//! order need not know: that a table is told by its key, that an edge leads on from a vertex, and
//! that a condition leaves few of them, says which order is bad ([Simplicity Done Right for Join
//! Ordering], [Simpli-Squared]). An order is tried from each table on, always with the next table
//! that costs least, and the one that the statement is written in stands unless another costs half
//! of it.
//!
//! [Simplicity Done Right for Join Ordering]: https://vldb.org/cidrdb/papers/2021/cidr2021_paper01.pdf
//! [Simpli-Squared]: https://arxiv.org/pdf/2111.00163

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use leaph_gql::ast::{CmpOp, Expr, ExprKind, SimpleQueryStatement};

use super::{Bound, From, Joined, read_of};
use crate::lower::expr::Scope;
use crate::lower::table::Binds;
use crate::lower::window::reads;
use crate::lower::{Nest, Presence};
use crate::syntax::ast::Reach;

/// How many rows a table has that nothing tells.
const MANY: f64 = 1000.0;
/// How many a query in `FROM` has, and a list.
const MADE: f64 = 100.0;
const LISTED: f64 = 10.0;
/// How many edges of a label a vertex has.
const EDGES: f64 = 10.0;
/// What part of the rows an equality leaves, and any other condition.
const EQUAL: f64 = 0.1;
const OTHER: f64 = 0.3;
/// What part of the cost of the written order another may have to be taken: these are guesses.
const BETTER: f64 = 0.5;

/// How many steps are taken to order tables that are put in order together. Each is tried as the
/// first, and after each of those before it, by every condition.
const STEPS: usize = 1 << 17;

/// What binds the rows of a table, by the numbers of the variables that it binds.
enum Binding {
    /// A vertex table.
    Vertex(usize),
    /// An edge table: the edge, and its ends.
    Edge(usize, [usize; 2]),
    /// A query, a function or a list.
    Made {
        /// Its columns.
        columns: Vec<usize>,
        /// How many rows it has.
        rows: f64,
        /// Whether it reads the tables written before it.
        reach: Reach,
    },
}

/// What a condition says of the tables.
struct Fact {
    /// The variables that it reads.
    reads: Vec<usize>,
    /// What part of the rows it leaves.
    leaves: f64,
    /// What it tells of, if it is that a property is something.
    tells: Vec<Told>,
}

/// That a property of a variable is what others say.
struct Told {
    /// The variable.
    variable: usize,
    /// Those that say what.
    by: Vec<usize>,
    /// What part of the vertices has it so.
    part: f64,
}

/// The tables of a `FROM` and what is known of them.
struct Tables {
    /// Each table, as the statement has them in order.
    tables: Vec<Binding>,
    /// What must hold for a row.
    facts: Vec<Fact>,
}

/// Variables, by their numbers: a bit for each.
#[derive(Clone, Default)]
struct Variables(Vec<u64>);

impl Variables {
    /// Adds `variable`.
    fn insert(&mut self, variable: usize) {
        let (word, bit) = Self::place(variable);
        if self.0.len() <= word {
            self.0.resize(word.saturating_add(1), 0);
        }
        if let Some(word) = self.0.get_mut(word) {
            *word |= bit;
        }
    }

    /// Whether `variable` is one of them.
    fn contains(&self, variable: usize) -> bool {
        let (word, bit) = Self::place(variable);
        self.0.get(word).is_some_and(|word| word & bit != 0)
    }

    /// The word that `variable` has its bit in, and the bit.
    const fn place(variable: usize) -> (usize, u64) {
        (variable / 64, 1 << (variable % 64))
    }
}

/// The numbers of the variables that tables bind and that matter for the order of them.
struct Numbers {
    /// All that the tables bind.
    bound: BTreeSet<String>,
    /// Those that have been numbered.
    given: BTreeMap<String, usize>,
}

impl Numbers {
    /// None yet, of those that are `bound`.
    const fn of(bound: BTreeSet<String>) -> Self {
        Self {
            bound,
            given: BTreeMap::new(),
        }
    }

    /// That of `name`, which it has from now on.
    fn number(&mut self, name: String) -> usize {
        let next = self.given.len();
        *self.given.entry(name).or_insert(next)
    }

    /// Those of what `expr` reads of what is bound.
    fn read_by(&mut self, expr: &Expr) -> Vec<usize> {
        let found = RefCell::new(BTreeSet::new());
        let _none = reads(expr, &|read| {
            if self.bound.contains(read) {
                let _is_new = found.borrow_mut().insert(read.to_owned());
            }
            false
        });
        let found = found.into_inner().into_iter();
        found.map(|name| self.number(name)).collect()
    }
}

/// Some of the tables, in an order.
#[derive(Clone, Default)]
struct Order {
    /// The tables.
    tables: Vec<usize>,
    /// The variables that they bind.
    bound: Variables,
    /// How many rows they have together.
    rows: f64,
    /// How many were read for them.
    cost: f64,
}

impl Order {
    /// No table: one row, of nothing.
    fn none() -> Self {
        Self {
            rows: 1.0,
            ..Self::default()
        }
    }

    /// Whether all of `variables` are bound.
    fn has(&self, variables: &[usize]) -> bool {
        variables
            .iter()
            .all(|variable| self.bound.contains(*variable))
    }

    /// What the next tables are put in order after, which are not counted with these.
    fn begun(self) -> Self {
        Self {
            bound: self.bound,
            ..Self::none()
        }
    }
}

impl Tables {
    /// How many tables are put in order together at most, which are fewer the more conditions
    /// there are.
    fn together(&self) -> usize {
        let of_each = self.facts.len().saturating_add(1);
        let most = STEPS.checked_div(of_each).unwrap_or(STEPS);
        let is_few = |count: &usize| count.saturating_pow(3) <= most;
        (1..STEPS).take_while(is_few).last().unwrap_or(1)
    }

    /// The tables of `range` in the order to bind them in, after those of `before`.
    fn ordered(&self, before: &Order, range: &Range<usize>) -> Order {
        let written = range
            .clone()
            .fold(before.clone(), |order, table| self.with(&order, table));
        let firsts = range
            .clone()
            .filter(|first| self.may_be_next(before, *first, range));
        let tried = firsts.map(|first| self.from(self.with(before, first), range));
        let best = tried.min_by(|one, other| one.cost.total_cmp(&other.cost));
        let best = best.filter(|best| best.cost <= written.cost * BETTER);
        best.unwrap_or(written)
    }

    /// `order`, and after it the others of `range`, always the one that costs least.
    fn from(&self, mut order: Order, range: &Range<usize>) -> Order {
        loop {
            let left = range
                .clone()
                .filter(|table| self.may_be_next(&order, *table, range));
            let next = left.map(|table| self.with(&order, table));
            let costs = |order: &Order| order.cost + order.rows;
            let Some(next) = next.min_by(|one, other| costs(one).total_cmp(&costs(other))) else {
                return order;
            };
            order = next;
        }
    }

    /// Whether `table` may be bound after `order`, which has it not yet, with all of `range` that
    /// it reads.
    fn may_be_next(&self, order: &Order, table: usize, range: &Range<usize>) -> bool {
        let is_in = |table: usize| order.tables.contains(&table);
        let has_before = match self.tables.get(table) {
            Some(Binding::Made {
                reach: Reach::Lateral,
                ..
            }) => (range.start..table).all(is_in),
            Some(Binding::Vertex(_) | Binding::Edge(..) | Binding::Made { .. }) | None => true,
        };
        !is_in(table) && has_before
    }

    /// `order` with `table` after it.
    fn with(&self, order: &Order, table: usize) -> Order {
        // How many are read for a row, how many there are before the conditions, and what they
        // bind.
        let (read, found, binds) = match self.tables.get(table) {
            // An edge has led to it.
            Some(Binding::Vertex(vertex)) if order.has(&[*vertex]) => (0.0, 1.0, vec![*vertex]),
            Some(Binding::Vertex(vertex)) => {
                (MANY * self.told(*vertex, order), MANY, vec![*vertex])
            }
            Some(Binding::Edge(edge, ends)) => {
                let scanned = |end: usize| {
                    if order.has(&[end]) {
                        1.0
                    } else {
                        MANY * self.told(end, order)
                    }
                };
                let [from, to] = ends.map(scanned);
                let there = ends.iter().filter(|end| !order.has(&[**end])).count();
                let found = match there {
                    0 => EDGES / MANY,
                    1 => EDGES,
                    _ => MANY * EDGES,
                };
                (from.min(to) * EDGES, found, vec![*edge, ends[0], ends[1]])
            }
            Some(Binding::Made { columns, rows, .. }) => (*rows, *rows, columns.clone()),
            None => (0.0, 1.0, Vec::new()),
        };
        let mut with = order.clone();
        with.tables.push(table);
        for variable in binds {
            with.bound.insert(variable);
        }
        with.cost += order.rows * read;
        with.rows *= found;
        for fact in &self.facts {
            if with.has(&fact.reads) && !order.has(&fact.reads) {
                with.rows *= fact.leaves;
            }
        }
        with
    }

    /// What part of the vertices that `vertex` may be need be read, by what `order` binds.
    fn told(&self, vertex: usize, order: &Order) -> f64 {
        let told = self.facts.iter().flat_map(|fact| &fact.tells);
        let told = told.filter(|told| told.variable == vertex && order.has(&told.by));
        told.map(|told| told.part).fold(1.0, f64::min)
    }
}

impl From<'_> {
    /// Puts the tables that must match in the order that reads the fewest rows. One that a join may
    /// find no row of, or that is bound with others, stays where it is, and none is moved past it.
    pub(super) fn arrange(&mut self, nest: Nest<'_>) {
        let may_move = |joined: &Joined<'_>| {
            matches!(joined.presence, Presence::Required)
                && matches!(joined.bound, Bound::Own | Bound::Beside)
        };
        let count = self.tables.len();
        let known = self.known(nest);
        let most = known.together();
        let mut order = Vec::with_capacity(count);
        let mut before = Order::none();
        while order.len() < count {
            let from = order.len();
            let together = self.joins.iter().skip(from).take_while(|on| may_move(on));
            let through = from.saturating_add(together.take(most).count());
            before = if through == from {
                known.with(&before, from)
            } else {
                known.ordered(&before, &(from..through))
            };
            order.append(&mut before.tables);
            before = before.begun();
        }
        if order.iter().copied().eq(0..count) {
            return;
        }
        let tables = std::mem::take(&mut self.tables);
        let joins = std::mem::take(&mut self.joins);
        let mut parts: Vec<_> = tables.into_iter().zip(joins).map(Some).collect();
        let moved = order.iter().filter_map(|from| parts.get_mut(*from)?.take());
        (self.tables, self.joins) = moved.unzip();
        self.moved = Some(order);
    }

    /// What is known of the tables, for the order of them.
    fn known(&self, nest: Nest<'_>) -> Tables {
        let bound = self.tables.iter().flat_map(|table| match table.bound_as() {
            Binds::Vertex(vertex) => vec![vertex],
            Binds::Edge(edge, [from, to]) => vec![edge, from, to],
            Binds::Made(columns) => columns,
        });
        let mut numbers = Numbers::of(bound.collect());
        let required = |joined: &&Joined<'_>| matches!(joined.presence, Presence::Required);
        let joining = self.joins.iter().filter(required).flat_map(|on| &on.on);
        let facts = joining.chain(&self.filters);
        let facts = facts.filter(|condition| !condition.expr().has_call());
        let facts = facts.filter_map(|condition| {
            let over = self.over(&condition.over, self.tables.len());
            let scope = Scope::nested(&over, nest.outer);
            let lowered = scope.truth(condition.expr()).ok()?;
            (!self.is_identity(&lowered)).then(|| self.fact(&lowered, &mut numbers, nest))
        });
        let facts = facts.collect();
        let tables = self.tables.iter().zip(&self.joins);
        let tables = tables.map(|(table, joined)| match table.bound_as() {
            Binds::Vertex(vertex) => Binding::Vertex(numbers.number(vertex)),
            Binds::Edge(edge, ends) => {
                let edge = numbers.number(edge);
                Binding::Edge(edge, ends.map(|end| numbers.number(end)))
            }
            Binds::Made(columns) => Binding::Made {
                // What no condition reads tells nothing.
                columns: columns
                    .iter()
                    .filter_map(|column| numbers.given.get(column).copied())
                    .collect(),
                rows: match table.statement() {
                    Some(SimpleQueryStatement::For(_)) | None => LISTED,
                    Some(_) => MADE,
                },
                reach: if matches!(joined.bound, Bound::Beside) {
                    Reach::Lateral
                } else {
                    Reach::Alone
                },
            },
        });
        Tables {
            tables: tables.collect(),
            facts,
        }
    }

    /// What `condition` says of the variables, which `numbers` numbers.
    fn fact(&self, condition: &Expr, numbers: &mut Numbers, nest: Nest<'_>) -> Fact {
        let told = |numbers: &mut Numbers, read: &Expr, by: Vec<usize>| {
            let (variable, column) = read_of(read)?;
            if !numbers.bound.contains(variable) {
                return None;
            }
            let mut tables = self.tables.iter();
            let is_one = tables.any(|table| table.is_named_by(variable, column, nest.schema));
            Some(Told {
                variable: numbers.number(variable.to_owned()),
                by,
                part: if is_one { MANY.recip() } else { EQUAL },
            })
        };
        let equated = if let ExprKind::Compare {
            left,
            op: CmpOp::Eq,
            right,
        } = &condition.kind
        {
            {
                let (by_right, by_left) = (numbers.read_by(right), numbers.read_by(left));
                vec![told(numbers, left, by_right), told(numbers, right, by_left)]
            }
        } else if let ExprKind::InList {
            expr,
            list,
            negated: false,
        } = &condition.kind
        {
            {
                let by = list.iter().flat_map(|one| numbers.read_by(one)).collect();
                vec![told(numbers, expr, by)]
            }
        } else {
            return Fact {
                reads: numbers.read_by(condition),
                leaves: OTHER,
                tells: Vec::new(),
            };
        };
        let tells: Vec<_> = equated.into_iter().flatten().collect();
        Fact {
            reads: numbers.read_by(condition),
            leaves: tells.iter().map(|told| told.part).fold(EQUAL, f64::min),
            tells,
        }
    }
}
