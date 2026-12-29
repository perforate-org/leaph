//! [`Network`], an address of the Internet and how much of it names a network.

use std::cmp::Ordering;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// An address of the Internet, and how many of its first bits name the network that it is in: all
/// of them for one host.
///
/// Two sort by their families, then by what their networks have in common, then the wider first,
/// and those of one network by the rest: as `PostgreSQL` has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "rkyv",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct Network {
    address: IpAddr,
    bits: u8,
}

/// A text says no [`Network`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NotNetwork {
    /// It is no address, or one of so many bits is none.
    #[error("not an address of the Internet")]
    Malformed,
    /// It is an address with more to it than its network, where only a network may be.
    #[error("an address in a network, and not the network")]
    Within,
}

/// How many bits an address like `address` has.
const fn width(address: IpAddr) -> u8 {
    match address {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    }
}

/// The bits of `address`, at the end of so many.
const fn bits_of(address: IpAddr) -> u128 {
    match address {
        #[expect(
            clippy::as_conversions,
            reason = "u128::from is no const function, and no bit is lost"
        )]
        IpAddr::V4(address) => address.to_bits() as u128,
        IpAddr::V6(address) => address.to_bits(),
    }
}

impl Network {
    /// `address` in the network that its first `bits` name, unless it has fewer.
    #[must_use]
    pub const fn new(address: IpAddr, bits: u8) -> Option<Self> {
        if bits > width(address) {
            return None;
        }
        Some(Self { address, bits })
    }

    /// `address` alone.
    #[must_use]
    pub const fn host(address: IpAddr) -> Self {
        Self {
            address,
            bits: width(address),
        }
    }

    /// The address.
    #[must_use]
    pub const fn address(self) -> IpAddr {
        self.address
    }

