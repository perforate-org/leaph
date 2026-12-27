//! Letters that a text names by their codes.

/// `text` with the letters in it that it names by their codes in hexadecimal digits: `\0061`,
/// `\+000061`, `\u0061` and `\U00000061` are each an `a`, and `\\` is a `\`. One beyond the first
/// 65,536 may be named by the two halves that UTF-16 has it in.
///
/// It is `None` where what comes after a `\` is none of these, or no letter has the code.
#[must_use]
pub fn unescape(text: &str) -> Option<String> {
    let mut parts = text.split('\\');
    let mut units: Vec<u16> = parts.next()?.encode_utf16().collect();
    while let Some(part) = parts.next() {
        if part.is_empty() {
            // Two of them, one after the other.
            units.push(u16::from(b'\\'));
            units.extend(parts.next()?.encode_utf16());
            continue;
        }
        let (digits, length) = match part.as_bytes().first() {
            Some(b'+') => (part.get(1..)?, 6),
            Some(b'u') => (part.get(1..)?, 4),
            Some(b'U') => (part.get(1..)?, 8),
            _ => (part, 4),
        };
        let (digits, rest) = digits.split_at_checked(length)?;
        if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            return None;
        }
        let code = u32::from_str_radix(digits, 16).ok()?;
        match u16::try_from(code) {
            Ok(unit) => units.push(unit),
            Err(_) => units.extend_from_slice(char::from_u32(code)?.encode_utf16(&mut [0; 2])),
        }
        units.extend(rest.encode_utf16());
    }
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::unescape;

    #[test]
    fn a_letter_is_named_by_its_code() {
        for (text, wanted) in [
            ("", ""),
            ("caf\\00e9!", "café!"),
            ("\\+01F600", "😀"),
            ("\\u0061\\U0001F600b", "a😀b"),
            ("\\d83d\\de00", "😀"),
            ("a\\\\b", "a\\b"),
            ("\\\\\\\\0061", "\\\\0061"),
            ("\\\\\\0061", "\\a"),
            ("é\\0061é", "éaé"),
        ] {
            assert_eq!(unescape(text).as_deref(), Some(wanted), "{text}");
        }
        for wrong in [
            "\\",
            "a\\",
            "\\\\\\",
            "\\006",
            "\\00g1",
            "\\+0061",
            "\\+110000",
            "\\d83d",
            "\\de00\\d83d",
            "\\U+0000061",
            "\\é061",
        ] {
            assert_eq!(unescape(wrong), None, "{wrong}");
        }
    }
}
