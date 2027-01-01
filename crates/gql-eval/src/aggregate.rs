//! How one aggregate function folds the rows of one group.
//!
//! The host groups the rows and evaluates the operands; an [`Accumulator`] decides which of them
//! count and what the group's value is. `NULL` operands are skipped by every function but
//! `COUNT(*)` and `COLLECT_LIST`, and a group with nothing left to fold is `NULL` (`0` for the
//! counts, an empty list for `COLLECT_LIST`).

mod pairs;

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;
use std::num::NonZeroU64;
use std::ops::{BitAnd, BitOr, BitXor};

use leaph_decimal::{ArithmeticError, Decimal, Sum};
use leaph_gql::Value;
use leaph_gql::ast::{AggregateFunc, BinaryOp, PairFunc};
use leaph_gql::value::cmp::order_values;
use leaph_gql::value::group_key::GroupKey;
use leaph_gql::value::vector::{VectorError, VectorSum};

use self::pairs::Pairs;
use crate::scalar::{ExprEvaluationError, cast_to_decimal, eval_binary_expr};
use crate::sort_order::{Incomparable, SortKey, compare_sort_keys, try_sort_by};

/// How far two percentile fractions of one group may differ, and how far outside `[0, 1]` one may
/// lie, before they count as different or out of range.
const FRACTION_TOLERANCE: f64 = 1e-9;

/// Why an aggregate has no value.
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "every host maps each cause to its own error and must notice a new one"
)]
pub enum AggregateError {
    /// Adding or dividing the operands failed.
    Arithmetic(ExprEvaluationError),
    /// An operand of a numeric aggregate is not a number.
    NotNumeric,
    /// An operand of an aggregate of bits is not an integer.
    NotInteger,
    /// A percentile fraction is `NULL`, NaN or infinite.
    FractionNotFinite,
    /// A percentile fraction lies outside `[0, 1]`.
    FractionOutOfRange,
    /// The percentile fraction differs between two rows of one group.
    FractionVaries,
    /// More rows than an `INT64` counts.
    TooManyRows,
    /// The aggregate's own `ORDER BY` met two keys it cannot order.
    Incomparable(Incomparable),
    /// This function takes no `ORDER BY` of its own.
    OrderByNotSupported(AggregateFunc),
}

impl fmt::Display for AggregateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Arithmetic(error) => write!(f, "aggregate: {error}"),
            Self::NotNumeric => write!(f, "aggregate: expected numeric value"),
            Self::NotInteger => write!(f, "aggregate: expected an integer"),
            Self::FractionNotFinite => write!(f, "aggregate: percentile fraction must be finite"),
            Self::FractionOutOfRange => {
                write!(f, "aggregate: percentile fraction must be in [0, 1]")
            }
            Self::FractionVaries => {
                write!(
                    f,
                    "aggregate: percentile fraction must be constant per group"
                )
            }
            Self::TooManyRows => write!(f, "aggregate: more rows than an INT64 counts"),
            Self::Incomparable(error) => write!(f, "aggregate: {error}"),
            Self::OrderByNotSupported(func) => {
                write!(f, "aggregate: {func:?} takes no ORDER BY")
            }
        }
    }
}

impl std::error::Error for AggregateError {}

impl From<ExprEvaluationError> for AggregateError {
    fn from(error: ExprEvaluationError) -> Self {
        Self::Arithmetic(error)
    }
}

impl From<Incomparable> for AggregateError {
    fn from(error: Incomparable) -> Self {
        Self::Incomparable(error)
    }
}

/// One row's operands, evaluated only as far as the aggregate reads them: a row whose value is
/// `NULL` never has its fraction or sort keys evaluated, so an error in those does not surface.
pub trait Operands {
    /// What evaluating an operand can fail with.
    type Error: From<AggregateError>;

    /// The aggregated value.
    ///
    /// # Errors
    ///
    /// Returns the host's error when the expression cannot be evaluated.
    fn value(&self) -> Result<Value, Self::Error>;

    /// What is read beside the value: the fraction of `PERCENTILE_CONT` and `PERCENTILE_DISC`, and
    /// the `x` of a pair.
    ///
    /// # Errors
    ///
    /// Returns the host's error when the expression cannot be evaluated.
    fn second(&self) -> Result<Value, Self::Error>;

    /// The keys of the aggregate's own `ORDER BY`, in its order.
    ///
    /// # Errors
    ///
    /// Returns the host's error when an expression cannot be evaluated.
    fn sort_keys(&self) -> Result<Vec<Value>, Self::Error>;

    /// Takes note of `value`, which a `DISTINCT` aggregate remembers until it is finished: each that
    /// it had not folded before, so there may be as many as rows.
    ///
    /// # Errors
    ///
    /// Returns the host's error when it has no room for it. Without it, there is room for all.
    fn remember(&self, _value: &Value) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// What an aggregate does with a value it has already folded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a set quantifier is ALL or DISTINCT"
)]
pub enum Duplicates {
    /// `ALL`: every row counts.
    Keep,
    /// `DISTINCT`: each value counts once.
    Drop,
}

/// The values already folded, kept only under `DISTINCT`.
#[derive(Clone, Debug)]
enum Seen {
    Untracked,
    Values(HashSet<GroupKey>),
}

impl Seen {
    fn new(duplicates: Duplicates) -> Self {
        match duplicates {
            Duplicates::Keep => Self::Untracked,
            Duplicates::Drop => Self::Values(HashSet::new()),
        }
    }

