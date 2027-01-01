//! Numbers as PostgreSQL reads them: `0x1F`, `0o17`, `0b11` and `1_000`.

/// `spelt` in plain decimal digits, unless it is in those already or says no number.
pub(super) fn read(spelt: &str) -> Option<String> {
    let spelt = spelt.trim();
    let digits = spelt.trim_start_matches(['-', '+']);
    let sign = spelt.strip_suffix(digits).filter(|sign| sign.len() < 2)?;
    let Some((digits, radix)) = of_radix(digits) else {
        let is_apart = digits.contains('_') && is_grouped(digits, 10);
        return is_apart.then(|| format!("{sign}{}", digits.replace('_', "")));
    };
    // The prefix may be apart from the digits too.
    let digits = digits.strip_prefix('_').unwrap_or(digits);
    let digits = is_grouped(digits, radix).then(|| digits.replace('_', ""))?;
    let value = u128::from_str_radix(&digits, radix).ok()?;
    Some(format!("{sign}{value}"))
}

/// What follows the prefix of `digits`, and the base that this says.
fn of_radix(digits: &str) -> Option<(&str, u32)> {
    let mut letters = digits.strip_prefix('0')?.chars();
    let radix = match letters.next()? {
        'x' | 'X' => 16,
        'o' | 'O' => 8,
        'b' | 'B' => 2,
        _ => return None,
    };
    Some((letters.as_str(), radix))
}

/// Whether each `_` in `digits` is between two digits of the base `radix`.
fn is_grouped(digits: &str, radix: u32) -> bool {
    let ends = |group: &str| {
        let is_digit = |letter: char| letter.is_digit(radix);
        group.starts_with(is_digit) && group.ends_with(is_digit)
    };
    digits.split('_').all(ends)
}

#[cfg(test)]
mod tests {
    use super::read;

    #[test]
    fn numbers_are_read_in_other_bases_and_in_groups() {
        for (spelt, is) in [
            ("0x1F", "31"),
            (" -0X1f ", "-31"),
            ("+0o17", "+15"),
            ("0b11", "3"),
            ("0x_ff_FF", "65535"),
            ("1_000", "1000"),
            ("-1_0_0", "-100"),
            ("1_000.000_1", "1000.0001"),
            ("1_0e1_0", "10e10"),
        ] {
            assert_eq!(read(spelt).as_deref(), Some(is), "{spelt}");
        }
        for spelt in [
            "",
            "-",
            "12",
            "1.5",
            "_1",
            "1_",
            "1__0",
            "1_.5",
            "1._5",
            "0x",
            "0x_",
            "0xg",
            "0b12",
            "--0x1",
            "0x1.8",
            "a_b",
            "0x100000000000000000000000000000000",
        ] {
            assert_eq!(read(spelt), None, "{spelt}");
        }
    }
}
