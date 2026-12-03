//! Progress threads: what each agent is doing, one row per piece of work.
use super::{Store, decode, encode, internal};
use hmesh_core::Result;
use hmesh_core::progress::{
    ProgressThread,
    native_usage::{self, Sample, Scope},
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

/// Threads kept; past it the least recently updated go first.
pub const MAX_PROGRESS_THREADS: usize = 300;
/// Threads untouched this long are forgotten.
const PROGRESS_KEEP_SECONDS: i64 = 30 * 24 * 3600;

impl Store {
    pub fn progress_thread(&self, thread_id: &str) -> Result<Option<ProgressThread>> {
        self.read(|c| {
            let record: Option<String> = c
                .query_row(
                    "SELECT record FROM progress_threads WHERE thread_id=?1",
                    [thread_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            record.as_deref().map(decode).transpose()
        })
    }
    /// The most recently updated threads first.
    pub fn progress_threads(&self, limit: usize) -> Result<Vec<ProgressThread>> {
        self.read(|c| {
            let mut statement = c
                .prepare(
                    "SELECT record FROM progress_threads ORDER BY updated_at DESC, thread_id ASC LIMIT ?1",
                )
                .map_err(internal)?;
            let rows = statement
                .query_map([limit as i64], |r| r.get::<_, String>(0))
                .map_err(internal)?;
            let mut threads = vec![];
            for row in rows {
                // A record this version cannot read is skipped, not fatal.
                if let Ok(thread) = decode(&row.map_err(internal)?) {
                    threads.push(thread);
                }
            }
            Ok(threads)
        })
    }
    /// Store a thread, then forget the oldest past the limits.
    pub fn put_progress_thread(&self, thread: &ProgressThread) -> Result<()> {
        self.transaction(|tx| put(tx, thread))
    }

    pub fn native_usage_scope(&self, profile: Uuid) -> Result<Scope> {
        self.read(|db| usage_scope(db, profile))
    }

    pub fn set_native_usage_scope(&self, profile: Uuid, scope: Scope) -> Result<()> {
        self.native_profile(profile)?;
        self.transaction(|db| {
            let value = match scope {Scope::Off=>"off",Scope::Metrics=>"metrics",Scope::Content=>"content"};
            db.execute("INSERT INTO native_usage_scope VALUES(?1,?2) ON CONFLICT(profile_id) DO UPDATE SET scope=excluded.scope",
                params![profile.to_string(),value]).map_err(internal)?;
            if scope != Scope::Content {
                db.execute("UPDATE progress_threads SET record=json_set(record,'$.summary','') WHERE thread_id GLOB ?1",
                    [format!("report:observation:{profile}:*")]).map_err(internal)?;
            }
            Ok(())
        })
    }

    pub fn put_native_observation(
        &self,
        profile: Uuid,
        thread: &mut ProgressThread,
        sample: Option<&Sample>,
    ) -> Result<()> {
        self.transaction(|db| {
            match usage_scope(db, profile)? {
                Scope::Off => return Err(hmesh_core::MeshError::new(hmesh_core::ErrorCode::PermissionDenied,"native usage collection is disabled")),
                Scope::Metrics => thread.summary.clear(),
                Scope::Content => {}
            }
            if let Some(sample) = sample {
                let record = encode(sample)?;
                let known: Option<String> = db.query_row("SELECT record FROM native_usage_samples WHERE thread_id=?1 AND event_id=?2",
                    params![thread.thread_id,sample.event_id], |row| row.get(0)).optional().map_err(internal)?;
                if let Some(known) = known && known != record {
                    return Err(hmesh_core::MeshError::input("usage event ID already identifies a different sample"));
                }
                db.execute("INSERT OR IGNORE INTO native_usage_samples VALUES(?1,?2,?3,?4)",
                    params![thread.thread_id,sample.event_id,sample.at,record]).map_err(internal)?;
            }
            db.execute("DELETE FROM native_usage_samples WHERE observed_at<?1",[thread.updated_at-PROGRESS_KEEP_SECONDS]).map_err(internal)?;
            let mut query = db.prepare("SELECT record FROM native_usage_samples WHERE thread_id=?1 ORDER BY observed_at DESC,event_id DESC LIMIT 4097").map_err(internal)?;
            let mut samples = query.query_map([&thread.thread_id], |row| row.get::<_,String>(0)).map_err(internal)?
                .map(|row| decode::<Sample>(&row.map_err(internal)?)).collect::<Result<Vec<_>>>()?;
            let limited = samples.len()>4096;
            let truncated = limited || db.query_row("SELECT json_extract(record,'$.detail.usage.truncated') FROM progress_threads WHERE thread_id=?1",
                [&thread.thread_id],|row| row.get::<_,Option<bool>>(0)).optional().map_err(internal)?.flatten().unwrap_or(false);
            samples.truncate(4096);
            if limited {
                db.execute("DELETE FROM native_usage_samples WHERE thread_id=?1 AND event_id IN (SELECT event_id FROM native_usage_samples WHERE thread_id=?1 ORDER BY observed_at DESC,event_id DESC LIMIT -1 OFFSET 4096)", [&thread.thread_id]).map_err(internal)?;
            }
            thread.detail.usage = native_usage::summarize(&samples).map(|mut value| {
                value["truncated"]=serde_json::json!(truncated);
                value
            });
            put(db,thread)?;
            db.execute("DELETE FROM native_usage_samples WHERE thread_id NOT IN (SELECT thread_id FROM progress_threads)",[]).map_err(internal)?;
            Ok(())
        })
    }
}

fn usage_scope(db: &Connection, profile: Uuid) -> Result<Scope> {
    let value: Option<String> = db
        .query_row(
            "SELECT scope FROM native_usage_scope WHERE profile_id=?1",
            [profile.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    Ok(match value.as_deref() {
        Some("off") => Scope::Off,
        Some("content") => Scope::Content,
        _ => Scope::Metrics,
    })
}

fn put(tx: &Connection, thread: &ProgressThread) -> Result<()> {
    tx.execute(
                "INSERT INTO progress_threads(thread_id, updated_at, record) VALUES (?1, ?2, ?3)
                 ON CONFLICT(thread_id) DO UPDATE SET updated_at=excluded.updated_at, record=excluded.record",
                params![thread.thread_id, thread.updated_at, encode(thread)?],
            )
            .map_err(internal)?;
    tx.execute(
        "DELETE FROM progress_threads WHERE updated_at < ?1",
        [thread.updated_at - PROGRESS_KEEP_SECONDS],
    )
    .map_err(internal)?;
    tx.execute(
                "DELETE FROM progress_threads WHERE thread_id NOT IN (
                     SELECT thread_id FROM progress_threads ORDER BY updated_at DESC, thread_id ASC LIMIT ?1)",
                [MAX_PROGRESS_THREADS as i64],
            )
            .map_err(internal)?;
    Ok(())
}
