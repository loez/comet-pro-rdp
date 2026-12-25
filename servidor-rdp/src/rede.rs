//! Socket das sessões, com limite de tempo para um cliente que sumiu.
//!
//! O IronRDP só trata um `Disconnect` depois de escrever o que está na fila.
//! Se a rede do cliente cai no meio de uma escrita, a sessão (uma só por vez)
//! fica ocupada até o TCP desistir, o que leva cerca de 15 minutos. No modo
//! TLS, ninguém entra enquanto isso.

use std::io;
use std::net::SocketAddr;
use std::os::fd::AsRawFd as _;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use ironrdp_server::{ConnectionSource, IncomingConnection, TransportTls};
use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::time::Sleep;
use tracing::warn;

use crate::trafego::{Trafego, Trafegos, marcar_em_uso};

/// Escrita sem nenhum avanço por este tempo encerra a conexão.
const PRAZO_ESCRITA: Duration = Duration::from_secs(30);
/// No Linux, dados sem confirmação (ou janela zerada) por este tempo derrubam a
/// conexão, mesmo que ainda caibam no buffer de envio.
#[cfg(target_os = "linux")]
const PRAZO_TCP: Duration = Duration::from_secs(20);
/// Sondas para a conexão ociosa, sem nada a transmitir. São frequentes para
/// que, com a tela parada, a falta de confirmações revele logo uma rede
/// engasgada (veja [`Trafego::silencio`]); a conexão só cai depois de umas 20.
const OCIOSO: Duration = Duration::from_secs(1);
const ENTRE_SONDAS: Duration = Duration::from_secs(1);
const SONDAS: u32 = 20;

/// Ouve no endereço do RDP e prepara cada socket aceito.
pub struct Fonte {
    ouvinte: TcpListener,
    trafegos: Option<Trafegos>,
}

impl Fonte {
    pub fn ouvir(endereco: SocketAddr) -> io::Result<Self> {
        let socket = if endereco.is_ipv4() {
            TcpSocket::new_v4()?
        } else {
            TcpSocket::new_v6()?
        };
        // Religar logo depois de reiniciar o serviço.
        socket.set_reuseaddr(true)?;
        socket.bind(endereco)?;
        Ok(Self {
            ouvinte: socket.listen(1024)?,
            trafegos: None,
        })
    }

    /// Registra o que cada cliente envia, para o limite de tentativas.
    pub fn observando(mut self, trafegos: Trafegos) -> Self {
        self.trafegos = Some(trafegos);
        self
    }

    pub fn endereco(&self) -> io::Result<SocketAddr> {
        self.ouvinte.local_addr()
    }
}

/// Uma recusa do sistema não impede a sessão: só é registrada.
fn ajustar(fluxo: &TcpStream) {
    // Sem Nagle: a saída do RDP são escritas curtas que o cliente está esperando.
    if let Err(erro) = fluxo.set_nodelay(true) {
        warn!(%erro, "não foi possível ligar TCP_NODELAY");
    }
    let socket = SockRef::from(fluxo);
    let sondas = TcpKeepalive::new()
        .with_time(OCIOSO)
        .with_interval(ENTRE_SONDAS)
        .with_retries(SONDAS);
    if let Err(erro) = socket.set_tcp_keepalive(&sondas) {
        warn!(%erro, "não foi possível ligar o keepalive");
    }
    #[cfg(target_os = "linux")]
    if let Err(erro) = socket.set_tcp_user_timeout(Some(PRAZO_TCP)) {
        warn!(%erro, "não foi possível ligar TCP_USER_TIMEOUT");
    }
}

#[async_trait::async_trait]
impl ConnectionSource for Fonte {
    type Stream = ComPrazo<TcpStream>;

    async fn accept(&mut self) -> io::Result<Option<IncomingConnection<Self::Stream>>> {
        let (fluxo, par) = match self.ouvinte.accept().await {
            Ok(aceito) => aceito,
            Err(erro) => {
                // Falta de descritores se repete na hora: evita girar em falso.
                tokio::time::sleep(Duration::from_millis(100)).await;
                return Err(erro);
            }
        };
        ajustar(&fluxo);
        let local = fluxo.local_addr();
        let socket = fluxo.as_raw_fd();
        let mut fluxo = ComPrazo::novo(fluxo, PRAZO_ESCRITA);
        fluxo.trafego = self.trafegos.as_ref().map(|t| t.abrir(par));
        if let Some(trafego) = &fluxo.trafego {
            trafego.ligar(socket);
        }
        let mut chegada = IncomingConnection::new(fluxo, TransportTls::Managed, Some(par));
        if let Ok(local) = local {
            chegada = chegada.with_local_addr(local);
        }
        Ok(Some(chegada))
    }
}

/// Fluxo cujas escritas falham se ficarem paradas por `prazo`.
pub struct ComPrazo<S> {
    interno: S,
    prazo: Duration,
    /// Corre enquanto a escrita está parada.
    espera: Option<Pin<Box<Sleep>>>,
    vencido: bool,
    trafego: Option<Arc<Trafego>>,
}

impl<S> Drop for ComPrazo<S> {
    fn drop(&mut self) {
        // Roda antes de os campos caírem, com o socket ainda aberto.
        if let Some(trafego) = &self.trafego {
            trafego.desligar();
        }
    }
}

