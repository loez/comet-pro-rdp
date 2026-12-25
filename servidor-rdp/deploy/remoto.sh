#!/bin/sh
# Roda NO COMET: instala os arquivos já copiados para a pasta deste script.
# Uso: remoto.sh nla|tls [usuario-rdp] [us-intl|abnt2|auto] [sem-audio]   (senhas vêm pela entrada padrão)
#      remoto.sh atualizar   (troca o programa e o S99rdp; não toca na configuração)
#      remoto.sh reverter    (troca a versão no ar pela guardada; só usa este arquivo)
# Tudo o que ocupa espaço é preparado antes de parar o serviço; depois só há
# trocas de nome. Se algo falhar com o serviço parado, a versão que estava no ar
# volta. A guardada (.anterior) só é substituída depois de a nova subir.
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

# Temporários. Os do S99rdp ficam fora da pasta de scripts do firmware, mas no
# mesmo sistema de arquivos dela, para a troca de nome ser atômica.
FORA="$(dirname "$SCRIPTS")"
NOVO_BIN="$BASE/servidor-rdp.novo"
NOVO_S99="$FORA/rdp-S99.novo"
GUARDA_BIN="$BASE/servidor-rdp.guarda"
GUARDA_S99="$FORA/rdp-S99.guarda"
COPIA_S99="$BASE/S99rdp.guarda"
CONFIGS="config senha kvmd-senha"
parado=0

limpar() {
    rm -f "${BASE:?}/servidor-rdp.novo" "${BASE:?}/servidor-rdp.guarda" "${BASE:?}/S99rdp.guarda" \
        "${FORA:?}/rdp-S99.novo" "${FORA:?}/rdp-S99.guarda"
    for f in $CONFIGS; do
        rm -f "${CONF:?}/${f:?}.novo" "${CONF:?}/${f:?}.guarda"
    done
}

# Ligação em vez de cópia, quando dá: não ocupa espaço.
duplicar() { ln "$1" "$2" 2>/dev/null || cp -p "$1" "$2"; }

# Põe de volta um arquivo guardado, se ele chegou a ser substituído.
devolver() { # <guardado> <instalado>
    [ -f "$1" ] || return 0
    [ "$1" -ef "$2" ] || mv "$1" "$2"
}

voltar_ao_que_estava() {
    # Numa primeira instalação não há o que religar.
    [ -f "$GUARDA_BIN" ] || return 0
    # O S99rdp antigo volta antes: o novo pode não saber parar.
    devolver "$GUARDA_S99" "$SCRIPTS/S99rdp"
    parar
    devolver "$GUARDA_BIN" "$BASE/servidor-rdp"
    if [ -f "$CONF/config.guarda" ]; then
        for f in $CONFIGS; do
            if [ -f "$CONF/$f.guarda" ]; then
                devolver "$CONF/$f.guarda" "$CONF/$f"
            else
                rm -f "${CONF:?}/${f:?}"
            fi
        done
    fi
    sync
    if partir >&2; then
        if [ "$modo" = reverter ]; then
            echo "a versão que estava no ar foi restaurada" >&2
        else
            echo "a versão anterior do programa foi restaurada" >&2
        fi
    else
        echo "ATENÇÃO: o serviço não voltou; confira com $SCRIPTS/S99rdp status" >&2
    fi
}

ao_sair() {
    codigo=$?
    trap - EXIT
    # A recuperação não pode ser interrompida no meio. Com ':' e não '': um sinal
    # ignorado passaria ao supervisor religado, que não poderia tratar o TERM do
    # stop.
    trap : HUP INT TERM PIPE
    set +e
    [ "$parado" = 0 ] || voltar_ao_que_estava
    limpar
    exit "$codigo"
}

# Só atualiza ou reverte o que já existe; confere antes de mexer em qualquer coisa.
if [ "$modo" = reverter ]; then
    if [ ! -f "$CONF/config" ] || [ ! -x "$BASE/servidor-rdp.anterior" ]; then
        echo "não há versão anterior para voltar (ela é guardada ao atualizar ou reinstalar)." >&2
        echo "Nada foi alterado." >&2
        exit 1
    fi
