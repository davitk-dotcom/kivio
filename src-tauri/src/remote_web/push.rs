//! Web Push is optional. Only the private file maps a delivery generation to
//! a browser endpoint, encryption material or an authenticated client.
mod crypto;
mod delivery;

use super::{push_client_active, RemoteWebGateway};
use crate::{
    host::{AppHandle, Manager, Runtime},
    kivio_link::{
        ownership::HostWritePermit,
        storage::{kivio_link_dir, read_private_json, write_private_json},
    },
    state::AppState,
};
use chrono::Utc;
use parking_lot::Mutex;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Notify;
use url::Url;
use uuid::Uuid;

pub(crate) use delivery::{enqueue, init_queue};

const UNAVAILABLE: &str = "Web Push is unavailable on this host";
const INVALID: &str = "Invalid or unsupported browser subscription";
const MAX_ENDPOINTS: usize = 64;

#[derive(Clone, Deserialize, Serialize, PartialEq)]
struct Keys {
    p256dh: String,
    auth: String,
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Subscription {
    endpoint: String,
    expiration_time: Option<i64>,
    keys: Keys,
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
struct Device {
    generation: String,
    registered_at: i64,
    client: String,
    subscription: Subscription,
    zh: bool,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
struct PrivateFile {
    signing_key: String,
    devices: Vec<Device>,
}

struct Service {
    path: PathBuf,
    permit: HostWritePermit,
    data: Mutex<PrivateFile>,
    wake: Notify,
    environment: String,
}

fn endpoint(raw: &str) -> Result<Url, &'static str> {
    if raw.len() > 4096
        || !raw.starts_with("https://")
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(INVALID);
    }
    let url = Url::parse(raw).map_err(|_| INVALID)?;
    let host = url.host_str().ok_or(INVALID)?;
    if url.as_str() != raw
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(INVALID);
    }
    let has_token = |prefix: &str| {
        url.path()
            .strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty())
    };
    let valid = match host {
        "fcm.googleapis.com" => has_token("/fcm/send/") || has_token("/wp/"),
        "updates.push.services.mozilla.com" => has_token("/wpush/"),
        "web.push.apple.com" => url.path().len() > 1,
        _ => {
            host.ends_with(".notify.windows.com")
                && (has_token("/w/")
                    || (url.path() == "/w/" && url.query().is_some_and(|q| !q.is_empty())))
        }
    };
    valid.then_some(url).ok_or(INVALID)
}

impl PrivateFile {
    fn prune(&mut self, now: i64, active: impl Fn(&str) -> bool) {
        self.devices.retain(|d| {
            d.subscription
                .expiration_time
                .is_none_or(|expiration| expiration > now)
                && active(&d.client)
        });
    }

    fn register(
        &mut self,
        client: &str,
        subscription: Subscription,
        zh: bool,
        now: i64,
    ) -> Result<(), &'static str> {
        endpoint(&subscription.endpoint)?;
        if subscription
            .expiration_time
            .is_some_and(|expiry| expiry <= now)
            || !crypto::valid(&subscription.keys)
        {
            return Err(INVALID);
        }
        if let Some(existing) = self
            .devices
            .iter_mut()
            .find(|d| d.subscription.endpoint == subscription.endpoint)
        {
            if existing.client != client {
                return Err("This subscription belongs to another active client");
            }
            if existing.subscription.keys == subscription.keys {
                existing.zh = zh;
                existing.subscription = subscription;
                return Ok(());
            }
        }
        // One service-worker scope per host and browser session. A rotation
        // cannot inherit pending messages for the old encryption material.
        self.devices.retain(|d| d.client != client);
        if self.devices.len() >= MAX_ENDPOINTS {
            return Err("Too many active Web Push devices");
        }
        self.devices.push(Device {
            generation: Uuid::new_v4().to_string(),
            registered_at: now,
            client: client.into(),
            subscription,
            zh,
        });
        Ok(())
    }
}

