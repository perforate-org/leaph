//! The calls that SQL writes with words between their arguments.

use leaph_gql::Value;
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::PostgresFunction;

use super::{Level, Parser, SYSTEM, operated};
use crate::error::{Construct, SqlError};
use crate::syntax::ast::{Branch, Expr, ExprKind, Function, Negation, Operator, Spelling, Type};
use crate::syntax::lexer::{Kind, Symbol};
use crate::{Location, Setting};

/// The name of an argument and what it is where it is not given, if it need not be.
type Known = (&'static str, Option<fn() -> Value>);

const ZERO: Option<fn() -> Value> = Some(|| Value::Int64(0));
const NO: Option<fn() -> Value> = Some(|| Value::Bool(false));
const YES: Option<fn() -> Value> = Some(|| Value::Bool(true));

/// The arguments of `make_interval`.
const PARTS: &[Known] = &[
    ("years", ZERO),
    ("months", ZERO),
    ("weeks", ZERO),
    ("days", ZERO),
    ("hours", ZERO),
    ("mins", ZERO),
    ("secs", ZERO),
];

/// The arguments of the functions of JSON documents that take a path.
const PATH: &[Known] = &[
    ("target", None),
    ("path", None),
    ("vars", Some(|| Value::Text("{}".to_owned()))),
    ("silent", NO),
];

/// Whether the function called `name` is one of ours that takes some by their names.
pub(super) fn is_by_name(name: &str) -> bool {
    !known(name).is_empty()
}

/// The arguments of the function called `name`, where they may be given by their names.
fn known(name: &str) -> &'static [Known] {
    match name {
        "make_interval" => PARTS,
        "jsonb_path_exists"
        | "jsonb_path_match"
        | "jsonb_path_query"
        | "jsonb_path_query_array"
        | "jsonb_path_query_first" => PATH,
        "jsonb_set" => &[
            ("jsonb_in", None),
            ("path", None),
            ("replacement", None),
            ("create_if_missing", YES),
        ],
        "jsonb_insert" => &[
            ("jsonb_in", None),
            ("path", None),
            ("replacement", None),
            ("insert_after", NO),
        ],
        _ => &[],
    }
}

/// What a document that is built has of a NULL.
#[derive(Clone, Copy)]
enum OnNull {
    /// A `null`.
    Null,
    /// Nothing.
    Absent,
}