else
    (cd "$ORIGEM" && sha256sum -c SHA256SUMS >/dev/null)
    if [ "$modo" = atualizar ] && { [ ! -f "$CONF/config" ] || [ ! -x "$BASE/servidor-rdp" ]; }; then
        echo "não há instalação para atualizar (faltam $CONF/config ou $BASE/servidor-rdp)." >&2
        echo "Rode o instalador sem --atualizar. Nada foi alterado." >&2
        exit 1
    fi
fi

# Lê as senhas antes de parar o serviço: se faltarem, nada muda.
senha_rdp=
senha_kvmd=
if [ "$modo" = nla ]; then
    IFS= read -r senha_rdp
    IFS= read -r senha_kvmd
fi

# Grava a configuração nova com outro nome.
preparar_configuracao() {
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
    } >"$CONF/config.novo"

    if [ "$modo" = nla ]; then
        printf '%s\n' "$senha_rdp" >"$CONF/senha.novo"
        printf '%s\n' "$senha_kvmd" >"$CONF/kvmd-senha.novo"
    fi
}

# Recusa cedo, com uma mensagem clara. Se o df não ajudar, a própria cópia falha
# antes de o serviço parar.
conferir_espaco() {
    livre="$(df -Pk "$BASE" 2>/dev/null | awk 'NR==2 {print $4}')"
    preciso=$(($(wc -c <"$ORIGEM/servidor-rdp") / 1024 + 512))
    case "$livre" in '' | *[!0-9]*) return 0 ;; esac
    [ "$livre" -ge "$preciso" ] && return 0
    echo "sem espaço em $BASE: há $livre KB livres e são precisos $preciso KB." >&2
    echo "Libere espaço e rode de novo. Nada foi alterado." >&2
    return 1
}

umask 077
mkdir -p "$BASE" "$CONF" "$SCRIPTS"
limpar
trap ao_sair EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 141' PIPE
trap 'exit 143' TERM

if [ "$modo" = reverter ]; then
    duplicar "$BASE/servidor-rdp.anterior" "$NOVO_BIN"
    [ ! -f "$BASE/S99rdp.anterior" ] || cp -p "$BASE/S99rdp.anterior" "$NOVO_S99"
else
    conferir_espaco
    cp "$ORIGEM/servidor-rdp" "$NOVO_BIN"
    chmod 700 "$NOVO_BIN"
    cp "$ORIGEM/S99rdp" "$NOVO_S99"
    chmod 700 "$NOVO_S99"
    [ "$modo" = atualizar ] || preparar_configuracao
fi

# Guarda o que está instalado, sem tocar ainda na versão .anterior.
if [ -x "$BASE/servidor-rdp" ]; then
    duplicar "$BASE/servidor-rdp" "$GUARDA_BIN"
    if [ -f "$SCRIPTS/S99rdp" ]; then
        duplicar "$SCRIPTS/S99rdp" "$GUARDA_S99"
        cp -p "$SCRIPTS/S99rdp" "$COPIA_S99"
    fi
fi
if [ -f "$CONF/config.novo" ] && [ -f "$CONF/config" ]; then
    for f in $CONFIGS; do
        [ ! -f "$CONF/$f" ] || duplicar "$CONF/$f" "$CONF/$f.guarda"
    done
fi
sync

parado=1
parar
troca_s99=0
mv "$NOVO_BIN" "$BASE/servidor-rdp"
if [ -f "$NOVO_S99" ]; then
    mv "$NOVO_S99" "$SCRIPTS/S99rdp"
    troca_s99=1
fi
if [ -f "$CONF/config.novo" ]; then
    for f in $CONFIGS; do
        if [ -f "$CONF/$f.novo" ]; then
            mv "$CONF/$f.novo" "$CONF/$f"
        else
            rm -f "${CONF:?}/${f:?}"
        fi
    done
fi
sync
partir || exit 1

# A nova está no ar: só agora a que estava antes passa a ser a guardada.
parado=0
if [ -f "$GUARDA_BIN" ]; then
    mv "$GUARDA_BIN" "$BASE/servidor-rdp.anterior"
    if [ "$troca_s99" = 1 ]; then
        rm -f "${BASE:?}/S99rdp.anterior"
        [ ! -f "$COPIA_S99" ] || mv "$COPIA_S99" "$BASE/S99rdp.anterior"
    fi
    sync
fi
[ "$modo" != reverter ] || echo "versão anterior de volta; a que estava no ar ficou guardada"