impl Service {
    // Publish changes in memory only after the private atomic replacement.
    fn edit<T>(
        &self,
        edit: impl FnOnce(&mut PrivateFile) -> Result<T, &'static str>,
    ) -> Result<T, String> {
        let mut state = self.data.lock();
        self.permit.check()?;
        let mut next = state.clone();
        let result = edit(&mut next)?;
        if *state != next {
            self.permit.check()?;
            write_private_json(&self.path, &next, "Web Push").map_err(|_| UNAVAILABLE)?;
            *state = next;
            self.wake.notify_one();
        }
        Ok(result)
    }
}

pub(super) fn rpc(
    app: &AppHandle,
    client_id: &str,
    cmd: &str,
    args: Value,
) -> Result<Value, String> {
    if !push_client_active(app, client_id) {
        return Err("A current browser session is required".into());
    }
    let service = app.try_state::<Service>().ok_or(UNAVAILABLE)?;
    let now = Utc::now().timestamp_millis();
    service.edit(|file| {
        file.prune(now, |id| push_client_active(app, id));
        match cmd {
            "device_push_key" => {
                if file.signing_key.is_empty() {
                    file.signing_key = crypto::generate().map_err(|_| UNAVAILABLE)?;
                }
                Ok(json!({"publicKey":crypto::public(&file.signing_key).map_err(|_|UNAVAILABLE)?}))
            }
            "device_push_subscribe" => {
                if file.signing_key.is_empty() {
                    return Err(UNAVAILABLE);
                }
                let zh = args["zh"].as_bool().ok_or(INVALID)?;
                let sub =
                    serde_json::from_value(args["subscription"].clone()).map_err(|_| INVALID)?;
                file.register(client_id, sub, zh, now)?;
                Ok(Value::Null)
            }
            "device_push_unsubscribe" => {
                let target = args["endpoint"]
                    .as_str()
                    .filter(|e| !e.is_empty())
                    .ok_or(INVALID)?;
                file.devices
                    .retain(|d| d.client != client_id || d.subscription.endpoint != target);
                Ok(Value::Null)
            }
            _ => Err(INVALID),
        }
    })
}

pub(crate) fn install(
    app: &AppHandle,
    root: &Path,
    permit: HostWritePermit,
    db: Arc<Mutex<Connection>>,
) -> Result<(), String> {
    let Some(gateway) = app.try_state::<Arc<RemoteWebGateway>>() else {
        return Ok(());
    };
    let environment = gateway
        .kivio_link()
        .descriptor_service()
        .environment_id()
        .to_owned();
    permit.check()?;
    let path = kivio_link_dir(root).join("web-push.json");
    let data: PrivateFile = read_private_json(&path, "Web Push")
        .map_err(|_| UNAVAILABLE)?
        .unwrap_or_default();
    if !data.signing_key.is_empty() {
        crypto::public(&data.signing_key).map_err(|_| UNAVAILABLE)?;
    }
    let client = delivery::client().map_err(|_| UNAVAILABLE)?;
    let service = Service {
        path,
        permit,
        data: Mutex::new(data),
        wake: Notify::new(),
        environment,
    };
    if !app.manage(service) {
        return Err(UNAVAILABLE.into());
    }
    crate::host::async_runtime::spawn(delivery::worker(app.clone(), db, client));
    Ok(())
}

fn enabled<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<AppState>()
        .is_some_and(|state| state.settings_read().chat_completion_notifications)
}

pub(crate) fn targets<R: Runtime>(app: &AppHandle<R>) -> Vec<(String, i64)> {
    let Some(service) = app.try_state::<Service>() else {
        return vec![];
    };
    if !enabled(app) {
        return vec![];
    }
    let now = Utc::now().timestamp_millis();
    let data = service.data.lock();
    data.devices
        .iter()
        .filter(|d| {
            d.subscription
                .expiration_time
                .is_none_or(|expiry| expiry > now)
        })
        .map(|d| (d.generation.clone(), d.registered_at))
        .collect()
}

