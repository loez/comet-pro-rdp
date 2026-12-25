#!/bin/sh
# Roda NO COMET: instala os arquivos já copiados para a pasta deste script.
# Uso: remoto.sh nla|tls [usuario-rdp] [us-intl|abnt2|auto] [sem-audio]   (senhas vêm pela entrada padrão)
#      remoto.sh atualizar   (troca o programa e o S99rdp; não toca na configuração)
#      remoto.sh reverter    (troca a versão no ar pela guardada; só usa este arquivo)
set -eu
ORIGEM="$(cd "$(dirname "$0")" && pwd)"
BASE="${RDP_BASE:-/userdata/rdp}"
CONF="${RDP_CONF:-/etc/kvmd/user/rdp}"
SCRIPTS="${RDP_SCRIPTS:-/etc/kvmd/user/scripts}"
LOG="${RDP_LOG:-/tmp/rdp.log}"
modo="$1"
usuario="${2:-comet}"
teclado="${3:-us-intl}"
audio="${4:-}"

parar() {
    [ -x "$SCRIPTS/S99rdp" ] && "$SCRIPTS/S99rdp" stop || true
    # Instalações antigas não esperavam o servidor sair no stop.
    espera=0
    while command -v pidof >/dev/null 2>&1 && pidof servidor-rdp >/dev/null && [ "$espera" -lt 20 ]; do
        sleep 1
        espera=$((espera + 1))
    done
}

novas() { cat "$LOG" 2>/dev/null; }

# Inicia o serviço e diz se ele ficou no ar.
partir() {
    # Log novo, para só olhar as linhas desta partida (o serviço está parado).
    [ ! -f "$LOG" ] || mv "$LOG" "$LOG.1"
    # Uma falha aqui não pode impedir a volta da outra versão.
    "$SCRIPTS/S99rdp" start || true
    espera=0
    while ! novas | grep -q "aguardando clientes" && [ "$espera" -lt 15 ]; do
        sleep 1
        espera=$((espera + 1))
    done
    # Uma falha ao abrir a porta aparece logo depois dessa linha.
    sleep 3
    if novas | grep -q "aguardando clientes" && ! novas | grep -q "o servidor saiu"; then
        "$SCRIPTS/S99rdp" status && return 0
    fi
    echo "o serviço não subiu:" >&2
    novas | tail -n 5 >&2
    return 1
}

# Troca o conteúdo de um arquivo instalado com o da cópia guardada.
trocar() { # <instalado> <guardado>
    [ -f "$2" ] || return 0
    # A cópia temporária fica fora da pasta de scripts do firmware.
    rm -f "$BASE/troca"
    [ ! -f "$1" ] || cp -p "$1" "$BASE/troca"
    mv "$2" "$1"
    [ ! -f "$BASE/troca" ] || mv "$BASE/troca" "$2"
}
trocar_versoes() {
    trocar "$BASE/servidor-rdp" "$BASE/servidor-rdp.anterior"
    trocar "$SCRIPTS/S99rdp" "$BASE/S99rdp.anterior"
}

# A versão guardada pode ser antiga e não conhecer opções novas: nada é pedido a
# ela além de subir.
if [ "$modo" = reverter ]; then
    if [ ! -f "$CONF/config" ] || [ ! -x "$BASE/servidor-rdp.anterior" ]; then
        echo "não há versão anterior para voltar (ela é guardada ao atualizar ou reinstalar)." >&2
        echo "Nada foi alterado." >&2
        exit 1
    fi
    parar
    trocar_versoes
    if partir; then
        echo "versão anterior de volta; a que estava no ar ficou guardada"
        exit 0
    fi
    parar
    trocar_versoes
    if partir >&2; then
        echo "a versão que estava no ar foi restaurada" >&2
    fi
    exit 1
fi

(cd "$ORIGEM" && sha256sum -c SHA256SUMS >/dev/null)

# Só atualiza o que já existe; confere antes de parar qualquer coisa.
if [ "$modo" = atualizar ] && { [ ! -f "$CONF/config" ] || [ ! -x "$BASE/servidor-rdp" ]; }; then
    echo "não há instalação para atualizar (faltam $CONF/config ou $BASE/servidor-rdp)." >&2
    echo "Rode o instalador sem --atualizar. Nada foi alterado." >&2
    exit 1
fi

# Lê as senhas antes de parar o serviço: se faltarem, nada muda.
senha_rdp=
senha_kvmd=
if [ "$modo" = nla ]; then
    IFS= read -r senha_rdp
    IFS= read -r senha_kvmd
fi

parar

umask 077
mkdir -p "$BASE" "$CONF" "$SCRIPTS"
# Guarda a versão instalada, para voltar a ela se a nova não subir.
rm -f "$BASE/servidor-rdp.anterior" "$BASE/S99rdp.anterior"
if [ -x "$BASE/servidor-rdp" ]; then
    cp -p "$BASE/servidor-rdp" "$BASE/servidor-rdp.anterior"
    [ ! -f "$SCRIPTS/S99rdp" ] || cp -p "$SCRIPTS/S99rdp" "$BASE/S99rdp.anterior"
fi
cp "$ORIGEM/servidor-rdp" "$BASE/servidor-rdp.novo"
chmod 700 "$BASE/servidor-rdp.novo"
mv "$BASE/servidor-rdp.novo" "$BASE/servidor-rdp"

gravar_configuracao() {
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
        [ "$audio" = sem-audio ] || echo "audio = arecord -q -D multi_hdmi_input -f S16_LE -r 48000 -c 2 -t raw"
        if [ "$modo" = nla ]; then
            echo "senha-arquivo = $CONF/senha"
            echo "kvmd-usuario = admin"
            echo "kvmd-senha-arquivo = $CONF/kvmd-senha"
        fi
    } >"$CONF/config"

    if [ "$modo" = nla ]; then
        printf '%s\n' "$senha_rdp" >"$CONF/senha"
        printf '%s\n' "$senha_kvmd" >"$CONF/kvmd-senha"
    else
        rm -f "$CONF/senha" "$CONF/kvmd-senha"
    fi
}
[ "$modo" = atualizar ] || gravar_configuracao

cp "$ORIGEM/S99rdp" "$SCRIPTS/S99rdp"
chmod 700 "$SCRIPTS/S99rdp"
partir && exit 0
if [ -x "$BASE/servidor-rdp.anterior" ]; then
    "$SCRIPTS/S99rdp" stop || true
    mv "$BASE/servidor-rdp.anterior" "$BASE/servidor-rdp"
    [ ! -f "$BASE/S99rdp.anterior" ] || mv "$BASE/S99rdp.anterior" "$SCRIPTS/S99rdp"
    "$SCRIPTS/S99rdp" start
    echo "a versão anterior do programa foi restaurada" >&2
fi
exit 1