    /// How many of its first bits name its network.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.bits
    }

    /// How many bits the address has.
    #[must_use]
    pub const fn width(self) -> u8 {
        width(self.address)
    }

    /// The network that it is in, as the first address of that.
    #[must_use]
    pub fn network(self) -> Self {
        self.with(bits_of(self.address) & !self.rest())
    }

    /// The last address of the network that it is in.
    #[must_use]
    pub fn last(self) -> Self {
        self.with(bits_of(self.address) | self.rest())
    }

    /// The address whose bits are those that name the network.
    #[must_use]
    pub fn mask(self) -> Self {
        Self::host(self.with(!self.rest()).address)
    }

    /// The address whose bits are those that do not.
    #[must_use]
    pub fn rest_mask(self) -> Self {
        Self::host(self.with(self.rest()).address)
    }

    /// The least network that both are in, or none where they are of two families.
    #[must_use]
    pub fn merged(self, other: Self) -> Option<Self> {
        if self.width() != other.width() {
            return None;
        }
        let common = self.common(other).min(self.bits).min(other.bits);
        Self::new(self.address, common).map(Self::network)
    }

    /// Whether every address of the network of `other` is in that of this one.
    #[must_use]
    pub fn has(self, other: Self) -> bool {
        self.width() == other.width() && self.bits <= other.bits && self.common(other) >= self.bits
    }

    /// The address `steps` after it, or before it, unless there is none.
    #[must_use]
    pub fn stepped(self, steps: i64) -> Option<Self> {
        let bits = bits_of(self.address).checked_add_signed(i128::from(steps))?;
        let is_there = bits >> 1 <= self.all() >> 1;
        is_there.then(|| self.with(bits))
    }

    /// How many addresses after `other` it is, unless they are of two families or too many.
    #[must_use]
    pub fn since(self, other: Self) -> Option<i64> {
        if self.width() != other.width() {
            return None;
        }
        let (one, other) = (bits_of(self.address), bits_of(other.address));
        let apart = i64::try_from(one.abs_diff(other)).ok();
        if one >= other {
            apart
        } else {
            apart.map(|apart| -apart)
        }
    }

    /// The address of the bits that `made` gives of those of this one and of `other`, in the
    /// smaller network of theirs, or none where they are of two families.
    #[must_use]
    pub fn combined(self, other: Self, made: fn(u128, u128) -> u128) -> Option<Self> {
        if self.width() != other.width() {
            return None;
        }
        let address = self
            .with(made(bits_of(self.address), bits_of(other.address)))
            .address;
        Self::new(address, self.bits.max(other.bits))
    }

    /// The address with each bit that this one has not.
    #[must_use]
    pub fn inverted(self) -> Self {
        self.with(!bits_of(self.address))
    }

    /// Every bit that an address of its family has.
    const fn all(self) -> u128 {
        match self.address {
            IpAddr::V4(_) => 0xffff_ffff,
            IpAddr::V6(_) => u128::MAX,
        }
    }

    /// The bits that do not name the network.
    fn rest(self) -> u128 {
        self.all().checked_shr(u32::from(self.bits)).unwrap_or(0)
    }

    /// The address of `bits`, of which those that its family has no place for are dropped.
    fn with(self, bits: u128) -> Self {
        let address = match self.address {
            IpAddr::V4(_) => {
                let bits = u32::try_from(bits & self.all()).unwrap_or_default();
                IpAddr::V4(Ipv4Addr::from_bits(bits))
            }
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::from_bits(bits)),
        };
        Self { address, ..self }
    }

    /// How many bits it begins with that `other`, of the same family, does too.
    fn common(self, other: Self) -> u8 {
        let differing = bits_of(self.address) ^ bits_of(other.address);
        let first = u128::BITS - differing.leading_zeros();
        self.width()
            .saturating_sub(u8::try_from(first).unwrap_or(u8::MAX))
    }

    /// The network that `text` is, as `cidr` of `PostgreSQL` reads it: an address of IPv4 may
    /// lack its last parts, which are zeros.
    ///
    /// # Errors
    ///
    /// [`NotNetwork`]
    pub fn read_block(text: &str) -> Result<Self, NotNetwork> {
        let (address, bits) = split(text)?;
        let read = if address.contains(':') {
            Self::read(text)?
        } else {
            let (address, parts) = parts(address)?;
            let bits = bits.unwrap_or_else(|| class(address, parts));
            Self::new(IpAddr::V4(address), bits).ok_or(NotNetwork::Malformed)?
        };
        if read.network() == read {
            Ok(read)
        } else {
            Err(NotNetwork::Within)
        }
    }

    /// The address that `text` is, as `inet` of `PostgreSQL` reads it: one of IPv4 may lack the
    /// last parts, which are zeros, where it says that they are not in the name of its network.
    ///
    /// # Errors
    ///
    /// [`NotNetwork::Malformed`]
    pub fn read(text: &str) -> Result<Self, NotNetwork> {
        let (address, bits) = split(text)?;
        if address.contains(':') {
            let address = address.parse().map_err(|_| NotNetwork::Malformed)?;
            let bits = bits.unwrap_or(128);
            return Self::new(IpAddr::V6(address), bits).ok_or(NotNetwork::Malformed);
        }
        let (address, parts) = parts(address)?;
        let bits = bits.unwrap_or(32);
        if bits.div_ceil(8) > parts {
            return Err(NotNetwork::Malformed);
        }
        Self::new(IpAddr::V4(address), bits).ok_or(NotNetwork::Malformed)
    }

    /// How many bits name the network, the family (4 or 6) and the bytes of the address.
    #[must_use]
    pub fn to_bytes(self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(18);
        bytes.push(self.bits);
        match self.address {
            IpAddr::V4(address) => {
                bytes.push(4);
                bytes.extend_from_slice(&address.octets());
            }
            IpAddr::V6(address) => {
                bytes.push(6);
                bytes.extend_from_slice(&address.octets());
            }
        }
        bytes
    }

    /// The one whose [bytes](Self::to_bytes) are at the front of `bytes`, and what follows them.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<(Self, &[u8])> {
        let (&[bits, family], rest) = bytes.split_first_chunk()?;
        let (address, rest) = address(family, rest)?;
        Some((Self::new(address, bits)?, rest))
    }

    /// Bytes that sort as addresses do: the family, the network, how many bits name it, and the
    /// address where it has more.
    #[must_use]
    pub fn to_key(self) -> Vec<u8> {
        let mut key = Vec::with_capacity(6);
        let network = self.network().to_bytes();
        key.extend_from_slice(network.get(1..).unwrap_or_default());
        key.push(self.bits);
        if self.bits < self.width() {
            key.extend_from_slice(self.to_bytes().get(2..).unwrap_or_default());
        }
        key
    }

    /// The one whose [key](Self::to_key) is at the front of `bytes`, and what follows it.
    #[must_use]
    pub fn from_key(bytes: &[u8]) -> Option<(Self, &[u8])> {
        let (&family, rest) = bytes.split_first()?;
        let (network, rest) = address(family, rest)?;
        let (&bits, rest) = rest.split_first()?;
        if bits == width(network) {
            return Some((Self::host(network), rest));
        }
        let (address, rest) = address(family, rest)?;
        Some((Self::new(address, bits)?, rest))
    }

    /// It as `cidr` of `PostgreSQL` shows it, with the bits of its network even where they are all
    /// that there are.
    #[must_use]
    pub const fn block(self) -> impl fmt::Display {
        Block(self)
    }

    /// It as `abbrev(cidr)` of `PostgreSQL` shows it, without the parts at its end that are not in
    /// the name of its network.
    #[must_use]
    pub fn abbreviated(self) -> String {
        let bits = usize::from(self.bits);
        let address = match self.address {
            IpAddr::V4(address) => {
                let parts = address.octets().into_iter().take(bits.div_ceil(8).max(1));
                joined(parts, ".")
            }
            IpAddr::V6(address) => {
                let words = address.segments();
                let count = bits.div_ceil(16);
                short(words.get(..count).unwrap_or(&words), bits.div_ceil(8))
            }
        };
        format!("{address}/{}", self.bits)
    }
}

