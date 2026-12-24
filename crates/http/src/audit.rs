//! The audit trail: logins (and those refused), and who changed users, settings, databases'
//! security, code (design documents) and replications, made, deleted, purged, backed up or
//! restored databases, or was refused it.
//!
//! Each is an entry of the server's log (`notice`; `warning` when refused), and a JSON line
//! of `[log] audit_file` when it is set. What was changed is named, never shown: no
//! passwords, settings' values or credentials in addresses.
//!
//! Requests that carry their credentials with them (Basic, a proxy's, a token) log in each
//! time: only those refused are told. Reads, and changes of ordinary documents, are what the
//! request log is for (`[log] level = info`).

use axum::http::Method;
use fairdb_db::Doc;
use fairdb_jvalue::JValue;
use fairdb_log::{Entry, Field, Level};

use crate::couch::Couch;
use crate::util::Req;

/// Who does something: the user, their address, and the request's id.
pub(crate) struct Who {
    user: Option<String>,
    from: String,
    request: Option<String>,
}

impl Who {
    pub fn of(couch: &Couch, req: &Req) -> Who {
        let from = crate::lockout::client_ip(couch, req);
        Who {
            user: req.user.name.clone().filter(|n| !n.is_empty()),
            from: from.map(|a| a.to_string()).unwrap_or_default(),
            request: req.header("x-couch-request-id").map(String::from),
        }
    }

    /// Records what was done (`status` under 400) or refused. `more`: other fields.
    pub fn did(&self, event: &str, target: &str, status: u16, more: &[(&str, Field<'_>)]) {
        let ok = status < 400;
        let user = self.user.as_deref();
        let mut message = format!("audit: {event}");
        let mut add = |k: &str, v: &str| {
            if !v.is_empty() {
                message.push(' ');
                message.push_str(k);
                message.push_str(v);
            }
        };
        add("", target);
        add("by ", user.unwrap_or("(nobody)"));
        add("from ", &self.from);
        add(if ok { "done " } else { "refused " }, &status.to_string());
        let mut fields: Vec<(&str, Field<'_>)> = vec![("kind", "audit".into()), ("event", event.into())];
        if !target.is_empty() {
            fields.push(("target", target.into()));
        }
        if let Some(u) = user {
            fields.push(("user", u.into()));
        }
        if !self.from.is_empty() {
            fields.push(("from", (&self.from).into()));
        }
        fields.push(("ok", ok.into()));
        fields.push(("status", u64::from(status).into()));
        fields.extend_from_slice(more);
        fairdb_log::audit(&Entry {
            level: if ok { Level::Notice } else { Level::Warning },
            request: self.request.as_deref(),
            message: &message,
            fields: &fields,
        });
    }
}

/// A login as `name`: with a session, or refused.
pub(crate) fn login(couch: &Couch, req: &Req, name: &str, status: u16) {
    Who::of(couch, req).did("login", name, status, &[]);
}

/// A request that changes the server or a database as such, to be recorded once answered:
/// its event and what it is about.
pub(crate) struct Action {
    who: Who,
    event: &'static str,
    target: String,
}

impl Action {
    pub fn of(couch: &Couch, req: &Req) -> Option<Action> {
        if matches!(req.method, Method::GET | Method::HEAD | Method::OPTIONS) {
            return None;
        }
        let path: Vec<&str> = req.path.iter().map(String::as_str).collect();
        let put = req.method == Method::PUT;
        let delete = req.method == Method::DELETE;
        let (event, target) = match path.as_slice() {
            ["_session"] if delete => ("logout", String::new()),
            ["_node", _, "_config", section, key] if put || delete => (
                if put { "config_set" } else { "config_delete" },
                format!("{section}/{key}"),
            ),
            ["_node", _, "_restart"] => ("restart", String::new()),
            ["_cluster_setup"] => ("cluster_setup", named(req, &["action"])),
            ["_backup", ..] => ("backup", path[1..].join("/")),
            ["_restore"] => ("restore", named(req, &["backup", "database"])),
            ["_reshard", rest @ ..] => ("reshard", rest.join("/")),
            // (its body has addresses, with credentials maybe)
            ["_replicate"] => ("replicate", String::new()),
            [db] if !db.starts_with('_') || couch.is_users_db(db) || crate::replicate::is_replicator_db(db) => {
                match (put, delete) {
                    (true, _) => ("db_create", db.to_string()),
                    (_, true) => ("db_delete", db.to_string()),
                    _ => return None,
                }
            }
            [db, "_security"] if put => ("security_set", db.to_string()),
            [db, "_purge"] => ("purge", db.to_string()),
            [db, "_revs_limit" | "_purged_infos_limit" | "_auto_purge"] if put => {
                ("db_setting", format!("{db}/{}", path[1]))
            }
            _ => return None,
        };
        Some(Action {
            who: Who::of(couch, req),
            event,
            target,
        })
    }

    pub fn done(self, status: u16) {
        self.who.did(self.event, &self.target, status, &[]);
    }
}

/// Members of a request's body that say what it is about.
fn named(req: &Req, keys: &[&str]) -> String {
    let body = req.json_object().unwrap_or_default();
    let values = keys.iter().filter_map(|k| body.get(*k).and_then(JValue::as_str));
    values.collect::<Vec<_>>().join("/")
}

/// Documents that are more than data, about to be written: users, replications and design
/// documents.
pub(crate) struct Docs(Vec<Option<Change>>);

struct Change {
    event: &'static str,
    target: String,
    roles: Option<String>,
    password: bool,
}

impl Docs {
    /// `None` when there is none among them.
    pub fn of(couch: &Couch, db: &str, docs: &[Doc]) -> Option<Docs> {
        let users = couch.is_users_db(db);
        let replications = crate::replicate::is_replicator_db(db);
        if !users && !replications && !docs.iter().any(|d| d.id.starts_with("_design/")) {
            return None;
        }
        let change = |d: &Doc| {
            let event = |set, deleted| if d.deleted { deleted } else { set };
            if d.id.starts_with("_local/") {
                return None;
            }
            if d.id.starts_with("_design/") {
                return Some(Change {
                    event: event("design_set", "design_delete"),
                    target: format!("{db}/{}", d.id),
                    roles: None,
                    password: false,
                });
            }
            if users {
                let roles = d.body.get("roles").and_then(JValue::as_array);
                let roles = roles.map(|r| r.iter().filter_map(JValue::as_str).collect::<Vec<_>>().join(","));
                return Some(Change {
                    event: event("user_set", "user_delete"),
                    target: d.id.strip_prefix("org.couchdb.user:").unwrap_or(&d.id).to_string(),
                    roles: roles.filter(|_| !d.deleted),
                    password: d.body.contains_key("password"),
                });
            }
            replications.then(|| Change {
                event: event("replication_set", "replication_delete"),
                target: format!("{db}/{}", d.id),
                roles: None,
                password: false,
            })
        };
        Some(Docs(docs.iter().map(change).collect()))
    }

    /// Records them, with each one's status.
    pub fn done(self, couch: &Couch, req: &Req, status: impl Fn(usize) -> u16) {
        let who = Who::of(couch, req);
        for (i, c) in self.0.iter().enumerate() {
            let Some(c) = c else { continue };
            let mut more: Vec<(&str, Field<'_>)> = Vec::new();
            if let Some(r) = &c.roles {
                more.push(("roles", r.into()));
            }
            if c.password {
                more.push(("password_set", true.into()));
            }
            who.did(c.event, &c.target, status(i), &more);
        }
    }
}
