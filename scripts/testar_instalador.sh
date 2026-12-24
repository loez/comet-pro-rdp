#!/bin/sh
# Instala, reinstala e força uma falha num "aparelho" simulado numa pasta, com
# ssh, scp e stty falsos. O servidor também é falso; instalar.sh, remoto.sh e
# S99rdp são os de verdade.
# Uso: testar_instalador.sh <pasta com deploy/instalar.sh e deploy/pacote>
set -eu
origem="$(cd "${1:?uso: testar_instalador.sh <pasta do pacote>}" && pwd)"
T="$(mktemp -d)"
export T
export RDP_BASE="$T/base" RDP_CONF="$T/conf" RDP_SCRIPTS="$T/scripts" RDP_PID="$T/rdp.pid" RDP_LOG="$T/rdp.log"
trap '"$RDP_SCRIPTS/S99rdp" stop >/dev/null 2>&1 || true; rm -rf "$T"' EXIT

mkdir -p "$T/bin" "$T/pkg"
cp -R "$origem/deploy" "$T/pkg/"
cat >"$T/bin/ssh" <<'FIM'
#!/bin/sh
shift
exec sh -c "$(printf '%s' "$*" | sed "s#/tmp/rdp-pacote#$T/remoto#g")"
FIM
cat >"$T/bin/scp" <<'FIM'
#!/bin/sh
# scp -O -r pacote destino:/tmp/rdp-pacote
cp -R "$3" "$T/remoto"
FIM
printf '#!/bin/sh\nexit 0\n' >"$T/bin/stty"
# Um iptables que sempre falha, como o de um usuário sem root: o teste não
# depende de a máquina ter ou não iptables, e nunca mexe no firewall dela.
printf '#!/bin/sh\nexit 1\n' >"$T/bin/iptables"
chmod +x "$T/bin/"*
export PATH="$T/bin:$PATH"

# $1 = corpo do servidor falso
empacotar() {
    printf '#!/bin/sh\n%s\n' "$1" >"$T/pkg/deploy/pacote/servidor-rdp"
    (cd "$T/pkg/deploy/pacote" && shasum -a 256 servidor-rdp S99rdp remoto.sh >SHA256SUMS)
}
bom() {
    empacotar "# versao $1
echo aguardando clientes
trap 'exit 0' TERM
while :; do sleep 1 & wait \$!; done"
}
instalar() {
    printf 'senha-de-teste-123\nsenha-de-teste-123\nsenha-do-comet\n' | "$T/pkg/deploy/instalar.sh" aparelho "$@"
}
falhou() {
    echo "FALHOU: $1" >&2
    exit 1
}

for modo in nla tls; do
    bom "1-$modo"
    instalar "$modo" || falhou "instalação no modo $modo"
    grep -q "versao 1-$modo" "$RDP_BASE/servidor-rdp" || falhou "binário não instalado"
done

bom 2
# Log acima do limite, que o S99rdp esvazia na partida.
head -c 600000 /dev/zero | tr '\0' x >>"$RDP_LOG"
instalar nla || falhou "reinstalação com o serviço no ar"
grep -q "versao 2" "$RDP_BASE/servidor-rdp" || falhou "binário não atualizado"

empacotar 'exit 1'
if instalar nla; then falhou "um servidor que não sobe foi aceito"; fi
grep -q "versao 2" "$RDP_BASE/servidor-rdp" || falhou "a versão anterior não voltou"
"$RDP_SCRIPTS/S99rdp" status >/dev/null || falhou "o serviço ficou parado"
echo "instalador: ok"