    /// How many of the `times` that `value` of `row` came count, if any does; remembers it when one
    /// does, and tells `row` of that.
    fn admits<O: Operands>(
        &mut self,
        row: &O,
        value: &Value,
        times: NonZeroU64,
    ) -> Result<Option<NonZeroU64>, O::Error> {
        match self {
            Self::Untracked => Ok(Some(times)),
            Self::Values(values) => {
                if !values.insert(GroupKey::new(value.clone())) {
                    return Ok(None);
                }
                row.remember(value)?;
                Ok(Some(NonZeroU64::MIN))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Count(i64);

impl Count {
    fn add(&mut self, times: NonZeroU64) -> Result<(), AggregateError> {
        self.0 = self
            .0
            .checked_add_unsigned(times.get())
            .ok_or(AggregateError::TooManyRows)?;
        Ok(())
    }

    /// Of the rows of both.
    fn joined(mut self, more: Self) -> Result<Self, AggregateError> {
        if let Some(more) = NonZeroU64::new(more.0.unsigned_abs()) {
            self.add(more)?;
        }
        Ok(self)
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "the count only weighs a floating-point mean"
    )]
    fn as_f64(self) -> f64 {
        self.0 as f64
    }
}

/// The value kept by `MIN` and `MAX`.
#[derive(Clone, Copy, Debug)]
enum Extreme {
    Min,
    Max,
}

impl Extreme {
    /// The one of two values that stays, the first where none is better.
    fn joined<'v>(self, kept: Option<&'v Value>, other: Option<&'v Value>) -> Option<&'v Value> {
        let is_better = match (kept, other) {
            (Some(kept), Some(other)) => self.prefers(other, kept),
            (kept, _) => kept.is_none(),
        };
        if is_better { other } else { kept }
    }

    /// Whether `candidate` replaces `kept`. A value that does not compare with it never does.
    fn prefers(self, candidate: &Value, kept: &Value) -> bool {
        let wanted = match self {
            Self::Min => Ordering::Less,
            Self::Max => Ordering::Greater,
        };
        order_values(candidate, kept) == Some(wanted)
    }
}

/// What the squared deviations are divided by.
#[derive(Clone, Copy, Debug)]
enum Over {
    Sample,
    Population,
}

/// How far the values are from their mean.
#[derive(Clone, Copy, Debug)]
enum Spread {
    /// The mean square.
    Variance(Over),
    /// Its root.
    Deviation(Over),
}

/// Which bits of integers are kept.
#[derive(Clone, Copy, Debug)]
enum Bits {
    And,
    Or,
    Xor,
}

/// `value`, if it is an integer that those of 128 bits have.
fn integer(value: &Value) -> Option<i128> {
    let unsigned = || i128::try_from(value.as_u128()?).ok();
    value.as_i128().or_else(unsigned)
}

impl Bits {
    /// Those of `one` and `other`, in their type if they are of one, or
    /// `None` where one is no integer.
    fn of(self, one: &Value, other: &Value) -> Option<Value> {
        macro_rules! alike {
            ($($kind:ident),*) => {
                match (one, other) {
                    $((Value::$kind(one), Value::$kind(other)) => {
                        Some(Value::$kind(self.put(*one, *other)))
                    })*
                    _ => {
                        let bits = self.put(integer(one)?, integer(other)?);
                        let narrow = i64::try_from(bits).map(Value::Int64);
                        Some(narrow.unwrap_or(Value::Int128(bits)))
                    }
                }
            };
        }
        alike!(
            Int8, Int16, Int32, Int64, Int128, Uint8, Uint16, Uint32, Uint64, Uint128
        )
    }

    fn put<T>(self, one: T, other: T) -> T
    where
        T: BitAnd<Output = T> + BitOr<Output = T> + BitXor<Output = T>,
    {
        match self {
            Self::And => one & other,
            Self::Or => one | other,
            Self::Xor => one ^ other,
        }
    }

    /// Those of what is kept of some rows and of `more`.
    fn joined(self, kept: Option<&Value>, more: Option<&Value>) -> Option<Value> {
        match (kept, more) {
            (Some(kept), Some(more)) => self.of(kept, more),
            (kept, more) => kept.or(more).cloned(),
        }
    }

    /// What `times` rows of `value` come to.
    fn repeated(self, value: &Value, times: NonZeroU64) -> Option<Value> {
        match self {
            // Each second one takes back what the one before it did.
            Self::Xor if times.get() % 2 == 0 => self.of(value, value),
            // One that is no integer is found out here.
            Self::And | Self::Or | Self::Xor => Self::Or.of(value, value),
        }
    }
}

/// Welford's running mean and sum of squared deviations.
#[derive(Clone, Copy, Debug, Default)]
struct Moments {
    count: Count,
    mean: f64,
    squares: f64,
}

impl Moments {
    fn add(&mut self, x: f64, times: NonZeroU64) -> Result<(), AggregateError> {
        let mut added = Count::default();
        added.add(times)?;
        let added = added.as_f64();
        self.count.add(times)?;
        let before = x - self.mean;
        self.mean += before * added / self.count.as_f64();
        self.squares += before * (x - self.mean) * added;
        Ok(())
    }

    /// Those of the values of both.
    fn joined(self, more: Self) -> Result<Self, AggregateError> {
        if self.count.0 == 0 {
            return Ok(more);
        }
        let count = self.count.joined(more.count)?;
        let apart = more.mean - self.mean;
        let share = more.count.as_f64() / count.as_f64();
        Ok(Self {
            count,
            mean: self.mean + apart * share,
            squares: self.squares + more.squares + apart * apart * share * self.count.as_f64(),
        })
    }

    fn spread(self, spread: Spread) -> Value {
        let (Spread::Variance(over) | Spread::Deviation(over)) = spread;
        let divisor = match over {
            Over::Sample => self.count.as_f64() - 1.0,
            Over::Population => self.count.as_f64(),
        };
        if divisor <= 0.0 {
            return Value::Null;
        }
        let variance = self.squares / divisor;
        if variance < 0.0 || !variance.is_finite() {
            return Value::Null;
        }
        Value::Float64(match spread {
            Spread::Variance(_) => variance,
            Spread::Deviation(_) => variance.sqrt(),
        })
    }
}

/// What `SUM` and `AVG` have added up.
#[derive(Clone, Debug)]
enum Total {
    Empty,
    /// The sum of values of which none is a decimal, or one is a float.
    Rounded(Value),
    /// The sum of decimals and integers, which is rounded only when it is read.
    Exact(Sum),
    /// The sum of vectors.
    Vectors(VectorSum),
}

impl Total {
    /// Adds `value` `times` times.
    fn add(&mut self, value: Value, times: NonZeroU64) -> Result<(), AggregateError> {
        *self = match (std::mem::replace(self, Self::Empty), value) {
            (Self::Exact(mut sum), Value::Decimal(value)) => {
                sum.add_times(value, times.get());
                Self::Exact(sum)
            }
            (Self::Empty, Value::Decimal(value)) => {
                let mut sum = Sum::default();
                sum.add_times(value, times.get());
                Self::Exact(sum)
            }
            (Self::Rounded(before), Value::Decimal(value)) if before.is_any_int() => {
                let mut sum = Sum::from_iter([exact(&before)?]);
                sum.add_times(value, times.get());
                Self::Exact(sum)
            }
            (Self::Exact(mut sum), value) if value.is_any_int() => {
                sum.add_times(exact(&value)?, times.get());
                Self::Exact(sum)
            }
            (Self::Empty, Value::Vector(value)) => {
                Self::Vectors(VectorSum::of(&value, weight(times)))
            }
            (Self::Vectors(mut sum), Value::Vector(value)) => {
                let more = VectorSum::of(&value, weight(times));
                sum.add(&more).map_err(of_vectors)?;
                Self::Vectors(sum)
            }
            (before, value) => {
                let before = match before {
                    Self::Empty => None,
                    before @ (Self::Rounded(_) | Self::Exact(_) | Self::Vectors(_)) => {
                        Some(before.value()?)
                    }
                };
                Self::Rounded(add_times(before, value, times)?)
            }
        };
        Ok(())
    }

    /// What both have added up.
    fn joined(mut self, more: &Self) -> Result<Self, AggregateError> {
        match (&mut self, more) {
            (Self::Exact(sum), Self::Exact(more)) => sum.merge(*more),
            (Self::Rounded(before), Self::Exact(more)) if before.is_any_int() => {
                let mut sum = Sum::from_iter([exact(before)?]);
                sum.merge(*more);
                return Ok(Self::Exact(sum));
            }
            (Self::Empty, more) => return Ok(more.clone()),
            (Self::Vectors(sum), Self::Vectors(more)) => sum.add(more).map_err(of_vectors)?,
            (_, Self::Empty) => {}
            (_, more) => {
                self.add(more.clone().value()?, NonZeroU64::MIN)?;
            }
        }
        Ok(self)
    }

    fn value(self) -> Result<Value, AggregateError> {
        match self {
            Self::Empty => Ok(Value::Null),
            Self::Rounded(sum) => Ok(sum),
            Self::Exact(sum) => Ok(Value::Decimal(sum.total().map_err(arithmetic)?)),
            Self::Vectors(sum) => Ok(Value::Vector(sum.over(1.0).map_err(of_vectors)?)),
        }
    }

    /// It divided by `count`, rounded once.
    fn mean(self, count: Count) -> Result<Value, AggregateError> {
        match self {
            Self::Empty => Ok(Value::Null),
            Self::Rounded(sum) => Ok(eval_binary_expr(sum, BinaryOp::Div, Value::Int64(count.0))?),
            Self::Exact(sum) => {
                let mean = sum.mean(count.0.unsigned_abs());
                Ok(Value::Decimal(mean.map_err(arithmetic)?))
            }
            Self::Vectors(sum) => {
                let mean = sum.over(count.as_f64());
                Ok(Value::Vector(mean.map_err(of_vectors)?))
            }
        }
    }
}

/// How much `times` rows weigh.
fn weight(times: NonZeroU64) -> f64 {
    Count(i64::try_from(times.get()).unwrap_or(i64::MAX)).as_f64()
}

const fn of_vectors(error: VectorError) -> AggregateError {
    AggregateError::Arithmetic(ExprEvaluationError::Vector(error))
}

fn exact(integer: &Value) -> Result<Decimal, AggregateError> {
    Ok(cast_to_decimal(integer)?)
}

fn arithmetic(error: ArithmeticError) -> AggregateError {
    AggregateError::Arithmetic(match error {
        ArithmeticError::Overflow => ExprEvaluationError::NumericOverflow,
        ArithmeticError::DivisionByZero => ExprEvaluationError::DivisionByZero,
    })
}

#[derive(Clone, Copy, Debug)]
enum Percentile {
    /// Interpolates between the two values around the fraction.
    Continuous,
    /// The first value whose cumulative share reaches the fraction.
    Discrete,
}

/// A value of an ordered aggregate beside the keys its `ORDER BY` sorts it by.
#[derive(Clone, Debug)]
struct Sample<T> {
    value: T,
    sort_keys: Vec<Value>,
}

fn sorted<T>(samples: Vec<Sample<T>>, order: &[SortKey]) -> Result<Vec<Sample<T>>, AggregateError> {
    Ok(try_sort_by(samples, |a, b| {
        compare_sort_keys(&a.sort_keys, &b.sort_keys, order)
    })?)
}

#[derive(Clone, Debug)]
enum State {
    CountStar(Count),
    Count {
        seen: Seen,
        count: Count,
    },
    Sum {
        seen: Seen,
        sum: Total,
    },
    Extreme {
        kind: Extreme,
        kept: Option<Value>,
    },
    Average {
        seen: Seen,
        sum: Total,
        count: Count,
    },
    Collect {
        seen: Seen,
        order: Vec<SortKey>,
        samples: Vec<Sample<Value>>,
    },
    Spread {
        kind: Spread,
        seen: Seen,
        moments: Moments,
    },
    Bits {
        kind: Bits,
        seen: Seen,
        kept: Option<Value>,
    },
    Pairs {
        func: PairFunc,
        seen: Seen,
        pairs: Pairs,
    },
    Percentile {
        kind: Percentile,
        seen: Seen,
        order: Vec<SortKey>,
        fraction: Option<f64>,
        samples: Vec<Sample<(Value, f64)>>,
    },
}

impl State {
    /// Whether each value counts once, however often it comes.
    const fn counts_once(&self) -> bool {
        match self {
            Self::CountStar(_) | Self::Extreme { .. } => false,
            Self::Count { seen, .. }
            | Self::Sum { seen, .. }
            | Self::Average { seen, .. }
            | Self::Collect { seen, .. }
            | Self::Spread { seen, .. }
            | Self::Bits { seen, .. }
            | Self::Pairs { seen, .. }
            | Self::Percentile { seen, .. } => matches!(seen, Seen::Values(_)),
        }
    }
}

/// The running value of one aggregate over one group.
#[derive(Clone, Debug)]
pub struct Accumulator(State);

impl Accumulator {
    /// An aggregate that has folded no row. `order` is the aggregate's own `ORDER BY`.
    ///
    /// # Errors
    ///
    /// Returns [`AggregateError::OrderByNotSupported`] for an `order` on a function whose value
    /// does not depend on the order of its rows.
    pub fn new(
        func: AggregateFunc,
        duplicates: Duplicates,
        order: Vec<SortKey>,
    ) -> Result<Self, AggregateError> {
        let seen = Seen::new(duplicates);
        let ordered = matches!(
            func,
            AggregateFunc::Collect | AggregateFunc::PercentileCont | AggregateFunc::PercentileDisc
        );
        if !order.is_empty() && !ordered {
            return Err(AggregateError::OrderByNotSupported(func));
        }
        let extreme = |kind| State::Extreme { kind, kept: None };
        let spread = |kind, seen| State::Spread {
            kind,
            seen,
            moments: Moments::default(),
        };
        let bits = |kind, seen| State::Bits {
            kind,
            seen,
            kept: None,
        };
        let percentile = |kind, seen, order| State::Percentile {
            kind,
            seen,
            order,
            fraction: None,
            samples: Vec::new(),
        };
        Ok(Self(match func {
            AggregateFunc::CountStar => State::CountStar(Count::default()),
            AggregateFunc::Count => State::Count {
                seen,
                count: Count::default(),
            },
            AggregateFunc::Sum => State::Sum {
                seen,
                sum: Total::Empty,
            },
            AggregateFunc::Min => extreme(Extreme::Min),
            AggregateFunc::Max => extreme(Extreme::Max),
            AggregateFunc::Avg => State::Average {
                seen,
                sum: Total::Empty,
                count: Count::default(),
            },
            AggregateFunc::Collect => State::Collect {
                seen,
                order,
                samples: Vec::new(),
            },
            AggregateFunc::StddevSamp => spread(Spread::Deviation(Over::Sample), seen),
            AggregateFunc::StddevPop => spread(Spread::Deviation(Over::Population), seen),
            AggregateFunc::VarSamp => spread(Spread::Variance(Over::Sample), seen),
            AggregateFunc::VarPop => spread(Spread::Variance(Over::Population), seen),
            AggregateFunc::BitAnd => bits(Bits::And, seen),
            AggregateFunc::BitOr => bits(Bits::Or, seen),
            AggregateFunc::BitXor => bits(Bits::Xor, seen),
            AggregateFunc::OfPairs(func) => State::Pairs {
                func,
                seen,
                pairs: Pairs::default(),
            },
            AggregateFunc::PercentileCont => percentile(Percentile::Continuous, seen, order),
            AggregateFunc::PercentileDisc => percentile(Percentile::Discrete, seen, order),
        }))
    }

    /// Folds one row. The host has already applied the aggregate's `FILTER`.
    ///
    /// # Errors
    ///
    /// Returns the host's error when an operand cannot be evaluated, and an [`AggregateError`]
    /// when the operands cannot be folded. The accumulator is not to be used after either.
    pub fn update<O: Operands>(&mut self, row: &O) -> Result<(), O::Error> {
        self.update_times(row, NonZeroU64::MIN)
    }

    /// Whether every row it folds stays in it until it is finished, so that its size is that of
    /// the group, rows folded together by [`Self::update_times`] one by one.
    #[must_use]
    pub const fn holds_every_row(&self) -> bool {
        matches!(
            self.0,
            State::Collect {
                seen: Seen::Untracked,
                ..
            } | State::Percentile {
                seen: Seen::Untracked,
                ..
            }
        )
    }

    /// Folds `times` rows that are all like `row`, at the cost of one unless it
    /// [holds every row](Self::holds_every_row). Floating-point results may differ from those of
    /// folding the rows one by one in how they are rounded.
    ///
    /// # Errors
    ///
    /// As [`Self::update`].
    pub fn update_times<O: Operands>(
        &mut self,
        row: &O,
        times: NonZeroU64,
    ) -> Result<(), O::Error> {
        match &mut self.0 {
            State::CountStar(count) => count.add(times)?,
            State::Count { seen, count } => {
                let value = row.value()?;
                if value != Value::Null
                    && let Some(times) = seen.admits(row, &value, times)?
                {
                    count.add(times)?;
                }
            }
            State::Sum { seen, sum } => {
                let value = row.value()?;
                if value != Value::Null
                    && let Some(times) = seen.admits(row, &value, times)?
                {
                    sum.add(value, times)?;
                }
            }
            State::Average { seen, sum, count } => {
                let value = row.value()?;
                if value != Value::Null
                    && let Some(times) = seen.admits(row, &value, times)?
                {
                    sum.add(value, times)?;
                    count.add(times)?;
                }
            }
            State::Extreme { kind, kept } => {
                let value = row.value()?;
                if value != Value::Null
                    && kept.as_ref().is_none_or(|kept| kind.prefers(&value, kept))
                {
                    *kept = Some(value);
                }
            }
            State::Collect {
                seen,
                order,
                samples,
            } => {
                let value = row.value()?;
                if let Some(times) = seen.admits(row, &value, times)? {
                    let sort_keys = read_sort_keys(row, order)?;
                    push_times(samples, &Sample { value, sort_keys }, times);
                }
            }
            State::Bits { kind, seen, kept } => {
                let value = row.value()?;
                if value != Value::Null
                    && let Some(times) = seen.admits(row, &value, times)?
                {
                    let value = kind.repeated(&value, times);
                    let value = value.ok_or(AggregateError::NotInteger)?;
                    *kept = match kept {
                        Some(kept) => kind.of(kept, &value),
                        None => Some(value),
                    };
                }
            }
            State::Spread { seen, moments, .. } => {
                let value = row.value()?;
                if value != Value::Null {
                    let number = value.as_f64().ok_or(AggregateError::NotNumeric)?;
                    if let Some(times) = seen.admits(row, &value, times)? {
                        moments.add(number, times)?;
                    }
                }
            }
            State::Pairs { seen, pairs, .. } => {
                if let Some((y, x)) = read_pair(row)? {
                    let numbers = y.as_f64().zip(x.as_f64());
                    let (of_y, of_x) = numbers.ok_or(AggregateError::NotNumeric)?;
                    if let Some(times) = seen.admits(row, &Value::List(vec![y, x]), times)? {
                        pairs.add(of_y, of_x, times)?;
                    }
                }
            }
            State::Percentile {
                seen,
                order,
                fraction,
                samples,
                ..
            } => {
                let value = row.value()?;
                if value != Value::Null {
                    let number = value.as_f64().ok_or(AggregateError::NotNumeric)?;
                    agree(fraction, read_fraction(&row.second()?)?)?;
                    if let Some(times) = seen.admits(row, &value, times)? {
                        let sort_keys = read_sort_keys(row, order)?;
                        let value = (value, number);
                        push_times(samples, &Sample { value, sort_keys }, times);
                    }
                }
            }
        }
        Ok(())
    }

    /// The one value of its rows that it holds, which is as long as that row has it.
    pub(crate) const fn held(&self) -> Option<&Value> {
        match &self.0 {
            State::Extreme { kept, .. } => kept.as_ref(),
            State::CountStar(_)
            | State::Count { .. }
            | State::Sum { .. }
            | State::Average { .. }
            | State::Collect { .. }
            | State::Bits { .. }
            | State::Spread { .. }
            | State::Pairs { .. }
            | State::Percentile { .. } => None,
        }
    }

    /// What it is of its rows and, after them, those of `later`, which folds as it does; `None`
    /// where that takes the rows themselves: they come in an order, or each value once.
    ///
    /// # Errors
    ///
    /// Returns an [`AggregateError`] when what the two have come to cannot be added.
    pub fn joined(&self, later: &Self) -> Result<Option<Self>, AggregateError> {
        if self.0.counts_once() || later.0.counts_once() {
            return Ok(None);
        }
        let seen = Seen::Untracked;
        let state = match (&self.0, &later.0) {
            (State::CountStar(count), State::CountStar(more)) => {
                State::CountStar(count.joined(*more)?)
            }
            (State::Count { count, .. }, State::Count { count: more, .. }) => State::Count {
                seen,
                count: count.joined(*more)?,
            },
            (State::Sum { sum, .. }, State::Sum { sum: more, .. }) => State::Sum {
                seen,
                sum: sum.clone().joined(more)?,
            },
            (State::Extreme { kind, kept }, State::Extreme { kept: other, .. }) => State::Extreme {
                kind: *kind,
                kept: kind.joined(kept.as_ref(), other.as_ref()).cloned(),
            },
            (
                State::Average { sum, count, .. },
                State::Average {
                    sum: more,
                    count: others,
                    ..
                },
            ) => State::Average {
                seen,
                sum: sum.clone().joined(more)?,
                count: count.joined(*others)?,
            },
            (State::Bits { kind, kept, .. }, State::Bits { kept: more, .. }) => State::Bits {
                kind: *kind,
                seen,
                kept: kind.joined(kept.as_ref(), more.as_ref()),
            },
            (State::Spread { kind, moments, .. }, State::Spread { moments: more, .. }) => {
                State::Spread {
                    kind: *kind,
                    seen,
                    moments: moments.joined(*more)?,
                }
            }
            (State::Pairs { func, pairs, .. }, State::Pairs { pairs: more, .. }) => State::Pairs {
                func: *func,
                seen,
                pairs: pairs.joined(*more)?,
            },
            (
                State::CountStar(_)
                | State::Pairs { .. }
                | State::Count { .. }
                | State::Sum { .. }
                | State::Extreme { .. }
                | State::Average { .. }
                | State::Collect { .. }
                | State::Spread { .. }
                | State::Bits { .. }
                | State::Percentile { .. },
                _,
            ) => return Ok(None),
        };
        Ok(Some(Self(state)))
    }

    /// The group's value.
    ///
    /// # Errors
    ///
    /// Returns an [`AggregateError`] when the average cannot be divided out or the aggregate's
    /// `ORDER BY` cannot order its keys.
    pub fn finish(self) -> Result<Value, AggregateError> {
        Ok(match self.0 {
            State::CountStar(count) | State::Count { count, .. } => Value::Int64(count.0),
            State::Sum { sum, .. } => sum.value()?,
            State::Extreme { kept, .. } | State::Bits { kept, .. } => kept.unwrap_or(Value::Null),
            State::Average { sum, count, .. } => sum.mean(count)?,
            State::Collect { order, samples, .. } => Value::List(
                sorted(samples, &order)?
                    .into_iter()
                    .map(|sample| sample.value)
                    .collect(),
            ),
            State::Spread { kind, moments, .. } => moments.spread(kind),
            State::Pairs { func, pairs, .. } => pairs.tell(func)?,
            State::Percentile {
                kind,
                order,
                fraction,
                samples,
                ..
            } => {
                let mut samples = sorted(samples, &order)?;
                if order.is_empty() {
                    samples.sort_by(|a, b| {
                        a.value.1.partial_cmp(&b.value.1).unwrap_or(Ordering::Equal)
                    });
                }
                let picked = fraction.and_then(|fraction| kind.pick(&samples, fraction));
                picked.unwrap_or(Value::Null)
            }
        })
    }
}

impl Percentile {
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        reason = "a rank computed as a float is rounded and at least 0 before it is an index, and \
                  an index past the end finds nothing"
    )]
    fn pick(self, samples: &[Sample<(Value, f64)>], fraction: f64) -> Option<Value> {
        let last = samples.len().checked_sub(1)?;
        match self {
            Self::Discrete => {
                let rank = (fraction * samples.len() as f64).ceil() - 1.0;
                let sample = samples.get((rank.max(0.0) as usize).min(last))?;
                Some(sample.value.0.clone())
            }
            Self::Continuous => {
                let rank = fraction * last as f64;
                let below = samples.get(rank.floor() as usize)?.value.1;
                let above = samples.get(rank.ceil() as usize)?.value.1;
                Some(Value::Float64(
                    below + (rank - rank.floor()) * (above - below),
                ))
            }
        }
    }
}

fn add(sum: Option<Value>, value: Value) -> Result<Value, AggregateError> {
    match sum {
        None => Ok(value),
        Some(sum) => Ok(eval_binary_expr(sum, BinaryOp::Add, value)?),
    }
}

/// `sum` and `value` added `times` times. What is added are sums of the value, each twice the last,
/// so that the result is of the type that adding one by one comes to.
fn add_times(
    mut sum: Option<Value>,
    value: Value,
    times: NonZeroU64,
) -> Result<Value, AggregateError> {
    let bits = u64::BITS.saturating_sub(times.leading_zeros());
    let mut power = value;
    for bit in 0..bits {
        if bit > 0 {
            power = add(Some(power.clone()), power)?;
        }
        if times.get().unbounded_shr(bit) & 1 == 1 {
            sum = Some(add(sum, power.clone())?);
        }
    }
    Ok(sum.unwrap_or(power))
}

fn push_times<T: Clone>(samples: &mut Vec<Sample<T>>, sample: &Sample<T>, times: NonZeroU64) {
    samples.extend((0..times.get()).map(|_| sample.clone()));
}

fn read_sort_keys<O: Operands>(row: &O, order: &[SortKey]) -> Result<Vec<Value>, O::Error> {
    if order.is_empty() {
        Ok(Vec::new())
    } else {
        row.sort_keys()
    }
}

/// Both values of `row`, unless one of them is `NULL`.
fn read_pair<O: Operands>(row: &O) -> Result<Option<(Value, Value)>, O::Error> {
    let first = row.value()?;
    if first == Value::Null {
        return Ok(None);
    }
    let second = row.second()?;
    Ok((second != Value::Null).then_some((first, second)))
}

/// Holds `given` to the `fraction` of the rows before, if there are any.
fn agree(fraction: &mut Option<f64>, given: f64) -> Result<(), AggregateError> {
    let agreed = *fraction.get_or_insert(given);
    if (agreed - given).abs() > FRACTION_TOLERANCE {
        return Err(AggregateError::FractionVaries);
    }
    Ok(())
}

fn read_fraction(value: &Value) -> Result<f64, AggregateError> {
    if value == &Value::Null {
        return Err(AggregateError::FractionNotFinite);
    }
    let fraction = value.as_f64().ok_or(AggregateError::NotNumeric)?;
    if !fraction.is_finite() {
        return Err(AggregateError::FractionNotFinite);
    }
    if !(-FRACTION_TOLERANCE..=1.0 + FRACTION_TOLERANCE).contains(&fraction) {
        return Err(AggregateError::FractionOutOfRange);
    }
    Ok(fraction.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use leaph_gql::ast::SortDirection;
    use std::cell::Cell;

    /// `(value, fraction, sort key)`; a `None` operand is one the aggregate must not read.
    struct Row(Option<Value>, Option<Value>, Option<Value>);

    #[derive(Debug, PartialEq)]
    enum Failure {
        Unread,
        Aggregate(AggregateError),
    }

    impl From<AggregateError> for Failure {
        fn from(error: AggregateError) -> Self {
            Self::Aggregate(error)
        }
    }

    impl Operands for Row {
        type Error = Failure;

        fn value(&self) -> Result<Value, Failure> {
            self.0.clone().ok_or(Failure::Unread)
        }

        fn second(&self) -> Result<Value, Failure> {
            self.1.clone().ok_or(Failure::Unread)
        }

        fn sort_keys(&self) -> Result<Vec<Value>, Failure> {
            self.2.clone().map(|key| vec![key]).ok_or(Failure::Unread)
        }
    }

    fn fold(
        func: AggregateFunc,
        duplicates: Duplicates,
        order: Vec<SortKey>,
        rows: &[Row],
    ) -> Result<Value, Failure> {
        let mut accumulator = Accumulator::new(func, duplicates, order)?;
        for row in rows {
            accumulator.update(row)?;
        }
        Ok(accumulator.finish()?)
    }

    fn ints(values: &[Option<i64>]) -> Vec<Row> {
        values
            .iter()
            .map(|value| Row(Some(value.map_or(Value::Null, Value::Int64)), None, None))
            .collect()
    }

    fn at_fraction(values: &[i64], fraction: &Value) -> Vec<Row> {
        values
            .iter()
            .map(|value| Row(Some(Value::Int64(*value)), Some(fraction.clone()), None))
            .collect()
    }

    const EVERY: [AggregateFunc; 18] = [
        AggregateFunc::OfPairs(PairFunc::Count),
        AggregateFunc::OfPairs(PairFunc::Slope),
        AggregateFunc::VarSamp,
        AggregateFunc::VarPop,
        AggregateFunc::BitAnd,
        AggregateFunc::BitOr,
        AggregateFunc::BitXor,
        AggregateFunc::Count,
        AggregateFunc::CountStar,
        AggregateFunc::Sum,
        AggregateFunc::Avg,
        AggregateFunc::Min,
        AggregateFunc::Max,
        AggregateFunc::Collect,
        AggregateFunc::StddevSamp,
        AggregateFunc::StddevPop,
        AggregateFunc::PercentileCont,
        AggregateFunc::PercentileDisc,
    ];

    fn empty_value(func: AggregateFunc) -> Value {
        match func {
            AggregateFunc::Count
            | AggregateFunc::CountStar
            | AggregateFunc::OfPairs(PairFunc::Count) => Value::Int64(0),
            AggregateFunc::Collect => Value::List(Vec::new()),
            AggregateFunc::Sum
            | AggregateFunc::Avg
            | AggregateFunc::Min
            | AggregateFunc::Max
            | AggregateFunc::StddevSamp
            | AggregateFunc::StddevPop
            | AggregateFunc::PercentileCont
            | AggregateFunc::PercentileDisc
            | AggregateFunc::VarSamp
            | AggregateFunc::VarPop
            | AggregateFunc::BitAnd
            | AggregateFunc::BitOr
            | AggregateFunc::BitXor
            | AggregateFunc::OfPairs(_) => Value::Null,
        }
    }

    fn numbers(texts: &[&str]) -> Vec<Row> {
        let read = |text: &&str| {
            let whole = text.parse().map(Value::Int64);
            whole.unwrap_or_else(|_| Value::Decimal(text.parse().expect("a number")))
        };
        let rows = texts.iter().map(read);
        rows.map(|value| Row(Some(value), None, None)).collect()
    }

    fn decimal(text: &str) -> Value {
        Value::Decimal(text.parse().expect("a decimal"))
    }

    #[test]
    fn decimals_are_added_exactly_in_any_order() {
        let most = "99999999999999999999999999999999999999.0";
        let less = "-99999999999999999999999999999999999998.0";
        for (rows, sum, mean) in [
            // The sum on the way has more digits than a decimal.
            (vec![most, "1", "0.5", less], "2.5", "0.625"),
            (vec!["1", "0.5"], "1.5", "0.75"),
            (
                vec!["0.5", "1", "1"],
                "2.5",
                "0.83333333333333333333333333333333333333",
            ),
        ] {
            for rows in [rows.clone(), rows.into_iter().rev().collect()] {
                let folded = |func| fold(func, Duplicates::Keep, Vec::new(), &numbers(&rows));
                assert_eq!(folded(AggregateFunc::Sum), Ok(decimal(sum)));
                assert_eq!(folded(AggregateFunc::Avg), Ok(decimal(mean)));
            }
        }
        let rows = numbers(&[most, most]);
        assert_eq!(
            fold(AggregateFunc::Sum, Duplicates::Keep, Vec::new(), &rows),
            Err(Failure::Aggregate(AggregateError::Arithmetic(
                ExprEvaluationError::NumericOverflow
            )))
        );
        assert_eq!(
            fold(AggregateFunc::Avg, Duplicates::Keep, Vec::new(), &rows),
            Ok(decimal(most))
        );
    }

    #[test]
    fn distinct_counts_equal_numbers_of_other_types_once() {
        let numbers = [
            Value::Int64(5),
            Value::Float64(5.0),
            decimal("5"),
            decimal("0.1"),
            Value::Float32(0.1),
        ];
        let rows: Vec<_> = numbers.map(|number| Row(Some(number), None, None)).into();
        assert_eq!(
            fold(AggregateFunc::Count, Duplicates::Drop, Vec::new(), &rows),
            Ok(Value::Int64(2))
        );
    }

    #[test]
    fn a_float_among_decimals_makes_the_sum_one() {
        let mut rows = numbers(&["0.5", "1"]);
        rows.push(Row(Some(Value::Float64(0.25)), None, None));
        rows.extend(numbers(&["0.5"]));
        assert_eq!(
            fold(AggregateFunc::Sum, Duplicates::Keep, Vec::new(), &rows),
            Ok(Value::Float64(2.25))
        );
    }

    #[test]
    fn a_group_of_no_rows_has_the_functions_empty_value() {
        for func in EVERY {
            assert_eq!(
                fold(func, Duplicates::Keep, Vec::new(), &[]),
                Ok(empty_value(func)),
                "{func:?}"
            );
        }
    }

    #[test]
    fn nulls_are_skipped_without_reading_the_other_operands() {
        for func in EVERY {
            let expected = match func {
                AggregateFunc::CountStar => Value::Int64(2),
                AggregateFunc::Collect => Value::List(vec![Value::Null, Value::Null]),
                AggregateFunc::Count
                | AggregateFunc::Sum
                | AggregateFunc::Avg
                | AggregateFunc::Min
                | AggregateFunc::Max
                | AggregateFunc::StddevSamp
                | AggregateFunc::StddevPop
                | AggregateFunc::PercentileCont
                | AggregateFunc::PercentileDisc
                | AggregateFunc::VarSamp
                | AggregateFunc::VarPop
                | AggregateFunc::BitAnd
                | AggregateFunc::BitOr
                | AggregateFunc::BitXor
                | AggregateFunc::OfPairs(_) => empty_value(func),
            };
            assert_eq!(
                fold(func, Duplicates::Keep, Vec::new(), &ints(&[None, None])),
                Ok(expected),
                "{func:?}"
            );
        }
    }

    #[test]
    fn a_pair_with_a_null_does_not_count_and_one_that_comes_again_only_unless_distinct() {
        let pair = |y: Value, x: Value| Row(Some(y), Some(x), None);
        let rows = [
            pair(Value::Int64(1), Value::Int64(2)),
            pair(Value::Int64(1), Value::Int64(2)),
            pair(Value::Int64(2), Value::Int64(1)),
            pair(Value::Int64(1), Value::Null),
            pair(Value::Null, Value::Text("x".into())),
        ];
        let count = AggregateFunc::OfPairs(PairFunc::Count);
        for (duplicates, expected) in [(Duplicates::Keep, 3), (Duplicates::Drop, 2)] {
            let counted = fold(count, duplicates, Vec::new(), &rows);
            assert_eq!(counted, Ok(Value::Int64(expected)));
        }
        let no_number = [pair(Value::Int64(1), Value::Text("x".into()))];
        assert_eq!(
            fold(count, Duplicates::Keep, Vec::new(), &no_number),
            Err(Failure::Aggregate(AggregateError::NotNumeric))
        );
        let mut halves = [&rows[..1], &rows[1..]].map(|rows| {
            let mut half = Accumulator::new(count, Duplicates::Keep, Vec::new()).unwrap();
            for row in rows {
                half.update(row).unwrap();
            }
            half
        });
        let [one, other] = &mut halves;
        let joined = one.joined(other).unwrap().unwrap();
        assert_eq!(joined.finish(), Ok(Value::Int64(3)));
    }

    #[test]
    fn count_star_reads_no_operand() {
        let rows = [Row(None, None, None), Row(None, None, None)];
        assert_eq!(
            fold(
                AggregateFunc::CountStar,
                Duplicates::Keep,
                Vec::new(),
                &rows
            ),
            Ok(Value::Int64(2))
        );
    }

    /// A value, with how many may be remembered.
    struct Told<'a>(i64, &'a Cell<usize>);

    impl Operands for Told<'_> {
        type Error = Failure;

        fn value(&self) -> Result<Value, Failure> {
            Ok(Value::Int64(self.0))
        }

        fn second(&self) -> Result<Value, Failure> {
            Err(Failure::Unread)
        }

        fn sort_keys(&self) -> Result<Vec<Value>, Failure> {
            Err(Failure::Unread)
        }

        fn remember(&self, value: &Value) -> Result<(), Failure> {
            assert_eq!(*value, Value::Int64(self.0));
            self.1
                .set(self.1.get().checked_sub(1).ok_or(Failure::Unread)?);
            Ok(())
        }
    }

