//! Addresses and networks of the Internet.

use leaph_gql::Value;
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::value::network::Network;

use super::INVALID;
use crate::json::integer;
use crate::scalar::ExprEvaluationError;

/// What `function` makes of addresses, if it is one of these.
pub(super) fn made(
    function: PostgresFunction,
    arguments: &[Value],
) -> Option<Result<Value, ExprEvaluationError>> {
    let (address, rest) = arguments.split_first()?;
    let address = of(address)?;
    match rest {
        [] => of_one(function, address, arguments).map(Ok),
        [other] => match of(other) {
            Some(other) => of_two(function, address, other),
            None => with_number(function, address, integer(other)?),
        },
        _ => None,
    }
}

/// The address or the network that `value` is.
const fn of(value: &Value) -> Option<Network> {
    match value {
        Value::Inet(address) | Value::Cidr(address) => Some(*address),
        _ => None,
    }
}

/// What `function` makes of `address`, which is what `arguments` are, if it is one of these.
fn of_one(function: PostgresFunction, address: Network, arguments: &[Value]) -> Option<Value> {
    Some(match function {
        PostgresFunction::Host => Value::Text(Network::host(address.address()).to_string()),
        PostgresFunction::Abbreviated => Value::Text(match arguments {
            [Value::Cidr(_)] => address.abbreviated(),
            _ => address.to_string(),
        }),
        PostgresFunction::MaskLength => Value::Int32(address.bits().into()),
        PostgresFunction::Family => Value::Int32(if address.address().is_ipv4() { 4 } else { 6 }),
        PostgresFunction::NetworkOf => Value::Cidr(address.network()),
        PostgresFunction::Mask => Value::Inet(address.mask()),
        PostgresFunction::HostMask => Value::Inet(address.rest_mask()),
        PostgresFunction::Broadcast => Value::Inet(address.last()),
        PostgresFunction::AddressInverted => Value::Inet(address.inverted()),
        _ => return None,
    })
}

/// What `function` makes of two addresses, if it is one of these.
fn of_two(
    function: PostgresFunction,
    one: Network,
    other: Network,
) -> Option<Result<Value, ExprEvaluationError>> {
    let bits = |made| {
        let combined = one.combined(other, made);
        Some(combined.map(Value::Inet).ok_or(INVALID))
    };
    Some(Ok(Value::Bool(match function {
        PostgresFunction::IsWithin => other.has(one) && one.bits() > other.bits(),
        PostgresFunction::IsWithinOrSame => other.has(one),
        PostgresFunction::HasWithin => one.has(other) && other.bits() > one.bits(),
        PostgresFunction::HasWithinOrSame => one.has(other),
        PostgresFunction::NetworksOverlap => one.has(other) || other.has(one),
        PostgresFunction::IsSameFamily => one.width() == other.width(),
        PostgresFunction::Merged => {
            return Some(one.merged(other).map(Value::Cidr).ok_or(INVALID));
        }
        PostgresFunction::AddressAnd => return bits(|one, other| one & other),
        PostgresFunction::AddressOr => return bits(|one, other| one | other),
        PostgresFunction::AddressesBetween if one.width() == other.width() => {
            let between = one.since(other).map(Value::Int64);
            return Some(between.ok_or(ExprEvaluationError::NumericOverflow));
        }
        _ => return None,
    })))
}

