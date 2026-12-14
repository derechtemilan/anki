#!/usr/bin/env bash
# Copyright: Anki Software, LLC and contributors
# License: GNU AGPL, version 3 or later; http://www.gnu.org/licenses/agpl.html

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
FFI_DIR="$(cd -- "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd -- "$FFI_DIR/.." && pwd)"

MACOS_ONLY=0
PROFILE="release"
CARGO_PROFILE_DIR="release"
TLS_FEATURE="rustls"
OUT_DIR="$REPO_ROOT/out/ankicore-apple"

usage() {
    cat <<EOF
Usage: $(basename "$0") [options]

Build AnkiCoreFFI.xcframework and generate Swift Protobuf + dispatch files for macOS/iOS.

Options:
  --macos-only        Build only universal macOS (arm64 + x86_64), skip iOS slices
  --release           Build with --release (default)
  --debug             Build debug profile
  --tls <feature>     TLS feature for reqwest: rustls (default) or native-tls
  --out <dir>         Output directory (default: out/ankicore-apple)
  -h, --help          Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --macos-only)
            MACOS_ONLY=1
            shift
            ;;
        --release)
            PROFILE="release"
            CARGO_PROFILE_DIR="release"
            shift
            ;;
        --debug)
            PROFILE="debug"
            CARGO_PROFILE_DIR="debug"
            shift
            ;;
        --tls)
            TLS_FEATURE="${2:-}"
            if [[ "$TLS_FEATURE" != "rustls" && "$TLS_FEATURE" != "native-tls" ]]; then
                echo "Error: --tls must be 'rustls' or 'native-tls' (got '$TLS_FEATURE')" >&2
                exit 1
            fi
            shift 2
            ;;
        --out)
            OUT_DIR="${2:-}"
            if [[ -z "$OUT_DIR" ]]; then
                echo "Error: --out requires a non-empty directory path" >&2
                exit 1
            fi
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Error: unknown option '$1'" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "Error: build-xcframework.sh must be run on macOS (requires Xcode, lipo, and Apple SDKs)." >&2
    exit 1
fi

for cmd in cargo rustup protoc protoc-gen-swift xcodebuild lipo; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "Error: required command '$cmd' not found on PATH." >&2
        exit 1
    fi
done

if [[ ! -d "$REPO_ROOT/ftl/core-repo/core" || ! -d "$REPO_ROOT/ftl/qt-repo/desktop" ]]; then
    echo "Error: FTL submodules are missing. Run: git submodule update --init --depth 1 ftl/core-repo ftl/qt-repo" >&2
    exit 1
fi

REQUIRED_TARGETS=("aarch64-apple-darwin" "x86_64-apple-darwin")
if [[ "$MACOS_ONLY" -eq 0 ]]; then
    REQUIRED_TARGETS+=("aarch64-apple-ios" "aarch64-apple-ios-sim")
fi

INSTALLED_TARGETS="$(rustup target list --installed)"
for target in "${REQUIRED_TARGETS[@]}"; do
    if ! grep -qx "$target" <<<"$INSTALLED_TARGETS"; then
        echo "Error: Rust target '$target' is not installed. Run: rustup target add $target" >&2
        exit 1
    fi
done

export PROTOC_BINARY
PROTOC_BINARY="$(command -v protoc)"

CARGO_PROFILE_FLAG=()
if [[ "$PROFILE" == "release" ]]; then
    CARGO_PROFILE_FLAG=(--release)
fi

cd "$REPO_ROOT"

build_target() {
    local target="$1"
    echo "==> Building ankicore-ffi ($PROFILE, $TLS_FEATURE) for $target"
    cargo build \
        -p ankicore-ffi \
        --lib \
        --features "$TLS_FEATURE" \
        --target "$target" \
        "${CARGO_PROFILE_FLAG[@]}"
}

build_target "aarch64-apple-darwin"
build_target "x86_64-apple-darwin"

if [[ "$MACOS_ONLY" -eq 0 ]]; then
    build_target "aarch64-apple-ios"
    build_target "aarch64-apple-ios-sim"
fi

rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR/macos-universal" "$OUT_DIR/Swift/Protos" "$OUT_DIR/Swift/AnkiCore"

MACOS_ARM64_LIB="$REPO_ROOT/target/aarch64-apple-darwin/$CARGO_PROFILE_DIR/libankicore_ffi.a"
MACOS_X86_LIB="$REPO_ROOT/target/x86_64-apple-darwin/$CARGO_PROFILE_DIR/libankicore_ffi.a"
MACOS_UNI_LIB="$OUT_DIR/macos-universal/libankicore_ffi.a"

echo "==> Creating universal macOS static library via lipo"
lipo -create "$MACOS_ARM64_LIB" "$MACOS_X86_LIB" -output "$MACOS_UNI_LIB"

XCFRAMEWORK_PATH="$OUT_DIR/AnkiCoreFFI.xcframework"
XCFRAMEWORK_ARGS=(
    -create-xcframework
    -library "$MACOS_UNI_LIB"
    -headers "$FFI_DIR/include"
)

if [[ "$MACOS_ONLY" -eq 0 ]]; then
    IOS_DEV_LIB="$REPO_ROOT/target/aarch64-apple-ios/$CARGO_PROFILE_DIR/libankicore_ffi.a"
    IOS_SIM_LIB="$REPO_ROOT/target/aarch64-apple-ios-sim/$CARGO_PROFILE_DIR/libankicore_ffi.a"
    XCFRAMEWORK_ARGS+=(
        -library "$IOS_DEV_LIB"
        -headers "$FFI_DIR/include"
        -library "$IOS_SIM_LIB"
        -headers "$FFI_DIR/include"
    )
fi

echo "==> Packaging $XCFRAMEWORK_PATH"
xcodebuild "${XCFRAMEWORK_ARGS[@]}" -output "$XCFRAMEWORK_PATH"

echo "==> Generating SwiftProtobuf sources"
protoc \
    --proto_path="$REPO_ROOT/proto" \
    --swift_opt=Visibility=Public \
    --swift_out="$OUT_DIR/Swift/Protos" \
    "$REPO_ROOT"/proto/anki/*.proto

echo "==> Generating AnkiBackendGenerated.swift"
cargo run \
    -p ankicore-ffi \
    --features "$TLS_FEATURE" \
    --bin ankicore-gen-swift \
    -- \
    --output "$OUT_DIR/Swift/AnkiCore/AnkiBackendGenerated.swift"

cp "$FFI_DIR/swift/AnkiCoreBridge.swift" "$OUT_DIR/Swift/AnkiCore/AnkiCoreBridge.swift"

echo "==> Done! Artifacts written to $OUT_DIR"
