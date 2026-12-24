#!/bin/sh
# Roda no Mac: compila, copia para o Comet e inicia o serviço.
# Uso: instalar.sh <ip-do-comet> [nla|tls] [us-intl|abnt2]
#   O último é o layout do computador controlado (padrão us-intl).
#   nla (padrão): senha própria do RDP, com 12 caracteres ou mais. A senha do
#                 Comet fica gravada no aparelho, em arquivo que só o root lê.
#   tls:          entra com o usuário e a senha do Comet; nada é gravado.
set -eu
destino="root@${1:?uso: instalar.sh <ip-do-comet> [nla|tls]}"
modo="${2:-nla}"
teclado="${3:-us-intl}"
case "$teclado" in us-intl | abnt2) ;; *) echo "teclado inválido: $teclado" >&2; exit 2 ;; esac
case "$modo" in nla | tls) ;; *) echo "modo inválido: $modo" >&2; exit 2 ;; esac
cd "$(dirname "$0")"

perguntar() {
    printf '%s: ' "$1" >&2
    stty -echo
    IFS= read -r resposta
    stty echo
    echo >&2
    printf '%s' "$resposta"
}
trap 'stty echo' EXIT INT TERM

# Conta caracteres UTF-8 (e não bytes) em qualquer locale: descarta os bytes de
# continuação. O printf é interno do shell, então a senha não aparece no ps.
tamanho() {
    printf '%s' "$1" | LC_ALL=C tr -d '\200-\277' | wc -c | tr -d ' '
}

senha_rdp=
senha_kvmd=
if [ "$modo" = nla ]; then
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

# No pacote de uma Release o binário já vem pronto e não há código para compilar.
if [ -f ../Cargo.toml ]; then
    ./compilar.sh
else
    (cd pacote && shasum -a 256 -c SHA256SUMS >/dev/null) ||
        { echo "pacote incompleto ou corrompido: baixe de novo" >&2; exit 1; }
fi
ssh "$destino" 'rm -rf /tmp/rdp-pacote'
scp -O -r pacote "$destino:/tmp/rdp-pacote"
printf '%s\n%s\n' "$senha_rdp" "$senha_kvmd" | ssh "$destino" "sh /tmp/rdp-pacote/remoto.sh $modo comet $teclado"
ssh "$destino" 'rm -rf /tmp/rdp-pacote'
echo "pronto: conecte o cliente RDP em $1"
