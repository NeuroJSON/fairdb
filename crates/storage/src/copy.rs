//! Copying a snapshot of a store into a new one, while readers and writers go on: backups.
//!
//! A read transaction sees the store as it was when it began, whatever is committed since, so
//! the copy is of one instant. Every entry is read and written again, table by table: the
//! copy holds no free space and no value nothing refers to, and a spilled value is checked
//! against its checksum on the way. The pages and log files of the snapshot are kept until
//! it ends: the store's file grows meanwhile by what is written to it.

use std::collections::BTreeSet;
use std::ops::Bound;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use redb::TableHandle;

use crate::log::{self, Marker, STATE};
use crate::{scan_table, ReadTxn, Result, Store, Table, Write};

/// What one transaction of the copy holds at most: bytes, and entries.
const BATCH_BYTES: u64 = 32 << 20;
const BATCH_ENTRIES: usize = 50_000;
/// How often progress is told, in bytes.
const STEP: u64 = 1 << 20;

/// A copy made: entries, and the bytes of their keys and values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Copied {
    pub entries: u64,
    pub bytes: u64,
}

/// A table's name for the life of the process ([`Table`] wants one): there are few.
fn name_of(name: &str) -> &'static str {
    static NAMES: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(n) = names.get(name) {
        return n;
    }
    let n: &'static str = Box::leak(name.to_string().into_boxed_str());
    names.insert(n);
    n
}

impl ReadTxn {
    /// Copies every table of the snapshot into a new store at `path` (where there must be
    /// none), durable when it returns. `spilled` names the tables that may spill (as for
    /// [`Store::compact_log`]). `progress` is told the bytes copied so far, about every
    /// mebibyte; the copy stops when it answers false: `None`, with the files left to remove
    /// (as after an error).
    pub fn copy_to(
        &self,
        path: &Path,
        spilled: &[Table],
        progress: &mut dyn FnMut(u64) -> bool,
    ) -> Result<Option<Copied>> {
        if path.exists() {
            let e = std::io::Error::new(std::io::ErrorKind::AlreadyExists, path.display().to_string());
            return Err(redb::Error::Io(e).into());
        }
        let txn = self.txn.as_ref().expect("a read transaction until dropped");
        let mut tables: Vec<Table> = Vec::new();
        let spills = self.spills()?;
        for t in txn.list_tables()? {
            let name = name_of(t.name());
            // the new store keeps its own log
            if name != STATE.name {
                let spill = spills.iter().any(|s| s == name) || spilled.iter().any(|s| s.spill && s.name == name);
                tables.push(Table { name, spill });
            }
        }
        let to = Store::open(path)?;
        let mut done = Copied::default();
        let mut told = 0;
        for t in tables {
            let Some(table) = self.table(t)? else { continue };
            let mut from: Option<Vec<u8>> = None;
            loop {
                let (mut n, mut bytes, mut err, mut stop) = (0usize, 0u64, None, false);
                let mut last: Option<Vec<u8>> = None;
                let mut tx = to.write()?;
                tx.set_durable(false)?;
                {
                    let mut w = tx.writer();
                    let lo = from.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
                    scan_table(&*table, lo, Bound::Unbounded, false, &mut |k, v| {
                        let read;
                        let value = match Marker::decode(v).filter(|_| t.spill) {
                            Some(m) => match log::read(&self.files, &m) {
                                Ok(x) => {
                                    read = x;
                                    &read[..]
                                }
                                Err(e) => {
                                    err = Some(e);
                                    return false;
                                }
                            },
                            None => v,
                        };
                        if let Err(e) = w.put(t, k, value) {
                            err = Some(e);
                            return false;
                        }
                        n += 1;
                        bytes += (k.len() + value.len()) as u64;
                        if done.bytes + bytes >= told + STEP {
                            told = done.bytes + bytes;
                            stop = !progress(told);
                        }
                        let full = n >= BATCH_ENTRIES || bytes >= BATCH_BYTES;
                        if full {
                            last = Some(k.to_vec());
                        }
                        !full && !stop
                    })?;
                }
                if let Some(e) = err {
                    return Err(e);
                }
                if stop {
                    return Ok(None);
                }
                tx.commit()?;
                done.entries += n as u64;
                done.bytes += bytes;
                // the scan stops early only when a batch is full
                match last {
                    Some(k) => from = Some(k),
                    None => break,
                }
            }
        }
        to.sync()?;
        progress(done.bytes);
        Ok(Some(done))
    }

    /// The names of the tables the snapshot has spilled values of.
    fn spills(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        if let Some(state) = self.table(STATE)? {
            scan_table(&*state, Bound::Unbounded, Bound::Unbounded, false, &mut |k, _| {
                if let Some(n) = k.strip_prefix(log::TABLE_PREFIX) {
                    out.push(String::from_utf8_lossy(n).into_owned());
                }
                true
            })?;
        }
        Ok(out)
    }
}
