#!/bin/sh
# Roda no computador (macOS; Linux e WSL não testados): compila, copia para o Comet e inicia o serviço.
set -eu

uso() {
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
  -h, --help    mostra esta ajuda
FIM
}

erro() {
    echo "instalar: $1" >&2
    exit 2
}

atualizar=0
reverter=0
audio=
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
        -*) erro "opção desconhecida: $a" ;;
        *)
            if [ -z "$host" ]; then
                host="$a"
            elif [ -z "$modo" ]; then
                modo="$a"
            elif [ -z "$teclado" ]; then
                teclado="$a"
            else
                erro "argumentos demais"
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
    erro "--sem-audio só vale numa instalação: --atualizar e --reverter mantêm a configuração"
fi
if [ "$reverter" = 1 ]; then
    [ "$atualizar" = 0 ] || erro "escolha --atualizar ou --reverter"
    [ -z "$modo" ] || erro "--reverter mantém a configuração: informe só o endereço"
fi
if [ "$atualizar" = 1 ]; then
    [ -z "$modo" ] || erro "--atualizar mantém a configuração: informe só o endereço"
    modo=atualizar
fi
modo="${modo:-nla}"
teclado="${teclado:-us-intl}"
case "$teclado" in us-intl | abnt2 | auto) ;; *) echo "teclado inválido: $teclado" >&2; exit 2 ;; esac
case "$modo" in nla | tls | atualizar) ;; *) echo "modo inválido: $modo" >&2; exit 2 ;; esac
cd "$(dirname "$0")"

# Nada a compilar nem a perguntar: só o roteiro vai para o aparelho.
if [ "$reverter" = 1 ]; then
    roteiro=remoto.sh
    # No pacote de uma Release ele está junto do binário.
    [ -f "$roteiro" ] || roteiro=pacote/remoto.sh
    ssh "$destino" 'rm -rf /tmp/rdp-pacote && mkdir /tmp/rdp-pacote && cat >/tmp/rdp-pacote/remoto.sh &&
        { r=0; sh /tmp/rdp-pacote/remoto.sh reverter || r=$?; rm -rf /tmp/rdp-pacote; exit $r; }' <"$roteiro"
    echo "pronto: conecte o cliente RDP em $host"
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

senha_rdp=
senha_kvmd=
if [ "$modo" = nla ]; then
    trap 'stty echo' EXIT INT TERM
    senha_rdp="$(perguntar 'Senha nova para o RDP (12 caracteres ou mais)')"
    if [ "$(tamanho "$senha_rdp")" -lt 12 ]; then
        echo "senha do RDP curta demais: use 12 caracteres ou mais. Nada foi alterado." >&2
        exit 2
    fi
    repetida="$(perguntar 'Repita a senha nova do RDP')"
    if [ "$senha_rdp" != "$repetida" ]; then
        echo "as duas senhas do RDP não são iguais. Nada foi alterado." >&2
        exit 2
    fi
    senha_kvmd="$(perguntar 'Senha atual do Comet (usuário admin)')"
    [ -n "$senha_kvmd" ] || { echo "senha vazia" >&2; exit 2; }
fi

# macOS tem shasum; muitas distribuições Linux só têm sha256sum.
soma() { if command -v shasum >/dev/null 2>&1; then shasum -a 256 "$@"; else sha256sum "$@"; fi; }

# No pacote de uma Release o binário já vem pronto e não há código para compilar.
if [ -f ../Cargo.toml ]; then
    ./compilar.sh
else
    (cd pacote && soma -c SHA256SUMS >/dev/null) ||
        { echo "pacote incompleto ou corrompido: baixe de novo" >&2; exit 1; }
fi
ssh "$destino" 'rm -rf /tmp/rdp-pacote'
scp -O -r pacote "$destino:/tmp/rdp-pacote"
resultado=0
printf '%s\n%s\n' "$senha_rdp" "$senha_kvmd" | ssh "$destino" "sh /tmp/rdp-pacote/remoto.sh $modo comet $teclado $audio" || resultado=$?
ssh "$destino" 'rm -rf /tmp/rdp-pacote'
[ "$resultado" = 0 ] || exit "$resultado"
echo "pronto: conecte o cliente RDP em $host"