    #[test]
    fn each_value_that_is_remembered_is_told_of() {
        let left = Cell::new(2);
        let count = |duplicates| {
            let mut count = Accumulator::new(AggregateFunc::Count, duplicates, Vec::new()).unwrap();
            for value in [1, 2, 1, 2] {
                count.update(&Told(value, &left)).unwrap();
            }
            count
        };
        let _all = count(Duplicates::Keep);
        assert_eq!(left.get(), 2);
        let mut each = count(Duplicates::Drop);
        assert_eq!(left.get(), 0);
        assert_eq!(each.update(&Told(3, &left)), Err(Failure::Unread));
    }

    #[test]
    fn distinct_folds_each_value_once() {
        let rows = ints(&[Some(1), Some(3), None, Some(3), Some(1)]);
        for (func, all, distinct) in [
            (AggregateFunc::Count, Value::Int64(4), Value::Int64(2)),
            (AggregateFunc::Sum, Value::Int64(8), Value::Int64(4)),
            (AggregateFunc::Min, Value::Int64(1), Value::Int64(1)),
            (AggregateFunc::Max, Value::Int64(3), Value::Int64(3)),
            (
                AggregateFunc::StddevPop,
                Value::Float64(1.0),
                Value::Float64(1.0),
            ),
        ] {
            assert_eq!(
                fold(func, Duplicates::Keep, Vec::new(), &rows),
                Ok(all),
                "{func:?} ALL"
            );
            assert_eq!(
                fold(func, Duplicates::Drop, Vec::new(), &rows),
                Ok(distinct),
                "{func:?} DISTINCT"
            );
        }
        assert_eq!(
            fold(
                AggregateFunc::Collect,
                Duplicates::Drop,
                Vec::new(),
                &ints(&[Some(1), None, Some(1), None])
            ),
            Ok(Value::List(vec![Value::Int64(1), Value::Null]))
        );
    }

