# Security

## Reporting a vulnerability

Please report security problems privately, through GitHub's
[private vulnerability reporting](https://github.com/NeuroJSON/fairdb/security/advisories/new)
("Security" tab, "Report a vulnerability"), not in a public issue. Include what you found,
how to reproduce it (requests, configuration, version: `fairdb --version`), and what it
lets an attacker do. You will get an answer as soon as the maintainers can look at it; a
fix is released, and the report published with credit to you (unless you prefer
otherwise), once users can upgrade.

## Supported versions

| version | security fixes |
|---|---|
| 0.1.x | yes |

## Running FairDB safely

- **Make a server admin.** Without one, every request is an admin's. The server then
  listens only on loopback addresses unless `--admin-party` is given; anyone with an account
  on the machine can still reach it. Make the first admin in Fauxton (`/_utils/`, Setup) or
  with `--admin`.
- **Use HTTPS** when the server is reachable from other machines: FairDB's own (`[ssl]`,
  `--ssl-cert`), with `redirect_http` so that no one logs in over plain HTTP, or a reverse
  proxy. See the README's [HTTPS](README.md#https).
- **Failed logins lock out**, as in CouchDB (`[chttpd_auth_lockout]`): after `threshold`
  (5) wrong passwords for a name from one address, through Basic credentials or
  `POST /_session`, that name is refused from that address for `max_lifetime` (5 minutes).
  `ip_threshold` (FairDB's own, off by default) also locks out an address after that many
  failures over all names. Behind a reverse proxy, the client address comes from
  `X-Forwarded-For`, which FairDB believes only from `[chttpd] trusted_proxies` (by default
  loopback and private addresses, as CouchDB's web server does): list your proxies there,
  or set `none` when FairDB faces the internet directly from a private network.
- **Connections are limited**: `{max, N}` in `[chttpd] server_options` (by default what the
  open-file limit allows), and `[chttpd] max_connections_per_ip` for one address (off by
  default; not behind a proxy, whose address every connection has). Idle connections close
  after `[chttpd] header_timeout`.
- **Request bodies are limited** in size (`[chttpd] max_http_request_size`), in what they
  hold in memory together (`max_request_memory`) and in how long they may stall
  (`body_timeout`), and are read only after the credentials are checked. Large attachments
  are limited by `[couchdb] max_attachment_size` (1 GiB), and stored as they come, once the
  client's right to write the document is checked.
- **The page cache is limited** for all open files together (`[fairdb] cache_size`), plus at
  most 1 MiB for each file past that. The files open are limited too (`[couchdb]
  max_dbs_open`), and idle databases closed (`[fairdb] close_idle_after`).
- **Set `_security` on each database.** New databases are readable by admins only
  (`[couchdb] default_security = admin_only`), as in CouchDB 3.
- **Keep the data directory private.** It holds the database files, `local.ini` (admins'
  password hashes) and `.secret` (which signs session cookies); the server writes the last
  two readable by their owner only.
- **Make backups, and keep them private too** (`[backup] dir`, README's
  [Backups](README.md#backups)): a full one holds the same secrets. Its files are readable by
  the server's account only; keep them so where you copy them. Where backups go can be set in
  the ini file only, so an admin's password does not let anyone choose where files are written.
- **Keep an audit trail**: `[log] audit_file` records logins (refused ones too), and who
  changed users, settings, `_security` and design documents, or made and deleted databases
  (README's [Logs and the audit trail](README.md#logs-and-the-audit-trail)). An admin cannot
  turn it off over HTTP; send the log to another machine (`writer = syslog`) to keep it from
  someone who took over this one.
- **Change hooks** send documents to the URLs design documents name: limit them with
  `[hooks] allowed_hosts`, or turn them off (`[hooks] enabled = false`). Hosts at private
  addresses are refused unless named there (or `[hooks] allow_private = true`). Through an
  `HTTP_PROXY`, the proxy looks the names up, and has to keep them off its own network.
