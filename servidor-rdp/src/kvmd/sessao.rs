//! Tarefa de uma sessão: lê o websocket continuamente e escreve a entrada.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior, sleep_until};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};

use super::Kvmd;
use super::conversor::{Conversor, Evento, Ritmo, Saida};
use super::http::{self, Canal};

/// Uma escrita parada por este tempo conta como kvmd caído.
const PRAZO_ESCRITA: Duration = Duration::from_secs(5);
/// Dá tempo de o kvmd soltar os modificadores antes de o texto chegar por HTTP.
pub(super) const ANTES_DE_COLAR: Duration = Duration::from_millis(100);
/// Cliente sem dar sinal por este tempo, com algo apertado: a rede engasgou.
/// Em rede boa o sinal chega a cada 1 s, mais a ida e volta, e a folga tolera
/// uma sonda perdida.
const ENGASGO: Duration = Duration::from_millis(2500);
/// De quanto em quanto tempo conferir o sinal, com algo apertado.
const CONFERIR_ENLACE: Duration = Duration::from_millis(250);
/// Lote máximo lido da fila de uma vez.
const LOTE: usize = 256;
/// Espera depois de a fonte voltar, para o codificador terminar de reiniciar.
const FONTE_ESTAVEL: Duration = Duration::from_secs(3);
/// Tempo para o kvmd e o streamer aplicarem a taxa provisória.
const ENTRE_TAXAS: Duration = Duration::from_secs(1);

pub struct Aberta {
    pub canal: Canal,
    pub token: String,
}

pub struct Pontas {
    pub id: u64,
    pub eventos: mpsc::UnboundedReceiver<Evento>,
    /// Soltar o emissor manda a sessão encerrar.
    pub parar: oneshot::Receiver<()>,
    /// Publica o token; some quando a sessão acaba.
    pub token: watch::Sender<Option<String>>,
}

/// Sem socket: só registra o que seria enviado.
pub async fn registrar(kvmd: Kvmd, mut pontas: Pontas) {
    let mut conversor = Conversor::novo(kvmd.opcoes().rolagem, kvmd.opcoes().teclado);
    loop {
        tokio::select! {
            biased;
            _ = &mut pontas.parar => return,
            evento = pontas.eventos.recv() => {
                let Some(evento) = evento else { return };
                for saida in conversor.converter(evento, kvmd.tela()) {
                    match saida {
                        Saida::Mensagem(bytes) => debug!(?bytes, "entrada (sem kvmd)"),
                        Saida::Colar => kvmd.colar(pontas.id),
                    }
                }
            }
        }
    }
}

async fn enviar(canal: &mut Canal, kvmd: &Kvmd, id: u64, saidas: Vec<Saida>) -> anyhow::Result<()> {
    for saida in saidas {
        match saida {
            Saida::Mensagem(bytes) => {
                tokio::time::timeout(PRAZO_ESCRITA, canal.send(Message::binary(bytes))).await??;
            }
            Saida::Colar => {
                tokio::time::sleep(ANTES_DE_COLAR).await;
                // A sessão pode ter sido substituída durante a espera.
                kvmd.colar(id);
            }
        }
    }
    Ok(())
}

/// Extrai (caps, num) de um evento `hid` do kvmd, que pode ser parcial.
fn ler_leds(texto: &str) -> Option<(bool, bool)> {
    let json: serde_json::Value = serde_json::from_str(texto).ok()?;
    if !matches!(json["event_type"].as_str()?, "hid" | "hid_state") {
        return None;
    }
    let teclado = &json["event"]["keyboard"];
    if teclado["online"].as_bool() == Some(false) {
        return None;
    }
    Some((
        teclado["leds"]["caps"].as_bool()?,
        teclado["leds"]["num"].as_bool()?,
    ))
}

