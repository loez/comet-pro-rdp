#!/bin/sh
# Roda NO COMET: instala os arquivos já copiados para a pasta deste script.
# Uso: remoto.sh nla|tls [usuario-rdp] [us-intl|abnt2]   (senhas vêm pela entrada padrão)
set -eu
ORIGEM="$(cd "$(dirname "$0")" && pwd)"
BASE="${RDP_BASE:-/userdata/rdp}"
CONF="${RDP_CONF:-/etc/kvmd/user/rdp}"
SCRIPTS="${RDP_SCRIPTS:-/etc/kvmd/user/scripts}"
modo="$1"
usuario="${2:-comet}"
teclado="${3:-us-intl}"

(cd "$ORIGEM" && sha256sum -c SHA256SUMS >/dev/null)

[ -x "$SCRIPTS/S99rdp" ] && "$SCRIPTS/S99rdp" stop || true

umask 077
mkdir -p "$BASE" "$CONF" "$SCRIPTS"
cp "$ORIGEM/servidor-rdp" "$BASE/servidor-rdp"
chmod 700 "$BASE/servidor-rdp"

{
    echo "escutar = 0.0.0.0:3389"
    echo "modo = $modo"
    echo "usuario = $usuario"
    echo "teclado = $teclado"
    echo "bitrate = 20000"
    echo "kvmd-socket = /run/kvmd/kvmd.sock"
    echo "memsink = /dev/shm/kvmd::ustreamer::h264"
    echo "need-ustreamer = /tmp/need_ustreamer"
    echo "certificado = $CONF/certificado"
    echo "audio = arecord -q -D multi_hdmi_input -f S16_LE -r 48000 -c 2 -t raw"
    if [ "$modo" = nla ]; then
        echo "senha-arquivo = $CONF/senha"
        echo "kvmd-usuario = admin"
        echo "kvmd-senha-arquivo = $CONF/kvmd-senha"
    fi
} >"$CONF/config"

if [ "$modo" = nla ]; then
    IFS= read -r senha_rdp
    IFS= read -r senha_kvmd
    printf '%s\n' "$senha_rdp" >"$CONF/senha"
    printf '%s\n' "$senha_kvmd" >"$CONF/kvmd-senha"
else
    rm -f "$CONF/senha" "$CONF/kvmd-senha"
fi

cp "$ORIGEM/S99rdp" "$SCRIPTS/S99rdp"
chmod 700 "$SCRIPTS/S99rdp"
"$SCRIPTS/S99rdp" start
sleep 3
"$SCRIPTS/S99rdp" status
