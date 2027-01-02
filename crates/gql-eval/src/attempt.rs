//! What came of computing a value that may not be one: `attempt(value)`, which never fails.
//!
//! It is a record. Of a value, it has that as its `value`; of an error, it has the state, the
//! message, the detail and the hint, and no value. What of them is not there is NULL to whoever
//! reads it.
//!
//! By the time that [`eval_postgres_function`](crate::postgres::eval_postgres_function) is called,
//! the value has been computed. So a host that is to have errors be values computes the argument of
//! [`PostgresFunction::Attempt`](leaph_gql::postgres::PostgresFunction::Attempt) itself, and gives
//! what came of it to [`attempted`].

use std::borrow::Cow;

use leaph_gql::Value;
use leaph_gql::postgres::Attempted;

use crate::scalar::ExprEvaluationError;

/// What is told of an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    state: String,
    message: String,
    detail: Option<String>,
    hint: Option<String>,
}

impl Failed {
    /// One of this `state`, five letters as `PostgreSQL` has them, that says `message`.
    #[must_use]
    pub fn new(state: &str, message: String) -> Self {
        Self {
            state: state.to_owned(),
            message,
            detail: None,
            hint: None,
        }
    }

    /// The record of it.
    #[must_use]
    pub fn into_value(self) -> Value {
        let said = [
            (Attempted::State, Some(self.state)),
            (Attempted::Message, Some(self.message)),
            (Attempted::Detail, self.detail),
            (Attempted::Hint, self.hint),
        ];
        let said = said.into_iter().filter_map(|(field, said)| {
            said.map(|said| (field.name().to_owned(), Value::Text(said)))
        });
        Value::Record(said.collect())
    }
}

impl From<&ExprEvaluationError> for Failed {
    fn from(why: &ExprEvaluationError) -> Self {
        Self {
            detail: why.detail().map(Cow::into_owned),
            hint: why.hint().map(Cow::into_owned),
            ..Self::new(why.state(), why.to_string())
        }
    }
}

/// The record of a value, or of why there is none.
#[must_use]
pub fn attempted(came: Result<Value, Failed>) -> Value {
    came.map_or_else(Failed::into_value, |value| {
        Value::Record(vec![(Attempted::Value.name().to_owned(), value)])
    })
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;

    use super::{Failed, attempted};
    use crate::scalar::ExprEvaluationError;
    use crate::wrong::Raised;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    /// The names and values of the record `of`.
    fn fields(of: Value) -> Vec<(String, Value)> {
        let Value::Record(fields) = of else {
            return Vec::new();
        };
        fields
    }

    #[test]
    fn a_value_is_there_and_nothing_else() {
        let one = vec![("value".to_owned(), Value::Int32(1))];
        assert_eq!(fields(attempted(Ok(Value::Int32(1)))), one);
    }

    #[test]
    fn an_error_is_told_as_a_client_is_told_of_it() {
        let why = ExprEvaluationError::DivisionByZero;
        let told = [("state", "22012"), ("message", "division by zero")];
        let told: Vec<_> = told
            .map(|(name, said)| (name.to_owned(), text(said)))
            .into();
        assert_eq!(fields(attempted(Err(Failed::from(&why)))), told);
    }

    #[test]
    fn what_is_raised_says_all_that_it_has() {
        let said = ["P0001", "no", "because", "do"].map(text);
        let raised = Raised::of(said.each_ref());
        let why = raised.map(|why| ExprEvaluationError::Raised(Box::new(why)));
        let why = why.as_ref().map(Failed::from).map(Failed::into_value);
        let names = ["state", "message", "detail", "hint"].map(str::to_owned);
        let all: Vec<_> = names.into_iter().zip(said).collect();
        assert_eq!(why.map(fields), Some(all));
    }
}
