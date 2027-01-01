//! Quoted literals that say a date or a time by when they are read: `'today'::date`.

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, Expr, ExprKind, ValueType, for_each_immediate_child_expr};

use super::is_moment;

/// The words that say one.
const WORDS: [&str; 4] = ["now", "today", "tomorrow", "yesterday"];

/// The nanoseconds of a day.
const DAY: i64 = 86_400_000_000_000;

/// Which of them `spelt` is, whatever its case.
fn word(spelt: &str) -> Option<&'static str> {
    let spelt = spelt.trim();
    WORDS
        .into_iter()
        .find(|word| word.eq_ignore_ascii_case(spelt))
}

/// Whether `spelt` may say one.
pub(crate) fn is_spoken(spelt: &str) -> bool {
    word(spelt).is_some()
}

/// What `spelt` is as a `declared`, if that is a type of dates and times and it says one by
/// when it is read.
pub(crate) fn spoken(spelt: &str, declared: &ValueType) -> Option<Expr> {
    if let ValueType::NotNull(inner) = declared {
        return spoken(spelt, inner);
    }
    let word = word(spelt)?;
    let is_now = word == "now";
    let today = || Expr::new(ExprKind::CurrentDate);
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the others are no such types"
    )]
    let now = match declared {
        ValueType::Date => ExprKind::CurrentDate,
        ValueType::Timestamp | ValueType::LocalDateTime { .. } => ExprKind::CurrentLocalTimestamp,
        ValueType::Time | ValueType::LocalTime { .. } if is_now => ExprKind::CurrentLocalTime,
        ValueType::ZonedTime { .. } if is_now => ExprKind::CurrentTime,
        declared if is_moment(declared) => ExprKind::CurrentTimestamp,
        _ => return None,
    };
    let moved = |op| {
        let day = Expr::new(ExprKind::Literal(Value::Duration(0, DAY)));
        Expr::new(ExprKind::BinaryOp {
            left: Box::new(today()),
            op,
            right: Box::new(day),
        })
    };
    Some(match word {
        "today" => today(),
        "tomorrow" => moved(BinaryOp::Add),
        "yesterday" => moved(BinaryOp::Sub),
        _ => Expr::new(now),
    })
}

/// Whether `expr` is another by when it is read.
pub(crate) fn is_by_the_clock(expr: &Expr) -> bool {
    let mut found = matches!(
        expr.kind,
        ExprKind::CurrentDate
            | ExprKind::CurrentTime
            | ExprKind::CurrentTimestamp
            | ExprKind::CurrentLocalTime
            | ExprKind::CurrentLocalTimestamp
    );
    for_each_immediate_child_expr(expr, |child| found = found || is_by_the_clock(child));
    found
}
