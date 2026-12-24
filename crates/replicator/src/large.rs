//! Documents whose attachments are too large to hold in memory: sent as a
//! `multipart/related` request made while the source's attachments are read, a piece at a
//! time (as `couch_replicator_api_wrap` sends every document with attachments).

use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use futures_util::StreamExt;
use md5::{Digest, Md5};
use serde_json::{json, Map, Value};

use crate::{att_path, doc_path, query_value, RepError, Transport};

/// Documents with more than this in attachments go this way; the others together, as many as
/// have [`TOGETHER`] between them.
pub(crate) const LARGE: u64 = 4 << 20;
pub(crate) const TOGETHER: u64 = 16 << 20;

fn attachments(doc: &Value) -> impl Iterator<Item = (&String, &Map<String, Value>)> {
    let atts = doc.get("_attachments").and_then(Value::as_object);
    atts.into_iter()
        .flatten()
        .filter_map(|(n, a)| Some((n, a.as_object()?)))
}

fn number(a: &Map<String, Value>, k: &str) -> u64 {
    a.get(k).and_then(Value::as_u64).unwrap_or(0)
}

/// Bytes of an attachment as the source stores it.
fn stored(a: &Map<String, Value>) -> u64 {
    if a.contains_key("encoding") {
        number(a, "encoded_length")
    } else {
        number(a, "length")
    }
}

/// Bytes of a document's attachments, given without their data; none when it has none.
pub(crate) fn weight(doc: &Value) -> Option<u64> {
    let mut any = false;
    let sum = attachments(doc)
        .map(|(_, a)| {
            any = true;
            stored(a).max(number(a, "length"))
        })
        .sum();
    any.then_some(sum)
}

/// The generation of the newest revision of `have` (which the target has) in the document's
/// history: attachments as old as that are there.
fn common(doc: &Value, have: &[String]) -> u64 {
    let revs = doc.get("_revisions");
    let start = revs.and_then(|r| r.get("start")).and_then(Value::as_u64).unwrap_or(0);
    let ids = revs.and_then(|r| r.get("ids")).and_then(Value::as_array);
    for (i, id) in ids.into_iter().flatten().enumerate() {
        let rev = format!("{}-{}", start.saturating_sub(i as u64), id.as_str().unwrap_or_default());
        if have.contains(&rev) {
            return start.saturating_sub(i as u64);
        }
    }
    0
}

/// A part of the request.
enum Piece {
    Text(Vec<u8>),
    Att { path: String, gzip: bool, len: u64 },
}

/// A document given with its attachments' stubs, sent with their data, except of those the
/// target has with a revision of `have`. Whether the target took it.
pub(crate) async fn push(
    src: &dyn Transport,
    tgt: &dyn Transport,
    doc: &Value,
    have: &[String],
) -> Result<bool, RepError> {
    let mut since = common(doc, have);
    let mut encoded = true;
    loop {
        let not_encoded = AtomicBool::new(false);
        match once(src, tgt, doc, since, encoded, &not_encoded).await {
            // the source gives the data decoded only: sent so
            Err(_) if encoded && not_encoded.load(Ordering::Acquire) => encoded = false,
            Err(e) => return Err(e),
            Ok(s) if (200..300).contains(&s) => return Ok(true),
            // the target does not have them after all (compacted, or purged): all of them
            Ok(412) if since > 0 => since = 0,
            Ok(s) if s >= 500 => {
                return Err(RepError::Http(format!(
                    "the target answered {s} to a document with large attachments"
                )))
            }
            Ok(_) => return Ok(false),
        }
    }
}

