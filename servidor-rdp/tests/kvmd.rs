//! Ponta a ponta contra o `kvmd_falso.py` (precisa de `python3`).

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use ironrdp_cliprdr::pdu::{ClipboardFormat, ClipboardFormatId, FormatDataResponse};
use ironrdp_server::{
    ConnectionInfo, CredentialDecision, Credentials, KeyboardEvent, MouseButton, MouseEvent,
    RdpServerInputHandler, ServerEvent,
};
use serde_json::{Value, json};
use servidor_rdp::comum::Dimensoes;
use servidor_rdp::kvmd::{Kvmd, OpcoesEntrada, ResultadoLogin, Teclado};
use servidor_rdp::login::{self, Modo};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;

struct Falso {
    processo: Child,
    pasta: PathBuf,
}

impl Falso {
    async fn iniciar() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        // Curto: o caminho de um socket no macOS tem limite de 104 bytes.
        let nome = format!(
            "k{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        let pasta = std::env::temp_dir().join(nome);
        std::fs::create_dir_all(&pasta).unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/kvmd_falso.py");
        let processo = Command::new("python3")
            .args(["-I", script])
            .arg(pasta.join("s"))
            .arg(pasta.join("r"))
            .spawn()
            .expect("python3");
        let falso = Self { processo, pasta };
        let inicio = Instant::now();
        while UnixStream::connect(falso.socket()).await.is_err() {
            assert!(
                inicio.elapsed() < Duration::from_secs(10),
                "o kvmd falso não subiu"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        falso
    }

    fn socket(&self) -> PathBuf {
        self.pasta.join("s")
    }

    fn kvmd(&self) -> Kvmd {
        self.kvmd_com_taxa(0)
    }

    fn kvmd_com_taxa(&self, bitrate: u32) -> Kvmd {
        self.kvmd_com(bitrate, true)
    }

    fn kvmd_com(&self, bitrate: u32, zero_delay: bool) -> Kvmd {
        Kvmd::novo(
            Some(self.socket()),
            Dimensoes::nova(1920, 1080),
            OpcoesEntrada {
                rolagem: 4,
                bitrate,
                zero_delay,
                teclado: Default::default(),
                teclado_auto: false,
                colar_ctrl_v: false,
            },
        )
    }

    fn registro(&self) -> Vec<Value> {
        let texto = std::fs::read_to_string(self.pasta.join("r")).unwrap_or_default();
        texto
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    fn de_tipo(&self, tipo: &str) -> Vec<Value> {
        self.registro()
            .into_iter()
            .filter(|v| v["tipo"] == tipo)
            .collect()
    }

    fn binarias(&self) -> Vec<String> {
        self.de_tipo("bin")
            .iter()
            .map(|v| v["hex"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn esperar(&self, tipo: &str, quantos: usize) -> Vec<Value> {
        let inicio = Instant::now();
        loop {
            let achados = self.de_tipo(tipo);
            if achados.len() >= quantos {
                return achados;
            }
            assert!(
                inicio.elapsed() < Duration::from_secs(10),
                "esperando {quantos} {tipo}: {:?}",
                self.registro()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn controle(&self, caminho: &str) {
        let mut fluxo = UnixStream::connect(self.socket()).await.unwrap();
        let pedido = format!("POST {caminho} HTTP/1.1\r\nHost: x\r\n\r\n");
        fluxo.write_all(pedido.as_bytes()).await.unwrap();
        let mut resposta = Vec::new();
        fluxo.read_to_end(&mut resposta).await.unwrap();
    }
}

impl Drop for Falso {
    fn drop(&mut self) {
        let _ = self.processo.kill();
        let _ = self.processo.wait();
        let _ = std::fs::remove_dir_all(&self.pasta);
    }
}

fn ip() -> IpAddr {
    IpAddr::from([192, 168, 1, 50])
}

fn par() -> SocketAddr {
    SocketAddr::new(ip(), 50000)
}

fn tecla(kvmd: &Kvmd, code: u8, extended: bool, apertada: bool) {
    let evento = if apertada {
        KeyboardEvent::Pressed {
            code,
            extended,
            extended1: false,
        }
    } else {
        KeyboardEvent::Released {
            code,
            extended,
            extended1: false,
        }
    };
    kvmd.entrada().keyboard(evento);
}

fn credenciais(usuario: &str, senha: &str) -> Credentials {
    Credentials {
        username: usuario.to_owned(),
        password: senha.to_owned(),
        domain: None,
    }
}

fn contador(kvmd: &Kvmd) -> Arc<AtomicU32> {
    let quedas = Arc::new(AtomicU32::new(0));
    let q = Arc::clone(&quedas);
    kvmd.ao_cair(Arc::new(move || {
        q.fetch_add(1, Ordering::SeqCst);
    }));
    quedas
}

#[tokio::test]
async fn respostas_do_login() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    assert_eq!(
        kvmd.entrar("admin", "errada", ip()).await.unwrap(),
        ResultadoLogin::Recusado
    );
    assert_eq!(
        kvmd.entrar("admin", "doispassos", ip()).await.unwrap(),
        ResultadoLogin::DoisPassos
    );
    assert_eq!(
        kvmd.entrar("admin", "bloqueado", ip()).await.unwrap(),
        ResultadoLogin::Bloqueado { segundos: 123 }
    );
    assert!(falso.de_tipo("ws_aberto").is_empty());
    let login = &falso.de_tipo("login")[0];
    assert_eq!(login["ip"], "192.168.1.50");
    assert_eq!(login["expire"], "0");

    let sem_kvmd = Kvmd::novo(
        Some(falso.pasta.join("nada")),
        Dimensoes::nova(800, 600),
        OpcoesEntrada {
            rolagem: 4,
            bitrate: 0,
            zero_delay: true,
            teclado: Default::default(),
            teclado_auto: false,
            colar_ctrl_v: false,
        },
    );
    assert!(sem_kvmd.entrar("admin", "certa", ip()).await.is_err());
}

#[tokio::test]
async fn entrada_ponta_a_ponta_e_saida_solta_tudo() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    assert_eq!(
        kvmd.entrar("admin", "certa", ip()).await.unwrap(),
        ResultadoLogin::Aceito
    );
    let ws = &falso.esperar("ws_aberto", 1).await[0];
    assert_eq!(ws["consulta"], json!({"stream": "1"}));
    assert_eq!(ws["agente"], "comet-rdp");
    let ajustes = falso.esperar("set_params", 3).await;
    assert_eq!(ajustes[0]["consulta"], json!({"mouse_output": "usb"}));
    assert_eq!(ajustes[1]["consulta"], json!({"gl_webrtc": "0"}));
    assert_eq!(ajustes[2]["consulta"], json!({"zero_delay": "1"}));
    // O ping do servidor é respondido porque o socket é lido sempre.
    falso.esperar("pong", 1).await;

    tecla(&kvmd, 0x1E, false, true);
    kvmd.entrada().mouse(MouseEvent::Button {
        x: 1919,
        y: 1079,
        button: MouseButton::Left,
        pressed: true,
    });
    kvmd.entrada()
        .mouse(MouseEvent::VerticalScroll { value: 120 });
    falso.esperar("bin", 4).await;
    assert_eq!(
        falso.binarias(),
        ["0181001e", "037fff7fff", "02810110", "05000004"]
    );

    kvmd.sair().await;
    falso.esperar("logout", 1).await;
    falso.esperar("ws_fechado", 1).await;
    assert_eq!(falso.binarias()[4..], ["0180001e", "02800110"]);
}

#[tokio::test]
async fn taxa_e_reaplicada_quando_a_fonte_volta() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd_com_taxa(20_000);
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    falso.esperar("ws_aberto", 1).await;
    let taxas = || -> Vec<String> {
        falso
            .de_tipo("set_params")
            .iter()
            .filter_map(|v| v["consulta"]["h264_bitrate"].as_str().map(str::to_owned))
            .collect()
    };
    // Pedido inicial, mais "zero_delay", "gl_webrtc" e "mouse_output".
    falso.esperar("set_params", 4).await;
    assert_eq!(taxas(), ["20000"]);

    falso.controle("/_/fonte?online=0").await;
    falso.controle("/_/fonte?online=1").await;
    // Estado repetido não reagenda nem repete os pedidos.
    falso.controle("/_/fonte?online=1").await;
    falso.esperar("set_params", 6).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(taxas(), ["20000", "19999", "20000"]);
    // O kvmd guarda o zero_delay: a volta do sinal não o repete.
    let pedidos = falso.de_tipo("set_params");
    let com_zero_delay = pedidos
        .iter()
        .filter(|v| !v["consulta"]["zero_delay"].is_null());
    assert_eq!(com_zero_delay.count(), 1);
    kvmd.sair().await;
}

#[tokio::test]
async fn taxa_adaptada_vai_ao_kvmd_e_a_configurada_volta_ao_sair() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd_com_taxa(20_000);
    let video = kvmd.estado_video();
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    falso.esperar("set_params", 4).await;

    video.taxa.send_replace(Some(14_000));
    let pedidos = falso.esperar("set_params", 5).await;
    assert_eq!(pedidos[4]["consulta"], json!({"h264_bitrate": "14000"}));
    kvmd.sair().await;
    let pedidos = falso.esperar("set_params", 6).await;
    assert_eq!(pedidos[5]["consulta"], json!({"h264_bitrate": "20000"}));
}

#[tokio::test]
async fn falta_de_sinal_informada_pelo_kvmd() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    let video = kvmd.estado_video();
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    falso.esperar("ws_aberto", 1).await;
    for (caminho, sem_sinal) in [("/_/fonte?online=0", true), ("/_/fonte?online=1", false)] {
        falso.controle(caminho).await;
        let inicio = Instant::now();
        while video.sem_sinal.load(Ordering::Relaxed) != sem_sinal {
            assert!(inicio.elapsed() < Duration::from_secs(5), "{caminho}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    kvmd.sair().await;
}

/// `€ ° § ¿` no US-Internacional vão pelo keymap com AltGr; no ABNT2, o `°`
/// vai como teclas, entre os dois trechos.
#[tokio::test]
async fn caracteres_de_altgr_na_colagem() {
    let falso = Falso::iniciar().await;
    let us = Kvmd::novo(
        Some(falso.socket()),
        Dimensoes::nova(1920, 1080),
        OpcoesEntrada {
            rolagem: 4,
            bitrate: 0,
            zero_delay: true,
            teclado: Teclado::UsInternacional,
            teclado_auto: false,
            colar_ctrl_v: false,
        },
    );
    us.entrar("admin", "certa", ip()).await.unwrap();
    us.digitar("5€ 2° § ¿").await.unwrap();
    let print = &falso.de_tipo("print")[0];
    assert_eq!(print["texto"], "5€ 2° § ¿");
    assert_eq!(print["consulta"]["keymap"], "en-us-altgr-intl");
    us.sair().await;

    let abnt2 = falso.kvmd();
    abnt2.entrar("admin", "certa", ip()).await.unwrap();
    falso.esperar("ws_aberto", 2).await;
    let antes = falso.binarias().len();
    abnt2.digitar("20°C").await.unwrap();
    let prints = falso.de_tipo("print");
    assert_eq!(prints.len(), 3);
    assert_eq!(prints[1]["texto"], "20");
    assert_eq!(prints[2]["texto"], "C");
    // AltGr+E.
    assert_eq!(
        falso.binarias()[antes..],
        ["01810064", "01810012", "01800012", "01800064"]
    );
    // Entre os dois trechos, na ordem.
    let registro = falso.registro();
    let posicao = |texto: &str| registro.iter().position(|v| v["texto"] == texto).unwrap();
    let tecla = registro
        .iter()
        .rposition(|v| v["hex"] == "01800064")
        .unwrap();
    assert!(posicao("20") < tecla && tecla < posicao("C"));
    abnt2.sair().await;
}

/// Sem o keymap com AltGr no Comet, o resto é colado pelo `en-us` e o `€` vai
/// como teclas, no lugar dele.
#[tokio::test]
async fn sem_o_keymap_com_altgr_os_caracteres_vao_por_teclas() {
    let falso = Falso::iniciar().await;
    let us = Kvmd::novo(
        Some(falso.socket()),
        Dimensoes::nova(1920, 1080),
        OpcoesEntrada {
            rolagem: 4,
            bitrate: 0,
            zero_delay: true,
            teclado: Teclado::UsInternacional,
            teclado_auto: false,
            colar_ctrl_v: false,
        },
    );
    us.entrar("admin", "certa", ip()).await.unwrap();
    falso.controle("/_/sem_altgr").await;
    falso.esperar("ws_aberto", 1).await;
    let antes = falso.binarias().len();
    us.digitar("ab€cd").await.unwrap();
    assert_eq!(falso.de_tipo("print_recusado").len(), 1);
    let prints = falso.de_tipo("print");
    let textos: Vec<_> = prints.iter().map(|p| p["texto"].clone()).collect();
    assert_eq!(textos, ["ab", "cd"]);
    assert!(prints.iter().all(|p| p["consulta"]["keymap"] == "en-us"));
    // AltGr+5.
    assert_eq!(
        falso.binarias()[antes..],
        ["01810064", "01810006", "01800006", "01800064"]
    );
    us.sair().await;
}

/// Com `bitrate = 0` o serviço não pede taxa nenhuma, nem a 0.
#[tokio::test]
async fn sem_taxa_configurada_nada_e_pedido() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd_com_taxa(0);
    let video = kvmd.estado_video();
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    falso.esperar("set_params", 3).await;
    video.taxa.send_replace(None);
    video.taxa.send_replace(Some(14_000));
    tokio::time::sleep(Duration::from_millis(300)).await;
    kvmd.sair().await;
    let pedidos = falso.de_tipo("set_params");
    assert_eq!(pedidos.len(), 3, "{pedidos:?}");
}

#[tokio::test]
async fn zero_delay_pode_ser_desativado() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd_com(0, false);
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    let ajustes = falso.esperar("set_params", 3).await;
    assert_eq!(ajustes[2]["consulta"], json!({"zero_delay": "0"}));
    kvmd.sair().await;
}

#[tokio::test]
async fn sincronismo_usa_os_leds_do_kvmd() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    let flags = ironrdp_pdu::input::fast_path::SynchronizeFlags::CAPS_LOCK;
    kvmd.entrada().keyboard(KeyboardEvent::Synchronize(flags));
    falso.esperar("bin", 2).await;
    assert_eq!(falso.binarias(), ["0181003a", "0180003a"]);
    kvmd.sair().await;
}

#[tokio::test]
async fn nova_sessao_substitui_a_anterior() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    let quedas = contador(&kvmd);
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    falso.esperar("logout", 1).await;
    falso.esperar("ws_aberto", 2).await;
    kvmd.sair().await;
    falso.esperar("logout", 2).await;
    assert_eq!(quedas.load(Ordering::SeqCst), 0);
}

/// Quando um cliente assume a sessão: no kvmd, o logout encerra todos os logins
/// do usuário, então o novo só pode começar depois do logout do antigo.
#[tokio::test]
async fn sessao_em_segundo_plano_espera_a_anterior_sair() {
    let falso = Falso::iniciar().await;
    falso.controle("/_/logout_lento").await;
    let kvmd = falso.kvmd();
    kvmd.entrar_em_segundo_plano("admin".into(), "certa".into(), ip());
    falso.esperar("ws_aberto", 1).await;
    tecla(&kvmd, 0x1E, false, true);
    falso.esperar("bin", 1).await;

    kvmd.encerrar();
    kvmd.entrar_em_segundo_plano("admin".into(), "certa".into(), ip());
    tecla(&kvmd, 0x30, false, true);
    falso.esperar("bin", 3).await;

    // A tecla do antigo é solta antes de chegar a do novo.
    assert_eq!(falso.binarias(), ["0181001e", "0180001e", "01810030"]);
    let ordem: Vec<String> = falso
        .registro()
        .iter()
        .filter_map(|v| v["tipo"].as_str().map(str::to_owned))
        .filter(|t| t == "login" || t == "logout")
        .collect();
    assert_eq!(ordem, ["login", "logout", "login"]);
    kvmd.sair().await;
}

#[tokio::test]
async fn queda_do_kvmd_avisa_uma_vez() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    let quedas = contador(&kvmd);
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    falso.esperar("ws_aberto", 1).await;
    falso.controle("/_/derrubar").await;
    let inicio = Instant::now();
    while quedas.load(Ordering::SeqCst) == 0 {
        assert!(inicio.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(kvmd.digitar("x").await.is_err());
    assert_eq!(quedas.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn digitacao_e_cancelada_ao_sair() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    kvmd.digitar("linha 1\r\nação").await.unwrap();
    let print = &falso.de_tipo("print")[0];
    assert_eq!(print["texto"], "linha 1\nação");
    assert_eq!(
        print["consulta"],
        json!({"keymap": "pt-br", "limit": "0", "slow": "true"})
    );

    let outro = kvmd.clone();
    let tarefa = tokio::spawn(async move { outro.digitar("demorado").await });
    falso.esperar("print", 2).await;
    kvmd.sair().await;
    assert!(tarefa.await.unwrap().is_err());
    falso.esperar("print_cancelado", 1).await;
}

#[tokio::test]
async fn modo_tls_valida_no_kvmd_limita_e_sai() {
    let falso = Falso::iniciar().await;
    let mut login = login::criar(
        falso.kvmd(),
        Modo::Tls {
            senha_propria: None,
        },
    );
    let validador = login.validador.take().unwrap();

    assert!(login.conexoes.on_accept(par()));
    let decisao = validador
        .validate(&credenciais(".\\admin", "certa"))
        .await
        .unwrap();
    assert_eq!(decisao, CredentialDecision::Accept);
    login.conexoes.on_disconnected(par(), Duration::ZERO, None);
    falso.esperar("logout", 1).await;

    // Senha vazia não chega ao kvmd nem conta no limite.
    assert!(login.conexoes.on_accept(par()));
    let decisao = validador.validate(&credenciais("admin", "")).await.unwrap();
    assert_eq!(decisao, CredentialDecision::Reject);
    assert_eq!(falso.de_tipo("login").len(), 1);

    for _ in 0..5 {
        assert!(login.conexoes.on_accept(par()));
        let decisao = validador
            .validate(&credenciais("admin", "errada"))
            .await
            .unwrap();
        assert_eq!(decisao, CredentialDecision::Reject);
        login.conexoes.on_disconnected(par(), Duration::ZERO, None);
    }
    assert!(!login.conexoes.on_accept(par()));
    assert!(login.conexoes.on_accept("192.168.1.51:1".parse().unwrap()));
}

#[tokio::test]
async fn modo_nla_abre_sessao_com_a_credencial_propria() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    let modo = Modo::Nla {
        credencial_kvmd: Some(("admin".into(), "certa".into())),
    };
    let mut login = login::criar(kvmd.clone(), modo);
    assert!(login.validador.is_none());

    assert!(login.conexoes.on_accept(par()));
    login.conexoes.on_authenticated(true, None);
    let info = ConnectionInfo::new(0x416, ironrdp_pdu::gcc::KeyboardType(4), String::new());
    login.conexoes.on_connection_info(&info);
    // Entrada que chega antes de o login terminar não se perde.
    tecla(&kvmd, 0x1E, false, true);
    falso.esperar("bin", 1).await;
    assert_eq!(falso.binarias(), ["0181001e"]);
    assert_eq!(falso.de_tipo("login")[0]["ip"], "192.168.1.50");

    login.conexoes.on_disconnected(par(), Duration::ZERO, None);
    falso.esperar("logout", 1).await;
    assert_eq!(falso.binarias(), ["0181001e", "0180001e"]);

    for _ in 0..5 {
        assert!(login.conexoes.on_accept(par()));
        login.conexoes.on_authenticated(false, Some("senha"));
    }
    assert!(!login.conexoes.on_accept(par()));
}

#[tokio::test]
async fn texto_copiado_e_digitado_no_atalho_e_queda_desconecta() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    let mut fabrica = servidor_rdp::area::fabrica(kvmd.clone()).unwrap();
    let (remetente, mut eventos) = tokio::sync::mpsc::unbounded_channel();
    fabrica.set_sender(remetente);
    let mut area = fabrica.build_cliprdr_backend();
    kvmd.entrar("admin", "certa", ip()).await.unwrap();

    area.on_remote_copy(&[ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)]);
    assert!(matches!(
        eventos.recv().await,
        Some(ServerEvent::Clipboard(_))
    ));
    area.on_format_data_response(FormatDataResponse::new_unicode_string("senha do alvo"));
    assert!(!format!("{area:?}").contains("senha do alvo"));

    tecla(&kvmd, 0x1D, false, true);
    tecla(&kvmd, 0x38, false, true);
    tecla(&kvmd, 0x52, true, true);
    let print = falso.esperar("print", 1).await;
    assert_eq!(print[0]["texto"], "senha do alvo");
    // Os modificadores foram soltos antes.
    assert_eq!(
        falso.binarias(),
        ["0181001d", "01810038", "0180001d", "01800038"]
    );

    falso.controle("/_/derrubar").await;
    let evento = tokio::time::timeout(Duration::from_secs(10), eventos.recv())
        .await
        .unwrap();
    assert!(matches!(evento, Some(ServerEvent::Disconnect(_))));
}

#[tokio::test]
async fn uma_colagem_por_vez_e_o_atalho_de_novo_cancela() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    let mut fabrica = servidor_rdp::area::fabrica(kvmd.clone()).unwrap();
    let (remetente, _eventos) = tokio::sync::mpsc::unbounded_channel();
    fabrica.set_sender(remetente);
    let mut area = fabrica.build_cliprdr_backend();
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    area.on_remote_copy(&[ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)]);
    area.on_format_data_response(FormatDataResponse::new_unicode_string("demorado"));

