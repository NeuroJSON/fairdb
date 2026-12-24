//! Attachments stored as they come (`PUT /{db}/{doc}/{att}`, and the parts of a
//! `multipart/related` document), so that an upload holds a few megabytes in memory, however
//! large it is.
//!
//! The request is checked before any of its data is read: who sends it, and whether the
//! revision it is for is there. The data goes to the database file ([`fairdb_db::upload`]),
//! where nothing refers to it yet; the request is then answered as any other, with a document
//! whose attachments are stored already, and every check made (again) on the way. If it is
//! refused, or its client goes away, compaction removes the data.
//!
//! `[couchdb] max_attachment_size` (1 GiB, as CouchDB's) limits each attachment. `[chttpd]
//! max_http_request_size`, when set, still limits the whole request.
//!
//! Small bodies are read whole and stored with their document, in one transaction. So are
//! those for design documents and system databases, and those a cluster's nodes share.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::Method;
use fairdb_db::upload::{Upload, Uploaded};
use fairdb_db::{Att, AttData, Database, Doc};

use crate::body::{Held, Limits, Reader};
use crate::couch::{Couch, DbHandle};
use crate::multipart;
use crate::util::{ApiError, Req};

/// Bodies (and parts) up to this are kept in memory.
const SMALL: usize = 1 << 20;
/// Bytes handed to the store at a time.
const PIECE: usize = 4 << 20;
/// What an upload holds in memory: a piece coming, one being stored, and its chunks
/// compressed.
const MEMORY: u64 = 3 * PIECE as u64;
/// The headers of a part.
const MAX_HEADERS: usize = 64 << 10;

/// What came stored with a request.
#[derive(Default)]
pub struct Streamed {
    /// The attachment of a `PUT /{db}/{doc}/{att}`.
    att: Option<Att>,
    /// The document of a `multipart/related` request, and the length of its JSON.
    doc: Option<(Doc, usize)>,
    uploads: Vec<Uploaded>,
}

impl Streamed {
    pub fn att(&self) -> Option<Att> {
        self.att.clone()
    }

    pub fn doc(&self) -> Option<(Doc, usize)> {
        self.doc.clone()
    }

    /// Whether the data is where the document will be: not when its shard was split, or its
    /// database deleted and made again, while the data came.
    pub fn check(&self, h: &DbHandle, id: &str) -> Result<(), ApiError> {
        let here = |u: &Uploaded| {
            h.db.shard(id)
                .copies()
                .iter()
                .all(|c| c.local().is_some_and(|d| u.is_in(d)))
        };
        if self.uploads.iter().all(here) {
            return Ok(());
        }
        Err(ApiError::new(
            503,
            "service_unavailable",
            "the database was changed while the attachment came; try again",
        ))
    }

    /// A stored revision has the data.
    pub fn used(&self) {
        self.uploads.iter().for_each(Uploaded::used);
    }
}

/// What a request's body is, when it may be stored as it comes.
enum Kind {
    Att(String),
    Related(String),
}

struct Target {
    db: String,
    id: String,
    kind: Kind,
}

fn target(req: &Req) -> Option<Target> {
    if req.method != Method::PUT {
        return None;
    }
    let [db, id, rest @ ..] = req.path.as_slice() else {
        return None;
    };
    if db.starts_with('_') || id.starts_with('_') || crate::replicate::is_replicator_db(db) {
        return None;
    }
    let kind = match rest {
        [] => {
            let ct = req.header("content-type")?;
            if !multipart::is_type(ct, "multipart/related") {
                return None;
            }
            Kind::Related(multipart::boundary(ct)?)
        }
        // (`_jpath`, `_region` and the like)
        [first, ..] if first.starts_with('_') => return None,
        _ => Kind::Att(rest.join("/")),
    };
    Some(Target {
        db: db.clone(),
        id: id.clone(),
        kind,
    })
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::new(500, "internal_server_error", e.to_string()))
}