pub(crate) fn wake<R: Runtime>(app: &AppHandle<R>) {
    if let Some(service) = app.try_state::<Service>() {
        service.wake.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subscription() -> Subscription {
        Subscription {
            endpoint: "https://web.push.apple.com/test".into(),
            expiration_time: None,
            keys: Keys {
                p256dh: crypto::public(&crypto::generate().unwrap()).unwrap(),
                auth: "BwcHBwcHBwcHBwcHBwcHBw".into(),
            },
        }
    }

    #[test]
    fn allowlists_exact_https_push_origins_and_known_routes() {
        for url in [
            "https://web.push.apple.com/abcd",
            "https://fcm.googleapis.com/fcm/send/abcd:xyz",
            "https://updates.push.services.mozilla.com/wpush/v2/test",
            "https://wns2-bl2p.notify.windows.com/w/?token=abcd",
        ] {
            assert!(endpoint(url).is_ok(), "{url}");
        }
        for url in [
            "http://web.push.apple.com/abcd",
            "https://web.push.apple.com.evil.example/abcd",
            "https://evil.example@web.push.apple.com/abcd",
            "https://web.push.apple.com@127.0.0.1/abcd",
            "https://127.0.0.1/abcd",
            "https://web.push.apple.com:8443/abcd",
            "https://fcm.googleapis.com/fcm/send/",
            "https://fcm.googleapis.com/other",
            "https://fcm.googleapis.com/fcm/send/id#fragment",
        ] {
            assert!(endpoint(url).is_err(), "{url}");
        }
    }

    #[test]
    fn rotation_and_replacement_after_revocation_never_inherit_old_work() {
        let mut file = PrivateFile::default();
        let sub = subscription();
        file.register("session", sub.clone(), false, 100).unwrap();
        let old = file.devices[0].generation.clone();
        file.register("session", sub.clone(), true, 101).unwrap();
        assert_eq!(file.devices.len(), 1);
        assert!(file.devices[0].zh);
        assert_eq!(file.devices[0].registered_at, 100);
        assert_eq!(file.devices[0].generation, old);
        assert!(file.register("other", sub.clone(), false, 102).is_err());
        file.register("session", subscription(), true, 103).unwrap();
        let current = file.devices[0].generation.clone();
        assert_ne!(current, old);
        file.prune(104, |client| client != "session");
        let mut replacement = sub;
        replacement.expiration_time = Some(110);
        file.register("other", replacement.clone(), false, 105)
            .unwrap();
        assert_ne!(file.devices[0].generation, current);
        file.prune(110, |_| true);
        assert!(file.devices.is_empty());
        assert!(file.register("other", replacement, false, 110).is_err());
        let mut bad = subscription();
        bad.keys.p256dh = "A".repeat(87);
        assert!(file.register("other", bad, false, 111).is_err());
        assert!(file.devices.is_empty());
    }

    #[test]
    fn only_persists_in_owner_private_file() {
        use crate::kivio_link::ownership::ServerOwnershipGuard;
        let dir = tempfile::tempdir().unwrap();
        let owner = ServerOwnershipGuard::acquire(dir.path()).unwrap();
        let path = kivio_link_dir(dir.path()).join("web-push.json");
        let service = Service {
            path: path.clone(),
            permit: owner.write_permit(),
            data: Mutex::default(),
            wake: Notify::new(),
            environment: "test".into(),
        };
        service
            .edit(|file| {
                file.signing_key = crypto::generate().unwrap();
                file.register("client", subscription(), true, 100)
            })
            .unwrap();
        let restored: PrivateFile = read_private_json(&path, "Web Push").unwrap().unwrap();
        assert!(restored == *service.data.lock());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(
                path.parent()
                    .unwrap()
                    .metadata()
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        drop(owner);
        assert!(service
            .edit(|file| {
                file.devices.clear();
                Ok(())
            })
            .is_err());
        assert!(restored == *service.data.lock());
    }
}
