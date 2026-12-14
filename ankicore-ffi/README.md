# `ankicore-ffi`

C-ABI FFI bridge, read-only `.apkg` pre-import inspector, and Swift code generator wrapping Anki's Rust core (`rslib`).

This crate is intentionally isolated in `ankicore-ffi/` so upstream Anki updates can be merged with minimal conflicts (`Cargo.toml` only adds `"ankicore-ffi"` to `[workspace] members`).

## Contents

- `src/ffi.rs` / `include/ankicore_ffi.h`: Panic-safe C99 ABI around `anki::backend::Backend`, `ankicore_version`, `ankicore_buildhash`, `ankicore_init_logging`, and `ankicore_inspect_apkg`.
- `src/apkg_inspect.rs`: Read-only inspection of `.apkg` packages (`Latest` zstd/protobuf and `Legacy1`/`Legacy2` SQLite/JSON) returning decks, note types, card/note counts, media counts, and scheduling presence as JSON.
- `src/swift_gen.rs` / `src/bin/gen_swift.rs` (`ankicore-gen-swift`): Uses `anki_proto_gen::get_services` on compiled `descriptors.bin` to emit `AnkiBackendGenerated.swift` with exact `(service, method)` dispatch indices and `AnkiBackendMethods.byWebName` metadata.
- `swift/AnkiCoreBridge.swift` & `swift/AnkiBackendGenerated.swift`: `AnkiCoreBackendClient` Swift wrapper over `AnkiCoreFFI` + `SwiftProtobuf`.
- `scripts/build-xcframework.sh`: Builds `AnkiCoreFFI.xcframework` (universal macOS + iOS device/simulator) and generates `SwiftProtobuf` + `AnkiCore` Swift sources on macOS.

## Prerequisites

1. Initialize Anki's translation submodules (embedded into `anki_i18n` at compile time):
   ```bash
   git submodule update --init --depth 1 ftl/core-repo ftl/qt-repo
   ```
2. Install `protoc` (e.g., `apt install protobuf-compiler` on Ubuntu or `brew install protobuf` on macOS).
3. For Swift/Apple builds on macOS: install `swift-protobuf` (`brew install swift-protobuf`) and the required Rust Apple targets:
   ```bash
   rustup target add aarch64-apple-darwin x86_64-apple-darwin aarch64-apple-ios aarch64-apple-ios-sim
   ```

## Testing & Regenerating Swift Stubs (Linux or macOS)

Pass `PROTOC_BINARY` when running `cargo` directly without Anki's Ninja build:

```bash
export PROTOC_BINARY="$(command -v protoc)"

# Run unit + C-ABI integration tests
cargo test -p ankicore-ffi --features rustls

# Regenerate Swift backend stubs and check for drift
cargo run -p ankicore-ffi --features rustls --bin ankicore-gen-swift -- \
  --output ankicore-ffi/swift/AnkiBackendGenerated.swift
cargo run -p ankicore-ffi --features rustls --bin ankicore-gen-swift -- \
  --check ankicore-ffi/swift/AnkiBackendGenerated.swift

# Lint and header check
cargo clippy -p ankicore-ffi --features rustls --all-targets -- -D warnings
clang -std=c99 -Wall -Wextra -Werror -x c -fsyntax-only ankicore-ffi/include/ankicore_ffi.h
```

## Building the Apple `XCFramework` (macOS)

```bash
./ankicore-ffi/scripts/build-xcframework.sh          # macOS universal + iOS + simulator
./ankicore-ffi/scripts/build-xcframework.sh --macos-only
```

Artifacts are written to `out/ankicore-apple/`:
- `AnkiCoreFFI.xcframework`
- `Swift/Protos/anki/*.pb.swift`
- `Swift/AnkiCore/AnkiCoreBridge.swift`
- `Swift/AnkiCore/AnkiBackendGenerated.swift`

### SwiftPM Wiring (`AnkiCore`)

In the app repository's `Package.swift`, reference `AnkiCoreFFI.xcframework` as a `.binaryTarget` and include `Swift/Protos` and `Swift/AnkiCore` in the `AnkiCore` target alongside `SwiftProtobuf` (`>= 1.27`). Required system libraries on Apple platforms when linking the static library are `libc++` and `libz` (SQLite is bundled via `rusqlite`, so `libsqlite3` is not needed), plus Apple's `Security` and `SystemConfiguration` frameworks if using `native-tls` (`rustls` avoids OpenSSL cross-compilation).

## `WKWebView` Bridge for `ts/routes/deck-options`

Anki's Deck Options & FSRS Svelte app sends binary protobuf requests to `POST /_anki/<camelCaseMethod>` with `Content-Type: application/binary` and header `Anki-Op-Changes`. Most requests (~54 methods) map directly to `AnkiCoreBackendClient.runWebCommand(webName:input:)`, while `updateDeckConfigs`, `deckOptionsReady`, and `deckOptionsRequireClose` are handled natively by the host app.
