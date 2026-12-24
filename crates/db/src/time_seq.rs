//! When sequences were written (CouchDB's `couch_time_seq`): a short histogram of update
//! sequences over time, kept in `meta` and updated as batches commit. It answers `_changes`
//! from a time (`since=2026-01-09T19:00:00Z`: where to start reading, before the exact times
//! FairDB keeps are compared) and `GET /{db}/_time_seq`.
//!
//! Bins are `(start time, the update sequence before it)`, newest first, at most 60. Times
//! are rounded down to 3 hours; as bins age they are rolled up into wider ones (6 hours, 12,
//! a day, 10 days, a month, 6 months, a year ... 16 years), so recent history is fine and old
//! history coarse.

/// `meta` key of the bins.
pub(crate) const KEY: &[u8] = b"time_seq";

const MAX_BINS: usize = 60;
const H: u64 = 3600;
const D: u64 = H * 24;
const M: u64 = D * 30;
const Y: u64 = D * 365;
const INTERVALS: [u64; 12] = [
    H * 3,
    H * 6,
    H * 12,
    D,
    D * 10,
    M,
    M * 6,
    Y,
    Y * 2,
    Y * 4,
    Y * 8,
    Y * 16,
];
/// Times before this are a clock not yet set (2025-08-01), and are not recorded.
const MIN_TIME: u64 = 1_754_006_400;

pub(crate) fn decode(b: &[u8]) -> Vec<(u64, u64)> {
    b.as_chunks::<16>()
        .0
        .iter()
        .map(|c| {
            (
                u64::from_be_bytes(c[..8].try_into().expect("8")),
                u64::from_be_bytes(c[8..].try_into().expect("8")),
            )
        })
        .collect()
}

pub(crate) fn encode(bins: &[(u64, u64)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bins.len() * 16);
    for (t, s) in bins {
        out.extend_from_slice(&t.to_be_bytes());
        out.extend_from_slice(&s.to_be_bytes());
    }
    out
}

/// A commit at `time` (seconds) of changes after `seq` (`couch_time_seq:update/3`).
pub(crate) fn update(bins: Vec<(u64, u64)>, time: u64, seq: u64) -> Vec<(u64, u64)> {
    if time < MIN_TIME {
        return bins;
    }
    let t = time / INTERVALS[0] * INTERVALS[0];
    match bins.first() {
        None => vec![(t, seq)],
        Some(&(top_t, top_s)) if t > top_t && seq > top_s => {
            let mut out = vec![(t, seq)];
            out.extend(rollup(t, bins));
            out
        }
        Some(_) => bins,
    }
}

fn rollup(now: u64, bins: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    if bins.len() < MAX_BINS {
        return bins;
    }
    // oldest first, with each bin's duration
    let mut chrono: Vec<(u64, u64, u64)> = Vec::with_capacity(bins.len());
    let mut next_t = now;
    for &(t, s) in &bins {
        chrono.push((t, next_t.saturating_sub(t), s));
        next_t = t;
    }
    chrono.reverse();
    let rolled = do_rollup(chrono, now, &INTERVALS);
    rolled.into_iter().rev().map(|(t, _, s)| (t, s)).collect()
}

fn do_rollup(bins: Vec<(u64, u64, u64)>, now: u64, intervals: &[u64]) -> Vec<(u64, u64, u64)> {
    if intervals.len() <= 1 {
        // the widest interval: the older half merged by its widest bin, which always
        // makes room
        let (before, after) = bins.split_at(bins.len() / 2);
        let widest = before.iter().map(|b| b.1).max().unwrap_or(0);
        let mut out = merge(before, widest);
        out.extend_from_slice(after);
        return out;
    }
    // recent bins keep their precision: only those older than the next interval merge
    let thresh = now.saturating_sub(intervals[1]);
    let n = bins.iter().take_while(|b| b.0 <= thresh).count();
    let merged = merge(&bins[..n], intervals[0]);
    if merged.as_slice() == &bins[..n] {
        return do_rollup(bins, now, &intervals[1..]);
    }
    let mut out = merged;
    out.extend_from_slice(&bins[n..]);
    out
}

