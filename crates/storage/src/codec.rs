//! Memcomparable (order-preserving) key encoding.
//!
//! Comparing two encoded keys byte by byte (`memcmp`) gives the same order as
//! comparing the original tuples field by field. Every MVCC key, index entry,
//! event offset and timer relies on this.
//!
//! | Type | Encoding |
//! |---|---|
//! | `u8` tag | the byte itself |
//! | `u32` / `u64` | big-endian |
//! | `i64` | big-endian with the sign bit flipped |
//! | bytes / str | `0x00` escaped as `0x00 0xFF`, terminated by `0x00 0x01` |
//! | descending timestamp (`~ts`) | `u64::MAX - ts`, big-endian, so the newest version sorts first |

use catasql_core::{Error, Result, Timestamp};

/// One-byte prefixes that select the record family inside a keyspace.
/// Layout: <https://fabiangftech.github.io/catasql/#/en/architecture/storage>
pub mod tag {
    pub const ROW: u8 = b't';
    pub const INDEX: u8 = b'i';
    pub const UNIQUE: u8 = b'u';
    pub const EVENT: u8 = b'e';
    pub const OFFSET: u8 = b'o';
    pub const PENDING: u8 = b'p';
    pub const WORKFLOW: u8 = b'w';
    pub const TIMER: u8 = b'k';
    pub const IDEMPOTENCY: u8 = b'd';
    pub const CHANGE: u8 = b'c';
    pub const AUDIT: u8 = b'a';
    pub const META: u8 = b'm';
    pub const LARGE_VALUE: u8 = b'x';
}

const ESCAPE: u8 = 0x00;
const ESCAPED_ZERO: u8 = 0xFF;
const TERMINATOR: u8 = 0x01;
const SIGN_BIT: u64 = 1 << 63;

/// Builds an encoded key field by field.
#[derive(Debug, Default, Clone)]
pub struct KeyWriter {
    buf: Vec<u8>,
}

impl KeyWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_tag(tag: u8) -> Self {
        let mut w = Self::new();
        w.tag(tag);
        w
    }

    pub fn tag(&mut self, tag: u8) -> &mut Self {
        self.buf.push(tag);
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.u64((v as u64) ^ SIGN_BIT)
    }

    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        for &b in v {
            if b == ESCAPE {
                self.buf.extend_from_slice(&[ESCAPE, ESCAPED_ZERO]);
            } else {
                self.buf.push(b);
            }
        }
        self.buf.extend_from_slice(&[ESCAPE, TERMINATOR]);
        self
    }

    pub fn str(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }

    /// Ascending timestamp (event time, timer `fire_at`).
    pub fn ts(&mut self, ts: Timestamp) -> &mut Self {
        self.u64(ts.raw())
    }

    /// Descending timestamp (`~ts`): newer versions sort first.
    pub fn desc_ts(&mut self, ts: Timestamp) -> &mut Self {
        self.u64(u64::MAX - ts.raw())
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

/// Decodes an encoded key field by field, in the order it was written.
#[derive(Debug, Clone)]
pub struct KeyReader<'a> {
    buf: &'a [u8],
}

impl<'a> KeyReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// The bytes not consumed yet.
    pub fn remaining(&self) -> &'a [u8] {
        self.buf
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        if self.buf.len() < N {
            return Err(Error::corrupted(format!(
                "key truncated: need {N} bytes, have {}",
                self.buf.len()
            )));
        }
        let (head, rest) = self.buf.split_at(N);
        self.buf = rest;
        Ok(head.try_into().expect("length checked"))
    }

    pub fn tag(&mut self) -> Result<u8> {
        Ok(self.take::<1>()?[0])
    }

    pub fn expect_tag(&mut self, expected: u8) -> Result<()> {
        let got = self.tag()?;
        if got == expected {
            Ok(())
        } else {
            Err(Error::corrupted(format!(
                "unexpected key tag {:?}, expected {:?}",
                got as char, expected as char
            )))
        }
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take()?))
    }

    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take()?))
    }

    pub fn i64(&mut self) -> Result<i64> {
        Ok((self.u64()? ^ SIGN_BIT) as i64)
    }

    pub fn bytes(&mut self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.buf.len() {
            let b = self.buf[i];
            if b != ESCAPE {
                out.push(b);
                i += 1;
                continue;
            }
            match self.buf.get(i + 1) {
                Some(&ESCAPED_ZERO) => {
                    out.push(0);
                    i += 2;
                }
                Some(&TERMINATOR) => {
                    self.buf = &self.buf[i + 2..];
                    return Ok(out);
                }
                _ => return Err(Error::corrupted("invalid escape sequence in key")),
            }
        }
        Err(Error::corrupted("unterminated byte string in key"))
    }

    pub fn str(&mut self) -> Result<String> {
        String::from_utf8(self.bytes()?).map_err(|_| Error::corrupted("invalid UTF-8 in key"))
    }

    pub fn ts(&mut self) -> Result<Timestamp> {
        Ok(Timestamp::from_raw(self.u64()?))
    }

    pub fn desc_ts(&mut self) -> Result<Timestamp> {
        Ok(Timestamp::from_raw(u64::MAX - self.u64()?))
    }
}