    let atalho = || {
        tecla(&kvmd, 0x1D, false, true);
        tecla(&kvmd, 0x38, false, true);
        tecla(&kvmd, 0x52, true, true);
        tecla(&kvmd, 0x52, true, false);
    };
    atalho();
    falso.esperar("print", 1).await;
    atalho();
    falso.esperar("print_cancelado", 1).await;
    assert_eq!(falso.de_tipo("print").len(), 1);

    // Depois de cancelada, o atalho volta a colar.
    atalho();
    falso.esperar("print", 2).await;
    kvmd.sair().await;
    falso.esperar("print_cancelado", 2).await;
}

#[tokio::test]
async fn rede_engasgada_solta_teclas_e_botoes_sem_encerrar() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    let silencio = Arc::new(AtomicU32::new(0));
    let leitura = Arc::clone(&silencio);
    kvmd.observar_enlace(Arc::new(move || {
        Some(Duration::from_millis(
            leitura.load(Ordering::Relaxed).into(),
        ))
    }));
    kvmd.entrar("admin", "certa", ip()).await.unwrap();

    tecla(&kvmd, 0x0E, false, true);
    kvmd.entrada().mouse(MouseEvent::Button {
        x: 0,
        y: 0,
        button: MouseButton::Left,
        pressed: true,
    });
    // Sinal recente: o que está apertado continua apertado.
    silencio.store(1500, Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(falso.binarias(), ["0181000e", "0380008000", "02810110"]);

    silencio.store(2600, Ordering::Relaxed);
    falso.esperar("bin", 5).await;
    assert_eq!(falso.binarias()[3..], ["0180000e", "02800110"]);

    // A soltura atrasada da tecla não gera nada, e a sessão continua.
    silencio.store(0, Ordering::Relaxed);
    tecla(&kvmd, 0x0E, false, false);
    tecla(&kvmd, 0x0E, false, true);
    falso.esperar("bin", 6).await;
    assert_eq!(falso.binarias()[5..], ["0181000e"]);
    assert!(falso.de_tipo("logout").is_empty());
    kvmd.sair().await;
}

