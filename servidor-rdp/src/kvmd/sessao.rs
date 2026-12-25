//! Tarefa de uma sessão: lê o websocket continuamente e escreve a entrada.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};

use super::Kvmd;
use super::conversor::{Conversor, Evento, Saida, juntar};
use super::http::{self, Canal};

/// Uma escrita parada por este tempo conta como kvmd caído.
const PRAZO_ESCRITA: Duration = Duration::from_secs(5);
/// Dá tempo de o kvmd soltar os modificadores antes de o texto chegar por HTTP.
const ANTES_DE_COLAR: Duration = Duration::from_millis(100);
/// Lote máximo lido da fila de uma vez.
const LOTE: usize = 256;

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
                        Saida::Colar => kvmd.colar(),
                    }
                }
            }
        }
    }
}

async fn enviar(canal: &mut Canal, kvmd: &Kvmd, saidas: Vec<Saida>) -> anyhow::Result<()> {
    for saida in saidas {
        match saida {
            Saida::Mensagem(bytes) => {
                tokio::time::timeout(PRAZO_ESCRITA, canal.send(Message::binary(bytes))).await??;
            }
            Saida::Colar => {
                tokio::time::sleep(ANTES_DE_COLAR).await;
                kvmd.colar();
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

    let mut conversor = Conversor::novo(kvmd.opcoes().rolagem, kvmd.opcoes().teclado);
    if kvmd.opcoes().colar_ctrl_v {
        conversor.colar_com_ctrl_v(Arc::clone(&kvmd.interno.copia_do_cliente));
    }
    let mut lote = Vec::new();
    let queda = loop {
        let resultado = tokio::select! {
            biased;
            _ = &mut pontas.parar => break None,
            mensagem = canal.next() => match mensagem {
                Some(Ok(Message::Text(texto))) => match ler_leds(&texto) {
                    Some((caps, num)) => {
                        let saidas = conversor.leds(caps, num);
                        enviar(&mut canal, &kvmd, saidas).await
                    }
                    None => Ok(()),
                },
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
                for evento in juntar(std::mem::take(&mut lote)) {
                    saidas.extend(conversor.converter(evento, kvmd.tela()));
                }
                enviar(&mut canal, &kvmd, saidas).await
            }
        };
        if let Err(erro) = resultado {
            break Some(erro.to_string());
        }
    };

    ajustes.abort();
    if queda.is_none() {
        let saidas = conversor.soltar_tudo();
        if let Err(erro) = enviar(&mut canal, &kvmd, saidas).await {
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
    use super::ler_leds;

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