/// The request's body, in `req`: whole, or (a large attachment) stored. What is given back is
/// to be kept until the request is answered.
pub(crate) async fn receive(couch: &Arc<Couch>, req: &mut Req, body: Body, l: Limits) -> Result<Held, ApiError> {
    let small = axum::body::HttpBody::size_hint(&body)
        .exact()
        .is_some_and(|n| n <= SMALL as u64);
    let t = if small { None } else { target(req) };
    let Some(t) = t else {
        return whole(couch, req, body, l).await;
    };
    let (c, r) = (couch.clone(), req.clone());
    let checked = blocking(move || {
        let ok = admit(&c, &r, &t);
        ok.map(|h| (h, t))
    })
    .await?;
    let (h, t) = match checked {
        Ok((Some(h), t)) => (h, t),
        Ok((None, _)) => return whole(couch, req, body, l).await,
        Err(e) => {
            crate::body::drain(body).await;
            return Err(e);
        }
    };
    let hot = crate::node::hot(couch);
    let mut reader = Reader::new(couch, body, hot.request_limit.unwrap_or(u64::MAX), l.anonymous);
    let r = match t.kind {
        Kind::Att(name) => attachment(couch, req, &mut reader, &h, &t.id, &name, hot.max_attachment).await,
        Kind::Related(boundary) => {
            let mut in_memory = l.max;
            in_memory = in_memory.min(hot.request_limit.unwrap_or(u64::MAX));
            related(
                couch,
                req,
                &mut reader,
                &h,
                &t.id,
                &boundary,
                hot.max_attachment,
                in_memory,
            )
            .await
        }
    };
    reader.end(r).await
}

async fn whole(couch: &Couch, req: &mut Req, body: Body, l: Limits) -> Result<Held, ApiError> {
    let (bytes, held) = crate::body::read(couch, body, l).await?;
    req.body = bytes;
    Ok(held)
}

/// Before anything is read: the database, whether this user may write in it, and (for an
/// attachment) the revision. `None` when its body is to be read whole.
fn admit(couch: &Couch, req: &Req, t: &Target) -> Result<Option<Arc<DbHandle>>, ApiError> {
    let h = couch.get_db(&t.db)?;
    if h.db.has_remote() || couch.is_users_db(h.db.name()) || crate::snapshot::is_companion(h.db.name()) {
        return Ok(None);
    }
    crate::access::check_write(couch, &h, req)?;
    fairdb_db::validate_doc_id(&t.id)?;
    crate::partition::check_id(&h, &t.id)?;
    if let Kind::Att(_) = t.kind {
        crate::api::att_doc(&h, &t.id, req)?;
    }
    Ok(Some(h))
}

fn too_large(name: &str) -> ApiError {
    ApiError::new(413, "attachment_too_large", name)
}

/// `[couchdb] max_attachment_size`, of attachments that came in memory.
pub(crate) fn check_sizes(couch: &Couch, docs: &[Doc]) -> Result<(), ApiError> {
    let max = crate::node::hot(couch).max_attachment;
    for a in docs.iter().flat_map(|d| &d.atts) {
        if matches!(&a.data, AttData::Inline(b) if b.len() as u64 > max) {
            return Err(too_large(&a.name));
        }
    }
    Ok(())
}

/// An attachment on its way to the store: one piece coming while the one before is stored.
struct Incoming {
    piece: Vec<u8>,
    /// The upload, or its work on the last piece.
    state: Option<State>,
    came: u64,
    max: u64,
    name: String,
}

enum State {
    Ready(Box<Upload>),
    Busy(tokio::task::JoinHandle<Result<Box<Upload>, fairdb_db::Error>>),
}

impl Incoming {
    fn new(couch: &Couch, h: &DbHandle, id: &str, name: &str, ct: &str, gzip: bool, max: u64) -> Incoming {
        let dbs: Vec<Arc<Database>> = {
            let copies = h.db.shard(id).copies().iter();
            copies.filter_map(|c| c.local_arc().cloned()).collect()
        };
        let comp = crate::access::att_compression(couch);
        Incoming {
            piece: Vec::new(),
            state: Some(State::Ready(Box::new(Upload::new(dbs, name, ct, gzip, &comp)))),
            came: 0,
            max,
            name: name.to_string(),
        }
    }

    async fn ready(&mut self) -> Result<Box<Upload>, ApiError> {
        match self.state.take() {
            Some(State::Ready(u)) => Ok(u),
            Some(State::Busy(j)) => Ok(j
                .await
                .map_err(|e| ApiError::new(500, "internal_server_error", e.to_string()))??),
            None => Err(ApiError::new(
                500,
                "internal_server_error",
                "an upload that failed goes on",
            )),
        }
    }

