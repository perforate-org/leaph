//! Each value against what its definition says of every row by itself.

use std::cell::Cell;

use leaph_gql::Value;
use leaph_gql::ast::{
    AggregateFunc, FrameBound, FrameExclusion, FrameUnit, NullOrder, Ranking, SortDirection,
    WindowFrame, WindowFunction,
};

use super::{Part, Rows, WindowError, parts};
use crate::aggregate::{Accumulator, AggregateError, Duplicates, Operands};
use crate::first::First;
use crate::sort_order::SortKey;

/// Rows of a key and a value; an expression is a column or a constant.
struct Table(Vec<[Value; 2]>);

/// The same rows, where the values made of them are counted and may be so many.
struct Counted {
    table: Table,
    left: Cell<usize>,
}

enum Expr {
    Column(usize),
    Always(Value),
}

/// The aggregate of the values that are not equal to the last.
struct Fold(AggregateFunc, Duplicates, Option<Value>);

#[derive(Debug, PartialEq)]
enum Failure {
    Window(WindowError),
    Aggregate(AggregateError),
    Crowded,
}

impl From<WindowError> for Failure {
    fn from(error: WindowError) -> Self {
        Self::Window(error)
    }
}

impl From<AggregateError> for Failure {
    fn from(error: AggregateError) -> Self {
        Self::Aggregate(error)
    }
}

struct Operand(Value);

impl Operands for Operand {
    type Error = Failure;

    fn value(&self) -> Result<Value, Failure> {
        Ok(self.0.clone())
    }

    fn second(&self) -> Result<Value, Failure> {
        Ok(Value::Float64(0.5))
    }

    fn sort_keys(&self) -> Result<Vec<Value>, Failure> {
        Ok(vec![self.0.clone()])
    }
}

impl Rows<Expr, Fold> for Table {
    type Error = Failure;

    fn eval(&self, expr: &Expr, row: usize) -> Result<Value, Failure> {
        Ok(match expr {
            Expr::Column(column) => self.0[row][*column].clone(),
            Expr::Always(value) => value.clone(),
        })
    }

    fn empty(&self, aggregate: &Fold) -> Result<Accumulator, Failure> {
        Ok(Accumulator::new(aggregate.0, aggregate.1, Vec::new())?)
    }

    fn fold(&self, of: &Fold, row: usize, folded: &mut Accumulator) -> Result<(), Failure> {
        let value = self.0[row][1].clone();
        if of.2.as_ref() == Some(&value) {
            return Ok(());
        }
        folded.update(&Operand(value))
    }
}

impl Rows<Expr, Fold> for Counted {
    type Error = Failure;

    fn eval(&self, expr: &Expr, row: usize) -> Result<Value, Failure> {
        self.table.eval(expr, row)
    }

    fn empty(&self, aggregate: &Fold) -> Result<Accumulator, Failure> {
        self.table.empty(aggregate)
    }

    fn fold(&self, of: &Fold, row: usize, folded: &mut Accumulator) -> Result<(), Failure> {
        self.table.fold(of, row, folded)
    }

    fn keep(&self, _: &Value) -> Result<(), Failure> {
        let left = self.left.get().checked_sub(1).ok_or(Failure::Crowded)?;
        self.left.set(left);
        Ok(())
    }
}

fn int(value: i64) -> Value {
    Value::Int64(value)
}

/// Keys that repeat, some NULL, and values of all signs, some NULL.
fn table(rows: i64) -> Table {
    let rows = (0..rows).map(|row| {
        let mixed = (row * 7919 + 13) % 101;
        let key = if mixed % 9 == 0 {
            Value::Null
        } else {
            int(mixed % 13)
        };
        let value = if mixed % 7 == 0 {
            Value::Null
        } else {
            int(mixed - 50)
        };
        [key, value]
    });
    Table(rows.collect())
}

/// The one part of `table`, by its key in `order`.
fn whole(table: &Table, order: &[SortKey]) -> Part {
    let rows = table.0.iter().map(|[key, _]| {
        let keys = order.iter().map(|_| key.clone()).collect();
        Ok::<_, WindowError>((Vec::new(), keys))
    });
    let mut parts = parts(rows, order, None).unwrap();
    assert_eq!(parts.len(), 1);
    parts.remove(0)
}

