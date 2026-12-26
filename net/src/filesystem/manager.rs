//! <https://fs.spec.whatwg.org/>

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use crossbeam_channel::{Receiver, Sender, unbounded};
use ipc_messages::content::{Command, EventLoopId, FetchResponse};
use ipc_messages::filesystem::{
    FileReference, FileSystemError, FileSystemHandleKind, FileSystemReplyTarget, FileSystemRequest,
    FileSystemSyncReply, FileSystemTask, FileSystemTaskValue, FileSystemWriteChunk,
    FileSystemWriteData, Locator, SerializedBlob, SerializedBlobPart, SignedLocator,
};
use ipc_messages::safe_passing_of_structured_data::SerializedRecord;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use verification::TLATracer;

use crate::backend::FetchReplySender;

const LOCK_OPEN: u8 = 0;
const LOCK_SHARED: u8 = 1;
const LOCK_EXCLUSIVE: u8 = 2;

/// The largest file the bucket file system stores until storage quotas exist.
const MAX_FILE_SIZE: u64 = 64 * 1024 * 1024;
/// The largest chunk read from or streamed to content at once.
const STREAM_CHUNK_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone)]
struct Entry {
    id: u64,
    storage_key: String,
    kind: FileSystemHandleKind,
    name: String,
    path: Vec<String>,
    parent: Option<u64>,
    present: bool,
    version: u64,
    last_modified_ms: i64,
    lock: u8,
    shared_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedEntry {
    id: u64,
    parent: Option<u64>,
    name: String,
    kind: FileSystemHandleKind,
    version: u64,
    last_modified_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedTable {
    next_entry_id: u64,
    entries: Vec<PersistedEntry>,
}

#[derive(Debug, Clone)]
struct WritableState {
    entry: u64,
    env: EventLoopId,
    content_process: Uuid,
    storage_key: String,
    swap_path: PathBuf,
    seek_offset: u64,
    open: bool,
}

#[derive(Debug, Clone)]
struct AccessState {
    entry: u64,
    env: EventLoopId,
    content_process: Uuid,
    storage_key: String,
    cursor: u64,
    open: bool,
}

#[derive(Debug, Clone)]
enum StreamSegment {
    Bytes {
        data: Vec<u8>,
        position: usize,
    },
    File {
        entry: u64,
        version: u64,
        offset: u64,
        length: u64,
    },
}

#[derive(Debug, Clone)]
struct ReadState {
    content_process: Uuid,
    env: EventLoopId,
    storage_key: String,
    reply: FileSystemReplyTarget,
    segments: Vec<StreamSegment>,
    segment_index: usize,
    locked_entries: Vec<u64>,
    fatal: Option<FileSystemError>,
}

#[derive(Debug, Clone)]
struct IteratorState {
    content_process: Uuid,
    env: EventLoopId,
    storage_key: String,
    directory: u64,
    remaining: Vec<u64>,
}

struct PendingFileRequest {
    request: FileSystemRequest,
    sequence: u64,
}

pub(crate) struct BlobFetchRequest {
    pub(crate) request_id: Uuid,
    pub(crate) content_process: Uuid,
    pub(crate) storage_key: String,
    pub(crate) blob: SerializedBlob,
    pub(crate) final_url: String,
    pub(crate) content_type: String,
    pub(crate) reply: FetchReplySender,
}

struct CopyJob {
    content_process: Uuid,
    storage_key: String,
    entries: Vec<u64>,
    reply: Sender<Result<SerializedRecord, FileSystemError>>,
    join: Option<JoinHandle<()>>,
}

struct WriteCopyJob {
    content_process: Uuid,
    stream_id: u64,
    entries: Vec<u64>,
    reply: FileSystemReplyTarget,
    call: u64,
    join: Option<JoinHandle<()>>,
}

enum WriteChunkOutcome {
    Settled(Result<(), FileSystemError>),
    Pending,
}

enum WriteSegment {
    Bytes(Vec<u8>),
    File {
        entry: u64,
        offset: u64,
        length: u64,
    },
}

enum BlobReadSegment {
    Bytes(Vec<u8>),
    File {
        file: fs::File,
        start: u64,
        length: u64,
    },
}

pub(crate) enum ManagerCommand {
    Request {
        request: FileSystemRequest,
        sequence: u64,
    },
    Barrier(u64),
    ReleaseBarrier(u64),
    RegisterContentProcess(Uuid),
    AuthorizeStorageKey {
        content_process: Uuid,
        storage_key: String,
    },
    CopyForStorage {
        sequence: u64,
        content_process: Uuid,
        storage_key: String,
        record: SerializedRecord,
        reply: Sender<Result<SerializedRecord, FileSystemError>>,
    },
    CopyFinished {
        job_id: u64,
        result: Result<SerializedRecord, FileSystemError>,
    },
    WriteCopyFinished {
        job_id: u64,
        result: Result<u64, FileSystemError>,
    },
    ReadBlobForFetch {
        request: BlobFetchRequest,
    },
    BlobReadFinished {
        job_id: u64,
    },
    SetTracer(TLATracer),
    Shutdown,
}

pub(crate) struct FileSystemHandle {
    sender: Option<Sender<ManagerCommand>>,
    join: Option<JoinHandle<()>>,
}

#[derive(Clone)]
pub(crate) struct FileSystemCopyHandle {
    sender: Sender<ManagerCommand>,
}

impl FileSystemCopyHandle {
    pub(crate) fn copy_record_for_storage(
        &self,
        sequence: u64,
        content_process: Uuid,
        storage_key: String,
        record: &SerializedRecord,
    ) -> Result<SerializedRecord, FileSystemError> {
        let (reply, receiver) = unbounded();
        if let Err(error) = self.sender.send(ManagerCommand::CopyForStorage {
            sequence,
            content_process,
            storage_key,
            record: record.clone(),
            reply,
        }) {
            log::error!("failed to send file system copy request: {error}");
            if let Err(send_error) = self.sender.send(ManagerCommand::ReleaseBarrier(sequence)) {
                log::error!("failed to release file system copy barrier: {send_error}");
            }
            return Err(FileSystemError::new(
                "UnknownError",
                "the file system is unavailable",
            ));
        }
        receiver.recv().unwrap_or_else(|error| {
            log::error!("file system copy reply failed: {error}");
            Err(FileSystemError::new(
                "UnknownError",
                "the file system manager did not answer",
            ))
        })
    }

    pub(crate) fn release_barrier(&self, sequence: u64) {
        if sequence == 0 {
            return;
        }
        if let Err(error) = self.sender.send(ManagerCommand::ReleaseBarrier(sequence)) {
            log::error!("failed to release file system copy barrier: {error}");
        }
    }
}

impl FileSystemHandle {
    pub(crate) fn spawn(root: PathBuf) -> Self {
        let (sender, receiver) = unbounded::<ManagerCommand>();
        let root_for_thread = root.clone();
        let command_sender = sender.clone();
        let join = std::thread::Builder::new()
            .name(String::from("filesystem-manager"))
            .spawn(move || run_manager(root_for_thread, receiver, command_sender));
        match join {
            Ok(join) => Self {
                sender: Some(sender),
                join: Some(join),
            },
            Err(error) => {
                log::error!("failed to spawn file system manager thread: {error}");
                Self {
                    sender: None,
                    join: None,
                }
            }
        }
    }

    pub(crate) fn read_blob_for_fetch(&self, request: BlobFetchRequest) -> Result<(), String> {
        let Some(sender) = &self.sender else {
            return Err(String::from("the file system is unavailable"));
        };
        sender
            .send(ManagerCommand::ReadBlobForFetch { request })
            .map_err(|error| format!("failed to send blob fetch to file system manager: {error}"))
    }

    pub(crate) fn handle_request(&self, request: FileSystemRequest, sequence: u64) {
        let Some(sender) = &self.sender else {
            return;
        };
        if let Err(error) = sender.send(ManagerCommand::Request { request, sequence }) {
            log::error!("failed to send file system request to manager thread: {error}");
        }
    }

    pub(crate) fn begin_barrier(&self, sequence: u64) {
        let Some(sender) = &self.sender else {
            return;
        };
        if let Err(error) = sender.send(ManagerCommand::Barrier(sequence)) {
            log::error!("failed to send file system barrier: {error}");
        }
    }

    pub(crate) fn register_content_process(&self, content_process: Uuid) {
        let Some(sender) = &self.sender else {
            return;
        };
        if let Err(error) = sender.send(ManagerCommand::RegisterContentProcess(content_process)) {
            log::error!("failed to register file system content process: {error}");
        }
    }

    pub(crate) fn authorize_storage_key(&self, content_process: Uuid, storage_key: String) {
        let Some(sender) = &self.sender else {
            return;
        };
        if let Err(error) = sender.send(ManagerCommand::AuthorizeStorageKey {
            content_process,
            storage_key,
        }) {
            log::error!("failed to authorize file system storage key: {error}");
        }
    }

    pub(crate) fn copy_handle(&self) -> Option<FileSystemCopyHandle> {
        self.sender.as_ref().map(|sender| FileSystemCopyHandle {
            sender: sender.clone(),
        })
    }

    pub(crate) fn set_tracer(&self, tracer: TLATracer) {
        let Some(sender) = &self.sender else {
            return;
        };
        if let Err(error) = sender.send(ManagerCommand::SetTracer(tracer)) {
            log::error!("failed to send file system tracer update to manager thread: {error}");
        }
    }

    pub(crate) fn shutdown(&mut self) {
        if let Some(sender) = self.sender.take()
            && let Err(error) = sender.send(ManagerCommand::Shutdown)
        {
            log::error!("failed to send file system manager shutdown: {error}");
        }
        if let Some(join) = self.join.take()
            && let Err(error) = join.join()
        {
            log::error!("file system manager thread panicked: {error:?}");
        }
    }
}

impl Drop for FileSystemHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_manager(
    root: PathBuf,
    receiver: Receiver<ManagerCommand>,
    command_sender: Sender<ManagerCommand>,
) {
    let signing_key = load_or_create_signing_key(&root);
    let run_nonce = random_bytes::<32>();
    let mut manager = FileSystemManager::new(root, signing_key, run_nonce, command_sender);
    while let Ok(command) = receiver.recv() {
        match command {
            ManagerCommand::Request { request, sequence } => {
                if manager.is_blocked(sequence) {
                    manager
                        .blocked_requests
                        .push(PendingFileRequest { request, sequence });
                } else {
                    manager.begin_touched();
                    manager.handle_request(request);
                    manager.assert_invariants();
                }
            }
            ManagerCommand::Barrier(sequence) => {
                manager.pending_barriers.insert(sequence);
            }
            ManagerCommand::ReleaseBarrier(sequence) => {
                manager.pending_barriers.remove(&sequence);
                manager.process_unblocked_requests();
            }
            ManagerCommand::RegisterContentProcess(content_process) => {
                manager.register_content_process(content_process)
            }
            ManagerCommand::AuthorizeStorageKey {
                content_process,
                storage_key,
            } => manager.authorize_storage_key(content_process, storage_key),
            ManagerCommand::CopyForStorage {
                sequence,
                content_process,
                storage_key,
                record,
                reply,
            } => {
                manager.begin_touched();
                manager.copy_record_for_storage(
                    sequence,
                    content_process,
                    &storage_key,
                    record,
                    reply,
                );
                manager.assert_invariants();
                manager.pending_barriers.remove(&sequence);
                manager.process_unblocked_requests();
            }
            ManagerCommand::CopyFinished { job_id, result } => {
                manager.begin_touched();
                manager.finish_copy(job_id, result);
                manager.assert_invariants();
            }
            ManagerCommand::WriteCopyFinished { job_id, result } => {
                manager.begin_touched();
                manager.finish_write_copy(job_id, result);
                manager.assert_invariants();
            }
            ManagerCommand::ReadBlobForFetch { request } => {
                manager.begin_touched();
                manager.read_blob_for_fetch(request);
                manager.assert_invariants();
            }
            ManagerCommand::BlobReadFinished { job_id } => {
                manager.begin_touched();
                manager.finish_blob_read(job_id);
                manager.assert_invariants();
            }
            ManagerCommand::SetTracer(tracer) => manager.set_tracer(tracer),
            ManagerCommand::Shutdown => break,
        }
    }
    for (_, job) in manager.copy_jobs.drain() {
        if let Some(join) = job.join
            && let Err(error) = join.join()
        {
            log::error!("file system copy worker panicked: {error:?}");
        }
    }
    for (_, job) in manager.write_copy_jobs.drain() {
        if let Some(join) = job.join
            && let Err(error) = join.join()
        {
            log::error!("file system write copy worker panicked: {error:?}");
        }
    }
    for (_, join) in manager.blob_read_jobs.drain() {
        if let Err(error) = join.join() {
            log::error!("file system blob read worker panicked: {error:?}");
        }
    }
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    if let Err(error) = getrandom::getrandom(&mut bytes) {
        panic!("failed to obtain OS randomness for the file system key: {error}");
    }
    bytes
}

fn load_or_create_signing_key(root: &Path) -> [u8; 32] {
    let directory = root.join("filesystem");
    if let Err(error) = fs::create_dir_all(&directory) {
        log::error!("failed to create file system directory: {error}");
    }
    let path = directory.join("signing-key");
    match fs::read(&path) {
        Ok(bytes) if bytes.len() == 32 => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Err(error) = fs::set_permissions(&path, fs::Permissions::from_mode(0o600)) {
                    log::error!("failed to restrict file system signing key permissions: {error}");
                }
            }
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            key
        }
        _ => {
            let key = random_bytes::<32>();
            write_private_atomic(&directory, &path, &key);
            key
        }
    }
}

