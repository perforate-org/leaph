//! Bytes as texts and back, and their digests.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use leaph_gql::Value;
use leaph_gql::postgres::PostgresFunction;
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};

use super::{INVALID, digest, text};
use crate::scalar::ExprEvaluationError;
use crate::wrong::{Misspelt, Undefined, Unknown};

/// How many letters of base64 PostgreSQL writes in a line.
const LINE: usize = 76;

/// What `function` makes of bytes or of the text that they are, if it is one of theirs.
pub(super) fn made(
    function: PostgresFunction,
    arguments: &[Value],
) -> Option<Result<Value, ExprEvaluationError>> {
    let digest = match function {
        PostgresFunction::Encoded => {
            return Some(match arguments {
                [Value::Bytes(bytes), Value::Text(format)] => encoded(bytes, format),
                _ => Err(INVALID),
            });
        }
        PostgresFunction::Decoded => {
            return Some(match arguments {
                [Value::Text(text), Value::Text(format)] => decoded(text, format),
                _ => Err(INVALID),
            });
        }
        PostgresFunction::Digest => match arguments {
            [Value::Bytes(bytes)] => {
                return Some(Ok(Value::Text(hexadecimal(&digest::md5(bytes)))));
            }
            _ => return None,
        },
        PostgresFunction::Sha224 => |bytes: &[u8]| Sha224::digest(bytes).to_vec(),
        PostgresFunction::Sha256 => |bytes: &[u8]| Sha256::digest(bytes).to_vec(),
        PostgresFunction::Sha384 => |bytes: &[u8]| Sha384::digest(bytes).to_vec(),
        PostgresFunction::Sha512 => |bytes: &[u8]| Sha512::digest(bytes).to_vec(),
        _ => return None,
    };
    Some(match arguments {
        [Value::Bytes(bytes)] => Ok(Value::Bytes(digest(bytes))),
        _ => Err(INVALID),
    })
}

/// How bytes are written as a text.
enum Format {
    Hex,
    Base64,
    Escape,
}

impl Format {
    fn named(name: &str) -> Result<Self, ExprEvaluationError> {
        match name.to_ascii_lowercase().as_str() {
            "hex" => Ok(Self::Hex),
            "base64" => Ok(Self::Base64),
            "escape" => Ok(Self::Escape),
            _ => Err(Unknown::Encoding(name.to_owned()).error()),
        }
    }
}

fn encoded(bytes: &[u8], format: &str) -> Result<Value, ExprEvaluationError> {
    let text = match Format::named(format)? {
        Format::Hex => hexadecimal(bytes),
        Format::Base64 => {
            let letters = STANDARD.encode(bytes);
            let mut lines = String::with_capacity(letters.len() + letters.len() / LINE);
            for (place, letter) in letters.chars().enumerate() {
                if place > 0 && place % LINE == 0 {
                    lines.push('\n');
                }
                lines.push(letter);
            }
            lines
        }
        Format::Escape => bytes.iter().map(|byte| escaped(*byte)).collect(),
    };
    text::bounded(&text)?;
    Ok(Value::Text(text))
}

/// `bytes` in hexadecimal digits.
pub(super) fn hexadecimal(bytes: &[u8]) -> String {
    let halves = bytes.iter().flat_map(|byte| [byte >> 4, byte & 15]);
    halves
        .filter_map(|half| char::from_digit(u32::from(half), 16))
        .collect()
}

/// `byte` as the format `escape` has it: a letter of ASCII, or its number in octal digits.
fn escaped(byte: u8) -> String {
    match byte {
        b'\\' => String::from("\\\\"),
        1..=127 => char::from(byte).to_string(),
        _ => format!("\\{byte:03o}"),
    }
}

/// The letters of `text` but those between words and lines.
fn without_space(text: &str) -> impl Iterator<Item = char> {
    let is_space = |letter: &char| matches!(letter, ' ' | '\n' | '\r' | '\t');
    text.chars().filter(move |letter| !is_space(letter))
}

/// The bytes that the hexadecimal digits of `text` are.
pub(crate) fn of_digits(text: &str) -> Result<Vec<u8>, ExprEvaluationError> {
    let halves =
        without_space(text).map(|c| c.to_digit(16).ok_or_else(|| Unknown::Digit(c).error()));
    let halves = halves.collect::<Result<Vec<_>, _>>()?;
    let (pairs, []) = halves.as_chunks::<2>() else {
        return Err(Undefined::HalfByte.error());
    };
    let byte = |[high, low]: &[u32; 2]| u8::try_from(high * 16 + low).ok();
    Ok(pairs.iter().filter_map(byte).collect())
}

fn decoded(text: &str, format: &str) -> Result<Value, ExprEvaluationError> {
    let bytes = match Format::named(format)? {
        Format::Hex => of_digits(text)?,
        Format::Base64 => {
            let letters: String = without_space(text).collect();
            let bytes = STANDARD.decode(letters);
            bytes.map_err(|_| Undefined::BrokenBase64.error())?
        }
        Format::Escape => unescaped(text.as_bytes())?,
    };
    Ok(Value::Bytes(bytes))
}

