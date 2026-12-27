# servidor-rdp

Servidor RDP para rodar dentro do GL.iNet Comet Pro (GL-RM10): repassa o H.264
do aparelho pelo canal gráfico (AVC420), sem recodificar, e leva teclado e mouse
ao kvmd. Uso em rede local ou
pelo Tailscale do próprio Comet; a porta 3389 não deve ser exposta à Internet.

Testado num Comet Pro real em 24/12/2026 (firmware 1.10.3, modo NLA, Windows App
no Mac); em 25/12/2026, vídeo, teclado, mouse e colar funcionaram no mstsc. O
modo TLS não foi testado.

## Instalar no Comet

Pré-requisitos no Comet: firmware 1.10.3, SSH com a sua chave em
`/root/.ssh/authorized_keys`, e o backup feito (veja o [README](../README.md)).

```sh
./deploy/instalar.sh <ip-do-comet>        # nla: senha própria do RDP
./deploy/instalar.sh <ip-do-comet> tls    # usuário e senha do Comet
./deploy/instalar.sh <ip-do-comet> nla abnt2   # controlado em ABNT2
./deploy/instalar.sh <ip-do-comet> --sem-audio # sem o áudio do controlado
```

| Modo | Usuário no cliente | Fica gravado no aparelho |
|---|---|---|
| `nla` | `comet` | senha do RDP e senha do Comet (que também é a do root), só root lê |
| `tls` | `admin` (o do Comet) | nenhuma senha |

No modo `nla`, o instalador pede a senha nova do RDP duas vezes e recusa senhas
com menos de 12 caracteres. A senha do Comet é conferida no `kvmd` do aparelho
antes de qualquer mudança; sem `curl` ou com o `kvmd` parado, só há um aviso.

Antes de tudo, o instalador lê `RK_VERSION` em `/etc/version` do aparelho. Se
não for a `V1.10.3`, ou se não der para ler, pede confirmação (digitar `SIM`, ou `--aceitar-firmware`
quando não há terminal). `--reverter` não confere.

As mensagens do instalador saem em português quando o sistema está em
português (`LANG`, `LC_ALL`) e em inglês nos outros casos; `RDP_IDIOMA=pt` ou
`en` força um. O `desinstalar.sh`, o `S99rdp status` e os logs são só em
português.

### Ajustes opcionais

O instalador não grava estas chaves: acrescente em `/etc/kvmd/user/rdp/config`
e reinicie o serviço. Uma versão anterior as recusa (apague antes do
`--reverter`).

- `bitrate-adaptativo = sim` (padrão `nao`): quadros vencendo na fila, ou
  esperando mais de 100 ms em média, baixam a taxa em 30% (no máximo uma vez a
  cada 3 s, até 2000 kbps). Depois de 10 s sem isso, ela sobe 10% do teto por
  vez, até `bitrate`. O ajuste é do aparelho e é desfeito ao encerrar a sessão.
- `aviso-sem-sinal` (padrão `sim`): quando o `kvmd` informa que não há sinal e
  não chega quadro por 3 s, o servidor mostra uma imagem de 1920x1080 embutida
  (`src/video/aviso.h264`, gerada por `scripts/gerar-aviso.py`). Se o próprio
  Comet mandar quadros sem sinal, o que aparece são eles.
- `reconectar` (padrão `sim`, só no modo `nla`): envia o cookie de reconexão
  automática. A senha continua sendo conferida pelo CredSSP a cada conexão.
  Atenção: se outro cliente assumir a sessão enquanto a rede do primeiro está
  caída, o primeiro não fica sabendo; quando a rede voltar, ele pode reconectar
  com a senha salva e derrubar quem assumiu. `reconectar = nao` evita isso.
- `acordar = <MAC> [<MAC>...]`: Wake-on-LAN por broadcast (porta 9) a cada
  sessão aberta no `kvmd`.

## Enviar arquivos

`./deploy/pendrive.sh <ip-do-comet> <arquivos ou pastas>` monta uma ISO e a
entrega à mídia virtual do `kvmd` (`/msd/write`, `set_params` com `cdrom=1` e
`set_connected`), pela conexão SSH. A imagem anterior de mesmo nome
(`rdp-arquivos.iso`) é substituída; `--ejetar` desconecta e apaga, e recusa se
a mídia conectada for outra. Não mexe no servidor RDP. O fim de uma sessão RDP
encerra todos os logins do usuário no `kvmd`: se cair no meio do envio da
imagem e o `kvmd` recusar, é só rodar de novo.

O layout do computador controlado vem de `teclado` na configuração: `us-intl`
("Estados Unidos (Internacional)", padrão do instalador), `abnt2` ou `auto`. Ele
precisa ser o mesmo do sistema controlado, ou o texto colado sai trocado. Com
`auto`, o servidor usa o layout que o cliente RDP informa a cada conexão
(português do Brasil: ABNT2; inglês dos EUA: US-Internacional; outro:
US-Internacional). Serve para quem deixa o computador controlado com o mesmo
layout do seu.

