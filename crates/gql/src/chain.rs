//! Long chains of operators as trees that stay low.
//!
//! Every pass over an expression, from dropping it to evaluating it, is a recursion. A text of
//! no more than some kilobytes must not make a tree that uses up the stack of a thread.

/// How high the tree of an expression may be. Parsers refuse a text whose tree is higher.
///
/// A chain of `AND` or `OR` counts by its logarithm, as [`balanced`] joins it.
pub const MAX_HEIGHT: usize = 128;

/// `links` joined in their order by `join`, which must be associative, or `None` when there are
/// none.
///
/// The height of the tree is the logarithm of the length of the chain, since programs write
/// conditions of thousands of parts.
pub fn balanced<T>(mut links: Vec<T>, join: impl Fn(T, T) -> T) -> Option<T> {
    while links.len() > 1 {
        let mut rest = links.into_iter();
        let mut joined = Vec::with_capacity(rest.len().div_ceil(2));
        while let Some(left) = rest.next() {
            joined.push(match rest.next() {
                Some(right) => join(left, right),
                None => left,
            });
        }
        links = joined;
    }
    links.pop()
}

/// How much higher the tree of `links` that [`balanced`] joins is than the highest of them.
#[must_use]
pub fn height_of(links: usize) -> usize {
    let bits = links.saturating_sub(1).checked_ilog2();
    bits.map_or(0, |bits| {
        usize::try_from(bits)
            .unwrap_or(usize::MAX)
            .saturating_add(1)
    })
}

#[cfg(test)]
mod tests {
    use super::{balanced, height_of};

    #[test]
    fn a_chain_keeps_its_order_and_stays_low() {
        let join = |left: (String, usize), right: (String, usize)| {
            let height = left.1.max(right.1).saturating_add(1);
            (left.0 + &right.0, height)
        };
        let letters = |count: u8| {
            let letters = (0..count).map(|at| (char::from(b'a' + at).to_string(), 0));
            balanced(letters.collect(), join)
        };
        assert_eq!(letters(0), None);
        for (count, whole, height) in [
            (1, "a", 0),
            (2, "ab", 1),
            (3, "abc", 2),
            (4, "abcd", 2),
            (9, "abcdefghi", 4),
        ] {
            assert_eq!(letters(count), Some((whole.to_owned(), height)));
            assert_eq!(height_of(count.into()), height);
        }
    }
}
