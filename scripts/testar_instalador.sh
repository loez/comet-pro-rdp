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

soma() { if command -v shasum >/dev/null 2>&1; then shasum -a 256 "$@"; else sha256sum "$@"; fi; }

# $1 = corpo do servidor falso
empacotar() {
    printf '#!/bin/sh\n%s\n' "$1" >"$T/pkg/deploy/pacote/servidor-rdp"
    (cd "$T/pkg/deploy/pacote" && soma servidor-rdp S99rdp remoto.sh >SHA256SUMS)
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

# A ajuda e os erros de uso não podem chegar ao aparelho.
for ajuda in -h --help; do
    "$T/pkg/deploy/instalar.sh" "$ajuda" </dev/null | grep -q -- --atualizar || falhou "$ajuda sem ajuda"
    "$T/pkg/deploy/instalar.sh" "$ajuda" </dev/null | grep -q -- --reverter || falhou "$ajuda sem --reverter"
done
if "$T/pkg/deploy/instalar.sh" --atualiza aparelho </dev/null 2>/dev/null; then falhou "opção desconhecida aceita"; fi
if "$T/pkg/deploy/instalar.sh" --atualizar aparelho tls </dev/null 2>/dev/null; then falhou "--atualizar aceitou um modo"; fi
if "$T/pkg/deploy/instalar.sh" --reverter aparelho tls </dev/null 2>/dev/null; then falhou "--reverter aceitou um modo"; fi
if "$T/pkg/deploy/instalar.sh" --reverter --atualizar aparelho </dev/null 2>/dev/null; then falhou "--reverter aceitou --atualizar"; fi
[ ! -e "$T/remoto" ] || falhou "algo foi copiado para o aparelho"

atualizar() {
    "$T/pkg/deploy/instalar.sh" --atualizar aparelho </dev/null
}

reverter() {
    "$T/pkg/deploy/instalar.sh" --reverter aparelho </dev/null
}
sem_anterior() {
    if reverter 2>"$T/erro"; then falhou "reverteu sem haver versão anterior"; fi
    grep -q "não há versão anterior" "$T/erro" || falhou "sem aviso de que não há versão anterior"
}

sem_anterior
[ ! -e "$RDP_BASE" ] && [ ! -e "$RDP_CONF" ] && [ ! -e "$RDP_SCRIPTS" ] || falhou "criou arquivos ao reverter sem instalação"

bom 0
if atualizar 2>"$T/erro"; then falhou "atualizou sem haver instalação"; fi
grep -q "não há instalação" "$T/erro" || falhou "sem aviso de que não há instalação"
[ ! -e "$RDP_BASE" ] && [ ! -e "$RDP_CONF" ] && [ ! -e "$RDP_SCRIPTS" ] || falhou "criou arquivos sem haver instalação"

for modo in nla tls; do
    bom "1-$modo"
    instalar "$modo" || falhou "instalação no modo $modo"
    grep -q "^audio = arecord" "$RDP_CONF/config" || falhou "instalação sem a linha de áudio"
    grep -q "versao 1-$modo" "$RDP_BASE/servidor-rdp" || falhou "binário não instalado"
    # Depois da primeira instalação ainda não há o que reverter.
    if [ "$modo" = nla ]; then
        sem_anterior
        grep -q "versao 1-$modo" "$RDP_BASE/servidor-rdp" || falhou "reverter sem anterior mexeu no binário"
        "$RDP_SCRIPTS/S99rdp" status >/dev/null || falhou "reverter sem anterior parou o serviço"
    fi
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
# Atualização: senha curta (de uma versão antiga) e ajustes à mão continuam.
printf 'curta\n' >"$RDP_CONF/senha"
echo "# ajuste meu" >>"$RDP_CONF/config"
cp -R "$RDP_CONF" "$T/conf.antes"
bom 3
echo "# partida nova" >>"$T/pkg/deploy/pacote/S99rdp"
(cd "$T/pkg/deploy/pacote" && soma servidor-rdp S99rdp remoto.sh >SHA256SUMS)
atualizar || falhou "atualização"
grep -q "versao 3" "$RDP_BASE/servidor-rdp" || falhou "a atualização não trocou o binário"
grep -q "partida nova" "$RDP_SCRIPTS/S99rdp" || falhou "a atualização não trocou o S99rdp"
diff -r "$T/conf.antes" "$RDP_CONF" || falhou "a atualização mexeu na configuração ou nas senhas"

empacotar 'exit 1'
echo "exit 1" >"$T/pkg/deploy/pacote/S99rdp"
(cd "$T/pkg/deploy/pacote" && soma servidor-rdp S99rdp remoto.sh >SHA256SUMS)
if atualizar; then falhou "uma atualização que não sobe foi aceita"; fi
grep -q "versao 3" "$RDP_BASE/servidor-rdp" || falhou "a versão anterior não voltou na atualização"
grep -q "partida nova" "$RDP_SCRIPTS/S99rdp" || falhou "o S99rdp anterior não voltou"
"$RDP_SCRIPTS/S99rdp" status >/dev/null || falhou "o serviço ficou parado após a atualização"
diff -r "$T/conf.antes" "$RDP_CONF" || falhou "a volta mexeu na configuração ou nas senhas"
# Reverter troca as duas versões de lugar, sem tocar na configuração.
# O servidor falso recusa --version, como uma versão antiga que não o conhece.
cp "$origem/deploy/pacote/S99rdp" "$T/pkg/deploy/pacote/S99rdp"
echo "# partida quatro" >>"$T/pkg/deploy/pacote/S99rdp"
empacotar '[ "$1" != --version ] || exit 2
# versao 4
echo aguardando clientes
trap "exit 0" TERM
while :; do sleep 1 & wait $!; done'
atualizar || falhou "atualização antes de reverter"
grep -q "versao 4" "$RDP_BASE/servidor-rdp" || falhou "a atualização não trocou o binário"
reverter || falhou "reverter"
grep -q "versao 3" "$RDP_BASE/servidor-rdp" || falhou "o binário anterior não voltou ao reverter"
grep -q "versao 4" "$RDP_BASE/servidor-rdp.anterior" || falhou "a versão que estava no ar não ficou guardada"
grep -q "partida nova" "$RDP_SCRIPTS/S99rdp" || falhou "o S99rdp anterior não voltou ao reverter"
grep -q "partida quatro" "$RDP_BASE/S99rdp.anterior" || falhou "o S99rdp que estava no ar não ficou guardado"
"$RDP_SCRIPTS/S99rdp" status >/dev/null || falhou "o serviço ficou parado após reverter"
[ ! -e "$T/remoto" ] || falhou "reverter deixou arquivos temporários no aparelho"
diff -r "$T/conf.antes" "$RDP_CONF" || falhou "reverter mexeu na configuração ou nas senhas"
reverter || falhou "reverter de volta"
grep -q "versao 4" "$RDP_BASE/servidor-rdp" || falhou "reverter duas vezes não voltou à versão nova"
grep -q "partida quatro" "$RDP_SCRIPTS/S99rdp" || falhou "o S99rdp da versão 4 não voltou"

# Uma anterior que não sobe: a atual volta e as duas continuam guardadas.
printf '#!/bin/sh\n# versao quebrada\nexit 1\n' >"$RDP_BASE/servidor-rdp.anterior"
if reverter; then falhou "uma versão anterior que não sobe foi aceita"; fi
grep -q "versao 4" "$RDP_BASE/servidor-rdp" || falhou "a atual não voltou depois de reverter sem sucesso"
grep -q "versao quebrada" "$RDP_BASE/servidor-rdp.anterior" || falhou "a anterior se perdeu"
"$RDP_SCRIPTS/S99rdp" status >/dev/null || falhou "o serviço ficou parado após reverter sem sucesso"
diff -r "$T/conf.antes" "$RDP_CONF" || falhou "reverter sem sucesso mexeu na configuração ou nas senhas"

bom 0
instalar nla --sem-audio || falhou "instalação sem áudio"
if grep -q "^audio" "$RDP_CONF/config"; then falhou "--sem-audio gravou a linha de áudio"; fi
if "$T/pkg/deploy/instalar.sh" aparelho --atualizar --sem-audio 2>/dev/null; then falhou "--sem-audio aceito com --atualizar"; fi
echo "instalador: ok"
