//! Validação de senha, limite de tentativas e ciclo de vida da sessão no kvmd.
//!
//! Vale com a política `Queue`, em que há uma conexão por vez e o servidor
//! chama, nesta ordem: `on_accept`, autenticação (`validate` no modo TLS,
//! `on_authenticated` no modo NLA), `on_connection_info` e `on_disconnected`.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ironrdp_server::{
    ConnectionHandler, ConnectionInfo, CredentialDecision, CredentialValidationError,
    CredentialValidator, Credentials, PostConnectionAction, ServerError,
};
use tracing::{debug, info, warn};

use crate::kvmd::{Kvmd, ResultadoLogin};
use crate::trafego::{Trafego, Trafegos};

#[derive(Debug, Clone)]
pub enum Modo {
    /// NLA com senha própria do RDP. A credencial do kvmd é opcional e separada.
    Nla {
        credencial_kvmd: Option<(String, String)>,
    },
    /// TLS sem NLA: a senha digitada é validada no kvmd.
    Tls {
        senha_propria: Option<(String, String)>,
    },
}

pub struct Login {
    /// Presente no modo TLS. No modo NLA o IronRDP confere a senha própria.
    pub validador: Option<Arc<dyn CredentialValidator>>,
    pub conexoes: Box<dyn ConnectionHandler>,
    /// Preenchido pela [`crate::rede::Fonte`]. Sem isso, toda falha conta.
    pub trafegos: Trafegos,
}

/// Janela em que as falhas contam.
const JANELA: Duration = Duration::from_secs(600);
/// Duração do bloqueio.
const BLOQUEIO: Duration = Duration::from_secs(600);
const FALHAS_POR_IP: usize = 5;
/// Teto somando todos os endereços.
const FALHAS_NO_TOTAL: usize = 30;

#[derive(Default)]
struct Registro {
    falhas: Vec<Instant>,
    bloqueado_ate: Option<Instant>,
}

impl Registro {
    fn bloqueado(&self, agora: Instant) -> bool {
        self.bloqueado_ate.is_some_and(|ate| agora < ate)
    }

    fn falhar(&mut self, agora: Instant, maximo: usize) {
        self.falhas
            .retain(|&f| agora.saturating_duration_since(f) < JANELA);
        self.falhas.push(agora);
        if self.falhas.len() >= maximo {
            self.falhas.clear();
            self.bloqueado_ate = Some(agora + BLOQUEIO);
        }
    }

    fn vazio(&self, agora: Instant) -> bool {
        !self.bloqueado(agora)
            && self
                .falhas
                .iter()
                .all(|&f| agora.saturating_duration_since(f) >= JANELA)
    }
}

/// Limite de tentativas. O instante atual é sempre passado por quem chama.
#[derive(Default)]
pub struct Limitador {
    por_ip: HashMap<IpAddr, Registro>,
    total: Registro,
}

impl Limitador {
    pub fn permitido(&self, ip: IpAddr, agora: Instant) -> bool {
        !self.total.bloqueado(agora) && !self.por_ip.get(&ip).is_some_and(|r| r.bloqueado(agora))
    }

    pub fn falha(&mut self, ip: IpAddr, agora: Instant) {
        self.por_ip.retain(|_, r| !r.vazio(agora));
        self.por_ip
            .entry(ip)
            .or_default()
            .falhar(agora, FALHAS_POR_IP);
        self.total.falhar(agora, FALHAS_NO_TOTAL);
    }

    /// Zera o endereço; o teto global continua contando.
    pub fn sucesso(&mut self, ip: IpAddr) {
        self.por_ip.remove(&ip);
    }
}

#[derive(Default)]
struct Estado {
    limitador: Limitador,
    /// Endereço da conexão atual, guardado em `on_accept`.
    atual: Option<IpAddr>,
}

type Compartilhado = Arc<Mutex<Estado>>;

