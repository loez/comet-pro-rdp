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
falso=
trap '"$RDP_SCRIPTS/S99rdp" stop >/dev/null 2>&1 || true; [ -z "$falso" ] || kill "$falso" 2>/dev/null || true; rm -rf "$T"' EXIT

mkdir -p "$T/bin" "$T/pkg"
cp -R "$origem/deploy" "$T/pkg/"
# Na árvore do código, testa os scripts atuais, e não os da última compilação.
if [ -f "$origem/Cargo.toml" ]; then
    mkdir -p "$T/pkg/deploy/pacote"
    cp "$origem/deploy/S99rdp" "$origem/deploy/remoto.sh" "$T/pkg/deploy/pacote/"
fi
cp "$T/pkg/deploy/pacote/S99rdp" "$T/S99rdp.original"
# Mensagens em português, o firmware testado e um kvmd falso para a senha
# (precisa de python3 e curl).
export RDP_IDIOMA=pt RDP_VERSAO_ARQ="$T/versao" RDP_KVMD_SOCKET="$T/kvmd.sock"
printf 'RK_MODEL=RM10\nRK_VERSION=V1.10.3 release1\n' >"$T/versao"
python3 -I "$(cd "$(dirname "$0")/.." && pwd)/servidor-rdp/tests/kvmd_falso.py" "$RDP_KVMD_SOCKET" "$T/kvmd.log" &
falso=$!
espera=0
until [ -e "$RDP_KVMD_SOCKET" ]; do
    espera=$((espera + 1))
    [ "$espera" -lt 10 ] || { echo "o kvmd falso não subiu" >&2; exit 1; }
    sleep 1
done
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
# cp e mv que falham quando o teste pede: o padrão fica em $T/falha-<nome>.
for c in cp mv; do
    cat >"$T/bin/$c" <<FIM
#!/bin/sh
if [ -f "\$T/falha-$c" ]; then
    case "\$*" in *"\$(cat "\$T/falha-$c")"*) echo "$c: No space left on device" >&2; exit 1 ;; esac
fi
exec $(command -v "$c") "\$@"
FIM
done
# df que informa o disco cheio quando existe $T/disco-cheio.
cat >"$T/bin/df" <<FIM
#!/bin/sh
if [ -f "\$T/disco-cheio" ]; then
    printf 'Filesystem 1024-blocks Used Available Capacity Mounted\nfalso 100 99 1 99%% /\n'
    exit 0
fi
exec $(command -v df) "\$@"
FIM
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
    printf 'senha-de-teste-123\nsenha-de-teste-123\n%s\n' "${senha_do_comet:-certa}" |
        "$T/pkg/deploy/instalar.sh" aparelho "$@"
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
# O serviço religado pela volta precisa continuar obedecendo ao stop: um sinal
# ignorado durante a recuperação seria herdado pelo supervisor.
supervisor="$(cat "$RDP_PID")"
"$RDP_SCRIPTS/S99rdp" stop
if kill -0 "$supervisor" 2>/dev/null; then
    kill -9 "$supervisor"
    falhou "depois da volta, o stop não encerrou o supervisor"
fi
"$RDP_SCRIPTS/S99rdp" start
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
cp "$T/S99rdp.original" "$T/pkg/deploy/pacote/S99rdp"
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

# Falhas no meio do caminho: a versão no ar e a guardada continuam como estavam.
pid_servidor() { read -r pid _ <"$RDP_PID.estado" && echo "$pid"; }
foto() {
    (cd "$T" && soma base/servidor-rdp base/servidor-rdp.anterior base/S99rdp.anterior scripts/S99rdp conf/config conf/senha conf/kvmd-senha)
}
sem_sobras() {
    sobras="$(find "$T" -name '*.novo' -o -name '*.guarda')"
    [ -z "$sobras" ] || falhou "sobraram temporários: $sobras"
}
intacto() { # <descrição>
    foto >"$T/foto.depois"
    diff "$T/foto.antes" "$T/foto.depois" || falhou "$1: os arquivos mudaram"
    "$RDP_SCRIPTS/S99rdp" status >/dev/null || falhou "$1: o serviço ficou parado"
    sem_sobras
}
sem_sobras
cp "$T/S99rdp.original" "$T/pkg/deploy/pacote/S99rdp"
echo "# partida cinco" >>"$T/pkg/deploy/pacote/S99rdp"
bom 5
printf '#!/bin/sh\n# versao guardada\n' >"$RDP_BASE/servidor-rdp.anterior"
chmod 700 "$RDP_BASE/servidor-rdp.anterior"
foto >"$T/foto.antes"