/// `parts` with `between` each two.
fn joined(parts: impl Iterator<Item = u8>, between: &str) -> String {
    let parts = parts.map(|part| part.to_string());
    parts.collect::<Vec<_>>().join(between)
}

/// The first `words` of an address of IPv6, of which `octets` are said, with the longest of the
/// zeros that follow one another left out.
fn short(words: &[u16], octets: usize) -> String {
    let runs = (0..words.len()).map(|first| {
        let zeros = words.iter().skip(first).take_while(|word| **word == 0);
        (first, zeros.count())
    });
    // The first of those that are as long.
    let longest = runs.rev().max_by_key(|(_, length)| *length);
    let (first, length) = longest.unwrap_or((0, 0));
    let hexadecimal = |words: &[u16]| {
        let words = words.iter().map(|word| format!("{word:x}"));
        words.collect::<Vec<_>>().join(":")
    };
    if length == 0 {
        return if words.is_empty() {
            "::".to_owned()
        } else {
            hexadecimal(words)
        };
    }
    let (before, rest) = words.split_at(first);
    let after = rest.get(length..).unwrap_or_default();
    // One of IPv4 in its place.
    let (told, inner) = match after {
        [0xffff, inner @ ..] if length == 5 => ("ffff:", inner),
        inner if length == 6 => ("", inner),
        _ => ("", [].as_slice()),
    };
    let after = if first > 0 || inner.is_empty() {
        hexadecimal(after)
    } else {
        let inner = inner.iter().flat_map(|word| word.to_be_bytes());
        told.to_owned() + &joined(inner.take(octets.saturating_sub(12)), ".")
    };
    format!("{}::{after}", hexadecimal(before))
}

/// The address of `family` at the front of `bytes`, and what follows it.
fn address(family: u8, bytes: &[u8]) -> Option<(IpAddr, &[u8])> {
    match family {
        4 => {
            let (address, rest) = bytes.split_first_chunk::<4>()?;
            Some((IpAddr::from(*address), rest))
        }
        6 => {
            let (address, rest) = bytes.split_first_chunk::<16>()?;
            Some((IpAddr::from(*address), rest))
        }
        _ => None,
    }
}

/// The address that `text` begins with, and how many bits it says that name its network.
fn split(text: &str) -> Result<(&str, Option<u8>), NotNetwork> {
    let Some((address, bits)) = text.split_once('/') else {
        return Ok((text, None));
    };
    if bits.is_empty() || !bits.bytes().all(|letter| letter.is_ascii_digit()) {
        return Err(NotNetwork::Malformed);
    }
    let bits = bits.parse().map_err(|_| NotNetwork::Malformed)?;
    Ok((address, Some(bits)))
}