fn write_private_atomic(directory: &Path, path: &Path, bytes: &[u8]) {
    let temporary = directory.join(format!(".signing-key.{}.tmp", Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> std::io::Result<()> {
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if let Err(error) = result {
        log::error!("failed to store file system signing key: {error}");
        if let Err(remove_error) = fs::remove_file(&temporary)
            && remove_error.kind() != std::io::ErrorKind::NotFound
        {
            log::error!("failed to remove temporary signing key: {remove_error}");
        }
    }
}

fn hmac_sha256(key: &[u8; 32], message: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    key_block[..key.len()].copy_from_slice(key);
    let mut inner_pad = [0x36u8; BLOCK_SIZE];
    let mut outer_pad = [0x5cu8; BLOCK_SIZE];
    for index in 0..BLOCK_SIZE {
        inner_pad[index] ^= key_block[index];
        outer_pad[index] ^= key_block[index];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(message);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_digest);
    let digest = outer.finalize();
    let mut output = [0u8; 32];
    output.copy_from_slice(&digest);
    output
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left_byte, right_byte) in left.iter().zip(right.iter()) {
        difference |= left_byte ^ right_byte;
    }
    difference == 0
}

fn send_stream_task(reply: &FileSystemReplyTarget, task: FileSystemTask) -> bool {
    if let Err(error) = reply.content_command_sender.send(Command::FileSystemTask {
        document_id: reply.document_id,
        task,
    }) {
        log::error!("failed to send file system stream task to content: {error}");
        return false;
    }
    true
}

fn valid_file_name(name: &str) -> bool {
    // A valid file name is a string that is not an empty string, is not equal
    // to "." or "..", and does not contain '/' or any other character used as
    // path separator on the underlying platform.
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

fn storage_key_directory(root: &Path, storage_key: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(storage_key.as_bytes());
    let digest = hasher.finalize();
    let name: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    root.join("filesystem").join(name)
}

fn read_file_range_in_chunks(
    file: &mut fs::File,
    offset: u64,
    length: u64,
) -> Result<Vec<u8>, FileSystemError> {
    if length > MAX_FILE_SIZE {
        return Err(FileSystemError::new(
            "NotReadableError",
            "the read range is too large",
        ));
    }
    let file_length = file
        .metadata()
        .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?
        .len();
    let start = offset.min(file_length);
    let end = offset.saturating_add(length).min(file_length);
    let total = end.saturating_sub(start);
    if total == 0 {
        return Ok(Vec::new());
    }
    let total = usize::try_from(total)
        .map_err(|_| FileSystemError::new("NotReadableError", "the read range is too large"))?;
    file.seek(SeekFrom::Start(start))
        .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
    let mut output = Vec::with_capacity(total.min(STREAM_CHUNK_SIZE));
    let mut remaining = total;
    let mut buffer = [0u8; STREAM_CHUNK_SIZE];
    while remaining > 0 {
        let want = remaining.min(STREAM_CHUNK_SIZE);
        let read = file
            .read(&mut buffer[..want])
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        if read == 0 {
            break;
        }
        output.extend_from_slice(&buffer[..read]);
        remaining -= read;
    }
    Ok(output)
}

fn read_open_file_range(
    mut file: fs::File,
    start: u64,
    length: u64,
) -> Result<Vec<u8>, FileSystemError> {
    if length == 0 {
        return Ok(Vec::new());
    }
    let length = usize::try_from(length)
        .map_err(|_| FileSystemError::new("NotReadableError", "the read range is too large"))?;
    file.seek(SeekFrom::Start(start))
        .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
    let mut data = vec![0u8; length];
    file.read_exact(&mut data)
        .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
    Ok(data)
}

fn read_blob_segments(segments: Vec<BlobReadSegment>) -> Result<Vec<u8>, FileSystemError> {
    let mut bytes = Vec::new();
    for segment in segments {
        match segment {
            BlobReadSegment::Bytes(data) => bytes.extend_from_slice(&data),
            BlobReadSegment::File {
                file,
                start,
                length,
            } => {
                let data = read_open_file_range(file, start, length)?;
                if bytes.len().saturating_add(data.len()) as u64 > MAX_FILE_SIZE {
                    return Err(FileSystemError::new(
                        "QuotaExceededError",
                        "the blob exceeds the file size limit",
                    ));
                }
                bytes.extend_from_slice(&data);
            }
        }
    }
    Ok(bytes)
}

fn format_file_system_error(error: &FileSystemError) -> String {
    format!("{}: {}", error.name, error.message)
}

fn copy_blob_in_chunks(
    blob: &SerializedBlob,
    handles: &mut HashMap<u64, fs::File>,
) -> Result<SerializedBlob, FileSystemError> {
    let mut parts = Vec::new();
    for part in &blob.parts {
        match part {
            SerializedBlobPart::Bytes(data) => {
                parts.push(SerializedBlobPart::Bytes(data.clone()));
            }
            SerializedBlobPart::File {
                reference,
                offset,
                length,
            } => {
                let Some(file) = handles.get_mut(&reference.entry) else {
                    return Err(FileSystemError::new(
                        "NotReadableError",
                        "the file was removed",
                    ));
                };
                let data = read_file_range_in_chunks(file, *offset, *length)?;
                parts.push(SerializedBlobPart::Bytes(data));
            }
        }
    }
    Ok(SerializedBlob {
        media_type: blob.media_type.clone(),
        parts,
    })
}

fn copy_record_in_chunks(
    record: &SerializedRecord,
    handles: &mut HashMap<u64, fs::File>,
) -> Result<SerializedRecord, FileSystemError> {
    match record {
        SerializedRecord::Blob(blob) => {
            Ok(SerializedRecord::Blob(copy_blob_in_chunks(blob, handles)?))
        }
        SerializedRecord::File {
            blob,
            name,
            last_modified,
        } => Ok(SerializedRecord::File {
            blob: copy_blob_in_chunks(blob, handles)?,
            name: name.clone(),
            last_modified: *last_modified,
        }),
        SerializedRecord::Map(entries) => {
            let mut copied = Vec::with_capacity(entries.len());
            for (key, value) in entries {
                copied.push((
                    copy_record_in_chunks(key, handles)?,
                    copy_record_in_chunks(value, handles)?,
                ));
            }
            Ok(SerializedRecord::Map(copied))
        }
        SerializedRecord::Set(entries) => {
            let mut copied = Vec::with_capacity(entries.len());
            for entry in entries {
                copied.push(copy_record_in_chunks(entry, handles)?);
            }
            Ok(SerializedRecord::Set(copied))
        }
        SerializedRecord::Array { length, properties } => {
            let mut copied = Vec::with_capacity(properties.len());
            for (key, value) in properties {
                copied.push((key.clone(), copy_record_in_chunks(value, handles)?));
            }
            Ok(SerializedRecord::Array {
                length: *length,
                properties: copied,
            })
        }
        SerializedRecord::Object(properties) => {
            let mut copied = Vec::with_capacity(properties.len());
            for (key, value) in properties {
                copied.push((key.clone(), copy_record_in_chunks(value, handles)?));
            }
            Ok(SerializedRecord::Object(copied))
        }
        SerializedRecord::Error {
            name,
            message,
            stack,
            cause,
        } => {
            let cause = match cause {
                Some(cause) => Some(Box::new(copy_record_in_chunks(cause, handles)?)),
                None => None,
            };
            Ok(SerializedRecord::Error {
                name: name.clone(),
                message: message.clone(),
                stack: stack.clone(),
                cause,
            })
        }
        SerializedRecord::PlatformObject {
            interface_name,
            fields,
        } => {
            let mut copied = HashMap::with_capacity(fields.len());
            for (key, value) in fields {
                copied.insert(key.clone(), copy_record_in_chunks(value, handles)?);
            }
            Ok(SerializedRecord::PlatformObject {
                interface_name: interface_name.clone(),
                fields: copied,
            })
        }
        other => Ok(other.clone()),
    }
}

fn net_file_system_value_token(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("v{hash:016x}")
}

fn write_blob_parts_in_chunks(
    mut swap: fs::File,
    segments: &[WriteSegment],
    handles: &mut HashMap<u64, fs::File>,
    start: u64,
    old_size: u64,
    mut trace_chunks: Option<(TLATracer, String, u64)>,
) -> Result<u64, FileSystemError> {
    swap.seek(SeekFrom::Start(start))
        .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
    let mut cursor = start;
    let mut buffer = [0u8; STREAM_CHUNK_SIZE];
    for segment in segments {
        match segment {
            WriteSegment::Bytes(data) => {
                for chunk in data.chunks(STREAM_CHUNK_SIZE) {
                    swap.write_all(chunk).map_err(|error| {
                        FileSystemError::new("UnknownError", &error.to_string())
                    })?;
                    cursor = cursor.saturating_add(chunk.len() as u64);
                }
            }
            WriteSegment::File {
                entry,
                offset,
                length,
            } => {
                let Some(file) = handles.get_mut(entry) else {
                    return Err(FileSystemError::new(
                        "NotReadableError",
                        "the file was removed",
                    ));
                };
                let file_length = file
                    .metadata()
                    .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?
                    .len();
                let begin = (*offset).min(file_length);
                let end = (*offset).saturating_add(*length).min(file_length);
                let mut remaining = end.saturating_sub(begin);
                file.seek(SeekFrom::Start(begin)).map_err(|error| {
                    FileSystemError::new("NotReadableError", &error.to_string())
                })?;
                while remaining > 0 {
                    let want = remaining.min(STREAM_CHUNK_SIZE as u64) as usize;
                    let read = file.read(&mut buffer[..want]).map_err(|error| {
                        FileSystemError::new("NotReadableError", &error.to_string())
                    })?;
                    if read == 0 {
                        break;
                    }
                    swap.write_all(&buffer[..read]).map_err(|error| {
                        FileSystemError::new("UnknownError", &error.to_string())
                    })?;
                    if let Some((tracer, environment, stream_id)) = trace_chunks.as_mut()
                        && tracer.is_enabled()
                    {
                        tracer.log_with_location(
                            None,
                            "WriteCopyChunk",
                            vec![
                                environment.clone(),
                                stream_id.to_string(),
                                net_file_system_value_token(&buffer[..read]),
                            ],
                            file!(),
                            line!(),
                        );
                    }
                    cursor = cursor.saturating_add(read as u64);
                    remaining -= read as u64;
                }
            }
        }
    }
    swap.set_len(old_size.max(cursor))
        .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
    Ok(cursor)
}

struct FileSystemManager {
    root: PathBuf,
    signing_key: [u8; 32],
    run_nonce: [u8; 32],
    command_sender: Sender<ManagerCommand>,
    authorized_storage_keys: HashMap<Uuid, HashSet<String>>,
    entries: HashMap<u64, Entry>,
    path_ids: HashMap<(String, Vec<String>), u64>,
    children: HashMap<u64, BTreeMap<String, u64>>,
    next_entry_id: u64,
    writables: HashMap<u64, WritableState>,
    accesses: HashMap<u64, AccessState>,
    streams: HashMap<(Uuid, EventLoopId, u64), ReadState>,
    iterators: HashMap<(Uuid, EventLoopId, u64), IteratorState>,
    next_stream_id: u64,
    next_access_id: u64,
    next_copy_job_id: u64,
    next_write_job_id: u64,
    next_blob_read_job_id: u64,
    ensured_storage_keys: HashMap<String, u64>,
    touched_entries: HashSet<u64>,
    pending_barriers: BTreeSet<u64>,
    blocked_requests: Vec<PendingFileRequest>,
    copy_jobs: HashMap<u64, CopyJob>,
    write_copy_jobs: HashMap<u64, WriteCopyJob>,
    blob_read_jobs: HashMap<u64, JoinHandle<()>>,
    tracer: TLATracer,
}

impl FileSystemManager {
    fn new(
        root: PathBuf,
        signing_key: [u8; 32],
        run_nonce: [u8; 32],
        command_sender: Sender<ManagerCommand>,
    ) -> Self {
        let next_entry_id = fs::read_to_string(root.join("filesystem").join("next-entry-id"))
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
            .unwrap_or(1);
        Self {
            root,
            signing_key,
            run_nonce,
            command_sender,
            authorized_storage_keys: HashMap::new(),
            entries: HashMap::new(),
            path_ids: HashMap::new(),
            children: HashMap::new(),
            next_entry_id,
            writables: HashMap::new(),
            accesses: HashMap::new(),
            streams: HashMap::new(),
            iterators: HashMap::new(),
            next_stream_id: 1,
            next_access_id: 1,
            next_copy_job_id: 1,
            next_write_job_id: 1,
            next_blob_read_job_id: 1,
            ensured_storage_keys: HashMap::new(),
            touched_entries: HashSet::new(),
            pending_barriers: BTreeSet::new(),
            blocked_requests: Vec::new(),
            copy_jobs: HashMap::new(),
            write_copy_jobs: HashMap::new(),
            blob_read_jobs: HashMap::new(),
            tracer: TLATracer::new("FileSystem", "formal-web:net", None),
        }
    }

    fn set_tracer(&mut self, tracer: TLATracer) {
        self.tracer = tracer;
    }

    fn begin_touched(&mut self) {
        self.touched_entries.clear();
    }

    fn touch(&mut self, entry_id: u64) {
        self.touched_entries.insert(entry_id);
    }

    fn is_blocked(&self, sequence: u64) -> bool {
        self.pending_barriers
            .first()
            .is_some_and(|barrier| *barrier < sequence)
    }

    fn process_unblocked_requests(&mut self) {
        loop {
            let Some(position) = self
                .blocked_requests
                .iter()
                .position(|pending| !self.is_blocked(pending.sequence))
            else {
                return;
            };
            let pending = self.blocked_requests.remove(position);
            self.begin_touched();
            self.handle_request(pending.request);
            self.assert_invariants();
        }
    }

    #[track_caller]
    fn trace_event(&mut self, event: &str, args: Vec<String>) {
        if !self.tracer.is_enabled() {
            return;
        }
        let location = Location::caller();
        self.tracer
            .log_with_location(None, event, args, location.file(), location.line());
    }

    fn register_content_process(&mut self, content_process: Uuid) {
        self.authorized_storage_keys
            .entry(content_process)
            .or_default();
    }

    fn authorize_storage_key(&mut self, content_process: Uuid, storage_key: String) {
        self.authorized_storage_keys
            .entry(content_process)
            .or_default()
            .insert(storage_key);
    }

    fn storage_key_is_authorized(&self, content_process: Uuid, storage_key: &str) -> bool {
        self.authorized_storage_keys
            .get(&content_process)
            .is_some_and(|keys| keys.contains(storage_key))
    }

    fn root_string(&self, storage_key: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(storage_key.as_bytes());
        let digest = hasher.finalize();
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn signing_bytes(&self, locator: &Locator) -> Result<Vec<u8>, FileSystemError> {
        let payload = postcard::to_allocvec(locator).map_err(|error| {
            log::error!("failed to serialize file system locator for signing: {error}");
            FileSystemError::new(
                "UnknownError",
                "the file system locator could not be signed",
            )
        })?;
        let mut message = Vec::with_capacity(8 + payload.len());
        message.extend_from_slice(b"locator\0");
        message.extend_from_slice(&payload);
        Ok(hmac_sha256(&self.signing_key, &message).to_vec())
    }

    fn sign_locator(&self, locator: Locator) -> Result<SignedLocator, FileSystemError> {
        let signature = self.signing_bytes(&locator)?;
        Ok(SignedLocator { locator, signature })
    }

    fn verify_locator(&self, signed: &SignedLocator) -> bool {
        match self.signing_bytes(&signed.locator) {
            Ok(expected) => constant_time_eq(&expected, &signed.signature),
            Err(_) => false,
        }
    }

    fn reference_signature(&self, entry: &Entry, version: u64) -> [u8; 32] {
        let mut message = Vec::with_capacity(16 + 32 + entry.storage_key.len() + 16);
        message.extend_from_slice(b"file-reference\0");
        message.extend_from_slice(&self.run_nonce);
        message.extend_from_slice(&(entry.storage_key.len() as u64).to_le_bytes());
        message.extend_from_slice(entry.storage_key.as_bytes());
        message.extend_from_slice(&entry.id.to_le_bytes());
        message.extend_from_slice(&version.to_le_bytes());
        hmac_sha256(&self.signing_key, &message)
    }

    fn sign_reference(&self, entry: &Entry, version: u64) -> FileReference {
        FileReference {
            entry: entry.id,
            version,
            signature: self.reference_signature(entry, version).to_vec(),
        }
    }

    fn verify_reference(&self, entry: &Entry, reference: &FileReference) -> bool {
        let expected = self.reference_signature(entry, reference.version);
        constant_time_eq(&expected, &reference.signature)
    }

    fn next_entry_id_path(&self) -> PathBuf {
        self.root.join("filesystem").join("next-entry-id")
    }

    fn store_next_entry_id(&self) {
        let path = self.next_entry_id_path();
        let Some(directory) = path.parent() else {
            return;
        };
        if let Err(error) = fs::create_dir_all(directory) {
            log::error!("failed to create file system directory: {error}");
            return;
        }
        let temporary = directory.join(format!(".next-entry-id.{}.tmp", Uuid::new_v4()));
        let result = (|| -> std::io::Result<()> {
            fs::write(&temporary, self.next_entry_id.to_string())?;
            fs::rename(&temporary, &path)?;
            Ok(())
        })();
        if let Err(error) = result {
            log::error!("failed to store file system next entry id: {error}");
            if let Err(remove_error) = fs::remove_file(&temporary)
                && remove_error.kind() != std::io::ErrorKind::NotFound
            {
                log::error!("failed to remove temporary next entry id file: {remove_error}");
            }
        }
    }

    fn storage_table_path(&self, storage_key: &str) -> PathBuf {
        storage_key_directory(&self.root, storage_key).join("table.json")
    }

    fn storage_files_directory(&self, storage_key: &str) -> PathBuf {
        storage_key_directory(&self.root, storage_key).join("files")
    }

    fn entry_data_path(&self, entry: &Entry) -> PathBuf {
        self.storage_files_directory(&entry.storage_key)
            .join(entry.id.to_string())
    }

    fn save_table(&self, storage_key: &str) {
        let directory = storage_key_directory(&self.root, storage_key);
        if let Err(error) = fs::create_dir_all(&directory) {
            log::error!("failed to create file system storage directory: {error}");
            return;
        }
        let mut entries: Vec<PersistedEntry> = self
            .entries
            .values()
            .filter(|entry| entry.storage_key == storage_key && entry.present)
            .map(|entry| PersistedEntry {
                id: entry.id,
                parent: entry.parent,
                name: entry.name.clone(),
                kind: entry.kind,
                version: entry.version,
                last_modified_ms: entry.last_modified_ms,
            })
            .collect();
        entries.sort_by_key(|entry| entry.id);
        let table = PersistedTable {
            next_entry_id: self.next_entry_id,
            entries,
        };
        let bytes = match serde_json::to_vec(&table) {
            Ok(bytes) => bytes,
            Err(error) => {
                log::error!("failed to serialize file system entry table: {error}");
                return;
            }
        };
        let path = self.storage_table_path(storage_key);
        let temporary = directory.join(format!(".table.{}.tmp", Uuid::new_v4()));
        let result = (|| -> std::io::Result<()> {
            fs::write(&temporary, bytes)?;
            fs::rename(&temporary, &path)?;
            Ok(())
        })();
        if let Err(error) = result {
            log::error!("failed to store file system entry table: {error}");
            if let Err(remove_error) = fs::remove_file(&temporary)
                && remove_error.kind() != std::io::ErrorKind::NotFound
            {
                log::error!("failed to remove temporary entry table: {remove_error}");
            }
        }
    }

    fn insert_entry_indexes(&mut self, entry: &Entry) {
        if !entry.present {
            return;
        }
        self.path_ids
            .insert((entry.storage_key.clone(), entry.path.clone()), entry.id);
        if let Some(parent) = entry.parent {
            self.children
                .entry(parent)
                .or_default()
                .insert(entry.name.clone(), entry.id);
        }
    }

    fn remove_entry_indexes(&mut self, entry: &Entry) {
        self.path_ids
            .remove(&(entry.storage_key.clone(), entry.path.clone()));
        if let Some(parent) = entry.parent
            && let Some(children) = self.children.get_mut(&parent)
        {
            children.remove(&entry.name);
        }
        self.children.remove(&entry.id);
    }

    fn ensure_storage_key(&mut self, storage_key: &str) -> Result<u64, FileSystemError> {
        if let Some(root_id) = self.ensured_storage_keys.get(storage_key) {
            return Ok(*root_id);
        }
        let directory = storage_key_directory(&self.root, storage_key);
        fs::create_dir_all(directory.join("files"))
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        let table_path = self.storage_table_path(storage_key);
        let mut loaded_root = None;
        if let Ok(bytes) = fs::read(&table_path) {
            match serde_json::from_slice::<PersistedTable>(&bytes) {
                Ok(table) => {
                    let mut persisted = table.entries;
                    persisted.sort_by_key(|entry| entry.id);
                    let mut max_id = 0u64;
                    for persisted_entry in persisted {
                        max_id = max_id.max(persisted_entry.id);
                        let path = match persisted_entry.parent {
                            None => vec![String::new()],
                            Some(parent_id) => match self.entries.get(&parent_id) {
                                Some(parent) => {
                                    let mut path = parent.path.clone();
                                    path.push(persisted_entry.name.clone());
                                    path
                                }
                                None => continue,
                            },
                        };
                        let entry = Entry {
                            id: persisted_entry.id,
                            storage_key: storage_key.to_owned(),
                            kind: persisted_entry.kind,
                            name: persisted_entry.name,
                            path,
                            parent: persisted_entry.parent,
                            present: true,
                            version: persisted_entry.version,
                            last_modified_ms: persisted_entry.last_modified_ms,
                            lock: LOCK_OPEN,
                            shared_count: 0,
                        };
                        self.insert_entry_indexes(&entry);
                        if entry.parent.is_none() {
                            loaded_root = Some(entry.id);
                        }
                        self.entries.insert(entry.id, entry);
                    }
                    let previous_next = self.next_entry_id;
                    self.next_entry_id =
                        self.next_entry_id.max(table.next_entry_id).max(max_id + 1);
                    if self.next_entry_id != previous_next {
                        self.store_next_entry_id();
                    }
                }
                Err(error) => {
                    log::error!("failed to parse file system entry table: {error}");
                }
            }
        }
        let root_id = match loaded_root {
            Some(root_id) => root_id,
            None => {
                let root_id = self.next_entry_id;
                self.next_entry_id += 1;
                let root_entry = Entry {
                    id: root_id,
                    storage_key: storage_key.to_owned(),
                    kind: FileSystemHandleKind::Directory,
                    name: String::new(),
                    path: vec![String::new()],
                    parent: None,
                    present: true,
                    version: 0,
                    last_modified_ms: now_ms(),
                    lock: LOCK_OPEN,
                    shared_count: 0,
                };
                self.insert_entry_indexes(&root_entry);
                self.entries.insert(root_id, root_entry);
                self.store_next_entry_id();
                self.save_table(storage_key);
                root_id
            }
        };
        self.ensured_storage_keys
            .insert(storage_key.to_owned(), root_id);
        Ok(root_id)
    }

    fn locate_path(&self, storage_key: &str, path: &[String]) -> Option<u64> {
        self.path_ids
            .get(&(storage_key.to_owned(), path.to_vec()))
            .copied()
            .filter(|id| self.entries.get(id).is_some_and(|entry| entry.present))
    }

    fn child_named(&self, parent: u64, name: &str) -> Option<u64> {
        self.children
            .get(&parent)
            .and_then(|children| children.get(name).copied())
            .filter(|id| self.entries.get(id).is_some_and(|entry| entry.present))
    }

    fn children_of(&self, parent: u64) -> Vec<u64> {
        self.children
            .get(&parent)
            .map(|children| children.values().copied().collect())
            .unwrap_or_default()
    }

    fn descendant_locked(&self, entry_id: u64) -> bool {
        let Some(entry) = self.entries.get(&entry_id) else {
            return false;
        };
        if entry.lock != LOCK_OPEN {
            return true;
        }
        if entry.kind == FileSystemHandleKind::Directory {
            return self
                .children_of(entry_id)
                .into_iter()
                .any(|child| self.descendant_locked(child));
        }
        false
    }

    /// <https://fs.spec.whatwg.org/#file-entry-lock-take>
    fn file_entry_lock_take(&mut self, entry_id: u64, exclusive: bool) -> bool {
        let success = {
            let Some(entry) = self.entries.get_mut(&entry_id) else {
                return false;
            };
            // Note: `exclusive` is true for the spec's "exclusive" value and false
            // for "shared".
            // Step 1: Let lock be the file’s lock.
            // Step 2: Let count be the file’s shared lock count.
            // Step 3: If value is "exclusive":
            if exclusive {
                // Step 3.1: If lock is "open":
                if entry.lock == LOCK_OPEN {
                    // Step 3.1.1: Set lock to "taken-exclusive".
                    entry.lock = LOCK_EXCLUSIVE;
                    // Step 3.1.2: Return "success".
                    true
                } else {
                    // Step 5: Return "failure".
                    false
                }
            // Step 4: If value is "shared":
            // Step 4.1: If lock is "open":
            } else if entry.lock == LOCK_OPEN {
                // Step 4.1.1: Set lock to "taken-shared".
                entry.lock = LOCK_SHARED;
                // Step 4.1.2: Set count to 1.
                entry.shared_count = 1;
                // Step 4.1.3: Return "success".
                true
            // Step 4.2: Otherwise, if lock is "taken-shared":
            } else if entry.lock == LOCK_SHARED {
                // Step 4.2.1: Increase count by 1.
                entry.shared_count += 1;
                // Step 4.2.2: Return "success".
                true
            } else {
                // Step 5: Return "failure".
                false
            }
        };
        if success {
            self.touch(entry_id);
        }
        success
    }

    /// <https://fs.spec.whatwg.org/#file-entry-lock-release>
    fn file_entry_lock_release(&mut self, entry_id: u64) {
        if let Some(entry) = self.entries.get_mut(&entry_id) {
            // Step 1: Let lock be the file’s associated lock.
            // Step 2: Let count be the file’s shared lock count.
            // Step 3: If lock is "taken-shared":
            if entry.lock == LOCK_SHARED {
                // Step 3.1: Decrease count by 1.
                entry.shared_count = entry.shared_count.saturating_sub(1);
                // Step 3.2: If count is 0, set lock to "open".
                if entry.shared_count == 0 {
                    entry.lock = LOCK_OPEN;
                }
            } else {
                // Step 4: Otherwise, set lock to "open".
                entry.lock = LOCK_OPEN;
            }
        }
        self.touch(entry_id);
    }

    fn send_task(&mut self, reply: &FileSystemReplyTarget, task: FileSystemTask) {
        if let Err(error) = reply.content_command_sender.send(Command::FileSystemTask {
            document_id: reply.document_id,
            task,
        }) {
            log::error!("failed to send file system task to content: {error}");
        }
    }

    fn settle(
        &mut self,
        reply: &FileSystemReplyTarget,
        call: u64,
        result: Result<FileSystemTaskValue, FileSystemError>,
    ) {
        self.send_task(reply, FileSystemTask::Settle { call, result });
    }

    fn release_environment(&mut self, content_process: Uuid, env: EventLoopId) {
        let writable_ids: Vec<u64> = self
            .writables
            .iter()
            .filter(|(_, state)| state.content_process == content_process && state.env == env)
            .map(|(id, _)| *id)
            .collect();
        for id in writable_ids {
            self.drop_writable(id);
        }
        let access_ids: Vec<u64> = self
            .accesses
            .iter()
            .filter(|(_, state)| {
                state.open && state.content_process == content_process && state.env == env
            })
            .map(|(id, _)| *id)
            .collect();
        for id in access_ids {
            if let Some(state) = self.accesses.remove(&id) {
                self.file_entry_lock_release(state.entry);
            }
        }
        let stream_keys: Vec<_> = self
            .streams
            .iter()
            .filter(|(_, state)| state.content_process == content_process && state.env == env)
            .map(|(key, _)| *key)
            .collect();
        for key in stream_keys {
            if let Some(mut state) = self.streams.remove(&key) {
                self.release_read_locks(&mut state);
            }
        }
        self.iterators
            .retain(|_, state| !(state.content_process == content_process && state.env == env));
    }

    fn release_content_process(&mut self, content_process: Uuid) {
        let mut environments = HashSet::new();
        for state in self.writables.values() {
            if state.content_process == content_process {
                environments.insert(state.env);
            }
        }
        for state in self.accesses.values() {
            if state.content_process == content_process {
                environments.insert(state.env);
            }
        }
        for state in self.streams.values() {
            if state.content_process == content_process {
                environments.insert(state.env);
            }
        }
        for state in self.iterators.values() {
            if state.content_process == content_process {
                environments.insert(state.env);
            }
        }
        for env in environments {
            self.release_environment(content_process, env);
        }
        let writable_ids: Vec<u64> = self
            .writables
            .iter()
            .filter(|(_, state)| state.content_process == content_process)
            .map(|(id, _)| *id)
            .collect();
        for id in writable_ids {
            self.drop_writable(id);
        }
        let access_ids: Vec<u64> = self
            .accesses
            .iter()
            .filter(|(_, state)| state.content_process == content_process)
            .map(|(id, _)| *id)
            .collect();
        for id in access_ids {
            if let Some(state) = self.accesses.remove(&id) {
                self.file_entry_lock_release(state.entry);
            }
        }
        self.streams
            .retain(|_, state| state.content_process != content_process);
        self.iterators
            .retain(|_, state| state.content_process != content_process);
        let copy_job_ids: Vec<u64> = self
            .copy_jobs
            .iter()
            .filter(|(_, job)| job.content_process == content_process)
            .map(|(id, _)| *id)
            .collect();
        for job_id in copy_job_ids {
            if let Some(job) = self.copy_jobs.remove(&job_id) {
                for entry in job.entries {
                    self.file_entry_lock_release(entry);
                }
            }
        }
        let write_job_ids: Vec<u64> = self
            .write_copy_jobs
            .iter()
            .filter(|(_, job)| job.content_process == content_process)
            .map(|(id, _)| *id)
            .collect();
        for job_id in write_job_ids {
            if let Some(job) = self.write_copy_jobs.remove(&job_id) {
                for entry in job.entries {
                    self.file_entry_lock_release(entry);
                }
            }
        }
        self.authorized_storage_keys.remove(&content_process);
    }

    fn drop_writable(&mut self, stream_id: u64) {
        if let Some(state) = self.writables.remove(&stream_id)
            && state.open
        {
            let entry = state.entry;
            if let Err(error) = fs::remove_file(&state.swap_path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                log::error!("failed to remove file system swap file: {error}");
            }
            self.file_entry_lock_release(entry);
        }
    }

    fn release_read_locks(&mut self, state: &mut ReadState) {
        for entry in state.locked_entries.drain(..) {
            self.file_entry_lock_release(entry);
        }
    }

    fn blob_bytes(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        blob: &SerializedBlob,
    ) -> Result<Vec<u8>, FileSystemError> {
        let mut bytes = Vec::new();
        for part in &blob.parts {
            match part {
                SerializedBlobPart::Bytes(data) => bytes.extend_from_slice(data),
                SerializedBlobPart::File {
                    reference,
                    offset,
                    length,
                } => {
                    let data = self.read_reference(
                        content_process,
                        storage_key,
                        reference,
                        *offset,
                        *length,
                    )?;
                    if bytes.len().saturating_add(data.len()) as u64 > MAX_FILE_SIZE {
                        return Err(FileSystemError::new(
                            "QuotaExceededError",
                            "the blob exceeds the file size limit",
                        ));
                    }
                    bytes.extend_from_slice(&data);
                }
            }
        }
        Ok(bytes)
    }

    fn open_reference_range(
        &self,
        content_process: Uuid,
        storage_key: &str,
        reference: &FileReference,
        offset: u64,
        length: u64,
    ) -> Result<(fs::File, u64, u64), FileSystemError> {
        if !self.storage_key_is_authorized(content_process, storage_key) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the storage key is not authorized",
            ));
        }
        let Some(entry) = self.entries.get(&reference.entry) else {
            return Err(FileSystemError::new(
                "NotReadableError",
                "the file was removed",
            ));
        };
        if entry.storage_key != storage_key {
            return Err(FileSystemError::new(
                "SecurityError",
                "the file reference belongs to another storage key",
            ));
        }
        if !self.storage_key_is_authorized(content_process, &entry.storage_key) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the file reference belongs to an unauthorized storage key",
            ));
        }
        if !self.verify_reference(entry, reference) {
            return Err(FileSystemError::new(
                "NotReadableError",
                "the file reference is not valid",
            ));
        }
        if !entry.present
            || entry.kind != FileSystemHandleKind::File
            || entry.version != reference.version
        {
            return Err(FileSystemError::new(
                "NotReadableError",
                "the file changed or was removed",
            ));
        }
        let path = self.entry_data_path(entry);
        let file = fs::File::open(&path)
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        let file_length = file
            .metadata()
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?
            .len();
        let start = offset.min(file_length);
        let end = offset.saturating_add(length).min(file_length);
        let read_length = end.saturating_sub(start);
        if read_length > MAX_FILE_SIZE {
            return Err(FileSystemError::new(
                "NotReadableError",
                "the read range is too large",
            ));
        }
        Ok((file, start, read_length))
    }

    fn read_reference(
        &self,
        content_process: Uuid,
        storage_key: &str,
        reference: &FileReference,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, FileSystemError> {
        let (file, start, read_length) =
            self.open_reference_range(content_process, storage_key, reference, offset, length)?;
        read_open_file_range(file, start, read_length)
    }

    fn prepare_blob_read(
        &self,
        content_process: Uuid,
        storage_key: &str,
        blob: &SerializedBlob,
    ) -> Result<Vec<BlobReadSegment>, FileSystemError> {
        let mut segments = Vec::with_capacity(blob.parts.len());
        for part in &blob.parts {
            match part {
                SerializedBlobPart::Bytes(data) => {
                    segments.push(BlobReadSegment::Bytes(data.clone()));
                }
                SerializedBlobPart::File {
                    reference,
                    offset,
                    length,
                } => {
                    let (file, start, read_length) = self.open_reference_range(
                        content_process,
                        storage_key,
                        reference,
                        *offset,
                        *length,
                    )?;
                    segments.push(BlobReadSegment::File {
                        file,
                        start,
                        length: read_length,
                    });
                }
            }
        }
        Ok(segments)
    }

    fn read_blob_for_fetch(&mut self, request: BlobFetchRequest) {
        let BlobFetchRequest {
            request_id,
            content_process,
            storage_key,
            blob,
            final_url,
            content_type,
            reply,
        } = request;
        let prepared = if !self.storage_key_is_authorized(content_process, &storage_key) {
            Err(FileSystemError::new(
                "SecurityError",
                "the storage key is not authorized",
            ))
        } else {
            match self.ensure_storage_key(&storage_key) {
                Ok(_) => self.prepare_blob_read(content_process, &storage_key, &blob),
                Err(error) => Err(error),
            }
        };
        let segments = match prepared {
            Ok(segments) => segments,
            Err(error) => {
                if let Err(send_error) =
                    reply.send((request_id, Err(format_file_system_error(&error))))
                {
                    log::error!("failed to send blob fetch error to net: {send_error}");
                }
                return;
            }
        };
        let job_id = self.next_blob_read_job_id;
        self.next_blob_read_job_id += 1;
        let command_sender = self.command_sender.clone();
        let worker_reply = reply.clone();
        let join = std::thread::Builder::new()
            .name(String::from("filesystem-blob-read"))
            .spawn(move || {
                let result = read_blob_segments(segments)
                    .map(|body| FetchResponse {
                        final_url,
                        status: 200,
                        content_type,
                        body,
                    })
                    .map_err(|error| format_file_system_error(&error));
                if let Err(error) = worker_reply.send((request_id, result)) {
                    log::error!("failed to send blob fetch response to net: {error}");
                }
                if let Err(error) = command_sender.send(ManagerCommand::BlobReadFinished { job_id })
                {
                    log::error!("failed to report file system blob read completion: {error}");
                }
            });
        match join {
            Ok(join) => {
                self.blob_read_jobs.insert(job_id, join);
            }
            Err(error) => {
                let message = format!("failed to spawn blob read worker: {error}");
                log::error!("{message}");
                if let Err(send_error) = reply.send((request_id, Err(message))) {
                    log::error!("failed to send blob fetch error to net: {send_error}");
                }
            }
        }
    }

    fn finish_blob_read(&mut self, job_id: u64) {
        let Some(join) = self.blob_read_jobs.remove(&job_id) else {
            return;
        };
        if let Err(error) = join.join() {
            log::error!("file system blob read worker panicked: {error:?}");
        }
    }

    fn collect_file_entries(
        &self,
        content_process: Uuid,
        storage_key: &str,
        record: &SerializedRecord,
        entries: &mut HashSet<u64>,
    ) -> Result<(), FileSystemError> {
        let check_blob =
            |blob: &SerializedBlob, entries: &mut HashSet<u64>| -> Result<(), FileSystemError> {
                for part in &blob.parts {
                    if let SerializedBlobPart::File { reference, .. } = part {
                        let Some(entry) = self.entries.get(&reference.entry) else {
                            return Err(FileSystemError::new(
                                "NotReadableError",
                                "the file was removed",
                            ));
                        };
                        if entry.storage_key != storage_key
                            || !self.storage_key_is_authorized(content_process, &entry.storage_key)
                        {
                            return Err(FileSystemError::new(
                                "SecurityError",
                                "the file reference belongs to another storage key",
                            ));
                        }
                        if !self.verify_reference(entry, reference) {
                            return Err(FileSystemError::new(
                                "NotReadableError",
                                "the file reference is not valid",
                            ));
                        }
                        if !entry.present
                            || entry.kind != FileSystemHandleKind::File
                            || entry.version != reference.version
                        {
                            return Err(FileSystemError::new(
                                "NotReadableError",
                                "the file changed or was removed",
                            ));
                        }
                        entries.insert(entry.id);
                    }
                }
                Ok(())
            };
        match record {
            SerializedRecord::Blob(blob) => check_blob(blob, entries)?,
            SerializedRecord::File { blob, .. } => check_blob(blob, entries)?,
            SerializedRecord::Map(entries_vec) => {
                for (key, value) in entries_vec {
                    self.collect_file_entries(content_process, storage_key, key, entries)?;
                    self.collect_file_entries(content_process, storage_key, value, entries)?;
                }
            }
            SerializedRecord::Set(items) => {
                for item in items {
                    self.collect_file_entries(content_process, storage_key, item, entries)?;
                }
            }
            SerializedRecord::Array { properties, .. } | SerializedRecord::Object(properties) => {
                for (_, value) in properties {
                    self.collect_file_entries(content_process, storage_key, value, entries)?;
                }
            }
            SerializedRecord::Error {
                cause: Some(cause), ..
            } => {
                self.collect_file_entries(content_process, storage_key, cause, entries)?;
            }
            SerializedRecord::PlatformObject { fields, .. } => {
                for value in fields.values() {
                    self.collect_file_entries(content_process, storage_key, value, entries)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn prepare_copy_locked(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        record: &SerializedRecord,
    ) -> Result<(Vec<u64>, HashMap<u64, fs::File>), FileSystemError> {
        if !self.storage_key_is_authorized(content_process, storage_key) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the storage key is not authorized",
            ));
        }
        self.ensure_storage_key(storage_key)?;
        let mut entry_ids = HashSet::new();
        self.collect_file_entries(content_process, storage_key, record, &mut entry_ids)?;
        if entry_ids.is_empty() {
            return Err(FileSystemError::new(
                "UnknownError",
                "the copy request holds no file reference",
            ));
        }
        let mut sorted_entries: Vec<u64> = entry_ids.into_iter().collect();
        sorted_entries.sort_unstable();
        // Step 3.2.3.7.1: Let dataBytes be the result of performing the read operation on data. If this throws an exception, reject p with that exception and abort these steps.
        // Note: The file reference bytes stay in net; the read runs in
        // bounded chunks off the file system queue while this holds a shared
        // lock on each source entry until the copy finishes.
        let mut locked = Vec::new();
        for entry_id in &sorted_entries {
            if !self.file_entry_lock_take(*entry_id, false) {
                for locked_entry in locked {
                    self.file_entry_lock_release(locked_entry);
                }
                return Err(FileSystemError::new(
                    "NotReadableError",
                    "the file is locked",
                ));
            }
            locked.push(*entry_id);
        }
        let mut handles = HashMap::new();
        for entry_id in &sorted_entries {
            let Some(entry) = self.entries.get(entry_id).cloned() else {
                for locked_entry in locked {
                    self.file_entry_lock_release(locked_entry);
                }
                return Err(FileSystemError::new(
                    "NotReadableError",
                    "the file was removed",
                ));
            };
            match fs::File::open(self.entry_data_path(&entry)) {
                Ok(file) => {
                    handles.insert(*entry_id, file);
                }
                Err(error) => {
                    for locked_entry in locked {
                        self.file_entry_lock_release(locked_entry);
                    }
                    return Err(FileSystemError::new("NotReadableError", &error.to_string()));
                }
            }
        }
        Ok((sorted_entries, handles))
    }

    fn copy_record_for_storage(
        &mut self,
        sequence: u64,
        content_process: Uuid,
        storage_key: &str,
        record: SerializedRecord,
        reply: Sender<Result<SerializedRecord, FileSystemError>>,
    ) {
        let prepared = self.prepare_copy_locked(content_process, storage_key, &record);
        let (entries, mut handles) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                if sequence != 0 {
                    self.pending_barriers.remove(&sequence);
                }
                if let Err(send_error) = reply.send(Err(error)) {
                    log::error!("failed to send file system copy error: {send_error}");
                }
                return;
            }
        };
        let job_id = self.next_copy_job_id;
        self.next_copy_job_id += 1;
        let sender = self.command_sender.clone();
        let join = match std::thread::Builder::new()
            .name(String::from("filesystem-copy"))
            .spawn(move || {
                let result = copy_record_in_chunks(&record, &mut handles);
                if let Err(error) = sender.send(ManagerCommand::CopyFinished { job_id, result }) {
                    log::error!("failed to report file system copy completion: {error}");
                }
            }) {
            Ok(join) => join,
            Err(error) => {
                for locked_entry in entries {
                    self.file_entry_lock_release(locked_entry);
                }
                if sequence != 0 {
                    self.pending_barriers.remove(&sequence);
                }
                if let Err(send_error) = reply.send(Err(FileSystemError::new(
                    "UnknownError",
                    &error.to_string(),
                ))) {
                    log::error!("failed to send file system copy error: {send_error}");
                }
                return;
            }
        };
        self.copy_jobs.insert(
            job_id,
            CopyJob {
                content_process,
                storage_key: storage_key.to_owned(),
                entries,
                reply,
                join: Some(join),
            },
        );
    }

    fn finish_copy(&mut self, job_id: u64, result: Result<SerializedRecord, FileSystemError>) {
        if job_id == 0 {
            return;
        }
        let Some(job) = self.copy_jobs.remove(&job_id) else {
            return;
        };
        for entry in job.entries {
            self.file_entry_lock_release(entry);
        }
        if let Some(join) = job.join
            && let Err(error) = join.join()
        {
            log::error!("file system copy worker panicked: {error:?}");
        }
        if let Err(error) = job.reply.send(result) {
            log::error!(
                "failed to send file system copy reply for process {} storage key {}: {error:?}",
                job.content_process,
                job.storage_key
            );
        }
    }

    fn assert_invariants(&mut self) {
        let touched = std::mem::take(&mut self.touched_entries);
        for entry_id in touched {
            let Some(entry) = self.entries.get(&entry_id) else {
                continue;
            };
            if !entry.present {
                assert!(
                    entry.lock == LOCK_OPEN && entry.shared_count == 0,
                    "LockedEntriesArePresent: locked entry {entry_id} is not present"
                );
                let open_writables = self
                    .writables
                    .values()
                    .filter(|state| state.open && state.entry == entry_id)
                    .count();
                let open_accesses = self
                    .accesses
                    .values()
                    .filter(|state| state.open && state.entry == entry_id)
                    .count();
                let copies = self
                    .copy_jobs
                    .values()
                    .filter(|job| job.entries.contains(&entry_id))
                    .count()
                    + self
                        .write_copy_jobs
                        .values()
                        .filter(|job| job.entries.contains(&entry_id))
                        .count();
                let reads = self
                    .streams
                    .values()
                    .filter(|state| state.locked_entries.contains(&entry_id))
                    .count();
                assert!(
                    open_writables == 0 && open_accesses == 0 && copies == 0 && reads == 0,
                    "LocksMatchHolders: absent entry {entry_id} has holders"
                );
                continue;
            }
            let open_writables = self
                .writables
                .values()
                .filter(|state| state.open && state.entry == entry_id)
                .count() as u32;
            let open_accesses = self
                .accesses
                .values()
                .filter(|state| state.open && state.entry == entry_id)
                .count();
            let copies = (self
                .copy_jobs
                .values()
                .filter(|job| job.entries.contains(&entry_id))
                .count()
                + self
                    .write_copy_jobs
                    .values()
                    .filter(|job| job.entries.contains(&entry_id))
                    .count()) as u32;
            let reads = self
                .streams
                .values()
                .filter(|state| state.locked_entries.contains(&entry_id))
                .count() as u32;
            match entry.lock {
                LOCK_OPEN => assert!(
                    open_writables == 0 && open_accesses == 0 && copies == 0 && reads == 0,
                    "LocksMatchHolders: open entry {entry_id} has holders"
                ),
                LOCK_SHARED => assert!(
                    open_accesses == 0
                        && open_writables + copies + reads == entry.shared_count
                        && entry.shared_count > 0,
                    "LocksMatchHolders: shared lock count does not match holders on entry {entry_id}"
                ),
                LOCK_EXCLUSIVE => assert!(
                    open_writables == 0 && copies == 0 && reads == 0 && open_accesses == 1,
                    "LocksMatchHolders: exclusive lock does not match its holder on entry {entry_id}"
                ),
                other => panic!("TypeOK: invalid lock state {other} on entry {entry_id}"),
            }
        }
    }

    fn handle_request(&mut self, request: FileSystemRequest) {
        match request {
            FileSystemRequest::GetDirectory {
                reply,
                call,
                content_process,
                env,
                storage_key,
            } => {
                if !self.storage_key_is_authorized(content_process, &storage_key) {
                    self.settle(
                        &reply,
                        call,
                        Err(FileSystemError::new(
                            "SecurityError",
                            "the storage key is not authorized",
                        )),
                    );
                    return;
                }
                self.trace_event("GetDirectorySteps", vec![env.to_string()]);
                let root = self.root_string(&storage_key);
                match self.ensure_storage_key(&storage_key) {
                    Ok(_) => {
                        let locator = match self.sign_locator(Locator {
                            kind: FileSystemHandleKind::Directory,
                            root,
                            path: vec![String::new()],
                        }) {
                            Ok(locator) => locator,
                            Err(error) => {
                                self.settle(&reply, call, Err(error));
                                return;
                            }
                        };
                        self.settle(&reply, call, Ok(FileSystemTaskValue::Handle(locator)));
                    }
                    Err(error) => self.settle(&reply, call, Err(error)),
                }
            }
            FileSystemRequest::GetFileHandle {
                reply,
                call,
                content_process,
                env,
                storage_key,
                locator,
                name,
                create,
            } => {
                let result =
                    self.get_file_handle(content_process, &storage_key, &locator, &name, create);
                let created_entry = result.as_ref().map(|(_, entry)| *entry).unwrap_or(0);
                self.trace_event(
                    "GetFileHandleSteps",
                    vec![env.to_string(), created_entry.to_string()],
                );
                self.settle(
                    &reply,
                    call,
                    result.map(|(locator, _)| FileSystemTaskValue::Handle(locator)),
                );
            }
            FileSystemRequest::GetDirectoryHandle {
                reply,
                call,
                content_process,
                env: _,
                storage_key,
                locator,
                name,
                create,
            } => {
                let result = self.get_directory_handle(
                    content_process,
                    &storage_key,
                    &locator,
                    &name,
                    create,
                );
                self.settle(
                    &reply,
                    call,
                    result.map(|(locator, _)| FileSystemTaskValue::Handle(locator)),
                );
            }
            FileSystemRequest::RemoveEntry {
                reply,
                call,
                content_process,
                env,
                storage_key,
                locator,
                name,
                recursive,
            } => {
                let result =
                    self.remove_entry(content_process, &storage_key, &locator, &name, recursive);
                self.trace_event("RemoveEntrySteps", vec![env.to_string()]);
                self.settle(
                    &reply,
                    call,
                    result.map(|()| FileSystemTaskValue::Undefined),
                );
            }
            FileSystemRequest::ResolveEntry {
                reply,
                call,
                content_process,
                env: _,
                storage_key,
                root,
                child,
            } => {
                let result = self.resolve_entry(content_process, &storage_key, &root, &child);
                self.settle(&reply, call, result.map(FileSystemTaskValue::Resolve));
            }
            FileSystemRequest::IsSameEntry {
                reply,
                call,
                content_process,
                env: _,
                storage_key,
                first,
                second,
            } => {
                let result = self.same_entry(content_process, &storage_key, &first, &second);
                self.settle(&reply, call, result.map(FileSystemTaskValue::Boolean));
            }
            FileSystemRequest::IterateEntry {
                reply,
                call,
                content_process,
                env,
                storage_key,
                locator,
                iterator_id,
            } => {
                let result =
                    self.iterate_entry(content_process, env, &storage_key, &locator, iterator_id);
                self.settle(&reply, call, result);
            }
            FileSystemRequest::GetFile {
                reply,
                call,
                content_process,
                env,
                storage_key,
                locator,
            } => {
                let result = self.get_file(content_process, &storage_key, &locator);
                self.trace_event("GetFileSteps", vec![env.to_string()]);
                self.settle(&reply, call, result);
            }
            FileSystemRequest::CreateWritable {
                reply,
                call,
                content_process,
                env,
                storage_key,
                locator,
                keep_existing_data,
            } => {
                let result = self.create_writable(
                    content_process,
                    env,
                    &storage_key,
                    &locator,
                    keep_existing_data,
                );
                let stream_id = result.as_ref().copied().unwrap_or(0);
                self.trace_event(
                    "CreateWritableSteps",
                    vec![env.to_string(), stream_id.to_string()],
                );
                self.settle(
                    &reply,
                    call,
                    result.map(|stream_id| FileSystemTaskValue::WritableStream { stream_id }),
                );
            }
            FileSystemRequest::WriteChunk {
                reply,
                call,
                content_process,
                env,
                storage_key,
                stream_id,
                chunk,
            } => {
                self.trace_event("WriteAChunkSteps", vec![env.to_string()]);
                let outcome = self.write_chunk(
                    content_process,
                    env,
                    &storage_key,
                    stream_id,
                    chunk,
                    &reply,
                    call,
                );
                if let WriteChunkOutcome::Settled(result) = outcome {
                    if result.is_err() {
                        self.drop_writable(stream_id);
                    }
                    self.settle(
                        &reply,
                        call,
                        result.map(|()| FileSystemTaskValue::Undefined),
                    );
                }
            }
            FileSystemRequest::CloseWritable {
                reply,
                call,
                content_process,
                env,
                storage_key,
                stream_id,
            } => {
                let result = self.close_algorithm(content_process, env, &storage_key, stream_id);
                self.trace_event(
                    "CloseAlgorithmSteps",
                    vec![env.to_string(), result.is_err().to_string()],
                );
                self.settle(
                    &reply,
                    call,
                    result.map(|()| FileSystemTaskValue::Undefined),
                );
            }
            FileSystemRequest::AbortWritable {
                content_process,
                env,
                stream_id,
            } => {
                self.trace_event("AbortAlgorithmSteps", vec![env.to_string()]);
                self.abort_algorithm(content_process, env, stream_id);
            }
            FileSystemRequest::CreateSyncAccessHandle {
                reply,
                call,
                content_process,
                env,
                storage_key,
                locator,
            } => {
                let result =
                    self.create_sync_access_handle(content_process, env, &storage_key, &locator);
                let access_id = result.as_ref().copied().unwrap_or(0);
                self.trace_event(
                    "CreateSyncAccessHandleSteps",
                    vec![env.to_string(), access_id.to_string()],
                );
                self.settle(
                    &reply,
                    call,
                    result.map(|access_id| FileSystemTaskValue::SyncAccessHandle { access_id }),
                );
            }
            FileSystemRequest::SyncAccessRead {
                reply,
                content_process,
                env,
                access_id,
                size,
                at,
            } => {
                let result = self.sync_read(content_process, env, access_id, size, at);
                self.trace_event("ReadSteps", vec![env.to_string()]);
                let _ = reply.send(FileSystemSyncReply::Read(result));
            }
            FileSystemRequest::SyncAccessWrite {
                reply,
                content_process,
                env,
                access_id,
                data,
                at,
            } => {
                let result = self.sync_write(content_process, env, access_id, &data, at);
                self.trace_event("WriteSteps", vec![env.to_string()]);
                let _ = reply.send(FileSystemSyncReply::Written(result));
            }
            FileSystemRequest::SyncAccessTruncate {
                reply,
                content_process,
                env,
                access_id,
                new_size,
            } => {
                let result = self.sync_truncate(content_process, env, access_id, new_size);
                let _ = reply.send(FileSystemSyncReply::Truncated(result));
            }
            FileSystemRequest::SyncAccessGetSize {
                reply,
                content_process,
                env,
                access_id,
            } => {
                let result = self.sync_get_size(content_process, env, access_id);
                let _ = reply.send(FileSystemSyncReply::Size(result));
            }
            FileSystemRequest::SyncAccessFlush {
                reply,
                content_process,
                env,
                access_id,
            } => {
                let result = self.sync_flush(content_process, env, access_id);
                let _ = reply.send(FileSystemSyncReply::Flushed(result));
            }
            FileSystemRequest::SyncAccessClose {
                reply,
                content_process,
                env,
                access_id,
            } => {
                let result = self.sync_close(content_process, env, access_id);
                self.trace_event("CloseSteps", vec![env.to_string()]);
                let _ = reply.send(FileSystemSyncReply::Closed(result));
            }
            FileSystemRequest::ReadBlobSync {
                reply,
                content_process,
                storage_key,
                blob,
            } => {
                let result = if !self.storage_key_is_authorized(content_process, &storage_key) {
                    Err(FileSystemError::new(
                        "SecurityError",
                        "the storage key is not authorized",
                    ))
                } else {
                    match self.ensure_storage_key(&storage_key) {
                        Ok(_) => self.blob_bytes(content_process, &storage_key, &blob),
                        Err(error) => Err(error),
                    }
                };
                let _ = reply.send(result);
            }
            FileSystemRequest::GetStream {
                reply,
                content_process,
                env,
                storage_key,
                stream_id,
                blob,
            } => {
                self.get_stream(reply, content_process, env, &storage_key, stream_id, &blob);
            }
            FileSystemRequest::PullStream {
                content_process,
                env,
                storage_key,
                stream_id,
            } => {
                self.pull_stream(content_process, env, &storage_key, stream_id);
            }
            FileSystemRequest::CancelStream {
                content_process,
                env,
                storage_key,
                stream_id,
            } => {
                self.cancel_stream(content_process, env, &storage_key, stream_id);
            }
            FileSystemRequest::ReleaseEnvironment {
                content_process,
                env,
            } => {
                self.trace_event("ReleaseEnvironment", vec![env.to_string()]);
                self.release_environment(content_process, env);
            }
            FileSystemRequest::ReleaseContentProcess { content_process } => {
                self.release_content_process(content_process);
            }
        }
    }

    /// <https://w3c.github.io/FileAPI/#blob-get-stream>
    // Note: Steps 1, 2 and 4, and the start of step 3, run in content
    // (content/src/fileapi/blob.rs::get_stream and start_get_stream). This
    // runs step 3.1's reading loop on the file system queue through
    // pull_stream, one bounded chunk per pull request.
    fn get_stream(
        &mut self,
        reply: FileSystemReplyTarget,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        stream_id: u64,
        blob: &SerializedBlob,
    ) {
        self.trace_event("GetStreamSteps", vec![env.to_string()]);
        // Step 3: Run the following steps in parallel:
        // Step 3.1: While not all bytes of blob have been read:
        // Note: The loop advances one chunk per pull request in pull_stream.
        // Note: A file reference part takes and holds a shared lock on its
        // file entry until the stream ends, errors, is cancelled, or its
        // environment is released.
        let mut fatal = None;
        let mut segments = Vec::new();
        let mut locked_entries = Vec::new();
        if !self.storage_key_is_authorized(content_process, storage_key) {
            fatal = Some(FileSystemError::new(
                "SecurityError",
                "the storage key is not authorized",
            ));
        } else if let Err(error) = self.ensure_storage_key(storage_key) {
            fatal = Some(error);
        } else {
            for part in &blob.parts {
                match part {
                    SerializedBlobPart::Bytes(data) => {
                        segments.push(StreamSegment::Bytes {
                            data: data.clone(),
                            position: 0,
                        });
                    }
                    SerializedBlobPart::File {
                        reference,
                        offset,
                        length,
                    } => {
                        let mut can_lock = false;
                        if let Some(entry) = self.entries.get(&reference.entry) {
                            if entry.storage_key != storage_key
                                || !self
                                    .storage_key_is_authorized(content_process, &entry.storage_key)
                            {
                                fatal = Some(FileSystemError::new(
                                    "SecurityError",
                                    "the file reference belongs to another storage key",
                                ));
                                break;
                            }
                            if !self.verify_reference(entry, reference) {
                                fatal = Some(FileSystemError::new(
                                    "NotReadableError",
                                    "the file reference is not valid",
                                ));
                                break;
                            }
                            can_lock = entry.present && entry.kind == FileSystemHandleKind::File;
                        }
                        if can_lock && !locked_entries.contains(&reference.entry) {
                            if self.file_entry_lock_take(reference.entry, false) {
                                locked_entries.push(reference.entry);
                            } else {
                                fatal = Some(FileSystemError::new(
                                    "NotReadableError",
                                    "the file is locked",
                                ));
                                break;
                            }
                        }
                        segments.push(StreamSegment::File {
                            entry: reference.entry,
                            version: reference.version,
                            offset: *offset,
                            length: *length,
                        });
                    }
                }
            }
        }
        if fatal.is_some() {
            for entry in locked_entries.drain(..) {
                self.file_entry_lock_release(entry);
            }
        }
        self.streams.insert(
            (content_process, env, stream_id),
            ReadState {
                content_process,
                env,
                storage_key: storage_key.to_owned(),
                reply,
                segments,
                segment_index: 0,
                locked_entries,
                fatal,
            },
        );
    }

    fn pull_stream(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        stream_id: u64,
    ) {
        let key = (content_process, env, stream_id);
        let Some(mut state) = self.streams.remove(&key) else {
            return;
        };
        if state.storage_key != storage_key {
            self.streams.insert(key, state);
            return;
        }
        let retained = self.pull_stream_body(&key, &mut state, storage_key, env, stream_id);
        if !retained {
            self.release_read_locks(&mut state);
        }
    }

    fn pull_stream_body(
        &mut self,
        key: &(Uuid, EventLoopId, u64),
        state: &mut ReadState,
        storage_key: &str,
        env: EventLoopId,
        stream_id: u64,
    ) -> bool {
        // Step 3.1.1: Let bytes be the byte sequence that results from reading a chunk from blob, or failure if a chunk cannot be read.
        // Step 3.1.2: Queue a global task on the file reading task source given blob’s relevant global object to perform the following steps:
        if let Some(error) = state.fatal.take() {
            self.trace_event("ReadChunk", vec![env.to_string(), stream_id.to_string()]);
            self.send_task(
                &state.reply,
                FileSystemTask::StreamChunk {
                    stream_id,
                    result: Err(error),
                    done: true,
                },
            );
            return false;
        }
        loop {
            if state.segment_index >= state.segments.len() {
                self.trace_event("ReadChunk", vec![env.to_string(), stream_id.to_string()]);
                self.send_task(
                    &state.reply,
                    FileSystemTask::StreamChunk {
                        stream_id,
                        result: Ok(Vec::new()),
                        done: true,
                    },
                );
                return false;
            }
            let segment_index = state.segment_index;
            match &mut state.segments[segment_index] {
                StreamSegment::Bytes { data, position } => {
                    if *position >= data.len() {
                        state.segment_index += 1;
                        continue;
                    }
                    let end = (*position + STREAM_CHUNK_SIZE).min(data.len());
                    let chunk = data[*position..end].to_vec();
                    *position = end;
                    self.trace_event("ReadChunk", vec![env.to_string(), stream_id.to_string()]);
                    if send_stream_task(
                        &state.reply,
                        FileSystemTask::StreamChunk {
                            stream_id,
                            result: Ok(chunk),
                            done: false,
                        },
                    ) {
                        self.streams.insert(*key, state.clone());
                        return true;
                    }
                    return false;
                }
                StreamSegment::File {
                    entry,
                    version,
                    offset,
                    length,
                } => {
                    if *length == 0 {
                        state.segment_index += 1;
                        continue;
                    }
                    let entry_id = *entry;
                    let expected_version = *version;
                    let read_start = *offset;
                    let remaining = *length;
                    let invalid = match self.entries.get(&entry_id) {
                        Some(entry) => {
                            !entry.present
                                || entry.kind != FileSystemHandleKind::File
                                || entry.version != expected_version
                                || entry.storage_key != storage_key
                        }
                        None => true,
                    };
                    if invalid {
                        self.trace_event("ReadChunk", vec![env.to_string(), stream_id.to_string()]);
                        self.send_task(
                            &state.reply,
                            FileSystemTask::StreamChunk {
                                stream_id,
                                result: Err(FileSystemError::new(
                                    "NotReadableError",
                                    "the file changed or was removed",
                                )),
                                done: true,
                            },
                        );
                        return false;
                    }
                    let entry = self.entries.get(&entry_id).cloned().expect("checked entry");
                    let path = self.entry_data_path(&entry);
                    let mut file = match fs::File::open(&path) {
                        Ok(file) => file,
                        Err(error) => {
                            self.trace_event(
                                "ReadChunk",
                                vec![env.to_string(), stream_id.to_string()],
                            );
                            self.send_task(
                                &state.reply,
                                FileSystemTask::StreamChunk {
                                    stream_id,
                                    result: Err(FileSystemError::new(
                                        "NotReadableError",
                                        &error.to_string(),
                                    )),
                                    done: true,
                                },
                            );
                            return false;
                        }
                    };
                    let file_length = match file.metadata() {
                        Ok(metadata) => metadata.len(),
                        Err(error) => {
                            self.trace_event(
                                "ReadChunk",
                                vec![env.to_string(), stream_id.to_string()],
                            );
                            self.send_task(
                                &state.reply,
                                FileSystemTask::StreamChunk {
                                    stream_id,
                                    result: Err(FileSystemError::new(
                                        "NotReadableError",
                                        &error.to_string(),
                                    )),
                                    done: true,
                                },
                            );
                            return false;
                        }
                    };
                    if read_start >= file_length {
                        if let StreamSegment::File { length, .. } =
                            &mut state.segments[segment_index]
                        {
                            *length = 0;
                        }
                        continue;
                    }
                    let available = file_length - read_start;
                    let take = remaining.min(available).min(STREAM_CHUNK_SIZE as u64) as usize;
                    if let Err(error) = file.seek(SeekFrom::Start(read_start)) {
                        self.trace_event("ReadChunk", vec![env.to_string(), stream_id.to_string()]);
                        self.send_task(
                            &state.reply,
                            FileSystemTask::StreamChunk {
                                stream_id,
                                result: Err(FileSystemError::new(
                                    "NotReadableError",
                                    &error.to_string(),
                                )),
                                done: true,
                            },
                        );
                        return false;
                    }
                    let mut chunk = vec![0u8; take];
                    if let Err(error) = file.read_exact(&mut chunk) {
                        self.trace_event("ReadChunk", vec![env.to_string(), stream_id.to_string()]);
                        self.send_task(
                            &state.reply,
                            FileSystemTask::StreamChunk {
                                stream_id,
                                result: Err(FileSystemError::new(
                                    "NotReadableError",
                                    &error.to_string(),
                                )),
                                done: true,
                            },
                        );
                        return false;
                    }
                    if let StreamSegment::File { offset, length, .. } =
                        &mut state.segments[segment_index]
                    {
                        *offset = offset.saturating_add(take as u64);
                        *length = length.saturating_sub(take as u64);
                    }
                    self.trace_event("ReadChunk", vec![env.to_string(), stream_id.to_string()]);
                    if send_stream_task(
                        &state.reply,
                        FileSystemTask::StreamChunk {
                            stream_id,
                            result: Ok(chunk),
                            done: false,
                        },
                    ) {
                        self.streams.insert(*key, state.clone());
                        return true;
                    }
                    return false;
                }
            }
        }
    }

    fn cancel_stream(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        stream_id: u64,
    ) {
        let key = (content_process, env, stream_id);
        let cancellable = self
            .streams
            .get(&key)
            .is_some_and(|state| state.storage_key == storage_key);
        if !cancellable {
            return;
        }
        if let Some(mut state) = self.streams.remove(&key) {
            self.trace_event("CancelStream", vec![env.to_string(), stream_id.to_string()]);
            self.release_read_locks(&mut state);
        }
    }

    /// <https://fs.spec.whatwg.org/#locating-an-entry>
    fn read_locator_checked(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        signed: &SignedLocator,
    ) -> Result<u64, FileSystemError> {
        if !self.storage_key_is_authorized(content_process, storage_key) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the storage key is not authorized",
            ));
        }
        if !self.verify_locator(signed) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the locator signature is not valid",
            ));
        }
        self.ensure_storage_key(storage_key)?;
        if signed.locator.root != self.root_string(storage_key) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the locator belongs to another storage key",
            ));
        }
        self.locate_path(storage_key, &signed.locator.path)
            .ok_or_else(|| FileSystemError::new("NotFoundError", "the entry does not exist"))
    }

    fn verify_locator_checked(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        signed: &SignedLocator,
    ) -> Result<(), FileSystemError> {
        if !self.storage_key_is_authorized(content_process, storage_key) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the storage key is not authorized",
            ));
        }
        if !self.verify_locator(signed) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the locator signature is not valid",
            ));
        }
        if signed.locator.root != self.root_string(storage_key) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the locator belongs to another storage key",
            ));
        }
        Ok(())
    }

    fn create_entry(
        &mut self,
        storage_key: &str,
        parent_id: u64,
        name: String,
        kind: FileSystemHandleKind,
    ) -> Result<u64, FileSystemError> {
        let parent =
            self.entries.get(&parent_id).cloned().ok_or_else(|| {
                FileSystemError::new("NotFoundError", "the parent does not exist")
            })?;
        if parent.kind != FileSystemHandleKind::Directory {
            return Err(FileSystemError::new(
                "TypeMismatchError",
                "the parent is not a directory",
            ));
        }
        let mut path = parent.path.clone();
        path.push(name.clone());
        let id = self.next_entry_id;
        self.next_entry_id += 1;
        self.store_next_entry_id();
        // Check for a name collision while creating the entry data path by id.
        if self.child_named(parent_id, &name).is_some() {
            return Err(FileSystemError::new(
                "InvalidModificationError",
                "an entry with that name already exists",
            ));
        }
        let files_directory = self.storage_files_directory(storage_key);
        fs::create_dir_all(&files_directory)
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        if kind == FileSystemHandleKind::File {
            let disk = files_directory.join(id.to_string());
            fs::write(&disk, b"")
                .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        }
        let entry = Entry {
            id,
            storage_key: storage_key.to_owned(),
            kind,
            name,
            path,
            parent: Some(parent_id),
            present: true,
            version: if kind == FileSystemHandleKind::File {
                1
            } else {
                0
            },
            last_modified_ms: now_ms(),
            lock: LOCK_OPEN,
            shared_count: 0,
        };
        self.insert_entry_indexes(&entry);
        self.entries.insert(id, entry);
        self.save_table(storage_key);
        self.touch(id);
        Ok(id)
    }

    fn remove_entry_tree(&mut self, entry_id: u64) -> Result<(), FileSystemError> {
        let Some(entry) = self.entries.get(&entry_id).cloned() else {
            return Ok(());
        };
        if !entry.present {
            return Ok(());
        }
        if entry.kind == FileSystemHandleKind::Directory {
            for child in self.children_of(entry_id) {
                self.remove_entry_tree(child)?;
            }
        }
        let disk = self.entry_data_path(&entry);
        let result = if entry.kind == FileSystemHandleKind::Directory {
            Ok(())
        } else {
            fs::remove_file(&disk).or_else(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(error)
                }
            })
        };
        result.map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        self.remove_entry_indexes(&entry);
        if let Some(entry_mut) = self.entries.get_mut(&entry_id) {
            entry_mut.present = false;
        }
        self.save_table(&entry.storage_key);
        self.touch(entry_id);
        Ok(())
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getfilehandle>
    // Note: Steps 1-4 run in the content process (content/src/filesystem/handle.rs).
    // The permission checks (steps 5.1, 5.3, 5.4) always grant in a bucket file
    // system; the storage-task steps 5.5.1-5.5.12 run here on the file system
    // queue.
    fn get_file_handle(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        locator: &SignedLocator,
        name: &str,
        create: bool,
    ) -> Result<(SignedLocator, u64), FileSystemError> {
        // Step 5.1: If name is not a valid file name, queue a storage task with
        // global to reject result with a TypeError and abort these steps.
        if !valid_file_name(name) {
            return Err(FileSystemError::new(
                "TypeError",
                "the name is not a valid file name",
            ));
        }
        // Step 5.2: Let entry be the result of locating an entry given locator.
        // Step 5.3: If options["create"] is true:
        // Step 5.3.1: Let accessResult be the result of running entry’s request access given "readwrite".
        // Step 5.4: Otherwise:
        // Step 5.4.1: Let accessResult be the result of running entry’s query access given "read".
        // Note: A bucket file system grants query access and request access.
        let parent = self.read_locator_checked(content_process, storage_key, locator)?;
        // Step 5.5: Queue a storage task with global to run these steps:
        // Note: The storage task runs in content after net returns; these steps
        // run on the file system queue here.
        // Step 5.5.1: If accessResult’s permission state is not "granted", reject result with a DOMException of accessResult’s error name and abort these steps.
        // Step 5.5.2: If entry is null, reject result with a "NotFoundError" DOMException and abort these steps.
        let parent_entry =
            self.entries.get(&parent).cloned().ok_or_else(|| {
                FileSystemError::new("NotFoundError", "the directory does not exist")
            })?;
        // Step 5.5.3: Assert: entry is a directory entry.
        if parent_entry.kind != FileSystemHandleKind::Directory {
            return Err(FileSystemError::new("TypeMismatchError", "not a directory"));
        }
        // Step 5.5.4: For each child of entry’s children:
        if let Some(child) = self.child_named(parent, name) {
            let child_entry = self.entries.get(&child).cloned();
            if let Some(child_entry) = child_entry {
                // Step 5.5.4.1: If child’s name equals name:
                // Step 5.5.4.1.1: If child is a directory entry:
                if child_entry.kind != FileSystemHandleKind::File {
                    // Step 5.5.4.1.1.1: Reject result with a
                    // "TypeMismatchError" DOMException and abort these steps.
                    return Err(FileSystemError::new(
                        "TypeMismatchError",
                        "the entry has a different type",
                    ));
                }
                // Step 5.5.4.1.2: Resolve result with the result of
                // creating a child FileSystemFileHandle with locator and
                // child’s name in realm and
                // abort these steps.
                let mut path = parent_entry.path.clone();
                path.push(name.to_owned());
                let locator = self.sign_locator(Locator {
                    kind: FileSystemHandleKind::File,
                    root: self.root_string(storage_key),
                    path,
                })?;
                return Ok((locator, 0));
            }
        }
        // Step 5.5.5: If options["create"] is false:
        if !create {
            // Step 5.5.5.1: Reject result with a "NotFoundError" DOMException and
            // abort these steps.
            return Err(FileSystemError::new(
                "NotFoundError",
                "the entry does not exist",
            ));
        }
        // Step 5.5.6: Let child be a new file entry whose query access and
        // request access algorithms are those of entry.
        // Step 5.5.7: Set child’s name to name.
        // Step 5.5.8: Set child’s binary data to an empty byte sequence.
        // Step 5.5.9: Set child’s modification timestamp to the current time.
        // Step 5.5.10: Append child to entry’s children.
        // Step 5.5.11: If creating child in the underlying file system throws an exception, reject result with that exception and abort these steps.
        let created_entry = self.create_entry(
            storage_key,
            parent,
            name.to_owned(),
            FileSystemHandleKind::File,
        )?;
        let mut path = parent_entry.path;
        path.push(name.to_owned());
        // Step 5.5.12: Resolve result with the result of
        // creating a child FileSystemFileHandle with locator and
        // child’s name in realm.
        let locator = self.sign_locator(Locator {
            kind: FileSystemHandleKind::File,
            root: self.root_string(storage_key),
            path,
        })?;
        Ok((locator, created_entry))
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getdirectoryhandle>
    // Note: Steps 1-4 run in the content process (content/src/filesystem/handle.rs).
    // The permission checks always grant in a bucket file system; the
    // storage-task steps 5.5.1-5.5.11 run here on the file system queue.
    fn get_directory_handle(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        locator: &SignedLocator,
        name: &str,
        create: bool,
    ) -> Result<(SignedLocator, u64), FileSystemError> {
        // Step 5.1: If name is not a valid file name, queue a storage task with
        // global to reject result with a TypeError and abort these steps.
        if !valid_file_name(name) {
            return Err(FileSystemError::new(
                "TypeError",
                "the name is not a valid file name",
            ));
        }
        // Step 5.2: Let entry be the result of locating an entry given locator.
        // Step 5.3: If options["create"] is true:
        // Step 5.3.1: Let accessResult be the result of running entry’s request access given "readwrite".
        // Step 5.4: Otherwise:
        // Step 5.4.1: Let accessResult be the result of running entry’s query access given "read".
        // Note: A bucket file system grants query access and request access.
        let parent = self.read_locator_checked(content_process, storage_key, locator)?;
        // Step 5.5: Queue a storage task with global to run these steps:
        // Note: The storage task runs in content after net returns; these steps
        // run on the file system queue here.
        // Step 5.5.1: If accessResult’s permission state is not "granted", reject result with a DOMException of accessResult’s error name and abort these steps.
        // Step 5.5.2: If entry is null, reject result with a "NotFoundError" DOMException and abort these steps.
        let parent_entry =
            self.entries.get(&parent).cloned().ok_or_else(|| {
                FileSystemError::new("NotFoundError", "the directory does not exist")
            })?;
        // Step 5.5.3: Assert: entry is a directory entry.
        if parent_entry.kind != FileSystemHandleKind::Directory {
            return Err(FileSystemError::new("TypeMismatchError", "not a directory"));
        }
        // Step 5.5.4: For each child of entry’s children:
        if let Some(child) = self.child_named(parent, name) {
            let child_entry = self.entries.get(&child).cloned();
            if let Some(child_entry) = child_entry {
                // Step 5.5.4.1: If child’s name equals name:
                // Step 5.5.4.1.1: If child is a file entry:
                if child_entry.kind != FileSystemHandleKind::Directory {
                    // Step 5.5.4.1.1.1: Reject result with a
                    // "TypeMismatchError" DOMException and abort these steps.
                    return Err(FileSystemError::new(
                        "TypeMismatchError",
                        "the entry has a different type",
                    ));
                }
                // Step 5.5.4.1.2: Resolve result with the result of
                // creating a child FileSystemDirectoryHandle with
                // locator and child’s name in realm and abort these steps.
                let mut path = parent_entry.path.clone();
                path.push(name.to_owned());
                let locator = self.sign_locator(Locator {
                    kind: FileSystemHandleKind::Directory,
                    root: self.root_string(storage_key),
                    path,
                })?;
                return Ok((locator, 0));
            }
        }
        // Step 5.5.5: If options["create"] is false:
        if !create {
            // Step 5.5.5.1: Reject result with a "NotFoundError" DOMException and
            // abort these steps.
            return Err(FileSystemError::new(
                "NotFoundError",
                "the entry does not exist",
            ));
        }
        // Step 5.5.6: Let child be a new directory entry whose query access and
        // request access algorithms are those of entry.
        // Step 5.5.7: Set child’s name to name.
        // Step 5.5.8: Set child’s children to an empty set.
        // Step 5.5.9: Append child to entry’s children.
        // Step 5.5.10: If creating child in the underlying file system throws an exception, reject result with that exception and abort these steps.
        let created_entry = self.create_entry(
            storage_key,
            parent,
            name.to_owned(),
            FileSystemHandleKind::Directory,
        )?;
        let mut path = parent_entry.path;
        path.push(name.to_owned());
        // Step 5.5.11: Resolve result with the result of
        // creating a child FileSystemDirectoryHandle with
        // locator and child’s name in realm.
        let locator = self.sign_locator(Locator {
            kind: FileSystemHandleKind::Directory,
            root: self.root_string(storage_key),
            path,
        })?;
        Ok((locator, created_entry))
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-removeentry>
    // Note: Steps 1-3 run in the content process (content/src/filesystem/handle.rs).
    // The permission check (step 4.3) always grants in a bucket file system;
    // the storage-task steps 4.4.1-4.4.5 run here on the file system queue.
    fn remove_entry(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        locator: &SignedLocator,
        name: &str,
        recursive: bool,
    ) -> Result<(), FileSystemError> {
        // Step 4.1: If name is not a valid file name, queue a storage task with
        // global to reject result with a TypeError and abort these steps.
        if !valid_file_name(name) {
            return Err(FileSystemError::new(
                "TypeError",
                "the name is not a valid file name",
            ));
        }
        // Step 4.2: Let entry be the result of locating an entry given locator.
        // Step 4.3: Let accessResult be the result of running entry’s request access given "readwrite".
        // Note: A bucket file system grants request access.
        let parent = self.read_locator_checked(content_process, storage_key, locator)?;
        // Step 4.4: Queue a storage task with global to run these steps:
        // Note: The storage task runs in content after net returns; these steps
        // run on the file system queue here.
        // Step 4.4.1: If accessResult’s permission state is not "granted", reject result with a DOMException of accessResult’s error name and abort these steps.
        // Step 4.4.2: If entry is null, reject result with a "NotFoundError" DOMException and abort these steps.
        let parent_entry =
            self.entries.get(&parent).cloned().ok_or_else(|| {
                FileSystemError::new("NotFoundError", "the directory does not exist")
            })?;
        // Step 4.4.3: Assert: entry is a directory entry.
        if parent_entry.kind != FileSystemHandleKind::Directory {
            return Err(FileSystemError::new("TypeMismatchError", "not a directory"));
        }
        // Step 4.4.4: For each child of entry’s children:
        let Some(child) = self.child_named(parent, name) else {
            // Step 4.4.5: Reject result with a "NotFoundError" DOMException.
            return Err(FileSystemError::new(
                "NotFoundError",
                "the entry does not exist",
            ));
        };
        let child_entry = self
            .entries
            .get(&child)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotFoundError", "the entry does not exist"))?;
        // Note: The standard's removeEntry() steps check no lock; we reject
        // removal of a locked entry or descendant with NoModificationAllowedError.
        if self.descendant_locked(child) {
            return Err(FileSystemError::new(
                "NoModificationAllowedError",
                "the entry is locked",
            ));
        }
        // Step 4.4.4.1: If child’s name equals name:
        // Step 4.4.4.1.1: If child is a directory entry:
        // Step 4.4.4.1.1.1: If child’s children is not
        // empty and
        // options["recursive"] is false:
        if child_entry.kind == FileSystemHandleKind::Directory
            && !self.children_of(child).is_empty()
            && !recursive
        {
            // Step 4.4.4.1.1.1.1: Reject result with an
            // "InvalidModificationError" DOMException and
            // abort these steps.
            return Err(FileSystemError::new(
                "InvalidModificationError",
                "the directory is not empty",
            ));
        }
        // Step 4.4.4.1.2: Remove child from entry’s children.
        // Step 4.4.4.1.3: If removing child in the underlying file system throws an
        // exception, reject result with that exception and abort these steps.
        self.remove_entry_tree(child)?;
        // Step 4.4.4.1.4: Resolve result with undefined.
        Ok(())
    }

    /// <https://fs.spec.whatwg.org/#locator-resolve>
    fn resolve_entry(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        root: &SignedLocator,
        child: &SignedLocator,
    ) -> Result<Option<Vec<String>>, FileSystemError> {
        // Step 2: Enqueue the following steps to the file system queue:
        // Note: Step 1 creates the promise and step 3 returns it in content
        // (content/src/filesystem/handle.rs::resolve); the queued steps run here.
        // Note: Locator signature checks return SecurityError before step 2.1;
        // the standard assumes handles carry valid locators.
        self.verify_locator_checked(content_process, storage_key, root)?;
        if !self.verify_locator(child) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the locator signature is not valid",
            ));
        }
        // Step 2.1: If child’s locator’s root is not root’s locator’s root, resolve result with null, and abort these steps.
        if child.locator.root != root.locator.root {
            return Ok(None);
        }
        // Step 2.2: Let childPath be child’s locator’s path.
        let child_path = &child.locator.path;
        // Step 2.3: Let rootPath be root’s locator’s path.
        let root_path = &root.locator.path;
        // Step 2.4: If childPath is the same path as rootPath, resolve result with « », and abort these steps.
        if child_path == root_path {
            return Ok(Some(Vec::new()));
        }
        // Step 2.5: If rootPath’s size is greater than childPath’s size, resolve result with null, and abort these steps.
        if root_path.len() > child_path.len() {
            return Ok(None);
        }
        // Step 2.6: For each index of rootPath’s indices:
        // Step 2.6.1: If rootPath.[[index]] is not childPath.[[index]], then resolve result with null, and abort these steps.
        if root_path
            .iter()
            .zip(child_path.iter())
            .any(|(left, right)| left != right)
        {
            return Ok(None);
        }
        // Step 2.7: Let relativePath be « ».
        // Step 2.8: For each index of the range from rootPath’s size to rootPath’s size, exclusive, append childPath.[[index]] to relativePath.
        // Note: The upper bound of the spec's range is childPath's size, which
        // the remaining child path segments are.
        let relative_path = child_path[root_path.len()..].to_vec();
        // Step 2.9: Resolve result with relativePath.
        Ok(Some(relative_path))
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemhandle-issameentry>
    fn same_entry(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        first: &SignedLocator,
        second: &SignedLocator,
    ) -> Result<bool, FileSystemError> {
        // Note: Steps 1-2 run in the content process; this runs the queued
        // steps 3.1 and 3.2.
        self.verify_locator_checked(content_process, storage_key, first)?;
        if !self.verify_locator(second) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the locator signature is not valid",
            ));
        }
        // Step 3.1: If this’s locator is
        // the same locator as other’s locator,
        // resolve p with true.
        if first.locator == second.locator {
            return Ok(true);
        }
        // Step 3.2: Otherwise resolve p with false.
        Ok(false)
    }

    /// <https://fs.spec.whatwg.org/#ref-for-dfn-get-the-next-iteration-result>
    fn iterate_entry(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        locator: &SignedLocator,
        iterator_id: u64,
    ) -> Result<FileSystemTaskValue, FileSystemError> {
        // Note: Steps 1-2 run in the content process; this runs the queued
        // steps 2.1, 2.2, and the storage-task steps 2.3.2-2.3.8.
        // Step 2.1: Let directory be the result of locating an entry
        // given handle’s locator.
        // Step 2.2: Let accessResult be the result of running directory’s query access given "read".
        // Note: A bucket file system grants query access.
        // Step 2.3: Queue a storage task with handle’s relevant global object to run these steps:
        // Step 2.3.1: If accessResult’s permission state is not "granted", reject promise with a DOMException of accessResult’s error name and abort these steps.:
        // Step 2.3.2: If directory is null, reject result with a "NotFoundError" DOMException and abort these steps.
        let key = (content_process, env, iterator_id);
        if !self.iterators.contains_key(&key) {
            let directory = self.read_locator_checked(content_process, storage_key, locator)?;
            let directory_entry = self.entries.get(&directory).cloned().ok_or_else(|| {
                FileSystemError::new("NotFoundError", "the directory does not exist")
            })?;
            // Step 2.3.2.1: Assert: directory is a directory entry.
            if directory_entry.kind != FileSystemHandleKind::Directory {
                return Err(FileSystemError::new("TypeMismatchError", "not a directory"));
            }
            let mut remaining = self.children_of(directory);
            remaining.reverse();
            self.iterators.insert(
                key,
                IteratorState {
                    content_process,
                    env,
                    storage_key: storage_key.to_owned(),
                    directory,
                    remaining,
                },
            );
        }
        let state = match self.iterators.get(&key) {
            Some(state)
                if state.content_process == content_process
                    && state.env == env
                    && state.storage_key == storage_key =>
            {
                state.clone()
            }
            _ => {
                return Err(FileSystemError::new(
                    "NotFoundError",
                    "the directory does not exist",
                ));
            }
        };
        let directory_entry =
            self.entries.get(&state.directory).cloned().ok_or_else(|| {
                FileSystemError::new("NotFoundError", "the directory does not exist")
            })?;
        if !directory_entry.present || directory_entry.kind != FileSystemHandleKind::Directory {
            self.iterators.remove(&key);
            return Err(FileSystemError::new(
                "NotFoundError",
                "the directory does not exist",
            ));
        }
        // Step 2.3.3: Let child be a file system entry in
        // directory’s children, such that
        // child’s name is not contained in
        // iterator’s past results, or null if no such entry exists.
        let next_child = {
            let state = self.iterators.get_mut(&key).expect("iterator present");
            loop {
                let Some(child_id) = state.remaining.pop() else {
                    break None;
                };
                if let Some(child_entry) = self.entries.get(&child_id)
                    && child_entry.present
                    && child_entry.parent == Some(state.directory)
                {
                    break Some(child_id);
                }
            }
        };
        let Some(child) = next_child else {
            // Step 2.3.4: If child is null, resolve promise with undefined and
            // abort these steps.
            return Ok(FileSystemTaskValue::Undefined);
        };
        let Some(child_entry) = self.entries.get(&child).cloned() else {
            return Ok(FileSystemTaskValue::Undefined);
        };
        let mut path = directory_entry.path.clone();
        path.push(child_entry.name.clone());
        // Step 2.3.5: Append child’s name to
        // iterator’s past results.
        let child_locator = self.sign_locator(Locator {
            kind: child_entry.kind,
            root: self.root_string(storage_key),
            path,
        })?;
        // Step 2.3.6: If child is a file entry:
        // Step 2.3.6.1: Let result be the result of
        // creating a child FileSystemFileHandle with
        // handle’s locator and
        // child’s name in handle’s relevant Realm.
        // Step 2.3.7: Otherwise:
        // Step 2.3.7.1: Let result be the result of
        // creating a child FileSystemDirectoryHandle with
        // handle’s locator and
        // child’s name in handle’s relevant Realm.
        // Step 2.3.8: Resolve promise with
        // (child’s name, result).
        Ok(FileSystemTaskValue::IterationEntry {
            name: child_entry.name,
            locator: child_locator,
        })
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemfilehandle-getfile>
    // Note: Steps 1-4.1 run in the content process; the storage-task steps
    // 4.3.4-4.3.10 run in the content process's RunTask handler. This runs
    // steps 4.1-4.3.3 on the file system queue and prepares the snapshot
    // reference for step 4.3.5.
    fn get_file(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        locator: &SignedLocator,
    ) -> Result<FileSystemTaskValue, FileSystemError> {
        // Step 4.1: Let entry be the result of locating an entry given locator.
        let entry_id = self.read_locator_checked(content_process, storage_key, locator)?;
        // Step 4.2: Let accessResult be the result of running entry’s query access given "read".
        // Note: A bucket file system grants query access.
        let entry = self
            .entries
            .get(&entry_id)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotFoundError", "the file does not exist"))?;
        // Step 4.3: Queue a storage task with global to run these steps:
        // Step 4.3.1: If accessResult’s permission state is not "granted", reject result with a DOMException of accessResult’s error name and abort these steps.
        // Step 4.3.2: If entry is null, reject result with a "NotFoundError" DOMException and abort these steps.
        // Step 4.3.3: Assert: entry is a file entry.
        if entry.kind != FileSystemHandleKind::File {
            return Err(FileSystemError::new("TypeMismatchError", "not a file"));
        }
        let disk = self.entry_data_path(&entry);
        let metadata = fs::metadata(&disk)
            .map_err(|error| FileSystemError::new("NotFoundError", &error.to_string()))?;
        // Step 4.3.4: Let f be a new File.
        // Note: The File is created in content (tasks.rs::handle_settle) from
        // the fields below.
        // Step 4.3.5: Set f’s snapshot state to the current state of entry.
        let reference = self.sign_reference(&entry, entry.version);
        // Step 4.3.6: Set f’s underlying byte sequence to entry’s binary data.
        let size = metadata.len();
        // Step 4.3.7: Set f’s name to entry’s name.
        let name = entry.name;
        // Step 4.3.8: Set f’s lastModified to entry’s modification timestamp.
        let last_modified = entry.last_modified_ms;
        // Step 4.3.9: Set f’s type to an implementation-defined value, based on
        // for example entry’s name or its file extension.
        let media_type = mime_guess::from_path(&name)
            .first_or_octet_stream()
            .essence_str()
            .to_owned();
        // Step 4.3.10: Resolve result with f.
        // Note: The storage task resolves the promise in
        // content/src/filesystem/tasks.rs::handle_settle.
        Ok(FileSystemTaskValue::File {
            reference,
            name,
            last_modified,
            size,
            media_type,
        })
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createwritable>
    // Note: Steps 1-5 run in the content process. The permission check
    // (step 5.2/5.3) always grants in a bucket file system; the storage-task
    // steps 5.7.2 and 5.7.4 run in content's RunTask handler. This runs steps
    // 5.1, 5.4-5.7 on the file system queue, including the keepExistingData
    // copy (step 5.7.3.1) while the lock is held.
    fn create_writable(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        locator: &SignedLocator,
        keep_existing_data: bool,
    ) -> Result<u64, FileSystemError> {
        // Step 5.1: Let entry be the result of locating an entry given locator.
        let entry_id = self.read_locator_checked(content_process, storage_key, locator)?;
        // Step 5.2: Let accessResult be the result of running entry’s request access given "readwrite".
        // Note: A bucket file system grants request access.
        // Step 5.3: If accessResult’s permission state is not "granted", queue a storage task with global to reject result with a DOMException of accessResult’s error name and abort these steps.
        // Step 5.4: If entry is null, queue a storage task with global to reject result with a "NotFoundError" DOMException and abort these steps.
        let entry = self
            .entries
            .get(&entry_id)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotFoundError", "the file does not exist"))?;
        // Step 5.5: Assert: entry is a file entry.
        if entry.kind != FileSystemHandleKind::File {
            return Err(FileSystemError::new("TypeMismatchError", "not a file"));
        }
        // Step 5.6: Let lockResult be the result of taking a lock
        // with "shared" on entry.
        if !self.file_entry_lock_take(entry_id, false) {
            // Step 5.7: Queue a storage task with global to run these steps:
            // Step 5.7.1: If lockResult is "failure", reject result with a
            // "NoModificationAllowedError" DOMException and abort these steps.
            return Err(FileSystemError::new(
                "NoModificationAllowedError",
                "the file is locked",
            ));
        }
        let stream_id = self.next_stream_id;
        self.next_stream_id += 1;
        let swap_directory = self.root.join("filesystem").join("swap");
        if let Err(error) = fs::create_dir_all(&swap_directory) {
            self.file_entry_lock_release(entry_id);
            return Err(FileSystemError::new("UnknownError", &error.to_string()));
        }
        let swap_path = swap_directory.join(format!("swap-{}.bin", Uuid::new_v4()));
        // Step 5.7.2: Let stream be the result of creating a new FileSystemWritableFileStream for entry in realm.
        // Note: The FileSystemWritableFileStream object is created in content
        // (content/src/filesystem/tasks.rs::handle_settle via
        // create_from_stream_id).
        // Step 5.7.3: If options["keepExistingData"] is true:
        // Step 5.7.3.1: Set stream’s [[buffer]] to a copy of entry’s
        // binary data.
        let copy_result = if keep_existing_data {
            fs::copy(self.entry_data_path(&entry), &swap_path).map(|_| ())
        } else {
            fs::write(&swap_path, b"")
        };
        if let Err(error) = copy_result {
            self.file_entry_lock_release(entry_id);
            return Err(FileSystemError::new("UnknownError", &error.to_string()));
        }
        self.writables.insert(
            stream_id,
            WritableState {
                entry: entry_id,
                env,
                content_process,
                storage_key: storage_key.to_owned(),
                swap_path,
                seek_offset: 0,
                open: true,
            },
        );
        // Step 5.7.4: Resolve result with stream.
        // Note: The storage task resolves the promise in
        // content/src/filesystem/tasks.rs::handle_settle.
        Ok(stream_id)
    }

    fn writable_owned(
        &self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        stream_id: u64,
    ) -> Result<WritableState, FileSystemError> {
        let Some(state) = self.writables.get(&stream_id).cloned() else {
            return Err(FileSystemError::new(
                "TypeMismatchError",
                "the stream is not valid",
            ));
        };
        if !state.open
            || state.content_process != content_process
            || state.env != env
            || state.storage_key != storage_key
        {
            return Err(FileSystemError::new(
                "TypeMismatchError",
                "the stream is not valid",
            ));
        }
        Ok(state)
    }

    /// <https://fs.spec.whatwg.org/#write-a-chunk>
    // Note: Step 1 and steps 2-4's promise and message enqueue run in the
    // content process. Steps 3.1 and 3.2.2-3.2.5 run here on the file system
    // queue; step 3.2's storage-task result is delivered by content's RunTask.
    // WriteParams commands "seek" and "truncate" are handled here as well.
    #[allow(clippy::too_many_arguments)]
    fn write_chunk(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        stream_id: u64,
        chunk: FileSystemWriteChunk,
        reply: &FileSystemReplyTarget,
        call: u64,
    ) -> WriteChunkOutcome {
        let state = match self.writable_owned(content_process, env, storage_key, stream_id) {
            Ok(state) => state,
            Err(error) => return WriteChunkOutcome::Settled(Err(error)),
        };
        // Step 3.1: Let accessResult be the result of running stream’s [[file]]’s query access given "readwrite".
        // Note: A bucket file system grants query access.
        // Step 3.2: Queue a storage task with stream’s relevant global object to run these steps:
        // Note: The request that reaches this method is that queued step; the
        // following substeps run here.
        // Step 3.2.1: If accessResult’s permission state is not "granted", reject p with a DOMException of accessResult’s error name and abort these steps.
        // Step 3.2.2: Let command be input["type"] if input is a dictionary; otherwise "write".
        if let FileSystemWriteChunk::Write {
            data: FileSystemWriteData::Blob(blob),
            position,
        } = &chunk
            && blob
                .parts
                .iter()
                .any(|part| matches!(part, SerializedBlobPart::File { .. }))
        {
            // Step 3.2.3: If command is "write":
            // Step 3.2.3.1: If input is undefined or input is a dictionary and input["data"] does not exist, reject p with a TypeError and abort these steps.
            // Note: write_a_chunk step 1 conversion rejects missing data before
            // sending the request; a file reference Blob is read by
            // start_write_blob_copy (step 3.2.3.7.1).
            return self.start_write_blob_copy(
                content_process,
                env,
                storage_key,
                stream_id,
                &state,
                blob,
                *position,
                reply,
                call,
            );
        }
        let result = (|| -> Result<(), FileSystemError> {
            match chunk {
                FileSystemWriteChunk::Write { data, position } => {
                    // Step 3.2.3: If command is "write":
                    // Step 3.2.3.1: If input is undefined or input is a dictionary and input["data"] does not exist, reject p with a TypeError and abort these steps.
                    // Note: Conversion in write_a_chunk (step 1) rejects a
                    // missing data member before the request is sent.
                    // Step 3.2.3.2: Let data be input["data"] if input is a dictionary; otherwise input.
                    // Step 3.2.3.3: Let writePosition be stream’s [[seekOffset]].
                    // Step 3.2.3.4: If input is a dictionary and input["position"]
                    // exists, set writePosition to
                    // input["position"].
                    let data_bytes = match data {
                        FileSystemWriteData::Bytes(bytes) => {
                            // Step 3.2.3.6: If data is a BufferSource, let dataBytes be a copy of data.
                            bytes
                        }
                        FileSystemWriteData::Text(text) => {
                            // Step 3.2.3.8: Otherwise:
                            // Step 3.2.3.8.1: Assert: data is a USVString.
                            // Step 3.2.3.8.2: Let dataBytes be the result of UTF-8 encoding data.
                            text.into_bytes()
                        }
                        FileSystemWriteData::Blob(blob) => {
                            // Step 3.2.3.7: Otherwise, if data is a Blob:
                            // Step 3.2.3.7.1: Let dataBytes be the result of performing the read operation on data. If this throws an exception, reject p with that exception and abort these steps.
                            self.blob_bytes(content_process, storage_key, &blob)?
                        }
                    };
                    let write_position = position.unwrap_or(state.seek_offset);
                    let end = write_position.saturating_add(data_bytes.len() as u64);
                    if write_position > MAX_FILE_SIZE || end > MAX_FILE_SIZE {
                        return Err(FileSystemError::new(
                            "QuotaExceededError",
                            "the write exceeds the file size limit",
                        ));
                    }
                    let mut file = fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create(true)
                        .truncate(false)
                        .open(&state.swap_path)
                        .map_err(|error| {
                            FileSystemError::new("UnknownError", &error.to_string())
                        })?;
                    // Step 3.2.3.5: Let oldSize be stream’s [[buffer]]’s length.
                    let old_size = file
                        .metadata()
                        .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?
                        .len();
                    // Step 3.2.3.9: If writePosition is larger than oldSize,
                    // append writePosition - oldSize 0x00 (NUL) bytes to the end of
                    // stream’s [[buffer]].
                    if write_position > old_size {
                        file.set_len(write_position).map_err(|error| {
                            FileSystemError::new("UnknownError", &error.to_string())
                        })?;
                    }
                    // Step 3.2.3.10: Let head be a byte sequence containing the first writePosition
                    // bytes of stream’s[[buffer]].
                    // Step 3.2.3.11: Let tail be an empty byte sequence.
                    // Step 3.2.3.12: If writePosition + data’s length is smaller than oldSize:
                    // Step 3.2.3.12.1: Let tail be a byte sequence containing the last oldSize - (writePosition + data’s length) bytes of stream’s [[buffer]].
                    // Step 3.2.3.13: Set stream’s [[buffer]] to the concatenation of
                    // head, data and tail.
                    // Note: Writing at writePosition in place yields the same head,
                    // data, and preserved tail without copying the whole buffer.
                    file.seek(SeekFrom::Start(write_position))
                        .map_err(|error| {
                            FileSystemError::new("UnknownError", &error.to_string())
                        })?;
                    file.write_all(&data_bytes).map_err(|error| {
                        FileSystemError::new("UnknownError", &error.to_string())
                    })?;
                    file.set_len(old_size.max(end)).map_err(|error| {
                        FileSystemError::new("UnknownError", &error.to_string())
                    })?;
                    // Step 3.2.3.14: If the operations modifying stream’s [[buffer]] in the previous steps failed due to exceeding the storage quota, reject p with a QuotaExceededError and abort these steps, leaving stream’s [[buffer]] unmodified.
                    // Step 3.2.3.15: Set stream’s [[seekOffset]] to writePosition + data’s
                    // length.
                    if let Some(state_mut) = self.writables.get_mut(&stream_id) {
                        state_mut.seek_offset = end;
                    }
                    // Step 3.2.3.16: Resolve p.
                    Ok(())
                }
                FileSystemWriteChunk::Seek { position } => {
                    // Step 3.2.4: Otherwise, if command is "seek":
                    // Step 3.2.4.1: Assert: chunk is a dictionary.
                    // Note: write_a_chunk (step 1) rejects a missing position
                    // before the request is sent.
                    // Step 3.2.4.2: If chunk["position"] does not exist, reject p with a TypeError and abort these steps.
                    // Step 3.2.4.3: Set stream’s [[seekOffset]] to
                    // chunk["position"].
                    if let Some(state_mut) = self.writables.get_mut(&stream_id) {
                        state_mut.seek_offset = position;
                    }
                    // Step 3.2.4.4: Resolve p.
                    Ok(())
                }
                FileSystemWriteChunk::Truncate { size } => {
                    // Step 3.2.5: Otherwise, if command is "truncate":
                    // Step 3.2.5.1: Assert: chunk is a dictionary.
                    // Step 3.2.5.2: If chunk["size"] does not exist,
                    // reject p with a TypeError and abort these steps.
                    // Note: write_a_chunk (step 1) rejects a missing size before
                    // the request is sent.
                    // Step 3.2.5.3: Let newSize be chunk["size"].
                    if size > MAX_FILE_SIZE {
                        return Err(FileSystemError::new(
                            "QuotaExceededError",
                            "the truncate exceeds the file size limit",
                        ));
                    }
                    let file = fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .create(true)
                        .truncate(false)
                        .open(&state.swap_path)
                        .map_err(|error| {
                            FileSystemError::new("UnknownError", &error.to_string())
                        })?;
                    // Step 3.2.5.4: Let oldSize be stream’s [[buffer]]’s length.
                    // Step 3.2.5.5: If newSize is larger than oldSize:
                    // Step 3.2.5.5.1: Set stream’s [[buffer]] to a byte sequence formed by concating stream’s [[buffer]] with a byte sequence containing newSize-oldSize 0x00 bytes.
                    // Step 3.2.5.5.2: If the operation in the previous step failed due to exceeding the storage quota, reject p with a QuotaExceededError and abort these steps, leaving stream’s [[buffer]] unmodified.
                    // Step 3.2.5.6: Otherwise, if newSize is smaller than oldSize:
                    // Step 3.2.5.6.1: Set stream’s [[buffer]] to a byte sequence containing the first newSize bytes in stream’s [[buffer]].
                    // Note: set_len in place yields both the zero-padded larger
                    // buffer and the truncated shorter buffer.
                    file.set_len(size).map_err(|error| {
                        FileSystemError::new("UnknownError", &error.to_string())
                    })?;
                    // Step 3.2.5.7: If stream’s [[seekOffset]] is bigger than newSize,
                    // set stream’s [[seekOffset]] to newSize.
                    if let Some(state_mut) = self.writables.get_mut(&stream_id)
                        && state_mut.seek_offset > size
                    {
                        state_mut.seek_offset = size;
                    }
                    // Step 3.2.5.8: Resolve p.
                    Ok(())
                }
            }
        })();
        WriteChunkOutcome::Settled(result)
    }

    /// Reads a Blob's file-reference parts for <https://fs.spec.whatwg.org/#write-a-chunk> step 3.2.3.7.1 off the file system queue while holding shared locks on the source entries.
    #[allow(clippy::too_many_arguments)]
    fn start_write_blob_copy(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        stream_id: u64,
        state: &WritableState,
        blob: &SerializedBlob,
        position: Option<u64>,
        reply: &FileSystemReplyTarget,
        call: u64,
    ) -> WriteChunkOutcome {
        if !self.storage_key_is_authorized(content_process, storage_key) {
            return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                "SecurityError",
                "the storage key is not authorized",
            )));
        }
        let mut total_length = 0u64;
        let mut segments = Vec::new();
        let mut entry_ids = HashSet::new();
        for part in &blob.parts {
            match part {
                SerializedBlobPart::Bytes(data) => {
                    total_length = total_length.saturating_add(data.len() as u64);
                    segments.push(WriteSegment::Bytes(data.clone()));
                }
                SerializedBlobPart::File {
                    reference,
                    offset,
                    length,
                } => {
                    let Some(entry) = self.entries.get(&reference.entry) else {
                        return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                            "NotFoundError",
                            "the file was removed",
                        )));
                    };
                    if entry.storage_key != storage_key
                        || !self.storage_key_is_authorized(content_process, &entry.storage_key)
                    {
                        return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                            "SecurityError",
                            "the file reference belongs to another storage key",
                        )));
                    }
                    if !self.verify_reference(entry, reference) {
                        return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                            "NotReadableError",
                            "the file reference is not valid",
                        )));
                    }
                    if !entry.present || entry.kind != FileSystemHandleKind::File {
                        return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                            "NotFoundError",
                            "the file was removed",
                        )));
                    }
                    if entry.version != reference.version {
                        return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                            "NotReadableError",
                            "the file changed",
                        )));
                    }
                    entry_ids.insert(entry.id);
                    total_length = total_length.saturating_add(*length);
                    segments.push(WriteSegment::File {
                        entry: reference.entry,
                        offset: *offset,
                        length: *length,
                    });
                }
            }
        }
        let write_position = position.unwrap_or(state.seek_offset);
        let end = write_position.saturating_add(total_length);
        if write_position > MAX_FILE_SIZE || total_length > MAX_FILE_SIZE || end > MAX_FILE_SIZE {
            return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                "QuotaExceededError",
                "the write exceeds the file size limit",
            )));
        }
        let mut sorted_entries: Vec<u64> = entry_ids.into_iter().collect();
        sorted_entries.sort_unstable();
        let mut locked = Vec::new();
        for entry_id in &sorted_entries {
            if !self.file_entry_lock_take(*entry_id, false) {
                for locked_entry in locked {
                    self.file_entry_lock_release(locked_entry);
                }
                return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                    "NotReadableError",
                    "the file is locked",
                )));
            }
            locked.push(*entry_id);
        }
        let mut handles = HashMap::new();
        for entry_id in &sorted_entries {
            let Some(entry) = self.entries.get(entry_id).cloned() else {
                for locked_entry in locked {
                    self.file_entry_lock_release(locked_entry);
                }
                return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                    "NotReadableError",
                    "the file was removed",
                )));
            };
            match fs::File::open(self.entry_data_path(&entry)) {
                Ok(file) => {
                    handles.insert(*entry_id, file);
                }
                Err(error) => {
                    for locked_entry in locked {
                        self.file_entry_lock_release(locked_entry);
                    }
                    return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                        "NotReadableError",
                        &error.to_string(),
                    )));
                }
            }
        }
        let swap = match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&state.swap_path)
        {
            Ok(file) => file,
            Err(error) => {
                for locked_entry in locked {
                    self.file_entry_lock_release(locked_entry);
                }
                return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                    "UnknownError",
                    &error.to_string(),
                )));
            }
        };
        let old_size = match swap.metadata() {
            Ok(metadata) => metadata.len(),
            Err(error) => {
                for locked_entry in locked {
                    self.file_entry_lock_release(locked_entry);
                }
                return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                    "UnknownError",
                    &error.to_string(),
                )));
            }
        };
        if write_position > old_size
            && let Err(error) = swap.set_len(write_position)
        {
            for locked_entry in locked {
                self.file_entry_lock_release(locked_entry);
            }
            return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                "UnknownError",
                &error.to_string(),
            )));
        }
        let job_id = self.next_write_job_id;
        self.next_write_job_id += 1;
        let sender = self.command_sender.clone();
        let trace_chunks = (blob.parts.len() == 1
            && matches!(blob.parts[0], SerializedBlobPart::File { .. }))
        .then(|| (self.tracer.clone(), env.to_string(), stream_id));
        let join = match std::thread::Builder::new()
            .name(String::from("filesystem-write-copy"))
            .spawn(move || {
                let result = write_blob_parts_in_chunks(
                    swap,
                    &segments,
                    &mut handles,
                    write_position,
                    old_size,
                    trace_chunks,
                );
                if let Err(error) =
                    sender.send(ManagerCommand::WriteCopyFinished { job_id, result })
                {
                    log::error!("failed to report file system write copy completion: {error}");
                }
            }) {
            Ok(join) => join,
            Err(error) => {
                for locked_entry in locked {
                    self.file_entry_lock_release(locked_entry);
                }
                return WriteChunkOutcome::Settled(Err(FileSystemError::new(
                    "UnknownError",
                    &error.to_string(),
                )));
            }
        };
        self.write_copy_jobs.insert(
            job_id,
            WriteCopyJob {
                content_process,
                stream_id,
                entries: sorted_entries,
                reply: reply.clone(),
                call,
                join: Some(join),
            },
        );
        WriteChunkOutcome::Pending
    }

    fn finish_write_copy(&mut self, job_id: u64, result: Result<u64, FileSystemError>) {
        let Some(job) = self.write_copy_jobs.remove(&job_id) else {
            return;
        };
        for entry in job.entries {
            self.file_entry_lock_release(entry);
        }
        if let Some(join) = job.join
            && let Err(error) = join.join()
        {
            log::error!("file system write copy worker panicked: {error:?}");
        }
        match result {
            Ok(seek_end) => {
                if let Some(state) = self.writables.get_mut(&job.stream_id) {
                    state.seek_offset = seek_end;
                }
                self.settle(&job.reply, job.call, Ok(FileSystemTaskValue::Undefined));
            }
            Err(error) => {
                self.drop_writable(job.stream_id);
                self.settle(&job.reply, job.call, Err(error));
            }
        }
    }

    /// <https://fs.spec.whatwg.org/#create-a-new-filesystemwritablefilestream>
    // Note: The standard replaces the data in a storage task (step 4.2.2.3) and
    // then enqueues the release (step 4.2.2.4.1); both run in this one queue
    // step. The rename commits the swap file atomically.
    fn close_algorithm(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        stream_id: u64,
    ) -> Result<(), FileSystemError> {
        let state = self.writable_owned(content_process, env, storage_key, stream_id)?;
        let entry = self
            .entries
            .get(&state.entry)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotReadableError", "the file is gone"))?;
        assert!(
            entry.present,
            "LockedEntriesArePresent: close writes absent entry {}",
            state.entry
        );
        assert!(
            entry.lock != LOCK_OPEN,
            "ContentsChangeUnderALock: close writes entry {} without a lock",
            state.entry
        );
        let old_version = entry.version;
        let disk_path = self.entry_data_path(&entry);
        // Step 4.2.1: Let accessResult be the result of running file’s query access given "readwrite".
        // Note: A bucket file system grants query access.
        // Step 4.2.2: Queue a storage task with file’s relevant global object to run these steps:
        // Step 4.2.2.1: If accessResult’s permission state is not "granted", reject closeResult with a DOMException of accessResult’s error name and abort these steps.
        // Step 4.2.2.2: Run implementation-defined malware scans and safe browsing checks. If these checks fail, reject closeResult with an "AbortError" DOMException and abort these steps.
        // Step 4.2.2.3: Set stream’s [[file]]’s
        // binary data to stream’s [[buffer]].
        let result = (|| -> Result<(), FileSystemError> {
            let swap = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&state.swap_path)
                .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
            swap.sync_all()
                .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
            fs::rename(&state.swap_path, &disk_path)
                .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
            Ok(())
        })();
        if result.is_ok()
            && let Some(entry) = self.entries.get_mut(&state.entry)
        {
            entry.version += 1;
            assert_eq!(
                entry.version,
                old_version + 1,
                "ContentsChangeUnderALock: close must increment the version"
            );
            entry.last_modified_ms = now_ms();
        }
        if result.is_ok() {
            self.save_table(storage_key);
            self.touch(state.entry);
        }
        // Step 4.2.2.4: Enqueue the following steps to the file system queue:
        // Step 4.2.2.4.1: Release the lock on
        // stream’s [[file]].
        self.drop_writable(stream_id);
        // Step 4.2.2.4.2: Queue a storage task with file’s relevant global object to resolve closeResult with undefined.
        // Note: The storage task resolves or rejects closeResult in
        // content/src/filesystem/tasks.rs::handle_settle.
        result
    }

    /// <https://fs.spec.whatwg.org/#create-a-new-filesystemwritablefilestream>
    // Note: Also the release after a rejected chunk; it does nothing when the
    // lock has already been released.
    fn abort_algorithm(&mut self, content_process: Uuid, env: EventLoopId, stream_id: u64) {
        // Step 5.1: Enqueue this step to the file system queue:
        // Step 5.1.1: Release the lock on
        // stream’s [[file]].
        if let Some(state) = self.writables.get(&stream_id)
            && state.open
            && state.content_process == content_process
            && state.env == env
        {
            self.drop_writable(stream_id);
        }
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createsyncaccesshandle>
    // Note: Steps 1-5 run in the content process, and steps 6.8.2-6.8.3 run
    // in the content process's RunTask handler. This runs steps 6.1, 6.5-6.7
    // on the file system queue; the bucket file system check (step 5) is
    // always true, and the permission check (step 6.2/6.3) always grants.
    fn create_sync_access_handle(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        locator: &SignedLocator,
    ) -> Result<u64, FileSystemError> {
        // Step 6.1: Let entry be the result of locating an entry given locator.
        let entry_id = self.read_locator_checked(content_process, storage_key, locator)?;
        // Step 6.2: Let accessResult be the result of running entry’s request access given "readwrite".
        // Note: A bucket file system grants request access.
        // Step 6.3: If accessResult’s permission state is not "granted", queue a storage task with global to reject result with a DOMException of accessResult’s error name and abort these steps.
        // Step 6.4: If isInABucketFileSystem is false, queue a storage task with global to reject result with an "InvalidStateError" DOMException and abort these steps.
        // Note: Every file system here is a bucket file system, so
        // isInABucketFileSystem is true (step 5).
        // Step 6.5: If entry is null, queue a storage task with global to reject result with a "NotFoundError" DOMException and abort these steps.
        let entry = self
            .entries
            .get(&entry_id)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotFoundError", "the file does not exist"))?;
        // Step 6.6: Assert: entry is a file entry.
        if entry.kind != FileSystemHandleKind::File {
            return Err(FileSystemError::new("TypeMismatchError", "not a file"));
        }
        // Step 6.7: Let lockResult be the result of taking a lock
        // with "exclusive" on entry.
        if !self.file_entry_lock_take(entry_id, true) {
            // Step 6.8: Queue a storage task with global to run these steps:
            // Step 6.8.1: If lockResult is "failure", reject result with a
            // "NoModificationAllowedError" DOMException and abort these steps.
            return Err(FileSystemError::new(
                "NoModificationAllowedError",
                "the file is locked",
            ));
        }
        let access_id = self.next_access_id;
        self.next_access_id += 1;
        self.accesses.insert(
            access_id,
            AccessState {
                entry: entry_id,
                env,
                content_process,
                storage_key: storage_key.to_owned(),
                cursor: 0,
                open: true,
            },
        );
        // Step 6.8.2: Let handle be the result of creating a new FileSystemSyncAccessHandle for entry in realm.
        // Step 6.8.3: Resolve result with handle.
        // Note: The handle object and promise resolution happen in
        // content/src/filesystem/tasks.rs::handle_settle.
        Ok(access_id)
    }

    fn access_owned(
        &self,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
    ) -> Result<AccessState, FileSystemError> {
        let Some(state) = self.accesses.get(&access_id).cloned() else {
            return Err(FileSystemError::new(
                "InvalidStateError",
                "the access handle is closed",
            ));
        };
        if !state.open || state.content_process != content_process || state.env != env {
            return Err(FileSystemError::new(
                "InvalidStateError",
                "the access handle is closed",
            ));
        }
        Ok(state)
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-read-buffer-filesystemreadwriteoptions-options>
    // Note: Step 1, step 2 (bufferSize from the buffer argument), steps 13-14
    // (writing into the buffer), and step 16 run in the content process. This
    // runs the file-reading steps on the file system queue.
    fn sync_read(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
        size: u64,
        at: Option<u64>,
    ) -> Result<Vec<u8>, FileSystemError> {
        let state = self.access_owned(content_process, env, access_id)?;
        let entry = self
            .entries
            .get(&state.entry)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotReadableError", "the file is gone"))?;
        // Step 3: Let fileContents be this’s [[file]]’s binary data.
        let mut file = fs::File::open(self.entry_data_path(&entry))
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        // Step 4: Let fileSize be fileContents’s length.
        let file_size = file
            .metadata()
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?
            .len();
        // Step 5: Let readStart be options["at"] if
        // options["at"] exists; otherwise
        // this’s file position cursor.
        let read_start = at.unwrap_or(state.cursor);
        // Step 6: If the underlying file system does not support reading from a file offset of readStart, throw a TypeError.
        // Note: The host file system supports reading from any offset.
        // Step 7: If readStart is larger than fileSize:
        if read_start > file_size {
            // Step 7.1: Set this’s file position cursor to fileSize.
            // Step 7.2: Return 0.

            if let Some(state_mut) = self.accesses.get_mut(&access_id) {
                state_mut.cursor = file_size;
            }
            return Ok(Vec::new());
        }
        // Step 8: Let readEnd be readStart + (bufferSize − 1).
        // Step 9: If readEnd is larger than fileSize, set readEnd to fileSize.
        let read_end = read_start.saturating_add(size).min(file_size);
        if read_end <= read_start {
            if let Some(state_mut) = self.accesses.get_mut(&access_id) {
                state_mut.cursor = read_start;
            }
            return Ok(Vec::new());
        }
        // Step 10: Let bytes be a byte sequence containing the bytes from readStart to readEnd of fileContents.
        if read_end - read_start > MAX_FILE_SIZE {
            return Err(FileSystemError::new(
                "NotReadableError",
                "the read range is too large",
            ));
        }
        let read_length = usize::try_from(read_end - read_start)
            .map_err(|_| FileSystemError::new("NotReadableError", "the read range is too large"))?;
        file.seek(SeekFrom::Start(read_start))
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        let mut bytes = vec![0u8; read_length];
        file.read_exact(&mut bytes)
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        // Step 11: Let result be bytes’s length.
        // Step 12: If the operations reading from fileContents in the previous steps failed:
        // Step 12.1: If there were partial reads and the number of bytes that were read into bytes is known, set result to the number of read bytes.
        // Step 12.2: Otherwise set result to 0.
        // Note: A host read error rejects the synchronous read with
        // NotReadableError instead of returning a partial result.
        // Step 13: Let arrayBuffer be buffer’s underlying buffer.
        // Step 14: Write bytes into arrayBuffer.
        // Note: Steps 13 and 14 run in content
        // (content/src/filesystem/sync_access_handle.rs::read).
        // Step 15: Set this’s file position cursor to readStart + result.
        if let Some(state_mut) = self.accesses.get_mut(&access_id) {
            state_mut.cursor = read_start + bytes.len() as u64;
        }
        // Step 16: Return result.
        Ok(bytes)
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-write-buffer-filesystemreadwriteoptions-options>
    // Note: Step 1, step 6 (bufferSize), and step 16 run in the content
    // process. This runs the file-writing steps on the file system queue.
    fn sync_write(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
        data: &[u8],
        at: Option<u64>,
    ) -> Result<u64, FileSystemError> {
        let state = self.access_owned(content_process, env, access_id)?;
        let entry = self
            .entries
            .get(&state.entry)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotReadableError", "the file is gone"))?;
        assert!(
            entry.lock != LOCK_OPEN,
            "ContentsChangeUnderALock: sync write changes entry {} without a lock",
            state.entry
        );
        let disk = self.entry_data_path(&entry);
        // Step 2: Let writePosition be options["at"] if
        // options["at"] exists; otherwise
        // this’s file position cursor.
        let write_position = at.unwrap_or(state.cursor);
        // Step 3: If the underlying file system does not support writing to a file offset of writePosition, throw a TypeError.
        // Note: The host file system supports writing at any offset.
        let end = write_position.saturating_add(data.len() as u64);
        // Step 12: If newSize − oldSize exceeds the available storage quota, throw a QuotaExceededError.
        if write_position > MAX_FILE_SIZE || end > MAX_FILE_SIZE {
            return Err(FileSystemError::new(
                "QuotaExceededError",
                "the write exceeds the file size limit",
            ));
        }
        // Step 4: Let fileContents be a copy of this’s
        // [[file]]’s binary data.
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&disk)
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        // Step 5: Let oldSize be fileContents’s length.
        let old_size = file
            .metadata()
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?
            .len();
        // Step 7: If writePosition is larger than oldSize,
        // append writePosition − oldSize 0x00 (NUL) bytes to the end of fileContents.
        if write_position > old_size {
            file.set_len(write_position)
                .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        }
        // Step 8: Let head be a byte sequence containing the first writePosition bytes of fileContents.
        // Step 9: Let tail be an empty byte sequence.
        // Step 10: If writePosition + bufferSize is smaller than oldSize:
        // Step 10.1: Set tail to a byte sequence containing the last oldSize − (writePosition + bufferSize) bytes of fileContents.
        // Step 11: Let newSize be head’s length + bufferSize + tail’s length.
        // Step 13: Set this’s [[file]]’s
        // binary data to the concatenation of
        // head, the contents of buffer and tail.
        // Note: Writing at writePosition in place yields the same head, data,
        // and preserved tail without copying the whole file.
        file.seek(SeekFrom::Start(write_position))
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        file.write_all(data)
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        file.set_len(old_size.max(end))
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        // Step 14: If the operations modifying the this’s [[file]]’s binary data in the previous steps failed:
        // Step 14.1: If there were partial writes and the number of bytes that were written from buffer is known:
        // Step 14.1.1: Let bytesWritten be the number of bytes that were written from buffer.
        // Step 14.1.2: Set this’s file position cursor to writePosition + bytesWritten.
        // Step 14.1.3: Return bytesWritten.
        // Step 14.2: Otherwise throw an "InvalidStateError" DOMException.
        // Note: A host write error rejects with UnknownError before this point;
        // the number of bytes written is not tracked.
        if let Some(entry) = self.entries.get_mut(&state.entry) {
            entry.version += 1;
            entry.last_modified_ms = now_ms();
        }
        self.save_table(&state.storage_key);
        self.touch(state.entry);
        // Step 15: Set this’s file position cursor to writePosition + bufferSize.
        if let Some(state_mut) = self.accesses.get_mut(&access_id) {
            state_mut.cursor = end;
        }
        // Step 16: Return bufferSize.
        Ok(data.len() as u64)
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-truncate>
    // Note: Step 1 runs in the content process; this runs the size change on
    // the file system queue.
    fn sync_truncate(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
        new_size: u64,
    ) -> Result<(), FileSystemError> {
        let state = self.access_owned(content_process, env, access_id)?;
        let entry = self
            .entries
            .get(&state.entry)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotReadableError", "the file is gone"))?;
        assert!(
            entry.lock != LOCK_OPEN,
            "ContentsChangeUnderALock: sync truncate changes entry {} without a lock",
            state.entry
        );
        if new_size > MAX_FILE_SIZE {
            return Err(FileSystemError::new(
                "QuotaExceededError",
                "the truncate exceeds the file size limit",
            ));
        }
        let disk = self.entry_data_path(&entry);
        // Step 2: Let fileContents be a copy of this’s
        // [[file]]’s binary data.
        // Step 3: Let oldSize be the length of this’s [[file]]’s binary data.
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&disk)
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        // Step 4: If the underlying file system does not support setting a file’s size to newSize, throw a TypeError.
        // Note: The host file system supports setting the size.
        // Step 5: If newSize is larger than oldSize:
        // Step 5.1: If newSize − oldSize exceeds the available storage quota, throw a QuotaExceededError.
        // Step 5.2: Set this’s [[file]]’s to a byte sequence formed by concatenating fileContents with a byte sequence containing newSize − oldSize 0x00 bytes.
        // Step 5.3: If the operations modifying the this’s [[file]]’s binary data in the previous steps failed, throw an "InvalidStateError" DOMException.
        // Step 6: Otherwise, if newSize is smaller than oldSize:
        // Step 6.1: Set this’s [[file]]’s to a byte sequence containing the first newSize bytes in fileContents.
        // Step 6.2: If the operations modifying the this’s [[file]]’s binary data in the previous steps failed, throw an "InvalidStateError" DOMException.
        file.set_len(new_size)
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        if let Some(entry) = self.entries.get_mut(&state.entry) {
            entry.version += 1;
            entry.last_modified_ms = now_ms();
        }
        self.save_table(&state.storage_key);
        self.touch(state.entry);
        // Step 7: If this’s file position cursor is greater than newSize, then set file position cursor to newSize.
        if let Some(state_mut) = self.accesses.get_mut(&access_id)
            && state_mut.cursor > new_size
        {
            state_mut.cursor = new_size;
        }
        Ok(())
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-getsize>
    // Note: Step 1 runs in the content process; this returns the file's
    // length for step 2.
    fn sync_get_size(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
    ) -> Result<u64, FileSystemError> {
        let state = self.access_owned(content_process, env, access_id)?;
        let entry = self
            .entries
            .get(&state.entry)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotReadableError", "the file is gone"))?;
        let metadata = fs::metadata(self.entry_data_path(&entry))
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        // Step 2: Return this’s [[file]]’s
        // binary data’s length.
        Ok(metadata.len())
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-flush>
    // Note: Step 1 runs in the content process. Every write uses the host file
    // system directly, so step 2 has no cached modifications to transfer.
    fn sync_flush(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
    ) -> Result<(), FileSystemError> {
        let state = self.access_owned(content_process, env, access_id)?;
        let entry = self
            .entries
            .get(&state.entry)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotReadableError", "the file is gone"))?;
        // Step 2: Attempt to transfer all cached modifications of the file’s content to the
        // file system’s underlying storage device.
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.entry_data_path(&entry))
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        file.sync_all()
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-close>
    // Note: Steps 1-4 and 6 run in the content process; this runs step 5.1 and
    // returns the reply for step 5.2.
    fn sync_close(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
    ) -> Result<(), FileSystemError> {
        let state = self.access_owned(content_process, env, access_id)?;
        self.accesses.remove(&access_id);
        // Step 5: Enqueue the following steps to the file system queue:
        // Step 5.1: Release the lock on file.
        self.file_entry_lock_release(state.entry);
        // Step 5.2: Set lockReleased to true.
        Ok(())
    }
}
