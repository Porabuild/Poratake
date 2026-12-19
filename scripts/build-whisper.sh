#!/bin/bash

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(dirname "$SCRIPT_DIR")"
BUILD_DIR="$PROJECT_ROOT/build-whisper"
OUTPUT_PATH="$PROJECT_ROOT/src/main/binaries/whisper/whisper"
VULKAN_OUTPUT_PATH="$PROJECT_ROOT/src/main/binaries/whisper/whisper-vulkan"
STAMP_PATH="$PROJECT_ROOT/src/main/binaries/whisper/.whisper-build"

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m'

WHISPER_VERSION="v1.9.2"
WHISPER_REPO="https://github.com/ggml-org/whisper.cpp.git"
WHISPER_COMMIT="306c88f4d1286aec1bf96e544632897886af5501"

HOST_OS="$(uname -s)"
case "$HOST_OS" in
    Darwin)
        BUILD_TARGET="universal"
        ;;
    Linux)
        BUILD_TARGET="linux-$(uname -m)"
        ;;
    *)
        echo -e "${RED}Error: unsupported host OS: $HOST_OS${NC}"
        exit 1
        ;;
esac

BUILD_ID="$(shasum -a 256 "$SCRIPT_DIR/build-whisper.sh" | awk '{print $1}'):$BUILD_TARGET"

has_spirv_headers() {
    pkg-config --exists SPIRV-Headers 2>/dev/null && return 0
    [ -f /usr/share/cmake/SPIRV-Headers/SPIRV-HeadersConfig.cmake ] && return 0
    [ -f /usr/local/share/cmake/SPIRV-Headers/SPIRV-HeadersConfig.cmake ] && return 0
    [ -f /usr/lib/cmake/SPIRV-Headers/SPIRV-HeadersConfig.cmake ] && return 0
    [ -f /usr/lib64/cmake/SPIRV-Headers/SPIRV-HeadersConfig.cmake ] && return 0
    [ -n "${VULKAN_SDK:-}" ] && [ -f "$VULKAN_SDK/share/cmake/SPIRV-Headers/SPIRV-HeadersConfig.cmake" ]
}

has_linux_vulkan() {
    [ "$HOST_OS" = "Linux" ] || return 1
    [ -z "${PORATAKE_SKIP_WHISPER_VULKAN:-}" ] || return 1
    command -v glslc >/dev/null 2>&1 || return 1
    { [ -f /usr/include/vulkan/vulkan.h ] || pkg-config --exists vulkan 2>/dev/null; } || return 1
    has_spirv_headers
}

if [ -n "${PORATAKE_SKIP_WHISPER_VULKAN:-}" ]; then
    rm -f "$VULKAN_OUTPUT_PATH"
fi

if [ -f "$OUTPUT_PATH" ] && [ "$(cat "$STAMP_PATH" 2>/dev/null || true)" = "$BUILD_ID" ]; then
    if ! has_linux_vulkan || [ -x "$VULKAN_OUTPUT_PATH" ]; then
        echo -e "${GREEN}whisper already built, skipping.${NC}"
        exit 0
    fi
fi

cleanup() {
    if [ -d "$BUILD_DIR" ]; then
        echo -e "${YELLOW}Cleaning up build directory...${NC}"
        rm -rf "$BUILD_DIR"
    fi
}

trap cleanup EXIT

build_macos() {
    echo -e "${YELLOW}Building for arm64 with Metal support...${NC}"
    cmake -B build-arm64 \
        -DCMAKE_OSX_ARCHITECTURES=arm64 \
        -DCMAKE_OSX_DEPLOYMENT_TARGET=12.0 \
        -DGGML_METAL=ON \
        -DWHISPER_COREML=OFF \
        -DBUILD_SHARED_LIBS=OFF \
        -DWHISPER_BUILD_TESTS=OFF \
        -DWHISPER_BUILD_EXAMPLES=ON
    cmake --build build-arm64 --config Release -j

    echo -e "${YELLOW}Building for x86_64...${NC}"
    cmake -B build-x86_64 \
        -DCMAKE_OSX_ARCHITECTURES=x86_64 \
        -DCMAKE_OSX_DEPLOYMENT_TARGET=12.0 \
        -DCMAKE_C_FLAGS="-march=x86-64" \
        -DCMAKE_CXX_FLAGS="-march=x86-64" \
        -DGGML_NATIVE=OFF \
        -DGGML_METAL=OFF \
        -DWHISPER_COREML=OFF \
        -DBUILD_SHARED_LIBS=OFF \
        -DWHISPER_BUILD_TESTS=OFF \
        -DWHISPER_BUILD_EXAMPLES=ON
    cmake --build build-x86_64 --config Release -j

    echo -e "${YELLOW}Creating universal binary...${NC}"
    lipo -create \
        build-arm64/bin/whisper-cli \
        build-x86_64/bin/whisper-cli \
        -output "$CANDIDATE_PATH"
}

