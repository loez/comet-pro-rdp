#!/bin/sh
# Roda no computador que instalou: remove do Comet o que o instalador e o servidor RDP criaram.
# Pode ser rodado de novo sem problema.
set -eu

uso() {
    cat <<'FIM'
uso: desinstalar.sh [opções] <ip-do-comet>
  -n, --simular              só mostra o que faria; não muda nada
  -y, --sim                  não pede confirmação
      --remover-chave[=ARQ]  remove também a SUA chave SSH do Comet (desligado
                             por padrão). ARQ é a chave pública; sem ele, usa a
                             primeira de ~/.ssh: id_ed25519, id_ecdsa, id_rsa.
                             Se for a única chave do Comet, pede confirmação
                             digitada, mesmo com --sim
  -h, --help                 mostra esta ajuda
FIM
}

erro() {
    echo "desinstalar: $1" >&2
    exit 2
}

host=
simular=0
confirmar=1
remover_chave=0
arquivo_chave=
for a in "$@"; do
    case "$a" in
        -n | --simular) simular=1 ;;
        -y | --sim) confirmar=0 ;;
        --remover-chave) remover_chave=1 ;;
        --remover-chave=*)
            remover_chave=1
            arquivo_chave="${a#*=}"
            # O shell não expande o ~ depois do "=".
            case "$arquivo_chave" in "~/"*) arquivo_chave="$HOME/${arquivo_chave#??}" ;; esac
            ;;
        -h | --help)
            uso
            exit 0
            ;;
        -*) erro "opção desconhecida: $a" ;;
        *)
            [ -z "$host" ] || erro "informe um só endereço"
            host="$a"
            ;;
    esac
done
[ -n "$host" ] || {
    uso >&2
    exit 2
}

chave=
if [ "$remover_chave" = 1 ]; then
    if [ -z "$arquivo_chave" ]; then
        for f in "$HOME/.ssh/id_ed25519.pub" "$HOME/.ssh/id_ecdsa.pub" "$HOME/.ssh/id_rsa.pub"; do
            [ -f "$f" ] && arquivo_chave="$f" && break
        done
    fi
    [ -f "$arquivo_chave" ] || erro "chave pública não encontrada; use --remover-chave=ARQ"
    # Só o corpo em base64 identifica a chave; comentário e opções variam.
    chave="$(awk '{ sub(/\r$/, "") } NR == 1 && $1 ~ /^(ssh-|ecdsa-|sk-)/ { print $2 }' "$arquivo_chave")"
    case "$chave" in
        "" | *[!A-Za-z0-9+/=]*) erro "$arquivo_chave não parece uma chave pública" ;;
    esac
    echo "Chave SSH a remover do Comet: $arquivo_chave"
    ssh-keygen -lf "$arquivo_chave" 2>/dev/null || true
fi

# Roda o roteiro abaixo no Comet. $1: simular | executar
# Ao simular, sai com 3 se a chave a remover for a única do Comet.
no_comet() {
    ssh "root@$host" "sh -s -- $1 $chave" <<'COMET'
set -u
modo="$1"
chave="${2:-}"

BASE=/userdata/rdp
CONF=/etc/kvmd/user/rdp
SCRIPTS=/etc/kvmd/user/scripts
AUTO="$SCRIPTS/S99rdp"
# Cópia que o firmware faz numa atualização e restaura no boot.
COPIA=/userdata/backup_config
CHAVES=/root/.ssh/authorized_keys

existe() { [ -e "$1" ] || [ -L "$1" ]; }

argumento() { # <pid> <posição>
    tr '\0' '\n' 2>/dev/null <"/proc/$1/cmdline" | sed -n "$2p"
}

# O laço do S99rdp que reinicia o servidor.
supervisores() {
    for d in /proc/[0-9]*; do
        pid="${d##*/}"
        case "$(argumento "$pid" 2)" in S99rdp | */S99rdp) ;; *) continue ;; esac
        case "$(argumento "$pid" 3)" in start | restart) echo "$pid" ;; esac
    done
}

# Qualquer executável de dentro da pasta do programa, mesmo já apagado.
servidores() {
    for d in /proc/[0-9]*; do
        case "$(readlink "$d/exe" 2>/dev/null)" in "$BASE"/*) echo "${d##*/}" ;; esac
    done
}

# Só o arecord aberto pelo nosso servidor; o do firmware fica.
capturas() {
    pais=" $(servidores | tr '\n' ' ') "
    for d in /proc/[0-9]*; do
        pid="${d##*/}"
        case "$(argumento "$pid" 1)" in arecord | */arecord) ;; *) continue ;; esac
        pai="$(awk '/^PPid:/ { print $2 }' "$d/status" 2>/dev/null)"
        case "$pais" in *" $pai "*) echo "$pid" ;; esac
    done
}

