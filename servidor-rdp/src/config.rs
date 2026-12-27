//! Opções de linha de comando e arquivo de configuração (`chave = valor`).

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context as _, bail, ensure};

use crate::kvmd::Teclado;
use crate::login::Modo;
use crate::wol::{self, Mac};

pub const AJUDA: &str = "uso: servidor-rdp [--config arquivo] [--chave valor]...

chaves (as mesmas no arquivo):
  escutar       endereço (padrão 127.0.0.1:3389)
  modo          nla | tls (padrão nla)
  usuario       usuário do RDP no modo nla (padrão comet)
  senha-arquivo arquivo com a senha do RDP (ou variável RDP_SENHA)
  kvmd-socket   socket do kvmd; sem ele, teclado e mouse só vão para o log
  kvmd-usuario, kvmd-senha-arquivo   credencial do kvmd no modo nla
  memsink       memória compartilhada de vídeo
  video         arquivo H.264 de teste (se não houver memsink)
  fps           quadros por segundo do arquivo (padrão 60)
  certificado   pasta do certificado TLS
  audio         comando que escreve PCM s16le 48 kHz estéreo
  ponteiro      oculto | padrao (padrão oculto)
  rolagem       unidades por clique da roda (padrão 4)
  bitrate       kbit/s pedidos ao kvmd (padrão 10000; 0 não altera)
  zero-delay    sim (padrão) | nao: \"resposta rápida\" do vídeo no kvmd; vale
                também para a web do Comet
  colar         atalho (padrão) | ctrl-v (o Ctrl+V também cola o do cliente)
  teclado       layout do computador controlado: abnt2 (padrão) | us-intl | auto (o do cliente)
  need-ustreamer  arquivo que mantém o streamer ligado (só com memsink)
  bitrate-adaptativo  sim | nao (padrão): baixa a taxa quando a rede não
                dá conta e volta até `bitrate` depois
  aviso-sem-sinal  sim (padrão) | nao: mostra um aviso quando não há sinal
  reconectar    sim (padrão) | nao: o cliente volta sozinho depois de uma
                queda de rede (só no modo nla)
  acordar       endereços MAC, separados por espaço, que recebem um Wake-on-LAN
                a cada sessão";

#[derive(Debug)]
pub struct Config {
    pub escutar: SocketAddr,
    pub usuario: String,
    pub senha: Option<String>,
    pub modo: Modo,
    pub kvmd_socket: Option<PathBuf>,
    pub memsink: Option<PathBuf>,
    pub video: PathBuf,
    pub fps: u32,
    pub certificado: PathBuf,
    pub audio: Vec<String>,
    pub ocultar_ponteiro: bool,
    pub rolagem: u8,
    pub bitrate: u32,
    pub zero_delay: bool,
    pub need_ustreamer: Option<PathBuf>,
    pub teclado: Teclado,
    pub teclado_auto: bool,
    pub colar_ctrl_v: bool,
    pub bitrate_adaptativo: bool,
    pub aviso_sem_sinal: bool,
    pub reconectar: bool,
    pub acordar: Vec<Mac>,
}