    #[test]
    fn average_divides_by_the_rows_it_folded() {
        let average = |duplicates| {
            fold(
                AggregateFunc::Avg,
                duplicates,
                Vec::new(),
                &ints(&[Some(2), Some(2), Some(2), Some(6), None]),
            )
            .ok()
            .and_then(|value| value.as_f64())
        };
        assert_eq!(average(Duplicates::Keep), Some(3.0));
        assert_eq!(average(Duplicates::Drop), Some(4.0));
    }

    #[test]
    fn rows_folded_together_are_as_one_by_one() {
        let values = [Some(7), None, Some(-3), Some(7)];
        for func in EVERY {
            for duplicates in [Duplicates::Keep, Duplicates::Drop] {
                for times in [1, 2, 3, 6, 13] {
                    let fraction = Value::Float64(0.5);
                    let rows = values.map(|value| {
                        let value = value.map_or(Value::Null, Value::Int64);
                        Row(Some(value), Some(fraction.clone()), None)
                    });
                    let mut together = Accumulator::new(func, duplicates, Vec::new()).unwrap();
                    let mut apart = together.clone();
                    for row in &rows {
                        together
                            .update_times(row, NonZeroU64::new(times).unwrap())
                            .unwrap();
                        for _ in 0..times {
                            apart.update(row).unwrap();
                        }
                    }
                    let [together, apart] = [together, apart].map(|all| all.finish().unwrap());
                    if let (Value::Float64(one), Value::Float64(other)) = (&together, &apart) {
                        assert!(
                            (one - other).abs() < 1e-9,
                            "{func:?} {times}: {one} {other}"
                        );
                    } else {
                        assert_eq!(together, apart, "{func:?} {duplicates:?} {times}");
                    }
                }
            }
        }
    }