tem_iptables() { command -v iptables >/dev/null 2>&1; }
regras() { tem_iptables && iptables -S INPUT 2>/dev/null | grep -- '-j RDP_LAN$'; }
cadeia() { tem_iptables && iptables -S RDP_LAN >/dev/null 2>&1; }

caminhos() {
    for c in "$AUTO" "$BASE" "$CONF" /tmp/rdp.log /tmp/rdp.log.1 /var/run/rdp.pid /var/run/rdp.pid.estado /tmp/rdp-pacote \
        /etc/kvmd/user/rdp-S99.novo /etc/kvmd/user/rdp-S99.guarda \
        "$COPIA/user/rdp" "$COPIA/user/scripts/S99rdp"; do
        existe "$c" && echo "$c"
    done
}

arquivos_de_chaves() {
    for f in "$CHAVES" "$COPIA/.ssh/authorized_keys"; do
        [ -f "$f" ] && echo "$f"
    done
}

# O \r é retirado só para comparar (arquivo editado no Windows).
tem_chave() { # <arquivo>
    awk -v k="$chave" '{ sub(/\r$/, "") }
        !/^[ \t]*#/ { for (i = 1; i <= NF; i++) if ($i == k) achou = 1 }
        END { exit !achou }' "$1"
}

# Quantas chaves ficariam no arquivo sem a informada.
outras_chaves() { # <arquivo>
    awk -v k="$chave" '{ sub(/\r$/, "") }
        /^[ \t]*#/ { next }
        {
            e_chave = 0
            for (i = 1; i <= NF; i++) {
                if ($i == k) next
                if ($i ~ /^(ssh-|ecdsa-|sk-)/ && $(i + 1) ~ /^AAAA/) e_chave = 1
            }
            n += e_chave
        }
        END { print n + 0 }' "$1"
}

sobras_da_pasta() { ls -A "$SCRIPTS" 2>/dev/null | grep -vx S99rdp; }

plano() {
    nada=1
    unica=0
    pids="$(echo $(supervisores; servidores; capturas))"
    if [ -n "$pids" ]; then
        echo "  encerrar os processos do servidor RDP (PID $pids)"
        nada=0
    fi
    if [ -n "$(regras)" ] || cadeia; then
        echo "  remover a cadeia iptables RDP_LAN e as regras que apontam para ela"
        nada=0
    fi
    for c in $(caminhos); do
        echo "  apagar $c"
        [ -d "$c" ] && find "$c" -type f | sed 's/^/      /'
        nada=0
    done
    if [ -d "$SCRIPTS" ]; then
        if [ -z "$(sobras_da_pasta)" ]; then
            echo "  apagar a pasta $SCRIPTS (ficará vazia)"
            nada=0
        else
            echo "  manter a pasta $SCRIPTS (há arquivos que não são do projeto)"
        fi
    fi
    if [ -n "$chave" ]; then
        achou=0
        for f in $(arquivos_de_chaves); do
            if tem_chave "$f"; then
                restam="$(outras_chaves "$f")"
                if [ "$restam" = 0 ]; then
                    echo "  remover a sua chave SSH de $f"
                    echo "  ATENÇÃO: ela é a ÚNICA chave desse arquivo. Depois disso o acesso"
                    echo "           SSH ao Comet só será possível por senha."
                    unica=1
                else
                    echo "  remover a sua chave SSH de $f (outras chaves que ficam: $restam)"
                fi
                achou=1
                nada=0
            fi
        done
        [ "$achou" = 1 ] || echo "  a chave informada não está no Comet"
    fi
    [ "$nada" = 0 ] || echo "  nada: não há o que remover"
    [ "$unica" = 0 ] || return 3
}

encerrar() { # <sinal>
    # O supervisor primeiro, para não religar o servidor.
    for p in $(supervisores); do kill "-$1" "$p" 2>/dev/null; done
    # A lista de capturas depende do servidor ainda vivo.
    a="$(capturas)"
    for p in $(servidores) $a; do kill "-$1" "$p" 2>/dev/null; done
}

