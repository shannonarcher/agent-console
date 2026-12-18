//! Web-only external credentials. Neither plaintext nor hashes go through the
//! engine host, settings broadcasts, or the general-purpose state API.
use axum::{
    Json,
    body::Bytes,
    extract::{ConnectInfo, Extension},
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};
use subtle::{Choice, ConstantTimeEq};

#[derive(Clone)]
pub(crate) struct Store {
    file: PathBuf,
    bound: SocketAddr,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    List,
    Create { name: String },
    Revoke { id: String },
}

fn random<const N: usize>() -> anyhow::Result<String> {
    let mut bytes = [0; N];
    getrandom::getrandom(&mut bytes).map_err(|_| anyhow::anyhow!("random source unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn settings() -> HeaderMap {
        let mut h = HeaderMap::new();
        for (key, value) in [
            ("host", "localhost:4833"),
            ("origin", "http://localhost:4833"),
            ("content-type", "application/json"),
            ("x-console-tokens", "1"),
            ("sec-fetch-site", "same-origin"),
            ("sec-fetch-mode", "same-origin"),
            ("sec-fetch-dest", "empty"),
        ] {
            h.insert(key, value.parse().unwrap());
        }
        h
    }
    const LOCAL: &str = "127.0.0.1:4833";
    #[test]
    fn strict_direct_browser_only() {
        let dir = tempfile::tempdir().unwrap();
        let peer = LOCAL.parse().unwrap();
        let store = Store::new(dir.path(), peer);
        let h = settings();
        assert!(store.browser(peer, &h));
        assert!(!store.browser("100.64.0.1:3210".parse().unwrap(), &h));
        assert!(!Store::new(dir.path(), "0.0.0.0:4833".parse().unwrap()).browser(peer, &h));
        for key in h.keys() {
            let mut bad = h.clone();
            bad.remove(key);
            assert!(!store.browser(peer, &bad));
            bad.append(key.clone(), h[key].clone());
            bad.append(key.clone(), h[key].clone());
            assert!(!store.browser(peer, &bad));
        }
        for (key, value) in [
            ("host", "attacker.example:4833"),
            ("host", "localhost:4810"),
            ("origin", "http://127.0.0.1:4833"),
            ("origin", "null"),
            ("sec-fetch-site", "cross-site"),
            ("content-type", "text/plain"),
            ("x-forwarded-for", "127.0.0.1"),
            ("forwarded", "for=localhost"),
            ("tailscale-user-login", "user"),
        ] {
            let mut bad = h.clone();
            bad.insert(key, value.parse().unwrap());
            assert!(!store.browser(peer, &bad));
        }
    }

    #[tokio::test]
    async fn only_digests_persist_and_revocation_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let peer = LOCAL.parse().unwrap();
        let store = Store::new(dir.path(), peer);
        let h = settings();
        assert_eq!(store.apply(Action::List).unwrap(), json!({"tokens":[]}));
        assert!(!store.file.exists());
        let created = store
            .apply(Action::Create {
                name: " IDE ".into(),
            })
            .unwrap();
        let token = created["token"].as_str().unwrap();
        assert!(store.authenticate(peer, &h, token).await);
        assert!(
            !store
                .authenticate(peer, &h, &format!("acm_{}", "x".repeat(43)))
                .await
        );
        let client = &created["tokens"][0];
        assert_eq!(client.as_object().unwrap().len(), 3);
        assert_eq!(client["name"], "IDE");
        assert!(
            !std::fs::read(&store.file)
                .unwrap()
                .windows(token.len())
                .any(|w| w == token.as_bytes())
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                store.file.metadata().unwrap().permissions().mode() & 0o077,
                0
            );
        }
        let reopened = Store::new(dir.path(), peer);
        assert_eq!(
            reopened.apply(Action::List).unwrap(),
            json!({"tokens":[client]})
        );
        let next = reopened
            .apply(Action::Create {
                name: "other".into(),
            })
            .unwrap();
        assert!(
            reopened
                .apply(Action::Revoke {
                    id: client["id"].as_str().unwrap().into()
                })
                .is_ok()
        );
        assert!(!store.authenticate(peer, &h, token).await);
        assert!(
            store
                .authenticate(peer, &h, next["token"].as_str().unwrap())
                .await
        );
    }

    #[test]
    fn concurrent_writes_keep_every_client() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), LOCAL.parse().unwrap());
        std::thread::scope(|s| {
            for i in 0..6 {
                let store = &store;
                s.spawn(move || {
                    store
                        .apply(Action::Create {
                            name: i.to_string(),
                        })
                        .unwrap();
                });
            }
        });
        assert_eq!(
            store.apply(Action::List).unwrap()["tokens"]
                .as_array()
                .unwrap()
                .len(),
            6
        );
    }
}

