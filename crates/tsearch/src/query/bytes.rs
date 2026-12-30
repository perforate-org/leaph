//! A [`TsQuery`] as bytes: each part after what it is and how many it has.

use super::{DEEPEST, Node, Reach, Term, TsQuery, Weights};
use crate::bytes::{Reader, write_number, write_text};
use crate::vector::LONGEST;

const TERM: u8 = 0;
const NOT: u8 = 1;
const ALL: u8 = 2;
const ANY: u8 = 3;
const PHRASE: u8 = 4;
/// What the weights of a term come with where it is a beginning.
const PREFIX: u8 = 0x10;

fn write_count(out: &mut Vec<u8>, count: usize) {
    write_number(out, u32::try_from(count).unwrap_or(u32::MAX));
}

fn write(out: &mut Vec<u8>, node: &Node) {
    match node {
        Node::Term(term) => {
            let reach = match term.reach {
                Reach::Whole => 0,
                Reach::Prefix => PREFIX,
            };
            out.extend([TERM, term.weights.0 | reach]);
            write_text(out, &term.word);
        }
        Node::Not(node) => {
            out.push(NOT);
            write(out, node);
        }
        Node::All(nodes) | Node::Any(nodes) => {
            out.push(if matches!(node, Node::All(_)) {
                ALL
            } else {
                ANY
            });
            write_count(out, nodes.len());
            for node in nodes {
                write(out, node);
            }
        }
        Node::Phrase(first, rest) => {
            out.push(PHRASE);
            write_count(out, rest.len());
            write(out, first);
            for (distance, node) in rest {
                write_number(out, u32::from(*distance));
                write(out, node);
            }
        }
    }
}

/// The part that is next, with no more than `deepest` in one another.
fn read(reader: &mut Reader<'_>, deepest: u32) -> Option<Node> {
    let kind = reader.byte()?;
    if kind == TERM {
        let how = reader.byte()?;
        let word = reader.text()?;
        if how > 0x1F || word.is_empty() || word.len() > LONGEST {
            return None;
        }
        return Some(Node::Term(Term {
            word: word.into(),
            weights: Weights(how & 0xF),
            reach: if how & PREFIX == 0 {
                Reach::Whole
            } else {
                Reach::Prefix
            },
        }));
    }
    let deepest = deepest.checked_sub(1)?;
    if kind == NOT {
        return Some(Node::Not(Box::new(read(reader, deepest)?)));
    }
    let count = reader.number()?;
    if kind == PHRASE {
        let first = read(reader, deepest)?;
        if count == 0 || matches!(first, Node::Phrase(..)) {
            return None;
        }
        let mut rest = Vec::new();
        for _ in 0..count {
            let distance = u16::try_from(reader.number()?).ok()?;
            rest.push((distance, read(reader, deepest)?));
        }
        return Some(Node::Phrase(Box::new(first), rest));
    }
    if count < 2 {
        return None;
    }
    let mut nodes = Vec::new();
    for _ in 0..count {
        nodes.push(read(reader, deepest)?);
    }
    let is_nested = nodes.iter().any(|node| match node {
        Node::All(_) => kind == ALL,
        Node::Any(_) => kind == ANY,
        Node::Term(_) | Node::Not(_) | Node::Phrase(..) => false,
    });
    match kind {
        _ if is_nested => None,
        ALL => Some(Node::All(nodes)),
        ANY => Some(Node::Any(nodes)),
        _ => None,
    }
}

impl TsQuery {
    /// The query as bytes, the same for equal ones.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(node) = self.node() {
            write(&mut out, node);
        }
        out
    }

    /// The query that [`to_bytes`](Self::to_bytes) wrote, or none where `bytes` are not such.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() {
            return Some(Self::default());
        }
        let mut reader = Reader::new(bytes);
        let node = read(&mut reader, DEEPEST)?;
        if !reader.is_done() {
            return None;
        }
        Self::of(node).ok()
    }
}
