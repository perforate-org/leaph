//! The SQL this front end reads, as a tree.
//!
//! Only the forms the lowering gives a meaning to have a place here; the parser refuses the
//! rest with [`SqlError::Unsupported`](crate::SqlError::Unsupported). Names are already folded
//! as PostgreSQL folds them, and operators and literals already use the GQL types they lower to.

use leaph_gql::Value;
use leaph_gql::ast::{
    BinaryOp, CmpOp, GraphTable, NullOrder, SetQuantifier, SortDirection, TruthValue, UnaryOp,
    ValueType,
};

use crate::error::Location;

/// One statement.
pub(crate) enum Statement {
    /// `SELECT …`
    Query(Box<Query>),
    /// `INSERT INTO … VALUES …`
    Insert(Insert),
    /// `UPDATE … SET …`
    Update(Update),
    /// `DELETE FROM …`
    Delete(Delete),
}

/// `SELECT … [FROM …] [WHERE …] [GROUP BY …] [HAVING …] [ORDER BY …] [LIMIT …] [OFFSET …]`.
pub(crate) struct Query {
    /// Where `SELECT` is.
    pub(crate) at: Location,
    /// `ALL`, `DISTINCT` or neither.
    pub(crate) quantifier: SetQuantifier,
    /// The select list.
    pub(crate) items: Vec<SelectItem>,
    /// The `FROM` items, separated by commas.
    pub(crate) from: Vec<FromItem>,
    /// `WHERE`.
    pub(crate) filter: Option<Expr>,
    /// The `GROUP BY` keys.
    pub(crate) group_by: Vec<Expr>,
    /// `HAVING`.
    pub(crate) having: Option<Expr>,
    /// The `ORDER BY` keys.
    pub(crate) order_by: Vec<OrderKey>,
    /// `LIMIT`.
    pub(crate) limit: Option<Expr>,
    /// `OFFSET`.
    pub(crate) offset: Option<Expr>,
}

/// One item of a select list.
pub(crate) enum SelectItem {
    /// An expression, named by its alias when it has one.
    Expr {
        /// The expression.
        expr: Expr,
        /// `AS alias`.
        alias: Option<String>,
    },
    /// `*`
    Star,
    /// `table.*`
    TableStar(String),
}

/// A `FROM` item and the tables joined to it.
pub(crate) struct FromItem {
    /// The first table.
    pub(crate) first: TableRef,
    /// The joined tables, in order.
    pub(crate) joins: Vec<Join>,
}

/// One joined table.
pub(crate) struct Join {
    /// Inner or left.
    pub(crate) kind: JoinKind,
    /// The table.
    pub(crate) table: TableRef,
    /// `ON`.
    pub(crate) on: Option<Expr>,
}

/// How a table joins.
#[derive(Clone, Copy)]
pub(crate) enum JoinKind {
    /// `[INNER] JOIN` or `CROSS JOIN`.
    Inner,
    /// `LEFT [OUTER] JOIN`.
    Left,
}

/// A table in `FROM`, or the table a change is aimed at.
pub(crate) struct TableRef {
    /// Where it begins.
    pub(crate) at: Location,
    /// Where its rows come from.
    pub(crate) source: TableSource,
    /// `AS alias`.
    pub(crate) alias: Option<String>,
}

/// Where a table's rows come from.
pub(crate) enum TableSource {
    /// `label` or `graph.label`.
    Named {
        /// The graph, when named.
        graph: Option<String>,
        /// The label.
        label: Name,
    },
    /// `GRAPH_TABLE ( … )`.
    Graph(Box<GraphTable>),
}

/// One `ORDER BY` key.
pub(crate) struct OrderKey {
    /// The key.
    pub(crate) expr: Expr,
    /// `ASC` or `DESC`.
    pub(crate) direction: Option<SortDirection>,
    /// `NULLS FIRST` or `NULLS LAST`.
    pub(crate) nulls: Option<NullOrder>,
}

/// `INSERT INTO table [(columns)] VALUES (…), …`.
pub(crate) struct Insert {
    /// The table.
    pub(crate) table: TableRef,
    /// The columns named, if any.
    pub(crate) columns: Vec<Name>,
    /// The rows of values.
    pub(crate) rows: Vec<Vec<Expr>>,
}