impl Store {
    pub(crate) fn new(state: &Path, bound: SocketAddr) -> Self {
        Self {
            file: state.join("mcp-clients.sqlite3"),
            bound,
        }
    }

    fn local(&self, peer: SocketAddr, h: &HeaderMap) -> bool {
        self.bound.ip().is_loopback()
            && peer.ip().is_loopback()
            && single(h, "host").is_some_and(|host| {
                ["127.0.0.1", "localhost", "[::1]"]
                    .iter()
                    .any(|name| host == format!("{name}:{}", self.bound.port()))
            })
            && !h.keys().any(|k| {
                let k = k.as_str();
                matches!(k, "forwarded" | "via" | "x-real-ip" | "x-forwarded")
                    || k.starts_with("x-forwarded-")
                    || k.starts_with("tailscale-")
            })
    }

    fn browser(&self, peer: SocketAddr, h: &HeaderMap) -> bool {
        self.local(peer, h)
            && single(h, "origin")
                == Some(format!("http://{}", single(h, "host").unwrap()).as_str())
            && single(h, "sec-fetch-site") == Some("same-origin")
            && single(h, "sec-fetch-mode") == Some("same-origin")
            && single(h, "sec-fetch-dest") == Some("empty")
            && single(h, "content-type") == Some("application/json")
            && single(h, "x-console-tokens") == Some("1")
    }

    // Open separately for every request. SQLite serializes concurrent writers
    // and a completed revocation takes effect even across multiple web processes.
    fn open(&self, write: bool) -> anyhow::Result<Connection> {
        let access = if write {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        Ok(Connection::open_with_flags(
            &self.file,
            access | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?)
    }

    pub(crate) async fn authenticate(&self, peer: SocketAddr, h: &HeaderMap, bearer: &str) -> bool {
        if bearer.len() != 47 || !bearer.starts_with("acm_") || !self.local(peer, h) {
            return false;
        }
        let digest = Sha256::digest(bearer.as_bytes());
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.matches(&digest).unwrap_or(false))
            .await
            .unwrap_or(false)
    }

    fn matches(&self, digest: &[u8]) -> anyhow::Result<bool> {
        let db = self.open(false)?;
        let mut stmt = db.prepare("SELECT digest FROM clients")?;
        let mut found = Choice::from(0);
        for row in stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))? {
            found |= digest.ct_eq(&row?);
        }
        Ok(found.into())
    }

    fn apply(&self, action: Action) -> anyhow::Result<Value> {
        if matches!(action, Action::List) && !self.file.try_exists()? {
            return Ok(json!({"tokens":[]}));
        }
        if matches!(action, Action::Create { .. }) {
            let mut options = std::fs::OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            if let Err(err) = options.open(&self.file)
                && err.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(err.into());
            }
        }
        let list = matches!(action, Action::List);
        let mut db = self.open(!list)?;
        let tx = db.transaction_with_behavior(if list {
            TransactionBehavior::Deferred
        } else {
            TransactionBehavior::Immediate
        })?;
        let mut result = json!({});
        match action {
            Action::Create { name } => {
                tx.execute_batch("CREATE TABLE IF NOT EXISTS clients (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL, created INTEGER NOT NULL, digest BLOB NOT NULL
                )")?;
                let count: i64 = tx.query_row("SELECT count(*) FROM clients", [], |r| r.get(0))?;
                anyhow::ensure!(count < 100, "client limit");
                let token = format!("acm_{}", random::<32>()?);
                let digest = Sha256::digest(token.as_bytes());
                tx.execute(
                    "INSERT INTO clients VALUES (?1,?2,?3,?4)",
                    params![
                        random::<16>()?,
                        name.trim(),
                        crate::protocol::now_ms(),
                        &digest[..]
                    ],
                )?;
                result["token"] = Value::String(token);
            }
            Action::Revoke { id } => {
                tx.execute("DELETE FROM clients WHERE id=?1", [id])?;
            }
            Action::List => {}
        }
        let tokens=tx.prepare("SELECT id,name,created FROM clients ORDER BY created DESC, rowid DESC")?
            .query_map([],|r|Ok(json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,"created":r.get::<_,i64>(2)?})))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        result["tokens"] = Value::Array(tokens);
        tx.commit()?;
        Ok(result)
    }
}

pub(crate) async fn manage(
    Extension(store): Extension<Store>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if uri.query().is_some() || !store.browser(peer, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(action) = serde_json::from_slice::<Action>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if let Action::Create { name } = &action
        && (name.trim().is_empty()
            || name.chars().count() > 64
            || name.chars().any(char::is_control)
            || name.contains("acm_"))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match tokio::task::spawn_blocking(move || store.apply(action)).await {
        Ok(Ok(value)) => (
            [
                (header::CACHE_CONTROL, "private, no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (
                    header::HeaderName::from_static("cross-origin-resource-policy"),
                    "same-origin",
                ),
            ],
            Json(value),
        )
            .into_response(),
        _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
