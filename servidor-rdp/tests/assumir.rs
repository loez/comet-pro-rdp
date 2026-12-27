//! Um segundo cliente NLA assume a sessão, contra o servidor inteiro, com um
//! cliente RDP completo e o `kvmd_falso.py` (precisa de `python3`).

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ironrdp_connector::{ClientConnector, Config, Credentials, DesktopSize};
use ironrdp_pdu::rdp::headers::{ShareControlHeader, ShareControlPdu, ShareDataPdu};
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
use ironrdp_pdu::rdp::session_info::InfoData;
use ironrdp_pdu::{gcc, mcs, x224::X224};
use ironrdp_tokio::{FramedWrite as _, TokioFramed};
use serde_json::Value;
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};

const SENHA: &str = "senha-de-teste";
const PRAZO: Duration = Duration::from_secs(20);

/// Tecla `A` apertada e solta, em fast-path.
const APERTAR: [u8; 4] = [0x04, 0x04, 0x00, 0x1E];
const SOLTAR: [u8; 4] = [0x04, 0x04, 0x01, 0x1E];

struct Ambiente {
    pasta: PathBuf,
    falso: Child,
    servidor: Child,
    endereco: SocketAddr,
}

impl Drop for Ambiente {
    fn drop(&mut self) {
        for processo in [&mut self.servidor, &mut self.falso] {
            let _ = processo.kill();
            let _ = processo.wait();
        }
        let _ = std::fs::remove_dir_all(&self.pasta);
    }
}

