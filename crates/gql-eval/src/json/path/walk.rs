//! What a path finds in a document.

use std::cell::Cell;
use std::cmp::Ordering;

use leaph_decimal::Decimal;
use leaph_gql::ast::CmpOp;
use leaph_gql::value::json::{Json, JsonRef, Node};

use super::{Chain, Head, Level, Method, Mode, Path, Predicate, Reckoning, Sign, Step};
use crate::json::{INVALID, kind};
use crate::scalar::ExprEvaluationError;

/// How far apart the ids of objects that are not of the document are.
const MADE: i64 = 10_000_000_000;

/// Whether a path that does not fit the document is told of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::json) enum Faults {
    /// It makes the whole an error.
    Told,
    /// It ends what is found, or makes it a NULL.
    Silent,
}

/// Why no more is looked for.
enum Stop {
    /// One was wanted, and is found.
    Enough,
    /// The path does not fit the document.
    Fault,
    /// The path cannot be walked at all.
    Broken(ExprEvaluationError),
}

/// Where what is found goes.
enum Sink {
    /// All of it is kept.
    All(Vec<Json>),
    /// The first is enough.
    First,
}

/// What an `@` and a `last` stand for.
#[derive(Clone, Copy)]
struct Scope<'v> {
    current: JsonRef<'v>,
    /// How many values the array around has.
    count: usize,
    /// What becomes of a step that a value is not for.
    unfit: Unfit,
}

/// What becomes of a value that has not what a step is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unfit {
    /// Nothing is found in it.
    Passed,
    /// The path does not fit the document.
    Fault,
}

impl Unfit {
    const fn nothing(self) -> Result<(), Stop> {
        match self {
            Self::Passed => Ok(()),
            Self::Fault => Err(Stop::Fault),
        }
    }
}

/// Whether an array stands for its values where a step is not for arrays.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Arrays {
    Unwrapped,
    Kept,
}

/// The walk of a path through a document.
pub(in crate::json) struct Walk<'d> {
    path: &'d Path,
    root: JsonRef<'d>,
    /// The object of the values that the names of the path stand for.
    variables: Option<JsonRef<'d>>,
    /// How many objects that are not of the document have told their fields.
    made: Cell<i64>,
}

impl<'d> Walk<'d> {
    pub(in crate::json) const fn new(
        path: &'d Path,
        root: JsonRef<'d>,
        variables: Option<JsonRef<'d>>,
    ) -> Self {
        Self {
            path,
            root,
            variables,
            made: Cell::new(0),
        }
    }

    /// All that the path finds; under [`Faults::Silent`], all up to where it does not fit.
    pub(in crate::json) fn all(&self, faults: Faults) -> Result<Vec<Json>, ExprEvaluationError> {
        match self.walked() {
            (found, Ok(()) | Err(Stop::Enough)) => Ok(found),
            (found, Err(Stop::Fault)) if faults == Faults::Silent => Ok(found),
            (_, Err(Stop::Fault)) => Err(INVALID),
            (_, Err(Stop::Broken(error))) => Err(error),
        }
    }

    /// All that the path finds, if it fits.
    pub(in crate::json) fn whole(&self) -> Result<Option<Vec<Json>>, ExprEvaluationError> {
        match self.walked() {
            (found, Ok(()) | Err(Stop::Enough)) => Ok(Some(found)),
            (_, Err(Stop::Fault)) => Ok(None),
            (_, Err(Stop::Broken(error))) => Err(error),
        }
    }

    /// What the path finds, and whether it comes to its end.
    fn walked(&self) -> (Vec<Json>, Result<(), Stop>) {
        let mut sink = Sink::All(Vec::new());
        let walked = self.chain(&self.path.chain, self.scope(), &mut sink);
        let found = match sink {
            Sink::All(found) => found,
            Sink::First => Vec::new(),
        };
        (found, walked)
    }

    /// Whether the path finds anything, if it fits.
    pub(in crate::json) fn any(&self, faults: Faults) -> Result<Option<bool>, ExprEvaluationError> {
        match self.exists(&self.path.chain, self.scope()) {
            Ok(is_found) => Ok(Some(is_found)),
            Err(Stop::Fault) if faults == Faults::Silent => Ok(None),
            Err(Stop::Fault | Stop::Enough) => Err(INVALID),
            Err(Stop::Broken(error)) => Err(error),
        }
    }

