[English](README.md) | **Português (Brasil)**

# Servidor RDP para o GL.iNet Comet Pro

Um pequeno servidor RDP que roda **dentro** do KVM GL.iNet Comet Pro (GL-RM10),
para você usar o computador ligado a ele por um cliente RDP, no lugar da
interface Web. Ele repassa o H.264 que o aparelho já produz, sem recodificar, e
envia teclado e mouse ao `kvmd`, o serviço de KVM do aparelho.

> [!WARNING]
> **Experimental.** Testado em **um único** Comet Pro (firmware 1.10.3, modo NLA,
> 1080p60). O serviço roda como **root** e dá controle total do computador ligado
> ao Comet. O código não passou por auditoria de segurança independente.
> [Faça um backup do aparelho](#antes-faça-backup-da-partição-factory) antes de
> instalar. Use por sua conta e risco; não há garantia.

Este é um projeto independente, **sem vínculo com a GL.iNet** e sem o endosso
dela.

## O que funciona e o que não

Confirmado no aparelho:

- Vídeo (1080p60), teclado e mouse.
- Colar texto do cliente (foi testado um link).

Implementado, mas **não confirmado**:

- Áudio: o servidor envia, mas o som no cliente não foi conferido.
- Modo TLS (só o NLA foi usado no aparelho).
- Acesso pelo Tailscale do Comet de fora de casa.
- Acrescentado na v0.4.0 e nunca usado no aparelho: a reconexão sozinha
  depois de uma queda de rede, a tela de "sem sinal", o bitrate adaptativo,
  `€ ° § ¿` na colagem, o Wake-on-LAN, o drive USB virtual e as conferências do
  instalador.

Não há suporte a:

- Copiar do computador controlado para o cliente.
- Arrastar ou colar arquivos no cliente RDP (há outro caminho em
  [Enviar arquivos](#enviar-arquivos-drive-virtual)).
- Mudar a resolução da tela remota conforme a janela do cliente: a imagem tem a
  resolução que o computador controlado gera.
- Mais de uma sessão por vez.

## Compatibilidade de clientes

O cliente precisa aceitar H.264 (AVC420) no canal gráfico do RDP. Quem não
aceita é desconectado.

| Cliente | Imagem | Teclado e mouse | Colar texto | Observações |
|---|---|---|---|---|
| Windows App no macOS | sim | sim | sim (um link) | NLA. O login **ainda não foi reconfirmado** depois da última atualização de segurança. |
| `mstsc` (Área de Trabalho Remota do Windows) | sim | sim | sim | Usado em 25/12/2026. |
| Windows App no Android | **não** | **não** | **não** | Não aceita H.264, e o servidor desconecta. |
| Qualquer outro cliente | não testado | não testado | não testado | |

| Aparelho | Situação |
|---|---|
| Comet Pro (GL-RM10), firmware 1.10.3 | Testado, numa única unidade. |
| Comet Pro, firmware 1.11.0 (em teste pela GL.iNet) | Não testado. O instalador pergunta antes de seguir. |
| Outros KVMs da GL.iNet | Não testados, e não se espera que funcionem sem mudanças. |

## Requisitos

**No Comet Pro**

- Firmware 1.10.3 (o único testado). Em outra versão o instalador avisa e pede
  para digitar `SIM`, ou que se passe `--aceitar-firmware`.
- Acesso SSH como `root` com a sua chave em `/root/.ssh/authorized_keys`.
- Login em dois passos desligado: o serviço não consegue concluí-lo.

**No computador que instala** (testado só em macOS)

- `ssh` e `scp` (o instalador usa `scp -O`, presente no OpenSSH recente).
- `shasum` ou `sha256sum`.
- Só para instalar a partir do código: Rust 1.94 ou mais novo via `rustup`, com o
  alvo `aarch64-unknown-linux-musl`, além de `zig` e `cargo-zigbuild`.

**Linux e Windows:** os scripts foram feitos para funcionar no Linux e, no
Windows, dentro do [WSL](https://learn.microsoft.com/pt-br/windows/wsl/), mas
**nenhum dos dois foi testado com um aparelho real**. No Windows, rode tudo no
terminal do WSL: deixe os arquivos no sistema de arquivos do Linux (por exemplo
em `~`, não em `/mnt/c`) e use uma chave SSH criada dentro do WSL. PowerShell e
`cmd` não são suportados. Nos comandos abaixo, use `sha256sum` onde aparecer
`shasum -a 256`.

**No computador controlado**

- Saída em 1080p60 (no Comet, EDID "1920x1080/ASUS/60Hz").
- Se as cores saírem lavadas, configure a saída para RGB completo (0-255).

## Instalação

### A partir de uma Release (sem precisar de Rust)

Baixe o `comet-pro-rdp-<versão>.tar.gz` e o `.sha256` em
[Releases](https://github.com/loez/comet-pro-rdp/releases) e rode:

```sh
shasum -a 256 -c comet-pro-rdp-<versão>.tar.gz.sha256
tar -xzf comet-pro-rdp-<versão>.tar.gz && cd comet-pro-rdp-<versão>
ssh-copy-id root@<ip-do-comet>
./deploy/instalar.sh <ip-do-comet>
```

Faça o backup do aparelho antes. Os argumentos e as senhas pedidas são os mesmos
descritos abaixo.

### A partir do código

1. [Faça o backup da partição `factory`](#antes-faça-backup-da-partição-factory).
2. Instale as ferramentas de compilação:

   ```sh
   rustup target add aarch64-unknown-linux-musl
   cargo install cargo-zigbuild    # e instale o zig, ex.: brew install zig
   ```

3. Copie a sua chave SSH para o Comet:

   ```sh
   ssh-copy-id root@<ip-do-comet>
   ```

4. Na raiz deste repositório, rode o instalador:

   ```sh
   ./servidor-rdp/deploy/instalar.sh <ip-do-comet>              # NLA, teclado us-intl
   ./servidor-rdp/deploy/instalar.sh <ip-do-comet> nla abnt2    # NLA, teclado ABNT2
   ./servidor-rdp/deploy/instalar.sh <ip-do-comet> --sem-audio # sem o áudio do computador controlado
   ./servidor-rdp/deploy/instalar.sh <ip-do-comet> tls          # modo TLS
   ```

   O script compila um binário estático, copia para o Comet e inicia o serviço,
   que também volta a iniciar quando o aparelho é ligado. No modo NLA ele pede,
   nesta ordem, uma senha nova para o RDP (duas vezes, com 12 caracteres ou
   mais) e a senha atual do `admin` do Comet, conferida no aparelho antes de
   qualquer mudança. As mensagens saem em português quando o sistema está em
   português e em inglês nos outros casos (`RDP_IDIOMA=pt` ou `en` força um).

5. No cliente RDP, conecte em `<ip-do-comet>` (porta 3389). O certificado é
   autoassinado, então o cliente vai avisar.

Rodar o instalador de novo substitui o programa e a configuração.

## Atualização

Para receber uma versão nova sem digitar senhas nem perder os ajustes:

```sh
./deploy/instalar.sh --atualizar <ip-do-comet>               # no pacote da Release nova
./servidor-rdp/deploy/instalar.sh --atualizar <ip-do-comet>  # a partir do código
```

Troca só o programa e o script de partida; a configuração e as senhas ficam como
estão. Os arquivos novos são preparados antes de o serviço parar, então um disco
cheio não muda nada; se a versão nova não subir, ou algo falhar no caminho, a
anterior volta a rodar. Se não houver instalação no aparelho, avisa e não muda
nada. `--help` lista as opções.

Para voltar à versão que estava no aparelho antes da última atualização:

```sh
./deploy/instalar.sh --reverter <ip-do-comet>               # no pacote da Release
./servidor-rdp/deploy/instalar.sh --reverter <ip-do-comet>  # a partir do código
```

Restaura o programa e o script de partida guardados pela última atualização ou
reinstalação; a configuração e as senhas ficam como estão. A versão que estava no
ar passa a ser a guardada (rodar de novo desfaz a volta) e é restaurada sozinha se
a antiga não subir. Se nenhuma versão anterior foi guardada, avisa e não muda nada.

Como a configuração fica, uma versão anterior pode recusar o que não conhece:
antes de reverter, apague de `/etc/kvmd/user/rdp/config` as linhas `colar` e
`zero-delay` e troque `teclado = auto` por `us-intl` ou `abnt2`. Reinstalar sem
`--atualizar` grava a configuração de novo: as linhas postas à mão se perdem.

> [!IMPORTANT]
> **Uma atualização de firmware do Comet pode apagar a instalação** (e a sua chave
> SSH). Depois de atualizar o firmware, confira o serviço (veja
> [Diagnóstico](#diagnóstico)). Se ele tiver sumido, rode o instalador de novo;
> o `--atualizar` só funciona se a configuração tiver sobrevivido.

## Uso

### Modos de login

| Modo | Usuário no cliente | Fica gravado no aparelho |
|---|---|---|
| `nla` (padrão) | `comet`, com a senha do RDP | a senha do RDP e a senha do `admin` do Comet, em arquivos que só o `root` lê |
| `tls` (não testado) | `admin`, com a senha do Comet | nenhuma senha |

No firmware testado, a senha do `admin` do Comet também é a do `root`. No modo
NLA, reinstale depois de trocá-la.

### Um segundo cliente

Há uma sessão por vez.

- No modo `nla`, um segundo cliente que fizer login **assume a sessão**: o atual
  é avisado de que outra conexão o substituiu, e as teclas e os botões do mouse
  que ele segurava são soltos. Senha errada ou conexão incompleta não afetam a
  sessão atual.
- Com uma sessão em andamento, o recém-chegado tem 10 segundos para concluir o
  login, contando o tempo de digitar a senha: salve-a no cliente.
- Para dois clientes com reconexão automática não ficarem tomando a sessão um do
  outro, o endereço que acabou de perdê-la é ignorado enquanto insistir a menos
  de 5 segundos, por no máximo 30 segundos. Vale também para outro cliente no
  mesmo endereço. Feche o antigo, espere alguns segundos e conecte de novo.
- No modo `tls`, o segundo cliente espera o primeiro sair, porque a senha só é
  conferida depois que a conexão já virou a sessão.

### Atalhos

| Teclas | Efeito |
|---|---|
| Ctrl+Alt+Insert ou Ctrl+Alt+Shift+V | Digita no computador controlado o texto copiado no cliente |
| Ctrl+Alt+End | Envia Delete (para fazer Ctrl+Alt+Del) |

A colagem é uma digitação simulada, não uma área de transferência de verdade: só
texto puro, até 4096 bytes (UTF-8). Texto maior é ignorado por inteiro. Roda uma
colagem por vez: repita o atalho para cancelar. Caracteres que não dá para
digitar ficam de fora, e o log diz quantos. Com `us-intl`, `€ ° § ¿` são
digitados com AltGr; o `abnt2` tem `°` e `§`, mas não tem tecla para `€` nem
`¿`.

### Colar com Ctrl+V

Com `colar = ctrl-v` em `/etc/kvmd/user/rdp/config` (e o serviço reiniciado), o
Ctrl+V também cola o texto do seu computador. Vale a última cópia: se você
copiou no seu computador, o texto é digitado; se usou Ctrl+C ou Ctrl+X dentro
da sessão, o Ctrl+V cola o do computador controlado. Copiar lá pelo botão
direito não é percebido.

- O que já estava copiado antes de conectar não conta para o Ctrl+V: cole com
  Ctrl+Alt+Insert (ou Ctrl+Alt+Shift+V), ou copie outro texto.
- Copiar de novo o mesmo texto que o anterior não conta como cópia nova, nem o
  que já estava copiado ao conectar. Se o Ctrl+V colar o do computador
  controlado, use Ctrl+Alt+Insert ou copie antes um texto diferente.
- Texto acima de 4096 bytes: o Ctrl+V não cola nada, e o log avisa. Depois de
  copiar uma imagem ou um arquivo, que não são transferidos, o Ctrl+V vai para o
  computador controlado.
- Enquanto o texto é digitado, o Ctrl não chega ao computador controlado, e as
  teclas apertadas com ele são ignoradas; Ctrl+V ou Ctrl+Alt+Insert cancelam.

### Zero delay

A cada conexão o servidor liga o ajuste `zero_delay` do streamer (a "resposta
rápida" da interface Web, em oposição à "exibição suave"). Para desativar, ponha
`zero-delay = nao` em `/etc/kvmd/user/rdp/config` (o padrão é `sim`) e reinicie o
serviço (`/etc/kvmd/user/scripts/S99rdp restart`).

- O ajuste é do aparelho: vale também para a interface Web do Comet, e continua
  depois que você desconecta, até o Comet reiniciar. Uma escolha feita na Web
  vale até a próxima conexão RDP.
- Quando o valor muda, o `kvmd` reinicia o streamer e o vídeo pisca uma vez. No
  Comet Pro de fábrica ele vem desligado, então espere isso na primeira conexão
  depois de cada boot. Com o valor já igual, nada acontece.
- O efeito (latência ganha, fluidez perdida) não foi medido.
- Versões anteriores do servidor recusam a chave: apague a linha antes de usar
  `--reverter`.

### Layout de teclado

O terceiro argumento do instalador diz ao servidor qual layout o **computador
controlado** usa. Se não bater, o texto colado sai trocado.

- `us-intl` (padrão do instalador): "Estados Unidos (Internacional)" do Windows.
- `abnt2`: ABNT2 brasileiro.
- `auto`: usa o layout que o seu cliente RDP informa a cada conexão (português
  do Brasil: ABNT2; inglês dos EUA: US-Internacional; outro: US-Internacional).
  Só funciona se o computador controlado estiver com o mesmo layout do seu.

Não há outros layouts. A mesma opção vale para o texto que o cliente envia como
caracteres Unicode (como fazem alguns teclados virtuais).

### Ajustes opcionais

Acrescente em `/etc/kvmd/user/rdp/config` e reinicie o serviço. Versões
anteriores recusam chaves que não conhecem: apague as linhas antes de usar
`--reverter`.

| Linha | Padrão | Efeito |
|---|---|---|
| `bitrate-adaptativo = sim` | `nao` | Baixa o bitrate do vídeo quando a rede não dá conta e sobe de novo depois, sem passar de `bitrate` nem descer de 2000 kbps. Ao desconectar, volta o valor configurado. |
| `aviso-sem-sinal = nao` | `sim` | Desliga a tela de "sem sinal de vídeo", que aparece quando o `kvmd` informa falta de sinal e não chega quadro por 3 segundos. |
| `reconectar = nao` | `sim` | Desliga a reconexão automática. Com ela (só no modo NLA), o cliente volta sozinho depois de uma queda de rede, em vez de mostrar erro. Porém, um cliente que foi substituído enquanto estava sem rede pode voltar com a senha salva e derrubar quem assumiu; `reconectar = nao` evita. |
| `acordar = aa:bb:cc:dd:ee:ff` | nenhum | Manda Wake-on-LAN para esses endereços (separados por espaço) quando uma sessão começa. O computador precisa estar com o Wake-on-LAN ligado e na rede do Comet. |

### Enviar arquivos (drive virtual)

O `pendrive.sh` põe os arquivos numa imagem de disco, envia ao Comet por SSH e a
conecta ao computador controlado como um drive de CD/DVD somente de leitura:

```sh
./deploy/pendrive.sh <ip-do-comet> relatorio.pdf instaladores/   # no pacote da Release
./deploy/pendrive.sh --ejetar <ip-do-comet>                      # desconecta e apaga
```

A partir do código é `./servidor-rdp/deploy/pendrive.sh`. Ele pede a senha do
`admin` do Comet, precisa de `hdiutil` (macOS), `xorriso` ou `genisoimage`, e
o envio toma o lugar do que estiver conectado em Virtual Media na interface Web
(o `--ejetar` não mexe em mídia que não seja a dele). Vai só
do seu computador para o controlado.

### Diagnóstico

No Comet:

```sh
/etc/kvmd/user/scripts/S99rdp status     # também: restart, stop
cat /tmp/rdp.log
/userdata/rdp/servidor-rdp --version    # versão instalada
```

O `status` mostra o PID do servidor, há quanto tempo está no ar e o último código
de saída, e avisa quando o servidor está em loop de queda (três execuções
seguidas com menos de um minuto). Sai com 0 com o servidor no ar, 1 com o serviço
parado e 3 com o servidor caído ou em loop.

Se o certificado ou a chave estiverem vazios, cortados ou não formarem um par, o
servidor cria outro par ao partir e guarda os antigos como `*.pem.invalido`; o
cliente vai pedir para confiar no certificado novo. Um par válido nunca é trocado.

O log se perde quando o Comet é reiniciado.

- **Desconecta logo depois de conectar:** veja o log. Causas comuns são um
  cliente sem H.264 ou a senha do Comet errada gravada no modo NLA.
- **Sem imagem:** confira se a interface Web não trocou o vídeo para H.265; o
  servidor precisa de H.264.

## Antes: faça backup da partição factory

A partição `factory` tem dados únicos do seu aparelho (MAC, número de série,
certificado) e **não vem no firmware oficial**. Copie ao menos ela e confira:

```sh
# confirme que mmcblk0p9 é a "factory" antes de copiar
ssh root@<ip-do-comet> 'grep PARTNAME /sys/class/block/mmcblk0p9/uevent'
ssh root@<ip-do-comet> 'dd if=/dev/mmcblk0p9 bs=64k' > factory.img
# as duas somas precisam ser iguais
ssh root@<ip-do-comet> 'sha256sum /dev/mmcblk0p9'; shasum -a 256 factory.img
```

O arquivo contém segredos: guarde cifrado e **nunca o publique**.

## Backup completo do aparelho

Recomendado antes de instalar qualquer coisa. Só **lê** do Comet e leva poucos
minutos na rede local (cerca de 2,5 GB). Feche a interface Web antes.

Vale para o **RM10 (Comet Pro) com firmware 1.10.3**. Confira o primeiro comando:
continue só se ele mostrar `4816896` / `factory` e `4818944` / `media`. Outros
modelos e versões podem ter outra tabela.

```sh
mkdir -p comet-backup && cd comet-backup && chmod 700 . && umask 077
IP=<ip-do-comet>

# 1) confira a tabela de partições
ssh root@$IP 'for p in /sys/class/block/mmcblk0p9 /sys/class/block/mmcblk0p10; do cat $p/start; grep PARTNAME $p/uevent; done'

# 2) copie
ssh root@$IP 'sync; dd if=/dev/mmcblk0 bs=1M count=2353' > emmc_start.img
ssh root@$IP 'dd if=/dev/mmcblk0p9 bs=64k' > factory.img
ssh root@$IP 'dd if=/dev/mmcblk0boot0 bs=1M' > boot0.img
ssh root@$IP 'dd if=/dev/mmcblk0boot1 bs=1M' > boot1.img
ssh root@$IP 'tar -C /userdata --exclude=./media -czf - .' > userdata_files.tar.gz

# 3) confira: as três primeiras somas precisam ser iguais
ssh root@$IP 'sha256sum /dev/mmcblk0p9'; shasum -a 256 factory.img
dd if=emmc_start.img bs=1048576 skip=2352 count=1 2>/dev/null | shasum -a 256
ls -l emmc_start.img          # 2467299328 bytes
tar -tzf userdata_files.tar.gz > /dev/null && echo ok
shasum -a 256 *.img *.tar.gz > SHA256SUMS
```

- `emmc_start.img` contém tudo até a partição `media`: tabela de partições,
  carregadores, sistema, dados e `factory`.
- A `media` (suas imagens ISO, cerca de 27 GB) não entra; copie esses arquivos à
  parte se precisar.
- A `userdata` está em uso durante a cópia, por isso o arquivo compactado
  complementa a imagem bruta.
- Os arquivos contêm senhas, chaves e segredos do aparelho. Guarde cifrados,
  tenha uma segunda cópia em outro lugar e **nunca os publique**.
- **A restauração nunca foi testada por este projeto.** Para recuperar um
  aparelho, comece pela
  [recuperação por U-Boot](https://docs.gl-inet.com/kvm/en/faq/how_to_unbrick_kvm_via_u-boot/)
  oficial da GL.iNet. Gravar imagens na eMMC à mão pode inutilizar o aparelho.
  Não use o modo Loader para ler o backup: ele pode devolver dados inválidos sem
  nenhum erro.

## Desinstalar

Na pasta do pacote da Release:

```sh
./deploy/desinstalar.sh --simular <ip-do-comet>        # só mostra
./deploy/desinstalar.sh <ip-do-comet>                  # pergunta e remove
./deploy/desinstalar.sh --sim <ip-do-comet>            # sem perguntar
./deploy/desinstalar.sh --remover-chave <ip-do-comet>  # tira também a sua chave SSH
```

A partir do código, o script é `./servidor-rdp/deploy/desinstalar.sh`, com as
mesmas opções.

Encerra o servidor, remove do Comet o que este projeto criou (programa,
configuração, senhas, certificado, script de início automático, regras de
firewall, temporários) e informa o que tiver sobrado.

A sua chave SSH fica, a menos que você use `--remover-chave`. Se ela for a única
do aparelho, o script avisa e exige confirmação digitada; depois disso o acesso
SSH passa a ser só por senha.

Não é desfeito: os ajustes do `kvmd` feitos a cada conexão (modo do mouse, vídeo
WebRTC, bitrate, zero delay; reinicie o Comet e ajuste na interface Web, sendo 2000 kbps o
bitrate de fábrica), o EDID que você tiver escolhido e o layout de teclado do
computador controlado. Detalhes:
[servidor-rdp/LEIAME.md](https://github.com/loez/comet-pro-rdp/blob/main/servidor-rdp/LEIAME.md#desinstalar).

## Segurança

- **Não exponha a porta 3389 à Internet.** Use na rede local ou pelo Tailscale.
  O script de inicialização usa `iptables` para aceitar só redes privadas e o
  Tailscale.
- No modo NLA, as senhas ficam gravadas no aparelho em texto puro, legíveis só
  pelo `root`. O modo TLS não grava senha.
- O certificado é autoassinado: o cliente não tem como verificar a identidade do
  servidor na primeira conexão.
- Há limite de tentativas: 5 falhas em 10 minutos bloqueiam um endereço por 10
  minutos, e 30 no total bloqueiam todos. Quem já está na sua rede pode usar
  isso para impedir o seu acesso por um tempo. Desistir da conexão antes de
  enviar a senha não conta. As conexões de um endereço que ainda estão fazendo
  login contam nas 5 dele até terminarem.
- Use no RDP uma senha que não seja usada em nenhum outro lugar.
- Achou uma falha? Relate em particular: veja [SECURITY.md](https://github.com/loez/comet-pro-rdp/blob/main/SECURITY.md#português).

## Limitações conhecidas

- No Windows App do Mac, as cores saturadas saem um pouco diferentes: ele parece
  decodificar como BT.601 um vídeo que é BT.709. Na interface Web estão certas.
- O prazo para se autenticar é de 45 segundos, ou 10 com uma sessão em
  andamento. No modo `tls`, uma conexão ociosa pode ocupar a única vaga por
  esses 45 segundos.
- Se o cliente ficar uns 2,5 segundos sem dar sinal com uma tecla ou botão do
  mouse apertado (rede engasgada), tudo é solto no computador controlado, e a
  sessão continua. Para seguir segurando é preciso apertar de novo (nas teclas
  comuns, a repetição do cliente faz isso). Por um proxy ou VPN que confirme o
  TCP no lugar do cliente, a parada não é percebida.
- Se a rede do cliente cair por mais de uns 20 a 30 segundos, a sessão é
  encerrada e é preciso reconectar (no modo NLA o cliente tenta sozinho).
- Numa rede mais lenta que o bitrate do vídeo, a imagem pula, a menos que se
  ligue `bitrate-adaptativo = sim`. Com `bitrate` na configuração, ele é
  reaplicado quando o sinal de vídeo volta, por cima de uma escolha feita na
  interface Web.
- Uma dependência (`picky-krb`) vai como cópia corrigida em
  `servidor-rdp/vendor/` até sair uma versão com a correção.
- Se o `iptables` faltar ou falhar, o serviço sobe mesmo assim, sem o filtro.

## Desenvolvimento

O código está em [`servidor-rdp/`](https://github.com/loez/comet-pro-rdp/tree/main/servidor-rdp) (Rust). Dá para rodar no macOS
sem um Comet; é preciso ter `ffmpeg` (com libx264) e `python3`.

```sh
cd servidor-rdp
export PATH="$(brew --prefix rustup)/bin:$PATH"   # se o rustup veio do Homebrew
./scripts/gerar-video.sh                          # gera um vídeo de teste
cargo test
RDP_SENHA='escolha' cargo run                     # serve em 127.0.0.1:3389, usuário comet
./deploy/compilar.sh                              # binário aarch64 estático
```

`cargo run -- --help x` lista as opções. `examples/memsink_falso.rs` e
`tests/kvmd_falso.py` imitam a fonte de vídeo e o `kvmd` do aparelho.

## Agradecimentos

Obrigado aos projetos e pessoas em que este se apoia.

**Com o que este servidor conversa**

- [kvmd](https://github.com/pikvm/kvmd) e [ustreamer](https://github.com/pikvm/ustreamer),
  do projeto PiKVM (Maxim Devaev e colaboradores): a API e o protocolo de vídeo em
  memória compartilhada.
- [GLKVM](https://github.com/gl-inet/glkvm), o fork da GL.iNet que roda no aparelho.

**Bibliotecas**

- [IronRDP](https://github.com/Devolutions/IronRDP), [picky-rs](https://github.com/Devolutions/picky-rs)
  e [sspi-rs](https://github.com/Devolutions/sspi-rs) (Devolutions)
- [Tokio](https://github.com/tokio-rs/tokio), [Hyper](https://github.com/hyperium/hyper),
  [rustls](https://github.com/rustls/rustls), [rcgen](https://github.com/rustls/rcgen),
  [tokio-tungstenite](https://github.com/snapview/tokio-tungstenite),
  [Serde](https://github.com/serde-rs/json), [tracing](https://github.com/tokio-rs/tracing),
  [anyhow](https://github.com/dtolnay/anyhow) e o restante listado em `Cargo.lock`

**Ferramentas usadas para compilar e testar**

[Rust](https://www.rust-lang.org), [Zig](https://ziglang.org),
[cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild),
[FreeRDP](https://github.com/FreeRDP/FreeRDP), [FFmpeg](https://ffmpeg.org).

**Projetos consultados na pesquisa**

[glkvm-open](https://github.com/wstock/glkvm-open),
[Rackside-RM10](https://github.com/Rackside-KVM/Rackside-RM10),
[glkvm-firmware](https://github.com/heidrickla/glkvm-firmware),
[pikvm-rdp](https://github.com/diegodox/pikvm-rdp).

**Escrito com**

Código, testes e documentação foram escritos com o [Claude Code](https://claude.com/claude-code),
da Anthropic.

## Licença

[GPL-3.0-or-later](LICENSE). Copyright (C) 2026 Luiz Mello.