Com `colar = ctrl-v` na configuração (padrão `atalho`), o Ctrl+V também cola o
texto do cliente, valendo a última cópia: depois de copiar no cliente, ele é
digitado; depois de um Ctrl+C ou Ctrl+X na sessão, o Ctrl+V vai para o
computador controlado. Copiar lá pelo botão direito não é percebido.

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

O `zero-delay` (padrão `sim`) é pedido ao `kvmd` a cada conexão: é a "resposta
rápida" do vídeo na interface Web, e com `nao` fica a "exibição suave". Para
desativar, ponha `zero-delay = nao` em `/etc/kvmd/user/rdp/config` e reinicie o
serviço (`/etc/kvmd/user/scripts/S99rdp restart`).

- O ajuste é do aparelho: vale também para a interface Web do Comet, e continua
  depois de sair do RDP, até o Comet reiniciar.
- Uma troca feita na Web vale até a próxima conexão RDP, que reaplica a
  configuração.
- Quando o valor muda, o `kvmd` reinicia o streamer e o vídeo pisca uma vez. No
  Comet Pro o de fábrica é desligado, então isso tende a ocorrer na primeira
  conexão depois de cada boot. Com o valor já igual, nada acontece.
- O efeito (latência ganha, fluidez perdida) não foi medido.
- Uma versão anterior do servidor não conhece a chave: apague a linha antes de
  usar `--reverter`.

No computador controlado: saída em 1080p60 (no Comet, EDID
"1920x1080/ASUS/60Hz") e, se as cores saírem lavadas, RGB completo (0-255).

Os comandos foram testados no macOS. No Linux e no Windows (dentro do WSL, com
os arquivos fora de `/mnt/c`) os scripts devem funcionar, mas isso não foi
testado com um aparelho real.

## Atualizar

```sh
./deploy/instalar.sh --atualizar <ip-do-comet>
```

Troca só o programa e o `S99rdp`; configuração e senhas ficam como estão. Os
arquivos novos são preparados (e o espaço conferido) antes de o serviço parar;
depois disso só há trocas de nome. Se a nova não subir, ou algo falhar no
caminho, a que estava no ar é religada, com a configuração que tinha, e a cópia
`.anterior` continua a mesma: ela só é substituída depois de a nova subir. Sem
instalação no aparelho, avisa e não muda nada.

Para voltar à versão guardada pela última atualização ou reinstalação:

```sh
./deploy/instalar.sh --reverter <ip-do-comet>
```

Troca o programa e o `S99rdp` pelos `.anterior` de `/userdata/rdp`, sem tocar na
configuração nem nas senhas. A versão que estava no ar fica no lugar deles e
volta sozinha se a antiga não subir. Sem versão guardada, avisa e não muda nada.

Como a configuração fica, uma versão anterior pode recusar o que não conhece:
antes de reverter, apague de `/etc/kvmd/user/rdp/config` as linhas `colar` e
`zero-delay` e troque `teclado = auto` por `us-intl` ou `abnt2`.

Reinstalar sem `--atualizar` grava a configuração de novo: as linhas postas à
mão (como `colar` e `zero-delay`) se perdem.

**Uma atualização de firmware do Comet pode apagar a instalação** (e a chave
SSH). Depois dela, confira com `S99rdp status` (veja o diagnóstico abaixo) e, se
preciso, instale de novo.

## Desinstalar

No pacote de uma Release e na pasta `servidor-rdp/` do código:

```sh
./deploy/desinstalar.sh --simular <ip-do-comet>        # só mostra o que faria
./deploy/desinstalar.sh <ip-do-comet>                  # mostra, pergunta e remove
./deploy/desinstalar.sh --sim <ip-do-comet>            # sem perguntar
./deploy/desinstalar.sh --remover-chave <ip-do-comet>  # tira também a sua chave SSH
```

Encerra o servidor e remove `/userdata/rdp`, `/etc/kvmd/user/rdp` (configuração,
senhas e certificado), o `S99rdp` (e a pasta `scripts`, se ficar vazia), a cadeia
`RDP_LAN` do `iptables`, os temporários e cópias desses arquivos em
`/userdata/backup_config`, se houver. No fim confere o que sobrou. Pode ser
rodado de novo.

A chave SSH só sai com `--remover-chave` (ou `--remover-chave=arquivo.pub`); as
outras ficam. Depois disso o acesso por essa chave deixa de funcionar. Se ela
for a única chave em `authorized_keys`, o acesso SSH passa a ser só por senha:
o script avisa e exige que se digite `REMOVER`, mesmo com `--sim`.

O desinstalador não desfaz o resto. Para voltar, se quiser:

- Ajustes do kvmd feitos a cada conexão (bitrate, `zero_delay`, `gl_webrtc`,
  `mouse_output`, `/tmp/need_ustreamer`): reinicie o Comet e escolha o que
  quiser na interface Web. O bitrate de fábrica é 2000 kbps, e o `zero_delay`
  vem desligado no Comet Pro.
- Nuvem GL e EDID: na interface Web do Comet.
- Layout de teclado: no sistema do computador controlado.

## No cliente

