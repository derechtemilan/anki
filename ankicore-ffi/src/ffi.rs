// Copyright: Anki Software, LLC and contributors
// License: GNU AGPL, version 3 or later; http://www.gnu.org/licenses/agpl.html

use std::ffi::CStr;
use std::mem::ManuallyDrop;
use std::os::raw::c_char;
use std::panic::catch_unwind;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::ptr;
use std::slice;

use anki::backend::init_backend;
use anki::backend::Backend;
use anki::log::set_global_logger;

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Backend>();
};

/// Opaque handle wrapping Anki's thread-safe `Backend`.
pub struct AnkiCoreBackend {
    inner: Backend,
}

/// Owned byte buffer returned across the C ABI.
///
/// Always free non-empty buffers with `ankicore_buffer_free`.
#[repr(C)]
pub struct AnkiCoreBuffer {
    pub ptr: *mut u8,
    pub len: usize,
    pub cap: usize,
}

impl AnkiCoreBuffer {
    pub fn empty() -> Self {
        Self {
            ptr: ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }

    pub fn from_vec(vec: Vec<u8>) -> Self {
        if vec.capacity() == 0 {
            return Self::empty();
        }
        let mut vec = ManuallyDrop::new(vec);
        Self {
            ptr: vec.as_mut_ptr(),
            len: vec.len(),
            cap: vec.capacity(),
        }
    }

    pub fn from_string(s: String) -> Self {
        Self::from_vec(s.into_bytes())
    }
}

/// Status code for FFI calls.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnkiCoreStatus {
    Ok = 0,
    BackendError = 1,
    InvalidArgument = 2,
    InternalError = 3,
    Panic = 4,
}

/// Combined status and payload returned by FFI calls.
///
/// Always free `result.data` with `ankicore_buffer_free`.
#[repr(C)]
pub struct AnkiCoreResult {
    pub status: AnkiCoreStatus,
    pub data: AnkiCoreBuffer,
}

impl AnkiCoreResult {
    fn ok(bytes: Vec<u8>) -> Self {
        Self {
            status: AnkiCoreStatus::Ok,
            data: AnkiCoreBuffer::from_vec(bytes),
        }
    }

    fn backend_error(err_proto: Vec<u8>) -> Self {
        Self {
            status: AnkiCoreStatus::BackendError,
            data: AnkiCoreBuffer::from_vec(err_proto),
        }
    }

    fn invalid_argument(msg: impl Into<String>) -> Self {
        Self {
            status: AnkiCoreStatus::InvalidArgument,
            data: AnkiCoreBuffer::from_string(msg.into()),
        }
    }

    fn internal_error(msg: impl Into<String>) -> Self {
        Self {
            status: AnkiCoreStatus::InternalError,
            data: AnkiCoreBuffer::from_string(msg.into()),
        }
    }

    fn panic(msg: String) -> Self {
        Self {
            status: AnkiCoreStatus::Panic,
            data: AnkiCoreBuffer::from_string(msg),
        }
    }
}

fn extract_panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "rust panic without string message".to_string()
    }
}

fn catch_ffi_result(f: impl FnOnce() -> AnkiCoreResult) -> AnkiCoreResult {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(res) => res,
        Err(payload) => AnkiCoreResult::panic(extract_panic_message(payload.as_ref())),
    }
}

unsafe fn bytes_from_raw<'a>(ptr: *const u8, len: usize) -> Result<&'a [u8], &'static str> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return Err("input pointer is null with non-zero length");
    }
    // SAFETY: Caller guarantees `ptr` is valid for `len` bytes for the duration of the FFI call.
    Ok(unsafe { slice::from_raw_parts(ptr, len) })
}

unsafe fn cstr_to_str<'a>(ptr: *const c_char, name: &str) -> Result<&'a str, String> {
    if ptr.is_null() {
        return Err(format!("{name} pointer is null"));
    }
    // SAFETY: Caller guarantees `ptr` points to a NUL-terminated C string.
    let cstr = unsafe { CStr::from_ptr(ptr) };
    cstr.to_str()
        .map_err(|e| format!("{name} is not valid UTF-8: {e}"))
}