/// Lê de um evento `streamer` a assinatura da fonte de vídeo: `Some(None)` sem
/// sinal ou com o streamer parado, `Some(Some(resolução))` com sinal. Outros
/// eventos, inclusive os parciais sem o estado do streamer, dão `None`.
fn ler_fonte(texto: &str) -> Option<Option<String>> {
    let json: serde_json::Value = serde_json::from_str(texto).ok()?;
    if !matches!(json["event_type"].as_str()?, "streamer" | "streamer_state") {
        return None;
    }
    let streamer = json["event"].as_object()?.get("streamer")?;
    let fonte = &streamer["source"];
    let sem_sinal = !fonte.is_object()
        || [
            &fonte["online"],
            &streamer["h264"]["online"],
            &streamer["hdmi"]["signal"],
        ]
        .iter()
        .any(|v| v.as_bool() == Some(false));
    Some((!sem_sinal).then(|| format!("{}{}", fonte["resolution"], fonte["real_resolution"])))
}

/// O codificador reiniciado volta à taxa de fábrica, e o kvmd ignora um pedido
/// igual ao que ele já guarda: pede um valor vizinho e depois o configurado.
/// Com só a taxa no pedido, o kvmd não reinicia o streamer.
///
/// A taxa é a configurada, ou a que o controle adaptativo estiver pedindo.
async fn reaplicar_taxa(
    socket: PathBuf,
    token: String,
    configurada: u32,
    adaptada: watch::Receiver<Option<u32>>,
) {
    tokio::time::sleep(FONTE_ESTAVEL).await;
    let atual = || adaptada.borrow().unwrap_or(configurada);
    let taxa = atual();
    let vizinha = if taxa > 1000 { taxa - 1 } else { taxa + 1 };
    let pedir = async |valor| {
        let caminho = format!("/streamer/set_params?h264_bitrate={valor}");
        http::chamar(&socket, &caminho, &token)
            .await
            .inspect_err(|erro| warn!(%erro, "ajuste recusado pelo kvmd"))
            .is_ok()
    };
    if !pedir(vizinha).await {
        return;
    }
    tokio::time::sleep(ENTRE_TAXAS).await;
    // A rede pode ter mudado a taxa durante a pausa.
    let taxa = atual();
    if pedir(taxa).await {
        info!(taxa, "taxa do H.264 reaplicada");
    }
}

async fn pedir_taxa(socket: &std::path::Path, token: &str, taxa: u32) {
    let caminho = format!("/streamer/set_params?h264_bitrate={taxa}");
    match http::chamar(socket, &caminho, token).await {
        Ok(()) => info!(taxa, "taxa do H.264 ajustada à rede"),
        Err(erro) => warn!(%erro, "ajuste recusado pelo kvmd"),
    }
}