const ASCENDING: SortKey = SortKey::new(None, None);
const DESCENDING: SortKey = SortKey::new(Some(SortDirection::Desc), Some(NullOrder::Last));

/// Where a frame begins or ends, by how far that is from the row; without a number, at the end of
/// the part.
type Bound = Option<i64>;

/// Whether the row at `other` is in the frame of the row at `place`, by definition.
fn is_in(
    (table, part): (&Table, &Part),
    (unit, [start, end], exclusion): (FrameUnit, [Bound; 2], FrameExclusion),
    order: SortKey,
    [place, other]: [usize; 2],
) -> bool {
    let rows = part.rows();
    let key = |place: usize| table.0[rows[place]][0].clone();
    let group = |place: usize| {
        let before = (1..=place).filter(|place| key(*place) != key(place - 1));
        i64::try_from(before.count()).unwrap()
    };
    let far = i64::MAX;
    let apart = match unit {
        FrameUnit::Rows => i64::try_from(other).unwrap() - i64::try_from(place).unwrap(),
        FrameUnit::Groups => group(other) - group(place),
        FrameUnit::Range => match (key(place), key(other)) {
            (Value::Null, Value::Null) => 0,
            (Value::Int64(here), Value::Int64(there)) if order.is_descending() => here - there,
            (Value::Int64(here), Value::Int64(there)) => there - here,
            // As far as the end of the part.
            _ if other < place => -far,
            _ => far,
        },
    };
    // NULL is as near to NULL as any frame asks.
    let is_beside =
        unit == FrameUnit::Range && [place, other].map(key) == [Value::Null, Value::Null];
    let is_framed =
        is_beside || start.is_none_or(|start| apart >= start) && end.is_none_or(|end| apart <= end);
    let is_peer = key(place) == key(other);
    is_framed
        && match exclusion {
            FrameExclusion::NoOthers => true,
            FrameExclusion::CurrentRow => place != other,
            FrameExclusion::Group => !is_peer,
            FrameExclusion::Ties => !is_peer || place == other,
        }
}

fn bound(from: Bound, unbounded: FrameBound<Expr>) -> FrameBound<Expr> {
    match from {
        None => unbounded,
        Some(0) => FrameBound::CurrentRow,
        Some(before @ ..0) => FrameBound::Preceding(Expr::Always(int(-before))),
        Some(after) => FrameBound::Following(Expr::Always(int(after))),
    }
}

fn frame(
    unit: FrameUnit,
    [start, end]: [Bound; 2],
    exclusion: FrameExclusion,
) -> WindowFrame<Expr> {
    WindowFrame {
        unit,
        start: bound(start, FrameBound::UnboundedPreceding),
        end: bound(end, FrameBound::UnboundedFollowing),
        exclusion,
    }
}

/// Whether two values are the same, but for how a float is rounded.
fn are_near(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Float64(left), Value::Float64(right)) => (left - right).abs() < 1e-9,
        _ => left == right,
    }
}