/// Free a buffer previously returned by `ankicore_*`. Safe to call on empty buffers.
///
/// # Safety
/// `buf` must be empty (`ptr == NULL` or `cap == 0`) or a valid buffer previously returned by an
/// `ankicore_*` function that has not yet been freed.
#[no_mangle]
pub unsafe extern "C" fn ankicore_buffer_free(buf: AnkiCoreBuffer) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !buf.ptr.is_null() && buf.cap > 0 {
            // SAFETY: `buf` was originally allocated via `AnkiCoreBuffer::from_vec` with `cap > 0`.
            let vec = unsafe { Vec::from_raw_parts(buf.ptr, buf.len, buf.cap) };
            drop(vec);
        }
    }));
}

/// Returns Anki's semantic version string as UTF-8 bytes.
/// Caller must free the returned buffer with `ankicore_buffer_free`.
#[no_mangle]
pub extern "C" fn ankicore_version() -> AnkiCoreBuffer {
    match catch_unwind(AssertUnwindSafe(|| {
        AnkiCoreBuffer::from_string(anki::version::version().to_string())
    })) {
        Ok(buf) => buf,
        Err(_) => AnkiCoreBuffer::empty(),
    }
}

/// Returns Anki's build hash as UTF-8 bytes.
/// Caller must free the returned buffer with `ankicore_buffer_free`.
#[no_mangle]
pub extern "C" fn ankicore_buildhash() -> AnkiCoreBuffer {
    match catch_unwind(AssertUnwindSafe(|| {
        let hash = anki::version::buildhash();
        let value = if hash.is_empty() { "dev" } else { hash };
        AnkiCoreBuffer::from_string(value.to_string())
    })) {
        Ok(buf) => buf,
        Err(_) => AnkiCoreBuffer::empty(),
    }
}

/// Initialize Anki's global tracing logger, optionally writing to a file path.
/// Pass NULL or an empty string to log only to stdout/stderr.
///
/// # Safety
/// If `path_utf8` is non-null, it must be a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn ankicore_init_logging(path_utf8: *const c_char) -> AnkiCoreResult {
    catch_ffi_result(|| {
        let opt_path = if path_utf8.is_null() {
            None
        } else {
            // SAFETY: Non-null `path_utf8` contract checked by caller.
            match unsafe { cstr_to_str(path_utf8, "path_utf8") } {
                Ok("") => None,
                Ok(s) => Some(s),
                Err(msg) => return AnkiCoreResult::invalid_argument(msg),
            }
        };

        match set_global_logger(opt_path) {
            Ok(()) => AnkiCoreResult::ok(Vec::new()),
            Err(err) => AnkiCoreResult::internal_error(err.to_string()),
        }
    })
}

/// Create a new `AnkiCoreBackend` from a protobuf-encoded `anki.backend.BackendInit`.
///
/// Returns NULL on failure. If `out_err` is non-null, details are written into `*out_err`,
/// and the caller must free `out_err->data` with `ankicore_buffer_free`.
///
/// # Safety
/// - If `init_len > 0`, `init_ptr` must be valid for `init_len` bytes.
/// - If `out_err` is non-null, it must be valid and properly aligned for writes.
#[no_mangle]
pub unsafe extern "C" fn ankicore_backend_new(
    init_ptr: *const u8,
    init_len: usize,
    out_err: *mut AnkiCoreResult,
) -> *mut AnkiCoreBackend {
    let write_out = |res: AnkiCoreResult| {
        if !out_err.is_null() {
            // SAFETY: Caller guarantees `out_err` is valid for writes when non-null.
            unsafe {
                out_err.write(res);
            }
        } else {
            // Avoid leaking buffer if caller did not supply `out_err`.
            unsafe { ankicore_buffer_free(res.data) };
        }
    };

    let init_res = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller guarantees `init_ptr` is valid for `init_len` bytes.
        let init_bytes = match unsafe { bytes_from_raw(init_ptr, init_len) } {
            Ok(bytes) => bytes,
            Err(msg) => return Err(AnkiCoreResult::invalid_argument(msg)),
        };

        match init_backend(init_bytes) {
            Ok(inner) => Ok(Box::into_raw(Box::new(AnkiCoreBackend { inner }))),
            Err(msg) => Err(AnkiCoreResult::internal_error(msg)),
        }
    }));

    match init_res {
        Ok(Ok(handle)) => {
            write_out(AnkiCoreResult::ok(Vec::new()));
            handle
        }
        Ok(Err(err_res)) => {
            write_out(err_res);
            ptr::null_mut()
        }
        Err(payload) => {
            write_out(AnkiCoreResult::panic(extract_panic_message(
                payload.as_ref(),
            )));
            ptr::null_mut()
        }
    }
}

