//! <https://fs.spec.whatwg.org/#api-filesystemsyncaccesshandle>

use std::cell::Cell;
use std::rc::Rc;

use ipc::SharedBytes;
use ipc_messages::content::EventLoopId;
use ipc_messages::filesystem::{FileSystemRequest, FileSystemSyncReply};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext};
use uuid::Uuid;

use crate::filesystem::realm::{error_value, file_system_realm_info, send_file_system_request};
use crate::js::Types;
use crate::js::platform_objects::{
    log_tla_event_with_environment, tla_trace_enabled, tla_value_token,
};
use crate::webidl::buffer_source::AllowSharedBufferSource;
use crate::webidl::dom_exception::invalid_state_error_value;

/// <https://fs.spec.whatwg.org/#filesystemsyncaccesshandle>
#[gc_struct]
pub(crate) struct FileSystemSyncAccessHandle {
    #[ignore_trace]
    pub(crate) access_id: u64,
    #[ignore_trace]
    pub(crate) closed: Rc<Cell<bool>>,
}

impl FileSystemSyncAccessHandle {
    pub(crate) fn new(access_id: u64) -> Self {
        Self {
            access_id,
            closed: Rc::new(Cell::new(false)),
        }
    }

    fn ensure_open(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<(), Types> {
        if self.closed.get() {
            return Err(invalid_state_error_value(ec));
        }
        Ok(())
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-read-buffer-filesystemreadwriteoptions-options>
    pub(crate) fn read(
        &self,
        buffer: AllowSharedBufferSource,
        at: Option<u64>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<u64, Types> {
        // Step 1: If this’s [[state]] is "closed", throw an "InvalidStateError" DOMException.
        self.ensure_open(ec)?;
        // Step 2: Let bufferSize be buffer’s byte length.
        let buffer_size = buffer.byte_length(ec)? as u64;
        // Step 3: Let fileContents be this’s [[file]]’s binary data.
        // Step 4: Let fileSize be fileContents’s length.
        // Step 5: Let readStart be options["at"] if options["at"] exists; otherwise this’s file position cursor.
        // Step 6: If the underlying file system does not support reading from a file offset of readStart, throw a TypeError.
        // Step 7: If readStart is larger than fileSize:
        // Step 7.1: Set this’s file position cursor to fileSize.
        // Step 7.2: Return 0.
        // Step 8: Let readEnd be readStart + (bufferSize − 1).
        // Step 9: If readEnd is larger than fileSize, set readEnd to fileSize.
        // Step 10: Let bytes be a byte sequence containing the bytes from readStart to readEnd of fileContents.
        // Step 11: Let result be bytes’s length.
        // Step 12: If the operations reading from fileContents in the previous steps failed:
        // Step 12.1: If there were partial reads and the number of bytes that were read into bytes is known, set result to the number of read bytes.
        // Step 12.2: Otherwise set result to 0.
        // Step 13: Let arrayBuffer be buffer’s underlying buffer.
        // Step 14: Write bytes into arrayBuffer.
        // Step 15: Set this’s file position cursor to readStart + result.
        // Step 16: Return result.
        // Note: The bytes live in the network process; we enqueue and pause, as close() does.
        log_tla_event_with_environment(
            ec,
            "FileSystem",
            "FileSystemSyncAccessHandleRead",
            vec![self.access_id.to_string()],
        );
        let reply = self.send_sync(ec, |reply, content_process, env| {
            FileSystemRequest::SyncAccessRead {
                reply,
                content_process,
                env,
                access_id: self.access_id,
                size: buffer_size,
                at,
            }
        })?;
        log_tla_event_with_environment(ec, "FileSystem", "ResumeWorker", Vec::new());
        match reply {
            FileSystemSyncReply::Read(Ok(bytes)) => {
                buffer.write_bytes(0, bytes.as_slice(), ec)?;
                Ok(bytes.len() as u64)
            }
            FileSystemSyncReply::Read(Err(error)) => Err(error_value(&error, ec)),
            _ => Err(ec.new_type_error("unexpected sync access reply")),
        }
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-write-buffer-filesystemreadwriteoptions-options>
    pub(crate) fn write(
        &self,
        buffer: AllowSharedBufferSource,
        at: Option<u64>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<u64, Types> {
        // Step 1: If this’s [[state]] is "closed", throw an "InvalidStateError" DOMException.
        self.ensure_open(ec)?;
        // Step 2: Let writePosition be options["at"] if options["at"] exists; otherwise this’s file position cursor.
        // Step 3: If the underlying file system does not support writing to a file offset of writePosition, throw a TypeError.
        // Step 4: Let fileContents be a copy of this’s [[file]]’s binary data.
        // Step 5: Let oldSize be fileContents’s length.
        // Step 6: Let bufferSize be buffer’s byte length.
        // Step 7: If writePosition is larger than oldSize, append writePosition − oldSize 0x00 (NUL) bytes to the end of fileContents.
        // Step 8: Let head be a byte sequence containing the first writePosition bytes of fileContents.
        // Step 9: Let tail be an empty byte sequence.
        // Step 10: If writePosition + bufferSize is smaller than oldSize:
        // Step 10.1: Set tail to a byte sequence containing the last oldSize − (writePosition + bufferSize) bytes of fileContents.
        // Step 11: Let newSize be head’s length + bufferSize + tail’s length.
        // Step 12: If newSize − oldSize exceeds the available storage quota, throw a QuotaExceededError.
        // Step 13: Set this’s [[file]]’s binary data to the concatenation of head, the contents of buffer and tail.
        // Step 14: If the operations modifying the this’s [[file]]’s binary data in the previous steps failed:
        // Step 14.1: If there were partial writes and the number of bytes that were written from buffer is known:
        // Step 14.1.1: Let bytesWritten be the number of bytes that were written from buffer.
        // Step 14.1.2: Set this’s file position cursor to writePosition + bytesWritten.
        // Step 14.1.3: Return bytesWritten.
        // Step 14.2: Otherwise throw an "InvalidStateError" DOMException.
        // Step 15: Set this’s file position cursor to writePosition + bufferSize.
        // Step 16: Return bufferSize.
        let bytes = buffer.get_a_copy_of_the_buffer_source(ec)?;
        if tla_trace_enabled(ec) {
            log_tla_event_with_environment(
                ec,
                "FileSystem",
                "FileSystemSyncAccessHandleWrite",
                vec![self.access_id.to_string(), tla_value_token(&bytes)],
            );
        }
        let reply = self.send_sync(ec, |reply, content_process, env| {
            FileSystemRequest::SyncAccessWrite {
                reply,
                content_process,
                env,
                access_id: self.access_id,
                data: SharedBytes::from_vec(bytes),
                at,
            }
        })?;
        log_tla_event_with_environment(ec, "FileSystem", "ResumeWorker", Vec::new());
        match reply {
            FileSystemSyncReply::Written(Ok(bytes)) => Ok(bytes),
            FileSystemSyncReply::Written(Err(error)) => Err(error_value(&error, ec)),
            _ => Err(ec.new_type_error("unexpected sync access reply")),
        }
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-truncate>
    pub(crate) fn truncate(
        &self,
        new_size: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: If this’s [[state]] is "closed", throw an "InvalidStateError" DOMException.
        self.ensure_open(ec)?;
        // Step 2: Let fileContents be a copy of this’s [[file]]’s binary data.
        // Step 3: Let oldSize be the length of this’s [[file]]’s binary data.
        // Step 4: If the underlying file system does not support setting a file’s size to newSize, throw a TypeError.
        // Step 5: If newSize is larger than oldSize:
        // Step 5.1: If newSize − oldSize exceeds the available storage quota, throw a QuotaExceededError.
        // Step 5.2: Set this’s [[file]]’s to a byte sequence formed by concatenating fileContents with a byte sequence containing newSize − oldSize 0x00 bytes.
        // Step 5.3: If the operations modifying the this’s [[file]]’s binary data in the previous steps failed, throw an "InvalidStateError" DOMException.
        // Step 6: Otherwise, if newSize is smaller than oldSize:
        // Step 6.1: Set this’s [[file]]’s to a byte sequence containing the first newSize bytes in fileContents.
        // Step 6.2: If the operations modifying the this’s [[file]]’s binary data in the previous steps failed, throw an "InvalidStateError" DOMException.
        // Step 7: If this’s file position cursor is greater than newSize, then set file position cursor to newSize.
        // Note: Steps 2 to 7 run in the network process
        // (net/src/filesystem/manager.rs::sync_truncate).
        let reply = self.send_sync(ec, |reply, content_process, env| {
            FileSystemRequest::SyncAccessTruncate {
                reply,
                content_process,
                env,
                access_id: self.access_id,
                new_size,
            }
        })?;
        match reply {
            FileSystemSyncReply::Truncated(Ok(())) => Ok(()),
            FileSystemSyncReply::Truncated(Err(error)) => Err(error_value(&error, ec)),
            _ => Err(ec.new_type_error("unexpected sync access reply")),
        }
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-getsize>
    pub(crate) fn get_size(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<u64, Types> {
        // Step 1: If this’s [[state]] is "closed", throw an "InvalidStateError" DOMException.
        self.ensure_open(ec)?;
        // Step 2: Return this’s [[file]]’s binary data’s length.
        let reply = self.send_sync(ec, |reply, content_process, env| {
            FileSystemRequest::SyncAccessGetSize {
                reply,
                content_process,
                env,
                access_id: self.access_id,
            }
        })?;
        match reply {
            FileSystemSyncReply::Size(Ok(size)) => Ok(size),
            FileSystemSyncReply::Size(Err(error)) => Err(error_value(&error, ec)),
            _ => Err(ec.new_type_error("unexpected sync access reply")),
        }
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-flush>
    pub(crate) fn flush(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<(), Types> {
        // Step 1: If this’s [[state]] is "closed", throw an "InvalidStateError" DOMException.
        self.ensure_open(ec)?;
        // Step 2: Attempt to transfer all cached modifications of the file’s content to the file system’s underlying storage device.
        let reply = self.send_sync(ec, |reply, content_process, env| {
            FileSystemRequest::SyncAccessFlush {
                reply,
                content_process,
                env,
                access_id: self.access_id,
            }
        })?;
        match reply {
            FileSystemSyncReply::Flushed(Ok(())) => Ok(()),
            FileSystemSyncReply::Flushed(Err(error)) => Err(error_value(&error, ec)),
            _ => Err(ec.new_type_error("unexpected sync access reply")),
        }
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-close>
    pub(crate) fn close(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<(), Types> {
        // Step 1: If this’s [[state]] is "closed", return.
        if self.closed.get() {
            return Ok(());
        }
        // Step 2: Set this’s [[state]] to "closed".
        self.closed.set(true);
        // Step 3: Set lockReleased to false.
        // Step 4: Let file be this’s [[file]].
        // Step 5: Enqueue the following steps to the file system queue:
        // Step 5.1: Release the lock on file.
        // Step 5.2: Set lockReleased to true.
        // Step 6: Pause until lockReleased is true.
        log_tla_event_with_environment(
            ec,
            "FileSystem",
            "FileSystemSyncAccessHandleClose",
            vec![self.access_id.to_string()],
        );
        let reply = self.send_sync(ec, |reply, content_process, env| {
            FileSystemRequest::SyncAccessClose {
                reply,
                content_process,
                env,
                access_id: self.access_id,
            }
        })?;
        log_tla_event_with_environment(ec, "FileSystem", "ResumeWorker", Vec::new());
        match reply {
            FileSystemSyncReply::Closed(Ok(())) => Ok(()),
            FileSystemSyncReply::Closed(Err(error)) => Err(error_value(&error, ec)),
            _ => Err(ec.new_type_error("unexpected sync access reply")),
        }
    }

    // Note: The synchronous IPC reply channel is used only for methods the
    // specification defines as synchronous (the sync access handle operations
    // and FileReaderSync's read methods), whose dedicated worker thread pauses
    // until the reply arrives. Synchronous IPC is disallowed everywhere else.
    fn send_sync(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
        build: impl FnOnce(ipc::IpcSender<FileSystemSyncReply>, Uuid, EventLoopId) -> FileSystemRequest,
    ) -> Completion<FileSystemSyncReply, Types> {
        let info = match file_system_realm_info(ec)? {
            Ok(info) => info,
            Err(error) => return Err(error_value(&error, ec)),
        };
        let (reply_sender, reply_receiver) = ipc::channel::<FileSystemSyncReply>()
            .map_err(|error| ec.new_type_error(&format!("sync reply channel: {error}")))?;
        let request = build(reply_sender, info.content_process, info.env);
        send_file_system_request(ec, request)?;
        let incoming = reply_receiver
            .recv()
            .map_err(|error| ec.new_type_error(&format!("sync reply failed: {error}")))?;
        Ok(incoming.payload)
    }
}