/// The bytes that `text` in the format `escape` stands for.
fn unescaped(text: &[u8]) -> Result<Vec<u8>, ExprEvaluationError> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text;
    while let [first, more @ ..] = rest {
        rest = match (first, more) {
            (b'\\', [b'\\', more @ ..]) => {
                bytes.push(b'\\');
                more
            }
            (
                b'\\',
                [
                    high @ b'0'..=b'3',
                    middle @ b'0'..=b'7',
                    low @ b'0'..=b'7',
                    more @ ..,
                ],
            ) => {
                bytes.push((high - b'0') * 64 + (middle - b'0') * 8 + (low - b'0'));
                more
            }
            (b'\\', _) => {
                let why = Box::new(Misspelt::no_bytes());
                return Err(ExprEvaluationError::Misspelt(why));
            }
            (byte, more) => {
                bytes.push(*byte);
                more
            }
        };
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction as F;

    use crate::postgres::eval_postgres_function;
    use crate::scalar::ExprEvaluationError;
    use crate::wrong::said;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    #[test]
    fn bytes_are_written_as_texts_and_read_again() {
        let all: Vec<u8> = (0..=255).collect();
        for (bytes, format, written) in [
            (b"\x00a\xff".to_vec(), "hex", "0061ff"),
            (b"\x00a\\\xff".to_vec(), "escape", "\\000a\\\\\\377"),
            (b"abcd".to_vec(), "BASE64", "YWJjZA=="),
            (Vec::new(), "base64", ""),
        ] {
            let bytes = Value::Bytes(bytes);
            let made = eval_postgres_function(F::Encoded, &[bytes.clone(), text(format)]);
            assert_eq!(made, Ok(text(written)), "{format}");
            let read = eval_postgres_function(F::Decoded, &[text(written), text(format)]);
            assert_eq!(read, Ok(bytes), "{format}");
        }
        for format in ["hex", "base64", "escape"] {
            let bytes = Value::Bytes(all.clone());
            let made = eval_postgres_function(F::Encoded, &[bytes.clone(), text(format)]);
            let made = made.expect("a text");
            let read = eval_postgres_function(F::Decoded, &[made, text(format)]);
            assert_eq!(read, Ok(bytes), "{format}");
        }
    }

    #[test]
    fn base64_is_in_lines_that_are_read_as_one() {
        let bytes = Value::Bytes(vec![0; 58]);
        let made = eval_postgres_function(F::Encoded, &[bytes.clone(), text("base64")]);
        let lines = format!("{}\nAA==", "A".repeat(76));
        assert_eq!(made, Ok(text(&lines)));
        let read = eval_postgres_function(F::Decoded, &[text(&lines), text("base64")]);
        assert_eq!(read, Ok(bytes));
        let line = eval_postgres_function(F::Encoded, &[Value::Bytes(vec![0; 57]), text("base64")]);
        assert_eq!(line, Ok(text(&"A".repeat(76))));
        let read = eval_postgres_function(F::Decoded, &[text("00 0\n1"), text("hex")]);
        assert_eq!(read, Ok(Value::Bytes(vec![0, 1])));
    }

    #[test]
    fn what_stands_for_no_bytes_is_refused() {
        let unread = "invalid input syntax for type bytea";
        for (written, format, why) in [
            ("0", "hex", "invalid hexadecimal data: odd number of digits"),
            ("0g", "hex", "invalid hexadecimal digit: \"g\""),
            ("A", "base64", "invalid base64 end sequence"),
            ("\\", "escape", unread),
            ("\\400", "escape", unread),
            ("\\08", "escape", unread),
            ("", "rot13", "unrecognized encoding: \"rot13\""),
        ] {
            let refused = eval_postgres_function(F::Decoded, &[text(written), text(format)]);
            assert_eq!(said(refused), why, "{written}");
        }
        for function in [F::Encoded, F::Sha256] {
            let refused = eval_postgres_function(function, &[text("a")]);
            assert_eq!(refused, Err(ExprEvaluationError::InvalidValue));
        }
    }

    #[test]
    fn a_digest_is_that_of_the_standard() {
        for (function, digest) in [
            (
                F::Sha224,
                "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7",
            ),
            (
                F::Sha256,
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                F::Sha384,
                "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed\
                 8086072ba1e7cc2358baeca134c825a7",
            ),
            (
                F::Sha512,
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
                 2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            ),
        ] {
            let made = eval_postgres_function(function, &[Value::Bytes(b"abc".to_vec())]);
            let made = made.expect("a digest");
            let shown = eval_postgres_function(F::Encoded, &[made, text("hex")]);
            assert_eq!(shown, Ok(text(digest)), "{function:?}");
        }
    }
}