# Antes de parar o serviço: o mesmo processo continua no ar.
pid="$(pid_servidor)"
: >"$T/disco-cheio"
if atualizar 2>"$T/erro"; then falhou "atualizou sem espaço"; fi
grep -q "sem espaço" "$T/erro" || falhou "sem aviso de falta de espaço"
intacto "sem espaço"
rm "$T/disco-cheio"
for alvo in servidor-rdp.novo S99.novo S99rdp.guarda; do
    echo "$alvo" >"$T/falha-cp"
    if atualizar 2>"$T/erro"; then falhou "atualizou apesar da falha ao copiar $alvo"; fi
    intacto "cópia de $alvo"
done
echo "S99.novo" >"$T/falha-cp"
if reverter 2>"$T/erro"; then falhou "reverteu apesar da falha ao copiar"; fi
intacto "cópia ao reverter"
rm "$T/falha-cp"
[ "$(pid_servidor)" = "$pid" ] || falhou "uma falha na preparação parou o serviço"

# Depois de parar: a versão que estava no ar é religada.
for alvo in servidor-rdp.novo S99.novo config.novo; do
    echo "$alvo" >"$T/falha-mv"
    if instalar tls 2>"$T/erro"; then falhou "instalou apesar da falha ao mover $alvo"; fi
    grep -q "versão anterior do programa foi restaurada" "$T/erro" || falhou "$alvo: sem aviso da restauração"
    intacto "troca de $alvo"
done
echo "S99.novo" >"$T/falha-mv"
if reverter 2>"$T/erro"; then falhou "reverteu apesar da falha ao mover"; fi
intacto "troca ao reverter"
rm "$T/falha-mv"

# Interrompida com o serviço parado.
printf '#!/bin/sh\nkill -TERM $PPID\n' >"$T/pkg/deploy/pacote/S99rdp"
(cd "$T/pkg/deploy/pacote" && soma servidor-rdp S99rdp remoto.sh >SHA256SUMS)
if atualizar 2>"$T/erro"; then falhou "uma atualização interrompida foi aceita"; fi
intacto "interrupção"

# Uma versão nova que não sobe não apaga a guardada nem deixa a configuração nova.
cp "$T/S99rdp.original" "$T/pkg/deploy/pacote/S99rdp"
empacotar 'exit 1'
if instalar tls 2>"$T/erro"; then falhou "um servidor que não sobe foi aceito no modo tls"; fi
intacto "versão que não sobe"

# status: servidor no ar, caído em loop e serviço parado.
"$RDP_SCRIPTS/S99rdp" status >"$T/status" || falhou "status com o servidor no ar"
grep -q "PID $(pid_servidor), no ar há" "$T/status" || falhou "status sem o PID e o tempo"
grep -q "último código de saída: nenhum" "$T/status" || falhou "status sem o último código"
"$RDP_SCRIPTS/S99rdp" stop
printf '#!/bin/sh\nexit 7\n' >"$RDP_BASE/servidor-rdp"
RDP_ESPERA=1 "$RDP_SCRIPTS/S99rdp" start
espera=0
codigo=0
until grep -q "LOOP DE QUEDA" "$T/status"; do
    espera=$((espera + 1))
    [ "$espera" -lt 30 ] || falhou "o loop de queda não foi apontado"
    sleep 1
    codigo=0
    "$RDP_SCRIPTS/S99rdp" status >"$T/status" || codigo=$?
done
[ "$codigo" = 3 ] || falhou "status em loop saiu com $codigo"
grep -q "último código de saída: 7" "$T/status" || falhou "status sem o código 7"
"$RDP_SCRIPTS/S99rdp" stop
codigo=0
"$RDP_SCRIPTS/S99rdp" status >"$T/status" || codigo=$?
[ "$codigo" = 1 ] && grep -qx parado "$T/status" || falhou "status com o serviço parado"