    #[test]
    fn many_rows_cost_no_more_than_one() {
        let all = |func, value, times| {
            let mut all = Accumulator::new(func, Duplicates::Keep, Vec::new()).unwrap();
            assert!(!all.holds_every_row());
            all.update_times(
                &Row(Some(Value::Int64(value)), None, None),
                NonZeroU64::new(times).unwrap(),
            )
            .and_then(|()| Ok(all.finish()?))
        };
        let most = i64::MAX.unsigned_abs();
        let count = AggregateFunc::Count;
        assert_eq!(all(count, 1, most), Ok(Value::Int64(i64::MAX)));
        let too_many = Err(Failure::Aggregate(AggregateError::TooManyRows));
        assert_eq!(all(count, 1, most + 1), too_many);
        assert_eq!(all(AggregateFunc::Sum, 1, most), Ok(Value::Int64(i64::MAX)));
        let sum = all(AggregateFunc::Sum, 2, most).unwrap();
        assert_eq!(sum.as_i128(), Some(i128::from(i64::MAX) * 2));
        assert_eq!(all(AggregateFunc::Max, 2, most), Ok(Value::Int64(2)));
    }

    #[test]
    fn a_list_and_a_percentile_hold_every_row() {
        for func in EVERY {
            let [keep, drop] = [Duplicates::Keep, Duplicates::Drop]
                .map(|of| Accumulator::new(func, of, Vec::new()).unwrap());
            let holds = matches!(
                func,
                AggregateFunc::Collect
                    | AggregateFunc::PercentileCont
                    | AggregateFunc::PercentileDisc
            );
            assert_eq!(keep.holds_every_row(), holds, "{func:?}");
            assert!(!drop.holds_every_row(), "{func:?}");
        }
    }