/// `function` of each row of a frame is what it is of the rows that `is_in` tells.
fn is_as_defined(
    (table, part): (&Table, &Part),
    of: (FrameUnit, [Bound; 2], FrameExclusion),
    order: SortKey,
) {
    let rows = part.rows();
    let frame = frame(of.0, of.1, of.2);
    let places = 0..rows.len();
    let framed: Vec<Vec<usize>> = places
        .clone()
        .map(|place| {
            let all = places.clone();
            all.filter(|other| is_in((table, part), of, order, [place, *other]))
                .map(|place| rows[place])
                .collect()
        })
        .collect();
    let check = |name: &str, function, expected: &dyn Fn(&[usize]) -> Value| {
        let found = part
            .values(table, (&function, &frame), &mut usize::from(u16::MAX))
            .unwrap();
        assert_eq!(found.len(), rows.len());
        for (place, (found, framed)) in found.iter().zip(&framed).enumerate() {
            let expected = expected(framed);
            assert!(
                are_near(found, &expected),
                "{name} {of:?} at {place}: {found:?}, not {expected:?}"
            );
        }
    };
    let value = |row: Option<&usize>| row.map_or(Value::Null, |row| table.0[*row][1].clone());
    let column = || Expr::Column(1);
    check("first", WindowFunction::FirstValue(column()), &|rows| {
        value(rows.first())
    });
    check("last", WindowFunction::LastValue(column()), &|rows| {
        value(rows.last())
    });
    for nth in 1..5 {
        let third = WindowFunction::NthValue {
            value: column(),
            nth: Expr::Always(int(nth)),
        };
        let before = usize::try_from(nth).unwrap() - 1;
        check("nth", third, &|rows| value(rows.get(before)));
    }
    for (func, duplicates) in [
        (AggregateFunc::CountStar, Duplicates::Keep),
        (AggregateFunc::Count, Duplicates::Keep),
        (AggregateFunc::Count, Duplicates::Drop),
        (AggregateFunc::Sum, Duplicates::Keep),
        (AggregateFunc::Min, Duplicates::Keep),
        (AggregateFunc::Max, Duplicates::Keep),
        (AggregateFunc::Avg, Duplicates::Keep),
        (AggregateFunc::StddevSamp, Duplicates::Keep),
        (AggregateFunc::BitXor, Duplicates::Keep),
        (AggregateFunc::BitAnd, Duplicates::Drop),
        (AggregateFunc::Collect, Duplicates::Keep),
        (AggregateFunc::PercentileDisc, Duplicates::Keep),
    ] {
        let fold = || Fold(func, duplicates, Some(int(1)));
        let expected = |rows: &[usize]| {
            let mut folded = table.empty(&fold()).unwrap();
            for row in rows {
                table.fold(&fold(), *row, &mut folded).unwrap();
            }
            folded.finish().unwrap()
        };
        check(
            &format!("{func:?}"),
            WindowFunction::Aggregate(fold()),
            &expected,
        );
    }
}

#[test]
fn a_value_is_of_the_rows_of_its_frame() {
    let table = table(37);
    let bounds = [
        [None, Some(0)],
        [None, None],
        [Some(0), None],
        [Some(0), Some(0)],
        [Some(-2), Some(1)],
        [Some(-3), Some(-1)],
        [Some(1), Some(4)],
        [Some(-1), Some(-3)],
        [Some(30), Some(60)],
        [Some(-60), Some(-30)],
        [None, Some(-2)],
        [Some(3), None],
    ];
    for order in [ASCENDING, DESCENDING] {
        let part = whole(&table, &[order]);
        for unit in [FrameUnit::Rows, FrameUnit::Range, FrameUnit::Groups] {
            for bounds in bounds {
                for exclusion in [
                    FrameExclusion::NoOthers,
                    FrameExclusion::CurrentRow,
                    FrameExclusion::Group,
                    FrameExclusion::Ties,
                ] {
                    is_as_defined((&table, &part), (unit, bounds, exclusion), order);
                }
            }
        }
    }
}

/// `function` of each row of `table`, by its key.
fn values(
    table: &Table,
    function: &WindowFunction<Expr, Fold>,
    frame: &WindowFrame<Expr>,
) -> Result<Vec<Value>, Failure> {
    whole(table, &[ASCENDING]).values(table, (function, frame), &mut usize::from(u16::MAX))
}

/// Rows of these keys, whose values are the numbers of the rows.
fn keyed(keys: impl IntoIterator<Item = Value>) -> Table {
    let rows = keys.into_iter().zip(0..);
    Table(rows.map(|(key, row)| [key, int(row)]).collect())
}

#[test]
fn a_row_is_told_its_place_by_its_peers() {
    let table = keyed([5, 1, 1, 9, 5, 5].map(int));
    let part = whole(&table, &[ASCENDING]);
    assert_eq!(part.rows(), [1, 2, 0, 4, 5, 3]);
    let of = |function| values(&table, &function, &WindowFrame::standard()).unwrap();
    let ints = |values: [i64; 6]| values.map(int).to_vec();
    let floats = |values: [f64; 6]| values.map(Value::Float64).to_vec();
    assert_eq!(of(WindowFunction::RowNumber), ints([1, 2, 3, 4, 5, 6]));
    assert_eq!(of(WindowFunction::Rank), ints([1, 1, 3, 3, 3, 6]));
    assert_eq!(of(WindowFunction::DenseRank), ints([1, 1, 2, 2, 2, 3]));
    let third = 2.0 / 6.0;
    let shares = floats([third, third, 5.0 / 6.0, 5.0 / 6.0, 5.0 / 6.0, 1.0]);
    assert_eq!(of(WindowFunction::CumeDist), shares);
    assert_eq!(
        of(WindowFunction::PercentRank),
        floats([0.0, 0.0, 0.4, 0.4, 0.4, 1.0])
    );
    let ntile = |buckets| of(WindowFunction::Ntile(Expr::Always(buckets)));
    assert_eq!(ntile(int(4)), ints([1, 1, 2, 2, 3, 4]));
    assert_eq!(ntile(int(3)), ints([1, 1, 2, 2, 3, 3]));
    assert_eq!(ntile(int(1)), ints([1; 6]));
    assert_eq!(ntile(int(100)), ints([1, 2, 3, 4, 5, 6]));
    assert_eq!(ntile(Value::Null), vec![Value::Null; 6]);
    // The only row there is comes before no other.
    let one = values(
        &keyed([int(1)]),
        &WindowFunction::PercentRank,
        &WindowFrame::standard(),
    );
    assert_eq!(one, Ok(vec![Value::Float64(0.0)]));
}

