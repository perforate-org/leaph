//! `JSON_TABLE ( document, path COLUMNS ( … ) )`: the rows that a path finds in a document.
//!
//! It is read as the query that has the same rows: the elements of what `JSON_QUERY` finds, with
//! what the other functions make of each for its columns. What is `NESTED` in them is such a query
//! again, of each element, joined to it with `LEFT JOIN LATERAL`; several are put together with
//! `UNION ALL`, each with NULL for the columns of the others.

use std::collections::BTreeSet;
use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::{Keyword, SetOp, ValueType};
use leaph_gql::json::JsonFunction;
use leaph_gql::value::json::Json;

use super::{Answer, Instead, Question, Shape, Target, cast, column, is_found, literal, text};
use crate::error::{Construct, Location, SqlError};
use crate::syntax::ast::{
    DerivedRows, Expr, FromItem, Function, Join, JoinCondition, JoinKind, Name, Ordinality, Reach,
    SelectItem, Spelling, TableRef, TableSource, Type,
};
use crate::syntax::lexer::Symbol;
use crate::syntax::parser::Parser;
use crate::syntax::parser::query::selected;

/// How many columns the rows of one `JSON_TABLE` may have, as in PostgreSQL. Each is written once
/// more for every `NESTED` beside its own.
const MOST_COLUMNS: usize = 1664;

/// What the document and what `PASSING` names are read by, where every path may name them.
const GIVEN: &str = "__json_given";
const DOCUMENT: &str = "document";
const VARIABLES: &str = "variables";

/// What the elements that a path finds are read by, which how deep it is comes after.
const ELEMENTS: &str = "__json_elements";
const ELEMENT: &str = "value";
const PLACE: &str = "ordinality";

/// What the rows of what is `NESTED` in those are read by.
const NESTED: &str = "__json_nested";

/// A column that is not `NESTED`.
struct Column {
    name: Name,
    at: Location,
    made: Made,
}

/// What the values of a column are made of.
enum Made {
    /// `FOR ORDINALITY`: the place of the element.
    Place,
    /// `type EXISTS PATH path … ON ERROR`
    Found(Type, Expr, Instead),
    /// `type PATH path …`
    Asked(Box<Answer>, Expr),
}

impl Column {
    fn target(&self) -> Type {
        match &self.made {
            Made::Place => place_type(),
            Made::Found(target, ..) => target.clone(),
            Made::Asked(answer, _) => answer.target.given.clone(),
        }
    }

    /// Its value for each of the elements that are read by the name `elements`.
    fn value(self, elements: &str, table: Table) -> Expr {
        let at = self.at;
        let question = |path| Question {
            document: column(elements, ELEMENT, at),
            path,
            variables: table.variables(at),
        };
        match self.made {
            Made::Place => cast(column(elements, PLACE, at), place_type()),
            Made::Found(target, path, on_error) => {
                cast(is_found(question(path), on_error, at), target)
            }
            Made::Asked(answer, path) => answer.of(question(path), at),
        }
    }
}

/// `COLUMNS ( … )`
struct Columns {
    own: Vec<Column>,
    nested: Vec<Nested>,
}

/// `NESTED PATH path COLUMNS ( … )`
struct Nested {
    path: Expr,
    columns: Columns,
}

impl Columns {
    /// Adds the names and types of all of them to `named`, in the order of `*`: those that are
    /// not `NESTED` come first.
    fn describe(&self, named: &mut Vec<(String, Type)>) {
        let own = self.own.iter();
        named.extend(own.map(|one| (one.name.folded.clone(), one.target())));
        for nested in &self.nested {
            nested.columns.describe(named);
        }
    }
}

/// Whether the paths of a table may name anything.
#[derive(Clone, Copy)]
enum Table {
    /// What `PASSING` names.
    Passing,
    Plain,
}

impl Table {
    fn variables(self, at: Location) -> Expr {
        match self {
            Self::Passing => column(GIVEN, VARIABLES, at),
            Self::Plain => text("{}", at),
        }
    }

