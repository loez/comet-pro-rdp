#!/bin/sh
# Roda no computador: põe arquivos numa imagem, envia ao Comet e a conecta ao
# computador controlado como um drive USB somente de leitura (mídia virtual do
# kvmd). Vai por SSH; a senha do Comet é pedida e não é gravada.
set -eu

case "${RDP_IDIOMA:-${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}}" in
    pt*) idioma=pt ;;
    *) idioma=en ;;
esac
# <português> <inglês>
m() { if [ "$idioma" = pt ]; then printf '%s\n' "$1"; else printf '%s\n' "$2"; fi; }

uso() {
    m "uso: pendrive.sh <ip-do-comet> <arquivo-ou-pasta>...
     pendrive.sh --ejetar <ip-do-comet>
  Os arquivos aparecem no computador controlado num drive de CD/DVD chamado
  ARQUIVOS. Um envio substitui o anterior. --ejetar desconecta e apaga a imagem,
  e não mexe em outra mídia que esteja conectada." \
        "usage: pendrive.sh <comet-ip> <file-or-folder>...
       pendrive.sh --ejetar <comet-ip>
  The files show up on the controlled computer in a CD/DVD drive named
  ARQUIVOS. Sending again replaces it. --ejetar disconnects and deletes it,
  and leaves any other connected media alone."
}

ejetar=0
case "${1:-}" in
    -h | --help)
        uso
        exit 0
        ;;
    --ejetar)
        ejetar=1
        shift
        ;;
    -*)
        uso >&2
        exit 2
        ;;
esac
if [ $# -lt 1 ] || { [ "$ejetar" = 0 ] && [ $# -lt 2 ]; } || { [ "$ejetar" = 1 ] && [ $# -ne 1 ]; }; then
    uso >&2
    exit 2
fi
host="$1"
shift

pasta="$(mktemp -d)"
trap 'stty echo 2>/dev/null || true; rm -rf "$pasta"' EXIT
trap 'exit 130' INT TERM

tamanho=0
if [ "$ejetar" = 0 ]; then
    mkdir "$pasta/conteudo"
    for arquivo in "$@"; do
        # Com a barra no fim, o cp do macOS copiaria só o conteúdo da pasta.
        while :; do
            case "$arquivo" in ?*/) arquivo="${arquivo%/}" ;; *) break ;; esac
        done
        [ -e "$arquivo" ] || {
            m "não existe: $arquivo" "no such file: $arquivo" >&2
            exit 1
        }
        nome="${arquivo##*/}"
        case "$nome" in
            "" | . | ..)
                m "informe o arquivo ou a pasta pelo nome, e não '$arquivo'" \
                    "give the file or folder by name, not '$arquivo'" >&2
                exit 1
                ;;
        esac
        [ ! -e "$pasta/conteudo/$nome" ] || {
            m "há dois itens com o nome '$nome': um apagaria o outro" \
                "two items are named '$nome': one would overwrite the other" >&2
            exit 1
        }
        # -H: um atalho informado na linha de comando vai como o que ele aponta.
        cp -R -H -- "$arquivo" "$pasta/conteudo/"
    done
    imagem="$pasta/arquivos.iso"
    if command -v hdiutil >/dev/null 2>&1; then
        hdiutil makehybrid -quiet -iso -joliet -default-volume-name ARQUIVOS -o "$imagem" "$pasta/conteudo"
    elif command -v xorriso >/dev/null 2>&1; then
        xorriso -as mkisofs -quiet -J -r -V ARQUIVOS -o "$imagem" "$pasta/conteudo"
    elif command -v genisoimage >/dev/null 2>&1; then
        genisoimage -quiet -J -r -V ARQUIVOS -o "$imagem" "$pasta/conteudo"
    else
        m "falta um gerador de ISO: instale xorriso ou genisoimage" \
            "no ISO tool found: install xorriso or genisoimage" >&2
        exit 1
    fi
    tamanho="$(wc -c <"$imagem" | tr -d ' ')"
fi

