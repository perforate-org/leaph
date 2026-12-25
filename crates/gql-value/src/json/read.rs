//! Documents from texts, by the grammar of RFC 8259.

use std::str::FromStr;

use super::{Json, Kind, MAX_DEPTH, NotJson, number, put, put_fields};

impl FromStr for Json {
    type Err = NotJson;

    fn from_str(text: &str) -> Result<Self, NotJson> {
        let mut reader = Reader { rest: text };
        let mut out = Vec::new();
        reader.value(0, &mut out)?;
        reader.space();
        if reader.rest.is_empty() {
            Ok(Self(out))
        } else {
            Err(NotJson::Malformed)
        }
    }
}

struct Reader<'a> {
    rest: &'a str,
}

impl Reader<'_> {
    fn space(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\n', '\r']);
    }

    /// Whether `wanted` came next, after any space, and was read.
    fn eats(&mut self, wanted: &str) -> bool {
        self.space();
        let after = self.rest.strip_prefix(wanted);
        self.rest = after.unwrap_or(self.rest);
        after.is_some()
    }

    fn needs(&mut self, wanted: &str) -> Result<(), NotJson> {
        self.eats(wanted).then_some(()).ok_or(NotJson::Malformed)
    }

    /// Writes the next value, which lies in `depth` others, to `out`.
    fn value(&mut self, depth: usize, out: &mut Vec<u8>) -> Result<(), NotJson> {
        self.space();
        match self.rest.bytes().next() {
            Some(b'{' | b'[') if depth >= MAX_DEPTH => return Err(NotJson::TooDeep),
            Some(b'{') => return self.object(depth, out),
            Some(b'[') => return self.array(depth, out),
            Some(b'"') => put(Kind::Text, self.string()?.as_bytes(), out),
            Some(b'-' | b'0'..=b'9') => {
                let is_part =
                    |letter: char| matches!(letter, '0'..='9' | '+' | '-' | '.' | 'e' | 'E');
                let after = self.rest.trim_start_matches(is_part);
                let length = self.rest.len().saturating_sub(after.len());
                let digits = self.rest.get(..length).ok_or(NotJson::Malformed)?;
                number::put(digits, out).ok_or(NotJson::Malformed)?;
                self.rest = after;
            }
            _ if self.eats("null") => put(Kind::Null, &[], out),
            _ if self.eats("true") => put(Kind::True, &[], out),
            _ if self.eats("false") => put(Kind::False, &[], out),
            _ => return Err(NotJson::Malformed),
        }
        Ok(())
    }

    fn array(&mut self, depth: usize, out: &mut Vec<u8>) -> Result<(), NotJson> {
        self.needs("[")?;
        let mut items = Vec::new();
        if !self.eats("]") {
            self.value(depth + 1, &mut items)?;
            while self.eats(",") {
                self.value(depth + 1, &mut items)?;
            }
            self.needs("]")?;
        }
        put(Kind::Array, &items, out);
        Ok(())
    }

    fn object(&mut self, depth: usize, out: &mut Vec<u8>) -> Result<(), NotJson> {
        self.needs("{")?;
        let mut fields = Vec::new();
        if !self.eats("}") {
            fields.push(self.field(depth)?);
            while self.eats(",") {
                fields.push(self.field(depth)?);
            }
            self.needs("}")?;
        }
        let mut rest = Vec::new();
        put_fields(fields, &mut rest);
        put(Kind::Object, &rest, out);
        Ok(())
    }

    fn field(&mut self, depth: usize) -> Result<(String, Vec<u8>), NotJson> {
        let key = self.string()?;
        self.needs(":")?;
        let mut value = Vec::new();
        self.value(depth + 1, &mut value)?;
        Ok((key, value))
    }

    fn string(&mut self) -> Result<String, NotJson> {
        self.needs("\"")?;
        let mut whole = String::new();
        loop {
            let special = |letter| matches!(letter, '"' | '\\' | '\0'..='\x1f');
            let end = self.rest.find(special).ok_or(NotJson::Malformed)?;
            let (plain, rest) = self.rest.split_at_checked(end).ok_or(NotJson::Malformed)?;
            whole.push_str(plain);
            self.rest = rest;
            match self.letter()? {
                '"' => return Ok(whole),
                '\\' => whole.push(self.escaped()?),
                _ => return Err(NotJson::Malformed),
            }
        }
    }

    fn letter(&mut self) -> Result<char, NotJson> {
        let mut letters = self.rest.chars();
        let letter = letters.next().ok_or(NotJson::Malformed)?;
        self.rest = letters.as_str();
        Ok(letter)
    }

    /// The letter that what comes after a `\` stands for.
    fn escaped(&mut self) -> Result<char, NotJson> {
        Ok(match self.letter()? {
            letter @ ('"' | '\\' | '/') => letter,
            'b' => '\x08',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let unit = self.unit()?;
                let units = if matches!(unit, 0xd800..=0xdbff) {
                    self.rest = self.rest.strip_prefix("\\u").ok_or(NotJson::Malformed)?;
                    vec![unit, self.unit()?]
                } else {
                    vec![unit]
                };
                let mut letters = char::decode_utf16(units);
                match letters.next() {
                    Some(Ok(letter)) => letter,
                    _ => return Err(NotJson::Malformed),
                }
            }
            _ => return Err(NotJson::Malformed),
        })
    }

    /// Four hexadecimal digits.
    fn unit(&mut self) -> Result<u16, NotJson> {
        let (digits, rest) = self.rest.split_at_checked(4).ok_or(NotJson::Malformed)?;
        self.rest = rest;
        let is_hex = digits.bytes().all(|digit| digit.is_ascii_hexdigit());
        let digits = is_hex.then_some(digits).ok_or(NotJson::Malformed)?;
        u16::from_str_radix(digits, 16).map_err(|_| NotJson::Malformed)
    }
}
