use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use tokio::signal::unix::{SignalKind, signal};

use ironrdp_server::{Credentials, RdpServer, TlsIdentityCtx};
use servidor_rdp::comum::Dimensoes;
use servidor_rdp::config::Config;
use servidor_rdp::kvmd::{Kvmd, OpcoesEntrada};
use servidor_rdp::login::{self, Modo};
use servidor_rdp::video::{FonteVideo, arquivo::Arquivo, memsink::Memsink};
use servidor_rdp::{area, audio, rede, sessao, wol};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

/// Certificado autoassinado, criado na primeira execução e reaproveitado. Só é
/// recriado se faltar um dos arquivos ou se o par não servir para o TLS (vazio,
/// cortado, ou chave que não é a do certificado).
fn identidade_tls(pasta: &Path) -> anyhow::Result<TlsIdentityCtx> {
    let certificado = pasta.join("cert.pem");
    let chave = pasta.join("chave.pem");
    // Um erro de leitura não diz que o conteúdo é ruim: nada é substituído.
    let existe_certificado = legivel(&certificado)?;
    let existe_chave = legivel(&chave)?;
    if existe_certificado && existe_chave {
        match carregar(&certificado, &chave) {
            Ok(identidade) => return Ok(identidade),
            Err(erro) => {
                warn!(%erro, pasta = %pasta.display(), "certificado inválido; criando outro");
                // O par recusado fica guardado, para o caso de ter sido posto à mão.
                for arquivo in [&certificado, &chave] {
                    std::fs::rename(arquivo, arquivo.with_extension("pem.invalido"))?;
                }
            }
        }
    }
    std::fs::create_dir_all(pasta)?;
    let gerado = rcgen::generate_simple_self_signed(vec!["comet-rdp".to_owned()])?;
    gravar_atomico(&chave, gerado.signing_key.serialize_pem().as_bytes(), 0o600)?;
    gravar_atomico(&certificado, gerado.cert.pem().as_bytes(), 0o644)?;
    std::fs::File::open(pasta)?.sync_all()?;
    carregar(&certificado, &chave)
}

fn legivel(caminho: &Path) -> anyhow::Result<bool> {
    match std::fs::read(caminho) {
        Ok(_) => Ok(true),
        Err(erro) if erro.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(erro) => Err(erro).with_context(|| format!("lendo {}", caminho.display())),
    }
}

fn carregar(certificado: &Path, chave: &Path) -> anyhow::Result<TlsIdentityCtx> {
    let identidade = TlsIdentityCtx::init_from_paths(certificado, chave)?;
    // Confere também se a chave é a do certificado.
    identidade.make_acceptor()?;
    Ok(identidade)
}

/// Grava num temporário e troca o nome: uma queda no meio não deixa arquivo cortado.
fn gravar_atomico(caminho: &Path, dados: &[u8], modo: u32) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let temporario = caminho.with_extension("pem.novo");
    // Sobra de uma partida interrompida, que poderia ter outra permissão.
    match std::fs::remove_file(&temporario) {
        Err(erro) if erro.kind() != std::io::ErrorKind::NotFound => return Err(erro),
        _ => {}
    }
    let mut arquivo = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(modo)
        .open(&temporario)?;
    arquivo.write_all(dados)?;
    arquivo.sync_all()?;
    std::fs::rename(&temporario, caminho)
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
    let dimensoes_video = dimensoes.clone();
    let fonte: Arc<dyn FonteVideo> = match &config.memsink {
        Some(caminho) => {
            Arc::new(Memsink::novo(caminho).ligando_streamer(config.need_ustreamer.clone()))
        }
        None => Arc::new(Arquivo::novo(&config.video, 1920, 1080, config.fps)),
    };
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
    let (grafico, mut tela) = sessao::criar_video(fonte, dimensoes_video, config.ocultar_ponteiro);
    let estado = kvmd.estado_video();
    tela.opcoes(sessao::OpcoesVideo {
        taxa_maxima: if config.bitrate_adaptativo {
            config.bitrate
        } else {
            0
        },
        aviso_sem_sinal: config.aviso_sem_sinal,
        estado,
    });
    if !config.acordar.is_empty() {
        let enderecos = config.acordar.clone();
        kvmd.ao_abrir(Arc::new(move || wol::acordar(&enderecos)));
    }
    let nla = matches!(config.modo, Modo::Nla { .. });
    let cookie = match config.reconectar {
        true => login::cookie_de_reconexao(&config.modo).context("criando o cookie")?,
        false => None,
    };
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
        .with_auto_reconnect_cookie(cookie)
        .with_credential_validator(login.validador)
        // Uma sessão por vez. No NLA, quem autentica assume o lugar de quem
        // está conectado; um desconhecido não derruba ninguém.
        .with_connection_policy(login.politica)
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

#[cfg(test)]
mod testes {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use super::*;

    /// Pasta temporária dentro de target/, que o `cargo clean` leva embora.
    fn pasta(nome: &str) -> PathBuf {
        let unico = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/testes-tls")
            .join(format!("{nome}-{unico}"))
    }

    fn par(pasta: &Path) -> (Vec<u8>, Vec<u8>) {
        let ler = |nome| std::fs::read(pasta.join(nome)).unwrap();
        (ler("cert.pem"), ler("chave.pem"))
    }

    #[test]
    fn certificado_valido_nao_muda() {
        let pasta = pasta("valido");
        identidade_tls(&pasta).unwrap();
        let antes = par(&pasta);
        identidade_tls(&pasta).unwrap();
        assert_eq!(par(&pasta), antes);
        let modo = std::fs::metadata(pasta.join("chave.pem"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(modo & 0o077, 0);
    }

    #[test]
    fn par_invalido_ou_incompleto_e_recriado() {
        let pasta = pasta("invalido");
        identidade_tls(&pasta).unwrap();
        for nome in ["cert.pem", "chave.pem"] {
            for resto in [0, 2] {
                let inteiro = std::fs::read(pasta.join(nome)).unwrap();
                let estrago = &inteiro[..inteiro.len() * resto / 4];
                std::fs::write(pasta.join(nome), estrago).unwrap();
                identidade_tls(&pasta).unwrap();
                assert_ne!(std::fs::read(pasta.join(nome)).unwrap(), estrago);
            }
            std::fs::rename(pasta.join(nome), pasta.join("fora")).unwrap();
            // Temporário deixado por uma partida interrompida.
            std::fs::write(pasta.join(nome).with_extension("pem.novo"), "resto").unwrap();
            identidade_tls(&pasta).unwrap();
        }
    }

    #[test]
    fn chave_de_outro_certificado_e_recriada() {
        let (a, b) = (pasta("troca-a"), pasta("troca-b"));
        identidade_tls(&a).unwrap();
        identidade_tls(&b).unwrap();
        std::fs::copy(b.join("chave.pem"), a.join("chave.pem")).unwrap();
        let antes = par(&a);
        identidade_tls(&a).unwrap();
        assert_ne!(par(&a).0, antes.0);
        assert_eq!(std::fs::read(a.join("cert.pem.invalido")).unwrap(), antes.0);
    }

    #[test]
    fn erro_de_leitura_nao_substitui() {
        let pasta = pasta("leitura");
        // Uma pasta no lugar do arquivo: a leitura falha sem ser "não existe".
        std::fs::create_dir_all(pasta.join("cert.pem")).unwrap();
        assert!(identidade_tls(&pasta).is_err());
        assert!(pasta.join("cert.pem").is_dir());
        assert!(!pasta.join("chave.pem").exists());
    }
}
