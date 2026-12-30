#!/usr/bin/env bash
# Build the native Rust Linux binary and packages (.deb, .rpm, .tar.gz).
#
#   NFPM=/usr/local/bin/nfpm packaging/build-linux.sh 0.1.43
#
# Requires Rust (cargo/rustc), Python 3 (license collector/nfpm render) and nfpm.
# PDFTOALL_DIST_DIR / PDFTOALL_BUILD_DIR override output locations (default: inside repo).
set -euo pipefail

VERSION="${1:-$(python -c 'import pdftoall; print(pdftoall.__version__)')}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NFPM="${NFPM:-nfpm}"
DIST="${PDFTOALL_DIST_DIR:-$ROOT/dist}"
BUILD="${PDFTOALL_BUILD_DIR:-$ROOT/build}"
cd "$ROOT"

echo "== version $VERSION, $(uname -m) =="
rm -rf "$DIST" "$BUILD/smoke"
mkdir -p "$DIST/packages" "$DIST/pdftoall" "$BUILD/smoke"

cargo build --release --locked -p page2bit-cli --bin pdftoall
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
ARTIFACT="$TARGET_DIR/release/pdftoall"
test -x "$ARTIFACT"
cp "$ARTIFACT" "$DIST/pdftoall/pdftoall"
chmod 755 "$DIST/pdftoall/pdftoall"
BIN="$DIST/pdftoall/pdftoall"

echo "== smoke test =="
VERSION_TEXT="$("$BIN" --version)"
echo "$VERSION_TEXT"
case "$VERSION_TEXT" in
  *"$VERSION"*) ;;
  *) echo "binary version mismatch: got '$VERSION_TEXT', expected '$VERSION'" >&2; exit 1 ;;
esac
"$BIN" info docs/desktop.png >/dev/null
# `-e native` embeds the image without needing the UniDoc engine pack; PDFs
# and OCR use UniDoc (install the pack in Page2Bit or provide UNIDOC_ENGINE_BIN).
"$BIN" convert docs/desktop.png -e native -o "$BUILD/smoke"
for fmt in docx pptx xlsx md; do
  test -s "$BUILD/smoke/desktop.$fmt"
done
echo "smoke conversion ok (docx, pptx, xlsx, md)"

echo "== API smoke test =="
SMOKE_PORT="${PDFTOALL_SMOKE_PORT:-18765}"
"$BIN" serve --port "$SMOKE_PORT" > "$BUILD/serve.log" 2>&1 &
SERVE_PID=$!
API_OK=0
for attempt in $(seq 1 40); do
  if curl -fsS "http://127.0.0.1:${SMOKE_PORT}/health" >/dev/null 2>&1; then
    API_OK=1
    break
  fi
  sleep 0.25
done
kill "$SERVE_PID" 2>/dev/null || true
wait "$SERVE_PID" 2>/dev/null || true
if [ "$API_OK" != "1" ]; then
  echo "API smoke failed; log:" >&2
  cat "$BUILD/serve.log" >&2 || true
  exit 1
fi
echo "API smoke ok (pdftoall serve -> /health)"

cp "$ROOT/LICENSE" "$DIST/pdftoall/LICENSE"
python3 packaging/collect_rust_licenses.py --output "$DIST/pdftoall/THIRD_PARTY_LICENSES.txt"

echo "== packages =="
python3 packaging/render_nfpm.py "$VERSION" > "$DIST/packages/nfpm.yaml"
for fmt in deb rpm; do
  "$NFPM" package -f "$DIST/packages/nfpm.yaml" -p "$fmt" -t "$DIST/packages/"
done
tar -czf "$DIST/packages/pdftoall-${VERSION}-linux-$(uname -m).tar.gz" -C "$DIST" pdftoall

ls -lh "$DIST/packages/"
