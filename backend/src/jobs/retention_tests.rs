use std::collections::HashMap;
use std::sync::Arc;

use super::*;
use tokio::sync::Mutex;

#[derive(Default, Clone)]
struct InMemoryRetentionStore {
    file_records: Arc<Mutex<Vec<ExpiredFileRecord>>>,
    deleted_files: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl RetentionStore for InMemoryRetentionStore {
    async fn delete_old_messages(
        &self,
        _cutoff: DateTime<Utc>,
        _connection: Option<&mut PgConnection>,
    ) -> Result<u64, sqlx::Error> {
        Ok(0)
    }

    async fn fetch_expired_file_records(
        &self,
        _cutoff: DateTime<Utc>,
        limit: u64,
        _connection: Option<&mut PgConnection>,
    ) -> Result<Vec<ExpiredFileRecord>, sqlx::Error> {
        // Mirror the DB: each call returns the next batch and removes the
        // rows, so the driver's pagination loop terminates after the
        // backlog is drained.
        let mut records = self.file_records.lock().await;
        let take = (limit as usize).min(records.len());
        Ok(records.drain(..take).collect())
    }

    async fn delete_files_by_keys(
        &self,
        keys: &[&str],
        _connection: Option<&mut PgConnection>,
    ) -> Result<u64, sqlx::Error> {
        let mut deleted = self.deleted_files.lock().await;
        deleted.extend(keys.iter().map(|&k| k.to_string()));
        Ok(keys.len() as u64)
    }
}

#[derive(Default, Clone)]
struct InMemoryOrphanStore {
    existing: Arc<HashSet<String>>,
}

impl InMemoryOrphanStore {
    fn with_existing(keys: &[&str]) -> Self {
        Self {
            existing: Arc::new(keys.iter().map(|s| s.to_string()).collect()),
        }
    }
}

#[async_trait]
impl OrphanStore for InMemoryOrphanStore {
    async fn filter_existing_keys(
        &self,
        keys: &[String],
        _connection: Option<&mut PgConnection>,
    ) -> Result<HashSet<String>, sqlx::Error> {
        Ok(keys
            .iter()
            .filter(|k| self.existing.contains(*k))
            .cloned()
            .collect())
    }

    async fn filter_existing_derivative_keys(
        &self,
        keys: &[String],
        _connection: Option<&mut PgConnection>,
    ) -> Result<HashSet<String>, sqlx::Error> {
        Ok(keys
            .iter()
            .filter(|k| {
                derivative_key_to_main_prefix(k)
                    .map(|prefix| {
                        // `prefix` is a SQL LIKE pattern ending in '%'.
                        let literal = prefix.trim_end_matches('%');
                        self.existing.iter().any(|main| main.starts_with(literal))
                    })
                    .unwrap_or(false)
            })
            .cloned()
            .collect())
    }
}

#[derive(Clone, Default)]
struct MockStorage {
    deleted: Arc<Mutex<Vec<String>>>,
    listed: Arc<Mutex<Vec<Vec<String>>>>,
    fail_keys: Arc<HashSet<String>>,
    not_found_keys: Arc<HashSet<String>>,
    /// Per-key last-modified overrides. Keys not present default to the
    /// Unix epoch so they are always older than the orphan-scan grace period.
    last_modified: Arc<HashMap<String, DateTime<Utc>>>,
}

impl MockStorage {
    fn with_listing(pages: Vec<Vec<String>>) -> Self {
        Self {
            listed: Arc::new(Mutex::new(pages)),
            ..Default::default()
        }
    }

    fn with_failed_keys(fail_keys: &[&str]) -> Self {
        Self {
            fail_keys: Arc::new(fail_keys.iter().map(|s| s.to_string()).collect()),
            ..Default::default()
        }
    }

    fn with_not_found_keys(not_found_keys: &[&str]) -> Self {
        Self {
            not_found_keys: Arc::new(not_found_keys.iter().map(|s| s.to_string()).collect()),
            ..Default::default()
        }
    }
}

#[async_trait]
impl ObjectStorage for MockStorage {
    async fn delete_object(&self, key: &str) -> Result<(), AppError> {
        if self.fail_keys.contains(key) {
            return Err(AppError::ExternalService(format!(
                "mock delete failed for {}",
                key
            )));
        }
        if self.not_found_keys.contains(key) {
            return Ok(());
        }
        self.deleted.lock().await.push(key.to_string());
        Ok(())
    }