    const fn scope(&self) -> Scope<'d> {
        Scope {
            current: self.root,
            count: 0,
            unfit: match self.path.mode {
                Mode::Lax => Unfit::Passed,
                Mode::Strict => Unfit::Fault,
            },
        }
    }

    /// Whether an array stands for its values.
    fn arrays(&self) -> Arrays {
        match self.path.mode {
            Mode::Lax => Arrays::Unwrapped,
            Mode::Strict => Arrays::Kept,
        }
    }

    /// Whether `chain` finds anything. A strict path is walked to its end, for it may not fit
    /// there.
    fn exists(&self, chain: &Chain, scope: Scope<'_>) -> Result<bool, Stop> {
        let mut sink = match self.path.mode {
            Mode::Lax => Sink::First,
            Mode::Strict => Sink::All(Vec::new()),
        };
        match self.chain(chain, scope, &mut sink) {
            Ok(()) => Ok(matches!(sink, Sink::All(found) if !found.is_empty())),
            Err(Stop::Enough) => Ok(true),
            Err(stop) => Err(stop),
        }
    }

    /// What `chain` finds.
    fn found(&self, chain: &Chain, scope: Scope<'_>) -> Result<Vec<Json>, Stop> {
        let mut sink = Sink::All(Vec::new());
        self.chain(chain, scope, &mut sink)?;
        match sink {
            Sink::All(found) => Ok(found),
            Sink::First => Ok(Vec::new()),
        }
    }

    /// What `chain` finds, and in place of an array its values if they stand for it.
    fn operand(&self, chain: &Chain, scope: Scope<'_>) -> Result<Vec<Json>, Stop> {
        let found = self.found(chain, scope)?;
        let is_plain = |one: &Json| !matches!(one.root().node(), Node::Array(_));
        if self.arrays() == Arrays::Kept || found.iter().all(is_plain) {
            return Ok(found);
        }
        let mut values = Vec::new();
        for one in found {
            match one.root().node() {
                Node::Array(items) => values.extend(items.map(JsonRef::to_json)),
                _ => values.push(one),
            }
        }
        Ok(values)
    }

    fn chain(&self, chain: &Chain, scope: Scope<'_>, sink: &mut Sink) -> Result<(), Stop> {
        let steps = &chain.steps;
        match &chain.head {
            Head::Root => self.go(steps, self.root, scope, sink),
            Head::Current => self.go(steps, scope.current, scope, sink),
            Head::Last => {
                let last = i64::try_from(scope.count).ok();
                let last = last.and_then(|count| count.checked_sub(1));
                let last = number(last.ok_or(Stop::Fault)?.into())?;
                self.go(steps, last.root(), scope, sink)
            }
            Head::Variable(name) => {
                let value = self.variables.and_then(|all| all.field(name));
                self.go(steps, value.ok_or(Stop::Broken(INVALID))?, scope, sink)
            }
            Head::Literal(value) => self.go(steps, value.root(), scope, sink),
            Head::Signed(sign, of) => {
                let is_asked = steps.is_empty() && matches!(sink, Sink::First);
                for one in self.operand(of, scope)? {
                    let value = match decimal(one.root())? {
                        Some(value) => value,
                        None if is_asked => continue,
                        None => return Err(Stop::Fault),
                    };
                    let value = match sign {
                        Sign::Plus => value,
                        Sign::Minus => -value,
                    };
                    self.go(steps, number(value)?.root(), scope, sink)?;
                }
                Ok(())
            }
            Head::Reckoned(left, reckoning, right) => {
                let (left, right) = (self.operand(left, scope)?, self.operand(right, scope)?);
                let (left, right) = (single(&left)?, single(&right)?);
                let value = match reckoning {
                    Reckoning::Sum => left.checked_add(right),
                    Reckoning::Difference => left.checked_sub(right),
                    Reckoning::Product => left.checked_mul(right),
                    Reckoning::Quotient => left.checked_div(right),
                    Reckoning::Remainder => left.checked_rem(right),
                };
                let value = number(value.map_err(|_| Stop::Fault)?)?;
                self.go(steps, value.root(), scope, sink)
            }
            Head::Truth(predicate) => {
                let value = self
                    .truth(predicate, scope)?
                    .map_or(Json::null(), Json::bool);
                self.go(steps, value.root(), scope, sink)
            }
        }
    }

    /// Goes on from `value` by `steps`.
    fn go(
        &self,
        steps: &[Step],
        value: JsonRef<'_>,
        scope: Scope<'_>,
        sink: &mut Sink,
    ) -> Result<(), Stop> {
        self.step(steps, value, scope, (self.arrays(), sink))
    }

    /// The same for each of `values`.
    fn each<'v>(
        &self,
        steps: &[Step],
        values: impl IntoIterator<Item = JsonRef<'v>>,
        scope: Scope<'_>,
        (arrays, sink): (Arrays, &mut Sink),
    ) -> Result<(), Stop> {
        let mut values = values.into_iter();
        values.try_for_each(|value| self.step(steps, value, scope, (arrays, &mut *sink)))
    }

    fn step(
        &self,
        steps: &[Step],
        value: JsonRef<'_>,
        scope: Scope<'_>,
        (arrays, sink): (Arrays, &mut Sink),
    ) -> Result<(), Stop> {
        let Some((step, rest)) = steps.split_first() else {
            return match sink {
                Sink::All(found) => {
                    found.push(value.to_json());
                    Ok(())
                }
                Sink::First => Err(Stop::Enough),
            };
        };

        // The step is for the values of an array, but not for those of an array in it.
        let is_for_arrays = match step {
            Step::Entries | Step::Places(_) | Step::Depths(..) => true,
            Step::Method(method) => matches!(method, Method::Size | Method::Type),
            Step::Field(_) | Step::Fields | Step::Filter(_) => false,
        };
        if let (Node::Array(items), Arrays::Unwrapped, false) =
            (value.node(), arrays, is_for_arrays)
        {
            return self.each(steps, items, scope, (Arrays::Kept, sink));
        }
        match step {
            Step::Field(key) => match value.field(key) {
                Some(value) => self.go(rest, value, scope, sink),
                None => scope.unfit.nothing(),
            },
            Step::Fields => match value.node() {
                Node::Object(fields) => {
                    let values = fields.map(|(_, value)| value);
                    self.each(rest, values, scope, (self.arrays(), sink))
                }
                _ => scope.unfit.nothing(),
            },
            Step::Entries => match value.node() {
                Node::Array(items) => self.each(rest, items, scope, (self.arrays(), sink)),
                _ if self.arrays() == Arrays::Unwrapped => self.go(rest, value, scope, sink),
                _ => scope.unfit.nothing(),
            },
            Step::Places(places) => self.places((places, rest), value, scope, sink),
            Step::Depths(from, to) => {
                // What one of them does not have another may.
                let scope = Scope {
                    unfit: Unfit::Passed,
                    ..scope
                };
                if *from == Level::At(0) {
                    self.go(rest, value, scope, sink)?;
                }
                below(1, value, &mut |level, value| {
                    let is_leaf = !matches!(value.node(), Node::Array(_) | Node::Object(_));
                    let level = Level::At(level);
                    let is_leaves = (*from, *to) == (Level::Last, Level::Last);
                    if (*from..=*to).contains(&level) || is_leaves && is_leaf {
                        self.go(rest, value, scope, sink)?;
                    }
                    Ok(level < *to)
                })
            }
            Step::Filter(predicate) => {
                let within = Scope {
                    current: value,
                    ..scope
                };
                match self.truth(predicate, within)? {
                    Some(true) => self.go(rest, value, scope, sink),
                    _ => Ok(()),
                }
            }
            Step::Method(method) => self.method((*method, rest), value, scope, sink),
        }
    }
    /// Goes on from the values at `places` of the array `value`, or of one that has only it.
    fn places(
        &self,
        (places, rest): (&[(Chain, Option<Chain>)], &[Step]),
        value: JsonRef<'_>,
        scope: Scope<'_>,
        sink: &mut Sink,
    ) -> Result<(), Stop> {
        let count = match value.node() {
            Node::Array(items) => Some(items.count()),
            _ => None,
        };
        if count.is_none() && self.arrays() == Arrays::Kept {
            return scope.unfit.nothing();
        }
        let within = Scope {
            count: count.unwrap_or(1),
            ..scope
        };
        let end = i64::try_from(within.count).map_err(|_| Stop::Fault)?;
        for (from, to) in places {
            let from = self.place(from, within)?;
            let to = to.as_ref().map_or(Ok(from), |to| self.place(to, within))?;
            let is_within = 0 <= from && from <= to && to < end;
            if !is_within && scope.unfit == Unfit::Fault {
                return Err(Stop::Fault);
            }
            let wanted = from.max(0)..to.saturating_add(1).min(end);
            for place in wanted {
                let one = match count {
                    Some(_) => value.item(place),
                    None => Some(value),
                };
                if let Some(one) = one {
                    self.go(rest, one, within, sink)?;
                }
            }
        }
        Ok(())
    }

    /// The place in an array that `chain` finds.
    fn place(&self, chain: &Chain, scope: Scope<'_>) -> Result<i64, Stop> {
        let place = single(&self.found(chain, scope)?)?.trunc().to_string();
        let place: i32 = place.parse().map_err(|_| Stop::Fault)?;
        Ok(place.into())
    }

    fn method(
        &self,
        (method, rest): (Method, &[Step]),
        value: JsonRef<'_>,
        scope: Scope<'_>,
        sink: &mut Sink,
    ) -> Result<(), Stop> {
        let of_number = |make: fn(Decimal) -> Decimal| {
            let value = decimal(value)?.ok_or(Stop::Fault)?;
            number(make(value))
        };
        let made = match method {
            Method::Type => Json::text(kind(value)),
            Method::Size => {
                let count = match value.node() {
                    Node::Array(items) => items.count(),
                    _ if self.arrays() == Arrays::Unwrapped => 1,
                    _ => return scope.unfit.nothing(),
                };
                Json::number(&count.to_string()).ok_or(Stop::Fault)?
            }
            Method::Abs => of_number(Decimal::abs)?,
            Method::Ceiling => of_number(Decimal::ceil)?,
            Method::Floor => of_number(Decimal::floor)?,
            Method::Double => match value.node() {
                Node::Number(_) => value.to_json(),
                Node::Text(text) => {
                    let float = text.trim().parse().ok().and_then(Decimal::from_f64);
                    number(float.ok_or(Stop::Fault)?)?
                }
                _ => return Err(Stop::Fault),
            },
            Method::KeyValue => return self.fields((value, rest), scope, sink),
        };
        self.go(rest, made.root(), scope, sink)
    }

    /// Goes on from an object of the `key`, the `value` and the `id` of the object for each field
    /// of the object `value`.
    fn fields(
        &self,
        (value, rest): (JsonRef<'_>, &[Step]),
        scope: Scope<'_>,
        sink: &mut Sink,
    ) -> Result<(), Stop> {
        let Node::Object(fields) = value.node() else {
            return Err(Stop::Fault);
        };
        // What tells it from the other objects: where it is in the document, or a number of its
        // own if it is not of that.
        let id = value.offset_in(self.root).unwrap_or_else(|| {
            self.made.set(self.made.get().saturating_add(1));
            self.made.get().saturating_mul(MADE)
        });
        let id = Json::number(&id.to_string()).ok_or(Stop::Fault)?;
        for (key, value) in fields {
            let key = Json::text(key);
            let field = [("id", id.root()), ("key", key.root()), ("value", value)];
            let field = Json::object(field).map_err(|_| Stop::Broken(INVALID))?;
            self.go(rest, field.root(), scope, sink)?;
        }
        Ok(())
    }

    /// Whether `predicate` is so, or `None` where that is unknown.
    fn truth(&self, predicate: &Predicate, scope: Scope<'_>) -> Result<Option<bool>, Stop> {
        match predicate {
            Predicate::All(all) => {
                // All are so where none is not.
                let not = |of| Ok(self.truth(of, scope)?.map(|is_so| !is_so));
                Ok(any_known(all.iter().map(not))?.map(|is_not| !is_not))
            }
            Predicate::Any(any) => any_known(any.iter().map(|of| self.truth(of, scope))),
            Predicate::Not(of) => Ok(self.truth(of, scope)?.map(|is_so| !is_so)),
            Predicate::IsUnknown(of) => Ok(Some(self.truth(of, scope)?.is_none())),
            Predicate::Exists(of) => known(self.exists(of, scope)),
            Predicate::Compared(left, op, right) => {
                let Some(left) = known(self.operand(left, scope))? else {
                    return Ok(None);
                };
                let right = known(self.operand(right, scope))?;
                Ok(right.and_then(|right| {
                    let pairs = left.iter().flat_map(|left| {
                        right
                            .iter()
                            .map(|right| compared(left.root(), *op, right.root()))
                    });
                    self.any_of(pairs)
                }))
            }
            Predicate::StartsWith(text, start) => {
                let Some(texts) = known(self.operand(text, scope))? else {
                    return Ok(None);
                };
                let start = self.found(start, scope)?;
                let start = start.first().map(|start| start.root().node());
                Ok(self.any_text(&texts, |text| match start {
                    Some(Node::Text(start)) => Some(text.starts_with(start)),
                    _ => None,
                }))
            }
            Predicate::Matches(text, pattern) => {
                let texts = known(self.operand(text, scope))?;
                Ok(texts
                    .and_then(|texts| self.any_text(&texts, |text| Some(pattern.is_match(text)))))
            }
        }
    }

    /// Whether `test` says so of one of `all`, which are to be texts.
    fn any_text(&self, all: &[Json], test: impl Fn(&str) -> Option<bool>) -> Option<bool> {
        self.any_of(all.iter().map(|one| match one.root().node() {
            Node::Text(text) => test(text),
            _ => None,
        }))
    }

    /// Whether one of `all` is so. A strict path has to know that of each.
    fn any_of(&self, all: impl Iterator<Item = Option<bool>>) -> Option<bool> {
        let mut any = Some(false);
        for one in all {
            match (one, self.path.mode) {
                (Some(true), Mode::Lax) => return Some(true),
                (None, Mode::Strict) => return None,
                (Some(true), Mode::Strict) => any = Some(true),
                (None, Mode::Lax) => any = None,
                (Some(false), _) => {}
            }
        }
        any
    }
}

