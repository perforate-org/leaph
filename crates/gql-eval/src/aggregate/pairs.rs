//! What is told of pairs of numbers: how they go together, and the line that lies closest to them.

use std::num::NonZeroU64;

use leaph_gql::Value;
use leaph_gql::ast::PairFunc;

use super::{AggregateError, Count};
use crate::scalar::ExprEvaluationError;

/// The numbers of one side of the pairs.
#[derive(Clone, Copy, Debug, Default)]
struct Side {
    sum: f64,
    /// How far the numbers are from their mean: the sum of the squares.
    squares: f64,
}

/// The pairs `(y, x)` that came so far, as Youngs and Cramer add them up. This is how `PostgreSQL`
/// does it too, so that the last digits are the same.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Pairs {
    count: Count,
    y: Side,
    x: Side,
    /// The sum of how far each `x` is from its mean times how far its `y` is.
    products: f64,
}

impl Pairs {
    /// `times` pairs of `y` and `x`.
    pub(super) fn add(&mut self, y: f64, x: f64, times: NonZeroU64) -> Result<(), AggregateError> {
        let mut added = Count::default();
        added.add(times)?;
        if times == NonZeroU64::MIN && self.count.0 > 0 {
            return self.add_one(y, x);
        }
        let of = |number: f64| Side {
            sum: number * added.as_f64(),
            squares: 0.0,
        };
        *self = self.joined(Self {
            count: added,
            y: of(y),
            x: of(x),
            products: 0.0,
        })?;
        Ok(())
    }

    /// One more pair, where there is one already.
    fn add_one(&mut self, y: f64, x: f64) -> Result<(), AggregateError> {
        let before = self.count.as_f64();
        self.count.add(NonZeroU64::MIN)?;
        let count = self.count.as_f64();
        self.y.sum += y;
        self.x.sum += x;
        let off_y = y * count - self.y.sum;
        let off_x = x * count - self.x.sum;
        let scale = 1.0 / (count * before);
        self.y.squares += off_y * off_y * scale;
        self.x.squares += off_x * off_x * scale;
        self.products += off_x * off_y * scale;
        Ok(())
    }

    /// Those of both.
    pub(super) fn joined(self, more: Self) -> Result<Self, AggregateError> {
        if self.count.0 == 0 {
            return Ok(more);
        }
        if more.count.0 == 0 {
            return Ok(self);
        }
        let count = self.count.joined(more.count)?;
        let (before, after) = (self.count.as_f64(), more.count.as_f64());
        let share = before * after / count.as_f64();
        let apart = |one: Side, other: Side| one.sum / before - other.sum / after;
        let (apart_y, apart_x) = (apart(self.y, more.y), apart(self.x, more.x));
        let side = |one: Side, other: Side, apart: f64| Side {
            sum: one.sum + other.sum,
            squares: one.squares + other.squares + share * apart * apart,
        };
        Ok(Self {
            count,
            y: side(self.y, more.y, apart_y),
            x: side(self.x, more.x, apart_x),
            products: self.products + more.products + share * apart_x * apart_y,
        })
    }

    /// What `func` tells of them; `NULL` where they are too few, or where a line is as good as any.
    pub(super) fn tell(self, func: PairFunc) -> Result<Value, AggregateError> {
        if func == PairFunc::Count {
            return Ok(Value::Int64(self.count.0));
        }
        let told = self.number(func);
        // What is not a number was none in the pairs already, or there was no room for a sum.
        if told.is_some_and(f64::is_infinite) {
            return Err(ExprEvaluationError::NumericOverflow.into());
        }
        Ok(told.map_or(Value::Null, Value::Float64))
    }