/// A function and its arguments, in the order that it takes them.
pub(super) type Spoken = (&'static str, Vec<Expr>);

impl Parser<'_> {
    /// The arguments of the function called `name` up to the `)` after them, if it is one that
    /// has words between them. The `(` before them has been read.
    pub(super) fn spoken(&mut self, name: &str) -> Result<Option<Spoken>, SqlError> {
        let (name, args) = match name {
            "extract" => ("extract", self.extracted()?),
            "overlay" => ("overlay", self.covered()?),
            "position" => ("position", self.sought()?),
            "substring" => ("substring", self.cut_out()?),
            "trim" => self.trimmed()?,
            "json_array" => self.json_array()?,
            "json_object" => self.json_object()?,
            "current_schemas" => ("current_schemas", self.searched()?),
            _ => return Ok(None),
        };
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(Some((name, args)))
    }

    /// `whether the system's own counts`: an array of the schemas that names are looked for in, with
    /// NULL for one that is none of them, and that NULL, which is to be taken out.
    fn searched(&mut self) -> Result<Vec<Expr>, SqlError> {
        let at = self.at();
        let of = |kind| Expr { kind, at };
        let with = self.expr()?;
        let system = of(ExprKind::Literal(Value::Text(SYSTEM.to_owned())));
        let system = ExprKind::Case {
            operand: None,
            whens: vec![Branch {
                at,
                test: with,
                result: system,
            }],
            otherwise: None,
        };
        let own = ExprKind::Parameter(Setting::Schemas.parameter().to_owned());
        let own = ExprKind::Cast(
            Box::new(of(own)),
            Type::Value(Setting::Schemas.value_type()),
        );
        let system = of(ExprKind::Array(vec![of(system)]));
        let all = ExprKind::Binary(Box::new(system), Operator::Concat, Box::new(of(own)));
        let none = of(ExprKind::Literal(Value::Null));
        Ok(vec![of(all), none])
    }

    /// Whether the next argument is given by the name of what it is for.
    pub(super) fn is_given_by_name(&self) -> bool {
        matches!(self.kind(1), Kind::Symbol(Symbol::Arrow))
    }

    /// `name => value, …`, the arguments of `function` after the first `count`, in the order that
    /// it takes them and with what is not given.
    pub(super) fn by_name(&mut self, function: &str, count: usize) -> Result<Vec<Expr>, SqlError> {
        let at = self.at();
        let known = known(function).get(count..).unwrap_or_default();
        let mut args: Vec<_> = known.iter().map(|_| None).collect();
        self.list(|parser| {
            let error = parser.error("the name of an argument");
            let name = parser.name()?;
            let place = known.iter().position(|(known, _)| *known == name);
            let arg = place.and_then(|place| args.get_mut(place));
            let arg = arg.filter(|arg| arg.is_none()).ok_or(error)?;
            parser.expect_symbol(Symbol::Arrow, "=>")?;
            *arg = Some(parser.expr()?);
            Ok(())
        })?;
        let omitted = |of: fn() -> Value| Expr {
            kind: ExprKind::Literal(of()),
            at,
        };
        let args = args.into_iter().zip(known);
        let args = args.map(|(given, (_, other))| given.or_else(|| other.map(omitted)));
        let args: Option<_> = args.collect();
        args.ok_or_else(|| self.error("all arguments"))
    }

    /// `[value, …] [NULL | ABSENT ON NULL] [RETURNING json | jsonb]`
    fn json_array(&mut self) -> Result<Spoken, SqlError> {
        let args = if self.is_symbol(Symbol::Close) || self.is_word(0, "returning") {
            Vec::new()
        } else {
            self.list(Self::expr)?
        };
        Ok(match self.json_ending()? {
            Some(OnNull::Null) => (JsonFunction::BuildArray.name(), args),
            Some(OnNull::Absent) | None => (JsonFunction::BuildFullArray.name(), args),
        })
    }

    /// `[key {: | VALUE} value, …] [NULL | ABSENT ON NULL] [RETURNING json | jsonb]`, or the
    /// arrays of texts that the function of this name takes.
    fn json_object(&mut self) -> Result<Spoken, SqlError> {
        let mut args = Vec::new();
        if !self.is_symbol(Symbol::Close) && !self.is_word(0, "returning") {
            args.push(self.expr()?);
            if !self.is_field() {
                if self.eat_symbol(Symbol::Comma) {
                    args.push(self.expr()?);
                }
                return Ok((JsonFunction::OfTexts.name(), args));
            }
            self.bump();
            args.push(self.expr()?);
            while self.eat_symbol(Symbol::Comma) {
                args.push(self.expr()?);
                if !self.is_field() {
                    return Err(self.error(":"));
                }
                self.bump();
                args.push(self.expr()?);
            }
        }
        Ok(match self.json_ending()? {
            Some(OnNull::Absent) => (JsonFunction::BuildFullObject.name(), args),
            Some(OnNull::Null) | None => (JsonFunction::BuildObject.name(), args),
        })
    }

    /// Whether what comes next is between a key and its value.
    fn is_field(&self) -> bool {
        self.is_symbol(Symbol::Colon) || self.is_word(0, "value")
    }

    /// `[NULL | ABSENT ON NULL] [WITHOUT UNIQUE [KEYS]] [RETURNING json | jsonb]`
    fn json_ending(&mut self) -> Result<Option<OnNull>, SqlError> {
        let on_null = if self.eat("null") {
            Some(OnNull::Null)
        } else if self.eat("absent") {
            Some(OnNull::Absent)
        } else {
            None
        };
        if on_null.is_some() {
            self.expect("on")?;
            self.expect("null")?;
        }
        self.many_of_a_key()?;
        if self.eat("returning") && !self.eat("json") {
            self.expect("jsonb")?;
        }
        Ok(on_null)
    }

    /// `[WITHOUT UNIQUE [KEYS]]`: an object may have a key twice, of which the last counts.
    fn many_of_a_key(&mut self) -> Result<(), SqlError> {
        if self.eat("without") {
            self.expect("unique")?;
            self.eat("keys");
        }
        Ok(())
    }

    /// `[VALUE | SCALAR | ARRAY | OBJECT]` after `value IS [NOT] JSON`
    pub(super) fn is_json(
        &mut self,
        value: Expr,
        negation: Negation,
    ) -> Result<ExprKind, SqlError> {
        let at = value.at;
        let mut args = vec![value];
        if !self.eat("value") {
            let mut kinds = ["scalar", "array", "object"].into_iter();
            args.extend(kinds.find(|kind| self.eat(kind)).map(|kind| Expr {
                kind: ExprKind::Literal(Value::Text(kind.to_owned())),
                at,
            }));
        }
        self.many_of_a_key()?;
        let is_json = operated(at, JsonFunction::IsDocument.name(), args);
        self.unless(is_json, negation)
    }

    /// `truth`, or that it is not so.
    fn unless(&mut self, truth: Expr, negation: Negation) -> Result<ExprKind, SqlError> {
        Ok(match negation {
            Negation::Plain => truth.kind,
            Negation::Negated => {
                self.grow(1)?;
                ExprKind::Not(Box::new(truth))
            }
        })
    }

    /// `pattern [ESCAPE escape]` after `left [NOT] SIMILAR TO`.
    pub(super) fn similar(
        &mut self,
        (at, left): (Location, Expr),
        negation: Negation,
    ) -> Result<ExprKind, SqlError> {
        self.expect("to")?;
        let mut args = vec![left, self.operation(Level::Other)?];
        if self.eat("escape") {
            args.push(self.operation(Level::Other)?);
        }
        let similar = operated(at, PostgresFunction::Similar.name(), args);
        self.unless(similar, negation)
    }

    /// `OVERLAPS (start, end)` after `(start, end)`.
    pub(super) fn overlapping(&mut self, one: Expr) -> Result<Expr, SqlError> {
        let at = self.at();
        self.bump();
        let place = one.at;
        let other = self.operation(Level::Other)?;
        let (ExprKind::Tuple(mut ends), ExprKind::Tuple(others)) = (one.kind, other.kind) else {
            return Err(SqlError::unsupported(Construct::Expression, at));
        };
        ends.extend(others);
        self.grow(1)?;
        let name = PostgresFunction::Overlaps.name();
        let function = Function::plain(place, Spelling::Call, name, ends);
        Ok(Expr {
            kind: ExprKind::Function(function),
            at: place,
        })
    }

    /// `field FROM when`
    fn extracted(&mut self) -> Result<Vec<Expr>, SqlError> {
        let at = self.at();
        let field = if let Kind::Text(field) = self.kind(0) {
            let field = field.clone();
            self.bump();
            field
        } else {
            self.label()?
        };
        self.expect("from")?;
        let kind = ExprKind::Literal(Value::Text(field));
        Ok(vec![Expr { kind, at }, self.expr()?])
    }

    /// `text PLACING by FROM first [FOR count]`, or the same with commas.
    fn covered(&mut self) -> Result<Vec<Expr>, SqlError> {
        let mut args = self.list(Self::expr)?;
        if args.len() > 1 {
            return Ok(args);
        }
        self.expect("placing")?;
        args.push(self.expr()?);
        self.expect("from")?;
        args.push(self.expr()?);
        if self.eat("for") {
            args.push(self.expr()?);
        }
        Ok(args)
    }

    /// `part IN text`
    fn sought(&mut self) -> Result<Vec<Expr>, SqlError> {
        let part = self.operation(Level::Other)?;
        self.expect("in")?;
        Ok(vec![self.expr()?, part])
    }

    /// `text [FROM first] [FOR count]`, or the same with commas.
    fn cut_out(&mut self) -> Result<Vec<Expr>, SqlError> {
        let mut args = self.list(Self::expr)?;
        if args.len() > 1 {
            return Ok(args);
        }
        let mut count = None;
        if self.eat("for") {
            count = Some(self.expr()?);
        }
        let at = self.at();
        if self.eat("from") {
            args.push(self.expr()?);
        } else if count.is_some() {
            let kind = ExprKind::Literal(Value::Int64(1));
            args.push(Expr { kind, at });
        }
        if count.is_none() && self.eat("for") {
            count = Some(self.expr()?);
        }
        args.extend(count);
        Ok(args)
    }

    /// `[BOTH | LEADING | TRAILING] [letters] [FROM] text`, or `text, letters`.
    fn trimmed(&mut self) -> Result<(&'static str, Vec<Expr>), SqlError> {
        let name = if self.eat("leading") {
            "ltrim"
        } else if self.eat("trailing") {
            "rtrim"
        } else {
            self.eat("both");
            "btrim"
        };
        if self.eat("from") {
            return Ok((name, self.list(Self::expr)?));
        }
        let mut args = self.list(Self::expr)?;
        if self.eat("from") {
            let letters = args;
            args = self.list(Self::expr)?;
            args.extend(letters);
        }
        Ok((name, args))
    }
}