- Colar o texto copiado (digitando no alvo): Ctrl+Alt+Insert ou Ctrl+Alt+Shift+V.
- Ctrl+Alt+End envia Delete (para Ctrl+Alt+Del).
- Uma sessão por vez. No modo NLA, um segundo cliente que fizer login assume a
  sessão (o antigo é avisado e as teclas dele são soltas); senha errada não
  derruba ninguém. No modo TLS, ele espera o primeiro sair.
- O endereço que acabou de perder a sessão é ignorado enquanto insistir a menos
  de 5 s, por no máximo 30 s (contra dois clientes se revezando sozinhos).
- Cinco senhas erradas em 10 min bloqueiam o IP por 10 min.
- A espera pela autenticação de uma conexão é de 45 s; com uma sessão em
  andamento, 10 s (salve a senha no cliente).
- Com tecla ou botão apertado e o cliente 2,5 s sem dar sinal (rede engasgada),
  tudo é solto no alvo, sem encerrar a sessão.

## Limitações conhecidas

- No Windows App do Mac, as cores saturadas saem um pouco diferentes: ele
  interpreta como BT.601 um vídeo que é BT.709. Na interface Web estão certas.
- No modo TLS, uma conexão ociosa na rede pode ocupar a única vaga por até 45 s.
- Há um defeito conhecido numa dependência, contido pelo serviço.

## Diagnóstico no Comet

```sh
/etc/kvmd/user/scripts/S99rdp status|restart|stop
cat /tmp/rdp.log
/userdata/rdp/servidor-rdp --version    # versão instalada (também na 1ª linha do log)
```

O `status` mostra o PID do servidor, há quanto tempo está no ar e o último código
de saída, e avisa quando o servidor está em loop de queda (três execuções
seguidas com menos de um minuto). Sai com 0 com o servidor no ar, 1 com o serviço
parado e 3 com o servidor caído ou em loop.

Se o certificado ou a chave estiverem vazios, cortados ou não formarem um par, o
servidor cria outro par ao partir e guarda os antigos como `*.pem.invalido`; o
cliente vai pedir para confiar no certificado novo. Um par válido nunca é trocado.

O log é acumulado entre reinícios do servidor, com o código de saída de cada
um. Ao passar de 512 KB, o conteúdo vai para `/tmp/rdp.log.1`. Os dois ficam em
memória e se perdem quando o Comet é reiniciado.

## Desenvolver no Mac

Requer Rust 1.94 ou mais novo, `python3`, `ffmpeg` com libx264 (o vídeo de teste
é necessário antes do `cargo test`), `zig` e `cargo-zigbuild` (para compilar para
o Comet).

```sh
export PATH="$(brew --prefix rustup)/bin:$PATH"
./scripts/gerar-video.sh
cargo test
RDP_SENHA='escolha' cargo run          # vídeo de teste em 127.0.0.1:3389
./deploy/compilar.sh                   # binário aarch64 estático (zig)
```

`cargo run -- --help x` lista as opções. `examples/memsink_falso.rs` e
`tests/kvmd_falso.py` imitam o vídeo e o kvmd do aparelho.

## Limitações

- O Windows App do Android não é suportado: recusa H.264 e é desconectado.
- O texto colado é limitado a 4096 bytes; repetir o atalho cancela a colagem.
- A resolução não acompanha a janela do cliente: quem a define é o computador
  controlado, a partir do EDID do Comet.
- O bitrate só se adapta à rede com `bitrate-adaptativo = sim`. Com `bitrate` na
  configuração, ele é reaplicado quando o sinal de vídeo volta, por cima de uma
  escolha feita na interface Web.

## A conferir no aparelho

Feito só com o código, o firmware 1.10.3 desmontado, o `kvmd` falso e o
FreeRDP; nada disto foi usado no Comet:

- `€ ° § ¿`: o keymap `en-us-altgr-intl` vem no firmware. No ABNT2 o `°` vai
  como AltGr+E pelo websocket, entre dois trechos digitados: conferir a ordem.
  Se o `kvmd` recusar o keymap (400, 404 ou 500), a colagem repete com `en-us`
  e esses quatro vão como teclas; o código que ele devolve não foi conferido.
- Tela de "sem sinal": desligar o computador controlado e ver se o `kvmd` avisa
  e se o Comet para de mandar quadros.
- Reconexão: derrubar o Wi-Fi no mstsc e no Windows App.
- Bitrate adaptativo: numa rede lenta, ver no log `taxa do H.264 ajustada à
  rede` e se o vídeo não reinicia a cada ajuste.
- Cliente sem resposta: a conexão é abortada sem o motivo; ver se o mstsc
  reconecta sozinho quando a rede volta.
- Instalador: o valor de `RK_VERSION` (`cat /etc/version`); só a chave foi
  confirmada no firmware.
- `pendrive.sh`: a resposta de `GET /msd` (`drive.image.name`,
  `drive.connected`, `storage.images`), o `--ejetar` com outra mídia conectada e
  o `python3` no `PATH` do SSH.
- Wake-on-LAN e o envio de arquivos pelo `pendrive.sh`.