async fn once(
    src: &dyn Transport,
    tgt: &dyn Transport,
    doc: &Value,
    since: u64,
    encoded: bool,
    not_encoded: &AtomicBool,
) -> Result<u16, RepError> {
    let text = |k: &str| doc.get(k).and_then(Value::as_str).unwrap_or_default();
    let (id, rev) = (text("_id"), text("_rev"));
    let mut doc = doc.clone();
    // a boundary no data can be expected to hold
    let boundary: String = Md5::digest(format!("{doc}{:?}", std::time::SystemTime::now()))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut atts = Vec::new();
    if let Some(Value::Object(all)) = doc.get_mut("_attachments") {
        for (name, a) in all.iter_mut() {
            let Value::Object(a) = a else { continue };
            if number(a, "revpos") <= since {
                continue;
            }
            a.remove("stub");
            a.insert("follows".into(), json!(true));
            let gzip = a.contains_key("encoding");
            let len = if gzip && encoded {
                stored(a)
            } else {
                number(a, "length")
            };
            if gzip && !encoded {
                // the digest is the encoded bytes': the target makes its own
                for k in ["encoding", "encoded_length", "digest"] {
                    a.remove(k);
                }
            }
            let ct = a.get("content_type").and_then(Value::as_str);
            let head = format!(
                "\r\n--{boundary}\r\nContent-Disposition: attachment; filename=\"{}\"\r\nContent-Type: {}\r\nContent-Length: {len}\r\n{}\r\n",
                name.replace('"', "\\\""),
                ct.unwrap_or("application/octet-stream"),
                if gzip && encoded { "Content-Encoding: gzip\r\n" } else { "" },
            );
            atts.push(Piece::Text(head.into_bytes()));
            atts.push(Piece::Att {
                path: format!("{}?rev={}", att_path(id, name), query_value(rev)),
                gzip: gzip && encoded,
                len,
            });
        }
    }
    let first = format!("--{boundary}\r\nContent-Type: application/json\r\n\r\n{doc}");
    let mut pieces = vec![Piece::Text(first.into_bytes())];
    pieces.extend(atts);
    pieces.push(Piece::Text(format!("\r\n--{boundary}--").into_bytes()));
    let len = pieces
        .iter()
        .map(|p| match p {
            Piece::Text(t) => t.len() as u64,
            Piece::Att { len, .. } => *len,
        })
        .sum();

    // the source read on one side, the target written on the other, two pieces at most between
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, RepError>>(2);
    let read = async {
        let r = feed(src, pieces, &tx, not_encoded).await;
        if let Err(e) = &r {
            // the request ends here, short: the target drops what it has of it
            let _ = tx.send(Err(e.clone())).await;
        }
        drop(tx);
        r
    };
    let body = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|b| (b, rx)) });
    let path = format!("{}?new_edits=false", doc_path(id));
    let ct = format!("multipart/related; boundary=\"{boundary}\"");
    let write = tgt.send("PUT", &path, vec![("content-type".into(), ct)], len, body.boxed());
    let (read, written) = tokio::join!(read, write);
    read?;
    Ok(written?.status)
}

/// Sends the pieces down the channel, in order; done early when nobody takes them any more
/// (the target has answered).
async fn feed(
    src: &dyn Transport,
    pieces: Vec<Piece>,
    tx: &tokio::sync::mpsc::Sender<Result<Bytes, RepError>>,
    not_encoded: &AtomicBool,
) -> Result<(), RepError> {
    for p in pieces {
        let (path, gzip, len) = match p {
            Piece::Text(t) => {
                if tx.send(Ok(t.into())).await.is_err() {
                    return Ok(());
                }
                continue;
            }
            Piece::Att { path, gzip, len } => (path, gzip, len),
        };
        let take = if gzip { "gzip" } else { "identity" };
        let mut r = src.open(&path, vec![("accept-encoding".into(), take.into())]).await?;
        if r.status != 200 {
            return Err(RepError::Protocol(format!(
                "the source answered {} to a request for an attachment",
                r.status
            )));
        }
        if r.gzip != gzip {
            not_encoded.store(true, Ordering::Release);
            return Err(RepError::Protocol(
                "the source gave an attachment in another encoding".into(),
            ));
        }
        let mut came = 0;
        while let Some(b) = r.body.next().await {
            let b = b?;
            came += b.len() as u64;
            if came > len {
                break;
            }
            if tx.send(Ok(b)).await.is_err() {
                return Ok(());
            }
        }
        if came != len {
            return Err(RepError::Protocol(format!(
                "the source gave an attachment of another length than the {len} bytes it said"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_and_ancestors() {
        assert_eq!(weight(&json!({"_id": "a"})), None);
        let d = json!({"_revisions": {"start": 5, "ids": ["e", "d", "c"]}, "_attachments": {
            "z": {"length": 100, "encoded_length": 10, "encoding": "gzip"}, "b": {"length": 7}}});
        assert_eq!(weight(&d), Some(107));
        assert_eq!(common(&d, &["4-d".into(), "3-c".into()]), 4);
        assert_eq!(common(&d, &["4-x".into(), "2-b".into()]), 0);
        assert_eq!(common(&json!({}), &["1-a".into()]), 0);
    }
}
