// Copyright: Anki Software, LLC and contributors
// License: GNU AGPL, version 3 or later; http://www.gnu.org/licenses/agpl.html

import Foundation
import SwiftProtobuf
import AnkiCoreFFI

/// Errors raised by `AnkiCoreBackendClient` across the Rust/Swift FFI boundary.
public enum AnkiCoreError: Error, Sendable {
    case backend(Anki_Backend_BackendError)
    case invalidArgument(String)
    case internalError(String)
    case rustPanic(String)
}

extension AnkiCoreError: LocalizedError {
    public var errorDescription: String? {
        switch self {
        case .backend(let err):
            return err.message.isEmpty ? "Anki backend error (\(err.kind))" : err.message
        case .invalidArgument(let msg):
            return "Invalid FFI argument: \(msg)"
        case .internalError(let msg):
            return "AnkiCore internal error: \(msg)"
        case .rustPanic(let msg):
            return "AnkiCore Rust panic: \(msg)"
        }
    }
}

/// Package format version detected when inspecting an `.apkg` archive.
public enum ApkgPackageVersion: String, Codable, Sendable, Equatable {
    case latest
    case legacy2 = "legacy2"
    case legacy1 = "legacy1"
}

/// Summary of a deck contained in an `.apkg` package.
public struct ApkgDeckSummary: Codable, Sendable, Equatable, Identifiable {
    public let id: Int64
    public let name: String
    public let cardCount: UInt32
    public let totalIncludingChildren: UInt32
    public let filtered: Bool

    enum CodingKeys: String, CodingKey {
        case id
        case name
        case cardCount = "card_count"
        case totalIncludingChildren = "total_including_children"
        case filtered
    }
}

/// Summary of a note type contained in an `.apkg` package.
public struct ApkgNotetypeSummary: Codable, Sendable, Equatable, Identifiable {
    public let id: Int64
    public let name: String
    public let kind: String
    public let fieldNames: [String]
    public let templateNames: [String]
    public let noteCount: UInt32

    enum CodingKeys: String, CodingKey {
        case id
        case name
        case kind
        case fieldNames = "field_names"
        case templateNames = "template_names"
        case noteCount = "note_count"
    }
}

/// Read-only pre-import summary of an `.apkg` archive produced by `ankicore_inspect_apkg`.
public struct ApkgInspection: Codable, Sendable, Equatable {
    public let packageVersion: ApkgPackageVersion
    public let decks: [ApkgDeckSummary]
    public let notetypes: [ApkgNotetypeSummary]
    public let noteCount: Int
    public let cardCount: Int
    public let mediaCount: Int
    public let mediaTotalBytes: UInt64
    public let sampleMediaNames: [String]
    public let hasScheduling: Bool

    enum CodingKeys: String, CodingKey {
        case packageVersion = "package_version"
        case decks
        case notetypes
        case noteCount = "note_count"
        case cardCount = "card_count"
        case mediaCount = "media_count"
        case mediaTotalBytes = "media_total_bytes"
        case sampleMediaNames = "sample_media_names"
        case hasScheduling = "has_scheduling"
    }
}

/// Thin Swift wrapper owning an `AnkiCoreBackend` handle from `AnkiCoreFFI`.
///
/// `rslib`'s `Backend` synchronizes access internally with a `Mutex`, making concurrent
/// calls across threads safe. Long-running operations (import, sync, FSRS optimization)
/// should use `runAsync` so they do not block the UI thread.
public final class AnkiCoreBackendClient: @unchecked Sendable {
    private let handle: OpaquePointer

    public init(preferredLangs: [String] = ["en"], server: Bool = false) throws {
        var initMsg = Anki_Backend_BackendInit()
        initMsg.preferredLangs = preferredLangs
        initMsg.server = server
        let initData: Data = try initMsg.serializedBytes()

        var outErr = AnkiCoreResult(
            status: ANKICORE_STATUS_OK,
            data: AnkiCoreBuffer(ptr: nil, len: 0, cap: 0)
        )

        let rawHandle: OpaquePointer? = initData.withUnsafeBytes { rawBuffer in
            let ptr = initData.isEmpty ? nil : rawBuffer.bindMemory(to: UInt8.self).baseAddress
            return ankicore_backend_new(ptr, initData.count, &outErr)
        }

        if let rawHandle {
            ankicore_buffer_free(outErr.data)
            self.handle = rawHandle
        } else {
            defer { ankicore_buffer_free(outErr.data) }
            throw Self.decodeError(status: outErr.status, buffer: outErr.data)
        }
    }

    deinit {
        ankicore_backend_free(handle)
    }

    /// Execute a raw protobuf RPC by `(service, method)` index.
    public func runRawCommand(service: UInt32, method: UInt32, input: Data = Data()) throws -> Data {
        let result: AnkiCoreResult = input.withUnsafeBytes { rawBuffer in
            let ptr = input.isEmpty ? nil : rawBuffer.bindMemory(to: UInt8.self).baseAddress
            return ankicore_backend_run_command(handle, service, method, ptr, input.count)
        }
        defer { ankicore_buffer_free(result.data) }
        return try Self.unwrapData(result)
    }

