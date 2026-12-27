#!/bin/sh
# Roda no computador (macOS; Linux e WSL não testados): compila, copia para o Comet e inicia o serviço.
set -eu

# Mensagens em português quando o sistema está em português; senão, em inglês.
# RDP_IDIOMA=pt ou RDP_IDIOMA=en força um dos dois.
case "${RDP_IDIOMA:-${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}}" in
    pt*) idioma=pt ;;
    *) idioma=en ;;
esac
# <português> <inglês>
m() { if [ "$idioma" = pt ]; then printf '%s\n' "$1"; else printf '%s\n' "$2"; fi; }

uso() {
    [ "$idioma" = pt ] || {
        uso_en
        return
    }
    cat <<'FIM'
uso: instalar.sh <ip-do-comet> [nla|tls] [us-intl|abnt2|auto] [--sem-audio]
     instalar.sh --atualizar <ip-do-comet>
     instalar.sh --reverter <ip-do-comet>
  O último argumento é o layout do computador controlado (padrão us-intl).
  nla (padrão): senha própria do RDP, com 12 caracteres ou mais. A senha do
                Comet fica gravada no aparelho, em arquivo que só o root lê.
  tls:          entra com o usuário e a senha do Comet; nada é gravado.
  --sem-audio   instala sem repassar o áudio do computador controlado.
  --atualizar   troca só o programa e o script de partida de uma instalação;
                configuração e senhas ficam como estão. Se a versão nova não
                subir, a anterior volta.
  --reverter    volta ao programa e ao script de partida guardados pela última
                atualização ou reinstalação; configuração e senhas ficam como
                estão. A versão que estava no ar fica guardada no lugar da
                anterior, e volta se a anterior não subir.
  --aceitar-firmware
                instala num firmware diferente do 1.10.3, sem perguntar.
  -h, --help    mostra esta ajuda
FIM
}

uso_en() {
    cat <<'FIM'
usage: instalar.sh <comet-ip> [nla|tls] [us-intl|abnt2|auto] [--sem-audio]
       instalar.sh --atualizar <comet-ip>
       instalar.sh --reverter <comet-ip>
  The last argument is the keyboard layout of the controlled computer
  (default us-intl).
  nla (default): a separate RDP password, 12 characters or more. The Comet
                 password is stored on the device, in a file only root reads.
  tls:           log in with the Comet user and password; nothing is stored.
  --sem-audio    install without forwarding the controlled computer's audio.
  --atualizar    update: replace only the program and the start script;
                 settings and passwords are kept. If the new version does not
                 start, the previous one comes back.
  --reverter     roll back to the program and start script saved by the last
                 update or reinstall; settings and passwords are kept. The
                 running version is saved in its place, and comes back if the
                 older one does not start.
  --aceitar-firmware
                 install on a firmware other than 1.10.3 without asking.
  -h, --help     show this help
FIM
}

erro() {
    echo "instalar: $(m "$1" "$2")" >&2
    exit 2
}

atualizar=0
reverter=0
audio=
aceitar_firmware=0
host=
modo=
teclado=
for a in "$@"; do
    case "$a" in
        -h | --help)
            uso
            exit 0
            ;;
        --atualizar) atualizar=1 ;;
        --reverter) reverter=1 ;;
        --sem-audio) audio=sem-audio ;;
        --aceitar-firmware) aceitar_firmware=1 ;;
        -*) erro "opção desconhecida: $a" "unknown option: $a" ;;
        *)
            if [ -z "$host" ]; then
                host="$a"
            elif [ -z "$modo" ]; then
                modo="$a"
            elif [ -z "$teclado" ]; then
                teclado="$a"
            else
                erro "argumentos demais" "too many arguments"
            fi
            ;;
    esac
done
[ -n "$host" ] || {
    uso >&2
    exit 2
}
destino="root@$host"
if [ -n "$audio" ] && [ "$atualizar$reverter" != 00 ]; then
    erro "--sem-audio só vale numa instalação: --atualizar e --reverter mantêm a configuração" \
        "--sem-audio only applies to an install: --atualizar and --reverter keep the settings"
fi
if [ "$reverter" = 1 ]; then
    [ "$atualizar" = 0 ] || erro "escolha --atualizar ou --reverter" "choose either --atualizar or --reverter"
    [ -z "$modo" ] || erro "--reverter mantém a configuração: informe só o endereço" \
        "--reverter keeps the settings: give only the address"
fi
if [ "$atualizar" = 1 ]; then
    [ -z "$modo" ] || erro "--atualizar mantém a configuração: informe só o endereço" \
        "--atualizar keeps the settings: give only the address"
    modo=atualizar
fi
modo="${modo:-nla}"
teclado="${teclado:-us-intl}"
case "$teclado" in us-intl | abnt2 | auto) ;; *) m "teclado inválido: $teclado" "invalid keyboard layout: $teclado" >&2; exit 2 ;; esac
case "$modo" in nla | tls | atualizar) ;; *) m "modo inválido: $modo" "invalid mode: $modo" >&2; exit 2 ;; esac
cd "$(dirname "$0")"