/// The address of IPv4 whose first parts `text` has, and how many those are.
fn parts(text: &str) -> Result<(Ipv4Addr, u8), NotNetwork> {
    let mut octets = [0; 4];
    let mut places = octets.iter_mut();
    let mut count = 0;
    for part in text.split('.') {
        let place = places.next().ok_or(NotNetwork::Malformed)?;
        if part.is_empty() || !part.bytes().all(|letter| letter.is_ascii_digit()) {
            return Err(NotNetwork::Malformed);
        }
        *place = part.parse().map_err(|_| NotNetwork::Malformed)?;
        count += 1;
    }
    Ok((Ipv4Addr::from(octets), count))
}

/// How many bits name the network of `address`, of which `parts` were said, by the classes that
/// networks had.
const fn class(address: Ipv4Addr, parts: u8) -> u8 {
    let [first, ..] = address.octets();
    let bits = match first {
        224 if parts == 1 => return 4,
        240.. => 32,
        192..224 => 24,
        128..192 => 16,
        _ => 8,
    };
    let said = parts.saturating_mul(8);
    if said > bits { said } else { bits }
}

/// By family, network, how wide that is, and address.
impl Ord for Network {
    fn cmp(&self, other: &Self) -> Ordering {
        let key = |one: &Self| {
            let network = bits_of(one.network().address);
            (one.width(), network, one.bits, bits_of(one.address))
        };
        key(self).cmp(&key(other))
    }
}

impl PartialOrd for Network {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// An address as `PostgreSQL` writes it.
fn write_address(address: IpAddr, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    if let IpAddr::V6(long) = address {
        let bits = long.to_bits();
        // One of IPv4 in the place of the last 32 bits, and zeros before it.
        if let Ok(short) = u32::try_from(bits)
            && short > 0xffff
        {
            return write!(f, "::{}", Ipv4Addr::from_bits(short));
        }
    }
    write!(f, "{address}")
}

/// As `inet` of `PostgreSQL` shows it: with the bits of its network where they are not all that
/// there are.
impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_address(self.address, f)?;
        if self.bits == self.width() {
            return Ok(());
        }
        write!(f, "/{}", self.bits)
    }
}

/// A [`Network`] as [`Network::block`] has it.
struct Block(Network);

impl fmt::Display for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_address(self.0.address, f)?;
        write!(f, "/{}", self.0.bits)
    }
}

#[cfg(test)]
mod tests {
    use super::{Network, NotNetwork};

    fn read(text: &str) -> Network {
        Network::read(text).unwrap()
    }

    fn block(text: &str) -> Network {
        Network::read_block(text).unwrap()
    }

    #[test]
    fn an_address_is_read_and_shown_as_postgresql_has_it() {
        for (text, shown) in [
            ("10.1/16", "10.1.0.0/16"),
            ("10/8", "10.0.0.0/8"),
            ("10/0", "10.0.0.0/0"),
            ("10.1.2.3/08", "10.1.2.3/8"),
            ("010.1.2.3", "10.1.2.3"),
            ("1.2.3.4/32", "1.2.3.4"),
            ("::1.2.3.4", "::1.2.3.4"),
            ("::1:0", "::0.1.0.0"),
            ("::ffff", "::ffff"),
            ("::ffff:1.2.3.4", "::ffff:1.2.3.4"),
            ("2001:DB8::1/64", "2001:db8::1/64"),
            ("::", "::"),
            ("1:0:0:2:0:0:0:3", "1:0:0:2::3"),
            ("1:0:2:3:4:5:6:7", "1:0:2:3:4:5:6:7"),
            ("::ffff:0:0/96", "::ffff:0.0.0.0/96"),
        ] {
            assert_eq!(read(text).to_string(), shown, "{text}");
        }
        for text in [
            "",
            "x",
            " 1.2.3.4",
            "1.2.3.4 ",
            "10.1",
            "10.1/24",
            "1.2.3.4/33",
            "256.1.2.3",
            "1.2.3.4/",
            "1.2.3.4/-1",
            "1.2.3.4/+1",
            "1.2.3.4/300",
            "1.2.3.4.5",
            "1..3.4",
            "1.+2.3.4",
            "1:2",
            "::/129",
        ] {
            let refused = Err(NotNetwork::Malformed);
            assert_eq!(Network::read(text), refused, "{text}");
        }
    }