#[tokio::test]
async fn movimentos_sao_limitados_e_o_ultimo_chega() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    let inicio = Instant::now();
    for x in 0..100 {
        kvmd.entrada().mouse(MouseEvent::Move { x, y: 0 });
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    kvmd.entrada().mouse(MouseEvent::Move { x: 1919, y: 0 });
    let durou = inicio.elapsed();
    let fim = "037fff8000";
    while falso.binarias().last().map(String::as_str) != Some(fim) {
        assert!(
            inicio.elapsed() < Duration::from_secs(10),
            "{:?}",
            falso.binarias()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let maximo = durou.as_millis() as usize / 10 + 3;
    let enviados = falso.binarias().len();
    assert!(enviados <= maximo, "{enviados} em {durou:?}");
    kvmd.sair().await;
}

/// Uma sessão substituída durante a espera antes de colar não cola na seguinte.
#[tokio::test]
async fn sessao_substituida_nao_cola_na_seguinte() {
    let falso = Falso::iniciar().await;
    let kvmd = falso.kvmd();
    let pedidos = Arc::new(AtomicU32::new(0));
    let contador = Arc::clone(&pedidos);
    kvmd.ao_pedir_colagem(Arc::new(move || {
        contador.fetch_add(1, Ordering::SeqCst);
    }));
    kvmd.entrar_em_segundo_plano("admin".into(), "certa".into(), ip());
    falso.esperar("ws_aberto", 1).await;
    tecla(&kvmd, 0x1D, false, true);
    tecla(&kvmd, 0x38, false, true);
    tecla(&kvmd, 0x52, true, true);
    // Os modificadores soltos no alvo vêm antes do pedido de colagem.
    falso.esperar("bin", 4).await;
    kvmd.encerrar();
    kvmd.entrar_em_segundo_plano("admin".into(), "certa".into(), ip());
    falso.esperar("ws_aberto", 2).await;
    assert_eq!(pedidos.load(Ordering::SeqCst), 0);
    kvmd.sair().await;
}

#[tokio::test]
async fn encerrar_cancela_a_colagem_antes_do_logout() {
    let falso = Falso::iniciar().await;
    falso.controle("/_/logout_lento").await;
    let kvmd = falso.kvmd();
    kvmd.entrar("admin", "certa", ip()).await.unwrap();
    let digitando = tokio::spawn({
        let kvmd = kvmd.clone();
        async move { kvmd.digitar("demorado").await }
    });
    falso.esperar("print", 1).await;
    kvmd.encerrar();
    assert!(digitando.await.unwrap().is_err());
    // O logout ainda está em curso quando a digitação já foi interrompida.
    falso.esperar("print_cancelado", 1).await;
    assert!(falso.de_tipo("logout").is_empty());
    kvmd.sair().await;
}
