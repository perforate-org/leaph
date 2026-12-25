//! What holds for every decimal, checked by Kani: `cargo kani -p leaph-decimal -Z stubbing`.

use crate::ArithmeticError;
use crate::Decimal;
use crate::arithmetic::ends_in_zero;
use crate::key::Sign;
use crate::wide::{END, U256};

/// Any mantissa and scale, perhaps with zeros to strip.
fn any() -> Decimal {
    let (mantissa, scale): (i128, u8) = (kani::any(), kani::any());
    kani::assume(mantissa.unsigned_abs() < END && scale <= 38);
    Decimal { mantissa, scale }
}

/// Bytes that read are the bytes that write: each number has one form.
#[kani::proof]
#[kani::unwind(20)]
fn a_value_has_one_form() {
    let bytes: [u8; Decimal::MAX_BYTES] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= bytes.len());
    if let Some((number, rest)) = Decimal::from_bytes(&bytes[..len]) {
        let written = number.to_bytes();
        let written = written.as_slice();
        assert!(written.len() + rest.len() == len);
        let at: usize = kani::any();
        kani::assume(at < written.len());
        assert!(written[at] == bytes[at]);
    }
}

fn never(_: u128) -> bool {
    false
}

/// Every decimal reads back. That its last digit is not zero is an assumption about the number, so
/// the check for it is stubbed with that answer.
#[kani::proof]
#[kani::unwind(20)]
#[kani::stub(ends_in_zero, never)]
fn a_value_reads_back() {
    let number = any();
    kani::assume(!number.is_zero() || number.scale == 0);
    let written = number.to_bytes();
    let read = Decimal::from_bytes(written.as_slice());
    assert!(matches!(read, Some((same, [])) if same == number));
}

fn as_it_is(sign: Sign, magnitude: u128, scale: u32) -> Decimal {
    Decimal::from_parts(sign, magnitude, scale)
}

fn overflow(_: Sign, _: U256, _: u32) -> Result<Decimal, ArithmeticError> {
    Err(ArithmeticError::Overflow)
}

/// Decimals of one scale add as integers do, with no wrap.
#[kani::proof]
#[kani::stub(Decimal::canonical, as_it_is)]
#[kani::stub(Decimal::nearest_wide, overflow)]
#[kani::unwind(7)]
fn units_add() {
    let (a, b) = (any(), any());
    kani::assume(a.scale == b.scale && a.scale == 0);
    match (a.checked_add(b), a.mantissa.checked_add(b.mantissa)) {
        (Ok(sum), Some(mantissa)) => assert!(sum.mantissa == mantissa),
        (Ok(_), None) => unreachable!(),
        (Err(_), mantissa) => {
            assert!(mantissa.is_none_or(|mantissa| mantissa.unsigned_abs() >= END))
        }
    }
}