# Roda no Comet. A primeira linha da entrada é a senha; o resto, a imagem.
# shellcheck disable=SC2016
remoto='
set -eu
sock="${RDP_KVMD_SOCKET:-/run/kvmd/kvmd.sock}"
IFS= read -r senha
# Aceita o que o servidor aceita: qualquer texto de caracteres visíveis, que não
# tem como quebrar o cabeçalho.
entrar() {
    resposta="$(printf "%s" "$senha" | curl -s --max-time 10 --unix-socket "$sock" \
        -H "X-Real-IP: 127.0.0.1" --data-urlencode user=admin --data-urlencode passwd@- \
        --data expire=3600 http://localhost/auth/login)" || return 1
    token="$(printf "%s" "$resposta" | sed -n "s/.*\"token\": *\"\([^\"\\\\]*\)\".*/\1/p")"
    [ -n "$token" ] && [ -z "$(printf "%s" "$token" | LC_ALL=C tr -d "\041-\176")" ]
}
entrar || exit 3
chamar() {
    caminho="$1"
    shift
    codigo="$(curl -s -o /dev/null -w "%{http_code}" --unix-socket "$sock" \
        -H "Token: $token" -X POST "$@" "http://localhost$caminho")" || codigo=000
    [ "$codigo" = 200 ]
}
# O fim de uma sessão RDP encerra todos os logins do usuário, até este: entra de
# novo e repete. Não serve para o envio da imagem, que não dá para reler.
pedir() {
    chamar "$@" && return 0
    case "$codigo" in 401 | 403) entrar && chamar "$@" ;; *) return 1 ;; esac
}
falha() {
    echo "msd/$1: HTTP $codigo" >&2
    case "$codigo" in 507) exit 5 ;; 401 | 403) exit 6 ;; *) exit 4 ;; esac
}
nome=rdp-arquivos.iso
if [ "$tamanho" = 0 ]; then
    # Só mexe no que é deste script.
    situacao="$(curl -sf --max-time 20 --unix-socket "$sock" -H "Token: $token" http://localhost/msd |
        python3 -I -c "
import json, sys
estado = json.load(sys.stdin)[\"result\"]
drive = estado[\"drive\"]
atual = (drive[\"image\"] or {}).get(\"name\")
if drive[\"connected\"] and atual != sys.argv[1]:
    print(\"outra\")
else:
    print(int(bool(drive[\"connected\"])), int(sys.argv[1] in estado[\"storage\"][\"images\"]))
" "$nome")" || { echo "msd: estado ilegivel / unreadable state" >&2; exit 4; }
    case "$situacao" in
        outra) exit 7 ;;
        "0 0") exit 8 ;;
        "1 "*) pedir "/msd/set_connected?connected=0" --max-time 20 || falha set_connected ;;
    esac
    case "$situacao" in *" 1") pedir "/msd/remove?image=$nome" --max-time 20 || falha remove ;; esac
    exit 0
fi
# Falham quando não há nada conectado ou nenhuma imagem anterior.
pedir "/msd/set_connected?connected=0" --max-time 20 || true
pedir "/msd/remove?image=$nome" --max-time 20 || true
chamar "/msd/write?image=$nome" -H "Content-Length: $tamanho" -H "Transfer-Encoding:" -H "Expect:" -T - ||
    falha write
pedir "/msd/set_params?image=$nome&cdrom=1" --max-time 20 || falha set_params
pedir "/msd/set_connected?connected=1" --max-time 20 || falha set_connected
'

printf '%s: ' "$(m 'Senha do Comet (usuário admin)' 'Comet password (user admin)')" >&2
stty -echo 2>/dev/null || true
IFS= read -r senha
stty echo 2>/dev/null || true
echo >&2

resultado=0
{
    printf '%s\n' "$senha"
    [ "$ejetar" = 1 ] || cat "$imagem"
} | ssh "root@$host" "tamanho=$tamanho; $remoto" || resultado=$?

case "$resultado" in
    0) ;;
    3)
        m "o Comet recusou o login" "the Comet rejected the login" >&2
        exit 1
        ;;
    4)
        m "o kvmd recusou a mídia virtual (veja o código acima). Confira em Virtual Media na interface Web." \
            "kvmd refused the virtual media (see the code above). Check Virtual Media in the web interface." >&2
        exit 1
        ;;
    5)
        m "sem espaço no Comet para a imagem. Apague arquivos em Virtual Media na interface Web." \
            "not enough space on the Comet for the image. Delete files in Virtual Media in the web interface." >&2
        exit 1
        ;;
    6)
        m "o Comet encerrou o login deste envio (o fim de uma sessão RDP faz isso). Rode de novo." \
            "the Comet ended the login used for this transfer (a RDP session ending does that). Run it again." >&2
        exit 1
        ;;
    7)
        m "há outra mídia conectada em Virtual Media, que não é deste script: nada foi desconectado nem apagado." \
            "other media, not from this script, is connected in Virtual Media: nothing was disconnected or deleted." >&2
        exit 1
        ;;
    8)
        m "nada a ejetar: não há imagem deste script no Comet" "nothing to eject: the Comet has no image from this script"
        exit 0
        ;;
    *) exit "$resultado" ;;
esac
if [ "$ejetar" = 1 ]; then
    m "drive desconectado e imagem apagada" "drive disconnected and image deleted"
else
    m "pronto: veja o drive ARQUIVOS no computador controlado" \
        "done: look for the ARQUIVOS drive on the controlled computer"
fi