/// Destroy an `AnkiCoreBackend` handle created by `ankicore_backend_new`.
/// Safe to pass NULL.
///
/// # Safety
/// `backend` must be NULL or a pointer previously returned by `ankicore_backend_new` that has not
/// yet been freed and is no longer used concurrently.
#[no_mangle]
pub unsafe extern "C" fn ankicore_backend_free(backend: *mut AnkiCoreBackend) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !backend.is_null() {
            // SAFETY: Caller transfers exclusive ownership of a valid `AnkiCoreBackend`.
            drop(unsafe { Box::from_raw(backend) });
        }
    }));
}

/// Invoke a protobuf RPC method on `AnkiCoreBackend`.
///
/// Safe to invoke concurrently across threads (`Backend` internally synchronizes access).
/// Always free `result.data` with `ankicore_buffer_free`.
///
/// # Safety
/// - `backend` must be a valid pointer returned by `ankicore_backend_new`.
/// - If `input_len > 0`, `input_ptr` must be valid for `input_len` bytes for this call.
#[no_mangle]
pub unsafe extern "C" fn ankicore_backend_run_command(
    backend: *const AnkiCoreBackend,
    service: u32,
    method: u32,
    input_ptr: *const u8,
    input_len: usize,
) -> AnkiCoreResult {
    catch_ffi_result(|| {
        if backend.is_null() {
            return AnkiCoreResult::invalid_argument("backend handle is null");
        }
        // SAFETY: Caller guarantees `backend` is valid and alive for the duration of this call.
        let backend_ref = unsafe { &*backend };
        // SAFETY: Caller guarantees `input_ptr` is valid for `input_len` bytes.
        let input = match unsafe { bytes_from_raw(input_ptr, input_len) } {
            Ok(bytes) => bytes,
            Err(msg) => return AnkiCoreResult::invalid_argument(msg),
        };

        match backend_ref.inner.run_service_method(service, method, input) {
            Ok(out_bytes) => AnkiCoreResult::ok(out_bytes),
            Err(err_proto) => AnkiCoreResult::backend_error(err_proto),
        }
    })
}

/// Read-only inspection of an `.apkg` archive before importing it into the user's collection.
///
/// On `ANKICORE_STATUS_OK`, `result.data` contains a UTF-8 JSON-encoded `ApkgInspection`.
/// Always free `result.data` with `ankicore_buffer_free`.
///
/// # Safety
/// `path_utf8` must be a non-null, NUL-terminated UTF-8 C string.
#[no_mangle]
pub unsafe extern "C" fn ankicore_inspect_apkg(path_utf8: *const c_char) -> AnkiCoreResult {
    catch_ffi_result(|| {
        // SAFETY: Caller guarantees `path_utf8` is a valid NUL-terminated C string.
        let path_str = match unsafe { cstr_to_str(path_utf8, "path_utf8") } {
            Ok(s) => s,
            Err(msg) => return AnkiCoreResult::invalid_argument(msg),
        };
        if path_str.is_empty() {
            return AnkiCoreResult::invalid_argument("path_utf8 must not be empty");
        }

        match crate::apkg_inspect::inspect_apkg(Path::new(path_str)) {
            Ok(inspection) => match serde_json::to_vec(&inspection) {
                Ok(json) => AnkiCoreResult::ok(json),
                Err(err) => AnkiCoreResult::internal_error(format!(
                    "failed to serialize apkg inspection: {err}"
                )),
            },
            Err(err) => AnkiCoreResult::internal_error(format!("{err:#}")),
        }
    })
}