impl Ambiente {
    async fn iniciar() -> Self {
        // Curto: o caminho de um socket no macOS tem limite de 104 bytes.
        let pasta = std::env::temp_dir().join(format!("a{}", std::process::id()));
        std::fs::create_dir_all(&pasta).unwrap();
        std::fs::write(pasta.join("senha-kvmd"), "certa").unwrap();
        let endereco = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let falso = Command::new("python3")
            .args([
                "-I",
                concat!(env!("CARGO_MANIFEST_DIR"), "/tests/kvmd_falso.py"),
            ])
            .arg(pasta.join("s"))
            .arg(pasta.join("r"))
            .spawn()
            .expect("python3");
        let servidor = Command::new(env!("CARGO_BIN_EXE_servidor-rdp"))
            .args(["--escutar", &endereco.to_string(), "--certificado"])
            .arg(pasta.join("cert"))
            .arg("--kvmd-socket")
            .arg(pasta.join("s"))
            .args(["--kvmd-usuario", "admin", "--kvmd-senha-arquivo"])
            .arg(pasta.join("senha-kvmd"))
            .args(["--bitrate", "0"])
            .env("RDP_SENHA", SENHA)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("servidor-rdp");
        let ambiente = Self {
            pasta,
            falso,
            servidor,
            endereco,
        };
        let inicio = Instant::now();
        while !ambiente.pasta.join("s").exists() {
            assert!(inicio.elapsed() < PRAZO, "o kvmd falso não subiu");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        ambiente
    }

    async fn tcp(&self) -> TcpStream {
        let inicio = Instant::now();
        loop {
            match TcpStream::connect(self.endereco).await {
                Ok(fluxo) => return fluxo,
                Err(erro) => {
                    assert!(inicio.elapsed() < PRAZO, "{erro}");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        }
    }

    /// O que o kvmd falso viu, na ordem: `login`, `logout`, `ws_aberto` e as
    /// mensagens de entrada em hexadecimal.
    fn registro(&self) -> Vec<String> {
        let texto = std::fs::read_to_string(self.pasta.join("r")).unwrap_or_default();
        texto
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| match v["tipo"].as_str()? {
                "bin" => v["hex"].as_str().map(str::to_owned),
                t @ ("login" | "logout" | "ws_aberto") => Some(t.to_owned()),
                _ => None,
            })
            .collect()
    }

    fn quantos(&self, item: &str) -> usize {
        self.registro().iter().filter(|r| *r == item).count()
    }

    async fn esperar(&self, item: &str, quantos: usize) {
        let inicio = Instant::now();
        while self.quantos(item) < quantos {
            assert!(
                inicio.elapsed() < PRAZO,
                "esperando {quantos} {item}: {:?}",
                self.registro()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// O PDU com o cookie de reconexão automática.
fn e_cookie(bytes: &[u8]) -> bool {
    let Ok(X224(dados)) = ironrdp_core::decode::<X224<mcs::SendDataIndication<'_>>>(bytes) else {
        return false;
    };
    let Ok(controle) = ironrdp_core::decode::<ShareControlHeader>(&dados.user_data) else {
        return false;
    };
    let ShareControlPdu::Data(dados) = controle.share_control_pdu else {
        return false;
    };
    matches!(
        dados.share_data_pdu,
        ShareDataPdu::SaveSessionInfo(pdu) if matches!(
            &pdu.info_data,
            InfoData::LogonExtended(info) if info.auto_reconnect.is_some()
        )
    )
}

/// Uma sessão RDP estabelecida. Soltar fecha a conexão.
struct Cliente {
    enviar: mpsc::UnboundedSender<[u8; 4]>,
    /// O motivo enviado pelo servidor, quando ele fecha a conexão.
    fim: oneshot::Receiver<Option<ErrorInfo>>,
    /// Vira `true` quando chega o cookie de reconexão.
    cookie: watch::Receiver<bool>,
}

impl Cliente {
    async fn conectar(ambiente: &Ambiente, senha: &str) -> anyhow::Result<Self> {
        let fluxo = ambiente.tcp().await;
        let local = fluxo.local_addr()?;
        let mut framed = TokioFramed::new(fluxo);
        let mut conector = ClientConnector::new(configuracao(senha), local);
        let inicio = ironrdp_tokio::connect_begin(&mut framed, &mut conector).await?;
        let tls = tls(framed.into_inner_no_leftover()).await?;
        let chave = chave_publica(&tls.get_ref().1.peer_certificates().unwrap()[0]);
        let atualizado = ironrdp_tokio::mark_as_upgraded(inicio, &mut conector);
        let mut framed = TokioFramed::new(tls);
        ironrdp_tokio::connect_finalize(
            atualizado,
            conector,
            &mut framed,
            &mut ironrdp_tokio::reqwest::ReqwestNetworkClient::new(),
            "comet-rdp".to_owned().into(),
            chave,
            None,
        )
        .await?;

        let (enviar, mut pedidos) = mpsc::unbounded_channel::<[u8; 4]>();
        let (avisar, fim) = oneshot::channel();
        let (recebeu_cookie, cookie) = watch::channel(false);
        tokio::spawn(async move {
            let mut motivo = None;
            loop {
                tokio::select! {
                    pedido = pedidos.recv() => {
                        let Some(pedido) = pedido else { return };
                        if framed.write_all(&pedido).await.is_err() {
                            break;
                        }
                    }
                    lido = framed.read_pdu() => {
                        let Ok((_, bytes)) = lido else { break };
                        motivo = ler_motivo(&bytes).or(motivo);
                        if e_cookie(&bytes) {
                            recebeu_cookie.send_replace(true);
                        }
                    }
                }
            }
            let _ = avisar.send(motivo);
        });
        Ok(Self {
            enviar,
            fim,
            cookie,
        })
    }

    fn digitar(&self, bytes: [u8; 4]) {
        self.enviar.send(bytes).unwrap();
    }

    /// Envia uma tecla e confere que ela chegou ao kvmd: a sessão está de pé.
    async fn conferir(&self, ambiente: &Ambiente) {
        for (tecla, mensagem) in [(APERTAR, "0181001e"), (SOLTAR, "0180001e")] {
            let antes = ambiente.quantos(mensagem);
            self.digitar(tecla);
            ambiente.esperar(mensagem, antes + 1).await;
        }
    }
}

fn ler_motivo(bytes: &[u8]) -> Option<ErrorInfo> {
    let X224(dados) = ironrdp_core::decode::<X224<mcs::SendDataIndication<'_>>>(bytes).ok()?;
    let controle = ironrdp_core::decode::<ShareControlHeader>(&dados.user_data).ok()?;
    let ShareControlPdu::Data(dados) = controle.share_control_pdu else {
        return None;
    };
    match dados.share_data_pdu {
        ShareDataPdu::ServerSetErrorInfo(pdu) => Some(pdu.0),
        _ => None,
    }
}

fn configuracao(senha: &str) -> Config {
    #[allow(deprecated)]
    Config {
        desktop_size: DesktopSize {
            width: 1920,
            height: 1080,
        },
        monitor_layout: None,
        desktop_scale_factor: 0,
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        monitor_extended_layout: None,
        relative_mouse_input: false,
        enable_tls: false,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        credentials: Credentials::UsernamePassword {
            username: "comet".to_owned(),
            password: senha.to_owned(),
        },
        domain: None,
        client_build: 0,
        client_name: "teste".to_owned(),
        keyboard_type: gcc::KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        keyboard_layout: 0x416,
        connection_type: gcc::ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: None,
        dig_product_id: String::new(),
        client_dir: String::new(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: ironrdp_pdu::rdp::capability_sets::RailSupportLevel::empty(),
        platform: ironrdp_pdu::rdp::capability_sets::MajorPlatformType::UNIX,
        hardware_id: None,
        request_data: None,
        autologon: false,
        enable_audio_playback: false,
        enable_audio_capture: false,
        redirect_multiple_audio_devices: false,
        audio_playback_mode: None,
        performance_flags: Default::default(),
        license_cache: None,
        timezone_info: Default::default(),
        dynamic_time_zone: None,
        compression_type: None,
        enable_server_pointer: false,
        pointer_software_rendering: false,
        multitransport_flags: None,
        rdp_version: gcc::RdpVersion::V10_12,
        support_dyn_vc_gfx_protocol: false,
    }
}

async fn tls(fluxo: TcpStream) -> std::io::Result<TlsStream<TcpStream>> {
    // O substituto pede um provedor, que os recursos da dependência já escolhem.
    #[allow(deprecated)]
    let config = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(std::sync::Arc::new(SemVerificacao))
        .with_no_client_auth();
    let nome = ServerName::try_from("comet-rdp").unwrap();
    let mut tls = TlsConnector::from(std::sync::Arc::new(config))
        .connect(nome, fluxo)
        .await?;
    tls.flush().await?;
    Ok(tls)
}

/// O ponto da chave ECDSA P-384 do certificado gerado pelo servidor.
fn chave_publica(certificado: &CertificateDer<'_>) -> Vec<u8> {
    // BIT STRING de 98 bytes: nenhum bit sobrando e um ponto sem compressão.
    let inicio = certificado
        .windows(4)
        .position(|j| j == [0x03, 0x62, 0x00, 0x04])
        .expect("certificado sem chave P-384");
    certificado[inicio + 3..inicio + 3 + 97].to_vec()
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

#[tokio::test]
async fn so_quem_autentica_assume_a_sessao() {
    let ambiente = Ambiente::iniciar().await;
    let mut antigo = Cliente::conectar(&ambiente, SENHA).await.expect("antigo");
    ambiente.esperar("ws_aberto", 1).await;
    antigo.conferir(&ambiente).await;
    // Sem o cookie, o cliente não volta sozinho depois de uma queda de rede.
    tokio::time::timeout(PRAZO, antigo.cookie.wait_for(|c| *c))
        .await
        .expect("sem cookie de reconexão")
        .unwrap();

    // Um estranho calado e outro com a senha errada não derrubam ninguém.
    let mut calado = ambiente.tcp().await;
    calado
        .write_all(&[3, 0, 0, 19, 14, 0xE0, 0, 0, 0, 0, 0, 1, 0, 8, 0, 3, 0, 0, 0])
        .await
        .unwrap();
    let errado = Cliente::conectar(&ambiente, "senha-errada");
    let errado = tokio::time::timeout(PRAZO, errado)
        .await
        .expect("o segundo cliente ficou na fila");
    assert!(errado.is_err(), "a senha errada foi aceita");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(antigo.fim.try_recv().is_err(), "a sessão caiu");
    antigo.conferir(&ambiente).await;
    assert_eq!(ambiente.quantos("login"), 1);
    assert_eq!(ambiente.quantos("logout"), 0);

    // Quem autentica assume, com a tecla do antigo ainda apertada.
    antigo.digitar(APERTAR);
    ambiente.esperar("0181001e", 3).await;
    let soltas = ambiente.quantos("0180001e");
    let mut novo = tokio::time::timeout(PRAZO, Cliente::conectar(&ambiente, SENHA))
        .await
        .expect("o novo cliente ficou na fila")
        .expect("novo");
    let motivo = tokio::time::timeout(PRAZO, antigo.fim)
        .await
        .expect("o antigo não caiu")
        .unwrap();
    assert_eq!(
        motivo,
        Some(ErrorInfo::ProtocolIndependentCode(
            ProtocolIndependentCode::DisconnectedByOtherconnection
        ))
    );
    ambiente.esperar("ws_aberto", 2).await;

    // A tecla foi solta, e o logout feito, antes de o novo login começar.
    let registro = ambiente.registro();
    let segundo_login = registro.iter().rposition(|r| r == "login").unwrap();
    let antes = &registro[..segundo_login];
    assert_eq!(
        antes.iter().filter(|r| *r == "0180001e").count(),
        soltas + 1,
        "{registro:?}"
    );
    assert!(antes.iter().any(|r| r == "logout"), "{registro:?}");

    // Reconexão imediata de quem acabou de sair: ignorada (contra o pingue-pongue).
    let volta = tokio::time::timeout(PRAZO, Cliente::conectar(&ambiente, SENHA)).await;
    assert!(volta.expect("a volta ficou presa").is_err());
    novo.conferir(&ambiente).await;
    assert!(novo.fim.try_recv().is_err(), "o novo caiu");
    assert_eq!(ambiente.quantos("logout"), 1);
}
