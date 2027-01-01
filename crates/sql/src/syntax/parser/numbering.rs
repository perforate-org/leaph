//! Sequences: the statements that make, change and drop them, and the functions that ask them for
//! numbers.

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, Keyword, ValueType};
use leaph_gql::postgres::{Drawn, quoted_name};

use super::super::ast::{
    AlterSequence, CreateSequence, Expr, ExprKind, Function, Name, Operator, SequenceAction,
    Spelling, Type,
};
use super::super::lexer::{Kind, Symbol};
use super::Parser;
use crate::Effect;
use crate::catalog::{OWN_SCHEMA, name_parts};
use crate::error::{Construct, Location, SqlError};
use crate::numbering::{Asked, Recall};
use crate::schema::{Anew, End, Options, Recount};
use crate::views::Naming;

/// What may be said of a sequence that this front end does not read.
const UNREAD: &[&str] = &["cycle", "logged", "owner", "rename", "set"];

/// How many whole numbers `random` has to choose from at most: as many as there are of 64 bits with
/// a fraction, one by one.
const MOST_DRAWN: i64 = 1 << 53;

impl Parser<'_> {
    /// `[IF NOT EXISTS] name [AS type] [option …] [OWNED BY …]`, after `CREATE SEQUENCE`.
    pub(super) fn create_sequence(&mut self) -> Result<CreateSequence, SqlError> {
        let existing = self.if_not_exists()?;
        let mut create = CreateSequence {
            name: self.new_name()?.folded,
            existing,
            value_type: ValueType::Int64 {
                keyword: Keyword::new("INT64"),
            },
            options: Options::default(),
            owner: None,
        };
        loop {
            if let Some(value_type) = self.sequence_type()? {
                create.value_type = value_type;
            } else if self.eat("owned") {
                create.owner = self.owner()?;
            } else if !self.sequence_option(&mut create.options)? {
                return Ok(create);
            }
        }
    }

    /// `AS` and the type of the numbers of a sequence, if that is next.
    fn sequence_type(&mut self) -> Result<Option<ValueType>, SqlError> {
        let refused = self.unsupported(Construct::Clause);
        if !self.eat("as") {
            return Ok(None);
        }
        self.type_schema();
        let first = self.next;
        self.name()?;
        let value_type = self.value_type(first)?;
        let is_whole = matches!(
            value_type,
            ValueType::Int16 { .. } | ValueType::Int32 { .. } | ValueType::Int64 { .. }
        );
        is_whole.then_some(Some(value_type)).ok_or(refused)
    }

    /// `[IF EXISTS] name {AS type | option | RESTART [[WITH] number] | OWNED BY …} …`, after
    /// `ALTER SEQUENCE`.
    pub(super) fn alter_sequence(&mut self) -> Result<AlterSequence, SqlError> {
        let missing = self.if_exists();
        let name = self.own_name()?.folded;
        let first = self.next;
        let mut owners = Vec::new();
        let mut count = Recount::default();
        loop {
            let refused = self.unsupported(Construct::Clause);
            if self.eat("restart") {
                if count.restart.replace(self.restart()?).is_some() {
                    return Err(refused);
                }
            } else if self.eat("owned") {
                owners.push(SequenceAction::Owner(self.owner()?));
            } else if let Some(value_type) = self.sequence_type()? {
                count.value_type = Some(value_type);
            } else if !self.sequence_option(&mut count.options)? {
                break;
            }
        }
        if self.next == first {
            return Err(self.error("an option of the sequence"));
        }
        let restart = count.restart;
        count.restart = None;
        let is_counted = count != Recount::default();
        count.restart = restart;
        let mut actions = match restart {
            Some(anew) if !is_counted => vec![SequenceAction::Restart(anew.said())],
            None if !is_counted && !owners.is_empty() => Vec::new(),
            Some(_) | None => vec![SequenceAction::Count(count)],
        };
        actions.append(&mut owners);
        Ok(AlterSequence {
            name,
            missing,
            actions,
        })
    }

    /// `[[WITH] number]`, after `RESTART`.
    pub(super) fn restart(&mut self) -> Result<Anew, SqlError> {
        let is_said = self.eat("with")
            || matches!(self.kind(0), Kind::Number(_) | Kind::Symbol(Symbol::Minus));
        if is_said {
            self.whole_number().map(Anew::With)
        } else {
            Ok(Anew::First)
        }
    }

    /// `BY {[schema.]table.column | NONE}`, after `OWNED`.
    fn owner(&mut self) -> Result<Option<(Name, Name)>, SqlError> {
        self.expect("by")?;
        let is_none = self.is_word(0, "none") && !matches!(self.kind(1), Kind::Symbol(Symbol::Dot));
        if is_none {
            self.bump();
            return Ok(None);
        }
        self.own_column().map(Some)
    }

    /// Whether an option of how a sequence counts, or of how it is kept, came next: the former is
    /// noted in `options`, and the latter is up to the host.
    pub(super) fn sequence_option(&mut self, options: &mut Options) -> Result<bool, SqlError> {
        let refused = self.unsupported(Construct::Clause);
        if self.eat("no") {
            let place = if self.eat("minvalue") {
                &mut options.least
            } else if self.eat("maxvalue") {
                &mut options.most
            } else {
                return self.eat("cycle").then_some(true).ok_or(refused);
            };
            return place.replace(End::Usual).map_or(Ok(true), |_| Err(refused));
        }
        let least = self.eat("minvalue");
        if least || self.eat("maxvalue") {
            let end = End::At(self.whole_number()?);
            let place = if least {
                &mut options.least
            } else {
                &mut options.most
            };
            return place.replace(end).map_or(Ok(true), |_| Err(refused));
        }
        let place = if self.eat("cache") {
            let _kept = self.whole_number()?;
            return Ok(true);
        } else if self.eat("increment") {
            self.eat("by");
            &mut options.by
        } else if self.eat("start") {
            self.eat("with");
            &mut options.start
        } else if self.is_any(UNREAD) {
            return Err(refused);
        } else {
            return Ok(false);
        };
        if place.is_some() {
            return Err(refused);
        }
        *place = Some(self.whole_number()?);
        Ok(true)
    }

    /// An integer, which may have a sign.
    pub(super) fn whole_number(&mut self) -> Result<i64, SqlError> {
        let wrong = self.error("an integer");
        let sign = if self.eat_symbol(Symbol::Minus) {
            "-"
        } else {
            let _said = self.eat_symbol(Symbol::Plus);
            ""
        };
        let Kind::Number(number) = self.bump() else {
            return Err(wrong);
        };
        format!("{sign}{number}").parse().map_err(|_| wrong)
    }

    // ---- Functions ----

    /// `(least, most)`, after `random`: a whole number from the one to the other, both of which
    /// have to be there as such, by the number from 0 to 1 that is drawn without them.
    pub(super) fn random_between(&mut self, at: Location) -> Result<Expr, SqlError> {
        let refused = SqlError::unsupported(Construct::Function, at);
        self.expect_symbol(Symbol::Open, "(")?;
        let least = self.end_of_random()?;
        self.expect_symbol(Symbol::Comma, ",")?;
        let most = self.end_of_random()?;
        self.expect_symbol(Symbol::Close, ")")?;
        if least > most {
            return Err(SqlError::CrossedBounds);
        }
        let width = most
            .checked_sub(least)
            .and_then(|width| width.checked_add(1))
            .filter(|width| (1..=MOST_DRAWN).contains(width));
        let Some(width) = width else {
            return Err(refused);
        };
        self.drawn = self.drawn.saturating_add(1);
        let is_short = [least, most].map(i32::try_from).iter().all(Result::is_ok);
        let of = |kind| Expr { kind, at };
        let call = |name, args| ExprKind::Function(Function::plain(at, Spelling::Call, name, args));
        let binary = |left, op, right| {
            let op = Operator::Arithmetic(op);
            of(ExprKind::Binary(
                Box::new(of(left)),
                op,
                Box::new(of(right)),
            ))
        };
        let whole = |value, target| ExprKind::Cast(Box::new(value), Type::Value(target));
        let long = || ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        let short = ValueType::Int32 {
            keyword: Keyword::new("INT32"),
        };
        let number = |value| ExprKind::Literal(Value::Int64(value));
        let drawn = binary(call("random", Vec::new()), BinaryOp::Mul, number(width));
        let more = whole(of(call("floor", vec![drawn])), long());
        let drawn = binary(more, BinaryOp::Add, number(least));
        Ok(of(whole(drawn, if is_short { short } else { long() })))
    }

    /// An end of what `random` draws from.
    fn end_of_random(&mut self) -> Result<i64, SqlError> {
        let refused = self.unsupported(Construct::Function);
        let number = self.whole_number().map_err(|_| refused)?;
        Ok(number)
    }

    /// The call of `name`, whose arguments come next, if that is of a sequence: what a sequence is
    /// asked for has its names as an array in the first place, and of what it gave to the
    /// connection before there is a parameter.
    pub(super) fn numbering(
        &mut self,
        name: &str,
        at: Location,
    ) -> Result<Option<Function>, SqlError> {
        let args = match Asked::named(name) {
            None => return Ok(None),
            Some(Asked::Last) => {
                self.expect_symbol(Symbol::Close, ")")?;
                vec![self.recall(Vec::new(), at)]
            }
            Some(Asked::Current) => {
                let of = self.sequence()?;
                self.expect_symbol(Symbol::Close, ")")?;
                let texts = of.iter().map(text);
                let texts = texts.collect::<Option<_>>();
                let texts = texts.ok_or_else(|| SqlError::unsupported(Construct::Function, at))?;
                vec![self.recall(texts, at)]
            }
            Some(asked @ (Asked::Drawn | Asked::Kept)) => {
                let kind = ExprKind::Array(self.sequence()?);
                let mut args = vec![Expr { kind, at }];
                while self.eat_symbol(Symbol::Comma) {
                    args.push(self.expr()?);
                }
                self.expect_symbol(Symbol::Close, ")")?;
                if Drawn::named(name) == Some(Drawn::Set) && args.len() == 2 {
                    let kind = ExprKind::Literal(Value::Bool(true));
                    args.push(Expr { kind, at });
                }
                self.drawn = self.drawn.saturating_add(1);
                if asked == Asked::Drawn {
                    self.effect = Effect::Writes;
                }
                args
            }
        };
        Ok(Some(Function::plain(at, Spelling::Call, name, args)))
    }

    /// What names a sequence: its name, or that of a table and one of its columns, within
    /// `pg_get_serial_sequence`. That they are names goes without saying: `::regclass` is passed
    /// over.
    fn sequence(&mut self) -> Result<Vec<Expr>, SqlError> {
        let schema = self.next;
        self.type_schema();
        if self.is_word(0, "pg_get_serial_sequence")
            && matches!(self.kind(1), Kind::Symbol(Symbol::Open))
        {
            self.bump();
            self.bump();
            let table = self.expr()?;
            let table = self.with_schema(table);
            self.expect_symbol(Symbol::Comma, ",")?;
            let column = self.expr()?;
            self.expect_symbol(Symbol::Close, ")")?;
            return Ok(vec![table, column]);
        }
        self.next = schema;
        let at = self.at();
        let is_cast = matches!(self.kind(0), Kind::Text(_))
            && matches!(self.kind(1), Kind::Symbol(Symbol::Cast));
        if is_cast && let Kind::Text(name) = self.bump() {
            self.bump();
            self.type_schema();
            self.expect("regclass")?;
            let kind = ExprKind::Literal(Value::Text(name));
            return Ok(vec![self.with_schema(Expr { kind, at })]);
        }
        let name = self.expr()?;
        Ok(vec![self.with_schema(name)])
    }

    /// `name`, which says its schema where it is a text that does not and that is not `public`.
    fn with_schema(&self, name: Expr) -> Expr {
        let said = text(&name).and_then(|said| name_parts(&said));
        let own = match said.as_deref() {
            Some([own]) => Name::quoted(own),
            _ => return name,
        };
        match self.placed(None, &own, Naming::There) {
            Some((_, schema)) if schema != OWN_SCHEMA => {
                let whole = [&schema, &own.folded].map(|part| quoted_name(part));
                let kind = ExprKind::Literal(Value::Text(whole.join(".")));
                Expr { kind, at: name.at }
            }
            _ => name,
        }
    }

    /// The parameter that stands for the last number that the sequence which `names` name gave to
    /// the connection, or any did when there are none.
    fn recall(&mut self, names: Vec<String>, at: Location) -> Expr {
        let number = self.recalls.len().saturating_add(1);
        let parameter = format!("session.number.{number}");
        let kind = ExprKind::Parameter(parameter.clone());
        self.recalls.push((at, Recall { parameter, names }));
        Expr { kind, at }
    }

    /// The name of the sequence whose next number is the default that comes next, if one is.
    pub(super) fn default_sequence(&mut self) -> Result<Option<String>, SqlError> {
        let first = self.next;
        self.type_schema();
        if !self.is_word(0, "nextval") || !matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
            self.next = first;
            return Ok(None);
        }
        let refused = self.unsupported(Construct::Expression);
        self.bump();
        self.bump();
        let names = self.sequence()?;
        self.expect_symbol(Symbol::Close, ")")?;
        let name = match &*names {
            [name] => text(name).and_then(|name| self.named_in(&name)),
            _ => None,
        };
        name.map(Some).ok_or(refused)
    }

    /// What the host calls what the name `text` is of.
    fn named_in(&self, text: &str) -> Option<String> {
        let mut parts = name_parts(text)?;
        let name = Name::quoted(&parts.pop()?);
        let schema = parts.pop();
        let is_name = parts.is_empty();
        let placed = self.placed(schema.as_deref(), &name, Naming::There)?;
        is_name.then_some(placed.0.folded)
    }
}

/// What `expr` says, where it is a quoted text.
fn text(expr: &Expr) -> Option<String> {
    if let ExprKind::Literal(Value::Text(text)) = &expr.kind {
        return Some(text.clone());
    }
    None
}
