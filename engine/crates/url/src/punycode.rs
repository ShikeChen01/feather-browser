//! Punycode (RFC 3492), the encoding behind `xn--` labels.
//!
//! Both directions run in O(n log n). The textbook algorithms are quadratic
//! (the encoder rescans the label once per distinct code point, the decoder
//! inserts in the middle of an array), which a hostile page could use to
//! stall the parser with one very long label.

const BASE: u32 = 36;
const T_MIN: u32 = 1;
const T_MAX: u32 = 26;
const SKEW: u32 = 38;
const DAMP: u32 = 700;
const INITIAL_BIAS: u32 = 72;
const INITIAL_N: u32 = 128;

fn adapt(mut delta: u32, count: u32, first: bool) -> u32 {
    delta /= if first { DAMP } else { 2 };
    delta += delta / count;
    let mut k = 0;
    while delta > ((BASE - T_MIN) * T_MAX) / 2 {
        delta /= BASE - T_MIN;
        k += BASE;
    }
    k + (BASE - T_MIN + 1) * delta / (delta + SKEW)
}

fn threshold(k: u32, bias: u32) -> u32 {
    if k <= bias {
        T_MIN
    } else if k >= bias + T_MAX {
        T_MAX
    } else {
        k - bias
    }
}

fn digit_char(digit: u32) -> char {
    // 0..=25 are a-z, 26..=35 are 0-9.
    let byte = if digit < 26 {
        b'a' + digit as u8
    } else {
        b'0' + (digit - 26) as u8
    };
    byte as char
}

fn digit_value(byte: u8) -> Option<u32> {
    match byte {
        b'a'..=b'z' => Some(u32::from(byte - b'a')),
        b'A'..=b'Z' => Some(u32::from(byte - b'A')),
        b'0'..=b'9' => Some(u32::from(byte - b'0') + 26),
        _ => None,
    }
}

/// A Fenwick tree over `len` slots counting how many are marked.
struct Counts {
    tree: Vec<u32>,
}

impl Counts {
    fn new(len: usize) -> Counts {
        Counts {
            tree: vec![0; len + 1],
        }
    }

    /// A tree with every slot marked.
    fn full(len: usize) -> Counts {
        let mut tree = vec![0u32; len + 1];
        for i in 1..=len {
            tree[i] += 1;
            let parent = i + (i & i.wrapping_neg());
            if parent <= len {
                tree[parent] += tree[i];
            }
        }
        Counts { tree }
    }

    fn add(&mut self, slot: usize, amount: i32) {
        let mut i = slot + 1;
        while i < self.tree.len() {
            self.tree[i] = self.tree[i].wrapping_add_signed(amount);
            i += i & i.wrapping_neg();
        }
    }

    /// How many marked slots lie before `slot`.
    fn before(&self, slot: usize) -> u32 {
        let mut i = slot;
        let mut sum = 0;
        while i > 0 {
            sum += self.tree[i];
            i -= i & i.wrapping_neg();
        }
        sum
    }

    /// The slot holding the marked slot number `rank` (from 0), if any.
    fn select(&self, rank: u32) -> Option<usize> {
        let len = self.tree.len() - 1;
        let mut step = len.checked_next_power_of_two().unwrap_or(0);
        let mut at = 0;
        let mut left = rank;
        while step > 0 {
            let next = at + step;
            if next <= len && self.tree[next] <= left {
                at = next;
                left -= self.tree[next];
            }
            step >>= 1;
        }
        (at < len).then_some(at)
    }
}

/// Encodes a label. `None` on overflow, which RFC 3492 section 6.4 requires
/// to be detected; it takes a label far beyond any real one.
pub(crate) fn encode(label: &str) -> Option<String> {
    let mut output = String::with_capacity(label.len() + 8);
    // Every non-basic code point with its position, in the order the decoder
    // will insert them: by code point, then by position.
    let mut pending: Vec<(u32, u32)> = Vec::new();
    let length = label.chars().count();
    // Every counter below is at most the length, so they all fit in `u32`.
    u32::try_from(length).ok()?;
    let mut handled = Counts::new(length);
    let mut basic: u32 = 0;
    for (position, c) in label.chars().enumerate() {
        if c.is_ascii() {
            output.push(c);
            handled.add(position, 1);
            basic += 1;
        } else {
            pending.push((c as u32, u32::try_from(position).ok()?));
        }
    }
    if basic > 0 {
        output.push('-');
    }
    pending.sort_unstable();

    let mut n = INITIAL_N;
    let mut bias = INITIAL_BIAS;
    // Where the decoder's insertion index stands after the previous insert.
    let mut index: u32 = 0;
    let mut done = basic;
    for (code_point, position) in pending {
        // The decoder's state is (n, index) and it steps index through
        // 0..=done before moving to the next n. The delta is the number of
        // steps from where it stands to (code_point, slot).
        let slot = handled.before(position as usize);
        let steps = u64::from(code_point - n) * (u64::from(done) + 1) + u64::from(slot);
        let delta = u32::try_from(steps.checked_sub(u64::from(index))?).ok()?;
        n = code_point;

        let mut q = delta;
        let mut k = BASE;
        loop {
            let t = threshold(k, bias);
            if q < t {
                break;
            }
            output.push(digit_char(t + (q - t) % (BASE - t)));
            q = (q - t) / (BASE - t);
            k += BASE;
        }
        output.push(digit_char(q));
        bias = adapt(delta, done + 1, done == basic);
        handled.add(position as usize, 1);
        done += 1;
        index = slot + 1;
    }
    Some(output)
}

