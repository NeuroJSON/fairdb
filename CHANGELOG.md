# Changelog

All notable changes to FairDB. Versions follow [Semantic Versioning](https://semver.org);
see the README's [Upgrades](README.md#upgrades) for what a version promises about files.

## [Unreleased]

### Security

- Request bodies are read after the client's credentials are checked. Before, anyone could
  have the server hold a body in memory: of any size through `/_cluster/rpc/` (whose
  signature was checked only once the body was read, in no cluster too), and up to
  `max_http_request_size` elsewhere. Cluster calls now carry a signed length, checked first:
  **the nodes of a cluster have to be upgraded together**.
- `[chttpd] max_request_memory`: a budget for all request bodies in memory (by default a
  quarter of the process's memory, at most 2 GiB; a quarter of that for clients without
  credentials), past
  which a request is a 503. `[chttpd] body_timeout` (60 seconds): a body that stops coming
  is a 408; it used to hold its connection for ever.
- Change hooks no longer send to private addresses (this machine, the local network, cloud
  metadata services), by address, name or redirect, unless the host is named in `[hooks]
  allowed_hosts` or `[hooks] allow_private = true` is set. **A hook to a local service needs
  one of the two.**
- A setting saved through `/_node/_local/_config` with a line break in its name or value is a
  400. An admin could write other sections into `local.ini` with one, those that may not be
  changed over HTTP included.

### Fixed

- Inline attachments no longer count for `max_document_size`, as in CouchDB: a document with
  8 MB of them was refused as `document_too_large`.
- Documents with large attachments replicate: those with more than 4 MB are sent in pieces,
  as they are stored, where before everything went inside JSON requests, which failed above
  about 190 MB and took several times the size in memory. A 300 MB attachment replicates in
  0.9 s with a peak of 170 MB.
- Two jobs splitting ranges of the same database could overwrite each other's change of the
  shard map. A write that reached a database of one file as its split ended could be left
  out when the server stopped just then. The two halves of a split did not have the
  database's `_revs_limit` and `_purged_infos_limit`. A removed job no longer keeps backups from
  starting.
- A compaction whose last step met a read under way (a status poll was enough) left the
  file as large as it was until the next one. It now tries again for two seconds.
- `sizes.active` of a database could read 0 for a moment while it was compacted, and too low
  for long when the server was killed at that moment.
- A search index whose update was cut short by a kill or a crash could refuse every later
  update (`FileAlreadyExists`), and with it every search, until it was deleted.
- The memory a process may use, which several limits follow, is read from its own cgroup and
  those above it: a systemd service's `MemoryMax=` was missed, and the machine's memory
  taken instead.
- Login lockouts count per client address, name and salt, as CouchDB's do: a wrong
  password sent from anywhere no longer locks the real user out everywhere. Failed
  `POST /_session` logins count too (only Basic credentials did), `mode = warn` logs, and a
  flood of names no longer resets every count (the oldest entries not locked out go first,
  up to `max_objects`).
- A JData array declaring a size its payload cannot hold (8 TiB of doubles over 16 bytes of
  zlib, or an `_ArraySize_` past 2^64) is refused with a 400; reading it through `_region`
  used to end the server. Decompression is checked against each codec's largest expansion
  before anything is allocated, and every size a document declares is allocated fallibly
  (jdai-rs 0.2.0's fixes, ported).
- An N-D array with a zero extent and huge other dimensions (`[2^40, 0]`, 30 bytes of BJData)
  is written in JSON as `null` instead of 2^40 empty lists, which used to end the server.
- `_region?r=` with an index of 2^64-1 is a 400.

### Added

- Bulk writes are about 1.5 times as fast for new documents (1,000 at a time: 108,000 to
  162,000 a second) and 1.4 times for updates: documents are encoded and their revision ids
  made on several threads before the write lock is taken, without copies, and the revision
  replaced is read only for a `validate_doc_update` function.
- `/{db}/_auto_purge` and `[couch_auto_purge_plugin]`: deleted documents are purged once
  older than a time to live, for a database or for all; off by default, as in CouchDB.
- A request for several ranges of an attachment is answered with them
  (`multipart/byteranges`), up to 9, as CouchDB does.
- Jobs that split shards (`/_reshard`) go on after a restart of the server, and are tried
  again when a node does not answer (`[reshard] max_retries`, `retry_interval_sec`).
- The shards of a database (`q` over 1) are written and asked at once: on 8 shards, bulk
  writes are about 3 times as fast with many clients, and an index is built 2 to 4 times as
  fast. Reads help each other only while processors are idle. In a cluster, the copies of a
  shard are written at once too.
- An audit trail: logins and those refused, and who changed users, settings, `_security`,
  design documents and replications, or made, deleted, purged, backed up and restored
  databases, in the log and in `[log] audit_file` (JSON lines).
- The log is CouchDB's: levels, `writer` (`stderr`, `file`, `journald`, `syslog`), request
  ids, and `format = json`. `[log] level` changes at once through `_config`; it used to need a
  restart. The other `[log]` settings cannot be changed over HTTP. **Lines on stderr now begin
  with level, time, node and request id.**
- Attachments are stored as they come, sent alone or in a `multipart/related` document: an
  upload holds a few megabytes in memory (a 1 GiB one took 4 GB), other writers do not wait for
  it, and it is not limited by the 256 MB of requests kept in memory. In a cluster every copy
  gets the data as it comes, and internal replication and shard splits copy large
  attachments a few megabytes at a time.
- `[couchdb] max_attachment_size` (1 GiB, or `infinity`), as CouchDB's; `[chttpd]
  max_http_request_size`, when set, still limits every request.
- Attachments are sent in pieces: a download holds a megabyte or two in memory, where it held
  the whole attachment, and a `HEAD` reads no data. A download goes on when its revision is
  replaced and the database compacted meanwhile.
- Backups of the running server: `POST /_backup` copies all databases or some, each as of
  one instant, into `[backup] dir`, with checksums; `POST /_restore` makes a database of
  one in a backup, and `fairdb restore BACKUP --data NEWDIR` a whole server (`--check` only
  checks). See the README's [Backups](README.md#backups).
- Databases that nothing uses are closed, with their indexes: after `[fairdb]
  close_idle_after` seconds (300), and sooner past `[couchdb] max_dbs_open` files (500).
  A database once opened used to stay open, with its memory, until the server stopped.
- `[fairdb] cache_size`: one budget for the page caches of all open database and view index
  files (by default an eighth of the process's memory, at most 1 GiB); each could take 1 GiB
  before. `cache_size_per_file` (64 MiB) is the most one file gets. `_stats` and
  `_prometheus` show the budget and what is given out.
- On-disk format versions: each database file records its layout (`fairdb_format` in
  `GET /{db}`), the data directory its own (`FAIRDB_FORMAT`), and search indexes theirs.
  A file or directory written by a newer release is refused with a clear message instead
  of being misread; older ones are upgraded in place on open.
- A limit on connections at once: `[chttpd] server_options` `{max, N}` as CouchDB reads it
  (unset: what the open-file limit leaves after a reserve, up to 65536; the soft limit is
  raised toward the hard one at start), and `[chttpd] max_connections_per_ip` (off by
  default; loopback never limited). At the limit new clients wait in the kernel's queue.
  HTTP/2 connections idle for `header_timeout` are closed too (HTTP/1 ones already were),
  and a connection with an answer still streaming is never closed as idle.
- `[chttpd_auth_lockout] ip_threshold` (off by default): an address is locked out after
  that many failed logins over all names. `[chttpd] trusted_proxies`: whose
  `X-Forwarded-For` names the client (by default loopback and private addresses, as
  mochiweb trusts).
- CouchDB's newer and smaller endpoints: `GET|POST /{db}/_index_info` as CouchDB `main`
  has it (paged like `_design_docs`, `total_rows`, `bookmark`, `keys`, `type` in the body,
  `[chttpd] max_ddoc_number_for_index_info_req`); `GET|PUT /{db}/_purged_infos_limit`
  (compaction drops older purge requests; indexes behind them build again);
  `GET|DELETE /{db}/_time_seq` and `_changes?since=2026-01-09T19:00:00Z`;
  `POST /_reload_query_servers`.
- Partitioned databases, as CouchDB 3's: `PUT /{db}?partitioned=true`, ids of the form
  `partition:rest`, a partition per shard, `/{db}/_partition/{p}` (counts and sizes),
  and `_all_docs`, views, `_find`/`_explain` and `_search`/`_nouveau` limited to a
  partition, with partitioned design documents and Mango indexes,
  `partition_query_limit` and `max_partition_size`. Beyond CouchDB:
  `/{db}/_partition/{p}/_tree/...`, folders within a partition.
- HTTPS, from CouchDB's `[ssl]` settings (`enable`, `port` 6984, `cert_file`, `key_file`,
  client certificates through `cacert_file`, `verify_ssl_certificates` and
  `fail_if_no_peer_cert`, `tls_versions`), or `--ssl-cert`, `--ssl-key` and `--ssl-port`.
  TLS is built in (rustls), so no OpenSSL is needed. HTTP/2 over TLS. Beyond CouchDB: a renewed
  certificate is read without a restart (`reload_interval`), and `redirect_http`
  (`--ssl-redirect`) sends plain HTTP from other machines to HTTPS.
- Session cookies are `Secure` over HTTPS, FairDB's own or a proxy's (`X-Forwarded-Proto`).
- BJData structure-of-arrays containers (`[${...}#n` and `{${...}#n`, as jsonlab, jdai and
  led write records) are read, as a list of records, ported from jdai-rs 0.2.0's reader.
- `_ArrayType_: "byte"` (jdai's name for byte arrays) is read.

## [0.1.0] - 2026-12-13

The first release: one server, written in Rust, that answers CouchDB 3's HTTP API and
replication protocol, and stores documents as BJData.

### FairBird, the desktop client

- A native program (Lazarus: GTK 2 on Linux, Cocoa on macOS, Win32 on Windows) to connect
  to FairDB and CouchDB servers, browse and edit databases, documents, revisions, conflicts
  and attachments, view N-D arrays a slice at a time (`_region` on FairDB), query (Mango
  with Explain and indexes, views, search, aggregation), and manage access, changes,
  usage, replication, users and configuration; it runs a FairDB server on the user's own
  computer too. An activity pane copies every request as a curl command.
- Shipped in the macOS `.pkg` and the Windows installer, and as Linux `.deb`, `.rpm` and
  `.tar.gz` of its own; its CI builds and self-tests it on all three systems against a real
  server.

### CouchDB compatibility

- Documents and revisions, attachments, `_changes` (normal, longpoll, continuous,
  eventsource), views (JavaScript map/reduce, built-in reduces), Mango (`_find`, `_index`,
  `_explain`), users, `_security`, validation, show/list/update functions, the replicator and
  its scheduler, `_search` and `_nouveau` (tantivy in the server, no Java service), and
  clustering (shards, copies on several nodes, shard moves and splits).
- CouchDB's Elixir integration suite passes in full (572 of 572) on one shard, four, and a
  node of a cluster; PouchDB's suites pass as they pass against CouchDB; CouchDB 3.5 and
  FairDB replicate with each other both ways; Fauxton runs on it unchanged.
- Not implemented: partitioned databases, rewrite functions, `_temp_view`, Erlang and
  CoffeeScript query servers (see the README's
  [Compatibility](README.md#compatibility-with-couchdb)).

### Beyond CouchDB

- BJData in and out (`application/bjdata`), N-D arrays stored in tiles and read or written
  by region (`_region`), single members read without decoding the rest (`_jpath`).
- MongoDB's aggregation pipeline (`_aggregate`) with Atlas-style `$search`, search over view
  rows, `_find` on views and across databases, document times, folders (`_tree`), original
  files and bundles, snapshots with content-hash identifiers, usage counts, change hooks,
  access levels.
- Automatic compaction after CouchDB's smoosh; values compressed at rest, large ones in an
  append-only value log.

### Operations

- Packages: `.deb`, `.rpm` and `.tar.gz` for Linux (x86_64, aarch64; a systemd service),
  a `.pkg` for macOS (universal; a launchd service), an installer and a `.zip` for Windows.
  Fauxton is included in each.
- Without a server admin the server listens on loopback addresses only (`--admin-party`
  to override); request headers and idle connections time out (`[chttpd] header_timeout`);
  `/_node/_local/_config` changes are saved in `<data dir>/local.ini`; SIGTERM stops the
  server cleanly.
- A database whose disk fails (full, a failed sync) answers errors meanwhile and opens its
  files again by itself once it works, without a restart; so do its indexes and the usage
  counts.
- Tested beyond the suites: fuzzing (corpus replayed by `cargo test`), a crash test that
  kills the server under writes and checks every acknowledged write afterwards (at length
  every night), and fault tests that make the disk fail.

[0.1.0]: https://github.com/NeuroJSON/fairdb/releases/tag/v0.1.0