    async fn write(&mut self, b: &[u8]) -> Result<(), ApiError> {
        self.came += b.len() as u64;
        if self.came > self.max {
            return Err(too_large(&self.name));
        }
        self.piece.extend_from_slice(b);
        if self.piece.len() >= PIECE {
            self.store().await?;
        }
        Ok(())
    }

    async fn store(&mut self) -> Result<(), ApiError> {
        let mut up = self.ready().await?;
        let piece = std::mem::take(&mut self.piece);
        self.state = Some(State::Busy(tokio::task::spawn_blocking(move || {
            up.write(&piece)?;
            Ok(up)
        })));
        Ok(())
    }

    async fn finish(mut self) -> Result<Uploaded, ApiError> {
        self.store().await?;
        let up = self.ready().await?;
        Ok(blocking(move || up.finish()).await??)
    }
}

async fn attachment(
    couch: &Couch,
    req: &mut Req,
    reader: &mut Reader,
    h: &DbHandle,
    id: &str,
    name: &str,
    max: u64,
) -> Result<(), ApiError> {
    if reader.said() > max {
        return Err(too_large(name));
    }
    // a body that did not say how long it is may be small
    let mut first: Vec<u8> = Vec::new();
    while first.len() <= SMALL {
        match reader.next().await? {
            Some(b) => first.extend_from_slice(&b),
            None => {
                req.body = first.into();
                return Ok(());
            }
        }
    }
    reader.hold(MEMORY)?;
    let (ct, gzip) = crate::api::att_type(req);
    let mut up = Incoming::new(couch, h, id, name, &ct, gzip, max);
    up.write(&first).await?;
    drop(first);
    while let Some(b) = reader.next().await? {
        up.write(&b).await?;
    }
    let up = up.finish().await?;
    req.streamed = Some(Arc::new(Streamed {
        att: Some(up.att()),
        doc: None,
        uploads: vec![up],
    }));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn related(
    couch: &Couch,
    req: &mut Req,
    reader: &mut Reader,
    h: &DbHandle,
    id: &str,
    boundary: &str,
    max: u64,
    in_memory: u64,
) -> Result<(), ApiError> {
    let new_edits = req.flag_or("new_edits", true)?;
    let mut parts = Parts::new(reader, boundary);
    parts.begin().await?;
    // the document
    let Some(_) = parts.headers().await? else {
        return Err(ApiError::bad_request("an empty multipart body"));
    };
    let mut json = Vec::new();
    while let Some(b) = parts.data().await? {
        json.extend_from_slice(&b);
        if json.len() as u64 > in_memory {
            return Err(ApiError::new(413, "too_large", "the request entity is too large"));
        }
        parts.reader.hold(MEMORY + json.len() as u64)?;
    }
    let (mut doc, json_len) = crate::api::related_doc_of(&json)?;
    let mut kept = json.len() as u64;
    drop(json);
    if new_edits {
        let rev = match crate::api::explicit_rev(req)? {
            Some(r) => Some(r),
            None => doc.rev(),
        };
        crate::api::check_current(h, id, rev.as_ref())?;
    }
    let mut order = crate::api::Follows::of(&doc);
    let mut uploads = Vec::new();
    while let Some(headers) = parts.headers().await? {
        let i = order.next(&doc, multipart::filename(&headers).as_deref())?;
        let a = doc.atts[i].clone();
        // small ones are kept, up to a few megabytes of them
        let keep = if kept < PIECE as u64 { SMALL } else { 0 };
        let mut first: Vec<u8> = Vec::new();
        let mut up: Option<Incoming> = None;
        while let Some(b) = parts.data().await? {
            if let Some(up) = &mut up {
                up.write(&b).await?;
                continue;
            }
            first.extend_from_slice(&b);
            if first.len() > keep {
                let mut u = Incoming::new(couch, h, id, &a.name, &a.content_type, a.gzip, max);
                u.write(&first).await?;
                first = Vec::new();
                up = Some(u);
            }
        }
        let a = &mut doc.atts[i];
        match up {
            None => {
                kept += first.len() as u64;
                parts.reader.hold(MEMORY + kept)?;
                a.data = AttData::Inline(first);
            }
            Some(up) => {
                let up = up.finish().await?;
                let stored = up.att();
                // as for data given whole: a replicated revision keeps its source's digest
                // and position, an edit gets its own
                let digest = a.digest.filter(|_| a.gzip || !new_edits).or(stored.digest);
                let revpos = if new_edits { None } else { a.revpos };
                *a = Att {
                    revpos,
                    digest,
                    ..stored
                };
                uploads.push(up);
            }
        }
    }
    parts.epilogue().await?;
    req.streamed = Some(Arc::new(Streamed {
        att: None,
        doc: Some((doc, json_len)),
        uploads,
    }));
    Ok(())
}

/// The parts of a multipart body as they come ([`multipart::parse`] of one that is there).
struct Parts<'a> {
    reader: &'a mut Reader,
    /// What came and is not taken yet.
    buf: Vec<u8>,
    /// `\r\n--boundary`: what ends a part.
    delim: Vec<u8>,
}

