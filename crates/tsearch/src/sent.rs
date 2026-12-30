//! A vector and a query as `PostgreSQL` sends them in binary: what `tsvectorsend` and `tsquerysend`
//! write, and `tsvectorrecv` and `tsqueryrecv` read. All numbers are big-endian.

use crate::query::{DEEPEST, Node, Reach, Term, TsQuery, Weights};
use crate::vector::{LONGEST, Place, TsVector, Weight};

const TERM: u8 = 1;
const OPERATOR: u8 = 2;

const NOT: u8 = 1;
const AND: u8 = 2;
const OR: u8 = 3;
const THEN: u8 = 4;

/// Above the place of a word, which has 14 bits.
const WEIGHT: u32 = 14;
const AT: u16 = 0x3FFF;

/// How far apart two words may be said to be.
const FARTHEST: u16 = 1 << 14;

/// What was sent, read from the front.
#[derive(Clone, Copy)]
struct Sent<'a>(&'a [u8]);

impl<'a> Sent<'a> {
    fn some<const COUNT: usize>(&mut self) -> Option<[u8; COUNT]> {
        let (first, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*first)
    }

    fn count(&mut self) -> Option<u32> {
        self.some().map(u32::from_be_bytes)
    }

    fn short(&mut self) -> Option<u16> {
        self.some().map(u16::from_be_bytes)
    }

    /// A word before a zero.
    fn word(&mut self) -> Option<&'a str> {
        let mut parts = self.0.splitn(2, |byte| *byte == 0);
        let (word, rest) = (parts.next()?, parts.next()?);
        self.0 = rest;
        let word = std::str::from_utf8(word).ok()?;
        (!word.is_empty() && word.len() <= LONGEST).then_some(word)
    }
}

fn write_count(out: &mut Vec<u8>, count: usize) {
    out.extend(u32::try_from(count).unwrap_or(u32::MAX).to_be_bytes());
}

fn write_word(out: &mut Vec<u8>, word: &str) {
    out.extend_from_slice(word.as_bytes());
    out.push(0);
}

impl TsVector {
    /// What `PostgreSQL` sends of it.
    #[must_use]
    pub fn sent(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_count(&mut out, self.len());
        for lexeme in self.words() {
            write_word(&mut out, lexeme.word());
            let places = lexeme.places();
            let count = u16::try_from(places.count_left()).unwrap_or(u16::MAX);
            out.extend(count.to_be_bytes());
            for place in places {
                let weight = u16::from(place.weight().number()) << WEIGHT;
                out.extend((weight | place.at()).to_be_bytes());
            }
        }
        out
    }

    /// The vector that `bytes` were [sent](Self::sent) for, or none where they are not such.
    #[must_use]
    pub fn received(bytes: &[u8]) -> Option<Self> {
        let mut sent = Sent(bytes);
        let mut words = Vec::new();
        for _ in 0..sent.count()? {
            let word = sent.word()?;
            let mut places = Vec::new();
            for _ in 0..sent.short()? {
                let place = sent.short()?;
                let weight = u8::try_from(place >> WEIGHT).ok()?;
                let weight = Weight::numbered(weight)?;
                places.push(Place::new(u32::from(place & AT), weight)?);
            }
            words.push((word.into(), places));
        }
        sent.0.is_empty().then(|| Self::collect(words).ok())?
    }
}

/// Writes `last` after what joins it to all that is before it, which is written next.
fn write_joined(out: &mut Vec<u8>, how: u8, last: &Node) {
    out.extend([OPERATOR, how]);
    write(out, last);
}

/// Writes `node`: an operator, then what is right of it, then what is left.
fn write(out: &mut Vec<u8>, node: &Node) {
    match node {
        Node::Term(term) => {
            out.extend([
                TERM,
                term.weights().bits(),
                u8::from(term.reach() == Reach::Prefix),
            ]);
            write_word(out, term.word());
        }
        Node::Not(node) => write_joined(out, NOT, node),
        Node::All(nodes) | Node::Any(nodes) => {
            let how = if matches!(node, Node::All(_)) {
                AND
            } else {
                OR
            };
            if let Some((first, rest)) = nodes.split_first() {
                for node in rest.iter().rev() {
                    write_joined(out, how, node);
                }
                write(out, first);
            }
        }
        Node::Phrase(first, rest) => {
            for (distance, node) in rest.iter().rev() {
                out.extend([OPERATOR, THEN]);
                out.extend(distance.to_be_bytes());
                write(out, node);
            }
            write(out, first);
        }
    }
}

