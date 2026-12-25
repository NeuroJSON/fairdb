# Changelog

All notable changes to FairDB. Versions follow [Semantic Versioning](https://semver.org);
see the README's [Upgrades](README.md#upgrades) for what a version promises about files.

## [0.1.0] - not released yet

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

- Documents and revisions, attachments (several ranges in one request too), `_changes`
  (normal, longpoll, continuous, eventsource), views (JavaScript map/reduce, built-in
  reduces), Mango (`_find`, `_index`, `_explain`), users, `_security`, validation,
  show/list/update functions, `_search` and `_nouveau` (tantivy in the server, no Java
  service).
- The replicator and its scheduler. Large attachments replicate in pieces, as they are stored.
- Partitioned databases: `PUT /{db}?partitioned=true`, `/{db}/_partition/{p}` and its
  `_all_docs`, views, `_find` and searches, partitioned design documents and indexes,
  `partition_query_limit` and `max_partition_size`.
- Clustering: shards, copies on several nodes, shard moves, and splits (`/_reshard`), whose
  jobs go on after a restart. The shards of a database are written and asked at once.
- Automatic purges of deleted documents (`/{db}/_auto_purge`, `[couch_auto_purge_plugin]`),
  off by default; `_index_info`, `_purged_infos_limit`, `_time_seq` and `_changes?since=` a
  time, as in CouchDB's `main`.
- CouchDB's Elixir integration suite passes in full (702 of 702) on one shard, four, and a
  node of a cluster, as do its search (97) and Nouveau (37) tests; PouchDB's suites pass as
  they pass against CouchDB; CouchDB 3.5 and FairDB replicate with each other both ways;
  Fauxton runs on it unchanged.
- Not implemented: rewrite functions, `_temp_view`, Erlang and CoffeeScript query servers (see
  the README's [Compatibility](README.md#compatibility-with-couchdb)).

### Beyond CouchDB

- BJData in and out (`application/bjdata`), N-D arrays stored in tiles and read or written
  by region (`_region`), single members read without decoding the rest (`_jpath`).
- MongoDB's aggregation pipeline (`_aggregate`) with Atlas-style `$search`, search over view
  rows, `_find` on views and across databases, document times, folders (`_tree`, within a
  partition too), original files and bundles, snapshots with content-hash identifiers, usage
  counts, change hooks, access levels.
- Automatic compaction after CouchDB's smoosh; values compressed at rest, large ones in an
  append-only value log.

### Security

- Without a server admin the server listens on loopback addresses only (`--admin-party` to
  override).
- HTTPS from CouchDB's `[ssl]` settings or `--ssl-cert` and `--ssl-key`, client certificates and
  HTTP/2 included; TLS is built in (rustls). A renewed certificate is read without a restart,
  and `redirect_http` sends plain HTTP from other machines to HTTPS. Session cookies are
  `Secure` over HTTPS, a proxy's too.
- Login lockouts, as CouchDB's, and for an address over all names (`ip_threshold`);
  `[chttpd] trusted_proxies` says whose `X-Forwarded-For` counts.
- Request bodies are read after the client's credentials are checked, within a budget for
  all of them (`[chttpd] max_request_memory`), and only while they keep coming
  (`body_timeout`). Request headers and idle connections time out (`header_timeout`), and
  connections are limited (`server_options` `{max, N}`, `max_connections_per_ip`).
- Change hooks do not send to private addresses unless `[hooks] allowed_hosts` or
  `allow_private` says so.
- An audit trail of logins, and of who changed users, settings, access and databases, in the
  log and in `[log] audit_file`.

### Operations

- Packages: `.deb`, `.rpm` and `.tar.gz` for Linux (x86_64, aarch64; a systemd service),
  a `.pkg` for macOS (universal; a launchd service), an installer and a `.zip` for Windows,
  and a Dockerfile. Fauxton is included in each.
- Backups of the running server (`POST /_backup`), each database as of one instant and with
  checksums; `POST /_restore` brings a database back, `fairdb restore` a whole server.
- Attachments are stored and sent in pieces: an upload or a download of any size holds a few
  megabytes in memory for its data, and other writers do not wait for it. `[couchdb]
  max_attachment_size` is 1 GiB, as CouchDB's.
- Memory has budgets: `[fairdb] cache_size` for the page caches of all open files (an eighth of
  the process's memory, at most 1 GiB), and databases that nothing uses are closed
  (`close_idle_after`, `[couchdb] max_dbs_open`).
- CouchDB's log: levels, writers (`stderr`, `file`, `journald`, `syslog`), request ids, and
  `format = json`.
- `/_node/_local/_config` changes are saved in `<data dir>/local.ini`; SIGTERM stops the
  server cleanly.
- Every file records the version of its layout: later releases open this one's files, and a
  file of a newer release is refused rather than misread. A data directory of each release is
  kept, and `cargo test` opens them all.
- A database whose disk fails (full, a failed sync) answers errors meanwhile and opens its
  files again by itself once it works, without a restart; so do its indexes and the usage
  counts.
- Tested beyond the suites: fuzzing (corpus replayed by `cargo test`), a crash test that
  kills the server under writes and checks every acknowledged write afterwards (at length
  every night), and fault tests that make the disk fail.

### For those who ran a build from before this release

- The nodes of a cluster have to be upgraded together: the calls between them changed.
- A change hook to a service on this machine or the local network needs `[hooks]
  allowed_hosts` or `allow_private = true`.
- Lines of the log on stderr begin with level, time, node and request id, and `[log]`
  settings but `level` cannot be changed over HTTP.

[0.1.0]: https://github.com/NeuroJSON/fairdb/releases/tag/v0.1.0
