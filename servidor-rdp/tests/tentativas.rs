//! O que conta no limite de tentativas do modo NLA, contra o servidor inteiro:
//! desistir antes de enviar a senha não conta, enviar uma senha errada conta.

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use sspi::credssp::{ClientMode, ClientState, CredSspClient, CredSspMode, NStatusCode, TsRequest};
use sspi::{AuthIdentity, Credentials, Username};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::version::{TLS12, TLS13};
use tokio_rustls::rustls::{
    ClientConfig, DigitallySignedStruct, SignatureScheme, SupportedProtocolVersion,
};

const VERSOES: [&SupportedProtocolVersion; 2] = [&TLS13, &TLS12];

struct Servidor {
    processo: Child,
    certificado: PathBuf,
    endereco: SocketAddr,
}

impl Drop for Servidor {
    fn drop(&mut self) {
        let _ = self.processo.kill();
        let _ = self.processo.wait();
        let _ = std::fs::remove_dir_all(&self.certificado);
    }
}

impl Servidor {
    fn iniciar() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let endereco = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let certificado = std::env::temp_dir().join(format!(
            "rdp-tentativas-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let processo = Command::new(env!("CARGO_BIN_EXE_servidor-rdp"))
            .args(["--escutar", &endereco.to_string(), "--certificado"])
            .arg(&certificado)
            .env("RDP_SENHA", "senha-de-teste")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("servidor-rdp");
        Self {
            processo,
            certificado,
            endereco,
        }
    }

    /// TCP, X.224 e TLS. `None` se o servidor recusar a conexão.
    async fn conectar(
        &self,
        versao: &'static SupportedProtocolVersion,
    ) -> Option<TlsStream<TcpStream>> {
        let inicio = Instant::now();
        let mut fluxo = loop {
            match TcpStream::connect(self.endereco).await {
                Ok(fluxo) => break fluxo,
                Err(erro) => {
                    assert!(inicio.elapsed() < Duration::from_secs(10), "{erro}");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        };
        // TPKT, X.224 Connection Request e RDP_NEG_REQ pedindo TLS e CredSSP.
        let pedido = [3, 0, 0, 19, 14, 0xE0, 0, 0, 0, 0, 0, 1, 0, 8, 0, 3, 0, 0, 0];
        fluxo.write_all(&pedido).await.ok()?;
        let mut resposta = [0; 19];
        fluxo.read_exact(&mut resposta).await.ok()?;
        // O substituto pede um provedor, que os recursos da dependência já escolhem.
        #[allow(deprecated)]
        let config = ClientConfig::builder_with_protocol_versions(&[versao])
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(SemVerificacao))
            .with_no_client_auth();
        let nome = ServerName::try_from("comet-rdp").unwrap();
        let tls = TlsConnector::from(Arc::new(config))
            .connect(nome, fluxo)
            .await
            .expect("TLS");
        Some(tls)
    }

    async fn aceita(&self) -> bool {
        self.conectar(&TLS13).await.is_some()
    }
}

#[derive(Debug)]
struct SemVerificacao;

impl ServerCertVerifier for SemVerificacao {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, tokio_rustls::rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ED25519,
            SignatureScheme::RSA_PSS_SHA256,
        ]
    }
}

/// Cliente NTLM com a senha errada.
fn cliente_credssp() -> CredSspClient {
    CredSspClient::new(
        // Nunca é conferida: a senha é recusada antes.
        vec![0; 270],
        Credentials::AuthIdentity(AuthIdentity {
            username: Username::parse("comet").unwrap(),
            password: "senha-errada".to_owned().into(),
        }),
        CredSspMode::WithCredentials,
        ClientMode::Ntlm(Default::default()),
        "TERMSRV/comet-rdp".to_owned(),
    )
    .unwrap()
}

/// Próxima mensagem do cliente, já codificada.
fn passo(cliente: &mut CredSspClient, do_servidor: TsRequest) -> Vec<u8> {
    let estado = cliente.process(do_servidor).resolve_to_result().unwrap();
    let ClientState::ReplyNeeded(pedido) = estado else {
        panic!("o cliente terminou cedo");
    };
    let mut bytes = Vec::new();
    pedido.encode_ts_request(&mut bytes).unwrap();
    bytes
}