    #[test]
    fn min_and_max_ignore_what_does_not_compare() {
        let rows = [
            Row(Some(Value::Int64(5)), None, None),
            Row(Some(Value::Text("x".into())), None, None),
            Row(Some(Value::Int64(2)), None, None),
            Row(Some(Value::Int64(9)), None, None),
        ];
        assert_eq!(
            fold(AggregateFunc::Min, Duplicates::Keep, Vec::new(), &rows),
            Ok(Value::Int64(2))
        );
        assert_eq!(
            fold(AggregateFunc::Max, Duplicates::Keep, Vec::new(), &rows),
            Ok(Value::Int64(9))
        );
    }

    #[test]
    fn what_is_no_number_is_the_greatest() {
        let rows = [f64::NAN, 1.0, 2.0].map(|number| Row(Some(Value::Float64(number)), None, None));
        assert_eq!(
            fold(AggregateFunc::Min, Duplicates::Keep, Vec::new(), &rows),
            Ok(Value::Float64(1.0))
        );
        let greatest = fold(AggregateFunc::Max, Duplicates::Keep, Vec::new(), &rows);
        assert!(matches!(greatest, Ok(Value::Float64(number)) if number.is_nan()));
    }

    #[test]
    fn a_sample_deviation_needs_two_rows() {
        let deviation =
            |func, values: &[Option<i64>]| fold(func, Duplicates::Keep, Vec::new(), &ints(values));
        assert_eq!(
            deviation(AggregateFunc::StddevSamp, &[Some(4)]),
            Ok(Value::Null)
        );
        assert_eq!(
            deviation(AggregateFunc::StddevPop, &[Some(4)]),
            Ok(Value::Float64(0.0))
        );
        assert_eq!(
            deviation(AggregateFunc::StddevPop, &[Some(10), Some(30)]),
            Ok(Value::Float64(10.0))
        );
        assert_eq!(
            deviation(AggregateFunc::StddevSamp, &[Some(1), Some(2), Some(3)]),
            Ok(Value::Float64(1.0))
        );
    }

