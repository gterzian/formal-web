//! <https://fs.spec.whatwg.org/>

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use crossbeam_channel::{Receiver, Sender, unbounded};
use ipc_messages::content::{Command, EventLoopId};
use ipc_messages::filesystem::{
    FileReference, FileSystemError, FileSystemHandleKind, FileSystemReplyTarget, FileSystemRequest,
    FileSystemSyncReply, FileSystemTask, FileSystemTaskValue, FileSystemWriteChunk,
    FileSystemWriteData, Locator, SerializedBlob, SerializedBlobPart, SignedLocator,
};
use ipc_messages::safe_passing_of_structured_data::SerializedRecord;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use verification::TLATracer;

const LOCK_OPEN: u8 = 0;
const LOCK_SHARED: u8 = 1;
const LOCK_EXCLUSIVE: u8 = 2;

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

pub(crate) enum ManagerCommand {
    Request(FileSystemRequest),
    RegisterContentProcess(Uuid),
    AuthorizeStorageKey {
        content_process: Uuid,
        storage_key: String,
    },
    CopyForStorage {
        content_process: Uuid,
        storage_key: String,
        record: SerializedRecord,
        reply: Sender<Result<SerializedRecord, FileSystemError>>,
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
        content_process: Uuid,
        storage_key: String,
        record: &SerializedRecord,
    ) -> Result<SerializedRecord, FileSystemError> {
        let (reply, receiver) = unbounded();
        if let Err(error) = self.sender.send(ManagerCommand::CopyForStorage {
            content_process,
            storage_key,
            record: record.clone(),
            reply,
        }) {
            log::error!("failed to send file system copy request: {error}");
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
}

impl FileSystemHandle {
    pub(crate) fn spawn(root: PathBuf) -> Self {
        let (sender, receiver) = unbounded::<ManagerCommand>();
        let root_for_thread = root.clone();
        let join = std::thread::Builder::new()
            .name(String::from("filesystem-manager"))
            .spawn(move || run_manager(root_for_thread, receiver));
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

    pub(crate) fn handle_request(&self, request: FileSystemRequest) {
        let Some(sender) = &self.sender else {
            return;
        };
        if let Err(error) = sender.send(ManagerCommand::Request(request)) {
            log::error!("failed to send file system request to manager thread: {error}");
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

fn run_manager(root: PathBuf, receiver: Receiver<ManagerCommand>) {
    let signing_key = load_or_create_signing_key(&root);
    let mut manager = FileSystemManager::new(root, signing_key);
    while let Ok(command) = receiver.recv() {
        match command {
            ManagerCommand::Request(request) => {
                manager.handle_request(request);
                manager.assert_invariants();
            }
            ManagerCommand::RegisterContentProcess(content_process) => {
                manager.register_content_process(content_process)
            }
            ManagerCommand::AuthorizeStorageKey {
                content_process,
                storage_key,
            } => manager.authorize_storage_key(content_process, storage_key),
            ManagerCommand::CopyForStorage {
                content_process,
                storage_key,
                record,
                reply,
            } => {
                let result =
                    manager.copy_record_for_storage(content_process, &storage_key, &record);
                let _ = reply.send(result);
            }
            ManagerCommand::SetTracer(tracer) => manager.set_tracer(tracer),
            ManagerCommand::Shutdown => break,
        }
    }
}

fn load_or_create_signing_key(root: &Path) -> [u8; 32] {
    let directory = root.join("filesystem");
    if let Err(error) = fs::create_dir_all(&directory) {
        log::error!("failed to create file system directory: {error}");
    }
    let path = directory.join("signing-key");
    match fs::read(&path) {
        Ok(bytes) if bytes.len() == 32 => {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            key
        }
        _ => {
            let mut hasher = Sha256::new();
            hasher.update(Uuid::new_v4().as_bytes());
            hasher.update(std::process::id().to_le_bytes());
            hasher.update(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|duration| duration.as_nanos().to_le_bytes())
                    .unwrap_or([0u8; 16]),
            );
            let digest = hasher.finalize();
            let mut key = [0u8; 32];
            key.copy_from_slice(&digest);
            if let Err(error) = fs::write(&path, key) {
                log::error!("failed to store file system signing key: {error}");
            }
            key
        }
    }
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

struct FileSystemManager {
    root: PathBuf,
    signing_key: [u8; 32],
    authorized_storage_keys: HashMap<Uuid, HashSet<String>>,
    entries: HashMap<u64, Entry>,
    path_ids: HashMap<(String, Vec<String>), u64>,
    next_entry_id: u64,
    writables: HashMap<u64, WritableState>,
    accesses: HashMap<u64, AccessState>,
    next_stream_id: u64,
    next_access_id: u64,
    ensured_storage_keys: HashMap<String, u64>,
    tracer: TLATracer,
}

impl FileSystemManager {
    fn new(root: PathBuf, signing_key: [u8; 32]) -> Self {
        Self {
            root,
            signing_key,
            authorized_storage_keys: HashMap::new(),
            entries: HashMap::new(),
            path_ids: HashMap::new(),
            next_entry_id: 1,
            writables: HashMap::new(),
            accesses: HashMap::new(),
            next_stream_id: 1,
            next_access_id: 1,
            ensured_storage_keys: HashMap::new(),
            tracer: TLATracer::new("FileSystem", "formal-web:net", None),
        }
    }

    fn set_tracer(&mut self, tracer: TLATracer) {
        self.tracer = tracer;
    }

    #[track_caller]
    fn trace_event(&mut self, event: &str, args: Vec<String>) {
        if !self.tracer.is_enabled() {
            return;
        }
        let location = Location::caller();
        self.tracer.log_with_location(
            Some("FileSystem"),
            event,
            args,
            location.file(),
            location.line(),
        );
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
        let mut hasher = Sha256::new();
        hasher.update(self.signing_key);
        hasher.update(&payload);
        hasher.update(self.signing_key);
        Ok(hasher.finalize().to_vec())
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

    fn sign_reference(&self, entry: u64, version: u64) -> FileReference {
        let mut hasher = Sha256::new();
        hasher.update(self.signing_key);
        hasher.update(entry.to_le_bytes());
        hasher.update(version.to_le_bytes());
        hasher.update(self.signing_key);
        FileReference {
            entry,
            version,
            signature: hasher.finalize().to_vec(),
        }
    }

    fn verify_reference(&self, reference: &FileReference) -> bool {
        let signed = self.sign_reference(reference.entry, reference.version);
        constant_time_eq(&signed.signature, &reference.signature)
    }

    fn disk_path(&self, storage_key: &str, path: &[String]) -> PathBuf {
        let mut result = storage_key_directory(&self.root, storage_key);
        for segment in path.iter().skip(1) {
            result.push(segment);
        }
        result
    }

    fn ensure_storage_key(&mut self, storage_key: &str) -> Result<u64, FileSystemError> {
        if let Some(root_id) = self.ensured_storage_keys.get(storage_key) {
            return Ok(*root_id);
        }
        let directory = storage_key_directory(&self.root, storage_key);
        fs::create_dir_all(&directory)
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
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
        self.entries.insert(root_id, root_entry);
        self.path_ids
            .insert((storage_key.to_owned(), vec![String::new()]), root_id);
        self.scan_directory(storage_key, root_id, &directory, vec![String::new()]);
        self.ensured_storage_keys
            .insert(storage_key.to_owned(), root_id);
        Ok(root_id)
    }

    fn scan_directory(
        &mut self,
        storage_key: &str,
        parent_id: u64,
        directory: &Path,
        path: Vec<String>,
    ) {
        let Ok(read_dir) = fs::read_dir(directory) else {
            return;
        };
        for entry in read_dir.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = if file_type.is_dir() {
                FileSystemHandleKind::Directory
            } else {
                FileSystemHandleKind::File
            };
            let child_id = self.next_entry_id;
            self.next_entry_id += 1;
            let mut child_path = path.clone();
            child_path.push(name.clone());
            let last_modified_ms = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0);
            self.entries.insert(
                child_id,
                Entry {
                    id: child_id,
                    storage_key: storage_key.to_owned(),
                    kind,
                    name,
                    path: child_path.clone(),
                    parent: Some(parent_id),
                    present: true,
                    version: if kind == FileSystemHandleKind::File {
                        1
                    } else {
                        0
                    },
                    last_modified_ms,
                    lock: LOCK_OPEN,
                    shared_count: 0,
                },
            );
            self.path_ids
                .insert((storage_key.to_owned(), child_path.clone()), child_id);
            if kind == FileSystemHandleKind::Directory {
                self.scan_directory(storage_key, child_id, &entry.path(), child_path);
            }
        }
    }

    fn locate_path(&self, storage_key: &str, path: &[String]) -> Option<u64> {
        self.path_ids
            .get(&(storage_key.to_owned(), path.to_vec()))
            .copied()
            .filter(|id| self.entries.get(id).is_some_and(|entry| entry.present))
    }

    fn child_named(&self, parent: u64, name: &str) -> Option<u64> {
        self.entries.values().find_map(|entry| {
            (entry.present && entry.parent == Some(parent) && entry.name == name)
                .then_some(entry.id)
        })
    }

    fn children_of(&self, parent: u64) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .entries
            .values()
            .filter(|entry| entry.present && entry.parent == Some(parent))
            .map(|entry| entry.id)
            .collect();
        ids.sort_by(|a, b| {
            self.entries
                .get(a)
                .map(|entry| entry.name.clone())
                .cmp(&self.entries.get(b).map(|entry| entry.name.clone()))
        });
        ids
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
                return true;
            }
            // Step 5: Return "failure".
            return false;
        }
        // Step 4: If value is "shared":
        // Step 4.1: If lock is "open":
        if entry.lock == LOCK_OPEN {
            // Step 4.1.1: Set lock to "taken-shared".
            entry.lock = LOCK_SHARED;
            // Step 4.1.2: Set count to 1.
            entry.shared_count = 1;
            // Step 4.1.3: Return "success".
            return true;
        }
        // Step 4.2: Otherwise, if lock is "taken-shared":
        if entry.lock == LOCK_SHARED {
            // Step 4.2.1: Increase count by 1.
            entry.shared_count += 1;
            // Step 4.2.2: Return "success".
            return true;
        }
        // Step 5: Return "failure".
        false
    }

    /// <https://fs.spec.whatwg.org/#file-entry-lock-release>
    fn file_entry_lock_release(&mut self, entry_id: u64) {
        let Some(entry) = self.entries.get_mut(&entry_id) else {
            return;
        };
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
            .filter(|(_, state)| {
                state.open && state.content_process == content_process && state.env == env
            })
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
            if let Some(state) = self.accesses.get_mut(&id) {
                state.open = false;
                let entry = state.entry;
                self.file_entry_lock_release(entry);
            }
        }
    }

    fn drop_writable(&mut self, stream_id: u64) {
        if let Some(state) = self.writables.get_mut(&stream_id)
            && state.open
        {
            state.open = false;
            let entry = state.entry;
            let swap_path = state.swap_path.clone();
            if let Err(error) = fs::remove_file(swap_path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                log::error!("failed to remove file system swap file: {error}");
            }
            self.file_entry_lock_release(entry);
        }
    }

    fn blob_bytes(&mut self, blob: &SerializedBlob) -> Result<Vec<u8>, FileSystemError> {
        let mut bytes = Vec::new();
        for part in &blob.parts {
            match part {
                SerializedBlobPart::Bytes(data) => bytes.extend_from_slice(data),
                SerializedBlobPart::File {
                    reference,
                    offset,
                    length,
                } => {
                    let data = self.read_reference(reference, *offset, *length)?;
                    bytes.extend_from_slice(&data);
                }
            }
        }
        Ok(bytes)
    }

    fn read_reference(
        &self,
        reference: &FileReference,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, FileSystemError> {
        if !self.verify_reference(reference) {
            return Err(FileSystemError::new(
                "NotReadableError",
                "the file reference is not valid",
            ));
        }
        let Some(entry) = self.entries.get(&reference.entry) else {
            return Err(FileSystemError::new(
                "NotFoundError",
                "the file was removed",
            ));
        };
        if !entry.present || entry.kind != FileSystemHandleKind::File {
            return Err(FileSystemError::new(
                "NotFoundError",
                "the file was removed",
            ));
        }
        if entry.version != reference.version {
            return Err(FileSystemError::new("NotReadableError", "the file changed"));
        }
        let path = self.disk_path(&entry.storage_key, &entry.path);
        let mut file = fs::File::open(&path)
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        let file_length = file
            .metadata()
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?
            .len();
        let start = offset.min(file_length);
        let end = offset.saturating_add(length).min(file_length);
        if end <= start {
            return Ok(Vec::new());
        }
        let read_length = usize::try_from(end - start)
            .map_err(|_| FileSystemError::new("NotReadableError", "the read range is too large"))?;
        file.seek(SeekFrom::Start(start))
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        let mut data = vec![0u8; read_length];
        file.read_exact(&mut data)
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        Ok(data)
    }

    fn copy_blob_for_storage(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        blob: &SerializedBlob,
    ) -> Result<SerializedBlob, FileSystemError> {
        if !self.storage_key_is_authorized(content_process, storage_key) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the storage key is not authorized",
            ));
        }
        self.ensure_storage_key(storage_key)?;
        let mut parts = Vec::new();
        for part in &blob.parts {
            match part {
                SerializedBlobPart::Bytes(data) => {
                    parts.push(SerializedBlobPart::Bytes(data.clone()))
                }
                SerializedBlobPart::File {
                    reference,
                    offset,
                    length,
                } => {
                    let data = self.read_reference(reference, *offset, *length)?;
                    parts.push(SerializedBlobPart::Bytes(data));
                }
            }
        }
        Ok(SerializedBlob {
            media_type: blob.media_type.clone(),
            parts,
        })
    }

    fn copy_record_for_storage(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        record: &SerializedRecord,
    ) -> Result<SerializedRecord, FileSystemError> {
        if !self.storage_key_is_authorized(content_process, storage_key) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the storage key is not authorized",
            ));
        }
        self.ensure_storage_key(storage_key)?;
        match record {
            SerializedRecord::Blob(blob) => Ok(SerializedRecord::Blob(
                self.copy_blob_for_storage(content_process, storage_key, blob)?,
            )),
            SerializedRecord::File {
                blob,
                name,
                last_modified,
            } => Ok(SerializedRecord::File {
                blob: self.copy_blob_for_storage(content_process, storage_key, blob)?,
                name: name.clone(),
                last_modified: *last_modified,
            }),
            SerializedRecord::Map(entries) => {
                let mut copied = Vec::with_capacity(entries.len());
                for (key, value) in entries {
                    copied.push((
                        self.copy_record_for_storage(content_process, storage_key, key)?,
                        self.copy_record_for_storage(content_process, storage_key, value)?,
                    ));
                }
                Ok(SerializedRecord::Map(copied))
            }
            SerializedRecord::Set(entries) => {
                let mut copied = Vec::with_capacity(entries.len());
                for entry in entries {
                    copied.push(self.copy_record_for_storage(
                        content_process,
                        storage_key,
                        entry,
                    )?);
                }
                Ok(SerializedRecord::Set(copied))
            }
            SerializedRecord::Array { length, properties } => {
                let mut copied = Vec::with_capacity(properties.len());
                for (key, value) in properties {
                    copied.push((
                        key.clone(),
                        self.copy_record_for_storage(content_process, storage_key, value)?,
                    ));
                }
                Ok(SerializedRecord::Array {
                    length: *length,
                    properties: copied,
                })
            }
            SerializedRecord::Object(properties) => {
                let mut copied = Vec::with_capacity(properties.len());
                for (key, value) in properties {
                    copied.push((
                        key.clone(),
                        self.copy_record_for_storage(content_process, storage_key, value)?,
                    ));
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
                    Some(cause) => Some(Box::new(self.copy_record_for_storage(
                        content_process,
                        storage_key,
                        cause,
                    )?)),
                    None => None,
                };
                Ok(SerializedRecord::Error {
                    name: name.clone(),
                    message: message.clone(),
                    stack: stack.clone(),
                    cause,
                })
            }
            other => Ok(other.clone()),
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
        let disk = self.disk_path(storage_key, &path);
        if kind == FileSystemHandleKind::Directory {
            fs::create_dir(&disk)
                .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        } else {
            if let Some(parent_dir) = disk.parent() {
                fs::create_dir_all(parent_dir)
                    .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
            }
            fs::write(&disk, b"")
                .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        }
        let id = self.next_entry_id;
        self.next_entry_id += 1;
        self.entries.insert(
            id,
            Entry {
                id,
                storage_key: storage_key.to_owned(),
                kind,
                name,
                path: path.clone(),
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
            },
        );
        self.path_ids.insert((storage_key.to_owned(), path), id);
        Ok(id)
    }

    fn remove_entry_tree(&mut self, entry_id: u64) -> Result<(), FileSystemError> {
        let Some(entry) = self.entries.get(&entry_id).cloned() else {
            return Ok(());
        };
        if entry.kind == FileSystemHandleKind::Directory {
            for child in self.children_of(entry_id) {
                self.remove_entry_tree(child)?;
            }
        }
        let disk = self.disk_path(&entry.storage_key, &entry.path);
        let result = if entry.kind == FileSystemHandleKind::Directory {
            fs::remove_dir_all(&disk).or_else(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(error)
                }
            })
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
        if let Some(entry) = self.entries.get_mut(&entry_id) {
            entry.present = false;
        }
        self.path_ids
            .remove(&(entry.storage_key.clone(), entry.path.clone()));
        Ok(())
    }

    fn assert_invariants(&self) {
        for (entry_id, entry) in &self.entries {
            if !entry.present {
                assert!(
                    entry.lock == LOCK_OPEN && entry.shared_count == 0,
                    "LockedEntriesArePresent: locked entry {entry_id} is not present"
                );
                continue;
            }
            let open_writables = self
                .writables
                .values()
                .filter(|state| state.open && state.entry == *entry_id)
                .count() as u32;
            let open_accesses = self
                .accesses
                .values()
                .filter(|state| state.open && state.entry == *entry_id)
                .count();
            match entry.lock {
                LOCK_OPEN => assert!(
                    open_writables == 0 && open_accesses == 0,
                    "LocksMatchHolders: open entry {entry_id} has holders"
                ),
                LOCK_SHARED => assert!(
                    open_accesses == 0
                        && open_writables == entry.shared_count
                        && entry.shared_count > 0,
                    "LocksMatchHolders: shared lock count does not match holders on entry {entry_id}"
                ),
                LOCK_EXCLUSIVE => assert!(
                    open_writables == 0 && open_accesses == 1,
                    "LocksMatchHolders: exclusive lock does not match its holder on entry {entry_id}"
                ),
                other => panic!("TypeOK: invalid lock state {other} on entry {entry_id}"),
            }
        }
        for (stream_id, state) in &self.writables {
            assert!(
                !state.open
                    || self
                        .entries
                        .get(&state.entry)
                        .is_some_and(|entry| entry.present && entry.lock == LOCK_SHARED),
                "LocksMatchHolders: open writable {stream_id} has no shared lock"
            );
        }
        for (access_id, state) in &self.accesses {
            assert!(
                !state.open
                    || self
                        .entries
                        .get(&state.entry)
                        .is_some_and(|entry| entry.present && entry.lock == LOCK_EXCLUSIVE),
                "LocksMatchHolders: open access handle {access_id} has no exclusive lock"
            );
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
                env: _,
                storage_key,
                locator,
                past_results,
            } => {
                let result =
                    self.iterate_entry(content_process, &storage_key, &locator, &past_results);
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
                let result = self.write_chunk(content_process, env, &storage_key, stream_id, chunk);
                self.trace_event("WriteAChunkSteps", vec![env.to_string()]);
                self.settle(
                    &reply,
                    call,
                    result.map(|()| FileSystemTaskValue::Undefined),
                );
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
                        Ok(_) => self.blob_bytes(&blob),
                        Err(error) => Err(error),
                    }
                };
                let _ = reply.send(result);
            }
            FileSystemRequest::ReadBlob {
                reply,
                call,
                content_process,
                env: _,
                storage_key,
                blob,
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
                if let Err(error) = self.ensure_storage_key(&storage_key) {
                    self.settle(&reply, call, Err(error));
                    return;
                }
                let result = self.blob_bytes(&blob);
                self.settle(&reply, call, result.map(FileSystemTaskValue::Bytes));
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
            FileSystemRequest::ReleaseEnvironment {
                content_process,
                env,
            } => {
                self.trace_event("ReleaseEnvironment", vec![env.to_string()]);
                self.release_environment(content_process, env);
            }
        }
    }

    /// <https://w3c.github.io/FileAPI/#blob-get-stream>
    // Note: The content process creates the ReadableStream (steps 1, 2, 4) and
    // delivers the file reading tasks by running them (step 3.1.2); this runs
    // step 3's in-parallel reading from the blob on the file system queue and
    // a reader thread.
    fn get_stream(
        &mut self,
        reply: FileSystemReplyTarget,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        stream_id: u64,
        blob: &SerializedBlob,
    ) {
        if !self.storage_key_is_authorized(content_process, storage_key) {
            let task = FileSystemTask::StreamChunk {
                stream_id,
                result: Err(FileSystemError::new(
                    "SecurityError",
                    "the storage key is not authorized",
                )),
                done: true,
            };
            self.send_task(&reply, task);
            return;
        }
        if let Err(error) = self.ensure_storage_key(storage_key) {
            let task = FileSystemTask::StreamChunk {
                stream_id,
                result: Err(error),
                done: true,
            };
            self.send_task(&reply, task);
            return;
        }
        self.trace_event("GetStreamSteps", vec![env.to_string()]);
        // Step 3: Run the following steps in parallel:
        // Step 3.1: While not all bytes of blob have been read:
        // Step 3.1.1: Let bytes be the byte sequence that results from reading a chunk from blob, or
        // failure if a chunk cannot be read.
        // Step 3.1.2: Queue a global task on the file reading task source given blob’s
        // relevant global object to perform the following steps:
        let result = self.blob_bytes(blob);
        let reply = reply.clone();
        let mut stream_tracer = self.tracer.clone();
        let stream_env = env.to_string();
        std::thread::spawn(move || {
            const CHUNK: usize = 65536;
            let mut trace_read_chunk = || {
                if stream_tracer.is_enabled() {
                    stream_tracer.log_with_location(
                        Some("FileSystem"),
                        "ReadChunk",
                        vec![stream_env.clone(), stream_id.to_string()],
                        file!(),
                        line!(),
                    );
                }
            };
            match result {
                Err(error) => {
                    trace_read_chunk();
                    send_stream_task(
                        &reply,
                        FileSystemTask::StreamChunk {
                            stream_id,
                            result: Err(error),
                            done: true,
                        },
                    );
                }
                Ok(bytes) => {
                    let mut offset = 0;
                    while offset < bytes.len() {
                        let end = (offset + CHUNK).min(bytes.len());
                        trace_read_chunk();
                        if !send_stream_task(
                            &reply,
                            FileSystemTask::StreamChunk {
                                stream_id,
                                result: Ok(bytes[offset..end].to_vec()),
                                done: false,
                            },
                        ) {
                            return;
                        }
                        offset = end;
                    }
                    trace_read_chunk();
                    send_stream_task(
                        &reply,
                        FileSystemTask::StreamChunk {
                            stream_id,
                            result: Ok(Vec::new()),
                            done: true,
                        },
                    );
                }
            }
        });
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
        let parent = self.read_locator_checked(content_process, storage_key, locator)?;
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
        let parent = self.read_locator_checked(content_process, storage_key, locator)?;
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
        let parent = self.read_locator_checked(content_process, storage_key, locator)?;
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
        self.remove_entry_tree(child)
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-resolve>
    fn resolve_entry(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        root: &SignedLocator,
        child: &SignedLocator,
    ) -> Result<Option<Vec<String>>, FileSystemError> {
        self.read_locator_checked(content_process, storage_key, root)?;
        if !self.verify_locator(child) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the locator signature is not valid",
            ));
        }
        if child.locator.root != root.locator.root {
            return Ok(None);
        }
        let child_path = &child.locator.path;
        let root_path = &root.locator.path;
        if child_path == root_path {
            return Ok(Some(Vec::new()));
        }
        if root_path.len() > child_path.len() {
            return Ok(None);
        }
        if root_path
            .iter()
            .zip(child_path.iter())
            .any(|(left, right)| left != right)
        {
            return Ok(None);
        }
        Ok(Some(child_path[root_path.len()..].to_vec()))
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
        self.read_locator_checked(content_process, storage_key, first)?;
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
        storage_key: &str,
        locator: &SignedLocator,
        past_results: &[String],
    ) -> Result<FileSystemTaskValue, FileSystemError> {
        // Note: Steps 1-2 run in the content process; this runs the queued
        // steps 2.1, 2.2, and the storage-task steps 2.3.2-2.3.8.
        // Step 2.1: Let directory be the result of locating an entry
        // given handle’s locator.
        let directory = self.read_locator_checked(content_process, storage_key, locator)?;
        let directory_entry =
            self.entries.get(&directory).cloned().ok_or_else(|| {
                FileSystemError::new("NotFoundError", "the directory does not exist")
            })?;
        // Step 2.3.2.1: Assert: directory is a directory entry.
        if directory_entry.kind != FileSystemHandleKind::Directory {
            return Err(FileSystemError::new("TypeMismatchError", "not a directory"));
        }
        // Step 2.3.3: Let child be a file system entry in
        // directory’s children, such that
        // child’s name is not contained in
        // iterator’s past results, or null if no such entry exists.
        for child in self.children_of(directory) {
            let Some(child_entry) = self.entries.get(&child).cloned() else {
                continue;
            };
            if past_results.contains(&child_entry.name) {
                continue;
            }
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
            return Ok(FileSystemTaskValue::IterationEntry {
                name: child_entry.name,
                locator: child_locator,
            });
        }
        // Step 2.3.4: If child is null, resolve promise with undefined and
        // abort these steps.
        Ok(FileSystemTaskValue::Undefined)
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
        let entry = self
            .entries
            .get(&entry_id)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotFoundError", "the file does not exist"))?;
        // Step 4.3.3: Assert: entry is a file entry.
        if entry.kind != FileSystemHandleKind::File {
            return Err(FileSystemError::new("TypeMismatchError", "not a file"));
        }
        let disk = self.disk_path(storage_key, &entry.path);
        let metadata = fs::metadata(&disk)
            .map_err(|error| FileSystemError::new("NotFoundError", &error.to_string()))?;
        // Step 4.3.9: Set f’s type to an implementation-defined value, based on
        // for example entry’s name or its file extension.
        let media_type = mime_guess::from_path(&entry.name)
            .first_or_octet_stream()
            .essence_str()
            .to_owned();
        // Step 4.3.5: Set f’s snapshot state to the current state of entry.
        let reference = self.sign_reference(entry_id, entry.version);
        Ok(FileSystemTaskValue::File {
            reference,
            name: entry.name,
            last_modified: entry.last_modified_ms,
            size: metadata.len(),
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
        let swap_path = swap_directory.join(format!("swap-{stream_id}.bin"));
        // Step 5.7.3: If options["keepExistingData"]
        // is true:
        // Step 5.7.3.1: Set stream’s [[buffer]] to a copy of entry’s
        // binary data.
        let content = if keep_existing_data {
            match fs::read(self.disk_path(storage_key, &entry.path)) {
                Ok(content) => content,
                Err(error) => {
                    self.file_entry_lock_release(entry_id);
                    return Err(FileSystemError::new("UnknownError", &error.to_string()));
                }
            }
        } else {
            Vec::new()
        };
        if let Err(error) = fs::write(&swap_path, content) {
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
    fn write_chunk(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        stream_id: u64,
        chunk: FileSystemWriteChunk,
    ) -> Result<(), FileSystemError> {
        let state = self.writable_owned(content_process, env, storage_key, stream_id)?;
        let result = match chunk {
            FileSystemWriteChunk::Write { data, position } => {
                // Step 3.2.3.2: Let data be input["data"] if input is a dictionary; otherwise input.
                // Step 3.2.3.3: Let writePosition be stream’s [[seekOffset]].
                // Step 3.2.3.4: If input is a dictionary and input["position"]
                // exists, set writePosition to
                // input["position"].
                let data_bytes = match data {
                    FileSystemWriteData::Bytes(bytes) => bytes,
                    FileSystemWriteData::Text(text) => text.into_bytes(),
                    FileSystemWriteData::Blob(blob) => self.blob_bytes(&blob)?,
                };
                let write_position = position.unwrap_or(state.seek_offset);
                let mut file = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&state.swap_path)
                    .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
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
                // Step 3.2.3.13: Set stream’s [[buffer]] to the concatenation of
                // head, data and tail.
                // Note: Writing at writePosition in place yields the same head,
                // data, and preserved tail without copying the whole buffer.
                file.seek(SeekFrom::Start(write_position))
                    .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
                file.write_all(&data_bytes)
                    .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
                let end = write_position.saturating_add(data_bytes.len() as u64);
                file.set_len(old_size.max(end))
                    .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
                // Step 3.2.3.15: Set stream’s [[seekOffset]] to writePosition + data’s
                // length.
                if let Some(state_mut) = self.writables.get_mut(&stream_id) {
                    state_mut.seek_offset = end;
                }
                // Step 3.2.3.16: Resolve p.
                Ok(())
            }
            FileSystemWriteChunk::Seek { position } => {
                // Step 3.2.4.3: Set stream’s [[seekOffset]] to
                // chunk["position"].
                if let Some(state_mut) = self.writables.get_mut(&stream_id) {
                    state_mut.seek_offset = position;
                }
                // Step 3.2.4.4: Resolve p.
                Ok(())
            }
            FileSystemWriteChunk::Truncate { size } => {
                // Step 3.2.5.2: If chunk["size"] does not exist,
                // reject p with a TypeError and abort these steps.
                // Step 3.2.5.3: Let newSize be chunk["size"].
                let file = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&state.swap_path)
                    .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
                // Step 3.2.5.5: If newSize is larger than oldSize:
                // Step 3.2.5.6: Otherwise, if newSize is smaller than oldSize:
                file.set_len(size)
                    .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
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
        };
        if result.is_err() {
            // Note: The standard only rejects p; a rejected write errors the
            // stream without running closeAlgorithm.  We release the lock here.
            self.drop_writable(stream_id);
        }
        result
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
        let disk_path = self.disk_path(storage_key, &entry.path);
        // Step 4.2.2.3: Set stream’s [[file]]’s
        // binary data to stream’s [[buffer]].
        let result = fs::rename(&state.swap_path, &disk_path)
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()));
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
        // Step 4.2.2.4.1: Release the lock on
        // stream’s [[file]].
        self.drop_writable(stream_id);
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
        let mut file = fs::File::open(self.disk_path(&state.storage_key, &entry.path))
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
        let read_length = usize::try_from(read_end - read_start)
            .map_err(|_| FileSystemError::new("NotReadableError", "the read range is too large"))?;
        file.seek(SeekFrom::Start(read_start))
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        let mut bytes = vec![0u8; read_length];
        file.read_exact(&mut bytes)
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        // Step 11: Let result be bytes’s length.
        // Step 12: If the operations reading from fileContents in the previous steps failed:
        // Step 15: Set this’s file position cursor to readStart + result.
        if let Some(state_mut) = self.accesses.get_mut(&access_id) {
            state_mut.cursor = read_start + bytes.len() as u64;
        }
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
        let disk = self.disk_path(&state.storage_key, &entry.path);
        // Step 2: Let writePosition be options["at"] if
        // options["at"] exists; otherwise
        // this’s file position cursor.
        let write_position = at.unwrap_or(state.cursor);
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
        // Step 13: Set this’s [[file]]’s
        // binary data to the concatenation of
        // head, the contents of buffer and tail.
        // Note: Writing at writePosition in place yields the same head, data,
        // and preserved tail without copying the whole file.
        file.seek(SeekFrom::Start(write_position))
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        file.write_all(data)
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        let end = write_position.saturating_add(data.len() as u64);
        file.set_len(old_size.max(end))
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        if let Some(entry) = self.entries.get_mut(&state.entry) {
            entry.version += 1;
            entry.last_modified_ms = now_ms();
        }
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
        let disk = self.disk_path(&state.storage_key, &entry.path);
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
        // Step 5: If newSize is larger than oldSize:
        // Step 6: Otherwise, if newSize is smaller than oldSize:
        file.set_len(new_size)
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        if let Some(entry) = self.entries.get_mut(&state.entry) {
            entry.version += 1;
            entry.last_modified_ms = now_ms();
        }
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
        let metadata = fs::metadata(self.disk_path(&state.storage_key, &entry.path))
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
        self.access_owned(content_process, env, access_id)?;
        // Step 2: Attempt to transfer all cached modifications of the file’s content to the
        // file system’s underlying storage device.
        Ok(())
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
        if let Some(access) = self.accesses.get_mut(&access_id) {
            if !access.open {
                return Ok(());
            }
            access.open = false;
        }
        // Step 5.1: Release the lock on file.
        self.file_entry_lock_release(state.entry);
        // Step 5.2: Set lockReleased to true.
        Ok(())
    }
}
