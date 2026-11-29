#!/bin/bash

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(dirname "$SCRIPT_DIR")"
BUILD_DIR="$PROJECT_ROOT/build-tesseract"
OUTPUT_DIR="$PROJECT_ROOT/src/main/binaries/tesseract"
OUTPUT_PATH="$OUTPUT_DIR/tesseract"
TESSDATA_PATH="$OUTPUT_DIR/tessdata"
STAMP_PATH="$OUTPUT_DIR/.tesseract-build"

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m'

TESSERACT_VERSION="5.5.5"
TESSERACT_URL="https://github.com/tesseract-ocr/tesseract/archive/refs/tags/${TESSERACT_VERSION}.tar.gz"
TESSERACT_SHA256="b02cf6f37cfc95be5bf7e4b2d39e51997b1ac41f7beb4e2bd16777bb67561c79"

LEPTONICA_VERSION="1.87.0"
LEPTONICA_URL="https://github.com/DanBloomberg/leptonica/releases/download/${LEPTONICA_VERSION}/leptonica-${LEPTONICA_VERSION}.tar.gz"
LEPTONICA_SHA256="c73363397f96eb1295602bf44d708a994ad42046c791bf03ea0505d829bdb6a7"

TESSDATA_FAST_VERSION="4.1.0"
ENG_TRAINEDDATA_URL="https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/${TESSDATA_FAST_VERSION}/eng.traineddata"
ENG_TRAINEDDATA_SHA256="7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"

HOST_OS="$(uname -s)"
if [ "$HOST_OS" != "Linux" ]; then
    echo -e "${RED}Error: the bundled Tesseract engine is built on Linux only (host: $HOST_OS)${NC}"
    exit 1
fi

BUILD_TARGET="linux-$(uname -m)"
BUILD_ID="$(shasum -a 256 "$SCRIPT_DIR/build-tesseract.sh" | awk '{print $1}'):$BUILD_TARGET"

if [ -f "$OUTPUT_PATH" ] && [ -f "$TESSDATA_PATH/eng.traineddata" ] && [ "$(cat "$STAMP_PATH" 2>/dev/null || true)" = "$BUILD_ID" ]; then
    echo -e "${GREEN}tesseract already built, skipping.${NC}"
    exit 0
fi

cleanup() {
    if [ -d "$BUILD_DIR" ]; then
        echo -e "${YELLOW}Cleaning up build directory...${NC}"
        rm -rf "$BUILD_DIR"
    fi
}

trap cleanup EXIT

download() {
    local url=$1
    local sha256=$2
    local output=$3
    curl --fail --location --retry 5 --retry-delay 2 --retry-all-errors --retry-max-time 120 --output "$output" "$url"
    echo "$sha256  $output" | shasum -a 256 -c -
}

build_leptonica() {
    echo -e "${YELLOW}Building Leptonica $LEPTONICA_VERSION without external image libraries...${NC}"
    tar -xzf leptonica.tar.gz
    cmake -S "leptonica-$LEPTONICA_VERSION" -B leptonica-build \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX="$PREFIX" \
        -DCMAKE_INSTALL_LIBDIR=lib \
        -DBUILD_SHARED_LIBS=OFF \
        -DBUILD_PROG=OFF \
        -DSW_BUILD=OFF \
        -DENABLE_ZLIB=OFF \
        -DENABLE_PNG=OFF \
        -DENABLE_GIF=OFF \
        -DENABLE_JPEG=OFF \
        -DENABLE_TIFF=OFF \
        -DENABLE_WEBP=OFF \
        -DENABLE_OPENJPEG=OFF
    cmake --build leptonica-build --config Release -j
    cmake --install leptonica-build --config Release
}

build_tesseract() {
    echo -e "${YELLOW}Building Tesseract $TESSERACT_VERSION for $(uname -m)...${NC}"
    tar -xzf tesseract.tar.gz
    cmake -S "tesseract-$TESSERACT_VERSION" -B tesseract-build \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_EXE_LINKER_FLAGS="-static-libgcc -static-libstdc++" \
        -DLeptonica_DIR="$PREFIX/lib/cmake/leptonica" \
        -DBUILD_SHARED_LIBS=OFF \
        -DBUILD_TRAINING_TOOLS=OFF \
        -DBUILD_TESTS=OFF \
        -DOPENMP_BUILD=OFF \
        -DENABLE_NATIVE=OFF \
        -DGRAPHICS_DISABLED=ON \
        -DDISABLED_LEGACY_ENGINE=ON \
        -DDISABLE_TIFF=ON \
        -DDISABLE_ARCHIVE=ON \
        -DDISABLE_CURL=ON \
        -DENABLE_CCACHE=OFF
    cmake --build tesseract-build --config Release --target tesseract -j

    cp tesseract-build/bin/tesseract "$CANDIDATE_PATH"
    strip "$CANDIDATE_PATH"
}