/// Adjacent pairs of bins no longer than `int` each, merged into one.
fn merge(bins: &[(u64, u64, u64)], int: u64) -> Vec<(u64, u64, u64)> {
    let mut out = Vec::with_capacity(bins.len());
    let mut i = 0;
    while i < bins.len() {
        match (bins[i], bins.get(i + 1)) {
            ((t1, d1, s1), Some(&(_, d2, _))) if d1 <= int && d2 <= int => {
                out.push((t1, d1 + d2, s1));
                i += 2;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

/// The sequence to read changes after so as to see every change from `time` (seconds) on:
/// that before the bin holding it (0 when it is older than every bin; `None` when it is past
/// the newest bin's span, nothing yet: read from now). `couch_time_seq:since/2`.
pub(crate) fn since(bins: &[(u64, u64)], time: u64) -> Option<u64> {
    if let Some(&(t, _)) = bins.first() {
        if time > t + INTERVALS[0] {
            return None;
        }
    }
    Some(bins.iter().find(|(t, _)| time >= *t).map_or(0, |&(_, s)| s))
}

/// Each bin's start and how many changes it holds, oldest first (`couch_time_seq:histogram/2`;
/// changes from before the bins were kept count in a bin at time 0).
pub fn histogram(bins: &[(u64, u64)], update_seq: u64) -> Vec<(u64, u64)> {
    if bins.is_empty() {
        return Vec::new();
    }
    let mut all = bins.to_vec();
    if all.last().is_some_and(|&(_, s)| s > 0) {
        all.push((0, 0));
    }
    let mut prev = update_seq;
    let mut out = Vec::with_capacity(all.len());
    for (t, s) in all {
        out.push((t, prev.saturating_sub(s)));
        prev = s;
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_800_000_000;

    #[test]
    fn bins_grow_and_roll_up() {
        // before the minimum time: nothing
        assert!(update(Vec::new(), 1000, 5).is_empty());
        let mut bins = Vec::new();
        let mut seq = 0;
        // one commit an hour for two years
        for h in 0..(2 * 365 * 24) {
            bins = update(bins, T0 + h * H, seq);
            seq += 3;
            assert!(bins.len() <= MAX_BINS);
            // newest first, times and sequences going back
            assert!(bins.windows(2).all(|w| w[0].0 > w[1].0 && w[0].1 > w[1].1), "{bins:?}");
        }
        assert_eq!(bins.len(), MAX_BINS);
        // the latest bins are 3 hours wide
        assert_eq!(bins[0].0 - bins[1].0, 3 * H);
        let hist = histogram(&bins, seq);
        assert_eq!(hist.iter().map(|(_, n)| n).sum::<u64>(), seq);
        assert!(hist.windows(2).all(|w| w[0].0 < w[1].0));
        // since: a time inside the bins, before them, and past the newest
        let (t, s) = bins[5];
        assert_eq!(since(&bins, t + 1), Some(s));
        assert_eq!(since(&bins, T0 - 10 * D), Some(0));
        assert_eq!(since(&bins, bins[0].0 + 4 * H), None);
        assert_eq!(decode(&encode(&bins)), bins);
    }

    #[test]
    fn a_bin_per_period() {
        let b = update(Vec::new(), T0, 0);
        // the same 3 hours: unchanged
        assert_eq!(update(b.clone(), T0 + 60, 4), b);
        // later, with more changes: a new bin
        let b2 = update(b.clone(), T0 + 3 * H, 4);
        assert_eq!(b2.len(), 2);
        assert_eq!(histogram(&b2, 10), vec![(b[0].0, 4), (b2[0].0, 6)]);
        // an upgrade: changes before the first bin count at time 0
        let late = update(Vec::new(), T0, 7);
        assert_eq!(histogram(&late, 9), vec![(0, 7), (late[0].0, 2)]);
    }
}