/// Decodes the part of a label after `xn--`. `None` if it is not valid
/// Punycode.
pub(crate) fn decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    if !input.is_ascii() {
        return None;
    }
    // Everything before the last delimiter is copied; a delimiter at the
    // very start is not a delimiter (RFC 3492 section 6.2).
    let (basic, digits) = match bytes.iter().rposition(|&b| b == b'-') {
        Some(at) if at > 0 => (&bytes[..at], &bytes[at + 1..]),
        _ => (&bytes[..0], bytes),
    };

    // First pass: read the deltas into (code point, insertion index) pairs.
    let mut inserts: Vec<(char, u32)> = Vec::new();
    let mut n = INITIAL_N;
    let mut i: u32 = 0;
    let mut bias = INITIAL_BIAS;
    let mut length = u32::try_from(basic.len()).ok()?;
    let mut at = 0;
    while at < digits.len() {
        let old_i = i;
        let mut weight: u32 = 1;
        let mut k = BASE;
        loop {
            let digit = digit_value(*digits.get(at)?)?;
            at += 1;
            i = i.checked_add(digit.checked_mul(weight)?)?;
            let t = threshold(k, bias);
            if digit < t {
                break;
            }
            weight = weight.checked_mul(BASE - t)?;
            k += BASE;
        }
        length = length.checked_add(1)?;
        bias = adapt(i - old_i, length, old_i == 0);
        n = n.checked_add(i / length)?;
        i %= length;
        inserts.push((char::from_u32(n)?, i));
        i += 1;
    }

    // Second pass: the last insert knows its final slot; going backwards,
    // each earlier one takes its index among the slots still free.
    let total = length as usize;
    let mut slots: Vec<Option<char>> = vec![None; total];
    let mut free = Counts::full(total);
    for &(c, index) in inserts.iter().rev() {
        let slot = free.select(index)?;
        slots[slot] = Some(c);
        free.add(slot, -1);
    }
    let mut basic = basic.iter();
    let mut output = String::with_capacity(total * 2);
    for slot in slots {
        match slot {
            Some(c) => output.push(c),
            None => output.push(*basic.next()? as char),
        }
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The encoder exactly as RFC 3492 section 6.3 writes it.
    fn reference_encode(label: &str) -> Option<String> {
        let input: Vec<u32> = label.chars().map(|c| c as u32).collect();
        let mut output: String = label.chars().filter(char::is_ascii).collect();
        let basic = output.len() as u32;
        let mut h = basic;
        if basic > 0 {
            output.push('-');
        }
        let (mut n, mut delta, mut bias) = (INITIAL_N, 0u32, INITIAL_BIAS);
        while (h as usize) < input.len() {
            let m = *input.iter().filter(|&&c| c >= n).min()?;
            delta = delta.checked_add((m - n).checked_mul(h + 1)?)?;
            n = m;
            for &c in &input {
                if c < n {
                    delta = delta.checked_add(1)?;
                }
                if c == n {
                    let mut q = delta;
                    let mut k = BASE;
                    loop {
                        let t = threshold(k, bias);
                        if q < t {
                            break;
                        }
                        output.push(digit_char(t + (q - t) % (BASE - t)));
                        q = (q - t) / (BASE - t);
                        k += BASE;
                    }
                    output.push(digit_char(q));
                    bias = adapt(delta, h + 1, h == basic);
                    delta = 0;
                    h += 1;
                }
            }
            delta += 1;
            n += 1;
        }
        Some(output)
    }

    /// The decoder exactly as RFC 3492 section 6.2 writes it.
    fn reference_decode(input: &str) -> Option<String> {
        let bytes = input.as_bytes();
        if !input.is_ascii() {
            return None;
        }
        let (basic, digits) = match bytes.iter().rposition(|&b| b == b'-') {
            Some(at) if at > 0 => (&bytes[..at], &bytes[at + 1..]),
            _ => (&bytes[..0], bytes),
        };
        let mut output: Vec<char> = basic.iter().map(|&b| b as char).collect();
        let (mut n, mut i, mut bias) = (INITIAL_N, 0u32, INITIAL_BIAS);
        let mut at = 0;
        while at < digits.len() {
            let old_i = i;
            let mut weight: u32 = 1;
            let mut k = BASE;
            loop {
                let digit = digit_value(*digits.get(at)?)?;
                at += 1;
                i = i.checked_add(digit.checked_mul(weight)?)?;
                let t = threshold(k, bias);
                if digit < t {
                    break;
                }
                weight = weight.checked_mul(BASE - t)?;
                k += BASE;
            }
            let length = output.len() as u32 + 1;
            bias = adapt(i - old_i, length, old_i == 0);
            n = n.checked_add(i / length)?;
            i %= length;
            output.insert(i as usize, char::from_u32(n)?);
            i += 1;
        }
        Some(output.into_iter().collect())
    }

    #[test]
    fn rfc_3492_samples() {
        // Section 7.1 (A), (B), (I), (L), (S).
        let samples = [
            (
                "\u{644}\u{64A}\u{647}\u{645}\u{627}\u{628}\u{62A}\u{643}\u{644}\
                 \u{645}\u{648}\u{634}\u{639}\u{631}\u{628}\u{64A}\u{61F}",
                "egbpdaj6bu4bxfgehfvwxn",
            ),
            (
                "\u{4ED6}\u{4EEC}\u{4E3A}\u{4EC0}\u{4E48}\u{4E0D}\u{8BF4}\u{4E2D}\u{6587}",
                "ihqwcrb4cv8a8dqg056pqjye",
            ),
            (
                "\u{43F}\u{43E}\u{447}\u{435}\u{43C}\u{443}\u{436}\u{435}\u{43E}\u{43D}\u{438}\
                 \u{43D}\u{435}\u{433}\u{43E}\u{432}\u{43E}\u{440}\u{44F}\u{442}\u{43F}\u{43E}\
                 \u{440}\u{443}\u{441}\u{441}\u{43A}\u{438}",
                "b1abfaaepdrnnbgefbadotcwatmq2g4l",
            ),
            (
                "3\u{5E74}b\u{7D44}\u{91D1}\u{516B}\u{5148}\u{751F}",
                "3b-ww4c5e180e575a65lsy2b",
            ),
            ("-> $1.00 <-", "-> $1.00 <--"),
        ];
        for (unicode, ascii) in samples {
            assert_eq!(encode(unicode).as_deref(), Some(ascii));
            assert_eq!(decode(ascii).as_deref(), Some(unicode));
        }
        assert_eq!(decode("fa-hia").as_deref(), Some("fa\u{DF}"));
        assert_eq!(decode("a").as_deref(), Some("\u{80}"));
        assert_eq!(decode("-abc"), None);
        assert_eq!(decode("0"), None);
        assert_eq!(decode("ls8h="), None);
        assert_eq!(decode("").as_deref(), Some(""));
        assert_eq!(decode("a-").as_deref(), Some("a"));
    }

    /// The fast encoder and decoder agree with the RFC's on pseudo-random
    /// labels and digit strings.
    #[test]
    fn agrees_with_the_reference() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let alphabets: [&[char]; 4] = [
            &['a', 'b', '-', '\u{E9}', '\u{DF}', '\u{3A9}'],
            &[
                'x',
                '\u{4E00}',
                '\u{4E01}',
                '\u{1F600}',
                '\u{10FFFF}',
                '\u{80}',
            ],
            &['\u{627}', '\u{628}', '\u{62A}'],
            &['-', '0', 'z', '\u{FF}'],
        ];
        for round in 0..4000 {
            let alphabet = alphabets[round % alphabets.len()];
            let len = (next() % 24) as usize;
            let label: String = (0..len)
                .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                .collect();
            let encoded = encode(&label);
            assert_eq!(encoded, reference_encode(&label), "encode {label:?}");
            if let Some(encoded) = encoded {
                assert_eq!(
                    decode(&encoded).as_deref(),
                    Some(label.as_str()),
                    "{label:?}"
                );
            }
        }
        let digits = b"abcxyz019-AZ";
        for _ in 0..20000 {
            let len = (next() % 14) as usize;
            let text: String = (0..len)
                .map(|_| digits[(next() % digits.len() as u64) as usize] as char)
                .collect();
            assert_eq!(decode(&text), reference_decode(&text), "decode {text:?}");
        }
    }
}
