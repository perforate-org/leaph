//! `JSON_VALUE`, `JSON_QUERY` and `JSON_EXISTS`, which say in words what is made of what a path
//! finds in a document, and what `JSON_TABLE` has of the same words.

mod table;

use leaph_gql::Value;
use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::json::JsonFunction;

use super::Parser;
use crate::error::{Construct, Location, SqlError};
use crate::syntax::ast::{Expr, ExprKind, Function, Name, Qualifier, Spelling, Type};
use crate::syntax::lexer::Symbol;

/// A type to give, and how GQL spells it.
struct Target {
    given: Type,
    spelt: String,
}

impl Target {
    fn document() -> Self {
        Self {
            given: Type::Value(ValueType::Json),
            spelt: "JSON".to_owned(),
        }
    }

    fn text() -> Self {
        Self {
            given: Type::Value(text_type()),
            spelt: "STRING".to_owned(),
        }
    }

    /// How a column of `JSON_TABLE` of this type gives what is found, where it does not say; it
    /// is the only scalar where there is none.
    const fn shape(&self) -> Option<Shape> {
        match &self.given {
            Type::Value(ValueType::Json | ValueType::List { .. }) => Some(Shape::PLAIN),
            Type::Value(_) | Type::Domain(_) | Type::Object(_) | Type::Objects(_) => None,
        }
    }
}

/// What a path is asked of: the document, the path and an object of what the path may name.
struct Question {
    document: Expr,
    path: Expr,
    variables: Expr,
}

/// What there is instead of a value.
struct Instead {
    /// The value, or none where it is an error.
    value: Option<Expr>,
    at: Location,
}

impl Instead {
    const fn error(at: Location) -> Self {
        Self { value: None, at }
    }

    const fn of(value: Expr) -> Self {
        let at = value.at;
        let value = Some(value);
        Self { value, at }
    }

    const fn null(at: Location) -> Self {
        Self::of(literal(Value::Null, at))
    }

    /// The argument that says it: a list of the value as a `target`, or of nothing.
    fn argument(self, target: &Type) -> Expr {
        let values = self.value.into_iter().map(|value| {
            if matches!(value.kind, ExprKind::Literal(Value::Null)) {
                return value;
            }
            cast(value, target.clone())
        });
        let kind = ExprKind::Array(values.collect());
        Expr { kind, at: self.at }
    }
}

/// How `JSON_QUERY` gives what is found, in the words of [`JsonFunction::Query`].
#[derive(Clone, Copy)]
struct Shape {
    wrapped: &'static str,
    quotes: &'static str,
}

impl Shape {
    /// As it is found.
    const PLAIN: Self = Self {
        wrapped: "never",
        quotes: "keep",
    };
    /// All that is found, in an array.
    const ALL: Self = Self {
        wrapped: "always",
        quotes: "keep",
    };
}

/// What `JSON_VALUE` or `JSON_QUERY` makes of what is found.
struct Answer {
    target: Target,
    /// How `JSON_QUERY` gives it; `JSON_VALUE` has none.
    shape: Option<Shape>,
    on_empty: Instead,
    on_error: Instead,
}

impl Answer {
    /// The call that asks `question`, as its type.
    fn of(self, question: Question, at: Location) -> Expr {
        let mut args = vec![
            question.document,
            question.path,
            question.variables,
            text(&self.target.spelt, at),
            self.on_empty.argument(&self.target.given),
            self.on_error.argument(&self.target.given),
        ];
        let function = if let Some(shape) = self.shape {
            args.push(text(shape.wrapped, at));
            args.push(text(shape.quotes, at));
            JsonFunction::Query
        } else {
            JsonFunction::Value
        };
        cast(called(function.name(), args, at), self.target.given)
    }
}

/// The call that says whether the path of `question` finds anything.
fn is_found(question: Question, on_error: Instead, at: Location) -> Expr {
    let keyword = Keyword::new("BOOL");
    let truth = Type::Value(ValueType::Bool { keyword });
    let args = vec![
        question.document,
        question.path,
        question.variables,
        on_error.argument(&truth),
    ];
    called(JsonFunction::Found.name(), args, at)
}