    #[test]
    fn a_variance_is_the_square_of_the_deviation() {
        let of =
            |func, values: &[Option<i64>]| fold(func, Duplicates::Keep, Vec::new(), &ints(values));
        let values = [Some(1), Some(3), None, Some(8)];
        assert_eq!(
            of(AggregateFunc::VarSamp, &values),
            Ok(Value::Float64(13.0))
        );
        let whole = 26.0 / 3.0;
        assert_eq!(
            of(AggregateFunc::VarPop, &values),
            Ok(Value::Float64(whole))
        );
        assert_eq!(of(AggregateFunc::VarSamp, &values[..1]), Ok(Value::Null));
        assert_eq!(
            of(AggregateFunc::VarPop, &values[..1]),
            Ok(Value::Float64(0.0))
        );
    }

    #[test]
    fn bits_are_of_the_type_of_the_integers() {
        let of = |func, duplicates, values: &[Value]| {
            let rows = values
                .iter()
                .map(|value| Row(Some(value.clone()), None, None));
            fold(func, duplicates, Vec::new(), &rows.collect::<Vec<_>>())
        };
        let kept = |func, values: &[Value]| of(func, Duplicates::Keep, values);
        let shorts = [6, 3, 3].map(Value::Int16);
        assert_eq!(kept(AggregateFunc::BitAnd, &shorts), Ok(Value::Int16(2)));
        assert_eq!(kept(AggregateFunc::BitOr, &shorts), Ok(Value::Int16(7)));
        assert_eq!(kept(AggregateFunc::BitXor, &shorts), Ok(Value::Int16(6)));
        let once = of(AggregateFunc::BitXor, Duplicates::Drop, &shorts);
        assert_eq!(once, Ok(Value::Int16(5)));
        let mixed = [Value::Int16(6), Value::Uint8(3)];
        assert_eq!(kept(AggregateFunc::BitOr, &mixed), Ok(Value::Int64(7)));
        let wide = [Value::Uint64(u64::MAX), Value::Int8(0)];
        let most = Value::Int128(u64::MAX.into());
        assert_eq!(kept(AggregateFunc::BitXor, &wide), Ok(most));
        let not = Err(Failure::Aggregate(AggregateError::NotInteger));
        for value in [Value::Bool(true), Value::Float64(1.0)] {
            assert_eq!(
                kept(AggregateFunc::BitAnd, std::slice::from_ref(&value)),
                not
            );
            assert_eq!(kept(AggregateFunc::BitXor, &[Value::Int8(1), value]), not);
        }
    }