#[test]
fn a_row_is_shown_the_values_before_and_after_it() {
    let table = keyed([1, 2, 3, 4].map(int));
    let of = |function| values(&table, &function, &WindowFrame::standard()).unwrap();
    let lag = |offset: Option<Expr>, default: Option<Expr>| {
        of(WindowFunction::Lag {
            value: Expr::Column(1),
            offset,
            default,
        })
    };
    let always = |value| Some(Expr::Always(value));
    let null = Value::Null;
    assert_eq!(lag(None, None), [null.clone(), int(0), int(1), int(2)]);
    assert_eq!(
        lag(always(int(3)), always(int(-1))),
        [-1, -1, -1, 0].map(int)
    );
    // As many rows as the key of the row says.
    assert_eq!(lag(Some(Expr::Column(0)), always(int(7))), [7; 4].map(int));
    assert_eq!(lag(always(int(0)), None), [0, 1, 2, 3].map(int));
    assert_eq!(
        lag(always(int(-1)), None),
        [int(1), int(2), int(3), null.clone()]
    );
    assert_eq!(
        lag(always(null.clone()), always(int(7))),
        vec![null.clone(); 4]
    );
    assert_eq!(lag(None, Some(Expr::Column(0))), [1, 0, 1, 2].map(int));
    let lead = of(WindowFunction::Lead {
        value: Expr::Column(1),
        offset: always(int(2)),
        default: None,
    });
    assert_eq!(lead, [int(2), int(3), null.clone(), null]);
}

#[test]
fn a_range_goes_by_what_is_added_to_a_key() {
    const DAY: i64 = 86_400_000_000_000;
    let counted = |keys: Vec<Value>, offset: Value| {
        let frame = WindowFrame {
            start: FrameBound::Preceding(Expr::Always(offset)),
            ..WindowFrame::standard()
        };
        let count = Fold(AggregateFunc::CountStar, Duplicates::Keep, None);
        values(&keyed(keys), &WindowFunction::Aggregate(count), &frame)
    };
    let days = [1, 2, 3, 7, 8].map(Value::Date).to_vec();
    let two = Value::Duration(0, 2 * DAY);
    assert_eq!(
        counted(days.clone(), two),
        Ok([1, 2, 3, 1, 2].map(int).to_vec())
    );
    // Past the least number there is, and NULL is near NULL alone.
    let ends = vec![
        int(i64::MIN),
        int(i64::MIN + 5),
        int(0),
        Value::Null,
        Value::Null,
    ];
    let far = counted(ends, int(100));
    assert_eq!(far, Ok([1, 2, 1, 2, 2].map(int).to_vec()));
    let floats = [0.5, 1.0, 1.75].map(Value::Float64).to_vec();
    assert_eq!(
        counted(floats, Value::Float64(0.75)),
        Ok([1, 2, 2].map(int).to_vec())
    );
    let refused = |keys, offset| counted(keys, offset).unwrap_err();
    let offset = Failure::Window(WindowError::Offset);
    assert_eq!(refused(vec![int(1)], int(-1)), offset);
    assert_eq!(refused(vec![int(1)], Value::Null), offset);
    assert_eq!(refused(days.clone(), Value::Duration(0, -1)), offset);
    assert_eq!(refused(days.clone(), Value::Duration(-1, 29 * DAY)), offset);
    let text = Value::Text("a".into());
    assert_eq!(
        refused(vec![text], int(1)),
        Failure::Window(WindowError::Range)
    );
}

