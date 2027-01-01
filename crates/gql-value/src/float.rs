//! Floats as `PostgreSQL` writes them: in full, or with an exponent where they are small or large.

/// `number` as a `real` is written.
#[must_use]
pub fn write_real(number: f32) -> String {
    write(f64::from(number), 1e6, &number.to_string())
}

/// `number` as a `double precision` is written.
#[must_use]
pub fn write_double(number: f64) -> String {
    write(number, 1e15, &number.to_string())
}

/// `number`, which is `shown` in full, with an exponent where it is small or `large`.
fn write(number: f64, large: f64, shown: &str) -> String {
    if number.is_nan() {
        return String::from("NaN");
    }
    if number.is_infinite() {
        let sign = if number < 0.0 { "-" } else { "" };
        return format!("{sign}Infinity");
    }
    // As its digits say: a float of 32 bits is not just the number that it is shown as.
    let shortest = shown.parse::<f64>().unwrap_or(number);
    let size = shortest.abs();
    if size == 0.0 || (1e-4..large).contains(&size) {
        return shown.to_owned();
    }
    let short = format!("{shortest:e}");
    let (digits, exponent) = short.split_once('e').unwrap_or((&short, "0"));
    let (sign, exponent) = exponent
        .strip_prefix('-')
        .map_or(('+', exponent), |exponent| ('-', exponent));
    format!("{digits}e{sign}{exponent:0>2}")
}