    /// The elements that `path` finds in `document`, with what is `NESTED` in them, and the values
    /// of `columns` in the order of [`Columns::describe`]. `depth` is how many are around it.
    fn rows(
        self,
        (document, path): (Expr, Expr),
        on_error: Instead,
        columns: Columns,
        depth: usize,
    ) -> (Vec<Expr>, FromItem) {
        let at = path.at;
        let elements = format!("{ELEMENTS}{depth}");
        let answer = Answer {
            target: Target::document(),
            shape: Some(Shape::ALL),
            on_empty: Instead::of(text("[]", at)),
            on_error,
        };
        let question = Question {
            document,
            path,
            variables: self.variables(at),
        };
        let found = answer.of(question, at);
        let each = JsonFunction::Elements.name();
        let each = Function::plain(at, Spelling::Call, each, vec![found]);
        let rows = DerivedRows::Functions(vec![each], Ordinality::Numbered);
        let first = derived(rows, elements.clone(), at);

        let own = columns.own.into_iter();
        let mut values: Vec<_> = own.map(|one| one.value(&elements, self)).collect();
        let mut joins = Vec::new();
        if let Some((rows, count)) = self.nested(columns.nested, &elements, depth) {
            let name = format!("{NESTED}{depth}");
            values.extend((0..count).map(|place| column(&name, &numbered(place), at)));
            joins.push(Join {
                kind: JoinKind::Left,
                table: derived(rows, name, at),
                condition: JoinCondition::On(literal(Value::Bool(true), at)),
            });
        }
        (values, FromItem { first, joins })
    }

    /// The rows of all that is `nested` in each of the elements read by the name `elements`, and
    /// how many columns they have.
    fn nested(
        self,
        nested: Vec<Nested>,
        elements: &str,
        depth: usize,
    ) -> Option<(DerivedRows, usize)> {
        let mut named = Vec::new();
        let mut ends = Vec::new();
        for one in &nested {
            one.columns.describe(&mut named);
            ends.push(named.len());
        }
        let mut start = 0;
        let mut queries = nested.into_iter().zip(ends).map(|(one, end)| {
            let at = one.path.at;
            let document = column(elements, ELEMENT, at);
            let on_error = Instead::of(text("[]", at));
            let asked = (document, one.path);
            let deeper = depth.saturating_add(1);
            let (values, from) = self.rows(asked, on_error, one.columns, deeper);
            let of_others =
                |(_, target): &(String, Type)| cast(literal(Value::Null, at), target.clone());
            let before = named.iter().take(start).map(of_others);
            let after = named.iter().skip(end).map(of_others);
            let values = before.chain(values).chain(after).enumerate();
            let items = values.map(|(place, expr)| item(expr, numbered(place)));
            let items = items.collect();
            start = end;
            selected(items, vec![from], at)
        });
        let first = queries.next()?;
        let rest: Vec<_> = queries.map(|query| (SetOp::UnionAll, *query)).collect();
        let rows = if rest.is_empty() {
            DerivedRows::Query(Arc::from(first))
        } else {
            DerivedRows::Combined(first, rest)
        };
        Some((rows, named.len()))
    }
}

