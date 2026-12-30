//! [`Tokens`], the words, numbers, addresses and what is between them that a text consists of.
//!
//! What is a token, and of which kind, is as in the default parser of `PostgreSQL`.

use super::letter::Letter;
use crate::scan::is_space;

/// What a [`Token`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "the parser of PostgreSQL has these, by the numbers 1 to 23"
)]
pub enum Kind {
    /// A word of Latin letters without accents.
    AsciiWord,
    /// A word of any letters.
    Word,
    /// A word of letters and digits.
    NumWord,
    /// An address of mail.
    Email,
    /// An address of a page: a host and a path.
    Url,
    /// A host.
    Host,
    /// A number with an exponent.
    SFloat,
    /// The number of a version, such as `1.2.3`.
    Version,
    /// A part of a word with hyphens that has digits.
    NumPart,
    /// A part of a word with hyphens.
    Part,
    /// A part of a word with hyphens, of Latin letters without accents.
    AsciiPart,
    /// What is between the others.
    Blank,
    /// A tag of XML, or a comment.
    Tag,
    /// What an address begins with, such as `https://`.
    Protocol,
    /// A word with hyphens that has digits.
    NumHyphenated,
    /// A word with hyphens, of Latin letters without accents.
    AsciiHyphenated,
    /// A word with hyphens.
    Hyphenated,
    /// The path of an address.
    UrlPath,
    /// The path of a file.
    File,
    /// A number with a point.
    Float,
    /// A number with a sign.
    Int,
    /// A number.
    UInt,
    /// An entity of XML, such as `&amp;`.
    Entity,
}

impl Kind {
    /// Its number in `PostgreSQL`: the `tokid` of `ts_parse`.
    #[must_use]
    pub const fn number(self) -> u8 {
        match self {
            Self::AsciiWord => 1,
            Self::Word => 2,
            Self::NumWord => 3,
            Self::Email => 4,
            Self::Url => 5,
            Self::Host => 6,
            Self::SFloat => 7,
            Self::Version => 8,
            Self::NumPart => 9,
            Self::Part => 10,
            Self::AsciiPart => 11,
            Self::Blank => 12,
            Self::Tag => 13,
            Self::Protocol => 14,
            Self::NumHyphenated => 15,
            Self::AsciiHyphenated => 16,
            Self::Hyphenated => 17,
            Self::UrlPath => 18,
            Self::File => 19,
            Self::Float => 20,
            Self::Int => 21,
            Self::UInt => 22,
            Self::Entity => 23,
        }
    }
}

/// A piece of a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token<'a> {
    kind: Kind,
    text: &'a str,
}

impl<'a> Token<'a> {
    /// What it is.
    #[must_use]
    pub const fn kind(self) -> Kind {
        self.kind
    }

    /// Its text.
    #[must_use]
    pub const fn text(self) -> &'a str {
        self.text
    }
}

/// The tokens of a text, from the first to the last. An address of a page and a word with hyphens
/// come whole first, and then in their parts.
#[derive(Clone, Debug)]
pub struct Tokens<'a> {
    text: &'a str,
    at: usize,
    next: Next,
    seen: Seen,
    /// The names that were looked at last here, and after an `@`.
    names: Option<Names>,
    hosts: Option<Names>,
    /// Up to where nothing is the path of a file.
    no_file: usize,
    comments: Comments,
}

/// What the next token is part of.
#[derive(Clone, Copy, Debug)]
enum Next {
    Anything,
    /// The host of an address that was told, which ends there, and the path after it.
    Host(usize, usize),
    Path(usize),
    /// A part of a word with hyphens that was told.
    Part,
}

/// Whether the text is one that a page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    Yes,
    /// It is within `<script>` or `<style>`.
    No,
}

/// Whether a comment that begins may end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Comments {
    MayEnd,
    Endless,
}