    async fn list_objects(
        &self,
        prefix: Option<&str>,
        _continuation_token: Option<&str>,
        _max_keys: i32,
    ) -> Result<ListObjectsResult, AppError> {
        let mut listed = self.listed.lock().await;
        let page = if listed.is_empty() {
            Vec::new()
        } else {
            listed.remove(0)
        };
        let keys: Vec<String> = page
            .clone()
            .into_iter()
            .filter(|key| prefix.is_none_or(|p| key.starts_with(p)))
            .collect();
        let objects: Vec<ListedObject> = keys
            .iter()
            .map(|key| ListedObject {
                key: key.clone(),
                last_modified: self
                    .last_modified
                    .get(key)
                    .copied()
                    .or(Some(DateTime::UNIX_EPOCH)),
            })
            .collect();
        // Empty pages terminate pagination so prefix-scoped tests can feed
        // distinct pages to files/, thumbnails/, and previews/.
        let next_token = if keys.is_empty() || listed.is_empty() {
            None
        } else {
            Some("next".to_string())
        };
        Ok(ListObjectsResult {
            keys,
            objects,
            next_continuation_token: next_token,
        })
    }
}

fn test_retention_config() -> RetentionConfig {
    RetentionConfig {
        message_retention_days: 0,
        file_retention_days: 30,
    }
}

fn test_orphan_config() -> RetentionJobConfig {
    RetentionJobConfig {
        orphan_scan_enabled: true,
        orphan_scan_interval_hours: 24,
        orphan_scan_page_size: 10,
        orphan_scan_page_delay_ms: 1,
        orphan_scan_min_age_seconds: 300,
    }
}

#[test]
fn spawn_retention_job_accepts_expected_arguments() {
    // Compile-time check that the public spawn API matches the expected signature.
    let _: fn(
        PgPool,
        crate::storage::S3Client,
        RetentionJobConfig,
        CancellationToken,
    ) -> tokio::task::JoinHandle<()> = spawn_retention_job;
}

fn file_record(key: &str) -> ExpiredFileRecord {
    ExpiredFileRecord {
        id: Uuid::new_v4(),
        uploader_id: Uuid::new_v4(),
        key: key.to_string(),
        thumbnail_key: None,
    }
}

fn preview_key(record: &ExpiredFileRecord) -> String {
    format!("previews/{}/{}.jpg", record.uploader_id, record.id)
}

#[tokio::test]
async fn retention_cleanup_deletes_db_rows_when_s3_succeeds() {
    let records = vec![file_record("a"), file_record("b")];
    let expected_previews: HashSet<String> = records.iter().map(preview_key).collect();

    let store = InMemoryRetentionStore {
        file_records: Arc::new(Mutex::new(records)),
        ..Default::default()
    };
    let storage = MockStorage::default();

    let stats = run_retention_cleanup_with_store(&store, &storage, test_retention_config())
        .await
        .unwrap();

    assert_eq!(stats.files_deleted, 2);
    assert_eq!(stats.file_delete_errors, 0);
    assert_eq!(store.deleted_files.lock().await.as_slice(), &["a", "b"]);

    let deleted: HashSet<String> = storage.deleted.lock().await.iter().cloned().collect();
    assert!(deleted.contains("a"));
    assert!(deleted.contains("b"));
    assert!(expected_previews.is_subset(&deleted));
    assert_eq!(deleted.len(), 4);
}

#[tokio::test]
async fn retention_cleanup_preserves_db_rows_when_s3_fails() {
    let records = vec![file_record("a"), file_record("b")];
    let expected_previews: HashSet<String> = records.iter().map(preview_key).collect();

    let store = InMemoryRetentionStore {
        file_records: Arc::new(Mutex::new(records)),
        ..Default::default()
    };
    let storage = MockStorage::with_failed_keys(&["b"]);

    let stats = run_retention_cleanup_with_store(&store, &storage, test_retention_config())
        .await
        .unwrap();

    assert_eq!(stats.files_deleted, 1);
    assert_eq!(stats.file_delete_errors, 1);
    assert_eq!(store.deleted_files.lock().await.as_slice(), &["a"]);

    let deleted: HashSet<String> = storage.deleted.lock().await.iter().cloned().collect();
    assert!(deleted.contains("a"));
    assert!(!deleted.contains("b"));
    assert!(expected_previews.is_subset(&deleted));
    assert_eq!(deleted.len(), 3);
}

#[tokio::test]
async fn retention_cleanup_deletes_db_rows_when_s3_not_found() {
    let records = vec![file_record("a"), file_record("b")];
    let expected_previews: HashSet<String> = records.iter().map(preview_key).collect();

    let store = InMemoryRetentionStore {
        file_records: Arc::new(Mutex::new(records)),
        ..Default::default()
    };
    let storage = MockStorage::with_not_found_keys(&["b"]);

    let stats = run_retention_cleanup_with_store(&store, &storage, test_retention_config())
        .await
        .unwrap();

    assert_eq!(stats.files_deleted, 2);
    assert_eq!(stats.file_delete_errors, 0);
    assert_eq!(store.deleted_files.lock().await.as_slice(), &["a", "b"]);

    let deleted: HashSet<String> = storage.deleted.lock().await.iter().cloned().collect();
    assert!(deleted.contains("a"));
    assert!(!deleted.contains("b"));
    assert!(expected_previews.is_subset(&deleted));
    assert_eq!(deleted.len(), 3);
}

#[tokio::test]
async fn retention_cleanup_deletes_thumbnail_and_preview() {
    let mut record = file_record("files/u/1.txt");
    record.thumbnail_key = Some("thumbnails/u/1.jpg".to_string());
    let expected_preview = preview_key(&record);

    let store = InMemoryRetentionStore {
        file_records: Arc::new(Mutex::new(vec![record.clone()])),
        ..Default::default()
    };
    let storage = MockStorage::default();

    let stats = run_retention_cleanup_with_store(&store, &storage, test_retention_config())
        .await
        .unwrap();

    assert_eq!(stats.files_deleted, 1);
    assert_eq!(stats.file_delete_errors, 0);
    assert_eq!(
        store.deleted_files.lock().await.as_slice(),
        &["files/u/1.txt"]
    );

    let deleted: HashSet<String> = storage.deleted.lock().await.iter().cloned().collect();
    assert!(deleted.contains("files/u/1.txt"));
    assert!(deleted.contains("thumbnails/u/1.jpg"));
    assert!(deleted.contains(&expected_preview));
    assert_eq!(deleted.len(), 3);
}

#[tokio::test]
async fn retention_cleanup_deletes_row_when_derivative_fails() {
    let mut record = file_record("files/u/1.txt");
    record.thumbnail_key = Some("thumbnails/u/1.jpg".to_string());
    let expected_preview = preview_key(&record);

    let store = InMemoryRetentionStore {
        file_records: Arc::new(Mutex::new(vec![record.clone()])),
        ..Default::default()
    };
    // Thumbnail delete fails, primary and preview succeed.
    let storage = MockStorage::with_failed_keys(&["thumbnails/u/1.jpg"]);

    let stats = run_retention_cleanup_with_store(&store, &storage, test_retention_config())
        .await
        .unwrap();

    // The primary object is gone, so the files row must be removed even
    // though the derivative delete failed.
    assert_eq!(stats.files_deleted, 1);
    assert_eq!(stats.file_delete_errors, 1);
    assert_eq!(
        store.deleted_files.lock().await.as_slice(),
        &["files/u/1.txt"]
    );

    let deleted: HashSet<String> = storage.deleted.lock().await.iter().cloned().collect();
    assert!(deleted.contains("files/u/1.txt"));
    assert!(deleted.contains(&expected_preview));
    assert!(!deleted.contains("thumbnails/u/1.jpg"));
    assert_eq!(deleted.len(), 2);
}

#[tokio::test]
async fn orphan_scan_deletes_only_unreferenced_keys() {
    let store = InMemoryOrphanStore::with_existing(&["files/a", "files/c"]);
    let storage = MockStorage::with_listing(vec![vec![
        "files/a".to_string(),
        "files/b".to_string(),
        "files/c".to_string(),
    ]]);

    let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
        .await
        .unwrap();

    assert_eq!(stats.objects_scanned, 3);
    assert_eq!(stats.pages_scanned, 3);
    assert_eq!(stats.orphans_deleted, 1);
    assert_eq!(stats.orphan_delete_errors, 0);
    assert_eq!(storage.deleted.lock().await.as_slice(), &["files/b"]);
}

#[tokio::test]
async fn orphan_scan_continues_on_delete_failure() {
    let store = InMemoryOrphanStore::default();
    let storage = MockStorage {
        listed: Arc::new(Mutex::new(vec![vec![
            "files/a".to_string(),
            "files/b".to_string(),
        ]])),
        fail_keys: Arc::new(["files/b".to_string()].into_iter().collect()),
        ..Default::default()
    };

    let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
        .await
        .unwrap();

    assert_eq!(stats.objects_scanned, 2);
    assert_eq!(stats.pages_scanned, 3);
    assert_eq!(stats.orphans_deleted, 1);
    assert_eq!(stats.orphan_delete_errors, 1);
    assert_eq!(storage.deleted.lock().await.as_slice(), &["files/a"]);
}

#[tokio::test]
async fn orphan_scan_deletes_orphans_across_multiple_pages() {
    let store = InMemoryOrphanStore::with_existing(&["files/a", "files/c"]);
    let storage = MockStorage::with_listing(vec![
        vec!["files/a".to_string(), "files/b".to_string()],
        vec!["files/c".to_string(), "files/d".to_string()],
    ]);

    let mut config = test_orphan_config();
    config.orphan_scan_page_delay_ms = 0;

    let stats = run_orphan_scan_with_store(&store, &storage, &config)
        .await
        .unwrap();

    assert_eq!(stats.objects_scanned, 4);
    assert_eq!(stats.pages_scanned, 4);
    assert_eq!(stats.orphans_deleted, 2);
    assert_eq!(stats.orphan_delete_errors, 0);

    let mut deleted = storage.deleted.lock().await.clone();
    deleted.sort();
    assert_eq!(deleted, vec!["files/b", "files/d"]);
}

#[tokio::test]
async fn orphan_scan_respects_files_prefix() {
    let store = InMemoryOrphanStore::default();
    let storage = MockStorage::with_listing(vec![vec![
        "files/orphan.txt".to_string(),
        "other-bucket-object".to_string(),
        "logs/debug.log".to_string(),
    ]]);

    let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
        .await
        .unwrap();

    assert_eq!(stats.objects_scanned, 1);
    assert_eq!(stats.pages_scanned, 3);
    assert_eq!(stats.orphans_deleted, 1);
    assert_eq!(
        storage.deleted.lock().await.as_slice(),
        &["files/orphan.txt"]
    );
}

#[tokio::test]
async fn orphan_scan_deletes_unreferenced_thumbnail_objects() {
    let store = InMemoryOrphanStore::with_existing(&["files/u/1.txt"]);
    let storage = MockStorage::with_listing(vec![
        vec![],
        vec![
            "thumbnails/u/1.jpg".to_string(),
            "thumbnails/u/2.jpg".to_string(),
        ],
        vec![],
    ]);

    let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
        .await
        .unwrap();

    assert_eq!(stats.objects_scanned, 2);
    assert_eq!(stats.pages_scanned, 4);
    assert_eq!(stats.orphans_deleted, 1);
    assert_eq!(stats.orphan_delete_errors, 0);
    assert_eq!(
        storage.deleted.lock().await.as_slice(),
        &["thumbnails/u/2.jpg"]
    );
}

#[tokio::test]
async fn orphan_scan_deletes_unreferenced_preview_objects() {
    let store = InMemoryOrphanStore::with_existing(&["files/u/1.txt"]);
    let storage = MockStorage::with_listing(vec![
        vec![],
        vec![],
        vec![
            "previews/u/1.jpg".to_string(),
            "previews/u/3.jpg".to_string(),
        ],
    ]);

    let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
        .await
        .unwrap();

    assert_eq!(stats.objects_scanned, 2);
    assert_eq!(stats.pages_scanned, 3);
    assert_eq!(stats.orphans_deleted, 1);
    assert_eq!(stats.orphan_delete_errors, 0);
    assert_eq!(
        storage.deleted.lock().await.as_slice(),
        &["previews/u/3.jpg"]
    );
}

#[tokio::test]
async fn orphan_scan_skips_recent_objects_to_protect_in_flight_uploads() {
    let store = InMemoryOrphanStore::default();
    let storage = MockStorage {
        listed: Arc::new(Mutex::new(vec![vec![
            "files/orphan.txt".to_string(),
            "files/recent.txt".to_string(),
        ]])),
        last_modified: Arc::new(
            [("files/recent.txt".to_string(), Utc::now())]
                .into_iter()
                .collect(),
        ),
        ..Default::default()
    };

    let stats = run_orphan_scan_with_store(&store, &storage, &test_orphan_config())
        .await
        .unwrap();

    assert_eq!(stats.objects_scanned, 2);
    assert_eq!(stats.pages_scanned, 3);
    assert_eq!(stats.orphans_deleted, 1);
    assert_eq!(stats.orphan_delete_errors, 0);
    assert_eq!(
        storage.deleted.lock().await.as_slice(),
        &["files/orphan.txt"]
    );
}

#[tokio::test]
async fn orphan_scan_clamps_zero_min_age_to_safe_floor() {
    let store = InMemoryOrphanStore::default();
    let storage = MockStorage {
        listed: Arc::new(Mutex::new(vec![vec!["files/orphan.txt".to_string()]])),
        last_modified: Arc::new(
            [("files/orphan.txt".to_string(), Utc::now())]
                .into_iter()
                .collect(),
        ),
        ..Default::default()
    };

    let mut config = test_orphan_config();
    config.orphan_scan_min_age_seconds = 0;

    let stats = run_orphan_scan_with_store(&store, &storage, &config)
        .await
        .unwrap();

    assert_eq!(stats.objects_scanned, 1);
    assert_eq!(stats.pages_scanned, 3);
    assert_eq!(
        stats.orphans_deleted, 0,
        "recent object must not be deleted when min_age is clamped"
    );
    assert!(storage.deleted.lock().await.is_empty());
}