#[test]
fn what_is_no_number_of_rows_is_refused() {
    let table = keyed([1, 2].map(int));
    let refused = |function: WindowFunction<Expr, Fold>, frame: &WindowFrame<Expr>| {
        let Failure::Window(error) = values(&table, &function, frame).unwrap_err() else {
            panic!("an error of the window");
        };
        error
    };
    let standard = WindowFrame::standard();
    let always = |value| Expr::Always(value);
    let first = || WindowFunction::FirstValue(Expr::Column(1));
    for unit in [FrameUnit::Rows, FrameUnit::Groups] {
        for offset in [int(-1), Value::Null, Value::Float64(1.0)] {
            let frame = WindowFrame {
                unit,
                start: FrameBound::Preceding(always(offset)),
                ..WindowFrame::standard()
            };
            assert_eq!(refused(first(), &frame), WindowError::Offset);
        }
    }
    let ntile = |buckets| WindowFunction::Ntile(always(buckets));
    for buckets in [int(0), int(-1), Value::Float64(2.0)] {
        assert_eq!(refused(ntile(buckets), &standard), WindowError::Buckets);
    }
    let nth = |nth| WindowFunction::NthValue {
        value: Expr::Column(1),
        nth: always(nth),
    };
    assert_eq!(refused(nth(int(0)), &standard), WindowError::Nth);
    assert_eq!(
        values(&table, &nth(Value::Null), &standard),
        Ok(vec![Value::Null; 2])
    );
    let lag = WindowFunction::Lag {
        value: Expr::Column(1),
        offset: Some(always(Value::Bool(true))),
        default: None,
    };
    assert_eq!(refused(lag, &standard), WindowError::Shift);
    // Two keys are no one to add to.
    let frame = frame(FrameUnit::Range, [Some(-1), None], FrameExclusion::NoOthers);
    let two = whole(&table, &[ASCENDING; 2]);
    assert_eq!(
        two.values(&table, (&first(), &frame), &mut 9),
        Err(Failure::Window(WindowError::Range))
    );
}

#[test]
fn values_that_hold_their_rows_hold_no_more_than_they_may() {
    let table = keyed([1, 2, 3].map(int));
    let part = whole(&table, &[ASCENDING]);
    let collect = Fold(AggregateFunc::Collect, Duplicates::Keep, None);
    let collect = WindowFunction::Aggregate(collect);
    let of = |left: &mut usize| part.values(&table, (&collect, &WindowFrame::standard()), left);
    // One, two and three rows.
    assert_eq!(of(&mut 5), Err(Failure::Window(WindowError::TooMany)));
    let mut left = 8;
    assert_eq!(of(&mut left).unwrap().len(), 3);
    assert_eq!(left, 2);
    let sum = Fold(AggregateFunc::Sum, Duplicates::Keep, None);
    let sums = part.values(
        &table,
        (&WindowFunction::Aggregate(sum), &WindowFrame::standard()),
        &mut 0,
    );
    assert_eq!(sums, Ok([0, 1, 3].map(int).to_vec()));
}

#[test]
fn each_value_that_stays_is_told_of() {
    let column = || Expr::Column(1);
    let shift = |offset, default| WindowFunction::Lag {
        value: column(),
        offset,
        default,
    };
    let fold = |func, duplicates| WindowFunction::Aggregate(Fold(func, duplicates, None));
    let nth = WindowFunction::NthValue {
        value: column(),
        nth: Expr::Always(int(2)),
    };
    let all = [None, None];
    let two = [Some(-1), Some(0)];
    // Of three rows.
    for (function, bounds, times) in [
        (WindowFunction::RowNumber, all, 0),
        // The value of each row, and the one that is found for it.
        (WindowFunction::FirstValue(column()), all, 6),
        (WindowFunction::LastValue(column()), all, 6),
        (nth, all, 9),
        (shift(None, None), all, 6),
        (shift(Some(Expr::Always(int(1))), Some(column())), all, 12),
        (fold(AggregateFunc::Max, Duplicates::Keep), all, 3),
        // Where rows leave the frame, the greatest of those from each on.
        (fold(AggregateFunc::Max, Duplicates::Keep), two, 5),
        (fold(AggregateFunc::Sum, Duplicates::Keep), two, 3),
        // Once more for the rows before it was seen that a row cannot leave.
        (fold(AggregateFunc::Count, Duplicates::Drop), two, 5),
        (fold(AggregateFunc::Collect, Duplicates::Keep), all, 3),
    ] {
        let table = keyed([1, 2, 3].map(int));
        let part = whole(&table, &[ASCENDING]);
        let left = Cell::new(times);
        let counted = Counted { table, left };
        let frame = frame(FrameUnit::Rows, bounds, FrameExclusion::NoOthers);
        let values = || part.values(&counted, (&function, &frame), &mut 9);
        assert_eq!(values().map(|values| values.len()), Ok(3));
        assert_eq!(counted.left.take(), 0);
        if let Some(fewer) = times.checked_sub(1) {
            counted.left.set(fewer);
            assert_eq!(values(), Err(Failure::Crowded));
        }
    }
}