impl Parser<'_> {
    /// `(document, path [AS name] [PASSING …] COLUMNS ( … ) [{ERROR | EMPTY [ARRAY]} ON ERROR])`
    /// after `JSON_TABLE`.
    pub(in crate::syntax::parser) fn json_table(&mut self) -> Result<DerivedRows, SqlError> {
        let at = self.at();
        self.expect_symbol(Symbol::Open, "(")?;
        self.grow(4)?;
        let document = self.formatted()?;
        self.expect_symbol(Symbol::Comma, ",")?;
        let path = self.expr()?;
        self.path_name()?;
        let is_passing = self.is_word(0, "passing");
        let variables = self.passing()?;
        let columns = self.json_columns()?;
        let at_error = self.at();
        let on_error = if self.eat("error") {
            self.expect("on")?;
            self.expect("error")?;
            Instead::error(at_error)
        } else {
            if self.eat("empty") {
                self.eat("array");
                self.expect("on")?;
                self.expect("error")?;
            }
            Instead::of(text("[]", at_error))
        };
        self.expect_symbol(Symbol::Close, ")")?;

        let mut named = Vec::new();
        columns.describe(&mut named);
        if named.len() > MOST_COLUMNS {
            return Err(SqlError::TooDeep { at });
        }
        let names: BTreeSet<_> = named.iter().map(|(name, _)| name).collect();
        if names.len() < named.len() {
            return Err(SqlError::unsupported(Construct::TableFactor, at));
        }
        let mut from = Vec::new();
        let (table, document) = if is_passing {
            let items = vec![
                item(document, DOCUMENT.to_owned()),
                item(variables, VARIABLES.to_owned()),
            ];
            let given = DerivedRows::Query(Arc::from(selected(items, Vec::new(), at)));
            from.push(FromItem {
                first: derived(given, GIVEN.to_owned(), at),
                joins: Vec::new(),
            });
            (Table::Passing, column(GIVEN, DOCUMENT, at))
        } else {
            (Table::Plain, document)
        };
        let (values, rows) = table.rows((document, path), on_error, columns, 0);
        from.push(rows);
        let items = values.into_iter().zip(named);
        let items = items.map(|(value, (name, _))| item(value, name)).collect();
        Ok(DerivedRows::Query(Arc::from(selected(items, from, at))))
    }

    /// `[AS name]` after a path, by which only a `PLAN` would call it.
    fn path_name(&mut self) -> Result<(), SqlError> {
        if self.eat("as") {
            self.name()?;
        }
        Ok(())
    }

    /// `COLUMNS (column, …)`
    fn json_columns(&mut self) -> Result<Columns, SqlError> {
        // As many tables as its rows are made of.
        let at = self.at();
        self.count_tables(3, at)?;
        self.expect("columns")?;
        self.expect_symbol(Symbol::Open, "(")?;
        let mut own = Vec::new();
        let mut nested = Vec::new();
        self.list(|parser| {
            if parser.eat("nested") {
                nested.push(parser.nested_path()?);
            } else {
                own.push(parser.json_column()?);
            }
            Ok(())
        })?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(Columns { own, nested })
    }

    /// `[PATH] path [AS name] COLUMNS ( … )` after `NESTED`.
    fn nested_path(&mut self) -> Result<Nested, SqlError> {
        self.eat("path");
        let path = self.expr()?;
        self.path_name()?;
        let columns = self.deeper(Self::json_columns)?;
        Ok(Nested { path, columns })
    }

    /// `name FOR ORDINALITY`, `name type EXISTS [PATH path] …` or `name type [PATH path] …`
    fn json_column(&mut self) -> Result<Column, SqlError> {
        let at = self.at();
        let name = self.catalog_name()?;
        if self.eat("for") {
            self.expect("ordinality")?;
            let made = Made::Place;
            return Ok(Column { name, at, made });
        }
        let target = self.target()?;
        let made = if self.eat("exists") {
            let path = self.path_of(&name, at)?;
            Made::Found(target.given, path, self.unless_found()?)
        } else {
            let format = self.format()?;
            let path = self.path_of(&name, at)?;
            let shape = self.shape()?.or(format).or_else(|| target.shape());
            Made::Asked(Box::new(self.answer(target, shape)?), path)
        };
        Ok(Column { name, at, made })
    }

    /// `[PATH path]`: without one, that of the field called `name`.
    fn path_of(&mut self, name: &Name, at: Location) -> Result<Expr, SqlError> {
        if self.eat("path") {
            return self.expr();
        }
        let key = Json::text(&name.folded);
        Ok(text(&format!("$.{key}"), at))
    }
}

/// What a place among rows is.
fn place_type() -> Type {
    let keyword = Keyword::new("INT32");
    Type::Value(ValueType::Int32 { keyword })
}

/// What the column of what is `NESTED` in this place is called.
fn numbered(place: usize) -> String {
    format!("column{place}")
}

const fn item(expr: Expr, alias: String) -> SelectItem {
    let alias = Some(alias);
    SelectItem::Expr { expr, alias }
}

/// `LATERAL rows AS alias`
const fn derived(rows: DerivedRows, alias: String, at: Location) -> TableRef {
    let source = TableSource::Derived {
        rows,
        reach: Reach::Lateral,
        columns: Vec::new(),
    };
    TableRef {
        at,
        source,
        alias: Some(alias),
    }
}
