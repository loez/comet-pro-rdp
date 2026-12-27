#!/bin/sh
# Compila o binário estático para o Comet (aarch64) em deploy/pacote/.
set -eu
cd "$(dirname "$0")/.."
# rustup do Homebrew não entra no PATH sozinho.
if ! command -v cargo >/dev/null 2>&1 && command -v brew >/dev/null 2>&1; then
    PATH="$(brew --prefix rustup)/bin:$PATH"
fi
# macOS tem shasum; muitas distribuições Linux só têm sha256sum.
soma() { if command -v shasum >/dev/null 2>&1; then shasum -a 256 "$@"; else sha256sum "$@"; fi; }
cargo zigbuild --release --locked --target aarch64-unknown-linux-musl
pacote=deploy/pacote
rm -rf "$pacote"
mkdir -p "$pacote"
cp "${CARGO_TARGET_DIR:-target}/aarch64-unknown-linux-musl/release/servidor-rdp" deploy/S99rdp deploy/remoto.sh "$pacote/"
chmod 755 "$pacote/S99rdp" "$pacote/remoto.sh"
(cd "$pacote" && soma servidor-rdp S99rdp remoto.sh >SHA256SUMS)
echo "pacote pronto em / package ready in $pacote"
