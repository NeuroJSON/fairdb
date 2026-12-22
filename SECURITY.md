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
- **Set `_security` on each database.** New databases are readable by admins only
  (`[couchdb] default_security = admin_only`), as in CouchDB 3.
- **Keep the data directory private.** It holds the database files, `local.ini` (admins'
  password hashes) and `.secret` (which signs session cookies); the server writes the last
  two readable by their owner only.
- **Change hooks** send documents to the URLs design documents name: limit them with
  `[hooks] allowed_hosts`, or turn them off (`[hooks] enabled = false`).