# Senha errada do Comet, firmware não testado e inglês: nada muda no aparelho.
bom 6
cp -R "$RDP_CONF" "$T/conf.senha"
for caso in "errada:recusou essa senha" "bloqueado:excesso de tentativas" "doispassos:dois passos"; do
    # Em subshell: no modo POSIX, a atribuição antes de uma função continua valendo.
    if (senha_do_comet="${caso%%:*}" && instalar nla) 2>"$T/erro"; then falhou "instalou com a senha ${caso%%:*}"; fi
    grep -q "${caso#*:}" "$T/erro" || falhou "sem aviso para a senha ${caso%%:*}"
    ! grep -q "versao 6" "$RDP_BASE/servidor-rdp" || falhou "trocou o binário com a senha ${caso%%:*}"
    diff -r "$T/conf.senha" "$RDP_CONF" || falhou "mexeu na configuração com a senha ${caso%%:*}"
    [ ! -e "$T/remoto" ] || falhou "deixou arquivos temporários"
done
if (export RDP_IDIOMA=en && senha_do_comet=errada && instalar nla) 2>"$T/erro"; then falhou "instalou com a senha errada (en)"; fi
grep -q "rejected that password" "$T/erro" || falhou "sem a mensagem em inglês"
grep -q "New RDP password" "$T/erro" || falhou "sem a pergunta em inglês"

# false em two_step_required não é dois passos.
(senha_do_comet=semdoispassos && instalar nla) >/dev/null 2>"$T/erro" || falhou "recusou two_step_required false"

# Formatos do /etc/version aceitos sem perguntar, e um que não se lê.
for linha in 'RK_VERSION="V1.10.3 release1"' 'RK_VERSION = 1.10.3' 'RK_VERSION=V1.10.3-release1'; do
    printf '%s\n' "$linha" >"$T/versao"
    instalar tls >/dev/null 2>"$T/erro" || falhou "firmware recusado: $linha"
done
printf 'RK_VERSION=V1.10.30\n' >"$T/versao"
if instalar tls >/dev/null 2>"$T/erro"; then falhou "aceitou o firmware 1.10.30"; fi
printf 'outra coisa\n' >"$T/versao"
if instalar tls >/dev/null 2>"$T/erro"; then falhou "instalou sem saber o firmware"; fi
grep -q "não deu para ler a versão" "$T/erro" || falhou "sem aviso de versão ilegível"

printf 'RK_VERSION=V1.11.0 release1\n' >"$T/versao"
if instalar tls 2>"$T/erro"; then falhou "instalou num firmware não testado sem confirmação"; fi
grep -q "V1.11.0 release1" "$T/erro" || falhou "sem aviso do firmware"
[ ! -e "$T/remoto" ] || falhou "copiou arquivos para um firmware não confirmado"
if atualizar 2>"$T/erro"; then falhou "atualizou num firmware não testado sem confirmação"; fi
instalar tls --aceitar-firmware 2>/dev/null || falhou "--aceitar-firmware"
# Duas vezes: a versão guardada passa a ser uma que sobe.
instalar tls --aceitar-firmware >/dev/null 2>&1 || falhou "--aceitar-firmware ao reinstalar"
reverter >/dev/null || falhou "reverter não depende do firmware"
printf 'RK_VERSION=V1.10.3 release1\n' >"$T/versao"

bom 0
instalar nla --sem-audio || falhou "instalação sem áudio"
if grep -q "^audio" "$RDP_CONF/config"; then falhou "--sem-audio gravou a linha de áudio"; fi
if "$T/pkg/deploy/instalar.sh" aparelho --atualizar --sem-audio 2>/dev/null; then falhou "--sem-audio aceito com --atualizar"; fi
# pendrive.sh: a imagem chega inteira ao kvmd e é conectada como CD.
printf 'conteudo\n' >"$T/arquivo.txt"
if command -v hdiutil >/dev/null 2>&1 || command -v xorriso >/dev/null 2>&1 || command -v genisoimage >/dev/null 2>&1; then
    : >"$T/kvmd.log"
    echo certa | "$T/pkg/deploy/pendrive.sh" aparelho "$T/arquivo.txt" >/dev/null 2>&1 || falhou "pendrive.sh"
    grep '/msd/write' "$T/kvmd.log" | grep -qv '"bytes": 0' || falhou "a imagem não chegou ao kvmd"
    grep -q '"cdrom": "1"' "$T/kvmd.log" || falhou "a imagem não foi escolhida como CD"
    [ "$(grep -c '"connected": "1"' "$T/kvmd.log")" = 1 ] || falhou "o drive não foi conectado"
