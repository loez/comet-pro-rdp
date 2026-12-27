//! Validação de senha, limite de tentativas e ciclo de vida da sessão no kvmd.
//!
//! Há uma sessão por vez, e o que fazer com um segundo cliente depende do modo
//! (ver [`Login::politica`]).
//!
//! No modo NLA (`Preempt`), o IronRDP autentica os recém-chegados enquanto a
//! sessão segue: `on_accept` e `on_authenticated` são chamados para eles, várias
//! conexões de uma vez, e nenhum dos dois pode mexer na sessão atual. Quem
//! autentica a substitui, sempre nesta ordem: `on_disconnected` da antiga e só
//! então `on_connection_info` da nova. Uma conexão recusada ou que falhou como
//! candidata não recebe `on_disconnected`.
//!
//! No modo TLS (`Queue`), a senha só é conferida depois que a conexão já é a
//! atual, então o segundo cliente espera a vez: há uma conexão por vez, na
//! ordem `on_accept`, `validate`, `on_connection_info` e `on_disconnected`.

use std::collections::HashMap;
use std::io::Read as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use ironrdp_server::{
    ConnectionHandler, ConnectionInfo, ConnectionPolicy, CredentialDecision,
    CredentialValidationError, CredentialValidator, Credentials, PostConnectionAction,
    ServerAutoReconnect, ServerError,
};
use tracing::{debug, info, warn};

use crate::kvmd::{Kvmd, ResultadoLogin};
use crate::trafego::{self, Trafego, Trafegos};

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
    /// `Preempt` só no modo NLA, em que o CredSSP confere a senha antes de a
    /// sessão atual ser tocada. No modo TLS o IronRDP derrubaria a sessão com
    /// qualquer handshake, antes da senha.
    pub politica: ConnectionPolicy,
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

    fn recentes(&self, agora: Instant) -> usize {
        self.falhas
            .iter()
            .filter(|&&f| agora.saturating_duration_since(f) < JANELA)
            .count()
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

    /// Como [`Self::permitido`], contando como possíveis falhas as tentativas
    /// ainda sem resultado: várias ao mesmo tempo não passam do limite.
    pub fn cabe_mais_uma(
        &self,
        ip: IpAddr,
        agora: Instant,
        pendentes_do_ip: usize,
        pendentes: usize,
    ) -> bool {
        let do_ip = self.por_ip.get(&ip).map_or(0, |r| r.recentes(agora));
        self.permitido(ip, agora)
            && do_ip + pendentes_do_ip < FALHAS_POR_IP
            && self.total.recentes(agora) + pendentes < FALHAS_NO_TOTAL
    }

    /// Zera o endereço; o teto global continua contando.
    pub fn sucesso(&mut self, ip: IpAddr) {
        self.por_ip.remove(&ip);
    }
}

#[derive(Default)]
struct Estado {
    limitador: Limitador,
    /// Endereço da última conexão admitida em `on_accept`. No modo TLS, é a
    /// atual; no modo NLA pode ser a de um candidato.
    atual: Option<IpAddr>,
    /// Conexões admitidas e ainda abertas; as sem resultado contam no limite.
    admitidas: Vec<Weak<Trafego>>,
}

type Compartilhado = Arc<Mutex<Estado>>;

fn travar_enlace(enlace: &Mutex<Weak<Trafego>>) -> MutexGuard<'_, Weak<Trafego>> {
    enlace.lock().unwrap_or_else(|e| e.into_inner())
}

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
        if let Some(trafego) = trafego::em_uso() {
            trafego.marcar_avaliado();
        }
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
}

impl Conexoes {
    /// O tráfego da conexão admitida deste endereço, se ainda estiver aberta.
    fn enlace_de(&self, par: Option<SocketAddr>) -> Weak<Trafego> {
        travar(&self.estado)
            .admitidas
            .iter()
            .find(|t| par.is_some() && t.upgrade().is_some_and(|t| t.par() == par))
            .cloned()
            .unwrap_or_default()
    }
}