verify_runtime_libraries() {
    LINKED_LIBRARIES=$(ldd "$CANDIDATE_PATH")
    UNEXPECTED_LIBRARIES=$(echo "$LINKED_LIBRARIES" | grep -vE '^[[:space:]]*(linux-vdso\.so|libc\.so|libm\.so|libpthread\.so|libdl\.so|librt\.so|/[^ ]*/ld-linux[^ ]*\.so)' || true)
    if [ -n "$UNEXPECTED_LIBRARIES" ]; then
        echo -e "${RED}Error: tesseract links libraries outside glibc:${NC}"
        echo "$LINKED_LIBRARIES"
        exit 1
    fi
    echo -e "${GREEN}Successfully built Linux binary${NC}"
    echo "$LINKED_LIBRARIES"
}

verify_engine() {
    VERSION_OUTPUT=$("$CANDIDATE_PATH" --version 2>&1)
    echo "$VERSION_OUTPUT"
    if ! echo "$VERSION_OUTPUT" | grep -qF "tesseract $TESSERACT_VERSION"; then
        echo -e "${RED}Error: tesseract does not report version $TESSERACT_VERSION${NC}"
        exit 1
    fi
    if ! echo "$VERSION_OUTPUT" | grep -qF "leptonica-$LEPTONICA_VERSION"; then
        echo -e "${RED}Error: tesseract is not linked against Leptonica $LEPTONICA_VERSION${NC}"
        exit 1
    fi
    if echo "$VERSION_OUTPUT" | grep -qE 'libpng|zlib|libjpeg|libtiff|libwebp|giflib|libopenjp2'; then
        echo -e "${RED}Error: Leptonica was built with external image libraries${NC}"
        exit 1
    fi

    LANGUAGES_OUTPUT=$("$CANDIDATE_PATH" --list-langs --tessdata-dir "$CANDIDATE_TESSDATA" 2>&1)
    if ! echo "$LANGUAGES_OUTPUT" | grep -qx "eng"; then
        echo -e "${RED}Error: tesseract does not list the bundled English model:${NC}"
        echo "$LANGUAGES_OUTPUT"
        exit 1
    fi

    { printf 'P5\n8 8\n255\n'; head -c 64 /dev/zero | tr '\0' '\377'; } \
        | "$CANDIDATE_PATH" stdin stdout --tessdata-dir "$CANDIDATE_TESSDATA" -l eng --psm 11 >/dev/null
}

echo -e "${YELLOW}Building Tesseract for $HOST_OS ($BUILD_TARGET)...${NC}"
echo "  Tesseract: $TESSERACT_VERSION"
echo "  Leptonica: $LEPTONICA_VERSION"
echo "  tessdata_fast: $TESSDATA_FAST_VERSION"

rm -rf "$BUILD_DIR"
mkdir -p "$BUILD_DIR"
mkdir -p "$OUTPUT_DIR"
cd "$BUILD_DIR"

PREFIX="$BUILD_DIR/prefix"
CANDIDATE_PATH="$BUILD_DIR/tesseract"
CANDIDATE_TESSDATA="$BUILD_DIR/tessdata"
mkdir -p "$CANDIDATE_TESSDATA"

echo -e "${YELLOW}Downloading pinned sources and model...${NC}"
download "$LEPTONICA_URL" "$LEPTONICA_SHA256" leptonica.tar.gz
download "$TESSERACT_URL" "$TESSERACT_SHA256" tesseract.tar.gz
download "$ENG_TRAINEDDATA_URL" "$ENG_TRAINEDDATA_SHA256" "$CANDIDATE_TESSDATA/eng.traineddata"

build_leptonica
build_tesseract
chmod +x "$CANDIDATE_PATH"

verify_runtime_libraries
verify_engine

NEXT_OUTPUT="$OUTPUT_DIR/.tesseract-next-$$"
NEXT_TESSDATA="$OUTPUT_DIR/.tessdata-next-$$"
NEXT_STAMP="$OUTPUT_DIR/.tesseract-stamp-next-$$"
cp "$CANDIDATE_PATH" "$NEXT_OUTPUT"
cp -R "$CANDIDATE_TESSDATA" "$NEXT_TESSDATA"
printf '%s\n' "$BUILD_ID" > "$NEXT_STAMP"
rm -rf "$TESSDATA_PATH"
mv -f "$NEXT_TESSDATA" "$TESSDATA_PATH"
mv -f "$NEXT_OUTPUT" "$OUTPUT_PATH"
mv -f "$NEXT_STAMP" "$STAMP_PATH"
echo ""
echo -e "${GREEN}Build complete!${NC}"
echo "  Binary installed to: $OUTPUT_PATH"
echo "  Language data installed to: $TESSDATA_PATH"
