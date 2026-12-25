//! The parallel state of the File System Standard in the network process.
//!
//! <https://fs.spec.whatwg.org/>

use std::collections::{HashMap, HashSet};
use std::fs;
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
        }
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

    fn signing_bytes(&self, locator: &Locator) -> Vec<u8> {
        let payload = postcard::to_allocvec(locator).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(self.signing_key);
        hasher.update(&payload);
        hasher.update(self.signing_key);
        hasher.finalize().to_vec()
    }

    fn sign_locator(&self, locator: Locator) -> SignedLocator {
        let signature = self.signing_bytes(&locator);
        SignedLocator { locator, signature }
    }

    fn verify_locator(&self, signed: &SignedLocator) -> bool {
        self.signing_bytes(&signed.locator) == signed.signature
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
        signed.signature == reference.signature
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

    fn take_lock(&mut self, entry_id: u64, exclusive: bool) -> bool {
        let Some(entry) = self.entries.get_mut(&entry_id) else {
            return false;
        };
        if exclusive {
            if entry.lock == LOCK_OPEN {
                entry.lock = LOCK_EXCLUSIVE;
                return true;
            }
            return false;
        }
        if entry.lock == LOCK_OPEN {
            entry.lock = LOCK_SHARED;
            entry.shared_count = 1;
            return true;
        }
        if entry.lock == LOCK_SHARED {
            entry.shared_count += 1;
            return true;
        }
        false
    }

    fn release_lock(&mut self, entry_id: u64) {
        let Some(entry) = self.entries.get_mut(&entry_id) else {
            return;
        };
        if entry.lock == LOCK_SHARED {
            entry.shared_count = entry.shared_count.saturating_sub(1);
            if entry.shared_count == 0 {
                entry.lock = LOCK_OPEN;
            }
        } else {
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
                self.release_lock(entry);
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
            let _ = fs::remove_file(swap_path);
            self.release_lock(entry);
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
        let data = fs::read(path)
            .map_err(|error| FileSystemError::new("NotReadableError", &error.to_string()))?;
        let start = offset.min(data.len() as u64) as usize;
        let end = (offset.saturating_add(length)).min(data.len() as u64) as usize;
        Ok(data[start..end].to_vec())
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
                env: _,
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
                let root = self.root_string(&storage_key);
                match self.ensure_storage_key(&storage_key) {
                    Ok(_) => {
                        let locator = self.sign_locator(Locator {
                            kind: FileSystemHandleKind::Directory,
                            root,
                            path: vec![String::new()],
                        });
                        self.settle(&reply, call, Ok(FileSystemTaskValue::Handle(locator)));
                    }
                    Err(error) => self.settle(&reply, call, Err(error)),
                }
            }
            FileSystemRequest::GetFileHandle {
                reply,
                call,
                content_process,
                env: _,
                storage_key,
                locator,
                name,
                create,
            } => {
                let result = self.get_handle(
                    content_process,
                    &storage_key,
                    &locator,
                    &name,
                    create,
                    FileSystemHandleKind::File,
                );
                self.settle(&reply, call, result.map(FileSystemTaskValue::Handle));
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
                let result = self.get_handle(
                    content_process,
                    &storage_key,
                    &locator,
                    &name,
                    create,
                    FileSystemHandleKind::Directory,
                );
                self.settle(&reply, call, result.map(FileSystemTaskValue::Handle));
            }
            FileSystemRequest::RemoveEntry {
                reply,
                call,
                content_process,
                env: _,
                storage_key,
                locator,
                name,
                recursive,
            } => {
                let result =
                    self.remove_entry(content_process, &storage_key, &locator, &name, recursive);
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
                env: _,
                storage_key,
                locator,
            } => {
                let result = self.get_file(content_process, &storage_key, &locator);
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
                let result = self.close_writable(content_process, env, &storage_key, stream_id);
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
                if let Some(state) = self.writables.get(&stream_id)
                    && state.open
                    && state.content_process == content_process
                    && state.env == env
                {
                    self.drop_writable(stream_id);
                }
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
                env: _,
                storage_key,
                stream_id,
                blob,
            } => {
                if !self.storage_key_is_authorized(content_process, &storage_key) {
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
                if let Err(error) = self.ensure_storage_key(&storage_key) {
                    let task = FileSystemTask::StreamChunk {
                        stream_id,
                        result: Err(error),
                        done: true,
                    };
                    self.send_task(&reply, task);
                    return;
                }
                let result = self.blob_bytes(&blob);
                let reply = reply.clone();
                std::thread::spawn(move || {
                    const CHUNK: usize = 65536;
                    match result {
                        Err(error) => {
                            let task = FileSystemTask::StreamChunk {
                                stream_id,
                                result: Err(error),
                                done: true,
                            };
                            let _ = reply.content_command_sender.send(Command::FileSystemTask {
                                document_id: reply.document_id,
                                task,
                            });
                        }
                        Ok(bytes) => {
                            if bytes.is_empty() {
                                let task = FileSystemTask::StreamChunk {
                                    stream_id,
                                    result: Ok(Vec::new()),
                                    done: true,
                                };
                                let _ =
                                    reply.content_command_sender.send(Command::FileSystemTask {
                                        document_id: reply.document_id,
                                        task,
                                    });
                                return;
                            }
                            let mut offset = 0;
                            while offset < bytes.len() {
                                let end = (offset + CHUNK).min(bytes.len());
                                let done = end == bytes.len();
                                let task = FileSystemTask::StreamChunk {
                                    stream_id,
                                    result: Ok(bytes[offset..end].to_vec()),
                                    done,
                                };
                                if reply
                                    .content_command_sender
                                    .send(Command::FileSystemTask {
                                        document_id: reply.document_id,
                                        task,
                                    })
                                    .is_err()
                                {
                                    return;
                                }
                                offset = end;
                            }
                        }
                    }
                });
            }
            FileSystemRequest::ReleaseEnvironment {
                content_process,
                env,
            } => self.release_environment(content_process, env),
        }
    }

    fn get_handle(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        locator: &SignedLocator,
        name: &str,
        create: bool,
        kind: FileSystemHandleKind,
    ) -> Result<SignedLocator, FileSystemError> {
        if !valid_file_name(name) {
            return Err(FileSystemError::new(
                "TypeError",
                "the name is not a valid file name",
            ));
        }
        let parent = self.read_locator_checked(content_process, storage_key, locator)?;
        let parent_entry =
            self.entries.get(&parent).cloned().ok_or_else(|| {
                FileSystemError::new("NotFoundError", "the directory does not exist")
            })?;
        if parent_entry.kind != FileSystemHandleKind::Directory {
            return Err(FileSystemError::new("TypeMismatchError", "not a directory"));
        }
        if let Some(child) = self.child_named(parent, name) {
            let child_entry = self.entries.get(&child).cloned();
            if let Some(child_entry) = child_entry {
                if child_entry.kind != kind {
                    return Err(FileSystemError::new(
                        "TypeMismatchError",
                        "the entry has a different type",
                    ));
                }
                let mut path = parent_entry.path.clone();
                path.push(name.to_owned());
                return Ok(self.sign_locator(Locator {
                    kind,
                    root: self.root_string(storage_key),
                    path,
                }));
            }
        }
        if !create {
            return Err(FileSystemError::new(
                "NotFoundError",
                "the entry does not exist",
            ));
        }
        self.create_entry(storage_key, parent, name.to_owned(), kind)?;
        let mut path = parent_entry.path;
        path.push(name.to_owned());
        Ok(self.sign_locator(Locator {
            kind,
            root: self.root_string(storage_key),
            path,
        }))
    }

    fn remove_entry(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        locator: &SignedLocator,
        name: &str,
        recursive: bool,
    ) -> Result<(), FileSystemError> {
        if !valid_file_name(name) {
            return Err(FileSystemError::new(
                "TypeError",
                "the name is not a valid file name",
            ));
        }
        let parent = self.read_locator_checked(content_process, storage_key, locator)?;
        let parent_entry =
            self.entries.get(&parent).cloned().ok_or_else(|| {
                FileSystemError::new("NotFoundError", "the directory does not exist")
            })?;
        if parent_entry.kind != FileSystemHandleKind::Directory {
            return Err(FileSystemError::new("TypeMismatchError", "not a directory"));
        }
        let Some(child) = self.child_named(parent, name) else {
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
        if child_entry.kind == FileSystemHandleKind::Directory
            && !self.children_of(child).is_empty()
            && !recursive
        {
            return Err(FileSystemError::new(
                "InvalidModificationError",
                "the directory is not empty",
            ));
        }
        self.remove_entry_tree(child)
    }

    fn resolve_entry(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        root: &SignedLocator,
        child: &SignedLocator,
    ) -> Result<Option<Vec<String>>, FileSystemError> {
        let _ = self.read_locator_checked(content_process, storage_key, root)?;
        if !child.locator.path.is_empty() {
            let _ = self.locate_path(storage_key, &child.locator.path);
        }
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

    fn same_entry(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        first: &SignedLocator,
        second: &SignedLocator,
    ) -> Result<bool, FileSystemError> {
        let _ = self.read_locator_checked(content_process, storage_key, first)?;
        if !self.verify_locator(second) {
            return Err(FileSystemError::new(
                "SecurityError",
                "the locator signature is not valid",
            ));
        }
        Ok(first.locator.kind == second.locator.kind
            && first.locator.root == second.locator.root
            && first.locator.path == second.locator.path)
    }

    fn iterate_entry(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        locator: &SignedLocator,
        past_results: &[String],
    ) -> Result<FileSystemTaskValue, FileSystemError> {
        let directory = self.read_locator_checked(content_process, storage_key, locator)?;
        let directory_entry =
            self.entries.get(&directory).cloned().ok_or_else(|| {
                FileSystemError::new("NotFoundError", "the directory does not exist")
            })?;
        if directory_entry.kind != FileSystemHandleKind::Directory {
            return Err(FileSystemError::new("TypeMismatchError", "not a directory"));
        }
        for child in self.children_of(directory) {
            let Some(child_entry) = self.entries.get(&child).cloned() else {
                continue;
            };
            if past_results.contains(&child_entry.name) {
                continue;
            }
            let mut path = directory_entry.path.clone();
            path.push(child_entry.name.clone());
            let child_locator = self.sign_locator(Locator {
                kind: child_entry.kind,
                root: self.root_string(storage_key),
                path,
            });
            return Ok(FileSystemTaskValue::IterationEntry {
                name: child_entry.name,
                locator: child_locator,
            });
        }
        Ok(FileSystemTaskValue::Undefined)
    }

    fn get_file(
        &mut self,
        content_process: Uuid,
        storage_key: &str,
        locator: &SignedLocator,
    ) -> Result<FileSystemTaskValue, FileSystemError> {
        let entry_id = self.read_locator_checked(content_process, storage_key, locator)?;
        let entry = self
            .entries
            .get(&entry_id)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotFoundError", "the file does not exist"))?;
        if entry.kind != FileSystemHandleKind::File {
            return Err(FileSystemError::new("TypeMismatchError", "not a file"));
        }
        let disk = self.disk_path(storage_key, &entry.path);
        let metadata = fs::metadata(&disk)
            .map_err(|error| FileSystemError::new("NotFoundError", &error.to_string()))?;
        let media_type = mime_guess::from_path(&entry.name)
            .first_or_octet_stream()
            .essence_str()
            .to_owned();
        let reference = self.sign_reference(entry_id, entry.version);
        Ok(FileSystemTaskValue::File {
            reference,
            name: entry.name,
            last_modified: entry.last_modified_ms,
            size: metadata.len(),
            media_type,
        })
    }

    fn create_writable(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        locator: &SignedLocator,
        keep_existing_data: bool,
    ) -> Result<u64, FileSystemError> {
        let entry_id = self.read_locator_checked(content_process, storage_key, locator)?;
        let entry = self
            .entries
            .get(&entry_id)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotFoundError", "the file does not exist"))?;
        if entry.kind != FileSystemHandleKind::File {
            return Err(FileSystemError::new("TypeMismatchError", "not a file"));
        }
        if !self.take_lock(entry_id, false) {
            return Err(FileSystemError::new(
                "NoModificationAllowedError",
                "the file is locked",
            ));
        }
        let stream_id = self.next_stream_id;
        self.next_stream_id += 1;
        let swap_directory = self.root.join("filesystem").join("swap");
        if let Err(error) = fs::create_dir_all(&swap_directory) {
            self.release_lock(entry_id);
            return Err(FileSystemError::new("UnknownError", &error.to_string()));
        }
        let swap_path = swap_directory.join(format!("swap-{stream_id}.bin"));
        let content = if keep_existing_data {
            fs::read(self.disk_path(storage_key, &entry.path)).unwrap_or_default()
        } else {
            Vec::new()
        };
        if let Err(error) = fs::write(&swap_path, content) {
            self.release_lock(entry_id);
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

    fn write_chunk(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        stream_id: u64,
        chunk: FileSystemWriteChunk,
    ) -> Result<(), FileSystemError> {
        let state = self.writable_owned(content_process, env, storage_key, stream_id)?;
        let result = self.apply_write_chunk(stream_id, &state, chunk);
        if result.is_err() {
            // Note: The standard only rejects p; a rejected write errors the
            // stream without running closeAlgorithm.  We release the lock here.
            self.drop_writable(stream_id);
        }
        result
    }

    fn apply_write_chunk(
        &mut self,
        stream_id: u64,
        state: &WritableState,
        chunk: FileSystemWriteChunk,
    ) -> Result<(), FileSystemError> {
        match chunk {
            FileSystemWriteChunk::Write { data, position } => {
                let data_bytes = match data {
                    FileSystemWriteData::Bytes(bytes) => bytes,
                    FileSystemWriteData::Text(text) => text.into_bytes(),
                    FileSystemWriteData::Blob(blob) => self.blob_bytes(&blob)?,
                };
                let write_position = position.unwrap_or(state.seek_offset);
                let old = fs::read(&state.swap_path).unwrap_or_default();
                let old_size = old.len() as u64;
                let mut new_buffer = Vec::new();
                let head_len = write_position.min(old_size) as usize;
                new_buffer.extend_from_slice(&old[..head_len]);
                if write_position > old_size {
                    new_buffer.resize(write_position as usize, 0);
                }
                new_buffer.extend_from_slice(&data_bytes);
                let end = write_position + data_bytes.len() as u64;
                if end < old_size {
                    new_buffer.extend_from_slice(&old[end as usize..]);
                }
                fs::write(&state.swap_path, &new_buffer)
                    .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
                if let Some(state_mut) = self.writables.get_mut(&stream_id) {
                    state_mut.seek_offset = end;
                }
            }
            FileSystemWriteChunk::Seek { position } => {
                if let Some(state_mut) = self.writables.get_mut(&stream_id) {
                    state_mut.seek_offset = position;
                }
            }
            FileSystemWriteChunk::Truncate { size } => {
                let mut old = fs::read(&state.swap_path).unwrap_or_default();
                let old_size = old.len() as u64;
                if size > old_size {
                    old.resize(size as usize, 0);
                } else if size < old_size {
                    old.truncate(size as usize);
                }
                fs::write(&state.swap_path, &old)
                    .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
                if let Some(state_mut) = self.writables.get_mut(&stream_id)
                    && state_mut.seek_offset > size
                {
                    state_mut.seek_offset = size;
                }
            }
        }
        Ok(())
    }

    fn close_writable(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        stream_id: u64,
    ) -> Result<(), FileSystemError> {
        let state = self.writable_owned(content_process, env, storage_key, stream_id)?;
        let data = fs::read(&state.swap_path).unwrap_or_default();
        let entry = self
            .entries
            .get(&state.entry)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotReadableError", "the file is gone"))?;
        assert!(
            entry.lock != LOCK_OPEN,
            "ContentsChangeUnderALock: close writes entry {} without a lock",
            state.entry
        );
        let old_version = entry.version;
        let result = fs::write(self.disk_path(storage_key, &entry.path), &data)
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
        self.drop_writable(stream_id);
        result
    }

    fn create_sync_access_handle(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: &str,
        locator: &SignedLocator,
    ) -> Result<u64, FileSystemError> {
        let entry_id = self.read_locator_checked(content_process, storage_key, locator)?;
        let entry = self
            .entries
            .get(&entry_id)
            .cloned()
            .ok_or_else(|| FileSystemError::new("NotFoundError", "the file does not exist"))?;
        if entry.kind != FileSystemHandleKind::File {
            return Err(FileSystemError::new("TypeMismatchError", "not a file"));
        }
        if !self.take_lock(entry_id, true) {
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
        let contents =
            fs::read(self.disk_path(&state.storage_key, &entry.path)).unwrap_or_default();
        let file_size = contents.len() as u64;
        let read_start = at.unwrap_or(state.cursor);
        if read_start > file_size {
            if let Some(state_mut) = self.accesses.get_mut(&access_id) {
                state_mut.cursor = file_size;
            }
            return Ok(Vec::new());
        }
        let read_end = (read_start + size).min(file_size);
        let bytes = contents[read_start as usize..read_end as usize].to_vec();
        if let Some(state_mut) = self.accesses.get_mut(&access_id) {
            state_mut.cursor = read_start + bytes.len() as u64;
        }
        Ok(bytes)
    }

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
        let old = fs::read(&disk).unwrap_or_default();
        let write_position = at.unwrap_or(state.cursor);
        let old_size = old.len() as u64;
        let mut new_contents = Vec::new();
        let head_len = write_position.min(old_size) as usize;
        new_contents.extend_from_slice(&old[..head_len]);
        if write_position > old_size {
            new_contents.resize(write_position as usize, 0);
        }
        new_contents.extend_from_slice(data);
        let end = write_position + data.len() as u64;
        if end < old_size {
            new_contents.extend_from_slice(&old[end as usize..]);
        }
        fs::write(&disk, &new_contents)
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        if let Some(entry) = self.entries.get_mut(&state.entry) {
            entry.version += 1;
            entry.last_modified_ms = now_ms();
        }
        if let Some(state_mut) = self.accesses.get_mut(&access_id) {
            state_mut.cursor = end;
        }
        Ok(data.len() as u64)
    }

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
        let mut contents = fs::read(&disk).unwrap_or_default();
        contents.resize(new_size as usize, 0);
        fs::write(&disk, &contents)
            .map_err(|error| FileSystemError::new("UnknownError", &error.to_string()))?;
        if let Some(entry) = self.entries.get_mut(&state.entry) {
            entry.version += 1;
            entry.last_modified_ms = now_ms();
        }
        if let Some(state_mut) = self.accesses.get_mut(&access_id)
            && state_mut.cursor > new_size
        {
            state_mut.cursor = new_size;
        }
        Ok(())
    }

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
        Ok(metadata.len())
    }

    fn sync_flush(
        &mut self,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
    ) -> Result<(), FileSystemError> {
        let _ = self.access_owned(content_process, env, access_id)?;
        Ok(())
    }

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
        self.release_lock(state.entry);
        Ok(())
    }
}