pub async fn conduzir(kvmd: Kvmd, aberta: Aberta, mut pontas: Pontas) {
    let Aberta { mut canal, token } = aberta;
    let Some(socket) = kvmd.socket() else { return };
    pontas.token.send_replace(Some(token.clone()));

    // Ajustes globais; a falha de um deles não impede a sessão.
    let ajustes = tokio::spawn({
        let (socket, token) = (socket.clone(), token.clone());
        let mut caminhos = vec![
            "/hid/set_params?mouse_output=usb".to_owned(),
            "/streamer/set_params?gl_webrtc=0".to_owned(),
            // Só aqui: o kvmd guarda o valor e o repassa a cada partida do
            // streamer. Repetir depois desfaria a escolha feita na web e
            // reiniciaria o vídeo; um valor igual ao atual é ignorado.
            format!(
                "/streamer/set_params?zero_delay={}",
                u8::from(kvmd.opcoes().zero_delay)
            ),
        ];
        if kvmd.opcoes().bitrate > 0 {
            caminhos.push(format!(
                "/streamer/set_params?h264_bitrate={}",
                kvmd.opcoes().bitrate
            ));
        }
        async move {
            for caminho in &caminhos {
                if let Err(erro) = http::chamar(&socket, caminho, &token).await {
                    warn!(%erro, "ajuste recusado pelo kvmd");
                }
            }
        }
    });

    // Os pedidos do controle adaptativo, um de cada vez e fora do laço da
    // entrada. Não há nenhum com a taxa fixa.
    let video = kvmd.estado_video();
    video.sem_sinal.store(false, Ordering::Relaxed);
    let configurada = kvmd.opcoes().bitrate;
    let mut adaptada = video.taxa.subscribe();
    // Sem taxa configurada (`bitrate = 0`), o serviço não mexe nela.
    let adaptacao = (configurada > 0).then(|| {
        let (socket, token) = (socket.clone(), token.clone());
        let mut adaptada = adaptada.clone();
        tokio::spawn(async move {
            while adaptada.changed().await.is_ok() {
                let taxa = adaptada.borrow_and_update().unwrap_or(configurada);
                pedir_taxa(&socket, &token, taxa).await;
            }
        })
    });

    let mut conversor = Conversor::novo(kvmd.opcoes().rolagem, kvmd.opcoes().teclado);
    if kvmd.opcoes().colar_ctrl_v {
        conversor.colar_com_ctrl_v(
            Arc::clone(&kvmd.interno.copia_do_cliente),
            Arc::clone(&kvmd.interno.colando),
        );
    }
    let mut lote = Vec::new();
    let mut ritmo = Ritmo::default();
    let mut conferir = tokio::time::interval(CONFERIR_ENLACE);
    conferir.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Começa como "sem sinal": o primeiro estado bom também reaplica, porque o
    // pedido inicial é ignorado se o kvmd já guardava o mesmo valor.
    let mut fonte: Option<String> = None;
    let mut reaplicacao: Option<JoinHandle<()>> = None;
    let queda = loop {
        let prazo = ritmo.prazo();
        let resultado = tokio::select! {
            biased;
            _ = &mut pontas.parar => break None,
            mensagem = canal.next() => match mensagem {
                Some(Ok(Message::Text(texto))) => {
                    let estado = ler_fonte(&texto);
                    if let Some(nova) = &estado {
                        video.sem_sinal.store(nova.is_none(), Ordering::Relaxed);
                    }
                    if let Some(nova) = estado.filter(|nova| configurada > 0 && *nova != fonte) {
                        if let Some(anterior) = reaplicacao.take() {
                            anterior.abort();
                        }
                        reaplicacao = nova.is_some().then(|| {
                            tokio::spawn(reaplicar_taxa(
                                socket.clone(),
                                token.clone(),
                                configurada,
                                adaptada.clone(),
                            ))
                        });
                        fonte = nova;
                    }
                    match ler_leds(&texto) {
                        Some((caps, num)) => {
                            let saidas = conversor.leds(caps, num);
                            enviar(&mut canal, &kvmd, pontas.id, saidas).await
                        }
                        None => Ok(()),
                    }
                }
                // Ler também responde aos pings do heartbeat.
                Some(Ok(Message::Close(_))) | None => break Some("o kvmd fechou o websocket".to_owned()),
                Some(Ok(_)) => Ok(()),
                Some(Err(erro)) => break Some(erro.to_string()),
            },
            quantos = pontas.eventos.recv_many(&mut lote, LOTE) => {
                if quantos == 0 {
                    break None;
                }
                let mut saidas = Vec::new();
                conversor.usar_layout(kvmd.teclado());
                let agora = Instant::now().into_std();
                for evento in ritmo.filtrar(std::mem::take(&mut lote), agora) {
                    saidas.extend(conversor.converter(evento, kvmd.tela()));
                }
                enviar(&mut canal, &kvmd, pontas.id, saidas).await
            }
            // O `unwrap_or` só preenche o braço desligado.
            () = sleep_until(prazo.map_or_else(Instant::now, Instant::from_std)), if prazo.is_some() => {
                let saidas = match ritmo.soltar_pendente(Instant::now().into_std()) {
                    Some(evento) => conversor.converter(evento, kvmd.tela()),
                    None => Vec::new(),
                };
                enviar(&mut canal, &kvmd, pontas.id, saidas).await
            }
            // Solta o que ficaria repetindo ou arrastando, sem encerrar a
            // sessão. A soltura que o cliente mandar depois não gera nada.
            _ = conferir.tick(), if conversor.apertado() => {
                match kvmd.silencio().filter(|s| *s >= ENGASGO) {
                    Some(silencio) => {
                        warn!(ms = silencio.as_millis(), "rede engasgada: soltando teclas e botões");
                        let saidas = conversor.soltar_tudo();
                        enviar(&mut canal, &kvmd, pontas.id, saidas).await
                    }
                    None => Ok(()),
                }
            }
        };
        if let Err(erro) = resultado {
            break Some(erro.to_string());
        }
    };

    // Cancela já uma colagem em curso: soltar as teclas e o logout demoram.
    drop(pontas.token);
    ajustes.abort();
    if let Some(adaptacao) = adaptacao {
        adaptacao.abort();
    }
    video.sem_sinal.store(false, Ordering::Relaxed);
    // A taxa vale para o aparelho todo: não deixar a reduzida para a Web.
    if configurada > 0
        && adaptada
            .borrow_and_update()
            .is_some_and(|t| t != configurada)
    {
        pedir_taxa(&socket, &token, configurada).await;
    }
    if let Some(reaplicacao) = reaplicacao {
        reaplicacao.abort();
    }
    if queda.is_none() {
        let mut saidas = match ritmo.soltar_pendente(Instant::now().into_std()) {
            Some(evento) => conversor.converter(evento, kvmd.tela()),
            None => Vec::new(),
        };
        saidas.extend(conversor.soltar_tudo());
        if let Err(erro) = enviar(&mut canal, &kvmd, pontas.id, saidas).await {
            debug!(%erro, "não foi possível soltar as teclas");
        }
        let _ = tokio::time::timeout(PRAZO_ESCRITA, canal.close(None)).await;
    }
    if let Err(erro) = http::sair(&socket, &token).await {
        debug!(%erro, "logout falhou");
    }
    match queda {
        Some(motivo) => {
            warn!(%motivo, "sessão no kvmd perdida");
            kvmd.avisar_queda(pontas.id);
        }
        None => info!("sessão no kvmd encerrada"),
    }
}

