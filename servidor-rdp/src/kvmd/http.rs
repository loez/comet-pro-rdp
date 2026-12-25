//! HTTP e websocket do kvmd sobre o socket Unix (caminhos sem `/api`).

use super::Teclado;
use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, bail};
use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tracing::warn;

const PRAZO: Duration = Duration::from_secs(10);
/// A digitação de um texto longo demora mais que as outras chamadas.
const PRAZO_DIGITACAO: Duration = Duration::from_secs(300);
const AGENTE: &str = "comet-rdp";

pub type Canal = WebSocketStream<UnixStream>;

/// Resultado de `/auth/login`.
pub enum Autenticacao {
    Token(String),
    DoisPassos,
    Recusado,
    Bloqueado { segundos: u64 },
}

async fn requisitar(
    socket: &Path,
    caminho: &str,
    cabecalhos: &[(&str, &str)],
    corpo: Bytes,
    prazo: Duration,
) -> anyhow::Result<(StatusCode, Bytes)> {
    let pedido = async {
        let fluxo = UnixStream::connect(socket)
            .await
            .context("conectando ao kvmd")?;
        let (mut remetente, conexao) =
            hyper::client::conn::http1::handshake(TokioIo::new(fluxo)).await?;
        let mut pedido = Request::post(caminho)
            .header("Host", "localhost")
            .header("User-Agent", AGENTE);
        for (nome, valor) in cabecalhos {
            pedido = pedido.header(*nome, *valor);
        }
        let pedido = pedido.body(Full::new(corpo))?;
        let troca = async {
            let resposta = remetente.send_request(pedido).await?;
            let status = resposta.status();
            let corpo = resposta.into_body().collect().await?.to_bytes();
            anyhow::Ok((status, corpo))
        };
        // A conexão é movida para cá: cancelar o pedido fecha o socket, e o
        // kvmd interrompe o que estiver fazendo.
        tokio::pin!(troca);
        let mut conexao = std::pin::pin!(conexao);
        tokio::select! {
            resposta = &mut troca => resposta,
            _ = &mut conexao => troca.await,
        }
    };
    tokio::time::timeout(prazo, pedido)
        .await
        .context("o kvmd não respondeu")?
}

/// Codificação de formulário: tudo que não é alfanumérico vira `%XX`.
fn codificar(valor: &str) -> String {
    valor
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

pub async fn entrar(
    socket: &Path,
    usuario: &str,
    senha: &str,
    ip: IpAddr,
) -> anyhow::Result<Autenticacao> {
    let corpo = format!(
        "user={}&passwd={}&expire=0",
        codificar(usuario),
        codificar(senha)
    );
    let ip = ip.to_string();
    let cabecalhos = [
        ("Content-Type", "application/x-www-form-urlencoded"),
        ("X-Real-IP", ip.as_str()),
    ];
    let (status, corpo) =
        requisitar(socket, "/auth/login", &cabecalhos, corpo.into(), PRAZO).await?;
    let json: serde_json::Value = serde_json::from_slice(&corpo).unwrap_or_default();
    let resultado = &json["result"];
    Ok(match status.as_u16() {
        200 => {
            if resultado["two_step_required"].as_bool() == Some(true)
                || resultado.get("two_step_token").is_some()
            {
                Autenticacao::DoisPassos
            } else {
                let token = resultado["token"].as_str().context("login sem token")?;
                Autenticacao::Token(token.to_owned())
            }
        }
        // 400: usuário ou senha fora do formato aceito pelo kvmd.
        400 | 401 | 403 => Autenticacao::Recusado,
        429 => {
            let segundos = resultado["remaining_time"]
                .as_f64()
                .map_or(600, |s| s.max(0.0) as u64);
            Autenticacao::Bloqueado { segundos }
        }
        _ => bail!("o kvmd respondeu {status} ao login"),
    })
}

async fn com_token(
    socket: &Path,
    caminho: &str,
    token: &str,
    corpo: Bytes,
    prazo: Duration,
) -> anyhow::Result<()> {
    let cabecalhos = [
        ("Token", token),
        ("Content-Type", "text/plain; charset=utf-8"),
    ];
    let (status, _) = requisitar(socket, caminho, &cabecalhos, corpo, prazo).await?;
    if !status.is_success() {
        bail!("o kvmd respondeu {status} a {caminho}");
    }
    Ok(())
}

pub async fn chamar(socket: &Path, caminho: &str, token: &str) -> anyhow::Result<()> {
    com_token(socket, caminho, token, Bytes::new(), PRAZO).await
}

pub async fn sair(socket: &Path, token: &str) -> anyhow::Result<()> {
    chamar(socket, "/auth/logout", token).await
}

pub async fn digitar(
    socket: &Path,
    token: &str,
    texto: String,
    teclado: Teclado,
) -> anyhow::Result<()> {
    let (texto, fora) = teclado.preparar(&texto);
    if fora > 0 {
        // Só a quantidade: o texto copiado nunca vai para o log.
        warn!(
            caracteres = fora,
            "caracteres sem tecla no layout ficaram de fora"
        );
    }
    com_token(
        socket,
        &format!("/hid/print?keymap={}&limit=0&slow=true", teclado.keymap()),
        token,
        texto.into(),
        PRAZO_DIGITACAO,
    )
    .await
}

/// Abre `/ws?stream=1`, que também mantém o streamer ligado.
pub async fn abrir_canal(socket: &Path, token: &str) -> anyhow::Result<Canal> {
    let abertura = async {
        let fluxo = UnixStream::connect(socket)
            .await
            .context("conectando ao kvmd")?;
        let mut pedido = "ws://localhost/ws?stream=1".into_client_request()?;
        pedido
            .headers_mut()
            .insert("Token", token.parse().context("token inválido")?);
        pedido.headers_mut().insert("User-Agent", AGENTE.parse()?);
        let (canal, _) = tokio_tungstenite::client_async(pedido, fluxo)
            .await
            .context("abrindo o websocket")?;
        anyhow::Ok(canal)
    };
    tokio::time::timeout(PRAZO, abertura)
        .await
        .context("o kvmd não respondeu")?
}

#[cfg(test)]
mod testes {
    #[test]
    fn formulario() {
        assert_eq!(super::codificar("a b&c=+%ç"), "a%20b%26c%3D%2B%25%C3%A7");
    }
}