build_linux() {
    echo -e "${YELLOW}Building CPU-only binary for $(uname -m)...${NC}"
    cmake -B build-linux \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_EXE_LINKER_FLAGS="-static-libgcc -static-libstdc++" \
        -DGGML_NATIVE=OFF \
        -DGGML_OPENMP=OFF \
        -DBUILD_SHARED_LIBS=OFF \
        -DWHISPER_BUILD_TESTS=OFF \
        -DWHISPER_BUILD_EXAMPLES=ON
    cmake --build build-linux --config Release -j

    cp build-linux/bin/whisper-cli "$CANDIDATE_PATH"
}

verify_macos() {
    ARCHS=$(lipo -archs "$CANDIDATE_PATH")
    if [[ "$ARCHS" == *"arm64"* ]] && [[ "$ARCHS" == *"x86_64"* ]]; then
        echo -e "${GREEN}Successfully built universal binary${NC}"
        echo "  Architectures: $ARCHS"
    else
        echo -e "${RED}Error: Binary is not universal. Architectures: $ARCHS${NC}"
        exit 1
    fi
}

verify_linux() {
    local target="${1:-$CANDIDATE_PATH}"
    LINKED_LIBRARIES=$(ldd "$target")
    if echo "$LINKED_LIBRARIES" | grep -qE 'libgomp|libstdc\+\+'; then
        echo -e "${RED}Error: whisper-cli links a shared GNU runtime:${NC}"
        echo "$LINKED_LIBRARIES"
        exit 1
    fi
    echo -e "${GREEN}Successfully built Linux binary${NC}"
    echo "$LINKED_LIBRARIES"
}

build_linux_vulkan() {
    echo -e "${YELLOW}Building Vulkan GPU binary for $(uname -m)...${NC}"
    cmake -B build-linux-vulkan \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_EXE_LINKER_FLAGS="-static-libgcc -static-libstdc++" \
        -DGGML_NATIVE=OFF \
        -DGGML_OPENMP=OFF \
        -DGGML_VULKAN=ON \
        -DBUILD_SHARED_LIBS=OFF \
        -DWHISPER_BUILD_TESTS=OFF \
        -DWHISPER_BUILD_EXAMPLES=ON
    cmake --build build-linux-vulkan --config Release -j

    cp build-linux-vulkan/bin/whisper-cli "$VULKAN_CANDIDATE_PATH"
}

echo -e "${YELLOW}Building whisper.cpp for $HOST_OS ($BUILD_TARGET)...${NC}"
echo "  Version: $WHISPER_VERSION"

mkdir -p "$BUILD_DIR"
mkdir -p "$(dirname "$OUTPUT_PATH")"

echo -e "${YELLOW}Cloning whisper.cpp...${NC}"
git init "$BUILD_DIR/whisper.cpp"
git -C "$BUILD_DIR/whisper.cpp" remote add origin "$WHISPER_REPO"
git -C "$BUILD_DIR/whisper.cpp" fetch --depth 1 origin "$WHISPER_COMMIT"
git -C "$BUILD_DIR/whisper.cpp" checkout --detach FETCH_HEAD

cd "$BUILD_DIR/whisper.cpp"

CANDIDATE_PATH="$BUILD_DIR/whisper"
case "$HOST_OS" in
    Darwin) build_macos ;;
    Linux) build_linux ;;
esac

verify_cli_flags() {
    local target="$1"
    local help_output
    help_output=$("$target" --help 2>&1 || true)
    if ! echo "$help_output" | grep -qF -- "-dtw"; then
        echo -e "${RED}Error: whisper-cli does not support DTW timestamps${NC}"
        exit 1
    fi
    if ! echo "$help_output" | grep -qF -- "-ojf"; then
        echo -e "${RED}Error: whisper-cli does not support JSON full output${NC}"
        exit 1
    fi
}

chmod +x "$CANDIDATE_PATH"
verify_cli_flags "$CANDIDATE_PATH"

case "$HOST_OS" in
    Darwin) verify_macos ;;
    Linux) verify_linux "$CANDIDATE_PATH" ;;
esac

VULKAN_CANDIDATE_PATH="$BUILD_DIR/whisper-vulkan"
if has_linux_vulkan; then
    build_linux_vulkan
    chmod +x "$VULKAN_CANDIDATE_PATH"
    verify_cli_flags "$VULKAN_CANDIDATE_PATH"
    verify_linux "$VULKAN_CANDIDATE_PATH"
fi

NEXT_OUTPUT="$(dirname "$OUTPUT_PATH")/.whisper-next-$$"
NEXT_STAMP="$(dirname "$OUTPUT_PATH")/.whisper-stamp-next-$$"
cp "$CANDIDATE_PATH" "$NEXT_OUTPUT"
printf '%s\n' "$BUILD_ID" > "$NEXT_STAMP"
mv -f "$NEXT_OUTPUT" "$OUTPUT_PATH"
if [ -f "$VULKAN_CANDIDATE_PATH" ]; then
    NEXT_VULKAN="$(dirname "$VULKAN_OUTPUT_PATH")/.whisper-vulkan-next-$$"
    cp "$VULKAN_CANDIDATE_PATH" "$NEXT_VULKAN"
    mv -f "$NEXT_VULKAN" "$VULKAN_OUTPUT_PATH"
fi
mv -f "$NEXT_STAMP" "$STAMP_PATH"
echo ""
echo -e "${GREEN}Build complete!${NC}"
echo "  Binary installed to: $OUTPUT_PATH"