/// Tells `each` of all that lies in `value`, at `level` and deeper as long as it says to go on.
fn below(
    level: u32,
    value: JsonRef<'_>,
    each: &mut impl FnMut(u32, JsonRef<'_>) -> Result<bool, Stop>,
) -> Result<(), Stop> {
    let mut tell = |value: JsonRef<'_>| {
        if each(level, value)? {
            below(level.saturating_add(1), value, each)?;
        }
        Ok(())
    };
    match value.node() {
        Node::Array(mut items) => items.try_for_each(tell),
        Node::Object(mut fields) => fields.try_for_each(|(_, value)| tell(value)),
        _ => Ok(()),
    }
}

/// Whether one of `all` is so, which are looked at up to the first that is.
fn any_known(all: impl Iterator<Item = Result<Option<bool>, Stop>>) -> Result<Option<bool>, Stop> {
    let mut any = Some(false);
    for one in all {
        match one? {
            Some(true) => return Ok(Some(true)),
            Some(false) => {}
            None => any = None,
        }
    }
    Ok(any)
}

/// `found`, or `None` where the path does not fit the document.
fn known<T>(found: Result<T, Stop>) -> Result<Option<T>, Stop> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(Stop::Fault) => Ok(None),
        Err(stop) => Err(stop),
    }
}

