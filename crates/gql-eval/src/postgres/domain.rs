//! The values of a domain.

use leaph_gql::Value;

use crate::scalar::ExprEvaluationError;

/// `value`, which is not NULL.
pub(super) fn present(value: &Value) -> Result<Value, ExprEvaluationError> {
    if *value == Value::Null {
        return Err(ExprEvaluationError::NullInDomain);
    }
    Ok(value.clone())
}

/// `value`, of which each of `kept` says whether it keeps to a rule.
pub(super) fn keeping(value: &Value, kept: &[Value]) -> Result<Value, ExprEvaluationError> {
    if kept.contains(&Value::Bool(false)) {
        return Err(ExprEvaluationError::OutsideDomain);
    }
    Ok(value.clone())
}

#[cfg(test)]
mod tests {
    use leaph_gql::postgres::PostgresFunction;

    use super::*;
    use crate::postgres::eval_postgres_function;

    #[test]
    fn only_what_is_known_to_break_a_rule_is_refused() {
        let name = || Value::Text("small".to_owned());
        let names = Value::List(vec![name(), name()]);
        let keeping = |value: Value, kept: Vec<Value>| {
            let arguments = [value, name(), names.clone(), Value::List(kept)];
            eval_postgres_function(PostgresFunction::Keeping, &arguments)
        };
        let [yes, no] = [true, false].map(Value::Bool);
        let one = Value::Int32(1);
        for kept in [[yes.clone(), yes.clone()], [Value::Null, yes.clone()]] {
            assert_eq!(keeping(one.clone(), kept.clone().into()), Ok(one.clone()));
            assert_eq!(keeping(Value::Null, kept.into()), Ok(Value::Null));
        }
        let broken = Err(ExprEvaluationError::OutsideDomain);
        assert_eq!(keeping(one.clone(), vec![yes, no.clone()]), broken);
        assert_eq!(keeping(Value::Null, vec![no, Value::Null]), broken);
    }

    #[test]
    fn a_domain_may_have_no_null() {
        let present = |value| {
            let name = Value::Text("small".to_owned());
            eval_postgres_function(PostgresFunction::Present, &[value, name])
        };
        assert_eq!(present(Value::Int32(1)), Ok(Value::Int32(1)));
        let none = Err(ExprEvaluationError::NullInDomain);
        assert_eq!(present(Value::Null), none);
    }
}