/// `UPDATE table SET column = value, … [WHERE …]`.
pub(crate) struct Update {
    /// The table.
    pub(crate) table: TableRef,
    /// Each column and the value it is set to.
    pub(crate) assignments: Vec<(Name, Expr)>,
    /// `WHERE`.
    pub(crate) filter: Option<Expr>,
}

/// `DELETE FROM table [WHERE …]`.
pub(crate) struct Delete {
    /// The table.
    pub(crate) table: TableRef,
    /// `WHERE`.
    pub(crate) filter: Option<Expr>,
}

/// A value expression and where it begins.
pub(crate) struct Expr {
    /// What it is.
    pub(crate) kind: ExprKind,
    /// Where it begins.
    pub(crate) at: Location,
}

impl Expr {
    /// Whether `test` holds for this expression or one inside it, not looking into subqueries.
    pub(crate) fn any(&self, test: &impl Fn(&Self) -> bool) -> bool {
        test(self) || self.children().into_iter().any(|child| child.any(test))
    }

    /// Whether a subquery is in this expression.
    pub(crate) fn has_subquery(&self) -> bool {
        self.any(&|expr| {
            matches!(
                expr.kind,
                ExprKind::Exists(_) | ExprKind::InQuery(..) | ExprKind::Subquery(_)
            )
        })
    }

    /// The expressions directly inside this one, outside subqueries.
    fn children(&self) -> Vec<&Self> {
        match &self.kind {
            ExprKind::Column { .. }
            | ExprKind::Literal(_)
            | ExprKind::Parameter(_)
            | ExprKind::Exists(_)
            | ExprKind::Subquery(_) => Vec::new(),
            ExprKind::Paren(inner)
            | ExprKind::Not(inner)
            | ExprKind::Unary(_, inner)
            | ExprKind::IsNull(inner, _)
            | ExprKind::IsTruth(inner, ..)
            | ExprKind::Cast(inner, _)
            | ExprKind::InQuery(inner, ..) => vec![&**inner],
            ExprKind::Binary(left, _, right) => vec![&**left, &**right],
            ExprKind::InList(inner, list, _) => std::iter::once(&**inner).chain(list).collect(),
            ExprKind::Between {
                expr, low, high, ..
            } => vec![&**expr, &**low, &**high],
            ExprKind::Function(function) => function
                .args
                .iter()
                .filter_map(|arg| match arg {
                    Argument::Star => None,
                    Argument::Value(value) => Some(value),
                })
                .chain(function.filter.as_deref())
                .collect(),
            ExprKind::Case {
                operand,
                whens,
                otherwise,
            } => operand
                .as_deref()
                .into_iter()
                .chain(whens.iter().flat_map(|(when, then)| [when, then]))
                .chain(otherwise.as_deref())
                .collect(),
            #[cfg(feature = "cypher")]
            ExprKind::Like {
                expr,
                pattern,
                escape,
                ..
            } => [&**expr, &**pattern]
                .into_iter()
                .chain(escape.as_deref())
                .collect(),
        }
    }
}

/// A name the catalog resolves: a label or a column.
///
/// The catalog is matched without regard to ASCII case, since a graph never holds two labels
/// (or two declared columns of a label) that differ only in case; a name the catalog does not
/// hold, such as a property no schema declares, is read as written.
pub(crate) struct Name {
    /// The name as SQL reads it: folded to lower case unless quoted.
    pub(crate) folded: String,
    /// The name as written.
    pub(crate) written: String,
}

impl Name {
    /// Whether `catalog`, a name the graph holds, is this name.
    pub(crate) fn names(&self, catalog: &str) -> bool {
        self.folded.eq_ignore_ascii_case(catalog)
    }
}