impl ConnectionHandler for Conexoes {
    fn on_accept(&mut self, peer: SocketAddr) -> bool {
        let ip = peer.ip().to_canonical();
        // Retirado mesmo se a conexão for recusada.
        let trafego = self.trafegos.tomar(peer);
        let mut estado = travar(&self.estado);
        estado.admitidas.retain(|t| t.strong_count() > 0);
        let pendentes: Vec<IpAddr> = estado
            .admitidas
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|t| !t.avaliado())
            .filter_map(|t| t.par())
            .map(|p| p.ip().to_canonical())
            .collect();
        let do_ip = pendentes.iter().filter(|&&p| p == ip).count();
        if !estado
            .limitador
            .cabe_mais_uma(ip, Instant::now(), do_ip, pendentes.len())
        {
            debug!(%ip, "conexão recusada pelo limite de tentativas");
            return false;
        }
        estado.atual = Some(ip);
        estado
            .admitidas
            .extend(trafego.as_ref().map(Arc::downgrade));
        true
    }

    fn on_authenticated(&mut self, success: bool, _reason: Option<&str>) {
        // Pode ser o resultado de um candidato, com uma sessão em andamento.
        let trafego = trafego::em_uso();
        let ip = trafego
            .as_ref()
            .and_then(|t| t.par())
            .map(|p| p.ip().to_canonical())
            .or_else(|| travar(&self.estado).atual);
        let Some(ip) = ip else {
            return;
        };
        if let Some(trafego) = &trafego {
            trafego.marcar_avaliado();
        }
        if success {
            travar(&self.estado).limitador.sucesso(ip);
        } else if trafego.is_some_and(|t| t.desistiu_sem_senha()) {
            info!(%ip, "o cliente desconectou antes de enviar a senha");
        } else {
            falhou(&self.estado, ip);
        }
    }

    fn on_connection_info(&mut self, info: &ConnectionInfo) {
        let ip = info
            .peer_addr
            .map(|p| p.ip().to_canonical())
            .or_else(|| travar(&self.estado).atual);
        let Some(ip) = ip else {
            return;
        };
        // Só a conexão atual chega aqui, e é o enlace dela que vale: um
        // recém-chegado ainda não autenticado não o troca.
        let enlace = self.enlace_de(info.peer_addr);
        *travar_enlace(&self.kvmd.estado_video().enlace) = enlace.clone();
        self.kvmd
            .observar_enlace(Arc::new(move || enlace.upgrade()?.silencio()));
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

    /// Só é chamado para a conexão atual, antes de a seguinte começar a sessão.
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
        // Solta teclas e botões e encerra o login no kvmd.
        self.kvmd.encerrar();
        PostConnectionAction::Continue
    }
}

/// Cookie de reconexão automática (MS-RDPBCGR 2.2.4.2): com ele, o cliente
/// volta sozinho depois de uma queda de rede, em vez de mostrar erro.
///
/// Só no modo NLA: quem volta com o cookie não passa pelo validador de senha, e
/// no modo TLS é nele que a senha é conferida e a sessão no kvmd é aberta. No
/// NLA o CredSSP continua conferindo a senha a cada conexão.
pub fn cookie_de_reconexao(modo: &Modo) -> std::io::Result<Option<ServerAutoReconnect>> {
    if !matches!(modo, Modo::Nla { .. }) {
        return Ok(None);
    }
    let mut random_bits = [0; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random_bits)?;
    Ok(Some(ServerAutoReconnect {
        logon_id: 1,
        random_bits,
    }))
}

pub fn criar(kvmd: Kvmd, modo: Modo) -> Login {
    let estado = Compartilhado::default();
    let (politica, nla, validador) = match modo {
        Modo::Nla { credencial_kvmd } => (ConnectionPolicy::Preempt, Some(credencial_kvmd), None),
        Modo::Tls { senha_propria } => {
            let validador = Validador {
                kvmd: kvmd.clone(),
                senha_propria,
                estado: Arc::clone(&estado),
            };
            (
                ConnectionPolicy::Queue,
                None,
                Some(Arc::new(validador) as Arc<dyn CredentialValidator>),
            )
        }
    };
    let trafegos = Trafegos::default();
    Login {
        politica,
        trafegos: trafegos.clone(),
        validador,
        conexoes: Box::new(Conexoes {
            kvmd,
            nla,
            estado,
            sessao: None,
            trafegos,
        }),
    }
}