impl Config {
    /// `args` sem o nome do programa. A linha de comando vence o arquivo.
    pub fn ler(args: &[String], senha_ambiente: Option<String>) -> anyhow::Result<Self> {
        let mut pares = Vec::new();
        for par in args.chunks(2) {
            let [nome, valor] = par else {
                bail!("falta o valor de {}\n{AJUDA}", par[0])
            };
            let chave = nome
                .strip_prefix("--")
                .with_context(|| format!("opção inválida: {nome}\n{AJUDA}"))?;
            pares.push((chave.to_owned(), valor.clone()));
        }
        if let Some((_, caminho)) = pares.iter().find(|(c, _)| c == "config") {
            let texto =
                std::fs::read_to_string(caminho).with_context(|| format!("lendo {caminho}"))?;
            let mut do_arquivo = interpretar_arquivo(&texto)?;
            do_arquivo.extend(pares.drain(..).filter(|(c, _)| c != "config"));
            pares = do_arquivo;
        }

        let (mut escutar, mut modo, mut usuario) = (
            "127.0.0.1:3389".to_owned(),
            "nla".to_owned(),
            "comet".to_owned(),
        );
        let (mut senha_arquivo, mut kvmd_socket, mut kvmd_usuario, mut kvmd_senha) =
            (None, None, None, None);
        let (mut memsink, mut video) = (None, PathBuf::from("amostras/teste.h264"));
        let (mut fps, mut certificado, mut audio) = (60, PathBuf::from("certificado"), Vec::new());
        let (mut ocultar_ponteiro, mut rolagem) = (true, 4);
        let (mut bitrate, mut need_ustreamer) = (10_000, None);
        let mut zero_delay = true;
        let mut teclado = Teclado::default();
        let mut teclado_auto = false;
        let mut colar_ctrl_v = false;
        let (mut bitrate_adaptativo, mut aviso_sem_sinal, mut reconectar) = (false, true, true);
        let mut acordar = Vec::new();
        for (chave, valor) in pares {
            match chave.as_str() {
                "escutar" => escutar = valor,
                "modo" => modo = valor,
                "usuario" => usuario = valor,
                "senha-arquivo" => senha_arquivo = Some(valor),
                "kvmd-socket" => kvmd_socket = Some(valor.into()),
                "kvmd-usuario" => kvmd_usuario = Some(valor),
                "kvmd-senha-arquivo" => kvmd_senha = Some(valor),
                "memsink" => memsink = Some(valor.into()),
                "video" => video = valor.into(),
                "fps" => fps = valor.parse().context("fps inválido")?,
                "certificado" => certificado = valor.into(),
                "audio" => audio = valor.split_whitespace().map(str::to_owned).collect(),
                "ponteiro" => {
                    ocultar_ponteiro = match valor.as_str() {
                        "oculto" => true,
                        "padrao" => false,
                        _ => bail!("ponteiro inválido: {valor}"),
                    }
                }
                "rolagem" => rolagem = valor.parse().context("rolagem inválida")?,
                "bitrate" => bitrate = valor.parse().context("bitrate inválido")?,
                "zero-delay" => zero_delay = sim_ou_nao(&chave, &valor)?,
                "bitrate-adaptativo" => bitrate_adaptativo = sim_ou_nao(&chave, &valor)?,
                "aviso-sem-sinal" => aviso_sem_sinal = sim_ou_nao(&chave, &valor)?,
                "reconectar" => reconectar = sim_ou_nao(&chave, &valor)?,
                "acordar" => {
                    acordar = valor
                        .split_whitespace()
                        .map(wol::ler_mac)
                        .collect::<anyhow::Result<_>>()?;
                }
                "colar" => {
                    colar_ctrl_v = match valor.as_str() {
                        "atalho" => false,
                        "ctrl-v" => true,
                        _ => bail!("colar inválido: {valor}"),
                    }
                }
                "teclado" => {
                    teclado_auto = valor == "auto";
                    teclado = match valor.as_str() {
                        // Vale enquanto o cliente não informar um conhecido.
                        "auto" => Teclado::UsInternacional,
                        "abnt2" => Teclado::Abnt2,
                        "us-intl" => Teclado::UsInternacional,
                        _ => bail!("teclado inválido: {valor}"),
                    }
                }
                "need-ustreamer" => need_ustreamer = Some(valor.into()),
                _ => bail!("chave desconhecida: {chave}\n{AJUDA}"),
            }
        }
        ensure!(bitrate <= 20_000, "bitrate acima de 20000");
        ensure!(
            !bitrate_adaptativo || bitrate > 0,
            "bitrate-adaptativo precisa de um bitrate acima de 0"
        );
        ensure!((1..=120).contains(&fps), "fps fora de 1..120");

        let senha = match senha_arquivo {
            Some(caminho) => Some(ler_segredo(&caminho)?),
            None => senha_ambiente.filter(|s| !s.is_empty()),
        };
        let modo = match modo.as_str() {
            "nla" => {
                ensure!(
                    senha.is_some(),
                    "o modo nla exige senha (senha-arquivo ou RDP_SENHA)"
                );
                let credencial_kvmd = match (kvmd_usuario, kvmd_senha) {
                    (Some(u), Some(s)) => Some((u, ler_segredo(&s)?)),
                    (None, None) => None,
                    _ => bail!("informe kvmd-usuario e kvmd-senha-arquivo juntos"),
                };
                ensure!(
                    kvmd_socket.is_none() || credencial_kvmd.is_some(),
                    "no modo nla com kvmd-socket, informe a credencial do kvmd"
                );
                Modo::Nla { credencial_kvmd }
            }
            "tls" => {
                // Sem kvmd não há quem valide: exige senha própria.
                let senha_propria = if kvmd_socket.is_none() {
                    let senha = senha
                        .clone()
                        .context("sem kvmd-socket, o modo tls exige senha")?;
                    Some((usuario.clone(), senha))
                } else {
                    None
                };
                Modo::Tls { senha_propria }
            }
            _ => bail!("modo inválido: {modo}"),
        };

        Ok(Self {
            escutar: escutar.parse().context("endereço inválido")?,
            usuario,
            senha,
            modo,
            kvmd_socket,
            memsink,
            video,
            fps,
            certificado,
            audio,
            ocultar_ponteiro,
            rolagem,
            bitrate,
            zero_delay,
            need_ustreamer,
            teclado,
            teclado_auto,
            colar_ctrl_v,
            bitrate_adaptativo,
            aviso_sem_sinal,
            reconectar,
            acordar,
        })
    }
}