fn travar(estado: &Mutex<Estado>) -> MutexGuard<'_, Estado> {
    estado.lock().unwrap_or_else(|e| e.into_inner())
}

fn falhou(estado: &Mutex<Estado>, ip: IpAddr) {
    let mut estado = travar(estado);
    let agora = Instant::now();
    estado.limitador.falha(ip, agora);
    if estado.limitador.permitido(ip, agora) {
        warn!(%ip, "falha de login");
    } else {
        warn!(%ip, "falhas demais: novas conexões recusadas por um tempo");
    }
}

/// Comparação sem atalho no primeiro byte diferente.
fn iguais(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

struct Validador {
    kvmd: Kvmd,
    senha_propria: Option<(String, String)>,
    estado: Compartilhado,
}

#[async_trait::async_trait]
impl CredentialValidator for Validador {
    async fn validate(
        &self,
        credenciais: &Credentials,
    ) -> Result<CredentialDecision, CredentialValidationError> {
        let Some(ip) = travar(&self.estado).atual else {
            warn!("login sem endereço de origem: recusado");
            return Ok(CredentialDecision::Reject);
        };
        // Clientes Windows podem mandar `DOMINIO\usuario` ou `.\usuario`.
        let usuario = credenciais.username.rsplit('\\').next().unwrap_or_default();
        if usuario.is_empty() || credenciais.password.is_empty() {
            // Nada foi tentado, então não conta no limite.
            warn!(%ip, "o cliente não enviou usuário e senha");
            return Ok(CredentialDecision::Reject);
        }
        if let Some((esperado, senha)) = &self.senha_propria
            && !(iguais(usuario, esperado) & iguais(&credenciais.password, senha))
        {
            falhou(&self.estado, ip);
            return Ok(CredentialDecision::Reject);
        }
        let resultado = self
            .kvmd
            .entrar(usuario, &credenciais.password, ip)
            .await
            .map_err(|erro| {
                warn!(erro = %format_args!("{erro:#}"), "o kvmd não pôde validar o login");
                CredentialValidationError::new(std::io::Error::other("kvmd indisponível"))
            })?;
        Ok(match resultado {
            ResultadoLogin::Aceito => {
                travar(&self.estado).limitador.sucesso(ip);
                info!(%ip, "login aceito");
                CredentialDecision::Accept
            }
            // A senha estava certa: não conta como tentativa.
            ResultadoLogin::DoisPassos => CredentialDecision::Reject,
            ResultadoLogin::Recusado | ResultadoLogin::Bloqueado { .. } => {
                falhou(&self.estado, ip);
                CredentialDecision::Reject
            }
        })
    }
}

struct Conexoes {
    kvmd: Kvmd,
    /// `Some` no modo NLA: a sessão no kvmd é aberta depois da autenticação.
    nla: Option<Option<(String, String)>>,
    estado: Compartilhado,
    /// Endereço da sessão que chegou a ser estabelecida, para o log do fim.
    sessao: Option<IpAddr>,
    trafegos: Trafegos,
    /// O que o cliente da conexão atual enviou.
    trafego: Option<Arc<Trafego>>,
}

impl ConnectionHandler for Conexoes {
    fn on_accept(&mut self, peer: SocketAddr) -> bool {
        let ip = peer.ip().to_canonical();
        // Retirado mesmo se a conexão for recusada.
        self.trafego = self.trafegos.tomar(peer);
        let mut estado = travar(&self.estado);
        if !estado.limitador.permitido(ip, Instant::now()) {
            debug!(%ip, "conexão recusada pelo limite de tentativas");
            return false;
        }
        estado.atual = Some(ip);
        true
    }

    fn on_authenticated(&mut self, success: bool, _reason: Option<&str>) {
        let Some(ip) = travar(&self.estado).atual else {
            return;
        };
        if success {
            travar(&self.estado).limitador.sucesso(ip);
        } else if self
            .trafego
            .as_ref()
            .is_some_and(|t| t.desistiu_sem_senha())
        {
            info!(%ip, "o cliente desconectou antes de enviar a senha");
        } else {
            falhou(&self.estado, ip);
        }
    }

    fn on_connection_info(&mut self, info: &ConnectionInfo) {
        let Some(ip) = travar(&self.estado).atual else {
            return;
        };
        // Uma reativação repete a chamada: o início é registrado uma vez só.
        if self.sessao.replace(ip).is_none() {
            info!(%ip, "sessão iniciada");
            self.kvmd.layout_do_cliente(info.keyboard_layout);
        }
        let Some(credencial) = &self.nla else { return };
        // Sem credencial, a sessão só existe no modo de teste sem kvmd.
        let (usuario, senha) = credencial.clone().unwrap_or_default();
        self.kvmd.entrar_em_segundo_plano(usuario, senha, ip);
    }

    fn on_disconnected(
        &mut self,
        _peer: SocketAddr,
        duracao: Duration,
        _error: Option<&ServerError>,
    ) -> PostConnectionAction {
        // A duração conta desde a conexão, negociação incluída.
        if let Some(ip) = self.sessao.take() {
            info!(%ip, segundos = duracao.as_secs(), "sessão encerrada");
        }
        travar(&self.estado).atual = None;
        self.trafego = None;
        self.kvmd.encerrar();
        PostConnectionAction::Continue
    }
}

pub fn criar(kvmd: Kvmd, modo: Modo) -> Login {
    let estado = Compartilhado::default();
    let (nla, validador) = match modo {
        Modo::Nla { credencial_kvmd } => (Some(credencial_kvmd), None),
        Modo::Tls { senha_propria } => {
            let validador = Validador {
                kvmd: kvmd.clone(),
                senha_propria,
                estado: Arc::clone(&estado),
            };
            (
                None,
                Some(Arc::new(validador) as Arc<dyn CredentialValidator>),
            )
        }
    };
    let trafegos = Trafegos::default();
    Login {
        trafegos: trafegos.clone(),
        validador,
        conexoes: Box::new(Conexoes {
            kvmd,
            nla,
            estado,
            sessao: None,
            trafegos,
            trafego: None,
        }),
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([10, 0, 0, n])
    }

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn bloqueia_na_quinta_falha_e_libera_depois() {
        let (mut l, t) = (Limitador::default(), Instant::now());
        for i in 0..4 {
            l.falha(ip(1), t + s(i));
            assert!(l.permitido(ip(1), t + s(i)));
        }
        l.falha(ip(1), t + s(4));
        assert!(!l.permitido(ip(1), t + s(5)));
        assert!(l.permitido(ip(2), t + s(5)));
        assert!(!l.permitido(ip(1), t + s(603)));
        assert!(l.permitido(ip(1), t + s(604)));
    }

    #[test]
    fn falhas_antigas_expiram() {
        let (mut l, t) = (Limitador::default(), Instant::now());
        for _ in 0..4 {
            l.falha(ip(1), t);
        }
        l.falha(ip(1), t + s(600));
        assert!(l.permitido(ip(1), t + s(600)));
    }

    #[test]
    fn sucesso_zera_o_endereco() {
        let (mut l, t) = (Limitador::default(), Instant::now());
        for _ in 0..4 {
            l.falha(ip(1), t);
        }
        l.sucesso(ip(1));
        l.falha(ip(1), t);
        assert!(l.permitido(ip(1), t));
    }

    #[test]
    fn teto_global() {
        let (mut l, t) = (Limitador::default(), Instant::now());
        for n in 0..30 {
            assert!(l.permitido(ip(200), t));
            l.falha(ip(n), t);
        }
        assert!(!l.permitido(ip(200), t));
        assert!(l.permitido(ip(200), t + s(600)));
    }

    #[test]
    fn comparacao() {
        assert!(iguais("abc", "abc"));
        assert!(!iguais("abc", "abd"));
        assert!(!iguais("abc", "ab"));
    }
}
