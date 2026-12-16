//! The SQLite database: uploads in progress and jobs. Jobs outlive restarts;
//! a job that was running when the server stopped is queued again and resumes
//! from its finished chunks.

use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{FromRow, SqlitePool};
use uuid::Uuid;

#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
}

#[derive(Debug, Clone, FromRow)]
pub struct Upload {
    pub id: String,
    pub length: i64,
    pub received: i64,
    pub name: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, FromRow)]
pub struct JobRow {
    pub id: String,
    pub status: String,
    pub mode: String,
    pub vmaf_target: f64,
    pub min_gain: f64,
    pub name: Option<String>,
    pub input_size: i64,
    pub duration: f64,
    pub output_size: Option<i64>,
    pub output_ext: Option<String>,
    pub verification: Option<String>,
    pub notes: String,
    pub message: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub expires_at: Option<i64>,
    /// `video`, `heic`, `motion_photo` or `live_photo`.
    pub kind: String,
    /// JSON: [`crate::hub::JobOptions`].
    pub options: String,
    /// The name of a Live Photo's video upload.
    pub pair_name: Option<String>,
    /// JSON: `Vec<crate::hub::ExtraOutput>`.
    pub extra_outputs: String,
    /// JSON: `Vec<crate::hub::Frame>`.
    pub frames: String,
}

/// How a job ended.
pub struct Finish<'a> {
    pub status: &'a str,
    pub output_size: Option<i64>,
    pub output_ext: Option<&'a str>,
    pub verification: Option<String>,
    pub notes: String,
    pub message: Option<String>,
    pub finished_at: i64,
    pub expires_at: i64,
    /// JSON: `Vec<crate::hub::ExtraOutput>`.
    pub extra_outputs: String,
    /// JSON: `Vec<crate::hub::Frame>`.
    pub frames: String,
}