#[cfg(test)]
mod testes {
    use ironrdp_pdu::gcc::KeyboardType;

    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([10, 0, 0, n])
    }

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn cookie_de_reconexao_so_no_nla() {
        let nla = Modo::Nla {
            credencial_kvmd: None,
        };
        let tls = Modo::Tls {
            senha_propria: None,
        };
        let um = cookie_de_reconexao(&nla).unwrap().unwrap();
        let outro = cookie_de_reconexao(&nla).unwrap().unwrap();
        assert_ne!(um.random_bits, outro.random_bits);
        assert!(cookie_de_reconexao(&tls).unwrap().is_none());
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
    fn tentativas_sem_resultado_contam_no_limite() {
        let (mut l, t) = (Limitador::default(), Instant::now());
        for _ in 0..3 {
            l.falha(ip(1), t);
        }
        assert!(l.cabe_mais_uma(ip(1), t, 1, 1));
        assert!(!l.cabe_mais_uma(ip(1), t, 2, 2));
        assert!(l.cabe_mais_uma(ip(2), t, 4, 4));
        assert!(!l.cabe_mais_uma(ip(2), t, 0, 27));
        // As falhas antigas não contam.
        assert!(l.cabe_mais_uma(ip(1), t + s(600), 4, 4));
    }

    fn kvmd() -> Kvmd {
        let opcoes = crate::kvmd::OpcoesEntrada {
            rolagem: 4,
            bitrate: 0,
            zero_delay: true,
            teclado: Default::default(),
            teclado_auto: false,
            colar_ctrl_v: false,
        };
        Kvmd::novo(None, crate::comum::Dimensoes::nova(1920, 1080), opcoes)
    }

    #[test]
    fn a_falha_conta_para_a_conexao_que_autenticava() {
        let mut login = criar(
            kvmd(),
            Modo::Nla {
                credencial_kvmd: None,
            },
        );
        let par = |n| SocketAddr::new(ip(n), 50000);
        let estranho = login.trafegos.abrir(par(1));
        let outro = login.trafegos.abrir(par(2));
        assert!(login.conexoes.on_accept(par(1)));
        assert!(login.conexoes.on_accept(par(2)));
        // O último admitido é o outro, mas quem errou a senha foi o estranho.
        for _ in 0..FALHAS_POR_IP {
            trafego::marcar_em_uso(&estranho);
            login.conexoes.on_authenticated(false, None);
        }
        drop((estranho, outro));
        assert!(!login.conexoes.on_accept(par(1)));
        assert!(login.conexoes.on_accept(par(2)));
    }

    #[tokio::test]
    async fn so_a_conexao_atual_define_o_enlace_observado() {
        let kvmd = kvmd();
        let trafegos = Trafegos::default();
        let mut conexoes = Conexoes {
            kvmd: kvmd.clone(),
            nla: Some(None),
            estado: Compartilhado::default(),
            sessao: None,
            trafegos: trafegos.clone(),
        };
        let par = |n| SocketAddr::new(ip(n), 50000);
        let atual = trafegos.abrir(par(1));
        let estranho = trafegos.abrir(par(2));
        let marca = Some(Duration::from_secs(7));
        kvmd.observar_enlace(Arc::new(move || marca));
        assert!(conexoes.on_accept(par(1)));
        assert!(conexoes.on_accept(par(2)));
        // Só chegar não troca o que é observado.
        assert_eq!(kvmd.silencio(), marca);
        assert!(std::ptr::eq(
            conexoes.enlace_de(Some(par(1))).as_ptr(),
            Arc::as_ptr(&atual)
        ));
        let mut info = ConnectionInfo::new(0x416, KeyboardType::IBM_ENHANCED, String::new());
        info.peer_addr = Some(par(1));
        conexoes.on_connection_info(&info);
        assert_eq!(kvmd.silencio(), None);
        drop(estranho);
    }

    #[test]
    fn politica_por_modo() {
        let nla = Modo::Nla {
            credencial_kvmd: None,
        };
        let tls = Modo::Tls {
            senha_propria: None,
        };
        assert_eq!(criar(kvmd(), nla).politica, ConnectionPolicy::Preempt);
        assert_eq!(criar(kvmd(), tls).politica, ConnectionPolicy::Queue);
    }

    #[test]
    fn comparacao() {
        assert!(iguais("abc", "abc"));
        assert!(!iguais("abc", "abd"));
        assert!(!iguais("abc", "ab"));
    }
}