impl<S> ComPrazo<S> {
    pub fn novo(interno: S, prazo: Duration) -> Self {
        Self {
            interno,
            prazo,
            espera: None,
            vencido: false,
            trafego: None,
        }
    }

    fn erro() -> io::Error {
        io::Error::new(io::ErrorKind::TimedOut, "o cliente parou de receber")
    }
}

impl<S> ComPrazo<S> {
    /// Ver [`marcar_em_uso`].
    fn marcar(&self) {
        if let Some(trafego) = &self.trafego {
            marcar_em_uso(trafego);
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for ComPrazo<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.marcar();
        let (antes, cabia) = (buf.filled().len(), buf.remaining() > 0);
        let resultado = Pin::new(&mut self.interno).poll_read(cx, buf);
        if let Some(trafego) = &self.trafego {
            match &resultado {
                Poll::Ready(Ok(())) if buf.filled().len() > antes => {
                    trafego.recebeu(&buf.filled()[antes..]);
                }
                Poll::Ready(Ok(())) if cabia => trafego.encerrou(),
                Poll::Ready(Err(_)) => trafego.encerrou(),
                _ => {}
            }
        }
        resultado
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for ComPrazo<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        dados: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.marcar();
        if self.vencido {
            return Poll::Ready(Err(Self::erro()));
        }
        if let Poll::Ready(resultado) = Pin::new(&mut self.interno).poll_write(cx, dados) {
            self.espera = None;
            return Poll::Ready(resultado);
        }
        let prazo = self.prazo;
        let espera = self
            .espera
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(prazo)));
        if espera.as_mut().poll(cx).is_pending() {
            return Poll::Pending;
        }
        self.vencido = true;
        warn!(
            segundos = prazo.as_secs(),
            "o cliente parou de receber; encerrando a conexão"
        );
        Poll::Ready(Err(Self::erro()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.marcar();
        if self.vencido {
            return Poll::Ready(Err(Self::erro()));
        }
        Pin::new(&mut self.interno).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.marcar();
        Pin::new(&mut self.interno).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::time::Instant;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    async fn par(prazo: Duration) -> (ComPrazo<TcpStream>, TcpStream) {
        let mut fonte = Fonte::ouvir("127.0.0.1:0".parse().unwrap()).unwrap();
        let cliente = TcpStream::connect(fonte.endereco().unwrap());
        let (aceito, cliente) = tokio::join!(fonte.accept(), cliente);
        let mut aceito = aceito.unwrap().unwrap().stream;
        aceito.prazo = prazo;
        (aceito, cliente.unwrap())
    }

    #[tokio::test]
    async fn cliente_que_para_de_ler_derruba_a_escrita() {
        let (mut servidor, _cliente) = par(Duration::from_millis(500)).await;
        let bloco = vec![0; 64 * 1024];
        let inicio = Instant::now();
        let erro = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Err(erro) = servidor.write_all(&bloco).await {
                    break erro;
                }
            }
        })
        .await
        .expect("a escrita ficou presa");
        assert_eq!(erro.kind(), io::ErrorKind::TimedOut);
        assert!(inicio.elapsed() >= Duration::from_millis(500));
        // Depois de vencido, nada mais espera.
        assert!(servidor.write_all(&bloco).await.is_err());
        assert!(servidor.flush().await.is_err());
    }

    #[tokio::test]
    async fn cliente_lento_mas_lendo_continua() {
        let (mut servidor, mut cliente) = par(Duration::from_millis(500)).await;
        let leitura = tokio::spawn(async move {
            let mut bloco = vec![0; 256 * 1024];
            // Pausas menores que o prazo, somando bem mais que ele.
            while cliente.read(&mut bloco).await.is_ok_and(|n| n > 0) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let bloco = vec![0; 64 * 1024];
        let inicio = Instant::now();
        while inicio.elapsed() < Duration::from_millis(1500) {
            servidor.write_all(&bloco).await.unwrap();
        }
        drop(servidor);
        leitura.await.unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn enlace_ocioso_continua_dando_sinal() {
        let trafegos = Trafegos::default();
        let mut fonte = Fonte::ouvir("127.0.0.1:0".parse().unwrap())
            .unwrap()
            .observando(trafegos.clone());
        let cliente = TcpStream::connect(fonte.endereco().unwrap());
        let (aceito, cliente) = tokio::join!(fonte.accept(), cliente);
        let aceito = aceito.unwrap().unwrap().stream;
        let trafego = trafegos
            .tomar(cliente.unwrap().local_addr().unwrap())
            .unwrap();
        // Sem tráfego nenhum, só as sondas mantêm o sinal recente.
        for _ in 0..16 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let silencio = trafego.silencio().unwrap();
            assert!(silencio < Duration::from_millis(1800), "{silencio:?}");
        }
        drop(aceito);
        assert_eq!(trafego.silencio(), None);
    }

    #[tokio::test]
    async fn o_socket_aceito_tem_keepalive() {
        let (servidor, _cliente) = par(PRAZO_ESCRITA).await;
        let socket = SockRef::from(&servidor.interno);
        assert!(socket.keepalive().unwrap());
        assert!(socket.tcp_nodelay().unwrap());
        #[cfg(target_os = "linux")]
        assert_eq!(socket.tcp_user_timeout().unwrap(), Some(PRAZO_TCP));
    }
}
