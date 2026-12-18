//! Bot-to-Bot requests over persistent links or a single authorized task. The destination owns
//! execution and reply text. After settlement the source keeps only receipt metadata.
pub mod paired;
pub mod workbench;

use super::store::{now_secs, BotStore};
use crate::peer_handoff::{self, PeerAccessLevel};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Directory,
    Send {
        operation: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_home: Option<String>,
        purpose: String,
        subject: String,
        body: String,
    },
    Status {
        operation: String,
    },
}

pub fn digest(parts: &[&str]) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(parts).expect("strings serialize"))
    )
}

// Chat accepts host-issued msg_peer_<UUID> only. Local mail uses random v4
// IDs. Use custom v8 UUIDs for deterministic, loop-detectable remote mail.
pub fn message_id(parts: &[&str]) -> String {
    let digest = Sha256::digest(serde_json::to_vec(parts).expect("strings serialize"));
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    let uuid = uuid::Builder::from_bytes(bytes)
        .with_variant(uuid::Variant::RFC4122)
        .with_version(uuid::Version::Custom)
        .into_uuid();
    format!("msg_peer_{uuid}")
}

pub fn is_remote_message(id: &str) -> bool {
    id.strip_prefix("msg_peer_")
        .and_then(|value| Uuid::parse_str(value).ok())
        .is_some_and(|id| id.get_version_num() == 8)
}

pub fn is_origin(id: &str) -> bool {
    id.strip_prefix("remote_bot:")
        .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn eligible(link: &peer_handoff::PeerLinkRecord) -> bool {
    link.access == PeerAccessLevel::FullAccess
        && link.repeatable_task.is_none()
        && peer_handoff::parse_rfc3339_ms(&link.expires_at)
            .is_some_and(|expiry| expiry > chrono::Utc::now().timestamp_millis())
}

pub fn validate(to: &str, purpose: &str, subject: &str, body: &str) -> Result<(), String> {
    if !matches!(purpose, "question" | "handoff")
        || to.trim().is_empty()
        || to.len() > 256
        || subject.trim().is_empty()
        || subject.chars().count() > 200
        || body.trim().is_empty()
        || body.len() > 32 * 1024
    {
        return Err("无效的跨设备请求".into());
    }
    Ok(())
}

pub fn reserve(
    conn: &rusqlite::Connection,
    operation: &str,
    fingerprint: &str,
    env: Uuid,
    linked_at: &str,
    thread: &str,
    bot: &str,
    phase: &str,
) -> Result<(bool, String), String> {
    let now = now_secs();
    let fresh = conn.execute("INSERT OR IGNORE INTO bot_remote_receipts
            (operation,fingerprint,environment,linked_at,conversation,bot,phase,next_check,created_at)
            VALUES (?1,?2,?3,?4,?5,?6,?9,?7,?8)",
            params![operation, fingerprint, env.to_string(), linked_at, thread, bot, now+2, now,phase],
        ).map_err(|e| e.to_string())? > 0;
    let phase = conn
        .query_row(
            "SELECT phase FROM bot_remote_receipts WHERE operation=?1 AND fingerprint=?2",
            params![operation, fingerprint],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or("operation_key 已用于不同的协作请求")?;
    Ok((fresh, phase))
}

pub struct Pending {
    pub operation: String,
    pub environment: String,
    pub linked_at: String,
    pub thread: String,
    pub bot: String,
    pub created: i64,
    pub phase: String,
    pub workbench: bool,
}
pub fn pending(store: &BotStore) -> Result<Vec<Pending>, String> {
    store.with_conn(|conn| {
        let mut stmt = conn
            .prepare(
                "SELECT operation,environment,linked_at,conversation,bot,created_at,phase,
                    EXISTS(SELECT 1 FROM bot_workbench_transfers w WHERE w.operation = r.operation)
             FROM bot_remote_receipts r WHERE phase IN ('ready','pending','accepted','queued','failed_queued') AND next_check<=?1
             ORDER BY next_check LIMIT 8",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([now_secs()], |r| {
                Ok(Pending {
                    operation: r.get(0)?,
                    environment: r.get(1)?,
                    linked_at: r.get(2)?,
                    thread: r.get(3)?,
                    bot: r.get(4)?,
                    created: r.get(5)?,
                    phase: r.get(6)?,
                    workbench: r.get(7)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    })
}

pub fn update_receipt(
    store: &BotStore,
    item: &Pending,
    outcome: Option<&str>,
) -> Result<(), String> {
    let now = now_secs();
    let delay = if matches!(outcome.unwrap_or(&item.phase), "queued" | "failed_queued") {
        2
    } else if outcome.is_none() || now - item.created > 120 {
        15
    } else {
        3
    };
    store.with_conn(|c| {
        c.execute(
            "UPDATE bot_remote_receipts SET phase=COALESCE(?1,phase),next_check=?2
             WHERE operation=?3 AND phase=?4",
            params![outcome, now + delay, item.operation, item.phase],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    })
}