impl Store {
    pub async fn open(path: &Path) -> Result<Store> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(10));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Store { pool })
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }

    pub async fn create_upload(&self, u: &Upload) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO uploads (id, length, received, name, created_at, expires_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&u.id)
        .bind(u.length)
        .bind(u.received)
        .bind(&u.name)
        .bind(u.created_at)
        .bind(u.expires_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn upload(&self, id: Uuid) -> sqlx::Result<Option<Upload>> {
        sqlx::query_as("SELECT * FROM uploads WHERE id = ?")
            .bind(id.to_string())
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn set_received(&self, id: Uuid, received: i64) -> sqlx::Result<()> {
        sqlx::query("UPDATE uploads SET received = ? WHERE id = ?")
            .bind(received)
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Whether there was such an upload.
    pub async fn delete_upload(&self, id: Uuid) -> sqlx::Result<bool> {
        let r = sqlx::query("DELETE FROM uploads WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(r.rows_affected() > 0)
    }

    pub async fn insert_job(&self, j: &JobRow) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO jobs (id, status, mode, vmaf_target, min_gain, name, input_size, \
             duration, notes, created_at, kind, options, pair_name) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&j.id)
        .bind(&j.status)
        .bind(&j.mode)
        .bind(j.vmaf_target)
        .bind(j.min_gain)
        .bind(&j.name)
        .bind(j.input_size)
        .bind(j.duration)
        .bind(&j.notes)
        .bind(j.created_at)
        .bind(&j.kind)
        .bind(&j.options)
        .bind(&j.pair_name)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn job(&self, id: Uuid) -> sqlx::Result<Option<JobRow>> {
        sqlx::query_as("SELECT * FROM jobs WHERE id = ?")
            .bind(id.to_string())
            .fetch_optional(&self.pool)
            .await
    }

    /// Mark the oldest queued job running and return it.
    pub async fn claim_next(&self, now: i64) -> sqlx::Result<Option<JobRow>> {
        sqlx::query_as(
            "UPDATE jobs SET status = 'running', started_at = COALESCE(started_at, ?) \
             WHERE status = 'queued' AND id = \
               (SELECT id FROM jobs WHERE status = 'queued' ORDER BY created_at, rowid LIMIT 1) \
             RETURNING *",
        )
        .bind(now)
        .fetch_optional(&self.pool)
        .await
    }

    /// Record how a running job ended. False if it was deleted meanwhile.
    pub async fn finish(&self, id: Uuid, f: &Finish<'_>) -> sqlx::Result<bool> {
        let r = sqlx::query(
            "UPDATE jobs SET status = ?, output_size = ?, output_ext = ?, verification = ?, \
             notes = ?, message = ?, finished_at = ?, expires_at = ?, extra_outputs = ?, \
             frames = ? \
             WHERE id = ? AND status = 'running'",
        )
        .bind(f.status)
        .bind(f.output_size)
        .bind(f.output_ext)
        .bind(&f.verification)
        .bind(&f.notes)
        .bind(&f.message)
        .bind(f.finished_at)
        .bind(f.expires_at)
        .bind(&f.extra_outputs)
        .bind(&f.frames)
        .bind(id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(r.rows_affected() > 0)
    }

    /// Queue again the jobs that were running when the server stopped.
    pub async fn requeue_running(&self) -> sqlx::Result<u64> {
        let r = sqlx::query("UPDATE jobs SET status = 'queued' WHERE status = 'running'")
            .execute(&self.pool)
            .await?;
        Ok(r.rows_affected())
    }

    /// Queued jobs, next first.
    pub async fn queued(&self) -> sqlx::Result<Vec<JobRow>> {
        sqlx::query_as("SELECT * FROM jobs WHERE status = 'queued' ORDER BY created_at, rowid")
            .fetch_all(&self.pool)
            .await
    }

    /// Whether there was such a job.
    pub async fn delete_job(&self, id: Uuid) -> sqlx::Result<bool> {
        let r = sqlx::query("DELETE FROM jobs WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(r.rows_affected() > 0)
    }

    /// Bring a finished job's expiry forward to `until`, if it is later.
    pub async fn expire_by(&self, id: Uuid, until: i64) -> sqlx::Result<()> {
        sqlx::query("UPDATE jobs SET expires_at = MIN(expires_at, ?) WHERE id = ?")
            .bind(until)
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn expired_uploads(&self, now: i64) -> sqlx::Result<Vec<String>> {
        sqlx::query_scalar("SELECT id FROM uploads WHERE expires_at <= ?")
            .bind(now)
            .fetch_all(&self.pool)
            .await
    }

    pub async fn expired_jobs(&self, now: i64) -> sqlx::Result<Vec<String>> {
        sqlx::query_scalar(
            "SELECT id FROM jobs WHERE expires_at <= ? AND status NOT IN ('queued', 'running')",
        )
        .bind(now)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn upload_ids(&self) -> sqlx::Result<Vec<String>> {
        sqlx::query_scalar("SELECT id FROM uploads")
            .fetch_all(&self.pool)
            .await
    }

    pub async fn job_ids(&self) -> sqlx::Result<Vec<String>> {
        sqlx::query_scalar("SELECT id FROM jobs")
            .fetch_all(&self.pool)
            .await
    }

    /// Disk space spoken for: uploads at their full length, queued and running
    /// jobs at twice their input (the output and chunks are no bigger), and
    /// finished outputs.
    pub async fn reserved_bytes(&self) -> sqlx::Result<i64> {
        sqlx::query_scalar(
            "SELECT (SELECT COALESCE(SUM(length), 0) FROM uploads) \
                  + (SELECT COALESCE(SUM(input_size * 2), 0) FROM jobs \
                     WHERE status IN ('queued', 'running')) \
                  + (SELECT COALESCE(SUM(output_size), 0) FROM jobs WHERE status = 'done')",
        )
        .fetch_one(&self.pool)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: Uuid, created_at: i64) -> JobRow {
        JobRow {
            id: id.to_string(),
            status: "queued".into(),
            mode: "visual".into(),
            vmaf_target: 95.0,
            min_gain: 0.0,
            name: None,
            input_size: 100,
            duration: 10.0,
            output_size: None,
            output_ext: None,
            verification: None,
            notes: "[]".into(),
            message: None,
            created_at,
            started_at: None,
            finished_at: None,
            expires_at: None,
            kind: "video".into(),
            options: "{}".into(),
            pair_name: None,
            extra_outputs: "[]".into(),
            frames: "[]".into(),
        }
    }

    fn finish(status: &str, expires_at: i64) -> Finish<'_> {
        Finish {
            status,
            output_size: Some(40),
            output_ext: Some("mp4"),
            verification: None,
            notes: "[]".into(),
            message: None,
            finished_at: 5,
            expires_at,
            extra_outputs: "[]".into(),
            frames: "[]".into(),
        }
    }

    #[tokio::test]
    async fn jobs_run_in_order_and_running_ones_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("densify.db");
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        {
            let store = Store::open(&db).await.unwrap();
            store.insert_job(&job(b, 2)).await.unwrap();
            store.insert_job(&job(a, 1)).await.unwrap();
            let first = store.claim_next(10).await.unwrap().unwrap();
            assert_eq!(
                (first.id.as_str(), first.status.as_str()),
                (a.to_string().as_str(), "running")
            );
            assert_eq!(store.queued().await.unwrap().len(), 1);
            assert_eq!(store.reserved_bytes().await.unwrap(), 400);
            store.close().await;
        }
        let store = Store::open(&db).await.unwrap();
        assert_eq!(store.requeue_running().await.unwrap(), 1);
        let again = store.claim_next(20).await.unwrap().unwrap();
        assert_eq!(again.id, a.to_string());
        assert_eq!(again.started_at, Some(10), "first start time is kept");
        assert!(store.finish(a, &finish("done", 100)).await.unwrap());
        assert!(
            !store.finish(a, &finish("done", 100)).await.unwrap(),
            "only once"
        );

        store.expire_by(a, 50).await.unwrap();
        store.expire_by(a, 70).await.unwrap();
        assert_eq!(store.job(a).await.unwrap().unwrap().expires_at, Some(50));
        assert!(store.expired_jobs(49).await.unwrap().is_empty());
        assert_eq!(store.expired_jobs(50).await.unwrap(), [a.to_string()]);

        assert_eq!(
            store.claim_next(30).await.unwrap().unwrap().id,
            b.to_string()
        );
        assert!(store.claim_next(31).await.unwrap().is_none());
        assert!(
            store.expired_jobs(1000).await.unwrap().len() == 1,
            "running jobs never expire"
        );
        assert!(store.delete_job(b).await.unwrap());
        assert!(!store.finish(b, &finish("done", 1)).await.unwrap());
    }

    #[tokio::test]
    async fn uploads_track_bytes_received() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("densify.db")).await.unwrap();
        let id = Uuid::new_v4();
        let upload = Upload {
            id: id.to_string(),
            length: 1000,
            received: 0,
            name: Some("clip".into()),
            created_at: 1,
            expires_at: 10,
        };
        store.create_upload(&upload).await.unwrap();
        store.set_received(id, 600).await.unwrap();
        assert_eq!(store.upload(id).await.unwrap().unwrap().received, 600);
        assert_eq!(store.reserved_bytes().await.unwrap(), 1000);
        assert_eq!(store.expired_uploads(10).await.unwrap(), [id.to_string()]);
        assert!(store.delete_upload(id).await.unwrap());
        assert!(store.upload(id).await.unwrap().is_none());
    }
}