    fn number(self, func: PairFunc) -> Option<f64> {
        let count = self.count.as_f64();
        let (y, x, products) = (self.y, self.x, self.products);
        let above = |divisor: f64| (divisor > 0.0).then_some(divisor);
        above(count)?;
        Some(match func {
            PairFunc::Count => count,
            PairFunc::MeanX => x.sum / count,
            PairFunc::MeanY => y.sum / count,
            PairFunc::SquaresX => x.squares,
            PairFunc::SquaresY => y.squares,
            PairFunc::Products => products,
            PairFunc::CovariancePop => products / count,
            PairFunc::CovarianceSamp => products / above(count - 1.0)?,
            PairFunc::Correlation => products / above(x.squares * y.squares)?.sqrt(),
            // Each `y` is the same, and so lies on the line.
            PairFunc::Fit if y.squares <= 0.0 => above(x.squares).map(|_| 1.0)?,
            PairFunc::Fit => products * products / (above(x.squares)? * y.squares),
            PairFunc::Slope => products / above(x.squares)?,
            PairFunc::Intercept => (y.sum - x.sum * products / above(x.squares)?) / count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAIRS: [(f64, f64); 6] = [
        (100.0, 1.0),
        (200.0, 2.0),
        (200.0, 3.0),
        (50.0, 4.0),
        (300.0, 6.0),
        (75.0, 7.0),
    ];

    fn of(pairs: &[(f64, f64)]) -> Pairs {
        let mut all = Pairs::default();
        for (y, x) in pairs {
            all.add(*y, *x, NonZeroU64::MIN).unwrap();
        }
        all
    }

    /// What `PostgreSQL` 16 tells of [`PAIRS`].
    const TOLD: [(PairFunc, &str); 12] = [
        (PairFunc::Count, "6"),
        (PairFunc::MeanX, "3.8333333333333335"),
        (PairFunc::MeanY, "154.16666666666666"),
        (PairFunc::SquaresX, "26.833333333333336"),
        (PairFunc::SquaresY, "45520.833333333336"),
        (PairFunc::Products, "79.16666666666669"),
        (PairFunc::CovariancePop, "13.194444444444448"),
        (PairFunc::CovarianceSamp, "15.833333333333337"),
        (PairFunc::Correlation, "0.07163082356938383"),
        (PairFunc::Fit, "0.0051309748852281945"),
        (PairFunc::Slope, "2.9503105590062115"),
        (PairFunc::Intercept, "142.85714285714286"),
    ];

    fn told(pairs: Pairs, func: PairFunc) -> String {
        let told = pairs.tell(func).unwrap();
        if let Value::Float64(number) = told {
            number.to_string()
        } else if let Value::Int64(count) = told {
            count.to_string()
        } else {
            format!("{told:?}")
        }
    }

    #[test]
    fn pairs_are_told_as_postgresql_tells_them() {
        for (func, expected) in TOLD {
            assert_eq!(told(of(&PAIRS), func), expected, "{func:?}");
        }
        assert_eq!(TOLD.map(|(func, _)| func), PairFunc::ALL);
    }

    #[test]
    fn some_and_then_others_are_all_of_them() {
        for at in 0..=PAIRS.len() {
            let (some, others) = PAIRS.split_at(at);
            let all = of(some).joined(of(others)).unwrap();
            for (func, expected) in TOLD {
                let expected: f64 = expected.parse().unwrap();
                let found: f64 = told(all, func).parse().unwrap();
                let is_near = (found - expected).abs() <= expected.abs() * 1e-12;
                assert!(is_near, "{func:?} at {at}: {found}");
            }
        }
    }

    #[test]
    fn a_pair_counts_as_often_as_it_comes() {
        let twice = NonZeroU64::new(2).unwrap();
        let mut together = of(&PAIRS[..2]);
        together.add(50.0, 4.0, twice).unwrap();
        let apart = of(&[PAIRS[0], PAIRS[1], PAIRS[3], PAIRS[3]]);
        assert_eq!(told(together, PairFunc::Count), "4");
        for func in PairFunc::ALL {
            let [one, other] =
                [together, apart].map(|pairs| told(pairs, func).parse::<f64>().unwrap());
            assert!((one - other).abs() <= other.abs() * 1e-12, "{func:?}");
        }
    }

    #[test]
    fn too_few_or_like_pairs_tell_nothing() {
        let said = |pairs: &[(f64, f64)]| {
            let pairs = of(pairs);
            PairFunc::ALL.map(|func| told(pairs, func)).join(" ")
        };
        assert_eq!(
            said(&[]),
            ["0"]
                .into_iter()
                .chain(["Null"; 11])
                .collect::<Vec<_>>()
                .join(" ")
        );
        assert_eq!(
            said(&[(3.0, 2.0)]),
            "1 2 3 0 0 0 0 Null Null Null Null Null"
        );
        let of_one_x = [(1.0, 2.0), (3.0, 2.0)];
        assert_eq!(said(&of_one_x), "2 2 2 0 2 0 0 0 Null Null Null Null");
        let of_one_y = [(2.0, 1.0), (2.0, 3.0)];
        assert_eq!(said(&of_one_y), "2 2 2 2 0 0 0 0 Null 1 0 2");
    }

    #[test]
    fn a_sum_that_has_no_room_is_refused() {
        let pairs = of(&[(f64::MAX, 1.0), (f64::MAX, 2.0)]);
        assert_eq!(
            pairs.tell(PairFunc::MeanY),
            Err(ExprEvaluationError::NumericOverflow.into())
        );
        assert_eq!(pairs.tell(PairFunc::MeanX), Ok(Value::Float64(1.5)));
    }
}
