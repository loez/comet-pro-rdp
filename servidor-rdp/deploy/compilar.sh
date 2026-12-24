#!/bin/sh
# Compila o binário estático para o Comet (aarch64) em deploy/pacote/.
set -eu
cd "$(dirname "$0")/.."
command -v cargo >/dev/null 2>&1 || PATH="$(brew --prefix rustup)/bin:$PATH"
cargo zigbuild --release --locked --target aarch64-unknown-linux-musl
pacote=deploy/pacote
rm -rf "$pacote"
mkdir -p "$pacote"
cp "${CARGO_TARGET_DIR:-target}/aarch64-unknown-linux-musl/release/servidor-rdp" deploy/S99rdp deploy/remoto.sh "$pacote/"
chmod 755 "$pacote/S99rdp" "$pacote/remoto.sh"
(cd "$pacote" && shasum -a 256 servidor-rdp S99rdp remoto.sh >SHA256SUMS)
echo "pacote pronto em $pacote"
