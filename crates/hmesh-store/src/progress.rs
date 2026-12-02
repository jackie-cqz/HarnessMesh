//! Progress threads: what each agent is doing, one row per piece of work.
use super::{Store, decode, encode, internal};
use hmesh_core::Result;
use hmesh_core::progress::ProgressThread;
use rusqlite::{OptionalExtension, params};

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
        let record = encode(thread)?;
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO progress_threads(thread_id, updated_at, record) VALUES (?1, ?2, ?3)
                 ON CONFLICT(thread_id) DO UPDATE SET updated_at=excluded.updated_at, record=excluded.record",
                params![thread.thread_id, thread.updated_at, record],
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
        })
    }
}