/// The part that is next, with no more than `deepest` in one another, but for those left of one
/// another.
fn read(sent: &mut Sent<'_>, deepest: u32) -> Option<Node> {
    let mut joined = Vec::new();
    let mut node = loop {
        let [kind] = sent.some()?;
        if kind == TERM {
            let [weights, is_prefix] = sent.some()?;
            let reach = match is_prefix {
                0 => Reach::Whole,
                1 => Reach::Prefix,
                _ => return None,
            };
            let weights = Weights::of_bits(weights)?;
            break Node::Term(Term::new(sent.word()?, weights, reach));
        }
        let [how] = sent.some()?;
        let deepest = deepest.checked_sub(1)?;
        if (kind, how) == (OPERATOR, NOT) {
            break Node::Not(Box::new(read(sent, deepest)?));
        }
        let distance = if how == THEN { sent.short()? } else { 0 };
        if kind != OPERATOR || !(AND..=THEN).contains(&how) || distance > FARTHEST {
            return None;
        }
        joined.push((how, distance, read(sent, deepest)?));
    };
    while let Some((how, distance, next)) = joined.pop() {
        node = match how {
            AND => node.and(next),
            OR => node.or(next),
            _ => node.then(distance, next),
        };
    }
    Some(node)
}

impl TsQuery {
    /// What `PostgreSQL` sends of it.
    #[must_use]
    pub fn sent(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_count(&mut out, self.count());
        if let Some(node) = self.node() {
            write(&mut out, node);
        }
        out
    }

    /// The query that `bytes` were [sent](Self::sent) for, or none where they are not such.
    #[must_use]
    pub fn received(bytes: &[u8]) -> Option<Self> {
        let mut sent = Sent(bytes);
        let count = usize::try_from(sent.count()?).ok()?;
        if count == 0 {
            return sent.0.is_empty().then(Self::default);
        }
        let query = Self::of(read(&mut sent, DEEPEST)?).ok()?;
        (sent.0.is_empty() && query.count() == count).then_some(query)
    }
}

#[cfg(test)]
mod tests {
    use super::{TsQuery, TsVector};

    /// What `PostgreSQL` 18 sends.
    const QUERIES: [(&str, &str); 3] = [
        ("", "00000000"),
        (
            "'a':*AB & !'b' <3> 'c' | 'd'",
            "0000000802030100006400020202040003010000630002010100006200010c016100",
        ),
        (
            "'a' & 'b' & 'c'",
            "0000000502020100006300020201000062000100006100",
        ),
    ];

    const VECTORS: [(&str, &str); 2] = [
        ("", "00000000"),
        ("'a':1,2A 'b'", "00000002610000020001c00262000000"),
    ];

    fn bytes(hex: &str) -> Vec<u8> {
        let digits = hex.as_bytes().chunks(2);
        let pairs = digits.map(|pair| std::str::from_utf8(pair).unwrap());
        pairs
            .map(|pair| u8::from_str_radix(pair, 16).unwrap())
            .collect()
    }

    #[test]
    fn what_is_sent_is_what_postgresql_sends() {
        for (spelt, sent) in QUERIES {
            let query: TsQuery = spelt.parse().unwrap();
            assert_eq!(query.sent(), bytes(sent), "{spelt}");
            assert_eq!(TsQuery::received(&bytes(sent)), Some(query), "{spelt}");
        }
        for (spelt, sent) in VECTORS {
            let vector: TsVector = spelt.parse().unwrap();
            assert_eq!(vector.sent(), bytes(sent), "{spelt}");
            assert_eq!(TsVector::received(&bytes(sent)), Some(vector), "{spelt}");
        }
    }

    #[test]
    fn what_was_cut_or_is_no_part_is_refused() {
        for (_, sent) in QUERIES {
            let whole = bytes(sent);
            for end in 0..whole.len() {
                assert_eq!(TsQuery::received(&whole[..end]), None, "{sent} to {end}");
            }
        }
        for (_, sent) in VECTORS {
            let whole = bytes(sent);
            for end in 0..whole.len() {
                assert_eq!(TsVector::received(&whole[..end]), None, "{sent} to {end}");
            }
        }
        for sent in [
            // More words than it says, none, a weight or a beginning that there is not.
            "0000000101000061000100006100",
            "0000000101000000",
            "00000001011000006100",
            "0000000101000261 00",
            // Neither a word nor an operator, no operator, one word too far off.
            "0000000103000061 00",
            "000000030205010000610001 00006200",
            "0000000302044001010000610001 00006200",
        ] {
            assert_eq!(
                TsQuery::received(&bytes(&sent.replace(' ', ""))),
                None,
                "{sent}"
            );
        }
        // A place before the first.
        assert_eq!(
            TsVector::received(&bytes("0000000161000001 0000".replace(' ', "").as_str())),
            None
        );
    }

    #[test]
    fn a_long_run_is_read_without_going_deep() {
        let words: Vec<_> = (0..20_000).map(|word| format!("'w{word}'")).collect();
        let query: TsQuery = words.join(" | ").parse().unwrap();
        assert_eq!(TsQuery::received(&query.sent()), Some(query));
        let deep = [&[0, 1, 0, 0][..], &[2, 1].repeat(65_535), &[1, 0, 0, 97, 0]].concat();
        assert_eq!(TsQuery::received(&deep), None);
    }
}