/// What a value expression is.
pub(crate) enum ExprKind {
    /// `column` or `table.column`.
    Column {
        /// The table, when named.
        table: Option<String>,
        /// The column.
        column: Name,
    },
    /// A literal.
    Literal(Value),
    /// `$name`
    Parameter(String),
    /// `( expr )`
    Paren(Box<Expr>),
    /// `NOT expr`
    Not(Box<Expr>),
    /// `-expr` or `+expr`
    Unary(UnaryOp, Box<Expr>),
    /// `left op right`
    Binary(Box<Expr>, Operator, Box<Expr>),
    /// `expr IS [NOT] NULL`
    IsNull(Box<Expr>, Negation),
    /// `expr IS [NOT] TRUE | FALSE | UNKNOWN`
    IsTruth(Box<Expr>, TruthValue, Negation),
    /// `expr [NOT] IN (list)`
    InList(Box<Expr>, Vec<Expr>, Negation),
    /// `expr [NOT] BETWEEN low AND high`
    Between {
        /// The value.
        expr: Box<Expr>,
        /// The lower bound.
        low: Box<Expr>,
        /// The upper bound.
        high: Box<Expr>,
        /// `NOT BETWEEN` or not.
        negation: Negation,
    },
    /// A function call.
    Function(Function),
    /// `CASE [operand] WHEN … THEN … [ELSE …] END`
    Case {
        /// The operand of a simple `CASE`; `None` for a searched one.
        operand: Option<Box<Expr>>,
        /// Each `WHEN` and its `THEN`.
        whens: Vec<(Expr, Expr)>,
        /// `ELSE`.
        otherwise: Option<Box<Expr>>,
    },
    /// `CAST(expr AS type)` or `expr::type`
    Cast(Box<Expr>, ValueType),
    /// `EXISTS (SELECT …)`
    Exists(Box<Query>),
    /// `expr [NOT] IN (SELECT …)`
    InQuery(Box<Expr>, Box<Query>, Negation),
    /// `(SELECT …)` read as one value.
    Subquery(Box<Query>),
    /// `expr [NOT] LIKE | ILIKE pattern [ESCAPE escape]`, which GQL defines in its `cypher`
    /// dialect.
    #[cfg(feature = "cypher")]
    Like {
        /// The text matched.
        expr: Box<Expr>,
        /// The pattern.
        pattern: Box<Expr>,
        /// `ESCAPE`.
        escape: Option<Box<Expr>>,
        /// `LIKE` or `ILIKE`.
        case: LetterCase,
        /// `NOT LIKE` or not.
        negation: Negation,
    },
}

/// Whether a match tells upper from lower case.
#[cfg(feature = "cypher")]
#[derive(Clone, Copy)]
pub(crate) enum LetterCase {
    /// `LIKE`
    Sensitive,
    /// `ILIKE`
    Insensitive,
}

/// A binary operator.
#[derive(Clone, Copy)]
pub(crate) enum Operator {
    /// `+ - * /`
    Arithmetic(BinaryOp),
    /// `%`
    Modulo,
    /// `= <> < <= > >=`
    Compare(CmpOp),
    /// `AND`
    And,
    /// `OR`
    Or,
    /// `||`
    Concat,
}

/// Whether a predicate is negated.
#[derive(Clone, Copy)]
pub(crate) enum Negation {
    /// `IS …`, `IN`, `BETWEEN`
    Plain,
    /// `IS NOT …`, `NOT IN`, `NOT BETWEEN`
    Negated,
}

/// `name([DISTINCT] args) [FILTER (WHERE …)]`.
pub(crate) struct Function {
    /// The function's name.
    pub(crate) name: String,
    /// `DISTINCT` or not.
    pub(crate) duplicates: Duplicates,
    /// The arguments.
    pub(crate) args: Vec<Argument>,
    /// `FILTER (WHERE …)`.
    pub(crate) filter: Option<Box<Expr>>,
}

/// Whether an aggregate reads every value or each distinct value once.
#[derive(Clone, Copy)]
pub(crate) enum Duplicates {
    /// Every value (`ALL`, the default).
    All,
    /// Each distinct value once (`DISTINCT`).
    Distinct,
}

/// One argument of a call.
pub(crate) enum Argument {
    /// `*`, as in `count(*)`.
    Star,
    /// A value.
    Value(Expr),
}