impl Parser<'_> {
    /// The call of the function called `name`, if it is one that says in words what it makes of a
    /// document. Its `(` comes next.
    pub(super) fn asked(&mut self, name: &str, at: Location) -> Result<Option<Expr>, SqlError> {
        let parse = match name {
            "json" => Self::document,
            "json_exists" => Self::json_exists,
            "json_query" => Self::json_query,
            "json_scalar" => Self::json_scalar,
            "json_serialize" => Self::json_serialize,
            "json_value" => Self::json_value,
            _ => return Ok(None),
        };
        self.expect_symbol(Symbol::Open, "(")?;
        self.grow(2)?;
        let asked = parse(self, at)?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(Some(asked))
    }

    /// `document [FORMAT JSON]`, as one.
    fn document(&mut self, _: Location) -> Result<Expr, SqlError> {
        let document = self.formatted()?;
        Ok(cast(document, Target::document().given))
    }

    /// `value`: the document of it.
    fn json_scalar(&mut self, at: Location) -> Result<Expr, SqlError> {
        let value = self.expr()?;
        Ok(called(JsonFunction::ToJson.name(), vec![value], at))
    }

    /// `document [FORMAT JSON] [RETURNING type]`: its text.
    fn json_serialize(&mut self, at: Location) -> Result<Expr, SqlError> {
        let document = self.document(at)?;
        let target = self.returned_type()?.unwrap_or_else(Target::text);
        Ok(cast(document, target.given))
    }

    /// `question [{TRUE | FALSE | UNKNOWN | ERROR} ON ERROR]`
    fn json_exists(&mut self, at: Location) -> Result<Expr, SqlError> {
        let question = self.question()?;
        let on_error = self.unless_found()?;
        Ok(is_found(question, on_error, at))
    }

    /// `question [RETURNING type] [{ERROR | NULL | DEFAULT value} ON EMPTY] [… ON ERROR]`
    fn json_value(&mut self, at: Location) -> Result<Expr, SqlError> {
        let question = self.question()?;
        let target = self.returned_type()?.unwrap_or_else(Target::text);
        Ok(self.answer(target, None)?.of(question, at))
    }

    /// `question [RETURNING type] [wrapper] [quotes] [… ON EMPTY] [… ON ERROR]`
    fn json_query(&mut self, at: Location) -> Result<Expr, SqlError> {
        let question = self.question()?;
        let target = self.returned_type()?.unwrap_or_else(Target::document);
        let shape = self.shape()?.unwrap_or(Shape::PLAIN);
        Ok(self.answer(target, Some(shape))?.of(question, at))
    }

    /// `document [FORMAT JSON], path [PASSING value AS name, …]`
    fn question(&mut self) -> Result<Question, SqlError> {
        let document = self.formatted()?;
        self.expect_symbol(Symbol::Comma, ",")?;
        let path = self.expr()?;
        Ok(Question {
            document,
            path,
            variables: self.passing()?,
        })
    }

    /// `value [FORMAT JSON]`
    fn formatted(&mut self) -> Result<Expr, SqlError> {
        let value = self.expr()?;
        self.format()?;
        Ok(value)
    }

    /// `[FORMAT JSON]`, which says that a column is a document as it is found.
    fn format(&mut self) -> Result<Option<Shape>, SqlError> {
        if !self.eat("format") {
            return Ok(None);
        }
        self.expect("json")?;
        Ok(Some(Shape::PLAIN))
    }

    /// `[PASSING value AS name, …]`, as an object.
    fn passing(&mut self) -> Result<Expr, SqlError> {
        let at = self.at();
        if !self.eat("passing") {
            return Ok(text("{}", at));
        }
        let fields = self.list(|parser| {
            let value = parser.formatted()?;
            parser.expect("as")?;
            let at = parser.at();
            Ok([text(&parser.label()?, at), value])
        })?;
        let fields = fields.into_iter().flatten().collect();
        Ok(called(JsonFunction::BuildObject.name(), fields, at))
    }

    /// `[RETURNING type [FORMAT JSON]]`
    fn returned_type(&mut self) -> Result<Option<Target>, SqlError> {
        if !self.eat("returning") {
            return Ok(None);
        }
        let target = self.target()?;
        self.format()?;
        Ok(Some(target))
    }

    /// A type of values.
    fn target(&mut self) -> Result<Target, SqlError> {
        let at = self.at();
        let first = self.next;
        let given = self.postfix_type()?;
        let is_value = matches!(given, Type::Value(_));
        let spelt = self.written_since(first).filter(|_| is_value);
        let spelt = spelt.map(super::gql_spelling);
        let spelt = spelt.ok_or_else(|| SqlError::unsupported(Construct::Expression, at))?;
        Ok(Target { given, spelt })
    }

    /// `[{WITHOUT | WITH [CONDITIONAL | UNCONDITIONAL]} [ARRAY] WRAPPER]
    /// [{KEEP | OMIT} QUOTES [ON SCALAR STRING]]`
    fn shape(&mut self) -> Result<Option<Shape>, SqlError> {
        let wrapped = if self.eat("without") {
            Some("never")
        } else if self.eat("with") {
            let is_conditional = self.eat("conditional");
            if !is_conditional {
                self.eat("unconditional");
            }
            Some(if is_conditional { "several" } else { "always" })
        } else {
            None
        };
        if wrapped.is_some() {
            self.eat("array");
            self.expect("wrapper")?;
        }
        let error = self.error("KEEP");
        let quotes = if self.eat("keep") {
            Some("keep")
        } else if self.eat("omit") {
            Some("omit")
        } else {
            None
        };
        if quotes.is_some() {
            self.expect("quotes")?;
            if self.eat("on") {
                self.expect("scalar")?;
                self.expect("string")?;
            }
        }
        let shape = Shape {
            wrapped: wrapped.unwrap_or(Shape::PLAIN.wrapped),
            quotes: quotes.unwrap_or(Shape::PLAIN.quotes),
        };
        // What is in an array keeps its quotes.
        if shape.wrapped != Shape::PLAIN.wrapped && shape.quotes != Shape::PLAIN.quotes {
            return Err(error);
        }
        Ok((wrapped.is_some() || quotes.is_some()).then_some(shape))
    }

    /// `[… ON EMPTY] [… ON ERROR]` after what else is said of a `target` that has this `shape`.
    fn answer(&mut self, target: Target, shape: Option<Shape>) -> Result<Answer, SqlError> {
        let at = self.at();
        let mut on_empty = None;
        let mut on_error = None;
        if let Some(instead) = self.instead(&target, shape)? {
            self.expect("on")?;
            if self.eat("empty") {
                on_empty = Some(instead);
                on_error = self.instead(&target, shape)?;
                if on_error.is_some() {
                    self.expect("on")?;
                    self.expect("error")?;
                }
            } else {
                self.expect("error")?;
                on_error = Some(instead);
            }
        }
        Ok(Answer {
            target,
            shape,
            on_empty: on_empty.unwrap_or_else(|| Instead::null(at)),
            on_error: on_error.unwrap_or_else(|| Instead::null(at)),
        })
    }

    /// `[ERROR | NULL | DEFAULT value]`, and of `JSON_QUERY` also `EMPTY [ARRAY | OBJECT]`, in
    /// place of a `target`.
    fn instead(
        &mut self,
        target: &Target,
        shape: Option<Shape>,
    ) -> Result<Option<Instead>, SqlError> {
        let at = self.at();
        if shape.is_some() && self.eat("empty") {
            if self.eat("object") {
                return Ok(Some(Instead::of(text("{}", at))));
            }
            self.eat("array");
            let is_list = matches!(target.given, Type::Value(ValueType::List { .. }));
            let empty = if is_list { "{}" } else { "[]" };
            return Ok(Some(Instead::of(text(empty, at))));
        }
        if self.eat("error") {
            return Ok(Some(Instead::error(at)));
        }
        if self.eat("null") {
            return Ok(Some(Instead::null(at)));
        }
        if self.eat("default") {
            return Ok(Some(Instead::of(self.expr()?)));
        }
        Ok(None)
    }

    /// `[{TRUE | FALSE | UNKNOWN | ERROR} ON ERROR]`
    fn unless_found(&mut self) -> Result<Instead, SqlError> {
        let at = self.at();
        let instead = if self.eat("true") {
            Instead::of(literal(Value::Bool(true), at))
        } else if self.eat("false") {
            Instead::of(literal(Value::Bool(false), at))
        } else if self.eat("unknown") {
            Instead::null(at)
        } else if self.eat("error") {
            Instead::error(at)
        } else {
            return Ok(Instead::of(literal(Value::Bool(false), at)));
        };
        self.expect("on")?;
        self.expect("error")?;
        Ok(instead)
    }
}

fn text_type() -> ValueType {
    ValueType::String {
        min_length: None,
        max_length: None,
    }
}

const fn literal(value: Value, at: Location) -> Expr {
    let kind = ExprKind::Literal(value);
    Expr { kind, at }
}

fn text(text: &str, at: Location) -> Expr {
    literal(Value::Text(text.to_owned()), at)
}

fn cast(value: Expr, target: Type) -> Expr {
    let at = value.at;
    let kind = ExprKind::Cast(Box::new(value), target);
    Expr { kind, at }
}

/// The function called `name` of `args`.
fn called(name: &str, args: Vec<Expr>, at: Location) -> Expr {
    let kind = ExprKind::Function(Function::plain(at, Spelling::Call, name, args));
    Expr { kind, at }
}

/// The column called `name` of `table`.
fn column(table: &str, name: &str, at: Location) -> Expr {
    let table = Some(Qualifier::implied(table));
    let column = Name::quoted(name);
    let kind = ExprKind::Column { table, column };
    Expr { kind, at }
}