/// Names of Latin letters and digits, joined by one `.`, `-` or `_` each.
#[derive(Clone, Copy, Debug)]
struct Names {
    begin: usize,
    end: usize,
    /// Where the last `.` is that may stand before a top-level domain, and where that ends.
    domain: Option<(usize, usize)>,
}

/// What a run of letters and digits has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Letters {
    Ascii,
    Any,
    Digits,
}

/// Whether an address may have more in it than a space or a sign that quotes.
const fn is_in_url(byte: u8) -> bool {
    byte.is_ascii_graphic()
        && !matches!(
            byte,
            b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}'
        )
}

const fn is_in_file(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

impl<'a> Tokens<'a> {
    /// The tokens of `text`.
    #[must_use]
    pub const fn new(text: &'a str) -> Self {
        Self {
            text,
            at: 0,
            next: Next::Anything,
            seen: Seen::Yes,
            names: None,
            hosts: None,
            no_file: 0,
            comments: Comments::MayEnd,
        }
    }

    /// The byte at `at`: 0 at the end.
    fn byte(&self, at: usize) -> u8 {
        self.text.as_bytes().get(at).copied().unwrap_or(0)
    }

    fn letter(&self, at: usize) -> Option<char> {
        self.text.get(at..)?.chars().next()
    }

    /// Where the bytes from `at` on end of which `is_in`.
    fn after(&self, at: usize, is_in: impl Fn(u8) -> bool) -> usize {
        let rest = self.text.as_bytes().get(at..).unwrap_or(&[]);
        at + rest
            .iter()
            .position(|byte| !is_in(*byte))
            .unwrap_or(rest.len())
    }

    /// Where the digits from `at` on end, unless there are none.
    fn digits(&self, at: usize) -> Option<usize> {
        let end = self.after(at, |byte| byte.is_ascii_digit());
        (end > at).then_some(end)
    }

    /// Whether what is at `at` is in a word, and may begin one.
    fn letter_at(&self, at: usize) -> Letter {
        let byte = self.byte(at);
        if byte.is_ascii() {
            return if byte.is_ascii_alphanumeric() {
                Letter::Alpha
            } else {
                Letter::Other
            };
        }
        self.letter(at).map_or(Letter::Other, Letter::of)
    }

    /// Where the letters, digits and marks from `at` on end, and what is among them.
    fn run(&self, at: usize) -> (usize, Letters) {
        let mut end = at;
        let mut letters = Letters::Ascii;
        while self.letter_at(end) != Letter::Other {
            let byte = self.byte(end);
            letters = letters.max(match byte {
                b'0'..=b'9' => Letters::Digits,
                _ if byte.is_ascii() => Letters::Ascii,
                _ => Letters::Any,
            });
            end += self.letter(end).map_or(1, char::len_utf8);
        }
        (end, letters)
    }

    /// The token from here to `end`.
    fn take(&mut self, kind: Kind, end: usize) -> Token<'a> {
        let text = self.text.get(self.at..end).unwrap_or("");
        self.at = end;
        Token { kind, text }
    }

    /// The names that the one at `at` is among, which may be those that were looked at `last`.
    fn names(&self, at: usize, last: Option<Names>) -> Names {
        if let Some(names) = last
            && (names.begin..names.end).contains(&at)
        {
            return names;
        }
        let mut names = Names {
            begin: at,
            end: self.after(at, |byte| byte.is_ascii_alphanumeric()),
            domain: None,
        };
        while matches!(self.byte(names.end), b'.' | b'-' | b'_')
            && self.byte(names.end + 1).is_ascii_alphanumeric()
        {
            let (sign, from) = (names.end, names.end + 1);
            names.end = self.after(from, |byte| byte.is_ascii_alphanumeric());
            let letters = self.after(from, |byte| byte.is_ascii_alphabetic());
            if self.byte(sign) == b'.' && letters == names.end && letters - from >= 2 {
                names.domain = Some((sign, letters));
            }
        }
        names
    }

    /// Where the host after the `@` before `at` ends.
    fn host_of_mail(&mut self, at: usize) -> Option<usize> {
        if !self.byte(at).is_ascii_alphanumeric() {
            return None;
        }
        // What begins with a number that has an exponent is that.
        if self
            .digits(at)
            .is_some_and(|end| self.exponent(end).is_some())
        {
            return None;
        }
        let names = self.names(at, self.hosts);
        self.hosts = Some(names);
        self.host(names, at)
    }

    /// Where the host and its port end that begin at `at` among `names`, unless none does.
    fn host(&self, names: Names, at: usize) -> Option<usize> {
        let (_, end) = names.domain.filter(|(sign, _)| *sign > at)?;
        let port = self.digits(end + 1).filter(|_| self.byte(end) == b':');
        Some(port.unwrap_or(end))
    }

    /// The address of mail, of a page or of a host that begins here.
    fn address(&mut self) -> Option<Token<'a>> {
        let names = self.names(self.at, self.names);
        self.names = Some(names);
        if self.byte(names.end) == b'@'
            && let Some(end) = self.host_of_mail(names.end + 1)
        {
            return Some(self.take(Kind::Email, end));
        }
        let end = self.host(names, self.at)?;
        if self.byte(end) == b'/' {
            let path = self.after(end + 1, is_in_url);
            if path > end + 1 {
                self.next = Next::Host(end, path);
                let text = self.text.get(self.at..path).unwrap_or("");
                return Some(Token {
                    kind: Kind::Url,
                    text,
                });
            }
        }
        Some(self.take(Kind::Host, end))
    }

    /// Where the path of a file ends whose `/` is before `at`, unless there is none.
    fn file(&mut self, at: usize) -> Option<usize> {
        if at < self.no_file {
            return None;
        }
        self.end_of_file(at)
            .map_err(|failed| self.no_file = failed + 1)
            .ok()
    }

    /// Where the path of a file ends whose `/` is before `at`, or where it is seen to be none.
    fn end_of_file(&self, mut at: usize) -> Result<usize, usize> {
        // What it is if what follows is no part of it.
        let mut so_far = None;
        loop {
            // After a `/`, there may be one of `~`, `.` and `..`, and another `/`.
            let next = self.byte(at + 1);
            let name = match self.byte(at) {
                b'~' | b'.' if next == b'/' => {
                    at += 2;
                    continue;
                }
                b'.' if next == b'.' => at + 2,
                b'~' | b'.' => at + 1,
                _ => at,
            };
            let end = if name == at + 2 {
                self.parent(name)
            } else {
                is_in_file(self.byte(name)).then(|| self.names_of_file(name))
            };
            let Some(end) = end else {
                return so_far.ok_or(at);
            };
            if self.byte(end) != b'/' {
                return Ok(end);
            }
            so_far = Some(end);
            at = end + 1;
        }
    }

    /// `at`, if a `..` before it may be the end of a path, or has a `/` after it.
    fn parent(&self, at: usize) -> Option<usize> {
        let next = self.letter(at);
        next.is_none_or(|next| next == '/' || is_space(next))
            .then_some(at)
    }

    /// Where the names of a file end that begin at `at`, up to a `/`.
    fn names_of_file(&self, at: usize) -> usize {
        let mut end = at;
        loop {
            end = self.after(end, |byte| is_in_file(byte) || byte == b'-');
            if self.byte(end) != b'.' || !is_in_file(self.byte(end + 1)) {
                return end;
            }
            end += 1;
        }
    }

    /// Where the file ends whose first name ends at `end`, where a `/` or a `.` is.
    fn file_from(&mut self, end: usize) -> Option<usize> {
        match self.byte(end) {
            b'/' => self.file(end + 1),
            b'.' if is_in_file(self.byte(end + 1)) => {
                let names = self.names_of_file(end + 1);
                let more = (self.byte(names) == b'/').then(|| self.file(names + 1));
                Some(more.flatten().unwrap_or(names))
            }
            _ => None,
        }
    }

    /// The word with hyphens whose first part, of such `letters`, ends at `end`.
    fn hyphenated(&mut self, end: usize, letters: Letters) -> Option<Token<'a>> {
        let mut whole = None;
        let (mut end, mut letters) = (end, letters);
        while self.byte(end) == b'-' && self.letter_at(end + 1) == Letter::Alpha {
            let (part, has) = self.run(end + 1);
            // A number alone is no part of a word.
            if self.digits(end + 1) == Some(part) {
                break;
            }
            letters = letters.max(has);
            end = part;
            whole = Some(match letters {
                Letters::Ascii => Kind::AsciiHyphenated,
                Letters::Any => Kind::Hyphenated,
                Letters::Digits => Kind::NumHyphenated,
            });
        }
        let kind = whole?;
        self.next = Next::Part;
        Some(Token {
            kind,
            text: self.text.get(self.at..end).unwrap_or(""),
        })
    }

    /// The next part of a word with hyphens, or a hyphen, unless there is none.
    fn part(&mut self) -> Option<Token<'a>> {
        if self.byte(self.at) == b'-' {
            let is_joined = self.letter_at(self.at + 1) != Letter::Other;
            return is_joined.then(|| self.take(Kind::Blank, self.at + 1));
        }
        if self.letter_at(self.at) != Letter::Alpha {
            return None;
        }
        let (end, letters) = self.run(self.at);
        if self.digits(self.at) == Some(end) {
            return None;
        }
        let kind = match letters {
            Letters::Ascii => Kind::AsciiPart,
            Letters::Any => Kind::Part,
            Letters::Digits => Kind::NumPart,
        };
        Some(self.take(kind, end))
    }

    /// The token that begins with a letter.
    fn word(&mut self) -> Token<'a> {
        let letters = self.after(self.at, |byte| byte.is_ascii_alphabetic());
        if letters > self.at {
            let next = self.byte(letters);
            if (matches!(next, b'.' | b'-' | b'_' | b'@') || next.is_ascii_digit())
                && let Some(address) = self.address()
            {
                return address;
            }
            let rest = self.text.get(letters..).unwrap_or("");
            if rest.starts_with("://") {
                return self.take(Kind::Protocol, letters + 3);
            }
        }
        self.word_of_any()
    }

    /// The word that begins here, or what begins with it, other than an address.
    fn word_of_any(&mut self) -> Token<'a> {
        let (end, letters) = self.run(self.at);
        // A word with an accent begins neither the name of a file nor an address.
        if letters != Letters::Any {
            if letters == Letters::Digits
                && self.byte(end) == b'@'
                && let Some(end) = self.host_of_mail(end + 1)
            {
                return self.take(Kind::Email, end);
            }
            if let Some(end) = self.file_from(end) {
                return self.take(Kind::File, end);
            }
        }
        if let Some(whole) = self.hyphenated(end, letters) {
            return whole;
        }
        let kind = match letters {
            Letters::Ascii => Kind::AsciiWord,
            Letters::Any => Kind::Word,
            Letters::Digits => Kind::NumWord,
        };
        self.take(kind, end)
    }

    /// Where the exponent ends that begins at `at`, unless none does.
    fn exponent(&self, at: usize) -> Option<usize> {
        if !matches!(self.byte(at), b'e' | b'E') {
            return None;
        }
        let sign = usize::from(matches!(self.byte(at + 1), b'+' | b'-'));
        self.digits(at + 1 + sign)
    }

    /// The token that begins with a digit, up to `end`.
    fn number(&mut self, end: usize) -> Token<'a> {
        if let Some(end) = self.exponent(end) {
            return self.take(Kind::SFloat, end);
        }
        let next = self.byte(end);
        if (matches!(next, b'.' | b'-' | b'_' | b'@') || next.is_ascii_alphabetic())
            && let Some(address) = self.address()
        {
            return address;
        }
        if self.letter_at(end) != Letter::Other {
            return self.word_of_any();
        }
        if next == b'/'
            && let Some(end) = self.file(end + 1)
        {
            return self.take(Kind::File, end);
        }
        let Some(point) = self.fraction(end) else {
            return self.take(Kind::UInt, end);
        };
        if let Some(mut version) = self.fraction(point) {
            while let Some(more) = self.fraction(version) {
                version = more;
            }
            return self.take(Kind::Version, version);
        }
        match self.exponent(point) {
            Some(end) => self.take(Kind::SFloat, end),
            None => self.take(Kind::Float, point),
        }
    }

    /// Where the digits after a `.` at `at` end.
    fn fraction(&self, at: usize) -> Option<usize> {
        self.digits(at + 1).filter(|_| self.byte(at) == b'.')
    }

    /// The number after the sign here, which ends at `end`.
    fn signed(&mut self, end: usize) -> Token<'a> {
        let point = self.fraction(end);
        if point.is_some_and(|point| self.fraction(point).is_some()) {
            // The number of a version has no sign.
            return self.take(Kind::Blank, self.at + 1);
        }
        let last = point.unwrap_or(end);
        match (self.exponent(last), point) {
            (Some(end), _) => self.take(Kind::SFloat, end),
            (None, Some(end)) => self.take(Kind::Float, end),
            (None, None) => self.take(Kind::Int, end),
        }
    }

    /// Where the entity ends whose `&` is here.
    fn entity(&self) -> Option<usize> {
        let from = self.at + 1;
        let end = if self.byte(from) == b'#' {
            if matches!(self.byte(from + 1), b'x' | b'X') {
                let end = self.after(from + 2, |byte| byte.is_ascii_hexdigit());
                (end > from + 2).then_some(end)?
            } else {
                self.digits(from + 1)?
            }
        } else {
            let first = self.byte(from);
            if !first.is_ascii_alphabetic() && !matches!(first, b':' | b'_') {
                return None;
            }
            self.name_of_xml(from)
        };
        (self.byte(end) == b';').then_some(end + 1)
    }

    fn name_of_xml(&self, at: usize) -> usize {
        let mut end = at;
        while let Some(letter) = self.letter(end) {
            if !matches!(letter, ':' | '_' | '.' | '-') && self.letter_at(end) != Letter::Alpha {
                break;
            }
            end += letter.len_utf8();
        }
        end
    }

    /// Where the tag or comment ends whose `<` is here.
    fn tag(&mut self) -> Option<usize> {
        let from = self.at + 1;
        let first = self.byte(from);
        let name = match first {
            b'!' if self.byte(from + 1) == b'-' => return self.comment(from + 1),
            b'!' if matches!(self.byte(from + 1), b'd' | b'D') => {
                return self.rest_of_tag(from + 2);
            }
            b'?' if self.byte(from + 1) == b'x' => return self.rest_of_tag(from + 2),
            b'/' if self.byte(from + 1).is_ascii_alphabetic() => from + 1,
            b':' | b'_' => from,
            _ if first.is_ascii_alphabetic() => from,
            _ => return None,
        };
        let end = self.name_of_xml(name);
        let next = self.letter(end)?;
        if next == '/' {
            return (self.byte(end + 1) == b'>').then_some(end + 2);
        }
        if next != '>' && !is_space(next) {
            return None;
        }
        let name = self.text.get(from..end).unwrap_or("");
        let is = |of: &str| name.eq_ignore_ascii_case(of);
        if is("script") || is("style") {
            self.seen = Seen::No;
        } else if is("/script") || is("/style") {
            self.seen = Seen::Yes;
        }
        self.rest_of_tag(end)
    }

    /// Where the tag ends, what is at `at` being after its name.
    fn rest_of_tag(&self, at: usize) -> Option<usize> {
        let mut at = at;
        loop {
            let next = self.letter(at)?;
            at += next.len_utf8();
            match next {
                '>' => return Some(at),
                '\'' | '"' => at = self.quoted(at, next)?,
                '=' | '-' | '_' | '#' | '/' | ':' | '.' | '&' | '?' | '%' | '~' => {}
                _ if next.is_ascii_alphanumeric() || is_space(next) => {}
                _ => return None,
            }
        }
    }

    /// What is after the next `quote`.
    fn quoted(&self, at: usize, quote: char) -> Option<usize> {
        let rest = self.text.get(at..)?;
        let mut letters = rest.char_indices();
        while let Some((before, letter)) = letters.next() {
            if letter == quote {
                return Some(at + before + 1);
            }
            if letter == '\\' {
                letters.next();
            }
        }
        None
    }

    /// Where the comment ends whose first `-` is at `at`.
    fn comment(&mut self, at: usize) -> Option<usize> {
        if self.byte(at + 1) != b'-' || self.comments == Comments::Endless {
            return None;
        }
        let rest = self.text.get(at + 2..)?;
        let end = rest.find("-->");
        if end.is_none() {
            // Nor does any that begins after this one.
            self.comments = Comments::Endless;
        }
        Some(at + 2 + end? + 3)
    }

    /// What is between two other tokens: at least what is here.
    fn blank(&mut self) -> Token<'a> {
        let mut end = self.at + self.letter(self.at).map_or(1, char::len_utf8);
        while let Some(next) = self.letter(end) {
            let is_blank = next != '<'
                && (self.seen == Seen::No
                    || !matches!(next, '-' | '+' | '&' | '/')
                        && self.letter_at(end) != Letter::Alpha);
            if !is_blank {
                break;
            }
            end += next.len_utf8();
        }
        self.take(Kind::Blank, end)
    }

    /// The token that begins here, whatever was before it.
    fn anything(&mut self) -> Token<'a> {
        let first = self.byte(self.at);
        if first == b'<'
            && let Some(end) = self.tag()
        {
            return self.take(Kind::Tag, end);
        }
        if self.seen == Seen::No {
            return self.blank();
        }
        if first.is_ascii_digit() {
            let end = self.after(self.at, |byte| byte.is_ascii_digit());
            return self.number(end);
        }
        if self.letter_at(self.at) == Letter::Alpha {
            return self.word();
        }
        match first {
            b'-' | b'+' => {
                if let Some(end) = self.digits(self.at + 1) {
                    return self.signed(end);
                }
            }
            b'&' => {
                if let Some(end) = self.entity() {
                    return self.take(Kind::Entity, end);
                }
            }
            b'/' => {
                if let Some(end) = self.file(self.at + 1) {
                    return self.take(Kind::File, end);
                }
            }
            // `~/x`, `./x` and `../x`, but not `.x`.
            b'~' => {
                if let Some(end) = self.file(self.at) {
                    return self.take(Kind::File, end);
                }
            }
            b'.' if matches!(self.byte(self.at + 1), b'.' | b'/') => {
                if let Some(end) = self.file(self.at) {
                    return self.take(Kind::File, end);
                }
            }
            _ => {}
        }
        self.blank()
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        if self.at >= self.text.len() {
            return None;
        }
        match self.next {
            Next::Anything => {}
            Next::Host(end, path) => {
                self.next = Next::Path(path);
                return Some(self.take(Kind::Host, end));
            }
            Next::Path(end) => {
                self.next = Next::Anything;
                return Some(self.take(Kind::UrlPath, end));
            }
            Next::Part => {
                if let Some(part) = self.part() {
                    return Some(part);
                }
                self.next = Next::Anything;
            }
        }
        Some(self.anything())
    }
}