    #[test]
    fn a_network_is_read_by_the_classes_and_says_no_host() {
        for (text, shown) in [
            ("10.1", "10.1.0.0/16"),
            ("10", "10.0.0.0/8"),
            ("192.168.1", "192.168.1.0/24"),
            ("192", "192.0.0.0/24"),
            ("128", "128.0.0.0/16"),
            ("127", "127.0.0.0/8"),
            ("191.1", "191.1.0.0/16"),
            ("223", "223.0.0.0/24"),
            ("224", "224.0.0.0/4"),
            ("224.1", "224.1.0.0/16"),
            ("239", "239.0.0.0/8"),
            ("250", "250.0.0.0/32"),
            ("10.1.2.3", "10.1.2.3/32"),
            ("10.0/12", "10.0.0.0/12"),
            ("2001:db8::/32", "2001:db8::/32"),
            ("::1", "::1/128"),
        ] {
            assert_eq!(block(text).block().to_string(), shown, "{text}");
        }
        for text in ["10.1.2.3/8", "2001:db8::1/64"] {
            assert_eq!(Network::read_block(text), Err(NotNetwork::Within), "{text}");
        }
        for text in ["10.1.2.3/33", "x", "1:2", "10.1.2.3/x"] {
            let refused = Err(NotNetwork::Malformed);
            assert_eq!(Network::read_block(text), refused, "{text}");
        }
    }

    #[test]
    fn a_network_is_shown_without_what_it_does_not_name() {
        for (text, shown) in [
            ("10.0.0.0/8", "10/8"),
            ("10.0.0.0/12", "10.0/12"),
            ("10.0.0.0/32", "10.0.0.0/32"),
            ("0.0.0.0/0", "0/0"),
            ("10.1.2.0/24", "10.1.2/24"),
            ("10.1.0.0/20", "10.1.0/20"),
            ("::1", "::1/128"),
            ("::/0", "::/0"),
            ("::/16", "::/16"),
            ("2001:db8:1:2::/64", "2001:db8:1:2/64"),
            ("2001:db8:1:0::/64", "2001:db8:1::/64"),
            ("1::/20", "1::/20"),
            ("::ffff:1.2.3.0/120", "::ffff:1.2.3/120"),
            ("::1.2.0.0/112", "::1.2/112"),
            ("1:0:0:2::/80", "1::2:0/80"),
            ("1:2:3:4:5:6:7:0/112", "1:2:3:4:5:6:7/112"),
        ] {
            assert_eq!(block(text).abbreviated(), shown, "{text}");
        }
    }

    #[test]
    fn a_network_has_a_first_and_a_last_address_and_masks() {
        for (text, network, last, mask, rest) in [
            (
                "1.2.3.4/20",
                "1.2.0.0/20",
                "1.2.15.255/20",
                "255.255.240.0",
                "0.0.15.255",
            ),
            (
                "1.2.3.4",
                "1.2.3.4",
                "1.2.3.4",
                "255.255.255.255",
                "0.0.0.0",
            ),
            (
                "1.2.3.4/0",
                "0.0.0.0/0",
                "255.255.255.255/0",
                "0.0.0.0",
                "255.255.255.255",
            ),
            (
                "2001:db8::1/64",
                "2001:db8::/64",
                "2001:db8::ffff:ffff:ffff:ffff/64",
                "ffff:ffff:ffff:ffff::",
                "::ffff:ffff:ffff:ffff",
            ),
        ] {
            let of = read(text);
            assert_eq!(of.network().to_string(), network, "{text}");
            assert_eq!(of.last().to_string(), last, "{text}");
            assert_eq!(of.mask().to_string(), mask, "{text}");
            assert_eq!(of.rest_mask().to_string(), rest, "{text}");
        }
    }

    #[test]
    fn a_network_has_what_begins_with_its_name() {
        for (one, other, has) in [
            ("1.2.3.0/24", "1.2.3.4", true),
            ("1.2.3.4", "1.2.3.4", true),
            ("1.2.3.4", "1.2.3.5", false),
            ("1.2.3.9/24", "1.2.3.0/24", true),
            ("1.2.3.0/24", "1.2.0.0/16", false),
            ("1.2.3.0/24", "1.2.4.4", false),
            ("0.0.0.0/0", "9.9.9.9", true),
            ("::/0", "1.2.3.4", false),
            ("::/0", "::1", true),
        ] {
            assert_eq!(read(one).has(read(other)), has, "{one} {other}");
        }
        let merged = |one, other| read(one).merged(read(other)).map(|of| of.to_string());
        let both = merged("192.168.1.5/24", "192.168.2.5/24");
        assert_eq!(both.as_deref(), Some("192.168.0.0/22"));
        assert_eq!(merged("::1", "::2").as_deref(), Some("::/126"));
        assert_eq!(merged("1.2.3.4/8", "1.2.3.4").as_deref(), Some("1.0.0.0/8"));
        assert_eq!(merged("1.2.3.4", "::1"), None);
    }