/// Whether `left` is to `right` as `op` says, if they can be compared.
fn compared(left: JsonRef<'_>, op: CmpOp, right: JsonRef<'_>) -> Option<bool> {
    let order = match (left.node(), right.node()) {
        (Node::Null, Node::Null) => Ordering::Equal,
        (Node::Null, _) | (_, Node::Null) => return Some(op == CmpOp::Ne),
        (Node::Bool(left), Node::Bool(right)) => left.cmp(&right),
        (Node::Number(left), Node::Number(right)) => left.cmp(&right),
        (Node::Text(left), Node::Text(right)) => left.cmp(right),
        _ => return None,
    };
    Some(match op {
        CmpOp::Eq => order.is_eq(),
        CmpOp::Ne => order.is_ne(),
        CmpOp::Lt => order.is_lt(),
        CmpOp::Le => order.is_le(),
        CmpOp::Gt => order.is_gt(),
        CmpOp::Ge => order.is_ge(),
    })
}

/// The number that `found` is, alone.
fn single(found: &[Json]) -> Result<Decimal, Stop> {
    match found {
        [one] => decimal(one.root())?.ok_or(Stop::Fault),
        _ => Err(Stop::Fault),
    }
}

/// The number that `value` is, if it is one.
fn decimal(value: JsonRef<'_>) -> Result<Option<Decimal>, Stop> {
    let Node::Number(value) = value.node() else {
        return Ok(None);
    };
    let value = match value.to_i64() {
        Some(value) => Ok(value.into()),
        None => value.to_string().parse(),
    };
    value
        .map(Some)
        .map_err(|_| Stop::Broken(ExprEvaluationError::NumericOverflow))
}

fn number(value: Decimal) -> Result<Json, Stop> {
    Json::number(&value.to_string()).ok_or(Stop::Broken(INVALID))
}