impl<'a> Parts<'a> {
    fn new(reader: &'a mut Reader, boundary: &str) -> Parts<'a> {
        Parts {
            reader,
            buf: Vec::new(),
            delim: format!("\r\n--{boundary}").into_bytes(),
        }
    }

    /// More of the body; an error when there is none.
    async fn more(&mut self, what: &str) -> Result<(), ApiError> {
        match self.reader.next().await? {
            Some(b) => {
                self.buf.extend_from_slice(&b);
                Ok(())
            }
            None => Err(multipart::bad(what)),
        }
    }

    /// Up to the first boundary, and past it.
    async fn begin(&mut self) -> Result<(), ApiError> {
        loop {
            let first = &self.delim[2..];
            if let Some(i) = memchr::memmem::find(&self.buf, first) {
                self.buf.drain(..i + first.len());
                return Ok(());
            }
            let keep = self.buf.len().min(first.len() - 1);
            self.buf.drain(..self.buf.len() - keep);
            self.more("no boundary").await?;
        }
    }

    async fn line(&mut self, what: &str) -> Result<Vec<u8>, ApiError> {
        loop {
            if let Some(i) = memchr::memmem::find(&self.buf, b"\r\n") {
                let line = self.buf[..i].to_vec();
                self.buf.drain(..i + 2);
                return Ok(line);
            }
            if self.buf.len() > MAX_HEADERS {
                return Err(multipart::bad("headers too long"));
            }
            self.more(what).await?;
        }
    }

    /// After a boundary: the next part's headers, `None` after the last part.
    async fn headers(&mut self) -> Result<Option<Vec<(String, String)>>, ApiError> {
        while self.buf.len() < 2 {
            self.more("unterminated boundary line").await?;
        }
        if self.buf.starts_with(b"--") {
            return Ok(None);
        }
        self.line("unterminated boundary line").await?;
        let mut out = Vec::new();
        let mut size = 0;
        loop {
            let line = self.line("unterminated headers").await?;
            if line.is_empty() {
                return Ok(Some(out));
            }
            size += line.len();
            if size > MAX_HEADERS {
                return Err(multipart::bad("headers too long"));
            }
            out.push(multipart::header_of(&line)?);
        }
    }

    /// The next of the part's data, `None` at its end (its boundary taken).
    async fn data(&mut self) -> Result<Option<Bytes>, ApiError> {
        loop {
            match memchr::memmem::find(&self.buf, &self.delim) {
                Some(0) => {
                    self.buf.drain(..self.delim.len());
                    return Ok(None);
                }
                Some(i) => return Ok(Some(self.buf.drain(..i).collect::<Vec<u8>>().into())),
                None => {}
            }
            // the last bytes may begin a boundary
            if self.buf.len() >= self.delim.len() {
                let n = self.buf.len() - (self.delim.len() - 1);
                return Ok(Some(self.buf.drain(..n).collect::<Vec<u8>>().into()));
            }
            self.more("no closing boundary").await?;
        }
    }

    /// What follows the last part is read and let be.
    async fn epilogue(&mut self) -> Result<(), ApiError> {
        while self.reader.next().await?.is_some() {}
        Ok(())
    }
}