    #[test]
    fn addresses_are_counted_and_have_bits() {
        let stepped = |text, steps| read(text).stepped(steps).map(|of| of.to_string());
        assert_eq!(stepped("1.2.3.4", 300).as_deref(), Some("1.2.4.48"));
        assert_eq!(stepped("1.2.3.4/8", -5).as_deref(), Some("1.2.2.255/8"));
        assert_eq!(stepped("255.255.255.255", 1), None);
        assert_eq!(stepped("0.0.0.0", -1), None);
        let last = "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff";
        assert_eq!(stepped(last, 1), None);
        assert_eq!(stepped(last, 0).as_deref(), Some(last));
        let since = |one, other| read(one).since(read(other));
        assert_eq!(since("1.2.3.4", "1.2.0.0"), Some(772));
        assert_eq!(since("1.2.0.0", "1.2.3.4"), Some(-772));
        assert_eq!(since("::5", "::5"), Some(0));
        assert_eq!(since("::1", "1.2.3.4"), None);
        assert_eq!(since(last, "::"), None);
        let both = |one, other, made| read(one).combined(read(other), made);
        let and = both("1.2.3.4/8", "0.0.0.255", |one, other| one & other);
        assert_eq!(and, Some(read("0.0.0.4")));
        assert_eq!(both("::1", "0.0.0.255", |one, _| one), None);
        assert_eq!(read("1.2.3.4").inverted(), read("254.253.252.251"));
        assert_eq!(read(last).inverted(), read("::"));
    }

    #[test]
    fn a_network_is_read_back_from_its_bytes_and_its_key() {
        for (text, long, short) in [
            ("1.2.3.4", 6, 6),
            ("1.2.3.4/8", 6, 10),
            ("1.0.0.0/8", 6, 10),
            ("2001:db8::1", 18, 18),
            ("2001:db8::1/64", 18, 34),
        ] {
            let of = read(text);
            let (mut bytes, mut key) = (of.to_bytes(), of.to_key());
            assert_eq!((bytes.len(), key.len()), (long, short), "{text}");
            for one in [&mut bytes, &mut key] {
                one.push(9);
            }
            assert_eq!(Network::from_bytes(&bytes), Some((of, [9].as_slice())));
            assert_eq!(Network::from_key(&key), Some((of, [9].as_slice())));
            for cut in 0..long {
                assert_eq!(Network::from_bytes(&bytes[..cut]), None, "{text} {cut}");
            }
            for cut in 0..short {
                assert_eq!(Network::from_key(&key[..cut]), None, "{text} {cut}");
            }
        }
        for bytes in [[33, 4, 1, 2, 3, 4], [8, 5, 1, 2, 3, 4]] {
            assert_eq!(Network::from_bytes(&bytes), None);
        }
        assert_eq!(Network::from_key(&[4, 1, 2, 3, 4, 33, 1, 2, 3, 4]), None);
    }

    #[test]
    fn addresses_sort_by_their_networks_first() {
        let sorted = [
            "9.9.9.9",
            "10.0.0.0/8",
            "10.5.0.0/8",
            "10.1.0.0/16",
            "10.1.2.3/16",
            "10.1.0.0/24",
            "::",
            "::1",
        ]
        .map(read);
        assert!(sorted.is_sorted());
        assert!(sorted.windows(2).all(|two| two[0] < two[1]));
        let keys = sorted.map(Network::to_key);
        assert!(keys.windows(2).all(|two| two[0] < two[1]));
    }

    #[test]
    fn a_network_has_no_more_bits_than_its_address() {
        let host = read("1.2.3.4");
        assert_eq!(Network::new(host.address(), 33), None);
        let whole = Network::new(host.address(), 32);
        assert_eq!(whole, Some(host));
        assert_eq!(host.bits(), 32);
        assert_eq!(read("::1/64").width(), 128);
    }
}