    #[test]
    fn bits_of_many_like_rows_are_those_of_each() {
        for func in [
            AggregateFunc::BitAnd,
            AggregateFunc::BitOr,
            AggregateFunc::BitXor,
        ] {
            for times in 1..4 {
                let row = Row(Some(Value::Int32(5)), None, None);
                let mut at_once = Accumulator::new(func, Duplicates::Keep, Vec::new()).unwrap();
                let times = NonZeroU64::new(times).unwrap();
                at_once.update_times(&row, times).unwrap();
                let rows = (0..times.get()).map(|_| Row(Some(Value::Int32(5)), None, None));
                let each = fold(
                    func,
                    Duplicates::Keep,
                    Vec::new(),
                    &rows.collect::<Vec<_>>(),
                );
                assert_eq!(at_once.finish().ok(), each.ok(), "{func:?} {times}");
            }
        }
    }

    #[test]
    fn collect_follows_its_own_order() {
        let rows = [(1, 30), (2, 10), (3, 20)]
            .map(|(value, key)| Row(Some(Value::Int64(value)), None, Some(Value::Int64(key))));
        let collect = |direction| {
            fold(
                AggregateFunc::Collect,
                Duplicates::Keep,
                vec![SortKey::new(Some(direction), None)],
                &rows,
            )
        };
        let list = |values: [i64; 3]| Ok(Value::List(values.map(Value::Int64).to_vec()));
        assert_eq!(collect(SortDirection::Asc), list([2, 3, 1]));
        assert_eq!(collect(SortDirection::Desc), list([1, 3, 2]));
    }

    #[test]
    fn an_order_that_cannot_matter_is_refused() {
        for func in EVERY {
            let made = Accumulator::new(func, Duplicates::Keep, vec![SortKey::new(None, None)]);
            let ordered = [
                AggregateFunc::Collect,
                AggregateFunc::PercentileCont,
                AggregateFunc::PercentileDisc,
            ]
            .contains(&func);
            let expected = (!ordered).then_some(AggregateError::OrderByNotSupported(func));
            assert_eq!(made.err(), expected, "{func:?}");
        }
    }

    #[test]
    fn percentiles_pick_a_row_or_interpolate_between_two() {
        let rows = |fraction| at_fraction(&[40, 10, 30, 20], &Value::Float64(fraction));
        for (fraction, discrete, continuous) in [
            (0.0, 10, 10.0),
            (0.25, 10, 17.5),
            (0.26, 20, 17.8),
            (0.5, 20, 25.0),
            (1.0, 40, 40.0),
        ] {
            assert_eq!(
                fold(
                    AggregateFunc::PercentileDisc,
                    Duplicates::Keep,
                    Vec::new(),
                    &rows(fraction)
                ),
                Ok(Value::Int64(discrete)),
                "PERCENTILE_DISC({fraction})"
            );
            let value = fold(
                AggregateFunc::PercentileCont,
                Duplicates::Keep,
                Vec::new(),
                &rows(fraction),
            );
            assert!(
                matches!(value, Ok(Value::Float64(value)) if (value - continuous).abs() < 1e-9),
                "PERCENTILE_CONT({fraction}) = {value:?}"
            );
        }
    }

    #[test]
    fn a_percentile_follows_its_own_order() {
        let rows = [(10, 2), (20, 1)].map(|(value, key)| {
            Row(
                Some(Value::Int64(value)),
                Some(Value::Float64(0.0)),
                Some(Value::Int64(key)),
            )
        });
        assert_eq!(
            fold(
                AggregateFunc::PercentileDisc,
                Duplicates::Keep,
                vec![SortKey::new(None, None)],
                &rows
            ),
            Ok(Value::Int64(20))
        );
    }

    #[test]
    fn a_fraction_is_one_number_between_zero_and_one() {
        for (fraction, error) in [
            (Value::Float64(1.5), AggregateError::FractionOutOfRange),
            (Value::Float64(-0.1), AggregateError::FractionOutOfRange),
            (
                Value::Float64(f64::INFINITY),
                AggregateError::FractionNotFinite,
            ),
            (Value::Float64(f64::NAN), AggregateError::FractionNotFinite),
            (Value::Null, AggregateError::FractionNotFinite),
            (Value::Text("x".into()), AggregateError::NotNumeric),
        ] {
            assert_eq!(
                fold(
                    AggregateFunc::PercentileCont,
                    Duplicates::Keep,
                    Vec::new(),
                    &at_fraction(&[1], &fraction)
                ),
                Err(Failure::Aggregate(error)),
                "{fraction:?}"
            );
        }
        let mut rows = at_fraction(&[1], &Value::Float64(0.25));
        rows.extend(at_fraction(&[2], &Value::Float64(0.75)));
        assert_eq!(
            fold(
                AggregateFunc::PercentileCont,
                Duplicates::Keep,
                Vec::new(),
                &rows
            ),
            Err(Failure::Aggregate(AggregateError::FractionVaries))
        );
    }

    #[test]
    fn numeric_aggregates_refuse_text() {
        for func in [AggregateFunc::StddevPop, AggregateFunc::PercentileDisc] {
            assert_eq!(
                fold(
                    func,
                    Duplicates::Keep,
                    Vec::new(),
                    &[Row(Some(Value::Text("x".into())), None, None)]
                ),
                Err(Failure::Aggregate(AggregateError::NotNumeric)),
                "{func:?}"
            );
        }
    }

    #[test]
    fn vectors_are_added_up_number_by_number() {
        let vector = |spelt: &str| Value::Vector(spelt.parse().expect("a vector"));
        let row = |spelt| Row(Some(vector(spelt)), None, None);
        let rows = [
            row("[1,2,3]"),
            Row(Some(Value::Null), None, None),
            row("[3,5,7]"),
        ];
        let folded = |func, rows: &[Row]| fold(func, Duplicates::Keep, Vec::new(), rows);
        let made = folded(AggregateFunc::Sum, &rows);
        assert_eq!(made, Ok(vector("[4,7,10]")));
        let made = folded(AggregateFunc::Avg, &rows);
        assert_eq!(made, Ok(vector("[2,3.5,5]")));
        let wrong = |why| Err(Failure::Aggregate(of_vectors(why)));
        let unequal = [row("[1,2]"), row("[3]")];
        let made = folded(AggregateFunc::Avg, &unequal);
        assert_eq!(made, wrong(VectorError::Unequal(2, 1)));
        // The mean is there where the sum is not.
        let great = [row("[3e38]"), row("[3e38]")];
        let made = folded(AggregateFunc::Avg, &great);
        assert_eq!(made, Ok(vector("[3e38]")));
        let made = folded(AggregateFunc::Sum, &great);
        assert_eq!(made, wrong(VectorError::TooGreat));
    }

    #[test]
    fn a_vector_and_a_number_are_not_added() {
        let one = Value::Vector("[1]".parse().expect("a vector"));
        for (first, second) in [(one.clone(), Value::Int64(1)), (Value::Int64(1), one)] {
            let rows = [Row(Some(first), None, None), Row(Some(second), None, None)];
            let made = fold(AggregateFunc::Sum, Duplicates::Keep, Vec::new(), &rows);
            assert!(made.is_err(), "{made:?}");
        }
    }
}