/// What `function` makes of `address` and `number`, if it is one of these.
fn with_number(
    function: PostgresFunction,
    address: Network,
    number: i64,
) -> Option<Result<Value, ExprEvaluationError>> {
    let moved = |steps: Option<i64>| {
        let moved = steps.and_then(|steps| address.stepped(steps));
        let moved = moved.map(Value::Inet);
        moved.ok_or(ExprEvaluationError::NumericOverflow)
    };
    let within = || {
        // As many as the address has, for -1.
        let bits = if number == -1 {
            Some(address.width())
        } else {
            u8::try_from(number).ok()
        };
        let within = bits.and_then(|bits| Network::new(address.address(), bits));
        within.ok_or(INVALID)
    };
    Some(match function {
        PostgresFunction::AddressMoved => moved(Some(number)),
        PostgresFunction::AddressMovedBack => moved(number.checked_neg()),
        PostgresFunction::AddressWithin => within().map(Value::Inet),
        PostgresFunction::NetworkWithin => within().map(|within| Value::Cidr(within.network())),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postgres::eval_postgres_function;
    use PostgresFunction as F;

    fn inet(text: &str) -> Value {
        Value::Inet(Network::read(text).unwrap())
    }

    fn cidr(text: &str) -> Value {
        Value::Cidr(Network::read_block(text).unwrap())
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    #[test]
    fn an_address_has_parts() {
        let within = inet("1.2.3.4/20");
        for (function, of, made) in [
            (F::Host, within.clone(), text("1.2.3.4")),
            (F::Host, cidr("10.1"), text("10.1.0.0")),
            (F::Abbreviated, inet("10.1.0.0/16"), text("10.1.0.0/16")),
            (F::Abbreviated, cidr("10.1"), text("10.1/16")),
            (F::MaskLength, within.clone(), Value::Int32(20)),
            (F::Family, within.clone(), Value::Int32(4)),
            (F::Family, inet("::1"), Value::Int32(6)),
            (F::NetworkOf, within.clone(), cidr("1.2.0.0/20")),
            (F::Mask, within.clone(), inet("255.255.240.0")),
            (F::HostMask, within.clone(), inet("0.0.15.255")),
            (F::Broadcast, within.clone(), inet("1.2.15.255/20")),
            (F::AddressInverted, within, inet("254.253.252.251/20")),
        ] {
            assert_eq!(
                eval_postgres_function(function, &[of]),
                Ok(made),
                "{function:?}"
            );
        }
        let refused = eval_postgres_function(F::Merged, &[inet("::1")]);
        assert_eq!(refused, Err(INVALID));
        assert_eq!(
            eval_postgres_function(F::Host, &[text("::1")]),
            Err(INVALID)
        );
        assert_eq!(
            eval_postgres_function(F::Host, &[Value::Null]),
            Ok(Value::Null)
        );
    }

    #[test]
    fn what_takes_any_value_takes_an_address() {
        for (function, given, made) in [
            (F::Written, vec![inet("1.2.3.4")], text("1.2.3.4/32")),
            (
                F::Written,
                vec![cidr("10.1"), Value::Int64(0)],
                text("10.1.0.0/16"),
            ),
            (F::QuoteLiteral, vec![inet("::1")], text("'::1/128'")),
            (
                F::Concat,
                vec![inet("::1"), cidr("10")],
                text("::110.0.0.0/8"),
            ),
            (
                F::Distinct,
                vec![inet("::1"), inet("::1")],
                Value::Bool(false),
            ),
            (F::Greatest, vec![inet("::1"), inet("1.2.3.4")], inet("::1")),
        ] {
            assert_eq!(
                eval_postgres_function(function, &given),
                Ok(made),
                "{function:?}"
            );
        }
    }

    #[test]
    fn a_network_has_those_within_it() {
        let (host, net, wide) = (inet("1.2.3.4"), cidr("1.2.3"), cidr("1.2"));
        for (function, one, other, says) in [
            (F::IsWithin, &host, &net, true),
            (F::IsWithin, &net, &net, false),
            (F::IsWithin, &net, &host, false),
            (F::IsWithinOrSame, &net, &net, true),
            (F::IsWithinOrSame, &wide, &net, false),
            (F::HasWithin, &net, &host, true),
            (F::HasWithin, &net, &net, false),
            (F::HasWithinOrSame, &net, &net, true),
            (F::HasWithinOrSame, &net, &wide, false),
            (F::NetworksOverlap, &net, &wide, true),
            (F::NetworksOverlap, &wide, &net, true),
            (F::NetworksOverlap, &net, &cidr("1.2.4"), false),
            (F::IsSameFamily, &net, &wide, true),
            (F::IsSameFamily, &net, &inet("::1"), false),
        ] {
            let given = [one.clone(), other.clone()];
            let said = eval_postgres_function(function, &given);
            assert_eq!(said, Ok(Value::Bool(says)), "{function:?} {given:?}");
        }
    }

    #[test]
    fn addresses_are_reckoned_with() {
        let host = inet("1.2.3.4/8");
        let far = Value::Int64(i64::MIN);
        for (function, other, made) in [
            (F::AddressMoved, Value::Int32(300), Ok(inet("1.2.4.48/8"))),
            (
                F::AddressMovedBack,
                Value::Int32(5),
                Ok(inet("1.2.2.255/8")),
            ),
            (
                F::AddressMovedBack,
                far,
                Err(ExprEvaluationError::NumericOverflow),
            ),
            (F::AddressesBetween, inet("1.2.0.0"), Ok(Value::Int64(772))),
            (F::AddressesBetween, inet("::1"), Err(INVALID)),
            (F::AddressAnd, inet("0.0.0.255"), Ok(inet("0.0.0.4"))),
            (F::AddressOr, inet("0.0.0.255/8"), Ok(inet("1.2.3.255/8"))),
            (F::AddressOr, inet("::1"), Err(INVALID)),
            (F::Merged, inet("1.2.3.4"), Ok(cidr("1.0.0.0/8"))),
            (F::Merged, inet("::1"), Err(INVALID)),
            (F::AddressWithin, Value::Int32(16), Ok(inet("1.2.3.4/16"))),
            (F::AddressWithin, Value::Int32(-1), Ok(inet("1.2.3.4"))),
            (F::AddressWithin, Value::Int32(33), Err(INVALID)),
            (F::AddressWithin, Value::Int32(-2), Err(INVALID)),
            (F::NetworkWithin, Value::Int32(16), Ok(cidr("1.2"))),
            (F::Host, Value::Int32(1), Err(INVALID)),
            (F::Host, inet("::1"), Err(INVALID)),
            (F::AddressMoved, text("1"), Err(INVALID)),
        ] {
            let given = [host.clone(), other];
            assert_eq!(
                eval_postgres_function(function, &given),
                made,
                "{function:?}"
            );
        }
        let (last, first) = (inet("ffff::"), inet("::"));
        let apart = eval_postgres_function(F::AddressesBetween, &[last, first]);
        assert_eq!(apart, Err(ExprEvaluationError::NumericOverflow));
    }
}
