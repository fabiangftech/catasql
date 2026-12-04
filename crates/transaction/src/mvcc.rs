//! On-disk MVCC encoding shared by readers and the sequencer.

use catasql_core::{Error, Result, Timestamp};
use catasql_storage::codec::{KeyWriter, tag};
use catasql_storage::{KeyRange, Keyspace, KvSnapshot};

const TS_LEN: usize = 8;
const PUT: u8 = 0;
const TOMBSTONE: u8 = 1;

/// `key ‖ ~ts`.
pub(crate) fn version_key(key: &[u8], ts: Timestamp) -> Vec<u8> {
    let mut v = Vec::with_capacity(key.len() + TS_LEN);
    v.extend_from_slice(key);
    v.extend_from_slice(&(u64::MAX - ts.raw()).to_be_bytes());
    v
}

/// Splits a version key into `(logical key, commit_ts)`.
pub(crate) fn split_version_key(vkey: &[u8]) -> Result<(&[u8], Timestamp)> {
    if vkey.len() < TS_LEN {
        return Err(Error::corrupted("MVCC key shorter than its timestamp"));
    }
    let (key, ts) = vkey.split_at(vkey.len() - TS_LEN);
    let inv = u64::from_be_bytes(ts.try_into().expect("8 bytes"));
    Ok((key, Timestamp::from_raw(u64::MAX - inv)))
}

pub(crate) fn encode_value(value: Option<&[u8]>) -> Vec<u8> {
    match value {
        Some(v) => {
            let mut out = Vec::with_capacity(v.len() + 1);
            out.push(PUT);
            out.extend_from_slice(v);
            out
        }
        None => vec![TOMBSTONE],
    }
}

pub(crate) fn decode_value(raw: &[u8]) -> Result<Option<Vec<u8>>> {
    match raw.split_first() {
        Some((&PUT, rest)) => Ok(Some(rest.to_vec())),
        Some((&TOMBSTONE, [])) => Ok(None),
        _ => Err(Error::corrupted("invalid MVCC value header")),
    }
}

/// Newest version of `key` with `commit_ts <= read_ts`:
/// `Some((ts, value_or_tombstone))`, or `None` if there is no such version.
pub(crate) fn read_version(
    snap: &impl KvSnapshot,
    ks: Keyspace,
    key: &[u8],
    read_ts: Timestamp,
) -> Result<Option<(Timestamp, Option<Vec<u8>>)>> {
    let start = version_key(key, read_ts);
    let end = version_key(key, Timestamp::ZERO);
    let range = KeyRange {
        start: std::ops::Bound::Included(start),
        end: std::ops::Bound::Included(end),
    };
    match snap.scan(ks, range).next() {
        Some(item) => {
            let (vkey, raw) = item?;
            let (_, ts) = split_version_key(&vkey)?;
            Ok(Some((ts, decode_value(&raw)?)))
        }
        None => Ok(None),
    }
}

/// Timestamp of the newest committed version of `key`, at any time.
pub(crate) fn latest_commit_ts(
    snap: &impl KvSnapshot,
    ks: Keyspace,
    key: &[u8],
) -> Result<Option<Timestamp>> {
    Ok(read_version(snap, ks, key, Timestamp::MAX)?.map(|(ts, _)| ts))
}

/// Meta key holding the last durable commit timestamp.
/// `true` if any version of any key under `prefix` was committed after `ts`.
pub(crate) fn any_commit_after(
    snap: &impl KvSnapshot,
    ks: Keyspace,
    prefix: &[u8],
    ts: Timestamp,
) -> Result<bool> {
    for item in snap.scan(ks, KeyRange::prefix(prefix.to_vec())) {
        let (vkey, _) = item?;
        if split_version_key(&vkey)?.1 > ts {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn last_commit_key() -> Vec<u8> {
    let mut w = KeyWriter::with_tag(tag::META);
    w.str("last_commit_ts");
    w.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_key_roundtrip() {
        let ts = Timestamp::new(42, 3);
        let vk = version_key(b"abc\x00\x01", ts);
        assert_eq!(split_version_key(&vk).unwrap(), (&b"abc\x00\x01"[..], ts));
    }

    #[test]
    fn value_roundtrip() {
        assert_eq!(
            decode_value(&encode_value(Some(b"x"))).unwrap(),
            Some(b"x".to_vec())
        );
        assert_eq!(decode_value(&encode_value(None)).unwrap(), None);
        assert!(decode_value(&[]).is_err());
        assert!(decode_value(&[7]).is_err());
    }
}