async fn receber(tls: &mut TlsStream<TcpStream>) -> TsRequest {
    let mut recebido = Vec::new();
    loop {
        if let Ok(tamanho) = TsRequest::read_length(recebido.as_slice())
            && recebido.len() >= tamanho
        {
            return TsRequest::from_buffer(&recebido).unwrap();
        }
        let mut bloco = [0; 4096];
        let lidos = tls.read(&mut bloco).await.unwrap();
        assert_ne!(lidos, 0, "o servidor fechou sem responder");
        recebido.extend_from_slice(&bloco[..lidos]);
    }
}

/// Espera o servidor fechar: a partir daí a tentativa já foi avaliada.
async fn ate_o_fim(mut tls: TlsStream<TcpStream>) {
    let mut bloco = [0; 4096];
    let fim = async { while tls.read(&mut bloco).await.is_ok_and(|n| n > 0) {} };
    tokio::time::timeout(Duration::from_secs(10), fim)
        .await
        .expect("o servidor não fechou");
}

/// Envia a prova de uma senha errada. Com `ler`, espera a recusa; sem, desiste
/// logo depois de enviar.
async fn errar_a_senha(servidor: &Servidor, versao: &'static SupportedProtocolVersion, ler: bool) {
    let mut tls = servidor
        .conectar(versao)
        .await
        .expect("recusada cedo demais");
    let mut cliente = cliente_credssp();
    tls.write_all(&passo(&mut cliente, TsRequest::default()))
        .await
        .unwrap();
    let desafio = receber(&mut tls).await;
    tls.write_all(&passo(&mut cliente, desafio)).await.unwrap();
    if ler {
        let recusa = receber(&mut tls).await;
        assert_eq!(recusa.error_code, Some(NStatusCode::LOGON_FAILURE));
    }
    tls.shutdown().await.unwrap();
    ate_o_fim(tls).await;
}

#[tokio::test]
async fn desistir_antes_de_enviar_a_senha_nao_conta() {
    let servidor = Servidor::iniciar();
    for versao in VERSOES {
        for _ in 0..3 {
            // Fecha com close_notify logo depois do TLS.
            let mut tls = servidor
                .conectar(versao)
                .await
                .expect("contou a desistência");
            tls.shutdown().await.unwrap();
            ate_o_fim(tls).await;
            // Some sem avisar.
            let tls = servidor.conectar(versao).await.expect("contou a queda");
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(tls);
            // Desiste depois de receber o desafio, sem responder a ele.
            let mut tls = servidor
                .conectar(versao)
                .await
                .expect("contou a desistência");
            let primeira = passo(&mut cliente_credssp(), TsRequest::default());
            tls.write_all(&primeira).await.unwrap();
            receber(&mut tls).await;
            tls.shutdown().await.unwrap();
            ate_o_fim(tls).await;
        }
    }
    // As cinco tentativas continuam inteiras.
    for _ in 0..5 {
        errar_a_senha(&servidor, &TLS13, true).await;
    }
    assert!(!servidor.aceita().await);
}

#[tokio::test]
async fn senha_errada_conta() {
    for versao in VERSOES {
        let servidor = Servidor::iniciar();
        for _ in 0..5 {
            errar_a_senha(&servidor, versao, true).await;
        }
        assert!(!servidor.aceita().await, "{versao:?}");
    }
}

#[tokio::test]
async fn senha_errada_conta_mesmo_sem_esperar_a_resposta() {
    for versao in VERSOES {
        let servidor = Servidor::iniciar();
        for _ in 0..5 {
            errar_a_senha(&servidor, versao, false).await;
        }
        assert!(!servidor.aceita().await, "{versao:?}");
    }
}

/// No NLA os recém-chegados autenticam várias de uma vez: as que ainda não têm
/// resultado contam, para não passarem juntas do limite.
#[tokio::test]
async fn tentativas_ao_mesmo_tempo_nao_passam_do_limite() {
    let servidor = Servidor::iniciar();
    let mut abertas = Vec::new();
    for _ in 0..5 {
        abertas.push(servidor.conectar(&TLS13).await.expect("recusada cedo"));
    }
    assert!(!servidor.aceita().await);
}
