// Copyright: Anki Software, LLC and contributors
// License: GNU AGPL, version 3 or later; http://www.gnu.org/licenses/agpl.html

#ifndef ANKICORE_FFI_H
#define ANKICORE_FFI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/** Opaque handle wrapping Anki's thread-safe `anki::backend::Backend`. */
typedef struct AnkiCoreBackend AnkiCoreBackend;

/**
 * Owned byte buffer returned across the C ABI.
 *
 * Non-empty buffers must always be freed once with `ankicore_buffer_free`.
 */
typedef struct AnkiCoreBuffer {
    uint8_t *ptr;
    size_t len;
    size_t cap;
} AnkiCoreBuffer;

/** Status codes returned by `ankicore_*` FFI calls. */
typedef enum AnkiCoreStatus {
    ANKICORE_STATUS_OK = 0,
    /** `data` contains a protobuf-encoded `anki.backend.BackendError`. */
    ANKICORE_STATUS_BACKEND_ERROR = 1,
    /** `data` contains a UTF-8 error string describing an invalid FFI argument. */
    ANKICORE_STATUS_INVALID_ARGUMENT = 2,
    /** `data` contains a UTF-8 internal error string. */
    ANKICORE_STATUS_INTERNAL_ERROR = 3,
    /** `data` contains a UTF-8 panic payload string. */
    ANKICORE_STATUS_PANIC = 4,
} AnkiCoreStatus;

/** Combined status and payload returned by FFI operations. */
typedef struct AnkiCoreResult {
    AnkiCoreStatus status;
    AnkiCoreBuffer data;
} AnkiCoreResult;

/**
 * Free a buffer previously returned by `ankicore_*`.
 *
 * Safe to call on zero-initialized or empty buffers (`ptr == NULL` or `cap == 0`).
 */
void ankicore_buffer_free(AnkiCoreBuffer buf);

/**
 * Return Anki's semantic version string as UTF-8 bytes.
 *
 * Caller must free the returned buffer with `ankicore_buffer_free`.
 */
AnkiCoreBuffer ankicore_version(void);

/**
 * Return Anki's build hash as UTF-8 bytes.
 *
 * Caller must free the returned buffer with `ankicore_buffer_free`.
 */
AnkiCoreBuffer ankicore_buildhash(void);

/**
 * Initialize Anki's global tracing logger, optionally writing to `path_utf8`.
 *
 * Pass NULL or an empty string to log only to stdout/stderr.
 * Caller must free `result.data` with `ankicore_buffer_free`.
 */
AnkiCoreResult ankicore_init_logging(const char *path_utf8);

/**
 * Create a new `AnkiCoreBackend` from a protobuf-encoded `anki.backend.BackendInit`.
 *
 * Returns NULL on failure. If `out_err` is non-NULL, details are written into `*out_err`
 * and the caller must free `out_err->data` with `ankicore_buffer_free`.
 */
AnkiCoreBackend *ankicore_backend_new(
    const uint8_t *init_ptr,
    size_t init_len,
    AnkiCoreResult *out_err
);

/**
 * Destroy an `AnkiCoreBackend` handle created by `ankicore_backend_new`.
 *
 * Safe to pass NULL. Must not be called concurrently with `ankicore_backend_run_command`
 * on the same handle.
 */
void ankicore_backend_free(AnkiCoreBackend *backend);

/**
 * Invoke a protobuf RPC method on `AnkiCoreBackend`.
 *
 * Thread-safe: `Backend` internally synchronizes collection access across concurrent calls,
 * though long-running operations (import, sync, FSRS optimization) will block other
 * collection-locking calls and should be dispatched off the UI main thread.
 *
 * Always free `result.data` with `ankicore_buffer_free`.
 */
AnkiCoreResult ankicore_backend_run_command(
    const AnkiCoreBackend *backend,
    uint32_t service,
    uint32_t method,
    const uint8_t *input_ptr,
    size_t input_len
);

/**
 * Inspect an `.apkg` archive read-only before importing it into a collection.
 *
 * On `ANKICORE_STATUS_OK`, `result.data` contains a UTF-8 JSON-encoded `ApkgInspection`.
 * Always free `result.data` with `ankicore_buffer_free`.
 */
AnkiCoreResult ankicore_inspect_apkg(const char *path_utf8);

/** Anki's sync server for one user on 127.0.0.1, used to merge with a copy in the user's own cloud. */
typedef struct AnkiCoreSyncServer AnkiCoreSyncServer;

/** Start it on `<folder>/<user>`. Returns NULL on failure; details in `*out_err`. */
AnkiCoreSyncServer *ankicore_sync_server_start(
    const char *folder_utf8,
    const char *user_utf8,
    const char *password_utf8,
    uint16_t *out_port,
    AnkiCoreResult *out_err
);

/** Stop it and wait until its collection is closed. Safe to pass NULL. */
void ankicore_sync_server_stop(AnkiCoreSyncServer *server);

#ifdef __cplusplus
}
#endif

#endif /* ANKICORE_FFI_H */
