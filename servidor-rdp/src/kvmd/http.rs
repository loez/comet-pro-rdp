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
/// Com `slow=true`, o kvmd do firmware espera isto a cada evento de tecla.
const PAUSA_POR_EVENTO: Duration = Duration::from_millis(30);
/// Somada à estimativa da digitação, para textos curtos e um aparelho ocupado.
const FOLGA_DIGITACAO: Duration = Duration::from_secs(60);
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

/// O kvmd respondeu a um pedido com um erro.
#[derive(Debug)]
struct Recusa {
    status: StatusCode,
    caminho: String,
}

impl std::fmt::Display for Recusa {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "o kvmd respondeu {} a {}", self.status, self.caminho)
    }
}

impl std::error::Error for Recusa {}

/// Se o erro pode ser de um keymap que o kvmd não tem. Ele o recusa antes de
/// digitar, então dá para repetir o texto sem duplicar nada. Uma falha sem
/// resposta (prazo, conexão) pode ter digitado uma parte e não conta.
pub fn keymap_recusado(erro: &anyhow::Error) -> bool {
    erro.downcast_ref::<Recusa>()
        .is_some_and(|r| matches!(r.status.as_u16(), 400 | 404 | 500))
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
        let caminho = caminho.to_owned();
        return Err(Recusa { status, caminho }.into());
    }
    Ok(())
}

pub async fn chamar(socket: &Path, caminho: &str, token: &str) -> anyhow::Result<()> {
    com_token(socket, caminho, token, Bytes::new(), PRAZO).await
}

pub async fn sair(socket: &Path, token: &str) -> anyhow::Result<()> {
    chamar(socket, "/auth/logout", token).await
}

/// Prazo para o kvmd digitar `texto` (já preparado para o layout): a estimativa
/// pelos eventos de tecla, com metade a mais de margem.
fn prazo_digitacao(texto: &str, teclado: Teclado) -> Duration {
    let eventos: u32 = texto
        .chars()
        .map(|c| match teclado.toques(c) {
            // Apertar e soltar a tecla, e o mesmo para Shift e AltGr.
            Some(toques) => toques
                .iter()
                .map(|t| 2 + 2 * u32::from(t.shift) + 2 * u32::from(t.altgr))
                .sum(),
            None => 6,
        })
        .sum();
    PAUSA_POR_EVENTO * eventos * 3 / 2 + FOLGA_DIGITACAO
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
    if texto.is_empty() {
        return Ok(());
    }
    let prazo = prazo_digitacao(&texto, teclado);
    com_token(
        socket,
        &format!(
            "/hid/print?keymap={}&limit=0&slow=true",
            teclado.keymap(&texto)
        ),
        token,
        texto.into(),
        prazo,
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
    use super::*;

    #[test]
    fn prazo_cresce_com_o_texto() {
        let prazo = |texto: &str, teclado: Teclado| {
            prazo_digitacao(&teclado.preparar(texto).0, teclado).as_secs()
        };
        for teclado in [Teclado::Abnt2, Teclado::UsInternacional] {
            assert_eq!(prazo("", teclado), 60);
            assert!(prazo("ls -la\n", teclado) < 62);
            // 4096 caracteres de código levam cerca de 311 s no aparelho.
            assert!(prazo(&"a".repeat(4096), teclado) > 400);
            // Com Shift, são o dobro de eventos.
            assert!(prazo(&"A".repeat(4096), teclado) > 700);
        }
        // Só aspas, que são teclas mortas: cerca de 369 s no aparelho.
        assert!(prazo(&"\"".repeat(4096), Teclado::UsInternacional) > 700);
        // No mínimo Shift, tecla morta e espaço, a 30 ms por evento.
        assert!(prazo(&"\"".repeat(4096), Teclado::UsInternacional) > 4096 * 6 * 30 / 1000);
    }

    #[test]
    fn formulario() {
        assert_eq!(codificar("a b&c=+%ç"), "a%20b%26c%3D%2B%25%C3%A7");
    }
}