executar() {
    encerrar TERM
    for _ in 1 2 3 4 5; do
        [ -z "$(supervisores; servidores)" ] && break
        sleep 1
    done
    [ -z "$(supervisores; servidores)" ] || encerrar KILL

    regras | while read -r _ regra; do
        # A separação em palavras é intencional.
        iptables -D $regra
    done
    if cadeia; then
        iptables -F RDP_LAN
        iptables -X RDP_LAN
    fi

    for c in $(caminhos); do
        rm -rf "$c"
    done
    # rmdir só apaga pasta vazia.
    rmdir "$SCRIPTS" 2>/dev/null

    # A chave por último: sem ela não se entra de novo por SSH com chave.
    if [ -n "$chave" ]; then
        for f in $(arquivos_de_chaves); do
            tem_chave "$f" || continue
            novo="$(mktemp)" || continue
            # Regrava no mesmo arquivo para manter dono e permissões.
            awk -v k="$chave" '/^[ \t]*#/ { print; next }
                { linha = $0; sub(/\r$/, "")
                  for (i = 1; i <= NF; i++) if ($i == k) next
                  print linha }' "$f" >"$novo" &&
                cat "$novo" >"$f"
            rm -f "$novo"
        done
    fi
}

conferir() {
    restou=0
    sobra() {
        echo "  SOBROU: $1"
        restou=1
    }
    for c in $(caminhos); do sobra "$c"; done
    pids="$(echo $(supervisores; servidores))"
    [ -z "$pids" ] || sobra "processos $pids"
    [ -z "$(regras)" ] || sobra "regra iptables em INPUT para RDP_LAN"
    ! cadeia || sobra "cadeia iptables RDP_LAN"
    if [ -d "$SCRIPTS" ]; then
        if [ -z "$(ls -A "$SCRIPTS")" ]; then
            sobra "pasta vazia $SCRIPTS"
        else
            echo "  mantido (não é do projeto): $SCRIPTS com" $(ls -A "$SCRIPTS")
        fi
    fi
    if [ -n "$chave" ]; then
        for f in $(arquivos_de_chaves); do
            ! tem_chave "$f" || sobra "a sua chave SSH em $f"
        done
    else
        echo "  mantida: a sua chave SSH (use --remover-chave para tirar)"
    fi
    if command -v netstat >/dev/null 2>&1 && netstat -ltn 2>/dev/null | grep -q ':3389 '; then
        sobra "algo ainda escuta na porta 3389"
    fi
    if [ -e /tmp/need_ustreamer ]; then
        echo "  mantido: /tmp/need_ustreamer (o firmware também usa; some ao reiniciar o Comet)"
    fi
    [ "$restou" = 0 ] && echo "  nenhum resto do projeto encontrado"
    return "$restou"
}

case "$modo" in
    simular) plano ;;
    executar)
        executar
        echo "Conferência:"
        conferir
        ;;
    *) exit 2 ;;
esac
COMET
}

echo "No Comet ($host) será feito:"
unica_chave=0
codigo=0
no_comet simular || codigo=$?
case "$codigo" in
    0) ;;
    3) unica_chave=1 ;;
    *) erro "não foi possível consultar o Comet por SSH; nada foi alterado" ;;
esac

if [ "$simular" = 1 ]; then
    echo "Simulação: nada foi alterado."
    exit 0
fi

if [ "$unica_chave" = 1 ]; then
    # Vale mesmo com --sim.
    printf 'Quem estiver conectado por RDP será desconectado, e o SSH passará a exigir senha.\nDigite REMOVER para continuar: ' >&2
    resposta=
    IFS= read -r resposta || true
    if [ "$resposta" != REMOVER ]; then
        echo "cancelado; nada foi alterado"
        exit 1
    fi
elif [ "$confirmar" = 1 ]; then
    printf 'Continuar? Quem estiver conectado por RDP será desconectado. [s/N] ' >&2
    resposta=
    IFS= read -r resposta || true
    case "$resposta" in
        s | S | sim | SIM | Sim) ;;
        *)
            echo "cancelado; nada foi alterado"
            exit 1
            ;;
    esac
fi

resultado=0
no_comet executar || resultado=$?

cat <<'FIM'

Não foram alterados (são ajustes seus ou do aparelho). Para voltar, se quiser:
  - Ajustes do kvmd feitos a cada conexão (bitrate, zero delay, vídeo WebRTC nativo,
    modo do mouse): reinicie o Comet e escolha o que quiser na interface Web. O
    bitrate de fábrica é 2000 kbps.
  - Nuvem GL: religue na interface Web do Comet, se quiser usá-la de novo.
  - EDID: escolha outro na interface Web do Comet.
  - Layout de teclado do computador controlado: nas configurações de idioma
    dele.
  - Conexão salva no cliente RDP: apague no próprio cliente.
FIM

if [ "$resultado" != 0 ]; then
    echo "desinstalar: ficaram restos ou houve falha; veja acima e rode de novo" >&2
    exit 1
fi
echo "desinstalado"