#[test]
fn rows_are_parted_by_what_is_equal() {
    let by = [
        int(1),
        Value::Null,
        Value::Float64(1.0),
        Value::Null,
        int(2),
    ];
    let rows = by
        .into_iter()
        .map(|by| Ok::<_, WindowError>((vec![by], Vec::new())));
    let parts = parts(rows, &[], None).unwrap();
    let rows: Vec<_> = parts.iter().map(Part::rows).collect();
    assert_eq!(rows, [&[0, 2][..], &[1, 3], &[4]]);
}

/// The numbers of the rows of each part of `keys`, a part and a key each, that `first` asks for.
fn firsts(keys: &[[i64; 2]], order: SortKey, first: Option<First>) -> Vec<Vec<usize>> {
    let rows = keys.iter().map(|[by, key]| {
        let key = if *key == 0 { Value::Null } else { int(*key) };
        Ok::<_, WindowError>((vec![int(*by)], vec![key]))
    });
    let parts = parts(rows, &[order], first).unwrap();
    parts.iter().map(|part| part.rows().to_vec()).collect()
}

#[test]
fn the_first_rows_are_those_that_have_the_first_numbers() {
    // Many parts of a few rows and few of many, with peers and without.
    for (parts_of, keys_of) in [(1, 7), (1, 900), (3, 40), (200, 5)] {
        let mut seed = 11_i64;
        let mut next = |of: i64| {
            seed = (seed * 1_103_515_245 + 12_345) % 2_147_483_648;
            seed / 65_536 % of
        };
        let keys: Vec<_> = (0..900).map(|_| [next(parts_of), next(keys_of)]).collect();
        for order in [ASCENDING, DESCENDING] {
            let all = firsts(&keys, order, None);
            for most in [0, 1, 2, 10, 33, 1000] {
                for by in [Ranking::RowNumber, Ranking::Rank, Ranking::DenseRank] {
                    let wanted = all.iter().map(|part| {
                        let numbers = numbers(part.iter().map(|row| keys[*row][1]), by);
                        let rows = part.iter().zip(numbers);
                        let rows = rows.filter(|(_, number)| *number <= most);
                        rows.map(|(row, _)| *row).collect::<Vec<_>>()
                    });
                    let wanted: Vec<_> = wanted.collect();
                    let first = Some(First { by, most });
                    assert_eq!(firsts(&keys, order, first), wanted, "{by:?} {most}");
                }
            }
        }
    }
}

/// What `by` numbers rows of these `keys`, by definition.
fn numbers(keys: impl Iterator<Item = i64>, by: Ranking) -> Vec<usize> {
    let mut starts: Vec<usize> = Vec::new();
    let mut last = None;
    let rows = keys.enumerate().map(|(place, key)| {
        if last.replace(key) != Some(key) {
            starts.push(place + 1);
        }
        match by {
            Ranking::RowNumber => place + 1,
            Ranking::Rank => starts[starts.len() - 1],
            Ranking::DenseRank => starts.len(),
        }
    });
    rows.collect()
}

#[test]
fn an_error_of_a_row_is_the_error_of_the_parts() {
    let rows = [Ok((Vec::new(), Vec::new())), Err(WindowError::Nth)];
    assert_eq!(parts(rows, &[], None).unwrap_err(), WindowError::Nth);
}