fi
controle() { curl -s --max-time 5 --unix-socket "$RDP_KVMD_SOCKET" -X POST "http://localhost/_/$1" >/dev/null; }
pendrive() { echo certa | "$T/pkg/deploy/pendrive.sh" "$@"; }
if command -v hdiutil >/dev/null 2>&1 || command -v xorriso >/dev/null 2>&1 || command -v genisoimage >/dev/null 2>&1; then
    # Pasta com barra no fim vai como pasta; dois itens de mesmo nome, não.
    mkdir -p "$T/a/pasta" "$T/b/pasta"
    printf 'x\n' >"$T/a/pasta/um.txt"
    if pendrive aparelho "$T/a/pasta/" "$T/b/pasta" >/dev/null 2>"$T/erro"; then falhou "pendrive.sh aceitou nomes repetidos"; fi
    grep -q "dois itens com o nome 'pasta'" "$T/erro" || falhou "pendrive.sh sem aviso de nome repetido"
    if pendrive aparelho "$T/a/pasta/." >/dev/null 2>&1; then falhou "pendrive.sh aceitou '.'"; fi
    # Falta de espaço e outra falha têm mensagens diferentes.
    controle "msd_falha?codigo=507"
    if pendrive aparelho "$T/arquivo.txt" >/dev/null 2>"$T/erro"; then falhou "pendrive.sh ignorou o 507"; fi
    grep -q "sem espaço no Comet" "$T/erro" || falhou "pendrive.sh sem aviso de falta de espaço"
    controle "msd_falha?codigo=500"
    if pendrive aparelho "$T/arquivo.txt" >/dev/null 2>"$T/erro"; then falhou "pendrive.sh ignorou o 500"; fi
    grep -q "HTTP 500" "$T/erro" && ! grep -q "sem espaço" "$T/erro" || falhou "pendrive.sh culpou o espaço pelo 500"
    # O token invalidado no meio do envio: entra de novo e conclui.
    : >"$T/kvmd.log"
    controle expirar
    pendrive aparelho "$T/arquivo.txt" >/dev/null 2>"$T/erro" || falhou "pendrive.sh não entrou de novo"
    [ "$(grep -c '"tipo": "login"' "$T/kvmd.log")" = 2 ] || falhou "pendrive.sh: esperava um segundo login"
fi
# Outra mídia conectada não é tocada.
controle "msd_conectada?imagem=instalador.iso"
: >"$T/kvmd.log"
if pendrive --ejetar aparelho >/dev/null 2>"$T/erro"; then falhou "--ejetar disse sucesso com outra mídia"; fi
grep -q "outra mídia" "$T/erro" || falhou "--ejetar sem aviso de outra mídia"
! grep -q '/msd/' "$T/kvmd.log" || falhou "--ejetar mexeu em outra mídia"
# Solta, ela fica; a imagem do script é apagada, e da segunda vez não há nada.
curl -s --max-time 5 --unix-socket "$RDP_KVMD_SOCKET" -H 'X-Real-IP: 127.0.0.1' --data 'user=admin&passwd=certa' \
    http://localhost/auth/login | sed -n 's/.*"token": *"\([^"]*\)".*/\1/p' >"$T/token"
curl -s --max-time 5 --unix-socket "$RDP_KVMD_SOCKET" -H "Token: $(cat "$T/token")" -X POST \
    "http://localhost/msd/set_connected?connected=0" >/dev/null

: >"$T/kvmd.log"
if echo errada | "$T/pkg/deploy/pendrive.sh" --ejetar aparelho >/dev/null 2>"$T/erro"; then falhou "pendrive.sh aceitou a senha errada"; fi
grep -q "recusou o login" "$T/erro" || falhou "pendrive.sh sem aviso de senha errada"
! grep -q '/msd/' "$T/kvmd.log" || falhou "pendrive.sh mexeu na mídia sem login"
echo certa | "$T/pkg/deploy/pendrive.sh" --ejetar aparelho >/dev/null || falhou "pendrive.sh --ejetar"
if command -v hdiutil >/dev/null 2>&1 || command -v xorriso >/dev/null 2>&1 || command -v genisoimage >/dev/null 2>&1; then
    grep -q '/msd/remove' "$T/kvmd.log" || falhou "--ejetar não apagou a imagem"
fi
pendrive --ejetar aparelho >"$T/erro" || falhou "--ejetar sem nada"
grep -q "nada a ejetar" "$T/erro" || falhou "--ejetar disse que apagou sem haver imagem"
echo "instalador: ok"