    /// Dispatch a web-frontend endpoint (`POST /_anki/<webName>`) using generated method metadata.
    public func runWebCommand(
        webName: String,
        input: Data = Data()
    ) throws -> (data: Data, opChangesLevel: UInt8) {
        guard let info = AnkiBackendMethods.byWebName[webName] else {
            throw AnkiCoreError.invalidArgument("Unknown backend web endpoint: \(webName)")
        }
        let output = try runRawCommand(service: info.service, method: info.method, input: input)
        return (output, info.opChangesLevel)
    }

    /// Call an RPC taking `Input` and returning `Output`.
    public func runCommand<Input: SwiftProtobuf.Message, Output: SwiftProtobuf.Message>(
        service: UInt32,
        method: UInt32,
        input: Input
    ) throws -> Output {
        let inputData: Data = try input.serializedBytes()
        let outputData = try runRawCommand(service: service, method: method, input: inputData)
        return try Output(serializedBytes: outputData)
    }

    /// Call an RPC taking `anki.generic.Empty` and returning `Output`.
    public func runCommand<Output: SwiftProtobuf.Message>(
        service: UInt32,
        method: UInt32
    ) throws -> Output {
        let outputData = try runRawCommand(service: service, method: method, input: Data())
        return try Output(serializedBytes: outputData)
    }

    /// Call an RPC taking `Input` and returning `anki.generic.Empty`.
    public func runVoidCommand<Input: SwiftProtobuf.Message>(
        service: UInt32,
        method: UInt32,
        input: Input
    ) throws {
        let inputData: Data = try input.serializedBytes()
        _ = try runRawCommand(service: service, method: method, input: inputData)
    }

    /// Call an RPC taking `anki.generic.Empty` and returning `anki.generic.Empty`.
    public func runVoidCommand(service: UInt32, method: UInt32) throws {
        _ = try runRawCommand(service: service, method: method, input: Data())
    }

    /// Run a blocking `rslib` call off the caller's actor (e.g. `@MainActor`).
    public func runAsync<T: Sendable>(
        _ operation: @escaping @Sendable (AnkiCoreBackendClient) throws -> T
    ) async throws -> T {
        try await Task.detached(priority: .userInitiated) {
            try operation(self)
        }.value
    }

    /// Inspect an `.apkg` archive read-only prior to importing.
    public static func inspectApkg(atPath path: String) throws -> ApkgInspection {
        let result = path.withCString { cPath in
            ankicore_inspect_apkg(cPath)
        }
        defer { ankicore_buffer_free(result.data) }
        let jsonData = try unwrapData(result)
        return try JSONDecoder().decode(ApkgInspection.self, from: jsonData)
    }

    /// Initialize Anki's global tracing logger (call once at process startup).
    public static func initLogging(path: String? = nil) throws {
        let result: AnkiCoreResult = if let path {
            path.withCString { cPath in
                ankicore_init_logging(cPath)
            }
        } else {
            ankicore_init_logging(nil)
        }
        defer { ankicore_buffer_free(result.data) }
        _ = try unwrapData(result)
    }

    /// Return Anki's semantic version string.
    public static func ankiVersion() -> String {
        let buf = ankicore_version()
        defer { ankicore_buffer_free(buf) }
        return String(decoding: dataCopy(from: buf), as: UTF8.self)
    }

    /// Return Anki's build hash string.
    public static func buildHash() -> String {
        let buf = ankicore_buildhash()
        defer { ankicore_buffer_free(buf) }
        return String(decoding: dataCopy(from: buf), as: UTF8.self)
    }

    private static func unwrapData(_ result: AnkiCoreResult) throws -> Data {
        if result.status == ANKICORE_STATUS_OK {
            return dataCopy(from: result.data)
        }
        throw decodeError(status: result.status, buffer: result.data)
    }

    private static func decodeError(status: AnkiCoreStatus, buffer: AnkiCoreBuffer) -> AnkiCoreError {
        let bytes = dataCopy(from: buffer)
        switch status {
        case ANKICORE_STATUS_BACKEND_ERROR:
            if let err = try? Anki_Backend_BackendError(serializedBytes: bytes) {
                return .backend(err)
            }
            return .internalError("Failed to decode Anki_Backend_BackendError (\(bytes.count) bytes)")
        case ANKICORE_STATUS_INVALID_ARGUMENT:
            return .invalidArgument(String(decoding: bytes, as: UTF8.self))
        case ANKICORE_STATUS_PANIC:
            return .rustPanic(String(decoding: bytes, as: UTF8.self))
        case ANKICORE_STATUS_INTERNAL_ERROR, ANKICORE_STATUS_OK:
            return .internalError(String(decoding: bytes, as: UTF8.self))
        default:
            return .internalError("Unknown FFI status \(status.rawValue)")
        }
    }

    private static func dataCopy(from buf: AnkiCoreBuffer) -> Data {
        guard let ptr = buf.ptr, buf.len > 0 else {
            return Data()
        }
        return Data(bytes: ptr, count: buf.len)
    }
}
