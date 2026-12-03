//! Resume a task's sealed artifact in the origin's private node directory.
use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmesh_core::{
    ARTIFACT_CHUNK_BYTES as CHUNK_BYTES, ErrorCode, MAX_ARTIFACT_BYTES as MAX_BYTES, MeshError,
};
use hmesh_security::{atomic_write, secure_directory, sha256_hex, write_private_new};
use hmesh_transport::Client;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_CHECKPOINT_BYTES: u64 = 2048;
pub use hmesh_core::ARTIFACT_DELIVERY_FEATURE as FEATURE;

pub fn manifest_path(request: Uuid) -> String {
    format!("/local/requests/{request}/artifacts")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Snapshot {
    request_id: Uuid,
    task_id: Uuid,
    attempt_id: Uuid,
    artifact_id: String,
    size_bytes: u32,
    sha256: String,
}

#[derive(Deserialize)]
struct Manifest {
    request_id: Uuid,
    task_id: Uuid,
    attempt_id: Uuid,
    state: String,
    artifacts: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    artifact_id: String,
    state: String,
    size_bytes: Option<u32>,
    sha256: Option<String>,
}

#[derive(Deserialize)]
struct Chunk {
    request_id: Uuid,
    task_id: Uuid,
    attempt_id: Uuid,
    artifact_id: String,
    state: String,
    size_bytes: Option<u32>,
    offset: Option<u32>,
    next_offset: Option<u32>,
    data_base64: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    snapshot: Snapshot,
    offset: u32,
}

#[derive(Serialize)]
pub struct Downloaded {
    #[serde(flatten)]
    snapshot: Snapshot,
    output: PathBuf,
    resumed_from: u32,
    verified: bool,
    staging_cleared: bool,
}

pub async fn download(
    client: &Client,
    node: &Path,
    request: Uuid,
    artifact: &str,
    output: &Path,
) -> Result<Downloaded> {
    if !is_digest(artifact) {
        return Err(MeshError::input(
            "expected the artifact ID from the request's sealed manifest",
        )
        .into());
    }
    let cache = Cache::acquire(node, request, artifact)?;
    match retrieve(client, &cache, request, artifact, output).await {
        Ok(mut downloaded) => {
            downloaded.staging_cleared = cache.clear().is_ok();
            Ok(downloaded)
        }
        Err(error) => {
            if should_discard(&error) {
                cache
                    .clear()
                    .context("could not clear private artifact staging after rejection")?;
            }
            Err(error)
        }
    }
}

async fn retrieve(
    client: &Client,
    cache: &Cache,
    request: Uuid,
    artifact: &str,
    output: &Path,
) -> Result<Downloaded> {
    let path = manifest_path(request);
    let snapshot = read_snapshot(client, &path, request, artifact).await?;
    let output = checked_destination(output)?;
    let (mut part, mut checkpoint) = cache.open(&snapshot)?;
    let resumed_from = checkpoint.offset;
    while checkpoint.offset < snapshot.size_bytes {
        let offset = checkpoint.offset;
        let page: Chunk = client
            .get(&format!("{path}?artifact_id={artifact}&offset={offset}"))
            .await?;
        let bytes = page.validate(&snapshot, offset)?;
        part.write_all(&bytes)?;
        part.sync_data()?;
        checkpoint.offset += bytes.len() as u32;
        cache.save(&checkpoint)?;
    }
    part.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::with_capacity(snapshot.size_bytes as usize);
    part.take(u64::from(snapshot.size_bytes) + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() != snapshot.size_bytes as usize || sha256_hex(&bytes) != snapshot.sha256 {
        return Err(rejected("downloaded bytes do not match the sealed artifact digest").into());
    }
    if read_snapshot(client, &path, request, artifact).await? != snapshot {
        return Err(rejected("sealed artifact changed before delivery").into());
    }
    publish(&output, &bytes)?;
    Ok(Downloaded {
        snapshot,
        output,
        resumed_from,
        verified: true,
        staging_cleared: false,
    })
}

async fn read_snapshot(
    client: &Client,
    path: &str,
    request: Uuid,
    artifact: &str,
) -> Result<Snapshot> {
    let manifest: Manifest = client.get(path).await?;
    if manifest.request_id != request || manifest.state != "completion_snapshot" {
        return Err(rejected("no sealed completion snapshot for this request").into());
    }
    let mut matches = manifest
        .artifacts
        .into_iter()
        .filter(|item| item.artifact_id == artifact);
    let entry = matches.next().ok_or_else(|| {
        MeshError::new(
            ErrorCode::PermissionDenied,
            "artifact is missing or no longer authorized",
        )
    })?;
    if matches.next().is_some() {
        return Err(rejected("artifact manifest contains an ambiguous ID").into());
    }
    ensure_available(&entry.state)?;
    let (Some(size_bytes), Some(sha256)) = (entry.size_bytes, entry.sha256) else {
        return Err(rejected("sealed manifest has no artifact size or digest").into());
    };
    if size_bytes > MAX_BYTES || !is_digest(&sha256) {
        return Err(rejected("manifest has an invalid artifact size or digest").into());
    }
    Ok(Snapshot {
        request_id: request,
        task_id: manifest.task_id,
        attempt_id: manifest.attempt_id,
        artifact_id: entry.artifact_id,
        size_bytes,
        sha256,
    })
}

impl Chunk {
    fn validate(self, snapshot: &Snapshot, offset: u32) -> Result<Vec<u8>> {
        if self.request_id != snapshot.request_id
            || self.task_id != snapshot.task_id
            || self.attempt_id != snapshot.attempt_id
            || self.artifact_id != snapshot.artifact_id
        {
            return Err(rejected("download chunk belongs to a different snapshot").into());
        }
        ensure_available(&self.state)?;
        let length = CHUNK_BYTES.min(snapshot.size_bytes - offset);
        let next = offset + length;
        if self.size_bytes != Some(snapshot.size_bytes)
            || self.offset != Some(offset)
            || self.next_offset != (next < snapshot.size_bytes).then_some(next)
        {
            return Err(rejected("download chunk has an inconsistent offset or size").into());
        }
        let bytes = self
            .data_base64
            .and_then(|value| STANDARD.decode(value).ok())
            .filter(|bytes| bytes.len() == length as usize)
            .ok_or_else(|| rejected("download chunk has an invalid payload"))?;
        Ok(bytes)
    }
}

fn ensure_available(state: &str) -> hmesh_core::Result<()> {
    match state {
        "available" => Ok(()),
        "purged_by_owner" => Err(rejected("owner purged the artifact body")),
        "expired" => Err(rejected("artifact body has expired")),
        "snapshot_corrupt" => Err(rejected("sealed artifact is corrupt")),
        _ => Err(rejected("sealed artifact body is unavailable")),
    }
}

fn rejected(message: &str) -> MeshError {
    MeshError::new(ErrorCode::TaskConflict, message)
}

fn should_discard(error: &anyhow::Error) -> bool {
    error.downcast_ref::<MeshError>().is_some_and(|error| {
        matches!(
            error.code,
            ErrorCode::TaskConflict
                | ErrorCode::PermissionDenied
                | ErrorCode::Unauthenticated
                | ErrorCode::TaskUnknown
                | ErrorCode::InvalidInput
        )
    })
}

fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

struct Cache {
    part: PathBuf,
    checkpoint: PathBuf,
    // Use a stable lock inode so deleting or replacing cache contents cannot race a second CLI.
    _lock: File,
}

impl Cache {
    fn acquire(node: &Path, request: Uuid, artifact: &str) -> Result<Self> {
        let root = node.join("artifact-downloads");
        match fs::create_dir(&root) {
            Ok(()) => secure_directory(&root)?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let metadata = fs::symlink_metadata(&root)?;
        if !metadata.is_dir() || is_link(&metadata) {
            bail!("artifact staging root must be a private node directory");
        }
        let key = root.join(format!("{request}-{artifact}"));
        let lock_path = key.with_extension("lock");
        check_regular_or_absent(&lock_path)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.try_lock()
            .context("this artifact already has a download in progress")?;
        Ok(Self {
            part: key.with_extension("part"),
            checkpoint: key.with_extension("json"),
            _lock: lock,
        })
    }

    fn open(&self, snapshot: &Snapshot) -> Result<(File, Checkpoint)> {
        check_regular_or_absent(&self.checkpoint)?;
        check_regular_or_absent(&self.part)?;
        let checkpoint = match File::open(&self.checkpoint) {
            Ok(file) => {
                serde_json::from_reader::<_, Checkpoint>(file.take(MAX_CHECKPOINT_BYTES + 1))
                    .map_err(|_| rejected("private download checkpoint is invalid"))?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A crash may have created the body before saving its first checkpoint.
                self.clear()?;
                write_private_new(&self.part, &[])?;
                let initial = Checkpoint {
                    snapshot: snapshot.clone(),
                    offset: 0,
                };
                self.save(&initial)?;
                initial
            }
            Err(error) => return Err(error.into()),
        };
        let offset = checkpoint.offset;
        if checkpoint.snapshot != *snapshot
            || offset > snapshot.size_bytes
            || (offset != snapshot.size_bytes && offset % CHUNK_BYTES != 0)
        {
            return Err(
                rejected("private download checkpoint does not match the sealed manifest").into(),
            );
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.part)
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    anyhow::Error::from(rejected("private download body is missing"))
                } else {
                    error.into()
                }
            })?;
        let stored_bytes = file.metadata()?.len();
        if stored_bytes < u64::from(offset) {
            return Err(rejected("private download body is shorter than its checkpoint").into());
        }
        if stored_bytes > u64::from(offset) {
            file.set_len(u64::from(offset))?;
        }
        file.seek(SeekFrom::Start(u64::from(offset)))?;
        Ok((file, checkpoint))
    }

    fn save(&self, checkpoint: &Checkpoint) -> Result<()> {
        atomic_write(&self.checkpoint, &serde_json::to_vec(checkpoint)?)
    }

    fn clear(&self) -> Result<()> {
        for path in [&self.part, &self.checkpoint] {
            if let Err(error) = fs::remove_file(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(error.into());
            }
        }
        Ok(())
    }
}

fn check_regular_or_absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && !is_link(&metadata) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => bail!("artifact staging path is not a regular node file"),
    }
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn checked_destination(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .context("download output must name a file")?;
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let destination = fs::canonicalize(parent)
        .context("download output directory is unavailable")?
        .join(name);
    match fs::symlink_metadata(&destination) {
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "download output already exists; choose a different file",
        )
        .into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(destination),
        Err(error) => Err(error.into()),
    }
}

fn publish(output: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp =
        tempfile::NamedTempFile::new_in(output.parent().context("missing output directory")?)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(output)
        .map_err(|error| error.error)
        .context("could not publish download without overwriting its destination")?;
    Ok(())
}