fn sim_ou_nao(chave: &str, valor: &str) -> anyhow::Result<bool> {
    match valor {
        "sim" => Ok(true),
        "nao" => Ok(false),
        _ => bail!("{chave} inválido: {valor}"),
    }
}

fn ler_segredo(caminho: &str) -> anyhow::Result<String> {
    let texto = std::fs::read_to_string(caminho).with_context(|| format!("lendo {caminho}"))?;
    let segredo = texto.trim_end_matches(['\n', '\r']).to_owned();
    ensure!(!segredo.is_empty(), "{caminho} está vazio");
    Ok(segredo)
}

fn interpretar_arquivo(texto: &str) -> anyhow::Result<Vec<(String, String)>> {
    texto
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (c, v) = l
                .split_once('=')
                .with_context(|| format!("linha inválida: {l}"))?;
            Ok((c.trim().to_owned(), v.trim().to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod testes {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn nla_exige_senha() {
        assert!(Config::ler(&[], None).is_err());
        assert!(Config::ler(&[], Some("x".into())).is_ok());
    }

    #[test]
    fn tls_com_kvmd_nao_guarda_senha() {
        let c = Config::ler(&args(&["--modo", "tls", "--kvmd-socket", "/s"]), None).unwrap();
        assert!(matches!(
            c.modo,
            Modo::Tls {
                senha_propria: None
            }
        ));
    }

    #[test]
    fn zero_delay_vem_ligado() {
        let ler = |v: &[&str]| Config::ler(&args(v), Some("x".into()));
        assert!(ler(&[]).unwrap().zero_delay);
        assert!(ler(&["--zero-delay", "sim"]).unwrap().zero_delay);
        assert!(!ler(&["--zero-delay", "nao"]).unwrap().zero_delay);
        assert!(ler(&["--zero-delay", "0"]).is_err());
    }

    #[test]
    fn opcoes_novas() {
        let ler = |v: &[&str]| Config::ler(&args(v), Some("x".into()));
        let padrao = ler(&[]).unwrap();
        assert!(!padrao.bitrate_adaptativo && padrao.aviso_sem_sinal && padrao.reconectar);
        assert!(padrao.acordar.is_empty());
        assert!(
            ler(&["--bitrate-adaptativo", "sim"])
                .unwrap()
                .bitrate_adaptativo
        );
        assert!(ler(&["--bitrate-adaptativo", "sim", "--bitrate", "0"]).is_err());
        assert!(!ler(&["--reconectar", "nao"]).unwrap().reconectar);
        assert!(!ler(&["--aviso-sem-sinal", "nao"]).unwrap().aviso_sem_sinal);
        let c = ler(&["--acordar", "aa:bb:cc:dd:ee:ff 00-11-22-33-44-55"]).unwrap();
        assert_eq!(c.acordar.len(), 2);
        assert!(ler(&["--acordar", "aa:bb"]).is_err());
    }

    #[test]
    fn arquivo_ignora_comentarios() {
        let p = interpretar_arquivo("# a\n\nmodo = tls\n").unwrap();
        assert_eq!(p, vec![("modo".to_owned(), "tls".to_owned())]);
    }
}