# Nada a compilar nem a perguntar: só o roteiro vai para o aparelho.
if [ "$reverter" = 1 ]; then
    roteiro=remoto.sh
    # No pacote de uma Release ele está junto do binário.
    [ -f "$roteiro" ] || roteiro=pacote/remoto.sh
    ssh "$destino" 'rm -rf /tmp/rdp-pacote && mkdir /tmp/rdp-pacote && cat >/tmp/rdp-pacote/remoto.sh &&
        { r=0; RDP_IDIOMA='"$idioma"' sh /tmp/rdp-pacote/remoto.sh reverter || r=$?; rm -rf /tmp/rdp-pacote; exit $r; }' <"$roteiro"
    m "pronto: conecte o cliente RDP em $host" "done: connect your RDP client to $host"
    exit 0
fi

perguntar() {
    printf '%s: ' "$1" >&2
    stty -echo
    IFS= read -r resposta
    stty echo
    echo >&2
    printf '%s' "$resposta"
}

# Conta caracteres UTF-8 (e não bytes) em qualquer locale: descarta os bytes de
# continuação. O printf é interno do shell, então a senha não aparece no ps.
tamanho() {
    printf '%s' "$1" | LC_ALL=C tr -d '\200-\277' | wc -c | tr -d ' '
}

# O projeto só foi testado no firmware 1.10.3.
conferir_firmware() {
    saida="$(ssh "$destino" "cat '${RDP_VERSAO_ARQ:-/etc/version}' 2>/dev/null || true" </dev/null)" || exit 1
    # O firmware grava RK_VERSION=; o formato do valor não foi conferido num
    # aparelho, então aceita aspas, espaços, maiúsculas e o V opcional.
    versao="$(printf '%s\n' "$saida" | tr -d '\r"'\' |
        sed -n 's/^[[:space:]]*RK_VERSION[[:space:]]*=[[:space:]]*//p' | sed -n '1s/[[:space:]]*$//p')"
    case "$versao" in
        [Vv]1.10.3 | [Vv]1.10.3[!0-9.]* | 1.10.3 | 1.10.3[!0-9.]*) return 0 ;;
    esac
    if [ -n "$versao" ]; then
        m "ATENÇÃO: o firmware deste aparelho é '$versao'. Este projeto só foi testado no 1.10.3." \
            "WARNING: this device runs firmware '$versao'. This project was only tested on 1.10.3." >&2
    else
        m "ATENÇÃO: não deu para ler a versão do firmware em /etc/version. Este projeto só foi testado no 1.10.3; confira a versão na interface Web." \
            "WARNING: could not read the firmware version from /etc/version. This project was only tested on 1.10.3; check the version in the web interface." >&2
    fi
    [ "$aceitar_firmware" = 0 ] || return 0
    if [ ! -t 0 ]; then
        m "Para continuar mesmo assim, use --aceitar-firmware. Nada foi alterado." \
            "To continue anyway, use --aceitar-firmware. Nothing was changed." >&2
        exit 1
    fi
    printf '%s' "$(m 'Digite SIM para continuar mesmo assim: ' 'Type YES to continue anyway: ')" >&2
    IFS= read -r resposta || resposta=
    case "$resposta" in SIM | YES) return 0 ;; esac
    m "Nada foi alterado." "Nothing was changed." >&2
    exit 1
}
conferir_firmware

senha_rdp=
senha_kvmd=
if [ "$modo" = nla ]; then
    trap 'stty echo' EXIT INT TERM
    senha_rdp="$(perguntar "$(m 'Senha nova para o RDP (12 caracteres ou mais)' 'New RDP password (12 characters or more)')")"
    if [ "$(tamanho "$senha_rdp")" -lt 12 ]; then
        m "senha do RDP curta demais: use 12 caracteres ou mais. Nada foi alterado." \
            "RDP password too short: use 12 characters or more. Nothing was changed." >&2
        exit 2
    fi
    repetida="$(perguntar "$(m 'Repita a senha nova do RDP' 'Repeat the new RDP password')")"
    if [ "$senha_rdp" != "$repetida" ]; then
        m "as duas senhas do RDP não são iguais. Nada foi alterado." \
            "the two RDP passwords do not match. Nothing was changed." >&2
        exit 2
    fi
    senha_kvmd="$(perguntar "$(m 'Senha atual do Comet (usuário admin)' 'Current Comet password (user admin)')")"
    [ -n "$senha_kvmd" ] || { m "senha vazia" "empty password" >&2; exit 2; }
fi

# macOS tem shasum; muitas distribuições Linux só têm sha256sum.
soma() { if command -v shasum >/dev/null 2>&1; then shasum -a 256 "$@"; else sha256sum "$@"; fi; }

# No pacote de uma Release o binário já vem pronto e não há código para compilar.
if [ -f ../Cargo.toml ]; then
    ./compilar.sh
else
    (cd pacote && soma -c SHA256SUMS >/dev/null) ||
        { m "pacote incompleto ou corrompido: baixe de novo" "incomplete or corrupted package: download it again" >&2; exit 1; }
fi
ssh "$destino" 'rm -rf /tmp/rdp-pacote'
scp -O -r pacote "$destino:/tmp/rdp-pacote"
resultado=0
printf '%s\n%s\n' "$senha_rdp" "$senha_kvmd" | ssh "$destino" "RDP_IDIOMA=$idioma sh /tmp/rdp-pacote/remoto.sh $modo comet $teclado $audio" || resultado=$?
ssh "$destino" 'rm -rf /tmp/rdp-pacote'
[ "$resultado" = 0 ] || exit "$resultado"
m "pronto: conecte o cliente RDP em $host" "done: connect your RDP client to $host"