#[cfg(test)]
mod testes {
    use super::{ler_fonte, ler_leds};

    #[test]
    fn fonte_do_evento_do_streamer() {
        let ler = |e: &str| ler_fonte(&format!(r#"{{"event_type":"streamer","event":{e}}}"#));
        let estado = |online: bool, largura: u32, fps: u32| {
            ler(&format!(
                r#"{{"streamer":{{"source":{{"online":{online},"captured_fps":{fps},
                "resolution":{{"width":{largura},"height":1080}}}}}}}}"#
            ))
        };
        let boa = estado(true, 1920, 60);
        assert!(matches!(boa, Some(Some(_))));
        // A taxa de quadros varia o tempo todo e não conta como mudança.
        assert_eq!(boa, estado(true, 1920, 12));
        assert_ne!(boa, estado(true, 1280, 60));
        assert_eq!(estado(false, 1920, 0), Some(None));
        assert_eq!(ler(r#"{"streamer":null}"#), Some(None));
        assert_eq!(
            ler(r#"{"streamer":{"source":{"online":true},"h264":{"online":false}}}"#),
            Some(None)
        );
        assert_eq!(
            ler(r#"{"streamer":{"source":{"online":true},"hdmi":{"signal":false}}}"#),
            Some(None)
        );
        // Eventos parciais não dizem nada sobre a fonte.
        assert_eq!(ler(r#"{"params":{"h264_bitrate":20000}}"#), None);
        assert_eq!(ler_fonte(r#"{"event_type":"hid","event":{}}"#), None);
    }

    #[test]
    fn leds_parciais_e_offline() {
        let hid = |t: &str| ler_leds(&format!(r#"{{"event_type":"hid","event":{t}}}"#));
        assert_eq!(
            hid(r#"{"keyboard":{"leds":{"caps":true,"num":false}}}"#),
            Some((true, false))
        );
        assert_eq!(
            hid(r#"{"keyboard":{"online":false,"leds":{"caps":true,"num":false}}}"#),
            None
        );
        assert_eq!(hid(r#"{"mouse":{}}"#), None);
        assert_eq!(ler_leds("lixo"), None);
    }
}
