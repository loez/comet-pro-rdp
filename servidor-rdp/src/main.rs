use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use tokio::signal::unix::{SignalKind, signal};

use ironrdp_server::{ConnectionPolicy, Credentials, RdpServer, TlsIdentityCtx};
use servidor_rdp::comum::Dimensoes;
use servidor_rdp::config::Config;
use servidor_rdp::kvmd::{Kvmd, OpcoesEntrada};
use servidor_rdp::login::{self, Modo};
use servidor_rdp::video::{FonteVideo, arquivo::Arquivo, memsink::Memsink};
use servidor_rdp::{area, audio, rede, sessao};
use tracing::info;
use tracing_subscriber::EnvFilter;

/// Certificado autoassinado, criado na primeira execução e reaproveitado.
fn identidade_tls(pasta: &Path) -> anyhow::Result<TlsIdentityCtx> {
    let certificado = pasta.join("cert.pem");
    let chave = pasta.join("chave.pem");
    if !certificado.exists() || !chave.exists() {
        std::fs::create_dir_all(pasta)?;
        let gerado = rcgen::generate_simple_self_signed(vec!["comet-rdp".to_owned()])?;
        std::fs::write(&certificado, gerado.cert.pem())?;
        gravar_privado(&chave, gerado.signing_key.serialize_pem().as_bytes())?;
    }
    Ok(TlsIdentityCtx::init_from_paths(&certificado, &chave)?)
}

fn gravar_privado(caminho: &Path, dados: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(caminho)?
        .write_all(dados)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::args().nth(1).is_some_and(|a| a == "--version") {
        println!("servidor-rdp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,rustls=error".into()),
        )
        .init();
    info!(versao = env!("CARGO_PKG_VERSION"), "servidor-rdp iniciando");

    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = Config::ler(&args, std::env::var("RDP_SENHA").ok())?;

    let dimensoes = Dimensoes::nova(1920, 1080);
    let fonte: Arc<dyn FonteVideo> = match &config.memsink {
        Some(caminho) => {
            Arc::new(Memsink::novo(caminho).ligando_streamer(config.need_ustreamer.clone()))
        }
        None => Arc::new(Arquivo::novo(&config.video, 1920, 1080, config.fps)),
    };
    let (grafico, tela) = sessao::criar_video(fonte, dimensoes.clone(), config.ocultar_ponteiro);
    let kvmd = Kvmd::novo(
        config.kvmd_socket.clone(),
        dimensoes,
        OpcoesEntrada {
            rolagem: config.rolagem,
            bitrate: config.bitrate,
            zero_delay: config.zero_delay,
            teclado: config.teclado,
            teclado_auto: config.teclado_auto,
            colar_ctrl_v: config.colar_ctrl_v,
        },
    );
    let nla = matches!(config.modo, Modo::Nla { .. });
    let login = login::criar(kvmd.clone(), config.modo.clone());

    let identidade = identidade_tls(&config.certificado)?;
    let aceitador = identidade.make_acceptor()?;
    let construtor = RdpServer::builder().with_addr(config.escutar);
    let construtor = if nla {
        construtor.with_hybrid(aceitador, identidade.pub_key.clone())
    } else {
        construtor.with_tls(aceitador)
    };
    let som =
        (!config.audio.is_empty()).then(|| Box::new(audio::Audio::novo(config.audio.clone())) as _);
    let mut servidor = construtor
        .with_input_handler(kvmd.entrada())
        .with_display_handler(tela)
        .with_gfx_factory(Some(Box::new(grafico)))
        .with_sound_factory(som)
        .with_cliprdr_factory(area::fabrica(kvmd.clone()))
        .with_connection_handler(Some(login.conexoes))
        .with_credential_validator(login.validador)
        // Uma sessão por vez: um desconhecido não derruba quem está conectado.
        .with_connection_policy(ConnectionPolicy::Queue)
        // Inclui o tempo de a pessoa digitar a senha no cliente.
        .with_negotiation_timeout(Duration::from_secs(45))
        .build();
    if let (true, Some(senha)) = (nla, config.senha) {
        servidor.set_credentials(Some(Credentials {
            username: config.usuario,
            password: senha,
            domain: None,
        }));
    }

    let mut fonte = rede::Fonte::ouvir(config.escutar)
        .with_context(|| format!("ouvindo em {}", config.escutar))?
        .observando(login.trafegos);
    info!(endereco = %config.escutar, modo = if nla { "nla" } else { "tls" }, "aguardando clientes");
    let mut terminar = signal(SignalKind::terminate())?;
    tokio::select! {
        resultado = servidor.serve(&mut fonte) => resultado?,
        _ = tokio::signal::ctrl_c() => info!("encerrando"),
        _ = terminar.recv() => info!("encerrando"),
    }
    kvmd.sair().await;
    Ok(())
}