/// MVCC row key: `t ‖ table_id ‖ pk ‖ ~commit_ts`.
///
/// `pk` must already be memcomparable-encoded (see [`KeyWriter`]).
pub fn row_key(table_id: u32, pk: &[u8], commit_ts: Timestamp) -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::ROW);
    w.u32(table_id);
    w.buf.extend_from_slice(pk);
    w.desc_ts(commit_ts);
    w.finish()
}

/// Prefix shared by every version of one row: `t ‖ table_id ‖ pk`.
pub fn row_prefix(table_id: u32, pk: &[u8]) -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::ROW);
    w.u32(table_id);
    w.buf.extend_from_slice(pk);
    w.finish()
}

/// Event key: `e ‖ topic_id ‖ partition ‖ offset` (append-only, no `~ts`).
pub fn event_key(topic_id: u32, partition: u32, offset: u64) -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::EVENT);
    w.u32(topic_id).u32(partition).u64(offset);
    w.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn enc_i64(v: i64) -> Vec<u8> {
        let mut w = KeyWriter::new();
        w.i64(v);
        w.finish()
    }

    fn enc_bytes(v: &[u8]) -> Vec<u8> {
        let mut w = KeyWriter::new();
        w.bytes(v);
        w.finish()
    }

    #[test]
    fn escaping_examples() {
        assert_eq!(enc_bytes(b"a"), vec![b'a', 0x00, 0x01]);
        assert_eq!(enc_bytes(b"a\0"), vec![b'a', 0x00, 0xFF, 0x00, 0x01]);
        assert!(enc_bytes(b"a") < enc_bytes(b"a\0"));
        assert!(enc_bytes(b"a") < enc_bytes(b"ab"));
        assert!(enc_bytes(b"") < enc_bytes(b"\0"));
    }

    #[test]
    fn newest_version_sorts_first() {
        let pk = enc_bytes(b"SKU-100");
        let old = row_key(12, &pk, Timestamp::new(1_000, 0));
        let new = row_key(12, &pk, Timestamp::new(2_000, 0));
        assert!(new < old);
        assert!(old.starts_with(&row_prefix(12, &pk)));
    }

    #[test]
    fn event_offsets_sort_numerically() {
        assert!(event_key(5, 7, 255) < event_key(5, 7, 256));
        assert!(event_key(5, 7, u64::MAX) < event_key(5, 8, 0));
    }

    #[test]
    fn corrupted_input_is_an_error_not_a_panic() {
        assert!(KeyReader::new(&[b'a', 0x00]).bytes().is_err());
        assert!(KeyReader::new(&[b'a', 0x00, 0x07]).bytes().is_err());
        assert!(KeyReader::new(&[1, 2, 3]).u64().is_err());
    }

    proptest! {
        #[test]
        fn i64_order_preserved(a: i64, b: i64) {
            prop_assert_eq!(a.cmp(&b), enc_i64(a).cmp(&enc_i64(b)));
        }

        #[test]
        fn bytes_order_preserved(a: Vec<u8>, b: Vec<u8>) {
            prop_assert_eq!(a.cmp(&b), enc_bytes(&a).cmp(&enc_bytes(&b)));
        }

        /// Composite keys compare like tuples, which is what makes prefix scans
        /// and MVCC version ordering correct.
        #[test]
        fn tuple_order_preserved(
            a in (any::<u32>(), proptest::collection::vec(any::<u8>(), 0..8), any::<u64>()),
            b in (any::<u32>(), proptest::collection::vec(any::<u8>(), 0..8), any::<u64>()),
        ) {
            let enc = |(t, pk, ts): &(u32, Vec<u8>, u64)| {
                let mut w = KeyWriter::with_tag(tag::ROW);
                w.u32(*t).bytes(pk).desc_ts(Timestamp::from_raw(*ts));
                w.finish()
            };
            // Expected order: table asc, pk asc, timestamp DESC.
            let expected = a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(b.2.cmp(&a.2));
            prop_assert_eq!(expected, enc(&a).cmp(&enc(&b)));
        }

        #[test]
        fn roundtrip(t: u32, s: String, i: i64, raw in any::<Vec<u8>>(), ts: u64) {
            let mut w = KeyWriter::with_tag(tag::META);
            w.u32(t).str(&s).i64(i).bytes(&raw).desc_ts(Timestamp::from_raw(ts));
            let key = w.finish();

            let mut r = KeyReader::new(&key);
            r.expect_tag(tag::META).unwrap();
            prop_assert_eq!(r.u32().unwrap(), t);
            prop_assert_eq!(r.str().unwrap(), s);
            prop_assert_eq!(r.i64().unwrap(), i);
            prop_assert_eq!(r.bytes().unwrap(), raw);
            prop_assert_eq!(r.desc_ts().unwrap(), Timestamp::from_raw(ts));
            prop_assert!(r.is_empty());
        }

        /// Arbitrary bytes never make the decoder panic.
        #[test]
        fn decoder_never_panics(junk: Vec<u8>) {
            let mut r = KeyReader::new(&junk);
            let _ = r.bytes();
            let _ = r.u64();
        }
    }
}
